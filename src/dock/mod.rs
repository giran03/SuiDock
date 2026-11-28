//! The dock window: a full-width appbar on one screen edge holding three zones of widgets
//! (left, center, right) on liquid-glass capsules.

pub(crate) mod customize;
pub mod dnd;
mod fx;
mod layout;
pub mod menu;
pub mod panel;
mod popup;
pub(crate) mod pulse;
pub(crate) mod shape;
mod uia;

use std::time::{Duration, Instant};

use windows::core::{w, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, GetMonitorInfoW, MonitorFromWindow, SetWindowRgn, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, RGN_OR,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED, ABN_STATECHANGE};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::Spring;
use crate::app;
use crate::config::{Config, DockMode, Edge, Profile, Shape, Style};
use crate::pulse_config::{BatteryRule, Capsules, ColorSource, FocusRule, ReactTo, Smoothness};
use crate::events::{self, Event, WM_APP_APPBAR, WM_APP_EVENT, WM_APP_WINEVENT};
use crate::render::{backdrop, canvas, glass, live, Gpu, Pt, Rect, Surface};
use crate::shell::{appbar, gaps, startmenu, taskbar};
use crate::theme::{self, Tokens, C};
use crate::widgets::{self, Btn, Env, Kind, Mods, Note, Widget};

pub const WM_APP_FRAME: u32 = WM_APP + 20;
/// A frame for one dock only (hover and animation). `WM_APP_FRAME` on the primary dock means
/// shared state changed and redraws every dock.
const WM_APP_OWN_FRAME: u32 = WM_APP + 24;
const WM_MOUSELEAVE: u32 = 0x02A3;
const T_TICK: usize = 1;
const T_TOOLTIP: usize = 2;
const T_AUTOHIDE: usize = 3;
const T_FRAME: usize = 4;
const T_LIVE: usize = 5;
const T_WORK_AREA: usize = 6;
const T_START_MENU: usize = 7;
const T_PULSE: usize = 8;
const T_ACTIVITY: usize = 9;
/// How often the music pulse reads the output level while nothing plays, and the soonest
/// it does with the software renderer, which redraws less often. While something plays the
/// look's smoothness sets the pace.
const PULSE_CPU_MS: u32 = 125;
const PULSE_IDLE_MS: u32 = 500;
/// How long a frequency capture stays open after the last sound, so gaps in music do not
/// keep closing and opening it.
const CAPTURE_LINGER: Duration = Duration::from_secs(5);
/// How strong the pulse stays during a focus session set to dim it.
const FOCUS_DIM: f32 = 0.45;
/// Windows places Start again while it opens, so the move is repeated over this long.
const START_RETRY_MS: u32 = 50;
const START_RETRIES: u32 = 12;
/// How long a tucked-away dock stays out after a widget is dropped on it.
const DROP_LINGER_MS: u32 = 1500;
/// First check after a change, once the shell has done its own (late) update.
const WORK_AREA_SOON_MS: u32 = 300;
/// How often the work area is re-checked.
const WORK_AREA_CHECK_MS: u32 = 2000;
const HOTKEY_ESCAPE: i32 = 1;
const HOTKEY_LAUNCHER: i32 = 2;
const HOTKEY_FOCUS: i32 = 3;
/// Win+Ctrl+Alt+1..9 run the Command Bar's first nine pinned items.
const HOTKEY_PIN_FIRST: i32 = 10;
const HOTKEY_PINS: i32 = 9;
/// Shift is held, in a mouse message's wParam.
const MK_SHIFT: usize = 0x0004;
/// Space around the capsules, DIPs.
pub const GAP: f32 = 6.0;
const PAD: f32 = 6.0;
const SPACING: f32 = 2.0;
/// Visible sliver of an auto-hidden dock, physical pixels.
const SLIVER: i32 = 2;
/// Extra backdrop around the window so refraction can look past the edge, physical pixels.
const BACKDROP_MARGIN: i32 = 48;

pub struct Slot {
    pub w: Box<dyn Widget>,
    pub rect: Rect,
    pub visible: bool,
}

/// A widget pressed on the dock, dragged once the pointer has moved far enough.
#[derive(Clone, Copy)]
struct Drag {
    kind: Kind,
    start: Pt,
    active: bool,
}

pub struct Dock {
    pub hwnd: HWND,
    surface: Surface,
    monitor: RECT,
    window: RECT,
    scale: f32,
    zones: [Vec<Slot>; 3],
    capsules: Vec<(Rect, usize)>,
    lift: [Spring; 3],
    params: glass::Params,
    backdrop: Option<backdrop::Backdrop>,
    backdrop_lum: Option<f32>,
    backdrop_dark: bool,
    live: Option<live::LiveCapture>,
    live_backoff: live::LiveBackoff,
    live_excluded: bool,
    /// Period of the running capture timer, ms.
    live_timer: Option<u32>,
    session_locked: bool,
    active_profile: Profile,
    tokens: Tokens,
    hover: Option<(usize, usize)>,
    hover_pt: Option<Pt>,
    drag: Option<Drag>,
    /// The widget holding a press of its own (`Widget::press`).
    pressed: Option<Kind>,
    /// Where a dragged widget would land here.
    preview: Option<dnd::Preview>,
    /// The layout a drag is aimed at, while there is a preview.
    targets: Option<dnd::Targets>,
    /// Springs for a drag, until the dock is still again.
    motion_state: Option<dnd::Motion>,
    fullscreen: bool,
    fullscreen_hwnd: Option<isize>,
    pending_display_change: bool,
    shown: Spring,
    frame_pending: bool,
    own_pending: bool,
    anim_timer: bool,
    /// Power source as of the last capture timer tick.
    on_battery: bool,
    last_frame: Instant,
    last_live_poll: Instant,
    /// When the armed widget tick is due.
    tick_due: Option<Instant>,
    tooltip: popup::Popup,
    backdrop_key: String,
    panel: panel::Host,
    attached: bool,
    pub primary: bool,
    pub multi: bool,
    /// Keyboard focus (Win+Alt+D): the focused slot and the window to give focus back to.
    focus: Option<(usize, usize)>,
    focus_return: Option<HWND>,
    /// Window rectangles (px: left, top, right, bottom) outside which clicks go through; None
    /// while the window is whole.
    region: Option<Vec<[i32; 4]>>,
    /// `Config::minimal` as of the last placement.
    minimal: bool,
    /// How far out each capsule of a minimal dock is (0 = its line), by the capsule's zone.
    reveal: [Spring; 3],
    /// The capsule of a minimal dock the pointer brought out.
    reveal_zone: Option<usize>,
    /// The Start window being kept at this dock's button, and the retries left.
    start_menu: Option<(isize, u32)>,
    /// Edge and monitor this dock is registered on as the shell's auto-hide bar.
    autohide: Option<(Edge, RECT)>,
    msg_taskbar_created: u32,
    msg_shellhook: u32,
    /// Windows "Animation effects"; off = springs snap to their targets.
    motion: bool,
    /// Optional animations (`Config::effects`).
    fx: fx::DockFx,
    /// The output level meter and its timer's period, while the music pulse is on.
    meter: crate::sensors::audio::Meter,
    pulse_timer: Option<u32>,
    /// When the pulse last looked at the sound, and last heard any.
    pulse_at: Option<Instant>,
    pulse_heard: Option<Instant>,
    /// Holds the audio capture open, only for a reaction that needs frequencies.
    listener: Option<crate::sensors::spectrum::Listener>,
    /// Background screen time handle & clipboard handle (primary dock only).
    bg_activity: Option<crate::sensors::activity::Handle>,
    bg_clips: Option<crate::shell::clips::Handle>,
    /// The software renderer shades the glass: pace timers for it.
    cpu: bool,
    pub frames: u64,
    pub frame_ms: f32,
}

/// Coalesces redraw requests into one frame per message-loop turn.
pub fn request_frame(hwnd: HWND) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_APP_FRAME, WPARAM(0), LPARAM(0));
    }
}

/// The horizontal window spans (px) that take clicks: each capsule plus room for its hover
/// lift and shadow, which the window region would otherwise clip. None when nothing would be
/// left, so an empty dock stays clickable.
fn click_spans(capsules: &[Rect], scale: f32, width: i32) -> Option<Vec<(i32, i32)>> {
    let spans: Vec<(i32, i32)> = capsules
        .iter()
        .filter(|r| r.w > 0.0)
        .map(|r| {
            let room = (GAP + shape::FLARE + 4.0).max(24.0) + r.w * 0.06;
            ((((r.x - room) * scale).floor() as i32).max(0), (((r.right() + room) * scale).ceil() as i32).min(width))
        })
        .filter(|(a, b)| a < b)
        .collect();
    (!spans.is_empty()).then_some(spans)
}

/// Whether the widget tick armed for `armed` has to be set again to be there by `wanted`.
/// Widgets mostly ask for a fixed interval from now, on every frame: setting the timer
/// each time would put the tick off for as long as frames keep coming.
fn rearm_tick(armed: Option<Instant>, wanted: Instant) -> bool {
    armed.is_none_or(|at| wanted + Duration::from_millis(20) < at)
}

/// Whether the pulse lights the capsule of `zone`. `centre` is the capsule holding the
/// centre widgets and `playing` the one with Now Playing; without one, that setting
/// lights the centre.
fn lights(which: Capsules, zone: usize, centre: usize, playing: Option<usize>) -> bool {
    match which {
        Capsules::All => true,
        Capsules::Centre => zone == centre,
        Capsules::NowPlaying => zone == playing.unwrap_or(centre),
    }
}

/// Inset from the screen edge, px: the frosted mip levels blend a few pixels together.
const EDGE_INSET: i32 = 4;

/// The part of a capture of `capture` that lies on `monitor`, in texture coordinates.
fn valid_uv(capture: RECT, monitor: RECT) -> [f32; 4] {
    let (w, h) = ((capture.right - capture.left).max(1) as f32, (capture.bottom - capture.top).max(1) as f32);
    let edge = |on: bool| if on { EDGE_INSET } else { 0 };
    let left = (monitor.left - capture.left).max(0) + edge(capture.left < monitor.left);
    let top = (monitor.top - capture.top).max(0) + edge(capture.top < monitor.top);
    let right = capture.right.min(monitor.right) - capture.left - edge(capture.right > monitor.right);
    let bottom = capture.bottom.min(monitor.bottom) - capture.top - edge(capture.bottom > monitor.bottom);
    [left as f32 / w, top as f32 / h, right as f32 / w, bottom as f32 / h]
}

