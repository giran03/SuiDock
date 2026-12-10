//! Display brightness: internal panel through WMI (root\WMI), external monitors through
//! DDC/CI (dxva2). Everything runs on one worker thread; writes are debounced so a wheel
//! burst or a slider drag applies only the latest value per monitor.
//!
//! The worker posts a `DisplaySnap` (tagged `Kind::Brightness`) after every scan. Monitor
//! indexes are stable between scans: the internal panel first, then DDC monitors.

use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::OnceLock;
use std::time::Duration;

use windows::core::{w, BSTR, PCWSTR};
use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR, GetPhysicalMonitorsFromHMONITOR,
    SetMonitorBrightness, PHYSICAL_MONITOR,
};
use windows::core::BOOL;
use windows::Win32::Foundation::{HANDLE, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, EOAC_NONE};
use windows::Win32::System::Variant::{VariantClear, VARIANT};
use windows::Win32::System::Wmi::{IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_INFINITE};

use crate::events;
use crate::widgets::Kind;

/// Quiet period after the last write request before a value is applied.
pub const DEBOUNCE: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq)]
pub struct MonInfo {
    pub name: String,
    pub pct: u8,
}

/// Brightness-capable monitors, in the order `set` addresses them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplaySnap(pub Vec<MonInfo>);

#[derive(Debug, PartialEq)]
enum Cmd {
    Query,
    Set { idx: usize, pct: u8 },
}

static TX: OnceLock<Sender<Cmd>> = OnceLock::new();
static LAST: std::sync::Mutex<Vec<MonInfo>> = std::sync::Mutex::new(Vec::new());

/// Most recent brightness-capable monitors discovered by the display worker.
pub fn cached() -> Vec<MonInfo> {
    LAST.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn sender() -> &'static Sender<Cmd> {
    TX.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || run(rx));
        tx
    })
}

/// Scans monitors (starts the worker on first use); the result arrives as a `DisplaySnap`.
pub fn query() {
    let _ = sender().send(Cmd::Query);
}

/// Requests brightness `pct` (0..=100) for monitor `idx`; coalesced and applied off-thread.
pub fn set(idx: usize, pct: u8) {
    let _ = sender().send(Cmd::Set { idx, pct: pct.min(100) });
}

/// Latest write per monitor collected during one debounce window.
#[derive(Debug, Default, PartialEq)]
struct Pending {
    sets: BTreeMap<usize, u8>,
    query: bool,
}

impl Pending {
    fn push(&mut self, c: Cmd) {
        match c {
            Cmd::Query => self.query = true,
            Cmd::Set { idx, pct } => {
                self.sets.insert(idx, pct);
            }
        }
    }
}

/// Starts from `first` and keeps absorbing commands until `window` passes without a new one.
fn gather(first: Cmd, rx: &Receiver<Cmd>, window: Duration) -> Pending {
    let mut p = Pending::default();
    p.push(first);
    loop {
        match rx.recv_timeout(window) {
            Ok(c) => p.push(c),
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => return p,
        }
    }
}

/// Raw device value to percent.
pub fn raw_to_pct(raw: u32, min: u32, max: u32) -> u8 {
    if max <= min {
        return 0;
    }
    (((raw.clamp(min, max) - min) as u64 * 100 + (max - min) as u64 / 2) / (max - min) as u64) as u8
}

/// Percent to raw device value.
pub fn pct_to_raw(pct: u8, min: u32, max: u32) -> u32 {
    min + ((pct.min(100) as u64 * (max.saturating_sub(min)) as u64 + 50) / 100) as u32
}

enum Backend {
    Wmi,
    Ddc { handle: HANDLE, min: u32, max: u32 },
}

struct Mon {
    name: String,
    pct: u8,
    backend: Backend,
}

fn run(rx: Receiver<Cmd>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut mons = scan();
    publish(&mons);
    while let Ok(first) = rx.recv() {
        let p = gather(first, &rx, DEBOUNCE);
        for (idx, pct) in p.sets {
            if let Some(m) = mons.get_mut(idx) {
                if write(m, pct) {
                    m.pct = pct;
                }
            }
        }
        if p.query {
            release(&mut mons);
            mons = scan();
            publish(&mons);
        }
    }
}

fn publish(mons: &[Mon]) {
    let list: Vec<MonInfo> = mons.iter().map(|m| MonInfo { name: m.name.clone(), pct: m.pct }).collect();
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = list.clone();
    events::post_data(Kind::Brightness, DisplaySnap(list));
}

fn release(mons: &mut Vec<Mon>) {
    for m in mons.drain(..) {
        if let Backend::Ddc { handle, .. } = m.backend {
            let pm = [PHYSICAL_MONITOR { hPhysicalMonitor: handle, ..Default::default() }];
            unsafe {
                let _ = DestroyPhysicalMonitors(&pm);
            }
        }
    }
}

fn scan() -> Vec<Mon> {
    let mut v = Vec::new();
    if let Some(pct) = wmi_read() {
        v.push(Mon { name: "Built-in display".into(), pct, backend: Backend::Wmi });
    }
    v.extend(ddc_scan());
    v
}

fn write(m: &Mon, pct: u8) -> bool {
    match m.backend {
        Backend::Wmi => wmi_write(pct).is_ok(),
        Backend::Ddc { handle, min, max } => unsafe { SetMonitorBrightness(handle, pct_to_raw(pct, min, max)) != 0 },
    }
}

// --- WMI (internal panel) -------------------------------------------------------------

