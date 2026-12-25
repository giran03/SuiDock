//! The volume mixer and the microphone popup: one panel, since both have the default
//! device's slider, mute and device list. The output adds a row per program; the microphone
//! adds its level meter. Readings and changes go through `sensors/mixer.rs`.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::app;
use crate::dock::panel::{Panel, Reply};
use crate::events::Event;
use crate::render::image::Pixels;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::audio::{self, MicMsg, OutDevice, OutMsg};
use crate::sensors::mixer::{self, App, AppKey, Change, Cmd, Flow, MixMsg, Snapshot, Target};
use crate::shell::icons;
use crate::widgets::controls::sound::{device_rows, pick_device};
use crate::widgets::volume::step_by;
use crate::widgets::{ui, Btn, Env, Mods, Note};

pub const SETTINGS: &str = "ms-settings:sound";
const PANEL_W: f32 = 360.0;
const HEAD_H: f32 = 30.0;
const MASTER_H: f32 = 36.0;
const METER_H: f32 = 30.0;
const CAP_H: f32 = 26.0;
const APP_H: f32 = 54.0;
/// The part of a program's row its slider line starts at.
const APP_LINE: f32 = 22.0;
const VIEW_MAX: f32 = APP_H * 5.0;
const NOTE_H: f32 = 30.0;
const PCT_W: f32 = 44.0;
const ICON_PX: u32 = 32;
const ICON_PREFIX: &str = "mixer-icon:";
/// How often the device list is read again.
const DEVICES_EVERY: Duration = Duration::from_secs(3);
/// After a change of our own, Windows' reports of it are older than what is shown.
const ECHO_FOR: Duration = Duration::from_millis(300);

/// The order rows are shown in, fixed for as long as the popup is open: what made sound when
/// it was first read comes first, and programs that turn up later go to the end.
#[derive(Default)]
pub struct Order(Vec<AppKey>);

impl Order {
    pub fn arrange(&mut self, mut apps: Vec<App>) -> Vec<App> {
        apps.sort_by_cached_key(|a| {
            let known = self.0.iter().position(|k| *k == a.key).unwrap_or(usize::MAX);
            (known, a.key == AppKey::System, !a.sounding, !a.active, a.name.to_lowercase())
        });
        for a in &apps {
            if !self.0.contains(&a.key) {
                self.0.push(a.key.clone());
            }
        }
        apps
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Settings,
    Mute(Target),
    Slider(Target),
    Device(usize),
    Scrollbar,
}

pub struct MixerPanel {
    flow: Flow,
    /// Which worker this popup listens to.
    id: u64,
    /// Dropping it ends the worker.
    tx: Sender<Cmd>,
    seq: u64,
    sent_at: Option<Instant>,
    /// Percent one wheel notch moves.
    step: u32,
    /// A first reading has arrived.
    read: bool,
    /// The endpoint the levels belong to, and its name.
    endpoint: String,
    device: Option<String>,
    master: Option<(f32, bool)>,
    apps: Vec<App>,
    apps_failed: bool,
    order: Order,
    devices: Vec<OutDevice>,
    listed: Instant,
    switch_failed: bool,
    peak: f32,
    in_use: bool,
    icons: HashMap<String, Pixels>,
    asked: HashSet<String>,
    scroll: ui::Scroll,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    drag: Option<Target>,
}

impl MixerPanel {
    /// Starts the worker and asks for the device list.
    pub fn open(flow: Flow, step: u32, in_use: bool) -> Self {
        let (id, tx) = mixer::start(flow);
        match flow {
            Flow::Output => audio::request_outputs(),
            Flow::Input => audio::request_inputs(),
        }
        MixerPanel { in_use, ..Self::with(flow, step, id, tx) }
    }

    fn with(flow: Flow, step: u32, id: u64, tx: Sender<Cmd>) -> Self {
        MixerPanel {
            flow,
            id,
            tx,
            seq: 0,
            sent_at: None,
            step,
            read: false,
            endpoint: String::new(),
            device: None,
            master: None,
            apps: Vec::new(),
            apps_failed: false,
            order: Order::default(),
            devices: Vec::new(),
            listed: Instant::now(),
            switch_failed: false,
            peak: 0.0,
            in_use: false,
            icons: HashMap::new(),
            asked: HashSet::new(),
            scroll: ui::Scroll::default(),
            hover: None,
            pressed: None,
            drag: None,
        }
    }

    fn level(&self, t: &Target) -> Option<(f32, bool)> {
        match t {
            Target::Master => self.master,
            Target::App(k) => self.apps.iter().find(|a| a.key == *k).map(|a| (a.level, a.muted)),
        }
    }

