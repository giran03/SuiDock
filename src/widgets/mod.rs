//! Widget contract. Widgets are event-driven: they redraw only when `notify`, `click`,
//! `wheel`, `hover` or `tick` return true, and they only get ticks at the interval they
//! ask for while visible. Each widget owns its own data source and state.
//!
//! Re-entrancy rule: anything that can pump messages (ShellExecute, menus, dialogs, COM
//! calls into other processes) must go through `crate::app::defer`, which runs it after the
//! app state is released.

mod app_fx;
pub mod apps;
pub mod battery;
mod battery_popup;
pub mod battery_watch;
pub mod calendar;
pub mod clips;
pub mod clock;
pub mod commands;
pub mod controls;
mod event_form;
pub mod files;
pub mod focus;
pub mod launcher;
pub mod limits;
pub mod limits_icons;
pub mod limits_styles;
pub mod media;
pub mod mixer;
pub mod monitors;
pub mod notes;
pub mod reading;
pub mod reminders;
pub mod screentime;
pub mod start;
pub mod start_icon;
pub mod sun;
pub mod system;
pub mod todos;
pub mod tray;
pub mod vdesktop;
pub mod volume;
pub mod worldclock;
pub mod ui;

use chrono::{DateTime, Local};
use windows::Win32::Foundation::{HWND, RECT};

use crate::config::{Config, Edge};
use crate::events::Event;
use crate::render::{Canvas, Pt, Rect};
use crate::theme::Tokens;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Start,
    Apps,
    ShowDesktop,
    Notifications,
    Tray,
    TrayPins,
    VirtualDesktops,
    Search,
    Cpu,
    Ram,
    Network,
    Storage,
    Temperature,
    Battery,
    Wifi,
    Bluetooth,
    Airplane,
    Hotspot,
    Brightness,
    ThemeToggle,
    Dnd,
    Language,
    Keyboard,
    Volume,
    AudioOutput,
    Microphone,
    NowPlaying,
    Clock,
    WorldClock,
    SunTimes,
    Pomodoro,
    Timer,
    Stopwatch,
    ScreenTime,
    Timeline,
    Todos,
    Notes,
    Commands,
    Clipboard,
    Downloads,
    Screenshots,
    Recent,
    Stack,
    RecycleBin,
    Update,
    AiLimits,
}

