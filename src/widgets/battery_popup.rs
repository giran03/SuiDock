//! The battery popup: state in words, time, rate, health, cycles, energy saver, the last
//! day's level and buttons to the Windows settings. The details are read on a worker while
//! the popup is open; what Windows does not report is left out or says so.

use super::{battery_watch, ui, Btn, Env, Kind, Mods, Note};
use crate::dock::panel::{Panel, Reply};
use crate::events::{self, Event};
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::battery::{self as info, Detail};
use crate::sensors::power::{self, Power};
use crate::{app, sys};

const WIDTH: f32 = 320.0;
const HEAD: f32 = 52.0;
const LINE: f32 = 24.0;
const GRAPH: f32 = 56.0;
/// Caption, graph and the room around them.
const GRAPH_BLOCK: f32 = 18.0 + GRAPH + 16.0;
const BUTTON: f32 = 34.0;
const POINTS: usize = 96;
/// While open, the rate moves without any notification.
const REFRESH_MS: u32 = 5_000;

/// Label, settings page. The last one is the only one without a battery.
const BUTTONS: [(&str, &str); 2] = [("Energy saver", "ms-settings:batterysaver"), ("Power settings", "ms-settings:powersleep")];

fn state_words(p: &Power) -> &'static str {
    if p.charging {
        "Charging"
    } else if !p.ac {
        "On battery"
    } else if p.percent_known && p.percent >= 100 {
        "Fully charged"
    } else {
        "Plugged in, not charging"
    }
}

fn watts(mw: i32) -> String {
    let way = if mw > 0 { "Charging" } else { "Discharging" };
    format!("{way} at {:.1} W", mw.unsigned_abs() as f32 / 1000.0)
}

/// The label and value rows. `detail` is None until the first read is back.
fn lines(p: &Power, detail: Option<&Detail>, saver: bool) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let estimate = |secs: Option<u32>| secs.map_or_else(|| "Estimating...".into(), power::time_text);
    if p.charging {
        out.push(("Time to full", estimate(detail.and_then(|d| d.secs_to_full))));
    } else if !p.ac {
        out.push(("Time left", estimate(p.secs_left.or_else(|| detail.and_then(|d| d.secs_left)))));
    }
    if let Some(mw) = detail.and_then(|d| d.rate_mw) {
        out.push(("Rate", watts(mw)));
    }
    let health = match detail {
        None => "Reading...".into(),
        Some(d) => d.health.map_or_else(|| "Not reported".into(), |h| format!("{h}% of design capacity")),
    };
    out.push(("Health", health));
    if let Some(d) = detail.filter(|d| !d.cycles.is_empty()) {
        let n = d.cycles.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
        out.push(("Cycle count", n));
    }
    out.push(("Energy saver", if saver { "On" } else { "Off" }.into()));
    out
}

fn span_text(secs: i64) -> String {
    format!("Level, last {}", power::time_text(secs.clamp(0, battery_watch::WINDOW) as u32))
}

pub struct BatteryPanel {
    p: Power,
    saver: bool,
    detail: Option<Detail>,
    reading: bool,
    hover: Option<usize>,
}

impl BatteryPanel {
    pub fn new() -> Self {
        let mut s = BatteryPanel { p: power::read(), saver: power::battery_saver(), detail: None, reading: false, hover: None };
        s.refresh();
        s
    }

    fn refresh(&mut self) {
        self.p = power::read();
        self.saver = power::battery_saver();
        if self.p.has_battery && !self.reading {
            self.reading = true;
            std::thread::spawn(|| events::post_data(Kind::Battery, info::read()));
        }
    }

    fn lines(&self) -> Vec<(&'static str, String)> {
        lines(&self.p, self.detail.as_ref(), self.saver)
    }

    fn height(&self) -> f32 {
        let body = if self.p.has_battery { self.lines().len() as f32 * LINE + GRAPH_BLOCK } else { 12.0 };
        ui::PAD * 2.0 + HEAD + body + BUTTON
    }

    fn button(&self, r: Rect, i: usize) -> Option<Rect> {
        let inner = r.inset(ui::PAD, ui::PAD);
        let y = inner.bottom() - BUTTON;
        if !self.p.has_battery {
            return (i == 1).then(|| Rect::new(inner.x, y, inner.w, BUTTON));
        }
        let w = (inner.w - 8.0) / 2.0;
        Some(Rect::new(inner.x + i as f32 * (w + 8.0), y, w, BUTTON))
    }

    fn hit(&self, r: Rect, at: Pt) -> Option<usize> {
        (0..BUTTONS.len()).find(|&i| self.button(r, i).is_some_and(|b| b.contains(at)))
    }
}

