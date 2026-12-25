//! Bluetooth: the bar icon (connected device, its battery) and the list of paired devices it
//! opens.
//!
//! The radio state comes from `sensors/radios.rs`, the devices from `sensors/bluetooth.rs`.
//! The widget and its panel share one `Shared` (single UI thread). A row opens to what can be
//! done with that device: connect and play sound for audio devices, another name, hiding it,
//! and Windows' Bluetooth settings for the rest. Names and hidden devices are SuiDock's own.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

use super::{icon, open_settings};
use crate::alerts::{self, Alert};
use crate::app;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::bluetooth::{self, Act, ActDone, AudioEnd, AudioMsg, BtMsg, Device, LowWatch, Outcome, Status};
use crate::sensors::radios::{self, RadioMsg, RadioSnap};
use crate::theme::{Tokens, C};
use crate::widgets::{icon_cell, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};

const SETTINGS: &str = "ms-settings:bluetooth";
/// How often the dock reads the devices again, and the open panel.
const BAR_POLL_MS: u32 = 30_000;
const PANEL_POLL_MS: u32 = 5_000;
/// A battery at or under this is low, and at or under the second nearly empty.
const LOW: u8 = 20;
const EMPTY: u8 = 10;
/// The longest name a device can be given.
const NAME_MAX: usize = 40;

/// Which devices can still raise the low battery alert, for every monitor's widget at once.
static LOW_WATCH: Mutex<Option<LowWatch>> = Mutex::new(None);

/// What a left click on the widget does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BtClick {
    /// Opens the list of paired devices.
    #[default]
    Devices,
    /// Switches Bluetooth on or off.
    Toggle,
    /// Opens Windows' Bluetooth settings.
    Settings,
}

impl BtClick {
    pub const ALL: [BtClick; 3] = [BtClick::Devices, BtClick::Toggle, BtClick::Settings];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BtOpts {
    /// The connected device's name beside the icon.
    pub show_label: bool,
    /// Its battery level beside the icon.
    pub show_battery: bool,
    /// A low battery colors the icon.
    pub warn_low: bool,
    pub click: BtClick,
    /// Middle-click switches Bluetooth on or off.
    pub middle_toggle: bool,
    /// The panel lists paired devices that are not connected too.
    pub show_disconnected: bool,
    /// The panel offers the airplane-mode switch.
    pub airplane_button: bool,
    /// A card once when a connected device's battery runs low.
    pub low_alert: bool,
    /// Names given to devices here, by `key`; Windows keeps its own.
    pub names: BTreeMap<String, String>,
    /// Devices left out of the list, by `key`.
    pub hidden: BTreeSet<String>,
}

impl Default for BtOpts {
    fn default() -> Self {
        BtOpts {
            show_label: false,
            show_battery: true,
            warn_low: true,
            click: BtClick::Devices,
            middle_toggle: true,
            show_disconnected: true,
            airplane_button: true,
            low_alert: false,
            names: BTreeMap::new(),
            hidden: BTreeSet::new(),
        }
    }
}

/// What a device's name and hiding are saved under; None for one Windows cannot tell apart.
fn key(d: &Device) -> Option<String> {
    (d.container != 0).then(|| format!("{:032x}", d.container))
}

impl BtOpts {
    fn alias(&self, d: &Device) -> Option<&str> {
        key(d).and_then(|k| self.names.get(&k)).map(|n| n.trim()).filter(|n| !n.is_empty())
    }

    /// The name SuiDock shows for `d`.
    fn name<'a>(&'a self, d: &'a Device) -> &'a str {
        self.alias(d).unwrap_or(&d.name)
    }

    fn is_hidden(&self, d: &Device) -> bool {
        key(d).is_some_and(|k| self.hidden.contains(&k))
    }

    /// Gives `d` another name; an empty one, or its own, goes back to the real name.
    fn rename(&mut self, d: &Device, name: &str) {
        let Some(k) = key(d) else { return };
        let name: String = name.trim().chars().take(NAME_MAX).collect();
        if name.is_empty() || name == d.name {
            self.names.remove(&k);
        } else {
            self.names.insert(k, name);
        }
    }

    fn set_hidden(&mut self, d: &Device, hide: bool) {
        let Some(k) = key(d) else { return };
        if hide {
            self.hidden.insert(k);
        } else {
            self.hidden.remove(&k);
        }
    }
}

/// A button in an open row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Do {
    Connect,
    Disconnect,
    PlayHere,
    Rename,
    RealName,
    Hide,
    Unhide,
    Settings,
    Save,
    Cancel,
}

impl Do {
    fn label(self) -> &'static str {
        match self {
            Do::Connect => "Connect",
            Do::Disconnect => "Disconnect",
            Do::PlayHere => "Play sound here",
            Do::Rename => "Rename",
            Do::RealName => "Use real name",
            Do::Hide => "Hide",
            Do::Unhide => "Show again",
            Do::Settings => "Bluetooth settings",
            Do::Save => "Save",
            Do::Cancel => "Cancel",
        }
    }
}

/// The output `d` could be made to play on: ready, and not the default already.
fn play_target<'a>(d: &Device, ends: &'a [AudioEnd]) -> Option<&'a AudioEnd> {
    let mut own = ends.iter().filter(|e| e.container == d.container && e.render && d.container != 0);
    if own.clone().any(|e| e.default) {
        return None;
    }
    own.find(|e| e.active)
}

