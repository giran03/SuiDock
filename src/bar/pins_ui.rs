//! The bar's handling of pins and recents: the pin button on a row, reordering by keyboard
//! or dragging, Ctrl+1..9, and what their rows show.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::item::{Item, Mark};
use super::pinned::pinnable;
use super::{store, Bar, Entry, SHARED};
use crate::dock::panel::Reply;
use crate::render::{Canvas, Pt, Rect};
use crate::theme;
use crate::widgets::{Env, Mods};

/// Width kept at a row's right end for its pin button.
pub const SLOT: f32 = 28.0;
/// Pointer travel before a held pinned row starts to move.
const DRAG_SLOP: f32 = 5.0;
/// Pins reachable with Ctrl+1..9 (and the optional global shortcuts).
const NUMBERED: usize = 9;

/// Where a pin moves in the order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Up,
    Down,
    Top,
    Bottom,
}

impl Step {
    pub fn label(self) -> &'static str {
        match self {
            Step::Up => "Move pin up",
            Step::Down => "Move pin down",
            Step::Top => "Move pin to top",
            Step::Bottom => "Move pin to bottom",
        }
    }

    pub fn keys(self) -> &'static str {
        match self {
            Step::Up => "Ctrl+↑",
            Step::Down => "Ctrl+↓",
            Step::Top => "Ctrl+Shift+↑",
            Step::Bottom => "Ctrl+Shift+↓",
        }
    }

    /// The new position of a pin at `at` among `n`, or None when it cannot move that way.
    fn target(self, at: usize, n: usize) -> Option<usize> {
        let last = n.checked_sub(1)?;
        match self {
            Step::Up | Step::Top if at == 0 => None,
            Step::Down | Step::Bottom if at >= last => None,
            Step::Up => Some(at - 1),
            Step::Down => Some(at + 1),
            Step::Top => Some(0),
            Step::Bottom => Some(last),
        }
    }
}

pub struct PinDrag {
    id: String,
    from: Pt,
    pub moved: bool,
}

/// The pin number a key asks for: Ctrl+1..9, as 0..8.
fn number_key(vk: VIRTUAL_KEY, mods: Mods) -> Option<usize> {
    if !mods.ctrl || mods.shift || !(VK_1.0..=VK_9.0).contains(&vk.0) {
        return None;
    }
    Some(usize::from(vk.0 - VK_1.0))
}

fn move_step(vk: VIRTUAL_KEY, mods: Mods) -> Option<Step> {
    if !mods.ctrl {
        return None;
    }
    match vk {
        VK_UP => Some(if mods.shift { Step::Top } else { Step::Up }),
        VK_DOWN => Some(if mods.shift { Step::Bottom } else { Step::Down }),
        _ => None,
    }
}

/// Runs `f` on the store and saves it when `f` says it changed.
fn change_store(f: impl FnOnce(&mut store::BarStore) -> bool) -> bool {
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        let Some(st) = s.store.as_mut() else { return false };
        let changed = f(st);
        if changed {
            store::save(st);
        }
        changed
    })
}

/// Position of a pin and how many there are.
fn place(id: &str) -> Option<(usize, usize)> {
    SHARED.with(|s| s.borrow().store.as_ref().and_then(|st| st.pin_index(id).map(|i| (i, st.pins.len()))))
}

impl Bar {
    /// On the unscoped page with nothing typed, where pins keep their order.
    fn at_home(&self) -> bool {
        !self.frozen && self.scope.is_none() && self.pages.is_empty() && self.field.text.trim().is_empty()
    }

    /// The pin position of row `i` on the home page, where pins are the first rows.
    fn home_pin(&self, i: usize) -> Option<usize> {
        let h = self.hits.get(i)?;
        (self.at_home() && h.mark == Mark::Pinned).then_some(i)
    }

    pub(super) fn toggle_pin(&mut self) -> Reply {
        let Some(h) = self.hits.get(self.sel).cloned() else { return Reply::None };
        if !pinnable(&h) {
            return Reply::None;
        }
        let at = self.sel;
        let was = place(&h.id).is_some();
        let changed = change_store(|st| {
            let before = st.pins.len();
            st.toggle_pin(store::Pin::of(&h));
            st.pins.len() != before
        });
        self.confirm = None;
        self.refresh();
        if !changed {
            self.notice = Some("Pins are full. Unpin one first");
        } else if was && self.at_home() {
            // The row left the pins: stay at its place instead of following it down.
            self.select(at);
            self.request_icons();
        }
        Reply::Redraw
    }

