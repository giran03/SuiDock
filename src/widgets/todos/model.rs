//! The task list: its shape on disk, the operations on it, due times, repetition and order,
//! and the one copy of it this process works on (every monitor's widget, the popup, the
//! Command Bar and the reminders). Everything but the last part is pure.

use std::cell::RefCell;

use chrono::{Datelike, Days, Months, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};
use serde::{Deserialize, Deserializer, Serialize};

pub(crate) const FILE: &str = "todos.json";
/// The list as it was before due times were first written into it.
pub(crate) const BACKUP: &str = "todos.before-due.json";
pub(crate) const MAX_TASKS: usize = 500;
/// Characters of one task.
pub(crate) const MAX_TEXT: usize = 400;
/// When a dated task with no time counts as due for reminders.
pub(crate) const MORNING: NaiveTime = match NaiveTime::from_hms_opt(9, 0, 0) {
    Some(t) => t,
    None => NaiveTime::MIN,
};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Due {
    pub date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<NaiveTime>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    #[default]
    None,
    Low,
    Medium,
    High,
}

impl Priority {
    pub const ALL: [Priority; 4] = [Priority::None, Priority::Low, Priority::Medium, Priority::High];
    pub fn name(self) -> &'static str {
        ["No priority", "Low", "Medium", "High"][self as usize]
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    None,
    Daily,
    Weekdays,
    Weekly,
    Monthly,
}

impl Repeat {
    pub const ALL: [Repeat; 5] = [Repeat::None, Repeat::Daily, Repeat::Weekdays, Repeat::Weekly, Repeat::Monthly];
    pub fn name(self) -> &'static str {
        ["Once", "Daily", "Weekdays", "Weekly", "Monthly"][self as usize]
    }
}

/// What has been reminded.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Remind {
    /// The due moment a reminder was last given for: another one is pending.
    pub fired: Option<Due>,
    /// Ring again at this moment (UTC milliseconds).
    pub snooze: Option<i64>,
}

/// The occurrence that completing a repeating task made.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spawn {
    pub id: u64,
    pub due: Due,
}

/// A value that cannot be read costs itself only, not the whole list.
fn lenient<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Todo {
    pub id: u64,
    pub text: String,
    pub done: bool,
    /// Unix seconds.
    pub created: i64,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub due: Option<Due>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "is_default")]
    pub priority: Priority,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "is_default")]
    pub repeat: Repeat,
    /// The day of the month a monthly task belongs to (31 stays 31 after February).
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "is_default")]
    pub month_day: u8,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "is_default")]
    pub remind: Remind,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub spawned: Option<Spawn>,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

impl Todo {
    /// Uses something the first version of the file did not have.
    fn extended(&self) -> bool {
        self.due.is_some() || self.priority != Priority::None || self.repeat != Repeat::None || self.remind != Remind::default()
    }
}

/// Puts values from disk that make no sense out of the way.
fn sanitize(list: &mut [Todo]) {
    let ok = |d: Due| (1970..3000).contains(&d.date.year());
    for t in list {
        t.due = t.due.filter(|d| ok(*d));
        t.remind.fired = t.remind.fired.filter(|d| ok(*d));
        if t.month_day > 31 {
            t.month_day = 0;
        }
    }
}

/// What a new task is made of.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct New {
    pub text: String,
    pub due: Option<Due>,
    pub priority: Priority,
    pub repeat: Repeat,
    pub month_day: u8,
}

impl From<&str> for New {
    fn from(text: &str) -> New {
        New { text: text.to_string(), ..New::default() }
    }
}

fn next_id(list: &[Todo]) -> u64 {
    list.iter().map(|t| t.id).max().unwrap_or(0).saturating_add(1)
}

/// Adds a task at the top. Returns false for blank text or a full list.
pub fn add(list: &mut Vec<Todo>, new: impl Into<New>, now: i64) -> bool {
    let new = new.into();
    let text: String = new.text.trim().chars().take(MAX_TEXT).collect();
    if text.is_empty() || list.len() >= MAX_TASKS {
        return false;
    }
    let mut t = Todo { id: next_id(list), text, created: now, due: new.due, priority: new.priority, repeat: new.repeat, month_day: new.month_day, ..Todo::default() };
    mark_past(&mut t, local_of(now));
    list.insert(0, t);
    true
}

/// The wall clock time of a Unix time in seconds.
fn local_of(secs: i64) -> NaiveDateTime {
    chrono::DateTime::from_timestamp(secs, 0).unwrap_or_default().with_timezone(&chrono::Local).naive_local()
}

/// A due moment that is already past when it is set does not ring.
fn mark_past(t: &mut Todo, now: NaiveDateTime) {
    t.remind.fired = t.due.filter(|d| d.date.and_time(d.time.unwrap_or(MORNING)) <= now);
}

