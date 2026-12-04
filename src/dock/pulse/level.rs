//! How strongly to light, from what is heard: each part of the sound is measured against
//! its own recent loudest, rises quickly and falls slowly. The result is stepped, so the
//! dock redraws only on a change that can be seen.

use std::time::Instant;

use super::color::Fade;
use crate::pulse_config::{ColorSource, PulseLook, PulseStyle, Reaction};
use crate::sensors::spectrum::{Levels, BANDS};
use crate::theme::C;

/// Steps the light is drawn in.
const STEPS: f32 = 24.0;
/// Peaks under this are an idle output's noise.
const FLOOR: f32 = 0.004;
/// Quietest recent loudness a channel is scaled to, so noise is not blown up to full.
const MIN_CEILING: f32 = 0.05;
/// The same for one frequency band, which carries less than the whole.
const MIN_BAND_CEILING: f32 = 0.015;
/// How much the light must jump in one frame to count as a strong beat.
const BEAT_RISE: f32 = 0.35;

/// What was just heard. All amplitudes are 0..1.
#[derive(Clone, Copy, Default)]
pub struct Heard {
    /// Left and right peaks; alike when the sides are not told apart.
    pub peaks: [f32; 2],
    /// The captured frequency levels, when the reaction asks for them and they are there.
    pub spectrum: Option<Levels>,
}

/// What to draw: strengths 0..1, and the colours.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    /// The left and right arms.
    pub arms: [f32; 2],
    /// The line's own strength, when it follows another part of the sound than the arms.
    pub line: Option<f32>,
    /// A strength for each stretch of the outline, low sounds nearest the screen edge.
    pub bands: Option<[f32; BANDS]>,
    pub colors: [C; 2],
    /// Seconds of sound, only for Ember, whose particles keep moving; else 0 so nothing redraws.
    pub clock: f32,
    /// A white-hot flash on a strong beat, 0..1 in steps; always 0 while `beat_flash` is off.
    pub flash: f32,
}

impl Frame {
    pub fn dark(&self) -> bool {
        self.arms == [0.0; 2] && self.line.unwrap_or(0.0) == 0.0 && self.bands.is_none_or(|b| b == [0.0; BANDS])
    }
}

/// The response of one part of the sound.
#[derive(Clone, Copy, Default)]
struct Channel {
    level: f32,
    /// The loudest peak lately, which counts as full strength.
    ceiling: f32,
}

/// Of the light left after one interval of `Smooth`, 33 ms, at fall speed `fall` (0..1).
fn decay(fall: f32) -> f32 {
    if fall < 0.5 {
        0.95 - 0.2 * fall
    } else {
        0.85 - 0.4 * (fall - 0.5)
    }
}

impl Channel {
    /// Takes a new peak `ticks` 33 ms intervals after the last, and returns the strength,
    /// stepped.
    fn feed(&mut self, peak: f32, min_ceiling: f32, ticks: f32, look: &PulseLook) -> f32 {
        let peak = if peak.is_finite() && peak >= FLOOR { peak.min(1.0) } else { 0.0 };
        self.ceiling = peak.max(self.ceiling * 0.9925f32.powf(ticks)).max(min_ceiling);
        // Against the recent loudest, so quiet music and a low volume still use the whole
        // range; raised to `punch`, so beats stand out from what is between them.
        let gain = 2f32.powf((look.sensitivity - 0.5) * 0.8);
        let target = (peak / self.ceiling * gain).min(1.0).powf(look.punch);
        self.level = if target > self.level {
            let part = 1.0 - (0.85 * look.rise).powf(ticks);
            self.level + (target - self.level) * if look.rise > 0.0 { part } else { 1.0 }
        } else {
            (self.level * decay(look.fall).powf(ticks)).max(target)
        };
        if self.level < 0.02 && target < 0.02 {
            self.level = 0.0;
        }
        (self.level * STEPS).ceil() / STEPS
    }
}

#[derive(Default)]
pub struct Pulse {
    arms: [Channel; 2],
    line: Channel,
    bands: [Channel; BANDS],
    colors: Fade,
    frame: Frame,
    /// Seconds of sound so far, which the drifting colour turns by.
    played: f32,
    /// The beat flash before it is stepped.
    flash: f32,
}

