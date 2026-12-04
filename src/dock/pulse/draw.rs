//! Paints a `Frame` on a capsule, along its outline. Plain Direct2D over the cached glass,
//! so a beat costs no shading pass, and everything stays inside the glass.
//!
//! Each side has up to four parts: the inner glow (the "band"), the outer rim and a thin
//! line, over a wash and a faint trace of the whole silhouette. The glass shows the
//! wallpaper, which may be the pulse's own colour, so a light in one colour alone can
//! vanish: the pale line shows there, and the band is a deeper, nearly solid shade.

use super::super::shape;
use super::color::{deep, pale};
use super::level::Frame;
use super::outline::{length, outline, slice, Outline};
use crate::config::{Edge, Shape};
use crate::pulse_config::{BarAnchor, BarStyle, Blend, Direction, EmberMotion, EmberShape, EmberSpread, LineColor, PulseLook, PulseStyle};
use crate::render::canvas::Ink;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::spectrum::BANDS;
use crate::theme::C;

/// A comet's longest tail, as a part of half the outline.
const COMET: f32 = 0.35;
/// Layers each stroke is drawn in, and the strength of each; together they come to 0.91,
/// and where only one reaches, at an arm's tip, to 0.55.
const TIP_LAYERS: usize = 3;
const TIP_ALPHA: f32 = 0.55;
/// The strength the layers come to where they all lie, for a stroke laid just once.
const SOLID_ALPHA: f32 = 0.91;
/// Strength of a crisp band.
const BAND_ALPHA: f32 = 0.82;
/// The widest stroke, as a part of the corner radius, that follows the squircle without
/// folding past it: the corner turns more tightly than its radius suggests.
const UNCLIPPED: f32 = 0.75;

/// The capsule to light and the window it is in, in DIPs; `scale` is pixels per DIP.
#[derive(Clone, Copy)]
pub struct Where {
    pub rect: Rect,
    pub shape: Shape,
    pub edge: Edge,
    pub window: (f32, f32),
    pub scale: f32,
}

/// How much of each arm is lit at `strength` (0..1).
fn reach(strength: f32, quiet: f32) -> f32 {
    quiet + (1.0 - quiet) * strength.clamp(0.0, 1.0)
}

/// A lit stretch of one side's path, and how long each fading step at its two ends is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    from: f32,
    to: f32,
    fade_from: f32,
    fade_to: f32,
}

/// The stretch of a path `total` long that `look` lights at `strength`. Distances run from
/// the screen edge to the middle of the far side.
fn span(look: &PulseLook, total: f32, strength: f32) -> Span {
    let lit = total * reach(strength, look.quiet);
    // The fading ends close up as they near what they would meet, so that two arms join
    // into one even line instead of leaving a dim seam.
    let closing = |short: f32| look.tip.min(short.max(0.0) / 2.0);
    let stretch = |from: f32, to: f32| Span { from, to, fade_from: closing(from), fade_to: closing(total - to) };
    match look.style {
        PulseStyle::Breathe | PulseStyle::Aurora | PulseStyle::Orbit => stretch(0.0, total),
        PulseStyle::Climb | PulseStyle::Underglow => match look.direction {
            Direction::EdgeToFar => stretch(0.0, lit),
            Direction::FarToEdge => stretch(total - lit, total),
            Direction::MiddleOut => stretch((total - lit) / 2.0, (total + lit) / 2.0),
        },
        PulseStyle::Horizon | PulseStyle::Wave | PulseStyle::Bars | PulseStyle::Ember | PulseStyle::Split => {
            stretch(total - lit, total)
        }
        PulseStyle::Comet => {
            let long = lit.min(total * COMET);
            // The tail, the end it has come from, fades over its whole length.
            let tail = long / (TIP_LAYERS as f32 + 1.0);
            match look.direction {
                Direction::EdgeToFar => Span { from: lit - long, to: lit, fade_from: tail, fade_to: 0.0 },
                Direction::FarToEdge => Span { from: total - lit, to: total - lit + long, fade_from: 0.0, fade_to: tail },
                Direction::MiddleOut => {
                    let (from, to) = ((total - lit) / 2.0, (total + lit) / 2.0);
                    Span { from: to - long, to: to.max(from), fade_from: tail, fade_to: 0.0 }
                }
            }
        }
        PulseStyle::Shockwave => {
            let long = lit.min(total * 0.45);
            let fade = long * 0.4;
            match look.direction {
                Direction::EdgeToFar => Span { from: lit - long, to: lit, fade_from: fade, fade_to: fade },
                Direction::FarToEdge => Span { from: total - lit, to: total - lit + long, fade_from: fade, fade_to: fade },
                Direction::MiddleOut => {
                    let (from, to) = ((total - lit) / 2.0, (total + lit) / 2.0);
                    Span { from: to - long, to: to.max(from), fade_from: fade, fade_to: fade }
                }
            }
        }
    }
}

/// The most layers one part is drawn in.
const MAX_LAYERS: usize = 8;
/// Layers of a blended part: enough that the steps between them cannot be told apart,
/// and few, as each is a stroke every frame. The rim is thin and needs fewer.
const BLEND_LAYERS: usize = 5;
const RIM_LAYERS: usize = 3;

/// Widths from `widest` to `narrowest` for `count` strokes laid over each other, and the
/// strength of each, so that where all of them lie they come to `peak`. Together they make
/// a ramp instead of an edge, easing in at its foot and out at its top.
fn ramp(widest: f32, narrowest: f32, count: usize, peak: f32) -> ([(f32, f32); MAX_LAYERS], usize) {
    let count = count.clamp(2, MAX_LAYERS);
    let peak = peak.clamp(0.0, 0.995);
    // What the first `n` layers come to together, along an S-shaped curve.
    let upto = |n: usize| {
        let t = n as f32 / count as f32;
        peak * t * t * (3.0 - 2.0 * t)
    };
    let mut layers = [(0.0, 0.0); MAX_LAYERS];
    for (i, layer) in layers.iter_mut().take(count).enumerate() {
        let t = i as f32 / (count - 1) as f32;
        // This one's strength is what takes the layers before it up to the next step.
        *layer = (widest + (narrowest - widest) * t, 1.0 - (1.0 - upto(i + 1)) / (1.0 - upto(i)));
    }
    (layers, count)
}

/// How soft the band's inner edge is: its own blur, or what blending asks for.
fn band_softness(look: &PulseLook) -> f32 {
    look.softness.max(0.75 * look.smooth)
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Band,
    Rim,
    Line,
}

