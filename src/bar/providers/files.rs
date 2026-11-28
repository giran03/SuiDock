//! "file <text>": searches the Windows Search index under the user's profile. The text is
//! parsed as AQS ("kind:doc budget") and handed to a shell search folder
//! (`ISearchFolderItemFactory`, no OLE DB), enumerated on a worker and capped at 50 results
//! or 1.5 s. A parsed `search-ms:` URL does not work for this: its folder refuses to
//! enumerate (E_UNEXPECTED) outside an Explorer view. Unscoped queries only get a fallback
//! row that scopes the bar here.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::core::{w, HSTRING, PWSTR};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Search::{ICondition, IQueryParser, IQueryParserManager, QueryParserManager, SQRO_DONT_SPLIT_WORDS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_Profile, IEnumShellItems, ISearchFolderItemFactory, IShellItem, IShellItemArray, SHCreateShellItemArrayFromShellItem, SHGetKnownFolderItem,
    SearchFolderItemFactory, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
};

use super::{Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;

const ID: &str = "files";
const ALIAS: &str = "file ";
const MAX_RESULTS: usize = 50;
const TIME_LIMIT: Duration = Duration::from_millis(1_500);
const DEBOUNCE_MS: u64 = 150;
/// Longer queries are cut; the index does not need more to find a file.
const MAX_QUERY: usize = 200;
/// LANG_USER_DEFAULT: AQS keywords ("kind:", "date:") in the user's language.
const LANG_USER_DEFAULT: u16 = 0x0400;
const SEARCH_SETTINGS: &str = "ms-settings:cortana-windowssearch";
const RUNNABLE: [&str; 5] = ["exe", "bat", "cmd", "com", "msi"];

#[derive(Default)]
pub struct Files {
    loading: bool,
}

impl Provider for Files {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Files"
    }

    fn icon(&self) -> &'static str {
        "draft"
    }

    fn alias(&self) -> Option<&'static str> {
        Some(ALIAS)
    }

    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope != Some(ID) || q.text.is_empty() {
            return;
        }
        match cx.ready(ID, &q.text) {
            Some(items) => {
                self.loading = false;
                out.extend(items.iter().take(limit.max(2)).cloned());
            }
            None => {
                self.loading = true;
                let text = q.text.clone();
                super::spawn(ID, text.clone(), DEBOUNCE_MS, move || search(&text));
            }
        }
    }

    fn fallback(&self, q: &Query, cx: &Cx) -> Option<Item> {
        if q.text.is_empty() {
            return None;
        }
        let alias = cx.opts.aliases.get(ID).map(String::as_str).unwrap_or(ALIAS);
        let title = format!("Search files for \"{}\"", q.text);
        Some(Item::new("files:search", title, "Windows Search", Icon::sym("search"), Action::SetQuery(format!("{alias}{}", q.text))))
    }

    fn busy(&self) -> bool {
        self.loading && super::searching()
    }
}

/// AQS for `text`: control characters dropped, cut at `MAX_QUERY` characters, a dangling
/// `"` and unbalanced parentheses removed (they make the parser fail). None when nothing
/// is left.
fn aqs(text: &str) -> Option<String> {
    let mut clean: String = text.chars().filter(|c| !c.is_control()).take(MAX_QUERY).collect();
    if clean.matches('"').count() % 2 == 1 {
        if let Some(i) = clean.rfind('"') {
            clean.remove(i);
        }
    }
    let mut out = String::with_capacity(clean.len());
    let (mut depth, mut quoted) = (0usize, false);
    for c in clean.chars() {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted && depth == 0 => continue,
            ')' if !quoted => depth -= 1,
            _ => {}
        }
        out.push(c);
    }
    if depth > 0 {
        out = out.replace(['(', ')'], " ");
    }
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_string())
}

/// Runs on a worker: the index's matches for `text` as items, or the "nothing found" rows.
fn search(text: &str) -> Vec<Item> {
    let paths = aqs(text).map(|q| enumerate(&q)).unwrap_or_default();
    if paths.is_empty() {
        return nothing_found();
    }
    paths.iter().enumerate().map(|(i, p)| file_item(p, 10_000 - i as i32)).collect()
}

