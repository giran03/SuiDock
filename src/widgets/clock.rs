//! Clock widget: Digital, Flip, Analog and Minimal styles. Ticks only at the next displayed
//! change (minute boundary, or second boundary when seconds are shown).

use std::time::{Duration, Instant};

use chrono::{DateTime, TimeZone, Timelike};

use super::calendar::{self, CalendarCfg, CalendarPanel, DateDisplay, ImportResult};
use super::{icon_cell, reminders, Btn, Env, Kind, MenuItem, Mods, Widget};
use crate::config::ClockStyle;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};

const FLIP: Duration = Duration::from_millis(260);
/// The most the next event may add to the clock's width, DIPs.
const NEXT_MAX: f32 = 180.0;
const NEXT_SIZE: f32 = 11.5;
const NEXT_GAP: f32 = 12.0;

pub struct Clock {
    /// Card texts (hours, minutes) last seen by `notify`, and the ones before them.
    shown: (String, String),
    prev: (String, String),
    flip_start: Option<Instant>,
    /// Last calendar import outcome, shown in the tooltip.
    import_note: Option<String>,
}

impl Clock {
    pub fn new() -> Self {
        Clock { shown: (String::new(), String::new()), prev: (String::new(), String::new()), flip_start: None, import_note: None }
    }

    fn flip_progress(&self) -> Option<f32> {
        let t = self.flip_start?.elapsed();
        (t < FLIP).then(|| t.as_secs_f32() / FLIP.as_secs_f32())
    }
}

fn shows_seconds(style: ClockStyle, seconds: bool) -> bool {
    seconds && style != ClockStyle::Flip
}

/// "13:45", "13:45:09", "1:45 PM", "1:45:09 PM".
pub fn time_text<Tz: TimeZone>(dt: &DateTime<Tz>, h24: bool, secs: bool) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let f = match (h24, secs) {
        (true, false) => "%H:%M",
        (true, true) => "%H:%M:%S",
        (false, false) => "%-I:%M %p",
        (false, true) => "%-I:%M:%S %p",
    };
    dt.format(f).to_string()
}

/// Flip card texts: zero padded hours and minutes.
fn card_parts<Tz: TimeZone>(dt: &DateTime<Tz>, h24: bool) -> (String, String)
where
    Tz::Offset: std::fmt::Display,
{
    (dt.format(if h24 { "%H" } else { "%I" }).to_string(), dt.format("%M").to_string())
}

fn date_short<Tz: TimeZone>(dt: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    dt.format("%a %-d %b").to_string()
}

fn date_label<Tz: TimeZone>(dt: &DateTime<Tz>, mode: DateDisplay) -> Option<String>
where
    Tz::Offset: std::fmt::Display,
{
    match mode {
        DateDisplay::Off => None,
        DateDisplay::Short => Some(dt.format("%-d %b").to_string()),
        DateDisplay::WeekdayDate => Some(date_short(dt)),
        DateDisplay::Iso => Some(dt.format("%Y-%m-%d").to_string()),
    }
}

pub fn date_full<Tz: TimeZone>(dt: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    dt.format("%A, %-d %B %Y").to_string()
}

/// Milliseconds until the displayed value changes; always in 1..=60000.
pub fn ms_to_boundary(second: u32, subsec_ms: u32, secs: bool) -> u32 {
    let sub = subsec_ms.min(999);
    let ms = if secs { 1000 - sub } else { (60 - second.min(59)) * 1000 - sub };
    ms.max(1)
}

/// The next event to name and the width it takes, when that option is on.
fn next_part(env: &Env) -> Option<(String, f32)> {
    let cfg = env.cfg.opt::<CalendarCfg>(Kind::Clock.id());
    let text = reminders::next_on_clock(env.now, cfg.next_event, env.cfg.clock_24h)?;
    let width = (env.measure(&text, Font::Text, NEXT_SIZE, 500).ceil() + NEXT_GAP).min(NEXT_MAX);
    Some((text, width))
}

/// Estimated text width in DIPs (widgets have no measuring context in `width`).
fn est(chars: usize, size: f32) -> f32 {
    chars as f32 * size * 0.58
}

