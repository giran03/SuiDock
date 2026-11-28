//! System monitors: CPU, Memory, Network, Storage, Temperature.
//!
//! Each widget is an icon plus a short value (or a tiny sparkline, or the icon alone). Cheap
//! counters are read on the UI thread at 1-2 s; volumes, the top-process list and WMI
//! temperature come from worker threads (`sensors::perf`, `sensors::wmi`) through
//! `events::post_data`. History lives in fixed-size ring buffers shared with the panel.
//! A widget only redraws when its displayed string changes (or, in sparkline style, per sample).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{icon_cell, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::dock::panel::{self, Panel, Reply};
use crate::events::{self, Event};
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::perf::{self, Memory, SysTimes, TopProcs, Volume};
use crate::sensors::wmi;
use crate::theme::{Tokens, C};
use crate::{app, sys};

const N: usize = 60;
const PAD: f32 = 8.0;
const SPARK_W: f32 = 34.0;
const SPARK_POINTS: usize = 24;
const TEXT_SIZE: f32 = 12.5;
const PANEL_W: f32 = 320.0;

pub fn create(kind: Kind) -> Box<dyn Widget> {
    Box::new(Monitor::new(kind))
}

// ---- pure helpers ----------------------------------------------------------------------

/// Fixed-size history of the last `N` samples; pushing never allocates.
#[derive(Clone)]
struct Ring {
    buf: [f32; N],
    head: usize,
    len: usize,
}

impl Default for Ring {
    fn default() -> Self {
        Ring { buf: [0.0; N], head: 0, len: 0 }
    }
}

impl Ring {
    fn push(&mut self, v: f32) {
        self.buf[self.head] = v;
        self.head = (self.head + 1) % N;
        self.len = (self.len + 1).min(N);
    }

    fn last(&self) -> Option<f32> {
        (self.len > 0).then(|| self.buf[(self.head + N - 1) % N])
    }

    fn max(&self) -> f32 {
        self.buf[..self.len.min(N)].iter().copied().fold(0.0, f32::max)
    }

    /// Samples oldest first, copied into `out` (no heap use).
    fn ordered<'a>(&self, out: &'a mut [f32; N]) -> &'a [f32] {
        let start = if self.len < N { 0 } else { self.head };
        for (i, dst) in out.iter_mut().enumerate().take(self.len) {
            *dst = self.buf[(start + i) % N];
        }
        &out[..self.len]
    }
}

/// "512 B", "15 K", "1.2 M", "3.4 G" (1024 based, no per-second suffix).
pub fn fmt_rate(b: u64) -> String {
    const UNITS: [&str; 4] = ["B", "K", "M", "G"];
    let (mut v, mut u) = (b as f64, 0);
    while v >= 1024.0 && u < 3 {
        v /= 1024.0;
        u += 1;
    }
    let tenths = (v * 10.0).round() / 10.0;
    if u == 0 {
        format!("{b} B")
    } else if tenths < 10.0 {
        format!("{tenths:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

/// Formats bytes/sec as Mbps (or Kbps below 1 Mbps).
pub fn fmt_mbps(bps: u64) -> String {
    if bps == 0 {
        return "0 Mbps".into();
    }
    let bits = bps as f64 * 8.0;
    if bits < 1_000_000.0 {
        format!("{:.0} Kbps", bits / 1_000.0)
    } else if bits < 10_000_000.0 {
        format!("{:.1} Mbps", bits / 1_000_000.0)
    } else {
        format!("{:.0} Mbps", bits / 1_000_000.0)
    }
}

/// "340 MB", "9.8 GB" for sizes.
pub fn fmt_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut u) = (b as f64, 0);
    while v >= 1024.0 && u < 4 {
        v /= 1024.0;
        u += 1;
    }
    if u < 3 || v >= 100.0 { format!("{v:.0} {}", UNITS[u]) } else { format!("{v:.1} {}", UNITS[u]) }
}

/// WMI reports tenths of Kelvin.
pub fn kelvin_tenths_to_c(t: u32) -> f32 {
    t as f32 / 10.0 - 273.15
}

pub fn c_to_f(c: f32) -> f32 {
    c * 9.0 / 5.0 + 32.0
}

fn plausible_temp(c: f32) -> bool {
    c > 0.0 && c < 125.0
}

/// Stores `next` and returns true only when the displayed string actually changed.
fn update_text(slot: &mut String, next: String) -> bool {
    if *slot == next {
        return false;
    }
    *slot = next;
    true
}

fn load_color(t: &Tokens, kind: Kind, v: f32) -> C {
    let (warn, danger) = match kind {
        Kind::Temperature => (70.0, 85.0),
        Kind::Storage => (85.0, 95.0),
        _ => (75.0, 90.0),
    };
    if v >= danger {
        t.danger
    } else if v >= warn {
        t.warn
    } else {
        t.text
    }
}

/// Bars use the accent at normal load; warning and danger colours pass through.
fn bar_color(t: &Tokens, kind: Kind, v: f32) -> C {
    let c = load_color(t, kind, v);
    if c == t.text { t.accent } else { c }
}

fn threshold_color(t: &Tokens, kind: Kind, v: f32, warn_threshold: f32) -> C {
    if warn_threshold <= 0.0 || kind == Kind::Network {
        return t.text;
    }
    let danger = warn_threshold + 10.0;
    if v >= danger {
        t.danger
    } else if v >= warn_threshold {
        t.warn
    } else {
        t.text
    }
}

fn threshold_bar_color(t: &Tokens, kind: Kind, v: f32, warn_threshold: f32) -> C {
    let c = threshold_color(t, kind, v, warn_threshold);
    if c == t.text { t.accent } else { c }
}

fn icon_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Cpu => "memory",
        Kind::Ram => "developer_board",
        Kind::Network => "swap_vert",
        Kind::Storage => "hard_drive",
        _ => "thermostat",
    }
}

