//! Interactive popover above (or below) the dock: one at a time, opened by a widget click.
//!
//! A widget opens one from `Widget::click` with `panel::open(kind, Box::new(MyPanel { .. }))`.
//! Widget and panel usually share state through `Rc<RefCell<..>>` (single UI thread). The
//! panel window takes keyboard focus and closes on Esc, on a click outside it, when it loses
//! activation, or when its widget is clicked again.
//!
//! Inside panel callbacks `env.hwnd` and `env.window` describe the panel window, so
//! `env.to_screen` maps panel coordinates for menus. Shell calls still go through
//! `app::defer`. Call `panel::refresh()` when shared state changed outside the panel.

use std::cell::RefCell;
use std::time::Instant;

use super::song_tint;

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, ScreenToClient, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Config, Edge, Style};
use crate::render::{backdrop, glass, live, Canvas, Gpu, Pt, Rect, Surface};
use crate::shell::gaps;
use crate::theme;
use crate::widgets::{Btn, Env, Kind, Mods, Note};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Nothing changed.
    None,
    /// Redraw the panel (its size is re-read too).
    Redraw,
    Close,
}

impl Reply {
    pub fn redraw(changed: bool) -> Reply {
        if changed { Reply::Redraw } else { Reply::None }
    }
}

/// Content of a popover. `r` is the content rectangle in panel DIPs; pointer positions use
/// the same coordinates.
pub trait Panel {
    /// Content size in DIPs (the card around it is added by the host).
    fn size(&self, env: &Env) -> (f32, f32);
    /// Magnification on top of the monitor scale. A panel above 1.0 or below it is also
    /// kept small enough to fit the screen.
    fn zoom(&self, _env: &Env) -> f32 {
        1.0
    }
    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env);
    /// Button released over the content.
    fn click(&mut self, _at: Pt, _r: Rect, _btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        Reply::None
    }
    /// Left button pressed (start of a slider drag, for example).
    fn press(&mut self, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        Reply::None
    }
    /// Pointer moved with the left button held after `press`.
    fn drag(&mut self, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        Reply::None
    }
    /// Left button released after `press` (called even when released outside `r`).
    fn release(&mut self, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        Reply::None
    }
    /// A press will not be released here: something else took the pointer, or another
    /// button interrupted it.
    fn cancel(&mut self, _env: &Env) -> Reply {
        Reply::None
    }
    /// `at` is None when the pointer left the panel.
    fn hover(&mut self, _at: Option<Pt>, _r: Rect, _env: &Env) -> Reply {
        Reply::None
    }
    fn wheel(&mut self, _delta: f32, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        Reply::None
    }
    /// Key down (virtual-key code). Returning `Reply::None` for Esc closes the panel.
    fn key(&mut self, _vk: u16, _mods: Mods, _env: &Env) -> Reply {
        Reply::None
    }
    /// Typed character (WM_CHAR), control characters excluded.
    fn char(&mut self, _c: char, _env: &Env) -> Reply {
        Reply::None
    }
    /// Same notifications widgets get (events, ticks, settings, power...).
    fn notify(&mut self, _n: &Note, _env: &Env) -> Reply {
        Reply::None
    }
    /// Whether the panel should close when its window loses activation (`WA_INACTIVE`).
    fn should_close_on_deactivate(&mut self) -> bool {
        true
    }
    /// Milliseconds until the panel next needs `Note::Tick`, or None.
    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        None
    }
    /// True while the panel animates (redrawn at ~30-60 fps until false).
    fn animating(&self) -> bool {
        false
    }
    /// True when the panel's active animations are purely ambient (e.g. style preview cards),
    /// allowing a gentler frame cadence without affecting interactive responsiveness.
    fn ambient_only(&self) -> bool {
        false
    }
    /// Told before each draw whether frames are being held back (a fullscreen app, a covered
    /// window). A highlight that would glide to its new place must be drawn there at once.
    fn hold_motion(&mut self, _held: bool) {}
    /// Advance per-frame animations (called at ~60 fps while `animating()`). Return true to redraw.
    fn step(&mut self, _env: &Env) -> bool {
        false
    }
    /// False for hover panels (previews): the panel never takes focus from the user's app,
    /// gets no keyboard input, and is closed by its widget (`panel::close`) or a click outside.
    fn activates(&self) -> bool {
        true
    }
    /// Called once when the panel closes (save edits here).
    fn closed(&mut self, _env: &Env) {}
    /// Screen x to centre a widget's panel on, when it belongs to one part of the widget.
    fn anchor_x(&self) -> Option<i32> {
        None
    }
    /// True for chrome that follows the theme setting (Light/Dark/System and the dock
    /// style) instead of the wallpaper behind the dock: the menu and the customize window.
    fn own_theme(&self) -> bool {
        false
    }
    /// True when this panel wants a solid surface even when `panel_glass` is enabled.
    fn force_solid(&self, _env: &Env) -> bool {
        false
    }
    /// Optional per-panel glass overrides applied on top of the dock's resolved glass.
    fn glass_override(&self, _env: &Env) -> Option<crate::config::GlassOverrides> {
        None
    }
    /// Corner radius of the popover in DIPs.
    fn corner_radius(&self, _env: &Env) -> f32 {
        theme::RADIUS
    }
    /// Minimum content size in DIPs when resizable as a standalone window (`None` = fixed size).
    fn min_size(&self) -> Option<(f32, f32)> {
        None
    }
    /// True if a press at `at` (in panel DIPs) should drag-move the window (`HTCAPTION`).
    fn caption_hit(&self, _at: Pt, _r: Rect, _env: &Env) -> bool {
        false
    }
    /// Window title shown in Alt+Tab and the taskbar for standalone windows.
    fn title(&self) -> &'static str {
        "SuiDock"
    }
    /// The standalone window can no longer be seen (minimised, session locked, or behind a
    /// fullscreen app): let go of whatever follows the user, such as an audio capture.
    fn pause(&mut self) {}
    /// The tick is a steady clock, which redraws must not restart: restarting it on every
    /// frame would hold it off for as long as frames keep coming.
    fn steady_tick(&self) -> bool {
        false
    }
    /// Called when the standalone window is resized by the user.
    fn resized(&mut self, _size: (f32, f32), _env: &Env) {}
}

/// Where a panel opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Beside the widget, toggled by clicking the widget again.
    Widget(Kind),
    /// At a screen point (a context menu), growing away from the dock edge.
    Point(i32, i32),
    /// Centred in the space the dock leaves on its monitor (a modal window).
    Center,
}

enum Request {
    Open(Place, Box<dyn Panel>),
    #[allow(dead_code)]
    Close,
    Refresh,
}

thread_local! {
    static REQUESTS: RefCell<Vec<Request>> = const { RefCell::new(Vec::new()) };
    static WIN_REQUESTS: RefCell<Vec<Request>> = const { RefCell::new(Vec::new()) };
}

/// Opens `p` for widget `kind` (toggles closed when that widget's panel is already open).
pub fn open(kind: Kind, p: Box<dyn Panel>) {
    open_place(Place::Widget(kind), p);
}

/// Opens `p` as a context menu at the screen point `at`.
pub fn open_at(at: (i32, i32), p: Box<dyn Panel>) {
    open_place(Place::Point(at.0, at.1), p);
}

/// Opens `p` centred on the dock's monitor.
#[allow(dead_code)]
pub fn open_modal(p: Box<dyn Panel>) {
    open_place(Place::Center, p);
}

/// Opens `p` as a standalone movable/resizable window.
pub fn open_window(p: Box<dyn Panel>) {
    WIN_REQUESTS.with(|r| r.borrow_mut().push(Request::Open(Place::Center, p)));
    crate::app::redraw();
}

fn open_place(place: Place, p: Box<dyn Panel>) {
    REQUESTS.with(|r| r.borrow_mut().push(Request::Open(place, p)));
    crate::app::redraw();
}

#[allow(dead_code)]
pub fn close() {
    REQUESTS.with(|r| r.borrow_mut().push(Request::Close));
    crate::app::redraw();
}

