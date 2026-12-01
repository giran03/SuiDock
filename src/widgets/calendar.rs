//! Month calendar panel opened from the clock, plus local events imported from `.ics`
//! files (stored in `store/events.json`, never leaving the machine).
//!
//! ICS support: VEVENT with DTSTART/DTEND/SUMMARY/EXDATE, all-day dates, UTC (`Z`) and
//! floating local times (a TZID parameter is read as local clock time), folded lines.
//! RRULE supports `FREQ=DAILY|WEEKLY|MONTHLY|YEARLY` with `INTERVAL`, `COUNT`, `UNTIL`,
//! and plain weekday `BYDAY` lists (`MO..SU`) on DAILY/WEEKLY; rules with ordinal `BYDAY`
//! or other `BY*` clauses import their first occurrence and are counted as "simplified".

use std::path::PathBuf;

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc, Weekday};
use serde::{Deserialize, Serialize};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK, LOCALE_RETURN_NUMBER};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RIGHT, VK_UP};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH};

use super::clock::{date_full, ms_to_boundary, time_text};
use super::ui;
use super::{Btn, Env, Kind, Mods};
use crate::config::ClockStyle;
use crate::dock::panel::{Panel, Reply};
use crate::events;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};

const STORE_FILE: &str = "events.json";
const MAX_EVENTS: usize = 20_000;
const MAX_FILE: u64 = 16 * 1024 * 1024;

/// Date display mode on the clock widget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateDisplay {
    #[default]
    Off,
    Short,
    WeekdayDate,
    Iso,
}

/// Calendar options kept in the clock's `cfg.opt`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalendarCfg {
    pub week_numbers: bool,
    pub show_date: DateDisplay,
    pub week_start_sunday: bool,
    /// The date was switched off on purpose. `show_date: Off` was saved by default while
    /// the Digital clock showed a short date all the same, so by itself it keeps that.
    pub date_off: bool,
}

impl CalendarCfg {
    /// The date the clock shows in `style`.
    pub fn date_in(&self, style: ClockStyle) -> DateDisplay {
        if style == ClockStyle::Digital && self.show_date == DateDisplay::Off && !self.date_off {
            DateDisplay::Short
        } else {
            self.show_date
        }
    }

    pub fn set_date(&mut self, date: DateDisplay) {
        self.show_date = date;
        self.date_off = date == DateDisplay::Off;
    }
}

// ---------------------------------------------------------------- events

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    None,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

