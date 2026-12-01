//! Todos: a small local task list (`store/todos.json`). The bar shows a checklist icon with a
//! progress ring or "done/total"; the panel adds, checks, deletes and clears tasks.

use std::cell::RefCell;
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use super::{icon_cell, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::app;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_RETURN, VK_TAB};

pub(crate) const FILE: &str = "todos.json";
const MAX_TASKS: usize = 500;
const VISIBLE_ROWS: usize = 7;
const PANEL_W: f32 = 320.0;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Todo {
    pub id: u64,
    pub text: String,
    pub done: bool,
    /// Unix seconds.
    pub created: i64,
}

/// Widget options for Todos.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Opts {
    pub ring: bool,
    pub show_badge: bool,
    pub hide_completed: bool,
    #[serde(default)]
    pub show_next_task: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self { ring: false, show_badge: true, hide_completed: false, show_next_task: false }
    }
}

// ---- list operations (pure) ---------------------------------------------------------------

/// Adds a task at the top. Returns false for blank text or a full list.
pub fn add(list: &mut Vec<Todo>, text: &str, now: i64) -> bool {
    let text = text.trim();
    if text.is_empty() || list.len() >= MAX_TASKS {
        return false;
    }
    let id = list.iter().map(|t| t.id).max().unwrap_or(0) + 1;
    list.insert(0, Todo { id, text: text.to_string(), done: false, created: now });
    true
}

pub fn toggle(list: &mut [Todo], id: u64) -> bool {
    match list.iter_mut().find(|t| t.id == id) {
        Some(t) => {
            t.done = !t.done;
            true
        }
        None => false,
    }
}

pub fn remove(list: &mut Vec<Todo>, id: u64) -> bool {
    let n = list.len();
    list.retain(|t| t.id != id);
    list.len() != n
}

/// Removes finished tasks; returns how many went.
pub fn clear_done(list: &mut Vec<Todo>) -> usize {
    let n = list.len();
    list.retain(|t| !t.done);
    n - list.len()
}

/// (done, total).
pub fn progress(list: &[Todo]) -> (usize, usize) {
    (list.iter().filter(|t| t.done).count(), list.len())
}

type Shared = Rc<RefCell<Vec<Todo>>>;

pub(crate) fn save(list: &[Todo]) {
    crate::store::save(FILE, &list);
}

// ---- widget -------------------------------------------------------------------------------

pub fn create(_kind: Kind) -> Box<dyn Widget> {
    Box::new(Todos { items: Rc::new(RefCell::new(Vec::new())) })
}

struct Todos {
    items: Shared,
}

fn label(done: usize, total: usize) -> String {
    format!("{done}/{total}")
}

impl Todos {
    fn extra(&self, env: &Env) -> f32 {
        let opts = env.cfg.opt::<Opts>(Kind::Todos.id());
        if !opts.show_badge {
            return 0.0;
        }
        let (d, t) = progress(&self.items.borrow());
        if t == 0 {
            0.0
        } else if opts.ring {
            22.0
        } else {
            env.measure(&label(d, t), crate::render::text::Font::Text, 12.0, 600) + 6.0
        }
    }
}

impl Widget for Todos {
    fn kind(&self) -> Kind {
        Kind::Todos
    }

