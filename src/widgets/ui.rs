//! Panel UI kit: Sui-family controls drawn with `Canvas`, so every panel looks the same.
//! Functions draw and hit-test only; state (hover, values, text) lives in the panel.
//! Sizes are DIPs; colours come from `env.t` (never hard-code colours in a panel).

use std::time::{Duration, Instant};

use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::{Env, Mods};
use crate::anim::Spring;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::theme::{self, C};

/// Outer padding of a panel's content.
pub const PAD: f32 = 14.0;
/// Standard list row height.
pub const ROW: f32 = 36.0;
pub const TITLE: f32 = 15.0;
pub const BODY: f32 = 13.0;
pub const SMALL: f32 = 11.5;
/// Quick-setting tile size.
#[allow(dead_code)]
pub const TILE_W: f32 = 104.0;
#[allow(dead_code)]
pub const TILE_H: f32 = 64.0;

/// Panel heading.
pub fn title(cv: &Canvas, r: Rect, text: &str, env: &Env) {
    cv.text(text, r, TITLE, 600, env.t.text, Align::Leading);
}

/// Small secondary label (section names, units, timestamps).
pub fn caption(cv: &Canvas, r: Rect, text: &str, env: &Env) {
    cv.text(text, r, SMALL, 500, env.t.text3, Align::Leading);
}

#[allow(dead_code)]
pub fn body(cv: &Canvas, r: Rect, text: &str, env: &Env) {
    cv.text(text, r, BODY, 400, env.t.text, Align::Leading);
}

/// Value text, right aligned with tabular-looking mono digits when `mono`.
#[allow(dead_code)]
pub fn value(cv: &Canvas, r: Rect, text: &str, mono: bool, env: &Env) {
    let font = if mono { Font::Mono } else { Font::Text };
    cv.text_font(text, r, font, BODY, 500, env.t.text2, Align::Trailing);
}

pub fn divider(cv: &Canvas, x: f32, y: f32, w: f32, env: &Env) {
    cv.fill_rect(Rect::new(x, y, w, 1.0), env.t.line);
}

/// Hover/pressed background used by rows and buttons.
pub fn hover_fill(cv: &Canvas, r: Rect, hovered: bool, env: &Env) {
    if hovered {
        cv.fill_rrect(r, theme::RADIUS_SM, env.t.surface3);
    }
}

/// List row: optional icon, label, optional right-aligned detail.
pub fn row(cv: &Canvas, r: Rect, icon: Option<&str>, label: &str, detail: Option<&str>, hovered: bool, env: &Env) {
    hover_fill(cv, r, hovered, env);
    let mut x = r.x + 10.0;
    if let Some(i) = icon {
        cv.icon(i, x + 10.0, r.cy(), 18.0, env.t.text2, false);
        x += 30.0;
    }
    let dw = detail.map(|d| cv.measure(d, Font::Text, SMALL, 400) + 10.0).unwrap_or(0.0);
    cv.text(label, Rect::new(x, r.y, (r.right() - x - dw - 8.0).max(0.0), r.h), BODY, 400, env.t.text, Align::Leading);
    if let Some(d) = detail {
        cv.text(d, Rect::new(r.right() - dw - 6.0, r.y, dw, r.h), SMALL, 400, env.t.text3, Align::Trailing);
    }
}

/// Pill button; `primary` uses the accent.
pub fn button(cv: &Canvas, r: Rect, label: &str, icon: Option<&str>, primary: bool, hovered: bool, env: &Env) {
    let t = env.t;
    let (bg, fg) = if primary {
        (if hovered { t.accent_strong } else { t.accent }, t.on_accent)
    } else {
        (if hovered { t.surface3 } else { t.surface2 }, t.text)
    };
    cv.fill_rrect(r, r.h / 2.0, bg);
    if !primary {
        cv.stroke_rrect(r.inset(0.5, 0.5), r.h / 2.0, t.line, 1.0);
    }
    let tw = cv.measure(label, Font::Text, BODY, 500);
    let iw = if icon.is_some() { 22.0 } else { 0.0 };
    let x = r.cx() - (tw + iw) / 2.0;
    if let Some(i) = icon {
        cv.icon(i, x + 8.0, r.cy(), 16.0, fg, false);
    }
    cv.text(label, Rect::new(x + iw, r.y, tw + 2.0, r.h), BODY, 500, fg, Align::Leading);
}

/// Opens a themed confirmation dialog synced to SuiDock's active theme.
pub fn confirm_dialog(
    title: &str,
    message: &str,
    icon: &str,
    confirm_label: &str,
    danger: bool,
    on_confirm: impl FnOnce() + 'static,
) {
    crate::dock::panel::open_modal(Box::new(ConfirmDialog {
        title: title.to_string(),
        message: message.to_string(),
        icon: icon.to_string(),
        confirm_label: confirm_label.to_string(),
        danger,
        has_cancel: true,
        hover: None,
        on_confirm: Some(Box::new(on_confirm)),
    }));
}

