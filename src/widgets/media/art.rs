//! The cover art and the things it can be: a square, a disc that spins, a record leaving
//! its sleeve, a cassette.

use super::opts::{ArtStyle, Record, Size};
use crate::dock::pulse::color::deep;
use crate::render::image::Pixels;
use crate::render::{Canvas, Pt, Rect};
use crate::theme::{Tokens, C};

/// How far the record comes out of its sleeve, as a share of the sleeve.
const SLEEVE_OUT: f32 = 0.45;
const CASSETTE_ASPECT: f32 = 1.5;

/// The side of the art for a bar of height `bar`.
pub fn side(size: Size, wide: bool, bar: f32) -> f32 {
    let medium = if wide { (bar - 14.0).clamp(28.0, 36.0) } else { 28.0 };
    match size {
        Size::Small => 22.0,
        Size::Medium => medium,
        Size::Large => (bar - 8.0).clamp(medium, 40.0),
    }
}

/// The width the art takes, `side` being its height.
pub fn width(style: ArtStyle, side: f32) -> f32 {
    match style {
        ArtStyle::Hidden => 0.0,
        ArtStyle::Sleeve => side * (1.0 + SLEEVE_OUT),
        ArtStyle::Cassette => side * CASSETTE_ASPECT,
        _ => side,
    }
}

/// True for the styles that turn while music plays.
pub fn spins(style: ArtStyle) -> bool {
    matches!(style, ArtStyle::Vinyl | ArtStyle::Cd | ArtStyle::Sleeve | ArtStyle::Cassette)
}

/// What the art is drawn from.
pub struct Cover<'a> {
    /// The cache key and the pixels; None shows a note.
    pub image: Option<(u64, &'a Pixels)>,
    /// The cover's main color.
    pub color: C,
}

pub struct Disc {
    pub angle: f32,
    /// How far out of the sleeve, 0..1.
    pub out: f32,
    pub record: Record,
    pub tonearm: bool,
}

fn picture(cv: &mut Canvas, cover: &Cover, r: Rect, radius: f32, t: &Tokens) {
    match cover.image {
        Some((key, px)) => cv.image(&format!("art:{key}"), px, r, radius),
        None => {
            cv.fill_rrect(r, radius, t.surface3);
            cv.icon("music_note", r.cx(), r.cy(), (r.h * 0.57).max(8.0), t.icon2(), false);
        }
    }
}

/// Draws `f` turned by `angle` degrees about the middle of `r`.
fn turned(cv: &mut Canvas, r: Rect, angle: f32, f: impl FnOnce(&mut Canvas)) {
    let old = cv.push_transform(Pt { x: r.cx(), y: r.cy() }, angle, 1.0, 1.0);
    f(cv);
    cv.pop_transform(old);
}

fn vinyl(cv: &mut Canvas, cover: &Cover, r: Rect, disc: &Disc, t: &Tokens) {
    let (x, y, radius) = (r.cx(), r.cy(), r.w / 2.0);
    let body = match disc.record {
        Record::Black => C::rgb(0x111214),
        Record::Cover => deep(cover.color, 0.45),
        Record::Clear => cover.color.a(0.35),
    };
    cv.fill_circle(x, y, radius, body);
    cv.stroke_circle(x, y, radius - 0.5, t.line_strong, 1.0);
    for share in [0.86, 0.72] {
        cv.stroke_circle(x, y, radius * share, C::rgba(0xffffff, 0.12), 0.75);
    }
    // A glint that shows the turning even when the label looks the same all round.
    for start in [0.08, 0.58] {
        cv.arc(x, y, radius * 0.8, start + disc.angle / 360.0, 0.12, C::rgba(0xffffff, 0.28), 1.2);
    }
    let label = r.inset(radius * 0.42, radius * 0.42);
    turned(cv, r, disc.angle, |cv| picture(cv, cover, label, label.w / 2.0, t));
    cv.fill_circle(x, y, (radius * 0.09).max(1.0), C::rgb(0xd8d8dc));
}

fn tonearm(cv: &mut Canvas, r: Rect, out: f32, t: &Tokens) {
    let pivot = Pt { x: r.right() - 1.0, y: r.y + 2.0 };
    // It swings onto the record as the music starts.
    let tip = Pt { x: r.right() - r.w * (0.1 + 0.18 * out), y: r.y + r.h * (0.3 + 0.2 * out) };
    cv.line(pivot, tip, t.text, 1.5);
    cv.fill_circle(pivot.x, pivot.y, 2.2, t.text);
    cv.fill_circle(tip.x, tip.y, 1.8, t.accent);
}

fn cd(cv: &mut Canvas, cover: &Cover, r: Rect, angle: f32, t: &Tokens) {
    let (x, y, radius) = (r.cx(), r.cy(), r.w / 2.0);
    cv.fill_circle(x, y, radius, C::rgb(0xc9ccd4));
    turned(cv, r, angle, |cv| {
        let face = r.inset(1.5, 1.5);
        picture(cv, cover, face, face.w / 2.0, t);
    });
    // The rainbow a disc throws.
    for (i, hue) in [0xff5f6d, 0xffc371, 0x47e891, 0x4fc3ff, 0xb388ff].into_iter().enumerate() {
        cv.arc(x, y, radius - 2.5 - i as f32 * 0.5, angle / 360.0 + i as f32 * 0.035, 0.1, C::rgba(hue, 0.7), 2.0);
    }
    cv.fill_circle(x, y, radius * 0.24, C::rgba(0xe6e8ee, 0.9));
    cv.fill_circle(x, y, radius * 0.1, t.surface_solid);
}