/// Sets when a task is due; the old reminder and snooze are forgotten.
pub fn set_due(list: &mut [Todo], id: u64, due: Option<Due>, now: NaiveDateTime) {
    let Some(t) = list.iter_mut().find(|t| t.id == id) else { return };
    if t.due == due {
        return;
    }
    // Only another day moves the day of the month: 31 stays 31 in February.
    let same_day = t.due.map(|d| d.date) == due.map(|d| d.date);
    t.due = due;
    t.month_day = match due {
        Some(_) if same_day && t.repeat == Repeat::Monthly && t.month_day != 0 => t.month_day,
        Some(d) if t.repeat == Repeat::Monthly => d.date.day() as u8,
        _ => 0,
    };
    t.remind.snooze = None;
    mark_past(t, now);
}

/// A repeating task needs a day to repeat from: today, when it has none.
pub fn set_repeat(list: &mut [Todo], id: u64, repeat: Repeat, now: NaiveDateTime) {
    let Some(t) = list.iter_mut().find(|t| t.id == id && t.repeat != repeat) else { return };
    t.repeat = repeat;
    if repeat != Repeat::None && t.due.is_none() {
        t.due = Some(Due { date: now.date(), time: None });
        mark_past(t, now);
    }
    t.month_day = match t.due {
        Some(d) if repeat == Repeat::Monthly => d.date.day() as u8,
        _ => 0,
    };
}

fn month_len(year: i32, month: u32) -> u32 {
    (28..=31).rev().find(|d| NaiveDate::from_ymd_opt(year, month, *d).is_some()).unwrap_or(28)
}

/// Day `day` of the month `months` after that of `date`, or its last day.
pub(crate) fn month_day(date: NaiveDate, months: u32, day: u32) -> Option<NaiveDate> {
    let first = date.with_day(1)?.checked_add_months(Months::new(months))?;
    NaiveDate::from_ymd_opt(first.year(), first.month(), day.clamp(1, month_len(first.year(), first.month())))
}

pub(crate) fn is_weekend(d: NaiveDate) -> bool {
    matches!(d.weekday(), Weekday::Sat | Weekday::Sun)
}

/// The occurrence after `due`: the first one that is not already past.
pub fn next_occurrence(due: Due, repeat: Repeat, anchor: u8, now: NaiveDateTime) -> Option<Due> {
    let anchor = if anchor == 0 { due.date.day() } else { u32::from(anchor) };
    let ahead = |d: NaiveDate| match due.time {
        Some(t) => d.and_time(t) > now,
        None => d >= now.date(),
    };
    let mut date = due.date;
    // Bounded: from 1970 to here is well under this many days.
    for k in 1..400_000u32 {
        date = match repeat {
            Repeat::None => return None,
            Repeat::Daily => date.checked_add_days(Days::new(1))?,
            Repeat::Weekly => date.checked_add_days(Days::new(7))?,
            Repeat::Weekdays => {
                let mut d = date.checked_add_days(Days::new(1))?;
                while is_weekend(d) {
                    d = d.checked_add_days(Days::new(1))?;
                }
                d
            }
            Repeat::Monthly => month_day(due.date, k, anchor)?,
        };
        if ahead(date) {
            return Some(Due { date, time: due.time });
        }
    }
    None
}

/// Checks or unchecks a task. Completing a repeating one puts its next occurrence in its
/// place, above the completed one; unchecking takes that one away again if it is untouched.
pub fn toggle(list: &mut Vec<Todo>, id: u64, now: NaiveDateTime) -> bool {
    let Some(i) = list.iter().position(|t| t.id == id) else { return false };
    if !list[i].done {
        let t = list[i].clone();
        list[i].remind.snooze = None;
        let due = t.due.unwrap_or(Due { date: now.date(), time: None });
        let Some(next) = next_occurrence(due, t.repeat, t.month_day, now) else {
            list[i].done = true;
            return true;
        };
        let month_day = if t.repeat == Repeat::Monthly && t.month_day == 0 { due.date.day() as u8 } else { t.month_day };
        if list.len() >= MAX_TASKS {
            // No room for a completed copy: the task itself moves on.
            list[i].due = Some(next);
            list[i].month_day = month_day;
            list[i].remind = Remind::default();
            return true;
        }
        let mut new = Todo { id: next_id(list), due: Some(next), month_day, remind: Remind::default(), spawned: None, ..t };
        mark_past(&mut new, now);
        list[i].done = true;
        list[i].spawned = Some(Spawn { id: new.id, due: next });
        list.insert(i, new);
    } else {
        let t = &mut list[i];
        t.done = false;
        if t.remind.fired != t.due {
            mark_past(t, now);
        }
        if let Some(spawn) = t.spawned.take() {
            let (created, text, repeat, priority) = (t.created, t.text.clone(), t.repeat, t.priority);
            let untouched = list.iter().position(|n| n.id == spawn.id && n.created == created && !n.done && n.due == Some(spawn.due) && n.text == text && n.repeat == repeat && n.priority == priority);
            match untouched {
                Some(n) => {
                    list.remove(n);
                }
                // The next one lives its own life: the reopened task must not make another.
                None => {
                    if let Some(t) = list.iter_mut().find(|t| t.id == id) {
                        t.repeat = Repeat::None;
                    }
                }
            }
        }
    }
    true
}

