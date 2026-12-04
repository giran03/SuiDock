//! Colors for the Now playing widget, including those taken from the cover art and kept
//! readable on the dock.

use super::opts::Paint;
use crate::theme::{self, Tokens, C};

/// Contrast text needs against the dock to be read comfortably.
const READABLE: f32 = 4.5;
/// Seconds to sway from one cover color to the other and back.
const DRIFT_SECS: f32 = 9.0;

/// `c` moved towards the theme's text color until it reads against `bg`.
pub fn readable(c: C, bg: C, text: C) -> C {
    (0..=10)
        .map(|step| c.lerp(text, step as f32 / 10.0))
        .find(|shade| theme::contrast(*shade, bg) >= READABLE)
        .unwrap_or(text)
}

/// The cover's two colors at `time`, swaying between them when drifting.
pub fn drifted([a, b]: [C; 2], time: f32) -> [C; 2] {
    let t = 0.5 - 0.5 * (time / DRIFT_SECS * std::f32::consts::TAU).cos();
    [a.lerp(b, t), b.lerp(a, t)]
}

/// The color of a line set to `paint`: `own` is the theme's, `cover` the color from the art.
pub fn text_color(paint: &Paint, own: C, cover: Option<C>, t: &Tokens) -> C {
    let wanted = match paint {
        Paint::Theme => return own,
        Paint::Cover => match cover {
            Some(c) => c,
            None => return own,
        },
        Paint::Accent => t.accent,
        Paint::Custom(hex) => match theme::parse_hex(hex) {
            Some(c) => c,
            None => return own,
        },
    };
    readable(wanted, t.surface_solid, t.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_colors_are_made_readable_on_dark_and_light() {
        for t in [theme::DARK, theme::LIGHT] {
            for raw in [0x000000, 0xffffff, 0x101040, 0xffee88, 0x808080, 0xff0000] {
                let c = text_color(&Paint::Cover, t.text, Some(C::rgb(raw)), &t);
                assert!(theme::contrast(c, t.surface_solid) >= READABLE, "{raw:06x}");
            }
        }
    }

    #[test]
    fn without_a_color_the_theme_stays() {
        let t = theme::DARK;
        assert_eq!(text_color(&Paint::Cover, t.text2, None, &t), t.text2);
        assert_eq!(text_color(&Paint::Custom("nonsense".into()), t.text2, None, &t), t.text2);
        assert_eq!(text_color(&Paint::Theme, t.text2, Some(C::rgb(0xff0000)), &t), t.text2);
    }

    #[test]
    fn drift_goes_there_and_back() {
        let pair = [C::rgb(0x000000), C::rgb(0xffffff)];
        assert_eq!(drifted(pair, 0.0), pair);
        assert!((drifted(pair, DRIFT_SECS / 2.0)[0].r - 1.0).abs() < 0.01);
    }
}