fn interval_ms(kind: Kind, poll_secs: u32) -> u32 {
    match kind {
        Kind::Storage => 60_000,
        _ => poll_secs.clamp(1, 10) * 1000,
    }
}

// ---- settings --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    #[default]
    Value,
    Spark,
    Icon,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorView {
    #[default]
    Value,
    Sparkline,
    Bar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    #[default]
    Down,
    Up,
    Both,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub style: Style,
    pub view: MonitorView,
    pub poll_secs: u32,
    pub warn_threshold: f32,
    pub fahrenheit: bool,
    pub net_mbps: bool,
    /// Storage: drive letter to show (empty = the system drive).
    pub drive: String,
    /// Network: which direction the bar shows.
    pub dir: Dir,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            style: Style::Value,
            view: MonitorView::Value,
            poll_secs: 2,
            warn_threshold: 85.0,
            fahrenheit: false,
            net_mbps: false,
            drive: String::new(),
            dir: Dir::Down,
        }
    }
}

// ---- shared state ----------------------------------------------------------------------

#[derive(Default)]
struct Shared {
    cpu: Ring,
    ram: Ring,
    down: Ring,
    up: Ring,
    temp: Ring,
    mem: Memory,
    down_bps: u64,
    up_bps: u64,
    volumes: Vec<Volume>,
    temp_c: Option<f32>,
    procs: Option<TopProcs>,
    panel_open: bool,
    stop: Option<Arc<AtomicBool>>,
}

type Sh = Rc<RefCell<Shared>>;