/// What can really be done with `d`. Only audio devices, which have sound endpoints, can be
/// connected from here; nothing about the connection is offered while an action runs.
fn actions(d: &Device, opts: &BtOpts, ends: &[AudioEnd], busy: bool) -> Vec<Do> {
    if key(d).is_none() {
        return vec![Do::Settings];
    }
    let mut v = Vec::new();
    let mut own = ends.iter().filter(|e| e.container == d.container).peekable();
    if !busy && own.peek().is_some() {
        v.push(if own.any(|e| e.active) { Do::Disconnect } else { Do::Connect });
        if play_target(d, ends).is_some() {
            v.push(Do::PlayHere);
        }
    }
    v.push(Do::Rename);
    if opts.alias(d).is_some() {
        v.push(Do::RealName);
    }
    v.push(if opts.is_hidden(d) { Do::Unhide } else { Do::Hide });
    v.push(Do::Settings);
    v
}

/// The line under a device's name, and whether it reports a failure.
fn state_line(d: &Device, status: Option<Status>, ends: &[AudioEnd]) -> (&'static str, bool) {
    let plain = (if d.connected { "Connected" } else { "Paired" }, false);
    let Some(Status { act, outcome }) = status else { return plain };
    let Some(outcome) = outcome else {
        return match act {
            Act::Connect => ("Connecting\u{2026}", false),
            Act::Disconnect => ("Disconnecting\u{2026}", false),
            Act::PlayHere => ("Switching sound\u{2026}", false),
        };
    };
    // A failure is old news once the device got there anyway.
    if outcome == Outcome::Done || bluetooth::reached(act, ends, d.container) {
        return plain;
    }
    let text = match (act, outcome) {
        (_, Outcome::NoAnswer) => "Windows did not answer. Try again",
        (Act::PlayHere, _) => "Could not switch the sound",
        (_, Outcome::Refused) => "Not possible here. Use Bluetooth settings",
        (Act::Connect, _) => "Could not connect. Is it on and nearby?",
        (Act::Disconnect, _) => "Could not disconnect",
    };
    (text, true)
}

#[derive(Default)]
struct Shared {
    devices: Vec<Device>,
    /// Sound endpoints, read only while the panel is open.
    audio: Vec<AudioEnd>,
    /// The list has been read at least once.
    read: bool,
    radio: Option<RadioSnap>,
}

impl Shared {
    fn on(&self) -> bool {
        self.radio.as_ref().is_some_and(|s| s.bluetooth == Some(true))
    }

    fn airplane(&self) -> bool {
        self.radio.as_ref().is_some_and(|s| s.airplane)
    }

    fn connected(&self) -> impl Iterator<Item = &Device> {
        let on = self.on();
        self.devices.iter().filter(move |d| on && d.connected)
    }

    /// The connected device the bar speaks for: the one with the least battery, else the first.
    fn featured(&self) -> Option<&Device> {
        self.connected().filter(|d| d.battery.is_some()).min_by_key(|d| d.battery).or_else(|| self.connected().next())
    }
}

type Sh = Rc<RefCell<Shared>>;

/// The icon for a Windows device category such as "Audio.Headphone".
fn device_icon(category: &str) -> &'static str {
    let c = category.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| c.contains(w));
    if has(&["headset", "headphone"]) {
        "headphones"
    } else if has(&["speaker", "audio"]) {
        "speaker"
    } else if has(&["mouse"]) {
        "mouse"
    } else if has(&["keyboard"]) {
        "keyboard"
    } else if has(&["gaming", "gamepad", "joystick"]) {
        "sports_esports"
    } else if has(&["phone"]) {
        "smartphone"
    } else if has(&["computer"]) {
        "computer"
    } else if has(&["watch", "wearable"]) {
        "watch"
    } else {
        "bluetooth"
    }
}

fn battery_color(level: u8, t: &Tokens) -> Option<C> {
    if level <= EMPTY {
        Some(t.danger)
    } else {
        (level <= LOW).then_some(t.warn)
    }
}

fn describe(name: &str, battery: Option<u8>) -> String {
    match battery {
        Some(b) => format!("{name} · {b}%"),
        None => name.to_string(),
    }
}

/// Raises the card for each device whose battery just ran low. The levels are followed either
/// way, so switching the setting on does not report old news.
fn watch_battery(devices: &[Device], opts: &BtOpts) {
    let Ok(mut watch) = LOW_WATCH.lock() else { return };
    for d in watch.get_or_insert_with(Default::default).update(devices) {
        if !opts.low_alert || opts.is_hidden(d) {
            continue;
        }
        alerts::show(Alert {
            key: format!("bt-low-{}", d.container),
            icon: device_icon(&d.category),
            title: format!("{}: battery low", opts.name(d)),
            message: format!("{}% left", d.battery.unwrap_or_default()),
            sound: true,
            stays: false,
            actions: Vec::new(),
        });
    }
}

pub struct BluetoothWidget {
    opts: BtOpts,
    sh: Sh,
    hovering: bool,
    /// When a tick last asked for the devices: other widgets' ticks arrive here too.
    polled: Instant,
}

impl BluetoothWidget {
    pub fn new() -> Self {
        BluetoothWidget { opts: BtOpts::default(), sh: Rc::new(RefCell::new(Shared::default())), hovering: false, polled: Instant::now() }
    }

    fn exists(&self) -> bool {
        self.sh.borrow().radio.as_ref().is_some_and(|s| s.bluetooth.is_some())
    }

