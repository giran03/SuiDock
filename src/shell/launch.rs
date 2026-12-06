//! Launching and activating apps. Callers run these through `app::defer`.

use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, TerminateProcess, PROCESS_TERMINATE,
};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::UI::Input::KeyboardAndMouse::{keybd_event, IsWindowEnabled, KEYEVENTF_KEYUP, VK_MENU};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    IShellLinkW, ShellExecuteExW, ShellLink, SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW,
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

/// Runs `file` with `args`; `admin` uses the "runas" verb. Failures (UAC cancel) are ignored.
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
        let _ = ShellExecuteExW(&mut info);
    });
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
pub fn activate(hwnd: isize) {
    let wnd = h(hwnd);
    unsafe {
        if !IsWindow(Some(wnd)).as_bool() {
            return;
        }
        if IsIconic(wnd).as_bool() {
            let _ = ShowWindowAsync(wnd, SW_RESTORE);
        }
        // A window blocked by its own dialog is disabled: the dialog is what takes the keyboard.
        let popup = GetLastActivePopup(wnd);
        let target = if popup != wnd && IsWindowVisible(popup).as_bool() && IsWindowEnabled(popup).as_bool() { popup } else { wnd };
        // Raised first, so the window comes into view even if Windows withholds the focus.
        // Async, so a hung app cannot stall the dock.
        let _ = SetWindowPos(target, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        // SetForegroundWindow can report success and only flash the app, so each step is
        // judged by which window is really in front.
        let _ = SetForegroundWindow(target);
        if is_front(target) {
            return;
        }
        // The ALT key press lets this thread through the foreground lock.
        keybd_event(VK_MENU.0 as u8, 0, Default::default(), 0);
        keybd_event(VK_MENU.0 as u8, 0, KEYEVENTF_KEYUP, 0);
        let _ = SetForegroundWindow(target);
        if is_front(target) {
            return;
        }
        // Sharing input with the foreground thread lifts the refusal.
        let front = GetForegroundWindow();
        if !front.0.is_null() && !IsHungAppWindow(front).as_bool() && !IsHungAppWindow(target).as_bool() {
            let (other, me) = (GetWindowThreadProcessId(front, None), GetCurrentThreadId());
            if other != 0 && other != me && AttachThreadInput(me, other, true).as_bool() {
                let _ = BringWindowToTop(target);
                let _ = SetForegroundWindow(target);
                let _ = AttachThreadInput(me, other, false);
            }
        }
        if !is_front(target) {
            SwitchToThisWindow(target, true);
        }
    }
}

/// True when `wnd` itself is the foreground window.
fn is_front(wnd: HWND) -> bool {
    unsafe { GetForegroundWindow() == wnd }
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
    fn wide() {
        assert_eq!(wide_to_string(&[104, 105, 0, 120]), "hi");
    }
}
