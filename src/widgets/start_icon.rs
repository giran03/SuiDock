//! The Start button's icon: one of the preset symbols, or the user's own picture, still or
//! animated. A picked file is copied into the data folder, and the settings keep only that
//! copy's name, so that imported settings cannot point SuiDock at other files.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use windows::core::{w, PWSTR};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH};

use super::{ui, Env, Kind};
use crate::app;
use crate::render::animation::{self, Animation};
use crate::render::{Canvas, Rect};

/// Symbols offered for the button; the first is the default.
pub const PRESETS: [&str; 12] =
    ["grid_view", "apps", "window", "bolt", "star", "favorite", "home", "rocket_launch", "diamond", "pets", "coffee", "local_fire_department"];
/// Longest side the frames are kept at, pixels: enough for a large dock at 200%.
const ICON_PX: u32 = 128;
const FOLDER: &str = "icons";
const PREFIX: &str = "start-";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Opts {
    /// A name from `PRESETS`.
    pub icon: String,
    /// File name of the user's picture in the icons folder; empty for a preset.
    pub image: String,
    pub animate: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { icon: PRESETS[0].into(), image: String::new(), animate: true }
    }
}

impl Opts {
    /// The preset chosen, or the default for a name that is not one.
    pub fn preset(&self) -> &'static str {
        PRESETS.into_iter().find(|p| *p == self.icon).unwrap_or(PRESETS[0])
    }

    pub fn image_name(&self) -> Option<&str> {
        Some(self.image.as_str()).filter(|n| valid_name(n))
    }
}

/// Only names that `import` makes: no folders, and nothing outside the icons folder.
fn valid_name(name: &str) -> bool {
    let Some((hash, ext)) = name.strip_prefix(PREFIX).and_then(|n| n.split_once('.')) else { return false };
    hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && ["png", "jpg", "gif", "bmp", "webp", "ico", "tif"].contains(&ext)
}

fn folder() -> PathBuf {
    crate::config::data_dir().join(FOLDER)
}

#[derive(Clone)]
pub enum State {
    Loading,
    Ready(Arc<Animation>),
    Failed(String),
}

struct Loaded {
    name: String,
    state: State,
    since: Instant,
}

/// Sent to the widgets once a picture has been decoded, or could not be.
#[derive(Debug)]
pub struct Decoded;

/// The picture in use. Every dock shows the same one, in step.
static CURRENT: Mutex<Option<Loaded>> = Mutex::new(None);

fn current() -> std::sync::MutexGuard<'static, Option<Loaded>> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner())
}

/// At most `MAX_FILE` bytes of the file, however large it has become.
fn read_limited(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(animation::MAX_FILE + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > animation::MAX_FILE {
        return Err("the file is larger than 8 MB".into());
    }
    Ok(bytes)
}

/// The state of the picture `name`, starting to decode it on a worker when it is new.
pub fn state(name: &str) -> (State, Instant) {
    let mut current = current();
    if let Some(l) = current.as_ref().filter(|l| l.name == name) {
        return (l.state.clone(), l.since);
    }
    let since = Instant::now();
    *current = Some(Loaded { name: name.into(), state: State::Loading, since });
    drop(current);
    let name = name.to_string();
    std::thread::spawn(move || {
        let loaded = read_limited(&folder().join(&name)).and_then(|b| animation::load(&b, ICON_PX));
        let state = match loaded {
            Ok(a) => State::Ready(Arc::new(a)),
            Err(e) => {
                crate::log(&format!("start icon: {e}"));
                State::Failed(e)
            }
        };
        if let Some(l) = self::current().as_mut().filter(|l| l.name == name) {
            l.state = state;
            l.since = Instant::now();
        }
        crate::events::post_data(Kind::Start, Decoded);
    });
    (State::Loading, since)
}

/// Frees the decoded picture from memory when switching back to a preset icon.
pub fn clear_cache() {
    *current() = None;
}

/// Ms until the button's picture shows its next frame; None when it holds still.
pub fn next_frame_ms(opts: &Opts) -> Option<u32> {
    let name = opts.image_name().filter(|_| opts.animate)?;
    let (State::Ready(a), since) = state(name) else { return None };
    (a.animated() && crate::sys::animations_enabled()).then(|| a.at(since.elapsed().as_millis() as u64).1)
}

/// Draws the button's icon in `r`: the picture when there is one ready, else the preset.
pub fn draw(cv: &mut Canvas, r: Rect, opts: &Opts, env: &Env) {
    if let Some(name) = opts.image_name() {
        if let (State::Ready(a), since) = state(name) {
            let playing = opts.animate && a.animated() && crate::sys::animations_enabled();
            let index = if playing { a.at(since.elapsed().as_millis() as u64).0 } else { 0 };
            if let Some(frame) = a.frames.get(index) {
                // A picture has no built-in margin as a symbol does, so it is drawn a bit larger.
                let side = (env.icon * 1.3).min(r.h - 8.0).min(r.w - 4.0);
                if side > 0.0 {
                    let px = &frame.pixels;
                    let scale = side / px.w.max(px.h).max(1) as f32;
                    let (w, h) = (px.w as f32 * scale, px.h as f32 * scale);
                    cv.image_frame(name, index as u64, px, Rect::new(r.cx() - w / 2.0, r.cy() - h / 2.0, w, h), 0.0);
                    return;
                }
            }
        }
    }
    cv.icon(opts.preset(), r.cx(), r.cy(), env.icon, env.t.text, true);
}

/// FNV-1a, to give each picture its own file name.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// Checks the picture at `path` and copies it into `dir`; returns the copy's name.
fn import(path: &Path, dir: &Path) -> Result<String, String> {
    let bytes = read_limited(path)?;
    let info = animation::probe(&bytes)?;
    let name = format!("{PREFIX}{:016x}.{}", hash(&bytes), info.ext);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(&name), bytes).map_err(|e| e.to_string())?;
    Ok(name)
}

