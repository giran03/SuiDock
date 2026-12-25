//! Event reminders, the next event for the clock, and the meeting link a reminder can open.
//!
//! Reminders are one `crate::schedule` source. `State::upto` marks the moment up to which
//! they are handled and is saved, so each occurrence reminds once: across restarts, sleep
//! and however many docks there are.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use serde::{Deserialize, Serialize};

use super::calendar::{self, add_months, CalendarCfg, Event, NextEvent, Repeat};
use crate::alerts::{self, Action, Alert};
use crate::schedule;

const STATE_FILE: &str = "calendar_reminders.json";
const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * MINUTE;
/// How far back missed reminders are still mentioned.
const LOOK_BACK: i64 = 7 * DAY;
/// An event this short, or without a length, still counts as current for this long.
const LEAST_LENGTH: i64 = 15 * MINUTE;
const SNOOZE: i64 = 5 * MINUTE;
/// Reminder lead of imported events without one of their own.
const IMPORTED_LEAD: u32 = 10;
/// All-day events remind from this hour, not from midnight.
const ALL_DAY_HOUR: u32 = 9;
/// Minutes the dock keeps saying "now" after an event started.
const NOW_FOR: i64 = 3;
/// Characters of a title on the dock, so that the time after it is never cut off.
const TITLE_CHARS: usize = 18;

// ---------------------------------------------------------------- meeting links

/// The meeting services a "Join" button may open: each host itself and its subdomains.
const HOSTS: [&str; 5] = ["teams.microsoft.com", "teams.live.com", "zoom.us", "meet.google.com", "webex.com"];
const MAX_URL: usize = 2000;

/// Whether `url` is a plain `https` address of a known meeting service. Event texts come
/// from files other people made, so anything a browser might read differently is refused.
pub fn is_meeting_url(url: &str) -> bool {
    if url.len() > MAX_URL || !url.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\'' | b'<' | b'>' | b'\\' | b'`')) {
        return false;
    }
    let Some(rest) = url.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")).map(|_| &url[8..]) else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // No user name and no escapes: "zoom.us@evil.example" is not zoom.us.
    if authority.contains(['@', '%']) {
        return false;
    }
    let host = authority.strip_suffix(":443").unwrap_or(authority).to_ascii_lowercase();
    if !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.') || host.split('.').any(str::is_empty) {
        return false;
    }
    HOSTS.iter().any(|h| host == *h || host.strip_suffix(h).is_some_and(|sub| sub.ends_with('.')))
}

/// The first meeting link in a location or description.
pub fn meeting_link(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | '|')).find_map(|word| {
        let at = word.as_bytes().windows(8).position(|w| w.eq_ignore_ascii_case(b"https://"))?;
        // Not an address carried inside another one.
        if word[..at].contains("://") {
            return None;
        }
        let url = word[at..].trim_end_matches(['.', ',', ';', ':', '!']);
        is_meeting_url(url).then(|| url.to_string())
    })
}

// ---------------------------------------------------------------- occurrences

/// Candidate dates looked at per event: enough for gaps and exceptions, never the whole
/// history of a series.
const DAILY_STEPS: i64 = 400;
const WEEKLY_STEPS: i64 = 60;
const MONTHLY_STEPS: i64 = 60;
const YEARLY_STEPS: i64 = 40;

