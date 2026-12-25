//! World clocks. The user list `{label, tz}` lives in `cfg.opt("world_clock")`, where `tz` is
//! a Windows time zone id ("Tokyo Standard Time"). Conversion uses the OS (no tz database
//! crate): `EnumDynamicTimeZoneInformation` lists the zones on a worker thread at attach,
//! `SystemTimeToTzSpecificLocalTimeEx` converts. The bar shows up to two "TOK 18:42" items,
//! or cycles through every clock one at a time;
//! the panel lists all of them with the offset against local time and has an add row that
//! filters the Windows zone list by display name.

use std::rc::Rc;

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, Timelike, Utc};
use serde::{Deserialize, Serialize};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows::Win32::System::Time::{EnumDynamicTimeZoneInformation, SystemTimeToTzSpecificLocalTimeEx, DYNAMIC_TIME_ZONE_INFORMATION};

use super::clock::ms_to_boundary;
use super::ui::{self, TextField};
use super::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::dock::panel::{self, Panel, Reply};
use crate::events::{self, Event};
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};

pub fn create(kind: Kind) -> Box<dyn Widget> {
    Box::new(WorldClock { kind, zones: None, step: 0, held: None })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub label: String,
    /// Windows time zone id.
    pub tz: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorldCfg {
    pub zones: Vec<Entry>,
    pub show_offset: bool,
    /// One clock at a time, moving through all of them.
    pub cycle: bool,
    pub cycle_secs: u32,
}

impl Default for WorldCfg {
    fn default() -> Self {
        WorldCfg { zones: Vec::new(), show_offset: false, cycle: false, cycle_secs: 10 }
    }
}

/// The intervals the settings offer, in seconds.
pub const CYCLE_SECS: [u32; 4] = [5, 10, 30, 60];
/// How long one clock takes to slide out for the next.
const SLIDE_MS: u64 = 300;

impl WorldCfg {
    fn interval_ms(&self) -> u64 {
        u64::from(self.cycle_secs.clamp(2, 3600)) * 1000
    }
}

/// The clock showing at `now_ms`, `step` turns of the wheel past where time alone puts it.
fn cycle_index(now_ms: u64, interval_ms: u64, step: i64, n: usize) -> usize {
    ((now_ms / interval_ms) as i64 + step).rem_euclid(n.max(1) as i64) as usize
}

/// "+1d" or "-1d" when it is another day there.
fn day_shift(there: NaiveDate, here: NaiveDate) -> Option<String> {
    let d = (there - here).num_days();
    (d != 0).then(|| format!("{d:+}d"))
}

#[derive(Clone)]
pub struct ZoneInfo {
    pub id: String,
    pub display: String,
    tzi: DYNAMIC_TIME_ZONE_INFORMATION,
}

/// Worker result: every zone Windows knows.
struct ZoneList(Vec<ZoneInfo>);

// ---------------------------------------------------------------- zones

fn wide_to_string(w: &[u16]) -> String {
    let n = w.iter().position(|c| *c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..n])
}

fn registry_display(key: &str) -> Option<String> {
    let sub = HSTRING::from(format!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Time Zones\\{key}"));
    let mut buf = [0u16; 256];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let err = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, &sub, w!("Display"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) };
    (err.0 == 0).then(|| wide_to_string(&buf))
}

fn enumerate_zones() -> Vec<ZoneInfo> {
    let mut out = Vec::new();
    for i in 0..512 {
        let mut tzi = DYNAMIC_TIME_ZONE_INFORMATION::default();
        if unsafe { EnumDynamicTimeZoneInformation(i, &mut tzi) } != 0 {
            break;
        }
        let id = wide_to_string(&tzi.TimeZoneKeyName);
        if id.is_empty() {
            continue;
        }
        let display = registry_display(&id).filter(|d| !d.is_empty()).unwrap_or_else(|| wide_to_string(&tzi.StandardName));
        out.push(ZoneInfo { id, display, tzi });
    }
    out.sort_by(|a, b| a.display.cmp(&b.display));
    out
}

