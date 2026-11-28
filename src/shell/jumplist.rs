//! Recent items for an app's context menu. `IApplicationDocumentLists` (ADLT_RECENT) is a
//! COM call into the shell's destination store, so it runs on a worker when the pointer
//! hovers an app; the result comes back as `Event::Data(Kind::Apps, Fetched)` and is kept
//! per AUMID for 30 s so the (synchronous) menu can read it. Names are shown, never logged.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Shell::Common::IObjectArray;
use windows::Win32::UI::Shell::{
    ApplicationDocumentLists, IApplicationDocumentLists, IShellItem, ADLT_RECENT, SIGDN, SIGDN_DESKTOPABSOLUTEPARSING,
    SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
};

use crate::events;
use crate::widgets::Kind;

const TTL: Duration = Duration::from_secs(30);
const MAX_ITEMS: u32 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub path: String,
}

/// Worker result for one AUMID.
#[derive(Debug)]
pub struct Fetched {
    pub aumid: String,
    pub items: Vec<Item>,
}

struct Entry {
    at: Instant,
    items: Vec<Item>,
}

thread_local! {
    static CACHE: RefCell<HashMap<String, Entry>> = RefCell::new(HashMap::new());
    static INFLIGHT: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

fn key(aumid: &str) -> String {
    aumid.to_lowercase()
}

/// A cache entry taken at `at` is still usable at `now`.
fn fresh(at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(at) < TTL
}

/// Starts a worker for `aumid` unless a fresh list is cached or one is already running.
pub fn prefetch(aumid: &str) {
    if aumid.is_empty() {
        return;
    }
    let k = key(aumid);
    let now = Instant::now();
    if CACHE.with(|c| c.borrow().get(&k).is_some_and(|e| fresh(e.at, now))) {
        return;
    }
    if !INFLIGHT.with(|f| f.borrow_mut().insert(k)) {
        return;
    }
    let aumid = aumid.to_string();
    std::thread::spawn(move || {
        let items = fetch(&aumid).unwrap_or_default();
        events::post_data(Kind::Apps, Fetched { aumid, items });
    });
}

/// Stores a worker result (every Apps widget calls this; it is idempotent).
pub fn store(f: &Fetched) {
    let k = key(&f.aumid);
    INFLIGHT.with(|s| s.borrow_mut().remove(&k));
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let now = Instant::now();
        c.retain(|_, e| fresh(e.at, now));
        c.insert(k, Entry { at: now, items: f.items.clone() });
    });
}

/// The cached recent items for `aumid` (empty when unknown or expired).
pub fn cached(aumid: &str) -> Vec<Item> {
    let now = Instant::now();
    CACHE.with(|c| c.borrow().get(&key(aumid)).filter(|e| fresh(e.at, now)).map(|e| e.items.clone()).unwrap_or_default())
}

fn name_of(item: &IShellItem, sigdn: SIGDN) -> Option<String> {
    unsafe {
        let p = item.GetDisplayName(sigdn).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

fn fetch(aumid: &str) -> windows::core::Result<Vec<Item>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let lists: IApplicationDocumentLists = CoCreateInstance(&ApplicationDocumentLists, None, CLSCTX_INPROC_SERVER)?;
        lists.SetAppID(&HSTRING::from(aumid))?;
        let arr: IObjectArray = lists.GetList(ADLT_RECENT, MAX_ITEMS)?;
        let mut out = Vec::new();
        for i in 0..arr.GetCount()? {
            let Ok(item) = arr.GetAt::<IShellItem>(i) else { continue };
            let Some(path) = name_of(&item, SIGDN_FILESYSPATH).or_else(|| name_of(&item, SIGDN_DESKTOPABSOLUTEPARSING)) else { continue };
            let name = name_of(&item, SIGDN_NORMALDISPLAY).unwrap_or_else(|| path.clone());
            out.push(Item { name, path });
        }
        Ok(out)
    }
}

/// Menu label: trimmed to `max` characters with an ellipsis, `&` escaped for menus.
pub fn label(name: &str, max: usize) -> String {
    let short: String = if name.chars().count() > max {
        name.chars().take(max.saturating_sub(1)).chain(std::iter::once('…')).collect()
    } else {
        name.to_string()
    };
    short.replace('&', "&&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_expiry() {
        let t0 = Instant::now();
        assert!(fresh(t0, t0));
        assert!(fresh(t0, t0 + Duration::from_secs(29)));
        assert!(!fresh(t0, t0 + Duration::from_secs(30)));
        assert!(!fresh(t0, t0 + Duration::from_secs(90)));
    }

    #[test]
    fn store_and_read_back() {
        let f = Fetched { aumid: "Pkg!App".into(), items: vec![Item { name: "a".into(), path: "C:\\a.txt".into() }] };
        store(&f);
        assert_eq!(cached("pkg!app").len(), 1);
        assert!(cached("other").is_empty());
    }

    #[test]
    fn labels() {
        assert_eq!(label("a&b", 10), "a&&b");
        assert_eq!(label("abcdef", 4), "abc…");
    }
}
