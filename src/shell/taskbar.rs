//! Hides and restores Explorer's taskbar without touching system files or policies.
//! The original appbar state is written to shell-state.json *before* anything changes,
//! so a crash, a watchdog or the next launch can always put it back.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use serde::{Deserialize, Serialize};
use windows::core::{w, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::*;

const STATE_FILE: &str = "shell-state.json";

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ShellState {
    pub hidden: bool,
    /// ABM_GETSTATE value before SuiDock changed it.
    pub appbar_state: u32,
}

static HIDDEN: AtomicBool = AtomicBool::new(false);
static HOOK: AtomicIsize = AtomicIsize::new(0);

fn load_state() -> ShellState {
    crate::config::load_json(STATE_FILE)
}

fn save_state(s: &ShellState) {
    crate::config::save_json(STATE_FILE, s);
}

/// Explorer's primary taskbar. Skips SuiDock's own tray-host window of the same class.
fn primary() -> Option<HWND> {
    let me = std::process::id();
    let mut after: Option<HWND> = None;
    for _ in 0..8 {
        let h = unsafe { FindWindowExW(None, after, w!("Shell_TrayWnd"), None).ok().filter(|h| !h.0.is_null())? };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        if pid != me {
            return Some(h);
        }
        after = Some(h);
    }
    None
}

/// The space each of Explorer's bars would take: its monitor, edge and height. None of them
/// does when the user had the taskbar on auto-hide before SuiDock.
pub fn reserved_bands() -> Vec<(RECT, crate::config::Edge, i32)> {
    if load_state().appbar_state & ABS_AUTOHIDE != 0 {
        return Vec::new();
    }
    trays()
        .into_iter()
        .filter_map(|t| {
            let mut r = RECT::default();
            unsafe { GetWindowRect(t, &mut r) }.ok()?;
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            unsafe { GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool().then_some(())?;
            let (edge, r) = explorer_rect_on(mi.rcMonitor)?;
            Some((mi.rcMonitor, edge, r.bottom - r.top))
        })
        .collect()
}

/// Explorer's bar (primary or secondary) on `monitor` and the edge it sits on.
pub fn explorer_rect_on(monitor: RECT) -> Option<(crate::config::Edge, RECT)> {
    for t in trays() {
        let mut r = RECT::default();
        if unsafe { GetWindowRect(t, &mut r) }.is_err() {
            continue;
        }
        let cx = (r.left + r.right) / 2;
        let cy = (r.top + r.bottom) / 2;
        let inside = cx >= monitor.left && cx < monitor.right && cy >= monitor.top && cy < monitor.bottom;
        // A horizontal bar only: Explorer's bar spans the monitor width.
        if inside && r.right - r.left > r.bottom - r.top {
            let edge = if cy < (monitor.top + monitor.bottom) / 2 { crate::config::Edge::Top } else { crate::config::Edge::Bottom };
            return Some((edge, r));
        }
    }
    None
}

/// The primary taskbar and every secondary-monitor taskbar.
pub fn trays() -> Vec<HWND> {
    let mut v: Vec<HWND> = primary().into_iter().collect();
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<HWND>);
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut buf) as usize;
        if String::from_utf16_lossy(&buf[..n]) == "Shell_SecondaryTrayWnd" {
            v.push(hwnd);
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn appbar_msg(msg: u32, hwnd: HWND, lparam: isize) -> usize {
    let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: hwnd, lParam: LPARAM(lparam), ..Default::default() };
    unsafe { SHAppBarMessage(msg, &mut abd) }
}

/// Takes over: saves the current state, switches Explorer's bar to auto-hide (so it gives
/// back the work area) and hides every taskbar window.
pub fn hide() {
    let Some(tray) = primary() else {
        crate::log("no Shell_TrayWnd: Explorer is not the shell, nothing to hide");
        return;
    };
    HIDDEN.store(true, Ordering::SeqCst);
    // The appbar calls are synchronous round trips into Explorer (~100 ms); run them beside
    // window creation. The order inside stays: save the state, then change anything.
    let raw = tray.0 as isize;
    let worker = std::thread::spawn(move || {
        let tray = HWND(raw as *mut _);
        let mut state = load_state();
        if !state.hidden {
            state.appbar_state = appbar_msg(ABM_GETSTATE, tray, 0) as u32;
        }
        state.hidden = true;
        save_state(&state);
        if !HIDDEN.load(Ordering::SeqCst) {
            return; // restore() already ran
        }
        appbar_msg(ABM_SETSTATE, tray, (state.appbar_state | ABS_AUTOHIDE) as isize);
        for t in trays() {
            unsafe {
                let _ = ShowWindowAsync(t, SW_HIDE);
            }
        }
    });
    *HIDE_WORKER.lock().unwrap_or_else(|e| e.into_inner()) = Some(worker);
    // Out-of-context WinEvent hooks deliver to the installing thread: keep it on the UI thread.
    install_show_hook();
}

static HIDE_WORKER: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

/// Hides any Explorer taskbar window that is currently visible, without round-tripping `ABM_SETSTATE`.
pub fn hide_visible() {
    if !HIDDEN.load(Ordering::SeqCst) {
        return;
    }
    for t in trays() {
        unsafe {
            if IsWindowVisible(t).as_bool() {
                let _ = ShowWindowAsync(t, SW_HIDE);
            }
        }
    }
}

/// Explorer re-shows its bar now and then (Start, explorer restart, display change).
pub fn reassert() {
    if !HIDDEN.load(Ordering::SeqCst) {
        return;
    }
    if let Some(tray) = primary() {
        let state = load_state();
        appbar_msg(ABM_SETSTATE, tray, (state.appbar_state | ABS_AUTOHIDE) as isize);
    }
    hide_visible();
}

/// Puts everything back. Idempotent and safe to call from crash handlers and the watchdog.
pub fn restore() {
    HIDDEN.store(false, Ordering::SeqCst);
    // A hide still in flight must finish (state saved) before it is undone.
    if let Ok(mut w) = HIDE_WORKER.try_lock() {
        if let Some(h) = w.take() {
            let _ = h.join();
        }
    }
    let h = HOOK.swap(0, Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = UnhookWinEvent(HWINEVENTHOOK(h as *mut _));
        }
    }
    // Before Explorer's bar returns, so its own work-area update has the last word.
    crate::shell::appbar::unclaim_all();
    let state = load_state();
    // Async: a synchronous call into Explorer can stall while it is still cleaning up after
    // a dock process that just died. SW_SHOW, not SW_SHOWNA, which Explorer ignores.
    for t in trays() {
        unsafe {
            let _ = ShowWindowAsync(t, SW_SHOW);
        }
    }
    if state.hidden {
        save_state(&ShellState { hidden: false, ..state });
        if let Some(tray) = primary() {
            crate::log("restore: resetting taskbar auto-hide state");
            appbar_msg(ABM_SETSTATE, tray, state.appbar_state as isize);
            crate::log("restore: done");
        }
        for t in trays() {
            unsafe {
                let _ = ShowWindowAsync(t, SW_SHOW);
            }
        }
    }
}

