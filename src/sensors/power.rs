//! Battery state: read on demand with GetSystemPowerStatus, pushed by Windows through
//! RegisterPowerSettingNotification (delivered to the dock window as WM_POWERBROADCAST).

use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::Power::{
    GetSystemPowerStatus, RegisterPowerSettingNotification, UnregisterPowerSettingNotification, HPOWERNOTIFY,
    SYSTEM_POWER_STATUS,
};
use windows::Win32::System::SystemServices::{GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING};
use windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_WINDOW_HANDLE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Power {
    pub has_battery: bool,
    pub percent: u8,
    /// Windows gave a level; `percent` reads 100 when it did not.
    pub percent_known: bool,
    pub ac: bool,
    pub charging: bool,
    /// Seconds of charge left while on battery, when Windows can tell.
    pub secs_left: Option<u32>,
}

impl Default for Power {
    fn default() -> Self {
        Power { has_battery: false, percent: 100, percent_known: false, ac: true, charging: false, secs_left: None }
    }
}

/// Maps the raw SYSTEM_POWER_STATUS fields.
pub fn interpret(ac_line: u8, flag: u8, percent: u8, life_secs: u32) -> Power {
    let has_battery = flag != 128 && flag != 255;
    Power {
        has_battery,
        percent: percent.min(100),
        percent_known: percent <= 100,
        ac: ac_line == 1,
        charging: has_battery && flag & 8 != 0,
        secs_left: (life_secs != u32::MAX && ac_line != 1).then_some(life_secs),
    }
}

pub fn read() -> Power {
    let mut s = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut s) }.is_err() {
        return Power::default();
    }
    interpret(s.ACLineStatus, s.BatteryFlag, s.BatteryLifePercent, s.BatteryLifeTime)
}

/// True when Windows Energy/Battery Saver is active.
pub fn battery_saver() -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.is_ok() && s.SystemStatusFlag == 1
}

/// "1 h 20 min", "45 min".
pub fn time_text(secs: u32) -> String {
    let mins = (secs + 30) / 60;
    match (mins / 60, mins % 60) {
        (0, m) => format!("{} min", m.max(1)),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Normal,
    Warn,
    Danger,
    Ok,
}

/// Colour class: ok while charging, danger at 10% or less, warn at 20% or less.
pub fn level(percent: u8, charging: bool) -> Level {
    if charging {
        Level::Ok
    } else if percent <= 10 {
        Level::Danger
    } else if percent <= 20 {
        Level::Warn
    } else {
        Level::Normal
    }
}

/// "82% · charging · 1 h 20 min left".
pub fn describe(p: &Power) -> String {
    if !p.has_battery {
        return "No battery".into();
    }
    let mut s = format!("{}%", p.percent);
    if p.charging {
        s.push_str(" · charging");
    } else if p.ac {
        s.push_str(" · plugged in");
    } else {
        s.push_str(" · on battery");
    }
    if let Some(t) = p.secs_left {
        s.push_str(&format!(" · {} left", time_text(t)));
    }
    s
}

/// Registrations for battery percentage and power source changes; undone on drop.
pub struct Notifications(Vec<HPOWERNOTIFY>);

impl Notifications {
    pub fn register(hwnd: HWND) -> Notifications {
        let mut v = Vec::new();
        for g in [&GUID_BATTERY_PERCENTAGE_REMAINING, &GUID_ACDC_POWER_SOURCE] {
            if let Ok(h) = unsafe { RegisterPowerSettingNotification(HANDLE(hwnd.0), g, DEVICE_NOTIFY_WINDOW_HANDLE) } {
                v.push(h);
            }
        }
        Notifications(v)
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        for h in self.0.drain(..) {
            unsafe {
                let _ = UnregisterPowerSettingNotification(h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(level(50, true), Level::Ok);
        assert_eq!(level(50, false), Level::Normal);
        assert_eq!(level(20, false), Level::Warn);
        assert_eq!(level(21, false), Level::Normal);
        assert_eq!(level(10, false), Level::Danger);
        assert_eq!(level(5, true), Level::Ok);
    }

    #[test]
    fn time() {
        assert_eq!(time_text(4800), "1 h 20 min");
        assert_eq!(time_text(7200), "2 h");
        assert_eq!(time_text(10), "1 min");
        assert_eq!(time_text(2700), "45 min");
    }

    #[test]
    fn interpret_flags() {
        assert!(!interpret(1, 128, 255, u32::MAX).has_battery);
        let p = interpret(1, 8, 82, u32::MAX);
        assert!(p.has_battery && p.charging && p.ac && p.secs_left.is_none());
        let p = interpret(0, 1, 40, 4800);
        assert_eq!(describe(&p), "40% · on battery · 1 h 20 min left");
        assert_eq!(describe(&interpret(1, 8, 82, u32::MAX)), "82% · charging");
        assert_eq!(describe(&interpret(1, 1, 100, u32::MAX)), "100% · plugged in");
        assert!(interpret(1, 1, 100, u32::MAX).percent_known);
        assert!(!interpret(1, 1, 255, u32::MAX).percent_known);
    }
}
