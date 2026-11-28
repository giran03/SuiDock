//! Performance: "cpu", "memory", "disk" and "network" show the live numbers and open a page
//! that refreshes every second; "processes" lists the busiest programs, which can be ended
//! or shown in Explorer. Cheap counters are read on the UI thread, the process list and
//! the volumes on a worker.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::PWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};

use super::{spawn, Cx, Provider};
use crate::bar::item::{Action, Done, Icon, Item};
use crate::bar::query::Query;
use crate::sensors::perf::{self as sensors, ProcEntry, ProcSampler, SysTimes};
use crate::shell::index::score;

const ID: &str = "perf";
/// Unscoped queries only show items that match this well.
const STRONG: i32 = 6_000;
/// A new reading needs at least this long since the last one to give a stable rate.
const MIN_SAMPLE: Duration = Duration::from_millis(250);
/// Rows on the CPU and memory pages, and on the full process pages.
const TOP: usize = 10;
const TOP_ALL: usize = 30;

/// Words that find each item.
const KINDS: [(&str, &[&str]); 4] = [
    ("cpu", &["cpu", "processor"]),
    ("memory", &["memory", "ram"]),
    ("disk", &["disk", "storage", "drive"]),
    ("network", &["network", "bandwidth"]),
];
const TASKMGR: &[&str] = &["task manager", "taskmgr", "processes"];

static SAMPLER: Mutex<Option<ProcSampler>> = Mutex::new(None);

#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    sys: SysTimes,
    net: Option<(u64, u64)>,
}

/// CPU percent and network (down, up) bytes per second between two samples.
fn advance(prev: &Sample, cur: &Sample) -> (f32, Option<(u64, u64)>) {
    let secs = cur.at.saturating_duration_since(prev.at).as_secs_f32();
    let net = prev.net.zip(cur.net).map(|(p, c)| (sensors::rate(p.0, c.0, secs), sensors::rate(p.1, c.1, secs)));
    (sensors::cpu_percent(prev.sys, cur.sys), net)
}

#[derive(Default)]
pub struct Perf {
    last: Option<Sample>,
    cpu: Option<f32>,
    net: Option<(u64, u64)>,
    /// The last finished worker result per slot, shown while the next one is on its way.
    cache: HashMap<String, Vec<Item>>,
    /// Per slot: the generation of its latest job and when it started.
    jobs: HashMap<String, (u64, Instant)>,
}

impl Perf {
    fn sample(&mut self) {
        let Some(sys) = sensors::system_times() else { return };
        let cur = Sample { at: Instant::now(), sys, net: sensors::net_octets() };
        match self.last {
            None => self.last = Some(cur),
            Some(prev) if cur.at.saturating_duration_since(prev.at) >= MIN_SAMPLE => {
                let (cpu, net) = advance(&prev, &cur);
                (self.cpu, self.net, self.last) = (Some(cpu), net, Some(cur));
            }
            Some(_) => {}
        }
    }

    /// Items of worker job `key`, or the last result of `slot` until it is ready.
    /// The last result of `slot`, starting a new job when the previous one is older than `every`.
    /// Job keys are the slot plus a generation, so a result is never missed because time moved on.
    fn worker(&mut self, cx: &Cx, slot: &str, every: Duration, job: impl FnOnce() -> Vec<Item> + Send + 'static) -> Vec<Item> {
        if let Some((gen, _)) = self.jobs.get(slot) {
            if let Some(items) = cx.ready(ID, &format!("{slot}:{gen}")) {
                self.cache.insert(slot.to_string(), items.to_vec());
            }
        }
        let due = self.jobs.get(slot).is_none_or(|(_, at)| at.elapsed() >= every);
        if due {
            let gen = self.jobs.get(slot).map_or(0, |(g, _)| g + 1);
            self.jobs.insert(slot.to_string(), (gen, Instant::now()));
            spawn(ID, format!("{slot}:{gen}"), 0, job);
        }
        self.cache.get(slot).cloned().unwrap_or_default()
    }

