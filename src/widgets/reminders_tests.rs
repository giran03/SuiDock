use chrono::{FixedOffset, LocalResult, Offset, Utc};

use super::*;

/// Clocks go forward on 29 March 2026 at 02:00 and back on 25 October at 03:00.
#[derive(Clone, Copy, Debug)]
pub struct Paris;

pub fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_opt(h, mi, 0).unwrap()
}

fn offset(hours: i32) -> FixedOffset {
    FixedOffset::east_opt(hours * 3600).unwrap()
}

#[derive(Clone, Copy, Debug)]
pub struct ParisOffset(FixedOffset);

impl Offset for ParisOffset {
    fn fix(&self) -> FixedOffset {
        self.0
    }
}

impl TimeZone for Paris {
    type Offset = ParisOffset;
    fn from_offset(_: &ParisOffset) -> Self {
        Paris
    }
    fn offset_from_local_date(&self, d: &NaiveDate) -> LocalResult<ParisOffset> {
        self.offset_from_local_datetime(&d.and_time(NaiveTime::MIN))
    }
    fn offset_from_local_datetime(&self, n: &NaiveDateTime) -> LocalResult<ParisOffset> {
        let (summer, winter) = (ParisOffset(offset(2)), ParisOffset(offset(1)));
        if *n >= at(2026, 3, 29, 2, 0) && *n < at(2026, 3, 29, 3, 0) {
            LocalResult::None
        } else if *n >= at(2026, 10, 25, 2, 0) && *n < at(2026, 10, 25, 3, 0) {
            LocalResult::Ambiguous(summer, winter)
        } else if *n >= at(2026, 3, 29, 3, 0) && *n < at(2026, 10, 25, 2, 0) {
            LocalResult::Single(summer)
        } else {
            LocalResult::Single(winter)
        }
    }
    fn offset_from_utc_date(&self, d: &NaiveDate) -> ParisOffset {
        self.offset_from_utc_datetime(&d.and_time(NaiveTime::MIN))
    }
    fn offset_from_utc_datetime(&self, u: &NaiveDateTime) -> ParisOffset {
        let summer = *u >= at(2026, 3, 29, 1, 0) && *u < at(2026, 10, 25, 1, 0);
        ParisOffset(offset(if summer { 2 } else { 1 }))
    }
}

fn ms(n: NaiveDateTime) -> i64 {
    to_ms(&Utc, n)
}

fn event(start: NaiveDateTime, repeat: Repeat) -> Event {
    Event {
        start,
        end: start + Duration::hours(1),
        all_day: false,
        summary: "Standup".into(),
        repeat,
        interval: 1,
        count: None,
        until: None,
        byday: Vec::new(),
        exdates: Vec::new(),
        own: true,
        id: 1,
        location: String::new(),
        link: String::new(),
        remind: Some(10),
    }
}

fn starts(e: &Event, from: NaiveDate, n: usize) -> Vec<NaiveDate> {
    starts_from(e, from).take(n).collect()
}

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

#[test]
fn series_jump_to_the_asked_date() {
    let from = day(2026, 11, 25);
    let daily = event(at(1970, 1, 1, 9, 0), Repeat::Daily);
    assert_eq!(starts(&daily, from, 2), [from, day(2026, 11, 26)]);
    let third = Event { interval: 3, start: at(2026, 11, 1, 9, 0), ..daily.clone() };
    assert_eq!(starts(&third, from, 2), [day(2026, 11, 25), day(2026, 11, 28)]);
    let weekly = Event { interval: 2, byday: vec![0, 4], ..event(at(2026, 11, 2, 9, 0), Repeat::Weekly) };
    assert_eq!(starts(&weekly, from, 3), [day(2026, 11, 30), day(2026, 12, 4), day(2026, 12, 14)]);
    let monthly = event(at(2020, 1, 31, 9, 0), Repeat::Monthly);
    assert_eq!(starts(&monthly, from, 2), [day(2026, 12, 31), day(2027, 1, 31)]);
    let leap = event(at(2000, 2, 29, 9, 0), Repeat::Yearly);
    assert_eq!(starts(&leap, from, 2), [day(2028, 2, 29), day(2032, 2, 29)]);
    let once = event(at(2026, 1, 1, 9, 0), Repeat::None);
    assert!(starts(&once, from, 1).is_empty());
}