/// Indices of zones whose display name or id contains every word of `query`.
pub fn filter_zones(zones: &[ZoneInfo], query: &str, limit: usize) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    if words.is_empty() {
        return Vec::new();
    }
    zones
        .iter()
        .enumerate()
        .filter(|(_, z)| {
            let hay = format!("{} {}", z.display, z.id).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .map(|(i, _)| i)
        .take(limit)
        .collect()
}

/// "(UTC+09:00) Osaka, Sapporo, Tokyo" -> "Osaka".
pub fn city_from_display(display: &str) -> String {
    let rest = display.split_once(')').map(|x| x.1).unwrap_or(display).trim();
    rest.split(',').next().unwrap_or(rest).split('(').next().unwrap_or(rest).trim().to_string()
}

/// Short bar label: up to 4 characters stay, longer names become their first 3 letters.
pub fn abbreviate(label: &str) -> String {
    let l = label.trim();
    let n = if l.chars().count() <= 4 { l.chars().count() } else { 3 };
    l.chars().take(n).collect::<String>().to_uppercase()
}

fn to_systemtime(t: DateTime<Utc>) -> SYSTEMTIME {
    SYSTEMTIME {
        wYear: t.year() as u16,
        wMonth: t.month() as u16,
        wDayOfWeek: t.weekday().num_days_from_sunday() as u16,
        wDay: t.day() as u16,
        wHour: t.hour() as u16,
        wMinute: t.minute() as u16,
        wSecond: t.second() as u16,
        wMilliseconds: 0,
    }
}

/// Wall-clock time in `zone` at the UTC instant `now`.
pub fn time_in(zone: &ZoneInfo, now: DateTime<Utc>) -> Option<NaiveDateTime> {
    let utc = to_systemtime(now);
    let mut local = SYSTEMTIME::default();
    unsafe { SystemTimeToTzSpecificLocalTimeEx(Some(&zone.tzi), &utc, &mut local).ok()? };
    NaiveDate::from_ymd_opt(local.wYear as i32, local.wMonth as u32, local.wDay as u32)?.and_hms_opt(local.wHour as u32, local.wMinute as u32, local.wSecond as u32)
}

/// "+8 h", "-5 h", "+5:30 h", "same time".
pub fn fmt_offset(minutes: i64) -> String {
    if minutes == 0 {
        return "same time".to_string();
    }
    let sign = if minutes < 0 { '-' } else { '+' };
    let (h, m) = (minutes.abs() / 60, minutes.abs() % 60);
    if m == 0 { format!("{sign}{h} h") } else { format!("{sign}{h}:{m:02} h") }
}

fn is_day(hour: u32) -> bool {
    (6..18).contains(&hour)
}

fn fmt_clock(t: &NaiveDateTime, h24: bool) -> String {
    t.format(if h24 { "%H:%M" } else { "%-I:%M %p" }).to_string()
}

/// Whole minutes between two wall clocks. Rounded: `there` has no milliseconds, so
/// cutting the difference short would show +1 h as "+0:59 h".
fn offset_minutes(there: NaiveDateTime, here: NaiveDateTime) -> i64 {
    ((there - here).num_milliseconds() as f64 / 60_000.0).round() as i64
}

/// One resolved row.
struct Row {
    label: String,
    time: NaiveDateTime,
    offset: i64,
}

fn resolve(entries: &[Entry], zones: &[ZoneInfo], now: DateTime<Local>) -> Vec<Option<Row>> {
    let utc = now.with_timezone(&Utc);
    let here = now.naive_local();
    entries
        .iter()
        .map(|e| {
            let z = zones.iter().find(|z| z.id.eq_ignore_ascii_case(&e.tz))?;
            let time = time_in(z, utc)?;
            let offset = offset_minutes(time, here);
            Some(Row { label: e.label.clone(), time, offset })
        })
        .collect()
}

// ---------------------------------------------------------------- widget

pub struct WorldClock {
    kind: Kind,
    zones: Option<Rc<Vec<ZoneInfo>>>,
    /// Cycling: wheel turns away from the time-given clock.
    step: i64,
    /// Cycling: the clock held still while the pointer is over the widget.
    held: Option<usize>,
}

const ICON: f32 = 15.0;

impl WorldClock {
    fn items(&self, env: &Env) -> Vec<String> {
        let (Some(zones), cfg) = (&self.zones, env.cfg.opt::<WorldCfg>(self.kind.id())) else { return Vec::new() };
        let h24 = env.cfg.clock_24h;
        resolve(&cfg.zones[..cfg.zones.len().min(2)], zones, env.now)
            .into_iter()
            .flatten()
            .map(|r| {
                if cfg.show_offset {
                    format!("{} {} ({})", abbreviate(&r.label), fmt_clock(&r.time, h24), fmt_offset(r.offset))
                } else {
                    format!("{} {}", abbreviate(&r.label), fmt_clock(&r.time, h24))
                }
            })
            .collect()
    }
}

impl WorldClock {
    /// Every clock, when the widget shows one at a time and there is one to show.
    fn cycling(&self, env: &Env) -> Option<(WorldCfg, Vec<Row>)> {
        let cfg = env.cfg.opt::<WorldCfg>(self.kind.id());
        if !cfg.cycle {
            return None;
        }
        let rows: Vec<Row> = resolve(&cfg.zones, self.zones.as_ref()?, env.now).into_iter().flatten().collect();
        (!rows.is_empty()).then_some((cfg, rows))
    }

    fn shown(&self, cfg: &WorldCfg, n: usize, now: DateTime<Local>) -> usize {
        self.held.filter(|i| *i < n).unwrap_or_else(|| cycle_index(now.timestamp_millis().max(0) as u64, cfg.interval_ms(), self.step, n))
    }

    /// How far into a slide the widget is, None when it holds still.
    fn slide(&self, cfg: &WorldCfg, n: usize, now: DateTime<Local>) -> Option<f32> {
        let into = now.timestamp_millis().max(0) as u64 % cfg.interval_ms();
        (n > 1 && self.held.is_none() && into < SLIDE_MS).then(|| into as f32 / SLIDE_MS as f32)
    }

    /// The name line and the time line of one clock. A low bar puts both on one line.
    fn lines(cfg: &WorldCfg, row: &Row, env: &Env) -> (String, String) {
        let mut name = row.label.clone();
        if cfg.show_offset {
            name = format!("{name} {}", fmt_offset(row.offset));
        }
        if let Some(d) = day_shift(row.time.date(), env.now.date_naive()) {
            name = format!("{name} {d}");
        }
        (name, fmt_clock(&row.time, env.cfg.clock_24h))
    }

    fn one_width(cfg: &WorldCfg, row: &Row, env: &Env) -> f32 {
        let (name, time) = Self::lines(cfg, row, env);
        let text = if env.bar >= 40.0 {
            env.measure(&name, Font::Text, 10.5, 500).max(env.measure(&time, Font::Text, 13.0, 600))
        } else {
            env.measure(&format!("{name}  {time}"), Font::Text, 12.5, 600)
        };
        (5.0 + ICON + 6.0 + text + 7.0).ceil()
    }

    fn draw_one(cv: &mut Canvas, r: Rect, cfg: &WorldCfg, row: &Row, env: &Env) {
        let (name, time) = Self::lines(cfg, row, env);
        let icon = if is_day(row.time.hour()) { "wb_sunny" } else { "bedtime" };
        cv.icon(icon, r.x + 5.0 + ICON / 2.0, r.cy(), ICON, env.t.icon2(), false);
        let x = r.x + 5.0 + ICON + 6.0;
        let w = (r.right() - x).max(0.0);
        if env.bar >= 40.0 {
            cv.text(&name, Rect::new(x, r.cy() - 15.0, w, 14.0), 10.5, 500, env.t.text2, Align::Leading);
            cv.text(&time, Rect::new(x, r.cy() - 1.0, w, 17.0), 13.0, 600, env.t.text, Align::Leading);
        } else {
            cv.text(&format!("{name}  {time}"), Rect::new(x, r.y, w, r.h), 12.5, 600, env.t.text, Align::Leading);
        }
    }
}

impl Widget for WorldClock {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn attach(&mut self, _env: &Env) {
        let kind = self.kind;
        std::thread::spawn(move || events::post_data(kind, ZoneList(enumerate_zones())));
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        // As wide as the widest clock, so the dock holds still while they change.
        if let Some((cfg, rows)) = self.cycling(env) {
            return rows.iter().map(|r| Self::one_width(&cfg, r, env)).fold(0.0, f32::max).min(max);
        }
        let items = self.items(env);
        if items.is_empty() {
            return icon_cell(env);
        }
        let w: f32 = items.iter().map(|s| env.measure(s, Font::Text, 12.5, 600)).sum();
        w + 10.0 * items.len() as f32 + 8.0 * (items.len() - 1) as f32
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        if let Some((cfg, rows)) = self.cycling(env) {
            let i = self.shown(&cfg, rows.len(), env.now);
            let Some(p) = self.slide(&cfg, rows.len(), env.now) else {
                Self::draw_one(cv, r, &cfg, &rows[i], env);
                return;
            };
            // The last one leaves upward as the next rises into its place.
            let p = 1.0 - (1.0 - p).powi(3);
            let last = &rows[(i + rows.len() - 1) % rows.len()];
            cv.clip(r);
            Self::draw_one(cv, Rect { y: r.y - p * r.h, ..r }, &cfg, last, env);
            Self::draw_one(cv, Rect { y: r.y + (1.0 - p) * r.h, ..r }, &cfg, &rows[i], env);
            cv.unclip();
            return;
        }
        let items = self.items(env);
        if items.is_empty() {
            cv.icon("public", r.cx(), r.cy(), env.icon, env.t.icon2(), false);
            return;
        }
        let mut x = r.x + 5.0;
        for s in &items {
            let w = cv.measure(s, Font::Text, 12.5, 600);
            cv.text(s, Rect::new(x, r.y, w + 2.0, r.h), 12.5, 600, env.t.text, Align::Leading);
            x += w + 18.0;
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn == Btn::Left {
            let p = WorldPanel::new(env, self.kind, self.zones.clone());
            panel::open(self.kind, Box::new(p));
        }
        false
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, env: &Env) -> bool {
        let Some((cfg, rows)) = self.cycling(env) else { return false };
        // Toward the user is the next clock.
        let by = if delta < 0.0 { 1 } else { -1 };
        let next = (self.shown(&cfg, rows.len(), env.now) as i64 + by).rem_euclid(rows.len() as i64) as usize;
        self.held = Some(next);
        true
    }

    fn hover(&mut self, at: Option<Pt>, _r: Rect, env: &Env) -> bool {
        let Some((cfg, rows)) = self.cycling(env) else {
            self.held = None;
            return false;
        };
        if at.is_some() {
            if self.held.is_none() {
                self.held = Some(self.shown(&cfg, rows.len(), env.now));
            }
            return false;
        }
        // Carry on from the clock that was showing.
        let Some(held) = self.held.take() else { return false };
        let base = cycle_index(env.now.timestamp_millis().max(0) as u64, cfg.interval_ms(), 0, rows.len());
        self.step = held as i64 - base as i64;
        false
    }

    fn frame_ms(&self, env: &Env) -> Option<u32> {
        let (cfg, rows) = self.cycling(env)?;
        self.slide(&cfg, rows.len(), env.now).map(|_| 16)
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let zones = self.zones.as_ref()?;
        let cfg = env.cfg.opt::<WorldCfg>(self.kind.id());
        let rows: Vec<String> = resolve(&cfg.zones, zones, env.now).into_iter().flatten().map(|r| format!("{}  {}", r.label, fmt_clock(&r.time, env.cfg.clock_24h))).collect();
        (!rows.is_empty()).then(|| rows.join("\n"))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        match n {
            Note::Event(Event::Data { kind, data }) if *kind == self.kind => match data.downcast_ref::<ZoneList>() {
                Some(l) => {
                    self.zones = Some(Rc::new(l.0.clone()));
                    true
                }
                None => false,
            },
            Note::Tick | Note::Setting => true,
            _ => false,
        }
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        let cfg = env.cfg.opt::<WorldCfg>(self.kind.id());
        let minute = ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), false);
        let next = cfg.interval_ms() - env.now.timestamp_millis().max(0) as u64 % cfg.interval_ms();
        (!cfg.zones.is_empty()).then(|| if cfg.cycle && cfg.zones.len() > 1 { minute.min(next as u32) } else { minute })
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let cfg = env.cfg.opt::<WorldCfg>(self.kind.id());
        vec![MenuItem::new(1, "Show UTC offset", cfg.show_offset), MenuItem::new(2, "Cycle through clocks", cfg.cycle)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == 1 || id == 2 {
            let kind_id = self.kind.id();
            crate::app::update_config(move |c| {
                let mut v: WorldCfg = c.opt(kind_id);
                if id == 1 {
                    v.show_offset = !v.show_offset;
                } else {
                    v.cycle = !v.cycle;
                }
                c.set_opt(kind_id, &v);
            });
        }
        false
    }
}

// ---------------------------------------------------------------- panel

const W: f32 = 340.0;
const TOP: f32 = 44.0;
const MATCH_H: f32 = 30.0;
const MAX_MATCHES: usize = 5;
/// More would not fit on a small screen.
const MAX_CLOCKS: usize = 12;

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Delete(usize),
    Match(usize),
}

