//! Sunrise / sunset from the NOAA solar position formulas (pure Rust). The location is
//! automatic (`sensors::location`: Windows' location, else the time zone's main city) or
//! typed in by the user (two text fields in the panel) and kept in `cfg.opt("sun_times")`.
//!
//! Bar: `wb_twilight` and the next event ("↑ 06:41" / "↓ 19:12"). Ticks at the next event
//! or at midnight. Polar day and polar night are handled.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};

use super::reading::{self, Look};
use super::ui;
use super::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::dock::panel::{self, Panel, Reply};
use crate::events::{self, Event};
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::location::{self, Place};
use crate::app;

pub fn create(kind: Kind) -> Box<dyn Widget> {
    Box::new(SunTimes { kind })
}

/// User location. `set` is false until the user saved coordinates once; `auto` is None
/// until the user picks, which means automatic unless they had already saved some.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SunCfg {
    pub set: bool,
    pub lat: f64,
    pub lon: f64,
    pub show_countdown: bool,
    pub auto: Option<bool>,
    pub look: Look,
}

/// Follows the sky: the sun by day and the moon by night.
pub const SUN_ICONS: [&str; 3] = ["wb_twilight", "wb_sunny", "bedtime"];

impl SunCfg {
    pub fn automatic(&self) -> bool {
        self.auto.unwrap_or(!self.set)
    }

    /// Where to reckon for; None when there is nowhere yet.
    fn place(&self) -> Option<(f64, f64)> {
        if self.automatic() {
            location::current().map(|p| p.coords())
        } else {
            self.set.then_some((self.lat, self.lon))
        }
    }
}

/// Windows answered (or did not): draw again.
struct Located;

fn locate() {
    location::refresh(|| events::post_data(Kind::SunTimes, Located));
}

/// Said in the panel under an automatic location.
fn source_text(place: Option<&Place>) -> String {
    match place {
        Some(Place::Windows { .. }) => "From Windows location".into(),
        Some(Place::TimeZone { city, .. }) => format!("From your time zone: {city}"),
        None => "No city for your time zone".into(),
    }
}

// ---------------------------------------------------------------- NOAA formulas

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Polar {
    /// The sun rises and sets.
    No,
    Day,
    Night,
}

fn julian_day(date: NaiveDate) -> f64 {
    // Julian day at 0h UT: JD of the Unix epoch is 2440587.5.
    2440587.5 + (date.num_days_from_ce() - 719_163) as f64
}

fn julian_century(jd: f64) -> f64 {
    (jd - 2451545.0) / 36525.0
}

fn equation_of_time(t: f64) -> f64 {
    let eps = obliquity_corrected(t).to_radians();
    let l0 = geom_mean_long(t).to_radians();
    let e = eccentricity(t);
    let m = geom_mean_anomaly(t).to_radians();
    let y = (eps / 2.0).tan().powi(2);
    let eq = y * (2.0 * l0).sin() - 2.0 * e * m.sin() + 4.0 * e * y * m.sin() * (2.0 * l0).cos() - 0.5 * y * y * (4.0 * l0).sin() - 1.25 * e * e * (2.0 * m).sin();
    4.0 * eq.to_degrees()
}

fn geom_mean_long(t: f64) -> f64 {
    (280.46646 + t * (36000.76983 + t * 0.0003032)).rem_euclid(360.0)
}

fn geom_mean_anomaly(t: f64) -> f64 {
    357.52911 + t * (35999.05029 - 0.0001537 * t)
}

fn eccentricity(t: f64) -> f64 {
    0.016708634 - t * (0.000042037 + 0.0000001267 * t)
}

fn sun_equation_of_center(t: f64) -> f64 {
    let m = geom_mean_anomaly(t).to_radians();
    m.sin() * (1.914602 - t * (0.004817 + 0.000014 * t)) + (2.0 * m).sin() * (0.019993 - 0.000101 * t) + (3.0 * m).sin() * 0.000289
}

fn apparent_long(t: f64) -> f64 {
    let true_long = geom_mean_long(t) + sun_equation_of_center(t);
    let omega = 125.04 - 1934.136 * t;
    true_long - 0.00569 - 0.00478 * omega.to_radians().sin()
}

fn obliquity_corrected(t: f64) -> f64 {
    let seconds = 21.448 - t * (46.815 + t * (0.00059 - t * 0.001813));
    let e0 = 23.0 + (26.0 + seconds / 60.0) / 60.0;
    let omega = 125.04 - 1934.136 * t;
    e0 + 0.00256 * omega.to_radians().cos()
}

