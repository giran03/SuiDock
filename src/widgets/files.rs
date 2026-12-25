//! File widgets: Downloads, Screenshots, Recent, Stack (any folder) and the Recycle Bin.
//! Folder I/O lives in `shell::folders`; listing, icons and watching run on workers. The bar
//! shows an icon with a badge of items newer than the last time the panel was opened. The
//! folder is watched only while its panel is open.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use chrono::TimeZone;
use serde::{Deserialize, Serialize};

use super::{icon_cell, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::dock::menu;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::image::Pixels;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::shell::folders::{self, BinInfo, Entry, Listed, Thumb, Watcher};
use crate::{app, sys};

const SCAN_EVERY: Duration = Duration::from_secs(45);
const BIN_EVERY: Duration = Duration::from_secs(30);
const PANEL_W: f32 = 344.0;
const COLS: usize = 3;
const CELL_H: f32 = 92.0;
const LIST_ROW: f32 = 40.0;

pub fn create(kind: Kind) -> Box<dyn Widget> {
    match kind {
        Kind::RecycleBin => Box::new(Bin { items: 0, bytes: 0, last: Instant::now() }),
        _ => Box::new(Files { kind, st: Rc::new(RefCell::new(Shared::default())), extra_st: Vec::new(), last: Instant::now() }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FileSort {
    #[default]
    Newest,
    Name,
    Size,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    /// Unix seconds of the last panel open.
    pub seen: i64,
    /// Stack only.
    pub folder: String,
    /// Additional folders shown as extra buttons on `Kind::Stack`.
    #[serde(default)]
    pub extra_folders: Vec<String>,
    pub sort: FileSort,
    pub max_items: usize,
    pub show_badge: bool,
    pub confirm_empty: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            seen: 0,
            folder: String::new(),
            extra_folders: Vec::new(),
            sort: FileSort::Newest,
            max_items: 15,
            show_badge: true,
            confirm_empty: true,
        }
    }
}

impl Opts {
    pub fn clamped_max(&self) -> usize {
        self.max_items.clamp(5, 30)
    }
}

/// Empties the Recycle Bin: after Windows' own confirmation, or at once without it.
pub fn empty_recycle_bin(confirm: bool) {
    app::defer(move || {
        if confirm {
            folders::empty_bin();
        } else {
            unsafe {
                let _ = windows::Win32::UI::Shell::SHEmptyRecycleBinW(
                    Some(crate::events::target()),
                    windows::core::PCWSTR::null(),
                    windows::Win32::UI::Shell::SHERB_NOCONFIRMATION,
                );
            }
            folders::query_bin_async();
        }
    });
}

pub fn effective_dir(kind: Kind, o: &Opts) -> Option<PathBuf> {
    match kind {
        Kind::Stack => (!o.folder.is_empty()).then(|| PathBuf::from(&o.folder)),
        Kind::Downloads if !o.folder.is_empty() => Some(PathBuf::from(&o.folder)),
        _ => folders::known_dir(kind),
    }
}

fn sort_and_limit(entries: &[Entry], o: &Opts) -> Vec<Entry> {
    let mut v = entries.to_vec();
    match o.sort {
        FileSort::Newest => v.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))),
        FileSort::Name => v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| b.modified.cmp(&a.modified))),
        FileSort::Size => v.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))),
    }
    v.truncate(o.clamped_max());
    v
}

/// User picked a folder for the Stack (posted from the dialog).
struct Picked(PathBuf);

#[derive(Default)]
struct Shared {
    dir: Option<PathBuf>,
    entries: Vec<Entry>,
    seen: i64,
    /// The folder was not there at the last look.
    missing: bool,
}

type St = Rc<RefCell<Shared>>;

fn icon_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Downloads => "download",
        Kind::Screenshots => "screenshot_monitor",
        Kind::Recent => "history",
        _ => "folder",
    }
}

