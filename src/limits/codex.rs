//! Codex limits, asked from `codex app-server` (newline-delimited JSON-RPC). The tool signs in
//! by itself: SuiDock never reads its files or tokens, and drops the account id in the reply.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};

use super::proc::{self, Session};
use super::{Failure, Fetch, Snapshot, Window};

/// The whole exchange; the app server can take well over ten seconds to answer.
const LIMIT: Duration = Duration::from_secs(45);
const INITIALIZE: i64 = 1;
const READ_LIMITS: i64 = 2;
const FAILED: &str = "Couldn't read Codex limits";
const UNEXPECTED: &str = "Codex sent an unexpected reply";

pub fn find() -> Option<PathBuf> {
    let npm: Vec<PathBuf> = std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("npm")).into_iter().collect();
    proc::find(&["codex.exe", "codex.cmd"], &npm)
}

pub fn fetch() -> Fetch {
    let exe = find().ok_or(Failure::NotInstalled)?;
    let mut session = Session::start(&exe, &["app-server"], LIMIT).map_err(Failure::Error)?;

    let client = json!({ "name": "suidock", "version": env!("CARGO_PKG_VERSION") });
    send(&mut session, json!({ "id": INITIALIZE, "method": "initialize", "params": { "clientInfo": client } }))?;
    wait_for(&mut session, INITIALIZE)?;
    send(&mut session, json!({ "method": "initialized" }))?;
    send(&mut session, json!({ "id": READ_LIMITS, "method": "account/rateLimits/read" }))?;
    let result = wait_for(&mut session, READ_LIMITS)?;
    snapshot(&result, chrono::Utc::now().timestamp())
}

fn send(session: &mut Session, message: Value) -> Result<(), Failure> {
    session.send(&message.to_string()).map_err(Failure::Error)
}

/// Reads until request `id` is answered, passing over everything else.
fn wait_for(session: &mut Session, id: i64) -> Result<Value, Failure> {
    loop {
        let line = session.line().map_err(Failure::Error)?;
        let line = line.ok_or_else(|| Failure::Error("Codex stopped before replying".into()))?;
        if let Some(reply) = reply(&line, id) {
            return reply;
        }
    }
}

/// The answer to request `id` if this line is it. Notifications, the server's own requests
/// (which carry a `method`) and lines that aren't JSON are not.
fn reply(line: &str, id: i64) -> Option<Result<Value, Failure>> {
    let mut message: Value = serde_json::from_str(line).ok()?;
    if message.get("id").and_then(Value::as_i64) != Some(id) || message.get("method").is_some() {
        return None;
    }
    if let Some(error) = message.get("error").filter(|e| !e.is_null()) {
        return Some(Err(failure(error)));
    }
    Some(message.get_mut("result").map(Value::take).ok_or_else(|| Failure::Error(UNEXPECTED.into())))
}

/// Signed out and API-key sign-ins are both refused with "... authentication required ...".
/// The tool's own text is never passed on.
fn failure(error: &Value) -> Failure {
    let message = error.get("message").and_then(Value::as_str).unwrap_or_default();
    if message.to_ascii_lowercase().contains("authentication required") {
        Failure::NotSignedIn
    } else {
        Failure::Error(FAILED.into())
    }
}

/// The result of `account/rateLimits/read`. Either window may be missing, and their lengths
/// depend on the plan.
fn snapshot(result: &Value, now: i64) -> Fetch {
    let limits = result.get("rateLimits").filter(|l| l.is_object()).ok_or_else(|| Failure::Error(UNEXPECTED.into()))?;
    let mut windows: Vec<Window> = ["primary", "secondary"].iter().filter_map(|k| window(limits.get(k)?)).collect();
    if windows.is_empty() {
        return Err(Failure::Waiting("Codex has no usage to show yet. Use Codex, then refresh.".into()));
    }
    // Unknown lengths go last.
    windows.sort_by_key(|w| (w.minutes == 0, w.minutes));
    Ok(Snapshot { plan: limits.get("planType").and_then(Value::as_str).and_then(plan_name), windows, fetched_at: now })
}

/// None without a usage figure: a missing number must not read as nothing used.
fn window(value: &Value) -> Option<Window> {
    let used = value.get("usedPercent")?.as_f64().filter(|u| u.is_finite())?;
    let minutes = value.get("windowDurationMins").and_then(Value::as_u64).and_then(|m| u32::try_from(m).ok());
    Some(Window {
        group: String::new(),
        minutes: minutes.unwrap_or(0),
        used: used.clamp(0.0, 100.0) as f32,
        resets_at: value.get("resetsAt").and_then(Value::as_i64).filter(|t| *t > 0),
    })
}