    fn disks(&mut self, cx: &Cx, page: bool) -> Vec<Item> {
        // The list changes slowly: the main list refreshes every 20 s, the page every second.
        let (slot, every) = if page { ("disk-page", Duration::from_secs(1)) } else { ("disk", Duration::from_secs(20)) };
        self.worker(cx, slot, every, move || sensors::volumes().iter().map(|v| volume_item(v, page)).collect())
    }

    fn procs(&mut self, cx: &Cx, by_mem: bool, n: usize) -> Vec<Item> {
        let slot = format!("procs:{by_mem}:{n}");
        self.worker(cx, &slot, Duration::from_secs(1), move || proc_items(by_mem, n))
    }

    fn cpu_title(&self) -> String {
        self.cpu.map_or("CPU".to_string(), |c| format!("CPU {}%", c.round() as u32))
    }

    fn memory_title() -> Option<(String, u8, u64)> {
        let m = sensors::memory()?;
        Some((format!("Memory {}", pair(m.used(), m.total)), m.load, m.avail))
    }

    fn net_title(&self) -> String {
        self.net.map_or("Network".to_string(), |(d, u)| format!("Network ↓ {} ↑ {}", rate_text(d), rate_text(u)))
    }

    fn summary(&mut self, cx: &Cx, kind: &str, s: i32) -> Vec<Item> {
        let page = |path: &str, title: &str| Action::Page { provider: ID.into(), path: path.into(), title: title.into() };
        match kind {
            "cpu" => {
                let sub = if self.cpu.is_some() { "Processor load" } else { "Measuring…" };
                vec![Item::new("perf:cpu", self.cpu_title(), sub, Icon::sym("speed"), page("cpu", "CPU")).score(s)]
            }
            "memory" => {
                let (title, load, _) = Self::memory_title().unwrap_or(("Memory".into(), 0, 0));
                vec![Item::new("perf:memory", title, format!("{load}% in use"), Icon::sym("memory"), page("memory", "Memory")).score(s)]
            }
            "network" => {
                let sub = if self.net.is_some() { "Current speed" } else { "Measuring…" };
                vec![Item::new("perf:network", self.net_title(), sub, Icon::sym("network_check"), page("network", "Network")).score(s)]
            }
            _ => self.disks(cx, false).into_iter().map(|i| i.score(s)).collect(),
        }
    }

    fn page_rows(&mut self, path: &str, cx: &Cx) -> Vec<Item> {
        let row = |id: &str, title: String, sub: &str, icon: &str| {
            let copy = title.clone();
            Item::new(format!("perf:row:{id}"), title, sub, Icon::sym(icon), Action::Copy(copy))
        };
        let all = |path: &str, title: &str| {
            Item::new(
                format!("perf:all:{path}"),
                title,
                "Processes",
                Icon::sym("list"),
                Action::Page { provider: ID.into(), path: path.into(), title: title.into() },
            )
        };
        match path {
            "cpu" => {
                let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
                let mut rows = vec![row("cpu", self.cpu_title(), "Processor load", "speed"), row("cores", format!("{cores} logical processors"), "Processor", "developer_board")];
                rows.extend(self.procs(cx, false, TOP));
                rows.push(all("processes", "Processes by CPU"));
                rows
            }
            "memory" => {
                let mut rows = Vec::new();
                if let Some((title, load, avail)) = Self::memory_title() {
                    rows.push(row("memory", title, &format!("{load}% in use"), "memory"));
                    rows.push(row("avail", format!("Available {}", size_text(avail)), "Memory", "check_circle"));
                }
                rows.extend(self.procs(cx, true, TOP));
                rows.push(all("processes:memory", "Processes by memory"));
                rows
            }
            "disk" => self.disks(cx, true),
            "network" => {
                let (down, up) = self.net.unwrap_or((0, 0));
                let (rx, tx) = sensors::net_octets().unwrap_or((0, 0));
                vec![
                    row("down", format!("Download {}", rate_text(down)), "Current speed", "download"),
                    row("up", format!("Upload {}", rate_text(up)), "Current speed", "upload"),
                    row("rx", format!("Received {}", size_text(rx)), "Total since the adapters came up", "south"),
                    row("tx", format!("Sent {}", size_text(tx)), "Total since the adapters came up", "north"),
                ]
            }
            "processes" => self.procs(cx, false, TOP_ALL),
            "processes:memory" => self.procs(cx, true, TOP_ALL),
            _ => Vec::new(),
        }
    }
}