/// Worker results (every widget sees every `Data` event: they match on `kind` first).
struct VolumesRead(Vec<Volume>);
struct TempReading(Option<f32>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum TempState {
    Probing,
    Ok,
    Unsupported,
}

struct Monitor {
    kind: Kind,
    opts: Opts,
    sh: Sh,
    text: String,
    last_tick: Option<Instant>,
    cpu_prev: Option<SysTimes>,
    net_prev: Option<((u64, u64), Instant)>,
    vol_inflight: bool,
    temp_state: TempState,
    temp_inflight: bool,
    temp_fails: u8,
    wmi: Option<wmi::Session>,
}

impl Monitor {
    fn new(kind: Kind) -> Self {
        Monitor {
            kind,
            opts: Opts::default(),
            sh: Rc::new(RefCell::new(Shared::default())),
            text: String::new(),
            last_tick: None,
            cpu_prev: None,
            net_prev: None,
            vol_inflight: false,
            temp_state: TempState::Probing,
            temp_inflight: false,
            temp_fails: 0,
            wmi: None,
        }
    }

    /// True when the interval for this widget has elapsed (ticks are shared by all widgets).
    fn due(&mut self) -> bool {
        let iv = Duration::from_millis(interval_ms(self.kind, self.opts.poll_secs) as u64 * 85 / 100);
        if self.last_tick.is_some_and(|t| t.elapsed() < iv) {
            return false;
        }
        self.last_tick = Some(Instant::now());
        true
    }

    fn effective_view(&self) -> MonitorView {
        if self.opts.style == Style::Spark || self.opts.view == MonitorView::Sparkline {
            MonitorView::Sparkline
        } else if self.opts.view == MonitorView::Bar {
            MonitorView::Bar
        } else {
            MonitorView::Value
        }
    }

    fn shown_volume<'a>(&self, vols: &'a [Volume]) -> Option<&'a Volume> {
        let want = self.opts.drive.chars().next().map(|c| c.to_ascii_uppercase());
        if let Some(v) = want.and_then(|l| vols.iter().find(|v| v.letter == l)) {
            return Some(v);
        }
        let sysd = std::env::var("SystemDrive").ok().and_then(|s| s.chars().next()).map(|c| c.to_ascii_uppercase());
        sysd.and_then(|l| vols.iter().find(|v| v.letter == l)).or_else(|| vols.first())
    }

    /// The string drawn next to the icon; also what change detection compares.
    fn display(&self) -> String {
        if self.opts.style == Style::Icon {
            return String::new();
        }
        let s = self.sh.borrow();
        match self.kind {
            Kind::Cpu => format!("{:.0}%", s.cpu.last().unwrap_or(0.0)),
            Kind::Ram => format!("{}%", s.mem.load),
            Kind::Network => self.net_text(&s),
            Kind::Storage => self.shown_volume(&s.volumes).map(|v| format!("{} {}%", v.letter, v.used_pct())).unwrap_or_else(|| "--".into()),
            _ => s
                .temp_c
                .map(|c| if self.opts.fahrenheit { format!("{:.0}°F", c_to_f(c)) } else { format!("{c:.0}°") })
                .unwrap_or_default(),
        }
    }

    fn net_text(&self, s: &Shared) -> String {
        let (d, u) = if self.opts.net_mbps {
            (fmt_mbps(s.down_bps), fmt_mbps(s.up_bps))
        } else {
            (fmt_rate(s.down_bps), fmt_rate(s.up_bps))
        };
        match self.opts.dir {
            Dir::Down => format!("{d}↓"),
            Dir::Up => format!("{u}↑"),
            Dir::Both => format!("{d}↓ {u}↑"),
        }
    }

    fn template(&self) -> &'static str {
        match (self.kind, self.opts.dir) {
            (Kind::Network, Dir::Both) if self.opts.net_mbps => "888 Mbps↓ 888 Mbps↑",
            (Kind::Network, Dir::Both) => "888 M↓ 888 M↑",
            (Kind::Network, _) if self.opts.net_mbps => "888 Mbps↓",
            (Kind::Network, _) => "888 M↓",
            (Kind::Storage, _) => "C 100%",
            (Kind::Temperature, _) if self.opts.fahrenheit => "212°F",
            (Kind::Temperature, _) => "100°",
            _ => "100%",
        }
    }

    /// Current headline number used for colouring and the sparkline scale.
    fn level(&self) -> f32 {
        let s = self.sh.borrow();
        match self.kind {
            Kind::Cpu => s.cpu.last().unwrap_or(0.0),
            Kind::Ram => s.mem.load as f32,
            Kind::Storage => self.shown_volume(&s.volumes).map(|v| v.used_pct() as f32).unwrap_or(0.0),
            Kind::Temperature => s.temp_c.unwrap_or(0.0),
            _ => 0.0,
        }
    }

    fn sample(&mut self) {
        match self.kind {
            Kind::Cpu => self.sample_cpu(),
            Kind::Ram => self.sample_ram(),
            Kind::Network => self.sample_net(),
            Kind::Temperature => self.probe_temp(),
            _ => {}
        }
    }

    fn sample_cpu(&mut self) {
        let Some(cur) = perf::system_times() else { return };
        if let Some(prev) = self.cpu_prev.replace(cur) {
            self.sh.borrow_mut().cpu.push(perf::cpu_percent(prev, cur));
        }
    }

    fn sample_ram(&mut self) {
        if let Some(m) = perf::memory() {
            let mut s = self.sh.borrow_mut();
            s.mem = m;
            s.ram.push(m.load as f32);
        }
    }

    fn sample_net(&mut self) {
        let Some(cur) = perf::net_octets() else { return };
        let now = Instant::now();
        if let Some((prev, at)) = self.net_prev.replace((cur, now)) {
            let secs = now.duration_since(at).as_secs_f32();
            let mut s = self.sh.borrow_mut();
            s.down_bps = perf::rate(prev.0, cur.0, secs);
            s.up_bps = perf::rate(prev.1, cur.1, secs);
            let (d, u) = (s.down_bps as f32, s.up_bps as f32);
            s.down.push(d);
            s.up.push(u);
        }
    }

    fn probe_temp(&mut self) {
        if self.temp_inflight || self.temp_state == TempState::Unsupported {
            return;
        }
        self.temp_inflight = true;
        let session = self.wmi.get_or_insert_with(|| wmi::Session::new("root\\WMI"));
        session.query("SELECT CurrentTemperature FROM MSAcpi_ThermalZoneTemperature", "CurrentTemperature", |r| {
            let best = r.ok().and_then(|rows| rows.into_iter().map(kelvin_tenths_to_c).filter(|c| plausible_temp(*c)).reduce(f32::max));
            events::post_data(Kind::Temperature, TempReading(best));
        });
    }

    fn on_temp(&mut self, t: Option<f32>) {
        self.temp_inflight = false;
        match t {
            Some(c) => {
                self.temp_fails = 0;
                self.temp_state = TempState::Ok;
                let mut s = self.sh.borrow_mut();
                s.temp_c = Some(c);
                s.temp.push(c);
            }
            None => {
                self.temp_fails += 1;
                if self.temp_state == TempState::Probing || self.temp_fails >= 3 {
                    self.temp_state = TempState::Unsupported;
                    self.wmi = None; // closes the connection
                }
            }
        }
    }

    fn read_volumes(&mut self) {
        if self.vol_inflight {
            return;
        }
        self.vol_inflight = true;
        std::thread::spawn(|| events::post_data(Kind::Storage, VolumesRead(perf::volumes())));
    }

    /// Stores new text and says whether the widget needs a redraw.
    fn refresh_text(&mut self, sampled: bool) -> bool {
        let next = self.display();
        let changed = update_text(&mut self.text, next);
        if self.sh.borrow().panel_open {
            panel::refresh();
        }
        changed || (sampled && self.opts.style == Style::Spark)
    }

    fn reload_opts(&mut self, env: &Env) {
        self.opts = env.cfg.opt::<Opts>(self.kind.id());
    }

    fn save_opts(&self) {
        let (id, o) = (self.kind.id(), self.opts.clone());
        app::update_config(move |c| c.set_opt(id, &o));
    }

    fn open_panel(&mut self) {
        self.sh.borrow_mut().panel_open = true;
        if matches!(self.kind, Kind::Cpu | Kind::Ram) {
            start_procs(self.kind, &self.sh);
        }
        panel::open(self.kind, Box::new(MonPanel { kind: self.kind, sh: self.sh.clone(), hover: None }));
    }
}

