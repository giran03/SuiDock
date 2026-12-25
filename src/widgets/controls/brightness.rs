//! Brightness: wheel changes every monitor by 5 %, click opens a panel with one slider each.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN, VK_TAB};

use super::icon;
use crate::app;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::display::{self, DisplaySnap, MonInfo};
use crate::widgets::{icon_cell, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};

const DEFAULT_PCT: u8 = 50;
/// How long a slider's pre-edit initial value is kept for quick reset before expiring.
const INITIAL_TTL: Duration = Duration::from_secs(5 * 60);
const PANEL_W: f32 = 320.0;
const LABEL_H: f32 = 20.0;
const BLOCK: f32 = LABEL_H + ui::ROW + 6.0;
const VALUE_W: f32 = 60.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub show_percent: bool,
    pub wheel_step: u32,
    pub wheel_enabled: bool,
    pub invert_wheel: bool,
    /// Per-monitor scroll wheel targets keyed by `MonInfo::name` (absent = enabled).
    pub wheel_monitors: std::collections::BTreeMap<String, bool>,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            show_percent: false,
            wheel_step: 4,
            wheel_enabled: true,
            invert_wheel: false,
            wheel_monitors: Default::default(),
        }
    }
}

impl Opts {
    /// Whether scroll-wheel adjustments apply to `monitor_name`.
    pub fn targets_monitor(&self, monitor_name: &str) -> bool {
        self.wheel_monitors.get(monitor_name).copied().unwrap_or(true)
    }

    /// Enables or disables scroll-wheel adjustments for `monitor_name`.
    pub fn set_target_monitor(&mut self, monitor_name: &str, on: bool) {
        if on {
            self.wheel_monitors.remove(monitor_name);
        } else {
            self.wheel_monitors.insert(monitor_name.to_string(), false);
        }
    }
}

type Shared = Rc<RefCell<Vec<MonInfo>>>;

/// Percent after a wheel movement of `notches` (one step per call direction) of `step`
/// percent (1..=20), clamped.
pub fn stepped_by(pct: u8, notches: f32, step: u32) -> u8 {
    let dir = if notches > 0.0 { 1 } else if notches < 0.0 { -1 } else { 0 };
    (pct as i32 + dir * step.clamp(1, 20) as i32).clamp(0, 100) as u8
}

pub struct Brightness {
    mons: Shared,
    opts: Opts,
    loaded: bool,
}

impl Brightness {
    pub fn new() -> Self {
        Brightness { mons: Rc::new(RefCell::new(Vec::new())), opts: Opts::default(), loaded: false }
    }

    fn save_opts(&self) {
        let o = self.opts.clone();
        app::update_config(move |c| c.set_opt(Kind::Brightness.id(), &o));
    }
}

impl Widget for Brightness {
    fn kind(&self) -> Kind {
        Kind::Brightness
    }