/// Start dates of `e` on or after `from`, in order.
pub fn starts_from(e: &Event, from: NaiveDate) -> Box<dyn Iterator<Item = NaiveDate> + '_> {
    let s = e.start.date();
    let from = from.max(s);
    if e.until.is_some_and(|u| u < from) {
        return Box::new(std::iter::empty());
    }
    let interval = i64::from(e.interval.max(1));
    let plus = move |base: NaiveDate, days: i64| Duration::try_days(days).and_then(|d| base.checked_add_signed(d));
    // The first step at or before `from`, in whole intervals.
    let first = move |units: i64| units.max(0) / interval;
    let dates: Box<dyn Iterator<Item = NaiveDate>> = match e.repeat {
        Repeat::None => Box::new((s >= from).then_some(s).into_iter()),
        Repeat::Daily => {
            let k0 = first((from - s).num_days());
            Box::new((k0..k0 + DAILY_STEPS).map_while(move |k| plus(s, k.checked_mul(interval)?)))
        }
        Repeat::Weekly => {
            let monday = s - Duration::days(i64::from(s.weekday().num_days_from_monday()));
            let k0 = first((from - monday).num_days() / 7);
            Box::new((k0..k0 + WEEKLY_STEPS).map_while(move |k| plus(monday, k.checked_mul(interval)?.checked_mul(7)?)).flat_map(move |week| (0..7).filter_map(move |d| plus(week, d))))
        }
        Repeat::Monthly | Repeat::Yearly => {
            let (unit, steps) = if e.repeat == Repeat::Monthly { (1, MONTHLY_STEPS) } else { (12, YEARLY_STEPS) };
            let months = i64::from(from.year() - s.year()) * 12 + i64::from(from.month()) - i64::from(s.month());
            let k0 = first(months / unit);
            Box::new(
                (k0..k0 + steps)
                    .map_while(move |k| k.checked_mul(interval)?.checked_mul(unit).filter(|m| *m < 12 * 10_000))
                    .filter_map(move |m| {
                        let (y, month) = add_months(s.year(), s.month(), m as i32);
                        NaiveDate::from_ymd_opt(y, month, s.day())
                    }),
            )
        }
    };
    Box::new(dates.filter(move |&d| d >= from && e.occurs_on(d)))
}

fn at_date(e: &Event, d: NaiveDate) -> (NaiveDateTime, NaiveDateTime) {
    let start = d.and_time(e.start.time());
    let end = start.checked_add_signed(e.end - e.start).unwrap_or(start);
    (start, end.max(start))
}

/// The moment local clock time `n` means. A time the clocks skip counts an hour later; one
/// that happens twice counts the first time.
pub fn to_ms<Tz: TimeZone>(tz: &Tz, n: NaiveDateTime) -> i64 {
    tz.from_local_datetime(&n)
        .earliest()
        .or_else(|| tz.from_local_datetime(&(n + Duration::hours(1))).earliest())
        .map_or_else(|| n.and_utc().timestamp_millis(), |d| d.timestamp_millis())
}

fn local_of<Tz: TimeZone>(tz: &Tz, ms: i64) -> NaiveDateTime {
    tz.timestamp_millis_opt(ms).earliest().map(|d| d.naive_local()).unwrap_or_default()
}

/// Minutes before the start that `e` reminds, if it does.
fn lead(e: &Event, imported: bool) -> Option<u32> {
    if e.own {
        e.remind
    } else {
        imported.then(|| e.remind.unwrap_or(IMPORTED_LEAD))
    }
}

/// When the reminder for the occurrence starting at `start` is due.
fn remind_at<Tz: TimeZone>(tz: &Tz, e: &Event, start: NaiveDateTime, lead: u32) -> i64 {
    // An alarm from a file counts from midnight, as the file means it.
    let morning = e.all_day && (e.own || e.remind.is_none());
    let anchor = if morning { start.date().and_time(NaiveTime::from_hms_opt(ALL_DAY_HOUR, 0, 0).unwrap_or(NaiveTime::MIN)) } else { start };
    // Whole days are calendar days ("same time the day before"), also over a clock change.
    let day = anchor.checked_sub_signed(Duration::days(i64::from(lead / 1440))).unwrap_or(anchor);
    to_ms(tz, day) - i64::from(lead % 1440) * MINUTE
}

/// Names an event across saves and restarts.
fn ident(e: &Event) -> String {
    if e.own {
        return format!("own{}", e.id);
    }
    // FNV-1a: stable between builds, unlike the standard hasher.
    let hash = e.summary.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("ics{hash:x}-{}", e.start.format("%Y%m%d%H%M"))
}

fn key(e: &Event, start: NaiveDateTime) -> String {
    format!("cal:{}:{}", ident(e), start.format("%Y%m%dT%H%M"))
}

pub struct Due<'a> {
    pub event: &'a Event,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
}

/// The occurrences of `e` whose reminder is after `after`, soonest first.
fn reminders_after<'a, Tz: TimeZone + 'a>(tz: Tz, e: &'a Event, lead: u32, after: i64) -> impl Iterator<Item = (i64, Due<'a>)> + 'a {
    let from = local_of(&tz, after).checked_add_signed(Duration::minutes(i64::from(lead))).map_or(NaiveDate::MAX, |t| t.date());
    let from = from.checked_sub_signed(Duration::days(2)).unwrap_or(from);
    starts_from(e, from).map(move |d| {
        let (start, end) = at_date(e, d);
        (remind_at(&tz, e, start, lead), Due { event: e, start, end })
    })
    .skip_while(move |(at, _)| *at <= after)
}