/// Redraws the open panel or standalone window (after shared state changed outside it).
pub fn refresh() {
    REQUESTS.with(|r| r.borrow_mut().push(Request::Refresh));
    WIN_REQUESTS.with(|r| r.borrow_mut().push(Request::Refresh));
    crate::app::redraw();
}

/// Room around the card for its shadow, DIPs.
const MARGIN: f32 = 16.0;
const BACKDROP_MARGIN: i32 = 48;
/// Distance between the card and the dock, DIPs.
const GAP: f32 = 8.0;
const T_TICK: usize = 1;
const T_FRAME: usize = 2;
const T_LIVE: usize = 3;
const EDGE_INSET: i32 = 2;

fn valid_uv(capture: RECT, monitor: RECT) -> [f32; 4] {
    let (w, h) = ((capture.right - capture.left).max(1) as f32, (capture.bottom - capture.top).max(1) as f32);
    let edge = |on: bool| if on { EDGE_INSET } else { 0 };
    let left = (monitor.left - capture.left).max(0) + edge(capture.left < monitor.left);
    let top = (monitor.top - capture.top).max(0) + edge(capture.top < monitor.top);
    let right = capture.right.min(monitor.right) - capture.left - edge(capture.right > monitor.right);
    let bottom = capture.bottom.min(monitor.bottom) - capture.top - edge(capture.bottom > monitor.bottom);
    [left as f32 / w, top as f32 / h, right as f32 / w, bottom as f32 / h]
}

struct Cur {
    place: Place,
    p: Box<dyn Panel>,
    anchor: (i32, i32),
    size: (f32, f32),
    /// Applied zoom, after fitting; the panel's scale is the monitor scale times this.
    zoom: f32,
    window: RECT,
    tracking: bool,
    down: bool,
    tick_due: Option<u32>,
    frame_timer_ms: Option<u32>,
    user_placed: bool,
    dpi_scale: Option<f32>,
}

#[derive(Default)]
pub struct Host {
    hwnd: Option<HWND>,
    surface: Option<Surface>,
    cur: Option<Cur>,
    last_closed: Option<(Kind, Instant)>,
    dirty: bool,
    high_surrogate: Option<u16>,
    standalone: bool,
    placing: bool,
    params: glass::Params,
    /// How far the animated gradient has run, and when it last advanced.
    grad_phase: f32,
    grad_last: Option<Instant>,
    /// The popup on screen shows a moving gradient, so it needs frames of its own.
    grad_moving: bool,
    song_tint: song_tint::SongTint,
    backdrop: Option<backdrop::Backdrop>,
    backdrop_key: String,
    backdrop_lum: Option<f32>,
    backdrop_dark: bool,
    live: Option<live::LiveCapture>,
    live_excluded: bool,
    live_timer: Option<u32>,
    live_backoff: live::LiveBackoff,
    live_monitor: RECT,
    last_live_poll: Option<Instant>,
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Every dock has its own panel window and App owns the standalone window host.
    let r = crate::shell::guard::contain("a popup message", || {
        crate::app::with(|a| {
            if a.window.hwnd() == Some(hwnd) {
                return a.window_message(msg, wp, lp);
            }
            let dock = std::iter::once(&mut a.dock).chain(a.extra.iter_mut()).find(|d| d.owns_panel(hwnd))?;
            dock.panel_message(&a.gpu, &a.cfg, msg, wp, lp)
        })
        .flatten()
    })
    .flatten();
    crate::app::run_deferred();
    match r {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Monitor and work-area rectangles of the monitor under `pt`.
fn monitor_and_work(pt: POINT) -> Option<(RECT, RECT)> {
    unsafe {
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(mon, &mut mi).as_bool().then_some((mi.rcMonitor, mi.rcWork))
    }
}

fn cursor_position() -> Option<POINT> {
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt) }.ok()?;
    Some(pt)
}

/// The point that picks a centred panel's monitor: the middle of where it already is
/// (`window`, all zero before it is first placed), else the pointer. A redraw must not take
/// an open window to whichever monitor the pointer has wandered to.
fn home_point(window: RECT, cursor: Option<POINT>) -> Option<POINT> {
    if window == RECT::default() {
        return cursor;
    }
    Some(POINT { x: (window.left + window.right) / 2, y: (window.top + window.bottom) / 2 })
}

/// `want`, reduced so a card of `size` DIPs fits in `room` physical pixels.
fn fit_zoom(want: f32, size: (f32, f32), room: (i32, i32), scale: f32) -> f32 {
    let fit = |len: f32, room: i32| room.max(0) as f32 / (len * scale).max(1.0);
    want.min(fit(size.0, room.0)).min(fit(size.1, room.1)).max(0.5)
}

/// `size` DIPs cut down to `room` physical pixels, but never below `min`.
fn fit_size(size: (f32, f32), min: (f32, f32), room: (i32, i32), scale: f32) -> (f32, f32) {
    let fit = |len: f32, min: f32, room: i32| len.min((room as f32 / scale).floor()).max(min);
    (fit(size.0, min.0, room.0), fit(size.1, min.1, room.1))
}

/// Glass for a popup: the dock's, with the popups' own frost, then the panel's overrides.
fn popup_glass(cfg: &Config, dark: bool, accent: theme::C, own: Option<&crate::config::GlassOverrides>) -> theme::Glass {
    let mut g = theme::resolve_glass(cfg.style, dark, Some(accent), &cfg.glass);
    g.frost = cfg.panel_frost;
    match own {
        Some(ov) => theme::apply_glass_overrides(g, ov, Some(accent)),
        None => g,
    }
}

/// Turns `g` into an opaque card of `base` colour with its tint colours washed over it,
/// light enough that text stays readable.
#[allow(clippy::redundant_closure_call)] // `mix` also maps the optional tints.
fn wash_over(g: &mut theme::Glass, base: theme::C) {
    let strength = (g.tint.a * 1.2).clamp(0.14, 0.42);
    let mix = |c: theme::C| {
        let to = |from: f32, to: f32| from + (to - from) * strength;
        theme::C { r: to(base.r, c.r), g: to(base.g, c.g), b: to(base.b, c.b), a: 1.0 }
    };
    g.tint = mix(g.tint);
    g.tint2 = g.tint2.map(mix);
    g.tint3 = g.tint3.map(mix);
    g.tint4 = g.tint4.map(mix);
    g.solid = true;
}

/// Top-left corner of a context menu's card, in screen pixels. A corner of the `card` sits at
/// the pointer: to its right and away from the dock edge, flipped to the other side where
/// that would leave `bounds`, and kept inside them where neither side has room.
fn menu_origin(at: (i32, i32), card: (i32, i32), bounds: RECT, edge: Edge, gap: i32, pad: i32) -> (i32, i32) {
    let ((px, py), (w, h)) = (at, card);
    let (left, right) = (bounds.left + pad, bounds.right - pad);
    let (top, bottom) = (bounds.top + pad, bounds.bottom - pad);
    let x = if px + w <= right { px } else { px - w };
    let (above, below) = (py - gap - h, py + gap);
    let (fits_above, fits_below) = (above >= top, below + h <= bottom);
    let y = match edge {
        Edge::Bottom if !fits_above && fits_below => below,
        Edge::Bottom => above,
        Edge::Top if !fits_below && fits_above => above,
        Edge::Top => below,
    };
    (x.min(right - w).max(left), y.min(bottom - h).max(top))
}

/// The scale of the monitor under `pt`, 1.0 being 96 DPI.
fn monitor_scale(pt: POINT) -> Option<f32> {
    let (mut x, mut y) = (0u32, 0u32);
    unsafe { GetDpiForMonitor(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut x, &mut y) }.ok()?;
    Some(x.max(96) as f32 / 96.0)
}

