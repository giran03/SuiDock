//! Release notes of the running version, from changelogs/v<version>.md (picked by build.rs),
//! shown on the Updates tab.

pub const TEXT: &str = include_str!(concat!(env!("OUT_DIR"), "/changelog.md"));

#[derive(Debug, PartialEq)]
pub enum Block {
    Heading(String),
    Bullet(String),
    Text(String),
}

/// Reads the small Markdown subset the release script writes. The top `#` title is skipped,
/// since the page has its own.
pub fn parse(md: &str) -> Vec<Block> {
    md.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !(l.starts_with("# ") || *l == "#"))
        .map(|l| {
            if let Some(h) = l.strip_prefix("### ").or_else(|| l.strip_prefix("## ")) {
                Block::Heading(plain(h))
            } else if let Some(b) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
                Block::Bullet(plain(b))
            } else {
                Block::Text(plain(l))
            }
        })
        .collect()
}

/// Drops inline Markdown marks the page cannot style.
fn plain(s: &str) -> String {
    without_italics(&s.replace("**", "").replace('`', "")).trim().to_string()
}

/// Removes the asterisks around italic text. One on its own, as in `*.png`, stays: an
/// opening mark starts a word and a closing one ends it.
fn without_italics(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let at = |i: usize| chars.get(i).copied().unwrap_or(' ');
    let opens = |i: usize| (i == 0 || at(i - 1).is_whitespace() || "([\"'".contains(at(i - 1))) && !at(i + 1).is_whitespace() && at(i + 1) != '.';
    let closes = |i: usize| i > 0 && !at(i - 1).is_whitespace() && !at(i + 1).is_alphanumeric();
    let mut drop = vec![false; chars.len()];
    let mut open = None;
    for (i, &ch) in chars.iter().enumerate() {
        if ch != '*' {
            continue;
        }
        match open {
            Some(from) if closes(i) => {
                (drop[from], drop[i]) = (true, true);
                open = None;
            }
            _ if opens(i) => open = Some(i),
            _ => {}
        }
    }
    chars.into_iter().zip(drop).filter_map(|(ch, gone)| (!gone).then_some(ch)).collect()
}

/// Greedy word wrap; `width_of` measures a candidate line.
pub fn wrap(text: &str, max_w: f32, width_of: impl Fn(&str) -> f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
        if !line.is_empty() && width_of(&candidate) > max_w {
            lines.push(std::mem::replace(&mut line, word.to_string()));
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_release_notes() {
        let md = "# SuiDock 0.1.0\n\nReleased 2026-11-27\n\n### Added\n- **Updates** from `GitHub`\n* Dock presets\n\n## Fixed\n- Preview theme\n";
        assert_eq!(
            parse(md),
            vec![
                Block::Text("Released 2026-11-27".into()),
                Block::Heading("Added".into()),
                Block::Bullet("Updates from GitHub".into()),
                Block::Bullet("Dock presets".into()),
                Block::Heading("Fixed".into()),
                Block::Bullet("Preview theme".into()),
            ]
        );
    }

    #[test]
    fn italic_marks_are_dropped_and_lone_asterisks_stay() {
        assert_eq!(plain("In *Customize > Widgets*, pick one"), "In Customize > Widgets, pick one");
        assert_eq!(plain("(*Customize > General*): extras"), "(Customize > General): extras");
        assert_eq!(plain("Copies *.png and *.gif files"), "Copies *.png and *.gif files");
        assert_eq!(plain("2 * 3 * 4"), "2 * 3 * 4");
        assert_eq!(plain("Watches src/*, docs/*"), "Watches src/*, docs/*");
    }

    #[test]
    fn wraps_on_word_boundaries() {
        let w = |s: &str| s.len() as f32;
        assert_eq!(wrap("one two three four", 9.0, w), vec!["one two", "three", "four"]);
        assert_eq!(wrap("averyveryverylongword x", 5.0, w), vec!["averyveryverylongword", "x"]);
        assert!(wrap("   ", 5.0, w).is_empty());
    }

    #[test]
    fn embedded_notes_are_not_empty() {
        assert!(!parse(TEXT).is_empty());
    }
}
