//! CPU, memory, network and disk samplers plus the top-process snapshot.
//!
//! The cheap counters (`system_times`, `memory`, `net_octets`) are fast enough for the UI
//! thread at 1-2 s. Volume reads and the process snapshot can stall (sleeping disks, many
//! processes), so they are meant for a worker thread. Nothing here logs or stores process
//! names beyond the returned values.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

const DRIVE_FIXED: u32 = 3;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_TUNNEL: u32 = 131;
const IF_OPER_STATUS_UP: i32 = 1;

pub fn ft_u64(f: FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

/// Cumulative system times in 100 ns units. `kernel` includes `idle`, as `GetSystemTimes` returns it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SysTimes {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

impl SysTimes {
    /// Busy plus idle time, summed over all processors.
    pub fn total(&self) -> u64 {
        self.kernel + self.user
    }
}

pub fn system_times() -> Option<SysTimes> {
    let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)).ok()? };
    Some(SysTimes { idle: ft_u64(i), kernel: ft_u64(k), user: ft_u64(u) })
}

/// CPU load 0..=100 between two samples.
pub fn cpu_percent(prev: SysTimes, cur: SysTimes) -> f32 {
    let total = cur.total().saturating_sub(prev.total());
    if total == 0 {
        return 0.0;
    }
    let idle = cur.idle.saturating_sub(prev.idle).min(total);
    (total - idle) as f32 * 100.0 / total as f32
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SysProcPerfInfo {
    idle_time: i64,
    kernel_time: i64,
    user_time: i64,
    dpc_time: i64,
    interrupt_time: i64,
    interrupt_count: u32,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(info_class: u32, info: *mut u8, len: u32, ret_len: *mut u32) -> i32;
}

/// Per-logical-processor cumulative times (`SystemProcessorPerformanceInformation = 8`).
pub fn per_core_times() -> Option<Vec<SysTimes>> {
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 256);
    let mut buf = vec![SysProcPerfInfo::default(); n];
    let mut ret_len = 0u32;
    let status = unsafe {
        NtQuerySystemInformation(
            8,
            buf.as_mut_ptr() as *mut u8,
            (buf.len() * std::mem::size_of::<SysProcPerfInfo>()) as u32,
            &mut ret_len,
        )
    };
    if status != 0 || ret_len == 0 {
        return None;
    }
    let count = (ret_len as usize / std::mem::size_of::<SysProcPerfInfo>()).min(buf.len());
    if count == 0 {
        return None;
    }
    Some(
        buf[..count]
            .iter()
            .map(|r| SysTimes {
                idle: r.idle_time.max(0) as u64,
                kernel: r.kernel_time.max(0) as u64,
                user: r.user_time.max(0) as u64,
            })
            .collect(),
    )
}

pub fn per_core_percents(prev: &[SysTimes], cur: &[SysTimes]) -> Vec<f32> {
    prev.iter().zip(cur.iter()).map(|(&p, &c)| cpu_percent(p, c).clamp(0.0, 100.0)).collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub avail: u64,
    /// Windows' own "memory load" percentage.
    pub load: u8,
}

impl Memory {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.avail)
    }
}

pub fn memory() -> Option<Memory> {
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut m).ok()? };
    Some(Memory { total: m.ullTotalPhys, avail: m.ullAvailPhys, load: m.dwMemoryLoad.min(100) as u8 })
}

/// Total received and sent octets over operational, non-loopback, non-tunnel interfaces.
pub fn net_octets() -> Option<(u64, u64)> {
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table).0 != 0 || table.is_null() {
            return None;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let (mut rx, mut tx) = (0u64, 0u64);
        for r in rows {
            if r.Type == IF_TYPE_SOFTWARE_LOOPBACK || r.Type == IF_TYPE_TUNNEL || r.OperStatus.0 != IF_OPER_STATUS_UP {
                continue;
            }
            rx = rx.saturating_add(r.InOctets);
            tx = tx.saturating_add(r.OutOctets);
        }
        FreeMibTable(table as *const _);
        Some((rx, tx))
    }
}

/// Bytes per second from two counter readings; counters that went backwards give 0.
pub fn rate(prev: u64, cur: u64, secs: f32) -> u64 {
    if secs <= 0.0 {
        return 0;
    }
    (cur.saturating_sub(prev) as f64 / secs as f64) as u64
}

#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub letter: char,
    pub total: u64,
    pub free: u64,
}

impl Volume {
    pub fn used_pct(&self) -> u8 {
        if self.total == 0 {
            return 0;
        }
        ((self.total - self.free.min(self.total)) as f64 * 100.0 / self.total as f64).round() as u8
    }
}

/// Fixed volumes with a drive letter. May block on a sleeping disk: call from a worker.
pub fn volumes() -> Vec<Volume> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask >> i & 1 == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            if GetDriveTypeW(PCWSTR(root.as_ptr())) != DRIVE_FIXED {
                continue;
            }
            let (mut free, mut total) = (0u64, 0u64);
            if GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), Some(&mut free), Some(&mut total), None).is_ok() && total > 0 {
                out.push(Volume { letter, total, free });
            }
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcEntry {
    pub name: String,
    pub pid: u32,
    /// Percent of the whole machine (all cores).
    pub cpu: f32,
    pub private: u64,
}

#[derive(Clone, Debug, Default)]
pub struct TopProcs {
    pub by_cpu: Vec<ProcEntry>,
    pub by_mem: Vec<ProcEntry>,
}

struct Raw {
    name: String,
    pid: u32,
    time: u64,
    private: u64,
}