/// Process-snapshot worker: runs only while the panel is open, posts a result per second.
fn start_procs(kind: Kind, sh: &Sh) {
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut s = sh.borrow_mut();
        if let Some(old) = s.stop.replace(stop.clone()) {
            old.store(true, Ordering::Relaxed);
        }
        s.procs = None;
    }
    std::thread::spawn(move || {
        let mut sampler = perf::ProcSampler::default();
        sampler.sample(3); // primes the per-PID baseline
        loop {
            perf::sleep_unless(&stop, Duration::from_secs(1));
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if let Some(top) = sampler.sample(3) {
                events::post_data(kind, top);
            }
        }
    });
}

impl Widget for Monitor {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn attach(&mut self, env: &Env) {
        self.reload_opts(env);
        self.sample();
        if self.kind == Kind::Storage {
            self.read_volumes();
        }
        self.text = self.display();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        if self.kind == Kind::Temperature && self.temp_state != TempState::Ok {
            return 0.0;
        }
        if self.opts.style == Style::Icon {
            return icon_cell(env);
        }
        match self.effective_view() {
            MonitorView::Sparkline | MonitorView::Bar => PAD * 2.0 + env.icon + 4.0 + SPARK_W,
            MonitorView::Value => PAD * 2.0 + env.icon + 4.0 + env.measure(self.template(), crate::render::text::Font::Text, TEXT_SIZE, 600),
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let level = self.level();
        let color = threshold_color(t, self.kind, level, self.opts.warn_threshold);
        if self.opts.style == Style::Icon {
            cv.icon(icon_name(self.kind), r.cx(), r.cy(), env.icon, color, false);
            return;
        }
        let ix = r.x + PAD + env.icon / 2.0;
        cv.icon(icon_name(self.kind), ix, r.cy(), env.icon, t.text2, false);
        let x = r.x + PAD + env.icon + 4.0;
        match self.effective_view() {
            MonitorView::Value => {
                cv.text(&self.text, Rect::new(x, r.y, r.right() - x - PAD, r.h), TEXT_SIZE, 600, color, Align::Leading);
            }
            MonitorView::Sparkline => {
                self.draw_spark(cv, Rect::new(x, r.cy() - 8.0, SPARK_W, 16.0), t);
            }
            MonitorView::Bar => {
                self.draw_bar(cv, Rect::new(x, r.cy() - 8.0, SPARK_W, 16.0), t);
            }
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left && !(self.kind == Kind::Temperature && self.temp_state != TempState::Ok) {
            self.open_panel();
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let s = self.sh.borrow();
        Some(match self.kind {
            Kind::Cpu => format!("CPU {:.0}%", s.cpu.last().unwrap_or(0.0)),
            Kind::Ram => format!("Memory {}%: {} of {}", s.mem.load, fmt_bytes(s.mem.used()), fmt_bytes(s.mem.total)),
            Kind::Network => {
                if self.opts.net_mbps {
                    format!("Download {}, upload {}", fmt_mbps(s.down_bps), fmt_mbps(s.up_bps))
                } else {
                    format!("Download {}/s, upload {}/s", fmt_rate(s.down_bps), fmt_rate(s.up_bps))
                }
            }
            Kind::Storage => match self.shown_volume(&s.volumes) {
                Some(v) => format!("{}: {}% used, {} free of {}", v.letter, v.used_pct(), fmt_bytes(v.free), fmt_bytes(v.total)),
                None => "Storage".to_string(),
            },
            _ => {
                let c = s.temp_c.unwrap_or(0.0);
                if self.opts.fahrenheit {
                    format!("Temperature {:.1} °F", c_to_f(c))
                } else {
                    format!("Temperature {c:.1} °C")
                }
            }
        })
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Tick => {
                if !self.due() {
                    return false;
                }
                if self.kind == Kind::Storage {
                    self.read_volumes();
                    return false;
                }
                self.sample();
                self.refresh_text(true)
            }
            Note::Event(Event::Data { kind, data }) if *kind == self.kind => self.on_data(data.as_ref()),
            Note::Display | Note::Setting => {
                let before = self.opts.clone();
                self.reload_opts(env);
                if self.kind == Kind::Storage {
                    self.read_volumes();
                }
                self.refresh_text(false) || before != self.opts
            }
            _ => false,
        }
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        if self.kind == Kind::Temperature && self.temp_state == TempState::Unsupported {
            return None;
        }
        Some(interval_ms(self.kind, self.opts.poll_secs))
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        let o = &self.opts;
        let view = self.effective_view();
        let mut m = vec![
            MenuItem::new(0, "Show value", o.style != Style::Icon && view == MonitorView::Value),
            MenuItem::new(1, "Show sparkline", o.style != Style::Icon && view == MonitorView::Sparkline),
            MenuItem::new(3, "Show bar", o.style != Style::Icon && view == MonitorView::Bar),
            MenuItem::new(2, "Icon only", o.style == Style::Icon),
        ];
        match self.kind {
            Kind::Network => {
                m.push(MenuItem::separator());
                m.push(MenuItem::new(40, "Download", o.dir == Dir::Down));
                m.push(MenuItem::new(41, "Upload", o.dir == Dir::Up));
                m.push(MenuItem::new(42, "Both", o.dir == Dir::Both));
                m.push(MenuItem::separator());
                m.push(MenuItem::new(61, "Show Mbps", o.net_mbps));
            }
            Kind::Storage => {
                let s = self.sh.borrow();
                let shown = self.shown_volume(&s.volumes).map(|v| v.letter);
                if !s.volumes.is_empty() {
                    m.push(MenuItem::separator());
                }
                for v in &s.volumes {
                    m.push(MenuItem::new(10 + (v.letter as u32 - 'A' as u32), format!("Drive {}:", v.letter), shown == Some(v.letter)));
                }
            }
            Kind::Temperature => {
                m.push(MenuItem::separator());
                m.push(MenuItem::new(60, "Fahrenheit (°F)", o.fahrenheit));
            }
            _ => {}
        }
        if self.kind != Kind::Network {
            m.push(MenuItem::separator());
            m.push(MenuItem::new(62, "Warning highlight", o.warn_threshold > 0.0));
        }
        if self.kind != Kind::Storage {
            let poll = o.poll_secs.clamp(1, 10);
            m.push(MenuItem::separator());
            m.push(MenuItem::new(50, "Poll: 1s", poll == 1));
            m.push(MenuItem::new(51, "Poll: 2s", poll == 2));
            m.push(MenuItem::new(52, "Poll: 5s", poll == 5));
            m.push(MenuItem::new(53, "Poll: 10s", poll == 10));
        }
        m
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        match id {
            0 => {
                self.opts.style = Style::Value;
                self.opts.view = MonitorView::Value;
            }
            1 => {
                self.opts.style = Style::Spark;
                self.opts.view = MonitorView::Sparkline;
            }
            2 => self.opts.style = Style::Icon,
            3 => {
                self.opts.style = Style::Value;
                self.opts.view = MonitorView::Bar;
            }
            10..=35 => self.opts.drive = ((b'A' + (id - 10) as u8) as char).to_string(),
            40 => self.opts.dir = Dir::Down,
            41 => self.opts.dir = Dir::Up,
            42 => self.opts.dir = Dir::Both,
            50 => self.opts.poll_secs = 1,
            51 => self.opts.poll_secs = 2,
            52 => self.opts.poll_secs = 5,
            53 => self.opts.poll_secs = 10,
            60 => self.opts.fahrenheit = !self.opts.fahrenheit,
            61 => self.opts.net_mbps = !self.opts.net_mbps,
            62 => self.opts.warn_threshold = if self.opts.warn_threshold > 0.0 { 0.0 } else { 85.0 },
            _ => return false,
        }
        self.text = self.display();
        self.save_opts();
        true
    }
}

impl Monitor {
    fn on_data(&mut self, data: &(dyn std::any::Any + Send)) -> bool {
        if let Some(v) = data.downcast_ref::<VolumesRead>() {
            self.vol_inflight = false;
            self.sh.borrow_mut().volumes = v.0.clone();
            return self.refresh_text(false);
        }
        if let Some(t) = data.downcast_ref::<TempReading>() {
            let was = (self.temp_state, self.text.clone());
            self.on_temp(t.0);
            return self.refresh_text(true) || was.0 != self.temp_state;
        }
        if let Some(p) = data.downcast_ref::<TopProcs>() {
            let open = {
                let mut s = self.sh.borrow_mut();
                if s.panel_open {
                    s.procs = Some(p.clone());
                }
                s.panel_open
            };
            if open {
                panel::refresh();
            }
        }
        false
    }

