//! SuiDock's right-click menus: a native popup drawn with the Sui tokens (solid card,
//! 1px strong border, hover pills, accent checks), never a stock Win32 menu. It follows the
//! theme setting, updates in place when settings change, and supports arrow keys, Enter,
//! Space and Esc. `show` is the dock's own menu; widgets build theirs with `Context`.
//! Arranging widgets and the dock's settings live in the customize window
//! (`customize.rs`); the dock menu keeps the quick actions.

use std::cell::Cell;

use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_END, VK_HOME, VK_RETURN, VK_SPACE, VK_UP};

use super::customize::{self, Tab};
use super::panel::{self, Panel, Reply};
use crate::app;
use crate::config::{Config, DockMode, Edge};
use crate::render::text::{Align, Font};
use crate::render::{canvas, Canvas, Pt, Rect};
use crate::theme;
use crate::widgets::{ui, Btn, Env, Kind, MenuItem, Mods, Note};

const ROW_H: f32 = 32.0;
const SEP_H: f32 = 9.0;
const HEAD_H: f32 = 30.0;
const PAD: f32 = 6.0;
const MIN_W: f32 = 232.0;
const LABEL: f32 = 13.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlignTarget {
    Zone(usize),
    CustomDock(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Customize(Tab),
    CustomizeWidget(Kind),
    Remove(Kind),
    Widget(Kind, u32),
    Edge,
    AutoHide,
    Floating,
    CycleAlign,
    LiveCapture,
    Minimal,
    TaskManager,
    /// An item of a `Context` menu, answered by its callback.
    Command(u32),
}

enum Entry {
    Header(String),
    Sep,
    Item { icon: &'static str, label: String, act: Act, danger: bool },
}

impl Entry {
    fn height(&self) -> f32 {
        match self {
            Entry::Header(_) => HEAD_H,
            Entry::Sep => SEP_H,
            Entry::Item { .. } => ROW_H,
        }
    }
    fn is_item(&self) -> bool {
        matches!(self, Entry::Item { .. })
    }
}

/// The monitor of the dock a menu was opened on.
#[derive(Clone, Debug)]
pub struct Monitor {
    pub device: String,
    pub primary: bool,
}

pub struct Menu {
    /// Set for the dock's own menu; a widget's `Context` menu needs none.
    monitor: Option<Monitor>,
    entries: Vec<Entry>,
    /// Widget items carry their own checked flag; re-read live for the dock's toggles.
    widget_checks: Vec<(u32, bool)>,
    align_target: Option<AlignTarget>,
    hover: Option<usize>,
    width: f32,
    on_pick: Option<Box<dyn FnOnce(u32)>>,
}

thread_local! {
    /// Menus alive right now (queued or on screen).
    static LIVE: Cell<u32> = const { Cell::new(0) };
}

/// True while a menu is open, so hover popups must not replace it.
pub fn is_open() -> bool {
    LIVE.with(Cell::get) > 0
}

impl Drop for Menu {
    fn drop(&mut self) {
        LIVE.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

/// A widget's own right-click menu (apps, tray icons, files, power).
#[derive(Default)]
pub struct Context {
    entries: Vec<Entry>,
}

impl Context {
    pub fn new() -> Context {
        Context::default()
    }
    /// A dimmed caption naming what the items below act on.
    pub fn header(&mut self, text: impl Into<String>) {
        self.entries.push(Entry::Header(text.into()));
    }
    pub fn sep(&mut self) {
        self.entries.push(Entry::Sep);
    }
    pub fn item(&mut self, id: u32, icon: &'static str, label: impl Into<String>) {
        self.push(id, icon, label.into(), false);
    }
    /// The dock's own "Customize dock..." entry, which the menu answers itself.
    pub fn customize_dock(&mut self) {
        self.entries.push(customize_entry());
    }
    /// "<Widget> settings...", which opens that widget's settings window; the menu answers it itself.
    pub fn customize_widget(&mut self, k: Kind) {
        if customize::widget_has_settings(k) {
            self.entries.push(Entry::Item { icon: "tune", label: format!("Customize {}...", k.name().to_lowercase()), act: Act::CustomizeWidget(k), danger: false });
        }
    }
    /// A destructive item, drawn in the danger colour.
    pub fn danger(&mut self, id: u32, icon: &'static str, label: impl Into<String>) {
        self.push(id, icon, label.into(), true);
    }
    fn push(&mut self, id: u32, icon: &'static str, label: String, danger: bool) {
        self.entries.push(Entry::Item { icon, label, act: Act::Command(id), danger });
    }
    /// Opens at the screen point `at`; `on_pick` gets the chosen id once the menu has closed
    /// (it runs deferred, so it may pump messages). Call from a dock or panel callback, not
    /// from `app::defer`, so the same dock shows it.
    pub fn open(self, at: (i32, i32), on_pick: impl FnOnce(u32) + 'static) {
        present(self.entries, Vec::new(), None, None, Some(Box::new(on_pick)), at);
    }
}

fn customize_entry() -> Entry {
    Entry::Item { icon: "tune", label: "Customize dock...".into(), act: Act::Customize(Tab::Appearance), danger: false }
}

/// Builds the menu for the widget `on` (None = empty dock space) and opens it at `screen`.
/// `own` holds the widget's own items. Call from the dock's message handler.
pub fn show(on: Option<Kind>, own: Vec<MenuItem>, zone: usize, align_target: Option<AlignTarget>, monitor: Monitor, screen: (i32, i32)) {
    let mut entries = Vec::new();
    let mut checks = Vec::new();
    let item = |icon, label: &str, act| Entry::Item { icon, label: label.to_string(), act, danger: false };

    entries.push(Entry::Header(on.map(|k| k.name()).unwrap_or("SuiDock").to_string()));
    if let Some(k) = on {
        for it in &own {
            if it.label.is_empty() {
                entries.push(Entry::Sep);
            } else {
                let id = it.id.min(99);
                checks.push((id, it.checked));
                entries.push(item("", &it.label, Act::Widget(k, id)));
            }
        }
        if customize::widget_has_settings(k) {
            entries.push(item("tune", &format!("{} settings...", k.name()), Act::CustomizeWidget(k)));
        }
        entries.push(item("remove", &format!("Remove {}", k.name()), Act::Remove(k)));
        entries.push(Entry::Sep);
    }
    entries.push(item("add", "Add widgets...", Act::Customize(Tab::Widgets)));
    entries.push(customize_entry());
    entries.push(Entry::Sep);
    entries.push(item("expand_less", "", Act::Edge));
    entries.push(item("more_horiz", "Minimal dock", Act::Minimal));
    entries.push(item("visibility_off", "Auto-hide", Act::AutoHide));
    entries.push(item("dock_to_bottom", "Floating pill", Act::Floating));
    if align_target.is_some() {
        entries.push(item("swap_horiz", "", Act::CycleAlign));
    }
    entries.push(item("visibility", "Live capture", Act::LiveCapture));
    entries.push(item("monitor_heart", "Task Manager", Act::TaskManager));

    customize::set_zone(zone);
    present(entries, checks, align_target, Some(monitor), None, screen);
}

fn present(
    entries: Vec<Entry>,
    widget_checks: Vec<(u32, bool)>,
    align_target: Option<AlignTarget>,
    monitor: Option<Monitor>,
    on_pick: Option<Box<dyn FnOnce(u32)>>,
    screen: (i32, i32),
) {
    let width = entries
        .iter()
        .map(|e| match e {
            Entry::Item { label, act, .. } => {
                // Dynamic items measure their longest form.
                let l = if !label.is_empty() {
                    label.as_str()
                } else if matches!(act, Act::CycleAlign) {
                    "Align: Distributed"
                } else {
                    "Move dock to bottom"
                };
                canvas::text_width(l, Font::Text, LABEL, 400) + 96.0
            }
            Entry::Header(h) => canvas::text_width(h, Font::Text, ui::SMALL, 600) + 40.0,
            Entry::Sep => 0.0,
        })
        .fold(MIN_W, f32::max)
        .min(360.0);
    LIVE.with(|c| c.set(c.get() + 1));
    let menu = Menu { monitor, entries, widget_checks, align_target, hover: None, width, on_pick };
    panel::open_at(screen, Box::new(menu));
}

impl Menu {
    fn rows(&self, r: Rect) -> impl Iterator<Item = (usize, Rect)> + '_ {
        let mut y = r.y + PAD;
        let x = r.x + PAD;
        let w = r.w - 2.0 * PAD;
        self.entries.iter().enumerate().map(move |(i, e)| {
            let h = e.height();
            let rr = Rect::new(x, y, w, h);
            y += h;
            (i, rr)
        })
    }

    fn at(&self, p: Pt, r: Rect) -> Option<usize> {
        self.rows(r).find(|(i, rr)| self.entries[*i].is_item() && rr.contains(p)).map(|(i, _)| i)
    }

    /// Icon, label and check mark, read live from the settings where they depend on them.
    fn label(&self, e: &Entry, env: &Env) -> (&'static str, String, bool) {
        let Entry::Item { icon, label, act, .. } = e else { return ("", String::new(), false) };
        match act {
            Act::Edge if env.cfg.edge == Edge::Bottom => ("expand_less", "Move dock to top".into(), false),
            Act::Edge => ("expand_more", "Move dock to bottom".into(), false),
            Act::Minimal => (icon, label.clone(), env.cfg.minimal),
            Act::AutoHide => (icon, label.clone(), env.cfg.slides()),
            Act::Floating => (icon, label.clone(), !env.cfg.minimal && env.cfg.mode == DockMode::Floating),
            Act::CycleAlign => {
                let align = match self.align_target.as_ref() {
                    Some(AlignTarget::CustomDock(id)) => env
                        .cfg
                        .custom_docks
                        .iter()
                        .find(|d| d.id == *id)
                        .map(|d| d.align)
                        .unwrap_or_default(),
                    Some(AlignTarget::Zone(zi)) => env.cfg.capsules.align(*zi),
                    None => crate::config::ContentAlign::Center,
                };
                (icon, format!("Align: {}", align.label()), false)
            }
            Act::LiveCapture => (icon, label.clone(), env.cfg.effective_live_mode() != crate::config::LiveMode::Off),
            Act::Widget(_, id) => (icon, label.clone(), self.widget_checks.iter().any(|c| c.0 == *id && c.1)),
            _ => (icon, label.clone(), false),
        }
    }

    /// Moves the keyboard highlight by `dir`, skipping headers and separators, wrapping.
    fn step(&mut self, dir: i32) {
        let n = self.entries.len() as i32;
        let mut i = self.hover.map(|h| h as i32).unwrap_or(if dir > 0 { -1 } else { n });
        for _ in 0..n {
            i = (i + dir).rem_euclid(n);
            if self.entries[i as usize].is_item() {
                self.hover = Some(i as usize);
                return;
            }
        }
    }

    fn activate(&mut self, i: usize) -> Reply {
        let Some(Entry::Item { act, .. }) = self.entries.get(i) else { return Reply::None };
        match *act {
            Act::Command(id) => {
                if let Some(pick) = self.on_pick.take() {
                    app::defer(move || pick(id));
                }
            }
            Act::CycleAlign => {
                if let Some(target) = self.align_target.clone() {
                    app::defer(move || cycle_align(target));
                }
            }
            act => {
                let monitor = self.monitor.clone();
                app::defer(move || run(act, monitor));
            }
        }
        Reply::Close
    }
}

/// Turns `mode` on, which ends the minimal dock overriding it, or back to reserving space.
fn toggle_mode(cfg: &mut Config, mode: DockMode) {
    let on = !cfg.minimal && cfg.mode == mode;
    cfg.mode = if on { DockMode::Reserved } else { mode };
    cfg.minimal = false;
}

/// Changes where and how the dock sits, on the monitor the menu was opened on.
fn change_dock(monitor: Option<Monitor>, change: impl FnOnce(&mut Config) + 'static) {
    app::update_config(move |cfg| match monitor {
        Some(m) => cfg.change_dock_on(&m.device, m.primary, change),
        None => change(cfg),
    });
}

fn run(act: Act, monitor: Option<Monitor>) {
    match act {
        Act::Customize(tab) => customize::open(tab),
        Act::CustomizeWidget(k) => customize::open_widget(k),
        Act::Remove(k) => app::update_config(move |cfg| {
            crate::dock::customize::remove_widget(cfg, k);
        }),
        Act::Widget(k, id) => {
            app::with(|a| {
                let device = monitor.as_ref().map(|m| m.device.as_str());
                let dock = a.extra.iter_mut().find(|d| Some(d.monitor_device()) == device).unwrap_or(&mut a.dock);
                dock.widget_menu_pick(k, id, &a.cfg);
            });
        }
        Act::Edge => change_dock(monitor, |cfg| cfg.edge = if cfg.edge == Edge::Bottom { Edge::Top } else { Edge::Bottom }),
        Act::Minimal => change_dock(monitor, |cfg| cfg.minimal = !cfg.minimal),
        Act::AutoHide => change_dock(monitor, |cfg| toggle_mode(cfg, DockMode::AutoHide)),
        Act::Floating => change_dock(monitor, |cfg| toggle_mode(cfg, DockMode::Floating)),
        Act::CycleAlign => {}
        Act::LiveCapture => app::update_config(|cfg| {
            let on = cfg.effective_live_mode() == crate::config::LiveMode::Off;
            cfg.live_glass = on;
            cfg.live_mode = Some(if on { crate::config::LiveMode::Always } else { crate::config::LiveMode::Off });
            if on {
                cfg.renderer = crate::config::Renderer::Gpu;
            }
        }),
        Act::TaskManager => crate::sys::open("taskmgr.exe"),
        Act::Command(_) => {}
    }
}

fn cycle_align(target: AlignTarget) {
    app::update_config(move |cfg| match target {
        AlignTarget::CustomDock(id) => {
            if let Some(cd) = cfg.custom_docks.iter_mut().find(|d| d.id == id) {
                cd.align = cd.align.next();
            }
        }
        AlignTarget::Zone(zi) => {
            let next = cfg.capsules.align(zi).next();
            cfg.capsules.set_align(zi, next);
        }
    });
}

impl Panel for Menu {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (self.width, self.entries.iter().map(Entry::height).sum::<f32>() + 2.0 * PAD)
    }

    fn own_theme(&self) -> bool {
        true
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        for (i, rr) in self.rows(r) {
            let e = &self.entries[i];
            match e {
                Entry::Header(h) => {
                    cv.text(h, Rect::new(rr.x + 10.0, rr.y + 2.0, rr.w - 20.0, rr.h - 4.0), ui::SMALL, 600, t.text3, Align::Leading);
                }
                Entry::Sep => cv.fill_rect(Rect::new(rr.x + 4.0, rr.cy().floor(), rr.w - 8.0, 1.0), t.line),
                Entry::Item { danger, .. } => {
                    let hovered = self.hover == Some(i);
                    if hovered {
                        let fill = if *danger { t.danger.a(0.14) } else { t.surface3 };
                        cv.fill_rrect(rr, theme::RADIUS_SM, fill);
                    }
                    let (icon, label, check) = self.label(e, env);
                    let fg = if *danger { t.danger } else { t.text };
                    let ic = if *danger { t.danger } else if hovered { t.text } else { t.text2 };
                    if !icon.is_empty() {
                        cv.icon(icon, rr.x + 20.0, rr.cy(), 18.0, ic, false);
                    }
                    cv.text(&label, Rect::new(rr.x + 40.0, rr.y, rr.w - 76.0, rr.h), LABEL, if hovered { 500 } else { 400 }, fg, Align::Leading);
                    if check {
                        cv.icon("check", rr.right() - 18.0, rr.cy(), 18.0, t.accent, false);
                    }
                }
            }
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.at(p, r));
        // Leaving the card keeps a keyboard highlight; a pointer over a row replaces it.
        if at.is_none() || h == self.hover {
            return Reply::None;
        }
        self.hover = h;
        Reply::Redraw
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn == Btn::Middle {
            return Reply::None;
        }
        match self.at(at, r) {
            Some(i) => self.activate(i),
            None => Reply::None,
        }
    }

    fn key(&mut self, vk: u16, _mods: Mods, _env: &Env) -> Reply {
        match vk {
            v if v == VK_DOWN.0 => self.step(1),
            v if v == VK_UP.0 => self.step(-1),
            v if v == VK_HOME.0 => {
                self.hover = None;
                self.step(1)
            }
            v if v == VK_END.0 => {
                self.hover = None;
                self.step(-1)
            }
            v if v == VK_RETURN.0 || v == VK_SPACE.0 => {
                return match self.hover {
                    Some(i) => self.activate(i),
                    None => Reply::None,
                };
            }
            _ => return Reply::None,
        }
        Reply::Redraw
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        Reply::redraw(matches!(n, Note::Setting | Note::Display))
    }
}
