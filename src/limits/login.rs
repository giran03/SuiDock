//! Signing in to Claude from SuiDock, by running Claude Code's own `claude auth login`
//! hidden. The tool opens the browser, finishes the sign-in itself and keeps the token;
//! SuiDock only hands it the code the browser may show. Neither that code nor the sign-in
//! page's address is stored or logged.
//!
//! The sign-in outlives the panel: opening the browser closes it. It ends when the tool does,
//! on Cancel, or after `LIMIT`. If SuiDock quits before that, its job takes the tool with it,
//! and a browser the tool had to start as well.

use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use super::{claude, proc, Provider};
use crate::widgets::Kind;

const ARGS: [&str; 3] = ["auth", "login", "--claudeai"];
const LIMIT: Duration = Duration::from_secs(600);
/// How often Cancel, a pasted code and the tool's end are looked for.
const STEP: Duration = Duration::from_millis(100);
pub const MAX_CODE: usize = 2048;
/// The sites a sign-in page may be on.
const HOSTS: [&str; 4] = ["claude.com", "claude.ai", "platform.claude.com", "console.anthropic.com"];
const FAILED: &str = "Sign-in didn't finish. Try again, or run \"claude\" in a terminal.";

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Stage {
    #[default]
    Idle,
    /// The tool is waiting for the browser; `url` once it has named the sign-in page.
    Waiting { url: Option<String> },
    /// A pasted code is with the tool.
    Checking,
    Failed(String),
}

#[derive(Default)]
struct State {
    stage: Stage,
    /// To the running sign-in; dropping it cancels.
    codes: Option<Sender<String>>,
    /// Tells a sign-in that was cancelled from the one now running.
    generation: u32,
}

fn state() -> MutexGuard<'static, State> {
    static STATE: Mutex<State> = Mutex::new(State { stage: Stage::Idle, codes: None, generation: 0 });
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn stage() -> Stage {
    state().stage.clone()
}

fn changed() {
    crate::events::post_data(Kind::AiLimits, ());
}

/// Starts a sign-in unless one is running.
pub fn start() {
    let (generation, codes) = {
        let mut s = state();
        if s.codes.is_some() {
            return;
        }
        let (tx, rx) = channel();
        s.generation = s.generation.wrapping_add(1);
        s.codes = Some(tx);
        s.stage = Stage::Waiting { url: None };
        (s.generation, rx)
    };
    let spawned = std::thread::Builder::new().name("claude-login".into()).spawn(move || {
        let result = std::panic::catch_unwind(|| run(generation, &codes)).unwrap_or(Err(FAILED.into()));
        finish(generation, result);
    });
    if spawned.is_err() {
        finish(generation, Err(FAILED.into()));
    }
    changed();
}

pub fn cancel() {
    {
        let mut s = state();
        s.generation = s.generation.wrapping_add(1);
        s.codes = None;
        s.stage = Stage::Idle;
    }
    changed();
}

/// The code as the browser shows it, `<code>#<state>`; None for anything else.
pub fn clean_code(text: &str) -> Option<&str> {
    let code = text.trim();
    let (a, b) = code.split_once('#')?;
    let plain = !code.contains(|c: char| c.is_whitespace() || c.is_control());
    (plain && !a.is_empty() && !b.is_empty() && code.len() <= MAX_CODE).then_some(code)
}

/// Hands the tool a pasted code; false when it isn't one, or nothing is waiting for it.
pub fn submit(text: &str) -> bool {
    let Some(code) = clean_code(text) else { return false };
    {
        let mut s = state();
        if s.codes.as_ref().is_none_or(|tx| tx.send(code.to_string()).is_err()) {
            return false;
        }
        s.stage = Stage::Checking;
    }
    changed();
    true
}

/// The sign-in page's address in a line of the tool's output, if it is one of Anthropic's.
fn page(line: &str) -> Option<&str> {
    let url = &line[line.find("https://")?..];
    let url = url.split(|c: char| c.is_whitespace() || c.is_control()).next()?;
    let host = url.strip_prefix("https://")?.split(['/', '?', '#']).next()?;
    HOSTS.contains(&host).then_some(url)
}

fn run(generation: u32, codes: &Receiver<String>) -> Result<bool, String> {
    let exe = claude::find().ok_or("The Claude command-line tool is not installed.")?;
    let session = proc::Session::start(&exe, &ARGS, LIMIT)?;
    drive(session, &exe, codes, |url| {
        let mut s = state();
        if s.generation == generation {
            s.stage = Stage::Waiting { url: Some(url.to_string()) };
            drop(s);
            changed();
        }
    })
}