impl Pulse {
    /// Seconds of sound so far.
    pub fn played(&self) -> f32 {
        self.played
    }

    /// Takes what was heard `ticks` 33 ms intervals after the last time. `colors` are the
    /// ones wanted now, and `instant` skips the cross-fade to them. True when the dock has
    /// to be redrawn.
    pub fn feed(&mut self, heard: Heard, reaction: Reaction, look: &PulseLook, colors: [C; 2], ticks: f32, now: Instant) -> bool {
        let ticks = ticks.clamp(0.1, 20.0);
        let mut next = Frame::default();
        // Without a capture every reaction falls back to loudness.
        let spectrum = heard.spectrum.filter(|_| reaction.captures());
        let [left, right] = match spectrum {
            Some(s) => match reaction {
                Reaction::Treble => [s.treble; 2],
                _ => [s.bass; 2],
            },
            None if look.stereo => heard.peaks,
            None => [heard.peaks[0].max(heard.peaks[1]); 2],
        };
        let floor = if spectrum.is_some() { MIN_BAND_CEILING } else { MIN_CEILING };
        next.arms = [self.arms[0].feed(left, floor, ticks, look), self.arms[1].feed(right, floor, ticks, look)];
        if let Some(s) = spectrum {
            match reaction {
                Reaction::Split => next.line = Some(self.line.feed(s.treble, MIN_BAND_CEILING, ticks, look)),
                Reaction::Spectrum => {
                    let mut bands = [0.0; BANDS];
                    for ((out, channel), level) in bands.iter_mut().zip(&mut self.bands).zip(s.bands) {
                        *out = channel.feed(level, MIN_BAND_CEILING, ticks, look);
                    }
                    next.bands = Some(bands);
                }
                _ => {}
            }
        }
        // A strong beat is a sudden jump of the light; the flash then dies away in ~150 ms.
        if look.beat_flash > 0.0 {
            let strength = |f: &Frame| f.arms[0].max(f.arms[1]).max(f.line.unwrap_or(0.0));
            self.flash *= (-ticks * 0.033 / 0.05).exp();
            if strength(&next) - strength(&self.frame) > BEAT_RISE {
                self.flash = 1.0;
            }
            next.flash = (self.flash * 8.0).floor() / 8.0;
        } else {
            self.flash = 0.0;
        }
        if !next.dark() {
            self.played += ticks * 0.033;
        }
        // While dark there is nothing to fade, and no frames to fade over.
        // A drift's or cycle's steps are too small to need a fade, and come too often for one to end.
        let instant = self.frame.dark() || matches!(look.color, ColorSource::Drift | ColorSource::Cycle);
        next.colors = self.colors.toward(colors, instant, now);
        if look.style == PulseStyle::Ember && !next.dark() {
            next.clock = self.played;
        }
        let changed = if next.dark() { !self.frame.dark() } else { next != self.frame };
        self.frame = next;
        changed
    }

    /// What to draw; None while there is nothing to see.
    pub fn frame(&self) -> Option<Frame> {
        (!self.frame.dark()).then_some(self.frame)
    }

