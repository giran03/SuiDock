//! Focus widgets: Pomodoro, Timer and Stopwatch. All time math uses `Instant` deadlines (or
//! accumulated durations on pause), so ticks never accumulate drift.

use std::time::{Duration, Instant};

use chrono::Timelike;
use serde::{Deserialize, Serialize};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK;

use super::{Btn, Env, Kind, MenuItem, Mods, Widget};
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::theme::C;

fn beep() {
    unsafe {
        let _ = MessageBeep(MB_ICONASTERISK);
    }
}

// ---------------------------------------------------------------- commands

/// A command from outside the dock (the Command Bar), posted with `post_data` and tagged with
/// the widget it is for: `Kind::Timer`, `Kind::Pomodoro` or `Kind::Stopwatch`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    /// Start the timer with this duration (restarts a running one).
    Timer(Duration),
    /// Start a focus round, unless one is already running.
    Focus,
    /// Back to the first focus round, idle.
    Reset,
    /// Start or pause the stopwatch.
    Toggle,
}

/// Sends `cmd` to every `kind` widget on the dock (any thread).
pub fn send(kind: Kind, cmd: Cmd) {
    crate::events::post_data(kind, cmd);
}

/// The command in `n` meant for `kind`, if any.
fn cmd_for(n: &super::Note, kind: Kind) -> Option<Cmd> {
    match n {
        super::Note::Event(crate::events::Event::Data { kind: k, data }) if *k == kind => data.downcast_ref::<Cmd>().copied(),
        _ => None,
    }
}

// ---------------------------------------------------------------- formatting

/// Countdown text: "mm:ss", or "h:mm:ss" from one hour.
fn fmt_clock(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

/// Stopwatch text: "mm:ss.d", or "h:mm:ss.d" from one hour.
fn fmt_stopwatch(ms: u64) -> String {
    let s = ms / 1000;
    let d = ms % 1000 / 100;
    if s >= 3600 {
        format!("{}:{:02}:{:02}.{}", s / 3600, s / 60 % 60, s % 60, d)
    } else {
        format!("{:02}:{:02}.{}", s / 60, s % 60, d)
    }
}

/// Whole seconds shown for a remaining duration (rounded up).
fn ceil_secs(d: Duration) -> u64 {
    d.as_millis().div_ceil(1000) as u64
}

fn est_w(chars: usize, size: f32) -> f32 {
    chars as f32 * size * 0.6
}

// ------------------------------------------------------------------ countdown

/// Pause/resume-exact countdown state.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cd {
    Idle,
    Running { end: Instant },
    Paused { left: Duration },
}

impl Cd {
    fn remaining(&self, full: Duration, now: Instant) -> Duration {
        match *self {
            Cd::Idle => full,
            Cd::Running { end } => end.saturating_duration_since(now),
            Cd::Paused { left } => left,
        }
    }

    fn running(&self) -> bool {
        matches!(self, Cd::Running { .. })
    }

    /// Idle/Paused -> Running, Running -> Paused.
    fn toggle(&mut self, full: Duration, now: Instant) {
        *self = match *self {
            Cd::Idle => Cd::Running { end: now + full },
            Cd::Running { end } => Cd::Paused { left: end.saturating_duration_since(now) },
            Cd::Paused { left } => Cd::Running { end: now + left },
        };
    }

    fn finished(&self, now: Instant) -> bool {
        matches!(*self, Cd::Running { end } if now >= end)
    }

    /// Milliseconds to the next whole-second change of the display; None unless running.
    fn ms_to_next_second(&self, now: Instant) -> Option<u32> {
        let Cd::Running { end } = *self else { return None };
        let rem = end.saturating_duration_since(now);
        let sub = rem.subsec_millis();
        Some(if sub == 0 { if rem.is_zero() { 1 } else { 1000 } } else { sub })
    }

    /// Progress 0..1 (elapsed share of `full`).
    fn progress(&self, full: Duration, now: Instant) -> f32 {
        if full.is_zero() {
            return 0.0;
        }
        let left = self.remaining(full, now).as_secs_f32();
        (1.0 - left / full.as_secs_f32()).clamp(0.0, 1.0)
    }
}