    fn attach(&mut self, _env: &Env) {
        *self.items.borrow_mut() = crate::store::load::<Vec<Todo>>(FILE);
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        let opts = env.cfg.opt::<Opts>(Kind::Todos.id());
        if opts.show_next_task && max >= 110.0 {
            let items = self.items.borrow();
            if let Some(next) = items.iter().find(|t| !t.done) {
                let tw = env.measure(&next.text, crate::render::text::Font::Text, 12.0, 500).min(180.0);
                return (16.0 + env.icon + 6.0 + tw).min(max);
            }
        }
        let extra = self.extra(env);
        if extra == 0.0 { icon_cell(env) } else { (16.0 + env.icon + extra).max(icon_cell(env)) }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let opts = env.cfg.opt::<Opts>(Kind::Todos.id());
        if opts.show_next_task && r.w >= 110.0 {
            let items = self.items.borrow();
            if let Some(next) = items.iter().find(|item| !item.done) {
                let x0 = r.x + 8.0;
                cv.icon("checklist", x0 + env.icon / 2.0, r.cy(), env.icon, t.text, false);
                let tx = x0 + env.icon + 6.0;
                cv.text(&next.text, Rect::new(tx, r.y, (r.right() - tx - 8.0).max(0.0), r.h), 12.0, 500, t.text, Align::Leading);
                return;
            }
        }
        let (d, total) = progress(&self.items.borrow());
        let extra = self.extra(env);
        let content = env.icon + extra;
        let x0 = r.cx() - content / 2.0;
        cv.icon("checklist", x0 + env.icon / 2.0, r.cy(), env.icon, t.text, false);
        if total == 0 || !opts.show_badge {
            return;
        }
        let x = x0 + env.icon + 6.0;
        if opts.ring {
            cv.stroke_circle(x + 6.0, r.cy(), 6.0, t.surface3, 2.0);
            cv.arc(x + 6.0, r.cy(), 6.0, 0.0, d as f32 / total as f32, if d == total { t.ok } else { t.accent }, 2.0);
        } else {
            let tr = Rect::new(x - 2.0, r.y, extra, r.h);
            cv.text(&label(d, total), tr, 12.0, 600, if d == total { t.ok } else { t.text2 }, Align::Leading);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        *self.items.borrow_mut() = crate::store::load::<Vec<Todo>>(FILE);
        panel::open(Kind::Todos, Box::new(TodoPanel::new(self.items.clone())));
        false
    }

    /// Another part of SuiDock (the Command Bar) changed the file: `post_data(Kind::Todos, ())`.
    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        if let Note::Event(Event::Data { kind: Kind::Todos, .. }) = n {
            *self.items.borrow_mut() = crate::store::load::<Vec<Todo>>(FILE);
            return true;
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let (d, t) = progress(&self.items.borrow());
        Some(if t == 0 { "Todos".into() } else { format!("Todos: {d} of {t} done") })
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o = env.cfg.opt::<Opts>(Kind::Todos.id());
        vec![MenuItem::new(3, "Hide completed tasks", o.hide_completed)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == 3 {
            app::update_config(|c| {
                let mut o: Opts = c.opt(Kind::Todos.id());
                o.hide_completed = !o.hide_completed;
                c.set_opt(Kind::Todos.id(), &o);
            });
        }
        false
    }
}

// ---- panel --------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Row(usize),
    Delete(usize),
    Clear,
}

struct Lay {
    title: Rect,
    field: Rect,
    list: Rect,
    clear: Option<Rect>,
}

struct TodoPanel {
    items: Shared,
    field: ui::TextField,
    scroll: ui::Scroll,
    hover: Option<Hit>,
}

impl TodoPanel {
    fn new(items: Shared) -> Self {
        TodoPanel { items, field: ui::TextField::new(false), scroll: ui::Scroll::default(), hover: None }
    }

    fn visible_indices(&self, env: &Env) -> Vec<usize> {
        let hide = env.cfg.opt::<Opts>(Kind::Todos.id()).hide_completed;
        self.items
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, t)| !hide || !t.done)
            .map(|(i, _)| i)
            .collect()
    }

    fn view_h(&self, env: &Env) -> f32 {
        let n = self.visible_indices(env).len();
        (n.clamp(1, VISIBLE_ROWS)) as f32 * ui::ROW
    }

    fn has_done(&self) -> bool {
        self.items.borrow().iter().any(|t| t.done)
    }

    fn lay(&self, r: Rect, env: &Env) -> Lay {
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        let mut y = r.y + ui::PAD;
        let title = Rect::new(x, y, w, 22.0);
        y += 30.0;
        let field = Rect::new(x, y, w, 34.0);
        y += 42.0;
        let list = Rect::new(x - 6.0, y, w + 12.0, self.view_h(env));
        y += list.h;
        let clear = self.has_done().then(|| Rect::new(x, y + 8.0, w, 30.0));
        Lay { title, field, list, clear }
    }

    fn row_rect(&self, l: &Lay, i: usize) -> Rect {
        Rect::new(l.list.x, l.list.y + i as f32 * ui::ROW - self.scroll.offset, l.list.w, ui::ROW)
    }

    fn hit(&self, l: &Lay, at: Pt, vis_len: usize) -> Option<Hit> {
        if l.clear.is_some_and(|c| c.contains(at)) {
            return Some(Hit::Clear);
        }
        if !l.list.contains(at) {
            return None;
        }
        let i = ((at.y - l.list.y + self.scroll.offset) / ui::ROW).floor();
        if i < 0.0 || i as usize >= vis_len {
            return None;
        }
        let i = i as usize;
        Some(if del_rect(self.row_rect(l, i)).contains(at) { Hit::Delete(i) } else { Hit::Row(i) })
    }

    fn submit(&mut self) -> bool {
        let added = add(&mut self.items.borrow_mut(), &self.field.text, chrono::Local::now().timestamp());
        if added {
            self.field.set("");
            self.scroll.reset();
            self.changed();
        }
        added
    }

    fn changed(&self) {
        save(&self.items.borrow());
        app::redraw();
    }
}