/// "plus" becomes "Plus". Anything that doesn't look like a plan id is left out.
fn plan_name(id: &str) -> Option<String> {
    let plain = id.len() <= 32 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !plain || id.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let spaced = id.replace(['_', '-'], " ");
    let mut chars = spaced.chars();
    let first = chars.next()?.to_ascii_uppercase();
    Some(std::iter::once(first).chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(limits: Value) -> Fetch {
        snapshot(&json!({ "rateLimits": limits, "accountId": "made-up" }), 1000)
    }

    #[test]
    fn windows_are_ordered_by_length_not_by_slot() {
        let s = read(json!({
            "primary": { "usedPercent": 40, "windowDurationMins": 10080, "resetsAt": 9000 },
            "secondary": { "usedPercent": 12.5, "windowDurationMins": 300, "resetsAt": 5000 },
            "planType": "plus",
        }))
        .unwrap();
        assert_eq!(s.plan.as_deref(), Some("Plus"));
        assert_eq!(s.fetched_at, 1000);
        assert_eq!(s.windows[0], Window { group: String::new(), minutes: 300, used: 12.5, resets_at: Some(5000) });
        assert_eq!((s.windows[1].minutes, s.windows[1].used), (10080, 40.0));
    }

    #[test]
    fn a_single_monthly_window_is_enough() {
        let s = read(json!({ "primary": { "usedPercent": 3, "windowDurationMins": 43200, "resetsAt": null }, "secondary": null })).unwrap();
        assert_eq!(s.windows.len(), 1);
        assert_eq!((s.windows[0].minutes, s.windows[0].resets_at, s.plan), (43200, None, None));
    }

    #[test]
    fn usage_is_clamped_and_never_invented() {
        let s = read(json!({
            "primary": { "usedPercent": 130, "windowDurationMins": null },
            "secondary": { "usedPercent": -4, "windowDurationMins": 300 },
        }))
        .unwrap();
        assert_eq!(s.windows.iter().map(|w| (w.minutes, w.used)).collect::<Vec<_>>(), [(300, 0.0), (0, 100.0)]);
        let s = read(json!({ "primary": { "windowDurationMins": 300 }, "secondary": { "usedPercent": 7 } })).unwrap();
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.windows[0].used, 7.0);
    }

    #[test]
    fn no_usable_window_is_not_a_reading() {
        let none = read(json!({ "primary": { "usedPercent": "50" }, "secondary": null }));
        assert!(matches!(none, Err(Failure::Waiting(_))));
        assert_eq!(snapshot(&json!({}), 0), Err(Failure::Error(UNEXPECTED.into())));
        assert_eq!(read(Value::Null), Err(Failure::Error(UNEXPECTED.into())));
    }

    #[test]
    fn only_the_awaited_answer_is_taken() {
        assert!(reply("not json", 2).is_none());
        assert!(reply(r#"{"method":"some/notification","params":{}}"#, 2).is_none());
        assert!(reply(r#"{"id":1,"result":{}}"#, 2).is_none());
        assert!(reply(r#"{"id":2,"method":"server/request"}"#, 2).is_none());
        assert_eq!(reply(r#"{"id":2,"result":{"a":1}}"#, 2), Some(Ok(json!({ "a": 1 }))));
        assert_eq!(reply(r#"{"id":2}"#, 2), Some(Err(Failure::Error(UNEXPECTED.into()))));
    }

    #[test]
    fn refusals_mean_signed_out_and_other_errors_stay_private() {
        for message in ["codex account authentication required to read rate limits", "chatgpt authentication required to read rate limits"] {
            let line = json!({ "id": 2, "error": { "code": -32600, "message": message } }).to_string();
            assert_eq!(reply(&line, 2), Some(Err(Failure::NotSignedIn)));
        }
        let line = r#"{"id":2,"error":{"code":-32603,"message":"failed at C:\\made\\up"}}"#;
        assert_eq!(reply(line, 2), Some(Err(Failure::Error(FAILED.into()))));
    }

    #[test]
    fn plan_ids_become_names() {
        assert_eq!(plan_name("free").as_deref(), Some("Free"));
        assert_eq!(plan_name("self_serve").as_deref(), Some("Self serve"));
        assert_eq!([plan_name("unknown"), plan_name(""), plan_name("a@b.example")], [None, None, None]);
    }

    #[test]
    #[ignore = "runs the installed Codex"]
    fn live_read() {
        println!("{:#?}", fetch());
    }
}
