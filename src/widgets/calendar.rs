//! Month calendar panel opened from the clock, plus local events (stored in
//! `store/events.json`, never leaving the machine): the user's own, added in the panel, and
//! ones imported from `.ics` files. Only own events can be edited, and only imported ones
//! are removed by "Remove events". Reminders are in `reminders.rs`.
//!
//! ICS support: VEVENT with DTSTART/DTEND/SUMMARY/EXDATE, all-day dates, UTC (`Z`) and
//! floating local times (a TZID parameter is read as local clock time), folded lines.
//! RRULE supports `FREQ=DAILY|WEEKLY|MONTHLY|YEARLY` with `INTERVAL`, `COUNT`, `UNTIL`,
//! and plain weekday `BYDAY` lists (`MO..SU`) on DAILY/WEEKLY; rules with ordinal `BYDAY`
//! or other `BY*` clauses import their first occurrence and are counted as "simplified".
//! LOCATION, a meeting link in DESCRIPTION and a VALARM before the start are kept.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc, Weekday};
use serde::{Deserialize, Serialize};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK, LOCALE_RETURN_NUMBER};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_TAB, VK_UP};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH};

use super::clock::{date_full, ms_to_boundary, time_text};
use super::event_form::{Action, Form};
use super::reminders;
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
/// Format of the store file; older files are copied beside it before the first write.
const VERSION: u32 = 2;
const BACKUP_FILE: &str = "events.json.before-own-events.bak";
pub const MAX_SUMMARY: usize = 200;
pub const MAX_PLACE: usize = 1000;
/// The earliest an alarm from a file is honoured, in minutes (four weeks).
const MAX_ALARM: u32 = 4 * 7 * 24 * 60;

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

/// How long before an event the clock starts to name it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NextEvent {
    #[default]
    Off,
    Min15,
    Min30,
    Hour,
    Day,
}

impl NextEvent {
    pub const ALL: [NextEvent; 5] = [NextEvent::Off, NextEvent::Min15, NextEvent::Min30, NextEvent::Hour, NextEvent::Day];

    /// None when off; `Some(None)` for the whole day.
    pub fn minutes(self) -> Option<Option<u32>> {
        match self {
            NextEvent::Off => None,
            NextEvent::Min15 => Some(Some(15)),
            NextEvent::Min30 => Some(Some(30)),
            NextEvent::Hour => Some(Some(60)),
            NextEvent::Day => Some(None),
        }
    }
}

/// Calendar options kept in the clock's `cfg.opt`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalendarCfg {
    pub week_numbers: bool,
    pub show_date: DateDisplay,
    pub week_start_sunday: bool,
    /// Reminders for events imported from files too.
    pub remind_imported: bool,
    /// The next event beside the clock.
    pub next_event: NextEvent,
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
    /// Added by the user here, not imported.
    #[serde(default)]
    pub own: bool,
    /// Tells own events apart; 0 for imported ones.
    #[serde(default)]
    pub id: u64,
    /// Where; for own events it may be a link.
    #[serde(default)]
    pub location: String,
    /// A meeting link found in an imported description.
    #[serde(default)]
    pub link: String,
    /// Minutes before the start to remind: chosen for own events, the file's alarm for
    /// imported ones.
    #[serde(default)]
    pub remind: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EventStore {
    pub version: u32,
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
                // Weekdays come round every seven steps, so the series is never walked.
                let first = i64::from(s.weekday().num_days_from_monday());
                let hit = |k: i64| self.byday.contains(&(((first + k % 7 * (interval % 7)) % 7) as u8));
                let steps = days / interval + 1;
                let occ = steps / 7 * (0..7).filter(|&k| hit(k)).count() as i64 + (0..steps % 7).filter(|&k| hit(k)).count() as i64;
                occ <= i64::from(max)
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
                // Fewer steps than the limit: no need to count them.
                if (months as i64 / interval) < max as i64 {
                    return true;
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
                if (years as i64 / interval) < max as i64 {
                    return true;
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
                false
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
    pub location: String,
    /// A meeting link from the description.
    pub link: String,
    /// Minutes before the start, from the first VALARM that says so.
    pub alarm: Option<u32>,
}

/// The VEVENT being read.
#[derive(Default)]
struct Pending {
    start: Option<IcsTime>,
    end: Option<IcsTime>,
    summary: String,
    rrule: Option<Rrule>,
    exdates: Vec<NaiveDate>,
    location: String,
    link: String,
    alarm: Option<u32>,
}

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
        return NaiveDate::parse_from_str(v.get(..8)?, "%Y%m%d").ok().map(IcsTime::Date);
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
            "UNTIL" => r.until = v.get(..8).and_then(|v| NaiveDate::parse_from_str(v, "%Y%m%d").ok()),
            "BYDAY" => r.byday = v.split(',').map(|d| d.to_ascii_uppercase()).collect(),
            "WKST" => {}
            k if k.starts_with("BY") => r.other_by = true,
            _ => {}
        }
    }
    r
}

