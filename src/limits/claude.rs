//! Claude limits, as the user's own Claude Code reports them: `claude -p "/usage"`, which the
//! tool answers itself without asking a model. The reset times it prints are local time.

use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveTime, TimeZone};

use super::{proc, Failure, Fetch, Snapshot, Window};

const LIMIT: Duration = Duration::from_secs(90);

/// The read repeats all day, so it leaves out everything of the user's that a session would
/// start or save: hooks, MCP servers, plugins, skills, CLAUDE.md and the transcript.
/// `--disable-slash-commands` and `--bare` must stay off: the first removes `/usage`, the
/// second ignores the subscription sign-in.
const ARGS: [&str; 12] = [
    "-p",
    "/usage",
    "--output-format",
    "text",
    "--safe-mode",
    "--strict-mcp-config",
    "--no-session-persistence",
    "--no-chrome",
    "--tools",
    "",
    "--settings",
    r#"{"disableAllHooks":true}"#,
];

const SESSION_MINUTES: u32 = 300;
const WEEK_MINUTES: u32 = 10080;
const MAX_GROUP: usize = 32;
const MAX_WINDOWS: usize = 12;

pub fn find() -> Option<PathBuf> {
    proc::find(&["claude.exe", "claude.cmd"], &install_folders())
}

pub fn fetch() -> Fetch {
    let exe = find().ok_or(Failure::NotInstalled)?;
    let output = proc::run(&exe, &ARGS, LIMIT).map_err(Failure::Error)?;
    parse(&output, &Local::now())
}

/// Where the installers put Claude Code, in case PATH lacks it.
fn install_folders() -> Vec<PathBuf> {
    let under = |var: &str, tail: &[&str]| {
        std::env::var_os(var).map(|root| tail.iter().fold(PathBuf::from(root), |dir, part| dir.join(part)))
    };
    [under("USERPROFILE", &[".local", "bin"]), under("APPDATA", &["npm"])].into_iter().flatten().collect()
}

fn parse<Z: TimeZone>(output: &str, now: &DateTime<Z>) -> Fetch {
    // What follows the limits is a usage breakdown full of other percentages.
    let report = output.lines().map(str::trim).take_while(|l| !l.starts_with("What's contributing"));
    let mut windows: Vec<Window> = Vec::new();
    for window in report.filter_map(|line| parse_line(line, now)) {
        if !windows.iter().any(|w| w.group == window.group && w.minutes == window.minutes) {
            windows.push(window);
        }
    }
    if windows.is_empty() {
        return Err(explain(output));
    }
    windows.truncate(MAX_WINDOWS);
    windows.sort_by(|a, b| (&a.group, a.minutes).cmp(&(&b.group, b.minutes)));
    Ok(Snapshot { plan: None, windows, fetched_at: now.timestamp() })
}

/// Why a report without any limit in it came out that way. Never quotes the report.
fn explain(output: &str) -> Failure {
    let text = output.trim().to_ascii_lowercase();
    let error = |message: &str| Failure::Error(message.into());
    // Without a subscription sign-in (signed out, or on an API key) `/usage` shows costs.
    if text.starts_with("total cost:") || text.contains("not logged in") || text.contains("please run /login") {
        Failure::NotSignedIn
    } else if text.starts_with("you are currently using your") {
        error("Claude couldn't get the limits just now")
    } else if text.is_empty() || text.contains("isn't available in this environment") {
        error("Claude gave no usage report; try updating it")
    } else {
        error("Claude's usage report wasn't recognised")
    }
}

/// `Current session: 17% used · resets Dec 3, 3pm (Zone)`, or the same for a week.
fn parse_line<Z: TimeZone>(line: &str, now: &DateTime<Z>) -> Option<Window> {
    let (title, value) = line.split_once(':')?;
    let (minutes, group) = parse_title(title.trim())?;
    let (percent, rest) = value.split_once('%')?;
    let used: f32 = percent.trim().parse().ok().filter(|u: &f32| u.is_finite() && *u >= 0.0)?;
    let rest = rest.trim_start().strip_prefix("used")?;
    let resets_at = rest.split_once("resets").and_then(|(_, when)| parse_reset(when, now));
    Some(Window { group, minutes, used: used.min(100.0), resets_at })
}

