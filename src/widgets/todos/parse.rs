//! Quick entry: "pay rent monthly on the 1st", "report fri 17:00 !high", "in 20 min check
//! oven". Only words at the start or the end of a task are read as a date, time or repeat,
//! and only whole phrases, so that sentences which merely mention numbers or days are left
//! as they are. `!high` and friends count anywhere. Pure: the clock is passed in.

use chrono::{Datelike, Days, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};

use super::model::{is_weekend, month_day, Due, New, Priority, Repeat};

/// Parts the user took out again: their words stay in the text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skip {
    pub due: bool,
    pub repeat: bool,
    pub priority: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Day {
    Today,
    Tomorrow,
    NextWeek,
    In(u32),
    /// The next such day; `after` leaves today out.
    Week(Weekday, bool),
    /// "on the 1st".
    OfMonth(u32),
    /// Day, month, year.
    Date(u32, u32, Option<i32>),
}

#[derive(Clone, Copy, Debug, Default)]
struct Piece {
    day: Option<Day>,
    time: Option<NaiveTime>,
    in_minutes: Option<i64>,
    repeat: Option<Repeat>,
    /// May open the task without a time after it.
    leads: bool,
    /// May only close the task.
    last_only: bool,
    /// Too common a word unless a time goes with it ("sun").
    weak: bool,
    /// Starts with "on", "at", "next"...: clearly meant.
    marked: bool,
}

/// Words after which a day is being talked about, not set.
const TALK: &[&str] = &["last", "from", "since", "about", "of", "the", "for", "previous", "past", "a", "an", "to", "or", "and", "-", "&", "vs"];
const MAX_AHEAD: u32 = 10_000;
const LONGEST: usize = 5;

fn number(w: &str) -> Option<u32> {
    (!w.is_empty() && w.len() <= 5 && w.bytes().all(|b| b.is_ascii_digit())).then(|| w.parse().ok()).flatten()
}

/// "1st", "22nd".
fn ordinal(w: &str) -> Option<u32> {
    let at = w.len().checked_sub(2)?;
    let (digits, suffix) = (w.get(..at)?, w.get(at..)?);
    let n = number(digits).filter(|n| (1..=31).contains(n))?;
    let right = match n {
        1 | 21 | 31 => "st",
        2 | 22 => "nd",
        3 | 23 => "rd",
        _ => "th",
    };
    (suffix == right).then_some(n)
}

fn month(w: &str) -> Option<u32> {
    const NAMES: [(&str, &str); 12] = [("jan", "january"), ("feb", "february"), ("mar", "march"), ("apr", "april"), ("may", "may"), ("jun", "june"), ("jul", "july"), ("aug", "august"), ("sep", "september"), ("oct", "october"), ("nov", "november"), ("dec", "december")];
    if w == "sept" {
        return Some(9);
    }
    NAMES.iter().position(|(s, l)| w == *s || w == *l).map(|i| i as u32 + 1)
}

/// The day and whether it was spelled out in full (or is an abbreviation nobody types by chance).
fn weekday(w: &str) -> Option<(Weekday, bool)> {
    Some(match w {
        "monday" | "mon" => (Weekday::Mon, false),
        "tuesday" | "tue" | "tues" => (Weekday::Tue, false),
        "wednesday" => (Weekday::Wed, false),
        "wed" => (Weekday::Wed, true),
        "thursday" | "thu" | "thur" | "thurs" => (Weekday::Thu, false),
        "friday" | "fri" => (Weekday::Fri, false),
        "saturday" => (Weekday::Sat, false),
        "sat" => (Weekday::Sat, true),
        "sunday" => (Weekday::Sun, false),
        "sun" => (Weekday::Sun, true),
        _ => return None,
    })
}