impl Widget for Clock {
    fn kind(&self) -> Kind {
        Kind::Clock
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        let Some((_, extra)) = next_part(env) else { return self.time_width(env, max) };
        let both = self.time_width(env, max - extra) + extra;
        // A crowded dock keeps the clock and leaves the event out.
        if both <= max { both } else { self.time_width(env, max) }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let next = next_part(env).filter(|(_, extra)| self.time_width(env, r.w - extra) + extra <= r.w + 0.5);
        let Some((text, extra)) = next else { return self.draw_time(cv, r, env) };
        let time = Rect::new(r.x, r.y, r.w - extra, r.h);
        self.draw_time(cv, time, env);
        cv.text(&text, Rect::new(time.right(), r.y, extra - 4.0, r.h), NEXT_SIZE, 500, env.t.accent, Align::Leading);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        match btn {
            Btn::Left => crate::dock::panel::open(Kind::Clock, Box::new(CalendarPanel::new(env))),
            Btn::Middle => crate::app::defer(|| crate::sys::open("ms-actioncenter:")),
            Btn::Right => {}
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let mut tip = date_full(&env.now);
        for line in [next_part(env).map(|n| n.0), self.import_note.clone()].into_iter().flatten() {
            tip.push('\n');
            tip.push_str(&line);
        }
        Some(tip)
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        vec![MenuItem::new(0, "Notification center", false), MenuItem::new(2, "Import calendar file\u{2026}", false)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        match id {
            0 => crate::app::defer(|| crate::sys::open("ms-actioncenter:")),
            2 => crate::app::defer(calendar::pick_and_import),
            _ => {}
        }
        false
    }

    fn notify(&mut self, n: &super::Note, env: &Env) -> bool {
        use super::Note;
        if let Note::Event(crate::events::Event::Data { kind: Kind::Clock, data }) = n {
            if let Some(r) = data.downcast_ref::<ImportResult>() {
                self.import_note = Some(calendar::import_note(r));
                return true;
            }
            return data.is::<calendar::Changed>();
        }
        if !matches!(n, Note::Tick | Note::Setting | Note::Display | Note::Power) {
            return false;
        }
        let cur = card_parts(&env.now, env.cfg.clock_24h);
        if cur != self.shown {
            if env.cfg.clock_style == ClockStyle::Flip && !self.shown.0.is_empty() && matches!(n, Note::Tick) {
                self.prev = std::mem::replace(&mut self.shown, cur);
                self.flip_start = Some(Instant::now());
            } else {
                self.shown = cur;
                self.flip_start = None;
            }
        }
        true
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        let secs = shows_seconds(env.cfg.clock_style, env.cfg.clock_seconds);
        Some(ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), secs))
    }

    fn animating(&self) -> bool {
        self.flip_progress().is_some()
    }
}

impl Clock {
    /// The width of the clock itself, without the next event.
    fn time_width(&self, env: &Env, max: f32) -> f32 {
        let secs = shows_seconds(env.cfg.clock_style, env.cfg.clock_seconds);
        let tchars = match (env.cfg.clock_24h, secs) {
            (true, false) => 5,
            (true, true) => 8,
            (false, false) => 8,
            (false, true) => 11,
        };
        let cfg = env.cfg.opt::<CalendarCfg>(Kind::Clock.id());
        let dlabel = date_label(&env.now, cfg.date_in(env.cfg.clock_style));
        let dextra = dlabel.as_ref().map_or(0.0, |d| est(d.chars().count(), 11.5) + 8.0);
        let digital_w = || {
            let date = dlabel.as_ref().map_or(0.0, |d| est(d.chars().count().max(6), 11.0));
            est(tchars, 13.5).max(date) + 16.0
        };
        match env.cfg.clock_style {
            ClockStyle::Digital => digital_w(),
            ClockStyle::Stacked => {
                if env.bar < 40.0 {
                    digital_w()
                } else {
                    let date = dlabel.as_ref().map_or(0.0, |d| est(d.chars().count().max(6), 10.5));
                    est(tchars, 15.0).max(date) + 18.0
                }
            }
            ClockStyle::Wide => {
                let wide = format!("{} · {}", time_text(&env.now, env.cfg.clock_24h, secs), date_full(&env.now));
                let w = est(wide.chars().count(), 12.5) + 16.0;
                if env.bar < 40.0 || max < w { digital_w() } else { w }
            }
            ClockStyle::Minimal => est(tchars, 13.5) + dextra + 12.0,
            ClockStyle::Flip => {
                let h = env.bar - 12.0;
                2.0 * (h * 0.8) + 4.0 + 10.0 + dextra
            }
            ClockStyle::Analog => icon_cell(env).max(env.bar - 8.0) + dextra,
        }
    }

