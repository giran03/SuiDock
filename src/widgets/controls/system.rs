//! Dark mode toggle, do not disturb, keyboard language and touch keyboard.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, WPARAM};
use windows::Win32::System::Registry::{RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE};
use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};

use super::{icon, open_settings};
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::events::{self, Event};
use crate::sensors::dnd;
use crate::sensors::input::{self, Layout};
use crate::widgets::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::{app, sys};

// --- dark mode -----------------------------------------------------------------------

/// Value of AppsUseLightTheme / SystemUsesLightTheme for the wanted mode.
pub fn light_flag(dark: bool) -> u32 {
    if dark { 0 } else { 1 }
}

/// Writes both theme values and tells running apps (worker thread).
pub(crate) fn write_theme(dark: bool) {
    let flag = light_flag(dark);
    unsafe {
        let mut hk = HKEY::default();
        let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        if RegCreateKeyExW(HKEY_CURRENT_USER, key, None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut hk, None) != ERROR_SUCCESS {
            crate::log("theme toggle: cannot open Personalize key");
            return;
        }
        for name in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] {
            let _ = RegSetValueExW(hk, name, None, REG_DWORD, Some(&flag.to_ne_bytes()));
        }
        let _ = RegCloseKey(hk);
        let topic = w!("ImmersiveColorSet");
        let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(topic.as_ptr() as isize), SMTO_ABORTIFHUNG, 200, None);
    }
}

pub struct ThemeToggle {
    dark: bool,
}

impl ThemeToggle {
    pub fn new() -> Self {
        ThemeToggle { dark: sys::system_dark() }
    }
}

impl Widget for ThemeToggle {
    fn kind(&self) -> Kind {
        Kind::ThemeToggle
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        icon_cell(env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        icon(cv, r, env, if self.dark { "dark_mode" } else { "light_mode" }, env.t.icon(), false);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        self.dark = !self.dark;
        let dark = self.dark;
        std::thread::spawn(move || write_theme(dark));
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        Some(if self.dark { "Dark mode · click for light" } else { "Light mode · click for dark" }.into())
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        if !matches!(n, Note::Setting) {
            return false;
        }
        let dark = sys::system_dark();
        let changed = dark != self.dark;
        self.dark = dark;
        changed
    }
}

// --- do not disturb ------------------------------------------------------------------

const DND_ID_SETTINGS: u32 = 99;

/// What a worker found, or what Windows reports after a switch.
struct DndState(Option<bool>);

pub struct Dnd {
    quiet: bool,
}

impl Dnd {
    pub fn new() -> Self {
        Dnd { quiet: false }
    }

    /// Asks on a worker; the answer arrives as a `DndState`.
    fn refresh() {
        std::thread::spawn(|| events::post_data(Kind::Dnd, DndState(dnd::get())));
    }
}

impl Widget for Dnd {
    fn kind(&self) -> Kind {
        Kind::Dnd
    }

