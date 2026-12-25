//! The popups of the Timer, Pomodoro and Stopwatch widgets. They hold no time of their own:
//! everything is read from `service`.

use std::time::Duration;

use super::service::{self, Cd, Countdown, State};
use super::{ceil_secs, draw_ring, fmt_clock, fmt_stopwatch, Phase, PomodoroOpts};
use crate::dock::panel::{Panel, Reply};
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::schedule::now_ms;
use crate::theme;
use crate::widgets::{ui, Btn, Env, Kind, Mods, Note};

const W: f32 = 320.0;
const GAP: f32 = 8.0;
const FIELD_H: f32 = 34.0;
const CHIP_H: f32 = 28.0;
const ROW: f32 = 52.0;
const MAX_VIEW: f32 = ROW * 5.0;
const MIN: i64 = 60_000;

const VK_RETURN: u16 = 0x0D;
const VK_SPACE: u16 = 0x20;
const VK_ESCAPE: u16 = 0x1B;

fn clock(ms: i64) -> String {
    fmt_clock(ceil_secs(Duration::from_millis(ms.max(0) as u64)))
}

/// `n` equal cells across `r`.
fn cells(r: Rect, n: usize) -> impl Iterator<Item = Rect> {
    let w = (r.w - GAP * (n as f32 - 1.0)) / n as f32;
    (0..n).map(move |i| Rect::new(r.x + i as f32 * (w + GAP), r.y, w, r.h))
}

fn on_copy(vk: u16, mods: Mods, f: &ui::TextField) -> bool {
    if mods.ctrl && vk == u16::from(b'C') {
        if let Some(s) = f.selection() {
            ui::copy_text(&f.text[s]);
        }
        return true;
    }
    false
}

// ------------------------------------------------------------------- timer

const QUICK: [i64; 6] = [1, 5, 10, 15, 25, 45];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimerHit {
    Quick(usize),
    Field,
    Start,
    Toggle(u64),
    More(u64),
    Repeat(u64),
    Remove(u64),
}

pub struct TimerPanel {
    field: ui::TextField,
    /// Said under the field when the line was not understood.
    problem: Option<&'static str>,
    hover: Option<TimerHit>,
    scroll: ui::Scroll,
}

struct TimerGeo {
    quick: Rect,
    field: Rect,
    start: Rect,
    note: Rect,
    view: Rect,
}

impl TimerPanel {
    pub fn new() -> Self {
        let mut field = ui::TextField::new(false);
        field.max_len = 80;
        TimerPanel { field, problem: None, hover: None, scroll: ui::Scroll::default() }
    }

    fn view_h() -> f32 {
        let n = service::read(|s| s.timers.len());
        if n == 0 { 40.0 } else { (n as f32 * ROW).min(MAX_VIEW) }
    }

    fn geo(r: Rect) -> TimerGeo {
        let (x, w) = (r.x + ui::PAD, r.w - 2.0 * ui::PAD);
        let quick = Rect::new(x, r.y + ui::PAD + 28.0, w, CHIP_H);
        let field = Rect::new(x, quick.bottom() + GAP, w - 72.0 - GAP, FIELD_H);
        let start = Rect::new(field.right() + GAP, field.y, 72.0, FIELD_H);
        let note = Rect::new(x + 2.0, field.bottom() + 4.0, w, 18.0);
        let view = Rect::new(x, note.bottom() + 6.0, w, Self::view_h());
        TimerGeo { quick, field, start, note, view }
    }

    fn row(&self, view: Rect, i: usize) -> Rect {
        Rect::new(view.x, view.y - self.scroll.offset + i as f32 * ROW, view.w, ROW)
    }

    /// The buttons at the right end of a timer's row, left to right.
    fn buttons(t: &Countdown, row: Rect) -> Vec<(TimerHit, Rect, &'static str, &'static str)> {
        let mut out = Vec::new();
        if t.done.is_none() {
            if !t.at_time {
                let running = t.cd.running();
                out.push((TimerHit::Toggle(t.id), if running { "pause" } else { "play_arrow" }, if running { "Pause" } else { "Resume" }));
            }
            out.push((TimerHit::Repeat(t.id), "repeat", if t.repeat { "Repeat is on" } else { "Repeat" }));
        }
        if !t.at_time || t.done.is_some() {
            out.push((TimerHit::More(t.id), "add", if t.done.is_some() { "5 more minutes" } else { "1 more minute" }));
        }
        out.push((TimerHit::Remove(t.id), "close", if t.done.is_some() { "Dismiss" } else { "Remove" }));
        let n = out.len() as f32;
        out.into_iter()
            .enumerate()
            .map(|(i, (h, icon, tip))| (h, Rect::new(row.right() - (n - i as f32) * 30.0 - 4.0, row.cy() - 14.0, 28.0, 28.0), icon, tip))
            .collect()
    }

