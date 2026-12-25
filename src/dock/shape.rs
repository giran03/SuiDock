//! How the dock's glass meets the screen edge (`config::Shape`), and the thin lines a minimal
//! dock tucks into. All lengths are DIPs in window coordinates.

use super::GAP;
use crate::config::{Config, Edge, Shape};
use crate::render::Rect;

/// Radius of a docked capsule's curved shoulders.
pub const FLARE: f32 = 10.0;
/// Width of the line of a minimal dock that has no capsules.
const EMPTY_LINE_W: f32 = 170.0;
/// Height of a tucked-away capsule.
pub const LINE_H: f32 = 6.0;
/// Distance between a floating line and the screen edge.
const LINE_GAP: f32 = 3.0;
/// Shoulder radius of a docked line; it grows to `FLARE` as the capsule comes out.
pub const LINE_FLARE: f32 = 5.0;
/// Wider than the glass bezel, so no curved edge shows where a shape runs off screen.
const OVERRUN: f32 = 20.0;

/// Height of the dock bar (excluding pop-out render headroom): attached shapes need no
/// room between capsule and screen edge.
pub fn thickness(cfg: &Config) -> f32 {
    let gaps = if cfg.effective_shape() == Shape::Floating { 2.0 } else { 1.0 };
    cfg.bar_height() + gaps * GAP
}

/// Extra transparent render headroom (DIPs) on the dock's inner edge when pop-out
/// magnification is active, so magnified and raised icons are never clipped.
pub fn pop_headroom(cfg: &Config) -> f32 {
    let fx = cfg.effective_hover_fx();
    if !fx.pop_out {
        return 0.0;
    }
    let peak_extra = if fx.magnify { (cfg.hover.mag_scale * 24.0).clamp(18.0, 56.0) } else { 16.0 };
    let motion_extra = if fx.wave { cfg.hover.wave_rise } else if fx.lift { cfg.hover.lift_rise } else { 0.0 };
    let bounce_extra = if fx.bounce { cfg.hover.bounce_height } else { 0.0 };
    (peak_extra + (motion_extra + bounce_extra) * 0.5).clamp(24.0, 64.0)
}

/// Top of the widgets inside the window.
pub fn content_y(shape: Shape, edge: Edge) -> f32 {
    if shape != Shape::Floating && edge == Edge::Top { 0.0 } else { GAP }
}

/// Top of the widgets inside the window, accounting for any pop-out render headroom.
pub fn content_y_for(cfg: &Config) -> f32 {
    let base = content_y(cfg.effective_shape(), cfg.edge);
    if cfg.edge == Edge::Bottom { base + pop_headroom(cfg) } else { base }
}

/// How far, in physical pixels, the capsules' shadow may reach: the room left around them,
/// less the pixel that rounding the window's size can take.
pub fn shadow_reach(scale: f32) -> f32 {
    GAP * scale - 1.0
}

/// Distance between the outermost capsules and the sides of the screen.
pub fn side_margin(shape: Shape) -> f32 {
    if shape == Shape::Docked { FLARE } else { GAP }
}

/// The glass drawn for the capsule at `r`: attached shapes run past the screen edge, which
/// leaves their two corners there square. A shape spanning the whole width also runs past
/// both sides.
pub fn glass_rect(r: Rect, radius: f32, shape: Shape, edge: Edge, width: f32) -> Rect {
    if shape == Shape::Floating {
        return r;
    }
    let over = radius + OVERRUN;
    let mut g = Rect::new(r.x, r.y, r.w, r.h + over);
    if edge == Edge::Top {
        g.y -= over;
    }
    if r.x <= 0.0 && r.right() >= width {
        g.x -= over;
        g.w += 2.0 * over;
    }
    g
}

/// `r` in physical pixels at `scale`, each edge on a whole pixel. An edge between pixels is
/// drawn as a half-clear column, and the two sides of a capsule rarely fall alike, which
/// leaves one soft or faint beside a crisp one. Rounding edges rather than the width keeps
/// touching shapes touching.
pub fn pixel_rect(r: Rect, scale: f32) -> Rect {
    let px = |v: f32| (v * scale).round();
    let (left, top) = (px(r.x), px(r.y));
    Rect::new(left, top, px(r.right()) - left, px(r.bottom()) - top)
}

