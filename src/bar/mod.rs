//! Command Bar: one box that searches every provider (apps, Settings pages, paths, URLs,
//! commands, and the rest under `providers/`) and runs the pick. Opens from the Command Bar
//! widget, the hotkey, or a pinned item's hotkey. Local only: nothing is sent anywhere.
//!
//! The search box edits as usual (select, copy, cut, paste, undo; see `ui::TextField`).
//!
//! Keys: ↑↓ PgUp PgDn select, Enter runs, Ctrl+K lists more actions, Ctrl+P pins to the
//! home page, Ctrl+D shows details, Tab completes, Backspace on empty text leaves a scope
//! or page, Esc clears, goes back, then closes (or always closes, per settings). On the
//! home page Ctrl+1..9 run the first pins and Ctrl+↑↓ move a pin (see `pins_ui`).

pub mod app_pins;
mod exec;
mod import;
mod item;
pub mod opts;
mod pinned;
mod pins_ui;
pub mod providers;
mod query;
mod rank;
mod store;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use crate::config::Config;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::image::Pixels;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::widgets::ui::{self, TextField};
use crate::widgets::{Btn, Env, Kind, Mods, Note};
use crate::{app, theme};
use item::{Action, Done, Icon, Item, More};
use opts::Opts;
use pinned::pinnable;
use pins_ui::{PinDrag, Step};
use providers::{At, Cx, Provider};
use query::Query;

const WIDTH: f32 = 600.0;
const DETAILS_W: f32 = 260.0;
const FIELD_H: f32 = 40.0;
const ROW_H: f32 = 40.0;
const VISIBLE: usize = 9;
const LIST_MAX: usize = 60;
const FOOT_H: f32 = 34.0;
const MORE_W: f32 = 300.0;
const MORE_ROW: f32 = 32.0;
/// The scope chip is its name plus this.
const CHIP_PAD: f32 = 40.0;
const ICON_PX: u32 = 32;
const KEY_PREFIX: &str = "launch:";
const DOUBLE_CLICK_MS: u128 = 450;

/// Shortcuts a `More` can carry (`More::keys`).
pub const SHORTCUTS: [&str; 6] = ["Ctrl+Enter", "Ctrl+Shift+Enter", "Ctrl+Shift+E", "Ctrl+Shift+C", "Ctrl+Delete", "Ctrl+Shift+D"];

/// Kept for the whole run: providers (and their caches), fetched icons and the store.
#[derive(Default)]
struct Shared {
    providers: Vec<Box<dyn Provider>>,
    store: Option<store::BarStore>,
    icons: HashMap<String, Pixels>,
    requested: HashSet<String>,
    ready: HashMap<&'static str, (String, Vec<Item>)>,
    /// Generation of the Bar that is alive, if any (see `Drop for Bar`).
    open: Option<u64>,
    next_gen: u64,
    last_text: String,
    /// The window in front before the bar opened (paste targets it).
    prev: isize,
}

impl Shared {
    fn ensure(&mut self) {
        if self.providers.is_empty() {
            self.providers = providers::all();
        }
        if self.store.is_none() {
            self.store = Some(store::load());
        }
    }
}

thread_local! {
    static SHARED: RefCell<Shared> = RefCell::new(Shared::default());
    static CLEAR_ARMED: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    static IMPORT_SUMMARY: RefCell<Option<String>> = const { RefCell::new(None) };
    static ACTIVE_HOTKEY: std::cell::Cell<Option<opts::Hotkey>> = const { std::cell::Cell::new(None) };
}

/// The dock reports which chord it could register (Customize shows it).
pub fn set_active_hotkey(k: Option<opts::Hotkey>) {
    ACTIVE_HOTKEY.with(|c| c.set(k));
}

pub fn active_hotkey() -> Option<opts::Hotkey> {
    ACTIVE_HOTKEY.with(|c| c.get())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn with_cx<R>(s: &mut Shared, cfg: &Config, opts: &Opts, f: impl FnOnce(&mut Vec<Box<dyn Provider>>, &Cx) -> R) -> R {
    s.ensure();
    let Shared { providers, store, ready, .. } = s;
    let empty = store::BarStore::default();
    let cx = Cx { store: store.as_ref().unwrap_or(&empty), opts, cfg, now: now(), ready };
    f(providers, &cx)
}

/// Opens the Command Bar (hotkey or widget), or closes it when it is open.
pub fn open(cfg: &Config) {
    open_with(cfg, None);
}

/// Opens at `text` or on a page (pinned items that need the bar).
fn open_with(cfg: &Config, start: Option<Action>) {
    let opts = Opts::read(cfg);
    let was_open = SHARED.with(|s| s.borrow().open.is_some());
    if was_open && start.is_none() {
        panel::close();
        return;
    }
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        s.ensure();
        s.prev = unsafe { GetForegroundWindow() }.0 as isize;
        s.providers.iter_mut().for_each(|p| p.warm());
    });
    let mut bar = Bar::new(cfg.clone(), opts.clone());
    if let Some(a) = start {
        let _ = bar.perform(a);
    }
    match opts.place {
        opts::Place::Widget => panel::open(Kind::Search, Box::new(bar)),
        opts::Place::Mouse => panel::open_modal(Box::new(bar)),
    }
}

/// The hotkey: like `open`, unless a fullscreen app is in front and the setting says so.
pub fn hotkey(cfg: &Config) {
    if Opts::read(cfg).ignore_fullscreen && exec::fullscreen_busy() {
        return;
    }
    open(cfg);
}

