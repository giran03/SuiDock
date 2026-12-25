//! Tooltip window: an opaque Sui surface card with one line of text, shown beside the dock.

use windows::core::{w, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::Edge;
use crate::render::text::{Align, Font};
use crate::render::{canvas, Gpu, Rect, Surface};
use crate::theme::{self, Tokens};

/// Space left and right of the text, DIPs.
const PAD: f32 = 10.0;
/// Distance to the dock, and the least distance to the monitor's edges, DIPs.
const GAP: f32 = 6.0;
const MAX_TEXT: f32 = 420.0;
const HINT_SIZE: f32 = 11.0;
/// Splits a tooltip into its text and a quieter second line.
pub const HINT_SEP: char = '\u{1f}';

/// Widest text, DIPs, whose card still fits on `monitor`.
fn max_text_width(monitor: RECT, scale: f32) -> f32 {
    let room = (monitor.right - monitor.left) as f32 / scale - 2.0 * (PAD + GAP);
    // Whole DIPs, so rounding the card up to pixels cannot overshoot.
    room.floor().clamp(0.0, MAX_TEXT)
}

/// Top-left of a `size` px card centred on `anchor.0` beside the dock edge `anchor.1`,
/// moved as far as needed to stay on `monitor` and never onto a neighbouring one.
fn place(anchor: (i32, i32), size: (i32, i32), edge: Edge, monitor: RECT, scale: f32) -> (i32, i32) {
    let gap = (GAP * scale) as i32;
    let ((x, edge_y), (w, h)) = (anchor, size);
    let y = match edge {
        Edge::Bottom => edge_y - h - gap,
        Edge::Top => edge_y + gap,
    };
    // A card larger than the monitor keeps its leading edge visible.
    let fit = |at: i32, len: i32, lo: i32, hi: i32| at.min(hi - len).max(lo);
    (
        fit(x - w / 2, w, monitor.left + gap, monitor.right - gap),
        fit(y, h, monitor.top, monitor.bottom),
    )
}

pub struct Popup {
    hwnd: HWND,
    surface: Surface,
    visible: bool,
    last_key: Option<(String, u32, u32, u32, i32, i32)>,
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

impl Popup {
    pub fn create(gpu: &Gpu) -> Result<Popup> {
        unsafe {
            let inst = GetModuleHandleW(None)?;
            let class = w!("SuiDock.Tooltip");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                hInstance: inst.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                Some(inst.into()),
                None,
            )?;
            let surface = Surface::new(gpu, hwnd, 10, 10, 96.0)?;
            Ok(Popup { hwnd, surface, visible: false, last_key: None })
        }
    }

    /// Shows `text` centred on `x`, just outside the dock edge at `edge_y` (screen px),
    /// kept inside `monitor`. Text too wide for it ends in an ellipsis.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, gpu: &Gpu, t: &Tokens, text: &str, x: i32, edge_y: i32, edge: Edge, monitor: RECT, scale: f32) {
        let size = 12.5;
        let (main, hint) = text.split_once(HINT_SEP).map_or((text, None), |(a, b)| (a, Some(b)));
        let wide = canvas::measure(gpu, main, Font::Text, size, 400);
        let wide = hint.map_or(wide, |h| wide.max(canvas::measure(gpu, h, Font::Text, HINT_SIZE, 400)));
        let tw = wide.min(max_text_width(monitor, scale));
        let (wd, hd) = (tw + 2.0 * PAD, if hint.is_some() { 44.0 } else { 28.0 });
        let (wp, hp) = ((wd * scale).ceil() as i32, (hd * scale).ceil() as i32);
        let (left, top) = place((x, edge_y), (wp, hp), edge, monitor, scale);
        let pack = |c: theme::C| u32::from_be_bytes([c.r, c.g, c.b, c.a].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
        let key = (text.to_string(), scale.to_bits(), pack(t.surface_solid), pack(t.text), wp, hp);
        if self.visible && self.last_key.as_ref() == Some(&key) {
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), left, top, wp, hp, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            return;
        }
        if self.surface.resize(gpu, wp as u32, hp as u32, scale * 96.0).is_err() {
            return;
        }
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), left, top, wp, hp, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        let cv = self.surface.begin(gpu, None);
        let r = Rect::new(0.5, 0.5, wd - 1.0, hd - 1.0);
        cv.fill_rrect(r, theme::RADIUS_SM, t.surface_solid);
        cv.stroke_rrect(r, theme::RADIUS_SM, t.line_strong, 1.0);
        cv.text(main, Rect::new(PAD, 0.0, tw, 28.0), size, 400, t.text, Align::Leading);
        if let Some(hint) = hint {
            cv.text(hint, Rect::new(PAD, 22.0, tw, 18.0), HINT_SIZE, 400, t.text3, Align::Leading);
        }
        drop(cv);
        let _ = self.surface.end(gpu);
        self.last_key = Some(key);
        self.visible = true;
    }

    /// Draws a two-line card with an icon, for a widget being dragged, and returns its size
    /// in pixels. It shows once `move_to` places it.
    #[allow(clippy::too_many_arguments)]
    pub fn chip(&mut self, gpu: &Gpu, t: &Tokens, icon: &str, title: &str, status: &str, ready: bool, scale: f32) -> (i32, i32) {
        let wide = canvas::measure(gpu, title, Font::Text, 13.0, 600).max(canvas::measure(gpu, status, Font::Text, 11.5, 500)).ceil() + 1.0;
        let (wd, hd) = (wide + 60.0, 48.0);
        let (wp, hp) = ((wd * scale).ceil() as i32, (hd * scale).ceil() as i32);
        if self.surface.resize(gpu, wp as u32, hp as u32, scale * 96.0).is_err() {
            return (0, 0);
        }
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, 0, 0, wp, hp, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        let cv = self.surface.begin(gpu, None);
        let r = Rect::new(0.75, 0.75, wd - 1.5, hd - 1.5);
        cv.fill_rrect(r, theme::RADIUS_MD, t.surface_solid);
        cv.stroke_rrect(r, theme::RADIUS_MD, if ready { t.accent } else { t.line_strong }, if ready { 1.5 } else { 1.0 });
        let badge = Rect::new(8.0, 8.0, 32.0, 32.0);
        cv.fill_rrect(badge, theme::RADIUS_SM, if ready { t.accent_soft } else { t.surface3 });
        cv.icon(icon, badge.cx(), badge.cy(), 18.0, if ready { t.accent } else { t.text2 }, ready);
        cv.text(title, Rect::new(48.0, 7.0, wide, 18.0), 13.0, 600, t.text, Align::Leading);
        cv.text(status, Rect::new(48.0, 25.0, wide, 16.0), 11.5, 500, if ready { t.accent } else { t.text3 }, Align::Leading);
        drop(cv);
        let _ = self.surface.end(gpu);
        (wp, hp)
    }

    /// Moves the card and shows it. Its picture is kept, so this costs no drawing.
    pub fn move_to(&mut self, x: i32, y: i32) {
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        self.visible = true;
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn hide(&mut self) {
        self.last_key = None;
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }

    pub fn destroy(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    pub fn rebuild_surface(&mut self, gpu: &Gpu) -> Result<()> {
        self.hide();
        self.surface.detach();
        self.surface = Surface::new(gpu, self.hwnd, 10, 10, 96.0)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A secondary monitor left of and above the primary one.
    const LEFT: RECT = RECT { left: -2560, top: -200, right: 0, bottom: 1240 };
    const MAIN: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };

    #[test]
    fn centres_on_the_anchor_when_there_is_room() {
        assert_eq!(place((960, 1000), (200, 28), Edge::Bottom, MAIN, 1.0), (860, 966));
        assert_eq!(place((960, 80), (200, 28), Edge::Top, MAIN, 1.0), (860, 86));
    }

    #[test]
    fn stays_off_the_neighbouring_monitors() {
        // Right edge of the left monitor must not spill onto the primary one, and back.
        assert_eq!(place((-5, 1160), (300, 28), Edge::Bottom, LEFT, 1.0).0, -306);
        assert_eq!(place((5, 1000), (300, 28), Edge::Bottom, MAIN, 1.0).0, 6);
        assert_eq!(place((1915, 1000), (300, 28), Edge::Bottom, MAIN, 1.0).0, 1614);
        assert_eq!(place((-2555, 1160), (300, 28), Edge::Bottom, LEFT, 1.0).0, -2554);
    }

    #[test]
    fn margin_follows_the_scale() {
        assert_eq!(place((1915, 1000), (450, 42), Edge::Bottom, MAIN, 1.5), (1461, 949));
    }

    #[test]
    fn stays_on_the_monitor_vertically() {
        assert_eq!(place((960, 10), (200, 28), Edge::Bottom, MAIN, 1.0).1, 0);
        assert_eq!(place((960, 1075), (200, 28), Edge::Top, MAIN, 1.0).1, 1052);
    }

    #[test]
    fn oversized_card_keeps_its_start_visible() {
        assert_eq!(place((100, 1000), (3000, 28), Edge::Bottom, MAIN, 1.0).0, 6);
    }

    #[test]
    fn narrow_monitor_limits_the_text() {
        assert_eq!(max_text_width(MAIN, 1.0), MAX_TEXT);
        let narrow = RECT { left: 1920, top: 0, right: 2520, bottom: 1024 };
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
            let tw = max_text_width(narrow, scale);
            let wp = ((tw + 2.0 * PAD) * scale).ceil() as i32;
            assert!(wp + 2 * (GAP * scale) as i32 <= 600, "scale {scale}: {wp}");
        }
        assert_eq!(max_text_width(RECT::default(), 1.0), 0.0);
    }
}