/// File-system paths of the search's results. The first ones can take a second and a search
/// the index cannot answer far longer, so enumeration runs on its own thread and is
/// abandoned after `TIME_LIMIT`.
fn enumerate(query: &str) -> Vec<String> {
    // Threads abandoned at the time limit stay blocked until Windows Search answers; never
    // keep more than two of them around.
    static LIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    use std::sync::atomic::Ordering::SeqCst;
    if LIVE.fetch_add(1, SeqCst) >= 2 {
        LIVE.fetch_sub(1, SeqCst);
        return Vec::new();
    }
    let (tx, rx) = mpsc::channel();
    let query = query.to_string();
    let started = std::thread::Builder::new().name("suidock-bar-files-enum".into()).spawn(move || unsafe {
        struct Live;
        impl Drop for Live {
            fn drop(&mut self) {
                LIVE.fetch_sub(1, SeqCst);
            }
        }
        let _live = Live;
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Some(items) = search_folder(&query).and_then(|f| f.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems).ok()) else { return };
        for _ in 0..MAX_RESULTS {
            let mut got = [None];
            let mut n = 0;
            if items.Next(&mut got, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(item) = got[0].take() else { break };
            // A closed channel means the caller gave up: stop.
            if let Some(p) = fs_path(&item) {
                if tx.send(p).is_err() {
                    break;
                }
            }
        }
    });
    if started.is_err() {
        LIVE.fetch_sub(1, SeqCst);
        return Vec::new();
    }
    let deadline = Instant::now() + TIME_LIMIT;
    let mut out = Vec::new();
    while out.len() < MAX_RESULTS {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(p) => out.push(p),
            Err(_) => break,
        }
    }
    out
}

/// A shell search folder for the AQS `query` over the user's profile.
unsafe fn search_folder(query: &str) -> Option<IShellItem> {
    let manager: IQueryParserManager = CoCreateInstance(&QueryParserManager, None, CLSCTX_INPROC_SERVER).ok()?;
    let parser: IQueryParser = manager.CreateLoadedParser(w!("SystemIndex"), LANG_USER_DEFAULT).ok()?;
    manager.InitializeOptions(false, true, &parser).ok()?;
    let solution = parser.Parse(&HSTRING::from(query), None).ok()?;
    let mut condition: Option<ICondition> = None;
    solution.GetQuery(Some(&mut condition), None).ok()?;
    let now = GetLocalTime();
    let resolved = solution.Resolve(&condition?, SQRO_DONT_SPLIT_WORDS, Some(&now)).ok()?;
    let factory: ISearchFolderItemFactory = CoCreateInstance(&SearchFolderItemFactory, None, CLSCTX_INPROC_SERVER).ok()?;
    factory.SetDisplayName(w!("Search")).ok()?;
    factory.SetCondition(&resolved).ok()?;
    let profile: IShellItem = SHGetKnownFolderItem(&FOLDERID_Profile, KF_FLAG_DEFAULT, None).ok()?;
    let scope: IShellItemArray = SHCreateShellItemArrayFromShellItem(&profile).ok()?;
    factory.SetScope(&scope).ok()?;
    factory.GetShellItem().ok()
}

unsafe fn fs_path(item: &IShellItem) -> Option<String> {
    let p: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s.filter(|s| !s.is_empty())
}

fn nothing_found() -> Vec<Item> {
    vec![
        Item::new("files:none", "Windows Search found nothing", "Check that the folder is indexed", Icon::sym("search_off"), Action::Open(SEARCH_SETTINGS.into()))
            .score(2),
        Item::new("files:settings", "Open Windows Search settings", "Settings", Icon::sym("settings"), Action::Open(SEARCH_SETTINGS.into())).score(1),
    ]
}

/// Name and parent folder of `path` (the whole path when it has no parent).
fn split_path(path: &str) -> (String, String) {
    let p = Path::new(path);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string());
    let folder = p.parent().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    (name, folder)
}

/// Extensions that run code when opened.
const RISKY: [&str; 16] = ["exe", "com", "bat", "cmd", "msi", "scr", "pif", "hta", "js", "jse", "vbs", "vbe", "wsf", "ps1", "lnk", "cpl"];

