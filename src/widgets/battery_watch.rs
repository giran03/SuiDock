//! The battery seen by the whole process, not by one dock: the level history and the two
//! alerts. It is driven by the power notifications Windows posts to the primary dock window,
//! which arrive whether or not a dock can be seen. Nothing polls. UI thread only.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HWND;

use super::battery::Opts;
use super::Kind;
use crate::alerts::{self, Action, Alert};
use crate::config::Config;
use crate::sensors::power::{self, Notifications, Power};
use crate::{store, sys};

const FILE: &str = "battery.json";
const SAVE_EVERY: Duration = Duration::from_secs(600);
/// The span the graph covers, seconds.
pub const WINDOW: i64 = 24 * 3600;
/// Far more than a day of one-percent steps.
const MAX_SAMPLES: usize = 512;
/// How far the level must move back before an alert is ready again.
const HYSTERESIS: u8 = 5;
const LOW_KEY: &str = "battery-low";
const CHARGE_KEY: &str = "battery-charge";

/// The level at one moment (seconds since 1970).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    pub t: i64,
    pub pct: u8,
    pub ac: bool,
}

/// Adds `s` when the level or the power source changed, and drops what is too old, keeping
/// one older sample for the graph's left edge. True when something was added.
fn record(samples: &mut Vec<Sample>, s: Sample) -> bool {
    // The clock was set back: what is "later" than now is wrong.
    samples.retain(|x| x.t <= s.t);
    if samples.last().is_some_and(|x| x.pct == s.pct && x.ac == s.ac) {
        return false;
    }
    samples.push(s);
    let old = samples.iter().take_while(|x| x.t < s.t - WINDOW).count();
    let drop = old.saturating_sub(1).max(samples.len().saturating_sub(MAX_SAMPLES));
    samples.drain(..drop);
    true
}

/// Makes a list from disk safe to use.
fn clean(mut samples: Vec<Sample>) -> Vec<Sample> {
    for s in &mut samples {
        s.pct = s.pct.min(100);
    }
    samples.sort_by_key(|s| s.t);
    let extra = samples.len().saturating_sub(MAX_SAMPLES);
    samples.drain(..extra);
    samples
}

/// `n` evenly spaced levels up to `now` (where it is `pct`), from the oldest sample or a
/// day ago, and the seconds they span. None while there is under a minute to show.
pub fn series(samples: &[Sample], now: i64, pct: u8, n: usize) -> Option<(i64, Vec<f32>)> {
    let first = samples.first()?.t;
    let from = first.max(now - WINDOW);
    let span = now - from;
    if span < 60 || n < 2 {
        return None;
    }
    let mut points: Vec<(i64, f32)> = samples.iter().filter(|s| s.t < now).map(|s| (s.t, s.pct as f32)).collect();
    points.push((now, pct as f32));
    let mut i = 0;
    let out = (0..n)
        .map(|k| {
            let t = from + span * k as i64 / (n as i64 - 1);
            while i + 2 < points.len() && points[i + 1].0 <= t {
                i += 1;
            }
            let (a, b) = (points[i], points[(i + 1).min(points.len() - 1)]);
            if b.0 <= a.0 {
                return b.1;
            }
            let f = ((t - a.0) as f32 / (b.0 - a.0) as f32).clamp(0.0, 1.0);
            a.1 + (b.1 - a.1) * f
        })
        .collect();
    Some((span, out))
}

/// Which alerts have had their turn in this discharge or charge cycle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Fired {
    low: bool,
    charge: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Do {
    ShowLow,
    DismissLow,
    ShowCharge,
    DismissCharge,
}