    fn draw_spark(&self, cv: &Canvas, r: Rect, t: &Tokens) {
        let s = self.sh.borrow();
        let ring = match self.kind {
            Kind::Cpu => &s.cpu,
            Kind::Ram => &s.ram,
            Kind::Network if self.opts.dir == Dir::Up => &s.up,
            Kind::Network => &s.down,
            Kind::Storage => return self.draw_storage_bar(cv, r, t, &s),
            _ => &s.temp,
        };
        let mut buf = [0.0; N];
        let all = ring.ordered(&mut buf);
        let pts = &all[all.len().saturating_sub(SPARK_POINTS)..];
        let max = if self.kind == Kind::Network { ring.max().max(1024.0) } else { 100.0 };
        cv.fill_rrect(r, 3.0, t.surface2);
        ui::sparkline(cv, r.inset(1.0, 1.0), pts, max, threshold_bar_color(t, self.kind, self.level(), self.opts.warn_threshold));
    }

    fn draw_bar(&self, cv: &Canvas, r: Rect, t: &Tokens) {
        let s = self.sh.borrow();
        let frac = match self.kind {
            Kind::Cpu => (s.cpu.last().unwrap_or(0.0) / 100.0).clamp(0.0, 1.0),
            Kind::Ram => (s.mem.load as f32 / 100.0).clamp(0.0, 1.0),
            Kind::Storage => self.shown_volume(&s.volumes).map(|v| v.used_pct() as f32 / 100.0).unwrap_or(0.0).clamp(0.0, 1.0),
            Kind::Temperature => (s.temp_c.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0),
            Kind::Network => {
                let (ring, cur) = if self.opts.dir == Dir::Up { (&s.up, s.up_bps as f32) } else { (&s.down, s.down_bps as f32) };
                (cur / ring.max().max(1024.0)).clamp(0.0, 1.0)
            }
            _ => 0.0,
        };
        let bar = Rect::new(r.x, r.cy() - 3.0, r.w, 6.0);
        cv.fill_rrect(bar, 3.0, t.surface3);
        if frac > 0.0 {
            cv.fill_rrect(Rect { w: (bar.w * frac).max(4.0).min(bar.w), ..bar }, 3.0, threshold_bar_color(t, self.kind, self.level(), self.opts.warn_threshold));
        }
    }

