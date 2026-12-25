//! The glass gradient in the colours of the playing song's cover art, built as SuiNotch
//! builds it: the cover's two colours, blending straight across the whole surface at an
//! angle that drifts. While there is no cover to take them from, the glass keeps the
//! colours the user chose.

use std::time::Instant;

use super::pulse::color::{self, deep, pale, Fade};
use crate::pulse_config::CoverMode;
use crate::theme::{Glass, C};

/// How much of the cover shows through when the user has not set a tint strength: the
/// default tint is too faint to tell one song from another.
const MIN_OPACITY: f32 = 0.30;
/// Share of the cover's colour in a solid style, so that black stays dark and white light.
const SOLID_SHARE: f32 = 0.3;
/// How far to each side the gradient's angle drifts, in degrees, and how fast in
/// radians a second.
const SWAY_DEG: f32 = 20.0;
const SWAY_RATE: f32 = 0.45;

/// The cover's two colours; None while nothing plays or the art gives none.
pub fn playing_colors(now: Instant) -> Option<[C; 2]> {
    color::with_now(|n| n.cover(CoverMode::Vivid, now).or_else(|| n.cover(CoverMode::Soft, now)))
}

/// How the surface being tinted looks.
#[derive(Clone, Copy)]
pub struct Surface {
    /// Light text on it, so the colours are held back; dark text gets paler ones.
    pub dark: bool,
    /// The user set the tint strength, which then stays as it is.
    pub own_opacity: bool,
}

/// The gradient, cross-fading as songs change, for one surface. A fade runs through four
/// stops, so that a gradient of the user's with more than two changes over without a jump.
#[derive(Default)]
pub struct SongTint {
    low: Fade,
    high: Fade,
    /// The gradient's tightness, horizontally in `r` and vertically in `g`.
    span: Fade,
    /// The glass differs from the user's own colours.
    tinted: bool,
    /// Where the drift is counted from.
    swaying_since: Option<Instant>,
}

/// The user's gradient resampled to four evenly spaced stops, to fade from and back to.
fn own_stops(g: &Glass) -> [C; 4] {
    let mut stops = [g.tint; 4];
    let mut len = 1usize;
    for c in [g.tint2, g.tint3, g.tint4].into_iter().flatten() {
        stops[len] = c;
        len += 1;
    }
    std::array::from_fn(|i| {
        let at = i as f32 / 3.0 * (len - 1) as f32;
        let from = at as usize;
        let to = (from + 1).min(len - 1);
        let c = stops[from].lerp(stops[to], at - from as f32);
        C { a: g.tint.a, ..c }
    })
}

/// Four even stops from one of the cover's colours to the other, fitted to the surface
/// they go on.
fn song_stops(g: &Glass, own: &[C; 4], [a, b]: [C; 2], surface: Surface) -> [C; 4] {
    std::array::from_fn(|i| {
        let c = a.lerp(b, i as f32 / 3.0);
        if g.solid {
            return C { a: g.tint.a, ..own[i].lerp(c, SOLID_SHARE) };
        }
        let c = if surface.dark { deep(c, 0.2) } else { pale(c, 0.35) };
        let a = if surface.own_opacity { g.tint.a } else { g.tint.a.max(MIN_OPACITY) };
        C { a, ..c }
    })
}

impl SongTint {
    /// Colours `g` for `song`, fading from what was shown before unless `instant`. True
    /// while the fade needs more frames.
    pub fn apply(&mut self, g: &mut Glass, song: Option<[C; 2]>, surface: Surface, instant: bool, now: Instant) -> bool {
        let own = own_stops(g);
        let resting = song.is_none() && !self.tinted;
        let target = song.map_or(own, |pair| song_stops(g, &own, pair, surface));
        let [a, b] = self.low.toward([target[0], target[1]], instant || resting, now);
        let [c, d] = self.high.toward([target[2], target[3]], instant || resting, now);
        let [x, y] = g.grad_scale;
        let span = song.map_or(C { r: x, g: y, b: 0.0, a: 0.0 }, |_| C { r: 1.0, g: 1.0, b: 0.0, a: 0.0 });
        let [span, _] = self.span.toward([span; 2], instant || resting, now);
        let fading = self.low.fading() || self.high.fading() || self.span.fading();
        self.tinted = song.is_some() || fading;
        if self.tinted {
            g.tint = a;
            (g.tint2, g.tint3, g.tint4) = if fading { (Some(b), Some(c), Some(d)) } else { (Some(d), None, None) };
            g.grad_scale = [span.r, span.g];
        }
        fading
    }

