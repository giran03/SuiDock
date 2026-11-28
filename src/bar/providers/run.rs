//! "> command args": runs a command line, with the history of earlier ones. Tab
//! completes a path being typed.

use super::{Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;

/// Above every fuzzy match: what was typed explicitly comes first.
pub const DIRECT_SCORE: i32 = 20_000;
const COMPLETIONS: usize = 6;

pub struct Run;

fn command(cmd: &str, score: i32, subtitle: &str) -> Item {
    let (exe, args) = split_command(cmd);
    Item::new(format!("run:{cmd}"), cmd, subtitle, Icon::sym("terminal"), Action::Run { exe: exe.clone(), args: args.clone(), admin: false })
        .score(score)
        .more("Run as administrator", Some("Ctrl+Enter"), Action::Run { exe: exe.clone(), args: args.clone(), admin: true })
        .more("Run in Command Prompt and keep it open", Some("Ctrl+Shift+Enter"), Action::run("cmd.exe", &format!("/k {cmd}")))
        .more("Run in PowerShell", None, Action::run("powershell.exe", &format!("-NoExit -Command {cmd}")))
        .more("Copy command", Some("Ctrl+Shift+C"), Action::Copy(cmd.to_string()))
}

impl Provider for Run {
    fn id(&self) -> &'static str {
        "run"
    }

    fn name(&self) -> &'static str {
        "Run command"
    }

    fn icon(&self) -> &'static str {
        "terminal"
    }

    fn alias(&self) -> Option<&'static str> {
        Some(">")
    }

    fn global(&self) -> bool {
        false
    }

    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.text.is_empty() {
            return;
        }
        out.push(command(&q.text, DIRECT_SCORE, "Run"));
        for (i, h) in cx.store.history.iter().filter(|h| **h != q.text).enumerate() {
            if let Some(s) = crate::shell::index::score(&q.text, h) {
                out.push(command(h, s - i as i32, "From history"));
            }
        }
        let alias = cx.opts.aliases.get("run").map(String::as_str).unwrap_or(">").trim().to_string();
        for (i, path) in complete(&q.text).into_iter().take(COMPLETIONS).enumerate() {
            let full = replace_last_word(&q.text, &path);
            out.push(
                Item::new(format!("complete:{full}"), path.clone(), "Tab to complete", Icon::sym("folder_open"), Action::SetQuery(format!("{alias} {full}")))
                    .score(DIRECT_SCORE - 1 - i as i32),
            );
        }
        out.truncate(out.len().min(limit.max(1) + COMPLETIONS));
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope.is_none() {
            return;
        }
        out.extend(cx.store.history.iter().take(limit).enumerate().map(|(i, h)| command(h, 1_000 - i as i32, "From history")));
    }
}

/// The last word of `text` when it looks like a path ("C:\Us", ".\src", "%TEMP%\x").
fn last_word(text: &str) -> &str {
    let t = text.trim_end();
    if t.ends_with('"') {
        return "";
    }
    match t.rfind(' ') {
        Some(i) => &t[i + 1..],
        None => t,
    }
    .trim_start_matches('"')
}

fn replace_last_word(text: &str, with: &str) -> String {
    let t = text.trim_end();
    let quoted = if with.contains(' ') { format!("\"{with}\"") } else { with.to_string() };
    match t.rfind(' ') {
        Some(i) => format!("{} {quoted}", &t[..i]),
        None => quoted,
    }
}

/// Entries of the folder in the last word that start with its last segment (up to 50 read).
fn complete(text: &str) -> Vec<String> {
    let word = last_word(text);
    let Some(cut) = word.rfind(['\\', '/']) else { return Vec::new() };
    let (dir, stem) = (&word[..=cut], &word[cut + 1..]);
    // Local paths only: listing a network share (\\server\...) can stall for seconds.
    let looks_like_path = dir.len() >= 2 && (dir.as_bytes()[1] == b':' || dir.starts_with('.'));
    if !looks_like_path {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let stem_l = stem.to_lowercase();
    let mut out: Vec<String> = rd
        .take(500)
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.to_lowercase().starts_with(&stem_l) {
                return None;
            }
            let slash = if e.file_type().map(|t| t.is_dir()).unwrap_or(false) { "\\" } else { "" };
            Some(format!("{dir}{name}{slash}"))
        })
        .collect();
    out.sort_by_key(|s| s.to_lowercase());
    out.truncate(50);
    out
}

/// "app.exe arg1" / "\"C:\\Program Files\\x.exe\" -a" → (exe, args).
pub fn split_command(cmd: &str) -> (String, String) {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (rest[..end].to_string(), rest[end + 1..].trim().to_string());
        }
    }
    match cmd.split_once(char::is_whitespace) {
        Some((a, b)) => (a.to_string(), b.trim().to_string()),
        None => (cmd.to_string(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_split() {
        assert_eq!(split_command("ping 1.1.1.1 -t"), ("ping".into(), "1.1.1.1 -t".into()));
        assert_eq!(split_command("\"C:\\Program Files\\x.exe\" -a b"), ("C:\\Program Files\\x.exe".into(), "-a b".into()));
        assert_eq!(split_command("calc"), ("calc".into(), String::new()));
    }

    #[test]
    fn completion_words() {
        assert_eq!(last_word("notepad C:\\Us"), "C:\\Us");
        assert_eq!(last_word("C:\\Win"), "C:\\Win");
        assert_eq!(replace_last_word("notepad C:\\Us", "C:\\Users\\"), "notepad C:\\Users\\");
        assert_eq!(replace_last_word("C:\\Pro", "C:\\Program Files\\"), "\"C:\\Program Files\\\"");
        assert!(complete("ping example").is_empty());
    }

    #[test]
    fn completes_a_real_folder() {
        let dir = std::env::temp_dir().join("suidock-bar-complete");
        let _ = std::fs::create_dir_all(dir.join("alpha"));
        let _ = std::fs::write(dir.join("albert.txt"), "x");
        let typed = format!("{}\\al", dir.display());
        let got = complete(&typed);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got.iter().any(|g| g.ends_with("alpha\\")));
        assert!(got.iter().any(|g| g.ends_with("albert.txt")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
