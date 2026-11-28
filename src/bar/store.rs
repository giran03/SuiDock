//! Command Bar data in `store/bar.json`: launch counts and times, pinned items and the
//! command history. The first load takes the counts the earlier launcher kept in
//! `store/launcher.json` (left in place).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::item::{Action, Icon};

const FILE: &str = "bar.json";
const OLD_FILE: &str = "launcher.json";
pub const MAX_HISTORY: usize = 50;
pub const MAX_PINS: usize = 30;
const MAX_USAGE: usize = 2_000;

/// A pinned item, kept whole so it shows before its provider has loaded.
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
}

#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
#[serde(default)]
pub struct BarStore {
    /// Launch counts by item id.
    pub usage: HashMap<String, u32>,
    /// Last launch by item id, unix seconds.
    pub last: HashMap<String, i64>,
    pub pins: Vec<Pin>,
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

    pub fn is_pinned(&self, id: &str) -> bool {
        self.pins.iter().any(|p| p.id == id)
    }

    /// Pins or unpins; returns true when now pinned.
    pub fn toggle_pin(&mut self, pin: Pin) -> bool {
        if let Some(i) = self.pins.iter().position(|p| p.id == pin.id) {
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

pub fn save(s: &BarStore) {
    crate::store::save(FILE, s);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(id: &str) -> Pin {
        Pin { id: id.into(), title: id.into(), subtitle: String::new(), icon: Icon::sym("apps"), provider: "apps".into(), action: Action::Open(id.into()) }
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
}
