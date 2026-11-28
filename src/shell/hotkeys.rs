//! Win+1..9 app shortcuts. A message-only window owns the hotkeys; a press posts
//! `AppHotkey(n)` (0-based) to the Apps widgets. ⚠ Explorer usually still owns Win+digit
//! (even with its taskbar hidden), so if any Win+digit fails to register, all nine fall back
//! through Alt+Win+digit, Ctrl+Alt+digit, and Ctrl+Shift+Alt+digit. `active()` says which
//! chord is in use.
//!
//! Lifetime: `start()` from `Apps::attach` (idempotent); the lead calls `stop()` once at
//! shutdown (before the dock window is destroyed).

use std::cell::Cell;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::events;
use crate::widgets::Kind;

/// Hotkey ids 1..=9 map to app slots 0..=8.
const FIRST_ID: i32 = 1;
const COUNT: i32 = 9;

/// Posted with `events::post_data(Kind::Apps, ..)` when the shortcut for slot `.0` fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppHotkey(pub usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chord {
    Win,
    AltWin,
    CtrlAlt,
    CtrlShiftAlt,
}

impl Chord {
    pub fn modifiers(self) -> HOT_KEY_MODIFIERS {
        match self {
            Chord::Win => MOD_WIN | MOD_NOREPEAT,
            Chord::AltWin => MOD_ALT | MOD_WIN | MOD_NOREPEAT,
            Chord::CtrlAlt => MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            Chord::CtrlShiftAlt => MOD_CONTROL | MOD_SHIFT | MOD_ALT | MOD_NOREPEAT,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Chord::Win => "Win+1..9",
            Chord::AltWin => "Alt+Win+1..9",
            Chord::CtrlAlt => "Ctrl+Alt+1..9",
            Chord::CtrlShiftAlt => "Ctrl+Shift+Alt+1..9",
        }
    }
}

/// Virtual key of the digit for hotkey `id`.
fn vk_of(id: i32) -> u32 {
    b'0' as u32 + id as u32
}

/// App slot for a WM_HOTKEY id, None when the id is not ours.
pub fn slot_of(id: i32) -> Option<usize> {
    (FIRST_ID..FIRST_ID + COUNT).contains(&id).then(|| (id - FIRST_ID) as usize)
}

/// The chords to try in order.
fn attempts() -> [Chord; 4] {
    [Chord::Win, Chord::AltWin, Chord::CtrlAlt, Chord::CtrlShiftAlt]
}

thread_local! {
    static WND: Cell<isize> = const { Cell::new(0) };
    static ACTIVE: Cell<Option<Chord>> = const { Cell::new(None) };
}

/// The chord currently registered, None when none could be.
pub fn active() -> Option<Chord> {
    ACTIVE.with(|a| a.get())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_HOTKEY {
        if let Some(slot) = slot_of(wp.0 as i32) {
            events::post_data(Kind::Apps, AppHotkey(slot));
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Registers all nine with `chord`; on any failure unregisters the ones that succeeded.
fn register_all(hwnd: HWND, chord: Chord) -> bool {
    for id in FIRST_ID..FIRST_ID + COUNT {
        if unsafe { RegisterHotKey(Some(hwnd), id, chord.modifiers(), vk_of(id)) }.is_err() {
            for done in FIRST_ID..id {
                unsafe {
                    let _ = UnregisterHotKey(Some(hwnd), done);
                }
            }
            return false;
        }
    }
    true
}

/// Creates the message-only window and registers the shortcuts (once per process).
pub fn start() {
    if WND.with(|w| w.get()) != 0 {
        return;
    }
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let class = w!("SuiDockHotkeys");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinst.into()), None) else {
            crate::log("hotkeys: message window failed");
            return;
        };
        WND.with(|w| w.set(hwnd.0 as isize));
        let chord = attempts().into_iter().find(|c| register_all(hwnd, *c));
        if chord.is_none() {
            crate::log("hotkeys: all Win/Alt+Win/Ctrl+Alt/Ctrl+Shift+Alt+digit chords taken");
        }
        ACTIVE.with(|a| a.set(chord));
    }
}

/// Unregisters the shortcuts and destroys the window. Called by the lead at shutdown.
pub fn stop() {
    let wnd = WND.with(|w| w.replace(0));
    if wnd == 0 {
        return;
    }
    let hwnd = HWND(wnd as *mut _);
    unsafe {
        for id in FIRST_ID..FIRST_ID + COUNT {
            let _ = UnregisterHotKey(Some(hwnd), id);
        }
        let _ = DestroyWindow(hwnd);
    }
    ACTIVE.with(|a| a.set(None));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_map_to_slots() {
        assert_eq!(slot_of(1), Some(0));
        assert_eq!(slot_of(9), Some(8));
        assert_eq!(slot_of(0), None);
        assert_eq!(slot_of(10), None);
        assert_eq!(vk_of(1), b'1' as u32);
        assert_eq!(vk_of(9), b'9' as u32);
    }

    #[test]
    fn fallback_chord() {
        assert_eq!(attempts(), [Chord::Win, Chord::AltWin, Chord::CtrlAlt, Chord::CtrlShiftAlt]);
        assert_eq!(Chord::Win.modifiers(), MOD_WIN | MOD_NOREPEAT);
        assert_eq!(Chord::AltWin.modifiers(), MOD_ALT | MOD_WIN | MOD_NOREPEAT);
        assert_eq!(Chord::CtrlAlt.modifiers(), MOD_CONTROL | MOD_ALT | MOD_NOREPEAT);
        assert_eq!(Chord::CtrlShiftAlt.modifiers(), MOD_CONTROL | MOD_SHIFT | MOD_ALT | MOD_NOREPEAT);
        assert_eq!(Chord::AltWin.label(), "Alt+Win+1..9");
        assert_eq!(Chord::CtrlAlt.label(), "Ctrl+Alt+1..9");
        assert_eq!(Chord::CtrlShiftAlt.label(), "Ctrl+Shift+Alt+1..9");
    }
}