#[test]
fn ended_and_hostile_series_stop() {
    let from = day(2026, 11, 25);
    let ended = Event { until: Some(day(2000, 1, 1)), ..event(at(1970, 1, 1, 9, 0), Repeat::Daily) };
    assert!(starts(&ended, from, 1).is_empty());
    let counted = Event { count: Some(3), ..event(at(1970, 1, 1, 9, 0), Repeat::Weekly) };
    assert!(starts(&counted, from, 1).is_empty());
    for repeat in [Repeat::Daily, Repeat::Weekly, Repeat::Monthly, Repeat::Yearly] {
        let huge = Event { interval: u32::MAX, ..event(at(2026, 1, 1, 9, 0), repeat) };
        assert!(starts(&huge, from, 5).len() <= 1);
    }
}

#[test]
fn reminders_come_before_the_start() {
    let events = [event(at(2026, 11, 25, 14, 0), Repeat::Daily)];
    let before = ms(at(2026, 11, 25, 9, 0));
    assert_eq!(next_reminder(&Utc, &events, false, before), Some(ms(at(2026, 11, 25, 13, 50))));
    let done = ms(at(2026, 11, 25, 13, 50));
    assert_eq!(next_reminder(&Utc, &events, false, done), Some(ms(at(2026, 11, 26, 13, 50))), "once per occurrence");
    let silent = [Event { remind: None, ..events[0].clone() }];
    assert_eq!(next_reminder(&Utc, &silent, false, before), None);
    let day_before = [Event { remind: Some(1440), ..events[0].clone() }];
    assert_eq!(next_reminder(&Utc, &day_before, false, before), Some(ms(at(2026, 11, 25, 14, 0))));
    let all_day = [Event { all_day: true, remind: Some(0), ..event(at(2026, 11, 26, 0, 0), Repeat::None) }];
    assert_eq!(next_reminder(&Utc, &all_day, false, before), Some(ms(at(2026, 11, 26, 9, 0))));
}

#[test]
fn imported_events_remind_only_when_asked() {
    let imported = [Event { own: false, id: 0, remind: None, ..event(at(2026, 11, 25, 14, 0), Repeat::None) }];
    let before = ms(at(2026, 11, 25, 9, 0));
    assert_eq!(next_reminder(&Utc, &imported, false, before), None);
    assert_eq!(next_reminder(&Utc, &imported, true, before), Some(ms(at(2026, 11, 25, 13, 50))));
    let alarmed = [Event { remind: Some(30), ..imported[0].clone() }];
    assert_eq!(next_reminder(&Utc, &alarmed, true, before), Some(ms(at(2026, 11, 25, 13, 30))));
}

#[test]
fn settling_skips_what_was_added_late_or_switched_on() {
    let mut s = State::default();
    assert!(s.settle(1_000_000, None, false));
    assert_eq!(s.upto, 1_000_000);
    assert!(!s.settle(2_000_000, None, false), "a restart or sleep leaves the mark alone");
    assert!(s.settle(3_000_000, Some(2_500_000), false));
    assert_eq!(s.upto, 2_500_000);
    s.settle(4_000_000, None, true);
    assert_eq!((s.upto, s.imported), (4_000_000, true));
    s.upto = 1_000_000_000;
    s.settle(5_000_000, None, true);
    assert_eq!(s.upto, 5_000_000, "the clock was set far back");
}

