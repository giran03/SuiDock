//! Command Bar providers. Each one turns a query into items; `collect` asks the right
//! providers, adds pins, recents, frecency and fallbacks, and ranks what they return.
//!
//! Contract for a provider:
//! - `query`, `home`, `page` and `fallback` run on the UI thread and must stay under ~1 ms.
//!   Anything slower (COM, disk, registry trees, processes) goes through [`spawn`]: the job
//!   runs on a worker after a short debounce, its items come back through `Cx::ready`
//!   on a later `query` call with the same key, and stale jobs are dropped.
//! - Items are plain data. Launches go through `Action`s the bar runs after it closes;
//!   work that needs the provider's own state uses `Action::Call` and comes back to `act`.
//! - Destructive actions (shut down, kill, stop, delete) are wrapped in `Action::Confirm`.
//! - Nothing here logs what the user typed, copied or opened.

mod apps;
mod bookmarks;
mod calc;
mod clipboard;
mod controls;
mod dock;
mod files;
mod open;
mod perf;
pub mod productivity;
mod rdp;
mod registry;
mod run;
mod scripts;
mod services;
mod settings;
mod system;
mod terminal;
mod time;
mod switcher;
mod web;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use super::item::{Done, Item};
use super::opts::Opts;
use super::pinned;
use super::query::Query;
use super::rank;
use super::store::BarStore;
use crate::config::Config;
use crate::shell::guard;
use crate::widgets::{Kind, Note};

pub struct Cx<'a> {
    pub store: &'a BarStore,
    pub opts: &'a Opts,
    /// The settings as they were when the bar opened (read-only; change them with
    /// `app::update_config`).
    pub cfg: &'a Config,
    /// Unix seconds.
    pub now: i64,
    /// Finished async jobs: provider id → (key, items).
    pub ready: &'a Ready,
}

impl Cx<'_> {
    /// Items of the finished job `key` of `provider`, if it is the latest one.
    pub fn ready(&self, provider: &str, key: &str) -> Option<&[Item]> {
        self.ready.get(provider).filter(|(k, _)| k == key).map(|(_, v)| v.as_slice())
    }

    pub fn frecency(&self, id: &str) -> i32 {
        let uses = self.store.usage.get(id).copied().unwrap_or(0);
        rank::frecency(uses, self.store.last.get(id).copied(), self.now)
    }
}

pub trait Provider {
    /// Stable id, stored in settings, pins and `Action::Call`.
    fn id(&self) -> &'static str;
    /// Shown in the scope chip and in Customize.
    fn name(&self) -> &'static str;
    /// Material Symbol for the scope chip and Customize.
    fn icon(&self) -> &'static str;
    /// Typing this first scopes the bar to this provider ("=", ">", "file ").
    fn alias(&self) -> Option<&'static str> {
        None
    }
    /// Whether unscoped queries (and the home page) reach this provider.
    fn global(&self) -> bool {
        true
    }
    /// Items for a query with text. `q.scope` says whether the user scoped to this provider.
    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>);
    /// Items for empty text: the home page (unscoped) or this provider's own start list (scoped).
    fn home(&mut self, _q: &Query, _cx: &Cx, _limit: usize, _out: &mut Vec<Item>) {}
    /// One item shown after the ranked results of any unscoped query ("Search the web for …").
    fn fallback(&self, _q: &Query, _cx: &Cx) -> Option<Item> {
        None
    }
    /// Items of a nested page opened with `Action::Page { path, .. }`, filtered by `q.text`.
    fn page(&mut self, _path: &str, _q: &Query, _cx: &Cx, _limit: usize, _out: &mut Vec<Item>) {}
    /// Milliseconds between refreshes while page `path` is shown (live data), or None.
    fn page_tick_ms(&self, _path: &str) -> Option<u32> {
        None
    }
    /// Runs an `Action::Call { op }` made by this provider.
    fn act(&mut self, _op: &str, _cx: &Cx) -> Done {
        Done::Close
    }
    /// The apps this provider lists, as far as they are loaded.
    fn entries(&self) -> &[crate::shell::index::Entry] {
        &[]
    }
    /// Called each time the bar opens; start slow loading here.
    fn warm(&mut self) {}
    /// Any notification while the bar is open. True when this provider's items changed.
    fn notify(&mut self, _n: &Note) -> bool {
        false
    }
    /// Still loading (the bar says "Loading…" instead of "No matches").
    fn busy(&self) -> bool {
        false
    }
}

