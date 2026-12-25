//! Todos: a small local task list (`store/todos.json`). The bar shows a checklist icon with a
//! progress ring or "done/total"; the panel adds, checks, edits, deletes and clears tasks.
//! Tasks may have a due time, a priority and repeat: `model` holds the list and its rules,
//! `parse` reads quick entry and `remind` announces what is due.

pub(crate) mod model;
pub(crate) mod parse;
pub(crate) mod remind;

use chrono::{Days, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};

use self::model::{due_label, Due, Line, Priority, Repeat, Sort, Todo};
use self::parse::Skip;
use super::{icon_cell, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::app;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_BACK, VK_DELETE, VK_RETURN, VK_TAB};

/// `Kind::Todos.id()`, for code that has no widget at hand.
pub(crate) const KIND_ID: &str = "todos";
const VISIBLE_ROWS: usize = 7;
const PANEL_W: f32 = 320.0;
/// A row with a due time, priority or repeat under its text.
const ROW_META: f32 = 46.0;
const GROUP_H: f32 = 22.0;
const EDITOR_H: f32 = 212.0;
const CHIPS_H: f32 = 30.0;
/// Room for the list while a task's editor is open.
const OPEN_VIEW: f32 = ROW_META + EDITOR_H + 40.0;
/// Time stepper step; with Shift an hour.
const STEP_MIN: i64 = 15;

/// When a task with a time is announced.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Lead {
    #[default]
    AtTime,
    TenMinutes,
    Hour,
    Never,
}

impl Lead {
    pub const ALL: [Lead; 4] = [Lead::AtTime, Lead::TenMinutes, Lead::Hour, Lead::Never];
    pub fn minutes(self) -> Option<i64> {
        match self {
            Lead::AtTime => Some(0),
            Lead::TenMinutes => Some(10),
            Lead::Hour => Some(60),
            Lead::Never => None,
        }
    }
}

/// What the number on the dock counts.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Count {
    /// Done and total.
    #[default]
    Open,
    /// Due today and overdue.
    Due,
}

/// Widget options for Todos.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Opts {
    pub ring: bool,
    pub show_badge: bool,
    pub hide_completed: bool,
    pub show_next_task: bool,
    pub count: Count,
    pub sort: Sort,
    pub remind: Lead,
    /// Announce tasks with a day but no time, at 09:00.
    pub morning: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self { ring: false, show_badge: true, hide_completed: false, show_next_task: false, count: Count::Open, sort: Sort::MyOrder, remind: Lead::AtTime, morning: false }
    }
}

fn opts(env: &Env) -> Opts {
    env.cfg.opt::<Opts>(Kind::Todos.id())
}

fn lines(list: &[Todo], o: Opts, now: NaiveDateTime) -> Vec<Line> {
    model::view(list, o.sort, o.hide_completed, now)
}

/// The first open task in the order the list is shown.
fn first_open(list: &[Todo], o: Opts, now: NaiveDateTime) -> Option<&Todo> {
    lines(list, o, now).iter().find_map(|l| match l {
        Line::Task(i) => Some(&list[*i]).filter(|t| !t.done),
        Line::Group(_) => None,
    })
}

// ---- widget -------------------------------------------------------------------------------

pub fn create(_kind: Kind) -> Box<dyn Widget> {
    Box::new(Todos { day_first: parse::day_first() })
}

struct Todos {
    day_first: bool,
}

/// What stands beside the icon.
#[derive(Debug, PartialEq)]
enum Badge {
    None,
    Ring(usize, usize),
    Text { text: String, done: bool, late: bool },
}

fn label(done: usize, total: usize) -> String {
    format!("{done}/{total}")
}

fn badge(list: &[Todo], o: Opts, now: NaiveDateTime) -> Badge {
    let (done, total) = model::progress(list);
    if !o.show_badge || total == 0 {
        return Badge::None;
    }
    if o.count == Count::Due {
        let (late, today) = model::pressing(list, now);
        return match late + today {
            0 => Badge::None,
            n => Badge::Text { text: n.to_string(), done: false, late: late > 0 },
        };
    }
    if o.ring {
        Badge::Ring(done, total)
    } else {
        Badge::Text { text: label(done, total), done: done == total, late: false }
    }
}

fn tooltip_text(list: &[Todo], now: NaiveDateTime, day_first: bool, h24: bool) -> String {
    let (done, total) = model::progress(list);
    if total == 0 {
        return "Todos".into();
    }
    let mut out = format!("Todos: {done} of {total} done");
    let (late, _) = model::pressing(list, now);
    if late > 0 {
        out += &format!(", {late} overdue");
    }
    if let Some(t) = model::next_dated(list) {
        let lead = if model::overdue(t, now) { "Overdue" } else { "Next" };
        let due = t.due.map(|d| due_label(d, now.date(), day_first, h24)).unwrap_or_default();
        let text: String = t.text.chars().take(60).collect();
        out += &format!(". {lead}: {text} ({due})");
    }
    out
}

impl Todos {
    fn badge(&self, env: &Env) -> Badge {
        let o = opts(env);
        model::read(|list| badge(list, o, env.now.naive_local()))
    }

    fn extra(badge: &Badge, env: &Env) -> f32 {
        match badge {
            Badge::None => 0.0,
            Badge::Ring(..) => 22.0,
            Badge::Text { text, .. } => env.measure(text, Font::Text, 12.0, 600) + 6.0,
        }
    }

    fn next_text(&self, env: &Env) -> Option<String> {
        let o = opts(env);
        if !o.show_next_task {
            return None;
        }
        model::read(|list| first_open(list, o, env.now.naive_local()).map(|t| t.text.clone()))
    }
}

