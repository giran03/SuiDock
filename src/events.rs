//! Worker threads and WinRT callbacks hand results to the UI thread through this channel,
//! then wake the dock window with WM_APP_EVENT.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_EVENT: u32 = WM_APP + 1;
pub const WM_APP_APPBAR: u32 = WM_APP + 2;
#[allow(dead_code)]
pub const WM_APP_SHELLHOOK_FWD: u32 = WM_APP + 3;
pub const WM_APP_WINEVENT: u32 = WM_APP + 4;
#[allow(dead_code)]
pub const WM_APP_SHOW_SETTINGS: u32 = WM_APP + 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaKind { #[default] Unknown, Music, Video }

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaInfo {
    pub kind: MediaKind,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track_number: u32,
    pub track_count: u32,
    pub genres: Vec<String>,
    pub subtitle: String,
    pub app_id: String,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub sources: usize,
}

impl MediaInfo {
    pub fn track_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.title.hash(&mut h);
        self.artist.hash(&mut h);
        h.finish()
    }
}

#[derive(Debug)]
pub enum Event {
    Media(Option<MediaInfo>),
    Artwork { key: u64, art: Option<crate::render::image::Pixels>, colors: crate::render::palette::CoverColors },
    Volume { level: f32, muted: bool },
    AudioDeviceChanged,
    /// Decoded wallpaper for one monitor, ready to upload.
    Wallpaper { monitor: String, pixels: Option<crate::render::image::Pixels> },
    /// The player picked with the source switch, to be remembered.
    #[allow(dead_code)]
    PlayerPicked(String),
    /// An app icon finished extracting on a worker.
    Icon { key: String, pixels: Option<crate::render::image::Pixels> },
    /// A worker result for one widget module; the widget downcasts `data` to its own type.
    /// Every live widget (and the open panel) sees it, so match on `kind` first.
    Data { kind: crate::widgets::Kind, data: Box<dyn std::any::Any + Send> },
    /// What came of something the user asked for, from a worker: shown as a dialog.
    Alert { title: &'static str, message: String, icon: &'static str },
    /// A card beside the dock (`alerts::show`).
    Card(crate::alerts::Alert),
    /// Background auto-updater state transition.
    Update(crate::update::Status),
    /// SuiNotch's download finished; `update::companion` says how.
    Companion,
}

/// Posts a widget's worker result (any thread).
pub fn post_data<T: std::any::Any + Send>(kind: crate::widgets::Kind, data: T) {
    post(Event::Data { kind, data: Box::new(data) });
}

static SENDER: OnceLock<Mutex<Sender<Event>>> = OnceLock::new();
static TARGET: AtomicIsize = AtomicIsize::new(0);

pub fn init() -> Receiver<Event> {
    let (tx, rx) = channel();
    let _ = SENDER.set(Mutex::new(tx));
    rx
}

pub fn set_target(hwnd: HWND) {
    TARGET.store(hwnd.0 as isize, Ordering::SeqCst);
}

pub fn target() -> HWND {
    HWND(TARGET.load(Ordering::SeqCst) as *mut _)
}

pub fn post(ev: Event) {
    if let Some(tx) = SENDER.get() {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(ev);
        }
    }
    wake(WM_APP_EVENT);
}

pub fn wake(msg: u32) {
    let hwnd = target();
    if !hwnd.0.is_null() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
        }
    }
}
