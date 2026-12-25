//! System tray widget: the most recently pinned tray icons plus a chevron that opens a grid
//! of every icon. Clicks are forwarded to the icon's owner (`shell::tray::click`); right
//! click on a panel icon offers Pin / Unpin. Pins live in `store/tray-prefs.json`, the
//! "Intercept tray icons" switch in the widget's config options.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;

use super::{icon_cell, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::app;
use crate::bar::app_pins::{self, AppRef};
use crate::config::Edge;
use crate::dock::menu;
use crate::dock::panel::{self, Panel, Reply};
use crate::dock::sprite;
use crate::events::Event;
use crate::theme;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::shell::tray::{self, Click, IconId, TrayIcon};

const PREFS: &str = "tray-prefs.json";
const CAPTION_H: f32 = 26.0;
const M_INTERCEPT: u32 = 1;
const PM_PIN: u32 = 1;
const PM_APP_MENU: u32 = 2;
const PM_DOCK_PIN: u32 = 3;
/// In both menus of a tray icon.
const BAR_PIN: u32 = 20;
const BAR_UNPIN: u32 = 21;

const DP_UNPIN: u32 = 1;
const DP_LEFT: u32 = 2;
const DP_RIGHT: u32 = 3;
const DP_TO_TRAY: u32 = 4;
const DP_APP_MENU: u32 = 5;
const DP_SETTINGS: u32 = 6;
const DP_TO_OUTSIDE: u32 = 7;
/// How far the pointer moves before a pressed icon is dragged, DIPs.
const DRAG_START: f32 = 6.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraySort {
    #[default]
    Arrival,
    Name,
    Color,
    PinnedFirst,
}

fn default_true() -> bool {
    true
}
fn default_cols() -> u8 {
    7
}
fn default_max_bar_pins() -> u8 {
    6
}
fn default_bar_icon_size() -> f32 {
    16.0
}
fn default_popup_icon_size() -> f32 {
    18.0
}
fn default_popup_frost() -> f32 {
    crate::config::PANEL_FROST
}
fn default_popup_tint_opacity() -> f32 {
    0.25
}
fn default_popup_radius() -> f32 {
    theme::RADIUS
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Opts {
    /// Off by default: interception is on unless the user turns it off.
    pub no_intercept: bool,
    pub sort: TraySort,
    #[serde(default = "default_cols")]
    pub grid_cols: u8,
    #[serde(default = "default_max_bar_pins")]
    pub max_bar_pins: u8,
    #[serde(default = "default_true")]
    pub show_pin_dots: bool,
    pub compact: bool,
    /// Master switch: when true, the styling overrides below replace the default tray look.
    pub custom_style: bool,
    #[serde(default = "default_bar_icon_size")]
    pub bar_icon_size: f32,
    #[serde(default = "default_popup_icon_size")]
    pub popup_icon_size: f32,
    #[serde(default = "default_true")]
    pub popup_glass: bool,
    #[serde(default = "default_popup_frost")]
    pub popup_frost: f32,
    #[serde(default = "default_popup_tint_opacity")]
    pub popup_tint_opacity: f32,
    #[serde(default = "default_popup_radius")]
    pub popup_radius: f32,
    pub bar_pill: bool,
    pub icon_tiles: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            no_intercept: false,
            sort: TraySort::Arrival,
            grid_cols: 7,
            max_bar_pins: 6,
            show_pin_dots: true,
            compact: false,
            custom_style: false,
            bar_icon_size: default_bar_icon_size(),
            popup_icon_size: default_popup_icon_size(),
            popup_glass: true,
            popup_frost: default_popup_frost(),
            popup_tint_opacity: default_popup_tint_opacity(),
            popup_radius: default_popup_radius(),
            bar_pill: false,
            icon_tiles: false,
        }
    }
}

impl Opts {
    pub fn clamped_cols(&self) -> usize {
        (self.grid_cols as usize).clamp(4, 10)
    }

    pub fn clamped_max_bar_pins(&self) -> usize {
        (self.max_bar_pins as usize).clamp(0, 12)
    }

    pub fn clamped_bar_icon_size(&self) -> f32 {
        self.bar_icon_size.clamp(12.0, 28.0)
    }

    pub fn clamped_popup_icon_size(&self) -> f32 {
        self.popup_icon_size.clamp(14.0, 32.0)
    }

    pub fn clamped_popup_frost(&self) -> f32 {
        self.popup_frost.clamp(0.0, 5.0)
    }

    pub fn clamped_popup_tint_opacity(&self) -> f32 {
        self.popup_tint_opacity.clamp(0.0, 0.85)
    }

    pub fn clamped_popup_radius(&self) -> f32 {
        self.popup_radius.clamp(4.0, 24.0)
    }
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
struct Prefs {
    /// Pin keys (`tray::pin_key`), oldest first, shown inside `Kind::Tray`.
    #[serde(default)]
    pins: Vec<String>,
    /// Pin keys (`tray::pin_key`) in display order, shown in `Kind::TrayPins` outside the system tray.
    #[serde(default)]
    dock_pins: Vec<String>,
}

#[derive(Default)]
struct Shared {
    open: bool,
    last: Option<(IconId, Instant)>,
}

type St = Rc<RefCell<Shared>>;

thread_local! {
    /// Attached tray/tray-pin widgets (one per dock); the host stops with the last one.
    static USERS: Cell<u32> = const { Cell::new(0) };
    static PREFS_CACHE: RefCell<Option<Prefs>> = const { RefCell::new(None) };
}

static PANEL_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn ensure_panel_open(enabled: bool) {
    if PANEL_OPEN.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    PANEL_OPEN.store(true, std::sync::atomic::Ordering::Relaxed);
    panel::open(
        Kind::Tray,
        Box::new(TrayPanel {
            st: Default::default(),
            hover: None,
            hover_settings: false,
            enabled,
            suppress_deactivate_until: None,
            drag: None,
            suppress_click: false,
        }),
    );
}

fn load_prefs() -> Prefs {
    PREFS_CACHE.with(|c| {
        if c.borrow().is_none() {
            *c.borrow_mut() = Some(crate::store::load(PREFS));
        }
        c.borrow().as_ref().cloned().unwrap_or_default()
    })
}

fn update_prefs(f: impl FnOnce(&mut Prefs)) -> Prefs {
    let prefs = PREFS_CACHE.with(|c| {
        let mut guard = c.borrow_mut();
        let prefs = guard.get_or_insert_with(|| crate::store::load(PREFS));
        f(prefs);
        prefs.clone()
    });
    crate::store::save(PREFS, &prefs);
    prefs
}

fn attach_host(attached: &mut bool, env: &Env) {
    load_prefs();
    if !*attached {
        *attached = true;
        USERS.with(|u| u.set(u.get() + 1));
    }
    if enabled(env) {
        tray::start();
    }
}

fn detach_host(attached: &mut bool) {
    if *attached && USERS.with(|u| u.replace(u.get().saturating_sub(1))) == 1 {
        tray::stop();
    }
    *attached = false;
}

pub fn create(_kind: Kind) -> Box<dyn Widget> {
    Box::new(Tray { st: Rc::new(RefCell::new(Shared::default())), attached: false, hover: None, drag: None })
}

pub fn create_pins(_kind: Kind) -> Box<dyn Widget> {
    Box::new(TrayPins { attached: false, hover: None, last: None, drag: None, has_tray: true })
}

pub struct Tray {
    st: St,
    attached: bool,
    hover: Option<IconId>,
    drag: Option<IconDrag>,
}

pub struct TrayPins {
    attached: bool,
    hover: Option<IconId>,
    last: Option<(IconId, Instant)>,
    drag: Option<IconDrag>,
    /// Without the system tray on this dock, the tray bar's pins show here too.
    has_tray: bool,
}

/// A pinned icon being dragged along the dock.
struct IconDrag {
    key: String,
    start: Pt,
    at: Pt,
    active: bool,
}

impl IconDrag {
    fn new(ic: &TrayIcon, at: Pt) -> Option<IconDrag> {
        Some(IconDrag { key: tray::pin_key(ic)?, start: at, at, active: false })
    }

    /// Returns true to redraw.
    fn moved(&mut self, at: Pt) -> bool {
        self.at = at;
        self.active |= (at.x - self.start.x).hypot(at.y - self.start.y) >= DRAG_START;
        self.active
    }
}

/// Where a dragged icon goes. Positions count the other icons shown there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dest {
    Outside(usize),
    Bar(usize),
    /// Unpinned: only in the tray popup.
    Hide,
}

