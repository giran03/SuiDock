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
use crate::sensors::temps;
use crate::widgets::start_icon;
use crate::sensors::wmi;
use crate::theme::{Tokens, C};
use crate::{app, sys};

const N: usize = 60;
const PAD: f32 = 8.0;
const SPARK_W: f32 = 34.0;
const SPARK_POINTS: usize = 24;
const TEXT_SIZE: f32 = 12.5;
const PANEL_W: f32 = 320.0;
/// Vertical mode: the reading under the icon, in a smaller size.
const SMALL_TEXT: f32 = 11.0;
/// Least bar height for the vertical widget; lower bars stay horizontal.
const VERTICAL_BAR: f32 = 40.0;
/// A drive's column in the vertical pop-out.
const DRIVE_COL: f32 = 64.0;
const DRIVE_H: f32 = 150.0;
/// Narrowest vertical pop-out.
const DRIVES_MIN_W: f32 = 200.0;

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

/// A speed as the tooltip and popup say it, in the unit the settings choose.
fn speed_text(bytes_per_sec: u64, mbps: bool) -> String {
    if mbps { fmt_mbps(bytes_per_sec) } else { format!("{}/s", fmt_rate(bytes_per_sec)) }
}

/// The popup's reading and its peak line, in the unit the settings choose.
fn temp_texts(c: f32, peak: f32, fahrenheit: bool) -> (String, String) {
    let (c, peak, unit) = if fahrenheit { (c_to_f(c), c_to_f(peak), "°F") } else { (c, peak, "°C") };
    (format!("{c:.1}{unit}"), format!("Peak {peak:.0}{unit} since started"))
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

fn plausible_zone(c: f32) -> bool {
    c >= 20.0 && plausible_temp(c)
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

/// Symbols offered for the temperature widget, besides following the hardware.
pub const TEMP_ICONS: [&str; 10] = [
    "thermostat", "device_thermostat", "local_fire_department", "developer_board", "memory",
    "hard_drive", "ac_unit", "mode_fan", "speed", "bolt",
];

/// The chosen symbol, else the one for the hardware being read.
fn temp_symbol(chosen: &str, hardware: &'static str) -> &'static str {
    let fallback = if hardware.is_empty() { "thermostat" } else { hardware };
    TEMP_ICONS.into_iter().find(|i| *i == chosen).unwrap_or(fallback)
}

/// Ms until the temperature widget's own picture shows its next frame.
pub fn next_frame_ms(o: &Opts) -> Option<u32> {
    let name = start_icon::picture_name(Kind::Temperature, &o.temp_image)?;
    start_icon::frame_ms(Kind::Temperature, name)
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
    /// Configs that picked the removed graph-behind-value view read as this one.
    #[default]
    #[serde(alias = "graph_value")]
    Value,
    Sparkline,
    Bar,
    Ring,
    TwoLine,
    PerCore,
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
    /// Storage: stack the widget and stand the drives of the pop-out side by side.
    pub vertical: bool,
    /// Network: which direction the bar shows.
    pub dir: Dir,
    /// Temperature: a `sensors::temps` source key; empty picks the first there is.
    pub temp_source: String,
    /// Temperature: a name from `TEMP_ICONS`; empty follows the source's hardware.
    pub temp_icon: String,
    /// Temperature: the user's own picture in the icons folder; empty for a symbol.
    pub temp_image: String,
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
            vertical: false,
            dir: Dir::Down,
            temp_source: String::new(),
            temp_icon: String::new(),
            temp_image: String::new(),
        }
    }
}

impl Opts {
    /// How the dock shows the reading: 0 value, 1 sparkline, 2 bar, 3 icon only, 4 ring, 5 two-line.
    /// Older configs say "sparkline" in either of two fields, and "icon only" only in `style`.
    pub fn view_index(&self) -> usize {
        match (self.style, self.view) {
            (Style::Icon, _) => 3,
            (Style::Spark, _) | (_, MonitorView::Sparkline) => 1,
            (_, MonitorView::Bar) => 2,
            (_, MonitorView::Ring) => 4,
            (_, MonitorView::TwoLine) => 5,
            (_, MonitorView::PerCore) => 6,
            _ => 0,
        }
    }

    /// Picks a view by `view_index`, setting both fields so that they cannot disagree.
    pub fn set_view_index(&mut self, i: usize) {
        (self.style, self.view) = match i {
            1 => (Style::Spark, MonitorView::Sparkline),
            2 => (Style::Value, MonitorView::Bar),
            3 => (Style::Icon, MonitorView::Value),
            4 => (Style::Value, MonitorView::Ring),
            5 => (Style::Value, MonitorView::TwoLine),
            6 => (Style::Value, MonitorView::PerCore),
            _ => (Style::Value, MonitorView::Value),
        };
    }
}

// ---- shared state ----------------------------------------------------------------------

#[derive(Default)]
struct Shared {
    cpu: Ring,
    core_pcts: Vec<f32>,
    ram: Ring,
    down: Ring,
    up: Ring,
    temp: Ring,
    mem: Memory,
    down_bps: u64,
    up_bps: u64,
    volumes: Vec<Volume>,
    temp_c: Option<f32>,
    /// What `temp_c` was read from, and that hardware's symbol.
    temp_name: String,
    temp_hardware: &'static str,
    procs: Option<TopProcs>,
    panel_open: bool,
    stop: Option<Arc<AtomicBool>>,
}

type Sh = Rc<RefCell<Shared>>;

/// Worker results (every widget sees every `Data` event: they match on `kind` first).
struct VolumesRead(Vec<Volume>);
/// The source key asked for, and the source's name, symbol and reading.
struct TempReading(String, Option<(String, &'static str, f32)>);
/// No card or drive to read for this key: the thermal zone is left.
struct ZoneWanted(String);

const ZONE_NAME: &str = "System zone";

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
    core_prev: Vec<SysTimes>,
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
            core_prev: Vec::new(),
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
        match self.opts.view_index() {
            // A drive has no history: its old sparkline was the used-space bar.
            1 if self.kind == Kind::Storage => MonitorView::Bar,
            1 => MonitorView::Sparkline,
            2 => MonitorView::Bar,
            4 => MonitorView::Ring,
            5 => MonitorView::TwoLine,
            6 if self.kind == Kind::Cpu => MonitorView::PerCore,
            _ => MonitorView::Value,
        }
    }

    fn short_tag(&self) -> &'static str {
        match self.kind {
            Kind::Cpu => "CPU",
            Kind::Ram => "RAM",
            Kind::Network => "NET",
            Kind::Storage => "DSK",
            _ => "TMP",
        }
    }

    /// Whether this monitor offers the vertical layout.
    fn has_layout(&self) -> bool {
        matches!(self.kind, Kind::Storage | Kind::Temperature)
    }

    fn stacked(&self, env: &Env) -> bool {
        self.has_layout() && self.opts.vertical && env.bar >= VERTICAL_BAR
    }

    /// Vertical mode: the reading below its icon, ring or bar.
    fn draw_stacked(&self, cv: &mut Canvas, r: Rect, color: C, env: &Env) {
        let t = env.t;
        let view = self.effective_view();
        let top = r.cy() - 17.0;
        let frac = (self.level() / 100.0).clamp(0.0, 1.0);
        let fill = threshold_bar_color(t, self.kind, self.level(), self.opts.warn_threshold);
        match view {
            MonitorView::Ring => {
                cv.stroke_circle(r.cx(), top + 9.0, 8.0, t.surface3, 2.2);
                if frac > 0.0 {
                    cv.arc(r.cx(), top + 9.0, 8.0, 0.0, frac, fill, 2.2);
                }
            }
            MonitorView::TwoLine => {
                cv.text(self.short_tag(), Rect::new(r.x, top + 3.0, r.w, 14.0), 10.0, 600, t.text2, Align::Center);
            }
            MonitorView::Bar => {
                self.draw_icon(cv, r.cx() - 5.0, top + 10.0, 18.0, t.icon2(), env);
                let bar = Rect::new(r.cx() + 7.0, top + 1.0, 4.0, 18.0);
                cv.fill_rrect(bar, 2.0, t.surface3);
                if frac > 0.0 {
                    let h = (bar.h * frac).max(3.0);
                    cv.fill_rrect(Rect::new(bar.x, bar.bottom() - h, bar.w, h), 2.0, fill);
                }
            }
            MonitorView::Sparkline => {
                let w = (r.w - 8.0).clamp(12.0, SPARK_W);
                let mut buf = [0.0; N];
                let ring = self.sh.borrow().temp.clone();
                ui::sparkline(cv, Rect::new(r.cx() - w / 2.0, top + 2.0, w, 16.0), ring.ordered(&mut buf), 100.0, fill);
            }
            _ => self.draw_icon(cv, r.cx(), top + 10.0, 18.0, t.icon2(), env),
        }
        cv.text(&self.text, Rect::new(r.x, top + 20.0, r.w, 14.0), SMALL_TEXT, 600, color, Align::Center);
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
        if let Some(cur) = perf::system_times() {
            if let Some(prev) = self.cpu_prev.replace(cur) {
                self.sh.borrow_mut().cpu.push(perf::cpu_percent(prev, cur));
            }
        }
        if self.effective_view() == MonitorView::PerCore {
            if let Some(cur_cores) = perf::per_core_times() {
                if self.core_prev.len() == cur_cores.len() {
                    self.sh.borrow_mut().core_pcts = perf::per_core_percents(&self.core_prev, &cur_cores);
                }
                self.core_prev = cur_cores;
            }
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
        let key = self.opts.temp_source.clone();
        std::thread::spawn(move || match temps::read(&key) {
            Some(found) => events::post_data(Kind::Temperature, TempReading(key, Some(found))),
            None => events::post_data(Kind::Temperature, ZoneWanted(key)),
        });
    }

    /// The ACPI zones as Windows' performance counters give them, which needs no admin
    /// rights. Some PCs report a fixed room temperature or less: that is not a reading.
    fn probe_zone(&mut self, key: String) {
        let session = self.wmi.get_or_insert_with(|| wmi::Session::new("root\\cimv2"));
        let wql = "SELECT HighPrecisionTemperature FROM Win32_PerfFormattedData_Counters_ThermalZoneInformation";
        session.query(wql, "HighPrecisionTemperature", |r| {
            let best = r.ok().and_then(|rows| rows.into_iter().map(kelvin_tenths_to_c).filter(|c| plausible_zone(*c)).reduce(f32::max));
            events::post_data(Kind::Temperature, TempReading(key, best.map(|c| (ZONE_NAME.to_string(), "thermostat", c))));
        });
    }

    fn on_temp(&mut self, key: &str, t: Option<(String, &'static str, f32)>) {
        self.temp_inflight = false;
        // The source was changed while this was being read.
        if key != self.opts.temp_source {
            return;
        }
        match t {
            Some((name, hardware, c)) => {
                self.temp_fails = 0;
                self.temp_state = TempState::Ok;
                let mut s = self.sh.borrow_mut();
                // One source's history says nothing about another's.
                if s.temp_name != name {
                    s.temp = Ring::default();
                    s.temp_name = name;
                }
                s.temp_hardware = hardware;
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

    /// The widget's symbol, or the user's picture on the temperature widget, `size` across.
    fn draw_icon(&self, cv: &mut Canvas, cx: f32, cy: f32, size: f32, ink: C, env: &Env) {
        if self.kind != Kind::Temperature {
            cv.icon(icon_name(self.kind), cx, cy, size, ink, false);
            return;
        }
        if let Some(name) = start_icon::picture_name(self.kind, &self.opts.temp_image) {
            let slot = Rect::new(cx - size / 2.0 - 2.0, cy - size / 2.0 - 4.0, size + 4.0, size + 8.0);
            if start_icon::draw_picture(cv, slot, self.kind, name, true, env) {
                return;
            }
        }
        let symbol = temp_symbol(&self.opts.temp_icon, self.sh.borrow().temp_hardware);
        cv.icon(symbol, cx, cy, size, ink, false);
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
        changed || (sampled && !matches!(self.opts.view_index(), 0 | 3))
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
        panel::open(self.kind, Box::new(MonPanel { kind: self.kind, sh: self.sh.clone(), hover: None, vertical: self.has_layout() && self.opts.vertical }));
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

fn core_bin_avg(cores: &[f32], bar: usize, bars: usize) -> f32 {
    let start = bar * cores.len() / bars;
    let end = (bar + 1) * cores.len() / bars;
    let slice = &cores[start..end];
    if slice.is_empty() {
        0.0
    } else {
        slice.iter().sum::<f32>() / slice.len() as f32
    }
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

    fn width(&self, env: &Env, max: f32) -> f32 {
        if self.kind == Kind::Temperature && self.temp_state != TempState::Ok {
            return 0.0;
        }
        if self.opts.style == Style::Icon {
            return icon_cell(env);
        }
        if self.stacked(env) {
            let text = env.measure(self.template(), crate::render::text::Font::Text, SMALL_TEXT, 600);
            return (PAD * 2.0 + text.ceil()).min(max);
        }
        let val_w = PAD * 2.0 + env.icon + 4.0 + env.measure(self.template(), crate::render::text::Font::Text, TEXT_SIZE, 600);
        match self.effective_view() {
            MonitorView::Sparkline | MonitorView::Bar => PAD * 2.0 + env.icon + 4.0 + SPARK_W,
            MonitorView::Ring => {
                let d = (env.bar - 16.0).clamp(16.0, 28.0);
                PAD * 2.0 + d + 6.0 + env.measure(self.template(), crate::render::text::Font::Text, TEXT_SIZE, 600)
            }
            MonitorView::TwoLine if env.bar >= 40.0 => {
                PAD * 2.0 + env.measure(self.template(), crate::render::text::Font::Text, TEXT_SIZE, 600).max(28.0)
            }
            MonitorView::PerCore if max >= 48.0 => {
                let n = self.sh.borrow().core_pcts.len().clamp(4, 16);
                (PAD * 2.0 + env.icon + 4.0 + n as f32 * 4.0).min(max)
            }
            MonitorView::Value | MonitorView::TwoLine | MonitorView::PerCore => val_w,
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let level = self.level();
        let color = threshold_color(t, self.kind, level, self.opts.warn_threshold);
        if self.opts.style == Style::Icon {
            let ink = if color == t.text { t.icon() } else { color };
            self.draw_icon(cv, r.cx(), r.cy(), env.icon, ink, env);
            return;
        }
        if self.stacked(env) {
            return self.draw_stacked(cv, r, color, env);
        }
        let view = self.effective_view();
        if view == MonitorView::TwoLine && env.bar >= 40.0 {
            let top = r.cy() - 14.0;
            cv.text(self.short_tag(), Rect::new(r.x + PAD * 0.5, top, r.w - PAD, 12.0), 10.0, 600, t.text2, Align::Center);
            cv.text(&self.text, Rect::new(r.x + PAD * 0.5, top + 12.0, r.w - PAD, 16.0), TEXT_SIZE, 600, color, Align::Center);
            return;
        }
        if view == MonitorView::Ring {
            let d = (env.bar - 16.0).clamp(16.0, 28.0);
            let rad = d * 0.5 - 1.5;
            let cx = r.x + PAD + d * 0.5;
            let frac = if self.kind == Kind::Network {
                let s = self.sh.borrow();
                let max = s.down.max().max(s.up.max()).max(1.0);
                let rate = match self.opts.dir {
                    Dir::Down => s.down_bps,
                    Dir::Up => s.up_bps,
                    Dir::Both => s.down_bps + s.up_bps,
                };
                (rate as f32 / max).clamp(0.0, 1.0)
            } else {
                (level / 100.0).clamp(0.0, 1.0)
            };
            let ring_c = threshold_bar_color(t, self.kind, level, self.opts.warn_threshold);
            cv.stroke_circle(cx, r.cy(), rad, t.surface3, 2.2);
            if frac > 0.0 {
                cv.arc(cx, r.cy(), rad, 0.0, frac, ring_c, 2.2);
            }
            let x = r.x + PAD + d + 6.0;
            cv.text(&self.text, Rect::new(x, r.y, (r.right() - x - PAD).max(0.0), r.h), TEXT_SIZE, 600, color, Align::Leading);
            return;
        }
        let ix = r.x + PAD + env.icon / 2.0;
        self.draw_icon(cv, ix, r.cy(), env.icon, t.icon2(), env);
        let x = r.x + PAD + env.icon + 4.0;
        match view {
            MonitorView::Value | MonitorView::TwoLine | MonitorView::Ring => {
                cv.text(&self.text, Rect::new(x, r.y, r.right() - x - PAD, r.h), TEXT_SIZE, 600, color, Align::Leading);
            }
            MonitorView::PerCore if r.w >= 48.0 => {
                let cores = &self.sh.borrow().core_pcts;
                let area = Rect::new(x, r.cy() - 9.0, (r.right() - x - PAD).max(16.0), 18.0);
                if cores.is_empty() {
                    cv.text(&self.text, Rect::new(x, r.y, r.right() - x - PAD, r.h), TEXT_SIZE, 600, color, Align::Leading);
                } else {
                    let bars = cores.len().min(16);
                    let step = (area.w / bars as f32).max(2.0);
                    let bw = (step - 1.0).max(1.5);
                    for i in 0..bars {
                        let avg = core_bin_avg(cores, i, bars);
                        let bx = area.x + i as f32 * step;
                        cv.fill_rrect(Rect::new(bx, area.y, bw, area.h), 1.0, t.surface3);
                        let h = (area.h * (avg / 100.0).clamp(0.0, 1.0)).max(2.0);
                        let bc = threshold_bar_color(t, self.kind, avg, self.opts.warn_threshold);
                        cv.fill_rrect(Rect::new(bx, area.bottom() - h, bw, h), 1.0, bc);
                    }
                }
            }
            MonitorView::PerCore => {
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
            Kind::Network => format!("Download {}, upload {}", speed_text(s.down_bps, self.opts.net_mbps), speed_text(s.up_bps, self.opts.net_mbps)),
            Kind::Storage => match self.shown_volume(&s.volumes) {
                Some(v) => format!("{}: {}% used, {} free of {}", v.letter, v.used_pct(), fmt_bytes(v.free), fmt_bytes(v.total)),
                None => "Storage".to_string(),
            },
            _ => {
                let c = s.temp_c.unwrap_or(0.0);
                let name = &s.temp_name;
                if self.opts.fahrenheit {
                    format!("{name}: {:.1} °F", c_to_f(c))
                } else {
                    format!("{name}: {c:.1} °C")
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
                if self.kind == Kind::Temperature && before.temp_source != self.opts.temp_source {
                    self.temp_fails = 0;
                    if self.temp_state == TempState::Unsupported {
                        self.temp_state = TempState::Probing;
                    }
                    self.sample();
                }
                if self.kind == Kind::Storage {
                    self.read_volumes();
                } else if self.kind == Kind::Cpu && self.effective_view() == MonitorView::PerCore && self.core_prev.is_empty() {
                    self.core_prev = perf::per_core_times().unwrap_or_default();
                }
                self.refresh_text(false) || before != self.opts
            }
            _ => false,
        }
    }

    fn frame_ms(&self, _env: &Env) -> Option<u32> {
        if self.kind != Kind::Temperature || self.temp_state != TempState::Ok {
            return None;
        }
        next_frame_ms(&self.opts)
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        if self.kind == Kind::Temperature && self.temp_state == TempState::Unsupported {
            return None;
        }
        Some(interval_ms(self.kind, self.opts.poll_secs))
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        let view = self.opts.view_index();
        let drive = self.kind == Kind::Storage;
        let mut items = vec![MenuItem::new(0, "Show value", view == 0)];
        if !drive {
            items.push(MenuItem::new(1, "Show sparkline", view == 1));
        }
        items.push(MenuItem::new(3, "Show bar", view == 2 || (drive && view == 1)));
        items.push(MenuItem::new(2, "Icon only", view == 3));
        items
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        self.opts.set_view_index(match id {
            0 => 0,
            1 => 1,
            3 => 2,
            2 => 3,
            _ => return false,
        });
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
        if data.downcast_ref::<start_icon::Decoded>().is_some() {
            return true;
        }
        if let Some(ZoneWanted(key)) = data.downcast_ref::<ZoneWanted>() {
            self.probe_zone(key.clone());
            return false;
        }
        if let Some(TempReading(key, t)) = data.downcast_ref::<TempReading>() {
            let was = (self.temp_state, self.text.clone());
            self.on_temp(key, t.clone());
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

}

// ---- panel -----------------------------------------------------------------------------

struct MonPanel {
    kind: Kind,
    sh: Sh,
    hover: Option<usize>,
    /// Storage: the drives stand side by side. Temperature: an upright gauge.
    vertical: bool,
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
            Kind::Storage if self.vertical => 32.0 + DRIVE_H,
            Kind::Storage => 32.0 + self.sh.borrow().volumes.len().clamp(1, 8) as f32 * VOL_ROW,
            _ if self.vertical => 32.0 + DRIVE_H + 62.0,
            _ => 134.0,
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
        if !self.vertical {
            return Rect::new(x, y + 32.0 + i as f32 * VOL_ROW, w, VOL_ROW - 4.0);
        }
        // Columns, centered in the pop-out.
        let n = self.sh.borrow().volumes.len().min(8) as f32;
        Rect::new(x + (w - n * DRIVE_COL) / 2.0 + i as f32 * DRIVE_COL, y + 32.0, DRIVE_COL - 4.0, DRIVE_H)
    }

    fn width(&self) -> f32 {
        if !self.vertical {
            return PANEL_W;
        }
        if self.kind == Kind::Temperature {
            return DRIVES_MIN_W;
        }
        let n = self.sh.borrow().volumes.len().clamp(1, 8) as f32;
        (ui::PAD * 2.0 + n * DRIVE_COL).max(DRIVES_MIN_W)
    }

    fn draw_drive_column(&self, cv: &Canvas, rr: Rect, v: &Volume, env: &Env) {
        let used = v.used_pct() as f32;
        let line = |y: f32| Rect::new(rr.x, y, rr.w, 16.0);
        cv.text(&format!("{}:", v.letter), line(rr.y + 6.0), ui::BODY, 600, env.t.text, Align::Center);
        let bar = Rect::new(rr.cx() - 5.0, rr.y + 28.0, 10.0, 70.0);
        cv.fill_rrect(bar, 5.0, env.t.surface3);
        if used > 0.0 {
            let h = (bar.h * used / 100.0).clamp(bar.w, bar.h);
            cv.fill_rrect(Rect::new(bar.x, bar.bottom() - h, bar.w, h), 5.0, bar_color(env.t, Kind::Storage, used));
        }
        cv.text(&format!("{}%", v.used_pct()), line(rr.y + 104.0), ui::BODY, 600, env.t.text, Align::Center);
        cv.text(&fmt_bytes(v.free), line(rr.y + 120.0), ui::SMALL, 400, env.t.text3, Align::Center);
        cv.text("free", line(rr.y + 133.0), ui::SMALL, 400, env.t.text3, Align::Center);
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
        let mbps = env.cfg.opt::<Opts>(self.kind.id()).net_mbps;
        for (i, (label, icon, ring, bps)) in [("Download", "arrow_downward", &down, d), ("Upload", "arrow_upward", &up, u)].into_iter().enumerate() {
            let top = y + 32.0 + i as f32 * 74.0;
            cv.icon(icon, x + 8.0, top + 10.0, 15.0, env.t.text2, false);
            cv.text(label, Rect::new(x + 22.0, top, w * 0.5, 20.0), ui::BODY, 400, env.t.text, Align::Leading);
            cv.text(&speed_text(bps, mbps), Rect::new(x + w * 0.4, top, w * 0.6, 20.0), ui::BODY, 600, env.t.text, Align::Trailing);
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
            if self.vertical {
                self.draw_drive_column(cv, rr, v, env);
                continue;
            }
            let inner = rr.inset(10.0, 6.0);
            cv.text(&format!("{}:", v.letter), Rect { h: 18.0, w: 40.0, ..inner }, ui::BODY, 600, env.t.text, Align::Leading);
            let detail = format!("{} free of {}", fmt_bytes(v.free), fmt_bytes(v.total));
            cv.text(&detail, Rect { x: inner.x + 40.0, w: inner.w - 40.0, h: 18.0, ..inner }, ui::SMALL, 400, env.t.text3, Align::Trailing);
            ui::progress(cv, Rect::new(inner.x, inner.y + 22.0, inner.w, 6.0), v.used_pct() as f32 / 100.0, bar_color(env.t, Kind::Storage, v.used_pct() as f32), env);
        }
    }

    /// The vertical pop-out: an upright gauge to 100 °C with a mark at the peak.
    #[allow(clippy::too_many_arguments)]
    fn draw_temp_gauge(&self, cv: &Canvas, r: Rect, c: f32, peak: f32, now: &str, peak_text: &str, env: &Env) {
        let (x, y, w) = origin(r);
        let t = env.t;
        cv.text("Temperature", Rect::new(x, y, w, 24.0), ui::TITLE, 600, t.text, Align::Center);
        let tube = Rect::new(r.cx() - 7.0, y + 34.0, 14.0, DRIVE_H - 4.0);
        cv.fill_rrect(tube, 7.0, t.surface3);
        let h = (tube.h * (c / 100.0).clamp(0.0, 1.0)).max(tube.w);
        cv.fill_rrect(Rect::new(tube.x, tube.bottom() - h, tube.w, h), 7.0, bar_color(t, Kind::Temperature, c));
        let mark = tube.bottom() - tube.h * (peak / 100.0).clamp(0.0, 1.0);
        cv.fill_rect(Rect::new(tube.x - 5.0, mark, tube.w + 10.0, 1.5), t.text3);
        let below = tube.bottom() + 8.0;
        cv.text(now, Rect::new(x, below, w, 26.0), 20.0, 600, load_color(t, Kind::Temperature, c), Align::Center);
        cv.text(peak_text, Rect::new(x, below + 28.0, w, 18.0), ui::SMALL, 500, t.text3, Align::Center);
        let name = self.sh.borrow().temp_name.clone();
        cv.text(&name, Rect::new(x, below + 46.0, w, 18.0), ui::SMALL, 500, t.text3, Align::Center);
    }

    fn draw_temp(&self, cv: &Canvas, r: Rect, env: &Env) {
        let (x, y, w) = origin(r);
        let (c, ring) = {
            let s = self.sh.borrow();
            (s.temp_c.unwrap_or(0.0), s.temp.clone())
        };
        let (now, peak) = temp_texts(c, ring.max(), env.cfg.opt::<Opts>(self.kind.id()).fahrenheit);
        if self.vertical {
            return self.draw_temp_gauge(cv, r, c, ring.max(), &now, &peak, env);
        }
        // Colours and the graph stay in Celsius: the unit only changes what is written.
        self.head(cv, r, "Temperature", &now, load_color(env.t, Kind::Temperature, c), env);
        self.graph(cv, Rect::new(x, y + 32.0, w, 60.0), &ring, 100.0, env.t.accent, env);
        ui::caption(cv, Rect::new(x, y + 98.0, w, 18.0), &peak, env);
        let name = self.sh.borrow().temp_name.clone();
        ui::caption(cv, Rect::new(x, y + 116.0, w, 18.0), &name, env);
    }
}

impl Panel for MonPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (self.width(), self.height())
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
        assert!(plausible_zone(54.0) && !plausible_zone(16.9));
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
            temp_source: "drive:SSD".into(),
            temp_icon: "bolt".into(),
            temp_image: String::new(),
            style: Style::Value,
            view: MonitorView::Bar,
            poll_secs: 5,
            warn_threshold: 0.0,
            fahrenheit: true,
            net_mbps: true,
            drive: "D".into(),
            vertical: true,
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

    #[test]
    fn popup_speed_follows_the_unit() {
        assert_eq!(speed_text(125_000, false), "122 K/s");
        assert_eq!(speed_text(125_000, true), "1.0 Mbps");
        assert_eq!(speed_text(0, true), "0 Mbps");
    }

    #[test]
    fn popup_temperature_follows_the_unit() {
        assert_eq!(temp_texts(50.0, 100.0, false), ("50.0°C".into(), "Peak 100°C since started".into()));
        assert_eq!(temp_texts(50.0, 100.0, true), ("122.0°F".into(), "Peak 212°F since started".into()));
    }

    #[test]
    fn the_removed_graph_view_reads_as_the_value() {
        let o: Opts = serde_json::from_str(r#"{"view":"graph_value","poll_secs":5}"#).unwrap();
        assert_eq!((o.view_index(), o.poll_secs), (0, 5));
    }

    #[test]
    fn a_drive_has_no_sparkline() {
        let mut m = Monitor::new(Kind::Storage);
        m.opts.set_view_index(1);
        assert_eq!(m.effective_view(), MonitorView::Bar);
    }

    #[test]
    fn vertical_drives_stand_side_by_side_inside_the_popout() {
        let sh = Sh::default();
        sh.borrow_mut().volumes = ['C', 'D', 'E'].map(|letter| Volume { letter, total: 100, free: 26 }).into();
        let p = MonPanel { kind: Kind::Storage, sh, hover: None, vertical: true };
        let r = Rect::new(0.0, 0.0, p.width(), p.height());
        let cols: Vec<Rect> = (0..3).map(|i| p.volume_rect(r, i)).collect();
        assert!(cols.windows(2).all(|c| c[0].right() <= c[1].x && c[0].y == c[1].y));
        assert!(cols.iter().all(|c| c.x >= r.x && c.right() <= r.right() && c.bottom() <= r.bottom()));
        assert_eq!(p.hit(Pt { x: cols[2].cx(), y: cols[2].cy() }, r), Some(2));
    }

    #[test]
    fn per_core_binning_handles_any_core_count_without_panic() {
        for n in [1, 4, 16, 17, 20, 24, 32, 64] {
            let cores: Vec<f32> = (0..n).map(|i| i as f32).collect();
            let bars = cores.len().min(16);
            for i in 0..bars {
                let avg = core_bin_avg(&cores, i, bars);
                assert!(avg.is_finite() && avg >= 0.0, "n={n}, i={i}, avg={avg}");
            }
        }
    }

    /// `SUIDOCK_FRAMES=<dir> cargo test temperature_icon_snapshots -- --ignored`
    #[test]
    #[ignore]
    fn temperature_icon_snapshots() {
        let Some(dir) = std::env::var_os("SUIDOCK_FRAMES") else { return };
        let gpu = crate::render::Gpu::new(false).unwrap();
        let cfg = crate::config::Config::default();
        let env = crate::widgets::focus::test_env(&crate::theme::DARK, &cfg);
        let target = crate::dock::pulse::render_check::Target::new(&gpu, 1200, 128, 2.0);
        target.paint(&gpu, None, &|_| {
            let mut cv = Canvas::new(&gpu, 2.0);
            cv.fill_rect(Rect::new(0.0, 0.0, 600.0, 64.0), env.t.surface_solid);
            let mut x = 10.0;
            for (hardware, chosen) in [("developer_board", ""), ("hard_drive", ""), ("thermostat", ""), ("hard_drive", "local_fire_department"), ("", "mode_fan"), ("", "device_thermostat")] {
                let mut m = Monitor::new(Kind::Temperature);
                m.opts.temp_icon = chosen.into();
                m.temp_state = TempState::Ok;
                {
                    let mut s = m.sh.borrow_mut();
                    s.temp_c = Some(52.0);
                    s.temp_hardware = hardware;
                }
                m.text = m.display();
                let r = Rect::new(x, 8.0, m.width(&env, 300.0), env.bar - 8.0);
                cv.stroke_rrect(r, 8.0, env.t.line, 1.0);
                m.draw(&mut cv, r, &env);
                x = r.right() + 12.0;
            }
        });
        std::fs::write(std::path::Path::new(&dir).join("temp_1200x128.bgra"), target.pixels(&gpu)).unwrap();
        std::mem::forget(gpu);
    }

    /// `SUIDOCK_FRAMES=<dir> cargo test vertical_temperature_snapshots -- --ignored`
    #[test]
    #[ignore]
    fn vertical_temperature_snapshots() {
        let Some(dir) = std::env::var_os("SUIDOCK_FRAMES") else { return };
        let gpu = crate::render::Gpu::new(false).unwrap();
        let cfg = crate::config::Config::default();
        let env = crate::widgets::focus::test_env(&crate::theme::DARK, &cfg);
        let sample = |view: usize| {
            let mut m = Monitor::new(Kind::Temperature);
            m.opts.vertical = true;
            m.opts.set_view_index(view);
            m.temp_state = TempState::Ok;
            {
                let mut s = m.sh.borrow_mut();
                for c in [44.0, 51.0, 47.0, 63.0, 52.0] {
                    s.temp.push(c);
                }
                s.temp_c = Some(52.0);
                s.temp_hardware = "developer_board";
                s.temp_name = "NVIDIA GeForce RTX 4070".into();
            }
            m.text = m.display();
            m
        };
        let target = crate::dock::pulse::render_check::Target::new(&gpu, 800, 128, 2.0);
        target.paint(&gpu, None, &|_| {
            let mut cv = Canvas::new(&gpu, 2.0);
            cv.fill_rect(Rect::new(0.0, 0.0, 400.0, 64.0), env.t.surface_solid);
            let mut x = 10.0;
            // Value, sparkline, bar, ring, two-line.
            for view in [0, 1, 2, 4, 5] {
                let m = sample(view);
                let r = Rect::new(x, 8.0, m.width(&env, 300.0), env.bar - 8.0);
                cv.stroke_rrect(r, 8.0, env.t.line, 1.0);
                m.draw(&mut cv, r, &env);
                x = r.right() + 12.0;
            }
        });
        std::fs::write(std::path::Path::new(&dir).join("vtemp_800x128.bgra"), target.pixels(&gpu)).unwrap();
        let p = MonPanel { kind: Kind::Temperature, sh: sample(0).sh.clone(), hover: None, vertical: true };
        crate::widgets::focus::shoot(&gpu, "vtemp-panel", &p, &env);
        std::mem::forget(gpu);
    }

    #[test]
    fn the_temperature_icon_follows_the_hardware_unless_chosen() {
        assert_eq!(temp_symbol("", "hard_drive"), "hard_drive");
        assert_eq!(temp_symbol("bolt", "hard_drive"), "bolt");
        assert_eq!((temp_symbol("nope", ""), temp_symbol("", "developer_board")), ("thermostat", "developer_board"));
    }
}
