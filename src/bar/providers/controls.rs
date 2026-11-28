//! Quick controls: volume and mute, microphone mute, brightness, dark mode, Wi-Fi, Bluetooth,
//! airplane mode, mobile hotspot and the default audio output, through the same sensor code
//! the dock's widgets use. "volume 30", "vol 30" and "brightness 60" set a level.
//!
//! Audio state and the output list are read on a worker each time the bar opens; radio state
//! comes from the radio worker's last snapshot. Every change runs off the UI thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use super::dock::{strong, trigger};
use super::{Cx, Provider};
use crate::bar::item::{Action, Done, Icon, Item};
use crate::bar::query::Query;
use crate::events::{self, Event};
use crate::sensors::audio::{self, Audio, MicMsg, OutDevice};
use crate::sensors::radios::{self, Hotspot};
use crate::widgets::Kind;

const ID: &str = "controls";
/// A typed level ("volume 30") or another first-word command.
const TRIGGER_SCORE: i32 = 9_500;
const VOLUME_WORDS: [&str; 2] = ["volume", "vol"];
const BRIGHT_WORDS: [&str; 2] = ["brightness", "bright"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Volume,
    Brightness,
}

/// "volume 30", "vol 30%", "brightness 60" → (what, Some(level)); "volume" alone → (what, None).
/// None when the first word is not a level word or the rest is not a level from 0 to 100.
pub fn parse_level(text: &str) -> Option<(Level, Option<u8>)> {
    let (what, rest) = if let Some(rest) = trigger(text, &VOLUME_WORDS) {
        (Level::Volume, rest)
    } else {
        (Level::Brightness, trigger(text, &BRIGHT_WORDS)?)
    };
    if rest.is_empty() {
        return Some((what, None));
    }
    let n: u8 = rest.trim_end_matches('%').trim_end().parse().ok()?;
    (n <= 100).then_some((what, Some(n)))
}

/// What the worker read when the bar opened.
#[derive(Clone, Debug, Default)]
struct Snap {
    /// (level 0..1, muted) of the default output.
    volume: Option<(f32, bool)>,
    mic_muted: Option<bool>,
    outputs: Vec<OutDevice>,
    dark: bool,
}

static SNAP: Mutex<Option<Snap>> = Mutex::new(None);
static READING: AtomicBool = AtomicBool::new(false);

fn read_snap() -> Snap {
    audio::mta();
    Snap {
        volume: Audio::new().and_then(|a| a.state()),
        mic_muted: Audio::capture().and_then(|a| a.state()).map(|(_, m)| m),
        outputs: audio::list_outputs(),
        dark: crate::sys::system_dark(),
    }
}

/// Re-reads the snapshot on a worker (one at a time).
fn refresh_snap() {
    if READING.swap(true, Ordering::SeqCst) {
        return;
    }
    let started = std::thread::Builder::new().name("suidock-bar-controls".into()).spawn(|| {
        let s = read_snap();
        if let Ok(mut g) = SNAP.lock() {
            *g = Some(s);
        }
        READING.store(false, Ordering::SeqCst);
    });
    if started.is_err() {
        READING.store(false, Ordering::SeqCst);
    }
}

fn snap() -> Option<Snap> {
    SNAP.lock().ok().and_then(|g| g.clone())
}

fn pct(level: f32) -> u32 {
    (level * 100.0).round() as u32
}

fn on_off(on: bool) -> &'static str {
    if on { "Currently on" } else { "Currently off" }
}

/// Runs `f` with the default output (or microphone) on a worker, then posts its new state the
/// way the widgets expect it (our own changes are not echoed by Windows).
fn with_audio(capture: bool, f: impl FnOnce(&Audio) + Send + 'static) {
    let _ = std::thread::Builder::new().name("suidock-bar-audio".into()).spawn(move || {
        audio::mta();
        let a = if capture { Audio::capture() } else { Audio::new() };
        let Some(a) = a else { return };
        f(&a);
        match a.state() {
            Some((_, muted)) if capture => events::post_data(Kind::Microphone, MicMsg::State { muted }),
            Some((level, muted)) => events::post(Event::Volume { level, muted }),
            None => {}
        }
    });
}

/// A fixed row: id key, title, subtitle, icon, op, and other names it is found by.
struct Row {
    key: String,
    title: String,
    subtitle: String,
    icon: &'static str,
    op: String,
    also: &'static [&'static str],
}