/// One stroke to lay along a side: how far in from the edge of the glass, how wide, which
/// part it belongs to and how strong.
#[derive(Clone, Copy)]
struct Stroke {
    inset: f32,
    width: f32,
    part: Part,
    alpha: f32,
    /// Its place, 0..1, among the layers of a blurred or blended part; None for a crisp
    /// stroke, which fades its ends by itself.
    layer: Option<f32>,
}

/// The strokes of a side lit at `strength`.
fn strokes(look: &PulseLook, strength: f32, part: Part, out: &mut Vec<Stroke>) {
    let s = strength.clamp(0.0, 1.0);
    let body = (s.sqrt() * look.intensity).min(1.0);
    let blend = look.smooth;
    let blended = blend >= 0.01;
    // `(layers, count)` of a ramp, each placed by `inset` for its width.
    let mut add = |(layers, count): ([(f32, f32); MAX_LAYERS], usize), inset: &dyn Fn(f32) -> f32| {
        for (i, &(width, alpha)) in layers[..count].iter().enumerate() {
            out.push(Stroke { inset: inset(width), width, part, alpha, layer: Some(i as f32 / (count - 1) as f32) });
        }
    };
    let crisp = |inset: f32, width: f32, alpha: f32| Stroke { inset, width, part, alpha, layer: None };
    match part {
        Part::Band => {
            let width = look.glow_width * (0.5 + 0.5 * s);
            let soft = band_softness(look);
            if soft < 0.01 {
                out.push(crisp(width / 2.0, width, BAND_ALPHA * body));
            } else {
                let count = if blended { BLEND_LAYERS } else { 3 + (soft * 3.0).round() as usize };
                // Anchored to the edge of the glass, so that only the inner side ramps.
                add(ramp(width * (1.0 + 0.5 * soft), width * (1.0 - 0.75 * soft), count, SOLID_ALPHA * BAND_ALPHA * body), &|w| w / 2.0);
            }
        }
        Part::Rim => {
            let width = look.rim_width;
            if !blended {
                out.push(crisp(width / 2.0, width, body));
            } else {
                add(ramp(width * (1.0 + 1.2 * blend), width * (1.0 - 0.6 * blend), RIM_LAYERS, SOLID_ALPHA * body), &|w| w / 2.0);
            }
        }
        Part::Line => {
            // Just inside the rim, wholly within the glass.
            let full = look.line_width;
            // Blending moves it a little further in, so it can reach further into the glow.
            let inset = (look.rim_width + full / 2.0 - 0.4).max(full / 2.0) + 0.8 * blend;
            let width = full * (0.6 + 0.4 * s);
            if !blended {
                out.push(crisp(inset, width, body));
            } else {
                // Spread both ways from its middle, no further out than the glass's edge.
                let widest = (width * (1.0 + 2.8 * blend)).min(2.0 * inset).max(width);
                add(ramp(widest, width * (1.0 - 0.55 * blend), BLEND_LAYERS, SOLID_ALPHA * body), &|_| inset);
            }
        }
    }
    out.retain(|s| s.width > 0.05 && s.alpha > 0.002);
}

/// The inks of one side.
struct Inks {
    band: Ink,
    rim: Ink,
    line: Ink,
}

impl Inks {
    fn of(&self, part: Part) -> &Ink {
        match part {
            Part::Band => &self.band,
            Part::Rim => &self.rim,
            Part::Line => &self.line,
        }
    }
}

/// What each part makes of the two colours: `(at the screen edge, at the far side)`.
#[derive(Clone, Copy)]
struct Palette {
    band: [C; 2],
    rim: [C; 2],
    line: [C; 2],
    wash: [C; 2],
}

/// `split`: the line follows the treble, so it takes the second colour.
fn palette(look: &PulseLook, [first, second]: [C; 2], split: bool) -> Palette {
    let gradient = look.blend == Blend::Gradient;
    let ends = if gradient { [first, second] } else { [first; 2] };
    let two_tone = !gradient && (look.blend == Blend::TwoTone || split);
    let line_base = if two_tone { [second; 2] } else { ends };
    let line = line_base.map(|c| match look.line_color {
        // A second colour has to stay recognisable.
        LineColor::Pale => pale(c, if two_tone { 0.35 } else { 0.8 }),
        LineColor::White => C::rgb(0xffffff),
        LineColor::Band => c,
    });
    Palette { band: ends.map(|c| deep(c, look.band_depth)), rim: ends, line, wash: ends.map(|c| pale(c, 0.45)) }
}

/// Whether a stroke of `look` is wide enough to need clipping to the glass.
fn needs_clip(look: &PulseLook, radius: f32) -> bool {
    if matches!(
        look.style,
        PulseStyle::Wave
            | PulseStyle::Shockwave
            | PulseStyle::Bars
            | PulseStyle::Aurora
            | PulseStyle::Ember
            | PulseStyle::Split
    ) {
        return true;
    }
    let mut all = Vec::new();
    for part in [Part::Band, Part::Rim, Part::Line] {
        strokes(look, 1.0, part, &mut all);
    }
    let widest = all.iter().filter(|s| s.part == Part::Band).fold(0.0f32, |w, s| w.max(s.width));
    // A stroke reaching past the edge of the glass would show outside it.
    let past = all.iter().any(|s| s.width / 2.0 > s.inset + 0.01);
    past || widest.max(look.line_width + look.rim_width) > radius * UNCLIPPED
}

/// The outline of the capsule's glass and the radius of its corners.
fn glass_outline(at: &Where) -> (Outline, f32) {
    let radius = at.rect.h * 0.42;
    // The same whole pixels the glass was shaded on.
    let px = shape::pixel_rect(shape::glass_rect(at.rect, radius, at.shape, at.edge, at.window.0), at.scale);
    let glass = Rect::new(px.x / at.scale, px.y / at.scale, px.w / at.scale, px.h / at.scale);
    let screen_y = if at.edge == Edge::Bottom { at.window.1 } else { 0.0 };
    (outline(glass, radius, at.shape, at.edge, at.window.0, screen_y), radius)
}

/// The visible glass of the capsule, as a closed path.
pub fn silhouette(at: &Where) -> Vec<Pt> {
    glass_outline(at).0.whole(0.0)
}