    fn hit(&self, r: Rect, at: Pt) -> Option<TimerHit> {
        let g = Self::geo(r);
        if let Some(i) = cells(g.quick, QUICK.len()).position(|c| c.contains(at)) {
            return Some(TimerHit::Quick(i));
        }
        if g.start.contains(at) {
            return Some(TimerHit::Start);
        }
        if g.field.contains(at) {
            return Some(TimerHit::Field);
        }
        if !g.view.contains(at) {
            return None;
        }
        service::read(|s| {
            let (i, t) = s.timers.iter().enumerate().find(|(i, _)| self.row(g.view, *i).contains(at))?;
            Self::buttons(t, self.row(g.view, i)).into_iter().find(|b| b.1.contains(at)).map(|b| b.0)
        })
    }

    fn start_typed(&mut self) {
        if self.field.text.trim().is_empty() {
            self.problem = Some("Type a time first, like 10m or at 16:30");
            return;
        }
        let Some((ms, name, at)) = service::parse_line(&self.field.text, chrono::Local::now()) else {
            self.problem = Some("Try 10m tea, 1h 20m or at 16:30");
            return;
        };
        self.start(ms, &name, at);
        if self.problem.is_none() {
            self.field.set("");
        }
    }

    fn start(&mut self, ms: i64, name: &str, at: bool) {
        self.problem = (!service::start_timer(ms, name, at)).then_some("Ten timers are running. Remove one first");
    }

    fn draw_timer(&self, cv: &mut Canvas, t: &Countdown, row: Rect, now: i64, env: &Env) {
        let k = env.t;
        let buttons = Self::buttons(t, row);
        let (cx, cy) = (row.x + 20.0, row.cy());
        let done = t.done.is_some();
        let color = if done { k.warn } else { k.accent };
        draw_ring(cv, cx, cy, 30.0, if done { 1.0 } else { t.cd.progress(t.full, now) }, color, k.line_strong, 2.5);
        let icon = if done { "notifications_active" } else { "hourglass_top" };
        cv.icon(icon, cx, cy, 15.0, color, done);
        let left = buttons.first().map_or(row.right(), |b| b.1.x);
        let text = Rect::new(row.x + 44.0, row.y, (left - row.x - 50.0).max(0.0), row.h);
        let (big, ink) = match t.cd {
            _ if done => ("Time is up".to_string(), k.warn),
            Cd::Paused { left } => (format!("{} paused", clock(left)), k.text2),
            _ => (clock(t.cd.remaining(t.full, now)), k.text),
        };
        cv.text_font(&big, Rect { y: text.y + 7.0, h: 20.0, ..text }, if done { Font::Text } else { Font::Mono }, 14.0, 600, ink, Align::Leading);
        let at = (t.at_time && t.cd.running()).then(|| service::hour_minute(now + t.cd.remaining(t.full, now)));
        let title = at.map_or(t.title().to_string(), |at| format!("{} at {at}", t.title()));
        cv.text(&title, Rect { y: text.y + 27.0, h: 16.0, ..text }, ui::SMALL, 400, k.text3, Align::Leading);
        for (h, b, icon, _) in buttons {
            let on = matches!(h, TimerHit::Repeat(_)) && t.repeat;
            ui::icon_button(cv, b, icon, on, self.hover == Some(h), env);
        }
    }
}

