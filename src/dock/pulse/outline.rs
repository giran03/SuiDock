//! A capsule's visible silhouette: from the screen edge, round a docked capsule's
//! shoulders, up a side and over the corner to the middle of the far side.

use super::super::shape;
use crate::config::{Edge, Shape};
use crate::render::{Pt, Rect};

/// Points along each curve.
const CURVE_STEPS: usize = 12;

/// A point of the silhouette and the direction out of the glass there.
#[derive(Clone, Copy, Debug)]
pub(super) struct Node {
    at: Pt,
    out: Pt,
}

/// The left half of a capsule's visible outline, from where it starts at the screen edge to
/// the middle of its far side. The right half is its mirror image about `centre`.
pub(super) struct Outline {
    half: Vec<Node>,
    pub centre: f32,
    /// The y of the side the outline starts at, and of the side it ends on.
    pub near_y: f32,
    pub far_y: f32,
}

/// `glass` is the rectangle the shader draws, `screen_y` the window edge that lies on the
/// screen edge, and `width` the window's width.
pub(super) fn outline(glass: Rect, radius: f32, shaped: Shape, edge: Edge, width: f32, screen_y: f32) -> Outline {
    // Worked out as (x, distance from the screen side), then turned the right way up.
    let up = if edge == Edge::Bottom { -1.0 } else { 1.0 };
    // A floating capsule's outline starts at its own side nearest the screen edge.
    let base = match (shaped, edge) {
        (Shape::Floating, Edge::Bottom) => glass.bottom(),
        (Shape::Floating, Edge::Top) => glass.y,
        _ => screen_y,
    };
    let far = match edge {
        Edge::Bottom => base - glass.y,
        Edge::Top => glass.bottom() - base,
    };
    let r = radius.min(glass.w / 2.0).min(glass.h / 2.0).max(0.0);
    let spans = shaped != Shape::Floating && glass.x < 0.0 && glass.right() > width;
    let centre = if spans { width / 2.0 } else { glass.cx() };
    let mut half = Vec::with_capacity(2 * CURVE_STEPS + 6);
    let mut add = |x: f32, v: f32, nx: f32, nv: f32| half.push(Node { at: Pt { x, y: base + up * v }, out: Pt { x: nx, y: up * nv } });
    // The shader's corner is a squircle, |x|^4 + |y|^4 = r^4, not a circle.
    let corner = |add: &mut dyn FnMut(f32, f32, f32, f32), cx: f32, cv: f32, from: f32, to: f32| {
        for i in 0..=CURVE_STEPS {
            let a = (from + (to - from) * i as f32 / CURVE_STEPS as f32).to_radians();
            let (s, c) = a.sin_cos();
            let k = (c.powi(4) + s.powi(4)).powf(-0.25);
            let (x, v) = (c * k, s * k);
            let n = (x.powi(3).powi(2) + v.powi(3).powi(2)).sqrt();
            add(cx + r * x, cv + r * v, x.powi(3) / n, v.powi(3) / n);
        }
    };
    if spans {
        // Its sides are off screen: only the far side shows.
        add(0.0, far, 0.0, 1.0);
    } else {
        match shaped {
            Shape::Floating => {
                add(centre, 0.0, 0.0, -1.0);
                corner(&mut add, glass.x + r, r, 270.0, 180.0);
            }
            Shape::Flat => add(glass.x, 0.0, -1.0, 0.0),
            Shape::Docked => {
                // A quarter circle cut from the square between the side and the screen edge.
                let f = shape::FLARE.min((far - r).max(0.0));
                for i in 0..=CURVE_STEPS {
                    let a = (-90.0 + 90.0 * i as f32 / CURVE_STEPS as f32).to_radians();
                    let (s, c) = a.sin_cos();
                    add(glass.x - f + f * c, f + f * s, -c, -s);
                }
            }
        }
        corner(&mut add, glass.x + r, (far - r).max(0.0), 180.0, 90.0);
    }
    add(centre, far, 0.0, 1.0);
    Outline { half, centre, near_y: base, far_y: base + up * far }
}

impl Outline {
    /// The left half moved `inset` into the glass.
    pub fn inside(&self, inset: f32) -> Vec<Pt> {
        self.half.iter().map(|n| Pt { x: n.at.x - n.out.x * inset, y: n.at.y - n.out.y * inset }).collect()
    }

    pub fn mirror(&self, points: &[Pt]) -> Vec<Pt> {
        points.iter().map(|p| Pt { x: 2.0 * self.centre - p.x, y: p.y }).collect()
    }

    /// Both halves as one path, from one end at the screen edge to the other.
    pub fn whole(&self, inset: f32) -> Vec<Pt> {
        let mut left = self.inside(inset);
        let right = self.mirror(&left);
        left.extend(right.into_iter().rev());
        left
    }

    /// The furthest left the silhouette reaches.
    pub fn left(&self) -> f32 {
        self.half.iter().map(|n| n.at.x).fold(self.centre, f32::min)
    }
}

fn distance(a: Pt, b: Pt) -> f32 {
    (b.x - a.x).hypot(b.y - a.y)
}

pub(super) fn length(points: &[Pt]) -> f32 {
    points.windows(2).map(|w| distance(w[0], w[1])).sum()
}

