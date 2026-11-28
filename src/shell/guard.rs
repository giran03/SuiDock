//! Fault containment and crash safety.
//!
//! A panic must not end the dock: `contain` stops it where Windows calls into the app, and
//! `isolate` around smaller parts (one Command Bar provider). Both need unwinding panics, so
//! no profile may set `panic = "abort"`. A panic that gets past a Windows callback still
//! aborts the process.
//!
//! For crashes, three layers make sure the hidden taskbar always comes back: a panic hook and
//! an unhandled-exception filter in this process, a watchdog child that waits on this process,
//! and `recover_stale` on the next launch. Ctrl+Shift+Alt+F12 (dock/mod.rs) is the manual
//! escape hatch.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE};

const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

unsafe extern "system" fn on_exception(_: *const EXCEPTION_POINTERS) -> i32 {
    super::taskbar::restore();
    EXCEPTION_CONTINUE_SEARCH
}

/// This many contained faults within `FAULT_WINDOW` mean something is broken for good (a
/// dock that panics on every frame): closing, which brings the taskbar back, beats staying.
const FAULT_LIMIT: usize = 25;
const FAULT_WINDOW: Duration = Duration::from_secs(60);

thread_local! {
    /// How many `isolate` calls this thread is inside.
    static CONTAINED: Cell<u32> = const { Cell::new(0) };
    static FAULTS: RefCell<VecDeque<Instant>> = const { RefCell::new(VecDeque::new()) };
}

static UI_THREAD: OnceLock<ThreadId> = OnceLock::new();

/// Runs `f`; None when it panicked (the hook has logged where). State that `f` was changing
/// may be half done, so the caller drops whatever cannot be trusted.
pub fn isolate<R>(f: impl FnOnce() -> R) -> Option<R> {
    CONTAINED.with(|c| c.set(c.get() + 1));
    let result = catch_unwind(AssertUnwindSafe(f));
    CONTAINED.with(|c| c.set(c.get() - 1));
    result.ok()
}

/// `isolate` for a whole message or task. Faults that keep coming end the app.
pub fn contain<R>(what: &str, f: impl FnOnce() -> R) -> Option<R> {
    let result = isolate(f);
    if result.is_none() {
        crate::log(&format!("recovered from a fault in {what}"));
        if FAULTS.with(|q| too_many(&mut q.borrow_mut(), Instant::now())) {
            crate::log("closing SuiDock: too many faults in a minute");
            super::taskbar::restore();
            std::process::abort();
        }
    }
    result
}

/// Records a fault at `now`; true when it is one too many.
fn too_many(recent: &mut VecDeque<Instant>, now: Instant) -> bool {
    recent.push_back(now);
    while recent.front().is_some_and(|t| now.duration_since(*t) > FAULT_WINDOW) {
        recent.pop_front();
    }
    recent.len() >= FAULT_LIMIT
}

pub fn install_crash_handlers() {
    let _ = UI_THREAD.set(std::thread::current().id());
    std::panic::set_hook(Box::new(|info| {
        // Only the place and fixed messages: a formatted message can quote typed or copied text.
        let place = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
        let why = info.payload().downcast_ref::<&str>().copied().unwrap_or("details left out");
        crate::log(&format!("panic in {} at {place}: {why}", env!("CARGO_PKG_VERSION")));
        // A contained fault, or one that only ends a worker thread, leaves the dock running,
        // so the taskbar stays hidden.
        let ends_app = CONTAINED.with(Cell::get) == 0 && UI_THREAD.get() == Some(&std::thread::current().id());
        if ends_app {
            super::taskbar::restore();
        }
    }));
    unsafe {
        SetUnhandledExceptionFilter(Some(on_exception));
    }
}

/// Starts `suidock.exe --guard <pid>`. A failure only costs the extra safety layer.
pub fn spawn_watchdog() {
    let Ok(exe) = std::env::current_exe() else { return };
    if let Err(e) = std::process::Command::new(exe).arg("--guard").arg(std::process::id().to_string()).spawn() {
        crate::log(&format!("watchdog not started: {e}"));
    }
}

/// Watchdog body: wait for the dock process to end, then undo a still-hidden taskbar.
/// A clean exit has already restored it and cleared the saved state, so this does nothing.
pub fn watch(pid: u32) {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return };
        WaitForSingleObject(h, INFINITE);
        let _ = CloseHandle(h);
    }
    super::taskbar::recover_stale();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_is_contained_and_the_depth_restored() {
        assert_eq!(isolate(|| 7), Some(7));
        let inner = isolate(|| isolate(|| -> u8 { panic!("expected by this test") }));
        assert_eq!(inner, Some(None));
        assert_eq!(CONTAINED.with(Cell::get), 0);
    }

    #[test]
    fn only_a_burst_of_faults_is_too_many() {
        let start = Instant::now();
        let mut q = VecDeque::new();
        // One every few seconds for an hour never adds up.
        assert!((0..720).all(|i| !too_many(&mut q, start + Duration::from_secs(i * 5))));
        let later = start + Duration::from_secs(7200);
        let tripped: Vec<bool> = (0..FAULT_LIMIT).map(|_| too_many(&mut q, later)).collect();
        assert_eq!(tripped.iter().position(|t| *t), Some(FAULT_LIMIT - 1));
    }
}