/// What the alerts do at this reading. `low` and `charge` are the chosen levels, None when off.
fn step(f: &mut Fired, pct: u8, ac: bool, low: Option<u8>, charge: Option<u8>) -> Vec<Do> {
    let mut out = Vec::new();
    match low {
        None => {
            f.low = false;
            out.push(Do::DismissLow);
        }
        Some(level) => {
            if pct >= level.saturating_add(HYSTERESIS) {
                f.low = false;
            }
            if ac {
                out.push(Do::DismissLow);
            } else if pct <= level && !f.low {
                f.low = true;
                out.push(Do::ShowLow);
            }
        }
    }
    match charge {
        None => {
            f.charge = false;
            out.push(Do::DismissCharge);
        }
        Some(level) => {
            if pct.saturating_add(HYSTERESIS) <= level {
                f.charge = false;
            }
            if !ac {
                out.push(Do::DismissCharge);
            } else if pct >= level && !f.charge {
                f.charge = true;
                out.push(Do::ShowCharge);
            }
        }
    }
    out
}

#[derive(Default)]
struct Watch {
    /// None until read from disk.
    samples: Option<Vec<Sample>>,
    fired: Fired,
    saved: Option<Instant>,
    unsaved: bool,
    _reg: Option<Notifications>,
}

thread_local! {
    static WATCH: RefCell<Watch> = RefCell::new(Watch::default());
}

/// Asks Windows to tell `hwnd`, the primary dock window, about the battery, so the alerts
/// work with no battery widget on a dock. Windows answers at once with the current values.
pub fn start(hwnd: HWND) {
    let reg = Notifications::register(hwnd);
    WATCH.with(|w| w.borrow_mut()._reg = Some(reg));
}

/// The history so far.
pub fn history() -> Vec<Sample> {
    WATCH.with(|w| w.borrow_mut().samples().clone())
}

impl Watch {
    fn samples(&mut self) -> &mut Vec<Sample> {
        self.samples.get_or_insert_with(|| clean(store::load(FILE)))
    }
}

/// Call on every power notification and settings change. Every dock hears them, so this
/// must do nothing new the second time.
pub fn power_changed(cfg: &Config) {
    let p = power::read();
    // An unknown level would look like a full battery.
    if !p.has_battery || !p.percent_known {
        return;
    }
    let opts: Opts = cfg.opt(Kind::Battery.id());
    let now = chrono::Utc::now().timestamp();
    let acts = WATCH.with(|w| {
        let mut w = w.borrow_mut();
        w.unsaved |= record(w.samples(), Sample { t: now, pct: p.percent, ac: p.ac });
        if w.unsaved && w.saved.is_none_or(|at| at.elapsed() >= SAVE_EVERY) {
            // A failed save is retried no sooner than a good one.
            w.saved = Some(Instant::now());
            w.unsaved = !store::save(FILE, w.samples());
        }
        step(&mut w.fired, p.percent, p.ac, opts.low_level(), opts.charge_level())
    });
    for act in acts {
        match act {
            Do::ShowLow => alerts::show(low_alert(&p)),
            Do::DismissLow => alerts::dismiss(LOW_KEY),
            Do::ShowCharge => alerts::show(charge_alert(&p)),
            Do::DismissCharge => alerts::dismiss(CHARGE_KEY),
        }
    }
}

fn low_alert(p: &Power) -> Alert {
    Alert {
        key: LOW_KEY.into(),
        icon: "battery_full",
        title: "Battery low".into(),
        message: format!("{}% left. Plug in the charger.", p.percent),
        sound: true,
        stays: true,
        actions: vec![Action::new("Energy saver", || sys::open("ms-settings:batterysaver"))],
    }
}

