//! Rows that hold several controls: related switches as chips that wrap under one label, and
//! related actions as buttons side by side. Each member keeps its own id, so a click is
//! handled as it would be on a row of its own.

use std::borrow::Cow;

use super::{button_rect, pulse_page, Builder, Ctl, Env, Hit, Id, ROW_H};
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::theme::C;
use crate::widgets::ui;

/// Room in a chip for the tick, kept while it is off so that chips never move.
const TICK_W: f32 = 18.0;
const BUTTON_GAP: f32 = 8.0;
/// The least room a row's label and hint keep beside its buttons.
const MIN_TEXT_W: f32 = 230.0;
/// Height at the foot of a row for buttons that do not fit beside the text.
pub(super) const BUTTON_FOOT: f32 = 42.0;

/// One switch of a toggle group.
#[derive(Clone)]
pub(super) struct Chip {
    pub label: Cow<'static, str>,
    /// Shown under the group's label while the pointer is on the chip.
    pub about: &'static str,
    pub on: bool,
    pub id: Id,
    /// Why it cannot be switched now.
    pub reason: Option<&'static str>,
}

pub(super) fn chip(label: impl Into<Cow<'static, str>>, about: &'static str, on: bool, id: Id) -> Chip {
    Chip { label: label.into(), about, on, id, reason: None }
}

impl Chip {
    pub fn off_if(mut self, reason: Option<&'static str>) -> Chip {
        self.reason = reason;
        self
    }

    /// True when `query`, in lower case, is in what the chip says.
    pub fn matches(&self, query: &str) -> bool {
        self.label.to_lowercase().contains(query) || self.about.to_lowercase().contains(query)
    }
}

/// One button of a button group.
#[derive(Clone)]
pub(super) struct Action {
    pub label: &'static str,
    pub icon: &'static str,
    pub danger: bool,
    pub id: Id,
}

pub(super) fn action(label: &'static str, icon: &'static str, id: Id) -> Action {
    Action { label, icon, danger: false, id }
}

impl Action {
    pub fn danger(mut self) -> Action {
        self.danger = true;
        self
    }
}

pub(super) fn chip_widths(chips: &[Chip], env: &Env) -> Vec<f32> {
    chips.iter().map(|c| env.measure(&c.label, Font::Text, ui::BODY - 0.5, 500) + 26.0 + TICK_W).collect()
}

/// True when buttons beside the text would leave it too little of a row `row_w` wide.
/// Judged from the label lengths, so that layout, drawing and clicks agree.
pub(super) fn stacked(row_w: f32, actions: &[Action]) -> bool {
    let buttons: f32 = actions.iter().map(|a| a.label.len() as f32 * 7.5 + 62.0).sum();
    row_w - buttons - 32.0 < MIN_TEXT_W
}

/// The buttons of a group, laid out leftwards from the row's right end, in reading order:
/// beside the text, or along the row's foot when there is no room beside it.
pub(super) fn action_rects(row: Rect, actions: &[Action], env: &Env) -> Vec<Rect> {
    let row = if stacked(row.w, actions) { Rect { y: row.bottom() - BUTTON_FOOT, h: BUTTON_FOOT - 4.0, ..row } } else { row };
    let mut right = row.right();
    let mut out: Vec<Rect> = actions
        .iter()
        .rev()
        .map(|a| {
            let r = button_rect(Rect { w: right - row.x, ..row }, a.label, env);
            right = r.x - BUTTON_GAP + 16.0;
            r
        })
        .collect();
    out.reverse();
    out
}

/// What a click at `p` on a group does.
pub(super) fn hit(row: Rect, ctl: &Ctl, p: Pt, env: &Env) -> Option<Hit> {
    match ctl {
        Ctl::Multi(chips) => {
            let i = pulse_page::row_chips(row, true, ctl, env).iter().position(|r| r.contains(p))?;
            let c = &chips[i];
            Some(if c.reason.is_some() { Hit::ChipNote(c.id) } else { Hit::Toggle(c.id) })
        }
        Ctl::Buttons(actions) => {
            let i = action_rects(row, actions, env).iter().position(|r| r.contains(p))?;
            Some(Hit::Button(actions[i].id))
        }
        _ => None,
    }
}