fn cassette(cv: &mut Canvas, cover: &Cover, r: Rect, angle: f32, t: &Tokens) {
    cv.fill_rrect(r, 4.0, C::rgb(0x2b2d33));
    cv.stroke_rrect(r.inset(0.5, 0.5), 4.0, t.line_strong, 1.0);
    let label = Rect::new(r.x + 3.0, r.y + 3.0, r.w - 6.0, r.h * 0.62);
    match cover.image {
        Some((key, px)) => cv.image(&format!("art:{key}"), px, label, 2.0),
        None => cv.fill_rrect(label, 2.0, cover.color),
    }
    let window = Rect::new(r.x + r.w * 0.17, label.y + label.h * 0.2, r.w * 0.66, label.h * 0.62);
    cv.fill_rrect(window, window.h / 2.0, C::rgba(0x0c0d10, 0.85));
    let reel = (window.h / 2.0 - 1.0).max(2.0);
    for x in [window.x + window.h / 2.0, window.right() - window.h / 2.0] {
        let y = window.cy();
        cv.stroke_circle(x, y, reel, C::rgb(0xe9eaee), 1.2);
        for spoke in 0..3 {
            let a = (angle + spoke as f32 * 120.0).to_radians();
            cv.line(Pt { x, y }, Pt { x: x + reel * a.cos(), y: y + reel * a.sin() }, C::rgb(0xe9eaee), 1.0);
        }
    }
    let foot = Rect::new(r.x + r.w * 0.25, r.bottom() - r.h * 0.22, r.w * 0.5, r.h * 0.14);
    cv.fill_rrect(foot, 1.5, C::rgb(0x15161a));
}

/// Draws the art in `r`, which is `width(style, r.h)` wide.
pub fn draw(cv: &mut Canvas, style: ArtStyle, cover: &Cover, r: Rect, disc: &Disc, t: &Tokens) {
    let square = Rect::new(r.x, r.y, r.h, r.h);
    match style {
        ArtStyle::Hidden => {}
        ArtStyle::Rounded => picture(cv, cover, square, r.h * 0.25, t),
        ArtStyle::Circle => picture(cv, cover, square, r.h / 2.0, t),
        ArtStyle::Vinyl => {
            vinyl(cv, cover, square, disc, t);
            if disc.tonearm {
                tonearm(cv, square, disc.out, t);
            }
        }
        ArtStyle::Cd => cd(cv, cover, square, disc.angle, t),
        ArtStyle::Sleeve => {
            let record = Rect::new(r.x + r.h * SLEEVE_OUT * disc.out, r.y, r.h, r.h).inset(1.0, 1.0);
            vinyl(cv, cover, record, disc, t);
            picture(cv, cover, square, 4.0, t);
            cv.stroke_rrect(square.inset(0.5, 0.5), 4.0, t.line_strong, 1.0);
        }
        ArtStyle::Cassette => cassette(cv, cover, r, disc.angle, t),
    }
}

/// The cover shrunk to a few pixels: stretched back out it is a soft blur.
pub fn blurred(art: &Pixels) -> Option<Pixels> {
    const SIDE: u32 = 6;
    let len = (art.w as usize).checked_mul(art.h as usize)?.checked_mul(4)?;
    if art.w < SIDE || art.h < SIDE || len != art.pbgra.len() {
        return None;
    }
    let mut out = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for cell_y in 0..SIDE {
        for cell_x in 0..SIDE {
            let (xs, ys) = (cell_x * art.w / SIDE..(cell_x + 1) * art.w / SIDE, cell_y * art.h / SIDE..(cell_y + 1) * art.h / SIDE);
            let (mut sum, mut n) = ([0u64; 4], 0u64);
            for y in ys {
                for x in xs.clone() {
                    let i = ((y * art.w + x) * 4) as usize;
                    for (s, v) in sum.iter_mut().zip(&art.pbgra[i..i + 4]) {
                        *s += u64::from(*v);
                    }
                    n += 1;
                }
            }
            out.extend(sum.map(|s| (s / n.max(1)) as u8));
        }
    }
    Some(Pixels { w: SIDE, h: SIDE, pbgra: out })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn art_fits_the_bar_and_styles_reserve_their_width() {
        for bar in [32.0, 40.0, 48.0, 64.0] {
            for size in Size::ALL {
                let s = side(size, false, bar);
                assert!((22.0..=40.0).contains(&s), "{bar} {size:?} {s}");
            }
        }
        assert_eq!(side(Size::Medium, false, 48.0), 28.0);
        assert_eq!(width(ArtStyle::Hidden, 28.0), 0.0);
        assert!(width(ArtStyle::Sleeve, 28.0) > 28.0 && width(ArtStyle::Cassette, 28.0) > 28.0);
    }

    #[test]
    fn blur_averages_and_refuses_odd_buffers() {
        let b = blurred(&Pixels::solid(32, 32, [10, 20, 30, 255])).unwrap();
        assert_eq!((b.w, b.h, &b.pbgra[..4]), (6, 6, &[10u8, 20, 30, 255][..]));
        assert!(blurred(&Pixels { w: 32, h: 32, pbgra: vec![0; 10] }).is_none());
        assert!(blurred(&Pixels::solid(2, 2, [0; 4])).is_none());
    }
}