/// "17:00", "9am", "9:30pm".
fn time(w: &str) -> Option<NaiveTime> {
    let (body, half) = match (w.strip_suffix("am"), w.strip_suffix("pm")) {
        (Some(b), _) => (b, Some(false)),
        (_, Some(b)) => (b, Some(true)),
        _ => (w, None),
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) if m.len() == 2 && h.len() <= 2 => (number(h)?, number(m)?),
        None if half.is_some() && body.len() <= 2 => (number(body)?, 0),
        _ => return None,
    };
    let h = match half {
        Some(pm) if (1..=12).contains(&h) => h % 12 + if pm { 12 } else { 0 },
        Some(_) => return None,
        None => h,
    };
    NaiveTime::from_hms_opt(h, m, 0)
}

fn date_of(day: u32, month: u32, year: Option<i32>) -> Option<Day> {
    // 2024 is a leap year: 29 February is allowed without one.
    NaiveDate::from_ymd_opt(year.unwrap_or(2024), month, day)?;
    Some(Day::Date(day, month, year))
}

fn year(w: &str) -> Option<i32> {
    number(w).filter(|y| w.len() == 4 && (2000..3000).contains(y)).map(|y| y as i32)
}

/// "31 dec", "dec 31st", "1st of may", each with a year after it or not.
fn named_date(w: &[&str]) -> Option<Day> {
    let (w, y) = match w.split_last() {
        Some((last, rest)) if rest.len() >= 2 && year(last).is_some() => (rest, year(last)),
        _ => (w, None),
    };
    let num = |s: &str| ordinal(s).or_else(|| number(s).filter(|_| s.len() <= 2));
    match w {
        [d, m] if month(m).is_some() => date_of(num(d)?, month(m)?, y),
        [m, d] if month(m).is_some() => date_of(num(d)?, month(m)?, y),
        [d, "of", m] => date_of(num(d)?, month(m)?, y),
        _ => None,
    }
}

/// "2026-12-31", "24/12", "12/24/2026". `marked` when a word like "on" came first; without
/// it "1/2" is a fraction and "24/7" is not July.
fn number_date(w: &str, day_first: bool, marked: bool) -> Option<Day> {
    let parts: Vec<&str> = w.split(['-', '/']).collect();
    if w.contains('-') {
        let [y, m, d] = parts[..] else { return None };
        return date_of(number(d)?, number(m)?, Some(year(y)?));
    }
    let (a, b, y) = match parts[..] {
        [a, b] => (a, b, None),
        [a, b, y] => (a, b, Some(year(y)?)),
        _ => return None,
    };
    if a.len() > 2 || b.len() > 2 || w == "24/7" || (y.is_none() && !marked && a.len() < 2 && b.len() < 2) {
        return None;
    }
    let (a, b) = (number(a)?, number(b)?);
    // Only one order makes a date: take it. Both do: the Windows locale decides.
    let (d, m) = match (a > 12, b > 12) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ if day_first => (a, b),
        _ => (b, a),
    };
    date_of(d, m, y)
}

fn minutes_unit(w: &str) -> Option<i64> {
    match w {
        "min" | "mins" | "minute" | "minutes" => Some(1),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(60),
        _ => None,
    }
}

fn days_unit(w: &str) -> Option<u32> {
    match w {
        "day" | "days" => Some(1),
        "week" | "weeks" => Some(7),
        _ => None,
    }
}

/// "20 min", "2 days", "an hour", "20min".
fn ahead(w: &[&str]) -> Option<Piece> {
    let (n, unit) = match w {
        ["a" | "an", u] => (1, *u),
        [n, u] => (number(n)?, *u),
        [one] => {
            let at = one.find(|c: char| !c.is_ascii_digit())?;
            (number(&one[..at])?, &one[at..])
        }
        _ => return None,
    };
    if n == 0 || n > MAX_AHEAD {
        return None;
    }
    let base = Piece { leads: true, marked: true, ..Piece::default() };
    if let Some(m) = minutes_unit(unit) {
        return Some(Piece { in_minutes: Some(i64::from(n) * m), ..base });
    }
    Some(Piece { day: Some(Day::In(n * days_unit(unit)?)), ..base })
}

