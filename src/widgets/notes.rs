//! Notes: plain-text markdown files in `%APPDATA%\SuiDock\notes\*.md`. The bar shows the first
//! line of the newest note; the panel has a note list, a multi-line editor and delete.
//! Note text is never logged. The folder is listed on a worker; a single note is small enough
//! to read and write on the UI thread.

use std::cell::RefCell;
use std::io::Read;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::{icon_cell, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::dock::panel::{self, Panel, Reply};
use crate::events::{self, Event};
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::{app, theme};

const MAX_BAR_W: f32 = 160.0;
const SAVE_AFTER_MS: u32 = 1500;
const PANEL: (f32, f32) = (360.0, 320.0);
const LIST_W: f32 = 104.0;

/// Widget options for Notes.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Opts {
    pub icon_only: bool,
    pub show_badge: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self { icon_only: false, show_badge: true }
    }
}

/// One note on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Meta {
    /// File name without `.md`.
    pub name: String,
    /// Modified time, Unix seconds.
    pub modified: i64,
    pub title: String,
}

/// Worker result: the notes folder was listed.
struct Loaded(Vec<Meta>);

// ---- pure helpers -------------------------------------------------------------------------

/// First non-blank line without markdown heading/list markers, at most 60 characters.
pub fn title_of(text: &str) -> String {
    let strip = |l: &str| l.trim_start_matches(['#', '>', '-', '*', ' ']).trim().to_string();
    let line = text.lines().map(strip).find(|l| !l.is_empty()).unwrap_or_default();
    let t: String = line.chars().take(60).collect();
    if t.is_empty() { "Untitled".into() } else { t }
}

pub fn sort_newest(v: &mut [Meta]) {
    v.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| b.name.cmp(&a.name)));
}

/// File stem for a note created at `now`; `taken` names are skipped with a suffix.
pub fn new_name(now: chrono::DateTime<chrono::Local>, taken: &[Meta]) -> String {
    let base = now.format("%Y%m%d-%H%M%S").to_string();
    let mut name = base.clone();
    let mut n = 2;
    while taken.iter().any(|m| m.name == name) {
        name = format!("{base}-{n}");
        n += 1;
    }
    name
}

/// Fits `s` into `max` DIPs with an ellipsis, using `width` to measure.
pub fn fit_text(s: &str, max: f32, width: impl Fn(&str) -> f32) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let cand: String = chars[..mid].iter().collect::<String>() + "…";
        if width(&cand) <= max { lo = mid } else { hi = mid - 1 }
    }
    chars[..lo].iter().collect::<String>() + "…"
}

// ---- disk ---------------------------------------------------------------------------------

fn dir() -> PathBuf {
    crate::config::data_dir().join("notes")
}

fn path_of(name: &str) -> PathBuf {
    dir().join(format!("{name}.md"))
}

fn secs(t: std::io::Result<std::time::SystemTime>) -> i64 {
    t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Lists the folder (worker). Titles come from the first 2 KB of each file.
pub(crate) fn list_notes() -> Vec<Meta> {
    let Ok(rd) = std::fs::read_dir(dir()) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| !x.eq_ignore_ascii_case("md")) {
            continue;
        }
        let Some(name) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        let mut head = Vec::new();
        if let Ok(f) = std::fs::File::open(&p) {
            let _ = f.take(2048).read_to_end(&mut head);
        }
        let modified = secs(e.metadata().and_then(|m| m.modified()));
        out.push(Meta { name, modified, title: title_of(&String::from_utf8_lossy(&head)) });
    }
    sort_newest(&mut out);
    out
}

pub(crate) fn spawn_list() {
    let _ = std::thread::Builder::new().name("suidock-notes".into()).spawn(|| events::post_data(Kind::Notes, Loaded(list_notes())));
}

/// None when the file cannot be read as text. That is not an empty note: writing over it
/// would lose what is in it.
fn read_note(path: &std::path::Path) -> Option<String> {
    let text = crate::config::read_patiently(path).map_err(|e| e.to_string()).and_then(|b| String::from_utf8(b).map_err(|_| "not UTF-8 text".into()));
    text.map_err(|e| crate::log(&format!("a note could not be read: {e}"))).ok()
}