/// The note under a toggle group's label: about the chip under the pointer, else the group's.
pub(super) fn note<'a>(chips: &[Chip], hover: Option<Hit>, group: Option<&'a str>) -> Option<&'a str> {
    let under = match hover {
        Some(Hit::Toggle(id) | Hit::ChipNote(id)) => chips.iter().find(|c| c.id == id),
        _ => None,
    };
    under.map(|c| c.reason.unwrap_or(c.about)).filter(|s| !s.is_empty()).or(group)
}

pub(super) fn draw_chips(cv: &mut Canvas, row: Rect, ctl: &Ctl, hover: Option<Hit>, env: &Env) {
    let Ctl::Multi(chips) = ctl else { return };
    let t = env.t;
    for (r, c) in pulse_page::row_chips(row, true, ctl, env).into_iter().zip(chips) {
        let off = c.reason.is_some();
        let hovered = !off && hover == Some(Hit::Toggle(c.id));
        if off {
            cv.push_opacity(0.42);
        }
        cv.fill_rrect(r, r.h / 2.0, if c.on { t.accent.a(0.22) } else if hovered { t.surface3 } else { t.surface2 });
        cv.stroke_rrect(r.inset(0.5, 0.5), r.h / 2.0, if c.on { t.accent } else { t.line_strong }, 1.0);
        // The tick says "on" without relying on the colour.
        if c.on {
            cv.icon("check", r.x + 17.0, r.cy(), 15.0, t.accent, false);
        } else {
            cv.stroke_circle(r.x + 17.0, r.cy(), 5.0, t.line_strong, 1.2);
        }
        let text = Rect::new(r.x + 28.0, r.y, r.w - 36.0, r.h);
        cv.text(&c.label, text, ui::BODY - 0.5, 500, if c.on { t.text } else { t.text2 }, Align::Leading);
        if off {
            cv.pop_opacity();
        }
    }
}

/// A settings button; a dangerous one is red until pointed at, then filled.
pub(super) fn draw_button(cv: &Canvas, r: Rect, label: &str, icon: &str, danger: bool, hovered: bool, env: &Env) {
    let t = env.t;
    if !danger {
        ui::button(cv, r, label, Some(icon), false, hovered, env);
        return;
    }
    cv.fill_rrect(r, r.h / 2.0, if hovered { t.danger } else { t.danger.a(0.14) });
    let fg = if hovered { C::rgb(0xffffff) } else { t.danger };
    let tw = env.measure(label, Font::Text, ui::BODY, 600);
    let x = r.cx() - (tw + 22.0) / 2.0;
    cv.icon(icon, x + 8.0, r.cy(), 16.0, fg, false);
    cv.text(label, Rect::new(x + 22.0, r.y, tw + 2.0, r.h), ui::BODY, 600, fg, Align::Leading);
}

impl Builder {
    /// A toggle group; nothing when it has no chips. Its note keeps its room, so the chips
    /// stay put while the pointer moves over them.
    pub(super) fn group(&mut self, env: &Env, label: impl Into<String>, about: &'static str, chips: Vec<Chip>) {
        let Some(first) = chips.first().map(|c| c.id) else { return };
        let h = pulse_page::group_height(self, &chips, env);
        self.row(h, label, Some(about), Ctl::Multi(chips), Some(first));
    }

    /// Related actions on one row.
    pub(super) fn actions(&mut self, label: impl Into<String>, hint: Option<&'static str>, actions: Vec<Action>) {
        let Some(first) = actions.first().map(|a| a.id) else { return };
        self.row(ROW_H, label, hint, Ctl::Buttons(actions), Some(first));
    }
}
