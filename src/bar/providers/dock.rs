//! SuiDock itself: open Customize, quit or restart, add and remove widgets, and change the
//! dock's settings (edge, style, theme, size, shape, profile and on/off options). Settings
//! change through `app::update_config`, exactly as the Customize window changes them.

use windows::Win32::UI::WindowsAndMessaging::PostQuitMessage;

use super::{Cx, Provider};
use crate::app;
use crate::bar::item::{Action, Done, Icon, Item};
use crate::bar::query::Query;
use crate::config::{Config, DockMode, Edge, HoverEffect, Profile, Shape, Size, ThemeMode};
use crate::dock::customize::{self, Tab, STYLES};
use crate::shell::index;
use crate::widgets::Kind;

const ID: &str = "dock";

/// Unscoped queries only show matches at least this good (a prefix or word start).
pub(super) const STRONG: i32 = 5_000;

/// Best fuzzy score of `text` against `names`: any match when scoped, otherwise only a strong
/// one of at least two typed characters, so global providers do not flood the results.
pub(super) fn strong(text: &str, scoped: bool, names: &[&str]) -> Option<i32> {
    let best = names.iter().filter_map(|n| index::score(text, n)).max()?;
    (scoped || (best >= STRONG && text.chars().count() >= 2)).then_some(best)
}

/// The rest of `text` (trimmed) when its first word is one of `words`, ignoring case.
pub(super) fn trigger<'a>(text: &'a str, words: &[&str]) -> Option<&'a str> {
    let text = text.trim();
    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    words.iter().any(|w| first.eq_ignore_ascii_case(w)).then(|| rest.trim())
}

const THEMES: [(ThemeMode, &str); 3] = [(ThemeMode::System, "System"), (ThemeMode::Dark, "Dark"), (ThemeMode::Light, "Light")];
const SIZES: [(Size, &str); 3] = [(Size::Small, "Small"), (Size::Medium, "Medium"), (Size::Large, "Large")];
const SHAPES: [(Shape, &str); 3] = [(Shape::Floating, "Floating"), (Shape::Docked, "Docked"), (Shape::Flat, "Flat")];
const PROFILES: [Profile; 4] = [Profile::Default, Profile::Work, Profile::Gaming, Profile::Minimal];

/// An on/off setting: key (in ops and ids), name, icon, getter and setter.
struct Toggle {
    key: &'static str,
    name: &'static str,
    icon: &'static str,
    get: fn(&Config) -> bool,
    set: fn(&mut Config, bool),
}

/// Auto-hide and floating are dock behaviours; turning one off goes back to reserving space,
/// and either ends the minimal dock (as the Behavior row in Customize does).
fn set_mode(c: &mut Config, mode: DockMode, on: bool) {
    c.mode = if on { mode } else { DockMode::Reserved };
    c.minimal = false;
}

/// Magnify is one of the hover effects: switching it off leaves another one in place.
fn set_magnify(c: &mut Config, on: bool) {
    if on {
        c.set_hover(HoverEffect::Magnify);
    } else if c.effective_hover() == HoverEffect::Magnify {
        c.set_hover(HoverEffect::None);
    }
}

const TOGGLES: [Toggle; 10] = [
    Toggle { key: "minimal", name: "Minimal dock", icon: "horizontal_rule", get: |c| c.minimal, set: |c, on| c.minimal = on },
    Toggle {
        key: "autohide",
        name: "Auto-hide",
        icon: "vertical_align_bottom",
        get: |c| !c.minimal && c.mode == DockMode::AutoHide,
        set: |c, on| set_mode(c, DockMode::AutoHide, on),
    },
    Toggle {
        key: "floating",
        name: "Floating dock",
        icon: "picture_in_picture",
        get: |c| !c.minimal && c.mode == DockMode::Floating,
        set: |c, on| set_mode(c, DockMode::Floating, on),
    },
    Toggle {
        key: "magnify",
        name: "Magnify icons",
        icon: "zoom_in",
        get: |c| c.effective_hover() == HoverEffect::Magnify,
        set: set_magnify,
    },
    Toggle { key: "monitors", name: "Dock on every monitor", icon: "desktop_windows", get: |c| c.all_monitors, set: |c, on| c.all_monitors = on },
    Toggle { key: "seconds", name: "Clock seconds", icon: "schedule", get: |c| c.clock_seconds, set: |c, on| c.clock_seconds = on },
    Toggle { key: "24h", name: "24-hour clock", icon: "schedule", get: |c| c.clock_24h, set: |c, on| c.clock_24h = on },
    Toggle { key: "focus", name: "Focus mode", icon: "center_focus_strong", get: |c| c.focus_mode, set: |c, on| c.focus_mode = on },
    Toggle { key: "peek", name: "Desktop peek", icon: "visibility", get: |c| c.desktop_peek, set: |c, on| c.desktop_peek = on },
    Toggle { key: "badges", name: "App badges", icon: "circle_notifications", get: |c| c.app_badges, set: |c, on| c.app_badges = on },
];