    fn attach(&mut self, _env: &Env) {
        Self::refresh();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        icon_cell(env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let color = if self.quiet { env.t.accent } else { env.t.icon() };
        icon(cv, r, env, "notifications_paused", color, self.quiet);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        // Shown at once; the worker's answer corrects it if Windows did otherwise.
        self.quiet = !self.quiet;
        let on = self.quiet;
        std::thread::spawn(move || match dnd::set(on) {
            Some(now) => events::post_data(Kind::Dnd, DndState(Some(now))),
            None => {
                crate::log("do not disturb: Windows refused the switch; opening Settings");
                events::post_data(Kind::Dnd, DndState(Some(!on)));
                sys::open("ms-settings:notifications");
            }
        });
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        Some(if self.quiet { "Do not disturb · on · click to turn off" } else { "Do not disturb · off · click to turn on" }.into())
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        vec![MenuItem::new(DND_ID_SETTINGS, "Notification settings", false)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == DND_ID_SETTINGS {
            open_settings("ms-settings:notifications");
        }
        false
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        match n {
            Note::Event(Event::Data { kind: Kind::Dnd, data }) => {
                let Some(DndState(Some(on))) = data.downcast_ref::<DndState>() else { return false };
                let changed = *on != self.quiet;
                self.quiet = *on;
                changed
            }
            Note::Setting | Note::Power | Note::Tick => {
                Self::refresh();
                false
            }
            _ => false,
        }
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(5000)
    }
}

// --- keyboard language ---------------------------------------------------------------

const LANG_ID_SETTINGS: u32 = 99;
const LANG_MAX: usize = 90;

pub struct Language {
    current: Option<Layout>,
    list: Vec<Layout>,
    /// Last foreground window that is not ours (the one a layout switch should target).
    target: isize,
}

impl Language {
    pub fn new() -> Self {
        Language { current: None, list: Vec::new(), target: 0 }
    }

    fn refresh(&mut self) -> bool {
        if let Some(w) = input::foreground_other() {
            self.target = w.0 as isize;
        }
        if self.target == 0 {
            return false;
        }
        let hkl = input::layout_of(HWND(self.target as *mut _));
        let changed = self.current.as_ref().map(|c| c.hkl) != Some(hkl);
        if changed {
            self.current = Some(input::describe(hkl));
        }
        changed
    }

    fn switch_to(&self, hkl: isize) {
        if self.target != 0 {
            let win = self.target;
            app::defer(move || input::activate(HWND(win as *mut _), hkl));
        }
    }
}

impl Widget for Language {
    fn kind(&self) -> Kind {
        Kind::Language
    }

    fn attach(&mut self, _env: &Env) {
        self.list = input::list();
        self.refresh();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let label = self.current.as_ref().map(|c| c.short.as_str()).unwrap_or("ENG");
        env.measure(label, Font::Text, 12.5, 600) + 16.0
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let label = self.current.as_ref().map(|c| c.short.as_str()).unwrap_or("???");
        cv.text(label, r, 12.5, 600, env.t.text, Align::Center);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        self.list = input::list();
        self.refresh();
        let cur = self.current.as_ref().map(|c| c.hkl).unwrap_or(0);
        if let Some(next) = input::next(&self.list, cur) {
            self.switch_to(next);
            self.current = Some(input::describe(next));
        }
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        self.current.as_ref().map(|c| c.name.clone())
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        match n {
            Note::WindowsChanged | Note::Tick | Note::Setting => self.refresh(),
            _ => false,
        }
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(1000)
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        let cur = self.current.as_ref().map(|c| c.hkl).unwrap_or(0);
        let mut items: Vec<MenuItem> = self
            .list
            .iter()
            .take(LANG_MAX)
            .enumerate()
            .map(|(i, l)| MenuItem::new(i as u32, l.name.clone(), input::position(&self.list, cur) == Some(i)))
            .collect();
        items.push(MenuItem::separator());
        items.push(MenuItem::new(LANG_ID_SETTINGS, "Language settings", false));
        items
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        if id == LANG_ID_SETTINGS {
            open_settings("ms-settings:regionlanguage");
            return false;
        }
        let Some(l) = self.list.get(id as usize) else { return false };
        let hkl = l.hkl;
        self.switch_to(hkl);
        self.current = Some(input::describe(hkl));
        true
    }
}

// --- touch keyboard ------------------------------------------------------------------

pub struct Keyboard {
    caps: bool,
    num: bool,
}

impl Keyboard {
    pub fn new() -> Self {
        let (caps, num) = input::lock_keys();
        Keyboard { caps, num }
    }

    fn read(&mut self) -> bool {
        let (caps, num) = input::lock_keys();
        let changed = (caps, num) != (self.caps, self.num);
        self.caps = caps;
        self.num = num;
        changed
    }
}

impl Widget for Keyboard {
    fn kind(&self) -> Kind {
        Kind::Keyboard
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        icon_cell(env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        icon(cv, r, env, "keyboard", env.t.icon(), false);
        let y = r.cy() + env.icon / 2.0 + 1.0;
        if self.caps {
            cv.fill_circle(r.cx() - 4.0, y, 1.8, env.t.accent);
        }
        if self.num {
            cv.fill_circle(r.cx() + 4.0, y, 1.8, env.t.ok);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left {
            app::defer(|| {
                let p = input::keyboard_program();
                sys::open(&p.to_string_lossy());
            });
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let mut s = String::from("Touch keyboard");
        if self.caps {
            s.push_str(" · Caps Lock");
        }
        if self.num {
            s.push_str(" · Num Lock");
        }
        Some(s)
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        matches!(n, Note::Tick) && self.read()
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_flags() {
        assert_eq!(light_flag(true), 0);
        assert_eq!(light_flag(false), 1);
    }
}