/// `w` as a whole, if it is a date, time or repeat phrase.
fn phrase(w: &[&str], day_first: bool) -> Option<Piece> {
    let none = Piece::default();
    let led = Piece { leads: true, ..none };
    let day = |d: Day, p: Piece| Some(Piece { day: Some(d), ..p });
    let at = |t: NaiveTime, p: Piece| Some(Piece { time: Some(t), ..p });
    match w {
        ["today"] => return day(Day::Today, led),
        ["tomorrow"] => return day(Day::Tomorrow, led),
        ["tonight"] => return Some(Piece { day: Some(Day::Today), time: NaiveTime::from_hms_opt(20, 0, 0), ..led }),
        ["next", "week"] => return day(Day::NextWeek, Piece { marked: true, ..none }),
        ["daily"] => return Some(Piece { repeat: Some(Repeat::Daily), last_only: true, ..none }),
        ["weekly"] => return Some(Piece { repeat: Some(Repeat::Weekly), last_only: true, ..none }),
        ["monthly"] => return Some(Piece { repeat: Some(Repeat::Monthly), last_only: true, ..none }),
        ["weekdays"] => return Some(Piece { repeat: Some(Repeat::Weekdays), last_only: true, ..none }),
        ["every", what] => {
            let every = Piece { marked: true, ..led };
            let repeat = match *what {
                "day" => Repeat::Daily,
                "weekday" => Repeat::Weekdays,
                "week" => Repeat::Weekly,
                "month" => Repeat::Monthly,
                other => return day(Day::Week(weekday(other)?.0, false), Piece { repeat: Some(Repeat::Weekly), ..every }),
            };
            return Some(Piece { repeat: Some(repeat), ..every });
        }
        ["in", rest @ ..] => return ahead(rest),
        [one] => {
            if let Some(t) = time(one) {
                return at(t, led);
            }
            if let Some((d, weak)) = weekday(one) {
                return day(Day::Week(d, false), Piece { weak, ..none });
            }
        }
        [t, half @ ("am" | "pm")] => return at(time(&format!("{t}{half}"))?, led),
        _ => {}
    }
    if let [first, rest @ ..] = w {
        let marked = Piece { marked: true, ..none };
        if matches!(*first, "at" | "by" | "due") {
            let t = match rest {
                ["noon"] => NaiveTime::from_hms_opt(12, 0, 0),
                [t] => time(t),
                [t, half @ ("am" | "pm")] => time(&format!("{t}{half}")),
                _ => None,
            };
            if let Some(t) = t {
                return at(t, Piece { marked: true, ..led });
            }
        }
        if matches!(*first, "on" | "next" | "this" | "due" | "by") {
            if let [d] = rest {
                if let Some((d, _)) = weekday(d) {
                    return day(Day::Week(d, *first == "next"), Piece { leads: true, ..marked });
                }
            }
        }
        if matches!(*first, "on" | "due" | "by") {
            let n = match rest {
                ["the", n] => ordinal(n),
                [n] => ordinal(n),
                _ => None,
            };
            if let Some(n) = n {
                return day(Day::OfMonth(n), marked);
            }
            if let Some(d) = named_date(rest) {
                return day(d, marked);
            }
            if let [n] = rest {
                if let Some(d) = number_date(n, day_first, true) {
                    return day(d, marked);
                }
            }
        }
    }
    if let Some(d) = named_date(w) {
        return day(d, none);
    }
    match w {
        [one] => day(number_date(one, day_first, false)?, none),
        _ => None,
    }
}

fn priority(w: &str) -> Option<Priority> {
    match w {
        "!" | "!!" | "!!!" | "!high" => Some(Priority::High),
        "!med" | "!medium" => Some(Priority::Medium),
        "!low" => Some(Priority::Low),
        _ => None,
    }
}

