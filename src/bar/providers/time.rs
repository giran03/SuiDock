//! Time and date: the current time in several forms, Unix timestamps, "in 90 days" and
//! calendar dates. `)` scopes to it; unscoped it answers only the exact words time, date,
//! now and week. Everything is local arithmetic, no network.

use chrono::{DateTime, Datelike, Days, Duration, Local, Months, NaiveDate, TimeZone, Utc};

use super::{Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;
use crate::shell::index;

/// Below an exact-name match, above fuzzy app hits.
const KEYWORD_SCORE: i32 = 9_000;

#[derive(Default)]
pub struct Time;

/// One line of the answer: what it is, how it reads, and the icon.
#[derive(Clone, Debug, PartialEq)]
struct Fact {
    key: &'static str,
    label: String,
    value: String,
    icon: &'static str,
}

fn fact(key: &'static str, label: &str, value: impl Into<String>, icon: &'static str) -> Fact {
    Fact { key, label: label.to_string(), value: value.into(), icon }
}

impl Provider for Time {
    fn id(&self) -> &'static str {
        "time"
    }

    fn name(&self) -> &'static str {
        "Time and date"
    }

    fn icon(&self) -> &'static str {
        "schedule"
    }

    fn alias(&self) -> Option<&'static str> {
        Some(")")
    }

    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let now = local_now(cx.now);
        let h24 = cx.cfg.clock_24h;
        let word = q.text.to_lowercase();
        if q.scope.is_none() {
            let keys = keyword_keys(&word);
            let facts = now_facts(now, h24);
            out.extend(keys.iter().filter_map(|k| facts.iter().find(|f| f.key == *k)).take(limit).enumerate().map(|(i, f)| item(f, KEYWORD_SCORE - i as i32)));
            return;
        }
        let parsed = parse_query(&q.text, now, h24);
        if !parsed.is_empty() {
            out.extend(parsed.iter().enumerate().map(|(i, f)| item(f, 20_000 - i as i32)));
            return;
        }
        // Anything else filters the home list by name ("week", "unix").
        let mut hits: Vec<(i32, Fact)> = now_facts(now, h24).into_iter().filter_map(|f| index::score(&q.text, &f.label).map(|s| (s, f))).collect();
        hits.sort_by_key(|h| std::cmp::Reverse(h.0));
        out.extend(hits.iter().take(limit).map(|(s, f)| item(f, *s)));
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope.is_some() {
            out.extend(now_facts(local_now(cx.now), cx.cfg.clock_24h).iter().take(limit).enumerate().map(|(i, f)| item(f, 1_000 - i as i32)));
        }
    }
}

fn item(f: &Fact, score: i32) -> Item {
    Item::new(format!("time:{}", f.key), f.value.clone(), f.label.clone(), Icon::sym(f.icon), Action::Copy(f.value.clone())).score(score)
}

fn local_now(unix: i64) -> DateTime<Local> {
    Local.timestamp_opt(unix, 0).single().unwrap_or_else(Local::now)
}

/// Fact keys an exact unscoped keyword answers with, in order. Empty for anything else.
fn keyword_keys(word: &str) -> &'static [&'static str] {
    match word {
        "time" => &["time", "utc"],
        "date" => &["date", "iso", "doy", "week"],
        "week" => &["week", "date"],
        "now" => &["time", "date", "iso", "week", "doy", "unix", "unixms", "utc"],
        _ => &[],
    }
}

fn time_fmt(h24: bool) -> &'static str {
    if h24 {
        "%H:%M:%S"
    } else {
        "%I:%M:%S %p"
    }
}

fn long_date<Tz: TimeZone>(d: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    d.format("%A, %-d %B %Y").to_string()
}

/// The "home" list: the current moment in the forms people copy.
fn now_facts(now: DateTime<Local>, h24: bool) -> Vec<Fact> {
    let w = now.iso_week();
    vec![
        fact("time", "Time", now.format(time_fmt(h24)).to_string(), "schedule"),
        fact("date", "Date", long_date(&now), "calendar_today"),
        fact("iso", "ISO 8601", now.format("%Y-%m-%dT%H:%M:%S%:z").to_string(), "code"),
        fact("week", "Week number (ISO)", format!("Week {}", w.week()), "date_range"),
        fact("doy", "Day of year", format!("Day {}", now.ordinal()), "today"),
        fact("unix", "Unix seconds", now.timestamp().to_string(), "tag"),
        fact("unixms", "Unix milliseconds", now.timestamp_millis().to_string(), "tag"),
        fact("utc", "UTC time", now.with_timezone(&Utc).format("%Y-%m-%d %H:%M:%S UTC").to_string(), "public"),
    ]
}

