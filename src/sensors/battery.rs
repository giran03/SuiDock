//! What the battery popup shows beyond the percentage: capacities, rate and cycle count,
//! from each battery driver (SetupAPI and `IOCTL_BATTERY_*`) with
//! `CallNtPowerInformation(SystemBatteryState)` behind them. Driver calls can take a while,
//! so `read` runs on a worker, and only while the popup is open.

use std::ffi::c_void;
use std::mem::size_of;

use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Power::{
    BatteryInformation, CallNtPowerInformation, SystemBatteryState, BATTERY_CAPACITY_RELATIVE, BATTERY_INFORMATION,
    BATTERY_QUERY_INFORMATION, BATTERY_STATUS, BATTERY_UNKNOWN_CAPACITY, BATTERY_UNKNOWN_RATE, BATTERY_UNKNOWN_TIME,
    BATTERY_WAIT_STATUS, GUID_DEVICE_BATTERY, IOCTL_BATTERY_QUERY_INFORMATION, IOCTL_BATTERY_QUERY_STATUS,
    IOCTL_BATTERY_QUERY_TAG, SYSTEM_BATTERY_STATE,
};
use windows::Win32::System::IO::DeviceIoControl;

/// More than any PC has; ends the enumeration whatever a driver answers.
const MAX_BATTERIES: u32 = 8;

/// One battery as its driver reports it. None is "not reported".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    /// Capacities and rate are in no particular unit (not mWh and mW).
    pub relative: bool,
    pub designed: Option<u32>,
    pub full: Option<u32>,
    pub remaining: Option<u32>,
    pub cycles: Option<u32>,
    /// Positive while charging.
    pub rate: Option<i32>,
}

/// Windows' own figures for all batteries together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct System {
    pub charging: bool,
    pub discharging: bool,
    pub full: Option<u32>,
    pub remaining: Option<u32>,
    pub rate: Option<i32>,
    pub secs_left: Option<u32>,
}

/// All batteries as one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Detail {
    /// Full charge against design capacity, percent.
    pub health: Option<u8>,
    /// Milliwatts, positive while charging; never zero.
    pub rate_mw: Option<i32>,
    /// One per battery that counts them.
    pub cycles: Vec<u32>,
    pub secs_left: Option<u32>,
    pub secs_to_full: Option<u32>,
}

fn capacity(v: u32) -> Option<u32> {
    (v != 0 && v != BATTERY_UNKNOWN_CAPACITY).then_some(v)
}

/// The sum, only when every battery reports it.
fn total(cells: &[Cell], get: impl Fn(&Cell) -> Option<u32>) -> Option<u64> {
    if cells.is_empty() {
        return None;
    }
    cells.iter().map(|c| get(c).map(u64::from)).sum()
}

pub fn combine(cells: &[Cell], sys: Option<System>) -> Detail {
    let sys = sys.unwrap_or_default();
    let relative = cells.iter().any(|c| c.relative);
    // Relative units of two batteries do not add up.
    let comparable = !relative || cells.len() == 1;
    let health = match (total(cells, |c| c.full), total(cells, |c| c.designed)) {
        (Some(full), Some(designed)) if comparable && designed > 0 => {
            // Far above 100 is a driver reporting nonsense.
            u8::try_from((full * 100 + designed / 2) / designed).ok().filter(|&h| h <= 150)
        }
        _ => None,
    };
    // Without a battery driver's answer the unit is unknown, so no watts.
    let rate = if cells.is_empty() || relative {
        None
    } else {
        cells.iter().map(|c| c.rate).sum::<Option<i32>>().or(sys.rate).filter(|&r| r != 0)
    };
    let secs_to_full = match (rate, total(cells, |c| c.full).or(sys.full.map(u64::from)), total(cells, |c| c.remaining).or(sys.remaining.map(u64::from))) {
        (Some(r), Some(full), Some(left)) if sys.charging && r > 0 && full > left => u32::try_from((full - left) * 3600 / r as u64).ok(),
        _ => None,
    };
    Detail {
        health,
        rate_mw: rate,
        cycles: cells.iter().filter_map(|c| c.cycles).collect(),
        secs_left: sys.secs_left.filter(|_| sys.discharging),
        secs_to_full,
    }
}