impl Kind {
    pub const ALL: [Kind; 46] = [
        Kind::Start,
        Kind::Apps,
        Kind::ShowDesktop,
        Kind::Notifications,
        Kind::Tray,
        Kind::TrayPins,
        Kind::VirtualDesktops,
        Kind::Search,
        Kind::Cpu,
        Kind::Ram,
        Kind::Network,
        Kind::Storage,
        Kind::Temperature,
        Kind::Battery,
        Kind::Wifi,
        Kind::Bluetooth,
        Kind::Airplane,
        Kind::Hotspot,
        Kind::Brightness,
        Kind::ThemeToggle,
        Kind::Dnd,
        Kind::Language,
        Kind::Keyboard,
        Kind::Volume,
        Kind::AudioOutput,
        Kind::Microphone,
        Kind::NowPlaying,
        Kind::Clock,
        Kind::WorldClock,
        Kind::SunTimes,
        Kind::Pomodoro,
        Kind::Timer,
        Kind::Stopwatch,
        Kind::ScreenTime,
        Kind::Timeline,
        Kind::Todos,
        Kind::Notes,
        Kind::Commands,
        Kind::Clipboard,
        Kind::Downloads,
        Kind::Screenshots,
        Kind::Recent,
        Kind::Stack,
        Kind::RecycleBin,
        Kind::Update,
        Kind::AiLimits,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Kind::Start => "start",
            Kind::Apps => "apps",
            Kind::ShowDesktop => "show_desktop",
            Kind::Notifications => "notifications",
            Kind::Tray => "tray",
            Kind::TrayPins => "tray_pins",
            Kind::VirtualDesktops => "virtual_desktops",
            Kind::Search => "search",
            Kind::Cpu => "cpu",
            Kind::Ram => "ram",
            Kind::Network => "network",
            Kind::Storage => "storage",
            Kind::Temperature => "temperature",
            Kind::Battery => "battery",
            Kind::Wifi => "wifi",
            Kind::Bluetooth => "bluetooth",
            Kind::Airplane => "airplane",
            Kind::Hotspot => "hotspot",
            Kind::Brightness => "brightness",
            Kind::ThemeToggle => "theme_toggle",
            Kind::Dnd => "dnd",
            Kind::Language => "language",
            Kind::Keyboard => "keyboard",
            Kind::Volume => "volume",
            Kind::AudioOutput => "audio_output",
            Kind::Microphone => "microphone",
            Kind::NowPlaying => "now_playing",
            Kind::Clock => "clock",
            Kind::WorldClock => "world_clock",
            Kind::SunTimes => "sun_times",
            Kind::Pomodoro => "pomodoro",
            Kind::Timer => "timer",
            Kind::Stopwatch => "stopwatch",
            Kind::ScreenTime => "screen_time",
            Kind::Timeline => "timeline",
            Kind::Todos => "todos",
            Kind::Notes => "notes",
            Kind::Commands => "commands",
            Kind::Clipboard => "clipboard",
            Kind::Downloads => "downloads",
            Kind::Screenshots => "screenshots",
            Kind::Recent => "recent",
            Kind::Stack => "stack",
            Kind::RecycleBin => "recycle_bin",
            Kind::Update => "update",
            Kind::AiLimits => "limits",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Start => "Start",
            Kind::Apps => "Apps",
            Kind::ShowDesktop => "Show desktop",
            Kind::Notifications => "Notifications",
            Kind::Tray => "System tray",
            Kind::TrayPins => "Pinned tray apps",
            Kind::VirtualDesktops => "Virtual desktops",
            Kind::Search => "Command Bar",
            Kind::Cpu => "CPU",
            Kind::Ram => "Memory",
            Kind::Network => "Network",
            Kind::Storage => "Storage",
            Kind::Temperature => "Temperature",
            Kind::Battery => "Battery",
            Kind::Wifi => "Wi-Fi",
            Kind::Bluetooth => "Bluetooth",
            Kind::Airplane => "Airplane mode",
            Kind::Hotspot => "Mobile hotspot",
            Kind::Brightness => "Brightness",
            Kind::ThemeToggle => "Dark mode",
            Kind::Dnd => "Do not disturb",
            Kind::Language => "Keyboard language",
            Kind::Keyboard => "Touch keyboard",
            Kind::Volume => "Volume",
            Kind::AudioOutput => "Audio output",
            Kind::Microphone => "Microphone",
            Kind::NowPlaying => "Now playing",
            Kind::Clock => "Clock",
            Kind::WorldClock => "World clocks",
            Kind::SunTimes => "Sunrise and sunset",
            Kind::Pomodoro => "Pomodoro",
            Kind::Timer => "Timer",
            Kind::Stopwatch => "Stopwatch",
            Kind::ScreenTime => "Screen time",
            Kind::Timeline => "Day timeline",
            Kind::Todos => "Todos",
            Kind::Notes => "Notes",
            Kind::Commands => "Commands",
            Kind::Clipboard => "Clipboard history",
            Kind::Downloads => "Downloads",
            Kind::Screenshots => "Screenshots",
            Kind::Recent => "Recent files",
            Kind::Stack => "Folder stack",
            Kind::RecycleBin => "Recycle Bin",
            Kind::Update => "SuiDock update",
            Kind::AiLimits => "AI limits",
        }
    }

    /// Submenu the edit menu lists the widget under.
    pub fn group(self) -> &'static str {
        match self {
            Kind::Start | Kind::Apps | Kind::ShowDesktop | Kind::Notifications | Kind::Tray | Kind::TrayPins | Kind::VirtualDesktops | Kind::Search | Kind::Update => "Shell",
            Kind::Cpu | Kind::Ram | Kind::Network | Kind::Storage | Kind::Temperature => "Monitors",
            Kind::Battery | Kind::Wifi | Kind::Bluetooth | Kind::Airplane | Kind::Hotspot | Kind::Brightness | Kind::ThemeToggle | Kind::Dnd | Kind::Language | Kind::Keyboard => "Controls",
            Kind::Volume | Kind::AudioOutput | Kind::Microphone | Kind::NowPlaying => "Audio",
            Kind::Clock | Kind::WorldClock | Kind::SunTimes | Kind::Pomodoro | Kind::Timer | Kind::Stopwatch | Kind::ScreenTime | Kind::Timeline => "Time",
            Kind::Todos | Kind::Notes | Kind::Commands | Kind::Clipboard | Kind::AiLimits => "Productivity",
            Kind::Downloads | Kind::Screenshots | Kind::Recent | Kind::Stack | Kind::RecycleBin => "Files",
        }
    }

    #[allow(dead_code)]
    pub const GROUPS: [&'static str; 7] = ["Shell", "Monitors", "Controls", "Audio", "Time", "Productivity", "Files"];

    pub fn from_id(id: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.id() == id)
    }

    /// Hidden while Pomodoro Focus mode is active.
    pub fn is_distracting(self) -> bool {
        matches!(
            self,
            Kind::NowPlaying | Kind::Notifications | Kind::Downloads | Kind::Screenshots | Kind::Recent | Kind::Tray
        )
    }
}

