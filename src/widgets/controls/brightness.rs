//! Brightness: wheel changes every monitor by 5 %, click opens a panel with one slider each.

use std::cell::RefCell;
use std::rc::Rc;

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

const STEP: i32 = 5;
const PANEL_W: f32 = 320.0;
const LABEL_H: f32 = 20.0;
const BLOCK: f32 = LABEL_H + ui::ROW + 6.0;
const VALUE_W: f32 = 60.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub show_percent: bool,
    pub wheel_step: u32,
}

impl Default for Opts {
    fn default() -> Self {
        Self { show_percent: false, wheel_step: 4 }
    }
}

type Shared = Rc<RefCell<Vec<MonInfo>>>;

/// Percent after a wheel movement of `notches` (one step per call direction), clamped.
pub fn stepped(pct: u8, notches: f32) -> u8 {
    let dir = if notches > 0.0 { 1 } else if notches < 0.0 { -1 } else { 0 };
    (pct as i32 + dir * STEP).clamp(0, 100) as u8
}

/// Percent after a wheel movement of `notches` using a custom step (1..=20), clamped.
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
        if self.opts.show_percent {
            icon_cell(env) + env.measure("100%", Font::Text, 12.0, 600) + 6.0
        } else {
            icon_cell(env)
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        if self.opts.show_percent {
            let cell = icon_cell(env);
            cv.icon("brightness_6", r.x + cell / 2.0, r.cy(), env.icon, env.t.text, false);
            if let Some(first) = self.mons.borrow().first() {
                let pct = format!("{}%", first.pct);
                cv.text(&pct, Rect::new(r.x + cell, r.y, (r.w - cell - 4.0).max(0.0), r.h), 12.0, 600, env.t.text, Align::Leading);
            }
        } else {
            icon(cv, r, env, "brightness_6", env.t.text, false);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left {
            display::query();
            panel::open(Kind::Brightness, Box::new(BrightnessPanel { mons: self.mons.clone(), hover: None, drag: None, edit: None, value_clicks: Default::default() }));
        }
        false
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> bool {
        let mut mons = self.mons.borrow_mut();
        for (i, m) in mons.iter_mut().enumerate() {
            m.pct = stepped_by(m.pct, delta, self.opts.wheel_step);
            display::set(i, m.pct);
        }
        !mons.is_empty()
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let mons = self.mons.borrow();
        let first = mons.first()?;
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
            MenuItem::separator(),
            MenuItem::new(10, "Wheel step: 1%", self.opts.wheel_step == 1),
            MenuItem::new(11, "Wheel step: 2%", self.opts.wheel_step == 2),
            MenuItem::new(12, "Wheel step: 4%", self.opts.wheel_step == 4),
            MenuItem::new(13, "Wheel step: 5%", self.opts.wheel_step == 5),
            MenuItem::new(14, "Wheel step: 10%", self.opts.wheel_step == 10),
        ]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        match id {
            0 => self.opts.show_percent = !self.opts.show_percent,
            10 => self.opts.wheel_step = 1,
            11 => self.opts.wheel_step = 2,
            12 => self.opts.wheel_step = 4,
            13 => self.opts.wheel_step = 5,
            14 => self.opts.wheel_step = 10,
            _ => return false,
        }
        self.save_opts();
        true
    }
}

struct BrightnessPanel {
    mons: Shared,
    hover: Option<usize>,
    drag: Option<usize>,
    /// The monitor whose percentage is being typed.
    edit: Option<(usize, ui::NumberEdit)>,
    value_clicks: ui::DoubleClick<usize>,
}

impl BrightnessPanel {
    fn slider_rect(r: Rect, i: usize) -> Rect {
        Rect::new(r.x + ui::PAD, r.y + ui::PAD + i as f32 * BLOCK + LABEL_H, r.w - 2.0 * ui::PAD, ui::ROW)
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

    fn apply(&mut self, i: usize, r: Rect, at: Pt) -> Reply {
        let pct = (ui::slider_value(Self::slider_rect(r, i), at, true) * 100.0).round() as u8;
        self.set(i, pct)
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
            ui::slider(cv, s, m.pct as f32 / 100.0, Some("brightness_6"), env);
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
        match self.hit(r, at) {
            Some(i) => {
                self.drag = Some(i);
                match self.apply(i, r, at) {
                    Reply::None => Reply::redraw(committed),
                    reply => reply,
                }
            }
            None => Reply::redraw(committed),
        }
    }

    fn drag(&mut self, at: Pt, r: Rect, _env: &Env) -> Reply {
        match self.drag {
            Some(i) => self.apply(i, r, at),
            None => Reply::None,
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        let dragged = self.drag.take().is_some();
        if dragged || btn != Btn::Left || self.edit.is_some() {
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

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(r, p));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_steps_by_five_and_clamps() {
        assert_eq!(stepped(50, 1.0), 55);
        assert_eq!(stepped(50, -3.0), 45);
        assert_eq!(stepped(98, 1.0), 100);
        assert_eq!(stepped(2, -1.0), 0);
        assert_eq!(stepped(40, 0.0), 40);
        assert_eq!(stepped_by(50, 1.0, 4), 54);
        assert_eq!(stepped_by(50, -1.0, 10), 40);
    }

    #[test]
    fn opts_default_and_serde() {
        let o: Opts = serde_json::from_str("{}").unwrap();
        assert_eq!(o, Opts::default());
        assert!(!o.show_percent);
        assert_eq!(o.wheel_step, 4);

        let custom = Opts { show_percent: true, wheel_step: 5 };
        let json = serde_json::to_string(&custom).unwrap();
        let back: Opts = serde_json::from_str(&json).unwrap();
        assert_eq!(custom, back);
    }
}