/// The line the capsule at `r` tucks into, in a window `height` tall: its own place and
/// width, flattened towards the screen edge. A floating one stays just off it.
pub fn line(r: Rect, height: f32, edge: Edge, shape: Shape) -> Rect {
    let off = if shape == Shape::Floating { LINE_GAP } else { 0.0 };
    let y = match edge {
        Edge::Bottom => height - LINE_H - off,
        Edge::Top => off,
    };
    Rect::new(r.x, y, r.w, LINE_H)
}

/// Every line of a tucked-away dock. A dock without capsules keeps one in the middle, so it
/// can still be brought back.
pub fn lines(capsules: &[(Rect, usize)], width: f32, height: f32, edge: Edge, shape: Shape) -> Vec<Rect> {
    if capsules.is_empty() {
        let w = EMPTY_LINE_W.min(width);
        return vec![line(Rect::new((width - w) / 2.0, 0.0, w, 0.0), height, edge, shape)];
    }
    capsules.iter().map(|c| line(c.0, height, edge, shape)).collect()
}

/// Where a tucked line shows and takes clicks: out to the screen edge, so a pointer pushed
/// against it always lands, and around a docked line's shoulders.
fn line_area(line: Rect, height: f32, edge: Edge, shape: Shape) -> Rect {
    let side = if shape == Shape::Docked { LINE_FLARE } else { 0.0 };
    let (top, bottom) = match edge {
        Edge::Bottom => (line.y, height),
        Edge::Top => (0.0, line.bottom()),
    };
    Rect::new(line.x - side, top, line.w + 2.0 * side, bottom - top)
}

/// The capsule a zone's widgets sit on, named by its zone: its own, or the one continuous
/// bar (listed as the centre) that holds every zone.
pub fn group(capsules: &[(Rect, usize)], zone: usize) -> usize {
    if capsules.iter().any(|c| c.1 == zone) { zone } else { 1 }
}

/// The capsule, named by its zone, in whose column `x` is: on it, or else within reach of
/// its shoulders.
pub fn capsule_at(capsules: &[(Rect, usize)], x: f32) -> Option<usize> {
    let within = |room: f32| capsules.iter().find(|c| x >= c.0.x - room && x <= c.0.right() + room).map(|c| c.1);
    within(0.0).or_else(|| within(FLARE))
}

/// The parts of a minimal dock's window that show and take clicks: the whole height around
/// each capsule that is `out` (by zone), and just the line of each tucked one.
pub fn minimal_region(capsules: &[(Rect, usize)], out: [bool; 3], width: f32, height: f32, edge: Edge, shape: Shape) -> Vec<Rect> {
    let mut parts: Vec<Rect> = lines(capsules, width, height, edge, shape).into_iter().map(|l| line_area(l, height, edge, shape)).collect();
    for (part, (r, zone)) in parts.iter_mut().zip(capsules) {
        if out[*zone] {
            // Room for the shoulders, shadow and hover lift.
            let room = FLARE + r.w * 0.06;
            let left = (r.x - room).max(0.0);
            *part = Rect::new(left, 0.0, (r.right() + room).min(width) - left, height);
        }
    }
    parts
}

/// How strongly widgets show on a capsule that is `open` (0 = a minimal dock's line, 1 = all
/// the way out): they fade in over the last part of the way, and cost nothing before it.
pub fn widget_fade(open: f32) -> f32 {
    ((open - 0.6) / 0.4).clamp(0.0, 1.0)
}

