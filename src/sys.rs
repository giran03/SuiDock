//! Small Windows helpers shared by the app and widgets.

use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION, SW_SHOWNORMAL};

static CACHED_DARK: AtomicU8 = AtomicU8::new(0);
static CACHED_TRANSPARENCY: AtomicU8 = AtomicU8::new(0);
static CACHED_ANIMATIONS: AtomicU8 = AtomicU8::new(0);
static CACHED_REMOTE: AtomicU8 = AtomicU8::new(0);
static CACHED_ACCENT: AtomicU64 = AtomicU64::new(u64::MAX);

fn cached_bool(slot: &AtomicU8, query: impl FnOnce() -> bool) -> bool {
    match slot.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let v = query();
            slot.store(if v { 2 } else { 1 }, Ordering::Relaxed);
            v
        }
    }
}

/// Invalidates cached Windows theme, transparency, accent, animation, and remote-session
/// flags so the next read re-queries the OS. Call on `WM_SETTINGCHANGE`, display/DPI
/// changes, session changes, and DWM colorization changes.
pub fn refresh_cached_settings() {
    CACHED_DARK.store(0, Ordering::Relaxed);
    CACHED_TRANSPARENCY.store(0, Ordering::Relaxed);
    CACHED_ANIMATIONS.store(0, Ordering::Relaxed);
    CACHED_REMOTE.store(0, Ordering::Relaxed);
    CACHED_ACCENT.store(u64::MAX, Ordering::Relaxed);
}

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
    cached_bool(&CACHED_DARK, || {
        reg_dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("SystemUsesLightTheme"))
            .map(|v| v == 0)
            .unwrap_or(true)
    })
}

/// "Transparency effects" switch in Personalization.
pub fn transparency_enabled() -> bool {
    cached_bool(&CACHED_TRANSPARENCY, || {
        reg_dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("EnableTransparency"))
            .map(|v| v != 0)
            .unwrap_or(true)
    })
}

/// Windows accent color (AccentColor is ABGR).
pub fn system_accent() -> Option<crate::theme::C> {
    let raw = match CACHED_ACCENT.load(Ordering::Relaxed) {
        u64::MAX => {
            let v = reg_dword(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor"));
            let encoded = match v {
                Some(abgr) => {
                    let (r, g, b) = (abgr & 0xff, (abgr >> 8) & 0xff, (abgr >> 16) & 0xff);
                    (1u64 << 32) | u64::from((r << 16) | (g << 8) | b)
                }
                None => 0,
            };
            CACHED_ACCENT.store(encoded, Ordering::Relaxed);
            encoded
        }
        v => v,
    };
    if raw == 0 {
        None
    } else {
        Some(crate::theme::C::rgb((raw & 0xff_ffff) as u32))
    }
}

/// True when running inside a Remote Desktop / Terminal Services session.
pub fn remote_session() -> bool {
    cached_bool(&CACHED_REMOTE, || unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0)
}

pub fn primary_monitor() -> RECT {
    unsafe {
        let m = MonitorFromPoint(Default::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut mi);
        mi.rcMonitor
    }
}

/// Active display monitor with its Windows device name (e.g. `\\.\DISPLAY1`), bounds, and primary flag.
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorDesc {
    pub device: String,
    pub friendly_name: Option<String>,
    pub rect: RECT,
    pub primary: bool,
}

impl MonitorDesc {
    pub fn short_device(&self) -> &str {
        self.device.strip_prefix(r"\\.\").unwrap_or(&self.device)
    }

    pub fn label(&self) -> String {
        let w = self.rect.right - self.rect.left;
        let h = self.rect.bottom - self.rect.top;
        let short = self.short_device();
        let name = if let Some(num) = short.strip_prefix("DISPLAY").filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())) {
            format!("Display {num}")
        } else if short.is_empty() {
            "Display".to_string()
        } else {
            short.to_string()
        };
        let head = match self.friendly_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(friendly) => format!("{name} · {friendly}"),
            None => name,
        };
        if self.primary {
            format!("{head} · {w}×{h} (Primary)")
        } else {
            format!("{head} · {w}×{h}")
        }
    }
}

fn wide_z(slice: &[u16]) -> String {
    let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len]).trim().to_string()
}

