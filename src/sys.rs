//! Small Windows helpers shared by the app and widgets.

use std::path::Path;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn single_instance() -> bool {
    unsafe {
        let _ = windows::Win32::System::Threading::CreateMutexW(None, true, w!(r"Local\SuiDock.SingleInstance"));
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Starts a second copy that waits for this one to end and then takes over. The caller
/// quits when it returns true.
pub fn start_successor() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    match std::process::Command::new(exe).arg("--after").arg(std::process::id().to_string()).spawn() {
        Ok(_) => true,
        Err(e) => {
            crate::log(&format!("restart: {e}"));
            false
        }
    }
}

/// Waits (at most 15 s) for process `pid` to end.
pub fn wait_for_exit(pid: u32) {
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return };
        WaitForSingleObject(h, 15_000);
        let _ = windows::Win32::Foundation::CloseHandle(h);
    }
}

/// Seconds since the last mouse or keyboard input.
pub fn idle_seconds() -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if GetLastInputInfo(&mut info).as_bool() {
            return windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(info.dwTime) / 1000;
        }
    }
    0
}

/// Opens a file, folder, URI (ms-settings:...) or program. Call through `app::defer`.
pub fn open(target: &str) {
    open_args(target, "");
}

pub fn open_args(target: &str, args: &str) {
    let t = HSTRING::from(target);
    let a = HSTRING::from(args);
    unsafe {
        ShellExecuteW(None, w!("open"), &t, if args.is_empty() { PCWSTR::null() } else { PCWSTR(a.as_ptr()) }, PCWSTR::null(), SW_SHOWNORMAL);
    }
}

#[allow(dead_code)]
pub fn open_path(p: &Path) {
    open(&p.to_string_lossy());
}

fn reg_dword(key: PCWSTR, value: PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = 4u32;
    let ok = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, value, RRF_RT_REG_DWORD, None, Some(&mut data as *mut u32 as *mut _), Some(&mut size)) };
    ok.is_ok().then_some(data)
}

/// "Taskbar alignment" in Settings: centred unless set to left.
pub fn taskbar_centered() -> bool {
    reg_dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"), w!("TaskbarAl")).map(|v| v != 0).unwrap_or(true)
}

/// Windows "Choose your mode" for apps (dark when AppsUseLightTheme is 0).
pub fn system_dark() -> bool {
    reg_dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("SystemUsesLightTheme")).map(|v| v == 0).unwrap_or(true)
}

/// "Transparency effects" switch in Personalization.
pub fn transparency_enabled() -> bool {
    reg_dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("EnableTransparency")).map(|v| v != 0).unwrap_or(true)
}

/// Windows accent color (AccentColor is ABGR).
pub fn system_accent() -> Option<crate::theme::C> {
    let v = reg_dword(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor"))?;
    let (r, g, b) = (v & 0xff, (v >> 8) & 0xff, (v >> 16) & 0xff);
    Some(crate::theme::C::rgb((r << 16) | (g << 8) | b))
}

pub fn primary_monitor() -> RECT {
    unsafe {
        let m = MonitorFromPoint(Default::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut mi);
        mi.rcMonitor
    }
}

/// Every monitor rectangle, primary first.
pub fn monitors() -> Vec<RECT> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<RECT>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() {
            v.push(mi.rcMonitor);
        }
        BOOL(1)
    }
    let mut v: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    let p = primary_monitor();
    v.retain(|r| *r != p);
    v.insert(0, p);
    v
}

/// Animations off in Windows (Settings > Accessibility > Visual effects).
pub fn animations_enabled() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let mut on = windows::core::BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    on.as_bool()
}

/// Private working set and CPU time of this process, for the diagnostics readout.
pub fn self_usage() -> (u64, f64) {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc as *mut _ as *mut _, pmc.cb);
        let (mut c, mut e, mut k, mut u) = Default::default();
        let _ = GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
        let t = |f: windows::Win32::Foundation::FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
        (pmc.PrivateUsage as u64, t(k) + t(u))
    }
}