/// In the order ties and fallbacks are shown.
pub fn all() -> Vec<Box<dyn Provider>> {
    vec![
        Box::new(run::Run),
        Box::new(open::Open),
        Box::new(calc::Calc::default()),
        Box::new(apps::Apps::default()),
        Box::new(switcher::Switcher::default()),
        Box::new(settings::Settings::default()),
        Box::new(system::System::default()),
        Box::new(dock::Dock::default()),
        Box::new(controls::Controls::default()),
        Box::new(productivity::Productivity),
        Box::new(bookmarks::Bookmarks::default()),
        Box::new(scripts::Scripts::default()),
        Box::new(time::Time),
        Box::new(terminal::Terminal),
        Box::new(rdp::Rdp::default()),
        Box::new(files::Files::default()),
        Box::new(clipboard::Clipboard::default()),
        Box::new(services::Services::default()),
        Box::new(registry::Registry),
        Box::new(perf::Perf::default()),
        Box::new(web::Web),
    ]
}

/// (alias, provider id) for every enabled provider, with the user's overrides.
pub fn aliases(ps: &[Box<dyn Provider>], opts: &Opts) -> Vec<(String, &'static str)> {
    ps.iter()
        .filter(|p| opts.enabled(p.id()))
        .filter_map(|p| opts.aliases.get(p.id()).cloned().or(p.alias().map(str::to_string)).map(|a| (a, p.id())))
        .collect()
}

/// Where the bar is: unscoped, scoped to one provider, or on a provider's page.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct At {
    pub scope: Option<&'static str>,
    pub page: Option<(&'static str, String)>,
}

pub fn collect(ps: &mut [Box<dyn Provider>], at: &At, q: &Query, cx: &Cx, limit: usize) -> Vec<Item> {
    let mut out = Vec::new();
    if let Some((pid, path)) = &at.page {
        if let Some(p) = ps.iter_mut().find(|p| p.id() == *pid) {
            gather(&mut out, pid, |own| p.page(path, q, cx, limit, own));
        }
        return rank::rank(out, limit);
    }
    for p in ps.iter_mut() {
        let asked = match at.scope {
            Some(id) => p.id() == id,
            None => p.global() && cx.opts.enabled(p.id()),
        };
        if !asked {
            continue;
        }
        let id = p.id();
        gather(&mut out, id, |own| {
            if q.text.is_empty() {
                p.home(q, cx, limit, own);
            } else {
                p.query(q, cx, limit, own);
            }
        });
    }
    let ids: Vec<&'static str> = ps.iter().map(|p| p.id()).collect();
    if at.scope.is_none() && q.text.is_empty() {
        pinned::add_home(&mut out, cx, &ids);
    } else {
        pinned::lift(&mut out, at.scope, &q.text, cx, &ids);
    }
    if !q.text.is_empty() {
        for i in out.iter_mut().filter(|i| i.learn) {
            i.score += cx.frecency(&i.id);
        }
    }
    let mut ranked = rank::rank(out, limit);
    if at.scope.is_none() && !q.text.is_empty() {
        for p in ps.iter().filter(|p| p.global() && cx.opts.enabled(p.id())) {
            if let Some(mut f) = guard::isolate(|| p.fallback(q, cx)).flatten() {
                f.provider = p.id();
                if !ranked.iter().any(|i| i.id == f.id) {
                    ranked.push(f);
                }
            }
        }
    }
    ranked
}

/// Adds the rows one provider makes to `out`. It fills a list of its own, so capping or
/// sorting it cannot touch the others' rows, and if it panics only its rows are missing.
fn gather(out: &mut Vec<Item>, id: &'static str, fill: impl FnOnce(&mut Vec<Item>)) {
    let rows = guard::isolate(|| {
        let mut own = Vec::new();
        fill(&mut own);
        own
    });
    match rows {
        Some(rows) => out.extend(rows.into_iter().map(|mut i| {
            i.provider = id;
            i
        })),
        None => crate::log(&format!("command bar: results from {id} skipped after a fault")),
    }
}

/// A finished async job, posted as `Event::Data { kind: Kind::Search, .. }`.
pub struct Async {
    pub provider: &'static str,
    pub key: String,
    pub items: Vec<Item>,
}

