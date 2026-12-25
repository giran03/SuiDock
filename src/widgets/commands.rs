//! Commands: a user list of programs to run in one click (`cfg.opt("commands")`). The panel
//! lists them and has a small form to add more; admin entries use the "runas" verb.

use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_RETURN, VK_TAB};

use super::{icon_cell, ui, Btn, Env, Kind, Mods, Widget};
use crate::app;
use crate::dock::panel::{self, Panel, Reply};
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::shell::launch;

const MAX_COMMANDS: usize = 30;
const VISIBLE_ROWS: usize = 6;
const PANEL_W: f32 = 320.0;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Command {
    pub name: String,
    pub icon: String,
    pub command: String,
    pub args: String,
    pub admin: bool,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Opts {
    #[serde(default)]
    list: Vec<Command>,
}

impl Default for Opts {
    fn default() -> Self {
        let c = |name: &str, icon: &str, command: &str| Command { name: name.into(), icon: icon.into(), command: command.into(), ..Default::default() };
        Opts { list: vec![c("Terminal", "terminal", "wt.exe"), c("Explorer", "folder_open", "explorer.exe"), c("Task Manager", "monitor_heart", "taskmgr.exe")] }
    }
}

/// The user's configured commands (read-only, for the Command Bar).
pub(crate) fn configured(cfg: &crate::config::Config) -> Vec<Command> {
    cfg.opt::<Opts>(Kind::Commands.id()).list
}

/// File and arguments for `ShellExecuteEx`. A quoted program path in `command` may carry its
/// own arguments (`"C:\Program Files\x.exe" -a`); they are put in front of `args`.
pub fn resolve(c: &Command) -> (String, String) {
    let cmd = c.command.trim();
    let args = c.args.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            let inline = rest[end + 1..].trim();
            let joined = [inline, args].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
            return (rest[..end].to_string(), joined);
        }
    }
    (cmd.to_string(), args.to_string())
}

/// Default entry name: the program's file stem.
fn stem_of(command: &str) -> String {
    let (file, _) = resolve(&Command { command: command.into(), ..Default::default() });
    let name = file.rsplit(['\\', '/']).next().unwrap_or("");
    name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name).to_string()
}

/// Builds an entry from the add form; None when the command is blank.
pub fn from_form(name: &str, command: &str, args: &str, admin: bool) -> Option<Command> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let name = match name.trim() {
        "" => stem_of(command),
        n => n.to_string(),
    };
    Some(Command { name, icon: "play_circle".into(), command: command.into(), args: args.trim().into(), admin, pinned: false })
}

// ---- widget -------------------------------------------------------------------------------

pub fn create(_kind: Kind) -> Box<dyn Widget> {
    Box::new(Commands)
}

struct Commands;

impl Commands {
    fn cell_at(at: Pt, r: Rect, env: &Env) -> usize {
        let cell = icon_cell(env).max(1.0);
        ((at.x - r.x) / cell).floor().max(0.0) as usize
    }
}

impl Widget for Commands {
    fn kind(&self) -> Kind {
        Kind::Commands
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        let cell = icon_cell(env);
        let pinned = configured(env.cfg).into_iter().filter(|c| c.pinned).count();
        let fit = ((max / cell).floor().max(1.0) as usize).min(1 + pinned);
        fit as f32 * cell
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let cell = icon_cell(env);
        cv.icon("terminal", r.x + cell * 0.5, r.cy(), env.icon, env.t.icon(), false);
        let pinned: Vec<Command> = configured(env.cfg).into_iter().filter(|c| c.pinned).collect();
        for (i, c) in pinned.iter().enumerate() {
            let x = r.x + (i + 1) as f32 * cell;
            if x + cell > r.right() + 0.5 {
                break;
            }
            let ic = if c.icon.is_empty() { "play_circle" } else { c.icon.as_str() };
            cv.icon(ic, x + cell * 0.5, r.cy(), env.icon, env.t.icon_or(env.t.accent), false);
        }
    }

