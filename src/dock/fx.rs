//! Dock-wide animations: the sliding hover pill, squashing a pressed widget, the startup
//! cascade, the dip where the glass is clicked, the glass picking up an app's colour,
//! capsules flowing to a new layout. All of it, and the music pulse's state, is a
//! few fixed-size values; a still dock asks for no frames.

use std::time::Instant;

use crate::anim::Spring;
use crate::render::{Pt, Rect};
use crate::theme::C;
use crate::widgets::Kind;

const CASCADE_STEP: f32 = 0.03;
const CASCADE_RISE_SECS: f32 = 0.26;
const DIP_SECS: f32 = 0.45;
/// Strongest lens pull of a dip, as a fraction of the distance from its centre.
const DIP_STRENGTH: f32 = 0.35;
const PRESS_SCALE: f32 = 0.88;

fn since(start: Instant, now: Instant) -> f32 {
    now.saturating_duration_since(start).as_secs_f32()
}

/// Steps `s`, or puts it straight on its target when animations are off.
fn settle(s: &mut Spring, dt: f32, animate: bool, delta: f32) -> bool {
    if animate {
        s.step_with(dt, delta, delta * 10.0)
    } else {
        s.snap(s.target);
        false
    }
}

/// The one hover highlight, gliding between the things under the pointer.
pub struct Pill {
    x: Spring,
    w: Spring,
    alpha: Spring,
    y: f32,
    h: f32,
    /// Capsule it is in; it never glides across the gap to another.
    group: usize,
    /// What it was last aimed at.
    target: Option<Rect>,
}

impl Default for Pill {
    fn default() -> Self {
        Pill { x: Spring::new(0.0, 0.22, 0.85), w: Spring::new(0.0, 0.22, 0.85), alpha: Spring::new(0.0, 0.16, 1.0), y: 0.0, h: 0.0, group: 0, target: None }
    }
}

impl Pill {
    pub fn target(&self) -> Option<Rect> {
        self.target
    }

    pub fn aim(&mut self, target: Option<(usize, Rect)>) {
        self.target = target.map(|t| t.1);
        let Some((group, r)) = target else {
            self.alpha.set(0.0);
            return;
        };
        if group != self.group || self.alpha.value < 0.05 {
            self.x.snap(r.x);
            self.w.snap(r.w);
        } else {
            self.x.set(r.x);
            self.w.set(r.w);
        }
        (self.group, self.y, self.h) = (group, r.y, r.h);
        self.alpha.set(1.0);
    }

    pub fn step(&mut self, dt: f32, animate: bool) -> bool {
        let a = settle(&mut self.x, dt, animate, 0.1);
        let b = settle(&mut self.w, dt, animate, 0.1);
        let c = settle(&mut self.alpha, dt, animate, 0.01);
        a | b | c
    }

    /// Where to draw it and how strongly; None while it cannot be seen.
    pub fn shown(&self) -> Option<(Rect, f32)> {
        (self.alpha.value > 0.01).then(|| (Rect::new(self.x.value, self.y, self.w.value.max(0.0), self.h), self.alpha.value.min(1.0)))
    }
}

/// A widget squashed while the button is held on it.
#[derive(Default)]
pub struct Squash {
    held: Option<(Kind, Spring)>,
}

impl Squash {
    pub fn down(&mut self, kind: Kind) {
        let mut s = Spring::new(1.0, 0.12, 1.0);
        s.set(PRESS_SCALE);
        self.held = Some((kind, s));
    }

    /// True when something was held.
    pub fn up(&mut self) -> bool {
        let Some((_, s)) = self.held.as_mut().filter(|h| h.1.target != 1.0) else { return false };
        s.tune(0.24, 0.5);
        s.set(1.0);
        true
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let Some((_, s)) = self.held.as_mut() else { return false };
        let moving = s.step_with(dt, 0.004, 0.05);
        if !moving && s.target == 1.0 {
            self.held = None;
        }
        moving
    }

    pub fn scale(&self, kind: Kind) -> Option<f32> {
        self.held.filter(|h| h.0 == kind).map(|h| h.1.value).filter(|v| (v - 1.0).abs() > 0.001)
    }
}

/// Widgets rising into place one after another when the dock first shows.
#[derive(Default)]
pub struct Cascade {
    armed: bool,
    start: Option<Instant>,
}

impl Cascade {
    /// Holds every widget out of sight until `begin`.
    pub fn arm(&mut self) {
        self.armed = true;
    }

    pub fn begin(&mut self, now: Instant) {
        if std::mem::take(&mut self.armed) {
            self.start = Some(now);
        }
    }

    /// Call once per frame with the number of widgets; true while any is still arriving.
    pub fn step(&mut self, count: usize, now: Instant) -> bool {
        let Some(t0) = self.start else { return false };
        let end = count.saturating_sub(1) as f32 * CASCADE_STEP + CASCADE_RISE_SECS;
        if since(t0, now) >= end {
            self.start = None;
        }
        self.start.is_some()
    }