    fn put(&mut self, t: &Target, level: f32, muted: bool) {
        match t {
            Target::Master => {
                if let Some(m) = &mut self.master {
                    *m = (level, muted);
                }
            }
            Target::App(k) => {
                if let Some(a) = self.apps.iter_mut().find(|a| a.key == *k) {
                    (a.level, a.muted) = (level, muted);
                }
            }
        }
    }

    fn send(&mut self, target: Target, change: Change) {
        self.seq += 1;
        self.sent_at = Some(Instant::now());
        // The worker only ends once this panel is dropped.
        let _ = self.tx.send(Cmd { seq: self.seq, endpoint: self.endpoint.clone(), target, change });
    }

    /// Moves a slider. With `unmute`, a muted one is heard again.
    fn set_level(&mut self, t: Target, level: f32, unmute: bool) -> Reply {
        let Some((was, muted)) = self.level(&t) else { return Reply::None };
        let level = level.clamp(0.0, 1.0);
        let level = (level * 100.0).round() / 100.0;
        let unmute = unmute && muted;
        if level == was && !unmute {
            return Reply::None;
        }
        self.put(&t, level, muted && !unmute);
        if unmute {
            self.send(t.clone(), Change::Mute(false));
        }
        self.send(t, Change::Level(level));
        Reply::Redraw
    }

    fn toggle_mute(&mut self, t: Target) -> Reply {
        let Some((level, muted)) = self.level(&t) else { return Reply::None };
        self.put(&t, level, !muted);
        self.send(t, Change::Mute(!muted));
        Reply::Redraw
    }

    /// Takes in a reading. Levels read before our latest change, and the one being dragged,
    /// keep what is shown; another device's levels are its own, and end a drag.
    fn accept(&mut self, mut snap: Snapshot) {
        let same = snap.endpoint == self.endpoint;
        if !same {
            self.drag = None;
        }
        let stale = snap.seq < self.seq;
        let held = |t: &Target| same && (stale || self.drag.as_ref() == Some(t));
        if held(&Target::Master) && snap.master.is_some() {
            snap.master = self.master.or(snap.master);
        }
        for a in &mut snap.apps {
            if held(&Target::App(a.key.clone())) {
                if let Some((level, muted)) = self.level(&Target::App(a.key.clone())) {
                    (a.level, a.muted) = (level, muted);
                }
            }
        }
        self.read = true;
        (self.endpoint, self.device) = (snap.endpoint, snap.device);
        self.master = snap.master;
        self.apps_failed = snap.apps_failed;
        self.apps = self.order.arrange(snap.apps);
        for a in &self.apps {
            if !a.path.is_empty() && self.asked.insert(a.path.clone()) {
                icons::request(format!("{ICON_PREFIX}{}", a.path), a.path.clone(), ICON_PX);
            }
        }
    }

    // --- layout -------------------------------------------------------------------------

    fn head_rect(r: Rect) -> Rect {
        Rect::new(r.x + ui::PAD, r.y + ui::PAD, r.w - 2.0 * ui::PAD, HEAD_H)
    }

    fn settings_rect(r: Rect) -> Rect {
        let h = Self::head_rect(r);
        Rect::new(h.right() - 28.0, h.y + 1.0, 28.0, 28.0)
    }

    fn master_rect(r: Rect) -> Rect {
        let h = Self::head_rect(r);
        Rect::new(h.x, h.bottom(), h.w, MASTER_H)
    }

    /// The mute button and slider of a line holding them and the percent.
    fn line(line: Rect) -> (Rect, Rect) {
        let mute = Rect::new(line.x, line.cy() - 15.0, 30.0, 30.0);
        let slider = Rect::new(mute.right() + 2.0, line.y, (line.w - mute.w - 2.0 - PCT_W).max(1.0), line.h);
        (mute, slider)
    }

    fn meter_h(&self) -> f32 {
        if self.flow == Flow::Input && self.master.is_some() { METER_H } else { 0.0 }
    }

    fn device_caption_y(&self, r: Rect) -> f32 {
        Self::master_rect(r).bottom() + self.meter_h()
    }

    fn device_rect(&self, r: Rect, i: usize) -> Rect {
        let y = self.device_caption_y(r) + CAP_H + i as f32 * ui::ROW;
        Rect::new(r.x + ui::PAD, y, r.w - 2.0 * ui::PAD, ui::ROW)
    }

    /// There is no device and nothing to choose: the popup only says so.
    fn gone(&self) -> bool {
        self.read && self.device.is_none() && self.devices.is_empty()
    }

