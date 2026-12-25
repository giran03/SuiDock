//! Virtual desktop indicator, switcher and manager (P2).
//!
//! A desktop's own name and icon are kept in SuiDock's settings, keyed by its GUID: Windows
//! offers no supported way to rename a desktop from outside.

use std::time::Instant;

use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN};

use super::{start_icon, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::app;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::shell::vdesktop::{self, DesktopInfo};
use crate::theme;

/// Symbols offered for the widget; the first is the default.
pub const PRESETS: [&str; 12] = [
    "desktop_windows", "grid_view", "window", "layers", "view_carousel", "dashboard",
    "laptop_windows", "monitor", "workspaces", "tab", "rocket_launch", "star",
];
/// Symbols offered for one desktop.
pub const DESK_ICONS: [&str; 13] = [
    "work", "home", "code", "sports_esports", "chat", "music_note", "brush", "school",
    "public", "science", "star", "bolt", "mail",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VDesktopStyle {
    #[default]
    Dots,
    Numbers,
    Names,
    Tiles,
    Icon,
}

impl VDesktopStyle {
    pub const ALL: [VDesktopStyle; 5] =
        [VDesktopStyle::Dots, VDesktopStyle::Numbers, VDesktopStyle::Names, VDesktopStyle::Tiles, VDesktopStyle::Icon];

    /// Whether the style shows the widget's icon.
    pub fn has_icon(self) -> bool {
        matches!(self, VDesktopStyle::Numbers | VDesktopStyle::Names | VDesktopStyle::Icon)
    }
}

/// What the user gave one desktop. Empty fields mean Windows' name and no icon.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Desk {
    pub id: String,
    pub name: String,
    pub icon: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub style: VDesktopStyle,
    pub wheel_switch: bool,
    pub active_capsule: bool,
    /// Dots in a column, tiles in two rows, or the icon above the text.
    pub vertical: bool,
    pub manage_button: bool,
    /// A name from `PRESETS`.
    pub icon: String,
    /// File name of the user's picture in the icons folder; empty for a preset.
    pub image: String,
    pub desks: Vec<Desk>,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            style: VDesktopStyle::Dots,
            wheel_switch: true,
            active_capsule: true,
            vertical: false,
            manage_button: true,
            icon: PRESETS[0].into(),
            image: String::new(),
            desks: Vec::new(),
        }
    }
}

impl Opts {
    pub fn preset(&self) -> &'static str {
        PRESETS.into_iter().find(|p| *p == self.icon).unwrap_or(PRESETS[0])
    }

    pub fn image_name(&self) -> Option<&str> {
        start_icon::picture_name(Kind::VirtualDesktops, &self.image)
    }

    fn desk(&self, id: Option<&[u8; 16]>) -> Option<&Desk> {
        let id = vdesktop::format_guid(id?);
        self.desks.iter().find(|d| d.id == id)
    }

    /// The name shown for desktop `i`: the user's own, else Windows'.
    fn name<'a>(&'a self, info: &'a DesktopInfo, i: usize) -> &'a str {
        self.desk(info.ids.get(i))
            .map(|d| d.name.as_str())
            .filter(|n| !n.is_empty())
            .or_else(|| info.names.get(i).map(String::as_str))
            .unwrap_or("Desktop 1")
    }

    /// The icon the user gave desktop `i`, if any.
    fn desk_icon(&self, info: &DesktopInfo, i: usize) -> Option<&'static str> {
        let icon = &self.desk(info.ids.get(i))?.icon;
        DESK_ICONS.into_iter().find(|n| n == icon)
    }

    /// Stores what the user gave desktop `id`, dropping entries for desktops that are gone.
    fn set_desk(&mut self, id: &[u8; 16], name: &str, icon: &str, live: &[[u8; 16]]) {
        let live: Vec<String> = live.iter().map(vdesktop::format_guid).collect();
        let id = vdesktop::format_guid(id);
        self.desks.retain(|d| d.id != id && live.contains(&d.id));
        let name = name.trim();
        if !name.is_empty() || !icon.is_empty() {
            self.desks.push(Desk { id, name: name.into(), icon: icon.into() });
        }
    }
}

fn opts(env: &Env) -> Opts {
    env.cfg.opt(Kind::VirtualDesktops.id())
}

pub fn create(_kind: Kind) -> Box<dyn Widget> {
    Box::new(VirtualDesktops { info: DesktopInfo::default() })
}