fn monitor_friendly_names() -> std::collections::HashMap<String, String> {
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
    };
    let mut map = std::collections::HashMap::new();
    let (mut path_count, mut mode_count) = (0u32, 0u32);
    if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count) }.is_err() || path_count == 0 {
        return map;
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
    if unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut path_count, paths.as_mut_ptr(), &mut mode_count, modes.as_mut_ptr(), None) }.is_err() {
        return map;
    }
    for path in &paths[..path_count as usize] {
        let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut src.header) } != 0 {
            continue;
        }
        let gdi_name = wide_z(&src.viewGdiDeviceName);
        if gdi_name.is_empty() {
            continue;
        }
        let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut tgt.header) } == 0 {
            let friendly = wide_z(&tgt.monitorFriendlyDeviceName);
            if !friendly.is_empty() {
                map.entry(gdi_name).or_insert(friendly);
            }
        }
    }
    map
}

/// Every active monitor with its device name and bounds, primary first.
pub fn monitor_descs() -> Vec<MonitorDesc> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<MonitorDesc>);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
            let len = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
            let device = String::from_utf16_lossy(&mi.szDevice[..len]);
            let primary = (mi.monitorInfo.dwFlags & 1) != 0;
            v.push(MonitorDesc { device, friendly_name: None, rect: mi.monitorInfo.rcMonitor, primary });
        }
        BOOL(1)
    }
    let mut v: Vec<MonitorDesc> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    let names = monitor_friendly_names();
    for m in &mut v {
        m.friendly_name = names.get(&m.device).cloned();
    }
    if let Some(i) = v.iter().position(|m| m.primary) {
        if i != 0 {
            let p = v.remove(i);
            v.insert(0, p);
        }
    }
    v
}

/// Windows device name (e.g. `\\.\DISPLAY2`) for the monitor nearest `rect`.
pub fn monitor_device_at(rect: RECT) -> String {
    unsafe {
        let m = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
            let len = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
            return String::from_utf16_lossy(&mi.szDevice[..len]);
        }
    }
    String::new()
}

/// Every monitor rectangle, primary first.
pub fn monitors() -> Vec<RECT> {
    monitor_descs().into_iter().map(|m| m.rect).collect()
}

/// Animations off in Windows (Settings > Accessibility > Visual effects).
pub fn animations_enabled() -> bool {
    cached_bool(&CACHED_ANIMATIONS, || {
        use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
        let mut on = windows::core::BOOL(1);
        unsafe {
            let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        }
        on.as_bool()
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_settings_read_and_refresh_cleanly() {
        refresh_cached_settings();
        assert_eq!(CACHED_DARK.load(Ordering::Relaxed), 0);
        assert_eq!(CACHED_ACCENT.load(Ordering::Relaxed), u64::MAX);
        let dark = system_dark();
        assert_eq!(system_dark(), dark);
        assert_ne!(CACHED_DARK.load(Ordering::Relaxed), 0);
        let trans = transparency_enabled();
        assert_eq!(transparency_enabled(), trans);
        let anim = animations_enabled();
        assert_eq!(animations_enabled(), anim);
        let rem = remote_session();
        assert_eq!(remote_session(), rem);
        let _ = system_accent();
        assert_ne!(CACHED_ACCENT.load(Ordering::Relaxed), u64::MAX);
        refresh_cached_settings();
        assert_eq!(CACHED_DARK.load(Ordering::Relaxed), 0);
        assert_eq!(CACHED_ACCENT.load(Ordering::Relaxed), u64::MAX);
    }

    #[test]
    fn monitor_label_includes_friendly_name_inline() {
        let rect = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let with_name = MonitorDesc {
            device: r"\\.\DISPLAY2".into(),
            friendly_name: Some("DELL U2723QE".into()),
            rect,
            primary: false,
        };
        assert_eq!(with_name.label(), "Display 2 · DELL U2723QE · 1920×1080");

        let primary_no_name = MonitorDesc {
            device: r"\\.\DISPLAY1".into(),
            friendly_name: None,
            rect,
            primary: true,
        };
        assert_eq!(primary_no_name.label(), "Display 1 · 1920×1080 (Primary)");
    }
}