fn is_media_file(path: &std::path::Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else { return false };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "tif" | "tiff" | "avif" | "heic" | "svg"
            | "mp4" | "mkv" | "webm" | "mov" | "avi" | "wmv" | "m4v"
            | "pdf"
    )
}

fn grid(kind: Kind) -> bool {
    matches!(kind, Kind::Stack | Kind::Screenshots)
}

fn when(ts: i64) -> String {
    chrono::Local.timestamp_opt(ts, 0).single().map(|d| d.format("%d %b %H:%M").to_string()).unwrap_or_default()
}

/// Largest rect of `w`x`h` aspect that fits `into`, centred.
fn fit(w: u32, h: u32, into: Rect) -> Rect {
    if w == 0 || h == 0 {
        return into;
    }
    let s = (into.w / w as f32).min(into.h / h as f32);
    let (fw, fh) = (w as f32 * s, h as f32 * s);
    Rect::new(into.cx() - fw / 2.0, into.cy() - fh / 2.0, fw, fh)
}

// ---- folder widgets -------------------------------------------------------------------

struct Files {
    kind: Kind,
    st: St,
    extra_st: Vec<St>,
    last: Instant,
}

impl Files {
    fn rescan(&mut self) {
        self.last = Instant::now();
        let dir = self.st.borrow().dir.clone();
        if let Some(d) = dir {
            folders::scan(self.kind, d);
        }
    }

    fn open_panel(&mut self, env: &Env) {
        let dir = self.st.borrow().dir.clone();
        let Some(dir) = dir else { return };
        let now = chrono::Local::now().timestamp();
        let seen_prev = std::mem::replace(&mut self.st.borrow_mut().seen, now);
        let o: Opts = env.cfg.opt(self.kind.id());
        folders::scan(self.kind, dir);
        panel::open(self.kind, Box::new(FilesPanel::new(self.kind, self.st.clone(), seen_prev, &o, false)));
    }

    fn extra_paths(&self, env: &Env) -> Vec<PathBuf> {
        if self.kind != Kind::Stack {
            return Vec::new();
        }
        let o: Opts = env.cfg.opt(Kind::Stack.id());
        o.extra_folders.into_iter().filter(|s| !s.trim().is_empty()).map(PathBuf::from).collect()
    }

    fn cell_at(at: Pt, r: Rect, env: &Env) -> usize {
        let cell = icon_cell(env).max(1.0);
        ((at.x - r.x) / cell).floor().max(0.0) as usize
    }
}

fn pick(kind: Kind) {
    app::defer(move || {
        if let Some(p) = folders::pick_folder() {
            crate::events::post_data(kind, Picked(p));
        }
    });
}

impl Widget for Files {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn attach(&mut self, env: &Env) {
        let o: Opts = env.cfg.opt(self.kind.id());
        let dir = effective_dir(self.kind, &o);
        {
            let mut s = self.st.borrow_mut();
            s.seen = if o.seen == 0 { chrono::Local::now().timestamp() } else { o.seen };
            s.dir = dir;
        }
        self.rescan();
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        let cell = icon_cell(env);
        let extras = self.extra_paths(env).len();
        let fit = ((max / cell).floor().max(1.0) as usize).min(1 + extras);
        fit as f32 * cell
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let cell = icon_cell(env);
        let c0 = Rect::new(r.x, r.y, cell.min(r.w), r.h);
        cv.icon(icon_name(self.kind), c0.cx(), c0.cy(), env.icon, t.icon(), false);
        let s = self.st.borrow();
        let n = folders::count_new(&s.entries, s.seen);
        if n > 0 {
            let (bx, by) = (c0.cx() + env.icon / 2.0, c0.cy() - env.icon / 2.0 + 1.0);
            cv.fill_circle(bx, by, 6.5, t.accent);
            let label = if n > 9 { "9+".to_string() } else { n.to_string() };
            cv.text(&label, Rect::new(bx - 8.0, by - 8.0, 16.0, 16.0), 8.5, 700, t.on_accent, Align::Center);
        }
        for (i, _) in self.extra_paths(env).iter().enumerate() {
            let x = r.x + (i + 1) as f32 * cell;
            if x + cell > r.right() + 0.5 {
                break;
            }
            cv.icon("folder", x + cell * 0.5, r.cy(), env.icon, t.icon_or(t.accent), false);
        }
    }