impl Widget for Todos {
    fn kind(&self) -> Kind {
        Kind::Todos
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        if max >= 110.0 {
            if let Some(next) = self.next_text(env) {
                let tw = env.measure(&next, Font::Text, 12.0, 500).min(180.0);
                return (16.0 + env.icon + 6.0 + tw).min(max);
            }
        }
        let extra = Self::extra(&self.badge(env), env);
        if extra == 0.0 { icon_cell(env) } else { (16.0 + env.icon + extra).max(icon_cell(env)) }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        if r.w >= 110.0 {
            if let Some(next) = self.next_text(env) {
                let x0 = r.x + 8.0;
                cv.icon("checklist", x0 + env.icon / 2.0, r.cy(), env.icon, t.icon(), false);
                let tx = x0 + env.icon + 6.0;
                cv.text(&next, Rect::new(tx, r.y, (r.right() - tx - 8.0).max(0.0), r.h), 12.0, 500, t.text, Align::Leading);
                return;
            }
        }
        let badge = self.badge(env);
        let extra = Self::extra(&badge, env);
        let x0 = r.cx() - (env.icon + extra) / 2.0;
        cv.icon("checklist", x0 + env.icon / 2.0, r.cy(), env.icon, t.icon(), false);
        let x = x0 + env.icon + 6.0;
        match badge {
            Badge::None => {}
            Badge::Ring(d, total) => {
                cv.stroke_circle(x + 6.0, r.cy(), 6.0, t.surface3, 2.0);
                cv.arc(x + 6.0, r.cy(), 6.0, 0.0, d as f32 / total as f32, if d == total { t.ok } else { t.accent }, 2.0);
            }
            Badge::Text { text, done, late } => {
                let color = if late { t.warn } else if done { t.ok } else { t.text2 };
                cv.text(&text, Rect::new(x - 2.0, r.y, extra, r.h), 12.0, 600, color, Align::Leading);
            }
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        model::reload();
        panel::open(Kind::Todos, Box::new(TodoPanel::new(self.day_first)));
        false
    }

    /// The list changed (here, on another monitor or in the Command Bar), or a time passed.
    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        matches!(n, Note::Event(Event::Data { kind: Kind::Todos, .. }) | Note::Tick)
    }

    /// Only the due count and the tooltip change on their own, when a time passes.
    fn tick_ms(&self, env: &Env) -> Option<u32> {
        let o = opts(env);
        if o.count != Count::Due || !o.show_badge {
            return None;
        }
        let now = env.now.naive_local();
        model::read(|list| until_change(list, now))
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let text = model::read(|list| tooltip_text(list, env.now.naive_local(), self.day_first, env.cfg.clock_24h));
        Some(if model::unread() { model::UNREAD.into() } else { text })
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        vec![MenuItem::new(3, "Hide completed tasks", opts(env).hide_completed)]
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

/// Milliseconds until a dated task becomes overdue or the day turns; None with nothing dated.
fn until_change(list: &[Todo], now: NaiveDateTime) -> Option<u32> {
    let dated: Vec<Due> = list.iter().filter(|t| !t.done).filter_map(|t| t.due).collect();
    if dated.is_empty() {
        return None;
    }
    let midnight = now.date().checked_add_days(Days::new(1))?.and_time(NaiveTime::MIN);
    let next = dated.iter().filter_map(|d| Some(d.date.and_time(d.time?))).filter(|t| *t >= now).min().map_or(midnight, |t| t.min(midnight));
    Some((next - now).num_milliseconds().saturating_add(500).clamp(1_000, 3_600_000) as u32)
}

// ---- panel --------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Chip {
    Due,
    Repeat,
    Priority,
}

/// A control of the open task's editor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ed {
    Text,
    /// None, Today, Tomorrow, Next week.
    Preset(usize),
    Day(i64),
    Time(i64),
    AddTime,
    NoTime,
    Priority(usize),
    Repeat(usize),
    Move(i32),
    Delete,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Field,
    Chip(Chip),
    Row(u64),
    Expand(u64),
    Delete(u64),
    Editor(Ed),
    Clear,
    Undo,
}

