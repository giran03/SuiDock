//! Clipboard history widget (P2): captures text and image clips while present in the
//! dock (`shell::clips`) and opens a searchable popover with pin, delete and copy-back.

use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_BACK, VK_RETURN};

use super::{icon_cell, ui, Btn, Env, Kind, Mods, Note, Widget};
use crate::app;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::shell::clips::{self, Clip};
use crate::theme;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipsCfg {
    pub persist: bool,
    pub max_items: usize,
    pub clear_on_exit: bool,
}

impl Default for ClipsCfg {
    fn default() -> Self {
        ClipsCfg {
            persist: false,
            max_items: 30,
            clear_on_exit: false,
        }
    }
}

impl ClipsCfg {
    pub fn clamped_max(&self) -> usize {
        self.max_items.clamp(10, 100)
    }
}

pub fn create(_kind: Kind) -> Box<dyn Widget> {
    Box::new(Clipboard { handle: None, count: 0, clear_on_exit: false })
}

pub struct Clipboard {
    handle: Option<clips::Handle>,
    count: usize,
    clear_on_exit: bool,
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        if self.clear_on_exit {
            clips::clear_unpinned();
        }
    }
}

impl Widget for Clipboard {
    fn kind(&self) -> Kind {
        Kind::Clipboard
    }

    fn attach(&mut self, env: &Env) {
        let cfg: ClipsCfg = env.cfg.opt(Kind::Clipboard.id());
        self.clear_on_exit = cfg.clear_on_exit;
        self.handle = Some(clips::acquire(cfg.persist, cfg.clear_on_exit));
        self.count = clips::count().min(cfg.clamped_max());
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        icon_cell(env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        cv.icon("content_paste", r.cx(), r.cy(), env.icon, env.t.icon(), false);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn == Btn::Left {
            panel::open(Kind::Clipboard, Box::new(ClipsPanel::new(env)));
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        Some(if self.count == 0 {
            "Clipboard history (empty)".to_string()
        } else {
            format!("Clipboard history ({} item{})", self.count, if self.count == 1 { "" } else { "s" })
        })
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Event(Event::Data { kind: Kind::Clipboard, .. }) => {
                let cfg: ClipsCfg = env.cfg.opt(Kind::Clipboard.id());
                self.count = clips::count().min(cfg.clamped_max());
                true
            }
            Note::Setting => {
                let cfg: ClipsCfg = env.cfg.opt(Kind::Clipboard.id());
                self.clear_on_exit = cfg.clear_on_exit;
                clips::set_persist(cfg.persist);
                false
            }
            _ => false,
        }
    }
}

const W: f32 = 340.0;
const ROW: f32 = 40.0;
const VIEW_H: f32 = 280.0;

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Row(usize),
    Pin(usize),
    Del(usize),
    Persist,
    Clear,
    Undo,
}

struct ClipsPanel {
    items: Vec<Clip>,
    query: ui::TextField,
    scroll: ui::Scroll,
    hover: Option<Hit>,
    persist: bool,
    max_items: usize,
    /// What was removed last, until the panel closes.
    removed: Vec<Clip>,
}

impl ClipsPanel {
    fn load_items(max_items: usize) -> Vec<Clip> {
        let mut v = clips::snapshot();
        v.truncate(max_items);
        v
    }

    fn new(env: &Env) -> Self {
        let cfg: ClipsCfg = env.cfg.opt(Kind::Clipboard.id());
        let max_items = cfg.clamped_max();
        ClipsPanel {
            items: Self::load_items(max_items),
            query: ui::TextField::new(false),
            scroll: ui::Scroll::default(),
            hover: None,
            persist: cfg.persist,
            max_items,
            removed: Vec::new(),
        }
    }

    /// Reads the list again, keeping the scroll position inside it.
    fn reload(&mut self) {
        self.items = Self::load_items(self.max_items);
        let total = self.filtered().len() as f32 * ROW;
        self.scroll.clamp(total, VIEW_H);
    }

    fn undo(&mut self) -> Reply {
        if self.removed.is_empty() {
            return Reply::None;
        }
        clips::restore(std::mem::take(&mut self.removed));
        self.hover = None;
        self.reload();
        Reply::Redraw
    }

    fn can_clear(&self) -> bool {
        self.items.iter().any(|c| !c.pinned)
    }

    fn undo_rect(r: Rect) -> Rect {
        Rect::new(r.right() - ui::PAD - 28.0, r.y + 10.0, 28.0, 28.0)
    }

    fn filtered(&self) -> Vec<&Clip> {
        self.items.iter().filter(|c| c.matches(&self.query.text)).collect()
    }

    fn list_rect(r: Rect) -> Rect {
        Rect::new(r.x + ui::PAD, r.y + 84.0, r.w - 2.0 * ui::PAD, VIEW_H)
    }

