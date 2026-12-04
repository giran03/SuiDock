//! One Command Bar result, its actions, and what a provider's own action asks for next.
//! Actions are plain data (serde), so pins can store them.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Icon {
    /// A Material Symbol name.
    Symbol(String),
    /// The shell icon of `target` (an app, file or folder), fetched on a worker;
    /// the `fallback` symbol shows until it arrives.
    Shell { target: String, fallback: String },
}

impl Icon {
    pub fn sym(name: &str) -> Icon {
        Icon::Symbol(name.to_string())
    }

    pub fn shell(target: &str, fallback: &str) -> Icon {
        Icon::Shell { target: target.to_string(), fallback: fallback.to_string() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Action {
    /// ShellExecute "open": apps, ms-settings URIs, files, folders and URLs.
    Open(String),
    /// A program with arguments; `admin` asks for elevation (UAC).
    Run { exe: String, args: String, admin: bool },
    /// Opens Explorer with this file or folder selected.
    Reveal(String),
    /// Puts text on the clipboard.
    Copy(String),
    /// Puts text on the clipboard, closes the bar and pastes into the window that was in front.
    Paste(String),
    /// Replaces the typed text (completions). Stays open.
    SetQuery(String),
    /// Opens a nested page of `provider` (registry key, live monitor, list). Stays open.
    Page { provider: String, path: String, title: String },
    /// Hands `op` back to `provider` (`Provider::act`): for anything that needs its state.
    Call { provider: String, op: String },
    /// Asks "prompt" on the row first; Enter again runs `then`.
    Confirm { prompt: String, then: Box<Action> },
}

impl Action {
    pub fn run(exe: &str, args: &str) -> Action {
        Action::Run { exe: exe.to_string(), args: args.to_string(), admin: false }
    }

    pub fn call(provider: &str, op: &str) -> Action {
        Action::Call { provider: provider.to_string(), op: op.to_string() }
    }

    pub fn confirm(prompt: &str, then: Action) -> Action {
        Action::Confirm { prompt: prompt.to_string(), then: Box::new(then) }
    }

    /// Footer verb for Enter.
    pub fn verb(&self) -> &'static str {
        match self {
            Action::Open(_) | Action::Reveal(_) | Action::Page { .. } => "Open",
            Action::Run { admin: true, .. } => "Run as admin",
            Action::Run { .. } => "Run",
            Action::Copy(_) => "Copy",
            Action::Paste(_) => "Paste",
            Action::SetQuery(_) => "Complete",
            Action::Call { .. } | Action::Confirm { .. } => "Select",
        }
    }
}

/// A secondary action in the More list (Ctrl+K). `keys` is its shortcut as shown, one of
/// `bar::SHORTCUTS` (for example "Ctrl+Enter"), and also works without opening the list.
#[derive(Clone, Debug, PartialEq)]
pub struct More {
    pub label: String,
    pub keys: Option<&'static str>,
    pub action: Action,
}

/// Why a row stands out; set by `pinned`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    Pinned,
    /// Listed on the home page because it was opened lately.
    Recent,
}

#[derive(Clone, Debug)]
pub struct Item {
    /// Stable id; launch counts, pins and hotkeys are keyed by it.
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub icon: Icon,
    /// Higher is better. Fuzzy matches are 0..10 000, typed-out targets 20 000.
    pub score: i32,
    /// Count launches of this item for ranking (frecency).
    pub learn: bool,
    pub action: Action,
    pub more: Vec<More>,
    /// Label / value lines for the details pane.
    pub details: Vec<(String, String)>,
    /// Set by `providers::collect`: the provider that made the item.
    pub provider: &'static str,
    pub mark: Mark,
}

impl Item {
    pub fn new(id: impl Into<String>, title: impl Into<String>, subtitle: impl Into<String>, icon: Icon, action: Action) -> Item {
        Item {
            id: id.into(),
            title: title.into(),
            subtitle: subtitle.into(),
            icon,
            score: 0,
            learn: false,
            action,
            more: Vec::new(),
            details: Vec::new(),
            provider: "",
            mark: Mark::None,
        }
    }

    pub fn score(mut self, s: i32) -> Item {
        self.score = s;
        self
    }

    pub fn learn(mut self) -> Item {
        self.learn = true;
        self
    }

    pub fn more(mut self, label: impl Into<String>, keys: Option<&'static str>, action: Action) -> Item {
        self.more.push(More { label: label.into(), keys, action });
        self
    }

    pub fn detail(mut self, label: impl Into<String>, value: impl Into<String>) -> Item {
        self.details.push((label.into(), value.into()));
        self
    }
}

/// What a provider's `act` wants next.
#[derive(Clone, Debug, PartialEq)]
pub enum Done {
    /// The work is done (or deferred): close the bar.
    Close,
    /// Stay open and query again (state changed: a toggle flipped, an item was deleted).
    Refresh,
    /// Run this action next (a confirm step, a paste, a page).
    Then(Action),
}
