//! Usage limits of the AI subscriptions the user connected. SuiDock never reads or keeps a
//! sign-in token: each provider's own command-line tool reports the numbers, and only
//! percentages, reset times and the plan name are cached.
//!
//! Everything public here is safe to call from the UI thread; fetching happens on workers,
//! which post `Event::Data` for `Kind::AiLimits` when a provider's state changed.

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod proc;

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::widgets::limits_styles::Style;
use crate::widgets::Kind;

const CACHE: &str = "limits.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Provider {
    Claude,
    Codex,
    Antigravity,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::Claude, Provider::Codex, Provider::Antigravity];

    pub fn id(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Antigravity => "antigravity",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::Claude => "Claude",
            Provider::Codex => "Codex",
            Provider::Antigravity => "Antigravity",
        }
    }

    /// Seconds between scheduled reads.
    const INTERVAL: i64 = 300;

    /// Its command-line tool is on this PC. Looks at files only; nothing is run.
    fn installed(self) -> bool {
        match self {
            Provider::Claude => claude::find(),
            Provider::Codex => codex::find(),
            Provider::Antigravity => antigravity::find(),
        }
        .is_some()
    }

    fn fetch(self) -> Fetch {
        match self {
            Provider::Claude => claude::fetch(),
            Provider::Codex => codex::fetch(),
            Provider::Antigravity => antigravity::fetch(),
        }
    }
}

/// One limit window as the provider reports it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Window {
    /// Model pool the window belongs to; empty when the provider has only one.
    pub group: String,
    /// Length of the window; 0 when unknown.
    pub minutes: u32,
    /// Share used, 0 to 100.
    pub used: f32,
    /// Unix seconds.
    pub resets_at: Option<i64>,
}

impl Window {
    /// The window has reset since it was read, so `used` no longer holds.
    pub fn expired(&self, now: i64) -> bool {
        self.resets_at.is_some_and(|t| t <= now)
    }

    /// "5h", "Week", "30d".
    pub fn span_label(&self) -> String {
        match self.minutes {
            0 => "Limit".into(),
            10080 => "Week".into(),
            m if m % 1440 == 0 => format!("{}d", m / 1440),
            m if m % 60 == 0 => format!("{}h", m / 60),
            m => format!("{m}m"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub plan: Option<String>,
    /// Shortest window first within each group.
    pub windows: Vec<Window>,
    /// Unix seconds when the provider produced the numbers.
    pub fetched_at: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    NotInstalled,
    NotSignedIn,
    /// Nothing to show yet; the text says what the user has to do.
    Waiting(String),
    /// A short message for the user, free of paths, account names and raw tool output.
    Error(String),
}

pub type Fetch = Result<Snapshot, Failure>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    High,
}

pub fn level(used: f32) -> Level {
    if used >= 90.0 {
        Level::High
    } else if used >= 75.0 {
        Level::Warn
    } else {
        Level::Ok
    }
}

/// The names of Antigravity's two model pools.
pub const GEMINI: &str = "Gemini";
pub const CLAUDE_GPT: &str = "Claude & GPT";

/// Which of Antigravity's model pools the dock shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pools {
    #[default]
    Gemini,
    ClaudeGpt,
    Both,
}

impl Pools {
    pub const ALL: [Pools; 3] = [Pools::Gemini, Pools::ClaudeGpt, Pools::Both];

    pub fn name(self) -> &'static str {
        match self {
            Pools::Gemini => GEMINI,
            Pools::ClaudeGpt => CLAUDE_GPT,
            Pools::Both => "Both",
        }
    }

    /// The pools to show, in order.
    pub fn groups(self) -> &'static [&'static str] {
        match self {
            Pools::Gemini => &[GEMINI],
            Pools::ClaudeGpt => &[CLAUDE_GPT],
            Pools::Both => &[GEMINI, CLAUDE_GPT],
        }
    }
}

fn yes() -> bool {
    true
}