    fn persist_rect(r: Rect) -> Rect {
        Rect::new(r.x + ui::PAD, r.bottom() - 40.0, r.w - 2.0 * ui::PAD - 40.0, 28.0)
    }

    fn clear_rect(r: Rect) -> Rect {
        Rect::new(r.right() - ui::PAD - 28.0, r.bottom() - 40.0, 28.0, 28.0)
    }

    fn hit(&self, p: Pt, r: Rect) -> Option<Hit> {
        if Self::persist_rect(r).contains(p) {
            return Some(Hit::Persist);
        }
        if !self.removed.is_empty() && Self::undo_rect(r).contains(p) {
            return Some(Hit::Undo);
        }
        if self.can_clear() && Self::clear_rect(r).contains(p) {
            return Some(Hit::Clear);
        }
        let lr = Self::list_rect(r);
        if !lr.contains(p) {
            return None;
        }
        let list = self.filtered();
        let rel_y = p.y - lr.y + self.scroll.offset;
        let idx = (rel_y / ROW).floor() as isize;
        if idx < 0 || (idx as usize) >= list.len() {
            return None;
        }
        let i = idx as usize;
        let rr = Rect::new(lr.x, lr.y + i as f32 * ROW - self.scroll.offset, lr.w, ROW);
        let del_r = Rect::new(rr.right() - 26.0, rr.cy() - 12.0, 24.0, 24.0);
        let pin_r = Rect::new(rr.right() - 52.0, rr.cy() - 12.0, 24.0, 24.0);
        if del_r.contains(p) {
            Some(Hit::Del(i))
        } else if pin_r.contains(p) {
            Some(Hit::Pin(i))
        } else {
            Some(Hit::Row(i))
        }
    }
}