    /// Nothing is playing, so the sound can be looked at less often.
    pub fn silent(&self) -> bool {
        self.frame.dark()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const WHITE: [C; 2] = [C::rgb(0xffffff); 2];

    fn loud(peak: f32) -> Heard {
        Heard { peaks: [peak; 2], spectrum: None }
    }

    fn strength(p: &Pulse) -> f32 {
        p.frame().map_or(0.0, |f| f.arms[0])
    }

    fn feed(p: &mut Pulse, heard: Heard, look: &PulseLook) -> bool {
        p.feed(heard, Reaction::Loudness, look, WHITE, 1.0, Instant::now())
    }

    #[test]
    fn quiet_music_still_pulses_fully_and_beats_stand_out() {
        let look = PulseLook::default();
        let mut p = Pulse::default();
        feed(&mut p, loud(0.12), &look);
        assert_eq!(strength(&p), 1.0);
        for _ in 0..12 {
            feed(&mut p, loud(0.07), &look);
        }
        assert!(strength(&p) <= 0.5, "{}", strength(&p));
        feed(&mut p, loud(0.12), &look);
        assert!(strength(&p) > 0.9);
        // An idle output's noise stays dark.
        let mut idle = Pulse::default();
        assert!(!feed(&mut idle, loud(0.003), &look) && idle.silent());
        assert!(!feed(&mut idle, loud(f32::NAN), &look) && idle.silent());
    }

    #[test]
    fn it_redraws_only_on_a_visible_change_and_falls_silent() {
        let look = PulseLook::default();
        let mut p = Pulse::default();
        assert!(!feed(&mut p, loud(0.0), &look) && p.silent());
        assert!(feed(&mut p, loud(0.5), &look));
        assert!(!feed(&mut p, loud(0.5), &look));
        let mut changes = 0;
        for _ in 0..60 {
            changes += u32::from(feed(&mut p, loud(0.0), &look));
        }
        assert!(p.silent() && changes <= STEPS as u32);
        // Dark stays quiet even as the wanted colour changes.
        assert!(!p.feed(loud(0.0), Reaction::Loudness, &look, [C::rgb(0xff0000); 2], 1.0, Instant::now()));
    }

    #[test]
    fn a_new_colour_redraws_while_sound_holds_steady() {
        let look = PulseLook::default();
        let t0 = Instant::now();
        let mut p = Pulse::default();
        let mut step = |c: u32, ms: u64| p.feed(loud(0.5), Reaction::Loudness, &look, [C::rgb(c); 2], 1.0, t0 + Duration::from_millis(ms));
        assert!(step(0xff0000, 0));
        assert!(!step(0xff0000, 33));
        step(0x0000ff, 66);
        assert!(step(0x0000ff, 300));
        step(0x0000ff, 900);
        assert!(!step(0x0000ff, 933));
    }

    #[test]
    fn a_drifting_colour_redraws_only_when_it_steps() {
        let look = PulseLook { color: ColorSource::Drift, ..Default::default() };
        let t0 = Instant::now();
        let mut p = Pulse::default();
        let sources = super::super::color::Sources { accent: C::rgb(0x1a6ad3), system: None, app: None, song: false };
        let mut changes = 0;
        // Three seconds of steady sound.
        for i in 0..90u64 {
            let now = t0 + Duration::from_millis(i * 33);
            let colors = super::super::color::resolve(&look, sources, &Default::default(), p.played(), now);
            changes += u32::from(p.feed(loud(0.5), Reaction::Loudness, &look, colors, 1.0, now));
        }
        assert!((5..=14).contains(&changes), "{changes}");
    }

    #[test]
    fn a_cycling_colour_redraws_only_when_it_steps() {
        use crate::events::{Event, MediaInfo};
        use crate::render::palette::CoverColors;
        let look = PulseLook { color: ColorSource::Cycle, ..Default::default() };
        let t0 = Instant::now();
        let mut n = super::super::color::NowPlaying::default();
        n.note(&Event::Media(Some(MediaInfo { title: "a".into(), playing: true, ..Default::default() })), t0);
        let key = MediaInfo { title: "a".into(), ..Default::default() }.track_key();
        let cover = Some([C::rgb(0xff0000), C::rgb(0x0000ff)]);
        n.note(&Event::Artwork { key, art: None, colors: CoverColors { vivid: cover, soft: None } }, t0);
        let mut p = Pulse::default();
        let sources = super::super::color::Sources { accent: C::rgb(0x1a6ad3), system: None, app: None, song: false };
        let mut changes = 0;
        // One full sway of steady sound.
        for i in 0..430u64 {
            let now = t0 + Duration::from_millis(i * 33);
            let colors = super::super::color::resolve(&look, sources, &n, p.played(), now);
            changes += u32::from(p.feed(loud(0.5), Reaction::Loudness, &look, colors, 1.0, now));
        }
        assert!((30..=50).contains(&changes), "{changes}");
    }

    #[test]
    fn fall_speed_and_rise_shape_the_response() {
        let after = |look: PulseLook| {
            let mut p = Pulse::default();
            feed(&mut p, loud(0.5), &look);
            for _ in 0..4 {
                feed(&mut p, loud(0.0), &look);
            }
            strength(&p)
        };
        let base = PulseLook::default();
        assert!(after(PulseLook { fall: 0.0, ..base.clone() }) > after(base.clone()));
        assert!(after(PulseLook { fall: 1.0, ..base.clone() }) < after(base.clone()));
        assert!((decay(0.5) - 0.85).abs() < 1e-6 && decay(0.0) > decay(1.0));
        let eased = PulseLook { rise: 1.0, ..base };
        let mut p = Pulse::default();
        feed(&mut p, loud(0.5), &eased);
        assert!(strength(&p) > 0.0 && strength(&p) < 0.5, "{}", strength(&p));
    }

    #[test]
    fn a_longer_interval_falls_as_far_as_the_short_ones_it_covers() {
        let look = PulseLook::default();
        let (mut a, mut b) = (Pulse::default(), Pulse::default());
        feed(&mut a, loud(0.5), &look);
        feed(&mut b, loud(0.5), &look);
        for _ in 0..4 {
            feed(&mut a, loud(0.0), &look);
        }
        b.feed(loud(0.0), Reaction::Loudness, &look, WHITE, 4.0, Instant::now());
        assert!((strength(&a) - strength(&b)).abs() < 0.05);
    }

    #[test]
    fn a_sudden_peak_flashes_and_the_flash_dies_away() {
        let look = PulseLook { beat_flash: 0.5, ..Default::default() };
        let mut p = Pulse::default();
        for _ in 0..5 {
            feed(&mut p, loud(0.01), &look);
        }
        assert!(p.frame().is_none_or(|f| f.flash == 0.0));
        feed(&mut p, loud(0.5), &look);
        assert_eq!(p.frame().unwrap().flash, 1.0);
        for _ in 0..20 {
            feed(&mut p, loud(0.5), &look);
        }
        assert_eq!(p.frame().unwrap().flash, 0.0);
    }

    #[test]
    fn without_beat_flash_nothing_flashes() {
        let look = PulseLook::default();
        let mut p = Pulse::default();
        for _ in 0..5 {
            feed(&mut p, loud(0.01), &look);
        }
        feed(&mut p, loud(0.5), &look);
        assert_eq!(p.frame().unwrap().flash, 0.0);
    }

    #[test]
    fn stereo_tells_the_sides_apart() {
        let heard = Heard { peaks: [0.5, 0.0], spectrum: None };
        let mut mono = Pulse::default();
        feed(&mut mono, heard, &PulseLook::default());
        assert_eq!(mono.frame().unwrap().arms, [1.0, 1.0]);
        let mut stereo = Pulse::default();
        feed(&mut stereo, heard, &PulseLook { stereo: true, ..Default::default() });
        assert_eq!(stereo.frame().unwrap().arms, [1.0, 0.0]);
    }

    #[test]
    fn frequency_reactions_use_the_capture_and_fall_back_without_it() {
        let look = PulseLook::default();
        let mut bands = [0.0; BANDS];
        bands[0] = 0.4;
        let heard = Heard { peaks: [0.5; 2], spectrum: Some(Levels { bass: 0.0, treble: 0.4, bands }) };
        let run = |reaction, heard| {
            let mut p = Pulse::default();
            p.feed(heard, reaction, &look, WHITE, 1.0, Instant::now());
            p.frame()
        };
        assert!(run(Reaction::Bass, heard).is_none());
        assert_eq!(run(Reaction::Treble, heard).unwrap().arms, [1.0; 2]);
        let split = run(Reaction::Split, heard).unwrap();
        assert_eq!((split.arms, split.line), ([0.0; 2], Some(1.0)));
        let spectrum = run(Reaction::Spectrum, heard).unwrap().bands.unwrap();
        assert!(spectrum[0] == 1.0 && spectrum[1..].iter().all(|b| *b == 0.0));
        // Loudness ignores a capture, and a reaction without one follows loudness.
        assert_eq!(run(Reaction::Loudness, heard).unwrap().arms, [1.0; 2]);
        assert_eq!(run(Reaction::Bass, loud(0.5)).unwrap().arms, [1.0; 2]);
    }
}