pub struct VirtualDesktops {
    info: DesktopInfo,
}

/// Width of the manage button at the widget's end.
const MANAGE_W: f32 = 24.0;
const TILE_GAP: f32 = 3.0;
/// The right-click entry that opens the manager.
pub const MENU_MANAGE: u32 = 12;

/// The widget's slot without the manage button, and that button.
fn split(r: Rect, o: &Opts) -> (Rect, Option<Rect>) {
    if !o.manage_button {
        return (r, None);
    }
    let body = Rect::new(r.x, r.y, (r.w - MANAGE_W).max(0.0), r.h);
    let side = MANAGE_W.min(r.h);
    (body, Some(Rect::new(body.right() - 2.0, r.cy() - side / 2.0, side, side)))
}

/// The dots grow and shrink with the icon scale.
fn dots_zoom(env: &Env) -> f32 {
    super::graphic_zoom(env, 8.0)
}

/// How many rows of tiles, how many in each, and a tile's side, in a slot `h` high.
fn tile_grid(n: usize, vertical: bool, h: f32, icon: f32) -> (usize, usize, f32) {
    let rows = if vertical && n > 1 { 2 } else { 1 };
    let room = (h - 8.0 - (rows - 1) as f32 * TILE_GAP) / rows as f32;
    (rows, n.div_ceil(rows), (icon * 1.15).min(room).max(10.0))
}

fn tiles(r: Rect, n: usize, vertical: bool, icon: f32) -> Vec<Rect> {
    let (rows, cols, side) = tile_grid(n, vertical, r.h, icon);
    let span = |count: usize| count as f32 * side + count.saturating_sub(1) as f32 * TILE_GAP;
    let (x0, y0) = (r.cx() - span(cols) / 2.0, r.cy() - span(rows) / 2.0);
    (0..n)
        .map(|i| {
            let (col, row) = ((i % cols) as f32, (i / cols) as f32);
            Rect::new(x0 + col * (side + TILE_GAP), y0 + row * (side + TILE_GAP), side, side)
        })
        .collect()
}

impl VirtualDesktops {
    fn shown(&self) -> usize {
        self.info.count.clamp(1, 12)
    }

    fn label(&self) -> String {
        format!("{}/{}", self.info.current + 1, self.info.count.max(1))
    }

    fn text<'a>(&'a self, o: &'a Opts) -> std::borrow::Cow<'a, str> {
        if o.style == VDesktopStyle::Names {
            o.name(&self.info, self.info.current).into()
        } else {
            self.label().into()
        }
    }

    /// The current desktop's icon, else the user's picture, else the chosen symbol.
    fn draw_icon(&self, cv: &mut Canvas, at: Rect, o: &Opts, env: &Env) {
        let own = o.desk_icon(&self.info, self.info.current);
        if own.is_none() {
            if let Some(name) = o.image_name() {
                if start_icon::draw_picture(cv, at, Kind::VirtualDesktops, name, true, env) {
                    return;
                }
            }
        }
        cv.icon(own.unwrap_or(o.preset()), at.cx(), at.cy(), env.icon.min(at.h), env.t.icon(), false);
    }

    fn draw_dots(&self, cv: &mut Canvas, r: Rect, o: &Opts, env: &Env) {
        let n = self.shown();
        let t = env.t;
        let (on, off) = (t.icon_or(t.accent), t.icon_ink.map_or(t.icon_off(), |c| c.a(0.4)));
        let k = dots_zoom(env);
        // In a column the dots close up so that all of them fit the bar.
        let step = if o.vertical { ((r.h - 8.0) / (n as f32 + if o.active_capsule { 0.7 } else { 0.0 })).min(11.0 * k) } else { 12.0 * k };
        let dot = if o.vertical { (step * 0.55).min(6.0 * k) } else { 6.0 * k };
        let gap = step - dot;
        let long = if o.active_capsule { dot * 2.3 } else { dot };
        let total = (n - 1) as f32 * step + long;
        let mut at = if o.vertical { r.cy() } else { r.cx() } - total / 2.0;
        for i in 0..n {
            let active = i == self.info.current;
            let len = if active { long } else { dot };
            // Without the capsule the active dot is a little larger instead.
            let grow = if active && !o.active_capsule { dot / 6.0 } else { 0.0 };
            let cell = if o.vertical {
                Rect::new(r.cx() - dot / 2.0, at, dot, len)
            } else {
                Rect::new(at, r.cy() - dot / 2.0, len, dot)
            };
            let cell = cell.inset(-grow, -grow);
            cv.fill_rrect(cell, cell.w.min(cell.h) / 2.0, if active { on } else { off });
            at += len + gap;
        }
    }

