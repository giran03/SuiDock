//! "clip <text>": clipboard history. Reads Windows clipboard history (Win+V) on a worker;
//! when that is off, empty or refused, uses SuiDock's own history (`shell::clips`, kept
//! only while the Clipboard widget is on the dock). Text only; nothing new is stored and
//! nothing copied is ever logged.

use windows::ApplicationModel::DataTransfer::{Clipboard as WinClipboard, ClipboardHistoryItem, ClipboardHistoryItemsResultStatus, StandardDataFormats};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

use super::{Cx, Provider};
use crate::bar::item::{Action, Done, Icon, Item};
use crate::bar::query::Query;
use crate::shell::clips;
use crate::widgets::{Kind, Note};

const ID: &str = "clipboard";
const HOME_COUNT: usize = 30;
const TITLE_CHARS: usize = 120;
const HISTORY_SETTINGS: &str = "ms-settings:clipboard";
/// Seconds between 1601-01-01 (WinRT `DateTime`) and 1970-01-01.
const EPOCH_GAP: i64 = 11_644_473_600;

#[derive(Default)]
pub struct Clipboard {
    /// Bumped after a delete so the next query fetches the history again.
    generation: u32,
    /// A Windows history item to delete on the next fetch (its id).
    delete: Option<String>,
    loading: bool,
}

/// One text entry of either history.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    Windows { id: String, when: i64 },
    SuiDock(u64),
}

impl Clipboard {
    fn key(&self) -> String {
        format!("history:{}", self.generation)
    }
}

impl Provider for Clipboard {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Clipboard history"
    }

    fn icon(&self) -> &'static str {
        "content_paste"
    }

    fn alias(&self) -> Option<&'static str> {
        Some("clip ")
    }

    fn global(&self) -> bool {
        false
    }

    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let all = self.history(cx);
        out.extend(filter(&all, &q.text).into_iter().take(limit));
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope != Some(ID) {
            return;
        }
        let all = self.history(cx);
        if all.is_empty() && !self.loading {
            out.push(Item::new("clipboard:off", "Clipboard history is empty or off", "Turn on clipboard history in Settings", Icon::sym("content_paste_off"), Action::Open(HISTORY_SETTINGS.into())));
            return;
        }
        out.extend(all.into_iter().take(limit.min(HOME_COUNT)));
    }

    fn act(&mut self, op: &str, _cx: &Cx) -> Done {
        let Some(target) = op.strip_prefix("del:") else { return Done::Close };
        if let Some(id) = target.strip_prefix("w:") {
            self.delete = Some(id.to_string());
        } else if let Some(id) = target.strip_prefix("s:").and_then(|s| s.parse::<u64>().ok()) {
            clips::remove(id);
        }
        self.generation = self.generation.wrapping_add(1);
        super::forget(ID);
        Done::Refresh
    }

    fn notify(&mut self, n: &Note) -> bool {
        matches!(n, Note::Event(crate::events::Event::Data { kind: Kind::Clipboard, .. }))
    }

    fn busy(&self) -> bool {
        self.loading
    }
}

impl Clipboard {
    /// Every entry, newest first: Windows history when the worker found any, else SuiDock's;
    /// nothing while the worker runs.
    fn history(&mut self, cx: &Cx) -> Vec<Item> {
        let key = self.key();
        match cx.ready(ID, &key) {
            Some(items) if !items.is_empty() => {
                self.loading = false;
                items.to_vec()
            }
            Some(_) => {
                self.loading = false;
                suidock_items(cx.now)
            }
            None => {
                self.loading = true;
                let delete = self.delete.take();
                super::spawn(ID, key, 0, move || windows_items(delete.as_deref()));
                Vec::new()
            }
        }
    }
}

fn suidock_items(now: i64) -> Vec<Item> {
    clips::snapshot().into_iter().filter_map(|c| Some(item(c.text?, Source::SuiDock(c.id), now))).collect()
}

/// Runs on a worker (its own fresh thread: the clipboard classes need a single-threaded
/// apartment). Empty when Windows history is off, refused or has no text.
fn windows_items(delete: Option<&str>) -> Vec<Item> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let now = chrono::Utc::now().timestamp();
    let Some(list) = windows_history() else { return Vec::new() };
    let mut out = Vec::new();
    for h in list {
        let Ok(id) = h.Id().map(|s| s.to_string()) else { continue };
        if delete == Some(id.as_str()) {
            let _ = WinClipboard::DeleteItemFromHistory(&h);
            continue;
        }
        let Some(text) = text_of(&h) else { continue };
        let when = h.Timestamp().map(|t| t.UniversalTime / 10_000_000 - EPOCH_GAP).unwrap_or(now);
        out.push(item(text, Source::Windows { id, when }, now));
    }
    out
}

fn windows_history() -> Option<Vec<ClipboardHistoryItem>> {
    if !WinClipboard::IsHistoryEnabled().ok()? {
        return None;
    }
    let r = WinClipboard::GetHistoryItemsAsync().ok()?.get().ok()?;
    if r.Status().ok()? != ClipboardHistoryItemsResultStatus::Success {
        return None;
    }
    Some(r.Items().ok()?.into_iter().collect())
}