    /// The text beside the icon: the featured device's name, its battery, or both.
    fn label(&self) -> Option<String> {
        let s = self.sh.borrow();
        let d = s.featured()?;
        let name = self.opts.show_label.then(|| self.opts.name(d).to_string());
        let level = d.battery.filter(|_| self.opts.show_battery).map(|b| format!("{b}%"));
        match (name, level) {
            (Some(n), Some(l)) => Some(format!("{n} {l}")),
            (n, l) => n.or(l),
        }
    }

    fn glyph(&self) -> &'static str {
        let s = self.sh.borrow();
        if !s.on() {
            "bluetooth_disabled"
        } else if s.connected().next().is_some() {
            "bluetooth_connected"
        } else {
            "bluetooth"
        }
    }

    /// `on` or `off`, unless a low battery is to be warned about.
    fn color(&self, t: &Tokens, on: C, off: C) -> C {
        let s = self.sh.borrow();
        if !s.on() {
            return off;
        }
        let low = s.featured().and_then(|d| d.battery).filter(|_| self.opts.warn_low);
        low.and_then(|b| battery_color(b, t)).unwrap_or(on)
    }

    fn toggle(&self) {
        radios::set_bluetooth(!self.sh.borrow().on());
    }

    fn open_panel(&self) {
        radios::refresh();
        bluetooth::refresh();
        bluetooth::forget_results();
        panel::open(Kind::Bluetooth, Box::new(BluetoothPanel::new(self.sh.clone(), self.opts.clone())));
        bluetooth::request_audio();
    }
}

impl Widget for BluetoothWidget {
    fn kind(&self) -> Kind {
        Kind::Bluetooth
    }

    fn attach(&mut self, env: &Env) {
        self.opts = env.cfg.opt::<BtOpts>(Kind::Bluetooth.id());
        radios::start();
        {
            let mut s = self.sh.borrow_mut();
            s.radio = radios::last();
            if let Some(list) = bluetooth::last() {
                s.devices = list;
                s.read = true;
            }
        }
        bluetooth::refresh();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        if !self.exists() {
            return 0.0;
        }
        match self.label() {
            Some(lbl) => icon_cell(env) + env.measure(&lbl, Font::Text, 12.0, 500).min(130.0) + 6.0,
            None => icon_cell(env),
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        if !self.exists() {
            return;
        }
        let t = env.t;
        let (ink, color) = (self.color(t, t.icon(), t.icon_off()), self.color(t, t.text, t.text3));
        let name = self.glyph();
        match self.label() {
            Some(lbl) => {
                let cell = icon_cell(env);
                cv.icon(name, r.x + cell / 2.0, r.cy(), env.icon, ink, false);
                cv.text(&lbl, Rect::new(r.x + cell, r.y, (r.w - cell - 6.0).max(0.0), r.h), 12.0, 500, color, Align::Leading);
            }
            None => icon(cv, r, env, name, ink, false),
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if !self.exists() {
            return false;
        }
        match btn {
            Btn::Left => match self.opts.click {
                BtClick::Devices => self.open_panel(),
                BtClick::Toggle => self.toggle(),
                BtClick::Settings => open_settings(SETTINGS),
            },
            Btn::Middle if self.opts.middle_toggle => self.toggle(),
            _ => return false,
        }
        true
    }

    fn hover(&mut self, at: Option<Pt>, _r: Rect, _env: &Env) -> bool {
        let now = at.is_some();
        if now && !self.hovering {
            radios::refresh();
            bluetooth::refresh();
        }
        self.hovering = now;
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        if !self.exists() {
            return None;
        }
        let s = self.sh.borrow();
        if s.airplane() {
            return Some("Bluetooth · airplane mode".into());
        }
        if !s.on() {
            return Some("Bluetooth · off".into());
        }
        let connected: Vec<String> = s.connected().map(|d| describe(self.opts.name(d), d.battery)).collect();
        Some(if connected.is_empty() { "Bluetooth · on".into() } else { format!("Bluetooth · {}", connected.join(", ")) })
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        self.sh.borrow().on().then_some(BAR_POLL_MS)
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Tick => {
                if self.polled.elapsed() >= Duration::from_millis(u64::from(BAR_POLL_MS)) {
                    self.polled = Instant::now();
                    bluetooth::refresh();
                }
                false
            }
            Note::Event(Event::Data { data, .. }) => {
                if let Some(m) = data.downcast_ref::<RadioMsg>() {
                    return match m {
                        RadioMsg::Snap(snap) => {
                            let was = self.sh.borrow().radio.as_ref().map(|r| r.bluetooth);
                            let changed = self.sh.borrow().radio.as_ref() != Some(snap);
                            self.sh.borrow_mut().radio = Some(snap.clone());
                            if was != Some(snap.bluetooth) {
                                bluetooth::refresh();
                            }
                            if changed {
                                panel::refresh();
                            }
                            changed
                        }
                        RadioMsg::Fallback { kind: Kind::Bluetooth, uri } => {
                            open_settings(uri);
                            false
                        }
                        _ => false,
                    };
                }
                if let Some(AudioMsg(ends)) = data.downcast_ref::<AudioMsg>() {
                    if self.sh.borrow().audio != *ends {
                        self.sh.borrow_mut().audio = ends.clone();
                        panel::refresh();
                    }
                    return false;
                }
                if data.is::<ActDone>() {
                    bluetooth::refresh();
                    panel::refresh();
                    return false;
                }
                let Some(BtMsg(list)) = data.downcast_ref::<BtMsg>() else { return false };
                watch_battery(list, &self.opts);
                let changed = {
                    let mut s = self.sh.borrow_mut();
                    let changed = !s.read || s.devices != *list;
                    s.devices = list.clone();
                    s.read = true;
                    changed
                };
                if changed {
                    panel::refresh();
                }
                changed
            }
            Note::Display | Note::Setting => {
                let before = std::mem::replace(&mut self.opts, env.cfg.opt::<BtOpts>(Kind::Bluetooth.id()));
                before != self.opts
            }
            _ => false,
        }
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        let on = self.sh.borrow().on();
        vec![
            MenuItem::new(0, "Show devices", false),
            MenuItem::new(1, if on { "Turn Bluetooth off" } else { "Turn Bluetooth on" }, false),
            MenuItem::new(2, "Bluetooth settings", false),
            MenuItem::separator(),
            MenuItem::new(3, "Show device name", self.opts.show_label),
            MenuItem::new(4, "Show battery level", self.opts.show_battery),
        ]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        match id {
            0 => self.open_panel(),
            1 => self.toggle(),
            2 => open_settings(SETTINGS),
            3 | 4 => {
                if id == 3 {
                    self.opts.show_label = !self.opts.show_label;
                } else {
                    self.opts.show_battery = !self.opts.show_battery;
                }
                let o = self.opts.clone();
                app::update_config(move |c| c.set_opt(Kind::Bluetooth.id(), &o));
                return true;
            }
            _ => {}
        }
        false
    }
}

const PANEL_W: f32 = 340.0;
const HEAD_H: f32 = 34.0;
const ROW_H: f32 = 46.0;
const VIEW_MAX: f32 = ROW_H * 7.0;
const EMPTY_H: f32 = 64.0;
const BTN_H: f32 = 32.0;
/// A line of buttons in an open row, and the name field.
const LINE_H: f32 = 40.0;
const FIELD_H: f32 = 36.0;
/// The button under the list that shows hidden devices.
const MORE_H: f32 = 36.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Toggle,
    Refresh,
    Settings,
    Airplane,
    Row(usize),
    Do(Do),
    Field,
    More,
}

