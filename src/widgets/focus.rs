//! Focus widgets: Pomodoro, Timer and Stopwatch. They show the one state in `service`, which
//! also ends what is due; ticks here only redraw.

mod popup;
pub mod service;
pub mod style;

use std::time::Duration;

use serde::{Deserialize, Serialize};

use self::service::{Cd, Countdown};
use super::{Btn, Env, Kind, MenuItem, Mods, Widget};
use crate::dock::panel;
use crate::render::{Canvas, Pt, Rect};
use crate::schedule::now_ms;
use crate::theme::{Tokens, C};

// ---------------------------------------------------------------- commands

/// A command from outside the dock (the Command Bar).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    /// Start one more timer with this duration.
    Timer(Duration),
    /// Start a focus round, unless one is already running.
    Focus,
    /// Remove every timer, or go back to the first focus round or a blank stopwatch.
    Reset,
    /// Start or pause the stopwatch.
    Toggle,
}

/// Carries `cmd` out for `kind` once the app state is free (UI thread).
pub fn send(kind: Kind, cmd: Cmd) {
    crate::app::defer(move || service::command(kind, cmd));
}

/// What a left click on the Timer or Pomodoro does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClickAction {
    #[default]
    StartPause,
    Popup,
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

// ------------------------------------------------------------------- pomodoro

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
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
    /// Length in milliseconds.
    fn full(self, p: &crate::config::Pomodoro) -> i64 {
        let m = match self {
            Phase::Focus => p.focus_min,
            Phase::Short => p.short_break_min,
            Phase::Long => p.long_break_min,
        };
        i64::from(m.max(1)) * 60_000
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

/// A completed Pomodoro focus block in minutes of the local day (`0..=1440`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub start: u16,
    pub end: u16,
}

/// The completed focus blocks of `date`, when that is the last day with any.
pub fn today_sessions(date: chrono::NaiveDate) -> Vec<Session> {
    service::read(|s| if s.today.count_on(date) > 0 { s.today.sessions.clone() } else { Vec::new() })
}

/// True while a Pomodoro focus countdown is actively running.
pub fn is_focusing() -> bool {
    service::is_focusing()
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
    pub click: ClickAction,
    /// Focus rounds to reach each day; 0 for none.
    pub daily_goal: u32,
    pub button: style::ButtonLook,
    pub time: style::TimeLook,
    pub tone: style::Tone,
    /// The time under the button instead of beside it.
    pub vertical: bool,
    /// A dot under the time for each round finished today.
    pub round_dots: bool,
}

