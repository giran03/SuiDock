//! Audio output switcher and microphone mute (sensors/audio.rs).

use std::cell::RefCell;
use std::rc::Rc;

use super::{icon, open_settings, ControlOpts};
use crate::app;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::audio::{self, Audio, CaptureMeter, MicMsg, OutDevice, OutMsg};
use crate::widgets::{icon_cell, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};

const PANEL_W: f32 = 340.0;
const HEAD_H: f32 = 22.0;

type Devices = Rc<RefCell<Vec<OutDevice>>>;

pub struct AudioOutput {
    audio: Option<Audio>,
    opts: ControlOpts,
    devices: Devices,
}

impl AudioOutput {
    pub fn new() -> Self {
        AudioOutput { audio: None, opts: ControlOpts::default(), devices: Rc::new(RefCell::new(Vec::new())) }
    }

    fn label(&self) -> Option<&str> {
        if !self.opts.show_label {
            return None;
        }
        self.audio.as_ref().map(|a| a.name.as_str()).filter(|n| !n.is_empty())
    }

    fn form_factor(&self) -> u32 {
        let list = self.devices.borrow();
        list.iter().find(|d| d.is_default).map(|d| d.form_factor).or_else(|| self.audio.as_ref().map(|a| a.form_factor)).unwrap_or(10)
    }
}

impl Widget for AudioOutput {
    fn kind(&self) -> Kind {
        Kind::AudioOutput
    }