    fn draw_tiles(&self, cv: &mut Canvas, r: Rect, o: &Opts, env: &Env) {
        let t = env.t;
        for (i, cell) in tiles(r, self.shown(), o.vertical, env.icon).into_iter().enumerate() {
            let active = i == self.info.current;
            let fill = if active { t.icon_or(t.accent) } else { t.surface3 };
            cv.fill_rrect(cell, (cell.h * 0.28).min(theme::RADIUS_SM), fill);
            let ink = if active { t.on_accent } else { t.text2 };
            match o.desk_icon(&self.info, i) {
                Some(icon) => cv.icon(icon, cell.cx(), cell.cy(), cell.h * 0.72, ink, active),
                None => cv.text(&(i + 1).to_string(), cell, (cell.h * 0.56).min(12.0), 600, ink, Align::Center),
            }
        }
    }

    fn manage(&self) {
        panel::open(Kind::VirtualDesktops, Box::new(DesktopPanel::new(true)));
    }
}

impl Widget for VirtualDesktops {
    fn kind(&self) -> Kind {
        Kind::VirtualDesktops
    }

    fn attach(&mut self, _env: &Env) {
        self.info = vdesktop::query();
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        let o = opts(env);
        let n = self.shown();
        let body = match o.style {
            VDesktopStyle::Dots if o.vertical => 16.0 + 8.0 * dots_zoom(env),
            VDesktopStyle::Dots => 16.0 + (n as f32 * 12.0 + if o.active_capsule { 8.0 } else { 0.0 }) * dots_zoom(env),
            VDesktopStyle::Tiles => {
                let (_, cols, side) = tile_grid(n, o.vertical, env.bar - 8.0, env.icon);
                12.0 + cols as f32 * side + cols.saturating_sub(1) as f32 * TILE_GAP
            }
            VDesktopStyle::Icon => super::icon_cell(env),
            VDesktopStyle::Numbers | VDesktopStyle::Names => {
                let text = self.text(&o);
                if o.vertical {
                    (env.measure(&text, Font::Text, 10.0, 600) + 12.0).clamp(super::icon_cell(env), 96.0)
                } else {
                    10.0 + env.icon + 5.0 + env.measure(&text, Font::Text, 12.5, 600) + 10.0
                }
            }
        };
        let extra = if o.manage_button { MANAGE_W } else { 0.0 };
        (body + extra).min(max.max(60.0))
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let o = opts(env);
        let (body, manage) = split(r, &o);
        match o.style {
            VDesktopStyle::Dots => self.draw_dots(cv, body, &o, env),
            VDesktopStyle::Tiles => self.draw_tiles(cv, body, &o, env),
            VDesktopStyle::Icon => {
                self.draw_icon(cv, body.inset(0.0, 4.0), &o, env);
                let side = 13.0;
                let badge = Rect::new(body.right() - side - 2.0, body.bottom() - side - 4.0, side, side);
                cv.fill_circle(badge.cx(), badge.cy(), side / 2.0, env.t.accent);
                cv.text(&(self.info.current + 1).to_string(), badge, 9.0, 700, env.t.on_accent, Align::Center);
            }
            VDesktopStyle::Numbers | VDesktopStyle::Names if o.vertical => {
                let h = (body.h - 8.0).max(20.0);
                let top = body.cy() - h / 2.0;
                self.draw_icon(cv, Rect::new(body.x, top, body.w, h - 12.0), &o, env);
                let line = Rect::new(body.x + 4.0, top + h - 12.0, body.w - 8.0, 12.0);
                cv.text(&self.text(&o), line, 10.0, 600, env.t.text, Align::Center);
            }
            VDesktopStyle::Numbers | VDesktopStyle::Names => {
                self.draw_icon(cv, Rect::new(body.x + 10.0, body.y + 2.0, env.icon, body.h - 4.0), &o, env);
                let x = body.x + 10.0 + env.icon + 5.0;
                cv.text(&self.text(&o), Rect::new(x, body.y, (body.right() - x - 6.0).max(10.0), body.h), 12.5, 600, env.t.text, Align::Leading);
            }
        }
        if let Some(b) = manage {
            cv.icon("more_vert", b.cx(), b.cy(), 16.0, env.t.text2, false);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        match btn {
            Btn::Left => {
                self.info = vdesktop::query();
                let o = opts(env);
                let (body, manage) = split(r, &o);
                if manage.is_some_and(|b| b.contains(at)) {
                    self.manage();
                    return false;
                }
                let tile = (o.style == VDesktopStyle::Tiles)
                    .then(|| tiles(body, self.shown(), o.vertical, env.icon).iter().position(|c| c.contains(at)))
                    .flatten();
                match tile {
                    Some(target) => {
                        let current = self.info.current;
                        app::defer(move || vdesktop::switch_to(current, target));
                    }
                    None => panel::open(Kind::VirtualDesktops, Box::new(DesktopPanel::new(false))),
                }
            }
            Btn::Middle => app::defer(vdesktop::task_view),
            _ => {}
        }
        false
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, env: &Env) -> bool {
        if !opts(env).wheel_switch || delta == 0.0 {
            return false;
        }
        let step = if delta > 0.0 { -1 } else { 1 };
        app::defer(move || vdesktop::switch_by(step));
        false
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o = opts(env);
        let mut items: Vec<MenuItem> = VDesktopStyle::ALL
            .iter()
            .zip(["Dots", "Numbers", "Names", "Tiles", "Icon"])
            .enumerate()
            .map(|(i, (s, label))| MenuItem::new(i as u32 + 1, format!("Style: {label}"), o.style == *s))
            .collect();
        items.push(MenuItem::new(9, "Vertical layout", o.vertical));
        items.push(MenuItem::separator());
        items.push(MenuItem::new(10, "New desktop", false));
        if self.info.count > 1 {
            items.push(MenuItem::new(11, "Close this desktop", false));
        }
        items.push(MenuItem::new(MENU_MANAGE, "Manage desktops", false));
        items.push(MenuItem::new(13, "Task View", false));
        items
    }

    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        let mut o = opts(env);
        match id {
            1..=5 => o.style = VDesktopStyle::ALL[id as usize - 1],
            9 => o.vertical = !o.vertical,
            10 => app::defer(vdesktop::new_desktop),
            11 => {
                if let Some(desk) = vdesktop::current_id() {
                    app::defer(move || vdesktop::close(desk));
                }
            }
            MENU_MANAGE => self.manage(),
            13 => app::defer(vdesktop::task_view),
            _ => return false,
        }
        if id >= 10 {
            return false;
        }
        app::update_config(move |c| c.set_opt(Kind::VirtualDesktops.id(), &o));
        true
    }

