//! The dock window: a full-width appbar on one screen edge holding three zones of widgets
//! (left, center, right) on liquid-glass capsules.

pub(crate) mod customize;
pub mod dnd;
pub(crate) mod preview;
mod fx;
mod ink;
mod layout;
pub use layout::carousel_taper_scale;
pub mod menu;
pub mod panel;
mod popup;
pub use popup::HINT_SEP;
pub mod sprite;
pub(crate) mod pulse;
pub(crate) mod shape;
pub(crate) mod song_tint;
mod uia;
pub(crate) mod widget_look;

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
const RESIZE_HIT_PX: f32 = 6.0;

struct InlineDock {
    id: String,
    placement: crate::config::InlineSide,
    align: crate::config::ContentAlign,
    width: Option<f32>,
    min_width: Option<f32>,
    max_width: Option<f32>,
    scroll_on_overflow: bool,
    slots: Vec<Slot>,
    rect: Rect,
    inner: Rect,
    content_w: f32,
    scroll: f32,
    scroll_target: f32,
}

impl InlineDock {
    fn overflow(&self) -> f32 {
        if self.scroll_on_overflow {
            (self.content_w - self.inner.w).max(0.0)
        } else {
            0.0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResizeEdge {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
struct ResizeDrag {
    zone: Option<usize>,
    edge: ResizeEdge,
    start_x: f32,
    anchor_x: f32,
    start_w: f32,
    content_w: f32,
    live_w: f32,
    /// For a bar that is not floating, the width at which it takes the whole edge.
    full_w: Option<f32>,
    /// The widest this dock gets before it would overlap a neighbouring dock.
    limit_w: f32,
    symmetric: bool,
}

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
/// The next frame of an animated picture on a widget.
const T_PICTURE: usize = 10;
/// Delayed taskbar re-hide ticks after a display change, while Explorer rebuilds its bars.
const T_TASKBAR_REASSERT: usize = 11;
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
    pub inner: Rect,
    pub nat_w: f32,
    pub visible: bool,
    /// Light or dark text, by what is behind it.
    pub ink: ink::Ink,
}

impl Slot {
    pub fn content_rect(&self) -> Rect {
        if self.inner.w > 0.0 { self.inner } else { self.rect }
    }

    /// `env` with this widget's own icon size, so that pointer input meets what was drawn.
    fn env<'a>(&self, env: &Env<'a>) -> Env<'a> {
        Env { icon: widget_look::effective_icon(env.icon, env.cfg.look_ref(self.w.kind())), ..*env }
    }

    pub fn shift_x(&mut self, dx: f32) {
        self.rect.x += dx;
        if self.inner.w > 0.0 {
            self.inner.x += dx;
        }
    }
}

/// A widget pressed on the dock, dragged once the pointer has moved far enough.
#[derive(Clone, Copy)]
struct Drag {
    kind: Kind,
    start: Pt,
    active: bool,
}

/// Failed frames before the GPU is rebuilt, and before the process is restarted.
const PRESENT_REBUILD_AT: u32 = 3;
const PRESENT_GIVE_UP_AT: u32 = 30;

pub struct Dock {
    pub hwnd: HWND,
    surface: Surface,
    /// Frames in a row that failed to reach the screen for another reason than a lost device.
    present_failures: u32,
    monitor: RECT,
    window: RECT,
    scale: f32,
    zones: [Vec<Slot>; 3],
    inline_docks: Vec<InlineDock>,
    capsules: Vec<(Rect, usize)>,
    content_widths: [f32; 3],
    inner_rects: [Rect; 3],
    zone_scroll: [f32; 3],
    zone_scroll_target: [f32; 3],
    scroll_loop: bool,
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
    /// The light and dark text to choose from for each widget.
    palette: ink::Palette,
    hover: Option<(usize, usize)>,
    hover_pt: Option<Pt>,
    drag: Option<Drag>,
    resize_hover: Option<(Option<usize>, ResizeEdge, Rect)>,
    resize_drag: Option<ResizeDrag>,
    resize_anim: Option<(Option<usize>, f32, f32)>,
    last_resize_click: Option<(Instant, Option<usize>, ResizeEdge)>,
    /// The widget holding a press of its own (`Widget::press`).
    pressed: Option<Kind>,
    /// What the tooltip says while a widget drags one of its items.
    item_hint: Option<&'static str>,
    /// Where a dragged widget would land here.
    preview: Option<dnd::Preview>,
    /// The layout a drag is aimed at, while there is a preview.
    targets: Option<dnd::Targets>,
    /// Springs for a drag, until the dock is still again.
    motion_state: Option<dnd::Motion>,
    fullscreen: bool,
    fullscreen_hwnd: Option<isize>,
    /// The borderless window the dock is kept just behind, while it is in front.
    behind: Option<isize>,
    pending_display_change: bool,
    shown: Spring,
    frame_pending: bool,
    own_pending: bool,
    anim_timer: bool,
    /// Power source as of the last capture timer tick.
    on_battery: bool,
    last_frame: Instant,
    grad_phase: f32,
    song_tint: song_tint::SongTint,
    grad_last: Option<Instant>,
    last_live_poll: Instant,
    /// When the armed widget tick is due.
    tick_due: Option<Instant>,
    /// When the armed picture frame is due.
    picture_due: Option<Instant>,
    tooltip: popup::Popup,
    backdrop_key: String,
    panel: panel::Host,
    attached: bool,
    pub primary: bool,
    pub multi: bool,
    monitor_device: String,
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
    /// Remaining delayed taskbar re-hide ticks after a display change.
    reassert_left: u8,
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
    /// `start_up` has run.
    started: bool,
    pub frames: u64,
    pub frame_ms: f32,
}

/// Whether a dock's start-up work is due: once it has drawn its first frame, or, for the
/// primary dock, when a fullscreen app hides it and there is no frame to wait for. The other
/// monitors' docks are part of that work, so waiting would leave them without one.
fn start_up_due(started: bool, drawn: bool, primary: bool, fullscreen: bool) -> bool {
    !started && (drawn || (primary && fullscreen))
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
/// Frame timer interval (ms) for dock animations.
/// Interactive motion (hover, drag, scroll, resize) runs at full cadence; ambient-only
/// gradient waves run at a gentler cadence to save CPU/GPU and battery.
pub(crate) fn frame_interval_ms(interactive: bool, warp: bool, on_battery: bool) -> u32 {
    if interactive {
        if warp { 33 } else { 12 }
    } else if warp {
        if on_battery { 100 } else { 66 }
    } else if on_battery {
        50
    } else {
        33
    }
}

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

/// `env` for an event at `p` handed to a widget as `vp`, its place in a scrolled zone's
/// layout: the window is shifted so that `to_screen(vp)` is still the point under the pointer.
fn unscrolled<'a>(mut env: Env<'a>, p: Pt, vp: Pt) -> Env<'a> {
    let shift = ((p.x - vp.x) * env.scale).round() as i32;
    env.window.left += shift;
    env.window.right += shift;
    env
}