impl Panel for TimerPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        let g = Self::geo(Rect::new(0.0, 0.0, W, 0.0));
        (W, g.view.bottom() + ui::PAD)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let g = Self::geo(r);
        ui::title(cv, Rect::new(g.quick.x + 2.0, r.y + ui::PAD - 2.0, g.quick.w, 24.0), "Timer", env);
        for (i, c) in cells(g.quick, QUICK.len()).enumerate() {
            ui::button(cv, c, &format!("{}m", QUICK[i]), None, false, self.hover == Some(TimerHit::Quick(i)), env);
        }
        self.field.draw(cv, g.field, "10m tea, or at 16:30", true, env);
        ui::button(cv, g.start, "Start", None, true, self.hover == Some(TimerHit::Start), env);
        let (note, ink) = self.problem.map_or(("Enter starts it. Several can run at once", t.text3), |p| (p, t.warn));
        cv.text(note, g.note, ui::SMALL, 400, ink, Align::Leading);
        let now = now_ms();
        let mut tip = None;
        service::read(|s| {
            if s.timers.is_empty() {
                cv.text("No timers running", g.view, ui::BODY, 400, t.text3, Align::Center);
                return;
            }
            cv.clip(g.view);
            for (i, timer) in s.timers.iter().enumerate() {
                let row = self.row(g.view, i);
                if row.bottom() > g.view.y && row.y < g.view.bottom() {
                    self.draw_timer(cv, timer, row, now, env);
                    tip = tip.or_else(|| Self::buttons(timer, row).into_iter().find(|b| self.hover == Some(b.0)).map(|b| (b.1, b.3)));
                }
            }
            cv.unclip();
            if let Some(thumb) = self.scroll.thumb_rect(Rect::new(g.view.right() - 1.0, g.view.y, 3.0, g.view.h), s.timers.len() as f32 * ROW, g.view.h) {
                cv.fill_rrect(thumb, 1.5, t.text3.a(0.5));
            }
        });
        if let Some((b, label)) = tip {
            ui::tip(cv, b, label, r, env);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        let Some(h) = self.hit(r, at) else { return Reply::None };
        match h {
            TimerHit::Quick(i) => self.start(QUICK[i] * MIN, "", false),
            TimerHit::Start => self.start_typed(),
            TimerHit::Field => {
                let i = self.field.index_at(Self::geo(r).field, at.x, |s| crate::render::canvas::text_width(s, Font::Text, ui::BODY, 400));
                self.field.move_to(i, false);
            }
            TimerHit::Toggle(id) => service::toggle_timer(id),
            TimerHit::Repeat(id) => service::toggle_repeat(id),
            TimerHit::Remove(id) => service::remove(id),
            TimerHit::More(id) => {
                let done = service::read(|s| s.timers.iter().any(|t| t.id == id && t.done.is_some()));
                service::add_time(id, if done { 5 * MIN } else { MIN });
            }
        }
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(r, p));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        let content = service::read(|s| s.timers.len()) as f32 * ROW;
        Reply::redraw(self.scroll.wheel(delta, content, Self::view_h()))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        if vk == VK_RETURN {
            self.start_typed();
            return Reply::Redraw;
        }
        if vk == VK_ESCAPE || on_copy(vk, mods, &self.field) {
            return Reply::None;
        }
        let used = self.field.key(vk, mods);
        if used {
            self.problem = None;
        }
        Reply::redraw(used)
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        self.problem = None;
        Reply::redraw(self.field.char(c))
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        let now = now_ms();
        service::read(|s| s.timers.iter().filter_map(|t| t.cd.ms_to_next_second(now)).min())
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        if service::changed(n) {
            let content = service::read(|s| s.timers.len()) as f32 * ROW;
            self.scroll.clamp(content, Self::view_h());
            return Reply::Redraw;
        }
        Reply::redraw(matches!(n, Note::Tick))
    }
}

// ---------------------------------------------------------------- pomodoro

const RING: f32 = 132.0;
const WEEK_H: f32 = 74.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PomoHit {
    Toggle,
    Skip,
    Reset,
}

#[derive(Default)]
pub struct PomoPanel {
    hover: Option<PomoHit>,
}

struct PomoGeo {
    ring: Pt,
    actions: Rect,
    today: Rect,
    week: Rect,
}

impl PomoPanel {
    fn geo(r: Rect) -> PomoGeo {
        let (x, w) = (r.x + ui::PAD, r.w - 2.0 * ui::PAD);
        let ring = Pt { x: r.cx(), y: r.y + ui::PAD + RING / 2.0 + 4.0 };
        let actions = Rect::new(x, ring.y + RING / 2.0 + 34.0, w, 32.0);
        let today = Rect::new(x, actions.bottom() + 12.0, w, 20.0);
        let week = Rect::new(x, today.bottom() + 6.0, w, WEEK_H);
        PomoGeo { ring, actions, today, week }
    }

