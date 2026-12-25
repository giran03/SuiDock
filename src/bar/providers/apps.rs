//! Start-menu and Store apps. The index is built on a worker the first time the bar opens
//! and rebuilt in the background when the Start Menu folders change (checked at most once a
//! minute); the old entries stay usable meanwhile.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;
use crate::events::{self, Event};
use crate::shell::index::{self, Entry};
use crate::widgets::{Kind, Note};

/// How often `warm` looks at the Start Menu folders.
const RECHECK: Duration = Duration::from_secs(60);

enum Outcome {
    /// A fresh index and the fingerprint of the folders it was built from.
    Built(Vec<Entry>, u64),
    Unchanged,
}

/// The worker drops its result here; the UI thread takes it on the next notification.
static READY: Mutex<Option<Outcome>> = Mutex::new(None);

#[derive(Default)]
pub struct Apps {
    entries: Vec<Entry>,
    building: bool,
    checked: Option<Instant>,
    stamp: u64,
}

impl Apps {
    #[cfg(test)]
    pub fn with(entries: Vec<Entry>) -> Self {
        Apps { entries, ..Default::default() }
    }

    fn take_ready(&mut self) -> bool {
        match READY.lock().ok().and_then(|mut r| r.take()) {
            Some(Outcome::Built(v, stamp)) => {
                self.entries = v;
                self.stamp = stamp;
                self.building = false;
                true
            }
            Some(Outcome::Unchanged) => {
                self.building = false;
                false
            }
            None => false,
        }
    }

    fn due(&self) -> bool {
        self.entries.is_empty() || self.checked.is_none_or(|t| t.elapsed() >= RECHECK)
    }
}

fn item(e: &Entry, score: i32) -> Item {
    let mut it = Item::new(e.target.clone(), e.name.clone(), "App", Icon::shell(&e.target, "apps"), Action::Open(e.target.clone()))
        .score(score)
        .learn()
        .more("Run as administrator", Some("Ctrl+Enter"), Action::Run { exe: e.target.clone(), args: String::new(), admin: true });
    if let Some(p) = &e.path {
        it = it.more("Show in File Explorer", Some("Ctrl+Shift+E"), Action::Reveal(p.clone())).more("Copy path", Some("Ctrl+Shift+C"), Action::Copy(p.clone()));
    }
    it = it.more("Uninstall", None, Action::Open("ms-settings:appsfeatures".into())).detail("Name", e.name.clone());
    if let Some(p) = &e.path {
        it = it.detail("Path", p.clone());
    }
    it.detail("Opens", e.target.clone())
}

impl Provider for Apps {
    fn id(&self) -> &'static str {
        "apps"
    }

    fn name(&self) -> &'static str {
        "Apps"
    }

    fn icon(&self) -> &'static str {
        "apps"
    }

    fn query(&mut self, q: &Query, _cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        out.extend(index::scored(&self.entries, &q.text, limit).into_iter().map(|(s, e)| item(e, s)));
    }

    fn home(&mut self, _q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let mut apps: Vec<(i32, &Entry)> = self.entries.iter().map(|e| (cx.frecency(&e.target), e)).collect();
        apps.sort_by_key(|(f, _)| std::cmp::Reverse(*f));
        out.extend(apps.into_iter().take(limit).map(|(f, e)| item(e, f)));
    }

    fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn warm(&mut self) {
        self.take_ready();
        if self.building || !self.due() {
            return;
        }
        self.building = true;
        self.checked = Some(Instant::now());
        let known = (!self.entries.is_empty()).then_some(self.stamp);
        let _ = std::thread::Builder::new().name("suidock-index".into()).spawn(move || {
            let roots = index::start_menu_dirs();
            let stamp = index::tree_stamp(&roots);
            let out = if known == Some(stamp) { Outcome::Unchanged } else { Outcome::Built(index::build(), stamp) };
            if let Ok(mut r) = READY.lock() {
                *r = Some(out);
            }
            events::post_data(Kind::Search, ());
        });
    }

    fn notify(&mut self, n: &Note) -> bool {
        matches!(n, Note::Event(Event::Data { kind: Kind::Search, .. })) && self.take_ready()
    }

    fn busy(&self) -> bool {
        self.building && self.entries.is_empty()
    }
}