#[test]
fn missed_reminders_are_gathered_and_fire_once() {
    let events = [event(at(2026, 11, 20, 14, 0), Repeat::Daily)];
    let mut s = State { upto: ms(at(2026, 11, 22, 8, 0)), ..Default::default() };
    // Off from the 22nd until just before the 25th's event.
    let now = ms(at(2026, 11, 25, 13, 55));
    let (show, late, _) = s.take(&Utc, &events, now);
    assert_eq!((show.len(), late.len()), (1, 3));
    assert_eq!(show[0].start, at(2026, 11, 25, 14, 0));
    let (show, late, _) = s.take(&Utc, &events, now);
    assert!(show.is_empty() && late.is_empty());
    // A long absence only looks a week back.
    s.upto = ms(at(2026, 11, 26, 0, 0));
    let (show, late, _) = s.take(&Utc, &events, ms(at(2027, 3, 1, 8, 0)));
    assert!(show.is_empty() && late.len() == 7, "{}", late.len());
}

#[test]
fn snoozes_wait_their_turn() {
    let mut s = State { upto: 100, snoozed: vec![Snooze { at: 50, key: "a".into() }, Snooze { at: 900, key: "b".into() }], ..Default::default() };
    let (_, _, due) = s.take(&Utc, &[], 200);
    assert_eq!(due, ["a"]);
    assert_eq!(s.snoozed.len(), 1);
    let e = event(at(2026, 11, 20, 14, 0), Repeat::Daily);
    let events = [e.clone()];
    let start = at(2026, 11, 25, 14, 0);
    assert_eq!(find(&events, &key(&e, start)).map(|f| f.1), Some(start));
    assert!(find(&events, &key(&e, at(2026, 11, 25, 15, 0))).is_none(), "moved meanwhile");
    assert!(find(&[], &key(&e, start)).is_none() && find(&events, "nonsense").is_none());
}

#[test]
fn clock_changes_neither_skip_nor_repeat() {
    // 02:30 does not exist: an hour later. 02:30 twice: the first.
    assert_eq!(to_ms(&Paris, at(2026, 3, 29, 2, 30)), ms(at(2026, 3, 29, 1, 30)));
    assert_eq!(to_ms(&Paris, at(2026, 10, 25, 2, 30)), ms(at(2026, 10, 25, 0, 30)));
    for first in [at(2026, 3, 28, 2, 30), at(2026, 10, 24, 2, 30)] {
        let events = [event(first, Repeat::Daily)];
        let mut s = State { upto: to_ms(&Paris, first - Duration::hours(1)), ..Default::default() };
        let mut fired = 0;
        let mut now = s.upto;
        // Minute by minute across the change.
        for _ in 0..(50 * 60) {
            now += MINUTE;
            fired += s.take(&Paris, &events, now).0.len();
        }
        assert_eq!(fired, 3, "{first}");
    }
    // "1 day before" keeps the time of day across the change.
    let e = Event { remind: Some(1440), ..event(at(2026, 3, 29, 14, 0), Repeat::None) };
    assert_eq!(next_reminder(&Paris, &[e], false, ms(at(2026, 3, 1, 0, 0))), Some(to_ms(&Paris, at(2026, 3, 28, 14, 0))));
}

#[test]
fn only_meeting_services_over_https_open() {
    for ok in [
        "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0?context=%7b%22Tid%22%7d",
        "https://teams.live.com/meet/123",
        "https://zoom.us/j/1",
        "https://us02web.zoom.us/j/1?pwd=a",
        "HTTPS://Meet.Google.com/abc-defg-hij",
        "https://company.webex.com:443/meet/x",
    ] {
        assert!(is_meeting_url(ok), "{ok}");
    }
    for bad in [
        "http://zoom.us/j/1",
        "file:///C:/Windows/System32/calc.exe",
        "javascript:alert(1)",
        "ms-msdt:/id",
        "https://zoom.us.evil.com/j/1",
        "https://evilzoom.us/j/1",
        "https://zoom.us@evil.com/j/1",
        "https://user:pw@zoom.us/j/1",
        "https://zoom.us%2f@evil.com/",
        "https://evil.com%23.zoom.us/",
        "https://evil.com\\@zoom.us/",
        "https://evil.com\\.zoom.us/",
        "https://zoom.us./j/1",
        "https://.zoom.us/",
        "https://a..zoom.us/",
        "https://zoom.us:80/",
        "https://z\u{43e}om.us/",
        "https://zoom.us/\u{202e}",
        "https://zoom.us/a b",
        "https://zoom.us/\r\n",
        "https://zoom.us/\0",
        "https://zoom.us/\"--flag",
        "https:///zoom.us",
        "https://",
        "",
    ] {
        assert!(!is_meeting_url(bad), "{bad:?}");
    }
    assert!(!is_meeting_url(&format!("https://zoom.us/{}", "a".repeat(100_000))));
    assert!(is_meeting_url(&format!("https://zoom.us/{}", "a".repeat(1000))));
}