/// A gradient between two points, or a plain colour when both ends are alike.
fn ink(cv: &Canvas, from: Pt, to: Pt, [a, b]: [C; 2]) -> Ink {
    if a == b {
        return Ink::Solid(a);
    }
    cv.gradient(from, to, a, b).unwrap_or(Ink::Solid(a))
}

/// Lights the capsule at `at` as `frame` says, in `look`. `dim` scales the whole light.
pub fn draw(cv: &Canvas, at: &Where, look: &PulseLook, frame: &Frame, dim: f32) {
    let (line, radius) = glass_outline(at);
    let mut colors = palette(look, frame.colors, frame.line.is_some());
    let flash = (frame.flash * look.beat_flash).clamp(0.0, 1.0);
    if flash > 0.0 {
        let hot = |c: C| pale(c, flash * 0.8);
        colors.rim = colors.rim.map(hot);
        colors.line = colors.line.map(hot);
    }
    // Narrow looks stay inside by their geometry, and are spared the layer.
    let clipped = needs_clip(look, radius) && cv.clip_path(&line.whole(0.0));
    let dim = dim.clamp(0.0, 1.0);

    let strongest = match frame.bands {
        Some(bands) => bands.into_iter().fold(0.0, f32::max),
        None => frame.arms[0].max(frame.arms[1]).max(frame.line.unwrap_or(0.0)),
    };
    let glow = strongest * look.intensity * dim * (1.0 + 0.25 * flash);
    // Over the whole capsule, shaded from the screen side so that both halves match.
    let upright = |ends: [C; 2]| ink(cv, Pt { x: line.centre, y: line.near_y }, Pt { x: line.centre, y: line.far_y }, ends);
    if look.wash > 0.0 {
        cv.fill_path(&line.whole(0.5), &upright(colors.wash), (look.wash * glow).min(1.0));
    }
    if look.trace > 0.0 {
        cv.stroke_path(&line.whole(1.0), &upright(colors.line), (look.trace * glow).min(1.0), 1.0);
    }

    let line_strength = frame.line.unwrap_or(frame.arms[0].max(frame.arms[1]));
    match look.style {
        PulseStyle::Horizon => draw_horizon(cv, &line, look, colors, line_strength, dim),
        PulseStyle::Wave => draw_wave(cv, &line, look, colors, line_strength, dim),
        PulseStyle::Bars => draw_bars(cv, &line, radius, look, frame, colors, dim),
        PulseStyle::Orbit => draw_orbit(cv, &line, look, colors, line_strength, dim),
        PulseStyle::Aurora => draw_aurora(cv, &line, look, colors, strongest, dim),
        _ => {
            if look.style == PulseStyle::Shockwave && strongest > 0.0 {
                cv.fill_path(&line.whole(0.5), &upright(colors.wash), (0.22 * glow).min(0.6));
            }
            // Each side runs from the screen edge to the middle of the far side.
            let sides = [false, true].map(|right| {
                let x = |x: f32| if right { 2.0 * line.centre - x } else { x };
                let from = Pt { x: x(line.left()), y: line.near_y };
                let to = Pt { x: line.centre, y: line.far_y };
                Inks { band: ink(cv, from, to, colors.band), rim: ink(cv, from, to, colors.rim), line: ink(cv, from, to, colors.line) }
            });
            for (i, inks) in sides.iter().enumerate() {
                let side = Side { cv, line: &line, right: i == 1, inks, colors, dim };
                match look.style {
                    PulseStyle::Shockwave => side.shockwave(look, frame.arms[i], frame.line),
                    PulseStyle::Ember => side.ember(look, frame.arms[i], frame.line, frame.clock),
                    PulseStyle::Split => side.underglow(look, frame.arms[i], None, &upright(colors.wash)),
                    _ => match frame.bands {
                        Some(bands) => side.spectrum(look, &bands),
                        None if look.style == PulseStyle::Underglow => side.underglow(look, frame.arms[i], frame.line, &upright(colors.wash)),
                        None => side.arm(look, frame.arms[i], frame.line),
                    },
                }
            }
            if look.style == PulseStyle::Split {
                draw_horizon(cv, &line, look, colors, frame.line.unwrap_or(frame.arms[1]), dim);
            }
        }
    }
    if clipped {
        cv.unclip_path();
    }
}

/// The strength to lay a stroke at once over its whole stretch.
fn whole(stroke: &Stroke) -> f32 {
    if stroke.layer.is_some() {
        1.0
    } else {
        SOLID_ALPHA
    }
}

/// One half of a capsule.
struct Side<'a, 'g> {
    cv: &'a Canvas<'g>,
    line: &'a Outline,
    right: bool,
    inks: &'a Inks,
    colors: Palette,
    dim: f32,
}

impl Side<'_, '_> {
    fn lay(&self, points: &[Pt], stroke: Stroke, strength: f32) {
        let alpha = stroke.alpha * strength * self.dim;
        if self.right {
            self.cv.stroke_path(&self.line.mirror(points), self.inks.of(stroke.part), alpha, stroke.width);
        } else {
            self.cv.stroke_path(points, self.inks.of(stroke.part), alpha, stroke.width);
        }
    }

    /// The strokes at the arms' strength, and the line's at its own.
    fn parts(&self, look: &PulseLook, arm: f32, line: Option<f32>) -> Vec<(Stroke, f32)> {
        let mut out = Vec::with_capacity(3 * MAX_LAYERS);
        let mut part = Vec::with_capacity(MAX_LAYERS);
        for (which, strength) in [(Part::Band, arm), (Part::Rim, arm), (Part::Line, line.unwrap_or(arm))] {
            part.clear();
            strokes(look, strength, which, &mut part);
            if strength > 0.0 {
                out.extend(part.iter().map(|s| (*s, strength)));
            }
        }
        out
    }

    fn arm(&self, look: &PulseLook, arm: f32, line: Option<f32>) {
        for (stroke, strength) in self.parts(look, arm, line) {
            let path = self.line.inside(stroke.inset);
            let lit = span(look, length(&path), strength);
            if look.style == PulseStyle::Comet {
                self.comet(look, &path, lit, stroke, if stroke.layer.is_some() { 1.0 } else { SOLID_ALPHA });
                continue;
            }
            // The layers of a ramp end one after another, which fades the tip with no
            // strokes of its own.
            if let Some(place) = stroke.layer {
                let back = place * (TIP_LAYERS as f32 - 1.0);
                self.lay(&slice(&path, lit.from + back * lit.fade_from, lit.to - back * lit.fade_to), stroke, 1.0);
                continue;
            }
            // Lengths over each other, so the ends fade out.
            for layer in 0..TIP_LAYERS {
                let step = layer as f32;
                let part = slice(&path, lit.from + step * lit.fade_from, lit.to - step * lit.fade_to);
                self.lay(&part, stroke, TIP_ALPHA);
            }
        }
    }

