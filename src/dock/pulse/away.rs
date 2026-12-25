//! Whether the screen is out of sight: the session locked, or a monitor taken over by a
//! fullscreen app. Kept for the whole app, so that a dock made later, and Customize's
//! preview, know as much as the dock that was told.

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
    GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV, WS_CAPTION, WS_EX_TRANSPARENT, WS_MAXIMIZE, WS_THICKFRAME,
};

thread_local! {
    static LOCKED: Cell<bool> = const { Cell::new(false) };
    /// The top-left corners of the monitors with a fullscreen app.
    static FULL: RefCell<Vec<(i32, i32)>> = const { RefCell::new(Vec::new()) };
    /// True when any fullscreen game, D3D exclusive app, or presentation is active on any monitor.
    static GLOBAL_FULLSCREEN: Cell<bool> = const { Cell::new(false) };
}

pub fn set_locked(locked: bool) {
    LOCKED.set(locked);
}

pub fn locked() -> bool {
    LOCKED.get()
}

pub fn set_fullscreen(monitor: (i32, i32), full: bool) {
    FULL.with(|f| {
        let mut f = f.borrow_mut();
        f.retain(|m| *m != monitor);
        if full {
            f.push(monitor);
        }
    });
}

/// True when any monitor currently has a fullscreen app.
pub fn any_fullscreen() -> bool {
    FULL.with(|f| !f.borrow().is_empty())
}

pub fn set_global_fullscreen(active: bool) {
    GLOBAL_FULLSCREEN.set(active);
}

/// True when any monitor has a fullscreen app, D3D exclusive game, or presentation active.
pub fn game_or_fullscreen_active() -> bool {
    GLOBAL_FULLSCREEN.get() || any_fullscreen()
}

/// Queries Windows for whether a fullscreen game, video, presentation, or borderless
/// fullscreen app is currently in the foreground (on any monitor).
pub fn query_global_fullscreen(monitor_of: impl Fn(HWND) -> RECT) -> bool {
    if any_fullscreen() {
        return true;
    }
    if unsafe { SHQueryUserNotificationState() }
        .is_ok_and(|s| matches!(s, QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_BUSY | QUNS_PRESENTATION_MODE))
    {
        return true;
    }
    let fg = unsafe { GetForegroundWindow() };
    !fg.0.is_null() && is_fullscreen_app(fg, monitor_of(fg), true)
}

/// Updates `GLOBAL_FULLSCREEN` and returns true when the effective `game_or_fullscreen_active()`
/// state changed.
pub fn sync_global_fullscreen(monitor_of: impl Fn(HWND) -> RECT) -> bool {
    let was = game_or_fullscreen_active();
    let active = query_global_fullscreen(monitor_of);
    set_global_fullscreen(active);
    was != game_or_fullscreen_active()
}

/// Nothing on the monitor at `monitor` can be seen, apart from what covers it.
pub fn hidden(monitor: (i32, i32)) -> bool {
    locked() || FULL.with(|f| f.borrow().contains(&monitor))
}

/// Window classes of the desktop and shell chrome that never count as a fullscreen app.
const DESKTOP: [&str; 2] = ["Progman", "WorkerW"];
const SHELL_OR_DESKTOP: [&str; 5] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
];

fn is_excluded_class(class: &str) -> bool {
    SHELL_OR_DESKTOP.contains(&class)
}

/// Whether `window` fills all of `monitor`.
fn fills(window: RECT, monitor: RECT) -> bool {
    window.left <= monitor.left && window.top <= monitor.top && window.right >= monitor.right && window.bottom >= monitor.bottom
}

fn class_name(hwnd: HWND) -> String {
    let mut class = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
    String::from_utf16_lossy(&class[..n.min(class.len())])
}

/// True when `hwnd` belongs to SuiDock itself or to desktop/shell chrome (Start, desktop).
pub fn is_shell_or_desktop(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return true;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == unsafe { GetCurrentProcessId() } {
        return true;
    }
    is_excluded_class(&class_name(hwnd))
}

/// Pure fullscreen window classifier so edge cases can be unit-tested without Win32 windows.
#[allow(clippy::too_many_arguments)]
pub fn is_fullscreen_window_facts(
    rect: RECT,
    monitor: RECT,
    style: u32,
    d3d_fullscreen: bool,
    class: &str,
    own_process: bool,
    visible: bool,
    cloaked: bool,
    iconic: bool,
) -> bool {
    if !visible || cloaked || iconic || own_process || is_excluded_class(class) {
        return false;
    }
    if !fills(rect, monitor) {
        return false;
    }
    if d3d_fullscreen {
        return true;
    }
    // Windowed fullscreen: some apps keep their frame styles while covering the whole screen.
    // A maximized window is not that; the taskbar stays over those too.
    !has_frame(style) || style & WS_MAXIMIZE.0 == 0
}

fn has_frame(style: u32) -> bool {
    (style & WS_CAPTION.0) == WS_CAPTION.0 || (style & WS_THICKFRAME.0) != 0
}

