//! Reminders: when a task is due to be announced, and the cards that say so. Driven by
//! `crate::schedule`, once for the whole process, whether or not the widget is on a dock.
//! What was announced is saved with the task, so nothing rings twice.

use std::cell::RefCell;

use chrono::{Duration, Local, LocalResult, NaiveDateTime, TimeZone};

use super::model::{self, due_label, Due, Todo, MORNING};
use super::{Opts, KIND_ID};
use crate::alerts::{Action, Alert};

const MINUTE_MS: i64 = 60_000;
pub const SNOOZE_MS: i64 = 10 * MINUTE_MS;
/// Older than this when it is noticed: the PC was off or asleep.
const MISSED_MS: i64 = 2 * MINUTE_MS;
const MISSED_KEY: &str = "todo:missed";

/// How wall clock times map to moments: the local time zone, or a made-up one in tests.
pub type Zone<'a> = &'a dyn Fn(NaiveDateTime) -> LocalResult<i64>;

fn local(t: NaiveDateTime) -> LocalResult<i64> {
    Local.from_local_datetime(&t).map(|t| t.timestamp_millis())
}

/// The moment (UTC milliseconds) of a wall clock time. When clocks go back a time happens
/// twice and the first counts; when they go forward a skipped one is taken as soon after.
pub fn instant(t: NaiveDateTime, zone: Zone) -> i64 {
    for quarter in 0..=16 {
        match zone(t + Duration::minutes(15 * quarter)) {
            LocalResult::Single(at) => return at,
            LocalResult::Ambiguous(a, b) => return a.min(b),
            LocalResult::None => {}
        }
    }
    t.and_utc().timestamp_millis()
}

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// How long before its time a task rings; None for never.
    pub lead_ms: Option<i64>,
    /// Ring for tasks that have a day but no time, in the morning of that day.
    pub morning: bool,
}

/// When the reminder for the due time still has to be dealt with, and whether it rings.
/// One that is switched off is marked silently when its time comes, so that switching it on
/// later does not ring for everything that has passed.
fn pending(t: &Todo, rules: Rules, zone: Zone) -> Option<(i64, bool)> {
    let due = t.due.filter(|d| !t.done && t.remind.fired != Some(*d))?;
    let at = instant(due.date.and_time(due.time.unwrap_or(MORNING)), zone);
    Some(match (due.time, rules.lead_ms) {
        (Some(_), Some(lead)) => (at.saturating_sub(lead), true),
        (Some(_), None) => (at, false),
        (None, _) => (at, rules.morning),
    })
}

fn snoozed(t: &Todo) -> Option<i64> {
    t.remind.snooze.filter(|_| !t.done)
}

pub fn next_in(list: &[Todo], rules: Rules, zone: Zone) -> Option<i64> {
    list.iter().flat_map(|t| [pending(t, rules, zone).map(|p| p.0), snoozed(t)]).flatten().min()
}

/// A task whose reminder is due, and the moment it was due (or snoozed to).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fired {
    pub id: u64,
    pub at: i64,
}

/// Everything due at `now`, marked as announced.
pub fn take_due(list: &mut [Todo], rules: Rules, now: i64, zone: Zone) -> Vec<Fired> {
    let mut out = Vec::new();
    for t in list {
        let passed = pending(t, rules, zone).filter(|(at, _)| *at <= now);
        let again = snoozed(t).filter(|at| *at <= now);
        if passed.is_some() {
            t.remind.fired = t.due;
        }
        let first = passed.filter(|p| p.1).map(|p| p.0);
        if again.is_some() || first.is_some() {
            t.remind.snooze = None;
        }
        // How late it is counts from the due time, not from the early warning.
        let early = if t.due.is_some_and(|d| d.time.is_some()) { rules.lead_ms.unwrap_or(0) } else { 0 };
        if let Some(at) = first.map(|at| at.saturating_add(early)).into_iter().chain(again).max() {
            out.push(Fired { id: t.id, at });
        }
    }
    out
}

/// What a card is about: id, creation time and the due time it announced.
pub type About = (u64, i64, Option<Due>);

#[derive(Debug, PartialEq)]
pub struct Card {
    pub key: String,
    pub title: String,
    pub message: String,
    pub about: Vec<About>,
}