fn declination(t: f64) -> f64 {
    let e = obliquity_corrected(t).to_radians();
    (e.sin() * apparent_long(t).to_radians().sin()).asin().to_degrees()
}

/// Cosine of the sunrise hour angle (standard 90.833 degrees zenith), unclamped.
fn cos_hour_angle(lat: f64, decl: f64) -> f64 {
    let (la, de) = (lat.to_radians(), decl.to_radians());
    90.833f64.to_radians().cos() / (la.cos() * de.cos()) - la.tan() * de.tan()
}

/// Minutes after 0h UT of the date `jd` refers to; may fall outside 0..1440.
fn event_minutes(rise: bool, jd: f64, lat: f64, lon: f64) -> Option<f64> {
    let pass = |jd: f64| {
        let t = julian_century(jd);
        let c = cos_hour_angle(lat, declination(t));
        if !(-1.0..=1.0).contains(&c) {
            return None;
        }
        let ha = c.acos().to_degrees();
        let delta = lon + if rise { ha } else { -ha };
        Some(720.0 - 4.0 * delta - equation_of_time(t))
    };
    let first = pass(jd)?;
    pass(jd + first / 1440.0)
}

fn polar_state(jd: f64, lat: f64) -> Polar {
    let c = cos_hour_angle(lat, declination(julian_century(jd + 0.5)));
    if c > 1.0 {
        Polar::Night
    } else if c < -1.0 {
        Polar::Day
    } else {
        Polar::No
    }
}

/// Sun events falling on one local calendar day.
#[derive(Clone, Debug, PartialEq)]
pub struct SunDay<T> {
    pub rise: Option<T>,
    pub set: Option<T>,
    pub polar: Polar,
}

/// Sunrise and sunset on the local calendar day `date` in zone `tz` (`lat` north positive,
/// `lon` east positive).
pub fn sun_day<Tz: TimeZone>(date: NaiveDate, lat: f64, lon: f64, tz: &Tz) -> SunDay<DateTime<Tz>> {
    let mut rise = None;
    let mut set = None;
    // The UT date of an event can differ by one day from the local date.
    for off in -1..=1 {
        let utc_date = date + Duration::days(off);
        let jd = julian_day(utc_date);
        let midnight = Utc.from_utc_datetime(&utc_date.and_hms_opt(0, 0, 0).unwrap_or_default());
        for is_rise in [true, false] {
            let Some(m) = event_minutes(is_rise, jd, lat, lon) else { continue };
            let at = (midnight + Duration::milliseconds((m * 60_000.0).round() as i64)).with_timezone(tz);
            if at.date_naive() == date {
                if is_rise { rise = Some(at) } else { set = Some(at) }
            }
        }
    }
    let polar = if rise.is_none() && set.is_none() { polar_state(julian_day(date), lat) } else { Polar::No };
    SunDay { rise, set, polar }
}

/// The next event after `now` as (is_sunrise, time), looking up to two days ahead.
pub fn next_event(now: DateTime<Local>, lat: f64, lon: f64) -> Option<(bool, DateTime<Local>)> {
    for off in 0..3 {
        let day = sun_day(now.date_naive() + Duration::days(off), lat, lon, &Local);
        let mut evs: Vec<(bool, DateTime<Local>)> = day.rise.map(|t| (true, t)).into_iter().chain(day.set.map(|t| (false, t))).collect();
        evs.sort_by_key(|e| e.1);
        if let Some(e) = evs.into_iter().find(|e| e.1 > now) {
            return Some(e);
        }
    }
    None
}

fn fmt_time(t: &DateTime<Local>, h24: bool) -> String {
    t.format(if h24 { "%H:%M" } else { "%-I:%M %p" }).to_string()
}

// ---------------------------------------------------------------- widget

pub struct SunTimes {
    kind: Kind,
}

fn fmt_countdown(mins: i64) -> String {
    let m = mins.max(0);
    let (h, m) = (m / 60, m % 60);
    if h > 0 { format!("in {h}h {m:02}m") } else { format!("in {m}m") }
}

/// Which event the dock's value counts to.
fn next_label(env: &Env, cfg: &SunCfg) -> &'static str {
    match cfg.place().and_then(|(lat, lon)| next_event(env.now, lat, lon)) {
        Some((true, _)) => "Sunrise",
        Some((false, _)) => "Sunset",
        None => "Sun",
    }
}