    fn tooltip(&self, at: Pt, r: Rect, env: &Env) -> Option<String> {
        let o = opts(env);
        let (body, manage) = split(r, &o);
        if manage.is_some_and(|b| b.contains(at)) {
            return Some("Manage desktops".into());
        }
        let count = self.info.count;
        if o.style == VDesktopStyle::Tiles {
            if let Some(i) = tiles(body, self.shown(), o.vertical, env.icon).iter().position(|c| c.contains(at)) {
                return Some(format!("{} ({}/{count})", o.name(&self.info, i), i + 1));
            }
        }
        let i = self.info.current;
        Some(format!("{} ({}/{count}) · Scroll to switch", o.name(&self.info, i), i + 1))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        if matches!(n, Note::Event(Event::Data { kind: Kind::VirtualDesktops, data }) if data.is::<start_icon::Decoded>()) {
            return true;
        }
        if !matches!(n, Note::Tick | Note::WindowsChanged) {
            return false;
        }
        let next = vdesktop::query();
        if next != self.info {
            self.info = next;
            return true;
        }
        false
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(2000)
    }

    fn frame_ms(&self, env: &Env) -> Option<u32> {
        next_frame_ms(&opts(env))
    }
}

/// Ms until the widget's picture shows its next frame; None when it holds still.
pub fn next_frame_ms(o: &Opts) -> Option<u32> {
    let name = o.image_name().filter(|_| o.style.has_icon())?;
    start_icon::frame_ms(Kind::VirtualDesktops, name)
}

