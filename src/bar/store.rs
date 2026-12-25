//! Command Bar data in `store/bar.json`: launch counts and times, pinned and recently
//! opened items and the command history. The first load takes the counts the earlier launcher kept in
//! `store/launcher.json` (left in place).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::item::{Action, Icon, Item};

const FILE: &str = "bar.json";
const OLD_FILE: &str = "launcher.json";
pub const MAX_HISTORY: usize = 50;
pub const MAX_PINS: usize = 30;
/// More than the home page shows: pinned ones are skipped there.
pub const MAX_RECENT: usize = 20;
const MAX_USAGE: usize = 2_000;

/// A pinned or recently opened item, kept whole so it shows before its provider has loaded.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Pin {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    pub icon: Icon,
    #[serde(default)]
    pub provider: String,
    pub action: Action,
    /// The app it was pinned as from a menu outside the bar (see `app_pins`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app: String,
}

impl Pin {
    pub fn of(h: &Item) -> Pin {
        Pin { id: h.id.clone(), title: h.title.clone(), subtitle: h.subtitle.clone(), icon: h.icon.clone(), provider: h.provider.to_string(), action: h.action.clone(), app: String::new() }
    }
}

#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
#[serde(default)]
pub struct BarStore {
    /// Launch counts by item id.
    pub usage: HashMap<String, u32>,
    /// Last launch by item id, unix seconds.
    pub last: HashMap<String, i64>,
    pub pins: Vec<Pin>,
    /// Items opened lately, most recent first.
    pub recent: Vec<Pin>,
    /// Command lines run with ">", most recent first.
    pub history: Vec<String>,
    /// True once the one-time Command Palette import ran (or was declined).
    pub imported: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct OldUsage {
    counts: HashMap<String, u32>,
}

impl BarStore {
    fn sanitize(mut self) -> Self {
        self.usage.retain(|k, n| !k.trim().is_empty() && *n > 0);
        if self.usage.len() > MAX_USAGE {
            // Keep the most used.
            let mut v: Vec<(String, u32)> = self.usage.drain().collect();
            v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
            v.truncate(MAX_USAGE);
            self.usage = v.into_iter().collect();
        }
        let usage = &self.usage;
        self.last.retain(|k, _| usage.contains_key(k));
        let mut seen = std::collections::HashSet::new();
        self.pins.retain(|p| !p.id.trim().is_empty() && seen.insert(p.id.clone()));
        self.pins.truncate(MAX_PINS);
        let mut seen = std::collections::HashSet::new();
        self.recent.retain(|p| !p.id.trim().is_empty() && seen.insert(p.id.clone()));
        self.recent.truncate(MAX_RECENT);
        self.history.retain(|h| !h.trim().is_empty());
        let mut seen = std::collections::HashSet::new();
        self.history.retain(|h| seen.insert(h.clone()));
        self.history.truncate(MAX_HISTORY);
        self
    }

    pub fn record_use(&mut self, id: &str, now: i64) {
        *self.usage.entry(id.to_string()).or_insert(0) += 1;
        self.last.insert(id.to_string(), now);
    }

    pub fn record_command(&mut self, cmd: &str) {
        let cmd = cmd.trim();
        if cmd.is_empty() {
            return;
        }
        self.history.retain(|h| h != cmd);
        self.history.insert(0, cmd.to_string());
        self.history.truncate(MAX_HISTORY);
    }

    pub fn record_recent(&mut self, item: Pin) {
        self.recent.retain(|p| p.id != item.id);
        self.recent.insert(0, item);
        self.recent.truncate(MAX_RECENT);
    }

    /// True when it was listed.
    pub fn forget_recent(&mut self, id: &str) -> bool {
        let before = self.recent.len();
        self.recent.retain(|p| p.id != id);
        self.recent.len() != before
    }

    /// Forgets what was opened and run; pins stay.
    pub fn clear_history(&mut self) {
        self.usage.clear();
        self.last.clear();
        self.history.clear();
        self.recent.clear();
    }

    pub fn is_pinned(&self, id: &str) -> bool {
        self.pin_index(id).is_some()
    }

    pub fn pin_index(&self, id: &str) -> Option<usize> {
        self.pins.iter().position(|p| p.id == id)
    }

    /// Moves a pin to position `to` (clamped to the end); true when the order changed.
    pub fn move_pin(&mut self, id: &str, to: usize) -> bool {
        let Some(from) = self.pin_index(id) else { return false };
        let to = to.min(self.pins.len() - 1);
        if from == to {
            return false;
        }
        let pin = self.pins.remove(from);
        self.pins.insert(to, pin);
        true
    }