fn charge_alert(p: &Power) -> Alert {
    Alert {
        key: CHARGE_KEY.into(),
        icon: "battery_charging_full",
        title: format!("Battery at {}%", p.percent),
        message: "You can unplug the charger.".into(),
        sound: true,
        stays: true,
        actions: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t: i64, pct: u8) -> Sample {
        Sample { t, pct, ac: false }
    }

    #[test]
    fn history_keeps_changes_only() {
        let mut v = Vec::new();
        assert!(record(&mut v, at(10, 80)));
        assert!(!record(&mut v, at(20, 80)));
        assert!(record(&mut v, Sample { ac: true, ..at(30, 80) }));
        assert!(record(&mut v, at(40, 79)));
        assert_eq!(v.len(), 3);
        // The clock set back drops what is now in the future.
        assert!(record(&mut v, at(15, 70)));
        assert_eq!(v, vec![at(10, 80), at(15, 70)]);
    }

    #[test]
    fn history_is_bounded() {
        let mut v = Vec::new();
        for i in 0..2000i64 {
            record(&mut v, at(i, (i % 2) as u8));
        }
        assert_eq!(v.len(), MAX_SAMPLES);
        assert_eq!(v.last().map(|s| s.t), Some(1999));

        // Older than a day: one is kept for the left edge.
        let mut v = vec![at(0, 90), at(100, 89), at(200, 88)];
        record(&mut v, at(200 + WINDOW + 1, 50));
        assert_eq!(v, vec![at(200, 88), at(200 + WINDOW + 1, 50)]);

        let loaded = clean((0..1000).rev().map(|i| at(i, 200)).collect());
        assert_eq!((loaded.len(), loaded[0].t, loaded[0].pct), (MAX_SAMPLES, 488, 100));
    }

    #[test]
    fn graph_series() {
        assert_eq!(series(&[], 100, 50, 5), None);
        assert_eq!(series(&[at(90, 50)], 100, 50, 5), None);
        let (span, v) = series(&[at(0, 100), at(200, 80)], 400, 80, 5).unwrap();
        assert_eq!(span, 400);
        assert_eq!(v, vec![100.0, 90.0, 80.0, 80.0, 80.0]);
        // Only the last day, starting part way between the two samples around its edge.
        let now = 2 * WINDOW;
        let (span, v) = series(&[at(0, 100), at(now, 0)], now, 0, 3).unwrap();
        assert_eq!(span, WINDOW);
        assert_eq!(v, vec![50.0, 25.0, 0.0]);
    }

    fn run(f: &mut Fired, pct: u8, ac: bool) -> Vec<Do> {
        step(f, pct, ac, Some(15), Some(80)).into_iter().filter(|d| matches!(d, Do::ShowLow | Do::ShowCharge)).collect()
    }

    #[test]
    fn low_alert_fires_once_per_discharge() {
        let mut f = Fired::default();
        assert!(run(&mut f, 16, false).is_empty());
        assert_eq!(run(&mut f, 15, false), vec![Do::ShowLow]);
        assert!(run(&mut f, 14, false).is_empty());
        // Plugging in takes the card away; a short charge does not arm it again.
        assert!(step(&mut f, 14, true, Some(15), None).contains(&Do::DismissLow));
        assert!(run(&mut f, 19, true).is_empty());
        assert!(run(&mut f, 14, false).is_empty());
        assert!(run(&mut f, 20, true).is_empty());
        assert_eq!(run(&mut f, 15, false), vec![Do::ShowLow]);
    }

    #[test]
    fn charge_reminder_fires_once_per_charge() {
        let mut f = Fired::default();
        assert!(run(&mut f, 79, true).is_empty());
        assert_eq!(run(&mut f, 80, true), vec![Do::ShowCharge]);
        assert!(run(&mut f, 81, true).is_empty());
        assert!(step(&mut f, 81, false, None, Some(80)).contains(&Do::DismissCharge));
        assert!(run(&mut f, 80, true).is_empty());
        assert!(run(&mut f, 75, false).is_empty());
        assert_eq!(run(&mut f, 80, true), vec![Do::ShowCharge]);
        // At 100 a trickle to 99 and back stays quiet.
        let mut f = Fired::default();
        assert_eq!(step(&mut f, 100, true, None, Some(100)), vec![Do::DismissLow, Do::ShowCharge]);
        assert_eq!(step(&mut f, 99, true, None, Some(100)), vec![Do::DismissLow]);
        assert_eq!(step(&mut f, 100, true, None, Some(100)), vec![Do::DismissLow]);
    }

    #[test]
    fn alerts_off_stay_off() {
        let mut f = Fired { low: true, charge: true };
        assert_eq!(step(&mut f, 1, false, None, None), vec![Do::DismissLow, Do::DismissCharge]);
        assert_eq!(f, Fired::default());
    }
}
