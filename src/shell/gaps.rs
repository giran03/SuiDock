//! What the dock needs to know about mouse presses it does not receive, through one
//! low-level mouse hook:
//!
//! - **Gaps.** A dock cuts the empty space between its capsules out of its window region, so
//!   clicks, the wheel and drops there reach whatever is underneath. The secondary button is
//!   the exception: a click of it in a gap is kept from the window underneath and handed to
//!   the dock, which opens its menu. (Giving the dock its whole window back during the press
//!   does not work: Windows has already picked the window underneath.)
//! - **Outside presses.** An open popover is told about every press outside it, so it closes
//!   even when it never became the active window.
//!
//! No input is recorded or injected. The hook has its own thread, so a busy UI thread never
//! delays the mouse elsewhere.

use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, Once};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Posted to a dock after a secondary click in one of its gaps; wParam and lParam are the
/// screen x and y.
pub const WM_APP_GAP_CLICK: u32 = WM_APP + 22;
/// Posted to a watched popover when a button goes down outside it.
pub const WM_APP_OUTSIDE_PRESS: u32 = WM_APP + 23;
const WM_APP_SYNC_HOOK: u32 = WM_APP + 1;

/// One dock window with gaps, in screen pixels.
#[derive(Clone, Debug, PartialEq)]
struct Strip {
    hwnd: isize,
    rect: RECT,
    /// Horizontal spans (screen x) that stay part of the window.
    keep: Vec<(i32, i32)>,
}

static STRIPS: Mutex<Vec<Strip>> = Mutex::new(Vec::new());
/// Popovers currently open.
static POPOVERS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
/// Lock-free counts so the hook thread and `hook_proc` avoid locking or staying installed when idle.
static STRIP_COUNT: AtomicUsize = AtomicUsize::new(0);
static POPOVER_COUNT: AtomicUsize = AtomicUsize::new(0);
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
/// The dock whose gap took the secondary button down; its release belongs to it too.
static HELD: AtomicIsize = AtomicIsize::new(0);

fn lock<T>(m: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn contains(r: RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

fn want_hook() -> bool {
    STRIP_COUNT.load(Ordering::Relaxed) + POPOVER_COUNT.load(Ordering::Relaxed) > 0
}

fn notify_hook() {
    let tid = HOOK_THREAD.load(Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_APP_SYNC_HOOK, WPARAM(0), LPARAM(0));
        }
    }
}

fn start_hook() {
    if !want_hook() {
        return;
    }
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let _ = std::thread::Builder::new().name("suidock-mouse".into()).spawn(run_hook);
    });
    notify_hook();
}

/// The dock whose gap contains `p`.
fn gap_at(strips: &[Strip], p: POINT) -> Option<isize> {
    strips
        .iter()
        .find(|s| contains(s.rect, p) && !s.keep.iter().any(|&(a, b)| p.x >= a && p.x < b))
        .map(|s| s.hwnd)
}

/// Records where `hwnd`'s gaps are. `keep` is in window pixels.
pub fn set(hwnd: HWND, rect: RECT, keep: &[(i32, i32)]) {
    let strip = Strip { hwnd: hwnd.0 as isize, rect, keep: keep.iter().map(|&(a, b)| (a + rect.left, b + rect.left)).collect() };
    {
        let mut all = lock(&STRIPS);
        all.retain(|s| s.hwnd != strip.hwnd);
        all.push(strip);
        STRIP_COUNT.store(all.len(), Ordering::SeqCst);
    }
    start_hook();
}

/// `hwnd` has no gaps any more.
pub fn remove(hwnd: HWND) {
    let removed = {
        let mut all = lock(&STRIPS);
        let before = all.len();
        all.retain(|s| s.hwnd != hwnd.0 as isize);
        STRIP_COUNT.store(all.len(), Ordering::SeqCst);
        all.len() != before
    };
    if removed {
        if HELD.load(Ordering::SeqCst) == hwnd.0 as isize {
            HELD.store(0, Ordering::SeqCst);
        }
        notify_hook();
    }
}

/// Starts telling the popover `hwnd` about presses outside it.
pub fn watch_popover(hwnd: HWND) {
    {
        let mut all = lock(&POPOVERS);
        if !all.contains(&(hwnd.0 as isize)) {
            all.push(hwnd.0 as isize);
            POPOVER_COUNT.store(all.len(), Ordering::SeqCst);
        }
    }
    start_hook();
}