pub fn remove(list: &mut Vec<Todo>, id: u64) -> bool {
    let n = list.len();
    list.retain(|t| t.id != id);
    list.len() != n
}

/// Takes out the tasks `gone` says, with where they were.
pub fn take(list: &mut Vec<Todo>, gone: impl Fn(&Todo) -> bool) -> Vec<(usize, Todo)> {
    let removed = list.iter().enumerate().filter(|(_, t)| gone(t)).map(|(i, t)| (i, t.clone())).collect();
    list.retain(|t| !gone(t));
    removed
}

/// Undoes `take`. A task added since may have got the id of a removed one.
pub fn put_back(list: &mut Vec<Todo>, removed: Vec<(usize, Todo)>) {
    for (i, mut t) in removed {
        if list.contains(&t) {
            continue;
        }
        if list.iter().any(|have| have.id == t.id) {
            t.id = next_id(list);
        }
        list.insert(i.min(list.len()), t);
    }
}

/// Undoes completing a repeating task: `before` comes back exactly and the occurrence it
/// made (`spawned`, as it was made) goes. One that was changed since stays, and then
/// `before` no longer repeats. A reminder given in between is not a change.
pub fn restore(list: &mut Vec<Todo>, mut before: Todo, spawned: &Todo) {
    let as_made = |t: &Todo| Todo { remind: spawned.remind, ..t.clone() } == *spawned;
    match list.iter().position(as_made) {
        Some(i) => {
            list.remove(i);
        }
        // Ids are used again, so the creation time has to match as well.
        None if list.iter().any(|t| t.id == spawned.id && t.created == spawned.created) => before.repeat = Repeat::None,
        None => {}
    }
    match list.iter_mut().find(|t| t.id == before.id && t.created == before.created) {
        Some(t) => *t = before,
        None => put_back(list, vec![(0, before)]),
    }
}

/// (done, total).
pub fn progress(list: &[Todo]) -> (usize, usize) {
    (list.iter().filter(|t| t.done).count(), list.len())
}

pub fn overdue(t: &Todo, now: NaiveDateTime) -> bool {
    !t.done && t.due.is_some_and(|d| d.date < now.date() || d.time.is_some_and(|time| d.date.and_time(time) < now))
}

/// Open tasks overdue, and open ones due later today.
pub fn pressing(list: &[Todo], now: NaiveDateTime) -> (usize, usize) {
    let late = list.iter().filter(|t| overdue(t, now)).count();
    let today = list.iter().filter(|t| !t.done && !overdue(t, now) && t.due.is_some_and(|d| d.date == now.date())).count();
    (late, today)
}

/// Sorts by day and time; a day with no time comes after that day's times.
fn due_key(t: &Todo) -> (NaiveDate, bool, NaiveTime) {
    match t.due {
        Some(d) => (d.date, d.time.is_none(), d.time.unwrap_or(NaiveTime::MIN)),
        None => (NaiveDate::MAX, true, NaiveTime::MIN),
    }
}

/// The open task due soonest, overdue ones included.
pub fn next_dated(list: &[Todo]) -> Option<&Todo> {
    list.iter().filter(|t| !t.done && t.due.is_some()).min_by_key(|t| due_key(t))
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    MyOrder,
    Due,
    Priority,
}

/// A line of the list as shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Line {
    Group(&'static str),
    /// Index into the list.
    Task(usize),
}

pub fn view(list: &[Todo], sort: Sort, hide_done: bool, now: NaiveDateTime) -> Vec<Line> {
    let mut at: Vec<usize> = (0..list.len()).filter(|&i| !hide_done || !list[i].done).collect();
    match sort {
        Sort::MyOrder => at.into_iter().map(Line::Task).collect(),
        Sort::Priority => {
            at.sort_by_key(|&i| (list[i].done, std::cmp::Reverse(list[i].priority), due_key(&list[i])));
            at.into_iter().map(Line::Task).collect()
        }
        Sort::Due => {
            let group = |t: &Todo| match t.due {
                _ if t.done => (4, "Done"),
                _ if overdue(t, now) => (0, "Overdue"),
                Some(d) if d.date == now.date() => (1, "Today"),
                Some(_) => (2, "Later"),
                None => (3, "No date"),
            };
            at.sort_by_key(|&i| (group(&list[i]).0, due_key(&list[i])));
            let mut out = Vec::new();
            let mut last = None;
            for i in at {
                let (_, name) = group(&list[i]);
                if last != Some(name) {
                    out.push(Line::Group(name));
                    last = Some(name);
                }
                out.push(Line::Task(i));
            }
            out
        }
    }
}