fn system_state() -> Option<System> {
    let mut s = SYSTEM_BATTERY_STATE::default();
    let status = unsafe {
        CallNtPowerInformation(SystemBatteryState, None, 0, Some(&mut s as *mut _ as *mut c_void), size_of::<SYSTEM_BATTERY_STATE>() as u32)
    };
    if status.0 != 0 || !s.BatteryPresent {
        return None;
    }
    Some(System {
        charging: s.Charging,
        discharging: s.Discharging,
        full: capacity(s.MaxCapacity),
        remaining: capacity(s.RemainingCapacity),
        rate: Some(s.Rate).filter(|&r| r != BATTERY_UNKNOWN_RATE && r != 0).map(|r| r as i32),
        secs_left: Some(s.EstimatedTime).filter(|&t| t != BATTERY_UNKNOWN_TIME && t != 0),
    })
}

/// A device handle, closed on drop.
struct Device(HANDLE);

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Device {
    /// One request whose answer must fill `O` exactly.
    fn ask<I, O: Default>(&self, code: u32, input: &I) -> Option<O> {
        let mut out = O::default();
        let mut got = 0u32;
        unsafe {
            DeviceIoControl(
                self.0,
                code,
                Some(input as *const I as *const c_void),
                size_of::<I>() as u32,
                Some(&mut out as *mut O as *mut c_void),
                size_of::<O>() as u32,
                Some(&mut got),
                None,
            )
        }
        .ok()?;
        (got as usize == size_of::<O>()).then_some(out)
    }

    fn cell(&self) -> Option<Cell> {
        // Tag 0 is an empty battery slot.
        let tag: u32 = self.ask(IOCTL_BATTERY_QUERY_TAG, &0u32).filter(|&t| t != 0)?;
        let query = BATTERY_QUERY_INFORMATION { BatteryTag: tag, InformationLevel: BatteryInformation, AtRate: 0 };
        let info: BATTERY_INFORMATION = self.ask(IOCTL_BATTERY_QUERY_INFORMATION, &query)?;
        let wait = BATTERY_WAIT_STATUS { BatteryTag: tag, ..Default::default() };
        let status: Option<BATTERY_STATUS> = self.ask(IOCTL_BATTERY_QUERY_STATUS, &wait);
        Some(Cell {
            relative: info.Capabilities & BATTERY_CAPACITY_RELATIVE != 0,
            designed: capacity(info.DesignedCapacity),
            full: capacity(info.FullChargedCapacity),
            remaining: status.and_then(|s| capacity(s.Capacity)),
            cycles: Some(info.CycleCount).filter(|&n| n != 0 && n != u32::MAX),
            rate: status.map(|s| s.Rate).filter(|&r| r as u32 != BATTERY_UNKNOWN_RATE),
        })
    }
}

