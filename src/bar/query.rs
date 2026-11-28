//! Typed text → a query, scoped to one provider when it starts with that provider's alias.

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    /// The text as typed.
    pub raw: String,
    /// The text without the alias, trimmed.
    pub text: String,
    /// The provider whose alias starts the text.
    pub scope: Option<&'static str>,
}

impl Query {
    /// `aliases` pairs an alias with a provider id. The longest alias that starts the text wins.
    #[cfg(test)]
    pub fn parse<A: AsRef<str>>(raw: &str, aliases: &[(A, &'static str)]) -> Query {
        match split_alias(raw, aliases) {
            Some((id, rest)) => Query { raw: raw.to_string(), text: rest.trim().to_string(), scope: Some(id) },
            None => Query { raw: raw.to_string(), text: raw.trim().to_string(), scope: None },
        }
    }
}

/// The provider whose alias starts `raw` (longest alias wins) and the text after it, with
/// leading spaces dropped but trailing ones kept (the user is still typing).
pub fn split_alias<A: AsRef<str>>(raw: &str, aliases: &[(A, &'static str)]) -> Option<(&'static str, String)> {
    let start = raw.trim_start();
    let (alias, id) = aliases.iter().map(|(a, id)| (a.as_ref(), *id)).filter(|(a, _)| !a.trim().is_empty() && start.starts_with(a)).max_by_key(|(a, _)| a.len())?;
    Some((id, start[alias.len()..].trim_start().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALIASES: [(&str, &str); 3] = [(">", "run"), ("?", "help"), ("??", "web")];

    #[test]
    fn alias_scopes_and_strips() {
        let q = Query::parse("> ping 1.1.1.1", &ALIASES);
        assert_eq!((q.scope, q.text.as_str()), (Some("run"), "ping 1.1.1.1"));
        let q = Query::parse("   >calc  ", &ALIASES);
        assert_eq!((q.scope, q.text.as_str()), (Some("run"), "calc"));
    }

    #[test]
    fn longest_alias_wins() {
        assert_eq!(Query::parse("?? rust", &ALIASES).scope, Some("web"));
        assert_eq!(Query::parse("? rust", &ALIASES).scope, Some("help"));
    }

    #[test]
    fn plain_text_is_unscoped() {
        let q = Query::parse("  notepad ", &ALIASES);
        assert_eq!((q.scope, q.text.as_str(), q.raw.as_str()), (None, "notepad", "  notepad "));
        assert_eq!(Query::parse("   ", &ALIASES).text, "");
        assert_eq!(Query::parse(">", &ALIASES).scope, Some("run"));
        assert_eq!(Query::parse("a > b", &ALIASES).scope, None);
    }

    #[test]
    fn split_keeps_trailing_space() {
        assert_eq!(split_alias(">  ping ", &ALIASES), Some(("run", "ping ".to_string())));
        assert_eq!(split_alias("ping", &ALIASES), None);
        let words = [("file ".to_string(), "files")];
        assert_eq!(split_alias("file", &words), None);
        assert_eq!(split_alias("file rep", &words), Some(("files", "rep".to_string())));
    }
}
