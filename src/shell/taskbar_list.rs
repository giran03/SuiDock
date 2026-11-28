//! App icon badges and progress bars (P2, behind `cfg.app_badges`).
//! Supports explicit progress/count updates plus safe title-based unread counts
//! (e.g. `(3) Discord`, `Slack (12)`, `[5] Mail`), ignoring 4-digit years.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum ProgressState {
    #[default]
    None,
    Indeterminate,
    Normal,
    Error,
    Paused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Badge {
    pub progress: Option<(f32, ProgressState)>,
    pub count: Option<u32>,
}

static EXPLICIT: OnceLock<Mutex<HashMap<isize, Badge>>> = OnceLock::new();

fn map() -> &'static Mutex<HashMap<isize, Badge>> {
    EXPLICIT.get_or_init(|| Mutex::new(HashMap::new()))
}

#[allow(dead_code)]
pub fn set_progress(hwnd: isize, frac: f32, state: ProgressState) {
    let mut m = map().lock().unwrap_or_else(|e| e.into_inner());
    let b = m.entry(hwnd).or_default();
    b.progress = if state == ProgressState::None { None } else { Some((frac.clamp(0.0, 1.0), state)) };
    if b.progress.is_none() && b.count.is_none() {
        m.remove(&hwnd);
    }
}

#[allow(dead_code)]
pub fn set_count(hwnd: isize, count: Option<u32>) {
    let mut m = map().lock().unwrap_or_else(|e| e.into_inner());
    let b = m.entry(hwnd).or_default();
    b.count = count.filter(|&n| n > 0);
    if b.progress.is_none() && b.count.is_none() {
        m.remove(&hwnd);
    }
}

#[allow(dead_code)]
pub fn clear(hwnd: isize) {
    map().lock().unwrap_or_else(|e| e.into_inner()).remove(&hwnd);
}

/// Parses an unread count (`1..=999`) from a window title prefix or suffix like
/// `(3) Discord`, `[12] Slack`, or `Inbox (4)`. Ignores 4-digit years like `(2026)`.
pub fn parse_title_badge(title: &str) -> Option<u32> {
    let t = title.trim();
    if t.is_empty() {
        return None;
    }
    let parse_inner = |s: &str| -> Option<u32> {
        let s = s.trim();
        if s.is_empty() || s.len() > 3 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u32>().ok().filter(|&n| (1..=999).contains(&n))
    };
    if let Some((open, close)) = match t.as_bytes().first() {
        Some(b'(') => Some(('(', ')')),
        Some(b'[') => Some(('[', ']')),
        _ => None,
    } {
        if let Some(end) = t.find(close) {
            if let Some(n) = parse_inner(&t[open.len_utf8()..end]) {
                return Some(n);
            }
        }
    }
    for (open, close) in [('(', ')'), ('[', ']')] {
        if let Some(rest) = t.strip_suffix(close) {
            if let Some(idx) = rest.rfind(open) {
                if let Some(n) = parse_inner(&rest[idx + open.len_utf8()..]) {
                    return Some(n);
                }
            }
        }
    }
    None
}

/// Returns the combined badge (explicit state across `wins`, falling back to title count).
pub fn badge_for(wins: &[isize], title: &str) -> Badge {
    let mut out = Badge::default();
    let m = map().lock().unwrap_or_else(|e| e.into_inner());
    let mut sum = 0u32;
    let mut any_count = false;
    for h in wins {
        if let Some(b) = m.get(h) {
            if let Some((f, s)) = b.progress {
                out.progress = Some(match out.progress {
                    None => (f, s),
                    Some((pf, ps)) => {
                        let prio = |st| match st {
                            ProgressState::Error => 4,
                            ProgressState::Paused => 3,
                            ProgressState::Indeterminate => 2,
                            ProgressState::Normal => 1,
                            ProgressState::None => 0,
                        };
                        if prio(s) >= prio(ps) { (f, s) } else { (pf, ps) }
                    }
                });
            }
            if let Some(c) = b.count {
                sum = sum.saturating_add(c);
                any_count = true;
            }
        }
    }
    drop(m);
    out.count = if any_count { Some(sum.min(999)) } else { parse_title_badge(title) };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prefix_and_suffix_unread_counts() {
        assert_eq!(parse_title_badge("(3) Discord"), Some(3));
        assert_eq!(parse_title_badge("[14] Thunderbird"), Some(14));
        assert_eq!(parse_title_badge("Slack (25)"), Some(25));
        assert_eq!(parse_title_badge("Notes [7]"), Some(7));
        assert_eq!(parse_title_badge("Report (2026)"), None);
        assert_eq!(parse_title_badge("(0) Inbox"), None);
        assert_eq!(parse_title_badge("Plain window"), None);
    }

    #[test]
    fn explicit_badges_merge_and_clear() {
        set_progress(101, 0.4, ProgressState::Normal);
        set_count(101, Some(2));
        set_progress(102, 0.8, ProgressState::Error);
        set_count(102, Some(5));
        let b = badge_for(&[101, 102], "App");
        assert_eq!(b.progress, Some((0.8, ProgressState::Error)));
        assert_eq!(b.count, Some(7));
        clear(101);
        clear(102);
        let b2 = badge_for(&[101, 102], "(4) App");
        assert_eq!(b2.progress, None);
        assert_eq!(b2.count, Some(4));
    }
}