/// Runs pinned item `i` (Win+Ctrl+Alt+1..9) without showing the bar when it can.
pub fn run_pin(i: usize, cfg: &Config) {
    let pin = SHARED.with(|s| {
        let mut s = s.borrow_mut();
        s.ensure();
        s.store.as_ref().and_then(|st| st.pins.get(i).cloned())
    });
    let Some(pin) = pin else { return };
    SHARED.with(|s| {
        if let Some(st) = s.borrow_mut().store.as_mut() {
            st.record_use(&pin.id, now());
            store::save(st);
        }
    });
    let pin_item = Item::new(pin.id.clone(), pin.title.clone(), pin.subtitle.clone(), pin.icon.clone(), pin.action.clone());
    match pin.action {
        // Stored actions come from a file: anything elevated or provider-specific asks first.
        a @ (Action::Run { admin: true, .. } | Action::Call { .. }) => open_confirm(cfg, pin_item, &format!("Run \u{201c}{}\u{201d}?", pin.title), a),
        Action::Confirm { prompt, then } => open_confirm(cfg, pin_item, &prompt, *then),
        a => headless(a, cfg),
    }
}

/// Opens the bar on one row that asks `prompt`; Enter runs `then`.
fn open_confirm(cfg: &Config, item: Item, prompt: &str, then: Action) {
    let opts = Opts::read(cfg);
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        s.ensure();
        s.prev = unsafe { GetForegroundWindow() }.0 as isize;
    });
    let mut bar = Bar::new(cfg.clone(), opts.clone());
    bar.frozen = true;
    bar.confirm = Some((item.id.clone(), prompt.to_string(), then));
    bar.hits = vec![item];
    bar.sel = 0;
    match opts.place {
        opts::Place::Widget => panel::open(Kind::Search, Box::new(bar)),
        opts::Place::Mouse => panel::open_modal(Box::new(bar)),
    }
}

/// Runs an action with no bar open; anything that needs the bar opens it.
fn headless(a: Action, cfg: &Config) {
    match a {
        Action::Open(t) => app::defer(move || exec::shell("open", &t, "")),
        Action::Run { exe, args, admin } => app::defer(move || exec::run(&exe, &args, admin)),
        Action::Reveal(p) => app::defer(move || exec::reveal(&p)),
        Action::Copy(t) | Action::Paste(t) => {
            ui::copy_text(&t);
        }
        // `run_pin` sends Call and Confirm to `open_confirm`; they never reach here.
        Action::Call { .. } | Action::Confirm { .. } => {}
        other => open_with(cfg, Some(other)),
    }
}

/// Ids of the providers, their names, icons and aliases, for Customize.
pub fn providers_info(cfg: &Config) -> Vec<(&'static str, &'static str, &'static str, Option<String>)> {
    let opts = Opts::read(cfg);
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        s.ensure();
        s.providers.iter().map(|p| (p.id(), p.name(), p.icon(), opts.aliases.get(p.id()).cloned().or(p.alias().map(str::to_string)))).collect()
    })
}

/// Customize's Clear history button: the first click arms it, the second (within 5 s) clears.
/// Returns true when it cleared.
pub fn clear_history_click() -> bool {
    let armed = CLEAR_ARMED.with(|c| c.get().is_some_and(|t| t.elapsed().as_secs() < 5));
    if armed {
        CLEAR_ARMED.with(|c| c.set(None));
        clear_history();
        return true;
    }
    CLEAR_ARMED.with(|c| c.set(Some(Instant::now())));
    false
}

/// True while Clear history waits for its second click.
pub fn clear_armed() -> bool {
    CLEAR_ARMED.with(|c| c.get().is_some_and(|t| t.elapsed().as_secs() < 5))
}

/// Forgets history, recent items and launch counts; pins stay.
fn clear_history() {
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        s.ensure();
        if let Some(st) = s.store.as_mut() {
            st.clear_history();
            store::save(st);
        }
    });
}

/// What the last Command Palette import did (Customize shows it).
pub fn import_summary() -> Option<String> {
    IMPORT_SUMMARY.with(|s| s.borrow().clone())
}

/// Imports pinned apps, aliases, history and preferences from the PowerToys Command
/// Palette. Call from a deferred context: it builds the app index (COM, ~100 ms).
pub fn import_command_palette() {
    let summary = match import::read_files() {
        None => "Command Palette settings were not found".to_string(),
        Some((settings, state)) => {
            let defaults = SHARED.with(|s| {
                let mut s = s.borrow_mut();
                s.ensure();
                s.providers.iter().filter_map(|p| p.alias().map(|a| (p.id().to_string(), a.to_string()))).collect()
            });
            let plan = import::plan(&settings, &state, &defaults);
            apply_import(plan)
        }
    };
    IMPORT_SUMMARY.with(|s| *s.borrow_mut() = Some(summary));
}

fn apply_import(plan: import::Plan) -> String {
    // One-off, user-asked import: waiting here is fine, but COM must not change the UI thread.
    let index = if plan.apps.is_empty() { Vec::new() } else { std::thread::spawn(crate::shell::index::build).join().unwrap_or_default() };
    let mut pinned = 0;
    let mut missing = 0;
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        s.ensure();
        let Some(st) = s.store.as_mut() else { return };
        for name in &plan.apps {
            match index.iter().find(|e| e.name.eq_ignore_ascii_case(name)) {
                Some(e) if !st.is_pinned(&e.target) => {
                    let pin = store::Pin { id: e.target.clone(), title: e.name.clone(), subtitle: "App".into(), icon: Icon::shell(&e.target, "apps"), provider: "apps".into(), action: Action::Open(e.target.clone()), app: String::new() };
                    if st.toggle_pin(pin) {
                        pinned += 1;
                    } else {
                        missing += 1;
                    }
                }
                Some(_) => {}
                None => missing += 1,
            }
        }
        for cmd in plan.history.iter().rev() {
            if !st.history.contains(cmd) {
                st.record_command(cmd);
            }
        }
        st.imported = true;
        store::save(st);
    });
    let (aliases, opts) = (plan.aliases.clone(), plan.opts.clone());
    if !aliases.is_empty() || opts.is_some() {
        app::update_config(move |c| {
            let mut o = Opts::read(c);
            for (pid, a) in aliases {
                o.aliases.insert(pid, a);
            }
            if let Some(ch) = opts {
                ch.apply(&mut o);
            }
            c.set_opt(opts::KEY, &o.sanitized());
        });
    }
    let mut parts = vec![format!("{pinned} pinned"), format!("{} commands", plan.history.len())];
    if !plan.aliases.is_empty() {
        parts.push(format!("{} aliases", plan.aliases.len()));
    }
    if missing + plan.skipped > 0 {
        parts.push(format!("{} not found", missing + plan.skipped));
    }
    if let Some(k) = plan.hotkey {
        parts.push(format!("its shortcut {k} was not taken over"));
    }
    parts.join(", ")
}