    /// Draws a comet in a single Direct2D linear-gradient stroke from tail to head,
    /// giving a per-pixel continuous fade with no segment seams and less draw overhead.
    fn comet(&self, look: &PulseLook, path: &[Pt], lit: Span, stroke: Stroke, strength: f32) {
        let total = length(path);
        if total <= 0.5 || lit.to - lit.from <= 0.5 {
            return;
        }
        let part = slice(path, lit.from, lit.to);
        if part.len() < 2 {
            return;
        }
        let pts = if self.right { self.line.mirror(&part) } else { part };
        let head_at_to = look.direction != Direction::FarToEdge;
        let (tail_pt, head_pt) = if head_at_to { (pts[0], pts[pts.len() - 1]) } else { (pts[pts.len() - 1], pts[0]) };
        let [c0, c1] = match stroke.part {
            Part::Band => self.colors.band,
            Part::Rim => self.colors.rim,
            Part::Line => self.colors.line,
        };
        let t_tail = (if head_at_to { lit.from } else { lit.to } / total).clamp(0.0, 1.0);
        let t_head = (if head_at_to { lit.to } else { lit.from } / total).clamp(0.0, 1.0);
        let c_tail = c0.lerp(c1, t_tail);
        let c_head = c0.lerp(c1, t_head);
        let c_mid = c_tail.lerp(c_head, 0.45);
        let stops = [
            (0.0, c_tail.a(0.0)),
            (0.40, c_mid.a(0.32)),
            (0.86, c_head),
            (1.0, c_head.a(0.0)),
        ];
        let brush = self.cv.gradient_stops(tail_pt, head_pt, &stops).unwrap_or(Ink::Solid(c_head));
        let alpha = stroke.alpha * strength * self.dim;
        self.cv.stroke_path(&pts, &brush, alpha, stroke.width);
    }

    /// The outline cut into one stretch per band, low sounds nearest the screen edge, or
    /// furthest from it with the direction turned round.
    fn spectrum(&self, look: &PulseLook, bands: &[f32]) {
        let count = bands.len() as f32;
        for (i, &strength) in bands.iter().enumerate() {
            if strength <= 0.0 {
                continue;
            }
            let place = if look.direction == Direction::FarToEdge { bands.len() - 1 - i } else { i } as f32;
            for (stroke, _) in self.parts(look, strength, None) {
                let path = self.line.inside(stroke.inset);
                let total = length(&path);
                let part = slice(&path, total * place / count, total * (place + 1.0) / count);
                self.lay(&part, stroke, whole(&stroke));
            }
        }
    }

    /// Light rising across the glass from the screen side, with the outline lit as high.
    fn underglow(&self, look: &PulseLook, arm: f32, line: Option<f32>, wash: &Ink) {
        // With bass and treble apart, either can light it.
        let top = arm.max(line.unwrap_or(0.0));
        if top <= 0.0 {
            return;
        }
        let (near, far) = (self.line.near_y, self.line.far_y);
        let height = (far - near).abs();
        let up = (far - near).signum();
        let reached = height * reach(top, look.quiet);
        let left = self.line.left();
        let half = self.line.centre - left;
        let x = if self.right { self.line.centre } else { left };
        // The band of heights lit, `less` of it, as a clip.
        let clip = |less: f32| {
            let lit = (reached * (1.0 - less)).max(0.0);
            let from = match look.direction {
                Direction::EdgeToFar => 0.0,
                Direction::FarToEdge => height - lit,
                Direction::MiddleOut => (height - lit) / 2.0,
            };
            let (a, b) = (near + up * from, near + up * (from + lit));
            Rect::new(x, a.min(b), half, (b - a).abs())
        };
        let fill = self.line.whole(0.5);
        let body = (arm.sqrt() * look.intensity).min(1.0) * self.dim;
        for less in [0.0, 0.25, 0.5, 0.72] {
            self.cv.clip(clip(less));
            self.cv.fill_path(&fill, wash, 0.14 * body);
            self.cv.unclip();
        }
        self.cv.clip(clip(0.0));
        for (stroke, _) in self.parts(look, arm, line) {
            self.lay(&self.line.inside(stroke.inset), stroke, whole(&stroke));
        }
        self.cv.unclip();
    }

    /// Expanding beat ripple arc with soft `0% -> 100% -> 0%` gradient fade at both ends.
    fn shockwave(&self, look: &PulseLook, arm: f32, line: Option<f32>) {
        for (stroke, strength) in self.parts(look, arm, line) {
            let path = self.line.inside(stroke.inset);
            let total = length(&path);
            let lit = span(look, total, strength);
            if total <= 0.5 || lit.to - lit.from <= 0.5 {
                continue;
            }
            let part = slice(&path, lit.from, lit.to);
            if part.len() < 2 {
                continue;
            }
            let pts = if self.right { self.line.mirror(&part) } else { part };
            let [c0, c1] = match stroke.part {
                Part::Band => self.colors.band,
                Part::Rim => self.colors.rim,
                Part::Line => self.colors.line,
            };
            let t0 = (lit.from / total).clamp(0.0, 1.0);
            let t1 = (lit.to / total).clamp(0.0, 1.0);
            let ca = c0.lerp(c1, t0);
            let cb = c0.lerp(c1, t1);
            let cm = ca.lerp(cb, 0.5);
            let stops = [(0.0, ca.a(0.0)), (0.5, cm), (1.0, cb.a(0.0))];
            let brush = self.cv.gradient_stops(pts[0], pts[pts.len() - 1], &stops).unwrap_or(Ink::Solid(cm));
            let alpha = stroke.alpha * whole(&stroke) * self.dim;
            self.cv.stroke_path(&pts, &brush, alpha, stroke.width);
        }
    }