    /// Pins or unpins; returns true when now pinned.
    pub fn toggle_pin(&mut self, pin: Pin) -> bool {
        if let Some(i) = self.pin_index(&pin.id) {
            self.pins.remove(i);
            return false;
        }
        if self.pins.len() >= MAX_PINS {
            return false;
        }
        self.pins.push(pin);
        true
    }
}

pub fn load() -> BarStore {
    let exists = crate::config::data_dir().join(crate::store::path(FILE)).exists();
    let s = if exists {
        crate::store::load(FILE)
    } else {
        let old: OldUsage = crate::store::load(OLD_FILE);
        BarStore { usage: old.counts, ..Default::default() }
    };
    s.sanitize()
}

/// True when it was written.
pub fn save(s: &BarStore) -> bool {
    crate::store::save(FILE, s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(id: &str) -> Pin {
        Pin { id: id.into(), title: id.into(), subtitle: String::new(), icon: Icon::sym("apps"), provider: "apps".into(), action: Action::Open(id.into()), app: String::new() }
    }

    #[test]
    fn sanitize_drops_blank_zero_and_duplicates() {
        let mut s = BarStore::default();
        s.usage.insert(" ".to_string(), 3);
        s.usage.insert("a".to_string(), 0);
        s.usage.insert("b".to_string(), 2);
        s.last.insert("gone".to_string(), 5);
        s.pins = vec![pin("x"), pin("x"), pin(" ")];
        s.history = vec!["a".into(), "".into(), "a".into()];
        let s = s.sanitize();
        assert_eq!(s.usage.len(), 1);
        assert_eq!(s.usage.get("b"), Some(&2));
        assert!(s.last.is_empty());
        assert_eq!(s.pins.len(), 1);
        assert_eq!(s.history, ["a"]);
    }

    #[test]
    fn old_files_read() {
        let old: OldUsage = serde_json::from_str(r#"{"counts":{"shell:AppsFolder\\x":4}}"#).unwrap();
        assert_eq!(old.counts.get(r"shell:AppsFolder\x"), Some(&4));
        // The M0 bar.json had usage only.
        let s: BarStore = serde_json::from_str(r#"{"usage":{"a":2}}"#).unwrap();
        assert_eq!(s.usage.get("a"), Some(&2));
    }

    #[test]
    fn history_is_most_recent_first_and_unique() {
        let mut s = BarStore::default();
        s.record_command("ping a");
        s.record_command("calc");
        s.record_command(" ping a ");
        assert_eq!(s.history, ["ping a", "calc"]);
    }

    #[test]
    fn pins_toggle_and_round_trip() {
        let mut s = BarStore::default();
        assert!(s.toggle_pin(pin("a")));
        assert!(s.is_pinned("a"));
        let json = serde_json::to_string(&s).unwrap();
        let back: BarStore = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pins, s.pins);
        assert!(!s.toggle_pin(pin("a")));
        assert!(!s.is_pinned("a"));
    }

    #[test]
    fn pins_move_and_clamp() {
        let mut s = BarStore { pins: vec![pin("a"), pin("b"), pin("c")], ..Default::default() };
        let order = |s: &BarStore| s.pins.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
        assert!(s.move_pin("c", 0));
        assert_eq!(order(&s), ["c", "a", "b"]);
        assert!(s.move_pin("c", 99));
        assert_eq!(order(&s), ["a", "b", "c"]);
        assert!(!s.move_pin("a", 0));
        assert!(!s.move_pin("missing", 1));
        assert!(!BarStore::default().move_pin("a", 0));
    }

    #[test]
    fn pinning_stops_when_full() {
        let mut s = BarStore { pins: (0..MAX_PINS).map(|i| pin(&i.to_string())).collect(), ..Default::default() };
        assert!(!s.toggle_pin(pin("extra")));
        assert!(!s.is_pinned("extra"));
        assert!(!s.toggle_pin(pin("0")));
        assert!(s.toggle_pin(pin("extra")));
    }

    #[test]
    fn recent_is_newest_first_unique_and_capped() {
        let mut s = BarStore::default();
        for i in 0..MAX_RECENT + 3 {
            s.record_recent(pin(&i.to_string()));
        }
        s.record_recent(pin("5"));
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!(s.recent[0].id, "5");
        assert_eq!(s.recent.iter().filter(|p| p.id == "5").count(), 1);
        assert!(s.forget_recent("5"));
        assert!(!s.forget_recent("5"));
    }

    #[test]
    fn recent_round_trips_and_clearing_history_keeps_pins() {
        let mut s = BarStore { pins: vec![pin("p")], ..Default::default() };
        s.record_recent(pin("r"));
        s.record_use("r", 5);
        let mut back: BarStore = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        back.recent.push(pin("r"));
        back.recent.push(pin(" "));
        let mut back = back.sanitize();
        assert_eq!(back.recent.len(), 1);
        back.clear_history();
        assert!(back.recent.is_empty() && back.usage.is_empty());
        assert!(back.is_pinned("p"));
        // Files from before recents were kept.
        let old: BarStore = serde_json::from_str(r#"{"pins":[]}"#).unwrap();
        assert!(old.recent.is_empty());
    }
}
