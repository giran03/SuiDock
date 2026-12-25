//! What is due at a certain moment: timers, Pomodoro rounds, reminders. One timer for the
//! whole process, armed for the soonest of them, so nothing polls and nothing depends on a
//! dock being visible: a dock behind a fullscreen app or the lock screen gets no ticks.
//!
//! Each source keeps and saves its own list and answers two questions: when it is next due,
//! and what to do then. Moments are clock time (milliseconds since 1970, UTC), so they hold
//! over sleep and restarts. Call `poke` on the UI thread after a list changed.

use std::cell::Cell;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

struct Source {
    name: &'static str,
    /// The soonest moment something is due, if any. It may be in the past.
    next_due: fn() -> Option<i64>,
    /// Handles everything due at `now` or before, so that `next_due` moves on. Runs with the
    /// app state released.
    fire: fn(i64),
}

const SOURCES: &[Source] = &[
    Source { name: "timers", next_due: crate::widgets::focus::service::next_due, fire: crate::widgets::focus::service::fire },
    Source { name: "calendar reminders", next_due: crate::widgets::reminders::next_due, fire: crate::widgets::reminders::fire },
    Source { name: "todo reminders", next_due: crate::widgets::todos::remind::next_due, fire: crate::widgets::todos::remind::fire },
];

/// Timers do not count time spent asleep and the clock can be set, so the wait is cut into
/// stretches; waking up and a changed clock poke as well.
const LONGEST_WAIT_MS: i64 = 15 * 60 * 1000;
/// Least wait after something fired: a source that cannot move on must not spin.
const AFTER_FIRE_MS: i64 = 250;

thread_local! {
    static TIMER: Cell<usize> = const { Cell::new(0) };
    static QUEUED: Cell<bool> = const { Cell::new(false) };
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Looks at every list again, once the current message has released the app state.
pub fn poke() {
    if !QUEUED.replace(true) {
        crate::app::defer(run);
    }
}

fn run() {
    QUEUED.set(false);
    let now = now_ms();
    let mut fired = false;
    for s in SOURCES {
        if (s.next_due)().is_some_and(|at| at <= now) {
            fired = true;
            crate::shell::guard::contain(s.name, || (s.fire)(now));
        }
    }
    let next = SOURCES.iter().filter_map(|s| (s.next_due)()).min();
    arm(next.map(|at| wait_ms(at, now_ms(), fired)));
}

fn wait_ms(at: i64, now: i64, fired: bool) -> u32 {
    at.saturating_sub(now).clamp(if fired { AFTER_FIRE_MS } else { 10 }, LONGEST_WAIT_MS) as u32
}

fn arm(ms: Option<u32>) {
    unsafe {
        let old = TIMER.replace(0);
        if old != 0 {
            let _ = KillTimer(None, old);
        }
        if let Some(ms) = ms {
            TIMER.set(SetTimer(None, 0, ms, Some(elapsed)));
        }
    }
}

unsafe extern "system" fn elapsed(_: HWND, _: u32, _: usize, _: u32) {
    poke();
    // Held back when an outer message holds the app state; that one runs it.
    crate::app::run_deferred();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_are_bounded_and_never_spin() {
        assert_eq!(wait_ms(5_000, 1_000, false), 4_000);
        assert_eq!(wait_ms(1_000, 5_000, false), 10);
        assert_eq!(wait_ms(1_000, 5_000, true), AFTER_FIRE_MS as u32);
        assert_eq!(wait_ms(i64::MAX, 0, false), LONGEST_WAIT_MS as u32);
    }
}
