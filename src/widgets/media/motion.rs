//! The widget's sense of time: where playback has got to, how far the record has turned,
//! and how long ago things changed.

use std::sync::OnceLock;
use std::time::Instant;

use crate::events::MediaInfo;

pub const TRANSITION_SECS: f32 = 0.35;
pub const SLIDE_SECS: f32 = 0.45;

/// A fixed moment, so that a preview made afresh for every frame still moves.
pub fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Seconds since `epoch`, wrapped so the number stays precise on a long-running dock.
pub fn clock() -> f32 {
    (epoch().elapsed().as_millis() % 3_600_000) as f32 / 1000.0
}

fn since(at: Instant, now: Instant) -> f32 {
    now.saturating_duration_since(at).as_secs_f32()
}

/// Play and pause as they affect what moves.
#[derive(Clone, Copy, Debug)]
pub struct Playback {
    playing: bool,
    /// When `playing` last changed.
    changed: Option<Instant>,
    /// Seconds played before `changed`.
    played: f32,
}

impl Default for Playback {
    fn default() -> Self {
        Playback { playing: false, changed: None, played: 0.0 }
    }
}

impl Playback {
    /// Playing all along since the epoch.
    pub fn always() -> Playback {
        Playback { playing: true, changed: Some(epoch()), played: 0.0 }
    }

    pub fn set(&mut self, playing: bool, now: Instant) {
        if playing == self.playing {
            return;
        }
        self.played = self.played_secs(now);
        self.playing = playing;
        self.changed = Some(now);
    }

    /// Seconds of playing so far: stands still while paused.
    pub fn played_secs(&self, now: Instant) -> f32 {
        let running = self.changed.filter(|_| self.playing).map_or(0.0, |at| since(at, now));
        // An hour is a whole number of turns at no speed, and nobody sees the one jump.
        (self.played + running) % 3600.0
    }

    /// Degrees the record has turned.
    pub fn angle(&self, rpm: f32, now: Instant) -> f32 {
        (self.played_secs(now) * rpm * 6.0) % 360.0
    }

    /// 0 = the record is in its sleeve, 1 = fully out.
    pub fn out(&self, animate: bool, now: Instant) -> f32 {
        let goal = f32::from(u8::from(self.playing));
        let Some(at) = self.changed.filter(|_| animate) else { return goal };
        let t = (since(at, now) / SLIDE_SECS).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t) * (1.0 - t);
        if self.playing {
            eased
        } else {
            1.0 - eased
        }
    }

    pub fn sliding(&self, now: Instant) -> bool {
        self.changed.is_some_and(|at| since(at, now) < SLIDE_SECS)
    }
}

/// Milliseconds into the track now: the player reports only now and then.
pub fn position_ms(info: &MediaInfo, read: Option<Instant>, now: Instant) -> u64 {
    let ran = match read {
        Some(at) if info.playing => now.saturating_duration_since(at).as_millis() as u64,
        _ => 0,
    };
    let at = info.position_ms.saturating_add(ran);
    if info.duration_ms > 0 {
        at.min(info.duration_ms)
    } else {
        at
    }
}

/// Share of the track played; None when its length is unknown.
pub fn fraction(position_ms: u64, duration_ms: u64) -> Option<f32> {
    (duration_ms > 0).then(|| (position_ms as f32 / duration_ms as f32).clamp(0.0, 1.0))
}

/// 0..1 through a track change that began at `at`; 1 once it is over.
pub fn transition(at: Option<Instant>, now: Instant) -> f32 {
    at.map_or(1.0, |at| (since(at, now) / TRANSITION_SECS).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_paused_record_stays_put_and_goes_on_from_there() {
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        let mut p = Playback::default();
        assert_eq!(p.angle(33.3, at(5.0)), 0.0);
        p.set(true, at(0.0));
        p.set(false, at(1.0));
        let stopped = p.angle(45.0, at(1.0));
        assert!((stopped - 270.0).abs() < 0.1, "{stopped}");
        assert_eq!(p.angle(45.0, at(9.0)), stopped);
        p.set(true, at(10.0));
        assert!((p.angle(45.0, at(10.0)) - stopped).abs() < 0.1);
        assert_eq!(p.out(false, at(10.0)), 1.0);
        assert!(p.out(true, at(10.1)) < 1.0 && p.sliding(at(10.1)) && !p.sliding(at(11.0)));
    }

    #[test]
    fn position_runs_on_only_while_playing_and_never_past_the_end() {
        let t0 = Instant::now();
        let later = t0 + Duration::from_secs(5);
        let mut info = MediaInfo { position_ms: 1000, duration_ms: 4000, playing: true, ..Default::default() };
        assert_eq!(position_ms(&info, Some(t0), later), 4000);
        info.duration_ms = 60_000;
        assert_eq!(position_ms(&info, Some(t0), later), 6000);
        info.playing = false;
        assert_eq!(position_ms(&info, Some(t0), later), 1000);
        assert_eq!((fraction(30, 60), fraction(90, 60), fraction(5, 0)), (Some(0.5), Some(1.0), None));
    }
}