    /// How far widget number `n` has arrived, 0..1; None once the cascade is over.
    pub fn progress(&self, n: usize, now: Instant) -> Option<f32> {
        if self.armed {
            return Some(0.0);
        }
        let t = (since(self.start?, now) - n as f32 * CASCADE_STEP) / CASCADE_RISE_SECS;
        Some(1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3))
    }
}

/// The dip in the glass where it was clicked.
#[derive(Default)]
pub struct Dip {
    at: Option<(Pt, Instant)>,
}

/// Down quickly, back past flat into a small bulge, and still.
fn dip_curve(p: f32) -> f32 {
    if p < 0.25 {
        (p / 0.25 * std::f32::consts::FRAC_PI_2).sin()
    } else {
        let q = (p - 0.25) / 0.75;
        (q * 1.5 * std::f32::consts::PI).cos() * (1.0 - q)
    }
}

impl Dip {
    pub fn press(&mut self, at: Pt, now: Instant) {
        self.at = Some((at, now));
    }

    /// The dip's centre and strength this frame; None once it has recovered.
    pub fn step(&mut self, now: Instant) -> Option<(Pt, f32)> {
        let (at, start) = self.at?;
        let p = since(start, now) / DIP_SECS;
        if p >= 1.0 {
            self.at = None;
            return None;
        }
        Some((at, DIP_STRENGTH * dip_curve(p)))
    }
}

/// The colour the glass takes from the app in front.
pub struct Bleed {
    rgb: [Spring; 3],
    amount: Spring,
}

impl Default for Bleed {
    fn default() -> Self {
        Bleed { rgb: [Spring::new(0.0, 0.4, 1.0); 3], amount: Spring::new(0.0, 0.4, 1.0) }
    }
}

impl Bleed {
    pub fn aim(&mut self, hint: Option<C>) {
        match hint {
            Some(c) => {
                for (s, v) in self.rgb.iter_mut().zip([c.r, c.g, c.b]) {
                    if self.amount.value < 0.01 {
                        s.snap(v);
                    } else {
                        s.set(v);
                    }
                }
                self.amount.set(1.0);
            }
            None => self.amount.set(0.0),
        }
    }

    pub fn step(&mut self, dt: f32, animate: bool) -> bool {
        let mut moving = settle(&mut self.amount, dt, animate, 0.008);
        for s in self.rgb.iter_mut() {
            moving |= settle(s, dt, animate, 0.008);
        }
        moving
    }

    /// `tint` with the colour mixed in.
    pub fn apply(&self, tint: C) -> C {
        let k = self.amount.value.clamp(0.0, 1.0);
        if k < 0.005 {
            return tint;
        }
        let f = |a: f32, b: f32| a + (b - a) * 0.4 * k;
        C { r: f(tint.r, self.rgb[0].value), g: f(tint.g, self.rgb[1].value), b: f(tint.b, self.rgb[2].value), a: (tint.a + 0.08 * k).min(1.0) }
    }
}

struct Flow {
    x: Spring,
    w: Spring,
}

/// Capsules stretching and flowing to a new layout instead of jumping there.
#[derive(Default)]
pub struct Droplet {
    caps: [Option<Flow>; 3],
}

impl Droplet {
    /// Forgets where the capsules were, so the next layout is taken as it is.
    pub fn reset(&mut self) {
        self.caps = Default::default();
    }

    /// Moves the freshly laid out capsules to where they have flowed to. Returns how far
    /// each zone's widgets have to shift to stay centred in theirs, whether anything is
    /// moving and, 0..1, how strongly neighbours should melt together.
    pub fn apply(&mut self, capsules: &mut [(Rect, usize)], dt: f32) -> ([f32; 3], bool, f32) {
        let mut shift = [0.0; 3];
        let (mut moving, mut melt) = (false, 0.0f32);
        let known = self.caps.iter().any(Option::is_some);
        for (zone, (cap, shift)) in self.caps.iter_mut().zip(shift.iter_mut()).enumerate() {
            let Some((r, _)) = capsules.iter_mut().find(|c| c.1 == zone) else {
                *cap = None;
                continue;
            };
            let flow = cap.get_or_insert_with(|| {
                // A capsule that appears later swells out of its middle.
                let (x, w) = if known { (r.cx() - r.h / 2.0, r.h.min(r.w)) } else { (r.x, r.w) };
                Flow { x: Spring::new(x, 0.34, 0.74), w: Spring::new(w, 0.34, 0.74) }
            });
            flow.x.set(r.x);
            flow.w.set(r.w);
            let a = flow.x.step_with(dt, 0.3, 3.0);
            let b = flow.w.step_with(dt, 0.3, 3.0);
            if a || b {
                moving = true;
                melt = melt.max((((flow.x.value - r.x).abs() + (flow.w.value - r.w).abs()) / 40.0).min(1.0));
                let w = flow.w.value.max(0.0);
                *shift = flow.x.value + w / 2.0 - r.cx();
                (r.x, r.w) = (flow.x.value, w);
            }
        }
        (shift, moving, melt)
    }
}

