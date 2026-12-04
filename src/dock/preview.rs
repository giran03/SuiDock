//! The live preview in a widget's settings popup: the widget on the dock, drawn a second
//! time with the dock's own colors and sizes, so that a change shows as it is made.

use super::{widget_look, Dock};
use crate::config::Config;
use crate::render::{Canvas, Pt, Rect};
use crate::theme;
use crate::widgets::{Env, Kind, Widget};

/// Room above and below the bar inside the stage the preview stands on.
pub const STAGE_PAD: f32 = 6.0;
/// Room beside the widget inside its piece of bar.
const SIDE: f32 = 10.0;

/// What became of a preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Drawn,
    /// The widget keeps state as it draws, so only the dock may draw it.
    OnDockOnly,
    /// It takes no room just now (nothing playing, no battery).
    Nothing,
    /// This dock does not have it.
    NotHere,
}

impl Shown {
    /// What the stage says in place of a drawing.
    pub fn message(self) -> Option<&'static str> {
        match self {
            Shown::Drawn => None,
            Shown::OnDockOnly => Some("Changes show on the dock as you make them"),
            Shown::Nothing => Some("Nothing to show right now"),
            Shown::NotHere => Some("Add it to the dock to preview it"),
        }
    }
}

/// Apps records where its icons are, in screen pixels, for drops and animations: drawing it
/// anywhere else would move them.
fn safe_to_draw(k: Kind) -> bool {
    k != Kind::Apps
}

/// Draws `w`, `width` wide, on a piece of bar in the middle of `area`. A widget wider than
/// the area is scaled down to fit it.
pub fn draw_on_bar(cv: &mut Canvas, w: &dyn Widget, width: f32, area: Rect, env: &Env) {
    let t = env.t;
    let bar = env.bar;
    let look = env.cfg.look_ref(w.kind());
    let slot_tokens = widget_look::effective_tokens(t, look);
    let slot_env = Env { t: &slot_tokens, icon: widget_look::effective_icon(env.icon, look), ..*env };
    let (outer_w, _, _) = widget_look::measure_outer(width, bar, look);
    let wanted = (outer_w + 2.0 * SIDE).max(1.0);
    let scale = ((area.w - 2.0 * STAGE_PAD) / wanted).clamp(0.1, 1.0);
    let mid = Pt { x: area.cx(), y: area.cy() };
    let strip = Rect::new(mid.x - wanted / 2.0, mid.y - bar / 2.0, wanted, bar);
    let slot_rect = Rect::new(strip.x + SIDE, strip.y, outer_w, bar);
    let inner = widget_look::inner_rect(slot_rect, width, look);
    cv.clip(area);
    let old = (scale < 1.0).then(|| cv.push_transform(mid, 0.0, scale, scale));
    cv.fill_rrect(strip, theme::RADIUS_MD, t.surface_solid);
    cv.stroke_rrect(strip.inset(0.5, 0.5), theme::RADIUS_MD, t.line_strong, 1.0);
    widget_look::draw_backdrop(cv, slot_rect, look, &slot_tokens);
    w.draw(cv, inner, &slot_env);
    if let Some(old) = old {
        cv.pop_transform(old);
    }
    cv.unclip();
}

impl Dock {
    /// Draws the widget `k` as this dock shows it now, in `area`.
    pub fn draw_preview(&self, cv: &mut Canvas, k: Kind, area: Rect, cfg: &Config) -> Shown {
        let slot = self
            .zones
            .iter()
            .flatten()
            .chain(self.inline_docks.iter().flat_map(|d| d.slots.iter()))
            .find(|s| s.w.kind() == k);
        let Some(slot) = slot else { return Shown::NotHere };
        if !safe_to_draw(k) {
            return Shown::OnDockOnly;
        }
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let look = cfg.look_ref(k);
        let slot_tokens = widget_look::effective_tokens(&t, look);
        let slot_env = Env { t: &slot_tokens, icon: widget_look::effective_icon(env.icon, look), ..env };
        let sample = slot.w.preview_sample(&slot_env);
        let w = sample.as_deref().unwrap_or(slot.w.as_ref());
        let width = w.width(&slot_env, area.w);
        if width <= 0.0 {
            return Shown::Nothing;
        }
        draw_on_bar(cv, w, width, area, &env);
        Shown::Drawn
    }
}