struct Geo {
    toggle: Rect,
    refresh: Rect,
    view: Rect,
    settings: Rect,
    air: Rect,
    /// Under the list, when there are hidden devices.
    more: Option<Rect>,
}

struct BluetoothPanel {
    sh: Sh,
    opts: BtOpts,
    scroll: ui::Scroll,
    hover: Option<Hit>,
    /// The device whose row is open.
    sel: Option<(u128, String)>,
    /// The open row asks for a new name.
    renaming: bool,
    name: ui::TextField,
    show_hidden: bool,
}

impl BluetoothPanel {
    fn new(sh: Sh, opts: BtOpts) -> Self {
        let mut name = ui::TextField::new(false);
        name.max_len = NAME_MAX;
        BluetoothPanel { sh, opts, scroll: ui::Scroll::default(), hover: None, sel: None, renaming: false, name, show_hidden: false }
    }

    /// The devices the panel would list, hidden ones too.
    fn known(&self) -> Vec<Device> {
        let s = self.sh.borrow();
        if !s.on() {
            return Vec::new();
        }
        s.devices.iter().filter(|d| d.connected || self.opts.show_disconnected).cloned().collect()
    }

    /// The devices the panel lists.
    fn listed(&self) -> Vec<Device> {
        self.known().into_iter().filter(|d| self.show_hidden || !self.opts.is_hidden(d)).collect()
    }

    fn hidden_count(&self) -> usize {
        self.known().iter().filter(|d| self.opts.is_hidden(d)).count()
    }

    fn is_open(&self, d: &Device) -> bool {
        self.sel.as_ref().is_some_and(|(c, n)| if *c == 0 { d.container == 0 && *n == d.name } else { *c == d.container })
    }

    fn selected(&self) -> Option<Device> {
        self.listed().into_iter().find(|d| self.is_open(d))
    }

    /// The buttons of the open row.
    fn acts_for(&self, d: &Device) -> Vec<Do> {
        if self.renaming {
            return vec![Do::Save, Do::Cancel];
        }
        let busy = bluetooth::status(d.container).is_some_and(|s| s.outcome.is_none());
        actions(d, &self.opts, &self.sh.borrow().audio, busy)
    }

    fn extra_h(&self, d: &Device) -> f32 {
        if !self.is_open(d) {
            return 0.0;
        }
        let lines = self.acts_for(d).len().div_ceil(2) as f32;
        let field = if self.renaming { FIELD_H + 8.0 } else { 0.0 };
        8.0 + field + lines * LINE_H
    }

    fn content_h(&self) -> f32 {
        self.listed().iter().map(|d| ROW_H + self.extra_h(d)).sum()
    }

    /// Rows (scrolled) with the open one's extra area.
    fn rows(&self, g: &Geo) -> Vec<(Device, Rect, Option<Rect>)> {
        let mut y = g.view.y - self.scroll.offset;
        self.listed()
            .into_iter()
            .map(|d| {
                let row = Rect::new(g.view.x, y, g.view.w, ROW_H);
                let extra = self.extra_h(&d);
                let ex = (extra > 0.0).then(|| Rect::new(g.view.x, y + ROW_H, g.view.w, extra));
                y += ROW_H + extra;
                (d, row, ex)
            })
            .collect()
    }