#[derive(Default)]
struct Found {
    day: Option<Day>,
    time: Option<NaiveTime>,
    in_minutes: Option<i64>,
    repeat: Option<Repeat>,
}

impl Found {
    /// Takes the piece in, unless it says again what is already said.
    fn take(&mut self, p: Piece) -> bool {
        let clash = (p.day.is_some() || p.in_minutes.is_some()) && (self.day.is_some() || self.in_minutes.is_some())
            || (p.time.is_some() || p.in_minutes.is_some()) && (self.time.is_some() || self.in_minutes.is_some())
            || p.repeat.is_some() && self.repeat.is_some();
        // "every friday" already has its day, so another day is a clash, which is right.
        if !clash {
            self.day = self.day.or(p.day);
            self.time = self.time.or(p.time);
            self.in_minutes = self.in_minutes.or(p.in_minutes);
            self.repeat = self.repeat.or(p.repeat);
        }
        !clash
    }
}

/// The phrases closing (`front` false) or opening the words `range`, nearest the edge first.
fn peel(words: &[String], range: (usize, usize), front: bool, day_first: bool) -> Option<Vec<(usize, usize, Piece)>> {
    let (mut a, mut b) = range;
    let mut out = Vec::new();
    while a < b {
        let found = (1..=LONGEST.min(b - a)).rev().find_map(|n| {
            let (from, to) = if front { (a, a + n) } else { (b - n, b) };
            let w: Vec<&str> = words[from..to].iter().map(String::as_str).collect();
            phrase(&w, day_first).map(|p| (from, to, p))
        });
        let Some((from, to, p)) = found else { break };
        // "slides for friday": talked about. Leave that whole end alone.
        if !front && !p.marked && from > range.0 && TALK.contains(&words[from - 1].as_str()) {
            return None;
        }
        out.push((from, to, p));
        if front {
            a = to;
        } else {
            b = from;
        }
    }
    Some(out)
}

fn resolve(f: &Found, now: NaiveDateTime) -> Option<(Option<Due>, u8)> {
    let today = now.date();
    let minute = now.time().with_second(0).and_then(|t| t.with_nanosecond(0))?;
    if let Some(n) = f.in_minutes {
        let at = today.and_time(minute).checked_add_signed(Duration::try_minutes(n)?)?;
        let due = Due { date: at.date(), time: Some(at.time()) };
        return Some((Some(due), monthly_day(f, due.date)));
    }
    let past = |d: NaiveDate| d == today && f.time.is_some_and(|t| t <= now.time());
    let plus = |n: u64| today.checked_add_days(Days::new(n));
    let mut anchor = 0;
    let date = match f.day {
        Some(Day::Today) => today,
        Some(Day::Tomorrow) => plus(1)?,
        Some(Day::In(n)) => plus(n.into())?,
        Some(Day::NextWeek) => plus(7 - u64::from(today.weekday().num_days_from_monday()))?,
        Some(Day::Week(w, after)) => {
            let mut n = u64::from((w.num_days_from_monday() + 7 - today.weekday().num_days_from_monday()) % 7);
            // Today's own name means next week, unless a time still to come goes with it.
            if n == 0 && (after || f.time.is_none_or(|t| t <= now.time())) {
                n = 7;
            }
            plus(n)?
        }
        Some(Day::OfMonth(d)) => {
            anchor = d;
            let this = month_day(today, 0, d)?;
            if this < today || past(this) { month_day(today, 1, d)? } else { this }
        }
        Some(Day::Date(d, m, Some(y))) => NaiveDate::from_ymd_opt(y, m, d)?,
        Some(Day::Date(d, m, None)) => {
            let in_year = |y: i32| NaiveDate::from_ymd_opt(y, m, d).or_else(|| NaiveDate::from_ymd_opt(y, m, d - 1));
            let this = in_year(today.year())?;
            if this < today { in_year(today.year() + 1)? } else { this }
        }
        None if f.time.is_none() && f.repeat.is_none() => return Some((None, 0)),
        None => {
            let mut d = if past(today) { plus(1)? } else { today };
            while f.repeat == Some(Repeat::Weekdays) && is_weekend(d) {
                d = d.checked_add_days(Days::new(1))?;
            }
            d
        }
    };
    let due = Due { date, time: f.time };
    let day = if anchor != 0 && f.repeat == Some(Repeat::Monthly) { anchor as u8 } else { monthly_day(f, date) };
    Some((Some(due), day))
}

