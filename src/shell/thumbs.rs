//! Live window previews: a panel with one DWM thumbnail per window of an app group, its
//! title under it (shown, never logged) and a close button. Click activates the window,
//! middle-click or the close button closes it. Thumbnails are registered against the panel
//! window on first draw (`env.hwnd` is the panel there), re-placed when the layout moves and
//! unregistered in `closed()`.
//!
//! The Apps widget owns a `SharedPreview`: it swaps the window list when the pointer moves to
//! another app and sets `over_icon`; the panel closes itself 400 ms after the pointer is
//! neither over it nor over a running app icon.

use std::cell::RefCell;
use std::rc::Rc;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWM_THUMBNAIL_PROPERTIES,
    DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};

use crate::app;
use crate::dock::panel::{Panel, Reply};
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::shell::launch;
use crate::widgets::{ui, Btn, Env, Mods, Note};

const TILE_W: f32 = 160.0;
const THUMB_H: f32 = 100.0;
const TITLE_H: f32 = 30.0;
const TILE_H: f32 = THUMB_H + TITLE_H;
const GAP: f32 = 8.0;
const MAX_COLS: usize = 2;
pub const MAX_WINDOWS: usize = 8;

/// What the preview shows; shared between the Apps widget and the panel.
#[derive(Debug, Default)]
pub struct Preview {
    /// Cell key of the app whose windows are shown.
    pub key: String,
    /// (window, title) pairs.
    pub wins: Vec<(isize, String)>,
    /// The panel is on screen.
    pub open: bool,
    /// The pointer is over the panel's content.
    pub inside: bool,
    /// The pointer is over a running app icon in the dock.
    pub over_icon: bool,
    /// Screen x of the middle of that app's icon, which the panel is centred on.
    pub icon_x: Option<i32>,
}

/// Time the pointer may spend outside both the icon and the panel before it closes.
const LEAVE_MS: u32 = 400;

pub type SharedPreview = Rc<RefCell<Preview>>;

struct Thumb {
    win: isize,
    id: isize,
    dest: RECT,
}

pub struct PreviewPanel {
    shared: SharedPreview,
    thumbs: RefCell<Vec<Thumb>>,
    /// Hovered tile and whether the pointer is on its close button.
    hover: Option<(usize, bool)>,
}

impl PreviewPanel {
    pub fn new(shared: SharedPreview) -> Self {
        PreviewPanel { shared, thumbs: RefCell::new(Vec::new()), hover: None }
    }

    fn count(&self) -> usize {
        self.shared.borrow().wins.len().min(MAX_WINDOWS)
    }

    fn hit(&self, at: Pt, r: Rect) -> Option<(usize, bool)> {
        (0..self.count()).find_map(|i| {
            let t = tile(r, i);
            t.contains(at).then(|| (i, close_rect(t).contains(at)))
        })
    }

    /// Registers, moves and drops DWM thumbnails so they match the current tiles.
    fn sync_thumbs(&self, r: Rect, env: &Env) {
        let wins: Vec<isize> = self.shared.borrow().wins.iter().take(MAX_WINDOWS).map(|w| w.0).collect();
        let mut thumbs = self.thumbs.borrow_mut();
        thumbs.retain(|t| {
            let keep = wins.contains(&t.win);
            if !keep {
                unsafe {
                    let _ = DwmUnregisterThumbnail(t.id);
                }
            }
            keep
        });
        for (i, win) in wins.iter().enumerate() {
            if !thumbs.iter().any(|t| t.win == *win) {
                match unsafe { DwmRegisterThumbnail(env.hwnd, HWND(*win as *mut _)) } {
                    Ok(id) => thumbs.push(Thumb { win: *win, id, dest: RECT::default() }),
                    Err(_) => continue,
                }
            }
            let Some(t) = thumbs.iter_mut().find(|t| t.win == *win) else { continue };
            let src = unsafe { DwmQueryThumbnailSourceSize(t.id) }.map(|s| (s.cx as f32, s.cy as f32)).unwrap_or((16.0, 9.0));
            let dest = to_px(fit_aspect(thumb_box(tile(r, i)), src), env.scale);
            if dest != t.dest {
                t.dest = dest;
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                    rcDestination: dest,
                    opacity: 255,
                    fVisible: true.into(),
                    fSourceClientAreaOnly: false.into(),
                    ..Default::default()
                };
                unsafe {
                    let _ = DwmUpdateThumbnailProperties(t.id, &props);
                }
            }
        }
    }

    fn should_leave(&self) -> bool {
        let s = self.shared.borrow();
        !s.inside && !s.over_icon
    }

    fn unregister_all(&self) {
        for t in self.thumbs.borrow_mut().drain(..) {
            unsafe {
                let _ = DwmUnregisterThumbnail(t.id);
            }
        }
    }
}

fn grid(n: usize) -> (usize, usize) {
    let cols = n.clamp(1, MAX_COLS);
    (cols, n.max(1).div_ceil(cols))
}