fn default_interval() -> u32 {
    1
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Local wall-clock times. For all-day events `end` is exclusive (midnight).
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    pub all_day: bool,
    pub summary: String,
    #[serde(default)]
    pub repeat: Repeat,
    #[serde(default = "default_interval")]
    pub interval: u32,
    #[serde(default)]
    pub count: Option<u32>,
    #[serde(default)]
    pub until: Option<NaiveDate>,
    /// Weekday indices (0 = Mon .. 6 = Sun) for Weekly/Daily BYDAY rules.
    #[serde(default)]
    pub byday: Vec<u8>,
    /// Exception dates excluded from a recurring series (EXDATE).
    #[serde(default)]
    pub exdates: Vec<NaiveDate>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EventStore {
    pub events: Vec<Event>,
}

impl Event {
    /// Last calendar day the (first) occurrence touches.
    fn last_day(&self) -> NaiveDate {
        let end = self.end.date();
        if self.all_day || (self.end > self.start && self.end.time() == NaiveTime::MIN) {
            (end - Duration::days(1)).max(self.start.date())
        } else {
            end
        }
    }

    pub fn occurs_on(&self, d: NaiveDate) -> bool {
        let s = self.start.date();
        if d < s || self.exdates.contains(&d) {
            return false;
        }
        if self.until.is_some_and(|u| d > u) {
            return false;
        }
        let interval = self.interval.max(1) as i64;
        match self.repeat {
            Repeat::None => d <= self.last_day(),
            Repeat::Daily => {
                let days = (d - s).num_days();
                if days % interval != 0 {
                    return false;
                }
                let d_wd = d.weekday().num_days_from_monday() as u8;
                if !self.byday.is_empty() && !self.byday.contains(&d_wd) {
                    return false;
                }
                let Some(max) = self.count else { return true };
                if max == 0 {
                    return false;
                }
                if self.byday.is_empty() {
                    return (days / interval) < max as i64;
                }
                let mut occ = 0u32;
                for k in 0..=(days / interval) {
                    let cur = s + Duration::days(k * interval);
                    if self.byday.contains(&(cur.weekday().num_days_from_monday() as u8)) {
                        occ += 1;
                        if occ > max {
                            return false;
                        }
                    }
                }
                true
            }
            Repeat::Weekly => {
                let s_wd = s.weekday().num_days_from_monday() as i64;
                let d_wd = d.weekday().num_days_from_monday() as i64;
                let weeks = ((d - Duration::days(d_wd)) - (s - Duration::days(s_wd))).num_days() / 7;
                if weeks < 0 || weeks % interval != 0 {
                    return false;
                }
                let single = [s_wd as u8];
                let eff: &[u8] = if self.byday.is_empty() { &single } else { &self.byday };
                if !eff.contains(&(d_wd as u8)) {
                    return false;
                }
                let Some(max) = self.count else { return true };
                if max == 0 {
                    return false;
                }
                let occ = if weeks == 0 {
                    eff.iter().filter(|&&w| w >= s_wd as u8 && w <= d_wd as u8).count()
                } else {
                    let w0 = eff.iter().filter(|&&w| w >= s_wd as u8).count();
                    let mid = ((weeks / interval - 1) as usize).saturating_mul(eff.len());
                    let last = eff.iter().filter(|&&w| w <= d_wd as u8).count();
                    w0.saturating_add(mid).saturating_add(last)
                };
                occ <= max as usize
            }
            Repeat::Monthly => {
                let months = (d.year() - s.year()) * 12 + (d.month() as i32 - s.month() as i32);
                if months < 0 || months as i64 % interval != 0 || d.day() != s.day() {
                    return false;
                }
                let Some(max) = self.count else { return true };
                if max == 0 {
                    return false;
                }
                if s.day() <= 28 {
                    return (months as i64 / interval) < max as i64;
                }
                let mut occ = 0u32;
                for k in 0..=(months as i64 / interval) {
                    let (y, m) = add_months(s.year(), s.month(), (k * interval) as i32);
                    if NaiveDate::from_ymd_opt(y, m, s.day()).is_some() {
                        occ += 1;
                        if occ > max {
                            return false;
                        }
                    }
                }
                true
            }
            Repeat::Yearly => {
                let years = d.year() - s.year();
                if years < 0 || years as i64 % interval != 0 || d.month() != s.month() || d.day() != s.day() {
                    return false;
                }
                let Some(max) = self.count else { return true };
                if max == 0 {
                    return false;
                }
                if s.month() == 2 && s.day() == 29 {
                    let mut occ = 0u32;
                    for k in 0..=(years as i64 / interval) {
                        if NaiveDate::from_ymd_opt(s.year() + (k * interval) as i32, 2, 29).is_some() {
                            occ += 1;
                            if occ > max {
                                return false;
                            }
                        }
                    }
                    return true;
                }
                (years as i64 / interval) < max as i64
            }
        }
    }
}

/// Events on `d`: all-day first, then by start time.
pub fn events_on(events: &[Event], d: NaiveDate) -> Vec<&Event> {
    let mut v: Vec<&Event> = events.iter().filter(|e| e.occurs_on(d)).collect();
    v.sort_by_key(|e| (!e.all_day, e.start.time()));
    v
}

// ---------------------------------------------------------------- ICS parsing

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IcsTime {
    Date(NaiveDate),
    Local(NaiveDateTime),
    Utc(NaiveDateTime),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rrule {
    pub freq: String,
    pub interval: u32,
    pub count: Option<u32>,
    pub until: Option<NaiveDate>,
    pub byday: Vec<String>,
    /// Any BY* rule other than BYDAY.
    pub other_by: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RawEvent {
    pub start: IcsTime,
    pub end: Option<IcsTime>,
    pub summary: String,
    pub rrule: Option<Rrule>,
    pub exdates: Vec<NaiveDate>,
}

/// Joins folded lines (a line starting with a space or tab continues the previous one).
type Pending = (Option<IcsTime>, Option<IcsTime>, String, Option<Rrule>, Vec<NaiveDate>);

/// Joins folded lines.
fn unfold(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        match (line.strip_prefix([' ', '\t']), out.last_mut()) {
            (Some(rest), Some(prev)) => prev.push_str(rest),
            _ => out.push(line.to_string()),
        }
    }
    out
}

/// `NAME;PARAM=x:value` -> (NAME, [PARAM=X], value). The colon inside quotes is skipped.
fn split_prop(line: &str) -> Option<(String, Vec<String>, &str)> {
    let mut quoted = false;
    let mut colon = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let i = colon?;
    let mut head = line[..i].split(';');
    let name = head.next()?.to_ascii_uppercase();
    Some((name, head.map(|p| p.to_ascii_uppercase()).collect(), &line[i + 1..]))
}

fn parse_time(value: &str, params: &[String]) -> Option<IcsTime> {
    let v = value.trim();
    if params.iter().any(|p| p == "VALUE=DATE") || (v.len() == 8 && !v.contains('T')) {
        return NaiveDate::parse_from_str(&v[..8.min(v.len())], "%Y%m%d").ok().map(IcsTime::Date);
    }
    let (body, utc) = match v.strip_suffix(['Z', 'z']) {
        Some(b) => (b, true),
        None => (v, false),
    };
    let dt = NaiveDateTime::parse_from_str(body, "%Y%m%dT%H%M%S").ok()?;
    Some(if utc { IcsTime::Utc(dt) } else { IcsTime::Local(dt) })
}

fn parse_rrule(value: &str) -> Rrule {
    let mut r = Rrule { interval: 1, ..Default::default() };
    for part in value.split(';') {
        let Some((k, v)) = part.split_once('=') else { continue };
        match k.to_ascii_uppercase().as_str() {
            "FREQ" => r.freq = v.to_ascii_uppercase(),
            "INTERVAL" => r.interval = v.parse::<u32>().ok().filter(|&n| n >= 1).unwrap_or(1),
            "COUNT" => r.count = v.parse().ok(),
            "UNTIL" => r.until = NaiveDate::parse_from_str(&v[..8.min(v.len())], "%Y%m%d").ok(),
            "BYDAY" => r.byday = v.split(',').map(|d| d.to_ascii_uppercase()).collect(),
            "WKST" => {}
            k if k.starts_with("BY") => r.other_by = true,
            _ => {}
        }
    }
    r
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') | Some('N') => out.push(' '),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out.chars().take(200).collect()
}

/// All VEVENTs in `text`; events without a usable DTSTART are dropped.
pub fn parse_ics(text: &str) -> Vec<RawEvent> {
    let mut out = Vec::new();
    let mut cur: Option<Pending> = None;
    let mut alarm = false;
    for line in unfold(text) {
        let Some((name, params, value)) = split_prop(&line) else { continue };
        match (name.as_str(), cur.as_mut()) {
            ("BEGIN", _) if value.eq_ignore_ascii_case("VEVENT") => cur = Some((None, None, String::new(), None, Vec::new())),
            ("BEGIN", Some(_)) if value.eq_ignore_ascii_case("VALARM") => alarm = true,
            ("END", Some(_)) if value.eq_ignore_ascii_case("VALARM") => alarm = false,
            ("END", Some(_)) if value.eq_ignore_ascii_case("VEVENT") => {
                if let Some((Some(start), end, summary, rrule, exdates)) = cur.take() {
                    out.push(RawEvent { start, end, summary, rrule, exdates });
                }
            }
            (_, Some(c)) if !alarm => match name.as_str() {
                "DTSTART" => c.0 = parse_time(value, &params),
                "DTEND" => c.1 = parse_time(value, &params),
                "SUMMARY" => c.2 = unescape(value),
                "RRULE" => c.3 = Some(parse_rrule(value)),
                "EXDATE" => {
                    for part in value.split(',') {
                        if let Some(t) = parse_time(part, &params) {
                            c.4.push(to_local(t).date());
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    out
}

fn to_local(t: IcsTime) -> NaiveDateTime {
    match t {
        IcsTime::Date(d) => d.and_time(NaiveTime::MIN),
        IcsTime::Local(dt) => dt,
        IcsTime::Utc(dt) => Utc.from_utc_datetime(&dt).with_timezone(&Local).naive_local(),
    }
}

fn parse_weekday_code(s: &str) -> Option<u8> {
    match s.trim() {
        "MO" => Some(0),
        "TU" => Some(1),
        "WE" => Some(2),
        "TH" => Some(3),
        "FR" => Some(4),
        "SA" => Some(5),
        "SU" => Some(6),
        _ => None,
    }
}

/// Turns a parsed event into a stored one; the flag is true when an RRULE was simplified
/// to its first occurrence.
pub fn to_event(raw: &RawEvent) -> (Event, bool) {
    let all_day = matches!(raw.start, IcsTime::Date(_));
    let start = to_local(raw.start);
    let mut end = match (raw.end, all_day) {
        (Some(e), _) => to_local(e),
        (None, true) => start + Duration::days(1),
        (None, false) => start,
    };
    if end < start || (all_day && end <= start) {
        end = if all_day { start + Duration::days(1) } else { start };
    }
    let mut exdates = raw.exdates.clone();
    exdates.sort_unstable();
    exdates.dedup();
    let (repeat, interval, count, until, byday, simplified) = match &raw.rrule {
        None => (Repeat::None, 1, None, None, Vec::new(), false),
        Some(r) if !r.other_by => {
            let interval = r.interval.max(1);
            let byday_plain = if r.byday.is_empty() {
                Some(Vec::new())
            } else {
                r.byday.iter().map(|s| parse_weekday_code(s)).collect::<Option<Vec<u8>>>().map(|mut v| {
                    v.sort_unstable();
                    v.dedup();
                    v
                })
            };
            match (r.freq.as_str(), byday_plain) {
                ("DAILY", Some(bd)) => (Repeat::Daily, interval, r.count, r.until, bd, false),
                ("WEEKLY", Some(bd)) => (Repeat::Weekly, interval, r.count, r.until, bd, false),
                ("MONTHLY", _) if r.byday.is_empty() => (Repeat::Monthly, interval, r.count, r.until, Vec::new(), false),
                ("YEARLY", _) if r.byday.is_empty() => (Repeat::Yearly, interval, r.count, r.until, Vec::new(), false),
                _ => (Repeat::None, 1, None, None, Vec::new(), true),
            }
        }
        Some(_) => (Repeat::None, 1, None, None, Vec::new(), true),
    };
    (Event { start, end, all_day, summary: raw.summary.clone(), repeat, interval, count, until, byday, exdates }, simplified)
}

// ---------------------------------------------------------------- import

/// Result of an import, posted to the clock widget.
#[derive(Debug)]
pub struct ImportResult {
    pub added: usize,
    pub simplified: usize,
    pub failed: bool,
}

pub fn load_events() -> EventStore {
    crate::store::load(STORE_FILE)
}

pub fn clear_events() {
    crate::store::save(STORE_FILE, &EventStore::default());
}

/// Merges `.ics` text into `store`; returns (added, simplified).
pub fn merge_ics(store: &mut EventStore, text: &str) -> (usize, usize) {
    let mut added = 0;
    let mut simplified = 0;
    for raw in parse_ics(text) {
        if store.events.len() >= MAX_EVENTS {
            break;
        }
        let (ev, simple) = to_event(&raw);
        if store.events.iter().any(|e| e.start == ev.start && e.all_day == ev.all_day && e.summary == ev.summary) {
            continue;
        }
        store.events.push(ev);
        added += 1;
        simplified += simple as usize;
    }
    (added, simplified)
}

fn import_file(path: &PathBuf) -> ImportResult {
    let ok = std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_FILE);
    let Some(bytes) = ok.then(|| std::fs::read(path).ok()).flatten() else {
        return ImportResult { added: 0, simplified: 0, failed: true };
    };
    let mut store = load_events();
    let (added, simplified) = merge_ics(&mut store, &String::from_utf8_lossy(&bytes));
    if added > 0 {
        crate::store::save(STORE_FILE, &store);
    }
    ImportResult { added, simplified, failed: false }
}

/// Shows the file dialog (call through `app::defer`), then imports on a worker thread.
pub fn pick_and_import() {
    let Some(path) = pick_file() else { return };
    std::thread::spawn(move || events::post_data(Kind::Clock, import_file(&path)));
}

fn pick_file() -> Option<PathBuf> {
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let name = HSTRING::from("Calendar files (*.ics)");
        let spec = [COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: w!("*.ics") }];
        dlg.SetFileTypes(&spec).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST).ok()?;
        let owner: HWND = events::target();
        dlg.Show(Some(owner)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

// ---------------------------------------------------------------- month grid

/// Week start from the user locale: 0 = Monday .. 6 = Sunday (LOCALE_IFIRSTDAYOFWEEK).
#[allow(dead_code)]
pub fn locale_first_weekday() -> Weekday {
    let mut buf = [0u16; 2];
    let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK | LOCALE_RETURN_NUMBER, Some(&mut buf)) };
    let v = if n > 0 { buf[0] as u32 | (buf[1] as u32) << 16 } else { 0 };
    weekday_from_win(v)
}

pub fn weekday_from_win(v: u32) -> Weekday {
    match v {
        1 => Weekday::Tue,
        2 => Weekday::Wed,
        3 => Weekday::Thu,
        4 => Weekday::Fri,
        5 => Weekday::Sat,
        6 => Weekday::Sun,
        _ => Weekday::Mon,
    }
}

/// 6 weeks of days covering the month, starting on `first`.
pub fn month_grid(year: i32, month: u32, first: Weekday) -> Vec<NaiveDate> {
    let day1 = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or(NaiveDate::MIN);
    let back = (day1.weekday().num_days_from_monday() + 7 - first.num_days_from_monday()) % 7;
    let start = day1 - Duration::days(back as i64);
    (0..42).map(|i| start + Duration::days(i)).collect()
}

/// ISO week number of a grid row (taken from the row's Thursday).
pub fn row_week(row: &[NaiveDate]) -> u32 {
    row.iter().find(|d| d.weekday() == Weekday::Thu).unwrap_or(&row[0]).iso_week().week()
}

pub fn add_months(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let idx = year * 12 + month as i32 - 1 + delta;
    (idx.div_euclid(12), idx.rem_euclid(12) as u32 + 1)
}

fn month_title(year: i32, month: u32) -> String {
    NaiveDate::from_ymd_opt(year, month, 1).map(|d| d.format("%B %Y").to_string()).unwrap_or_default()
}

fn weekday_short(w: Weekday) -> &'static str {
    ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"][w.num_days_from_monday() as usize]
}

// ---------------------------------------------------------------- panel

const W: f32 = 300.0;
const HEAD_H: f32 = 72.0;
const NAV_H: f32 = 32.0;
const LABEL_H: f32 = 22.0;
const CELL_H: f32 = 34.0;
const ROW_H: f32 = 26.0;
const WK_W: f32 = 24.0;
const MAX_ROWS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Prev,
    Next,
    Today,
    Day(usize),
}

pub struct CalendarPanel {
    view: (i32, u32),
    selected: NaiveDate,
    first: Weekday,
    week_numbers: bool,
    events: Vec<Event>,
    hover: Option<Hit>,
}

impl CalendarPanel {
    pub fn new(env: &Env) -> Self {
        let today = env.now.date_naive();
        let cfg = env.cfg.opt::<CalendarCfg>(Kind::Clock.id());
        CalendarPanel {
            view: (today.year(), today.month()),
            selected: today,
            first: if cfg.week_start_sunday { Weekday::Sun } else { Weekday::Mon },
            week_numbers: cfg.week_numbers,
            events: load_events().events,
            hover: None,
        }
    }

    fn list_rows(&self) -> usize {
        let n = events_on(&self.events, self.selected).len();
        (n.min(MAX_ROWS) + usize::from(n > MAX_ROWS)).max(1)
    }

    fn grid_origin(&self, r: Rect) -> Pt {
        Pt { x: r.x + ui::PAD, y: r.y + HEAD_H + NAV_H + LABEL_H }
    }

    fn cell_w(&self) -> f32 {
        (W - 2.0 * ui::PAD - if self.week_numbers { WK_W } else { 0.0 }) / 7.0
    }

    fn day_rect(&self, r: Rect, i: usize) -> Rect {
        let o = self.grid_origin(r);
        let x0 = o.x + if self.week_numbers { WK_W } else { 0.0 };
        let cw = self.cell_w();
        Rect::new(x0 + (i % 7) as f32 * cw, o.y + (i / 7) as f32 * CELL_H, cw, CELL_H)
    }

    fn nav_rects(&self, r: Rect) -> (Rect, Rect, Rect) {
        let y = r.y + HEAD_H + 2.0;
        let next = Rect::new(r.right() - ui::PAD - 28.0, y + 2.0, 28.0, 28.0);
        let prev = Rect::new(next.x - 30.0, y + 2.0, 28.0, 28.0);
        let today = Rect::new(prev.x - 6.0 - 58.0, y + 3.0, 58.0, 26.0);
        (prev, next, today)
    }

    fn hit(&self, at: Pt, r: Rect) -> Option<Hit> {
        let (prev, next, today) = self.nav_rects(r);
        if prev.contains(at) {
            return Some(Hit::Prev);
        }
        if next.contains(at) {
            return Some(Hit::Next);
        }
        if today.contains(at) {
            return Some(Hit::Today);
        }
        (0..42).find(|i| self.day_rect(r, *i).contains(at)).map(Hit::Day)
    }

    fn go(&mut self, delta: i32) {
        self.view = add_months(self.view.0, self.view.1, delta);
    }

    fn select(&mut self, d: NaiveDate) {
        self.selected = d;
        self.view = (d.year(), d.month());
    }

    fn draw_header(&self, cv: &Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let x = r.x + ui::PAD;
        let time = time_text(&env.now, env.cfg.clock_24h, false);
        cv.text(&time, Rect::new(x, r.y + 12.0, W - 2.0 * ui::PAD, 36.0), 28.0, 600, t.text, Align::Leading);
        cv.text(&date_full(&env.now), Rect::new(x, r.y + 48.0, W - 2.0 * ui::PAD, 18.0), ui::SMALL + 0.5, 400, t.text2, Align::Leading);
    }

    fn draw_nav(&self, cv: &Canvas, r: Rect, env: &Env) {
        let (prev, next, today) = self.nav_rects(r);
        let y = r.y + HEAD_H + 2.0;
        let title = month_title(self.view.0, self.view.1);
        cv.text(&title, Rect::new(r.x + ui::PAD + 2.0, y, today.x - r.x - ui::PAD - 6.0, NAV_H), 14.0, 600, env.t.text, Align::Leading);
        ui::button(cv, today, "Today", None, false, self.hover == Some(Hit::Today), env);
        ui::icon_button(cv, prev, "chevron_left", false, self.hover == Some(Hit::Prev), env);
        ui::icon_button(cv, next, "chevron_right", false, self.hover == Some(Hit::Next), env);
    }

    fn draw_grid(&self, cv: &Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let today = env.now.date_naive();
        let o = self.grid_origin(r);
        let ly = o.y - LABEL_H;
        let x0 = o.x + if self.week_numbers { WK_W } else { 0.0 };
        let cw = self.cell_w();
        for i in 0..7 {
            let wd = Weekday::try_from(((self.first.num_days_from_monday() + i) % 7) as u8).unwrap_or(Weekday::Mon);
            cv.text(weekday_short(wd), Rect::new(x0 + i as f32 * cw, ly, cw, LABEL_H), 11.0, 500, t.text3, Align::Center);
        }
        let days = month_grid(self.view.0, self.view.1, self.first);
        for (row, week) in days.chunks(7).enumerate() {
            if self.week_numbers {
                let wr = Rect::new(o.x, o.y + row as f32 * CELL_H, WK_W, CELL_H);
                cv.text(&row_week(week).to_string(), wr, 10.0, 400, t.text3, Align::Center);
            }
        }
        for (i, d) in days.iter().enumerate() {
            let cell = self.day_rect(r, i);
            let in_month = d.month() == self.view.1;
            let is_today = *d == today;
            let has_event = self.events.iter().any(|e| e.occurs_on(*d));
            let (cx, cy) = (cell.cx(), cell.cy() - 1.0);
            if is_today {
                cv.fill_circle(cx, cy, 15.0, t.accent);
            } else if *d == self.selected {
                cv.fill_circle(cx, cy, 15.0, t.surface3);
                cv.stroke_circle(cx, cy, 14.5, t.accent, 1.0);
            } else if self.hover == Some(Hit::Day(i)) {
                cv.fill_circle(cx, cy, 15.0, t.surface3);
            }
            let color = if is_today { t.on_accent } else if in_month { t.text } else { t.text3 };
            cv.text(&d.day().to_string(), Rect::new(cell.x, cy - 10.0, cell.w, 20.0), 12.5, if is_today { 700 } else { 500 }, color, Align::Center);
            if has_event {
                cv.fill_circle(cx, cy + 11.0, 1.8, if is_today { t.on_accent } else { t.accent });
            }
        }
    }

    fn draw_list(&self, cv: &Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let x = r.x + ui::PAD;
        let w = W - 2.0 * ui::PAD;
        let y = self.grid_origin(r).y + 6.0 * CELL_H + 6.0;
        ui::divider(cv, x, y, w, env);
        ui::caption(cv, Rect::new(x, y + 4.0, w, 20.0), &self.selected.format("%A, %-d %B").to_string(), env);
        let list = events_on(&self.events, self.selected);
        let mut ry = y + 26.0;
        if list.is_empty() {
            let msg = if self.events.is_empty() { "No events. Import a .ics from the clock menu." } else { "No events" };
            cv.text(msg, Rect::new(x, ry, w, ROW_H), ui::SMALL + 0.5, 400, t.text3, Align::Leading);
            return;
        }
        for e in list.iter().take(MAX_ROWS) {
            let when = if e.all_day { "All day".to_string() } else { e.start.format(if env.cfg.clock_24h { "%H:%M" } else { "%-I:%M %p" }).to_string() };
            cv.fill_circle(x + 3.0, ry + ROW_H / 2.0, 2.5, t.accent);
            cv.text(&when, Rect::new(x + 12.0, ry, 64.0, ROW_H), ui::SMALL, 500, t.text2, Align::Leading);
            cv.text(&e.summary, Rect::new(x + 78.0, ry, w - 78.0, ROW_H), ui::BODY, 400, t.text, Align::Leading);
            ry += ROW_H;
        }
        if list.len() > MAX_ROWS {
            let more = format!("+{} more", list.len() - MAX_ROWS);
            cv.text(&more, Rect::new(x + 12.0, ry, w, ROW_H), ui::SMALL, 400, t.text3, Align::Leading);
        }
    }
}

impl Panel for CalendarPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (W, HEAD_H + NAV_H + LABEL_H + 6.0 * CELL_H + 6.0 + 26.0 + self.list_rows() as f32 * ROW_H + 10.0)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        self.draw_header(cv, r, env);
        self.draw_nav(cv, r, env);
        self.draw_grid(cv, r, env);
        self.draw_list(cv, r, env);
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        match self.hit(at, r) {
            Some(Hit::Prev) => self.go(-1),
            Some(Hit::Next) => self.go(1),
            Some(Hit::Today) => self.select(env.now.date_naive()),
            Some(Hit::Day(i)) => {
                let d = month_grid(self.view.0, self.view.1, self.first)[i];
                self.select(d);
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

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        if delta == 0.0 {
            return Reply::None;
        }
        self.go(if delta > 0.0 { -1 } else { 1 });
        Reply::Redraw
    }

    fn key(&mut self, vk: u16, _mods: Mods, env: &Env) -> Reply {
        let day = |s: &mut Self, n: i64| s.select(s.selected + Duration::days(n));
        match windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(vk) {
            VK_PRIOR => self.go(-1),
            VK_NEXT => self.go(1),
            VK_HOME => self.select(env.now.date_naive()),
            VK_LEFT => day(self, -1),
            VK_RIGHT => day(self, 1),
            VK_UP => day(self, -7),
            VK_DOWN => day(self, 7),
            _ => return Reply::None,
        }
        Reply::Redraw
    }

    fn notify(&mut self, n: &super::Note, env: &Env) -> Reply {
        if matches!(n, super::Note::Setting) {
            let cfg = env.cfg.opt::<CalendarCfg>(Kind::Clock.id());
            self.first = if cfg.week_start_sunday { Weekday::Sun } else { Weekday::Mon };
            self.week_numbers = cfg.week_numbers;
            return Reply::Redraw;
        }
        Reply::redraw(matches!(n, super::Note::Tick))
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        use chrono::Timelike;
        Some(ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), false))
    }
}

/// Text for the clock's tooltip after an import.
pub fn import_note(r: &ImportResult) -> String {
    if r.failed {
        return "Calendar import failed".to_string();
    }
    let mut s = format!("Imported {} event{}", r.added, if r.added == 1 { "" } else { "s" });
    if r.simplified > 0 {
        s.push_str(&format!(" ({} repeating rule{} simplified)", r.simplified, if r.simplified == 1 { "" } else { "s" }));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn grid_starts_on_requested_weekday() {
        // 1 Nov 2026 is a Sunday.
        let mon = month_grid(2026, 11, Weekday::Mon);
        assert_eq!(mon.len(), 42);
        assert_eq!(mon[0], d(2026, 10, 26));
        assert_eq!(mon[6], d(2026, 11, 1));
        let sun = month_grid(2026, 11, Weekday::Sun);
        assert_eq!(sun[0], d(2026, 11, 1));
        let sat = month_grid(2026, 11, Weekday::Sat);
        assert_eq!(sat[0], d(2026, 10, 31));
        for first in [Weekday::Mon, Weekday::Sun, Weekday::Sat, Weekday::Wed] {
            let g = month_grid(2026, 2, first);
            assert_eq!(g[0].weekday(), first);
            assert!(g.contains(&d(2026, 2, 28)) && g[41] >= d(2026, 2, 28));
        }
    }

    #[test]
    fn locale_weekday_mapping_and_months() {
        assert_eq!(weekday_from_win(0), Weekday::Mon);
        assert_eq!(weekday_from_win(6), Weekday::Sun);
        assert_eq!(add_months(2026, 12, 1), (2027, 1));
        assert_eq!(add_months(2026, 1, -1), (2025, 12));
        assert_eq!(add_months(2026, 5, -17), (2024, 12));
    }

    #[test]
    fn iso_weeks() {
        let g = month_grid(2026, 1, Weekday::Mon);
        assert_eq!(row_week(&g[..7]), 1);
        let s = month_grid(2026, 1, Weekday::Sun);
        assert_eq!(row_week(&s[..7]), 1);
    }

    const ICS: &str = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261225\r\nDTEND;VALUE=DATE:20261227\r\nSUMMARY:Holiday\\, with a very long\r\n  folded title\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART:20261125T093000Z\r\nDTEND:20261125T103000Z\r\nSUMMARY:UTC meeting\r\nBEGIN:VALARM\r\nSUMMARY:ignored alarm\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART;TZID=Europe/Paris:20261126T140000\r\nSUMMARY:Local\r\nRRULE:FREQ=WEEKLY;UNTIL=20270101T000000Z\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART:20261127T080000\r\nSUMMARY:Complex\r\nRRULE:FREQ=MONTHLY;BYDAY=2TU\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nSUMMARY:No start\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn parses_all_day_utc_local_and_folded() {
        let ev = parse_ics(ICS);
        assert_eq!(ev.len(), 4);
        assert_eq!(ev[0].start, IcsTime::Date(d(2026, 12, 25)));
        assert_eq!(ev[0].end, Some(IcsTime::Date(d(2026, 12, 27))));
        assert_eq!(ev[0].summary, "Holiday, with a very long folded title");
        assert_eq!(ev[1].start, IcsTime::Utc(d(2026, 11, 25).and_hms_opt(9, 30, 0).unwrap()));
        assert_eq!(ev[1].summary, "UTC meeting");
        assert_eq!(ev[2].start, IcsTime::Local(d(2026, 11, 26).and_hms_opt(14, 0, 0).unwrap()));
        assert_eq!(ev[2].rrule.as_ref().map(|r| r.freq.as_str()), Some("WEEKLY"));
    }

    #[test]
    fn all_day_events_cover_their_days() {
        let (e, simple) = to_event(&parse_ics(ICS)[0]);
        assert!(!simple && e.all_day);
        assert!(e.occurs_on(d(2026, 12, 25)) && e.occurs_on(d(2026, 12, 26)));
        assert!(!e.occurs_on(d(2026, 12, 27)) && !e.occurs_on(d(2026, 12, 24)));
    }

    #[test]
    fn repeats_and_simplification() {
        let evs = parse_ics(ICS);
        let (weekly, s1) = to_event(&evs[2]);
        assert!(!s1 && weekly.repeat == Repeat::Weekly);
        assert!(weekly.occurs_on(d(2026, 12, 3)) && !weekly.occurs_on(d(2026, 12, 4)));
        assert!(!weekly.occurs_on(d(2027, 1, 7)), "after UNTIL");
        let (complex, s2) = to_event(&evs[3]);
        assert!(s2 && complex.repeat == Repeat::None);
        assert!(complex.occurs_on(d(2026, 11, 27)) && !complex.occurs_on(d(2026, 12, 25)));
        let yearly = Event { repeat: Repeat::Yearly, ..to_event(&evs[0]).0 };
        assert!(yearly.occurs_on(d(2030, 12, 25)) && !yearly.occurs_on(d(2030, 12, 26)));
    }

    #[test]
    fn merge_dedupes_and_sorts() {
        let mut store = EventStore::default();
        let (added, simplified) = merge_ics(&mut store, ICS);
        assert_eq!((added, simplified), (4, 1));
        assert_eq!(merge_ics(&mut store, ICS), (0, 0));
        let on = events_on(&store.events, d(2026, 12, 25));
        assert_eq!(on.len(), 1);
        assert_eq!(import_note(&ImportResult { added: 4, simplified: 1, failed: false }), "Imported 4 events (1 repeating rule simplified)");
    }

    #[test]
    fn utc_times_convert_to_local_clock() {
        let raw = RawEvent {
            start: IcsTime::Utc(d(2026, 7, 1).and_hms_opt(12, 0, 0).unwrap()),
            end: None,
            summary: "x".into(),
            rrule: None,
            exdates: Vec::new(),
        };
        let (e, _) = to_event(&raw);
        let expect = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).unwrap().with_timezone(&Local).naive_local();
        assert_eq!(e.start, expect);
        assert_eq!(e.end, e.start);
    }

    #[test]
    fn event_store_round_trips_and_loads_legacy() {
        let mut s = EventStore::default();
        merge_ics(&mut s, ICS);
        let back: EventStore = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.events, s.events);

        let legacy = r#"{"events":[{"start":"2026-11-26T14:00:00","end":"2026-11-26T15:00:00","all_day":false,"summary":"Old","repeat":"weekly","until":null}]}"#;
        let parsed: EventStore = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.events[0].interval, 1);
        assert!(parsed.events[0].occurs_on(d(2026, 12, 3)));
    }

    #[test]
    fn extended_rrules_and_exdates() {
        let ics = "BEGIN:VCALENDAR\r\n\
            BEGIN:VEVENT\r\nDTSTART:20261102T090000\r\nSUMMARY:MWF biweekly\r\nRRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=MO,WE,FR\r\nEXDATE:20261104T090000\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20260131\r\nSUMMARY:End of month\r\nRRULE:FREQ=MONTHLY;COUNT=3\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nDTSTART:20261101T100000\r\nSUMMARY:Every 3 days\r\nRRULE:FREQ=DAILY;INTERVAL=3;COUNT=3\r\nEXDATE:20261104T100000,20261110T100000\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nDTSTART:20261101T100000\r\nSUMMARY:Ordinal\r\nRRULE:FREQ=WEEKLY;BYDAY=1MO\r\nEND:VEVENT\r\n\
            END:VCALENDAR\r\n";
        let raw = parse_ics(ics);
        assert_eq!(raw.len(), 4);

        let (mwf, s0) = to_event(&raw[0]);
        assert!(!s0 && mwf.repeat == Repeat::Weekly && mwf.interval == 2 && mwf.count == Some(4));
        assert!(mwf.occurs_on(d(2026, 11, 2))); // occ 1 (Mon)
        assert!(!mwf.occurs_on(d(2026, 11, 4))); // occ 2 excluded by EXDATE
        assert!(mwf.occurs_on(d(2026, 11, 6))); // occ 3 (Fri)
        assert!(!mwf.occurs_on(d(2026, 11, 9))); // skipped week (interval=2)
        assert!(mwf.occurs_on(d(2026, 11, 16))); // occ 4 (Mon)
        assert!(!mwf.occurs_on(d(2026, 11, 18))); // past COUNT=4

        let (monthly, s1) = to_event(&raw[1]);
        assert!(!s1 && monthly.repeat == Repeat::Monthly);
        assert!(monthly.occurs_on(d(2026, 1, 31))); // occ 1
        assert!(!monthly.occurs_on(d(2026, 2, 28))); // no Feb 31
        assert!(monthly.occurs_on(d(2026, 3, 31))); // occ 2
        assert!(monthly.occurs_on(d(2026, 5, 31))); // occ 3
        assert!(!monthly.occurs_on(d(2026, 7, 31))); // past COUNT=3

        let (daily, s2) = to_event(&raw[2]);
        assert!(!s2 && daily.repeat == Repeat::Daily);
        assert!(daily.occurs_on(d(2026, 11, 1)));
        assert!(!daily.occurs_on(d(2026, 11, 4))); // EXDATE
        assert!(daily.occurs_on(d(2026, 11, 7)));
        assert!(!daily.occurs_on(d(2026, 11, 10))); // past COUNT=3 and EXDATE

        let (_, s3) = to_event(&raw[3]);
        assert!(s3);
    }

    #[test]
    fn calendar_cfg_defaults_and_serde() {
        let def = CalendarCfg::default();
        assert!(!def.week_numbers);
        assert_eq!(def.show_date, DateDisplay::Off);
        assert!(!def.week_start_sunday);

        let partial: CalendarCfg = serde_json::from_str(r#"{"week_numbers":true}"#).unwrap();
        assert!(partial.week_numbers);
        assert_eq!(partial.show_date, DateDisplay::Off);
        assert!(!partial.week_start_sunday);

        let custom = CalendarCfg { week_numbers: true, show_date: DateDisplay::WeekdayDate, week_start_sunday: true, date_off: false };
        let back: CalendarCfg = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }
}