/// Window length and model group named by the part before the colon.
fn parse_title(title: &str) -> Option<(u32, String)> {
    if title == "Current session" {
        return Some((SESSION_MINUTES, String::new()));
    }
    let scope = title.strip_prefix("Current week")?.trim();
    if scope.is_empty() {
        return Some((WEEK_MINUTES, String::new()));
    }
    let model = scope.strip_prefix('(')?.strip_suffix(')')?.trim();
    let group = if model.eq_ignore_ascii_case("all models") { "" } else { model.strip_suffix(" only").unwrap_or(model) };
    // Shown and cached, so nothing but a short model name gets through.
    let plain = |c: char| c.is_alphanumeric() || " .-&".contains(c);
    if group.chars().count() > MAX_GROUP || !group.chars().all(plain) {
        return None;
    }
    Some((WEEK_MINUTES, group.to_string()))
}

/// Unix seconds for `Dec 3, 3pm (Zone)`, `Jan 2, 2027, 2:59pm` or `3pm`. The zone named is
/// the system's own, so the time is read in `now`'s zone.
fn parse_reset<Z: TimeZone>(text: &str, now: &DateTime<Z>) -> Option<i64> {
    let text = text.split('(').next()?.to_ascii_lowercase().replace(" am", "am").replace(" pm", "pm");
    let mut words: Vec<&str> =
        text.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty() && *w != "at").collect();
    let time = parse_time(words.pop()?)?;
    let today = now.naive_local().date();
    let at = |date: NaiveDate| now.timezone().from_local_datetime(&date.and_time(time)).earliest().map(|t| t.timestamp());
    match words[..] {
        // A bare time is the next time the clock shows it.
        [] => at(today).filter(|t| *t > now.timestamp()).or_else(|| at(today.succ_opt()?)),
        [month, day] => {
            let (month, day) = (parse_month(month)?, day.parse().ok()?);
            // No year is printed for the current one; the nearest date covers Dec -> Jan.
            (today.year() - 1..=today.year() + 1)
                .filter_map(|year| at(NaiveDate::from_ymd_opt(year, month, day)?))
                .min_by_key(|t| t.abs_diff(now.timestamp()))
        }
        [month, day, year] => at(NaiveDate::from_ymd_opt(year.parse().ok()?, parse_month(month)?, day.parse().ok()?)?),
        _ => None,
    }
}

fn parse_month(word: &str) -> Option<u32> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let start = word.get(..3)?;
    MONTHS.iter().position(|m| *m == start).map(|i| i as u32 + 1)
}