    fn attach(&mut self, env: &Env) {
        self.opts = env.cfg.opt::<Opts>(Kind::Brightness.id());
        display::query();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        if !self.loaded || self.mons.borrow().is_empty() {
            return 0.0;
        }
        if self.opts.show_percent && !self.mons.borrow().is_empty() {
            return icon_cell(env) + env.measure("100%", Font::Text, 12.0, 600) + 6.0;
        }
        icon_cell(env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        if self.opts.show_percent {
            let mons = self.mons.borrow();
            let shown = mons.iter().find(|m| self.opts.targets_monitor(&m.name)).or_else(|| mons.first());
            if let Some(first) = shown {
                let cell = icon_cell(env);
                cv.icon("brightness_6", r.x + cell / 2.0, r.cy(), env.icon, env.t.icon(), false);
                let pct = format!("{}%", first.pct);
                cv.text(&pct, Rect::new(r.x + cell, r.y, (r.w - cell - 4.0).max(0.0), r.h), 12.0, 600, env.t.text, Align::Leading);
                return;
            }
        }
        icon(cv, r, env, "brightness_6", env.t.icon(), false);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left {
            display::query();
            panel::open(Kind::Brightness, Box::new(BrightnessPanel {
                mons: self.mons.clone(),
                hover: None,
                hover_reset: None,
                drag: None,
                drag_raw: None,
                edit: None,
                value_clicks: Default::default(),
                slider_clicks: Default::default(),
                slider_drag_start: None,
                initials: Vec::new(),
                sliders: RefCell::default(),
                anim_frame: None,
            }));
        }
        false
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> bool {
        if !self.opts.wheel_enabled {
            return false;
        }
        let eff_delta = if self.opts.invert_wheel { -delta } else { delta };
        let mut mons = self.mons.borrow_mut();
        let mut any = false;
        for (i, m) in mons.iter_mut().enumerate() {
            if !self.opts.targets_monitor(&m.name) {
                continue;
            }
            m.pct = stepped_by(m.pct, eff_delta, self.opts.wheel_step);
            display::set(i, m.pct);
            any = true;
        }
        any
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let mons = self.mons.borrow();
        let targeted: Vec<&MonInfo> = mons.iter().filter(|m| self.opts.targets_monitor(&m.name)).collect();
        if targeted.len() == 1 {
            let m = targeted[0];
            return Some(format!("Brightness ({}) · {}%", m.name, m.pct));
        }
        let first = targeted.first().copied().or_else(|| mons.first())?;
        Some(format!("Brightness · {}%", first.pct))
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Event(Event::Data { data, .. }) => {
                let Some(DisplaySnap(list)) = data.downcast_ref::<DisplaySnap>() else { return false };
                let changed = !self.loaded || *self.mons.borrow() != *list;
                self.loaded = true;
                *self.mons.borrow_mut() = list.clone();
                if changed {
                    panel::refresh();
                }
                changed
            }
            Note::Display | Note::Setting => {
                let before = self.opts.clone();
                self.opts = env.cfg.opt::<Opts>(Kind::Brightness.id());
                before != self.opts
            }
            _ => false,
        }
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        vec![
            MenuItem::new(0, "Show percentage", self.opts.show_percent),
            MenuItem::new(1, "Scroll wheel adjusts brightness", self.opts.wheel_enabled),
        ]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        match id {
            0 => self.opts.show_percent = !self.opts.show_percent,
            1 => self.opts.wheel_enabled = !self.opts.wheel_enabled,
            _ => return false,
        }
        self.save_opts();
        true
    }
}

struct BrightnessPanel {
    mons: Shared,
    hover: Option<usize>,
    hover_reset: Option<usize>,
    drag: Option<usize>,
    drag_raw: Option<(usize, f32)>,
    /// The monitor whose percentage is being typed.
    edit: Option<(usize, ui::NumberEdit)>,
    value_clicks: ui::DoubleClick<usize>,
    slider_clicks: ui::DoubleClick<usize>,
    slider_drag_start: Option<Pt>,
    initials: Vec<(usize, u8, Instant)>,
    sliders: RefCell<Vec<ui::SliderAnim>>,
    anim_frame: Option<Instant>,
}

impl BrightnessPanel {
    fn reset_rect(r: Rect, i: usize) -> Rect {
        let y = r.y + ui::PAD + i as f32 * BLOCK + LABEL_H + (ui::ROW - 24.0) / 2.0;
        Rect::new(r.x + ui::PAD, y, 24.0, 24.0)
    }

    fn slider_rect(r: Rect, i: usize) -> Rect {
        Rect::new(r.x + ui::PAD + 28.0, r.y + ui::PAD + i as f32 * BLOCK + LABEL_H, r.w - 2.0 * ui::PAD - 28.0, ui::ROW)
    }

    fn reset_hit(&self, r: Rect, at: Pt) -> Option<usize> {
        (0..self.mons.borrow().len()).find(|&i| Self::reset_rect(r, i).contains(at))
    }

    /// The percentage above a slider; double-click it to type one.
    fn value_rect(r: Rect, i: usize) -> Rect {
        let s = Self::slider_rect(r, i);
        Rect::new(s.right() - VALUE_W, s.y - LABEL_H, VALUE_W, LABEL_H)
    }

    fn value_hit(&self, r: Rect, at: Pt) -> Option<usize> {
        (0..self.mons.borrow().len()).find(|&i| Self::value_rect(r, i).contains(at))
    }

    fn hit(&self, r: Rect, at: Pt) -> Option<usize> {
        (0..self.mons.borrow().len()).find(|&i| {
            let s = Self::slider_rect(r, i);
            at.y >= s.y - LABEL_H && at.y < s.y + s.h + 4.0
        })
    }

    fn prune_initials(&mut self) {
        self.initials.retain(|(_, _, t)| t.elapsed() < INITIAL_TTL);
    }

    fn record_initial(&mut self, i: usize, pct: u8) {
        self.prune_initials();
        if !self.initials.iter().any(|(idx, _, _)| *idx == i) {
            self.initials.push((i, pct, Instant::now()));
        }
    }

    fn take_initial(&mut self, i: usize) -> Option<u8> {
        self.prune_initials();
        let idx = self.initials.iter().position(|(k, _, _)| *k == i)?;
        Some(self.initials.swap_remove(idx).1)
    }

    fn reset_slider(&mut self, i: usize) {
        let target = self.take_initial(i).unwrap_or(DEFAULT_PCT);
        let _ = self.set(i, target);
    }