pub(crate) fn write_note(name: &str, text: &str) -> bool {
    let _ = std::fs::create_dir_all(dir());
    let (dst, tmp) = (path_of(name), dir().join(format!("{name}.tmp")));
    if std::fs::write(&tmp, text).is_err() {
        return false;
    }
    if std::fs::rename(&tmp, &dst).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return std::fs::write(&dst, text).is_ok();
    }
    true
}

// ---- shared state -------------------------------------------------------------------------

#[derive(Default)]
struct State {
    list: Vec<Meta>,
}

type Shared = Rc<RefCell<State>>;

impl State {
    /// Records a saved note: updates its title/time and moves it to the front.
    fn saved(&mut self, name: &str, text: &str) {
        let meta = Meta { name: name.into(), modified: chrono::Local::now().timestamp(), title: title_of(text) };
        self.list.retain(|m| m.name != name);
        self.list.insert(0, meta);
    }
}

// ---- widget -------------------------------------------------------------------------------

pub fn create(_kind: Kind) -> Box<dyn Widget> {
    Box::new(Notes { st: Rc::new(RefCell::new(State::default())) })
}

struct Notes {
    st: Shared,
}

impl Notes {
    fn bar_text(&self, env: &Env) -> Option<String> {
        if env.cfg.opt::<Opts>(Kind::Notes.id()).icon_only {
            return None;
        }
        let st = self.st.borrow();
        let title = &st.list.first()?.title;
        Some(fit_text(title, MAX_BAR_W, |s| env.measure(s, Font::Text, 12.5, 500)))
    }
}

impl Widget for Notes {
    fn kind(&self) -> Kind {
        Kind::Notes
    }