    fn draw_time(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let now = env.now;
        let secs = shows_seconds(env.cfg.clock_style, env.cfg.clock_seconds);
        let cfg = env.cfg.opt::<CalendarCfg>(Kind::Clock.id());
        let show_date = cfg.date_in(env.cfg.clock_style);
        let dlabel = (env.cfg.clock_style != ClockStyle::Wide).then(|| date_label(&now, show_date)).flatten();
        let draw_digital = |cv: &Canvas| {
            let time = time_text(&now, env.cfg.clock_24h, secs);
            if let Some(date) = dlabel.as_ref().cloned().or_else(|| (env.cfg.clock_style == ClockStyle::Wide).then(|| date_label(&now, show_date)).flatten()) {
                let top = r.cy() - 15.0;
                cv.text(&time, Rect::new(r.x, top, r.w, 17.0), 13.5, 600, t.text, Align::Center);
                cv.text(&date, Rect::new(r.x, top + 17.0, r.w, 13.0), 11.0, 400, t.text2, Align::Center);
            } else {
                cv.text(&time, r, 13.5, 600, t.text, Align::Center);
            }
        };
        match env.cfg.clock_style {
            ClockStyle::Digital => draw_digital(cv),
            ClockStyle::Stacked => {
                if env.bar < 40.0 {
                    draw_digital(cv);
                } else {
                    let time = time_text(&now, env.cfg.clock_24h, secs);
                    if let Some(date) = dlabel.as_deref() {
                        let top = r.cy() - 16.0;
                        cv.text(&time, Rect::new(r.x, top, r.w, 19.0), 15.0, 700, t.text, Align::Center);
                        cv.text(date, Rect::new(r.x, top + 19.0, r.w, 13.0), 10.5, 400, t.text2, Align::Center);
                    } else {
                        cv.text(&time, r, 15.0, 700, t.text, Align::Center);
                    }
                }
            }
            ClockStyle::Wide => {
                let wide = format!("{} · {}", time_text(&now, env.cfg.clock_24h, secs), date_full(&now));
                let need = est(wide.chars().count(), 12.5) + 12.0;
                if env.bar < 40.0 || r.w < need {
                    draw_digital(cv);
                } else {
                    cv.text(&wide, r, 12.5, 600, t.text, Align::Center);
                }
            }
            ClockStyle::Minimal => {
                let time = time_text(&now, env.cfg.clock_24h, secs);
                if let Some(d) = dlabel {
                    let tw = est(time.chars().count(), 13.5);
                    let dw = est(d.chars().count(), 11.5);
                    let x0 = r.cx() - (tw + 8.0 + dw) / 2.0;
                    cv.text(&time, Rect::new(x0, r.y, tw + 2.0, r.h), 13.5, 600, t.text, Align::Leading);
                    cv.text(&d, Rect::new(x0 + tw + 8.0, r.y, dw + 2.0, r.h), 11.5, 400, t.text2, Align::Leading);
                } else {
                    cv.text(&time, r, 13.5, 600, t.text, Align::Center);
                }
            }
            ClockStyle::Flip => {
                let dextra = dlabel.as_ref().map_or(0.0, |d| est(d.chars().count(), 11.5) + 8.0);
                let flip_r = Rect::new(r.x, r.y, (r.w - dextra).max(0.0), r.h);
                self.draw_flip(cv, flip_r, env);
                if let Some(d) = dlabel {
                    cv.text(&d, Rect::new(flip_r.right() + 2.0, r.y, (dextra - 2.0).max(0.0), r.h), 11.5, 400, t.text2, Align::Leading);
                }
            }
            ClockStyle::Analog => {
                let base = icon_cell(env).max(env.bar - 8.0);
                let face_r = if dlabel.is_some() { Rect::new(r.x, r.y, base.min(r.w), r.h) } else { r };
                let d = (face_r.h - 8.0).min(face_r.w - 4.0).max(16.0);
                let (cx, cy, rad) = (face_r.cx(), face_r.cy(), d / 2.0);
                cv.fill_circle(cx, cy, rad, t.surface2);
                cv.stroke_circle(cx, cy, rad - 0.5, t.line_strong, 1.0);
                cv.line(Pt { x: cx, y: cy - rad + 1.5 }, Pt { x: cx, y: cy - rad + 4.0 }, t.text3, 1.2);
                let (h, m, s) = (now.hour() % 12, now.minute(), now.second());
                let hand = |frac: f32, len: f32, c, w: f32| {
                    let a = frac * std::f32::consts::TAU;
                    cv.line(Pt { x: cx, y: cy }, Pt { x: cx + len * a.sin(), y: cy - len * a.cos() }, c, w);
                };
                hand((h * 60 + m) as f32 / 720.0, rad * 0.5, t.text, 2.2);
                hand((m * 60 + s) as f32 / 3600.0, rad * 0.76, t.text, 1.6);
                if secs {
                    hand(s as f32 / 60.0, rad * 0.86, t.accent, 1.0);
                }
                cv.fill_circle(cx, cy, 1.6, if secs { t.accent } else { t.text });
                if let Some(d) = dlabel {
                    cv.text(&d, Rect::new(face_r.right() + 2.0, r.y, (r.right() - face_r.right() - 4.0).max(0.0), r.h), 11.5, 400, t.text2, Align::Leading);
                }
            }
        }
    }