const W: f32 = 300.0;
const LIST_Y: f32 = 44.0;
const ICON_CELL: f32 = 34.0;
const ICON_COLS: usize = 7;
/// How long a close button stays armed.
const ARMED_SECS: u64 = 4;

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Manage,
    Desktop(usize),
    Edit(usize),
    Close(usize),
    NewDesktop,
    TaskView,
    /// 0 is no icon, then `DESK_ICONS`.
    Icon(usize),
    Cancel,
    Save,
}

struct Editor {
    id: [u8; 16],
    number: usize,
    field: ui::TextField,
    icon: &'static str,
}

struct DesktopPanel {
    info: DesktopInfo,
    hover: Option<Hit>,
    managing: bool,
    armed: Option<([u8; 16], Instant)>,
    editor: Option<Editor>,
}

impl DesktopPanel {
    fn new(managing: bool) -> Self {
        DesktopPanel { info: vdesktop::query(), hover: None, managing, armed: None, editor: None }
    }

    fn row_rect(r: Rect, i: usize) -> Rect {
        Rect::new(r.x + ui::PAD, r.y + LIST_Y + i as f32 * ui::ROW, r.w - 2.0 * ui::PAD, ui::ROW)
    }

    fn manage_rect(r: Rect) -> Rect {
        Rect::new(r.right() - ui::PAD - 28.0, r.y + 10.0, 28.0, 28.0)
    }

    /// A row's edit and close buttons.
    fn row_buttons(row: Rect) -> (Rect, Rect) {
        let close = Rect::new(row.right() - 30.0, row.cy() - 14.0, 28.0, 28.0);
        (Rect::new(close.x - 30.0, close.y, 28.0, 28.0), close)
    }

    /// The two buttons at the foot of either view.
    fn foot(r: Rect) -> (Rect, Rect) {
        let w = (r.w - 2.0 * ui::PAD - 8.0) / 2.0;
        let left = Rect::new(r.x + ui::PAD, r.bottom() - 44.0, w, 32.0);
        (left, Rect::new(left.right() + 8.0, left.y, w, 32.0))
    }

    fn field_rect(r: Rect) -> Rect {
        Rect::new(r.x + ui::PAD, r.y + 62.0, r.w - 2.0 * ui::PAD, 32.0)
    }

    fn icon_rect(r: Rect, i: usize) -> Rect {
        let span = (r.w - 2.0 * ui::PAD) / ICON_COLS as f32;
        let x = r.x + ui::PAD + (i % ICON_COLS) as f32 * span + (span - ICON_CELL) / 2.0;
        Rect::new(x, r.y + 140.0 + (i / ICON_COLS) as f32 * (ICON_CELL + 4.0), ICON_CELL, ICON_CELL)
    }

    fn hit(&self, p: Pt, r: Rect) -> Option<Hit> {
        let (left, right) = Self::foot(r);
        if self.editor.is_some() {
            if left.contains(p) {
                return Some(Hit::Cancel);
            }
            if right.contains(p) {
                return Some(Hit::Save);
            }
            return (0..=DESK_ICONS.len()).find(|i| Self::icon_rect(r, *i).contains(p)).map(Hit::Icon);
        }
        if Self::manage_rect(r).contains(p) {
            return Some(Hit::Manage);
        }
        if left.contains(p) {
            return Some(Hit::NewDesktop);
        }
        if right.contains(p) {
            return Some(Hit::TaskView);
        }
        let i = (0..self.info.ids.len().max(1)).find(|i| Self::row_rect(r, *i).contains(p))?;
        if self.managing {
            let (edit, close) = Self::row_buttons(Self::row_rect(r, i));
            if edit.contains(p) && i < self.info.ids.len() {
                return Some(Hit::Edit(i));
            }
            if close.contains(p) && self.info.ids.len() > 1 {
                return Some(Hit::Close(i));
            }
            return None;
        }
        Some(Hit::Desktop(i))
    }

    fn is_armed(&self, i: usize) -> bool {
        self.armed.is_some_and(|(id, at)| self.info.ids.get(i) == Some(&id) && at.elapsed().as_secs() < ARMED_SECS)
    }

    fn start_edit(&mut self, i: usize, env: &Env) {
        let Some(id) = self.info.ids.get(i).copied() else { return };
        let o = opts(env);
        let mut field = ui::TextField::new(false);
        field.max_len = 32;
        field.set(o.desk(Some(&id)).map_or("", |d| d.name.as_str()));
        field.select_all();
        let icon = o.desk_icon(&self.info, i).unwrap_or("");
        self.editor = Some(Editor { id, number: i, field, icon });
        self.armed = None;
        self.hover = None;
    }

