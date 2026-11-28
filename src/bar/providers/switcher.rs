//! Window switcher: the taskbar's windows by title or program, most recently active first.
//! Titles are never logged.

use windows::core::BOOL;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, TerminateProcess, PROCESS_TERMINATE};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId};

use super::{Cx, Provider};
use crate::bar::item::{Action, Done, Icon, Item};
use crate::bar::query::Query;
use crate::shell::index;
use crate::shell::{launch, windows as tracker};

/// Unscoped, only prefix and word-start matches show.
const STRONG: i32 = 5_000;
/// The program name counts a little less than the title.
const PROCESS_PENALTY: i32 = 200;
const MAX_WINDOWS: usize = 200;

#[derive(Clone, Debug, PartialEq)]
struct Win {
    hwnd: isize,
    title: String,
    exe: String,
}

/// Windows are listed when the bar opens (EnumWindows plus a process query per window is
/// too slow to repeat on every keystroke).
#[derive(Default)]
pub struct Switcher {
    wins: Vec<Win>,
}

impl Provider for Switcher {
    fn id(&self) -> &'static str {
        "switcher"
    }

    fn name(&self) -> &'static str {
        "Windows"
    }

    fn icon(&self) -> &'static str {
        "window"
    }

    fn alias(&self) -> Option<&'static str> {
        Some("<")
    }

    fn query(&mut self, q: &Query, _cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope.is_some();
        let mut found: Vec<Item> = self
            .wins
            .iter()
            .enumerate()
            .filter_map(|(i, w)| rank_window(&q.text, &w.title, &process_name(&w.exe), i).filter(|s| scoped || *s >= STRONG).map(|s| item(w, s)))
            .collect();
        found.sort_by_key(|i| std::cmp::Reverse(i.score));
        found.truncate(limit);
        out.extend(found);
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope.is_some() {
            let all = Query { text: String::new(), ..q.clone() };
            self.query(&all, cx, limit, out);
        }
    }

    fn warm(&mut self) {
        self.wins = open_windows();
    }

    fn act(&mut self, op: &str, _cx: &Cx) -> Done {
        let Some((verb, arg)) = op.split_once(':') else { return Done::Close };
        let Ok(hwnd) = arg.parse::<isize>() else { return Done::Close };
        match verb {
            "activate" => crate::app::defer(move || launch::activate(hwnd)),
            "close" => crate::app::defer(move || launch::close(hwnd)),
            "kill" => crate::app::defer(move || kill_owner(hwnd)),
            _ => {}
        }
        Done::Close
    }
}

/// Score of a window for `text`: title first, program name a bit lower. Empty text lists all,
/// keeping the z-order (`index` 0 is the frontmost).
fn rank_window(text: &str, title: &str, process: &str, index: usize) -> Option<i32> {
    if text.trim().is_empty() {
        return Some(9_000 - index.min(1_000) as i32);
    }
    let by_title = index::score(text, title);
    let by_process = index::score(text, process).map(|s| s - PROCESS_PENALTY);
    by_title.max(by_process)
}

/// "chrome" for `C:\Program Files\Google\Chrome\chrome.exe`.
fn process_name(exe: &str) -> String {
    let file = exe.rsplit([std::path::MAIN_SEPARATOR, '/']).next().unwrap_or("");
    file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file).to_string()
}

fn item(w: &Win, score: i32) -> Item {
    let app = process_name(&w.exe);
    let icon = if w.exe.is_empty() { Icon::sym("window") } else { Icon::shell(&w.exe, "window") };
    let mut it = Item::new(
        format!("switcher:{}", w.hwnd),
        w.title.clone(),
        if app.is_empty() { "Window".to_string() } else { app },
        icon,
        Action::call("switcher", &format!("activate:{}", w.hwnd)),
    )
    .score(score)
    .more("Close window", Some("Ctrl+Delete"), Action::call("switcher", &format!("close:{}", w.hwnd)))
    .more("Kill process", None, Action::confirm("Kill this program? Unsaved work is lost.", Action::call("switcher", &format!("kill:{}", w.hwnd))));
    if !w.exe.is_empty() {
        it = it.more("Show in File Explorer", Some("Ctrl+Shift+E"), Action::Reveal(w.exe.clone())).detail("Path", w.exe.clone());
    }
    it
}

/// Taskbar-eligible windows in z-order (frontmost first).
fn open_windows() -> Vec<Win> {
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        let list = &mut *(lp.0 as *mut Vec<Win>);
        if list.len() < MAX_WINDOWS && tracker::is_eligible(&tracker::facts(hwnd)) {
            list.push(Win { hwnd: hwnd.0 as isize, title: tracker::title_of(hwnd), exe: tracker::exe_of(hwnd) });
        }
        BOOL(1)
    }
    let mut list: Vec<Win> = Vec::new();
    // SAFETY: the callback only runs during this call and `list` outlives it.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// Ends the process that owns `hwnd`, never our own.
fn kill_owner(hwnd: isize) {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return;
        }
        if let Ok(p) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(p, 1);
            let _ = CloseHandle(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_names() {
        assert_eq!(process_name(r"C:\Program Files\Google\Chrome\chrome.exe"), "chrome");
        assert_eq!(process_name(""), "");
        assert_eq!(process_name("notepad"), "notepad");
    }

    #[test]
    fn empty_text_keeps_z_order() {
        let a = rank_window("", "A", "a", 0).unwrap();
        let b = rank_window("", "B", "b", 3).unwrap();
        assert!(a > b);
    }

    #[test]
    fn matches_title_or_process() {
        assert!(rank_window("doc", "Document1 - Word", "WINWORD", 0).unwrap() >= STRONG);
        assert!(rank_window("winword", "Document1", "WINWORD", 0).unwrap() >= STRONG);
        assert!(rank_window("zzzq", "Document1", "WINWORD", 0).is_none());
        // The title wins over the same match on the process name.
        assert!(rank_window("code", "code", "code", 0).unwrap() == 10_000);
    }

    #[test]
    fn item_actions_and_shortcuts() {
        let w = Win { hwnd: 42, title: "Notes".into(), exe: r"C:\x\notes.exe".into() };
        let it = item(&w, 1);
        assert_eq!(it.action, Action::call("switcher", "activate:42"));
        assert_eq!(it.subtitle, "notes");
        assert!(it.more.iter().any(|m| m.keys == Some("Ctrl+Delete")));
        assert!(it.more.iter().any(|m| matches!(m.action, Action::Confirm { .. })));
        assert_eq!(it.icon, Icon::shell(r"C:\x\notes.exe", "window"));
        assert_eq!(item(&Win { exe: String::new(), ..w }, 1).icon, Icon::sym("window"));
    }
}
