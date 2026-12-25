//! The looks of the Pomodoro, Timer and Stopwatch on the dock. Borrowed from other widgets: the play button styles of
//! Now Playing, the clock's flip cards, the monitors' two-line reading and vertical layout.

use super::{est_w, Phase};
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Rect};
use crate::theme::{Tokens, C};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonLook {
    /// A progress ring around the glyph.
    #[default]
    Ring,
    /// A filled circle inside the ring.
    Solid,
    /// A rounded tile that fills up as the round goes.
    Tile,
    /// The glyph alone.
    Icon,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeLook {
    #[default]
    Mono,
    Plain,
    Large,
    /// The phase over the time.
    Stacked,
    /// Flip-clock cards for minutes and seconds.
    Flip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    #[default]
    Accent,
    Tomato,
    Text,
}

pub const BUTTONS: [ButtonLook; 4] = [ButtonLook::Ring, ButtonLook::Solid, ButtonLook::Tile, ButtonLook::Icon];
pub const TIMES: [TimeLook; 5] = [TimeLook::Mono, TimeLook::Plain, TimeLook::Large, TimeLook::Stacked, TimeLook::Flip];
pub const TONES: [Tone; 3] = [Tone::Accent, Tone::Tomato, Tone::Text];

/// Least bar height for the vertical layout; lower bars stay horizontal.
pub const VERTICAL_BAR: f32 = 40.0;
/// The time under the button in the vertical layout.
const SMALL: f32 = 11.0;

impl Tone {
    /// The color of the running phase.
    pub fn color(self, t: &Tokens, phase: Phase) -> C {
        match (self, phase) {
            (Tone::Text, _) => t.text,
            (Tone::Accent, Phase::Focus) => t.accent,
            (Tone::Tomato, Phase::Focus) => t.danger,
            _ => t.ok,
        }
    }

    /// The color of every part once one is picked, over the dock's synced accent and the
    /// widget's own icon and text colors; None for `Accent`, which leaves those alone.
    pub fn forced(self, t: &Tokens, phase: Phase) -> Option<C> {
        (self != Tone::Accent).then(|| self.color(t, phase))
    }

    /// The glyph on a solid button of this color.
    fn on(self, t: &Tokens, phase: Phase) -> C {
        if self == Tone::Accent && phase == Phase::Focus {
            t.on_accent
        } else {
            t.surface_solid
        }
    }
}

/// What the button shows.
pub struct Button {
    pub look: ButtonLook,
    pub tone: Tone,
    pub phase: Phase,
    pub idle: bool,
    pub frac: f32,
    /// The glyph, and whether it is drawn filled.
    pub name: &'static str,
    pub filled: bool,
    /// Across, and the size of the glyph.
    pub d: f32,
    pub glyph: f32,
}

impl Button {
    pub fn draw(&self, cv: &mut Canvas, cx: f32, cy: f32, t: &Tokens) {
        let color = self.tone.color(t, self.phase);
        let (d, frac) = (self.d, self.frac);
        let ring = |cv: &Canvas, track: C, width: f32| {
            let rad = d / 2.0 - width / 2.0;
            cv.stroke_circle(cx, cy, rad, track, width);
            cv.arc(cx, cy, rad, 0.0, frac, color, width);
        };
        let forced = self.tone.forced(t, self.phase);
        let track = forced.map_or(t.line_strong, |c| c.a(0.35));
        let mut ink = if self.idle { forced.unwrap_or_else(|| t.icon2()) } else { color };
        match self.look {
            ButtonLook::Ring => ring(cv, track, 2.5),
            ButtonLook::Solid => {
                ring(cv, track, 2.0);
                cv.fill_circle(cx, cy, (d / 2.0 - 3.5).max(4.0), color);
                ink = self.tone.on(t, self.phase);
            }
            ButtonLook::Tile => {
                let tile = Rect::new(cx - d / 2.0, cy - d / 2.0, d, d);
                cv.fill_rrect(tile, d * 0.28, color.a(0.16));
                if frac > 0.0 {
                    let h = d * frac;
                    cv.clip(Rect::new(tile.x, tile.bottom() - h, d, h));
                    cv.fill_rrect(tile, d * 0.28, color.a(0.32));
                    cv.unclip();
                }
            }
            ButtonLook::Icon => {}
        }
        // A bare glyph has the whole button to itself.
        let size = if self.look == ButtonLook::Icon { self.glyph * 1.35 } else { self.glyph };
        cv.icon(self.name, cx, cy, size, ink, self.filled);
    }
}

/// What the widest reading needs: its characters, and whether it has an hours part.
#[derive(Clone, Copy)]
pub struct Span {
    pub chars: usize,
    pub hours: bool,
}

/// The room the time takes beside the button.
pub fn time_width(look: TimeLook, bar: f32, span: Span) -> f32 {
    match look {
        TimeLook::Mono | TimeLook::Plain | TimeLook::Stacked => est_w(span.chars, 12.5),
        TimeLook::Large => est_w(span.chars, 16.0),
        TimeLook::Flip => cards_width(card_height(bar), span.hours),
    }
}

/// The room the time takes under the button.
pub fn small_width(look: TimeLook, span: Span) -> f32 {
    match look {
        TimeLook::Flip => cards_width(14.0, span.hours),
        _ => est_w(span.chars, SMALL),
    }
}

fn cards_width(h: f32, hours: bool) -> f32 {
    let n = if hours { 3.0 } else { 2.0 };
    n * card_width(h) + (n - 1.0) * 3.0
}

fn card_height(bar: f32) -> f32 {
    (bar - 20.0).clamp(14.0, 28.0)
}

fn card_width(h: f32) -> f32 {
    (h * 0.95).max(17.0)
}

/// The clock's split cards: minutes and seconds, with the hours ahead when the span has them.
#[allow(clippy::too_many_arguments)]
fn flip(cv: &mut Canvas, secs: u64, hours: bool, left: f32, cy: f32, h: f32, ink: C, t: &Tokens) {
    let w = card_width(h);
    let size = (h * 0.55).max(9.5);
    let parts = if hours { vec![secs / 3600, secs / 60 % 60, secs % 60] } else { vec![secs / 60, secs % 60] };
    for (i, value) in parts.into_iter().enumerate() {
        let card = Rect::new(left + i as f32 * (w + 3.0), cy - h / 2.0, w, h);
        cv.fill_rrect(card, 4.0, t.surface3);
        cv.text_font(&format!("{value:02}"), card, Font::Mono, size, 700, ink, Align::Center);
        cv.fill_rect(Rect::new(card.x, card.cy() - 0.5, w, 1.0), t.line_strong);
    }
}

/// A reading of the time: as text, and as whole seconds for the flip cards.
pub struct Reading<'a> {
    pub text: &'a str,
    pub secs: u64,
    pub span: Span,
    /// Goes over the time in the 2-line look.
    pub label: &'a str,
}