/// One card a task, except that several missed ones share one.
pub fn cards(list: &[Todo], fired: &[Fired], now: i64, today: chrono::NaiveDate, day_first: bool, h24: bool) -> Vec<Card> {
    let found = fired.iter().filter_map(|f| Some((list.iter().find(|t| t.id == f.id)?, now.saturating_sub(f.at) > MISSED_MS)));
    let (missed, fresh): (Vec<_>, Vec<_>) = found.partition(|(_, missed)| *missed);
    let about = |t: &Todo| (t.id, t.created, t.due);
    let single = |(t, late): &(&Todo, bool)| {
        // A day with no time lasts all day.
        let late = *late && t.due.is_some_and(|d| d.time.is_some() || d.date < today);
        let due = t.due.map_or_else(String::new, |d| due_label(d, today, day_first, h24));
        Card {
            key: format!("todo:{}", t.id),
            title: t.text.clone(),
            message: format!("{}: {due}", if late { "Was due" } else { "Due" }),
            about: vec![about(t)],
        }
    };
    let mut out: Vec<Card> = fresh.iter().map(single).collect();
    if missed.len() == 1 {
        out.extend(missed.iter().map(single));
    } else if !missed.is_empty() {
        out.push(summary(&missed.iter().map(|(t, _)| *t).collect::<Vec<_>>()));
    }
    out
}

/// The one card for several missed tasks.
fn summary(tasks: &[&Todo]) -> Card {
    let names: Vec<&str> = tasks.iter().take(3).map(|t| t.text.as_str()).collect();
    let more = tasks.len() - names.len();
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    Card {
        key: MISSED_KEY.into(),
        title: format!("{} todos were due while you were away", tasks.len()),
        message: names.join(", ") + &more,
        about: tasks.iter().map(|t| (t.id, t.created, t.due)).collect(),
    }
}

/// A new summary takes the old one's place, so it also carries what that one still named.
pub fn merge(card: Card, earlier: &[About], list: &[Todo]) -> Card {
    let mut tasks: Vec<&Todo> = Vec::new();
    for a in earlier.iter().chain(&card.about) {
        if let Some(t) = list.iter().find(|t| t.id == a.0 && still_open(list, a)) {
            if !tasks.iter().any(|have| have.id == t.id) {
                tasks.push(t);
            }
        }
    }
    if tasks.len() > card.about.len() { summary(&tasks) } else { card }
}

thread_local! {
    /// Cards handed out, to take down when what they say no longer holds.
    static SHOWN: RefCell<Vec<(String, Vec<About>)>> = const { RefCell::new(Vec::new()) };
}

fn still_open(list: &[Todo], (id, created, due): &About) -> bool {
    list.iter().any(|t| t.id == *id && t.created == *created && t.due == *due && !t.done)
}

/// The keys of the cards whose tasks were all completed, deleted or moved.
pub fn stale(shown: &mut Vec<(String, Vec<About>)>, list: &[Todo]) -> Vec<String> {
    let mut gone = Vec::new();
    shown.retain(|(key, about)| {
        let open = about.iter().any(|a| still_open(list, a));
        if !open {
            gone.push(key.clone());
        }
        open
    });
    gone
}

/// Takes down the cards that no longer apply (after any change to the list).
pub fn settle(list: &[Todo]) {
    for key in SHOWN.with(|s| stale(&mut s.borrow_mut(), list)) {
        crate::alerts::dismiss(&key);
    }
}

/// A card's button took it away: nothing of it is carried into a later one.
fn forget(key: &str) {
    SHOWN.with(|s| s.borrow_mut().retain(|(k, _)| k != key));
}

fn done(about: &[About]) {
    model::edit(|list| {
        for a in about {
            if still_open(list, a) {
                model::toggle(list, a.0, Local::now().naive_local());
            }
        }
    });
}

/// Rings again at `at` for those the card still speaks of; moved and finished ones are left.
pub fn snooze_in(list: &mut [Todo], about: &[About], at: i64) {
    for a in about {
        if still_open(list, a) {
            list.iter_mut().filter(|t| t.id == a.0).for_each(|t| t.remind.snooze = Some(at));
        }
    }
}

fn snooze(about: &[About]) {
    let at = crate::schedule::now_ms() + SNOOZE_MS;
    model::edit(|list| snooze_in(list, about, at));
}

fn show(mut card: Card) {
    if card.key == MISSED_KEY {
        // A card closed with its x has been dealt with.
        if !crate::alerts::is_waiting(MISSED_KEY) {
            forget(MISSED_KEY);
        }
        let earlier = SHOWN.with(|s| s.borrow().iter().find(|(k, _)| k == MISSED_KEY).map(|(_, a)| a.clone()));
        if let Some(earlier) = earlier {
            card = model::read(|list| merge(card, &earlier, list));
        }
    }
    let Card { key, title, message, about } = card;
    SHOWN.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|(k, _)| *k != key);
        s.push((key.clone(), about.clone()));
    });
    let mut actions = Vec::new();
    if key != MISSED_KEY {
        let (key, about) = (key.clone(), about.clone());
        actions.push(Action::new("Done", move || {
            forget(&key);
            done(&about);
        }));
    }
    let snoozed_key = key.clone();
    actions.push(Action::new("Snooze 10 min", move || {
        forget(&snoozed_key);
        snooze(&about);
    }));
    crate::alerts::show(Alert { key, icon: "checklist", title, message, sound: true, stays: true, actions });
}