/// Pure: facts for a typed query, empty when it is not a recognised form.
fn parse_query(text: &str, now: DateTime<Local>, h24: bool) -> Vec<Fact> {
    let t = text.trim().to_lowercase();
    if let Some(f) = unix_facts(&t, h24) {
        return f;
    }
    if let Some(f) = offset_facts(&t, now, h24) {
        return f;
    }
    if let Ok(d) = NaiveDate::parse_from_str(&t, "%Y-%m-%d") {
        return date_facts(d, now.date_naive());
    }
    Vec::new()
}

/// A 10-digit (seconds) or 13-digit (milliseconds) number.
fn unix_facts(t: &str, h24: bool) -> Option<Vec<Fact>> {
    if !t.bytes().all(|b| b.is_ascii_digit()) || !(t.len() == 10 || t.len() == 13) {
        return None;
    }
    let n: i64 = t.parse().ok()?;
    let secs = if t.len() == 13 { n / 1000 } else { n };
    let utc = Utc.timestamp_opt(secs, 0).single()?;
    let local = utc.with_timezone(&Local);
    let fmt = format!("%Y-%m-%d {}", time_fmt(h24));
    Some(vec![
        fact("unix-local", "Local time", local.format(&fmt).to_string(), "schedule"),
        fact("unix-utc", "UTC", utc.format("%Y-%m-%d %H:%M:%S UTC").to_string(), "public"),
        fact("unix-iso", "ISO 8601", local.format("%Y-%m-%dT%H:%M:%S%:z").to_string(), "code"),
    ])
}

/// "in 90 days", "90 days ago", "in 2 hours".
fn offset_facts(t: &str, now: DateTime<Local>, h24: bool) -> Option<Vec<Fact>> {
    let words: Vec<&str> = t.split_whitespace().collect();
    let (n, unit, past) = match words.as_slice() {
        ["in", n, unit] => (n, unit, false),
        [n, unit, "ago"] => (n, unit, true),
        _ => return None,
    };
    let n: u32 = n.parse().ok().filter(|n| *n <= 100_000)?;
    let unit = unit.trim_end_matches('s');
    let signed = |v: i64| if past { -v } else { v };
    let then = match unit {
        "minute" | "min" => now.checked_add_signed(Duration::minutes(signed(n.into())))?,
        "hour" | "hr" | "h" => now.checked_add_signed(Duration::hours(signed(n.into())))?,
        "day" => shift_days(now, u64::from(n), past)?,
        "week" => shift_days(now, u64::from(n) * 7, past)?,
        "month" => shift_months(now, n, past)?,
        "year" => shift_months(now, n.checked_mul(12)?, past)?,
        _ => return None,
    };
    let rel = relative(then.date_naive(), now.date_naive());
    if matches!(unit, "minute" | "min" | "hour" | "hr" | "h") {
        let fmt = format!("%a %-d %b {}", time_fmt(h24));
        return Some(vec![fact("offset-time", &words.join(" "), then.format(&fmt).to_string(), "schedule")]);
    }
    let d = then.date_naive();
    Some(vec![
        fact("offset-date", &rel, long_date(&then), "event"),
        fact("offset-iso", "ISO date", d.format("%Y-%m-%d").to_string(), "code"),
    ])
}

fn shift_days(now: DateTime<Local>, n: u64, past: bool) -> Option<DateTime<Local>> {
    if past {
        now.checked_sub_days(Days::new(n))
    } else {
        now.checked_add_days(Days::new(n))
    }
}

fn shift_months(now: DateTime<Local>, n: u32, past: bool) -> Option<DateTime<Local>> {
    if past {
        now.checked_sub_months(Months::new(n))
    } else {
        now.checked_add_months(Months::new(n))
    }
}

/// "Today", "Tomorrow", "In 29 days", "3 days ago".
fn relative(d: NaiveDate, today: NaiveDate) -> String {
    let days = d.signed_duration_since(today).num_days();
    match days {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        n if n > 0 => format!("In {n} days"),
        n => format!("{} days ago", -n),
    }
}