    fn hit(r: Rect, at: Pt) -> Option<PomoHit> {
        let all = [PomoHit::Toggle, PomoHit::Skip, PomoHit::Reset];
        cells(Self::geo(r).actions, 3).position(|c| c.contains(at)).map(|i| all[i])
    }
}

/// "2 rounds, 50 min today", with the goal and the run of days that met it.
fn today_line(s: &State, today: chrono::NaiveDate, goal: u32) -> String {
    let d = s.today.day(today);
    let mut line = if goal > 0 { format!("{} of {goal} rounds today", d.count) } else { format!("{} round{} today", d.count, if d.count == 1 { "" } else { "s" }) };
    if d.minutes > 0 {
        line.push_str(&format!(" · {}", if d.minutes >= 60 { format!("{} h {} min", d.minutes / 60, d.minutes % 60) } else { format!("{} min", d.minutes) }));
    }
    let streak = if goal > 0 { s.today.streak(today, goal) } else { 0 };
    if streak > 1 {
        line.push_str(&format!(" · {streak} days in a row"));
    }
    line
}

impl Panel for PomoPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (W, Self::geo(Rect::new(0.0, 0.0, W, 0.0)).week.bottom() + ui::PAD)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let g = Self::geo(r);
        let p = &env.cfg.pomodoro;
        let goal = env.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id()).daily_goal;
        let now = now_ms();
        service::read(|s| {
            let c = &s.pomo;
            let full = c.full(p);
            let color = if c.phase == Phase::Focus { t.accent } else { t.ok };
            draw_ring(cv, g.ring.x, g.ring.y, RING, c.cd.progress(full, now), color, t.line_strong, 6.0);
            let line = |y: f32, h: f32| Rect::new(g.ring.x - RING / 2.0, g.ring.y + y, RING, h);
            cv.icon(c.phase.icon(), g.ring.x, g.ring.y - 32.0, 20.0, color, false);
            cv.text_font(&clock(c.cd.remaining(full, now)), line(-20.0, 34.0), Font::Mono, 26.0, 600, t.text, Align::Center);
            let state = if matches!(c.cd, Cd::Paused { .. }) { "Paused" } else { c.phase.name() };
            cv.text(state, line(14.0, 18.0), ui::SMALL, 500, t.text2, Align::Center);
            // The rounds up to the long break; the current one is hollow.
            let n = p.rounds_before_long.clamp(1, 12);
            let x0 = g.ring.x - (n - 1) as f32 * 7.0;
            for i in 0..n {
                let (x, y) = (x0 + i as f32 * 14.0, g.ring.y + RING / 2.0 + 17.0);
                let done = i + 1 < c.round || (i + 1 == c.round && c.phase != Phase::Focus);
                match done {
                    true => cv.fill_circle(x, y, 4.0, t.accent),
                    false if i + 1 == c.round => cv.stroke_circle(x, y, 3.5, t.accent, 1.5),
                    false => cv.fill_circle(x, y, 3.0, t.line_strong),
                }
            }
            let toggle = match c.cd {
                Cd::Idle => ("Start", "play_arrow"),
                Cd::Running { .. } => ("Pause", "pause"),
                Cd::Paused { .. } => ("Resume", "play_arrow"),
            };
            let all = [(PomoHit::Toggle, toggle), (PomoHit::Skip, ("Skip", "skip_next")), (PomoHit::Reset, ("Reset", "restart_alt"))];
            for (cell, (h, (label, icon))) in cells(g.actions, 3).zip(all) {
                ui::button(cv, cell, label, Some(icon), h == PomoHit::Toggle, self.hover == Some(h), env);
            }
            let today = env.now.date_naive();
            cv.text(&today_line(s, today, goal), g.today, ui::BODY, 500, t.text2, Align::Leading);
            // The last seven days, today at the right end.
            let days: Vec<_> = (0..7).rev().filter_map(|b| today.checked_sub_days(chrono::Days::new(b))).map(|d| (d, s.today.day(d))).collect();
            let top = days.iter().map(|d| d.1.count).max().unwrap_or(0).max(goal).max(4) as f32;
            for (cell, (date, d)) in cells(g.week, 7).zip(days) {
                let bar = Rect::new(cell.x, cell.y, cell.w, WEEK_H - 20.0);
                cv.fill_rrect(bar, theme::RADIUS_SM, t.surface2);
                let h = bar.h * d.count as f32 / top;
                if h > 0.0 {
                    let ink = if goal > 0 && d.count >= goal { t.ok } else { t.accent };
                    cv.fill_rrect(Rect::new(bar.x, bar.bottom() - h, bar.w, h), theme::RADIUS_SM.min(h / 2.0), ink);
                    cv.text(&d.count.to_string(), Rect::new(bar.x, bar.bottom() - if h >= 16.0 { h } else { h + 16.0 }, bar.w, 16.0), ui::SMALL, 600, if h >= 16.0 { t.on_accent } else { t.text }, Align::Center);
                }
                let ink = if date == today { t.text } else { t.text3 };
                cv.text(&date.format("%a").to_string(), Rect::new(cell.x - 4.0, bar.bottom() + 3.0, cell.w + 8.0, 16.0), ui::SMALL, 500, ink, Align::Center);
            }
        });
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> Reply {
        match Self::hit(r, at).filter(|_| btn == Btn::Left) {
            Some(PomoHit::Toggle) => service::pomo_toggle(&env.cfg.pomodoro),
            Some(PomoHit::Skip) => service::pomo_skip_with(&env.cfg.pomodoro),
            Some(PomoHit::Reset) => service::pomo_reset(),
            None => return Reply::None,
        }
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| Self::hit(r, p));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn key(&mut self, vk: u16, _mods: Mods, env: &Env) -> Reply {
        if !matches!(vk, VK_SPACE | VK_RETURN) {
            return Reply::None;
        }
        service::pomo_toggle(&env.cfg.pomodoro);
        Reply::Redraw
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        service::read(|s| s.pomo.cd.ms_to_next_second(now_ms()))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        Reply::redraw(matches!(n, Note::Tick) || service::changed(n))
    }
}

