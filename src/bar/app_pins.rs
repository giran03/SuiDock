//! Pins apps to the Command Bar from outside it: the menus of the apps on the dock and of
//! tray icons. An app is pinned as the entry the Command Bar lists for it, so it is the
//! same pin as one made with Ctrl+P there.

use std::cell::RefCell;
use std::path::Path;

use super::item::{Action, Icon};
use super::store::{BarStore, Pin, MAX_PINS};
use super::{store, SHARED};
use crate::shell::index::Entry;
use crate::widgets::ui;

const APPS_FOLDER: &str = r"shell:AppsFolder\";

thread_local! {
    /// Apps to pin as soon as the app index is loaded.
    static WAITING: RefCell<Vec<AppRef>> = const { RefCell::new(Vec::new()) };
}

/// An app as a menu knows it.
#[derive(Clone, Debug, Default)]
pub struct AppRef {
    pub name: String,
    /// "" when the app has none.
    pub aumid: String,
    /// What starts it: a program file or a `shell:` target.
    pub file: String,
    pub args: String,
}

impl AppRef {
    /// None when there is nothing to start.
    pub fn new(name: &str, aumid: &str, file: &str, args: &str) -> Option<AppRef> {
        let app = AppRef { name: name.trim().into(), aumid: aumid.into(), file: file.into(), args: args.into() };
        (!app.file.is_empty()).then_some(app)
    }

    /// Tells the pins made from menus apart, with no app index needed.
    fn key(&self) -> String {
        match (self.aumid.as_str(), self.args.as_str()) {
            ("", "") => self.file.clone(),
            ("", args) => format!("{} {args}", self.file),
            (aumid, _) => aumid.to_string(),
        }
    }

    /// A web app a browser installed: it runs the browser's program, but is not the browser.
    fn is_web_app(&self) -> bool {
        self.aumid.contains("._crx_")
    }

    fn folder_target(&self) -> Option<String> {
        (!self.aumid.is_empty()).then(|| format!("{APPS_FOLDER}{}", self.aumid))
    }
}

/// The package family in a Store app's program path (`...\WindowsApps\Name_1.0_x64__hash\...`).
fn package_family(file: &str) -> Option<String> {
    let mut parts = file.split(['\\', '/']).skip_while(|p| !p.eq_ignore_ascii_case("WindowsApps"));
    let full = parts.nth(1)?;
    let (name, hash) = (full.split('_').next()?, full.rsplit_once('_')?.1);
    (!name.is_empty() && !hash.is_empty()).then(|| format!("{name}_{hash}"))
}

/// The Command Bar's entry for the app.
fn entry_of<'a>(entries: &'a [Entry], app: &AppRef) -> Option<&'a Entry> {
    if let Some(t) = app.folder_target() {
        if let Some(e) = entries.iter().find(|e| e.target.eq_ignore_ascii_case(&t)) {
            return Some(e);
        }
    }
    if !app.args.is_empty() || app.is_web_app() {
        return None;
    }
    let named = |e: &&Entry| e.name.eq_ignore_ascii_case(&app.name);
    let family = package_family(&app.file).map(|f| format!("{APPS_FOLDER}{f}!").to_lowercase());
    let same: Vec<&Entry> = entries
        .iter()
        .filter(|e| match &family {
            Some(f) => e.target.to_lowercase().starts_with(f.as_str()),
            None => e.path.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&app.file)),
        })
        .collect();
    match same.as_slice() {
        [one] => Some(one),
        [] => entries.iter().find(|e| named(e) && e.path.as_deref().is_some_and(|p| beside(p, &app.file))),
        many => many.iter().copied().find(named),
    }
}

/// Whether `file` is somewhere below the folder of `launcher`: some apps (Discord) keep each
/// version in a folder of its own, next to the updater their shortcut starts.
fn beside(launcher: &str, file: &str) -> bool {
    let folder = Path::new(launcher).parent().map(|p| format!("{}\\", p.display()).to_lowercase());
    folder.is_some_and(|f| file.to_lowercase().starts_with(&f))
}