/// Swaps a task with its neighbour (`dir` -1 up, 1 down) among those shown.
pub fn move_by(list: &mut [Todo], id: u64, dir: i32, hide_done: bool) -> bool {
    let shown: Vec<usize> = (0..list.len()).filter(|&i| !hide_done || !list[i].done).collect();
    let Some(at) = shown.iter().position(|&i| list[i].id == id) else { return false };
    let Some(&other) = at.checked_add_signed(dir as isize).and_then(|j| shown.get(j)) else { return false };
    list.swap(shown[at], other);
    true
}

/// "Today", "Tomorrow", "Fri", "26 Dec" or "Dec 26 2027".
pub fn day_name(date: NaiveDate, today: NaiveDate, day_first: bool) -> String {
    match (date - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        2..=6 => date.format("%a").to_string(),
        _ => {
            let short = if day_first { date.format("%-d %b") } else { date.format("%b %-d") };
            if date.year() == today.year() { short.to_string() } else { format!("{short} {}", date.year()) }
        }
    }
}

pub fn clock(time: NaiveTime, h24: bool) -> String {
    if h24 {
        format!("{:02}:{:02}", time.hour(), time.minute())
    } else {
        time.format("%-I:%M %p").to_string()
    }
}

pub fn due_label(due: Due, today: NaiveDate, day_first: bool, h24: bool) -> String {
    let day = day_name(due.date, today, day_first);
    match due.time {
        Some(t) => format!("{day} {}", clock(t, h24)),
        None => day,
    }
}

// ---- the one list of this process -----------------------------------------------------------

#[derive(Default)]
struct Store {
    list: Vec<Todo>,
    loaded: bool,
    /// The last save failed: the file is older than the list.
    unsaved: bool,
    /// Never read so far, or not saved: the moment (UTC milliseconds) to try again.
    retry_at: i64,
}

/// Wait before a file that could not be read or written is tried again.
const RETRY_MS: i64 = 30_000;

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::default());
}

#[cfg(not(test))]
fn dir() -> std::path::PathBuf {
    crate::config::data_dir().join("store")
}

/// Tests must never touch the user's own list.
#[cfg(test)]
fn dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("suidock-todos-{}-{:?}", std::process::id(), std::thread::current().id()))
}

/// Takes over what the file holds. False when it cannot be read: what is held here stays,
/// and an empty list is never taken for it.
fn load() -> bool {
    let path = dir().join(FILE);
    let held = STORE.with(|s| s.borrow().loaded);
    let found = match crate::config::read_patiently(&path) {
        Ok(bytes) => match serde_json::from_slice::<Vec<Todo>>(&bytes) {
            Ok(mut list) => {
                sanitize(&mut list);
                Some(list)
            }
            Err(e) => {
                crate::log(&format!("{}: {e}", path.display()));
                // Damaged: kept aside, then what was read before goes back in its place.
                if !crate::config::set_aside(&path) {
                    None
                } else if held {
                    Some(write_back())
                } else {
                    Some(Vec::new())
                }
            }
        },
        // No file is an empty list at the start. Later it went missing under us (a sync tool
        // swapping it, a folder that is away): what is held goes back.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(if held { write_back() } else { Vec::new() }),
        Err(e) => {
            crate::log(&format!("{}: {e}", path.display()));
            None
        }
    };
    let Some(list) = found else {
        STORE.with(|s| s.borrow_mut().retry_at = crate::schedule::now_ms() + RETRY_MS);
        return false;
    };
    let changed = STORE.with(|s| {
        let mut s = s.borrow_mut();
        let changed = !s.loaded || s.list != list;
        (s.list, s.loaded) = (list, true);
        if !s.unsaved {
            s.retry_at = 0;
        }
        changed
    });
    STORE.with(|s| super::remind::settle(&s.borrow().list));
    crate::schedule::poke();
    if changed {
        crate::events::post_data(crate::widgets::Kind::Todos, ());
    }
    true
}

fn note_saved(saved: bool) {
    STORE.with(|s| {
        let mut s = s.borrow_mut();
        s.unsaved = !saved;
        s.retry_at = if saved { 0 } else { crate::schedule::now_ms() + RETRY_MS };
    });
}

/// Saves the list held here and returns it.
fn write_back() -> Vec<Todo> {
    let list = STORE.with(|s| s.borrow().list.clone());
    if !list.is_empty() {
        note_saved(save(&list));
    }
    list
}

/// Tries a save that failed again, once its time has come.
pub fn save_again(now: i64) {
    if STORE.with(|s| s.borrow().unsaved && now >= s.borrow().retry_at) {
        note_saved(read(save));
    }
}

/// Runs `f` on the list, reading it first if it never was. While it cannot be read `f`
/// sees no tasks; `unread` says so.
pub fn read<R>(f: impl FnOnce(&[Todo]) -> R) -> R {
    // Not at every draw: a locked file makes each try wait a moment.
    // (Inside another `read` it cannot be borrowed for writing: that one has just tried.)
    if STORE.with(|s| s.try_borrow_mut().is_ok_and(|s| !s.loaded && crate::schedule::now_ms() >= s.retry_at)) {
        load();
    }
    STORE.with(|s| f(&s.borrow().list))
}