    fn hover_rect(&self, at: Pt, r: Rect, env: &Env) -> Option<Rect> {
        let cell = icon_cell(env);
        let idx = Self::cell_at(at, r, env);
        let x = r.x + idx as f32 * cell;
        if x + cell <= r.right() + 0.5 {
            Some(Rect::new(x, r.y, cell, r.h))
        } else {
            Some(r)
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let idx = Self::cell_at(at, r, env);
        if idx == 0 {
            panel::open(Kind::Commands, Box::new(CmdPanel::new(env.cfg.opt::<Opts>(Kind::Commands.id()).list)));
        } else if let Some(c) = configured(env.cfg).into_iter().filter(|c| c.pinned).nth(idx - 1) {
            let (file, args) = resolve(&c);
            app::defer(move || launch::launch(&file, &args, c.admin));
        }
        false
    }

    fn tooltip(&self, at: Pt, r: Rect, env: &Env) -> Option<String> {
        let idx = Self::cell_at(at, r, env);
        if idx == 0 {
            return Some("Commands".into());
        }
        configured(env.cfg)
            .into_iter()
            .filter(|c| c.pinned)
            .nth(idx - 1)
            .map(|c| c.name)
            .or_else(|| Some("Commands".into()))
    }
}

// ---- panel --------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Run(usize),
    Pin(usize),
    Delete(usize),
    Field(usize),
    Admin,
    Add,
    Undo,
}

struct CmdPanel {
    list: Vec<Command>,
    fields: [ui::TextField; 3],
    focus: Option<usize>,
    admin: bool,
    scroll: ui::Scroll,
    hover: Option<Hit>,
    /// Why the last Add did nothing.
    refused: Option<&'static str>,
    /// The command deleted last and its place, until the panel closes.
    removed: Option<(usize, Command)>,
}

const PROGRAM: usize = 0;
const ARGS: usize = 1;
const NAME: usize = 2;
const LABELS: [&str; 3] = ["Program (e.g. wt.exe)", "Arguments (optional)", "Name (optional)"];

impl CmdPanel {
    fn new(list: Vec<Command>) -> Self {
        CmdPanel {
            list,
            fields: [ui::TextField::new(false), ui::TextField::new(false), ui::TextField::new(false)],
            focus: Some(PROGRAM),
            admin: false,
            scroll: ui::Scroll::default(),
            hover: None,
            refused: None,
            removed: None,
        }
    }

    fn undo_rect(r: Rect) -> Rect {
        Rect::new(r.right() - ui::PAD - 26.0, r.y + ui::PAD - 2.0, 26.0, 26.0)
    }

    fn undo(&mut self) -> Reply {
        let Some((i, c)) = self.removed.take() else { return Reply::None };
        self.list.insert(i.min(self.list.len()), c);
        self.hover = None;
        self.persist();
        Reply::Redraw
    }

    fn view_h(&self) -> f32 {
        self.list.len().clamp(1, VISIBLE_ROWS) as f32 * ui::ROW
    }

    fn list_rect(&self, r: Rect) -> Rect {
        Rect::new(r.x + ui::PAD - 6.0, r.y + ui::PAD + 30.0, r.w - 2.0 * ui::PAD + 12.0, self.view_h())
    }

    /// Form rects: three fields, the admin toggle row and the Add button.
    fn form(&self, r: Rect) -> ([Rect; 3], Rect, Rect, f32) {
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        let div = self.list_rect(r).bottom() + 8.0;
        let mut y = div + 22.0;
        let mut f = [Rect::default(); 3];
        for slot in &mut f {
            *slot = Rect::new(x, y, w, 30.0);
            y += 36.0;
        }
        let admin = Rect::new(x, y, w, 30.0);
        let add = Rect::new(x, y + 36.0, w, 32.0);
        (f, admin, add, div)
    }

    fn hit(&self, r: Rect, at: Pt) -> Option<Hit> {
        if self.removed.is_some() && Self::undo_rect(r).contains(at) {
            return Some(Hit::Undo);
        }
        let lr = self.list_rect(r);
        if lr.contains(at) {
            let i = ((at.y - lr.y + self.scroll.offset) / ui::ROW).floor();
            if i < 0.0 || i as usize >= self.list.len() {
                return None;
            }
            let i = i as usize;
            let row = self.row_rect(lr, i);
            return Some(if del_rect(row).contains(at) {
                Hit::Delete(i)
            } else if pin_rect(row).contains(at) {
                Hit::Pin(i)
            } else {
                Hit::Run(i)
            });
        }
        let (f, admin, add, _) = self.form(r);
        if let Some(i) = f.iter().position(|x| x.contains(at)) {
            return Some(Hit::Field(i));
        }
        if admin.contains(at) {
            return Some(Hit::Admin);
        }
        add.contains(at).then_some(Hit::Add)
    }