fn icon_key(target: &str) -> String {
    format!("{KEY_PREFIX}{target}")
}

/// A page the user opened, and what to go back to.
struct Frame {
    provider: &'static str,
    path: String,
    title: String,
    text: String,
    scope: Option<&'static str>,
}

enum Entry {
    Act(More),
    Pin(bool),
    Move(Step),
    Forget,
    Details,
}

struct MoreMenu {
    entries: Vec<Entry>,
    sel: usize,
    /// Where it was right-clicked open; None when the keyboard opened it.
    at: Option<Pt>,
}

/// A menu of `size` with a corner at the pointer `at`, flipped and kept inside the card `r`.
fn menu_at_pointer(r: Rect, at: Pt, size: (f32, f32)) -> Rect {
    let (w, h) = size;
    let x = if at.x + w <= r.right() - 4.0 { at.x } else { at.x - w };
    let y = if at.y + h <= r.bottom() - 4.0 { at.y } else { at.y - h };
    Rect::new(x.min(r.right() - 4.0 - w).max(r.x + 4.0), y.min(r.bottom() - 4.0 - h).max(r.y + 4.0), w, h)
}

struct Bar {
    cfg: Config,
    opts: Opts,
    field: TextField,
    /// The mouse is held on the search box: true while moving it extends the selection.
    selecting: Option<bool>,
    field_clicks: ui::DoubleClick<()>,
    scope: Option<&'static str>,
    pages: Vec<Frame>,
    hits: Vec<Item>,
    sel: usize,
    top: usize,
    hover: Option<usize>,
    more: Option<MoreMenu>,
    /// (item id, prompt, action) of a row asking to confirm.
    confirm: Option<(String, String, Action)>,
    details: bool,
    last_click: Option<(String, Instant)>,
    /// The pointer is on the hovered row's pin button.
    hover_pin: bool,
    /// A pinned row held with the mouse, to drag it to another place.
    drag_pin: Option<PinDrag>,
    /// Said in the footer until the selection or the text changes.
    notice: Option<&'static str>,
    /// Showing one row from outside (a pinned item asking to confirm) until the user types.
    frozen: bool,
    gen: u64,
}

impl Drop for Bar {
    /// The panel host may drop a Bar without showing it (a request within 300 ms of a
    /// close), so "open" is cleared here rather than only in `closed`.
    fn drop(&mut self) {
        SHARED.with(|s| {
            if let Ok(mut s) = s.try_borrow_mut() {
                if s.open == Some(self.gen) {
                    s.open = None;
                }
            }
        });
    }
}

impl Bar {
    fn new(cfg: Config, opts: Opts) -> Self {
        let mut field = TextField::new(false);
        if opts.keep_query {
            field.set(&SHARED.with(|s| s.borrow().last_text.clone()));
        }
        let details = opts.details;
        let mut b = Bar { cfg, opts, field, selecting: None, field_clicks: Default::default(), scope: None, pages: Vec::new(), hits: Vec::new(), sel: 0, top: 0, hover: None, more: None, confirm: None, details, last_click: None, hover_pin: false, drag_pin: None, notice: None, frozen: false, gen: 0 };
        b.gen = SHARED.with(|s| {
            let mut s = s.borrow_mut();
            s.next_gen += 1;
            s.open = Some(s.next_gen);
            s.next_gen
        });
        b.detect_alias();
        // Text carried over from last time is selected: typing replaces it.
        b.field.select_all();
        b.refresh();
        b
    }

    fn at(&self) -> At {
        At { scope: self.scope, page: self.pages.last().map(|f| (f.provider, f.path.clone())) }
    }

    fn query(&self) -> Query {
        Query { raw: self.field.text.clone(), text: self.field.text.trim().to_string(), scope: self.scope }
    }

    /// Turns a typed alias into a scope ("=" → Calculator), removing it from the text.
    fn detect_alias(&mut self) {
        if self.scope.is_some() || !self.pages.is_empty() {
            return;
        }
        let opts = self.opts.clone();
        let aliases = SHARED.with(|s| {
            let mut s = s.borrow_mut();
            s.ensure();
            providers::aliases(&s.providers, &opts)
        });
        if let Some((id, rest)) = query::split_alias(&self.field.text, &aliases) {
            self.scope = Some(id);
            self.field.set(&rest);
        }
    }

    fn refresh(&mut self) {
        if self.frozen {
            return;
        }
        let keep = self.hits.get(self.sel).map(|h| h.id.clone());
        let (at, q, opts, cfg) = (self.at(), self.query(), &self.opts, &self.cfg);
        self.hits = SHARED.with(|s| with_cx(&mut s.borrow_mut(), cfg, opts, |ps, cx| providers::collect(ps, &at, &q, cx, LIST_MAX)));
        self.sel = keep.and_then(|id| self.hits.iter().position(|h| h.id == id)).unwrap_or(self.sel).min(self.hits.len().saturating_sub(1));
        if self.confirm.as_ref().is_some_and(|(id, _, _)| self.hits.get(self.sel).map(|h| &h.id) != Some(id)) {
            self.confirm = None;
        }
        self.scroll_to_sel();
        self.request_icons();
    }