struct WorldPanel {
    kind: Kind,
    zones: Option<Rc<Vec<ZoneInfo>>>,
    entries: Vec<Entry>,
    field: TextField,
    hover: Option<Hit>,
}

impl WorldPanel {
    fn new(env: &Env, kind: Kind, zones: Option<Rc<Vec<ZoneInfo>>>) -> Self {
        WorldPanel { kind, zones, entries: env.cfg.opt::<WorldCfg>(kind.id()).zones, field: TextField::new(false), hover: None }
    }

    fn matches(&self) -> Vec<usize> {
        if self.full() {
            return Vec::new();
        }
        self.zones.as_ref().map(|z| filter_zones(z, &self.field.text, MAX_MATCHES)).unwrap_or_default()
    }

    fn full(&self) -> bool {
        self.entries.len() >= MAX_CLOCKS
    }

    /// Said under the field when what was typed leads nowhere.
    fn dead_end(&self) -> Option<&'static str> {
        if self.zones.is_none() || self.field.text.trim().is_empty() {
            None
        } else if self.full() {
            Some("Remove a clock to add another")
        } else {
            self.matches().is_empty().then_some("No matching time zone")
        }
    }

    fn list_h(&self) -> f32 {
        self.entries.len().max(1) as f32 * ui::ROW
    }

    fn field_rect(&self, r: Rect) -> Rect {
        Rect::new(r.x + ui::PAD, r.y + TOP + self.list_h() + 10.0, r.w - 2.0 * ui::PAD, 34.0)
    }

    fn row_rect(&self, r: Rect, i: usize) -> Rect {
        Rect::new(r.x + ui::PAD - 4.0, r.y + TOP + i as f32 * ui::ROW, r.w - 2.0 * ui::PAD + 8.0, ui::ROW)
    }

    fn delete_rect(&self, r: Rect, i: usize) -> Rect {
        let row = self.row_rect(r, i);
        Rect::new(row.right() - 30.0, row.cy() - 13.0, 26.0, 26.0)
    }

    fn match_rect(&self, r: Rect, i: usize) -> Rect {
        let f = self.field_rect(r);
        Rect::new(f.x - 4.0, f.bottom() + 4.0 + i as f32 * MATCH_H, f.w + 8.0, MATCH_H)
    }

    fn hit(&self, at: Pt, r: Rect) -> Option<Hit> {
        if let Some(i) = (0..self.entries.len()).find(|i| self.delete_rect(r, *i).contains(at)) {
            return Some(Hit::Delete(i));
        }
        (0..self.matches().len()).find(|i| self.match_rect(r, *i).contains(at)).map(Hit::Match)
    }

    fn persist(&self) {
        let id = self.kind.id();
        let entries = self.entries.clone();
        crate::app::update_config(move |c| {
            let mut v: WorldCfg = c.opt(id);
            v.zones = entries.clone();
            c.set_opt(id, &v);
        });
    }

    fn add_match(&mut self, i: usize) -> bool {
        let zone = self.matches().get(i).and_then(|zi| self.zones.as_ref().map(|z| z[*zi].clone()));
        zone.map(|z| self.add(&z)).is_some()
    }

    fn add(&mut self, zone: &ZoneInfo) {
        if !self.entries.iter().any(|e| e.tz == zone.id) {
            self.entries.push(Entry { label: city_from_display(&zone.display), tz: zone.id.clone() });
            self.persist();
        }
        self.field.set("");
    }
}

