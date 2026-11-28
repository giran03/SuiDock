//! One-time import from the PowerToys Command Palette, read from its local settings
//! (`%LOCALAPPDATA%\Packages\Microsoft.CommandPalette_8wekyb3d8bbwe\LocalState`):
//! pinned apps, aliases, the command history and a few preferences. Its shortcut is not
//! taken over, since both apps would then fight over it. Reads files only.

use std::collections::BTreeMap;

use serde_json::Value;

use super::opts::{Esc, Opts, Place};

/// Larger files are not Command Palette settings worth reading.
const MAX_FILE: u64 = 2 * 1024 * 1024;
const PACKAGE_DIR: &str = r"Packages\Microsoft.CommandPalette_8wekyb3d8bbwe\LocalState";

/// What an import would change.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// Display names of pinned apps (matched against the app index by name).
    pub apps: Vec<String>,
    /// Pinned items there is no equivalent for.
    pub skipped: usize,
    /// Provider id → alias, only where it differs from SuiDock's default.
    pub aliases: BTreeMap<String, String>,
    pub history: Vec<String>,
    pub opts: Option<OptChanges>,
    /// The Command Palette shortcut, for the summary.
    pub hotkey: Option<String>,
}

#[derive(Debug, Default, PartialEq, Clone)]
pub struct OptChanges {
    pub place: Option<Place>,
    pub esc: Option<Esc>,
    pub keep_query: Option<bool>,
    pub double_click: Option<bool>,
    pub details: Option<bool>,
    pub ignore_fullscreen: Option<bool>,
    /// Provider ids switched off there.
    pub disabled: Vec<String>,
}

impl OptChanges {
    pub fn apply(&self, o: &mut Opts) {
        if let Some(v) = self.place {
            o.place = v;
        }
        if let Some(v) = self.esc {
            o.esc = v;
        }
        if let Some(v) = self.keep_query {
            o.keep_query = v;
        }
        if let Some(v) = self.double_click {
            o.double_click = v;
        }
        if let Some(v) = self.details {
            o.details = v;
        }
        if let Some(v) = self.ignore_fullscreen {
            o.ignore_fullscreen = v;
        }
        for d in &self.disabled {
            o.set_enabled(d, false);
        }
    }
}

/// Command Palette command ids that carry an alias → SuiDock provider ids.
fn provider_for_command(id: &str) -> Option<&'static str> {
    Some(match id {
        "com.microsoft.cmdpal.websearch" => "web",
        "com.microsoft.cmdpal.calculator" => "calc",
        "com.microsoft.indexer.fileSearch" => "files",
        "com.microsoft.cmdpal.shell" => "run",
        "com.microsoft.cmdpal.windowwalker" => "switcher",
        "com.microsoft.cmdpal.registry" => "registry",
        "com.microsoft.cmdpal.windowsSettings" => "settings",
        "com.microsoft.cmdpal.timedate" => "time",
        _ => return None,
    })
}

/// Command Palette provider ids → SuiDock provider ids (for turned-off providers).
fn provider_for_extension(id: &str) -> Option<&'static str> {
    Some(match id {
        "AllApps" => "apps",
        "Windows.Settings" | "com.microsoft.cmdpal.builtin.windowssettings" => "settings",
        "WindowWalker" => "switcher",
        "Calculator" | "com.microsoft.cmdpal.builtin.calculator" => "calc",
        "WebSearch" | "com.microsoft.cmdpal.builtin.websearch" => "web",
        "Run" | "com.microsoft.cmdpal.builtin.run" => "run",
        "System" | "com.microsoft.cmdpal.builtin.system" => "system",
        "Files" => "files",
        "Windows.ClipboardHistory" => "clipboard",
        "Bookmarks" => "bookmarks",
        "Windows.Registry" => "registry",
        "Windows.Services" => "services",
        "WindowsTerminalProfiles" => "terminal",
        "PerformanceMonitor" => "perf",
        "DateTime" | "com.microsoft.cmdpal.builtin.datetime" => "time",
        "com.microsoft.cmdpal.builtin.remotedesktop" => "rdp",
        _ => return None,
    })
}

/// "AIRI_11662829292105845126" → "AIRI": app command ids are the name plus a hash.
fn app_name(command_id: &str) -> Option<String> {
    let (name, hash) = command_id.rsplit_once('_')?;
    (!name.trim().is_empty() && !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_digit())).then(|| name.trim().to_string())
}

fn hotkey_text(h: &Value) -> Option<String> {
    let code = h.get("code")?.as_u64()?;
    let mut parts = Vec::new();
    for (k, label) in [("win", "Win"), ("ctrl", "Ctrl"), ("alt", "Alt"), ("shift", "Shift")] {
        if h.get(k).and_then(Value::as_bool) == Some(true) {
            parts.push(label.to_string());
        }
    }
    parts.push(match code {
        32 => "Space".to_string(),
        c @ 0x30..=0x5A => char::from(c as u8).to_string(),
        c => format!("key {c}"),
    });
    Some(parts.join("+"))
}