    fn after_devices(&self, r: Rect) -> f32 {
        if self.gone() {
            return self.device_caption_y(r);
        }
        let failed = if self.switch_failed { NOTE_H } else { 0.0 };
        self.device_rect(r, self.devices.len().max(1)).y + failed
    }

    /// The line that stands in for, or follows, the program rows.
    fn apps_note(&self) -> Option<&'static str> {
        if !self.read {
            Some("Reading\u{2026}")
        } else if self.device.is_none() {
            None
        } else if self.apps_failed {
            Some("The apps could not be listed")
        } else if self.apps.iter().all(|a| a.key == AppKey::System) {
            Some("No app is playing sound")
        } else {
            None
        }
    }

    fn content_h(&self) -> f32 {
        self.apps.len() as f32 * APP_H + if self.apps_note().is_some() { NOTE_H } else { 0.0 }
    }

    fn view(&self, r: Rect) -> Rect {
        let h = if self.flow == Flow::Output { self.content_h().min(VIEW_MAX) } else { 0.0 };
        Rect::new(r.x + ui::PAD, self.after_devices(r) + CAP_H, r.w - 2.0 * ui::PAD, h)
    }

    fn overflows(&self) -> bool {
        self.content_h() > VIEW_MAX
    }

    fn track(view: Rect) -> Rect {
        Rect::new(view.right() - 4.0, view.y, 4.0, view.h)
    }

    fn app_rect(&self, view: Rect, i: usize) -> Rect {
        // Room for the scrollbar beside the percent.
        let w = view.w - if self.overflows() { 8.0 } else { 0.0 };
        Rect::new(view.x, view.y - self.scroll.offset + i as f32 * APP_H, w, APP_H)
    }

    fn app_line(row: Rect) -> Rect {
        Rect::new(row.x, row.y + APP_LINE, row.w, APP_H - APP_LINE - 2.0)
    }

    fn hit(&self, r: Rect, at: Pt) -> Option<Hit> {
        if Self::settings_rect(r).contains(at) {
            return Some(Hit::Settings);
        }
        let on_line = |line: Rect, t: Target| {
            let (mute, slider) = Self::line(line);
            if mute.contains(at) {
                Some(Hit::Mute(t))
            } else {
                slider.contains(at).then_some(Hit::Slider(t))
            }
        };
        if self.master.is_some() && Self::master_rect(r).contains(at) {
            return on_line(Self::master_rect(r), Target::Master);
        }
        if let Some(i) = (0..self.devices.len()).find(|&i| self.device_rect(r, i).contains(at)) {
            return Some(Hit::Device(i));
        }
        let view = self.view(r);
        if !view.contains(at) {
            return None;
        }
        if self.overflows() && at.x >= Self::track(view).x - 3.0 {
            return Some(Hit::Scrollbar);
        }
        let (i, a) = self.apps.iter().enumerate().find(|(i, _)| self.app_rect(view, *i).contains(at))?;
        on_line(Self::app_line(self.app_rect(view, i)), Target::App(a.key.clone()))
    }

    /// The level the wheel changes at `at`. A list that scrolls keeps its name lines for
    /// scrolling.
    fn wheel_target(&self, r: Rect, at: Pt) -> Option<Target> {
        if self.master.is_some() && Self::master_rect(r).contains(at) {
            return Some(Target::Master);
        }
        let view = self.view(r);
        if !view.contains(at) {
            return None;
        }
        (0..self.apps.len()).find_map(|i| {
            let row = self.app_rect(view, i);
            let area = if self.overflows() { Self::app_line(row) } else { row };
            area.contains(at).then(|| Target::App(self.apps[i].key.clone()))
        })
    }

    fn slider_rect(&self, r: Rect, t: &Target) -> Option<Rect> {
        match t {
            Target::Master => Some(Self::line(Self::master_rect(r)).1),
            Target::App(k) => {
                let i = self.apps.iter().position(|a| a.key == *k)?;
                Some(Self::line(Self::app_line(self.app_rect(self.view(r), i))).1)
            }
        }
    }

    fn drag_to(&mut self, t: Target, r: Rect, at: Pt) -> Reply {
        let Some(s) = self.slider_rect(r, &t) else { return Reply::None };
        self.set_level(t, ui::slider_raw_value(s, at, false), true)
    }

    // --- drawing ------------------------------------------------------------------------