impl Panel for WorldPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        let lines = self.matches().len() + usize::from(self.dead_end().is_some());
        let m = lines as f32 * MATCH_H + if lines == 0 { 0.0 } else { 6.0 };
        (W, TOP + self.list_h() + 10.0 + 34.0 + m + 14.0)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        ui::title(cv, Rect::new(r.x + ui::PAD, r.y + 12.0, r.w - 2.0 * ui::PAD, 24.0), "World clocks", env);
        let rows = self.zones.as_ref().map(|z| resolve(&self.entries, z, env.now)).unwrap_or_default();
        if self.entries.is_empty() {
            ui::caption(cv, Rect::new(r.x + ui::PAD, r.y + TOP, r.w - 2.0 * ui::PAD, ui::ROW), "No clocks yet. Search a time zone below.", env);
        }
        for (i, e) in self.entries.iter().enumerate() {
            let row = self.row_rect(r, i);
            let del = self.delete_rect(r, i);
            ui::hover_fill(cv, row, matches!(self.hover, Some(Hit::Delete(j)) if j == i), env);
            match rows.get(i).and_then(|x| x.as_ref()) {
                Some(rw) => {
                    let icon = if is_day(rw.time.hour()) { "wb_sunny" } else { "bedtime" };
                    cv.icon(icon, row.x + 16.0, row.cy(), 18.0, t.text2, false);
                    cv.text(&e.label, Rect::new(row.x + 34.0, row.y, 110.0, row.h), ui::BODY, 500, t.text, Align::Leading);
                    cv.text(&fmt_offset(rw.offset), Rect::new(row.x + 146.0, row.y, 70.0, row.h), ui::SMALL, 400, t.text3, Align::Leading);
                    cv.text(&fmt_clock(&rw.time, env.cfg.clock_24h), Rect::new(del.x - 84.0, row.y, 80.0, row.h), ui::BODY, 600, t.text, Align::Trailing);
                }
                None => {
                    cv.icon("schedule", row.x + 16.0, row.cy(), 18.0, t.text3, false);
                    cv.text(&e.label, Rect::new(row.x + 34.0, row.y, 150.0, row.h), ui::BODY, 400, t.text3, Align::Leading);
                }
            }
            ui::icon_button(cv, del, "close", false, matches!(self.hover, Some(Hit::Delete(j)) if j == i), env);
        }
        let f = self.field_rect(r);
        let placeholder = if self.zones.is_some() { "Add a time zone (e.g. tokyo)" } else { "Loading time zones\u{2026}" };
        self.field.draw(cv, f, placeholder, true, env);
        if let Some(why) = self.dead_end() {
            let line = self.match_rect(r, 0);
            cv.text(why, line, ui::SMALL + 0.5, 400, t.text3, Align::Center);
        }
        if let Some(z) = &self.zones {
            for (i, zi) in self.matches().into_iter().enumerate() {
                let mr = self.match_rect(r, i);
                ui::hover_fill(cv, mr, self.hover == Some(Hit::Match(i)), env);
                cv.icon("add", mr.x + 14.0, mr.cy(), 16.0, t.accent, false);
                cv.text(&z[zi].display, Rect::new(mr.x + 28.0, mr.y, mr.w - 34.0, mr.h), ui::SMALL + 0.5, 400, t.text, Align::Leading);
            }
        }
        // Last, so it lies over the list.
        if let Some(Hit::Delete(i)) = self.hover {
            ui::tip(cv, self.delete_rect(r, i), "Remove", r, env);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        match self.hit(at, r) {
            Some(Hit::Delete(i)) => {
                self.entries.remove(i);
                self.persist();
            }
            Some(Hit::Match(i)) => {
                self.add_match(i);
            }
            None => return Reply::None,
        }
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(p, r));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        if vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 {
            return Reply::redraw(self.add_match(0));
        }
        Reply::redraw(self.field.key(vk, mods))
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        Reply::redraw(self.field.char(c))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        match n {
            Note::Event(Event::Data { kind, data }) if *kind == self.kind => match data.downcast_ref::<ZoneList>() {
                Some(l) => {
                    self.zones = Some(Rc::new(l.0.clone()));
                    Reply::Redraw
                }
                None => Reply::None,
            },
            Note::Tick | Note::Setting => Reply::Redraw,
            _ => Reply::None,
        }
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        Some(ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(id: &str, display: &str) -> ZoneInfo {
        ZoneInfo { id: id.into(), display: display.into(), tzi: DYNAMIC_TIME_ZONE_INFORMATION::default() }
    }

    #[test]
    fn filters_by_display_and_id() {
        let zones = [z("Tokyo Standard Time", "(UTC+09:00) Osaka, Sapporo, Tokyo"), z("Pacific Standard Time", "(UTC-08:00) Pacific Time (US & Canada)"), z("Romance Standard Time", "(UTC+01:00) Brussels, Copenhagen, Madrid, Paris")];
        assert_eq!(filter_zones(&zones, "tokyo", 5), vec![0]);
        assert_eq!(filter_zones(&zones, "  PARIS madrid ", 5), vec![2]);
        assert_eq!(filter_zones(&zones, "pacific us", 5), vec![1]);
        assert_eq!(filter_zones(&zones, "standard", 2), vec![0, 1]);
        assert!(filter_zones(&zones, "", 5).is_empty());
        assert!(filter_zones(&zones, "atlantis", 5).is_empty());
    }

    #[test]
    fn labels() {
        assert_eq!(city_from_display("(UTC+09:00) Osaka, Sapporo, Tokyo"), "Osaka");
        assert_eq!(city_from_display("(UTC-08:00) Pacific Time (US & Canada)"), "Pacific Time");
        assert_eq!(abbreviate("Tokyo"), "TOK");
        assert_eq!(abbreviate("nyc"), "NYC");
    }

    #[test]
    fn a_leftover_fraction_of_a_second_does_not_cost_a_minute() {
        let here = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap().and_hms_milli_opt(13, 0, 0, 700).unwrap();
        let there = here.date().and_hms_opt(14, 0, 0).unwrap();
        assert_eq!(offset_minutes(there, here), 60);
        assert_eq!(offset_minutes(here.date().and_hms_opt(12, 0, 0).unwrap(), here), -60);
    }

    #[test]
    fn offsets() {
        assert_eq!(fmt_offset(0), "same time");
        assert_eq!(fmt_offset(480), "+8 h");
        assert_eq!(fmt_offset(-300), "-5 h");
        assert_eq!(fmt_offset(330), "+5:30 h");
        assert_eq!(fmt_offset(-570), "-9:30 h");
        assert!(is_day(6) && is_day(17) && !is_day(18) && !is_day(5));
    }

    #[test]
    fn windows_lists_and_converts_zones() {
        let zones = enumerate_zones();
        assert!(!zones.is_empty());
        let tokyo = zones.iter().find(|z| z.id == "Tokyo Standard Time").expect("Tokyo zone");
        let now = Utc::now().with_nanosecond(0).unwrap();
        let local = time_in(tokyo, now).unwrap();
        // Japan has no DST: always UTC+9.
        assert_eq!((local - now.naive_utc()).num_minutes(), 540);
        assert!(!filter_zones(&zones, "tokyo", 5).is_empty());
    }

    #[test]
    fn cycling_visits_every_clock_in_turn() {
        let at: Vec<usize> = (0..4).map(|t| cycle_index(t * 10_000, 10_000, 0, 3)).collect();
        assert_eq!(at, vec![0, 1, 2, 0]);
        assert_eq!(cycle_index(0, 10_000, -1, 3), 2);
        assert_eq!(cycle_index(5_000, 10_000, 0, 0), 0);
        let day = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        assert_eq!(day_shift(day.succ_opt().unwrap(), day), Some("+1d".into()));
        assert_eq!(day_shift(day.pred_opt().unwrap(), day), Some("-1d".into()));
        assert_eq!(day_shift(day, day), None);
    }

    /// `SUIDOCK_FRAMES=<dir> cargo test world_cycle_snapshots -- --ignored`
    #[test]
    #[ignore]
    fn world_cycle_snapshots() {
        let Some(dir) = std::env::var_os("SUIDOCK_FRAMES") else { return };
        let gpu = crate::render::Gpu::new(false).unwrap();
        let mut cfg = crate::config::Config::default();
        let zones = [("Tokyo", "Tokyo Standard Time"), ("London", "GMT Standard Time"), ("New York", "Eastern Standard Time")];
        let entries = zones.map(|(l, z)| Entry { label: l.into(), tz: z.into() }).to_vec();
        cfg.set_opt(Kind::WorldClock.id(), &WorldCfg { zones: entries, show_offset: true, cycle: true, cycle_secs: 10 });
        let env = crate::widgets::focus::test_env(&crate::theme::DARK, &cfg);
        let w = WorldClock { kind: Kind::WorldClock, zones: Some(Rc::new(enumerate_zones())), step: 0, held: None };
        let target = crate::dock::pulse::render_check::Target::new(&gpu, 1000, 128, 2.0);
        target.paint(&gpu, None, &|_| {
            let mut cv = Canvas::new(&gpu, 2.0);
            cv.fill_rect(Rect::new(0.0, 0.0, 500.0, 64.0), env.t.surface_solid);
            let (cfg, rows) = w.cycling(&env).unwrap();
            let mut x = 10.0;
            for row in &rows {
                let r = Rect::new(x, 8.0, w.width(&env, 300.0), env.bar - 8.0);
                cv.stroke_rrect(r, 8.0, env.t.line, 1.0);
                WorldClock::draw_one(&mut cv, r, &cfg, row, &env);
                x = r.right() + 12.0;
            }
        });
        std::fs::write(std::path::Path::new(&dir).join("world_1000x128.bgra"), target.pixels(&gpu)).unwrap();
        std::mem::forget(gpu);
    }

    #[test]
    fn world_cfg_defaults_and_serde() {
        let def = WorldCfg::default();
        assert!(def.zones.is_empty());
        assert!(!def.show_offset);

        let partial: WorldCfg = serde_json::from_str(r#"{"zones":[{"label":"Tokyo","tz":"Tokyo Standard Time"}]}"#).unwrap();
        assert_eq!(partial.zones.len(), 1);
        assert!(!partial.show_offset);

        assert!(!partial.cycle);
        assert_eq!(partial.cycle_secs, 10);

        let custom = WorldCfg { zones: vec![Entry { label: "Tokyo".into(), tz: "Tokyo Standard Time".into() }], show_offset: true, cycle: true, cycle_secs: 30 };
        let back: WorldCfg = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }
}