fn del_rect(row: Rect) -> Rect {
    Rect::new(row.right() - 32.0, row.cy() - 13.0, 26.0, 26.0)
}

impl Panel for TodoPanel {
    fn size(&self, env: &Env) -> (f32, f32) {
        let clear = if self.has_done() { 38.0 } else { 0.0 };
        (PANEL_W, ui::PAD + 30.0 + 42.0 + self.view_h(env) + clear + ui::PAD)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let l = self.lay(r, env);
        let vis = self.visible_indices(env);
        let items = self.items.borrow();
        let (d, t) = progress(&items);
        ui::title(cv, l.title, "Todos", env);
        if t > 0 {
            cv.text(&label(d, t), l.title, ui::SMALL, 500, env.t.text3, Align::Trailing);
        }
        self.field.draw(cv, l.field, "Add a task", true, env);
        if vis.is_empty() {
            cv.text("Nothing to do", l.list, ui::BODY, 400, env.t.text3, Align::Center);
        }
        cv.clip(l.list);
        for (i, &item_idx) in vis.iter().enumerate() {
            let todo = &items[item_idx];
            let row = self.row_rect(&l, i);
            if row.bottom() < l.list.y || row.y > l.list.bottom() {
                continue;
            }
            let hovered = matches!(self.hover, Some(Hit::Row(j) | Hit::Delete(j)) if j == i);
            ui::hover_fill(cv, row, hovered, env);
            ui::checkbox(cv, Rect::new(row.x + 8.0, row.cy() - 12.0, 24.0, 24.0), todo.done, env);
            let tw = row.w - 44.0 - if hovered { 30.0 } else { 6.0 };
            let color = if todo.done { env.t.text3 } else { env.t.text };
            cv.text(&todo.text, Rect::new(row.x + 40.0, row.y, tw.max(0.0), row.h), ui::BODY, 400, color, Align::Leading);
            if hovered {
                ui::icon_button(cv, del_rect(row), "close", false, self.hover == Some(Hit::Delete(i)), env);
            }
        }
        cv.unclip();
        if let Some(c) = l.clear {
            ui::button(cv, c, "Clear completed", Some("delete_sweep"), false, self.hover == Some(Hit::Clear), env);
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> Reply {
        let l = self.lay(r, env);
        let vis_len = self.visible_indices(env).len();
        let next = at.and_then(|p| self.hit(&l, p, vis_len));
        let changed = next != self.hover;
        self.hover = next;
        Reply::redraw(changed)
    }

    fn press(&mut self, at: Pt, r: Rect, env: &Env) -> Reply {
        let l = self.lay(r, env);
        let n = self.visible_indices(env).len() as f32 * ui::ROW;
        Reply::redraw(self.scroll.press(at, l.list, None, n))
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
        if btn != Btn::Left {
            return Reply::None;
        }
        if self.scroll.take_dragged() {
            return Reply::None;
        }
        let l = self.lay(r, env);
        let vis = self.visible_indices(env);
        let done = match self.hit(&l, at, vis.len()) {
            Some(Hit::Row(i)) => {
                let id = vis.get(i).and_then(|&idx| self.items.borrow().get(idx).map(|t| t.id));
                id.is_some_and(|id| toggle(&mut self.items.borrow_mut(), id))
            }
            Some(Hit::Delete(i)) => {
                let id = vis.get(i).and_then(|&idx| self.items.borrow().get(idx).map(|t| t.id));
                id.is_some_and(|id| remove(&mut self.items.borrow_mut(), id))
            }
            Some(Hit::Clear) => clear_done(&mut self.items.borrow_mut()) > 0,
            None => false,
        };
        if done {
            self.hover = None;
            let (n, view) = (self.visible_indices(env).len() as f32 * ui::ROW, self.view_h(env));
            self.scroll.clamp(n, view);
            self.changed();
        }
        Reply::redraw(done)
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, env: &Env) -> Reply {
        let n = self.visible_indices(env).len() as f32 * ui::ROW;
        Reply::redraw(self.scroll.wheel(delta, n, self.view_h(env)))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        if vk == VK_RETURN.0 {
            return Reply::redraw(self.submit());
        }
        if vk == VK_TAB.0 {
            return Reply::None;
        }
        Reply::redraw(self.field.key(vk, mods))
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        Reply::redraw(self.field.char(c))
    }

    fn notify(&mut self, _n: &Note, _env: &Env) -> Reply {
        Reply::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_toggle_remove_clear() {
        let mut l = Vec::new();
        assert!(!add(&mut l, "   ", 1));
        assert!(add(&mut l, " first ", 1));
        assert!(add(&mut l, "second", 2));
        assert_eq!(l[0].text, "second");
        assert_eq!(l[0].id, 2);
        assert!(toggle(&mut l, 1));
        assert!(!toggle(&mut l, 99));
        assert_eq!(progress(&l), (1, 2));
        assert_eq!(clear_done(&mut l), 1);
        assert_eq!(l.len(), 1);
        assert!(remove(&mut l, 2));
        assert!(!remove(&mut l, 2));
        assert_eq!(progress(&l), (0, 0));
    }

    #[test]
    fn ids_stay_unique_after_removal() {
        let mut l = Vec::new();
        add(&mut l, "a", 1);
        add(&mut l, "b", 1);
        remove(&mut l, 1);
        add(&mut l, "c", 1);
        assert_eq!(l.iter().map(|t| t.id).collect::<Vec<_>>(), vec![3, 2]);
    }

    #[test]
    fn json_round_trip() {
        let mut l = Vec::new();
        add(&mut l, "naïve \"quoted\" task", 42);
        toggle(&mut l, 1);
        let s = serde_json::to_string(&l).unwrap();
        let back: Vec<Todo> = serde_json::from_str(&s).unwrap();
        assert_eq!(back, l);
        assert!(s.contains("\"done\":true"));
    }

    #[test]
    fn caps_the_list() {
        let mut l = Vec::new();
        for i in 0..MAX_TASKS + 5 {
            add(&mut l, &format!("t{i}"), 0);
        }
        assert_eq!(l.len(), MAX_TASKS);
    }

    #[test]
    fn opts_defaults_and_serde() {
        let def = Opts::default();
        assert!(!def.ring && def.show_badge && !def.hide_completed);

        let partial: Opts = serde_json::from_str(r#"{"ring":true}"#).unwrap();
        assert!(partial.ring && partial.show_badge && !partial.hide_completed);

        let custom = Opts { ring: true, show_badge: false, hide_completed: true, show_next_task: true };
        let back: Opts = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }

    #[test]
    fn next_task_falls_back_when_crowded() {
        let mut cfg = crate::config::Config::default();
        cfg.set_opt(Kind::Todos.id(), &Opts { show_next_task: true, ..Opts::default() });
        let env = Env {
            t: &crate::theme::DARK,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: windows::Win32::Foundation::HWND(std::ptr::null_mut()),
            scale: 1.0,
            bar: 52.0,
            icon: 24.0,
            edge: crate::config::Edge::Bottom,
            monitor: windows::Win32::Foundation::RECT::default(),
            window: windows::Win32::Foundation::RECT::default(),
            primary: true,
            multi: false,
            dock: None,
        };
        let mut list = Vec::new();
        add(&mut list, "Ship P5 wide layout tests", 1);
        let w = Todos { items: Rc::new(RefCell::new(list)) };
        assert!(w.width(&env, 300.0) > 110.0);
        assert!(w.width(&env, 80.0) < 90.0);
    }
}
