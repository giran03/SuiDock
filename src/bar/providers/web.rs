//! Web search in the user's browser. Nothing is fetched: Enter opens the search URL.

use super::{url_encode, Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;

/// File extensions that look like a domain ("notes.txt") but are not one.
const FILE_EXTENSIONS: [&str; 24] = [
    "txt", "md", "rs", "js", "ts", "py", "json", "toml", "yaml", "yml", "exe", "dll", "ini", "log", "cfg", "png", "jpg", "jpeg", "gif", "pdf", "doc", "docx", "zip", "lnk",
];

#[derive(Default)]
pub struct Web;

impl Provider for Web {
    fn id(&self) -> &'static str {
        "web"
    }

    fn name(&self) -> &'static str {
        "Web search"
    }

    fn icon(&self) -> &'static str {
        "travel_explore"
    }

    fn alias(&self) -> Option<&'static str> {
        Some("??")
    }

    fn query(&mut self, q: &Query, cx: &Cx, _limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope.is_some();
        if let Some(url) = domain_url(&q.text) {
            out.push(open_item(&url).score(if scoped { 9_999 } else { 9_000 }));
        }
        if scoped {
            out.push(search_item(&q.text, cx).score(10_000));
        }
    }

    fn fallback(&self, q: &Query, cx: &Cx) -> Option<Item> {
        (!q.text.is_empty()).then(|| search_item(&q.text, cx))
    }
}

fn search_url(template: &str, text: &str) -> String {
    template.replace("{q}", &url_encode(text))
}

fn search_item(text: &str, cx: &Cx) -> Item {
    let url = search_url(cx.opts.engine.template(), text);
    Item::new("web:search", format!("Search {} for \"{}\"", cx.opts.engine.label(), text), "Web search", Icon::sym("travel_explore"), Action::Open(url.clone()))
        .more("Copy search link", Some("Ctrl+Shift+C"), Action::Copy(url))
}

fn open_item(url: &str) -> Item {
    Item::new(format!("web:open:{url}"), format!("Open {url}"), "Web address", Icon::sym("public"), Action::Open(url.to_string())).more(
        "Copy link",
        Some("Ctrl+Shift+C"),
        Action::Copy(url.to_string()),
    )
}

/// "https://example.org/x" when `text` is a bare domain with an optional path ("github.com/x").
/// Text with a scheme is left to the Open provider.
fn domain_url(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.contains(char::is_whitespace) || t.contains("://") || t.contains('\\') || t.contains('@') {
        return None;
    }
    let host = t.split(['/', '?', '#']).next()?;
    let mut parts = host.split(':');
    let name = parts.next()?;
    let port_ok = parts.next().is_none_or(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    (port_ok && parts.next().is_none() && host_ok(name)).then(|| format!("https://{t}"))
}

fn host_ok(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let Some((tld, rest)) = labels.split_last() else { return false };
    let label_ok = |l: &&str| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    !rest.is_empty()
        && rest.iter().all(label_ok)
        && (2..=24).contains(&tld.len())
        && tld.chars().all(|c| c.is_ascii_alphabetic())
        && !FILE_EXTENSIONS.contains(&tld.to_ascii_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_domains() {
        assert_eq!(domain_url("example.org").as_deref(), Some("https://example.org"));
        assert_eq!(domain_url("github.com/rust-lang/rust").as_deref(), Some("https://github.com/rust-lang/rust"));
        assert_eq!(domain_url("example.org:8080/x").as_deref(), Some("https://example.org:8080/x"));
        assert_eq!(domain_url("sub.example.co.uk?q=1").as_deref(), Some("https://sub.example.co.uk?q=1"));
    }

    #[test]
    fn not_domains() {
        for t in ["notes.txt", "hello world.com", "1.5", "https://a.org", "a@b.org", "C:\\x.dev", "word", "", "-a.org", "a..org", "localhost:8080/x"] {
            assert_eq!(domain_url(t), None, "{t}");
        }
    }

    #[test]
    fn search_urls_are_encoded() {
        assert_eq!(search_url("https://x/?q={q}", "a b&c"), "https://x/?q=a+b%26c");
    }
}