/// The destination for a drop on `target`; `own` is the widget the icon came from.
fn drop_dest(own: Kind, target: Option<(Kind, Pt, Rect)>, env: &Env) -> Option<Dest> {
    let (kind, at, r) = target?;
    let cells = (at.x - r.x).max(0.0) / bar_cell_size(env);
    // In its own widget the icon takes the cell under the pointer; elsewhere it goes in at
    // the nearest edge between cells.
    let slot = if kind == own { cells.floor() } else { cells.round() } as usize;
    match kind {
        Kind::TrayPins => Some(Dest::Outside(slot)),
        // On the chevron: in beside it, the last place of the tray bar (see `drop_icon`).
        Kind::Tray if at.x >= r.right() - icon_cell(env) => Some(Dest::Bar(usize::MAX)),
        Kind::Tray => Some(Dest::Bar(slot)),
        _ => None,
    }
}

fn dest_hint(own: Kind, dest: Dest) -> Option<&'static str> {
    match (own, dest) {
        (Kind::TrayPins, Dest::Outside(_)) | (Kind::Tray, Dest::Bar(_)) => None,
        (_, Dest::Outside(_)) => Some("Pin outside tray"),
        (_, Dest::Bar(_)) => Some("Move left of the chevron"),
        (_, Dest::Hide) => Some("Unpin"),
    }
}

/// Where the dragged icon is in `icons`, and where it would go in this row. `tail` is what
/// follows the icons and counts as their end: the tray bar's chevron.
fn row_move(icons: &[TrayIcon], r: Rect, d: &IconDrag, tail: f32, env: &Env) -> Option<(usize, usize, bool)> {
    let from = icons.iter().position(|ic| tray::pin_matches(&d.key, ic))?;
    let cell = bar_cell_size(env);
    let over = Rect::new(r.x, r.y, cell * icons.len() as f32 + tail, r.h).contains(d.at);
    let to = if over { (((d.at.x - r.x) / cell) as usize).min(icons.len() - 1) } else { from };
    Some((from, to, over))
}

/// The picked-up icon, larger, centred in `r`.
fn draw_dragged(cv: &mut Canvas, icons: &[TrayIcon], r: Rect, drag: Option<&IconDrag>, env: &Env) {
    let Some(d) = drag else { return };
    if let Some(ic) = icons.iter().find(|ic| tray::pin_matches(&d.key, ic)) {
        draw_icon(cv, ic, r.cx(), r.cy(), bar_icon_size(env) * 1.15, env);
    }
}

/// The middle of the cell the dragged icon takes if let go over `target`.
fn row_home(own: Kind, icons: &[TrayIcon], r: Rect, drag: Option<&IconDrag>, env: &Env, target: Option<(Kind, Pt, Rect)>) -> Option<Pt> {
    let tail = if own == Kind::Tray { icon_cell(env) } else { 0.0 };
    let (from, to, over) = row_move(icons, r, drag?, tail, env)?;
    let i = if over {
        to
    } else if drop_dest(own, target, env).is_some() {
        return None;
    } else {
        from
    };
    Some(Pt { x: r.x + bar_cell_size(env) * (i as f32 + 0.5), y: r.cy() })
}

/// Draws a row of icons. The dragged one is left out (its picture is under the pointer) and
/// the others make room for it while it is over the row.
fn draw_row(cv: &mut Canvas, icons: &[TrayIcon], r: Rect, drag: Option<&IconDrag>, tail: f32, env: &Env) {
    let cell = bar_cell_size(env);
    let size = bar_icon_size(env);
    let center = |i: usize| r.x + cell * (i as f32 + 0.5);
    let carried = |ic: &TrayIcon| tray::pin_key(ic).is_some_and(|k| sprite::carries(env.hwnd, 't', &k));
    let Some((from, to, _)) = drag.filter(|d| d.active).and_then(|d| row_move(icons, r, d, tail, env)) else {
        for (i, ic) in icons.iter().enumerate() {
            // Still on its way back.
            if !carried(ic) {
                draw_icon(cv, ic, center(i), r.cy(), size, env);
            }
        }
        return;
    };
    let mut order: Vec<usize> = (0..icons.len()).filter(|&i| i != from).collect();
    order.insert(to, from);
    for (pos, &i) in order.iter().enumerate() {
        if i != from {
            draw_icon(cv, &icons[i], center(pos), r.cy(), size, env);
        }
    }
}

/// The pin keys of `icons`, without `skip`.
fn keys_without(icons: &[TrayIcon], skip: &str) -> Vec<String> {
    icons.iter().filter_map(tray::pin_key).filter(|k| !k.eq_ignore_ascii_case(skip)).collect()
}

/// Moves `key` in `order` (display order) to position `at` among the `shown` keys, which
/// leave out `key` itself. Pins of apps that are not running keep their places.
fn place_pin(order: &mut Vec<String>, key: &str, shown: &[String], at: usize) {
    remove_pin(order, key);
    let find = |k: &String| order.iter().position(|p| p.eq_ignore_ascii_case(k));
    let index = match shown.get(at) {
        Some(next) => find(next),
        None => shown.last().and_then(find).map(|i| i + 1),
    };
    order.insert(index.unwrap_or(order.len()), key.to_string());
}

fn apply_drop(p: &mut Prefs, key: &str, dest: Dest, shown: &[String]) {
    match dest {
        Dest::Outside(at) => {
            remove_pin(&mut p.pins, key);
            place_pin(&mut p.dock_pins, key, shown, at);
        }
        Dest::Bar(at) => {
            remove_pin(&mut p.dock_pins, key);
            // The tray bar shows its pins newest first, the reverse of how they are kept.
            p.pins.reverse();
            place_pin(&mut p.pins, key, shown, at);
            p.pins.reverse();
        }
        Dest::Hide => {
            remove_pin(&mut p.pins, key);
            remove_pin(&mut p.dock_pins, key);
        }
    }
}

/// Makes outside pins of any tray bar pins listed in `shown`, keeping their order, so they
/// can be arranged among the outside ones.
fn adopt_pins(p: &mut Prefs, shown: &[String]) {
    for key in shown {
        if !p.dock_pins.iter().any(|x| x.eq_ignore_ascii_case(key)) {
            p.dock_pins.push(key.clone());
        }
        remove_pin(&mut p.pins, key);
    }
}

/// Every pin, outside ones first: what shows on a dock without the system tray.
fn merged_pins(p: &Prefs) -> Vec<String> {
    let extra = p.pins.iter().rev().filter(|k| !p.dock_pins.iter().any(|x| x.eq_ignore_ascii_case(k)));
    p.dock_pins.iter().chain(extra).cloned().collect()
}

/// Whether a dock with no pinned tray apps widget of its own needs one to keep pins in view.
pub(crate) fn needs_pins_widget(has_tray: bool) -> bool {
    let p = load_prefs();
    !p.dock_pins.is_empty() || (!has_tray && !p.pins.is_empty())
}

fn opts(env: &Env) -> Opts {
    env.cfg.opt::<Opts>(Kind::Tray.id())
}

fn enabled(env: &Env) -> bool {
    !opts(env).no_intercept
}

fn icon_name_key(ic: &TrayIcon) -> String {
    let tip = ic.tip.lines().next().unwrap_or("").trim();
    if !tip.is_empty() {
        return tip.to_lowercase();
    }
    std::path::Path::new(&ic.exe)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&ic.exe)
        .to_lowercase()
}

/// Color sort key: chromatic icons first sorted by hue/saturation, then grayscale by luminance,
/// then icons without pixels.
pub(crate) fn pixels_color_key(px: Option<&crate::render::image::Pixels>) -> (u8, i32, i32) {
    let Some(px) = px else {
        return (2, 0, 0);
    };
    if let Some(c) = px.accent() {
        let max = c.r.max(c.g).max(c.b);
        let min = c.r.min(c.g).min(c.b);
        let d = max - min;
        if d > 0.01 {
            let mut h = if (max - c.r).abs() < 1e-6 {
                ((c.g - c.b) / d).rem_euclid(6.0)
            } else if (max - c.g).abs() < 1e-6 {
                (c.b - c.r) / d + 2.0
            } else {
                (c.r - c.g) / d + 4.0
            };
            h *= 60.0;
            let sat = if max > 0.0 { d / max } else { 0.0 };
            return (0, (h * 100.0) as i32, -((sat * 1000.0) as i32));
        }
    }
    let (mut lsum, mut wsum) = (0.0f32, 0.0f32);
    for p in px.pbgra.chunks_exact(4) {
        let a = p[3] as f32 / 255.0;
        if a > 0.05 {
            let l = (0.114 * p[0] as f32 + 0.587 * p[1] as f32 + 0.299 * p[2] as f32) / 255.0;
            lsum += l;
            wsum += a;
        }
    }
    let lum = if wsum > 0.0 { lsum / wsum } else { 0.0 };
    (1, (lum * 1000.0) as i32, 0)
}