/// The device behind one interface of the set, opened.
fn open(set: HDEVINFO, iface: &SP_DEVICE_INTERFACE_DATA) -> Option<Device> {
    let mut size = 0u32;
    // Fails by design: it only says how much room the path needs.
    let _ = unsafe { SetupDiGetDeviceInterfaceDetailW(set, iface, None, 0, Some(&mut size), None) };
    if !(8..=4096).contains(&size) {
        return None;
    }
    // u32s, so the structure is aligned.
    let mut buf = vec![0u32; (size as usize).div_ceil(4)];
    let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
    unsafe {
        (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        SetupDiGetDeviceInterfaceDetailW(set, iface, Some(detail), size, None, None).ok()?;
        let path = PCWSTR(std::ptr::addr_of!((*detail).DevicePath) as *const u16);
        CreateFileW(
            path,
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()
        .map(Device)
    }
}

fn cells() -> Vec<Cell> {
    let mut out = Vec::new();
    let Ok(set) = (unsafe { SetupDiGetClassDevsW(Some(&GUID_DEVICE_BATTERY), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) }) else {
        return out;
    };
    for i in 0..MAX_BATTERIES {
        let mut iface = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
        if unsafe { SetupDiEnumDeviceInterfaces(set, None, &GUID_DEVICE_BATTERY, i, &mut iface) }.is_err() {
            break;
        }
        out.extend(open(set, &iface).and_then(|d| d.cell()));
    }
    unsafe {
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// Reads everything (worker thread).
pub fn read() -> Detail {
    combine(&cells(), system_state())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(designed: u32, full: u32, remaining: u32, rate: i32) -> Cell {
        Cell { relative: false, designed: capacity(designed), full: capacity(full), remaining: capacity(remaining), cycles: None, rate: Some(rate) }
    }

    #[test]
    #[ignore = "reads this PC's batteries"]
    fn reads_this_pc() {
        println!("{:?}\n{:?}\n{:?}", cells(), system_state(), read());
    }

    #[test]
    fn batteries_are_combined() {
        let a = Cell { cycles: Some(120), ..cell(50_000, 45_000, 20_000, 10_000) };
        let b = Cell { cycles: Some(98), ..cell(30_000, 21_000, 6_000, 5_000) };
        let d = combine(&[a, b], Some(System { charging: true, secs_left: Some(99), ..Default::default() }));
        assert_eq!(d.health, Some(83)); // 66 of 80
        assert_eq!(d.rate_mw, Some(15_000));
        assert_eq!(d.cycles, vec![120, 98]);
        assert_eq!(d.secs_to_full, Some((66_000 - 26_000) * 3600 / 15_000));
        // Time left is only for a discharging battery.
        assert_eq!(d.secs_left, None);
    }

    #[test]
    fn discharging_has_time_left_and_no_time_to_full() {
        let sys = System { discharging: true, secs_left: Some(4800), ..Default::default() };
        let d = combine(&[cell(50_000, 45_000, 20_000, -8_000)], Some(sys));
        assert_eq!((d.secs_left, d.secs_to_full, d.rate_mw), (Some(4800), None, Some(-8_000)));
    }

    #[test]
    fn relative_units_show_no_watts() {
        let a = Cell { relative: true, ..cell(100, 90, 50, 3) };
        let sys = System { charging: true, rate: Some(3), ..Default::default() };
        let d = combine(&[a], Some(sys));
        assert_eq!((d.rate_mw, d.secs_to_full, d.health), (None, None, Some(90)));
        // Two relative batteries cannot be added.
        assert_eq!(combine(&[a, a], None).health, None);
    }

    #[test]
    fn what_is_not_reported_is_left_out_not_zero() {
        // One battery with no design capacity makes the combined health unknown.
        let d = combine(&[cell(50_000, 45_000, 1, 0), cell(0, 20_000, 1, 0)], None);
        assert_eq!((d.health, d.rate_mw), (None, None));
        assert!(d.cycles.is_empty());
        // No driver answered: the unit is unknown, so no watts even if Windows has a rate.
        let sys = System { discharging: true, rate: Some(-5_000), secs_left: Some(60), ..Default::default() };
        assert_eq!(combine(&[], Some(sys)), Detail { secs_left: Some(60), ..Default::default() });
        assert_eq!(capacity(BATTERY_UNKNOWN_CAPACITY), None);
        assert_eq!(capacity(0), None);
    }

    #[test]
    fn an_unknown_rate_falls_back_to_windows() {
        let a = Cell { rate: None, ..cell(50_000, 45_000, 20_000, 0) };
        let d = combine(&[a], Some(System { rate: Some(-7_000), ..Default::default() }));
        assert_eq!(d.rate_mw, Some(-7_000));
    }
}
