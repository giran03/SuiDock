//! One-shot animations of app icons: pop in and out, launch hop, attention wiggle, jelly,
//! badge pop, press squish and the indicator morph. Each is a function of the time since it
//! started and is forgotten once over, so a still dock keeps no animation state and asks
//! for no frames. Only the last indicator and badge of each cell are remembered, to see
//! them change.

use std::collections::HashMap;
use std::f32::consts::PI;
use std::time::Instant;

use crate::anim::Spring;
use crate::theme::C;

const MORPH_SECS: f32 = 0.22;
const GHOST_SECS: f32 = 0.18;
/// Icon scale while held down.
pub const PRESS_SCALE: f32 = 0.82;
/// More apps than this appearing or going at once is a rebuild (display or settings
/// change), not something the user did, so it does not animate.
pub const MAX_BURST: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anim {
    PopIn,
    Hop,
    Wiggle,
    Jelly,
    Badge,
}

impl Anim {
    fn secs(self) -> f32 {
        match self {
            Anim::PopIn => 0.28,
            Anim::Hop => 0.7,
            Anim::Wiggle => 0.7,
            Anim::Jelly => 0.55,
            Anim::Badge => 0.35,
        }
    }
}

/// How an icon is drawn relative to its resting place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub dy: f32,
    pub sx: f32,
    pub sy: f32,
    pub deg: f32,
    pub alpha: f32,
}

impl Default for Pose {
    fn default() -> Self {
        Pose { dy: 0.0, sx: 1.0, sy: 1.0, deg: 0.0, alpha: 1.0 }
    }
}

impl Pose {
    /// Needs a canvas transform to draw.
    pub fn transforms(&self) -> bool {
        self.sx != 1.0 || self.sy != 1.0 || self.deg != 0.0
    }
}

/// A running indicator.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub w: f32,
    pub h: f32,
    pub color: C,
}

impl Mark {
    fn mix(a: Mark, b: Mark, t: f32) -> Mark {
        let f = |x: f32, y: f32| x + (y - x) * t;
        let color = C { r: f(a.color.r, b.color.r), g: f(a.color.g, b.color.g), b: f(a.color.b, b.color.b), a: f(a.color.a, b.color.a) };
        Mark { w: f(a.w, b.w), h: f(a.h, b.h), color }
    }
}

/// An app that just went away, drawn shrinking where it was.
#[derive(Clone, Debug)]
pub struct Ghost {
    pub icon: String,
    pub cx: f32,
    pub cy: f32,
    pub size: f32,
    start: Instant,
}

struct Morph {
    id: String,
    from: Mark,
    start: Instant,
}

struct Press {
    id: String,
    spring: Spring,
    last: Instant,
}

#[derive(Default)]
pub struct Fx {
    timed: Vec<(String, Anim, Instant)>,
    ghosts: Vec<Ghost>,
    morphs: Vec<Morph>,
    press: Option<Press>,
    /// Indicator each running cell last aimed for.
    marks: HashMap<String, Mark>,
    /// Badge count each badged cell last showed.
    counts: HashMap<String, u32>,
}