/// Runs the sign-in to its end. True when signed in, false when cancelled.
fn drive(
    mut session: proc::Session,
    exe: &Path,
    codes: &Receiver<String>,
    mut found: impl FnMut(&str),
) -> Result<bool, String> {
    loop {
        match codes.try_recv() {
            // A tool that has just ended can't be written to; how it ended decides below.
            Ok(code) => drop(session.send(&code)),
            Err(TryRecvError::Disconnected) => {
                session.end_keeping_opened(exe);
                return Ok(false);
            }
            Err(TryRecvError::Empty) => {}
        }
        if let Some(ok) = session.exited() {
            session.end_keeping_opened(exe);
            return if ok { Ok(true) } else { Err(FAILED.into()) };
        }
        if session.overdue() {
            session.end_keeping_opened(exe);
            return Err("Sign-in timed out. Try again.".into());
        }
        match session.line_within(STEP) {
            Some(line) => {
                if let Some(url) = page(&line) {
                    found(url);
                }
            }
            // The output can end before the process does; don't spin until then.
            None => std::thread::sleep(STEP),
        }
    }
}

fn finish(generation: u32, result: Result<bool, String>) {
    let signed_in = matches!(result, Ok(true));
    {
        let mut s = state();
        // Cancelled, maybe by Disconnect: nothing of this sign-in may start a read. Should it
        // have got through anyway, the next scheduled read finds that out.
        if s.generation != generation {
            return;
        }
        s.codes = None;
        s.stage = match result {
            Err(message) => Stage::Failed(message),
            Ok(_) => Stage::Idle,
        };
    }
    if signed_in {
        super::read_again(Provider::Claude);
    }
    changed();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn only_a_whole_code_is_passed_on() {
        assert_eq!(clean_code("  abc_-1#st.ate \r\n"), Some("abc_-1#st.ate"));
        for bad in ["", "abc", "#state", "code#", "a b#c", "a#b\nexit", &format!("a#{}", "b".repeat(MAX_CODE))] {
            assert_eq!(clean_code(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_anthropics_pages_are_opened() {
        let line = "If the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&state=x";
        assert_eq!(page(line), Some("https://claude.com/cai/oauth/authorize?code=true&state=x"));
        for bad in [
            "visit: http://claude.ai/x",
            "visit: https://claude.ai.example.com/x",
            "visit: https://claude.ai@example.com/x",
            "visit: https://example.com/https://claude.ai",
            "Paste code here if prompted > ",
        ] {
            assert_eq!(page(bad), None, "{bad}");
        }
    }

    /// A stand-in for the tool: names a page, reads a code and succeeds only for `good#code`.
    fn fake(name: &str, limit: Duration) -> (proc::Session, PathBuf) {
        let file = std::env::temp_dir().join(format!("suidock-login-{}-{name}.cmd", std::process::id()));
        let script = "@echo off\r\necho visit: https://claude.ai/login\r\nset /p code=\r\n\
                      if \"%code%\"==\"good#code\" exit /b 0\r\nexit /b 1\r\n";
        std::fs::write(&file, script).unwrap();
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("cmd.exe");
        let session = proc::Session::start(&cmd, &["/d", "/c", file.to_str().unwrap()], limit).unwrap();
        (session, cmd)
    }

    /// Answers the fake tool with `code` once it has named its page.
    fn answer(name: &str, code: Option<&str>) -> Result<bool, String> {
        let (session, cmd) = fake(name, Duration::from_secs(20));
        let (tx, rx) = channel();
        let mut tx = Some(tx);
        let mut urls = Vec::new();
        let result = drive(session, &cmd, &rx, |url| {
            urls.push(url.to_string());
            match code {
                Some(code) => tx.as_ref().unwrap().send(code.to_string()).unwrap(),
                None => tx = None,
            }
        });
        assert_eq!(urls, ["https://claude.ai/login"]);
        result
    }

    /// Runs the installed Claude Code up to the point of a rejected code, then up to Cancel.
    /// Only with `CLAUDE_CONFIG_DIR` naming an empty folder, so a real sign-in is out of reach.
    #[test]
    #[ignore = "runs the installed Claude Code; set CLAUDE_CONFIG_DIR to an empty folder"]
    fn live_refusal_and_cancel() {
        assert!(std::env::var_os("CLAUDE_CONFIG_DIR").is_some(), "would sign in the real account");
        let exe = claude::find().expect("Claude Code is installed");
        for code in [Some("made#up"), None] {
            let session = proc::Session::start(&exe, &ARGS, Duration::from_secs(60)).unwrap();
            let (tx, rx) = channel();
            let mut tx = Some(tx);
            let result = drive(session, &exe, &rx, |_| match code {
                Some(code) => tx.as_ref().unwrap().send(code.to_string()).unwrap(),
                None => tx = None,
            });
            assert_eq!(result, if code.is_some() { Err(FAILED.into()) } else { Ok(false) });
        }
    }

    #[test]
    fn the_tool_is_answered_cancelled_and_timed_out() {
        assert_eq!(answer("good", Some("good#code")), Ok(true));
        assert_eq!(answer("bad", Some("bad#code")), Err(FAILED.into()));
        assert_eq!(answer("cancel", None), Ok(false));
        let (session, cmd) = fake("slow", Duration::from_millis(300));
        let (_tx, rx) = channel();
        assert!(drive(session, &cmd, &rx, |_| {}).unwrap_err().contains("timed out"));
    }
}