fn monitor_of(hwnd: Option<HWND>) -> RECT {
    match hwnd {
        Some(h) => unsafe {
            let m = MonitorFromWindow(h, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(m, &mut mi);
            mi.rcMonitor
        },
        None => crate::sys::primary_monitor(),
    }
}

impl Dock {
    pub fn create(gpu: &Gpu, cfg: &Config, monitor: RECT, primary: bool) -> Result<Dock> {
        let class = w!("SuiDock.Dock");
        let t0 = Instant::now();
        let mark = |s: &str| {
            if crate::trace() {
                crate::log(&format!("create {s}: {} ms", t0.elapsed().as_millis()));
            }
        };
        unsafe {
            let inst = GetModuleHandleW(None)?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class,
                w!("SuiDock"),
                WS_POPUP,
                monitor.left,
                monitor.bottom - 64,
                monitor.right - monitor.left,
                64,
                None,
                None,
                Some(inst.into()),
                None,
            )?;
            mark("window");
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let surface = Surface::new(gpu, hwnd, (monitor.right - monitor.left) as u32, 64, dpi)?;
            mark("surface");
            let tooltip = popup::Popup::create(gpu)?;
            mark("tooltip");
            let mut dock = Dock {
                hwnd,
                surface,
                monitor,
                window: RECT::default(),
                scale: dpi / 96.0,
                zones: [Vec::new(), Vec::new(), Vec::new()],
                capsules: Vec::new(),
                lift: [Spring::new(1.0, 0.3, 0.8); 3],
                params: glass::Params::default(),
                backdrop: None,
                backdrop_lum: None,
                backdrop_dark: true,
                live: None,
                live_backoff: live::LiveBackoff::default(),
                live_excluded: false,
                live_timer: None,
                session_locked: pulse::away::locked(),
                active_profile: cfg.profile,
                tokens: theme::DARK,
                hover: None,
                hover_pt: None,
                drag: None,
                pressed: None,
                preview: None,
                targets: None,
                motion_state: None,
                fullscreen: false,
                fullscreen_hwnd: None,
                pending_display_change: false,
                shown: Spring::new(1.0, 0.32, 1.0),
                frame_pending: false,
                own_pending: false,
                anim_timer: false,
                on_battery: false,
                last_frame: Instant::now(),
                last_live_poll: Instant::now() - Duration::from_secs(10),
                tick_due: None,
                tooltip,
                backdrop_key: String::new(),
                panel: panel::Host::default(),
                attached: false,
                primary,
                multi: false,
                focus: None,
                focus_return: None,
                autohide: None,
                region: None,
                minimal: cfg.minimal,
                reveal: [Spring::new(0.0, 0.32, 1.0); 3],
                reveal_zone: None,
                start_menu: None,
                msg_taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                msg_shellhook: RegisterWindowMessageW(w!("SHELLHOOK")),
                motion: crate::sys::animations_enabled(),
                fx: fx::DockFx::default(),
                meter: Default::default(),
                pulse_timer: None,
                pulse_at: None,
                pulse_heard: None,
                listener: None,
                bg_activity: None,
                bg_clips: None,
                cpu: gpu.warp,
                frames: 0,
                frame_ms: 0.0,
            };
            if cfg.effects.startup_cascade && dock.motion {
                dock.fx.cascade.arm();
            }
            dock.active_profile = dock.effective_profile(cfg);
            dock.build_widgets(cfg);
            dock.sync_background(cfg);
            mark("widgets");
            appbar::register(hwnd);
            let _ = RegisterShellHookWindow(hwnd);
            let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
            mark("hooks");
            dock.place(gpu, cfg);
            mark("place");
            dock.load_backdrop();
            dock.sync_live(gpu, cfg);
            let _ = ShowWindow(hwnd, SW_SHOWNA);
            dock.sync_fullscreen(gpu, cfg, None);
            Ok(dock)
        }
    }

    /// Global hotkeys live on the primary dock only: escape hatch, Command Bar, keyboard focus.
    pub fn register_hotkeys(&self, cfg: &Config) {
        unsafe {
            let h = Some(self.hwnd);
            let _ = RegisterHotKey(h, HOTKEY_ESCAPE, MOD_CONTROL | MOD_SHIFT | MOD_ALT | MOD_NOREPEAT, VK_F12.0 as u32);
            let _ = RegisterHotKey(h, HOTKEY_FOCUS, MOD_WIN | MOD_ALT | MOD_NOREPEAT, u32::from(b'D'));
        }
        self.sync_bar_hotkeys(cfg);
    }

    /// (Re)registers the Command Bar hotkey and the pinned-item hotkeys from its settings.
    /// Returns the chord in use, None when it is off or taken by another app.
    pub fn sync_bar_hotkeys(&self, cfg: &Config) -> Option<crate::bar::opts::Hotkey> {
        use crate::bar::opts::{Hotkey, Opts};
        let o = Opts::read(cfg);
        let h = Some(self.hwnd);
        let space = VK_SPACE.0 as u32;
        let chord = |k: Hotkey| match k {
            Hotkey::WinAltSpace => Some(MOD_WIN | MOD_ALT),
            Hotkey::CtrlAltSpace => Some(MOD_CONTROL | MOD_ALT),
            Hotkey::AltSpace => Some(MOD_ALT),
            Hotkey::Off => None,
        };
        let mut active = None;
        unsafe {
            let _ = UnregisterHotKey(h, HOTKEY_LAUNCHER);
            if let Some(m) = chord(o.hotkey) {
                if RegisterHotKey(h, HOTKEY_LAUNCHER, m | MOD_NOREPEAT, space).is_ok() {
                    active = Some(o.hotkey);
                } else if o.hotkey == Hotkey::WinAltSpace && RegisterHotKey(h, HOTKEY_LAUNCHER, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, space).is_ok() {
                    // Win+Alt+Space is free on Windows 10/11; Ctrl+Alt+Space when something owns it.
                    active = Some(Hotkey::CtrlAltSpace);
                }
            }
            for i in 0..HOTKEY_PINS {
                let _ = UnregisterHotKey(h, HOTKEY_PIN_FIRST + i);
                if o.pin_hotkeys {
                    let _ = RegisterHotKey(h, HOTKEY_PIN_FIRST + i, MOD_WIN | MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, u32::from(b'1') + i as u32);
                }
            }
        }
        if active.is_none() && o.hotkey != Hotkey::Off {
            crate::log("command bar hotkey: taken by another app");
        }
        crate::bar::set_active_hotkey(active);
        active
    }

    /// Runs once the app state exists: widgets register their notifications.
    pub fn attach(&mut self, _gpu: &Gpu, cfg: &Config) {
        if self.attached {
            return;
        }
        self.attached = true;
        self.fx.cascade.begin(Instant::now());
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let trace = crate::trace();
        for z in self.zones.iter_mut() {
            for s in z.iter_mut() {
                let t0 = trace.then(Instant::now);
                s.w.attach(&env);
                if let Some(t0) = t0 {
                    crate::log(&format!("attach {}: {} ms", s.w.kind().id(), t0.elapsed().as_millis()));
                }
            }
        }
        self.dirty();
    }

    pub fn destroy(&mut self) {
        // No one would be told when this monitor's fullscreen app leaves.
        if self.fullscreen {
            pulse::away::set_fullscreen((self.monitor.left, self.monitor.top), false);
            crate::shell::tray::set_fullscreen_hint(pulse::away::any_fullscreen());
        }
        if self.live_excluded {
            live::set_exclude_capture(self.hwnd, false);
            self.live_excluded = false;
        }
        uia::remove_snapshot(self.hwnd);
        unsafe {
            if self.live_timer.take().is_some() {
                let _ = KillTimer(Some(self.hwnd), T_LIVE);
            }
            if self.pulse_timer.take().is_some() {
                let _ = KillTimer(Some(self.hwnd), T_PULSE);
            }
            if self.bg_activity.take().is_some() {
                let _ = KillTimer(Some(self.hwnd), T_ACTIVITY);
            }
            self.bg_clips = None;
            for id in [HOTKEY_ESCAPE, HOTKEY_LAUNCHER, HOTKEY_FOCUS].into_iter().chain(HOTKEY_PIN_FIRST..HOTKEY_PIN_FIRST + HOTKEY_PINS) {
                let _ = UnregisterHotKey(Some(self.hwnd), id);
            }
            let _ = DeregisterShellHookWindow(self.hwnd);
        }
        appbar::remove(self.hwnd);
        appbar::unclaim(self.monitor);
        gaps::remove(self.hwnd);
        self.tooltip.destroy();
        self.panel.destroy();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    fn effective_profile(&self, cfg: &Config) -> Profile {
        if cfg.auto_profile_fullscreen && self.fullscreen {
            Profile::Gaming
        } else if cfg.auto_profile_battery && crate::sensors::power::battery_saver() {
            Profile::Minimal
        } else {
            cfg.profile
        }
    }

    fn sync_profile(&mut self, cfg: &Config) {
        let want = self.effective_profile(cfg);
        if want == self.active_profile {
            return;
        }
        self.active_profile = want;
        let before: Vec<Kind> = self.zones.iter().flatten().map(|s| s.w.kind()).collect();
        self.build_widgets(cfg);
        self.sync_background(cfg);
        if self.attached {
            let t = self.tokens;
            let env = self.env(&t, cfg);
            for z in self.zones.iter_mut() {
                for s in z.iter_mut() {
                    if !before.contains(&s.w.kind()) {
                        s.w.attach(&env);
                    }
                }
            }
        }
        self.dirty();
    }

    fn sync_background(&mut self, cfg: &Config) {
        if !self.primary {
            return;
        }
        if cfg.background_screen_time {
            if self.bg_activity.is_none() {
                self.bg_activity = Some(crate::sensors::activity::acquire());
            }
            self.arm_activity_timer();
        } else {
            self.bg_activity = None;
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_ACTIVITY);
            }
        }
        if cfg.background_clipboard {
            let persist = cfg.opt::<crate::widgets::clips::ClipsCfg>(Kind::Clipboard.id()).persist;
            if self.bg_clips.is_none() {
                self.bg_clips = Some(crate::shell::clips::acquire(persist));
            } else {
                crate::shell::clips::set_persist(persist);
            }
        } else {
            self.bg_clips = None;
        }
    }

    fn arm_activity_timer(&self) {
        use chrono::Timelike;
        let now = chrono::Local::now();
        let ms = crate::widgets::clock::ms_to_boundary(now.second(), now.timestamp_subsec_millis(), false).max(16);
        unsafe {
            let _ = SetCoalescableTimer(Some(self.hwnd), T_ACTIVITY, ms, None, 1000);
        }
    }

    fn build_widgets(&mut self, cfg: &Config) {
        // Keep existing widget instances (and their state) when only the order changed.
        let mut old: Vec<Slot> = self.zones.iter_mut().flat_map(std::mem::take).collect();
        let minimal: [Vec<String>; 3] = [vec!["start".into()], vec!["apps".into()], vec!["clock".into(), "show_desktop".into()]];
        let profile_zones = self.active_profile.zones();
        let zones: [&Vec<String>; 3] = if !self.primary && cfg.secondary_minimal {
            [&minimal[0], &minimal[1], &minimal[2]]
        } else if let Some(pz) = &profile_zones {
            [&pz[0], &pz[1], &pz[2]]
        } else {
            [&cfg.left, &cfg.center, &cfg.right]
        };
        for (zi, ids) in zones.into_iter().enumerate() {
            for id in ids {
                let Some(kind) = Kind::from_id(id) else { continue };
                let slot = match old.iter().position(|s| s.w.kind() == kind) {
                    Some(i) => old.remove(i),
                    None => Slot { w: widgets::create(kind), rect: Rect::default(), visible: true },
                };
                self.zones[zi].push(slot);
            }
        }
    }

    pub fn reconfigure(&mut self, gpu: &Gpu, cfg: &Config) {
        self.active_profile = self.effective_profile(cfg);
        let before: Vec<Kind> = self.zones.iter().flatten().map(|s| s.w.kind()).collect();
        self.build_widgets(cfg);
        self.sync_background(cfg);
        if self.attached {
            let t = self.tokens;
            let env = self.env(&t, cfg);
            for z in self.zones.iter_mut() {
                for s in z.iter_mut() {
                    if !before.contains(&s.w.kind()) {
                        s.w.attach(&env);
                    }
                }
            }
        }
        self.hover = None;
        if let Some(k) = self.panel.open_kind() {
            if !self.kinds().contains(&k) {
                let t = self.tokens;
                let env = self.env(&t, cfg);
                self.panel.close(&env);
            }
        }
        // The menu and customize window read settings live; redraw them in place.
        self.panel.invalidate();
        self.place(gpu, cfg);
        self.notify_all(&Note::Setting, cfg);
        self.load_backdrop();
        self.sync_live(gpu, cfg);
        self.dirty();
    }

    /// Rebuilds all GPU surfaces after a device loss/reset.
    pub fn rebuild_gpu(&mut self, gpu: &Gpu, cfg: &Config) -> Result<()> {
        self.live = None;
        if self.live_excluded {
            live::set_exclude_capture(self.hwnd, false);
            self.live_excluded = false;
        }
        self.backdrop = None;
        self.panel.drop_gpu_resources();
        let w = (self.window.right - self.window.left).max(1) as u32;
        let h = (self.window.bottom - self.window.top).max(1) as u32;
        self.surface = Surface::new(gpu, self.hwnd, w, h, self.scale * 96.0)?;
        self.tooltip.rebuild_surface(gpu)?;
        self.cpu = gpu.warp;
        if !self.fullscreen {
            self.load_backdrop();
            self.sync_live(gpu, cfg);
            self.dirty();
        }
        Ok(())
    }

    fn env<'a>(&self, t: &'a Tokens, cfg: &'a Config) -> Env<'a> {
        Env {
            t,
            cfg,
            now: chrono::Local::now(),
            hwnd: self.hwnd,
            scale: self.scale,
            bar: cfg.bar_height(),
            icon: cfg.icon_size(),
            edge: cfg.edge,
            monitor: self.monitor,
            window: self.window,
            primary: self.primary,
            multi: self.multi,
        }
    }

    pub fn with_env<R>(&self, cfg: &Config, f: impl FnOnce(&Env) -> R) -> R {
        let t = self.tokens;
        let env = self.env(&t, cfg);
        f(&env)
    }

    /// Height of the dock window in physical pixels.
    fn thickness(&self, cfg: &Config) -> i32 {
        (shape::thickness(cfg) * self.scale).round() as i32
    }

    /// Positions the window on its edge, reserving the space (or auto-hiding).
    fn place(&mut self, gpu: &Gpu, cfg: &Config) {
        self.monitor = monitor_of(Some(self.hwnd));
        self.scale = unsafe { GetDpiForWindow(self.hwnd).max(96) as f32 / 96.0 };
        let h = self.thickness(cfg);
        let mut rc = self.monitor;
        if let Some((edge, monitor)) = self.autohide.take() {
            appbar::set_autohide(self.hwnd, edge, monitor, false);
        }
        self.minimal = cfg.minimal;
        // A minimal dock reserves nothing and stays on its edge, whatever the mode.
        let mode = if cfg.minimal { DockMode::AutoHide } else { cfg.mode };
        match mode {
            DockMode::Reserved if cfg.overlap_windows => {
                appbar::release(self.hwnd, cfg.edge, self.monitor);
                appbar::unclaim(self.monitor);
                appbar::place(&mut rc, cfg.edge, h);
                self.shown.snap(1.0);
            }
            DockMode::Reserved => {
                rc = appbar::reserve(self.hwnd, cfg.edge, self.monitor, h);
                appbar::claim(cfg.edge, self.monitor, h);
                self.watch_work_area(WORK_AREA_SOON_MS);
                self.shown.snap(1.0);
            }
            DockMode::AutoHide => {
                appbar::release(self.hwnd, cfg.edge, self.monitor);
                appbar::unclaim(self.monitor);
                // The shell's auto-hide slot is for bars that slide off screen.
                if cfg.slides() {
                    if appbar::set_autohide(self.hwnd, cfg.edge, self.monitor, true) {
                        self.autohide = Some((cfg.edge, self.monitor));
                    } else {
                        crate::log("another auto-hide bar owns this edge");
                    }
                }
                appbar::place(&mut rc, cfg.edge, h);
                // Leaving the dock normally starts the countdown, but the pointer may never
                // have been on it (switched on from the menu, or at start-up).
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), T_AUTOHIDE, 500, None);
                }
            }
            DockMode::Floating => {
                appbar::release(self.hwnd, cfg.edge, self.monitor);
                appbar::unclaim(self.monitor);
                appbar::place(&mut rc, cfg.edge, h);
                let inset = (10.0 * self.scale).round() as i32;
                match cfg.edge {
                    Edge::Bottom => {
                        rc.top -= inset;
                        rc.bottom -= inset;
                    }
                    Edge::Top => {
                        rc.top += inset;
                        rc.bottom += inset;
                    }
                }
                self.shown.snap(1.0);
            }
        }
        if self.primary {
            self.watch_work_area(WORK_AREA_SOON_MS);
        }
        self.window = rc;
        self.move_window(cfg);
        let w = (rc.right - rc.left).max(1) as u32;
        if let Err(e) = self.surface.resize(gpu, w, h as u32, self.scale * 96.0) {
            crate::log(&format!("resize: {e}"));
            if crate::render::is_device_lost(&e) {
                app::recover_gpu();
            }
        }
        let t = self.tokens;
        self.relayout(&t, cfg);
        if self.live.is_some() {
            self.live = None;
            self.sync_live(gpu, cfg);
        }
    }

    /// Cuts the empty space between capsules out of the window so clicks there reach what is
    /// underneath (`shell::gaps` keeps right-click working). The window stays whole while a
    /// widget is dragged across it and while an auto-hiding dock is out. A minimal dock keeps
    /// the columns of the capsules that are out and the lines of the others.
    fn update_region(&mut self, cfg: &Config, flowing: bool) {
        let width = self.window.right - self.window.left;
        let height = self.window.bottom - self.window.top;
        let dragging = self.dragging();
        let whole = cfg.retracts() || dragging || self.motion_state.is_some() || flowing;
        let rects: Vec<Rect> = self.capsules.iter().map(|c| c.0).collect();
        let spans = if whole { None } else { click_spans(&rects, self.scale, width) };
        match &spans {
            Some(spans) => gaps::set(self.hwnd, self.window, spans),
            None => gaps::remove(self.hwnd),
        }
        let next = if cfg.minimal && !dragging {
            let out = self.reveal.map(|s| s.target > 0.0 || s.value > 0.001);
            let parts = shape::minimal_region(&self.capsules, out, width as f32 / self.scale, height as f32 / self.scale, cfg.edge, cfg.effective_shape());
            let px = |v: f32| (v * self.scale).round() as i32;
            Some(parts.iter().map(|r| [px(r.x), px(r.y), px(r.right()), px(r.bottom())]).collect())
        } else {
            spans.map(|v| v.into_iter().map(|(a, b)| [a, 0, b, height]).collect())
        };
        if next == self.region {
            return;
        }
        unsafe {
            let region = next.as_ref().map(|rects: &Vec<[i32; 4]>| {
                let all = CreateRectRgn(0, 0, 0, 0);
                for &[l, t, r, b] in rects {
                    let one = CreateRectRgn(l, t, r, b);
                    CombineRgn(Some(all), Some(all), Some(one), RGN_OR);
                    let _ = DeleteObject(one.into());
                }
                all
            });
            // On success the system owns the region.
            if SetWindowRgn(self.hwnd, region, true) == 0 {
                if let Some(r) = region {
                    let _ = DeleteObject(r.into());
                }
                return;
            }
        }
        self.region = next;
    }

    /// (Re)arms the work-area check.
    fn watch_work_area(&self, ms: u32) {
        unsafe {
            let _ = SetCoalescableTimer(Some(self.hwnd), T_WORK_AREA, ms, None, ms / 10);
        }
    }

    /// Re-applies the reserved band if the shell or another program changed the work area.
    fn check_work_area(&self, cfg: &Config) {
        if self.fullscreen {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_WORK_AREA);
            }
            return;
        }
        // A monitor change is on its way to `place` when the rectangles differ.
        let reserving = cfg.reserves() && monitor_of(Some(self.hwnd)) == self.monitor;
        if reserving {
            appbar::claim(cfg.edge, self.monitor, self.thickness(cfg));
        }
        // The primary dock also watches Explorer's hidden bars, on every monitor.
        if self.primary {
            appbar::free_taskbar_bands();
        }
        if reserving || self.primary {
            self.watch_work_area(WORK_AREA_CHECK_MS);
        } else {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_WORK_AREA);
            }
        }
    }

    /// Applies the auto-hide slide offset.
    fn move_window(&mut self, cfg: &Config) {
        if self.fullscreen {
            return;
        }
        let rc = self.window;
        let h = rc.bottom - rc.top;
        let hidden_off = h - SLIVER;
        let shown = if cfg.slides() { self.shown.value } else { 1.0 };
        let off = ((1.0 - shown) * hidden_off as f32).round() as i32;
        let y = match cfg.edge {
            Edge::Bottom => rc.top + off,
            Edge::Top => rc.top - off,
        };
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), rc.left, y, rc.right - rc.left, h, SWP_NOACTIVATE);
        }
    }

    fn relayout(&mut self, t: &Tokens, cfg: &Config) {
        let env = self.env(t, cfg);
        let width = (self.window.right - self.window.left) as f32 / self.scale;
        let g = theme::resolve_glass(cfg.style, t.dark, Some(t.accent), &cfg.glass);
        let floating = cfg.mode == DockMode::Floating;
        let focusing = cfg.focus_mode && crate::widgets::focus::is_focusing();
        let edit = self.preview.map(|p| p.edit);
        let laid = layout::layout(&mut self.zones, &env, width, g.capsules, floating, focusing, edit);
        self.capsules = laid.capsules;
        let gap = laid.gap;
        let targets = self.preview.as_mut().map(|p| {
            p.fits = gap.is_some();
            dnd::Targets::read(&self.zones, gap.map(|r| (p.edit.gap.zone, r)))
        });
        self.targets = targets;

        let mut items = Vec::new();
        for (zi, z) in self.zones.iter().enumerate() {
            for (i, s) in z.iter().enumerate() {
                if !s.visible {
                    continue;
                }
                let (l, top) = env.to_screen(Pt { x: s.rect.x, y: s.rect.y });
                let (rr, bot) = env.to_screen(Pt { x: s.rect.right(), y: s.rect.bottom() });
                items.push(uia::UiaItem {
                    zone: zi,
                    idx: i,
                    name: s.w.kind().name().to_string(),
                    screen_rect: RECT { left: l, top, right: rr, bottom: bot },
                    center_dip: Pt { x: s.rect.cx(), y: s.rect.cy() },
                });
            }
        }
        uia::update_snapshot(self.hwnd, self.window, items, self.focus);
    }

    fn capture_rect(&self) -> RECT {
        let mut r = self.window;
        r.left -= BACKDROP_MARGIN;
        r.top -= BACKDROP_MARGIN;
        r.right += BACKDROP_MARGIN;
        r.bottom += BACKDROP_MARGIN;
        r
    }

    /// Starts or stops listening for the music pulse. Called wherever live glass is
    /// synced, which covers every change of settings, fullscreen and session lock.
    fn sync_pulse(&mut self, cfg: &Config) {
        let wanted_here = cfg.pulse.monitors == crate::pulse_config::Monitors::All || self.primary;
        let want = cfg.effects.music_pulse && wanted_here && self.motion && !self.fullscreen && !self.session_locked;
        if !want {
            self.listener = None;
            if self.pulse_timer.take().is_some() {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_PULSE);
                }
                self.fx.pulse = Default::default();
                self.meter = Default::default();
                (self.pulse_at, self.pulse_heard) = (None, None);
                self.dirty_own();
            }
        } else {
            if !cfg.pulse.reaction.captures() {
                self.listener = None;
            }
            if self.pulse_timer.is_none() {
                self.set_pulse_timer(PULSE_IDLE_MS);
            }
        }
    }

    fn set_pulse_timer(&mut self, ms: u32) {
        if self.pulse_timer != Some(ms) {
            self.pulse_timer = Some(ms);
            unsafe {
                // Windows may group these wake-ups with others.
                let _ = SetCoalescableTimer(Some(self.hwnd), T_PULSE, ms, None, ms / 8);
            }
        }
    }

    fn on_pulse(&mut self, cfg: &Config) {
        // A tick already on its way when the pulse was stopped starts nothing.
        if self.pulse_timer.is_none() {
            return;
        }
        let set = &cfg.pulse;
        let on_battery = set.on_battery != BatteryRule::Same && !crate::sensors::power::read().ac;
        let now = Instant::now();
        // How many 33 ms steps of falling light have passed.
        let ticks = self.pulse_at.replace(now).map_or(1.0, |at| now.duration_since(at).as_secs_f32() / 0.033);
        // A dock that is out of the way has no rims to light; a minimal dock still shows its edge lines.
        let tucked = !cfg.minimal && cfg.slides() && self.shown.target < 1.0;
        let held = (set.on_battery == BatteryRule::Off && on_battery)
            || (set.in_focus == FocusRule::Off && crate::widgets::focus::is_focusing());
        if tucked || held {
            let was_lit = !self.fx.pulse.silent();
            self.fx.pulse = Default::default();
            self.listener = None;
            self.set_pulse_timer(PULSE_IDLE_MS);
            if was_lit && !tucked {
                self.dirty_own();
            }
            return;
        }
        let minimal_only = cfg.minimal && self.reveal_zone.is_none();
        let minimal_look;
        let active_look = if minimal_only {
            minimal_look = crate::pulse_config::Builtin::Minimal.look();
            &minimal_look
        } else {
            &set.look
        };
        let hears = set.react_to == ReactTo::AnySound || pulse::color::with_now(|n| n.playing());
        let mut heard = pulse::Heard::default();
        if hears {
            heard.peaks = if active_look.stereo { self.meter.sides(&cfg.pulse_output) } else { [self.meter.peak(&cfg.pulse_output); 2] };
            if heard.peaks[0].max(heard.peaks[1]) > 0.004 {
                self.pulse_heard = Some(now);
            }
        }
        // Audio is captured only for a reaction that needs it, and not through silence.
        let sounding = hears && self.pulse_heard.is_some_and(|at| now.duration_since(at) < CAPTURE_LINGER);
        if set.reaction.captures() && sounding {
            heard.spectrum = self.listener.get_or_insert_with(Default::default).read(&cfg.pulse_output);
        } else {
            self.listener = None;
        }
        let sources = pulse::color::Sources {
            accent: self.tokens.accent,
            system: (active_look.color == ColorSource::System).then(crate::sys::system_accent).flatten(),
            app: (active_look.color == ColorSource::ActiveApp).then(|| self.zones.iter().flatten().find_map(|s| s.w.accent_hint())).flatten(),
        };
        let played = self.fx.pulse.played();
        let colors = pulse::color::with_now(|playing| pulse::color::resolve(active_look, sources, playing, played, now));
        let changed = self.fx.pulse.feed(heard, set.reaction, active_look, colors, ticks, now);
        let mut pace = active_look.smoothness.interval_ms();
        if set.on_battery == BatteryRule::Saver && on_battery {
            pace = pace.max(Smoothness::Saver.interval_ms());
        }
        if self.cpu {
            pace = pace.max(PULSE_CPU_MS);
        }
        self.set_pulse_timer(if self.fx.pulse.silent() { PULSE_IDLE_MS } else { pace });
        if changed {
            self.dirty_own();
        }
    }

    fn sync_live(&mut self, gpu: &Gpu, cfg: &Config) {
        self.sync_pulse(cfg);
        let live_on = match cfg.effective_live_mode() {
            crate::config::LiveMode::Off => false,
            crate::config::LiveMode::Always => true,
            crate::config::LiveMode::Auto => cfg.mode != DockMode::Reserved || cfg.minimal,
        };
        let want = !gpu.warp
            && live_on
            && !self.fullscreen
            && !self.session_locked
            && cfg.style == Style::LiquidGlass;
        if want {
            let now = Instant::now();
            if self.live.is_none() && self.live_backoff.ready(now) {
                // The dock must leave the capture before it starts, or it refracts itself.
                if !self.live_excluded {
                    live::set_exclude_capture(self.hwnd, true);
                    self.live_excluded = true;
                }
                let cap = self.capture_rect();
                if let Some(c) = live::LiveCapture::new(gpu, self.monitor, cap, BACKDROP_MARGIN, BACKDROP_MARGIN) {
                    self.live = Some(c);
                    self.live_backoff.reset();
                    self.surface.invalidate_glass();
                } else {
                    crate::log("live glass: screen capture unavailable, using the wallpaper for now");
                    self.live_backoff.record_failure(now);
                }
            }
            // Without a capture the dock stays visible in screenshots.
            if self.live.is_none() && self.live_excluded {
                live::set_exclude_capture(self.hwnd, false);
                self.live_excluded = false;
            }
            self.set_live_timer(Some(live::poll_ms(!crate::sensors::power::read().ac, cfg.live_fps)));
        } else {
            if self.live.take().is_some() {
                self.surface.invalidate_glass();
            }
            if self.live_excluded {
                live::set_exclude_capture(self.hwnd, false);
                self.live_excluded = false;
            }
            self.set_live_timer(None);
        }
    }

    fn set_live_timer(&mut self, period: Option<u32>) {
        if period == self.live_timer {
            return;
        }
        unsafe {
            match period {
                Some(ms) => {
                    let _ = SetTimer(Some(self.hwnd), T_LIVE, ms, None);
                }
                None => {
                    let _ = KillTimer(Some(self.hwnd), T_LIVE);
                }
            }
        }
        self.live_timer = period;
    }

    fn load_backdrop(&mut self) {
        let r = self.capture_rect();
        let key = format!("{},{},{},{}", r.left, r.top, r.right, r.bottom);
        self.backdrop_key = key.clone();
        std::thread::spawn(move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            }
            let pixels = backdrop::query(r).and_then(|wall| backdrop::wallpaper(r, wall));
            events::post(Event::Wallpaper { monitor: key, pixels });
        });
    }

    fn set_backdrop(&mut self, gpu: &Gpu, px: Option<crate::render::image::Pixels>) {
        let Some(px) = px else { return };
        self.backdrop_lum = Some(px.luminance());
        match backdrop::Backdrop::from_pixels(&gpu.d3d, &gpu.ctx, &px, BACKDROP_MARGIN, BACKDROP_MARGIN) {
            Ok(b) => {
                self.backdrop = Some(b);
                self.surface.invalidate_glass();
            }
            Err(e) => crate::log(&format!("backdrop upload: {e}")),
        }
    }

    fn resolve_tokens(&mut self, cfg: &Config) {
        let accent = match cfg.accent.as_str() {
            "" => None,
            "system" => crate::sys::system_accent(),
            hex => theme::parse_hex(hex),
        };
        let lum = self.backdrop_lum.map(|l| {
            self.backdrop_dark = theme::backdrop_is_dark(l, self.backdrop_dark);
            if self.backdrop_dark { 0.0 } else { 1.0 }
        });
        self.tokens = theme::resolve(cfg.style, cfg.theme, crate::sys::system_dark(), accent, lum);
        theme::apply_dock_text(&mut self.tokens, cfg.adaptive_contrast, &cfg.dock_text_color);
    }

    pub fn dirty(&mut self) {
        if !self.frame_pending {
            self.frame_pending = true;
            request_frame(self.hwnd);
        }
    }

    /// Asks for a redraw of this dock alone, for changes the other docks do not show.
    fn dirty_own(&mut self) {
        if !self.frame_pending && !self.own_pending {
            self.own_pending = true;
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_APP_OWN_FRAME, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Takes the newest desktop frame, if live glass is on. True when the glass must be redrawn.
    fn poll_live(&mut self, gpu: &Gpu, on_battery: bool) -> bool {
        let cap_rect = self.capture_rect();
        let Some(cap) = self.live.as_mut() else { return false };
        match cap.poll(gpu, cap_rect, on_battery) {
            live::Poll::Unchanged => return false,
            live::Poll::Updated => {}
            live::Poll::Lost => {
                self.live = None;
                self.live_backoff.record_failure(Instant::now());
            }
        }
        self.surface.invalidate_glass();
        true
    }

    /// Draws a new live backdrop at once. It must not go through `dirty()`: the primary
    /// dock's frame message also redraws every other dock (shared state), so its live
    /// picture changing would repaint all of them.
    fn live_frame(&mut self, gpu: &Gpu, cfg: &Config) {
        // A frame already on the way picks the new picture up.
        if !self.frame_pending && !self.own_pending && !self.fullscreen {
            self.render(gpu, cfg);
        }
    }

    fn render(&mut self, gpu: &Gpu, cfg: &Config) {
        self.own_pending = false;
        self.frame_pending = false;
        if self.anim_timer {
            self.anim_timer = false;
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_FRAME);
            }
        }
        let started = Instant::now();
        let dt = started.duration_since(self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = started;
        let mut moving = false;
        let mut anim_by: Vec<&'static str> = Vec::new();
        for (i, s) in self.lift.iter_mut().enumerate() {
            let hovered = self.hover.map(|h| h.0) == Some(i);
            s.set(if hovered { 1.12 } else { 1.0 });
            if self.motion {
                moving |= s.step(dt);
            } else {
                s.snap(s.target);
            }
        }
        if !self.motion && self.shown.value != self.shown.target {
            self.shown.snap(self.shown.target);
            self.move_window(cfg);
        }
        if cfg.retracts() && self.shown.step(dt) {
            moving = true;
            self.move_window(cfg);
        }
        self.resolve_tokens(cfg);
        let t = self.tokens;
        self.relayout(&t, cfg);
        let effects = cfg.effects;
        // Capsules flow to a changed layout. A drag has its own motion, and a minimal
        // dock's capsules already morph.
        let (mut flowing, mut melt) = (false, 0.0);
        if effects.droplet && self.motion && !cfg.minimal && self.motion_state.is_none() && !self.dragging() {
            let (shift, going, strength) = self.fx.droplet.apply(&mut self.capsules, dt);
            (flowing, melt) = (going, strength);
            for (zi, z) in self.zones.iter_mut().enumerate() {
                let dx = shift[shape::group(&self.capsules, zi)];
                if dx != 0.0 {
                    for s in z.iter_mut() {
                        s.rect.x += dx;
                    }
                }
            }
            moving |= flowing;
        } else {
            self.fx.droplet.reset();
        }
        // While a drag is on, widgets, capsules and the skeleton glide to the new layout.
        let mut skeleton = None;
        let mut gliding = false;
        if let Some(m) = self.motion_state.as_mut() {
            let gap = self.targets.as_ref().and_then(|t| t.gap).map(|g| g.1);
            let (sk, still_going) = m.apply(&mut self.zones, &mut self.capsules, gap, dt, self.motion);
            skeleton = sk.zip(self.preview.map(|p| p.edit.skip));
            gliding = still_going;
            moving |= gliding;
        }
        let landing: Option<(Kind, f32)> = self.motion_state.as_ref().and_then(|m| {
            self.zones.iter().flatten().find_map(|s| m.landing(s.w.kind()).map(|v| (s.w.kind(), v.clamp(0.0, 1.0))))
        });
        if cfg.minimal {
            // Dragging and keyboard focus change which capsules are out, too.
            self.sync_reveal();
            for s in self.reveal.iter_mut() {
                if self.motion {
                    moving |= s.step(dt);
                } else {
                    s.snap(s.target);
                }
            }
        }

        let mut g = theme::resolve_glass(cfg.style, t.dark, Some(t.accent), &cfg.glass);
        let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
        if remote || !crate::sys::transparency_enabled() {
            g.solid = true;
            if !matches!(cfg.style, crate::config::Style::Black | crate::config::Style::White | crate::config::Style::Midnight) {
                g.tint = t.surface_solid;
            }
        }
        if cfg.focus_mode && crate::widgets::focus::is_focusing() {
            g.tint = C {
                r: g.tint.r * 0.45 + t.accent.r * 0.55,
                g: g.tint.g * 0.45 + t.accent.g * 0.55,
                b: g.tint.b * 0.45 + t.accent.b * 0.55,
                a: g.tint.a.max(0.16),
            };
        }
        let hint = effects.accent_bleed.then(|| self.zones.iter().flatten().find_map(|s| s.w.accent_hint())).flatten();
        self.fx.bleed.aim(hint);
        moving |= self.fx.bleed.step(dt, self.motion && effects.accent_bleed);
        if !g.solid {
            g.tint = self.fx.bleed.apply(g.tint);
        }
        // Refresh live glass at most at `live_fps` so click/hover renders never force extra
        // synchronous GPU->CPU readback stalls.
        if self.live.is_some()
            && self.last_live_poll.elapsed() >= Duration::from_millis(live::poll_ms(self.on_battery, cfg.live_fps) as u64)
        {
            self.last_live_poll = Instant::now();
            self.poll_live(gpu, self.on_battery);
        }
        // How far out each capsule is, by zone: 0 is a minimal dock's line, 1 the whole capsule.
        let open: [f32; 3] = if cfg.minimal { self.reveal.map(|s| s.value.clamp(0.0, 1.0)) } else { [1.0; 3] };
        let shaped = cfg.effective_shape();
        let width = (self.window.right - self.window.left) as f32 / self.scale;
        let height = (self.window.bottom - self.window.top) as f32 / self.scale;
        self.params.set_style(&g, self.scale, cfg.light_angle);
        // The shadow has to end inside the room around the capsules, or the window cuts it.
        self.params.shadow_reach = shape::shadow_reach(self.scale);
        // Neighbouring capsules reach for each other while they flow.
        self.params.smooth_k += (28.0 * self.scale - self.params.smooth_k).max(0.0) * melt;
        self.params.prism = if effects.prism_hover { 1.0 } else { 0.0 };
        let now = Instant::now();
        let radius = cfg.bar_height() * 0.9 * self.scale;
        self.params.press = match self.fx.dip.step(now) {
            Some((at, strength)) => {
                moving = true;
                [at.x * self.scale, at.y * self.scale, radius, strength]
            }
            None => [0.0; 4],
        };
        self.params.clear_shapes();
        let s = self.scale;
        // A minimal dock's lines are the same glass in the same shape, only thin; the shader
        // fits its optics to them.
        let end = shape::LINE_H / 2.0;
        // A dock without capsules still shows the line that brings it back.
        let empty = (cfg.minimal && self.capsules.is_empty())
            .then(|| (shape::lines(&[], width, height, cfg.edge, shaped)[0], 1));
        for (r, zone) in self.capsules.iter().chain(empty.as_ref()) {
            let open = if empty.is_some() { 0.0 } else { open[*zone] };
            let mut radius = r.h * 0.42;
            let mut glass = shape::glass_rect(*r, radius, shaped, cfg.edge, width);
            if open < 0.999 {
                let line = if empty.is_some() { *r } else { shape::line(*r, height, cfg.edge, shaped) };
                glass = shape::morph(shape::glass_rect(line, end, shaped, cfg.edge, width), glass, open);
                radius = end + (radius - end) * open;
            }
            let g = glass;
            let lift_scale = cfg.glass.hover_lift.unwrap_or(1.0);
            let lift = 1.0 + (self.lift[*zone].value - 1.0) * lift_scale;
            let px = shape::pixel_rect(g, s);
            self.params.push_shape(px.x, px.y, px.w, px.h, radius * s, lift);
            if shaped == Shape::Docked {
                let flare = shape::LINE_FLARE + (shape::FLARE - shape::LINE_FLARE) * open;
                self.params.flare_last(flare * s, cfg.edge == Edge::Top);
            }
        }
        let bd = self.live.as_ref().filter(|l| l.filled).map(|l| &l.backdrop).or(self.backdrop.as_ref()).unwrap_or(&gpu.blank);
        self.params.valid = match self.live.as_ref().filter(|l| l.filled) {
            Some(l) => valid_uv(self.capture_rect(), l.monitor),
            None => [0.0, 0.0, 1.0, 1.0],
        };
        // Inlined rather than `self.env`, which would borrow the whole dock.
        let env = Env {
            t: &t,
            cfg,
            now: chrono::Local::now(),
            hwnd: self.hwnd,
            scale: self.scale,
            bar: cfg.bar_height(),
            icon: cfg.icon_size(),
            edge: cfg.edge,
            monitor: self.monitor,
            window: self.window,
            primary: self.primary,
            multi: self.multi,
        };
        // The sliding hover pill goes behind whatever is under the pointer.
        let pill_target = match (effects.sliding_pill, self.hover, self.hover_pt) {
            (true, Some((z, i)), Some(pt)) if !self.dragging() => self.zones[z]
                .get(i)
                .filter(|s| s.visible)
                .and_then(|s| s.w.hover_rect(pt, s.rect, &env))
                .map(|r| (shape::group(&self.capsules, z), r)),
            _ => None,
        };
        self.fx.pill.aim(pill_target);
        moving |= self.fx.pill.step(dt, self.motion);
        moving |= self.fx.squash.step(dt);
        let arriving = self.zones.iter().flatten().filter(|s| s.visible).count();
        moving |= self.fx.cascade.step(arriving, now);
        let mut cv = self.surface.begin(gpu, Some((&self.params, bd)));
        // Thin inner line so solid styles keep an edge (Sui: 1px low-alpha borders).
        // Docked shoulders have only the glass rim: a rounded rectangle would cut across them.
        if g.solid && shaped != Shape::Docked {
            for (r, _) in self.capsules.iter().filter(|c| open[c.1] >= 0.999) {
                let radius = r.h * 0.42;
                let full = shape::glass_rect(*r, radius, shaped, cfg.edge, width);
                cv.stroke_rrect(full.inset(0.5, 0.5), radius, t.line, 1.0);
            }
        }
        // A soft light behind the icons, following the pointer along its capsule.
        if let Some(pt) = self.hover_pt.filter(|_| effects.spotlight) {
            let under = self.capsules.iter().find(|(r, zone)| pt.x >= r.x && pt.x < r.right() && open[*zone] >= 0.999);
            if let Some((r, _)) = under {
                cv.glow(r.inset(1.0, 2.0), r.h * 0.4, Pt { x: pt.x, y: r.cy() }, r.h * 1.3, t.accent.a(0.24));
            }
        }
        // The capsules light up with the music.
        if let Some(frame) = self.fx.pulse.frame() {
            let dim = if cfg.pulse.in_focus == FocusRule::Dimmed && crate::widgets::focus::is_focusing() { FOCUS_DIM } else { 1.0 };
            let playing = self
                .zones
                .iter()
                .enumerate()
                .find(|(_, z)| z.iter().any(|slot| slot.visible && slot.w.kind() == Kind::NowPlaying))
                .map(|(z, _)| shape::group(&self.capsules, z));
            let centre = shape::group(&self.capsules, 1);
            let minimal_look = crate::pulse_config::Builtin::Minimal.look();
            for (r, zone) in &self.capsules {
                if lights(cfg.pulse.capsules, *zone, centre, playing) {
                    let z_open = open[*zone];
                    let (rect, look) = if z_open < 0.999 {
                        let line = shape::line(*r, height, cfg.edge, shaped);
                        (shape::morph(line, *r, z_open), &minimal_look)
                    } else {
                        (*r, &cfg.pulse.look)
                    };
                    let at = pulse::Where { rect, shape: shaped, edge: cfg.edge, window: (width, height), scale: s };
                    pulse::draw(&cv, &at, look, &frame, dim);
                }
            }
        }
        if let Some((r, alpha)) = self.fx.pill.shown() {
            cv.fill_rrect(r.inset(1.0, 4.0), theme::RADIUS_MD, t.surface3.a(alpha));
        }
        cv.set_text_shadow(crate::render::canvas::TextShadow::from_config(&cfg.text_shadow));
        let mut arrived = 0;
        for (zi, z) in self.zones.iter().enumerate() {
            // Widgets fade in over the last part of the way out, and cost nothing before it.
            let fade = ((open[shape::group(&self.capsules, zi)] - 0.6) / 0.4).clamp(0.0, 1.0);
            if fade <= 0.0 {
                continue;
            }
            cv.push_opacity(fade);
            for (i, slot) in z.iter().enumerate() {
                if !slot.visible {
                    continue;
                }
                // A dropped widget fades and settles into its place.
                let settle = landing.filter(|l| l.0 == slot.w.kind()).map(|l| l.1);
                let mut r = slot.rect;
                if let Some(v) = settle {
                    cv.push_opacity(v);
                    r.y += (1.0 - v) * if cfg.edge == Edge::Bottom { -8.0 } else { 8.0 };
                }
                // At startup each rises from the screen edge in turn.
                let rise = self.fx.cascade.progress(arrived, now);
                arrived += 1;
                if let Some(v) = rise {
                    cv.push_opacity(v);
                    r.y += (1.0 - v) * if cfg.edge == Edge::Bottom { 10.0 } else { -10.0 };
                }
                if !effects.sliding_pill && self.hover == Some((zi, i)) && slot.w.hover_pill() {
                    cv.fill_rrect(slot.rect.inset(1.0, 4.0), theme::RADIUS_MD, t.surface3);
                }
                let squash = self.fx.squash.scale(slot.w.kind()).map(|k| cv.push_transform(Pt { x: r.cx(), y: r.cy() }, 0.0, k, k));
                slot.w.draw(&mut cv, r, &env);
                if let Some(old) = squash {
                    cv.pop_transform(old);
                }
                if rise.is_some() {
                    cv.pop_opacity();
                }
                if settle.is_some() {
                    cv.pop_opacity();
                }
                if self.focus == Some((zi, i)) {
                    cv.stroke_rrect(slot.rect.inset(1.0, 3.0), theme::RADIUS_MD, t.accent, 2.0);
                }
                if slot.w.animating() {
                    moving = true;
                    anim_by.push(slot.w.kind().id());
                }
            }
            cv.pop_opacity();
        }
        if let Some((sk, kind)) = skeleton {
            dnd::draw_skeleton(&mut cv, sk, kind, &env);
        }
        drop(cv);
        // Still again with no drag over the dock: the springs are no longer needed. This
        // frame already shows the final layout.
        if !gliding && self.preview.is_none() {
            self.motion_state = None;
        }
        self.update_region(cfg, flowing);
        if let Err(e) = self.surface.end(gpu) {
            if crate::render::is_device_lost(&e) {
                crate::log(&format!("present device lost: {e}; recovering GPU"));
                app::recover_gpu();
            } else {
                crate::log(&format!("present failed: {e}; rebuilding on next start"));
                canvas::clear_bitmaps();
            }
        }
        self.frames += 1;
        if self.frames == 1 {
            let hwnd = self.hwnd;
            let primary = self.primary;
            if primary && crate::trace() {
                crate::log("first frame presented");
            }
            app::defer(move || {
                app::with(|a| {
                    if a.dock.hwnd == hwnd {
                        a.dock.attach(&a.gpu, &a.cfg);
                    } else if let Some(d) = a.extra.iter_mut().find(|d| d.hwnd == hwnd) {
                        d.attach(&a.gpu, &a.cfg);
                    }
                });
            });
            // The bar is on screen; now pay for enumerating windows and reading their AUMIDs.
            app::defer(move || crate::shell::windows::start(hwnd));
            if primary {
                app::defer(|| crate::media::start(String::new()));
                // Docks on the other monitors after the primary bar is on screen.
                app::defer(app::sync_monitors);
            }
        }
        self.frame_ms = started.elapsed().as_secs_f32() * 1000.0;
        if crate::trace() {
            let lifts: Vec<String> = self.lift.iter().map(|l| format!("{:.3}", l.value)).collect();
            crate::log(&format!("frame {} {:.2} ms moving={moving} by={anim_by:?} lift={lifts:?} glass_cached={}", self.frames, self.frame_ms, self.surface.glass_was_cached()));
        }
        if moving && !self.anim_timer {
            // Pace animations with a timer instead of posting back-to-back frame messages:
            // Win32 input messages (clicks, moves, wheel) always preempt WM_TIMER, and
            // `dirty()`/`dirty_own()` can still trigger an immediate frame on interaction.
            self.anim_timer = true;
            let ms = if gpu.warp { 33 } else { 12 };
            unsafe {
                let _ = SetTimer(Some(self.hwnd), T_FRAME, ms, None);
            }
        }
        self.schedule(cfg);
    }

    /// One coalescable timer for the soonest widget tick.
    fn schedule(&mut self, cfg: &Config) {
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let due = self
            .zones
            .iter()
            .flatten()
            .filter(|s| s.visible)
            .filter_map(|s| s.w.tick_ms(&env))
            .min();
        let Some(ms) = due else {
            if self.tick_due.take().is_some() {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_TICK);
                }
            }
            return;
        };
        let ms = ms.max(16);
        let wanted = Instant::now() + Duration::from_millis(u64::from(ms));
        if rearm_tick(self.tick_due, wanted) {
            unsafe {
                let _ = SetCoalescableTimer(Some(self.hwnd), T_TICK, ms, None, (ms / 20).clamp(1, 100));
            }
            self.tick_due = Some(wanted);
        }
    }

    fn notify_all(&mut self, n: &Note, cfg: &Config) -> bool {
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let mut any = false;
        let mut hovered = false;
        for (zi, z) in self.zones.iter_mut().enumerate() {
            for (i, s) in z.iter_mut().enumerate() {
                let changed = s.w.notify(n, &env);
                any |= changed;
                if changed && self.hover == Some((zi, i)) {
                    hovered = true;
                }
            }
        }
        self.panel.notify(n, &env);
        if any {
            self.dirty();
        }
        hovered
    }

    fn hit(&self, p: Pt) -> Option<(usize, usize)> {
        for (zi, z) in self.zones.iter().enumerate() {
            // Nothing to point at on a tucked-away part of a minimal dock.
            if self.minimal && self.reveal[shape::group(&self.capsules, zi)].target < 1.0 {
                continue;
            }
            for (i, s) in z.iter().enumerate() {
                if s.visible && s.rect.contains(p) {
                    return Some((zi, i));
                }
            }
        }
        None
    }

    fn pt(&self, lp: LPARAM) -> Pt {
        let x = (lp.0 & 0xffff) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xffff) as i16 as f32;
        Pt { x: x / self.scale, y: y / self.scale }
    }

    fn mods() -> Mods {
        unsafe {
            Mods {
                shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
                ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
            }
        }
    }

    fn on_move(&mut self, p: Pt, cfg: &Config) {
        unsafe {
            let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut tme);
        }
        if cfg.retracts() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_AUTOHIDE);
            }
            if cfg.minimal {
                self.bring_out(p);
            } else if self.shown.target < 1.0 {
                self.shown.set(1.0);
                self.dirty_own();
            }
        }
        if let Some(d) = self.drag.as_mut() {
            let started = !d.active && (p.x - d.start.x).abs() > 6.0;
            d.active |= started;
            let (active, kind) = (d.active, d.kind);
            if started {
                self.hover = None;
                self.tooltip.hide();
                self.release_press(cfg);
            }
            if active {
                // Redraws only when the place it would land changes; the card just moves.
                let verdict = self.preview_at(kind, p.x, cfg);
                dnd::ghost_for(self.hwnd.0 as isize, kind, verdict);
                return;
            }
        }
        if let Some(kind) = self.pressed {
            if let Some((z, i)) = self
                .zones
                .iter()
                .enumerate()
                .find_map(|(zi, z)| z.iter().position(|s| s.w.kind() == kind).map(|si| (zi, si)))
            {
                let t = self.tokens;
                let env = self.env(&t, cfg);
                let s = &mut self.zones[z][i];
                let redraw = s.w.drag_move(p, s.rect, &env);
                if s.w.dragging() {
                    if self.hover.take().is_some() {
                        self.tooltip.hide();
                    }
                    if redraw {
                        self.dirty_own();
                    }
                    return;
                }
            }
        }
        let h = self.hit(p);
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let mut redraw = false;
        if h != self.hover {
            if let Some((z, i)) = self.hover {
                if let Some(s) = self.zones[z].get_mut(i) {
                    let _ = s.w.hover(None, s.rect, &env);
                }
            }
            self.hover = h;
            redraw = true;
            self.tooltip.hide();
        }
        if let Some((z, i)) = h {
            let s = &mut self.zones[z][i];
            redraw |= s.w.hover(Some(p), s.rect, &env);
        }
        if self.hover_pt.map(|o| (o.x - p.x).abs() + (o.y - p.y).abs() > 2.0).unwrap_or(true) {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), T_TOOLTIP, 550, None);
            }
        }
        // The spotlight follows the pointer; the pill moves when what is under it does.
        redraw |= cfg.effects.spotlight && self.hover_pt != Some(p);
        if cfg.effects.sliding_pill && !redraw {
            let under = h.and_then(|(z, i)| {
                let s = self.zones[z].get(i)?;
                s.w.hover_rect(p, s.rect, &self.env(&t, cfg))
            });
            redraw = under != self.fx.pill.target();
        }
        self.hover_pt = Some(p);
        if redraw {
            self.dirty_own();
        }
    }

    fn on_leave(&mut self, cfg: &Config) {
        let t = self.tokens;
        let env = self.env(&t, cfg);
        if let Some((z, i)) = self.hover.take() {
            if let Some(s) = self.zones[z].get_mut(i) {
                s.w.hover(None, s.rect, &env);
            }
        }
        self.hover_pt = None;
        self.tooltip.hide();
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_TOOLTIP);
        }
        if cfg.retracts() && self.drag.is_none() {
            self.arm_retract();
        }
        self.dirty_own();
    }

    /// A widget is being dragged along this dock, or over it from Customize.
    fn dragging(&self) -> bool {
        self.preview.is_some() || self.drag.is_some_and(|d| d.active)
    }

    /// Brings a tucked-away dock out and keeps it out, for a drag it gets no messages from.
    fn stay_out(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_AUTOHIDE);
        }
        self.shown.set(1.0);
        self.dirty_own();
    }

    /// Forgets a drag along this dock without moving anything.
    fn cancel_drag(&mut self, cfg: &Config) {
        self.release_press(cfg);
        if self.drag.take().is_some_and(|d| d.active) {
            self.clear_preview(cfg);
            app::defer(|| {
                app::with(dnd::end_ghost);
            });
        }
    }

    /// Brings out the capsule of a minimal dock under `p`, tucking away the one before it.
    /// Between capsules, the one that is out stays.
    fn bring_out(&mut self, p: Pt) {
        let at = shape::capsule_at(&self.capsules, p.x);
        if at.is_some() && at != self.reveal_zone {
            self.reveal_zone = at;
            self.sync_reveal();
            self.dirty_own();
        }
    }

    /// A minimal dock's capsule is out under the pointer or the keyboard focus; all of them
    /// are while a widget is dragged between them.
    fn sync_reveal(&mut self) {
        let dragging = self.dragging();
        let focus = self.focus.map(|f| shape::group(&self.capsules, f.0));
        for (zone, s) in self.reveal.iter_mut().enumerate() {
            let out = dragging || self.reveal_zone == Some(zone) || focus == Some(zone);
            s.set(if out { 1.0 } else { 0.0 });
        }
    }

    /// Like `arm_retract`, but leaves time to look at what just changed.
    fn linger(&self) {
        unsafe {
            let _ = SetTimer(Some(self.hwnd), T_AUTOHIDE, DROP_LINGER_MS, None);
        }
    }

    /// Starts the countdown to getting out of the way.
    fn arm_retract(&self) {
        unsafe {
            let _ = SetTimer(Some(self.hwnd), T_AUTOHIDE, 500, None);
        }
    }

    fn show_tooltip(&mut self, gpu: &Gpu, cfg: &Config) {
        let (Some((z, i)), Some(p)) = (self.hover, self.hover_pt) else { return };
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let s = &self.zones[z][i];
        let Some(text) = s.w.tooltip(p, s.rect, &env) else { return };
        let anchor = env.to_screen(Pt { x: p.x.clamp(s.rect.x, s.rect.right()), y: 0.0 });
        let edge_y = match cfg.edge {
            Edge::Bottom => self.window.top,
            Edge::Top => self.window.bottom,
        };
        self.tooltip.show(gpu, &t, &text, anchor.0, edge_y, cfg.edge, self.monitor, self.scale);
    }

    /// Lets go of whatever the left button squashed.
    fn release_press(&mut self, cfg: &Config) {
        let mut redraw = self.fx.squash.up();
        if let Some(kind) = self.pressed.take() {
            let t = self.tokens;
            let env = self.env(&t, cfg);
            if let Some(s) = self.zones.iter_mut().flatten().find(|s| s.w.kind() == kind) {
                redraw |= s.w.press(None, s.rect, &env);
            }
        }
        if redraw {
            self.dirty_own();
        }
    }

    fn on_button_down(&mut self, p: Pt, cfg: &Config) {
        self.tooltip.hide();
        if let Some((z, i)) = self.hit(p) {
            let kind = self.zones[z][i].w.kind();
            let mut redraw = false;
            if self.motion && cfg.effects.liquid_press {
                self.fx.dip.press(p, Instant::now());
                redraw = true;
            }
            let t = self.tokens;
            let env = self.env(&t, cfg);
            let s = &mut self.zones[z][i];
            if s.w.press(Some(p), s.rect, &env) {
                self.pressed = Some(kind);
                redraw = true;
            } else if self.motion && cfg.effects.press_squish && s.w.press_whole() {
                self.fx.squash.down(kind);
                redraw = true;
            }
            if redraw {
                self.dirty_own();
            }
            if kind != Kind::Apps {
                self.drag = Some(Drag { kind, start: p, active: false });
            }
            unsafe {
                SetCapture(self.hwnd);
            }
        }
    }

    fn on_button_up(&mut self, p: Pt, btn: Btn, cfg: &Config) {
        unsafe {
            let _ = ReleaseCapture();
        }
        let widget_dragged = self.pressed.is_some_and(|kind| {
            self.zones.iter().flatten().find(|s| s.w.kind() == kind).is_some_and(|s| s.w.dragging())
        });
        self.release_press(cfg);
        if widget_dragged {
            self.dirty();
            return;
        }
        if let Some(d) = self.drag.take() {
            if d.active {
                self.preview_at(d.kind, p.x, cfg);
                if let Some((kind, gap)) = self.take_drop(cfg) {
                    dnd::commit(kind, gap);
                }
                app::defer(|| {
                    app::with(dnd::end_ghost);
                });
                self.dirty();
                return;
            }
        }
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let hit = self.hit(p);
        let handled = match hit {
            Some((z, i)) => {
                let s = &mut self.zones[z][i];
                s.w.click(p, s.rect, btn, Self::mods(), &env)
            }
            None => false,
        };
        if handled {
            self.dirty();
        } else if btn == Btn::Right {
            let on = hit.map(|(z, i)| self.zones[z][i].w.kind());
            self.show_menu_at(p, on, cfg);
        }
    }

    /// Where Start should come out of this dock; None without a visible Start button.
    fn start_origin(&self, cfg: &Config) -> Option<startmenu::Origin> {
        let (zone, slot) = self
            .zones
            .iter()
            .enumerate()
            .find_map(|(zi, z)| z.iter().find(|s| s.visible && s.w.kind() == Kind::Start).map(|s| (zi, s)))?;
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let x = |dip: f32| env.to_screen(Pt { x: dip, y: 0.0 }).0;
        Some(startmenu::Origin {
            button: (x(slot.rect.x), x(slot.rect.right())),
            zone,
            dock: self.window,
            monitor: self.monitor,
            edge: cfg.edge,
        })
    }

    /// Takes the Start window to this dock and keeps it there while it opens.
    fn adopt_start_menu(&mut self, start: HWND, cfg: &Config) {
        self.tooltip.hide();
        self.start_menu = Some((start.0 as isize, START_RETRIES));
        self.place_start_menu(cfg);
        unsafe {
            let _ = SetTimer(Some(self.hwnd), T_START_MENU, START_RETRY_MS, None);
        }
    }

    fn place_start_menu(&mut self, cfg: &Config) {
        let (Some((start, left)), Some(origin)) = (self.start_menu, self.start_origin(cfg)) else {
            self.stop_start_menu();
            return;
        };
        // Asked past our own tray window, so that Explorer's taskbar answers.
        let edge = crate::shell::tray::direct(taskbar::explorer_edge);
        let windows = startmenu::Windows { taskbar_on_top: edge == Some(Edge::Top), centered: crate::sys::taskbar_centered() };
        if left == 0 || !startmenu::apply(HWND(start as *mut _), origin, windows) {
            self.stop_start_menu();
        } else {
            self.start_menu = Some((start, left - 1));
        }
    }

    fn stop_start_menu(&mut self) {
        self.start_menu = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_START_MENU);
        }
    }

    /// The dock's right-click menu at `p`: the one for widget `on`, or the dock's own. Opened
    /// here (not deferred) so this dock's panel host, monitor and DPI show it.
    fn show_menu_at(&mut self, p: Pt, on: Option<Kind>, cfg: &Config) {
        let zone = self.hit(p).map(|h| h.0).unwrap_or_else(|| layout::zone_at(&self.capsules, p).unwrap_or(2));
        let t = self.tokens;
        let screen = self.env(&t, cfg).to_screen(p);
        let own = on.map(|k| self.widget_menu(k, cfg)).unwrap_or_default();
        menu::show(on, own, zone, screen);
    }

    /// Shift+right-click: the dock's own menu wherever the pointer is, over widgets and apps
    /// too, which never see the click.
    fn on_shift_right_up(&mut self, p: Pt, cfg: &Config) {
        unsafe {
            let _ = ReleaseCapture();
        }
        self.cancel_drag(cfg);
        self.tooltip.hide();
        self.show_menu_at(p, None, cfg);
    }

    fn on_wheel(&mut self, wp: WPARAM, lp: LPARAM, gpu: &Gpu, cfg: &Config) {
        let delta = ((wp.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
        let mut pt = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(self.hwnd, &mut pt);
        }
        let p = Pt { x: pt.x as f32 / self.scale, y: pt.y as f32 / self.scale };
        let t = self.tokens;
        let env = self.env(&t, cfg);
        if let Some((z, i)) = self.hit(p) {
            let s = &mut self.zones[z][i];
            if s.w.wheel(delta, p, s.rect, &env) {
                self.dirty();
                if self.tooltip.is_visible() {
                    self.show_tooltip(gpu, cfg);
                }
            }
        }
    }

    fn enter_fullscreen(&mut self, gpu: &Gpu, cfg: &Config, owner: Option<isize>) {
        self.fullscreen = true;
        self.fullscreen_hwnd = owner;
        pulse::away::set_fullscreen((self.monitor.left, self.monitor.top), true);
        let t = self.tokens;
        let env = self.env(&t, cfg);
        self.panel.close(&env);
        self.tooltip.hide();
        self.cancel_drag(cfg);
        gaps::remove(self.hwnd);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            for id in [T_TICK, T_FRAME, T_TOOLTIP, T_AUTOHIDE, T_WORK_AREA, T_START_MENU] {
                let _ = KillTimer(Some(self.hwnd), id);
            }
        }
        self.tick_due = None;
        self.anim_timer = false;
        self.frame_pending = false;
        self.own_pending = false;
        self.start_menu = None;
        self.sync_profile(cfg);
        self.sync_live(gpu, cfg);
        crate::shell::tray::set_fullscreen_hint(pulse::away::any_fullscreen());
    }

    fn exit_fullscreen(&mut self, gpu: &Gpu, cfg: &Config) {
        self.fullscreen = false;
        self.fullscreen_hwnd = None;
        pulse::away::set_fullscreen((self.monitor.left, self.monitor.top), false);
        crate::shell::tray::set_fullscreen_hint(pulse::away::any_fullscreen());
        if std::mem::take(&mut self.pending_display_change) {
            if self.primary {
                app::defer(app::sync_monitors);
            }
            self.place(gpu, cfg);
            taskbar::reassert();
            self.load_backdrop();
            self.notify_all(&Note::Display, cfg);
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNA);
        }
        self.sync_profile(cfg);
        self.sync_live(gpu, cfg);
        self.move_window(cfg);
        if cfg.reserves() || self.primary {
            self.watch_work_area(WORK_AREA_SOON_MS);
        }
        self.notify_all(&Note::WindowsChanged, cfg);
        self.dirty();
        self.schedule(cfg);
    }

    /// Reconciles `self.fullscreen` with the actual foreground/monitor state, matching
    /// Windows native taskbar behavior across exclusive D3D, borderless games, Alt+Tab,
    /// Start menu over fullscreen, and multi-monitor setups.
    fn sync_fullscreen(&mut self, gpu: &Gpu, cfg: &Config, abn_hint: Option<bool>) {
        let fg = unsafe { GetForegroundWindow() };
        let fg_on_ours = !fg.0.is_null() && monitor_of(Some(fg)) == self.monitor;
        if fg_on_ours {
            let is_full = (abn_hint == Some(true) && !pulse::away::is_shell_or_desktop(fg))
                || pulse::away::is_fullscreen_app(fg, self.monitor, true);
            if is_full {
                let owner = Some(fg.0 as isize);
                if !self.fullscreen {
                    self.enter_fullscreen(gpu, cfg, owner);
                } else {
                    self.fullscreen_hwnd = owner;
                }
            } else if self.fullscreen {
                self.exit_fullscreen(gpu, cfg);
            }
        } else if self.fullscreen {
            let still_full = self
                .fullscreen_hwnd
                .is_some_and(|h| pulse::away::is_fullscreen_app(HWND(h as *mut _), self.monitor, false));
            if !still_full || (self.fullscreen_hwnd.is_none() && abn_hint == Some(false)) {
                self.exit_fullscreen(gpu, cfg);
            }
        }
    }

    fn on_appbar(&mut self, wp: WPARAM, lp: LPARAM, gpu: &Gpu, cfg: &Config) {
        match wp.0 as u32 {
            ABN_FULLSCREENAPP => self.sync_fullscreen(gpu, cfg, Some(lp.0 != 0)),
            // Only the work area is restored here: the dock's rectangle does not depend on other
            // appbars, and a full `place` would rebuild everything on each shell recompute.
            ABN_POSCHANGED => {
                if !self.fullscreen {
                    self.check_work_area(cfg);
                    if cfg.reserves() || self.primary {
                        self.watch_work_area(WORK_AREA_SOON_MS);
                    }
                }
            }
            ABN_STATECHANGE => taskbar::reassert(),
            _ => {}
        }
    }

    fn handle(&mut self, gpu: &Gpu, cfg: &Config, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if msg == self.msg_taskbar_created && msg != 0 {
            taskbar::explorer_restarted();
            appbar::register(self.hwnd);
            self.place(gpu, cfg);
            return Some(LRESULT(0));
        }
        if msg == self.msg_shellhook && msg != 0 {
            let code = wp.0 as u32;
            self.notify_all(&Note::ShellHook { code, hwnd: HWND(lp.0 as *mut _) }, cfg);
            return Some(LRESULT(0));
        }
        match msg {
            WM_APP_FRAME | WM_APP_OWN_FRAME => {
                if (msg == WM_APP_FRAME && !self.frame_pending) || (msg == WM_APP_OWN_FRAME && !self.own_pending) {
                    return Some(LRESULT(0));
                }
                if !self.fullscreen {
                    self.render(gpu, cfg);
                } else {
                    self.frame_pending = false;
                    self.own_pending = false;
                }
                Some(LRESULT(0))
            }
            WM_APP_APPBAR => {
                self.on_appbar(wp, lp, gpu, cfg);
                Some(LRESULT(0))
            }
            WM_TIMER => {
                match wp.0 {
                    T_TICK => {
                        self.tick_due = None;
                        if self.fullscreen {
                            unsafe {
                                let _ = KillTimer(Some(self.hwnd), T_TICK);
                            }
                        } else {
                            self.notify_all(&Note::Tick, cfg);
                            self.schedule(cfg);
                        }
                    }
                    T_FRAME => {
                        self.anim_timer = false;
                        unsafe {
                            let _ = KillTimer(Some(self.hwnd), T_FRAME);
                        }
                        if !self.fullscreen {
                            self.render(gpu, cfg);
                        }
                    }
                    T_TOOLTIP => {
                        unsafe {
                            let _ = KillTimer(Some(self.hwnd), T_TOOLTIP);
                        }
                        if !self.fullscreen && self.drag.is_none() && self.preview.is_none() {
                            self.show_tooltip(gpu, cfg);
                        }
                    }
                    T_AUTOHIDE => {
                        unsafe {
                            let _ = KillTimer(Some(self.hwnd), T_AUTOHIDE);
                        }
                        if !self.fullscreen && cfg.retracts() && self.hover.is_none() && !self.dragging() {
                            // A minimal dock stays out under its own menus and popups.
                            if cfg.minimal && self.panel.is_open() {
                                self.arm_retract();
                            } else {
                                if cfg.minimal {
                                    self.reveal_zone = None;
                                } else {
                                    self.shown.set(0.0);
                                }
                                self.tooltip.hide();
                                self.dirty_own();
                            }
                        }
                    }
                    T_LIVE => {
                        if self.fullscreen {
                            self.set_live_timer(None);
                        } else {
                            self.on_battery = !crate::sensors::power::read().ac;
                            // Follow a power source change.
                            self.set_live_timer(Some(live::poll_ms(self.on_battery, cfg.live_fps)));
                            if self.live.is_none() {
                                self.sync_live(gpu, cfg);
                            } else {
                                self.last_live_poll = Instant::now();
                                if self.poll_live(gpu, self.on_battery) {
                                    self.live_frame(gpu, cfg);
                                }
                            }
                        }
                    }
                    T_PULSE => {
                        if self.fullscreen {
                            self.sync_pulse(cfg);
                        } else {
                            self.on_pulse(cfg);
                        }
                    }
                    T_WORK_AREA => self.check_work_area(cfg),
                    T_START_MENU => self.place_start_menu(cfg),
                    T_ACTIVITY => {
                        if !self.session_locked {
                            crate::sensors::activity::sample(chrono::Local::now());
                        }
                        if cfg.background_screen_time {
                            self.arm_activity_timer();
                        }
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                let p = self.pt(lp);
                self.on_move(p, cfg);
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                self.on_leave(cfg);
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                let p = self.pt(lp);
                if msg == WM_LBUTTONDOWN {
                    self.on_button_down(p, cfg);
                } else {
                    unsafe { SetCapture(self.hwnd) };
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let p = self.pt(lp);
                self.on_button_up(p, Btn::Left, cfg);
                Some(LRESULT(0))
            }
            gaps::WM_APP_GAP_CLICK => {
                let (x, y) = (wp.0 as isize as i32, lp.0 as i32);
                let p = Pt { x: (x - self.window.left) as f32 / self.scale, y: (y - self.window.top) as f32 / self.scale };
                self.on_button_up(p, Btn::Right, cfg);
                Some(LRESULT(0))
            }
            WM_RBUTTONUP => {
                let p = self.pt(lp);
                // The message carries the Shift state: the dock does not have the keyboard.
                // (Shift+F10 does not come through here, so it keeps the widget's menu.)
                if wp.0 & MK_SHIFT != 0 {
                    self.on_shift_right_up(p, cfg);
                } else {
                    self.on_button_up(p, Btn::Right, cfg);
                }
                Some(LRESULT(0))
            }
            WM_MBUTTONUP => {
                let p = self.pt(lp);
                self.on_button_up(p, Btn::Middle, cfg);
                Some(LRESULT(0))
            }
            // Something else took the pointer mid-drag (releasing it ourselves is not seen
            // here: the app state is already borrowed then).
            WM_CAPTURECHANGED => {
                self.cancel_drag(cfg);
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                self.on_wheel(wp, lp, gpu, cfg);
                Some(LRESULT(0))
            }
            WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
            WM_ACTIVATE => {
                appbar::activated(self.hwnd);
                if (wp.0 & 0xffff) as u32 == WA_INACTIVE && self.focus.take().is_some() {
                    self.arm_retract();
                    self.dirty();
                }
                None
            }
            WM_WINDOWPOSCHANGED => {
                appbar::window_pos_changed(self.hwnd);
                None
            }
            WM_POWERBROADCAST => {
                self.sync_profile(cfg);
                self.notify_all(&Note::Power, cfg);
                Some(LRESULT(1))
            }
            WM_SETTINGCHANGE => {
                // SPI_SETDESKWALLPAPER: the wallpaper behind the glass changed.
                if wp.0 as u32 == SPI_SETDESKWALLPAPER.0 {
                    self.load_backdrop();
                }
                // Debounced, so two programs setting it cannot ping-pong tightly.
                if wp.0 as u32 == SPI_SETWORKAREA.0 && (cfg.reserves() || self.primary) {
                    self.watch_work_area(WORK_AREA_SOON_MS);
                }
                self.motion = crate::sys::animations_enabled();
                self.sync_pulse(cfg);
                self.notify_all(&Note::Setting, cfg);
                self.dirty();
                None
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                self.sync_fullscreen(gpu, cfg, None);
                if self.fullscreen {
                    self.pending_display_change = true;
                    return Some(LRESULT(0));
                }
                if self.primary && msg == WM_DISPLAYCHANGE {
                    app::defer(app::sync_monitors);
                }
                self.place(gpu, cfg);
                taskbar::reassert();
                self.load_backdrop();
                self.notify_all(&Note::Display, cfg);
                self.dirty();
                Some(LRESULT(0))
            }
            WM_WTSSESSION_CHANGE => {
                match wp.0 as u32 {
                    7 => self.session_locked = true,  // WTS_SESSION_LOCK
                    8 => self.session_locked = false, // WTS_SESSION_UNLOCK
                    _ => {}
                }
                if matches!(wp.0 as u32, 7 | 8) {
                    pulse::away::set_locked(self.session_locked);
                }
                self.sync_live(gpu, cfg);
                // Unlock: Explorer sometimes re-shows its bar on the way back.
                taskbar::reassert();
                if !self.fullscreen {
                    self.dirty();
                }
                Some(LRESULT(0))
            }
            WM_GETOBJECT => uia::handle_get_object(self.hwnd, wp, lp),
            WM_HOTKEY if wp.0 as i32 == HOTKEY_ESCAPE => {
                crate::log("escape hotkey: restoring the Windows taskbar and quitting");
                taskbar::restore();
                unsafe { PostQuitMessage(0) };
                Some(LRESULT(0))
            }
            WM_HOTKEY if wp.0 as i32 == HOTKEY_LAUNCHER => {
                crate::bar::hotkey(cfg);
                Some(LRESULT(0))
            }
            WM_HOTKEY if (HOTKEY_PIN_FIRST..HOTKEY_PIN_FIRST + HOTKEY_PINS).contains(&(wp.0 as i32)) => {
                crate::bar::run_pin((wp.0 as i32 - HOTKEY_PIN_FIRST) as usize, cfg);
                Some(LRESULT(0))
            }
            WM_HOTKEY if wp.0 as i32 == HOTKEY_FOCUS => {
                self.focus_start();
                Some(LRESULT(0))
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if self.focus.is_some() => {
                self.focus_key(wp.0 as u16, cfg);
                Some(LRESULT(0))
            }
            WM_QUERYENDSESSION => Some(LRESULT(1)),
            WM_ENDSESSION => {
                if wp.0 != 0 {
                    appbar::remove(self.hwnd);
                    taskbar::restore();
                }
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                unsafe { PostQuitMessage(0) };
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    /// Events for docks other than the one that owns the event value.
    pub fn on_event_ref(&mut self, gpu: &Gpu, cfg: &Config, ev: &Event) {
        match ev {
            Event::Wallpaper { monitor, pixels } => {
                if *monitor == self.backdrop_key {
                    self.set_backdrop(gpu, pixels.clone());
                    self.dirty();
                } else if monitor.starts_with("panel:") {
                    self.panel.on_wallpaper(gpu, monitor, pixels.clone());
                    self.dirty();
                }
            }
            other => {
                if self.notify_all(&Note::Event(other), cfg) && self.tooltip.is_visible() {
                    self.show_tooltip(gpu, cfg);
                }
            }
        }
    }

    pub fn on_event(&mut self, gpu: &Gpu, cfg: &Config, ev: Event) {
        match ev {
            Event::Wallpaper { monitor, pixels } => {
                if monitor == self.backdrop_key {
                    self.set_backdrop(gpu, pixels);
                    self.dirty();
                } else if monitor.starts_with("panel:") {
                    self.panel.on_wallpaper(gpu, &monitor, pixels);
                    self.dirty();
                }
            }
            other => {
                if self.notify_all(&Note::Event(&other), cfg) && self.tooltip.is_visible() {
                    self.show_tooltip(gpu, cfg);
                }
            }
        }
    }

    /// Visible slots in reading order (left zone, centre, right).
    fn order(&self) -> Vec<(usize, usize)> {
        let mut v = Vec::new();
        for (zi, z) in self.zones.iter().enumerate() {
            for (i, s) in z.iter().enumerate() {
                if s.visible {
                    v.push((zi, i));
                }
            }
        }
        v
    }

    fn focus_start(&mut self) {
        let first = self.order().first().copied();
        if first.is_none() {
            return;
        }
        unsafe {
            let fg = GetForegroundWindow();
            self.focus_return = (!fg.0.is_null() && fg != self.hwnd).then_some(fg);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
        }
        self.focus = first;
        self.shown.set(1.0);
        if let Some((z, i)) = first {
            uia::notify_focus(self.hwnd, z, i);
        }
        self.tooltip.hide();
        self.dirty();
    }

    pub fn set_uia_focus(&mut self, zone: usize, idx: usize) {
        if self.zones.get(zone).and_then(|z| z.get(idx)).is_some_and(|s| s.visible) {
            self.focus = Some((zone, idx));
            uia::notify_focus(self.hwnd, zone, idx);
            self.dirty();
        }
    }

    pub fn invoke_at(&mut self, p: Pt, btn: Btn, cfg: &Config) {
        // Accessibility tools can invoke a widget that is tucked away.
        if self.minimal {
            self.bring_out(p);
            self.arm_retract();
        }
        self.on_button_up(p, btn, cfg);
    }

    fn focus_end(&mut self) {
        self.focus = None;
        // Ignored by the timer unless the dock retracts.
        self.arm_retract();
        if let Some(h) = self.focus_return.take() {
            unsafe {
                let _ = SetForegroundWindow(h);
            }
        }
        self.dirty();
    }

    /// Arrows move, Enter/Space click, Shift+F10 or the menu key right-click, Esc leaves.
    fn focus_key(&mut self, vk: u16, cfg: &Config) {
        let order = self.order();
        let Some(cur) = self.focus.and_then(|f| order.iter().position(|x| *x == f)) else {
            self.focus_end();
            return;
        };
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let n = order.len();
        match VIRTUAL_KEY(vk) {
            VK_RIGHT | VK_DOWN | VK_TAB if !(vk == VK_TAB.0 && shift) => self.focus = Some(order[(cur + 1) % n]),
            VK_LEFT | VK_UP | VK_TAB => self.focus = Some(order[(cur + n - 1) % n]),
            VK_HOME => self.focus = order.first().copied(),
            VK_END => self.focus = order.last().copied(),
            VK_ESCAPE => return self.focus_end(),
            VK_RETURN | VK_SPACE => {
                let (z, i) = order[cur];
                let r = self.zones[z][i].rect;
                self.on_button_up(Pt { x: r.cx(), y: r.cy() }, Btn::Left, cfg);
            }
            VK_APPS | VK_F10 if vk == VK_APPS.0 || shift => {
                let (z, i) = order[cur];
                let r = self.zones[z][i].rect;
                self.on_button_up(Pt { x: r.cx(), y: r.cy() }, Btn::Right, cfg);
            }
            _ => return,
        }
        if let Some((z, i)) = self.focus {
            uia::notify_focus(self.hwnd, z, i);
        }
        self.dirty();
    }

    /// Opens, closes or redraws the panel as widgets asked during this message.
    pub fn service_panel(&mut self, gpu: &Gpu, cfg: &Config) {
        if !self.panel.needs_service() {
            return;
        }
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let zones = &self.zones;
        let centre = env.anchor(Rect::new(0.0, 0.0, (self.window.right - self.window.left) as f32 / self.scale, 0.0));
        let anchor = |k: Kind| zones.iter().flatten().find(|s| s.visible && s.w.kind() == k).map(|s| env.anchor(s.rect)).or(Some(centre));
        self.panel.service(gpu, &env, &anchor);
    }

    pub fn owns_panel(&self, hwnd: HWND) -> bool {
        self.panel.hwnd() == Some(hwnd)
    }

    /// Messages for the panel window.
    pub fn panel_message(&mut self, gpu: &Gpu, cfg: &Config, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let r = self.panel.handle(gpu, &env, msg, wp, lp);
        self.service_panel(gpu, cfg);
        r
    }

    /// Diagnostics for the menu readout.
    pub fn diagnostics(&self, gpu: &Gpu) -> String {
        let (ws, cpu) = crate::sys::self_usage();
        format!(
            "Frames drawn: {}\nLast frame: {:.2} ms\nPrivate memory: {:.1} MB\nCPU time: {:.2} s\nBackdrop: {}\nRenderer: {}\nWidgets: {}",
            self.frames,
            self.frame_ms,
            ws as f64 / 1_048_576.0,
            cpu,
            if self.live.is_some() {
                "live (T2)"
            } else if self.backdrop.is_some() {
                "wallpaper (T1)"
            } else {
                "solid (T0)"
            },
            if gpu.warp { "CPU (WARP)" } else { "GPU" },
            self.zones.iter().flatten().count()
        )
    }

    pub fn widget_menu(&self, k: Kind, cfg: &Config) -> Vec<widgets::MenuItem> {
        let t = self.tokens;
        let env = self.env(&t, cfg);
        self.zones.iter().flatten().find(|s| s.w.kind() == k).map(|s| s.w.menu(&env)).unwrap_or_default()
    }

    pub fn widget_menu_pick(&mut self, k: Kind, id: u32, cfg: &Config) {
        let t = self.tokens;
        let env = self.env(&t, cfg);
        if let Some(s) = self.zones.iter_mut().flatten().find(|s| s.w.kind() == k) {
            if s.w.menu_pick(id, &env) {
                self.dirty();
            }
        }
    }

    pub fn monitor_rect(&self) -> RECT {
        self.monitor
    }

    pub fn kinds(&self) -> Vec<Kind> {
        self.zones.iter().flatten().map(|s| s.w.kind()).collect()
    }
}

fn dock_message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if msg == WM_APP_EVENT {
        app::with(|a| {
            let evs: Vec<Event> = a.rx.try_iter().collect();
            for ev in evs {
                // One at a time: a fault in handling one must not lose the rest.
                crate::shell::guard::contain("a dock event", || {
                    // What is playing is kept for the pulse whether or not it is on.
                    pulse::color::note_event(&ev);
                    if let Event::Update(ref st) = ev {
                        a.update.receive(st.clone());
                    }
                    // The standalone window (Customize) is not on any dock.
                    a.notify_window(&widgets::Note::Event(&ev));
                    for d in a.extra.iter_mut() {
                        d.on_event_ref(&a.gpu, &a.cfg, &ev);
                    }
                    a.dock.on_event(&a.gpu, &a.cfg, ev);
                });
            }
            a.dock.service_panel(&a.gpu, &a.cfg);
            for d in a.extra.iter_mut() {
                d.service_panel(&a.gpu, &a.cfg);
            }
            a.service_window();
            LRESULT(0)
        })
    } else if msg == startmenu::WM_APP_START_MENU {
        app::with(|a| {
            if !a.cfg.start_at_dock {
                startmenu::restore();
            } else {
                let start = HWND(wp.0 as *mut _);
                // The dock whose button was pressed; for the keyboard, the one on the monitor
                // Windows picked, else the first with a Start button.
                let pressed = startmenu::clicked_dock();
                let monitor = crate::shell::windows::monitor_rect(wp.0 as isize);
                let docks: Vec<&mut Dock> = std::iter::once(&mut a.dock).chain(a.extra.iter_mut()).collect();
                let mut best: Option<(u8, &mut Dock)> = None;
                for d in docks {
                    if d.start_origin(&a.cfg).is_none() {
                        continue;
                    }
                    let rank = if Some(d.hwnd) == pressed { 0 } else if d.monitor == monitor { 1 } else { 2 };
                    if best.as_ref().is_none_or(|b| rank < b.0) {
                        best = Some((rank, d));
                    }
                }
                if let Some((_, d)) = best {
                    d.adopt_start_menu(start, &a.cfg);
                }
            }
            LRESULT(0)
        })
    } else if msg == WM_APP_WINEVENT {
        crate::shell::windows::acknowledge();
        app::with(|a| {
            // Reconcile fullscreen state first so entering/exiting a borderless game or
            // pressing Win over a game matches Windows's native taskbar immediately.
            for d in std::iter::once(&mut a.dock).chain(a.extra.iter_mut()) {
                d.sync_fullscreen(&a.gpu, &a.cfg, None);
                if !d.fullscreen {
                    d.notify_all(&Note::WindowsChanged, &a.cfg);
                    d.service_panel(&a.gpu, &a.cfg);
                }
            }
            if pulse::away::any_fullscreen() {
                a.window.pause_if_hidden();
            }
            LRESULT(0)
        })
    } else {
        app::with(|a| {
            if msg == WM_APP_FRAME && a.dock.hwnd == hwnd {
                // Shared state changed (app::redraw targets the primary dock): redraw all.
                for d in a.extra.iter_mut() {
                    // The primary takes the refresh request; their open popovers redraw too.
                    d.panel.invalidate();
                    d.dirty();
                }
            }
            let r = {
                let gpu = &a.gpu;
                let cfg = &a.cfg;
                let dock = if a.dock.hwnd == hwnd { Some(&mut a.dock) } else { a.extra.iter_mut().find(|d| d.hwnd == hwnd) };
                let dock = dock?;
                let r = dock.handle(gpu, cfg, msg, wp, lp);
                dock.service_panel(gpu, cfg);
                r
            };
            if msg == WM_APP_APPBAR && pulse::away::any_fullscreen() {
                a.window.pause_if_hidden();
            }
            if msg == WM_WTSSESSION_CHANGE && pulse::away::locked() {
                a.window.pause();
            }
            if msg == WM_SETTINGCHANGE {
                a.notify_window(&widgets::Note::Setting);
            } else if msg == WM_DISPLAYCHANGE {
                a.notify_window(&widgets::Note::Display);
            }
            a.service_window();
            r
        })
        .flatten()
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = crate::shell::guard::contain("a dock message", || dock_message(hwnd, msg, wp, lp)).flatten();
    app::run_deferred();
    match r {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    #[test]
    fn capture_samples_stay_on_the_screen() {
        // A top dock on a portrait monitor: the margin hangs over the top, left and right.
        let monitor = RECT { left: -1080, top: -851, right: 0, bottom: 1709 };
        let capture = RECT { left: -1128, top: -899, right: 48, bottom: -739 };
        let [u0, v0, u1, v1] = valid_uv(capture, monitor);
        assert_eq!((u0 * 1176.0).round(), 52.0);
        assert_eq!((v0 * 160.0).round(), 52.0);
        assert_eq!((u1 * 1176.0).round(), 1124.0);
        // The bottom edge is real picture all the way.
        assert_eq!(v1, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pulse_lights_the_capsules_asked_for() {
        let lit = |which, playing| [0, 1, 2].map(|z| super::lights(which, z, 1, playing));
        assert_eq!(lit(super::Capsules::All, None), [true; 3]);
        assert_eq!(lit(super::Capsules::Centre, Some(2)), [false, true, false]);
        assert_eq!(lit(super::Capsules::NowPlaying, Some(2)), [false, false, true]);
        assert_eq!(lit(super::Capsules::NowPlaying, None), [false, true, false]);
    }

    #[test]
    fn frames_do_not_put_the_widget_tick_off() {
        let now = Instant::now();
        let armed = now + Duration::from_secs(5);
        assert!(rearm_tick(None, armed));
        // A later frame asking for the same interval again keeps the timer as it is.
        assert!(!rearm_tick(Some(armed), armed + Duration::from_millis(66)));
        assert!(!rearm_tick(Some(armed), armed - Duration::from_millis(5)));
        assert!(rearm_tick(Some(armed), now + Duration::from_millis(500)));
    }
}
