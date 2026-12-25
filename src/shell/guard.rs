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
//!
//! The watchdog also starts the dock again after a crash, a few times at most, so that a
//! fault that comes back at once cannot loop.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;
use std::thread::ThreadId;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, WaitForSingleObject, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};

const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

unsafe extern "system" fn on_exception(info: *const EXCEPTION_POINTERS) -> i32 {
    // First: writing the log can fault again when the heap is broken.
    super::taskbar::restore();
    // A native fault runs no panic hook: without this line it would leave no trace.
    if let Some(record) = info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) {
        crate::log(&format!("unhandled exception 0x{:08X} at {:p}", record.ExceptionCode.0, record.ExceptionAddress));
    }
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
    // The restarted dock runs the way this one did.
    let dev = crate::dev_mode().then_some("--dev");
    if let Err(e) = std::process::Command::new(exe).arg("--guard").arg(std::process::id().to_string()).args(dev).spawn() {
        crate::log(&format!("watchdog not started: {e}"));
    }
}

/// Ends the process for a fault it cannot mend in place; the watchdog starts it again.
pub fn restart_after_fault(why: &str) -> ! {
    crate::log(&format!("restarting SuiDock: {why}"));
    super::taskbar::restore();
    std::process::exit(RESTART_EXIT as i32);
}

/// The exit code of `restart_after_fault`.
const RESTART_EXIT: u32 = 0xE000_0001;
/// At most this many restarts within `RESTART_WINDOW_SECS`.
const RESTART_LIMIT: usize = 3;
const RESTART_WINDOW_SECS: u64 = 600;
/// Lets a resetting driver or a restarting shell settle first.
const RESTART_DELAY: Duration = Duration::from_secs(2);

/// Whether a process that ended with `code` crashed. Quitting, Task Manager, `taskkill`
/// (1) and `Stop-Process` (-1) end it on purpose.
fn crashed(code: u32) -> bool {
    const PANIC: u32 = 101;
    const BREAKPOINT: u32 = 0x8000_0003;
    const CTRL_C: u32 = 0xC000_013A;
    matches!(code, PANIC | BREAKPOINT) || (code >= 0xC000_0000 && code != u32::MAX && code != CTRL_C)
}

/// Records a restart at `now` (seconds) if the recent ones leave room for it.
fn may_restart(recent: &mut Vec<u64>, now: u64) -> bool {
    // A time ahead of the clock (it was set back) must not block restarts for good.
    recent.retain(|&t| t <= now && now - t < RESTART_WINDOW_SECS);
    let room = recent.len() < RESTART_LIMIT;
    if room {
        recent.push(now);
    }
    room
}

/// `may_restart` against the history on disk. Without a saved history there is no limit,
/// so a failure to save it refuses.
fn allow_restart() -> bool {
    let dir = crate::config::data_dir();
    let file = dir.join("restarts.json");
    let mut recent: Vec<u64> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if !may_restart(&mut recent, now) {
        return false;
    }
    let saved = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&file, serde_json::to_vec(&recent).unwrap_or_default()));
    saved.is_ok()
}

/// Watchdog body: wait for the dock process to end, undo a still-hidden taskbar, and start
/// the dock again if it crashed. A clean exit has already restored the taskbar and cleared
/// the saved state.
pub fn watch(pid: u32) {
    let code = unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return };
        WaitForSingleObject(h, INFINITE);
        let mut code = 0u32;
        let read = GetExitCodeProcess(h, &mut code);
        let _ = CloseHandle(h);
        read.map(|()| code)
    };
    super::taskbar::recover_stale();
    let Ok(code) = code else { return };
    if !crashed(code) {
        return;
    }
    if !allow_restart() {
        crate::log(&format!("SuiDock ended with code 0x{code:08X}; not restarting it again so soon"));
        return;
    }
    crate::log(&format!("SuiDock ended with code 0x{code:08X}; starting it again"));
    std::thread::sleep(RESTART_DELAY);
    let Ok(exe) = std::env::current_exe() else { return };
    let dev = crate::dev_mode().then_some("--dev");
    if let Err(e) = std::process::Command::new(exe).args(dev).spawn() {
        crate::log(&format!("restart: {e}"));
    }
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
    fn only_crashes_are_restarted() {
        let crashes = [101, 0x8000_0003, 0xC000_0005, 0xC000_00FD, 0xC000_0409, RESTART_EXIT];
        assert!(crashes.into_iter().all(crashed));
        // Quit, taskkill, Stop-Process, Ctrl+C, a debugger's kill.
        assert!(![0, 1, u32::MAX, 0xC000_013A, 0x4001_0004].into_iter().any(crashed));
    }

    #[test]
    fn restarts_stop_before_they_loop() {
        let mut recent = Vec::new();
        assert!((0..RESTART_LIMIT as u64).all(|i| may_restart(&mut recent, 1000 + i)));
        assert!(!may_restart(&mut recent, 1010));
        assert!(may_restart(&mut recent, 1000 + RESTART_WINDOW_SECS + 5));
        // The clock set back.
        assert!(may_restart(&mut vec![9000, 9001, 9002], 100));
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