/// One candidate row before matching.
struct Entry {
    key: String,
    title: String,
    subtitle: String,
    icon: &'static str,
    action: Action,
    /// Other names it is found by.
    also: &'static [&'static str],
}

impl Entry {
    fn new(key: impl Into<String>, title: impl Into<String>, subtitle: impl Into<String>, icon: &'static str, op: &str) -> Entry {
        Entry { key: key.into(), title: title.into(), subtitle: subtitle.into(), icon, action: Action::call(ID, op), also: &[] }
    }

    fn also(mut self, names: &'static [&'static str]) -> Entry {
        self.also = names;
        self
    }

    fn names(&self) -> Vec<&str> {
        std::iter::once(self.title.as_str()).chain(self.also.iter().copied()).collect()
    }

    fn confirm(mut self, prompt: &str) -> Entry {
        self.action = Action::confirm(prompt, self.action);
        self
    }
}

fn current(on: bool) -> &'static str {
    if on { "SuiDock · current" } else { "SuiDock" }
}

fn state(on: bool) -> &'static str {
    if on { "Currently on" } else { "Currently off" }
}

/// Every row, built from the settings as they are (cheap: a few dozen strings).
fn entries(cfg: &Config) -> Vec<Entry> {
    let mut v = vec![
        Entry::new("customize", "Customize dock", "SuiDock", "tune", "customize").also(&["SuiDock settings"]),
        Entry::new("restart", "Restart SuiDock", "Close it and open it again", "restart_alt", "restart").confirm("Restart SuiDock now?"),
        Entry::new("quit", "Restore Windows taskbar and quit SuiDock", "Close SuiDock and bring the Windows taskbar back", "logout", "quit")
            .confirm("Quit SuiDock and restore the taskbar?")
            .also(&["Quit SuiDock", "Exit SuiDock", "Restore taskbar"]),
    ];
    match cfg.edge {
        Edge::Bottom => v.push(Entry::new("edge", "Move dock to top", "Currently at the bottom", "vertical_align_top", "edge:top")),
        Edge::Top => v.push(Entry::new("edge", "Move dock to bottom", "Currently at the top", "vertical_align_bottom", "edge:bottom")),
    }
    for (i, (s, name)) in STYLES.iter().enumerate() {
        v.push(Entry::new(format!("style:{i}"), format!("Dock style: {name}"), current(cfg.style == *s), "palette", &format!("style:{i}")));
    }
    for (i, (t, name)) in THEMES.iter().enumerate() {
        v.push(Entry::new(format!("theme:{i}"), format!("Theme: {name}"), current(cfg.theme == *t), "contrast", &format!("theme:{i}")));
    }
    for (i, (s, name)) in SIZES.iter().enumerate() {
        let on = cfg.custom_size.is_none() && cfg.size == *s;
        v.push(Entry::new(format!("size:{i}"), format!("Dock size: {name}"), current(on), "aspect_ratio", &format!("size:{i}")));
    }
    for (i, (s, name)) in SHAPES.iter().enumerate() {
        let on = cfg.effective_shape() == *s;
        v.push(Entry::new(format!("shape:{i}"), format!("Dock shape: {name}"), current(on), "rounded_corner", &format!("shape:{i}")));
    }
    for (i, p) in PROFILES.iter().enumerate() {
        v.push(Entry::new(format!("profile:{i}"), format!("Profile: {}", p.name()), current(cfg.profile == *p), "switch_account", &format!("profile:{i}")));
    }
    for t in &TOGGLES {
        let on = (t.get)(cfg);
        for (want, word) in [(true, "on"), (false, "off")] {
            let op = format!("set:{}:{}", t.key, u8::from(want));
            v.push(Entry::new(format!("set:{}:{word}", t.key), format!("{} {word}", t.name), state(on), t.icon, &op));
        }
    }
    for k in Kind::ALL {
        let (op, title, sub) = match customize::zone_of(cfg, k) {
            Some(_) => ("remove", format!("Remove widget: {}", k.name()), "Take it off the dock"),
            None => ("add", format!("Add widget: {}", k.name()), "Put it on the dock"),
        };
        v.push(Entry::new(format!("widget:{}", k.id()), title, sub, customize::widget_icon(k), &format!("{op}:{}", k.id())));
    }
    v
}

/// A settings change for `app::update_config`.
type Change = Box<dyn FnOnce(&mut Config)>;

#[derive(Default)]
pub struct Dock {}

