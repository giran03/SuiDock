//! Command Bar settings, kept with the widget's options (`cfg.opt("search")`), so the
//! Command Bar widget and the Customize tab write the same record.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::Config;

pub const KEY: &str = "search";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Hotkey {
    #[default]
    WinAltSpace,
    CtrlAltSpace,
    AltSpace,
    Off,
}

impl Hotkey {
    pub const ALL: [Hotkey; 4] = [Hotkey::WinAltSpace, Hotkey::CtrlAltSpace, Hotkey::AltSpace, Hotkey::Off];

    pub fn label(self) -> &'static str {
        match self {
            Hotkey::WinAltSpace => "Win+Alt+Space",
            Hotkey::CtrlAltSpace => "Ctrl+Alt+Space",
            Hotkey::AltSpace => "Alt+Space",
            Hotkey::Off => "Off",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Place {
    /// Beside the Command Bar widget (the dock's centre when it has none).
    #[default]
    Widget,
    /// Centred on the monitor with the pointer.
    Mouse,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Esc {
    /// Esc clears the text, then leaves the scope or page, then closes.
    #[default]
    ClearThenBack,
    /// Esc always closes.
    Close,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Engine {
    #[default]
    Bing,
    DuckDuckGo,
    Google,
    Startpage,
}

impl Engine {
    pub const ALL: [Engine; 4] = [Engine::Bing, Engine::DuckDuckGo, Engine::Google, Engine::Startpage];

    pub fn label(self) -> &'static str {
        match self {
            Engine::Bing => "Bing",
            Engine::DuckDuckGo => "DuckDuckGo",
            Engine::Google => "Google",
            Engine::Startpage => "Startpage",
        }
    }

    /// `{q}` is replaced by the URL-encoded query.
    pub fn template(self) -> &'static str {
        match self {
            Engine::Bing => "https://www.bing.com/search?q={q}",
            Engine::DuckDuckGo => "https://duckduckgo.com/?q={q}",
            Engine::Google => "https://www.google.com/search?q={q}",
            Engine::Startpage => "https://www.startpage.com/do/search?q={q}",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Opts {
    /// The widget shows a "Search" pill instead of the icon alone.
    pub pill: bool,
    pub hotkey: Hotkey,
    pub place: Place,
    pub esc: Esc,
    /// Reopen with the last text, selected.
    pub keep_query: bool,
    /// Rows open on double-click instead of a single click.
    pub double_click: bool,
    /// Show the details pane beside the list.
    pub details: bool,
    /// The hotkey does nothing while a fullscreen app (a game, a video) is in front.
    pub ignore_fullscreen: bool,
    /// Provider ids turned off.
    pub disabled: Vec<String>,
    /// Provider id → alias, replacing the provider's default.
    pub aliases: BTreeMap<String, String>,
    pub engine: Engine,
    /// Win+Ctrl+Alt+1..9 open the first nine pinned items.
    pub pin_hotkeys: bool,
    /// The Start widget opens the Command Bar instead of the Start menu.
    pub start_opens_bar: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            pill: false,
            hotkey: Hotkey::default(),
            place: Place::default(),
            esc: Esc::default(),
            keep_query: false,
            double_click: false,
            details: false,
            ignore_fullscreen: true,
            disabled: Vec::new(),
            aliases: BTreeMap::new(),
            engine: Engine::default(),
            pin_hotkeys: false,
            start_opens_bar: false,
        }
    }
}

impl Opts {
    pub fn read(cfg: &Config) -> Opts {
        cfg.opt::<Opts>(KEY).sanitized()
    }

    pub fn write(self) {
        crate::app::update_config(move |c| c.set_opt(KEY, &self));
    }

    pub fn sanitized(mut self) -> Opts {
        let mut seen = std::collections::HashSet::new();
        self.disabled.retain(|d| !d.trim().is_empty() && seen.insert(d.clone()));
        let mut used = std::collections::HashSet::new();
        self.aliases.retain(|id, a| {
            let ok = !id.is_empty() && !a.trim().is_empty() && a.chars().count() <= 12 && !a.trim_start().is_empty();
            ok && used.insert(a.clone())
        });
        self
    }

    pub fn enabled(&self, provider: &str) -> bool {
        !self.disabled.iter().any(|d| d == provider)
    }

    pub fn set_enabled(&mut self, provider: &str, on: bool) {
        self.disabled.retain(|d| d != provider);
        if !on {
            self.disabled.push(provider.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_unknown_fields() {
        // An M0 config only had the pill flag.
        let o: Opts = serde_json::from_str(r#"{"pill":true,"later":1}"#).unwrap();
        assert!(o.pill && o.ignore_fullscreen);
        assert_eq!(o.hotkey, Hotkey::WinAltSpace);
    }

    #[test]
    fn sanitize_drops_bad_aliases_and_duplicates() {
        let mut o = Opts { disabled: vec!["calc".into(), "calc".into(), " ".into()], ..Default::default() };
        o.aliases.insert("calc".into(), "=".into());
        o.aliases.insert("time".into(), "=".into());
        o.aliases.insert("web".into(), " ".into());
        let o = o.sanitized();
        assert_eq!(o.disabled, ["calc"]);
        assert_eq!(o.aliases.len(), 1);
        assert!(!o.enabled("calc") && o.enabled("apps"));
    }
}