#[test]
fn links_are_found_in_text() {
    let found = |s: &str| meeting_link(s);
    assert_eq!(found("Join: <https://zoom.us/j/1>.").as_deref(), Some("https://zoom.us/j/1"));
    assert_eq!(found("https://example.com/x then https://meet.google.com/abc, ok").as_deref(), Some("https://meet.google.com/abc"));
    assert_eq!(found("link:https://zoom.us/j/1").as_deref(), Some("https://zoom.us/j/1"));
    assert_eq!(found("https://evil.com/?go=https://zoom.us/j/1"), None);
    assert_eq!(found("https://zoom.us.evil.com/j/1"), None);
    assert_eq!(found("h\u{e9}llo \u{1f600} https://zoom.u"), None);
    assert_eq!(found(&"https://".repeat(50_000)), None);
}

#[test]
fn next_event_names_and_counts_down() {
    let events = [event(at(2026, 11, 25, 14, 0), Repeat::None)];
    let text = |h, m, w| next_event_text(&Utc, &events, ms(at(2026, 11, 25, h, m)), w, true);
    assert_eq!(text(13, 48, NextEvent::Min15).as_deref(), Some("Standup in 12 min"));
    assert_eq!(text(13, 44, NextEvent::Min15), None);
    assert_eq!(text(13, 45, NextEvent::Min15).as_deref(), Some("Standup in 15 min"));
    assert_eq!(text(13, 0, NextEvent::Hour).as_deref(), Some("Standup at 14:00"));
    assert_eq!(text(0, 1, NextEvent::Day).as_deref(), Some("Standup at 14:00"));
    assert_eq!(text(14, 0, NextEvent::Min15).as_deref(), Some("Standup now"));
    assert_eq!(text(14, 2, NextEvent::Min15).as_deref(), Some("Standup now"));
    assert_eq!(text(14, 3, NextEvent::Min15), None);
    assert_eq!(text(13, 48, NextEvent::Off), None);
}

#[test]
fn next_event_skips_all_day_and_cuts_long_titles() {
    let long = Event { summary: "Quarterly planning with the whole company".into(), ..event(at(2026, 11, 26, 0, 5), Repeat::None) };
    let all_day = Event { all_day: true, ..event(at(2026, 11, 25, 0, 0), Repeat::None) };
    let text = next_event_text(&Utc, &[all_day, long], ms(at(2026, 11, 25, 23, 55)), NextEvent::Min15, true);
    assert_eq!(text.as_deref(), Some("Quarterly plannin\u{2026} in 10 min"));
}

#[test]
fn reminder_cards_say_when_and_offer_join() {
    let now = at(2026, 11, 25, 13, 50);
    assert_eq!(when_text(at(2026, 11, 25, 14, 0), false, now, true), "Today at 14:00, in 10 min");
    assert_eq!(when_text(at(2026, 11, 25, 13, 45), false, now, true), "Today at 13:45, started 5 min ago");
    assert_eq!(when_text(at(2026, 11, 26, 9, 0), true, now, true), "Tomorrow, all day");
    let e = Event { location: "https://zoom.us/j/1".into(), ..event(at(2026, 11, 25, 14, 0), Repeat::None) };
    let labels: Vec<String> = card(&e, e.start, ms(now), true).actions.iter().map(|a| a.label.clone()).collect();
    assert_eq!(labels, ["Join", "Snooze 5 min"]);
    let plain = Event { location: "https://zoom.us.evil.com/j/1".into(), ..e };
    assert_eq!(card(&plain, plain.start, ms(now), true).actions.len(), 1);
}