fn icon_color_key(ic: &TrayIcon) -> (u8, i32, i32, String) {
    let (band, p, s) = pixels_color_key(ic.pixels.as_deref());
    (band, p, s, icon_name_key(ic))
}

fn sort_icons(icons: &mut [TrayIcon], sort: TraySort, prefs: &Prefs) {
    match sort {
        TraySort::Arrival => {}
        TraySort::Name => icons.sort_by_key(icon_name_key),
        TraySort::Color => icons.sort_by_key(icon_color_key),
        TraySort::PinnedFirst => icons.sort_by_key(|ic| {
            let rank = if is_pinned(&prefs.dock_pins, ic) {
                0u8
            } else if is_pinned(&prefs.pins, ic) {
                1u8
            } else {
                2u8
            };
            (rank, icon_name_key(ic))
        }),
    }
}

fn sorted_tray_icons(env: &Env, prefs: &Prefs) -> Vec<TrayIcon> {
    let mut icons = tray::icons();
    sort_icons(&mut icons, opts(env).sort, prefs);
    icons
}

fn is_pinned(pins: &[String], ic: &TrayIcon) -> bool {
    pins.iter().any(|p| tray::pin_matches(p, ic))
}

/// Visible pinned icons inside `Kind::Tray`, most recently pinned first.
fn pinned_icons(pins: &[String], icons: &[TrayIcon], max: usize) -> Vec<TrayIcon> {
    pins.iter().rev().filter_map(|p| icons.iter().find(|i| tray::pin_matches(p, i)).cloned()).take(max).collect()
}

/// Visible pinned icons in `Kind::TrayPins` (outside the system tray), in configured order.
fn dock_pinned_icons(pins: &[String], icons: &[TrayIcon], max: usize) -> Vec<TrayIcon> {
    pins.iter().filter_map(|p| icons.iter().find(|i| tray::pin_matches(p, i)).cloned()).take(max).collect()
}

/// Toggles a pin; newly pinned keys go last (= most recent).
fn toggle_pin(pins: &mut Vec<String>, key: &str) {
    if let Some(i) = pins.iter().position(|p| p.eq_ignore_ascii_case(key)) {
        pins.remove(i);
    } else {
        pins.push(key.to_string());
    }
}

fn remove_pin(pins: &mut Vec<String>, key: &str) {
    pins.retain(|p| !p.eq_ignore_ascii_case(key));
}

/// Left click, or Double when the same icon was clicked within the double-click time.
fn classify_last(last: &mut Option<(IconId, Instant)>, id: IconId) -> Click {
    let window = unsafe { GetDoubleClickTime() } as u128;
    let double = last.is_some_and(|(l, t)| l == id && t.elapsed().as_millis() <= window);
    *last = if double { None } else { Some((id, Instant::now())) };
    if double { Click::Double } else { Click::Left }
}

fn classify(st: &St, id: IconId) -> Click {
    classify_last(&mut st.borrow_mut().last, id)
}

fn bar_icon_size(env: &Env) -> f32 {
    let o = opts(env);
    if o.custom_style {
        o.clamped_bar_icon_size() * super::icon_zoom(env)
    } else {
        (env.icon * 0.78).clamp(13.0, 28.0)
    }
}

fn bar_cell_size(env: &Env) -> f32 {
    let icon = bar_icon_size(env);
    if opts(env).compact { (icon + 5.0).max(19.0) } else { (icon + 10.0).max(22.0) }
}

fn draw_bar_pill(cv: &mut Canvas, r: Rect, env: &Env) {
    let o = opts(env);
    if !o.custom_style || !o.bar_pill || r.w <= 2.0 || r.h <= 4.0 {
        return;
    }
    let pill = r.inset(1.0, 3.0);
    let rad = (pill.h / 2.0).min(theme::RADIUS_SM);
    let fill = if env.t.dark { theme::C::rgba(0xffffff, 0.08) } else { theme::C::rgba(0x000000, 0.06) };
    cv.fill_rrect(pill, rad, fill);
    cv.stroke_rrect(pill.inset(0.5, 0.5), rad, env.t.line, 1.0);
}

fn draw_icon(cv: &Canvas, ic: &TrayIcon, cx: f32, cy: f32, size: f32, env: &Env) {
    match &ic.pixels {
        Some(px) => cv.image(&ic.image_key(), px, Rect::new(cx - size / 2.0, cy - size / 2.0, size, size), 0.0),
        None => cv.icon("apps", cx, cy, size * 0.85, env.t.icon3(), false),
    }
}

impl Tray {
    fn cell(env: &Env) -> f32 {
        bar_cell_size(env)
    }

    fn shown(&self, env: &Env, avail: f32) -> Vec<TrayIcon> {
        let o = opts(env);
        let room = ((avail - icon_cell(env)) / Self::cell(env)).floor().max(0.0) as usize;
        let max = o.clamped_max_bar_pins().min(room);
        pinned_icons(&load_prefs().pins, &tray::icons(), max)
    }

    /// Some(icon) over a pinned icon, None over the chevron.
    fn hit(&self, at: Pt, r: Rect, env: &Env) -> Option<TrayIcon> {
        let shown = self.shown(env, r.w);
        let i = ((at.x - r.x) / Self::cell(env)).floor();
        if i < 0.0 {
            return None;
        }
        shown.get(i as usize).cloned()
    }

    fn chevron(&self, env: &Env) -> &'static str {
        let up = env.edge == Edge::Bottom;
        let open = self.st.borrow().open || PANEL_OPEN.load(std::sync::atomic::Ordering::Relaxed);
        if up == open { "expand_less" } else { "expand_more" }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        detach_host(&mut self.attached);
    }
}

impl Widget for Tray {
    fn kind(&self) -> Kind {
        Kind::Tray
    }

    fn attach(&mut self, env: &Env) {
        attach_host(&mut self.attached, env);
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        self.shown(env, max).len() as f32 * Self::cell(env) + icon_cell(env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        draw_bar_pill(cv, r, env);
        let cell = Self::cell(env);
        let shown = self.shown(env, r.w);
        draw_row(cv, &shown, r, self.drag.as_ref(), icon_cell(env), env);
        let cx = r.x + shown.len() as f32 * cell + icon_cell(env) / 2.0;
        cv.icon(self.chevron(env), cx, r.cy(), env.icon, env.t.icon2(), false);
    }

    fn press(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> bool {
        let Some(at) = at else { return self.drag.take().is_some_and(|d| d.active) };
        self.drag = self.hit(at, r, env).and_then(|ic| IconDrag::new(&ic, at));
        self.drag.is_some()
    }

    fn drag_move(&mut self, at: Pt, _r: Rect, _env: &Env) -> bool {
        self.drag.as_mut().is_some_and(|d| d.moved(at))
    }

    fn dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.active)
    }

    fn drag_item(&self) -> Option<String> {
        self.drag.as_ref().filter(|d| d.active).map(|d| d.key.clone())
    }

    fn draw_item(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        draw_dragged(cv, &tray::icons(), r, self.drag.as_ref(), env);
    }

    fn item_home(&self, r: Rect, env: &Env, target: Option<(Kind, Pt, Rect)>) -> Option<Pt> {
        row_home(Kind::Tray, &self.shown(env, r.w), r, self.drag.as_ref(), env, target)
    }

    fn drag_off(&mut self) -> bool {
        // Off every cell, so the row closes up as it was.
        self.drag.as_mut().is_some_and(|d| d.moved(Pt { x: -1.0e6, y: -1.0e6 }))
    }

