//! Top-level window tracking for the Apps widget. Event driven: WinEvent hooks (out of
//! context, delivered on the UI thread) keep a list of taskbar-eligible windows, and one
//! `WM_APP_WINEVENT` is posted to the primary dock per burst of changes, which passes it to
//! every dock. A hidden window receives
//! the full shell-hook codes (the dock masks the high bit, which carries flash state).

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::{w, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::events::WM_APP_WINEVENT;

const EV_FOREGROUND: u32 = 0x0003;
const EV_MOVESIZE_END: u32 = 0x000B;
const EV_MINIMIZE_START: u32 = 0x0016;
const EV_MINIMIZE_END: u32 = 0x0017;
const EV_CREATE: u32 = 0x8000;
const EV_DESTROY: u32 = 0x8001;
const EV_SHOW: u32 = 0x8002;
const EV_HIDE: u32 = 0x8003;
const EV_LOCATIONCHANGE: u32 = 0x800B;
const EV_NAMECHANGE: u32 = 0x800C;
const EV_CLOAKED: u32 = 0x8017;
const EV_UNCLOAKED: u32 = 0x8018;

const HSHELL_WINDOWACTIVATED: usize = 0x0004;
const HSHELL_REDRAW: usize = 0x0006;
const HSHELL_RUDEAPPACTIVATED: usize = 0x8004;
const HSHELL_FLASH: usize = 0x8006;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct WinInfo {
    pub hwnd: isize,
    pub title: String,
    pub aumid: String,
    pub exe: String,
    pub minimized: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub wins: Vec<WinInfo>,
    pub fg: isize,
    pub flashing: Vec<isize>,
}

#[derive(Default)]
struct State {
    dock: isize,
    hook_wnd: isize,
    hooks: Vec<isize>,
    shellhook_msg: u32,
    wins: Vec<WinInfo>,
    /// The monitor handle each window was last seen on.
    monitors: HashMap<isize, isize>,
    fg: isize,
    /// The window in front and its shape, as last seen when it moved.
    front_shape: (isize, bool, Option<[i32; 4]>),
    flashing: Vec<isize>,
    pending: bool,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn h(v: isize) -> HWND {
    HWND(v as *mut _)
}

/// Facts about a window used by the taskbar filter.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    pub visible: bool,
    pub cloaked: bool,
    pub ex_style: u32,
    pub has_owner: bool,
    pub has_title: bool,
    pub own: bool,
    pub shell_class: bool,
    /// Marked off the taskbar by `ITaskbarList::DeleteTab`.
    pub deleted: bool,
}

/// The Windows taskbar's own rules: an unowned window that can be activated and is not a tool
/// window, or one that asks for a button with `WS_EX_APPWINDOW` (including SuiDock's own
/// standalone Customize window).
pub fn is_eligible(f: &Facts) -> bool {
    let app = f.ex_style & WS_EX_APPWINDOW.0 != 0;
    let kept_off = f.ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0;
    f.visible && !f.cloaked && f.has_title && (!f.own || app) && !f.shell_class && !f.deleted && (app || (!kept_off && !f.has_owner))
}

/// Classes that never get a button. A `CoreWindow` on the desktop is the shell's own: Start,
/// Search, notifications, text input. A Store app is listed by its `ApplicationFrameWindow`.
fn is_shell_class(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow")
}

/// Smaller than any window a person works in (physical px); some tray apps keep such a
/// helper window "visible".
const TINY: (i32, i32) = (64, 40);

/// True when the user cannot see the window although it counts as visible: fully
/// transparent or tiny. A minimized window is not one of these: it is still on the taskbar
/// and one click restores it (and Windows reports it as a tiny window far off screen).
pub fn out_of_sight(hwnd: isize) -> bool {
    let w = h(hwnd);
    unsafe {
        if IsIconic(w).as_bool() {
            return false;
        }
        if GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0 {
            let (mut alpha, mut flags) = (255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
            if GetLayeredWindowAttributes(w, None, Some(&mut alpha), Some(&mut flags)).is_ok() && flags.0 & LWA_ALPHA.0 != 0 && alpha == 0 {
                return true;
            }
        }
        let mut r = RECT::default();
        GetWindowRect(w, &mut r).is_ok() && (r.right - r.left < TINY.0 || r.bottom - r.top < TINY.1)
    }
}

/// Grouping key: AppUserModelID when present, else the process image path.
pub fn group_key(aumid: &str, exe: &str, hwnd: isize) -> String {
    if !aumid.is_empty() {
        format!("a:{}", aumid.to_lowercase())
    } else if !exe.is_empty() {
        format!("e:{}", exe.to_lowercase())
    } else {
        format!("h:{hwnd}")
    }
}

fn monitor_handle(hwnd: isize) -> isize {
    unsafe { MonitorFromWindow(h(hwnd), MONITOR_DEFAULTTONEAREST).0 as isize }
}

/// Records that `id` is on `monitor`; true when that is another one than before.
fn changed_monitor(seen: &mut HashMap<isize, isize>, id: isize, monitor: isize) -> bool {
    seen.insert(id, monitor) != Some(monitor)
}

/// Windows report every pixel of a move: only one that reaches another monitor matters, and
/// it does however it was made (dragging, Win+Shift+arrow, another program).
fn moved_to_another_monitor(id: isize) -> bool {
    if !is_tracked(id) {
        return false;
    }
    let monitor = monitor_handle(id);
    STATE.with(|s| s.try_borrow_mut().is_ok_and(|mut s| changed_monitor(&mut s.monitors, id, monitor)))
}

/// The window in front started or stopped filling its screen, or moved while it has no
/// frame: the docks have to look again at whether to make way for it.
fn front_reshaped(hwnd: HWND) -> bool {
    if unsafe { GetForegroundWindow() } != hwnd {
        return false;
    }
    let (fills, frameless) = crate::dock::pulse::away::shape_of(hwnd, monitor_rect(hwnd.0 as isize));
    let shape = (hwnd.0 as isize, fills, frameless);
    STATE.with(|s| s.try_borrow_mut().is_ok_and(|mut s| std::mem::replace(&mut s.front_shape, shape) != shape))
}

/// Rectangle (physical px) of the monitor showing most of `hwnd`.
pub fn monitor_rect(hwnd: isize) -> RECT {
    unsafe {
        let m = MonitorFromWindow(h(hwnd), MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut mi);
        mi.rcMonitor
    }
}

/// Per-monitor filter: with it on, a window is listed only on the dock of its own monitor.
pub fn on_dock_monitor(filter: bool, window_monitor: RECT, dock_monitor: RECT) -> bool {
    !filter || window_monitor == dock_monitor
}

/// The posted change message arrived: the next change posts again. Called for every one,
/// even one that cannot be handled, or no further change would ever be announced.
pub fn acknowledge() {
    STATE.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut() {
            s.pending = false;
        }
    });
}