    /// The controls inside an open row: the name field, then buttons two to a line.
    fn controls(&self, d: &Device, ex: Rect) -> Vec<(Hit, Rect)> {
        let mut v = Vec::new();
        let (x, mut y) = (ex.x + 10.0, ex.y + 4.0);
        if self.renaming {
            v.push((Hit::Field, Rect::new(x, y, ex.w - 20.0, FIELD_H)));
            y += FIELD_H + 8.0;
        }
        let w = (ex.w - 28.0) / 2.0;
        for (i, act) in self.acts_for(d).into_iter().enumerate() {
            v.push((Hit::Do(act), Rect::new(x + (i % 2) as f32 * (w + 8.0), y + (i / 2) as f32 * LINE_H, w, BTN_H)));
        }
        v
    }

    fn select(&mut self, sel: Option<(u128, String)>) {
        self.sel = sel;
        self.renaming = false;
        self.reveal();
    }

    /// Brings the whole open row into view.
    fn reveal(&mut self) {
        let (content, view) = (self.content_h(), self.view_h());
        let mut top = 0.0;
        for d in self.listed() {
            let h = ROW_H + self.extra_h(&d);
            if self.is_open(&d) {
                let off = self.scroll.offset.max(top + h - view).min(top);
                self.scroll.scroll_to(off, content, view);
                return;
            }
            top += h;
        }
        self.scroll.clamp(content, view);
    }

    /// Changes the saved options, and this panel's copy at once.
    fn change(&mut self, f: impl Fn(&mut BtOpts) + 'static) {
        f(&mut self.opts);
        app::update_config(move |c| {
            let mut o: BtOpts = c.opt(Kind::Bluetooth.id());
            f(&mut o);
            c.set_opt(Kind::Bluetooth.id(), &o);
        });
    }

    fn save_name(&mut self) {
        if let Some(d) = self.selected() {
            let name = self.name.text.clone();
            self.change(move |o| o.rename(&d, &name));
        }
        self.renaming = false;
    }

    fn run(&mut self, act: Do) -> Reply {
        let Some(d) = self.selected() else { return Reply::None };
        match act {
            Do::Connect => bluetooth::start(d.container, Act::Connect, String::new()),
            Do::Disconnect => bluetooth::start(d.container, Act::Disconnect, String::new()),
            Do::PlayHere => {
                let target = play_target(&d, &self.sh.borrow().audio).map(|e| e.id.clone());
                if let Some(id) = target {
                    bluetooth::start(d.container, Act::PlayHere, id);
                }
            }
            Do::Rename => {
                self.name.set(self.opts.name(&d));
                self.name.select_all();
                self.renaming = true;
                self.reveal();
            }
            Do::RealName => self.change(move |o| o.rename(&d, "")),
            Do::Hide => {
                self.change(move |o| o.set_hidden(&d, true));
                self.select(None);
            }
            Do::Unhide => self.change(move |o| o.set_hidden(&d, false)),
            Do::Settings => {
                app::defer(|| crate::sys::open(SETTINGS));
                return Reply::Close;
            }
            Do::Save => self.save_name(),
            Do::Cancel => self.renaming = false,
        }
        Reply::Redraw
    }

    fn view_h(&self) -> f32 {
        let c = self.content_h();
        if c <= 0.0 {
            EMPTY_H
        } else {
            c.min(VIEW_MAX)
        }
    }

