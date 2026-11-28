//! Keyboard layout, lock keys, touch keyboard. All calls are cheap user32/kernel32 reads, so
//! they are safe on the UI thread; there are no global hooks (callers poll while visible).

use std::ffi::c_void;
use std::path::PathBuf;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Globalization::{GetLocaleInfoEx, LCIDToLocaleName, LOCALE_SABBREVLANGNAME, LOCALE_SLOCALIZEDDISPLAYNAME};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, GetKeyboardLayout, GetKeyboardLayoutList, HKL, VK_CAPITAL, VK_NUMLOCK};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, WM_INPUTLANGCHANGEREQUEST};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// HKL as an integer (high word device/IME, low word LANGID).
    pub hkl: isize,
    /// Three-letter tag shown in the bar.
    pub short: String,
    /// Localized display name for menus and tooltips.
    pub name: String,
}

/// Bar tag from a locale abbreviation: upper case, at most three letters.
pub fn format_short(raw: &str) -> String {
    let s: String = raw.trim().chars().filter(|c| c.is_alphanumeric()).take(3).collect::<String>().to_uppercase();
    if s.is_empty() { "???".into() } else { s }
}

fn locale_name(langid: u16) -> Option<Vec<u16>> {
    let mut buf = [0u16; 85];
    let n = unsafe { LCIDToLocaleName(langid as u32, Some(&mut buf), 0) };
    (n > 1).then(|| buf[..n as usize].to_vec())
}

fn locale_info(name: &[u16], kind: u32) -> Option<String> {
    let mut buf = [0u16; 128];
    let n = unsafe { GetLocaleInfoEx(PCWSTR(name.as_ptr()), kind, Some(&mut buf)) };
    (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
}

/// Describes one layout handle.
pub fn describe(hkl: isize) -> Layout {
    let langid = (hkl as usize & 0xFFFF) as u16;
    let name = locale_name(langid);
    let short = name.as_deref().and_then(|n| locale_info(n, LOCALE_SABBREVLANGNAME)).map(|s| format_short(&s)).unwrap_or_else(|| "???".into());
    let long = name.as_deref().and_then(|n| locale_info(n, LOCALE_SLOCALIZEDDISPLAYNAME)).unwrap_or_else(|| short.clone());
    Layout { hkl, short, name: long }
}

/// Foreground window that does not belong to this process (the dock itself is not typed into).
pub fn foreground_other() -> Option<HWND> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        (pid != GetCurrentProcessId()).then_some(fg)
    }
}

/// Layout in use by `win`'s thread.
pub fn layout_of(win: HWND) -> isize {
    unsafe {
        let tid = GetWindowThreadProcessId(win, None);
        GetKeyboardLayout(tid).0 as isize
    }
}

/// Every installed layout, in the order Windows cycles them.
pub fn list() -> Vec<Layout> {
    unsafe {
        let n = GetKeyboardLayoutList(None);
        if n <= 0 {
            return Vec::new();
        }
        let mut raw = vec![HKL(std::ptr::null_mut::<c_void>()); n as usize];
        let got = GetKeyboardLayoutList(Some(&mut raw));
        raw.truncate(got.max(0) as usize);
        raw.into_iter().map(|h| describe(h.0 as isize)).collect()
    }
}

/// Index of `hkl` in `list`: exact match first, then by language.
pub fn position(list: &[Layout], hkl: isize) -> Option<usize> {
    list.iter().position(|l| l.hkl == hkl).or_else(|| list.iter().position(|l| (l.hkl & 0xFFFF) == (hkl & 0xFFFF)))
}

/// Layout after `hkl`, wrapping around.
pub fn next(list: &[Layout], hkl: isize) -> Option<isize> {
    if list.len() < 2 {
        return None;
    }
    let i = position(list, hkl).map(|i| (i + 1) % list.len()).unwrap_or(0);
    Some(list[i].hkl)
}

/// Asks `win` to switch to `hkl`.
pub fn activate(win: HWND, hkl: isize) {
    unsafe {
        let _ = PostMessageW(Some(win), WM_INPUTLANGCHANGEREQUEST, WPARAM(0), LPARAM(hkl));
    }
}

/// (caps lock, num lock) toggle state.
pub fn lock_keys() -> (bool, bool) {
    unsafe { (GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0, GetKeyState(VK_NUMLOCK.0 as i32) & 1 != 0) }
}

/// Touch keyboard executable, or the on-screen keyboard when it is missing.
pub fn keyboard_program() -> PathBuf {
    let common = std::env::var_os("CommonProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files\Common Files"));
    let tab = common.join(r"microsoft shared\ink\TabTip.exe");
    if tab.exists() { tab } else { PathBuf::from("osk.exe") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(hkl: isize) -> Layout {
        Layout { hkl, short: String::new(), name: String::new() }
    }

    #[test]
    fn short_names() {
        assert_eq!(format_short("ENG"), "ENG");
        assert_eq!(format_short("fra"), "FRA");
        assert_eq!(format_short("  en-US "), "ENU");
        assert_eq!(format_short(""), "???");
        assert_eq!(format_short("\0"), "???");
    }

    #[test]
    fn next_wraps_and_matches_language() {
        let list = [l(0x04090409), l(0x040C040C), l(0x04070407)];
        assert_eq!(next(&list, 0x04090409), Some(0x040C040C));
        assert_eq!(next(&list, 0x04070407), Some(0x04090409));
        assert_eq!(next(&list, 0x1234040C), Some(0x04070407));
        assert_eq!(next(&list[..1], 0x04090409), None);
    }

    #[test]
    fn describe_does_not_panic() {
        let d = describe(0x04090409);
        assert!(!d.short.is_empty());
    }
}