/// The percents one wheel notch can change a level by, for Volume and Brightness.
pub const WHEEL_STEPS: [u32; 5] = [1, 2, 4, 5, 10];

/// Read-only context handed to widgets.
#[derive(Clone, Copy)]
pub struct Env<'a> {
    pub t: &'a Tokens,
    pub cfg: &'a Config,
    pub now: DateTime<Local>,
    pub hwnd: HWND,
    /// DIP -> physical pixel factor.
    pub scale: f32,
    /// Bar (capsule) height and icon size, DIPs.
    pub bar: f32,
    pub icon: f32,
    pub edge: Edge,
    /// Monitor and dock window rectangles, physical screen pixels.
    pub monitor: RECT,
    pub window: RECT,
    /// This dock is on the primary monitor.
    pub primary: bool,
    /// More than one dock is running (one per monitor).
    pub multi: bool,
    /// The dock itself, for the settings window to preview a widget from. Set only where
    /// the dock is not being changed (`Dock::with_env`).
    pub dock: Option<&'a crate::dock::Dock>,
}

impl Env<'_> {
    /// Width of one line of text in DIPs (real DirectWrite metrics).
    pub fn measure(&self, s: &str, font: crate::render::text::Font, size: f32, weight: u32) -> f32 {
        crate::render::canvas::text_width(s, font, size, weight)
    }

    /// Screen-pixel Y coordinate of the dock's inner edge (above the bar on Bottom,
    /// below it on Top), excluding any transparent pop-out headroom.
    pub fn dock_edge_y(&self) -> i32 {
        let head_px = (crate::dock::shape::pop_headroom(self.cfg) * self.scale).round() as i32;
        match self.edge {
            Edge::Bottom => self.window.top + head_px,
            Edge::Top => self.window.bottom - head_px,
        }
    }

    /// Anchor for a panel or menu: the widget's centre on the dock's outer edge, screen px.
    pub fn anchor(&self, r: Rect) -> (i32, i32) {
        let (x, _) = self.to_screen(Pt { x: r.cx(), y: 0.0 });
        (x, self.dock_edge_y())
    }

    /// Converts a point in dock DIPs to physical screen pixels (for menus and popups).
    pub fn to_screen(self, p: Pt) -> (i32, i32) {
        (self.window.left + (p.x * self.scale).round() as i32, self.window.top + (p.y * self.scale).round() as i32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Btn { Left, Right, Middle }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
}

pub enum Note<'a> {
    /// A worker or WinRT callback result (events.rs).
    Event(&'a Event),
    /// WM_POWERBROADCAST.
    Power,
    /// WM_SETTINGCHANGE (theme, locale, wallpaper...).
    Setting,
    /// RegisterShellHookWindow message: HSHELL_* code and the window it concerns.
    #[allow(dead_code)]
    ShellHook { code: u32, hwnd: HWND },
    /// WinEvent forwarded by the window tracker; widgets re-read `shell::windows`.
    WindowsChanged,
    /// The interval asked for by `tick_ms` elapsed.
    Tick,
    /// Display or DPI changed.
    Display,
}

/// An entry a widget adds to its right-click menu. An empty label is a separator.
#[derive(Clone, Debug, Default)]
pub struct MenuItem {
    /// Local id 0..=99, handed back to `menu_pick`.
    pub id: u32,
    pub label: String,
    pub checked: bool,
}

impl MenuItem {
    pub fn new(id: u32, label: impl Into<String>, checked: bool) -> Self {
        MenuItem { id, label: label.into(), checked }
    }
    pub fn separator() -> Self {
        MenuItem::default()
    }
}

pub trait Widget {
    fn kind(&self) -> Kind;

    /// A stand-in for the settings preview to draw in place of this widget, filled with
    /// made-up content; None to draw the widget as it is.
    fn preview_sample(&self, _env: &Env) -> Option<Box<dyn Widget>> {
        None
    }

    /// Called once after the dock window exists (register notifications here).
    fn attach(&mut self, _env: &Env) {}

    /// Desired width in DIPs; `max` is the space available in its zone.
    fn width(&self, env: &Env, max: f32) -> f32;

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env);

    /// Returns true to redraw. A right click that returns false opens the dock menu.
    fn click(&mut self, _at: Pt, _r: Rect, _btn: Btn, _mods: Mods, _env: &Env) -> bool {
        false
    }

    /// `delta` in notches (+1 = away from the user).
    fn wheel(&mut self, _delta: f32, _at: Pt, _r: Rect, _env: &Env) -> bool {
        false
    }

    /// `at` is None when the pointer left the widget.
    fn hover(&mut self, _at: Option<Pt>, _r: Rect, _env: &Env) -> bool {
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        None
    }

    fn notify(&mut self, _n: &Note, _env: &Env) -> bool {
        false
    }

    /// Milliseconds until the widget next needs a `Note::Tick`, or None when idle.
    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        None
    }

    /// True while the widget runs its own animation and wants a frame every vblank.
    fn animating(&self) -> bool {
        false
    }

    /// Extra entries for this widget's right-click menu (style choices, options).
    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        Vec::new()
    }

    /// A `menu` entry was picked. Change own settings with `app::update_config` +
    /// `Config::set_opt`, or open a panel. Returns true to redraw.
    fn menu_pick(&mut self, _id: u32, _env: &Env) -> bool {
        false
    }

    /// The left button went down (`Some`) or was let go (None). Returns true to redraw.
    fn press(&mut self, _at: Option<Pt>, _r: Rect, _env: &Env) -> bool {
        false
    }

    /// Pointer moved while this widget owns a press; returns true to redraw.
    fn drag_move(&mut self, _at: Pt, _r: Rect, _env: &Env) -> bool {
        false
    }

    /// True while this widget is actively dragging internally (suppresses click & dock hover).
    fn dragging(&self) -> bool {
        false
    }

    /// The item being dragged, as the key it is skipped by while picked up (`dock::sprite`).
    fn drag_item(&self) -> Option<String> {
        None
    }

    /// The dragged item, centred in `r`.
    fn draw_item(&self, _cv: &mut Canvas, _r: Rect, _env: &Env) {}

    /// Where the dragged item sits if let go over `target` now; None when it leaves this widget.
    fn item_home(&self, _r: Rect, _env: &Env, _target: Option<(Kind, Pt, Rect)>) -> Option<Pt> {
        None
    }

    /// The dragged item is off the dock: undo what the drag has rearranged so far.
    fn drag_off(&mut self) -> bool {
        false
    }

    /// Ms until the widget's picture shows its next frame, or None while it holds still.
    /// The dock redraws then, without the tick every widget would get.
    fn frame_ms(&self, _env: &Env) -> Option<u32> {
        None
    }

    /// Told whether the dock is out of sight (locked, fullscreen, tucked away), when
    /// nothing may draw the widget: what it holds open only while seen is let go.
    fn unseen(&mut self, _unseen: bool) {}

    /// The kinds on the dock this widget sits on, told after every rebuild.
    fn host_kinds(&mut self, _kinds: &[Kind]) {}

    /// Shift+right-click on an item with a menu of its own. False leaves the click to the
    /// dock menu.
    fn shift_click(&mut self, _at: Pt, _r: Rect, _env: &Env) -> bool {
        false
    }

    /// An item dragged out of this widget (see `dragging`) was let go over `target`: the
    /// widget under the pointer, the point in its layout and its rectangle. Not called when
    /// the drag is cancelled; `press(None)` follows either way.
    fn drop_item(&mut self, _target: Option<(Kind, Pt, Rect)>, _env: &Env) {}

    /// What letting go of the dragged item over `target` would do.
    fn drop_hint(&self, _target: Option<(Kind, Pt, Rect)>, _env: &Env) -> Option<&'static str> {
        None
    }

    /// The part of the widget at `at` that the sliding hover pill sits behind, or None for
    /// no pill there.
    fn hover_rect(&self, _at: Pt, r: Rect, _env: &Env) -> Option<Rect> {
        self.hover_pill().then_some(r)
    }

    /// A colour that stands for what the widget shows now, for the glass to pick up.
    fn accent_hint(&self) -> Option<crate::theme::C> {
        None
    }

    /// False when the widget animates presses itself, so the dock leaves it alone.
    fn press_whole(&self) -> bool {
        true
    }

    /// Whether the dock should draw its generic hover pill behind this widget.
    fn hover_pill(&self) -> bool {
        true
    }
}