    /// Twinkling embers/stars along the rim or scattered across the capsule interior.
    fn ember(&self, look: &PulseLook, arm: f32, line: Option<f32>, clock: f32) {
        let s = arm.max(line.unwrap_or(0.0)).clamp(0.0, 1.0);
        if s <= 0.0 {
            return;
        }
        let inset = (look.rim_width + 2.0).max(2.5);
        let path = self.line.inside(inset);
        let total = length(&path);
        if total <= 1.0 {
            return;
        }
        let half_w = (self.line.centre - self.line.left() - inset).max(2.0);
        let min_y = self.line.near_y.min(self.line.far_y) + inset;
        let max_y = self.line.near_y.max(self.line.far_y) - inset;
        let span_y = (max_y - min_y).max(2.0);
        let width_scale = (half_w / 120.0).clamp(0.35, 4.5);
        let count = ((7.0 * width_scale * look.ember_density).round() as usize).clamp(2, 64);
        let t = clock * look.ember_speed;
        // Seconds-ish per life: a rising spark is short, a drifting light long.
        let rate = match look.ember_motion {
            EmberMotion::Rise => 0.35,
            EmberMotion::Drift => 0.12,
            EmberMotion::Twinkle => 0.16,
        };
        // `cycle` is which life an ember is on; each life starts somewhere new, so the
        // pattern slowly changes over the whole area instead of using a fixed layout.
        let hash = |idx: usize, salt: u32, cycle: u32| -> f32 {
            let mut x = (idx as u32).wrapping_mul(0x9e37_79b9) ^ salt.wrapping_mul(0x85eb_ca6b) ^ 0x045d_9f3b ^ cycle.wrapping_mul(0x27d4_eb2f);
            x ^= x >> 16;
            x = x.wrapping_mul(0xc2b2_ae35);
            x ^= x >> 15;
            (x & 0xffff) as f32 / 65535.0
        };
        for k in 0..count {
            let raw = t * rate + hash(k, 0x3c6e_f372, 0);
            let (cycle, life) = (raw.floor() as u32, raw.fract());
            // The golden ratio keeps the embers evenly spread along the rim as lives turn over.
            let frac = (k as f32 / count as f32 + cycle as f32 * 0.618_034 + hash(k, 0x1b87_3593, cycle) * 0.5 / count as f32).fract();
            let use_scatter = match look.ember_spread {
                EmberSpread::Rim => false,
                EmberSpread::Scatter => true,
                EmberSpread::Both => k % 2 == 1,
            };
            let pt = if use_scatter {
                let side_salt = if self.right { 0x517c_c1b7 } else { 0x27d4_eb2f };
                let rx = hash(k, side_salt, cycle);
                let ry = hash(k, side_salt ^ 0x1656_67b1, cycle);
                let x = if self.right {
                    self.line.centre + rx * half_w
                } else {
                    self.line.centre - half_w + rx * half_w
                };
                Pt { x, y: min_y + ry * span_y }
            } else {
                let dist = total * (0.12 + 0.84 * frac);
                let Some(mut p) = sample_at(&path, dist) else { continue };
                if self.right {
                    p.x = 2.0 * self.line.centre - p.x;
                }
                p
            };
            let phase = hash(k, 0x7f4a_7c15, 0) * std::f32::consts::TAU;
            let mut pt = pt;
            let mut c = self.colors.line[0].lerp(self.colors.line[1], frac);
            let (twinkle, r) = match look.ember_motion {
                EmberMotion::Twinkle => {
                    let tw = (0.35 + 0.65 * ((phase + s * 6.0 * look.ember_speed).sin() * 0.5 + 0.5)) * s;
                    // Quick fade in and out, so a star is steady for most of its life.
                    let env = (life.min(1.0 - life) / 0.2).min(1.0);
                    (tw * env, ((1.1 + 1.5 * tw) * look.ember_size).clamp(0.6, 5.5))
                }
                EmberMotion::Drift => {
                    // A lazy wander round its spot, flickering on its own clock.
                    pt.x += (t * 0.7 + phase).sin() * 3.5;
                    pt.y += (t * 0.5 + phase * 1.7).cos() * 2.5;
                    let tw = (0.4 + 0.6 * ((phase + t * 2.2).sin() * 0.5 + 0.5)) * s * (life * std::f32::consts::PI).sin();
                    (tw, ((1.1 + 1.5 * tw) * look.ember_size).clamp(0.6, 5.5))
                }
                EmberMotion::Rise => {
                    // Each life runs from 0 to 1: it lifts off, sways, cools towards the
                    // second colour and shrinks away, then starts again somewhere else.
                    pt.y -= life * (span_y * 0.7).max(6.0);
                    pt.x += (life * std::f32::consts::TAU * 1.5 + phase).sin() * 2.5 * look.ember_size;
                    c = c.lerp(self.colors.rim[1], life);
                    let envelope = (life / 0.15).min(1.0) * (1.0 - life).powf(1.2);
                    (envelope * s, ((1.0 + 1.8 * (1.0 - life)) * look.ember_size).clamp(0.6, 5.5))
                }
            };
            let alpha = (twinkle * look.intensity * self.dim).clamp(0.0, 1.0);
            if look.ember_starlight {
                self.cv.fill_circle(pt.x, pt.y, r * 2.1, c.a(alpha * 0.22));
            }
            let col = c.a(alpha);
            match look.ember_shape {
                EmberShape::Dots => self.cv.fill_circle(pt.x, pt.y, r, col),
                EmberShape::Stars => {
                    let ray = r * 1.9;
                    let ink = Ink::Solid(col);
                    self.cv.stroke_path(&[Pt { x: pt.x - ray, y: pt.y }, Pt { x: pt.x + ray, y: pt.y }], &ink, 1.0, (r * 0.55).max(0.9));
                    self.cv.stroke_path(&[Pt { x: pt.x, y: pt.y - ray }, Pt { x: pt.x, y: pt.y + ray }], &ink, 1.0, (r * 0.55).max(0.9));
                    self.cv.fill_circle(pt.x, pt.y, r * 0.65, col);
                }
                EmberShape::Diamonds => {
                    let d = r * 1.35;
                    let pts = [
                        Pt { x: pt.x, y: pt.y - d },
                        Pt { x: pt.x + d, y: pt.y },
                        Pt { x: pt.x, y: pt.y + d },
                        Pt { x: pt.x - d, y: pt.y },
                    ];
                    self.cv.fill_path(&pts, &Ink::Solid(col), 1.0);
                }
                EmberShape::Sparks => {
                    let ang = phase + 0.6;
                    let dx = ang.cos() * r * 1.6;
                    let dy = ang.sin() * r * 1.6;
                    self.cv.stroke_path(&[Pt { x: pt.x - dx, y: pt.y - dy }, Pt { x: pt.x + dx, y: pt.y + dy }], &Ink::Solid(col), 1.0, (r * 0.65).max(1.0));
                }
            }
        }
    }
}

