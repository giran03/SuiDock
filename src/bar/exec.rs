//! Shell work for Command Bar actions. Everything here runs after the bar has closed
//! (through `app::defer`), never while a window procedure holds the app state.

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, ShellExecuteW, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsWindow, SetForegroundWindow, SW_SHOWNORMAL};

/// ShellExecute with `verb` ("open", "runas").
pub fn shell(verb: &str, file: &str, args: &str) {
    let (v, f, a) = (HSTRING::from(verb), HSTRING::from(file), HSTRING::from(args));
    unsafe {
        ShellExecuteW(None, &v, &f, if args.is_empty() { PCWSTR::null() } else { PCWSTR(a.as_ptr()) }, PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub fn run(exe: &str, args: &str, admin: bool) {
    shell(if admin { "runas" } else { "open" }, exe, args);
}

/// Explorer with `path` selected.
pub fn reveal(path: &str) {
    let path = path.trim_end_matches(['\\', '/']);
    let args = format!("/select,\"{path}\"");
    unsafe {
        ShellExecuteW(None, w!("open"), w!("explorer.exe"), &HSTRING::from(args), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// Gives the window that was in front before the bar opened its focus back, then sends
/// Ctrl+V (the clipboard was filled already), but only if that window really is in front
/// by then: otherwise the text stays on the clipboard and goes nowhere. Elevated windows
/// refuse it (UIPI); the text is still on the clipboard then too.
pub fn paste_into(prev: isize) {
    let h = HWND(prev as *mut _);
    unsafe {
        if prev == 0 || !IsWindow(Some(h)).as_bool() {
            return;
        }
        let _ = SetForegroundWindow(h);
    }
    let _ = std::thread::Builder::new().name("suidock-paste".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(90));
        if unsafe { GetForegroundWindow() }.0 as isize != prev {
            return;
        }
        let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() } },
        };
        let inputs = [key(VK_CONTROL, false), key(VK_V, false), key(VK_V, true), key(VK_CONTROL, true)];
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    });
}

/// True while a fullscreen game, video or presentation is in front.
pub fn fullscreen_busy() -> bool {
    match unsafe { SHQueryUserNotificationState() } {
        Ok(s) => s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_BUSY || s == QUNS_PRESENTATION_MODE,
        Err(_) => false,
    }
}