/// Activates the panel so it gets the keyboard. Windows refuses this when the click that
/// opened it did not reach us (a gap click), so then input is briefly shared with the
/// foreground thread, which lifts the refusal.
fn take_foreground(h: HWND) {
    unsafe {
        let _ = SetForegroundWindow(h);
        let front = GetForegroundWindow();
        if front != h && !front.0.is_null() && !IsHungAppWindow(front).as_bool() {
            let (other, me) = (GetWindowThreadProcessId(front, None), GetCurrentThreadId());
            if other != 0 && other != me && AttachThreadInput(me, other, true).as_bool() {
                let _ = SetForegroundWindow(h);
                let _ = AttachThreadInput(me, other, false);
            }
        }
        let _ = SetFocus(Some(h));
    }
}

fn content(size: (f32, f32)) -> Rect {
    Rect::new(MARGIN, MARGIN, size.0, size.1)
}

impl Host {
    /// Creates a host for a movable/resizable standalone window (instead of an auto-dismissing popover).
    pub fn standalone() -> Self {
        Self { standalone: true, ..Default::default() }
    }

    fn queue(&self) -> &'static std::thread::LocalKey<RefCell<Vec<Request>>> {
        if self.standalone { &WIN_REQUESTS } else { &REQUESTS }
    }

    /// True when `service` has work (requests queued or a redraw pending).
    pub fn needs_service(&self) -> bool {
        self.dirty || self.queue().with(|r| !r.borrow().is_empty())
    }

    #[allow(dead_code)]
    pub fn is_open(&self) -> bool {
        self.cur.is_some()
    }

    pub fn open_kind(&self) -> Option<Kind> {
        match self.cur.as_ref()?.place {
            Place::Widget(k) => Some(k),
            _ => None,
        }
    }

    /// Marks the open panel for a redraw (settings or theme changed).
    pub fn invalidate(&mut self) {
        if self.cur.is_some() {
            self.dirty = true;
        }
    }

    /// Tokens for the open panel: the dock's, or the theme setting's for own-theme chrome.
    fn tokens(&self, base: &Env) -> theme::Tokens {
        // On glass, what shows through decides the text colour, even for own-theme chrome.
        let glass = !self.standalone && base.cfg.panel_glass && base.cfg.style == Style::LiquidGlass;
        match &self.cur {
            Some(c) if c.p.own_theme() && !glass => {
                let cfg = base.cfg;
                let accent = match cfg.accent.as_str() {
                    "" => None,
                    "system" => crate::sys::system_accent(),
                    hex => theme::parse_hex(hex),
                };
                theme::resolve(cfg.style, cfg.theme, crate::sys::system_dark(), accent, None)
            }
            Some(_) if glass && self.live.is_none() && self.backdrop_lum.is_some() => {
                let cfg = base.cfg;
                let accent = match cfg.accent.as_str() {
                    "" => None,
                    "system" => crate::sys::system_accent(),
                    hex => theme::parse_hex(hex),
                };
                let lum = if self.backdrop_dark { 0.0 } else { 1.0 };
                theme::resolve(cfg.style, cfg.theme, crate::sys::system_dark(), accent, Some(lum))
            }
            _ => *base.t,
        }
    }

    pub fn on_wallpaper(&mut self, gpu: &Gpu, monitor: &str, pixels: Option<crate::render::image::Pixels>) {
        if monitor != self.backdrop_key {
            return;
        }
        let Some(px) = pixels else { return };
        let lum = px.luminance();
        self.backdrop_lum = Some(lum);
        self.backdrop_dark = theme::backdrop_is_dark(lum, self.backdrop_dark);
        match backdrop::Backdrop::from_pixels(&gpu.d3d, &gpu.ctx, &px, BACKDROP_MARGIN, BACKDROP_MARGIN) {
            Ok(b) => {
                self.backdrop = Some(b);
                if let Some(sf) = self.surface.as_mut() {
                    sf.invalidate_glass();
                }
                self.dirty = true;
            }
            Err(e) => crate::log(&format!("panel backdrop upload: {e}")),
        }
    }

    fn capture_rect(window: RECT) -> RECT {
        RECT {
            left: window.left - BACKDROP_MARGIN,
            top: window.top - BACKDROP_MARGIN,
            right: window.right + BACKDROP_MARGIN,
            bottom: window.bottom + BACKDROP_MARGIN,
        }
    }

    fn set_live_timer(&mut self, period: Option<u32>) {
        if period == self.live_timer {
            return;
        }
        if let Some(h) = self.hwnd {
            unsafe {
                match period {
                    Some(ms) => {
                        let _ = SetTimer(Some(h), T_LIVE, ms, None);
                    }
                    None => {
                        let _ = KillTimer(Some(h), T_LIVE);
                    }
                }
            }
        }
        self.live_timer = period;
    }

    fn sync_live(&mut self, gpu: &Gpu, cfg: &Config, monitor: RECT, cap: RECT) {
        let Some(hwnd) = self.hwnd else { return };
        let live_on = cfg.effective_live_mode() != crate::config::LiveMode::Off;
        let want = !self.standalone
            && cfg.panel_glass
            && cfg.panel_live
            && self.cur.is_some()
            && !gpu.warp
            && live_on
            && !super::pulse::away::hidden((monitor.left, monitor.top))
            && !super::pulse::away::locked()
            && cfg.style == Style::LiquidGlass;
        if want {
            let now = Instant::now();
            if self.live.is_none() && self.live_backoff.ready(now) {
                if !self.live_excluded {
                    live::set_exclude_capture(hwnd, true);
                    self.live_excluded = true;
                }
                if let Some(c) = live::LiveCapture::new(gpu, monitor, cap, BACKDROP_MARGIN, BACKDROP_MARGIN) {
                    self.live = Some(c);
                    self.live_backoff.reset();
                    if let Some(sf) = self.surface.as_mut() {
                        sf.invalidate_glass();
                    }
                } else {
                    self.live_backoff.record_failure(now);
                }
            }
            if self.live.is_none() && self.live_excluded {
                live::set_exclude_capture(hwnd, false);
                self.live_excluded = false;
            }
            self.set_live_timer(Some(live::poll_ms(!crate::sensors::power::read().ac, cfg.live_fps)));
        } else {
            if self.live.take().is_some() {
                if let Some(sf) = self.surface.as_mut() {
                    sf.invalidate_glass();
                }
            }
            if self.live_excluded {
                live::set_exclude_capture(hwnd, false);
                self.live_excluded = false;
            }
            self.set_live_timer(None);
        }
    }

    fn poll_live(&mut self, gpu: &Gpu, on_battery: bool) -> bool {
        let Some(cur) = self.cur.as_ref() else { return false };
        let cap_rect = Self::capture_rect(cur.window);
        let Some(cap) = self.live.as_mut() else { return false };
        match cap.poll(gpu, cap_rect, on_battery) {
            live::Poll::Unchanged => return false,
            live::Poll::Updated => {}
            live::Poll::Lost => {
                self.live = None;
                self.live_backoff.record_failure(Instant::now());
            }
        }
        if let Some(sf) = self.surface.as_mut() {
            sf.invalidate_glass();
        }
        true
    }

    pub fn hwnd(&self) -> Option<HWND> {
        self.hwnd
    }

    /// Env for panel callbacks: the dock's, re-pointed at the panel window.
    fn env<'a>(&self, base: Env<'a>, t: &'a theme::Tokens) -> Env<'a> {
        match (&self.cur, self.hwnd) {
            (Some(c), Some(h)) => Env { hwnd: h, window: c.window, scale: c.dpi_scale.unwrap_or(base.scale) * c.zoom, t, ..base },
            _ => Env { t, ..base },
        }
    }

    fn create_window(&mut self) -> Result<HWND> {
        if let Some(h) = self.hwnd {
            return Ok(h);
        }
        unsafe {
            let inst = GetModuleHandleW(None)?;
            let (class, ex, style, title) = if self.standalone {
                (
                    w!("SuiDock.Window"),
                    WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW,
                    WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_SYSMENU,
                    w!("SuiDock"),
                )
            } else {
                (
                    w!("SuiDock.Panel"),
                    WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                    WS_POPUP,
                    w!("SuiDock panel"),
                )
            };
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                // Icon resource 1 (build.rs), for the taskbar, Alt+Tab and the dock's Apps.
                hIcon: LoadIconW(Some(inst.into()), PCWSTR(std::ptr::without_provenance(1))).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let h = CreateWindowExW(ex, class, title, style, 0, 0, 10, 10, None, None, Some(inst.into()), None)?;
            self.hwnd = Some(h);
            Ok(h)
        }
    }

    /// Runs panel code. If it panics, the popup or window is thrown away and the dock
    /// carries on.
    fn guarded<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let what = if self.standalone { "a SuiDock window, which was closed" } else { "a popup, which was closed" };
        let result = crate::shell::guard::contain(what, || f(self));
        if result.is_none() {
            self.discard();
        }
        result
    }

    /// Drops the window and everything in it without calling back into the faulty panel.
    fn discard(&mut self) {
        self.queue().with(|r| r.borrow_mut().clear());
        let standalone = self.standalone;
        self.destroy();
        *self = Host { standalone, ..Default::default() };
    }

    /// Handles queued open/close/refresh requests and pending redraws.
    pub fn service(&mut self, gpu: &Gpu, base: &Env, anchors: &dyn Fn(Kind) -> Option<(i32, i32)>) {
        self.guarded(|h| h.service_requests(gpu, base, anchors));
    }

    fn service_requests(&mut self, gpu: &Gpu, base: &Env, anchors: &dyn Fn(Kind) -> Option<(i32, i32)>) {
        let reqs: Vec<Request> = self.queue().with(|r| std::mem::take(&mut *r.borrow_mut()));
        for req in reqs {
            match req {
                Request::Open(place, p) => {
                    if crate::trace() {
                        crate::log(&format!("panel open {place:?}"));
                    }
                    let preserved = if self.standalone {
                        if let Some(mut prev) = self.cur.take() {
                            let tk = self.tokens(base);
                            let penv = Env {
                                hwnd: self.hwnd.unwrap_or_default(),
                                window: prev.window,
                                scale: prev.dpi_scale.unwrap_or(base.scale) * prev.zoom,
                                t: &tk,
                                ..*base
                            };
                            prev.p.closed(&penv);
                            let iconic = self.hwnd.is_some_and(|h| unsafe { IsIconic(h).as_bool() });
                            (!iconic && prev.user_placed).then_some((prev.window, prev.size, prev.dpi_scale, true))
                        } else {
                            None
                        }
                    } else {
                        if let Place::Widget(kind) = place {
                            if self.open_kind() == Some(kind) {
                                self.close(base);
                                continue;
                            }
                            let recently = self.last_closed.is_some_and(|(k, t)| k == kind && t.elapsed().as_millis() < 300);
                            if recently {
                                continue;
                            }
                        }
                        self.close(base);
                        None
                    };
                    let m = base.monitor;
                    let anchor = match place {
                        Place::Widget(kind) => anchors(kind),
                        Place::Point(x, y) => Some((x, y)),
                        Place::Center => Some(((m.left + m.right) / 2, (m.top + m.bottom) / 2)),
                    };
                    let Some(anchor) = anchor else { continue };
                    if let Err(e) = self.create_window() {
                        crate::log(&format!("panel window: {e}"));
                        continue;
                    }
                    // The panel before may have left its timers running.
                    if let Some(h) = self.hwnd {
                        unsafe {
                            let _ = KillTimer(Some(h), T_TICK);
                            let _ = KillTimer(Some(h), T_FRAME);
                        }
                    }
                    let (window, size, dpi_scale, user_placed) =
                        preserved.unwrap_or((RECT::default(), (0.0, 0.0), None, false));
                    self.cur = Some(Cur {
                        place,
                        p,
                        anchor,
                        size,
                        zoom: 1.0,
                        window,
                        tracking: false,
                        down: false,
                        tick_due: None,
                        frame_timer_ms: None,
                        user_placed,
                        dpi_scale,
                    });
                    if self.standalone {
                        if let Some(h) = self.hwnd {
                            let wide: Vec<u16> = self.cur.as_ref().map(|c| c.p.title()).unwrap_or("SuiDock").encode_utf16().chain(std::iter::once(0)).collect();
                            unsafe {
                                let _ = SetWindowTextW(h, windows::core::PCWSTR(wide.as_ptr()));
                            }
                            if user_placed {
                                let tk = self.tokens(base);
                                let env = self.env(*base, &tk);
                                if let Some(cur) = self.cur.as_mut() {
                                    cur.p.resized(size, &env);
                                }
                            }
                        }
                    } else {
                        let activates = self.cur.as_ref().is_some_and(|c| c.p.activates());
                        if let Some(h) = self.hwnd {
                            unsafe {
                                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
                                let na = WS_EX_NOACTIVATE.0 as isize;
                                SetWindowLongPtrW(h, GWL_EXSTYLE, if activates { ex & !na } else { ex | na });
                            }
                        }
                    }
                    self.dirty = true;
                    self.render(gpu, base);
                    let activates = self.standalone || self.cur.as_ref().is_some_and(|c| c.p.activates());
                    if let (Some(h), true) = (self.hwnd, activates) {
                        if self.standalone && unsafe { IsIconic(h).as_bool() } {
                            unsafe {
                                let _ = ShowWindow(h, SW_RESTORE);
                            }
                        }
                        take_foreground(h);
                    }
                    // Popovers close on any press outside; standalone windows stay open.
                    if !self.standalone {
                        if let (Some(h), true) = (self.hwnd, self.cur.is_some()) {
                            gaps::watch_popover(h);
                        }
                    }
                }
                Request::Close => self.close(base),
                Request::Refresh => self.dirty = true,
            }
        }
        if self.dirty {
            self.render(gpu, base);
        }
    }

    /// Positions the window for the current content size, beside the dock edge.
    fn place(&mut self, gpu: &Gpu, base: &Env) -> bool {
        let Some(hwnd) = self.hwnd else { return false };
        let tk = self.tokens(base);
        let env = self.env(*base, &tk);
        let Some(cur) = self.cur.as_mut() else { return false };
        if self.standalone && cur.user_placed {
            let s = cur.dpi_scale.unwrap_or(base.scale) * cur.zoom;
            let wp = (cur.window.right - cur.window.left).max(1);
            let hp = (cur.window.bottom - cur.window.top).max(1);
            if self.surface.is_none() {
                match Surface::new(gpu, hwnd, wp as u32, hp as u32, s * 96.0) {
                    Ok(sf) => self.surface = Some(sf),
                    Err(e) => {
                        crate::log(&format!("panel surface: {e}"));
                        return false;
                    }
                }
            } else if let Some(sf) = self.surface.as_mut() {
                if sf.resize(gpu, wp as u32, hp as u32, s * 96.0).is_err() {
                    return false;
                }
            }
            self.placing = true;
            unsafe {
                let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            self.placing = false;
            return true;
        }
        let mut size = cur.p.size(&env);
        let want = cur.p.zoom(&env);
        // A modal goes on the monitor under the pointer (where it was opened from) and
        // stays there.
        let (m, work) = match cur.place {
            Place::Center => home_point(cur.window, cursor_position()).and_then(monitor_and_work).unwrap_or((base.monitor, base.monitor)),
            // A context menu belongs to the monitor it was asked for on, which need not be
            // this dock's, and takes that monitor's scale.
            Place::Point(x, y) => {
                let at = POINT { x, y };
                let found = monitor_and_work(at).unwrap_or((base.monitor, base.monitor));
                if found.0 != base.monitor {
                    cur.dpi_scale = monitor_scale(at);
                }
                found
            }
            Place::Widget(_) => (base.monitor, base.monitor),
        };
        // The space this dock leaves free on its own monitor, else the other monitor's work
        // area.
        // A context menu may cover the dock, so it has its whole monitor.
        let (top, bottom) = if matches!(cur.place, Place::Point(..)) {
            (m.top, m.bottom)
        } else if m == base.monitor {
            let edge_y = base.dock_edge_y();
            match base.edge {
                Edge::Bottom => (m.top, edge_y.clamp(m.top, m.bottom)),
                Edge::Top => (edge_y.clamp(m.top, m.bottom), m.bottom),
            }
        } else {
            (work.top, work.bottom)
        };
        let edge = (2.0 * GAP * base.scale) as i32;
        let room = (m.right - m.left - edge, bottom - top - edge);
        // A resizable window shrinks to the screen before its content is zoomed down.
        if let (true, Some(min)) = (self.standalone, cur.p.min_size()) {
            let fitted = fit_size(size, min, room, base.scale);
            if fitted != size {
                size = fitted;
                cur.p.resized(size, &env);
            }
        }
        // A context menu too tall or wide for its monitor shrinks to fit.
        cur.zoom = if want == 1.0 && matches!(cur.place, Place::Widget(_)) {
            1.0
        } else {
            fit_zoom(want, size, room, base.scale)
        };
        let s = cur.dpi_scale.unwrap_or(base.scale) * cur.zoom;
        let wp = ((size.0 + 2.0 * MARGIN) * s).ceil() as i32;
        let hp = ((size.1 + 2.0 * MARGIN) * s).ceil() as i32;
        let pad = (4.0 * s) as i32;
        let ms = (MARGIN * s) as i32;
        let (x, y) = match cur.place {
            Place::Widget(_) => (
                cur.p.anchor_x().unwrap_or(cur.anchor.0) - wp / 2,
                match base.edge {
                    Edge::Bottom => cur.anchor.1 - ((GAP + MARGIN + size.1) * s) as i32,
                    Edge::Top => cur.anchor.1 + ((GAP - MARGIN) * s) as i32,
                },
            ),
            Place::Point(px, py) => {
                // A small gap keeps the pointer clear of the card.
                let gap = (4.0 * s) as i32;
                let (cx, cy) = menu_origin((px, py), (wp - 2 * ms, hp - 2 * ms), m, base.edge, gap, pad);
                (cx - ms, cy - ms)
            }
            Place::Center => ((work.left + work.right) / 2 - wp / 2, (top + bottom) / 2 - hp / 2),
        };
        let x = x.clamp(m.left + pad - ms, (m.right - wp - pad + ms).max(m.left));
        let y = y.clamp(m.top - (MARGIN * s) as i32, (m.bottom - hp + (MARGIN * s) as i32).max(m.top));
        let rect = RECT { left: x, top: y, right: x + wp, bottom: y + hp };
        let changed = rect != cur.window || size != cur.size;
        cur.size = size;
        cur.window = rect;
        if changed {
            if self.surface.is_none() {
                match Surface::new(gpu, hwnd, wp as u32, hp as u32, s * 96.0) {
                    Ok(sf) => self.surface = Some(sf),
                    Err(e) => {
                        crate::log(&format!("panel surface: {e}"));
                        return false;
                    }
                }
            } else if let Some(sf) = self.surface.as_mut() {
                if sf.resize(gpu, wp as u32, hp as u32, s * 96.0).is_err() {
                    return false;
                }
            }
            let z = if self.standalone { Some(HWND_NOTOPMOST) } else { Some(HWND_TOPMOST) };
            self.placing = true;
            unsafe {
                let _ = SetWindowPos(hwnd, z, x, y, wp, hp, SWP_SHOWWINDOW | SWP_NOACTIVATE);
            }
            self.placing = false;
        }
        if !self.standalone && base.cfg.panel_glass {
            self.live_monitor = m;
            let cap = Self::capture_rect(rect);
            let key = format!("panel:{},{},{},{}", cap.left, cap.top, cap.right, cap.bottom);
            if key != self.backdrop_key {
                self.backdrop_key = key.clone();
                std::thread::spawn(move || {
                    unsafe {
                        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
                    }
                    let pixels = backdrop::query(cap).and_then(|wall| backdrop::wallpaper(cap, wall));
                    crate::events::post(crate::events::Event::Wallpaper { monitor: key, pixels });
                });
            }
            self.sync_live(gpu, base.cfg, m, cap);
        } else {
            self.sync_live(gpu, base.cfg, m, rect);
        }
        true
    }

    fn render(&mut self, gpu: &Gpu, base: &Env) {
        self.dirty = false;
        if self.cur.is_none() || !self.place(gpu, base) {
            return;
        }
        if self.live.is_some() {
            let on_battery = !crate::sensors::power::read().ac;
            let interval = std::time::Duration::from_millis(live::poll_ms(on_battery, base.cfg.live_fps) as u64);
            if self.last_live_poll.is_none_or(|t| t.elapsed() >= interval) {
                self.last_live_poll = Some(Instant::now());
                self.poll_live(gpu, on_battery);
            }
        }
        let held = self.should_pause_anim();
        if let Some(cur) = self.cur.as_mut() {
            cur.p.hold_motion(held);
        }
        let tk = self.tokens(base);
        let env = self.env(*base, &tk);
        let (Some(cur), Some(sf)) = (self.cur.as_ref(), self.surface.as_mut()) else { return };
        let r = content(cur.size);
        let t = &tk;
        let radius = cur.p.corner_radius(&env);
        let cfg = base.cfg;
        let mut g = popup_glass(cfg, t.dark, t.accent, cur.p.glass_override(&env).as_ref());
        let glassy = !self.standalone && cfg.panel_glass && !cur.p.force_solid(&env);
        let now = Instant::now();
        let song = cfg.glass.gradient_from_music.then(|| song_tint::playing_colors(now)).flatten();
        let surface = song_tint::Surface { dark: t.dark, own_opacity: cfg.glass.tint_opacity.is_some() };
        let animations = crate::sys::animations_enabled();
        let fading = !self.standalone && self.song_tint.apply(&mut g, song, surface, !animations, now);
        // A solid popup goes through the shader too while the gradient is animated, as an
        // opaque card with the gradient washed over it.
        let wash = !self.standalone && !glassy && g.grad_anim;
        if wash {
            wash_over(&mut g, t.surface_solid);
        }
        let motion = g.grad_anim && !self.standalone && animations;
        if motion {
            let dt = self.grad_last.map_or(0.0, |at| now.duration_since(at).as_secs_f32().min(0.2));
            self.grad_phase = (self.grad_phase + dt * g.grad_speed).rem_euclid(std::f32::consts::TAU * 100.0);
        }
        self.grad_last = motion.then_some(now);
        self.grad_moving = (motion || fading) && (glassy || wash);
        if glassy || wash {
            let remote = crate::sys::remote_session();
            if remote || !crate::sys::transparency_enabled() {
                g.solid = true;
                if !matches!(cfg.style, crate::config::Style::Black | crate::config::Style::White | crate::config::Style::Midnight) {
                    g.tint = t.surface_solid;
                }
            }
            let s = cur.dpi_scale.unwrap_or(base.scale) * cur.zoom;
            self.params.set_style(&g, s, cfg.light_angle);
            self.params.grad_anim = if motion { 1.0 } else { 0.0 };
            self.params.grad_time = if motion { self.grad_phase } else { 0.0 };
            self.params.clear_shapes();
            self.params.push_shape(r.x * s, r.y * s, r.w * s, r.h * s, radius * s, 1.0);
            let cap_rect = Self::capture_rect(cur.window);
            self.params.valid = match self.live.as_ref().filter(|l| l.filled) {
                Some(l) => valid_uv(cap_rect, l.monitor),
                None => [0.0, 0.0, 1.0, 1.0],
            };
            let bd = self.live.as_ref().filter(|l| l.filled).map(|l| &l.backdrop).or(self.backdrop.as_ref()).unwrap_or(&gpu.blank);
            let mut cv = sf.begin(gpu, Some((&self.params, bd)));
            if g.solid {
                cv.stroke_rrect(r.inset(0.5, 0.5), radius, if wash { t.line_strong } else { t.line }, 1.0);
            } else {
                cv.set_text_shadow(crate::render::canvas::TextShadow::from_config(&cfg.text_shadow));
            }
            cur.p.draw(&mut cv, r, &env);
            drop(cv);
        } else {
            let mut cv = sf.begin(gpu, None);
            // Soft shadow: a few widening low-alpha rounded rects under the card.
            for i in 1..=4 {
                let g = i as f32 * 3.0;
                cv.fill_rrect(Rect::new(r.x - g, r.y - g + 4.0, r.w + 2.0 * g, r.h + 2.0 * g), radius + g, theme::C::rgba(0x000000, if t.dark { 0.07 } else { 0.035 }));
            }
            cv.fill_rrect(r, radius, t.surface_solid);
            cv.stroke_rrect(r.inset(0.5, 0.5), radius, t.line_strong, 1.0);
            cur.p.draw(&mut cv, r, &env);
            drop(cv);
        }
        if let Err(e) = sf.end(gpu) {
            if crate::render::is_device_lost(&e) {
                crate::log(&format!("panel present device lost: {e}; recovering GPU"));
                crate::app::recover_gpu();
            } else {
                crate::log(&format!("panel present failed: {e}"));
                crate::render::canvas::clear_bitmaps();
            }
        }
        self.schedule(&env);
    }

    /// Drops device-dependent GPU resources so the next render rebuilds them on a fresh device.
    pub fn drop_gpu_resources(&mut self) {
        self.surface = None;
        self.backdrop = None;
        self.backdrop_key.clear();
        self.live = None;
        self.set_live_timer(None);
        if self.live_excluded {
            if let Some(h) = self.hwnd {
                live::set_exclude_capture(h, false);
            }
            self.live_excluded = false;
        }
        self.dirty = self.cur.is_some();
    }

    /// Lets go of what the open panel follows while it cannot be seen.
    pub fn pause(&mut self) {
        if let Some(cur) = self.cur.as_mut() {
            cur.p.pause();
        }
    }

    /// Pauses the standalone window if it is minimized, covered, cloaked, or on a fullscreen monitor.
    pub fn pause_if_hidden(&mut self) {
        if self.out_of_sight() {
            self.pause();
        }
    }

    /// The standalone window is minimised, or nothing on its monitor shows.
    fn out_of_sight(&self) -> bool {
        let Some(h) = self.hwnd.filter(|_| self.standalone) else { return false };
        use super::pulse::away;
        let monitor = super::monitor_of(Some(h));
        let minimised = unsafe { IsIconic(h).as_bool() };
        minimised || away::hidden((monitor.left, monitor.top)) || away::cloaked(h) || away::covered(h, |w| super::monitor_of(Some(w)))
    }

    fn should_pause_anim(&self) -> bool {
        self.out_of_sight() || super::pulse::away::game_or_fullscreen_active() || super::pulse::away::locked()
    }

    fn schedule(&mut self, env: &Env) {
        let out_of_sight = self.out_of_sight();
        let pause = out_of_sight || super::pulse::away::game_or_fullscreen_active() || super::pulse::away::locked();
        let gradient = self.grad_moving;
        let (Some(cur), Some(h)) = (self.cur.as_mut(), self.hwnd) else { return };
        let due = (!out_of_sight).then(|| cur.p.tick_ms(env)).flatten();
        let keep = cur.p.steady_tick() && due == cur.tick_due;
        unsafe {
            match due.filter(|_| !keep) {
                Some(ms) => {
                    let ms = ms.max(16);
                    let _ = SetCoalescableTimer(Some(h), T_TICK, ms, None, (ms / 20).clamp(1, 100));
                }
                None if (!keep || out_of_sight) && cur.tick_due.is_some() => {
                    let _ = KillTimer(Some(h), T_TICK);
                }
                None => {}
            }
            cur.tick_due = due;
            let want_ms = if (cur.p.animating() || gradient) && !pause {
                let cpu = crate::render::running_on_cpu();
                Some(if cur.p.ambient_only() || !cur.p.animating() {
                    if cpu { 66 } else { 33 }
                } else if cpu {
                    33
                } else {
                    12
                })
            } else {
                None
            };
            match want_ms {
                Some(ms) if cur.frame_timer_ms != Some(ms) => {
                    let _ = SetTimer(Some(h), T_FRAME, ms, None);
                    cur.frame_timer_ms = Some(ms);
                }
                None if cur.frame_timer_ms.take().is_some() => {
                    let _ = KillTimer(Some(h), T_FRAME);
                }
                _ => {}
            }
        }
    }

    pub fn close(&mut self, base: &Env) {
        let tk = self.tokens(base);
        let env = self.env(*base, &tk);
        if let Some(mut cur) = self.cur.take() {
            cur.p.closed(&env);
            if let Place::Widget(kind) = cur.place {
                self.last_closed = Some((kind, Instant::now()));
            }
            if let Some(h) = self.hwnd {
                gaps::unwatch_popover(h);
                unsafe {
                    let _ = KillTimer(Some(h), T_TICK);
                    let _ = KillTimer(Some(h), T_FRAME);
                    if GetCapture() == h {
                        let _ = ReleaseCapture();
                    }
                    let _ = ShowWindow(h, SW_HIDE);
                }
            }
            // The swap chain is the panel's only real memory; drop it while closed.
            self.surface = None;
            self.backdrop = None;
            self.backdrop_key.clear();
            self.backdrop_lum = None;
            self.live = None;
            self.set_live_timer(None);
            if self.live_excluded {
                if let Some(h) = self.hwnd {
                    live::set_exclude_capture(h, false);
                }
                self.live_excluded = false;
            }
        }
    }

    pub fn destroy(&mut self) {
        self.cur = None;
        self.surface = None;
        if let Some(h) = self.hwnd.take() {
            gaps::unwatch_popover(h);
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }

    /// Forwards a dock notification; the redraw happens in `service`.
    pub fn notify(&mut self, n: &Note, base: &Env) {
        self.guarded(|h| h.forward(n, base));
    }

    fn forward(&mut self, n: &Note, base: &Env) {
        let tk = self.tokens(base);
        let env = self.env(*base, &tk);
        if let Some(cur) = self.cur.as_mut() {
            match cur.p.notify(n, &env) {
                Reply::Redraw => self.dirty = true,
                Reply::Close => self.close(base),
                Reply::None => {}
            }
        }
    }

    fn apply(&mut self, reply: Reply, gpu: &Gpu, base: &Env) {
        match reply {
            Reply::Redraw => self.render(gpu, base),
            Reply::Close => self.close(base),
            Reply::None => {}
        }
    }

    fn pt(&self, lp: LPARAM, scale: f32) -> Pt {
        let x = (lp.0 & 0xffff) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xffff) as i16 as f32;
        Pt { x: x / scale, y: y / scale }
    }

    pub fn handle(&mut self, gpu: &Gpu, base: &Env, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        self.guarded(|h| h.handle_message(gpu, base, msg, wp, lp)).flatten()
    }

    fn handle_message(&mut self, gpu: &Gpu, base: &Env, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let hwnd = self.hwnd?;
        let tk = self.tokens(base);
        let env = self.env(*base, &tk);
        let s = env.scale;
        let mods = Mods {
            shift: unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0,
            // AltGr arrives as Ctrl+Alt and types characters (AltGr+A is "ą" on some
            // layouts), so it must not act as Ctrl+A.
            ctrl: unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 && GetKeyState(VK_MENU.0 as i32) >= 0 },
        };
        let reply = match msg {
            WM_NCCALCSIZE if self.standalone && wp.0 != 0 => return Some(LRESULT(0)),
            WM_NCHITTEST if self.standalone => {
                let mut pt = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
                unsafe {
                    let _ = ScreenToClient(hwnd, &mut pt);
                }
                let p = Pt { x: pt.x as f32 / s, y: pt.y as f32 / s };
                if let Some(cur) = self.cur.as_ref() {
                    let r = content(cur.size);
                    let resizable = cur.p.min_size().is_some();
                    let caption = cur.p.caption_hit(p, r, &env);
                    return Some(LRESULT(hit_test_window(p, r, resizable, caption) as isize));
                }
                return Some(LRESULT(HTCLIENT as isize));
            }
            WM_GETMINMAXINFO if self.standalone => {
                if let Some((min_w, min_h)) = self.cur.as_ref().and_then(|c| c.p.min_size()) {
                    if lp.0 != 0 {
                        let mmi = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
                        mmi.ptMinTrackSize.x = ((min_w + 2.0 * MARGIN) * s).ceil() as i32;
                        mmi.ptMinTrackSize.y = ((min_h + 2.0 * MARGIN) * s).ceil() as i32;
                        return Some(LRESULT(0));
                    }
                }
                return None;
            }
            WM_WINDOWPOSCHANGED if self.standalone => {
                if unsafe { IsIconic(hwnd).as_bool() } {
                    self.pause();
                }
                if self.placing || unsafe { IsIconic(hwnd).as_bool() } {
                    return Some(LRESULT(0));
                }
                let mut rect = RECT::default();
                if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() && rect.right > rect.left && rect.bottom > rect.top {
                    let wp = (rect.right - rect.left).max(1);
                    let hp = (rect.bottom - rect.top).max(1);
                    let mut need_render = self.dirty;
                    if let Some(cur) = self.cur.as_mut() {
                        cur.window = rect;
                        cur.user_placed = true;
                        let (min_w, min_h) = cur.p.min_size().unwrap_or((120.0, 120.0));
                        let new_w = (wp as f32 / s - 2.0 * MARGIN).max(min_w);
                        let new_h = (hp as f32 / s - 2.0 * MARGIN).max(min_h);
                        if (new_w - cur.size.0).abs() > 0.25 || (new_h - cur.size.1).abs() > 0.25 {
                            cur.size = (new_w, new_h);
                            let scale = cur.dpi_scale.unwrap_or(base.scale) * cur.zoom;
                            let r_env = Env { hwnd, window: cur.window, scale, t: &tk, ..*base };
                            cur.p.resized(cur.size, &r_env);
                            if let Some(sf) = self.surface.as_mut() {
                                let _ = sf.resize(gpu, wp as u32, hp as u32, s * 96.0);
                            }
                            need_render = true;
                        }
                    }
                    if need_render {
                        self.render(gpu, base);
                    } else if self.cur.as_ref().is_some_and(|c| c.tick_due.is_none()) {
                        self.schedule(&env);
                    }
                }
                return Some(LRESULT(0));
            }
            WM_DPICHANGED if self.standalone => {
                let dpi_s = ((wp.0 & 0xffff) as f32 / 96.0).max(0.5);
                if let Some(cur) = self.cur.as_mut() {
                    cur.dpi_scale = Some(dpi_s);
                }
                self.dirty = true;
                if lp.0 != 0 {
                    let r = unsafe { *(lp.0 as *const RECT) };
                    unsafe {
                        let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                }
                return Some(LRESULT(0));
            }
            WM_MOUSEACTIVATE if self.cur.as_ref().is_some_and(|c| !c.p.activates()) => {
                return Some(LRESULT(MA_NOACTIVATE as isize));
            }
            WM_ACTIVATE => {
                if !self.standalone && (wp.0 & 0xffff) as u32 == WA_INACTIVE {
                    let should_close = self.cur.as_mut().is_none_or(|c| c.p.should_close_on_deactivate());
                    if should_close {
                        self.close(base);
                    }
                } else if self.standalone && (wp.0 & 0xffff) as u32 != WA_INACTIVE {
                    unsafe {
                        if windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() != hwnd {
                            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
                        }
                    }
                    self.schedule(&env);
                }
                return Some(LRESULT(0));
            }
            WM_MOUSEMOVE => {
                let p = self.pt(lp, s);
                let cur = self.cur.as_mut()?;
                if !cur.tracking {
                    let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    cur.tracking = true;
                }
                let r = content(cur.size);
                if cur.down {
                    cur.p.drag(p, r, &env)
                } else {
                    cur.p.hover(r.contains(p).then_some(p), r, &env)
                }
            }
            0x02A3 /* WM_MOUSELEAVE */ => {
                let cur = self.cur.as_mut()?;
                cur.tracking = false;
                let r = content(cur.size);
                cur.p.hover(None, r, &env)
            }
            WM_LBUTTONDOWN => {
                let p = self.pt(lp, s);
                let cur = self.cur.as_mut()?;
                let r = content(cur.size);
                if !r.contains(p) {
                    Reply::None
                } else {
                    if self.standalone || cur.p.activates() {
                        unsafe {
                            if windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() != hwnd {
                                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
                            }
                        }
                    }
                    cur.down = true;
                    unsafe {
                        SetCapture(hwnd);
                    }
                    cur.p.press(p, r, &env)
                }
            }
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
                let p = self.pt(lp, s);
                let cur = self.cur.as_mut()?;
                let was_down = cur.down;
                cur.down = false;
                let interrupted = if was_down && msg != WM_LBUTTONUP { cur.p.cancel(&env) } else { Reply::None };
                unsafe {
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                }
                let r = content(cur.size);
                let btn = match msg {
                    WM_LBUTTONUP => Btn::Left,
                    WM_RBUTTONUP => Btn::Right,
                    _ => Btn::Middle,
                };
                let rel = if btn == Btn::Left && was_down { cur.p.release(p, r, &env) } else { Reply::None };
                if interrupted != Reply::None {
                    interrupted
                } else if !r.contains(p) {
                    if self.standalone {
                        if btn == Btn::Left && was_down { rel } else { Reply::None }
                    } else if btn == Btn::Left && was_down {
                        rel
                    } else {
                        Reply::Close
                    }
                } else {
                    let clk = cur.p.click(p, r, btn, mods, &env);
                    match (rel, clk) {
                        (Reply::Close, _) | (_, Reply::Close) => Reply::Close,
                        (Reply::Redraw, _) | (_, Reply::Redraw) => Reply::Redraw,
                        _ => Reply::None,
                    }
                }
            }
            // Not seen for our own ReleaseCapture: the app state is borrowed then.
            WM_CAPTURECHANGED => {
                let cur = self.cur.as_mut()?;
                if !std::mem::take(&mut cur.down) {
                    return None;
                }
                cur.p.cancel(&env)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                let mut pt = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
                unsafe {
                    let _ = ScreenToClient(hwnd, &mut pt);
                }
                let p = Pt { x: pt.x as f32 / s, y: pt.y as f32 / s };
                let cur = self.cur.as_mut()?;
                let r = content(cur.size);
                cur.p.wheel(delta, p, r, &env)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = wp.0 as u16;
                let cur = self.cur.as_mut()?;
                match cur.p.key(vk, mods, &env) {
                    Reply::None if vk == VK_ESCAPE.0 => Reply::Close,
                    r => r,
                }
            }
            WM_CHAR => {
                let unit = wp.0 as u16;
                let ch = if (0xD800..0xDC00).contains(&unit) {
                    self.high_surrogate = Some(unit);
                    None
                } else if (0xDC00..0xE000).contains(&unit) {
                    self.high_surrogate.take().and_then(|hi| char::decode_utf16([hi, unit]).next()?.ok())
                } else {
                    char::from_u32(unit as u32)
                };
                match (ch, self.cur.as_mut()) {
                    (Some(c), Some(cur)) if !c.is_control() => cur.p.char(c, &env),
                    _ => Reply::None,
                }
            }
            WM_TIMER => {
                match wp.0 {
                    T_TICK if self.out_of_sight() => {
                        self.pause();
                        self.schedule(&env);
                        Reply::None
                    }
                    T_TICK => self.cur.as_mut()?.p.notify(&Note::Tick, &env),
                    T_FRAME => {
                        if self.should_pause_anim() {
                            if let Some(cur) = self.cur.as_mut() {
                                if cur.frame_timer_ms.take().is_some() {
                                    unsafe {
                                        let _ = KillTimer(Some(hwnd), T_FRAME);
                                    }
                                }
                            }
                            self.pause();
                            Reply::None
                        } else {
                            let moved = self.cur.as_mut()?.p.step(&env);
                            if moved || self.grad_moving {
                                Reply::Redraw
                            } else {
                                self.schedule(&env);
                                Reply::None
                            }
                        }
                    }
                    T_LIVE => {
                        let on_battery = !crate::sensors::power::read().ac;
                        self.set_live_timer(Some(live::poll_ms(on_battery, base.cfg.live_fps)));
                        if self.live.is_none() {
                            if let Some(cur) = self.cur.as_ref() {
                                let cap = Self::capture_rect(cur.window);
                                self.sync_live(gpu, base.cfg, self.live_monitor, cap);
                            }
                            Reply::None
                        } else {
                            self.last_live_poll = Some(Instant::now());
                            if self.poll_live(gpu, on_battery) {
                                Reply::Redraw
                            } else {
                                Reply::None
                            }
                        }
                    }
                    _ => Reply::None,
                }
            }
            WM_CLOSE => Reply::Close,
            gaps::WM_APP_OUTSIDE_PRESS => {
                if self.standalone { Reply::None } else { Reply::Close }
            }
            _ => return None,
        };
        self.apply(reply, gpu, base);
        Some(LRESULT(0))
    }
}