/// The pin for the app; None when it is not in the index and its program would not do: a
/// Store app's path changes with every update, and a web app's opens the browser.
fn pin_of(entries: &[Entry], app: &AppRef) -> Option<Pin> {
    let (id, title, target, action) = match entry_of(entries, app) {
        Some(e) => (e.target.clone(), e.name.clone(), e.target.clone(), Action::Open(e.target.clone())),
        None if package_family(&app.file).is_some() || (app.is_web_app() && app.args.is_empty()) => return None,
        None if app.args.is_empty() => (app.file.clone(), app.name.clone(), app.file.clone(), Action::Open(app.file.clone())),
        None => {
            let run = Action::Run { exe: app.file.clone(), args: app.args.clone(), admin: false };
            (format!("{} {}", app.file, app.args), app.name.clone(), app.file.clone(), run)
        }
    };
    Some(Pin { id, title, subtitle: "App".into(), icon: Icon::shell(&target, "apps"), provider: "apps".into(), action, app: app.key() })
}

/// The id of the app's pin, when it has one.
fn pinned_id(st: &BarStore, entries: &[Entry], app: &AppRef) -> Option<String> {
    let key = app.key();
    let ids: Vec<String> = pin_of(entries, app).map(|p| p.id).into_iter().chain(app.folder_target()).collect();
    st.pins.iter().find(|p| p.app.eq_ignore_ascii_case(&key) || ids.iter().any(|id| id.eq_ignore_ascii_case(&p.id))).map(|p| p.id.clone())
}

/// Runs `f` on the store and the app index as far as it is loaded.
fn with_store<R>(f: impl FnOnce(&mut BarStore, &[Entry]) -> R) -> Option<R> {
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        s.ensure();
        let super::Shared { providers, store, .. } = &mut *s;
        let apps = providers.iter_mut().find(|p| p.id() == "apps");
        let entries = apps.map_or(&[][..], |p| {
            p.warm();
            p.entries()
        });
        store.as_mut().map(|st| f(st, entries))
    })
}

/// Whether the app is pinned. Also starts loading the app index, for the pick that may follow.
pub fn is_pinned(app: &AppRef) -> bool {
    with_store(|st, entries| pinned_id(st, entries, app).is_some()).unwrap_or(false)
}

/// Pins the app, once the app index is loaded (a second or so after the first menu).
pub fn pin(app: &AppRef) {
    // `with_store` starts the loading.
    let loaded = with_store(|_, entries| !entries.is_empty()).unwrap_or(false);
    if loaded {
        pin_now(app);
    } else {
        WAITING.with(|w| w.borrow_mut().push(app.clone()));
    }
}

/// The index was read: makes the pins that waited for it. Without one (it could not be
/// read) they open the program itself.
pub fn index_ready() {
    for app in WAITING.with(|w| std::mem::take(&mut *w.borrow_mut())) {
        pin_now(&app);
    }
}

fn pin_now(app: &AppRef) {
    let saved = with_store(|st, entries| {
        if pinned_id(st, entries, app).is_some() {
            return Ok(());
        }
        let pin = pin_of(entries, app).ok_or("This app cannot be opened from the Command Bar.")?;
        if st.pins.len() >= MAX_PINS {
            return Err("The Command Bar is full. Unpin something there first.");
        }
        st.toggle_pin(pin);
        save(st)
    });
    if let Some(Err(why)) = saved {
        ui::alert_dialog("Could not pin", why, "warning");
    }
}

pub fn unpin(app: &AppRef) {
    let saved = with_store(|st, entries| match pinned_id(st, entries, app) {
        Some(id) => {
            st.pins.retain(|p| p.id != id);
            save(st)
        }
        None => Ok(()),
    });
    if let Some(Err(why)) = saved {
        ui::alert_dialog("Could not unpin", why, "warning");
    }
}