    fn draw_line(&self, cv: &mut Canvas, line: Rect, t: Target, level: f32, muted: bool, env: &Env) {
        let (mute, slider) = Self::line(line);
        let icon = match (self.flow, muted) {
            (Flow::Output, false) => "volume_up",
            (Flow::Output, true) => "volume_off",
            (Flow::Input, false) => "mic",
            (Flow::Input, true) => "mic_off",
        };
        let over = self.hover == Some(Hit::Mute(t.clone()));
        ui::icon_button(cv, mute, icon, muted, over, env);
        let lit = self.hover == Some(Hit::Slider(t.clone())) || self.drag.as_ref() == Some(&t);
        let state = ui::SliderState { hover: if lit { 1.0 } else { 0.0 }, ..ui::SliderState::at(level) };
        ui::slider_styled(cv, slider, state, None, env);
        let ink = if muted { env.t.text3 } else { env.t.text2 };
        let pct = format!("{}%", (level * 100.0).round() as u32);
        cv.text(&pct, Rect::new(slider.right(), line.y, PCT_W - 4.0, line.h), ui::SMALL, 500, ink, Align::Trailing);
    }

    /// The device list and, for the output, the programs.
    fn draw_lists(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let head = Self::head_rect(r);
        let (devices, none) = match self.flow {
            Flow::Output => ("Output device", "No output device"),
            Flow::Input => ("Input device", "No microphone"),
        };
        ui::caption(cv, Rect::new(head.x + 4.0, self.device_caption_y(r), head.w, CAP_H), devices, env);
        if self.devices.is_empty() {
            ui::caption(cv, self.device_rect(r, 0).inset(10.0, 0.0), none, env);
        }
        let hovered = match self.hover {
            Some(Hit::Device(i)) => Some(i),
            _ => None,
        };
        let flow = self.flow;
        device_rows(
            cv,
            &self.devices,
            |i| self.device_rect(r, i),
            |d| if flow == Flow::Input { "mic" } else { audio::output_icon(d.form_factor) },
            hovered,
            env,
        );
        if self.switch_failed {
            let y = self.after_devices(r) - NOTE_H;
            ui::caption(cv, Rect::new(head.x + 10.0, y, head.w - 10.0, NOTE_H), "Could not switch. Use sound settings.", env);
        }
        if self.flow == Flow::Output {
            self.draw_apps(cv, r, env);
        }
    }

    fn draw_app(&self, cv: &mut Canvas, a: &App, row: Rect, env: &Env) {
        let icon = Rect::new(row.x + 6.0, row.y + 4.0, 18.0, 18.0);
        match self.icons.get(&a.path) {
            Some(px) => cv.image(&format!("{ICON_PREFIX}{}", a.path), px, icon, 0.0),
            None => {
                let glyph = if a.key == AppKey::System { "notifications" } else { "window" };
                cv.icon(glyph, icon.cx(), icon.cy(), 16.0, env.t.text2, false);
            }
        }
        cv.text(&a.name, Rect::new(row.x + 32.0, row.y + 3.0, (row.w - 40.0).max(0.0), 20.0), ui::BODY, 500, env.t.text, Align::Leading);
        self.draw_line(cv, Self::app_line(row), Target::App(a.key.clone()), a.level, a.muted, env);
    }

    fn draw_apps(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let cap = Rect::new(r.x + ui::PAD + 4.0, self.after_devices(r), r.w - 2.0 * ui::PAD, CAP_H);
        ui::caption(cv, cap, "Apps", env);
        let view = self.view(r);
        cv.clip(view);
        for (i, a) in self.apps.iter().enumerate() {
            let row = self.app_rect(view, i);
            if row.bottom() >= view.y && row.y <= view.bottom() {
                self.draw_app(cv, a, row, env);
            }
        }
        if let Some(note) = self.apps_note() {
            let y = view.y - self.scroll.offset + self.apps.len() as f32 * APP_H;
            ui::caption(cv, Rect::new(view.x + 10.0, y, view.w - 10.0, NOTE_H), note, env);
        }
        cv.unclip();
        if let Some(thumb) = self.scroll.thumb_rect(Self::track(view), self.content_h(), view.h) {
            cv.fill_rrect(thumb, 2.0, env.t.text3.a(0.5));
        }
    }
}