    /// Storage has no history: its "sparkline" is a used-space bar.
    fn draw_storage_bar(&self, cv: &Canvas, r: Rect, t: &Tokens, s: &Shared) {
        let frac = self.shown_volume(&s.volumes).map(|v| v.used_pct() as f32 / 100.0).unwrap_or(0.0);
        let bar = Rect::new(r.x, r.cy() - 3.0, r.w, 6.0);
        cv.fill_rrect(bar, 3.0, t.surface3);
        if frac > 0.0 {
            cv.fill_rrect(Rect { w: bar.w * frac, ..bar }, 3.0, bar_color(t, Kind::Storage, frac * 100.0));
        }
    }
}

// ---- panel -----------------------------------------------------------------------------

struct MonPanel {
    kind: Kind,
    sh: Sh,
    hover: Option<usize>,
}

const HOVER_BTN: usize = 100;
const PROC_ROW: f32 = ui::ROW;
const VOL_ROW: f32 = 48.0;

fn origin(r: Rect) -> (f32, f32, f32) {
    (r.x + ui::PAD, r.y + ui::PAD, r.w - ui::PAD * 2.0)
}

impl MonPanel {
    fn height(&self) -> f32 {
        let body = match self.kind {
            Kind::Cpu => 270.0,
            Kind::Ram => 236.0,
            Kind::Network => 172.0,
            Kind::Storage => 32.0 + self.sh.borrow().volumes.len().clamp(1, 8) as f32 * VOL_ROW,
            _ => 116.0,
        };
        ui::PAD * 2.0 + body
    }

    fn proc_rect(&self, r: Rect, first_y: f32, i: usize) -> Rect {
        let (x, y, w) = origin(r);
        Rect::new(x, y + first_y + i as f32 * PROC_ROW, w, PROC_ROW)
    }

    fn cpu_button(&self, r: Rect) -> Rect {
        let (x, y, w) = origin(r);
        Rect::new(x, y + 236.0, w, 34.0)
    }

    fn volume_rect(&self, r: Rect, i: usize) -> Rect {
        let (x, y, w) = origin(r);
        Rect::new(x, y + 32.0 + i as f32 * VOL_ROW, w, VOL_ROW - 4.0)
    }

    fn hit(&self, at: Pt, r: Rect) -> Option<usize> {
        match self.kind {
            Kind::Cpu => self.cpu_button(r).contains(at).then_some(HOVER_BTN),
            Kind::Storage => {
                let n = self.sh.borrow().volumes.len().min(8);
                (0..n).find(|&i| self.volume_rect(r, i).contains(at))
            }
            _ => None,
        }
    }

    fn head(&self, cv: &Canvas, r: Rect, title: &str, value: &str, color: C, env: &Env) {
        let (x, y, w) = origin(r);
        cv.text(title, Rect::new(x, y, w * 0.5, 28.0), ui::TITLE, 600, env.t.text, Align::Leading);
        cv.text(value, Rect::new(x + w * 0.4, y, w * 0.6, 28.0), 20.0, 600, color, Align::Trailing);
    }

    fn graph(&self, cv: &Canvas, rect: Rect, ring: &Ring, max: f32, color: C, env: &Env) {
        cv.fill_rrect(rect, crate::theme::RADIUS_SM, env.t.surface2);
        let mut buf = [0.0; N];
        ui::sparkline(cv, rect.inset(2.0, 3.0), ring.ordered(&mut buf), max, color);
    }

    fn proc_list(&self, cv: &Canvas, r: Rect, first_y: f32, by_mem: bool, env: &Env) {
        let (x, y, w) = origin(r);
        ui::caption(cv, Rect::new(x, y + first_y - 20.0, w, 18.0), if by_mem { "Top by private memory" } else { "Top by CPU" }, env);
        let s = self.sh.borrow();
        for i in 0..3 {
            let rr = self.proc_rect(r, first_y, i);
            match s.procs.as_ref().and_then(|p| if by_mem { p.by_mem.get(i) } else { p.by_cpu.get(i) }) {
                Some(p) => {
                    let d = if by_mem { fmt_bytes(p.private) } else { format!("{:.0}%", p.cpu) };
                    ui::row(cv, rr, None, &p.name, Some(&d), false, env);
                }
                None if i == 0 => ui::row(cv, rr, None, "Measuring...", None, false, env),
                None => {}
            }
        }
    }