/// A calendar date: weekday, ISO week and distance from today.
fn date_facts(d: NaiveDate, today: NaiveDate) -> Vec<Fact> {
    let w = d.iso_week();
    vec![
        fact("date-long", &relative(d, today), d.format("%A, %-d %B %Y").to_string(), "event"),
        fact("date-week", "ISO week", format!("{}-W{:02}", w.year(), w.week()), "date_range"),
        fact("date-doy", "Day of year", format!("Day {} of {}", d.ordinal(), d.year()), "today"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, 30, 0).earliest().expect("valid local time")
    }

    fn first(text: &str, now: DateTime<Local>) -> Fact {
        parse_query(text, now, true).into_iter().next().unwrap_or_else(|| panic!("no result for {text}"))
    }

    #[test]
    fn home_facts() {
        let f = now_facts(at(2026, 11, 26, 14), true);
        let get = |k: &str| f.iter().find(|x| x.key == k).map(|x| x.value.clone()).unwrap_or_default();
        assert_eq!(get("time"), "14:30:00");
        assert_eq!(get("date"), "Thursday, 26 November 2026");
        assert_eq!(get("week"), "Week 48");
        assert_eq!(get("doy"), "Day 330");
        assert!(get("iso").starts_with("2026-11-26T14:30:00"));
        assert_eq!(get("unix").len(), 10);
        assert_eq!(get("unixms").len(), 13);
        assert!(get("utc").ends_with(" UTC"));
        assert_eq!(now_facts(at(2026, 11, 26, 14), false)[0].value, "02:30:00 PM");
    }

    #[test]
    fn unix_numbers() {
        let now = at(2026, 1, 1, 0);
        let f = parse_query("1700000000", now, true);
        assert_eq!(f[1].value, "2023-11-14 22:13:20 UTC");
        let ms = parse_query("1700000000000", now, true);
        assert_eq!(ms[1].value, "2023-11-14 22:13:20 UTC");
        assert!(parse_query("170000000", now, true).is_empty());
        assert!(parse_query("17000000000", now, true).is_empty());
        assert!(parse_query("17000000ab", now, true).is_empty());
    }

    #[test]
    fn offsets_in_days_and_weeks() {
        let now = at(2026, 11, 26, 14);
        let f = first("in 90 days", now);
        assert_eq!(f.value, "Wednesday, 24 February 2027");
        assert_eq!(f.label, "In 90 days");
        assert_eq!(first("90 days ago", now).value, "Friday, 28 August 2026");
        assert_eq!(first("in 3 weeks", now).value, "Thursday, 17 December 2026");
        assert_eq!(first("in 1 day", now).label, "Tomorrow");
        assert_eq!(first("1 day ago", now).label, "Yesterday");
        assert_eq!(first("in 0 days", now).label, "Today");
        assert_eq!(parse_query("IN 2 Months", now, true)[1].value, "2027-01-26");
        assert_eq!(parse_query("1 year ago", now, true)[1].value, "2025-11-26");
    }

    #[test]
    fn offsets_in_hours() {
        let now = at(2026, 11, 26, 14);
        let f = first("in 2 hours", now);
        assert_eq!(f.value, "Thu 26 Nov 16:30:00");
        assert_eq!(f.label, "in 2 hours");
        assert_eq!(first("45 minutes ago", now).value, "Thu 26 Nov 13:45:00");
    }

    #[test]
    fn offsets_reject_nonsense() {
        let now = at(2026, 11, 26, 14);
        for bad in ["in days", "in x days", "in 3 fortnights", "3 days", "in -3 days", "in 99999999 days", "in 3 days ago"] {
            assert!(parse_query(bad, now, true).is_empty(), "{bad}");
        }
    }

    #[test]
    fn calendar_dates() {
        let now = at(2026, 11, 26, 14);
        let f = parse_query("2026-12-25", now, true);
        assert_eq!(f[0].value, "Friday, 25 December 2026");
        assert_eq!(f[0].label, "In 29 days");
        assert_eq!(f[1].value, "2026-W52");
        assert_eq!(f[2].value, "Day 359 of 2026");
        assert_eq!(parse_query("2026-11-26", now, true)[0].label, "Today");
        assert_eq!(parse_query("2020-02-29", now, true)[0].value, "Saturday, 29 February 2020");
        assert!(parse_query("2026-13-40", now, true).is_empty());
        assert!(parse_query("hello", now, true).is_empty());
    }

    #[test]
    fn keywords() {
        assert_eq!(keyword_keys("time"), ["time", "utc"]);
        assert_eq!(keyword_keys("week")[0], "week");
        assert_eq!(keyword_keys("now").len(), 8);
        assert!(keyword_keys("notepad").is_empty());
        assert!(keyword_keys("times").is_empty());
    }

    #[test]
    fn provider_items() {
        let (store, opts, ready) = super::super::tests::cx_parts();
        let cfg = crate::config::Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 1_700_000_000, ready: &ready };
        let run = |text: &str, scoped: bool| {
            let q = Query { raw: text.into(), text: text.into(), scope: if scoped { Some("time") } else { None } };
            let mut out = Vec::new();
            Time.query(&q, &cx, 8, &mut out);
            out
        };
        assert_eq!(run("now", false).len(), 8);
        assert!(run("notepad", false).is_empty());
        assert!(run("1700000000", false).is_empty());
        assert_eq!(run("1700000000", true).len(), 3);
        assert_eq!(run("week", true)[0].subtitle, "Week number (ISO)");
        let mut home = Vec::new();
        let q = Query { raw: ")".into(), text: String::new(), scope: Some("time") };
        Time.home(&q, &cx, 8, &mut home);
        assert_eq!(home.len(), 8);
        assert!(matches!(home[0].action, Action::Copy(_)));
    }
}
