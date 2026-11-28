//! Bookmarks: named URLs, paths and commands, some with an `{arg}` placeholder ("gh rust-lang/rust").
//! Stored in `bookmarks.json`. The Commands widget's list shows up read-only.

use serde::{Deserialize, Serialize};

use super::{Cx, Provider};
use crate::bar::item::{Action, Done, Icon, Item};
use crate::bar::query::Query;
use crate::shell::index;
use crate::widgets::commands;

const FILE: &str = "bookmarks.json";
const MAX_BOOKMARKS: usize = 300;
const STRONG: i32 = 5_000;
/// Name plus its argument typed out: just under a typed path or URL.
const ARG_SCORE: i32 = 15_000;
const ADD: &str = "add";
const PLACEHOLDER: &str = "{arg}";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
struct Bookmark {
    name: String,
    target: String,
    icon: Option<String>,
}

#[derive(Default)]
pub struct Bookmarks {
    list: Vec<Bookmark>,
    loaded: bool,
}

impl Bookmarks {
    fn ensure_loaded(&mut self) {
        if !self.loaded {
            self.list = sanitize(crate::store::load::<Vec<Bookmark>>(FILE));
            self.loaded = true;
        }
    }
}

impl Provider for Bookmarks {
    fn id(&self) -> &'static str {
        "bookmarks"
    }

    fn name(&self) -> &'static str {
        "Bookmarks"
    }

    fn icon(&self) -> &'static str {
        "bookmarks"
    }

    fn alias(&self) -> Option<&'static str> {
        Some("bm ")
    }

    fn warm(&mut self) {
        self.loaded = false;
        self.ensure_loaded();
    }

    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        self.ensure_loaded();
        let scoped = q.scope.is_some();
        if scoped {
            if let Some((name, target)) = parse_add(&q.text) {
                out.push(add_item(&name, &target));
            }
        }
        let mut found: Vec<Item> = self.list.iter().enumerate().filter_map(|(i, b)| match_bookmark(b, &q.text, scoped, i)).collect();
        for (i, c) in commands::configured(cx.cfg).iter().enumerate() {
            if let Some(s) = index::score(&q.text, &c.name).filter(|s| scoped || *s >= STRONG) {
                found.push(command_item(c, s - 100, i));
            }
        }
        found.sort_by_key(|i| std::cmp::Reverse(i.score));
        found.truncate(limit);
        out.extend(found);
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope.is_none() {
            return;
        }
        self.ensure_loaded();
        out.extend(self.list.iter().enumerate().take(limit).filter_map(|(i, b)| match_bookmark(b, "", true, i)));
        out.extend(commands::configured(cx.cfg).iter().enumerate().take(limit).map(|(i, c)| command_item(c, 3_000 - i as i32, i)));
        let alias = cx.opts.aliases.get("bookmarks").map(String::as_str).unwrap_or("bm ").trim_end();
        out.push(
            Item::new(
                "bookmarks:hint",
                format!("Add one: {alias} {ADD} <name> <url or path>"),
                "Use {arg} in the target for text typed after the name",
                Icon::sym("add"),
                Action::SetQuery(format!("{alias} {ADD} ")),
            )
            .score(1),
        );
    }

    fn act(&mut self, op: &str, _cx: &Cx) -> Done {
        self.ensure_loaded();
        let Some((verb, arg)) = op.split_once(':') else { return Done::Close };
        match verb {
            "add" => {
                let Ok((name, target)) = serde_json::from_str::<(String, String)>(arg) else { return Done::Close };
                add(&mut self.list, &name, &target);
            }
            "delete" => self.list.retain(|b| !b.name.eq_ignore_ascii_case(arg)),
            _ => return Done::Close,
        }
        crate::store::save(FILE, &self.list);
        Done::Refresh
    }
}

/// Drops blank entries and duplicates, trims, and caps the list.
fn sanitize(list: Vec<Bookmark>) -> Vec<Bookmark> {
    let mut out: Vec<Bookmark> = Vec::new();
    for mut b in list {
        b.name = b.name.trim().to_string();
        b.target = b.target.trim().to_string();
        if b.name.is_empty() || b.target.is_empty() || out.iter().any(|o| o.name.eq_ignore_ascii_case(&b.name)) {
            continue;
        }
        out.push(b);
    }
    out.truncate(MAX_BOOKMARKS);
    out
}

/// Adds or replaces (by name, ignoring case).
fn add(list: &mut Vec<Bookmark>, name: &str, target: &str) {
    let (name, target) = (name.trim(), target.trim());
    if name.is_empty() || target.is_empty() {
        return;
    }
    match list.iter().position(|b| b.name.eq_ignore_ascii_case(name)) {
        Some(i) => list[i].target = target.to_string(),
        None if list.len() < MAX_BOOKMARKS => list.push(Bookmark { name: name.into(), target: target.into(), icon: None }),
        None => {}
    }
}