    fn drop_hint(&self, target: Option<(Kind, Pt, Rect)>, env: &Env) -> Option<&'static str> {
        dest_hint(Kind::Tray, drop_dest(Kind::Tray, target, env)?)
    }

    fn drop_item(&mut self, target: Option<(Kind, Pt, Rect)>, env: &Env) {
        let Some(d) = self.drag.take() else { return };
        drop_icon(&d.key, Kind::Tray, target, true, env);
    }

    fn shift_click(&mut self, at: Pt, r: Rect, env: &Env) -> bool {
        let Some(ic) = self.hit(at, r, env) else { return false };
        let shown = keys_without(&self.shown(env, r.w), "");
        show_pin_menu(ic, Row { kind: Kind::Tray, shown, has_tray: true }, env.to_screen(at));
        true
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, mods: Mods, env: &Env) -> bool {
        // The dock sends Shift+right-click to `shift_click`; this covers other callers.
        if btn == Btn::Right && mods.shift && self.shift_click(at, r, env) {
            return true;
        }
        let screen = env.to_screen(at);
        match (self.hit(at, r, env), btn) {
            (Some(ic), Btn::Left) => tray::click(ic.id(), classify(&self.st, ic.id()), screen),
            (Some(ic), Btn::Right) => tray::click(ic.id(), Click::Right, screen),
            (None, Btn::Left) => {
                let open = PANEL_OPEN.load(std::sync::atomic::Ordering::Relaxed);
                self.st.borrow_mut().open = !open;
                PANEL_OPEN.store(!open, std::sync::atomic::Ordering::Relaxed);
                panel::open(
                    Kind::Tray,
                    Box::new(TrayPanel {
                        st: self.st.clone(),
                        hover: None,
                        hover_settings: false,
                        enabled: enabled(env),
                        suppress_deactivate_until: None,
                        drag: None,
                        suppress_click: false,
                    }),
                );
            }
            _ => return false,
        }
        true
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> bool {
        let id = at.and_then(|p| self.hit(p, r, env)).map(|i| i.id());
        if id != self.hover {
            self.hover = id;
            if let (Some(id), Some(p)) = (id, at) {
                tray::click(id, Click::Hover, env.to_screen(p));
            }
        }
        false
    }

    fn tooltip(&self, at: Pt, r: Rect, env: &Env) -> Option<String> {
        match self.hit(at, r, env) {
            Some(ic) => pin_tip(&ic),
            None => Some("Show tray icons".into()),
        }
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        if let Note::Event(Event::Data { kind: Kind::Tray, data }) = n {
            if data.is::<tray::Changed>() {
                tray::ack();
                return true;
            }
        }
        false
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        vec![MenuItem::new(M_INTERCEPT, "Intercept tray icons", enabled(env))]
    }

    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        if id != M_INTERCEPT {
            return false;
        }
        let mut v = opts(env);
        v.no_intercept = !v.no_intercept;
        if v.no_intercept { tray::stop() } else { tray::start() }
        app::update_config(move |c| c.set_opt(Kind::Tray.id(), &v));
        true
    }
}

impl TrayPins {
    fn cell(env: &Env) -> f32 {
        bar_cell_size(env)
    }

    fn shown(&self, env: &Env, avail: f32) -> Vec<TrayIcon> {
        let room = (avail / Self::cell(env)).floor().max(0.0) as usize;
        let prefs = load_prefs();
        let pins = if self.has_tray { prefs.dock_pins } else { merged_pins(&prefs) };
        dock_pinned_icons(&pins, &tray::icons(), room)
    }

    fn hit_idx(&self, at: Pt, r: Rect, env: &Env) -> Option<usize> {
        let i = ((at.x - r.x) / Self::cell(env)).floor();
        if i < 0.0 {
            return None;
        }
        let idx = i as usize;
        (idx < self.shown(env, r.w).len()).then_some(idx)
    }

    fn hit(&self, at: Pt, r: Rect, env: &Env) -> Option<TrayIcon> {
        let shown = self.shown(env, r.w);
        self.hit_idx(at, r, env).and_then(|i| shown.get(i).cloned())
    }
}

impl Drop for TrayPins {
    fn drop(&mut self) {
        detach_host(&mut self.attached);
    }
}

impl Widget for TrayPins {
    fn kind(&self) -> Kind {
        Kind::TrayPins
    }

    fn attach(&mut self, env: &Env) {
        attach_host(&mut self.attached, env);
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        self.shown(env, max).len() as f32 * Self::cell(env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        draw_bar_pill(cv, r, env);
        draw_row(cv, &self.shown(env, r.w), r, self.drag.as_ref(), 0.0, env);
    }

    fn host_kinds(&mut self, kinds: &[Kind]) {
        self.has_tray = kinds.contains(&Kind::Tray);
    }

    fn press(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> bool {
        let Some(at) = at else { return self.drag.take().is_some_and(|d| d.active) };
        self.drag = self.hit(at, r, env).and_then(|ic| IconDrag::new(&ic, at));
        self.drag.is_some()
    }

    fn drag_move(&mut self, at: Pt, _r: Rect, _env: &Env) -> bool {
        self.drag.as_mut().is_some_and(|d| d.moved(at))
    }

    fn dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.active)
    }

    fn drag_item(&self) -> Option<String> {
        self.drag.as_ref().filter(|d| d.active).map(|d| d.key.clone())
    }

    fn draw_item(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        draw_dragged(cv, &tray::icons(), r, self.drag.as_ref(), env);
    }

    fn item_home(&self, r: Rect, env: &Env, target: Option<(Kind, Pt, Rect)>) -> Option<Pt> {
        row_home(Kind::TrayPins, &self.shown(env, r.w), r, self.drag.as_ref(), env, target)
    }

    fn drag_off(&mut self) -> bool {
        // Off every cell, so the row closes up as it was.
        self.drag.as_mut().is_some_and(|d| d.moved(Pt { x: -1.0e6, y: -1.0e6 }))
    }

    fn drop_hint(&self, target: Option<(Kind, Pt, Rect)>, env: &Env) -> Option<&'static str> {
        dest_hint(Kind::TrayPins, drop_dest(Kind::TrayPins, target, env)?)
    }

    fn drop_item(&mut self, target: Option<(Kind, Pt, Rect)>, env: &Env) {
        let Some(d) = self.drag.take() else { return };
        drop_icon(&d.key, Kind::TrayPins, target, self.has_tray, env);
    }

    fn shift_click(&mut self, at: Pt, r: Rect, env: &Env) -> bool {
        let Some(ic) = self.hit(at, r, env) else { return false };
        let shown = keys_without(&self.shown(env, r.w), "");
        show_pin_menu(ic, Row { kind: Kind::TrayPins, shown, has_tray: self.has_tray }, env.to_screen(at));
        true
    }

    fn hover_rect(&self, at: Pt, r: Rect, env: &Env) -> Option<Rect> {
        let cell = Self::cell(env);
        self.hit_idx(at, r, env).map(|i| Rect::new(r.x + i as f32 * cell, r.y, cell, r.h))
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, mods: Mods, env: &Env) -> bool {
        if btn == Btn::Right && mods.shift {
            return self.shift_click(at, r, env);
        }
        let Some(ic) = self.hit(at, r, env) else { return false };
        let screen = env.to_screen(at);
        match btn {
            Btn::Left => tray::click(ic.id(), classify_last(&mut self.last, ic.id()), screen),
            Btn::Right => tray::click(ic.id(), Click::Right, screen),
            Btn::Middle => {}
        }
        true
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> bool {
        let id = at.and_then(|p| self.hit(p, r, env)).map(|i| i.id());
        if id != self.hover {
            self.hover = id;
            if let (Some(id), Some(p)) = (id, at) {
                tray::click(id, Click::Hover, env.to_screen(p));
            }
        }
        false
    }

    fn tooltip(&self, at: Pt, r: Rect, env: &Env) -> Option<String> {
        self.hit(at, r, env).and_then(|ic| pin_tip(&ic))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        if let Note::Event(Event::Data { kind: Kind::Tray, data }) = n {
            if data.is::<tray::Changed>() {
                tray::ack();
                return true;
            }
        }
        false
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        vec![MenuItem::new(M_INTERCEPT, "Intercept tray icons", enabled(env))]
    }

    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        if id != M_INTERCEPT {
            return false;
        }
        let mut v = opts(env);
        v.no_intercept = !v.no_intercept;
        if v.no_intercept { tray::stop() } else { tray::start() }
        app::update_config(move |c| c.set_opt(Kind::Tray.id(), &v));
        true
    }
}