    /// What stands in for an empty list.
    fn empty_text(&self) -> &'static str {
        let s = self.sh.borrow();
        if s.airplane() {
            "Airplane mode is on"
        } else if !s.on() {
            "Bluetooth is off"
        } else if !s.read {
            "Reading devices\u{2026}"
        } else if s.devices.is_empty() {
            "No paired devices"
        } else {
            "No connected devices"
        }
    }

    fn geo(&self, r: Rect) -> Geo {
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        let head_y = r.y + ui::PAD;
        let toggle = Rect::new(r.right() - ui::PAD - 36.0, head_y, 36.0, HEAD_H);
        let refresh = Rect::new(toggle.x - 8.0 - 32.0, head_y + 1.0, 32.0, 32.0);
        let view = Rect::new(x, head_y + HEAD_H + 6.0, w, self.view_h());
        let settings = Rect::new(refresh.x - 2.0 - 32.0, refresh.y, 32.0, 32.0);
        let air = Rect::new(settings.x - 2.0 - 32.0, refresh.y, 32.0, 32.0);
        let more = (self.hidden_count() > 0).then(|| Rect::new(x, view.bottom() + 4.0, w, BTN_H));
        Geo { toggle, refresh, view, settings, air, more }
    }

    fn hit(&self, r: Rect, at: Pt) -> Option<Hit> {
        let g = self.geo(r);
        if g.toggle.contains(at) {
            return Some(Hit::Toggle);
        }
        if g.refresh.contains(at) {
            return Some(Hit::Refresh);
        }
        if self.opts.airplane_button && g.air.contains(at) {
            return Some(Hit::Airplane);
        }
        if g.settings.contains(at) {
            return Some(Hit::Settings);
        }
        if g.more.is_some_and(|m| m.contains(at)) {
            return Some(Hit::More);
        }
        if !g.view.contains(at) {
            return None;
        }
        for (i, (d, row, ex)) in self.rows(&g).into_iter().enumerate() {
            if row.contains(at) {
                return Some(Hit::Row(i));
            }
            if let Some(ex) = ex.filter(|ex| ex.contains(at)) {
                return self.controls(&d, ex).into_iter().find(|(_, rc)| rc.contains(at)).map(|(h, _)| h);
            }
        }
        None
    }

    fn draw_row(&self, cv: &mut Canvas, d: &Device, row: Rect, hovered: bool, env: &Env) {
        let t = env.t;
        if self.is_open(d) {
            cv.fill_rrect(row, crate::theme::RADIUS_SM, t.surface2);
        } else {
            ui::hover_fill(cv, row, hovered, env);
        }
        let ink = if d.connected { t.accent } else { t.text2 };
        cv.icon(device_icon(&d.category), row.x + 24.0, row.cy(), 20.0, ink, d.connected);
        let text_w = (row.w - 48.0 - 56.0).max(0.0);
        let name_ink = if d.connected { t.accent } else { t.text };
        let name_ink = if self.opts.is_hidden(d) { t.text3 } else { name_ink };
        cv.text(self.opts.name(d), Rect::new(row.x + 46.0, row.y + 6.0, text_w, 20.0), ui::BODY, 500, name_ink, Align::Leading);
        let (state, bad) = state_line(d, bluetooth::status(d.container), &self.sh.borrow().audio);
        // Without a battery level the line has the whole row.
        let state_w = if d.connected && d.battery.is_some() { text_w } else { (row.w - 54.0).max(0.0) };
        let state = if self.opts.is_hidden(d) && !bad { format!("{state} · hidden") } else { state.to_string() };
        cv.text(&state, Rect::new(row.x + 46.0, row.y + 24.0, state_w, 16.0), ui::SMALL, 400, if bad { t.danger } else { t.text3 }, Align::Leading);
        // A level read while the device was away is old news.
        if let Some(b) = d.battery.filter(|_| d.connected) {
            let color = battery_color(b, t).unwrap_or(t.text2);
            cv.text(&format!("{b}%"), Rect::new(row.right() - 56.0, row.y, 46.0, row.h), ui::BODY, 600, color, Align::Trailing);
        }
    }

    fn draw_extra(&self, cv: &mut Canvas, d: &Device, ex: Rect, env: &Env) {
        let t = env.t;
        cv.fill_rrect(Rect { y: ex.y - 4.0, h: ex.h + 4.0, ..ex }, crate::theme::RADIUS_SM, t.surface2);
        for (h, rc) in self.controls(d, ex) {
            match h {
                Hit::Field => self.name.draw(cv, rc, &d.name, true, env),
                Hit::Do(act) => ui::button(cv, rc, act.label(), None, matches!(act, Do::Connect | Do::Save), self.hover == Some(h), env),
                _ => {}
            }
        }
    }
}