/// Removes the copies of earlier pictures.
fn remove_others(dir: &Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().is_some_and(|n| n != keep && valid_name(n)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn pick_file() -> Option<PathBuf> {
    const FILTER: [COMDLG_FILTERSPEC; 1] =
        [COMDLG_FILTERSPEC { pszName: w!("Images"), pszSpec: w!("*.png;*.jpg;*.jpeg;*.gif;*.webp;*.bmp;*.ico;*.tif;*.tiff") }];
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dlg.SetFileTypes(&FILTER).ok()?;
        let options = dlg.GetOptions().ok()?;
        dlg.SetOptions(options | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST).ok()?;
        dlg.Show(Some(crate::events::target())).ok()?;
        let item = dlg.GetResult().ok()?;
        let p: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// Asks for a picture and puts it on the button. Call through `app::defer`: the dialog pumps
/// messages.
pub fn pick() {
    let Some(path) = pick_file() else { return };
    let dir = folder();
    match import(&path, &dir) {
        Ok(name) => {
            // Decode afresh even when the same picture is picked again after a failure.
            *current() = None;
            remove_others(&dir, &name);
            app::update_config(move |c| {
                let mut o: Opts = c.opt(Kind::Start.id());
                o.image = name;
                c.set_opt(Kind::Start.id(), &o);
            });
        }
        Err(e) => ui::alert_dialog("Start icon", &format!("Could not use this image: {e}"), "warning"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_copies_made_here_can_be_named() {
        assert!(valid_name("start-0123456789abcdef.gif"));
        for bad in [
            "",
            "photo.gif",
            "start-0123456789abcdef.exe",
            "start-0123456789abcde.gif",
            "start-0123456789abcdef.gif/../x",
            "..\\start-0123456789abcdef.gif",
            "C:\\start-0123456789abcdef.gif",
            "start-../../../../abcd.gif",
            "start-0123456789abcdef.gif:stream",
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
        let o = Opts { image: "..\\secret.png".into(), icon: "nope".into(), ..Default::default() };
        assert_eq!((o.image_name(), o.preset()), (None, "grid_view"));
    }

    #[test]
    fn settings_without_the_new_fields_keep_the_default_icon() {
        let o: Opts = serde_json::from_str("{}").unwrap();
        assert_eq!(o, Opts::default());
        assert!(o.animate && o.image_name().is_none());
    }

    #[test]
    fn a_file_that_is_not_a_picture_is_not_copied() {
        let dir = std::env::temp_dir().join(format!("suidock-icon-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("not-a-picture.gif");
        std::fs::write(&source, b"hello").unwrap();
        let copies = dir.join("copies");
        assert!(import(&source, &copies).is_err());
        assert!(!copies.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
