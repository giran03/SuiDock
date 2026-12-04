//! Antigravity limits, as the user's own Antigravity CLI reports them: `agy -p "/usage"`,
//! which the tool answers itself without starting a conversation. The quota belongs to the
//! account, so the desktop app's use counts too and nothing of Antigravity has to be running.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::{proc, Failure, Fetch, Snapshot, Window, CLAUDE_GPT, GEMINI};

/// Older versions send `/usage` to a model as a prompt, so they are never asked.
const OLDEST: (u32, u32, u32) = (1, 1, 11);
const VERSION_LIMIT: Duration = Duration::from_secs(20);
const LIMIT: Duration = Duration::from_secs(60);
const ARGS: [&str; 6] = ["-p", "/usage", "--output-format", "json", "--print-timeout", "45s"];
/// Known quota buckets in display order: id, group, window length.
const BUCKETS: [(&str, &str, u32); 4] = [
    ("gemini-5h", GEMINI, 300),
    ("gemini-weekly", GEMINI, 10080),
    ("3p-5h", CLAUDE_GPT, 300),
    ("3p-weekly", CLAUDE_GPT, 10080),
];

pub fn find() -> Option<PathBuf> {
    proc::find(&["agy.exe", "agy.cmd"], &install_folders())
}

pub fn fetch() -> Fetch {
    let exe = find().ok_or(Failure::NotInstalled)?;
    let version = proc::run(&exe, &["--version"], VERSION_LIMIT).map_err(Failure::Error)?;
    if parse_version(&version).is_none_or(|v| v < OLDEST) {
        return Err(Failure::Error("Antigravity CLI is too old for this. Run \"agy update\"".into()));
    }
    let output = proc::run(&exe, &ARGS, LIMIT).map_err(Failure::Error)?;
    parse(&output, super::now())
}

/// Where the installers put Antigravity CLI, in case PATH lacks it.
fn install_folders() -> Vec<PathBuf> {
    [("LOCALAPPDATA", r"agy\bin"), ("USERPROFILE", r".local\bin"), ("APPDATA", "npm")]
        .iter()
        .filter_map(|(var, sub)| Some(PathBuf::from(std::env::var_os(var)?).join(sub)))
        .collect()
}

/// The first `major.minor.patch` word.
fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    text.split_whitespace().find_map(|word| {
        let mut parts = word.trim_start_matches('v').split(['.', '-', '+']).map(|p| p.parse::<u32>().ok());
        Some((parts.next()??, parts.next()??, parts.next()??))
    })
}

/// The report is one JSON object; anything printed before it is skipped.
fn report(output: &str) -> Option<Value> {
    let start = output.find('{')?;
    serde_json::Deserializer::from_str(&output[start..]).into_iter::<Value>().next()?.ok()
}

fn parse(output: &str, now: i64) -> Fetch {
    let found = report(output);
    let groups = found.as_ref().and_then(|r| r.pointer("/command/data/groups")).and_then(Value::as_array);
    let Some(groups) = groups else { return Err(explain(output)) };
    let buckets: Vec<&Value> = groups.iter().filter_map(|g| g.get("buckets")?.as_array()).flatten().collect();
    // Only the known ids are read, so no text of the tool's reaches the screen or the cache.
    let windows: Vec<Window> = BUCKETS
        .iter()
        .filter_map(|(id, group, minutes)| {
            let bucket = buckets.iter().find(|b| b.get("id").and_then(Value::as_str) == Some(id))?;
            window(bucket, group, *minutes)
        })
        .collect();
    if windows.is_empty() {
        return Err(Failure::Waiting("Antigravity reported no usage limits".into()));
    }
    Ok(Snapshot { plan: None, windows, fetched_at: now })
}

/// None for a window that doesn't apply just now, or has no known share.
fn window(bucket: &Value, group: &str, minutes: u32) -> Option<Window> {
    if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let remaining = bucket.get("remaining_fraction")?.as_f64()?.clamp(0.0, 1.0);
    let resets_at = bucket
        .get("reset_time")
        .and_then(Value::as_str)
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.timestamp());
    Some(Window { group: group.to_string(), minutes, used: ((1.0 - remaining) * 100.0) as f32, resets_at })
}

/// Why a read gave no report. Never quotes the output.
fn explain(output: &str) -> Failure {
    let text = output.to_ascii_lowercase();
    let signed_out = ["not signed in", "not logged in", "sign in", "authentication", "unauthenticated"];
    if signed_out.iter().any(|s| text.contains(s)) {
        Failure::NotSignedIn
    } else if text.trim().is_empty() {
        Failure::Error("Antigravity gave no usage report".into())
    } else {
        Failure::Error("Antigravity's usage report wasn't recognised".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPORT: &str = r#"{"status":"SUCCESS","num_turns":0,"command":{"name":"usage","data":{"groups":[
        {"name":"Gemini Models","buckets":[
            {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.1,"reset_time":"1970-01-02T00:00:00Z"},
            {"id":"gemini-5h","window":"5h","remaining_fraction":0.75,"reset_time":"1970-01-01T01:00:00Z"}]},
        {"name":"someone@example.com","buckets":[
            {"id":"3p-weekly","remaining_fraction":0},
            {"id":"3p-5h","disabled":true,"remaining_fraction":1},
            {"id":"other","remaining_fraction":0.5}]}]}}}"#;

    #[test]
    fn reads_known_buckets_shortest_first() {
        let got = parse(&format!("a warning\n{REPORT}\n"), 7).unwrap();
        let rows: Vec<_> = got.windows.iter().map(|w| (w.group.as_str(), w.minutes, w.used.round(), w.resets_at)).collect();
        assert_eq!(
            rows,
            [("Gemini", 300, 25.0, Some(3600)), ("Gemini", 10080, 90.0, Some(86400)), ("Claude & GPT", 10080, 100.0, None)]
        );
        assert_eq!((got.plan, got.fetched_at), (None, 7));
    }

    #[test]
    fn missing_numbers_are_never_zero() {
        let empty = r#"{"command":{"data":{"groups":[{"buckets":[{"id":"gemini-5h"}]}]}}}"#;
        assert!(matches!(parse(empty, 0), Err(Failure::Waiting(_))));
    }

    #[test]
    fn reports_without_limits_say_why_without_quoting() {
        assert_eq!(parse(r#"{"status":"ERROR","error":"You are not signed in"}"#, 0), Err(Failure::NotSignedIn));
        for text in ["", "{", r#"{"status":"SUCCESS","response":"someone@example.com"}"#, "someone@example.com"] {
            let Err(Failure::Error(message)) = parse(text, 0) else { panic!("{text:?}") };
            assert!(!message.contains("someone"));
        }
    }

    #[test]
    fn only_versions_that_answer_usage_themselves_are_asked() {
        assert_eq!(parse_version("1.3.5\n"), Some((1, 3, 5)));
        assert_eq!(parse_version("agy v1.1.11-rc1"), Some((1, 1, 11)));
        assert_eq!(parse_version("unknown"), None);
        assert!(parse_version("1.1.10").unwrap() < OLDEST);
    }

    #[test]
    #[ignore = "runs the installed Antigravity CLI with the signed-in account"]
    fn live_read() {
        println!("{:#?}", fetch());
    }
}