/// Reads the two JSON files' contents into a plan. `defaults` are SuiDock's own aliases
/// (provider id → alias), so unchanged ones are left alone.
pub fn plan(settings: &str, state: &str, defaults: &BTreeMap<String, String>) -> Plan {
    let mut p = Plan::default();
    let s: Value = serde_json::from_str(settings.trim_start_matches('\u{feff}')).unwrap_or(Value::Null);
    if let Some(pins) = s.get("PinnedCommands").and_then(Value::as_array) {
        for pin in pins {
            let provider = pin.get("ProviderId").and_then(Value::as_str).unwrap_or("");
            let command = pin.get("CommandId").and_then(Value::as_str).unwrap_or("");
            match (provider, app_name(command)) {
                ("AllApps", Some(name)) if !p.apps.contains(&name) => p.apps.push(name),
                ("AllApps", Some(_)) => {}
                _ => p.skipped += 1,
            }
        }
    }
    if let Some(aliases) = s.get("Aliases").and_then(Value::as_object) {
        for (alias, v) in aliases {
            let Some(pid) = v.get("CommandId").and_then(Value::as_str).and_then(provider_for_command) else { continue };
            if alias.trim().is_empty() || defaults.get(pid).map(String::as_str) == Some(alias.as_str()) {
                continue;
            }
            p.aliases.insert(pid.to_string(), alias.clone());
        }
    }
    let flag = |k: &str| s.get(k).and_then(Value::as_bool);
    let mut o = OptChanges {
        place: s.get("SummonOn").and_then(Value::as_str).map(|v| if v == "ToMouse" { Place::Mouse } else { Place::Widget }),
        esc: s.get("EscapeKeyBehaviorSetting").and_then(Value::as_str).map(|v| if v.starts_with("Clear") { Esc::ClearThenBack } else { Esc::Close }),
        keep_query: flag("KeepPreviousQuery"),
        double_click: flag("SingleClickActivates").map(|single| !single),
        details: flag("ShowAppDetails"),
        ignore_fullscreen: flag("IgnoreShortcutWhenFullscreen"),
        disabled: Vec::new(),
    };
    if let Some(ps) = s.get("ProviderSettings").and_then(Value::as_object) {
        for (id, v) in ps {
            if v.get("IsEnabled").and_then(Value::as_bool) == Some(false) {
                if let Some(pid) = provider_for_extension(id) {
                    if !o.disabled.iter().any(|d| d == pid) {
                        o.disabled.push(pid.to_string());
                    }
                }
            }
        }
    }
    if o != OptChanges::default() {
        p.opts = Some(o);
    }
    p.hotkey = s.get("Hotkey").and_then(hotkey_text);
    let st: Value = serde_json::from_str(state.trim_start_matches('\u{feff}')).unwrap_or(Value::Null);
    if let Some(h) = st.get("RunHistory").and_then(Value::as_array) {
        p.history = h.iter().filter_map(Value::as_str).map(str::trim).filter(|c| !c.is_empty() && c.len() <= 1000).map(str::to_string).take(50).collect();
    }
    p
}

/// The two files' contents, or None when Command Palette was never set up here.
pub fn read_files() -> Option<(String, String)> {
    let dir = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(PACKAGE_DIR);
    let read = |name: &str| {
        let p = dir.join(name);
        let small = std::fs::metadata(&p).is_ok_and(|m| m.len() <= MAX_FILE);
        if small { std::fs::read_to_string(p).ok() } else { None }
    };
    let settings = read("settings.json")?;
    let state = read("state.json").unwrap_or_default();
    Some((settings, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: &str = r##"{
        "Hotkey": {"win": false, "ctrl": false, "alt": true, "shift": false, "code": 32},
        "SingleClickActivates": false, "KeepPreviousQuery": false, "ShowAppDetails": false,
        "IgnoreShortcutWhenFullscreen": false, "SummonOn": "ToMouse",
        "EscapeKeyBehaviorSetting": "ClearSearchFirstThenGoBack",
        "PinnedCommands": [
            {"ProviderId": "AllApps", "CommandId": "Some App_123456"},
            {"ProviderId": "AllApps", "CommandId": "Some App_123456"},
            {"ProviderId": "com.microsoft.cmdpal.builtin.run", "CommandId": "com.microsoft.cmdpal.builtin.shell.fallback"}
        ],
        "ProviderSettings": {"WinGet": {"IsEnabled": false}, "Windows.Registry": {"IsEnabled": false}, "AllApps": {"IsEnabled": true}},
        "Aliases": {
            "=": {"CommandId": "com.microsoft.cmdpal.calculator", "IsDirect": true},
            "#": {"CommandId": "com.microsoft.cmdpal.websearch", "IsDirect": true},
            "x": {"CommandId": "com.example.unknown", "IsDirect": true}
        }
    }"##;

    #[test]
    fn plans_an_import() {
        let mut defaults = BTreeMap::new();
        defaults.insert("calc".to_string(), "=".to_string());
        defaults.insert("web".to_string(), "??".to_string());
        let p = plan(SETTINGS, r#"{"RunHistory": ["cmd.exe", " ", "ping x"]}"#, &defaults);
        assert_eq!(p.apps, ["Some App"]);
        assert_eq!(p.skipped, 1);
        assert_eq!(p.aliases.len(), 1);
        assert_eq!(p.aliases.get("web").map(String::as_str), Some("#"));
        assert_eq!(p.history, ["cmd.exe", "ping x"]);
        assert_eq!(p.hotkey.as_deref(), Some("Alt+Space"));
        let o = p.opts.unwrap();
        assert_eq!(o.place, Some(Place::Mouse));
        assert_eq!(o.double_click, Some(true));
        assert_eq!(o.ignore_fullscreen, Some(false));
        assert_eq!(o.disabled, ["registry"]);
        let mut opts = Opts::default();
        o.apply(&mut opts);
        assert!(opts.double_click && !opts.ignore_fullscreen && !opts.enabled("registry"));
    }

    #[test]
    fn bad_or_empty_input_is_harmless() {
        assert_eq!(plan("not json", "", &BTreeMap::new()), Plan::default());
        assert_eq!(plan("\u{feff}{}", "{}", &BTreeMap::new()), Plan::default());
        assert_eq!(app_name("NoHash"), None);
        assert_eq!(app_name("Name_12a"), None);
        assert_eq!(app_name("A_B_42").as_deref(), Some("A_B"));
    }
}