    fn row_rect(&self, lr: Rect, i: usize) -> Rect {
        Rect::new(lr.x, lr.y + i as f32 * ui::ROW - self.scroll.offset, lr.w, ui::ROW)
    }

    fn persist(&self) {
        let list = self.list.clone();
        app::update_config(move |c| c.set_opt(Kind::Commands.id(), &Opts { list }));
    }

    /// Adds what the form says, or notes what is missing.
    fn add(&mut self) {
        if self.list.len() >= MAX_COMMANDS {
            self.refused = Some("The list is full (30). Delete one first");
            return;
        }
        let Some(c) = from_form(&self.fields[NAME].text, &self.fields[PROGRAM].text, &self.fields[ARGS].text, self.admin) else {
            self.refused = Some("Enter a program to run");
            self.focus = Some(PROGRAM);
            return;
        };
        self.refused = None;
        self.list.push(c);
        for f in &mut self.fields {
            f.set("");
        }
        self.admin = false;
        self.focus = Some(PROGRAM);
        self.persist();
    }
}

fn del_rect(row: Rect) -> Rect {
    Rect::new(row.right() - 32.0, row.cy() - 13.0, 26.0, 26.0)
}

fn pin_rect(row: Rect) -> Rect {
    Rect::new(row.right() - 60.0, row.cy() - 13.0, 26.0, 26.0)
}