/// The part of the path through `points` from `from` to `to` along it.
pub(super) fn slice(points: &[Pt], from: f32, to: f32) -> Vec<Pt> {
    let mut out = Vec::new();
    let mut gone = 0.0;
    let from = from.max(0.0);
    if to <= from {
        return out;
    }
    for w in points.windows(2) {
        let step = distance(w[0], w[1]);
        let at = |d: f32| {
            let t = if step > 0.0 { ((d - gone) / step).clamp(0.0, 1.0) } else { 0.0 };
            Pt { x: w[0].x + (w[1].x - w[0].x) * t, y: w[0].y + (w[1].y - w[0].y) * t }
        };
        if gone + step > from && gone < to {
            if out.is_empty() {
                out.push(at(from));
            }
            out.push(at(to));
        }
        gone += step;
        if gone >= to {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: f32 = 16.0;
    const H: f32 = 44.0;

    fn capsule() -> Rect {
        Rect::new(100.0, 6.0, 200.0, 38.0)
    }

    fn of(shaped: Shape, edge: Edge) -> Outline {
        let r = if edge == Edge::Top { Rect { y: 0.0, ..capsule() } } else { capsule() };
        let g = shape::glass_rect(r, R, shaped, edge, 1920.0);
        outline(g, R, shaped, edge, 1920.0, if edge == Edge::Bottom { H } else { 0.0 })
    }

    fn near(a: Pt, x: f32, y: f32) -> bool {
        (a.x - x).abs() < 0.01 && (a.y - y).abs() < 0.01
    }

    #[test]
    fn a_docked_outline_runs_from_the_shoulder_tip_to_the_top_middle() {
        let o = of(Shape::Docked, Edge::Bottom);
        assert!(near(o.half[0].at, 100.0 - shape::FLARE, H));
        assert!(near(o.half[CURVE_STEPS].at, 100.0, H - shape::FLARE));
        assert!(near(o.half.last().unwrap().at, 200.0, 6.0));
        assert_eq!((o.near_y, o.far_y, o.left()), (H, 6.0, 100.0 - shape::FLARE));
        // The shoulder is concave: its middle lies inside the corner it cuts across.
        let mid = o.half[CURVE_STEPS / 2].at;
        assert!(mid.x > 100.0 - shape::FLARE / 2.0 && mid.y > H - shape::FLARE / 2.0, "{mid:?}");
        let top = of(Shape::Docked, Edge::Top);
        assert!(near(top.half[0].at, 100.0 - shape::FLARE, 0.0));
        assert!(near(top.half.last().unwrap().at, 200.0, 38.0));
    }

    #[test]
    fn corners_are_squircles_like_the_glass() {
        let o = of(Shape::Flat, Edge::Bottom);
        let (cx, cy) = (100.0 + R, 6.0 + R);
        for n in o.half.iter().filter(|n| n.at.x < cx && n.at.y < cy) {
            let (x, y) = ((n.at.x - cx) / R, (n.at.y - cy) / R);
            assert!((x.powi(4) + y.powi(4) - 1.0).abs() < 0.001, "{n:?}");
        }
    }

    #[test]
    fn insets_stay_inside_the_glass() {
        for shaped in [Shape::Floating, Shape::Flat, Shape::Docked] {
            let o = of(shaped, Edge::Bottom);
            for n in &o.half {
                assert!((n.out.x.hypot(n.out.y) - 1.0).abs() < 0.001, "{shaped:?} {n:?}");
            }
            for p in o.inside(3.0) {
                assert!(p.y >= 8.9, "{shaped:?} {p:?}");
                assert!(p.x >= 100.0 - shape::FLARE - 0.01, "{shaped:?} {p:?}");
            }
        }
    }

    #[test]
    fn a_floating_outline_closes_and_a_full_width_one_is_just_the_far_side() {
        let all = of(Shape::Floating, Edge::Bottom).whole(0.0);
        assert!(near(all[0], 200.0, 44.0) && near(*all.last().unwrap(), 200.0, 44.0));
        let g = shape::glass_rect(Rect::new(0.0, 6.0, 1920.0, 38.0), R, Shape::Flat, Edge::Bottom, 1920.0);
        let full = outline(g, R, Shape::Flat, Edge::Bottom, 1920.0, H).whole(0.0);
        assert!(near(full[0], 0.0, 6.0) && near(*full.last().unwrap(), 1920.0, 6.0));
        assert!(full.iter().all(|p| p.y == 6.0));
    }

    #[test]
    fn the_two_halves_mirror_each_other() {
        let all = of(Shape::Docked, Edge::Bottom).whole(1.0);
        for (a, b) in all.iter().zip(all.iter().rev()) {
            assert!((a.x + b.x - 400.0).abs() < 0.01 && (a.y - b.y).abs() < 0.01);
        }
    }

    #[test]
    fn a_slice_is_that_stretch_of_the_path() {
        let path = of(Shape::Docked, Edge::Bottom).inside(1.0);
        let total = length(&path);
        for (a, b) in [(0.0, 10.0), (7.5, 40.0), (total - 12.0, total), (0.0, total)] {
            assert!((length(&slice(&path, a, b)) - (b - a)).abs() < 0.01, "{a} {b}");
        }
        assert!(slice(&path, 5.0, 5.0).is_empty() && slice(&path, 9.0, -3.0).is_empty());
        // Past either end, there is only what the path has.
        assert!((length(&slice(&path, -20.0, total + 20.0)) - total).abs() < 0.01);
    }
}