/// How far the day, or the night, has got from the last sun event to the next one.
fn elapsed_share(now: DateTime<Local>, lat: f64, lon: f64) -> f32 {
    let Some((rise, next)) = next_event(now, lat, lon) else { return 0.0 };
    // The event before a sunset is that day's sunrise, and before a sunrise the last sunset.
    let last = (0..=2).find_map(|back| {
        let day = sun_day(now.date_naive() - Duration::days(back), lat, lon, &Local);
        let at = if rise { day.set } else { day.rise };
        at.filter(|at| *at <= now)
    });
    let Some(last) = last else { return 0.0 };
    let whole = (next - last).num_seconds().max(1) as f32;
    ((now - last).num_seconds() as f32 / whole).clamp(0.0, 1.0)
}

fn bar_text(env: &Env, cfg: &SunCfg) -> String {
    let Some((lat, lon)) = cfg.place() else { return String::new() };
    match next_event(env.now, lat, lon) {
        Some((rise, t)) => {
            let arrow = if rise { "\u{2191}" } else { "\u{2193}" };
            if cfg.show_countdown {
                let mins = (t - env.now).num_minutes();
                format!("{arrow} {}", fmt_countdown(mins))
            } else {
                format!("{arrow} {}", fmt_time(&t, env.cfg.clock_24h))
            }
        }
        None => match sun_day(env.now.date_naive(), lat, lon, &Local).polar {
            Polar::Day => "Polar day".into(),
            Polar::Night => "Polar night".into(),
            Polar::No => String::new(),
        },
    }
}

impl Widget for SunTimes {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn attach(&mut self, env: &Env) {
        if env.cfg.opt::<SunCfg>(self.kind.id()).automatic() {
            locate();
        }
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let cfg = env.cfg.opt::<SunCfg>(self.kind.id());
        let text = bar_text(env, &cfg);
        if text.is_empty() {
            return icon_cell(env);
        }
        cfg.look.width(env, &text, next_label(env, &cfg))
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let cfg = env.cfg.opt::<SunCfg>(self.kind.id());
        let text = bar_text(env, &cfg);
        let icon = SUN_ICONS[usize::from(cfg.look.icon).min(SUN_ICONS.len() - 1)];
        if text.is_empty() {
            cv.icon(icon, r.cx(), r.cy(), env.icon, if cfg.place().is_some() { env.t.icon() } else { env.t.icon3() }, false);
            return;
        }
        let frac = cfg.place().map_or(0.0, |(lat, lon)| elapsed_share(env.now, lat, lon));
        let read = reading::Reading { icon, text: &text, label: next_label(env, &cfg), frac, over: false };
        cfg.look.draw(cv, r, env, &read);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left {
            panel::open(self.kind, Box::new(SunPanel::new(self.kind)));
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let cfg = env.cfg.opt::<SunCfg>(self.kind.id());
        let Some((lat, lon)) = cfg.place() else {
            return Some("Sunrise and sunset: click to set your location".into());
        };
        let d = sun_day(env.now.date_naive(), lat, lon, &Local);
        Some(day_summary(&d, env.cfg.clock_24h))
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        // Asked again when stale; `refresh` drops the calls in between.
        if matches!(n, Note::Tick | Note::Setting | Note::Power) && env.cfg.opt::<SunCfg>(self.kind.id()).automatic() {
            locate();
        }
        matches!(n, Note::Tick | Note::Setting | Note::Event(Event::Data { kind: Kind::SunTimes, .. }))
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        let cfg = env.cfg.opt::<SunCfg>(self.kind.id());
        let (lat, lon) = cfg.place()?;
        if cfg.show_countdown {
            use chrono::Timelike;
            return Some(super::clock::ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), false));
        }
        let midnight = (env.now.date_naive() + Duration::days(1)).and_hms_opt(0, 0, 0).and_then(|m| Local.from_local_datetime(&m).earliest());
        let next = [next_event(env.now, lat, lon).map(|e| e.1), midnight].into_iter().flatten().min()?;
        let ms = (next - env.now).num_milliseconds() + 1000;
        Some(ms.clamp(1000, 6 * 3600 * 1000) as u32)
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let cfg = env.cfg.opt::<SunCfg>(self.kind.id());
        vec![MenuItem::new(1, "Show countdown", cfg.show_countdown)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == 1 {
            let kind_id = self.kind.id();
            app::update_config(move |c| {
                let mut v: SunCfg = c.opt(kind_id);
                v.show_countdown = !v.show_countdown;
                c.set_opt(kind_id, &v);
            });
        }
        false
    }
}