    fn edited(&mut self) {
        self.frozen = false;
        self.sel = 0;
        self.top = 0;
        self.confirm = None;
        self.more = None;
        self.notice = None;
        self.drag_pin = None;
        self.detect_alias();
        self.refresh();
    }

    fn scroll_to_sel(&mut self) {
        if self.sel < self.top {
            self.top = self.sel;
        } else if self.sel >= self.top + VISIBLE {
            self.top = self.sel + 1 - VISIBLE;
        }
        self.top = self.top.min(self.hits.len().saturating_sub(VISIBLE));
    }

    fn select(&mut self, i: usize) {
        self.sel = i.min(self.hits.len().saturating_sub(1));
        self.confirm = None;
        self.notice = None;
        self.scroll_to_sel();
    }

    fn request_icons(&self) {
        for h in self.hits.iter().skip(self.top).take(VISIBLE) {
            if let Icon::Shell { target, .. } = &h.icon {
                let key = icon_key(target);
                let fresh = SHARED.with(|s| s.borrow_mut().requested.insert(key.clone()));
                if fresh {
                    crate::shell::icons::request(key, target.clone(), ICON_PX);
                }
            }
        }
    }

    /// Runs the selected item's primary action (or its confirmed one).
    fn launch(&mut self, i: usize) -> Reply {
        let Some(hit) = self.hits.get(i).cloned() else { return Reply::None };
        if let Some((id, _, then)) = self.confirm.take() {
            if id == hit.id {
                return self.launch_action(&hit, then);
            }
        }
        let a = hit.action.clone();
        self.launch_action(&hit, a)
    }

    fn launch_action(&mut self, hit: &Item, a: Action) -> Reply {
        let leaves = !matches!(a, Action::SetQuery(_) | Action::Page { .. } | Action::Confirm { .. });
        if leaves {
            SHARED.with(|s| {
                if let Some(st) = s.borrow_mut().store.as_mut() {
                    if hit.learn {
                        st.record_use(&hit.id, now());
                        if pinnable(hit) {
                            st.record_recent(store::Pin::of(hit));
                        }
                    }
                    if hit.provider == "run" && matches!(a, Action::Run { .. }) {
                        st.record_command(&hit.title);
                    }
                    store::save(st);
                }
            });
        }
        if let Action::Confirm { prompt, then } = a {
            self.confirm = Some((hit.id.clone(), prompt, *then));
            return Reply::Redraw;
        }
        self.perform(a)
    }

    fn perform(&mut self, a: Action) -> Reply {
        match a {
            Action::Open(t) => {
                app::defer(move || exec::shell("open", &t, ""));
                Reply::Close
            }
            Action::Run { exe, args, admin } => {
                app::defer(move || exec::run(&exe, &args, admin));
                Reply::Close
            }
            Action::Reveal(p) => {
                app::defer(move || exec::reveal(&p));
                Reply::Close
            }
            Action::Copy(t) => {
                ui::copy_text(&t);
                Reply::Close
            }
            Action::Paste(t) => {
                ui::copy_text(&t);
                let prev = SHARED.with(|s| s.borrow().prev);
                app::defer(move || exec::paste_into(prev));
                Reply::Close
            }
            Action::SetQuery(t) => {
                self.scope = None;
                self.field.set(&t);
                self.edited();
                Reply::Redraw
            }
            Action::Page { provider, path, title } => {
                let Some(pid) = SHARED.with(|s| s.borrow().providers.iter().map(|p| p.id()).find(|id| *id == provider)) else { return Reply::None };
                self.pages.push(Frame { provider: pid, path, title, text: std::mem::take(&mut self.field.text), scope: self.scope.take() });
                self.field.set("");
                self.edited();
                Reply::Redraw
            }
            Action::Call { provider, op } => {
                let (opts, cfg) = (&self.opts, &self.cfg);
                let done = SHARED.with(|s| with_cx(&mut s.borrow_mut(), cfg, opts, |ps, cx| ps.iter_mut().find(|p| p.id() == provider).map(|p| p.act(&op, cx))));
                match done {
                    Some(Done::Close) => Reply::Close,
                    Some(Done::Refresh) => {
                        self.refresh();
                        Reply::Redraw
                    }
                    Some(Done::Then(next)) => match next {
                        Action::Confirm { prompt, then } => {
                            if let Some(h) = self.hits.get(self.sel) {
                                self.confirm = Some((h.id.clone(), prompt, *then));
                            }
                            Reply::Redraw
                        }
                        other => self.perform(other),
                    },
                    None => Reply::None,
                }
            }
            Action::Confirm { prompt, then } => {
                if let Some(h) = self.hits.get(self.sel) {
                    self.confirm = Some((h.id.clone(), prompt, *then));
                }
                Reply::Redraw
            }
        }
    }

    fn back(&mut self) -> bool {
        if let Some(f) = self.pages.pop() {
            self.field.set(&f.text);
            self.scope = f.scope;
            self.edited();
            return true;
        }
        if self.scope.take().is_some() {
            self.edited();
            return true;
        }
        false
    }

    fn open_more(&mut self) -> Reply {
        let Some(h) = self.hits.get(self.sel) else { return Reply::None };
        let mut entries: Vec<Entry> = h.more.iter().cloned().map(Entry::Act).collect();
        entries.extend(self.pin_entries(h));
        if !h.details.is_empty() {
            entries.push(Entry::Details);
        }
        self.more = Some(MoreMenu { entries, sel: 0, at: None });
        Reply::Redraw
    }