    fn draw_cpu(&self, cv: &Canvas, r: Rect, env: &Env) {
        let (x, y, w) = origin(r);
        let (v, ring) = {
            let s = self.sh.borrow();
            (s.cpu.last().unwrap_or(0.0), s.cpu.clone())
        };
        self.head(cv, r, "CPU", &format!("{v:.0}%"), load_color(env.t, Kind::Cpu, v), env);
        self.graph(cv, Rect::new(x, y + 32.0, w, 60.0), &ring, 100.0, env.t.accent, env);
        self.proc_list(cv, r, 120.0, false, env);
        ui::button(cv, self.cpu_button(r), "Open Task Manager", Some("open_in_new"), false, self.hover == Some(HOVER_BTN), env);
    }

    fn draw_ram(&self, cv: &Canvas, r: Rect, env: &Env) {
        let (x, y, w) = origin(r);
        let (m, ring) = {
            let s = self.sh.borrow();
            (s.mem, s.ram.clone())
        };
        self.head(cv, r, "Memory", &format!("{}%", m.load), load_color(env.t, Kind::Ram, m.load as f32), env);
        ui::caption(cv, Rect::new(x, y + 28.0, w, 18.0), &format!("{} of {} used", fmt_bytes(m.used()), fmt_bytes(m.total)), env);
        self.graph(cv, Rect::new(x, y + 52.0, w, 48.0), &ring, 100.0, env.t.accent, env);
        self.proc_list(cv, r, 128.0, true, env);
    }

    fn draw_net(&self, cv: &Canvas, r: Rect, env: &Env) {
        let (x, y, w) = origin(r);
        let (down, up, d, u) = {
            let s = self.sh.borrow();
            (s.down.clone(), s.up.clone(), s.down_bps, s.up_bps)
        };
        self.head(cv, r, "Network", "", env.t.text, env);
        for (i, (label, icon, ring, bps)) in [("Download", "arrow_downward", &down, d), ("Upload", "arrow_upward", &up, u)].into_iter().enumerate() {
            let top = y + 32.0 + i as f32 * 74.0;
            cv.icon(icon, x + 8.0, top + 10.0, 15.0, env.t.text2, false);
            cv.text(label, Rect::new(x + 22.0, top, w * 0.5, 20.0), ui::BODY, 400, env.t.text, Align::Leading);
            cv.text(&format!("{}/s", fmt_rate(bps)), Rect::new(x + w * 0.4, top, w * 0.6, 20.0), ui::BODY, 600, env.t.text, Align::Trailing);
            self.graph(cv, Rect::new(x, top + 22.0, w, 44.0), ring, ring.max().max(1024.0), env.t.accent, env);
        }
    }

    fn draw_storage(&self, cv: &Canvas, r: Rect, env: &Env) {
        self.head(cv, r, "Storage", "", env.t.text, env);
        let s = self.sh.borrow();
        if s.volumes.is_empty() {
            ui::caption(cv, Rect::new(origin(r).0, origin(r).1 + 32.0, origin(r).2, 18.0), "Reading drives...", env);
        }
        for (i, v) in s.volumes.iter().take(8).enumerate() {
            let rr = self.volume_rect(r, i);
            ui::hover_fill(cv, rr, self.hover == Some(i), env);
            let inner = rr.inset(10.0, 6.0);
            cv.text(&format!("{}:", v.letter), Rect { h: 18.0, w: 40.0, ..inner }, ui::BODY, 600, env.t.text, Align::Leading);
            let detail = format!("{} free of {}", fmt_bytes(v.free), fmt_bytes(v.total));
            cv.text(&detail, Rect { x: inner.x + 40.0, w: inner.w - 40.0, h: 18.0, ..inner }, ui::SMALL, 400, env.t.text3, Align::Trailing);
            ui::progress(cv, Rect::new(inner.x, inner.y + 22.0, inner.w, 6.0), v.used_pct() as f32 / 100.0, bar_color(env.t, Kind::Storage, v.used_pct() as f32), env);
        }
    }