/// The soonest reminder after `after`.
pub fn next_reminder<Tz: TimeZone>(tz: &Tz, events: &[Event], imported: bool, after: i64) -> Option<i64> {
    events.iter().filter_map(|e| reminders_after(tz.clone(), e, lead(e, imported)?, after).next().map(|(at, _)| at)).min()
}

/// Reminders after `after` and no later than `until`.
pub fn due_between<'a, Tz: TimeZone + 'a>(tz: &Tz, events: &'a [Event], imported: bool, after: i64, until: i64) -> Vec<Due<'a>> {
    let mut out = Vec::new();
    for e in events {
        let Some(lead) = lead(e, imported) else { continue };
        out.extend(reminders_after(tz.clone(), e, lead, after).take_while(|(at, _)| *at <= until).take(16).map(|(_, d)| d));
    }
    out
}

/// Over by the time its reminder could be shown: the PC was off or asleep through it.
fn missed<Tz: TimeZone>(tz: &Tz, start: NaiveDateTime, end: NaiveDateTime, now: i64) -> bool {
    now > to_ms(tz, end).max(to_ms(tz, start) + LEAST_LENGTH)
}

// ---------------------------------------------------------------- state

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snooze {
    pub at: i64,
    pub key: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Reminders up to this moment are done.
    pub upto: i64,
    /// The "imported events" setting `upto` was last moved under.
    pub imported: bool,
    pub snoozed: Vec<Snooze>,
}

impl State {
    /// Moves `upto` past what must not fire late: on first use, after the clock was set far
    /// back, and for reminders that only came to exist through a change (`changed`, the
    /// moment events were edited or imported) or a setting. True when something moved.
    pub fn settle(&mut self, now: i64, changed: Option<i64>, imported: bool) -> bool {
        let before = (self.upto, self.imported);
        if self.upto <= 0 || self.upto > now + 36 * 60 * MINUTE || self.imported != imported {
            self.upto = now;
        } else if let Some(at) = changed {
            self.upto = self.upto.max(at.min(now));
        }
        self.imported = imported;
        before != (self.upto, self.imported)
    }

    /// What is due at `now`: moves `upto` on and drops the snoozes it returns. Returns the
    /// reminders to show, the titles of the missed ones, and the snoozed keys that are due.
    pub fn take<'a, Tz: TimeZone + 'a>(&mut self, tz: &Tz, events: &'a [Event], now: i64) -> (Vec<Due<'a>>, Vec<String>, Vec<String>) {
        let after = self.upto.max(now - LOOK_BACK);
        let (mut show, mut late) = (Vec::new(), Vec::new());
        for due in due_between(tz, events, self.imported, after, now) {
            if missed(tz, due.start, due.end, now) {
                late.push(title_of(due.event).to_string());
            } else {
                show.push(due);
            }
        }
        self.upto = self.upto.max(now);
        let (ready, waiting) = std::mem::take(&mut self.snoozed).into_iter().partition(|s| s.at <= now);
        self.snoozed = waiting;
        let ready: Vec<Snooze> = ready;
        (show, late, ready.into_iter().map(|s| s.key).collect())
    }
}

/// When the events last changed, and how often: (count, moment).
static CHANGED: Mutex<(u64, i64)> = Mutex::new((0, 0));

/// Told by the store after each change.
pub fn events_changed() {
    let mut c = CHANGED.lock().unwrap_or_else(|e| e.into_inner());
    *c = (c.0 + 1, schedule::now_ms());
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static SEEN: Cell<u64> = const { Cell::new(0) };
    static IMPORTED: Cell<bool> = const { Cell::new(false) };
}

/// The settings, or what was last read of them while the app state is busy.
fn config() -> (bool, bool) {
    thread_local!(static CLOCK_24H: Cell<bool> = const { Cell::new(true) });
    if let Some((imported, h24)) = crate::app::with(|a| (a.cfg.opt::<CalendarCfg>("clock").remind_imported, a.cfg.clock_24h)) {
        IMPORTED.set(imported);
        CLOCK_24H.set(h24);
    }
    (IMPORTED.get(), CLOCK_24H.get())
}

/// Runs `f` on the loaded and settled state, and saves it when something moved.
fn with_state<R>(now: i64, f: impl FnOnce(&mut State) -> (R, bool)) -> R {
    let imported = config().0;
    let (count, at) = *CHANGED.lock().unwrap_or_else(|e| e.into_inner());
    let changed = (SEEN.replace(count) != count).then_some(at);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let s = s.get_or_insert_with(|| crate::store::load(STATE_FILE));
        let settled = s.settle(now, changed, imported);
        let (out, dirty) = f(s);
        if settled || dirty {
            crate::store::save(STATE_FILE, s);
        }
        out
    })
}