fn monthly_day(f: &Found, date: NaiveDate) -> u8 {
    if f.repeat == Some(Repeat::Monthly) { date.day() as u8 } else { 0 }
}

/// Reads `input` typed at `now`. With nothing understood the text comes back as typed.
pub fn parse(input: &str, now: NaiveDateTime, day_first: bool, skip: Skip) -> New {
    let plain = New::from(input.trim());
    let raw: Vec<&str> = input.split_whitespace().collect();
    let words: Vec<String> = raw.iter().map(|w| w.to_lowercase().trim_end_matches([',', '.', ';']).to_string()).collect();
    let mut used = vec![false; raw.len()];
    let mut prio = Priority::None;
    // Priority marks stand anywhere; the date is looked for around them.
    let rest: Vec<usize> = (0..raw.len()).filter(|&i| priority(&words[i]).is_none()).collect();
    for (i, w) in words.iter().enumerate() {
        if let Some(p) = priority(w).filter(|_| !skip.priority) {
            prio = prio.max(p);
            used[i] = true;
        }
    }
    let plain_words: Vec<String> = rest.iter().map(|&i| words[i].clone()).collect();
    let mut found = Found::default();
    let mut taken: Vec<(usize, usize, Piece)> = Vec::new();
    let mut end = plain_words.len();
    if let Some(back) = peel(&plain_words, (0, end), false, day_first) {
        for (from, to, p) in back {
            let timed = found.time.is_some();
            if p.weak && !timed || !found.take(p) {
                break;
            }
            taken.push((from, to, p));
            end = from;
        }
    }
    if let Some(front) = peel(&plain_words, (0, end), true, day_first) {
        for (i, &(from, to, p)) in front.iter().enumerate() {
            let timed_next = front.get(i + 1).is_some_and(|(_, _, n)| n.time.is_some()) || found.time.is_some();
            if p.last_only || !p.leads && !timed_next || !found.take(p) {
                break;
            }
            taken.push((from, to, p));
        }
    }
    for (from, to, p) in taken {
        let skipped = if p.repeat.is_some() { skip.repeat } else { skip.due };
        if !skipped {
            rest[from..to].iter().for_each(|&i| used[i] = true);
        }
    }
    if skip.repeat {
        found.repeat = None;
    }
    if skip.due {
        (found.day, found.time, found.in_minutes) = (None, None, None);
    }
    if used.iter().all(|u| !u) {
        return plain;
    }
    let text = raw.iter().zip(&used).filter(|(_, u)| !**u).map(|(w, _)| *w).collect::<Vec<_>>().join(" ");
    // All date and no task: it is the task.
    let Some((due, month_day)) = resolve(&found, now).filter(|_| !text.is_empty()) else { return plain };
    let repeat = found.repeat.unwrap_or_default();
    // A suppressed date leaves a repeat with nothing to start from: today.
    let due = due.or((repeat != Repeat::None).then(|| Due { date: now.date(), time: None }));
    New { text, due, priority: prio, repeat, month_day }
}