    fn save(&mut self) {
        let Some(e) = self.editor.take() else { return };
        let live = self.info.ids.clone();
        app::update_config(move |c| {
            let mut o: Opts = c.opt(Kind::VirtualDesktops.id());
            o.set_desk(&e.id, &e.field.text, e.icon, &live);
            c.set_opt(Kind::VirtualDesktops.id(), &o);
        });
        app::redraw();
    }

    fn draw_editor(&self, cv: &mut Canvas, r: Rect, e: &Editor, env: &Env) {
        let t = env.t;
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        ui::title(cv, Rect::new(x, r.y + 12.0, w, 24.0), &format!("Edit desktop {}", e.number + 1), env);
        ui::caption(cv, Rect::new(x, r.y + 42.0, w, 16.0), "Name in SuiDock", env);
        let hint = self.info.names.get(e.number).map_or("Desktop", String::as_str);
        e.field.draw(cv, Self::field_rect(r), hint, true, env);
        ui::caption(cv, Rect::new(x, r.y + 112.0, w, 16.0), "Icon", env);
        for i in 0..=DESK_ICONS.len() {
            let cell = Self::icon_rect(r, i);
            let icon = i.checked_sub(1).map(|j| DESK_ICONS[j]);
            let on = e.icon == icon.unwrap_or("");
            if on {
                cv.fill_rrect(cell, theme::RADIUS_SM, t.accent_soft);
            } else {
                ui::hover_fill(cv, cell, self.hover == Some(Hit::Icon(i)), env);
            }
            let ink = if on { t.accent } else { t.text2 };
            match icon {
                Some(name) => cv.icon(name, cell.cx(), cell.cy(), 18.0, ink, on),
                None => cv.text(&(e.number + 1).to_string(), cell, ui::BODY, 600, ink, Align::Center),
            }
        }
        let (cancel, save) = Self::foot(r);
        ui::button(cv, cancel, "Cancel", None, false, self.hover == Some(Hit::Cancel), env);
        ui::button(cv, save, "Save", None, true, self.hover == Some(Hit::Save), env);
    }

    fn draw_list(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let o = opts(env);
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        ui::title(cv, Rect::new(x, r.y + 12.0, w - 34.0, 24.0), "Virtual desktops", env);
        let manage = Self::manage_rect(r);
        let icon = if self.managing { "check" } else { "edit" };
        ui::icon_button(cv, manage, icon, self.managing, self.hover == Some(Hit::Manage), env);
        for i in 0..self.info.names.len() {
            let rr = Self::row_rect(r, i);
            let active = i == self.info.current;
            let row_hit = [Hit::Desktop(i), Hit::Edit(i), Hit::Close(i)];
            if active && !self.managing {
                cv.fill_rrect(rr, theme::RADIUS_SM, t.accent_soft);
            } else {
                ui::hover_fill(cv, rr, self.hover.is_some_and(|h| row_hit.contains(&h)), env);
            }
            let badge = Rect::new(rr.x + 6.0, rr.cy() - 11.0, 22.0, 22.0);
            cv.fill_rrect(badge, theme::RADIUS_SM - 2.0, if active { t.accent } else { t.surface3 });
            let ink = if active { t.on_accent } else { t.text2 };
            match o.desk_icon(&self.info, i) {
                Some(icon) => cv.icon(icon, badge.cx(), badge.cy(), 15.0, ink, active),
                None => cv.text(&(i + 1).to_string(), badge, ui::SMALL, 600, ink, Align::Center),
            }
            let armed = self.is_armed(i);
            let right = if self.managing { 64.0 } else { 8.0 };
            let (label, colour) = if armed { ("Click again to close", t.danger) } else { (o.name(&self.info, i), t.text) };
            let tx = badge.right() + 10.0;
            cv.text(label, Rect::new(tx, rr.y, rr.right() - tx - right, rr.h), ui::BODY, if active { 600 } else { 400 }, colour, Align::Leading);
            if self.managing {
                let (edit, close) = Self::row_buttons(rr);
                ui::icon_button(cv, edit, "edit", false, self.hover == Some(Hit::Edit(i)), env);
                if self.info.ids.len() > 1 {
                    if armed {
                        cv.fill_circle(close.cx(), close.cy(), close.h / 2.0, t.danger.a(0.16));
                    } else {
                        ui::hover_fill(cv, close, self.hover == Some(Hit::Close(i)), env);
                    }
                    let ink = if armed || self.hover == Some(Hit::Close(i)) { t.danger } else { t.text2 };
                    cv.icon("delete", close.cx(), close.cy(), 16.0, ink, armed);
                }
            }
        }
        let (new, view) = Self::foot(r);
        ui::divider(cv, x, new.y - 8.0, w, env);
        ui::button(cv, new, "New", Some("add"), false, self.hover == Some(Hit::NewDesktop), env);
        ui::button(cv, view, "Task View", None, true, self.hover == Some(Hit::TaskView), env);
    }
}

