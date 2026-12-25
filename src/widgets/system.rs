//! Show desktop (with optional DWM live-preview peek on hover) and notification center buttons.
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{w, HSTRING, PCSTR};
use windows::Win32::Foundation::{FreeLibrary, HWND};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_LWIN, VK_N,
};
use windows::Win32::UI::Shell::{IShellDispatch4, ShellExecuteW, Shell};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::app;
use crate::render::{Canvas, Pt, Rect};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShowDesktopOpts {
    pub peek_only: bool,
}

const PEEK_DELAY: Duration = Duration::from_millis(450);

/// ⚠ Undocumented dwmapi ordinal 113 (`DwmpActivateLivePreview`). Skipped silently if missing.
fn set_peek(hwnd: HWND, on: bool) {
    if on && hwnd.0.is_null() {
        return;
    }
    unsafe {
        let Ok(dwm) = LoadLibraryW(w!("dwmapi.dll")) else { return };
        if let Some(p) = GetProcAddress(dwm, PCSTR(113usize as *const u8)) {
            let f: extern "system" fn(i32, isize, isize, u32, usize) -> i32 = std::mem::transmute(p);
            let hr = f(i32::from(on), hwnd.0 as isize, 0, 1, 0);
            if hr < 0 {
                crate::log(&format!("dwm peek failed: 0x{:08x}", hr as u32));
            }
        }
        let _ = FreeLibrary(dwm);
    }
}

/// Presses the keys in order, then releases them in reverse.
pub(crate) fn send_keys(keys: &[VIRTUAL_KEY]) {
    let ev = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                ..Default::default()
            },
        },
    };
    let mut inputs: Vec<INPUT> = keys.iter().map(|k| ev(*k, false)).collect();
    inputs.extend(keys.iter().rev().map(|k| ev(*k, true)));
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub struct ShowDesktop {
    hover_since: Option<Instant>,
    peeking: bool,
}

impl ShowDesktop {
    pub fn new() -> Self {
        ShowDesktop { hover_since: None, peeking: false }
    }

    fn end_peek(&mut self, hwnd: HWND) {
        self.hover_since = None;
        if self.peeking {
            self.peeking = false;
            app::defer(move || set_peek(hwnd, false));
        }
    }
}

impl Drop for ShowDesktop {
    fn drop(&mut self) {
        if self.peeking {
            set_peek(HWND::default(), false);
        }
    }
}

