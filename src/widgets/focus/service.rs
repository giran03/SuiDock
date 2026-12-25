//! The one Timer, Pomodoro and Stopwatch state of the process. Widgets and popups on every
//! dock only show it; what ends is noticed by `schedule`, not by a widget's tick, so it ends
//! on time behind a fullscreen app, on the lock screen, once for all monitors, and after a
//! restart. Ends are clock time in UTC milliseconds.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};

use super::{ceil_secs, clamp_session, fmt_clock, next_phase, push_lap, Cmd, Lap, Phase, PomodoroOpts, Session, MAX_LAPS};
use crate::alerts::{self, Action, Alert};
use crate::schedule;
use crate::widgets::Kind;

const FILE: &str = "clocks.json";
const DAYS_FILE: &str = "pomodoro.json";
const LAPS_FILE: &str = "laps.json";
pub const MAX_TIMERS: usize = 10;
const MAX_NAME: usize = 60;
/// Longest countdown, also when a file asks for more.
/// A day, and the hour an alarm for "this time tomorrow" gains when the clocks go back.
const MAX_MS: i64 = 25 * 3600 * 1000;
/// Later than this counts as missed: the PC was off or asleep.
const MISSED_MS: i64 = 60_000;
/// A clock that moved by more than this was set, not adjusted.
const CLOCK_SET_MS: i64 = 2_000;
const MAX_DAYS: usize = 400;

/// Pause/resume-exact countdown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cd {
    #[default]
    Idle,
    Running { end: i64 },
    Paused { left: i64 },
}

impl Cd {
    pub fn remaining(&self, full: i64, now: i64) -> i64 {
        match *self {
            Cd::Idle => full,
            Cd::Running { end } => (end - now).max(0),
            Cd::Paused { left } => left,
        }
    }

    pub fn running(&self) -> bool {
        matches!(self, Cd::Running { .. })
    }

    /// Idle/Paused -> Running, Running -> Paused.
    pub fn toggle(&mut self, full: i64, now: i64) {
        *self = match *self {
            Cd::Idle => Cd::Running { end: now + full },
            Cd::Running { end } => Cd::Paused { left: (end - now).max(0) },
            Cd::Paused { left } => Cd::Running { end: now + left },
        };
    }

    fn end(&self) -> Option<i64> {
        match *self {
            Cd::Running { end } => Some(end),
            _ => None,
        }
    }

    /// Milliseconds to the next whole-second change of the display; None unless running.
    pub fn ms_to_next_second(&self, now: i64) -> Option<u32> {
        let left = (self.end()? - now).max(0);
        Some(match left % 1000 {
            0 if left == 0 => 1000,
            0 => 1000,
            sub => sub as u32,
        })
    }

    /// Elapsed share of `full`, 0..1.
    pub fn progress(&self, full: i64, now: i64) -> f32 {
        if full <= 0 {
            return 0.0;
        }
        (1.0 - self.remaining(full, now) as f32 / full as f32).clamp(0.0, 1.0)
    }

    fn shift(&mut self, by: i64) {
        if let Cd::Running { end } = self {
            *end += by;
        }
    }