impl Panel for DesktopPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        if self.editor.is_some() {
            return (W, 140.0 + 2.0 * (ICON_CELL + 4.0) + 52.0);
        }
        (W, LIST_Y + self.info.names.len().max(1) as f32 * ui::ROW + 60.0)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        match &self.editor {
            Some(e) => self.draw_editor(cv, r, e, env),
            None => self.draw_list(cv, r, env),
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        match self.hit(at, r) {
            Some(Hit::Manage) => {
                self.managing = !self.managing;
                self.armed = None;
            }
            Some(Hit::Desktop(target)) => {
                let cur = self.info.current;
                app::defer(move || vdesktop::switch_to(cur, target));
                return Reply::Close;
            }
            Some(Hit::Edit(i)) => self.start_edit(i, env),
            Some(Hit::Close(i)) => {
                let Some(id) = self.info.ids.get(i).copied() else { return Reply::None };
                if !self.is_armed(i) {
                    self.armed = Some((id, Instant::now()));
                } else {
                    app::defer(move || vdesktop::close(id));
                    return Reply::Close;
                }
            }
            Some(Hit::NewDesktop) => {
                app::defer(vdesktop::new_desktop);
                return Reply::Close;
            }
            Some(Hit::TaskView) => {
                app::defer(vdesktop::task_view);
                return Reply::Close;
            }
            Some(Hit::Icon(i)) => {
                if let Some(e) = &mut self.editor {
                    e.icon = i.checked_sub(1).map_or("", |j| DESK_ICONS[j]);
                }
            }
            Some(Hit::Cancel) => self.editor = None,
            Some(Hit::Save) => self.save(),
            None => return Reply::None,
        }
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(p, r));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        if self.editor.is_none() {
            return Reply::None;
        }
        match VIRTUAL_KEY(vk) {
            VK_RETURN => self.save(),
            VK_ESCAPE => self.editor = None,
            _ => return Reply::redraw(self.editor.as_mut().is_some_and(|e| e.field.key(vk, mods))),
        }
        Reply::Redraw
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        Reply::redraw(self.editor.as_mut().is_some_and(|e| e.field.char(c)))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        if !matches!(n, Note::Tick | Note::WindowsChanged) {
            return Reply::None;
        }
        let expired = self.armed.is_some_and(|(_, at)| at.elapsed().as_secs() >= ARMED_SECS);
        if expired {
            self.armed = None;
        }
        let next = vdesktop::query();
        if next != self.info {
            // The desktop being edited may have been closed meanwhile.
            if self.editor.as_ref().is_some_and(|e| !next.ids.contains(&e.id)) {
                self.editor = None;
            }
            self.info = next;
            return Reply::Redraw;
        }
        Reply::redraw(expired)
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opts_defaults_and_serde() {
        let def = Opts::default();
        assert_eq!(def.style, VDesktopStyle::Dots);
        assert!(def.wheel_switch && def.manage_button && !def.vertical);

        let o = Opts { style: VDesktopStyle::Names, wheel_switch: false, ..Opts::default() };
        let v = serde_json::to_value(&o).unwrap();
        let b: Opts = serde_json::from_value(v).unwrap();
        assert_eq!(b, o);

        let empty: Opts = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, def);
    }

    #[test]
    fn a_desktop_keeps_its_own_name_and_icon_until_it_is_gone() {
        let (a, b) = ([1u8; 16], [2u8; 16]);
        let info = DesktopInfo { current: 0, count: 2, names: vec!["Desktop 1".into(), "Desktop 2".into()], ids: vec![a, b] };
        let mut o = Opts::default();
        o.set_desk(&a, "  Work  ", "work", &info.ids);
        o.set_desk(&b, "", "home", &info.ids);
        assert_eq!((o.name(&info, 0), o.name(&info, 1)), ("Work", "Desktop 2"));
        assert_eq!((o.desk_icon(&info, 0), o.desk_icon(&info, 1)), (Some("work"), Some("home")));
        // Clearing both forgets the entry, and so does the desktop closing.
        o.set_desk(&a, "", "", &info.ids);
        assert_eq!(o.desks.len(), 1);
        o.set_desk(&a, "Again", "", &[a]);
        assert_eq!(o.desks.len(), 1);
        assert_eq!(o.desk_icon(&info, 1), None);
    }

    #[test]
    fn tiles_stay_inside_the_slot_in_both_layouts() {
        let r = Rect::new(0.0, 0.0, 400.0, 40.0);
        for vertical in [false, true] {
            for n in 1..=12 {
                let cells = tiles(r, n, vertical, 24.0);
                assert_eq!(cells.len(), n);
                assert!(cells.iter().all(|c| c.y >= r.y && c.bottom() <= r.bottom() && c.x >= r.x && c.right() <= r.right()), "{vertical} {n}");
            }
        }
        assert_eq!(tile_grid(5, true, 40.0, 24.0).1, 3);
    }

    /// `SUIDOCK_FRAMES=<dir> cargo test desktop_snapshots -- --ignored`
    #[test]
    #[ignore]
    fn desktop_snapshots() {
        let gpu = crate::render::Gpu::new(false).unwrap();
        let ids: Vec<[u8; 16]> = (1..=4u8).map(|n| [n; 16]).collect();
        let names = ["Desktop 1", "Desktop 2", "Desktop 3", "A rather long desktop name"].map(String::from).to_vec();
        let info = DesktopInfo { current: 1, count: 4, names, ids: ids.clone() };
        let mut o = Opts::default();
        o.set_desk(&ids[0], "Work", "work", &ids);
        o.set_desk(&ids[2], "Play", "sports_esports", &ids);
        for (theme, t) in [("dark", crate::theme::DARK), ("light", crate::theme::LIGHT)] {
            for vertical in [false, true] {
                let mut cfg = crate::config::Config::default();
                let env_w = 5.0 * 130.0;
                for (i, style) in VDesktopStyle::ALL.into_iter().enumerate() {
                    cfg.set_opt(Kind::VirtualDesktops.id(), &Opts { style, vertical, ..o.clone() });
                    let env = crate::widgets::focus::test_env(&t, &cfg);
                    let w = VirtualDesktops { info: info.clone() };
                    let target = crate::dock::pulse::render_check::Target::new(&gpu, env_w as u32, 128, 2.0);
                    target.paint(&gpu, None, &|_| {
                        let mut cv = Canvas::new(&gpu, 2.0);
                        cv.fill_rect(Rect::new(0.0, 0.0, env_w / 2.0, 64.0), t.surface_solid);
                        let r = Rect::new(20.0, 8.0, w.width(&env, 300.0), env.bar - 8.0);
                        cv.stroke_rrect(r, 8.0, t.line, 1.0);
                        w.draw(&mut cv, r, &env);
                    });
                    let Some(dir) = std::env::var_os("SUIDOCK_FRAMES") else { return };
                    let file = format!("w-{theme}-{}-{i}{style:?}_{}x128.bgra", vertical as u8, env_w as u32);
                    std::fs::write(std::path::Path::new(&dir).join(file), target.pixels(&gpu)).unwrap();
                }
            }
            let mut cfg = crate::config::Config::default();
            cfg.set_opt(Kind::VirtualDesktops.id(), &o);
            let env = crate::widgets::focus::test_env(&t, &cfg);
            let mut p = DesktopPanel { info: info.clone(), hover: None, managing: false, armed: None, editor: None };
            crate::widgets::focus::shoot(&gpu, &format!("p-list-{theme}"), &p, &env);
            p.managing = true;
            p.armed = Some((ids[3], Instant::now()));
            p.hover = Some(Hit::Edit(0));
            crate::widgets::focus::shoot(&gpu, &format!("p-manage-{theme}"), &p, &env);
            p.start_edit(0, &env);
            crate::widgets::focus::shoot(&gpu, &format!("p-edit-{theme}"), &p, &env);
        }
        std::mem::forget(gpu);
    }
}
