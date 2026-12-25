//! Launching and activating apps. Callers run these through `app::defer`.

use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_NO_ASSOCIATION, ERROR_PATH_NOT_FOUND, HWND, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, TerminateProcess, PROCESS_TERMINATE,
};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, IsWindowEnabled, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VK_MENU,
};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    IShellLinkW, ShellExecuteExW, ShellLink, SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::Pin;

fn h(v: isize) -> HWND {
    HWND(v as *mut _)
}

/// The file `ShellExecute` should open for a pin or running app: packaged apps go through
/// `shell:AppsFolder\<AUMID>`, everything else through its path.
pub fn launch_target(path: &str, aumid: &str) -> String {
    if aumid.contains('!') || (path.is_empty() && !aumid.is_empty()) {
        format!("shell:AppsFolder\\{aumid}")
    } else {
        path.to_string()
    }
}

/// Why `file` did not start, for the user. None when the user said no to the admin prompt.
fn launch_failure(file: &str, error: WIN32_ERROR) -> Option<String> {
    let name = file.strip_prefix("shell:AppsFolder\\").unwrap_or(file);
    let name = name.rsplit(['\\', '/']).next().filter(|n| !n.is_empty()).unwrap_or(name);
    Some(match error {
        ERROR_CANCELLED => return None,
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => format!("\"{name}\" was not found. It may have been moved, renamed or uninstalled."),
        ERROR_ACCESS_DENIED => format!("Windows did not allow \"{name}\" to be opened."),
        ERROR_NO_ASSOCIATION => format!("No app is set to open \"{name}\"."),
        other => format!("\"{name}\" could not be opened. {}", windows::core::Error::from(other).message().trim()),
    })
}

/// Runs `file` with `args`; `admin` uses the "runas" verb. A failure is shown to the user.
pub fn launch(file: &str, args: &str, admin: bool) {
    if file.is_empty() {
        return;
    }
    let file = file.to_string();
    let args = args.to_string();
    // Passes the click's foreground right on, so an app that is already running (say in the
    // tray) can bring its own window to the front instead of opening it behind others.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let file = HSTRING::from(file);
        let args = HSTRING::from(args);
        let verb = if admin { w!("runas") } else { w!("open") };
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI,
            lpVerb: verb,
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: if args.is_empty() { PCWSTR::null() } else { PCWSTR(args.as_ptr()) },
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if ShellExecuteExW(&mut info).is_err() {
            let error = GetLastError();
            crate::log(&format!("launch failed: error {}", error.0));
            if let Some(message) = launch_failure(&file.to_string_lossy(), error) {
                crate::events::post(crate::events::Event::Alert { title: "Could not open", message, icon: "warning" });
            }
        }
    });
}

/// Runs a program, asking for elevation if it needs it, and waits for it to close: its exit
/// code, or the Windows error that kept it from being run or read. Blocks; for workers.
pub fn run_and_wait(file: &str, args: &str) -> Result<u32, u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let (file, args) = (HSTRING::from(file), HSTRING::from(args));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("open"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if ShellExecuteExW(&mut info).is_err() {
            return Err(GetLastError().0);
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0;
        let read = GetExitCodeProcess(info.hProcess, &mut code);
        let result = match read {
            Ok(()) => Ok(code),
            Err(_) => Err(GetLastError().0),
        };
        let _ = CloseHandle(info.hProcess);
        result
    }
}

/// Runs a shell verb on `file` ("pintostartscreen", "properties"). Verbs a given file does
/// not have are ignored by the shell.
pub fn shell_verb(file: &str, verb: &str) {
    if file.is_empty() || verb.is_empty() {
        return;
    }
    let (file, verb) = (file.to_string(), verb.to_string());
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let (file, verb) = (HSTRING::from(file), HSTRING::from(verb));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            // The id-list mask is what makes verbs such as "properties" reach the item.
            fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_INVOKEIDLIST,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let _ = ShellExecuteExW(&mut info);
    });
}