struct TrayDrag {
    ic: TrayIcon,
    start: Pt,
    active: bool,
}

struct TrayPanel {
    st: St,
    hover: Option<usize>,
    hover_settings: bool,
    enabled: bool,
    suppress_deactivate_until: Option<std::time::Instant>,
    drag: Option<TrayDrag>,
    suppress_click: bool,
}

/// The panel host drops a requested panel without calling `closed` when it never opens it (a
/// click right after the panel deactivated, no anchor, window failure). Dropping also clears the
/// open flag so the chevron cannot stay flipped with no panel on screen.
impl Drop for TrayPanel {
    fn drop(&mut self) {
        PANEL_OPEN.store(false, std::sync::atomic::Ordering::Relaxed);
        self.st.borrow_mut().open = false;
    }
}

impl TrayPanel {
    const SETTINGS_BTN: f32 = 22.0;

    fn cols(env: &Env) -> usize {
        opts(env).clamped_cols()
    }

    fn settings_rect(r: Rect, n: usize, env: &Env) -> Rect {
        let cols = Self::cols(env);
        let y = r.y + ui::PAD + Self::rows(n, cols) as f32 * Self::cell_size(env);
        Rect::new(r.right() - ui::PAD - Self::SETTINGS_BTN, y + (CAPTION_H - Self::SETTINGS_BTN) / 2.0, Self::SETTINGS_BTN, Self::SETTINGS_BTN)
    }

    fn cell_size(env: &Env) -> f32 {
        let ic = Self::icon_size(env);
        let o = opts(env);
        if o.custom_style {
            if o.compact { (ic + 10.0).clamp(24.0, 44.0) } else { (ic + 14.0).clamp(28.0, 48.0) }
        } else if o.compact {
            (ic + 10.0).clamp(24.0, 36.0)
        } else {
            (ic + 14.0).clamp(28.0, 42.0)
        }
    }

    fn icon_size(env: &Env) -> f32 {
        let o = opts(env);
        if o.custom_style {
            o.clamped_popup_icon_size()
        } else {
            (env.icon * 0.80).clamp(14.0, 28.0)
        }
    }

    fn rows(n: usize, cols: usize) -> usize {
        n.div_ceil(cols.max(1)).max(1)
    }

    fn cell_rect(i: usize, r: Rect, env: &Env) -> Rect {
        let cols = Self::cols(env);
        let cell = Self::cell_size(env);
        let (c, row) = ((i % cols) as f32, (i / cols) as f32);
        Rect::new(r.x + ui::PAD + c * cell, r.y + ui::PAD + row * cell, cell, cell)
    }

    fn hit(at: Pt, r: Rect, n: usize, env: &Env) -> Option<usize> {
        (0..n).find(|&i| Self::cell_rect(i, r, env).contains(at))
    }

    fn caption(&self, icons: &[TrayIcon]) -> String {
        if self.hover_settings {
            return "Tray settings".into();
        }
        if let Some(ic) = self.hover.and_then(|i| icons.get(i)) {
            return ic.tip.lines().next().unwrap_or("").to_string();
        }
        if !self.enabled {
            "Tray icon interception is off".into()
        } else if icons.is_empty() {
            "No tray icons".into()
        } else {
            String::new()
        }
    }
}

impl Panel for TrayPanel {
    fn force_solid(&self, env: &Env) -> bool {
        let o = opts(env);
        o.custom_style && !o.popup_glass
    }

    fn glass_override(&self, env: &Env) -> Option<crate::config::GlassOverrides> {
        let o = opts(env);
        if !o.custom_style {
            return None;
        }
        Some(crate::config::GlassOverrides {
            frost: Some(o.clamped_popup_frost()),
            tint_opacity: Some(o.clamped_popup_tint_opacity()),
            ..Default::default()
        })
    }

    fn corner_radius(&self, env: &Env) -> f32 {
        let o = opts(env);
        if o.custom_style { o.clamped_popup_radius() } else { theme::RADIUS }
    }

    fn size(&self, env: &Env) -> (f32, f32) {
        let cols = Self::cols(env);
        let n = tray::icons().len();
        let cell = Self::cell_size(env);
        (ui::PAD * 2.0 + cols as f32 * cell, ui::PAD * 2.0 + Self::rows(n, cols) as f32 * cell + CAPTION_H)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let prefs = load_prefs();
        let o = opts(env);
        let cols = o.clamped_cols();
        let icons = sorted_tray_icons(env, &prefs);
        let cell = Self::cell_size(env);
        let icon = Self::icon_size(env);
        for (i, ic) in icons.iter().enumerate() {
            let c = Self::cell_rect(i, r, env);
            if o.custom_style && o.icon_tiles {
                let tile = c.inset(2.0, 2.0);
                let fill = if env.t.dark { theme::C::rgba(0xffffff, 0.07) } else { theme::C::rgba(0x000000, 0.05) };
                cv.fill_rrect(tile, theme::RADIUS_SM, fill);
            }
            ui::hover_fill(cv, c.inset(2.0, 2.0), self.hover == Some(i), env);
            draw_icon(cv, ic, c.cx(), c.cy(), icon, env);
            if o.show_pin_dots {
                if is_pinned(&prefs.dock_pins, ic) {
                    cv.fill_rrect(Rect::new(c.cx() - 4.0, c.bottom() - 5.0, 8.0, 2.5), 1.25, env.t.accent);
                } else if is_pinned(&prefs.pins, ic) {
                    cv.fill_circle(c.cx(), c.bottom() - 4.0, 1.5, env.t.accent);
                }
            }
        }
        let y = r.y + ui::PAD + Self::rows(icons.len(), cols) as f32 * cell;
        let btn_r = Self::settings_rect(r, icons.len(), env);
        let cap = Rect::new(r.x + ui::PAD, y, (btn_r.x - (r.x + ui::PAD) - 6.0).max(0.0), CAPTION_H);
        cv.text(&self.caption(&icons), cap, ui::SMALL, 500, env.t.text2, Align::Leading);
        ui::hover_fill(cv, btn_r, self.hover_settings, env);
        cv.icon("tune", btn_r.cx(), btn_r.cy(), 15.0, if self.hover_settings { env.t.text } else { env.t.text2 }, false);
    }

    fn press(&mut self, at: Pt, r: Rect, env: &Env) -> Reply {
        self.suppress_click = false;
        self.drag = None;
        let prefs = load_prefs();
        let icons = sorted_tray_icons(env, &prefs);
        if let Some(ic) = Self::hit(at, r, icons.len(), env).and_then(|i| icons.get(i)).cloned() {
            if tray::pin_key(&ic).is_some() {
                self.drag = Some(TrayDrag { ic, start: at, active: false });
            }
        }
        Reply::None
    }

    fn drag(&mut self, at: Pt, _r: Rect, _env: &Env) -> Reply {
        let Some(d) = self.drag.as_mut() else { return Reply::None };
        let mut redraw = false;
        if !d.active && (at.x - d.start.x).hypot(at.y - d.start.y) >= 6.0 {
            d.active = true;
            self.suppress_click = true;
            self.hover = None;
            redraw = true;
        }
        if d.active {
            app::defer(|| { app::with(|a| crate::dock::dnd::drag_over(a, Kind::TrayPins)); });
        }
        if redraw { Reply::Redraw } else { Reply::None }
    }

    fn release(&mut self, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        let Some(d) = self.drag.take() else { return Reply::None };
        if !d.active {
            return Reply::None;
        }
        let key = tray::pin_key(&d.ic);
        app::defer(move || {
            app::with(|a| {
                crate::dock::dnd::drag_over(a, Kind::TrayPins);
                let over_dock = crate::dock::dnd::has_preview(a);
                crate::dock::dnd::drag_end(a, Kind::TrayPins, true);
                if over_dock {
                    if let Some(k) = key {
                        update_prefs(|p| {
                            if !p.dock_pins.iter().any(|x| x.eq_ignore_ascii_case(&k)) {
                                p.dock_pins.push(k.clone());
                            }
                            remove_pin(&mut p.pins, &k);
                        });
                        ensure_tray_pins_widget();
                        panel::refresh();
                        app::redraw();
                    }
                }
            });
        });
        Reply::Redraw
    }