/// The time beside the button, in `area`. `rounds` draws a dot for each finished one.
#[allow(clippy::too_many_arguments)]
pub fn draw_time(cv: &mut Canvas, look: TimeLook, area: Rect, read: &Reading, phase: Phase, tone: Tone, rounds: usize, ink: C, t: &Tokens) {
    let forced = tone.forced(t, phase);
    let text = read.text;
    let (font, size) = match look {
        TimeLook::Flip => return flip(cv, read.secs, read.span.hours, area.x, area.cy(), card_height(area.h), ink, t),
        TimeLook::Stacked => {
            cv.text(read.label, Rect::new(area.x, area.cy() - 15.0, area.w, 13.0), 10.0, 600, forced.map_or(t.text2, |c| c.a(0.72)), Align::Leading);
            cv.text(text, Rect::new(area.x, area.cy() - 2.0, area.w, 16.0), 12.5, 600, ink, Align::Leading);
            return;
        }
        TimeLook::Mono => (Font::Mono, 12.5),
        TimeLook::Plain => (Font::Text, 13.0),
        TimeLook::Large => (Font::Text, 16.0),
    };
    if rounds == 0 {
        cv.text_font(text, area, font, size, 600, ink, Align::Leading);
        return;
    }
    cv.text_font(text, Rect::new(area.x, area.cy() - 15.0, area.w, 18.0), font, size, 600, ink, Align::Leading);
    for i in 0..rounds.min(8) {
        cv.fill_circle(area.x + 2.0 + i as f32 * 6.0, area.cy() + 9.0, 2.0, forced.unwrap_or(t.accent));
    }
}

/// The time under the button, centered in `area`.
pub fn draw_small_time(cv: &mut Canvas, look: TimeLook, area: Rect, read: &Reading, ink: C, t: &Tokens) {
    if look == TimeLook::Flip {
        return flip(cv, read.secs, read.span.hours, area.cx() - small_width(look, read.span) / 2.0, area.cy(), 14.0, ink, t);
    }
    let font = if look == TimeLook::Mono { Font::Mono } else { Font::Text };
    cv.text_font(read.text, area, font, SMALL, 600, ink, Align::Center);
}
