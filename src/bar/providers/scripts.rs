//! Script commands: your own commands as small JSON files in `%APPDATA%\SuiDock\commands`,
//! one per file, for example
//! `{ "name": "Deploy site", "command": "pwsh.exe", "args": "-File C:\\tools\\deploy.ps1 {arg}", "icon": "rocket_launch", "admin": false }`.
//! `{arg}` takes the text typed after the command's name ("deploy site staging").
//! It's the local, inspectable alternative to an extension SDK. The folder is re-read when it changes.

use std::path::PathBuf;
use std::time::SystemTime;

use serde::Deserialize;

use super::{Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;

const DIR: &str = "commands";
const MAX_FILES: usize = 100;
const MAX_BYTES: u64 = 16 * 1024;
/// Unscoped results need a strong match.
const MIN_UNSCOPED: i32 = 5_000;

#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Script {
    pub name: String,
    pub command: String,
    pub args: String,
    pub icon: String,
    pub admin: bool,
}

impl Script {
    fn valid(&self) -> bool {
        !self.name.trim().is_empty() && !self.command.trim().is_empty() && self.name.len() <= 80
    }

    fn takes_arg(&self) -> bool {
        self.args.contains("{arg}") || self.command.contains("{arg}")
    }
}

#[derive(Default)]
pub struct Scripts {
    list: Vec<Script>,
    stamp: Option<SystemTime>,
}

fn dir() -> PathBuf {
    crate::config::data_dir().join(DIR)
}

fn load(dir: &std::path::Path) -> Vec<Script> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Script> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
        .filter(|e| e.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES))
        .take(MAX_FILES)
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|b| serde_json::from_slice::<Script>(&b).ok())
        .filter(Script::valid)
        .collect();
    out.sort_by_key(|s| s.name.to_lowercase());
    out
}

/// `{arg}` → `arg` in the command and arguments. Quotes and control characters are dropped
/// from the argument, so it can't break out of a quoted part of the command line.
fn fill(s: &Script, arg: &str) -> (String, String) {
    let arg: String = arg.chars().filter(|c| *c != '"' && !c.is_control()).collect();
    (s.command.replace("{arg}", &arg), s.args.replace("{arg}", &arg))
}

/// The text after the script's name, when the query starts with the full name and a space.
fn arg_after<'a>(name: &str, text: &'a str) -> Option<&'a str> {
    let n = name.len();
    (text.len() > n && text.is_char_boundary(n) && text[..n].eq_ignore_ascii_case(name) && text.as_bytes()[n] == b' ').then(|| text[n + 1..].trim())
}

fn item(s: &Script, arg: &str, score: i32) -> Item {
    let (exe, args) = fill(s, arg);
    let icon = if s.icon.is_empty() { "code" } else { s.icon.as_str() };
    let title = if s.takes_arg() && arg.is_empty() { format!("{} …", s.name) } else { s.name.clone() };
    let id = format!("scripts:{}", s.name.to_lowercase());
    let subtitle = if s.admin { "Script command · runs as administrator" } else { "Script command" };
    let mut it = Item::new(id, title, subtitle, Icon::sym(icon), Action::Run { exe: exe.clone(), args: args.clone(), admin: s.admin })
        .score(score)
        .learn()
        .detail("Runs", format!("{exe} {args}").trim().to_string());
    if !s.admin {
        it = it.more("Run as administrator", Some("Ctrl+Enter"), Action::Run { exe: exe.clone(), args: args.clone(), admin: true });
    }
    if s.takes_arg() && arg.is_empty() {
        it.action = Action::SetQuery(format!("{} ", s.name));
    }
    it.more("Open the script commands folder", None, Action::Open(dir().to_string_lossy().to_string()))
}

impl Scripts {
    fn refresh(&mut self) {
        let d = dir();
        let stamp = std::fs::metadata(&d).and_then(|m| m.modified()).ok();
        if stamp != self.stamp || stamp.is_none() {
            self.list = load(&d);
            self.stamp = stamp;
        }
    }
}

impl Provider for Scripts {
    fn id(&self) -> &'static str {
        "scripts"
    }

    fn name(&self) -> &'static str {
        "Script commands"
    }

    fn icon(&self) -> &'static str {
        "code"
    }

    fn alias(&self) -> Option<&'static str> {
        Some("script ")
    }

    fn warm(&mut self) {
        self.refresh();
    }

    fn query(&mut self, q: &Query, _cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope == Some(self.id());
        for s in &self.list {
            if let Some(arg) = arg_after(&s.name, &q.text).filter(|_| s.takes_arg()) {
                out.push(item(s, arg, 9_500));
                continue;
            }
            if let Some(score) = crate::shell::index::score(&q.text, &s.name).filter(|v| scoped || *v >= MIN_UNSCOPED) {
                out.push(item(s, "", score));
            }
        }
        out.truncate(limit);
    }

    fn home(&mut self, q: &Query, _cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope.is_none() {
            return;
        }
        out.extend(self.list.iter().take(limit).map(|s| item(s, "", 1_000)));
        let folder = dir().to_string_lossy().to_string();
        out.push(Item::new("scripts:folder", "Open the script commands folder", "Add a .json file per command", Icon::sym("folder_open"), Action::Open(folder)).score(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(name: &str, args: &str) -> Script {
        Script { name: name.into(), command: "pwsh.exe".into(), args: args.into(), ..Default::default() }
    }

    #[test]
    fn arguments() {
        let d = s("Deploy site", "-File d.ps1 {arg}");
        assert!(d.takes_arg());
        assert_eq!(arg_after("Deploy site", "deploy site staging"), Some("staging"));
        assert_eq!(arg_after("Deploy site", "deploy sitex"), None);
        assert_eq!(arg_after("Deploy site", "deploy site"), None);
        assert_eq!(fill(&d, "prod").1, "-File d.ps1 prod");
        assert_eq!(fill(&d, "a\" & calc \"\n").1, "-File d.ps1 a & calc ");
        assert_eq!(item(&d, "", 0).action, Action::SetQuery("Deploy site ".into()));
        assert!(matches!(item(&d, "x", 0).action, Action::Run { .. }));
    }

    #[test]
    fn loads_valid_files_only() {
        let dir = std::env::temp_dir().join("suidock-bar-scripts");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.json"), r#"{"name":"Beta","command":"x.exe"}"#).unwrap();
        std::fs::write(dir.join("b.json"), r#"{"name":"Alpha","command":"y.exe","admin":true}"#).unwrap();
        std::fs::write(dir.join("bad.json"), "{ not json").unwrap();
        std::fs::write(dir.join("empty.json"), r#"{"name":"","command":"z.exe"}"#).unwrap();
        std::fs::write(dir.join("note.txt"), r#"{"name":"Txt","command":"t.exe"}"#).unwrap();
        let got: Vec<String> = load(&dir).into_iter().map(|s| s.name).collect();
        assert_eq!(got, ["Alpha", "Beta"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