impl Panel for BluetoothPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        let more = if self.hidden_count() > 0 { MORE_H } else { 0.0 };
        (PANEL_W, ui::PAD + HEAD_H + 6.0 + self.view_h() + more + ui::PAD)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let g = self.geo(r);
        let (on, airplane) = {
            let s = self.sh.borrow();
            (s.on(), s.airplane())
        };
        ui::title(cv, Rect::new(r.x + ui::PAD + 4.0, g.toggle.y, 160.0, HEAD_H), "Bluetooth", env);
        if on {
            ui::icon_button(cv, g.refresh, "refresh", false, self.hover == Some(Hit::Refresh), env);
        }
        ui::toggle(cv, g.toggle, on, env);

        let rows = self.rows(&g);
        if rows.is_empty() {
            let text = if self.hidden_count() > 0 { "All devices are hidden" } else { self.empty_text() };
            cv.text(text, g.view, ui::BODY, 400, t.text3, Align::Center);
        } else {
            cv.clip(g.view);
            for (i, (d, row, ex)) in rows.iter().enumerate() {
                let bottom = ex.map_or(row.bottom(), |e| e.bottom());
                if bottom < g.view.y || row.y > g.view.bottom() {
                    continue;
                }
                self.draw_row(cv, d, *row, self.hover == Some(Hit::Row(i)), env);
                if let Some(ex) = ex {
                    self.draw_extra(cv, d, *ex, env);
                }
            }
            cv.unclip();
            let content = self.content_h();
            if content > g.view.h {
                let bar_h = (g.view.h * g.view.h / content).max(24.0);
                let y = g.view.y + (g.view.h - bar_h) * (self.scroll.offset / (content - g.view.h)).clamp(0.0, 1.0);
                cv.fill_rrect(Rect::new(g.view.right() - 3.0, y, 3.0, bar_h), 1.5, t.text3.a(0.5));
            }
        }

        if let Some(more) = g.more {
            let n = self.hidden_count();
            let label = if self.show_hidden { "Leave out hidden devices".to_string() } else { format!("Show hidden devices ({n})") };
            ui::button(cv, more, &label, None, false, self.hover == Some(Hit::More), env);
        }
        ui::icon_button(cv, g.settings, "settings", false, self.hover == Some(Hit::Settings), env);
        if self.opts.airplane_button {
            ui::icon_button(cv, g.air, "airplanemode_active", airplane, self.hover == Some(Hit::Airplane), env);
        }
        // Last, so it lies over the list.
        let tip = match self.hover {
            Some(Hit::Settings) => Some((g.settings, "Bluetooth settings")),
            Some(Hit::Airplane) => Some((g.air, if airplane { "Airplane mode off" } else { "Airplane mode" })),
            Some(Hit::Refresh) if on => Some((g.refresh, "Refresh")),
            _ => None,
        };
        if let Some((button, label)) = tip {
            ui::tip(cv, button, label, r, env);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        let Some(h) = self.hit(r, at) else { return Reply::None };
        match h {
            Hit::Toggle => {
                let on = self.sh.borrow().on();
                radios::set_bluetooth(!on);
            }
            Hit::Refresh => {
                bluetooth::refresh();
                bluetooth::request_audio();
            }
            Hit::Airplane => radios::toggle_airplane(),
            Hit::Settings => {
                app::defer(|| crate::sys::open(SETTINGS));
                return Reply::Close;
            }
            Hit::Row(i) => {
                let Some(d) = self.listed().into_iter().nth(i) else { return Reply::None };
                let sel = (!self.is_open(&d)).then(|| (d.container, d.name.clone()));
                self.select(sel);
            }
            Hit::Do(act) => return self.run(act),
            Hit::Field => {}
            Hit::More => {
                self.show_hidden = !self.show_hidden;
                self.select(None);
            }
        }
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(r, p));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        Reply::redraw(self.scroll.wheel(delta, self.content_h(), self.view_h()))
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        if !self.renaming {
            return Reply::None;
        }
        if vk == VK_ESCAPE.0 {
            self.renaming = false;
        } else if vk == VK_RETURN.0 {
            self.save_name();
        } else if !self.name.key(vk, mods) {
            return Reply::None;
        }
        Reply::Redraw
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        Reply::redraw(self.renaming && self.name.char(c))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(PANEL_POLL_MS)
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        match n {
            Note::Tick => {
                bluetooth::refresh();
                bluetooth::request_audio();
            }
            Note::Event(Event::Data { data, .. }) if data.is::<ActDone>() => bluetooth::request_audio(),
            _ => {}
        }
        let (c, v) = (self.content_h(), self.view_h());
        self.scroll.clamp(c, v);
        Reply::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, connected: bool, battery: Option<u8>) -> Device {
        Device { name: name.into(), connected, battery, ..Default::default() }
    }

    fn shared(on: bool, devices: Vec<Device>) -> Sh {
        let radio = Some(RadioSnap { bluetooth: Some(on), has_radios: true, ..Default::default() });
        Rc::new(RefCell::new(Shared { devices, read: true, radio, ..Default::default() }))
    }

    #[test]
    fn old_settings_still_load() {
        let o: BtOpts = serde_json::from_str(r#"{"show_label":true}"#).unwrap();
        assert!(o.show_label && o.show_battery && o.middle_toggle && o.click == BtClick::Devices);
    }

    #[test]
    fn the_bar_speaks_for_the_connected_device_with_the_least_battery() {
        let sh = shared(true, vec![dev("Buds", true, None), dev("Pad", true, Some(70)), dev("Mouse", true, Some(15)), dev("Old", false, Some(2))]);
        let mut w = BluetoothWidget { opts: BtOpts::default(), sh, hovering: false, polled: Instant::now() };
        assert_eq!(w.label().as_deref(), Some("15%"));
        w.opts.show_label = true;
        assert_eq!(w.label().as_deref(), Some("Mouse 15%"));
        w.opts = BtOpts { show_battery: false, ..Default::default() };
        assert_eq!(w.label(), None);
    }

    #[test]
    fn nothing_counts_as_connected_while_bluetooth_is_off() {
        let w = BluetoothWidget { opts: BtOpts::default(), sh: shared(false, vec![dev("Mouse", true, Some(50))]), hovering: false, polled: Instant::now() };
        assert_eq!((w.label(), w.glyph()), (None, "bluetooth_disabled"));
    }

    #[test]
    fn the_panel_can_leave_out_devices_that_are_away() {
        let sh = shared(true, vec![dev("a", true, None), dev("b", false, None)]);
        let mut p = BluetoothPanel::new(sh, BtOpts::default());
        assert_eq!(p.content_h(), 2.0 * ROW_H);
        p.opts.show_disconnected = false;
        assert_eq!(p.content_h(), ROW_H);
    }

    fn audio(container: u128, active: bool, default: bool) -> AudioEnd {
        AudioEnd { id: format!("e{container}"), container, render: true, active, default }
    }

    fn device(container: u128, connected: bool) -> Device {
        Device { container, ..dev("Buds", connected, None) }
    }

    #[test]
    fn only_audio_devices_can_be_connected_from_here() {
        let o = BtOpts::default();
        let rest = [Do::Rename, Do::Hide, Do::Settings];
        assert_eq!(actions(&device(1, true), &o, &[], false), rest);
        assert_eq!(actions(&device(0, true), &o, &[audio(0, true, false)], false), [Do::Settings]);
        assert_eq!(actions(&device(1, false), &o, &[audio(1, false, false)], false)[..2], [Do::Connect, Do::Rename]);
        assert_eq!(actions(&device(1, true), &o, &[audio(1, true, false)], false)[..2], [Do::Disconnect, Do::PlayHere]);
        // Already the default output: nothing to switch to.
        assert_eq!(actions(&device(1, true), &o, &[audio(1, true, true)], false)[..2], [Do::Disconnect, Do::Rename]);
        assert_eq!(actions(&device(1, true), &o, &[audio(1, true, false)], true), rest);
    }

    #[test]
    fn a_name_given_here_is_used_until_the_real_one_is_asked_for() {
        let d = device(1, true);
        let mut o = BtOpts::default();
        o.rename(&d, "  Desk buds  ");
        assert_eq!((o.name(&d), o.name(&device(2, true))), ("Desk buds", "Buds"));
        assert!(actions(&d, &o, &[], false).contains(&Do::RealName));
        let w = BluetoothWidget { opts: BtOpts { show_label: true, ..o.clone() }, sh: shared(true, vec![d.clone()]), hovering: false, polled: Instant::now() };
        assert_eq!(w.label().as_deref(), Some("Desk buds"));
        o.rename(&d, "Buds");
        assert!(o.names.is_empty());
        o.rename(&d, &"x".repeat(200));
        assert_eq!(o.name(&d).len(), NAME_MAX);
        o.rename(&d, " ");
        assert_eq!(o.name(&d), "Buds");
        o.rename(&device(0, true), "Other");
        assert!(o.names.is_empty());
    }

    #[test]
    fn hidden_devices_leave_the_list_until_asked_back() {
        let sh = shared(true, vec![device(1, true), device(2, true)]);
        let mut p = BluetoothPanel::new(sh, BtOpts::default());
        p.opts.set_hidden(&device(1, true), true);
        assert_eq!((p.listed().len(), p.hidden_count()), (1, 1));
        p.show_hidden = true;
        assert_eq!(p.listed().len(), 2);
        assert!(actions(&device(1, true), &p.opts, &[], false).contains(&Do::Unhide));
        p.opts.set_hidden(&device(1, true), false);
        assert_eq!(p.hidden_count(), 0);
    }

    #[test]
    fn an_open_row_makes_room_for_its_buttons_and_they_are_hit_where_drawn() {
        let sh = shared(true, vec![device(1, false), device(2, false)]);
        sh.borrow_mut().audio = vec![audio(1, false, false)];
        let mut p = BluetoothPanel::new(sh, BtOpts::default());
        p.select(Some((1, "Buds".into())));
        // Connect, Rename, Hide, Bluetooth settings.
        assert_eq!(p.content_h(), 2.0 * ROW_H + 8.0 + 2.0 * LINE_H);
        let r = Rect::new(0.0, 0.0, PANEL_W, 500.0);
        let (d, _, ex) = p.rows(&p.geo(r)).remove(0);
        for (h, rc) in p.controls(&d, ex.unwrap()) {
            assert_eq!(p.hit(r, Pt { x: rc.cx(), y: rc.cy() }), Some(h));
        }
    }

    #[test]
    fn the_result_line_says_what_the_device_did() {
        let d = device(1, false);
        let line = |act, outcome, ends: &[AudioEnd]| state_line(&d, Some(Status { act, outcome }), ends);
        assert_eq!(line(Act::Connect, None, &[]), ("Connecting\u{2026}", false));
        assert_eq!(line(Act::Connect, Some(Outcome::Unchanged), &[audio(1, false, false)]), ("Could not connect. Is it on and nearby?", true));
        assert_eq!(line(Act::Connect, Some(Outcome::Unchanged), &[audio(1, true, false)]), ("Paired", false));
        assert_eq!(line(Act::Connect, Some(Outcome::Done), &[]), ("Paired", false));
        assert!(line(Act::Disconnect, Some(Outcome::Refused), &[audio(1, true, false)]).1);
        assert!(line(Act::PlayHere, Some(Outcome::NoAnswer), &[]).1);
    }

    #[test]
    fn old_settings_keep_the_alert_off_and_saved_names_load() {
        let o: BtOpts = serde_json::from_str(r#"{"warn_low":false}"#).unwrap();
        assert!(!o.low_alert && o.names.is_empty() && o.hidden.is_empty());
        let mut saved = BtOpts { low_alert: true, ..Default::default() };
        saved.rename(&device(u128::MAX, true), "Mine");
        saved.set_hidden(&device(3, true), true);
        assert_eq!(serde_json::from_value::<BtOpts>(serde_json::to_value(&saved).unwrap()).unwrap(), saved);
    }

    #[test]
    fn categories_pick_an_icon() {
        assert_eq!(device_icon("Communication.Headset.Bluetooth"), "headphones");
        assert_eq!(device_icon("Input.Mouse"), "mouse");
        assert_eq!(device_icon(""), "bluetooth");
    }

    #[test]
    #[ignore]
    fn bluetooth_snapshots() {
        let gpu = crate::render::Gpu::new(false).unwrap();
        let cfg = crate::config::Config::default();
        let dev = |name: &str, connected, battery, category: &str, container| Device { name: name.into(), connected, battery, category: category.into(), container };
        let sh: Sh = Default::default();
        sh.borrow_mut().devices = vec![
            dev("Headphones with a rather long product name", true, Some(64), "Audio.Headphone", 1),
            dev("Mouse", true, Some(12), "Input.Mouse", 2),
            dev("Speaker", false, None, "Audio.Speaker", 3),
        ];
        sh.borrow_mut().read = true;
        sh.borrow_mut().radio = Some(RadioSnap { bluetooth: Some(true), has_radios: true, ..Default::default() });
        sh.borrow_mut().audio = vec![AudioEnd { container: 1, render: true, active: true, ..Default::default() }];
        for (theme, t) in [("dark", crate::theme::DARK), ("light", crate::theme::LIGHT)] {
            let env = crate::widgets::focus::test_env(&t, &cfg);
            let mut p = BluetoothPanel::new(sh.clone(), BtOpts { hidden: [format!("{:032x}", 3)].into(), ..Default::default() });
            p.select(Some((1, String::new())));
            crate::widgets::focus::shoot(&gpu, &format!("bt-open-{theme}"), &p, &env);
            p.renaming = true;
            p.name.set("Desk headphones");
            crate::widgets::focus::shoot(&gpu, &format!("bt-rename-{theme}"), &p, &env);
        }
        std::mem::forget(gpu);
    }
}
