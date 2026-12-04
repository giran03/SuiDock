//! The pulse's two colours: where they come from, what is playing for the cover art ones,
//! and the cross-fade between one pair and the next.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use crate::events::Event;
use crate::pulse_config::{ColorSource, CoverMode, PulseLook};
use crate::render::palette::CoverColors;
use crate::theme::{self, C};

/// How long a new song keeps the old cover's colours while its own are on the way: some
/// players send the art a moment after the title.
const ART_WAIT: Duration = Duration::from_secs(2);
const FADE_SECS: f32 = 0.6;
/// Seconds for `Drift` to go once round the hues.
const DRIFT_SECS: f32 = 40.0;
/// A drift moves on in steps of this many degrees, so it redraws a few times a second.
const DRIFT_STEP: f32 = 3.0;
/// Seconds for `Cycle` to sway from the cover's first colour to its second and back.
const CYCLE_SECS: f32 = 14.0;
/// `Cycle` moves in steps of this share of the way between the two colours.
const CYCLE_STEP: f32 = 0.05;

/// What is playing, as far as the colours care.
#[derive(Default)]
pub struct NowPlaying {
    playing: bool,
    track: Option<u64>,
    /// When `track` changed.
    since: Option<Instant>,
    /// The newest cover and the track it belongs to.
    art: Option<(u64, CoverColors)>,
}