// --------------------------------------------------------------- stopwatch

const LAP_H: f32 = 26.0;
const LAPS_VIEW: f32 = LAP_H * 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwHit {
    Toggle,
    Lap,
    Reset,
    Copy,
}

#[derive(Default)]
pub struct StopwatchPanel {
    hover: Option<SwHit>,
    scroll: ui::Scroll,
}

struct SwGeo {
    time: Rect,
    copy: Rect,
    actions: Rect,
    view: Rect,
}

/// Which laps were the fastest and the slowest, once there are enough to compare.
fn extremes(laps: &[super::Lap]) -> Option<(u32, u32)> {
    if laps.len() < 3 {
        return None;
    }
    let min = laps.iter().min_by_key(|l| l.split_ms)?;
    let max = laps.iter().max_by_key(|l| l.split_ms)?;
    (min.split_ms != max.split_ms).then_some((min.n, max.n))
}

fn laps_text(laps: &[super::Lap]) -> String {
    laps.iter().map(|l| format!("Lap {}\t{}\t{}\r\n", l.n, fmt_stopwatch(l.split_ms), fmt_stopwatch(l.total_ms))).collect()
}

impl StopwatchPanel {
    fn view_h() -> f32 {
        let n = service::read(|s| s.laps.len());
        if n == 0 { 36.0 } else { (n as f32 * LAP_H).min(LAPS_VIEW) }
    }

    fn geo(r: Rect) -> SwGeo {
        let (x, w) = (r.x + ui::PAD, r.w - 2.0 * ui::PAD);
        let time = Rect::new(x, r.y + ui::PAD, w, 44.0);
        let copy = Rect::new(time.right() - 30.0, time.cy() - 15.0, 30.0, 30.0);
        let actions = Rect::new(x, time.bottom() + 8.0, w, 32.0);
        let view = Rect::new(x, actions.bottom() + 10.0, w, Self::view_h());
        SwGeo { time, copy, actions, view }
    }

    fn hit(r: Rect, at: Pt) -> Option<SwHit> {
        let g = Self::geo(r);
        if g.copy.contains(at) && service::read(|s| !s.laps.is_empty()) {
            return Some(SwHit::Copy);
        }
        cells(g.actions, 3).position(|c| c.contains(at)).map(|i| [SwHit::Toggle, SwHit::Lap, SwHit::Reset][i])
    }
}