    pub(super) fn move_selected(&mut self, step: Step) -> Reply {
        let Some(id) = self.home_pin(self.sel).map(|i| self.hits[i].id.clone()) else { return Reply::None };
        let Some(to) = place(&id).and_then(|(at, n)| step.target(at, n)) else { return Reply::Redraw };
        self.move_to(&id, to);
        Reply::Redraw
    }

    /// Puts the pin `id` at position `to`; the selection stays on it.
    fn move_to(&mut self, id: &str, to: usize) -> bool {
        if !change_store(|st| st.move_pin(id, to)) {
            return false;
        }
        self.confirm = None;
        self.refresh();
        self.select_id(id);
        true
    }

    fn select_id(&mut self, id: &str) {
        if let Some(i) = self.hits.iter().position(|h| h.id == id) {
            self.select(i);
        }
        self.request_icons();
    }

    pub(super) fn forget_selected(&mut self) -> Reply {
        let Some(id) = self.hits.get(self.sel).filter(|h| h.mark == Mark::Recent).map(|h| h.id.clone()) else { return Reply::None };
        change_store(|st| st.forget_recent(&id));
        let at = self.sel;
        self.confirm = None;
        self.refresh();
        self.select(at);
        self.request_icons();
        Reply::Redraw
    }

    /// Keys for pins and recents; None leaves the key to the rest of the bar.
    pub(super) fn pin_key(&mut self, vk: VIRTUAL_KEY, mods: Mods) -> Option<Reply> {
        if !self.at_home() {
            return None;
        }
        if let Some(n) = number_key(vk, mods) {
            // A row that is asking to confirm waits for Enter: a held key must not answer it.
            if self.home_pin(n).is_none() || (self.sel == n && self.confirm.is_some()) {
                return Some(Reply::None);
            }
            self.select(n);
            self.request_icons();
            return Some(self.launch(n));
        }
        if let Some(step) = move_step(vk, mods) {
            // On other rows Ctrl+arrows select as the plain arrows do.
            return self.home_pin(self.sel).map(|_| self.move_selected(step));
        }
        if vk != VK_DELETE || !mods.ctrl || mods.shift || self.field.selection().is_some() || self.field.caret < self.field.text.len() {
            return None;
        }
        // A provider's own Ctrl+Delete action comes first.
        let own = self.hits.get(self.sel).is_none_or(|h| h.mark != Mark::Recent || h.more.iter().any(|m| m.keys == Some("Ctrl+Delete")));
        (!own).then(|| self.forget_selected())
    }

    /// Rows of the actions menu about pins and recents.
    pub(super) fn pin_entries(&self, h: &Item) -> Vec<Entry> {
        let mut out = Vec::new();
        if !pinnable(h) {
            return out;
        }
        let at = place(&h.id);
        out.push(Entry::Pin(at.is_some()));
        if let (Some((at, n)), true) = (at, self.at_home()) {
            out.extend([Step::Up, Step::Down, Step::Top].into_iter().filter(|s| s.target(at, n).is_some()).map(Entry::Move));
        }
        if h.mark == Mark::Recent {
            out.push(Entry::Forget);
        }
        out
    }

    /// Footer hints for the selected row.
    pub(super) fn pin_hints(&self, h: &Item) -> Vec<String> {
        let mut out = Vec::new();
        if pinnable(h) {
            let pinned = place(&h.id).is_some();
            out.push(if pinned { "Ctrl+P Unpin".to_string() } else { "Ctrl+P Pin".to_string() });
            if pinned && self.home_pin(self.sel).is_some() {
                out.push("Ctrl+↑↓ Move".to_string());
            }
        }
        out
    }

    pub(super) fn row_subtitle(&self, i: usize, h: &Item) -> String {
        if let Some(n) = self.home_pin(i).filter(|n| *n < NUMBERED) {
            let key = format!("Ctrl+{}", n + 1);
            return if h.subtitle.is_empty() { key } else { format!("{key} · {}", h.subtitle) };
        }
        match h.mark {
            Mark::Recent if h.subtitle.is_empty() => "Recent".to_string(),
            Mark::Recent => format!("Recent · {}", h.subtitle),
            _ => h.subtitle.clone(),
        }
    }