impl Panel for ClipsPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (W, 84.0 + VIEW_H + 50.0)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        ui::title(cv, Rect::new(x, r.y + 12.0, w, 24.0), "Clipboard", env);
        self.query.draw(cv, Rect::new(x, r.y + 42.0, w, 32.0), "Search clips...", true, env);

        let lr = Self::list_rect(r);
        let list = self.filtered();
        cv.clip(lr);
        if list.is_empty() {
            ui::caption(cv, Rect::new(lr.x, lr.y + 8.0, lr.w, 24.0), if self.items.is_empty() { "Nothing copied yet" } else { "No matches" }, env);
        } else {
            for (i, c) in list.iter().enumerate() {
                let rr = Rect::new(lr.x, lr.y + i as f32 * ROW - self.scroll.offset, lr.w, ROW - 2.0);
                if rr.bottom() < lr.y || rr.y > lr.bottom() {
                    continue;
                }
                let row_hovered = matches!(self.hover, Some(Hit::Row(hi) | Hit::Pin(hi) | Hit::Del(hi)) if hi == i);
                ui::hover_fill(cv, rr, row_hovered, env);
                let mut tx = rr.x + 8.0;
                if let Some(px) = &c.thumb {
                    let key = format!("clip:{}", c.id);
                    cv.image(&key, px, Rect::new(tx, rr.cy() - 12.0, 24.0, 24.0), 4.0);
                    tx += 30.0;
                }
                let preview = c.preview();
                let tw = (rr.right() - 56.0 - tx).max(20.0);
                cv.text(&preview, Rect::new(tx, rr.y, tw, rr.h), ui::BODY, 400, t.text, Align::Leading);
                let pin_r = Rect::new(rr.right() - 52.0, rr.cy() - 12.0, 24.0, 24.0);
                let del_r = Rect::new(rr.right() - 26.0, rr.cy() - 12.0, 24.0, 24.0);
                if c.pinned || row_hovered {
                    ui::icon_button(cv, pin_r, "push_pin", c.pinned, self.hover == Some(Hit::Pin(i)), env);
                }
                if row_hovered {
                    ui::icon_button(cv, del_r, "close", false, self.hover == Some(Hit::Del(i)), env);
                }
            }
        }
        cv.unclip();

        ui::divider(cv, x, lr.bottom() + 6.0, w, env);
        let pr = Self::persist_rect(r);
        cv.text("Save text history", Rect::new(pr.x, pr.y, pr.w - 42.0, pr.h), ui::SMALL + 0.5, 500, t.text2, Align::Leading);
        ui::toggle(cv, pr, self.persist, env);
        if self.can_clear() {
            ui::icon_button(cv, Self::clear_rect(r), "delete_sweep", false, self.hover == Some(Hit::Clear), env);
        }
        if !self.removed.is_empty() {
            ui::icon_button(cv, Self::undo_rect(r), "undo", false, self.hover == Some(Hit::Undo), env);
        }
        // Last, so it lies over the list.
        let row_button = |i: usize, back: f32| {
            let y = lr.y + i as f32 * ROW - self.scroll.offset + (ROW - 2.0) / 2.0;
            Rect::new(lr.right() - back, y - 12.0, 24.0, 24.0)
        };
        let tip = match self.hover {
            Some(Hit::Clear) => Some((Self::clear_rect(r), "Clear unpinned")),
            Some(Hit::Undo) => Some((Self::undo_rect(r), "Undo (Ctrl+Z)")),
            Some(Hit::Pin(i)) => list.get(i).map(|c| (row_button(i, 52.0), if c.pinned { "Unpin" } else { "Pin" })),
            Some(Hit::Del(i)) => Some((row_button(i, 26.0), "Remove")),
            _ => None,
        };
        if let Some((button, label)) = tip {
            ui::tip(cv, button, label, r, env);
        }
    }

    fn press(&mut self, at: Pt, r: Rect, _env: &Env) -> Reply {
        let lr = Self::list_rect(r);
        let total = self.filtered().len() as f32 * ROW;
        Reply::redraw(self.scroll.press(at, lr, None, total))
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
        match self.hit(at, r) {
            Some(Hit::Persist) => {
                self.persist = !self.persist;
                let p = self.persist;
                clips::set_persist(p);
                app::update_config(move |c| {
                    let mut cfg: ClipsCfg = c.opt(Kind::Clipboard.id());
                    cfg.persist = p;
                    c.set_opt(Kind::Clipboard.id(), &cfg);
                });
                Reply::Redraw
            }
            Some(Hit::Undo) => self.undo(),
            Some(Hit::Clear) => {
                // Everything, not only what the panel lists.
                self.removed = clips::snapshot().into_iter().filter(|c| !c.pinned).collect();
                clips::clear_unpinned();
                self.hover = None;
                self.reload();
                Reply::Redraw
            }
            Some(Hit::Pin(i)) => {
                if let Some(id) = self.filtered().get(i).map(|c| c.id) {
                    clips::toggle_pin(id);
                    self.reload();
                }
                Reply::Redraw
            }
            Some(Hit::Del(i)) => {
                if let Some(clip) = self.filtered().get(i).map(|c| (*c).clone()) {
                    clips::remove(clip.id);
                    self.removed = vec![clip];
                    self.reload();
                }
                Reply::Redraw
            }
            Some(Hit::Row(i)) => {
                if let Some(id) = self.filtered().get(i).map(|c| c.id) {
                    app::defer(move || clips::copy_clip(id));
                    return Reply::Close;
                }
                Reply::None
            }
            None => Reply::None,
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(p, r));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        let total = self.filtered().len() as f32 * ROW;
        Reply::redraw(self.scroll.wheel(delta, total, VIEW_H))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        if vk == VK_RETURN.0 {
            // The first match, as the Command Bar does.
            if let Some(id) = self.filtered().first().map(|c| c.id) {
                app::defer(move || clips::copy_clip(id));
                return Reply::Close;
            }
            return Reply::None;
        }
        if mods.ctrl && vk == u16::from(b'Z') && !self.removed.is_empty() {
            return self.undo();
        }
        // Backspace is always taken here, even with nothing left to delete.
        if self.query.key(vk, mods) || vk == VK_BACK.0 {
            self.scroll.reset();
            return Reply::Redraw;
        }
        Reply::None
    }

    fn char(&mut self, ch: char, _env: &Env) -> Reply {
        if self.query.char(ch) {
            self.scroll.reset();
            return Reply::Redraw;
        }
        Reply::None
    }

    fn notify(&mut self, n: &Note, env: &Env) -> Reply {
        if matches!(n, Note::Event(Event::Data { kind: Kind::Clipboard, .. })) {
            let cfg: ClipsCfg = env.cfg.opt(Kind::Clipboard.id());
            self.max_items = cfg.clamped_max();
            self.reload();
            return Reply::Redraw;
        }
        Reply::None
    }
}

/// Touch `theme` so imports stay clean when tweaking radii.
#[allow(dead_code)]
const _R: f32 = theme::RADIUS_SM;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_cfg_defaults_and_serde() {
        let def = ClipsCfg::default();
        assert!(!def.persist);
        assert_eq!(def.max_items, 30);
        assert!(!def.clear_on_exit);
        assert_eq!(ClipsCfg { max_items: 2, ..Default::default() }.clamped_max(), 10);
        assert_eq!(ClipsCfg { max_items: 500, ..Default::default() }.clamped_max(), 100);

        let c = ClipsCfg { persist: true, max_items: 50, clear_on_exit: true };
        let v = serde_json::to_value(&c).unwrap();
        let b: ClipsCfg = serde_json::from_value(v).unwrap();
        assert_eq!(b, c);

        let partial: ClipsCfg = serde_json::from_str(r#"{"persist":true}"#).unwrap();
        assert!(partial.persist);
        assert_eq!(partial.max_items, 30);
        assert!(!partial.clear_on_exit);
    }
}