/// Widgets whose icons are dragged one by one.
fn drags_items(kind: Kind) -> bool {
    matches!(kind, Kind::Tray | Kind::TrayPins)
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
        let monitor_device = crate::sys::monitor_device_at(monitor);
        let cfg = &*cfg.for_monitor(&monitor_device);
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
                present_failures: 0,
                monitor,
                window: RECT::default(),
                scale: dpi / 96.0,
                zones: [Vec::new(), Vec::new(), Vec::new()],
                inline_docks: Vec::new(),
                capsules: Vec::new(),
                content_widths: [0.0; 3],
                inner_rects: [Rect::default(); 3],
                zone_scroll: [0.0; 3],
                zone_scroll_target: [0.0; 3],
                scroll_loop: false,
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
                palette: ink::Palette { on_dark: theme::DARK, on_bright: theme::LIGHT },
                hover: None,
                hover_pt: None,
                drag: None,
                resize_hover: None,
                resize_drag: None,
                resize_anim: None,
                last_resize_click: None,
                pressed: None,
                item_hint: None,
                preview: None,
                targets: None,
                motion_state: None,
                fullscreen: false,
                fullscreen_hwnd: None,
                behind: None,
                pending_display_change: false,
                shown: Spring::new(1.0, 0.32, 1.0),
                frame_pending: false,
                own_pending: false,
                anim_timer: false,
                on_battery: false,
                last_frame: Instant::now(),
                grad_phase: 0.0,
                song_tint: Default::default(),
                grad_last: None,
                last_live_poll: Instant::now() - Duration::from_secs(10),
                tick_due: None,
                picture_due: None,
                tooltip,
                backdrop_key: String::new(),
                panel: panel::Host::default(),
                attached: false,
                primary,
                multi: false,
                monitor_device: crate::sys::monitor_device_at(monitor),
                focus: None,
                focus_return: None,
                autohide: None,
                region: None,
                minimal: cfg.minimal,
                reveal: [Spring::new(0.0, 0.32, 1.0); 3],
                reveal_zone: None,
                start_menu: None,
                reassert_left: 0,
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
                started: false,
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
        for s in self.zones.iter_mut().flatten().chain(self.inline_docks.iter_mut().flat_map(|d| d.slots.iter_mut())) {
            let t0 = trace.then(Instant::now);
            s.w.attach(&env);
            if let Some(t0) = t0 {
                crate::log(&format!("attach {}: {} ms", s.w.kind().id(), t0.elapsed().as_millis()));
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
            let clips: crate::widgets::clips::ClipsCfg = cfg.opt(Kind::Clipboard.id());
            if self.bg_clips.is_none() {
                self.bg_clips = Some(crate::shell::clips::acquire(clips.persist, clips.clear_on_exit));
            } else {
                crate::shell::clips::set_persist(clips.persist);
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
        let old_inline: Vec<(String, f32, f32)> = self.inline_docks.iter().map(|d| (d.id.clone(), d.scroll, d.scroll_target)).collect();
        let mut old: Vec<Slot> = self
            .zones
            .iter_mut()
            .flat_map(std::mem::take)
            .chain(self.inline_docks.drain(..).flat_map(|d| d.slots))
            .collect();
        let minimal: [Vec<String>; 3] = [vec!["start".into()], vec!["apps".into()], vec!["clock".into(), "show_desktop".into()]];
        let profile_zones = self.active_profile.zones();
        let zones: [&Vec<String>; 3] = if !self.primary && cfg.secondary_minimal {
            [&minimal[0], &minimal[1], &minimal[2]]
        } else if let Some(pz) = &profile_zones {
            [&pz[0], &pz[1], &pz[2]]
        } else {
            [&cfg.left, &cfg.center, &cfg.right]
        };
        let m_opts = if self.primary { None } else { Some(cfg.monitor_opts(&self.monitor_device)) };
        for (zi, ids) in zones.into_iter().enumerate() {
            if let Some(ref mo) = m_opts {
                let show = match zi {
                    0 => mo.show_left,
                    1 => mo.show_center,
                    _ => mo.show_right,
                };
                if !show {
                    continue;
                }
            }
            for id in ids {
                let Some(kind) = Kind::from_id(id) else { continue };
                let slot = match old.iter().position(|s| s.w.kind() == kind) {
                    Some(i) => old.remove(i),
                    None => Slot { w: widgets::create(kind), rect: Rect::default(), inner: Rect::default(), nat_w: 0.0, visible: true, ink: Default::default() },
                };
                self.zones[zi].push(slot);
            }
        }
        // A profile's own widgets must not hide the news of an update.
        let id = Kind::Update.id();
        if self.primary && profile_zones.is_some() && [&cfg.left, &cfg.center, &cfg.right].into_iter().any(|z| z.iter().any(|w| w == id)) {
            let slot = match old.iter().position(|s| s.w.kind() == Kind::Update) {
                Some(i) => old.remove(i),
                None => Slot { w: widgets::create(Kind::Update), rect: Rect::default(), inner: Rect::default(), nat_w: 0.0, visible: true, ink: Default::default() },
            };
            self.zones[2].insert(0, slot);
        }
        // Pinned tray apps stay on the dock even without a widget configured to show them.
        let listed = |kind: Kind| {
            self.zones.iter().flatten().any(|s| s.w.kind() == kind)
                || cfg.custom_docks.iter().any(|d| d.enabled && d.shown_on(&self.monitor_device, self.primary) && d.widgets.iter().any(|id| id == kind.id()))
        };
        let allowed = self.primary || (!cfg.secondary_minimal && m_opts.as_ref().is_none_or(|m| m.show_right));
        if allowed && !listed(Kind::TrayPins) && widgets::tray::needs_pins_widget(listed(Kind::Tray)) {
            let slot = match old.iter().position(|s| s.w.kind() == Kind::TrayPins) {
                Some(i) => old.remove(i),
                None => Slot { w: widgets::create(Kind::TrayPins), rect: Rect::default(), inner: Rect::default(), nat_w: 0.0, visible: true, ink: Default::default() },
            };
            // In front of the tray, else first on the right, so it is not the one squeezed out.
            let at = self.zones[2].iter().position(|s| s.w.kind() == Kind::Tray).unwrap_or(0);
            self.zones[2].insert(at, slot);
        }
        for cd in &cfg.custom_docks {
            if !cd.enabled || !cd.shown_on(&self.monitor_device, self.primary) {
                continue;
            }
            let mut slots = Vec::with_capacity(cd.widgets.len());
            for id in &cd.widgets {
                let Some(kind) = Kind::from_id(id) else { continue };
                let slot = match old.iter().position(|s| s.w.kind() == kind) {
                    Some(i) => old.remove(i),
                    None => Slot { w: widgets::create(kind), rect: Rect::default(), inner: Rect::default(), nat_w: 0.0, visible: true, ink: Default::default() },
                };
                slots.push(slot);
            }
            let (scroll, scroll_target) = old_inline.iter().find(|(id, _, _)| id == &cd.id).map_or((0.0, 0.0), |(_, s, t)| (*s, *t));
            self.inline_docks.push(InlineDock {
                id: cd.id.clone(),
                placement: cd.placement,
                align: cd.align,
                width: cd.width,
                min_width: cd.min_width,
                max_width: cd.max_width,
                scroll_on_overflow: cd.scroll_on_overflow,
                slots,
                rect: Rect::default(),
                inner: Rect::default(),
                content_w: 0.0,
                scroll,
                scroll_target,
            });
        }
        let kinds: Vec<Kind> = self.zones.iter().flatten().chain(self.inline_docks.iter().flat_map(|d| d.slots.iter())).map(|s| s.w.kind()).collect();
        for s in self.zones.iter_mut().flatten().chain(self.inline_docks.iter_mut().flat_map(|d| d.slots.iter_mut())) {
            s.w.host_kinds(&kinds);
        }
    }

    fn zone_rendered_width(&self, zone: Option<usize>, cfg: &Config) -> Option<f32> {
        let capsules = theme::resolve_glass(cfg.style, self.tokens.dark, Some(self.tokens.accent), &cfg.glass).capsules;
        match zone {
            None => (!capsules).then(|| self.capsules.first().map(|(r, _)| r.w)).flatten(),
            Some(zi) if zi < 3 => capsules
                .then(|| {
                    self.capsules
                        .iter()
                        .find(|(r, z)| {
                            *z == zi
                                && !self
                                    .inline_docks
                                    .iter()
                                    .any(|d| (d.rect.x - r.x).abs() < 0.5 && (d.rect.w - r.w).abs() < 0.5)
                        })
                        .map(|(r, _)| r.w)
                })
                .flatten(),
            Some(zi) => self.inline_docks.get(zi - 100).map(|d| d.rect.w).filter(|&w| w > 0.0),
        }
    }

    pub fn reconfigure(&mut self, gpu: &Gpu, cfg: &Config) {
        self.monitor_device = crate::sys::monitor_device_at(self.monitor);
        let cfg = &*cfg.for_monitor(&self.monitor_device);
        self.active_profile = self.effective_profile(cfg);
        let prev_widths: Vec<(Option<usize>, f32)> = [None, Some(0), Some(1), Some(2)]
            .into_iter()
            .chain((0..self.inline_docks.len()).map(|i| Some(100 + i)))
            .filter_map(|z| self.zone_rendered_width(z, cfg).map(|w| (z, w)))
            .collect();
        self.resize_anim = None;
        let before: Vec<Kind> = self
            .zones
            .iter()
            .flatten()
            .chain(self.inline_docks.iter().flat_map(|d| d.slots.iter()))
            .map(|s| s.w.kind())
            .collect();
        self.build_widgets(cfg);
        self.sync_background(cfg);
        if self.attached {
            let t = self.tokens;
            let env = self.env(&t, cfg);
            for s in self.zones.iter_mut().flatten().chain(self.inline_docks.iter_mut().flat_map(|d| d.slots.iter_mut())) {
                if !before.contains(&s.w.kind()) {
                    s.w.attach(&env);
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
        self.notify_all(&Note::Setting, cfg);
        // The menu and customize window read settings live; redraw them in place.
        self.panel.invalidate();
        self.place(gpu, cfg);
        if self.attached && self.motion && self.resize_drag.is_none() {
            if let Some((zone, prev_w, target_w)) = prev_widths.into_iter().find_map(|(z, prev_w)| {
                let target_w = self.zone_rendered_width(z, cfg)?;
                ((target_w - prev_w).abs() > 1.5).then_some((z, prev_w, target_w))
            }) {
                self.resize_anim = Some((zone, prev_w, target_w));
                let t = self.tokens;
                self.relayout(&t, cfg);
            }
        }
        self.load_backdrop_if_needed();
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
        self.surface.detach();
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
            multi: self.multi, dock: None,
        }
    }

    /// True while a fullscreen app covers this dock.
    pub fn is_unseen(&self) -> bool {
        self.fullscreen
    }

    pub fn with_env<R>(&self, cfg: &Config, f: impl FnOnce(&Env) -> R) -> R {
        let cfg = &*cfg.for_monitor(&self.monitor_device);
        let t = self.tokens;
        let mut env = self.env(&t, cfg);
        env.dock = Some(self);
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
        let head = (shape::pop_headroom(cfg) * self.scale).round() as i32;
        let surf_h = h + head;
        if head > 0 {
            match cfg.edge {
                Edge::Bottom => rc.top -= head,
                Edge::Top => rc.bottom += head,
            }
        }
        if self.primary || !cfg.reserves() {
            self.watch_work_area(WORK_AREA_SOON_MS);
        }
        self.window = rc;
        self.move_window(cfg);
        let w = (rc.right - rc.left).max(1) as u32;
        if let Err(e) = self.surface.resize(gpu, w, surf_h as u32, self.scale * 96.0) {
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
        let head = (shape::pop_headroom(cfg) * self.scale).round() as i32;
        let (bar_top, bar_bottom) = if head > 0 && self.hover.is_none() {
            match cfg.edge {
                Edge::Bottom => (head.min(height), height),
                Edge::Top => (0, (height - head).max(0)),
            }
        } else {
            (0, height)
        };
        let next = if cfg.minimal && !dragging {
            let out = self.reveal.map(|s| s.target > 0.0 || s.value > 0.001);
            let parts = shape::minimal_region(&self.capsules, out, width as f32 / self.scale, height as f32 / self.scale, cfg.edge, cfg.effective_shape());
            let px = |v: f32| (v * self.scale).round() as i32;
            Some(parts.iter().map(|r| [px(r.x), px(r.y), px(r.right()), px(r.bottom())]).collect())
        } else {
            spans.map(|v| v.into_iter().map(|(a, b)| [a, bar_top, b, bar_bottom]).collect())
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
        if !cfg.reserves() {
            self.keep_on_top(unsafe { GetForegroundWindow() });
        }
        if reserving || self.primary || !cfg.reserves() {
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
            let _ = SetWindowPos(self.hwnd, Some(self.z_order()), rc.left, y, rc.right - rc.left, h, SWP_NOACTIVATE);
        }
    }

    /// What the dock is placed after: above everything, or just below the borderless window
    /// it makes way for.
    fn z_order(&self) -> HWND {
        self.behind.map_or(HWND_TOPMOST, |h| HWND(h as *mut _))
    }

    /// Goes behind a borderless window in front that lies over the dock, and comes back on
    /// top once another window is in front. A fullscreen one hides the dock instead.
    /// A floating pill is meant to sit over windows, so it never makes way.
    fn sync_behind(&mut self, fg: HWND, cfg: &Config) {
        let floating = !cfg.minimal && cfg.mode == DockMode::Floating;
        // The dock where it rests, so that one tucked off the edge answers the same.
        let want = (!floating && !self.fullscreen && pulse::away::is_borderless_over(fg, self.window)).then_some(fg.0 as isize);
        if want == self.behind {
            return;
        }
        self.behind = want;
        if want.is_some() {
            self.tooltip.hide();
        }
        unsafe {
            // Going below a window that is not topmost takes the dock out of the topmost band.
            let _ = SetWindowPos(self.hwnd, Some(self.z_order()), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Puts the dock back on top when it has dropped out of the topmost windows, or the app
    /// in front lies over it. A dock that reserves no space has nothing else keeping apps off
    /// it. Left alone while it makes way for a window, or has a popup of its own open.
    fn keep_on_top(&self, fg: HWND) {
        if self.fullscreen || self.behind.is_some() || self.panel.is_open() {
            return;
        }
        let topmost = unsafe { GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 != 0;
        if topmost && !pulse::away::covers(fg, self.hwnd, self.window) {
            return;
        }
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    fn relayout(&mut self, t: &Tokens, cfg: &Config) {
        let env = self.env(t, cfg);
        let width = (self.window.right - self.window.left) as f32 / self.scale;
        let g = theme::resolve_glass(cfg.style, t.dark, Some(t.accent), &cfg.glass);
        let floating = cfg.mode == DockMode::Floating;
        let focusing = cfg.focus_mode && crate::widgets::focus::is_focusing();
        let edit = self.preview.map(|p| p.edit);
        let ov = self.layout_override(cfg);
        let mut inline_in: Vec<layout::InlineDockIn<'_>> = self
            .inline_docks
            .iter_mut()
            .map(|d| layout::InlineDockIn {
                slots: &mut d.slots,
                placement: d.placement,
                align: d.align,
                width: cfg.effective_custom_dock_width(&self.monitor_device, &d.id, d.width),
                min_width: d.min_width,
                max_width: d.max_width,
                scroll: d.scroll_on_overflow,
            })
            .collect();
        let laid = layout::layout_with(
            &mut self.zones,
            &mut inline_in,
            &env,
            width,
            g.capsules,
            floating,
            focusing,
            edit,
            ov,
        );
        drop(inline_in);
        for (d, out) in self.inline_docks.iter_mut().zip(laid.inline.iter()) {
            d.rect = out.rect;
            d.inner = out.inner;
            d.content_w = out.content_w;
        }
        self.capsules = laid.capsules;
        self.content_widths = laid.content_widths;
        self.inner_rects = laid.inner_rects;
        self.scroll_loop = g.capsules && cfg.capsules.custom_caps && cfg.capsules.scroll_enabled && cfg.capsules.scroll_loop;
        self.clamp_zone_scrolls(cfg);
        let gap = laid.gap;
        let targets = self.preview.as_mut().map(|p| {
            p.fits = gap.is_some();
            let inline_t: Vec<(Rect, &[Slot])> = self.inline_docks.iter().map(|d| (d.rect, d.slots.as_slice())).collect();
            dnd::Targets::read_with(&self.zones, &inline_t, gap.map(|r| (p.edit.gap.zone, r)))
        });
        self.targets = targets;

        if uia::clients_listening() || self.focus.is_some() {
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
                        name: s.w.kind().name(),
                        screen_rect: RECT { left: l, top, right: rr, bottom: bot },
                        center_dip: Pt { x: s.rect.cx(), y: s.rect.cy() },
                    });
                }
            }
            uia::update_snapshot(self.hwnd, self.window, items, self.focus);
        }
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
        let want = cfg.effects.music_pulse
            && wanted_here
            && self.motion
            && !self.fullscreen
            && !self.session_locked
            && !pulse::away::game_or_fullscreen_active();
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
            song: set.song_colors,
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
            crate::config::LiveMode::Auto => !cfg.reserves(),
        };
        let want = !gpu.warp
            && live_on
            && !self.fullscreen
            && !self.session_locked
            && !pulse::away::game_or_fullscreen_active()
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

    fn load_backdrop_if_needed(&mut self) {
        let r = self.capture_rect();
        let key = format!("{},{},{},{}", r.left, r.top, r.right, r.bottom);
        if self.backdrop.is_some() && self.backdrop_key == key {
            return;
        }
        self.load_backdrop();
    }

    fn load_backdrop(&mut self) {
        let r = self.capture_rect();
        let key = format!("{},{},{},{}", r.left, r.top, r.right, r.bottom);
        self.backdrop_key = key.clone();
        std::thread::spawn(move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            }
            let wall = backdrop::query(r);
            let mut pixels = if wall.as_ref().is_some_and(backdrop::is_override_wallpaper) {
                backdrop::capture_desktop_wallpaper(r)
            } else {
                None
            };
            if pixels.is_none() {
                pixels = wall.and_then(|w| backdrop::wallpaper(r, w));
            }
            if pixels.as_ref().is_none_or(|p| p.luminance() < 0.005) {
                if let Some(live_wall) = backdrop::capture_desktop_wallpaper(r) {
                    pixels = Some(live_wall);
                }
            }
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
        self.palette = ink::Palette { on_dark: theme::content(true, accent), on_bright: theme::content(false, accent) };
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
        if let Some((zone, cur_w, target_w)) = self.resize_anim {
            let diff = target_w - cur_w;
            if self.motion && diff.abs() > 0.3 {
                let alpha = 1.0 - (-18.0 * dt).exp();
                self.resize_anim = Some((zone, cur_w + diff * alpha, target_w));
                moving = true;
            } else {
                self.resize_anim = None;
            }
        }
        self.resolve_tokens(cfg);
        let t = self.tokens;
        self.relayout(&t, cfg);
        // Smooth horizontal scroll, edge auto-pan, and snap-to-slot for overflowing custom docks.
        {
            let mut panning = false;
            let step = crate::widgets::icon_cell(&self.env(&t, cfg));
            let hover_pt = self.hover_pt;
            let edge_pan = cfg.capsules.custom_caps && cfg.capsules.scroll_edge_pan;
            let snap = cfg.capsules.scroll_snap;
            let motion = self.motion;
            for idock in self.inline_docks.iter_mut() {
                let overflow = idock.overflow();
                if overflow <= 0.5 {
                    idock.scroll = 0.0;
                    idock.scroll_target = 0.0;
                    continue;
                }
                let inner = idock.inner;
                if edge_pan {
                    if let Some(hp) = hover_pt {
                        if inner.contains(hp) {
                            let edge_w = 18.0_f32.min(inner.w * 0.15);
                            if hp.x < inner.x + edge_w {
                                let factor = ((inner.x + edge_w - hp.x) / edge_w).clamp(0.0, 1.0);
                                idock.scroll_target -= 240.0 * factor * dt;
                                panning = true;
                            } else if hp.x > inner.right() - edge_w {
                                let factor = ((hp.x - (inner.right() - edge_w)) / edge_w).clamp(0.0, 1.0);
                                idock.scroll_target += 240.0 * factor * dt;
                                panning = true;
                            }
                        }
                    }
                }
                idock.scroll_target = idock.scroll_target.clamp(0.0, overflow);
                let diff = idock.scroll_target - idock.scroll;
                if motion && diff.abs() > 0.2 {
                    let alpha = 1.0 - (-18.0 * dt).exp();
                    idock.scroll += diff * alpha;
                    moving = true;
                } else {
                    idock.scroll = idock.scroll_target;
                    if snap && !panning {
                        let mut snapped = (idock.scroll_target / step).round() * step;
                        if (overflow - idock.scroll_target).abs() < (snapped - idock.scroll_target).abs() || idock.scroll_target >= overflow - 0.5 {
                            snapped = overflow;
                        }
                        snapped = snapped.clamp(0.0, overflow);
                        if (snapped - idock.scroll_target).abs() > 0.25 {
                            idock.scroll_target = snapped;
                            moving = true;
                        } else {
                            idock.scroll = snapped;
                            idock.scroll_target = snapped;
                        }
                    }
                }
            }
            if panning {
                moving = true;
            }
        }
        // Smooth horizontal scroll, edge auto-pan, and snap-to-slot for overflowing separate capsules.
        if cfg.capsules.custom_caps && cfg.capsules.scroll_enabled {
            let mut panning = false;
            for zi in 0..3 {
                let overflow = self.zone_overflow(zi);
                if overflow <= 0.5 {
                    continue;
                }
                let inner = self.inner_rects[zi];
                if cfg.capsules.scroll_edge_pan {
                    if let Some(hp) = self.hover_pt {
                        if inner.contains(hp) {
                            let edge_w = 18.0_f32.min(inner.w * 0.15);
                            if hp.x < inner.x + edge_w {
                                let factor = ((inner.x + edge_w - hp.x) / edge_w).clamp(0.0, 1.0);
                                self.zone_scroll_target[zi] -= 240.0 * factor * dt;
                                panning = true;
                            } else if hp.x > inner.right() - edge_w {
                                let factor = ((hp.x - (inner.right() - edge_w)) / edge_w).clamp(0.0, 1.0);
                                self.zone_scroll_target[zi] += 240.0 * factor * dt;
                                panning = true;
                            }
                        }
                    }
                }
                if !self.scroll_loop {
                    self.zone_scroll_target[zi] = self.zone_scroll_target[zi].clamp(0.0, overflow);
                }
                let diff = self.zone_scroll_target[zi] - self.zone_scroll[zi];
                if self.motion && diff.abs() > 0.2 {
                    let alpha = 1.0 - (-18.0 * dt).exp();
                    self.zone_scroll[zi] += diff * alpha;
                    moving = true;
                } else {
                    self.zone_scroll[zi] = self.zone_scroll_target[zi];
                    if cfg.capsules.scroll_snap && !panning {
                        let step = crate::widgets::icon_cell(&self.env(&t, cfg));
                        let mut snapped = (self.zone_scroll_target[zi] / step).round() * step;
                        if !self.scroll_loop {
                            if (overflow - self.zone_scroll_target[zi]).abs() < (snapped - self.zone_scroll_target[zi]).abs()
                                || self.zone_scroll_target[zi] >= overflow - 0.5
                            {
                                snapped = overflow;
                            }
                            snapped = snapped.clamp(0.0, overflow);
                        }
                        if (snapped - self.zone_scroll_target[zi]).abs() > 0.25 {
                            self.zone_scroll_target[zi] = snapped;
                            moving = true;
                        } else {
                            self.zone_scroll[zi] = snapped;
                            self.zone_scroll_target[zi] = snapped;
                        }
                    }
                }
            }
            if panning {
                moving = true;
            }
        }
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
                        s.shift_x(dx);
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
        let remote = crate::sys::remote_session();
        if remote || !crate::sys::transparency_enabled() {
            g.solid = true;
            if !matches!(cfg.style, crate::config::Style::Black | crate::config::Style::White | crate::config::Style::Midnight) {
                g.tint = t.surface_solid;
            }
        }
        let tucked = !cfg.minimal && cfg.slides() && self.shown.value <= 0.01 && self.shown.target <= 0.01;
        let grad_paused = self.fullscreen || self.session_locked || tucked || pulse::away::game_or_fullscreen_active();
        let song = cfg.glass.gradient_from_music.then(|| song_tint::playing_colors(started)).flatten();
        let surface = song_tint::Surface { dark: t.dark, own_opacity: cfg.glass.tint_opacity.is_some() };
        moving |= self.song_tint.apply(&mut g, song, surface, !self.motion || grad_paused, started);
        // The song's gradient drifts, unless the flowing gradient is on and moves it already.
        let swaying = song.is_some() && !g.grad_anim && self.motion && !grad_paused && !remote;
        if swaying {
            self.song_tint.sway(&mut g, started);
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
        let mut ambient_grad = swaying;
        if g.grad_anim && self.motion {
            self.params.grad_anim = 1.0;
            if !grad_paused {
                let gdt = self
                    .grad_last
                    .replace(started)
                    .map_or(0.0, |t| started.duration_since(t).as_secs_f32().min(0.2));
                self.grad_phase = (self.grad_phase + gdt * g.grad_speed).rem_euclid(std::f32::consts::TAU * 100.0);
                self.params.grad_time = self.grad_phase;
                ambient_grad = true;
            } else {
                self.grad_last = None;
                self.params.grad_time = self.grad_phase;
            }
        } else {
            self.grad_last = None;
            self.params.grad_time = 0.0;
            self.params.grad_anim = 0.0;
        }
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
            multi: self.multi, dock: None,
        };
        // The sliding hover pill goes behind whatever is under the pointer.
        let pill_target = match (effects.sliding_pill && effects.hover_pill, self.hover, self.hover_pt) {
            (true, Some((z, i)), Some(pt)) if !self.dragging() => {
                let gz = if z >= 100 { 1 } else { z };
                self.screen_hover_rect(z, i, pt, &env).map(|r| (shape::group(&self.capsules, gz), r))
            }
            _ => None,
        };
        self.fx.pill.aim(pill_target);
        moving |= self.fx.pill.step(dt, self.motion);
        moving |= self.fx.squash.step(dt);
        let arriving = self.zones.iter().flatten().filter(|s| s.visible).count();
        moving |= self.fx.cascade.step(arriving, now);
        let auto_ink = ink::automatic(cfg, g.solid);
        self.surface.measure_glass = auto_ink;
        let mut cv = self.surface.begin(gpu, Some((&self.params, bd)));
        // Each widget's text follows the glass just drawn behind it.
        let palette = auto_ink.then_some(self.palette);
        let mut ink_moving = self.surface.glass_unmeasured();
        if auto_ink {
            let columns = self.surface.glass_columns();
            let scroll = self.zone_scroll;
            let zones = self.zones.iter_mut().zip(scroll).flat_map(|(z, off)| z.iter_mut().map(move |slot| (slot, off)));
            let inline = self.inline_docks.iter_mut().flat_map(|d| {
                let off = if d.overflow() > 0.5 { d.scroll } else { 0.0 };
                d.slots.iter_mut().map(move |slot| (slot, off))
            });
            for (slot, off) in zones.chain(inline).filter(|(slot, _)| slot.visible) {
                let at = Rect::new(slot.rect.x - off, slot.rect.y, slot.rect.w, slot.rect.h);
                let lum = ink::behind(columns, at, self.scale, cfg.look_ref(slot.w.kind()), t.accent);
                ink_moving |= slot.ink.step(lum, dt, self.motion);
            }
        }
        // Thin inner line so light solid styles keep an edge; dark styles stay borderless.
        if g.solid && !t.dark && shaped != Shape::Docked {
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
            let pill_zone = self.hover.map(|h| h.0).or_else(|| layout::zone_at(&self.capsules, Pt { x: r.cx(), y: r.cy() }));
            let (clip_rect, is_scrolled) = match pill_zone {
                Some(z) if z >= 100 => match self.inline_docks.get(z - 100) {
                    Some(d) => {
                        let scrolled = d.scroll_on_overflow && d.content_w > d.inner.w + 0.5;
                        (Some(if scrolled { d.inner } else { d.rect }), scrolled)
                    }
                    None => (None, false),
                },
                Some(z) => {
                    let scrolled = cfg.capsules.custom_caps && cfg.capsules.scroll_enabled && self.zone_overflow(z) > 0.5;
                    let cr = if scrolled {
                        Some(self.inner_rects[z])
                    } else {
                        let gz = shape::group(&self.capsules, z);
                        self.capsules.iter().find(|c| c.1 == gz).map(|c| c.0)
                    };
                    (cr, scrolled)
                }
                None => (None, false),
            };
            let target_r = match clip_rect {
                Some(cr) if !is_scrolled => {
                    let l = r.x.max(cr.x);
                    let rr = r.right().min(cr.right());
                    let t_y = r.y.max(cr.y);
                    let b_y = r.bottom().min(cr.bottom());
                    Rect::new(l, t_y, (rr - l).max(0.0), (b_y - t_y).max(0.0))
                }
                _ => r,
            };
            if is_scrolled {
                if let Some(cr) = clip_rect {
                    cv.clip(cr);
                }
            }
            if target_r.w > 1.0 && target_r.h > 1.0 {
                let (pill_r, pill_rad) = crate::widgets::apps::highlight_rect(target_r);
                let under = self.hover.and_then(|(z, i)| self.slot_at(z, i)).map_or(t, |s| s.ink.tokens(&t, palette.as_ref()));
                cv.fill_rrect(pill_r, pill_rad, under.surface3.a(alpha));
            }
            if is_scrolled && clip_rect.is_some() {
                cv.unclip();
            }
        }
        let shadow = crate::render::canvas::TextShadow::from_config(&cfg.text_shadow);
        let shadow_for = |text: theme::C| if auto_ink { shadow.map(|s| ink::shadow(s, text)) } else { shadow };
        cv.set_text_shadow(shadow);
        let hovered_zone = if cfg.capsules.custom_caps && cfg.capsules.dim_inactive {
            self.hover.map(|h| h.0).or_else(|| self.hover_pt.and_then(|p| layout::zone_at(&self.capsules, p)))
        } else {
            None
        };
        let pop_head = shape::pop_headroom(cfg);
        let mut arrived = 0;
        for (zi, z) in self.zones.iter().enumerate() {
            let mut fade = shape::widget_fade(open[shape::group(&self.capsules, zi)]);
            if fade <= 0.0 {
                continue;
            }
            if let Some(hz) = hovered_zone {
                if hz != zi {
                    fade *= 0.62;
                }
            }
            let overflow = self.zone_overflow(zi);
            let scrolled = cfg.capsules.custom_caps && cfg.capsules.scroll_enabled && overflow > 0.5;
            let inner = self.inner_rects[zi];
            let loop_w = self.zone_loop_len(zi);
            let scroll_off = if let Some(lw) = loop_w {
                self.zone_scroll[zi].rem_euclid(lw)
            } else if scrolled {
                self.zone_scroll[zi]
            } else {
                0.0
            };

            cv.push_opacity(fade);
            if scrolled {
                let clip_r = if pop_head > 0.0 {
                    let y = if cfg.edge == Edge::Bottom { inner.y - pop_head } else { inner.y };
                    Rect::new(inner.x, y, inner.w, inner.h + pop_head)
                } else {
                    inner
                };
                cv.clip(clip_r);
            }
            for (i, slot) in z.iter().enumerate() {
                if !slot.visible {
                    continue;
                }
                let copies: [f32; 3] = if let Some(lw) = loop_w {
                    [-scroll_off, -scroll_off + lw, -scroll_off - lw]
                } else {
                    [-scroll_off, f32::NAN, f32::NAN]
                };
                for dx in copies {
                    if dx.is_nan() {
                        continue;
                    }
                    let mut r = slot.rect;
                    r.x += dx;
                    if scrolled && (r.right() < inner.x || r.x > inner.right()) {
                        continue;
                    }
                    // A dropped widget fades and settles into its place.
                    let settle = landing.filter(|l| l.0 == slot.w.kind()).map(|l| l.1);
                    if let Some(v) = settle {
                        cv.push_opacity(v);
                        r.y += (1.0 - v) * if cfg.edge == Edge::Bottom { -8.0 } else { 8.0 };
                    }
                    if sprite::carries(self.hwnd, 'w', slot.w.kind().id()) {
                        if settle.is_some() {
                            cv.pop_opacity();
                        }
                        continue;
                    }
                    // At startup each rises from the screen edge in turn.
                    let rise = self.fx.cascade.progress(arrived, now);
                    if let Some(v) = rise {
                        cv.push_opacity(v);
                        r.y += (1.0 - v) * if cfg.edge == Edge::Bottom { 10.0 } else { -10.0 };
                    }
                    let look = cfg.look_ref(slot.w.kind());
                    let own = slot.ink.tokens(&t, palette.as_ref());
                    let slot_tokens = ink::styled(&own, &t, look);
                    cv.set_text_shadow(shadow_for(slot_tokens.text));
                    let slot_env = Env { t: &slot_tokens, icon: widget_look::effective_icon(env.icon, look), ..env };
                    widget_look::draw_backdrop(&mut cv, r, look, &slot_tokens);
                    if effects.hover_pill && !effects.sliding_pill && self.hover == Some((zi, i)) && slot.w.hover_pill() {
                        cv.fill_rrect(r.inset(1.0, 4.0), theme::RADIUS_MD, own.surface3);
                    }
                    let taper = if scrolled && cfg.capsules.carousel_taper && r.w <= env.bar * 1.5 {
                        layout::carousel_taper_scale(r.cx(), inner, env.bar)
                    } else {
                        1.0
                    };
                    let squash_k = self.fx.squash.scale(slot.w.kind()).unwrap_or(1.0) * taper;
                    let xform = if (squash_k - 1.0).abs() > 0.001 {
                        Some(cv.push_transform(Pt { x: r.cx(), y: r.cy() }, 0.0, squash_k, squash_k))
                    } else {
                        None
                    };
                    let cr = slot.content_rect();
                    let inner_r = Rect::new(cr.x + dx, r.y, cr.w, cr.h);
                    slot.w.draw(&mut cv, inner_r, &slot_env);
                    if let Some(old) = xform {
                        cv.pop_transform(old);
                    }
                    if rise.is_some() {
                        cv.pop_opacity();
                    }
                    if settle.is_some() {
                        cv.pop_opacity();
                    }
                    if self.focus == Some((zi, i)) {
                        cv.stroke_rrect(r.inset(1.0, 3.0), theme::RADIUS_MD, t.accent, 2.0);
                    }
                }
                arrived += 1;
                if slot.w.animating() {
                    moving = true;
                    anim_by.push(slot.w.kind().id());
                }
            }
            if scrolled {
                cv.unclip();
                let t = z.iter().find(|s| s.visible).map_or(t, |s| s.ink.tokens(&t, palette.as_ref()));
                cv.set_text_shadow(shadow_for(t.text));
                if cfg.capsules.scroll_edge_fade {
                    let left_clipped = loop_w.is_some() || scroll_off > 1.0;
                    let right_clipped = loop_w.is_some() || scroll_off < overflow - 1.0;
                    if left_clipped {
                        cv.icon("chevron_left", inner.x - layout::SCROLL_ARROW_W / 2.0, inner.cy(), 13.0, t.text, false);
                    }
                    if right_clipped {
                        cv.icon("chevron_right", inner.right() + layout::SCROLL_ARROW_W / 2.0, inner.cy(), 13.0, t.text, false);
                    }
                }
                if cfg.capsules.scroll_indicator && loop_w.is_none() && self.content_widths[zi] > 0.0 {
                    let frac_w = (inner.w / self.content_widths[zi]).clamp(0.12, 1.0);
                    let thumb_w = (inner.w * frac_w).max(16.0);
                    let prog = (scroll_off / overflow).clamp(0.0, 1.0);
                    let thumb_x = inner.x + (inner.w - thumb_w) * prog;
                    let thumb_y = if cfg.edge == Edge::Top { inner.y + 1.5 } else { inner.bottom() - 3.5 };
                    cv.fill_rrect(Rect::new(thumb_x, thumb_y, thumb_w, 2.0), 1.0, t.text3.a(0.55));
                }
            }
            cv.pop_opacity();
        }
        if let Some((mut sk, kind)) = skeleton {
            if let Some(p) = self.preview {
                let gz = p.edit.gap.zone;
                let pad_w = if cfg.capsules.custom_caps { cfg.capsules.capsule_pad.unwrap_or(PAD) } else { PAD };
                let cap_bounds = if gz >= 100 {
                    self.inline_docks.get(gz - 100).map(|d| d.rect.inset(pad_w, 0.0))
                } else if g.capsules {
                    self.capsules.iter().find(|c| c.1 == gz).map(|c| c.0.inset(pad_w, 0.0))
                } else {
                    self.capsules.first().map(|c| c.0.inset(pad_w, 0.0))
                };
                let slots: Option<&[Slot]> = if gz >= 100 {
                    self.inline_docks.get(gz - 100).map(|d| d.slots.as_slice())
                } else {
                    self.zones.get(gz).map(Vec::as_slice)
                };
                let (mut lo, mut hi) = cap_bounds.map_or((sk.rect.x, sk.rect.right()), |b| (b.x, b.right()));
                if let Some(sl) = slots {
                    let mut before_idx = None;
                    if let Some(bk) = p.edit.gap.before {
                        before_idx = sl.iter().position(|s| s.visible && s.w.kind() == bk);
                    }
                    let prev_end = sl[..before_idx.unwrap_or(sl.len())]
                        .iter()
                        .rev()
                        .find(|s| s.visible && s.w.kind() != p.edit.skip)
                        .map(|s| s.rect.right() + SPACING);
                    let next_start = before_idx
                        .and_then(|i| sl[i..].iter().find(|s| s.visible && s.w.kind() != p.edit.skip))
                        .map(|s| s.rect.x - SPACING);
                    if let Some(pe) = prev_end {
                        lo = lo.max(pe);
                    }
                    if let Some(ns) = next_start {
                        hi = hi.min(ns);
                    }
                }
                let x = sk.rect.x.max(lo);
                let right = sk.rect.right().min(hi.max(lo));
                sk.rect = Rect::new(x, sk.rect.y, (right - x).max(0.0), sk.rect.h);
            }
            dnd::draw_skeleton(&mut cv, sk, kind, &env);
        }
        for (idx, idock) in self.inline_docks.iter().enumerate() {
            let zi = 100 + idx;
            // A custom dock opens with its capsule, as the built-in zones do.
            let fade = shape::widget_fade(open[shape::group(&self.capsules, zi)]);
            if fade <= 0.0 {
                continue;
            }
            cv.push_opacity(fade);
            let overflow = idock.overflow();
            let clipped = overflow > 0.5;
            let scroll_off = if clipped { idock.scroll } else { 0.0 };
            if clipped {
                let clip_r = if pop_head > 0.0 {
                    let y = if cfg.edge == Edge::Bottom { idock.inner.y - pop_head } else { idock.inner.y };
                    Rect::new(idock.inner.x, y, idock.inner.w, idock.inner.h + pop_head)
                } else {
                    idock.inner
                };
                cv.clip(clip_r);
            }
            for (i, slot) in idock.slots.iter().enumerate() {
                if !slot.visible || sprite::carries(self.hwnd, 'w', slot.w.kind().id()) {
                    continue;
                }
                let mut r = slot.rect;
                r.x -= scroll_off;
                if clipped && (r.right() < idock.inner.x || r.x > idock.inner.right()) {
                    continue;
                }
                let look = cfg.look_ref(slot.w.kind());
                let own = slot.ink.tokens(&t, palette.as_ref());
                    let slot_tokens = ink::styled(&own, &t, look);
                    cv.set_text_shadow(shadow_for(slot_tokens.text));
                let slot_env = Env { t: &slot_tokens, icon: widget_look::effective_icon(env.icon, look), ..env };
                widget_look::draw_backdrop(&mut cv, r, look, &slot_tokens);
                if effects.hover_pill && !effects.sliding_pill && self.hover == Some((zi, i)) && slot.w.hover_pill() {
                    cv.fill_rrect(r.inset(1.0, 4.0), theme::RADIUS_MD, own.surface3);
                }
                let cr = slot.content_rect();
                let inner_r = Rect::new(cr.x - scroll_off, r.y, cr.w, cr.h);
                slot.w.draw(&mut cv, inner_r, &slot_env);
                if self.focus == Some((zi, i)) {
                    cv.stroke_rrect(r.inset(1.0, 3.0), theme::RADIUS_MD, t.accent, 2.0);
                }
                if slot.w.animating() {
                    moving = true;
                    anim_by.push(slot.w.kind().id());
                }
            }
            if clipped {
                cv.unclip();
                let t = idock.slots.iter().find(|s| s.visible).map_or(t, |s| s.ink.tokens(&t, palette.as_ref()));
                cv.set_text_shadow(shadow_for(t.text));
                if cfg.capsules.scroll_edge_fade {
                    if scroll_off > 1.0 {
                        cv.icon("chevron_left", idock.inner.x - layout::SCROLL_ARROW_W / 2.0, idock.inner.cy(), 13.0, t.text, false);
                    }
                    if scroll_off < overflow - 1.0 {
                        cv.icon("chevron_right", idock.inner.right() + layout::SCROLL_ARROW_W / 2.0, idock.inner.cy(), 13.0, t.text, false);
                    }
                }
                if cfg.capsules.scroll_indicator && idock.content_w > 0.0 {
                    let frac_w = (idock.inner.w / idock.content_w).clamp(0.12, 1.0);
                    let thumb_w = (idock.inner.w * frac_w).max(16.0);
                    let prog = (scroll_off / overflow).clamp(0.0, 1.0);
                    let thumb_x = idock.inner.x + (idock.inner.w - thumb_w) * prog;
                    let thumb_y = if cfg.edge == Edge::Top { idock.inner.y + 1.5 } else { idock.inner.bottom() - 3.5 };
                    cv.fill_rrect(Rect::new(thumb_x, thumb_y, thumb_w, 2.0), 1.0, t.text3.a(0.55));
                }
            }
            cv.pop_opacity();
        }
        let grip = self
            .resize_drag
            .and_then(|d| {
                if let Some(zi) = d.zone {
                    if zi >= 100 {
                        self.inline_docks.get(zi - 100).map(|idock| (d.edge, idock.rect, true))
                    } else {
                        self.capsules.iter().find(|c| c.1 == zi).map(|(r, _)| (d.edge, *r, true))
                    }
                } else {
                    self.capsules.first().map(|(r, _)| (d.edge, *r, true))
                }
            })
            .or_else(|| self.resize_hover.map(|(_, edge, r)| (edge, r, false)));
        if let Some((edge, r, dragging)) = grip {
            let gh = (r.h - 14.0).max(12.0);
            let gx = match edge {
                ResizeEdge::Left => r.x + 2.0,
                ResizeEdge::Right => r.right() - 4.0,
            };
            let alpha = if dragging { 0.95 } else { 0.65 };
            cv.fill_rrect(Rect::new(gx, r.cy() - gh * 0.5, 2.0, gh), 1.0, t.accent.a(alpha));
        }
        drop(cv);
        // Still again with no drag over the dock: the springs are no longer needed. This
        // frame already shows the final layout.
        if !gliding && self.preview.is_none() {
            self.motion_state = None;
        }
        self.update_region(cfg, flowing);
        match self.surface.end(gpu) {
            Ok(()) => self.present_failures = 0,
            Err(e) if crate::render::is_device_lost(&e) => {
                crate::log(&format!("present device lost: {e}; recovering GPU"));
                app::recover_gpu();
            }
            Err(e) => {
                self.present_failures = self.present_failures.saturating_add(1);
                // Not every frame: a surface that stays broken would fill the log.
                if self.present_failures == 1 {
                    crate::log(&format!("present failed: {e}"));
                }
                canvas::clear_bitmaps();
                // A dock that cannot draw is invisible: rebuild, then start over.
                match self.present_failures {
                    PRESENT_REBUILD_AT => app::recover_gpu(),
                    PRESENT_GIVE_UP_AT => crate::shell::guard::restart_after_fault("the dock cannot draw"),
                    _ => {}
                }
            }
        }
        self.frames += 1;
        if self.frames == 1 && crate::trace() && self.primary {
            crate::log("first frame presented");
        }
        self.start_up();
        if let Some(d) = self.resize_drag {
            let tip = format!("{} px", d.live_w.round() as i32);
            let anchor_x = self.window.left + (d.anchor_x * self.scale).round() as i32;
            let edge_y = self.env(&t, cfg).dock_edge_y();
            self.tooltip.show(gpu, &t, &tip, anchor_x, edge_y, cfg.edge, self.monitor, self.scale);
        }
        self.frame_ms = started.elapsed().as_secs_f32() * 1000.0;
        let interactive_moving = moving;
        let any_moving = interactive_moving || ambient_grad || ink_moving;
        if crate::trace() {
            let lifts: Vec<String> = self.lift.iter().map(|l| format!("{:.3}", l.value)).collect();
            crate::log(&format!("frame {} {:.2} ms moving={any_moving} by={anim_by:?} lift={lifts:?} glass_cached={}", self.frames, self.frame_ms, self.surface.glass_was_cached()));
        }
        if any_moving && !self.anim_timer {
            // Pace animations with a timer instead of posting back-to-back frame messages:
            // Win32 input messages (clicks, moves, wheel) always preempt WM_TIMER, and
            // `dirty()`/`dirty_own()` can still trigger an immediate frame on interaction.
            self.anim_timer = true;
            let ms = frame_interval_ms(interactive_moving, gpu.warp, self.on_battery);
            unsafe {
                let _ = SetTimer(Some(self.hwnd), T_FRAME, ms, None);
            }
        }
        self.schedule(cfg);
    }

    /// Queues what waits for the dock to be on screen (see `start_up_due`).
    fn start_up(&mut self) {
        if !start_up_due(self.started, self.frames > 0, self.primary, self.fullscreen) {
            return;
        }
        self.started = true;
        let hwnd = self.hwnd;
        let primary = self.primary;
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

    /// A timer for the next frame of any animated picture, while the dock can be seen.
    fn schedule_picture(&mut self, cfg: &Config) {
        let tucked = if cfg.minimal { self.reveal_zone.is_none() } else { cfg.slides() && self.shown.value <= 0.01 && self.shown.target <= 0.01 };
        let paused = self.fullscreen || self.session_locked || tucked || pulse::away::game_or_fullscreen_active();
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let due = (!paused)
            .then(|| {
                let slots = self.zones.iter().flatten().chain(self.inline_docks.iter().flat_map(|d| d.slots.iter()));
                slots.filter(|s| s.visible).filter_map(|s| s.w.frame_ms(&env)).min()
            })
            .flatten();
        let Some(ms) = due else {
            if self.picture_due.take().is_some() {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_PICTURE);
                }
            }
            return;
        };
        let ms = ms.max(16);
        let wanted = Instant::now() + Duration::from_millis(u64::from(ms));
        // Redraws for other reasons must not keep putting the next frame off.
        if rearm_tick(self.picture_due, wanted) {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), T_PICTURE, ms, None);
            }
            self.picture_due = Some(wanted);
        }
    }

    fn tell_unseen(&mut self, unseen: bool) {
        let inline = self.inline_docks.iter_mut().flat_map(|d| d.slots.iter_mut());
        for slot in self.zones.iter_mut().flatten().chain(inline) {
            slot.w.unseen(unseen);
        }
    }

    /// One coalescable timer for the soonest widget tick.
    fn schedule(&mut self, cfg: &Config) {
        self.schedule_picture(cfg);
        let tucked = if cfg.minimal { self.reveal_zone.is_none() } else { cfg.slides() && self.shown.value <= 0.01 && self.shown.target <= 0.01 };
        self.tell_unseen(self.fullscreen || self.session_locked || tucked || pulse::away::game_or_fullscreen_active());
        if self.fullscreen || self.session_locked {
            if self.tick_due.take().is_some() {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_TICK);
                }
            }
            return;
        }
        let pause_fast = tucked || pulse::away::game_or_fullscreen_active();
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let due = self
            .zones
            .iter()
            .flatten()
            .chain(self.inline_docks.iter().flat_map(|d| d.slots.iter()))
            .filter(|s| s.visible)
            .filter_map(|s| s.w.tick_ms(&env))
            .filter(|&ms| !pause_fast || ms >= 1000)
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
                let changed = s.w.notify(n, &s.env(&env));
                any |= changed;
                if changed && self.hover == Some((zi, i)) {
                    hovered = true;
                }
            }
        }
        for (idx, idock) in self.inline_docks.iter_mut().enumerate() {
            let zi = 100 + idx;
            for (i, s) in idock.slots.iter_mut().enumerate() {
                let changed = s.w.notify(n, &s.env(&env));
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

    fn zone_overflow(&self, zi: usize) -> f32 {
        if zi >= 3 {
            return 0.0;
        }
        (self.content_widths[zi] - self.inner_rects[zi].w).max(0.0)
    }

    fn zone_loop_len(&self, zi: usize) -> Option<f32> {
        if zi < 3 && self.scroll_loop && self.zone_overflow(zi) > 0.5 {
            Some(self.content_widths[zi] + SPACING)
        } else {
            None
        }
    }

    fn clamp_zone_scrolls(&mut self, cfg: &Config) {
        let on = cfg.capsules.custom_caps && cfg.capsules.scroll_enabled;
        for zi in 0..3 {
            let overflow = self.zone_overflow(zi);
            if !on || overflow <= 0.5 {
                self.zone_scroll[zi] = 0.0;
                self.zone_scroll_target[zi] = 0.0;
            } else if !self.scroll_loop {
                self.zone_scroll[zi] = self.zone_scroll[zi].clamp(0.0, overflow);
                self.zone_scroll_target[zi] = self.zone_scroll_target[zi].clamp(0.0, overflow);
            }
        }
        for idock in &mut self.inline_docks {
            let overflow = idock.overflow();
            if overflow <= 0.5 {
                idock.scroll = 0.0;
                idock.scroll_target = 0.0;
            } else {
                idock.scroll = idock.scroll.clamp(0.0, overflow);
                idock.scroll_target = idock.scroll_target.clamp(0.0, overflow);
            }
        }
    }

    fn map_zone_pt(&self, zi: usize, p: Pt) -> Option<Pt> {
        if zi >= 100 {
            let idock = self.inline_docks.get(zi - 100)?;
            let overflow = idock.overflow();
            if overflow <= 0.5 {
                return Some(p);
            }
            if !idock.inner.contains(p) {
                return None;
            }
            return Some(Pt { x: p.x + idock.scroll, y: p.y });
        }
        if zi >= 3 {
            return Some(p);
        }
        let overflow = self.zone_overflow(zi);
        if overflow <= 0.5 {
            return Some(p);
        }
        let inner = self.inner_rects[zi];
        if !inner.contains(p) {
            return None;
        }
        let vx = if let Some(loop_w) = self.zone_loop_len(zi) {
            let off = self.zone_scroll[zi].rem_euclid(loop_w);
            inner.x + ((p.x - inner.x) + off).rem_euclid(loop_w)
        } else {
            p.x + self.zone_scroll[zi]
        };
        Some(Pt { x: vx, y: p.y })
    }

    fn screen_hover_rect(&self, z: usize, i: usize, pt: Pt, env: &Env) -> Option<Rect> {
        let vp = self.map_zone_pt(z, pt)?;
        let s = self.slot_at(z, i).filter(|s| s.visible)?;
        let mut r = s.w.hover_rect(vp, s.content_rect(), &s.env(env))?;
        let overflow = self.zone_overflow(z);
        if z >= 100 {
            if let Some(idock) = self.inline_docks.get(z - 100) {
                if idock.overflow() > 0.5 {
                    r.x -= idock.scroll;
                }
            }
        } else if z < 3 && overflow > 0.5 && env.cfg.capsules.custom_caps && env.cfg.capsules.scroll_enabled {
            let inner = self.inner_rects[z];
            if let Some(lw) = self.zone_loop_len(z) {
                let off = self.zone_scroll[z].rem_euclid(lw);
                r.x -= off;
                if r.right() < inner.x {
                    r.x += lw;
                } else if r.x > inner.right() {
                    r.x -= lw;
                }
            } else {
                r.x -= self.zone_scroll[z];
            }
        }
        Some(r)
    }

    fn hit(&self, p: Pt) -> Option<(usize, usize)> {
        for (idx, idock) in self.inline_docks.iter().enumerate() {
            if !idock.rect.contains(p) {
                continue;
            }
            let Some(vp) = self.map_zone_pt(100 + idx, p) else {
                continue;
            };
            if let Some((i, _)) = idock.slots.iter().enumerate().find(|(_, s)| s.visible && s.rect.contains(vp)) {
                return Some((100 + idx, i));
            }
        }
        for (zi, z) in self.zones.iter().enumerate() {
            // Nothing to point at on a tucked-away part of a minimal dock.
            if self.minimal && self.reveal[shape::group(&self.capsules, zi)].target < 1.0 {
                continue;
            }
            let Some(vp) = self.map_zone_pt(zi, p) else {
                continue;
            };
            for (i, s) in z.iter().enumerate() {
                if s.visible && s.rect.contains(vp) {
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

    fn slot_at(&self, z: usize, i: usize) -> Option<&Slot> {
        if z >= 100 {
            self.inline_docks.get(z - 100).and_then(|d| d.slots.get(i))
        } else {
            self.zones.get(z).and_then(|v| v.get(i))
        }
    }

    fn slot_at_mut(&mut self, z: usize, i: usize) -> Option<&mut Slot> {
        if z >= 100 {
            self.inline_docks.get_mut(z - 100).and_then(|d| d.slots.get_mut(i))
        } else {
            self.zones.get_mut(z).and_then(|v| v.get_mut(i))
        }
    }

    fn layout_override(&self, cfg: &Config) -> layout::LayoutOverride {
        let live_resize = self
            .resize_drag
            .map(|d| (d.zone, d.live_w))
            .or_else(|| self.resize_anim.map(|(z, cur, _)| (z, cur)));
        let capsule_bounds = (!cfg.drag_resize_sync).then(|| [0, 1, 2].map(|zi| cfg.effective_capsule_bounds(&self.monitor_device, zi)));
        layout::LayoutOverride {
            live_resize,
            bar_width: cfg.effective_bar_width(&self.monitor_device),
            capsule_bounds,
            force_scroll: false,
        }
    }

    fn resize_hit(&self, p: Pt, cfg: &Config) -> Option<(Option<usize>, ResizeEdge, Rect)> {
        if !cfg.drag_resize || self.drag.is_some() || self.pressed.is_some() || self.preview.is_some() {
            return None;
        }
        for (idx, idock) in self.inline_docks.iter().enumerate() {
            let r = idock.rect;
            if p.y >= r.y && p.y <= r.bottom() {
                if (p.x - r.x).abs() <= RESIZE_HIT_PX {
                    return Some((Some(100 + idx), ResizeEdge::Left, r));
                }
                if (p.x - r.right()).abs() <= RESIZE_HIT_PX {
                    return Some((Some(100 + idx), ResizeEdge::Right, r));
                }
            }
        }
        let g = theme::resolve_glass(cfg.style, self.tokens.dark, Some(self.tokens.accent), &cfg.glass);
        // Without separate capsules there is one bar; any other shape listed is an inline
        // dock, handled above.
        let grips = if g.capsules { self.capsules.len() } else { 1 };
        for &(r, zi) in self.capsules.iter().take(grips) {
            if p.y < r.y || p.y > r.bottom() {
                continue;
            }
            let zone_key = if g.capsules { Some(zi) } else { None };
            if (p.x - r.x).abs() <= RESIZE_HIT_PX {
                return Some((zone_key, ResizeEdge::Left, r));
            }
            if (p.x - r.right()).abs() <= RESIZE_HIT_PX {
                return Some((zone_key, ResizeEdge::Right, r));
            }
        }
        None
    }

    fn apply_resize_bounds(min_f: &mut Option<f32>, max_f: &mut Option<f32>, w: f32, content_w: f32, min_lo: f32, max_lo: f32) {
        if w < content_w - 0.5 {
            *max_f = Some(w.max(max_lo));
            if min_f.is_some_and(|m| m > w) {
                *min_f = None;
            }
        } else {
            *min_f = Some(w.max(min_lo));
            if max_f.is_some_and(|m| m < w) {
                *max_f = None;
            }
        }
    }

    fn commit_resize(&self, d: ResizeDrag) {
        // The bar stops where its side zones would meet, so what is on screen is saved.
        let shown = d.zone.is_none().then(|| self.capsules.first().map(|c| c.0.w)).flatten();
        let w = shown.unwrap_or(d.live_w).round();
        // Dragged back out to the whole edge, it follows the screen's width again.
        let whole_edge = d.zone.is_none() && d.full_w.is_some_and(|full| w >= full - 0.5);
        let inline_id = d.zone.and_then(|z| (z >= 100).then(|| self.inline_docks.get(z - 100).map(|d| d.id.clone())).flatten());
        let device = self.monitor_device.clone();
        app::update_config(move |c| {
            if !c.drag_resize_sync && !device.trim().is_empty() {
                let mr = c.monitor_resizes.entry(device).or_default();
                if let Some(id) = inline_id {
                    mr.custom_docks.insert(id, w.max(80.0));
                    return;
                }
                match d.zone {
                    None => mr.bar_width = Some(w),
                    Some(1) => Self::apply_resize_bounds(&mut mr.min_center_width, &mut mr.max_center_width, w, d.content_w, 80.0, 200.0),
                    Some(0) => Self::apply_resize_bounds(&mut mr.min_left_width, &mut mr.max_left_width, w, d.content_w, 60.0, 100.0),
                    Some(2) => Self::apply_resize_bounds(&mut mr.min_right_width, &mut mr.max_right_width, w, d.content_w, 60.0, 100.0),
                    _ => {}
                }
                return;
            }
            if let Some(id) = inline_id {
                if let Some(cd) = c.custom_docks.iter_mut().find(|x| x.id == id) {
                    cd.width = Some(w.max(80.0));
                }
                return;
            }
            match d.zone {
                None => c.bar_width = (!whole_edge).then_some(w),
                Some(1) => {
                    c.capsules.custom_caps = true;
                    Self::apply_resize_bounds(&mut c.capsules.min_center_width, &mut c.capsules.max_center_width, w, d.content_w, 80.0, 200.0);
                }
                Some(0) => {
                    c.capsules.custom_caps = true;
                    Self::apply_resize_bounds(&mut c.capsules.min_left_width, &mut c.capsules.max_left_width, w, d.content_w, 60.0, 100.0);
                }
                Some(2) => {
                    c.capsules.custom_caps = true;
                    Self::apply_resize_bounds(&mut c.capsules.min_right_width, &mut c.capsules.max_right_width, w, d.content_w, 60.0, 100.0);
                }
                _ => {}
            }
        });
    }

    fn reset_resize_width(&self, zone: Option<usize>) {
        let inline_id = zone.and_then(|z| (z >= 100).then(|| self.inline_docks.get(z - 100).map(|d| d.id.clone())).flatten());
        let device = self.monitor_device.clone();
        app::update_config(move |c| {
            if !c.drag_resize_sync && !device.trim().is_empty() {
                if let Some(mr) = c.monitor_resizes.get_mut(&device) {
                    if let Some(id) = inline_id {
                        mr.custom_docks.remove(&id);
                    } else {
                        match zone {
                            None => mr.bar_width = None,
                            Some(1) => {
                                mr.min_center_width = None;
                                mr.max_center_width = None;
                            }
                            Some(0) => {
                                mr.min_left_width = None;
                                mr.max_left_width = None;
                            }
                            Some(2) => {
                                mr.min_right_width = None;
                                mr.max_right_width = None;
                            }
                            _ => {}
                        }
                    }
                    if mr.is_empty() {
                        c.monitor_resizes.remove(&device);
                    }
                }
                return;
            }
            if let Some(id) = inline_id {
                if let Some(cd) = c.custom_docks.iter_mut().find(|x| x.id == id) {
                    cd.width = None;
                }
                return;
            }
            match zone {
                None => c.bar_width = None,
                Some(1) => {
                    c.capsules.min_center_width = None;
                    c.capsules.max_center_width = None;
                }
                Some(0) => {
                    c.capsules.min_left_width = None;
                    c.capsules.max_left_width = None;
                }
                Some(2) => {
                    c.capsules.min_right_width = None;
                    c.capsules.max_right_width = None;
                }
                _ => {}
            }
        });
    }

    fn on_move(&mut self, p: Pt, gpu: &Gpu, cfg: &Config) {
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
        if let Some(mut d) = self.resize_drag {
            let raw_delta = match d.edge {
                ResizeEdge::Left => d.start_x - p.x,
                ResizeEdge::Right => p.x - d.start_x,
            };
            let delta = if d.symmetric { raw_delta * 2.0 } else { raw_delta };
            let win_w = (self.window.right - self.window.left) as f32 / self.scale;
            let min_w = if d.zone.is_none() { 160.0 } else if d.zone == Some(1) { 80.0 } else { 60.0 };
            let max_w = d.full_w.unwrap_or_else(|| (win_w - 24.0).min(d.limit_w)).max(min_w);
            let mut next_w = (d.start_w + delta).clamp(min_w, max_w);
            let shift_down = unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
            if !shift_down && (next_w - d.content_w).abs() <= 8.0 {
                next_w = d.content_w.clamp(min_w, max_w);
            }
            if (next_w - d.live_w).abs() < 0.25 && (p.x - d.anchor_x).abs() < 0.5 {
                return;
            }
            d.live_w = next_w;
            d.anchor_x = p.x;
            self.resize_drag = Some(d);
            self.dirty_own();
            return;
        }
        let rh = self.resize_hit(p, cfg);
        if rh != self.resize_hover {
            self.resize_hover = rh;
            self.dirty_own();
        }
        if rh.is_some() {
            if self.forget_hover(cfg) {
                self.dirty_own();
            }
            return;
        }
        if let Some(d) = self.drag.as_mut() {
            let started = !d.active && (p.x - d.start.x).hypot(p.y - d.start.y) > 6.0;
            d.active |= started;
            let (active, kind) = (d.active, d.kind);
            if started {
                self.forget_hover(cfg);
                self.tooltip.hide();
                self.release_press(cfg);
                self.lift_widget(kind, gpu, cfg);
                self.dirty_own();
            }
            if active {
                // Redraws only when the place it would land changes; the picture just moves.
                sprite::follow();
                if self.on_dock(p, cfg) {
                    let verdict = self.preview_at(kind, p.x, cfg);
                    self.say_refused(verdict, p, gpu, cfg);
                } else {
                    self.tooltip.hide();
                    self.clear_preview(cfg);
                }
                return;
            }
        }
        if let Some(kind) = self.pressed {
            let found = self
                .zones
                .iter()
                .enumerate()
                .find_map(|(zi, z)| z.iter().position(|s| s.w.kind() == kind).map(|si| (zi, si)))
                .or_else(|| {
                    self.inline_docks
                        .iter()
                        .enumerate()
                        .find_map(|(idx, d)| d.slots.iter().position(|s| s.w.kind() == kind).map(|si| (100 + idx, si)))
                });
            if let Some((z, i)) = found {
                let vp = if drags_items(kind) { self.map_zone_pt(z, p).unwrap_or(p) } else { p };
                let off = !self.on_dock(p, cfg);
                let t = self.tokens;
                let env = self.env(&t, cfg);
                let dragging = if let Some(s) = self.slot_at_mut(z, i) {
                    let cr = s.content_rect();
                    let was = s.w.dragging();
                    let mut redraw = if off && was { s.w.drag_off() } else { s.w.drag_move(vp, cr, &s.env(&env)) };
                    // Picked up just now: the slot empties as its picture appears.
                    redraw |= !was && s.w.dragging();
                    (s.w.dragging(), redraw)
                } else {
                    (false, false)
                };
                if dragging.0 {
                    self.carry_item((z, i), vp, gpu, cfg);
                    if self.forget_hover(cfg) {
                        self.tooltip.hide();
                    }
                    if drags_items(kind) {
                        self.show_item_hint(p, (z, i), gpu, cfg);
                    }
                    if dragging.1 {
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
                if let Some(s) = self.slot_at_mut(z, i) {
                    let cr = s.content_rect();
                    let _ = s.w.hover(None, cr, &s.env(&env));
                }
            }
            self.hover = h;
            redraw = true;
            self.tooltip.hide();
        }
        if let Some((z, i)) = h {
            let vp = if z < 3 { self.map_zone_pt(z, p).unwrap_or(p) } else { p };
            let env = unscrolled(self.env(&t, cfg), p, vp);
            if let Some(s) = self.slot_at_mut(z, i) {
                let cr = s.content_rect();
                redraw |= s.w.hover(Some(vp), cr, &s.env(&env));
            }
        }
        if self.hover_pt.map(|o| (o.x - p.x).abs() + (o.y - p.y).abs() > 2.0).unwrap_or(true) {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), T_TOOLTIP, 550, None);
            }
        }
        // The spotlight follows the pointer; the pill moves when what is under it does.
        redraw |= cfg.effects.spotlight && self.hover_pt != Some(p);
        if cfg.effects.sliding_pill && cfg.effects.hover_pill && !redraw {
            let under = h.and_then(|(z, i)| self.screen_hover_rect(z, i, p, &self.env(&t, cfg)));
            redraw = under != self.fx.pill.target();
        }
        self.hover_pt = Some(p);
        if redraw {
            self.dirty_own();
        }
    }

    /// Drops the hovered widget and tells it, so its hover effects (wave, lift, tilt,
    /// magnify) settle back instead of staying held. True when one was hovered.
    fn forget_hover(&mut self, cfg: &Config) -> bool {
        let Some((z, i)) = self.hover.take() else { return false };
        let t = self.tokens;
        let env = self.env(&t, cfg);
        if let Some(s) = self.slot_at_mut(z, i) {
            let cr = s.content_rect();
            s.w.hover(None, cr, &s.env(&env));
        }
        true
    }

    fn on_leave(&mut self, cfg: &Config) {
        self.forget_hover(cfg);
        if self.resize_hover.take().is_some() {
            self.dirty_own();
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
        self.preview.is_some() || self.drag.is_some_and(|d| d.active) || self.dragging_widget().is_some()
    }

    /// Whether `p` is on the dock or just past its inner edge, where a drag can be let go.
    fn on_dock(&self, p: Pt, cfg: &Config) -> bool {
        dnd::reaches(self.screen_at(p), self.window, self.monitor, cfg.edge, self.scale)
    }

    fn screen_at(&self, p: Pt) -> (i32, i32) {
        (self.window.left + (p.x * self.scale).round() as i32, self.window.top + (p.y * self.scale).round() as i32)
    }

    /// How far a zone's widgets are shown left of where they are laid out.
    fn scrolled_by(&self, z: usize) -> f32 {
        if z >= 100 {
            return self.inline_docks.get(z - 100).filter(|d| d.overflow() > 0.5).map_or(0.0, |d| d.scroll);
        }
        if z >= 3 || self.zone_overflow(z) <= 0.5 {
            return 0.0;
        }
        self.zone_loop_len(z).map_or(self.zone_scroll[z], |w| self.zone_scroll[z].rem_euclid(w))
    }

    /// Picks the whole widget up: a picture of it, under the pointer.
    fn lift_widget(&self, kind: Kind, gpu: &Gpu, cfg: &Config) {
        /// Room around the widget for what it draws past its edges, DIPs.
        const PAD_AROUND: f32 = 4.0;
        let found = self
            .zones
            .iter()
            .enumerate()
            .flat_map(|(z, v)| v.iter().map(move |s| (z, s)))
            .chain(self.inline_docks.iter().enumerate().flat_map(|(i, d)| d.slots.iter().map(move |s| (100 + i, s))))
            .find(|(_, s)| s.visible && s.w.kind() == kind);
        let Some((z, slot)) = found else { return };
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let look = cfg.look_ref(kind);
        let own = ink::styled(&t, &t, look);
        let slot_env = Env { t: &own, icon: widget_look::effective_icon(env.icon, look), ..env };
        let (r, content) = (slot.rect, slot.content_rect());
        let home = self.screen_at(Pt { x: r.cx() - self.scrolled_by(z), y: r.cy() });
        let size = (r.w + 2.0 * PAD_AROUND, r.h + 2.0 * PAD_AROUND);
        sprite::lift(gpu, self.hwnd, 'w', kind.id(), size, self.scale, home, |cv, _| {
            // No card behind it: the widget alone, its text shadowed to read on anything.
            cv.set_text_shadow(canvas::TextShadow::from_config(&cfg.text_shadow).map(|s| ink::shadow(s, own.text)));
            let at = Rect::new(PAD_AROUND, PAD_AROUND, r.w, r.h);
            widget_look::draw_backdrop(cv, at, look, &own);
            slot.w.draw(cv, Rect::new(at.x + content.x - r.x, at.y, content.w, content.h), &slot_env);
        });
    }

    /// Keeps the dragged item's picture under the pointer, making it on the first move.
    fn carry_item(&self, (z, i): (usize, usize), vp: Pt, gpu: &Gpu, cfg: &Config) {
        let Some(s) = self.slot_at(z, i) else { return };
        let Some(key) = s.w.drag_item() else { return };
        let tag = if s.w.kind() == Kind::Apps { 'a' } else { 't' };
        if sprite::carries(self.hwnd, tag, &key) {
            sprite::follow();
            return;
        }
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let env = s.env(&env);
        let cr = s.content_rect();
        let home = s.w.item_home(cr, &env, Some((s.w.kind(), vp, cr))).unwrap_or(vp);
        let home = self.screen_at(Pt { x: home.x - self.scrolled_by(z), y: home.y });
        let side = env.icon * 1.15 + 8.0;
        sprite::lift(gpu, self.hwnd, tag, &key, (side, side), self.scale, home, |cv, full| s.w.draw_item(cv, full, &env));
    }

    /// Lets the dragged item's picture go: to its cell, back where it came from, or away.
    fn settle_item(&self, kind: Kind, p: Pt, cfg: &Config) {
        let found = self
            .zones
            .iter()
            .enumerate()
            .flat_map(|(z, v)| v.iter().map(move |s| (z, s)))
            .chain(self.inline_docks.iter().enumerate().flat_map(|(i, d)| d.slots.iter().map(move |s| (100 + i, s))))
            .find(|(_, s)| s.w.kind() == kind);
        let Some((z, s)) = found else { return sprite::end() };
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let env = s.env(&env);
        let target = self.drop_target(p);
        match s.w.item_home(s.content_rect(), &env, target) {
            Some(home) => sprite::release(Some(self.screen_at(Pt { x: home.x - self.scrolled_by(z), y: home.y }))),
            // It went into another widget, which shows it from here on.
            None => sprite::end(),
        }
    }

    /// Says why a widget cannot be dropped here.
    fn say_refused(&mut self, verdict: dnd::Verdict, p: Pt, gpu: &Gpu, cfg: &Config) {
        if !matches!(verdict, dnd::Verdict::NoRoom | dnd::Verdict::Fixed) {
            self.tooltip.hide();
            return;
        }
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let (x, edge_y) = (env.to_screen(p).0, env.dock_edge_y());
        self.tooltip.show(gpu, &t, verdict.text(), x, edge_y, cfg.edge, self.monitor, self.scale);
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
        if self.resize_drag.take().is_some() {
            self.tooltip.hide();
            let t = self.tokens;
            self.relayout(&t, cfg);
            self.dirty_own();
        }
        // Only the dock the drag is on sends the picture home.
        let held = self.dragging_widget().is_some() || self.drag.is_some_and(|d| d.active);
        if let Some(kind) = self.dragging_widget() {
            let mut slots = self.zones.iter_mut().flatten().chain(self.inline_docks.iter_mut().flat_map(|d| d.slots.iter_mut()));
            if let Some(s) = slots.find(|s| s.w.kind() == kind) {
                s.w.drag_off();
            }
        }
        self.release_press(cfg);
        if self.drag.take().is_some_and(|d| d.active) {
            self.clear_preview(cfg);
        }
        if held {
            sprite::release(None);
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
        let Some(s) = self.slot_at(z, i) else { return };
        let Some(text) = s.w.tooltip(p, s.content_rect(), &s.env(&env)) else { return };
        let anchor = env.to_screen(Pt { x: p.x.clamp(s.rect.x, s.rect.right()), y: 0.0 });
        self.tooltip.show(gpu, &t, &text, anchor.0, env.dock_edge_y(), cfg.edge, self.monitor, self.scale);
    }

    /// The widget under `p`, with the point in its layout and its rectangle.
    fn drop_target(&self, p: Pt) -> Option<(Kind, Pt, Rect)> {
        let (z, i) = self.hit(p)?;
        let s = self.slot_at(z, i)?;
        Some((s.w.kind(), self.map_zone_pt(z, p).unwrap_or(p), s.content_rect()))
    }

    /// Says what letting go of a dragged item here would do. Draws the tooltip only when
    /// that changes.
    fn show_item_hint(&mut self, p: Pt, source: (usize, usize), gpu: &Gpu, cfg: &Config) {
        let target = self.drop_target(p);
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let hint = self.slot_at(source.0, source.1).and_then(|s| s.w.drop_hint(target, &s.env(&env)));
        let anchor = env.to_screen(Pt { x: p.x, y: 0.0 }).0;
        if hint == self.item_hint {
            return;
        }
        self.item_hint = hint;
        let Some(text) = hint else {
            self.tooltip.hide();
            return;
        };
        self.tooltip.show(gpu, &t, text, anchor, env.dock_edge_y(), cfg.edge, self.monitor, self.scale);
    }

    /// The widget holding a press, if it is dragging something of its own.
    fn dragging_widget(&self) -> Option<Kind> {
        let kind = self.pressed?;
        self.zones
            .iter()
            .flatten()
            .chain(self.inline_docks.iter().flat_map(|d| d.slots.iter()))
            .any(|s| s.w.kind() == kind && s.w.dragging())
            .then_some(kind)
    }

    /// Lets go of whatever the left button squashed.
    fn release_press(&mut self, cfg: &Config) {
        let mut redraw = self.fx.squash.up();
        if self.item_hint.take().is_some() {
            self.tooltip.hide();
        }
        if let Some(kind) = self.pressed.take() {
            let t = self.tokens;
            let env = self.env(&t, cfg);
            if let Some(s) = self
                .zones
                .iter_mut()
                .flatten()
                .chain(self.inline_docks.iter_mut().flat_map(|d| d.slots.iter_mut()))
                .find(|s| s.w.kind() == kind)
            {
                let cr = s.content_rect();
                redraw |= s.w.press(None, cr, &s.env(&env));
            }
        }
        if redraw {
            self.dirty_own();
        }
    }

    fn on_button_down(&mut self, p: Pt, cfg: &Config) {
        self.tooltip.hide();
        if let Some((zone, edge, r)) = self.resize_hit(p, cfg) {
            let now = Instant::now();
            let is_dbl = self
                .last_resize_click
                .is_some_and(|(t, z, e)| z == zone && e == edge && now.duration_since(t) <= Duration::from_millis(400));
            if is_dbl {
                self.last_resize_click = None;
                self.resize_drag = None;
                self.reset_resize_width(zone);
                return;
            }
            self.last_resize_click = Some((now, zone, edge));
            let pad_w = if cfg.capsules.custom_caps { cfg.capsules.capsule_pad.unwrap_or(PAD) } else { PAD };
            let content_w = match zone {
                Some(z) if z >= 100 => self.inline_docks.get(z - 100).map_or(r.w, |d| d.content_w + 2.0 * pad_w),
                _ => self.content_widths[zone.unwrap_or(1)] + 2.0 * pad_w,
            };
            let symmetric = zone.is_none() || zone == Some(1) || zone.is_some_and(|z| z >= 100);
            // Measured once, so neighbours keep their size instead of being squeezed. Docks
            // already touching or overlapping can only shrink.
            let floating = cfg.mode == DockMode::Floating;
            let width = (self.window.right - self.window.left) as f32 / self.scale;
            // The most a continuous bar can take: the edge less its margins and the custom
            // docks beside it.
            let bar_room = zone.is_none().then(|| {
                // Without separate capsules the layout uses the standard gap.
                let gap = GAP;
                let inset = match cfg.effective_shape() {
                    _ if floating => gap,
                    Shape::Flat => 0.0,
                    attached => shape::side_margin(attached),
                };
                let beside = |side: crate::config::InlineSide| -> f32 {
                    self.inline_docks.iter().filter(|d| d.placement == side && d.rect.w > 0.0).map(|d| d.rect.w + gap).sum()
                };
                layout::bar_room(width, inset, gap, beside(crate::config::InlineSide::Left), beside(crate::config::InlineSide::Right)).width
            });
            // A bar that is not floating snaps to all of it, and then follows the screen.
            let full_w = bar_room.filter(|_| !floating);
            let limit_w = match bar_room {
                Some(most) => most,
                None => {
                    let t = self.tokens;
                    // A continuous bar gives way to a growing custom dock, down to half the screen.
                    let separate = theme::resolve_glass(cfg.style, t.dark, Some(t.accent), &cfg.glass).capsules;
                    let bar_gives = self.capsules.first().filter(|_| !separate).map_or(0.0, |c| (c.0.w - width * 0.5).max(0.0));
                    r.w + layout::resize_room(&self.capsules, &self.env(&t, cfg), width, floating) + bar_gives
                }
            };
            // The width a drag snaps to: for a bar spanning the edge, the whole of it.
            let content_w = full_w.unwrap_or(content_w);
            self.resize_anim = None;
            self.resize_drag = Some(ResizeDrag {
                zone,
                limit_w,
                full_w,
                edge,
                start_x: p.x,
                anchor_x: p.x,
                start_w: r.w,
                content_w,
                live_w: r.w,
                symmetric,
            });
            unsafe {
                SetCapture(self.hwnd);
            }
            self.dirty_own();
            return;
        }
        if let Some((z, i)) = self.hit(p) {
            let Some(kind) = self.slot_at(z, i).map(|s| s.w.kind()) else { return };
            self.dismiss_start(kind, Btn::Left, cfg);
            let shift = Self::mods().shift;
            let mut redraw = false;
            if self.motion && cfg.effects.liquid_press {
                self.fx.dip.press(p, Instant::now());
                redraw = true;
            }
            let vp = if drags_items(kind) { self.map_zone_pt(z, p).unwrap_or(p) } else { p };
            let t = self.tokens;
            let env = self.env(&t, cfg);
            let motion = self.motion;
            let mut owns_drag = false;
            let Some(s) = self.slot_at_mut(z, i) else { return };
            let cr = s.content_rect();
            if !(shift && (kind == Kind::Apps || drags_items(kind))) && s.w.press(Some(vp), cr, &s.env(&env)) {
                owns_drag = drags_items(kind);
                self.pressed = Some(kind);
                redraw = true;
            } else if motion && cfg.effects.press_squish && s.w.press_whole() {
                self.fx.squash.down(kind);
                redraw = true;
            }
            if redraw {
                self.dirty_own();
            }
            // A press on a draggable app/tray icon drags that icon, unless Shift is held to move the whole widget.
            if (kind != Kind::Apps && !owns_drag) || shift {
                self.drag = Some(Drag { kind, start: p, active: false });
            }
            unsafe {
                SetCapture(self.hwnd);
            }
        }
    }

    /// Using a widget closes an open Start menu. The Start button's own left click is left
    /// alone: it sends the Windows key, which already closes it.
    fn dismiss_start(&self, kind: Kind, btn: Btn, cfg: &Config) {
        if kind == Kind::Start && btn == Btn::Left && !crate::bar::opts::Opts::read(cfg).start_opens_bar {
            return;
        }
        startmenu::dismiss();
    }

    fn on_button_up(&mut self, p: Pt, btn: Btn, cfg: &Config) {
        unsafe {
            let _ = ReleaseCapture();
        }
        if btn == Btn::Left {
            if let Some(d) = self.resize_drag.take() {
                self.tooltip.hide();
                if (d.live_w - d.start_w).abs() >= 1.0 {
                    self.commit_resize(d);
                } else {
                    let t = self.tokens;
                    self.relayout(&t, cfg);
                    self.dirty_own();
                }
                return;
            }
        }
        let dragged = self.dragging_widget();
        if let Some(kind) = dragged.filter(|_| btn == Btn::Left) {
            if !self.on_dock(p, cfg) {
                let mut slots = self.zones.iter_mut().flatten().chain(self.inline_docks.iter_mut().flat_map(|d| d.slots.iter_mut()));
                if let Some(s) = slots.find(|s| s.w.kind() == kind) {
                    s.w.drag_off();
                }
                if cfg.retracts() {
                    self.linger();
                }
            }
            self.settle_item(kind, p, cfg);
            let target = self.drop_target(p);
            let t = self.tokens;
            let env = self.env(&t, cfg);
            if let Some(s) = self
                .zones
                .iter_mut()
                .flatten()
                .chain(self.inline_docks.iter_mut().flat_map(|d| d.slots.iter_mut()))
                .find(|s| s.w.kind() == kind)
            {
                s.w.drop_item(target, &s.env(&env));
            }
        }
        self.release_press(cfg);
        if dragged.is_some() {
            // Another button ended it: the picture still has to go.
            sprite::release(None);
            self.dirty();
            return;
        }
        if let Some(d) = self.drag.take() {
            if d.active {
                if self.on_dock(p, cfg) {
                    self.preview_at(d.kind, p.x, cfg);
                } else {
                    self.clear_preview(cfg);
                    if cfg.retracts() {
                        self.linger();
                    }
                }
                let room = self.targets.as_ref().and_then(|t| t.gap).map(|g| (g.0, g.1));
                match self.take_drop(cfg) {
                    Some((kind, gap)) => {
                        sprite::release(room.map(|(z, r)| self.screen_at(Pt { x: r.cx() - self.scrolled_by(z), y: r.cy() })));
                        let inline_id = self.inline_id_for_gap(gap);
                        dnd::commit(inline_id, kind, gap);
                    }
                    None => sprite::release(None),
                }
                self.tooltip.hide();
                self.dirty();
                return;
            }
        }
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let hit = self.hit(p);
        let handled = match hit {
            Some((z, i)) => {
                let vp = if z < 3 { self.map_zone_pt(z, p).unwrap_or(p) } else { p };
                let env = unscrolled(env, p, vp);
                self.slot_at_mut(z, i).is_some_and(|s| {
                    let cr = s.content_rect();
                    s.w.click(vp, cr, btn, Self::mods(), &s.env(&env))
                })
            }
            None => false,
        };
        if handled {
            self.dirty();
        } else if btn == Btn::Right {
            let on = hit.and_then(|(z, i)| self.slot_at(z, i).map(|s| s.w.kind()));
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
        let mut dock = self.window;
        let head_px = (shape::pop_headroom(cfg) * self.scale).round() as i32;
        match cfg.edge {
            Edge::Bottom => dock.top += head_px,
            Edge::Top => dock.bottom -= head_px,
        }
        Some(startmenu::Origin {
            button: (x(slot.rect.x), x(slot.rect.right())),
            zone,
            dock,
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
        taskbar::hide_visible();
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
        let raw_zone = self.hit(p).map(|h| h.0).unwrap_or_else(|| {
            self.inline_docks
                .iter()
                .enumerate()
                .find(|(_, d)| d.rect.contains(p))
                .map(|(i, _)| 100 + i)
                .or_else(|| layout::zone_at(&self.capsules, p))
                .unwrap_or(2)
        });
        let zone = if raw_zone >= 100 { 1 } else { raw_zone.min(2) };
        let g = theme::resolve_glass(cfg.style, self.tokens.dark, Some(self.tokens.accent), &cfg.glass);
        let align_target = if raw_zone >= 100 {
            self.inline_docks.get(raw_zone - 100).map(|d| menu::AlignTarget::CustomDock(d.id.clone()))
        } else if g.capsules {
            Some(menu::AlignTarget::Zone(raw_zone.min(2)))
        } else {
            Some(menu::AlignTarget::Zone(1))
        };
        let t = self.tokens;
        let screen = self.env(&t, cfg).to_screen(p);
        let own = on.map(|k| self.widget_menu(k, cfg)).unwrap_or_default();
        let monitor = menu::Monitor { device: self.monitor_device.clone(), primary: self.primary };
        menu::show(on, own, zone, align_target, monitor, screen);
    }

    /// Shift+right-click: an item's own menu where it has one (pinned tray icons), else the
    /// dock's menu, over widgets and apps too, which never see the click.
    fn on_shift_right_up(&mut self, p: Pt, cfg: &Config) {
        unsafe {
            let _ = ReleaseCapture();
        }
        self.cancel_drag(cfg);
        self.tooltip.hide();
        if let Some((z, i)) = self.hit(p) {
            let vp = self.map_zone_pt(z, p).unwrap_or(p);
            let t = self.tokens;
            let env = unscrolled(self.env(&t, cfg), p, vp);
            if self.slot_at_mut(z, i).is_some_and(|s| {
                let cr = s.content_rect();
                s.w.shift_click(vp, cr, &s.env(&env))
            }) {
                return;
            }
        }
        self.show_menu_at(p, None, cfg);
    }

    fn on_wheel(&mut self, wp: WPARAM, lp: LPARAM, gpu: &Gpu, cfg: &Config, horizontal: bool) {
        let delta = ((wp.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
        let mut pt = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(self.hwnd, &mut pt);
        }
        let p = Pt { x: pt.x as f32 / self.scale, y: pt.y as f32 / self.scale };
        if self.hit(p).is_some() {
            startmenu::dismiss();
            startmenu::clear_dismissed();
        }
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let shift = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(windows::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT.0 as i32) } < 0;
        let scroll_first = horizontal || shift || cfg.capsules.wheel_priority == crate::config::WheelMode::ScrollFirst;
        let hovered_inline = self.inline_docks.iter().position(|d| d.rect.contains(p));
        let hovered_zone = layout::zone_at(&self.capsules, p);

        let try_scroll = |dock: &mut Self| -> bool {
            if let Some(idx) = hovered_inline {
                let idock = &mut dock.inline_docks[idx];
                let overflow = idock.overflow();
                if overflow <= 0.5 {
                    return false;
                }
                let step = crate::widgets::icon_cell(&env) * 2.0;
                let dx = if horizontal { delta * step } else { -delta * step };
                idock.scroll_target = (idock.scroll_target + dx).clamp(0.0, overflow);
                dock.dirty();
                return true;
            }
            if !cfg.capsules.custom_caps || !cfg.capsules.scroll_enabled {
                return false;
            }
            let Some(zi) = hovered_zone else {
                return false;
            };
            let overflow = dock.zone_overflow(zi);
            if overflow <= 0.5 {
                return false;
            }
            let step = crate::widgets::icon_cell(&env) * 2.0;
            let dx = if horizontal { delta * step } else { -delta * step };
            dock.zone_scroll_target[zi] += dx;
            if !dock.scroll_loop {
                dock.zone_scroll_target[zi] = dock.zone_scroll_target[zi].clamp(0.0, overflow);
            }
            dock.dirty();
            true
        };

        if scroll_first && try_scroll(self) {
            return;
        }
        if let Some((z, i)) = self.hit(p) {
            let vp = self.map_zone_pt(z, p).unwrap_or(p);
            if self.slot_at_mut(z, i).is_some_and(|s| {
                let cr = s.content_rect();
                s.w.wheel(delta, vp, cr, &s.env(&env))
            }) {
                self.dirty();
                if self.tooltip.is_visible() {
                    self.show_tooltip(gpu, cfg);
                }
                return;
            }
        }
        if !scroll_first {
            let _ = try_scroll(self);
        }
    }

    fn enter_fullscreen(&mut self, gpu: &Gpu, cfg: &Config, owner: Option<isize>) {
        self.fullscreen = true;
        self.fullscreen_hwnd = owner;
        pulse::away::set_fullscreen((self.monitor.left, self.monitor.top), true);
        self.tell_unseen(true);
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
        crate::alerts::refresh_if_any();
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
        // A GPU rebuild while hidden drops the backdrop and does not load another.
        self.load_backdrop_if_needed();
        self.sync_live(gpu, cfg);
        self.move_window(cfg);
        if cfg.reserves() || self.primary {
            self.watch_work_area(WORK_AREA_SOON_MS);
        }
        self.notify_all(&Note::WindowsChanged, cfg);
        crate::alerts::refresh_if_any();
        self.dirty();
        self.schedule(cfg);
    }

    /// Reconciles `self.fullscreen` with the actual foreground/monitor state, matching
    /// Windows native taskbar behavior across exclusive D3D, borderless games, Alt+Tab,
    /// Start menu over fullscreen, and multi-monitor setups.
    fn sync_fullscreen(&mut self, gpu: &Gpu, cfg: &Config, abn_hint: Option<bool>) {
        let cfg = &*cfg.for_monitor(&self.monitor_device);
        let fg = unsafe { GetForegroundWindow() };
        self.apply_fullscreen(gpu, cfg, abn_hint, fg);
        self.sync_behind(fg, cfg);
        self.keep_on_top(fg);
    }

    fn apply_fullscreen(&mut self, gpu: &Gpu, cfg: &Config, abn_hint: Option<bool>, fg: HWND) {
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
        let cfg = &*cfg.for_monitor(&self.monitor_device);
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
                // A hidden dock draws nothing, so this is its only chance to start up.
                self.start_up();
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
                    T_PICTURE => {
                        self.picture_due = None;
                        unsafe {
                            let _ = KillTimer(Some(self.hwnd), T_PICTURE);
                        }
                        self.dirty_own();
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
                        if self.fullscreen || self.session_locked || pulse::away::game_or_fullscreen_active() {
                            self.set_live_timer(None);
                        } else {
                            self.on_battery = !crate::sensors::power::read().ac;
                            // Follow a power source change.
                            self.set_live_timer(Some(live::poll_ms(self.on_battery, cfg.live_fps)));
                            let tucked = !cfg.minimal && cfg.slides() && self.shown.value <= 0.01 && self.shown.target <= 0.01;
                            if tucked {
                                // Dock is retracted off-screen; no need to capture desktop frames.
                            } else if self.live.is_none() {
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
                    T_TASKBAR_REASSERT => {
                        if self.reassert_left <= 1 {
                            self.reassert_left = 0;
                            unsafe {
                                let _ = KillTimer(Some(self.hwnd), T_TASKBAR_REASSERT);
                            }
                            taskbar::reassert();
                        } else {
                            self.reassert_left -= 1;
                            taskbar::hide_visible();
                        }
                    }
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
            WM_SETCURSOR => {
                if self.resize_drag.is_some() || self.resize_hover.is_some() {
                    unsafe {
                        if let Ok(c) = LoadCursorW(None, IDC_SIZEWE) {
                            SetCursor(Some(c));
                        }
                    }
                    return Some(LRESULT(1));
                }
                None
            }
            WM_MOUSEMOVE => {
                let p = self.pt(lp);
                self.on_move(p, gpu, cfg);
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
                    let btn = if msg == WM_RBUTTONDOWN { Btn::Right } else { Btn::Middle };
                    if let Some(kind) = self.hit(p).and_then(|(z, i)| self.slot_at(z, i)).map(|s| s.w.kind()) {
                        self.dismiss_start(kind, btn, cfg);
                    }
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let p = self.pt(lp);
                self.on_button_up(p, Btn::Left, cfg);
                startmenu::clear_dismissed();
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
                startmenu::clear_dismissed();
                Some(LRESULT(0))
            }
            WM_MBUTTONUP => {
                let p = self.pt(lp);
                self.on_button_up(p, Btn::Middle, cfg);
                startmenu::clear_dismissed();
                Some(LRESULT(0))
            }
            // Something else took the pointer mid-drag (releasing it ourselves is not seen
            // here: the app state is already borrowed then).
            WM_CAPTURECHANGED => {
                self.cancel_drag(cfg);
                Some(LRESULT(0))
            }
            WM_MOUSEWHEEL => {
                self.on_wheel(wp, lp, gpu, cfg, false);
                Some(LRESULT(0))
            }
            WM_MOUSEHWHEEL => {
                self.on_wheel(wp, lp, gpu, cfg, true);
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
                // Awake again: what fell due meanwhile.
                crate::schedule::poke();
                // Every dock gets the message; this does nothing new the second time.
                widgets::battery_watch::power_changed(cfg);
                self.notify_all(&Note::Power, cfg);
                Some(LRESULT(1))
            }
            WM_TIMECHANGE => {
                crate::schedule::poke();
                None
            }
            WM_SETTINGCHANGE => {
                crate::sys::refresh_cached_settings();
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
            0x0320 /* WM_DWMCOLORIZATIONCOLORCHANGED */ | 0x031A /* WM_THEMECHANGED */ => {
                crate::sys::refresh_cached_settings();
                self.dirty();
                None
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                crate::sys::refresh_cached_settings();
                self.sync_fullscreen(gpu, cfg, None);
                crate::alerts::refresh_if_any();
                if msg == WM_DISPLAYCHANGE {
                    taskbar::reassert();
                    if self.primary {
                        self.reassert_left = 6;
                        unsafe {
                            let _ = SetTimer(Some(self.hwnd), T_TASKBAR_REASSERT, 250, None);
                        }
                    }
                }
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
                crate::sys::refresh_cached_settings();
                match wp.0 as u32 {
                    7 => self.session_locked = true,  // WTS_SESSION_LOCK
                    8 => self.session_locked = false, // WTS_SESSION_UNLOCK
                    _ => {}
                }
                if matches!(wp.0 as u32, 7 | 8) {
                    pulse::away::set_locked(self.session_locked);
                    self.tell_unseen(self.session_locked || self.fullscreen);
                    crate::alerts::refresh_if_any();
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
        let cfg = &*cfg.for_monitor(&self.monitor_device);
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
        let cfg = &*cfg.for_monitor(&self.monitor_device);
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
        let cfg = &*cfg.for_monitor(&self.monitor_device);
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let centre = env.anchor(Rect::new(0.0, 0.0, (self.window.right - self.window.left) as f32 / self.scale, 0.0));
        let zone_scrolls: [f32; 3] = std::array::from_fn(|zi| {
            let overflow = self.zone_overflow(zi);
            let scrolled = cfg.capsules.custom_caps && cfg.capsules.scroll_enabled && overflow > 0.5;
            if let Some(lw) = self.zone_loop_len(zi) {
                self.zone_scroll[zi].rem_euclid(lw)
            } else if scrolled {
                self.zone_scroll[zi]
            } else {
                0.0
            }
        });
        let zones = &self.zones;
        let inline_docks = &self.inline_docks;
        let anchor = |k: Kind| {
            for (zi, z) in zones.iter().enumerate() {
                for s in z {
                    if s.visible && s.w.kind() == k {
                        let mut r = s.content_rect();
                        r.x -= zone_scrolls[zi];
                        return Some(env.anchor(r));
                    }
                }
            }
            for idock in inline_docks {
                let scroll_off = if idock.overflow() > 0.5 { idock.scroll } else { 0.0 };
                for s in &idock.slots {
                    if s.visible && s.w.kind() == k {
                        let mut r = s.content_rect();
                        r.x -= scroll_off;
                        return Some(env.anchor(r));
                    }
                }
            }
            Some(centre)
        };
        self.panel.service(gpu, &env, &anchor);
    }

    pub fn owns_panel(&self, hwnd: HWND) -> bool {
        self.panel.hwnd() == Some(hwnd)
    }

    /// Messages for the panel window.
    pub fn panel_message(&mut self, gpu: &Gpu, cfg: &Config, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let cfg = &*cfg.for_monitor(&self.monitor_device);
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
        let cfg = &*cfg.for_monitor(&self.monitor_device);
        let t = self.tokens;
        let env = self.env(&t, cfg);
        self.zones
            .iter()
            .flatten()
            .chain(self.inline_docks.iter().flat_map(|d| d.slots.iter()))
            .find(|s| s.w.kind() == k)
            .map(|s| s.w.menu(&env))
            .unwrap_or_default()
    }

    /// Opens the popup of the widget `k` on this dock, as a click on it would. False when
    /// this dock does not show it.
    pub fn open_widget_popup(&mut self, k: Kind, cfg: &Config) -> bool {
        let cfg = &*cfg.for_monitor(&self.monitor_device);
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let slot = self
            .zones
            .iter_mut()
            .flatten()
            .chain(self.inline_docks.iter_mut().flat_map(|d| d.slots.iter_mut()))
            .find(|s| s.w.kind() == k && s.visible);
        let Some(s) = slot else { return false };
        let cr = s.content_rect();
        let at = Pt { x: cr.cx(), y: cr.cy() };
        if s.w.click(at, cr, widgets::Btn::Left, widgets::Mods { shift: false, ctrl: false }, &s.env(&env)) {
            self.dirty();
        }
        true
    }

    pub fn monitor_device(&self) -> &str {
        &self.monitor_device
    }

    pub fn widget_menu_pick(&mut self, k: Kind, id: u32, cfg: &Config) {
        let cfg = &*cfg.for_monitor(&self.monitor_device);
        let t = self.tokens;
        let env = self.env(&t, cfg);
        if let Some(s) = self
            .zones
            .iter_mut()
            .flatten()
            .chain(self.inline_docks.iter_mut().flat_map(|d| d.slots.iter_mut()))
            .find(|s| s.w.kind() == k)
        {
            if s.w.menu_pick(id, &env) {
                self.dirty();
            }
        }
    }

    pub fn monitor_rect(&self) -> RECT {
        self.monitor
    }

    pub fn kinds(&self) -> Vec<Kind> {
        self.zones
            .iter()
            .flatten()
            .chain(self.inline_docks.iter().flat_map(|d| d.slots.iter()))
            .map(|s| s.w.kind())
            .collect()
    }
}

/// The PC is locked.
pub fn session_locked() -> bool {
    pulse::away::locked()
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
                    // The song's colours are on every dock and popup, with or without a
                    // media widget to ask for a redraw.
                    if a.cfg.glass.gradient_from_music && matches!(ev, Event::Media(_) | Event::Artwork { .. }) {
                        app::redraw();
                    }
                    let ev = match ev {
                        Event::Card(alert) => return crate::alerts::receive(alert),
                        ev => ev,
                    };
                    if let Event::Alert { title, ref message, icon } = ev {
                        widgets::ui::alert_dialog(title, message, icon);
                        return;
                    }
                    // The app index was read; deferred, so an open Command Bar takes it first.
                    if matches!(&ev, Event::Data { kind: Kind::Search, data } if data.is::<()>()) {
                        app::defer(crate::bar::app_pins::index_ready);
                    }
                    // An import ran on a worker: the reminders look at the new events, with or
                    // without a clock on a dock.
                    if matches!(&ev, Event::Data { data, .. } if data.is::<widgets::calendar::ImportResult>()) {
                        crate::schedule::poke();
                    }
                    if let Event::Update(ref st) = ev {
                        a.update.receive(st.clone());
                        // A version not announced before puts the update widget on the dock.
                        if let crate::update::Status::Available(rel) = st {
                            if rel.version != a.cfg.update_announced {
                                let version = rel.version.clone();
                                app::update_config(move |c| {
                                    c.place_update_widget(&version);
                                });
                            }
                        }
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
            taskbar::hide_visible();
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
            if pulse::away::sync_global_fullscreen(|h| monitor_of(Some(h))) {
                let active = pulse::away::game_or_fullscreen_active();
                for d in std::iter::once(&mut a.dock).chain(a.extra.iter_mut()) {
                    d.sync_live(&a.gpu, &a.cfg);
                    if !active && !d.fullscreen {
                        d.dirty_own();
                    }
                }
                if active {
                    a.window.pause();
                }
            } else if pulse::away::any_fullscreen() {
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
            if msg == WM_APP_APPBAR {
                if pulse::away::sync_global_fullscreen(|h| monitor_of(Some(h))) {
                    let active = pulse::away::game_or_fullscreen_active();
                    for d in std::iter::once(&mut a.dock).chain(a.extra.iter_mut()) {
                        d.sync_live(&a.gpu, &a.cfg);
                        if !active && !d.fullscreen {
                            d.dirty_own();
                        }
                    }
                    if active {
                        a.window.pause();
                    }
                } else if pulse::away::any_fullscreen() {
                    a.window.pause_if_hidden();
                }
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
    fn a_fullscreen_app_at_start_does_not_hold_back_the_other_docks() {
        // Primary dock hidden before its first frame: start up anyway.
        assert!(start_up_due(false, false, true, true));
        // Otherwise wait for the first frame, and start only once.
        assert!(!start_up_due(false, false, true, false));
        assert!(!start_up_due(false, false, false, true));
        assert!(start_up_due(false, true, false, false));
        assert!(!start_up_due(true, true, true, false));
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

    #[test]
    fn ambient_gradients_pace_slower_than_interactive_motion() {
        assert_eq!(frame_interval_ms(true, false, false), 12);
        assert_eq!(frame_interval_ms(true, true, false), 33);
        assert_eq!(frame_interval_ms(false, false, false), 33);
        assert_eq!(frame_interval_ms(false, false, true), 50);
        assert_eq!(frame_interval_ms(false, true, false), 66);
        assert_eq!(frame_interval_ms(false, true, true), 100);
    }
}