impl Panel for BatteryPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (WIDTH, self.height())
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let inner = r.inset(ui::PAD, ui::PAD);
        let (x, mut y, w) = (inner.x, inner.y, inner.w);
        cv.text("Battery", Rect::new(x, y, w * 0.5, 28.0), ui::TITLE, 600, t.text, Align::Leading);
        if self.p.has_battery {
            if self.p.percent_known {
                let pct = format!("{}%", self.p.percent);
                cv.text(&pct, Rect::new(x + w * 0.4, y, w * 0.6, 28.0), 20.0, 600, super::battery::color(t, &self.p), Align::Trailing);
            }
            ui::caption(cv, Rect::new(x, y + 28.0, w, 18.0), state_words(&self.p), env);
            y += HEAD;
            for (label, value) in self.lines() {
                cv.text(label, Rect::new(x, y, w * 0.4, LINE), ui::BODY, 400, t.text2, Align::Leading);
                cv.text(&value, Rect::new(x + w * 0.35, y, w * 0.65, LINE), ui::BODY, 600, t.text, Align::Trailing);
                y += LINE;
            }
            y += 8.0;
            let now = chrono::Utc::now().timestamp();
            // Without a current level there is no point to end the line on.
            let series = battery_watch::series(&battery_watch::history(), now, self.p.percent, POINTS).filter(|_| self.p.percent_known);
            let caption = series.as_ref().map_or_else(|| "Level".into(), |s| span_text(s.0));
            ui::caption(cv, Rect::new(x, y, w, 18.0), &caption, env);
            let graph = Rect::new(x, y + 18.0, w, GRAPH);
            cv.fill_rrect(graph, crate::theme::RADIUS_SM, t.surface2);
            match series {
                Some((_, points)) => ui::sparkline(cv, graph.inset(2.0, 3.0), &points, 100.0, t.accent),
                None => cv.text("The graph fills in as the level changes", graph, ui::SMALL, 400, t.text3, Align::Center),
            }
        } else {
            ui::caption(cv, Rect::new(x, y + 28.0, w, 18.0), "This PC has no battery.", env);
        }
        for (i, (label, _)) in BUTTONS.iter().enumerate() {
            if let Some(b) = self.button(r, i) {
                ui::button(cv, b, label, None, false, self.hover == Some(i), env);
            }
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        let Some((_, page)) = self.hit(r, at).filter(|_| btn == Btn::Left).map(|i| BUTTONS[i]) else {
            return Reply::None;
        };
        app::defer(move || sys::open(page));
        Reply::Close
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let next = at.and_then(|p| self.hit(r, p));
        let changed = next != self.hover;
        self.hover = next;
        Reply::redraw(changed)
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        match n {
            Note::Power | Note::Tick => {
                self.refresh();
                Reply::Redraw
            }
            Note::Event(Event::Data { kind: Kind::Battery, data }) => match data.downcast_ref::<Detail>() {
                Some(d) => {
                    self.reading = false;
                    self.detail = Some(d.clone());
                    Reply::Redraw
                }
                None => Reply::None,
            },
            _ => Reply::None,
        }
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        self.p.has_battery.then_some(REFRESH_MS)
    }

    /// A redraw must not put the next read off.
    fn steady_tick(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn power(ac: bool, charging: bool, percent: u8) -> Power {
        Power { has_battery: true, percent, percent_known: true, ac, charging, secs_left: None }
    }

    fn value<'a>(l: &'a [(&str, String)], label: &str) -> Option<&'a str> {
        l.iter().find(|x| x.0 == label).map(|x| x.1.as_str())
    }

    #[test]
    fn words() {
        assert_eq!(state_words(&power(true, true, 40)), "Charging");
        assert_eq!(state_words(&power(false, false, 40)), "On battery");
        assert_eq!(state_words(&power(true, false, 100)), "Fully charged");
        assert_eq!(state_words(&power(true, false, 80)), "Plugged in, not charging");
        assert_eq!(watts(23_400), "Charging at 23.4 W");
        assert_eq!(watts(-8_050), "Discharging at 8.1 W");
        assert_eq!(span_text(3 * 3600), "Level, last 3 h");
    }

    #[test]
    fn rows_say_what_is_missing() {
        let l = lines(&power(false, false, 40), None, false);
        assert_eq!(value(&l, "Time left"), Some("Estimating..."));
        assert_eq!(value(&l, "Health"), Some("Reading..."));
        assert_eq!(value(&l, "Energy saver"), Some("Off"));
        let l = lines(&power(false, false, 40), Some(&Detail::default()), true);
        assert_eq!(value(&l, "Health"), Some("Not reported"));
        assert_eq!((value(&l, "Rate"), value(&l, "Cycle count")), (None, None));
        assert_eq!(value(&l, "Energy saver"), Some("On"));
    }

    #[test]
    fn rows_when_known() {
        let d = Detail { health: Some(87), rate_mw: Some(30_000), cycles: vec![120], secs_left: None, secs_to_full: Some(2700) };
        let l = lines(&power(true, true, 60), Some(&d), false);
        assert_eq!(value(&l, "Time to full"), Some("45 min"));
        assert_eq!(value(&l, "Time left"), None);
        assert_eq!(value(&l, "Health"), Some("87% of design capacity"));
        assert_eq!(value(&l, "Cycle count"), Some("120"));
        // Plugged in and not charging: there is no time to give.
        let l = lines(&power(true, false, 80), Some(&d), false);
        assert_eq!((value(&l, "Time to full"), value(&l, "Time left")), (None, None));
    }

    #[test]
    #[ignore]
    fn battery_snapshots() {
        let gpu = crate::render::Gpu::new(false).unwrap();
        let cfg = crate::config::Config::default();
        let d = Detail { health: Some(87), rate_mw: Some(-9_400), cycles: vec![120], secs_left: Some(9_000), secs_to_full: None };
        for (theme, t) in [("dark", crate::theme::DARK), ("light", crate::theme::LIGHT)] {
            let env = crate::widgets::focus::test_env(&t, &cfg);
            let p = BatteryPanel { p: power(false, false, 62), saver: false, detail: Some(d.clone()), reading: false, hover: Some(0) };
            crate::widgets::focus::shoot(&gpu, &format!("battery-{theme}"), &p, &env);
        }
        std::mem::forget(gpu);
    }
}