fn row(key: &str, title: &str, subtitle: &str, icon: &'static str, op: &str, also: &'static [&'static str]) -> Row {
    Row { key: key.into(), title: title.into(), subtitle: subtitle.into(), icon, op: op.into(), also }
}

/// On and off rows for one switch, with its current state when known.
fn switch(out: &mut Vec<Row>, key: &str, name: &str, icon: &'static str, on: Option<bool>, also: [&'static [&'static str]; 2]) {
    let sub = on.map_or("Quick control", on_off);
    out.push(row(&format!("{key}:on"), &format!("{name} on"), sub, icon, &format!("{key}:1"), also[0]));
    out.push(row(&format!("{key}:off"), &format!("{name} off"), sub, icon, &format!("{key}:0"), also[1]));
}

fn rows(s: &Option<Snap>) -> Vec<Row> {
    let mut v = Vec::new();
    let vol = s.as_ref().and_then(|s| s.volume);
    let vol_sub = match vol {
        Some((_, true)) => "Currently muted".to_string(),
        Some((l, false)) => format!("Volume {}%", pct(l)),
        None => "Default output".to_string(),
    };
    v.push(row("mute", "Mute", &vol_sub, "volume_off", "mute:1", &["Mute sound", "Mute volume"]));
    v.push(row("unmute", "Unmute", &vol_sub, "volume_up", "mute:0", &["Unmute sound", "Unmute volume"]));
    let mic_sub = match s.as_ref().and_then(|s| s.mic_muted) {
        Some(true) => "Currently muted",
        Some(false) => "Currently on",
        None => "Default microphone",
    };
    v.push(row("mic:mute", "Mute microphone", mic_sub, "mic_off", "mic:1", &["Mute mic"]));
    v.push(row("mic:unmute", "Unmute microphone", mic_sub, "mic", "mic:0", &["Unmute mic"]));
    switch(&mut v, "dark", "Dark mode", "dark_mode", s.as_ref().map(|s| s.dark), [&["Dark theme"], &["Light mode", "Light theme"]]);
    let radio = radios::last();
    let has = |f: fn(&radios::RadioSnap) -> Option<bool>| match &radio {
        Some(r) => f(r).map(Some),
        None => Some(None),
    };
    if let Some(on) = has(|r| r.wifi) {
        switch(&mut v, "wifi", "Wi-Fi", "wifi", on, [&["Wifi on", "Wireless on"], &["Wifi off", "Wireless off"]]);
    }
    if let Some(on) = has(|r| r.bluetooth) {
        switch(&mut v, "bt", "Bluetooth", "bluetooth", on, [&[], &[]]);
    }
    // Airplane mode and the hotspot only toggle, so they need the current state.
    if let Some(r) = radio.as_ref().filter(|r| r.has_radios) {
        switch(&mut v, "airplane", "Airplane mode", "airplanemode_active", Some(r.airplane), [&["Flight mode on"], &["Flight mode off"]]);
    }
    if let Some(on) = radio.as_ref().and_then(|r| match r.hotspot {
        Hotspot::Unavailable => None,
        Hotspot::Off => Some(false),
        Hotspot::On { .. } => Some(true),
    }) {
        switch(&mut v, "hotspot", "Mobile hotspot", "wifi_tethering", Some(on), [&["Hotspot on"], &["Hotspot off"]]);
    }
    for d in s.as_ref().map(|s| s.outputs.as_slice()).unwrap_or_default() {
        let sub = if d.is_default { "Current output" } else { "Sound output device" };
        v.push(row(&format!("out:{}", d.id), &format!("Audio output: {}", d.name), sub, audio::output_icon(d.form_factor), &format!("out:{}", d.id), &[]));
    }
    v
}

/// The row for a typed level word ("volume 30", or "volume" alone as a completion).
fn level_item(what: Level, n: Option<u8>, s: &Option<Snap>) -> Item {
    let (key, name, icon, op, word) = match what {
        Level::Volume => ("volume", "volume", "volume_up", "vol", "volume "),
        Level::Brightness => ("brightness", "brightness", "brightness_6", "bright", "brightness "),
    };
    let now = match (what, s.as_ref().and_then(|s| s.volume)) {
        (Level::Volume, Some((_, true))) => "Currently muted".to_string(),
        (Level::Volume, Some((l, false))) => format!("Currently {}%", pct(l)),
        _ => "Every monitor that supports it".to_string(),
    };
    let item = match n {
        Some(n) => Item::new(format!("{ID}:{key}"), format!("Set {name} to {n}%"), now, Icon::sym(icon), Action::call(ID, &format!("{op}:{n}"))),
        None => Item::new(format!("{ID}:{key}:type"), format!("Set {name}"), format!("Type a level from 0 to 100 · {now}"), Icon::sym(icon), Action::SetQuery(word.into())),
    };
    item.score(TRIGGER_SCORE)
}

#[derive(Default)]
pub struct Controls {
    /// The radio worker was asked for a fresh snapshot during this bar session.
    radios_asked: bool,
}

impl Provider for Controls {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Quick controls"
    }

    fn icon(&self) -> &'static str {
        "tune"
    }

    fn warm(&mut self) {
        self.radios_asked = false;
        refresh_snap();
    }

    fn query(&mut self, q: &Query, _cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope == Some(ID);
        let s = snap();
        if let Some((what, n)) = parse_level(&q.text) {
            out.push(level_item(what, n, &s));
            if n.is_some() {
                return;
            }
        }
        let mut hits: Vec<(i32, Row)> = rows(&s)
            .into_iter()
            .filter_map(|r| {
                let names: Vec<&str> = std::iter::once(r.title.as_str()).chain(r.also.iter().copied()).collect();
                strong(&q.text, scoped, &names).map(|sc| (sc, r))
            })
            .collect();
        if !self.radios_asked && hits.iter().any(|(_, r)| ["wifi", "bt", "airplane", "hotspot"].iter().any(|k| r.key.starts_with(k))) {
            // Starts the radio worker once per bar session (the radio widgets share it).
            self.radios_asked = true;
            radios::start();
        }
        hits.sort_by_key(|h| std::cmp::Reverse(h.0));
        out.extend(hits.into_iter().take(limit).map(|(sc, r)| {
            Item::new(format!("{ID}:{}", r.key), r.title, r.subtitle, Icon::sym(r.icon), Action::call(ID, &r.op)).score(sc).learn()
        }));
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope == Some(ID) {
            self.query(q, cx, limit, out);
        }
    }

    fn act(&mut self, op: &str, _cx: &Cx) -> Done {
        let Some((what, arg)) = op.split_once(':') else { return Done::Close };
        let on = arg == "1";
        match what {
            "vol" => {
                if let Ok(n) = arg.parse::<u8>() {
                    let level = f32::from(n.min(100)) / 100.0;
                    with_audio(false, move |a| {
                        if level > 0.0 {
                            a.set_muted(false);
                        }
                        a.set_level(level);
                    });
                }
            }
            "mute" => with_audio(false, move |a| a.set_muted(on)),
            "mic" => with_audio(true, move |a| a.set_muted(on)),
            "bright" => {
                if let Ok(n) = arg.parse::<u8>() {
                    // Indexes past the last capable monitor are ignored by the worker.
                    let count = crate::sys::monitors().len().max(1);
                    (0..count).for_each(|i| crate::sensors::display::set(i, n));
                }
            }
            "dark" => {
                let _ = std::thread::Builder::new().name("suidock-bar-theme".into()).spawn(move || crate::widgets::controls::system::write_theme(on));
            }
            "wifi" => {
                radios::start();
                radios::set_wifi(on);
            }
            "bt" => {
                radios::start();
                radios::set_bluetooth(on);
            }
            "airplane" => {
                if radios::last().is_some_and(|r| r.airplane != on) {
                    radios::toggle_airplane();
                }
            }
            "hotspot" => {
                let now = radios::last().map(|r| matches!(r.hotspot, Hotspot::On { .. }));
                if now == Some(!on) {
                    radios::toggle_hotspot();
                }
            }
            "out" => audio::set_default_output(arg.to_string()),
            _ => {}
        }
        Done::Close
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_parse() {
        assert_eq!(parse_level("volume 30"), Some((Level::Volume, Some(30))));
        assert_eq!(parse_level("vol 30%"), Some((Level::Volume, Some(30))));
        assert_eq!(parse_level("VOL   0"), Some((Level::Volume, Some(0))));
        assert_eq!(parse_level("brightness 100"), Some((Level::Brightness, Some(100))));
        assert_eq!(parse_level("bright 60 %"), Some((Level::Brightness, Some(60))));
        assert_eq!(parse_level("volume"), Some((Level::Volume, None)));
        assert_eq!(parse_level("volume 101"), None);
        assert_eq!(parse_level("volume -5"), None);
        assert_eq!(parse_level("volume mixer"), None);
        assert_eq!(parse_level("volumes 30"), None);
        assert_eq!(parse_level("30"), None);
    }

    #[test]
    fn rows_without_state_have_unique_keys() {
        let rows = rows(&None);
        assert!(rows.iter().any(|r| r.title == "Mute" && r.op == "mute:1"));
        assert!(rows.iter().any(|r| r.title == "Dark mode off" && r.op == "dark:0"));
        let mut keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
        let n = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), n);
    }

    #[test]
    fn rows_show_state_and_outputs() {
        let s = Some(Snap {
            volume: Some((0.4, false)),
            mic_muted: Some(true),
            outputs: vec![OutDevice { id: "{a}".into(), name: "Speakers".into(), form_factor: 1, is_default: true }],
            dark: true,
        });
        let rows = rows(&s);
        let sub = |t: &str| rows.iter().find(|r| r.title == t).map(|r| r.subtitle.clone());
        assert_eq!(sub("Mute").as_deref(), Some("Volume 40%"));
        assert_eq!(sub("Unmute microphone").as_deref(), Some("Currently muted"));
        assert_eq!(sub("Dark mode on").as_deref(), Some("Currently on"));
        assert_eq!(sub("Audio output: Speakers").as_deref(), Some("Current output"));
        assert_eq!(level_item(Level::Volume, Some(30), &s).title, "Set volume to 30%");
        assert!(level_item(Level::Volume, Some(30), &s).score >= 9_000);
    }
}