impl Default for PomodoroOpts {
    fn default() -> Self {
        Self {
            auto_start_breaks: false,
            auto_start_focus: false,
            chime: true,
            show_time: true,
            bar_style: PomodoroBarStyle::None,
            click: ClickAction::StartPause,
            daily_goal: 0,
            button: style::ButtonLook::Ring,
            time: style::TimeLook::Mono,
            tone: style::Tone::Accent,
            vertical: false,
            round_dots: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimerOpts {
    pub click: ClickAction,
    pub show_time: bool,
    pub bar_style: PomodoroBarStyle,
    pub button: style::ButtonLook,
    pub time: style::TimeLook,
    pub tone: style::Tone,
    /// The time under the button instead of beside it.
    pub vertical: bool,
}

impl Default for TimerOpts {
    fn default() -> Self {
        Self {
            click: ClickAction::StartPause,
            show_time: true,
            bar_style: PomodoroBarStyle::None,
            button: style::ButtonLook::Ring,
            time: style::TimeLook::Mono,
            tone: style::Tone::Accent,
            vertical: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StopwatchOpts {
    pub click: ClickAction,
    pub show_time: bool,
    pub button: style::ButtonLook,
    pub time: style::TimeLook,
    pub tone: style::Tone,
    pub vertical: bool,
}

impl Default for StopwatchOpts {
    fn default() -> Self {
        Self {
            click: ClickAction::StartPause,
            show_time: true,
            button: style::ButtonLook::Icon,
            time: style::TimeLook::Mono,
            tone: style::Tone::Accent,
            vertical: false,
        }
    }
}

/// Counted while it exists: a round nobody can see does not start the next by itself.
pub struct Pomodoro;

impl Pomodoro {
    pub fn new() -> Self {
        service::SHOWN.set(service::SHOWN.get() + 1);
        Pomodoro
    }
}

impl Drop for Pomodoro {
    fn drop(&mut self) {
        // At exit the counter may be gone before the widget.
        let _ = service::SHOWN.try_with(|n| n.set(n.get().saturating_sub(1)));
    }
}

fn ceil_ms(ms: i64) -> u64 {
    ceil_secs(Duration::from_millis(ms.max(0) as u64))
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

/// Ring, shared with the popups. `frac` is the elapsed share.
#[allow(clippy::too_many_arguments)]
fn draw_ring(cv: &Canvas, cx: f32, cy: f32, d: f32, frac: f32, color: C, track: C, width: f32) {
    let rad = d / 2.0 - width / 2.0;
    cv.stroke_circle(cx, cy, rad, track, width);
    cv.arc(cx, cy, rad, 0.0, frac, color, width);
}

/// The vertical layout needs a bar tall enough for it.
fn stacks(vertical: bool, env: &Env) -> bool {
    vertical && env.bar >= style::VERTICAL_BAR
}

/// How wide a button with its time is.
fn face_width(env: &Env, look: style::TimeLook, stacked: bool, span: style::Span) -> f32 {
    if stacked {
        style::small_width(look, span).max(stacked_diameter(env)) + 12.0
    } else {
        ring_diameter(env) + style::time_width(look, env.bar, span) + 18.0
    }
}

/// Where the button goes: its center and size.
fn button_at(r: Rect, env: &Env, stacked: bool, show_time: bool) -> (f32, f32, f32) {
    let d = if stacked { stacked_diameter(env) } else { ring_diameter(env) };
    if stacked {
        (r.cx(), r.cy() - 8.0, d)
    } else if show_time {
        (r.x + 6.0 + d / 2.0, r.cy(), d)
    } else {
        (r.cx(), r.cy(), d)
    }
}

/// The progress indicator behind or under the button and time.
fn progress_bar(cv: &mut Canvas, r: Rect, style: PomodoroBarStyle, frac: f32, color: C, stacked: bool, t: &Tokens) {
    match style {
        PomodoroBarStyle::None => {}
        PomodoroBarStyle::CapsuleFill if frac > 0.0 => {
            let fill = Rect::new(r.x + 2.0, r.y + 4.0, ((r.w - 4.0) * frac).max(4.0), (r.h - 8.0).max(4.0));
            cv.fill_rrect(fill, crate::theme::RADIUS_MD, color.a(0.18));
        }
        PomodoroBarStyle::CapsuleFill => {}
        PomodoroBarStyle::SlimBar => {
            let track = Rect::new(r.x + 6.0, r.bottom() - if stacked { 3.0 } else { 5.0 }, (r.w - 12.0).max(4.0), 2.5);
            cv.fill_rrect(track, 1.25, t.surface3);
            if frac > 0.0 {
                cv.fill_rrect(Rect { w: (track.w * frac).max(3.0), ..track }, 1.25, color);
            }
        }
    }
}

/// The time's ink: a picked color, else the text color; dimmed when `dim`.
fn time_ink(tone: style::Tone, phase: Phase, dim: bool, t: &Tokens) -> C {
    match tone.forced(t, phase) {
        Some(c) if dim => c.a(0.72),
        Some(c) => c,
        None if dim => t.text2,
        None => t.text,
    }
}

/// The time beside or under a button centered on `(cx, cy)`, `d` across.
#[allow(clippy::too_many_arguments)]
fn draw_reading(cv: &mut Canvas, r: Rect, (cx, cy, d): (f32, f32, f32), stacked: bool, look: style::TimeLook, read: &style::Reading, tone: style::Tone, dots: usize, ink: C, t: &Tokens) {
    if stacked {
        style::draw_small_time(cv, look, Rect::new(r.x, cy + d / 2.0 + 1.0, r.w, 15.0), read, ink, t);
        return;
    }
    let tx = cx + d / 2.0 + 6.0;
    style::draw_time(cv, look, Rect::new(tx, r.y, r.right() - tx, r.h), read, Phase::Focus, tone, dots, ink, t);
}

impl Widget for Pomodoro {
    fn kind(&self) -> Kind {
        Kind::Pomodoro
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let opts = env.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id());
        if !opts.show_time {
            return super::icon_cell(env);
        }
        let p = &env.cfg.pomodoro;
        let full = service::read(|s| s.pomo.full(p));
        face_width(env, opts.time, stacks(opts.vertical, env), span_of(full))
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let p = &env.cfg.pomodoro;
        let opts = env.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id());
        let now = now_ms();
        let (core, n) = service::read(|s| (s.pomo.clone(), s.today.count_on(env.now.date_naive())));
        let full = core.full(p);
        let stacked = opts.show_time && stacks(opts.vertical, env);
        let (cx, cy, d) = button_at(r, env, stacked, opts.show_time);
        let color = opts.tone.color(t, core.phase);
        let idle = core.cd == Cd::Idle;
        let frac = core.cd.progress(full, now);
        progress_bar(cv, r, opts.bar_style, frac, color, stacked, t);
        let glyph = if stacked { d * 0.55 } else { ring_icon(env) };
        let name = if idle { "play_arrow" } else { core.phase.icon() };
        style::Button { look: opts.button, tone: opts.tone, phase: core.phase, idle, frac, name, filled: idle, d, glyph }.draw(cv, cx, cy, t);
        if !opts.show_time {
            return;
        }
        let secs = ceil_ms(core.cd.remaining(full, now));
        let tc = time_ink(opts.tone, core.phase, matches!(core.cd, Cd::Paused { .. }), t);
        let text = fmt_clock(secs);
        let label = if core.phase == Phase::Focus { "Focus" } else { "Break" };
        let read = style::Reading { text: &text, secs, span: span_of(full), label };
        if stacked {
            style::draw_small_time(cv, opts.time, Rect::new(r.x, cy + d / 2.0 + 1.0, r.w, 15.0), &read, tc, t);
            return;
        }
        let tx = cx + d / 2.0 + 6.0;
        let dots = if opts.round_dots { n as usize } else { 0 };
        style::draw_time(cv, opts.time, Rect::new(tx, r.y, r.right() - tx, r.h), &read, core.phase, opts.tone, dots, tc, t);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let p = &env.cfg.pomodoro;
        if mods.ctrl {
            service::pomo_reset();
        } else if mods.shift {
            service::pomo_skip_with(p);
        } else if env.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id()).click == ClickAction::Popup {
            panel::open(Kind::Pomodoro, Box::<popup::PomoPanel>::default());
        } else {
            service::pomo_toggle(p);
        }
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let p = &env.cfg.pomodoro;
        let opts = env.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id());
        let (core, n) = service::read(|s| (s.pomo.clone(), s.today.count_on(env.now.date_naive())));
        let left = fmt_clock(ceil_ms(core.cd.remaining(core.full(p), now_ms())));
        let (state, action) = match core.cd {
            Cd::Idle => (left, "click start"),
            Cd::Running { .. } => (format!("{left} left"), "click pause"),
            Cd::Paused { .. } => (format!("{left} left, paused"), "click resume"),
        };
        let action = if opts.click == ClickAction::Popup { "click for more" } else { action };
        Some(format!(
            "{} · {} · {} · Shift+click skip · Ctrl+click reset · {} focus round{} today",
            core.phase.name(),
            state,
            action,
            n,
            if n == 1 { "" } else { "s" }
        ))
    }

    fn notify(&mut self, n: &super::Note, _env: &Env) -> bool {
        service::changed(n) || (matches!(n, super::Note::Tick) && service::read(|s| s.pomo.cd.running()))
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        service::read(|s| s.pomo.cd.ms_to_next_second(now_ms()))
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o = env.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id());
        vec![MenuItem::new(1, "Focus and history", false), MenuItem::new(4, "Show remaining time", o.show_time)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == 1 {
            panel::open(Kind::Pomodoro, Box::<popup::PomoPanel>::default());
        }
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

/// The room a countdown of `full` milliseconds needs.
fn span_of(full: i64) -> style::Span {
    let hours = full >= 3_600_000;
    style::Span { chars: if hours { 7 } else { 5 }, hours }
}

/// The button above the time in the vertical layout.
fn stacked_diameter(env: &Env) -> f32 {
    (env.bar - 28.0).clamp(16.0, 26.0)
}

fn ring_diameter(env: &Env) -> f32 {
    let d = (env.bar - 12.0).max(20.0);
    d * super::graphic_zoom(env, d)
}

/// The glyph inside the ring; it goes on growing once the ring fills the bar.
fn ring_icon(env: &Env) -> f32 {
    let d = (env.bar - 12.0).max(20.0);
    (d * 0.5 * super::icon_zoom(env)).min(ring_diameter(env) * 0.7)
}

// ---------------------------------------------------------------------- timer

pub struct Timer;

const PULSE_MS: i64 = 3000;

impl Timer {
    pub fn new() -> Self {
        Timer
    }

    fn cfg_full(env: &Env) -> i64 {
        i64::from(env.cfg.timer_minutes.max(1)) * 60_000
    }
}

/// The timer the dock shows, and how many there are.
fn front() -> (Option<Countdown>, usize) {
    service::read(|s| (s.front().cloned(), s.timers.len()))
}

impl Widget for Timer {
    fn kind(&self) -> Kind {
        Kind::Timer
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let opts = env.cfg.opt::<TimerOpts>(Kind::Timer.id());
        if !opts.show_time {
            return super::icon_cell(env);
        }
        let full = front().0.map_or(Self::cfg_full(env), |t| t.full);
        face_width(env, opts.time, stacks(opts.vertical, env), span_of(full))
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let now = now_ms();
        let opts = env.cfg.opt::<TimerOpts>(Kind::Timer.id());
        let stacked = opts.show_time && stacks(opts.vertical, env);
        let at = button_at(r, env, stacked, opts.show_time);
        let (cx, cy, d) = at;
        let glyph = if stacked { d * 0.55 } else { ring_icon(env) };
        let (timer, _) = front();
        let full = timer.as_ref().map_or(Self::cfg_full(env), |t| t.full);
        if let Some(done) = timer.as_ref().and_then(|t| t.done) {
            let since = (now - done).max(0);
            let pulse = if since < PULSE_MS { 0.55 + 0.45 * (since as f32 / 1000.0 * std::f32::consts::TAU * 1.5).sin() } else { 1.0 };
            cv.stroke_circle(cx, cy, d / 2.0 - 1.5, t.warn.a(pulse), 3.0);
            cv.icon("notifications_active", cx, cy, glyph, t.warn, true);
            if opts.show_time {
                let read = style::Reading { text: &fmt_clock(0), secs: 0, span: span_of(full), label: "Done" };
                draw_reading(cv, r, at, stacked, opts.time, &read, opts.tone, 0, t.warn, t);
            }
            return;
        }
        let cd = timer.map_or(Cd::Idle, |t| t.cd);
        let frac = cd.progress(full, now);
        let color = opts.tone.color(t, Phase::Focus);
        progress_bar(cv, r, opts.bar_style, frac, color, stacked, t);
        style::Button { look: opts.button, tone: opts.tone, phase: Phase::Focus, idle: cd == Cd::Idle, frac, name: "hourglass_top", filled: false, d, glyph }.draw(cv, cx, cy, t);
        if !opts.show_time {
            return;
        }
        let secs = ceil_ms(cd.remaining(full, now));
        let paused = matches!(cd, Cd::Paused { .. });
        let read = style::Reading { text: &fmt_clock(secs), secs, span: span_of(full), label: if paused { "Paused" } else { "Timer" } };
        draw_reading(cv, r, at, stacked, opts.time, &read, opts.tone, 0, time_ink(opts.tone, Phase::Focus, !cd.running(), t), t);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let popup = env.cfg.opt::<TimerOpts>(Kind::Timer.id()).click == ClickAction::Popup;
        match front().0 {
            Some(t) if t.done.is_some() || mods.ctrl => service::remove(t.id),
            _ if popup => self.open(),
            // An alarm for a time of day cannot be paused.
            Some(t) if t.at_time => self.open(),
            Some(t) => service::toggle_timer(t.id),
            None if mods.ctrl => return false,
            None => {
                service::start_timer(Self::cfg_full(env), "", false);
            }
        }
        true
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, env: &Env) -> bool {
        if front().1 > 0 || delta == 0.0 {
            return false;
        }
        let m = (env.cfg.timer_minutes as i64 + if delta > 0.0 { 1 } else { -1 }).clamp(1, 600) as u32;
        if m != env.cfg.timer_minutes {
            crate::app::update_config(move |c| c.timer_minutes = m);
        }
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let now = now_ms();
        let popup = env.cfg.opt::<TimerOpts>(Kind::Timer.id()).click == ClickAction::Popup;
        let (timer, count) = front();
        let Some(t) = timer else {
            let click = if popup { "click for more" } else { "click start" };
            return Some(format!("Timer · {} · {click} · wheel adjust minutes", fmt_clock(ceil_ms(Self::cfg_full(env)))));
        };
        let left = fmt_clock(ceil_ms(t.cd.remaining(t.full, now)));
        let name = t.title();
        let mut s = match t.cd {
            _ if t.done.is_some() => format!("{name} done · click to dismiss"),
            Cd::Paused { .. } => format!("{name} · {left} left, paused · click {} · Ctrl+click reset", if popup { "for more" } else { "resume" }),
            _ => format!("{name} · {left} left · click {} · Ctrl+click reset", if popup || t.at_time { "for more" } else { "pause" }),
        };
        if count > 1 {
            s.push_str(&format!(" · {} more", count - 1));
        }
        Some(s)
    }

    fn notify(&mut self, n: &super::Note, _env: &Env) -> bool {
        service::changed(n) || matches!(n, super::Note::Tick)
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        front().0.and_then(|t| t.cd.ms_to_next_second(now_ms()))
    }

    fn animating(&self) -> bool {
        front().0.and_then(|t| t.done).is_some_and(|at| (0..PULSE_MS).contains(&(now_ms() - at)))
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o = env.cfg.opt::<TimerOpts>(Kind::Timer.id());
        vec![MenuItem::new(1, "All timers", false), MenuItem::new(4, "Show remaining time", o.show_time)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == 1 {
            self.open();
        }
        if id == 4 {
            crate::app::update_config(|c| {
                let mut o: TimerOpts = c.opt(Kind::Timer.id());
                o.show_time = !o.show_time;
                c.set_opt(Kind::Timer.id(), &o);
            });
        }
        false
    }
}

impl Timer {
    fn open(&self) {
        panel::open(Kind::Timer, Box::new(popup::TimerPanel::new()));
    }
}

// ------------------------------------------------------------------ stopwatch

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lap {
    n: u32,
    split_ms: u64,
    total_ms: u64,
}

const MAX_LAPS: usize = 50;

/// Milliseconds to the next tenth of a second of `elapsed`.
fn ms_to_tenth(elapsed: i64) -> u32 {
    100 - (elapsed.max(0) % 100) as u32
}

/// Appends a lap taken at `total_ms`, keeping only the newest `MAX_LAPS`.
fn push_lap(laps: &mut Vec<Lap>, total_ms: u64) {
    let (n, prev) = laps.last().map_or((1, 0), |l| (l.n + 1, l.total_ms));
    laps.push(Lap { n, split_ms: total_ms.saturating_sub(prev), total_ms });
    if laps.len() > MAX_LAPS {
        laps.remove(0);
    }
}

pub struct Stopwatch;

impl Stopwatch {
    pub fn new() -> Self {
        Stopwatch
    }
}

fn stopwatch_span(ms: u64) -> style::Span {
    let hours = ms >= 3_600_000;
    style::Span { chars: if hours { 9 } else { 7 }, hours }
}

impl Widget for Stopwatch {
    fn kind(&self) -> Kind {
        Kind::Stopwatch
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let opts = env.cfg.opt::<StopwatchOpts>(Kind::Stopwatch.id());
        let (blank, ms) = service::read(|s| (s.sw.blank(), s.sw.elapsed(now_ms())));
        if blank || !opts.show_time {
            return super::icon_cell(env);
        }
        let span = stopwatch_span(ms as u64);
        if stacks(opts.vertical, env) {
            face_width(env, opts.time, true, span)
        } else if opts.button == style::ButtonLook::Icon {
            env.icon + style::time_width(opts.time, env.bar, span) + 18.0
        } else {
            face_width(env, opts.time, false, span)
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let opts = env.cfg.opt::<StopwatchOpts>(Kind::Stopwatch.id());
        let (sw, laps) = service::read(|s| (s.sw, s.laps.len()));
        let blank = sw.blank();
        let bare = opts.button == style::ButtonLook::Icon;
        if blank && bare && opts.tone == style::Tone::Accent {
            cv.icon("avg_pace", r.cx(), r.cy(), env.icon, t.icon(), false);
            return;
        }
        let show_time = opts.show_time && !blank;
        let stacked = show_time && stacks(opts.vertical, env);
        let mut at = button_at(r, env, stacked, show_time);
        // The bare icon keeps to the size of its neighbors rather than the ring's.
        if bare && !stacked {
            at.2 = env.icon;
            if show_time {
                at.0 = r.x + 6.0 + env.icon / 2.0;
            }
        }
        let (cx, cy, d) = at;
        let glyph = if bare { d * if stacked { 0.7 } else { 0.63 } } else if stacked { d * 0.55 } else { ring_icon(env) };
        let ms = sw.elapsed(now_ms()) as u64;
        // The ring goes round once a minute.
        let frac = (ms % 60_000) as f32 / 60_000.0;
        style::Button { look: opts.button, tone: opts.tone, phase: Phase::Focus, idle: !sw.running(), frac, name: "avg_pace", filled: false, d, glyph }.draw(cv, cx, cy, t);
        if !show_time {
            return;
        }
        let label = match (sw.running(), laps) {
            (false, _) => "Paused".to_string(),
            (true, 0) => "Time".to_string(),
            (true, n) => format!("Lap {}", n + 1),
        };
        let text = fmt_stopwatch(ms);
        let read = style::Reading { text: &text, secs: ms / 1000, span: stopwatch_span(ms), label: &label };
        draw_reading(cv, r, at, stacked, opts.time, &read, opts.tone, 0, time_ink(opts.tone, Phase::Focus, !sw.running(), t), t);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        if mods.ctrl {
            service::sw_reset();
        } else if mods.shift {
            service::sw_lap();
        } else if env.cfg.opt::<StopwatchOpts>(Kind::Stopwatch.id()).click == ClickAction::Popup {
            panel::open(Kind::Stopwatch, Box::<popup::StopwatchPanel>::default());
        } else {
            service::sw_toggle();
        }
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let click = match env.cfg.opt::<StopwatchOpts>(Kind::Stopwatch.id()).click {
            ClickAction::Popup => "for more",
            ClickAction::StartPause => "start/pause",
        };
        service::read(|sw| {
            let ms = sw.sw.elapsed(now_ms()) as u64;
            let mut s = format!("Stopwatch · {} · click {click} · Shift+click lap · Ctrl+click reset", fmt_stopwatch(ms));
            for l in sw.laps.iter().rev().take(3) {
                s.push_str(&format!("\nLap {} · {} ({})", l.n, fmt_stopwatch(l.split_ms), fmt_stopwatch(l.total_ms)));
            }
            Some(s)
        })
    }

    fn notify(&mut self, n: &super::Note, _env: &Env) -> bool {
        service::changed(n) || (matches!(n, super::Note::Tick) && service::read(|s| s.sw.running()))
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        service::read(|s| s.sw.running().then(|| ms_to_tenth(s.sw.elapsed(now_ms()))))
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o = env.cfg.opt::<StopwatchOpts>(Kind::Stopwatch.id());
        vec![MenuItem::new(1, "Time and laps", false), MenuItem::new(4, "Show elapsed time", o.show_time)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == 1 {
            panel::open(Kind::Stopwatch, Box::<popup::StopwatchPanel>::default());
        }
        if id == 4 {
            crate::app::update_config(|c| {
                let mut o: StopwatchOpts = c.opt(Kind::Stopwatch.id());
                o.show_time = !o.show_time;
                c.set_opt(Kind::Stopwatch.id(), &o);
            });
        }
        false
    }
}

/// An environment for drawing in tests, on no window.
#[cfg(test)]
/// Draws a popup into the folder `SUIDOCK_FRAMES` as raw BGRA; does nothing without one.
pub fn shoot(gpu: &crate::render::Gpu, name: &str, p: &dyn crate::dock::panel::Panel, env: &Env) {
    let Some(dir) = std::env::var_os("SUIDOCK_FRAMES").map(std::path::PathBuf::from) else { return };
    let (w, h) = p.size(env);
    let (wp, hp) = ((w * 2.0) as u32, (h * 2.0) as u32);
    let target = crate::dock::pulse::render_check::Target::new(gpu, wp, hp, 2.0);
    target.paint(gpu, None, &|_| {
        let mut cv = Canvas::new(gpu, 2.0);
        cv.fill_rect(Rect::new(0.0, 0.0, w, h), env.t.surface_solid);
        p.draw(&mut cv, Rect::new(0.0, 0.0, w, h), env);
    });
    std::fs::write(dir.join(format!("{name}_{wp}x{hp}.bgra")), target.pixels(gpu)).unwrap();
}

#[cfg(test)]
pub fn test_env<'a>(t: &'a crate::theme::Tokens, cfg: &'a crate::config::Config) -> Env<'a> {
    let (hwnd, none) = (Default::default(), Default::default());
    Env { t, cfg, now: chrono::Local::now(), hwnd, scale: 2.0, bar: cfg.bar_height(), icon: cfg.icon_size(), edge: cfg.edge, monitor: none, window: none, primary: true, multi: false, dock: None }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut sw = service::SwCore::default();
        sw.toggle(0);
        assert_eq!((sw.elapsed(1234), ms_to_tenth(1234)), (1234, 66));
        sw.toggle(5_000);
        assert_eq!((sw.elapsed(500_000), sw.running()), (5_000, false));
        sw.toggle(500_000);
        assert_eq!(sw.elapsed(502_000), 7_000);
        assert_eq!(ceil_secs(Duration::from_millis(10_250)), 11);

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
    fn sessions_stay_inside_the_day() {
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