impl Dock {
    /// The settings change an op asks for, or None for an op that is not a setting.
    fn setting(op: &str) -> Option<Change> {
        let (what, arg) = op.split_once(':')?;
        let idx = arg.parse::<usize>().ok();
        let f: Change = match what {
            "edge" => {
                let edge = if arg == "top" { Edge::Top } else { Edge::Bottom };
                Box::new(move |c| c.edge = edge)
            }
            "style" => {
                let s = STYLES.get(idx?)?.0;
                Box::new(move |c| c.style = s)
            }
            "theme" => {
                let t = THEMES.get(idx?)?.0;
                Box::new(move |c| c.theme = t)
            }
            "size" => {
                let s = SIZES.get(idx?)?.0;
                Box::new(move |c| {
                    c.size = s;
                    c.custom_size = None;
                })
            }
            "shape" => {
                let s = SHAPES.get(idx?)?.0;
                Box::new(move |c| customize::set_shape(c, s))
            }
            "profile" => {
                let p = *PROFILES.get(idx?)?;
                Box::new(move |c| c.profile = p)
            }
            "set" => {
                let (key, on) = arg.split_once(':')?;
                let t = TOGGLES.iter().find(|t| t.key == key)?;
                let (set, on) = (t.set, on == "1");
                Box::new(move |c| set(c, on))
            }
            "add" => {
                let k = Kind::from_id(arg)?;
                Box::new(move |c| customize::add_widget(c, k))
            }
            "remove" => {
                let k = Kind::from_id(arg)?;
                Box::new(move |c| customize::remove_widget(c, k))
            }
            _ => return None,
        };
        Some(f)
    }
}

impl Provider for Dock {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "SuiDock"
    }

    fn icon(&self) -> &'static str {
        "dock_to_bottom"
    }

    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope == Some(ID);
        let mut hits: Vec<(i32, Entry)> = entries(cx.cfg).into_iter().filter_map(|e| strong(&q.text, scoped, &e.names()).map(|s| (s, e))).collect();
        hits.sort_by_key(|h| std::cmp::Reverse(h.0));
        out.extend(hits.into_iter().take(limit).map(|(s, e)| {
            Item::new(format!("{ID}:{}", e.key), e.title, e.subtitle, Icon::sym(e.icon), e.action).score(s).learn()
        }));
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope == Some(ID) {
            self.query(q, cx, limit, out);
        }
    }

    fn act(&mut self, op: &str, _cx: &Cx) -> Done {
        match op {
            "customize" => app::defer(|| customize::open(Tab::Appearance)),
            // The taskbar comes back as `main` returns, as with Quit in Customize.
            "quit" => app::defer(|| unsafe { PostQuitMessage(0) }),
            "restart" => app::defer(|| {
                if crate::sys::start_successor() {
                    unsafe { PostQuitMessage(0) }
                }
            }),
            _ => {
                if let Some(f) = Self::setting(op) {
                    app::update_config(f);
                }
            }
        }
        Done::Close
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_needs_the_exact_first_word() {
        assert_eq!(trigger("todo buy milk", &["todo"]), Some("buy milk"));
        assert_eq!(trigger("  TODO   x ", &["todo"]), Some("x"));
        assert_eq!(trigger("todo", &["todo"]), Some(""));
        assert_eq!(trigger("todos", &["todo"]), None);
        assert_eq!(trigger("to do", &["todo"]), None);
    }

    #[test]
    fn strong_only_unless_scoped() {
        assert!(strong("magn", false, &["Magnify icons on"]).is_some());
        assert!(strong("m", false, &["Magnify icons on"]).is_none());
        assert!(strong("mfy", false, &["Magnify icons on"]).is_none());
        assert!(strong("mfy", true, &["Magnify icons on"]).is_some());
        assert_eq!(strong("", true, &["Anything"]), Some(0));
    }

    #[test]
    fn rows_follow_the_settings() {
        let cfg = Config::default();
        let rows = entries(&cfg);
        let title = |k: &str| rows.iter().find(|e| e.key == k).map(|e| e.title.clone());
        assert_eq!(title("edge").as_deref(), Some("Move dock to top"));
        assert_eq!(title("widget:clock").as_deref(), Some("Remove widget: Clock"));
        assert_eq!(title("widget:todos").as_deref(), Some("Add widget: Todos"));
        let mut keys: Vec<&str> = rows.iter().map(|e| e.key.as_str()).collect();
        let n = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), n, "row keys are unique");
    }

    #[test]
    fn ops_change_the_config_like_customize() {
        let apply = |op: &str| {
            let mut c = Config::default();
            Dock::setting(op).expect(op)(&mut c);
            c
        };
        assert_eq!(apply("edge:top").edge, Edge::Top);
        assert_eq!(apply("theme:2").theme, ThemeMode::Light);
        let c = apply("size:0");
        assert_eq!((c.size, c.custom_size), (Size::Small, None));
        assert!(apply("set:minimal:1").minimal);
        assert_eq!(apply("set:autohide:1").mode, DockMode::AutoHide);
        assert_eq!(apply("profile:1").profile, Profile::Work);
        assert!(apply("add:todos").right.contains(&"todos".to_string()));
        assert!(!apply("remove:clock").right.contains(&"clock".to_string()));
        assert!(Dock::setting("style:99").is_none());
        assert!(Dock::setting("add:bogus").is_none());
        assert!(Dock::setting("quit").is_none());
    }

    #[test]
    fn toggles_round_trip() {
        for t in &TOGGLES {
            let mut c = Config::default();
            (t.set)(&mut c, true);
            assert!((t.get)(&c), "{} on", t.key);
            (t.set)(&mut c, false);
            assert!(!(t.get)(&c), "{} off", t.key);
        }
    }
}
