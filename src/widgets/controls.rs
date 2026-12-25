//! Quick controls: Wi-Fi, Bluetooth, airplane mode, hotspot, brightness, dark mode, do not
//! disturb, keyboard language, touch keyboard, audio output and microphone. Each widget is
//! independent; sensors live in `sensors/{radios,display,input,audio}.rs`.

pub mod bluetooth;
pub mod brightness;
mod radio;
pub mod sound;
pub mod wifi;
pub(crate) mod system;

use serde::{Deserialize, Serialize};

use super::{Kind, Widget};
use crate::render::{Canvas, Rect};
use crate::theme::C;
use crate::widgets::Env;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlOpts {
    pub show_label: bool,
}

pub fn create(kind: Kind) -> Box<dyn Widget> {
    match kind {
        Kind::Wifi => Box::new(wifi::WifiWidget::new()),
        Kind::Bluetooth => Box::new(bluetooth::BluetoothWidget::new()),
        Kind::Airplane | Kind::Hotspot => Box::new(radio::RadioWidget::new(kind)),
        Kind::Brightness => Box::new(brightness::Brightness::new()),
        Kind::ThemeToggle => Box::new(system::ThemeToggle::new()),
        Kind::Dnd => Box::new(system::Dnd::new()),
        Kind::Language => Box::new(system::Language::new()),
        Kind::Keyboard => Box::new(system::Keyboard::new()),
        Kind::AudioOutput => Box::new(sound::AudioOutput::new()),
        Kind::Microphone => Box::new(sound::Microphone::new()),
        _ => super::stub(kind),
    }
}

/// Opens an `ms-settings:` page (or any shell target) outside the message being handled.
fn open_settings(uri: &'static str) {
    crate::app::defer(move || crate::sys::open(uri));
}

/// Centred bar icon.
fn icon(cv: &mut Canvas, r: Rect, env: &Env, name: &str, color: C, fill: bool) {
    cv.icon(name, r.cx(), r.cy(), env.icon, color, fill);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_opts_default_and_serde() {
        let o: ControlOpts = serde_json::from_str("{}").unwrap();
        assert_eq!(o, ControlOpts::default());
        assert!(!o.show_label);

        let custom = ControlOpts { show_label: true };
        let json = serde_json::to_string(&custom).unwrap();
        let back: ControlOpts = serde_json::from_str(&json).unwrap();
        assert_eq!(custom, back);
    }
}