    fn hover_rect(&self, at: Pt, r: Rect, env: &Env) -> Option<Rect> {
        if self.kind != Kind::Stack {
            return Some(r);
        }
        let cell = icon_cell(env);
        let idx = Self::cell_at(at, r, env);
        let x = r.x + idx as f32 * cell;
        Some(if x + cell <= r.right() + 0.5 { Rect::new(x, r.y, cell, r.h) } else { r })
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let idx = if self.kind == Kind::Stack { Self::cell_at(at, r, env) } else { 0 };
        if idx > 0 {
            if let Some(dir) = self.extra_paths(env).into_iter().nth(idx - 1) {
                let st = self
                    .extra_st
                    .iter()
                    .find(|s| s.borrow().dir.as_ref() == Some(&dir))
                    .cloned()
                    .unwrap_or_else(|| {
                        let s = Rc::new(RefCell::new(Shared { dir: Some(dir.clone()), entries: Vec::new(), seen: 0, missing: false }));
                        self.extra_st.push(s.clone());
                        s
                    });
                let o: Opts = env.cfg.opt(self.kind.id());
                folders::scan(self.kind, dir);
                panel::open(self.kind, Box::new(FilesPanel::new(self.kind, st, 0, &o, true)));
                return true;
            }
        }
        if self.st.borrow().dir.is_none() {
            if self.kind == Kind::Stack {
                pick(self.kind);
            }
            return false;
        }
        self.open_panel(env);
        true
    }