impl Provider for Perf {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Performance"
    }

    fn icon(&self) -> &'static str {
        "monitor_heart"
    }

    fn query(&mut self, q: &Query, cx: &Cx, _limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope == Some(ID);
        if !scoped && q.text.chars().count() < 2 {
            return;
        }
        let keep = |s: Option<i32>| if scoped { Some(s.unwrap_or(0)) } else { s.filter(|s| *s >= STRONG) };
        self.sample();
        for (kind, words) in KINDS {
            if let Some(s) = keep(keyword_score(&q.text, words)) {
                out.extend(self.summary(cx, kind, s));
            }
        }
        if let Some(s) = keep(keyword_score(&q.text, TASKMGR)) {
            out.push(taskmgr().score(s));
        }
    }

    fn home(&mut self, q: &Query, cx: &Cx, _limit: usize, out: &mut Vec<Item>) {
        if q.scope != Some(ID) {
            return;
        }
        self.sample();
        for (i, (kind, _)) in KINDS.iter().enumerate() {
            out.extend(self.summary(cx, kind, 1_000 - i as i32));
        }
        out.push(taskmgr().score(900));
    }

    fn page(&mut self, path: &str, q: &Query, cx: &Cx, _limit: usize, out: &mut Vec<Item>) {
        self.sample();
        finish(self.page_rows(path, cx), &q.text, out);
    }

    fn page_tick_ms(&self, path: &str) -> Option<u32> {
        matches!(path, "cpu" | "memory" | "disk" | "network" | "processes" | "processes:memory").then_some(1_000)
    }

    fn act(&mut self, op: &str, _cx: &Cx) -> Done {
        if let Some(pid) = op.strip_prefix("kill:").and_then(|p| p.parse::<u32>().ok()) {
            if can_end(pid, std::process::id()) {
                crate::app::defer(move || end_process(pid));
            }
            return Done::Refresh;
        }
        Done::Close
    }

    fn warm(&mut self) {
        // A stale baseline would average the load over the time the bar was closed.
        (self.last, self.cpu, self.net) = (None, None, None);
        // Results of the last visit were dropped with the bar: start every slot afresh.
        self.jobs.clear();
        self.sample();
    }
}

fn taskmgr() -> Item {
    Item::new("perf:taskmgr", "Open Task Manager", "Performance", Icon::sym("monitor_heart"), Action::run("taskmgr.exe", ""))
}

/// Best score of `query` against any of `words` and the general word "performance"; None when
/// nothing matches.
fn keyword_score(query: &str, words: &[&str]) -> Option<i32> {
    words.iter().chain(std::iter::once(&"performance")).filter_map(|w| score(query, w)).max()
}

/// Keeps the rows matching the typed filter, in order, scored so the order survives ranking.
fn finish(rows: Vec<Item>, text: &str, out: &mut Vec<Item>) {
    let keep = |i: &Item| text.is_empty() || score(text, &i.title).is_some() || score(text, &i.subtitle).is_some();
    for (i, it) in rows.into_iter().filter(keep).enumerate() {
        out.push(it.score(10_000 - i as i32));
    }
}

/// 9.1, 32, 120: one decimal below ten, none above, no trailing ".0".
fn number(v: f64) -> String {
    if v >= 10.0 {
        return format!("{v:.0}");
    }
    let s = format!("{v:.1}");
    s.strip_suffix(".0").map_or(s.clone(), str::to_string)
}