    fn draw_temp(&self, cv: &Canvas, r: Rect, env: &Env) {
        let (x, y, w) = origin(r);
        let (c, ring) = {
            let s = self.sh.borrow();
            (s.temp_c.unwrap_or(0.0), s.temp.clone())
        };
        self.head(cv, r, "Temperature", &format!("{c:.1}°C"), load_color(env.t, Kind::Temperature, c), env);
        self.graph(cv, Rect::new(x, y + 32.0, w, 60.0), &ring, 100.0, env.t.accent, env);
        ui::caption(cv, Rect::new(x, y + 98.0, w, 18.0), &format!("Peak {:.0}°C since started", ring.max()), env);
    }
}

impl Panel for MonPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (PANEL_W, self.height())
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        match self.kind {
            Kind::Cpu => self.draw_cpu(cv, r, env),
            Kind::Ram => self.draw_ram(cv, r, env),
            Kind::Network => self.draw_net(cv, r, env),
            Kind::Storage => self.draw_storage(cv, r, env),
            _ => self.draw_temp(cv, r, env),
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        match self.hit(at, r) {
            Some(HOVER_BTN) => {
                app::defer(|| sys::open("taskmgr"));
                Reply::Close
            }
            Some(i) => {
                let letter = self.sh.borrow().volumes.get(i).map(|v| v.letter);
                if let Some(l) = letter {
                    app::defer(move || sys::open(&format!("{l}:\\")));
                }
                Reply::Close
            }
            None => Reply::None,
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let next = at.and_then(|p| self.hit(p, r));
        let changed = next != self.hover;
        self.hover = next;
        Reply::redraw(changed)
    }

    fn closed(&mut self, _env: &Env) {
        let mut s = self.sh.borrow_mut();
        s.panel_open = false;
        if let Some(stop) = s.stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        s.procs = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_formatting() {
        assert_eq!(fmt_rate(0), "0 B");
        assert_eq!(fmt_rate(512), "512 B");
        assert_eq!(fmt_rate(1024), "1.0 K");
        assert_eq!(fmt_rate(15 * 1024), "15 K");
        assert_eq!(fmt_rate(1_258_291), "1.2 M");
        assert_eq!(fmt_rate(3 * 1024 * 1024 * 1024), "3.0 G");
        assert_eq!(fmt_rate(10_200), "10 K");
    }

    #[test]
    fn byte_formatting() {
        assert_eq!(fmt_bytes(340 * 1024 * 1024), "340 MB");
        assert_eq!(fmt_bytes(10 * 1024 * 1024 * 1024), "10.0 GB");
        assert_eq!(fmt_bytes(465 * 1024 * 1024 * 1024), "465 GB");
    }

    #[test]
    fn kelvin() {
        assert!((kelvin_tenths_to_c(3232) - 50.05).abs() < 0.01);
        assert!((kelvin_tenths_to_c(2731) + 0.05).abs() < 0.01);
        assert!(!plausible_temp(kelvin_tenths_to_c(0)));
        assert!(plausible_temp(54.0));
    }

    #[test]
    fn ring_wraps() {
        let mut r = Ring::default();
        let mut out = [0.0; N];
        assert!(r.ordered(&mut out).is_empty());
        assert_eq!(r.last(), None);
        for i in 0..(N + 5) {
            r.push(i as f32);
        }
        let o = r.ordered(&mut out);
        assert_eq!(o.len(), N);
        assert_eq!(o[0], 5.0);
        assert_eq!(o[N - 1], (N + 4) as f32);
        assert_eq!(r.last(), Some((N + 4) as f32));
        assert_eq!(r.max(), (N + 4) as f32);
    }

    #[test]
    fn ring_partial_is_ordered() {
        let mut r = Ring::default();
        r.push(1.0);
        r.push(2.0);
        let mut out = [0.0; N];
        assert_eq!(r.ordered(&mut out), &[1.0, 2.0]);
    }

    #[test]
    fn display_change_detection() {
        let mut s = String::from("23%");
        assert!(!update_text(&mut s, "23%".into()));
        assert!(update_text(&mut s, "24%".into()));
        assert_eq!(s, "24%");
    }

    #[test]
    fn colors_by_load() {
        let t = &crate::theme::DARK;
        assert_eq!(load_color(t, Kind::Cpu, 10.0), t.text);
        assert_eq!(load_color(t, Kind::Cpu, 80.0), t.warn);
        assert_eq!(load_color(t, Kind::Temperature, 90.0), t.danger);
    }

    #[test]
    fn opts_default_from_empty_json() {
        let o: Opts = serde_json::from_str("{}").unwrap();
        assert_eq!(o, Opts::default());
        assert_eq!(o.style, Style::Value);
        assert_eq!(o.view, MonitorView::Value);
        assert_eq!(o.poll_secs, 2);
        assert_eq!(o.warn_threshold, 85.0);
        assert!(!o.fahrenheit);
        assert!(!o.net_mbps);
        assert_eq!(o.dir, Dir::Down);
        assert!(o.drive.is_empty());
    }

    #[test]
    fn opts_serde_round_trip() {
        let o = Opts {
            style: Style::Value,
            view: MonitorView::Bar,
            poll_secs: 5,
            warn_threshold: 0.0,
            fahrenheit: true,
            net_mbps: true,
            drive: "D".into(),
            dir: Dir::Both,
        };
        let json = serde_json::to_string(&o).unwrap();
        let back: Opts = serde_json::from_str(&json).unwrap();
        assert_eq!(o, back);
    }

    #[test]
    fn helpers_temp_and_mbps() {
        assert!((c_to_f(0.0) - 32.0).abs() < 0.01);
        assert!((c_to_f(100.0) - 212.0).abs() < 0.01);
        assert_eq!(fmt_mbps(0), "0 Mbps");
        assert_eq!(fmt_mbps(125_000), "1.0 Mbps");
        assert_eq!(threshold_color(&crate::theme::DARK, Kind::Cpu, 90.0, 0.0), crate::theme::DARK.text);
        assert_eq!(threshold_color(&crate::theme::DARK, Kind::Cpu, 85.0, 85.0), crate::theme::DARK.warn);
    }
}