/// Latest requested key per provider; a job whose key is no longer latest is dropped.
static LATEST: Mutex<Vec<(&'static str, String)>> = Mutex::new(Vec::new());
static RUNNING: AtomicUsize = AtomicUsize::new(0);

fn latest_is(provider: &'static str, key: &str) -> bool {
    LATEST.lock().map(|l| l.iter().any(|(p, k)| *p == provider && k == key)).unwrap_or(false)
}

/// Runs `job` on a worker after `debounce_ms`, unless the same key is already the latest
/// request of `provider`. Its items reach the provider through `Cx::ready(provider, key)`.
pub fn spawn(provider: &'static str, key: String, debounce_ms: u64, job: impl FnOnce() -> Vec<Item> + Send + 'static) {
    {
        let Ok(mut l) = LATEST.lock() else { return };
        if l.iter().any(|(p, k)| *p == provider && *k == key) {
            return;
        }
        l.retain(|(p, _)| *p != provider);
        l.push((provider, key.clone()));
    }
    RUNNING.fetch_add(1, Ordering::SeqCst);
    let started = std::thread::Builder::new().name(format!("suidock-bar-{provider}")).spawn(move || {
        // Counts down even if the job panics.
        struct Done;
        impl Drop for Done {
            fn drop(&mut self) {
                RUNNING.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let _done = Done;
        if debounce_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(debounce_ms));
        }
        if latest_is(provider, &key) {
            let items = job();
            if latest_is(provider, &key) {
                crate::events::post_data(Kind::Search, Async { provider, key, items });
            }
        }
    });
    if started.is_err() {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        forget(provider);
    }
}

/// Forgets the latest key of `provider`, so the same query runs again (after a refresh).
pub fn forget(provider: &'static str) {
    if let Ok(mut l) = LATEST.lock() {
        l.retain(|(p, _)| *p != provider);
    }
}

/// Forgets every latest key (the bar closed; its results were dropped).
pub fn reset() {
    if let Ok(mut l) = LATEST.lock() {
        l.clear();
    }
}

/// True while any async job is running.
pub fn searching() -> bool {
    RUNNING.load(Ordering::SeqCst) > 0
}

/// Percent-encodes `s` for a URL query value.
pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Finished async jobs by provider id: (key, items).
pub type Ready = HashMap<&'static str, (String, Vec<Item>)>;

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::shell::index::Entry;

    /// Empty store, default options and no async results, for providers' tests.
    pub fn cx_parts() -> (BarStore, Opts, Ready) {
        (BarStore::default(), Opts::default(), HashMap::new())
    }

    fn with_apps(names: &[&str]) -> Vec<Box<dyn Provider>> {
        let entries = names.iter().map(|n| Entry { name: n.to_string(), target: format!(r"shell:AppsFolder\{n}"), ..Default::default() }).collect();
        vec![Box::new(run::Run), Box::new(open::Open), Box::new(apps::Apps::with(entries)), Box::new(settings::Settings::default())]
    }

    fn titles_in(ps: &mut [Box<dyn Provider>], at: &At, text: &str, store: &BarStore) -> Vec<String> {
        let opts = Opts::default();
        let ready = HashMap::new();
        let q = Query { raw: text.into(), text: text.trim().into(), scope: at.scope };
        collect(ps, at, &q, &Cx { store, opts: &opts, cfg: &Config::default(), now: 0, ready: &ready }, 8).into_iter().map(|i| i.title).collect()
    }

    fn titles(ps: &mut [Box<dyn Provider>], text: &str, store: &BarStore) -> Vec<String> {
        let opts = Opts::default();
        let q = Query::parse(text, &aliases(ps, &opts));
        titles_in(ps, &At { scope: q.scope, page: None }, &q.text, store)
    }

    #[test]
    fn settings_rank_below_apps() {
        let mut ps = with_apps(&["Sound Recorder"]);
        let t = titles(&mut ps, "sound", &BarStore::default());
        assert_eq!(t[0], "Sound Recorder");
        assert!(t.contains(&"Sound settings".to_string()));
    }

    #[test]
    fn run_alias_scopes_to_run_only() {
        let mut ps = with_apps(&["ping tool"]);
        assert_eq!(titles(&mut ps, "> ping 1.1.1.1", &BarStore::default()), ["ping 1.1.1.1"]);
    }

    #[test]
    fn paths_and_urls_come_first() {
        let mut ps = with_apps(&["Calculator"]);
        assert_eq!(titles(&mut ps, "C:\\Windows", &BarStore::default())[0], "C:\\Windows");
        assert_eq!(titles(&mut ps, "https://example.org", &BarStore::default())[0], "https://example.org");
    }

    #[test]
    fn home_lists_pins_then_apps_by_use() {
        let mut ps = with_apps(&["Alpha", "Beta", "Gamma"]);
        let mut store = BarStore::default();
        store.usage.insert(r"shell:AppsFolder\Gamma".to_string(), 5);
        store.usage.insert(r"shell:AppsFolder\Beta".to_string(), 2);
        assert_eq!(titles(&mut ps, "", &store), ["Gamma", "Beta", "Alpha"]);
        store.pins.push(crate::bar::store::Pin {
            id: r"shell:AppsFolder\Alpha".into(),
            title: "Alpha".into(),
            subtitle: "App".into(),
            icon: crate::bar::item::Icon::sym("apps"),
            provider: "apps".into(),
            action: crate::bar::item::Action::Open(r"shell:AppsFolder\Alpha".into()),
            app: String::new(),
        });
        assert_eq!(titles(&mut ps, "", &store), ["Alpha", "Gamma", "Beta"]);
    }

    #[test]
    fn frecency_lifts_a_used_app() {
        let mut ps = with_apps(&["Notepad", "Notepad++"]);
        let mut store = BarStore::default();
        assert_eq!(titles(&mut ps, "notep", &store)[0], "Notepad");
        store.usage.insert(r"shell:AppsFolder\Notepad++".to_string(), 30);
        store.last.insert(r"shell:AppsFolder\Notepad++".to_string(), 0);
        assert_eq!(titles(&mut ps, "notep", &store)[0], "Notepad++");
    }

    #[test]
    fn disabled_provider_is_skipped_unless_scoped() {
        let mut ps = with_apps(&["Sound Recorder"]);
        let mut opts = Opts::default();
        opts.set_enabled("settings", false);
        let (store, ready) = (BarStore::default(), HashMap::new());
        let q = Query { raw: "sound".into(), text: "sound".into(), scope: None };
        let got = collect(&mut ps, &At::default(), &q, &Cx { store: &store, opts: &opts, cfg: &Config::default(), now: 0, ready: &ready }, 8);
        assert!(got.iter().all(|i| i.provider != "settings"));
        assert!(got.iter().all(|i| !i.provider.is_empty()));
    }

    fn app_pin(name: &str) -> crate::bar::store::Pin {
        let target = format!(r"shell:AppsFolder\{name}");
        crate::bar::store::Pin { id: target.clone(), title: name.into(), subtitle: "App".into(), icon: crate::bar::item::Icon::sym("apps"), provider: "apps".into(), action: crate::bar::item::Action::Open(target), app: String::new() }
    }

    #[test]
    fn a_pinned_result_rises_among_its_equals() {
        let mut ps = with_apps(&["Note One", "Note Two"]);
        let mut store = BarStore::default();
        assert_eq!(titles(&mut ps, "note", &store)[0], "Note One");
        store.pins.push(app_pin("Note Two"));
        assert_eq!(titles(&mut ps, "note", &store)[0], "Note Two");
    }

    #[test]
    fn a_pinned_home_row_keeps_the_apps_other_actions() {
        let mut ps = with_apps(&["Alpha"]);
        let mut store = BarStore::default();
        store.pins.push(app_pin("Alpha"));
        let (opts, ready) = (Opts::default(), HashMap::new());
        let q = Query { raw: String::new(), text: String::new(), scope: None };
        let got = collect(&mut ps, &At::default(), &q, &Cx { store: &store, opts: &opts, cfg: &Config::default(), now: 0, ready: &ready }, 8);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].mark, crate::bar::item::Mark::Pinned);
        assert!(got[0].more.iter().any(|m| m.label == "Run as administrator"));
    }

    /// Fills the list the way a broad search does.
    struct Many;
    impl Provider for Many {
        fn id(&self) -> &'static str {
            "many"
        }
        fn name(&self) -> &'static str {
            "Many"
        }
        fn icon(&self) -> &'static str {
            "apps"
        }
        fn query(&mut self, _q: &Query, _cx: &Cx, _limit: usize, out: &mut Vec<Item>) {
            out.extend((0..40).map(|i| Item::new(format!("many:{i}"), format!("abc {i}"), "", crate::bar::item::Icon::sym("apps"), crate::bar::item::Action::Copy(String::new()))));
        }
    }

    /// Typing used to crash the app: a provider that capped its own results cut the shared
    /// list, removing rows that were there before it ran.
    #[test]
    fn a_provider_capping_its_results_leaves_the_others_alone() {
        let mut ps: Vec<Box<dyn Provider>> = vec![Box::new(Many), Box::new(Many), Box::new(rdp::Rdp::default()), Box::new(scripts::Scripts::default())];
        let (store, opts, ready) = cx_parts();
        let q = Query { raw: "abc".into(), text: "abc".into(), scope: None };
        let got = collect(&mut ps, &At::default(), &q, &Cx { store: &store, opts: &opts, cfg: &Config::default(), now: 0, ready: &ready }, 60);
        assert!(got.iter().any(|i| i.provider == "many"));
    }

    /// One faulty provider must not take the others, or the app, down with it.
    struct Faulty;
    impl Provider for Faulty {
        fn id(&self) -> &'static str {
            "faulty"
        }
        fn name(&self) -> &'static str {
            "Faulty"
        }
        fn icon(&self) -> &'static str {
            "apps"
        }
        fn query(&mut self, _q: &Query, _cx: &Cx, _limit: usize, out: &mut Vec<Item>) {
            out.clear();
            panic!("provider fault (expected by this test)");
        }
        fn fallback(&self, _q: &Query, _cx: &Cx) -> Option<Item> {
            panic!("fallback fault (expected by this test)");
        }
    }

    #[test]
    fn a_faulty_provider_only_loses_its_own_rows() {
        let mut ps: Vec<Box<dyn Provider>> = vec![Box::new(Many), Box::new(Faulty), Box::new(web::Web)];
        let (store, opts, ready) = cx_parts();
        let q = Query { raw: "abc".into(), text: "abc".into(), scope: None };
        let got = collect(&mut ps, &At::default(), &q, &Cx { store: &store, opts: &opts, cfg: &Config::default(), now: 0, ready: &ready }, 60);
        assert_eq!(got.iter().filter(|i| i.provider == "many").count(), 40);
        assert!(got.iter().all(|i| i.provider != "faulty"));
    }

    /// Types awkward text one character at a time through every provider that only parses
    /// it (none of these run anything while being asked for rows).
    #[test]
    fn awkward_typing_never_panics() {
        let mut ps: Vec<Box<dyn Provider>> = vec![
            Box::new(run::Run),
            Box::new(open::Open),
            Box::new(calc::Calc::default()),
            Box::new(time::Time),
            Box::new(registry::Registry),
            Box::new(rdp::Rdp::default()),
            Box::new(scripts::Scripts::default()),
            Box::new(productivity::Productivity),
            Box::new(settings::Settings::default()),
            Box::new(web::Web),
        ];
        let long = "9".repeat(400);
        let deep = "(".repeat(199);
        let texts = [
            "in 100000 years", "100000 months ago", "in 100000 hours", "9999999999999", "0000000000", "262143-12-31", "-262144-01-01",
            "1e999999999", "0x", "0xffffffffffffffffff", "2^2^2^2^2", "1/0", "((((1", "min(,)", "%", "%%%", "%é%", "~é", "\\", "C:é",
            "\"unclosed", "> \"", "timer 99999999999999999999h", "timer 18446744073709551615m", "timer 1:99999999999999999999",
            "todo  ", "note é", "HKCU\\\\é", "computer\\", "a\u{3000}b", "a\u{a0}b", "İİİ ǰ ﬃ ẞ", "👩‍👩‍👧‍👦 e\u{301}", "‏עברית", "http://", "....", ":::", "?? ", "= ", ") ",
            long.as_str(), deep.as_str(),
        ];
        let (store, opts, ready) = cx_parts();
        let cfg = Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 1_700_000_000, ready: &ready };
        let aliases = aliases(&ps, &opts);
        for text in texts {
            let mut typed = String::new();
            for c in text.chars() {
                typed.push(c);
                let q = Query::parse(&typed, &aliases);
                // Each provider directly, so the safety net in `collect` hides nothing.
                for p in ps.iter_mut() {
                    for scope in [None, Some(p.id())] {
                        let q = Query { scope, ..q.clone() };
                        let mut out = Vec::new();
                        p.query(&q, &cx, 60, &mut out);
                        let _ = p.fallback(&q, &cx);
                    }
                }
            }
        }
    }

    #[test]
    fn url_encoding() {
        assert_eq!(url_encode("a b&c/é"), "a+b%26c%2F%C3%A9");
    }
}