pub fn create(kind: Kind) -> Box<dyn Widget> {
    match kind {
        Kind::Start => Box::new(start::Start::new()),
        Kind::Apps => Box::new(apps::Apps::new()),
        Kind::ShowDesktop => Box::new(system::ShowDesktop::new()),
        Kind::Notifications => Box::new(system::Notifications::new()),
        Kind::Tray => tray::create(kind),
        Kind::TrayPins => tray::create_pins(kind),
        Kind::VirtualDesktops => vdesktop::create(kind),
        Kind::Search => launcher::create(kind),
        Kind::Cpu => monitors::create(kind),
        Kind::Ram => monitors::create(kind),
        Kind::Network => monitors::create(kind),
        Kind::Storage => monitors::create(kind),
        Kind::Temperature => monitors::create(kind),
        Kind::Battery => Box::new(battery::Battery::new()),
        Kind::Wifi => controls::create(kind),
        Kind::Bluetooth => controls::create(kind),
        Kind::Airplane => controls::create(kind),
        Kind::Hotspot => controls::create(kind),
        Kind::Brightness => controls::create(kind),
        Kind::ThemeToggle => controls::create(kind),
        Kind::Dnd => controls::create(kind),
        Kind::Language => controls::create(kind),
        Kind::Keyboard => controls::create(kind),
        Kind::Volume => Box::new(volume::Volume::new()),
        Kind::AudioOutput => controls::create(kind),
        Kind::Microphone => controls::create(kind),
        Kind::NowPlaying => Box::new(media::NowPlaying::new()),
        Kind::Clock => Box::new(clock::Clock::new()),
        Kind::WorldClock => worldclock::create(kind),
        Kind::SunTimes => sun::create(kind),
        Kind::Pomodoro => Box::new(focus::Pomodoro::new()),
        Kind::Timer => Box::new(focus::Timer::new()),
        Kind::Stopwatch => Box::new(focus::Stopwatch::new()),
        Kind::ScreenTime => screentime::create(kind),
        Kind::Timeline => screentime::create(kind),
        Kind::Todos => todos::create(kind),
        Kind::Notes => notes::create(kind),
        Kind::Commands => commands::create(kind),
        Kind::Clipboard => clips::create(kind),
        Kind::Downloads => files::create(kind),
        Kind::Screenshots => files::create(kind),
        Kind::Recent => files::create(kind),
        Kind::Stack => files::create(kind),
        Kind::RecycleBin => files::create(kind),
        Kind::Update => Box::new(system::Update),
        Kind::AiLimits => Box::new(limits::AiLimits::default()),
    }
}