/// `3pm` or `2:59pm`, lower case.
fn parse_time(word: &str) -> Option<NaiveTime> {
    let (clock, pm) = match word.strip_suffix("am") {
        Some(clock) => (clock, false),
        None => (word.strip_suffix("pm")?, true),
    };
    let (hour, minute) = clock.split_once(':').unwrap_or((clock, "0"));
    let hour: u32 = hour.parse().ok().filter(|h| (1..=12).contains(h))?;
    NaiveTime::from_hms_opt(hour % 12 + if pm { 12 } else { 0 }, minute.parse().ok()?, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_short_plain_model_names_are_kept() {
        assert_eq!(parse_title("Current week (Opus)"), Some((WEEK_MINUTES, "Opus".into())));
        assert_eq!(parse_title("Current week (someone@example.com)"), None);
        assert_eq!(parse_title(r"Current week (C:\Users\x)"), None);
        assert_eq!(parse_title(&format!("Current week ({})", "a".repeat(33))), None);
    }
    use chrono::{FixedOffset, NaiveDateTime};

    fn zone() -> FixedOffset {
        FixedOffset::east_opt(8 * 3600).unwrap()
    }

    fn at(text: &str) -> DateTime<FixedOffset> {
        let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap();
        zone().from_local_datetime(&naive).unwrap()
    }

    fn reset(text: &str, now: &str) -> Option<i64> {
        parse_reset(text, &at(now))
    }

    const REPORT: &str = "You are currently using your subscription to power your Claude Code usage

Current session: 17% used · resets Dec 3, 3pm (Asia/Manila)
Current week (all models): 39% used · resets Dec 8, 7am (Asia/Manila)
Current week (Sonnet only): 4% used · resets Dec 8, 6:59am (Asia/Manila)
Current week (Opus): 0% used

What's contributing to your limits usage?
Approximate, based on local sessions on this machine.

Last 24h · 100 requests · 5 sessions
  86% of your usage came from subagent-heavy sessions
Current week (Breakdown): 99% used
";

    #[test]
    fn reads_the_limits_and_nothing_from_the_breakdown() {
        let now = at("2026-12-03 11:00");
        let got = parse(REPORT, &now).unwrap();
        let window = |group: &str, minutes, used, reset: Option<&str>| Window {
            group: group.into(),
            minutes,
            used,
            resets_at: reset.map(|t| at(t).timestamp()),
        };
        assert_eq!(
            got.windows,
            [
                window("", 300, 17.0, Some("2026-12-03 15:00")),
                window("", 10080, 39.0, Some("2026-12-08 07:00")),
                window("Opus", 10080, 0.0, None),
                window("Sonnet", 10080, 4.0, Some("2026-12-08 06:59")),
            ]
        );
        assert_eq!((got.plan, got.fetched_at), (None, now.timestamp()));
        assert_eq!(parse(&REPORT.replace('\n', "\r\n"), &now).unwrap().windows.len(), 4);
    }

    #[test]
    fn the_separator_and_reset_are_optional() {
        let now = at("2026-12-03 11:00");
        let want = Some(at("2026-12-03 15:00").timestamp());
        for separator in ["\u{b7}", "\u{fffd}", "-", "\u{c2}\u{b7}", ""] {
            let line = format!("Current session: 5% used {separator} resets 3pm (Asia/Manila)");
            assert_eq!(parse_line(&line, &now).unwrap().resets_at, want, "{separator:?}");
        }
        let bare = parse_line("Current session: 5% used", &now).unwrap();
        assert_eq!((bare.used, bare.resets_at), (5.0, None));
        let odd = parse_line("Current session: 5% used · resets soon", &now).unwrap();
        assert_eq!((odd.used, odd.resets_at), (5.0, None));
    }

    #[test]
    fn a_missing_percentage_is_not_zero() {
        let now = at("2026-12-03 11:00");
        for line in ["Current session: used", "Current session: % used", "Current session: --% used", "Current session"] {
            assert_eq!(parse_line(line, &now), None, "{line}");
        }
    }

    #[test]
    fn reset_times_are_read_in_local_time() {
        let want = |t: &str| Some(at(t).timestamp());
        let now = "2026-12-03 11:00";
        assert_eq!(reset(" Dec 3, 2:59pm (Asia/Manila)", now), want("2026-12-03 14:59"));
        assert_eq!(reset(" Dec 3 at 3 PM", now), want("2026-12-03 15:00"));
        assert_eq!(reset(" Dec 4, 12am", now), want("2026-12-04 00:00"));
        assert_eq!(reset(" Dec 4, 12:30pm", now), want("2026-12-04 12:30"));
        assert_eq!(reset(" 3pm", now), want("2026-12-03 15:00"));
        assert_eq!(reset(" 2:59am", now), want("2026-12-04 02:59"));
        for bad in ["", " Dec 3", " Smarch 3, 3pm", " Feb 30, 3pm", " 13pm", " 3:75pm", " 15:00"] {
            assert_eq!(reset(bad, now), None, "{bad:?}");
        }
    }

    #[test]
    fn the_year_is_the_nearest_one() {
        let want = |t: &str| Some(at(t).timestamp());
        assert_eq!(reset("Jan 2, 7am", "2026-12-30 11:00"), want("2027-01-02 07:00"));
        assert_eq!(reset("Jan 2, 2027, 7am", "2026-12-30 11:00"), want("2027-01-02 07:00"));
        assert_eq!(reset("Dec 31, 11pm", "2027-01-01 00:10"), want("2026-12-31 23:00"));
        assert_eq!(reset("1am", "2026-12-31 23:00"), want("2027-01-01 01:00"));
    }

    #[test]
    fn reports_without_limits_say_why_without_quoting() {
        let failure = |text: &str| parse(text, &at("2026-12-03 11:00")).unwrap_err();
        let costs = "Total cost:            $0.0000\nTotal duration (API):  0s\n";
        assert_eq!(failure(costs), Failure::NotSignedIn);
        assert_eq!(failure("Not logged in · Please run /login"), Failure::NotSignedIn);
        for text in [
            "You are currently using your subscription to power your Claude Code usage\n",
            "/usage isn't available in this environment.",
            "",
            "someone@example.com C:\\Users\\someone 50%",
        ] {
            let Failure::Error(message) = failure(text) else { panic!("{text:?}") };
            assert!(!message.contains("someone"));
        }
    }

    #[test]
    #[ignore = "runs the installed Claude Code with the signed-in account"]
    fn live_read() {
        println!("{:#?}", fetch());
    }
}