/// `from` at 0, `to` at 1.
pub fn morph(from: Rect, to: Rect, t: f32) -> Rect {
    let mix = |a: f32, b: f32| a + (b - a) * t;
    Rect::new(mix(from.x, to.x), mix(from.y, to.y), mix(from.w, to.w), mix(from.h, to.h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DockMode;

    #[test]
    fn only_floating_leaves_room_at_the_screen_edge() {
        let mut c = Config::default();
        assert_eq!(thickness(&c), c.bar_height() + 2.0 * GAP);
        c.shape = Shape::Docked;
        assert_eq!(thickness(&c), c.bar_height() + GAP);
        // The floating behaviour keeps the floating shape.
        c.mode = DockMode::Floating;
        assert_eq!(thickness(&c), c.bar_height() + 2.0 * GAP);
    }

    #[test]
    fn the_shadow_ends_inside_the_window_at_any_scale() {
        let c = Config::default();
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
            let window = (thickness(&c) * scale).round();
            let capsule_bottom = (GAP + c.bar_height()) * scale;
            assert!(shadow_reach(scale) <= window - capsule_bottom, "scale {scale}");
            assert!(shadow_reach(scale) <= GAP * scale, "scale {scale}");
        }
    }

    #[test]
    fn attached_content_sits_against_the_edge() {
        assert_eq!(content_y(Shape::Floating, Edge::Top), GAP);
        assert_eq!(content_y(Shape::Flat, Edge::Top), 0.0);
        // Bottom: window height is bar + GAP, so the bar ends at the screen edge.
        assert_eq!(content_y(Shape::Flat, Edge::Bottom), GAP);
    }

    #[test]
    fn pop_headroom_offsets_bottom_content_without_affecting_thickness() {
        let mut c = Config::default();
        let base_thick = thickness(&c);
        assert_eq!(pop_headroom(&c), 0.0);
        c.set_hover_fx(crate::config::HoverFlags::from_preset(1));
        let head = pop_headroom(&c);
        assert!(head >= 24.0);
        assert_eq!(thickness(&c), base_thick);
        c.edge = Edge::Bottom;
        assert_eq!(content_y_for(&c), content_y(c.effective_shape(), Edge::Bottom) + head);
        c.edge = Edge::Top;
        assert_eq!(content_y_for(&c), content_y(c.effective_shape(), Edge::Top));
    }

    #[test]
    fn glass_edges_land_on_whole_pixels() {
        for scale in [1.0, 1.25, 1.5, 1.75] {
            let (a, b) = (Rect::new(30.75, 6.0, 298.7, 32.0), Rect::new(329.45, 6.0, 80.3, 32.0));
            let (pa, pb) = (pixel_rect(a, scale), pixel_rect(b, scale));
            for v in [pa.x, pa.y, pa.w, pa.h, pb.x, pb.w] {
                assert_eq!(v, v.round(), "scale {scale}");
            }
            assert!((pa.x - a.x * scale).abs() <= 0.5 && (pa.right() - a.right() * scale).abs() <= 0.5);
            // Shapes that touched still do.
            assert_eq!(pa.right(), pb.x, "scale {scale}");
        }
    }

    #[test]
    fn glass_runs_off_the_attached_edge_only() {
        let r = Rect::new(100.0, 6.0, 300.0, 52.0);
        assert_eq!(glass_rect(r, 20.0, Shape::Floating, Edge::Bottom, 1920.0), r);
        let b = glass_rect(r, 20.0, Shape::Flat, Edge::Bottom, 1920.0);
        assert!(b.y == r.y && b.bottom() > r.bottom() + 20.0 && b.x == r.x && b.w == r.w);
        let t = glass_rect(Rect::new(100.0, 0.0, 300.0, 52.0), 20.0, Shape::Docked, Edge::Top, 1920.0);
        assert!(t.y < -20.0 && t.bottom() == 52.0);
        let full = glass_rect(Rect::new(0.0, 6.0, 1920.0, 52.0), 20.0, Shape::Flat, Edge::Bottom, 1920.0);
        assert!(full.x < -20.0 && full.right() > 1940.0);
    }

    #[test]
    fn each_capsule_tucks_into_its_own_place() {
        let caps = [(Rect::new(6.0, 6.0, 200.0, 52.0), 0), (Rect::new(1500.0, 6.0, 414.0, 52.0), 2)];
        let l = lines(&caps, 1920.0, 64.0, Edge::Bottom, Shape::Flat);
        assert_eq!(l, vec![Rect::new(6.0, 58.0, 200.0, LINE_H), Rect::new(1500.0, 58.0, 414.0, LINE_H)]);
        assert_eq!(lines(&caps, 1920.0, 64.0, Edge::Top, Shape::Docked)[1].y, 0.0);
        // Only a floating line stays off the screen edge.
        assert_eq!(lines(&caps, 1920.0, 64.0, Edge::Bottom, Shape::Floating)[0].bottom(), 64.0 - LINE_GAP);
        assert_eq!(lines(&caps, 1920.0, 64.0, Edge::Top, Shape::Floating)[0].y, LINE_GAP);
        // Half way out it has only grown away from the edge.
        let mid = morph(l[1], caps[1].0, 0.5);
        assert_eq!((mid.x, mid.w), (1500.0, 414.0));
        assert_eq!(morph(l[0], caps[0].0, 1.0), caps[0].0);
    }

    fn three_capsules() -> [(Rect, usize); 3] {
        [(Rect::new(6.0, 6.0, 200.0, 52.0), 0), (Rect::new(700.0, 6.0, 500.0, 52.0), 1), (Rect::new(1500.0, 6.0, 414.0, 52.0), 2)]
    }

    #[test]
    fn the_pointer_picks_the_capsule_whose_column_it_is_in() {
        let caps = three_capsules();
        assert_eq!(capsule_at(&caps, 100.0), Some(0));
        assert_eq!(capsule_at(&caps, 950.0), Some(1));
        assert_eq!(capsule_at(&caps, 1205.0), Some(1));
        assert_eq!(capsule_at(&caps, 400.0), None);
        // Touching capsules: the one under the pointer wins over a neighbour's reach.
        let close = [(Rect::new(0.0, 6.0, 100.0, 52.0), 0), (Rect::new(106.0, 6.0, 100.0, 52.0), 1)];
        assert_eq!(capsule_at(&close, 108.0), Some(1));
    }

    #[test]
    fn only_the_capsule_that_is_out_gets_the_window_height() {
        let parts = minimal_region(&three_capsules(), [false, true, false], 1920.0, 64.0, Edge::Bottom, Shape::Flat);
        assert_eq!(parts[0], Rect::new(6.0, 58.0, 200.0, LINE_H));
        assert!(parts[1].y == 0.0 && parts[1].h == 64.0 && parts[1].x < 700.0 && parts[1].right() > 1200.0);
        assert_eq!(parts[2], Rect::new(1500.0, 58.0, 414.0, LINE_H));
        assert_eq!(minimal_region(&[], [false; 3], 1920.0, 64.0, Edge::Bottom, Shape::Flat).len(), 1);
    }

    #[test]
    fn a_tucked_line_takes_clicks_up_to_the_screen_edge() {
        let area = |edge, shape| minimal_region(&three_capsules(), [false; 3], 1920.0, 64.0, edge, shape)[0];
        let floating = area(Edge::Bottom, Shape::Floating);
        assert_eq!((floating.y, floating.bottom()), (64.0 - LINE_H - LINE_GAP, 64.0));
        assert_eq!(area(Edge::Top, Shape::Floating).y, 0.0);
        let docked = area(Edge::Bottom, Shape::Docked);
        assert_eq!((docked.x, docked.w), (6.0 - LINE_FLARE, 200.0 + 2.0 * LINE_FLARE));
    }

    #[test]
    fn a_continuous_bar_holds_every_zone() {
        let bar = [(Rect::new(6.0, 6.0, 1908.0, 52.0), 1)];
        assert_eq!([0, 1, 2].map(|z| group(&bar, z)), [1, 1, 1]);
        assert_eq!([0, 1, 2].map(|z| group(&three_capsules(), z)), [0, 1, 2]);
    }

    #[test]
    fn an_empty_dock_keeps_a_line_to_come_back_by() {
        let l = lines(&[], 1920.0, 64.0, Edge::Bottom, Shape::Flat);
        assert_eq!(l, vec![Rect::new(875.0, 58.0, EMPTY_LINE_W, LINE_H)]);
    }
}