    fn apply(&mut self, i: usize, r: Rect, at: Pt) -> Reply {
        let cur = self.mons.borrow().get(i).map(|m| m.pct);
        if let Some(cur) = cur {
            self.record_initial(i, cur);
        }
        let raw = ui::slider_raw_value(Self::slider_rect(r, i), at, true);
        let prev = self.drag_raw;
        self.drag_raw = Some((i, raw));
        let pct = (raw.clamp(0.0, 1.0) * 100.0).round() as u8;
        match self.set_preview(i, pct) {
            Reply::None if prev != self.drag_raw => Reply::Redraw,
            reply => reply,
        }
    }

    /// Updates the in-memory percentage for live UI feedback without sending DDC/CI commands mid-drag.
    fn set_preview(&mut self, i: usize, pct: u8) -> Reply {
        let mut mons = self.mons.borrow_mut();
        let Some(m) = mons.get_mut(i) else { return Reply::None };
        if m.pct == pct {
            return Reply::None;
        }
        m.pct = pct;
        Reply::Redraw
    }

    fn commit_drag(&mut self) -> bool {
        self.drag_raw = None;
        self.slider_drag_start = None;
        let Some(i) = self.drag.take() else {
            return false;
        };
        if let Some(m) = self.mons.borrow().get(i) {
            display::set(i, m.pct);
        }
        true
    }

    fn set(&mut self, i: usize, pct: u8) -> Reply {
        let mut mons = self.mons.borrow_mut();
        let Some(m) = mons.get_mut(i) else { return Reply::None };
        if m.pct == pct {
            return Reply::None;
        }
        m.pct = pct;
        display::set(i, pct);
        Reply::Redraw
    }