    fn clamp(&mut self, now: i64) {
        match self {
            Cd::Running { end } => *end = (*end).min(now + MAX_MS),
            Cd::Paused { left } => *left = (*left).clamp(0, MAX_MS),
            Cd::Idle => {}
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Countdown {
    pub id: u64,
    pub name: String,
    pub full: i64,
    pub cd: Cd,
    /// Starts again when it ends.
    pub repeat: bool,
    /// Set for a time of day: it follows the clock when that is changed.
    pub at_time: bool,
    /// The minute of the day an alarm is for, kept so that clock changes do not move it.
    pub minute: Option<u32>,
    /// When it ended; it stays in the list until dismissed.
    pub done: Option<i64>,
}

impl Countdown {
    pub fn title(&self) -> &str {
        if self.name.is_empty() { if self.at_time { "Alarm" } else { "Timer" } } else { &self.name }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PomoCore {
    pub phase: Phase,
    pub round: u32,
    pub cd: Cd,
    /// When the running or paused focus round began.
    pub since: Option<i64>,
}

impl Default for PomoCore {
    fn default() -> Self {
        PomoCore { phase: Phase::Focus, round: 1, cd: Cd::Idle, since: None }
    }
}

impl PomoCore {
    pub fn full(&self, p: &crate::config::Pomodoro) -> i64 {
        self.phase.full(p)
    }

    pub fn focusing(&self) -> bool {
        self.phase == Phase::Focus && self.cd.running()
    }

    pub fn toggle(&mut self, now: i64, p: &crate::config::Pomodoro) {
        let was_idle = self.cd == Cd::Idle;
        self.cd.toggle(self.full(p), now);
        if was_idle {
            self.since = (self.phase == Phase::Focus).then_some(now);
        }
    }

    /// Moves to the next phase keeping the running/paused/idle mode.
    pub fn skip(&mut self, now: i64, p: &crate::config::Pomodoro) {
        (self.phase, self.round) = next_phase(self.phase, self.round, p.rounds_before_long);
        let full = self.full(p);
        self.cd = match self.cd {
            Cd::Idle => Cd::Idle,
            Cd::Running { .. } => Cd::Running { end: now + full },
            Cd::Paused { .. } => Cd::Paused { left: full },
        };
        self.since = self.focusing().then_some(now);
    }

    /// Gives the phase that ended at `end` over to the next one, which runs on without a gap
    /// when `auto` asks for it. Returns what ended, when it began and when it ended.
    fn finish(&mut self, now: i64, p: &crate::config::Pomodoro, auto: impl Fn(Phase) -> bool) -> Option<(Phase, Option<i64>, i64)> {
        let end = self.cd.end().filter(|e| *e <= now)?;
        let done = (self.phase, self.since.take(), end);
        (self.phase, self.round) = next_phase(self.phase, self.round, p.rounds_before_long);
        let missed = now - end > MISSED_MS;
        self.cd = if auto(self.phase) && !missed { Cd::Running { end: end + self.full(p) } } else { Cd::Idle };
        self.since = self.focusing().then_some(end);
        Some(done)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SwCore {
    pub acc: i64,
    pub since: Option<i64>,
}

impl SwCore {
    pub fn elapsed(&self, now: i64) -> i64 {
        self.acc + self.since.map_or(0, |s| (now - s).max(0))
    }

    pub fn toggle(&mut self, now: i64) {
        self.acc = self.elapsed(now);
        self.since = if self.since.is_some() { None } else { Some(now) };
    }

    pub fn running(&self) -> bool {
        self.since.is_some()
    }

    pub fn blank(&self) -> bool {
        !self.running() && self.acc == 0
    }
}

/// One day's focus: rounds and minutes.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Day {
    pub count: u32,
    pub minutes: u32,
}

/// `pomodoro.json`: the current day in full, earlier days as totals.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Today {
    pub date: String,
    pub count: u32,
    pub sessions: Vec<Session>,
    pub days: BTreeMap<String, Day>,
}

fn iso(d: chrono::NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

impl Today {
    /// Files from before `days` existed hold only the day they were last used.
    fn upgraded(mut self) -> Self {
        if self.count > 0 && !self.date.is_empty() && !self.days.contains_key(&self.date) {
            let minutes = self.sessions.iter().map(|s| u32::from(s.end.saturating_sub(s.start))).sum();
            self.days.insert(self.date.clone(), Day { count: self.count, minutes });
        }
        self
    }

    pub fn count_on(&self, d: chrono::NaiveDate) -> u32 {
        if self.date == iso(d) { self.count } else { 0 }
    }

    pub fn day(&self, d: chrono::NaiveDate) -> Day {
        self.days.get(&iso(d)).copied().unwrap_or_default()
    }

    /// Days in a row, ending today or yesterday, with at least `goal` rounds.
    pub fn streak(&self, today: chrono::NaiveDate, goal: u32) -> u32 {
        let met = |d: chrono::NaiveDate| self.day(d).count >= goal.max(1);
        let from = if met(today) { Some(today) } else { today.pred_opt() };
        std::iter::successors(from, |d| d.pred_opt()).take_while(|d| met(*d)).count() as u32
    }

    fn add(&mut self, began: Option<i64>, ended: DateTime<Local>, focus_min: u32) {
        let date = iso(ended.date_naive());
        if self.date != date {
            (self.date, self.count) = (date.clone(), 0);
            self.sessions.clear();
        }
        let minute = |t: DateTime<Local>| (t.hour() * 60 + t.minute()).min(1440) as u16;
        let s = clamp_session(began.and_then(local).map(minute), minute(ended), focus_min);
        self.count += 1;
        self.sessions.push(s);
        let day = self.days.entry(date).or_default();
        day.count += 1;
        day.minutes += focus_min;
        while self.days.len() > MAX_DAYS {
            self.days.pop_first();
        }
    }
}

fn local(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub timers: Vec<Countdown>,
    next_id: u64,
    pub pomo: PomoCore,
    pub sw: SwCore,
    #[serde(skip)]
    pub today: Today,
    #[serde(skip)]
    pub laps: Vec<Lap>,
}

impl State {
    /// Bounds everything a file may hold.
    fn sane(mut self, now: i64) -> Self {
        self.timers.truncate(MAX_TIMERS);
        for t in &mut self.timers {
            t.full = t.full.clamp(1000, MAX_MS);
            t.name = t.name.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
            t.cd.clamp(now);
        }
        self.next_id = self.timers.iter().map(|t| t.id + 1).max().unwrap_or(1).max(self.next_id);
        self.pomo.round = self.pomo.round.clamp(1, 99);
        self.pomo.cd.clamp(now);
        self.sw.acc = self.sw.acc.max(0);
        self
    }

    /// The timer the dock shows: one that ended, else the next to end, else a paused one.
    pub fn front(&self) -> Option<&Countdown> {
        self.timers.iter().min_by_key(|t| match (t.done, t.cd) {
            (Some(at), _) => (0, at),
            (_, Cd::Running { end }) => (1, end),
            (_, Cd::Paused { left }) => (2, left),
            _ => (3, 0),
        })
    }

    pub fn timer(&mut self, id: u64) -> Option<&mut Countdown> {
        self.timers.iter_mut().find(|t| t.id == id)
    }

    /// Adds a running timer. Ended ones make room; None when there is no more.
    fn start(&mut self, full: i64, name: &str, at_time: bool, now: i64) -> Option<u64> {
        if self.timers.len() >= MAX_TIMERS {
            let old = self.timers.iter().position(|t| t.done.is_some())?;
            self.timers.remove(old);
        }
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        let full = full.clamp(1000, MAX_MS);
        let name = name.trim().chars().take(MAX_NAME).collect();
        let end = now + full;
        let minute = at_time.then(|| minute_of(end));
        self.timers.push(Countdown { id, name, full, cd: Cd::Running { end }, at_time, minute, ..Default::default() });
        Some(id)
    }

    fn next_due(&self) -> Option<i64> {
        self.timers.iter().filter_map(|t| t.cd.end()).chain(self.pomo.cd.end()).min()
    }

    /// Ends the timers due at `now`: returns them as they were, with their end.
    fn end_timers(&mut self, now: i64) -> Vec<(Countdown, i64)> {
        let mut out = Vec::new();
        for t in &mut self.timers {
            let Some(end) = t.cd.end().filter(|e| *e <= now) else { continue };
            out.push((t.clone(), end));
            if t.repeat {
                // The next round that is still ahead, in step with the first.
                let next = if t.at_time {
                    next_at(&Local, t.minute.unwrap_or_else(|| minute_of(end)), now)
                } else {
                    let step = t.full.max(1000);
                    end + step * ((now - end) / step + 1)
                };
                t.cd = Cd::Running { end: next };
            } else {
                (t.cd, t.done) = (Cd::Idle, Some(end));
            }
        }
        out
    }

    /// Keeps durations true when the clock was set forward or back by `by`.
    fn shift(&mut self, by: i64) {
        self.timers.iter_mut().filter(|t| !t.at_time).for_each(|t| t.cd.shift(by));
        self.pomo.cd.shift(by);
        for since in [&mut self.pomo.since, &mut self.sw.since] {
            *since = since.map(|s| s + by);
        }
    }
}

/// Told to every dock and the open popup after a change.
struct Changed;

/// True when `n` says the state changed.
pub fn changed(n: &crate::widgets::Note) -> bool {
    matches!(n, crate::widgets::Note::Event(crate::events::Event::Data { data, .. }) if data.is::<Changed>())
}

fn load() -> State {
    let mut s = crate::store::load::<State>(FILE).sane(schedule::now_ms());
    s.today = crate::store::load::<Today>(DAYS_FILE).upgraded();
    s.laps = crate::store::load(LAPS_FILE);
    let extra = s.laps.len().saturating_sub(MAX_LAPS);
    s.laps.drain(..extra);
    s
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(load());
    static FOCUSING: Cell<bool> = const { Cell::new(false) };
    /// A moment on the clock and on the counter that nobody can set.
    static ANCHOR: Cell<Option<(i64, Instant)>> = const { Cell::new(None) };
    /// Pomodoro widgets on the docks now.
    pub static SHOWN: Cell<u32> = const { Cell::new(0) };
}

pub fn read<R>(f: impl FnOnce(&State) -> R) -> R {
    STATE.with(|s| f(&s.borrow()))
}

/// Shows `s` instead of what is saved.
#[cfg(test)]
pub fn put(s: State) {
    STATE.with(|cell| *cell.borrow_mut() = s);
}

/// Tests must not touch the files of the person running them.
fn save<T: Serialize>(name: &str, value: &T) {
    if !cfg!(test) {
        crate::store::save(name, value);
    }
}

/// Changes the state, saves it and tells everything that shows it.
pub fn change(f: impl FnOnce(&mut State, i64)) {
    follow_clock();
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let days = s.today.clone();
        let laps = s.laps.clone();
        f(&mut s, schedule::now_ms());
        FOCUSING.set(s.pomo.focusing());
        save(FILE, &*s);
        if s.today != days {
            save(DAYS_FILE, &s.today);
        }
        if s.laps != laps {
            save(LAPS_FILE, &s.laps);
        }
    });
    schedule::poke();
    crate::events::post_data(Kind::Timer, Changed);
}

pub fn is_focusing() -> bool {
    FOCUSING.get()
}

/// Notices a clock that was set and moves the running ends along with it.
fn follow_clock() {
    let (now, tick) = (schedule::now_ms(), Instant::now());
    let moved = ANCHOR.get().map_or(0, |(wall, at)| now - wall - tick.duration_since(at).as_millis() as i64);
    if moved.abs() > CLOCK_SET_MS {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.shift(moved);
            save(FILE, &*s);
        });
    }
    if ANCHOR.get().is_none() || moved.abs() > CLOCK_SET_MS {
        ANCHOR.set(Some((now, tick)));
    }
}

// ---------------------------------------------------------------- schedule source

pub fn next_due() -> Option<i64> {
    follow_clock();
    STATE.with(|s| {
        let s = s.borrow();
        // After a restart: a round that runs on is a round all the same.
        if FOCUSING.replace(s.pomo.focusing()) != s.pomo.focusing() {
            crate::app::redraw();
        }
        s.next_due()
    })
}

pub fn fire(now: i64) {
    let (p, opts) = crate::app::with(|a| (a.cfg.pomodoro.clone(), a.cfg.opt::<PomodoroOpts>(Kind::Pomodoro.id()))).unwrap_or_default();
    let seen = SHOWN.get() > 0;
    let mut ended = Vec::new();
    let mut phase = None;
    change(|s, _| {
        ended = s.end_timers(now);
        // Without a widget there is nothing to stop an endless run with.
        phase = s.pomo.finish(now, &p, |next| seen && if next == Phase::Focus { opts.auto_start_focus } else { opts.auto_start_breaks });
        if let Some((Phase::Focus, began, end)) = phase {
            if let Some(end) = local(end) {
                s.today.add(began, end, p.focus_min);
            }
        }
    });
    for (t, end) in ended {
        alerts::show(timer_alert(&t, end, now));
    }
    if let Some((done, _, end)) = phase {
        if done == Phase::Focus {
            crate::events::post_data(Kind::Timeline, ());
        }
        let (next, running, full) = read(|s| (s.pomo.phase, s.pomo.cd.running(), s.pomo.full(&p)));
        alerts::show(phase_alert(done, next, running, full, missed_at(end, now), opts.chime));
    }
}

/// "14:05" when `end` was missed.
fn missed_at(end: i64, now: i64) -> Option<String> {
    (now - end > MISSED_MS).then(|| hour_minute(end))
}

pub fn hour_minute(ms: i64) -> String {
    local(ms).map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

fn timer_key(id: u64) -> String {
    format!("timer-{id}")
}

const POMO_KEY: &str = "pomodoro";
const SNOOZE_MIN: i64 = 5;

fn timer_alert(t: &Countdown, end: i64, now: i64) -> Alert {
    let id = t.id;
    let length = fmt_clock(ceil_secs(Duration::from_millis(t.full as u64)));
    let message = match missed_at(end, now) {
        Some(at) => format!("Ended at {at} while the PC was off or asleep"),
        None if t.repeat && t.at_time => "Rings again tomorrow".to_string(),
        None if t.repeat => format!("{length} is up. It started again"),
        None if t.at_time => format!("It is {}", hour_minute(end)),
        None => format!("{length} is up"),
    };
    let title = if t.name.is_empty() && !t.at_time { "Time is up".to_string() } else { t.title().to_string() };
    let actions = if t.repeat {
        vec![Action::new("Keep going", || {}), Action::new("Stop", move || remove(id))]
    } else {
        vec![Action::new("Done", move || remove(id)), Action::new(format!("Snooze {SNOOZE_MIN} min"), move || snooze(id))]
    };
    Alert { key: timer_key(id), icon: "notifications_active", title, message, sound: true, stays: !t.repeat, actions }
}

fn phase_alert(done: Phase, next: Phase, running: bool, full: i64, missed: Option<String>, sound: bool) -> Alert {
    let title = if done == Phase::Focus { "Focus round done" } else { "Break is over" }.to_string();
    let mins = full / 60_000;
    let message = match (missed, running) {
        (Some(at), _) => format!("Ended at {at} while the PC was off or asleep"),
        (None, true) => format!("{} started, {mins} min", next.name()),
        (None, false) => format!("Next: {}, {mins} min", next.name().to_lowercase()),
    };
    let actions = if running {
        vec![Action::new("Skip it", pomo_skip)]
    } else {
        let start = if next == Phase::Focus { "Start focus" } else { "Start break" };
        vec![Action::new(start, move || start_phase(next)), Action::new("Not now", || {})]
    };
    Alert { key: POMO_KEY.into(), icon: next.icon(), title, message, sound, stays: false, actions }
}

// ---------------------------------------------------------------- what the user can do

/// Starts one more timer. False when the list is full.
pub fn start_timer(ms: i64, name: &str, at_time: bool) -> bool {
    let mut ok = false;
    change(|s, now| ok = s.start(ms, name, at_time, now).is_some());
    ok
}

pub fn remove(id: u64) {
    alerts::dismiss(&timer_key(id));
    change(|s, _| s.timers.retain(|t| t.id != id));
}

fn snooze(id: u64) {
    add_time(id, SNOOZE_MIN * 60_000);
}

/// More time for a timer; one that ended runs again for just that long.
pub fn add_time(id: u64, ms: i64) {
    alerts::dismiss(&timer_key(id));
    change(|s, now| {
        let Some(t) = s.timer(id) else { return };
        t.done = None;
        t.cd = match t.cd {
            Cd::Idle => Cd::Running { end: now + ms },
            Cd::Running { end } => Cd::Running { end: (end + ms).min(now + MAX_MS) },
            Cd::Paused { left } => Cd::Paused { left: (left + ms).min(MAX_MS) },
        };
        // The ring still starts empty when the time left outgrows the timer. A repeating one
        // keeps its length: that is the time between rounds.
        if !t.repeat {
            t.full = t.full.max(t.cd.remaining(0, now));
        }
    });
}

pub fn toggle_timer(id: u64) {
    change(|s, now| {
        if let Some(t) = s.timer(id) {
            // A paused alarm would no longer ring at its time.
            if !t.at_time {
                t.cd.toggle(t.full, now);
            }
        }
    });
}

pub fn toggle_repeat(id: u64) {
    change(|s, _| {
        if let Some(t) = s.timer(id).filter(|t| t.done.is_none()) {
            t.repeat = !t.repeat;
        }
    });
}

pub fn pomo_toggle(p: &crate::config::Pomodoro) {
    alerts::dismiss(POMO_KEY);
    change(|s, now| s.pomo.toggle(now, p));
}

pub fn pomo_reset() {
    alerts::dismiss(POMO_KEY);
    change(|s, _| s.pomo = PomoCore::default());
}

pub fn pomo_skip() {
    alerts::dismiss(POMO_KEY);
    if let Some(p) = crate::app::with(|a| a.cfg.pomodoro.clone()) {
        pomo_skip_with(&p);
    }
}

pub fn pomo_skip_with(p: &crate::config::Pomodoro) {
    change(|s, now| s.pomo.skip(now, p));
}

/// From a card: starts `phase` unless something else was begun meanwhile.
fn start_phase(phase: Phase) {
    if let Some(p) = crate::app::with(|a| a.cfg.pomodoro.clone()) {
        change(|s, now| {
            if s.pomo.phase == phase && s.pomo.cd == Cd::Idle {
                s.pomo.toggle(now, &p);
            }
        });
    }
}

pub fn sw_toggle() {
    change(|s, now| {
        if s.sw.blank() {
            s.laps.clear();
        }
        s.sw.toggle(now);
    });
}

pub fn sw_reset() {
    change(|s, _| {
        s.sw = SwCore::default();
        s.laps.clear();
    });
}

pub fn sw_lap() {
    change(|s, now| {
        if s.sw.running() {
            let total = s.sw.elapsed(now) as u64;
            push_lap(&mut s.laps, total);
        }
    });
}

/// Starts a timer asked for away from the widget, where a refusal would go unseen.
pub fn start_or_say(ms: i64, name: &str, at_time: bool) {
    if !start_timer(ms, name, at_time) {
        crate::widgets::ui::alert_dialog("Timer", "Ten timers are already running. Remove one first.", "hourglass_top");
    }
}

/// A command from the Command Bar. Runs with the app state released.
pub fn command(kind: Kind, cmd: Cmd) {
    match (kind, cmd) {
        (Kind::Timer, Cmd::Timer(d)) if !d.is_zero() => start_or_say(d.as_millis() as i64, "", false),
        (Kind::Timer, Cmd::Reset) => {
            let ids: Vec<u64> = read(|s| s.timers.iter().map(|t| t.id).collect());
            ids.into_iter().for_each(|id| alerts::dismiss(&timer_key(id)));
            change(|s, _| s.timers.clear());
        }
        (Kind::Pomodoro, Cmd::Focus) => {
            let Some(p) = crate::app::with(|a| a.cfg.pomodoro.clone()) else { return };
            alerts::dismiss(POMO_KEY);
            change(|s, now| {
                if !s.pomo.focusing() {
                    s.pomo = PomoCore::default();
                    s.pomo.toggle(now, &p);
                }
            });
        }
        (Kind::Pomodoro, Cmd::Reset) => pomo_reset(),
        (Kind::Stopwatch, Cmd::Toggle) => sw_toggle(),
        (Kind::Stopwatch, Cmd::Reset) => sw_reset(),
        _ => {}
    }
}

/// What a typed line asks for: milliseconds from now, a name, and whether it is a time of
/// day. "10m tea", "1h 20m", "tea 10m", "at 16:30 call Ana".
pub fn parse_line(text: &str, now: DateTime<Local>) -> Option<(i64, String, bool)> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("at ").or_else(|| text.strip_prefix('@')) {
        let (time, name) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
        return Some((until(time, now)?, name.trim().to_string(), true));
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    // The longest run of words at either end that is a duration; the rest is its name.
    (1..=words.len()).rev().find_map(|n| {
        let at = words.len() - n;
        let ends = [(&words[..n], &words[n..]), (&words[at..], &words[..at])];
        ends.into_iter().find_map(|(time, name)| {
            let secs = crate::bar::providers::productivity::parse_duration(&time.join(" "))?;
            Some((secs as i64 * 1000, name.join(" "), false))
        })
    })
}

/// Milliseconds to the next "16:30", "9", "9am" or "4:30pm".
fn until(time: &str, now: DateTime<Local>) -> Option<i64> {
    let t = time.to_lowercase();
    let (digits, half) = match (t.strip_suffix("am"), t.strip_suffix("pm")) {
        (Some(d), _) => (d, Some(0)),
        (_, Some(d)) => (d, Some(12)),
        _ => (t.as_str(), None),
    };
    let (h, m) = digits.split_once(':').unwrap_or((digits, "0"));
    let (mut h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    if let Some(add) = half {
        if !(1..=12).contains(&h) {
            return None;
        }
        h = h % 12 + add;
    }
    let now = now.timestamp_millis();
    (h < 24 && m < 60).then(|| next_at(&Local, h * 60 + m, now) - now)
}

/// The next moment after `now` when the clock shows `minute` (of the day).
fn next_at<Tz: TimeZone>(tz: &Tz, minute: u32, now: i64) -> i64 {
    let day = tz.timestamp_millis_opt(now).earliest().map(|t| t.naive_local().date()).unwrap_or_default();
    let time = chrono::NaiveTime::from_hms_opt(minute / 60 % 24, minute % 60, 0).unwrap_or_default();
    (0..3).map(|d| crate::widgets::reminders::to_ms(tz, (day + chrono::Days::new(d)).and_time(time))).find(|&at| at > now).unwrap_or(now + MAX_MS)
}

/// The minute of the day the clock shows at `ms`, to the nearest one.
fn minute_of(ms: i64) -> u32 {
    Local.timestamp_millis_opt(ms + 30_000).earliest().map_or(0, |t| t.hour() * 60 + t.minute())
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 1000;

    fn cfg() -> crate::config::Pomodoro {
        crate::config::Pomodoro { focus_min: 25, short_break_min: 5, long_break_min: 15, rounds_before_long: 3 }
    }

    #[test]
    fn pause_resume_is_exact() {
        let mut cd = Cd::Idle;
        cd.toggle(600 * S, 0);
        assert_eq!(cd.remaining(600 * S, 100 * S), 500 * S);
        cd.toggle(600 * S, 100 * S);
        // Paused for an hour: nothing is lost.
        assert_eq!(cd.remaining(600 * S, 3700 * S), 500 * S);
        cd.toggle(600 * S, 3700 * S);
        assert_eq!(cd, Cd::Running { end: 4200 * S });
        assert_eq!(cd.ms_to_next_second(3700 * S - 250), Some(250));
        assert_eq!(Cd::Idle.ms_to_next_second(0), None);
    }

    #[test]
    fn an_alarm_keeps_its_clock_time_when_the_clocks_change() {
        use crate::widgets::reminders::{
            tests::{at, Paris},
            to_ms,
        };
        let ring = |minute, now| next_at(&Paris, minute, to_ms(&Paris, now));
        let seven = 7 * 60;
        // Forward on 29 March, back on 25 October: 23 and 25 hours to the next one.
        assert_eq!(ring(seven, at(2026, 3, 28, 7, 0)), to_ms(&Paris, at(2026, 3, 29, 7, 0)));
        assert_eq!(ring(seven, at(2026, 10, 24, 7, 0)) - to_ms(&Paris, at(2026, 10, 24, 7, 0)), MAX_MS);
        // 02:30 is skipped that night: it rings an hour later, and at 02:30 again the next day.
        assert_eq!(ring(150, at(2026, 3, 28, 12, 0)), to_ms(&Paris, at(2026, 3, 29, 3, 30)));
        assert_eq!(ring(150, at(2026, 3, 29, 3, 30)), to_ms(&Paris, at(2026, 3, 30, 2, 30)));
        // 02:30 comes twice: it rings the first time only.
        let first = ring(150, at(2026, 10, 24, 12, 0));
        assert_eq!(next_at(&Paris, 150, first), to_ms(&Paris, at(2026, 10, 26, 2, 30)));
    }

    #[test]
    fn more_time_does_not_lengthen_the_rounds_of_a_repeating_timer() {
        change(|s, now| {
            let id = s.start(300 * S, "", false, now).unwrap();
            s.timer(id).unwrap().repeat = true;
        });
        let id = read(|s| s.timers.last().unwrap().id);
        add_time(id, 60 * S);
        read(|s| {
            let t = s.timers.last().unwrap();
            assert_eq!(t.full, 300 * S);
            assert!(t.cd.remaining(0, schedule::now_ms()) > 350 * S);
        });
    }

    #[test]
    fn a_round_rolls_over_without_drift_and_skips() {
        let p = cfg();
        let mut c = PomoCore::default();
        c.toggle(0, &p);
        assert_eq!(c.finish(1499 * S, &p, |_| true), None);
        assert_eq!(c.finish(1500 * S + 40, &p, |_| true), Some((Phase::Focus, Some(0), 1500 * S)));
        assert_eq!((c.phase, c.cd), (Phase::Short, Cd::Running { end: 1800 * S }));
        c.skip(1600 * S, &p);
        assert_eq!((c.phase, c.round, c.since), (Phase::Focus, 2, Some(1600 * S)));
        c.toggle(1700 * S, &p);
        assert_eq!(c.cd, Cd::Paused { left: 1400 * S });
    }

    #[test]
    fn a_missed_round_does_not_start_the_next_one() {
        let p = cfg();
        let mut c = PomoCore::default();
        c.toggle(0, &p);
        assert!(c.finish(10_000 * S, &p, |_| true).is_some());
        assert_eq!((c.phase, c.cd), (Phase::Short, Cd::Idle));
    }

    #[test]
    fn timers_end_once_and_repeats_keep_step() {
        let mut s = State::default();
        let a = s.start(60 * S, "tea", false, 0).unwrap();
        let b = s.start(30 * S, "", false, 0).unwrap();
        s.timer(b).unwrap().repeat = true;
        assert_eq!(s.front().unwrap().id, b);
        assert_eq!(s.next_due(), Some(30 * S));
        // Woken late: both ended, the repeating one is on its way again.
        let ended: Vec<u64> = s.end_timers(100 * S).into_iter().map(|(t, _)| t.id).collect();
        assert_eq!(ended, vec![a, b]);
        assert_eq!(s.timer(b).unwrap().cd, Cd::Running { end: 120 * S });
        assert_eq!(s.timer(a).unwrap().done, Some(60 * S));
        assert!(s.end_timers(100 * S).is_empty());
        assert_eq!(s.front().unwrap().id, a);
    }

    #[test]
    fn a_full_list_gives_up_ended_timers_only() {
        let mut s = State::default();
        for _ in 0..MAX_TIMERS {
            s.start(S, "", false, 0).unwrap();
        }
        assert_eq!(s.start(S, "", false, 0), None);
        s.end_timers(2 * S);
        assert!(s.start(S, "", false, 2 * S).is_some());
        assert_eq!(s.timers.len(), MAX_TIMERS);
    }

    #[test]
    fn a_clock_that_was_set_moves_durations_but_not_alarms() {
        let mut s = State::default();
        s.start(60 * S, "", false, 0);
        s.start(60 * S, "", true, 0);
        s.sw.toggle(0);
        s.shift(3600 * S);
        assert_eq!(s.timers[0].cd, Cd::Running { end: 3660 * S });
        assert_eq!(s.timers[1].cd, Cd::Running { end: 60 * S });
        assert_eq!(s.sw.elapsed(3605 * S), 5 * S);
    }

    #[test]
    fn a_saved_state_comes_back_and_a_bad_one_is_bounded() {
        let mut s = State::default();
        s.start(60 * S, "tea", false, 0);
        s.pomo.toggle(0, &cfg());
        let text = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<State>(&text).unwrap().sane(0), s);
        let bad: State = serde_json::from_str(r#"{"timers":[{"id":3,"name":"a\nb","full":-5,"cd":{"running":{"end":9223372036854775807}}}],"pomo":{"round":0}}"#).unwrap();
        let bad = bad.sane(0);
        assert_eq!((bad.timers[0].full, bad.timers[0].name.as_str(), bad.timers[0].cd), (S, "ab", Cd::Running { end: MAX_MS }));
        assert_eq!((bad.pomo.round, bad.next_id), (1, 4));
    }

    /// The whole way: a real Windows timer, no dock, no widget.
    #[test]
    fn a_timer_ends_with_no_dock_to_tick() {
        use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, MSG, PM_REMOVE};
        let now = schedule::now_ms();
        let mut s = State::default();
        s.start(S, "", false, now);
        s.timers[0].cd = Cd::Running { end: now + 150 };
        put(s);
        schedule::poke();
        crate::app::run_deferred();
        assert_eq!(read(|s| s.timers[0].done), None);
        while read(|s| s.timers[0].done.is_none()) && schedule::now_ms() < now + 5_000 {
            let mut m = MSG::default();
            unsafe {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(read(|s| s.timers[0].done), Some(now + 150));
    }

    #[test]
    fn typed_lines() {
        let now = Local.with_ymd_and_hms(2026, 6, 10, 15, 0, 0).unwrap();
        let p = |s: &str| parse_line(s, now).map(|(ms, n, at)| (ms / 60_000, n, at));
        assert_eq!(p("10m tea"), Some((10, "tea".into(), false)));
        assert_eq!(p("green tea 1h 20m"), Some((80, "green tea".into(), false)));
        assert_eq!(p("25"), Some((25, String::new(), false)));
        assert_eq!(p("at 16:30 call Ana"), Some((90, "call Ana".into(), true)));
        assert_eq!(p("@ 9am"), Some((18 * 60, String::new(), true)));
        assert_eq!(p("at 25:00"), None);
        assert_eq!(p("tea"), None);
        assert_eq!(p(""), None);
    }

    #[test]
    fn days_streaks_and_old_files() {
        let old: Today = serde_json::from_str(r#"{"date":"2026-11-25","count":2,"sessions":[{"start":540,"end":565}]}"#).unwrap();
        let mut t = old.upgraded();
        let d = |n| chrono::NaiveDate::from_ymd_opt(2026, 11, n).unwrap();
        assert_eq!(t.day(d(25)), Day { count: 2, minutes: 25 });
        let end = Local.with_ymd_and_hms(2026, 11, 26, 9, 30, 0).unwrap();
        t.add(Some(end.timestamp_millis() - 25 * 60 * S), end, 25);
        assert_eq!((t.count_on(d(26)), t.count_on(d(25)), t.day(d(25)).count), (1, 0, 2));
        assert_eq!(t.sessions, vec![Session { start: 545, end: 570 }]);
        assert_eq!((t.streak(d(26), 1), t.streak(d(27), 1), t.streak(d(28), 1), t.streak(d(26), 2)), (2, 2, 0, 1));
    }
}