    fn pick_more(&mut self, i: usize) -> Reply {
        let Some(m) = self.more.take() else { return Reply::None };
        let Some(h) = self.hits.get(self.sel).cloned() else { return Reply::Redraw };
        match m.entries.into_iter().nth(i) {
            Some(Entry::Act(more)) => self.launch_action(&h, more.action),
            Some(Entry::Pin(_)) => self.toggle_pin(),
            Some(Entry::Move(step)) => self.move_selected(step),
            Some(Entry::Forget) => self.forget_selected(),
            Some(Entry::Details) => {
                self.details = !self.details;
                Reply::Redraw
            }
            None => Reply::Redraw,
        }
    }

    fn shortcut(&mut self, combo: &str) -> Reply {
        let Some(h) = self.hits.get(self.sel).cloned() else { return Reply::None };
        match h.more.iter().find(|m| m.keys == Some(combo)) {
            Some(m) => self.launch_action(&h, m.action.clone()),
            None => Reply::None,
        }
    }

    fn show_details(&self) -> bool {
        self.details && self.hits.get(self.sel).is_some_and(|h| !h.details.is_empty())
    }

    fn list_top(r: Rect) -> f32 {
        r.y + ui::PAD + FIELD_H + 8.0
    }

    fn row_rect(&self, r: Rect, i: usize) -> Rect {
        Rect::new(r.x + 8.0, Self::list_top(r) + (i - self.top) as f32 * ROW_H, WIDTH - 16.0, ROW_H)
    }

    fn row_at(&self, r: Rect, at: Pt) -> Option<usize> {
        (self.top..self.hits.len().min(self.top + VISIBLE)).find(|&i| self.row_rect(r, i).contains(at))
    }

    /// Row height of the actions menu, less than usual when a short bar has many actions.
    fn more_row(&self, r: Rect) -> f32 {
        let n = self.more.as_ref().map_or(0, |m| m.entries.len()).max(1) as f32;
        MORE_ROW.min((r.h - 16.0) / n)
    }

    fn more_rect(&self, r: Rect) -> Rect {
        let n = self.more.as_ref().map(|m| m.entries.len()).unwrap_or(0) as f32;
        let h = n * self.more_row(r) + 8.0;
        if let Some(at) = self.more.as_ref().and_then(|m| m.at) {
            return menu_at_pointer(r, at, (MORE_W, h));
        }
        let row = self.row_rect(r, self.sel.max(self.top));
        let list_bottom = Self::list_top(r) + self.visible_rows() as f32 * ROW_H;
        let y = if row.bottom() + h <= list_bottom.max(r.bottom() - FOOT_H) { row.bottom() } else { (row.y - h).max(r.y + 4.0) };
        Rect::new(r.x + WIDTH - MORE_W - 12.0, y, MORE_W, h)
    }

    fn more_at(&self, r: Rect, at: Pt) -> Option<usize> {
        let m = self.more.as_ref()?;
        let mr = self.more_rect(r);
        let row = self.more_row(r);
        (0..m.entries.len()).find(|&i| Rect::new(mr.x + 4.0, mr.y + 4.0 + i as f32 * row, mr.w - 8.0, row).contains(at))
    }

    fn visible_rows(&self) -> usize {
        self.hits.len().clamp(1, VISIBLE)
    }

    fn chip(&self) -> Option<(String, String)> {
        if let Some(f) = self.pages.last() {
            return Some(("chevron_left".into(), f.title.clone()));
        }
        let id = self.scope?;
        SHARED.with(|s| s.borrow().providers.iter().find(|p| p.id() == id).map(|p| (p.icon().to_string(), p.name().to_string())))
    }

    /// Where the search box sits, beside the scope chip when there is one.
    fn field_rect(r: Rect, chip_w: Option<f32>) -> Rect {
        let used = chip_w.map_or(0.0, |w| w + 6.0);
        Rect::new(r.x + ui::PAD + used, r.y + ui::PAD, WIDTH - 2.0 * ui::PAD - used, FIELD_H)
    }

    /// The search box and the caret position under `at`.
    fn field_at(&self, r: Rect, at: Pt, env: &Env) -> (Rect, usize) {
        let chip = self.chip().map(|(_, name)| env.measure(&name, Font::Text, ui::SMALL, 500) + CHIP_PAD);
        let field = Self::field_rect(r, chip);
        (field, self.field.index_at(field, at.x, |s| env.measure(s, Font::Text, ui::BODY, 400)))
    }

