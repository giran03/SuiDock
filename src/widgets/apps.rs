//! Apps widget: pinned and running apps as icon cells with running / active / flashing
//! indicators. Window data comes from `shell::windows`, icons from `shell::icons`.
//! P1: hover previews (`shell::thumbs`), recent items in the menu (`shell::jumplist`),
//! Win+1..9 (`shell::hotkeys`), drop-on-app and drag-to-switch (`shell::drop`), the
//! per-monitor window filter, hover effects (`cfg.effective_hover`) and the icon
//! animations in `app_fx` (`cfg.effects`).

use std::cell::{Cell as StdCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::app_fx::{Anim, Fx, Mark, Pose, MAX_BURST};
use super::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::anim::Spring;
use crate::app;
use crate::bar::app_pins::{self, AppRef};
use crate::dock::menu;
use crate::dock::panel;
use crate::dock::sprite;
use crate::config::Pin;
use crate::events::Event;
use crate::render::image::Pixels;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::shell::hotkeys::{self, AppHotkey};
use crate::shell::thumbs::{Preview, PreviewPanel, SharedPreview};
use crate::shell::tray;
use crate::shell::windows::{group_key, monitor_rect, on_dock_monitor, out_of_sight, snapshot, WinInfo};
use crate::shell::{drop, icons, jumplist, launch};
use crate::theme;

const MARKER: &str = "apps_pins_imported";
const MAX_LABEL_W: f32 = 110.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndicatorStyle {
    #[default]
    Dot,
    Pill,
    Glow,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndicatorColor {
    #[default]
    Accent,
    AppColor,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelMode {
    #[default]
    Never,
    Active,
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MiddleAction {
    #[default]
    NewInstance,
    CloseWindow,
}

/// How dock app icons are ordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AppSort {
    /// Pinned order followed by arrival / drag-reordered running apps.
    #[default]
    Default,
    /// Alphabetical by app display name.
    Name,
    /// Dominant icon hue (chromatic first, then grayscale, then missing).
    Color,
    /// Running apps first, then non-running pinned apps.
    RunningFirst,
    /// Most recently focused apps first.
    Recent,
}

/// When an app's cell shows how many windows it has open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountShow {
    Off,
    /// Two or more windows.
    #[default]
    Multiple,
    /// Every running app, one window included.
    Always,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountStyle {
    /// Filled with the color, number in the contrasting ink.
    #[default]
    Solid,
    /// A light wash of the color, number in the color.
    Soft,
    /// A ring of the color on a dark base.
    Outline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountShape {
    #[default]
    Pill,
    Square,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountCorner {
    TopRight,
    TopLeft,
    #[default]
    BottomRight,
    BottomLeft,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl CountSize {
    fn scale(self) -> f32 {
        match self {
            CountSize::Small => 0.85,
            CountSize::Medium => 1.0,
            CountSize::Large => 1.2,
        }
    }
}

/// The window count's look: set in the Apps settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CountOpts {
    pub show: CountShow,
    pub style: CountStyle,
    pub shape: CountShape,
    pub corner: CountCorner,
    pub size: CountSize,
    /// The accent, or each app's own icon color.
    pub color: IndicatorColor,
    /// Counts above this read "N+" (9 or 99).
    pub cap: u8,
}

impl Default for CountOpts {
    fn default() -> Self {
        CountOpts { show: CountShow::Multiple, style: CountStyle::Solid, shape: CountShape::Pill, corner: CountCorner::BottomRight, size: CountSize::Medium, color: IndicatorColor::Accent, cap: 9 }
    }
}

impl CountOpts {
    /// The text to show for `n` open windows, if any.
    fn label(&self, n: usize) -> Option<String> {
        let min = match self.show {
            CountShow::Off => return None,
            CountShow::Multiple => 2,
            CountShow::Always => 1,
        };
        let cap = usize::from(self.cap.clamp(9, 99));
        (n >= min).then(|| if n > cap { format!("{cap}+") } else { n.to_string() })
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub indicator: IndicatorStyle,
    #[serde(default)]
    pub indicator_color: IndicatorColor,
    pub labels: LabelMode,
    pub group_windows: bool,
    pub middle_click: MiddleAction,
    pub wheel_cycle: bool,
    pub hover_preview: bool,
    pub sort: AppSort,
    #[serde(default = "default_true")]
    pub keep_pinned_first: bool,
    /// How many windows each app has open.
    pub count: CountOpts,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            indicator: IndicatorStyle::Dot,
            indicator_color: IndicatorColor::Accent,
            labels: LabelMode::Never,
            group_windows: true,
            middle_click: MiddleAction::NewInstance,
            wheel_cycle: true,
            hover_preview: true,
            sort: AppSort::Default,
            keep_pinned_first: true,
            count: CountOpts::default(),
        }
    }
}

/// One dock cell: a pinned app, a running group, or both.
#[derive(Clone, Debug, Default, PartialEq)]
struct Cell {
    /// Stays the same while the cell does, to tell cells apart across rebuilds.
    id: String,
    key: String,
    src: Option<String>,
    pin: Option<Pin>,
    aumid: String,
    exe: String,
    name: String,
    wins: Vec<isize>,
    titles: Vec<String>,
    active: bool,
    flashing: bool,
    minimized: bool,
}

impl Cell {
    fn running(&self) -> bool {
        !self.wins.is_empty()
    }

    /// File and arguments that start a new instance.
    fn launch_spec(&self) -> (String, String) {
        let (path, args, aumid) = match &self.pin {
            Some(p) => (p.path.as_str(), p.args.as_str(), p.aumid.as_str()),
            None => (self.exe.as_str(), "", self.aumid.as_str()),
        };
        let file = launch::launch_target(path, aumid);
        let args = if file.starts_with("shell:") { String::new() } else { args.to_string() };
        (file, args)
    }

    fn to_pin(&self) -> Pin {
        let uwp = self.aumid.contains('!');
        Pin {
            path: if uwp { String::new() } else { self.exe.clone() },
            args: String::new(),
            aumid: self.aumid.clone(),
            name: if uwp { self.titles.first().cloned().unwrap_or_default() } else { file_stem(&self.exe) },
        }
    }
}

fn file_stem(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name).to_string()
}

/// What to extract the icon from: AppsFolder item for packaged apps, else the exe path.
fn icon_source(path: &str, aumid: &str, exe: &str) -> Option<String> {
    if aumid.contains('!') {
        Some(format!("shell:AppsFolder\\{aumid}"))
    } else if !path.is_empty() {
        Some(path.to_string())
    } else if !exe.is_empty() {
        Some(exe.to_string())
    } else {
        None
    }
}

fn pin_matches(pin: &Pin, aumid: &str, exe: &str) -> bool {
    (!pin.aumid.is_empty() && !aumid.is_empty() && pin.aumid.eq_ignore_ascii_case(aumid))
        || (!pin.path.is_empty() && !exe.is_empty() && pin.path.eq_ignore_ascii_case(exe))
}

struct Group {
    key: String,
    aumid: String,
    exe: String,
    wins: Vec<usize>,
    used: bool,
}

/// A program name reduced to its letters and digits, lower case.
fn plain_stem(path: &str) -> String {
    file_stem(path).chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// True when the tray icon of `owner` stands for the app `exe`: the same program, or a
/// companion above it whose name extends the app's (`RiotClientServices.exe` for
/// `RiotClientElectron\Riot Client.exe`). A shared folder alone is not enough, so a
/// launcher's icon never covers the programs it installs.
fn tray_stands_for(owner: &str, exe: &str) -> bool {
    if owner.is_empty() || exe.is_empty() {
        return false;
    }
    let (owner, exe) = (owner.to_lowercase(), exe.to_lowercase());
    if owner == exe {
        return true;
    }
    let Some((dir, _)) = owner.rsplit_once('\\') else { return false };
    let name = plain_stem(&exe);
    name.len() >= 5 && exe.strip_prefix(dir).is_some_and(|rest| rest.starts_with('\\')) && plain_stem(&owner).starts_with(&name)
}

/// Leaves out apps that are tucked away in the tray: they have a tray icon and none of
/// their windows can be seen. A minimized window counts as seen: the app is still running
/// on the taskbar, not tucked away. Pinned apps stay (their cell is how to get the window back),
/// and so does an app that is flashing for attention.
fn drop_tucked(wins: &mut Vec<WinInfo>, pins: &[Pin], flashing: &[isize], tray: &[String], unseen: impl Fn(isize) -> bool) {
    if tray.is_empty() {
        return;
    }
    let key = |w: &WinInfo| group_key(&w.aumid, &w.exe, w.hwnd);
    let in_tray: HashSet<String> = wins.iter().filter(|w| tray.iter().any(|t| tray_stands_for(t, &w.exe))).map(key).collect();
    let wanted: HashSet<String> = wins
        .iter()
        .filter(|w| in_tray.contains(&key(w)))
        .filter(|w| flashing.contains(&w.hwnd) || pins.iter().any(|p| pin_matches(p, &w.aumid, &w.exe)) || !unseen(w.hwnd))
        .map(key)
        .collect();
    wins.retain(|w| {
        let k = key(w);
        !in_tray.contains(&k) || wanted.contains(&k)
    });
}

/// The programs that currently show a tray icon, sorted and without repeats.
fn tray_owners() -> Vec<String> {
    let mut v: Vec<String> = tray::icons().into_iter().map(|i| i.exe).filter(|e| !e.is_empty()).collect();
    v.sort();
    v.dedup();
    v
}

/// Pinned apps first (in pin order), then running groups that are not pinned.
#[allow(dead_code)]
fn build_cells(pins: &[Pin], wins: &[WinInfo], fg: isize, flashing: &[isize]) -> Vec<Cell> {
    build_cells_with(pins, wins, fg, flashing, true)
}

fn build_cells_with(pins: &[Pin], wins: &[WinInfo], fg: isize, flashing: &[isize], group_windows: bool) -> Vec<Cell> {
    let mut groups: Vec<Group> = Vec::new();
    for (i, wi) in wins.iter().enumerate() {
        let key = if group_windows {
            group_key(&wi.aumid, &wi.exe, wi.hwnd)
        } else {
            format!("hwnd:{}", wi.hwnd)
        };
        match groups.iter_mut().find(|g| g.key == key) {
            Some(g) => g.wins.push(i),
            None => groups.push(Group { key, aumid: wi.aumid.clone(), exe: wi.exe.clone(), wins: vec![i], used: false }),
        }
    }
    let fill = |c: &mut Cell, g: &Group| {
        c.wins = g.wins.iter().map(|i| wins[*i].hwnd).collect();
        c.titles = g.wins.iter().map(|i| wins[*i].title.clone()).collect();
        c.active = c.wins.contains(&fg);
        c.flashing = !c.active && c.wins.iter().any(|w| flashing.contains(w));
        c.minimized = !g.wins.is_empty() && g.wins.iter().all(|i| wins[*i].minimized);
    };
    let mut cells = Vec::with_capacity(pins.len() + groups.len());
    for pin in pins {
        let mut c = Cell {
            id: format!("pin:{}|{}|{}", pin.path, pin.aumid, pin.args),
            key: String::new(),
            src: icon_source(&pin.path, &pin.aumid, ""),
            pin: Some(pin.clone()),
            aumid: pin.aumid.clone(),
            exe: pin.path.clone(),
            name: pin.name.clone(),
            ..Default::default()
        };
        if let Some(g) = groups.iter_mut().find(|g| !g.used && pin_matches(pin, &g.aumid, &g.exe)) {
            g.used = true;
            fill(&mut c, g);
        }
        c.key = icon_key(&c.src);
        // The same app pinned twice still needs two ids, or each undoes the other's
        // animations on every frame.
        let twins = cells.iter().filter(|o: &&Cell| o.pin.as_ref().is_some_and(|p| p.path == pin.path && p.aumid == pin.aumid && p.args == pin.args)).count();
        if twins > 0 {
            c.id = format!("{}#{twins}", c.id);
        }
        cells.push(c);
    }
    for g in groups.iter().filter(|g| !g.used) {
        let first = &wins[g.wins[0]];
        let mut c = Cell {
            id: g.key.clone(),
            src: icon_source("", &g.aumid, &g.exe),
            aumid: g.aumid.clone(),
            exe: g.exe.clone(),
            name: first.title.clone(),
            ..Default::default()
        };
        fill(&mut c, g);
        c.key = icon_key(&c.src);
        cells.push(c);
    }
    cells
}

/// Number of leading pinned cells (`pin.is_some()`). Pinned cells stay fixed at the front.
fn pinned_count(cells: &[Cell]) -> usize {
    cells.iter().take_while(|c| c.pin.is_some()).count()
}

/// Keeps `order` aligned with the current unpinned cells and sorts them by it.
fn apply_order(cells: &mut [Cell], order: &mut Vec<String>) {
    let pinned = pinned_count(cells);
    let unpinned = &mut cells[pinned..];
    order.retain(|id| unpinned.iter().any(|c| c.id == *id));
    for c in unpinned.iter() {
        if !order.iter().any(|id| id == &c.id) {
            order.push(c.id.clone());
        }
    }
    unpinned.sort_by_key(|c| order.iter().position(|id| id == &c.id).unwrap_or(usize::MAX));
}

fn apply_sort(
    cells: &mut [Cell],
    sort: AppSort,
    keep_pinned_first: bool,
    icons: &HashMap<String, Option<Pixels>>,
    last_active: &HashMap<String, u64>,
) {
    let pin_rank = |c: &Cell| if keep_pinned_first && c.pin.is_none() { 1u8 } else { 0u8 };
    let name_key = |c: &Cell| c.name.to_lowercase();
    match sort {
        AppSort::Default => {}
        AppSort::Name => {
            cells.sort_by_key(|c| (pin_rank(c), name_key(c)));
        }
        AppSort::Color => {
            cells.sort_by_key(|c| {
                let px = icons.get(&c.key).and_then(|o| o.as_ref());
                (pin_rank(c), crate::widgets::tray::pixels_color_key(px), name_key(c))
            });
        }
        AppSort::RunningFirst => {
            cells.sort_by_key(|c| (pin_rank(c), if c.running() { 0u8 } else { 1u8 }, name_key(c)));
        }
        AppSort::Recent => {
            cells.sort_by_key(|c| {
                let seq = if c.active {
                    u64::MAX
                } else {
                    last_active.get(&c.id).copied().unwrap_or(0)
                };
                (pin_rank(c), std::cmp::Reverse(seq), name_key(c))
            });
        }
    }
}

/// Target slot for dragging unpinned cell `cur` to pointer `x` within `pinned..n`.
fn drag_target_index(cur: usize, pinned: usize, widths: &[f32], start_x: f32, pointer_x: f32) -> usize {
    let n = widths.len();
    if cur < pinned || cur >= n || n <= pinned + 1 {
        return cur;
    }
    let mut x = start_x;
    for &w in &widths[..pinned] {
        x += w;
    }
    let mut cur_x = x;
    let mut mids = Vec::with_capacity(n - pinned);
    for (j, &w) in widths.iter().enumerate().skip(pinned) {
        if j == cur {
            cur_x = x;
        }
        mids.push((j, x + w * 0.5));
        x += w;
    }
    let _ = cur_x;
    if let Some(&(j, _)) = mids.iter().find(|&&(j, mid)| j < cur && pointer_x < mid) {
        return j;
    }
    if let Some(&(j, _)) = mids.iter().rev().find(|&&(j, mid)| j > cur && pointer_x > mid) {
        return j;
    }
    cur
}

/// Moves unpinned cell `cur` to `target` (both `>= pinned`) and updates `order`.
fn move_unpinned_cell(cells: &mut Vec<Cell>, order: &mut Vec<String>, cur: usize, target: usize) -> bool {
    let pinned = pinned_count(cells);
    if cur < pinned || target < pinned || cur >= cells.len() || target >= cells.len() || cur == target {
        return false;
    }
    let cell = cells.remove(cur);
    cells.insert(target, cell);
    *order = cells[pinned..].iter().map(|c| c.id.clone()).collect();
    true
}

fn icon_key(src: &Option<String>) -> String {
    src.as_deref().map(|s| format!("app:{}", s.to_lowercase())).unwrap_or_default()
}

/// Next (dir = 1) or previous (dir = -1) window of a group relative to the foreground one.
fn cycle(wins: &[isize], fg: isize, dir: i32) -> Option<isize> {
    if wins.is_empty() {
        return None;
    }
    let n = wins.len() as i32;
    match wins.iter().position(|w| *w == fg) {
        Some(p) => Some(wins[(p as i32 + dir).rem_euclid(n) as usize]),
        None => Some(if dir >= 0 { wins[0] } else { wins[wins.len() - 1] }),
    }
}

/// Peak extra scale of the icon under the pointer and the falloff width, in cells.
const MAG_PEAK: f32 = 0.45;
#[cfg(test)]
const MAG_SIGMA: f32 = 1.6;
/// Fast, critically-damped spring response and sub-pixel rest thresholds for scale factors.
#[cfg(test)]
const MAG_RESPONSE: f32 = 0.14;
const MAG_REST_DELTA: f32 = 0.0015;
const MAG_REST_SPEED: f32 = 0.02;
/// Hover time before window previews open.
const PREVIEW_MS: u32 = 500;

/// Largest extra scale that keeps a magnified icon inside the capsule (`bar - 6`),
/// or up to full pop-out scale when `pop_out` is enabled.
fn mag_amp_scaled(bar: f32, icon: f32, scale: f32, pop_out: bool) -> f32 {
    if pop_out {
        (MAG_PEAK * 1.45 * scale).clamp(0.0, 1.35)
    } else {
        ((bar - 6.0) / icon.max(1.0) - 1.0).clamp(0.0, MAG_PEAK * scale)
    }
}

/// Target scale of cell `j` with the pointer at `u` (in unmagnified cells from the left).
fn mag_target(j: usize, u: f32, amp: f32, sigma: f32) -> f32 {
    let d = (j as f32 + 0.5 - u) / sigma.max(0.5);
    1.0 + amp * (-d * d).exp()
}

/// Room for an icon to move up inside the capsule, at most `want`.
fn headroom(bar: f32, icon: f32, want: f32) -> f32 {
    ((bar - icon) / 2.0 - 4.0).clamp(0.0, want)
}

/// Per-cell composable hover springs; empty whenever no effect is active or all are at rest.
#[derive(Default)]
struct Magnify {
    scale: Vec<Spring>,
    wave: Vec<Spring>,
    lift: Vec<Spring>,
    tilt: Vec<Spring>,
    flags: crate::config::HoverFlags,
    last: Option<Instant>,
    last_aim: Option<(usize, f32, f32)>,
    releasing: bool,
    bounce_cell: Option<(usize, Instant)>,
    float_start: Option<Instant>,
}

impl Magnify {
    /// Width and icon scale of cell `i`.
    fn scale(&self, i: usize) -> f32 {
        if self.flags.magnify || self.scale.get(i).is_some() {
            self.scale.get(i).map(|s| s.value).unwrap_or(1.0)
        } else {
            1.0
        }
    }

    fn wave_amount(&self, i: usize) -> f32 {
        self.wave.get(i).map(|s| s.value).unwrap_or(0.0)
    }

    fn lift_amount(&self, i: usize) -> f32 {
        self.lift.get(i).map(|s| s.value).unwrap_or(0.0)
    }

    fn tilt_amount(&self, i: usize) -> f32 {
        self.tilt.get(i).map(|s| s.value).unwrap_or(0.0)
    }

    fn bounce_offset(&self, i: usize, height: f32, now: Instant) -> f32 {
        if !self.flags.bounce {
            return 0.0;
        }
        let Some((cell, start)) = self.bounce_cell else { return 0.0 };
        if cell != i {
            return 0.0;
        }
        let t = now.duration_since(start).as_secs_f32();
        if t >= 0.48 {
            return 0.0;
        }
        let wave = (t * std::f32::consts::PI * 2.2).sin().max(0.0) * (-t * 5.8).exp();
        wave * height
    }

    fn float_offset(&self, hovered: bool, amp: f32, now: Instant) -> f32 {
        if !hovered || !self.flags.float_bob {
            return 0.0;
        }
        let Some(start) = self.float_start else { return 0.0 };
        let t = now.duration_since(start).as_secs_f32();
        (t * 3.2).sin() * amp
    }

    fn trigger_bounce(&mut self, i: usize) {
        self.bounce_cell = Some((i, Instant::now()));
    }

    /// Updates active hover flags, clearing any channel that was turned off.
    fn use_flags(&mut self, flags: crate::config::HoverFlags) -> bool {
        if self.flags == flags {
            return false;
        }
        let mut had = false;
        if !flags.magnify && !self.scale.is_empty() {
            self.scale.clear();
            had = true;
        }
        if !flags.wave && !self.wave.is_empty() {
            self.wave.clear();
            had = true;
        }
        if !flags.lift && !self.lift.is_empty() {
            self.lift.clear();
            had = true;
        }
        if !flags.tilt && !self.tilt.is_empty() {
            self.tilt.clear();
            had = true;
        }
        if !flags.bounce && self.bounce_cell.take().is_some() {
            had = true;
        }
        if !flags.float_bob && self.float_start.take().is_some() {
            had = true;
        }
        self.flags = flags;
        self.last_aim = None;
        if !flags.any() {
            had |= self.snap_off();
        }
        had
    }

    fn aim(&mut self, n: usize, u: f32, amp: f32, sigma: f32, response: f32) {
        if self.float_start.is_none() && self.flags.float_bob {
            self.float_start = Some(Instant::now());
        }
        if let Some((ln, lu, lamp)) = self.last_aim {
            if !self.releasing && ln == n && (u - lu).abs() < 0.005 && (amp - lamp).abs() < 0.001 {
                return;
            }
        }
        self.releasing = false;
        self.last_aim = Some((n, u, amp));
        let under_idx = if u >= 0.0 { Some(u as usize) } else { None };
        if self.flags.magnify {
            self.scale.resize(n, Spring::new(1.0, response, 1.0));
            for (j, s) in self.scale.iter_mut().enumerate() {
                s.tune(response, 1.0);
                s.set(mag_target(j, u, amp, sigma));
            }
        }
        if self.flags.wave {
            self.wave.resize(n, Spring::new(0.0, response, 1.0));
            for (j, s) in self.wave.iter_mut().enumerate() {
                s.tune(response, 1.0);
                s.set(mag_target(j, u, 1.0, sigma) - 1.0);
            }
        }
        if self.flags.lift {
            self.lift.resize(n, Spring::new(0.0, response, 1.0));
            for (j, s) in self.lift.iter_mut().enumerate() {
                s.tune(response, 1.0);
                s.set(if under_idx == Some(j) { 1.0 } else { 0.0 });
            }
        }
        if self.flags.tilt {
            self.tilt.resize(n, Spring::new(0.0, response, 1.0));
            for (j, s) in self.tilt.iter_mut().enumerate() {
                s.tune(response, 1.0);
                s.set(if under_idx == Some(j) { (u - j as f32 - 0.5) * 2.0 } else { 0.0 });
            }
        }
    }

    /// Smoothly returns every active spring to rest; true when something is still animating.
    fn release(&mut self) -> bool {
        let had_float = self.float_start.take().is_some();
        if (self.scale.is_empty() && self.wave.is_empty() && self.lift.is_empty() && self.tilt.is_empty()) || self.releasing {
            return had_float;
        }
        self.releasing = true;
        self.last_aim = None;
        for s in self.scale.iter_mut() {
            s.set(1.0);
        }
        for s in self.wave.iter_mut().chain(self.lift.iter_mut()).chain(self.tilt.iter_mut()) {
            s.set(0.0);
        }
        self.moving()
    }

    /// Immediately clears all hover springs (when hover effects are turned off).
    fn snap_off(&mut self) -> bool {
        self.last = None;
        self.last_aim = None;
        self.releasing = false;
        self.bounce_cell = None;
        self.float_start = None;
        let had = !self.scale.is_empty() || !self.wave.is_empty() || !self.lift.is_empty() || !self.tilt.is_empty();
        self.scale.clear();
        self.wave.clear();
        self.lift.clear();
        self.tilt.clear();
        had
    }

    fn step(&mut self) {
        if let Some((_, start)) = self.bounce_cell {
            if start.elapsed().as_secs_f32() >= 0.48 {
                self.bounce_cell = None;
            }
        }
        if !self.springs_moving() {
            self.last = None;
            if self.releasing {
                self.scale.clear();
                self.wave.clear();
                self.lift.clear();
                self.tilt.clear();
                self.releasing = false;
            }
            return;
        }
        let now = Instant::now();
        let dt = self.last.map(|t| now.duration_since(t).as_secs_f32()).unwrap_or(1.0 / 60.0).min(0.05);
        self.last = Some(now);
        let mut any = false;
        for s in self.scale.iter_mut().chain(self.wave.iter_mut()).chain(self.lift.iter_mut()).chain(self.tilt.iter_mut()) {
            any |= s.step_with(dt, MAG_REST_DELTA, MAG_REST_SPEED);
        }
        if !any {
            self.last = None;
            if self.releasing {
                self.scale.clear();
                self.wave.clear();
                self.lift.clear();
                self.tilt.clear();
                self.releasing = false;
            }
        }
    }

    fn springs_moving(&self) -> bool {
        self.scale
            .iter()
            .chain(self.wave.iter())
            .chain(self.lift.iter())
            .chain(self.tilt.iter())
            .any(|s| !s.is_resting_with(MAG_REST_DELTA, MAG_REST_SPEED))
    }

    fn moving(&self) -> bool {
        self.springs_moving()
            || self.bounce_cell.is_some_and(|(_, s)| s.elapsed().as_secs_f32() < 0.48)
            || (self.flags.float_bob && self.float_start.is_some())
    }
}

/// The action of a left click (or Win+N): launch, toggle the only window, or cycle.
fn primary_action(c: &Cell, fg: isize) {
    if !c.running() {
        let (file, args) = c.launch_spec();
        app::defer(move || launch::launch(&file, &args, false));
    } else if c.wins.len() == 1 {
        let w = c.wins[0];
        // A click that closed Start is after the window, not asking to minimize it.
        if crate::shell::startmenu::dismissed() {
            app::defer(move || launch::activate(w));
        } else {
            app::defer(move || launch::toggle(w));
        }
    } else if let Some(w) = cycle(&c.wins, fg, 1) {
        // Closing Start goes back to the window in use, not on to the group's next one.
        let w = if crate::shell::startmenu::dismissed() && c.wins.contains(&fg) { fg } else { w };
        app::defer(move || launch::activate(w));
    }
}

/// The running indicator `style` shows for `c`; None for a cell that has none.
/// Where a count badge of `w`×`h` sits for `corner`, kept inside the cell (`cr`, and `right_lim`
/// when a label takes the right side). The top right belongs to unread counts when one shows.
fn count_rect(corner: CountCorner, icon: Rect, cr: Rect, right_lim: f32, w: f32, h: f32, notified: bool) -> Rect {
    let corner = if notified && corner == CountCorner::TopRight { CountCorner::BottomRight } else { corner };
    let (x, y) = match corner {
        CountCorner::TopRight => (icon.right() - w * 0.6, icon.y - 2.0),
        CountCorner::TopLeft => (icon.x - w * 0.4, icon.y - 2.0),
        CountCorner::BottomRight => (icon.right() - w * 0.6, icon.bottom() - h + 3.0),
        CountCorner::BottomLeft => (icon.x - w * 0.4, icon.bottom() - h + 3.0),
    };
    let x = x.min(right_lim - w - 1.0).max(cr.x + 1.0);
    let y = y.max(cr.y + 1.0).min(cr.bottom() - h - 1.0);
    Rect::new(x, y, w, h)
}

#[allow(clippy::too_many_arguments)]
fn draw_count(cv: &mut Canvas, label: &str, o: &CountOpts, icon: Rect, cr: Rect, right_lim: f32, color: theme::C, notified: bool, t: &theme::Tokens) {
    let s = o.size.scale();
    let h = (13.0 * s).round();
    let w = (label.chars().count() as f32 * 5.8 * s + 6.0 * s).max(h).round();
    let r = count_rect(o.corner, icon, cr, right_lim, w, h, notified);
    let radius = if o.shape == CountShape::Pill { h / 2.0 } else { (h * 0.28).max(2.0) };
    let size = 9.5 * s;
    match o.style {
        CountStyle::Solid => {
            cv.fill_rrect(r, radius, color);
            cv.text(label, r, size, 700, ink_on(color, t), Align::Center);
        }
        CountStyle::Soft => {
            cv.fill_rrect(r, radius, t.surface_solid);
            cv.fill_rrect(r, radius, color.a(0.28));
            cv.text(label, r, size, 700, color, Align::Center);
        }
        CountStyle::Outline => {
            cv.fill_rrect(r, radius, t.surface_solid);
            cv.stroke_rrect(r.inset(0.6, 0.6), radius, color, 1.2);
            cv.text(label, r, size, 700, color, Align::Center);
        }
    }
}

/// Black or white, whichever reads better on `bg`.
fn ink_on(bg: theme::C, t: &theme::Tokens) -> theme::C {
    if theme::contrast(t.on_accent, bg) >= theme::contrast(theme::C::rgb(0xffffff), bg) { t.on_accent } else { theme::C::rgb(0xffffff) }
}

/// Proportional highlight pill rect and corner radius for an app cell of any dock size.
pub(crate) fn highlight_rect(cell_r: Rect) -> (Rect, f32) {
    let vx = (cell_r.w * 0.04).clamp(1.0, 3.0);
    let vy = (cell_r.h * 0.08).clamp(2.5, 6.0);
    let pill = cell_r.inset(vx, vy);
    let rad = (pill.h * 0.28).clamp(6.0, 14.0);
    (pill, rad)
}

fn indicator(style: IndicatorStyle, c: &Cell, t: &theme::Tokens, accent: theme::C) -> Option<Mark> {
    if !c.running() || style == IndicatorStyle::None {
        return None;
    }
    let lit = if c.flashing { Some(t.warn) } else { c.active.then_some(accent) };
    let (w, h, color) = match (style, lit) {
        (IndicatorStyle::Dot, Some(color)) => (14.0, 4.0, color),
        (IndicatorStyle::Dot, None) => (4.0, 4.0, if c.minimized { t.text3.a(0.55) } else { t.text3 }),
        (IndicatorStyle::Pill, Some(color)) => (16.0, 4.0, color),
        (IndicatorStyle::Pill, None) => (if c.minimized { 6.0 } else { 10.0 }, 3.0, if c.minimized { t.text3.a(0.55) } else { t.text2 }),
        (_, Some(color)) => (12.0, 3.0, color),
        // Glow marks the others with its wash alone; the line shrinks away.
        (_, None) => (0.0, 3.0, t.accent.a(0.0)),
    };
    Some(Mark { w, h, color })
}

/// An app's icon (or the stand-in symbol) centred at `(cx, cy)`, in `pose`.
fn draw_icon(cv: &mut Canvas, key: &str, px: Option<&Pixels>, (cx, cy, size): (f32, f32, f32), pose: Pose, fallback: theme::C) {
    let cy = cy + pose.dy;
    // Squashing and turning happen a little below the middle, as if the icon stands there.
    let old = pose.transforms().then(|| cv.push_transform(Pt { x: cx, y: cy + size * 0.2 }, pose.deg, pose.sx, pose.sy));
    cv.push_opacity(pose.alpha);
    match px {
        Some(px) => cv.image(key, px, Rect::new(cx - size / 2.0, cy - size / 2.0, size, size), 0.0),
        None => cv.icon("apps", cx, cy, size, fallback, false),
    }
    cv.pop_opacity();
    if let Some(old) = old {
        cv.pop_transform(old);
    }
}

/// Drop-target view of a cell: the window to switch to and the exe that takes files.
fn drop_target(c: &Cell, fg: isize, rect: (i32, i32, i32, i32)) -> drop::Target {
    let (file, _) = c.launch_spec();
    let win = if c.wins.contains(&fg) { fg } else { c.wins.first().copied().unwrap_or(0) };
    drop::Target {
        left: rect.0,
        top: rect.1,
        right: rect.2,
        bottom: rect.3,
        win,
        exe: if file.starts_with("shell:") { String::new() } else { file },
    }
}

fn show_label(c: &Cell, mode: LabelMode) -> bool {
    match mode {
        LabelMode::Never => false,
        LabelMode::Active => c.active,
        LabelMode::All => true,
    }
}

fn cell_label(c: &Cell, fg: isize) -> String {
    if c.running() {
        let idx = if c.active { c.wins.iter().position(|w| *w == fg).unwrap_or(0) } else { 0 };
        if let Some(title) = c.titles.get(idx).filter(|t| !t.is_empty()) {
            return title.clone();
        }
    }
    if !c.name.is_empty() {
        c.name.clone()
    } else {
        file_stem(&c.exe)
    }
}

/// Widths of cells of natural width `desired` in a row of `max`: cells narrow first, down to
/// three quarters of `base`, then idle ones are left out (width 0) from the end. A running
/// app is never left out: when they alone do not fit, they narrow further.
fn fit_widths(desired: &[f32], running: &[bool], base: f32, max: f32) -> Vec<f32> {
    let min_w = (base * 0.75).max(1.0);
    let mut kept = vec![true; desired.len()];
    loop {
        let sum: f32 = desired.iter().zip(&kept).filter(|(_, k)| **k).map(|(w, _)| w).sum();
        let scale = if sum > max { (max / sum).max(0.0) } else { 1.0 };
        let mut out: Vec<f32> = desired.iter().zip(&kept).map(|(&w, &k)| if k { (w * scale).max(min_w).min(w) } else { 0.0 }).collect();
        let total: f32 = out.iter().sum();
        if total <= max + 1e-3 {
            return out;
        }
        match (0..out.len()).rev().find(|&i| kept[i] && !running[i]) {
            Some(i) => kept[i] = false,
            None => {
                let squeeze = max.max(0.0) / total;
                out.iter_mut().for_each(|w| *w *= squeeze);
                return out;
            }
        }
    }
}

#[derive(Default)]
struct State {
    cells: Vec<Cell>,
    pins: Vec<Pin>,
    /// Custom order of unpinned running cell IDs set by drag-to-rearrange.
    order: Vec<String>,
    fg: isize,
    dirty: bool,
    group_windows: bool,
    icon_px: u32,
    /// `tray_owners` as of the last rebuild or tray change.
    tray: Vec<String>,
    requested: HashSet<String>,
    /// Bumped on every rebuild (drop layout cache key).
    generation: u64,
    sort: AppSort,
    keep_pinned_first: bool,
    pinned_primary_only: bool,
    active_seq: u64,
    last_active_id: String,
    last_active: HashMap<String, u64>,
}

#[derive(Clone, Debug)]
struct AppDrag {
    id: String,
    start: Pt,
    /// Its place when picked up, for a drag that ends off the dock.
    origin: usize,
    active: bool,
}

pub struct Apps {
    st: RefCell<State>,
    icons: RefCell<HashMap<String, Option<Pixels>>>,
    hover: StdCell<Option<usize>>,
    /// Cell widths from the last `width` call.
    widths: RefCell<Vec<f32>>,
    mag: RefCell<Magnify>,
    preview: SharedPreview,
    /// When the pointer settled on a running app (preview delay).
    hover_since: StdCell<Option<Instant>>,
    drops: drop::Shared,
    drop_key: StdCell<(u64, u32, u32, i32, i32, usize)>,
    fx: RefCell<Fx>,
    /// Centre and size of each icon as last drawn, for the ones that go away.
    placed: RefCell<Vec<(f32, f32, f32)>>,
    /// Drawn at least once: what changes from here on is news.
    primed: StdCell<bool>,
    /// Windows "Animation effects".
    motion: StdCell<bool>,
    /// Icon colours by icon key, worked out when first asked for.
    hues: RefCell<HashMap<String, Option<theme::C>>>,
    drag: RefCell<Option<AppDrag>>,
}

impl Apps {
    pub fn new() -> Self {
        Apps {
            st: RefCell::new(State { dirty: true, group_windows: true, ..Default::default() }),
            icons: RefCell::new(HashMap::new()),
            hover: StdCell::new(None),
            widths: RefCell::new(Vec::new()),
            mag: RefCell::new(Magnify::default()),
            preview: Rc::new(RefCell::new(Preview::default())),
            hover_since: StdCell::new(None),
            drops: Rc::new(RefCell::new(drop::Layout::default())),
            drop_key: StdCell::new((u64::MAX, 0, 0, 0, 0, 0)),
            fx: RefCell::new(Fx::default()),
            placed: RefCell::new(Vec::new()),
            primed: StdCell::new(false),
            motion: StdCell::new(crate::sys::animations_enabled()),
            hues: RefCell::new(HashMap::new()),
            drag: RefCell::new(None),
        }
    }

    /// Starts the animations a rebuild calls for: apps that came, went or want attention.
    fn animate_changes(&self, old: &[Cell], new: &[Cell], env: &Env) {
        let now = Instant::now();
        let mut fx = self.fx.borrow_mut();
        fx.retain(|id| new.iter().any(|c| c.id == id));
        if !self.primed.get() || !self.motion.get() {
            return;
        }
        let on = &env.cfg.effects;
        if on.pop_in_out {
            let born: Vec<&Cell> = new.iter().filter(|c| !old.iter().any(|o| o.id == c.id)).collect();
            let gone: Vec<usize> = (0..old.len()).filter(|&i| !new.iter().any(|c| c.id == old[i].id)).collect();
            if born.len() <= MAX_BURST && gone.len() <= MAX_BURST {
                for c in born {
                    fx.start(&c.id, Anim::PopIn, now);
                }
                let placed = self.placed.borrow();
                for i in gone {
                    if let Some(&(cx, cy, size)) = placed.get(i) {
                        fx.ghost(&old[i].key, cx, cy, size, now);
                    }
                }
            }
        }
        if on.attention_wiggle {
            for c in new.iter().filter(|c| c.flashing && old.iter().any(|o| o.id == c.id && !o.flashing)) {
                fx.start(&c.id, Anim::Wiggle, now);
            }
        }
    }

    /// Bounces cell `c` when starting it, if that is switched on.
    fn hop(&self, id: &str, env: &Env) -> bool {
        let on = env.cfg.effects.launch_hop && self.motion.get();
        if on {
            self.fx.borrow_mut().start(id, Anim::Hop, Instant::now());
        }
        on
    }

    /// Rebuilds the cell list when windows, pins or the icon size changed.
    fn sync(&self, env: &Env) {
        let px = ((env.icon * env.scale * 2.0).round() as u32).clamp(32, 256);
        let opts = env.cfg.opt::<Opts>(Kind::Apps.id());
        let mut st = self.st.borrow_mut();
        if !st.dirty
            && st.pins == env.cfg.pins
            && st.icon_px == px
            && st.group_windows == opts.group_windows
            && st.sort == opts.sort
            && st.keep_pinned_first == opts.keep_pinned_first
            && st.pinned_primary_only == env.cfg.pinned_primary_only
        {
            return;
        }
        if st.icon_px != px {
            st.requested.clear();
            self.icons.borrow_mut().clear();
        }
        let mut snap = snapshot();
        if env.multi && env.cfg.apps_per_monitor {
            snap.wins.retain(|w| on_dock_monitor(true, monitor_rect(w.hwnd), env.monitor));
        }
        st.tray = tray_owners();
        let pins: &[Pin] = if !env.primary && env.cfg.pinned_primary_only { &[] } else { &env.cfg.pins };
        // A window that is minimizing or being restored is on the taskbar, however small or
        // far off screen it is for the moment.
        let minimized: HashSet<isize> = snap.wins.iter().filter(|w| w.minimized).map(|w| w.hwnd).collect();
        // Nor is the window in front ever tucked away.
        let fg = snap.fg;
        drop_tucked(&mut snap.wins, pins, &snap.flashing, &st.tray, |id| id != fg && !minimized.contains(&id) && out_of_sight(id));
        let mut cells = build_cells_with(pins, &snap.wins, snap.fg, &snap.flashing, opts.group_windows);
        if let Some(active_id) = cells.iter().find(|c| c.active).map(|c| c.id.clone()) {
            if active_id != st.last_active_id {
                st.active_seq = st.active_seq.wrapping_add(1);
                let seq = st.active_seq;
                st.last_active_id = active_id.clone();
                st.last_active.insert(active_id, seq);
            }
        }
        apply_order(&mut cells, &mut st.order);
        if opts.sort != AppSort::Default {
            let icons = self.icons.borrow();
            apply_sort(&mut cells, opts.sort, opts.keep_pinned_first, &icons, &st.last_active);
        }
        let old = std::mem::replace(&mut st.cells, cells);
        self.animate_changes(&old, &st.cells, env);
        st.fg = snap.fg;
        st.pins = env.cfg.pins.clone();
        st.group_windows = opts.group_windows;
        st.sort = opts.sort;
        st.keep_pinned_first = opts.keep_pinned_first;
        st.pinned_primary_only = env.cfg.pinned_primary_only;
        st.icon_px = px;
        st.dirty = false;
        st.generation = st.generation.wrapping_add(1);
        let State { cells, requested, .. } = &mut *st;
        for c in cells.iter() {
            if let Some(src) = &c.src {
                if requested.insert(c.key.clone()) {
                    icons::request(c.key.clone(), src.clone(), px);
                }
            }
        }
        let n = cells.len();
        if self.hover.get().is_some_and(|i| i >= n) {
            self.hover.set(None);
        }
    }

    fn compute_widths(&self, st: &State, env: &Env, max: f32) -> Vec<f32> {
        let n = st.cells.len();
        let base = icon_cell(env);
        if n == 0 {
            return Vec::new();
        }
        let opts = env.cfg.opt::<Opts>(Kind::Apps.id());
        let desired: Vec<f32> = st
            .cells
            .iter()
            .map(|c| {
                if opts.labels != LabelMode::Never && show_label(c, opts.labels) {
                    let lbl = cell_label(c, st.fg);
                    let lw = env.measure(&lbl, Font::Text, 12.0, if c.active { 600 } else { 500 }).min(MAX_LABEL_W);
                    base + lw + 6.0
                } else {
                    base
                }
            })
            .collect();
        let running: Vec<bool> = st.cells.iter().map(Cell::running).collect();
        fit_widths(&desired, &running, base, max)
    }

    /// Cell widths: the last `width` result if valid for `n`, else a fresh fit.
    fn widths_for(&self, st: &State, r: Rect, env: &Env) -> Vec<f32> {
        let cached = self.widths.borrow();
        if !cached.is_empty() && cached.len() <= st.cells.len() {
            return cached.clone();
        }
        drop(cached);
        self.compute_widths(st, env, r.w)
    }

    /// Cell under `at` and the pointer's fraction across it, following magnified widths.
    fn index_at(&self, at: Pt, r: Rect, env: &Env) -> Option<(usize, f32)> {
        self.sync(env);
        let st = self.st.borrow();
        let widths = self.widths_for(&st, r, env);
        if at.x < r.x || widths.is_empty() {
            return None;
        }
        let mag = self.mag.borrow();
        let mut x = r.x;
        for (i, &cw) in widths.iter().enumerate() {
            let w = cw * mag.scale(i);
            if w > 0.0 && at.x < x + w {
                return Some((i, ((at.x - x) / w).clamp(0.0, 1.0)));
            }
            x += w;
        }
        None
    }

    fn open_menu(&self, i: usize, at: Pt, env: &Env) {
        let st = self.st.borrow();
        let Some(c) = st.cells.get(i) else { return };
        let (file, args) = c.launch_spec();
        let aumid = c.pin.as_ref().map_or(&c.aumid, |p| &p.aumid);
        let m = MenuData {
            bar_app: AppRef::new(&c.name, aumid, &file, &args),
            file,
            args,
            pinned: c.pin.clone(),
            new_pin: c.to_pin(),
            wins: c.wins.clone(),
            recent: if c.aumid.is_empty() { Vec::new() } else { jumplist::cached(&c.aumid) },
        };
        show_menu(m, &c.name, env.to_screen(at));
    }

    fn fill_preview(pv: &mut Preview, c: &Cell) {
        pv.key = c.key.clone();
        pv.wins = c.wins.iter().copied().zip(c.titles.iter().cloned()).collect();
    }

    /// The hovered cell changed: prefetch its jump list, swap or schedule the preview.
    fn hover_changed(&self, idx: Option<usize>, hover_preview: bool) {
        let st = self.st.borrow();
        let cell = idx.and_then(|i| st.cells.get(i));
        if let Some(c) = cell {
            jumplist::prefetch(&c.aumid);
        }
        if !hover_preview {
            self.hover_since.set(None);
            self.preview.borrow_mut().over_icon = false;
            return;
        }
        let running = cell.filter(|c| c.running());
        let mut pv = self.preview.borrow_mut();
        pv.over_icon = running.is_some();
        let open = pv.open;
        match running {
            Some(c) if open => {
                Self::fill_preview(&mut pv, c);
                self.hover_since.set(None);
            }
            Some(_) => self.hover_since.set(Some(Instant::now())),
            None => self.hover_since.set(None),
        }
        drop(pv);
        if open {
            panel::refresh();
        }
    }

    /// Preview delay elapsed: open the panel for the hovered running app.
    fn open_preview(&self, env: &Env) {
        // A preview would replace an open right-click menu.
        if menu::is_open() || !env.cfg.opt::<Opts>(Kind::Apps.id()).hover_preview {
            return;
        }
        let Some(i) = self.hover.get() else { return };
        let st = self.st.borrow();
        let Some(c) = st.cells.get(i).filter(|c| c.running()) else { return };
        let mut pv = self.preview.borrow_mut();
        if pv.open {
            return;
        }
        Self::fill_preview(&mut pv, c);
        pv.over_icon = true;
        drop(pv);
        panel::open(Kind::Apps, Box::new(PreviewPanel::new(self.preview.clone())));
    }

    /// Keeps the preview's window list current after the window list changed.
    fn refresh_preview(&self) {
        let mut pv = self.preview.borrow_mut();
        if !pv.open {
            return;
        }
        let st = self.st.borrow();
        match st.cells.iter().find(|c| c.key == pv.key && c.running()) {
            Some(c) => Self::fill_preview(&mut pv, c),
            None => pv.wins.clear(),
        }
    }

    /// Publishes cell rectangles (screen px) to the drop target when they moved.
    fn publish_drops(&self, st: &State, r: Rect, widths: &[f32], env: &Env) {
        let key = (st.generation, r.x.to_bits(), r.w.to_bits(), env.window.left, env.window.top, widths.len());
        if self.drop_key.get() == key {
            return;
        }
        self.drop_key.set(key);
        let mag = self.mag.borrow();
        let mut layout = self.drops.borrow_mut();
        layout.targets.clear();
        let mut x = r.x;
        for (i, (c, &cw)) in st.cells.iter().zip(widths.iter()).enumerate() {
            let w = cw * mag.scale(i);
            let (l, t) = env.to_screen(Pt { x, y: r.y });
            let (rr, b) = env.to_screen(Pt { x: x + w, y: r.bottom() });
            layout.targets.push(drop_target(c, st.fg, (l, t, rr, b)));
            x += w;
        }
    }
}

impl Widget for Apps {
    fn kind(&self) -> Kind {
        Kind::Apps
    }

    fn attach(&mut self, env: &Env) {
        hotkeys::start();
        drop::register(env.hwnd, self.drops.clone());
        if !env.cfg.pins.is_empty() || store_flag() {
            return;
        }
        let pins = launch::import_explorer_pins();
        crate::store::save(MARKER, &true);
        if !pins.is_empty() {
            app::update_config(move |cfg| {
                if cfg.pins.is_empty() {
                    cfg.pins = pins;
                }
            });
        }
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        self.sync(env);
        let st = self.st.borrow();
        let base = icon_cell(env);
        if st.cells.is_empty() {
            self.widths.borrow_mut().clear();
            // No cell is left to step the hover springs, which would ask for frames forever.
            self.mag.borrow_mut().snap_off();
            return base;
        }
        let widths = self.compute_widths(&st, env, max);
        let shown = widths.len();
        *self.widths.borrow_mut() = widths.clone();
        let mut mag = self.mag.borrow_mut();
        let flags = env.cfg.effective_hover_fx();
        mag.use_flags(flags);
        if !flags.any() {
            mag.snap_off();
            return widths.iter().sum();
        }
        mag.step();
        // Never more than the room: the layout hides a widget that asks for more.
        (0..shown).map(|i| widths[i] * mag.scale(i)).sum::<f32>().min(max)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        self.sync(env);
        let st = self.st.borrow();
        let t = env.t;
        if st.cells.is_empty() {
            // Nothing below would advance the last app's way out, and unfinished
            // animations ask for frames.
            self.fx.borrow_mut().clear();
            cv.icon("apps", r.cx(), r.cy(), env.icon, t.icon(), false);
            return;
        }
        let opts = env.cfg.opt::<Opts>(Kind::Apps.id());
        let widths = self.widths_for(&st, r, env);
        self.publish_drops(&st, r, &widths, env);
        let icons = self.icons.borrow();
        let hover = self.hover.get();
        let hot = self.drops.borrow().hot;
        let mag = self.mag.borrow();
        let base = icon_cell(env);
        let flags = env.cfg.effective_hover_fx();
        let cap = if flags.pop_out { env.icon * 2.5 } else { env.bar - 6.0 };
        let motion = self.motion.get();
        let now = Instant::now();
        let mut fx = self.fx.borrow_mut();
        fx.step(now);
        let primed = self.primed.replace(true);
        let hop = headroom(env.bar, env.icon, 9.0);
        let mut placed = self.placed.borrow_mut();
        placed.clear();
        let active_drag = self.drag.borrow().clone().filter(|d| d.active);

        /// The accent, or the app's own icon color when asked for and known.
        fn app_color(mode: IndicatorColor, c: &Cell, icons: &HashMap<String, Option<Pixels>>, hues: &mut HashMap<String, Option<theme::C>>, fallback: theme::C) -> theme::C {
            if mode != IndicatorColor::AppColor {
                return fallback;
            }
            if let Some(hue) = hues.get(&c.key) {
                return hue.unwrap_or(fallback);
            }
            let hue = icons.get(&c.key).and_then(|o| o.as_ref()).and_then(|px| px.accent());
            if icons.get(&c.key).and_then(|o| o.as_ref()).is_some() {
                hues.insert(c.key.clone(), hue);
            }
            hue.unwrap_or(fallback)
        }

        #[allow(clippy::too_many_arguments)]
        fn render_cell(
            cv: &mut Canvas,
            c: &Cell,
            cr: Rect,
            i: usize,
            k: f32,
            fg: isize,
            base: f32,
            cap: f32,
            opts: &Opts,
            env: &Env,
            icons: &HashMap<String, Option<Pixels>>,
            hues: &mut HashMap<String, Option<theme::C>>,
            hover: Option<usize>,
            hot: Option<usize>,
            mag: &Magnify,
            fx: &mut Fx,
            now: Instant,
            hop: f32,
            primed: bool,
            motion: bool,
            placed: Option<&mut Vec<(f32, f32, f32)>>,
        ) {
            let t = env.t;
            let on = env.cfg.effects;
            let ind_accent = app_color(opts.indicator_color, c, icons, hues, t.accent);
            let (pill_r, pill_rad) = highlight_rect(cr);
            if opts.indicator == IndicatorStyle::Glow && c.running() {
                if c.minimized && !c.flashing && !c.active {
                    cv.fill_rrect(pill_r, pill_rad, t.surface2.a(0.45));
                    cv.stroke_rrect(pill_r.inset(0.5, 0.5), pill_rad, t.line, 1.0);
                } else {
                    let gc = if c.flashing {
                        t.warn.a(0.22)
                    } else if c.active {
                        ind_accent.a(0.22)
                    } else {
                        t.surface2
                    };
                    cv.fill_rrect(pill_r, pill_rad, gc);
                }
            }
            if (hover == Some(i) && on.hover_pill && !on.sliding_pill) || hot == Some(i) {
                cv.fill_rrect(pill_r, pill_rad, t.surface3);
            }
            let has_label = show_label(c, opts.labels) && cr.w > base + 14.0;
            let icon_box_w = if has_label { base } else { cr.w };
            let size = (env.icon * k).min(icon_box_w - 6.0).min(cap).max(12.0);
            let cx = if has_label { cr.x + base * 0.5 } else { cr.cx() };
            let cy = cr.cy() - 2.0;
            if let Some(placed) = placed {
                placed.push((cx, cy, size));
            }
            let mut pose = fx.pose_with(&c.id, now, hop, env.cfg.hover.jelly_amp);
            if env.cfg.capsules.custom_caps && env.cfg.capsules.carousel_taper {
                if let Some(clip) = cv.current_clip() {
                    let taper = crate::dock::carousel_taper_scale(cx, clip, env.bar);
                    pose.sx *= taper;
                    pose.sy *= taper;
                }
            }
            let flags = mag.flags;
            let h_opts = env.cfg.hover;
            let dir = if env.edge == crate::config::Edge::Bottom { -1.0 } else { 1.0 };
            let room_fn = |want: f32| if flags.pop_out { want } else { headroom(env.bar, env.icon, want) };
            if flags.pop_out && k > 1.001 {
                let base_icon = env.icon.min(base - 6.0);
                let pop = (size - base_icon).max(0.0) * 0.48;
                pose.dy += dir * pop;
            }
            let lift_amt = mag.lift_amount(i);
            if lift_amt > 0.001 {
                pose.dy += dir * lift_amt * room_fn(h_opts.lift_rise);
                if lift_amt > 0.01 && h_opts.lift_shadow > 0.0 {
                    let w = size * (0.8 - 0.2 * lift_amt);
                    cv.fill_rrect(
                        Rect::new(cx - w / 2.0, cy + size / 2.0 - 2.0, w, 3.0),
                        1.5,
                        theme::C::rgb(0x000000).a(h_opts.lift_shadow * lift_amt.clamp(0.0, 1.0)),
                    );
                }
            }
            let wave_amt = mag.wave_amount(i);
            if wave_amt.abs() > 0.001 {
                pose.dy += dir * wave_amt * room_fn(h_opts.wave_rise);
            }
            let tilt_amt = mag.tilt_amount(i);
            if tilt_amt.abs() > 0.001 {
                pose.deg += tilt_amt * h_opts.tilt_deg;
            }
            if motion {
                pose.dy += dir * mag.bounce_offset(i, h_opts.bounce_height, now);
                pose.dy += dir * mag.float_offset(hover == Some(i), h_opts.float_amp, now);
            }
            let dim_min = c.minimized && hover != Some(i) && !c.active && !c.flashing;
            if dim_min {
                cv.push_opacity(0.58);
            }
            draw_icon(cv, &c.key, icons.get(&c.key).and_then(Option::as_ref), (cx, cy, size), pose, if c.running() { t.icon() } else { t.icon2() });
            if dim_min {
                cv.pop_opacity();
            }
            if env.cfg.app_badges {
                let badge = crate::shell::taskbar_list::badge_for(&c.wins, c.titles.first().map(String::as_str).unwrap_or(""));
                if let Some((frac, state)) = badge.progress {
                    use crate::shell::taskbar_list::ProgressState;
                    let bar = Rect::new(cx - size / 2.0, cy + size / 2.0 - 3.0, size, 3.0);
                    let fill_c = match state {
                        ProgressState::Error => t.danger,
                        ProgressState::Paused => t.warn,
                        _ => t.accent,
                    };
                    let f = if state == ProgressState::Indeterminate { 0.5 } else { frac.clamp(0.0, 1.0) };
                    cv.fill_rrect(bar, 1.5, t.surface3);
                    if f > 0.0 {
                        cv.fill_rrect(Rect { w: bar.w * f, ..bar }, 1.5, fill_c);
                    }
                }
                if on.badge_pop && motion {
                    fx.badge(&c.id, badge.count, primed, now);
                }
                if let Some(n) = badge.count {
                    let lbl = if n > 99 { "99+".to_string() } else { n.to_string() };
                    let bw = (lbl.len() as f32 * 5.8 + 6.0).max(14.0);
                    let right_lim = if has_label { cr.x + base } else { cr.right() };
                    let badge_y = (cy + pose.dy - size / 2.0 - 2.0).max(if mag.flags.pop_out { cr.y - 32.0 } else { cr.y + 1.0 });
                    let br = Rect::new((cx + size / 2.0 - bw * 0.6).min(right_lim - bw - 1.0), badge_y, bw, 13.0);
                    let bk = fx.badge_scale(&c.id, now);
                    let old = (bk != 1.0).then(|| cv.push_transform(Pt { x: br.cx(), y: br.cy() }, 0.0, bk, bk));
                    cv.fill_rrect(br, 6.5, t.danger);
                    cv.text(&lbl, br, 9.5, 700, theme::C::rgb(0xffffff), Align::Center);
                    if let Some(old) = old {
                        cv.pop_transform(old);
                    }
                }
            }
            if let Some(lbl) = opts.count.label(c.wins.len()) {
                let color = app_color(opts.count.color, c, icons, hues, t.accent);
                let icon_box = Rect::new(cx - size / 2.0, cy - size / 2.0, size, size);
                let right_lim = if has_label { cr.x + base } else { cr.right() };
                let notified = env.cfg.app_badges && crate::shell::taskbar_list::badge_for(&c.wins, c.titles.first().map(String::as_str).unwrap_or("")).count.is_some();
                draw_count(cv, &lbl, &opts.count, icon_box, cr, right_lim, color, notified, t);
            }
            if has_label {
                let lbl = cell_label(c, fg);
                let lr = Rect::new(cr.x + base - 2.0, cr.y, (cr.w - base - 4.0).max(0.0), cr.h);
                cv.text(&lbl, lr, 12.0, if c.active { 600 } else { 500 }, if c.active { t.text } else { t.text2 }, Align::Leading);
            }
            match indicator(opts.indicator, c, t, ind_accent) {
                Some(target) => {
                    let mark = if on.indicator_morph && motion { fx.mark(&c.id, target, now) } else { target };
                    if mark.w > 0.5 && mark.color.a > 0.01 {
                        let y = (cy + size / 2.0 + 3.5).min(cr.bottom() - 4.0);
                        cv.fill_rrect(Rect::new(cx - mark.w / 2.0, y - mark.h / 2.0, mark.w, mark.h), mark.h.min(mark.w) / 2.0, mark.color);
                    }
                }
                None => fx.unmark(&c.id),
            }
        }

        let mut hues = self.hues.borrow_mut();
        let mut x = r.x;
        for (i, (c, &cw)) in st.cells.iter().zip(widths.iter()).enumerate() {
            let k = mag.scale(i);
            let cr = Rect::new(x, r.y, cw * k, r.h);
            x += cr.w;
            if cw <= 0.0 {
                // Left out for lack of room; `placed` stays in step with the cells.
                placed.push((cr.x, cr.cy(), 0.0));
                continue;
            }
            // The one picked up leaves its place marked; its picture is under the pointer.
            if active_drag.as_ref().is_some_and(|d| d.id == c.id) || sprite::carries(env.hwnd, 'a', &c.id) {
                placed.push((cr.cx(), cr.cy() - 2.0, (env.icon * k).min(cr.w - 6.0).min(cap).max(12.0)));
                cv.fill_rrect(cr.inset(2.0, 4.0), theme::RADIUS_MD, t.surface2.a(0.3));
                continue;
            }
            render_cell(cv, c, cr, i, k, st.fg, base, cap, &opts, env, &icons, &mut hues, hover, hot, &mag, &mut fx, now, hop, primed, motion, Some(&mut placed));
        }
        for (g, pose) in fx.ghosts(now) {
            draw_icon(cv, &g.icon, icons.get(&g.icon).and_then(Option::as_ref), (g.cx, g.cy, g.size), pose, t.icon2());
        }
    }

    fn press(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> bool {
        let Some(at) = at else {
            let was_dragging = self.drag.borrow_mut().take().is_some_and(|d| d.active);
            let fx_changed = self.fx.borrow_mut().press_up();
            return was_dragging || fx_changed;
        };
        let Some((i, _)) = self.index_at(at, r, env) else { return false };
        let st = self.st.borrow();
        let Some(c) = st.cells.get(i) else { return false };
        let mut started_drag = false;
        // Only unpinned running app cells can be dragged to re-arrange; pinned apps stay fixed.
        let unpinned = st.cells.len().saturating_sub(pinned_count(&st.cells));
        if c.pin.is_none() && unpinned >= 2 {
            *self.drag.borrow_mut() = Some(AppDrag { id: c.id.clone(), start: at, origin: i, active: false });
            started_drag = true;
        }
        let squish = if env.cfg.effects.press_squish && self.motion.get() {
            self.fx.borrow_mut().press_down(&c.id, Instant::now());
            true
        } else {
            false
        };
        started_drag || squish
    }

    fn drag_move(&mut self, at: Pt, r: Rect, env: &Env) -> bool {
        let mut drag_ref = self.drag.borrow_mut();
        let Some(d) = drag_ref.as_mut() else { return false };
        if !d.active {
            if (at.x - d.start.x).hypot(at.y - d.start.y) <= 6.0 {
                return false;
            }
            d.active = true;
            self.hover_since.set(None);
            self.hover.set(None);
            self.fx.borrow_mut().press_up();
            self.mag.borrow_mut().snap_off();
        }
        let id = d.id.clone();
        drop(drag_ref);

        let mut st = self.st.borrow_mut();
        let pinned = pinned_count(&st.cells);
        if let Some(cur) = st.cells.iter().position(|c| c.id == id) {
            if cur >= pinned && st.cells.len() > pinned + 1 {
                let widths = self.compute_widths(&st, env, r.w);
                *self.widths.borrow_mut() = widths.clone();
                let target = drag_target_index(cur, pinned, &widths, r.x, at.x);
                if target != cur {
                    let State { cells, order, generation, .. } = &mut *st;
                    if move_unpinned_cell(cells, order, cur, target) {
                        *generation = generation.wrapping_add(1);
                    }
                }
            }
        }
        true
    }

    fn dragging(&self) -> bool {
        self.drag.borrow().as_ref().is_some_and(|d| d.active)
    }

    fn drag_item(&self) -> Option<String> {
        self.drag.borrow().as_ref().filter(|d| d.active).map(|d| d.id.clone())
    }

    fn draw_item(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let Some(id) = self.drag_item() else { return };
        let st = self.st.borrow();
        let Some(c) = st.cells.iter().find(|c| c.id == id) else { return };
        let icons = self.icons.borrow();
        let fg = if c.running() { env.t.icon() } else { env.t.icon2() };
        draw_icon(cv, &c.key, icons.get(&c.key).and_then(Option::as_ref), (r.cx(), r.cy(), env.icon * 1.15), Pose::default(), fg);
    }

    fn item_home(&self, r: Rect, env: &Env, _target: Option<(Kind, Pt, Rect)>) -> Option<Pt> {
        let id = self.drag_item()?;
        let st = self.st.borrow();
        let i = st.cells.iter().position(|c| c.id == id)?;
        let widths = self.widths_for(&st, r, env);
        let x = r.x + widths.iter().take(i).sum::<f32>() + widths.get(i)? / 2.0;
        Some(Pt { x, y: r.cy() - 2.0 })
    }

    fn drag_off(&mut self) -> bool {
        let Some((id, origin)) = self.drag.borrow().as_ref().filter(|d| d.active).map(|d| (d.id.clone(), d.origin)) else { return false };
        let mut st = self.st.borrow_mut();
        let Some(cur) = st.cells.iter().position(|c| c.id == id) else { return false };
        let to = origin.min(st.cells.len() - 1);
        let State { cells, order, generation, .. } = &mut *st;
        let moved = cur != to && move_unpinned_cell(cells, order, cur, to);
        if moved {
            *generation = generation.wrapping_add(1);
        }
        moved
    }

    fn press_whole(&self) -> bool {
        false
    }

    /// Asked on pointer moves and frames, so it only reads the widths already laid out.
    fn hover_rect(&self, at: Pt, r: Rect, _env: &Env) -> Option<Rect> {
        let mag = self.mag.borrow();
        let mut x = r.x;
        for (i, &cw) in self.widths.borrow().iter().enumerate() {
            let w = cw * mag.scale(i);
            if at.x >= x && at.x < x + w {
                return Some(Rect::new(x, r.y, w, r.h));
            }
            x += w;
        }
        None
    }

    fn accent_hint(&self) -> Option<theme::C> {
        let st = self.st.borrow();
        let c = st.cells.iter().find(|c| c.active)?;
        if let Some(hue) = self.hues.borrow().get(&c.key) {
            return *hue;
        }
        // Not cached while the icon is still on its way.
        let hue = self.icons.borrow().get(&c.key)?.as_ref()?.accent();
        self.hues.borrow_mut().insert(c.key.clone(), hue);
        hue
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, mods: Mods, env: &Env) -> bool {
        self.hover_since.set(None);
        let Some((i, _)) = self.index_at(at, r, env) else { return false };
        if btn == Btn::Right {
            self.open_menu(i, at, env);
            return true;
        }
        let st = self.st.borrow();
        let c = &st.cells[i];
        let opts = env.cfg.opt::<Opts>(Kind::Apps.id());
        if btn == Btn::Middle && opts.middle_click == MiddleAction::CloseWindow {
            if let Some(&w) = c.wins.iter().find(|w| **w == st.fg).or_else(|| c.wins.first()) {
                app::defer(move || launch::close(w));
            }
            return false;
        }
        let new_instance = btn == Btn::Middle || (btn == Btn::Left && mods.shift);
        let admin = btn == Btn::Left && mods.shift && mods.ctrl;
        let hopped = (admin || new_instance || !c.running()) && self.hop(&c.id, env);
        if admin || new_instance {
            let (file, args) = c.launch_spec();
            app::defer(move || launch::launch(&file, &args, admin));
        } else {
            primary_action(c, st.fg);
        }
        hopped
    }

    fn wheel(&mut self, delta: f32, at: Pt, r: Rect, env: &Env) -> bool {
        if !env.cfg.opt::<Opts>(Kind::Apps.id()).wheel_cycle {
            return false;
        }
        let Some((i, _)) = self.index_at(at, r, env) else { return false };
        let st = self.st.borrow();
        let c = &st.cells[i];
        if c.wins.len() < 2 || delta == 0.0 {
            return false;
        }
        if let Some(w) = cycle(&c.wins, st.fg, if delta > 0.0 { -1 } else { 1 }) {
            app::defer(move || launch::activate(w));
        }
        false
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> bool {
        let hit = at.and_then(|p| self.index_at(p, r, env));
        let idx = hit.map(|h| h.0);
        let hover_preview = env.cfg.opt::<Opts>(Kind::Apps.id()).hover_preview;
        let mut changed = false;
        let flags = env.cfg.effective_hover_fx();
        // Where the preview goes. An open one stays put while the pointer is on one icon.
        let icon_x = at.zip(hit).and_then(|(p, (i, f))| {
            let width = self.widths_for(&self.st.borrow(), r, env).get(i).copied()? * self.mag.borrow().scale(i);
            Some(env.to_screen(Pt { x: p.x + (0.5 - f) * width, y: p.y }).0)
        });
        {
            let mut pv = self.preview.borrow_mut();
            if icon_x.is_some() && (!pv.open || idx != self.hover.get()) {
                pv.icon_x = icon_x;
            }
        }
        if idx != self.hover.get() {
            self.hover.set(idx);
            self.hover_changed(idx, hover_preview);
            changed = true;
            if flags.jelly && self.motion.get() {
                if let Some(c) = idx.and_then(|i| self.st.borrow().cells.get(i).map(|c| c.id.clone())) {
                    self.fx.borrow_mut().start(&c, Anim::Jelly, Instant::now());
                }
            }
            if flags.bounce && self.motion.get() {
                if let Some(i) = idx {
                    self.mag.borrow_mut().trigger_bounce(i);
                }
            }
        }
        // Magnify stays active with animations off; decorative effects require motion enabled.
        let motion = self.motion.get();
        let effective = crate::config::HoverFlags {
            magnify: flags.magnify,
            pop_out: flags.pop_out && (flags.magnify || motion),
            wave: flags.wave && motion,
            lift: flags.lift && motion,
            tilt: flags.tilt && motion,
            jelly: flags.jelly && motion,
            bounce: flags.bounce && motion,
            float_bob: flags.float_bob && motion,
        };
        let shown = self.widths_for(&self.st.borrow(), r, env).len();
        let mut mag = self.mag.borrow_mut();
        changed |= mag.use_flags(effective);
        if effective.magnify || effective.wave || effective.lift || effective.tilt || effective.float_bob {
            match hit {
                Some((i, f)) => {
                    let h = env.cfg.hover;
                    mag.aim(shown, i as f32 + f, mag_amp_scaled(env.bar, env.icon, h.mag_scale, effective.pop_out), h.mag_spread, h.response);
                    changed |= mag.moving();
                }
                None => changed |= mag.release(),
            }
        } else {
            changed |= mag.snap_off();
        }
        changed
    }

    fn tooltip(&self, at: Pt, r: Rect, env: &Env) -> Option<String> {
        if self.preview.borrow().open {
            return None;
        }
        let (i, _) = self.index_at(at, r, env)?;
        let st = self.st.borrow();
        let c = &st.cells[i];
        if !c.running() {
            return Some(c.name.clone()).filter(|n| !n.is_empty());
        }
        let k = c.wins.iter().position(|w| *w == st.fg).unwrap_or(0);
        let title = c.titles.get(k).cloned().unwrap_or_default();
        Some(if c.wins.len() > 1 { format!("{title} ({} windows)", c.wins.len()) } else { title })
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::WindowsChanged | Note::Setting => {
                if matches!(n, Note::Setting) {
                    self.motion.set(crate::sys::animations_enabled());
                    if !self.motion.get() {
                        self.fx.borrow_mut().clear();
                    }
                }
                self.st.borrow_mut().dirty = true;
                self.sync(env);
                self.refresh_preview();
                true
            }
            Note::Event(Event::Icon { key, pixels }) => {
                self.icons.borrow_mut().insert(key.clone(), pixels.clone());
                self.hues.borrow_mut().remove(key);
                if env.cfg.opt::<Opts>(Kind::Apps.id()).sort == AppSort::Color {
                    self.st.borrow_mut().dirty = true;
                    self.sync(env);
                }
                true
            }
            // Icons animate often; only a change in who has one affects the list.
            Note::Event(Event::Data { kind: Kind::Tray, .. }) => {
                let changed = tray_owners() != self.st.borrow().tray;
                if changed {
                    self.st.borrow_mut().dirty = true;
                    self.sync(env);
                    self.refresh_preview();
                }
                changed
            }
            Note::Event(Event::Data { kind: Kind::Apps, data }) => {
                if let Some(f) = data.downcast_ref::<jumplist::Fetched>() {
                    jumplist::store(f);
                } else if let Some(AppHotkey(slot)) = data.downcast_ref::<AppHotkey>() {
                    // One dock answers the shortcut: the primary one.
                    if !env.multi || env.primary {
                        self.sync(env);
                        let st = self.st.borrow();
                        if let Some(c) = st.cells.get(*slot) {
                            let hopped = !c.running() && self.hop(&c.id, env);
                            primary_action(c, st.fg);
                            return hopped;
                        }
                    }
                }
                false
            }
            Note::Tick => {
                if self.hover_since.get().is_some_and(|t| t.elapsed().as_millis() as u32 + 20 >= PREVIEW_MS) {
                    self.hover_since.set(None);
                    self.open_preview(env);
                }
                false
            }
            _ => false,
        }
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        if !env.cfg.opt::<Opts>(Kind::Apps.id()).hover_preview {
            return None;
        }
        let t = self.hover_since.get()?;
        Some(PREVIEW_MS.saturating_sub(t.elapsed().as_millis() as u32).max(16))
    }

    fn animating(&self) -> bool {
        self.mag.borrow().moving() || self.fx.borrow().moving()
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let label = match hotkeys::active() {
            Some(c) => format!("Shortcuts: {}", c.label()),
            None => "Shortcuts unavailable (keys taken)".to_string(),
        };
        let o = env.cfg.opt::<Opts>(Kind::Apps.id());
        vec![
            MenuItem::new(M_INFO_SHORTCUTS, label, false),
            MenuItem::separator(),
            MenuItem::new(10, "Indicator: Dot", o.indicator == IndicatorStyle::Dot),
            MenuItem::new(11, "Indicator: Pill", o.indicator == IndicatorStyle::Pill),
            MenuItem::new(12, "Indicator: Glow", o.indicator == IndicatorStyle::Glow),
            MenuItem::new(13, "Indicator: None", o.indicator == IndicatorStyle::None),
        ]
    }

    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        let mut o = env.cfg.opt::<Opts>(Kind::Apps.id());
        o.indicator = match id {
            10 => IndicatorStyle::Dot,
            11 => IndicatorStyle::Pill,
            12 => IndicatorStyle::Glow,
            13 => IndicatorStyle::None,
            _ => return false,
        };
        app::update_config(move |c| c.set_opt(Kind::Apps.id(), &o));
        true
    }

    fn hover_pill(&self) -> bool {
        false
    }
}

/// Informational widget-menu entry naming the active shortcut chord (picking it does nothing).
const M_INFO_SHORTCUTS: u32 = 1;

fn store_flag() -> bool {
    crate::store::load::<bool>(MARKER)
}

// ---- context menu -------------------------------------------------------------------------

const M_NEW: u32 = 1;
const M_ADMIN: u32 = 2;
const M_PIN: u32 = 3;
const M_UNPIN: u32 = 4;
const M_CLOSE: u32 = 5;
const M_END_PROCESS: u32 = 6;
const M_START: u32 = 7;
const M_FOLDER: u32 = 8;
const M_COPY_PATH: u32 = 9;
const M_BAR_PIN: u32 = 10;
const M_BAR_UNPIN: u32 = 11;
const M_PROPERTIES: u32 = 14;
const M_MINIMIZE: u32 = 15;
const M_MAXIMIZE: u32 = 16;
const M_RESTORE: u32 = 17;
/// Recent items use ids from here up.
const M_RECENT: u32 = 100;

/// Everything the app context menu needs, captured before `app::defer`.
struct MenuData {
    file: String,
    args: String,
    pinned: Option<Pin>,
    new_pin: Pin,
    /// The app for the Command Bar's pins.
    bar_app: Option<AppRef>,
    wins: Vec<isize>,
    recent: Vec<jumplist::Item>,
}

impl MenuData {
    /// The file a folder, path or properties entry is about, when there is a real one.
    fn real_file(&self) -> Option<&str> {
        let f = self.file.as_str();
        (!f.is_empty() && !f.starts_with("shell:")).then_some(f)
    }
}

/// Opens a recent item with the app: packaged apps through the item's default handler,
/// others by passing the path as the app's argument.
fn open_recent(file: &str, path: &str) {
    if file.is_empty() || file.starts_with("shell:") {
        launch::launch(path, "", false);
    } else {
        launch::launch(file, &drop::quote_args(&[path.to_string()]), false);
    }
}

fn show_menu(m: MenuData, name: &str, screen: (i32, i32)) {
    let mut menu = menu::Context::new();
    menu.header(name);
    if !m.recent.is_empty() {
        menu.header("Recent");
        for (i, item) in m.recent.iter().enumerate() {
            menu.item(M_RECENT + i as u32, "description", jumplist::label(&item.name, 60));
        }
        menu.sep();
    }
    menu.item(M_NEW, "open_in_new", "New window");
    menu.item(M_ADMIN, "admin_panel_settings", "Run as administrator");
    menu.sep();
    if m.pinned.is_some() {
        menu.item(M_UNPIN, "keep_off", "Unpin from dock");
    } else {
        menu.item(M_PIN, "keep", "Pin to dock");
    }
    menu.item(M_START, "push_pin", "Pin to Start");
    match &m.bar_app {
        Some(a) if app_pins::is_pinned(a) => menu.item(M_BAR_UNPIN, "keep_off", "Unpin from Command Bar"),
        Some(_) => menu.item(M_BAR_PIN, "search", "Pin to Command Bar"),
        None => {}
    }
    if m.real_file().is_some() {
        menu.sep();
        menu.item(M_FOLDER, "folder_open", "Open file location");
        menu.item(M_COPY_PATH, "content_copy", "Copy path");
        menu.item(M_PROPERTIES, "info", "Properties");
    }
    if !m.wins.is_empty() {
        menu.sep();
        menu.item(M_MINIMIZE, "minimize", if m.wins.len() > 1 { "Minimize all" } else { "Minimize" });
        menu.item(M_MAXIMIZE, "crop_square", if m.wins.len() > 1 { "Maximize all" } else { "Maximize" });
        menu.item(M_RESTORE, "filter_none", if m.wins.len() > 1 { "Restore all" } else { "Restore" });
        menu.sep();
    }
    menu.customize_widget(Kind::Apps);
    menu.customize_dock();
    if !m.wins.is_empty() {
        menu.danger(M_END_PROCESS, "power_settings_new", "End process");
        menu.danger(M_CLOSE, "close", if m.wins.len() > 1 { "Close all windows" } else { "Close window" });
    }
    menu.open(screen, move |cmd| run_menu(m, cmd));
}

fn run_menu(m: MenuData, cmd: u32) {
    match cmd {
        M_NEW => launch::launch(&m.file, &m.args, false),
        M_ADMIN => launch::launch(&m.file, &m.args, true),
        M_PIN => {
            let new_pin = m.new_pin;
            app::update_config(move |cfg| {
                if !cfg.pins.iter().any(|p| pin_matches(p, &new_pin.aumid, &new_pin.path)) {
                    cfg.pins.push(new_pin);
                }
            })
        }
        M_UNPIN => {
            if let Some(p) = m.pinned {
                app::update_config(move |cfg| cfg.pins.retain(|x| *x != p));
            }
        }
        M_BAR_PIN => {
            if let Some(a) = &m.bar_app {
                app_pins::pin(a);
            }
        }
        M_BAR_UNPIN => {
            if let Some(a) = &m.bar_app {
                app_pins::unpin(a);
            }
        }
        M_START => launch::shell_verb(&m.file, "pintostartscreen"),
        M_FOLDER => launch::show_in_folder(m.real_file().unwrap_or_default()),
        M_COPY_PATH => {
            if let Some(f) = m.real_file() {
                super::ui::copy_text(f);
            }
        }
        M_PROPERTIES => {
            if let Some(f) = m.real_file() {
                launch::shell_verb(f, "properties");
            }
        }
        M_MINIMIZE => m.wins.into_iter().for_each(launch::minimize),
        M_MAXIMIZE => m.wins.into_iter().for_each(launch::maximize),
        M_RESTORE => m.wins.into_iter().for_each(launch::restore),
        M_CLOSE => m.wins.into_iter().for_each(launch::close),
        M_END_PROCESS => launch::end_process(&m.wins),
        c if c >= M_RECENT => {
            if let Some(item) = m.recent.get((c - M_RECENT) as usize) {
                open_recent(&m.file, &item.path);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(h: isize, aumid: &str, exe: &str, title: &str) -> WinInfo {
        WinInfo { hwnd: h, title: title.into(), aumid: aumid.into(), exe: exe.into(), minimized: false }
    }
    fn pin(path: &str, aumid: &str, name: &str) -> Pin {
        Pin { path: path.into(), args: String::new(), aumid: aumid.into(), name: name.into() }
    }

    #[test]
    fn tray_icon_matches_its_app_but_not_what_a_launcher_installs() {
        assert!(tray_stands_for("c:\\apps\\discord\\discord.exe", "C:\\Apps\\Discord\\Discord.exe"));
        assert!(tray_stands_for(
            "x:\\riot games\\riot client\\riotclientservices.exe",
            "X:\\Riot Games\\Riot Client\\RiotClientElectron\\Riot Client.exe"
        ));
        assert!(!tray_stands_for("c:\\steam\\steam.exe", "C:\\Steam\\steamapps\\common\\Portal\\portal.exe"));
        // Same names in unrelated folders.
        assert!(!tray_stands_for("c:\\one\\riotclientservices.exe", "C:\\two\\Riot Client.exe"));
        assert!(!tray_stands_for("", ""));
    }

    #[test]
    fn tucked_tray_apps_leave_the_list() {
        let all = [
            win(1, "", "C:\\tray.exe", "tucked"),
            win(2, "", "C:\\open.exe", "in tray, one window open"),
            win(3, "", "C:\\open.exe", "in tray, one window minimized"),
            win(4, "", "C:\\plain.exe", "minimized, no tray icon"),
            win(5, "", "C:\\pinned.exe", "pinned"),
            win(6, "", "C:\\flash.exe", "flashing"),
        ];
        let owners: Vec<String> = ["tray", "open", "pinned", "flash"].iter().map(|n| format!("c:\\{n}.exe")).collect();
        let pins = [pin("C:\\pinned.exe", "", "Pinned")];
        let mut wins = all.to_vec();
        drop_tucked(&mut wins, &pins, &[6], &owners, |h| h != 2);
        assert_eq!(wins.iter().map(|w| w.hwnd).collect::<Vec<_>>(), [2, 3, 4, 5, 6]);
        // Without tray information nothing is hidden.
        let mut wins = all.to_vec();
        drop_tucked(&mut wins, &pins, &[], &[], |_| true);
        assert_eq!(wins.len(), all.len());
    }

    #[test]
    fn pinned_first_then_running_in_order() {
        let pins = [pin("C:\\a.exe", "", "A"), pin("C:\\b.exe", "", "B")];
        let wins = [win(1, "", "C:\\C.exe", "c"), win(2, "", "C:\\B.exe", "b1"), win(3, "", "c:\\c.exe", "c2")];
        let cells = build_cells(&pins, &wins, 2, &[]);
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[0].name, "A");
        assert!(!cells[0].running());
        assert_eq!(cells[1].wins, vec![2]);
        assert!(cells[1].active && !cells[1].flashing);
        assert_eq!(cells[2].wins, vec![1, 3]);
    }

    #[test]
    fn pin_matches_by_aumid_and_flash() {
        let pins = [pin("", "Pkg!App", "P")];
        let wins = [win(5, "pkg!app", "C:\\Frame.exe", "t")];
        let cells = build_cells(&pins, &wins, 9, &[5]);
        assert_eq!(cells.len(), 1);
        assert!(cells[0].flashing && !cells[0].active);
        assert_eq!(cells[0].src.as_deref(), Some("shell:AppsFolder\\Pkg!App"));
    }

    #[test]
    fn sizing() {
        let idle = |n: usize, max: f32| fit_widths(&vec![40.0; n], &vec![false; n], 40.0, max);
        assert_eq!(idle(3, 200.0), vec![40.0; 3]);
        assert!(idle(0, 10.0).is_empty());
        assert!(idle(10, 350.0).iter().all(|w| (w - 35.0).abs() < 1e-4));
        let w = idle(10, 150.0);
        assert!(w[..5].iter().all(|w| (w - 30.0).abs() < 1e-4) && w[5..].iter().all(|w| *w == 0.0));
    }

    #[test]
    fn running_apps_are_never_left_out_for_lack_of_room() {
        // Idle cells make way for the running one at the end.
        let mut running = [false; 10];
        running[9] = true;
        let w = fit_widths(&[40.0; 10], &running, 40.0, 150.0);
        assert!(w[9] > 0.0 && w.iter().filter(|w| **w > 0.0).count() == 5);
        // Running apps alone overflow: all stay, narrower.
        let w = fit_widths(&[40.0; 10], &[true; 10], 40.0, 150.0);
        assert!(w.iter().all(|w| (w - 15.0).abs() < 1e-4));
    }

    #[test]
    fn cycling() {
        let w = [10, 20, 30];
        assert_eq!(cycle(&w, 10, 1), Some(20));
        assert_eq!(cycle(&w, 30, 1), Some(10));
        assert_eq!(cycle(&w, 10, -1), Some(30));
        assert_eq!(cycle(&w, 99, 1), Some(10));
        assert_eq!(cycle(&w, 99, -1), Some(30));
        assert_eq!(cycle(&[], 1, 1), None);
    }

    #[test]
    fn magnify_curve() {
        assert!((mag_amp_scaled(48.0, 24.0, 1.0, false) - 0.45).abs() < 1e-6);
        assert!((mag_amp_scaled(36.0, 26.0, 1.0, false) - (30.0 / 26.0 - 1.0)).abs() < 1e-6);
        assert_eq!(mag_amp_scaled(30.0, 26.0, 1.0, false), 0.0);
        assert!(mag_amp_scaled(30.0, 26.0, 1.0, true) > 0.5);
        assert!((mag_target(2, 2.5, 0.45, MAG_SIGMA) - 1.45).abs() < 1e-6);
        assert!(mag_target(1, 2.5, 0.45, MAG_SIGMA) < 1.45 && mag_target(1, 2.5, 0.45, MAG_SIGMA) > mag_target(0, 2.5, 0.45, MAG_SIGMA));
        assert!(mag_target(9, 2.5, 0.45, MAG_SIGMA) < 1.001);
    }

    #[test]
    fn magnify_smooth_release_and_idle_cleanup() {
        let mut m = Magnify::default();
        m.use_flags(crate::config::HoverFlags { magnify: true, wave: true, tilt: true, ..Default::default() });
        assert!(!m.moving());
        m.aim(4, 1.5, 0.45, MAG_SIGMA, MAG_RESPONSE);
        assert!(m.moving());
        // Tiny pointer jitter does not re-aim unnecessarily, and small steps still animate.
        for _ in 0..30 {
            m.step();
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        assert!(m.scale(1) > 1.2);
        assert!(m.wave_amount(1) > 0.2);
        // Releasing starts a smooth return to rest rather than snapping.
        assert!(m.release());
        assert!(m.scale(1) > 1.1);
        for _ in 0..60 {
            m.step();
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        assert!(!m.moving());
        assert_eq!(m.scale(1), 1.0);
        assert!(m.scale.is_empty() && m.wave.is_empty() && m.tilt.is_empty());
    }

    #[test]
    fn twin_pins_get_their_own_ids() {
        let p = pin("C:\\a.exe", "", "A");
        let cells = build_cells(&[p.clone(), p.clone(), p], &[], 0, &[]);
        let ids: HashSet<&str> = cells.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn drop_targets() {
        let p = pin("C:\\a.exe", "", "A");
        let c = build_cells(&[p], &[win(4, "", "C:\\a.exe", "t")], 4, &[]).remove(0);
        let t = drop_target(&c, 4, (0, 0, 10, 10));
        assert_eq!((t.win, t.exe.as_str()), (4, "C:\\a.exe"));
        let uwp = build_cells(&[pin("", "Pkg!App", "P")], &[], 0, &[]).remove(0);
        assert!(drop_target(&uwp, 0, (0, 0, 1, 1)).exe.is_empty());
    }

    #[test]
    fn stems_and_sources() {
        assert_eq!(file_stem("C:\\x\\chrome.exe"), "chrome");
        assert_eq!(icon_source("C:\\a.exe", "", ""), Some("C:\\a.exe".into()));
        assert_eq!(icon_source("", "", "C:\\b.exe"), Some("C:\\b.exe".into()));
        assert_eq!(icon_source("", "", ""), None);
    }

    #[test]
    fn opts_defaults_and_serde() {
        let d = Opts::default();
        assert_eq!(d.indicator, IndicatorStyle::Dot);
        assert_eq!(d.labels, LabelMode::Never);
        assert!(d.group_windows);
        assert_eq!(d.middle_click, MiddleAction::NewInstance);
        assert!(d.wheel_cycle);
        assert!(d.hover_preview);

        let custom = Opts {
            indicator: IndicatorStyle::Glow,
            labels: LabelMode::Active,
            group_windows: false,
            middle_click: MiddleAction::CloseWindow,
            wheel_cycle: false,
            hover_preview: false,
            ..Opts::default()
        };
        let json = serde_json::to_string(&custom).unwrap();
        let back: Opts = serde_json::from_str(&json).unwrap();
        assert_eq!(back, custom);

        let partial: Opts = serde_json::from_str("{}").unwrap();
        assert_eq!(partial, d);
    }

    #[test]
    fn ungrouped_windows_split_cells() {
        let pins = [pin("C:\\a.exe", "", "A")];
        let wins = [win(1, "", "C:\\a.exe", "A1"), win(2, "", "C:\\a.exe", "A2")];
        let grouped = build_cells_with(&pins, &wins, 1, &[], true);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].wins, vec![1, 2]);

        let ungrouped = build_cells_with(&pins, &wins, 1, &[], false);
        assert_eq!(ungrouped.len(), 2);
        assert_eq!(ungrouped[0].wins, vec![1]);
        assert_eq!(ungrouped[1].wins, vec![2]);
    }

    #[test]
    fn unpinned_drag_reorders_without_moving_pinned_apps() {
        let pins = [pin("C:\\p1.exe", "", "P1"), pin("C:\\p2.exe", "", "P2")];
        let wins = [
            win(1, "", "C:\\u1.exe", "U1"),
            win(2, "", "C:\\u2.exe", "U2"),
            win(3, "", "C:\\u3.exe", "U3"),
        ];
        let mut cells = build_cells_with(&pins, &wins, 1, &[], false);
        let mut order = Vec::new();
        apply_order(&mut cells, &mut order);
        assert_eq!(pinned_count(&cells), 2);
        assert_eq!(cells.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["P1", "P2", "U1", "U2", "U3"]);

        // Dragging into the pinned region cannot move a pinned app or place an unpinned cell before pinned apps.
        assert!(!move_unpinned_cell(&mut cells, &mut order, 0, 2));
        assert!(!move_unpinned_cell(&mut cells, &mut order, 2, 1));
        assert!(move_unpinned_cell(&mut cells, &mut order, 4, 2));
        assert_eq!(cells.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["P1", "P2", "U3", "U1", "U2"]);

        // Rebuilding after another window opens preserves the custom order for existing unpinned windows.
        let wins2 = [
            win(1, "", "C:\\u1.exe", "U1"),
            win(2, "", "C:\\u2.exe", "U2"),
            win(3, "", "C:\\u3.exe", "U3"),
            win(4, "", "C:\\u4.exe", "U4"),
        ];
        let mut rebuilt = build_cells_with(&pins, &wins2, 1, &[], false);
        apply_order(&mut rebuilt, &mut order);
        assert_eq!(rebuilt.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["P1", "P2", "U3", "U1", "U2", "U4"]);

        // Drag target clamps to unpinned range even if the pointer moves over pinned cells.
        let widths = [40.0; 6];
        assert_eq!(drag_target_index(4, 2, &widths, 0.0, 10.0), 2);
        assert_eq!(drag_target_index(2, 2, &widths, 0.0, 230.0), 5);
    }

    #[test]
    fn app_sorting_orders_by_name_color_running_and_recent() {
        let pins = vec![
            Pin { name: "Zed".into(), path: "C:\\zed.exe".into(), ..Default::default() },
        ];
        let wins = [
            win(1, "", "C:\\alpha.exe", "Alpha"),
            win(2, "", "C:\\beta.exe", "Beta"),
        ];
        let mut cells = build_cells_with(&pins, &wins, 2, &[], false);
        let mut icons: HashMap<String, Option<Pixels>> = HashMap::new();
        icons.insert(cells[0].key.clone(), Some(Pixels::solid(4, 4, [255, 0, 0, 255]))); // blue
        icons.insert(cells[1].key.clone(), Some(Pixels::solid(4, 4, [0, 0, 255, 255]))); // red
        icons.insert(cells[2].key.clone(), Some(Pixels::solid(4, 4, [0, 255, 0, 255]))); // green

        let mut by_name = cells.clone();
        apply_sort(&mut by_name, AppSort::Name, false, &icons, &HashMap::new());
        assert_eq!(by_name.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Alpha", "Beta", "Zed"]);

        let mut by_name_pinned = cells.clone();
        apply_sort(&mut by_name_pinned, AppSort::Name, true, &icons, &HashMap::new());
        assert_eq!(by_name_pinned.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Zed", "Alpha", "Beta"]);

        let mut by_running = cells.clone();
        apply_sort(&mut by_running, AppSort::RunningFirst, false, &icons, &HashMap::new());
        assert_eq!(by_running.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Alpha", "Beta", "Zed"]);

        let mut by_color = cells.clone();
        apply_sort(&mut by_color, AppSort::Color, false, &icons, &HashMap::new());
        // Hue: Red (Alpha, 0 deg) < Green (Beta, 120 deg) < Blue (Zed, 240 deg)
        assert_eq!(by_color.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Alpha", "Beta", "Zed"]);

        let mut recent_map = HashMap::new();
        recent_map.insert(cells[1].id.clone(), 5);
        apply_sort(&mut cells, AppSort::Recent, false, &icons, &recent_map);
        // Beta is active (fg == 2), Alpha has seq 5, Zed has 0.
        assert_eq!(cells.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Beta", "Alpha", "Zed"]);
    }

    #[test]
    fn the_window_count_follows_its_rules() {
        let mut o = CountOpts::default();
        assert_eq!(o.label(1), None);
        assert_eq!(o.label(3).as_deref(), Some("3"));
        assert_eq!(o.label(12).as_deref(), Some("9+"));
        o.show = CountShow::Always;
        assert_eq!(o.label(1).as_deref(), Some("1"));
        o.cap = 99;
        assert_eq!(o.label(100).as_deref(), Some("99+"));
        assert_eq!(o.label(40).as_deref(), Some("40"));
        o.show = CountShow::Off;
        assert_eq!(o.label(5), None);
        let old: Opts = serde_json::from_str(r#"{"indicator":"pill"}"#).unwrap();
        assert_eq!(old.count, CountOpts::default());
    }

    #[test]
    fn the_count_stays_in_its_cell_and_leaves_the_top_right_to_unread_badges() {
        let cr = Rect::new(0.0, 0.0, 44.0, 48.0);
        let icon = Rect::new(8.0, 8.0, 28.0, 28.0);
        for corner in [CountCorner::TopRight, CountCorner::TopLeft, CountCorner::BottomRight, CountCorner::BottomLeft] {
            let r = count_rect(corner, icon, cr, cr.right(), 20.0, 13.0, false);
            assert!(r.x >= cr.x && r.right() <= cr.right() && r.y >= cr.y && r.bottom() <= cr.bottom(), "{corner:?} {r:?}");
        }
        let free = count_rect(CountCorner::TopRight, icon, cr, cr.right(), 14.0, 13.0, false);
        let taken = count_rect(CountCorner::TopRight, icon, cr, cr.right(), 14.0, 13.0, true);
        assert!(taken.y > free.y);
        let tl = count_rect(CountCorner::TopLeft, icon, cr, cr.right(), 14.0, 13.0, true);
        assert!(tl.y <= free.y);
    }

    #[test]
    fn highlight_rect_scales_with_dock_size_and_tracks_minimized() {
        let (small_r, small_rad) = highlight_rect(Rect::new(0.0, 0.0, 32.0, 34.0));
        let (large_r, large_rad) = highlight_rect(Rect::new(0.0, 0.0, 68.0, 72.0));
        assert!(small_r.w > 0.0 && small_r.h > 0.0);
        assert!(large_r.w > small_r.w && large_r.h > small_r.h);
        assert!(large_rad > small_rad);

        let mut w1 = win(1, "", "C:\\a.exe", "A");
        w1.minimized = true;
        let mut w2 = win(2, "", "C:\\b.exe", "B");
        w2.minimized = false;
        let cells = build_cells_with(&[], &[w1, w2], 0, &[], true);
        assert!(cells[0].minimized);
        assert!(!cells[1].minimized);
    }
}