/// Current state; clears the "change pending" flag so the next change posts again.
pub fn snapshot() -> Snapshot {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.pending = false;
        Snapshot { wins: s.wins.clone(), fg: s.fg, flashing: s.flashing.clone() }
    })
}

fn class_name(hwnd: HWND) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut b) } as usize;
    String::from_utf16_lossy(&b[..n.min(b.len())])
}

pub(crate) fn title_of(hwnd: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut b) } as usize;
    String::from_utf16_lossy(&b[..n.min(b.len())])
}

pub(crate) fn facts(hwnd: HWND) -> Facts {
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return Facts::default();
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let class = class_name(hwnd);
        Facts {
            visible: IsWindowVisible(hwnd).as_bool(),
            cloaked: cloaked != 0,
            ex_style: GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
            has_owner: GetWindow(hwnd, GW_OWNER).map(|o| !o.0.is_null()).unwrap_or(false),
            has_title: GetWindowTextLengthW(hwnd) > 0,
            own: pid == GetCurrentProcessId(),
            shell_class: is_shell_class(&class),
            deleted: !GetPropW(hwnd, w!("ITaskList_Deleted")).0.is_null(),
        }
    }
}

pub(crate) fn exe_of(hwnd: HWND) -> String {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(p);
        if ok {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

fn aumid_of(hwnd: HWND) -> String {
    unsafe {
        let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) else { return String::new() };
        let Ok(pv) = store.GetValue(&PKEY_AppUserModel_ID) else { return String::new() };
        pv.to_string()
    }
}

fn is_tracked(id: isize) -> bool {
    STATE.with(|s| s.try_borrow().map(|s| s.wins.iter().any(|w| w.hwnd == id)).unwrap_or(false))
}

/// Whether a tracked window of `facts` is only cloaked by the minimize/restore animation,
/// and so keeps its button: it is the cloak alone that makes it ineligible.
fn keeps_button_while_cloaked(f: &Facts, minimized: bool) -> bool {
    minimized && f.cloaked && is_eligible(&Facts { cloaked: false, ..*f })
}

/// The tracked window was last seen minimizing or minimized (its restore is not over yet).
pub fn is_minimized(id: isize) -> bool {
    STATE.with(|s| s.try_borrow().map(|s| s.wins.iter().any(|w| w.hwnd == id && w.minimized)).unwrap_or(false))
}

/// Re-evaluates one window. Returns true when the tracked list changed.
fn refresh(hwnd: HWND) -> bool {
    let id = hwnd.0 as isize;
    let tracked = is_tracked(id);
    if !tracked {
        // Child windows can never be taskbar buttons.
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
        if style & WS_CHILD.0 != 0 {
            return false;
        }
    }
    let f = facts(hwnd);
    if !is_eligible(&f) {
        // Minimizing and restoring cloak a window for a moment; the button stays meanwhile.
        if tracked && keeps_button_while_cloaked(&f, is_minimized(id)) {
            return false;
        }
        return remove(id);
    }
    let title = title_of(hwnd);
    if tracked {
        return STATE.with(|s| {
            let Ok(mut s) = s.try_borrow_mut() else { return false };
            match s.wins.iter_mut().find(|w| w.hwnd == id) {
                Some(w) if w.title != title => {
                    w.title = title;
                    true
                }
                _ => false,
            }
        });
    }
    // Resolve the slow identity facts once, outside the state borrow.
    let minimized = unsafe { IsIconic(hwnd).as_bool() };
    let info = WinInfo { hwnd: id, title, aumid: aumid_of(hwnd), exe: exe_of(hwnd), minimized };
    let monitor = monitor_handle(id);
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else { return false };
        if s.wins.iter().any(|w| w.hwnd == id) {
            return false;
        }
        s.wins.push(info);
        s.monitors.insert(id, monitor);
        true
    })
}