    fn tooltip(&self, at: Pt, r: Rect, env: &Env) -> Option<String> {
        if self.kind == Kind::Stack {
            let idx = Self::cell_at(at, r, env);
            if idx > 0 {
                if let Some(dir) = self.extra_paths(env).into_iter().nth(idx - 1) {
                    let name = dir.file_name().and_then(|n| n.to_str()).filter(|s| !s.is_empty());
                    return Some(name.map(str::to_string).unwrap_or_else(|| dir.to_string_lossy().into_owned()));
                }
            }
        }
        let s = self.st.borrow();
        let n = folders::count_new(&s.entries, s.seen);
        Some(match (n, self.kind) {
            (0, Kind::Stack) if s.dir.is_none() => "Folder stack: click to choose a folder".to_string(),
            (0, k) => k.name().to_string(),
            (n, k) => format!("{}: {n} new", k.name()),
        })
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o: Opts = env.cfg.opt(self.kind.id());
        let mut m = Vec::new();
        if matches!(self.kind, Kind::Stack | Kind::Downloads) {
            m.push(MenuItem::new(1, "Choose folder…", false));
            if self.kind == Kind::Downloads && !o.folder.is_empty() {
                m.push(MenuItem::new(2, "Use default Downloads folder", false));
            }
            m.push(MenuItem::separator());
        }
        m.push(MenuItem::new(10, "Sort: Newest", o.sort == FileSort::Newest));
        m.push(MenuItem::new(11, "Sort: Name", o.sort == FileSort::Name));
        m.push(MenuItem::new(12, "Sort: Size", o.sort == FileSort::Size));
        m
    }

    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        if id == 1 && matches!(self.kind, Kind::Stack | Kind::Downloads) {
            pick(self.kind);
            return false;
        }
        if id == 2 && self.kind == Kind::Downloads {
            app::update_config(|c| {
                let mut o: Opts = c.opt(Kind::Downloads.id());
                o.folder.clear();
                c.set_opt(Kind::Downloads.id(), &o);
            });
            return false;
        }
        let mut o: Opts = env.cfg.opt(self.kind.id());
        match id {
            10 => o.sort = FileSort::Newest,
            11 => o.sort = FileSort::Name,
            12 => o.sort = FileSort::Size,
            _ => return false,
        }
        let kind = self.kind;
        app::update_config(move |c| c.set_opt(kind.id(), &o));
        false
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Setting => {
                let o: Opts = env.cfg.opt(self.kind.id());
                let keep = self.extra_paths(env);
                self.extra_st.retain(|s| s.borrow().dir.as_ref().is_some_and(|d| keep.contains(d)));
                let new_dir = effective_dir(self.kind, &o);
                let changed = {
                    let mut s = self.st.borrow_mut();
                    if s.dir != new_dir {
                        s.dir = new_dir;
                        s.entries.clear();
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    self.rescan();
                }
                changed
            }
            Note::Event(Event::Data { kind, data }) if *kind == self.kind => {
                if let Some(l) = data.downcast_ref::<Listed>() {
                    let mut hit = false;
                    {
                        let mut s = self.st.borrow_mut();
                        if s.dir.as_ref() == Some(&l.dir) {
                            s.entries = l.entries.clone();
                            s.missing = l.missing;
                            hit = true;
                        }
                    }
                    for est in &self.extra_st {
                        let mut s = est.borrow_mut();
                        if s.dir.as_ref() == Some(&l.dir) {
                            s.entries = l.entries.clone();
                            s.missing = l.missing;
                            hit = true;
                        }
                    }
                    if hit {
                        return true;
                    }
                } else if let Some(Picked(p)) = data.downcast_ref::<Picked>() {
                    let folder = p.to_string_lossy().into_owned();
                    let seen = {
                        let mut s = self.st.borrow_mut();
                        s.dir = Some(p.clone());
                        s.entries.clear();
                        s.seen = chrono::Local::now().timestamp();
                        s.seen
                    };
                    let kind = self.kind;
                    app::update_config(move |c| {
                        let mut o: Opts = c.opt(kind.id());
                        o.seen = seen;
                        o.folder = folder;
                        c.set_opt(kind.id(), &o);
                    });
                    self.rescan();
                    return true;
                }
                false
            }
            Note::Tick if self.last.elapsed() >= SCAN_EVERY => {
                self.rescan();
                false
            }
            _ => false,
        }
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(SCAN_EVERY.as_millis() as u32)
    }
}

fn save_opts(kind: Kind, st: &St) {
    let s = st.borrow();
    let seen = s.seen;
    let folder = if kind == Kind::Stack { s.dir.as_ref().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default() } else { String::new() };
    app::update_config(move |c| {
        let mut o: Opts = c.opt(kind.id());
        o.seen = seen;
        if kind == Kind::Stack {
            o.folder = folder;
        }
        c.set_opt(kind.id(), &o);
    });
}

// ---- panel ------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Item(usize),
    Open,
    Choose,
}

struct FilesPanel {
    kind: Kind,
    st: St,
    is_extra: bool,
    shown: Vec<Entry>,
    seen_prev: i64,
    images: HashMap<PathBuf, Pixels>,
    requested: HashSet<PathBuf>,
    scroll: ui::Scroll,
    hover: Option<Hit>,
    watcher: Option<Watcher>,
}

impl FilesPanel {
    fn new(kind: Kind, st: St, seen_prev: i64, opts: &Opts, is_extra: bool) -> Self {
        let dir = st.borrow().dir.clone();
        let watcher = dir.and_then(|d| {
            let wd = d.clone();
            Watcher::start(&d, move || folders::scan(kind, wd.clone()))
        });
        let shown = sort_and_limit(&st.borrow().entries, opts);
        let mut p = FilesPanel { kind, st, is_extra, shown, seen_prev, images: HashMap::new(), requested: HashSet::new(), scroll: ui::Scroll::default(), hover: None, watcher };
        p.request_images();
        p
    }