    /// Turns the gradient a little further to one side or the other. Call each frame while
    /// a song colours it and it may move.
    pub fn sway(&mut self, g: &mut Glass, now: Instant) {
        let since = *self.swaying_since.get_or_insert(now);
        let secs = now.saturating_duration_since(since).as_secs_f32();
        g.grad_angle += (secs * SWAY_RATE).sin() * SWAY_DEG;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::config::Style;
    use crate::theme;

    const SURFACE: Surface = Surface { dark: true, own_opacity: false };

    #[test]
    fn the_glass_fades_to_the_cover_and_back_to_the_users_colours() {
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        let plain = theme::glass(Style::LiquidGlass, true);
        let cover = [C::rgb(0xff0000), C::rgb(0x0000ff)];
        let mut tint = SongTint::default();
        let shown = |tint: &mut SongTint, song, t| {
            let mut g = plain;
            let fading = tint.apply(&mut g, song, SURFACE, false, t);
            (g, fading)
        };
        // Nothing playing: the user's glass is left alone.
        assert_eq!(shown(&mut tint, None, t0), (plain, false));
        let (_, fading) = shown(&mut tint, Some(cover), at(1.0));
        assert!(fading);
        let (g, fading) = shown(&mut tint, Some(cover), at(2.0));
        assert!(!fading);
        assert_eq!(g.tint.a, MIN_OPACITY);
        let second = g.tint2.unwrap();
        assert!(g.tint.r > 0.7 && g.tint.b < 0.1, "{:?}", g.tint);
        assert!(second.b > 0.7 && second.r < 0.1, "{second:?}");
        assert!(g.tint3.is_none() && g.tint4.is_none());
        assert_eq!(g.grad_scale, [1.0, 1.0]);
        // The music stops: it fades back, then leaves the glass alone again.
        assert!(shown(&mut tint, None, at(3.0)).1);
        assert_eq!(shown(&mut tint, None, at(4.0)), (plain, false));
        assert_eq!(shown(&mut tint, None, at(5.0)), (plain, false));
    }

    #[test]
    fn a_set_strength_and_a_solid_style_are_respected() {
        let now = Instant::now();
        let cover = [C::rgb(0xff0000); 2];
        let mut g = theme::glass(Style::LiquidGlass, true);
        SongTint::default().apply(&mut g, Some(cover), Surface { own_opacity: true, ..SURFACE }, true, now);
        assert_eq!(g.tint.a, theme::glass(Style::LiquidGlass, true).tint.a);
        let mut g = theme::glass(Style::Black, true);
        SongTint::default().apply(&mut g, Some(cover), SURFACE, true, now);
        assert!(g.tint2.unwrap().r <= SOLID_SHARE && g.tint.a == 1.0, "{g:?}");
    }

    #[test]
    fn two_stops_keep_their_ends_when_resampled() {
        let mut g = theme::glass(Style::LiquidGlass, true);
        g.tint = C::rgba(0x000000, 0.5);
        g.tint2 = Some(C::rgb(0xffffff));
        let s = own_stops(&g);
        assert_eq!((s[0].r, s[3].r), (0.0, 1.0));
        assert!((s[1].r - 1.0 / 3.0).abs() < 0.01 && s.iter().all(|c| c.a == 0.5));
    }

    #[test]
    fn a_fade_runs_through_four_even_stops() {
        let t0 = Instant::now();
        let cover = [C::rgb(0xff0000), C::rgb(0x0000ff)];
        let mut tint = SongTint::default();
        let mut g = theme::glass(Style::LiquidGlass, true);
        tint.apply(&mut g, None, SURFACE, false, t0);
        let mut g = theme::glass(Style::LiquidGlass, true);
        assert!(tint.apply(&mut g, Some(cover), SURFACE, false, t0 + Duration::from_secs(1)));
        assert!(g.tint3.is_some() && g.tint4.is_some());
    }

    #[test]
    fn the_angle_drifts_to_both_sides_of_the_users() {
        let t0 = Instant::now();
        let mut tint = SongTint::default();
        let mut at = |secs: f32| {
            let mut g = theme::glass(Style::LiquidGlass, true);
            g.grad_angle = 45.0;
            tint.sway(&mut g, t0 + Duration::from_secs_f32(secs));
            g.grad_angle
        };
        let quarter = std::f32::consts::FRAC_PI_2 / SWAY_RATE;
        assert_eq!(at(0.0), 45.0);
        assert!((at(quarter) - 65.0).abs() < 0.01);
        assert!((at(quarter * 3.0) - 25.0).abs() < 0.01);
    }

    #[test]
    fn instant_apply_does_not_schedule_fade_frames() {
        let now = Instant::now();
        let cover = [C::rgb(0x224466), C::rgb(0x88aa22)];
        let mut tint = SongTint::default();
        let mut g = theme::glass(Style::LiquidGlass, true);
        assert!(!tint.apply(&mut g, Some(cover), SURFACE, true, now));
        assert!(!tint.apply(&mut g, None, SURFACE, true, now));
    }
}