fn remove(id: isize) -> bool {
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else { return false };
        let before = s.wins.len();
        s.wins.retain(|w| w.hwnd != id);
        s.monitors.remove(&id);
        s.flashing.retain(|f| *f != id);
        s.wins.len() != before
    })
}

/// Posts one WM_APP_WINEVENT per burst; `snapshot()` re-arms it.
fn changed() {
    let dock = STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else { return 0 };
        if s.pending || s.dock == 0 {
            return 0;
        }
        s.pending = true;
        s.dock
    });
    if dock != 0 {
        unsafe {
            let _ = PostMessageW(Some(h(dock)), WM_APP_WINEVENT, WPARAM(0), LPARAM(0));
        }
    }
}

fn set_foreground(hwnd: HWND) -> bool {
    let root = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
    let root = if root.0.is_null() { hwnd } else { root };
    let id = root.0 as isize;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(root, Some(&mut pid)) };
    if pid == unsafe { GetCurrentProcessId() } {
        let ex = unsafe { GetWindowLongPtrW(root, GWL_EXSTYLE) as u32 };
        if ex & WS_EX_APPWINDOW.0 == 0 {
            return false; // the dock's own menus and tooltips never count
        }
    }
    STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else { return false };
        let before = (s.fg, s.flashing.len());
        s.fg = id;
        s.flashing.retain(|f| *f != id);
        before != (s.fg, s.flashing.len())
    })
}

unsafe extern "system" fn win_event(_h: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _t: u32, _ms: u32) {
    crate::shell::guard::contain("the window tracker", || on_win_event(event, hwnd, id_object, id_child));
}