pub fn next_due() -> Option<i64> {
    let events = calendar::events();
    with_state(schedule::now_ms(), |s| {
        let next = next_reminder(&Local, &events, s.imported, s.upto);
        (next.into_iter().chain(s.snoozed.iter().map(|z| z.at)).min(), false)
    })
}

pub fn fire(now: i64) {
    let events: Arc<Vec<Event>> = calendar::events();
    let (show, late, snoozed) = with_state(now, |s| (s.take(&Local, &events, now), true));
    let h24 = config().1;
    for due in &show {
        show_card(card(due.event, due.start, now, h24));
    }
    for wanted in snoozed {
        // Gone when the event was deleted or moved meanwhile.
        if let Some((e, start)) = find(&events, &wanted) {
            show_card(card(e, start, now, h24));
        }
    }
    if !late.is_empty() {
        alerts::show(missed_card(&late));
    }
}

thread_local! {
    /// Keys of the cards shown, so that a deleted or changed event takes its card along.
    static SHOWN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn show_card(a: Alert) {
    SHOWN.with(|s| s.borrow_mut().push(a.key.clone()));
    alerts::show(a);
}

/// Takes the cards of the own event `id` off the screen (UI thread).
pub fn forget(id: u64) {
    let prefix = format!("cal:own{id}:");
    SHOWN.with(|s| {
        s.borrow_mut().retain(|key| {
            let gone = key.starts_with(&prefix);
            if gone {
                alerts::dismiss(key);
            }
            !gone
        })
    });
}

/// The occurrence a snoozed card's key names.
fn find<'a>(events: &'a [Event], wanted: &str) -> Option<(&'a Event, NaiveDateTime)> {
    let (_, stamp) = wanted.rsplit_once(':')?;
    let start = NaiveDateTime::parse_from_str(stamp, "%Y%m%dT%H%M").ok()?;
    let d = start.date();
    events.iter().map(|e| (e, at_date(e, d).0)).find(|&(e, at)| key(e, at) == wanted && e.occurs_on(d))
}

fn snooze(key: String) {
    let now = schedule::now_ms();
    with_state(now, |s| {
        s.snoozed.retain(|z| z.key != key);
        s.snoozed.push(Snooze { at: now + SNOOZE, key });
        ((), true)
    });
    schedule::poke();
}

fn title_of(e: &Event) -> &str {
    let t = e.summary.trim();
    if t.is_empty() { "Event" } else { t }
}

pub fn clock_time(t: NaiveDateTime, h24: bool) -> String {
    t.format(if h24 { "%H:%M" } else { "%-I:%M %p" }).to_string()
}

/// "Today at 14:00, in 10 min", "Tomorrow, all day".
fn when_text(start: NaiveDateTime, all_day: bool, now: NaiveDateTime, h24: bool) -> String {
    let day = match (start.date() - now.date()).num_days() {
        0 => "Today".to_string(),
        1 => "Tomorrow".to_string(),
        _ => start.format("%a %-d %b").to_string(),
    };
    if all_day {
        return format!("{day}, all day");
    }
    let mins = ((start - now).num_seconds() + 59).div_euclid(60);
    let rest = match mins {
        1..=59 => format!(", in {mins} min"),
        -59..=-1 => format!(", started {} min ago", -mins),
        0 => ", now".to_string(),
        _ => String::new(),
    };
    format!("{day} at {}{rest}", clock_time(start, h24))
}