/// Opens the file's folder in Explorer with the file selected.
pub fn show_in_folder(path: &str) {
    if path.is_empty() || path.starts_with("shell:") {
        return;
    }
    launch("explorer.exe", &format!("/select,\"{path}\""), false);
}

/// Maximizes a window.
pub fn maximize(hwnd: isize) {
    unsafe {
        let _ = ShowWindowAsync(h(hwnd), SW_MAXIMIZE);
    }
}

/// Restores a minimized or maximized window without taking the focus.
pub fn restore(hwnd: isize) {
    unsafe {
        let _ = ShowWindowAsync(h(hwnd), SW_RESTORE);
    }
}

/// True when the foreground window (or its owner) is `hwnd`.
pub fn is_foreground(hwnd: isize) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let root = GetAncestor(fg, GA_ROOTOWNER);
        fg.0 as isize == hwnd || root.0 as isize == hwnd
    }
}

/// Restores (if minimized), raises a window above the others and gives it the keyboard.
/// Works reliably even when a fullscreen or borderless-fullscreen window is open or
/// when Start / Alt-Tab currently holds the foreground lock.
pub fn activate(hwnd: isize) {
    let wnd = h(hwnd);
    unsafe {
        if !IsWindow(Some(wnd)).as_bool() {
            return;
        }
        let hung = IsHungAppWindow(wnd).as_bool();
        if IsIconic(wnd).as_bool() {
            if hung {
                let _ = ShowWindowAsync(wnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(wnd, SW_RESTORE);
            }
        } else if !IsWindowVisible(wnd).as_bool() {
            let _ = ShowWindowAsync(wnd, SW_SHOW);
        }
        // A window blocked by its own dialog is disabled: the dialog is what takes the keyboard.
        let popup = GetLastActivePopup(wnd);
        let target = if popup != wnd && IsWindowVisible(popup).as_bool() && IsWindowEnabled(popup).as_bool() { popup } else { wnd };
        let was_topmost = (GetWindowLongW(target, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as i32) != 0;
        let _ = SetWindowPos(target, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = SetForegroundWindow(target);
        if is_front(target) {
            return;
        }
        // Only perform the topmost Z-order lift when normal foreground activation did not immediately win.
        let raise = || {
            if !was_topmost {
                let _ = SetWindowPos(target, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                let _ = SetWindowPos(target, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            } else {
                let _ = SetWindowPos(target, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            }
        };
        // The extended Alt key press lifts the foreground lock even from a NOACTIVATE dock.
        keybd_event(VK_MENU.0 as u8, 0x38, KEYEVENTF_EXTENDEDKEY, 0);
        keybd_event(VK_MENU.0 as u8, 0x38, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP, 0);
        let _ = SetForegroundWindow(target);
        if is_front(target) {
            raise();
            return;
        }
        // Attach to both the current foreground thread and the target thread to transfer focus.
        let front = GetForegroundWindow();
        let me = GetCurrentThreadId();
        let front_tid = if !front.0.is_null() && !IsHungAppWindow(front).as_bool() {
            GetWindowThreadProcessId(front, None)
        } else {
            0
        };
        let target_tid = if !IsHungAppWindow(target).as_bool() {
            GetWindowThreadProcessId(target, None)
        } else {
            0
        };
        let attached_front = front_tid != 0 && front_tid != me && AttachThreadInput(me, front_tid, true).as_bool();
        let attached_target = target_tid != 0 && target_tid != me && target_tid != front_tid && AttachThreadInput(me, target_tid, true).as_bool();
        let _ = BringWindowToTop(target);
        let _ = SetForegroundWindow(target);
        if attached_target {
            let _ = AttachThreadInput(me, target_tid, false);
        }
        if attached_front {
            let _ = AttachThreadInput(me, front_tid, false);
        }
        if !is_front(target) {
            SwitchToThisWindow(target, true);
            if target != wnd {
                let _ = SetForegroundWindow(wnd);
            }
        }
        raise();
    }
}

/// True when `wnd` (or its owned child/core window) is the foreground window.
fn is_front(wnd: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        fg == wnd || GetAncestor(fg, GA_ROOTOWNER) == wnd
    }
}

/// Minimizes a window.
pub fn minimize(hwnd: isize) {
    unsafe {
        let _ = ShowWindowAsync(h(hwnd), SW_MINIMIZE);
    }
}

/// Minimizes when it is already the foreground window, otherwise activates it.
pub fn toggle(hwnd: isize) {
    if is_foreground(hwnd) {
        minimize(hwnd);
    } else {
        activate(hwnd);
    }
}

pub fn close(hwnd: isize) {
    unsafe {
        let _ = PostMessageW(Some(h(hwnd)), WM_CLOSE, Default::default(), Default::default());
    }
}

/// Terminates the unique owning process(es) of the given windows, never our own.
pub fn end_process(hwnds: &[isize]) {
    let mut pids = Vec::new();
    unsafe {
        let me = GetCurrentProcessId();
        for &hwnd in hwnds {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h(hwnd), Some(&mut pid));
            if pid != 0 && pid != me && !pids.contains(&pid) {
                pids.push(pid);
            }
        }
        for pid in pids {
            if let Ok(p) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(p, 1);
                let _ = CloseHandle(p);
            }
        }
    }
}

/// Reads Explorer's pinned taskbar shortcuts, oldest first.
pub fn import_explorer_pins() -> Vec<Pin> {
    let Some(appdata) = std::env::var_os("APPDATA") else { return Vec::new() };
    let dir = std::path::Path::new(&appdata).join("Microsoft/Internet Explorer/Quick Launch/User Pinned/TaskBar");
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().map(|x| x.eq_ignore_ascii_case("lnk")).unwrap_or(false))
        .map(|e| (e.metadata().and_then(|m| m.created()).unwrap_or(std::time::UNIX_EPOCH), e.path()))
        .collect();
    files.sort();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    files.into_iter().filter_map(|(_, p)| read_link(&p)).collect()
}

fn read_link(p: &std::path::Path) -> Option<Pin> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(p.as_os_str()), STGM_READ).ok()?;
        let mut path = [0u16; 1024];
        let mut fd = WIN32_FIND_DATAW::default();
        let _ = link.GetPath(&mut path, &mut fd, 0);
        let mut args = [0u16; 1024];
        let _ = link.GetArguments(&mut args);
        let aumid = link
            .cast::<IPropertyStore>()
            .ok()
            .and_then(|s| s.GetValue(&PKEY_AppUserModel_ID).ok())
            .map(|pv| pv.to_string())
            .unwrap_or_default();
        let path = wide_to_string(&path);
        if path.is_empty() && aumid.is_empty() {
            return None;
        }
        let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        Some(Pin { path, args: wide_to_string(&args), aumid, name })
    }
}

