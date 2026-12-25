//! Pinned and recently opened items among the results: they lead the home page, and a pin
//! stays easy to find while typing.

use super::item::{Action, Item, Mark};
use super::providers::Cx;
use super::store::Pin;
use crate::shell::index;

/// Home page scores: pins above recents, both above anything a provider lists.
const PIN_SCORE: i32 = 3_000_000;
const RECENT_SCORE: i32 = 2_000_000;
/// Recent items listed on the home page.
const RECENT_SHOWN: usize = 5;
/// Lifts a pinned item above others that match about as well, but not above a clearly
/// better match (a word start stays under another item's prefix).
const BOOST: i32 = 1_500;
/// A pin its provider did not return is listed only for a real match of its name
/// (a substring or better), not scattered letters.
const NAME_MATCH: i32 = 3_000;

/// Clipboard text and completions are not stored (pins and recents are kept in a plain
/// file). Windows and processes are short-lived (a pinned window handle or pid would later
/// point at something else), and calculator results are one-offs.
pub fn pinnable(h: &Item) -> bool {
    !matches!(h.action, Action::Paste(_) | Action::SetQuery(_))
        && !matches!(h.provider, "clipboard" | "switcher" | "calc")
        && !h.id.starts_with("perf:proc:")
}

fn stored(p: &Pin, ids: &[&'static str], mark: Mark) -> Item {
    let mut it = Item::new(p.id.clone(), p.title.clone(), p.subtitle.clone(), p.icon.clone(), p.action.clone()).learn();
    it.provider = ids.iter().copied().find(|id| *id == p.provider).unwrap_or("");
    it.mark = mark;
    it
}

/// Adds the home page's pins, then recents, to what the providers listed. A row the
/// provider also lists keeps its other actions and details; it runs what was stored.
pub fn add_home(out: &mut Vec<Item>, cx: &Cx, ids: &[&'static str]) {
    let pins = cx.store.pins.iter().enumerate().map(|(i, p)| stored(p, ids, Mark::Pinned).score(PIN_SCORE - i as i32));
    let recents = cx
        .store
        .recent
        .iter()
        .filter(|p| !cx.store.is_pinned(&p.id) && cx.opts.enabled(&p.provider))
        .take(RECENT_SHOWN)
        .enumerate()
        .map(|(i, p)| stored(p, ids, Mark::Recent).score(RECENT_SCORE - i as i32));
    let mut lead: Vec<Item> = pins.chain(recents).collect();
    for item in &mut lead {
        if let Some(live) = out.iter().find(|l| l.id == item.id) {
            item.subtitle = live.subtitle.clone();
            item.more = live.more.clone();
            item.details = live.details.clone();
        }
    }
    out.extend(lead);
}

/// Marks and lifts pinned results of typed text (or of a scoped start list). Unscoped, a
/// pin whose name matches is listed even when its provider did not return it (a file or
/// bookmark that otherwise needs its prefix).
pub fn lift(out: &mut Vec<Item>, scope: Option<&str>, text: &str, cx: &Cx, ids: &[&'static str]) {
    for pin in &cx.store.pins {
        let mut live = false;
        for item in out.iter_mut().filter(|i| i.id == pin.id) {
            item.mark = Mark::Pinned;
            // A scoped start list keeps its own order.
            if !text.is_empty() {
                item.score = item.score.saturating_add(BOOST);
            }
            live = true;
        }
        if live || scope.is_some() || text.is_empty() {
            continue;
        }
        if let Some(s) = index::score(text, &pin.title).filter(|s| *s >= NAME_MATCH) {
            out.push(stored(pin, ids, Mark::Pinned).score(s + BOOST));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::item::Icon;
    use crate::bar::providers::tests::cx_parts;
    use crate::bar::rank;
    use crate::config::Config;

    const IDS: [&str; 2] = ["apps", "files"];

    fn pin(id: &str, title: &str, provider: &str) -> Pin {
        Pin { id: id.into(), title: title.into(), subtitle: String::new(), icon: Icon::sym("apps"), provider: provider.into(), action: Action::Open(id.into()), app: String::new() }
    }

    fn live(id: &str, score: i32) -> Item {
        Item::new(id, id, "", Icon::sym("apps"), Action::Open(id.into())).score(score)
    }

    fn ids(items: Vec<Item>) -> Vec<(String, Mark)> {
        rank::rank(items, 60).into_iter().map(|i| (i.id, i.mark)).collect()
    }

    fn want(list: &[(&str, Mark)]) -> Vec<(String, Mark)> {
        list.iter().map(|(i, m)| (i.to_string(), *m)).collect()
    }

    #[test]
    fn home_lists_pins_then_recents_then_the_rest() {
        let (mut store, mut opts, ready) = cx_parts();
        store.pins = vec![pin("p1", "One", "apps"), pin("p2", "Two", "apps")];
        store.record_recent(pin("r-old", "Old", "apps"));
        store.record_recent(pin("p1", "One", "apps"));
        store.record_recent(pin("r-off", "Off", "files"));
        store.record_recent(pin("r-new", "New", "apps"));
        opts.set_enabled("files", false);
        let cfg = Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 0, ready: &ready };
        let mut out = vec![live("app", 50), live("r-new", 10)];
        add_home(&mut out, &cx, &IDS);
        assert_eq!(ids(out), want(&[("p1", Mark::Pinned), ("p2", Mark::Pinned), ("r-new", Mark::Recent), ("r-old", Mark::Recent), ("app", Mark::None)]));
    }

    #[test]
    fn home_shows_only_a_few_recents() {
        let (mut store, opts, ready) = cx_parts();
        for i in 0..RECENT_SHOWN + 4 {
            store.record_recent(pin(&format!("r{i}"), "R", "apps"));
        }
        let cfg = Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 0, ready: &ready };
        let mut out = Vec::new();
        add_home(&mut out, &cx, &IDS);
        assert_eq!(out.len(), RECENT_SHOWN);
    }

    #[test]
    fn a_pin_is_found_by_name_without_its_provider() {
        let (mut store, opts, ready) = cx_parts();
        store.pins = vec![pin("files:x", "Quarterly report.xlsx", "files")];
        let cfg = Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 0, ready: &ready };
        let found = |scope: Option<&str>, text: &str| {
            let mut out = Vec::new();
            lift(&mut out, scope, text, &cx, &IDS);
            out.len()
        };
        assert_eq!(found(None, "report"), 1);
        // Scattered letters are not enough, and a scoped search stays in its provider.
        assert_eq!(found(None, "qtx"), 0);
        assert_eq!(found(Some("apps"), "report"), 0);
    }

    #[test]
    fn a_live_pinned_result_is_marked_lifted_and_not_doubled() {
        let (mut store, opts, ready) = cx_parts();
        store.pins = vec![pin("b", "b", "apps")];
        let cfg = Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 0, ready: &ready };
        let mut out = vec![live("a", 6_000), live("b", 5_900), live("c", 8_000)];
        lift(&mut out, None, "b", &cx, &IDS);
        assert_eq!(out.len(), 3);
        assert_eq!(ids(out), want(&[("c", Mark::None), ("b", Mark::Pinned), ("a", Mark::None)]));
    }

    #[test]
    fn throwaway_rows_cannot_be_pinned() {
        let mut calc = live("calc:1", 0);
        calc.provider = "calc";
        assert!(!pinnable(&calc));
        assert!(!pinnable(&Item::new("x", "x", "", Icon::sym("apps"), Action::Paste("t".into()))));
        assert!(pinnable(&live("app", 0)));
    }
}
