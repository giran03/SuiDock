//! Windows opens Start (and Search) beside Explorer's hidden taskbar and offers no setting
//! for it, so SuiDock moves its windows to the dock's own Start button each time it comes
//! to the front. Undocumented: if Windows stops allowing the move, Start simply stays put.
//!
//! Windows 11 26xxx uses two windows (measured on screen). The menu you see is drawn by
//! `StartMenuExperienceHost` in a window the size of the work area, placed in the corner the
//! taskbar's edge and alignment point to. The window in front is `SearchHost`'s, the size
//! of the menu and its margin; moving it alone changes nothing in the Start view.

use std::cell::Cell;
use std::time::{Duration, Instant};

use windows::core::{w, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, SetWindowPos,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, WM_APP,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_LWIN;

use crate::config::Edge;
use crate::widgets::system::send_keys;

/// Posted to the primary dock when Start comes to the front; wParam is its window.
pub const WM_APP_START_MENU: u32 = WM_APP + 25;

/// The longest a press waits for Start to close.
const DISMISS_WAIT: Duration = Duration::from_millis(300);
/// The process that draws the Start menu.
const MENU_HOST: &str = "startmenuexperiencehost.exe";
/// The processes of the search window in front: Windows 11, then Windows 10.
const SEARCH_HOSTS: [&str; 2] = ["searchhost.exe", "searchapp.exe"];

thread_local! {
    /// The dock whose Start button was pressed last, and when.
    static CLICKED: Cell<Option<(isize, Instant)>> = const { Cell::new(None) };
    /// The menu window and where Windows had put it before it was first moved.
    static MOVED: Cell<Option<(isize, i32, i32)>> = const { Cell::new(None) };
    /// Whether the mouse press being handled closed Start.
    static DISMISSED: Cell<bool> = const { Cell::new(false) };
}

/// Closes Start or Search if it is in front, and waits for it to leave so that what the
/// press does next is not undone by Windows handing the focus back.
pub fn dismiss() {
    let open = || is_start_window(unsafe { GetForegroundWindow() });
    clear_dismissed();
    if !open() {
        return;
    }
    DISMISSED.with(|d| d.set(true));
    send_keys(&[VK_LWIN]);
    let started = Instant::now();
    while open() && started.elapsed() < DISMISS_WAIT {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// True while handling a press that closed Start.
pub fn dismissed() -> bool {
    DISMISSED.with(Cell::get)
}

/// The press is over.
pub fn clear_dismissed() {
    DISMISSED.with(|d| d.set(false));
}

/// A dock's Start button was pressed: the menu about to open belongs there.
pub fn clicked(dock: HWND) {
    CLICKED.with(|c| c.set(Some((dock.0 as isize, Instant::now()))));
}

/// The dock whose Start button was pressed just now, if any.
pub fn clicked_dock() -> Option<HWND> {
    let (dock, at) = CLICKED.with(Cell::get)?;
    (at.elapsed().as_millis() < 1500).then_some(HWND(dock as *mut _))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Host {
    Menu,
    Search,
}

fn host_of(exe: &str) -> Option<Host> {
    let name = exe.rsplit('\\').next().unwrap_or_default();
    if name.eq_ignore_ascii_case(MENU_HOST) {
        return Some(Host::Menu);
    }
    SEARCH_HOSTS.iter().any(|h| name.eq_ignore_ascii_case(h)).then_some(Host::Search)
}

/// Which of the two `hwnd` is, if either.
fn host(hwnd: HWND) -> Option<Host> {
    unsafe {
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class) as usize;
        if String::from_utf16_lossy(&class[..n.min(class.len())]) != "Windows.UI.Core.CoreWindow" {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let read = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(process);
        read.then(|| host_of(&String::from_utf16_lossy(&path[..len as usize]))).flatten()
    }
}

/// True for the window Start or Search shows.
pub fn is_start_window(hwnd: HWND) -> bool {
    host(hwnd).is_some()
}

fn on_screen(hwnd: HWND) -> bool {
    unsafe {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        IsWindowVisible(hwnd).as_bool() && cloaked == 0
    }
}

/// The shown window of `want`. Walked by hand: `EnumWindows` skips these shell windows.
fn find(want: Host) -> Option<HWND> {
    let mut after: Option<HWND> = None;
    for _ in 0..256 {
        let next = unsafe { FindWindowExW(None, after, w!("Windows.UI.Core.CoreWindow"), None) }.ok()?;
        if next.0.is_null() {
            break;
        }
        if on_screen(next) && host(next) == Some(want) {
            return Some(next);
        }
        after = Some(next);
    }
    None
}

/// Where a dock wants Start to come out of.
#[derive(Clone, Copy, Debug)]
pub struct Origin {
    /// The Start button's left and right edges, screen px.
    pub button: (i32, i32),
    /// The zone the button is in: it decides which edges line up.
    pub zone: usize,
    /// The dock window as shown, screen px.
    pub dock: RECT,
    pub monitor: RECT,
    pub edge: Edge,
}

/// Top-left for a Start window of `size`: beside the dock, growing from the button (left
/// edges aligned in the left zone, centred in the middle one, right edges in the right one),
/// and never off the dock's monitor.
pub fn place(o: Origin, size: (i32, i32)) -> (i32, i32) {
    let (w, h) = size;
    let x = match o.zone {
        0 => o.button.0,
        1 => (o.button.0 + o.button.1 - w) / 2,
        _ => o.button.1 - w,
    };
    let y = match o.edge {
        Edge::Bottom => o.dock.top - h,
        Edge::Top => o.dock.bottom,
    };
    // A window larger than the room keeps its top-left corner on screen.
    let fit = |at: i32, len: i32, lo: i32, hi: i32| at.min(hi - len).max(lo);
    (fit(x, w, o.monitor.left, o.monitor.right), fit(y, h, o.monitor.top, o.monitor.bottom))
}

/// How Windows itself lines Start up: with its taskbar's edge and icon alignment.
#[derive(Clone, Copy, Debug)]
pub struct Windows {
    pub taskbar_on_top: bool,
    pub centered: bool,
}

/// Where the menu window goes so that the menu inside it lands at `at`. `panel` is the menu
/// with its margin; Windows draws it in the corner of the `menu` window given by `windows`.
fn menu_window_at(at: (i32, i32), panel: (i32, i32), menu: (i32, i32), windows: Windows) -> (i32, i32) {
    let spare = ((menu.0 - panel.0).max(0), (menu.1 - panel.1).max(0));
    let x = if windows.centered { spare.0 / 2 } else { 0 };
    let y = if windows.taskbar_on_top { 0 } else { spare.1 };
    (at.0 - x, at.1 - y)
}

fn rect_of(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r) }.ok().map(|()| r)
}

/// True when the window is at `to` afterwards.
fn move_to(hwnd: HWND, from: RECT, to: (i32, i32)) -> bool {
    if (from.left, from.top) == to {
        return true;
    }
    let moved = unsafe { SetWindowPos(hwnd, None, to.0, to.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
    if let Err(e) = &moved {
        crate::log(&format!("Start menu would not move: {e}"));
    }
    moved.is_ok()
}

/// Moves Start to `o` while `front` is still in front. False once there is nothing to do.
pub fn apply(front: HWND, o: Origin, windows: Windows) -> bool {
    if unsafe { GetForegroundWindow() } != front {
        return false;
    }
    // Only the search window has the menu's size.
    let search = if host(front) == Some(Host::Search) { Some(front) } else { find(Host::Search) };
    let Some((search, s)) = search.and_then(|h| Some((h, rect_of(h)?))) else { return true };
    let panel = (s.right - s.left, s.bottom - s.top);
    let at = place(o, panel);
    if !move_to(search, s, at) {
        return false;
    }
    // The menu may take a moment to show: the retries come back for it.
    let Some((menu, m)) = find(Host::Menu).and_then(|h| Some((h, rect_of(h)?))) else { return true };
    if MOVED.with(Cell::get).is_none_or(|seen| seen.0 != menu.0 as isize) {
        MOVED.with(|c| c.set(Some((menu.0 as isize, m.left, m.top))));
    }
    move_to(menu, m, menu_window_at(at, panel, (m.right - m.left, m.bottom - m.top), windows))
}

/// Puts the menu window back where Windows had it (quitting, or the setting switched off).
pub fn restore() {
    let Some((menu, x, y)) = MOVED.with(Cell::take) else { return };
    let menu = HWND(menu as *mut _);
    if let (Some(r), Some(Host::Menu)) = (rect_of(menu), host(menu)) {
        move_to(menu, r, (x, y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };

    fn bottom(button: (i32, i32), zone: usize) -> Origin {
        Origin { button, zone, dock: RECT { left: 0, top: 1016, right: 1920, bottom: 1080 }, monitor: MAIN, edge: Edge::Bottom }
    }

    #[test]
    fn grows_from_the_button_in_each_zone() {
        assert_eq!(place(bottom((12, 52), 0), (858, 890)), (12, 126));
        assert_eq!(place(bottom((940, 980), 1), (858, 890)), (531, 126));
        assert_eq!(place(bottom((1850, 1890), 2), (858, 890)), (1032, 126));
    }

    #[test]
    fn opens_below_a_top_dock_on_any_monitor() {
        let left = RECT { left: -1080, top: -851, right: 0, bottom: 1709 };
        let o = Origin { button: (-1068, -1028), zone: 0, dock: RECT { bottom: -787, ..left }, monitor: left, edge: Edge::Top };
        assert_eq!(place(o, (858, 890)), (-1068, -787));
    }

    #[test]
    fn stays_on_the_docks_monitor() {
        assert_eq!(place(bottom((1700, 1740), 0), (858, 890)).0, 1062);
        // Taller than the room above the dock: the top stays visible.
        assert_eq!(place(bottom((12, 52), 0), (858, 1200)).1, 0);
        assert_eq!(place(bottom((12, 52), 0), (2400, 890)).0, 0);
    }

    #[test]
    fn only_the_start_and_search_hosts_count() {
        assert_eq!(host_of(r"C:\Windows\SystemApps\X\SearchHost.exe"), Some(Host::Search));
        assert_eq!(host_of(r"C:\Windows\SystemApps\Y\StartMenuExperienceHost.exe"), Some(Host::Menu));
        assert_eq!(host_of(r"C:\Windows\SystemApps\Z\ShellExperienceHost.exe"), None);
        assert_eq!(host_of(r"C:\apps\notsearchhost.exe"), None);
    }

    /// Measured: a 32 px taskbar on top, left aligned; a 1920x1048 menu window drawing the
    /// menu 13 px inside its top-left corner; an 858x890 search window.
    #[test]
    fn the_menu_window_carries_the_menu_to_the_dock() {
        let top_left = Windows { taskbar_on_top: true, centered: false };
        let at = place(Origin { dock: RECT { left: 0, top: 1036, right: 1920, bottom: 1080 }, ..bottom((12, 52), 0) }, (858, 890));
        assert_eq!(menu_window_at(at, (858, 890), (1920, 1048), top_left), (12, 146));
    }

    #[test]
    fn the_menus_corner_follows_the_windows_taskbar() {
        let at = |taskbar_on_top, centered| menu_window_at((500, 100), (858, 890), (1920, 1048), Windows { taskbar_on_top, centered });
        assert_eq!(at(true, true), (-31, 100));
        assert_eq!(at(false, false), (500, -58));
        // A window no bigger than the menu moves with it.
        assert_eq!(menu_window_at((500, 100), (858, 890), (858, 890), Windows { taskbar_on_top: false, centered: true }), (500, 100));
    }
}