    fn request_images(&mut self) {
        let px = match self.kind {
            Kind::Screenshots | Kind::Stack => 96,
            _ => 64,
        };
        let items: Vec<(PathBuf, i64)> = self.shown.iter().map(|e| (e.path.clone(), e.modified)).collect();
        for (p, modified) in items {
            if self.requested.insert(p.clone()) {
                folders::request_image(self.kind, p, modified, px, true);
            }
        }
    }

    fn count(&self) -> usize {
        self.shown.len()
    }

    /// The user's own folder is gone. Windows makes the Screenshots folder when it needs it.
    fn missing(&self) -> bool {
        matches!(self.kind, Kind::Stack | Kind::Downloads) && self.shown.is_empty() && self.st.borrow().missing
    }

    /// Choosing sets the widget's main folder, so an extra one doesn't offer it.
    fn choose_btn(&self, area: Rect) -> Option<Rect> {
        (self.missing() && !self.is_extra).then(|| Rect::new(area.cx() - 80.0, area.bottom() - 40.0, 160.0, 32.0))
    }

    fn view_h(&self) -> f32 {
        if self.missing() {
            return CELL_H;
        }
        if grid(self.kind) {
            (self.count().div_ceil(COLS)).clamp(1, 3) as f32 * CELL_H
        } else {
            self.count().clamp(1, 8) as f32 * LIST_ROW
        }
    }

    fn content_h(&self) -> f32 {
        if grid(self.kind) { self.count().div_ceil(COLS) as f32 * CELL_H } else { self.count() as f32 * LIST_ROW }
    }

    fn area(&self, r: Rect) -> Rect {
        Rect::new(r.x + ui::PAD - 4.0, r.y + ui::PAD + 28.0, r.w - 2.0 * ui::PAD + 8.0, self.view_h())
    }

    fn open_btn(&self, r: Rect) -> Rect {
        Rect::new(r.right() - ui::PAD - 28.0, r.y + ui::PAD - 4.0, 28.0, 28.0)
    }

    fn item_rect(&self, area: Rect, i: usize) -> Rect {
        if grid(self.kind) {
            let cw = area.w / COLS as f32;
            Rect::new(area.x + (i % COLS) as f32 * cw, area.y + (i / COLS) as f32 * CELL_H - self.scroll.offset, cw, CELL_H)
        } else {
            Rect::new(area.x, area.y + i as f32 * LIST_ROW - self.scroll.offset, area.w, LIST_ROW)
        }
    }

    fn hit(&self, r: Rect, at: Pt) -> Option<Hit> {
        if self.open_btn(r).contains(at) {
            return Some(Hit::Open);
        }
        let a = self.area(r);
        if self.choose_btn(a).is_some_and(|b| b.contains(at)) {
            return Some(Hit::Choose);
        }
        if !a.contains(at) {
            return None;
        }
        let y = at.y - a.y + self.scroll.offset;
        let i = if grid(self.kind) {
            let col = ((at.x - a.x) / (a.w / COLS as f32)).floor() as usize;
            (y / CELL_H).floor() as usize * COLS + col.min(COLS - 1)
        } else {
            (y / LIST_ROW).floor() as usize
        };
        (i < self.count()).then_some(Hit::Item(i))
    }

    fn draw_image(&self, cv: &Canvas, e: &Entry, into: Rect, env: &Env) {
        match self.images.get(&e.path) {
            Some(px) => {
                let key = format!("fi:{}:{}", e.path.display(), e.modified);
                let radius = if self.kind == Kind::Screenshots || is_media_file(&e.path) { 4.0 } else { 0.0 };
                cv.image(&key, px, fit(px.w, px.h, into), radius);
            }
            None => cv.icon(if e.is_dir { "folder" } else { "draft" }, into.cx(), into.cy(), into.h.min(28.0), env.t.text3, false),
        }
    }
}

