//! Start button: opens the Windows Start menu; right click shows the power menu.
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_LWIN;

use super::start_icon;
use super::system::send_keys;
use super::{icon_cell, ui, Btn, Env, Kind, Mods, Note, Widget};
use crate::dock::menu;
use crate::events::Event;
use crate::render::{Canvas, Pt, Rect};
use crate::sys;

const LOCK: u32 = 1;
const SLEEP: u32 = 2;
const SIGN_OUT: u32 = 3;
const RESTART: u32 = 4;
const SHUT_DOWN: u32 = 5;

pub struct Start;

impl Start {
    pub fn new() -> Self {
        Start
    }
}

impl Widget for Start {
    fn kind(&self) -> Kind {
        Kind::Start
    }
    fn width(&self, env: &Env, _max: f32) -> f32 {
        icon_cell(env)
    }
    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        start_icon::draw(cv, r, &env.cfg.opt(Kind::Start.id()), env);
    }
    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        matches!(n, Note::Event(Event::Data { kind: Kind::Start, data }) if data.is::<start_icon::Decoded>())
    }
    fn frame_ms(&self, env: &Env) -> Option<u32> {
        start_icon::next_frame_ms(&env.cfg.opt(Kind::Start.id()))
    }
    fn click(&mut self, at: Pt, _r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        match btn {
            Btn::Left if crate::bar::opts::Opts::read(env.cfg).start_opens_bar => {
                crate::bar::open(env.cfg);
                true
            }
            Btn::Left => {
                crate::shell::startmenu::clicked(env.hwnd);
                send_keys(&[VK_LWIN]);
                false
            }
            Btn::Right => {
                power_menu(env.to_screen(at));
                true
            }
            Btn::Middle => false,
        }
    }
    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        Some("Start".into())
    }
}

fn power_menu(screen: (i32, i32)) {
    let mut menu = menu::Context::new();
    menu.item(LOCK, "lock", "Lock");
    menu.item(SLEEP, "bedtime", "Sleep");
    menu.item(SIGN_OUT, "logout", "Sign out");
    menu.sep();
    menu.item(RESTART, "restart_alt", "Restart");
    menu.danger(SHUT_DOWN, "power_settings_new", "Shut down");
    menu.open(screen, run_power);
}

fn run_power(cmd: u32) {
    match cmd {
        LOCK => sys::open_args("rundll32.exe", "user32.dll,LockWorkStation"),
        SLEEP => unsafe {
            let _ = SetSuspendState(false, false, false);
        },
        SIGN_OUT => ui::confirm_dialog("Sign out", "Sign out of Windows?", "logout", "Sign out", false, || {
            sys::open_args("shutdown.exe", "/l");
        }),
        RESTART => ui::confirm_dialog("Restart", "Restart the computer?", "restart_alt", "Restart", true, || {
            sys::open_args("shutdown.exe", "/r /t 0");
        }),
        SHUT_DOWN => ui::confirm_dialog("Shut down", "Shut down the computer?", "power_settings_new", "Shut down", true, || {
            sys::open_args("shutdown.exe", "/s /t 0");
        }),
        _ => {}
    }
}