pub fn unwatch_popover(hwnd: HWND) {
    let removed = {
        let mut all = lock(&POPOVERS);
        let before = all.len();
        all.retain(|h| *h != hwnd.0 as isize);
        POPOVER_COUNT.store(all.len(), Ordering::SeqCst);
        all.len() != before
    };
    if removed {
        notify_hook();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    Down { secondary: bool },
    Up { secondary: bool },
}

/// Button messages as presses; the hook sees physical buttons, hence `swapped`.
fn press_of(message: u32, swapped: bool) -> Option<Press> {
    let (left, right) = (swapped, !swapped);
    match message {
        WM_LBUTTONDOWN => Some(Press::Down { secondary: left }),
        WM_RBUTTONDOWN => Some(Press::Down { secondary: right }),
        WM_MBUTTONDOWN => Some(Press::Down { secondary: false }),
        WM_LBUTTONUP => Some(Press::Up { secondary: left }),
        WM_RBUTTONUP => Some(Press::Up { secondary: right }),
        _ => None,
    }
}

/// True when a window above `dock` takes the pointer at `p` (a popover, another overlay, a
/// fullscreen app the dock went behind). Reads window facts only: no message is sent from
/// the hook.
unsafe fn covered(dock: HWND, p: POINT) -> bool {
    if !IsWindowVisible(dock).as_bool() {
        return true;
    }
    let mut above = GetWindow(dock, GW_HWNDPREV);
    while let Ok(w) = above {
        if w.0.is_null() {
            break;
        }
        let mut r = RECT::default();
        if IsWindowVisible(w).as_bool()
            && GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 == 0
            && GetWindowRect(w, &mut r).is_ok()
            && contains(r, p)
        {
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(w, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
            if cloaked == 0 {
                return true;
            }
        }
        above = GetWindow(w, GW_HWNDPREV);
    }
    false
}

fn post(hwnd: isize, message: u32, wp: usize, lp: isize) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), message, WPARAM(wp), LPARAM(lp));
    }
}

unsafe extern "system" fn hook_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let msg = wp.0 as u32;
        // Fast reject mouse moves / wheels before calling GetSystemMetrics or taking any locks.
        if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP) {
            if let Some(press) = press_of(msg, GetSystemMetrics(SM_SWAPBUTTON) != 0) {
                let at = (*(lp.0 as *const MSLLHOOKSTRUCT)).pt;
                match press {
                    Press::Down { secondary } => {
                        // Posted before the press is delivered, so a popover closes before the
                        // dock acts on the same click. Locks are released before any call out.
                        if POPOVER_COUNT.load(Ordering::Relaxed) > 0 {
                            let open: Vec<isize> = lock(&POPOVERS).clone();
                            for h in open {
                                let mut r = RECT::default();
                                if GetWindowRect(HWND(h as *mut _), &mut r).is_ok() && !contains(r, at) {
                                    post(h, WM_APP_OUTSIDE_PRESS, 0, 0);
                                }
                            }
                        }
                        if secondary && STRIP_COUNT.load(Ordering::Relaxed) > 0 {
                            let dock = gap_at(&lock(&STRIPS), at);
                            if let Some(dock) = dock.filter(|d| !covered(HWND(*d as *mut _), at)) {
                                HELD.store(dock, Ordering::SeqCst);
                                return LRESULT(1);
                            }
                        }
                    }
                    Press::Up { secondary: true } => {
                        let dock = HELD.swap(0, Ordering::SeqCst);
                        if dock != 0 {
                            post(dock, WM_APP_GAP_CLICK, at.x as isize as usize, at.y as isize);
                            return LRESULT(1);
                        }
                    }
                    Press::Up { .. } => {}
                }
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

unsafe fn sync_hook(hook: &mut Option<HHOOK>, module: windows::Win32::Foundation::HINSTANCE) {
    let want = want_hook();
    if want && hook.is_none() {
        match SetWindowsHookExW(WH_MOUSE_LL, Some(hook_proc), Some(module), 0) {
            Ok(h) => *hook = Some(h),
            Err(e) => crate::log(&format!("mouse hook: {e}; gap right-clicks go underneath and popovers close only on focus loss")),
        }
    } else if !want {
        if let Some(h) = hook.take() {
            let _ = UnhookWindowsHookEx(h);
        }
    }
}

fn run_hook() {
    unsafe {
        let module: windows::Win32::Foundation::HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let mut msg = MSG::default();
        // Force creation of the thread message queue before publishing HOOK_THREAD.
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        HOOK_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        let mut hook: Option<HHOOK> = None;
        sync_hook(&mut hook, module);
        // Low-level hooks are delivered through this thread's message loop.
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_APP_SYNC_HOOK {
                sync_hook(&mut hook, module);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Some(h) = hook.take() {
            let _ = UnhookWindowsHookEx(h);
        }
        HOOK_THREAD.store(0, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_are_inside_the_strip_and_outside_the_capsules() {
        let strips = [Strip { hwnd: 7, rect: RECT { left: -1080, top: -851, right: 0, bottom: -787 }, keep: vec![(-1080, -1010), (-660, -420)] }];
        let at = |x, y| gap_at(&strips, POINT { x, y });
        assert_eq!(at(-900, -820), Some(7));
        assert_eq!(at(-100, -820), Some(7));
        // On a capsule, below the dock, and on another monitor.
        assert_eq!(at(-1050, -820), None);
        assert_eq!(at(-500, -820), None);
        assert_eq!(at(-900, -700), None);
        assert_eq!(at(200, -820), None);
    }

    #[test]
    fn swapped_buttons_make_the_physical_left_one_secondary() {
        assert_eq!(press_of(WM_RBUTTONDOWN, false), Some(Press::Down { secondary: true }));
        assert_eq!(press_of(WM_LBUTTONDOWN, false), Some(Press::Down { secondary: false }));
        assert_eq!(press_of(WM_LBUTTONDOWN, true), Some(Press::Down { secondary: true }));
        assert_eq!(press_of(WM_LBUTTONUP, true), Some(Press::Up { secondary: true }));
        assert_eq!(press_of(WM_MOUSEMOVE, false), None);
    }
}