    fn attach(&mut self, _env: &Env) {
        spawn_list();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        match self.bar_text(env) {
            Some(t) => (env.icon + env.measure(&t, Font::Text, 12.5, 500) + 22.0).max(icon_cell(env)),
            None => icon_cell(env),
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let opts = env.cfg.opt::<Opts>(Kind::Notes.id());
        let count = self.st.borrow().list.len();
        let draw_badge = |cv: &mut Canvas, bx: f32| {
            if opts.show_badge && count > 0 {
                let by = r.cy() - env.icon * 0.32;
                cv.fill_circle(bx, by, 6.5, t.accent);
                cv.text(&count.to_string(), Rect::new(bx - 7.0, by - 7.0, 14.0, 14.0), 9.0, 700, t.on_accent, Align::Center);
            }
        };
        match self.bar_text(env) {
            None => {
                cv.icon("sticky_note_2", r.cx(), r.cy(), env.icon, t.icon(), false);
                draw_badge(cv, r.cx() + env.icon * 0.32);
            }
            Some(text) => {
                cv.icon("sticky_note_2", r.x + 8.0 + env.icon / 2.0, r.cy(), env.icon, t.icon(), false);
                draw_badge(cv, r.x + 8.0 + env.icon * 0.82);
                let x = r.x + 8.0 + env.icon + 6.0;
                cv.text(&text, Rect::new(x, r.y, (r.right() - x - 6.0).max(0.0), r.h), 12.5, 500, t.text2, Align::Leading);
            }
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left {
            spawn_list();
            panel::open(Kind::Notes, Box::new(NotePanel::new(self.st.clone())));
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        Some("Notes".into())
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        if let Note::Event(Event::Data { kind: Kind::Notes, data }) = n {
            if let Some(Loaded(l)) = data.downcast_ref::<Loaded>() {
                self.st.borrow_mut().list = l.clone();
                return true;
            }
        }
        false
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o = env.cfg.opt::<Opts>(Kind::Notes.id());
        vec![MenuItem::new(1, "Icon only", o.icon_only)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == 1 {
            app::update_config(|c| {
                let mut o: Opts = c.opt(Kind::Notes.id());
                o.icon_only = !o.icon_only;
                c.set_opt(Kind::Notes.id(), &o);
            });
        }
        false
    }
}

// ---- panel --------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    New,
    Item(usize),
    Delete,
}

struct NotePanel {
    st: Shared,
    /// File stem of the open note (None until the first save of a fresh one).
    current: Option<String>,
    field: ui::TextField,
    dirty: bool,
    /// The last save failed; the text is only in the editor.
    unsaved: bool,
    /// The open note could not be read, so it must not be written either.
    unreadable: bool,
    since: Option<Instant>,
    scroll: ui::Scroll,
    hover: Option<Hit>,
    /// The newest note is selected once the folder listing arrives.
    want_first: bool,
}

struct Lay {
    new: Rect,
    list: Rect,
    editor: Rect,
    delete: Rect,
    status: Rect,
}

const ITEM_H: f32 = 30.0;

impl NotePanel {
    fn new(st: Shared) -> Self {
        let mut p = NotePanel {
            st,
            current: None,
            field: ui::TextField::new(true),
            dirty: false,
            unsaved: false,
            unreadable: false,
            since: None,
            scroll: ui::Scroll::default(),
            hover: None,
            want_first: true,
        };
        p.select_first();
        p
    }

    fn select_first(&mut self) {
        let first = self.st.borrow().list.first().map(|m| m.name.clone());
        if let Some(name) = first {
            self.want_first = false;
            self.open_note(&name);
        }
    }

    fn open_note(&mut self, name: &str) {
        if !self.save() {
            return;
        }
        let text = read_note(&path_of(name));
        self.unreadable = text.is_none();
        self.field.set(&text.unwrap_or_default());
        self.current = Some(name.to_string());
        self.dirty = false;
    }

    /// Writes the editor text when it changed. An empty fresh note is never created. False
    /// when it could not be written: the text must stay in the editor then.
    fn save(&mut self) -> bool {
        if !self.dirty {
            return true;
        }
        let name = match &self.current {
            Some(n) => n.clone(),
            None if self.field.text.trim().is_empty() => {
                self.settled(true);
                return true;
            }
            None => new_name(chrono::Local::now(), &self.st.borrow().list),
        };
        let ok = write_note(&name, &self.field.text);
        self.settled(ok);
        if ok {
            self.st.borrow_mut().saved(&name, &self.field.text);
            self.current = Some(name);
            app::redraw();
        }
        ok
    }

    /// After a save: done with, or to be tried again in a moment.
    fn settled(&mut self, saved: bool) {
        self.dirty = !saved;
        self.unsaved = !saved;
        self.since = (!saved).then(Instant::now);
    }

    fn new_note(&mut self) {
        if self.save() {
            self.start_blank();
        }
    }

    fn start_blank(&mut self) {
        self.current = None;
        self.field.set("");
        self.unreadable = false;
        self.settled(true);
    }

    /// Below the editor: what became of the text.
    fn status(&self) -> (&'static str, bool) {
        if self.unreadable {
            ("Can't read this note", true)
        } else if self.unsaved {
            ("Couldn't save, trying again", true)
        } else if self.dirty {
            ("Editing…", false)
        } else if self.current.is_some() {
            ("Saved", false)
        } else {
            ("", false)
        }
    }

    fn lay(&self, r: Rect) -> Lay {
        let inner = r.inset(ui::PAD, ui::PAD);
        let new = Rect::new(inner.x, inner.y, LIST_W, 30.0);
        let list = Rect::new(inner.x, inner.y + 36.0, LIST_W, inner.h - 36.0);
        let ex = inner.x + LIST_W + 12.0;
        let ew = inner.right() - ex;
        let editor = Rect::new(ex, inner.y, ew, inner.h - 36.0);
        let delete = Rect::new(inner.right() - 30.0, inner.bottom() - 30.0, 30.0, 30.0);
        let status = Rect::new(ex, inner.bottom() - 30.0, ew - 36.0, 30.0);
        Lay { new, list, editor, delete, status }
    }

    fn item_rect(&self, l: &Lay, i: usize) -> Rect {
        Rect::new(l.list.x, l.list.y + i as f32 * ITEM_H - self.scroll.offset, l.list.w, ITEM_H)
    }

    fn hit(&self, l: &Lay, at: Pt) -> Option<Hit> {
        if l.new.contains(at) {
            return Some(Hit::New);
        }
        if l.delete.contains(at) {
            return Some(Hit::Delete);
        }
        if l.list.contains(at) {
            let i = ((at.y - l.list.y + self.scroll.offset) / ITEM_H).floor();
            if i >= 0.0 && (i as usize) < self.st.borrow().list.len() {
                return Some(Hit::Item(i as usize));
            }
        }
        None
    }

    /// Opens a themed confirmation dialog; the note panel closes while the modal is shown.
    fn ask_delete(&mut self) {
        if !self.save() {
            return;
        }
        let Some(name) = self.current.clone() else {
            self.new_note();
            return;
        };
        let st = self.st.clone();
        ui::confirm_dialog(
            "Delete note",
            "Delete this note? This cannot be undone.",
            "delete_outline",
            "Delete",
            true,
            move || {
                match std::fs::remove_file(path_of(&name)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        crate::log(&format!("a note could not be deleted: {e}"));
                        ui::alert_dialog("Delete note", "This note could not be deleted. Another app may have it open.", "warning");
                    }
                    _ => {
                        st.borrow_mut().list.retain(|m| m.name != name);
                        app::redraw();
                    }
                }
            },
        );
        self.start_blank();
    }
}

impl Panel for NotePanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        PANEL
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let l = self.lay(r);
        ui::button(cv, l.new, "New note", Some("add"), true, self.hover == Some(Hit::New), env);
        let st = self.st.borrow();
        cv.clip(l.list);
        for (i, m) in st.list.iter().enumerate() {
            let row = self.item_rect(&l, i);
            if row.bottom() < l.list.y || row.y > l.list.bottom() {
                continue;
            }
            let on = self.current.as_deref() == Some(m.name.as_str());
            if on {
                cv.fill_rrect(row, theme::RADIUS_SM, t.accent_soft);
            } else {
                ui::hover_fill(cv, row, self.hover == Some(Hit::Item(i)), env);
            }
            let title = if on && self.dirty { title_of(&self.field.text) } else { m.title.clone() };
            cv.text(&title, Rect::new(row.x + 8.0, row.y, row.w - 12.0, row.h), 12.0, if on { 600 } else { 400 }, t.text, Align::Leading);
        }
        cv.unclip();
        if st.list.is_empty() && self.current.is_none() {
            cv.text("No notes yet", l.list, ui::SMALL, 400, t.text3, Align::Center);
        }
        cv.fill_rect(Rect::new(l.new.right() + 6.0, l.new.y, 1.0, l.list.bottom() - l.new.y), t.line);
        let hint = if self.unreadable { "Open it in another app" } else { "Write something…" };
        self.field.draw(cv, l.editor, hint, !self.unreadable, env);
        let (status, bad) = self.status();
        cv.text(status, l.status, ui::SMALL, 400, if bad { t.danger } else { t.text3 }, Align::Leading);
        ui::icon_button(cv, l.delete, "delete", false, self.hover == Some(Hit::Delete), env);
        if self.hover == Some(Hit::Delete) {
            ui::tip(cv, l.delete, "Delete note", r, env);
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let l = self.lay(r);
        let next = at.and_then(|p| self.hit(&l, p));
        let changed = next != self.hover;
        self.hover = next;
        Reply::redraw(changed)
    }

    fn press(&mut self, at: Pt, r: Rect, _env: &Env) -> Reply {
        let l = self.lay(r);
        let content = self.st.borrow().list.len() as f32 * ITEM_H;
        Reply::redraw(self.scroll.press(at, l.list, None, content))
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

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        if self.scroll.take_dragged() {
            return Reply::None;
        }
        let l = self.lay(r);
        match self.hit(&l, at) {
            Some(Hit::New) => {
                self.new_note();
                Reply::Redraw
            }
            Some(Hit::Item(i)) => {
                let name = self.st.borrow().list.get(i).map(|m| m.name.clone());
                if let Some(n) = name {
                    self.open_note(&n);
                }
                Reply::Redraw
            }
            Some(Hit::Delete) => {
                self.ask_delete();
                Reply::Redraw
            }
            None => Reply::None,
        }
    }

    fn wheel(&mut self, delta: f32, at: Pt, r: Rect, _env: &Env) -> Reply {
        let l = self.lay(r);
        if !l.list.contains(at) {
            return Reply::None;
        }
        let content = self.st.borrow().list.len() as f32 * ITEM_H;
        Reply::redraw(self.scroll.wheel(delta, content, l.list.h))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        if !self.unreadable && self.field.key(vk, mods) {
            self.mark_dirty();
            return Reply::Redraw;
        }
        Reply::None
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        if !self.unreadable && self.field.char(c) {
            self.mark_dirty();
            return Reply::Redraw;
        }
        Reply::None
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        match n {
            Note::Event(Event::Data { kind: Kind::Notes, data }) => {
                if let Some(Loaded(l)) = data.downcast_ref::<Loaded>() {
                    self.st.borrow_mut().list = l.clone();
                    if self.want_first && self.current.is_none() && !self.dirty {
                        self.select_first();
                    }
                    return Reply::Redraw;
                }
                Reply::None
            }
            Note::Tick => {
                if self.dirty && self.since.is_some_and(|s| s.elapsed().as_millis() as u32 >= SAVE_AFTER_MS) {
                    self.save();
                    return Reply::Redraw;
                }
                Reply::None
            }
            _ => Reply::None,
        }
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        self.dirty.then_some(SAVE_AFTER_MS / 2)
    }

    fn closed(&mut self, _env: &Env) {
        if !self.save() {
            // The last place this text is in.
            let text = self.field.text.clone();
            app::defer(move || rescue(text));
        }
    }
}

/// Hands over the text of a note that could not be saved, asking again until it is copied.
fn rescue(text: String) {
    if ui::copy_text(&text) {
        ui::alert_dialog("Notes", "Your note could not be saved, so its text was copied to the clipboard. Paste it somewhere safe.", "warning");
    } else {
        ui::confirm_dialog("Notes", "Your note could not be saved, and another app is using the clipboard. Copy the text now, or it is lost.", "warning", "Copy text", false, move || {
            app::defer(move || rescue(text))
        });
    }
}

impl NotePanel {
    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.since = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn meta(name: &str, modified: i64) -> Meta {
        Meta { name: name.into(), modified, title: String::new() }
    }