    fn draw_flip(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let new = card_parts(&env.now, env.cfg.clock_24h);
        let ch = (env.bar - 12.0).min(r.h);
        let cw = ch * 0.8;
        let top = r.cy() - ch / 2.0;
        let left = r.cx() - (2.0 * cw + 4.0) / 2.0;
        let p = self.flip_progress();
        for (i, (cur, old)) in [(&new.0, &self.prev.0), (&new.1, &self.prev.1)].into_iter().enumerate() {
            let card = Rect::new(left + i as f32 * (cw + 4.0), top, cw, ch);
            let size = ch * 0.52;
            let half = ch / 2.0;
            let upper = Rect::new(card.x, card.y, cw, half);
            let lower = Rect::new(card.x, card.y + half, cw, half);
            cv.fill_rrect(card, 6.0, t.surface3);
            let text = |s: &str, clip: Rect| {
                cv.clip(clip);
                cv.text_font(s, card, Font::Mono, size, 700, t.text, Align::Center);
                cv.unclip();
            };
            match p {
                Some(p) if cur != old => {
                    text(cur, upper);
                    text(old, lower);
                    if p < 0.5 {
                        // Old top half folds down onto the split.
                        let h = half * (1.0 - 2.0 * p);
                        let sliver = Rect::new(card.x, card.y + half - h, cw, h);
                        cv.clip(sliver);
                        cv.fill_rrect(card, 6.0, t.surface3);
                        cv.unclip();
                        text(old, sliver);
                    } else {
                        // New bottom half unfolds from the split.
                        let h = half * (2.0 * p - 1.0);
                        let sliver = Rect::new(card.x, card.y + half, cw, h);
                        cv.clip(sliver);
                        cv.fill_rrect(card, 6.0, t.surface3);
                        cv.unclip();
                        text(cur, sliver);
                    }
                }
                _ => {
                    text(cur, card);
                }
            }
            cv.line(Pt { x: card.x, y: card.cy() }, Pt { x: card.right(), y: card.cy() }, t.line_strong, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn dt(h: u32, m: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 25, h, m, s).unwrap()
    }

    #[test]
    fn formats_24h_and_12h() {
        assert_eq!(time_text(&dt(13, 5, 9), true, false), "13:05");
        assert_eq!(time_text(&dt(13, 5, 9), true, true), "13:05:09");
        assert_eq!(time_text(&dt(13, 5, 9), false, false), "1:05 PM");
        assert_eq!(time_text(&dt(0, 5, 9), false, true), "12:05:09 AM");
        assert_eq!(card_parts(&dt(13, 5, 0), false), ("01".to_string(), "05".to_string()));
        assert_eq!(card_parts(&dt(13, 5, 0), true), ("13".to_string(), "05".to_string()));
    }

    #[test]
    fn dates() {
        assert_eq!(date_full(&dt(1, 0, 0)), "Wednesday, 25 November 2026");
        assert_eq!(date_short(&dt(1, 0, 0)), "Wed 25 Nov");
    }

    #[test]
    fn boundaries() {
        assert_eq!(ms_to_boundary(59, 999, false), 1);
        assert_eq!(ms_to_boundary(0, 0, false), 60000);
        assert_eq!(ms_to_boundary(30, 500, false), 29500);
        assert_eq!(ms_to_boundary(30, 250, true), 750);
        assert_eq!(ms_to_boundary(30, 0, true), 1000);
        assert!(ms_to_boundary(60, 999, false) >= 1);
    }

    #[test]
    fn seconds_hidden_for_flip() {
        assert!(!shows_seconds(ClockStyle::Flip, true));
        assert!(shows_seconds(ClockStyle::Analog, true));
        assert!(!shows_seconds(ClockStyle::Digital, false));
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn wide_clock_falls_back_on_small_bar_or_narrow_max() {
        let mut cfg = crate::config::Config::default();
        cfg.clock_style = ClockStyle::Wide;
        let t = &crate::theme::DARK;
        let now = chrono::Local.with_ymd_and_hms(2026, 5, 1, 14, 30, 0).unwrap();
        let make_env = |bar: f32| Env {
            t,
            cfg: &cfg,
            now,
            hwnd: windows::Win32::Foundation::HWND(std::ptr::null_mut()),
            scale: 1.0,
            bar,
            icon: 24.0,
            edge: crate::config::Edge::Bottom,
            monitor: windows::Win32::Foundation::RECT::default(),
            window: windows::Win32::Foundation::RECT::default(),
            primary: true,
            multi: false,
            dock: None,
        };
        let w = Clock::new();
        let wide_w = w.width(&make_env(52.0), 500.0);
        let small_bar_w = w.width(&make_env(32.0), 500.0);
        let crowded_w = w.width(&make_env(52.0), 90.0);
        assert!(wide_w > 120.0);
        assert!(small_bar_w < wide_w);
        assert_eq!(crowded_w, small_bar_w);
    }
}
