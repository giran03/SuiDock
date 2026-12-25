#![windows_subsystem = "windows"]

mod alerts;
mod anim;
mod app;
mod bar;
mod changelog;
mod config;
mod dock;
mod events;
mod limits;
mod media;
mod pulse_config;
mod render;
mod schedule;
mod sensors;
mod settings_io;
mod shell;
mod store;
mod sys;
mod theme;
mod update;
mod widgets;

use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, TranslateMessage, MSG};

/// SUIDOCK_TRACE set (or toggled from the Dev tab): per-frame and start-up timings go to the log.
pub fn trace() -> bool {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        if std::env::var_os("SUIDOCK_TRACE").is_some() {
            TRACE_ON.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    TRACE_ON.load(std::sync::atomic::Ordering::Relaxed)
}

static TRACE_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_trace(on: bool) {
    let _ = trace();
    TRACE_ON.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// True in debug builds, when `--dev` is passed, or when `SUIDOCK_DEV` is set.
pub fn dev_mode() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(debug_assertions)
            || std::env::var_os("SUIDOCK_DEV").is_some()
            || std::env::args().any(|a| a == "--dev")
    })
}

/// Appends a line to %APPDATA%\SuiDock\suidock.log (there is no console).
pub fn log(msg: &str) {
    use std::io::Write;
    let dir = config::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("suidock.log")) {
        let _ = writeln!(f, "{} [{}] {msg}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), std::process::id());
    }
}

/// Starts a new log once the old one is big; one older file is kept.
fn roll_log() {
    const MAX_LOG: u64 = 1024 * 1024;
    let log = config::data_dir().join("suidock.log");
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > MAX_LOG) {
        let _ = std::fs::rename(&log, log.with_file_name("suidock.old.log"));
    }
}

fn main() {
    // First, so `--restore` and the watchdog also see monitors in physical pixels.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        // Watchdog child: restores the taskbar if the dock process dies without doing so.
        Some("--guard") => {
            if let Some(pid) = args.get(2).and_then(|p| p.parse().ok()) {
                shell::guard::watch(pid);
            }
            return;
        }
        // Used by the dev scripts and the installer: bring the Windows taskbar back and exit.
        Some("--restore") => {
            shell::taskbar::restore();
            return;
        }
        // A restart: take over once the old copy has gone.
        Some("--after") => {
            if let Some(pid) = args.get(2).and_then(|p| p.parse().ok()) {
                sys::wait_for_exit(pid);
                // Its watchdog wakes at the same moment; let that finish first.
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
        _ => {}
    }

    shell::guard::install_crash_handlers();
    if !sys::single_instance() {
        return;
    }
    roll_log();
    // Boost priority during cold-start so GPU/window init wins CPU contention at logon.
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
    }
    // A previous run that died with the taskbar hidden is undone before anything else.
    shell::taskbar::recover_stale();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = OleInitialize(None);
    }
    let result = run();
    shell::taskbar::restore();
    if let Err(e) = result {
        log(&format!("fatal: {e}"));
    }
}

fn run() -> windows::core::Result<()> {
    let cfg = config::load();
    app::start(cfg)?;
    schedule::poke();
    app::run_deferred();
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS);
    }
    if app::with(|a| a.cfg.guard).unwrap_or(false) {
        shell::guard::spawn_watchdog();
    }
    if let Some(mode) = app::with(|a| a.cfg.update_mode) {
        update::start(mode);
    }
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    app::shutdown();
    Ok(())
}