    #[test]
    fn titles() {
        assert_eq!(title_of("# Shopping list\n- milk"), "Shopping list");
        assert_eq!(title_of("\n\n  - [ ] first item\nsecond"), "[ ] first item");
        assert_eq!(title_of(""), "Untitled");
        assert_eq!(title_of("###  \n  \nreal"), "real");
        assert_eq!(title_of(&"x".repeat(100)).chars().count(), 60);
    }

    #[test]
    fn newest_first_ordering() {
        let mut v = vec![meta("a", 1), meta("c", 9), meta("b", 9)];
        sort_newest(&mut v);
        assert_eq!(v.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["c", "b", "a"]);
    }

    #[test]
    fn unique_names() {
        let now = chrono::Local.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        assert_eq!(new_name(now, &[]), "20260102-030405");
        assert_eq!(new_name(now, &[meta("20260102-030405", 0)]), "20260102-030405-2");
        assert_eq!(new_name(now, &[meta("20260102-030405", 0), meta("20260102-030405-2", 0)]), "20260102-030405-3");
    }

    #[test]
    fn truncation() {
        let w = |s: &str| s.chars().count() as f32 * 10.0;
        assert_eq!(fit_text("short", 100.0, w), "short");
        let t = fit_text("a very long title indeed", 100.0, w);
        assert!(t.ends_with('…') && w(&t) <= 100.0);
        assert_eq!(fit_text("abc", 5.0, w), "…");
    }