/// On launch: a previous run that died while the taskbar was hidden is undone first.
pub fn recover_stale() {
    if load_state().hidden {
        crate::log("restoring taskbar left hidden by a previous run");
        restore();
    }
}

/// Explorer's taskbar edge and reserved rectangle (screen pixels).
#[allow(dead_code)]
pub fn explorer_rect() -> Option<(crate::config::Edge, windows::Win32::Foundation::RECT)> {
    let tray = primary()?;
    let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: tray, ..Default::default() };
    if unsafe { SHAppBarMessage(windows::Win32::UI::Shell::ABM_GETTASKBARPOS, &mut abd) } == 0 {
        return None;
    }
    let edge = if abd.uEdge == windows::Win32::UI::Shell::ABE_TOP { crate::config::Edge::Top } else { crate::config::Edge::Bottom };
    Some((edge, abd.rc))
}

/// Which edge Explorer's taskbar sits on (top or bottom only; left/right map to bottom).
pub fn explorer_edge() -> Option<crate::config::Edge> {
    let tray = primary()?;
    let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: tray, ..Default::default() };
    unsafe { SHAppBarMessage(windows::Win32::UI::Shell::ABM_GETTASKBARPOS, &mut abd) };
    Some(if abd.uEdge == windows::Win32::UI::Shell::ABE_TOP { crate::config::Edge::Top } else { crate::config::Edge::Bottom })
}

#[allow(dead_code)]
pub fn is_hidden() -> bool {
    HIDDEN.load(Ordering::SeqCst)
}

unsafe extern "system" fn on_show(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, _: i32, _: u32, _: u32) {
    if !matches!(event, EVENT_OBJECT_CREATE | EVENT_OBJECT_SHOW) || id_object != OBJID_WINDOW.0 || !HIDDEN.load(Ordering::SeqCst) {
        return;
    }
    let mut buf = [0u16; 64];
    let n = GetClassNameW(hwnd, &mut buf) as usize;
    let class = String::from_utf16_lossy(&buf[..n]);
    if class == "Shell_TrayWnd" || class == "Shell_SecondaryTrayWnd" {
        let _ = ShowWindowAsync(hwnd, SW_HIDE);
    }
}

fn install_show_hook() {
    if HOOK.load(Ordering::SeqCst) != 0 {
        return;
    }
    let Some(tray) = primary() else { return };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(tray, Some(&mut pid)) };
    let hook = unsafe { SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, None, Some(on_show), pid, 0, WINEVENT_OUTOFCONTEXT) };
    HOOK.store(hook.0 as isize, Ordering::SeqCst);
}

/// Called when Explorer restarts (the "TaskbarCreated" broadcast): the hook is per-process.
pub fn explorer_restarted() {
    let h = HOOK.swap(0, Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = UnhookWinEvent(HWINEVENTHOOK(h as *mut _));
        }
    }
    if HIDDEN.load(Ordering::SeqCst) {
        install_show_hook();
        reassert();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_with_defaults() {
        let s: ShellState = serde_json::from_str("{}").unwrap();
        assert_eq!(s, ShellState::default());
        let s: ShellState = serde_json::from_str(r#"{"hidden":true,"appbar_state":2}"#).unwrap();
        assert!(s.hidden && s.appbar_state == 2);
    }
}