/// Placeholder for a widget whose module is not written yet: an icon and its name.
pub struct Stub(Kind);

pub fn stub(kind: Kind) -> Box<dyn Widget> {
    Box::new(Stub(kind))
}

impl Widget for Stub {
    fn kind(&self) -> Kind {
        self.0
    }
    fn width(&self, env: &Env, _max: f32) -> f32 {
        icon_cell(env)
    }
    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        cv.icon("more_horiz", r.cx(), r.cy(), env.icon, env.t.text3, false);
    }
    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        Some(format!("{} (not available yet)", self.0.name()))
    }
}

/// The widget's icon scale (*Customize → Style*): its icon size against the dock's.
pub fn icon_zoom(env: &Env) -> f32 {
    let dock = env.cfg.icon_size();
    if dock > 0.0 { (env.icon / dock).clamp(0.6, 1.6) } else { 1.0 }
}

/// `icon_zoom` for a graphic `h` high, which grows no taller than the bar.
pub fn graphic_zoom(env: &Env, h: f32) -> f32 {
    icon_zoom(env).min(((env.bar - 8.0) / h).max(1.0))
}

/// Standard square icon-button width for a bar height.
pub fn icon_cell(env: &Env) -> f32 {
    (env.bar - 8.0).max(28.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for k in Kind::ALL {
            assert_eq!(Kind::from_id(k.id()), Some(k));
        }
        assert_eq!(Kind::from_id("nope"), None);
    }
}