/// Opening a program or script from search results asks first; documents open directly.
fn open_action(path: &str, is_dir: bool) -> Action {
    let risky = !is_dir && Path::new(path).extension().and_then(|e| e.to_str()).is_some_and(|e| RISKY.iter().any(|r| r.eq_ignore_ascii_case(e)));
    let open = Action::Open(path.to_string());
    if risky {
        let name = Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        Action::confirm(&format!("Run {name}?"), open)
    } else {
        open
    }
}

fn is_runnable(path: &str) -> bool {
    Path::new(path).extension().and_then(|e| e.to_str()).is_some_and(|e| RUNNABLE.iter().any(|r| r.eq_ignore_ascii_case(e)))
}

/// "12.3 MB" style size.
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.1} {}", UNITS[u])
}

/// Built on the worker: reads the file's metadata for the details pane.
fn file_item(path: &str, score: i32) -> Item {
    let (name, folder) = split_path(path);
    let meta = std::fs::metadata(path).ok();
    let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
    let mut it = Item::new(format!("files:{path}"), name, folder, Icon::shell(path, if is_dir { "folder" } else { "draft" }), open_action(path, is_dir))
        .score(score)
        .learn()
        .more("Show in File Explorer", Some("Ctrl+Shift+E"), Action::Reveal(path.to_string()))
        .more("Copy path", Some("Ctrl+Shift+C"), Action::Copy(path.to_string()));
    if !is_dir {
        it = it.more("Open with…", None, Action::run("rundll32.exe", &format!("shell32.dll,OpenAs_RunDLL \"{path}\"")));
    }
    if !is_dir && is_runnable(path) {
        it = it.more("Run as administrator", Some("Ctrl+Enter"), Action::Run { exe: path.to_string(), args: String::new(), admin: true });
    }
    it = it.detail("Path", path);
    if let Some(m) = meta {
        if !is_dir {
            it = it.detail("Size", human_size(m.len()));
        }
        if let Ok(t) = m.modified() {
            it = it.detail("Modified", chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string());
        }
    }
    it
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aqs_keeps_syntax_and_balances() {
        assert_eq!(aqs("  kind:doc budget "), Some("kind:doc budget".into()));
        assert_eq!(aqs(r#""annual report" 2024"#), Some(r#""annual report" 2024"#.into()));
        assert_eq!(aqs(r#""unclosed"#), Some("unclosed".into()));
        assert_eq!(aqs("a) (b"), Some("a  b".into()));
        assert_eq!(aqs("(a OR b)"), Some("(a OR b)".into()));
        assert_eq!(aqs(r#""(x""#), Some(r#""(x""#.into()));
    }

    #[test]
    fn aqs_drops_controls_and_empty() {
        assert_eq!(aqs("a\nb\t"), Some("ab".into()));
        assert_eq!(aqs("  \r\n "), None);
        assert_eq!(aqs(&"x".repeat(500)).map(|q| q.len()), Some(MAX_QUERY));
    }

    #[test]
    fn splits_name_and_folder() {
        assert_eq!(split_path(r"C:\Users\a\doc.txt"), ("doc.txt".into(), r"C:\Users\a".into()));
        assert_eq!(split_path(r"C:\"), (r"C:\".into(), String::new()));
    }

    #[test]
    fn runnable_and_sizes() {
        assert!(is_runnable(r"C:\x\Setup.EXE"));
        assert!(is_runnable(r"C:\x\a.bat"));
        assert!(!is_runnable(r"C:\x\a.txt"));
        assert!(!is_runnable(r"C:\x\exe"));
        assert_eq!(human_size(10), "10 bytes");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MB");
    }

    #[test]
    fn fallback_scopes_to_files() {
        let (store, opts, ready) = super::super::tests::cx_parts();
        let cfg = crate::config::Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 0, ready: &ready };
        let q = Query { raw: "budget".into(), text: "budget".into(), scope: None };
        let f = Files::default().fallback(&q, &cx).expect("fallback");
        assert_eq!(f.action, Action::SetQuery("file budget".into()));
        let mut out = Vec::new();
        Files::default().query(&q, &cx, 8, &mut out);
        assert!(out.is_empty());
    }

    /// Needs the Windows Search service; prints only a count.
    #[test]
    #[ignore]
    fn live_index_search() {
        let t = Instant::now();
        let n = aqs("readme").map(|q| enumerate(&q).len()).unwrap_or(0);
        println!("files found: {n} in {:?}", t.elapsed());
    }
}