#[derive(Default)]
pub struct DockFx {
    pub pill: Pill,
    pub squash: Squash,
    pub cascade: Cascade,
    pub dip: Dip,
    pub bleed: Bleed,
    pub droplet: Droplet,
    pub pulse: super::pulse::Pulse,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const DT: f32 = 1.0 / 60.0;

    fn run(mut step: impl FnMut() -> bool) {
        for _ in 0..240 {
            if !step() {
                return;
            }
        }
        panic!("never came to rest");
    }

    #[test]
    fn pill_glides_within_a_capsule_and_jumps_between_them() {
        let mut p = Pill::default();
        assert!(p.shown().is_none() && !p.step(DT, true));
        p.aim(Some((0, Rect::new(10.0, 0.0, 40.0, 40.0))));
        run(|| p.step(DT, true));
        assert_eq!(p.shown().unwrap().0.x, 10.0);
        p.aim(Some((0, Rect::new(90.0, 0.0, 40.0, 40.0))));
        assert_eq!(p.shown().unwrap().0.x, 10.0);
        assert!(p.step(DT, true));
        p.aim(Some((1, Rect::new(500.0, 0.0, 40.0, 40.0))));
        assert_eq!(p.shown().unwrap().0.x, 500.0);
        p.aim(None);
        run(|| p.step(DT, true));
        assert!(p.shown().is_none());
    }

    #[test]
    fn squash_holds_still_and_springs_back() {
        let mut s = Squash::default();
        s.down(Kind::Clock);
        run(|| s.step(DT));
        assert!((s.scale(Kind::Clock).unwrap() - PRESS_SCALE).abs() < 0.01);
        assert!(s.scale(Kind::Start).is_none());
        assert!(s.up() && !s.up());
        run(|| s.step(DT));
        assert!(s.scale(Kind::Clock).is_none() && s.held.is_none());
    }

    #[test]
    fn cascade_runs_once_in_order() {
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        let mut c = Cascade::default();
        assert!(!c.step(5, t0) && c.progress(0, t0).is_none());
        c.arm();
        // Waiting asks for no frames and keeps everything out of sight.
        assert!(!c.step(5, t0) && c.progress(0, t0) == Some(0.0));
        c.begin(t0);
        assert!(c.step(5, t0));
        assert!(c.progress(0, at(0.1)).unwrap() > c.progress(4, at(0.1)).unwrap());
        assert!(!c.step(5, at(1.0)));
        assert!(c.progress(0, at(1.0)).is_none());
    }

    #[test]
    fn dip_recovers() {
        let t0 = Instant::now();
        let mut d = Dip::default();
        assert!(d.step(t0).is_none());
        d.press(Pt { x: 5.0, y: 5.0 }, t0);
        assert!(d.step(t0 + Duration::from_millis(100)).unwrap().1 > 0.2);
        assert!(d.step(t0 + Duration::from_millis(600)).is_none());
        assert!(dip_curve(0.0).abs() < 1e-6 && dip_curve(1.0).abs() < 1e-6);
    }

    #[test]
    fn bleed_fades_in_and_out_and_leaves_a_plain_tint_alone() {
        let tint = C { r: 1.0, g: 1.0, b: 1.0, a: 0.1 };
        let mut b = Bleed::default();
        assert_eq!(b.apply(tint), tint);
        b.aim(Some(C::rgb(0x0000ff)));
        run(|| b.step(DT, true));
        let mixed = b.apply(tint);
        assert!(mixed.r < 0.7 && mixed.b > 0.99 && mixed.a > tint.a);
        b.aim(None);
        run(|| b.step(DT, true));
        assert_eq!(b.apply(tint), tint);
    }

    #[test]
    fn droplet_leaves_the_first_layout_and_flows_to_the_next() {
        let mut d = Droplet::default();
        let mut caps = [(Rect::new(100.0, 6.0, 200.0, 52.0), 1)];
        let (shift, moving, melt) = d.apply(&mut caps, DT);
        assert!(!moving && melt == 0.0 && shift == [0.0; 3]);
        let next = Rect::new(80.0, 6.0, 240.0, 52.0);
        let mut caps = [(next, 1)];
        let (_, moving, melt) = d.apply(&mut caps, DT);
        assert!(moving && melt > 0.0 && caps[0].0.w < 240.0);
        run(|| {
            let mut caps = [(next, 1)];
            d.apply(&mut caps, DT).1
        });
        // A new capsule starts as a pill in its middle.
        let mut caps = [(next, 1), (Rect::new(600.0, 6.0, 300.0, 52.0), 2)];
        d.apply(&mut caps, DT);
        assert!(caps[1].0.w < 150.0);
    }
}