impl Widget for ShowDesktop {
    fn kind(&self) -> Kind {
        Kind::ShowDesktop
    }
    fn width(&self, _env: &Env, _max: f32) -> f32 {
        14.0
    }
    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let k = super::icon_zoom(env);
        let (w, h) = (3.0 * k, ((r.h - 16.0) * k).min(r.h - 8.0).max(4.0));
        let line = Rect::new(r.cx() - w / 2.0, r.cy() - h / 2.0, w, h);
        cv.fill_rrect(line, w / 2.0, if self.peeking { env.t.accent } else { env.t.icon3() });
    }
    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let o: ShowDesktopOpts = env.cfg.opt(Kind::ShowDesktop.id());
        if o.peek_only {
            self.hover_since = None;
            self.peeking = !self.peeking;
            let on = self.peeking;
            let h = env.hwnd;
            app::defer(move || set_peek(h, on));
            return true;
        }
        self.end_peek(env.hwnd);
        app::defer(|| unsafe {
            let toggled = CoCreateInstance::<_, IShellDispatch4>(&Shell, None, CLSCTX_INPROC_SERVER)
                .and_then(|d| d.ToggleDesktop())
                .is_ok();
            if !toggled {
                send_keys(&[VK_LWIN, VIRTUAL_KEY(b'D' as u16)]);
            }
        });
        false
    }
    fn hover(&mut self, at: Option<Pt>, _r: Rect, env: &Env) -> bool {
        if env.cfg.opt::<ShowDesktopOpts>(Kind::ShowDesktop.id()).peek_only {
            return false;
        }
        if !env.cfg.desktop_peek || at.is_none() {
            let was = self.peeking;
            self.end_peek(env.hwnd);
            return was;
        }
        if self.hover_since.is_none() {
            self.hover_since = Some(Instant::now());
        } else if !self.peeking && self.hover_since.is_some_and(|t| t.elapsed() >= PEEK_DELAY) {
            self.peeking = true;
            let h = env.hwnd;
            app::defer(move || set_peek(h, true));
            return true;
        }
        false
    }
    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        if matches!(n, Note::Tick)
            && env.cfg.desktop_peek
            && !self.peeking
            && self.hover_since.is_some_and(|t| t.elapsed() >= PEEK_DELAY)
        {
            self.peeking = true;
            let h = env.hwnd;
            app::defer(move || set_peek(h, true));
            return true;
        }
        false
    }
    fn tick_ms(&self, env: &Env) -> Option<u32> {
        if !env.cfg.desktop_peek || self.peeking {
            return None;
        }
        self.hover_since.map(|t| (PEEK_DELAY.as_millis() as u32).saturating_sub(t.elapsed().as_millis() as u32).max(16))
    }
    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        Some("Show desktop".into())
    }
    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o: ShowDesktopOpts = env.cfg.opt(Kind::ShowDesktop.id());
        vec![MenuItem::new(1, "Peek only on click", o.peek_only)]
    }
    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        if id == 1 {
            let mut o: ShowDesktopOpts = env.cfg.opt(Kind::ShowDesktop.id());
            o.peek_only = !o.peek_only;
            if !o.peek_only {
                self.end_peek(env.hwnd);
            }
            app::update_config(move |c| c.set_opt(Kind::ShowDesktop.id(), &o));
            return true;
        }
        false
    }
}

pub struct Notifications;

impl Notifications {
    pub fn new() -> Self {
        Notifications
    }
}

impl Widget for Notifications {
    fn kind(&self) -> Kind {
        Kind::Notifications
    }
    fn width(&self, env: &Env, _max: f32) -> f32 {
        icon_cell(env)
    }
    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        cv.icon("notifications", r.cx(), r.cy(), env.icon, env.t.icon(), false);
    }
    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        app::defer(|| {
            let opened = unsafe {
                ShellExecuteW(None, windows::core::w!("open"), &HSTRING::from("ms-actioncenter:"), None, None, SW_SHOWNORMAL)
            };
            if (opened.0 as isize) <= 32 {
                send_keys(&[VK_LWIN, VK_N]);
            }
        });
        false
    }
    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        Some("Notifications".into())
    }
}

/// Announces a new SuiDock version. Placed on the dock by itself when one is detected
/// (`Config::place_update_widget`) and taken off once it is installed.
pub struct Update;

impl Widget for Update {
    fn kind(&self) -> Kind {
        Kind::Update
    }
    fn width(&self, env: &Env, _max: f32) -> f32 {
        icon_cell(env)
    }
    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let waiting = env.cfg.waiting_update().is_some();
        cv.icon("download", r.cx(), r.cy(), env.icon, if waiting { env.t.icon() } else { env.t.icon3() }, false);
        if waiting {
            let d = 7.0;
            cv.fill_rrect(Rect::new(r.cx() + env.icon * 0.5 - d * 0.5, r.cy() - env.icon * 0.5 - d * 0.5, d, d), d * 0.5, env.t.danger);
        }
    }
    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left {
            app::defer(|| crate::dock::customize::open(crate::dock::customize::Tab::Updates));
        }
        false
    }
    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        Some(match env.cfg.waiting_update() {
            Some(v) => format!("SuiDock {v} is available"),
            None => "No new SuiDock update".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_desktop_opts_defaults_and_serde() {
        let def = ShowDesktopOpts::default();
        assert!(!def.peek_only);

        let o = ShowDesktopOpts { peek_only: true };
        let v = serde_json::to_value(&o).unwrap();
        let b: ShowDesktopOpts = serde_json::from_value(v).unwrap();
        assert_eq!(b, o);

        let empty: ShowDesktopOpts = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, def);
    }
}