impl Panel for MixerPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        let zero = Rect::new(0.0, 0.0, PANEL_W, 0.0);
        let apps = self.flow == Flow::Output && !self.gone();
        let bottom = if apps { self.view(zero).bottom() } else { self.after_devices(zero) };
        (PANEL_W, bottom + ui::PAD)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let head = Self::head_rect(r);
        let none = match self.flow {
            Flow::Output => "No output device",
            Flow::Input => "No microphone",
        };
        let name = match &self.device {
            Some(n) if !n.is_empty() => n.as_str(),
            _ => match self.flow {
                Flow::Output => "Volume",
                Flow::Input => "Microphone",
            },
        };
        ui::title(cv, Rect::new(head.x + 4.0, head.y, head.w - 36.0, head.h), name, env);
        let master = Self::master_rect(r);
        match self.master {
            Some((level, muted)) => self.draw_line(cv, master, Target::Master, level, muted, env),
            None => {
                let text = if !self.read {
                    "Reading\u{2026}"
                } else if self.device.is_none() {
                    none
                } else {
                    "This device has no volume control"
                };
                ui::caption(cv, master.inset(4.0, 0.0), text, env);
            }
        }
        if self.meter_h() > 0.0 {
            let muted = self.master.is_some_and(|m| m.1);
            let shown = if muted { 0.0 } else { self.peak };
            ui::progress(cv, Rect::new(master.x + 8.0, master.bottom() + 2.0, master.w - 16.0, 4.0), shown, t.accent, env);
            let hint = if muted {
                "Muted"
            } else if self.in_use || self.peak > 0.0 {
                "Input level"
            } else {
                "The level moves while an app is using the microphone"
            };
            ui::caption(cv, Rect::new(master.x + 8.0, master.bottom() + 8.0, master.w - 16.0, 18.0), hint, env);
        }
        if !self.gone() {
            self.draw_lists(cv, r, env);
        }
        let settings = Self::settings_rect(r);
        ui::icon_button(cv, settings, "settings", false, self.hover == Some(Hit::Settings), env);
        if self.hover == Some(Hit::Settings) {
            ui::tip(cv, settings, "Sound settings", r, env);
        }
    }

    fn press(&mut self, at: Pt, r: Rect, _env: &Env) -> Reply {
        self.pressed = self.hit(r, at);
        match self.pressed.clone() {
            Some(Hit::Slider(t)) => {
                self.drag = Some(t.clone());
                // Redrawn even when unmoved, to show the slider taken.
                match self.drag_to(t, r, at) {
                    Reply::None => Reply::Redraw,
                    reply => reply,
                }
            }
            Some(Hit::Scrollbar) => {
                let view = self.view(r);
                let content = self.content_h();
                Reply::redraw(self.scroll.press(at, view, Some(Self::track(view)), content))
            }
            _ => Reply::None,
        }
    }

    fn drag(&mut self, at: Pt, r: Rect, _env: &Env) -> Reply {
        if let Some(t) = self.drag.clone() {
            return self.drag_to(t, r, at);
        }
        Reply::redraw(self.scroll.drag(at))
    }

    fn release(&mut self, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        let scrolled = self.scroll.release();
        Reply::redraw(self.drag.take().is_some() || scrolled)
    }

    fn cancel(&mut self, env: &Env) -> Reply {
        self.pressed = None;
        self.release(Pt { x: 0.0, y: 0.0 }, Rect::new(0.0, 0.0, 0.0, 0.0), env)
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        let pressed = self.pressed.take();
        if btn != Btn::Left {
            return Reply::None;
        }
        // A drag let go over a button is not a click on it.
        let Some(hit) = self.hit(r, at).filter(|h| pressed.as_ref() == Some(h)) else { return Reply::None };
        match hit {
            Hit::Mute(t) => self.toggle_mute(t),
            Hit::Device(i) => {
                let Some(id) = pick_device(&mut self.devices, i) else { return Reply::None };
                self.switch_failed = false;
                match self.flow {
                    Flow::Output => audio::set_default_output(id),
                    Flow::Input => audio::set_default_input(id),
                }
                Reply::Redraw
            }
            Hit::Settings => {
                app::defer(|| crate::sys::open(SETTINGS));
                Reply::Close
            }
            Hit::Slider(_) | Hit::Scrollbar => Reply::None,
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(r, p));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn wheel(&mut self, delta: f32, at: Pt, r: Rect, _env: &Env) -> Reply {
        if let Some(t) = self.wheel_target(r, at) {
            let Some((level, _)) = self.level(&t) else { return Reply::None };
            // As on the dock: only turning it up unmutes.
            return self.set_level(t, step_by(level, delta, self.step), delta > 0.0);
        }
        let view = self.view(r);
        let content = self.content_h();
        Reply::redraw(self.flow == Flow::Output && self.scroll.wheel(delta, content, view.h))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        let quiet = self.drag != Some(Target::Master) && self.sent_at.is_none_or(|t| t.elapsed() >= ECHO_FOR);
        match n {
            Note::Event(Event::Volume { level, muted }) if self.flow == Flow::Output && quiet => {
                let changed = self.master.is_some_and(|m| m != (*level, *muted));
                self.put(&Target::Master, *level, *muted);
                Reply::redraw(changed)
            }
            Note::Event(Event::AudioDeviceChanged) if self.flow == Flow::Output => {
                audio::request_outputs();
                Reply::None
            }
            Note::Event(Event::Icon { key, pixels: Some(px) }) => match key.strip_prefix(ICON_PREFIX) {
                Some(path) => {
                    self.icons.insert(path.to_string(), px.clone());
                    Reply::Redraw
                }
                None => Reply::None,
            },
            Note::Event(Event::Data { data, .. }) => {
                if let Some(msg) = data.downcast_ref::<MixMsg>() {
                    return match msg {
                        MixMsg::Snapshot { id, snap } if *id == self.id => {
                            if self.listed.elapsed() >= DEVICES_EVERY {
                                self.listed = Instant::now();
                                match self.flow {
                                    Flow::Output => audio::request_outputs(),
                                    Flow::Input => audio::request_inputs(),
                                }
                            }
                            self.accept(snap.clone());
                            let content = self.content_h();
                            self.scroll.clamp(content, content.min(VIEW_MAX));
                            Reply::Redraw
                        }
                        MixMsg::Peak { id, peak } if *id == self.id => {
                            self.peak = peak.clamp(0.0, 1.0);
                            Reply::Redraw
                        }
                        _ => Reply::None,
                    };
                }
                if let Some(msg) = data.downcast_ref::<OutMsg>() {
                    return match (self.flow, msg) {
                        (Flow::Output, OutMsg::List(list)) => self.set_devices(list),
                        (Flow::Output, OutMsg::Failed) => {
                            self.switch_failed = true;
                            Reply::Redraw
                        }
                        _ => Reply::None,
                    };
                }
                match data.downcast_ref::<MicMsg>().filter(|_| self.flow == Flow::Input) {
                    Some(MicMsg::Inputs(list)) => self.set_devices(list),
                    Some(MicMsg::SwitchFailed) => {
                        self.switch_failed = true;
                        Reply::Redraw
                    }
                    Some(MicMsg::InUse(b)) => {
                        self.in_use = *b;
                        Reply::Redraw
                    }
                    Some(MicMsg::State { muted }) if quiet => {
                        if let Some((level, _)) = self.master {
                            self.put(&Target::Master, level, *muted);
                        }
                        Reply::Redraw
                    }
                    _ => Reply::None,
                }
            }
            _ => Reply::None,
        }
    }
}

