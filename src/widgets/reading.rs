//! The looks of the widgets that are one icon and one value: Screen time and Sunrise and
//! sunset. The value beside, under or without the icon, in a capsule or with a ring.

use serde::{Deserialize, Serialize};

use super::Env;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Rect};
use crate::theme::C;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadStyle {
    /// The icon beside the value.
    #[default]
    Icon,
    /// The value alone.
    Text,
    /// A label over the value.
    Stacked,
    /// Icon and value on a filled capsule.
    Pill,
    /// A progress ring around the icon.
    Ring,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ink {
    #[default]
    Default,
    Accent,
    Green,
    Red,
}

pub const STYLES: [ReadStyle; 5] = [ReadStyle::Icon, ReadStyle::Text, ReadStyle::Stacked, ReadStyle::Pill, ReadStyle::Ring];
pub const INKS: [Ink; 4] = [Ink::Default, Ink::Accent, Ink::Green, Ink::Red];
/// Least bar height for the vertical layout; lower bars stay horizontal.
const VERTICAL_BAR: f32 = 40.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub style: ReadStyle,
    pub color: Ink,
    /// The icon over the value.
    pub vertical: bool,
    /// Which of the widget's icons.
    pub icon: u8,
}

/// What a widget has to show.
pub struct Reading<'a> {
    pub icon: &'static str,
    pub text: &'a str,
    /// Goes over the value in the 2-line style.
    pub label: &'a str,
    /// How full the ring is.
    pub frac: f32,
    /// Past a limit the user set.
    pub over: bool,
}

impl Look {
    fn stacks(&self, env: &Env) -> bool {
        self.vertical && env.bar >= VERTICAL_BAR && !matches!(self.style, ReadStyle::Text | ReadStyle::Stacked)
    }

    fn ring_d(env: &Env) -> f32 {
        (env.bar - 12.0).max(20.0)
    }

    /// How much room the icon, or its ring, takes across.
    fn mark(&self, env: &Env) -> f32 {
        if self.style == ReadStyle::Ring { Self::ring_d(env) } else { env.icon }
    }

    pub fn width(&self, env: &Env, text: &str, label: &str) -> f32 {
        if self.stacks(env) {
            return env.measure(text, Font::Text, 11.0, 600).max(self.mark(env).min(env.bar - 22.0)) + 14.0;
        }
        let value = env.measure(text, Font::Text, 13.0, 600);
        match self.style {
            ReadStyle::Text => value + 20.0,
            ReadStyle::Stacked => 10.0 + env.icon + 6.0 + value.max(env.measure(label, Font::Text, 10.0, 600)) + 10.0,
            ReadStyle::Pill => 14.0 + env.icon + 6.0 + value + 14.0,
            _ => 10.0 + self.mark(env) + 6.0 + value + 10.0,
        }
    }

    /// The icon's and the value's color.
    fn inks(&self, env: &Env, over: bool) -> (C, C) {
        let t = env.t;
        if over {
            return (t.warn, t.warn);
        }
        match self.color {
            Ink::Default => (t.icon2(), t.text),
            Ink::Accent => (t.accent, t.accent),
            Ink::Green => (t.ok, t.ok),
            Ink::Red => (t.danger, t.danger),
        }
    }

    pub fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env, read: &Reading) {
        let t = env.t;
        let (icon_ink, ink) = self.inks(env, read.over);
        let stacked = self.stacks(env);
        if self.style == ReadStyle::Pill {
            let pill = Rect::new(r.x + 3.0, r.y + 4.0, r.w - 6.0, r.h - 8.0);
            let fill = if self.color == Ink::Default && !read.over { t.surface3 } else { icon_ink.a(0.18) };
            cv.fill_rrect(pill, if stacked { crate::theme::RADIUS_MD } else { pill.h / 2.0 }, fill);
        }
        let ring = |cv: &mut Canvas, cx: f32, cy: f32, d: f32| {
            let color = if self.color == Ink::Default && !read.over { t.accent } else { icon_ink };
            cv.stroke_circle(cx, cy, d / 2.0 - 1.25, t.line_strong, 2.5);
            cv.arc(cx, cy, d / 2.0 - 1.25, 0.0, read.frac, color, 2.5);
        };
        if stacked {
            let (cx, cy) = (r.cx(), r.cy() - 8.0);
            if self.style == ReadStyle::Ring {
                let d = (env.bar - 22.0).max(18.0).min(Self::ring_d(env));
                ring(cv, cx, cy, d);
                cv.icon(read.icon, cx, cy, d * 0.55, icon_ink, false);
            } else {
                cv.icon(read.icon, cx, cy, env.icon.min(env.bar - 22.0), icon_ink, false);
            }
            cv.text(read.text, Rect::new(r.x, r.cy() + 4.0, r.w, 15.0), 11.0, 600, ink, Align::Center);
            return;
        }
        if self.style == ReadStyle::Text {
            cv.text(read.text, r, 13.0, 600, ink, Align::Center);
            return;
        }
        let mark = self.mark(env);
        let left = r.x + if self.style == ReadStyle::Pill { 14.0 } else { 10.0 };
        let cx = left + mark / 2.0;
        if self.style == ReadStyle::Ring {
            ring(cv, cx, r.cy(), mark);
            cv.icon(read.icon, cx, r.cy(), mark * 0.55, icon_ink, false);
        } else {
            cv.icon(read.icon, cx, r.cy(), env.icon, icon_ink, false);
        }
        let x = left + mark + 6.0;
        if self.style == ReadStyle::Stacked {
            cv.text(read.label, Rect::new(x, r.cy() - 15.0, r.right() - x, 13.0), 10.0, 600, t.text2, Align::Leading);
            cv.text(read.text, Rect::new(x, r.cy() - 2.0, r.right() - x, 16.0), 13.0, 600, ink, Align::Leading);
            return;
        }
        cv.text(read.text, Rect::new(x, r.y, r.right() - x, r.h), 13.0, 600, ink, Align::Leading);
    }
}