/// "add gh https://github.com/{arg}" gives ("gh", "https://github.com/{arg}").
fn parse_add(text: &str) -> Option<(String, String)> {
    let (word, rest) = text.trim_start().split_once(char::is_whitespace)?;
    if !word.eq_ignore_ascii_case(ADD) {
        return None;
    }
    let (name, target) = rest.trim_start().split_once(char::is_whitespace)?;
    let target = target.trim();
    (!target.is_empty()).then(|| (name.to_string(), target.to_string()))
}

fn add_item(name: &str, target: &str) -> Item {
    let payload = serde_json::to_string(&(name, target)).unwrap_or_default();
    Item::new(
        format!("bookmarks:add:{name}"),
        format!("Add bookmark \"{name}\" \u{2192} {target}"),
        "Bookmark",
        Icon::sym("bookmark_add"),
        Action::call("bookmarks", &format!("add:{payload}")),
    )
    .score(20_000)
}

/// The text after `name` when `text` is "name something" (case-insensitive); None otherwise.
fn split_arg<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let head = text.get(..name.len())?;
    let rest = text.get(name.len()..)?;
    (head.eq_ignore_ascii_case(name) && rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

fn match_bookmark(b: &Bookmark, text: &str, scoped: bool, index: usize) -> Option<Item> {
    let wants_arg = b.target.contains(PLACEHOLDER);
    let by_arg = split_arg(text, &b.name).filter(|a| wants_arg && !a.is_empty());
    let score = match by_arg {
        Some(_) => ARG_SCORE,
        None if text.is_empty() => 6_000 - index.min(1_000) as i32,
        None => index::score(text, &b.name).filter(|s| scoped || *s >= STRONG)?,
    };
    let icon = Icon::sym(b.icon.as_deref().filter(|i| !i.is_empty()).unwrap_or(if is_url(&b.target) { "public" } else { "bookmark" }));
    let (title, subtitle, action) = match (wants_arg, by_arg) {
        (true, Some(arg)) => {
            let target = fill(&b.target, arg);
            let action = to_action(&target);
            (format!("{} {arg}", b.name), target, action)
        }
        (true, None) => (b.name.clone(), b.target.clone(), Action::SetQuery(format!("{} ", b.name))),
        (false, _) => (b.name.clone(), b.target.clone(), to_action(&b.target)),
    };
    let copy = subtitle.clone();
    Some(
        Item::new(format!("bookmarks:{}", b.name.to_lowercase()), title, subtitle, icon, action)
            .score(score)
            .learn()
            .more("Copy target", Some("Ctrl+Shift+C"), Action::Copy(copy))
            .more("Delete bookmark", Some("Ctrl+Delete"), Action::confirm("Delete this bookmark?", Action::call("bookmarks", &format!("delete:{}", b.name)))),
    )
}

fn command_item(c: &commands::Command, score: i32, index: usize) -> Item {
    let (exe, args) = commands::resolve(c);
    let icon = if c.icon.is_empty() { "terminal" } else { c.icon.as_str() };
    Item::new(format!("bookmarks:command:{index}:{}", c.name.to_lowercase()), c.name.clone(), if c.admin { "Command · runs as administrator" } else { "Command" }, Icon::sym(icon), Action::Run { exe, args, admin: c.admin })
        .score(score)
        .learn()
}

// ---- targets ---------------------------------------------------------------------------

/// A web address or other URI (`scheme://`, `mailto:`, `shell:`, `ms-settings:`).
fn is_url(target: &str) -> bool {
    let t = target.trim().to_ascii_lowercase();
    t.contains("://") || ["mailto:", "shell:", "ms-settings:"].iter().any(|p| t.starts_with(p))
}

/// A file or folder: drive path, UNC path, environment variable or home.
fn is_path(target: &str) -> bool {
    let t = target.trim();
    let b = t.as_bytes();
    t.starts_with("\\\\") || t.starts_with('%') || t.starts_with("~\\") || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
}

/// Puts `arg` into every `{arg}`: percent-encoded in URLs (keeping `/`), as typed otherwise.
fn fill(target: &str, arg: &str) -> String {
    let arg = arg.trim();
    if is_url(target) {
        target.replace(PLACEHOLDER, &encode_arg(arg))
    } else {
        // Paths and command lines: no quotes or control characters, so the argument can't
        // break out of a quoted part.
        let arg: String = arg.chars().filter(|c| *c != '"' && !c.is_control()).collect();
        target.replace(PLACEHOLDER, &arg)
    }
}

fn encode_arg(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// URLs and paths open; anything else is a command line (a quoted program path may carry arguments).
fn to_action(target: &str) -> Action {
    let t = target.trim();
    if is_url(t) || is_path(t) {
        return Action::Open(t.to_string());
    }
    let (exe, args) = match t.strip_prefix('"').and_then(|r| r.split_once('"')) {
        Some((exe, rest)) => (exe, rest.trim()),
        None => t.split_once(char::is_whitespace).map(|(e, a)| (e, a.trim())).unwrap_or((t, "")),
    };
    Action::run(exe, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bm(name: &str, target: &str) -> Bookmark {
        Bookmark { name: name.into(), target: target.into(), icon: None }
    }

    #[test]
    fn placeholder_filling() {
        assert_eq!(fill("https://github.com/{arg}", "rust-lang/rust"), "https://github.com/rust-lang/rust");
        assert_eq!(fill("https://x.org/?q={arg}&r={arg}", "a b&c"), "https://x.org/?q=a%20b%26c&r=a%20b%26c");
        assert_eq!(fill(r"C:\notes\{arg}.txt", "todo list"), r"C:\notes\todo list.txt");
        assert_eq!(fill("code {arg}", "my dir"), "code my dir");
    }

    #[test]
    fn split_arg_needs_a_word_boundary() {
        assert_eq!(split_arg("gh rust-lang/rust", "gh"), Some("rust-lang/rust"));
        assert_eq!(split_arg("GH  x", "gh"), Some("x"));
        assert_eq!(split_arg("ghost x", "gh"), None);
        assert_eq!(split_arg("gh", "gh"), None);
        assert_eq!(split_arg("my site a", "my site"), Some("a"));
        assert_eq!(split_arg("\u{e9}", "gh"), None);
    }

    #[test]
    fn targets_become_actions() {
        assert_eq!(to_action("https://a.org"), Action::Open("https://a.org".into()));
        assert_eq!(to_action(r"C:\Program Files\x"), Action::Open(r"C:\Program Files\x".into()));
        assert_eq!(to_action("code ."), Action::run("code", "."));
        assert_eq!(to_action(r#""C:\Program Files\a.exe" -x -y"#), Action::run(r"C:\Program Files\a.exe", "-x -y"));
        assert_eq!(to_action("notepad.exe"), Action::run("notepad.exe", ""));
    }

    #[test]
    fn typed_argument_opens_the_filled_url() {
        let b = bm("gh", "https://github.com/{arg}");
        let it = match_bookmark(&b, "gh rust-lang/rust", false, 0).unwrap();
        assert_eq!(it.action, Action::Open("https://github.com/rust-lang/rust".into()));
        assert_eq!(it.score, ARG_SCORE);
        // Without an argument, Enter asks for one.
        let it = match_bookmark(&b, "gh", false, 0).unwrap();
        assert_eq!(it.action, Action::SetQuery("gh ".into()));
    }

    #[test]
    fn unscoped_needs_a_strong_match() {
        let b = bm("Router", "http://192.168.1.1");
        assert!(match_bookmark(&b, "rout", false, 0).is_some());
        assert!(match_bookmark(&b, "tr", false, 0).is_none());
        assert!(match_bookmark(&b, "tr", true, 0).is_some());
        assert!(match_bookmark(&b, "", true, 0).is_some());
    }

    #[test]
    fn add_parsing() {
        assert_eq!(parse_add("add gh https://github.com/{arg}"), Some(("gh".into(), "https://github.com/{arg}".into())));
        assert_eq!(parse_add("ADD nas \\\\nas\\share"), Some(("nas".into(), "\\\\nas\\share".into())));
        assert_eq!(parse_add("add gh"), None);
        assert_eq!(parse_add("add gh   "), None);
        assert_eq!(parse_add("adder x y"), None);
    }

    #[test]
    fn add_item_round_trips_through_json() {
        let it = add_item("n\"x", "a:b c");
        let Action::Call { op, .. } = it.action else { panic!("not a call") };
        let (verb, json) = op.split_once(':').unwrap();
        assert_eq!(verb, "add");
        assert_eq!(serde_json::from_str::<(String, String)>(json).unwrap(), ("n\"x".to_string(), "a:b c".to_string()));
    }

    #[test]
    fn add_replaces_by_name_and_sanitize_cleans() {
        let mut l = vec![bm("a", "1")];
        add(&mut l, "A", "2");
        add(&mut l, " ", "x");
        add(&mut l, "b", "3");
        assert_eq!(l, vec![bm("a", "2"), bm("b", "3")]);
        let dirty = vec![bm(" a ", " 1 "), bm("A", "2"), bm("", "x"), bm("c", " ")];
        assert_eq!(sanitize(dirty), vec![bm("a", "1")]);
    }

    #[test]
    fn delete_asks_first() {
        let it = match_bookmark(&bm("a", "b"), "", true, 0).unwrap();
        assert!(it.more.iter().any(|m| m.keys == Some("Ctrl+Delete") && matches!(m.action, Action::Confirm { .. })));
    }
}