/// The widget's settings: which providers the user connected, and how it looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub claude: bool,
    pub codex: bool,
    pub antigravity: bool,
    pub style: Style,
    /// Holds a moving style still.
    pub still: bool,
    /// Stands the strips upright, in the styles that have them.
    pub vertical: bool,
    /// Marks the providers with letters in place of their app icons.
    pub letters: bool,
    /// Show remaining percentage (100 - used) instead of used percentage.
    pub remaining: bool,
    /// Sync bar, liquid, and dial accent color with the playing song's cover art.
    #[serde(default = "yes")]
    pub sync_now_playing: bool,
    /// Optional preset or custom `0xRRGGBB` color for bars, liquids, and dials when not synced.
    pub color: Option<u32>,
    /// Which Antigravity limits the dock shows.
    pub pools: Pools,
    /// Connects every provider whose tool is installed.
    pub auto: bool,
    /// Disconnected by hand, so `auto` leaves them alone; in `Provider::ALL` order.
    pub skipped: [bool; 3],
    /// Connected but left off the dock; in `Provider::ALL` order.
    pub hidden: [bool; 3],
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            claude: false,
            codex: false,
            antigravity: false,
            style: Style::default(),
            still: false,
            vertical: false,
            letters: false,
            remaining: false,
            sync_now_playing: true,
            color: None,
            pools: Pools::default(),
            auto: false,
            skipped: [false; 3],
            hidden: [false; 3],
        }
    }
}

impl Opts {
    pub fn upright(self) -> bool {
        self.style.can_stand() && self.vertical
    }

    pub fn of(cfg: &Config) -> Opts {
        cfg.opt(Kind::AiLimits.id())
    }

    pub fn has(self, p: Provider) -> bool {
        match p {
            Provider::Claude => self.claude,
            Provider::Codex => self.codex,
            Provider::Antigravity => self.antigravity,
        }
    }

    fn set(&mut self, p: Provider, on: bool) {
        match p {
            Provider::Claude => self.claude = on,
            Provider::Codex => self.codex = on,
            Provider::Antigravity => self.antigravity = on,
        }
    }

    pub fn hides(self, p: Provider) -> bool {
        self.hidden[p as usize]
    }

    /// The connected providers the dock shows.
    pub fn on_dock(self) -> impl Iterator<Item = Provider> {
        self.enabled().filter(move |p| !self.hides(*p))
    }

    /// The providers `auto` has still to connect.
    fn waiting(self, installed: impl Fn(Provider) -> bool) -> Vec<Provider> {
        Provider::ALL.into_iter().filter(|p| self.auto && !self.has(*p) && !self.skipped[*p as usize] && installed(*p)).collect()
    }

    pub fn enabled(self) -> impl Iterator<Item = Provider> {
        Provider::ALL.into_iter().filter(move |p| self.has(*p))
    }
}

/// What the UI shows for one provider.
#[derive(Clone, Debug, Default)]
pub struct View {
    /// The last good reading, kept while later reads fail.
    pub snapshot: Option<Snapshot>,
    pub failure: Option<Failure>,
    pub busy: bool,
}

impl View {
    /// The reading is old enough to be shown dimmed.
    pub fn stale(&self, now: i64) -> bool {
        self.snapshot.as_ref().is_some_and(|s| now - s.fetched_at > Provider::INTERVAL * 3)
    }
}

/// Why a read is being asked for, which sets how soon after the last one it may run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Urgency {
    Scheduled,
    PanelOpened,
    Refresh,
}

#[derive(Default)]
struct Slot {
    view: View,
    last_try: i64,
    failures: u32,
    /// Bumped on disconnect, so a read still running is thrown away.
    generation: u32,
}

impl Slot {
    fn wait(&self, urgency: Urgency) -> i64 {
        match urgency {
            Urgency::Refresh => 10,
            Urgency::PanelOpened => 60,
            Urgency::Scheduled => (Provider::INTERVAL << self.failures.min(4)).min(3600),
        }
    }

    fn due_in(&self, urgency: Urgency, now: i64) -> i64 {
        // A clock set backwards must not stall reads.
        if self.last_try == 0 || now < self.last_try {
            0
        } else {
            (self.last_try + self.wait(urgency) - now).max(0)
        }
    }

    fn begin(&mut self, now: i64) -> u32 {
        self.view.busy = true;
        self.last_try = now;
        self.generation
    }