fn on_win_event(event: u32, hwnd: HWND, id_object: i32, id_child: i32) {
    if hwnd.0.is_null() {
        return;
    }
    if event == EV_FOREGROUND && crate::shell::startmenu::is_start_window(hwnd) {
        let dock = STATE.with(|s| s.try_borrow().map(|s| s.dock).unwrap_or(0));
        if dock != 0 {
            unsafe {
                let _ = PostMessageW(Some(h(dock)), crate::shell::startmenu::WM_APP_START_MENU, WPARAM(hwnd.0 as usize), LPARAM(0));
            }
        }
    }
    let dirty = if event == EV_FOREGROUND {
        let a = set_foreground(hwnd);
        let root = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
        let b = if root.0.is_null() { false } else { refresh(root) };
        a || b
    } else if id_object == 0 && id_child == 0 {
        match event {
            EV_CREATE | EV_DESTROY | EV_SHOW | EV_HIDE | EV_NAMECHANGE | EV_CLOAKED | EV_UNCLOAKED => refresh(hwnd),
            // Neither changes the list, but the cell may redraw or the window changed monitor.
            EV_MINIMIZE_START | EV_MINIMIZE_END => {
                let id = hwnd.0 as isize;
                let min = event == EV_MINIMIZE_START;
                let marked = STATE.with(|s| {
                    let Ok(mut s) = s.try_borrow_mut() else { return false };
                    if let Some(w) = s.wins.iter_mut().find(|w| w.hwnd == id) {
                        w.minimized = min;
                        true
                    } else {
                        false
                    }
                });
                // Once restored, a window that is still not eligible leaves for good.
                marked | (!min && refresh(hwnd))
            }
            EV_MOVESIZE_END => is_tracked(hwnd.0 as isize),
            EV_LOCATIONCHANGE => moved_to_another_monitor(hwnd.0 as isize) | front_reshaped(hwnd),
            _ => false,
        }
    } else {
        false
    };
    if dirty {
        changed();
    }
}

unsafe extern "system" fn hook_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let shell_msg = STATE.with(|s| s.try_borrow().map(|s| s.shellhook_msg).unwrap_or(0));
    if msg == shell_msg && msg != 0 {
        let target = lp.0;
        let dirty = STATE.with(|s| {
            let Ok(mut s) = s.try_borrow_mut() else { return false };
            match wp.0 {
                HSHELL_FLASH => {
                    if s.fg != target && s.wins.iter().any(|w| w.hwnd == target) && !s.flashing.contains(&target) {
                        s.flashing.push(target);
                        return true;
                    }
                    false
                }
                HSHELL_REDRAW | HSHELL_RUDEAPPACTIVATED | HSHELL_WINDOWACTIVATED => {
                    let n = s.flashing.len();
                    s.flashing.retain(|f| *f != target);
                    n != s.flashing.len()
                }
                _ => false,
            }
        });
        if dirty {
            changed();
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lp: LPARAM) -> windows::core::BOOL {
    let v = unsafe { &mut *(lp.0 as *mut Vec<isize>) };
    v.push(hwnd.0 as isize);
    true.into()
}

/// Called once by the dock with its window; installs hooks.
pub fn start(dock: HWND) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        STATE.with(|s| s.borrow_mut().dock = dock.0 as isize);

        // Hidden window for shell-hook messages.
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("SuiDockShellHook");
        let wc = WNDCLASSW { lpfnWndProc: Some(hook_wnd_proc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        if let Ok(wnd) = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst.into()), None) {
            let msg = RegisterWindowMessageW(w!("SHELLHOOK"));
            if RegisterShellHookWindow(wnd).as_bool() {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.hook_wnd = wnd.0 as isize;
                    s.shellhook_msg = msg;
                });
            }
        }

        // Existing windows, oldest (lowest in z-order) first.
        let mut all: Vec<isize> = Vec::new();
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut all as *mut _ as isize));
        for id in all.into_iter().rev() {
            refresh(h(id));
        }
        let fg = GetForegroundWindow();
        if !fg.0.is_null() {
            set_foreground(fg);
        }

        let ranges: [(u32, u32); 6] = [
            (EV_FOREGROUND, EV_FOREGROUND),
            (EV_MOVESIZE_END, EV_MOVESIZE_END),
            (EV_MINIMIZE_START, EV_MINIMIZE_END),
            (EV_CREATE, EV_HIDE),
            (EV_LOCATIONCHANGE, EV_NAMECHANGE),
            (EV_CLOAKED, EV_UNCLOAKED),
        ];
        for (lo, hi) in ranges {
            // WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS
            let hook = SetWinEventHook(lo, hi, None, Some(win_event), 0, 0, 0x0002);
            if !hook.0.is_null() {
                STATE.with(|s| s.borrow_mut().hooks.push(hook.0 as isize));
            }
        }
    }
    changed();
}