/// Samples a point at arc-length `dist` along `points`.
fn sample_at(points: &[Pt], dist: f32) -> Option<Pt> {
    let first = *points.first()?;
    if dist <= 0.0 || points.len() == 1 {
        return Some(first);
    }
    let mut gone = 0.0;
    for w in points.windows(2) {
        let step = (w[1].x - w[0].x).hypot(w[1].y - w[0].y);
        if gone + step >= dist && step > 0.0 {
            let t = ((dist - gone) / step).clamp(0.0, 1.0);
            return Some(Pt { x: w[0].x + (w[1].x - w[0].x) * t, y: w[0].y + (w[1].y - w[0].y) * t });
        }
        gone += step;
    }
    points.last().copied()
}

/// Resamples `points` into `count` evenly-spaced points along its arc length.
fn resample(points: &[Pt], count: usize) -> Vec<Pt> {
    if points.len() < 2 || count < 2 {
        return points.to_vec();
    }
    let total = length(points);
    if total <= 0.0 {
        return points.to_vec();
    }
    (0..count)
        .filter_map(|i| sample_at(points, total * i as f32 / (count - 1) as f32))
        .collect()
}

/// Single crisp luminous `Part::Line` along the far edge, expanding from center with faded tips.
fn draw_horizon(cv: &Canvas, line: &Outline, look: &PulseLook, colors: Palette, strength: f32, dim: f32) {
    let s = strength.clamp(0.0, 1.0);
    if s <= 0.0 {
        return;
    }
    let width = look.line_width.max(1.0) * (0.6 + 0.4 * s);
    let inset = (look.rim_width + width / 2.0).max(width / 2.0 + 0.5);
    let whole = line.whole(inset);
    let total = length(&whole);
    if total <= 0.5 {
        return;
    }
    let half_lit = (total * 0.42 * reach(s, look.quiet)).max(1.0);
    let mid = total * 0.5;
    let pts = slice(&whole, (mid - half_lit).max(0.0), (mid + half_lit).min(total));
    if pts.len() < 2 {
        return;
    }
    let [c0, c1] = colors.line;
    let cm = c0.lerp(c1, 0.5);
    let stops = [(0.0, c0.a(0.0)), (0.18, c0), (0.5, cm), (0.82, c1), (1.0, c1.a(0.0))];
    let brush = cv.gradient_stops(pts[0], pts[pts.len() - 1], &stops).unwrap_or(Ink::Solid(cm));
    let alpha = (s.sqrt() * look.intensity).min(1.0) * dim;
    cv.stroke_path(&pts, &brush, alpha, width);
}

/// Single continuous `Part::Line` displaced inward along the far edge by a tapered sine wave.
fn draw_wave(cv: &Canvas, line: &Outline, look: &PulseLook, colors: Palette, strength: f32, dim: f32) {
    let s = strength.clamp(0.0, 1.0);
    if s <= 0.0 {
        return;
    }
    let width = look.line_width.max(1.0) * (0.6 + 0.4 * s);
    let height = (line.far_y - line.near_y).abs();
    let amp = (look.glow_width.max(4.0) * 0.75 * s).min(height * 0.42);
    let inset = (look.rim_width + width / 2.0).max(width / 2.0 + 0.5) + amp * 0.5;
    let whole = line.whole(inset);
    let total = length(&whole);
    if total <= 0.5 {
        return;
    }
    let arc = slice(&whole, total * 0.14, total * 0.86);
    let mut pts = resample(&arc, 48);
    if pts.len() < 2 {
        return;
    }
    let inward = (line.near_y - line.far_y).signum();
    let n = (pts.len() - 1) as f32;
    for (i, p) in pts.iter_mut().enumerate() {
        let t = i as f32 / n;
        let env = (t * std::f32::consts::PI).sin();
        let wave = (t * 3.0 * std::f32::consts::TAU + s * 4.0).sin();
        p.y += inward * amp * env * wave;
    }
    let [c0, c1] = colors.line;
    let stops = [(0.0, c0.a(0.0)), (0.15, c0), (0.85, c1), (1.0, c1.a(0.0))];
    let brush = cv.gradient_stops(pts[0], pts[pts.len() - 1], &stops).unwrap_or(Ink::Solid(c0));
    let alpha = (s.sqrt() * look.intensity).min(1.0) * dim;
    cv.stroke_path(&pts, &brush, alpha, width);
}