fn tile(r: Rect, i: usize) -> Rect {
    let (col, row) = (i % MAX_COLS, i / MAX_COLS);
    Rect::new(r.x + ui::PAD + col as f32 * (TILE_W + GAP), r.y + ui::PAD + row as f32 * (TILE_H + GAP), TILE_W, TILE_H)
}

fn thumb_box(t: Rect) -> Rect {
    Rect::new(t.x + 6.0, t.y + 6.0, t.w - 12.0, THUMB_H - 8.0)
}

fn close_rect(t: Rect) -> Rect {
    Rect::new(t.right() - 30.0, t.y + THUMB_H + 2.0, 26.0, 26.0)
}

/// Largest rectangle with the source's aspect ratio centred in `b`.
pub fn fit_aspect(b: Rect, src: (f32, f32)) -> Rect {
    let (sw, sh) = (src.0.max(1.0), src.1.max(1.0));
    let k = (b.w / sw).min(b.h / sh);
    let (w, h) = (sw * k, sh * k);
    Rect::new(b.x + (b.w - w) / 2.0, b.y + (b.h - h) / 2.0, w, h)
}

fn to_px(r: Rect, s: f32) -> RECT {
    RECT { left: (r.x * s).round() as i32, top: (r.y * s).round() as i32, right: ((r.x + r.w) * s).round() as i32, bottom: ((r.y + r.h) * s).round() as i32 }
}

impl Panel for PreviewPanel {
    fn glass(&self) -> bool {
        true
    }

    fn activates(&self) -> bool {
        false
    }

    fn size(&self, _env: &Env) -> (f32, f32) {
        let (cols, rows) = grid(self.count());
        (2.0 * ui::PAD + cols as f32 * TILE_W + (cols - 1) as f32 * GAP, 2.0 * ui::PAD + rows as f32 * TILE_H + (rows - 1) as f32 * GAP)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        self.shared.borrow_mut().open = true;
        self.sync_thumbs(r, env);
        let shared = self.shared.borrow();
        let registered = self.thumbs.borrow();
        for (i, (win, title)) in shared.wins.iter().take(MAX_WINDOWS).enumerate() {
            let t = tile(r, i);
            let hovered = self.hover.map(|h| h.0) == Some(i);
            ui::hover_fill(cv, t, hovered, env);
            if !registered.iter().any(|th| th.win == *win) {
                let b = thumb_box(t);
                cv.icon("web_asset", b.cx(), b.cy(), 28.0, env.t.text3, false);
            }
            let tr = Rect::new(t.x + 8.0, t.y + THUMB_H, t.w - 8.0 - 34.0, TITLE_H);
            cv.text(title, tr, ui::BODY, 400, env.t.text, Align::Leading);
            ui::icon_button(cv, close_rect(t), "close", false, self.hover == Some((i, true)), env);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        let Some((i, on_close)) = self.hit(at, r) else { return Reply::None };
        let Some(win) = self.shared.borrow().wins.get(i).map(|w| w.0) else { return Reply::None };
        match btn {
            Btn::Left if !on_close => {
                app::defer(move || launch::activate(win));
                Reply::Close
            }
            Btn::Left | Btn::Middle => {
                launch::close(win);
                Reply::None
            }
            Btn::Right => Reply::None,
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        // A change of `inside` redraws so the leave timer is re-armed or dropped.
        let inside_changed = std::mem::replace(&mut self.shared.borrow_mut().inside, at.is_some()) != at.is_some();
        let h = at.and_then(|p| self.hit(p, r));
        let changed = h != self.hover || inside_changed;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        self.should_leave().then_some(LEAVE_MS)
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        match n {
            Note::Tick if self.should_leave() => Reply::Close,
            Note::WindowsChanged if self.shared.borrow().wins.is_empty() => Reply::Close,
            Note::WindowsChanged => {
                self.hover = None;
                Reply::Redraw
            }
            _ => Reply::None,
        }
    }

    fn anchor_x(&self) -> Option<i32> {
        self.shared.borrow().icon_x
    }

    fn closed(&mut self, _env: &Env) {
        self.unregister_all();
        let mut s = self.shared.borrow_mut();
        s.open = false;
        s.inside = false;
        s.over_icon = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_fit() {
        let b = Rect::new(0.0, 0.0, 160.0, 90.0);
        let r = fit_aspect(b, (1920.0, 1080.0));
        assert!((r.w - 160.0).abs() < 1e-3 && (r.h - 90.0).abs() < 1e-3);
        let r = fit_aspect(b, (100.0, 200.0));
        assert!((r.h - 90.0).abs() < 1e-3 && (r.w - 45.0).abs() < 1e-3 && (r.x - 57.5).abs() < 1e-3);
    }

    #[test]
    fn grid_shape() {
        assert_eq!(grid(0), (1, 1));
        assert_eq!(grid(1), (1, 1));
        assert_eq!(grid(3), (2, 2));
        assert_eq!(grid(8), (2, 4));
    }
}