    fn attach(&mut self, env: &Env) {
        self.opts = env.cfg.opt::<ControlOpts>(Kind::AudioOutput.id());
        if self.audio.is_none() {
            self.audio = Audio::new();
        }
        audio::request_outputs();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        if let Some(lbl) = self.label() {
            let tw = env.measure(lbl, Font::Text, 12.0, 500).min(120.0);
            icon_cell(env) + tw + 6.0
        } else {
            icon_cell(env)
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let ic = audio::output_icon(self.form_factor());
        if let Some(lbl) = self.label() {
            let cell = icon_cell(env);
            cv.icon(ic, r.x + cell / 2.0, r.cy(), env.icon, env.t.text, false);
            cv.text(lbl, Rect::new(r.x + cell, r.y, (r.w - cell - 6.0).max(0.0), r.h), 12.0, 500, env.t.text, Align::Leading);
        } else {
            icon(cv, r, env, ic, env.t.text, false);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left {
            audio::request_outputs();
            panel::open(Kind::AudioOutput, Box::new(OutputPanel { devices: self.devices.clone(), hover: None }));
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let name = self.audio.as_ref().map(|a| a.name.clone()).filter(|n| !n.is_empty())?;
        Some(format!("Output · {name}"))
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Event(Event::AudioDeviceChanged) => {
                if let Some(a) = &mut self.audio {
                    a.rebind();
                }
                audio::request_outputs();
                true
            }
            Note::Event(Event::Data { data, .. }) => match data.downcast_ref::<OutMsg>() {
                Some(OutMsg::List(list)) => {
                    let changed = *self.devices.borrow() != *list;
                    *self.devices.borrow_mut() = list.clone();
                    if changed {
                        panel::refresh();
                    }
                    changed
                }
                Some(OutMsg::Failed) => {
                    open_settings("ms-settings:sound");
                    false
                }
                None => false,
            },
            Note::Display | Note::Setting => {
                let before = self.opts.clone();
                self.opts = env.cfg.opt::<ControlOpts>(Kind::AudioOutput.id());
                before != self.opts
            }
            _ => false,
        }
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        vec![
            MenuItem::new(0, "Open sound settings", false),
            MenuItem::new(1, "Show device name", self.opts.show_label),
        ]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        match id {
            0 => {
                open_settings("ms-settings:sound");
                false
            }
            1 => {
                self.opts.show_label = !self.opts.show_label;
                let o = self.opts.clone();
                app::update_config(move |c| c.set_opt(Kind::AudioOutput.id(), &o));
                true
            }
            _ => false,
        }
    }
}

struct OutputPanel {
    devices: Devices,
    hover: Option<usize>,
}

impl OutputPanel {
    fn row_rect(r: Rect, i: usize) -> Rect {
        Rect::new(r.x + ui::PAD, r.y + ui::PAD + HEAD_H + i as f32 * ui::ROW, r.w - 2.0 * ui::PAD, ui::ROW)
    }

    fn hit(&self, r: Rect, at: Pt) -> Option<usize> {
        (0..self.devices.borrow().len()).find(|&i| Self::row_rect(r, i).contains(at))
    }
}

impl Panel for OutputPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (PANEL_W, 2.0 * ui::PAD + HEAD_H + self.devices.borrow().len().max(1) as f32 * ui::ROW)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        ui::caption(cv, Rect::new(r.x + ui::PAD + 4.0, r.y + ui::PAD, r.w - 2.0 * ui::PAD, HEAD_H), "Output device", env);
        let list = self.devices.borrow();
        if list.is_empty() {
            ui::caption(cv, Self::row_rect(r, 0).inset(10.0, 0.0), "No output devices", env);
        }
        for (i, d) in list.iter().enumerate() {
            let rr = Self::row_rect(r, i);
            let row = Rect { w: rr.w - 28.0, ..rr };
            ui::row(cv, row, Some(audio::output_icon(d.form_factor)), &d.name, None, self.hover == Some(i), env);
            if d.is_default {
                cv.icon("check", rr.right() - 16.0, rr.cy(), 18.0, env.t.accent, false);
            }
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        let Some(i) = self.hit(r, at) else { return Reply::None };
        let mut list = self.devices.borrow_mut();
        let id = list[i].id.clone();
        for (j, d) in list.iter_mut().enumerate() {
            d.is_default = j == i;
        }
        audio::set_default_output(id);
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(r, p));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MicOpts {
    pub level_ring: bool,
    pub muted_pill: bool,
}

impl Default for MicOpts {
    fn default() -> Self {
        Self { level_ring: true, muted_pill: true }
    }
}

pub struct Microphone {
    audio: Option<Audio>,
    meter: CaptureMeter,
    opts: MicOpts,
    muted: bool,
    in_use: bool,
    level: f32,
}

impl Microphone {
    pub fn new() -> Self {
        Microphone { audio: None, meter: CaptureMeter::default(), opts: MicOpts::default(), muted: false, in_use: false, level: 0.0 }
    }

    fn sync(&mut self) {
        if let Some((_, m)) = self.audio.as_ref().and_then(|a| a.state()) {
            self.muted = m;
        }
    }
}

impl Widget for Microphone {
    fn kind(&self) -> Kind {
        Kind::Microphone
    }

    fn attach(&mut self, env: &Env) {
        self.opts = env.cfg.opt(Kind::Microphone.id());
        if self.audio.is_none() {
            self.audio = Audio::capture();
        }
        audio::watch_mic_usage();
        self.sync();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        icon_cell(env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let opts = self.opts;
        let present = self.audio.as_ref().is_some_and(|a| a.has_device());
        if self.muted && present && opts.muted_pill {
            cv.fill_rrect(r.inset(3.0, 6.0), crate::theme::RADIUS_MD, t.danger.a(0.18));
        }
        if self.in_use && !self.muted && opts.level_ring && self.level > 0.01 {
            let rad = ((env.icon * 0.65).min(r.h * 0.5 - 3.0)).max(9.0);
            cv.stroke_circle(r.cx(), r.cy(), rad, t.surface3, 2.0);
            cv.arc(r.cx(), r.cy(), rad, 0.0, self.level.clamp(0.0, 1.0), t.accent, 2.0);
        }
        let color = if !present { t.text3 } else if self.muted { t.danger } else { t.text };
        icon(cv, r, env, if self.muted { "mic_off" } else { "mic" }, color, false);
        if self.in_use {
            cv.fill_circle(r.cx() + env.icon / 2.0 - 1.0, r.cy() - env.icon / 2.0 + 3.0, 3.0, t.accent);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let Some(a) = &self.audio else { return false };
        if !a.has_device() {
            return false;
        }
        self.muted = !self.muted;
        a.set_muted(self.muted);
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let a = self.audio.as_ref()?;
        if !a.has_device() {
            return Some("Microphone · none found".into());
        }
        let mut s = format!("{} · {}", if a.name.is_empty() { "Microphone" } else { &a.name }, if self.muted { "muted" } else { "on" });
        if self.in_use {
            s.push_str(" · in use");
        }
        Some(s)
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        (self.in_use && !self.muted && self.opts.level_ring).then_some(80)
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        if matches!(n, Note::Setting) {
            let next = env.cfg.opt(Kind::Microphone.id());
            let changed = self.opts != next;
            self.opts = next;
            if !self.opts.level_ring {
                self.level = 0.0;
                self.meter.reset();
            }
            return changed;
        }
        if matches!(n, Note::Tick) {
            if self.in_use && !self.muted && self.opts.level_ring {
                let raw = self.meter.peak();
                let raw = if raw.is_finite() { raw.clamp(0.0, 1.0) } else { 0.0 };
                let next = self.level * 0.55 + raw * 0.45;
                let changed = (next - self.level).abs() > 0.015;
                self.level = next;
                return changed;
            }
            if self.level > 0.0 {
                self.level = 0.0;
                return true;
            }
            return false;
        }
        let Note::Event(Event::Data { data, .. }) = n else { return false };
        match data.downcast_ref::<MicMsg>() {
            Some(MicMsg::State { muted }) => {
                let changed = self.muted != *muted;
                self.muted = *muted;
                if self.muted {
                    self.level = 0.0;
                }
                changed
            }
            Some(MicMsg::DeviceChanged) => {
                self.meter.reset();
                if let Some(a) = &mut self.audio {
                    a.rebind();
                }
                self.sync();
                true
            }
            Some(MicMsg::InUse(b)) => {
                let changed = self.in_use != *b;
                self.in_use = *b;
                if !self.in_use {
                    self.level = 0.0;
                    self.meter.reset();
                }
                changed
            }
            None => false,
        }
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        vec![MenuItem::new(0, "Open sound settings", false)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == 0 {
            open_settings("ms-settings:sound");
        }
        false
    }
}