unsafe fn wmi_services() -> windows::core::Result<IWbemServices> {
    let loc: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
    let svc = loc.ConnectServer(&BSTR::from("ROOT\\WMI"), &BSTR::new(), &BSTR::new(), &BSTR::new(), 0, &BSTR::new(), None)?;
    // RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE.
    CoSetProxyBlanket(&svc, 10, 0, PCWSTR::null(), RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE)?;
    Ok(svc)
}

fn wmi_read() -> Option<u8> {
    unsafe {
        let svc = wmi_services().ok()?;
        let en = svc
            .ExecQuery(&BSTR::from("WQL"), &BSTR::from("SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active=TRUE"), WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None)
            .ok()?;
        let mut rows = [None];
        let mut got = 0u32;
        let _ = en.Next(WBEM_INFINITE, &mut rows, &mut got);
        let obj = rows[0].take()?;
        let mut v = VARIANT::default();
        obj.Get(w!("CurrentBrightness"), 0, &mut v, None, None).ok()?;
        let d = u32::try_from(&v).ok();
        let _ = VariantClear(&mut v);
        d.map(|d| d.min(100) as u8)
    }
}

fn wmi_write(pct: u8) -> windows::core::Result<()> {
    unsafe {
        let svc = wmi_services()?;
        let en = svc.ExecQuery(&BSTR::from("WQL"), &BSTR::from("SELECT * FROM WmiMonitorBrightnessMethods WHERE Active=TRUE"), WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None)?;
        let mut rows = [None];
        let mut got = 0u32;
        let _ = en.Next(WBEM_INFINITE, &mut rows, &mut got);
        let obj = rows[0].take().ok_or_else(windows::core::Error::empty)?;
        let mut path = VARIANT::default();
        obj.Get(w!("__PATH"), 0, &mut path, None, None)?;
        let path_str = BSTR::try_from(&path).map_err(|_| windows::core::Error::empty());
        let _ = VariantClear(&mut path);
        let path_str = path_str?;

        let mut class = None;
        svc.GetObject(&BSTR::from("WmiMonitorBrightnessMethods"), Default::default(), None, Some(&mut class), None)?;
        let class = class.ok_or_else(windows::core::Error::empty)?;
        let mut in_sig = None;
        class.GetMethod(w!("WmiSetBrightness"), 0, &mut in_sig, std::ptr::null_mut())?;
        let inst = in_sig.ok_or_else(windows::core::Error::empty)?.SpawnInstance(0)?;
        inst.Put(w!("Timeout"), 0, &VARIANT::from(1i32), 0)?;
        inst.Put(w!("Brightness"), 0, &VARIANT::from(pct as i32), 0)?;
        svc.ExecMethod(&path_str, &BSTR::from("WmiSetBrightness"), Default::default(), None, &inst, None, None)?;
        Ok(())
    }
}

// --- DDC/CI (external monitors) -------------------------------------------------------

unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
    (*(lp.0 as *mut Vec<HMONITOR>)).push(h);
    BOOL(1)
}

fn ddc_scan() -> Vec<Mon> {
    let mut out = Vec::new();
    unsafe {
        let mut hs: Vec<HMONITOR> = Vec::new();
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut hs as *mut _ as isize));
        for h in hs {
            let mut n = 0u32;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(h, &mut n).is_err() || n == 0 {
                continue;
            }
            let mut arr = vec![PHYSICAL_MONITOR::default(); n as usize];
            if GetPhysicalMonitorsFromHMONITOR(h, &mut arr).is_err() {
                continue;
            }
            for pm in arr {
                let handle = pm.hPhysicalMonitor;
                let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
                if GetMonitorBrightness(handle, &mut min, &mut cur, &mut max) == 0 || max <= min {
                    let _ = DestroyPhysicalMonitors(&[pm]);
                    continue;
                }
                let desc = pm.szPhysicalMonitorDescription;
                let len = desc.iter().position(|c| *c == 0).unwrap_or(desc.len());
                let name = String::from_utf16_lossy(&desc[..len]);
                let name = if name.is_empty() { "External display".to_string() } else { name };
                out.push(Mon { name, pct: raw_to_pct(cur, min, max), backend: Backend::Ddc { handle, min, max } });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gather_keeps_only_latest_per_monitor() {
        let (tx, rx) = channel();
        for pct in [10, 20, 30, 40, 50] {
            tx.send(Cmd::Set { idx: 0, pct }).unwrap();
        }
        tx.send(Cmd::Set { idx: 1, pct: 70 }).unwrap();
        tx.send(Cmd::Set { idx: 0, pct: 60 }).unwrap();
        let p = gather(Cmd::Set { idx: 0, pct: 5 }, &rx, Duration::from_millis(5));
        assert_eq!(p.sets.len(), 2);
        assert_eq!(p.sets[&0], 60);
        assert_eq!(p.sets[&1], 70);
        assert!(!p.query);
    }

    #[test]
    fn gather_remembers_query() {
        let (tx, rx) = channel();
        tx.send(Cmd::Query).unwrap();
        let p = gather(Cmd::Set { idx: 2, pct: 9 }, &rx, Duration::from_millis(5));
        assert!(p.query);
        assert_eq!(p.sets[&2], 9);
    }

    #[test]
    fn raw_percent_round_trip() {
        assert_eq!(raw_to_pct(0, 0, 100), 0);
        assert_eq!(raw_to_pct(100, 0, 100), 100);
        assert_eq!(raw_to_pct(50, 10, 90), 50);
        assert_eq!(raw_to_pct(5, 10, 90), 0);
        assert_eq!(raw_to_pct(1, 5, 5), 0);
        assert_eq!(pct_to_raw(50, 10, 90), 50);
        assert_eq!(pct_to_raw(100, 0, 255), 255);
        assert_eq!(pct_to_raw(0, 20, 80), 20);
    }
}
