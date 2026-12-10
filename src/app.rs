//! Application state on the UI thread. Window procedures borrow it through `with`; work
//! that can re-enter the message loop is queued with `defer` and runs after the borrow ends.

use std::cell::RefCell;
use std::sync::mpsc::Receiver;

use windows::core::Result;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};

use crate::config::{self, Config};
use crate::dock::Dock;
use crate::events::{self, Event};
use crate::render::Gpu;
use crate::shell;

pub struct App {
    pub gpu: Gpu,
    pub cfg: Config,
    /// The primary monitor's dock (owns hotkeys and the event target).
    pub dock: Dock,
    /// Docks on the other monitors (`cfg.all_monitors`).
    pub extra: Vec<Dock>,
    /// Standalone movable/resizable window host (used by Customize).
    pub window: crate::dock::panel::Host,
    /// The card following the pointer while a widget is dragged.
    pub ghost: Option<crate::dock::dnd::Ghost>,
    pub update: crate::update::Status,
    pub rx: Receiver<Event>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static DEFERRED: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
    static GPU_RECOVERY_PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LAST_GPU_RECOVERY: RefCell<Option<std::time::Instant>> = const { RefCell::new(None) };
}

pub fn start(cfg: Config) -> Result<()> {
    let rx = events::init();
    let started = std::time::Instant::now();
    let gpu = Gpu::new(cfg.renderer == crate::config::Renderer::Cpu)?;
    let t_gpu = started.elapsed().as_millis();

    shell::taskbar::hide();
    let dock = Dock::create(&gpu, &cfg, crate::sys::primary_monitor(), true)?;
    let t_dock = started.elapsed().as_millis();
    events::set_target(dock.hwnd);
    let hwnd = dock.hwnd;
    let window = crate::dock::panel::Host::standalone();
    APP.with(|a| *a.borrow_mut() = Some(App { gpu, cfg, dock, extra: Vec::new(), window, ghost: None, update: Default::default(), rx }));
    with(|a| {
        a.dock.register_hotkeys(&a.cfg);
    });
    crate::log(&format!(
        "started in {} ms (gpu {t_gpu}, dock {t_dock}), {:.1} MB private",
        started.elapsed().as_millis(),
        crate::sys::self_usage().0 as f64 / 1_048_576.0
    ));
    crate::dock::request_frame(hwnd);
    Ok(())
}

pub fn shutdown() {
    crate::sensors::activity::flush();
    let clear_clips = APP.with(|a| {
        a.borrow()
            .as_ref()
            .is_some_and(|app| app.cfg.opt::<crate::widgets::clips::ClipsCfg>(crate::widgets::Kind::Clipboard.id()).clear_on_exit)
    });
    if clear_clips {
        shell::clips::clear_unpinned();
    }
    shell::windows::stop();
    shell::hotkeys::stop();
    shell::drop::stop();
    shell::tray::stop();
    shell::clips::stop();
    let app = APP.with(|a| a.borrow_mut().take());
    if let Some(mut app) = app {
        crate::dock::dnd::end_ghost(&mut app);
        app.window.destroy();
        for d in app.extra.iter_mut() {
            d.destroy();
        }
        app.dock.destroy();
    }
    shell::startmenu::restore();
    shell::taskbar::restore();
}

impl App {
    /// Opens, redraws, or closes the standalone window when queued.
    pub fn service_window(&mut self) {
        if !self.window.needs_service() {
            return;
        }
        let (gpu, cfg, dock, win) = (&self.gpu, &self.cfg, &self.dock, &mut self.window);
        dock.with_env(cfg, |env| win.service(gpu, env, &|_| None));
    }

    /// Dispatches a Win32 message for the standalone window.
    pub fn window_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let r = {
            let (gpu, cfg, dock, win) = (&self.gpu, &self.cfg, &self.dock, &mut self.window);
            dock.with_env(cfg, |env| win.handle(gpu, env, msg, wp, lp))
        };
        self.service_window();
        self.dock.service_panel(&self.gpu, &self.cfg);
        r
    }

    /// Forwards a notification to the standalone window.
    pub fn notify_window(&mut self, n: &crate::widgets::Note) {
        let (cfg, dock, win) = (&self.cfg, &self.dock, &mut self.window);
        dock.with_env(cfg, |env| win.notify(n, env));
    }
}

/// Runs `f` with the app state, or returns None when it is already borrowed (re-entrant
/// message) or not created yet.
pub fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| {
        let mut guard = a.try_borrow_mut().ok()?;
        let app = guard.as_mut()?;
        Some(f(app))
    })
}

/// Queues work to run once the current message has released the app state.
pub fn defer(f: impl FnOnce() + 'static) {
    DEFERRED.with(|d| d.borrow_mut().push(Box::new(f)));
}