    fn placeholder(&self) -> &'static str {
        if !self.pages.is_empty() {
            "Filter"
        } else if self.scope.is_some() {
            "Type here"
        } else {
            "Search apps, settings, files, commands…"
        }
    }

    fn draw_row(&self, cv: &mut Canvas, rr: Rect, i: usize, h: &Item, env: &Env) {
        let t = env.t;
        if i == self.sel {
            cv.fill_rrect(rr, theme::RADIUS_SM, t.accent_soft);
        } else if self.hover == Some(i) {
            cv.fill_rrect(rr, theme::RADIUS_SM, t.surface3);
        }
        let ic = Rect::new(rr.x + 8.0, rr.cy() - 12.0, 24.0, 24.0);
        let symbol = match &h.icon {
            Icon::Symbol(name) => Some(name.as_str()),
            Icon::Shell { target, fallback } => {
                let key = icon_key(target);
                let drawn = SHARED.with(|s| match s.borrow().icons.get(&key) {
                    Some(px) => {
                        cv.image(&key, px, ic, 5.0);
                        true
                    }
                    None => false,
                });
                (!drawn).then_some(fallback.as_str())
            }
        };
        if let Some(name) = symbol {
            cv.icon(name, ic.cx(), ic.cy(), 20.0, t.text2, false);
        }
        let asking = self.confirm.as_ref().filter(|(id, _, _)| *id == h.id && i == self.sel);
        let (title, title_c, sub) = match asking {
            Some((_, prompt, _)) => (prompt.as_str(), t.danger, "Enter to confirm · Esc to cancel".to_string()),
            None => (h.title.as_str(), t.text, self.row_subtitle(i, h)),
        };
        // The pin button's column is kept on every row, so the categories line up.
        let slot = pins_ui::SLOT;
        let dw = (cv.measure(&sub, Font::Text, ui::SMALL, 400) + 8.0).min(rr.w * 0.45);
        cv.text(title, Rect::new(rr.x + 42.0, rr.y, rr.w - 50.0 - dw - slot, rr.h), ui::BODY, 500, title_c, Align::Leading);
        cv.text(&sub, Rect::new(rr.right() - dw - 6.0 - slot, rr.y, dw, rr.h), ui::SMALL, 400, t.text3, Align::Trailing);
        if asking.is_none() && pinnable(h) {
            self.draw_pin_slot(cv, rr, i, h, env);
        }
        if self.starts_section(i) {
            cv.fill_rrect(Rect::new(rr.x + 8.0, rr.y, rr.w - 16.0, 1.0), 0.0, t.line);
        }
    }

    fn draw_more(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let Some(m) = &self.more else { return };
        let t = env.t;
        let mr = self.more_rect(r);
        cv.fill_rrect(mr, theme::RADIUS_SM, t.surface_solid);
        cv.stroke_rrect(mr.inset(0.5, 0.5), theme::RADIUS_SM, t.line_strong, 1.0);
        for (i, e) in m.entries.iter().enumerate() {
            let row = self.more_row(r);
            let rr = Rect::new(mr.x + 4.0, mr.y + 4.0 + i as f32 * row, mr.w - 8.0, row);
            if i == m.sel {
                cv.fill_rrect(rr, theme::RADIUS_SM, t.accent_soft);
            }
            let (label, keys) = match e {
                Entry::Act(more) => (more.label.as_str(), more.keys.unwrap_or("")),
                Entry::Pin(true) => ("Unpin from home", "Ctrl+P"),
                Entry::Pin(false) => ("Pin to home", "Ctrl+P"),
                Entry::Move(step) => (step.label(), step.keys()),
                Entry::Forget => ("Remove from recent", "Ctrl+Delete"),
                Entry::Details => (if self.details { "Hide details" } else { "Show details" }, "Ctrl+D"),
            };
            let kw = cv.measure(keys, Font::Text, ui::SMALL, 400) + 6.0;
            cv.text(label, Rect::new(rr.x + 10.0, rr.y, rr.w - kw - 20.0, rr.h), ui::BODY, 400, t.text, Align::Leading);
            cv.text(keys, Rect::new(rr.right() - kw - 8.0, rr.y, kw, rr.h), ui::SMALL, 400, t.text3, Align::Trailing);
        }
    }

    fn draw_details(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let Some(h) = self.hits.get(self.sel) else { return };
        let x = r.x + WIDTH;
        cv.fill_rrect(Rect::new(x, r.y + ui::PAD, 1.0, r.h - 2.0 * ui::PAD), 0.0, env.t.line);
        let area = Rect::new(x + 12.0, Self::list_top(r), DETAILS_W - 24.0, r.h);
        ui::title(cv, Rect::new(area.x, area.y, area.w, 24.0), &h.title, env);
        let mut y = area.y + 32.0;
        for (label, value) in &h.details {
            if y + 40.0 > r.bottom() - FOOT_H {
                break;
            }
            ui::caption(cv, Rect::new(area.x, y, area.w, 16.0), label, env);
            ui::body(cv, Rect::new(area.x, y + 16.0, area.w, 20.0), value, env);
            y += 42.0;
        }
    }

    fn footer(&self) -> String {
        if let Some(notice) = self.notice {
            return notice.to_string();
        }
        let mut parts = Vec::new();
        if let Some(h) = self.hits.get(self.sel) {
            let verb = if self.confirm.is_some() { "Confirm" } else { h.action.verb() };
            parts.push(format!("Enter {verb}"));
            parts.push("Ctrl+K More".to_string());
            parts.extend(self.pin_hints(h));
        }
        let back = !self.pages.is_empty() || self.scope.is_some();
        parts.push(if back && self.opts.esc == opts::Esc::ClearThenBack { "Esc Back".into() } else { "Esc Close".into() });
        parts.join(" · ")
    }

    fn click_row(&mut self, i: usize) -> Reply {
        if self.opts.double_click {
            let id = self.hits.get(i).map(|h| h.id.clone()).unwrap_or_default();
            let double = self.last_click.as_ref().is_some_and(|(j, t)| *j == id && t.elapsed().as_millis() < DOUBLE_CLICK_MS);
            self.last_click = Some((id, Instant::now()));
            if !double {
                self.select(i);
                return Reply::Redraw;
            }
        }
        self.select(i);
        self.launch(i)
    }
}

/// "Ctrl+Shift+E" style name of a key with modifiers, for `More::keys`.
fn combo(vk: VIRTUAL_KEY, mods: Mods) -> Option<String> {
    if !mods.ctrl {
        return None;
    }
    let key = match vk {
        VK_RETURN => "Enter".to_string(),
        VK_DELETE => "Delete".to_string(),
        v if (0x41..=0x5A).contains(&v.0) => char::from(v.0 as u8).to_string(),
        _ => return None,
    };
    Some(if mods.shift { format!("Ctrl+Shift+{key}") } else { format!("Ctrl+{key}") })
}