fn overlaps(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Whether the dock at `dock` should make way for a window with these facts: one without a
/// frame that lies over part of it. Windows draws its frameless popups above or below the
/// dock either way, so only the window in front is asked about.
#[allow(clippy::too_many_arguments)]
fn is_borderless_over_facts(
    rect: RECT,
    dock: RECT,
    style: u32,
    ex_style: u32,
    class: &str,
    own_process: bool,
    visible: bool,
    cloaked: bool,
    iconic: bool,
) -> bool {
    visible
        && !cloaked
        && !iconic
        && !own_process
        && !is_excluded_class(class)
        // Overlays that let the pointer through are not windows being used.
        && ex_style & WS_EX_TRANSPARENT.0 == 0
        && !has_frame(style)
        && overlaps(rect, dock)
}

/// True when `hwnd` is a window without a frame lying over the dock's rectangle `dock`.
pub fn is_borderless_over(hwnd: HWND, dock: RECT) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if has_frame(style) {
            return false;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex_style & WS_EX_TRANSPARENT.0 != 0 {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() || !overlaps(rect, dock) {
            return false;
        }
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return false;
        }
        is_borderless_over_facts(
            rect,
            dock,
            style,
            ex_style,
            &class_name(hwnd),
            false,
            true,
            cloaked(hwnd),
            false,
        )
    }
}

/// Whether the app window `front` lies over the dock window `dock`, at `rect`, and is above
/// it. Frameless windows are not counted: the dock makes way for those.
pub fn covers(front: HWND, dock: HWND, rect: RECT) -> bool {
    if front.0.is_null() || is_shell_or_desktop(front) || cloaked(front) {
        return false;
    }
    unsafe {
        let mut r = RECT::default();
        if !has_frame(GetWindowLongPtrW(front, GWL_STYLE) as u32)
            || !IsWindowVisible(front).as_bool()
            || IsIconic(front).as_bool()
            || GetWindowRect(front, &mut r).is_err()
            || !overlaps(r, rect)
        {
            return false;
        }
        // Walk up from the dock: meeting `front` there means it is drawn over the dock.
        let mut above = GetWindow(dock, GW_HWNDPREV);
        for _ in 0..1000 {
            match above {
                Ok(w) if w == front => return true,
                Ok(w) => above = GetWindow(w, GW_HWNDPREV),
                Err(_) => break,
            }
        }
        false
    }
}

/// What about a window's shape decides whether a dock makes way for it: whether it fills
/// `monitor`, and where it is when it has no frame.
pub fn shape_of(hwnd: HWND, monitor: RECT) -> (bool, Option<[i32; 4]>) {
    let mut r = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
        return (false, None);
    }
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    (fills(r, monitor), (!has_frame(style)).then_some([r.left, r.top, r.right, r.bottom]))
}

/// True when `hwnd` is a visible, uncloaked fullscreen application covering `monitor`.
/// Pass `check_d3d = true` when evaluating the current foreground window.
pub fn is_fullscreen_app(hwnd: HWND, monitor: RECT, check_d3d: bool) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let visible = IsWindowVisible(hwnd).as_bool();
        let iconic = IsIconic(hwnd).as_bool();
        let cloaked = cloaked(hwnd);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let own_process = pid == GetCurrentProcessId();
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let class = class_name(hwnd);
        let d3d_fullscreen = check_d3d
            && SHQueryUserNotificationState().is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN);
        is_fullscreen_window_facts(rect, monitor, style, d3d_fullscreen, &class, own_process, visible, cloaked, iconic)
    }
}

/// Windows is not showing `own`: it is on another virtual desktop.
pub fn cloaked(own: HWND) -> bool {
    let mut cloaked = 0u32;
    let read = unsafe { DwmGetWindowAttribute(own, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4) };
    read.is_ok() && cloaked != 0
}