    /// True for the first row after the pins or after the recents on the home page.
    pub(super) fn starts_section(&self, i: usize) -> bool {
        i > self.top && self.at_home() && self.hits.get(i - 1).zip(self.hits.get(i)).is_some_and(|(a, b)| a.mark != b.mark)
    }

    fn pin_button(rr: Rect) -> Rect {
        Rect::new(rr.right() - SLOT - 2.0, rr.cy() - 13.0, 26.0, 26.0)
    }

    pub(super) fn on_pin_button(&self, r: Rect, i: usize, at: Pt) -> bool {
        let Some(h) = self.hits.get(i) else { return false };
        let asking = self.sel == i && self.confirm.as_ref().is_some_and(|(id, _, _)| *id == h.id);
        pinnable(h) && !asking && Self::pin_button(self.row_rect(r, i)).contains(at)
    }

    /// The pin button on the hovered row; otherwise a mark on pinned and recent rows.
    pub(super) fn draw_pin_slot(&self, cv: &mut Canvas, rr: Rect, i: usize, h: &Item, env: &Env) {
        let t = env.t;
        let b = Self::pin_button(rr);
        let pinned = h.mark == Mark::Pinned || place(&h.id).is_some();
        if self.hover == Some(i) {
            let over = self.hover_pin;
            if over {
                cv.fill_rrect(b, theme::RADIUS_SM, t.surface2);
            }
            cv.icon("keep", b.cx(), b.cy(), 16.0, if pinned || over { t.accent } else { t.text2 }, pinned);
        } else if pinned {
            cv.icon("keep", b.cx(), b.cy(), 14.0, t.accent, true);
        } else if h.mark == Mark::Recent {
            cv.icon("history", b.cx(), b.cy(), 14.0, t.text3, false);
        }
    }

    /// A press on a pinned home row may become a drag.
    pub(super) fn grab_pin(&mut self, at: Pt, r: Rect) {
        let row = self.row_at(r, at).filter(|&i| !self.on_pin_button(r, i, at));
        if let Some(i) = row.and_then(|i| self.home_pin(i)) {
            self.drag_pin = Some(PinDrag { id: self.hits[i].id.clone(), from: at, moved: false });
        }
    }

    /// Moves the held pin to the row under the pointer, scrolling at the list's ends.
    pub(super) fn drag_pinned(&mut self, at: Pt, r: Rect) -> Reply {
        let Some(d) = self.drag_pin.as_mut() else { return Reply::None };
        if !d.moved && (at.y - d.from.y).abs() < DRAG_SLOP {
            return Reply::None;
        }
        let first = !d.moved;
        d.moved = true;
        let id = d.id.clone();
        if first {
            self.hover = None;
            self.select_id(&id);
        }
        let below = at.y - Self::list_top(r);
        let target = if below < 0.0 { self.top.saturating_sub(1) } else { self.top + ((below / super::ROW_H) as usize).min(super::VISIBLE) };
        let moved = place(&id).is_some_and(|(_, n)| self.move_to(&id, target.min(n - 1)));
        Reply::redraw(first || moved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Mods = Mods { shift: false, ctrl: true };
    const BOTH: Mods = Mods { shift: true, ctrl: true };
    const NONE: Mods = Mods { shift: false, ctrl: false };

    #[test]
    fn steps_stay_inside_the_pins() {
        assert_eq!(Step::Up.target(0, 3), None);
        assert_eq!(Step::Top.target(0, 3), None);
        assert_eq!(Step::Up.target(2, 3), Some(1));
        assert_eq!(Step::Down.target(2, 3), None);
        assert_eq!(Step::Down.target(0, 3), Some(1));
        assert_eq!(Step::Top.target(2, 3), Some(0));
        assert_eq!(Step::Bottom.target(0, 3), Some(2));
        assert_eq!(Step::Down.target(0, 0), None);
    }

    #[test]
    fn keys_for_numbers_and_moves() {
        assert_eq!(number_key(VK_1, CTRL), Some(0));
        assert_eq!(number_key(VK_9, CTRL), Some(8));
        assert_eq!(number_key(VK_0, CTRL), None);
        assert_eq!(number_key(VK_1, NONE), None);
        assert_eq!(number_key(VK_1, BOTH), None);
        assert_eq!(move_step(VK_UP, CTRL), Some(Step::Up));
        assert_eq!(move_step(VK_DOWN, BOTH), Some(Step::Bottom));
        assert_eq!(move_step(VK_UP, NONE), None);
    }
}