/// Non-client hit test for a standalone window: 8 resize borders/corners around `r`,
/// `HTCAPTION` for movable header regions, otherwise `HTCLIENT`.
fn hit_test_window(p: Pt, r: Rect, resizable: bool, caption: bool) -> u32 {
    if resizable {
        const OUT: f32 = 6.0;
        const IN: f32 = 4.0;
        const CORNER: f32 = 14.0;
        if p.x >= r.x - OUT && p.x <= r.right() + OUT && p.y >= r.y - OUT && p.y <= r.bottom() + OUT {
            let left = p.x < r.x + IN;
            let right = p.x >= r.right() - IN;
            let top = p.y < r.y + IN;
            let bottom = p.y >= r.bottom() - IN;
            let c_left = p.x < r.x + CORNER;
            let c_right = p.x >= r.right() - CORNER;
            let c_top = p.y < r.y + CORNER;
            let c_bottom = p.y >= r.bottom() - CORNER;
            if (top && c_left) || (left && c_top) {
                return HTTOPLEFT;
            }
            if (top && c_right) || (right && c_top) {
                return HTTOPRIGHT;
            }
            if (bottom && c_left) || (left && c_bottom) {
                return HTBOTTOMLEFT;
            }
            if (bottom && c_right) || (right && c_bottom) {
                return HTBOTTOMRIGHT;
            }
            if left {
                return HTLEFT;
            }
            if right {
                return HTRIGHT;
            }
            if top {
                return HTTOP;
            }
            if bottom {
                return HTBOTTOM;
            }
        }
    }
    if r.contains(p) && caption { HTCAPTION } else { HTCLIENT }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_overrides_keep_the_animated_gradient_and_solid_popups_wash_it() {
        let dock = crate::config::GlassOverrides {
            gradient_animated: true,
            gradient_speed: Some(2.0),
            tint_color: Some("#ff0000".into()),
            tint_color2: Some("#0000ff".into()),
            ..Default::default()
        };
        let g = theme::resolve_glass(Style::LiquidGlass, true, None, &dock);
        let popup = crate::config::GlassOverrides { frost: Some(3.0), ..Default::default() };
        let mut g = theme::apply_glass_overrides(g, &popup, None);
        assert!(g.grad_anim);
        assert_eq!(g.grad_speed, 2.0);
        let base = theme::C::rgb(0x000000);
        wash_over(&mut g, base);
        assert!(g.solid);
        let (first, second) = (g.tint, g.tint2.expect("second stop kept"));
        assert!(first.r > 0.0 && first.r < 0.5 && first.a == 1.0);
        assert!(second.b > 0.0 && second.b < 0.5 && second.r == 0.0);
    }

    #[test]
    fn popups_take_their_own_frost_unless_the_panel_overrides_it() {
        let mut cfg = Config::default();
        cfg.glass.frost = Some(0.4);
        let accent = theme::C::rgb(0x000000);
        assert_eq!(popup_glass(&cfg, true, accent, None).frost, 2.0);
        cfg.panel_frost = 3.5;
        assert_eq!(popup_glass(&cfg, true, accent, None).frost, 3.5);
        let own = crate::config::GlassOverrides { frost: Some(1.0), ..Default::default() };
        assert_eq!(popup_glass(&cfg, true, accent, Some(&own)).frost, 1.0);
    }

    #[test]
    fn context_menu_opens_at_the_pointer_and_stays_on_screen() {
        // A second monitor, left of and above the first.
        let m = RECT { left: -1920, top: -200, right: 0, bottom: 880 };
        let at = |x, y, edge| menu_origin((x, y), (200, 300), m, edge, 4, 4);
        assert_eq!(at(-1000, 700, Edge::Bottom), (-1000, 396));
        assert_eq!(at(-1000, 0, Edge::Top), (-1000, 4));
        // No room to the right or on the preferred side: flipped.
        assert_eq!(at(-50, 0, Edge::Bottom), (-250, 4));
        assert_eq!(at(-1000, 870, Edge::Top), (-1000, 566));
        // Past the edges, or no room on either side: kept inside.
        assert_eq!(at(-1925, 900, Edge::Bottom), (-1916, 576));
        assert_eq!(menu_origin((-100, 300), (200, 700), m, Edge::Bottom, 4, 4), (-300, -196));
    }

    #[test]
    fn zoom_is_kept_when_it_fits_and_reduced_when_it_does_not() {
        assert_eq!(fit_zoom(1.15, (700.0, 500.0), (1900, 1000), 1.0), 1.15);
        assert_eq!(fit_zoom(1.15, (700.0, 500.0), (1900, 500), 1.0), 1.0);
        assert_eq!(fit_zoom(1.0, (700.0, 500.0), (700, 1000), 1.25), 0.8);
        assert_eq!(fit_zoom(1.0, (700.0, 500.0), (100, 100), 1.0), 0.5);
    }

    #[test]
    fn an_open_centred_window_stays_on_its_monitor() {
        let pointer = Some(POINT { x: 2880, y: 1084 });
        assert_eq!(home_point(RECT::default(), pointer), pointer);
        let open = RECT { left: 304, top: 105, right: 1616, bottom: 937 };
        assert_eq!(home_point(open, pointer), Some(POINT { x: 960, y: 521 }));
    }

    #[test]
    fn resizable_window_shrinks_to_the_screen() {
        let (size, min) = ((1280.0, 800.0), (640.0, 420.0));
        assert_eq!(fit_size(size, min, (1904, 1000), 1.0), size);
        assert_eq!(fit_size(size, min, (1896, 936), 1.5), (1264.0, 624.0));
        assert_eq!(fit_size(size, min, (600, 400), 1.0), min);
    }

    #[test]
    fn window_hit_test_edges_corners_and_caption() {
        let r = Rect::new(16.0, 16.0, 760.0, 540.0);
        let pt = |x, y| Pt { x, y };
        assert_eq!(hit_test_window(pt(14.0, 14.0), r, true, false), HTTOPLEFT);
        assert_eq!(hit_test_window(pt(778.0, 18.0), r, true, false), HTTOPRIGHT);
        assert_eq!(hit_test_window(pt(18.0, 558.0), r, true, false), HTBOTTOMLEFT);
        assert_eq!(hit_test_window(pt(778.0, 558.0), r, true, false), HTBOTTOMRIGHT);
        assert_eq!(hit_test_window(pt(13.0, 250.0), r, true, false), HTLEFT);
        assert_eq!(hit_test_window(pt(779.0, 250.0), r, true, false), HTRIGHT);
        assert_eq!(hit_test_window(pt(400.0, 13.0), r, true, false), HTTOP);
        assert_eq!(hit_test_window(pt(400.0, 559.0), r, true, false), HTBOTTOM);
        // Scrollbar zone (r.right() - 9 .. r.right() - 5) must stay HTCLIENT, not HTRIGHT.
        assert_eq!(hit_test_window(pt(769.0, 250.0), r, true, false), HTCLIENT);
        assert_eq!(hit_test_window(pt(300.0, 40.0), r, true, true), HTCAPTION);
        assert_eq!(hit_test_window(pt(300.0, 200.0), r, true, false), HTCLIENT);
        // Non-resizable leaves borders as HTCLIENT/HTCAPTION.
        assert_eq!(hit_test_window(pt(14.0, 14.0), r, false, false), HTCLIENT);
        assert_eq!(hit_test_window(pt(300.0, 40.0), r, false, true), HTCAPTION);
    }
}