fn save(st: &BarStore) -> Result<(), &'static str> {
    if store::save(st) { Ok(()) } else { Err("The change could not be saved and will be lost when SuiDock closes.") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, id: &str, path: &str) -> Entry {
        Entry { name: name.into(), target: format!("{APPS_FOLDER}{id}"), path: (!path.is_empty()).then(|| path.into()), exe: String::new() }
    }

    fn index() -> Vec<Entry> {
        vec![
            entry("Google Chrome", "Chrome", r"C:\Apps\chrome.exe"),
            entry("Notepad++", r"{6D80}\Notepad++\notepad++.exe", r"C:\Program Files\Notepad++\notepad++.exe"),
            entry("Prompt A", "a", r"C:\Apps\shell.exe"),
            entry("Prompt B", "b", r"C:\Apps\shell.exe"),
            entry("WhatsApp", "5319275A.WhatsApp_cv1g!App", ""),
        ]
    }

    fn app(name: &str, aumid: &str, file: &str, args: &str) -> AppRef {
        AppRef::new(name, aumid, file, args).unwrap()
    }

    fn id(a: &AppRef) -> Option<String> {
        pin_of(&index(), a).map(|p| p.id)
    }

    #[test]
    fn finds_the_command_bars_own_entry() {
        let folder = |s: &str| Some(format!("{APPS_FOLDER}{s}"));
        assert_eq!(id(&app("x", "chrome", r"C:\Apps\chrome.exe", "")), folder("Chrome"));
        // Tray icons give a lower-case path.
        assert_eq!(id(&app("npp", "", r"c:\program files\notepad++\notepad++.exe", "")), folder(r"{6D80}\Notepad++\notepad++.exe"));
        // Two entries share the program: only the name decides.
        assert_eq!(id(&app("prompt b", "", r"C:\Apps\shell.exe", "")), folder("b"));
        assert_eq!(id(&app("Other", "", r"C:\Apps\shell.exe", "")).as_deref(), Some(r"C:\Apps\shell.exe"));
        let store_app = r"c:\program files\windowsapps\5319275a.whatsapp_2.1.0_x64__cv1g\whatsapp.exe";
        assert_eq!(id(&app("wa", "", store_app, "")), folder("5319275A.WhatsApp_cv1g!App"));
    }

    #[test]
    fn versioned_programs_pin_their_launcher() {
        let list = [entry("Discord", "com.squirrel.Discord.Discord", r"C:\L\Discord\Update.exe")];
        let at = |name: &str, file: &str| pin_of(&list, &app(name, "", file, "")).map(|p| p.id).unwrap_or_default();
        assert!(at("Discord", r"c:\l\discord\app-1.2\discord.exe").ends_with("Discord.Discord"));
        // The same folder but another program, or the same name elsewhere.
        assert!(at("Crash handler", r"c:\l\discord\app-1.2\crash.exe").ends_with("crash.exe"));
        assert!(at("Discord", r"d:\discord\discord.exe").ends_with("discord.exe"));
    }

    #[test]
    fn a_web_app_is_not_its_browser() {
        let a = app("Mail", "Chrome._crx_abc", r"C:\Apps\chrome.exe", "");
        assert_eq!(id(&a), None);
        let mut listed = index();
        listed.push(entry("Mail", "Chrome._crx_abc", r"C:\Apps\chrome_proxy.exe"));
        assert_eq!(pin_of(&listed, &a).map(|p| p.title), Some("Mail".into()));
        // Another program with an id the index does not know is still the listed app.
        assert_eq!(id(&app("Browser", "Other.Id", r"C:\Apps\chrome.exe", "")), Some(format!("{APPS_FOLDER}Chrome")));
    }

    #[test]
    fn unlisted_apps_open_their_program() {
        let p = pin_of(&index(), &app("Tool", "", r"D:\tool.exe", "--fast")).unwrap();
        assert_eq!(p.action, Action::Run { exe: r"D:\tool.exe".into(), args: "--fast".into(), admin: false });
        assert_eq!(p.title, "Tool");
        assert!(pin_of(&index(), &app("Gone", "", r"C:\Program Files\WindowsApps\Gone_1_x64__h\g.exe", "")).is_none());
        assert!(AppRef::new("x", "", "", "").is_none());
    }

    #[test]
    fn recognises_its_pins_before_the_index_loads() {
        let npp = app("Notepad++", "", r"C:\Program Files\Notepad++\notepad++.exe", "");
        let chrome = app("Chrome", "Chrome", r"C:\Apps\chrome.exe", "");
        let mut st = BarStore::default();
        assert!(pinned_id(&st, &index(), &npp).is_none());
        st.toggle_pin(pin_of(&index(), &npp).unwrap());
        // As Ctrl+P stores it: no app key.
        st.toggle_pin(Pin { app: String::new(), ..pin_of(&index(), &chrome).unwrap() });
        for entries in [index(), Vec::new()] {
            assert!(pinned_id(&st, &entries, &npp).is_some());
            assert!(pinned_id(&st, &entries, &chrome).is_some());
        }
        assert!(pinned_id(&st, &index(), &app("Tool", "", r"D:\tool.exe", "")).is_none());
    }
}