impl Panel for CmdPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (PANEL_W, ui::PAD + 30.0 + self.view_h() + 8.0 + 22.0 + 3.0 * 36.0 + 36.0 + 32.0 + ui::PAD)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        ui::title(cv, Rect::new(r.x + ui::PAD, r.y + ui::PAD, r.w - 2.0 * ui::PAD, 22.0), "Commands", env);
        let lr = self.list_rect(r);
        if self.list.is_empty() {
            cv.text("No commands yet", lr, ui::BODY, 400, env.t.text3, Align::Center);
        }
        cv.clip(lr);
        for (i, c) in self.list.iter().enumerate() {
            let row = self.row_rect(lr, i);
            if row.bottom() < lr.y || row.y > lr.bottom() {
                continue;
            }
            let hovered = matches!(self.hover, Some(Hit::Run(j) | Hit::Pin(j) | Hit::Delete(j)) if j == i);
            let detail = if c.admin { Some("admin") } else { None };
            let trim = if hovered { 60.0 } else if c.pinned { 32.0 } else { 0.0 };
            ui::row(cv, Rect { w: row.w - trim, ..row }, Some(&c.icon), &c.name, detail, hovered, env);
            if hovered || c.pinned {
                ui::icon_button(cv, pin_rect(row), "keep", c.pinned, self.hover == Some(Hit::Pin(i)), env);
            }
            if hovered {
                ui::icon_button(cv, del_rect(row), "close", false, self.hover == Some(Hit::Delete(i)), env);
            }
        }
        cv.unclip();
        let (f, admin, add, div) = self.form(r);
        ui::divider(cv, r.x + ui::PAD, div, r.w - 2.0 * ui::PAD, env);
        let heading = Rect::new(r.x + ui::PAD, div + 4.0, r.w - 2.0 * ui::PAD, 16.0);
        match self.refused {
            Some(why) => cv.text(why, heading, ui::SMALL, 500, env.t.danger, Align::Leading),
            None => ui::caption(cv, heading, "Add a command", env),
        }
        if self.removed.is_some() {
            ui::icon_button(cv, Self::undo_rect(r), "undo", false, self.hover == Some(Hit::Undo), env);
        }
        for (i, rect) in f.iter().enumerate() {
            self.fields[i].draw(cv, *rect, LABELS[i], self.focus == Some(i), env);
        }
        cv.text("Run as administrator", Rect::new(admin.x + 2.0, admin.y, admin.w - 44.0, admin.h), ui::BODY, 400, env.t.text, Align::Leading);
        ui::toggle(cv, admin, self.admin, env);
        ui::button(cv, add, "Add", Some("add"), true, self.hover == Some(Hit::Add), env);
        // Last, so it lies over the list.
        let tip = match self.hover {
            Some(Hit::Pin(i)) => self.list.get(i).map(|c| (pin_rect(self.row_rect(lr, i)), if c.pinned { "Unpin" } else { "Pin to dock" })),
            Some(Hit::Delete(i)) => Some((del_rect(self.row_rect(lr, i)), "Delete")),
            Some(Hit::Undo) => Some((Self::undo_rect(r), "Undo (Ctrl+Z)")),
            _ => None,
        };
        if let Some((button, label)) = tip {
            ui::tip(cv, button, label, r, env);
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let next = at.and_then(|p| self.hit(r, p));
        let changed = next != self.hover;
        self.hover = next;
        Reply::redraw(changed)
    }

    fn press(&mut self, at: Pt, r: Rect, _env: &Env) -> Reply {
        let lr = self.list_rect(r);
        let n = self.list.len() as f32 * ui::ROW;
        Reply::redraw(self.scroll.press(at, lr, None, n))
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
        match self.hit(r, at) {
            Some(Hit::Run(i)) => {
                let c = self.list[i].clone();
                let (file, args) = resolve(&c);
                app::defer(move || launch::launch(&file, &args, c.admin));
                Reply::Close
            }
            Some(Hit::Pin(i)) => {
                self.list[i].pinned = !self.list[i].pinned;
                self.persist();
                Reply::Redraw
            }
            Some(Hit::Delete(i)) => {
                self.removed = Some((i, self.list.remove(i)));
                self.hover = None;
                self.scroll.clamp(self.list.len() as f32 * ui::ROW, self.view_h());
                self.persist();
                Reply::Redraw
            }
            Some(Hit::Field(i)) => {
                self.focus = Some(i);
                Reply::Redraw
            }
            Some(Hit::Admin) => {
                self.admin = !self.admin;
                Reply::Redraw
            }
            Some(Hit::Add) => {
                self.add();
                Reply::Redraw
            }
            Some(Hit::Undo) => self.undo(),
            None => {
                self.focus = None;
                Reply::Redraw
            }
        }
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        let n = self.list.len() as f32 * ui::ROW;
        Reply::redraw(self.scroll.wheel(delta, n, self.view_h()))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        if vk == VK_TAB.0 {
            let next = match self.focus {
                None => 0,
                Some(i) if mods.shift => (i + 2) % 3,
                Some(i) => (i + 1) % 3,
            };
            self.focus = Some(next);
            return Reply::Redraw;
        }
        if mods.ctrl && vk == u16::from(b'Z') && self.removed.is_some() {
            return self.undo();
        }
        let Some(i) = self.focus else { return Reply::None };
        if vk == VK_RETURN.0 {
            self.add();
            return Reply::Redraw;
        }
        Reply::redraw(self.fields[i].key(vk, mods))
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        match self.focus {
            Some(i) => {
                self.refused = None;
                Reply::redraw(self.fields[i].char(c))
            }
            None => Reply::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(command: &str, args: &str) -> Command {
        Command { command: command.into(), args: args.into(), ..Default::default() }
    }

    #[test]
    fn plain_command_and_args() {
        assert_eq!(resolve(&cmd("  wt.exe ", " -d C:\\ ")), ("wt.exe".into(), "-d C:\\".into()));
        assert_eq!(resolve(&cmd("taskmgr", "")), ("taskmgr".into(), String::new()));
    }

    #[test]
    fn quoted_path_with_inline_args() {
        let (f, a) = resolve(&cmd("\"C:\\Program Files\\App\\app.exe\" --fast", "extra"));
        assert_eq!(f, "C:\\Program Files\\App\\app.exe");
        assert_eq!(a, "--fast extra");
        let (f, a) = resolve(&cmd("\"C:\\a b\\x.exe\"", ""));
        assert_eq!((f.as_str(), a.as_str()), ("C:\\a b\\x.exe", ""));
        // Unbalanced quote is passed through untouched.
        assert_eq!(resolve(&cmd("\"oops", "")).0, "\"oops");
    }

    #[test]
    fn form_validation_and_default_name() {
        assert!(from_form("x", "   ", "", false).is_none());
        let c = from_form("", "\"C:\\Tools\\my tool.exe\" -v", " a ", true).unwrap();
        assert_eq!(c.name, "my tool");
        assert_eq!(c.args, "a");
        assert!(c.admin);
        assert_eq!(from_form("Mine", "x.exe", "", false).unwrap().name, "Mine");
    }

    #[test]
    fn defaults_and_round_trip() {
        let o = Opts::default();
        assert_eq!(o.list.len(), 3);
        let s = serde_json::to_value(&o).unwrap();
        let back: Opts = serde_json::from_value(s).unwrap();
        assert_eq!(back.list, o.list);
        let empty: Opts = serde_json::from_str("{}").unwrap();
        assert!(empty.list.is_empty());
    }
}