/// Called by the dock when it is closing.
pub fn stop() {
    let (hooks, wnd) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let r = (std::mem::take(&mut s.hooks), s.hook_wnd);
        s.hook_wnd = 0;
        s.dock = 0;
        s.wins.clear();
        s.monitors.clear();
        s.flashing.clear();
        r
    });
    unsafe {
        for hk in hooks {
            let _ = UnhookWinEvent(HWINEVENTHOOK(hk as *mut _));
        }
        if wnd != 0 {
            let _ = DeregisterShellHookWindow(h(wnd));
            let _ = DestroyWindow(h(wnd));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok() -> Facts {
        Facts { visible: true, has_title: true, ..Default::default() }
    }

    #[test]
    fn plain_window_is_eligible() {
        assert!(is_eligible(&ok()));
    }

    #[test]
    fn filters() {
        assert!(!is_eligible(&Facts { visible: false, ..ok() }));
        assert!(!is_eligible(&Facts { cloaked: true, ..ok() }));
        assert!(!is_eligible(&Facts { has_title: false, ..ok() }));
        assert!(!is_eligible(&Facts { own: true, ..ok() }));
        assert!(!is_eligible(&Facts { shell_class: true, ..ok() }));
        assert!(!is_eligible(&Facts { ex_style: WS_EX_TOOLWINDOW.0, ..ok() }));
        assert!(!is_eligible(&Facts { has_owner: true, ..ok() }));
        assert!(!is_eligible(&Facts { ex_style: WS_EX_NOACTIVATE.0, ..ok() }));
        assert!(!is_eligible(&Facts { deleted: true, ..ok() }));
    }

    #[test]
    fn a_minimizing_window_keeps_its_button_while_cloaked() {
        let cloaked = Facts { cloaked: true, ..ok() };
        assert!(keeps_button_while_cloaked(&cloaked, true));
        assert!(!keeps_button_while_cloaked(&cloaked, false));
        // Cloaked and also not an app window: it goes.
        assert!(!keeps_button_while_cloaked(&Facts { has_title: false, ..cloaked }, true));
    }

    #[test]
    fn shell_surfaces_are_not_apps() {
        // Start and Search are CoreWindows; a Store app is its frame window.
        assert!(is_shell_class("Windows.UI.Core.CoreWindow"));
        assert!(!is_shell_class("ApplicationFrameWindow"));
        // An APPWINDOW request does not put a shell surface on the dock.
        assert!(!is_eligible(&Facts { shell_class: true, ex_style: WS_EX_APPWINDOW.0, ..ok() }));
    }

    #[test]
    fn appwindow_overrides_tool_and_owner() {
        let f = Facts { ex_style: WS_EX_APPWINDOW.0 | WS_EX_TOOLWINDOW.0, has_owner: true, ..ok() };
        assert!(is_eligible(&f));
    }

    #[test]
    fn own_appwindow_is_eligible() {
        // SuiDock's standalone Customize window carries WS_EX_APPWINDOW and should appear on the dock.
        assert!(is_eligible(&Facts { own: true, ex_style: WS_EX_APPWINDOW.0, ..ok() }));
    }

    #[test]
    fn only_reaching_another_monitor_counts_as_a_move() {
        let mut seen = HashMap::from([(7, 100)]);
        assert!(!changed_monitor(&mut seen, 7, 100));
        assert!(changed_monitor(&mut seen, 7, 200));
        assert!(!changed_monitor(&mut seen, 7, 200));
    }

    #[test]
    fn per_monitor_filter() {
        let a = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let b = RECT { left: 1920, top: 0, right: 4480, bottom: 1440 };
        assert!(on_dock_monitor(true, a, a));
        assert!(!on_dock_monitor(true, b, a));
        assert!(on_dock_monitor(false, b, a));
    }

    #[test]
    fn group_keys() {
        assert_eq!(group_key("Foo.App!X", "C:\\a.exe", 1), "a:foo.app!x");
        assert_eq!(group_key("", "C:\\A.exe", 1), "e:c:\\a.exe");
        assert_eq!(group_key("", "", 7), "h:7");
    }
}
