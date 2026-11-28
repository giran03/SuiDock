//! Typed paths ("C:\…", "\\server", "%APPDATA%", "~", "shell:") and URLs, opened as they are.
//! URLs go to the default browser; SuiDock itself never fetches anything.

use super::run::DIRECT_SCORE;
use super::{Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;

pub struct Open;

#[derive(Debug, PartialEq)]
enum Target {
    Path(String),
    Url(String),
}

impl Provider for Open {
    fn id(&self) -> &'static str {
        "open"
    }

    fn name(&self) -> &'static str {
        "Paths and links"
    }

    fn icon(&self) -> &'static str {
        "folder_open"
    }

    fn query(&mut self, q: &Query, _cx: &Cx, _limit: usize, out: &mut Vec<Item>) {
        let (target, subtitle, icon) = match detect(&q.text) {
            Some(Target::Path(p)) => (p, "Open", "folder_open"),
            Some(Target::Url(u)) => (u, "Open in browser", "public"),
            None => return,
        };
        let mut it = Item::new(format!("open:{target}"), target.clone(), subtitle, Icon::sym(icon), Action::Open(target.clone()))
            .score(DIRECT_SCORE)
            .more("Copy", Some("Ctrl+Shift+C"), Action::Copy(target.clone()));
        if icon == "folder_open" {
            it = it.more("Show in File Explorer", Some("Ctrl+Shift+E"), Action::Reveal(target.clone()));
        }
        out.push(it);
    }
}

fn detect(text: &str) -> Option<Target> {
    let t = text.trim();
    let lower = t.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(Target::Url(t.to_string()));
    }
    let b = t.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    if drive || t.starts_with(r"\\") || t.starts_with('%') || t.starts_with('~') || lower.starts_with("shell:") {
        return Some(Target::Path(expand(t)));
    }
    None
}

fn expand(t: &str) -> String {
    let t = if let Some(rest) = t.strip_prefix('~') {
        format!("{}{rest}", std::env::var("USERPROFILE").unwrap_or_default())
    } else {
        t.to_string()
    };
    // %NAME% segments from the environment.
    let mut out = String::new();
    let mut parts = t.split('%');
    if let Some(first) = parts.next() {
        out.push_str(first);
    }
    let rest: Vec<&str> = parts.collect();
    let mut i = 0;
    while i < rest.len() {
        if i + 1 < rest.len() || t.ends_with('%') {
            match std::env::var(rest[i]) {
                Ok(v) => out.push_str(&v),
                Err(_) => {
                    out.push('%');
                    out.push_str(rest[i]);
                    out.push('%');
                }
            }
            if let Some(next) = rest.get(i + 1) {
                out.push_str(next);
            }
            i += 2;
        } else {
            out.push('%');
            out.push_str(rest[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_paths_and_urls() {
        assert_eq!(detect("C:\\Windows"), Some(Target::Path("C:\\Windows".into())));
        assert_eq!(detect("https://example.org"), Some(Target::Url("https://example.org".into())));
        assert_eq!(detect("notepad"), None);
        std::env::set_var("SUIDOCK_T", "X");
        assert_eq!(detect("%SUIDOCK_T%\\a"), Some(Target::Path("X\\a".into())));
        assert_eq!(detect("%NOPE_NOT_SET%\\a"), Some(Target::Path("%NOPE_NOT_SET%\\a".into())));
    }
}