    #[test]
    fn a_note_that_is_not_text_is_not_taken_for_an_empty_one() {
        let file = std::env::temp_dir().join(format!("suidock-note-{}.md", std::process::id()));
        std::fs::write(&file, [0xFF, 0xFE, b'a']).unwrap();
        assert_eq!(read_note(&file), None);
        std::fs::write(&file, "hé").unwrap();
        assert_eq!(read_note(&file).as_deref(), Some("hé"));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read_note(&file), None);
    }

    #[test]
    fn an_unreadable_note_takes_no_typing_and_a_failed_save_keeps_the_text() {
        let mut p = NotePanel::new(Rc::new(RefCell::new(State::default())));
        assert_eq!(p.status(), ("", false));
        p.field.set("kept");
        p.settled(false);
        assert!(p.dirty && p.since.is_some() && p.status().1);
        assert_eq!(p.field.text, "kept");
        p.unreadable = true;
        assert!(p.status().1);
    }

    #[test]
    fn saved_moves_to_front() {
        let mut s = State { list: vec![meta("a", 1), meta("b", 2)] };
        s.saved("b", "# Hello");
        assert_eq!(s.list[0].name, "b");
        assert_eq!(s.list[0].title, "Hello");
        s.saved("new", "x");
        assert_eq!(s.list.len(), 3);
        assert_eq!(s.list[0].name, "new");
    }

    #[test]
    fn opts_defaults_and_serde() {
        let def = Opts::default();
        assert!(!def.icon_only && def.show_badge);

        let partial: Opts = serde_json::from_str(r#"{"icon_only":true}"#).unwrap();
        assert!(partial.icon_only && partial.show_badge);

        let custom = Opts { icon_only: true, show_badge: false };
        let back: Opts = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }
}