/// A VALARM TRIGGER such as `-PT15M` or `-P1D` as minutes before the start. Alarms after the
/// start, at a fixed moment or counted from the end are not used.
fn parse_trigger(value: &str, params: &[String]) -> Option<u32> {
    if params.iter().any(|p| p == "RELATED=END" || p == "VALUE=DATE-TIME") {
        return None;
    }
    let v = value.trim().to_ascii_uppercase();
    let (before, v) = match v.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, v.strip_prefix('+').unwrap_or(&v)),
    };
    let mut seconds = 0u64;
    let mut n: Option<u64> = None;
    for c in v.strip_prefix('P')?.chars() {
        let unit = match c {
            '0'..='9' => {
                n = Some(n.unwrap_or(0).saturating_mul(10).saturating_add(u64::from(c as u8 - b'0')));
                continue;
            }
            'T' => continue,
            'W' => 7 * 86_400,
            'D' => 86_400,
            'H' => 3_600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        seconds = seconds.saturating_add(n.take()?.saturating_mul(unit));
    }
    (before || seconds == 0).then(|| (seconds / 60).min(u64::from(MAX_ALARM)) as u32)
}

fn unescape(s: &str) -> String {
    unescape_all(s).chars().take(MAX_SUMMARY).collect()
}

fn unescape_all(s: &str) -> String {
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
    out
}