/// Whether the Windows short date puts the day before the month.
pub fn day_first() -> bool {
    use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SSHORTDATE};
    let mut buf = [0u16; 80];
    let n = unsafe { GetLocaleInfoEx(windows::core::PCWSTR::null(), LOCALE_SSHORTDATE, Some(&mut buf)) };
    let format = String::from_utf16_lossy(&buf[..usize::try_from(n - 1).unwrap_or(0)]);
    match (format.find('d'), format.find('M')) {
        (Some(d), Some(m)) => d < m,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thursday, 24 December 2026, 12:00:30.
    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(12, 0, 30).unwrap()
    }

    /// "text | date time | repeat | priority"
    fn read(input: &str) -> String {
        show(parse(input, now(), true, Skip::default()))
    }

    fn show(n: New) -> String {
        let due = n.due.map_or("-".into(), |d| match d.time {
            Some(t) => format!("{} {}", d.date, t.format("%H:%M")),
            None => d.date.to_string(),
        });
        let mut s = format!("{} | {due}", n.text);
        if n.repeat != Repeat::None {
            s += &format!(" | {}", n.repeat.name());
        }
        if n.priority != Priority::None {
            s += &format!(" | {}", n.priority.name());
        }
        s
    }

    #[test]
    fn the_examples() {
        assert_eq!(read("call Sam tomorrow 9am"), "call Sam | 2026-12-25 09:00");
        assert_eq!(read("pay rent monthly on the 1st"), "pay rent | 2027-01-01 | Monthly");
        assert_eq!(read("report fri 17:00 !high"), "report | 2026-12-25 17:00 | High");
        assert_eq!(read("in 20 min check oven"), "check oven | 2026-12-24 12:20");
        assert_eq!(read("15:30 standup"), "standup | 2026-12-24 15:30");
        assert_eq!(read("pay rent fri 5pm !"), "pay rent | 2026-12-25 17:00 | High");
    }

    #[test]
    fn sentences_are_left_alone() {
        for t in [
            "read May 1984 chapter",
            "buy 2 apples",
            "1:1 with Ana",
            "1:1",
            "add 3/4 cup of flour",
            "keep support 24/7",
            "mix 1/2",
            "enjoy the sun",
            "the cat sat",
            "notes from last friday",
            "slides for friday",
            "slides for friday 9am",
            "reply about tomorrow",
            "monthly report",
            "daily standup notes",
            "Friday night lights poster",
            "May 5 retro notes",
            "watch 24 hours",
            "upgrade to 2.0",
            "compare monday or tuesday or",
            "buy 9am-5pm planner",
            "room 12:345",
            "flight at 7",
            "99/99 problems",
            "version 31/02/2027",
            "tomorrow",
            "on friday",
            "!!! ",
        ] {
            assert_eq!(read(t), format!("{} | -", t.trim()), "{t}");
        }
    }

    #[test]
    fn days() {
        assert_eq!(read("x today"), "x | 2026-12-24");
        assert_eq!(read("x tonight"), "x | 2026-12-24 20:00");
        assert_eq!(read("x tomorrow at 9:30 pm"), "x | 2026-12-25 21:30");
        assert_eq!(read("x next week"), "x | 2026-12-28");
        assert_eq!(read("x monday"), "x | 2026-12-28");
        // Today's own name: next week, unless the time is still to come.
        assert_eq!(read("x thursday"), "x | 2026-12-31");
        assert_eq!(read("x thu 17:00"), "x | 2026-12-24 17:00");
        assert_eq!(read("x next thu 17:00"), "x | 2026-12-31 17:00");
        assert_eq!(read("x on sun"), "x | 2026-12-27");
        assert_eq!(read("x sun 9am"), "x | 2026-12-27 09:00");
        assert_eq!(read("x 31 dec"), "x | 2026-12-31");
        assert_eq!(read("x Dec 31st."), "x | 2026-12-31");
        assert_eq!(read("x on 3rd of May"), "x | 2027-05-03");
        assert_eq!(read("x 1 jan 2030"), "x | 2030-01-01");
        assert_eq!(read("x 2027-02-03"), "x | 2027-02-03");
        assert_eq!(read("x on the 30th"), "x | 2026-12-30");
        assert_eq!(read("x on the 24th"), "x | 2026-12-24");
        assert_eq!(read("x in 3 days"), "x | 2026-12-27");
        assert_eq!(read("x in 2 weeks 10:00"), "x | 2027-01-07 10:00");
        assert_eq!(read("x in an hour"), "x | 2026-12-24 13:00");
        assert_eq!(read("x in 20min"), "x | 2026-12-24 12:20");
        assert_eq!(read("x at noon"), "x | 2026-12-25 12:00");
        assert_eq!(read("x 09:00"), "x | 2026-12-25 09:00");
        assert_eq!(read("friday 17:00 send report"), "send report | 2026-12-25 17:00");
        assert_eq!(read("tomorrow call Sam"), "call Sam | 2026-12-25");
        assert_eq!(read("on monday call Sam"), "call Sam | 2026-12-28");
    }

    #[test]
    fn numbers_follow_the_locale_only_when_both_orders_work() {
        let md = |t: &str, day_first| show(parse(t, now(), day_first, Skip::default()));
        assert_eq!(md("x 24/12", true), "x | 2026-12-24");
        assert_eq!(md("x 12/24", true), "x | 2026-12-24");
        assert_eq!(md("x 05/03", true), "x | 2027-03-05");
        assert_eq!(md("x 05/03", false), "x | 2027-05-03");
        assert_eq!(md("x on 5/3", false), "x | 2027-05-03");
        assert_eq!(md("x 5/3/2027", true), "x | 2027-03-05");
    }

    #[test]
    fn repeats() {
        assert_eq!(read("water plants daily"), "water plants | 2026-12-24 | Daily");
        assert_eq!(read("water plants every day 9am"), "water plants | 2026-12-25 09:00 | Daily");
        assert_eq!(read("standup weekdays 09:30"), "standup | 2026-12-25 09:30 | Weekdays");
        assert_eq!(read("review every friday 16:00"), "review | 2026-12-25 16:00 | Weekly");
        assert_eq!(read("every monday bins out"), "bins out | 2026-12-28 | Weekly");
        assert_eq!(read("backup weekly on friday"), "backup | 2026-12-25 | Weekly");
        let n = parse("rent monthly on the 31st", now(), true, Skip::default());
        assert_eq!((n.due.unwrap().date.to_string(), n.month_day), ("2026-12-31".to_string(), 31));
        let n = parse("rent on the 31st monthly", NaiveDate::from_ymd_opt(2027, 2, 1).unwrap().and_hms_opt(8, 0, 0).unwrap(), true, Skip::default());
        assert_eq!((n.due.unwrap().date.to_string(), n.month_day), ("2027-02-28".to_string(), 31));
    }

    #[test]
    fn priorities() {
        assert_eq!(read("!low tidy desk"), "tidy desk | - | Low");
        assert_eq!(read("tidy !medium desk"), "tidy desk | - | Medium");
        assert_eq!(read("tidy desk tomorrow !!"), "tidy desk | 2026-12-25 | High");
        assert_eq!(read("wow!"), "wow! | -");
    }

    #[test]
    fn what_was_taken_out_stays_in_the_text() {
        let with = |t: &str, skip| show(parse(t, now(), true, skip));
        let t = "report friday !high weekly";
        assert_eq!(with(t, Skip { due: true, ..Skip::default() }), "report friday | 2026-12-24 | Weekly | High");
        assert_eq!(with(t, Skip { repeat: true, ..Skip::default() }), "report weekly | 2026-12-25 | High");
        assert_eq!(with(t, Skip { priority: true, ..Skip::default() }), "report !high | 2026-12-25 | Weekly");
        assert_eq!(with(t, Skip { due: true, repeat: true, priority: true }), format!("{t} | -"));
    }

    #[test]
    fn odd_input_does_not_panic() {
        for t in ["", "   ", "x in 99999 days", "x in 0 min", "é €st", "x 2027-13-40", "x //", "x ---", "x on the", "in in in", "x 00:00am", "x :30", "ß ñth", "x 5/é"] {
            parse(t, now(), true, Skip::default());
        }
    }
}
