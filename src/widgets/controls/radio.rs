//! Wi-Fi, Bluetooth, airplane mode and hotspot toggles (state from sensors/radios.rs).

use super::{icon, open_settings, ControlOpts};
use crate::events::Event;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::radios::{self, Hotspot, RadioMsg, RadioSnap};
use crate::widgets::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Note, Widget};

pub struct RadioWidget {
    kind: Kind,
    opts: ControlOpts,
    snap: Option<RadioSnap>,
    hovering: bool,
}

impl RadioWidget {
    pub fn new(kind: Kind) -> Self {
        RadioWidget { kind, opts: ControlOpts::default(), snap: None, hovering: false }
    }

    fn settings_uri(&self) -> &'static str {
        match self.kind {
            Kind::Bluetooth => "ms-settings:bluetooth",
            Kind::Airplane => "ms-settings:network-airplanemode",
            _ => "ms-settings:network-mobilehotspot",
        }
    }

    /// (exists, on) for this widget's radio.
    fn state(&self) -> (bool, bool) {
        let Some(s) = &self.snap else { return (false, false) };
        match self.kind {
            Kind::Bluetooth => (s.bluetooth.is_some(), s.bluetooth == Some(true)),
            Kind::Airplane => (s.has_radios, s.airplane),
            _ => (true, matches!(s.hotspot, Hotspot::On { .. })),
        }
    }
}

impl Widget for RadioWidget {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn attach(&mut self, env: &Env) {
        self.opts = env.cfg.opt::<ControlOpts>(self.kind.id());
        radios::start();
        self.snap = radios::last();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        if !self.state().0 {
            return 0.0;
        }
        icon_cell(env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let (exists, on) = self.state();
        if !exists {
            return;
        }
        let name = match (self.kind, on) {
            (Kind::Bluetooth, true) => "bluetooth",
            (Kind::Bluetooth, false) => "bluetooth_disabled",
            (Kind::Airplane, true) => "airplanemode_active",
            (Kind::Airplane, false) => "airplanemode_inactive",
            (_, true) => "wifi_tethering",
            (_, false) => "wifi_tethering_off",
        };
        let t = env.t;
        let color = match (self.kind, on) {
            (Kind::Airplane, true) | (Kind::Hotspot, true) => t.accent,
            (_, true) => t.text,
            _ => t.text3,
        };
        icon(cv, r, env, name, color, false);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let (exists, on) = self.state();
        if !exists {
            return false;
        }
        match self.kind {
            Kind::Bluetooth => radios::set_bluetooth(!on),
            Kind::Airplane => radios::toggle_airplane(),
            _ => {
                if matches!(self.snap.as_ref().map(|s| s.hotspot), Some(Hotspot::Unavailable) | None) {
                    open_settings(self.settings_uri());
                } else {
                    radios::toggle_hotspot();
                }
            }
        }
        true
    }

    fn hover(&mut self, at: Option<Pt>, _r: Rect, _env: &Env) -> bool {
        let now = at.is_some();
        if now && !self.hovering && self.kind == Kind::Hotspot {
            radios::refresh();
        }
        self.hovering = now;
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let (exists, on) = self.state();
        if !exists {
            return None;
        }
        let s = self.snap.as_ref()?;
        Some(match self.kind {
            Kind::Bluetooth => format!("Bluetooth · {}", if on { "on" } else { "off" }),
            Kind::Airplane => format!("Airplane mode · {}", if on { "on" } else { "off" }),
            _ => match s.hotspot {
                Hotspot::On { clients } => format!("Mobile hotspot · on · {clients} connected"),
                Hotspot::Off => "Mobile hotspot · off".into(),
                Hotspot::Unavailable => "Mobile hotspot · open settings".into(),
            },
        })
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Event(Event::Data { data, .. }) => match data.downcast_ref::<RadioMsg>() {
                Some(RadioMsg::Snap(s)) => {
                    let changed = self.snap.as_ref() != Some(s);
                    self.snap = Some(s.clone());
                    changed
                }
                Some(RadioMsg::Fallback { kind, uri }) if *kind == self.kind => {
                    open_settings(uri);
                    false
                }
                _ => false,
            },
            Note::Display | Note::Setting => {
                let before = self.opts.clone();
                self.opts = env.cfg.opt::<ControlOpts>(self.kind.id());
                before != self.opts
            }
            _ => false,
        }
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        vec![MenuItem::new(0, "Open settings", false)]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        match id {
            0 => {
                open_settings(self.settings_uri());
                false
            }
            _ => false,
        }
    }
}