/// 8 crisp micro-bars along the far edge scaled to `frame.bands` (or synthesized from `arms`/`line`).
fn draw_bars(cv: &Canvas, line: &Outline, radius: f32, look: &PulseLook, frame: &Frame, colors: Palette, dim: f32) {
    let bars: [f32; BANDS] = frame.bands.unwrap_or_else(|| {
        let [l, r] = frame.arms;
        let hi = frame.line.unwrap_or((l + r) * 0.5);
        [
            l,
            l * 0.85 + hi * 0.15,
            l * 0.55 + hi * 0.45,
            (l + r) * 0.25 + hi * 0.5,
            (l + r) * 0.25 + hi * 0.5,
            r * 0.55 + hi * 0.45,
            r * 0.85 + hi * 0.15,
            r,
        ]
    });
    let half_w = (line.centre - line.left()).max(1.0);
    let span_w = (half_w * 2.0 - 2.0 * radius).max(half_w * 0.8);
    let count = if look.bars_even {
        (span_w / look.bars_spacing.clamp(6.0, 28.0)).floor().clamp(3.0, 64.0) as usize
    } else {
        BANDS
    };
    let step = span_w / count as f32;
    let bar_w = (step * 0.48).clamp(2.0, 5.0);
    let inward = (line.near_y - line.far_y).signum();
    let height = (line.far_y - line.near_y).abs();
    let max_h = (height - 4.0).max(4.0).min(look.glow_width.max(8.0) * 1.6);
    let mid_y = (line.far_y + line.near_y) * 0.5;
    for i in 0..count {
        let t = if count <= 1 { 0.5 } else { i as f32 / (count - 1) as f32 };
        let pos = t * (BANDS - 1) as f32;
        let idx = (pos.floor() as usize).min(BANDS - 1);
        let next = (idx + 1).min(BANDS - 1);
        let raw = bars[idx] + (bars[next] - bars[idx]) * (pos - idx as f32);
        let v = raw.clamp(0.0, 1.0);
        if v <= 0.001 {
            continue;
        }
        let h = (max_h * reach(v, look.quiet * 0.25)).max(1.5);
        let cx = line.centre - span_w * 0.5 + (i as f32 + 0.5) * step;
        let (p0, p1) = match look.bar_anchor {
            BarAnchor::Far => {
                let y0 = line.far_y + inward * 2.0;
                (Pt { x: cx, y: y0 }, Pt { x: cx, y: y0 + inward * h })
            }
            BarAnchor::Near => {
                let y0 = line.near_y - inward * 2.0;
                (Pt { x: cx, y: y0 }, Pt { x: cx, y: y0 - inward * h })
            }
            BarAnchor::Center => (
                Pt { x: cx, y: mid_y - h * 0.5 },
                Pt { x: cx, y: mid_y + h * 0.5 },
            ),
        };
        let c_base = colors.rim[0].lerp(colors.rim[1], t);
        let c_tip = colors.line[0].lerp(colors.line[1], t);
        let alpha = (v.sqrt() * look.intensity).min(1.0) * dim;
        match look.bar_style {
            BarStyle::Gradient => {
                let stops = if look.bar_anchor == BarAnchor::Center {
                    vec![(0.0, c_tip.a(0.0)), (0.3, c_base), (0.7, c_base), (1.0, c_tip.a(0.0))]
                } else {
                    vec![(0.0, c_base), (0.7, c_tip), (1.0, c_tip.a(0.0))]
                };
                let brush = cv.gradient_stops(p0, p1, &stops).unwrap_or(Ink::Solid(c_tip));
                cv.stroke_path(&[p0, p1], &brush, alpha, bar_w);
            }
            BarStyle::Segmented => {
                let seg_h = 2.2;
                let gap = 1.6;
                let pitch = seg_h + gap;
                let segs = (h / pitch).floor().max(1.0) as usize;
                let dir_y = (p1.y - p0.y).signum();
                for s in 0..segs {
                    let frac = s as f32 / segs.max(1) as f32;
                    let col = c_base.lerp(c_tip, frac).a(alpha);
                    let y0 = p0.y + dir_y * (s as f32 * pitch);
                    let y1 = y0 + dir_y * seg_h;
                    cv.stroke_path(&[Pt { x: cx, y: y0 }, Pt { x: cx, y: y1 }], &Ink::Solid(col), 1.0, bar_w);
                }
            }
            BarStyle::Pills => {
                let col = c_base.lerp(c_tip, 0.5).a(alpha);
                let r = Rect::new(cx - bar_w * 0.5, p0.y.min(p1.y), bar_w, (p1.y - p0.y).abs().max(bar_w));
                cv.fill_rrect(r, bar_w * 0.5, col);
            }
            BarStyle::Peaks => {
                let stops = [(0.0, c_base.a(0.65)), (1.0, c_tip.a(0.2))];
                let brush = cv.gradient_stops(p0, p1, &stops).unwrap_or(Ink::Solid(c_base.a(0.6)));
                cv.stroke_path(&[p0, p1], &brush, alpha, bar_w * 0.85);
                cv.fill_circle(p1.x, p1.y, (bar_w * 0.55).max(1.4), c_tip.a(alpha));
            }
        }
    }
}

/// Two opposing smooth `gradient_stops` comets circling the full capsule perimeter.
fn draw_orbit(cv: &Canvas, line: &Outline, look: &PulseLook, colors: Palette, strength: f32, dim: f32) {
    let s = strength.clamp(0.0, 1.0);
    if s <= 0.0 {
        return;
    }
    let width = look.line_width.max(1.5) * (0.6 + 0.4 * s);
    let inset = (look.rim_width + width / 2.0).max(width / 2.0 + 0.5);
    let whole = line.whole(inset);
    let total = length(&whole);
    if total <= 1.0 {
        return;
    }
    let comet_len = (total * 0.22 * reach(s, look.quiet)).clamp(4.0, total * 0.45);
    let head1 = total * ((0.15 + s * 0.65) % 1.0);
    let head2 = (head1 + total * 0.5) % total;
    let alpha = (s.sqrt() * look.intensity).min(1.0) * dim;

    let paint = |from: f32, to: f32, c: C, stops: &[(f32, C)]| {
        let pts = slice(&whole, from, to);
        if pts.len() < 2 {
            return;
        }
        let brush = cv.gradient_stops(pts[0], pts[pts.len() - 1], stops).unwrap_or(Ink::Solid(c));
        cv.stroke_path(&pts, &brush, alpha, width);
    };

    for (head, c) in [(head1, colors.line[0]), (head2, colors.line[1])] {
        if head >= comet_len {
            let stops = [(0.0, c.a(0.0)), (0.45, c.a(0.35)), (0.88, c), (1.0, c.a(0.0))];
            paint(head - comet_len, head, c, &stops);
        } else {
            let wrap = comet_len - head;
            let mid_a = wrap / comet_len;
            paint(total - wrap, total, c, &[(0.0, c.a(0.0)), (0.5, c.a(mid_a * 0.5)), (1.0, c.a(mid_a))]);
            paint(0.0, head, c, &[(0.0, c.a(mid_a)), (0.75, c), (1.0, c.a(0.0))]);
        }
    }
}