fn wide_to_string(b: &[u16]) -> String {
    let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..n])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        assert_eq!(launch_target("C:\\a.exe", ""), "C:\\a.exe");
        assert_eq!(launch_target("C:\\a.exe", "Chrome"), "C:\\a.exe");
        assert_eq!(launch_target("", "Chrome"), "shell:AppsFolder\\Chrome");
        assert_eq!(launch_target("C:\\Frame.exe", "Pkg_x!App"), "shell:AppsFolder\\Pkg_x!App");
    }

    #[test]
    fn a_failed_launch_says_why_unless_the_user_cancelled_it() {
        let text = launch_failure("C:\\Apps\\gone.exe", ERROR_FILE_NOT_FOUND).unwrap();
        assert!(text.starts_with("\"gone.exe\" was not found"));
        assert!(launch_failure("shell:AppsFolder\\Pkg_x!App", ERROR_PATH_NOT_FOUND).unwrap().contains("Pkg_x!App"));
        assert!(launch_failure("a.xyz", ERROR_NO_ASSOCIATION).unwrap().contains("No app"));
        assert_eq!(launch_failure("C:\\a.exe", ERROR_CANCELLED), None);
    }

    #[test]
    fn wide() {
        assert_eq!(wide_to_string(&[104, 105, 0, 120]), "hi");
    }
}