/// Another window in front fills the monitor `own` is on, whether or not a dock is there to
/// be told. `monitor_of` gives a window's monitor.
pub fn covered(own: HWND, monitor_of: impl Fn(HWND) -> RECT) -> bool {
    unsafe {
        let front = GetForegroundWindow();
        if front.0.is_null() || front == own {
            return false;
        }
        let monitor = monitor_of(own);
        let mut rect = RECT::default();
        if monitor_of(front) != monitor || GetWindowRect(front, &mut rect).is_err() || !fills(rect, monitor) {
            return false;
        }
        let mut class = [0u16; 32];
        let n = GetClassNameW(front, &mut class).max(0) as usize;
        !DESKTOP.contains(&String::from_utf16_lossy(&class[..n]).as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::WS_POPUP;

    #[test]
    fn only_a_window_reaching_every_edge_fills_its_monitor() {
        let monitor = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert!(fills(monitor, monitor));
        assert!(fills(RECT { left: 1912, top: -8, right: 3848, bottom: 1088 }, monitor));
        assert!(!fills(RECT { bottom: 1042, ..monitor }, monitor));
        assert!(!fills(RECT { left: 2000, ..monitor }, monitor));
    }

    #[test]
    fn a_lock_hides_every_monitor_and_fullscreen_only_its_own() {
        assert!(!hidden((0, 0)) && !locked() && !any_fullscreen());
        set_fullscreen((1920, 0), true);
        set_fullscreen((1920, 0), true);
        assert!(hidden((1920, 0)) && !hidden((0, 0)) && any_fullscreen());
        set_fullscreen((1920, 0), false);
        assert!(!hidden((1920, 0)) && !any_fullscreen());
        set_locked(true);
        assert!(hidden((0, 0)));
        set_locked(false);
    }

    #[test]
    fn the_dock_makes_way_for_a_frameless_window_over_it() {
        let dock = RECT { left: 0, top: 1016, right: 1920, bottom: 1080 };
        let window = RECT { left: 300, top: 200, right: 1600, bottom: 1040 };
        let ask = |rect, style, ex, class| is_borderless_over_facts(rect, dock, style, ex, class, false, true, false, false);
        assert!(ask(window, WS_POPUP.0, 0, "GameWnd"));
        // Clear of the dock, or only touching it.
        assert!(!ask(RECT { bottom: 1016, ..window }, WS_POPUP.0, 0, "GameWnd"));
        // On another monitor.
        assert!(!ask(RECT { left: 1920, right: 3000, ..window }, WS_POPUP.0, 0, "GameWnd"));
        // Framed windows, the desktop and click-through overlays leave the dock on top.
        assert!(!ask(window, WS_CAPTION.0 | WS_THICKFRAME.0, 0, "Notepad"));
        assert!(!ask(window, WS_THICKFRAME.0, 0, "Notepad"));
        assert!(!ask(window, WS_POPUP.0, 0, "WorkerW"));
        assert!(!ask(window, WS_POPUP.0, WS_EX_TRANSPARENT.0, "Overlay"));
        assert!(!is_borderless_over_facts(window, dock, WS_POPUP.0, 0, "GameWnd", true, true, false, false));
    }

    #[test]
    fn fullscreen_window_classifier_distinguishes_games_from_maximized_and_shell() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        // Borderless fullscreen game (WS_POPUP, no caption or thickframe).
        assert!(is_fullscreen_window_facts(mon, mon, WS_POPUP.0, false, "UnrealWindow", false, true, false, false));
        // F11 browser/video fullscreen (borderless, fills monitor).
        assert!(is_fullscreen_window_facts(mon, mon, 0, false, "Chrome_WidgetWin_1", false, true, false, false));
        // Windowed fullscreen that keeps its frame styles, without being maximized.
        assert!(is_fullscreen_window_facts(mon, mon, WS_CAPTION.0 | WS_THICKFRAME.0, false, "GameWnd", false, true, false, false));
        // Normal maximized window (has WS_CAPTION | WS_THICKFRAME, e.g. maximized VS Code / Chrome in AutoHide).
        assert!(!is_fullscreen_window_facts(
            RECT { left: -8, top: -8, right: 1928, bottom: 1088 },
            mon,
            WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MAXIMIZE.0,
            false,
            "Chrome_WidgetWin_1",
            false,
            true,
            false,
            false,
        ));
        // D3D exclusive fullscreen still counts even if the window keeps frame bits.
        assert!(is_fullscreen_window_facts(mon, mon, WS_CAPTION.0 | WS_THICKFRAME.0, true, "GameWnd", false, true, false, false));
        // Desktop & shell surfaces never trigger fullscreen.
        assert!(!is_fullscreen_window_facts(mon, mon, WS_POPUP.0, true, "Progman", false, true, false, false));
        assert!(!is_fullscreen_window_facts(mon, mon, WS_POPUP.0, true, "WorkerW", false, true, false, false));
        assert!(!is_fullscreen_window_facts(mon, mon, WS_POPUP.0, true, "Windows.UI.Core.CoreWindow", false, true, false, false));
        // Minimized, cloaked, invisible, or own process never trigger fullscreen.
        assert!(!is_fullscreen_window_facts(mon, mon, WS_POPUP.0, true, "GameWnd", true, true, false, false));
        assert!(!is_fullscreen_window_facts(mon, mon, WS_POPUP.0, true, "GameWnd", false, false, false, false));
        assert!(!is_fullscreen_window_facts(mon, mon, WS_POPUP.0, true, "GameWnd", false, true, true, false));
        assert!(!is_fullscreen_window_facts(mon, mon, WS_POPUP.0, true, "GameWnd", false, true, false, true));
    }

    #[test]
    fn global_fullscreen_flag_tracks_games_across_monitors() {
        set_global_fullscreen(false);
        assert!(!game_or_fullscreen_active());
        set_global_fullscreen(true);
        assert!(game_or_fullscreen_active());
        set_global_fullscreen(false);
        assert!(!game_or_fullscreen_active());
    }
}