/// Soft two-tone `gradient_stops` silk wash across `line.whole(0.5)` plus a subtle rim line.
fn draw_aurora(cv: &Canvas, line: &Outline, look: &PulseLook, colors: Palette, strength: f32, dim: f32) {
    let s = strength.clamp(0.0, 1.0);
    if s <= 0.0 {
        return;
    }
    let glow = (s.sqrt() * look.intensity).min(1.0) * dim;
    let fill = line.whole(0.5);
    let left_x = line.left();
    let right_x = 2.0 * line.centre - left_x;
    let p0 = Pt { x: left_x, y: line.near_y };
    let p1 = Pt { x: right_x, y: line.far_y };
    let [c0, c1] = colors.wash;
    let cm = c0.lerp(c1, 0.5);
    let stops = [(0.0, c0.a(0.15)), (0.35, c0.a(0.75)), (0.65, cm.a(0.85)), (1.0, c1.a(0.25))];
    let brush = cv.gradient_stops(p0, p1, &stops).unwrap_or(Ink::Solid(cm));
    cv.fill_path(&fill, &brush, (0.45 * glow).min(0.85));

    let rim_w = look.rim_width.clamp(1.0, 2.5);
    let rim_inset = (rim_w * 0.5).max(0.8);
    let [rc0, rc1] = colors.rim;
    let rcm = rc0.lerp(rc1, 0.5);
    let rim_stops = [(0.0, rc0.a(0.2)), (0.5, rcm), (1.0, rc1.a(0.2))];
    let rim_brush = cv
        .gradient_stops(Pt { x: left_x, y: line.far_y }, Pt { x: right_x, y: line.far_y }, &rim_stops)
        .unwrap_or(Ink::Solid(rcm));
    cv.stroke_path(&line.whole(rim_inset), &rim_brush, (0.55 * glow).min(1.0), rim_w);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulse_config::Builtin;

    #[test]
    fn classic_climbs_from_the_edge_with_a_closing_tip() {
        let look = PulseLook { smooth: 0.0, ..Default::default() };
        let s = span(&look, 100.0, 0.0);
        assert_eq!((s.from, s.fade_from, s.fade_to), (0.0, 0.0, 5.0));
        assert!((s.to - 22.0).abs() < 1e-4);
        let full = span(&look, 100.0, 1.0);
        assert_eq!((full.to, full.fade_to), (100.0, 0.0));
        let strokes_of = |part| {
            let mut v = Vec::new();
            strokes(&look, 1.0, part, &mut v);
            (v.len(), v[0].inset, v[0].width, v[0].alpha)
        };
        assert_eq!(strokes_of(Part::Band), (1, 4.0, 8.0, BAND_ALPHA));
        assert_eq!(strokes_of(Part::Rim), (1, 1.0, 2.0, 1.0));
        let (_, inset, width, _) = strokes_of(Part::Line);
        assert!((inset - 2.6).abs() < 1e-5 && (width - 2.0).abs() < 1e-5);
    }

    #[test]
    fn every_stretch_stays_on_the_path() {
        for style in PulseStyle::ALL {
            for direction in Direction::ALL {
                for strength in [0.0, 0.05, 0.4, 0.9, 1.0] {
                    for quiet in [0.0, 0.6] {
                        let look = PulseLook { style: *style, direction: *direction, quiet, tip: 20.0, ..Default::default() };
                        let s = span(&look, 90.0, strength);
                        assert!(s.from >= -1e-3 && s.to <= 90.001 && s.from <= s.to, "{style:?} {direction:?} {strength}: {s:?}");
                        assert!(s.fade_from >= 0.0 && s.fade_to >= 0.0);
                    }
                }
            }
        }
    }

    #[test]
    fn a_comet_is_a_short_stretch_that_travels() {
        let look = PulseLook { style: PulseStyle::Comet, ..Default::default() };
        let (quiet, loud) = (span(&look, 100.0, 0.5), span(&look, 100.0, 1.0));
        assert!(loud.to > quiet.to && loud.from > 0.0 && loud.to - loud.from <= 35.001);
        let back = span(&PulseLook { direction: Direction::FarToEdge, ..look }, 100.0, 1.0);
        assert!(back.from < 0.001 && back.fade_to > 0.0 && back.fade_from == 0.0);
    }

    #[test]
    fn a_ramp_comes_to_its_peak_where_all_layers_lie() {
        for (count, peak) in [(3, 0.75), (7, 0.91), (8, 0.2)] {
            let (layers, n) = ramp(9.0, 3.0, count, peak);
            assert_eq!(n, count);
            let through: f32 = layers[..n].iter().map(|l| 1.0 - l.1).product();
            assert!((1.0 - through - peak).abs() < 0.001);
            assert_eq!((layers[0].0, layers[n - 1].0), (9.0, 3.0));
        }
    }

    #[test]
    fn blending_spreads_each_part_and_stays_inside_the_glass() {
        let look = PulseLook::default();
        for part in [Part::Band, Part::Rim, Part::Line] {
            let mut v = Vec::new();
            strokes(&look, 1.0, part, &mut v);
            assert!(v.len() >= RIM_LAYERS);
            // Widths that differ make the ramp, in steps too small to see.
            assert!(v.windows(2).all(|w| w[0].width > w[1].width && w[0].width - w[1].width < 2.0));
            assert!(v.iter().all(|s| s.width / 2.0 <= s.inset + 0.01 && s.layer.is_some()));
        }
        // At 0% each part is one crisp stroke.
        let crisp = PulseLook { smooth: 0.0, ..look };
        let mut v = Vec::new();
        for part in [Part::Band, Part::Rim, Part::Line] {
            strokes(&crisp, 1.0, part, &mut v);
        }
        assert!(v.len() == 3 && v.iter().all(|s| s.layer.is_none()));
    }

    #[test]
    fn only_wide_looks_pay_for_a_clip() {
        let radius = 38.0 * 0.42;
        for b in [Builtin::Classic, Builtin::Album, Builtin::Minimal, Builtin::Beat, Builtin::Stereo] {
            assert!(!needs_clip(&b.look(), radius), "{}", b.name());
        }
        assert!(needs_clip(&Builtin::Aura.look(), radius));
        assert!(needs_clip(&PulseLook { glow_width: 14.0, ..Default::default() }, radius));
        // The smallest dock's corners are tighter still.
        assert!(needs_clip(&PulseLook::default(), 28.0 * 0.3));
    }

    #[test]
    fn parts_of_no_width_or_strength_are_not_drawn() {
        let look = Builtin::Minimal.look();
        let mut v = Vec::new();
        strokes(&look, 1.0, Part::Band, &mut v);
        strokes(&look, 1.0, Part::Rim, &mut v);
        assert!(v.is_empty());
        strokes(&look, 0.0, Part::Line, &mut v);
        assert!(v.is_empty());
    }

    #[test]
    fn blends_decide_which_colour_each_part_takes() {
        let (a, b) = (C::rgb(0xff0000), C::rgb(0x0000ff));
        let classic = palette(&PulseLook::default(), [a, b], false);
        assert_eq!((classic.rim, classic.line, classic.band), ([a; 2], [pale(a, 0.8); 2], [deep(a, 0.28); 2]));
        let two = palette(&PulseLook { blend: Blend::TwoTone, ..Default::default() }, [a, b], false);
        assert_eq!((two.rim, two.line), ([a; 2], [pale(b, 0.35); 2]));
        // A treble line takes the second colour even in a solid look.
        assert_eq!(palette(&PulseLook::default(), [a, b], true).line, [pale(b, 0.35); 2]);
        let grad = palette(&PulseLook { blend: Blend::Gradient, ..Default::default() }, [a, b], false);
        assert_eq!(grad.rim, [a, b]);
    }
}