impl Panel for StopwatchPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (W, Self::geo(Rect::new(0.0, 0.0, W, 0.0)).view.bottom() + ui::PAD)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let g = Self::geo(r);
        service::read(|s| {
            let running = s.sw.running();
            let ms = s.sw.elapsed(now_ms()) as u64;
            cv.text_font(&fmt_stopwatch(ms), g.time, Font::Mono, 30.0, 600, if running { t.text } else { t.text2 }, Align::Center);
            let toggle = if running { ("Pause", "pause") } else { ("Start", "play_arrow") };
            for (cell, (h, (label, icon))) in cells(g.actions, 3).zip([(SwHit::Toggle, toggle), (SwHit::Lap, ("Lap", "add")), (SwHit::Reset, ("Reset", "restart_alt"))]) {
                ui::button(cv, cell, label, Some(icon), h == SwHit::Toggle, self.hover == Some(h), env);
            }
            if s.laps.is_empty() {
                cv.text("Laps show up here", g.view, ui::SMALL, 400, t.text3, Align::Center);
                return;
            }
            ui::icon_button(cv, g.copy, "content_copy", false, self.hover == Some(SwHit::Copy), env);
            let marks = extremes(&s.laps);
            cv.clip(g.view);
            for (i, l) in s.laps.iter().rev().enumerate() {
                let row = Rect::new(g.view.x, g.view.y - self.scroll.offset + i as f32 * LAP_H, g.view.w, LAP_H);
                if row.bottom() < g.view.y || row.y > g.view.bottom() {
                    continue;
                }
                let (mark, ink) = match marks {
                    Some((fast, _)) if fast == l.n => (" · fastest", t.ok),
                    Some((_, slow)) if slow == l.n => (" · slowest", t.warn),
                    _ => ("", t.text),
                };
                cv.text(&format!("Lap {}{mark}", l.n), Rect { x: row.x + 4.0, w: 130.0, ..row }, ui::BODY, 400, ink, Align::Leading);
                cv.text_font(&fmt_stopwatch(l.split_ms), Rect { x: row.x + 120.0, w: 80.0, ..row }, Font::Mono, ui::SMALL, 600, ink, Align::Trailing);
                cv.text_font(&fmt_stopwatch(l.total_ms), Rect { x: row.right() - 88.0, w: 84.0, ..row }, Font::Mono, ui::SMALL, 400, t.text3, Align::Trailing);
            }
            cv.unclip();
            if self.hover == Some(SwHit::Copy) {
                ui::tip(cv, g.copy, "Copy the laps", r, env);
            }
        });
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        match Self::hit(r, at).filter(|_| btn == Btn::Left) {
            Some(SwHit::Toggle) => service::sw_toggle(),
            Some(SwHit::Lap) => service::sw_lap(),
            Some(SwHit::Reset) => service::sw_reset(),
            Some(SwHit::Copy) => {
                ui::copy_text(&service::read(|s| laps_text(&s.laps)));
            }
            None => return Reply::None,
        }
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| Self::hit(r, p));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        let content = service::read(|s| s.laps.len()) as f32 * LAP_H;
        Reply::redraw(self.scroll.wheel(delta, content, Self::view_h()))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    fn key(&mut self, vk: u16, _mods: Mods, _env: &Env) -> Reply {
        match vk {
            VK_SPACE => service::sw_toggle(),
            VK_RETURN => service::sw_lap(),
            _ => return Reply::None,
        }
        Reply::Redraw
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        service::read(|s| s.sw.running().then(|| super::ms_to_tenth(s.sw.elapsed(now_ms()))))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        if service::changed(n) {
            let content = service::read(|s| s.laps.len()) as f32 * LAP_H;
            self.scroll.clamp(content, Self::view_h());
            return Reply::Redraw;
        }
        Reply::redraw(matches!(n, Note::Tick))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Lap;
    use super::*;

    #[test]
    fn a_row_offers_what_applies() {
        let row = Rect::new(0.0, 0.0, 280.0, ROW);
        let icons = |t: &Countdown| TimerPanel::buttons(t, row).iter().map(|b| b.2).collect::<Vec<_>>();
        let mut t = Countdown { id: 1, full: 60_000, cd: Cd::Running { end: 60_000 }, ..Default::default() };
        assert_eq!(icons(&t), ["pause", "repeat", "add", "close"]);
        let all = TimerPanel::buttons(&t, row);
        assert!(all.windows(2).all(|w| w[0].1.right() <= w[1].1.x) && all[3].1.right() <= row.right());
        (t.cd, t.done) = (Cd::Idle, Some(1));
        assert_eq!(icons(&t), ["add", "close"]);
        t = Countdown { at_time: true, cd: Cd::Running { end: 1 }, ..Default::default() };
        assert_eq!(icons(&t), ["repeat", "close"]);
    }

    #[test]
    fn laps_are_marked_and_copied() {
        let lap = |n, split_ms| Lap { n, split_ms, total_ms: split_ms };
        assert_eq!(extremes(&[lap(1, 5), lap(2, 9)]), None);
        assert_eq!(extremes(&[lap(1, 5), lap(2, 9), lap(3, 7)]), Some((1, 2)));
        assert_eq!(extremes(&[lap(1, 5), lap(2, 5), lap(3, 5)]), None);
        assert_eq!(laps_text(&[lap(1, 61_200)]), "Lap 1\t01:01.2\t01:01.2\r\n");
    }

    /// Draws the popups into the folder `SUIDOCK_FRAMES` as raw BGRA.
    #[test]
    #[ignore]
    fn popup_snapshots() {
        let Some(dir) = std::env::var_os("SUIDOCK_FRAMES").map(std::path::PathBuf::from) else { return };
        let gpu = crate::render::Gpu::new(false).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.set_opt(Kind::Pomodoro.id(), &PomodoroOpts { daily_goal: 4, ..Default::default() });
        let now = now_ms();
        let mut full = State::default();
        full.timers = vec![
            Countdown { id: 1, name: "Green tea with a long name that does not fit".into(), full: 5 * MIN, done: Some(now), ..Default::default() },
            Countdown { id: 2, full: 90 * MIN, cd: Cd::Running { end: now + 75 * MIN }, repeat: true, ..Default::default() },
            Countdown { id: 3, name: "Laundry".into(), full: 30 * MIN, cd: Cd::Paused { left: 12 * MIN }, ..Default::default() },
            Countdown { id: 4, full: 60 * MIN, cd: Cd::Running { end: now + 20 * MIN }, at_time: true, ..Default::default() },
        ];
        (full.pomo.round, full.pomo.cd) = (2, Cd::Running { end: now + 14 * MIN });
        let today = chrono::Local::now().date_naive();
        for (back, count) in [(0, 3), (1, 5), (2, 4), (3, 1), (5, 6)] {
            let d = today - chrono::Days::new(back);
            full.today.days.insert(d.format("%Y-%m-%d").to_string(), service::Day { count, minutes: count * 25 });
        }
        full.sw.acc = 754_300;
        full.laps = [(1, 61_200), (2, 48_900), (3, 73_400)].map(|(n, split_ms)| Lap { n, split_ms, total_ms: 60_000 * u64::from(n) }).to_vec();
        for (theme, t) in [("dark", theme::DARK), ("light", theme::LIGHT)] {
            let env = super::super::test_env(&t, &cfg);
            for (state, name) in [(State::default(), "empty"), (full.clone(), "full")] {
                service::put(state);
                let mut timer = TimerPanel::new();
                timer.hover = Some(TimerHit::Repeat(2));
                let panels: [(&str, Box<dyn Panel>); 3] = [("timer", Box::new(timer)), ("pomodoro", Box::<PomoPanel>::default()), ("stopwatch", Box::<StopwatchPanel>::default())];
                for (kind, p) in panels {
                    let (w, h) = p.size(&env);
                    let (wp, hp) = ((w * 2.0) as u32, (h * 2.0) as u32);
                    let target = crate::dock::pulse::render_check::Target::new(&gpu, wp, hp, 2.0);
                    target.paint(&gpu, None, &|_| {
                        let mut cv = Canvas::new(&gpu, 2.0);
                        cv.fill_rect(Rect::new(0.0, 0.0, w, h), t.surface_solid);
                        p.draw(&mut cv, Rect::new(0.0, 0.0, w, h), &env);
                    });
                    std::fs::write(dir.join(format!("{kind}-{name}-{theme}_{wp}x{hp}.bgra")), target.pixels(&gpu)).unwrap();
                }
            }
        }
        std::mem::forget(gpu);
    }
}