/// All VEVENTs in `text`; events without a usable DTSTART are dropped.
pub fn parse_ics(text: &str) -> Vec<RawEvent> {
    let mut out = Vec::new();
    let mut cur: Option<Pending> = None;
    let mut alarm = false;
    for line in unfold(text) {
        let Some((name, params, value)) = split_prop(&line) else { continue };
        match (name.as_str(), cur.as_mut()) {
            ("BEGIN", _) if value.eq_ignore_ascii_case("VEVENT") => cur = Some(Pending::default()),
            ("BEGIN", Some(_)) if value.eq_ignore_ascii_case("VALARM") => alarm = true,
            ("END", Some(_)) if value.eq_ignore_ascii_case("VALARM") => alarm = false,
            ("END", Some(_)) if value.eq_ignore_ascii_case("VEVENT") => {
                if let Some(Pending { start: Some(start), end, summary, rrule, exdates, location, link, alarm }) = cur.take() {
                    out.push(RawEvent { start, end, summary, rrule, exdates, location, link, alarm });
                }
            }
            ("TRIGGER", Some(c)) if alarm => c.alarm = c.alarm.or_else(|| parse_trigger(value, &params)),
            (_, Some(c)) if !alarm => match name.as_str() {
                "DTSTART" => c.start = parse_time(value, &params),
                "DTEND" => c.end = parse_time(value, &params),
                "SUMMARY" => c.summary = unescape(value),
                "LOCATION" => c.location = unescape_all(value).chars().take(MAX_PLACE).collect(),
                "DESCRIPTION" => c.link = reminders::meeting_link(&unescape_all(value)).unwrap_or_default(),
                "RRULE" => c.rrule = Some(parse_rrule(value)),
                "EXDATE" => {
                    for part in value.split(',') {
                        if let Some(t) = parse_time(part, &params) {
                            c.exdates.push(to_local(t).date());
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
    let (location, link) = (raw.location.clone(), raw.link.clone());
    let event = Event { start, end, all_day, summary: raw.summary.clone(), repeat, interval, count, until, byday, exdates, own: false, id: 0, location, link, remind: raw.alarm };
    (event, simplified)
}

// ---------------------------------------------------------------- import

/// Result of an import, posted to the clock widget.
#[derive(Debug)]
pub struct ImportResult {
    pub added: usize,
    pub simplified: usize,
    pub failed: bool,
    /// The file was fine, but the events could not be stored.
    pub unsaved: bool,
}

/// The events as last read or written, shared by every dock and the reminders.
static EVENTS: Mutex<Option<Arc<Vec<Event>>>> = Mutex::new(None);

fn load_store() -> EventStore {
    crate::store::load(STORE_FILE)
}

pub fn events() -> Arc<Vec<Event>> {
    let mut cache = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    cache.get_or_insert_with(|| Arc::new(load_store().events)).clone()
}

/// Copies an older format file aside, once. False when it could not, and must not be
/// written over.
fn back_up(file: &Path, backup: &Path, version: u32) -> bool {
    version >= VERSION || !file.exists() || backup.exists() || std::fs::copy(file, backup).is_ok()
}

/// The one way the events change: read afresh, changed and saved under one lock, so a dock
/// or an import never writes over another's work. `change` returns whether it did anything.
/// False when the change could not be stored.
fn modify(change: impl FnOnce(&mut Vec<Event>) -> bool) -> bool {
    let mut cache = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load_store();
    if !change(&mut store.events) {
        return true;
    }
    let dir = crate::config::data_dir().join("store");
    if !back_up(&dir.join(STORE_FILE), &dir.join(BACKUP_FILE), store.version) {
        return false;
    }
    store.version = VERSION;
    if !crate::store::save(STORE_FILE, &store) {
        return false;
    }
    *cache = Some(Arc::new(store.events));
    reminders::events_changed();
    true
}

/// Sent to the docks and popups after the events changed.
pub struct Changed;

/// After a change made on the UI thread: every dock redraws and reminders are looked at.
fn announce() {
    events::post_data(Kind::Clock, Changed);
    crate::schedule::poke();
}

/// Removes the imported events; the user's own stay.
pub fn clear_events() {
    modify(|list| {
        list.retain(|e| e.own);
        true
    });
    announce();
}

/// Adds `event`, or replaces the own event with its id.
fn put_own(list: &mut Vec<Event>, mut event: Event, now_ms: i64) -> bool {
    if let Some(at) = list.iter().position(|e| e.own && event.id != 0 && e.id == event.id) {
        list[at] = event;
        return true;
    }
    if list.len() >= MAX_EVENTS {
        return false;
    }
    if event.id == 0 {
        event.id = list.iter().map(|e| e.id).max().unwrap_or(0).saturating_add(1).max(now_ms.max(1) as u64);
    }
    list.push(event);
    true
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
        return ImportResult { added: 0, simplified: 0, failed: true, unsaved: false };
    };
    let text = String::from_utf8_lossy(&bytes);
    let (mut added, mut simplified) = (0, 0);
    let saved = modify(|list| {
        let mut store = EventStore { version: VERSION, events: std::mem::take(list) };
        (added, simplified) = merge_ics(&mut store, &text);
        *list = store.events;
        added > 0
    });
    ImportResult { added, simplified, failed: false, unsaved: !saved }
}

/// Shows the file dialog (call through `app::defer`), then imports on a worker thread.
pub fn pick_and_import() {
    let Some(path) = pick_file() else { return };
    std::thread::spawn(move || {
        let result = import_file(&path);
        let icon = if result.failed || result.unsaved { "warning" } else { "calendar_month" };
        events::post(events::Event::Alert { title: "Calendar import", message: import_note(&result), icon });
        events::post_data(Kind::Clock, result);
    });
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
/// The most once "+N more" was clicked.
const MAX_OPEN_ROWS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Prev,
    Next,
    Today,
    Day(usize),
    More,
    Add,
    /// An own event, by its row in the day's list.
    Edit(usize),
}

pub struct CalendarPanel {
    view: (i32, u32),
    selected: NaiveDate,
    first: Weekday,
    week_numbers: bool,
    events: Arc<Vec<Event>>,
    hover: Option<Hit>,
    /// The own event Tab moved to, by its row.
    marked: Option<usize>,
    /// Open while an event is being added or changed; it takes the grid's place.
    form: Option<Form>,
    /// Shows the day's events past the first few.
    all: bool,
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
            events: events(),
            hover: None,
            marked: None,
            form: None,
            all: false,
        }
    }

    fn list_rows(&self) -> usize {
        let n = events_on(&self.events, self.selected).len();
        (n.min(self.most_rows()) + usize::from(n > self.most_rows())).max(1)
    }

    fn most_rows(&self) -> usize {
        if self.all { MAX_OPEN_ROWS } else { MAX_ROWS }
    }

    fn event_row(&self, r: Rect, i: usize) -> Rect {
        let top = self.grid_origin(r).y + 6.0 * CELL_H + 6.0 + 26.0;
        Rect::new(r.x + ui::PAD, top + i as f32 * ROW_H, W - 2.0 * ui::PAD, ROW_H)
    }

    /// The "+N more" line, while a click on it shows more.
    fn more_rect(&self, r: Rect) -> Option<Rect> {
        let more = !self.all && events_on(&self.events, self.selected).len() > MAX_ROWS;
        more.then(|| self.event_row(r, MAX_ROWS))
    }

    fn add_rect(&self, r: Rect) -> Rect {
        let top = self.grid_origin(r).y + 6.0 * CELL_H + 6.0;
        Rect::new(r.right() - ui::PAD - 24.0, top + 3.0, 24.0, 24.0)
    }

    /// Rows of the day's list holding own events, past the visible ones too.
    fn own_rows(&self) -> Vec<usize> {
        events_on(&self.events, self.selected).iter().enumerate().filter(|(_, e)| e.own).map(|(i, _)| i).collect()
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
        let today = Rect::new(next.x - 30.0, y + 2.0, 28.0, 28.0);
        let prev = Rect::new(today.x - 30.0, y + 2.0, 28.0, 28.0);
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
        if self.more_rect(r).is_some_and(|m| m.contains(at)) {
            return Some(Hit::More);
        }
        if self.add_rect(r).contains(at) {
            return Some(Hit::Add);
        }
        if let Some(i) = self.own_rows().into_iter().find(|&i| i < self.most_rows() && self.event_row(r, i).contains(at)) {
            return Some(Hit::Edit(i));
        }
        (0..42).find(|i| self.day_rect(r, *i).contains(at)).map(Hit::Day)
    }

    /// Where the form goes: everything under the time and date.
    fn form_area(&self, r: Rect) -> Rect {
        Rect::new(r.x + ui::PAD, r.y + HEAD_H, W - 2.0 * ui::PAD, r.h - HEAD_H)
    }

    /// Opens the form for the own event in `row`, or for a new one.
    fn open_form(&mut self, row: Option<usize>, now: NaiveDateTime) {
        let event = row.and_then(|i| events_on(&self.events, self.selected).get(i).map(|e| (*e).clone()));
        self.form = Some(match event {
            Some(e) => Form::edit(e),
            None => Form::new(self.selected, now),
        });
        self.hover = None;
    }

    fn close_form(&mut self) {
        self.form = None;
        self.marked = None;
    }

    fn act(&mut self, action: Action) -> Reply {
        let Some(form) = self.form.as_mut() else { return Reply::None };
        match action {
            Action::None => return Reply::None,
            Action::Redraw => {}
            Action::Cancel => self.close_form(),
            Action::Save => match form.build() {
                Ok(event) => {
                    let (id, day) = (event.id, event.start.date());
                    let mut full = false;
                    let saved = modify(|list| {
                        full = !put_own(list, event, crate::schedule::now_ms());
                        !full
                    });
                    if full {
                        form.error = Some("The calendar is full. Remove some events first.");
                    } else if !saved {
                        form.error = Some("Could not save. Check that the disk is not full.");
                    } else {
                        reminders::forget(id);
                        self.close_form();
                        self.events = events();
                        self.select(day);
                        announce();
                    }
                }
                Err(why) => form.error = Some(why),
            },
            Action::Delete => {
                let id = form.id();
                if modify(|list| {
                    let n = list.len();
                    list.retain(|e| !(e.own && e.id == id));
                    n != list.len()
                }) {
                    reminders::forget(id);
                    self.close_form();
                    self.events = events();
                    announce();
                } else {
                    form.error = Some("Could not delete. Check that the disk is not full.");
                }
            }
        }
        Reply::Redraw
    }

    fn go(&mut self, delta: i32) {
        self.view = add_months(self.view.0, self.view.1, delta);
    }

    fn select(&mut self, d: NaiveDate) {
        self.all &= self.selected == d;
        self.marked = None;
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
        cv.text(&title, Rect::new(r.x + ui::PAD + 2.0, y, prev.x - r.x - ui::PAD - 6.0, NAV_H), 14.0, 600, env.t.text, Align::Leading);
        ui::icon_button(cv, today, "today", false, self.hover == Some(Hit::Today), env);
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
        ui::caption(cv, Rect::new(x, y + 4.0, w - 28.0, 20.0), &self.selected.format("%A, %-d %B").to_string(), env);
        ui::icon_button(cv, self.add_rect(r), "add", false, self.hover == Some(Hit::Add), env);
        let list = events_on(&self.events, self.selected);
        let mut ry = y + 26.0;
        if list.is_empty() {
            let msg = if self.events.is_empty() { "No events. Add one with +, or import a file." } else { "No events" };
            cv.text(msg, Rect::new(x, ry, w, ROW_H), ui::SMALL + 0.5, 400, t.text3, Align::Leading);
            return;
        }
        for (i, e) in list.iter().take(self.most_rows()).enumerate() {
            let row = self.event_row(r, i);
            ui::hover_fill(cv, row, self.hover == Some(Hit::Edit(i)) || self.marked == Some(i), env);
            // Only own events can be changed, and only they show the pencil.
            let pencil = if e.own { 20.0 } else { 0.0 };
            if e.own {
                cv.icon("edit", row.right() - 10.0, row.cy(), 14.0, t.text3, false);
            }
            let when = if e.all_day { "All day".to_string() } else { e.start.format(if env.cfg.clock_24h { "%H:%M" } else { "%-I:%M %p" }).to_string() };
            cv.fill_circle(x + 3.0, ry + ROW_H / 2.0, 2.5, t.accent);
            cv.text(&when, Rect::new(x + 12.0, ry, 64.0, ROW_H), ui::SMALL, 500, t.text2, Align::Leading);
            cv.text(&e.summary, Rect::new(x + 78.0, ry, w - 78.0 - pencil, ROW_H), ui::BODY, 400, t.text, Align::Leading);
            ry += ROW_H;
        }
        if list.len() > self.most_rows() {
            let more = format!("+{} more", list.len() - self.most_rows());
            let row = self.event_row(r, self.most_rows());
            let opens = self.more_rect(r).is_some();
            ui::hover_fill(cv, row, self.hover == Some(Hit::More), env);
            cv.text(&more, Rect { x: x + 12.0, ..row }, ui::SMALL, if opens { 500 } else { 400 }, if opens { t.accent } else { t.text3 }, Align::Leading);
        }
    }
}

impl Panel for CalendarPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        if let Some(form) = &self.form {
            return (W, HEAD_H + form.height());
        }
        (W, HEAD_H + NAV_H + LABEL_H + 6.0 * CELL_H + 6.0 + 26.0 + self.list_rows() as f32 * ROW_H + 10.0)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        self.draw_header(cv, r, env);
        if let Some(form) = &self.form {
            form.draw(cv, self.form_area(r), env);
            return;
        }
        self.draw_nav(cv, r, env);
        self.draw_grid(cv, r, env);
        self.draw_list(cv, r, env);
        // Last, so it lies over the grid.
        let (prev, next, today) = self.nav_rects(r);
        let tip = match self.hover {
            Some(Hit::Prev) => Some((prev, "Previous month")),
            Some(Hit::Today) => Some((today, "Today")),
            Some(Hit::Next) => Some((next, "Next month")),
            Some(Hit::Add) => Some((self.add_rect(r), "Add event")),
            _ => None,
        };
        if let Some((button, label)) = tip {
            ui::tip(cv, button, label, r, env);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        let area = self.form_area(r);
        if let Some(form) = self.form.as_mut() {
            let action = form.click(at, area, env);
            return self.act(action);
        }
        match self.hit(at, r) {
            Some(Hit::Prev) => self.go(-1),
            Some(Hit::Next) => self.go(1),
            Some(Hit::Today) => self.select(env.now.date_naive()),
            Some(Hit::Day(i)) => {
                let d = month_grid(self.view.0, self.view.1, self.first)[i];
                self.select(d);
            }
            Some(Hit::More) => {
                self.all = true;
                self.hover = None;
            }
            Some(Hit::Add) => self.open_form(None, env.now.naive_local()),
            Some(Hit::Edit(i)) => self.open_form(Some(i), env.now.naive_local()),
            None => return Reply::None,
        }
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let area = self.form_area(r);
        if let Some(form) = self.form.as_mut() {
            return Reply::redraw(form.hover(at, area));
        }
        let h = at.and_then(|p| self.hit(p, r));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn wheel(&mut self, delta: f32, at: Pt, r: Rect, _env: &Env) -> Reply {
        if delta == 0.0 {
            return Reply::None;
        }
        let area = self.form_area(r);
        if let Some(form) = self.form.as_mut() {
            return Reply::redraw(form.wheel(delta, at, area));
        }
        self.go(if delta > 0.0 { -1 } else { 1 });
        Reply::Redraw
    }

    fn key(&mut self, vk: u16, mods: Mods, env: &Env) -> Reply {
        if let Some(form) = self.form.as_mut() {
            let action = form.key(vk, mods);
            // Esc must not reach the host, which would close the popup.
            let esc = vk == VK_ESCAPE.0;
            let reply = self.act(action);
            return if esc { Reply::Redraw } else { reply };
        }
        if vk == VK_RETURN.0 {
            self.open_form(self.marked, env.now.naive_local());
            return Reply::Redraw;
        }
        if vk == VK_TAB.0 {
            let own = self.own_rows();
            let next = own.iter().find(|&&i| self.marked.is_none_or(|m| i > m)).copied();
            self.marked = next;
            self.all |= next.is_some_and(|i| i >= MAX_ROWS);
            return Reply::Redraw;
        }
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

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        match self.form.as_mut() {
            Some(form) => Reply::redraw(form.char(c)),
            None => Reply::None,
        }
    }

    fn notify(&mut self, n: &super::Note, env: &Env) -> Reply {
        if let super::Note::Event(events::Event::Data { kind: Kind::Clock, .. }) = n {
            // Another dock, an import or "Remove events".
            self.events = events();
            self.marked = None;
            return Reply::Redraw;
        }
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
        return "The calendar could not be imported. The file may be too large or not readable.".to_string();
    }
    if r.unsaved {
        return "The events could not be saved. Check that the disk is not full.".to_string();
    }
    if r.added == 0 {
        return "There are no new events in this file.".to_string();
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
    fn a_date_cut_inside_a_character_is_refused() {
        assert_eq!(parse_time("1234567\u{e9}", &["VALUE=DATE".into()]), None);
        assert_eq!(parse_rrule("FREQ=DAILY;UNTIL=1234567\u{e9}").until, None);
    }

    #[test]
    fn merge_dedupes_and_sorts() {
        let mut store = EventStore::default();
        let (added, simplified) = merge_ics(&mut store, ICS);
        assert_eq!((added, simplified), (4, 1));
        assert_eq!(merge_ics(&mut store, ICS), (0, 0));
        let on = events_on(&store.events, d(2026, 12, 25));
        assert_eq!(on.len(), 1);
        assert_eq!(import_note(&ImportResult { added: 4, simplified: 1, failed: false, unsaved: false }), "Imported 4 events (1 repeating rule simplified)");
    }

    #[test]
    fn a_full_day_opens_to_all_its_events() {
        let day = d(2026, 11, 2);
        let event = |h: u32| Event { start: day.and_hms_opt(h, 0, 0).unwrap(), end: day.and_hms_opt(h, 30, 0).unwrap(), summary: format!("e{h}"), ..to_event(&parse_ics(ICS)[2]).0 };
        let events = (1..=7).map(|h| Event { repeat: Repeat::None, ..event(h) }).collect();
        let events: Vec<Event> = events;
        let mut p = CalendarPanel { view: (2026, 11), selected: day, first: Weekday::Mon, week_numbers: false, events: Arc::new(events), hover: None, marked: None, form: None, all: false };
        let r = Rect::new(0.0, 0.0, W, 600.0);
        assert_eq!(p.list_rows(), MAX_ROWS + 1);
        let more = p.more_rect(r).unwrap();
        assert_eq!(p.hit(Pt { x: more.cx(), y: more.cy() }, r), Some(Hit::More));
        p.all = true;
        assert_eq!((p.list_rows(), p.more_rect(r)), (7, None));
        p.select(d(2026, 11, 3));
        assert!(!p.all);
    }

    #[test]
    fn utc_times_convert_to_local_clock() {
        let raw = RawEvent {
            start: IcsTime::Utc(d(2026, 7, 1).and_hms_opt(12, 0, 0).unwrap()),
            end: None,
            summary: "x".into(),
            rrule: None,
            exdates: Vec::new(),
            location: String::new(),
            link: String::new(),
            alarm: None,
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

        assert_eq!((partial.remind_imported, partial.next_event), (false, NextEvent::Off));
        let custom = CalendarCfg { week_numbers: true, show_date: DateDisplay::WeekdayDate, week_start_sunday: true, date_off: false, remind_imported: true, next_event: NextEvent::Hour };
        let back: CalendarCfg = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }

    #[test]
    fn old_store_file_loads_and_is_backed_up_once() {
        let old: EventStore = serde_json::from_str(r#"{"events":[{"start":"2026-11-26T14:00:00","end":"2026-11-26T15:00:00","all_day":false,"summary":"Old"}]}"#).unwrap();
        let e = &old.events[0];
        assert!(old.version == 0 && !e.own && e.id == 0 && e.location.is_empty() && e.link.is_empty() && e.remind.is_none());

        let dir = std::env::temp_dir().join(format!("suidock-events-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, backup) = (dir.join("events.json"), dir.join(BACKUP_FILE));
        let _ = std::fs::remove_file(&backup);
        assert!(back_up(&file.with_extension("none"), &backup, 0) && !backup.exists());
        std::fs::write(&file, "old").unwrap();
        assert!(back_up(&file, &backup, 0));
        std::fs::write(&file, "older readers again").unwrap();
        assert!(back_up(&file, &backup, 0));
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "old");
        let _ = std::fs::remove_file(&backup);
        assert!(back_up(&file, &backup, VERSION) && !backup.exists());
        assert!(!back_up(&file, &dir.join("no/such/folder"), 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn own_events_are_added_replaced_and_kept_by_import() {
        let mut store = EventStore::default();
        merge_ics(&mut store, ICS);
        let mine = Event { own: true, summary: "Mine".into(), ..store.events[1].clone() };
        assert!(put_own(&mut store.events, mine.clone(), 1000));
        assert!(put_own(&mut store.events, mine, 1000));
        let ids: Vec<u64> = store.events.iter().filter(|e| e.own).map(|e| e.id).collect();
        assert_eq!(ids, [1000, 1001], "each new event gets its own id");
        let changed = Event { summary: "Changed".into(), ..store.events[4].clone() };
        assert!(put_own(&mut store.events, changed, 2000));
        assert_eq!((store.events.len(), store.events[4].summary.as_str()), (6, "Changed"));
        assert_eq!(merge_ics(&mut store, ICS), (0, 0), "importing again adds nothing");
        assert_eq!(store.events.iter().filter(|e| e.own).count(), 2);
    }

    #[test]
    fn import_keeps_location_link_and_alarm() {
        let ics = "BEGIN:VEVENT\r\nDTSTART:20261125T093000\r\nSUMMARY:Call\r\nLOCATION:Room 4\\, floor 2\r\nDESCRIPTION:Hello\\nJoin: <https://teams.microsoft.com/l/meetup-join/19%3a\r\n abc>\\nbye\r\nBEGIN:VALARM\r\nDESCRIPTION:https://zoom.us/j/1\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\n";
        let (e, _) = to_event(&parse_ics(ics)[0]);
        assert_eq!(e.location, "Room 4, floor 2");
        assert_eq!(e.link, "https://teams.microsoft.com/l/meetup-join/19%3aabc");
        assert_eq!(e.remind, Some(15));
        let trigger = |v: &str| parse_trigger(v, &[]);
        assert_eq!((trigger("-P1DT1H"), trigger("PT0S"), trigger("-P1W")), (Some(1500), Some(0), Some(10_080)));
        assert_eq!((trigger("PT5M"), trigger("20261125T090000Z"), trigger("-P99999999999999999999D")), (None, None, Some(MAX_ALARM)));
        assert_eq!(parse_trigger("-PT5M", &["RELATED=END".into()]), None);
    }

    #[test]
    fn counted_weekday_series_end_without_being_walked() {
        let base = to_event(&parse_ics(ICS)[2]).0;
        for interval in 1..10u32 {
            let e = Event { start: d(2026, 1, 1).and_time(NaiveTime::MIN), end: d(2026, 1, 1).and_time(NaiveTime::MIN), repeat: Repeat::Daily, interval, count: Some(9), until: None, byday: vec![0, 3, 5], ..base.clone() };
            let mut seen = 0;
            for k in 0..400 {
                let day = d(2026, 1, 1) + Duration::days(k);
                let matches = k % i64::from(interval) == 0 && e.byday.contains(&(day.weekday().num_days_from_monday() as u8));
                seen += u32::from(matches);
                assert_eq!(e.occurs_on(day), matches && seen <= 9, "interval {interval}, day {day}");
            }
        }
    }

    #[test]
    #[ignore]
    fn calendar_snapshots() {
        let gpu = crate::render::Gpu::new(false).unwrap();
        let cfg = crate::config::Config::default();
        for (theme, t) in [("dark", crate::theme::DARK), ("light", crate::theme::LIGHT)] {
            let env = crate::widgets::focus::test_env(&t, &cfg);
            let mut p = CalendarPanel::new(&env);
            let now = env.now.naive_local();
            let mut form = Form::new(p.selected, now);
            form.title.set("Standup with the whole design and engineering team");
            let mine = form.build().unwrap();
            p.events = Arc::new(vec![mine.clone(), Event { own: false, summary: "Imported".into(), ..mine.clone() }]);
            crate::widgets::focus::shoot(&gpu, &format!("cal-{theme}"), &p, &env);
            p.form = Some(Form::edit(mine));
            crate::widgets::focus::shoot(&gpu, &format!("cal-form-{theme}"), &p, &env);
        }
        std::mem::forget(gpu);
    }
}