fn card(e: &Event, start: NaiveDateTime, now: i64, h24: bool) -> Alert {
    let key = key(e, start);
    let mut message = when_text(start, e.all_day, local_of(&Local, now), h24);
    let place = e.location.trim();
    if !place.is_empty() && !place.contains("://") {
        message.push_str(&format!(" \u{b7} {place}"));
    }
    let mut actions = Vec::new();
    if let Some(url) = meeting_link(&e.location).or_else(|| meeting_link(&e.link)) {
        // ShellExecute pumps messages, so it waits until the app state is free.
        actions.push(Action::new("Join", move || crate::app::defer(move || crate::sys::open(&url))));
    }
    let again = key.clone();
    actions.push(Action::new("Snooze 5 min", move || snooze(again)));
    Alert { key, icon: "event", title: title_of(e).to_string(), message, sound: true, stays: true, actions }
}

fn missed_card(titles: &[String]) -> Alert {
    let title = if titles.len() == 1 { "Missed reminder".to_string() } else { format!("{} missed reminders", titles.len()) };
    let mut message = titles.iter().take(2).cloned().collect::<Vec<_>>().join(", ");
    if titles.len() > 2 {
        message.push_str(&format!(" and {} more", titles.len() - 2));
    }
    Alert { key: "cal:missed".into(), icon: "event", title, message, sound: false, stays: true, actions: Vec::new() }
}

// ---------------------------------------------------------------- next event

/// `s` cut to `max` characters, ending in an ellipsis when something was left out.
fn clip_title(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{}\u{2026}", cut.trim_end())
}

/// "Standup in 12 min" from the chosen time before a timed event, "Standup now" just after
/// it started.
pub fn next_event_text<Tz: TimeZone>(tz: &Tz, events: &[Event], now: i64, window: NextEvent, h24: bool) -> Option<String> {
    let lead = window.minutes()?;
    let today = local_of(tz, now).date();
    let mut best: Option<(bool, i64, NaiveDateTime, &Event)> = None;
    for e in events.iter().filter(|e| !e.all_day) {
        for d in [today.pred_opt(), Some(today), today.succ_opt()].into_iter().flatten() {
            if !e.occurs_on(d) {
                continue;
            }
            // `occurs_on` also says yes to the later days of a long single event.
            if e.repeat == Repeat::None && d != e.start.date() {
                continue;
            }
            let start = at_date(e, d).0;
            let until = to_ms(tz, start) - now;
            let started = until <= 0;
            let shown = if started {
                until > -NOW_FOR * MINUTE
            } else {
                lead.map_or(d == today, |m| until <= i64::from(m) * MINUTE)
            };
            // One just started comes before the next; otherwise the soonest.
            if shown && best.is_none_or(|b| (!started, until) < (!b.0, b.1)) {
                best = Some((started, until, start, e));
            }
        }
    }
    let (started, until, start, e) = best?;
    let title = clip_title(title_of(e), TITLE_CHARS);
    let mins = (until + MINUTE - 1) / MINUTE;
    Some(match () {
        _ if started => format!("{title} now"),
        _ if mins < 60 => format!("{title} in {mins} min"),
        _ => format!("{title} at {}", clock_time(start, h24)),
    })
}

/// `next_event_text` for the clock, worked out once a minute however many docks ask.
pub fn next_on_clock(now: chrono::DateTime<Local>, window: NextEvent, h24: bool) -> Option<String> {
    type Seen = (i64, u64, NextEvent, bool, Option<String>);
    thread_local!(static LAST: RefCell<Option<Seen>> = const { RefCell::new(None) });
    window.minutes()?;
    let minute = now.timestamp().div_euclid(60);
    let count = CHANGED.lock().unwrap_or_else(|e| e.into_inner()).0;
    LAST.with(|last| {
        if let Some((m, c, w, h, text)) = &*last.borrow() {
            if (*m, *c, *w, *h) == (minute, count, window, h24) {
                return text.clone();
            }
        }
        // Whole minutes, as the clock itself shows them.
        let at = now.with_second(0).and_then(|t| t.with_nanosecond(0)).unwrap_or(now).timestamp_millis();
        let text = next_event_text(&Local, &calendar::events(), at, window, h24);
        *last.borrow_mut() = Some((minute, count, window, h24, text.clone()));
        text
    })
}

#[cfg(test)]
#[path = "reminders_tests.rs"]
pub mod tests;