/// What Undo takes back.
enum Last {
    Removed(Vec<(usize, Todo)>),
    /// A repeating task was completed: how it was, and the one that was made.
    Completed(Box<Todo>, Box<Todo>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Focus {
    Add,
    Edit,
    Chip(Chip),
}

struct Lay {
    title: Rect,
    field: Rect,
    chips: Vec<(Chip, String, Rect)>,
    list: Rect,
    /// Lines with where they are and how tall, scrolled.
    rows: Vec<(Line, Rect)>,
    content_h: f32,
    clear: Option<Rect>,
    undo: Option<Rect>,
}

/// Where the editor's controls are, under the row `row`.
struct Editor {
    field: Rect,
    presets: Rect,
    prev: Rect,
    day: Rect,
    next: Rect,
    earlier: Rect,
    time: Rect,
    later: Rect,
    no_time: Rect,
    priority: Rect,
    repeat: Rect,
    up: Rect,
    down: Rect,
    delete: Rect,
}

fn editor(row: Rect) -> Editor {
    let (x, w) = (row.x + 6.0, row.w - 12.0);
    let top = row.bottom() + 2.0;
    let line = |i: f32| top + 36.0 + i * 34.0;
    let small = |x: f32, y: f32| Rect::new(x, y + 2.0, 24.0, 24.0);
    let steps = line(1.0);
    let right = x + w;
    Editor {
        field: Rect::new(x, top, w, 30.0),
        presets: Rect::new(x, line(0.0), w, 28.0),
        prev: small(x, steps),
        day: Rect::new(x + 24.0, steps, 92.0, 28.0),
        next: small(x + 116.0, steps),
        earlier: small(right - 118.0, steps),
        time: Rect::new(right - 94.0, steps, 46.0, 28.0),
        later: small(right - 48.0, steps),
        no_time: small(right - 24.0, steps),
        priority: Rect::new(x, line(2.0), w, 28.0),
        repeat: Rect::new(x, line(3.0), w, 28.0),
        up: small(x, line(4.0)),
        down: small(x + 28.0, line(4.0)),
        delete: Rect::new(right - 84.0, line(4.0), 84.0, 28.0),
    }
}

struct TodoPanel {
    field: ui::TextField,
    skip: Skip,
    scroll: ui::Scroll,
    hover: Option<Hit>,
    focus: Focus,
    /// The task whose editor is open, its text field and the text it started with.
    open: Option<u64>,
    edit: ui::TextField,
    edit_was: String,
    /// What was deleted, cleared or completed last, until the panel closes.
    last: Option<Last>,
    day_first: bool,
}

fn now() -> NaiveDateTime {
    chrono::Local::now().naive_local()
}

fn task(id: u64) -> Option<Todo> {
    model::read(|l| l.iter().find(|t| t.id == id).cloned())
}

/// The next full hour, for a task that gets a time.
fn next_hour(date: NaiveDate, now: NaiveDateTime) -> NaiveTime {
    let hour = if date == now.date() { (now.hour() + 1).min(23) } else { 9 };
    NaiveTime::from_hms_opt(hour, 0, 0).unwrap_or(model::MORNING)
}

/// The day of the four presets.
fn preset_day(i: usize, today: NaiveDate) -> Option<NaiveDate> {
    use chrono::Datelike;
    let ahead = match i {
        1 => 0,
        2 => 1,
        3 => 7 - u64::from(today.weekday().num_days_from_monday()),
        _ => return None,
    };
    today.checked_add_days(Days::new(ahead))
}

/// The due time after a date or time control of the editor was used.
fn stepped(due: Option<Due>, ed: Ed, now: NaiveDateTime) -> Option<Due> {
    let today = now.date();
    let time = due.and_then(|d| d.time);
    match ed {
        Ed::Preset(i) => preset_day(i, today).map(|date| Due { date, time }),
        Ed::Day(n) => {
            let from = due.map_or(today, |d| d.date);
            let date = from.checked_add_signed(chrono::Duration::try_days(n)?)?;
            Some(Due { date, time })
        }
        Ed::Time(minutes) => {
            let d = due?;
            let at = d.date.and_time(d.time?).checked_add_signed(chrono::Duration::try_minutes(minutes)?)?;
            Some(Due { date: at.date(), time: Some(at.time()) })
        }
        Ed::AddTime => {
            let date = due.map_or(today, |d| d.date);
            Some(Due { date, time: Some(next_hour(date, now)) })
        }
        Ed::NoTime => due.map(|d| Due { time: None, ..d }),
        _ => due,
    }
}

/// The words for what was understood, one chip each.
fn chip_labels(input: &str, skip: Skip, now: NaiveDateTime, day_first: bool, h24: bool) -> Vec<(Chip, String)> {
    let new = parse::parse(input, now, day_first, skip);
    let mut out = Vec::new();
    if let Some(d) = new.due.filter(|_| !skip.due) {
        out.push((Chip::Due, due_label(d, now.date(), day_first, h24)));
    }
    if new.repeat != Repeat::None {
        out.push((Chip::Repeat, new.repeat.name().to_string()));
    }
    if new.priority != Priority::None {
        out.push((Chip::Priority, format!("{} priority", new.priority.name())));
    }
    out
}

/// The second line of a row: due, repeat and priority.
fn meta(t: &Todo, now: NaiveDateTime, day_first: bool, h24: bool) -> String {
    let mut parts = Vec::new();
    if let Some(d) = t.due {
        if model::overdue(t, now) {
            parts.push("Overdue".to_string());
        }
        parts.push(due_label(d, now.date(), day_first, h24));
    }
    if t.repeat != Repeat::None {
        parts.push(t.repeat.name().to_string());
    }
    if t.priority != Priority::None {
        parts.push(format!("{} priority", t.priority.name()));
    }
    parts.join(" · ")
}

fn row_h(t: &Todo) -> f32 {
    if t.due.is_some() || t.priority != Priority::None || t.repeat != Repeat::None { ROW_META } else { ui::ROW }
}

fn del_rect(row: Rect) -> Rect {
    Rect::new(row.right() - 32.0, row.cy() - 13.0, 26.0, 26.0)
}

fn expand_rect(row: Rect) -> Rect {
    Rect { x: row.right() - 60.0, ..del_rect(row) }
}

impl TodoPanel {
    fn new(day_first: bool) -> Self {
        let mut field = ui::TextField::new(false);
        field.max_len = model::MAX_TEXT;
        let edit = field.clone();
        TodoPanel { field, skip: Skip::default(), scroll: ui::Scroll::default(), hover: None, focus: Focus::Add, open: None, edit, edit_was: String::new(), last: None, day_first }
    }

    fn lay(&self, r: Rect, env: &Env) -> Lay {
        let o = opts(env);
        let now = env.now.naive_local();
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        let mut y = r.y + ui::PAD;
        let title = Rect::new(x, y, w, 22.0);
        y += 30.0;
        let field = Rect::new(x, y, w, 34.0);
        y += 42.0;
        let mut chips = Vec::new();
        let mut cx = x;
        for (chip, text) in chip_labels(&self.field.text, self.skip, now, self.day_first, env.cfg.clock_24h) {
            let cw = env.measure(&text, Font::Text, ui::SMALL, 500) + 30.0;
            chips.push((chip, text, Rect::new(cx, y - 2.0, cw, 24.0)));
            cx += cw + 6.0;
        }
        if !chips.is_empty() {
            y += CHIPS_H;
        }
        let (mut rows, has_done) = model::read(|list| {
            let mut top = 0.0;
            let rows: Vec<(Line, Rect)> = lines(list, o, now)
                .into_iter()
                .map(|line| {
                    let h = match line {
                        Line::Group(_) => GROUP_H,
                        Line::Task(i) => row_h(&list[i]) + if self.open == Some(list[i].id) { EDITOR_H } else { 0.0 },
                    };
                    let rect = Rect::new(x - 6.0, top, w + 12.0, h);
                    top += h;
                    (line, rect)
                })
                .collect();
            (rows, list.iter().any(|t| t.done))
        });
        let content_h: f32 = rows.iter().map(|(_, r)| r.h).sum();
        let max = if self.open.is_some() { OPEN_VIEW } else { VISIBLE_ROWS as f32 * ui::ROW };
        let list = Rect::new(x - 6.0, y, w + 12.0, content_h.clamp(ui::ROW, max));
        let offset = self.scroll.offset.min((content_h - list.h).max(0.0));
        for (_, rect) in &mut rows {
            rect.y += list.y - offset;
        }
        let clear = has_done.then(|| Rect::new(title.right() - 26.0, title.cy() - 13.0, 26.0, 26.0));
        let undo_x = title.right() - if clear.is_some() { 54.0 } else { 26.0 };
        let undo = self.last.is_some().then(|| Rect::new(undo_x, title.cy() - 13.0, 26.0, 26.0));
        Lay { title, field, chips, list, rows, content_h, clear, undo }
    }

    /// The row of a task without its editor.
    fn head(&self, id: u64, rect: Rect) -> Rect {
        if self.open == Some(id) { Rect { h: rect.h - EDITOR_H, ..rect } } else { rect }
    }

    fn hit_editor(&self, row: Rect, at: Pt, env: &Env) -> Option<Ed> {
        let e = editor(row);
        let due = self.open.and_then(task).and_then(|t| t.due);
        if e.field.contains(at) {
            return Some(Ed::Text);
        }
        if let Some(i) = ui::segmented_hit(e.presets, 4, at) {
            return Some(Ed::Preset(i));
        }
        if let Some(i) = ui::segmented_hit(e.priority, Priority::ALL.len(), at) {
            return Some(Ed::Priority(i));
        }
        if let Some(i) = ui::segmented_hit(e.repeat, Repeat::ALL.len(), at) {
            return Some(Ed::Repeat(i));
        }
        let timed = due.is_some_and(|d| d.time.is_some());
        let sorted = opts(env).sort != Sort::MyOrder;
        [
            (e.prev, Some(Ed::Day(-1))),
            (e.next, Some(Ed::Day(1))),
            (e.earlier, timed.then_some(Ed::Time(-STEP_MIN))),
            (e.later, timed.then_some(Ed::Time(STEP_MIN))),
            (e.no_time, timed.then_some(Ed::NoTime)),
            (Rect { x: e.earlier.x, w: e.no_time.right() - e.earlier.x, ..e.time }, (!timed).then_some(Ed::AddTime)),
            (e.up, (!sorted).then_some(Ed::Move(-1))),
            (e.down, (!sorted).then_some(Ed::Move(1))),
            (e.delete, Some(Ed::Delete)),
        ]
        .into_iter()
        .find_map(|(r, ed)| ed.filter(|_| r.contains(at)))
    }

    fn hit(&self, l: &Lay, at: Pt, env: &Env) -> Option<Hit> {
        if l.clear.is_some_and(|c| c.contains(at)) {
            return Some(Hit::Clear);
        }
        if l.undo.is_some_and(|u| u.contains(at)) {
            return Some(Hit::Undo);
        }
        if l.field.contains(at) {
            return Some(Hit::Field);
        }
        if let Some((chip, ..)) = l.chips.iter().find(|c| c.2.contains(at)) {
            return Some(Hit::Chip(*chip));
        }
        if !l.list.contains(at) {
            return None;
        }
        let (line, rect) = l.rows.iter().find(|(_, r)| r.contains(at))?;
        let Line::Task(i) = *line else { return None };
        let id = model::read(|list| list.get(i).map(|t| t.id))?;
        let head = self.head(id, *rect);
        if !head.contains(at) {
            return self.hit_editor(head, at, env).map(Hit::Editor);
        }
        Some(if del_rect(head).contains(at) {
            Hit::Delete(id)
        } else if expand_rect(head).contains(at) {
            Hit::Expand(id)
        } else {
            Hit::Row(id)
        })
    }

    /// Changes the list, saying so when it cannot be saved.
    fn edit<R: Default>(&mut self, f: impl FnOnce(&mut Vec<Todo>) -> R) -> R {
        let (out, trouble) = model::edit(f);
        if let Some(message) = trouble {
            ui::alert_dialog("Todos", message, "warning");
        }
        app::redraw();
        out
    }

    /// Saves the open task's text, when it was changed here.
    fn save_text(&mut self) {
        let Some(id) = self.open else { return };
        let text = self.edit.text.trim().to_string();
        if text.is_empty() || text == self.edit_was {
            return;
        }
        self.edit_was = text.clone();
        self.edit(|l| l.iter_mut().filter(|t| t.id == id).for_each(|t| t.text = text.clone()));
    }

    /// Opens the editor of `id`, or closes it when it is open.
    fn expand(&mut self, id: u64) {
        self.save_text();
        self.focus = Focus::Add;
        if self.open == Some(id) {
            self.open = None;
            return;
        }
        let Some(t) = task(id) else { return };
        self.open = Some(id);
        self.edit.set(&t.text);
        // What the field took: a longer text is only cut when it is really edited.
        self.edit_was = self.edit.text.trim().to_string();
    }

    /// Scrolls so that the open task and its editor are in view.
    fn reveal(&mut self, r: Rect, env: &Env) {
        let l = self.lay(r, env);
        self.scroll.clamp(l.content_h, l.list.h);
        let Some(id) = self.open else { return };
        let found = model::read(|list| l.rows.iter().find(|(line, _)| matches!(line, Line::Task(i) if list.get(*i).is_some_and(|t| t.id == id))).map(|(_, r)| *r));
        let Some(row) = found else { return };
        let top = row.y - l.list.y + self.scroll.offset;
        let least = (top + row.h - l.list.h).max(0.0);
        let target = self.scroll.offset.clamp(least.min(top), top);
        self.scroll.scroll_to(target, l.content_h, l.list.h);
    }

    fn submit(&mut self) -> bool {
        let new = parse::parse(&self.field.text, now(), self.day_first, self.skip);
        if new.text.trim().is_empty() {
            return false;
        }
        let added = self.edit(|l| model::add(l, new, chrono::Local::now().timestamp()));
        if !added && model::unread() {
            // Said by `edit`; the typed text stays.
        } else if added {
            self.field.set("");
            self.skip = Skip::default();
            self.focus = Focus::Add;
            self.scroll.reset();
        } else {
            ui::alert_dialog("Todos", &format!("The list is full ({} tasks). Clear completed tasks first.", model::MAX_TASKS), "checklist");
        }
        added
    }

    fn undo(&mut self) -> bool {
        let Some(last) = self.last.take() else { return false };
        self.hover = None;
        self.edit(|l| match last {
            Last::Removed(removed) => model::put_back(l, removed),
            Last::Completed(before, spawned) => model::restore(l, *before, &spawned),
        });
        true
    }

    fn dismiss_chip(&mut self, chip: Chip) {
        match chip {
            Chip::Due => self.skip.due = true,
            Chip::Repeat => self.skip.repeat = true,
            Chip::Priority => self.skip.priority = true,
        }
        self.focus = Focus::Add;
    }

    fn toggle(&mut self, id: u64) {
        // What is being typed belongs to the task before it is ticked.
        if self.open == Some(id) {
            self.save_text();
        }
        let Some(before) = task(id) else { return };
        self.edit(|l| model::toggle(l, id, now()));
        if before.done {
            // Unchecking has taken care of it: an older Undo must not act on it again.
            if matches!(&self.last, Some(Last::Completed(b, _)) if b.id == id) {
                self.last = None;
            }
            return;
        }
        let spawned = task(id).filter(|t| t.done).and_then(|t| t.spawned).and_then(|s| task(s.id));
        if let Some(spawned) = spawned {
            self.last = Some(Last::Completed(Box::new(before), Box::new(spawned)));
        }
    }

    fn delete(&mut self, id: u64) {
        let removed = self.edit(|l| model::take(l, |t| t.id == id));
        if !removed.is_empty() {
            self.last = Some(Last::Removed(removed));
        }
        if self.open == Some(id) {
            self.open = None;
            self.focus = Focus::Add;
        }
    }

    fn editor_click(&mut self, ed: Ed, at: Pt, r: Rect, mods: Mods, env: &Env) {
        let Some(id) = self.open else { return };
        self.focus = if ed == Ed::Text { Focus::Edit } else { Focus::Add };
        match ed {
            Ed::Text => {
                let l = self.lay(r, env);
                let found = model::read(|list| l.rows.iter().find(|(line, _)| matches!(line, Line::Task(i) if list.get(*i).is_some_and(|t| t.id == id))).map(|(_, r)| *r));
                if let Some(row) = found {
                    let field = editor(self.head(id, row)).field;
                    let i = self.edit.index_at(field, at.x, |s| env.measure(s, Font::Text, ui::BODY, 400));
                    self.edit.move_to(i, mods.shift);
                }
            }
            Ed::Priority(i) => {
                let p = Priority::ALL[i.min(Priority::ALL.len() - 1)];
                self.edit(|l| l.iter_mut().filter(|t| t.id == id).for_each(|t| t.priority = p));
            }
            Ed::Repeat(i) => {
                let repeat = Repeat::ALL[i.min(Repeat::ALL.len() - 1)];
                self.edit(|l| model::set_repeat(l, id, repeat, now()));
            }
            Ed::Move(dir) => {
                let hide = opts(env).hide_completed;
                self.edit(|l| model::move_by(l, id, dir, hide));
            }
            Ed::Delete => self.delete(id),
            Ed::Preset(_) | Ed::Day(_) | Ed::Time(_) | Ed::AddTime | Ed::NoTime => {
                // Shift steps by a week or an hour.
                let ed = match ed {
                    Ed::Day(n) if mods.shift => Ed::Day(n * 7),
                    Ed::Time(m) if mods.shift => Ed::Time(m * 4),
                    other => other,
                };
                let due = stepped(task(id).and_then(|t| t.due), ed, now());
                self.edit(|l| model::set_due(l, id, due, now()));
            }
        }
    }

    fn draw_editor(&self, cv: &mut Canvas, row: Rect, t: &Todo, env: &Env) {
        let e = editor(row);
        let hot = match self.hover {
            Some(Hit::Editor(ed)) => Some(ed),
            _ => None,
        };
        self.edit.draw(cv, e.field, "Task", self.focus == Focus::Edit, env);
        let pill = |i: usize| Some(ui::SegPill::at(i, None, env));
        let today = env.now.date_naive();
        let preset = match t.due {
            None => Some(0),
            Some(d) => (1..4).find(|i| preset_day(*i, today) == Some(d.date)),
        };
        let over = |f: fn(Ed) -> Option<usize>| hot.and_then(f);
        ui::segmented(cv, e.presets, &["No date", "Today", "Tomorrow", "Next week"], preset.and_then(pill), over(|h| match h { Ed::Preset(i) => Some(i), _ => None }), env);
        ui::icon_button(cv, e.prev, "chevron_left", false, hot == Some(Ed::Day(-1)), env);
        let day = t.due.map_or_else(|| "Pick a day".to_string(), |d| model::day_name(d.date, today, self.day_first));
        cv.text(&day, e.day, ui::BODY, 500, env.t.text, Align::Center);
        ui::icon_button(cv, e.next, "chevron_right", false, hot == Some(Ed::Day(1)), env);
        match t.due.and_then(|d| d.time) {
            Some(time) => {
                ui::icon_button(cv, e.earlier, "remove", false, hot == Some(Ed::Time(-STEP_MIN)), env);
                cv.text(&model::clock(time, env.cfg.clock_24h), e.time, ui::SMALL, 500, env.t.text, Align::Center);
                ui::icon_button(cv, e.later, "add", false, hot == Some(Ed::Time(STEP_MIN)), env);
                ui::icon_button(cv, e.no_time, "close", false, hot == Some(Ed::NoTime), env);
            }
            None => {
                let add = Rect { x: e.earlier.x, w: e.no_time.right() - e.earlier.x, ..e.time };
                ui::button(cv, add, "Add time", Some("schedule"), false, hot == Some(Ed::AddTime), env);
            }
        }
        ui::segmented(cv, e.priority, &["No priority", "Low", "Medium", "High"], pill(t.priority as usize), over(|h| match h { Ed::Priority(i) => Some(i), _ => None }), env);
        let repeats: Vec<&str> = Repeat::ALL.iter().map(|r| r.name()).collect();
        ui::segmented(cv, e.repeat, &repeats, pill(t.repeat as usize), over(|h| match h { Ed::Repeat(i) => Some(i), _ => None }), env);
        if opts(env).sort == Sort::MyOrder {
            ui::icon_button(cv, e.up, "arrow_upward", false, hot == Some(Ed::Move(-1)), env);
            ui::icon_button(cv, e.down, "arrow_downward", false, hot == Some(Ed::Move(1)), env);
        }
        ui::button(cv, e.delete, "Delete", Some("delete"), false, hot == Some(Ed::Delete), env);
    }

    fn draw_row(&self, cv: &mut Canvas, rect: Rect, t: &Todo, env: &Env) {
        let now = env.now.naive_local();
        let open = self.open == Some(t.id);
        let row = self.head(t.id, rect);
        let hovered = matches!(self.hover, Some(Hit::Row(id) | Hit::Delete(id) | Hit::Expand(id)) if id == t.id);
        if open {
            cv.fill_rrect(rect.inset(0.0, 1.0), crate::theme::RADIUS_SM, env.t.surface2);
        }
        ui::hover_fill(cv, row, hovered, env);
        ui::checkbox(cv, Rect::new(row.x + 8.0, row.cy() - 12.0, 24.0, 24.0), t.done, env);
        let tw = (row.w - 44.0 - if hovered || open { 58.0 } else { 6.0 }).max(0.0);
        let color = if t.done { env.t.text3 } else { env.t.text };
        let under = meta(t, now, self.day_first, env.cfg.clock_24h);
        if under.is_empty() {
            cv.text(&t.text, Rect::new(row.x + 40.0, row.y, tw, row.h), ui::BODY, 400, color, Align::Leading);
        } else {
            cv.text(&t.text, Rect::new(row.x + 40.0, row.y + 5.0, tw, 20.0), ui::BODY, 400, color, Align::Leading);
            let color = if model::overdue(t, now) { env.t.warn } else { env.t.text3 };
            cv.text(&under, Rect::new(row.x + 40.0, row.y + 24.0, tw, 16.0), ui::SMALL, 500, color, Align::Leading);
        }
        if hovered || open {
            let icon = if open { "expand_less" } else { "expand_more" };
            ui::icon_button(cv, expand_rect(row), icon, false, self.hover == Some(Hit::Expand(t.id)), env);
            ui::icon_button(cv, del_rect(row), "close", false, self.hover == Some(Hit::Delete(t.id)), env);
        }
        if open {
            self.draw_editor(cv, row, t, env);
        }
    }

    /// The label and button under the pointer.
    fn tip(&self, l: &Lay) -> Option<(Rect, &'static str)> {
        let row = |id: u64| {
            model::read(|list| l.rows.iter().find(|(line, _)| matches!(line, Line::Task(i) if list.get(*i).is_some_and(|t| t.id == id))).map(|(_, r)| self.head(id, *r)))
        };
        let editor_of = || self.open.and_then(row).map(editor);
        match self.hover? {
            Hit::Undo => Some((l.undo?, "Undo (Ctrl+Z)")),
            Hit::Clear => Some((l.clear?, "Clear completed")),
            Hit::Delete(id) => Some((del_rect(row(id)?), "Delete")),
            Hit::Expand(id) => Some((expand_rect(row(id)?), if self.open == Some(id) { "Close" } else { "Due, priority, repeat" })),
            Hit::Chip(c) => Some((l.chips.iter().find(|x| x.0 == c)?.2, "Keep as text")),
            Hit::Editor(Ed::Day(n)) => Some((if n < 0 { editor_of()?.prev } else { editor_of()?.next }, "Shift: a week")),
            Hit::Editor(Ed::Time(n)) => Some((if n < 0 { editor_of()?.earlier } else { editor_of()?.later }, "Shift: an hour")),
            Hit::Editor(Ed::NoTime) => Some((editor_of()?.no_time, "No time")),
            Hit::Editor(Ed::Move(n)) => Some((if n < 0 { editor_of()?.up } else { editor_of()?.down }, if n < 0 { "Move up" } else { "Move down" })),
            _ => None,
        }
    }
}

impl Panel for TodoPanel {
    fn size(&self, env: &Env) -> (f32, f32) {
        let l = self.lay(Rect::new(0.0, 0.0, PANEL_W, 0.0), env);
        (PANEL_W, l.list.bottom() + ui::PAD)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let l = self.lay(r, env);
        ui::title(cv, l.title, "Todos", env);
        let (d, t) = model::read(model::progress);
        if t > 0 {
            let room = l.undo.or(l.clear).map_or(0.0, |b| l.title.right() - b.x + 6.0);
            cv.text(&label(d, t), Rect { w: l.title.w - room, ..l.title }, ui::SMALL, 500, env.t.text3, Align::Trailing);
        }
        self.field.draw(cv, l.field, "Add a task", self.focus == Focus::Add, env);
        for (chip, text, c) in &l.chips {
            let lit = self.focus == Focus::Chip(*chip) || self.hover == Some(Hit::Chip(*chip));
            cv.fill_rrect(*c, c.h / 2.0, if lit { env.t.surface3 } else { env.t.accent_soft });
            if self.focus == Focus::Chip(*chip) {
                cv.stroke_rrect(c.inset(0.5, 0.5), c.h / 2.0, env.t.accent, 1.0);
            }
            cv.text(text, Rect::new(c.x + 9.0, c.y, c.w - 26.0, c.h), ui::SMALL, 500, env.t.text, Align::Leading);
            cv.icon("close", c.right() - 11.0, c.cy(), 12.0, env.t.text2, false);
        }
        cv.clip(l.list);
        model::read(|items| {
            if model::unread() {
                cv.text(model::UNREAD, l.list, ui::BODY, 400, env.t.warn, Align::Center);
            } else if l.rows.is_empty() {
                cv.text("Nothing to do", l.list, ui::BODY, 400, env.t.text3, Align::Center);
            }
            for &(line, rect) in &l.rows {
                if rect.bottom() < l.list.y || rect.y > l.list.bottom() {
                    continue;
                }
                match line {
                    Line::Group(name) => {
                        let color = if name == "Overdue" { env.t.warn } else { env.t.text3 };
                        cv.text(name, Rect::new(rect.x + 8.0, rect.y, rect.w - 16.0, rect.h), ui::SMALL, 600, color, Align::Leading);
                    }
                    Line::Task(i) => {
                        if let Some(todo) = items.get(i) {
                            self.draw_row(cv, rect, todo, env);
                        }
                    }
                }
            }
        });
        cv.unclip();
        if let Some(c) = l.clear {
            ui::icon_button(cv, c, "delete_sweep", false, self.hover == Some(Hit::Clear), env);
        }
        if let Some(u) = l.undo {
            ui::icon_button(cv, u, "undo", false, self.hover == Some(Hit::Undo), env);
        }
        // Last, so it lies over the list.
        if let Some((button, label)) = self.tip(&l) {
            ui::tip(cv, button, label, r, env);
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> Reply {
        let l = self.lay(r, env);
        let next = at.and_then(|p| self.hit(&l, p, env));
        let changed = next != self.hover;
        self.hover = next;
        Reply::redraw(changed)
    }

    fn press(&mut self, at: Pt, r: Rect, env: &Env) -> Reply {
        let l = self.lay(r, env);
        Reply::redraw(self.scroll.press(at, l.list, None, l.content_h))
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

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, mods: Mods, env: &Env) -> Reply {
        if btn == Btn::Middle || self.scroll.take_dragged() {
            return Reply::None;
        }
        let l = self.lay(r, env);
        let hit = self.hit(&l, at, env);
        if btn == Btn::Right {
            let Some(Hit::Row(id) | Hit::Expand(id)) = hit else { return Reply::None };
            self.expand(id);
            self.reveal(r, env);
            return Reply::Redraw;
        }
        let Some(hit) = hit else { return Reply::None };
        match hit {
            Hit::Field => {
                self.focus = Focus::Add;
                let i = self.field.index_at(l.field, at.x, |s| env.measure(s, Font::Text, ui::BODY, 400));
                self.field.move_to(i, mods.shift);
                return Reply::Redraw;
            }
            Hit::Chip(chip) => {
                self.dismiss_chip(chip);
                return Reply::Redraw;
            }
            Hit::Row(id) => self.toggle(id),
            Hit::Expand(id) => self.expand(id),
            Hit::Delete(id) => self.delete(id),
            Hit::Editor(ed) => self.editor_click(ed, at, r, mods, env),
            Hit::Clear => {
                let removed = self.edit(|l| model::take(l, |t| t.done));
                if !removed.is_empty() {
                    self.last = Some(Last::Removed(removed));
                }
            }
            Hit::Undo => {
                self.undo();
            }
        }
        self.hover = None;
        if matches!(hit, Hit::Expand(_) | Hit::Editor(Ed::Preset(_) | Ed::Day(_) | Ed::Time(_) | Ed::Move(_))) {
            self.reveal(r, env);
        } else {
            let l = self.lay(r, env);
            self.scroll.clamp(l.content_h, l.list.h);
        }
        // The stepper stays under the pointer's feet: keep its highlight.
        let l = self.lay(r, env);
        self.hover = self.hit(&l, at, env);
        Reply::Redraw
    }

    fn wheel(&mut self, delta: f32, _at: Pt, r: Rect, env: &Env) -> Reply {
        let l = self.lay(r, env);
        Reply::redraw(self.scroll.wheel(delta, l.content_h, l.list.h))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    /// Tab goes from the field to the chips; Backspace there keeps the words as text.
    fn key(&mut self, vk: u16, mods: Mods, env: &Env) -> Reply {
        if vk == VK_TAB.0 {
            let chips: Vec<Chip> = chip_labels(&self.field.text, self.skip, now(), self.day_first, env.cfg.clock_24h).into_iter().map(|c| c.0).collect();
            let next = match self.focus {
                Focus::Chip(c) => chips.iter().position(|x| *x == c).and_then(|i| chips.get(i + 1)),
                _ => chips.first(),
            };
            self.focus = next.map_or(Focus::Add, |c| Focus::Chip(*c));
            return Reply::Redraw;
        }
        if let Focus::Chip(chip) = self.focus {
            if vk == VK_BACK.0 || vk == VK_DELETE.0 {
                self.dismiss_chip(chip);
                return Reply::Redraw;
            }
            if vk != VK_RETURN.0 {
                return Reply::None;
            }
            self.focus = Focus::Add;
        }
        if vk == VK_RETURN.0 {
            if self.focus == Focus::Edit {
                if let Some(id) = self.open {
                    self.expand(id);
                }
                return Reply::Redraw;
            }
            return Reply::redraw(self.submit());
        }
        if self.focus == Focus::Edit {
            return Reply::redraw(self.edit.key(vk, mods));
        }
        if mods.ctrl && vk == u16::from(b'Z') && self.undo() {
            return Reply::Redraw;
        }
        let changed = self.field.key(vk, mods);
        if self.field.text.is_empty() {
            self.skip = Skip::default();
        }
        Reply::redraw(changed)
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        if self.focus == Focus::Edit {
            return Reply::redraw(self.edit.char(c));
        }
        self.focus = Focus::Add;
        Reply::redraw(self.field.char(c))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        // The open task was deleted elsewhere: its editor goes with it.
        if self.open.is_some_and(|id| task(id).is_none()) {
            self.open = None;
            self.focus = Focus::Add;
        }
        Reply::redraw(matches!(n, Note::Event(Event::Data { kind: Kind::Todos, .. }) | Note::Tick))
    }

    /// While open, times pass and rows become overdue.
    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(30_000)
    }

    fn steady_tick(&self) -> bool {
        true
    }

    fn closed(&mut self, _env: &Env) {
        self.save_text();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(h, m, 0).unwrap()
    }

    fn task(id: u64, due: Option<Due>) -> Todo {
        Todo { id, text: format!("t{id}"), due, ..Todo::default() }
    }

    fn env_of(cfg: &crate::config::Config) -> Env<'_> {
        Env {
            t: &crate::theme::DARK,
            cfg,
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
        }
    }

    #[test]
    fn opts_defaults_and_serde() {
        let def = Opts::default();
        assert!(!def.ring && def.show_badge && !def.hide_completed && !def.morning);
        assert_eq!((def.count, def.sort, def.remind), (Count::Open, Sort::MyOrder, Lead::AtTime));

        let partial: Opts = serde_json::from_str(r#"{"ring":true}"#).unwrap();
        assert!(partial.ring && partial.show_badge && !partial.hide_completed);

        let custom = Opts { ring: true, show_badge: false, hide_completed: true, show_next_task: true, count: Count::Due, sort: Sort::Due, remind: Lead::Never, morning: true };
        let back: Opts = serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }

    #[test]
    fn next_task_falls_back_when_crowded() {
        let mut cfg = crate::config::Config::default();
        cfg.set_opt(Kind::Todos.id(), &Opts { show_next_task: true, ..Opts::default() });
        let env = env_of(&cfg);
        model::seed(vec![Todo { id: 1, text: "Ship P5 wide layout tests".into(), ..Todo::default() }]);
        let w = Todos { day_first: true };
        assert!(w.width(&env, 300.0) > 110.0);
        assert!(w.width(&env, 80.0) < 90.0);
        assert_eq!(Kind::Todos.id(), KIND_ID);
    }

    #[test]
    fn the_dock_number_and_tooltip() {
        let day = at(0, 0).date();
        let list = vec![task(1, Some(Due { date: day, time: NaiveTime::from_hms_opt(9, 0, 0) })), task(2, Some(Due { date: day, time: None })), task(3, None)];
        let due = Opts { count: Count::Due, ..Opts::default() };
        assert_eq!(badge(&list, due, at(12, 0)), Badge::Text { text: "2".into(), done: false, late: true });
        assert_eq!(badge(&list, Opts::default(), at(12, 0)), Badge::Text { text: "0/3".into(), done: false, late: false });
        assert_eq!(badge(&list[2..], due, at(12, 0)), Badge::None);
        assert_eq!(tooltip_text(&list, at(8, 0), true, true), "Todos: 0 of 3 done. Next: t1 (Today 09:00)");
        assert_eq!(tooltip_text(&list, at(12, 0), true, true), "Todos: 0 of 3 done, 1 overdue. Overdue: t1 (Today 09:00)");
        assert_eq!(until_change(&list, at(8, 59)), Some(60_500));
        assert_eq!(until_change(&list, at(12, 0)), Some(3_600_000));
        assert_eq!(until_change(&list[2..], at(12, 0)), None);
    }

    #[test]
    fn editor_steps_dates_and_times() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let time = |h, m| NaiveTime::from_hms_opt(h, m, 0);
        let now = at(12, 0);
        let d = stepped(None, Ed::Preset(2), now);
        assert_eq!(d, Some(Due { date: day(25), time: None }));
        let d = stepped(d, Ed::AddTime, now);
        assert_eq!(d.unwrap().time, time(9, 0));
        let d = stepped(d, Ed::Time(-15), now);
        assert_eq!(d.unwrap().time, time(8, 45));
        let d = stepped(d, Ed::Day(7), now);
        assert_eq!(d, Some(Due { date: NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(), time: time(8, 45) }));
        assert_eq!(stepped(d, Ed::NoTime, now).unwrap().time, None);
        assert_eq!(stepped(d, Ed::Preset(0), now), None);
        assert_eq!(stepped(None, Ed::Preset(3), now).unwrap().date, day(28));
        assert_eq!(stepped(None, Ed::AddTime, now), Some(Due { date: day(24), time: time(13, 0) }));
    }

    #[test]
    fn chips_say_what_was_understood_and_can_be_taken_out() {
        let now = at(12, 0);
        let text = "pay rent monthly on the 1st !high";
        let all: Vec<String> = chip_labels(text, Skip::default(), now, true, true).into_iter().map(|c| c.1).collect();
        assert_eq!(all, ["Fri 1 Jan 2027".trim_start_matches("Fri "), "Monthly", "High priority"]);
        let skip = Skip { due: true, ..Skip::default() };
        assert!(chip_labels(text, skip, now, true, true).iter().all(|c| c.0 != Chip::Due));
        assert!(chip_labels("buy 2 apples", Skip::default(), now, true, true).is_empty());
    }

    #[test]
    fn ticking_the_open_task_keeps_what_was_typed() {
        model::seed(vec![Todo { id: 1, text: "old".into(), repeat: Repeat::Daily, ..Todo::default() }]);
        let mut p = TodoPanel::new(true);
        p.expand(1);
        p.edit.set("new words");
        p.toggle(1);
        model::read(|l| assert!(l.iter().all(|t| t.text == "new words"), "{l:?}"));
        assert!(matches!(p.last, Some(Last::Completed(..))));
        // Unchecking drops the Undo of that completion.
        p.toggle(1);
        assert!(p.last.is_none());
    }

    #[test]
    fn opening_a_long_text_does_not_cut_it() {
        let long = "x".repeat(model::MAX_TEXT + 20);
        model::seed(vec![Todo { id: 1, text: long.clone(), ..Todo::default() }]);
        let mut p = TodoPanel::new(true);
        p.expand(1);
        p.expand(1);
        assert_eq!(model::read(|l| l[0].text.clone()), long);
    }

    #[test]
    fn controls_are_hit_where_they_are_drawn() {
        let mut cfg = crate::config::Config::default();
        cfg.set_opt(Kind::Todos.id(), &Opts { sort: Sort::MyOrder, ..Opts::default() });
        let env = env_of(&cfg);
        let due = Due { date: env.now.date_naive(), time: NaiveTime::from_hms_opt(9, 0, 0) };
        model::seed(vec![task(1, Some(due)), task(2, None)]);
        let mut p = TodoPanel::new(true);
        p.open = Some(1);
        let r = Rect::new(0.0, 0.0, PANEL_W, p.size(&env).1);
        let l = p.lay(r, &env);
        let head = p.head(1, l.rows[0].1);
        let mid = |r: Rect| Pt { x: r.cx(), y: r.cy() };
        let e = editor(head);
        assert_eq!(p.hit(&l, mid(e.prev), &env), Some(Hit::Editor(Ed::Day(-1))));
        assert_eq!(p.hit(&l, mid(e.later), &env), Some(Hit::Editor(Ed::Time(STEP_MIN))));
        assert_eq!(p.hit(&l, mid(e.delete), &env), Some(Hit::Editor(Ed::Delete)));
        assert_eq!(p.hit(&l, mid(del_rect(head)), &env), Some(Hit::Delete(1)));
        assert_eq!(p.hit(&l, mid(expand_rect(head)), &env), Some(Hit::Expand(1)));
        assert!(e.delete.bottom() <= l.rows[0].1.bottom(), "the editor fits its row");
        assert!(l.rows[0].1.bottom() <= l.list.bottom(), "and the panel");
    }

    #[test]
    #[ignore]
    fn todo_snapshots() {
        let gpu = crate::render::Gpu::new(false).unwrap();
        let cfg = crate::config::Config::default();
        for (theme, t) in [("dark", crate::theme::DARK), ("light", crate::theme::LIGHT)] {
            let env = crate::widgets::focus::test_env(&t, &cfg);
            let mut list = Vec::new();
            for line in ["pay the rent monthly on the 1st", "call Sam tomorrow 9am !", "a long task that goes on and on and does not fit on one line at all today 11pm", "buy milk"] {
                let new = parse::parse(line, now(), true, Skip::default());
                model::add(&mut list, new, 0);
            }
            model::seed(list);
            let mut p = TodoPanel::new(true);
            crate::widgets::focus::shoot(&gpu, &format!("todos-{theme}"), &p, &env);
            p.field.set("water the plants every monday 8am");
            p.expand(2);
            crate::widgets::focus::shoot(&gpu, &format!("todos-open-{theme}"), &p, &env);
        }
        std::mem::forget(gpu);
    }
}
