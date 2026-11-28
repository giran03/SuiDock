//! The tray icons SuiDock has received, kept across its own restarts. An app that does not
//! register again when asked would otherwise be missing until it is restarted itself. An
//! icon comes back only while the window that registered it is still there and belongs to the
//! same process. Stored in `store/tray-icons.json`; the file is checked like foreign data.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::UI::WindowsAndMessaging::WM_USER;

use super::tray::{TrayIcon, KEEP_ICON_PX};
use crate::render::image::Pixels;

const FILE: &str = "tray-icons.json";
const MAX_ICONS: usize = 128;
/// A tooltip is at most this many characters (128 UTF-16 units from the app).
const MAX_TIP: usize = 128;
/// Some apps change their image or tooltip every few seconds: those changes alone are
/// written this seldom. An icon coming, going or changing how it is clicked is written at once.
const COSMETIC_EVERY: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Saved {
    hwnd: i64,
    uid: u32,
    /// Hex; empty for none.
    guid: String,
    callback: u32,
    version: u32,
    state: u32,
    tip: String,
    pid: u32,
    exe: String,
    w: u32,
    h: u32,
    /// Premultiplied BGRA as hex; empty for an icon without an image.
    pixels: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct File {
    icons: Vec<Saved>,
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes.iter().flat_map(|b| [DIGITS[(b >> 4) as usize] as char, DIGITS[(b & 15) as usize] as char]).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes().chunks_exact(2).map(|p| Some(digit(p[0])? << 4 | digit(p[1])?)).collect()
}

fn saved(ic: &TrayIcon) -> Saved {
    let (w, h, pixels) = ic.pixels.as_ref().map(|p| (p.w, p.h, to_hex(&p.pbgra))).unwrap_or_default();
    Saved {
        hwnd: ic.hwnd as i64,
        uid: ic.uid,
        guid: if ic.guid == 0 { String::new() } else { format!("{:x}", ic.guid) },
        callback: ic.callback,
        version: ic.version,
        state: ic.state,
        tip: ic.tip.clone(),
        pid: ic.pid,
        exe: ic.exe.clone(),
        w,
        h,
        pixels,
    }
}

fn image(s: &Saved) -> Option<Pixels> {
    let side = 1..=KEEP_ICON_PX;
    if !side.contains(&s.w) || !side.contains(&s.h) || s.pixels.len() != (s.w * s.h * 8) as usize {
        return None;
    }
    Some(Pixels { w: s.w, h: s.h, pbgra: from_hex(&s.pixels)? })
}

/// The saved icons whose window still exists in the process that registered it. `owner`
/// gives the process id and lower-case exe path of a window, None when there is no such
/// window.
pub fn restore(file: File, owner: impl Fn(isize) -> Option<(u32, String)>, mut serial: impl FnMut() -> u64) -> Vec<TrayIcon> {
    file.icons
        .into_iter()
        .take(MAX_ICONS)
        .filter_map(|s| {
            let hwnd = s.hwnd as isize;
            // Without the owner's identity a reused window handle could not be told apart.
            if s.pid == 0 || s.exe.is_empty() || owner(hwnd)? != (s.pid, s.exe.clone()) {
                return None;
            }
            // A click posts this message to the app: only the range apps may define.
            if s.callback != 0 && !(WM_USER..=0xffff).contains(&s.callback) {
                return None;
            }
            let guid = if s.guid.is_empty() { 0 } else { u128::from_str_radix(&s.guid, 16).ok()? };
            let pixels = image(&s).map(Rc::new);
            Some(TrayIcon {
                hwnd,
                uid: s.uid,
                guid,
                callback: s.callback,
                version: s.version,
                tip: s.tip.chars().take(MAX_TIP).collect(),
                hicon: 0,
                pixels,
                serial: serial(),
                state: s.state,
                pid: s.pid,
                exe: s.exe,
                restored: true,
            })
        })
        .collect()
}

pub fn load() -> File {
    crate::store::load(FILE)
}

/// What changing means the file must be written now (`.0`) or sooner or later (`.1`).
fn fingerprint(icons: &[TrayIcon]) -> (u64, u64) {
    let (mut shape, mut looks) = (DefaultHasher::new(), DefaultHasher::new());
    for i in icons {
        (i.hwnd, i.uid, i.guid, i.callback, i.version, i.state, i.pid).hash(&mut shape);
        (&i.tip, i.serial).hash(&mut looks);
    }
    (shape.finish(), looks.finish())
}

/// Decides when the file is written.
#[derive(Default)]
pub struct Writer {
    written: Option<((u64, u64), Instant)>,
}

impl Writer {
    /// True when `icons` should be written now; it then counts as written.
    pub fn due(&mut self, icons: &[TrayIcon], now: Instant) -> bool {
        let print = fingerprint(icons);
        let due = match self.written {
            None => true,
            Some((old, at)) => old.0 != print.0 || (old.1 != print.1 && now.duration_since(at) >= COSMETIC_EVERY),
        };
        if due {
            self.written = Some((print, now));
        }
        due
    }
}

pub fn save(icons: &[TrayIcon]) {
    crate::store::save(FILE, &File { icons: icons.iter().take(MAX_ICONS).map(saved).collect() });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon() -> TrayIcon {
        TrayIcon {
            hwnd: 0x1234,
            uid: 7,
            guid: u128::MAX - 5,
            callback: 0x8001,
            version: 4,
            tip: "App · ready".into(),
            hicon: 99,
            pixels: Some(Rc::new(Pixels::solid(2, 2, [1, 2, 250, 255]))),
            serial: 3,
            state: 0,
            pid: 42,
            exe: "c:\\app.exe".into(),
            restored: false,
        }
    }

    fn there(hwnd: isize) -> Option<(u32, String)> {
        (hwnd == 0x1234).then(|| (42, "c:\\app.exe".to_string()))
    }

    fn through_the_file(s: Saved) -> Vec<TrayIcon> {
        let text = serde_json::to_string(&File { icons: vec![s] }).unwrap();
        restore(serde_json::from_str(&text).unwrap(), there, || 11)
    }

    #[test]
    fn an_icon_survives_the_round_trip() {
        let back = through_the_file(saved(&icon()));
        let (a, b) = (icon(), &back[0]);
        assert_eq!((b.hwnd, b.uid, b.guid, b.callback, b.version, b.pid), (a.hwnd, a.uid, a.guid, a.callback, a.version, a.pid));
        assert_eq!((b.tip.as_str(), b.exe.as_str(), b.serial, b.hicon, b.restored), (a.tip.as_str(), a.exe.as_str(), 11, 0, true));
        let (pa, pb) = (a.pixels.unwrap(), b.pixels.clone().unwrap());
        assert_eq!((pb.w, pb.h, &pb.pbgra), (pa.w, pa.h, &pa.pbgra));
    }

    #[test]
    fn only_icons_whose_own_window_is_still_there_come_back() {
        let keep = saved(&icon());
        for gone in [
            Saved { hwnd: 0x9999, ..keep.clone() },
            Saved { pid: 43, ..keep.clone() },
            Saved { exe: "c:\\other.exe".into(), ..keep.clone() },
            Saved { pid: 0, ..keep.clone() },
        ] {
            assert!(through_the_file(gone).is_empty());
        }
    }

    #[test]
    fn a_tampered_file_cannot_make_a_click_send_system_messages_or_bad_images() {
        let keep = saved(&icon());
        // WM_CLOSE and anything past the message range.
        for callback in [0x0010, 0x1_0000] {
            assert!(through_the_file(Saved { callback, ..keep.clone() }).is_empty());
        }
        for bad in [
            Saved { w: 1000, h: 1000, ..keep.clone() },
            Saved { w: 3, ..keep.clone() },
            Saved { pixels: "zz".repeat(16), ..keep.clone() },
            Saved { pixels: "é".repeat(16), ..keep.clone() },
        ] {
            assert!(through_the_file(bad)[0].pixels.is_none());
        }
        assert!(through_the_file(Saved { guid: "nonsense".into(), ..keep.clone() }).is_empty());
        let long = through_the_file(Saved { tip: "x".repeat(5000), ..keep.clone() });
        assert_eq!(long[0].tip.len(), MAX_TIP);
        let many = File { icons: vec![keep; MAX_ICONS + 50] };
        assert_eq!(restore(many, there, || 1).len(), MAX_ICONS);
    }

    #[test]
    fn writes_at_once_for_a_new_shape_and_seldom_for_new_looks() {
        let mut w = Writer::default();
        let start = Instant::now();
        let mut icons = vec![icon()];
        assert!(w.due(&icons, start));
        assert!(!w.due(&icons, start + Duration::from_secs(600)), "nothing changed");
        icons[0].tip = "73%".into();
        let mut w = Writer::default();
        assert!(w.due(&icons, start));
        icons[0].tip = "74%".into();
        assert!(!w.due(&icons, start + Duration::from_secs(5)));
        assert!(w.due(&icons, start + COSMETIC_EVERY));
        icons[0].callback = 0x8002;
        assert!(w.due(&icons, start + COSMETIC_EVERY + Duration::from_secs(1)));
        icons.clear();
        assert!(w.due(&icons, start + COSMETIC_EVERY + Duration::from_secs(2)));
    }
}