/// The list was never read: nothing may be shown as empty or written.
pub fn unread() -> bool {
    STORE.with(|s| !s.borrow().loaded)
}

/// When to try again, while the list is unread or not saved.
pub fn retry_at() -> Option<i64> {
    STORE.with(|s| Some(s.borrow().retry_at).filter(|_| !s.borrow().loaded || s.borrow().unsaved))
}

/// Reads the file again (a popup opens). One that is behind what is held here is written.
pub fn reload() {
    if STORE.with(|s| s.borrow().unsaved) {
        save_again(i64::MAX);
    } else {
        load();
    }
}

/// Keeps one copy of a file from before due times, ahead of the first write that has them.
/// False when the copy was needed and could not be made.
pub(crate) fn back_up(dir: &std::path::Path, list: &[Todo]) -> bool {
    let (file, copy) = (dir.join(FILE), dir.join(BACKUP));
    if copy.exists() || !list.iter().any(Todo::extended) {
        return true;
    }
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        // No file, nothing to keep. One that cannot be read now is not to be replaced.
        Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
    };
    match serde_json::from_slice::<Vec<Todo>>(&bytes) {
        Ok(old) if !old.iter().any(Todo::extended) => std::fs::write(&copy, bytes).is_ok(),
        _ => true,
    }
}

/// Said when a change could not be saved.
pub(crate) const UNSAVED: &str = "The list could not be saved. Check that the disk is not full.";
/// Said while the file cannot be read.
pub(crate) const UNREAD: &str = "Your todos cannot be read right now.";

fn save(list: &[Todo]) -> bool {
    let dir = dir();
    back_up(&dir, list) && crate::config::save_json_in(&dir, FILE, list)
}

/// Changes the list for everyone: saves it, re-arms the reminders, takes down cards that no
/// longer apply and has every dock redraw. The second value says what went wrong: the list
/// could not be saved, or was never read and so is not changed at all.
pub fn edit<R: Default>(f: impl FnOnce(&mut Vec<Todo>) -> R) -> (R, Option<&'static str>) {
    read(|_| ());
    if unread() {
        return (R::default(), Some(UNREAD));
    }
    let (out, changed) = STORE.with(|s| {
        let list = &mut s.borrow_mut().list;
        let before = list.clone();
        (f(list), *list != before)
    });
    if !changed {
        return (out, None);
    }
    let saved = read(save);
    note_saved(saved);
    read(super::remind::settle);
    crate::schedule::poke();
    // The docks on other monitors have to redraw.
    crate::events::post_data(crate::widgets::Kind::Todos, ());
    (out, (!saved).then_some(UNSAVED))
}