/// Opens a themed alert dialog synced to SuiDock's active theme.
pub fn alert_dialog(title: &str, message: &str, icon: &str) {
    crate::dock::panel::open_modal(Box::new(ConfirmDialog {
        title: title.to_string(),
        message: message.to_string(),
        icon: icon.to_string(),
        confirm_label: "OK".to_string(),
        danger: false,
        has_cancel: false,
        hover: None,
        on_confirm: None,
    }));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogBtn {
    Cancel,
    Confirm,
}

struct ConfirmDialog {
    title: String,
    message: String,
    icon: String,
    confirm_label: String,
    danger: bool,
    has_cancel: bool,
    hover: Option<DialogBtn>,
    on_confirm: Option<Box<dyn FnOnce()>>,
}

impl ConfirmDialog {
    fn buttons(&self, r: Rect) -> (Option<Rect>, Rect) {
        let btn_h = 32.0;
        let y = r.bottom() - 16.0 - btn_h;
        let confirm_w = (self.confirm_label.len() as f32 * 7.5 + 36.0).clamp(84.0, 140.0);
        let confirm_r = Rect::new(r.right() - 18.0 - confirm_w, y, confirm_w, btn_h);
        let cancel_r = self.has_cancel.then(|| Rect::new(confirm_r.x - 10.0 - 84.0, y, 84.0, btn_h));
        (cancel_r, confirm_r)
    }

    fn hit(&self, r: Rect, at: Pt) -> Option<DialogBtn> {
        let (cancel_r, confirm_r) = self.buttons(r);
        if confirm_r.contains(at) {
            Some(DialogBtn::Confirm)
        } else if cancel_r.is_some_and(|cr| cr.contains(at)) {
            Some(DialogBtn::Cancel)
        } else {
            None
        }
    }
}

impl crate::dock::panel::Panel for ConfirmDialog {
    fn size(&self, env: &Env) -> (f32, f32) {
        let lines = (env.measure(&self.message, Font::Text, SMALL + 0.5, 400) / 245.0).ceil().clamp(1.0, 7.0);
        (360.0, 114.0 + lines * 18.0)
    }

    fn own_theme(&self) -> bool {
        true
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let badge = Rect::new(r.x + 18.0, r.y + 18.0, 38.0, 38.0);
        let (badge_bg, badge_fg) = if self.danger {
            (t.danger.a(0.14), t.danger)
        } else {
            (t.accent_soft, t.accent)
        };
        cv.fill_rrect(badge, theme::RADIUS_SM, badge_bg);
        cv.icon(&self.icon, badge.cx(), badge.cy(), 20.0, badge_fg, false);

        let tx = badge.right() + 14.0;
        let tw = (r.right() - 18.0 - tx).max(100.0);
        cv.text(&self.title, Rect::new(tx, r.y + 18.0, tw, 22.0), BODY + 1.0, 600, t.text, Align::Leading);
        cv.paragraph(&self.message, Rect::new(tx, r.y + 42.0, tw, r.bottom() - r.y - 104.0), SMALL + 0.5, 400, t.text2);

        let (cancel_r, confirm_r) = self.buttons(r);
        if let Some(cr) = cancel_r {
            button(cv, cr, "Cancel", None, false, self.hover == Some(DialogBtn::Cancel), env);
        }
        let chov = self.hover == Some(DialogBtn::Confirm);
        if self.danger {
            let bg = if chov { t.danger } else { t.danger.a(0.86) };
            cv.fill_rrect(confirm_r, confirm_r.h / 2.0, bg);
            cv.text(&self.confirm_label, confirm_r, BODY, 600, C::rgb(0xffffff), Align::Center);
        } else {
            button(cv, confirm_r, &self.confirm_label, None, true, chov, env);
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> crate::dock::panel::Reply {
        let h = at.and_then(|p| self.hit(r, p));
        let changed = h != self.hover;
        self.hover = h;
        crate::dock::panel::Reply::redraw(changed)
    }

    fn click(&mut self, at: Pt, r: Rect, btn: super::Btn, _mods: super::Mods, _env: &Env) -> crate::dock::panel::Reply {
        if btn != super::Btn::Left {
            return crate::dock::panel::Reply::None;
        }
        match self.hit(r, at) {
            Some(DialogBtn::Confirm) => {
                if let Some(cb) = self.on_confirm.take() {
                    cb();
                }
                crate::dock::panel::Reply::Close
            }
            Some(DialogBtn::Cancel) => crate::dock::panel::Reply::Close,
            None => crate::dock::panel::Reply::None,
        }
    }

    fn key(&mut self, vk: u16, _mods: super::Mods, _env: &Env) -> crate::dock::panel::Reply {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN};
        match VIRTUAL_KEY(vk) {
            VK_RETURN => {
                if let Some(cb) = self.on_confirm.take() {
                    cb();
                }
                crate::dock::panel::Reply::Close
            }
            VK_ESCAPE => crate::dock::panel::Reply::Close,
            _ => crate::dock::panel::Reply::None,
        }
    }
}

/// Round icon-only button.
pub fn icon_button(cv: &Canvas, r: Rect, icon: &str, active: bool, hovered: bool, env: &Env) {
    let t = env.t;
    let bg = if active { t.accent_soft } else if hovered { t.surface3 } else { C::default() };
    if bg.a > 0.0 {
        cv.fill_rrect(r, r.h.min(r.w) / 2.0, bg);
    }
    cv.icon(icon, r.cx(), r.cy(), (r.h * 0.55).min(20.0), if active { t.accent } else { t.text2 }, active);
}

/// Height of an icon button's hover label.
pub const TIP_H: f32 = 22.0;

/// Under the button and ending where it does; over it when there is no room below.
pub fn tip_rect(button: Rect, width: f32, panel: Rect) -> Rect {
    let x = (button.right() - width).max(panel.x + 4.0);
    let below = button.bottom() + 4.0;
    let y = if below + TIP_H <= panel.bottom() - 2.0 { below } else { button.y - 4.0 - TIP_H };
    Rect::new(x, y, width, TIP_H)
}

/// Names the icon button under the pointer. Drawn last, so it lies over its neighbours.
pub fn tip(cv: &mut Canvas, button: Rect, label: &str, panel: Rect, env: &Env) {
    let t = env.t;
    let width = cv.measure(label, Font::Text, SMALL, 500).ceil() + 18.0;
    let at = tip_rect(button, width, panel);
    cv.fill_rrect(at, TIP_H / 2.0, t.surface_solid);
    cv.stroke_rrect(at.inset(0.5, 0.5), TIP_H / 2.0, t.line_strong, 1.0);
    cv.text(label, at, SMALL, 500, t.text, Align::Center);
}

/// On/off switch (36×20) right-aligned in `r`; returns its rect for hit-testing.
pub fn toggle(cv: &Canvas, r: Rect, on: bool, env: &Env) -> Rect {
    let t = env.t;
    let s = Rect::new(r.right() - 36.0, r.cy() - 10.0, 36.0, 20.0);
    cv.fill_rrect(s, 10.0, if on { t.accent } else { t.surface3 });
    if !on {
        cv.stroke_rrect(s.inset(0.5, 0.5), 10.0, t.line_strong, 1.0);
    }
    let kx = if on { s.right() - 10.0 } else { s.x + 10.0 };
    cv.fill_circle(kx, s.cy(), 7.0, if on { t.on_accent } else { t.text2 });
    s
}

/// Quick-setting tile: icon, label and optional state line; accent when `on`.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn tile(cv: &Canvas, r: Rect, icon: &str, label: &str, state: Option<&str>, on: bool, hovered: bool, env: &Env) {
    let t = env.t;
    let bg = match (on, hovered) {
        (true, false) => t.accent,
        (true, true) => t.accent_strong,
        (false, false) => t.surface2,
        (false, true) => t.surface3,
    };
    cv.fill_rrect(r, theme::RADIUS_MD, bg);
    if !on {
        cv.stroke_rrect(r.inset(0.5, 0.5), theme::RADIUS_MD, t.line, 1.0);
    }
    let fg = if on { t.on_accent } else { t.text };
    cv.icon(icon, r.x + 20.0, r.y + 20.0, 18.0, fg, on);
    let ly = r.bottom() - if state.is_some() { 36.0 } else { 24.0 };
    cv.text(label, Rect::new(r.x + 10.0, ly, r.w - 16.0, 18.0), SMALL + 0.5, 600, fg, Align::Leading);
    if let Some(s) = state {
        cv.text(s, Rect::new(r.x + 10.0, ly + 16.0, r.w - 16.0, 16.0), SMALL, 400, fg.a(0.72), Align::Leading);
    }
}

/// Snapshot of a slider's animated visual state.
#[derive(Clone, Copy, Debug)]
pub struct SliderState {
    /// Normalised knob position (`0..=1` in-bounds; slightly outside when rubber-banding).
    pub pos: f32,
    /// Hover intensity in `0..=1`.
    pub hover: f32,
    /// Active/drag rubber-band intensity in `0..=1`.
    pub active: f32,
}

impl SliderState {
    pub fn at(value: f32) -> Self {
        Self { pos: value.clamp(0.0, 1.0), hover: 0.0, active: 0.0 }
    }
}

/// Heavy asymptotic resistance when dragging past `0.0` or `1.0` (~9% of track width max).
fn rubber_band(raw: f32) -> f32 {
    if raw < 0.0 {
        let over = -raw;
        -(0.09 * (over / (over + 0.16)))
    } else if raw > 1.0 {
        let over = raw - 1.0;
        1.0 + 0.09 * (over / (over + 0.16))
    } else {
        raw
    }
}

/// Spring-driven slider animation: smooth drag, heavy out-of-bounds rubber-banding, hover halo, and thumb stretch.
#[derive(Clone, Copy, Debug)]
pub struct SliderAnim {
    pos: Spring,
    hover: Spring,
    active: Spring,
    was_out_of_bounds: bool,
}

impl SliderAnim {
    pub fn new(value: f32) -> Self {
        let v = value.clamp(0.0, 1.0);
        Self {
            pos: Spring::new(v, 0.18, 0.92),
            hover: Spring::new(0.0, 0.16, 1.0),
            active: Spring::new(0.0, 0.18, 0.78),
            was_out_of_bounds: false,
        }
    }

    /// Updates targets from the current (possibly out-of-bounds while dragging) value and pointer state.
    pub fn aim(&mut self, raw_value: f32, hovered: bool, active: bool, animated: bool) {
        let clamped = raw_value.clamp(0.0, 1.0);
        let target = if active { rubber_band(raw_value) } else { clamped };
        let out_of_bounds = active && (!(0.0..=1.0).contains(&raw_value));
        let h = if hovered || active { 1.0 } else { 0.0 };
        let a = if active && animated { 1.0 } else { 0.0 };
        if !animated {
            self.pos.snap(clamped);
            self.hover.snap(h);
            self.active.snap(a);
            self.was_out_of_bounds = false;
            return;
        }
        if active {
            // Track the cursor 1:1 inside bounds and with heavy rubber-band resistance out of bounds.
            self.pos.snap(target);
            self.was_out_of_bounds = out_of_bounds;
        } else if self.was_out_of_bounds {
            // Crisp, physical snap-back when released from out-of-bounds.
            self.pos.tune(0.20, 0.72);
            self.pos.set(clamped);
            self.was_out_of_bounds = false;
        } else {
            self.pos.tune(0.18, 0.92);
            self.pos.set(clamped);
        }
        self.hover.set(h);
        self.active.set(a);
    }

    pub fn state(&self) -> SliderState {
        SliderState {
            pos: self.pos.value,
            hover: self.hover.value.clamp(0.0, 1.0),
            active: self.active.value.max(0.0),
        }
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let p = self.pos.step_with(dt, 0.001, 0.01);
        let h = self.hover.step_with(dt, 0.004, 0.04);
        let a = self.active.step_with(dt, 0.004, 0.04);
        p || h || a
    }

    pub fn animating(&self) -> bool {
        !self.pos.is_resting_with(0.001, 0.01)
            || !self.hover.is_resting_with(0.004, 0.04)
            || !self.active.is_resting_with(0.004, 0.04)
    }
}

/// Horizontal slider rendered with CafeTako rubber-band styling and animated `SliderState`.
pub fn slider_styled(cv: &Canvas, r: Rect, state: SliderState, icon: Option<&str>, env: &Env) {
    let t = env.t;
    let base_track = slider_track(r, icon.is_some());
    if let Some(i) = icon {
        cv.icon(i, r.x + 11.0, r.cy(), 18.0, t.text2, false);
    }
    let v = state.pos.clamp(0.0, 1.0);
    let over = state.pos - v;
    let over_px = (over * base_track.w).clamp(-12.0, 12.0);

    // 6 px pill track (CafeTako .rubber.slider), anchored while the handle pulls past its ends.
    cv.fill_rrect(Rect::new(base_track.x, base_track.cy() - 3.0, base_track.w, 6.0), 3.0, t.surface3);
    if v > 0.0 {
        let fw = (base_track.w * v).max(6.0).min(base_track.w);
        cv.fill_rrect(Rect::new(base_track.x, base_track.cy() - 3.0, fw, 6.0), 3.0, t.accent);
    }

    let kx = base_track.x + base_track.w * v + over_px;
    let ky = base_track.cy();
    let hover_scale = 1.0 + 0.08 * state.hover;
    let pull_stretch = over.abs() * 2.2;
    let rx = 8.0 * hover_scale * (1.0 + 0.45 * state.active + pull_stretch);
    let ry = 8.0 * hover_scale * (1.0 - 0.08 * state.active - pull_stretch * 0.25).max(0.72);

    if state.hover > 0.01 {
        cv.fill_ellipse(kx, ky, rx + 4.0 * state.hover, ry + 4.0 * state.hover, t.accent.a(0.14 * state.hover));
    }
    // Soft drop shadow beneath the thumb.
    cv.fill_ellipse(kx, ky + 2.0, rx + 1.2, ry + 1.2, C::rgba(0x000000, 0.10));
    cv.fill_ellipse(kx, ky + 1.2, rx + 0.6, ry + 0.6, C::rgba(0x000000, 0.22));
    // White thumb with 2 px accent ring.
    cv.fill_ellipse(kx, ky, rx, ry, C::rgb(0xffffff));
    cv.stroke_ellipse(kx, ky, (rx - 1.0).max(1.0), (ry - 1.0).max(1.0), t.accent, 2.0);
}

fn slider_track(r: Rect, icon: bool) -> Rect {
    let x0 = r.x + if icon { 32.0 } else { 8.0 };
    Rect::new(x0, r.y, (r.right() - 8.0 - x0).max(1.0), r.h)
}

/// Unclamped normalised position under `at` for a slider drawn in `r` (may be `< 0` or `> 1` when dragged past the ends).
pub fn slider_raw_value(r: Rect, at: Pt, icon: bool) -> f32 {
    let tr = slider_track(r, icon);
    (at.x - tr.x) / tr.w
}

/// True when `at` lands on the circular handle of a slider drawn in `r` at `value` (0..=1).
pub fn slider_handle_hit(r: Rect, value: f32, icon: bool, at: Pt) -> bool {
    let tr = slider_track(r, icon);
    let kx = tr.x + tr.w * value.clamp(0.0, 1.0);
    (at.x - kx).hypot(at.y - tr.cy()) <= 10.0
}

/// Thin progress bar.
pub fn progress(cv: &Canvas, r: Rect, frac: f32, color: C, env: &Env) {
    cv.fill_rrect(r, r.h / 2.0, env.t.surface3);
    if frac > 0.0 {
        cv.fill_rrect(Rect { w: r.w * frac.clamp(0.0, 1.0), ..r }, r.h / 2.0, color);
    }
}

/// Highlight of a `segmented` control at one moment.
#[derive(Clone, Copy, Debug)]
pub struct SegPill {
    /// Position in segments: 1.5 is halfway between the second and third option.
    pub pos: f32,
    pub fill: C,
    /// Label colour on top of `fill`.
    pub ink: C,
}

impl SegPill {
    /// The resting highlight of option `i` filled with `fill` (None = the accent).
    pub fn at(i: usize, fill: Option<C>, env: &Env) -> SegPill {
        let ink = match fill {
            Some(bg) if theme::contrast(C::rgb(0xffffff), bg) >= 4.5 => C::rgb(0xffffff),
            Some(_) => C::rgb(0x06121d),
            None => env.t.on_accent,
        };
        SegPill { pos: i as f32, fill: fill.unwrap_or(env.t.accent), ink }
    }
}

/// Glides a segmented control's highlight to the selected option and cross-fades its colours.
#[derive(Clone, Copy, Debug)]
pub struct SegAnim {
    pos: Spring,
    /// 0 = the `from` colours, 1 = the `to` colours.
    mix: Spring,
    from: SegPill,
    to: SegPill,
}

impl SegAnim {
    pub fn new(at: SegPill) -> Self {
        SegAnim { pos: Spring::new(at.pos, 0.32, 0.9), mix: Spring::new(1.0, 0.32, 1.0), from: at, to: at }
    }

    /// Heads for `to`, starting from whatever is on screen now.
    pub fn aim(&mut self, to: SegPill, animated: bool) {
        if !animated {
            *self = Self::new(to);
            return;
        }
        if to.pos == self.to.pos && to.fill == self.to.fill && to.ink == self.to.ink {
            return;
        }
        self.from = self.pill();
        self.to = to;
        self.pos.set(to.pos);
        self.mix.snap(0.0);
        self.mix.set(1.0);
    }

    pub fn pill(&self) -> SegPill {
        let m = self.mix.value.clamp(0.0, 1.0);
        SegPill { pos: self.pos.value, fill: self.from.fill.lerp(self.to.fill, m), ink: self.from.ink.lerp(self.to.ink, m) }
    }

    pub fn step(&mut self, dt: f32) -> bool {
        // Both springs must advance, so no short-circuit.
        let moved = self.pos.step_with(dt, 0.002, 0.02);
        let faded = self.mix.step_with(dt, 0.004, 0.04);
        moved || faded
    }

    pub fn animating(&self) -> bool {
        !self.pos.is_resting_with(0.002, 0.02) || !self.mix.is_resting_with(0.004, 0.04)
    }
}

/// Segmented control: equal-width options in a track, the selected one raised.
pub fn segmented(cv: &Canvas, r: Rect, labels: &[&str], pill: Option<SegPill>, hovered: Option<usize>, env: &Env) {
    let t = env.t;
    let n = labels.len().max(1) as f32;
    cv.fill_rrect(r, theme::RADIUS_SM, t.surface2);
    cv.stroke_rrect(r.inset(0.5, 0.5), theme::RADIUS_SM, t.line, 1.0);
    let w = (r.w - 4.0) / n;
    let seg = |pos: f32| Rect::new(r.x + 2.0 + pos * w, r.y + 2.0, w, r.h - 4.0);
    // How much of option `i` the highlight covers, 0..=1.
    let cover = |i: usize| pill.map_or(0.0, |p| (1.0 - (p.pos - i as f32).abs()).clamp(0.0, 1.0));
    if let Some(i) = hovered.filter(|&i| i < labels.len() && cover(i) < 1.0) {
        cv.fill_rrect(seg(i as f32), theme::RADIUS_SM - 2.0, t.surface3);
    }
    if let Some(p) = pill {
        cv.fill_rrect(seg(p.pos.clamp(0.0, n - 1.0)), theme::RADIUS_SM - 2.0, p.fill);
    }
    for (i, l) in labels.iter().enumerate() {
        let c = cover(i);
        let fg = pill.map_or(t.text2, |p| t.text2.lerp(p.ink, c));
        cv.text(l, seg(i as f32), SMALL + 0.5, if c > 0.5 { 600 } else { 500 }, fg, Align::Center);
    }
}

/// Segmented control with a leading icon and label in each segment.
pub fn segmented_icons(cv: &Canvas, r: Rect, items: &[(&str, &str)], pill: Option<SegPill>, hovered: Option<usize>, env: &Env) {
    let t = env.t;
    let n = items.len().max(1) as f32;
    cv.fill_rrect(r, theme::RADIUS_SM, t.surface2);
    cv.stroke_rrect(r.inset(0.5, 0.5), theme::RADIUS_SM, t.line, 1.0);
    let w = (r.w - 4.0) / n;
    let seg = |pos: f32| Rect::new(r.x + 2.0 + pos * w, r.y + 2.0, w, r.h - 4.0);
    let cover = |i: usize| pill.map_or(0.0, |p| (1.0 - (p.pos - i as f32).abs()).clamp(0.0, 1.0));
    if let Some(i) = hovered.filter(|&i| i < items.len() && cover(i) < 1.0) {
        cv.fill_rrect(seg(i as f32), theme::RADIUS_SM - 2.0, t.surface3);
    }
    if let Some(p) = pill {
        cv.fill_rrect(seg(p.pos.clamp(0.0, n - 1.0)), theme::RADIUS_SM - 2.0, p.fill);
    }
    for (i, (icon, label)) in items.iter().enumerate() {
        let c = cover(i);
        let fg = pill.map_or(t.text2, |p| t.text2.lerp(p.ink, c));
        let weight = if c > 0.5 { 600 } else { 500 };
        let cell = seg(i as f32);
        let lw = env.measure(label, Font::Text, SMALL + 0.5, weight);
        let icon_w = 13.5;
        let gap = 4.0;
        let total = (icon_w + gap + lw).min((cell.w - 6.0).max(icon_w));
        let start_x = cell.cx() - total * 0.5;
        cv.icon(icon, start_x + icon_w * 0.5, cell.cy(), 13.5, fg, c > 0.5);
        let text_w = (total - icon_w - gap).max(0.0);
        if text_w > 4.0 {
            cv.text(label, Rect::new(start_x + icon_w + gap, cell.y, text_w, cell.h), SMALL + 0.5, weight, fg, Align::Leading);
        }
    }
}

/// Which option of a `segmented` control in `r` with `n` options is under `p`.
pub fn segmented_hit(r: Rect, n: usize, p: Pt) -> Option<usize> {
    if n == 0 || !r.contains(p) {
        return None;
    }
    let w = (r.w - 4.0) / n as f32;
    Some((((p.x - r.x - 2.0) / w).floor().max(0.0) as usize).min(n - 1))
}

/// Round check box centred in `r`.
pub fn checkbox(cv: &Canvas, r: Rect, checked: bool, env: &Env) {
    let t = env.t;
    if checked {
        cv.fill_circle(r.cx(), r.cy(), 9.0, t.accent);
        cv.icon("check", r.cx(), r.cy(), 14.0, t.on_accent, false);
    } else {
        cv.stroke_circle(r.cx(), r.cy(), 8.5, t.line_strong, 1.5);
    }
}

/// Line graph of `values` (oldest first) scaled to `max`, filled underneath.
pub fn sparkline(cv: &Canvas, r: Rect, values: &[f32], max: f32, color: C) {
    if values.len() < 2 || max <= 0.0 {
        return;
    }
    let step = r.w / (values.len() - 1) as f32;
    let y = |v: f32| r.bottom() - (v / max).clamp(0.0, 1.0) * r.h;
    for (i, w) in values.windows(2).enumerate() {
        let (x0, x1) = (r.x + i as f32 * step, r.x + (i + 1) as f32 * step);
        let (y0, y1) = (y(w[0]), y(w[1]));
        cv.fill_rect(Rect::new(x0, y0.max(y1), step + 0.5, r.bottom() - y0.max(y1)), color.a(0.18));
        cv.line(Pt { x: x0, y: y0 }, Pt { x: x1, y: y1 }, color, 1.5);
    }
}

#[derive(Clone, Copy, Debug)]
enum ScrollDrag {
    Content { start_y: f32, last_y: f32, active: bool, last_t: std::time::Instant },
    Thumb { grab_dy: f32, track_y: f32, travel: f32 },
}

/// Vertical scroll offset for a list taller than its view, supporting wheel smoothing,
/// 1:1 drag-to-scroll (content and optional scrollbar thumb), and release inertia.
#[derive(Default, Clone, Copy, Debug)]
pub struct Scroll {
    pub offset: f32,
    target: f32,
    velocity: f32,
    max_off: f32,
    drag: Option<ScrollDrag>,
    last_step: Option<std::time::Instant>,
    last_wheel: Option<std::time::Instant>,
    last_wheel_dir: f32,
    wheel_boost: f32,
    suppress_click: bool,
    coasting: bool,
}

impl Scroll {
    /// Resets offset, target, and any active drag or velocity.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Clamps offset and target after content or viewport size changes.
    pub fn clamp(&mut self, content_h: f32, view_h: f32) {
        let max = (content_h - view_h).max(0.0);
        self.max_off = max;
        self.offset = self.offset.clamp(0.0, max);
        self.target = self.target.clamp(0.0, max);
        if self.offset <= 0.0 || self.offset >= max {
            self.velocity = 0.0;
        }
    }

    /// Applies a wheel delta (notches); returns true when the offset or target changed.
    pub fn wheel(&mut self, delta: f32, content_h: f32, view_h: f32) -> bool {
        self.wheel_as(delta, content_h, view_h, crate::sys::animations_enabled())
    }

    /// Applies a wheel delta with a custom base-speed multiplier and animation flag.
    pub fn wheel_scaled(&mut self, delta: f32, content_h: f32, view_h: f32, speed: f32, animated: bool) -> bool {
        let max = (content_h - view_h).max(0.0);
        self.max_off = max;
        if max <= 0.0 || delta == 0.0 {
            let changed = self.offset != 0.0 || self.target != 0.0;
            self.offset = 0.0;
            self.target = 0.0;
            self.velocity = 0.0;
            self.coasting = false;
            self.last_step = None;
            return changed;
        }
        let now = std::time::Instant::now();
        let same_dir = self.last_wheel_dir * delta > 0.0;
        if same_dir && self.last_wheel.is_some_and(|t| now.duration_since(t).as_millis() < 220) {
            self.wheel_boost = (self.wheel_boost.max(1.0) + 0.35).min(3.0);
        } else {
            self.wheel_boost = 1.0;
        }
        self.last_wheel = Some(now);
        self.last_wheel_dir = delta.signum();
        let base = if !self.coasting && (self.target - self.offset).abs() > 0.5 {
            self.target
        } else {
            self.offset
        };
        self.coasting = false;
        let next = (base - delta * ROW * 1.45 * speed * self.wheel_boost).clamp(0.0, max);
        if !animated {
            let changed = (next - self.offset).abs() > 0.01;
            self.offset = next;
            self.target = next;
            self.velocity = 0.0;
            self.last_step = None;
            return changed;
        }
        let changed = (next - self.target).abs() > 0.05 || (next - self.offset).abs() > 0.2;
        self.target = next;
        if changed && self.last_step.is_none() {
            let _ = self.step_dt(1.0 / 60.0, true);
            self.last_step = Some(std::time::Instant::now());
        }
        changed
    }

    fn wheel_as(&mut self, delta: f32, content_h: f32, view_h: f32, animated: bool) -> bool {
        self.wheel_scaled(delta, content_h, view_h, 1.0, animated)
    }

    /// Smoothly scrolls to `target` (clamped to valid range); returns true when changed.
    pub fn scroll_to(&mut self, target: f32, content_h: f32, view_h: f32) -> bool {
        let max = (content_h - view_h).max(0.0);
        self.max_off = max;
        self.coasting = false;
        let next = target.clamp(0.0, max);
        if !crate::sys::animations_enabled() {
            let changed = (next - self.offset).abs() > 0.01;
            self.offset = next;
            self.target = next;
            self.velocity = 0.0;
            self.last_step = None;
            return changed;
        }
        let changed = (next - self.target).abs() > 0.05 || (next - self.offset).abs() > 0.2;
        self.target = next;
        if changed && self.last_step.is_none() {
            let _ = self.step_dt(1.0 / 60.0, true);
            self.last_step = Some(std::time::Instant::now());
        }
        changed
    }

    /// Begins tracking a pointer press inside `view` or on an optional `track` scrollbar.
    /// Returns true if pressing the track immediately jumped the thumb.
    pub fn press(&mut self, at: Pt, view: Rect, track: Option<Rect>, content_h: f32) -> bool {
        let max = (content_h - view.h).max(0.0);
        self.max_off = max;
        self.suppress_click = false;
        self.coasting = false;
        self.velocity = 0.0;
        self.offset = self.offset.clamp(0.0, max);
        self.target = self.offset;
        self.last_step = None;
        if max <= 0.5 {
            self.drag = None;
            return false;
        }
        if let Some(tr) = track {
            let hit_track = Rect::new(tr.x - 3.0, tr.y - 2.0, tr.w + 6.0, tr.h + 4.0);
            if hit_track.contains(at) {
                let thumb_h = (tr.h * view.h / content_h).max(28.0).min(tr.h);
                let travel = (tr.h - thumb_h).max(1.0);
                let thumb_y = tr.y + travel * (self.offset / max).clamp(0.0, 1.0);
                let on_thumb = at.y >= thumb_y - 2.0 && at.y <= thumb_y + thumb_h + 2.0;
                let grab_dy = if on_thumb { at.y - thumb_y } else { thumb_h * 0.5 };
                if !on_thumb {
                    let ratio = ((at.y - grab_dy - tr.y) / travel).clamp(0.0, 1.0);
                    self.offset = ratio * max;
                    self.target = self.offset;
                }
                self.drag = Some(ScrollDrag::Thumb { grab_dy, track_y: tr.y, travel });
                self.suppress_click = true;
                return true;
            }
        }
        if view.contains(at) {
            self.drag = Some(ScrollDrag::Content {
                start_y: at.y,
                last_y: at.y,
                active: false,
                last_t: std::time::Instant::now(),
            });
        } else {
            self.drag = None;
        }
        false
    }

    /// Updates drag offset on pointer move; returns true if the view should redraw.
    pub fn drag(&mut self, at: Pt) -> bool {
        self.drag_step(at, None)
    }

    fn drag_step(&mut self, at: Pt, fixed_dt: Option<f32>) -> bool {
        let Some(d) = self.drag.as_mut() else {
            return false;
        };
        match d {
            ScrollDrag::Thumb { grab_dy, track_y, travel } => {
                let ratio = ((at.y - *grab_dy - *track_y) / *travel).clamp(0.0, 1.0);
                let next = ratio * self.max_off;
                let moved = (next - self.offset).abs() > 0.01;
                self.offset = next;
                self.target = next;
                self.velocity = 0.0;
                moved
            }
            ScrollDrag::Content { start_y, last_y, active, last_t } => {
                if !*active {
                    if (at.y - *start_y).abs() <= 5.0 {
                        return false;
                    }
                    *active = true;
                    self.suppress_click = true;
                }
                let now = std::time::Instant::now();
                let dt = fixed_dt
                    .unwrap_or_else(|| now.duration_since(*last_t).as_secs_f32())
                    .clamp(0.001, 0.05);
                let dy = at.y - *last_y;
                *last_y = at.y;
                *last_t = now;
                let prev = self.offset;
                self.offset = (self.offset - dy).clamp(0.0, self.max_off);
                self.target = self.offset;
                let inst_v = if (self.offset - prev).abs() > 0.01 {
                    (-dy / dt).clamp(-3200.0, 3200.0)
                } else {
                    0.0
                };
                self.velocity = self.velocity * 0.55 + inst_v * 0.45;
                true
            }
        }
    }

    /// Ends an active drag and launches inertial coasting if velocity is high enough.
    /// Returns true when the panel should redraw or start the frame timer.
    pub fn release(&mut self) -> bool {
        self.release_as(crate::sys::animations_enabled())
    }

    fn release_as(&mut self, animated: bool) -> bool {
        let Some(d) = self.drag.take() else {
            return false;
        };
        match d {
            ScrollDrag::Thumb { .. } => {
                self.velocity = 0.0;
                self.last_step = None;
                true
            }
            ScrollDrag::Content { active, last_t, .. } => {
                if !active {
                    return false;
                }
                if !animated
                    || last_t.elapsed().as_millis() > 90
                    || self.velocity.abs() < 40.0
                {
                    self.velocity = 0.0;
                    self.last_step = None;
                    return false;
                }
                self.coasting = true;
                self.last_step = Some(std::time::Instant::now());
                true
            }
        }
    }

    /// Returns true once if the preceding press-move-release sequence was a scroll drag.
    pub fn take_dragged(&mut self) -> bool {
        std::mem::take(&mut self.suppress_click)
    }

    /// True while a scroll drag (>5 DIP threshold or thumb) is actively moving.
    pub fn is_dragging(&self) -> bool {
        matches!(self.drag, Some(ScrollDrag::Thumb { .. }) | Some(ScrollDrag::Content { active: true, .. }))
    }

    /// Advances smooth wheel interpolation or release inertia by elapsed frame time.
    pub fn step(&mut self) -> bool {
        let now = std::time::Instant::now();
        let dt = self.last_step.map(|t| now.duration_since(t).as_secs_f32()).unwrap_or(1.0 / 60.0);
        self.last_step = Some(now);
        self.step_dt(dt, crate::sys::animations_enabled())
    }

    fn step_dt(&mut self, dt: f32, animated: bool) -> bool {
        if self.drag.is_some() {
            return false;
        }
        let dt = dt.clamp(0.001, 0.05);
        let before = self.offset;
        if !animated {
            self.offset = self.target.clamp(0.0, self.max_off);
            self.target = self.offset;
            self.velocity = 0.0;
            self.coasting = false;
            self.last_step = None;
            return (self.offset - before).abs() > 0.01;
        }
        if self.coasting && self.velocity.abs() > 4.0 {
            let next = (self.offset + self.velocity * dt).clamp(0.0, self.max_off);
            let hit_edge = (next <= 0.0 && self.velocity < 0.0) || (next >= self.max_off && self.velocity > 0.0);
            self.offset = next;
            self.target = next;
            if hit_edge {
                self.velocity = 0.0;
                self.coasting = false;
            } else {
                self.velocity *= (-7.5 * dt).exp();
                if self.velocity.abs() <= 4.0 {
                    self.velocity = 0.0;
                    self.coasting = false;
                }
            }
        } else if (self.target - self.offset).abs() > 0.2 || self.velocity.abs() > 2.0 {
            self.coasting = false;
            const OMEGA: f32 = 13.5;
            const STEP: f32 = 1.0 / 240.0;
            let mut left = dt;
            while left > 0.0 {
                let h = left.min(STEP);
                let force = -OMEGA * OMEGA * (self.offset - self.target) - 2.0 * OMEGA * self.velocity;
                self.velocity += force * h;
                self.offset += self.velocity * h;
                left -= h;
            }
            if self.offset <= 0.0 {
                self.offset = 0.0;
                if self.velocity < 0.0 {
                    self.velocity = 0.0;
                }
            } else if self.offset >= self.max_off {
                self.offset = self.max_off;
                if self.velocity > 0.0 {
                    self.velocity = 0.0;
                }
            }
            if (self.target - self.offset).abs() <= 0.2 && self.velocity.abs() <= 2.0 {
                self.offset = self.target.clamp(0.0, self.max_off);
                self.velocity = 0.0;
            }
        } else {
            self.coasting = false;
            self.offset = self.target.clamp(0.0, self.max_off);
            self.velocity = 0.0;
        }
        let still = self.animating_inner(true);
        if !still {
            self.last_step = None;
        }
        (self.offset - before).abs() > 0.005 || still
    }

    /// True while smooth wheel interpolation or inertia coasting is active.
    pub fn animating(&self) -> bool {
        self.animating_inner(crate::sys::animations_enabled())
    }

    fn animating_inner(&self, animated: bool) -> bool {
        if self.drag.is_some() || !animated {
            return false;
        }
        (self.target - self.offset).abs() > 0.2 || self.velocity.abs() > 2.0
    }

    /// Computes the scrollbar thumb rect inside `track` if content exceeds view.
    pub fn thumb_rect(&self, track: Rect, content_h: f32, view_h: f32) -> Option<Rect> {
        let max = content_h - view_h;
        if max <= 1.0 || track.h <= 0.0 {
            return None;
        }
        let th = (track.h * view_h / content_h).max(28.0).min(track.h);
        let travel = (track.h - th).max(0.0);
        let ty = track.y + travel * (self.offset / max).clamp(0.0, 1.0);
        Some(Rect::new(track.x, ty, track.w, th))
    }
}

/// Text input. Holds text, a caret and a selection (byte indexes); panels forward `key` and
/// `char` to it.
#[derive(Default, Clone, Debug)]
pub struct TextField {
    pub text: String,
    pub caret: usize,
    pub multiline: bool,
    pub max_len: usize,
    /// The other end of the selection, which runs from here to the caret.
    anchor: Option<usize>,
    /// Earlier (text, caret) states for undo, and undone ones for redo.
    history: Vec<(String, usize)>,
    undone: Vec<(String, usize)>,
    /// A word is being typed: its letters undo together.
    typing: bool,
    /// How far a single line is scrolled to the left, as last drawn.
    scroll: std::cell::Cell<f32>,
}

/// Steps of undo kept per field.
const UNDO_STEPS: usize = 50;

impl TextField {
    pub fn new(multiline: bool) -> Self {
        TextField { multiline, max_len: if multiline { 20_000 } else { 400 }, ..Default::default() }
    }

    /// Replaces the contents from outside: no selection, nothing to undo.
    pub fn set(&mut self, s: &str) {
        self.text = s.chars().take(self.max_len.max(1)).collect();
        self.caret = self.text.len();
        self.anchor = None;
        self.history.clear();
        self.undone.clear();
        self.typing = false;
        self.scroll.set(0.0);
    }

    /// `i` pulled back to a place the text can be cut at.
    fn floor(&self, i: usize) -> usize {
        let mut i = i.min(self.text.len());
        while !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    /// The selected bytes, if any.
    pub fn selection(&self) -> Option<std::ops::Range<usize>> {
        let (a, c) = (self.floor(self.anchor?), self.floor(self.caret));
        (a != c).then(|| a.min(c)..a.max(c))
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.caret = self.text.len();
        self.typing = false;
    }

    /// Moves the caret to `i`, selecting on the way when `extend`. True when the caret or
    /// the selection changed.
    pub fn move_to(&mut self, i: usize, extend: bool) -> bool {
        let before = (self.caret, self.selection());
        self.anchor = if extend { self.anchor.or(Some(self.floor(self.caret))) } else { None };
        self.caret = self.floor(i);
        self.typing = false;
        before != (self.caret, self.selection())
    }

    /// Selects the word, or the run of spaces, around `i`.
    pub fn select_word(&mut self, i: usize) {
        let i = self.floor(i);
        let space = self.text[i..].chars().next().or_else(|| self.text.chars().next_back()).is_some_and(char::is_whitespace);
        let other = |c: char| c.is_whitespace() != space;
        let start = self.text[..i].char_indices().rev().find(|(_, c)| other(*c)).map_or(0, |(p, c)| p + c.len_utf8());
        let end = self.text[i..].find(other).map_or(self.text.len(), |p| i + p);
        self.move_to(start, false);
        self.move_to(end, true);
    }

    fn prev(&self, i: usize) -> usize {
        self.text[..i].char_indices().next_back().map(|(p, _)| p).unwrap_or(0)
    }
    fn next(&self, i: usize) -> usize {
        self.text[i..].chars().next().map(|c| i + c.len_utf8()).unwrap_or(i)
    }
    fn word_start(&self, i: usize) -> usize {
        let s = &self.text[..i];
        let trimmed = s.trim_end_matches(|c: char| c.is_whitespace());
        // Past the whole space: not every space is one byte long.
        trimmed.char_indices().rev().find(|(_, c)| c.is_whitespace()).map(|(p, c)| p + c.len_utf8()).unwrap_or(0)
    }
    /// Where the next word starts (or the end).
    fn word_end(&self, i: usize) -> usize {
        let s = &self.text[i..];
        let rest = &s[s.find(char::is_whitespace).unwrap_or(s.len())..];
        self.text.len() - rest.trim_start().len()
    }

    /// Keeps the current state for undo, before a change. `typed` letters share one step.
    fn remember(&mut self, typed: bool) {
        if !(typed && self.typing) {
            self.history.push((self.text.clone(), self.caret));
            if self.history.len() > UNDO_STEPS {
                self.history.remove(0);
            }
        }
        self.typing = typed;
        self.undone.clear();
    }

    fn remove(&mut self, range: std::ops::Range<usize>) -> bool {
        if range.is_empty() {
            return false;
        }
        self.remember(false);
        self.caret = range.start;
        self.anchor = None;
        self.text.replace_range(range, "");
        true
    }

    /// Puts `s` at the caret, in place of the selection.
    fn insert(&mut self, s: &str, typed: bool) -> bool {
        let selected = self.selection();
        let kept = self.text.chars().count() - selected.clone().map_or(0, |r| self.text[r].chars().count());
        let room = self.max_len.saturating_sub(kept);
        let s: String = s.chars().filter(|c| self.multiline || *c != '\n').take(room).collect();
        if s.is_empty() {
            return false;
        }
        self.remember(typed && selected.is_none());
        if let Some(r) = selected {
            self.caret = r.start;
            self.text.replace_range(r, "");
        }
        self.anchor = None;
        self.caret = self.floor(self.caret);
        self.text.insert_str(self.caret, &s);
        self.caret += s.len();
        // The next letter joins this step even when the first one replaced a selection.
        self.typing = typed;
        true
    }

    fn paste(&mut self, s: &str) -> bool {
        let mut s = s.replace("\r\n", "\n");
        if !self.multiline {
            // Lines copied together stay apart; the last line break is dropped.
            s = s.trim_end_matches(['\r', '\n']).replace(['\r', '\n', '\t'], " ");
        }
        self.insert(&s, false)
    }

    /// Swaps the current state with the newest one in `from`, keeping it in `to`.
    fn step_history(&mut self, redo: bool) -> bool {
        let (from, to) = if redo { (&mut self.undone, &mut self.history) } else { (&mut self.history, &mut self.undone) };
        let Some((text, caret)) = from.pop() else { return false };
        to.push((std::mem::replace(&mut self.text, text), self.caret));
        self.caret = self.floor(caret);
        self.anchor = None;
        self.typing = false;
        true
    }

    /// Editing keys. Returns true when the text, caret or selection changed. Enter is handled
    /// here only for multi-line fields; single-line panels treat Enter as "submit" themselves.
    pub fn key(&mut self, vk: u16, mods: Mods) -> bool {
        let c = self.floor(self.caret);
        self.caret = c;
        let Mods { shift, ctrl } = mods;
        let selected = self.selection();
        match VIRTUAL_KEY(vk) {
            // Without Shift an arrow first collapses the selection to that side.
            VK_LEFT => {
                let to = match &selected {
                    Some(r) if !shift && !ctrl => r.start,
                    _ if ctrl => self.word_start(c),
                    _ => self.prev(c),
                };
                self.move_to(to, shift)
            }
            VK_RIGHT => {
                let to = match &selected {
                    Some(r) if !shift && !ctrl => r.end,
                    _ if ctrl => self.word_end(c),
                    _ => self.next(c),
                };
                self.move_to(to, shift)
            }
            VK_HOME => {
                let line = self.multiline && !ctrl;
                let to = if line { self.text[..c].rfind('\n').map(|p| p + 1).unwrap_or(0) } else { 0 };
                self.move_to(to, shift)
            }
            VK_END => {
                let end = self.text.len();
                let to = if self.multiline && !ctrl { self.text[c..].find('\n').map(|p| c + p).unwrap_or(end) } else { end };
                self.move_to(to, shift)
            }
            VK_BACK => {
                let range = selected.unwrap_or_else(|| if ctrl { self.word_start(c) } else { self.prev(c) }..c);
                self.remove(range)
            }
            VK_DELETE => {
                if shift && selected.is_some() {
                    self.copy_selection();
                }
                let range = selected.unwrap_or_else(|| c..if ctrl { self.word_end(c) } else { self.next(c) });
                self.remove(range)
            }
            VK_RETURN if self.multiline => self.insert("\n", false),
            VK_A if ctrl => {
                let before = (self.caret, self.selection());
                self.select_all();
                before != (self.caret, self.selection())
            }
            VK_V if ctrl => paste_text().is_some_and(|s| self.paste(&s)),
            VK_INSERT if shift => paste_text().is_some_and(|s| self.paste(&s)),
            // With nothing selected, copy takes the whole text.
            VK_C | VK_INSERT if ctrl => {
                if !self.copy_selection() && !self.text.is_empty() {
                    copy_text(&self.text);
                }
                false
            }
            VK_X if ctrl => self.copy_selection() && selected.is_some_and(|r| self.remove(r)),
            VK_Z if ctrl => self.step_history(shift),
            VK_Y if ctrl => self.step_history(true),
            _ => false,
        }
    }

    /// Copies the selected text; false when nothing is selected.
    fn copy_selection(&self) -> bool {
        let Some(r) = self.selection() else { return false };
        copy_text(&self.text[r]);
        true
    }

    /// The part of a field drawn in `r` that holds the text.
    fn inner(&self, r: Rect) -> Rect {
        r.inset(10.0, if self.multiline { 8.0 } else { 0.0 })
    }

    /// The caret position under `x` for a single-line field drawn in `r`; `width` measures
    /// text in the field's font.
    pub fn index_at(&self, r: Rect, x: f32, width: impl Fn(&str) -> f32) -> usize {
        let x = x - self.inner(r).x + self.scroll.get();
        let stops: Vec<usize> = self.text.char_indices().map(|(i, _)| i).chain(std::iter::once(self.text.len())).collect();
        // The first stop at or past `x`, then whichever of it and the one before is nearer.
        let after = stops.partition_point(|&i| width(&self.text[..i]) < x).min(stops.len() - 1);
        let before = after.saturating_sub(1);
        let nearer_before = x - width(&self.text[..stops[before]]) < width(&self.text[..stops[after]]) - x;
        stops[if nearer_before { before } else { after }]
    }

    /// Printable characters from WM_CHAR.
    pub fn char(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        let mut b = [0u8; 4];
        self.insert(ch.encode_utf8(&mut b), !ch.is_whitespace())
    }

    /// Draws the field; `focused` shows the caret and an accent border.
    pub fn draw(&self, cv: &Canvas, r: Rect, placeholder: &str, focused: bool, env: &Env) {
        let t = env.t;
        cv.fill_rrect(r, theme::RADIUS_SM, t.surface2);
        cv.stroke_rrect(r.inset(0.5, 0.5), theme::RADIUS_SM, if focused { t.accent } else { t.line_strong }, 1.0);
        let inner = self.inner(r);
        if self.text.is_empty() {
            let pr = if self.multiline { Rect { h: BODY * 1.4, ..inner } } else { inner };
            cv.text(placeholder, pr, BODY, 400, t.text3, Align::Leading);
        }
        let caret = self.floor(self.caret);
        let selected = self.selection().filter(|_| focused);
        let mark = t.accent.a(0.32);
        if self.multiline {
            if let Some(s) = &selected {
                let at = |i: usize| cv.caret(&self.text, self.text[..i].encode_utf16().count(), inner, BODY, 400);
                let ((from, h), (to, _)) = (at(s.start), at(s.end));
                cv.clip(inner);
                if to.y - from.y < h / 2.0 {
                    cv.fill_rect(Rect::new(from.x, from.y, to.x - from.x, h), mark);
                } else {
                    cv.fill_rect(Rect::new(from.x, from.y, inner.right() - from.x, h), mark);
                    cv.fill_rect(Rect::new(inner.x, from.y + h, inner.w, (to.y - from.y - h).max(0.0)), mark);
                    cv.fill_rect(Rect::new(inner.x, to.y, to.x - inner.x, h), mark);
                }
                cv.unclip();
            }
            if !self.text.is_empty() {
                cv.paragraph(&self.text, inner, BODY, 400, t.text);
            }
            if focused {
                let pos16 = self.text[..caret].encode_utf16().count();
                let (p, h) = cv.caret(&self.text, pos16, inner, BODY, 400);
                cv.fill_rect(Rect::new(p.x, p.y, 1.5, h), t.accent);
            }
        } else {
            // Keep the caret visible: scroll the text left when it would pass the right edge.
            let before = cv.measure(&self.text[..caret], Font::Text, BODY, 400);
            let full = cv.measure(&self.text, Font::Text, BODY, 400) + 8.0;
            // It stays put while the caret is in view, so clicks land where they are aimed.
            let most = (full - 4.0 - inner.w).max(0.0);
            let shift = self.scroll.get().min(most).clamp((before - inner.w + 4.0).max(0.0), before.max(0.0));
            self.scroll.set(shift);
            cv.clip(inner);
            if let Some(s) = &selected {
                let x = |i: usize| inner.x - shift + cv.measure(&self.text[..i], Font::Text, BODY, 400);
                cv.fill_rect(Rect::new(x(s.start), r.cy() - 9.0, x(s.end) - x(s.start), 18.0), mark);
            }
            cv.text(&self.text, Rect::new(inner.x - shift, inner.y, full.max(inner.w + shift), inner.h), BODY, 400, t.text, Align::Leading);
            if focused {
                cv.fill_rect(Rect::new(inner.x + before - shift, r.cy() - 8.0, 1.5, 16.0), t.accent);
            }
            cv.unclip();
        }
    }
}

/// Tells a double-click from two single ones, by the Windows double-click time. SuiDock's
/// windows get no double-click messages of their own.
#[derive(Clone, Copy, Debug)]
pub struct DoubleClick<K> {
    last: Option<(K, Instant)>,
}

impl<K> Default for DoubleClick<K> {
    fn default() -> Self {
        DoubleClick { last: None }
    }
}

impl<K: Copy + PartialEq> DoubleClick<K> {
    /// Records a click on `key`; true when it completes a double-click.
    pub fn click(&mut self, key: K) -> bool {
        let window = unsafe { GetDoubleClickTime() };
        self.click_at(key, Instant::now(), Duration::from_millis(window.into()))
    }

    fn click_at(&mut self, key: K, now: Instant, window: Duration) -> bool {
        let double = self.last.is_some_and(|(k, t)| k == key && now.duration_since(t) <= window);
        self.last = (!double).then_some((key, now));
        double
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// Typing a number in place of a readout. It starts with the whole value selected.
#[derive(Clone, Debug)]
pub struct NumberEdit {
    field: TextField,
    initial: String,
}

impl NumberEdit {
    /// Starts from `readout`, leaving its unit out.
    pub fn new(readout: &str) -> Self {
        let initial: String = readout.chars().filter(|c| is_number_char(*c)).collect();
        let mut field = TextField { max_len: 8, ..TextField::new(false) };
        field.set(&initial);
        field.select_all();
        NumberEdit { field, initial }
    }

    pub fn key(&mut self, vk: u16, mods: Mods) {
        self.field.key(vk, mods);
    }

    /// Takes digits, signs and decimal marks; returns true when `ch` was one.
    pub fn char(&mut self, ch: char) -> bool {
        is_number_char(ch) && self.field.char(ch)
    }

    /// The typed number rounded to `decimals` and held within `min..=max`. None when it was
    /// left as it was or is not a number, so the setting stays untouched.
    pub fn value(&self, min: f32, max: f32, decimals: u32) -> Option<f32> {
        let text = self.field.text.trim();
        if text == self.initial {
            return None;
        }
        // A comma is the decimal mark on many keyboards.
        let typed: f32 = text.replace(',', ".").parse().ok().filter(|v: &f32| v.is_finite())?;
        let unit = 10f32.powi(decimals as i32);
        Some(((typed * unit).round() / unit).clamp(min, max))
    }

    pub fn draw(&self, cv: &Canvas, r: Rect, env: &Env) {
        self.field.draw(cv, r, "", true, env);
    }
}

fn is_number_char(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, '-' | '.' | ',')
}

/// Clipboard text, if any.
pub fn paste_text() -> Option<String> {
    unsafe {
        OpenClipboard(None).ok()?;
        let _open = crate::shell::clips::CloseOnDrop;
        (|| {
            let h = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            // Whoever filled the clipboard may have left out the terminating zero.
            let room = (windows::Win32::System::Memory::GlobalSize(g) / 2).min(1_000_000);
            let mut n = 0;
            while n < room && *p.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(g);
            Some(s)
        })()
    }
}

/// Puts `s` on the clipboard, waiting a moment for another app that has it open. False when
/// it could not.
pub fn copy_text(s: &str) -> bool {
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let open = (0..5).any(|i| {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        unsafe { OpenClipboard(None) }.is_ok()
    });
    if !open {
        return false;
    }
    let mut done = false;
    unsafe {
        let _ = EmptyClipboard();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(g);
                done = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(windows::Win32::Foundation::HANDLE(g.0))).is_ok();
            }
        }
        let _ = CloseClipboard();
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods { shift: false, ctrl: false };
    const CTRL: Mods = Mods { shift: false, ctrl: true };

    #[test]
    fn typing_and_editing() {
        let mut f = TextField::new(false);
        for c in "héllo world".chars() {
            f.char(c);
        }
        assert_eq!(f.text, "héllo world");
        f.key(VK_BACK.0, CTRL);
        assert_eq!(f.text, "héllo ");
        f.key(VK_HOME.0, NONE);
        f.key(VK_RIGHT.0, NONE);
        f.key(VK_RIGHT.0, NONE);
        f.key(VK_BACK.0, NONE);
        assert_eq!(f.text, "hllo ");
        f.key(VK_DELETE.0, NONE);
        assert_eq!(f.text, "hlo ");
        assert!(!f.key(VK_RETURN.0, NONE));
    }

    #[test]
    fn word_keys_cross_wide_spaces() {
        for space in [' ', '\u{a0}', '\u{3000}', '\u{2003}'] {
            let mut f = TextField::new(false);
            f.set(&format!("one{space}two"));
            f.key(VK_LEFT.0, CTRL);
            assert_eq!(&f.text[f.caret..], "two");
            f.key(VK_END.0, NONE);
            f.key(VK_BACK.0, CTRL);
            assert_eq!(f.text, format!("one{space}"));
        }
    }

    const SHIFT: Mods = Mods { shift: true, ctrl: false };
    const BOTH: Mods = Mods { shift: true, ctrl: true };

    fn field(text: &str) -> TextField {
        let mut f = TextField::new(false);
        f.set(text);
        f
    }

    fn selected(f: &TextField) -> &str {
        f.selection().map_or("", |r| &f.text[r])
    }

    #[test]
    fn select_all_then_type_or_delete_replaces() {
        let mut f = field("old search");
        assert!(f.key(VK_A.0, CTRL));
        assert_eq!(selected(&f), "old search");
        assert!(!f.key(VK_A.0, CTRL));
        f.char('n');
        assert_eq!((f.text.as_str(), f.caret), ("n", 1));
        for key in [VK_BACK, VK_DELETE] {
            f.key(VK_A.0, CTRL);
            assert!(f.key(key.0, NONE));
            assert_eq!(f.text, "");
            f.char('x');
        }
    }

    #[test]
    fn shift_selects_and_arrows_collapse() {
        let mut f = field("one two three");
        f.key(VK_LEFT.0, BOTH);
        assert_eq!(selected(&f), "three");
        f.key(VK_LEFT.0, BOTH);
        assert_eq!(selected(&f), "two three");
        f.key(VK_RIGHT.0, SHIFT);
        assert_eq!(selected(&f), "wo three");
        f.key(VK_LEFT.0, NONE);
        assert_eq!((selected(&f), f.caret), ("", 5));
        f.key(VK_END.0, SHIFT);
        assert_eq!(selected(&f), "wo three");
        f.key(VK_RIGHT.0, NONE);
        assert_eq!((selected(&f), f.caret), ("", 13));
        f.key(VK_HOME.0, SHIFT);
        assert_eq!(selected(&f), "one two three");
        // Ctrl+Right stops where the next word starts; Ctrl+Delete removes up to there.
        f.key(VK_HOME.0, NONE);
        f.key(VK_RIGHT.0, CTRL);
        assert_eq!(f.caret, 4);
        f.key(VK_DELETE.0, CTRL);
        assert_eq!(f.text, "one three");
    }

    #[test]
    fn undo_takes_back_a_word_at_a_time_and_redo_returns_it() {
        let mut f = TextField::new(false);
        for c in "ab cd".chars() {
            f.char(c);
        }
        f.key(VK_Z.0, CTRL);
        assert_eq!(f.text, "ab ");
        f.key(VK_Z.0, CTRL);
        assert_eq!(f.text, "ab");
        f.key(VK_Z.0, CTRL);
        assert_eq!(f.text, "");
        assert!(!f.key(VK_Z.0, CTRL));
        f.key(VK_Y.0, CTRL);
        f.key(VK_Z.0, BOTH);
        assert_eq!(f.text, "ab ");
        // Typing after an undo drops what could be redone.
        f.char('z');
        assert!(!f.key(VK_Y.0, CTRL));
        // A replaced selection comes back.
        f.key(VK_A.0, CTRL);
        f.char('q');
        f.key(VK_Z.0, CTRL);
        assert_eq!(f.text, "ab z");
        for _ in 0..200 {
            f.char('a');
            f.char(' ');
        }
        assert!(f.history.len() <= UNDO_STEPS);
    }

    #[test]
    fn paste_replaces_the_selection_and_keeps_one_line() {
        let mut f = field("say this");
        f.key(VK_LEFT.0, BOTH);
        assert!(f.paste("hello\r\nworld\r\n"));
        assert_eq!(f.text, "say hello world");
        // A full field still takes a paste over a selection.
        f.max_len = f.text.len();
        assert!(!f.paste("more"));
        f.key(VK_A.0, CTRL);
        assert!(f.paste("new"));
        assert_eq!(f.text, "new");
        let mut many = TextField::new(true);
        many.paste("a\r\nb");
        assert_eq!(many.text, "a\nb");
    }

    #[test]
    fn clicks_find_the_nearest_gap_and_words() {
        let mut f = field("héllo  wörld");
        let r = Rect::new(0.0, 0.0, 300.0, 40.0);
        // Ten units a character; the text starts at x = 10.
        let width = |s: &str| s.chars().count() as f32 * 10.0;
        assert_eq!(f.index_at(r, -50.0, width), 0);
        assert_eq!(f.index_at(r, 24.0, width), 1);
        assert_eq!(f.index_at(r, 26.0, width), 3);
        assert_eq!(f.index_at(r, 900.0, width), f.text.len());
        f.select_word(3);
        assert_eq!(selected(&f), "héllo");
        f.select_word(f.text.len());
        assert_eq!(selected(&f), "wörld");
        f.select_word(6);
        assert_eq!(selected(&f), "  ");
        assert!(f.move_to(0, true));
        assert_eq!(selected(&f), "héllo");
        let mut empty = TextField::new(false);
        empty.select_word(0);
        assert_eq!((empty.index_at(r, 40.0, width), empty.selection()), (0, None));
    }

    #[test]
    fn multiline_and_limits() {
        let mut f = TextField::new(true);
        f.max_len = 5;
        f.char('a');
        f.key(VK_RETURN.0, NONE);
        f.char('b');
        assert_eq!(f.text, "a\nb");
        f.key(VK_HOME.0, NONE);
        assert_eq!(f.caret, 2);
        for c in "xyzw".chars() {
            f.char(c);
        }
        assert_eq!(f.text.chars().count(), 5);
        assert!(!f.char('\u{7}'));
    }

    #[test]
    fn segment_highlight_glides_and_retargets_from_the_screen() {
        let pill = |pos, v| SegPill { pos, fill: C::rgb(v), ink: C::rgb(v) };
        let mut a = SegAnim::new(pill(0.0, 0x000000));
        assert!(!a.animating());
        a.aim(pill(3.0, 0xffffff), true);
        assert!(a.step(0.05));
        let mid = a.pill();
        assert!(mid.pos > 0.0 && mid.pos < 3.0);
        assert!(mid.fill.r > 0.0 && mid.fill.r < 1.0);
        // A new choice mid-flight starts where the highlight is.
        a.aim(pill(1.0, 0x000000), true);
        assert_eq!(a.pill().pos, mid.pos);
        assert_eq!(a.pill().fill.r, mid.fill.r);
        for _ in 0..120 {
            a.step(1.0 / 60.0);
        }
        assert!(!a.animating());
        assert_eq!(a.pill().pos, 1.0);
        // With animation effects off, it is there at once.
        a.aim(pill(2.0, 0xffffff), false);
        assert!(!a.animating());
        assert_eq!(a.pill().pos, 2.0);
    }

    #[test]
    fn double_click_needs_the_same_target_in_time() {
        let (t, window) = (Instant::now(), Duration::from_millis(500));
        let ms = |n| t + Duration::from_millis(n);
        let mut d = DoubleClick::default();
        assert!(!d.click_at(1, t, window));
        assert!(d.click_at(1, ms(300), window));
        // A third click starts over.
        assert!(!d.click_at(1, ms(400), window));
        assert!(!d.click_at(2, ms(500), window));
        assert!(!d.click_at(2, ms(1500), window));
    }

    #[test]
    fn number_edit_replaces_rounds_and_clamps() {
        let typed = |readout: &str, text: &str| {
            let mut e = NumberEdit::new(readout);
            for c in text.chars() {
                e.char(c);
            }
            e
        };
        assert_eq!(typed("12%", "40").value(0.0, 85.0, 0), Some(40.0));
        assert_eq!(typed("12%", "400").value(0.0, 85.0, 0), Some(85.0));
        assert_eq!(typed("8 px", "1").value(4.0, 32.0, 0), Some(4.0));
        assert_eq!(typed("-35\u{b0}", "-90").value(-180.0, 180.0, 0), Some(-90.0));
        assert_eq!(typed("1.70", "1,456").value(1.0, 2.0, 2), Some(1.46));
        // Untouched, retyped as it was, or not a number: nothing to apply.
        assert_eq!(typed("0.000", "").value(0.0, 0.06, 3), None);
        assert_eq!(typed("12%", "12").value(0.0, 85.0, 0), None);
        assert_eq!(typed("12%", "-").value(0.0, 85.0, 0), None);
        assert_eq!(typed("12%", "1.2.3").value(0.0, 85.0, 0), None);
        // Letters are not taken.
        assert!(!NumberEdit::new("12%").char('a'));
        // Backspace clears the selected value; later it deletes one character.
        let mut e = typed("12%", "");
        e.key(VK_BACK.0, NONE);
        assert_eq!(e.field.text, "");
        e.char('4');
        e.char('5');
        e.key(VK_BACK.0, NONE);
        assert_eq!(e.field.text, "4");
    }

    #[test]
    fn scroll_clamps() {
        let mut s = Scroll::default();
        assert!(!s.wheel(1.0, 100.0, 200.0));
        assert!(s.wheel(-10.0, 500.0, 200.0));
        assert_eq!(s.target, 300.0);
        for _ in 0..120 {
            let _ = s.step_dt(1.0 / 60.0, true);
        }
        assert_eq!(s.offset, 300.0);
        assert!(!s.animating_inner(true));
    }

    #[test]
    fn scroll_drag_threshold_and_click_suppression() {
        let pt = |x, y| Pt { x, y };
        let mut s = Scroll::default();
        let view = Rect::new(0.0, 0.0, 300.0, 200.0);
        assert!(!s.press(pt(50.0, 100.0), view, None, 600.0));
        assert!(!s.drag_step(pt(50.0, 96.0), Some(0.016)));
        assert!(!s.is_dragging());
        assert_eq!(s.offset, 0.0);
        assert!(!s.release());
        assert!(!s.take_dragged());

        assert!(!s.press(pt(50.0, 100.0), view, None, 600.0));
        assert!(s.drag_step(pt(50.0, 60.0), Some(0.016)));
        assert!(s.is_dragging());
        assert!((s.offset - 40.0).abs() < 0.01);
        let _ = s.release();
        assert!(!s.is_dragging());
        assert!(s.take_dragged());
        assert!(!s.take_dragged());
    }

    #[test]
    fn scroll_thumb_drag_and_inertia_settle() {
        let pt = |x, y| Pt { x, y };
        let mut s = Scroll::default();
        let view = Rect::new(0.0, 0.0, 300.0, 200.0);
        let track = Rect::new(292.0, 10.0, 4.0, 180.0);
        // Click below thumb jumps and grabs thumb immediately.
        assert!(s.press(pt(294.0, 170.0), view, Some(track), 600.0));
        assert!(s.is_dragging());
        assert!(s.offset > 150.0);
        assert!(s.drag_step(pt(294.0, 10.0), Some(0.016)));
        assert_eq!(s.offset, 0.0);
        assert!(s.release_as(true));
        assert!(s.take_dragged());

        // Fast flick builds velocity and coasts via exponential inertia decay.
        assert!(!s.press(pt(40.0, 150.0), view, Some(track), 600.0));
        assert!(s.drag_step(pt(40.0, 110.0), Some(0.016)));
        let after_drag = s.offset;
        assert!(s.velocity > 100.0);
        let _ = s.release_as(true);
        assert!(s.step_dt(0.016, true));
        assert!(s.offset > after_drag);
        for _ in 0..180 {
            let _ = s.step_dt(0.016, true);
        }
        assert!(!s.animating_inner(true));
        assert!(s.offset <= 400.0);
    }

    #[test]
    fn scroll_reduced_motion_snaps_immediately() {
        let mut s = Scroll { target: 180.0, max_off: 400.0, ..Default::default() };
        assert!(s.step_dt(0.016, false));
        assert_eq!(s.offset, 180.0);
        assert!(!s.animating_inner(false));
    }

    #[test]
    fn scroll_wheel_preserves_momentum_and_glides_smoothly() {
        let mut s = Scroll::default();
        assert!(s.wheel_as(-1.0, 800.0, 200.0, true));
        assert!(s.step_dt(1.0 / 60.0, true));
        assert!(s.velocity > 0.0);
        let v_before = s.velocity;
        // A second wheel notch adds to the target without resetting velocity.
        assert!(s.wheel_as(-1.0, 800.0, 200.0, true));
        assert_eq!(s.velocity, v_before);
        for _ in 0..120 {
            let _ = s.step_dt(1.0 / 60.0, true);
        }
        assert!(!s.animating_inner(true));
        assert!((s.offset - s.target).abs() < 0.01);
    }

    #[test]
    fn scroll_wheel_scaled_ramps_and_snaps_when_unanimated() {
        let mut s = Scroll::default();
        assert!(s.wheel_scaled(-1.0, 1200.0, 200.0, 1.65, false));
        let first = s.offset;
        assert!((first - ROW * 1.45 * 1.65).abs() < 0.01);
        assert!(!s.animating_inner(false));
        assert!(s.wheel_scaled(-1.0, 1200.0, 200.0, 1.65, false));
        assert!(s.offset - first > first);
    }

    #[test]
    fn slider_handle_hit_and_double_click_reset() {
        let r = Rect::new(100.0, 10.0, 160.0, 24.0);
        // Track is x=108..252 (w=144), cy=22.
        assert!(slider_handle_hit(r, 0.0, false, Pt { x: 108.0, y: 22.0 }));
        assert!(slider_handle_hit(r, 0.5, false, Pt { x: 180.0, y: 22.0 }));
        assert!(slider_handle_hit(r, 1.0, false, Pt { x: 252.0, y: 22.0 }));
        assert!(!slider_handle_hit(r, 0.5, false, Pt { x: 120.0, y: 22.0 }));

        let mut dc = DoubleClick::default();
        let t0 = Instant::now();
        assert!(!dc.click_at(1u32, t0, Duration::from_millis(400)));
        dc.reset();
        assert!(!dc.click_at(1u32, t0 + Duration::from_millis(50), Duration::from_millis(400)));
        assert!(dc.click_at(1u32, t0 + Duration::from_millis(100), Duration::from_millis(400)));
    }

    #[test]
    fn slider_anim_glides_and_stretches_on_drag() {
        let mut s = SliderAnim::new(0.2);
        assert!(!s.animating());

        // Non-drag target change glides smoothly to 0.8.
        s.aim(0.8, true, false, true);
        assert!(s.animating());
        for _ in 0..120 {
            if !s.step(1.0 / 60.0) {
                break;
            }
        }
        assert!(!s.animating());
        assert!((s.state().pos - 0.8).abs() < 0.01);
        assert!((s.state().hover - 1.0).abs() < 0.01);

        // Dragging tracks the cursor immediately (no lag) and stretches active toward 1.0.
        s.aim(0.35, true, true, true);
        assert_eq!(s.state().pos, 0.35);
        for _ in 0..60 {
            let _ = s.step(1.0 / 60.0);
        }
        assert!((s.state().active - 1.0).abs() < 0.05);

        // Out-of-bounds drag rubber-bands heavily past 1.0 (capped below 1.09), then snaps back on release.
        s.aim(1.30, true, true, true);
        assert!(s.state().pos > 1.0 && s.state().pos < 1.09);

        s.aim(1.0, false, false, true);
        for _ in 0..90 {
            if !s.step(1.0 / 60.0) {
                break;
            }
        }
        assert!((s.state().pos - 1.0).abs() < 0.01);
        assert!(s.state().active < 0.01);

        // Reduced motion snaps without rubber-band stretch.
        s.aim(0.9, true, true, false);
        assert!(!s.animating());
        assert_eq!(s.state().pos, 0.9);
        assert_eq!(s.state().active, 0.0);
    }
}