impl Panel for Bar {
    fn size(&self, _env: &Env) -> (f32, f32) {
        let w = WIDTH + if self.show_details() { DETAILS_W } else { 0.0 };
        (w, ui::PAD + FIELD_H + 8.0 + self.visible_rows() as f32 * ROW_H + FOOT_H)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let mut chip_w = None;
        if let Some((icon, name)) = self.chip() {
            let w = cv.measure(&name, Font::Text, ui::SMALL, 500) + CHIP_PAD;
            chip_w = Some(w);
            let chip = Rect::new(r.x + ui::PAD, r.y + ui::PAD + 6.0, w, FIELD_H - 12.0);
            cv.fill_rrect(chip, chip.h / 2.0, t.accent_soft);
            cv.icon(&icon, chip.x + 14.0, chip.cy(), 16.0, t.accent, false);
            cv.text(&name, Rect::new(chip.x + 26.0, chip.y, w - 30.0, chip.h), ui::SMALL, 500, t.text, Align::Leading);
        }
        self.field.draw(cv, Self::field_rect(r, chip_w), self.placeholder(), true, env);
        if self.hits.is_empty() {
            let busy = providers::searching() || SHARED.with(|s| s.borrow().providers.iter().any(|p| p.busy()));
            let msg = if busy { "Loading…" } else { "No matches" };
            ui::caption(cv, Rect::new(r.x + 20.0, Self::list_top(r), WIDTH - 40.0, ROW_H), msg, env);
        }
        for (i, h) in self.hits.iter().enumerate().skip(self.top).take(VISIBLE) {
            self.draw_row(cv, self.row_rect(r, i), i, h, env);
        }
        if self.hits.len() > VISIBLE {
            let track_h = VISIBLE as f32 * ROW_H;
            let thumb_h = (track_h * VISIBLE as f32 / self.hits.len() as f32).max(20.0);
            let y = Self::list_top(r) + (track_h - thumb_h) * self.top as f32 / (self.hits.len() - VISIBLE) as f32;
            cv.fill_rrect(Rect::new(r.x + WIDTH - 6.0, y, 3.0, thumb_h), 1.5, t.line_strong);
        }
        if self.show_details() {
            self.draw_details(cv, r, env);
        }
        let foot = Rect::new(r.x + ui::PAD, r.bottom() - 30.0, WIDTH - 2.0 * ui::PAD, 22.0);
        ui::caption(cv, foot, &self.footer(), env);
        self.draw_more(cv, r, env);
    }

    fn press(&mut self, at: Pt, r: Rect, env: &Env) -> Reply {
        self.selecting = None;
        self.drag_pin = None;
        if self.more.is_some() {
            return Reply::None;
        }
        self.grab_pin(at, r);
        let (field, i) = self.field_at(r, at, env);
        if !field.contains(at) {
            return Reply::None;
        }
        // A double-click selects a word; otherwise dragging selects from where it started.
        let word = self.field_clicks.click(());
        if word {
            self.field.select_word(i);
        } else {
            self.field.move_to(i, false);
        }
        self.selecting = Some(!word);
        Reply::Redraw
    }

    fn drag(&mut self, at: Pt, r: Rect, env: &Env) -> Reply {
        if self.drag_pin.is_some() {
            return self.drag_pinned(at, r);
        }
        if self.selecting != Some(true) {
            return Reply::None;
        }
        let (_, i) = self.field_at(r, at, env);
        Reply::redraw(self.field.move_to(i, true))
    }