/// Fills the list without touching the disk.
#[cfg(test)]
pub(crate) fn seed(list: Vec<Todo>) {
    STORE.with(|s| *s.borrow_mut() = Store { list, loaded: true, ..Store::default() });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }
    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
        date(y, m, d).and_hms_opt(h, min, 0).unwrap()
    }
    fn due(y: i32, m: u32, d: u32, time: Option<(u32, u32)>) -> Due {
        Due { date: date(y, m, d), time: time.map(|(h, m)| NaiveTime::from_hms_opt(h, m, 0).unwrap()) }
    }
    fn task(id: u64, due: Option<Due>) -> Todo {
        Todo { id, text: format!("t{id}"), due, ..Todo::default() }
    }
    const NOW: fn() -> NaiveDateTime = || at(2026, 12, 24, 12, 0);

    #[test]
    fn add_toggle_remove_clear() {
        let mut l = Vec::new();
        assert!(!add(&mut l, "   ", 1));
        assert!(add(&mut l, " first ", 1));
        assert!(add(&mut l, "second", 2));
        assert_eq!(l[0].text, "second");
        assert_eq!(l[0].id, 2);
        assert!(toggle(&mut l, 1, NOW()));
        assert!(!toggle(&mut l, 99, NOW()));
        assert_eq!(progress(&l), (1, 2));
        assert_eq!(take(&mut l, |t| t.done).len(), 1);
        assert_eq!(l.len(), 1);
        assert!(remove(&mut l, 2));
        assert!(!remove(&mut l, 2));
        assert_eq!(progress(&l), (0, 0));
    }

    #[test]
    fn ids_stay_unique_after_removal() {
        let mut l = Vec::new();
        add(&mut l, "a", 1);
        add(&mut l, "b", 1);
        remove(&mut l, 1);
        add(&mut l, "c", 1);
        assert_eq!(l.iter().map(|t| t.id).collect::<Vec<_>>(), vec![3, 2]);
    }

    #[test]
    fn list_and_text_are_bounded() {
        let mut l = Vec::new();
        for i in 0..MAX_TASKS + 5 {
            add(&mut l, format!("t{i}").as_str(), 0);
        }
        assert_eq!(l.len(), MAX_TASKS);
        let mut l = Vec::new();
        add(&mut l, "é".repeat(MAX_TEXT + 9).as_str(), 0);
        assert_eq!(l[0].text.chars().count(), MAX_TEXT);
    }

    #[test]
    fn old_files_load_and_stay_as_they_were() {
        let old = r#"[{"id":1,"text":"naïve \"quoted\"","done":true,"created":42}]"#;
        let l: Vec<Todo> = serde_json::from_str(old).unwrap();
        assert_eq!(l[0], Todo { id: 1, text: "naïve \"quoted\"".into(), done: true, created: 42, ..Todo::default() });
        // Untouched tasks are written with the old keys only.
        assert_eq!(serde_json::to_string(&l).unwrap(), old);
    }

    #[test]
    fn new_fields_round_trip_and_a_bad_one_costs_only_itself() {
        let mut t = task(1, Some(due(2026, 12, 31, Some((9, 30)))));
        t.priority = Priority::High;
        t.repeat = Repeat::Monthly;
        t.month_day = 31;
        t.remind = Remind { fired: t.due, snooze: Some(5) };
        t.spawned = Some(Spawn { id: 2, due: due(2027, 1, 31, None) });
        let s = serde_json::to_string(&vec![t.clone()]).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Todo>>(&s).unwrap(), vec![t]);
        let bad = r#"[{"id":1,"text":"a","done":false,"created":0,"due":{"date":"soon"},"priority":"urgent","repeat":7,"month_day":900,"remind":null}]"#;
        let l: Vec<Todo> = serde_json::from_str(bad).unwrap();
        assert_eq!((l[0].text.as_str(), l[0].due, l[0].priority, l[0].repeat, l[0].month_day), ("a", None, Priority::None, Repeat::None, 0));
        let mut far = vec![task(1, Some(due(1, 1, 1, None)))];
        sanitize(&mut far);
        assert_eq!(far[0].due, None);
    }

    #[test]
    fn the_old_file_is_backed_up_once_before_the_first_new_one() {
        let dir = std::env::temp_dir().join(format!("suidock-todos-{}-backup", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = r#"[{"id":1,"text":"a","done":false,"created":0}]"#;
        std::fs::write(dir.join(FILE), old).unwrap();
        // Nothing new: no copy.
        assert!(back_up(&dir, &[task(1, None)]));
        assert!(!dir.join(BACKUP).exists());
        assert!(back_up(&dir, &[task(1, Some(due(2026, 1, 1, None)))]));
        assert_eq!(std::fs::read_to_string(dir.join(BACKUP)).unwrap(), old);
        // Never replaced.
        std::fs::write(dir.join(FILE), "[]").unwrap();
        assert!(back_up(&dir, &[task(1, Some(due(2026, 1, 1, None)))]));
        assert_eq!(std::fs::read_to_string(dir.join(BACKUP)).unwrap(), old);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn occurrences_clamp_month_ends_and_keep_the_day() {
        let n = |d, r, a, now| next_occurrence(d, r, a, now).unwrap();
        let jan = due(2027, 1, 31, None);
        let feb = n(jan, Repeat::Monthly, 31, at(2027, 1, 31, 8, 0));
        assert_eq!(feb.date, date(2027, 2, 28));
        assert_eq!(n(feb, Repeat::Monthly, 31, at(2027, 2, 28, 8, 0)).date, date(2027, 3, 31));
        assert_eq!(n(due(2028, 1, 31, None), Repeat::Monthly, 0, at(2028, 1, 31, 8, 0)).date, date(2028, 2, 29));
        assert_eq!(n(due(2026, 12, 15, None), Repeat::Monthly, 15, NOW()).date, date(2027, 1, 15));
    }

    #[test]
    fn past_occurrences_are_skipped() {
        let n = |d, r| next_occurrence(d, r, 0, NOW()).unwrap().date;
        // Date only: today still counts.
        assert_eq!(n(due(2026, 12, 1, None), Repeat::Daily), date(2026, 12, 24));
        // With a time that has passed today, tomorrow.
        assert_eq!(n(due(2026, 12, 1, Some((9, 0))), Repeat::Daily), date(2026, 12, 25));
        assert_eq!(n(due(2026, 12, 1, Some((17, 0))), Repeat::Daily), date(2026, 12, 24));
        // Done early: the one after it.
        assert_eq!(n(due(2026, 12, 30, None), Repeat::Daily), date(2026, 12, 31));
        assert_eq!(n(due(2026, 12, 7, None), Repeat::Weekly), date(2026, 12, 28));
        // Friday the 25th, then Monday.
        assert_eq!(n(due(2026, 12, 25, None), Repeat::Weekdays), date(2026, 12, 28));
        assert_eq!(n(due(1970, 1, 1, None), Repeat::Daily), date(2026, 12, 24));
        assert_eq!(next_occurrence(due(2026, 1, 1, None), Repeat::None, 0, NOW()), None);
    }

    #[test]
    fn completing_a_repeating_task_and_undoing_it() {
        let mut t = task(1, Some(due(2026, 12, 24, Some((9, 0)))));
        t.repeat = Repeat::Daily;
        t.remind.fired = t.due;
        let start = vec![t.clone(), task(2, None)];
        let mut l = start.clone();
        assert!(toggle(&mut l, 1, NOW()));
        assert_eq!(l.len(), 3);
        assert_eq!((l[0].done, l[0].due, l[0].remind.fired), (false, Some(due(2026, 12, 25, Some((9, 0)))), None));
        assert!(l[1].done && l[1].id == 1);
        // The Undo button: exactly as it was.
        let spawned = l[0].clone();
        restore(&mut l, t.clone(), &spawned);
        assert_eq!(l, start);
        // Unchecking does the same.
        toggle(&mut l, 1, NOW());
        toggle(&mut l, 1, NOW());
        assert_eq!(l, start);
        // A next one that was changed stays, and the reopened one stops repeating.
        toggle(&mut l, 1, NOW());
        l[0].text = "changed".into();
        toggle(&mut l, 1, NOW());
        assert_eq!(l.len(), 3);
        assert_eq!(l[1].repeat, Repeat::None);
    }

    #[test]
    fn a_stale_undo_removes_only_the_occurrence_it_made() {
        let mut t = task(1, Some(due(2026, 12, 24, None)));
        t.repeat = Repeat::Daily;
        let mut l = vec![t.clone()];
        toggle(&mut l, 1, NOW());
        let spawned = l[0].clone();
        // It is deleted and another task gets its id.
        remove(&mut l, spawned.id);
        add(&mut l, "unrelated", 0);
        l[0].created = 99;
        assert_eq!(l[0].id, spawned.id);
        restore(&mut l, t.clone(), &spawned);
        assert_eq!(l.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["unrelated", "t1"]);
        // A changed one stays; a reminder alone is no change.
        let mut l = vec![t.clone()];
        toggle(&mut l, 1, NOW());
        let spawned = l[0].clone();
        l[0].remind.fired = l[0].due;
        restore(&mut l, t.clone(), &spawned);
        assert_eq!(l, std::slice::from_ref(&t));
        toggle(&mut l, 1, NOW());
        let spawned = l[0].clone();
        l[0].text = "changed".into();
        restore(&mut l, t, &spawned);
        assert_eq!((l.len(), l[1].repeat), (2, Repeat::None));
    }

    #[test]
    fn a_monthly_day_survives_a_new_time_and_the_same_repeat() {
        let mut t = task(1, Some(due(2027, 2, 28, None)));
        t.repeat = Repeat::Monthly;
        t.month_day = 31;
        let mut l = vec![t];
        set_due(&mut l, 1, Some(due(2027, 2, 28, Some((10, 0)))), NOW());
        set_repeat(&mut l, 1, Repeat::Monthly, NOW());
        assert_eq!(l[0].month_day, 31);
        set_due(&mut l, 1, Some(due(2027, 3, 15, Some((10, 0)))), NOW());
        assert_eq!(l[0].month_day, 15);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_cannot_be_read_never_becomes_an_empty_list() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(FILE);
        std::fs::write(&file, r#"[{"id":1,"text":"keep","done":false,"created":0}]"#).unwrap();
        let lock = || std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        let texts = || read(|l| l.iter().map(|t| t.text.clone()).collect::<Vec<_>>());

        // Locked at the first read: unread, not empty, and nothing may be written.
        let held = lock();
        assert!(texts().is_empty() && unread());
        assert!(retry_at().is_some_and(|at| at > crate::schedule::now_ms()));
        assert_eq!(edit(|l| add(l, "new", 0)), (false, Some(UNREAD)));
        drop(held);
        reload();
        assert!(!unread() && retry_at().is_none());
        assert_eq!(texts(), ["keep"]);

        // Locked later: the list stays.
        let held = lock();
        reload();
        assert_eq!(texts(), ["keep"]);
        drop(held);

        // Damaged: kept aside, and the good list written back.
        std::fs::write(&file, "[{").unwrap();
        reload();
        assert_eq!(texts(), ["keep"]);
        assert!(std::fs::read_to_string(&file).unwrap().contains("keep"));
        let aside = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".unreadable-")).count();
        assert_eq!(aside, 1);

        // Gone while it is held here: written back.
        std::fs::remove_file(&file).unwrap();
        reload();
        assert_eq!(texts(), ["keep"]);
        assert!(std::fs::read_to_string(&file).unwrap().contains("keep"));

        // Locked during a change: kept here and saved later, also with no other change.
        let held = lock();
        assert_eq!(edit(|l| add(l, "new", 0)).1, Some(UNSAVED));
        let at = retry_at().unwrap();
        drop(held);
        save_again(at - 1);
        assert!(!std::fs::read_to_string(&file).unwrap().contains("new"));
        save_again(at);
        assert!(std::fs::read_to_string(&file).unwrap().contains("new"));
        assert_eq!(retry_at(), None);

        // No file at the start: empty.
        std::fs::remove_file(&file).unwrap();
        STORE.with(|s| *s.borrow_mut() = Store::default());
        assert!(texts().is_empty() && !unread());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_full_list_moves_the_repeating_task_on() {
        let mut l: Vec<Todo> = (1..=MAX_TASKS as u64).map(|i| task(i, None)).collect();
        l[0].repeat = Repeat::Weekly;
        l[0].due = Some(due(2026, 12, 24, None));
        toggle(&mut l, 1, NOW());
        assert_eq!((l.len(), l[0].done, l[0].due.unwrap().date), (MAX_TASKS, false, date(2026, 12, 31)));
    }

    #[test]
    fn due_and_repeat_edits() {
        let mut l = vec![task(1, None)];
        set_due(&mut l, 1, Some(due(2026, 12, 24, Some((11, 0)))), NOW());
        assert_eq!(l[0].remind.fired, l[0].due, "already past: must not ring");
        l[0].remind.snooze = Some(1);
        set_due(&mut l, 1, Some(due(2026, 12, 24, Some((13, 0)))), NOW());
        assert_eq!(l[0].remind, Remind::default());
        let mut l = vec![task(1, None)];
        set_repeat(&mut l, 1, Repeat::Monthly, NOW());
        assert_eq!((l[0].due.unwrap().date, l[0].month_day), (date(2026, 12, 24), 24));
    }

    #[test]
    fn overdue_order_and_groups() {
        let mut l = vec![
            task(1, None),
            task(2, Some(due(2026, 12, 30, None))),
            task(3, Some(due(2026, 12, 24, None))),
            task(4, Some(due(2026, 12, 24, Some((11, 0))))),
            task(5, Some(due(2026, 12, 24, Some((15, 0))))),
            task(6, Some(due(2026, 12, 1, None))),
        ];
        l[0].priority = Priority::Low;
        l[1].priority = Priority::High;
        l[5].done = true;
        assert!(overdue(&l[3], NOW()) && !overdue(&l[2], NOW()) && !overdue(&l[5], NOW()));
        assert_eq!(pressing(&l, NOW()), (1, 2));
        assert_eq!(next_dated(&l).map(|t| t.id), Some(4));
        let ids = |v: &[Line]| v.iter().map(|x| match x { Line::Group(g) => g.to_string(), Line::Task(i) => l[*i].id.to_string() }).collect::<Vec<_>>().join(" ");
        assert_eq!(ids(&view(&l, Sort::MyOrder, false, NOW())), "1 2 3 4 5 6");
        assert_eq!(ids(&view(&l, Sort::MyOrder, true, NOW())), "1 2 3 4 5");
        assert_eq!(ids(&view(&l, Sort::Due, false, NOW())), "Overdue 4 Today 5 3 Later 2 No date 1 Done 6");
        assert_eq!(ids(&view(&l, Sort::Priority, false, NOW())), "2 1 4 5 3 6");
    }

    #[test]
    fn moving_skips_hidden_tasks() {
        let mut l = vec![task(1, None), task(2, None), task(3, None)];
        l[1].done = true;
        assert!(move_by(&mut l, 3, -1, true));
        assert_eq!(l.iter().map(|t| t.id).collect::<Vec<_>>(), [3, 2, 1]);
        assert!(!move_by(&mut l, 3, -1, true));
        assert!(!move_by(&mut l, 1, 1, false));
        assert!(!move_by(&mut l, 9, 1, false));
    }

    #[test]
    fn deleted_and_cleared_tasks_come_back_in_their_place() {
        let task = |id: u64, done: bool| Todo { id, text: format!("t{id}"), done, ..Todo::default() };
        let all = vec![task(4, true), task(3, false), task(2, true), task(1, true)];
        let mut l = all.clone();
        let removed = take(&mut l, |t| t.done);
        assert_eq!(l, vec![task(3, false)]);
        put_back(&mut l, removed.clone());
        assert_eq!(l, all);
        // A task added in between took the id of a deleted one: both stay.
        let mut l = all.clone();
        let removed = take(&mut l, |t| t.id == 4);
        assert!(add(&mut l, "new", 0));
        assert_eq!(l[0].id, 4);
        put_back(&mut l, removed);
        assert_eq!((l.len(), l[0].text.as_str(), l[1].text.as_str()), (5, "t4", "new"));
        assert_ne!(l[0].id, l[1].id);
        // Nothing doubles when it is already there.
        let mut l = all.clone();
        put_back(&mut l, vec![(0, all[0].clone())]);
        assert_eq!(l, all);
    }

    #[test]
    fn days_read_like_people_say_them() {
        let t = date(2026, 12, 24);
        assert_eq!(day_name(t, t, true), "Today");
        assert_eq!(day_name(date(2026, 12, 25), t, true), "Tomorrow");
        assert_eq!(day_name(date(2026, 12, 28), t, true), "Mon");
        assert_eq!(day_name(date(2026, 12, 3), t, true), "3 Dec");
        assert_eq!(day_name(date(2027, 1, 3), t, false), "Jan 3 2027");
    }
}
