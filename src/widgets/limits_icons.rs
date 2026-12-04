//! The providers' own icons, read from their apps installed on this PC (none is bundled).
//! A provider whose app isn't found keeps its letters.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use super::Note;
use crate::events::Event;
use crate::limits::Provider;
use crate::render::image::Pixels;
use crate::render::{Canvas, Rect};
use crate::shell::icons;
use crate::theme::{Tokens, C};

const PREFIX: &str = "limits-icon:";
const PX: u32 = 64;

#[derive(Clone)]
pub struct Icon {
    key: String,
    pixels: Arc<Pixels>,
    /// Nearly white all over, so it needs a dark tile behind it on a light surface.
    pale: bool,
}

impl Icon {
    fn new(key: String, pixels: Pixels) -> Icon {
        let pale = is_pale(&pixels);
        Icon { key, pixels: Arc::new(pixels), pale }
    }

    pub fn draw(&self, cv: &Canvas, r: Rect, t: &Tokens) {
        let surface = t.surface_solid;
        if self.pale && surface.r + surface.g + surface.b > 1.5 {
            cv.fill_rrect(r, r.w * 0.26, C::rgb(0x16171a));
            cv.image(&self.key, &self.pixels, r.inset(r.w * 0.1, r.h * 0.1), 0.0);
        } else {
            cv.image(&self.key, &self.pixels, r, 0.0);
        }
    }
}

/// All but a few of the solid pixels are close to white.
fn is_pale(px: &Pixels) -> bool {
    // Premultiplied, so only nearly solid pixels show their own color.
    let solid = px.pbgra.chunks_exact(4).filter(|p| p[3] > 200);
    let (mut all, mut light) = (0usize, 0usize);
    for p in solid {
        all += 1;
        light += usize::from(p[..3].iter().all(|&c| c > 190));
    }
    all > 0 && light * 100 >= all * 97
}

#[derive(Clone)]
enum State {
    /// Waiting for the source at this index.
    Asked(usize),
    Ready(Icon),
    Missing,
}

fn store() -> MutexGuard<'static, BTreeMap<Provider, State>> {
    static STORE: Mutex<BTreeMap<Provider, State>> = Mutex::new(BTreeMap::new());
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where a provider's icon may come from, best first: its desktop app. The command-line
/// tools carry no icon of their own.
fn sources(p: Provider) -> Vec<String> {
    let app = |id: &str| Some(format!(r"shell:AppsFolder\{id}"));
    let file = |tail: &str| {
        let path = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(tail);
        path.is_file().then(|| path.to_string_lossy().into_owned())
    };
    let found = match p {
        Provider::Claude => [app("Claude_pzs8sxrjxfjjc!Claude"), file(r"AnthropicClaude\claude.exe")],
        Provider::Codex => [app("OpenAI.Codex_2p2nqsd0c76g0!App"), None],
        Provider::Antigravity => [file(r"Programs\antigravity\Antigravity.exe"), app("electron.app.Antigravity")],
    };
    found.into_iter().flatten().collect()
}

fn key(p: Provider, source: usize) -> String {
    format!("{PREFIX}{}:{source}", p.id())
}

/// Asks for the source at `index`; the provider is without an icon past the last.
fn ask(p: Provider, index: usize) -> State {
    match sources(p).into_iter().nth(index) {
        Some(source) => {
            icons::request(key(p, index), source, PX);
            State::Asked(index)
        }
        None => State::Missing,
    }
}

/// Fetches a provider's icon, once.
pub fn want(p: Provider) {
    store().entry(p).or_insert_with(|| ask(p, 0));
}

/// The icon, once it has arrived.
pub fn get(p: Provider) -> Option<Icon> {
    match store().get(&p) {
        Some(State::Ready(icon)) => Some(icon.clone()),
        _ => None,
    }
}

/// Takes in an answer from the icon worker; true when the note was one of ours.
pub fn receive(n: &Note) -> bool {
    let Note::Event(Event::Icon { key: got, pixels }) = n else { return false };
    if !got.starts_with(PREFIX) {
        return false;
    }
    let mut store = store();
    // Every dock and panel sees the answer; only the first finds it still awaited.
    let awaited = store.iter().find_map(|(p, s)| match s {
        State::Asked(i) if key(*p, *i) == *got => Some((*p, *i)),
        _ => None,
    });
    if let Some((p, index)) = awaited {
        let next = match pixels {
            Some(px) => State::Ready(Icon::new(got.clone(), px.clone())),
            None => ask(p, index + 1),
        };
        store.insert(p, next);
    }
    true
}

/// Loads every icon before returning, for drawing snapshots.
#[cfg(test)]
pub fn load_now() {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    let load = || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        for p in Provider::ALL {
            let found = sources(p).iter().enumerate().find_map(|(i, s)| Some(Icon::new(key(p, i), icons::extract(s, PX)?)));
            store().insert(p, found.map_or(State::Missing, State::Ready));
        }
    };
    std::thread::spawn(load).join().unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_all_white_icons_count_as_pale() {
        let icon = |solid: &[[u8; 4]]| is_pale(&Pixels { w: solid.len() as u32, h: 1, pbgra: solid.concat() });
        assert!(icon(&[[255, 255, 255, 255], [0, 0, 0, 0]]));
        assert!(!icon(&[[255, 255, 255, 255], [244, 133, 66, 255]]));
        assert!(!icon(&[[0, 0, 0, 0]]));
    }
}