    /// Closes the number editor, keeping what was typed.
    fn commit_edit(&mut self) {
        if let Some((i, edit)) = self.edit.take() {
            if let Some(v) = edit.value(0.0, 100.0, 0) {
                let cur = self.mons.borrow().get(i).map(|m| m.pct);
                if let Some(cur) = cur {
                    self.record_initial(i, cur);
                }
                self.set(i, v as u8);
            }
        }
    }
}

impl Panel for BrightnessPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (PANEL_W, 2.0 * ui::PAD + self.mons.borrow().len().max(1) as f32 * BLOCK - 6.0)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let mons = self.mons.borrow();
        let mut sliders = self.sliders.borrow_mut();
        while sliders.len() < mons.len() {
            let v = mons[sliders.len()].pct as f32 / 100.0;
            sliders.push(ui::SliderAnim::new(v));
        }
        sliders.truncate(mons.len());
        let animated = crate::sys::animations_enabled();
        for (i, m) in mons.iter().enumerate() {
            let s = Self::slider_rect(r, i);
            ui::caption(cv, Rect::new(s.x + 4.0, s.y - LABEL_H, s.w - VALUE_W - 12.0, LABEL_H), &m.name, env);
            let vr = Self::value_rect(r, i);
            match self.edit.as_ref().filter(|e| e.0 == i) {
                Some((_, edit)) => {
                    ui::caption(cv, Rect::new(vr.x - 76.0, vr.y, 72.0, vr.h), "0 to 100", env);
                    edit.draw(cv, vr, env);
                }
                None => cv.text(&format!("{}%", m.pct), Rect { w: vr.w - 4.0, ..vr }, ui::SMALL, 500, env.t.text3, Align::Trailing),
            }
            let rr = Self::reset_rect(r, i);
            let reset_hovered = self.hover_reset == Some(i);
            if reset_hovered {
                cv.fill_rrect(rr, crate::theme::RADIUS_SM, env.t.surface3);
            }
            cv.icon("restart_alt", rr.cx(), rr.cy(), 15.0, if reset_hovered { env.t.text } else { env.t.text3 }, false);
            let active = self.drag == Some(i);
            let draw_val = if active {
                self.drag_raw.filter(|(idx, _)| *idx == i).map_or(m.pct as f32 / 100.0, |(_, raw)| raw)
            } else {
                m.pct as f32 / 100.0
            };
            sliders[i].aim(draw_val, self.hover == Some(i), active, animated);
            ui::slider_styled(cv, s, sliders[i].state(), Some("brightness_6"), env);
        }
    }

    fn press(&mut self, at: Pt, r: Rect, _env: &Env) -> Reply {
        let over_value = self.value_hit(r, at);
        let mut committed = false;
        if let Some(i) = self.edit.as_ref().map(|e| e.0) {
            if over_value == Some(i) {
                return Reply::None;
            }
            self.commit_edit();
            committed = true;
        }
        // A press on the percentage must not move the slider under it.
        if over_value.is_some() {
            return Reply::redraw(committed);
        }
        if let Some(i) = self.reset_hit(r, at) {
            self.drag = None;
            self.drag_raw = None;
            self.slider_drag_start = None;
            self.slider_clicks.reset();
            self.reset_slider(i);
            return Reply::Redraw;
        }
        match self.hit(r, at) {
            Some(i) => {
                let s = Self::slider_rect(r, i);
                let pct = self.mons.borrow().get(i).map_or(0.0, |m| m.pct as f32 / 100.0);
                if ui::slider_handle_hit(s, pct, true, at) {
                    if self.slider_clicks.click(i) {
                        self.drag = None;
                        self.drag_raw = None;
                        self.slider_drag_start = None;
                        self.reset_slider(i);
                        return Reply::Redraw;
                    }
                    self.drag = Some(i);
                    self.slider_drag_start = Some(at);
                    return Reply::redraw(committed);
                }
                self.slider_clicks.reset();
                self.drag = Some(i);
                self.slider_drag_start = None;
                match self.apply(i, r, at) {
                    Reply::None => Reply::redraw(committed),
                    reply => reply,
                }
            }
            None => Reply::redraw(committed),
        }
    }

    fn drag(&mut self, at: Pt, r: Rect, _env: &Env) -> Reply {
        if let Some(s) = self.slider_drag_start {
            if (at.x - s.x).hypot(at.y - s.y) <= 8.0 {
                return Reply::None;
            }
            self.slider_drag_start = None;
            self.slider_clicks.reset();
        }
        match self.drag {
            Some(i) => self.apply(i, r, at),
            None => Reply::None,
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if self.commit_drag() {
            return Reply::Redraw;
        }
        if btn != Btn::Left || self.edit.is_some() {
            return Reply::None;
        }
        let Some(i) = self.value_hit(r, at) else { return Reply::None };
        if !self.value_clicks.click(i) {
            return Reply::None;
        }
        let Some(pct) = self.mons.borrow().get(i).map(|m| m.pct) else { return Reply::None };
        self.edit = Some((i, ui::NumberEdit::new(&pct.to_string())));
        Reply::Redraw
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        let Some((_, edit)) = self.edit.as_mut() else { return Reply::None };
        // While typing, Esc drops the number instead of closing the popup.
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE => self.edit = None,
            VK_RETURN | VK_TAB => self.commit_edit(),
            _ => edit.key(vk, mods),
        }
        Reply::Redraw
    }

    fn char(&mut self, ch: char, _env: &Env) -> Reply {
        Reply::redraw(self.edit.as_mut().is_some_and(|(_, edit)| edit.char(ch)))
    }

    fn release(&mut self, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        Reply::redraw(self.commit_drag())
    }

    fn cancel(&mut self, _env: &Env) -> Reply {
        Reply::redraw(self.commit_drag())
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let hr = at.and_then(|p| self.reset_hit(r, p));
        let h = if hr.is_some() { None } else { at.and_then(|p| self.hit(r, p)) };
        let changed = h != self.hover || hr != self.hover_reset;
        self.hover = h;
        self.hover_reset = hr;
        Reply::redraw(changed)
    }

    fn animating(&self) -> bool {
        self.sliders.borrow().iter().any(|s| s.animating())
    }

    fn step(&mut self, _env: &Env) -> bool {
        let now = Instant::now();
        let dt = self.anim_frame.map_or(1.0 / 60.0, |t| now.duration_since(t).as_secs_f32()).min(0.05);
        let (mut moved, mut active) = (false, false);
        for s in self.sliders.get_mut() {
            moved |= s.step(dt);
            active |= s.animating();
        }
        self.anim_frame = active.then_some(now);
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_steps_by_five_and_clamps() {
        assert_eq!(stepped_by(50, 1.0, 5), 55);
        assert_eq!(stepped_by(50, -3.0, 5), 45);
        assert_eq!(stepped_by(98, 1.0, 5), 100);
        assert_eq!(stepped_by(2, -1.0, 5), 0);
        assert_eq!(stepped_by(40, 0.0, 5), 40);
        assert_eq!(stepped_by(50, 1.0, 4), 54);
        assert_eq!(stepped_by(50, -1.0, 10), 40);
    }

    #[test]
    fn opts_default_and_serde() {
        let o: Opts = serde_json::from_str("{}").unwrap();
        assert_eq!(o, Opts::default());
        assert!(!o.show_percent);
        assert_eq!(o.wheel_step, 4);
        assert!(o.wheel_enabled);
        assert!(!o.invert_wheel);
        assert!(o.targets_monitor("DELL U2723QE"));

        let mut custom = Opts { show_percent: true, wheel_step: 5, wheel_enabled: false, invert_wheel: true, ..Default::default() };
        custom.set_target_monitor("DELL U2723QE", false);
        assert!(!custom.targets_monitor("DELL U2723QE"));
        assert!(custom.targets_monitor("Built-in display"));
        let json = serde_json::to_string(&custom).unwrap();
        let back: Opts = serde_json::from_str(&json).unwrap();
        assert_eq!(custom, back);
    }
}