    /// Stores a finished read; false when it was for a connection since removed.
    fn finish(&mut self, generation: u32, result: Fetch) -> bool {
        if generation != self.generation {
            return false;
        }
        self.view.busy = false;
        match result {
            Ok(s) => {
                self.view.snapshot = Some(s);
                self.view.failure = None;
                self.failures = 0;
            }
            Err(f) => {
                if matches!(f, Failure::NotInstalled | Failure::NotSignedIn) {
                    self.view.snapshot = None;
                }
                if matches!(f, Failure::Waiting(_)) {
                    self.failures = 0;
                } else {
                    self.failures = self.failures.saturating_add(1);
                }
                self.view.failure = Some(f);
            }
        }
        true
    }

    fn clear(&mut self) {
        let generation = self.generation.wrapping_add(1);
        *self = Slot { generation, ..Slot::default() };
    }
}

type Store = BTreeMap<Provider, Slot>;

fn store() -> MutexGuard<'static, Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            let cached: BTreeMap<String, Snapshot> = crate::config::load_json(CACHE);
            let slot = |p: Provider| {
                let snapshot = cached.get(p.id()).cloned();
                (p, Slot { view: View { snapshot, ..View::default() }, ..Slot::default() })
            };
            Mutex::new(Provider::ALL.into_iter().map(slot).collect())
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn save_cache() {
    // Held from the snapshot to the write, so an older one never lands last.
    static SAVE: Mutex<()> = Mutex::new(());
    let _writing = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    let cached: BTreeMap<&str, Snapshot> =
        store().iter().filter_map(|(p, s)| s.view.snapshot.clone().map(|v| (p.id(), v))).collect();
    crate::config::save_json(CACHE, &cached);
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn view(p: Provider) -> View {
    store().get(&p).map(|s| s.view.clone()).unwrap_or_default()
}

/// Starts a read for each connected provider that is due.
pub fn poll(opts: Opts, urgency: Urgency) {
    for p in opts.enabled() {
        let now = now();
        let generation = {
            let mut st = store();
            let slot = st.entry(p).or_default();
            if slot.view.busy || slot.due_in(urgency, now) > 0 {
                continue;
            }
            slot.begin(now)
        };
        let spawned = std::thread::Builder::new().name(format!("limits-{}", p.id())).spawn(move || {
            let result = std::panic::catch_unwind(|| p.fetch()).unwrap_or_else(|_| Err(Failure::Error("The read failed".into())));
            let kept = store().entry(p).or_default().finish(generation, result);
            if kept {
                save_cache();
                crate::events::post_data(Kind::AiLimits, ());
            }
        });
        if spawned.is_err() {
            store().entry(p).or_default().finish(generation, Err(Failure::Error("The read could not start".into())));
        }
    }
}

/// Milliseconds until the next scheduled read, or None with nothing connected.
pub fn next_due_ms(opts: Opts) -> Option<u32> {
    let now = now();
    let st = store();
    opts.enabled()
        .map(|p| st.get(&p).map_or(0, |s| if s.view.busy { Provider::INTERVAL } else { s.due_in(Urgency::Scheduled, now) }))
        .min()
        .map(|s| (s.clamp(5, 3600) * 1000) as u32)
}

/// Connects a provider: saves the choice and reads it. Call from `app::defer`.
pub fn connect(p: Provider) {
    set_enabled(p, true);
    read_now(&[p]);
}

fn read_now(providers: &[Provider]) {
    let mut opts = Opts::default();
    for p in providers {
        opts.set(*p, true);
    }
    poll(opts, Urgency::Refresh);
}

/// Switches automatic connecting. Turning it on also takes back providers disconnected by
/// hand; turning it off leaves the connections as they are. Call from `app::defer`.
pub fn set_auto(on: bool) {
    change(move |o| {
        o.auto = on;
        if on {
            o.skipped = [false; 3];
        }
    });
    if on {
        // Queued behind the change above, so it reads the settings as they then are.
        crate::app::defer(|| {
            let found = crate::app::with(|a| Opts::of(&a.cfg).waiting(Provider::installed));
            connect_found(found.unwrap_or_default());
        });
    }
}

/// Connects, if the user asked for that, whatever tool has turned up. Safe to call often.
pub fn connect_installed(opts: Opts) {
    if opts.auto {
        connect_found(opts.waiting(Provider::installed));
    }
}

fn connect_found(found: Vec<Provider>) {
    if found.is_empty() {
        return;
    }
    let on = found.clone();
    change(move |o| on.iter().for_each(|p| o.set(*p, true)));
    read_now(&found);
}

/// Disconnects a provider and forgets its numbers. Call from `app::defer`.
pub fn disconnect(p: Provider) {
    set_enabled(p, false);
    store().entry(p).or_default().clear();
    save_cache();
    crate::events::post_data(Kind::AiLimits, ());
}

/// Leaves a connected provider off the dock, or puts it back. Call from `app::defer`.
pub fn set_hidden(p: Provider, hidden: bool) {
    change(move |o| o.hidden[p as usize] = hidden);
}

/// Picks how usage is drawn. Call from `app::defer`.
pub fn set_style(style: Style) {
    change(move |o| o.style = style);
}

/// Lays the strips flat or stands them upright. Call from `app::defer`.
pub fn set_vertical(vertical: bool) {
    change(move |o| o.vertical = vertical);
}

/// Picks the Antigravity limits shown on the dock. Call from `app::defer`.
pub fn set_pools(pools: Pools) {
    change(move |o| o.pools = pools);
}

/// Swaps between app icons and letters. Call from `app::defer`.
pub fn toggle_icons() {
    change(|o| o.letters = !o.letters);
}

/// Starts or holds the moving styles. Call from `app::defer`.
pub fn toggle_motion() {
    change(|o| o.still = !o.still);
}

/// Switches between remaining quota and used percentage. Call from `app::defer`.
pub fn toggle_remaining() {
    change(|o| o.remaining = !o.remaining);
}

fn change(edit: impl FnOnce(&mut Opts) + 'static) {
    crate::app::update_config(move |c| {
        let mut o = Opts::of(c);
        edit(&mut o);
        c.set_opt(Kind::AiLimits.id(), &o);
    });
}

fn set_enabled(p: Provider, on: bool) {
    change(move |o| {
        o.set(p, on);
        o.skipped[p as usize] = !on;
        // A new connection shows.
        o.hidden[p as usize] = false;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_reads_back_off_and_keep_the_last_numbers() {
        let mut s = Slot::default();
        assert_eq!(s.due_in(Urgency::Scheduled, 1000), 0);
        let g = s.begin(1000);
        assert!(s.finish(g, Ok(Snapshot { fetched_at: 1000, ..Default::default() })));
        assert_eq!(s.due_in(Urgency::Scheduled, 1000), 300);
        assert_eq!(s.due_in(Urgency::Refresh, 1000), 10);
        for _ in 0..8 {
            let g = s.begin(2000);
            s.finish(g, Err(Failure::Error("x".into())));
        }
        assert_eq!(s.due_in(Urgency::Scheduled, 2000), 3600);
        assert!(s.view.snapshot.is_some());
        let g = s.begin(3000);
        s.finish(g, Err(Failure::NotSignedIn));
        assert!(s.view.snapshot.is_none());
        assert_eq!(s.due_in(Urgency::Scheduled, 10), 0);
    }

    #[test]
    fn a_read_finishing_after_disconnect_is_dropped() {
        let mut s = Slot::default();
        let g = s.begin(1);
        s.clear();
        assert!(!s.finish(g, Ok(Snapshot::default())));
        assert!(s.view.snapshot.is_none() && !s.view.busy);
    }

    #[test]
    fn auto_connect_takes_installed_tools_not_disconnected_by_hand() {
        let all = |_| true;
        assert!(Opts::default().waiting(all).is_empty(), "off unless asked for");
        let o = Opts { auto: true, claude: true, skipped: [false, true, false], ..Default::default() };
        assert_eq!(o.waiting(all), [Provider::Antigravity]);
        assert!(o.waiting(|_| false).is_empty());
    }

    #[test]
    fn windows_are_named_by_their_length_and_expire() {
        let label = |minutes| Window { minutes, ..Default::default() }.span_label();
        assert_eq!([label(300), label(10080), label(43200), label(0)], ["5h", "Week", "30d", "Limit"]);
        let w = Window { resets_at: Some(100), ..Default::default() };
        assert!(w.expired(100) && !w.expired(99));
        assert_eq!([level(10.0), level(75.0), level(90.0)], [Level::Ok, Level::Warn, Level::High]);
    }
}