/// One pass over all processes. Processes that cannot be opened are skipped.
fn snapshot() -> Vec<Raw> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            if e.th32ProcessID != 0 {
                if let Some(r) = read_process(&e) {
                    out.push(r);
                }
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

unsafe fn read_process(e: &PROCESSENTRY32W) -> Option<Raw> {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, e.th32ProcessID).ok()?;
    let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    let times = GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u).is_ok();
    let mut mc = PROCESS_MEMORY_COUNTERS_EX { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    let mem = GetProcessMemoryInfo(h, &mut mc as *mut _ as *mut PROCESS_MEMORY_COUNTERS, mc.cb).is_ok();
    let _ = CloseHandle(h);
    if !times && !mem {
        return None;
    }
    let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
    let name = String::from_utf16_lossy(&e.szExeFile[..len]);
    let name = name.strip_suffix(".exe").map(str::to_string).unwrap_or(name);
    Some(Raw { name, pid: e.th32ProcessID, time: ft_u64(k) + ft_u64(u), private: if mem { mc.PrivateUsage as u64 } else { 0 } })
}

/// Keeps the previous snapshot so each call yields CPU deltas per PID. Worker-thread use.
#[derive(Default)]
pub struct ProcSampler {
    prev: HashMap<u32, u64>,
    prev_sys: Option<SysTimes>,
}

impl ProcSampler {
    /// Takes a snapshot; returns None for the very first call (no delta yet).
    pub fn sample(&mut self, top: usize) -> Option<TopProcs> {
        let sys = system_times()?;
        let raw = snapshot();
        let prev_sys = self.prev_sys.replace(sys);
        let prev = std::mem::replace(&mut self.prev, raw.iter().map(|r| (r.pid, r.time)).collect());
        let sys_delta = sys.total().saturating_sub(prev_sys?.total());
        Some(rank(&raw, &prev, sys_delta, top))
    }
}

/// Top `n` by CPU delta and by private bytes. `sys_delta` is the summed system time delta.
fn rank(raw: &[Raw], prev: &HashMap<u32, u64>, sys_delta: u64, n: usize) -> TopProcs {
    let entry = |r: &Raw| {
        let d = prev.get(&r.pid).map(|p| r.time.saturating_sub(*p)).unwrap_or(0);
        let cpu = if sys_delta == 0 { 0.0 } else { (d as f64 * 100.0 / sys_delta as f64) as f32 };
        ProcEntry { name: r.name.clone(), pid: r.pid, cpu, private: r.private }
    };
    let mut all: Vec<ProcEntry> = raw.iter().map(entry).collect();
    all.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    let by_cpu = all.iter().take(n).cloned().collect();
    all.sort_by_key(|b| std::cmp::Reverse(b.private));
    all.truncate(n);
    TopProcs { by_cpu, by_mem: all }
}

/// Sleeps `total` in short slices, returning early when `stop` turns true.
pub fn sleep_unless(stop: &std::sync::atomic::AtomicBool, total: Duration) {
    let end = Instant::now() + total;
    while Instant::now() < end && !stop.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(idle: u64, kernel: u64, user: u64) -> SysTimes {
        SysTimes { idle, kernel, user }
    }

    #[test]
    fn cpu_from_two_samples() {
        // 1000 total ticks, 750 idle -> 25% busy.
        assert_eq!(cpu_percent(t(0, 0, 0), t(750, 800, 200)), 25.0);
        assert_eq!(cpu_percent(t(5, 10, 10), t(5, 10, 10)), 0.0);
        assert_eq!(cpu_percent(t(0, 100, 0), t(100, 200, 0)), 0.0);
        assert_eq!(cpu_percent(t(0, 0, 0), t(0, 50, 50)), 100.0);
    }

    #[test]
    fn filetime_join() {
        assert_eq!(ft_u64(FILETIME { dwLowDateTime: 1, dwHighDateTime: 2 }), (2u64 << 32) | 1);
    }

    #[test]
    fn rates() {
        assert_eq!(rate(1000, 3000, 2.0), 1000);
        assert_eq!(rate(5000, 100, 1.0), 0);
        assert_eq!(rate(0, 10, 0.0), 0);
    }

    #[test]
    fn volume_percent() {
        let v = Volume { letter: 'C', total: 1000, free: 590 };
        assert_eq!(v.used_pct(), 41);
        assert_eq!(Volume { letter: 'D', total: 0, free: 0 }.used_pct(), 0);
    }

    #[test]
    fn ranking() {
        let raw = vec![
            Raw { name: "a".into(), pid: 1, time: 500, private: 10 },
            Raw { name: "b".into(), pid: 2, time: 300, private: 90 },
            Raw { name: "c".into(), pid: 3, time: 100, private: 50 },
        ];
        let prev: HashMap<u32, u64> = [(1, 400), (2, 100)].into_iter().collect();
        let top = rank(&raw, &prev, 1000, 2);
        assert_eq!(top.by_cpu[0].pid, 2);
        assert_eq!(top.by_cpu[0].cpu, 20.0);
        assert_eq!(top.by_mem.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![2, 3]);
    }

    #[test]
    fn live_counters_work() {
        assert!(system_times().is_some());
        assert!(memory().is_some_and(|m| m.total > 0));
        assert!(net_octets().is_some());
        assert!(per_core_times().is_some_and(|c| !c.is_empty()));
    }

    #[test]
    fn per_core_math_and_clamping() {
        let t = |idle, kernel, user| SysTimes { idle, kernel, user };
        let prev = [t(0, 100, 0), t(10, 50, 50)];
        let cur = [t(25, 150, 50), t(10, 50, 50)];
        let pcts = per_core_percents(&prev, &cur);
        assert_eq!(pcts.len(), 2);
        assert!((pcts[0] - 75.0).abs() < 0.01);
        assert_eq!(pcts[1], 0.0);
    }
}