impl NowPlaying {
    pub fn note(&mut self, event: &Event, now: Instant) {
        match event {
            Event::Media(Some(info)) => {
                self.playing = info.playing;
                let key = Some(info.track_key());
                if self.track != key {
                    self.track = key;
                    self.since = Some(now);
                }
            }
            Event::Media(None) => *self = NowPlaying::default(),
            Event::Artwork { key, art, colors } => {
                let waiting = self.track == Some(*key) && self.since.is_some_and(|at| now.saturating_duration_since(at) < ART_WAIT);
                // A player that sends its art late reports none at first.
                if !(art.is_none() && *colors == CoverColors::default() && waiting) {
                    self.art = Some((*key, *colors));
                }
            }
            _ => {}
        }
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    /// The cover's colours to show now. None while nothing plays, so that other sound is
    /// not tinted by an old cover, and when the art gives no colour.
    pub fn cover(&self, mode: CoverMode, now: Instant) -> Option<[C; 2]> {
        let (key, colors) = self.art.filter(|_| self.playing)?;
        let waiting = self.since.is_some_and(|at| now.saturating_duration_since(at) < ART_WAIT);
        if Some(key) != self.track && !waiting {
            return None;
        }
        match mode {
            CoverMode::Vivid => colors.vivid,
            CoverMode::Soft => colors.soft,
        }
    }
}

thread_local! {
    /// One for all docks, so a dock added later knows what is playing. UI thread only.
    static NOW: RefCell<NowPlaying> = RefCell::new(NowPlaying::default());
}

/// Keeps track of what is playing, whether or not the pulse is on. Call once per event.
pub fn note_event(event: &Event) {
    NOW.with(|n| n.borrow_mut().note(event, Instant::now()));
}

pub fn with_now<T>(f: impl FnOnce(&NowPlaying) -> T) -> T {
    NOW.with(|n| f(&n.borrow()))
}

/// `c` moved a part `t` of the way to white.
pub fn pale(c: C, t: f32) -> C {
    let f = |v: f32| v + (1.0 - v) * t;
    C { r: f(c.r), g: f(c.g), b: f(c.b), a: c.a }
}

/// A shade of `c`, `depth` of the way to black.
pub fn deep(c: C, depth: f32) -> C {
    let k = 1.0 - depth;
    C { r: c.r * k, g: c.g * k, b: c.b * k, a: c.a }
}

/// Hue in degrees, saturation and value, each of the last two 0..1.
pub fn to_hsv(c: C) -> (f32, f32, f32) {
    let max = c.r.max(c.g).max(c.b);
    let min = c.r.min(c.g).min(c.b);
    let d = max - min;
    let hue = if d <= f32::EPSILON {
        0.0
    } else if max == c.r {
        60.0 * ((c.g - c.b) / d).rem_euclid(6.0)
    } else if max == c.g {
        60.0 * ((c.b - c.r) / d + 2.0)
    } else {
        60.0 * ((c.r - c.g) / d + 4.0)
    };
    (hue, if max > 0.0 { d / max } else { 0.0 }, max)
}

pub fn from_hsv(hue: f32, saturation: f32, value: f32) -> C {
    let h = hue.rem_euclid(360.0) / 60.0;
    let (s, v) = (saturation.clamp(0.0, 1.0), value.clamp(0.0, 1.0));
    let f = |n: f32| {
        let k = (n + h).rem_euclid(6.0);
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    C { r: f(5.0), g: f(3.0), b: f(1.0), a: 1.0 }
}

/// What the colour sources can offer besides the cover art.
#[derive(Clone, Copy)]
pub struct Sources {
    pub accent: C,
    pub system: Option<C>,
    /// The colour of the app in front.
    pub app: Option<C>,
    /// Cover art overrides the look's own colour source while a song plays.
    pub song: bool,
}

/// A single colour and the lighter one that goes with it.
fn pair(c: C) -> [C; 2] {
    [c, pale(c, 0.4)]
}

/// Where `Drift` has got to after `secs` of sound, starting from the accent's hue.
fn drift(accent: C, secs: f32) -> [C; 2] {
    let turned = ((secs / DRIFT_SECS * 360.0) / DRIFT_STEP).floor() * DRIFT_STEP;
    let (hue, saturation, value) = to_hsv(accent);
    let (s, v) = (saturation.max(0.65), value.max(0.8));
    [from_hsv(hue + turned, s, v), from_hsv(hue + turned + 60.0, s, v)]
}

/// The two colours `look` asks for now; the dock's accent whenever its source has nothing.
/// `played` is how long sound has played, in seconds.
pub fn resolve(look: &PulseLook, sources: Sources, now_playing: &NowPlaying, played: f32, now: Instant) -> [C; 2] {
    let accent = pair(sources.accent);
    if sources.song {
        if let Some(cover) = now_playing.cover(CoverMode::Vivid, now).or_else(|| now_playing.cover(CoverMode::Soft, now)) {
            return cover;
        }
    }
    match look.color {
        ColorSource::Accent => accent,
        ColorSource::System => sources.system.map_or(accent, pair),
        ColorSource::Cover => now_playing.cover(look.cover_mode, now).unwrap_or(accent),
        ColorSource::ActiveApp => sources.app.map_or(accent, pair),
        ColorSource::Custom => {
            let [a, b] = &look.custom;
            let first = theme::parse_hex(a).unwrap_or(sources.accent);
            [first, theme::parse_hex(b).unwrap_or_else(|| pale(first, 0.4))]
        }
        ColorSource::Drift => drift(sources.accent, played),
        ColorSource::Cycle => {
            let cover = now_playing.cover(CoverMode::Vivid, now).or_else(|| now_playing.cover(CoverMode::Soft, now));
            cover.map_or(accent, |[a, b]| cycle([a, b], played))
        }
    }
}

/// The cover's two colours trading places: `played` seconds in, a smooth sway over
/// `CYCLE_SECS`, in steps so it redraws only when the colour has visibly moved.
fn cycle([a, b]: [C; 2], played: f32) -> [C; 2] {
    let w = 0.5 - 0.5 * (std::f32::consts::TAU * played / CYCLE_SECS).cos();
    let w = (w / CYCLE_STEP).round() * CYCLE_STEP;
    [mix(a, b, w), mix(b, a, w)]
}

fn mix(a: C, b: C, t: f32) -> C {
    let f = |a: f32, b: f32| a + (b - a) * t;
    C { r: f(a.r, b.r), g: f(a.g, b.g), b: f(a.b, b.b), a: f(a.a, b.a) }
}

/// A pair of colours fading into the next.
#[derive(Default)]
pub struct Fade {
    from: [C; 2],
    to: Option<[C; 2]>,
    start: Option<Instant>,
}

impl Fade {
    /// Heads for `target` and returns the colours to show now. With `instant`, or the first
    /// time, there is nothing to fade from.
    pub fn toward(&mut self, target: [C; 2], instant: bool, now: Instant) -> [C; 2] {
        match self.to {
            Some(to) if !instant => {
                if to != target {
                    self.from = self.at(now);
                    self.to = Some(target);
                    self.start = Some(now);
                }
            }
            _ => {
                self.from = target;
                self.to = Some(target);
                self.start = None;
            }
        }
        let shown = self.at(now);
        if self.start.is_some_and(|s| now.saturating_duration_since(s).as_secs_f32() >= FADE_SECS) {
            self.start = None;
        }
        shown
    }

    /// True from a change of colours until `toward` has returned the new ones.
    pub fn fading(&self) -> bool {
        self.start.is_some()
    }

    fn at(&self, now: Instant) -> [C; 2] {
        let to = self.to.unwrap_or(self.from);
        let Some(start) = self.start else { return to };
        let t = (now.saturating_duration_since(start).as_secs_f32() / FADE_SECS).clamp(0.0, 1.0);
        [mix(self.from[0], to[0], t), mix(self.from[1], to[1], t)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::MediaInfo;

    fn song(title: &str, playing: bool) -> Event {
        Event::Media(Some(MediaInfo { title: title.into(), playing, ..Default::default() }))
    }

    fn art(title: &str, c: u32) -> Event {
        let key = MediaInfo { title: title.into(), ..Default::default() }.track_key();
        let pair = [C::rgb(c), C::rgb(c)];
        Event::Artwork { key, art: None, colors: CoverColors { vivid: Some(pair), soft: None } }
    }

    #[test]
    fn the_cover_colours_follow_the_song_that_plays() {
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        let mut n = NowPlaying::default();
        let vivid = |n: &NowPlaying, t| n.cover(CoverMode::Vivid, t).map(|p| p[0]);
        n.note(&song("a", true), t0);
        assert_eq!(vivid(&n, t0), None);
        n.note(&art("a", 0xff0000), t0);
        assert_eq!(vivid(&n, at(9.0)), Some(C::rgb(0xff0000)));
        // Paused: other sound must not wear this cover.
        n.note(&song("a", false), at(10.0));
        assert_eq!(vivid(&n, at(10.0)), None);
        // A new song keeps the old colours briefly while its art is late.
        n.note(&song("b", true), at(20.0));
        assert_eq!(vivid(&n, at(21.0)), Some(C::rgb(0xff0000)));
        assert_eq!(vivid(&n, at(23.0)), None);
        n.note(&art("b", 0x00ff00), at(23.5));
        assert_eq!(vivid(&n, at(23.5)), Some(C::rgb(0x00ff00)));
        // This art has nothing for the other method.
        assert_eq!(n.cover(CoverMode::Soft, at(24.0)), None);
        // The next song's art is late: an empty cover comes first.
        n.note(&song("c", true), at(25.0));
        let key = MediaInfo { title: "c".into(), ..Default::default() }.track_key();
        n.note(&Event::Artwork { key, art: None, colors: CoverColors::default() }, at(25.1));
        assert_eq!(vivid(&n, at(26.0)), Some(C::rgb(0x00ff00)));
        assert_eq!(vivid(&n, at(27.5)), None);
        n.note(&Event::Media(None), at(30.0));
        assert!(!n.playing() && vivid(&n, at(30.0)).is_none());
    }

    #[test]
    fn a_source_with_nothing_falls_back_to_the_accent() {
        let accent = C::rgb(0x1a6ad3);
        let sources = Sources { accent, system: None, app: None, song: false };
        let now = Instant::now();
        for color in [ColorSource::Accent, ColorSource::System, ColorSource::Cover, ColorSource::ActiveApp] {
            let look = PulseLook { color, ..Default::default() };
            assert_eq!(resolve(&look, sources, &NowPlaying::default(), 0.0, now)[0], accent, "{color:?}");
        }
        let look = PulseLook { color: ColorSource::Custom, custom: ["#ff0000".into(), "#0000ff".into()], ..Default::default() };
        assert_eq!(resolve(&look, sources, &NowPlaying::default(), 0.0, now), [C::rgb(0xff0000), C::rgb(0x0000ff)]);
    }

    #[test]
    fn song_colors_override_any_source_only_while_a_cover_plays() {
        let t0 = Instant::now();
        let accent = C::rgb(0x1a6ad3);
        let sources = Sources { accent, system: None, app: None, song: true };
        let look = PulseLook { color: ColorSource::Custom, custom: ["#00ff00".into(), "#00ff00".into()], ..Default::default() };
        let mut n = NowPlaying::default();
        // Nothing plays: the look's own source stands.
        assert_eq!(resolve(&look, sources, &n, 0.0, t0)[0], C::rgb(0x00ff00));
        n.note(&song("a", true), t0);
        n.note(&art("a", 0xff0000), t0);
        assert_eq!(resolve(&look, sources, &n, 0.0, t0)[0], C::rgb(0xff0000));
        // Off: the cover is ignored.
        assert_eq!(resolve(&look, Sources { song: false, ..sources }, &n, 0.0, t0)[0], C::rgb(0x00ff00));
    }

    #[test]
    fn hsv_goes_there_and_back_and_drift_moves_in_steps() {
        for c in [0xff0000, 0x00ff00, 0x0000ff, 0x1a6ad3, 0xffffff, 0x000000, 0x7f3fbf] {
            let c = C::rgb(c);
            let (h, s, v) = to_hsv(c);
            let back = from_hsv(h, s, v);
            assert!((back.r - c.r).abs() + (back.g - c.g).abs() + (back.b - c.b).abs() < 0.01, "{c:?} {back:?}");
        }
        let accent = C::rgb(0x1a6ad3);
        assert_eq!(drift(accent, 0.0), drift(accent, 0.2));
        assert_ne!(drift(accent, 0.0), drift(accent, 10.0));
    }

    fn red_blue_cover() -> NowPlaying {
        let t0 = Instant::now();
        let mut n = NowPlaying::default();
        n.note(&song("a", true), t0);
        let key = MediaInfo { title: "a".into(), ..Default::default() }.track_key();
        let pair = Some([C::rgb(0xff0000), C::rgb(0x0000ff)]);
        n.note(&Event::Artwork { key, art: None, colors: CoverColors { vivid: pair, soft: None } }, t0);
        n
    }

    #[test]
    fn a_cover_cycle_sways_between_the_two_colours_in_steps() {
        let accent = C::rgb(0x1a6ad3);
        let sources = Sources { accent, system: None, app: None, song: false };
        let look = PulseLook { color: ColorSource::Cycle, ..Default::default() };
        let now = Instant::now();
        // Nothing playing: the accent pair, as for Cover.
        assert_eq!(resolve(&look, sources, &NowPlaying::default(), 3.0, now), pair(accent));
        let n = red_blue_cover();
        let at = |played: f32| resolve(&look, sources, &n, played, now);
        let (red, blue) = (C::rgb(0xff0000), C::rgb(0x0000ff));
        assert_eq!(at(0.0), [red, blue]);
        let half = at(7.0);
        assert!((half[0].r - blue.r).abs() < 0.01 && (half[0].b - blue.b).abs() < 0.01, "{half:?}");
        assert!((half[1].r - red.r).abs() < 0.01 && (half[1].b - red.b).abs() < 0.01, "{half:?}");
        assert_eq!(at(14.0), [red, blue]);
        assert_eq!(at(0.0), at(0.1));
        assert_ne!(at(0.0), at(3.0));
        let mut changes = 0;
        for i in 1..=1400 {
            changes += usize::from(at(i as f32 * 0.01) != at((i - 1) as f32 * 0.01));
        }
        assert!((30..=45).contains(&changes), "{changes}");
    }

    #[test]
    fn colours_cross_fade_and_then_hold() {
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        let (red, blue) = ([C::rgb(0xff0000); 2], [C::rgb(0x0000ff); 2]);
        let mut f = Fade::default();
        assert_eq!(f.toward(red, false, t0), red);
        assert_eq!(f.toward(blue, false, at(1.0)), red);
        let half = f.toward(blue, false, at(1.3));
        assert!((half[0].r - 0.5).abs() < 0.02 && (half[0].b - 0.5).abs() < 0.02);
        assert_eq!(f.toward(blue, false, at(2.0)), blue);
        assert_eq!(f.toward(red, true, at(3.0)), red);
    }
}