    fn cancel(&mut self, _env: &Env) -> Reply {
        if let Some(d) = self.drag.take() {
            if d.active {
                app::defer(|| { app::with(|a| crate::dock::dnd::drag_end(a, Kind::TrayPins, false)); });
                return Reply::Redraw;
            }
        }
        Reply::None
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, mods: Mods, env: &Env) -> Reply {
        if btn == Btn::Left && std::mem::take(&mut self.suppress_click) {
            return Reply::None;
        }
        let prefs = load_prefs();
        let icons = sorted_tray_icons(env, &prefs);
        if btn == Btn::Left && Self::settings_rect(r, icons.len(), env).contains(at) {
            self.suppress_deactivate_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
            app::defer(|| crate::dock::customize::open_widget(Kind::Tray));
            return Reply::None;
        }
        let Some(ic) = Self::hit(at, r, icons.len(), env).and_then(|i| icons.get(i)).cloned() else { return Reply::None };
        let screen = env.to_screen(at);
        match btn {
            Btn::Left => tray::click(ic.id(), classify(&self.st, ic.id()), screen),
            Btn::Right if mods.shift => {
                self.suppress_deactivate_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
                show_menu(self.st.clone(), ic, screen);
            }
            Btn::Right => {
                self.suppress_deactivate_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
                tray::click(ic.id(), Click::Right, screen);
            }
            Btn::Middle => {}
        }
        Reply::None
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> Reply {
        let prefs = load_prefs();
        let icons = sorted_tray_icons(env, &prefs);
        let h = at.and_then(|p| Self::hit(p, r, icons.len(), env));
        let hs = at.is_some_and(|p| Self::settings_rect(r, icons.len(), env).contains(p));
        if h == self.hover && hs == self.hover_settings {
            return Reply::None;
        }
        self.hover = h;
        self.hover_settings = hs;
        if let (Some(ic), Some(p)) = (h.and_then(|i| icons.get(i)), at) {
            tray::click(ic.id(), Click::Hover, env.to_screen(p));
        }
        Reply::Redraw
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        match n {
            Note::Event(Event::Data { kind: Kind::Tray, data }) if data.is::<tray::Changed>() => {
                tray::ack();
                self.hover = None;
                Reply::Redraw
            }
            Note::Setting | Note::Display => Reply::Redraw,
            _ => Reply::None,
        }
    }

    fn should_close_on_deactivate(&mut self) -> bool {
        if crate::dock::customize::tray_modal_open() {
            return false;
        }
        self.suppress_deactivate_until.take().is_none_or(|t| std::time::Instant::now() >= t)
    }

    fn closed(&mut self, _env: &Env) {
        PANEL_OPEN.store(false, std::sync::atomic::Ordering::Relaxed);
        self.st.borrow_mut().open = false;
        app::redraw();
    }
}

fn has_tray_pins_widget(c: &crate::config::Config) -> bool {
    let id = Kind::TrayPins.id();
    [c.left.as_slice(), c.center.as_slice(), c.right.as_slice()]
        .into_iter()
        .any(|z| z.iter().any(|w| w == id))
        || c.custom_docks.iter().any(|d| d.widgets.iter().any(|w| w == id))
}

fn ensure_tray_pins_widget() {
    let id = Kind::TrayPins.id();
    let tray_id = Kind::Tray.id();
    app::update_config(move |c| {
        if has_tray_pins_widget(c) {
            return;
        }
        for zone in [&mut c.left, &mut c.center, &mut c.right] {
            if let Some(pos) = zone.iter().position(|w| w == tray_id) {
                zone.insert(pos, id.to_string());
                return;
            }
        }
        c.right.push(id.to_string());
    });
}

/// The app behind a tray icon, for the Command Bar's pins. Icons of Windows itself (sound,
/// network, security) have no app of their own to open.
fn icon_app(ic: &TrayIcon) -> Option<AppRef> {
    let windows = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    if in_folder(&ic.exe, &windows) {
        return None;
    }
    AppRef::new(&crate::sensors::mixer::program_name(&ic.exe), "", &ic.exe, "")
}

fn in_folder(file: &str, folder: &str) -> bool {
    let folder = format!("{}\\", folder.trim_end_matches('\\').to_lowercase());
    file.to_lowercase().starts_with(&folder)
}

fn bar_pin_item(menu: &mut menu::Context, app: Option<&AppRef>) {
    match app {
        Some(a) if app_pins::is_pinned(a) => menu.item(BAR_UNPIN, "keep_off", "Unpin from Command Bar"),
        Some(_) => menu.item(BAR_PIN, "search", "Pin to Command Bar"),
        None => {}
    }
}

/// True when `cmd` was the Command Bar entry.
fn run_bar_pin(cmd: u32, app: Option<&AppRef>) -> bool {
    match (cmd, app) {
        (BAR_PIN, Some(a)) => app_pins::pin(a),
        (BAR_UNPIN, Some(a)) => app_pins::unpin(a),
        _ => return false,
    }
    true
}

fn show_menu(_st: St, ic: TrayIcon, screen: (i32, i32)) {
    let key = tray::pin_key(&ic);
    let prefs = load_prefs();
    let pinned = is_pinned(&prefs.pins, &ic);
    let dock_pinned = is_pinned(&prefs.dock_pins, &ic);
    let mut menu = menu::Context::new();
    if key.is_some() {
        if dock_pinned {
            menu.item(PM_DOCK_PIN, "keep_off", "Unpin from outside tray");
        } else {
            menu.item(PM_DOCK_PIN, "keep", "Pin outside tray");
        }
        if pinned {
            menu.item(PM_PIN, "keep_off", "Unpin from tray bar");
        } else {
            menu.item(PM_PIN, "keep", "Pin to tray bar");
        }
    }
    let app = icon_app(&ic);
    bar_pin_item(&mut menu, app.as_ref());
    if key.is_some() || app.is_some() {
        menu.sep();
    }
    menu.item(PM_APP_MENU, "more_horiz", "App menu");
    menu.open(screen, move |cmd| {
        if !run_bar_pin(cmd, app.as_ref()) {
            run_menu(ic, key, cmd, screen);
        }
    });
}

fn run_menu(ic: TrayIcon, key: Option<String>, cmd: u32, screen: (i32, i32)) {
    match (cmd, key) {
        (PM_DOCK_PIN, Some(k)) => {
            let mut added = false;
            update_prefs(|p| {
                let was = p.dock_pins.iter().any(|x| x.eq_ignore_ascii_case(&k));
                toggle_pin(&mut p.dock_pins, &k);
                added = !was;
                if added {
                    remove_pin(&mut p.pins, &k);
                }
            });
            if added {
                ensure_tray_pins_widget();
            }
            panel::refresh();
            app::redraw();
        }
        (PM_PIN, Some(k)) => {
            update_prefs(|p| {
                let was = p.pins.iter().any(|x| x.eq_ignore_ascii_case(&k));
                toggle_pin(&mut p.pins, &k);
                if !was {
                    remove_pin(&mut p.dock_pins, &k);
                }
            });
            panel::refresh();
            app::redraw();
        }
        (PM_APP_MENU, _) => tray::click(ic.id(), Click::Right, screen),
        _ => {}
    }
}

/// The last place an icon can be dropped into among `others` and still show, `max` at most.
fn last_place(max: usize, others: usize) -> usize {
    others.min(max.saturating_sub(1))
}

/// Applies the drop of the icon `key`, dragged out of the `own` widget onto `target`.
fn drop_icon(key: &str, own: Kind, target: Option<(Kind, Pt, Rect)>, has_tray: bool, env: &Env) {
    let (Some(dest), Some((kind, _, r))) = (drop_dest(own, target, env), target) else { return };
    let prefs = load_prefs();
    let icons = tray::icons();
    let cell = bar_cell_size(env);
    // The icons shown on the widget dropped on, the dragged one included.
    let row = match kind {
        Kind::Tray => {
            let n = ((r.w - icon_cell(env)) / cell).round().max(0.0) as usize;
            keys_without(&pinned_icons(&prefs.pins, &icons, n), "")
        }
        _ => {
            let pins = if has_tray { prefs.dock_pins.clone() } else { merged_pins(&prefs) };
            let n = (r.w / cell).round().max(0.0) as usize;
            keys_without(&dock_pinned_icons(&pins, &icons, n), "")
        }
    };
    let shown: Vec<String> = row.iter().filter(|k| !k.eq_ignore_ascii_case(key)).cloned().collect();
    // Within what the bar shows, so the icon is seen; the one it pushes out stays pinned.
    let dest = match dest {
        Dest::Bar(at) => Dest::Bar(at.min(last_place(opts(env).clamped_max_bar_pins(), shown.len()))),
        other => other,
    };
    // Dropped back where it was: leave the pins as they are.
    let from = row.iter().position(|k| k.eq_ignore_ascii_case(key));
    if let (true, Some(from), Dest::Outside(at) | Dest::Bar(at)) = (kind == own, from, dest) {
        if from == at.min(shown.len()) {
            return;
        }
    }
    update_prefs(|p| {
        if !has_tray && matches!(dest, Dest::Outside(_)) {
            adopt_pins(p, &row);
        }
        apply_drop(p, key, dest, &shown);
    });
    if own != Kind::TrayPins && matches!(dest, Dest::Outside(_)) {
        ensure_tray_pins_widget();
    }
    panel::refresh();
}

/// The row of pinned icons a menu was opened on.
struct Row {
    kind: Kind,
    /// Pin keys as shown, left to right.
    shown: Vec<String>,
    has_tray: bool,
}

impl Row {
    fn position(&self, key: &str) -> Option<usize> {
        self.shown.iter().position(|k| k.eq_ignore_ascii_case(key))
    }