fn text_of(h: &ClipboardHistoryItem) -> Option<String> {
    let content = h.Content().ok()?;
    if !content.Contains(&StandardDataFormats::Text().ok()?).ok()? {
        return None;
    }
    let t = content.GetTextAsync().ok()?.get().ok()?.to_string();
    (!t.trim().is_empty()).then_some(t)
}

fn item(text: String, src: Source, now: i64) -> Item {
    let (id, subtitle, del) = match &src {
        Source::Windows { id, when } => (format!("clipboard:w:{id}"), format!("Windows clipboard · {}", ago(now - when)), format!("del:w:{id}")),
        Source::SuiDock(n) => (format!("clipboard:s:{n}"), "SuiDock clipboard".to_string(), format!("del:s:{n}")),
    };
    Item::new(id, title(&text), subtitle, Icon::sym("content_paste"), Action::Paste(text.clone()))
        .more("Copy", Some("Ctrl+Shift+C"), Action::Copy(text.clone()))
        .more("Delete from history", Some("Ctrl+Delete"), Action::confirm("Delete from clipboard history?", Action::call(ID, &del)))
        .detail("Characters", text.chars().count().to_string())
}

/// The first non-empty line, trimmed and cut at `TITLE_CHARS` characters.
fn title(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let mut t: String = line.chars().take(TITLE_CHARS).collect();
    if line.chars().count() > TITLE_CHARS {
        t.push('…');
    }
    t
}

/// "Just now", "5 min ago", "3 h ago", "2 days ago".
fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => "Just now".into(),
        s if s < 3_600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3_600),
        s if s < 2 * 86_400 => "Yesterday".into(),
        s => format!("{} days ago", s / 86_400),
    }
}

/// The text an entry pastes.
fn paste_text(it: &Item) -> &str {
    match &it.action {
        Action::Paste(t) => t,
        _ => "",
    }
}

/// Entries matching `q`, newest first: substring matches (case-insensitive) rank above
/// fuzzy matches of the title. All entries for empty text.
fn filter(all: &[Item], q: &str) -> Vec<Item> {
    let ql = q.trim().to_lowercase();
    let n = all.len() as i32;
    all.iter()
        .enumerate()
        .filter_map(|(i, it)| {
            let recency = n - i as i32;
            let score = if ql.is_empty() || paste_text(it).to_lowercase().contains(&ql) {
                10_000 + recency
            } else {
                crate::shell::index::score(&ql, &it.title)?.min(9_000)
            };
            Some(it.clone().score(score))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(texts: &[&str]) -> Vec<Item> {
        texts.iter().enumerate().map(|(i, t)| item(t.to_string(), Source::SuiDock(i as u64), 0)).collect()
    }

    #[test]
    fn title_is_first_line_trimmed() {
        assert_eq!(title("\n\n  hello world  \nsecond"), "hello world");
        assert_eq!(title(&"a".repeat(130)), format!("{}…", "a".repeat(120)));
        assert_eq!(title("   "), "");
    }

    #[test]
    fn relative_times() {
        assert_eq!(ago(-5), "Just now");
        assert_eq!(ago(59), "Just now");
        assert_eq!(ago(125), "2 min ago");
        assert_eq!(ago(7_200), "2 h ago");
        assert_eq!(ago(90_000), "Yesterday");
        assert_eq!(ago(3 * 86_400), "3 days ago");
    }

    #[test]
    fn filter_prefers_substring_and_recency() {
        let all = entries(&["first apple", "banana\nwith apple inside", "cherry"]);
        let got = filter(&all, "APPLE");
        assert_eq!(got.len(), 2);
        assert!(got[0].score > got[1].score);
        assert_eq!(got[0].title, "first apple");
        assert_eq!(filter(&all, "chry")[0].title, "cherry");
        assert_eq!(filter(&all, "").len(), 3);
        assert!(filter(&all, "zzz").is_empty());
    }

    #[test]
    fn items_paste_copy_and_confirm_delete() {
        let it = item("x y".into(), Source::Windows { id: "abc".into(), when: 0 }, 120);
        assert_eq!(it.id, "clipboard:w:abc");
        assert_eq!(it.subtitle, "Windows clipboard · 2 min ago");
        assert_eq!(it.action, Action::Paste("x y".into()));
        assert_eq!(it.more[1].action, Action::confirm("Delete from clipboard history?", Action::call(ID, "del:w:abc")));
    }

    #[test]
    fn delete_bumps_the_fetch_key() {
        let (store, opts, ready) = super::super::tests::cx_parts();
        let cfg = crate::config::Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 0, ready: &ready };
        let mut c = Clipboard::default();
        let before = c.key();
        assert_eq!(c.act("del:w:abc", &cx), Done::Refresh);
        assert_ne!(c.key(), before);
        assert_eq!(c.delete.as_deref(), Some("abc"));
        assert_eq!(c.act("nope", &cx), Done::Close);
    }

    /// Reads this machine's Windows clipboard history; prints only a count.
    #[test]
    #[ignore]
    fn live_windows_history() {
        let n = std::thread::spawn(|| windows_items(None).len()).join().unwrap_or(0);
        println!("text items: {n}");
    }
}