fn day_summary(d: &SunDay<DateTime<Local>>, h24: bool) -> String {
    match (&d.rise, &d.set) {
        (Some(r), Some(s)) => format!("Sunrise {}, sunset {}", fmt_time(r, h24), fmt_time(s, h24)),
        (Some(r), None) => format!("Sunrise {}, no sunset today", fmt_time(r, h24)),
        (None, Some(s)) => format!("No sunrise today, sunset {}", fmt_time(s, h24)),
        (None, None) => match d.polar {
            Polar::Day => "Polar day: the sun stays up".into(),
            Polar::Night => "Polar night: the sun stays down".into(),
            Polar::No => "No sun events today".into(),
        },
    }
}

// ---------------------------------------------------------------- panel

/// Today's times and where they are for. The location itself is set in the widget's settings.
pub struct SunPanel {
    kind: Kind,
    hover_settings: bool,
}

const W: f32 = 270.0;
const H: f32 = 178.0;

impl SunPanel {
    fn new(kind: Kind) -> Self {
        SunPanel { kind, hover_settings: false }
    }

    fn settings_rect(r: Rect) -> Rect {
        Rect::new(r.right() - ui::PAD - 24.0, r.y + 140.0, 28.0, 28.0)
    }
}

impl Panel for SunPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (W, H)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        ui::title(cv, Rect::new(x, r.y + 12.0, w, 24.0), "Sunrise and sunset", env);
        let cfg = env.cfg.opt::<SunCfg>(self.kind.id());
        let source = if let Some((lat, lon)) = cfg.place() {
            let d = sun_day(env.now.date_naive(), lat, lon, &Local);
            let h24 = env.cfg.clock_24h;
            let next = next_event(env.now, lat, lon);
            let show = |label: &str, v: Option<&DateTime<Local>>, icon: &str, y: f32, rising: bool| {
                // The one coming up is picked out.
                let ink = if next.is_some_and(|(r, _)| r == rising) { t.accent } else { t.text };
                cv.icon(icon, x + 10.0, y + 14.0, 18.0, ink, false);
                cv.text(label, Rect::new(x + 30.0, y, 90.0, 28.0), ui::BODY, 400, t.text, Align::Leading);
                let txt = v.map(|t| fmt_time(t, h24)).unwrap_or_else(|| "none".into());
                cv.text(&txt, Rect::new(x + 120.0, y, w - 120.0, 28.0), ui::BODY, 600, ink, Align::Trailing);
            };
            show("Sunrise", d.rise.as_ref(), "wb_sunny", r.y + 44.0, true);
            show("Sunset", d.set.as_ref(), "bedtime", r.y + 72.0, false);
            let len = match (&d.rise, &d.set) {
                (Some(a), Some(b)) => {
                    let m = (*b - *a).num_minutes();
                    format!("Daylight {} h {} m", m / 60, m % 60)
                }
                _ => day_summary(&d, h24),
            };
            let soon = next.map(|(rise, at)| format!("{} {}", if rise { "Sunrise" } else { "Sunset" }, fmt_countdown((at - env.now).num_minutes())));
            cv.text(&len, Rect::new(x, r.y + 106.0, w, 18.0), ui::SMALL, 500, t.text2, Align::Leading);
            if let Some(soon) = soon {
                cv.text(&soon, Rect::new(x, r.y + 106.0, w, 18.0), ui::SMALL, 500, t.text2, Align::Trailing);
            }
            if cfg.automatic() { source_text(location::current().as_ref()) } else { format!("{lat:.2}, {lon:.2}") }
        } else {
            cv.text("No location yet.", Rect::new(x, r.y + 44.0, w, 28.0), ui::BODY, 400, t.text2, Align::Leading);
            "Set one in settings".into()
        };
        cv.fill_rect(Rect::new(x, r.y + 132.0, w, 1.0), t.line);
        let gear = Self::settings_rect(r);
        cv.text(&source, Rect::new(x, gear.y, gear.x - x - 4.0, gear.h), ui::SMALL, 400, t.text2, Align::Leading);
        ui::icon_button(cv, gear, "settings", false, self.hover_settings, env);
        if self.hover_settings {
            ui::tip(cv, gear, "Location settings", r, env);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn != Btn::Left || !Self::settings_rect(r).contains(at) {
            return Reply::None;
        }
        let kind = self.kind;
        app::defer(move || crate::dock::customize::open_widget(kind));
        Reply::Close
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.is_some_and(|p| Self::settings_rect(r).contains(p));
        let changed = h != self.hover_settings;
        self.hover_settings = h;
        Reply::redraw(changed)
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        match n {
            Note::Tick | Note::Setting | Note::Event(Event::Data { kind: Kind::SunTimes, .. }) => Reply::Redraw,
            _ => Reply::None,
        }
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        use chrono::Timelike;
        Some(super::clock::ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Timelike};

    fn minutes(t: &DateTime<FixedOffset>) -> i64 {
        (t.hour() * 60 + t.minute()) as i64
    }

    fn check(lat: f64, lon: f64, off_h: i32, date: (i32, u32, u32), rise: (i64, i64), set: (i64, i64)) {
        let tz = FixedOffset::east_opt(off_h * 3600).unwrap();
        let d = sun_day(NaiveDate::from_ymd_opt(date.0, date.1, date.2).unwrap(), lat, lon, &tz);
        let (r, s) = (minutes(&d.rise.unwrap()), minutes(&d.set.unwrap()));
        assert!((r - (rise.0 * 60 + rise.1)).abs() <= 2, "sunrise {r}");
        assert!((s - (set.0 * 60 + set.1)).abs() <= 2, "sunset {s}");
    }

    #[test]
    fn matches_published_times() {
        // London, 2024-06-21 (BST): 04:43 / 21:21.
        check(51.5072, -0.1276, 1, (2024, 6, 21), (4, 43), (21, 21));
        // New York, 2024-06-21 (EDT): 05:25 / 20:31.
        check(40.7128, -74.0060, -4, (2024, 6, 21), (5, 25), (20, 31));
    }

    #[test]
    fn polar_day_and_night() {
        let tz = FixedOffset::east_opt(3600).unwrap();
        let summer = sun_day(NaiveDate::from_ymd_opt(2024, 6, 21).unwrap(), 78.22, 15.65, &tz);
        assert!(summer.rise.is_none() && summer.set.is_none() && summer.polar == Polar::Day);
        let winter = sun_day(NaiveDate::from_ymd_opt(2024, 12, 21).unwrap(), 78.22, 15.65, &tz);
        assert_eq!(winter.polar, Polar::Night);
    }

    #[test]
    fn local_day_filter_crosses_utc_midnight() {
        // Auckland (UTC+13 in January): sunrise is the previous UT date but the same local day.
        let tz = FixedOffset::east_opt(13 * 3600).unwrap();
        let d = sun_day(NaiveDate::from_ymd_opt(2024, 1, 15).unwrap(), -36.85, 174.76, &tz);
        let (r, s) = (d.rise.unwrap(), d.set.unwrap());
        assert_eq!(r.date_naive(), NaiveDate::from_ymd_opt(2024, 1, 15).unwrap());
        assert!(minutes(&r) < 6 * 60 + 30 && minutes(&s) > 20 * 60);
    }

    /// `SUIDOCK_FRAMES=<dir> cargo test sun_panel_snapshot -- --ignored`
    #[test]
    #[ignore]
    fn sun_panel_snapshot() {
        if std::env::var_os("SUIDOCK_FRAMES").is_none() {
            return;
        }
        let gpu = crate::render::Gpu::new(false).unwrap();
        let cfg = crate::config::Config::default();
        let env = crate::widgets::focus::test_env(&crate::theme::DARK, &cfg);
        let p = SunPanel::new(Kind::SunTimes);
        crate::widgets::focus::shoot(&gpu, "sun-panel", &p, &env);
        std::mem::forget(gpu);
    }

    #[test]
    fn julian_day_epoch() {
        assert_eq!(julian_day(NaiveDate::from_ymd_opt(2000, 1, 1).unwrap()), 2451544.5);
    }

    #[test]
    fn sun_cfg_defaults_and_serde() {
        let def = SunCfg::default();
        assert!(!def.set && def.lat == 0.0 && def.lon == 0.0 && !def.show_countdown);

        let partial: SunCfg = serde_json::from_str(r#"{"set":true,"lat":48.85,"lon":2.35}"#).unwrap();
        assert!(partial.set && !partial.show_countdown);

        // New installs go automatic; saved coordinates stay as typed.
        assert!(def.automatic() && !partial.automatic());

        let custom = SunCfg { set: true, lat: 48.85, lon: 2.35, show_countdown: true, auto: Some(true), ..Default::default() };
        assert!(custom.automatic());
        let back: SunCfg = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }
}