fn since(start: Instant, now: Instant) -> f32 {
    now.saturating_duration_since(start).as_secs_f32()
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Eases out a little past 1 and back.
fn ease_out_back(t: f32) -> f32 {
    let u = t - 1.0;
    1.0 + 2.70158 * u * u * u + 1.70158 * u * u
}

/// Adds the effect of `anim` at progress `p` (0..1) to `pose`; `hop` is the jump height.
fn apply(pose: &mut Pose, anim: Anim, p: f32, hop: f32, jelly_amp: f32) {
    match anim {
        Anim::PopIn => {
            let s = 0.3 + 0.7 * ease_out_back(p);
            pose.sx *= s;
            pose.sy *= s;
            pose.alpha *= (p * 2.0).min(1.0);
        }
        // Two jumps, the second lower.
        Anim::Hop => pose.dy -= hop * (p * 2.0 * PI).sin().abs() * (1.0 - 0.55 * p),
        Anim::Wiggle => pose.deg += 14.0 * (p * 6.0 * PI).sin() * (1.0 - p),
        Anim::Jelly => {
            let a = jelly_amp * (p * 3.0 * PI).sin() * (1.0 - p);
            pose.sx *= 1.0 + a;
            pose.sy *= 1.0 - a;
        }
        Anim::Badge => {}
    }
}

impl Fx {
    /// Starts `anim` on `id`, again from the beginning if it is already running.
    pub fn start(&mut self, id: &str, anim: Anim, now: Instant) {
        self.timed.retain(|t| !(t.0 == id && t.1 == anim));
        self.timed.push((id.to_string(), anim, now));
    }

    fn progress(&self, id: &str, anim: Anim, now: Instant) -> Option<f32> {
        self.timed.iter().find(|t| t.0 == id && t.1 == anim).map(|t| (since(t.2, now) / anim.secs()).min(1.0))
    }

    /// The combined pose of `id`'s icon.
    #[cfg(test)]
    pub fn pose(&self, id: &str, now: Instant, hop: f32) -> Pose {
        self.pose_with(id, now, hop, 0.2)
    }

    /// The combined pose of `id`'s icon with custom jelly amplitude.
    pub fn pose_with(&self, id: &str, now: Instant, hop: f32, jelly_amp: f32) -> Pose {
        let mut pose = Pose::default();
        for (_, anim, start) in self.timed.iter().filter(|t| t.0 == id) {
            let p = since(*start, now) / anim.secs();
            if p < 1.0 {
                apply(&mut pose, *anim, p, hop, jelly_amp);
            }
        }
        if let Some(press) = self.press.as_ref().filter(|p| p.id == id) {
            pose.sx *= press.spring.value;
            pose.sy *= press.spring.value;
        }
        pose
    }

    /// Scale of `id`'s badge.
    pub fn badge_scale(&self, id: &str, now: Instant) -> f32 {
        self.progress(id, Anim::Badge, now).map_or(1.0, |p| 0.4 + 0.6 * ease_out_back(p))
    }

    /// Notes the badge count `id` shows, popping it when it changed. `primed` is false on
    /// the first look at a dock, whose badges are not news.
    pub fn badge(&mut self, id: &str, count: Option<u32>, primed: bool, now: Instant) {
        let Some(n) = count else {
            self.counts.remove(id);
            return;
        };
        match self.counts.get_mut(id) {
            Some(old) if *old == n => return,
            Some(old) => *old = n,
            None => {
                self.counts.insert(id.to_string(), n);
            }
        }
        if primed {
            self.start(id, Anim::Badge, now);
        }
    }

    /// The indicator to draw for `id`, gliding from the last one to `target`.
    pub fn mark(&mut self, id: &str, target: Mark, now: Instant) -> Mark {
        match self.marks.get_mut(id) {
            Some(old) if *old != target => {
                // Retargeting mid-way starts from what is on screen.
                let from = match self.morphs.iter().position(|m| m.id == id) {
                    Some(i) => {
                        let m = self.morphs.remove(i);
                        Mark::mix(m.from, *old, ease_out((since(m.start, now) / MORPH_SECS).min(1.0)))
                    }
                    None => *old,
                };
                *old = target;
                self.morphs.push(Morph { id: id.to_string(), from, start: now });
            }
            Some(_) => {}
            None => {
                self.marks.insert(id.to_string(), target);
            }
        }
        match self.morphs.iter().find(|m| m.id == id) {
            Some(m) => Mark::mix(m.from, target, ease_out((since(m.start, now) / MORPH_SECS).min(1.0))),
            None => target,
        }
    }

    /// `id` shows no indicator now; its next one starts fresh.
    pub fn unmark(&mut self, id: &str) {
        if self.marks.remove(id).is_some() {
            self.morphs.retain(|m| m.id != id);
        }
    }

    pub fn press_down(&mut self, id: &str, now: Instant) {
        let mut spring = Spring::new(1.0, 0.12, 1.0);
        spring.set(PRESS_SCALE);
        self.press = Some(Press { id: id.to_string(), spring, last: now });
    }

    /// Lets go of a held icon so it springs back. True when something was held.
    pub fn press_up(&mut self) -> bool {
        let Some(press) = self.press.as_mut().filter(|p| p.spring.target != 1.0) else { return false };
        press.spring.tune(0.24, 0.5);
        press.spring.set(1.0);
        true
    }

    pub fn ghost(&mut self, icon: &str, cx: f32, cy: f32, size: f32, now: Instant) {
        self.ghosts.push(Ghost { icon: icon.to_string(), cx, cy, size, start: now });
    }

    /// Apps on their way out, each with its pose.
    pub fn ghosts(&self, now: Instant) -> impl Iterator<Item = (&Ghost, Pose)> {
        self.ghosts.iter().filter_map(move |g| {
            let p = since(g.start, now) / GHOST_SECS;
            let s = 1.0 - 0.6 * ease_out(p.min(1.0));
            (p < 1.0).then(|| (g, Pose { dy: -6.0 * p, sx: s, sy: s, deg: 0.0, alpha: 1.0 - p }))
        })
    }

    /// Forgets everything about cells that are no longer there.
    pub fn retain(&mut self, alive: impl Fn(&str) -> bool) {
        self.timed.retain(|t| alive(&t.0));
        self.morphs.retain(|m| alive(&m.id));
        self.marks.retain(|k, _| alive(k));
        self.counts.retain(|k, _| alive(k));
        if self.press.as_ref().is_some_and(|p| !alive(&p.id)) {
            self.press = None;
        }
    }

    /// Advances the press spring and drops what has finished. Call once per drawn frame,
    /// before reading poses.
    pub fn step(&mut self, now: Instant) {
        self.timed.retain(|t| since(t.2, now) < t.1.secs());
        self.morphs.retain(|m| since(m.start, now) < MORPH_SECS);
        self.ghosts.retain(|g| since(g.start, now) < GHOST_SECS);
        if let Some(p) = self.press.as_mut() {
            let dt = since(p.last, now).min(0.05);
            p.last = now;
            if !p.spring.step_with(dt, 0.004, 0.05) && p.spring.target == 1.0 {
                self.press = None;
            }
        }
    }

    /// True while another frame is needed. An icon held still needs none.
    pub fn moving(&self) -> bool {
        !self.timed.is_empty()
            || !self.morphs.is_empty()
            || !self.ghosts.is_empty()
            || self.press.as_ref().is_some_and(|p| !p.spring.is_resting_with(0.004, 0.05) || p.spring.target == 1.0)
    }

    /// Drops every running animation (animations switched off).
    pub fn clear(&mut self) {
        self.timed.clear();
        self.morphs.clear();
        self.ghosts.clear();
        self.press = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn at(t0: Instant, secs: f32) -> Instant {
        t0 + Duration::from_secs_f32(secs)
    }

    #[test]
    fn one_shots_end_at_rest_and_are_forgotten() {
        let t0 = Instant::now();
        for anim in [Anim::PopIn, Anim::Hop, Anim::Wiggle, Anim::Jelly, Anim::Badge] {
            let mut fx = Fx::default();
            fx.start("a", anim, t0);
            fx.step(at(t0, anim.secs() * 0.5));
            assert!(fx.moving(), "{anim:?}");
            fx.step(at(t0, anim.secs() + 0.01));
            assert!(!fx.moving(), "{anim:?}");
            assert_eq!(fx.pose("a", at(t0, anim.secs() + 0.01), 8.0), Pose::default());
        }
    }

    #[test]
    fn hop_goes_up_only_and_stays_within_its_height() {
        let t0 = Instant::now();
        let mut fx = Fx::default();
        fx.start("a", Anim::Hop, t0);
        let mut highest = 0.0f32;
        for i in 0..70 {
            let dy = fx.pose("a", at(t0, i as f32 * 0.01), 8.0).dy;
            assert!((-8.0..=0.0).contains(&dy), "{dy}");
            highest = highest.min(dy);
        }
        assert!(highest < -5.0);
    }

    #[test]
    fn pop_in_starts_small_and_clear() {
        let t0 = Instant::now();
        let mut fx = Fx::default();
        fx.start("a", Anim::PopIn, t0);
        let pose = fx.pose("a", t0, 8.0);
        assert!((pose.sx - 0.3).abs() < 1e-3);
        assert_eq!(pose.alpha, 0.0);
    }

    #[test]
    fn badges_pop_only_when_the_count_changes_after_the_first_look() {
        let t0 = Instant::now();
        let mut fx = Fx::default();
        fx.badge("a", Some(1), false, t0);
        assert!(!fx.moving());
        fx.badge("a", Some(1), true, t0);
        assert!(!fx.moving());
        fx.badge("a", Some(2), true, t0);
        assert!(fx.moving());
        assert!(fx.badge_scale("a", t0) < 0.5);
        fx.badge("a", None, true, t0);
        assert!(!fx.counts.contains_key("a"));
    }

    #[test]
    fn indicator_glides_to_a_new_shape_and_retargets_from_the_screen() {
        let t0 = Instant::now();
        let mut fx = Fx::default();
        let dot = Mark { w: 4.0, h: 4.0, color: C::rgb(0x000000) };
        let pill = Mark { w: 14.0, h: 4.0, color: C::rgb(0xffffff) };
        assert_eq!(fx.mark("a", dot, t0), dot);
        assert!(!fx.moving());
        assert_eq!(fx.mark("a", pill, t0), dot);
        let mid = fx.mark("a", pill, at(t0, 0.08));
        assert!(mid.w > 4.0 && mid.w < 14.0);
        let back = fx.mark("a", dot, at(t0, 0.08));
        assert!((back.w - mid.w).abs() < 1e-3);
        fx.step(at(t0, 0.5));
        assert!(!fx.moving());
        assert_eq!(fx.mark("a", dot, at(t0, 0.5)), dot);
    }

    #[test]
    fn a_held_press_rests_and_release_clears_it() {
        let t0 = Instant::now();
        let mut fx = Fx::default();
        fx.press_down("a", t0);
        for i in 1..60 {
            fx.step(at(t0, i as f32 / 60.0));
        }
        assert!(!fx.moving(), "holding still asks for no frames");
        assert!((fx.pose("a", t0, 8.0).sx - PRESS_SCALE).abs() < 0.01);
        assert!(fx.press_up());
        assert!(!fx.press_up());
        for i in 60..200 {
            fx.step(at(t0, i as f32 / 60.0));
        }
        assert!(!fx.moving() && fx.press.is_none());
    }

    #[test]
    fn ghosts_fade_out_and_gone_cells_are_forgotten() {
        let t0 = Instant::now();
        let mut fx = Fx::default();
        fx.ghost("app:x", 10.0, 10.0, 24.0, t0);
        assert_eq!(fx.ghosts(at(t0, 0.09)).count(), 1);
        fx.step(at(t0, 0.3));
        assert!(!fx.moving());
        fx.start("a", Anim::Hop, t0);
        fx.mark("a", Mark { w: 4.0, h: 4.0, color: C::rgb(0) }, t0);
        fx.retain(|_| false);
        assert!(!fx.moving() && fx.marks.is_empty());
    }
}