/// Runs the queued work. Every window procedure calls this on its way out, including one
/// entered while an outer one still holds the app state (hiding a menu sends it messages
/// at once). Such a nested call must leave the queue alone: its work would find the state
/// borrowed and be dropped. The outermost call runs it.
pub fn run_deferred() {
    if APP.with(|a| a.try_borrow_mut().is_err()) {
        return;
    }
    loop {
        let batch: Vec<Box<dyn FnOnce()>> = DEFERRED.with(|d| std::mem::take(&mut *d.borrow_mut()));
        if batch.is_empty() {
            return;
        }
        for f in batch {
            crate::shell::guard::contain("a queued task", f);
        }
    }
}

/// Changes settings, saves them and re-lays the dock out.
pub fn update_config(f: impl FnOnce(&mut Config) + 'static) {
    defer(move || {
        with(|a| {
            f(&mut a.cfg);
            a.cfg = std::mem::take(&mut a.cfg).sanitized();
            crate::update::set_mode(a.cfg.update_mode);
            config::save(&a.cfg);
            a.dock.reconfigure(&a.gpu, &a.cfg);
            a.dock.sync_bar_hotkeys(&a.cfg);
            for d in a.extra.iter_mut() {
                d.reconfigure(&a.gpu, &a.cfg);
            }
            a.window.invalidate();
            a.notify_window(&crate::widgets::Note::Setting);
            a.service_window();
        });
        sync_monitors();
    });
}

/// Creates or removes secondary docks to match the monitors and `cfg.all_monitors`.
/// Call from a deferred context (display changes, settings changes, start-up).
pub fn sync_monitors() {
    with(|a| {
        let wanted: Vec<windows::Win32::Foundation::RECT> = if a.cfg.all_monitors {
            crate::sys::monitor_descs()
                .into_iter()
                .filter(|m| !m.primary && a.cfg.hosts_dock(&m.device))
                .map(|m| m.rect)
                .collect()
        } else {
            Vec::new()
        };
        let mut keep = Vec::new();
        for mut d in std::mem::take(&mut a.extra) {
            if wanted.contains(&d.monitor_rect()) {
                keep.push(d);
            } else {
                d.destroy();
                // It may have been the dock a drag started on.
                crate::dock::dnd::end_ghost(a);
            }
        }
        for m in wanted {
            if keep.iter().any(|d| d.monitor_rect() == m) {
                continue;
            }
            match Dock::create(&a.gpu, &a.cfg, m, false) {
                Ok(mut d) => {
                    d.dirty();
                    keep.push(d);
                }
                Err(e) => crate::log(&format!("secondary dock: {e}")),
            }
        }
        a.extra = keep;
        let multi = !a.extra.is_empty();
        for d in std::iter::once(&mut a.dock).chain(a.extra.iter_mut()) {
            if d.multi != multi {
                d.multi = multi;
                d.dirty();
            }
        }
        shell::taskbar::reassert();
    });
}

/// Asks for a redraw of the dock (any thread).
pub fn redraw() {
    events::wake(crate::dock::WM_APP_FRAME);
}

/// Rebuilds the shared D3D11/Direct2D/DirectComposition device and every window surface after
/// a GPU device loss/reset, coalesced and rate-limited so rapid errors cannot spin-loop.
pub fn recover_gpu() {
    if GPU_RECOVERY_PENDING.get() {
        return;
    }
    if LAST_GPU_RECOVERY.with(|l| l.borrow().is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1))) {
        return;
    }
    GPU_RECOVERY_PENDING.set(true);
    defer(|| {
        GPU_RECOVERY_PENDING.set(false);
        LAST_GPU_RECOVERY.with(|l| *l.borrow_mut() = Some(std::time::Instant::now()));
        crate::render::canvas::clear_bitmaps();
        with(|a| match Gpu::new(a.cfg.renderer == crate::config::Renderer::Cpu) {
            Ok(gpu) => {
                a.gpu = gpu;
                if let Err(e) = a.dock.rebuild_gpu(&a.gpu, &a.cfg) {
                    crate::log(&format!("gpu rebuild primary: {e}"));
                }
                for d in a.extra.iter_mut() {
                    if let Err(e) = d.rebuild_gpu(&a.gpu, &a.cfg) {
                        crate::log(&format!("gpu rebuild extra: {e}"));
                    }
                }
                a.window.drop_gpu_resources();
                a.service_window();
                crate::log("gpu device recovered");
            }
            Err(e) => crate::log(&format!("gpu recovery failed: {e}")),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn queued_work_waits_until_the_app_state_is_free() {
        let ran = Rc::new(std::cell::Cell::new(false));
        let flag = ran.clone();
        defer(move || flag.set(true));
        APP.with(|a| {
            // A message handled while another one holds the state.
            let _held = a.borrow_mut();
            run_deferred();
        });
        assert!(!ran.get(), "ran while the state was borrowed");
        run_deferred();
        assert!(ran.get());
    }
}