fn unit_of(bytes: u64) -> (f64, &'static str) {
    match bytes {
        b if b >= 1 << 40 => ((1u64 << 40) as f64, "TB"),
        b if b >= 1 << 30 => ((1u64 << 30) as f64, "GB"),
        b if b >= 1 << 20 => ((1u64 << 20) as f64, "MB"),
        b if b >= 1 << 10 => ((1u64 << 10) as f64, "KB"),
        _ => (1.0, "B"),
    }
}

/// "9.1 GB".
fn size_text(bytes: u64) -> String {
    let (d, u) = unit_of(bytes);
    format!("{} {u}", number(bytes as f64 / d))
}

/// "1.2 MB/s".
fn rate_text(bytes_per_sec: u64) -> String {
    format!("{}/s", size_text(bytes_per_sec))
}

/// "9.1 / 32 GB": both numbers in the unit of `total`.
fn pair(part: u64, total: u64) -> String {
    let (d, u) = unit_of(total);
    format!("{} / {} {u}", number(part as f64 / d), number(total as f64 / d))
}

fn volume_item(v: &sensors::Volume, page: bool) -> Item {
    let root = format!("{}:\\", v.letter);
    let action = if page { Action::Open(root.clone()) } else { Action::Page { provider: ID.into(), path: "disk".into(), title: "Disk".into() } };
    Item::new(format!("perf:disk:{}", v.letter), format!("Disk {}: {} free", v.letter, pair(v.free, v.total)), format!("{}% used", v.used_pct()), Icon::sym("hard_drive"), action)
        .more("Open in File Explorer", None, Action::Open(root.clone()))
        .more("Copy drive letter", Some("Ctrl+Shift+C"), Action::Copy(format!("{}:", v.letter)))
        .detail("Drive", root)
        .detail("Free", size_text(v.free))
        .detail("Size", size_text(v.total))
}

/// Never end the idle process, the System process or this program.
fn can_end(pid: u32, own: u32) -> bool {
    pid != 0 && pid != 4 && pid != own
}

