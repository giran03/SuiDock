//! Sunrise / sunset from the NOAA solar position formulas (pure Rust, no network, no
//! geolocation). The location is typed in by the user (two text fields in the panel) and
//! kept in `cfg.opt("sun_times")`.
//!
//! Bar: `wb_twilight` and the next event ("↑ 06:41" / "↓ 19:12"). Ticks at the next event
//! or at midnight. Polar day and polar night are handled.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_RETURN, VK_TAB};

use super::ui::{self, TextField};
use super::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::dock::panel::{self, Panel, Reply};
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};

pub fn create(kind: Kind) -> Box<dyn Widget> {
    Box::new(SunTimes { kind })
}

/// User location. `set` is false until the user saved coordinates once.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SunCfg {
    pub set: bool,
    pub lat: f64,
    pub lon: f64,
    pub show_countdown: bool,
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

fn parse_coord(s: &str, max: f64) -> Option<f64> {
    let v: f64 = s.trim().replace(',', ".").parse().ok()?;
    (v.is_finite() && v.abs() <= max).then_some(v)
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

fn bar_text(env: &Env, cfg: &SunCfg) -> String {
    if !cfg.set {
        return String::new();
    }
    match next_event(env.now, cfg.lat, cfg.lon) {
        Some((rise, t)) => {
            let arrow = if rise { "\u{2191}" } else { "\u{2193}" };
            if cfg.show_countdown {
                let mins = (t - env.now).num_minutes();
                format!("{arrow} {}", fmt_countdown(mins))
            } else {
                format!("{arrow} {}", fmt_time(&t, env.cfg.clock_24h))
            }
        }
        None => match sun_day(env.now.date_naive(), cfg.lat, cfg.lon, &Local).polar {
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

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let text = bar_text(env, &env.cfg.opt::<SunCfg>(self.kind.id()));
        if text.is_empty() {
            return icon_cell(env);
        }
        10.0 + env.icon + 6.0 + env.measure(&text, crate::render::text::Font::Text, 13.0, 600) + 10.0
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let cfg = env.cfg.opt::<SunCfg>(self.kind.id());
        let text = bar_text(env, &cfg);
        if text.is_empty() {
            cv.icon("wb_twilight", r.cx(), r.cy(), env.icon, if cfg.set { env.t.text } else { env.t.text3 }, false);
            return;
        }
        cv.icon("wb_twilight", r.x + 10.0 + env.icon / 2.0, r.cy(), env.icon, env.t.text2, false);
        let x = r.x + 10.0 + env.icon + 6.0;
        cv.text(&text, Rect::new(x, r.y, r.right() - x, r.h), 13.0, 600, env.t.text, Align::Leading);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn == Btn::Left {
            panel::open(self.kind, Box::new(SunPanel::new(env, self.kind)));
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let cfg = env.cfg.opt::<SunCfg>(self.kind.id());
        if !cfg.set {
            return Some("Sunrise and sunset: click to set your location".into());
        }
        let d = sun_day(env.now.date_naive(), cfg.lat, cfg.lon, &Local);
        Some(day_summary(&d, env.cfg.clock_24h))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        matches!(n, Note::Tick | Note::Setting)
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        let cfg = env.cfg.opt::<SunCfg>(self.kind.id());
        if !cfg.set {
            return None;
        }
        if cfg.show_countdown {
            use chrono::Timelike;
            return Some(super::clock::ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), false));
        }
        let midnight = (env.now.date_naive() + Duration::days(1)).and_hms_opt(0, 0, 0).and_then(|m| Local.from_local_datetime(&m).earliest());
        let next = [next_event(env.now, cfg.lat, cfg.lon).map(|e| e.1), midnight].into_iter().flatten().min()?;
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
            crate::app::update_config(move |c| {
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

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Lat,
    Lon,
}

pub struct SunPanel {
    kind: Kind,
    lat: TextField,
    lon: TextField,
    focus: Field,
    error: bool,
    hover_save: bool,
}

const W: f32 = 300.0;
const FIELD_H: f32 = 34.0;

impl SunPanel {
    fn new(env: &Env, kind: Kind) -> Self {
        let cfg = env.cfg.opt::<SunCfg>(kind.id());
        let (mut lat, mut lon) = (TextField::new(false), TextField::new(false));
        if cfg.set {
            lat.set(&format!("{:.4}", cfg.lat));
            lon.set(&format!("{:.4}", cfg.lon));
        }
        SunPanel { kind, lat, lon, focus: Field::Lat, error: false, hover_save: false }
    }

    fn rects(&self, r: Rect) -> (Rect, Rect, Rect, Rect) {
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        let y = r.y + 150.0;
        (Rect::new(x, y, w, FIELD_H), Rect::new(x, y + 56.0, w, FIELD_H), Rect::new(x, y + 104.0, 90.0, 30.0), Rect::new(x, y, w, 0.0))
    }

    fn save(&mut self) -> Reply {
        let (Some(lat), Some(lon)) = (parse_coord(&self.lat.text, 90.0), parse_coord(&self.lon.text, 180.0)) else {
            self.error = true;
            return Reply::Redraw;
        };
        let id = self.kind.id();
        crate::app::update_config(move |c| {
            let mut v: SunCfg = c.opt(id);
            v.set = true;
            v.lat = lat;
            v.lon = lon;
            c.set_opt(id, &v);
        });
        Reply::Close
    }

    fn active(&mut self) -> &mut TextField {
        if self.focus == Field::Lat { &mut self.lat } else { &mut self.lon }
    }
}

impl Panel for SunPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (W, 150.0 + 104.0 + 30.0 + 14.0)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        ui::title(cv, Rect::new(x, r.y + 12.0, w, 24.0), "Sunrise and sunset", env);
        let cfg = env.cfg.opt::<SunCfg>(self.kind.id());
        if cfg.set {
            let d = sun_day(env.now.date_naive(), cfg.lat, cfg.lon, &Local);
            let h24 = env.cfg.clock_24h;
            let show = |label: &str, v: Option<&DateTime<Local>>, icon: &str, y: f32| {
                cv.icon(icon, x + 10.0, y + 14.0, 18.0, t.text2, false);
                cv.text(label, Rect::new(x + 30.0, y, 90.0, 28.0), ui::BODY, 400, t.text, Align::Leading);
                let txt = v.map(|t| fmt_time(t, h24)).unwrap_or_else(|| "none".into());
                cv.text(&txt, Rect::new(x + 120.0, y, w - 120.0, 28.0), ui::BODY, 600, t.text, Align::Trailing);
            };
            show("Sunrise", d.rise.as_ref(), "wb_sunny", r.y + 42.0);
            show("Sunset", d.set.as_ref(), "bedtime", r.y + 70.0);
            let len = match (&d.rise, &d.set) {
                (Some(a), Some(b)) => {
                    let m = (*b - *a).num_minutes();
                    format!("Daylight {} h {} m", m / 60, m % 60)
                }
                _ => day_summary(&d, h24),
            };
            ui::caption(cv, Rect::new(x, r.y + 102.0, w, 20.0), &len, env);
        } else {
            ui::caption(cv, Rect::new(x, r.y + 44.0, w, 40.0), "Enter your coordinates. Nothing leaves this PC.", env);
        }
        let (lat, lon, save, _) = self.rects(r);
        ui::caption(cv, Rect::new(x, lat.y - 20.0, w, 18.0), "Latitude (north +)", env);
        ui::caption(cv, Rect::new(x, lon.y - 20.0, w, 18.0), "Longitude (east +)", env);
        self.lat.draw(cv, lat, "48.8566", self.focus == Field::Lat, env);
        self.lon.draw(cv, lon, "2.3522", self.focus == Field::Lon, env);
        ui::button(cv, save, "Save", Some("check"), true, self.hover_save, env);
        if self.error {
            cv.text("Latitude -90..90, longitude -180..180", Rect::new(save.right() + 8.0, save.y, w - save.w - 8.0, save.h), ui::SMALL, 400, t.danger, Align::Leading);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        let (lat, lon, save, _) = self.rects(r);
        if save.contains(at) {
            return self.save();
        }
        if lat.contains(at) {
            self.focus = Field::Lat;
        } else if lon.contains(at) {
            self.focus = Field::Lon;
        } else {
            return Reply::None;
        }
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.is_some_and(|p| self.rects(r).2.contains(p));
        let changed = h != self.hover_save;
        self.hover_save = h;
        Reply::redraw(changed)
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        match VIRTUAL_KEY(vk) {
            VK_TAB => {
                self.focus = if self.focus == Field::Lat { Field::Lon } else { Field::Lat };
                Reply::Redraw
            }
            VK_RETURN => self.save(),
            _ => {
                self.error = false;
                Reply::redraw(self.active().key(vk, mods))
            }
        }
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        self.error = false;
        Reply::redraw(self.active().char(c))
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

    #[test]
    fn coordinates_parse() {
        assert_eq!(parse_coord(" 48,85 ", 90.0), Some(48.85));
        assert_eq!(parse_coord("91", 90.0), None);
        assert_eq!(parse_coord("abc", 180.0), None);
        assert_eq!(parse_coord("NaN", 180.0), None);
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

        let custom = SunCfg { set: true, lat: 48.85, lon: 2.35, show_countdown: true };
        let back: SunCfg = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }
}
