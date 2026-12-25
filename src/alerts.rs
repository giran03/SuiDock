//! Alert cards: a small stack beside the dock that says a timer ended or something is due,
//! with up to two buttons. They never take the focus. While every dock is behind a
//! fullscreen app (or the PC is locked) the sound still plays and the cards wait, unless the
//! settings say otherwise.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{w, Result, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app;
use crate::config::Edge;
use crate::dock::Dock;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect, Surface};
use crate::theme;
use crate::widgets::{ui, Env};

const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertSound {
    None,
    /// The Windows message sound.
    #[default]
    System,
    Chime,
    Alarm,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverFullscreen {
    /// The card waits until the fullscreen app is left; the sound plays at once.
    #[default]
    SoundOnly,
    Show,
    /// Neither: the sound waits with the card.
    Wait,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertCfg {
    pub sound: AlertSound,
    pub over_fullscreen: OverFullscreen,
}

pub struct Action {
    pub label: String,
    /// Runs on the UI thread with the app state released; the card is gone by then.
    pub run: Box<dyn FnOnce() + Send>,
}

impl Action {
    pub fn new(label: impl Into<String>, run: impl FnOnce() + Send + 'static) -> Self {
        Action { label: label.into(), run: Box::new(run) }
    }
}

pub struct Alert {
    /// An alert with the key of one still waiting or on screen takes its place.
    pub key: String,
    pub icon: &'static str,
    pub title: String,
    pub message: String,
    pub sound: bool,
    /// Stays until it is closed; others go by themselves.
    pub stays: bool,
    /// At most two are shown.
    pub actions: Vec<Action>,
}

impl std::fmt::Debug for Alert {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Alert").field("key", &self.key).finish_non_exhaustive()
    }
}

/// Shows `alert` (any thread).
pub fn show(alert: Alert) {
    crate::events::post(crate::events::Event::Card(alert));
}

const W: f32 = 340.0;
const HEAD: f32 = 64.0;
const ACTIONS: f32 = 40.0;
const GAP: f32 = 8.0;
const MAX_SHOWN: usize = 3;
/// More than this waiting drops the oldest that does not stay.
const MAX_WAITING: usize = 20;
const STAY: Duration = Duration::from_secs(10);
const T_EXPIRE: usize = 1;

struct Card {
    a: Alert,
    /// When it first came on screen; None while it waits.
    since: Option<Instant>,
    /// The sound is still to be played.
    ring: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Close(usize),
    Action(usize, usize),
}

struct Window {
    hwnd: HWND,
    surface: Surface,
    scale: f32,
}

#[derive(Default)]
struct Host {
    cards: Vec<Card>,
    win: Option<Window>,
    hover: Option<Hit>,
    /// The pointer is over the stack: nothing expires under it.
    inside: bool,
}

thread_local! {
    static HOST: RefCell<Host> = RefCell::new(Host::default());
}

/// Takes in an alert posted by `show` (UI thread, app state may be held).
pub fn receive(a: Alert) {
    HOST.with(|h| {
        let mut h = h.borrow_mut();
        h.cards.retain(|c| c.a.key != a.key);
        h.cards.push(Card { ring: a.sound, a, since: None });
        if h.cards.len() > MAX_WAITING {
            let i = h.cards.iter().position(|c| !c.a.stays).unwrap_or(0);
            h.cards.remove(i);
        }
    });
    refresh();
}

/// Takes the alert `key` off the screen, if it is there.
pub fn dismiss(key: &str) {
    let gone = HOST.with(|h| {
        let mut h = h.borrow_mut();
        let n = h.cards.len();
        h.cards.retain(|c| c.a.key != key);
        n != h.cards.len()
    });
    if gone {
        refresh();
    }
}

/// Places and draws the stack again once the app state is free: a fullscreen app was left,
/// the PC was unlocked, the displays changed.
pub fn refresh() {
    app::defer(service);
}

/// `refresh`, when there is anything to show.
pub fn refresh_if_any() {
    if HOST.with(|h| h.try_borrow().is_ok_and(|h| !h.cards.is_empty())) {
        refresh();
    }
}

/// A card with this key has not been dealt with yet.
pub fn is_waiting(key: &str) -> bool {
    HOST.with(|h| h.try_borrow().is_ok_and(|h| h.cards.iter().any(|c| c.a.key == key)))
}

/// Lets go of the window, before the graphics device it draws with goes away or at exit.
pub fn drop_window() {
    if let Some(w) = HOST.with(|h| h.borrow_mut().win.take()) {
        unsafe {
            let _ = DestroyWindow(w.hwnd);
        }
    }
}

fn card_h(a: &Alert) -> f32 {
    HEAD + if a.actions.is_empty() { 0.0 } else { ACTIONS }
}

/// Where each of `cards` goes, in window DIPs, and the height of the stack.
fn stack(heights: impl Iterator<Item = f32>) -> (Vec<Rect>, f32) {
    let mut y = 0.0;
    let rects: Vec<Rect> = heights
        .map(|h| {
            let r = Rect::new(0.0, y, W, h);
            y += h + GAP;
            r
        })
        .collect();
    (rects, (y - GAP).max(0.0))
}

fn close_rect(card: Rect) -> Rect {
    Rect::new(card.right() - 34.0, card.y + 8.0, 26.0, 26.0)
}

fn action_rect(card: Rect, i: usize, n: usize) -> Rect {
    let n = n.clamp(1, 2) as f32;
    let w = (card.w - 24.0 - GAP * (n - 1.0)) / n;
    Rect::new(card.x + 12.0 + i as f32 * (w + GAP), card.bottom() - 40.0, w, 30.0)
}

fn hit(h: &Host, at: Pt) -> Option<Hit> {
    let (rects, _) = stack(h.cards.iter().take(MAX_SHOWN).map(|c| card_h(&c.a)));
    rects.iter().zip(&h.cards).enumerate().find_map(|(i, (r, c))| {
        if close_rect(*r).contains(at) {
            return Some(Hit::Close(i));
        }
        let n = c.a.actions.len().min(2);
        (0..n).find(|&k| action_rect(*r, k, n).contains(at)).map(|k| Hit::Action(i, k))
    })
}

/// Top-left of a `size` px stack at the right end of `monitor`, clear of the dock.
fn place(size: (i32, i32), edge: Edge, edge_y: i32, monitor: RECT, scale: f32) -> (i32, i32) {
    let gap = (12.0 * scale) as i32;
    let x = (monitor.right - size.0 - gap).max(monitor.left);
    let y = match edge {
        Edge::Bottom => edge_y - size.1 - gap,
        Edge::Top => edge_y + gap,
    };
    (x, y.min(monitor.bottom - size.1).max(monitor.top))
}

fn service() {
    let mut rings = false;
    app::with(|a| {
        let cfg = a.cfg.alerts;
        HOST.with(|h| {
            let Ok(mut h) = h.try_borrow_mut() else { return };
            let h = &mut *h;
            // The main dock, else one that can be seen.
            let free = |d: &&Dock| !d.is_unseen();
            let dock = std::iter::once(&a.dock).chain(a.extra.iter()).find(free);
            let locked = crate::dock::session_locked();
            let shows = !locked && (dock.is_some() || cfg.over_fullscreen == OverFullscreen::Show);
            if shows || cfg.over_fullscreen != OverFullscreen::Wait {
                for c in h.cards.iter_mut() {
                    rings |= std::mem::take(&mut c.ring);
                }
            }
            if h.cards.is_empty() || !shows {
                h.hide();
                return;
            }
            let dock = dock.unwrap_or(&a.dock);
            if let Err(e) = dock.with_env(&a.cfg, |env| h.present(&a.gpu, env)) {
                crate::log(&format!("alert card: {e}"));
                if let Some(w) = h.win.take() {
                    unsafe {
                        let _ = DestroyWindow(w.hwnd);
                    }
                }
                if crate::render::is_device_lost(&e) {
                    app::recover_gpu();
                }
            }
        });
        if rings {
            ring(cfg.sound);
        }
    });
}

impl Host {
    fn hide(&mut self) {
        (self.hover, self.inside) = (None, false);
        // Seen again, a card gets its full time.
        self.cards.iter_mut().for_each(|c| c.since = None);
        if let Some(w) = &self.win {
            unsafe {
                let _ = ShowWindow(w.hwnd, SW_HIDE);
                let _ = KillTimer(Some(w.hwnd), T_EXPIRE);
            }
        }
    }

    fn present(&mut self, gpu: &crate::render::Gpu, env: &Env) -> Result<()> {
        if self.win.is_none() {
            self.win = Some(create(gpu)?);
        }
        let now = Instant::now();
        for c in self.cards.iter_mut().take(MAX_SHOWN) {
            c.since.get_or_insert(now);
        }
        let (rects, total) = stack(self.cards.iter().take(MAX_SHOWN).map(|c| card_h(&c.a)));
        let win = self.win.as_mut().expect("made above");
        win.scale = env.scale;
        let (wp, hp) = ((W * env.scale).ceil() as i32, (total * env.scale).ceil() as i32);
        let (x, y) = place((wp, hp), env.edge, env.dock_edge_y(), env.monitor, env.scale);
        win.surface.resize(gpu, wp as u32, hp as u32, env.scale * 96.0)?;
        draw(&win.surface.begin(gpu, None), &rects, &self.cards, self.hover, env);
        win.surface.end(gpu)?;
        unsafe {
            let _ = SetWindowPos(win.hwnd, Some(HWND_TOPMOST), x, y, wp, hp, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let left = self.cards.iter().take(MAX_SHOWN).filter(|c| !c.a.stays).filter_map(|c| c.since).map(|s| STAY.saturating_sub(s.elapsed())).min();
            match left.filter(|_| !self.inside) {
                Some(l) => {
                    SetTimer(Some(win.hwnd), T_EXPIRE, (l.as_millis() as u32).max(50), None);
                }
                None => {
                    let _ = KillTimer(Some(win.hwnd), T_EXPIRE);
                }
            }
        }
        Ok(())
    }
}

fn draw(cv: &Canvas, rects: &[Rect], cards: &[Card], hover: Option<Hit>, env: &Env) {
    let t = env.t;
    for (i, (r, c)) in rects.iter().zip(cards).enumerate() {
        let card = r.inset(0.5, 0.5);
        cv.fill_rrect(card, theme::RADIUS_MD, t.surface_solid);
        cv.stroke_rrect(card, theme::RADIUS_MD, t.line_strong, 1.0);
        let badge = Rect::new(r.x + 12.0, r.y + 14.0, 36.0, 36.0);
        cv.fill_rrect(badge, theme::RADIUS_SM, t.accent_soft);
        cv.icon(c.a.icon, badge.cx(), badge.cy(), 20.0, t.accent, true);
        let tx = r.x + 58.0;
        cv.text(&c.a.title, Rect::new(tx, r.y + 13.0, W - 58.0 - 40.0, 20.0), 14.0, 600, t.text, Align::Leading);
        cv.text(&c.a.message, Rect::new(tx, r.y + 33.0, W - 58.0 - 12.0, 18.0), 12.5, 400, t.text2, Align::Leading);
        ui::icon_button(cv, close_rect(*r), "close", false, hover == Some(Hit::Close(i)), env);
        let n = c.a.actions.len().min(2);
        for (k, act) in c.a.actions.iter().take(2).enumerate() {
            ui::button(cv, action_rect(*r, k, n), &act.label, None, k == 0, hover == Some(Hit::Action(i, k)), env);
        }
    }
}

fn create(gpu: &crate::render::Gpu) -> Result<Window> {
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let class = w!("SuiDock.Alerts");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(ex, class, w!("SuiDock alerts"), WS_POPUP, 0, 0, 10, 10, None, None, Some(inst.into()), None)?;
        let surface = Surface::new(gpu, hwnd, 10, 10, 96.0)?;
        Ok(Window { hwnd, surface, scale: 1.0 })
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = crate::shell::guard::contain("an alert", || message(hwnd, msg, wp, lp)).flatten();
    app::run_deferred();
    match r {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if msg == WM_MOUSEACTIVATE {
        return Some(LRESULT(MA_NOACTIVATE as isize));
    }
    if !matches!(msg, WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONUP | WM_TIMER) {
        return None;
    }
    HOST.with(|h| {
        // Sent while the stack is being placed: nothing the user did.
        let Ok(mut h) = h.try_borrow_mut() else { return Some(LRESULT(0)) };
        let scale = h.win.as_ref().map_or(1.0, |w| w.scale);
        let at = Pt { x: (lp.0 as i16) as f32 / scale, y: ((lp.0 >> 16) as i16) as f32 / scale };
        match msg {
            WM_MOUSEMOVE => {
                let over = hit(&h, at);
                if !h.inside {
                    h.inside = true;
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    unsafe {
                        let _ = TrackMouseEvent(&mut t);
                        let _ = KillTimer(Some(hwnd), T_EXPIRE);
                    }
                }
                if over != h.hover {
                    h.hover = over;
                    refresh();
                }
            }
            WM_MOUSELEAVE => {
                (h.hover, h.inside) = (None, false);
                // Time to read on after looking away.
                for c in h.cards.iter_mut().filter(|c| c.since.is_some()) {
                    c.since = Some(Instant::now());
                }
                refresh();
            }
            WM_TIMER if wp.0 == T_EXPIRE => {
                h.cards.retain(|c| c.a.stays || c.since.is_none_or(|s| s.elapsed() < STAY));
                refresh();
            }
            WM_LBUTTONUP => {
                if let Some(over) = hit(&h, at) {
                    let (Hit::Close(i) | Hit::Action(i, _)) = over;
                    let mut card = h.cards.remove(i);
                    h.hover = None;
                    if let Hit::Action(_, k) = over {
                        let act = card.a.actions.swap_remove(k);
                        app::defer(act.run);
                    }
                    refresh();
                }
            }
            _ => {}
        }
        Some(LRESULT(0))
    })
}

/// Plays `sound` without waiting for it.
pub fn ring(sound: AlertSound) {
    let file = match sound {
        AlertSound::None => return,
        AlertSound::System => None,
        AlertSound::Chime => Some("chimes.wav"),
        AlertSound::Alarm => Some("Alarm01.wav"),
    };
    let played = file.is_some_and(|f| {
        let dir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let path = HSTRING::from(format!(r"{dir}\Media\{f}"));
        unsafe { PlaySoundW(&path, None, SND_FILENAME | SND_ASYNC | SND_NODEFAULT).as_bool() }
    });
    if !played {
        unsafe {
            let _ = MessageBeep(MB_ICONASTERISK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(key: &str, actions: usize) -> Alert {
        let actions = (0..actions).map(|i| Action::new(format!("{i}"), || {})).collect();
        Alert { key: key.into(), icon: "timer", title: String::new(), message: String::new(), sound: false, stays: false, actions }
    }

    fn host(cards: Vec<Alert>) -> Host {
        Host { cards: cards.into_iter().map(|a| Card { a, since: None, ring: false }).collect(), ..Default::default() }
    }

    #[test]
    fn buttons_are_hit_on_their_own_card() {
        let h = host(vec![alert("a", 2), alert("b", 0), alert("c", 1), alert("d", 1)]);
        let (rects, total) = stack(h.cards.iter().take(MAX_SHOWN).map(|c| card_h(&c.a)));
        assert_eq!(total, HEAD * 3.0 + ACTIONS * 2.0 + GAP * 2.0);
        let mid = |r: Rect| Pt { x: r.cx(), y: r.cy() };
        assert_eq!(hit(&h, mid(action_rect(rects[0], 1, 2))), Some(Hit::Action(0, 1)));
        assert_eq!(hit(&h, mid(close_rect(rects[1]))), Some(Hit::Close(1)));
        assert_eq!(hit(&h, mid(action_rect(rects[2], 0, 1))), Some(Hit::Action(2, 0)));
        assert_eq!(hit(&h, Pt { x: 100.0, y: rects[1].cy() }), None);
    }

    #[test]
    fn the_stack_stays_beside_the_dock_and_on_its_monitor() {
        let mon = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert_eq!(place((340, 64), Edge::Bottom, 1030, mon, 1.0), (3488, 954));
        assert_eq!(place((340, 64), Edge::Top, 50, mon, 1.0), (3488, 62));
        assert_eq!(place((340, 2000), Edge::Bottom, 1030, mon, 1.0).1, 0);
    }

    #[test]
    fn old_settings_keep_the_windows_sound() {
        let c: AlertCfg = serde_json::from_str("{}").unwrap();
        assert_eq!((c.sound, c.over_fullscreen), (AlertSound::System, OverFullscreen::SoundOnly));
    }

    /// Draws a stack into the folder `SUIDOCK_FRAMES` as raw BGRA.
    #[test]
    #[ignore]
    fn alert_snapshot() {
        let Some(dir) = std::env::var_os("SUIDOCK_FRAMES").map(std::path::PathBuf::from) else { return };
        let gpu = crate::render::Gpu::new(false).unwrap();
        let cfg = crate::config::Config::default();
        let mut long = alert("b", 2);
        (long.title, long.message) = ("A reminder whose title is far too long for one line of the card".into(), "And a message that also goes on for much longer than there is room".into());
        long.actions = vec![Action::new("Done", || {}), Action::new("Snooze 5 min", || {})];
        let mut short = alert("a", 0);
        (short.title, short.message) = ("Focus round done".into(), "Next: short break, 5 min".into());
        let h = host(vec![long, short]);
        let (rects, total) = stack(h.cards.iter().map(|c| card_h(&c.a)));
        for (name, t) in [("dark", theme::DARK), ("light", theme::LIGHT)] {
            let env = crate::widgets::focus::test_env(&t, &cfg);
            let (w, hp) = ((W * 2.0) as u32, (total * 2.0) as u32);
            let target = crate::dock::pulse::render_check::Target::new(&gpu, w, hp, 2.0);
            target.paint(&gpu, None, &|cv| draw(cv, &rects, &h.cards, Some(Hit::Action(0, 1)), &env));
            std::fs::write(dir.join(format!("alerts-{name}_{w}x{hp}.bgra")), target.pixels(&gpu)).unwrap();
        }
        std::mem::forget(gpu);
    }
}