impl MixerPanel {
    fn set_devices(&mut self, list: &[OutDevice]) -> Reply {
        let changed = self.devices != list;
        self.devices = list.to_vec();
        Reply::redraw(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver};

    fn app(key: u32, name: &str, sounding: bool) -> App {
        App { key: AppKey::Pid(key), name: name.into(), path: String::new(), level: 0.5, muted: false, active: sounding, sounding }
    }

    fn system() -> App {
        App { key: AppKey::System, ..app(0, "System sounds", false) }
    }

    fn names(apps: &[App]) -> Vec<&str> {
        apps.iter().map(|a| a.name.as_str()).collect()
    }

    fn panel(apps: Vec<App>) -> (MixerPanel, Receiver<Cmd>) {
        let (tx, rx) = channel();
        let mut p = MixerPanel::with(Flow::Output, 4, 1, tx);
        p.accept(Snapshot { device: Some("Speakers".into()), master: Some((0.5, false)), apps, apps_failed: false, seq: 0, endpoint: String::new() });
        (p, rx)
    }

    const R: Rect = Rect { x: 0.0, y: 0.0, w: PANEL_W, h: 800.0 };

    fn mid(r: Rect) -> Pt {
        Pt { x: r.cx(), y: r.cy() }
    }

    #[test]
    fn apps_making_sound_come_first_and_then_nothing_moves() {
        let mut order = Order::default();
        let first = order.arrange(vec![system(), app(1, "Zed", false), app(2, "beta", true), app(3, "Alpha", false)]);
        assert_eq!(names(&first), ["beta", "Alpha", "Zed", "System sounds"]);
        // Zed starts playing and a new program turns up: the rows stay where they are.
        let later = order.arrange(vec![app(4, "Aardvark", true), app(1, "Zed", true), system(), app(3, "Alpha", false), app(2, "beta", false)]);
        assert_eq!(names(&later), ["beta", "Alpha", "Zed", "System sounds", "Aardvark"]);
        // One that left and came back has its old place.
        order.arrange(vec![system()]);
        assert_eq!(names(&order.arrange(vec![system(), app(2, "beta", false)])), ["beta", "System sounds"]);
    }

    #[test]
    fn levels_are_clamped_and_moving_a_muted_one_unmutes_it() {
        let (mut p, rx) = panel(Vec::new());
        p.master = Some((0.5, true));
        assert_eq!(p.set_level(Target::Master, 1.7, true), Reply::Redraw);
        assert_eq!(p.master, Some((1.0, false)));
        let sent: Vec<Change> = rx.try_iter().map(|c| c.change).collect();
        assert_eq!(sent, [Change::Mute(false), Change::Level(1.0)]);
        assert_eq!(p.set_level(Target::Master, 3.0, true), Reply::None);
        assert_eq!(p.set_level(Target::App(AppKey::Pid(9)), 0.5, true), Reply::None);
        assert!(rx.try_recv().is_err());
        // Turning a muted one down leaves it muted.
        p.master = Some((0.5, true));
        p.set_level(Target::Master, 0.4, false);
        assert_eq!(p.master, Some((0.4, true)));
        assert_eq!(rx.try_iter().map(|c| c.change).collect::<Vec<_>>(), [Change::Level(0.4)]);
    }

    #[test]
    fn a_reading_older_than_a_change_does_not_undo_it() {
        let (mut p, _rx) = panel(vec![app(1, "a", true)]);
        let key = Target::App(AppKey::Pid(1));
        p.set_level(key.clone(), 0.9, true);
        let old = Snapshot { device: p.device.clone(), master: Some((0.5, false)), apps: vec![app(1, "a", true)], apps_failed: false, seq: 0, endpoint: String::new() };
        p.accept(old.clone());
        assert_eq!(p.level(&key), Some((0.9, false)));
        p.accept(Snapshot { seq: p.seq, ..old.clone() });
        assert_eq!(p.level(&key), Some((0.5, false)));
        // The one in the hand is left alone by any reading.
        p.drag = Some(key.clone());
        p.put(&key, 0.2, false);
        p.accept(Snapshot { seq: p.seq, ..old });
        assert_eq!(p.level(&key), Some((0.2, false)));
    }

    #[test]
    fn controls_are_hit_where_they_are_drawn() {
        let (mut p, _rx) = panel(vec![app(1, "a", true), system()]);
        p.devices = vec![OutDevice { id: "x".into(), name: "x".into(), form_factor: 1, is_default: true }];
        let (mute, slider) = MixerPanel::line(MixerPanel::master_rect(R));
        assert_eq!(p.hit(R, mid(mute)), Some(Hit::Mute(Target::Master)));
        assert_eq!(p.hit(R, mid(slider)), Some(Hit::Slider(Target::Master)));
        assert_eq!(p.hit(R, mid(p.device_rect(R, 0))), Some(Hit::Device(0)));
        assert_eq!(p.hit(R, mid(MixerPanel::settings_rect(R))), Some(Hit::Settings));
        let second = MixerPanel::app_line(p.app_rect(p.view(R), 1));
        let (mute, slider) = MixerPanel::line(second);
        assert_eq!(p.hit(R, mid(mute)), Some(Hit::Mute(Target::App(AppKey::System))));
        assert_eq!(p.hit(R, mid(slider)), Some(Hit::Slider(Target::App(AppKey::System))));
        assert!(p.view(R).bottom() + ui::PAD <= p.size_h() + 0.01);
    }

    impl MixerPanel {
        fn size_h(&self) -> f32 {
            self.view(R).bottom() + ui::PAD
        }
    }

    #[test]
    fn a_level_never_carries_over_to_another_device() {
        let (mut p, rx) = panel(Vec::new());
        p.set_level(Target::Master, 1.0, true);
        assert_eq!(rx.try_recv().unwrap().endpoint, "");
        // A headset takes over in the middle of a drag, with a reading older than the change.
        p.drag = Some(Target::Master);
        p.accept(Snapshot { endpoint: "headset".into(), device: Some("Headset".into()), master: Some((0.2, false)), ..Default::default() });
        assert_eq!((p.master, p.drag.is_none()), (Some((0.2, false)), true));
        p.set_level(Target::Master, 0.3, true);
        assert_eq!(rx.try_recv().unwrap().endpoint, "headset");
    }

    #[test]
    fn a_drag_sends_its_values_and_does_not_click_what_it_ends_on() {
        let (mut p, rx) = panel(vec![app(1, "a", true)]);
        let (mute, slider) = MixerPanel::line(MixerPanel::master_rect(R));
        p.pressed = p.hit(R, mid(slider));
        p.drag = Some(Target::Master);
        p.drag_to(Target::Master, R, Pt { x: slider.right() + 50.0, y: slider.cy() });
        assert_eq!(p.master, Some((1.0, false)));
        p.drag_to(Target::Master, R, Pt { x: slider.x - 50.0, y: slider.cy() });
        assert_eq!(p.master, Some((0.0, false)));
        let sent: Vec<Change> = rx.try_iter().map(|c| c.change).collect();
        assert_eq!(sent, [Change::Level(1.0), Change::Level(0.0)]);
        assert_eq!(p.hit(R, mid(mute)).filter(|h| p.pressed.as_ref() == Some(h)), None);
    }

    #[test]
    fn the_wheel_changes_its_row_and_a_long_list_keeps_name_lines_for_scrolling() {
        let (mut p, _rx) = panel(vec![app(1, "a", true)]);
        let name = |p: &MixerPanel| {
            let row = p.app_rect(p.view(R), 0);
            Pt { x: row.cx(), y: row.y + 8.0 }
        };
        let one = Some(Target::App(AppKey::Pid(1)));
        assert_eq!(p.wheel_target(R, name(&p)), one);
        assert_eq!(p.wheel_target(R, mid(MixerPanel::master_rect(R))), Some(Target::Master));
        let many = (1..=8).map(|i| app(i, &format!("app{i}"), false)).collect();
        p.accept(Snapshot { device: Some("s".into()), master: Some((0.5, false)), apps: many, apps_failed: false, seq: 0, endpoint: String::new() });
        assert!(p.overflows() && p.view(R).h == VIEW_MAX);
        assert_eq!(p.wheel_target(R, name(&p)), None);
        assert_eq!(p.wheel_target(R, mid(MixerPanel::app_line(p.app_rect(p.view(R), 0)))), one);
    }

    #[test]
    fn empty_states_say_why() {
        let (tx, _rx) = channel();
        let mut p = MixerPanel::with(Flow::Output, 4, 1, tx);
        assert_eq!(p.apps_note(), Some("Reading\u{2026}"));
        p.accept(Snapshot::default());
        assert_eq!((p.apps_note(), p.master), (None, None));
        assert!(p.gone());
        p.accept(Snapshot { device: Some("s".into()), apps: vec![system()], ..Default::default() });
        assert_eq!(p.apps_note(), Some("No app is playing sound"));
    }

    /// Draws both popups with made-up content when `SUIDOCK_FRAMES` names a folder.
    #[test]
    #[ignore]
    fn popup_snapshots() {
        let Some(dir) = std::env::var_os("SUIDOCK_FRAMES").map(std::path::PathBuf::from) else { return };
        let gpu = crate::render::Gpu::new(false).unwrap();
        let cfg = crate::config::Config::default();
        let t = crate::theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = Env {
            t: &t,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: Default::default(),
            scale: 1.0,
            bar: cfg.bar_height(),
            icon: cfg.icon_size(),
            edge: cfg.edge,
            monitor: Default::default(),
            window: Default::default(),
            primary: true,
            multi: false,
            dock: None,
        };
        let dev = |name: &str, is_default| OutDevice { id: name.into(), name: name.into(), form_factor: 1, is_default };
        let many = ["Music player", "A browser with a very long name that has to be cut short", "Chat", "Game", "Video", "Recorder"];
        let many = many.iter().enumerate().map(|(i, n)| App { muted: i == 2, ..app(i as u32 + 1, n, i < 2) }).chain([system()]).collect();
        let (mut mixer, _a) = panel(many);
        mixer.devices = vec![dev("Speakers", true), dev("Headset", false)];
        mixer.hover = Some(Hit::Settings);
        let (mut quiet, _b) = panel(vec![system()]);
        quiet.devices = vec![dev("Speakers", true)];
        let (tx, _c) = channel();
        let mut mic = MixerPanel::with(Flow::Input, 4, 1, tx);
        mic.accept(Snapshot { device: Some("Microphone (USB)".into()), master: Some((0.7, false)), ..Default::default() });
        mic.devices = vec![dev("Microphone (USB)", true), dev("Webcam", false)];
        let (tx, _d) = channel();
        let mut none = MixerPanel::with(Flow::Input, 4, 1, tx);
        none.accept(Snapshot::default());
        for (name, p) in [("mixer", mixer), ("quiet", quiet), ("mic", mic), ("nomic", none)] {
            let (w, h) = p.size(&env);
            let r = Rect::new(0.0, 0.0, w, h);
            let target = crate::dock::pulse::render_check::Target::new(&gpu, w as u32, h as u32, 1.0);
            target.paint(&gpu, None, &|cv| {
                cv.fill_rect(r, t.surface_solid);
                p.draw(&mut Canvas::new(&gpu, 1.0), r, &env);
            });
            std::fs::write(dir.join(format!("{name}_{}x{}.bgra", w as u32, h as u32)), target.pixels(&gpu)).unwrap();
        }
    }
}