// ------------------------------------------------------------------- pomodoro

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Focus,
    Short,
    Long,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Focus => "Focus",
            Phase::Short => "Short break",
            Phase::Long => "Long break",
        }
    }
    fn icon(self) -> &'static str {
        match self {
            Phase::Focus => "timer",
            Phase::Short => "coffee",
            Phase::Long => "self_improvement",
        }
    }
    fn full(self, p: &crate::config::Pomodoro) -> Duration {
        let m = match self {
            Phase::Focus => p.focus_min,
            Phase::Short => p.short_break_min,
            Phase::Long => p.long_break_min,
        };
        Duration::from_secs(m.max(1) as u64 * 60)
    }
}

/// Focus -> Short (x rounds-1) -> Long -> Focus. `round` is the 1-based focus round.
fn next_phase(phase: Phase, round: u32, rounds: u32) -> (Phase, u32) {
    match phase {
        Phase::Focus if round >= rounds.max(1) => (Phase::Long, round),
        Phase::Focus => (Phase::Short, round),
        Phase::Short => (Phase::Focus, round + 1),
        Phase::Long => (Phase::Focus, 1),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PomoCore {
    phase: Phase,
    round: u32,
    cd: Cd,
}

impl PomoCore {
    fn new() -> Self {
        PomoCore { phase: Phase::Focus, round: 1, cd: Cd::Idle }
    }

    fn full(&self, p: &crate::config::Pomodoro) -> Duration {
        self.phase.full(p)
    }

    fn toggle(&mut self, now: Instant, p: &crate::config::Pomodoro) {
        let full = self.full(p);
        self.cd.toggle(full, now);
    }

    /// Moves to the next phase keeping the running/paused/idle mode.
    fn skip(&mut self, now: Instant, p: &crate::config::Pomodoro) {
        let (ph, r) = next_phase(self.phase, self.round, p.rounds_before_long);
        self.phase = ph;
        self.round = r;
        let full = ph.full(p);
        self.cd = match self.cd {
            Cd::Idle => Cd::Idle,
            Cd::Running { .. } => Cd::Running { end: now + full },
            Cd::Paused { .. } => Cd::Paused { left: full },
        };
    }

    fn reset(&mut self) {
        *self = PomoCore::new();
    }

    /// Rolls into the next phase (running) when the current one ended; returns the phase
    /// that just finished.
    fn update(&mut self, now: Instant, p: &crate::config::Pomodoro) -> Option<Phase> {
        let Cd::Running { end } = self.cd else { return None };
        if now < end {
            return None;
        }
        let done = self.phase;
        let (ph, r) = next_phase(self.phase, self.round, p.rounds_before_long);
        self.phase = ph;
        self.round = r;
        let full = ph.full(p);
        let mut next_end = end + full;
        if next_end <= now {
            next_end = now + full;
        }
        self.cd = Cd::Running { end: next_end };
        Some(done)
    }
}

/// A completed Pomodoro focus block in minutes of the local day (`0..=1440`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub start: u16,
    pub end: u16,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
struct Today {
    date: String,
    count: u32,
    sessions: Vec<Session>,
}

/// Reads today's completed focus blocks for `date` from `pomodoro.json`.
pub fn today_sessions(date: chrono::NaiveDate) -> Vec<Session> {
    let today: Today = crate::store::load("pomodoro.json");
    if today.date == date.format("%Y-%m-%d").to_string() { today.sessions } else { Vec::new() }
}

thread_local! {
    static FOCUSING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// True while a Pomodoro focus countdown is actively running.
pub fn is_focusing() -> bool {
    FOCUSING.with(std::cell::Cell::get)
}

fn set_focusing(on: bool) {
    let changed = FOCUSING.with(|f| f.replace(on) != on);
    if changed {
        crate::app::redraw();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PomodoroBarStyle {
    #[default]
    None,
    SlimBar,
    CapsuleFill,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PomodoroOpts {
    pub auto_start_breaks: bool,
    pub auto_start_focus: bool,
    pub chime: bool,
    pub show_time: bool,
    pub bar_style: PomodoroBarStyle,
}

impl Default for PomodoroOpts {
    fn default() -> Self {
        Self {
            auto_start_breaks: false,
            auto_start_focus: false,
            chime: true,
            show_time: true,
            bar_style: PomodoroBarStyle::None,
        }
    }
}

pub struct Pomodoro {
    core: PomoCore,
    today: Today,
    focus_start: Option<u16>,
}

impl Pomodoro {
    pub fn new() -> Self {
        Pomodoro { core: PomoCore::new(), today: crate::store::load("pomodoro.json"), focus_start: None }
    }

    fn count(&self, date: &str) -> u32 {
        if self.today.date == date { self.today.count } else { 0 }
    }

    fn sync_focusing(&self) {
        set_focusing(self.core.phase == Phase::Focus && self.core.cd.running());
    }

    fn command(&mut self, cmd: Cmd, env: &Env) -> bool {
        match cmd {
            Cmd::Focus if !(self.core.phase == Phase::Focus && self.core.cd.running()) => {
                self.core.reset();
                self.core.toggle(Instant::now(), &env.cfg.pomodoro);
                self.focus_start = Some(now_min(env));
            }
            Cmd::Reset => {
                self.core.reset();
                self.focus_start = None;
            }
            _ => return false,
        }
        self.sync_focusing();
        true
    }
}

impl Drop for Pomodoro {
    fn drop(&mut self) {
        set_focusing(false);
    }
}

fn today_str(env: &Env) -> String {
    env.now.format("%Y-%m-%d").to_string()
}

fn now_min(env: &Env) -> u16 {
    (env.now.hour() * 60 + env.now.minute()).min(1440) as u16
}

fn clamp_session(start: Option<u16>, end: u16, focus_min: u32) -> Session {
    let end = end.min(1440);
    let mut s = start.unwrap_or_else(|| end.saturating_sub(focus_min.min(1440) as u16));
    if end < s {
        // Rolled past midnight: keep today's portion starting at 00:00.
        s = 0;
    }
    let end = end.max((s + 1).min(1440));
    let s = s.min(end.saturating_sub(1));
    Session { start: s, end }
}

/// Ring + glyph, shared by the countdown widgets. `frac` is the elapsed share.
#[allow(clippy::too_many_arguments)]
fn draw_ring(cv: &Canvas, cx: f32, cy: f32, d: f32, frac: f32, color: C, track: C, width: f32) {
    let rad = d / 2.0 - width / 2.0;
    cv.stroke_circle(cx, cy, rad, track, width);
    cv.arc(cx, cy, rad, 0.0, frac, color, width);
}

impl Widget for Pomodoro {
    fn kind(&self) -> Kind {
        Kind::Pomodoro
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        if !env.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id()).show_time {
            return super::icon_cell(env);
        }
        ring_diameter(env) + est_w(5, 12.5) + 18.0
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let p = &env.cfg.pomodoro;
        let opts = env.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id());
        let now = Instant::now();
        let full = self.core.full(p);
        let d = ring_diameter(env);
        let (cx, cy) = if opts.show_time { (r.x + 6.0 + d / 2.0, r.cy()) } else { (r.cx(), r.cy()) };
        let color = if self.core.phase == Phase::Focus { t.accent } else { t.ok };
        let idle = self.core.cd == Cd::Idle;
        let frac = self.core.cd.progress(full, now);
        match opts.bar_style {
            PomodoroBarStyle::None => {}
            PomodoroBarStyle::CapsuleFill if frac > 0.0 => {
                let fill = Rect::new(r.x + 2.0, r.y + 4.0, ((r.w - 4.0) * frac).max(4.0), (r.h - 8.0).max(4.0));
                cv.fill_rrect(fill, crate::theme::RADIUS_MD, color.a(0.18));
            }
            PomodoroBarStyle::CapsuleFill => {}
            PomodoroBarStyle::SlimBar => {
                let track = Rect::new(r.x + 6.0, r.bottom() - 5.0, (r.w - 12.0).max(4.0), 2.5);
                cv.fill_rrect(track, 1.25, t.surface3);
                if frac > 0.0 {
                    cv.fill_rrect(Rect { w: (track.w * frac).max(3.0), ..track }, 1.25, color);
                }
            }
        }
        draw_ring(cv, cx, cy, d, frac, color, t.line_strong, 2.5);
        if idle {
            cv.icon("play_arrow", cx, cy, d * 0.5, t.text2, true);
        } else {
            cv.icon(self.core.phase.icon(), cx, cy, d * 0.5, color, false);
        }
        if !opts.show_time {
            return;
        }
        let secs = ceil_secs(self.core.cd.remaining(full, now));
        let tc = if matches!(self.core.cd, Cd::Paused { .. }) { t.text2 } else { t.text };
        let tx = Rect::new(cx + d / 2.0 + 6.0, r.y, r.right() - (cx + d / 2.0 + 6.0), r.h);
        let n = self.count(&today_str(env));
        if n > 0 {
            cv.text_font(&fmt_clock(secs), Rect::new(tx.x, r.cy() - 14.0, tx.w, 16.0), Font::Mono, 12.5, 600, tc, Align::Leading);
            let shown = n.min(8);
            for i in 0..shown {
                cv.fill_circle(tx.x + 2.0 + i as f32 * 6.0, r.cy() + 9.0, 2.0, t.accent);
            }
        } else {
            cv.text_font(&fmt_clock(secs), tx, Font::Mono, 12.5, 600, tc, Align::Leading);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let (now, p) = (Instant::now(), &env.cfg.pomodoro);
        if mods.ctrl {
            self.core.reset();
            self.focus_start = None;
        } else if mods.shift {
            self.core.skip(now, p);
            self.focus_start = (self.core.phase == Phase::Focus && self.core.cd.running()).then(|| now_min(env));
        } else {
            let was_idle = self.core.cd == Cd::Idle;
            self.core.toggle(now, p);
            if was_idle && self.core.phase == Phase::Focus && self.core.cd.running() {
                self.focus_start = Some(now_min(env));
            }
        }
        self.sync_focusing();
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let now = Instant::now();
        let p = &env.cfg.pomodoro;
        let left = fmt_clock(ceil_secs(self.core.cd.remaining(self.core.full(p), now)));
        let (state, action) = match self.core.cd {
            Cd::Idle => (left, "click start"),
            Cd::Running { .. } => (format!("{left} left"), "click pause"),
            Cd::Paused { .. } => (format!("{left} left, paused"), "click resume"),
        };
        let n = self.count(&today_str(env));
        Some(format!(
            "{} · {} · {} · Shift+click skip · Ctrl+click reset · {} focus round{} today",
            self.core.phase.name(),
            state,
            action,
            n,
            if n == 1 { "" } else { "s" }
        ))
    }

    fn notify(&mut self, n: &super::Note, env: &Env) -> bool {
        if let Some(cmd) = cmd_for(n, Kind::Pomodoro) {
            return self.command(cmd, env);
        }
        if !matches!(n, super::Note::Tick) || !self.core.cd.running() {
            return false;
        }
        if let Some(done) = self.core.update(Instant::now(), &env.cfg.pomodoro) {
            let opts = env.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id());
            if opts.chime {
                beep();
            }
            let cur = now_min(env);
            if done == Phase::Focus {
                let date = today_str(env);
                if self.today.date != date {
                    self.today = Today { date, count: 0, sessions: Vec::new() };
                }
                self.today.count += 1;
                self.today.sessions.push(clamp_session(self.focus_start.take(), cur, env.cfg.pomodoro.focus_min));
                crate::store::save("pomodoro.json", &self.today);
                crate::events::post_data(Kind::Timeline, ());
            }
            let auto = if self.core.phase == Phase::Focus { opts.auto_start_focus } else { opts.auto_start_breaks };
            if !auto {
                self.core.cd = Cd::Idle;
            }
            self.focus_start = (self.core.phase == Phase::Focus && self.core.cd.running()).then_some(cur);
            self.sync_focusing();
        }
        true
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        self.core.cd.ms_to_next_second(Instant::now())
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o = env.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id());
        vec![MenuItem::new(4, "Show remaining time", o.show_time)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == 4 {
            crate::app::update_config(|c| {
                let mut o: PomodoroOpts = c.opt(Kind::Pomodoro.id());
                o.show_time = !o.show_time;
                c.set_opt(Kind::Pomodoro.id(), &o);
            });
        }
        false
    }
}

fn ring_diameter(env: &Env) -> f32 {
    (env.bar - 12.0).max(20.0)
}

// ---------------------------------------------------------------------- timer

pub struct Timer {
    cd: Cd,
    /// Set when the countdown reached zero; cleared by a click.
    done_at: Option<Instant>,
    /// Duration the running countdown was started with.
    full: Duration,
}

const PULSE: Duration = Duration::from_secs(3);

impl Timer {
    pub fn new() -> Self {
        Timer { cd: Cd::Idle, done_at: None, full: Duration::from_secs(600) }
    }

    fn cfg_full(env: &Env) -> Duration {
        Duration::from_secs(env.cfg.timer_minutes.max(1) as u64 * 60)
    }

    /// Duration displayed: the configured one while idle, the started one otherwise.
    fn full_for(&self, env: &Env) -> Duration {
        if self.cd == Cd::Idle { Self::cfg_full(env) } else { self.full }
    }
}

impl Widget for Timer {
    fn kind(&self) -> Kind {
        Kind::Timer
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let chars = if self.full_for(env) >= Duration::from_secs(3600) { 7 } else { 5 };
        ring_diameter(env) + est_w(chars, 12.5) + 18.0
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let now = Instant::now();
        let full = self.full_for(env);
        let d = ring_diameter(env);
        let (cx, cy) = (r.x + 6.0 + d / 2.0, r.cy());
        let rem = self.cd.remaining(full, now);
        if let Some(at) = self.done_at {
            let pulse = if at.elapsed() < PULSE {
                0.55 + 0.45 * (at.elapsed().as_secs_f32() * std::f32::consts::TAU * 1.5).sin()
            } else {
                1.0
            };
            cv.stroke_circle(cx, cy, d / 2.0 - 1.5, t.warn.a(pulse), 3.0);
            cv.icon("notifications_active", cx, cy, d * 0.5, t.warn, true);
            cv.text_font(&fmt_clock(0), Rect::new(cx + d / 2.0 + 6.0, r.y, r.w, r.h), Font::Mono, 12.5, 600, t.warn, Align::Leading);
            return;
        }
        draw_ring(cv, cx, cy, d, self.cd.progress(full, now), t.accent, t.line_strong, 2.5);
        let paused = matches!(self.cd, Cd::Paused { .. });
        let icon_color = if self.cd == Cd::Idle { t.text2 } else { t.accent };
        cv.icon("hourglass_top", cx, cy, d * 0.5, icon_color, false);
        let tc = if paused || self.cd == Cd::Idle { t.text2 } else { t.text };
        let tx = cx + d / 2.0 + 6.0;
        cv.text_font(&fmt_clock(ceil_secs(rem)), Rect::new(tx, r.y, r.right() - tx, r.h), Font::Mono, 12.5, 600, tc, Align::Leading);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        if self.done_at.take().is_some() {
            return true;
        }
        if mods.ctrl {
            self.cd = Cd::Idle;
        } else {
            if self.cd == Cd::Idle {
                self.full = Self::cfg_full(env);
            }
            self.cd.toggle(self.full, Instant::now());
        }
        true
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, env: &Env) -> bool {
        if self.cd != Cd::Idle || self.done_at.is_some() || delta == 0.0 {
            return false;
        }
        let m = (env.cfg.timer_minutes as i64 + if delta > 0.0 { 1 } else { -1 }).clamp(1, 600) as u32;
        if m != env.cfg.timer_minutes {
            crate::app::update_config(move |c| c.timer_minutes = m);
        }
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let full = self.full_for(env);
        let left = fmt_clock(ceil_secs(self.cd.remaining(full, Instant::now())));
        Some(if self.done_at.is_some() {
            "Timer done · click to dismiss".to_string()
        } else {
            match self.cd {
                Cd::Idle => format!("Timer · {left} · click start · wheel adjust minutes"),
                Cd::Running { .. } => format!("Timer · {left} left · click pause · Ctrl+click reset"),
                Cd::Paused { .. } => format!("Timer · {left} left, paused · click resume · Ctrl+click reset"),
            }
        })
    }

    fn notify(&mut self, n: &super::Note, _env: &Env) -> bool {
        match cmd_for(n, Kind::Timer) {
            Some(Cmd::Timer(d)) if !d.is_zero() => {
                self.done_at = None;
                self.full = d;
                self.cd = Cd::Running { end: Instant::now() + d };
                return true;
            }
            Some(Cmd::Reset) => {
                self.done_at = None;
                self.cd = Cd::Idle;
                return true;
            }
            _ => {}
        }
        if !matches!(n, super::Note::Tick) {
            return false;
        }
        if self.cd.finished(Instant::now()) {
            self.cd = Cd::Idle;
            self.done_at = Some(Instant::now());
            beep();
        }
        true
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        self.cd.ms_to_next_second(Instant::now())
    }

    fn animating(&self) -> bool {
        self.done_at.is_some_and(|t| t.elapsed() < PULSE)
    }
}

// ------------------------------------------------------------------ stopwatch

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Lap {
    n: u32,
    split_ms: u64,
    total_ms: u64,
}

const MAX_LAPS: usize = 50;

#[derive(Clone, Debug, Default)]
struct SwCore {
    acc: Duration,
    since: Option<Instant>,
}

impl SwCore {
    fn elapsed(&self, now: Instant) -> Duration {
        self.acc + self.since.map_or(Duration::ZERO, |s| now.saturating_duration_since(s))
    }
    fn toggle(&mut self, now: Instant) {
        match self.since.take() {
            Some(s) => self.acc += now.saturating_duration_since(s),
            None => self.since = Some(now),
        }
    }
    fn running(&self) -> bool {
        self.since.is_some()
    }
    /// Milliseconds to the next tenth of a second of the elapsed time.
    fn ms_to_tenth(&self, now: Instant) -> Option<u32> {
        self.running().then(|| 100 - (self.elapsed(now).as_millis() % 100) as u32)
    }
}

/// Appends a lap taken at `total_ms`, keeping only the newest `MAX_LAPS`.
fn push_lap(laps: &mut Vec<Lap>, total_ms: u64) {
    let (n, prev) = laps.last().map_or((1, 0), |l| (l.n + 1, l.total_ms));
    laps.push(Lap { n, split_ms: total_ms.saturating_sub(prev), total_ms });
    if laps.len() > MAX_LAPS {
        laps.remove(0);
    }
}

pub struct Stopwatch {
    core: SwCore,
    laps: Vec<Lap>,
}

impl Stopwatch {
    pub fn new() -> Self {
        let mut laps: Vec<Lap> = crate::store::load("laps.json");
        if laps.len() > MAX_LAPS {
            laps.drain(..laps.len() - MAX_LAPS);
        }
        Stopwatch { core: SwCore::default(), laps }
    }

    fn blank(&self) -> bool {
        !self.core.running() && self.core.acc.is_zero()
    }

    fn start_pause(&mut self, now: Instant) {
        if self.blank() {
            self.laps.clear();
        }
        self.core.toggle(now);
    }

    fn reset(&mut self) {
        self.core = SwCore::default();
        self.laps.clear();
        crate::store::save("laps.json", &self.laps);
    }
}

impl Widget for Stopwatch {
    fn kind(&self) -> Kind {
        Kind::Stopwatch
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let icon = super::icon_cell(env);
        if self.blank() {
            return icon;
        }
        let chars = if self.core.elapsed(Instant::now()) >= Duration::from_secs(3600) { 9 } else { 7 };
        icon - 4.0 + est_w(chars, 12.5) + 10.0
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        if self.blank() {
            cv.icon("avg_pace", r.cx(), r.cy(), env.icon, t.text, false);
            return;
        }
        let ix = r.x + 4.0 + env.icon / 2.0;
        let color = if self.core.running() { t.accent } else { t.text2 };
        cv.icon("avg_pace", ix, r.cy(), env.icon * 0.85, color, false);
        let ms = self.core.elapsed(Instant::now()).as_millis() as u64;
        let tx = ix + env.icon * 0.5 + 4.0;
        cv.text_font(&fmt_stopwatch(ms), Rect::new(tx, r.y, r.right() - tx, r.h), Font::Mono, 12.5, 600, if self.core.running() { t.text } else { t.text2 }, Align::Leading);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, mods: Mods, _env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let now = Instant::now();
        if mods.ctrl {
            self.reset();
        } else if mods.shift {
            if self.blank() {
                return false;
            }
            push_lap(&mut self.laps, self.core.elapsed(now).as_millis() as u64);
            crate::store::save("laps.json", &self.laps);
        } else {
            self.start_pause(now);
        }
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let ms = self.core.elapsed(Instant::now()).as_millis() as u64;
        let mut s = format!("Stopwatch · {} · click start/pause · Shift+click lap · Ctrl+click reset", fmt_stopwatch(ms));
        for l in self.laps.iter().rev().take(3) {
            s.push_str(&format!("\nLap {} · {} ({})", l.n, fmt_stopwatch(l.split_ms), fmt_stopwatch(l.total_ms)));
        }
        Some(s)
    }

    fn notify(&mut self, n: &super::Note, _env: &Env) -> bool {
        match cmd_for(n, Kind::Stopwatch) {
            Some(Cmd::Toggle) => {
                self.start_pause(Instant::now());
                true
            }
            Some(Cmd::Reset) => {
                self.reset();
                true
            }
            _ => matches!(n, super::Note::Tick) && self.core.running(),
        }
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        self.core.ms_to_tenth(Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> crate::config::Pomodoro {
        crate::config::Pomodoro { focus_min: 25, short_break_min: 5, long_break_min: 15, rounds_before_long: 3 }
    }
    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn phase_sequence() {
        let mut ph = (Phase::Focus, 1);
        let mut seen = vec![ph.0];
        for _ in 0..6 {
            ph = next_phase(ph.0, ph.1, 3);
            seen.push(ph.0);
        }
        use Phase::*;
        assert_eq!(seen, vec![Focus, Short, Focus, Short, Focus, Long, Focus]);
        assert_eq!(next_phase(Long, 3, 3), (Focus, 1));
        assert_eq!(next_phase(Focus, 1, 1), (Long, 1));
    }

    #[test]
    fn pause_resume_is_exact() {
        let t0 = Instant::now();
        let mut cd = Cd::Idle;
        cd.toggle(secs(600), t0);
        assert_eq!(cd.remaining(secs(600), t0 + secs(100)), secs(500));
        cd.toggle(secs(600), t0 + secs(100));
        // Paused for an hour: nothing is lost.
        assert_eq!(cd.remaining(secs(600), t0 + secs(3700)), secs(500));
        cd.toggle(secs(600), t0 + secs(3700));
        assert_eq!(cd.remaining(secs(600), t0 + secs(3800)), secs(400));
        assert!(!cd.finished(t0 + secs(4199)));
        assert!(cd.finished(t0 + secs(4200)));
    }

    #[test]
    fn tick_boundaries() {
        let t0 = Instant::now();
        let cd = Cd::Running { end: t0 + Duration::from_millis(10_250) };
        assert_eq!(cd.ms_to_next_second(t0), Some(250));
        let cd = Cd::Running { end: t0 + secs(10) };
        assert_eq!(cd.ms_to_next_second(t0), Some(1000));
        assert_eq!(Cd::Idle.ms_to_next_second(t0), None);
        assert_eq!(Cd::Paused { left: secs(5) }.ms_to_next_second(t0), None);
        assert_eq!(ceil_secs(Duration::from_millis(10_250)), 11);
        assert_eq!(ceil_secs(secs(10)), 10);
    }

    #[test]
    fn pomodoro_rolls_and_skips() {
        let p = cfg();
        let t0 = Instant::now();
        let mut c = PomoCore::new();
        assert_eq!(c.update(t0, &p), None);
        c.toggle(t0, &p);
        assert_eq!(c.update(t0 + secs(1499), &p), None);
        assert_eq!(c.update(t0 + secs(1500), &p), Some(Phase::Focus));
        assert_eq!(c.phase, Phase::Short);
        // Next phase starts at the old deadline, no drift.
        assert_eq!(c.cd, Cd::Running { end: t0 + secs(1500 + 300) });
        c.skip(t0 + secs(1600), &p);
        assert_eq!((c.phase, c.round), (Phase::Focus, 2));
        assert_eq!(c.cd, Cd::Running { end: t0 + secs(1600 + 1500) });
        c.toggle(t0 + secs(1700), &p);
        assert_eq!(c.cd, Cd::Paused { left: secs(1400) });
        c.skip(t0 + secs(1700), &p);
        assert_eq!(c.cd, Cd::Paused { left: secs(300) });
        c.reset();
        assert_eq!(c, PomoCore::new());
    }

    #[test]
    fn overdue_phase_restarts_from_now() {
        let p = cfg();
        let t0 = Instant::now();
        let mut c = PomoCore::new();
        c.toggle(t0, &p);
        let late = t0 + secs(10_000);
        assert_eq!(c.update(late, &p), Some(Phase::Focus));
        assert_eq!(c.cd, Cd::Running { end: late + secs(300) });
    }

    #[test]
    fn clock_formats() {
        assert_eq!(fmt_clock(0), "00:00");
        assert_eq!(fmt_clock(754), "12:34");
        assert_eq!(fmt_clock(3600), "1:00:00");
        assert_eq!(fmt_clock(3 * 3600 + 5 * 60 + 9), "3:05:09");
        assert_eq!(fmt_stopwatch(0), "00:00.0");
        assert_eq!(fmt_stopwatch(61_234), "01:01.2");
        assert_eq!(fmt_stopwatch(3_600_999), "1:00:00.9");
    }

    #[test]
    fn stopwatch_math_and_laps() {
        let t0 = Instant::now();
        let mut sw = SwCore::default();
        sw.toggle(t0);
        assert_eq!(sw.ms_to_tenth(t0 + Duration::from_millis(1234)), Some(66));
        sw.toggle(t0 + secs(5));
        assert_eq!(sw.elapsed(t0 + secs(500)), secs(5));
        assert_eq!(sw.ms_to_tenth(t0), None);
        sw.toggle(t0 + secs(500));
        assert_eq!(sw.elapsed(t0 + secs(502)), secs(7));

        let mut laps = Vec::new();
        push_lap(&mut laps, 5_000);
        push_lap(&mut laps, 12_500);
        assert_eq!((laps[1].n, laps[1].split_ms, laps[1].total_ms), (2, 7_500, 12_500));
        for i in 0..60 {
            push_lap(&mut laps, 20_000 + i * 1000);
        }
        assert_eq!(laps.len(), MAX_LAPS);
        assert_eq!(laps.last().unwrap().n, 62);
    }

    #[test]
    fn today_sessions_compat_and_clamp() {
        let old: Today = serde_json::from_str(r#"{"date":"2026-11-25","count":2}"#).unwrap();
        assert_eq!(old.count, 2);
        assert!(old.sessions.is_empty());

        let mut t = Today { date: "2026-11-25".into(), count: 1, sessions: vec![Session { start: 540, end: 565 }] };
        let back: Today = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back, t);
        t.sessions.clear();

        assert_eq!(clamp_session(Some(600), 625, 25), Session { start: 600, end: 625 });
        assert_eq!(clamp_session(None, 625, 25), Session { start: 600, end: 625 });
        assert_eq!(clamp_session(Some(1430), 10, 25), Session { start: 0, end: 10 });
        assert_eq!(clamp_session(Some(600), 600, 25), Session { start: 600, end: 601 });
        assert_eq!(clamp_session(Some(1440), 1440, 25), Session { start: 1439, end: 1440 });
    }

    #[test]
    fn pomodoro_opts_defaults_and_serde() {
        let def = PomodoroOpts::default();
        assert!(!def.auto_start_breaks && !def.auto_start_focus && def.chime && def.show_time);

        let partial: PomodoroOpts = serde_json::from_str(r#"{"auto_start_breaks":true}"#).unwrap();
        assert!(partial.auto_start_breaks && !partial.auto_start_focus && partial.chime && partial.show_time);

        let custom = PomodoroOpts { auto_start_breaks: true, auto_start_focus: true, chime: false, show_time: false, ..PomodoroOpts::default() };
        let back: PomodoroOpts = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }
}