fn end_process(pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

/// The program file of a process, when it can be read.
fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn proc_item(p: &ProcEntry, path: Option<String>, own: u32) -> Item {
    let sub = format!("CPU {:.1}% · {} · PID {}", p.cpu, size_text(p.private), p.pid);
    let enter = path.clone().map_or(Action::Copy(p.name.clone()), Action::Reveal);
    let mut it = Item::new(format!("perf:proc:{}", p.pid), p.name.clone(), sub, Icon::sym("apps"), enter);
    if let Some(path) = &path {
        it = it.more("Show in File Explorer", Some("Ctrl+Shift+E"), Action::Reveal(path.clone()));
    }
    if can_end(p.pid, own) {
        it = it.more("End process", Some("Ctrl+Delete"), Action::confirm("End this process?", Action::call(ID, &format!("kill:{}", p.pid))));
    }
    it = it.detail("Name", p.name.clone()).detail("Process ID", p.pid.to_string()).detail("Memory", size_text(p.private));
    match path {
        Some(path) => it.detail("Path", path),
        None => it,
    }
}

/// Worker job: the top `n` processes by CPU or memory. CPU needs two snapshots, so the very
/// first call waits a moment for the second.
fn proc_items(by_mem: bool, n: usize) -> Vec<Item> {
    let Ok(mut guard) = SAMPLER.lock() else { return Vec::new() };
    let sampler = guard.get_or_insert_with(ProcSampler::default);
    let top = sampler.sample(n).or_else(|| {
        std::thread::sleep(Duration::from_millis(300));
        sampler.sample(n)
    });
    let Some(top) = top else { return Vec::new() };
    let own = std::process::id();
    let list = if by_mem { top.by_mem } else { top.by_cpu };
    list.iter().map(|p| proc_item(p, process_path(p.pid), own)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(1536), "1.5 KB");
        assert_eq!(size_text(1_288_490_189), "1.2 GB");
        assert_eq!(size_text(120 << 30), "120 GB");
        assert_eq!(size_text(8 << 30), "8 GB");
        assert_eq!(rate_text(1_258_291), "1.2 MB/s");
    }

    #[test]
    fn formats_pairs_in_the_unit_of_the_total() {
        assert_eq!(pair(9_771_050_598, 32 << 30), "9.1 / 32 GB");
        assert_eq!(pair(120 << 30, 500 << 30), "120 / 500 GB");
        assert_eq!(pair(512 << 20, 2 << 30), "0.5 / 2 GB");
    }

    fn sample(at: Instant, idle: u64, kernel: u64, user: u64, net: Option<(u64, u64)>) -> Sample {
        Sample { at, sys: SysTimes { idle, kernel, user }, net }
    }

    #[test]
    fn rates_between_samples() {
        let t0 = Instant::now();
        let a = sample(t0, 0, 0, 0, Some((1_000, 100)));
        let b = sample(t0 + Duration::from_secs(2), 750, 800, 200, Some((3_000, 500)));
        let (cpu, net) = advance(&a, &b);
        assert_eq!(cpu, 25.0);
        assert_eq!(net, Some((1_000, 200)));
        let none = sample(t0 + Duration::from_secs(1), 0, 10, 10, None);
        assert_eq!(advance(&a, &none).1, None);
    }

    #[test]
    fn protected_processes_cannot_be_ended() {
        assert!(!can_end(0, 100));
        assert!(!can_end(4, 100));
        assert!(!can_end(100, 100));
        assert!(can_end(1234, 100));
    }

    #[test]
    fn keywords_find_items() {
        assert!(keyword_score("cpu", KINDS[0].1) >= Some(STRONG));
        assert!(keyword_score("mem", KINDS[1].1) >= Some(STRONG));
        assert!(keyword_score("ram", KINDS[1].1) >= Some(STRONG));
        assert!(keyword_score("cpu", KINDS[1].1).is_none_or(|s| s < STRONG));
        // "performance" finds every item.
        assert!(KINDS.iter().all(|(_, w)| keyword_score("performance", w) >= Some(STRONG)));
        assert!(keyword_score("task manager", TASKMGR) >= Some(STRONG));
        assert!(keyword_score("taskmgr", TASKMGR) >= Some(STRONG));
    }

    #[test]
    fn page_filter_keeps_order() {
        let rows = ["alpha", "beta", "alphabet"].iter().map(|t| Item::new(*t, *t, "", Icon::sym("x"), Action::Copy(String::new()))).collect();
        let mut out = Vec::new();
        finish(rows, "alp", &mut out);
        assert_eq!(out.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["alpha", "alphabet"]);
        assert!(out[0].score > out[1].score);
    }

    #[test]
    fn process_items_guard_destructive_actions() {
        let p = ProcEntry { name: "foo".into(), pid: 1234, cpu: 3.4, private: 400 << 20 };
        let it = proc_item(&p, Some(r"C:\foo.exe".into()), 1);
        assert_eq!(it.subtitle, "CPU 3.4% · 400 MB · PID 1234");
        assert_eq!(it.action, Action::Reveal(r"C:\foo.exe".into()));
        let end = it.more.iter().find(|m| m.label == "End process").map(|m| m.action.clone());
        assert!(matches!(end, Some(Action::Confirm { .. })));
        let sys = proc_item(&ProcEntry { pid: 4, ..p.clone() }, None, 1);
        assert!(sys.more.iter().all(|m| m.label != "End process"));
        assert_eq!(sys.action, Action::Copy("foo".into()));
    }

    #[test]
    fn volume_title_matches_the_spec() {
        let v = sensors::Volume { letter: 'C', total: 500 << 30, free: 120 << 30 };
        let it = volume_item(&v, false);
        assert_eq!(it.title, "Disk C: 120 / 500 GB free");
        assert_eq!(it.subtitle, "76% used");
    }
}