impl Panel for FilesPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (PANEL_W, ui::PAD + 28.0 + self.view_h() + ui::PAD)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let head = Rect::new(r.x + ui::PAD, r.y + ui::PAD, r.w - 2.0 * ui::PAD, 22.0);
        let name = match (self.kind, self.st.borrow().dir.as_ref().and_then(|d| d.file_name())) {
            (Kind::Stack, Some(n)) => n.to_string_lossy().into_owned(),
            (k, _) => k.name().to_string(),
        };
        ui::title(cv, Rect { w: head.w - 34.0, ..head }, &name, env);
        let area = self.area(r);
        if self.missing() {
            let line = Rect { h: if self.is_extra { area.h } else { 44.0 }, ..area };
            cv.text("This folder was moved, or its drive is not connected", line, ui::SMALL + 0.5, 400, t.text2, Align::Center);
            if let Some(b) = self.choose_btn(area) {
                ui::button(cv, b, "Choose folder", Some("folder_open"), true, self.hover == Some(Hit::Choose), env);
            }
        } else if self.shown.is_empty() {
            cv.text("Nothing here", area, ui::BODY, 400, t.text3, Align::Center);
        }
        cv.clip(area);
        for (i, e) in self.shown.iter().enumerate() {
            let cell = self.item_rect(area, i);
            if cell.bottom() < area.y || cell.y > area.bottom() {
                continue;
            }
            ui::hover_fill(cv, cell.inset(2.0, 2.0), self.hover == Some(Hit::Item(i)), env);
            let fresh = e.modified > self.seen_prev;
            if grid(self.kind) {
                self.draw_image(cv, e, Rect::new(cell.x + 8.0, cell.y + 6.0, cell.w - 16.0, 56.0), env);
                cv.text(&e.name, Rect::new(cell.x + 6.0, cell.y + 64.0, cell.w - 12.0, 20.0), 11.0, 400, t.text, Align::Center);
                if fresh {
                    cv.fill_circle(cell.x + 10.0, cell.y + 10.0, 3.5, t.accent);
                }
            } else {
                self.draw_image(cv, e, Rect::new(cell.x + 8.0, cell.cy() - 14.0, 28.0, 28.0), env);
                let detail = if e.is_dir { when(e.modified) } else { format!("{} · {}", folders::human_size(e.size), when(e.modified)) };
                let x = cell.x + 46.0;
                let w = cell.right() - x - 12.0;
                cv.text(&e.name, Rect::new(x, cell.y + 3.0, w, 20.0), ui::BODY, if fresh { 600 } else { 400 }, t.text, Align::Leading);
                cv.text(&detail, Rect::new(x, cell.y + 21.0, w, 16.0), ui::SMALL, 400, t.text3, Align::Leading);
            }
        }
        cv.unclip();
        let open = self.open_btn(r);
        ui::icon_button(cv, open, "folder_open", false, self.hover == Some(Hit::Open), env);
        if self.hover == Some(Hit::Open) {
            ui::tip(cv, open, "Open folder", r, env);
        }
        
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let next = at.and_then(|p| self.hit(r, p));
        let changed = next != self.hover;
        self.hover = next;
        Reply::redraw(changed)
    }

    fn press(&mut self, at: Pt, r: Rect, _env: &Env) -> Reply {
        let area = self.area(r);
        Reply::redraw(self.scroll.press(at, area, None, self.content_h()))
    }

    fn drag(&mut self, at: Pt, _r: Rect, _env: &Env) -> Reply {
        if !self.scroll.drag(at) {
            return Reply::None;
        }
        if self.scroll.is_dragging() {
            self.hover = None;
        }
        Reply::Redraw
    }

    fn release(&mut self, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        Reply::redraw(self.scroll.release())
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> Reply {
        if btn == Btn::Left && self.scroll.take_dragged() {
            return Reply::None;
        }
        let dir = self.st.borrow().dir.clone();
        match (self.hit(r, at), btn) {
            (Some(Hit::Choose), Btn::Left) => {
                pick(self.kind);
                Reply::Close
            }
            (Some(Hit::Open), Btn::Left) => {
                if let Some(d) = dir {
                    app::defer(move || sys::open_path(&d));
                }
                Reply::Close
            }
            (Some(Hit::Item(i)), Btn::Left) => {
                if let Some(e) = self.shown.get(i) {
                    let p = e.path.clone();
                    app::defer(move || sys::open_path(&p));
                }
                Reply::Close
            }
            (Some(Hit::Item(i)), Btn::Right) => {
                let Some(p) = self.shown.get(i).map(|e| e.path.clone()) else { return Reply::None };
                let screen = env.to_screen(at);
                let mut menu = menu::Context::new();
                menu.item(1, "open_in_new", "Open");
                menu.item(2, "folder_open", "Show in folder");
                menu.item(3, "content_paste", "Copy path");
                // The menu takes over the panel window, which closes this panel.
                menu.open(screen, move |cmd| match cmd {
                    1 => sys::open_path(&p),
                    2 => folders::show_in_folder(&p),
                    3 => {
                        ui::copy_text(&p.to_string_lossy());
                    }
                    _ => {}
                });
                Reply::None
            }
            _ => Reply::None,
        }
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        Reply::redraw(self.scroll.wheel(delta, self.content_h(), self.view_h()))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    fn notify(&mut self, n: &Note, env: &Env) -> Reply {
        let Note::Event(Event::Data { kind, data }) = n else { return Reply::None };
        if *kind != self.kind {
            return Reply::None;
        }
        if let Some(l) = data.downcast_ref::<Listed>() {
            let mut s = self.st.borrow_mut();
            if s.dir.as_ref() != Some(&l.dir) {
                return Reply::None;
            }
            s.entries = l.entries.clone();
            s.missing = l.missing;
            let o: Opts = env.cfg.opt(self.kind.id());
            self.shown = sort_and_limit(&s.entries, &o);
            drop(s);
            self.request_images();
            return Reply::Redraw;
        }
        if let Some(t) = data.downcast_ref::<Thumb>() {
            if let Some(px) = &t.pixels {
                self.images.insert(t.path.clone(), px.clone());
                return Reply::Redraw;
            }
        }
        Reply::None
    }

    fn closed(&mut self, _env: &Env) {
        self.watcher = None;
        folders::cancel_thumbs();
        self.images.clear();
        if !self.is_extra {
            save_opts(self.kind, &self.st);
        }
    }
}

// ---- Recycle Bin ----------------------------------------------------------------------

struct Bin {
    items: i64,
    bytes: i64,
    last: Instant,
}

impl Widget for Bin {
    fn kind(&self) -> Kind {
        Kind::RecycleBin
    }

    fn attach(&mut self, _env: &Env) {
        folders::query_bin_async();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        icon_cell(env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let o: Opts = env.cfg.opt(Kind::RecycleBin.id());
        let full = self.items > 0;
        cv.icon(if full { "delete_sweep" } else { "delete" }, r.cx(), r.cy(), env.icon, if full { env.t.icon() } else { env.t.icon2() }, false);
        if o.show_badge && self.items > 0 {
            let (bx, by) = (r.cx() + env.icon / 2.0, r.cy() - env.icon / 2.0 + 1.0);
            cv.fill_circle(bx, by, 6.5, env.t.accent);
            let label = if self.items > 9 { "9+".to_string() } else { self.items.to_string() };
            cv.text(&label, Rect::new(bx - 8.0, by - 8.0, 16.0, 16.0), 8.5, 700, env.t.on_accent, Align::Center);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left {
            app::defer(|| sys::open("shell:RecycleBinFolder"));
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        Some(if self.items > 0 { format!("Recycle Bin: {} items, {}", self.items, folders::human_size(self.bytes.max(0) as u64)) } else { "Recycle Bin: empty".into() })
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        if self.items > 0 { vec![MenuItem::new(1, "Empty Recycle Bin", false)] } else { Vec::new() }
    }

    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        if id == 1 {
            empty_recycle_bin(env.cfg.opt::<Opts>(Kind::RecycleBin.id()).confirm_empty);
        }
        false
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        match n {
            Note::Event(Event::Data { kind: Kind::RecycleBin, data }) => match data.downcast_ref::<BinInfo>() {
                Some(b) => {
                    let changed = b.items != self.items || b.bytes != self.bytes;
                    (self.items, self.bytes) = (b.items, b.bytes);
                    changed
                }
                None => false,
            },
            Note::Tick if self.last.elapsed() >= BIN_EVERY => {
                self.last = Instant::now();
                folders::query_bin_async();
                false
            }
            _ => false,
        }
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(BIN_EVERY.as_millis() as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_aspect() {
        let r = fit(200, 100, Rect::new(0.0, 0.0, 100.0, 100.0));
        assert_eq!((r.w, r.h), (100.0, 50.0));
        assert_eq!(r.y, 25.0);
        assert_eq!(fit(0, 0, Rect::new(1.0, 2.0, 3.0, 4.0)).w, 3.0);
    }

    #[test]
    fn opts_round_trip() {
        let def = Opts::default();
        assert_eq!(def.sort, FileSort::Newest);
        assert_eq!(def.max_items, 15);
        assert!(def.show_badge);
        assert!(def.confirm_empty);

        let o = Opts {
            seen: 5,
            folder: "C:\\x".into(),
            extra_folders: vec!["C:\\y".into()],
            sort: FileSort::Size,
            max_items: 50,
            show_badge: false,
            confirm_empty: false,
        };
        assert_eq!(o.clamped_max(), 30);
        assert_eq!(Opts { max_items: 1, ..Default::default() }.clamped_max(), 5);

        let v = serde_json::to_value(&o).unwrap();
        let b: Opts = serde_json::from_value(v).unwrap();
        assert_eq!(b, o);

        let partial: Opts = serde_json::from_str(r#"{"seen":9}"#).unwrap();
        assert_eq!(partial.seen, 9);
        assert_eq!(partial.max_items, 15);
        assert!(partial.show_badge);
        assert!(partial.confirm_empty);
    }

    #[test]
    fn sort_and_limit_orders_entries() {
        let entries = vec![
            Entry { path: PathBuf::from("b"), name: "b.txt".into(), size: 10, modified: 20, is_dir: false },
            Entry { path: PathBuf::from("a"), name: "a.txt".into(), size: 30, modified: 10, is_dir: false },
            Entry { path: PathBuf::from("c"), name: "c.txt".into(), size: 20, modified: 30, is_dir: false },
        ];
        let by_name = sort_and_limit(&entries, &Opts { sort: FileSort::Name, ..Default::default() });
        assert_eq!(by_name.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a.txt", "b.txt", "c.txt"]);
        let by_size = sort_and_limit(&entries, &Opts { sort: FileSort::Size, ..Default::default() });
        assert_eq!(by_size.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a.txt", "c.txt", "b.txt"]);
    }

    #[test]
    fn downloads_effective_dir_falls_back_to_default_and_respects_custom() {
        let def = Opts::default();
        assert_eq!(effective_dir(Kind::Downloads, &def), folders::known_dir(Kind::Downloads));
        assert_eq!(effective_dir(Kind::Stack, &def), None);

        let custom = Opts { folder: "D:\\CustomDownloads".into(), ..Default::default() };
        assert_eq!(effective_dir(Kind::Downloads, &custom), Some(PathBuf::from("D:\\CustomDownloads")));
        assert_eq!(effective_dir(Kind::Stack, &custom), Some(PathBuf::from("D:\\CustomDownloads")));
    }

    #[test]
    fn extra_folder_panel_tracks_is_extra_flag() {
        let st = Rc::new(RefCell::new(Shared { dir: None, entries: Vec::new(), seen: 0, missing: false }));
        let opts = Opts::default();
        let extra = FilesPanel::new(Kind::Stack, st.clone(), 0, &opts, true);
        assert!(extra.is_extra);
        let primary = FilesPanel::new(Kind::Stack, st, 0, &opts, false);
        assert!(!primary.is_extra);
    }
}