    fn cancel(&mut self, _env: &Env) -> Reply {
        self.selecting = None;
        self.drag_pin = None;
        Reply::None
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        // The release that ends a selection is not also a click on whatever is under it.
        if self.selecting.take().is_some() && btn == Btn::Left {
            return Reply::None;
        }
        // Nor is the release that ends dragging a pin.
        if self.drag_pin.take().is_some_and(|d| d.moved) && btn == Btn::Left {
            return Reply::Redraw;
        }
        if self.more.is_some() {
            return match self.more_at(r, at) {
                Some(i) if btn == Btn::Left => self.pick_more(i),
                _ => {
                    self.more = None;
                    Reply::Redraw
                }
            };
        }
        match (btn, self.row_at(r, at)) {
            (Btn::Left, Some(i)) if self.on_pin_button(r, i, at) => {
                self.select(i);
                self.toggle_pin()
            }
            (Btn::Left, Some(i)) => self.click_row(i),
            (Btn::Right, Some(i)) => {
                self.select(i);
                let reply = self.open_more();
                if let Some(m) = self.more.as_mut() {
                    m.at = Some(at);
                }
                reply
            }
            (Btn::Left, None) if self.chip().is_some() && at.y < r.y + ui::PAD + FIELD_H && at.x < r.x + 120.0 => Reply::redraw(self.back()),
            _ => Reply::None,
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        if let (Some(p), true) = (at, self.more.is_some()) {
            if let Some(i) = self.more_at(r, p) {
                let changed = self.more.as_ref().is_some_and(|m| m.sel != i);
                if let Some(m) = self.more.as_mut() {
                    m.sel = i;
                }
                return Reply::redraw(changed);
            }
        }
        let h = at.and_then(|p| self.row_at(r, p));
        let on_pin = h.zip(at).is_some_and(|(i, p)| self.on_pin_button(r, i, p));
        let changed = h != self.hover || on_pin != self.hover_pin;
        self.hover = h;
        self.hover_pin = on_pin;
        Reply::redraw(changed)
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        if self.hits.len() <= VISIBLE {
            return Reply::None;
        }
        let max = self.hits.len() - VISIBLE;
        let before = self.top;
        self.top = if delta > 0.0 { self.top.saturating_sub(3) } else { (self.top + 3).min(max) };
        self.sel = self.sel.clamp(self.top, self.top + VISIBLE - 1);
        if before != self.top {
            self.request_icons();
        }
        Reply::redraw(before != self.top)
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        let vk = VIRTUAL_KEY(vk);
        if let Some(m) = self.more.as_mut() {
            let n = m.entries.len().max(1);
            return match vk {
                VK_DOWN => {
                    m.sel = (m.sel + 1) % n;
                    Reply::Redraw
                }
                VK_UP => {
                    m.sel = (m.sel + n - 1) % n;
                    Reply::Redraw
                }
                VK_RETURN => {
                    let i = m.sel;
                    self.pick_more(i)
                }
                VK_ESCAPE | VK_LEFT => {
                    self.more = None;
                    Reply::Redraw
                }
                _ if mods.ctrl && vk == VK_K => {
                    self.more = None;
                    Reply::Redraw
                }
                _ => Reply::Redraw,
            };
        }
        if let Some(reply) = self.pin_key(vk, mods) {
            return reply;
        }
        let n = self.hits.len();
        let editing = vk == VK_DELETE && (self.field.selection().is_some() || self.field.caret < self.field.text.len());
        if let Some(c) = combo(vk, mods).filter(|_| !editing) {
            match c.as_str() {
                "Ctrl+K" => return self.open_more(),
                "Ctrl+P" => return self.toggle_pin(),
                "Ctrl+D" => {
                    self.details = !self.details;
                    return Reply::Redraw;
                }
                s if SHORTCUTS.contains(&s) => {
                    let r = self.shortcut(s);
                    if r != Reply::None {
                        return r;
                    }
                }
                _ => {}
            }
        }
        match vk {
            VK_DOWN if n > 0 => {
                self.select((self.sel + 1) % n);
                self.request_icons();
                Reply::Redraw
            }
            VK_UP if n > 0 => {
                self.select((self.sel + n - 1) % n);
                self.request_icons();
                Reply::Redraw
            }
            VK_NEXT if n > 0 => {
                self.select(self.sel + VISIBLE);
                self.request_icons();
                Reply::Redraw
            }
            VK_PRIOR if n > 0 => {
                self.select(self.sel.saturating_sub(VISIBLE));
                self.request_icons();
                Reply::Redraw
            }
            VK_RETURN => self.launch(self.sel),
            VK_TAB => match self.hits.get(self.sel).map(|h| h.action.clone()) {
                Some(Action::SetQuery(t)) => self.perform(Action::SetQuery(t)),
                _ => Reply::Redraw,
            },
            VK_ESCAPE => {
                if self.confirm.take().is_some() {
                    return Reply::Redraw;
                }
                if self.opts.esc == opts::Esc::Close {
                    return Reply::Close;
                }
                if !self.field.text.is_empty() {
                    self.field.set("");
                    self.edited();
                    return Reply::Redraw;
                }
                if self.back() {
                    return Reply::Redraw;
                }
                Reply::Close
            }
            VK_BACK if self.field.text.is_empty() => Reply::redraw(self.back()),
            _ => {
                let before = self.field.text.clone();
                if !self.field.key(vk.0, mods) {
                    return Reply::None;
                }
                // Moving or selecting leaves the results and the picked row alone.
                if self.field.text != before {
                    self.edited();
                }
                Reply::Redraw
            }
        }
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        if self.more.is_some() {
            return Reply::None;
        }
        if self.field.char(c) {
            self.edited();
            Reply::Redraw
        } else {
            Reply::None
        }
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        if let Note::Event(Event::Icon { key, pixels: Some(px) }) = n {
            if key.starts_with(KEY_PREFIX) {
                SHARED.with(|s| s.borrow_mut().icons.insert(key.clone(), px.clone()));
                return Reply::Redraw;
            }
        }
        if let Note::Event(Event::Data { kind: Kind::Search, data }) = n {
            if let Some(a) = data.downcast_ref::<providers::Async>() {
                SHARED.with(|s| s.borrow_mut().ready.insert(a.provider, (a.key.clone(), a.items.clone())));
                self.refresh();
                return Reply::Redraw;
            }
        }
        if matches!(n, Note::Tick) && self.pages.last().is_some() {
            self.refresh();
            return Reply::Redraw;
        }
        let changed = SHARED.with(|s| s.borrow_mut().providers.iter_mut().fold(false, |acc, p| p.notify(n) | acc));
        if changed {
            self.refresh();
            return Reply::Redraw;
        }
        Reply::None
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        let f = self.pages.last()?;
        SHARED.with(|s| s.borrow().providers.iter().find(|p| p.id() == f.provider).and_then(|p| p.page_tick_ms(&f.path)))
    }

    fn closed(&mut self, _env: &Env) {
        let text = if self.pages.is_empty() && self.scope.is_none() { self.field.text.clone() } else { String::new() };
        // Icons are small; keep the ones shown, but let a later open retry failed requests.
        SHARED.with(|s| {
            let mut s = s.borrow_mut();
            if s.open == Some(self.gen) {
                s.open = None;
            }
            s.last_text = text;
            s.ready.clear();
            providers::reset();
            let shown: HashSet<String> = s.icons.keys().cloned().collect();
            s.requested.retain(|k| shown.contains(k));
            if s.icons.len() > 300 {
                s.icons.clear();
                s.requested.clear();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos() {
        let ctrl = Mods { shift: false, ctrl: true };
        let both = Mods { shift: true, ctrl: true };
        assert_eq!(combo(VK_RETURN, ctrl).as_deref(), Some("Ctrl+Enter"));
        assert_eq!(combo(VK_E, both).as_deref(), Some("Ctrl+Shift+E"));
        assert_eq!(combo(VK_K, ctrl).as_deref(), Some("Ctrl+K"));
        assert_eq!(combo(VK_RETURN, Mods { shift: false, ctrl: false }), None);
        for s in SHORTCUTS {
            assert!(s.starts_with("Ctrl+"));
        }
    }
}