    /// Moves `key` one step left or right.
    fn step(&self, p: &mut Prefs, key: &str, dir: isize) {
        let Some(from) = self.position(key) else { return };
        let to = from.saturating_add_signed(dir);
        let others: Vec<String> = self.shown.iter().filter(|k| !k.eq_ignore_ascii_case(key)).cloned().collect();
        let dest = if self.kind == Kind::Tray {
            Dest::Bar(to)
        } else {
            if !self.has_tray {
                adopt_pins(p, &self.shown);
            }
            Dest::Outside(to)
        };
        apply_drop(p, key, dest, &others);
    }
}

/// An icon's name for a menu header: the first line of its tooltip, else its program.
fn icon_title(ic: &TrayIcon) -> String {
    let tip = ic.tip.lines().next().unwrap_or("").trim();
    let name = if tip.is_empty() { std::path::Path::new(&ic.exe).file_stem().and_then(|s| s.to_str()).unwrap_or("Tray icon") } else { tip };
    match name.char_indices().nth(32) {
        Some((cut, _)) => format!("{}...", &name[..cut]),
        None => name.to_string(),
    }
}

/// What hovering a pinned icon says: its tooltip on one line, and how to reach its menu.
fn pin_tip(ic: &TrayIcon) -> Option<String> {
    let tip = ic.tip.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    if tray::pin_key(ic).is_none() {
        return Some(tip).filter(|t| !t.is_empty());
    }
    let name = if tip.is_empty() { icon_title(ic) } else { tip };
    Some(format!("{name}{}Shift+right-click for pin options", crate::dock::HINT_SEP))
}

/// The Shift+right-click menu of a pinned icon on the dock.
fn show_pin_menu(ic: TrayIcon, row: Row, screen: (i32, i32)) {
    let Some(key) = tray::pin_key(&ic) else { return };
    let mut menu = menu::Context::new();
    menu.header(icon_title(&ic));
    menu.item(DP_UNPIN, "keep_off", "Unpin");
    if let Some(i) = row.position(&key) {
        if i > 0 {
            menu.item(DP_LEFT, "arrow_back", "Move left");
        }
        if i + 1 < row.shown.len() {
            menu.item(DP_RIGHT, "arrow_forward", "Move right");
        }
    }
    if row.kind == Kind::Tray {
        menu.item(DP_TO_OUTSIDE, "keep", "Pin outside tray");
    } else if row.has_tray {
        menu.item(DP_TO_TRAY, "expand_less", "Move to tray bar");
    }
    let app = icon_app(&ic);
    bar_pin_item(&mut menu, app.as_ref());
    menu.sep();
    menu.item(DP_APP_MENU, "more_horiz", "App menu");
    menu.item(DP_SETTINGS, "tune", "Tray settings...");
    menu.customize_dock();
    menu.open(screen, move |cmd| {
        if !run_bar_pin(cmd, app.as_ref()) {
            run_pin_menu(ic, key, row, cmd, screen);
        }
    });
}

fn run_pin_menu(ic: TrayIcon, key: String, row: Row, cmd: u32, screen: (i32, i32)) {
    match cmd {
        DP_UNPIN => {
            update_prefs(|p| apply_drop(p, &key, Dest::Hide, &[]));
        }
        DP_LEFT => {
            update_prefs(|p| row.step(p, &key, -1));
        }
        DP_RIGHT => {
            update_prefs(|p| row.step(p, &key, 1));
        }
        DP_TO_TRAY => {
            update_prefs(|p| {
                remove_pin(&mut p.dock_pins, &key);
                remove_pin(&mut p.pins, &key);
                p.pins.push(key.clone());
            });
        }
        DP_TO_OUTSIDE => {
            update_prefs(|p| {
                remove_pin(&mut p.pins, &key);
                remove_pin(&mut p.dock_pins, &key);
                p.dock_pins.push(key.clone());
            });
            ensure_tray_pins_widget();
        }
        DP_APP_MENU => {
            tray::click(ic.id(), Click::Right, screen);
            return;
        }
        DP_SETTINGS => {
            crate::dock::customize::open_widget(row.kind);
            return;
        }
        _ => return,
    }
    panel::refresh();
    app::redraw();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_dropped_on_the_chevron_stays_in_view() {
        // A full bar of three: it takes the last place, not one past it.
        assert_eq!(last_place(3, 3), 2);
        assert_eq!(last_place(6, 2), 2);
        assert_eq!(last_place(0, 0), 0);
    }

    fn icon(exe: &str, uid: u32) -> TrayIcon {
        TrayIcon { exe: exe.into(), uid, ..Default::default() }
    }

    #[test]
    fn pinned_order_is_most_recent_first() {
        let icons = vec![icon("a.exe", 1), icon("b.exe", 1), icon("c.exe", 2)];
        let pins = vec!["exe:a.exe|1".to_string(), "exe:gone.exe|1".into(), "exe:c.exe|2".into()];
        let got: Vec<String> = pinned_icons(&pins, &icons, 6).iter().map(|i| i.exe.clone()).collect();
        assert_eq!(got, vec!["c.exe", "a.exe"]);
        assert_eq!(pinned_icons(&pins, &icons, 1).len(), 1);
        assert!(is_pinned(&pins, &icons[0]) && !is_pinned(&pins, &icons[1]));
    }

    #[test]
    fn windows_own_icons_have_no_app_to_pin() {
        assert!(in_folder(r"c:\windows\explorer.exe", r"C:\Windows"));
        assert!(!in_folder(r"c:\windowsapps\a.exe", r"C:\Windows\"));
        assert_eq!(icon_app(&icon("", 1)).map(|a| a.file), None);
        assert_eq!(icon_app(&icon(r"d:\apps\tool.exe", 1)).map(|a| a.name), Some("Tool".into()));
    }

    #[test]
    fn toggle_adds_and_removes() {
        let mut p = vec!["exe:a.exe|1".to_string()];
        toggle_pin(&mut p, "EXE:A.EXE|1");
        assert!(p.is_empty());
        toggle_pin(&mut p, "guid:1");
        assert_eq!(p, vec!["guid:1"]);
    }

    #[test]
    fn opts_default_intercepts() {
        let o: Opts = serde_json::from_str("{}").unwrap();
        assert!(!o.no_intercept);
        let p: Prefs = serde_json::from_str("{}").unwrap();
        assert!(p.pins.is_empty());
        assert!(p.dock_pins.is_empty());
    }

    #[test]
    fn dock_pins_preserve_order_and_move() {
        let icons = vec![icon("a.exe", 1), icon("b.exe", 1), icon("c.exe", 2)];
        let mut pins = vec!["exe:a.exe|1".to_string(), "exe:gone.exe|1".into(), "exe:c.exe|2".into()];
        let got: Vec<String> = dock_pinned_icons(&pins, &icons, 6).iter().map(|i| i.exe.clone()).collect();
        assert_eq!(got, vec!["a.exe", "c.exe"]);
        assert_eq!(dock_pinned_icons(&pins, &icons, 1).len(), 1);
        // Moving past the next running app leaves the pin of the one that is not running.
        place_pin(&mut pins, "exe:a.exe|1", &["exe:c.exe|2".to_string()], 1);
        assert_eq!(pins, vec!["exe:gone.exe|1", "exe:c.exe|2", "exe:a.exe|1"]);
        place_pin(&mut pins, "exe:a.exe|1", &["exe:c.exe|2".to_string()], 0);
        assert_eq!(pins, vec!["exe:gone.exe|1", "exe:a.exe|1", "exe:c.exe|2"]);
        remove_pin(&mut pins, "EXE:A.EXE|1");
        assert_eq!(pins, vec!["exe:gone.exe|1", "exe:c.exe|2"]);
    }

    fn keys(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn drops_move_pins_between_the_rows() {
        let mut p = Prefs { pins: keys(&["t1", "t2"]), dock_pins: keys(&["d1", "d2"]) };
        // The tray bar shows t2, t1: d1 dropped between them reads that way.
        apply_drop(&mut p, "d1", Dest::Bar(1), &keys(&["t2", "t1"]));
        assert_eq!(p, Prefs { pins: keys(&["t1", "d1", "t2"]), dock_pins: keys(&["d2"]) });
        apply_drop(&mut p, "t2", Dest::Outside(0), &keys(&["d2"]));
        assert_eq!(p, Prefs { pins: keys(&["t1", "d1"]), dock_pins: keys(&["t2", "d2"]) });
        apply_drop(&mut p, "t2", Dest::Hide, &[]);
        assert_eq!(p, Prefs { pins: keys(&["t1", "d1"]), dock_pins: keys(&["d2"]) });
    }

    #[test]
    fn without_the_tray_every_pin_shows_and_can_be_arranged() {
        let mut p = Prefs { pins: keys(&["t1", "t2"]), dock_pins: keys(&["d1"]) };
        assert_eq!(merged_pins(&p), keys(&["d1", "t2", "t1"]));
        let row = Row { kind: Kind::TrayPins, shown: merged_pins(&p), has_tray: false };
        row.step(&mut p, "t1", -1);
        assert_eq!(merged_pins(&p), keys(&["d1", "t1", "t2"]));
        assert!(p.pins.is_empty());
    }

    #[test]
    fn panel_grid_hit_and_size_sync() {
        let cfg = crate::config::Config::default();
        let t = crate::theme::resolve(cfg.style, cfg.theme, true, None, None);
        let mut env = Env {
            t: &t,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: Default::default(),
            scale: 1.0,
            bar: cfg.bar_height(),
            icon: cfg.icon_size(),
            edge: cfg.edge,
            monitor: Default::default(),
            window: Default::default(),
            primary: true,
            multi: false, dock: None,
        };
        let cell = TrayPanel::cell_size(&env);
        let r = Rect::new(0.0, 0.0, 300.0, 200.0);
        assert_eq!(TrayPanel::hit(Pt { x: ui::PAD + 1.0, y: ui::PAD + 1.0 }, r, 3, &env), Some(0));
        assert_eq!(TrayPanel::hit(Pt { x: ui::PAD + cell + 1.0, y: ui::PAD + 1.0 }, r, 3, &env), Some(1));
        assert_eq!(TrayPanel::hit(Pt { x: ui::PAD + 1.0, y: ui::PAD + cell + 1.0 }, r, 3, &env), None);
        assert_eq!(TrayPanel::rows(0, 7), 1);
        assert_eq!(TrayPanel::rows(8, 7), 2);
        assert_eq!(TrayPanel::rows(8, 4), 2);

        let panel = TrayPanel { st: Default::default(), hover: None, hover_settings: false, enabled: true, suppress_deactivate_until: None, drag: None, suppress_click: false };
        let med = panel.size(&env);
        env.icon = 16.0;
        let small = panel.size(&env);
        env.icon = 28.0;
        let large = panel.size(&env);
        assert!(small.0 < med.0 && med.0 < large.0);
    }

    #[test]
    fn sort_icons_orders_by_name_color_and_pins() {
        use crate::render::image::Pixels;
        let mut red = icon("r.exe", 1);
        red.tip = "Red".into();
        red.pixels = Some(Rc::new(Pixels::solid(4, 4, [0, 0, 255, 255])));
        let mut blue = icon("b.exe", 2);
        blue.tip = "Blue".into();
        blue.pixels = Some(Rc::new(Pixels::solid(4, 4, [255, 0, 0, 255])));
        let mut green = icon("g.exe", 3);
        green.tip = "Alpha".into();
        green.pixels = Some(Rc::new(Pixels::solid(4, 4, [0, 255, 0, 255])));
        let mut gray = icon("w.exe", 4);
        gray.tip = "White".into();
        gray.pixels = Some(Rc::new(Pixels::solid(4, 4, [240, 240, 240, 255])));

        let prefs = Prefs { pins: vec!["exe:r.exe|1".into()], dock_pins: vec!["exe:b.exe|2".into()] };

        let mut by_name = vec![red.clone(), blue.clone(), green.clone(), gray.clone()];
        sort_icons(&mut by_name, TraySort::Name, &prefs);
        assert_eq!(by_name.iter().map(|i| i.tip.as_str()).collect::<Vec<_>>(), vec!["Alpha", "Blue", "Red", "White"]);

        let mut by_color = vec![gray.clone(), blue.clone(), green.clone(), red.clone()];
        sort_icons(&mut by_color, TraySort::Color, &prefs);
        // Hue order: Red (0 deg) < Green/Alpha (120 deg) < Blue (240 deg), then achromatic White.
        assert_eq!(by_color.iter().map(|i| i.tip.as_str()).collect::<Vec<_>>(), vec!["Red", "Alpha", "Blue", "White"]);

        let mut by_pin = vec![gray, green, red, blue];
        sort_icons(&mut by_pin, TraySort::PinnedFirst, &prefs);
        assert_eq!(by_pin.iter().map(|i| i.tip.as_str()).collect::<Vec<_>>(), vec!["Blue", "Red", "Alpha", "White"]);
    }

    #[test]
    fn custom_style_overrides_apply_only_when_enabled() {
        let mut cfg = crate::config::Config::default();
        let t = crate::theme::resolve(cfg.style, cfg.theme, true, None, None);
        let mut o = Opts::default();
        assert!(!o.custom_style);
        o.bar_icon_size = 24.0;
        o.popup_icon_size = 28.0;
        o.popup_glass = false;
        o.popup_frost = 4.5;
        o.popup_tint_opacity = 0.6;
        o.popup_radius = 20.0;
        cfg.set_opt(Kind::Tray.id(), &o);

        let panel = TrayPanel { st: Default::default(), hover: None, hover_settings: false, enabled: true, suppress_deactivate_until: None, drag: None, suppress_click: false };
        fn make_env<'a>(t: &'a crate::theme::Tokens, c: &'a crate::config::Config) -> Env<'a> {
            Env {
                t,
                cfg: c,
                now: chrono::Local::now(),
                hwnd: Default::default(),
                scale: 1.0,
                bar: c.bar_height(),
                icon: c.icon_size(),
                edge: c.edge,
                monitor: Default::default(),
                window: Default::default(),
                primary: true,
                multi: false, dock: None,
            }
        }
        let env_off = make_env(&t, &cfg);
        assert!(panel.glass_override(&env_off).is_none());
        assert!(!panel.force_solid(&env_off));
        assert_eq!(panel.corner_radius(&env_off), theme::RADIUS);
        assert_ne!(bar_icon_size(&env_off), 24.0);

        o.custom_style = true;
        cfg.set_opt(Kind::Tray.id(), &o);
        let env_on = make_env(&t, &cfg);
        let ov = panel.glass_override(&env_on).expect("custom_style enables glass_override");
        assert_eq!(ov.frost, Some(4.5));
        assert_eq!(ov.tint_opacity, Some(0.6));
        assert!(panel.force_solid(&env_on));
        assert_eq!(panel.corner_radius(&env_on), 20.0);
        assert_eq!(bar_icon_size(&env_on), 24.0);
        assert_eq!(TrayPanel::icon_size(&env_on), 28.0);
    }

    #[test]
    fn has_tray_pins_widget_checks_custom_docks_too() {
        let mut c = crate::config::Config::default();
        c.left.clear();
        c.center.clear();
        c.right.clear();
        assert!(!has_tray_pins_widget(&c));
        c.custom_docks.push(crate::config::CustomDockCfg {
            widgets: vec![Kind::TrayPins.id().into()],
            ..Default::default()
        });
        assert!(has_tray_pins_widget(&c));
    }
}