/// None while the settings are out of reach: guessing could swallow a reminder.
fn options() -> Option<(Rules, bool)> {
    let (o, h24): (Opts, bool) = crate::app::with(|a| (a.cfg.opt::<Opts>(KIND_ID), a.cfg.clock_24h))?;
    Some((Rules { lead_ms: o.remind.minutes().map(|m| m * MINUTE_MS), morning: o.morning }, h24))
}

/// `schedule::Source::next_due`.
pub fn next_due() -> Option<i64> {
    let (rules, _) = options()?;
    let next = model::read(|list| next_in(list, rules, &local));
    // A file that could not be read or written is tried again later.
    [model::retry_at(), next].into_iter().flatten().min()
}

/// `schedule::Source::fire`.
pub fn fire(now: i64) {
    model::save_again(now);
    let Some((rules, h24)) = options() else { return };
    let (fired, _) = model::edit(|list| take_due(list, rules, now, &local));
    let today = Local::now().date_naive();
    let day_first = super::parse::day_first();
    for card in model::read(|list| cards(list, &fired, now, today, day_first, h24)) {
        show(card);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, NaiveTime};

    const HOUR: i64 = 60 * MINUTE_MS;
    const RULES: Rules = Rules { lead_ms: Some(0), morning: false };

    fn utc(t: NaiveDateTime) -> LocalResult<i64> {
        LocalResult::Single(t.and_utc().timestamp_millis())
    }

    fn at(d: u32, h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2027, 3, d).unwrap().and_hms_opt(h, m, 0).unwrap()
    }

    fn ms(d: u32, h: u32, m: u32) -> i64 {
        at(d, h, m).and_utc().timestamp_millis()
    }

    fn task(id: u64, d: u32, time: Option<(u32, u32)>) -> Todo {
        let time = time.map(|(h, m)| NaiveTime::from_hms_opt(h, m, 0).unwrap());
        Todo { id, text: format!("t{id}"), due: Some(Due { date: at(d, 0, 0).date(), time }), ..Todo::default() }
    }

    #[test]
    fn rings_at_the_time_or_before_it_and_only_once() {
        let mut l = vec![task(1, 5, Some((10, 0))), task(2, 5, None)];
        // The dated one is off: it wakes at 09:00 only to be marked, without a card.
        assert_eq!(next_in(&l, RULES, &utc), Some(ms(5, 9, 0)));
        let early = Rules { lead_ms: Some(HOUR), ..RULES };
        assert_eq!(next_in(&l, early, &utc), Some(ms(5, 9, 0)));
        assert!(take_due(&mut l, RULES, ms(5, 9, 59), &utc).is_empty());
        assert_eq!(take_due(&mut l, RULES, ms(5, 10, 0), &utc), [Fired { id: 1, at: ms(5, 10, 0) }]);
        assert_eq!(next_in(&l, RULES, &utc), None);
        // Another lead time does not ring again, also after a restart.
        let mut again: Vec<Todo> = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert!(take_due(&mut again, early, ms(5, 11, 0), &utc).is_empty());
    }

    #[test]
    fn an_early_warning_is_not_a_missed_one() {
        let mut l = vec![task(1, 5, Some((10, 0)))];
        let early = Rules { lead_ms: Some(HOUR), ..RULES };
        let fired = take_due(&mut l, early, ms(5, 9, 30), &utc);
        assert_eq!(cards(&l, &fired, ms(5, 9, 30), at(5, 0, 0).date(), true, true)[0].message, "Due: Today 10:00");
    }

    #[test]
    fn dated_tasks_ring_in_the_morning_only_when_asked() {
        let mut l = vec![task(1, 5, None)];
        assert_eq!(next_in(&l, Rules { morning: true, ..RULES }, &utc), Some(ms(5, 9, 0)));
        assert!(take_due(&mut l.clone(), RULES, ms(5, 9, 0), &utc).is_empty());
        assert_eq!(take_due(&mut l, Rules { morning: true, ..RULES }, ms(5, 9, 0), &utc).len(), 1);
    }

    #[test]
    fn switching_reminders_on_does_not_ring_the_backlog() {
        let off = Rules { lead_ms: None, morning: false };
        let on = Rules { lead_ms: Some(0), morning: true };
        let mut l = vec![task(1, 5, Some((8, 0))), task(2, 5, None), task(3, 5, Some((15, 0)))];
        // While off, what has passed is marked without a word.
        assert!(take_due(&mut l, off, ms(5, 12, 0), &utc).is_empty());
        assert!(take_due(&mut l, on, ms(5, 12, 0), &utc).is_empty());
        assert_eq!(next_in(&l, on, &utc), Some(ms(5, 15, 0)));
    }

    #[test]
    fn a_second_summary_keeps_what_the_first_named() {
        let mut l: Vec<Todo> = (1..=5).map(|i| task(i, 5, Some((8, i as u32)))).collect();
        let about = |t: &Todo| (t.id, t.created, t.due);
        let earlier: Vec<About> = l[..3].iter().map(about).collect();
        l[0].done = true;
        let card = summary(&[&l[3], &l[4]]);
        let merged = merge(card, &earlier, &l);
        assert_eq!(merged.title, "4 todos were due while you were away");
        assert_eq!(merged.message, "t2, t3, t4 and 1 more");
        assert_eq!(merged.about.len(), 4);
    }

    #[test]
    fn snoozing_leaves_moved_tasks_alone() {
        let mut l = vec![task(1, 5, Some((8, 0))), task(2, 5, Some((9, 0)))];
        let about: Vec<About> = l.iter().map(|t| (t.id, t.created, t.due)).collect();
        l[1].due = task(2, 6, None).due;
        snooze_in(&mut l, &about, 7);
        assert_eq!((l[0].remind.snooze, l[1].remind.snooze), (Some(7), None));
    }

    #[test]
    fn snoozed_tasks_ring_again_and_done_ones_never() {
        let mut l = vec![task(1, 5, Some((10, 0)))];
        take_due(&mut l, RULES, ms(5, 10, 0), &utc);
        l[0].remind.snooze = Some(ms(5, 10, 10));
        assert_eq!(next_in(&l, RULES, &utc), Some(ms(5, 10, 10)));
        assert!(take_due(&mut l, RULES, ms(5, 10, 9), &utc).is_empty());
        assert_eq!(take_due(&mut l, RULES, ms(5, 10, 10), &utc).len(), 1);
        assert_eq!(next_in(&l, RULES, &utc), None);
        l[0].remind = Default::default();
        l[0].done = true;
        assert_eq!(next_in(&l, RULES, &utc), None);
    }

    #[test]
    fn missed_ones_share_a_card() {
        let mut l = vec![task(1, 5, Some((8, 0))), task(2, 5, Some((9, 0))), task(3, 5, Some((12, 0)))];
        let now = ms(5, 12, 0);
        let fired = take_due(&mut l, RULES, now, &utc);
        let c = cards(&l, &fired, now, at(5, 0, 0).date(), true, true);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].key.as_str(), c[0].message.as_str()), ("todo:3", "Due: Today 12:00"));
        assert_eq!((c[1].key.as_str(), c[1].title.as_str()), (MISSED_KEY, "2 todos were due while you were away"));
        assert_eq!(c[1].message, "t1, t2");
        let one = cards(&l, &fired[..1], now, at(6, 0, 0).date(), true, true);
        assert_eq!((one[0].key.as_str(), one[0].message.as_str()), ("todo:1", "Was due: Yesterday 08:00"));
    }

    #[test]
    fn cards_go_when_their_tasks_are_handled() {
        let l = vec![task(1, 5, Some((8, 0))), task(2, 5, Some((9, 0)))];
        let about = |t: &Todo| (t.id, t.created, t.due);
        let mut shown = vec![("todo:1".to_string(), vec![about(&l[0])]), (MISSED_KEY.to_string(), vec![about(&l[0]), about(&l[1])])];
        assert!(stale(&mut shown, &l).is_empty());
        let mut moved = l.clone();
        moved[0].due = task(1, 6, None).due;
        assert_eq!(stale(&mut shown, &moved), ["todo:1"]);
        moved[1].done = true;
        assert_eq!(stale(&mut shown, &moved), [MISSED_KEY]);
    }

    /// Clocks jump from 2:00 to 3:00 on the 28th and from 3:00 back to 2:00 on the 29th.
    fn dst(t: NaiveDateTime) -> LocalResult<i64> {
        let ms = t.and_utc().timestamp_millis();
        match (chrono::Datelike::day(&t), chrono::Timelike::hour(&t)) {
            (28, 2) => LocalResult::None,
            (29, 2) => LocalResult::Ambiguous(ms - HOUR, ms),
            _ => LocalResult::Single(ms),
        }
    }

    #[test]
    fn daylight_saving_gaps_and_overlaps() {
        assert_eq!(instant(at(28, 2, 30), &dst), ms(28, 3, 0));
        assert_eq!(instant(at(29, 2, 30), &dst), ms(29, 1, 30));
        let mut l = vec![task(1, 29, Some((2, 30)))];
        assert_eq!(take_due(&mut l, RULES, ms(29, 1, 30), &dst).len(), 1);
        // The same wall time comes round again: nothing.
        assert!(take_due(&mut l, RULES, ms(29, 2, 30), &dst).is_empty());
        assert_eq!(instant(at(28, 2, 0), &|_| LocalResult::None), ms(28, 2, 0));
    }
}
