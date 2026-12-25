//! Customize window: a standalone movable and resizable window with tabs for widgets,
//! appearance, dock behavior, widget options and about. It uses a solid Sui surface
//! following the theme setting, redraws in place as settings change, and closes on Esc,
//! the close button, or window close (staying open when clicking outside).

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_NEXT, VK_PRIOR, VK_RETURN, VK_TAB};
use windows::Win32::UI::WindowsAndMessaging::PostQuitMessage;

use super::dnd;
use super::panel::{self, Panel, Reply};
use crate::app;
use crate::bar::opts::{Engine, Esc as BarEsc, Hotkey as BarHotkey, Opts as BarOpts, Place as BarPlace};
use crate::config::{AdaptiveContrast, BatteryStyle, ClockStyle, Config, DockMode, Edge, Effects, HoverEffect, GlassOverrides, GlassPreset, LiveMode, Profile, Renderer, Shape, Size, Style, ThemeMode, CUSTOM_SIZE_MAX, CUSTOM_SIZE_MIN};
use crate::render::text::{Align, Font};
use crate::events::Event;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::audio::{self, OutDevice, OutMsg};
use crate::theme::{self, C};
use crate::widgets::{ui, Btn, Env, Kind, Mods, Note};

/// Default window size, DIPs; smaller screens get a smaller window.
const W: f32 = 1280.0;
const H: f32 = 800.0;
const MIN_W: f32 = 640.0;
const MIN_H: f32 = 420.0;
const SIDE: f32 = 196.0;
const HEADER: f32 = 78.0;
const INSET: f32 = 24.0;
const ROW_H: f32 = 52.0;
/// A widget popup's title, and the strip along its foot that holds the placement buttons.
const MODAL_HEAD: f32 = 64.0;
const MODAL_FOOT: f32 = 56.0;
/// Between the preview and the settings.
const MODAL_GAP: f32 = 10.0;
/// How long a button that deletes something waits for its second click.
const ARM_TIME: std::time::Duration = std::time::Duration::from_secs(4);
const CARD_MIN_W: f32 = 235.0;
const CARD_GAP: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    General,
    Widgets,
    Appearance,
    Effects,
    Pulse,
    Glass,
    Dock,
    Options,
    Bar,
    Advanced,
    Updates,
    About,
    Dev,
}

#[path = "customize_pulse.rs"]
mod pulse_page;
#[path = "customize_groups.rs"]
mod groups;
#[path = "widget_settings.rs"]
mod widget_settings;
#[path = "media_settings.rs"]
mod media_settings;
use widget_settings::{apply_widget_seg, apply_widget_toggle, Preset};
use groups::{action, chip, Chip};

/// One switch of `Config::effects`: where it sits, what it says and which field it is.
struct EffectRow {
    section: &'static str,
    name: &'static str,
    about: &'static str,
    field: fn(&mut Effects) -> &mut bool,
}

const fn effect(section: &'static str, name: &'static str, about: &'static str, field: fn(&mut Effects) -> &mut bool) -> EffectRow {
    EffectRow { section, name, about, field }
}

/// The section that also holds the output dropdown.
const MUSIC: &str = "Music pulse";

/// In the order shown; rows of one section are next to each other.
const EFFECT_ROWS: [EffectRow; 15] = [
    effect(MUSIC, "Music pulse", "The dock glows with the sound. Checks the level while on", |e| &mut e.music_pulse),
    effect("Under the pointer", "Highlight pill", "A highlight behind the icon under the pointer", |e| &mut e.hover_pill),
    effect("Under the pointer", "Sliding pill", "The highlight glides between icons instead of jumping", |e| &mut e.sliding_pill),
    effect("Under the pointer", "Spotlight", "A soft accent light follows the pointer", |e| &mut e.spotlight),
    effect("When things happen", "Press squish", "Icons give way while the button is held", |e| &mut e.press_squish),
    effect("When things happen", "Launch hop", "An app jumps as it starts", |e| &mut e.launch_hop),
    effect("When things happen", "Attention wiggle", "An app shakes when it first asks for you", |e| &mut e.attention_wiggle),
    effect("When things happen", "Indicator morph", "Running dots stretch into pills", |e| &mut e.indicator_morph),
    effect("When things happen", "Badge pop", "Counts spring in when they change", |e| &mut e.badge_pop),
    effect("When things happen", "Pop in and out", "Apps grow in and shrink away", |e| &mut e.pop_in_out),
    effect("When things happen", "Startup cascade", "Widgets rise one after another at start", |e| &mut e.startup_cascade),
    effect("Glass", "Liquid press", "The glass dips where you click", |e| &mut e.liquid_press),
    effect("Glass", "Droplet split and merge", "Capsules flow and melt as the layout changes", |e| &mut e.droplet),
    effect("Glass", "Prism hover", "More color fringing on the capsule under the pointer", |e| &mut e.prism_hover),
    effect("Glass", "Accent bleed", "The tint picks up the active app's color", |e| &mut e.accent_bleed),
];

/// One row of the music pulse's output picker.
#[derive(Debug, PartialEq)]
struct OutputChoice {
    label: String,
    /// What picking it saves; empty follows the Windows default.
    id: String,
    on: bool,
    /// Dim text after the label: the device "Windows default" stands for.
    note: String,
    /// This is the device Windows plays through now.
    default: bool,
}

/// The Windows default, every connected output, and the chosen one if it is not among them.
fn output_choices(devices: &[OutDevice], chosen: &str) -> Vec<OutputChoice> {
    let choice = |label: String, id: &str| OutputChoice { label, id: id.to_string(), on: id == chosen, note: String::new(), default: false };
    let name = |d: &OutDevice| if d.name.is_empty() { "Unnamed output".to_string() } else { d.name.clone() };
    let mut v = vec![choice("Windows default".into(), "")];
    v[0].note = devices.iter().find(|d| d.is_default).map(name).unwrap_or_default();
    v.extend(devices.iter().map(|d| OutputChoice { default: d.is_default, ..choice(name(d), &d.id) }));
    if !v.iter().any(|c| c.on) {
        v.push(choice("Your chosen output (not connected)".into(), chosen));
    }
    v
}

/// Row height and padding of the open output list.
const OPTION_H: f32 = 38.0;
const LIST_PAD: f32 = 6.0;

/// Where the output list opens for the dropdown `field` in the window `r`, holding `n`
/// rows: below it, or above when there is more room there, never outside the window.
fn list_rect(field: Rect, r: Rect, n: usize) -> Rect {
    let want = n as f32 * OPTION_H + 2.0 * LIST_PAD;
    let below = r.bottom() - 8.0 - (field.bottom() + 4.0);
    let above = field.y - 4.0 - (r.y + 8.0);
    let w = field.w.max(420.0).min(r.w - 16.0);
    let x = (field.right() - w).max(r.x + 8.0);
    if want <= below || below >= above {
        Rect::new(x, field.bottom() + 4.0, w, want.min(below))
    } else {
        let h = want.min(above);
        Rect::new(x, field.y - 4.0 - h, w, h)
    }
}

/// How far a list `list` of `n` rows can scroll.
fn list_overflow(list: Rect, n: usize) -> f32 {
    (n as f32 * OPTION_H + 2.0 * LIST_PAD - list.h).max(0.0)
}

/// The row of the open list under `p`, scrolled by `offset`.
fn list_row_at(list: Rect, offset: f32, n: usize, p: Pt) -> Option<usize> {
    let inside = list.contains(p) && p.y >= list.y + LIST_PAD && p.y < list.bottom() - LIST_PAD;
    let i = ((p.y - list.y - LIST_PAD + offset) / OPTION_H).floor();
    (inside && i >= 0.0 && (i as usize) < n).then_some(i as usize)
}

const TABS: [(Tab, &str, &str, &str); 13] = [
    (Tab::General, "General", "settings", "Startup, background tracking, settings file and quitting."),
    (Tab::Dock, "Dock", "desktop_windows", "Position, shape and size, capsules, monitors and profiles."),
    (Tab::Appearance, "Appearance", "palette", "Style, theme, accent and dock text."),
    (Tab::Glass, "Glass", "tune", "Live glass capture, refraction, blur, tint and surface optics."),
    (Tab::Effects, "Effects", "bolt", "Hover animations, motion feedback and glass effects."),
    (Tab::Pulse, "Pulse", "graphic_eq", "How the docks light up with your sound."),
    (Tab::Widgets, "Widgets", "grid_view", "Click a widget to add it, or drag it onto the dock."),
    (Tab::Options, "Widget options", "tune", "Settings for clock, battery, and active dock widgets."),
    (Tab::Bar, "Command Bar", "search", "Its shortcut, where it opens and what it searches."),
    (Tab::Advanced, "Advanced", "terminal", "Renderer, crash protection, folders, recovery and diagnostics."),
    (Tab::About, "About", "info", "Version, developer info and keyboard shortcuts."),
    (Tab::Updates, "Updates", "download", "Check for updates, install mode and release notes."),
    (Tab::Dev, "Dev", "bolt", "Developer triggers, update previews and live diagnostics."),
];

/// One sidebar entry: its name, icon and pages, each with the name the page switcher gives
/// it. Every page stays a `Tab`, so links to a page need not know about the entries.
struct Group {
    name: &'static str,
    icon: &'static str,
    pages: &'static [(Tab, &'static str)],
}

const fn group(name: &'static str, icon: &'static str, pages: &'static [(Tab, &'static str)]) -> Group {
    Group { name, icon, pages }
}

const GROUPS: [Group; 9] = [
    group("General", "settings", &[(Tab::General, "General")]),
    group("Dock", "desktop_windows", &[(Tab::Dock, "Dock")]),
    group("Appearance", "palette", &[(Tab::Appearance, "Style"), (Tab::Glass, "Glass")]),
    group("Effects", "bolt", &[(Tab::Effects, "Motion"), (Tab::Pulse, "Music pulse")]),
    group("Widgets", "grid_view", &[(Tab::Widgets, "Add widgets"), (Tab::Options, "Widget settings")]),
    group("Command Bar", "search", &[(Tab::Bar, "Command Bar")]),
    group("Advanced", "terminal", &[(Tab::Advanced, "Advanced")]),
    group("About", "info", &[(Tab::About, "About"), (Tab::Updates, "Updates")]),
    group("Dev", "bolt", &[(Tab::Dev, "Dev")]),
];

/// Height the page switcher takes from the top of the page.
const SWITCHER_H: f32 = 42.0;

pub(crate) const STYLES: [(Style, &str); 4] = [
    (Style::LiquidGlass, "Liquid Glass"),
    (Style::Midnight, "Midnight"),
    (Style::Black, "Black"),
    (Style::White, "White"),
];
const THEMES: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Dark, ThemeMode::Light];
const SHAPES: [Shape; 3] = [Shape::Floating, Shape::Docked, Shape::Flat];
const SIZES: [Size; 3] = [Size::Small, Size::Medium, Size::Large];
const EDGES: [Edge; 2] = [Edge::Bottom, Edge::Top];
const MODES: [DockMode; 3] = [DockMode::Reserved, DockMode::AutoHide, DockMode::Floating];
const PROFILES: [Profile; 4] = [Profile::Default, Profile::Work, Profile::Gaming, Profile::Minimal];
const RENDERERS: [Renderer; 2] = [Renderer::Cpu, Renderer::Gpu];
const LIVE_MODES: [LiveMode; 3] = [LiveMode::Off, LiveMode::Auto, LiveMode::Always];
const LIVE_FPS: [u32; 3] = [15, 30, 60];
const CONTRASTS: [AdaptiveContrast; 3] = [AdaptiveContrast::Auto, AdaptiveContrast::Light, AdaptiveContrast::Dark];
const GLASS_PRESETS: [GlassPreset; 5] = [GlassPreset::Clear, GlassPreset::Frost, GlassPreset::Prism, GlassPreset::Smoked, GlassPreset::Custom];
const CLOCKS: [ClockStyle; 6] = [ClockStyle::Digital, ClockStyle::Flip, ClockStyle::Analog, ClockStyle::Minimal, ClockStyle::Stacked, ClockStyle::Wide];
const BATTERIES: [BatteryStyle; 5] = [BatteryStyle::Battery, BatteryStyle::Ring, BatteryStyle::Core, BatteryStyle::Dots, BatteryStyle::Gauge];
const ZONES: [&str; 3] = ["Left", "Center", "Right"];

const SHORTCUTS: [(&str, &str); 5] = [
    ("Open the dock menu, even over widgets and apps", "Shift+Right-click"),
    ("Open the Command Bar (change it in Command Bar)", "Win+Alt+Space"),
    ("Move keyboard focus to the dock", "Win+Alt+D"),
    ("Restore the Windows taskbar", "Ctrl+Shift+Alt+F12"),
    ("Close this window", "Esc"),
];

thread_local! {
    /// Zone of the last right-click, where "Add widgets" puts new widgets.
    static ZONE: Cell<usize> = const { Cell::new(2) };
}

pub fn set_zone(z: usize) {
    ZONE.with(|c| c.set(z.min(2)));
}

/// The edge Explorer's (hidden) taskbar is on.
fn windows_taskbar_edge() -> Option<Edge> {
    // Asked past our own tray window, so that Explorer's taskbar answers.
    crate::shell::tray::direct(crate::shell::taskbar::explorer_edge)
}

/// What to say when the Windows taskbar is not on the dock's edge; None when it is, or when
/// its edge is unknown. Start animates from the Windows taskbar's edge, wherever it is put.
fn taskbar_mismatch(windows: Option<Edge>, dock: Edge) -> Option<&'static str> {
    match windows.filter(|w| *w != dock)? {
        Edge::Top => Some("It is at the top. Move it to the bottom so Start animates from the dock"),
        Edge::Bottom => Some("It is at the bottom. Move it to the top so Start animates from the dock"),
    }
}

/// Picks a dock shape. The floating behaviour only has the floating shape, so another one
/// goes back to reserving space.
pub(crate) fn set_shape(c: &mut Config, shape: Shape) {
    c.shape = shape;
    if c.mode == DockMode::Floating && shape != Shape::Floating {
        c.mode = DockMode::Reserved;
    }
}

static TRAY_MODAL_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn tray_modal_open() -> bool {
    TRAY_MODAL_OPEN.load(std::sync::atomic::Ordering::Relaxed)
}

fn sync_tray_modal_open(modal: Option<Kind>) {
    let active = matches!(modal, Some(Kind::Tray | Kind::TrayPins));
    TRAY_MODAL_OPEN.store(active, std::sync::atomic::Ordering::Relaxed);
    if active {
        app::defer(|| {
            app::with(|a| {
                let enabled = !a.cfg.opt::<crate::widgets::tray::Opts>(Kind::Tray.id()).no_intercept;
                crate::widgets::tray::ensure_panel_open(enabled);
            });
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModalTab {
    Options,
    Style,
}

const MODAL_SWITCH_H: f32 = 28.0;

/// Opens the customize window on `tab`.
pub fn open(tab: Tab) {
    open_with(tab, None);
}

/// Opens the customize window on the Widgets tab with `k`'s settings modal open.
pub(crate) fn open_widget(k: Kind) {
    let modal = widget_has_settings(k).then_some(k);
    sync_tray_modal_open(modal);
    open_with(Tab::Widgets, modal);
}

fn open_with(tab: Tab, modal: Option<Kind>) {
    sync_tray_modal_open(modal);
    let mut c = Customize {
        tab,
        hover: None,
        scroll: ui::Scroll::default(),
        segs: RefCell::default(),
        motion_held: false,
        sliders: RefCell::default(),
        seg_frame: None,
        styles_visible: std::cell::Cell::new(false),
        style_hover: [0.0; 4],
        style_hover_moving: false,
        style_epoch: Instant::now(),
        diag: Rc::new(RefCell::new(String::new())),
        widget_cat: 0,
        query: ui::TextField::new(false),
        dragging: None,
        edit: None,
        readout_clicks: Default::default(),
        slider_clicks: Default::default(),
        slider_drag_start: None,
        slider_drag_raw: None,
        pending_slider: None,
        slider_initials: Vec::new(),
        last_hover_preset: None,
        last_glass_preset: None,
        card_drag: None,
        swallow_click: false,
        modal,
        modal_tab: modal.map_or(ModalTab::Options, |k| if widget_has_options(k) { ModalTab::Options } else { ModalTab::Style }),
        expanded: Vec::new(),
        grad_slot: 0,
        modal_scroll: std::cell::Cell::new(0.0),
        win_size: (W, H),
        startup: crate::shell::startup::enabled(),
        outputs: Vec::new(),
        output_menu: false,
        output_scroll: 0.0,
        windows_edge: windows_taskbar_edge(),
        pulse: Default::default(),
        outline_pick: None,
        color_picker: None,
        picker_hsv: None,
        picker_dirty: false,
        update_status: app::with(|a| a.update.clone()).unwrap_or_default(),
        update_modal: None,
        update_notified_ver: None,
        win_transparent: crate::sys::transparency_enabled(),
        win_motion: crate::sys::animations_enabled(),
        notes_cache: RefCell::new(None),
        global_query: ui::TextField::new(false),
        search_focused: false,
        adv_reset_armed: None,
        armed: None,
        custom_open: Vec::new(),
        drives: Default::default(),
        options_pick: None,
        monitors: RefCell::new(crate::sys::monitor_descs()),
    };
    if tab == Tab::Advanced {
        c.load_diagnostics();
    }
    if tab == Tab::Pulse {
        audio::request_outputs();
    }
    panel::open_window(Box::new(c));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ColorTarget {
    Pulse(u8),
    DockText,
    TextShadow,
    GlassTint,
    GlassTint2,
    GlassTint3,
    GlassTint4,
    AiLimits,
}

impl ColorTarget {
    fn from_swatch_id(id: Id) -> Option<Self> {
        match id {
            Id::PulseSwatch(slot) => Some(Self::Pulse(slot)),
            Id::DockTextSwatch => Some(Self::DockText),
            Id::TextShadowSwatch => Some(Self::TextShadow),
            Id::GlassTintSwatch => Some(Self::GlassTint),
            Id::GlassTint2Swatch => Some(Self::GlassTint2),
            Id::GlassTint3Swatch => Some(Self::GlassTint3),
            Id::GlassTint4Swatch => Some(Self::GlassTint4),
            Id::AiLimitsSwatch => Some(Self::AiLimits),
            _ => None,
        }
    }

    fn read(self, cfg: &Config) -> C {
        match self {
            Self::Pulse(slot) => pulse_page::custom_colour(cfg, usize::from(slot)),
            Self::DockText => theme::parse_hex(&cfg.dock_text_color).unwrap_or(C::rgb(0xffffff)),
            Self::TextShadow => theme::parse_hex(&cfg.text_shadow.color).unwrap_or(C::rgb(0x000000)),
            Self::GlassTint => cfg.glass.tint_color.as_deref().and_then(theme::parse_hex).unwrap_or(C::rgb(0x3ba7ff)),
            Self::GlassTint2 => cfg.glass.tint_color2.as_deref().and_then(theme::parse_hex).unwrap_or(C::rgb(0x8b5cf6)),
            Self::GlassTint3 => cfg.glass.tint_color3.as_deref().and_then(theme::parse_hex).unwrap_or(C::rgb(0xec4899)),
            Self::GlassTint4 => cfg.glass.tint_color4.as_deref().and_then(theme::parse_hex).unwrap_or(C::rgb(0xf59e0b)),
            Self::AiLimits => crate::limits::Opts::of(cfg).color.map_or(C::rgb(0x3ba7ff), C::rgb),
        }
    }

    fn write(self, cfg: &mut Config, hex: String) {
        match self {
            Self::Pulse(slot) => cfg.pulse.look.custom[usize::from(slot.min(1))] = hex,
            Self::DockText => cfg.dock_text_color = hex,
            Self::TextShadow => cfg.text_shadow.color = hex,
            Self::GlassTint => mutate_glass(cfg, |c| set_tint_stop(c, 0, Some(hex))),
            Self::GlassTint2 => mutate_glass(cfg, |c| set_tint_stop(c, 1, Some(hex))),
            Self::GlassTint3 => mutate_glass(cfg, |c| set_tint_stop(c, 2, Some(hex))),
            Self::GlassTint4 => mutate_glass(cfg, |c| set_tint_stop(c, 3, Some(hex))),
            Self::AiLimits => {
                if let Ok(rgb) = u32::from_str_radix(hex.trim_start_matches('#'), 16) {
                    let mut o = crate::limits::Opts::of(cfg);
                    o.color = Some(rgb);
                    cfg.set_opt(Kind::AiLimits.id(), &o);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Id {
    Startup,
    Guard,
    BgScreenTime,
    AlertSound,
    AlertFullscreen,
    BgClipboard,
    SupportEmail,
    SupportCoffee,
    PairedRepo,
    PairedDownload,
    AdvRebuildGpu,
    AdvRestoreTaskbar,
    AdvHideTaskbar,
    AdvOpenDataDir,
    AdvOpenLogFile,
    AdvClearThumbs,
    AdvFactoryReset,
    /// Back to the settings from before the last import or reset.
    SettingsUndo,
    DownloadsFolderPick,
    DownloadsFolderReset,
    StartAtDock,
    TaskbarSettings,
    Shape,
    Minimal,
    OverlapWindows,
    Theme,
    Accent,
    Size,
    CustomSize,
    HoverFx,
    HoverFlag(u8),
    HoverPreset,
    HoverMagScale,
    HoverMagSpread,
    HoverLiftRise,
    HoverLiftShadow,
    HoverWaveRise,
    HoverJellyAmp,
    HoverTiltDeg,
    HoverBounceHeight,
    HoverFloatAmp,
    HoverResponse,
    /// Index into `EFFECT_ROWS`.
    Effect(usize),
    /// Opens and closes the output dropdown.
    PulseOutputMenu,
    // The Pulse tab (`customize_pulse`).
    PulseOn,
    PulseOpen,
    PulseBackdrop,
    PulseDemo,
    PulseFine,
    PulsePreset,
    PulseColor,
    PulseGradientPreset,
    PickerSv(ColorTarget),
    PickerHue(ColorTarget),
    TextShadowEnabled,
    TextShadowIcons,
    TextShadowOpacity,
    TextShadowX,
    TextShadowY,
    TextShadowSoftness,
    TextShadowSwatch,
    PulseBlend,
    PulseCoverMode,
    PulseLine,
    PulseStyle,
    PulseBarsEven,
    PulseBarStyle,
    PulseBarAnchor,
    PulseEmberShape,
    PulseEmberSpread,
    PulseEmberMotion,
    PulseSongColors,
    PulseEmberStarlight,
    PulseDirection,
    PulseStereo,
    PulseSmooth,
    PulseMonitors,
    PulseCapsules,
    PulseReact,
    PulseBattery,
    PulseFocus,
    PulseReaction,
    PulseMine,
    PulseSave,
    PulseUpdate,
    PulseDelete,
    PulseRename,
    PulseCopy,
    PulsePaste,
    PulseKnob(crate::pulse_config::Knob),
    /// A custom colour (0 or 1) and which of hue, saturation and brightness.
    PulseHsv(u8, u8),
    PulseSwatch(u8),
    Edge,
    Mode,
    Profile,
    AutoProfileFs,
    AutoProfileBat,
    AllMonitors,
    SecondaryMinimal,
    AppsPerMonitor,
    PinnedPrimaryOnly,
    DragResize,
    DragResizeSync,
    BarWidth,
    CustomDockAdd,
    CustomDockEnabled(usize),
    CustomDockDelete(usize),
    CustomDockPlacement(usize),
    CustomDockAlign(usize),
    /// A custom dock (first) on one of the monitors (second).
    CustomDockOn(usize, usize),
    CustomDockWidth(usize),
    CustomDockMaxWidth(usize),
    CustomDockScroll(usize),
    CustomDockDuplicate(usize),
    CustomDockMoveUp(usize),
    CustomDockMoveDown(usize),
    MonitorEnabled(usize),
    MonitorLeft(usize),
    MonitorCenter(usize),
    MonitorRight(usize),
    MonitorCustom(usize),
    MonitorEdge(usize),
    MonitorMode(usize),
    MonitorShape(usize),
    MonitorCapsules(usize),
    MonitorMinimal(usize),
    MonitorOverlap(usize),
    MonitorSize(usize),
    LiveMode,
    LiveFps,
    PanelGlass,
    PanelLive,
    PanelFrost,
    /// The dock's text color: Auto, Light, Dark or Accent.
    DockTextMode,
    DockTextSwatch,
    GlassPreset,
    GlassGradientPreset,
    /// Which of the four gradient colors is being edited.
    GlassStops,
    /// Shows or hides a section's fine-tuning rows.
    More(More),
    GlassGradAnim,
    GlassGradSpeed,
    GlassGradSong,
    GlassReset,
    GlassFrost,
    GlassIor,
    GlassDispersion,
    GlassThickness,
    GlassBezel,
    GlassRim,
    GlassLightAngle,
    GlassReflection,
    GlassHoverLift,
    GlassTintColor,
    GlassTintSwatch,
    GlassTintColor2,
    GlassTint2Swatch,
    GlassTintColor3,
    GlassTint3Swatch,
    GlassTintColor4,
    GlassTint4Swatch,
    AiLimitsSwatch,
    GlassGradientAngle,
    GlassGradScaleX,
    GlassGradScaleY,
    GlassTintOpacity,
    GlassSaturation,
    GlassShadow,
    GlassSmoothK,
    GlassGrain,
    GlassCapsules,
    SwitchToGlass,
    Restart,
    Renderer,
    ClockStyle,
    Clock24,
    ClockSeconds,
    BatteryStyle,
    PomodoroFocus,
    PomodoroShort,
    PomodoroLong,
    PomodoroRounds,
    TimerMinutes,
    SunLat,
    SunLon,
    MediaMaxWidth,
    MonitorWarnThreshold(Kind),
    ClipsMaxItems,
    FilesMaxItems(Kind),
    TrayBarIconSize,
    TrayPopupIconSize,
    TrayPopupFrost,
    TrayPopupTintOpacity,
    TrayPopupRadius,
    CapsCustom,
    CapsCenterMin,
    CapsCenterMax,
    CapsSideMin,
    CapsSideMax,
    CapsScroll,
    CapsLoop,
    CapsSnap,
    CapsEdgeFade,
    CapsIndicator,
    CapsEdgePan,
    CapsWheelPriority,
    CapsGap,
    CapsPad,
    CapsCenterLock,
    CapsDimInactive,
    CapsTaper,
    CapsLeftAlign,
    CapsCenterAlign,
    CapsRightAlign,
    WidgetMenu(Kind, u32),
    StartImagePick,
    /// Opens the Start button's settings from the featured list.
    FeaturedStartIcon,
    /// Opens the Glass page from the featured list.
    FeaturedGlass,
    StartImageReset,
    DesktopsImagePick,
    DesktopsImageReset,
    TempImagePick,
    TempImageReset,
    WidgetOptSeg(Kind, u8),
    WidgetOptToggle(Kind, u8),
    WidgetPreset(Preset),
    /// Opens the popup in which a widget keeps its list or form.
    WidgetPopup(Kind),
    WindowsSettings(Kind),
    FolderOpen(Kind),
    StackFolderPick,
    StackExtraAdd,
    StackExtraClear,
    CalendarImport,
    CalendarClear,
    ClipsClear,
    BinOpen,
    BinEmpty,
    TaskViewOpen,
    OpenBarSettings,
    /// The footer of a widget's popup.
    ModalReset(Kind),
    ModalRemove(Kind),
    ModalAdd(Kind),
    /// Per-widget shared Style tab controls.
    WidgetStylePreset(Kind),
    WidgetStyleWidth(Kind),
    WidgetStyleCustomW(Kind),
    WidgetStyleBackdrop(Kind),
    WidgetStyleIconScale(Kind),
    WidgetStyleIconScaleVal(Kind),
    WidgetStyleIconColor(Kind),
    WidgetStyleTextColor(Kind),
    WidgetStyleDivBefore(Kind),
    WidgetStyleDivAfter(Kind),
    WidgetStylePad(Kind),
    WidgetStyleMarginBefore(Kind),
    WidgetStyleMarginAfter(Kind),
    WidgetStyleOpacity(Kind),
    WidgetStyleRadius(Kind),
    WidgetStyleBorder(Kind),
    WidgetStyleCopyGroup(Kind),
    WidgetStyleApplyAll(Kind),
    WidgetStyleReset(Kind),
    /// The widget picked on the "Widget settings" page.
    OptionsPick,
    FocusMode,
    DesktopPeek,
    AppBadges,
    Export,
    Import,
    UpdateMode,
    UpdateCheck,
    UpdateDownload,
    UpdateInstall,
    UpdateInstallReady,
    DevSimUpdateAvail,
    DevSimUpdateReady,
    DevSimUpdateFail,
    DevResetUpdate,
    DevTrace,
    DevResyncWindows,
    DevReloadCfg,
    DevLogSnapshot,
    DevRestart,
    Quit,
    BarHotkey,
    BarPlace,
    BarFullscreen,
    BarStart,
    BarEsc,
    BarKeep,
    BarDouble,
    BarDetails,
    BarPinKeys,
    BarEngine,
    BarProvider(u8),
    BarClear,
    BarImport,
}

/// The sections that keep their rarely used rows folded away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum More {
    TextShadow,
    Capsules,
    Gradient,
    Optics,
    Tray,
    WidgetStyle,
}

#[cfg(test)]
const ALL_MORE: [More; 6] = [More::TextShadow, More::Capsules, More::Gradient, More::Optics, More::Tray, More::WidgetStyle];

/// A slider's limits, in the unit the setting is stored in.
#[derive(Clone, Copy, Debug)]
struct Range {
    min: f32,
    max: f32,
    /// What dragging snaps to.
    step: f32,
    /// Decimals the readout shows, and so how precisely a value can be typed.
    decimals: u32,
    /// Stored as a fraction, shown and typed as a percentage.
    percent: bool,
}

impl Range {
    fn frac(&self, v: f32) -> f32 {
        ((v - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
    }

    /// Readout units per stored unit.
    fn scale(&self) -> f32 {
        if self.percent { 100.0 } else { 1.0 }
    }

    /// The value typed into `edit`, in stored units.
    fn typed(&self, edit: &ui::NumberEdit) -> Option<f32> {
        let k = self.scale();
        edit.value(self.min * k, self.max * k, self.decimals).map(|v| v / k)
    }

    /// Shown under the label while a value is typed.
    fn limits(&self) -> String {
        let (k, d) = (self.scale(), self.decimals as usize);
        let unit = if self.percent { "%" } else { "" };
        format!("Min {:.d$}{unit}, max {:.d$}{unit}. Enter saves, Esc cancels", self.min * k, self.max * k)
    }
}

/// Where a slider's knob sits for the value `v` of `range`.
fn frac_of(range: Range, v: f32) -> f32 {
    range.frac(v)
}

fn range(id: Id) -> Option<Range> {
    if matches!(id, Id::PulseKnob(_) | Id::PulseHsv(..)) {
        return pulse_page::range(id);
    }
    let r = |min, max, step, decimals| Some(Range { min, max, step, decimals, percent: false });
    let pct = |min, max, step| Some(Range { min, max, step, decimals: 0, percent: true });
    match id {
        Id::CustomSize => r(CUSTOM_SIZE_MIN, CUSTOM_SIZE_MAX, 1.0, 0),
        Id::HoverMagScale => pct(0.3, 2.2, 0.05),
        Id::HoverMagSpread => r(0.7, 3.2, 0.1, 1),
        Id::HoverLiftRise => r(1.0, 12.0, 0.5, 1),
        Id::HoverLiftShadow => pct(0.0, 0.6, 0.02),
        Id::HoverWaveRise => r(2.0, 14.0, 0.5, 1),
        Id::HoverJellyAmp => pct(0.05, 0.45, 0.01),
        Id::HoverTiltDeg => r(2.0, 28.0, 1.0, 0),
        Id::HoverBounceHeight => r(2.0, 16.0, 0.5, 1),
        Id::HoverFloatAmp => r(0.5, 6.0, 0.5, 1),
        Id::HoverResponse => r(0.06, 0.30, 0.01, 2),
        Id::GlassFrost | Id::PanelFrost => r(0.0, 5.0, 0.1, 1),
        Id::GlassIor => r(1.0, 2.0, 0.01, 2),
        Id::GlassDispersion => r(0.0, 0.06, 0.002, 3),
        Id::GlassThickness => r(4.0, 40.0, 1.0, 0),
        Id::GlassBezel => r(4.0, 32.0, 1.0, 0),
        Id::GlassRim => r(0.0, 1.5, 0.05, 2),
        Id::GlassLightAngle => r(-180.0, 180.0, 5.0, 0),
        Id::GlassReflection => r(0.0, 1.5, 0.05, 2),
        Id::GlassHoverLift => r(0.5, 2.0, 0.05, 2),
        Id::GlassTintOpacity => pct(0.0, 0.85, 0.02),
        Id::GlassGradientAngle => r(-180.0, 180.0, 5.0, 0),
        Id::GlassGradScaleX | Id::GlassGradScaleY => r(0.5, 6.0, 0.1, 1),
        Id::GlassGradSpeed => r(0.2, 4.0, 0.1, 1),
        Id::GlassSaturation => r(0.5, 2.2, 0.05, 2),
        Id::GlassShadow => pct(0.0, 0.5, 0.02),
        Id::GlassSmoothK => r(0.0, 20.0, 1.0, 0),
        Id::GlassGrain => r(0.0, 0.08, 0.005, 3),
        Id::PomodoroFocus => r(5.0, 90.0, 1.0, 0),
        Id::PomodoroShort => r(1.0, 30.0, 1.0, 0),
        Id::PomodoroLong => r(5.0, 60.0, 1.0, 0),
        Id::PomodoroRounds => r(1.0, 8.0, 1.0, 0),
        Id::TimerMinutes => r(1.0, 120.0, 1.0, 0),
        Id::SunLat => r(-90.0, 90.0, 0.5, 2),
        Id::SunLon => r(-180.0, 180.0, 0.5, 2),
        Id::MediaMaxWidth => r(100.0, 340.0, 10.0, 0),
        Id::MonitorWarnThreshold(_) => r(0.0, 100.0, 5.0, 0),
        Id::ClipsMaxItems => r(10.0, 100.0, 5.0, 0),
        Id::FilesMaxItems(_) => r(5.0, 30.0, 1.0, 0),
        Id::TrayBarIconSize => r(12.0, 28.0, 1.0, 0),
        Id::TrayPopupIconSize => r(14.0, 32.0, 1.0, 0),
        Id::TrayPopupFrost => r(0.0, 5.0, 0.1, 1),
        Id::TrayPopupTintOpacity => pct(0.0, 0.85, 0.05),
        Id::TrayPopupRadius => r(4.0, 24.0, 1.0, 0),
        Id::CapsCenterMin => r(0.0, 1000.0, 20.0, 0),
        Id::CapsCenterMax => r(0.0, 1400.0, 20.0, 0),
        Id::CapsSideMin => r(0.0, 600.0, 10.0, 0),
        Id::CapsSideMax => r(0.0, 600.0, 10.0, 0),
        Id::CapsGap => r(2.0, 48.0, 1.0, 0),
        Id::CapsPad => r(2.0, 28.0, 1.0, 0),
        Id::BarWidth => r(0.0, 3840.0, 20.0, 0),
        Id::CustomDockWidth(_) => r(0.0, 1800.0, 20.0, 0),
        Id::CustomDockMaxWidth(_) => r(0.0, 1200.0, 20.0, 0),
        Id::TextShadowOpacity => pct(0.0, 1.0, 0.05),
        Id::TextShadowX | Id::TextShadowY => r(-4.0, 4.0, 0.5, 1),
        Id::TextShadowSoftness => r(0.0, 2.0, 0.2, 1),
        Id::WidgetStyleCustomW(_) => r(24.0, 480.0, 4.0, 0),
        Id::WidgetStyleIconScaleVal(_) => pct(0.6, 1.6, 0.05),
        Id::WidgetStylePad(_) => r(0.0, 32.0, 1.0, 0),
        Id::WidgetStyleMarginBefore(_) | Id::WidgetStyleMarginAfter(_) => r(0.0, 48.0, 2.0, 0),
        Id::WidgetStyleOpacity(_) => pct(0.0, 1.0, 0.05),
        Id::WidgetStyleRadius(_) => r(0.0, 24.0, 1.0, 0),
        Id::WidgetStyleBorder(_) => r(0.0, 4.0, 0.5, 1),
        _ => None,
    }
}

/// Stores a slider's new value.
fn set_slider(id: Id, v: f32) {
    match id {
        Id::PulseKnob(_) | Id::PulseHsv(..) => pulse_page::set_slider(id, v),
        Id::CustomSize => app::update_config(move |c| c.custom_size = Some(v)),
        Id::HoverMagScale => app::update_config(move |c| c.hover.mag_scale = v),
        Id::HoverMagSpread => app::update_config(move |c| c.hover.mag_spread = v),
        Id::HoverLiftRise => app::update_config(move |c| c.hover.lift_rise = v),
        Id::HoverLiftShadow => app::update_config(move |c| c.hover.lift_shadow = v),
        Id::HoverWaveRise => app::update_config(move |c| c.hover.wave_rise = v),
        Id::HoverJellyAmp => app::update_config(move |c| c.hover.jelly_amp = v),
        Id::HoverTiltDeg => app::update_config(move |c| c.hover.tilt_deg = v),
        Id::HoverBounceHeight => app::update_config(move |c| c.hover.bounce_height = v),
        Id::HoverFloatAmp => app::update_config(move |c| c.hover.float_amp = v),
        Id::HoverResponse => app::update_config(move |c| c.hover.response = v),
        Id::PomodoroFocus => app::update_config(move |c| c.pomodoro.focus_min = v.round() as u32),
        Id::PomodoroShort => app::update_config(move |c| c.pomodoro.short_break_min = v.round() as u32),
        Id::PomodoroLong => app::update_config(move |c| c.pomodoro.long_break_min = v.round() as u32),
        Id::PomodoroRounds => app::update_config(move |c| c.pomodoro.rounds_before_long = v.round() as u32),
        Id::TimerMinutes => app::update_config(move |c| c.timer_minutes = v.round() as u32),
        Id::SunLat | Id::SunLon => app::update_config(move |c| {
            let mut o = c.opt::<crate::widgets::sun::SunCfg>(Kind::SunTimes.id());
            if id == Id::SunLat {
                o.lat = f64::from(v);
            } else {
                o.lon = f64::from(v);
            }
            (o.set, o.auto) = (true, Some(false));
            c.set_opt(Kind::SunTimes.id(), &o);
        }),
        Id::PanelFrost => app::update_config(move |c| c.panel_frost = v),
        Id::MediaMaxWidth => app::update_config(move |c| {
            let mut o = c.opt::<crate::widgets::media::Opts>(Kind::NowPlaying.id());
            o.max_width = v;
            c.set_opt(Kind::NowPlaying.id(), &o);
        }),
        Id::ClipsMaxItems => app::update_config(move |c| {
            let mut o = c.opt::<crate::widgets::clips::ClipsCfg>(Kind::Clipboard.id());
            o.max_items = v.round() as usize;
            c.set_opt(Kind::Clipboard.id(), &o);
        }),
        Id::TrayBarIconSize | Id::TrayPopupIconSize | Id::TrayPopupFrost | Id::TrayPopupTintOpacity | Id::TrayPopupRadius => {
            app::update_config(move |c| {
                let mut o = c.opt::<crate::widgets::tray::Opts>(Kind::Tray.id());
                match id {
                    Id::TrayBarIconSize => o.bar_icon_size = v,
                    Id::TrayPopupIconSize => o.popup_icon_size = v,
                    Id::TrayPopupFrost => o.popup_frost = v,
                    Id::TrayPopupTintOpacity => o.popup_tint_opacity = v,
                    Id::TrayPopupRadius => o.popup_radius = v,
                    _ => {}
                }
                c.set_opt(Kind::Tray.id(), &o);
                crate::dock::panel::refresh();
            });
        }
        Id::CapsCenterMin => app::update_config(move |c| {
            c.capsules.min_center_width = (v >= 80.0).then_some(v);
        }),
        Id::CapsCenterMax => app::update_config(move |c| {
            c.capsules.max_center_width = (v >= 200.0).then_some(v);
        }),
        Id::CapsSideMin => app::update_config(move |c| {
            c.capsules.min_side_width = (v >= 60.0).then_some(v);
            c.capsules.min_left_width = None;
            c.capsules.min_right_width = None;
        }),
        Id::CapsSideMax => app::update_config(move |c| {
            c.capsules.max_side_width = (v >= 100.0).then_some(v);
            c.capsules.max_left_width = None;
            c.capsules.max_right_width = None;
        }),
        Id::CapsGap => app::update_config(move |c| c.capsules.capsule_gap = Some(v)),
        Id::CapsPad => app::update_config(move |c| c.capsules.capsule_pad = Some(v)),
        Id::BarWidth => app::update_config(move |c| c.bar_width = (v >= 160.0).then_some(v)),
        Id::CustomDockWidth(idx) => app::update_config(move |c| {
            if let Some(cd) = c.custom_docks.get_mut(idx) {
                cd.width = (v >= 80.0).then_some(v);
            }
        }),
        Id::CustomDockMaxWidth(idx) => app::update_config(move |c| {
            if let Some(cd) = c.custom_docks.get_mut(idx) {
                cd.max_width = (v >= 80.0).then_some(v);
            }
        }),
        Id::TextShadowOpacity => app::update_config(move |c| c.text_shadow.opacity = v),
        Id::TextShadowX => app::update_config(move |c| c.text_shadow.offset_x = v),
        Id::TextShadowY => app::update_config(move |c| c.text_shadow.offset_y = v),
        Id::TextShadowSoftness => app::update_config(move |c| c.text_shadow.softness = v),
        Id::WidgetStyleCustomW(k)
        | Id::WidgetStyleIconScaleVal(k)
        | Id::WidgetStylePad(k)
        | Id::WidgetStyleMarginBefore(k)
        | Id::WidgetStyleMarginAfter(k)
        | Id::WidgetStyleOpacity(k)
        | Id::WidgetStyleRadius(k)
        | Id::WidgetStyleBorder(k) => app::update_config(move |c| {
            let mut look = c.look(k);
            match id {
                Id::WidgetStyleCustomW(_) => {
                    look.width_mode = Some(crate::dock::widget_look::WidthMode::Custom);
                    look.custom_width = Some(v);
                }
                Id::WidgetStyleIconScaleVal(_) => look.icon_scale = Some(v),
                Id::WidgetStylePad(_) => look.pad = Some(v),
                Id::WidgetStyleMarginBefore(_) => look.margin_before = Some(v),
                Id::WidgetStyleMarginAfter(_) => look.margin_after = Some(v),
                Id::WidgetStyleOpacity(_) => look.backdrop_opacity = Some(v),
                Id::WidgetStyleRadius(_) => look.backdrop_radius = Some(v),
                Id::WidgetStyleBorder(_) => look.backdrop_border = Some(v),
                _ => {}
            }
            c.set_look(k, look);
        }),
        _ => {
            app::update_config(move |c| {
                mutate_glass(c, |c| match id {
                    Id::GlassFrost => c.glass.frost = Some(v),
                    Id::GlassIor => c.glass.ior = Some(v),
                    Id::GlassDispersion => c.glass.dispersion = Some(v),
                    Id::GlassThickness => c.glass.thickness = Some(v),
                    Id::GlassBezel => c.glass.bezel = Some(v),
                    Id::GlassRim => c.glass.rim = Some(v),
                    Id::GlassLightAngle => c.light_angle = v,
                    Id::GlassReflection => c.glass.reflection = Some(v),
                    Id::GlassHoverLift => c.glass.hover_lift = Some(v),
                    Id::GlassTintOpacity => c.glass.tint_opacity = Some(v),
                    Id::GlassGradientAngle => c.glass.tint_gradient_angle = Some(v),
                    Id::GlassGradScaleX => c.glass.gradient_scale_x = Some(v),
                    Id::GlassGradScaleY => c.glass.gradient_scale_y = Some(v),
                    Id::GlassGradSpeed => c.glass.gradient_speed = Some(v),
                    Id::GlassSaturation => c.glass.saturation = Some(v),
                    Id::GlassShadow => c.glass.shadow = Some(v),
                    Id::GlassSmoothK => c.glass.smooth_k = Some(v),
                    Id::GlassGrain => c.glass.grain = Some(v),
                    _ => {}
                })
            });
        }
    }
}

fn hover_preset_match(effect: HoverEffect, h: &crate::config::HoverOpts) -> Option<usize> {
    let eq = |a: f32, b: f32| (a - b).abs() < 0.015;
    match effect {
        HoverEffect::Magnify => [
            (0.55, 1.1, 0.14),
            (1.0, 1.6, 0.14),
            (1.45, 2.2, 0.11),
        ]
        .iter()
        .position(|&(s, sp, r)| eq(h.mag_scale, s) && eq(h.mag_spread, sp) && eq(h.response, r)),
        HoverEffect::Lift => [
            (3.0, 0.12, 0.16),
            (5.0, 0.22, 0.14),
            (8.5, 0.35, 0.10),
        ]
        .iter()
        .position(|&(rise, sh, r)| eq(h.lift_rise, rise) && eq(h.lift_shadow, sh) && eq(h.response, r)),
        HoverEffect::Wave => [
            (4.0, 1.2, 0.16),
            (7.0, 1.6, 0.14),
            (11.0, 2.3, 0.10),
        ]
        .iter()
        .position(|&(rise, sp, r)| eq(h.wave_rise, rise) && eq(h.mag_spread, sp) && eq(h.response, r)),
        HoverEffect::Jelly => [0.12, 0.20, 0.34].iter().position(|&amp| eq(h.jelly_amp, amp)),
        HoverEffect::Tilt => [(6.0, 0.16), (12.0, 0.14), (20.0, 0.10)]
            .iter()
            .position(|&(deg, r)| eq(h.tilt_deg, deg) && eq(h.response, r)),
        HoverEffect::None => None,
    }
}

fn apply_hover_preset(effect: HoverEffect, h: &mut crate::config::HoverOpts, i: usize) {
    let i = i.min(2);
    match effect {
        HoverEffect::Magnify => {
            let (s, sp, r) = [(0.55, 1.1, 0.14), (1.0, 1.6, 0.14), (1.45, 2.2, 0.11)][i];
            (h.mag_scale, h.mag_spread, h.response) = (s, sp, r);
        }
        HoverEffect::Lift => {
            let (rise, sh, r) = [(3.0, 0.12, 0.16), (5.0, 0.22, 0.14), (8.5, 0.35, 0.10)][i];
            (h.lift_rise, h.lift_shadow, h.response) = (rise, sh, r);
        }
        HoverEffect::Wave => {
            let (rise, sp, r) = [(4.0, 1.2, 0.16), (7.0, 1.6, 0.14), (11.0, 2.3, 0.10)][i];
            (h.wave_rise, h.mag_spread, h.response) = (rise, sp, r);
        }
        HoverEffect::Jelly => h.jelly_amp = [0.12, 0.20, 0.34][i],
        HoverEffect::Tilt => {
            let (deg, r) = [(6.0, 0.16), (12.0, 0.14), (20.0, 0.10)][i];
            (h.tilt_deg, h.response) = (deg, r);
        }
        HoverEffect::None => {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    /// A chip that cannot be switched: pointing at it says why.
    ChipNote(Id),
    /// A page picked in the switcher under the title.
    Page(Tab),
    Tab(Tab),
    Outline(usize),
    Close,
    Cat(usize),
    GalleryQuery,
    ClearQuery,
    GlobalQuery,
    ClearGlobalQuery,
    Card(Kind),
    RemoveCard(Kind),
    WidgetSettings(Kind),
    ModalClose,
    ModalBackdrop,
    ModalTab(ModalTab),
    UpdateModalInstall,
    UpdateModalUpdates,
    UpdateModalClose,
    Seg(Id, usize),
    Toggle(Id),
    Slider(Id),
    /// Reset icon button beside a slider.
    SliderReset(Id),
    /// A slider's value; double-click it to type one.
    Readout(Id),
    Button(Id),
    Style(usize),
    Zone(Kind, usize),
    /// A row of the open output list, the rest of the list, and anywhere outside it.
    Output(usize),
    OutputList,
    OutputDismiss,
}

enum Ctl {
    Seg(Vec<&'static str>, Option<usize>),
    IconSeg(Vec<(&'static str, &'static str)>, Option<usize>),
    Toggle(bool),
    Slider { value: f32, readout: String },
    Button { label: &'static str, icon: &'static str, danger: bool },
    /// The picked value in a field that opens its choices below.
    Dropdown { value: String, open: bool },
    /// Choices that wrap under the row's label.
    Chips(Vec<String>, Option<usize>),
    Swatches(Vec<C>, Option<usize>),
    /// Symbols to pick one of, wrapping under the row's label.
    Icons(&'static [&'static str], Option<usize>),
    /// Inline themed HSV color picker for a custom colour slot.
    ColorPicker { h: f32, s: f32, v: f32, hex: String },
    /// The text field a preset's new name is typed in.
    NameField,
    /// Right-aligned read-only text (shortcut keys, diagnostics values).
    Detail(String),
    /// Related switches as chips that wrap under the row's label (`groups`).
    Multi(Vec<Chip>),
    /// Related actions side by side (`groups`).
    Buttons(Vec<groups::Action>),
    /// The gradient's colors in order, None for one not set, and the one being edited.
    Stops(Vec<Option<C>>, usize),
}

enum Item {
    Section { r: Rect, title: &'static str, icon: Option<&'static str> },
    Banner { r: Rect, icon: &'static str, text: &'static str, action: Option<(&'static str, Id)> },
    Card { r: Rect },
    Divider { r: Rect },
    Row { r: Rect, label: String, hint: Option<Cow<'static, str>>, ctl: Ctl, id: Option<Id>, disabled: bool },
    WidgetRow { r: Rect, cols: usize, cards: Vec<Kind> },
    Empty { r: Rect },
    Styles { r: Rect, sel: Option<usize> },
    Hero { r: Rect },
    NoteLine { r: Rect, text: String, heading: bool, bullet: bool },
}

/// What a click at `p` in a settings row does: the one answer for the pages and for a
/// widget's settings popup.
fn row_hit(row: Rect, hint: bool, ctl: &Ctl, id: Id, p: Pt, env: &Env) -> Option<Hit> {
    match ctl {
        Ctl::Chips(..) | Ctl::Swatches(..) | Ctl::Icons(..) | Ctl::Stops(..) => pulse_page::row_chips(row, hint, ctl, env).iter().position(|r| r.contains(p)).map(|i| Hit::Seg(id, i)),
        Ctl::NameField => Some(Hit::Toggle(id)),
        Ctl::Seg(labels, _) => ui::segmented_hit(seg_rect(row, labels, row.right() - 16.0, env), labels.len(), p).map(|i| Hit::Seg(id, i)),
        Ctl::IconSeg(items, _) => ui::segmented_hit(icon_seg_rect(row, items, row.right() - 16.0, env), items.len(), p).map(|i| Hit::Seg(id, i)),
        Ctl::Toggle(_) | Ctl::Dropdown { .. } => Some(Hit::Toggle(id)),
        Ctl::Slider { .. } if slider_readout_rect(row).contains(p) => Some(Hit::Readout(id)),
        Ctl::Slider { .. } if slider_reset_rect(row).contains(p) => Some(Hit::SliderReset(id)),
        Ctl::Slider { .. } => slider_rect(row).contains(p).then_some(Hit::Slider(id)),
        Ctl::Button { label, .. } => button_rect(row, label, env).contains(p).then_some(Hit::Button(id)),
        Ctl::ColorPicker { .. } => {
            let target = match id {
                Id::PickerSv(t) | Id::PickerHue(t) => t,
                _ => ColorTarget::DockText,
            };
            let (sv, hue, _) = color_picker_rects(row);
            if sv.contains(p) {
                Some(Hit::Slider(Id::PickerSv(target)))
            } else if hue.contains(p) {
                Some(Hit::Slider(Id::PickerHue(target)))
            } else {
                None
            }
        }
        Ctl::Multi(_) | Ctl::Buttons(_) => groups::hit(row, ctl, p, env),
        Ctl::Detail(_) => None,
    }
}

/// Every setting a row can act on.
fn row_ids(it: &Item) -> Vec<Id> {
    match it {
        Item::Row { ctl: Ctl::Multi(chips), .. } => chips.iter().map(|c| c.id).collect(),
        Item::Row { ctl: Ctl::Buttons(actions), .. } => actions.iter().map(|a| a.id).collect(),
        Item::Row { id: Some(id), .. } => vec![*id],
        _ => Vec::new(),
    }
}

/// Whether `hay` has every word of `query` (lower case), ignoring punctuation and spaces, so
/// "wifi" finds "Wi-Fi" and "dark mode" finds "Dark-mode".
fn text_matches(hay: &str, query: &str) -> bool {
    let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let low = hay.to_lowercase();
    let squashed = plain(&low);
    query.split_whitespace().all(|w| {
        let w = w.to_lowercase();
        low.contains(&w) || {
            let p = plain(&w);
            !p.is_empty() && squashed.contains(&p)
        }
    })
}

/// A search result: a row's label, hint, control, id, whether it is disabled, and height.
type Found = (String, Option<Cow<'static, str>>, Ctl, Option<Id>, bool, f32);

/// The control to list for a search for `query`, in lower case, where `said` is whether the
/// row's own words match: a group otherwise keeps only its matching chips.
fn matching(ctl: Ctl, said: bool, query: &str) -> Option<Ctl> {
    match ctl {
        _ if said => Some(ctl),
        Ctl::Multi(chips) => {
            let found: Vec<Chip> = chips.into_iter().filter(|c| c.matches(query)).collect();
            (!found.is_empty()).then_some(Ctl::Multi(found))
        }
        Ctl::Buttons(actions) => actions.iter().any(|a| text_matches(a.label, query)).then_some(Ctl::Buttons(actions)),
        Ctl::Seg(labels, sel) => labels.iter().any(|l| text_matches(l, query)).then_some(Ctl::Seg(labels, sel)),
        Ctl::IconSeg(items, sel) => items.iter().any(|(_, l)| text_matches(l, query)).then_some(Ctl::IconSeg(items, sel)),
        _ => None,
    }
}

/// Lays a tab out top to bottom: sections, cards of rows with dividers between them.
struct Builder {
    items: Vec<Item>,
    x: f32,
    w: f32,
    y: f32,
    top: f32,
    card: Option<usize>,
    rows_in_card: usize,
}

impl Builder {
    fn new(x: f32, y: f32, w: f32) -> Builder {
        Builder { items: Vec::new(), x, w, y, top: y, card: None, rows_in_card: 0 }
    }
    fn section(&mut self, title: &'static str, icon: Option<&'static str>) {
        if !self.items.is_empty() {
            self.y += 18.0;
        }
        self.items.push(Item::Section { r: Rect::new(self.x, self.y, self.w, 20.0), title, icon });
        self.y += 28.0;
    }
    fn banner(&mut self, icon: &'static str, text: &'static str, action: Option<(&'static str, Id)>) {
        self.items.push(Item::Banner { r: Rect::new(self.x, self.y, self.w, 46.0), icon, text, action });
        self.y += 46.0 + 12.0;
    }
    fn card(&mut self) {
        self.items.push(Item::Card { r: Rect::new(self.x, self.y, self.w, 0.0) });
        self.card = Some(self.items.len() - 1);
        self.rows_in_card = 0;
    }
    fn end(&mut self) {
        if let Some(i) = self.card.take() {
            if let Item::Card { r } = &mut self.items[i] {
                r.h = self.y - r.y;
            }
        }
    }
    fn row(&mut self, h: f32, label: impl Into<String>, hint: Option<&'static str>, ctl: Ctl, id: Option<Id>) {
        self.row_disabled_cow(h, label, hint.map(Cow::Borrowed), ctl, id, None);
    }
    fn row_dyn(&mut self, h: f32, label: impl Into<String>, hint: Option<String>, ctl: Ctl, id: Option<Id>) {
        self.row_disabled_cow(h, label, hint.map(Cow::Owned), ctl, id, None);
    }
    fn row_disabled(&mut self, h: f32, label: impl Into<String>, hint: Option<&'static str>, ctl: Ctl, id: Option<Id>, reason: Option<&'static str>) {
        self.row_disabled_cow(h, label, hint.map(Cow::Borrowed), ctl, id, reason);
    }
    fn row_disabled_cow(&mut self, h: f32, label: impl Into<String>, hint: Option<Cow<'static, str>>, ctl: Ctl, id: Option<Id>, reason: Option<&'static str>) {
        if self.rows_in_card > 0 {
            self.items.push(Item::Divider { r: Rect::new(self.x + 16.0, self.y, self.w - 32.0, 1.0) });
        }
        let disabled = reason.is_some();
        let shown_hint = reason.map(Cow::Borrowed).or(hint);
        let under = matches!(&ctl, Ctl::Buttons(actions) if groups::stacked(self.w, actions));
        let h = if under {
            // Title, up to as many lines of hint as it needs at full width, then the buttons.
            let chars_per_line = ((self.w - 32.0) / 5.9).floor().max(18.0) as usize;
            let lines = shown_hint.as_ref().map_or(0, |s| s.len().div_ceil(chars_per_line).clamp(1, 4));
            34.0 + lines as f32 * 17.0 + groups::BUTTON_FOOT
        } else if h <= ROW_H + 1.0 {
            if let Some(s) = shown_hint.as_ref() {
                let est_reserve = match &ctl {
                    Ctl::Seg(labels, _) => (labels.iter().map(|l| l.len() as f32 * 7.2 + 22.0).sum::<f32>() + 24.0).max(140.0),
                    Ctl::IconSeg(items, _) => (items.iter().map(|(_, l)| l.len() as f32 * 7.2 + 40.0).sum::<f32>() + 24.0).max(160.0),
                    Ctl::Slider { .. } => 255.0,
                    Ctl::Button { label, .. } => label.len() as f32 * 7.5 + 72.0,
                    Ctl::Buttons(actions) => actions.iter().map(|a| a.label.len() as f32 * 7.5 + 64.0).sum::<f32>() + 16.0,
                    Ctl::Dropdown { .. } => (self.w * 0.55).min(300.0) + 24.0,
                    Ctl::Toggle(_) => 76.0,
                    Ctl::Detail(d) => d.len() as f32 * 7.5 + 36.0,
                    _ => 0.0,
                };
                let est_lw = (self.w - 32.0 - est_reserve).max(140.0);
                let chars_per_line = (est_lw / 5.9).floor().max(18.0) as usize;
                let lines = s.len().div_ceil(chars_per_line).clamp(1, 4);
                if lines > 1 { ROW_H + (lines - 1) as f32 * 16.0 } else { h }
            } else {
                h
            }
        } else {
            h
        };
        self.items.push(Item::Row {
            r: Rect::new(self.x, self.y, self.w, h),
            label: label.into(),
            hint: shown_hint,
            ctl,
            id,
            disabled,
        });
        self.rows_in_card += 1;
        self.y += h;
    }
    fn block(&mut self, h: f32, item: impl FnOnce(Rect) -> Item) {
        self.items.push(item(Rect::new(self.x, self.y, self.w, h)));
        self.y += h;
    }
    fn height(&self) -> f32 {
        self.y - self.top
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WidgetCat {
    All,
    Active,
    Group(&'static str),
}

impl WidgetCat {
    fn label(self) -> &'static str {
        match self {
            WidgetCat::All => "All",
            WidgetCat::Active => "On dock",
            WidgetCat::Group(g) => g,
        }
    }
}

const WIDGET_CATS: [WidgetCat; 9] = [
    WidgetCat::All,
    WidgetCat::Active,
    WidgetCat::Group("Shell"),
    WidgetCat::Group("Monitors"),
    WidgetCat::Group("Controls"),
    WidgetCat::Group("Audio"),
    WidgetCat::Group("Time"),
    WidgetCat::Group("Productivity"),
    WidgetCat::Group("Files"),
];

pub fn widget_icon(k: Kind) -> &'static str {
    match k {
        Kind::Start => "grid_view",
        Kind::Apps => "apps",
        Kind::ShowDesktop => "desktop_windows",
        Kind::Notifications => "notifications",
        Kind::Tray => "expand_less",
        Kind::TrayPins => "keep",
        Kind::VirtualDesktops => "window",
        Kind::Search => "search",
        Kind::Cpu => "memory",
        Kind::Ram => "developer_board",
        Kind::Network => "network_check",
        Kind::Storage => "storage",
        Kind::Temperature => "thermostat",
        Kind::Battery => "battery_full",
        Kind::Wifi => "wifi",
        Kind::Bluetooth => "bluetooth",
        Kind::Airplane => "airplanemode_active",
        Kind::Hotspot => "wifi_tethering",
        Kind::Brightness => "brightness_6",
        Kind::ThemeToggle => "dark_mode",
        Kind::Dnd => "notifications_paused",
        Kind::Language => "language",
        Kind::Keyboard => "keyboard",
        Kind::Volume => "volume_up",
        Kind::AudioOutput => "speaker",
        Kind::Microphone => "mic",
        Kind::NowPlaying => "music_note",
        Kind::Clock => "schedule",
        Kind::WorldClock => "public",
        Kind::SunTimes => "wb_sunny",
        Kind::Pomodoro => "timer",
        Kind::Timer => "hourglass_top",
        Kind::Stopwatch => "avg_pace",
        Kind::ScreenTime => "monitor_heart",
        Kind::Timeline => "calendar_month",
        Kind::Todos => "checklist",
        Kind::Notes => "sticky_note_2",
        Kind::Commands => "terminal",
        Kind::Clipboard => "content_paste",
        Kind::Downloads => "download",
        Kind::Screenshots => "screenshot_monitor",
        Kind::Recent => "history",
        Kind::Stack => "folder",
        Kind::RecycleBin => "delete",
        Kind::Update => "download",
        Kind::AiLimits => "speed",
    }
}

pub fn widget_desc(k: Kind) -> &'static str {
    match k {
        Kind::Start => "Start menu & power actions",
        Kind::Apps => "Pinned & running app windows",
        Kind::ShowDesktop => "Minimize all windows or peek",
        Kind::Notifications => "Windows Action Center",
        Kind::Tray => "Notification area icons",
        Kind::TrayPins => "Pinned tray icons anywhere on the dock",
        Kind::VirtualDesktops => "Switch & manage desktops",
        Kind::Search => "Apps, settings, paths & commands",
        Kind::Cpu => "Processor load & top apps",
        Kind::Ram => "Memory usage & top apps",
        Kind::Network => "Live upload/download sparkline",
        Kind::Storage => "Drive space across volumes",
        Kind::Temperature => "System thermal sensors",
        Kind::Battery => "Charge status & time left",
        Kind::Wifi => "Wireless connection toggle",
        Kind::Bluetooth => "Devices, battery & on/off",
        Kind::Airplane => "Toggle all wireless radios",
        Kind::Hotspot => "Mobile hotspot status & toggle",
        Kind::Brightness => "Display backlight slider",
        Kind::ThemeToggle => "Switch Windows light/dark mode",
        Kind::Dnd => "Turn notifications quiet in one click",
        Kind::Language => "Active keyboard layout",
        Kind::Keyboard => "Touch keyboard & lock keys",
        Kind::Volume => "Master volume slider & mute",
        Kind::AudioOutput => "Playback device switcher",
        Kind::Microphone => "Mic mute & live privacy dot",
        Kind::NowPlaying => "Media controls & album art",
        Kind::Clock => "Time, date & calendar flyout",
        Kind::WorldClock => "Time zones around the world",
        Kind::SunTimes => "Local sunrise & sunset times",
        Kind::Pomodoro => "Focus & break intervals",
        Kind::Timer => "Quick countdown ring",
        Kind::Stopwatch => "Precision timer with laps",
        Kind::ScreenTime => "Daily app usage breakdown",
        Kind::Timeline => "24-hour activity & focus strip",
        Kind::Todos => "Quick checkable task list",
        Kind::Notes => "Local markdown scratchpad",
        Kind::Commands => "Custom script & command runner",
        Kind::Clipboard => "Recent text & image clips",
        Kind::Downloads => "Latest files in Downloads",
        Kind::Screenshots => "Recent screen captures",
        Kind::Recent => "Recently opened documents",
        Kind::Stack => "Grid popover for any folder",
        Kind::RecycleBin => "Deleted files & quick empty",
        Kind::Update => "Appears when a new version is out",
        Kind::AiLimits => "Usage limits of your AI subscriptions",
    }
}

/// A widget card pressed in the gallery, dragged once the pointer has moved far enough.
#[derive(Clone, Copy)]
struct CardDrag {
    kind: Kind,
    start: Pt,
    active: bool,
}

/// How far the pointer moves before a press on a card becomes a drag, DIPs.
const DRAG_SLOP: f32 = 6.0;
/// How long a slider's pre-edit initial value is kept for quick reset before expiring.
const SLIDER_INITIAL_TTL: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Tells the docks where a dragged card is, or that its drag ended.
fn drag_card(kind: Kind) {
    app::defer(move || {
        app::with(|a| dnd::drag_over(a, kind));
    });
}

fn end_card_drag(kind: Kind, dropped: bool) {
    app::defer(move || {
        app::with(|a| dnd::drag_end(a, kind, dropped));
    });
}

/// Which segmented control a sliding highlight belongs to.
#[derive(Clone, Copy, PartialEq)]
enum SegKey {
    Row(Id),
    Zone(Kind),
}

fn parse_note_lines(md: &str, max_w: f32, env: &Env) -> Vec<CachedNote> {
    let mut out = Vec::new();
    for block in crate::changelog::parse(md) {
        match block {
            crate::changelog::Block::Heading(h) => {
                out.push(CachedNote { text: h, heading: true, bullet: false });
            }
            crate::changelog::Block::Bullet(txt) => {
                let lines = crate::changelog::wrap(&txt, (max_w - 16.0).max(40.0), |s| env.measure(s, Font::Text, ui::BODY - 0.5, 400));
                for (idx, line) in lines.into_iter().enumerate() {
                    out.push(CachedNote { text: line, heading: false, bullet: idx == 0 });
                }
            }
            crate::changelog::Block::Text(txt) => {
                let lines = crate::changelog::wrap(&txt, max_w.max(40.0), |s| env.measure(s, Font::Text, ui::BODY - 0.5, 400));
                for line in lines {
                    out.push(CachedNote { text: line, heading: false, bullet: false });
                }
            }
        }
    }
    out
}

fn draw_note_line(cv: &Canvas, nr: Rect, text: &str, heading: bool, bullet: bool, env: &Env) {
    let t = env.t;
    if heading {
        cv.text(text, Rect::new(nr.x + 16.0, nr.y, nr.w - 32.0, nr.h), ui::BODY, 600, t.text, Align::Leading);
    } else if bullet {
        cv.fill_circle(nr.x + 22.0, nr.cy(), 2.2, t.accent);
        cv.text(text, Rect::new(nr.x + 32.0, nr.y, nr.w - 48.0, nr.h), ui::BODY - 0.5, 400, t.text2, Align::Leading);
    } else {
        let x = if text.is_empty() { nr.x + 16.0 } else { nr.x + 32.0 };
        cv.text(text, Rect::new(x, nr.y, nr.right() - x - 16.0, nr.h), ui::BODY - 0.5, 400, t.text2, Align::Leading);
    }
}

#[derive(Clone)]
struct CachedNote {
    text: String,
    heading: bool,
    bullet: bool,
}

struct NotesCache {
    width: i32,
    rel_key: (String, usize),
    rel_notes: Vec<CachedNote>,
    local_notes: Vec<CachedNote>,
}

pub struct Customize {
    tab: Tab,
    hover: Option<Hit>,
    scroll: ui::Scroll,
    /// Sliding highlights of the segmented controls (filled while drawing).
    segs: RefCell<Vec<(SegKey, ui::SegAnim)>>,
    /// Frames are held back, so highlights and sliders go straight to where they belong.
    motion_held: bool,
    /// Animated state of the sliders (filled while drawing).
    sliders: RefCell<Vec<(Id, ui::SliderAnim)>>,
    /// Time of the last animation frame while a highlight is moving.
    seg_frame: Option<Instant>,
    styles_visible: std::cell::Cell<bool>,
    style_hover: [f32; 4],
    style_hover_moving: bool,
    style_epoch: Instant,
    diag: Rc<RefCell<String>>,
    widget_cat: usize,
    query: ui::TextField,
    dragging: Option<Id>,
    /// The slider value being typed.
    edit: Option<(Id, ui::NumberEdit)>,
    readout_clicks: ui::DoubleClick<Id>,
    slider_clicks: ui::DoubleClick<Id>,
    slider_drag_start: Option<Pt>,
    /// Unclamped normalised drag position for out-of-bounds rubber-banding.
    slider_drag_raw: Option<(Id, f32)>,
    /// Pending slider value while dragging, committed once on release to avoid saving every frame.
    pending_slider: Option<(Id, f32)>,
    /// Pre-edit slider values kept for a few minutes so reset can restore the previous value.
    slider_initials: Vec<(Id, f32, Instant)>,
    last_hover_preset: Option<usize>,
    last_glass_preset: Option<GlassPreset>,
    card_drag: Option<CardDrag>,
    /// The button release that ends a card drag is not also a click.
    swallow_click: bool,
    modal: Option<Kind>,
    modal_tab: ModalTab,
    /// Sections whose fine-tuning is showing, while the window is open.
    expanded: Vec<More>,
    /// The gradient color being edited, 0..4.
    grad_slot: usize,
    modal_scroll: std::cell::Cell<f32>,
    win_size: (f32, f32),
    /// "Start with Windows" as last read from Windows.
    startup: bool,
    /// Connected audio outputs, for the music pulse's picker.
    outputs: Vec<OutDevice>,
    /// The output dropdown is open, its list scrolled this far.
    output_menu: bool,
    output_scroll: f32,
    /// The Windows taskbar's edge as last read.
    windows_edge: Option<Edge>,
    /// The Pulse tab's preview and preset editing.
    pulse: pulse_page::Page,
    /// Explicitly clicked "On This Page" outline item (cleared on manual scroll or tab change).
    outline_pick: Option<usize>,
    /// Currently open inline custom color picker target.
    color_picker: Option<ColorTarget>,
    /// Live HSV draft while dragging inside the custom color picker (committed on release).
    picker_hsv: Option<(ColorTarget, f32, f32, f32)>,
    picker_dirty: bool,
    /// Latest auto-updater status mirrored from `App::update`.
    update_status: crate::update::Status,
    update_modal: Option<crate::update::Release>,
    update_notified_ver: Option<String>,
    /// Cached Windows transparency & animation flags (refreshed on setting/display changes).
    win_transparent: bool,
    win_motion: bool,
    /// Cached parsed + wrapped release notes so scrolling Tab::Updates never re-measures via DirectWrite.
    notes_cache: RefCell<Option<NotesCache>>,
    /// Global search query in the Customize header.
    global_query: ui::TextField,
    search_focused: bool,
    /// Two-click confirmation timestamp for Factory reset.
    adv_reset_armed: Option<Instant>,
    /// A button that deletes something, waiting for the click that confirms it.
    armed: Option<(Id, Instant)>,
    /// Preset rows where Custom was picked, or whose sliders have been used.
    custom_open: Vec<Preset>,
    drives: std::cell::OnceCell<Vec<char>>,
    /// The widget the "Widget settings" page shows; the first on its list until one is picked.
    options_pick: Option<Kind>,
    /// Active detected monitors (primary first), refreshed when building the Dock tab.
    monitors: RefCell<Vec<crate::sys::MonitorDesc>>,
}

fn pos<T: PartialEq>(all: &[T], v: &T) -> Option<usize> {
    all.iter().position(|x| x == v)
}

/// The widgets the "Widget settings" page offers, by name: those on a dock with settings of
/// their own, and the clock and battery, which keep theirs while off it.
fn options_widgets(cfg: &Config) -> Vec<Kind> {
    let mut out = vec![Kind::Clock, Kind::Battery];
    let on_docks = cfg.left.iter().chain(&cfg.center).chain(&cfg.right).chain(cfg.custom_docks.iter().flat_map(|d| d.widgets.iter()));
    for k in on_docks.filter_map(|id| Kind::from_id(id)) {
        // Pinned tray apps share the tray's settings.
        let k = if k == Kind::TrayPins && on_any_dock(cfg, Kind::Tray) { Kind::Tray } else { k };
        if widget_has_settings(k) && !out.contains(&k) {
            out.push(k);
        }
    }
    out.sort_by_key(|k| k.name().to_ascii_lowercase());
    out
}

/// The height of a widget popup's preview: the dock's bar with a little room around it.
fn stage_height(env: &Env) -> f32 {
    env.cfg.bar_height() + 2.0 * crate::dock::preview::STAGE_PAD
}

pub(crate) fn zone_of(cfg: &Config, k: Kind) -> Option<usize> {
    [&cfg.left, &cfg.center, &cfg.right].iter().position(|z| z.iter().any(|id| id == k.id()))
}

pub(crate) fn on_any_dock(cfg: &Config, k: Kind) -> bool {
    zone_of(cfg, k).is_some() || cfg.custom_docks.iter().any(|d| d.widgets.iter().any(|id| id == k.id()))
}

/// Adds `k` to the zone of the last right-click, unless it is on the dock already.
pub(crate) fn add_widget(c: &mut Config, k: Kind) {
    if !on_any_dock(c, k) {
        let z = ZONE.with(Cell::get);
        [&mut c.left, &mut c.center, &mut c.right][z].push(k.id().to_string());
    }
}

/// Takes `k` off the dock (including any inline custom dock).
pub(crate) fn remove_widget(c: &mut Config, k: Kind) {
    for z in [&mut c.left, &mut c.center, &mut c.right] {
        z.retain(|id| id != k.id());
    }
    for cd in &mut c.custom_docks {
        cd.widgets.retain(|id| id != k.id());
    }
}

/// Live glass needs the GPU renderer, so it only counts as on with both.
#[cfg(test)]
fn live_glass_on(c: &Config) -> bool {
    c.effective_live_mode() != LiveMode::Off && c.renderer == Renderer::Gpu
}

/// The one switch: turning live glass on also selects the renderer it needs.
#[cfg(test)]
fn set_live_glass(c: &mut Config, on: bool) {
    c.live_glass = on;
    c.live_mode = Some(if on { LiveMode::Always } else { LiveMode::Off });
    if on {
        c.renderer = Renderer::Gpu;
    }
}

fn set_live_mode(c: &mut Config, mode: LiveMode) {
    c.live_mode = Some(mode);
    c.live_glass = mode != LiveMode::Off;
    if mode != LiveMode::Off {
        c.renderer = Renderer::Gpu;
    }
}

fn glass_preset_overrides(preset: GlassPreset) -> GlassOverrides {
    match preset {
        GlassPreset::Clear => GlassOverrides {
            frost: Some(0.4),
            ior: Some(1.65),
            dispersion: Some(0.015),
            tint_opacity: Some(0.06),
            reflection: Some(1.2),
            ..Default::default()
        },
        GlassPreset::Frost => GlassOverrides {
            frost: Some(4.2),
            ior: Some(1.25),
            dispersion: Some(0.0),
            tint_opacity: Some(0.32),
            grain: Some(0.02),
            ..Default::default()
        },
        GlassPreset::Prism => GlassOverrides {
            frost: Some(1.2),
            ior: Some(1.80),
            dispersion: Some(0.050),
            rim: Some(1.0),
            saturation: Some(1.7),
            ..Default::default()
        },
        GlassPreset::Smoked => GlassOverrides {
            frost: Some(2.6),
            ior: Some(1.40),
            tint_color: Some("dark".into()),
            tint_opacity: Some(0.45),
            saturation: Some(1.0),
            ..Default::default()
        },
        GlassPreset::Custom => GlassOverrides::default(),
    }
}

fn apply_glass_preset(c: &mut Config, preset: GlassPreset) {
    c.glass_preset = Some(preset);
    let from_music = c.glass.gradient_from_music;
    c.glass = match preset {
        GlassPreset::Custom => c.custom_glass.clone().unwrap_or_else(|| {
            c.custom_glass = Some(c.glass.clone());
            c.glass.clone()
        }),
        other => glass_preset_overrides(other),
    };
    c.glass.gradient_from_music = from_music;
}

/// Resets one slider setting to its active preset's value (when governed by a preset) or default.
fn reset_slider_config(
    c: &mut Config,
    id: Id,
    _modal: Option<Kind>,
    hover_preset: Option<usize>,
    glass_preset: Option<GlassPreset>,
) {
    match id {
        Id::CustomSize => c.custom_size = None,
        Id::HoverMagScale
        | Id::HoverMagSpread
        | Id::HoverLiftRise
        | Id::HoverLiftShadow
        | Id::HoverWaveRise
        | Id::HoverJellyAmp
        | Id::HoverTiltDeg
        | Id::HoverBounceHeight
        | Id::HoverFloatAmp
        | Id::HoverResponse => {
            let mut base = crate::config::HoverOpts::default();
            if let Some(p) = hover_preset {
                apply_hover_preset(c.effective_hover(), &mut base, p);
            }
            match id {
                Id::HoverMagScale => c.hover.mag_scale = base.mag_scale,
                Id::HoverMagSpread => c.hover.mag_spread = base.mag_spread,
                Id::HoverLiftRise => c.hover.lift_rise = base.lift_rise,
                Id::HoverLiftShadow => c.hover.lift_shadow = base.lift_shadow,
                Id::HoverWaveRise => c.hover.wave_rise = base.wave_rise,
                Id::HoverJellyAmp => c.hover.jelly_amp = base.jelly_amp,
                Id::HoverTiltDeg => c.hover.tilt_deg = base.tilt_deg,
                Id::HoverBounceHeight => c.hover.bounce_height = base.bounce_height,
                Id::HoverFloatAmp => c.hover.float_amp = base.float_amp,
                Id::HoverResponse => c.hover.response = base.response,
                _ => {}
            }
        }
        Id::GlassFrost
        | Id::GlassIor
        | Id::GlassDispersion
        | Id::GlassThickness
        | Id::GlassBezel
        | Id::GlassRim
        | Id::GlassReflection
        | Id::GlassHoverLift
        | Id::GlassTintOpacity
        | Id::GlassGradientAngle
        | Id::GlassSaturation
        | Id::GlassShadow
        | Id::GlassSmoothK
        | Id::GlassGrain => {
            let base = c
                .glass_preset
                .filter(|&p| p != GlassPreset::Custom)
                .or(glass_preset)
                .map(glass_preset_overrides)
                .unwrap_or_default();
            match id {
                Id::GlassFrost => c.glass.frost = base.frost,
                Id::GlassIor => c.glass.ior = base.ior,
                Id::GlassDispersion => c.glass.dispersion = base.dispersion,
                Id::GlassThickness => c.glass.thickness = base.thickness,
                Id::GlassBezel => c.glass.bezel = base.bezel,
                Id::GlassRim => c.glass.rim = base.rim,
                Id::GlassReflection => c.glass.reflection = base.reflection,
                Id::GlassHoverLift => c.glass.hover_lift = base.hover_lift,
                Id::GlassTintOpacity => c.glass.tint_opacity = base.tint_opacity,
                Id::GlassGradientAngle => c.glass.tint_gradient_angle = base.tint_gradient_angle,
                Id::GlassSaturation => c.glass.saturation = base.saturation,
                Id::GlassShadow => c.glass.shadow = base.shadow,
                Id::GlassSmoothK => c.glass.smooth_k = base.smooth_k,
                Id::GlassGrain => c.glass.grain = base.grain,
                _ => {}
            }
            if c.glass_preset == Some(GlassPreset::Custom) {
                c.custom_glass = Some(c.glass.clone());
            }
        }
        Id::GlassLightAngle => c.light_angle = -35.0,
        Id::PanelFrost => c.panel_frost = crate::config::PANEL_FROST,
        Id::PomodoroFocus => c.pomodoro.focus_min = crate::config::Pomodoro::default().focus_min,
        Id::PomodoroShort => c.pomodoro.short_break_min = crate::config::Pomodoro::default().short_break_min,
        Id::PomodoroLong => c.pomodoro.long_break_min = crate::config::Pomodoro::default().long_break_min,
        Id::PomodoroRounds => c.pomodoro.rounds_before_long = crate::config::Pomodoro::default().rounds_before_long,
        Id::TimerMinutes => c.timer_minutes = Config::default().timer_minutes,
        Id::SunLat | Id::SunLon => {
            let mut o = c.opt::<crate::widgets::sun::SunCfg>(Kind::SunTimes.id());
            if let Some(city) = crate::sensors::location::time_zone() {
                if id == Id::SunLat {
                    o.lat = city.coords().0;
                } else {
                    o.lon = city.coords().1;
                }
            }
            c.set_opt(Kind::SunTimes.id(), &o);
        }
        Id::MediaMaxWidth => {
            let mut o = c.opt::<crate::widgets::media::Opts>(Kind::NowPlaying.id());
            o.max_width = crate::widgets::media::Opts::default().max_width;
            c.set_opt(Kind::NowPlaying.id(), &o);
        }
        Id::MonitorWarnThreshold(k) => {
            let mut o = c.opt::<crate::widgets::monitors::Opts>(k.id());
            o.warn_threshold = crate::widgets::monitors::Opts::default().warn_threshold;
            c.set_opt(k.id(), &o);
        }
        Id::ClipsMaxItems => {
            let mut o = c.opt::<crate::widgets::clips::ClipsCfg>(Kind::Clipboard.id());
            o.max_items = crate::widgets::clips::ClipsCfg::default().max_items;
            c.set_opt(Kind::Clipboard.id(), &o);
        }
        Id::FilesMaxItems(k) => {
            let mut o = c.opt::<crate::widgets::files::Opts>(k.id());
            o.max_items = crate::widgets::files::Opts::default().max_items;
            c.set_opt(k.id(), &o);
        }
        Id::WidgetStyleCustomW(k)
        | Id::WidgetStyleIconScaleVal(k)
        | Id::WidgetStylePad(k)
        | Id::WidgetStyleMarginBefore(k)
        | Id::WidgetStyleMarginAfter(k)
        | Id::WidgetStyleOpacity(k)
        | Id::WidgetStyleRadius(k)
        | Id::WidgetStyleBorder(k) => {
            let mut look = c.look(k);
            match id {
                Id::WidgetStyleCustomW(_) => look.custom_width = None,
                Id::WidgetStyleIconScaleVal(_) => look.icon_scale = None,
                Id::WidgetStylePad(_) => look.pad = None,
                Id::WidgetStyleMarginBefore(_) => look.margin_before = None,
                Id::WidgetStyleMarginAfter(_) => look.margin_after = None,
                Id::WidgetStyleOpacity(_) => look.backdrop_opacity = None,
                Id::WidgetStyleRadius(_) => look.backdrop_radius = None,
                Id::WidgetStyleBorder(_) => look.backdrop_border = None,
                _ => {}
            }
            c.set_look(k, look);
        }
        _ => {}
    }
}

fn mutate_glass(c: &mut Config, f: impl FnOnce(&mut Config)) {
    f(c);
    c.glass_preset = Some(GlassPreset::Custom);
    c.custom_glass = Some(c.glass.clone());
}

const TINT_SWATCHES: [u32; 8] = [0x101114, 0xffffff, 0x3ba7ff, 0x06b6d4, 0x8b5cf6, 0xec4899, 0x10b981, 0xf59e0b];

fn set_tint_stop(c: &mut Config, stop: u8, val: Option<String>) {
    let slot = match stop {
        0 => &mut c.glass.tint_color,
        1 => &mut c.glass.tint_color2,
        2 => &mut c.glass.tint_color3,
        _ => &mut c.glass.tint_color4,
    };
    *slot = val.clone();
    if val.is_some() && c.glass.tint_opacity.is_none() {
        c.glass.tint_opacity = Some(0.28);
    }
}

/// Auto, Light or Dark follow the contrast setting; the choice after them is the accent.
fn set_text_mode(c: &mut Config, i: usize) {
    match CONTRASTS.get(i) {
        Some(&contrast) => {
            c.adaptive_contrast = contrast;
            c.dock_text_color.clear();
        }
        None => c.dock_text_color = "accent".into(),
    }
}

fn apply_gradient_preset(c: &mut Config, idx: usize) {
    let Some(p) = theme::GRADIENT_PRESETS.get(idx) else { return };
    mutate_glass(c, |c| {
        let opt = |s: &str| (!s.is_empty()).then(|| s.to_string());
        c.glass.tint_color = opt(p.colors[0]);
        c.glass.tint_color2 = opt(p.colors[1]);
        c.glass.tint_color3 = opt(p.colors[2]);
        c.glass.tint_color4 = opt(p.colors[3]);
        c.glass.tint_gradient_angle = if p.id == "default" { None } else { Some(p.angle) };
        c.glass.gradient_animated = p.animated;
        c.glass.gradient_speed = if p.id == "default" { None } else { Some(p.speed) };
        c.glass.tint_opacity = if p.id == "default" { None } else { Some(p.opacity) };
    });
}

/// Segment width that fits the longest label.
fn is_bar(id: Id) -> bool {
    matches!(
        id,
        Id::BarHotkey | Id::BarPlace | Id::BarFullscreen | Id::BarStart | Id::BarEsc | Id::BarKeep | Id::BarDouble | Id::BarDetails | Id::BarPinKeys | Id::BarEngine
    )
}

/// Which of "Everyday", "Commands" and "More sources" a Command Bar source is listed in;
/// a new one lands in the last.
fn source_group(id: &str) -> usize {
    match id {
        "apps" | "switcher" | "files" | "calc" | "open" | "web" => 0,
        "run" | "system" | "dock" | "controls" | "productivity" | "scripts" => 1,
        _ => 2,
    }
}

/// Changes the Command Bar's settings (kept with its widget's options).
fn bar_opts(f: impl FnOnce(&mut BarOpts) + 'static) {
    app::update_config(move |c| {
        let mut o = BarOpts::read(c);
        f(&mut o);
        c.set_opt(crate::bar::opts::KEY, &o);
    });
}

fn bar_rows(b: &mut Builder, env: &Env) {
    let cfg = env.cfg;
    let o = BarOpts::read(cfg);
    b.section("Opening", Some("keyboard"));
    b.card();
    let labels: Vec<&'static str> = BarHotkey::ALL.iter().map(|k| k.label()).collect();
    let hint = match crate::bar::active_hotkey() {
        None if o.hotkey != BarHotkey::Off => Some("Another app has this shortcut. Pick another one"),
        Some(k) if k != o.hotkey => Some("Taken by another app, so Ctrl+Alt+Space is used"),
        _ => None,
    };
    b.row(ROW_H, "Shortcut", hint, Ctl::Seg(labels, BarHotkey::ALL.iter().position(|k| *k == o.hotkey)), Some(Id::BarHotkey));
    b.row(ROW_H, "Where it opens", None, Ctl::Seg(vec!["Beside the widget", "Pointer's monitor"], Some(usize::from(o.place == BarPlace::Mouse))), Some(Id::BarPlace));
    b.row_disabled(
        ROW_H,
        "Not over fullscreen apps",
        Some("The shortcut does nothing while a game or video is fullscreen"),
        Ctl::Toggle(o.ignore_fullscreen),
        Some(Id::BarFullscreen),
        (o.hotkey == BarHotkey::Off).then_some("Enable a Command Bar shortcut first"),
    );
    b.row(ROW_H, "Start button opens it", Some("Instead of the Windows Start menu"), Ctl::Toggle(o.start_opens_bar), Some(Id::BarStart));
    b.row(ROW_H, "Shortcuts for pinned items", Some("Win+Ctrl+Alt+1 to 9 run the first nine pinned items"), Ctl::Toggle(o.pin_hotkeys), Some(Id::BarPinKeys));
    b.end();
    b.section("Behavior", Some("tune"));
    b.card();
    b.row(ROW_H, "Esc", None, Ctl::Seg(vec!["Clear, then go back", "Close"], Some(usize::from(o.esc == BarEsc::Close))), Some(Id::BarEsc));
    b.row(ROW_H, "Keep the last search", Some("It reopens with what you typed, ready to replace"), Ctl::Toggle(o.keep_query), Some(Id::BarKeep));
    b.row(ROW_H, "Open with a double-click", Some("A single click only selects"), Ctl::Toggle(o.double_click), Some(Id::BarDouble));
    b.row(ROW_H, "Details pane", Some("Ctrl+D shows or hides it"), Ctl::Toggle(o.details), Some(Id::BarDetails));
    let engines: Vec<&'static str> = Engine::ALL.iter().map(|e| e.label()).collect();
    b.row(ROW_H, "Web search", Some("Opens in your browser. Nothing is sent until you press Enter"), Ctl::Seg(engines, Engine::ALL.iter().position(|e| *e == o.engine)), Some(Id::BarEngine));
    b.end();
    b.section("Search in", Some("search"));
    b.card();
    let mut sources: [Vec<Chip>; 3] = Default::default();
    for (i, (id, name, _, alias)) in crate::bar::providers_info(cfg).into_iter().enumerate() {
        let label = match alias {
            Some(a) => format!("{name}   {}", a.trim()),
            None => name.to_string(),
        };
        sources[source_group(id)].push(chip(label, "", o.enabled(id), Id::BarProvider(i as u8)));
    }
    const ABOUT: &str = "A sign or word after a name, typed first, searches only there";
    for (title, chips) in ["Everyday", "Commands", "More sources"].into_iter().zip(sources) {
        b.group(env, title, ABOUT, chips);
    }
    b.end();
    b.section("Your data", Some("history"));
    b.card();
    let label = if crate::bar::clear_armed() { "Click again" } else { "Clear" };
    b.row(ROW_H, "Clear history", Some("Forget what you opened and the commands you ran. Pins stay"), Ctl::Button { label, icon: "delete_sweep", danger: true }, Some(Id::BarClear));
    b.row(ROW_H, "Import from Command Palette", Some("Pinned apps, command history and preferences from PowerToys"), Ctl::Button { label: "Import", icon: "download", danger: false }, Some(Id::BarImport));
    if let Some(summary) = crate::bar::import_summary() {
        b.row(44.0, "Last import", None, Ctl::Detail(summary), None);
    }
    b.end();
}

fn seg_rect(row: Rect, labels: &[&str], right: f32, env: &Env) -> Rect {
    let widest = labels.iter().map(|l| env.measure(l, Font::Text, ui::SMALL + 0.5, 600)).fold(0.0, f32::max);
    let w = ((widest + 24.0).max(58.0) * labels.len() as f32 + 4.0).min(row.w * 0.64);
    Rect::new(right - w, row.cy() - 15.0, w, 30.0)
}

fn icon_seg_rect(row: Rect, items: &[(&str, &str)], right: f32, env: &Env) -> Rect {
    let widest = items
        .iter()
        .map(|(_, l)| env.measure(l, Font::Text, ui::SMALL + 0.5, 600) + 18.0)
        .fold(0.0, f32::max);
    let w = ((widest + 22.0).max(66.0) * items.len() as f32 + 4.0).min(row.w * 0.68);
    Rect::new(right - w, row.cy() - 15.0, w, 30.0)
}

fn button_rect(row: Rect, label: &str, env: &Env) -> Rect {
    let w = env.measure(label, Font::Text, ui::BODY, 500) + 54.0;
    Rect::new(row.right() - 16.0 - w, row.cy() - 16.0, w, 32.0)
}

fn dropdown_rect(row: Rect) -> Rect {
    let w = (row.w * 0.55).min(300.0);
    Rect::new(row.right() - 16.0 - w, row.cy() - 16.0, w, 32.0)
}

fn toggle_rect(row: Rect) -> Rect {
    Rect::new(row.right() - 16.0 - 36.0, row.cy() - 10.0, 36.0, 20.0)
}

fn slider_readout_rect(row: Rect) -> Rect {
    // Wide enough to type in, with the text ending where other rows' controls end.
    Rect::new(row.right() - 10.0 - 60.0, row.y, 60.0, row.h)
}

fn color_picker_rects(row: Rect) -> (Rect, Rect, Rect) {
    let sv_w = (row.w - 208.0).clamp(140.0, 260.0);
    let sv = Rect::new(row.x + 16.0, row.y + 10.0, sv_w, row.h - 20.0);
    let hue = Rect::new(sv.right() + 14.0, sv.y, 18.0, sv.h);
    let info = Rect::new(hue.right() + 16.0, sv.y, (row.right() - 16.0 - (hue.right() + 16.0)).max(96.0), sv.h);
    (sv, hue, info)
}

fn slider_rect(row: Rect) -> Rect {
    let rr = slider_readout_rect(row);
    Rect::new(rr.x - 166.0, row.cy() - 12.0, 160.0, 24.0)
}

fn slider_reset_rect(row: Rect) -> Rect {
    let sr = slider_rect(row);
    Rect::new(sr.x - 28.0, row.cy() - 12.0, 24.0, 24.0)
}

fn gallery_cols(row_w: f32) -> usize {
    ((row_w + CARD_GAP) / (CARD_MIN_W + CARD_GAP)).floor().clamp(1.0, 6.0) as usize
}

fn gallery_card_w(row_w: f32, cols: usize) -> f32 {
    (row_w - CARD_GAP * cols.saturating_sub(1) as f32) / cols.max(1) as f32
}

fn gallery_card_h(card_w: f32) -> f32 {
    (120.0 + ((card_w - 220.0) * 0.06).clamp(0.0, 10.0)).round()
}

fn card_rect(row: Rect, cols: usize, col: usize) -> Rect {
    let cw = gallery_card_w(row.w, cols);
    Rect::new(row.x + col as f32 * (cw + CARD_GAP), row.y, cw, row.h)
}

fn card_remove_rect(card: Rect) -> Rect {
    Rect::new(card.right() - 32.0, card.y + 10.0, 22.0, 22.0)
}

fn card_settings_rect(card: Rect, on_dock: bool) -> Rect {
    if on_dock {
        Rect::new(card.right() - 58.0, card.y + 10.0, 22.0, 22.0)
    } else {
        Rect::new(card.right() - 82.0, card.y + 12.0, 22.0, 22.0)
    }
}

pub(crate) fn widget_has_options(k: Kind) -> bool {
    matches!(
        k,
        Kind::Apps
            | Kind::NowPlaying
            | Kind::Tray
            | Kind::TrayPins
            | Kind::Search
            | Kind::Cpu
            | Kind::Ram
            | Kind::Network
            | Kind::Storage
            | Kind::Temperature
            | Kind::Battery
            | Kind::Volume
            | Kind::Brightness
            | Kind::Wifi
            | Kind::Bluetooth
            | Kind::AudioOutput
            | Kind::Microphone
            | Kind::Clock
            | Kind::WorldClock
            | Kind::SunTimes
            | Kind::Pomodoro
            | Kind::Timer
            | Kind::Notes
            | Kind::Todos
            | Kind::ScreenTime
            | Kind::Timeline
            | Kind::Clipboard
            | Kind::Downloads
            | Kind::Screenshots
            | Kind::Recent
            | Kind::Stack
            | Kind::RecycleBin
            | Kind::VirtualDesktops
            | Kind::ShowDesktop
            | Kind::Start
            | Kind::AiLimits
    )
}

pub(crate) fn widget_has_settings(_k: Kind) -> bool {
    true
}

fn card_zone_rect(card: Rect) -> Rect {
    Rect::new(card.x + 12.0, card.bottom() - 36.0, card.w - 24.0, 26.0)
}

fn style_tiles(r: Rect) -> impl Iterator<Item = (usize, Rect)> {
    let gap = 10.0;
    let n = STYLES.len();
    let w = (r.w - gap * (n - 1) as f32) / n as f32;
    (0..n).map(move |i| (i, Rect::new(r.x + i as f32 * (w + gap), r.y, w, r.h)))
}

fn is_glass_style(style: Style) -> bool {
    matches!(style, Style::LiquidGlass)
}

fn glass_disabled_reason(style: Style, transparent: bool) -> Option<&'static str> {
    if !is_glass_style(style) {
        Some("Requires Liquid Glass style")
    } else if !transparent {
        Some("Windows transparency effects are turned off")
    } else {
        None
    }
}

fn motion_disabled_reason(motion: bool) -> Option<&'static str> {
    (!motion).then_some("Windows animation effects are turned off")
}

fn glass_is_default(cfg: &Config) -> bool {
    cfg.glass == GlassOverrides::default() && (cfg.light_angle - (-35.0)).abs() < 0.01 && cfg.glass_preset.is_none()
}

impl Customize {
    fn load_diagnostics(&mut self) {
        let diag = self.diag.clone();
        app::defer(move || {
            let s = app::with(|a| a.dock.diagnostics(&a.gpu)).unwrap_or_default();
            *diag.borrow_mut() = s;
            panel::refresh();
        });
    }

    fn side(r: Rect) -> Rect {
        Rect::new(r.x + 1.0, r.y + 1.0, SIDE, r.h - 2.0)
    }

    fn visible_tabs(_: &Config) -> impl Iterator<Item = (Tab, &'static str, &'static str, &'static str)> {
        let dev = crate::dev_mode();
        TABS.iter().copied().filter(move |(t, ..)| *t != Tab::Dev || dev)
    }

    /// The pages of `group` that can be opened now.
    fn pages(group: &Group, cfg: &Config) -> Vec<(Tab, &'static str)> {
        group.pages.iter().copied().filter(|(page, _)| Self::visible_tabs(cfg).any(|t| t.0 == *page)).collect()
    }

    /// The switcher between the pages sharing the open page's sidebar entry; None for an
    /// entry with one page, and in search results.
    fn switcher(&self, r: Rect, cfg: &Config) -> Option<(Rect, Vec<(Tab, &'static str)>)> {
        if self.searching() {
            return None;
        }
        let group = GROUPS.iter().find(|g| g.pages.iter().any(|(page, _)| *page == self.tab))?;
        let pages = Self::pages(group, cfg);
        let view = Self::view(r);
        let width = (pages.len() as f32 * 150.0).min(view.w);
        (pages.len() > 1).then(|| (Rect::new(view.x, view.y, width, 30.0), pages))
    }

    /// The page's area: under the header, and under the switcher when there is one.
    fn body(&self, r: Rect, env: &Env) -> Rect {
        let view = Self::view(r);
        match self.switcher(r, env.cfg) {
            Some(_) => Rect::new(view.x, view.y + SWITCHER_H, view.w, view.h - SWITCHER_H),
            None => view,
        }
    }

    /// An update is there to install, which the sidebar marks with a dot.
    fn update_waiting(&self) -> bool {
        matches!(self.update_status, crate::update::Status::Available(_) | crate::update::Status::Ready(_))
    }

    /// The sidebar's entries: each one's index in `GROUPS` and where it is.
    fn entry_rects(r: Rect, cfg: &Config) -> Vec<(usize, Rect)> {
        let s = Self::side(r);
        let shown: Vec<usize> = (0..GROUPS.len()).filter(|&i| !Self::pages(&GROUPS[i], cfg).is_empty()).collect();
        // Closer together when the window is short, so they stay clear of the footer.
        let pitch = ((s.h - 120.0) / shown.len() as f32).min(36.0);
        shown.into_iter().enumerate().map(|(row, i)| (i, Rect::new(s.x + 10.0, s.y + 76.0 + row as f32 * pitch, s.w - 20.0, pitch - 3.0))).collect()
    }

    /// The page a sidebar entry opens: the open one when it is among its own, else its first.
    fn entry_page(&self, group: &Group, cfg: &Config) -> Tab {
        if group.pages.iter().any(|(page, _)| *page == self.tab) {
            return self.tab;
        }
        if self.update_waiting() && group.pages.iter().any(|(page, _)| *page == Tab::Updates) {
            return Tab::Updates;
        }
        Self::pages(group, cfg).first().map_or(self.tab, |p| p.0)
    }

    fn page_outlines(&self, r: Rect, env: &Env) -> (f32, f32, f32, Vec<(&'static str, f32, Rect)>) {
        let s = Self::side(r);
        let last_tab = Self::entry_rects(r, env.cfg).last().map(|(_, tr)| tr.bottom()).unwrap_or(s.y + 76.0);
        let div_y = last_tab + 10.0;
        let items_y = div_y + 30.0;
        let max_bottom = s.bottom() - 46.0;
        if items_y + 20.0 > max_bottom {
            return (div_y, 0.0, 0.0, Vec::new());
        }
        let v = self.view_for(r, env);
        let b = self.build(r, env);
        let max_off = (b.height() - v.h).max(0.0);
        let sections: Vec<(&'static str, f32)> = b
            .items
            .iter()
            .filter_map(|it| match it {
                Item::Section { r: sr, title, .. } => Some((*title, (sr.y - v.y + self.scroll.offset).max(0.0))),
                _ => None,
            })
            .collect();
        if sections.is_empty() {
            return (div_y, max_off, v.h, Vec::new());
        }
        let step = ((max_bottom - items_y) / sections.len() as f32).clamp(20.0, 26.0);
        let mut out = Vec::with_capacity(sections.len());
        let mut y = items_y;
        for (title, off) in sections {
            if y + 18.0 > max_bottom {
                break;
            }
            out.push((title, off, Rect::new(s.x + 12.0, y, s.w - 24.0, step - 2.0)));
            y += step;
        }
        (div_y, max_off, v.h, out)
    }

    fn close_rect(r: Rect) -> Rect {
        Rect::new(r.right() - 48.0, r.y + 16.0, 32.0, 32.0)
    }

    /// The scrolling content area of the current tab.
    fn view(r: Rect) -> Rect {
        let x = r.x + SIDE + 1.0 + INSET;
        Rect::new(x, r.y + HEADER, r.right() - INSET - x, r.h - HEADER - 12.0)
    }

    fn gallery_count_rect(base: Rect, cfg: &Config, env: &Env) -> Rect {
        let n = cfg.left.len() + cfg.center.len() + cfg.right.len();
        let label = format!("{n} on dock");
        let w = env.measure(&label, Font::Text, ui::SMALL, 600) + 18.0;
        Rect::new(base.right() - w, base.y + 3.0, w, 26.0)
    }

    fn gallery_search_rect(base: Rect, cfg: &Config, env: &Env) -> Rect {
        let cr = Self::gallery_count_rect(base, cfg, env);
        Rect::new(base.x, base.y, (cr.x - 10.0 - base.x).max(120.0), 32.0)
    }

    fn gallery_clear_rect(base: Rect, cfg: &Config, env: &Env) -> Rect {
        let sr = Self::gallery_search_rect(base, cfg, env);
        Rect::new(sr.right() - 28.0, sr.cy() - 11.0, 22.0, 22.0)
    }

    fn gallery_tabs(base: Rect, env: &Env) -> (Vec<(usize, Rect)>, f32) {
        let mut x = base.x;
        let mut y = base.y + 40.0;
        let h = 25.0;
        let gap = 6.0;
        let mut out = Vec::with_capacity(WIDGET_CATS.len());
        for (i, c) in WIDGET_CATS.iter().enumerate() {
            let pw = env.measure(c.label(), Font::Text, ui::SMALL, 500) + 18.0;
            if x > base.x && x + pw > base.right() + 0.5 {
                x = base.x;
                y += h + gap;
            }
            out.push((i, Rect::new(x, y, pw, h)));
            x += pw + gap;
        }
        (out, y + h)
    }

    fn header_search_rect(r: Rect) -> Rect {
        let main_x = r.x + SIDE + 1.0 + INSET;
        let cr = Self::close_rect(r);
        let avail = (cr.x - 14.0 - (main_x + 210.0)).max(0.0);
        let w = avail.clamp(140.0, 260.0).min((cr.x - 14.0 - main_x).max(0.0));
        Rect::new(cr.x - 14.0 - w, r.y + 20.0, w, 32.0)
    }

    fn header_clear_rect(r: Rect) -> Rect {
        let sr = Self::header_search_rect(r);
        Rect::new(sr.right() - 28.0, sr.cy() - 11.0, 22.0, 22.0)
    }

    fn view_for(&self, r: Rect, env: &Env) -> Rect {
        let base = self.body(r, env);
        if !self.global_query.text.trim().is_empty() {
            return base;
        }
        if self.tab == Tab::Pulse {
            // The preview stays above the settings, which scroll under it.
            return pulse_page::settings_view(base);
        }
        if self.tab != Tab::Widgets {
            return base;
        }
        let (_, bottom) = Self::gallery_tabs(base, env);
        let y = bottom + 10.0;
        Rect::new(base.x, y, base.w, (base.bottom() - y).max(60.0))
    }

    fn filtered_widgets(&self, cfg: &Config) -> Vec<Kind> {
        let cat = WIDGET_CATS.get(self.widget_cat).copied().unwrap_or(WidgetCat::All);
        let q = self.query.text.trim().to_lowercase();
        Kind::ALL
            .into_iter()
            .filter(|&k| match cat {
                WidgetCat::All => true,
                WidgetCat::Active => on_any_dock(cfg, k),
                WidgetCat::Group(g) => k.group() == g,
            })
            .filter(|&k| {
                q.is_empty()
                    || text_matches(k.name(), &q)
                    || text_matches(k.group(), &q)
                    || text_matches(widget_desc(k), &q)
            })
            .collect()
    }

    fn build(&self, r: Rect, env: &Env) -> Builder {
        let v = self.view_for(r, env);
        let cfg = env.cfg;
        let mut b = Builder::new(v.x, v.y - self.scroll.offset, v.w);
        let gq = self.global_query.text.trim().to_lowercase();
        if !gq.is_empty() {
            let tabs = [
                Tab::General,
                Tab::Dock,
                Tab::Appearance,
                Tab::Glass,
                Tab::Effects,
                Tab::Pulse,
                Tab::Options,
                Tab::Bar,
                Tab::Advanced,
                Tab::About,
            ];
            let dev_tabs = [Tab::Dev];
            let extra = if crate::dev_mode() { &dev_tabs[..] } else { &[] };
            for tab in tabs.into_iter().chain(extra.iter().copied()) {
                if tab == Tab::Pulse && !cfg.effects.music_pulse {
                    continue;
                }
                let (_, title, icon, _) = TABS.iter().find(|x| x.0 == tab).copied().unwrap_or(TABS[0]);
                let mut tb = Builder::new(v.x, v.y, v.w);
                self.build_tab(tab, &mut tb, r, env);
                let tab_matches = text_matches(title, &gq);
                let mut rows: Vec<Found> = Vec::new();
                for it in tb.items {
                    if let Item::Row { r: row, label, hint, ctl, id, disabled } = it {
                        let said = tab_matches
                            || text_matches(&label, &gq)
                            || text_matches(hint.as_deref().unwrap_or(""), &gq);
                        if let Some(ctl) = matching(ctl, said, &gq) {
                            rows.push((label, hint, ctl, id, disabled, row.h));
                        }
                    }
                }
                if !rows.is_empty() {
                    b.section(title, Some(icon));
                    b.card();
                    for (label, hint, ctl, id, disabled, h) in rows {
                        let h = match &ctl {
                            // Fewer chips than on the page, so measured again.
                            Ctl::Multi(chips) => pulse_page::group_height(&b, chips, env),
                            Ctl::Chips(..) | Ctl::Swatches(..) | Ctl::Icons(..) | Ctl::ColorPicker { .. } | Ctl::Stops(..) => h,
                            _ => ROW_H,
                        };
                        b.row_disabled_cow(h, label, hint, ctl, id, disabled.then_some("Disabled by system or current setting"));
                    }
                    b.end();
                }
            }
            let mut featured = Builder::new(v.x, v.y, v.w);
            self.featured_rows(&mut featured, env);
            let listed: Vec<Id> = b.items.iter().flat_map(row_ids).collect();
            let missed: Vec<Found> = featured
                .items
                .into_iter()
                .filter_map(|it| {
                    let fresh = !row_ids(&it).iter().any(|id| listed.contains(id));
                    let Item::Row { r: row, label, hint, ctl, id, disabled } = it else { return None };
                    let said = text_matches(&label, &gq) || text_matches(hint.as_deref().unwrap_or(""), &gq);
                    (fresh && said).then_some((label, hint, ctl, id, disabled, row.h))
                })
                .collect();
            if !missed.is_empty() {
                b.section("Featured", Some("star"));
                b.card();
                for (label, hint, ctl, id, disabled, _) in missed {
                    b.row_disabled_cow(ROW_H, label, hint, ctl, id, disabled.then_some("Disabled by system or current setting"));
                }
                b.end();
            }
            let widgets: Vec<Kind> = Kind::ALL
                .into_iter()
                .filter(|&k| {
                    text_matches(k.name(), &gq)
                        || text_matches(widget_desc(k), &gq)
                        || text_matches(k.group(), &gq)
                        || text_matches(k.id(), &gq)
                })
                .collect();
            if !widgets.is_empty() {
                b.section("Widgets", Some("grid_view"));
                let cols = gallery_cols(b.w);
                let ch = gallery_card_h(gallery_card_w(b.w, cols));
                for chunk in widgets.chunks(cols) {
                    b.items.push(Item::WidgetRow {
                        r: Rect::new(b.x, b.y, b.w, ch),
                        cols,
                        cards: chunk.to_vec(),
                    });
                    b.y += ch + CARD_GAP;
                }
                b.y -= CARD_GAP;
            }
            if b.items.is_empty() {
                b.block(120.0, |r| Item::Empty { r });
            }
            b.y += 8.0;
            return b;
        }
        self.build_tab(self.tab, &mut b, r, env);
        b.y += 8.0;
        b
    }

    /// The extras that are easy to miss among the other tabs, gathered where the window opens.
    fn featured_rows(&self, b: &mut Builder, env: &Env) {
        let cfg = env.cfg;
        let glass_reason = glass_disabled_reason(cfg.style, self.win_transparent);
        let motion_reason = motion_disabled_reason(self.win_motion);
        b.section("Featured", Some("star"));
        b.card();
        let live_mode = if cfg.renderer == Renderer::Gpu { cfg.effective_live_mode() } else { LiveMode::Off };
        b.row_disabled(ROW_H, "Live glass", Some("The glass shows what is really behind it, moving windows too"), Ctl::IconSeg(vec![("visibility_off", "Off"), ("contrast", "Auto"), ("visibility", "Always")], pos(&LIVE_MODES, &live_mode)), Some(Id::LiveMode), glass_reason);
        if (cfg.renderer == Renderer::Cpu) != crate::render::running_on_cpu() {
            b.row(ROW_H, "Restart to apply", Some("Live glass requires the GPU renderer"), Ctl::Button { label: "Restart", icon: "restart_alt", danger: false }, Some(Id::Restart));
        }
        b.row(ROW_H, "Glass settings", Some("Tint, gradient colors, blur and the rest of the glass"), Ctl::Button { label: "Open", icon: "tune", danger: false }, Some(Id::FeaturedGlass));
        b.row(ROW_H, "Animated gradient", Some("Colors that slowly flow across the dock and popups"), Ctl::Toggle(cfg.glass.gradient_animated), Some(Id::GlassGradAnim));
        b.row(ROW_H, "Colors from the playing song", Some("The dock takes its colors from the cover art while music plays"), Ctl::Toggle(cfg.glass.gradient_from_music), Some(Id::GlassGradSong));
        if let Some(i) = EFFECT_ROWS.iter().position(|r| r.section == MUSIC) {
            let mut effects = cfg.effects;
            let on = *(EFFECT_ROWS[i].field)(&mut effects);
            b.row_disabled(ROW_H, "Music pulse", Some("The dock lights up in time with what you hear"), Ctl::Toggle(on), Some(Id::Effect(i)), motion_reason);
            if on && motion_reason.is_none() {
                b.row(ROW_H, "Music pulse look", Some("Presets, color, blur, motion and where it shows"), Ctl::Button { label: "Customize", icon: "tune", danger: false }, Some(Id::PulseOpen));
            }
        }
        b.row(ROW_H, "Minimal dock", Some("A thin line until you point at it. Windows use the full screen"), Ctl::Toggle(cfg.minimal), Some(Id::Minimal));
        b.row(ROW_H, "Custom Start icon", Some("Pick another icon, or use your own picture or GIF"), Ctl::Button { label: "Choose", icon: "tune", danger: false }, Some(Id::FeaturedStartIcon));
        b.row(ROW_H, "App badges and progress", Some("Show unread counts and progress bars on app icons"), Ctl::Toggle(cfg.app_badges), Some(Id::AppBadges));
        b.row(ROW_H, "Desktop peek on hover", Some("Hover Show desktop to peek at the desktop"), Ctl::Toggle(cfg.desktop_peek), Some(Id::DesktopPeek));
        b.row(ROW_H, "Focus mode", Some("Hide distractions and tint glass during Pomodoro focus"), Ctl::Toggle(cfg.focus_mode), Some(Id::FocusMode));
        b.end();
    }

    fn searching(&self) -> bool {
        !self.global_query.text.trim().is_empty()
    }

    /// The row that unfolds a section's fine-tuning; true when its rows are to be laid out.
    /// A search looks through them all.
    fn fine_tuning(&self, b: &mut Builder, more: More, about: &'static str) -> bool {
        if self.searching() {
            return true;
        }
        let open = self.expanded.contains(&more);
        b.row(ROW_H, "Show fine-tuning", Some(about), Ctl::Toggle(open), Some(Id::More(more)));
        open
    }

    fn build_tab(&self, tab: Tab, b: &mut Builder, _r: Rect, env: &Env) {
        let cfg = env.cfg;
        // Rows under a switch that is off are left out, except from a search.
        let searching = self.searching();
        // Where a slider's knob sits for the value `v`.
        let frac = |id: Id, v: f32| range(id).map_or(0.0, |range| range.frac(v));
        let glass_reason = glass_disabled_reason(cfg.style, self.win_transparent);
        let motion_reason = motion_disabled_reason(self.win_motion);
        match tab {
            Tab::General => {
                // Copies of settings that live elsewhere, so a search lists only the originals.
                if self.global_query.text.trim().is_empty() {
                    self.featured_rows(b, env);
                }
                b.section("Startup", Some("power_settings_new"));
                b.card();
                b.row(ROW_H, "Start with Windows", Some("Open SuiDock when you sign in"), Ctl::Toggle(self.startup), Some(Id::Startup));
                b.end();
                b.section("Alerts", Some("notifications_active"));
                b.card();
                {
                    use crate::alerts::{AlertSound::*, OverFullscreen};
                    b.row(ROW_H, "Sound", Some("Played when a timer ends or a reminder is due"), Ctl::Seg(vec!["None", "Windows", "Chime", "Alarm"], pos(&[None, System, Chime, Alarm], &cfg.alerts.sound)), Some(Id::AlertSound));
                    b.row(ROW_H, "During fullscreen apps", Some("Sound only: the card waits until you leave the app"), Ctl::Seg(vec!["Sound only", "Show", "Wait"], pos(&[OverFullscreen::SoundOnly, OverFullscreen::Show, OverFullscreen::Wait], &cfg.alerts.over_fullscreen)), Some(Id::AlertFullscreen));
                }
                b.end();
                b.section("Background tracking (offline)", Some("history"));
                b.card();
                b.row(ROW_H, "Count screen time & timeline in background", Some("Track app usage & day timeline while SuiDock runs, even off-dock or fullscreen. Fully offline on this PC"), Ctl::Toggle(cfg.background_screen_time), Some(Id::BgScreenTime));
                b.row(ROW_H, "Capture clipboard in background", Some("Record clipboard history while SuiDock runs, even off-dock. Fully offline on this PC"), Ctl::Toggle(cfg.background_clipboard), Some(Id::BgClipboard));
                b.end();
                b.section("Settings file", Some("description"));
                b.card();
                b.actions("Export or import", Some("Export settings to a file, or import settings from one"), vec![action("Export...", "download", Id::Export), action("Import...", "folder_open", Id::Import)]);
                b.end();
                b.section("SuiDock", Some("power_settings_new"));
                b.card();
                b.actions("Restart or quit", Some("Quitting brings the Windows taskbar back"), vec![action("Restart", "restart_alt", Id::Restart), action("Quit", "logout", Id::Quit).danger()]);
                b.end();
            }
            Tab::Widgets => {
                let list = self.filtered_widgets(cfg);
                if list.is_empty() {
                    b.block(120.0, |r| Item::Empty { r });
                } else {
                    let cols = gallery_cols(b.w);
                    let ch = gallery_card_h(gallery_card_w(b.w, cols));
                    for chunk in list.chunks(cols) {
                        b.items.push(Item::WidgetRow {
                            r: Rect::new(b.x, b.y, b.w, ch),
                            cols,
                            cards: chunk.to_vec(),
                        });
                        b.y += ch + CARD_GAP;
                    }
                    b.y -= CARD_GAP;
                }
            }
            Tab::Appearance => {
                b.section("Style", Some("window"));
                b.block(96.0, |r| Item::Styles { r, sel: STYLES.iter().position(|s| s.0 == cfg.style) });
                b.section("Theme & color", Some("palette"));
                b.card();
                b.row(ROW_H, "Customize & panels theme", Some("Dark or light mode for this window, menus and popovers"), Ctl::IconSeg(vec![("brightness_6", "System"), ("dark_mode", "Dark"), ("light_mode", "Light")], pos(&THEMES, &cfg.theme)), Some(Id::Theme));
                let accent = match cfg.accent.as_str() {
                    "" => Some(0),
                    "system" => Some(1),
                    _ => None,
                };
                b.row(ROW_H, "Accent color", None, Ctl::Seg(vec!["Sui Blue", "Windows"], accent), Some(Id::Accent));
                b.end();
                b.section("Dock text", Some("description"));
                b.card();
                let mode_sel = match cfg.dock_text_color.as_str() {
                    "" => pos(&CONTRASTS, &cfg.adaptive_contrast),
                    "accent" => Some(CONTRASTS.len()),
                    _ => None,
                };
                b.row(ROW_H, "Text color", Some("Text and icons on the dock, and their contrast. Auto adapts to what is behind each widget"), Ctl::IconSeg(vec![("contrast", "Auto"), ("light_mode", "Light"), ("dark_mode", "Dark"), ("palette", "Accent")], mode_sel), Some(Id::DockTextMode));
                let text_swatches = [0xffffff, 0x14161a, 0x3ba7ff, 0xbae6fd, 0xfde68a, 0xa7f3d0, 0xfecdd3, 0xd8b4fe];
                let ts_sel = text_swatches.iter().position(|&h| cfg.dock_text_color.eq_ignore_ascii_case(&format!("#{h:06x}")));
                b.row(68.0, "Custom text color", None, Ctl::Swatches(text_swatches.iter().map(|&h| C::rgb(h)).collect(), ts_sel), Some(Id::DockTextSwatch));
                if self.color_picker == Some(ColorTarget::DockText) {
                    let (h, s, v) = self.picker_hsv
                        .filter(|p| p.0 == ColorTarget::DockText)
                        .map(|p| (p.1, p.2, p.3))
                        .unwrap_or_else(|| crate::dock::pulse::color::to_hsv(ColorTarget::DockText.read(cfg)));
                    let preview = crate::dock::pulse::color::from_hsv(h, s, v);
                    b.row(156.0, "", None, Ctl::ColorPicker { h, s, v, hex: pulse_page::hex_of(preview) }, Some(Id::PickerSv(ColorTarget::DockText)));
                }
                b.row(ROW_H, "Text drop shadow", Some("Lightweight shadow behind dock text for legibility over bright glass"), Ctl::Toggle(cfg.text_shadow.enabled), Some(Id::TextShadowEnabled));
                let ts_reason = (!cfg.text_shadow.enabled).then_some("Turn on 'Text drop shadow' first");
                if cfg.text_shadow.enabled || searching {
                    b.row_disabled(ROW_H, "Shadow on icons", Some("Also apply the drop shadow to dock widget icons"), Ctl::Toggle(cfg.text_shadow.icons), Some(Id::TextShadowIcons), ts_reason);
                    b.row_disabled(ROW_H, "Shadow opacity", None, Ctl::Slider { value: frac(Id::TextShadowOpacity, cfg.text_shadow.opacity), readout: format!("{}%", (cfg.text_shadow.opacity * 100.0).round() as i32) }, Some(Id::TextShadowOpacity), ts_reason);
                    let shadow_swatches = [0x000000, 0x0f172a, 0x1e293b, 0x3ba7ff, 0xffffff, 0xfde68a, 0xa7f3d0, 0xfecdd3];
                    let ss_sel = if cfg.text_shadow.color.is_empty() {
                        Some(0)
                    } else {
                        shadow_swatches.iter().position(|&h| cfg.text_shadow.color.eq_ignore_ascii_case(&format!("#{h:06x}")))
                    };
                    b.row_disabled(68.0, "Shadow color", None, Ctl::Swatches(shadow_swatches.iter().map(|&h| C::rgb(h)).collect(), ss_sel), Some(Id::TextShadowSwatch), ts_reason);
                    if cfg.text_shadow.enabled && self.color_picker == Some(ColorTarget::TextShadow) {
                        let (h, s, v) = self.picker_hsv
                            .filter(|p| p.0 == ColorTarget::TextShadow)
                            .map(|p| (p.1, p.2, p.3))
                            .unwrap_or_else(|| crate::dock::pulse::color::to_hsv(ColorTarget::TextShadow.read(cfg)));
                        let preview = crate::dock::pulse::color::from_hsv(h, s, v);
                        b.row(156.0, "", None, Ctl::ColorPicker { h, s, v, hex: pulse_page::hex_of(preview) }, Some(Id::PickerSv(ColorTarget::TextShadow)));
                    }
                    if self.fine_tuning(b, More::TextShadow, "Where the shadow falls and how soft it is") {
                        b.row_disabled(ROW_H, "Shadow X offset", None, Ctl::Slider { value: frac(Id::TextShadowX, cfg.text_shadow.offset_x), readout: format!("{:+.1} px", cfg.text_shadow.offset_x) }, Some(Id::TextShadowX), ts_reason);
                        b.row_disabled(ROW_H, "Shadow Y offset", None, Ctl::Slider { value: frac(Id::TextShadowY, cfg.text_shadow.offset_y), readout: format!("{:+.1} px", cfg.text_shadow.offset_y) }, Some(Id::TextShadowY), ts_reason);
                        b.row_disabled(ROW_H, "Shadow softness", Some("0 px uses a single fast pass"), Ctl::Slider { value: frac(Id::TextShadowSoftness, cfg.text_shadow.softness), readout: format!("{:.1} px", cfg.text_shadow.softness) }, Some(Id::TextShadowSoftness), ts_reason);
                    }
                }
                b.end();
            }
            Tab::Effects => {
                if !self.win_motion {
                    b.banner("pause_circle", "Windows animation effects are off — motion animations are paused.", None);
                }
                b.section("Hover", Some("bolt"));
                b.card();
                let fx = cfg.effective_hover_fx();
                let combo_sel = fx.preset_match();
                b.row_disabled(
                    ROW_H,
                    "Hover combo",
                    Some("Pick a preset combination or mix your own below"),
                    Ctl::IconSeg(
                        vec![
                            ("visibility_off", "Off"),
                            ("vertical_align_top", "Pop & Bounce"),
                            ("bolt", "Pop & Tilt"),
                            ("swap_horiz", "Wave & Tilt"),
                            ("star", "Jelly Pop"),
                        ],
                        combo_sel,
                    ),
                    Some(Id::HoverFx),
                    motion_reason,
                );
                let flag_rows: [(u8, &str, &str, bool); 8] = [
                    (0, "Magnify", "Swell icons smoothly under the pointer and spread neighbors", fx.magnify),
                    (1, "Pop out", "Let hovered icons rise beyond the dock capsule", fx.pop_out),
                    (2, "Wave", "Lift the hovered icon and its neighbors in a smooth arch", fx.wave),
                    (3, "Lift", "Raise the hovered icon with a soft drop shadow", fx.lift),
                    (4, "Tilt", "Lean the icon gently toward the pointer", fx.tilt),
                    (5, "Jelly", "Playful squash-and-stretch wobble on hover", fx.jelly),
                    (6, "Bounce", "Crisp spring hop when entering an icon", fx.bounce),
                    (7, "Float", "Gentle levitation while resting on an icon", fx.float_bob),
                ];
                let hover_chips: Vec<Chip> = flag_rows
                    .into_iter()
                    .map(|(fi, label, about, on)| {
                        let row_reason = if fi == 0 { None } else { motion_reason };
                        chip(label, about, on, Id::HoverFlag(fi)).off_if(row_reason)
                    })
                    .collect();
                b.group(env, "Mix & match", "Point at a button to see what each animation does", hover_chips);
                if fx.any() {
                    let hover_fx = cfg.effective_hover();
                    let hp = hover_preset_match(hover_fx, &cfg.hover);
                    b.row_disabled(ROW_H, "Feel", Some("Quick feel for the active hover effects"), Ctl::Seg(vec!["Subtle", "Balanced", "Playful"], hp), Some(Id::HoverPreset), motion_reason);
                    let ho = cfg.hover;
                    if fx.magnify {
                        b.row_disabled(ROW_H, "Magnification", Some("Peak icon scale under the pointer"), Ctl::Slider { value: frac(Id::HoverMagScale, ho.mag_scale), readout: format!("{}%", (ho.mag_scale * 100.0).round() as i32) }, Some(Id::HoverMagScale), None);
                        b.row_disabled(ROW_H, "Neighbour spread", Some("How many adjacent icons swell along"), Ctl::Slider { value: frac(Id::HoverMagSpread, ho.mag_spread), readout: format!("{:.1}", ho.mag_spread) }, Some(Id::HoverMagSpread), None);
                    }
                    if fx.lift {
                        b.row_disabled(ROW_H, "Lift height", Some("How far the icon rises on hover"), Ctl::Slider { value: frac(Id::HoverLiftRise, ho.lift_rise), readout: format!("{:.1} px", ho.lift_rise) }, Some(Id::HoverLiftRise), motion_reason);
                        b.row_disabled(ROW_H, "Shadow strength", Some("Soft shadow beneath the lifted icon"), Ctl::Slider { value: frac(Id::HoverLiftShadow, ho.lift_shadow), readout: format!("{}%", (ho.lift_shadow * 100.0).round() as i32) }, Some(Id::HoverLiftShadow), motion_reason);
                    }
                    if fx.wave {
                        b.row_disabled(ROW_H, "Wave height", Some("Peak lift at the pointer"), Ctl::Slider { value: frac(Id::HoverWaveRise, ho.wave_rise), readout: format!("{:.1} px", ho.wave_rise) }, Some(Id::HoverWaveRise), motion_reason);
                        if !fx.magnify {
                            b.row_disabled(ROW_H, "Neighbour spread", Some("How wide the wave carries across icons"), Ctl::Slider { value: frac(Id::HoverMagSpread, ho.mag_spread), readout: format!("{:.1}", ho.mag_spread) }, Some(Id::HoverMagSpread), motion_reason);
                        }
                    }
                    if fx.jelly {
                        b.row_disabled(ROW_H, "Squash strength", Some("How much the icon stretches and wobbles"), Ctl::Slider { value: frac(Id::HoverJellyAmp, ho.jelly_amp), readout: format!("{}%", (ho.jelly_amp * 100.0).round() as i32) }, Some(Id::HoverJellyAmp), motion_reason);
                    }
                    if fx.tilt {
                        b.row_disabled(ROW_H, "Tilt angle", Some("Maximum lean angle at the icon edges"), Ctl::Slider { value: frac(Id::HoverTiltDeg, ho.tilt_deg), readout: format!("{}°", ho.tilt_deg.round() as i32) }, Some(Id::HoverTiltDeg), motion_reason);
                    }
                    if fx.bounce {
                        b.row_disabled(ROW_H, "Bounce height", Some("Peak hop height when entering an icon"), Ctl::Slider { value: frac(Id::HoverBounceHeight, ho.bounce_height), readout: format!("{:.1} px", ho.bounce_height) }, Some(Id::HoverBounceHeight), motion_reason);
                    }
                    if fx.float_bob {
                        b.row_disabled(ROW_H, "Float range", Some("Gentle vertical bobbing distance"), Ctl::Slider { value: frac(Id::HoverFloatAmp, ho.float_amp), readout: format!("{:.1} px", ho.float_amp) }, Some(Id::HoverFloatAmp), motion_reason);
                    }
                    if fx.magnify || fx.lift || fx.wave || fx.tilt {
                        b.row_disabled(ROW_H, "Spring speed", Some("Lower is snappier; higher is softer"), Ctl::Slider { value: frac(Id::HoverResponse, ho.response), readout: format!("{} ms", (ho.response * 1000.0).round() as i32) }, Some(Id::HoverResponse), if fx.magnify { None } else { motion_reason });
                    }
                }
                b.end();
                let g = theme::resolve_glass(cfg.style, env.t.dark, Some(env.t.accent), &cfg.glass);
                let mut effects = cfg.effects;
                let reason = |name: &str| match name {
                    "Spotlight" => None,
                    "Liquid press" => motion_reason.or(glass_reason),
                    "Droplet split and merge" => motion_reason
                        .or_else(|| cfg.minimal.then_some("Not used in Minimal dock mode"))
                        .or_else(|| (!g.capsules).then_some("Requires separate zone capsules")),
                    "Prism hover" | "Accent bleed" => glass_reason,
                    _ => motion_reason,
                };
                b.section(MUSIC, Some("graphic_eq"));
                b.card();
                for (i, row) in EFFECT_ROWS.iter().enumerate().filter(|(_, r)| r.section == MUSIC) {
                    let on = *(row.field)(&mut effects);
                    b.row_disabled(ROW_H, row.name, Some(row.about), Ctl::Toggle(on), Some(Id::Effect(i)), reason(row.name));
                    if on && reason(row.name).is_none() {
                        b.row(ROW_H, "Look, colors and more", Some("Presets, color, blur, motion and where it shows"), Ctl::Button { label: "Customize", icon: "tune", danger: false }, Some(Id::PulseOpen));
                    }
                }
                b.end();
                b.section("Motion and glass", Some("bolt"));
                b.card();
                for section in ["Under the pointer", "When things happen", "Glass"] {
                    let chips = EFFECT_ROWS
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| r.section == section)
                        .map(|(i, row)| chip(row.name, row.about, *(row.field)(&mut effects), Id::Effect(i)).off_if(reason(row.name)))
                        .collect();
                    b.group(env, section, "Point at a switch to see what it does", chips);
                }
                b.end();
            }
            Tab::Pulse => pulse_page::rows(b, &self.pulse, self.color_picker, self.picker_hsv, env, |b| {
                let choices = output_choices(&self.outputs, &cfg.pulse_output);
                let value = choices.iter().find(|c| c.on).map(|c| c.label.clone()).unwrap_or_default();
                let missing = !cfg.pulse_output.is_empty() && !self.outputs.iter().any(|d| d.id == cfg.pulse_output);
                let hint = if missing { "Not connected: following the Windows default" } else { "The audio output it follows" };
                b.row(ROW_H, "Listen to", Some(hint), Ctl::Dropdown { value, open: self.output_menu }, Some(Id::PulseOutputMenu));
            }),
            Tab::Glass => {
                let g = theme::resolve_glass(cfg.style, env.t.dark, Some(env.t.accent), &cfg.glass);
                if !is_glass_style(cfg.style) {
                    b.banner("palette", "Solid style active — switch to a glass style to customize optics.", Some(("Switch to Liquid Glass", Id::SwitchToGlass)));
                } else if !self.win_transparent {
                    b.banner("contrast", "Windows transparency effects are off — glass renders as a solid surface.", None);
                }

                b.section("Live glass", Some("desktop_windows"));
                b.card();
                let live_mode = if cfg.renderer == Renderer::Gpu { cfg.effective_live_mode() } else { LiveMode::Off };
                b.row_disabled(
                    ROW_H,
                    "Live capture",
                    Some("Auto captures when the dock reserves no space, and over panels"),
                    Ctl::Seg(vec!["Off", "Auto", "Always"], pos(&LIVE_MODES, &live_mode)),
                    Some(Id::LiveMode),
                    glass_reason,
                );
                if live_mode != LiveMode::Off || searching {
                    let fps_sel = LIVE_FPS.iter().position(|&f| f == cfg.live_fps);
                    b.row_disabled(
                        ROW_H,
                        "Capture rate",
                        Some("Battery mode caps capture at 30 fps"),
                        Ctl::Seg(vec!["15 fps", "30 fps", "60 fps"], fps_sel),
                        Some(Id::LiveFps),
                        glass_reason.or_else(|| (live_mode == LiveMode::Off).then_some("Turn on Live capture first")),
                    );
                }
                b.row_disabled(ROW_H, "Glass on panels", Some("Glass for popup panels and right-click menus"), Ctl::Toggle(cfg.panel_glass), Some(Id::PanelGlass), glass_reason);
                if cfg.panel_glass || searching {
                    let panel_reason = glass_reason.or_else(|| (!cfg.panel_glass).then_some("Turn on Glass on panels first"));
                    b.row_disabled(
                        ROW_H,
                        "Live glass on panels",
                        Some("Panels and menus show what moves behind them"),
                        Ctl::Toggle(cfg.panel_live && live_mode != LiveMode::Off),
                        Some(Id::PanelLive),
                        panel_reason.or_else(|| (live_mode == LiveMode::Off).then_some("Turn on Live capture first")),
                    );
                    b.row_disabled(ROW_H, "Panel blur / frost", Some("How blurred what is behind panels and menus looks"), Ctl::Slider { value: frac(Id::PanelFrost, cfg.panel_frost), readout: format!("{:.1}", cfg.panel_frost) }, Some(Id::PanelFrost), panel_reason);
                }
                if (cfg.renderer == Renderer::Cpu) != crate::render::running_on_cpu() {
                    b.row(ROW_H, "Restart to apply", Some("Live glass requires the GPU renderer"), Ctl::Button { label: "Restart", icon: "restart_alt", danger: false }, Some(Id::Restart));
                }
                b.end();

                b.section("Presets", Some("tune"));
                b.card();
                let preset_sel = cfg.glass_preset.and_then(|p| pos(&GLASS_PRESETS, &p));
                b.row_disabled(ROW_H, "Optical presets", Some("Quick starting points; editing any slider switches to Custom"), Ctl::Seg(vec!["Clear", "Frost", "Prism", "Smoked", "Custom"], preset_sel), Some(Id::GlassPreset), glass_reason);
                b.row_disabled(
                    ROW_H,
                    "Reset glass",
                    Some("Restore all glass sliders to the active style's defaults"),
                    Ctl::Button { label: "Reset to style", icon: "restart_alt", danger: false },
                    Some(Id::GlassReset),
                    glass_is_default(cfg).then_some("Already using default glass settings"),
                );
                b.end();

                b.section("Tint & gradient", Some("palette"));
                b.card();
                let preset_idx = theme::GRADIENT_PRESETS.iter().position(|p| {
                    let eq = |a: Option<&str>, b: &str| match (a, b) {
                        (None | Some(""), "") => true,
                        (Some(x), y) if !y.is_empty() => x.eq_ignore_ascii_case(y),
                        _ => false,
                    };
                    eq(cfg.glass.tint_color.as_deref(), p.colors[0])
                        && eq(cfg.glass.tint_color2.as_deref(), p.colors[1])
                        && eq(cfg.glass.tint_color3.as_deref(), p.colors[2])
                        && eq(cfg.glass.tint_color4.as_deref(), p.colors[3])
                });
                let names: Vec<String> = theme::GRADIENT_PRESETS.iter().map(|p| p.name.to_string()).collect();
                pulse_page::chips(b, env, "Color presets", Some("Ready-made colors; several of them move"), names, preset_idx, Id::GlassGradientPreset);
                b.row(ROW_H, "Animated gradient", Some("Smooth flowing wave motion across the dock colors"), Ctl::Toggle(cfg.glass.gradient_animated), Some(Id::GlassGradAnim));
                b.row(ROW_H, "Colors from the playing song", Some("While music plays, the gradient takes its colors from the cover art"), Ctl::Toggle(cfg.glass.gradient_from_music), Some(Id::GlassGradSong));
                let grad_speed = cfg.glass.gradient_speed.unwrap_or(1.0);
                let anim_reason = (!cfg.glass.gradient_animated).then_some("Turn on Animated gradient first");
                if cfg.glass.gradient_animated || searching {
                    b.row_disabled(ROW_H, "Animation speed", None, Ctl::Slider { value: frac(Id::GlassGradSpeed, grad_speed), readout: format!("{:.1}x", grad_speed) }, Some(Id::GlassGradSpeed), anim_reason);
                }

                #[allow(clippy::type_complexity)]
                let stops: [(&str, &str, Option<&str>, Id, Id, ColorTarget, &str); 4] = [
                    ("Primary tint", "Auto", cfg.glass.tint_color.as_deref(), Id::GlassTintColor, Id::GlassTintSwatch, ColorTarget::GlassTint, "Primary tint color"),
                    ("Gradient color 2", "Off", cfg.glass.tint_color2.as_deref(), Id::GlassTintColor2, Id::GlassTint2Swatch, ColorTarget::GlassTint2, "Gradient color 2 swatch"),
                    ("Gradient color 3", "Off", cfg.glass.tint_color3.as_deref(), Id::GlassTintColor3, Id::GlassTint3Swatch, ColorTarget::GlassTint3, "Gradient color 3 swatch"),
                    ("Gradient color 4", "Off", cfg.glass.tint_color4.as_deref(), Id::GlassTintColor4, Id::GlassTint4Swatch, ColorTarget::GlassTint4, "Gradient color 4 swatch"),
                ];
                let slot = self.grad_slot.min(stops.len() - 1);
                let colors = stops
                    .iter()
                    .map(|s| match s.2.unwrap_or("") {
                        "" => None,
                        "dark" => Some(C::rgb(0x101114)),
                        "light" => Some(C::rgb(0xffffff)),
                        "accent" => Some(env.t.accent),
                        hex => theme::parse_hex(hex),
                    })
                    .collect();
                // A search lists all four editors, so it has no use for the picker.
                if !searching {
                    b.row(pulse_page::stops_row_height(), "Gradient colors", Some("Pick a color to change it, from the first to the fourth"), Ctl::Stops(colors, slot), Some(Id::GlassStops));
                }
                // One editor for the picked color; a search lists all four.
                for (_, (label, off_lbl, val, seg_id, sw_id, target, sw_label)) in stops.into_iter().enumerate().filter(|(i, _)| searching || *i == slot) {
                    let seg_sel = match val {
                        None | Some("") => Some(0),
                        Some("dark") => Some(1),
                        Some("light") => Some(2),
                        Some("accent") => Some(3),
                        _ => None,
                    };
                    b.row(ROW_H, label, searching.then_some("One of the gradient colors"), Ctl::Seg(vec![off_lbl, "Dark", "Light", "Accent"], seg_sel), Some(seg_id));
                    let sw_sel = TINT_SWATCHES.iter().position(|&h| val.is_some_and(|s| s.eq_ignore_ascii_case(&format!("#{h:06x}"))));
                    b.row(68.0, sw_label, None, Ctl::Swatches(TINT_SWATCHES.iter().map(|&h| C::rgb(h)).collect(), sw_sel), Some(sw_id));
                    if self.color_picker == Some(target) {
                        let (h, s, v) = self.picker_hsv
                            .filter(|p| p.0 == target)
                            .map(|p| (p.1, p.2, p.3))
                            .unwrap_or_else(|| crate::dock::pulse::color::to_hsv(target.read(cfg)));
                        let preview = crate::dock::pulse::color::from_hsv(h, s, v);
                        b.row(156.0, "", None, Ctl::ColorPicker { h, s, v, hex: pulse_page::hex_of(preview) }, Some(Id::PickerSv(target)));
                    }
                }
                let grad_disabled = cfg.glass.tint_color2.as_deref().unwrap_or("").is_empty().then_some("Pick a Gradient color 2 first");
                b.row_disabled(ROW_H, "Tint opacity", Some("How much tint blends over the backdrop"), Ctl::Slider { value: frac(Id::GlassTintOpacity, g.tint.a), readout: format!("{}%", (g.tint.a * 100.0).round() as i32) }, Some(Id::GlassTintOpacity), glass_reason);
                if (grad_disabled.is_none() || searching) && self.fine_tuning(b, More::Gradient, "The gradient's angle and how tight its bands are") {
                    b.row_disabled(ROW_H, "Gradient angle", None, Ctl::Slider { value: frac(Id::GlassGradientAngle, g.grad_angle), readout: format!("{}°", g.grad_angle.round() as i32) }, Some(Id::GlassGradientAngle), grad_disabled);
                    b.row_disabled(ROW_H, "Gradient X spread", Some("Higher values tighten the bands across the dock"), Ctl::Slider { value: frac(Id::GlassGradScaleX, g.grad_scale[0]), readout: format!("{:.1}x", g.grad_scale[0]) }, Some(Id::GlassGradScaleX), grad_disabled);
                    b.row_disabled(ROW_H, "Gradient Y spread", Some("Higher values tighten the bands and ripples up and down"), Ctl::Slider { value: frac(Id::GlassGradScaleY, g.grad_scale[1]), readout: format!("{:.1}x", g.grad_scale[1]) }, Some(Id::GlassGradScaleY), grad_disabled);
                }
                b.end();

                b.section("Optics", Some("tune"));
                b.card();
                b.row_disabled(ROW_H, "Blur / Frost", Some("How blurred what is behind the glass looks"), Ctl::Slider { value: frac(Id::GlassFrost, g.frost), readout: format!("{:.1}", g.frost) }, Some(Id::GlassFrost), glass_reason);
                if self.fine_tuning(b, More::Optics, "Refraction, edges, light, shadow and grain") {
                    b.row_disabled(ROW_H, "Refractiveness (IOR)", Some("How strongly the glass bends light; 1.00 is flat"), Ctl::Slider { value: frac(Id::GlassIor, g.ior), readout: format!("{:.2}", g.ior) }, Some(Id::GlassIor), glass_reason);
                    b.row_disabled(ROW_H, "Dispersion", Some("Color fringes along the edge"), Ctl::Slider { value: frac(Id::GlassDispersion, g.dispersion), readout: format!("{:.3}", g.dispersion) }, Some(Id::GlassDispersion), glass_reason);
                    b.row_disabled(ROW_H, "Glass thickness", Some("How deep the glass looks"), Ctl::Slider { value: frac(Id::GlassThickness, g.thickness), readout: format!("{} px", g.thickness.round() as i32) }, Some(Id::GlassThickness), glass_reason);
                    b.row_disabled(ROW_H, "Bezel width", Some("Width of the curved edge"), Ctl::Slider { value: frac(Id::GlassBezel, g.bezel), readout: format!("{} px", g.bezel.round() as i32) }, Some(Id::GlassBezel), glass_reason);
                    b.row_disabled(ROW_H, "Rim highlight", Some("The bright outline along the edge"), Ctl::Slider { value: frac(Id::GlassRim, g.rim), readout: format!("{:.2}", g.rim) }, Some(Id::GlassRim), glass_reason);
                    b.row_disabled(ROW_H, "Light angle", Some("Where the light on the edge comes from"), Ctl::Slider { value: frac(Id::GlassLightAngle, cfg.light_angle), readout: format!("{}°", cfg.light_angle.round() as i32) }, Some(Id::GlassLightAngle), glass_reason);
                    b.row_disabled(ROW_H, "Fresnel reflection", Some("Gloss on the curved edge"), Ctl::Slider { value: frac(Id::GlassReflection, g.reflection), readout: format!("{:.2}", g.reflection) }, Some(Id::GlassReflection), glass_reason);
                    let lift = cfg.glass.hover_lift.unwrap_or(1.0);
                    b.row_disabled(ROW_H, "Hover swell", Some("How much capsules swell under the pointer"), Ctl::Slider { value: frac(Id::GlassHoverLift, lift), readout: format!("{:.2}x", lift) }, Some(Id::GlassHoverLift), motion_reason);
                    b.row_disabled(ROW_H, "Backdrop vibrancy", Some("Color strength of what shows through"), Ctl::Slider { value: frac(Id::GlassSaturation, g.saturation), readout: format!("{:.2}", g.saturation) }, Some(Id::GlassSaturation), glass_reason);
                    b.row(ROW_H, "Drop shadow", Some("Soft shadow beneath the capsules"), Ctl::Slider { value: frac(Id::GlassShadow, g.shadow), readout: format!("{}%", (g.shadow * 100.0).round() as i32) }, Some(Id::GlassShadow));
                    b.row_disabled(
                        ROW_H,
                        "Liquid merge",
                        Some("How far apart capsules start to flow together"),
                        Ctl::Slider { value: frac(Id::GlassSmoothK, g.smooth_k), readout: format!("{} px", g.smooth_k.round() as i32) },
                        Some(Id::GlassSmoothK),
                        (!g.capsules).then_some("Only applies when separate zone capsules are enabled"),
                    );
                    b.row_disabled(ROW_H, "Frosted grain", Some("A fine etched-glass texture"), Ctl::Slider { value: frac(Id::GlassGrain, g.grain), readout: format!("{:.3}", g.grain) }, Some(Id::GlassGrain), glass_reason);
                }
                b.end();
            }
            Tab::Dock => {
                b.section("Placement", Some("desktop_windows"));
                b.card();
                b.row(ROW_H, "Position", None, Ctl::IconSeg(vec![("vertical_align_bottom", "Bottom"), ("vertical_align_top", "Top")], pos(&EDGES, &cfg.edge)), Some(Id::Edge));
                let (hint, mode) = if cfg.minimal {
                    ("Minimal dock is on. Picking one here turns it off", None)
                } else {
                    ("Floating sits over windows and reserves no space", pos(&MODES, &cfg.mode))
                };
                b.row(ROW_H, "Behavior", Some(hint), Ctl::IconSeg(vec![("dock_to_bottom", "Reserve"), ("visibility_off", "Auto-hide"), ("filter_none", "Floating")], mode), Some(Id::Mode));
                b.row(ROW_H, "Open Start at the dock", Some("Start and Search open beside the dock's Start button"), Ctl::Toggle(cfg.start_at_dock), Some(Id::StartAtDock));
                b.row(ROW_H, "Drag edges to resize", Some("Drag left/right edges of capsules or bars; double-click an edge to reset"), Ctl::Toggle(cfg.drag_resize), Some(Id::DragResize));
                let resize_reason = (!cfg.drag_resize).then_some("Turn on 'Drag edges to resize' first");
                if cfg.drag_resize || searching {
                    b.row_disabled(ROW_H, "Sync drag resize across monitors", Some("On = resizing updates all monitors; Off = each monitor keeps its own sizes"), Ctl::Toggle(cfg.drag_resize_sync), Some(Id::DragResizeSync), resize_reason);
                }
                let g_bar = theme::resolve_glass(cfg.style, env.t.dark, Some(env.t.accent), &cfg.glass);
                let bw_reason = g_bar.capsules.then_some("Requires Capsule grouping set to Bar");
                let bw = cfg.bar_width.unwrap_or(0.0);
                b.row_disabled(ROW_H, "Bar width", Some("0 = Auto: the whole edge, or fit to content when floating. Or drag the bar's ends"), Ctl::Slider { value: frac(Id::BarWidth, bw), readout: if bw < 160.0 { "Auto".into() } else { format!("{} px", bw.round() as i32) } }, Some(Id::BarWidth), bw_reason);
                if let Some(note) = taskbar_mismatch(self.windows_edge, cfg.edge) {
                    b.row(ROW_H, "Match the Windows taskbar", Some(note), Ctl::Button { label: "Open settings", icon: "open_in_new", danger: false }, Some(Id::TaskbarSettings));
                }
                b.end();
                b.section("Shape & size", Some("window"));
                b.card();
                b.row(ROW_H, "Dock shape", Some("How the dock meets the screen edge"), Ctl::IconSeg(vec![("rounded_corner", "Inset"), ("crop_square", "Docked"), ("remove", "Flat")], pos(&SHAPES, &cfg.effective_shape())), Some(Id::Shape));
                let cap_sel = match cfg.glass.capsules {
                    None => Some(0),
                    Some(true) => Some(1),
                    Some(false) => Some(2),
                };
                b.row(ROW_H, "Capsule grouping", Some("Separate zone pills or one continuous bar"), Ctl::IconSeg(vec![("contrast", "Auto"), ("pill", "Separate"), ("web_asset", "Bar")], cap_sel), Some(Id::GlassCapsules));
                b.row(ROW_H, "Minimal dock", Some("A thin line until you point at it. Windows use the full screen"), Ctl::Toggle(cfg.minimal), Some(Id::Minimal));
                b.row(ROW_H, "Overlay windows", Some("Keep the full dock visible while apps ignore its reserved space and use the full screen"), Ctl::Toggle(cfg.overlap_windows), Some(Id::OverlapWindows));
                let size_sel = if cfg.custom_size.is_some() { Some(SIZES.len()) } else { pos(&SIZES, &cfg.size) };
                b.row(ROW_H, "Dock size", None, Ctl::IconSeg(vec![("minimize", "Small"), ("horizontal_rule", "Medium"), ("aspect_ratio", "Large"), ("tune", "Custom")], size_sel), Some(Id::Size));
                if cfg.custom_size.is_some() || searching {
                    let bar = cfg.bar_height();
                    b.row(ROW_H, "Custom size", Some("Fine-tune the dock height"), Ctl::Slider { value: frac(Id::CustomSize, bar), readout: format!("{} px", bar.round() as i32) }, Some(Id::CustomSize));
                }
                b.end();

                let g_caps = theme::resolve_glass(cfg.style, env.t.dark, Some(env.t.accent), &cfg.glass);
                let caps_reason = (!g_caps.capsules).then_some("Requires Capsule grouping set to Separate");
                let co = &cfg.capsules;
                b.section("Separate capsules", Some("swap_horiz"));
                b.card();
                b.row_disabled(ROW_H, "Custom capsule layout & scroll", Some("Override max width, horizontal scrolling, and spacing for separate zone pills"), Ctl::Toggle(co.custom_caps), Some(Id::CapsCustom), caps_reason);
                if co.custom_caps {
                    let c_min = co.min_center_width.unwrap_or(0.0);
                    let c_max = co.max_center_width.unwrap_or(0.0);
                    let s_min = co.min_side_width.unwrap_or(0.0);
                    let s_max = co.max_side_width.unwrap_or(0.0);
                    let gap_v = co.capsule_gap.unwrap_or(crate::dock::GAP);
                    let pad_v = co.capsule_pad.unwrap_or(crate::dock::PAD);
                    let wheel_sel = match co.wheel_priority {
                        crate::config::WheelMode::ScrollFirst => Some(0),
                        crate::config::WheelMode::AppCycleFirst => Some(1),
                    };
                    let scroll_reason = caps_reason.or_else(|| (!co.scroll_enabled).then_some("Enable horizontal scrolling first"));
                    b.row_disabled(ROW_H, "Horizontal wheel scroll", Some("Scroll overflowing capsules with the mouse wheel"), Ctl::Toggle(co.scroll_enabled), Some(Id::CapsScroll), caps_reason);
                    if co.scroll_enabled || searching {
                        let extra = |label: &'static str, about: &'static str, on: bool, id: Id| chip(label, about, on, id).off_if(scroll_reason);
                        b.group(env, "Scroll extras", "How overflowing capsules scroll", vec![
                            extra("Infinite loop", "Wrap from the last item back to the first", co.scroll_loop, Id::CapsLoop),
                            extra("Snap to icon", "Settle on the nearest icon after scrolling", co.scroll_snap, Id::CapsSnap),
                            extra("Edge arrows", "Edge scroll arrows on the clipped sides", co.scroll_edge_fade, Id::CapsEdgeFade),
                            extra("Scroll bar", "A thin bar along the edge of a scrolled capsule", co.scroll_indicator, Id::CapsIndicator),
                            extra("Edge auto-pan", "Pan while pointing near a clipped edge", co.scroll_edge_pan, Id::CapsEdgePan),
                            extra("Edge taper", "Carousel taper: icons shrink near clipped edges", co.carousel_taper, Id::CapsTaper),
                        ]);
                        b.row_disabled(ROW_H, "Wheel priority", Some("Shift+Wheel or tilt wheel always scrolls horizontally"), Ctl::Seg(vec!["Scroll first", "Cycle apps"], wheel_sel), Some(Id::CapsWheelPriority), scroll_reason);
                    }
                    b.group(env, "Capsules", "How the three capsules sit together", vec![
                        chip("Lock center", "Keep the Center capsule centered even when the sides differ", co.center_lock, Id::CapsCenterLock).off_if(caps_reason),
                        chip("Dim inactive", "Dim the other capsules while you point at one", co.dim_inactive, Id::CapsDimInactive).off_if(caps_reason),
                    ]);
                    let align_icons = || vec![("arrow_back", "Left"), ("center_focus_strong", "Center"), ("arrow_forward", "Right"), ("swap_horiz", "Dist.")];
                    b.row_disabled(ROW_H, "Left capsule align", Some("Where widgets anchor inside the Left capsule"), Ctl::IconSeg(align_icons(), Some(co.left_align.index())), Some(Id::CapsLeftAlign), caps_reason);
                    b.row_disabled(ROW_H, "Center capsule align", Some("Where apps and widgets anchor inside the Center capsule"), Ctl::IconSeg(align_icons(), Some(co.center_align.index())), Some(Id::CapsCenterAlign), caps_reason);
                    b.row_disabled(ROW_H, "Right capsule align", Some("Where widgets anchor inside the Right capsule"), Ctl::IconSeg(align_icons(), Some(co.right_align.index())), Some(Id::CapsRightAlign), caps_reason);
                    if self.fine_tuning(b, More::Capsules, "Widths, spacing and padding") {
                        b.row_disabled(ROW_H, "Center capsule min width", Some("0 = Auto (fit content); keeps a minimum pill width"), Ctl::Slider { value: frac(Id::CapsCenterMin, c_min), readout: if c_min < 80.0 { "Auto".into() } else { format!("{} px", c_min.round() as i32) } }, Some(Id::CapsCenterMin), caps_reason);
                        b.row_disabled(ROW_H, "Center capsule max width", Some("0 = Auto (fit screen); excess items scroll horizontally"), Ctl::Slider { value: frac(Id::CapsCenterMax, c_max), readout: if c_max < 200.0 { "Auto".into() } else { format!("{} px", c_max.round() as i32) } }, Some(Id::CapsCenterMax), caps_reason);
                        b.row_disabled(ROW_H, "Side capsules min width", Some("0 = Auto (fit content); applies to Left and Right pills"), Ctl::Slider { value: frac(Id::CapsSideMin, s_min), readout: if s_min < 60.0 { "Auto".into() } else { format!("{} px", s_min.round() as i32) } }, Some(Id::CapsSideMin), caps_reason);
                        b.row_disabled(ROW_H, "Side capsules max width", Some("0 = Auto (1/3 screen); applies to Left and Right pills"), Ctl::Slider { value: frac(Id::CapsSideMax, s_max), readout: if s_max < 100.0 { "Auto".into() } else { format!("{} px", s_max.round() as i32) } }, Some(Id::CapsSideMax), caps_reason);
                        b.row_disabled(ROW_H, "Capsule gap", Some("Space between Left, Center, and Right pills"), Ctl::Slider { value: frac(Id::CapsGap, gap_v), readout: format!("{} px", gap_v.round() as i32) }, Some(Id::CapsGap), caps_reason);
                        b.row_disabled(ROW_H, "Capsule inner padding", Some("Horizontal breathing room inside each capsule"), Ctl::Slider { value: frac(Id::CapsPad, pad_v), readout: format!("{} px", pad_v.round() as i32) }, Some(Id::CapsPad), caps_reason);
                    }
                }
                b.end();
                b.section("Monitors", Some("desktop_windows"));
                b.card();
                b.row(ROW_H, "Dock on every monitor", None, Ctl::Toggle(cfg.all_monitors), Some(Id::AllMonitors));
                let multi_reason = (!cfg.all_monitors).then_some("Turn on 'Dock on every monitor' first");
                let others = vec![
                    chip("Apps only", "Other monitors show apps only", cfg.secondary_minimal, Id::SecondaryMinimal).off_if(multi_reason),
                    chip("Own windows only", "Apps lists only the windows on that monitor", cfg.apps_per_monitor, Id::AppsPerMonitor).off_if(multi_reason),
                    chip("Main monitor pins only", "Other monitors show running apps without pinned icons", cfg.pinned_primary_only, Id::PinnedPrimaryOnly).off_if(multi_reason),
                ];
                b.group(env, "Other monitors", multi_reason.unwrap_or("What the docks on your other monitors show"), others);
                b.end();
                let monitors = {
                    let mut m = self.monitors.borrow_mut();
                    if m.is_empty() {
                        *m = crate::sys::monitor_descs();
                    }
                    m.clone()
                };
                let has_secondary = monitors.iter().any(|m| !m.primary);
                let show_primary_card = monitors.iter().find(|m| m.primary).is_some_and(|m| has_secondary || cfg.monitor_opts(&m.device).custom_settings);
                if !has_secondary && !show_primary_card {
                    b.y += 12.0;
                    b.card();
                    b.row(ROW_H, "Other monitors", Some("Connect another display to choose which docks or side docks appear on it"), Ctl::Detail("None detected".into()), None);
                    b.end();
                } else {
                    for (idx, m) in monitors.iter().enumerate() {
                        if m.primary && !show_primary_card {
                            continue;
                        }
                        b.y += 12.0;
                        b.card();
                        let mo = cfg.monitor_opts(&m.device);
                        let mon_reason = if m.primary { None } else { multi_reason };
                        if m.primary {
                            b.row(ROW_H, format!("{} (Main)", m.label()), Some("Primary display"), Ctl::Detail("Always shown".into()), None);
                        } else {
                            b.row_disabled(ROW_H, m.label(), Some("Show dock on this monitor"), Ctl::Toggle(mo.enabled), Some(Id::MonitorEnabled(idx)), multi_reason);
                        }
                        if m.primary || mo.enabled {
                            if !m.primary {
                                let parts = vec![
                                    chip("Left", "The Left side dock: its zone or capsule", mo.show_left, Id::MonitorLeft(idx)).off_if(multi_reason),
                                    chip("Center", "The Center zone or capsule", mo.show_center, Id::MonitorCenter(idx)).off_if(multi_reason),
                                    chip("Right", "The Right side dock: its zone or capsule", mo.show_right, Id::MonitorRight(idx)).off_if(multi_reason),
                                ];
                                b.group(env, "Show on this monitor", "Which parts of the dock appear here", parts);
                            }
                            b.row_disabled(
                                ROW_H,
                                "Custom settings on this monitor",
                                Some("Override position, behavior, shape, capsules, minimal, and overlay for this display"),
                                Ctl::Toggle(mo.custom_settings),
                                Some(Id::MonitorCustom(idx)),
                                mon_reason,
                            );
                            if mo.custom_settings {
                                let eff_edge = mo.edge.unwrap_or(cfg.edge);
                                let eff_minimal = mo.minimal.unwrap_or(cfg.minimal);
                                let eff_mode = mo.mode.unwrap_or(cfg.mode);
                                let eff_shape = mo.shape.unwrap_or_else(|| cfg.effective_shape());
                                let eff_caps = mo.capsules.unwrap_or(cfg.glass.capsules);
                                let eff_overlap = if eff_minimal { false } else { mo.overlap_windows.unwrap_or(cfg.overlap_windows) };
                                let eff_size = mo.size.unwrap_or(cfg.size);
                                let cap_sel = match eff_caps {
                                    None => Some(0),
                                    Some(true) => Some(1),
                                    Some(false) => Some(2),
                                };
                                let mode_sel = if eff_minimal { None } else { pos(&MODES, &eff_mode) };
                                b.row_disabled(ROW_H, "Position", None, Ctl::IconSeg(vec![("vertical_align_bottom", "Bottom"), ("vertical_align_top", "Top")], pos(&EDGES, &eff_edge)), Some(Id::MonitorEdge(idx)), mon_reason);
                                b.row_disabled(ROW_H, "Behavior", Some("Floating sits over windows and reserves no space"), Ctl::IconSeg(vec![("dock_to_bottom", "Reserve"), ("visibility_off", "Auto-hide"), ("filter_none", "Floating")], mode_sel), Some(Id::MonitorMode(idx)), mon_reason);
                                b.row_disabled(ROW_H, "Dock shape", None, Ctl::IconSeg(vec![("rounded_corner", "Inset"), ("crop_square", "Docked"), ("remove", "Flat")], pos(&SHAPES, &eff_shape)), Some(Id::MonitorShape(idx)), mon_reason);
                                b.row_disabled(ROW_H, "Capsule grouping", None, Ctl::IconSeg(vec![("contrast", "Auto"), ("pill", "Separate"), ("web_asset", "Bar")], cap_sel), Some(Id::MonitorCapsules(idx)), mon_reason);
                                b.row_disabled(ROW_H, "Minimal dock", Some("A thin line until you point at it. Windows use the full screen"), Ctl::Toggle(eff_minimal), Some(Id::MonitorMinimal(idx)), mon_reason);
                                b.row_disabled(ROW_H, "Overlay windows", Some("Keep the full dock visible while apps ignore its reserved space"), Ctl::Toggle(eff_overlap), Some(Id::MonitorOverlap(idx)), mon_reason);
                                b.row_disabled(ROW_H, "Dock size", None, Ctl::IconSeg(vec![("minimize", "Small"), ("horizontal_rule", "Medium"), ("aspect_ratio", "Large")], pos(&SIZES, &eff_size)), Some(Id::MonitorSize(idx)), mon_reason);
                            }
                        }
                        b.end();
                    }
                }
                b.section("Profiles", Some("star"));
                b.card();
                b.row(ROW_H, "Active profile", None, Ctl::Seg(vec!["Default", "Work", "Gaming", "Minimal"], pos(&PROFILES, &cfg.profile)), Some(Id::Profile));
                b.row(ROW_H, "Gaming on fullscreen", Some("Switch automatically while a fullscreen app runs"), Ctl::Toggle(cfg.auto_profile_fullscreen), Some(Id::AutoProfileFs));
                b.row(ROW_H, "Minimal on battery saver", Some("Switch automatically when Windows Battery Saver is on"), Ctl::Toggle(cfg.auto_profile_battery), Some(Id::AutoProfileBat));
                b.end();
                b.section("Custom docks", Some("grid_view"));
                b.card();
                b.row(ROW_H, "Create custom dock", Some("Add an inline dock beside your center dock (centered together by average)"), Ctl::Button { label: "New custom dock", icon: "add", danger: false }, Some(Id::CustomDockAdd));
                b.end();
                for (ci, cd) in cfg.custom_docks.iter().enumerate() {
                    b.y += 12.0;
                    b.card();
                    b.row(ROW_H, cd.name.clone(), Some("Enable or disable this inline custom dock"), Ctl::Toggle(cd.enabled), Some(Id::CustomDockEnabled(ci)));
                    if cd.enabled {
                        let widget_names: Vec<String> = cd.widgets.iter().filter_map(|id| Kind::from_id(id).map(|k| k.name().to_string())).collect();
                        let widget_summary = if widget_names.is_empty() {
                            "Empty — drag widgets here on screen".to_string()
                        } else {
                            format!("{}: {}", widget_names.len(), widget_names.join(", "))
                        };
                        b.row(ROW_H, "Widgets", Some("Drag widgets onto or off this pill directly on screen"), Ctl::Detail(widget_summary), None);
                        b.row(
                            ROW_H,
                            "Placement",
                            Some("Where this pill sits relative to the Left, Center, and Right docks"),
                            Ctl::IconSeg(
                                vec![
                                    ("chevron_left", "After Left"),
                                    ("arrow_back", "Left Center"),
                                    ("arrow_forward", "Right Center"),
                                    ("chevron_right", "Before Right"),
                                ],
                                Some(cd.placement.index()),
                            ),
                            Some(Id::CustomDockPlacement(ci)),
                        );
                        b.row(ROW_H, "Content align", Some("Where widgets anchor when this dock has extra width"), Ctl::IconSeg(vec![("arrow_back", "Left"), ("center_focus_strong", "Center"), ("arrow_forward", "Right"), ("swap_horiz", "Dist.")], Some(cd.align.index())), Some(Id::CustomDockAlign(ci)));
                        for (mi, m) in monitors.iter().enumerate() {
                            let reason = if m.primary {
                                None
                            } else {
                                multi_reason.or_else(|| (!cfg.monitor_opts(&m.device).enabled).then_some("The dock is off on this monitor"))
                            };
                            let label = if m.primary {
                                format!("Show on {} (Main)", m.label())
                            } else {
                                format!("Show on {}", m.label())
                            };
                            b.row_disabled(
                                ROW_H,
                                label,
                                Some("Toggle whether this custom dock appears on this monitor"),
                                Ctl::Toggle(cd.shown_on(&m.device, m.primary)),
                                Some(Id::CustomDockOn(ci, mi)),
                                reason,
                            );
                        }
                        let cw = cd.width.unwrap_or(0.0);
                        b.row(ROW_H, "Width", Some("0 = Auto; or drag the dock's left/right edges on screen"), Ctl::Slider { value: frac(Id::CustomDockWidth(ci), cw), readout: if cw < 80.0 { "Auto".into() } else { format!("{} px", cw.round() as i32) } }, Some(Id::CustomDockWidth(ci)));
                        if cd.width.is_none() {
                            let mw = cd.max_width.unwrap_or(0.0);
                            b.row(ROW_H, "Max width", Some("0 = No limit; caps auto-width before scrolling"), Ctl::Slider { value: frac(Id::CustomDockMaxWidth(ci), mw), readout: if mw < 80.0 { "No limit".into() } else { format!("{} px", mw.round() as i32) } }, Some(Id::CustomDockMaxWidth(ci)));
                        }
                        b.row(ROW_H, "Scroll on overflow", Some("Allow horizontal scrolling when widgets exceed width"), Ctl::Toggle(cd.scroll_on_overflow), Some(Id::CustomDockScroll(ci)));
                        let mut actions = vec![action("Duplicate", "content_copy", Id::CustomDockDuplicate(ci))];
                        if ci > 0 {
                            actions.push(action("Move up", "arrow_upward", Id::CustomDockMoveUp(ci)));
                        }
                        if ci + 1 < cfg.custom_docks.len() {
                            actions.push(action("Move down", "arrow_downward", Id::CustomDockMoveDown(ci)));
                        }
                        actions.push(action("Delete", "delete", Id::CustomDockDelete(ci)).danger());
                        b.actions("Manage dock", None, actions);
                    } else {
                        b.row(ROW_H, "Remove dock", None, Ctl::Button { label: "Delete", icon: "delete", danger: true }, Some(Id::CustomDockDelete(ci)));
                    }
                    b.end();
                }
            }
            Tab::Options => {
                let widgets = options_widgets(cfg);
                let picked = self.options_pick.filter(|k| widgets.contains(k)).or_else(|| widgets.first().copied());
                // A search looks through every widget's settings; the page shows one.
                if !searching {
                    b.card();
                    let names = widgets.iter().map(|k| k.name().to_string()).collect();
                    let sel = picked.and_then(|k| widgets.iter().position(|&w| w == k));
                    pulse_page::chips(b, env, "Widget", Some("Pick the one to set up"), names, sel, Id::OptionsPick);
                    b.end();
                }
                for k in widgets.into_iter().filter(|&k| searching || Some(k) == picked) {
                    b.section(k.name(), Some(widget_icon(k)));
                    b.card();
                    if widget_has_options(k) {
                        self.append_widget_settings(b, k, env);
                    } else {
                        self.append_widget_style(b, k, env);
                    }
                    b.end();
                }
            }
            Tab::Bar => bar_rows(b, env),
            Tab::Advanced => {
                b.section("Rendering & performance", Some("speed"));
                b.card();
                b.row(ROW_H, "Renderer", Some("Applies on restart. CPU uses the least memory; GPU enables live glass"), Ctl::IconSeg(vec![("memory", "CPU"), ("developer_board", "GPU")], pos(&RENDERERS, &cfg.renderer)), Some(Id::Renderer));
                if (cfg.renderer == Renderer::Cpu) != crate::render::running_on_cpu() {
                    b.row(ROW_H, "Restart to apply", Some("The new renderer starts with SuiDock"), Ctl::Button { label: "Restart", icon: "restart_alt", danger: false }, Some(Id::Restart));
                }
                b.row(ROW_H, "Rebuild graphics device", Some("Recreate Direct3D/Direct2D surfaces if glass or backdrop glitches"), Ctl::Button { label: "Rebuild", icon: "restart_alt", danger: false }, Some(Id::AdvRebuildGpu));
                b.end();
                b.section("Shell & protection", Some("desktop_windows"));
                b.card();
                b.row(ROW_H, "Crash protection", Some("If SuiDock stops unexpectedly, bring the taskbar back and start it again. Applies after a restart"), Ctl::Toggle(cfg.guard), Some(Id::Guard));
                b.actions("Windows taskbar", Some("Restore it without quitting SuiDock, or hide it again if Explorer brought it back"), vec![action("Restore", "open_in_new", Id::AdvRestoreTaskbar), action("Hide", "desktop_windows", Id::AdvHideTaskbar)]);
                b.end();
                b.section("Data & logs", Some("folder_open"));
                b.card();
                b.actions("Data and logs", Some("The data folder (%APPDATA%\\SuiDock) has your notes and backups; the log file is there too"), vec![action("Open folder", "folder_open", Id::AdvOpenDataDir), action("Open log", "description", Id::AdvOpenLogFile)]);
                let cached = crate::shell::folders::thumb_cache_len();
                b.row_dyn(ROW_H, "Clear thumbnail cache", Some(format!("Clear cached media thumbnails and icon bitmaps ({cached} cached)")), Ctl::Button { label: "Clear cache", icon: "delete_sweep", danger: false }, Some(Id::AdvClearThumbs));
                b.end();
                b.section("Reset", Some("restart_alt"));
                b.card();
                let armed = self.adv_reset_armed.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(4));
                let reset_label = if armed { "Click again to reset" } else { "Factory reset" };
                b.row(ROW_H, "Reset all settings to defaults", Some("Restore dock, appearance, glass, widget and Command Bar settings to factory defaults"), Ctl::Button { label: reset_label, icon: "delete_sweep", danger: true }, Some(Id::AdvFactoryReset));
                if crate::config::has_before_change() {
                    b.row(ROW_H, "Undo last reset or import", Some("Go back to the settings you had. Accounts and audio capture that are off now stay off"), Ctl::Button { label: "Undo", icon: "undo", danger: false }, Some(Id::SettingsUndo));
                }
                b.end();
                b.section("Diagnostics", Some("monitor_heart"));
                b.card();
                let diag = self.diag.borrow();
                if diag.is_empty() {
                    b.row(40.0, "Reading...", None, Ctl::Detail(String::new()), None);
                }
                for line in diag.lines() {
                    let (l, v) = line.split_once(": ").unwrap_or((line, ""));
                    b.row(36.0, l, None, Ctl::Detail(v.into()), None);
                }
                drop(diag);
                b.end();
            }
            Tab::Updates => {
                use crate::update::{self, Status};
                b.section("Updates", Some("download"));
                b.card();
                let (status_txt, next): (String, Option<(&'static str, &'static str, Id)>) = match &self.update_status {
                    Status::Idle => ("Ready to check".into(), Some(("Check now", "restart_alt", Id::UpdateCheck))),
                    Status::Checking => ("Checking GitHub Releases…".into(), None),
                    Status::UpToDate => ("You are up to date".into(), Some(("Check now", "restart_alt", Id::UpdateCheck))),
                    Status::Available(r) => (
                        format!("Version {} is available", r.version),
                        Some(("Install and restart", "restart_alt", Id::UpdateInstall)),
                    ),
                    Status::Downloading(v) => (format!("Downloading v{v}…"), None),
                    Status::Ready(d) => (
                        format!("v{} verified and ready to install", d.release.version),
                        Some(("Install and restart", "restart_alt", Id::UpdateInstallReady)),
                    ),
                    Status::Installing(v) => (format!("Installing v{v}…"), None),
                    Status::Installed(v) => (format!("Installed v{v}"), Some(("Check now", "restart_alt", Id::UpdateCheck))),
                    Status::InstallFailed { release, message } => (
                        format!("Install v{} failed: {message}", release.version),
                        Some(("Retry install", "restart_alt", Id::UpdateInstall)),
                    ),
                    Status::Failed(msg) => (msg.clone(), Some(("Try again", "restart_alt", Id::UpdateCheck))),
                };
                let mut buttons = Vec::new();
                if let Status::Available(_) = &self.update_status {
                    buttons.push(action("Download", "download", Id::UpdateDownload));
                }
                if let Some((label, icon, id)) = next {
                    buttons.push(action(label, icon, id));
                }
                let title = format!("Version {}", env!("CARGO_PKG_VERSION"));
                if buttons.is_empty() {
                    b.row_dyn(ROW_H, title, Some(status_txt), Ctl::Detail(String::new()), None);
                } else {
                    let id = buttons.first().map(|a| a.id);
                    b.row_dyn(ROW_H, title, Some(status_txt), Ctl::Buttons(buttons), id);
                }
                b.row(
                    ROW_H,
                    "Automatic updates",
                    Some("Automatic installs only while the PC has been idle for 10 minutes"),
                    Ctl::Seg(update::MODE_LABELS.to_vec(), Some(cfg.update_mode)),
                    Some(Id::UpdateMode),
                );
                b.end();

                let max_w = (b.w - 40.0).max(120.0);
                let width_key = max_w.round() as i32;
                let rel_opt = self.update_status.release().filter(|r| !r.notes.trim().is_empty());
                let rel_key = rel_opt.map(|r| (r.version.clone(), r.notes.len())).unwrap_or_default();
                let mut cache = self.notes_cache.borrow_mut();
                let rebuild = cache.as_ref().is_none_or(|c| c.width != width_key || c.rel_key != rel_key);
                if rebuild {
                    let build_lines = |md: &str| -> Vec<CachedNote> {
                        let mut out = Vec::new();
                        for block in crate::changelog::parse(md) {
                            match block {
                                crate::changelog::Block::Heading(h) => {
                                    out.push(CachedNote { text: h, heading: true, bullet: false });
                                }
                                crate::changelog::Block::Bullet(txt) => {
                                    let lines = crate::changelog::wrap(&txt, max_w - 16.0, |s| env.measure(s, Font::Text, ui::BODY - 0.5, 400));
                                    for (idx, line) in lines.into_iter().enumerate() {
                                        out.push(CachedNote { text: line, heading: false, bullet: idx == 0 });
                                    }
                                }
                                crate::changelog::Block::Text(txt) => {
                                    let lines = crate::changelog::wrap(&txt, max_w, |s| env.measure(s, Font::Text, ui::BODY - 0.5, 400));
                                    for line in lines {
                                        out.push(CachedNote { text: line, heading: false, bullet: false });
                                    }
                                }
                            }
                        }
                        out
                    };
                    *cache = Some(NotesCache {
                        width: width_key,
                        rel_key,
                        rel_notes: rel_opt.map(|r| build_lines(&r.notes)).unwrap_or_default(),
                        local_notes: build_lines(crate::changelog::TEXT),
                    });
                }
                let mut append_cached = |title: &'static str, notes: &[CachedNote]| {
                    if notes.is_empty() {
                        return;
                    }
                    b.section(title, Some("description"));
                    b.card();
                    b.y += 8.0;
                    for n in notes {
                        if n.heading {
                            b.y += 4.0;
                            b.block(22.0, |r| Item::NoteLine { r, text: n.text.clone(), heading: true, bullet: false });
                        } else {
                            b.block(20.0, |r| Item::NoteLine { r, text: n.text.clone(), heading: false, bullet: n.bullet });
                        }
                    }
                    b.y += 8.0;
                    b.end();
                };
                if let Some(c) = cache.as_ref() {
                    append_cached("Available release notes", &c.rel_notes);
                    append_cached("What's new in this version", &c.local_notes);
                }
            }
            Tab::About => {
                b.block(64.0, |r| Item::Hero { r });
                b.section("Developer", Some("info"));
                b.card();
                b.row(44.0, "Made by", None, Ctl::Detail("CafeTako".into()), None);
                b.row(ROW_H, "Support", Some("support@cafetako.com"), Ctl::Button { label: "Email us", icon: "open_in_new", danger: false }, Some(Id::SupportEmail));
                b.row(ROW_H, "Support the developers", Some("SuiDock is free. A coffee helps keep it growing"), Ctl::Button { label: "Buy us a coffee", icon: "coffee", danger: false }, Some(Id::SupportCoffee));
                b.end();
                b.section("Best paired with SuiNotch", Some("download"));
                b.card();
                {
                    use crate::update::Companion;
                    let state = crate::update::companion();
                    let mut buttons = vec![action("GitHub", "open_in_new", Id::PairedRepo)];
                    if !matches!(state, Companion::Downloading | Companion::Running(_)) {
                        buttons.push(action("Download", "download", Id::PairedDownload));
                    }
                    let hint = match state {
                        Companion::Idle => "A living notch for the top of your screen".into(),
                        Companion::Downloading => "Downloading the latest release\u{2026}".into(),
                        Companion::Running(v) => format!("v{v} verified, its setup is open"),
                        Companion::Installed(v) => format!("v{v} installed"),
                        Companion::Cancelled => "Setup cancelled, installer deleted".into(),
                        Companion::Failed(msg) => msg,
                    };
                    b.row_dyn(ROW_H, "SuiNotch", Some(hint), Ctl::Buttons(buttons), Some(Id::PairedRepo));
                }
                b.end();
                b.section("Shortcuts", Some("keyboard"));
                b.card();
                for (l, k) in SHORTCUTS {
                    b.row(44.0, l, None, Ctl::Detail(k.into()), None);
                }
                b.end();
            }
            Tab::Dev => {
                let build_kind = if cfg!(debug_assertions) { "Debug" } else { "Release (--dev)" };
                let thumbs = crate::shell::folders::thumb_cache_len();
                let docks = 1 + env.multi as usize;
                b.section("Update & Modal Previews", Some("download"));
                b.card();
                b.row(
                    ROW_H,
                    "Preview update available",
                    Some("Post a simulated release and open the Update Available modal immediately"),
                    Ctl::Button { label: "Trigger modal", icon: "notifications", danger: false },
                    Some(Id::DevSimUpdateAvail),
                );
                b.row(
                    ROW_H,
                    "Preview update ready",
                    Some("Simulate a downloaded and SHA-256 verified update on the Updates tab"),
                    Ctl::Button { label: "Simulate ready", icon: "download", danger: false },
                    Some(Id::DevSimUpdateReady),
                );
                b.row(
                    ROW_H,
                    "Preview update failed",
                    Some("Simulate an install error state to verify retry and messaging"),
                    Ctl::Button { label: "Simulate error", icon: "restart_alt", danger: true },
                    Some(Id::DevSimUpdateFail),
                );
                b.row(
                    ROW_H,
                    "Reset update state",
                    Some("Return update status back to Idle"),
                    Ctl::Button { label: "Reset", icon: "close", danger: false },
                    Some(Id::DevResetUpdate),
                );
                b.end();

                b.section("Live Iteration & Triggers", Some("bolt"));
                b.card();
                b.row(
                    ROW_H,
                    "Force window resync",
                    Some("Re-enumerate open windows and refresh dock widgets immediately"),
                    Ctl::Button { label: "Resync now", icon: "restart_alt", danger: false },
                    Some(Id::DevResyncWindows),
                );
                b.row(
                    ROW_H,
                    "Reload config from disk",
                    Some("Re-read settings.json and apply it without restarting"),
                    Ctl::Button { label: "Reload JSON", icon: "folder_open", danger: false },
                    Some(Id::DevReloadCfg),
                );
                b.row(
                    ROW_H,
                    "Rebuild graphics device",
                    Some("Recreate Direct3D / Direct2D / DirectComposition resources"),
                    Ctl::Button { label: "Rebuild GPU", icon: "restart_alt", danger: false },
                    Some(Id::AdvRebuildGpu),
                );
                b.row(
                    ROW_H,
                    "Clear thumbnail cache",
                    Some("Drop cached file & media thumbnails so icons reload fresh"),
                    Ctl::Button { label: "Clear cache", icon: "delete_sweep", danger: false },
                    Some(Id::AdvClearThumbs),
                );
                b.row(
                    ROW_H,
                    "Restart SuiDock",
                    Some("Relaunch this executable cleanly using --after handoff"),
                    Ctl::Button { label: "Restart app", icon: "restart_alt", danger: true },
                    Some(Id::DevRestart),
                );
                b.end();

                b.section("Dev Diagnostics & Logging", Some("terminal"));
                b.card();
                b.row(
                    ROW_H,
                    "Verbose frame & startup trace",
                    Some("Log per-frame and startup timings to suidock.log without restarting"),
                    Ctl::Toggle(crate::trace()),
                    Some(Id::DevTrace),
                );
                b.row(
                    ROW_H,
                    "Log runtime snapshot",
                    Some("Write active config, renderer, style and dock count to suidock.log"),
                    Ctl::Button { label: "Write snapshot", icon: "terminal", danger: false },
                    Some(Id::DevLogSnapshot),
                );
                b.row(ROW_H, "Open log file", None, Ctl::Button { label: "Open suidock.log", icon: "open_in_new", danger: false }, Some(Id::AdvOpenLogFile));
                b.row(ROW_H, "Open data folder", None, Ctl::Button { label: "Open folder", icon: "folder_open", danger: false }, Some(Id::AdvOpenDataDir));
                b.row(36.0, "Build profile", None, Ctl::Detail(build_kind.into()), None);
                b.row(36.0, "Process ID", None, Ctl::Detail(std::process::id().to_string()), None);
                b.row(36.0, "Renderer / Monitors", None, Ctl::Detail(format!("{:?} · {}+ dock(s)", cfg.renderer, docks)), None);
                b.row(36.0, "Cached thumbnails", None, Ctl::Detail(format!("{thumbs} / 256")), None);
                b.end();
            }
        }
    }

    /// The widget whose card is at `p`, away from the card's own buttons: where a drag can
    /// start, whether or not the widget is on the dock.
    fn card_at(&self, p: Pt, r: Rect, env: &Env) -> Option<Kind> {
        if (self.tab != Tab::Widgets && self.global_query.text.trim().is_empty()) || !self.view_for(r, env).contains(p) {
            return None;
        }
        self.build(r, env).items.into_iter().find_map(|it| {
            let Item::WidgetRow { r: row, cols, cards } = it else { return None };
            cards.into_iter().enumerate().find_map(|(ci, k)| {
                let card = card_rect(row, cols, ci);
                        let on = on_any_dock(env.cfg, k);
                        let button = (widget_has_settings(k) && card_settings_rect(card, on).contains(p))
                            || (on && (card_remove_rect(card).contains(p) || card_zone_rect(card).contains(p)));
                        (card.contains(p) && !button).then_some(k)
            })
        })
    }

    /// Calls off a card drag, if one is on.
    fn drop_card_drag(&mut self) -> bool {
        match self.card_drag.take() {
            Some(d) if d.active => {
                self.swallow_click = true;
                end_card_drag(d.kind, false);
                true
            }
            _ => false,
        }
    }

    /// Where a widget popup's preview stands.
    fn modal_stage(card: Rect, env: &Env) -> Rect {
        Rect::new(card.x + 20.0, card.y + MODAL_HEAD, card.w - 40.0, stage_height(env))
    }

    /// Options | Style switcher below the preview stage.
    fn modal_switcher_rect(card: Rect, env: &Env) -> Rect {
        let stage = Self::modal_stage(card, env);
        let w = 220.0_f32.min(card.w - 40.0);
        Rect::new(card.cx() - w * 0.5, stage.bottom() + 4.0, w, 24.0)
    }

    /// The part of a widget popup that scrolls.
    fn modal_body(card: Rect, env: &Env) -> Rect {
        let top = Self::modal_stage(card, env).bottom() + MODAL_SWITCH_H + MODAL_GAP;
        Rect::new(card.x + 12.0, top, card.w - 24.0, (card.bottom() - MODAL_FOOT - top).max(0.0))
    }

    fn modal_foot(card: Rect) -> Rect {
        Rect::new(card.x + 20.0, card.bottom() - MODAL_FOOT + 8.0, card.w - 40.0, 40.0)
    }

    /// The footer's buttons, in reading order. The one that widens while it waits for a
    /// second click is first, so that it grows away from the other.
    fn footer_actions(&self, k: Kind, cfg: &Config) -> Vec<groups::Action> {
        let mut out = Vec::new();
        if widget_settings::resettable(k) {
            let id = Id::ModalReset(k);
            out.push(action(self.armed_label(id, "Reset", "Confirm reset"), "restart_alt", id));
        }
        if on_any_dock(cfg, k) {
            out.push(action("Remove", "close", Id::ModalRemove(k)).danger());
        } else {
            out.push(action("Add to dock", "add", Id::ModalAdd(k)));
        }
        out
    }

    /// The Left, Center and Right picker of the footer, for a widget in one of the zones.
    fn footer_zone_rect(foot: Rect) -> Rect {
        Rect::new(foot.x, foot.cy() - 14.0, 210.0, 28.0)
    }

    fn footer_hit(&self, p: Pt, card: Rect, k: Kind, env: &Env) -> Option<Hit> {
        let foot = Self::modal_foot(card);
        if zone_of(env.cfg, k).is_some() {
            if let Some(z) = ui::segmented_hit(Self::footer_zone_rect(foot), ZONES.len(), p) {
                return Some(Hit::Zone(k, z));
            }
        }
        let actions = self.footer_actions(k, env.cfg);
        let i = groups::action_rects(foot, &actions, env).iter().position(|r| r.contains(p))?;
        Some(Hit::Button(actions[i].id))
    }

    fn modal_close_rect(card: Rect) -> Rect {
        Rect::new(card.right() - 40.0, card.y + 16.0, 28.0, 28.0)
    }

    fn build_modal(&self, k: Kind, r: Rect, env: &Env) -> (Rect, Builder) {
        let mw = 600.0_f32.min(r.w - 48.0).max(300.0);
        let pad = 20.0;
        let mut b = Builder::new(0.0, 0.0, mw - pad * 2.0);
        b.card();
        match self.modal_tab {
            ModalTab::Options => {
                if widget_has_options(k) {
                    self.append_widget_settings(&mut b, k, env);
                } else {
                    b.row(ROW_H, "No widget-specific options", Some("Use the Style tab to customize appearance"), Ctl::Detail("Style only".into()), None);
                }
            }
            ModalTab::Style => self.append_widget_style(&mut b, k, env),
        }
        // Room under the last row so its buttons do not sit on the card's edge.
        b.y += 12.0;
        b.end();
        // Everything but the settings themselves: title, preview, switcher and footer.
        let chrome = MODAL_HEAD + stage_height(env) + MODAL_SWITCH_H + MODAL_GAP + MODAL_FOOT;
        let mh = (chrome + b.height()).min(r.h - 48.0);
        let view_h = (mh - chrome).max(0.0);
        let max_scroll = (b.height() - view_h).max(0.0);
        let scroll = self.modal_scroll.get().clamp(0.0, max_scroll);
        self.modal_scroll.set(scroll);
        let card = Rect::new(r.x + (r.w - mw) / 2.0, r.y + (r.h - mh) / 2.0, mw, mh);
        let dx = card.x + pad;
        let dy = Self::modal_body(card, env).y - scroll;
        for it in &mut b.items {
            match it {
                Item::Card { r: cr } | Item::Divider { r: cr } | Item::Row { r: cr, .. } | Item::Section { r: cr, .. } => {
                    cr.x += dx;
                    cr.y += dy;
                }
                _ => {}
            }
        }
        (card, b)
    }

    /// The open output list: its dropdown field, where it is and what it offers.
    fn output_list(&self, r: Rect, env: &Env) -> Option<(Rect, Rect, Vec<OutputChoice>)> {
        if !self.output_menu || self.tab != Tab::Pulse {
            return None;
        }
        let field = self.build(r, env).items.into_iter().find_map(|it| match it {
            Item::Row { r: row, id: Some(Id::PulseOutputMenu), .. } => Some(dropdown_rect(row)),
            _ => None,
        })?;
        let view = self.view_for(r, env);
        if field.bottom() <= view.y || field.y >= view.bottom() {
            return None;
        }
        let choices = output_choices(&self.outputs, &env.cfg.pulse_output);
        Some((field, list_rect(field, r, choices.len()), choices))
    }

    fn hit(&self, p: Pt, r: Rect, env: &Env) -> Option<Hit> {
        // The list floats over everything else.
        if let Some((field, list, choices)) = self.output_list(r, env) {
            return Some(if list.contains(p) {
                list_row_at(list, self.output_scroll, choices.len(), p).map_or(Hit::OutputList, Hit::Output)
            } else if field.contains(p) {
                Hit::Toggle(Id::PulseOutputMenu)
            } else {
                Hit::OutputDismiss
            });
        }
        if let Some(rel) = &self.update_modal {
            let card = Self::update_modal_rect(r);
            if Self::modal_close_rect(card).contains(p) {
                return Some(Hit::UpdateModalClose);
            }
            if !card.contains(p) {
                return Some(Hit::UpdateModalClose);
            }
            let (install_r, updates_r, later_r) = Self::update_modal_buttons(card);
            if install_r.contains(p) {
                return Some(Hit::UpdateModalInstall);
            }
            if updates_r.contains(p) {
                return Some(Hit::UpdateModalUpdates);
            }
            if later_r.contains(p) {
                return Some(Hit::UpdateModalClose);
            }
            let _ = rel;
            return None;
        }
        if let Some(k) = self.modal {
            let (card, b) = self.build_modal(k, r, env);
            if Self::modal_close_rect(card).contains(p) {
                return Some(Hit::ModalClose);
            }
            if !card.contains(p) {
                return Some(Hit::ModalBackdrop);
            }
            if let Some(h) = self.footer_hit(p, card, k, env) {
                return Some(h);
            }
            if let Some(i) = ui::segmented_hit(Self::modal_switcher_rect(card, env), 2, p) {
                return Some(Hit::ModalTab(if i == 0 { ModalTab::Options } else { ModalTab::Style }));
            }
            // Rows scrolled out of the body are not there to be clicked.
            if !Self::modal_body(card, env).contains(p) {
                return None;
            }
            for it in b.items {
                if let Item::Row { r: row, hint, ctl, id: Some(id), disabled: false, .. } = it {
                    if row.contains(p) {
                        return row_hit(row, hint.is_some(), &ctl, id, p, env);
                    }
                }
            }
            return None;
        }
        if Self::close_rect(r).contains(p) {
            return Some(Hit::Close);
        }
        if !self.global_query.text.is_empty() && Self::header_clear_rect(r).contains(p) {
            return Some(Hit::ClearGlobalQuery);
        }
        if Self::header_search_rect(r).contains(p) {
            return Some(Hit::GlobalQuery);
        }
        if let Some((i, _)) = Self::entry_rects(r, env.cfg).into_iter().find(|(_, tr)| tr.contains(p)) {
            return Some(Hit::Tab(self.entry_page(&GROUPS[i], env.cfg)));
        }
        if let Some((area, pages)) = self.switcher(r, env.cfg) {
            if let Some(i) = ui::segmented_hit(area, pages.len(), p) {
                return Some(Hit::Page(pages[i].0));
            }
        }
        if let Some((i, _)) = self.page_outlines(r, env).3.into_iter().enumerate().find(|(_, (_, _, or))| or.contains(p)) {
            return Some(Hit::Outline(i));
        }
        if self.tab == Tab::Widgets && self.global_query.text.trim().is_empty() {
            let base = self.body(r, env);
            if !self.query.text.is_empty() && Self::gallery_clear_rect(base, env.cfg, env).contains(p) {
                return Some(Hit::ClearQuery);
            }
            if Self::gallery_search_rect(base, env.cfg, env).contains(p) {
                return Some(Hit::GalleryQuery);
            }
            if let Some((i, _)) = Self::gallery_tabs(base, env).0.into_iter().find(|(_, tr)| tr.contains(p)) {
                return Some(Hit::Cat(i));
            }
        }
        if !self.view_for(r, env).contains(p) {
            return None;
        }
        for it in self.build(r, env).items {
            match it {
                Item::Styles { r: sr, .. } => {
                    if let Some((i, _)) = style_tiles(sr).find(|(_, tr)| tr.contains(p)) {
                        return Some(Hit::Style(i));
                    }
                }
                Item::WidgetRow { r: row, cols, cards } if row.contains(p) => {
                    let hit_card = |k: Kind, card: Rect| -> Option<Hit> {
                        if !card.contains(p) {
                            return None;
                        }
                        let on_dock = on_any_dock(env.cfg, k);
                        if widget_has_settings(k) && card_settings_rect(card, on_dock).contains(p) {
                            return Some(Hit::WidgetSettings(k));
                        }
                        if on_dock {
                            if card_remove_rect(card).contains(p) {
                                return Some(Hit::RemoveCard(k));
                            }
                            if let Some(z) = ui::segmented_hit(card_zone_rect(card), 3, p) {
                                return Some(Hit::Zone(k, z));
                            }
                            return None;
                        }
                        Some(Hit::Card(k))
                    };
                    for (ci, k) in cards.into_iter().enumerate() {
                        if let Some(h) = hit_card(k, card_rect(row, cols, ci)) {
                            return Some(h);
                        }
                    }
                }
                Item::Banner { r: br, action: Some((label, id)), .. } if br.contains(p) => {
                    if button_rect(br, label, env).contains(p) {
                        return Some(Hit::Button(id));
                    }
                }
                Item::Row { r: row, hint, ctl, id: Some(id), disabled: false, .. } if row.contains(p) => {
                    return row_hit(row, hint.is_some(), &ctl, id, p, env);
                }
                _ => {}
            }
        }
        None
    }

    /// Keeps the scroll within the page as it now is.
    fn clamp_scroll(&mut self, env: &Env) {
        let r = Rect::new(0.0, 0.0, self.win_size.0, self.win_size.1);
        let view = self.view_for(r, env);
        let content = self.build(r, env).height();
        self.scroll.clamp(content, view.h);
    }

    fn open_modal(&mut self, k: Kind) {
        self.modal = Some(k);
        self.modal_tab = if widget_has_options(k) { ModalTab::Options } else { ModalTab::Style };
        self.modal_scroll.set(0.0);
        sync_tray_modal_open(self.modal);
        self.hover = None;
    }

    fn close_modal(&mut self) {
        self.modal = None;
        self.modal_scroll.set(0.0);
        sync_tray_modal_open(None);
        self.dragging = None;
        self.edit = None;
        self.pending_slider = None;
        self.slider_drag_raw = None;
        self.armed = None;
        self.hover = None;
    }

    fn set_tab(&mut self, t: Tab) {
        if self.tab != t {
            self.commit_edit();
            self.drop_card_drag();
            self.tab = t;
            self.outline_pick = None;
            self.color_picker = None;
            self.picker_hsv = None;
            self.picker_dirty = false;
            self.pulse.stop();
            self.output_menu = false;
            self.scroll = ui::Scroll::default();
            self.segs.get_mut().clear();
            self.sliders.get_mut().clear();
            if t == Tab::Dock {
                self.windows_edge = windows_taskbar_edge();
            }
            if t == Tab::General {
                // Task Manager or the installer may have changed it meanwhile.
                self.startup = crate::shell::startup::enabled();
            }
            if t == Tab::Advanced {
                self.load_diagnostics();
            }
            if t == Tab::Pulse {
                audio::request_outputs();
            }
        }
    }

    fn act(&mut self, h: Hit, env: &Env) -> Reply {
        if !matches!(h, Hit::GlobalQuery | Hit::ClearGlobalQuery) {
            self.search_focused = false;
        }
        match h {
            Hit::ChipNote(_) => return Reply::None,
            Hit::Tab(t) | Hit::Page(t) => {
                self.global_query.set("");
                self.set_tab(t);
                return Reply::Redraw;
            }
            Hit::GlobalQuery => {
                self.commit_edit();
                self.pulse.rename = None;
                self.search_focused = true;
                return Reply::Redraw;
            }
            Hit::GalleryQuery => {
                self.commit_edit();
                self.pulse.rename = None;
                self.search_focused = false;
                return Reply::Redraw;
            }
            Hit::ClearGlobalQuery => {
                self.global_query.set("");
                self.search_focused = false;
                self.scroll = ui::Scroll::default();
                return Reply::Redraw;
            }
            Hit::Outline(i) => {
                let r = Rect::new(0.0, 0.0, self.win_size.0, self.win_size.1);
                let (_, _, _, outlines) = self.page_outlines(r, env);
                if let Some(&(_, off, _)) = outlines.get(i) {
                    self.outline_pick = Some(i);
                    let v = self.view_for(r, env);
                    let content = self.build(r, env).height();
                    self.scroll.scroll_to(off, content, v.h);
                    return Reply::Redraw;
                }
                return Reply::None;
            }
            Hit::Close => return Reply::Close,
            Hit::Cat(i) => {
                if self.widget_cat != i {
                    self.widget_cat = i;
                    self.scroll = ui::Scroll::default();
                }
                return Reply::Redraw;
            }
            Hit::ClearQuery => {
                self.query.set("");
                self.scroll = ui::Scroll::default();
                return Reply::Redraw;
            }
            Hit::Card(k) => app::update_config(move |c| add_widget(c, k)),
            Hit::RemoveCard(k) => app::update_config(move |c| remove_widget(c, k)),
            Hit::WidgetSettings(k) => {
                self.open_modal(k);
                return Reply::Redraw;
            }
            Hit::ModalTab(tab) => {
                let _ = self.commit_slider();
                self.modal_tab = tab;
                self.modal_scroll.set(0.0);
                self.hover = None;
                return Reply::Redraw;
            }
            Hit::ModalClose | Hit::ModalBackdrop => {
                self.close_modal();
                return Reply::Redraw;
            }
            Hit::UpdateModalClose => {
                self.update_modal = None;
                self.hover = None;
                return Reply::Redraw;
            }
            Hit::UpdateModalUpdates => {
                self.update_modal = None;
                self.hover = None;
                self.set_tab(Tab::Updates);
                return Reply::Redraw;
            }
            Hit::UpdateModalInstall => {
                if let Some(rel) = self.update_modal.take() {
                    if rel.setup_url.is_empty() {
                        // Simulated Dev tab preview: transition status locally without hitting GitHub.
                        crate::events::post(Event::Update(crate::update::Status::Installed(rel.version)));
                    } else {
                        crate::update::install(rel);
                    }
                }
                self.hover = None;
                return Reply::Redraw;
            }
            Hit::Style(i) => {
                self.last_glass_preset = None;
                app::update_config(move |c| {
                    c.style = STYLES[i].0;
                    c.text_shadow.enabled = c.style == Style::LiquidGlass;
                });
            }
            Hit::Seg(Id::OptionsPick, i) => {
                let _ = self.commit_slider();
                self.options_pick = options_widgets(env.cfg).get(i).copied();
                return Reply::Redraw;
            }
            Hit::Button(Id::ModalRemove(k)) => {
                self.armed = None;
                app::update_config(move |c| remove_widget(c, k));
            }
            Hit::Button(Id::ModalAdd(k)) => {
                self.armed = None;
                app::update_config(move |c| add_widget(c, k));
            }
            Hit::Button(id @ Id::ModalReset(k)) => {
                if !self.is_armed(id) {
                    self.armed = Some((id, Instant::now()));
                    return Reply::Redraw;
                }
                self.armed = None;
                self.custom_open.clear();
                app::update_config(move |c| {
                    widget_settings::reset_widget(c, k);
                    crate::dock::panel::refresh();
                });
                return Reply::Redraw;
            }
            Hit::Seg(Id::WidgetPreset(p), i) => {
                let _ = self.commit_slider();
                self.custom_open.retain(|&open| open != p);
                if i >= p.custom() {
                    self.custom_open.push(p);
                } else {
                    app::update_config(move |c| p.apply(c, i));
                }
                return Reply::Redraw;
            }
            Hit::Seg(id, i) if ColorTarget::from_swatch_id(id).is_some_and(|t| {
                let n = match t {
                    ColorTarget::Pulse(_) => 12,
                    ColorTarget::DockText | ColorTarget::TextShadow | ColorTarget::GlassTint | ColorTarget::GlassTint2 | ColorTarget::GlassTint3 | ColorTarget::GlassTint4 | ColorTarget::AiLimits => 8,
                };
                i == n
            }) => {
                let target = ColorTarget::from_swatch_id(id).unwrap();
                self.color_picker = if self.color_picker == Some(target) { None } else { Some(target) };
                self.picker_hsv = None;
                self.picker_dirty = false;
                self.clamp_scroll(env);
                return Reply::Redraw;
            }
            Hit::Seg(Id::GlassStops, i) => {
                self.grad_slot = i;
                self.color_picker = None;
                self.picker_hsv = None;
                self.picker_dirty = false;
                self.clamp_scroll(env);
                return Reply::Redraw;
            }
            Hit::Toggle(Id::More(more)) => {
                match self.expanded.iter().position(|&m| m == more) {
                    Some(i) => {
                        self.expanded.remove(i);
                    }
                    None => self.expanded.push(more),
                }
                self.clamp_scroll(env);
                return Reply::Redraw;
            }
            Hit::Seg(id, i) if pulse_page::is_pulse(id) => {
                if matches!(id, Id::PulseSwatch(_) | Id::PulseGradientPreset) {
                    self.picker_hsv = None;
                    self.picker_dirty = false;
                }
                pulse_page::choose(&mut self.pulse, id, i, env.cfg);
                return Reply::Redraw;
            }
            Hit::Button(Id::FeaturedStartIcon) => {
                self.open_modal(Kind::Start);
                return Reply::Redraw;
            }
            Hit::Button(id @ (Id::PulseOpen | Id::FeaturedGlass)) => {
                self.global_query.set("");
                self.search_focused = false;
                self.set_tab(if id == Id::PulseOpen { Tab::Pulse } else { Tab::Glass });
                self.scroll = ui::Scroll::default();
                return Reply::Redraw;
            }
            Hit::Toggle(id) if pulse_page::is_pulse(id) => {
                pulse_page::toggle(&mut self.pulse, id);
                self.clamp_scroll(env);
                return Reply::Redraw;
            }
            Hit::Button(id) if pulse_page::is_pulse(id) => {
                pulse_page::press_button(&mut self.pulse, id, env.cfg);
                return Reply::Redraw;
            }
            Hit::Seg(id, i) if is_bar(id) => bar_opts(move |o| match id {
                Id::BarHotkey => o.hotkey = BarHotkey::ALL[i.min(BarHotkey::ALL.len() - 1)],
                Id::BarPlace => o.place = if i == 0 { BarPlace::Widget } else { BarPlace::Mouse },
                Id::BarEsc => o.esc = if i == 0 { BarEsc::ClearThenBack } else { BarEsc::Close },
                Id::BarEngine => o.engine = Engine::ALL[i.min(Engine::ALL.len() - 1)],
                _ => {}
            }),
            Hit::Seg(id, i) => {
                match id {
                    Id::HoverFx => self.last_hover_preset = None,
                    Id::HoverPreset => self.last_hover_preset = Some(i),
                    Id::GlassPreset => {
                        let p = GLASS_PRESETS[i];
                        if p != GlassPreset::Custom {
                            self.last_glass_preset = Some(p);
                        }
                    }
                    _ => {}
                }
                let storage_letter = (id == Id::WidgetOptSeg(Kind::Storage, 4))
                    .then(|| self.drive_letters().get(i).copied())
                    .flatten();
                let mon_dev = match id {
                    Id::MonitorEdge(idx) | Id::MonitorMode(idx) | Id::MonitorShape(idx) | Id::MonitorCapsules(idx) | Id::MonitorSize(idx) => {
                        self.monitors.borrow().get(idx).map(|m| m.device.clone())
                    }
                    _ => None,
                };
                app::update_config(move |c| match id {
                Id::Theme => c.theme = THEMES[i],
                Id::HoverFx => c.set_hover_fx(crate::config::HoverFlags::from_preset(i)),
                Id::HoverPreset => {
                    let fx = c.effective_hover();
                    apply_hover_preset(fx, &mut c.hover, i);
                }
                Id::Accent => {
                    c.accent = if i == 0 { String::new() } else { "system".into() };
                }
                Id::Size => match SIZES.get(i) {
                    Some(&size) => {
                        c.size = size;
                        c.custom_size = None;
                    }
                    // Custom starts from the height on screen.
                    None => c.custom_size = c.custom_size.or_else(|| Some(c.bar_height())),
                },
                Id::Edge => c.edge = EDGES[i],
                Id::Mode => {
                    c.mode = MODES[i];
                    c.minimal = false;
                }
                Id::MonitorEdge(_) | Id::MonitorMode(_) | Id::MonitorShape(_) | Id::MonitorCapsules(_) | Id::MonitorSize(_) => {
                    if let Some(dev) = mon_dev {
                        let mut mo = c.monitor_opts(&dev);
                        match id {
                            Id::MonitorEdge(_) => mo.edge = Some(EDGES[i]),
                            Id::MonitorMode(_) => {
                                mo.mode = Some(MODES[i]);
                                mo.minimal = Some(false);
                            }
                            Id::MonitorShape(_) => mo.shape = Some(SHAPES[i]),
                            Id::MonitorCapsules(_) => {
                                mo.capsules = Some(match i {
                                    0 => None,
                                    1 => Some(true),
                                    2 => Some(false),
                                    _ => None,
                                });
                            }
                            Id::MonitorSize(_) => {
                                if let Some(&size) = SIZES.get(i) {
                                    mo.size = Some(size);
                                }
                            }
                            _ => {}
                        }
                        c.set_monitor_opts(dev, mo);
                    }
                }
                Id::CustomDockPlacement(idx) => {
                    if let Some(cd) = c.custom_docks.get_mut(idx) {
                        cd.placement = crate::config::InlineSide::from_index(i);
                    }
                }
                Id::CustomDockAlign(idx) => {
                    if let Some(cd) = c.custom_docks.get_mut(idx) {
                        cd.align = crate::config::ContentAlign::from_index(i);
                    }
                }
                Id::Shape => set_shape(c, SHAPES[i]),
                Id::Profile => c.profile = PROFILES[i],
                Id::Renderer => {
                    c.renderer = RENDERERS[i];
                    if c.renderer != Renderer::Gpu {
                        c.live_glass = false;
                        c.live_mode = Some(LiveMode::Off);
                    }
                }
                Id::LiveMode => set_live_mode(c, LIVE_MODES[i]),
                Id::LiveFps => c.live_fps = LIVE_FPS[i],
                Id::DockTextMode => set_text_mode(c, i),
                Id::DockTextSwatch => {
                    let text_swatches = [0xffffff, 0x14161a, 0x3ba7ff, 0xbae6fd, 0xfde68a, 0xa7f3d0, 0xfecdd3, 0xd8b4fe];
                    if let Some(&hex) = text_swatches.get(i) {
                        c.dock_text_color = format!("#{hex:06x}");
                    }
                }
                Id::TextShadowSwatch => {
                    let shadow_swatches = [0x000000, 0x0f172a, 0x1e293b, 0x3ba7ff, 0xffffff, 0xfde68a, 0xa7f3d0, 0xfecdd3];
                    if let Some(&hex) = shadow_swatches.get(i) {
                        c.text_shadow.color = if hex == 0x000000 { String::new() } else { format!("#{hex:06x}") };
                    }
                }
                Id::GlassPreset => apply_glass_preset(c, GLASS_PRESETS[i]),
                Id::GlassGradientPreset => apply_gradient_preset(c, i),
                Id::GlassTintColor | Id::GlassTintColor2 | Id::GlassTintColor3 | Id::GlassTintColor4 => mutate_glass(c, |c| {
                    let stop = match id {
                        Id::GlassTintColor => 0,
                        Id::GlassTintColor2 => 1,
                        Id::GlassTintColor3 => 2,
                        _ => 3,
                    };
                    let val = match i {
                        1 => Some("dark".into()),
                        2 => Some("light".into()),
                        3 => Some("accent".into()),
                        _ => None,
                    };
                    set_tint_stop(c, stop, val);
                }),
                Id::GlassTintSwatch | Id::GlassTint2Swatch | Id::GlassTint3Swatch | Id::GlassTint4Swatch => mutate_glass(c, |c| {
                    let stop = match id {
                        Id::GlassTintSwatch => 0,
                        Id::GlassTint2Swatch => 1,
                        Id::GlassTint3Swatch => 2,
                        _ => 3,
                    };
                    if let Some(&hex) = TINT_SWATCHES.get(i) {
                        set_tint_stop(c, stop, Some(format!("#{hex:06x}")));
                    }
                }),
                Id::AiLimitsSwatch => {
                    if let Some(&hex) = TINT_SWATCHES.get(i) {
                        let mut o = crate::limits::Opts::of(c);
                        o.color = Some(hex);
                        c.set_opt(Kind::AiLimits.id(), &o);
                    }
                }
                Id::GlassCapsules => mutate_glass(c, |c| {
                    c.glass.capsules = match i {
                        0 => None,
                        1 => Some(true),
                        2 => Some(false),
                        _ => None,
                    };
                }),
                Id::CapsWheelPriority => c.capsules.wheel_priority = if i == 0 { crate::config::WheelMode::ScrollFirst } else { crate::config::WheelMode::AppCycleFirst },
                Id::CapsLeftAlign => c.capsules.left_align = crate::config::ContentAlign::from_index(i),
                Id::CapsCenterAlign => c.capsules.center_align = crate::config::ContentAlign::from_index(i),
                Id::CapsRightAlign => c.capsules.right_align = crate::config::ContentAlign::from_index(i),
                Id::ClockStyle => c.clock_style = CLOCKS[i],
                Id::BatteryStyle => c.battery_style = BATTERIES[i],
                Id::AlertSound => {
                    use crate::alerts::AlertSound::*;
                    c.alerts.sound = [None, System, Chime, Alarm][i.min(3)];
                    crate::alerts::ring(c.alerts.sound);
                }
                Id::AlertFullscreen => {
                    use crate::alerts::OverFullscreen::*;
                    c.alerts.over_fullscreen = [SoundOnly, Show, Wait][i.min(2)];
                }
                Id::UpdateMode => c.update_mode = i.min(crate::update::MODE_LABELS.len() - 1),
                Id::WidgetOptSeg(Kind::Storage, 4) => {
                    if let Some(letter) = storage_letter {
                        let mut o: crate::widgets::monitors::Opts = c.opt(Kind::Storage.id());
                        o.drive = letter.to_string();
                        c.set_opt(Kind::Storage.id(), &o);
                    }
                }
                Id::WidgetOptSeg(k, slot) => apply_widget_seg(c, k, slot, i),
                Id::WidgetStylePreset(k) => {
                    let p = crate::dock::widget_look::StylePreset::ALL[i.min(crate::dock::widget_look::StylePreset::ALL.len() - 1)];
                    c.set_look(k, p.apply());
                }
                Id::WidgetStyleWidth(k) => {
                    use crate::dock::widget_look::WidthMode;
                    let mut look = c.look(k);
                    let m = [WidthMode::Auto, WidthMode::Roomy, WidthMode::Wide, WidthMode::Custom][i.min(3)];
                    look.width_mode = Some(m);
                    if m == WidthMode::Custom && look.custom_width.is_none() {
                        look.custom_width = Some(80.0);
                    }
                    c.set_look(k, look);
                }
                Id::WidgetStyleBackdrop(k) => {
                    use crate::dock::widget_look::BackdropStyle;
                    let mut look = c.look(k);
                    look.backdrop = Some([BackdropStyle::None, BackdropStyle::Pill, BackdropStyle::Tile, BackdropStyle::Outline, BackdropStyle::Underline, BackdropStyle::GlassChip][i.min(5)]);
                    c.set_look(k, look);
                }
                Id::WidgetStyleIconScale(k) => {
                    let mut look = c.look(k);
                    look.icon_scale = match i {
                        0 => Some(0.8),
                        1 => None,
                        2 => Some(1.25),
                        _ => Some(look.icon_scale.unwrap_or(1.0)),
                    };
                    c.set_look(k, look);
                }
                Id::WidgetStyleIconColor(k) => {
                    use crate::dock::widget_look::LookColor;
                    let mut look = c.look(k);
                    look.icon_color = Some([LookColor::Theme, LookColor::Muted, LookColor::Accent][i.min(2)].clone());
                    c.set_look(k, look);
                }
                Id::WidgetStyleTextColor(k) => {
                    use crate::dock::widget_look::LookColor;
                    let mut look = c.look(k);
                    look.text_color = Some([LookColor::Theme, LookColor::Muted, LookColor::Accent][i.min(2)].clone());
                    c.set_look(k, look);
                }
                Id::Clock24 => c.clock_24h = i == 1,
                _ => {}
            });
            }
            // Not a SuiDock setting: Windows keeps it, so it is read back after the change.
            Hit::Toggle(Id::Startup) => {
                if let Err(e) = crate::shell::startup::set(!self.startup) {
                    crate::log(&format!("start with Windows: {e}"));
                }
                self.startup = crate::shell::startup::enabled();
            }
            Hit::Toggle(Id::BarProvider(i)) => app::update_config(move |c| {
                let mut o = BarOpts::read(c);
                if let Some((pid, ..)) = crate::bar::providers_info(c).get(i as usize) {
                    let on = o.enabled(pid);
                    o.set_enabled(pid, !on);
                }
                c.set_opt(crate::bar::opts::KEY, &o);
            }),
            Hit::Toggle(id) if is_bar(id) => bar_opts(move |o| match id {
                Id::BarFullscreen => o.ignore_fullscreen = !o.ignore_fullscreen,
                Id::BarStart => o.start_opens_bar = !o.start_opens_bar,
                Id::BarKeep => o.keep_query = !o.keep_query,
                Id::BarDouble => o.double_click = !o.double_click,
                Id::BarDetails => o.details = !o.details,
                Id::BarPinKeys => o.pin_hotkeys = !o.pin_hotkeys,
                _ => {}
            }),
            Hit::Button(Id::BarClear) => {
                crate::bar::clear_history_click();
                return Reply::Redraw;
            }
            Hit::Button(Id::BarImport) => {
                app::defer(|| {
                    crate::bar::import_command_palette();
                    panel::refresh();
                });
                return Reply::Redraw;
            }
            Hit::Toggle(Id::WidgetOptToggle(k, slot)) => {
                app::update_config(move |c| apply_widget_toggle(c, k, slot));
                return Reply::Redraw;
            }
            Hit::Toggle(Id::WidgetStyleDivBefore(k)) => {
                app::update_config(move |c| {
                    let mut look = c.look(k);
                    look.divider_before = if look.divider_before == Some(true) { None } else { Some(true) };
                    c.set_look(k, look);
                });
                return Reply::Redraw;
            }
            Hit::Toggle(Id::WidgetStyleDivAfter(k)) => {
                app::update_config(move |c| {
                    let mut look = c.look(k);
                    look.divider_after = if look.divider_after == Some(true) { None } else { Some(true) };
                    c.set_look(k, look);
                });
                return Reply::Redraw;
            }
            Hit::Button(Id::WidgetStyleCopyGroup(k)) => {
                app::update_config(move |c| {
                    let look = c.look(k);
                    let grp = k.group();
                    for other in Kind::ALL {
                        if other.group() == grp {
                            c.set_look(other, look.clone());
                        }
                    }
                });
                return Reply::Redraw;
            }
            Hit::Button(Id::WidgetStyleApplyAll(k)) => {
                app::update_config(move |c| {
                    let look = c.look(k);
                    for other in Kind::ALL {
                        c.set_look(other, look.clone());
                    }
                });
                return Reply::Redraw;
            }
            Hit::Button(Id::WidgetStyleReset(k)) => {
                app::update_config(move |c| c.set_look(k, Default::default()));
                return Reply::Redraw;
            }
            Hit::Toggle(Id::PulseOutputMenu) => {
                self.output_menu = !self.output_menu;
                self.output_scroll = 0.0;
                if self.output_menu {
                    // Whatever was plugged in since the tab opened.
                    audio::request_outputs();
                }
            }
            Hit::OutputList => return Reply::None,
            Hit::OutputDismiss => self.output_menu = false,
            Hit::Output(i) => {
                self.output_menu = false;
                let chosen = env.cfg.pulse_output.clone();
                if let Some(c) = output_choices(&self.outputs, &chosen).into_iter().nth(i) {
                    app::update_config(move |cfg| cfg.pulse_output = c.id);
                }
            }
            Hit::Toggle(Id::WidgetMenu(k, item_id)) => {
                if k == Kind::Search && item_id == 1 {
                    bar_opts(|o| o.pill = !o.pill);
                    return Reply::Redraw;
                }
                let mut picked = false;
                app::with(|a| {
                    let on_dock = a.dock.kinds().contains(&k);
                    if on_dock {
                        a.dock.widget_menu_pick(k, item_id, &a.cfg);
                        for d in &mut a.extra {
                            d.widget_menu_pick(k, item_id, &a.cfg);
                        }
                        picked = true;
                    }
                });
                if !picked {
                    let _ = crate::widgets::create(k).menu_pick(item_id, env);
                }
                return Reply::Redraw;
            }
            Hit::Toggle(Id::DevTrace) => {
                crate::set_trace(!crate::trace());
                return Reply::Redraw;
            }
            Hit::Toggle(id) => {
                let mon_dev = match id {
                    Id::MonitorEnabled(idx)
                    | Id::MonitorLeft(idx)
                    | Id::MonitorCenter(idx)
                    | Id::MonitorRight(idx)
                    | Id::MonitorCustom(idx)
                    | Id::MonitorMinimal(idx)
                    | Id::MonitorOverlap(idx)
                    | Id::CustomDockOn(_, idx) => self.monitors.borrow().get(idx).map(|m| m.device.clone()),
                    _ => None,
                };
                let connected: Vec<(String, bool)> = self.monitors.borrow().iter().map(|m| (m.device.clone(), m.primary)).collect();
                app::update_config(move |c| match id {
                Id::CustomDockOn(dock, _) => {
                    if let (Some(dev), Some(cd)) = (mon_dev, c.custom_docks.get_mut(dock)) {
                        let shown = connected.iter().find(|m| m.0 == dev).is_some_and(|m| cd.shown_on(&m.0, m.1));
                        cd.set_shown_on(&dev, !shown, &connected);
                    }
                }
                Id::Guard => c.guard = !c.guard,
                Id::BgScreenTime => c.background_screen_time = !c.background_screen_time,
                Id::BgClipboard => c.background_clipboard = !c.background_clipboard,
                Id::StartAtDock => c.start_at_dock = !c.start_at_dock,
                Id::HoverFlag(fi) => {
                    let mut fx = c.effective_hover_fx();
                    match fi {
                        0 => fx.magnify = !fx.magnify,
                        1 => fx.pop_out = !fx.pop_out,
                        2 => fx.wave = !fx.wave,
                        3 => fx.lift = !fx.lift,
                        4 => fx.tilt = !fx.tilt,
                        5 => fx.jelly = !fx.jelly,
                        6 => fx.bounce = !fx.bounce,
                        7 => fx.float_bob = !fx.float_bob,
                        _ => {}
                    }
                    c.set_hover_fx(fx);
                }
                Id::Effect(i) => {
                    if let Some(row) = EFFECT_ROWS.get(i) {
                        let on = (row.field)(&mut c.effects);
                        *on = !*on;
                    }
                }
                Id::Minimal => {
                    c.minimal = !c.minimal;
                    if c.minimal {
                        c.overlap_windows = false;
                    }
                }
                Id::OverlapWindows => {
                    c.overlap_windows = !c.overlap_windows;
                    if c.overlap_windows {
                        c.minimal = false;
                    }
                }
                Id::AutoProfileFs => c.auto_profile_fullscreen = !c.auto_profile_fullscreen,
                Id::AutoProfileBat => c.auto_profile_battery = !c.auto_profile_battery,
                Id::AllMonitors => c.all_monitors = !c.all_monitors,
                Id::SecondaryMinimal => c.secondary_minimal = !c.secondary_minimal,
                Id::AppsPerMonitor => c.apps_per_monitor = !c.apps_per_monitor,
                Id::PinnedPrimaryOnly => c.pinned_primary_only = !c.pinned_primary_only,
                Id::DragResize => c.drag_resize = !c.drag_resize,
                Id::DragResizeSync => c.drag_resize_sync = !c.drag_resize_sync,
                Id::GlassGradAnim => mutate_glass(c, |c| c.glass.gradient_animated = !c.glass.gradient_animated),
                Id::GlassGradSong => mutate_glass(c, |c| c.glass.gradient_from_music = !c.glass.gradient_from_music),
                Id::CustomDockEnabled(idx) => {
                    if let Some(cd) = c.custom_docks.get_mut(idx) {
                        cd.enabled = !cd.enabled;
                    }
                }
                Id::CustomDockScroll(idx) => {
                    if let Some(cd) = c.custom_docks.get_mut(idx) {
                        cd.scroll_on_overflow = !cd.scroll_on_overflow;
                    }
                }
                Id::MonitorEnabled(_)
                | Id::MonitorLeft(_)
                | Id::MonitorCenter(_)
                | Id::MonitorRight(_)
                | Id::MonitorCustom(_)
                | Id::MonitorMinimal(_)
                | Id::MonitorOverlap(_) => {
                    if let Some(dev) = mon_dev {
                        let mut mo = c.monitor_opts(&dev);
                        match id {
                            Id::MonitorEnabled(_) => mo.enabled = !mo.enabled,
                            Id::MonitorLeft(_) => mo.show_left = !mo.show_left,
                            Id::MonitorCenter(_) => mo.show_center = !mo.show_center,
                            Id::MonitorRight(_) => mo.show_right = !mo.show_right,
                            Id::MonitorCustom(_) => mo.custom_settings = !mo.custom_settings,
                            Id::MonitorMinimal(_) => {
                                let next = !mo.minimal.unwrap_or(c.minimal);
                                mo.minimal = Some(next);
                                if next {
                                    mo.overlap_windows = Some(false);
                                }
                            }
                            Id::MonitorOverlap(_) => {
                                let next = !mo.overlap_windows.unwrap_or(c.overlap_windows);
                                mo.overlap_windows = Some(next);
                                if next {
                                    mo.minimal = Some(false);
                                }
                            }
                            _ => {}
                        }
                        c.set_monitor_opts(dev, mo);
                    }
                }
                Id::PanelGlass => c.panel_glass = !c.panel_glass,
                Id::PanelLive => c.panel_live = !c.panel_live,
                Id::Clock24 => c.clock_24h = !c.clock_24h,
                Id::ClockSeconds => c.clock_seconds = !c.clock_seconds,
                Id::FocusMode => c.focus_mode = !c.focus_mode,
                Id::DesktopPeek => c.desktop_peek = !c.desktop_peek,
                Id::AppBadges => c.app_badges = !c.app_badges,
                Id::TextShadowEnabled => c.text_shadow.enabled = !c.text_shadow.enabled,
                Id::TextShadowIcons => c.text_shadow.icons = !c.text_shadow.icons,
                Id::CapsCustom => c.capsules.custom_caps = !c.capsules.custom_caps,
                Id::CapsScroll => c.capsules.scroll_enabled = !c.capsules.scroll_enabled,
                Id::CapsLoop => c.capsules.scroll_loop = !c.capsules.scroll_loop,
                Id::CapsSnap => c.capsules.scroll_snap = !c.capsules.scroll_snap,
                Id::CapsEdgeFade => c.capsules.scroll_edge_fade = !c.capsules.scroll_edge_fade,
                Id::CapsIndicator => c.capsules.scroll_indicator = !c.capsules.scroll_indicator,
                Id::CapsEdgePan => c.capsules.scroll_edge_pan = !c.capsules.scroll_edge_pan,
                Id::CapsCenterLock => c.capsules.center_lock = !c.capsules.center_lock,
                Id::CapsDimInactive => c.capsules.dim_inactive = !c.capsules.dim_inactive,
                Id::CapsTaper => c.capsules.carousel_taper = !c.capsules.carousel_taper,
                _ => {}
            });
            }
            // `click` handles readouts, which need a double-click.
            Hit::Slider(_) | Hit::Readout(_) => return Reply::None,
            Hit::SliderReset(id) => {
                self.pending_slider = None;
                self.slider_drag_raw = None;
                self.reset_slider(id, env);
                return Reply::Redraw;
            }
            Hit::Zone(k, z) => app::update_config(move |c| {
                if zone_of(c, k) == Some(z) {
                    return;
                }
                super::dnd::move_widget(c, k, z, None);
            }),
            // Customize stays open: its note goes once the two taskbars agree.
            Hit::Button(Id::TaskbarSettings) => app::defer(|| crate::sys::open("ms-settings:taskbar")),
            Hit::Button(Id::CustomDockAdd) => {
                app::update_config(|c| {
                    let n = c.custom_docks.len() + 1;
                    let mut id = format!("custom-{n}");
                    let mut k = n;
                    while c.custom_docks.iter().any(|d| d.id == id) {
                        k += 1;
                        id = format!("custom-{k}");
                    }
                    c.custom_docks.push(crate::config::CustomDockCfg {
                        id,
                        name: format!("Custom Dock {n}"),
                        ..Default::default()
                    });
                });
                return Reply::Redraw;
            }
            Hit::Button(Id::CustomDockDelete(idx)) => {
                app::update_config(move |c| {
                    if idx < c.custom_docks.len() {
                        c.custom_docks.remove(idx);
                    }
                });
                return Reply::Redraw;
            }
            Hit::Button(Id::CustomDockDuplicate(idx)) => {
                app::update_config(move |c| {
                    if let Some(src) = c.custom_docks.get(idx).cloned() {
                        let mut k = c.custom_docks.len() + 1;
                        let mut id = format!("custom-{k}");
                        while c.custom_docks.iter().any(|d| d.id == id) {
                            k += 1;
                            id = format!("custom-{k}");
                        }
                        c.custom_docks.insert(idx + 1, crate::config::CustomDockCfg {
                            id,
                            name: format!("{} (Copy)", src.name),
                            ..src
                        });
                    }
                });
                return Reply::Redraw;
            }
            Hit::Button(Id::CustomDockMoveUp(idx)) => {
                app::update_config(move |c| {
                    if idx > 0 && idx < c.custom_docks.len() {
                        c.custom_docks.swap(idx, idx - 1);
                    }
                });
                return Reply::Redraw;
            }
            Hit::Button(Id::CustomDockMoveDown(idx)) => {
                app::update_config(move |c| {
                    if idx + 1 < c.custom_docks.len() {
                        c.custom_docks.swap(idx, idx + 1);
                    }
                });
                return Reply::Redraw;
            }
            Hit::Button(Id::SupportEmail) => app::defer(|| crate::sys::open("mailto:support@cafetako.com")),
            Hit::Button(Id::SupportCoffee) => app::defer(|| crate::sys::open("https://buymeacoffee.com/cafetako")),
            Hit::Button(Id::PairedRepo) => app::defer(|| crate::sys::open(&format!("https://github.com/{}", crate::update::COMPANION_REPO))),
            Hit::Button(Id::PairedDownload) => crate::update::get_companion(),
            Hit::Button(Id::AdvRebuildGpu) => app::defer(app::recover_gpu),
            Hit::Button(Id::AdvRestoreTaskbar) => app::defer(crate::shell::taskbar::restore),
            Hit::Button(Id::AdvHideTaskbar) => app::defer(crate::shell::taskbar::hide),
            Hit::Button(Id::AdvOpenDataDir) => app::defer(|| crate::sys::open(&crate::config::data_dir().to_string_lossy())),
            Hit::Button(Id::AdvOpenLogFile) => app::defer(|| crate::sys::open(&crate::config::data_dir().join("suidock.log").to_string_lossy())),
            Hit::Button(Id::AdvClearThumbs) => {
                crate::shell::folders::clear_thumb_cache();
                crate::render::canvas::clear_bitmaps();
                return Reply::Redraw;
            }
            Hit::Button(Id::SettingsUndo) => app::defer(crate::settings_io::undo),
            Hit::Button(Id::AdvFactoryReset) => {
                let armed = self.adv_reset_armed.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(4));
                if armed {
                    self.adv_reset_armed = None;
                    crate::shell::folders::clear_thumb_cache();
                    crate::render::canvas::clear_bitmaps();
                    app::defer(crate::settings_io::reset);
                } else {
                    self.adv_reset_armed = Some(Instant::now());
                }
                return Reply::Redraw;
            }
            Hit::Button(id @ (Id::ClipsClear | Id::CalendarClear | Id::BinEmpty)) => {
                // Emptying the bin asks in Windows' own dialog when that is switched on.
                let windows_asks = id == Id::BinEmpty && env.cfg.opt::<crate::widgets::files::Opts>(Kind::RecycleBin.id()).confirm_empty;
                if !windows_asks && !self.is_armed(id) {
                    self.armed = Some((id, Instant::now()));
                    return Reply::Redraw;
                }
                self.armed = None;
                match id {
                    Id::ClipsClear => app::defer(crate::shell::clips::clear_unpinned),
                    Id::CalendarClear => app::defer(crate::widgets::calendar::clear_events),
                    _ => crate::widgets::files::empty_recycle_bin(windows_asks),
                }
                return Reply::Redraw;
            }
            Hit::Button(Id::CalendarImport) => app::defer(crate::widgets::calendar::pick_and_import),
            Hit::Button(Id::BinOpen) => app::defer(|| crate::sys::open("shell:RecycleBinFolder")),
            Hit::Button(Id::TaskViewOpen) => app::defer(crate::shell::vdesktop::task_view),
            Hit::Button(Id::WindowsSettings(k)) => {
                let uri = match k {
                    Kind::Wifi => "ms-settings:network-wifi",
                    Kind::Bluetooth => "ms-settings:bluetooth",
                    _ => "ms-settings:sound",
                };
                app::defer(move || crate::sys::open(uri));
            }
            Hit::Button(Id::FolderOpen(k)) => {
                let o: crate::widgets::files::Opts = env.cfg.opt(k.id());
                if let Some(dir) = crate::widgets::files::effective_dir(k, &o) {
                    app::defer(move || crate::sys::open(&dir.to_string_lossy()));
                }
            }
            Hit::Button(Id::StackFolderPick) => app::defer(|| {
                if let Some(p) = crate::shell::folders::pick_folder() {
                    let folder = p.to_string_lossy().into_owned();
                    app::update_config(move |c| {
                        let mut o: crate::widgets::files::Opts = c.opt(Kind::Stack.id());
                        o.folder = folder;
                        c.set_opt(Kind::Stack.id(), &o);
                    });
                }
            }),
            Hit::Button(Id::StackExtraAdd) => app::defer(|| {
                if let Some(p) = crate::shell::folders::pick_folder() {
                    let folder = p.to_string_lossy().into_owned();
                    app::update_config(move |c| {
                        let mut o: crate::widgets::files::Opts = c.opt(Kind::Stack.id());
                        if !o.extra_folders.contains(&folder) {
                            o.extra_folders.push(folder);
                        }
                        c.set_opt(Kind::Stack.id(), &o);
                    });
                }
            }),
            Hit::Button(Id::StackExtraClear) => app::update_config(|c| {
                let mut o: crate::widgets::files::Opts = c.opt(Kind::Stack.id());
                o.extra_folders.clear();
                c.set_opt(Kind::Stack.id(), &o);
            }),
            // A click in the middle of the desktop tiles switches desktops, so this asks the
            // widget's "Manage desktops" menu entry instead.
            Hit::Button(Id::WidgetPopup(Kind::VirtualDesktops)) => app::defer(|| {
                app::with(|a| {
                    let k = Kind::VirtualDesktops;
                    if a.dock.kinds().contains(&k) {
                        a.dock.widget_menu_pick(k, crate::widgets::vdesktop::MENU_MANAGE, &a.cfg);
                    } else if let Some(d) = a.extra.iter_mut().find(|d| d.kinds().contains(&k)) {
                        d.widget_menu_pick(k, crate::widgets::vdesktop::MENU_MANAGE, &a.cfg);
                    }
                });
            }),
            Hit::Button(Id::WidgetPopup(k)) => app::defer(move || {
                app::with(|a| {
                    if !a.dock.open_widget_popup(k, &a.cfg) {
                        for d in &mut a.extra {
                            if d.open_widget_popup(k, &a.cfg) {
                                break;
                            }
                        }
                    }
                });
            }),
            Hit::Button(Id::OpenBarSettings) => {
                self.close_modal();
                self.set_tab(Tab::Bar);
                return Reply::Redraw;
            }
            Hit::Button(Id::StartImagePick) => app::defer(crate::widgets::start_icon::pick),
            Hit::Button(Id::StartImageReset) => {
                crate::widgets::start_icon::clear_cache(Kind::Start);
                app::update_config(|c| {
                    let mut o: crate::widgets::start_icon::Opts = c.opt(Kind::Start.id());
                    o.image.clear();
                    c.set_opt(Kind::Start.id(), &o);
                });
            }
            Hit::Button(Id::TempImagePick) => app::defer(crate::widgets::start_icon::pick_temperature),
            Hit::Button(Id::TempImageReset) => {
                crate::widgets::start_icon::clear_cache(Kind::Temperature);
                app::update_config(|c| {
                    let mut o: crate::widgets::monitors::Opts = c.opt(Kind::Temperature.id());
                    o.temp_image.clear();
                    c.set_opt(Kind::Temperature.id(), &o);
                });
            }
            Hit::Button(Id::DesktopsImagePick) => app::defer(crate::widgets::start_icon::pick_desktops),
            Hit::Button(Id::DesktopsImageReset) => {
                crate::widgets::start_icon::clear_cache(Kind::VirtualDesktops);
                app::update_config(|c| {
                    let mut o: crate::widgets::vdesktop::Opts = c.opt(Kind::VirtualDesktops.id());
                    o.image.clear();
                    c.set_opt(Kind::VirtualDesktops.id(), &o);
                });
            }
            Hit::Button(Id::DownloadsFolderPick) => app::defer(|| {
                if let Some(p) = crate::shell::folders::pick_folder() {
                    let folder = p.to_string_lossy().into_owned();
                    app::update_config(move |c| {
                        let mut o: crate::widgets::files::Opts = c.opt(Kind::Downloads.id());
                        o.folder = folder;
                        c.set_opt(Kind::Downloads.id(), &o);
                    });
                }
            }),
            Hit::Button(Id::DownloadsFolderReset) => app::update_config(|c| {
                let mut o: crate::widgets::files::Opts = c.opt(Kind::Downloads.id());
                o.folder.clear();
                c.set_opt(Kind::Downloads.id(), &o);
            }),
            Hit::Button(Id::UpdateCheck) => {
                crate::update::check_now();
                return Reply::Redraw;
            }
            Hit::Button(Id::UpdateDownload) => {
                if let Some(rel) = self.update_status.release().cloned() {
                    crate::update::download(rel);
                }
                return Reply::Redraw;
            }
            Hit::Button(Id::UpdateInstall) => {
                if let Some(rel) = self.update_status.release().cloned() {
                    crate::update::install(rel);
                }
                return Reply::Redraw;
            }
            Hit::Button(Id::UpdateInstallReady) => {
                if let crate::update::Status::Ready(d) = &self.update_status {
                    crate::update::install_ready(d.clone());
                }
                return Reply::Redraw;
            }
            Hit::Button(Id::DevSimUpdateAvail) => {
                let rel = Self::sample_dev_release();
                self.update_notified_ver = Some(rel.version.clone());
                self.update_modal = Some(rel.clone());
                self.update_status.receive(crate::update::Status::Available(rel.clone()));
                crate::events::post(Event::Update(crate::update::Status::Available(rel)));
                return Reply::Redraw;
            }
            Hit::Button(Id::DevSimUpdateReady) => {
                let rel = Self::sample_dev_release();
                let dl = crate::update::Download {
                    release: rel,
                    path: std::env::temp_dir().join("SuiDock-99.0.0-dev-Setup.exe"),
                    sha256: "0".repeat(64),
                };
                self.update_status = crate::update::Status::Ready(dl.clone());
                crate::events::post(Event::Update(crate::update::Status::Ready(dl)));
                return Reply::Redraw;
            }
            Hit::Button(Id::DevSimUpdateFail) => {
                let rel = Self::sample_dev_release();
                let st = crate::update::Status::InstallFailed {
                    release: rel,
                    message: "Simulated install error (Dev preview)".into(),
                };
                self.update_status = st.clone();
                crate::events::post(Event::Update(st));
                return Reply::Redraw;
            }
            Hit::Button(Id::DevResetUpdate) => {
                self.update_modal = None;
                self.update_notified_ver = None;
                self.update_status = crate::update::Status::Idle;
                app::with(|a| a.update = crate::update::Status::Idle);
                app::update_config(|c| c.remove_update_widget());
                return Reply::Redraw;
            }
            Hit::Button(Id::DevResyncWindows) => {
                app::defer(|| {
                    app::sync_monitors();
                    app::redraw();
                });
                return Reply::Redraw;
            }
            Hit::Button(Id::DevReloadCfg) => {
                let loaded = crate::config::load();
                app::update_config(move |c| *c = loaded);
                return Reply::Redraw;
            }
            Hit::Button(Id::DevLogSnapshot) => {
                let c = env.cfg;
                crate::log(&format!(
                    "dev snapshot: style={:?} renderer={:?} live_glass={} update_mode={} pins={} widgets=({},{},{})",
                    c.style,
                    c.renderer,
                    c.live_glass,
                    c.update_mode,
                    c.pins.len(),
                    c.left.len(),
                    c.center.len(),
                    c.right.len()
                ));
                return Reply::Redraw;
            }
            Hit::Button(Id::DevRestart) => {
                if let Ok(exe) = std::env::current_exe() {
                    let pid = std::process::id().to_string();
                    let mut args = vec!["--after".to_string(), pid];
                    if crate::dev_mode() {
                        args.push("--dev".to_string());
                    }
                    let _ = std::process::Command::new(exe).args(args).spawn();
                    app::defer(|| unsafe { PostQuitMessage(0) });
                }
                return Reply::None;
            }
            Hit::Button(Id::SwitchToGlass) => app::update_config(|c| c.style = Style::LiquidGlass),
            Hit::Button(Id::GlassReset) => {
                self.last_glass_preset = None;
                app::update_config(|c| {
                    c.glass = GlassOverrides::default();
                    c.light_angle = -35.0;
                    c.glass_preset = None;
                });
            }
            Hit::Button(id) => {
                // File dialogs and quitting take focus, which closes this window anyway.
                match id {
                    Id::Export => app::defer(crate::settings_io::export),
                    Id::Import => app::defer(crate::settings_io::import),
                    Id::Quit => app::defer(|| unsafe { PostQuitMessage(0) }),
                    Id::Restart => app::defer(|| {
                        if crate::sys::start_successor() {
                            unsafe { PostQuitMessage(0) }
                        }
                    }),
                    _ => return Reply::None,
                }
                return Reply::Close;
            }
        }
        // The settings change lands after this message; the dock then redraws this window.
        Reply::Redraw
    }

    fn draw_side(&self, cv: &Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let s = Self::side(r);
        // Rounded on the card's left only: clip a wider rounded rect to the sidebar.
        cv.clip(s);
        cv.fill_rrect(Rect::new(s.x, s.y, s.w + 40.0, s.h), theme::RADIUS - 1.0, t.surface2);
        cv.unclip();
        cv.fill_rect(Rect::new(s.right(), r.y + 1.0, 1.0, r.h - 2.0), t.line);

        let mark = Rect::new(s.x + 18.0, s.y + 20.0, 34.0, 34.0);
        cv.app_mark(mark);
        cv.text("SuiDock", Rect::new(mark.right() + 12.0, mark.y - 1.0, s.w - 70.0, 19.0), ui::BODY + 1.0, 600, t.text, Align::Leading);
        cv.text("Customize", Rect::new(mark.right() + 12.0, mark.y + 17.0, s.w - 70.0, 16.0), ui::SMALL, 500, t.text3, Align::Leading);

        for (i, tr) in Self::entry_rects(r, env.cfg) {
            let group = &GROUPS[i];
            let page = self.entry_page(group, env.cfg);
            let on = page == self.tab;
            let hovered = self.hover == Some(Hit::Tab(page));
            if on {
                cv.fill_rrect(tr, theme::RADIUS_SM, t.accent_soft);
                cv.fill_rrect(Rect::new(tr.x + 1.0, tr.cy() - 8.0, 3.0, 16.0), 1.5, t.accent);
            } else if hovered {
                cv.fill_rrect(tr, theme::RADIUS_SM, t.surface3);
            }
            let (label, icon) = (group.name, group.icon);
            cv.icon(icon, tr.x + 22.0, tr.cy(), 18.0, if on { t.accent } else { t.text2 }, on);
            cv.text(label, Rect::new(tr.x + 42.0, tr.y, tr.w - 48.0, tr.h), ui::BODY, if on { 600 } else { 500 }, if on { t.text } else { t.text2 }, Align::Leading);
            if group.pages.iter().any(|(p, _)| *p == Tab::Updates) && self.update_waiting() {
                cv.fill_circle(tr.right() - 14.0, tr.cy(), 3.5, t.accent);
            }
        }

        let (div_y, max_off, view_h, outlines) = self.page_outlines(r, env);
        if !outlines.is_empty() {
            cv.fill_rect(Rect::new(s.x + 18.0, div_y, s.w - 36.0, 1.0), t.line);
            cv.text("On This Page", Rect::new(s.x + 20.0, div_y + 10.0, s.w - 40.0, 16.0), ui::SMALL, 600, t.text3, Align::Leading);
            let cur_off = self.scroll.offset;
            let active = if let Some(pick) = self.outline_pick.filter(|&p| p < outlines.len()) {
                pick
            } else if max_off > 0.5 && cur_off >= max_off - 2.0 {
                outlines.len() - 1
            } else {
                let reach = if max_off > 0.5 { (cur_off / max_off) * (view_h * 0.45) } else { 0.0 };
                outlines.iter().rposition(|(_, off, _)| *off <= cur_off + 24.0 + reach).unwrap_or(0)
            };
            for (i, &(title, _, or)) in outlines.iter().enumerate() {
                let on = i == active;
                let hovered = self.hover == Some(Hit::Outline(i));
                if on {
                    cv.fill_rrect(or, theme::RADIUS_SM, t.surface3);
                    cv.fill_rrect(Rect::new(or.x + 4.0, or.cy() - 5.0, 2.0, 10.0), 1.0, t.accent);
                } else if hovered {
                    cv.fill_rrect(or, theme::RADIUS_SM, t.surface3);
                }
                let fg = if on { t.text } else if hovered { t.text2 } else { t.text3 };
                cv.text(title, Rect::new(or.x + 14.0, or.y, or.w - 18.0, or.h), ui::SMALL, if on { 600 } else { 500 }, fg, Align::Leading);
            }
        }

        let foot = Rect::new(s.x + 18.0, s.bottom() - 36.0, s.w - 30.0, 20.0);
        cv.icon("check_circle", foot.x + 8.0, foot.cy(), 14.0, t.ok, false);
        cv.text("Changes apply instantly", Rect::new(foot.x + 22.0, foot.y, foot.w - 22.0, foot.h), ui::SMALL, 500, t.text3, Align::Leading);
    }

    /// Whether a changed control may take frames to reach its new place.
    fn glides(&self) -> bool {
        !self.motion_held && crate::sys::animations_enabled()
    }

    /// The highlight to draw now for a control that comes to rest at `to`.
    fn seg_pill(&self, key: SegKey, to: Option<ui::SegPill>) -> Option<ui::SegPill> {
        let mut segs = self.segs.borrow_mut();
        let found = segs.iter().position(|s| s.0 == key);
        let Some(to) = to else {
            if let Some(i) = found {
                segs.swap_remove(i);
            }
            return None;
        };
        let Some(i) = found else {
            segs.push((key, ui::SegAnim::new(to)));
            return Some(to);
        };
        segs[i].1.aim(to, self.glides());
        Some(segs[i].1.pill())
    }

    /// Animated visual state for a slider, creating or updating its spring entry.
    fn slider_state(&self, id: Option<Id>, value: f32, hovered: bool, active: bool) -> ui::SliderState {
        let Some(id) = id else {
            return ui::SliderState::at(value);
        };
        let mut sliders = self.sliders.borrow_mut();
        let animated = self.glides();
        if let Some((_, anim)) = sliders.iter_mut().find(|(k, _)| *k == id) {
            anim.aim(value, hovered, active, animated);
            anim.state()
        } else {
            let mut anim = ui::SliderAnim::new(value);
            anim.aim(value, hovered, active, animated);
            let state = anim.state();
            sliders.push((id, anim));
            state
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_row(&self, cv: &mut Canvas, row: Rect, label: &str, hint: Option<&str>, ctl: &Ctl, id: Option<Id>, disabled: bool, env: &Env) {
        let t = env.t;
        let hint = match ctl {
            Ctl::Multi(chips) => groups::note(chips, self.hover, hint),
            _ => hint,
        };
        // A group's chips light up one by one, not the whole row.
        let row_hover = !disabled && !matches!(ctl, Ctl::Multi(_)) && id.is_some_and(|id| matches!(self.hover, Some(Hit::Toggle(h)) if h == id));
        if row_hover {
            cv.fill_rect(row.inset(1.0, 0.5), t.surface2);
        }
        if disabled {
            cv.push_opacity(0.42);
        }
        let reserve = match ctl {
            Ctl::Seg(labels, _) => row.right() - seg_rect(row, labels, row.right() - 16.0, env).x,
            Ctl::IconSeg(items, _) => row.right() - icon_seg_rect(row, items, row.right() - 16.0, env).x,
            Ctl::Button { label, .. } => row.right() - button_rect(row, label, env).x,
            Ctl::Slider { .. } => row.right() - slider_reset_rect(row).x,
            Ctl::Toggle(_) => 68.0,
            Ctl::Chips(..) | Ctl::Swatches(..) | Ctl::Icons(..) | Ctl::ColorPicker { .. } | Ctl::Multi(_) | Ctl::Stops(..) => 0.0,
            Ctl::Buttons(actions) if groups::stacked(row.w, actions) => 0.0,
            Ctl::Buttons(actions) => groups::action_rects(row, actions, env).first().map_or(0.0, |r| row.right() - r.x),
            Ctl::NameField => 316.0,
            Ctl::Dropdown { .. } => row.right() - dropdown_rect(row).x,
            Ctl::Detail(d) => env.measure(d, Font::Text, ui::BODY, 500) + 28.0,
        };
        let lw = (row.w - 16.0 - reserve - 12.0).max(40.0);
        let editing = (!disabled).then(|| self.edit.as_ref().filter(|(edited, _)| id == Some(*edited))).flatten();
        let limits = editing.and_then(|(edited, _)| range(*edited)).map(|range| range.limits());
        let stacked = matches!(ctl, Ctl::Chips(..) | Ctl::Swatches(..) | Ctl::Icons(..) | Ctl::Multi(_) | Ctl::Stops(..));
        let label_col = if disabled { t.text2 } else { t.text };
        // Where the text ends: above the buttons when they are along the row's foot.
        let under = matches!(ctl, Ctl::Buttons(actions) if groups::stacked(row.w, actions));
        let text_end = row.bottom() - if under { groups::BUTTON_FOOT } else { 4.0 };
        match limits.as_deref().or(hint) {
            // The label sits above the choices instead of beside them.
            Some(h) if stacked => {
                cv.text(label, Rect::new(row.x + 16.0, row.y + 6.0, lw, 19.0), ui::BODY, 500, label_col, Align::Leading);
                cv.paragraph(h, Rect::new(row.x + 16.0, row.y + 24.0, lw, 20.0), ui::SMALL, 400, t.text3);
            }
            None if stacked => cv.text(label, Rect::new(row.x + 16.0, row.y + 6.0, lw, 19.0), ui::BODY, 500, label_col, Align::Leading),
            Some(h) => {
                let top = if row.h > ROW_H + 1.0 { row.y + 8.0 } else { row.cy() - 18.0 };
                cv.text(label, Rect::new(row.x + 16.0, top, lw, 19.0), ui::BODY, 500, label_col, Align::Leading);
                cv.paragraph(h, Rect::new(row.x + 16.0, top + 20.0, lw, (text_end - (top + 20.0)).max(17.0)), ui::SMALL, 400, t.text3);
            }
            None => cv.text(label, Rect::new(row.x + 16.0, row.y, lw, row.h), ui::BODY, 500, label_col, Align::Leading),
        }
        match ctl {
            Ctl::Chips(labels, sel) => {
                for (i, (r, text)) in pulse_page::row_chips(row, hint.is_some(), ctl, env).into_iter().zip(labels).enumerate() {
                    let on = *sel == Some(i);
                    let hovered = !disabled && id.is_some_and(|id| self.hover == Some(Hit::Seg(id, i)));
                    cv.fill_rrect(r, r.h / 2.0, if on { t.accent.a(0.22) } else if hovered { t.surface3 } else { t.surface2 });
                    cv.stroke_rrect(r.inset(0.5, 0.5), r.h / 2.0, if on { t.accent } else { t.line_strong }, 1.0);
                    cv.text(text, r.inset(8.0, 0.0), ui::BODY - 0.5, 500, if on { t.text } else { t.text2 }, Align::Center);
                }
            }
            Ctl::Icons(names, sel) => {
                for (i, (r, name)) in pulse_page::row_chips(row, hint.is_some(), ctl, env).into_iter().zip(names.iter()).enumerate() {
                    let on = *sel == Some(i);
                    let hovered = !disabled && id.is_some_and(|id| self.hover == Some(Hit::Seg(id, i)));
                    cv.fill_rrect(r, theme::RADIUS_SM, if on { t.accent.a(0.22) } else if hovered { t.surface3 } else { t.surface2 });
                    cv.stroke_rrect(r.inset(0.5, 0.5), theme::RADIUS_SM, if on { t.accent } else { t.line_strong }, 1.0);
                    cv.icon(name, r.cx(), r.cy(), 20.0, if on { t.text } else { t.text2 }, true);
                }
            }
            Ctl::Stops(colors, sel) => {
                for (i, (r, color)) in pulse_page::row_chips(row, hint.is_some(), ctl, env).into_iter().zip(colors).enumerate() {
                    let hovered = !disabled && id.is_some_and(|id| self.hover == Some(Hit::Seg(id, i)));
                    match color {
                        Some(color) => pulse_page::draw_swatch(cv, r, *color, *sel == i, hovered, env),
                        // Not set: an empty ring with its number.
                        None => {
                            let rad = r.w / 2.0 - 3.0;
                            cv.fill_circle(r.cx(), r.cy(), rad, if hovered { t.surface3 } else { t.surface2 });
                            cv.stroke_circle(r.cx(), r.cy(), rad, t.line_strong, 1.0);
                            if *sel == i {
                                cv.stroke_circle(r.cx(), r.cy(), r.w / 2.0 - 0.5, t.accent, 2.0);
                            }
                            cv.text(&(i + 1).to_string(), r, ui::SMALL, 600, t.text3, Align::Center);
                        }
                    }
                }
            }
            Ctl::Swatches(colours, sel) => {
                let rects = pulse_page::row_chips(row, hint.is_some(), ctl, env);
                for (i, (r, colour)) in rects.iter().zip(colours).enumerate() {
                    let hovered = !disabled && id.is_some_and(|id| self.hover == Some(Hit::Seg(id, i)));
                    pulse_page::draw_swatch(cv, *r, *colour, *sel == Some(i), hovered, env);
                }
                if let Some(&r) = rects.get(colours.len()) {
                    let open = !disabled && id.and_then(ColorTarget::from_swatch_id).is_some_and(|tgt| self.color_picker == Some(tgt));
                    let hovered = !disabled && id.is_some_and(|id| self.hover == Some(Hit::Seg(id, colours.len())));
                    let rad = r.w / 2.0 - 3.0;
                    cv.fill_circle(r.cx(), r.cy(), rad, if open { t.accent_soft } else { t.surface3 });
                    cv.stroke_circle(r.cx(), r.cy(), rad, t.line_strong, 1.0);
                    if open {
                        cv.stroke_circle(r.cx(), r.cy(), r.w / 2.0 - 0.5, t.accent, 2.0);
                    } else if hovered {
                        cv.stroke_circle(r.cx(), r.cy(), r.w / 2.0 - 0.5, t.line_strong, 1.5);
                    }
                    cv.icon("add", r.cx(), r.cy(), 15.0, if open { t.accent } else { t.text }, false);
                }
            }
            Ctl::ColorPicker { h, s, v, hex } => {
                let (sv, hue, info) = color_picker_rects(row);
                let pure = crate::dock::pulse::color::from_hsv(*h, 1.0, 1.0);
                if let Some(ink) = cv.gradient(Pt { x: sv.x, y: sv.y }, Pt { x: sv.right(), y: sv.y }, C::rgb(0xffffff), pure) {
                    cv.fill_rrect_ink(sv, theme::RADIUS_SM, &ink, 1.0);
                }
                if let Some(ink) = cv.gradient(Pt { x: sv.x, y: sv.y }, Pt { x: sv.x, y: sv.bottom() }, C::rgba(0x000000, 0.0), C::rgba(0x000000, 1.0)) {
                    cv.fill_rrect_ink(sv, theme::RADIUS_SM, &ink, 1.0);
                }
                cv.stroke_rrect(sv.inset(0.5, 0.5), theme::RADIUS_SM, t.line_strong, 1.0);
                let cx = sv.x + s.clamp(0.0, 1.0) * sv.w;
                let cy = sv.y + (1.0 - v.clamp(0.0, 1.0)) * sv.h;
                let cursor = Rect::new(cx - 6.0, cy - 6.0, 12.0, 12.0);
                cv.fill_rrect(cursor, 6.0, crate::dock::pulse::color::from_hsv(*h, *s, *v));
                cv.stroke_rrect(cursor, 6.0, C::rgb(0xffffff), 2.0);
                cv.stroke_rrect(cursor.inset(-1.0, -1.0), 7.0, C::rgba(0x000000, 0.5), 1.0);

                let stops = [
                    (0.0 / 6.0, C::rgb(0xff0000)),
                    (1.0 / 6.0, C::rgb(0xffff00)),
                    (2.0 / 6.0, C::rgb(0x00ff00)),
                    (3.0 / 6.0, C::rgb(0x00ffff)),
                    (4.0 / 6.0, C::rgb(0x0000ff)),
                    (5.0 / 6.0, C::rgb(0xff00ff)),
                    (1.0, C::rgb(0xff0000)),
                ];
                if let Some(ink) = cv.gradient_stops(Pt { x: hue.x, y: hue.y }, Pt { x: hue.x, y: hue.bottom() }, &stops) {
                    cv.fill_rrect_ink(hue, 6.0, &ink, 1.0);
                }
                cv.stroke_rrect(hue.inset(0.5, 0.5), 6.0, t.line_strong, 1.0);
                let hy = hue.y + (*h / 360.0).clamp(0.0, 1.0) * hue.h;
                let hthumb = Rect::new(hue.x - 2.0, hy - 4.0, hue.w + 4.0, 8.0);
                cv.fill_rrect(hthumb, 4.0, t.surface_solid);
                cv.stroke_rrect(hthumb, 4.0, t.text, 1.5);

                cv.fill_rrect(info, theme::RADIUS_SM, t.surface2);
                cv.stroke_rrect(info.inset(0.5, 0.5), theme::RADIUS_SM, t.line, 1.0);
                let preview = Rect::new(info.x + 12.0, info.y + 12.0, 38.0, 38.0);
                cv.fill_rrect(preview, theme::RADIUS_SM, crate::dock::pulse::color::from_hsv(*h, *s, *v));
                cv.stroke_rrect(preview.inset(0.5, 0.5), theme::RADIUS_SM, t.line_strong, 1.0);
                cv.text_font(&hex.to_uppercase(), Rect::new(preview.right() + 12.0, preview.y + 8.0, info.w - 70.0, 22.0), Font::Mono, ui::BODY, 600, t.text, Align::Leading);
                let hsv_txt = format!("H {:.0}° · S {:.0}% · V {:.0}%", h.round(), s * 100.0, v * 100.0);
                cv.text(&hsv_txt, Rect::new(info.x + 12.0, preview.bottom() + 14.0, info.w - 24.0, 18.0), ui::SMALL, 500, t.text3, Align::Leading);
            }
            Ctl::NameField => {
                if let Some(field) = &self.pulse.rename {
                    field.draw(cv, Rect::new(row.right() - 316.0, row.cy() - 15.0, 300.0, 30.0), "Name", true, env);
                }
            }
            Ctl::Seg(labels, sel) => {
                let sr = seg_rect(row, labels, row.right() - 16.0, env);
                let hv = if disabled {
                    None
                } else {
                    match (self.hover, id) {
                        (Some(Hit::Seg(h, i)), Some(id)) if h == id => Some(i),
                        _ => None,
                    }
                };
                let colour = sel.filter(|_| id == Some(Id::GlassPreset)).and_then(|i| {
                    [
                        C::rgb(0x3ba7ff), // Clear
                        C::rgb(0x7dd3fc), // Frost
                        C::rgb(0xa855f7), // Prism
                        C::rgb(0x525866), // Smoked
                        t.accent,         // Custom
                    ]
                    .get(i)
                    .copied()
                });
                let to = sel.map(|i| ui::SegPill::at(i, colour, env));
                let pill = match id {
                    Some(id) => self.seg_pill(SegKey::Row(id), to),
                    None => to,
                };
                ui::segmented(cv, sr, labels, pill, hv, env);
            }
            Ctl::IconSeg(items, sel) => {
                let sr = icon_seg_rect(row, items, row.right() - 16.0, env);
                let hv = if disabled {
                    None
                } else {
                    match (self.hover, id) {
                        (Some(Hit::Seg(h, i)), Some(id)) if h == id => Some(i),
                        _ => None,
                    }
                };
                let to = sel.map(|i| ui::SegPill::at(i, None, env));
                let pill = match id {
                    Some(id) => self.seg_pill(SegKey::Row(id), to),
                    None => to,
                };
                ui::segmented_icons(cv, sr, items, pill, hv, env);
            }
            Ctl::Toggle(on) => {
                ui::toggle(cv, toggle_rect(row), *on, env);
            }
            Ctl::Dropdown { value, open } => {
                let field = dropdown_rect(row);
                cv.fill_rrect(field, theme::RADIUS_SM, t.surface3);
                cv.stroke_rrect(field.inset(0.5, 0.5), theme::RADIUS_SM, if *open { t.accent } else { t.line_strong }, 1.0);
                cv.text(value, Rect::new(field.x + 10.0, field.y, field.w - 38.0, field.h), ui::BODY - 0.5, 500, t.text, Align::Leading);
                cv.icon(if *open { "expand_less" } else { "expand_more" }, field.right() - 16.0, field.cy(), 18.0, t.text2, false);
            }
            Ctl::Slider { value, readout } => {
                let reset_r = slider_reset_rect(row);
                let reset_hovered = !disabled && id.is_some_and(|id| self.hover == Some(Hit::SliderReset(id)));
                if reset_hovered {
                    cv.fill_rrect(reset_r, theme::RADIUS_SM, t.surface3);
                }
                cv.icon("restart_alt", reset_r.cx(), reset_r.cy(), 15.0, if reset_hovered { t.text } else { t.text3 }, false);
                let hovered = !disabled && id.is_some_and(|id| self.hover == Some(Hit::Slider(id)));
                let active = !disabled && id.is_some_and(|id| self.dragging == Some(id));
                let pending = self.pending_slider.filter(|(k, _)| Some(*k) == id).and_then(|(k, v)| range(k).map(|rg| (rg, v)));
                let base_val = pending.map_or(*value, |(rg, v)| rg.frac(v));
                let draw_val = if active {
                    self.slider_drag_raw.filter(|(k, _)| Some(*k) == id).map_or(base_val, |(_, raw)| raw)
                } else {
                    base_val
                };
                let state = self.slider_state(id, draw_val, hovered, active);
                ui::slider_styled(cv, slider_rect(row), state, None, env);
                let live_readout;
                let shown_readout: &str = match pending {
                    Some((rg, v)) => {
                        let d = rg.decimals as usize;
                        live_readout = if rg.percent {
                            format!("{}%", (v * 100.0).round() as i32)
                        } else {
                            format!("{:.d$}", v)
                        };
                        &live_readout
                    }
                    None => readout,
                };
                let rr = slider_readout_rect(row);
                let field = Rect::new(rr.x, rr.cy() - 13.0, rr.w, 26.0);
                match editing {
                    Some((_, edit)) => edit.draw(cv, field, env),
                    None => {
                        let hovered = !disabled && id.is_some_and(|id| self.hover == Some(Hit::Readout(id)));
                        if hovered {
                            cv.fill_rrect(field, theme::RADIUS_SM, t.surface3);
                        }
                        let text = Rect { w: rr.w - 6.0, ..rr };
                        cv.text_font(shown_readout, text, Font::Mono, ui::SMALL + 0.5, 500, if hovered { t.text } else { t.text2 }, Align::Trailing);
                    }
                }
            }
            Ctl::Button { label, icon, danger } => {
                let hovered = !disabled && id.is_some_and(|id| self.hover == Some(Hit::Button(id)));
                groups::draw_button(cv, button_rect(row, label, env), label, icon, *danger, hovered, env);
            }
            Ctl::Buttons(actions) => {
                for (r, a) in groups::action_rects(row, actions, env).into_iter().zip(actions) {
                    let hovered = !disabled && self.hover == Some(Hit::Button(a.id));
                    groups::draw_button(cv, r, a.label, a.icon, a.danger, hovered, env);
                }
            }
            Ctl::Multi(_) => groups::draw_chips(cv, row, ctl, self.hover.filter(|_| !disabled), env),
            Ctl::Detail(d) => {
                let font = if d.contains('+') || d.len() <= 4 { Font::Text } else { Font::Mono };
                let dw = env.measure(d, font, ui::BODY - 0.5, 500);
                if d.contains('+') || d == "Esc" {
                    // Key caps.
                    let cap = Rect::new(row.right() - 16.0 - dw - 18.0, row.cy() - 12.0, dw + 18.0, 24.0);
                    cv.fill_rrect(cap, 6.0, t.surface3);
                    cv.stroke_rrect(cap.inset(0.5, 0.5), 6.0, t.line_strong, 1.0);
                    cv.text(d, cap, ui::SMALL + 0.5, 600, t.text2, Align::Center);
                } else {
                    cv.text_font(d, Rect::new(row.right() - 16.0 - dw - 4.0, row.y, dw + 4.0, row.h), font, ui::BODY - 0.5, 500, t.text2, Align::Trailing);
                }
            }
        }
        if disabled {
            cv.pop_opacity();
        }
    }

    fn draw_output_list(&self, cv: &Canvas, list: Rect, choices: &[OutputChoice], env: &Env) {
        let t = env.t;
        // A few widening faint outlines stand in for a drop shadow.
        for i in 1..=4 {
            let grow = i as f32;
            cv.fill_rrect(Rect::new(list.x - grow, list.y - grow + 2.0, list.w + 2.0 * grow, list.h + 2.0 * grow), theme::RADIUS_MD + grow, C::rgb(0x000000).a(0.07));
        }
        cv.fill_rrect(list, theme::RADIUS_MD, t.surface_solid);
        cv.stroke_rrect(list.inset(0.5, 0.5), theme::RADIUS_MD, t.line_strong, 1.0);
        cv.clip(list.inset(1.0, LIST_PAD));
        for (i, c) in choices.iter().enumerate() {
            let row = Rect::new(list.x + LIST_PAD, list.y + LIST_PAD + i as f32 * OPTION_H - self.output_scroll, list.w - 2.0 * LIST_PAD, OPTION_H);
            if row.bottom() < list.y || row.y > list.bottom() {
                continue;
            }
            if c.on || self.hover == Some(Hit::Output(i)) {
                cv.fill_rrect(row.inset(0.0, 1.0), theme::RADIUS_SM, if c.on { t.surface3 } else { t.surface2 });
            }
            // Room at the end for the tick, and before it for the tag.
            let end = row.right() - if c.default { 92.0 } else { 36.0 };
            let x = row.x + 12.0;
            let weight = if c.on { 600 } else { 500 };
            let label_w = env.measure(&c.label, Font::Text, ui::BODY, weight).min(end - x);
            cv.text(&c.label, Rect::new(x, row.y, label_w + 2.0, row.h), ui::BODY, weight, t.text, Align::Leading);
            let note_x = x + label_w + 10.0;
            if !c.note.is_empty() && end - note_x > 30.0 {
                cv.text(&c.note, Rect::new(note_x, row.y, end - note_x, row.h), ui::SMALL, 400, t.text3, Align::Leading);
            }
            if c.default {
                cv.text("Default", Rect::new(row.right() - 88.0, row.y, 52.0, row.h), ui::SMALL, 500, t.text3, Align::Trailing);
            }
            if c.on {
                cv.icon("check", row.right() - 18.0, row.cy(), 18.0, t.accent, false);
            }
        }
        cv.unclip();
        let overflow = list_overflow(list, choices.len());
        if overflow > 0.0 {
            let track = list.h - 2.0 * LIST_PAD;
            let thumb = (track * list.h / (list.h + overflow)).max(20.0);
            let y = list.y + LIST_PAD + (track - thumb) * self.output_scroll / overflow;
            cv.fill_rrect(Rect::new(list.right() - 5.0, y, 3.0, thumb), 1.5, t.line_strong);
        }
    }

    fn draw_styles(&self, cv: &Canvas, r: Rect, sel: Option<usize>, env: &Env) {
        self.styles_visible.set(true);
        let t = env.t;
        let motion = self.win_motion;
        let phase = if motion { self.style_epoch.elapsed().as_secs_f32() } else { 0.0 };
        let app_colors = [t.accent, C::rgb(0x38bdf8), C::rgb(0xa78bfa), C::rgb(0x34d399)];

        for (i, tr) in style_tiles(r) {
            let (style, name) = STYLES[i];
            let on = sel == Some(i);
            let hovered = self.hover == Some(Hit::Style(i));
            let boost = self.style_hover[i];
            cv.fill_rrect(tr, theme::RADIUS_MD, if hovered { t.surface3 } else { t.surface2 });
            if on {
                cv.stroke_rrect(tr.inset(1.0, 1.0), theme::RADIUS_MD - 1.0, t.accent, 2.0);
            } else {
                cv.stroke_rrect(tr.inset(0.5, 0.5), theme::RADIUS_MD, t.line, 1.0);
            }

            // Preview: a live miniature desktop wallpaper with drifting light orbs and a dock in that style.
            let pv = Rect::new(tr.x + 8.0, tr.y + 8.0, tr.w - 16.0, 48.0);
            cv.clip(pv);
            let top_c = C::rgb(0x101c34);
            let mid_c = t.accent.lerp(C::rgb(0x1b335c), if t.dark { 0.52 } else { 0.30 });
            let bot_c = C::rgb(0x271d46);
            if let Some(bg_ink) = cv.gradient_stops(
                Pt { x: pv.x, y: pv.y },
                Pt { x: pv.right(), y: pv.bottom() },
                &[(0.0, top_c), (0.55, mid_c), (1.0, bot_c)],
            ) {
                cv.fill_rrect_ink(pv, 7.0, &bg_ink, 1.0);
            } else {
                cv.fill_rrect(pv, 7.0, mid_c);
            }

            // Drifting ambient orbs behind the dock so glass translucency is clearly visible.
            let p = phase + i as f32 * 0.7;
            let orb1_x = pv.x + pv.w * (0.28 + 0.14 * (p * 0.65).sin());
            let orb1_y = pv.y + pv.h * (0.42 + 0.18 * (p * 0.85).cos());
            let orb2_x = pv.x + pv.w * (0.72 + 0.14 * (p * 0.55 + 1.4).cos());
            let orb2_y = pv.y + pv.h * (0.52 + 0.18 * (p * 0.75 + 0.9).sin());
            cv.fill_circle(orb1_x, orb1_y, 13.0, t.accent.a(0.32));
            cv.fill_circle(orb2_x, orb2_y, 11.0, C::rgb(0xf472b6).a(0.24));
            cv.fill_circle(pv.cx() + 8.0 * (p * 0.4).sin(), pv.bottom() - 8.0, 14.0, C::rgb(0x38bdf8).a(0.20));

            let g = theme::glass(style, t.dark);
            let lift = boost * 1.6;
            let bar = Rect::new(pv.x + 6.0, pv.bottom() - 18.0 - lift, pv.w - 12.0, 13.0);
            let (fill, rim, is_light) = match style {
                Style::LiquidGlass => (C::rgba(0xffffff, 0.22 + 0.08 * boost), C::rgba(0xffffff, 0.74), false),
                Style::Midnight => (g.tint.a(0.76), C::rgba(0xffffff, 0.32 + 0.12 * boost), false),
                Style::Black => (g.tint, C::rgba(0xffffff, 0.22 + 0.08 * boost), false),
                Style::White => (g.tint, C::rgba(0x0f172a, 0.14), true),
            };

            // Sweeping diagonal sheen across the dock surface.
            let sweep = ((phase * 0.35 + i as f32 * 0.22).fract()) * (bar.w + 48.0) - 24.0;
            let sheen_alpha = if g.solid { 0.10 } else { 0.26 + 0.10 * boost };
            let sheen = cv.gradient_stops(
                Pt { x: bar.x + sweep - 18.0, y: bar.y },
                Pt { x: bar.x + sweep + 18.0, y: bar.bottom() },
                &[
                    (0.0, C::rgba(0xffffff, 0.0)),
                    (0.5, C::rgba(0xffffff, sheen_alpha)),
                    (1.0, C::rgba(0xffffff, 0.0)),
                ],
            );

            let draw_dock_piece = |cap: Rect| {
                cv.fill_rrect(Rect::new(cap.x, cap.y + 1.5, cap.w, cap.h), 6.5, C::rgba(0x000000, 0.28));
                cv.fill_rrect(cap, 6.5, fill);
                if let Some(ref s) = sheen {
                    cv.fill_rrect_ink(cap, 6.5, s, 1.0);
                }
                cv.stroke_rrect(cap.inset(0.5, 0.5), 6.0, rim, 1.0);
            };

            let center_rect = if g.capsules {
                let gap = 3.5;
                let usable = bar.w - gap * 2.0;
                let lw = (usable * 0.18).round();
                let rw = (usable * 0.26).round();
                let cw = usable - lw - rw;
                let left = Rect::new(bar.x, bar.y, lw, bar.h);
                let center = Rect::new(left.right() + gap, bar.y, cw, bar.h);
                let right = Rect::new(center.right() + gap, bar.y, rw, bar.h);
                draw_dock_piece(left);
                draw_dock_piece(center);
                draw_dock_piece(right);

                // Start dot on left capsule, tray dots on right capsule.
                let dot_c = if is_light { C::rgba(0x0f172a, 0.55) } else { C::rgba(0xffffff, 0.72) };
                cv.fill_circle(left.cx(), left.cy(), 2.2, t.accent);
                cv.fill_circle(right.cx() - 4.0, right.cy(), 1.5, dot_c);
                cv.fill_circle(right.cx() + 3.0, right.cy(), 1.5, dot_c);
                center
            } else {
                draw_dock_piece(bar);
                let dot_c = if is_light { C::rgba(0x0f172a, 0.45) } else { C::rgba(0xffffff, 0.55) };
                cv.fill_circle(bar.x + 8.0, bar.cy(), 2.2, t.accent);
                cv.fill_circle(bar.right() - 8.0, bar.cy(), 1.5, dot_c);
                Rect::new(bar.x + 16.0, bar.y, bar.w - 32.0, bar.h)
            };

            // Miniature app icon tiles inside the center dock area, with a gentle hover wave.
            let icon_s = 5.5;
            let icon_gap = 2.5;
            let total_w = app_colors.len() as f32 * icon_s + (app_colors.len() - 1) as f32 * icon_gap;
            let mut ix = center_rect.cx() - total_w * 0.5;
            for (k, &ac) in app_colors.iter().enumerate() {
                let wave = if motion && boost > 0.01 {
                    ((phase * 4.2 + k as f32 * 0.85).sin() * 0.5 + 0.5) * boost * 1.4
                } else {
                    0.0
                };
                let ir = Rect::new(ix, center_rect.cy() - icon_s * 0.5 - 0.5 - wave, icon_s, icon_s);
                cv.fill_rrect(ir, 1.8, ac);
                if k == 0 {
                    cv.fill_circle(ir.cx(), center_rect.bottom() - 2.0, 1.0, if is_light { t.accent } else { C::rgb(0xffffff) });
                }
                ix += icon_s + icon_gap;
            }

            cv.unclip();
            cv.stroke_rrect(pv.inset(0.5, 0.5), 7.0, C::rgba(0xffffff, 0.16), 1.0);

            let lr = Rect::new(tr.x + 4.0, pv.bottom() + 6.0, tr.w - 8.0, tr.bottom() - pv.bottom() - 12.0);
            cv.text(name, lr, ui::SMALL + 0.5, if on { 600 } else { 500 }, if on { t.accent } else { t.text2 }, Align::Center);
        }
    }

    fn draw_hero(&self, cv: &Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let mark = Rect::new(r.x, r.y + 4.0, 52.0, 52.0);
        cv.app_mark(mark);
        let x = mark.right() + 16.0;
        cv.text("SuiDock", Rect::new(x, r.y + 6.0, r.w - 70.0, 26.0), 20.0, 700, t.text, Align::Leading);
        let ver = format!("Version {}  ·  A local-only dock: nothing leaves your PC", env!("CARGO_PKG_VERSION"));
        cv.text(&ver, Rect::new(x, r.y + 32.0, r.w - 70.0, 20.0), ui::SMALL + 0.5, 400, t.text3, Align::Leading);
    }

    fn draw_gallery_header(&self, cv: &Canvas, base: Rect, env: &Env) {
        let t = env.t;
        let sr = Self::gallery_search_rect(base, env.cfg, env);
        self.query.draw(cv, sr, "Search widgets...", true, env);
        if !self.query.text.is_empty() {
            let clr = Self::gallery_clear_rect(base, env.cfg, env);
            ui::icon_button(cv, clr, "close", false, self.hover == Some(Hit::ClearQuery), env);
        }
        let cr = Self::gallery_count_rect(base, env.cfg, env);
        let n = env.cfg.left.len() + env.cfg.center.len() + env.cfg.right.len();
        cv.fill_rrect(cr, cr.h / 2.0, t.accent_soft);
        cv.text(&format!("{n} on dock"), cr, ui::SMALL, 600, t.accent, Align::Center);

        let (tabs, _) = Self::gallery_tabs(base, env);
        for (i, tr) in tabs {
            let active = self.widget_cat == i;
            let hovered = self.hover == Some(Hit::Cat(i));
            let (bg, border, fg, wt) = if active {
                (t.accent_soft, t.accent, t.accent, 600)
            } else if hovered {
                (t.surface3, t.line_strong, t.text, 500)
            } else {
                (t.surface2, t.line, t.text2, 500)
            };
            cv.fill_rrect(tr, tr.h / 2.0, bg);
            cv.stroke_rrect(tr.inset(0.5, 0.5), tr.h / 2.0, border, 1.0);
            cv.text(WIDGET_CATS[i].label(), tr, ui::SMALL, wt, fg, Align::Center);
        }
    }

    fn draw_widget_card(&self, cv: &Canvas, card: Rect, k: Kind, env: &Env) {
        let t = env.t;
        let zone = zone_of(env.cfg, k);
        let on = on_any_dock(env.cfg, k);
        let card_hover = self.hover == Some(Hit::Card(k));
        let bg = if !on && card_hover { t.surface3 } else { t.surface2 };
        cv.fill_rrect(card, theme::RADIUS_MD, bg);
        if on {
            cv.stroke_rrect(card.inset(0.75, 0.75), theme::RADIUS_MD, t.accent, 1.5);
        } else {
            cv.stroke_rrect(card.inset(0.5, 0.5), theme::RADIUS_MD, if card_hover { t.line_strong } else { t.line }, 1.0);
        }

        // Icon badge.
        let badge = Rect::new(card.x + 12.0, card.y + 12.0, 36.0, 36.0);
        cv.fill_rrect(badge, theme::RADIUS_SM, if on { t.accent_soft } else { t.surface3 });
        cv.icon(widget_icon(k), badge.cx(), badge.cy(), 20.0, if on { t.accent } else { t.text2 }, on);

        // Title beside badge + full-width wrapped description below header.
        let has_cfg = widget_has_settings(k);
        let right_reserve = match (on, has_cfg) {
            (true, true) => 62.0,
            (true, false) => 36.0,
            (false, true) => 86.0,
            (false, false) => 58.0,
        };
        let tx = badge.right() + 10.0;
        let tw = (card.right() - right_reserve - tx).max(40.0);
        cv.text(k.name(), Rect::new(tx, card.y + 19.0, tw, 20.0), ui::BODY, 600, t.text, Align::Leading);
        let desc_h = if on { (card_zone_rect(card).y - (card.y + 52.0) - 4.0).max(28.0) } else { (card.bottom() - (card.y + 52.0) - 10.0).max(32.0) };
        cv.paragraph(widget_desc(k), Rect::new(card.x + 12.0, card.y + 52.0, card.w - 24.0, desc_h), ui::SMALL, 400, t.text3);

        if has_cfg {
            let sr = card_settings_rect(card, on);
            let sr_hover = self.hover == Some(Hit::WidgetSettings(k));
            if sr_hover {
                cv.fill_rrect(sr, sr.h / 2.0, t.accent_soft);
            }
            cv.icon("tune", sr.cx(), sr.cy(), 15.0, if sr_hover { t.accent } else { t.text3 }, false);
        }

        // A widget on an inline custom dock is on the dock too, with no main zone picked.
        // Drawing "+ Add" for it would land on the settings button.
        if on {
            let rm = card_remove_rect(card);
            let rm_hover = self.hover == Some(Hit::RemoveCard(k));
            if rm_hover {
                cv.fill_rrect(rm, rm.h / 2.0, t.danger.a(0.16));
            }
            cv.icon("close", rm.cx(), rm.cy(), 15.0, if rm_hover { t.danger } else { t.text3 }, false);
            let zr = card_zone_rect(card);
            let hv = match self.hover {
                Some(Hit::Zone(hk, zi)) if hk == k => Some(zi),
                _ => None,
            };
            let pill = self.seg_pill(SegKey::Zone(k), zone.map(|z| ui::SegPill::at(z, None, env)));
            ui::segmented(cv, zr, &ZONES, pill, hv, env);
        } else {
            let add_r = Rect::new(card.right() - 56.0, card.y + 12.0, 44.0, 22.0);
            let (abg, afg) = if card_hover { (t.accent, t.on_accent) } else { (t.surface3, t.text2) };
            cv.fill_rrect(add_r, add_r.h / 2.0, abg);
            cv.text("+ Add", add_r, ui::SMALL, 600, afg, Align::Center);

            let fy = card.bottom() - 32.0;
            cv.text(k.group(), Rect::new(card.x + 12.0, fy, 100.0, 20.0), ui::SMALL, 500, t.text3, Align::Leading);
            if card_hover {
                cv.text("Click or drag", Rect::new(card.right() - 104.0, fy, 92.0, 20.0), ui::SMALL, 500, t.accent, Align::Trailing);
            }
        }
    }

    /// The card being dragged is left behind as a faded outline.
    fn draw_lifted_card(cv: &Canvas, card: Rect, env: &Env) {
        cv.fill_rrect(card, theme::RADIUS_MD, env.t.surface_solid.a(0.72));
        cv.stroke_rrect(card.inset(0.75, 0.75), theme::RADIUS_MD, env.t.accent.a(0.7), 1.5);
    }

    fn track_rect(r: Rect, v: Rect) -> Rect {
        Rect::new(r.right() - 9.0, v.y + 2.0, 4.0, v.h - 4.0)
    }

    fn active_items(&self, r: Rect, env: &Env) -> Vec<Item> {
        match self.modal {
            Some(k) => self.build_modal(k, r, env).1.items,
            None => self.build(r, env).items,
        }
    }

    fn slider_row_info(&self, id: Id, r: Rect, env: &Env) -> Option<(Rect, f32)> {
        self.active_items(r, env).into_iter().find_map(|it| match it {
            Item::Row { r: row, ctl: Ctl::Slider { value, .. }, id: Some(row_id), disabled: false, .. } if row_id == id => {
                Some((slider_rect(row), value))
            }
            _ => None,
        })
    }

    fn prune_slider_initials(&mut self) {
        self.slider_initials.retain(|(_, _, t)| t.elapsed() < SLIDER_INITIAL_TTL);
    }

    fn record_slider_initial(&mut self, id: Id, val: f32) {
        self.prune_slider_initials();
        if !self.slider_initials.iter().any(|(k, _, _)| *k == id) {
            self.slider_initials.push((id, val, Instant::now()));
        }
    }

    fn take_slider_initial(&mut self, id: Id) -> Option<f32> {
        self.prune_slider_initials();
        let idx = self.slider_initials.iter().position(|(k, _, _)| *k == id)?;
        Some(self.slider_initials.swap_remove(idx).1)
    }

    fn reset_slider(&mut self, id: Id, env: &Env) {
        if let Some(init_val) = self.take_slider_initial(id) {
            self.commit_slider_value(id, init_val);
            return;
        }
        if matches!(id, Id::PulseKnob(_) | Id::PulseHsv(..)) {
            pulse_page::reset_slider(&self.pulse, id, env.cfg);
            return;
        }
        let modal = self.modal;
        let hover_preset = self.last_hover_preset;
        let glass_preset = self.last_glass_preset;
        app::update_config(move |c| reset_slider_config(c, id, modal, hover_preset, glass_preset));
    }

    fn commit_picker(&mut self) -> bool {
        if !std::mem::take(&mut self.picker_dirty) {
            return false;
        }
        if let Some((target, h, s, v)) = self.picker_hsv {
            let c = crate::dock::pulse::color::from_hsv(h, s, v);
            let hex = pulse_page::hex_of(c);
            app::update_config(move |cfg| target.write(cfg, hex));
            return true;
        }
        false
    }

    fn commit_slider_value(&self, id: Id, val: f32) {
        if let Id::MonitorWarnThreshold(k) = id {
            app::update_config(move |c| {
                let mut o = c.opt::<crate::widgets::monitors::Opts>(k.id());
                o.warn_threshold = val;
                c.set_opt(k.id(), &o);
            });
            return;
        }
        if let Id::FilesMaxItems(k) = id {
            app::update_config(move |c| {
                let mut o = c.opt::<crate::widgets::files::Opts>(k.id());
                o.max_items = val.round() as usize;
                c.set_opt(k.id(), &o);
            });
            return;
        }
        set_slider(id, val);
    }

    fn commit_slider(&mut self) -> bool {
        let Some((id, val)) = self.pending_slider.take() else {
            return false;
        };
        self.commit_slider_value(id, val);
        true
    }

    fn is_armed(&self, id: Id) -> bool {
        self.armed.is_some_and(|(armed, at)| armed == id && at.elapsed() < ARM_TIME)
    }

    /// Keeps the sliders of a preset row out while one is used, even when it passes through
    /// one of the preset's own values.
    fn hold_open(&mut self, id: Id) {
        if let Some(p) = Preset::of_slider(id) {
            if !self.custom_open.contains(&p) {
                self.custom_open.push(p);
            }
        }
    }

    fn apply_slider(&mut self, id: Id, at: Pt, r: Rect, env: &Env) -> Reply {
        if let Id::PickerSv(target) | Id::PickerHue(target) = id {
            let row = self.active_items(r, env).into_iter().find_map(|it| match it {
                Item::Row { r: row, id: Some(row_id), .. } if row_id == Id::PickerSv(target) => Some(row),
                _ => None,
            });
            let Some(row) = row else { return Reply::None };
            let (sv, hue, _) = color_picker_rects(row);
            let (mut h, mut s, mut v) = self
                .picker_hsv
                .filter(|p| p.0 == target)
                .map(|p| (p.1, p.2, p.3))
                .unwrap_or_else(|| crate::dock::pulse::color::to_hsv(target.read(env.cfg)));
            match id {
                Id::PickerSv(_) => {
                    s = ((at.x - sv.x) / sv.w).clamp(0.0, 1.0);
                    v = (1.0 - (at.y - sv.y) / sv.h).clamp(0.0, 1.0);
                }
                Id::PickerHue(_) => {
                    h = ((at.y - hue.y) / hue.h).clamp(0.0, 1.0) * 359.0;
                }
                _ => {}
            }
            self.picker_hsv = Some((target, h, s, v));
            self.picker_dirty = true;
            return Reply::Redraw;
        }
        let Some((sr, cur_frac)) = self.slider_row_info(id, r, env) else {
            return Reply::None;
        };
        self.hold_open(id);
        let Some(range) = range(id) else {
            return Reply::None;
        };
        let cur_val = range.min + cur_frac * (range.max - range.min);
        self.record_slider_initial(id, cur_val);
        let raw_norm = ui::slider_raw_value(sr, at, false);
        let prev_raw = self.slider_drag_raw;
        let prev_pending = self.pending_slider;
        self.slider_drag_raw = Some((id, raw_norm));
        let raw = range.min + raw_norm.clamp(0.0, 1.0) * (range.max - range.min);
        let val = ((raw / range.step).round() * range.step).clamp(range.min, range.max);
        self.pending_slider = Some((id, val));
        Reply::redraw(prev_raw != self.slider_drag_raw || prev_pending != self.pending_slider)
    }

    /// Opens the number editor over a slider's readout.
    fn start_edit(&mut self, id: Id, r: Rect, env: &Env) -> Reply {
        if let Some((_, cur_frac)) = self.slider_row_info(id, r, env) {
            if let Some(rg) = range(id) {
                let cur_val = rg.min + cur_frac * (rg.max - rg.min);
                self.record_slider_initial(id, cur_val);
            }
        }
        let readout = self.active_items(r, env).into_iter().find_map(|it| match it {
            Item::Row { ctl: Ctl::Slider { readout, .. }, id: Some(row_id), disabled: false, .. } if row_id == id => Some(readout),
            _ => None,
        });
        let Some(readout) = readout else {
            return Reply::None;
        };
        self.hold_open(id);
        self.edit = Some((id, ui::NumberEdit::new(&readout)));
        Reply::Redraw
    }

fn sample_dev_release() -> crate::update::Release {
    crate::update::Release {
        version: "99.0.0-dev".into(),
        setup_url: String::new(),
        setup_name: "SuiDock-99.0.0-dev-Setup.exe".into(),
        sums_url: String::new(),
        notes: "### What's new in v99.0.0-dev\n- Simulated update preview triggered from the Dev tab.\n- Drag-to-rearrange for unpinned application windows.\n- Animated Style preview cards and silent /UPDATE restart.".into(),
    }
}

    fn update_modal_rect(r: Rect) -> Rect {
        let w = (r.w - 80.0).clamp(320.0, 440.0);
        let h = (r.h - 80.0).clamp(240.0, 310.0);
        Rect::new(r.cx() - w * 0.5, r.cy() - h * 0.5, w, h)
    }

    fn update_modal_buttons(card: Rect) -> (Rect, Rect, Rect) {
        let bh = 32.0;
        let by = card.bottom() - bh - 18.0;
        let install_w = 136.0;
        let updates_w = 104.0;
        let later_w = 72.0;
        let install_r = Rect::new(card.right() - 20.0 - install_w, by, install_w, bh);
        let updates_r = Rect::new(install_r.x - 8.0 - updates_w, by, updates_w, bh);
        let later_r = Rect::new(updates_r.x - 8.0 - later_w, by, later_w, bh);
        (install_r, updates_r, later_r)
    }

    fn draw_update_modal(&self, cv: &Canvas, r: Rect, rel: &crate::update::Release, env: &Env) {
        let t = env.t;
        cv.fill_rrect(r, theme::RADIUS, C::rgba(0x000000, if t.dark { 0.55 } else { 0.32 }));
        let card = Self::update_modal_rect(r);
        for i in 1..=3 {
            let g = i as f32 * 4.0;
            cv.fill_rrect(
                Rect::new(card.x - g, card.y - g + 4.0, card.w + 2.0 * g, card.h + 2.0 * g),
                theme::RADIUS + g,
                C::rgba(0x000000, if t.dark { 0.14 } else { 0.06 }),
            );
        }
        cv.fill_rrect(card, theme::RADIUS, t.surface_solid);
        cv.stroke_rrect(card.inset(0.5, 0.5), theme::RADIUS, t.line_strong, 1.0);

        let badge = Rect::new(card.x + 20.0, card.y + 18.0, 36.0, 36.0);
        cv.fill_rrect(badge, theme::RADIUS_SM, t.accent_soft);
        cv.icon("download", badge.cx(), badge.cy(), 20.0, t.accent, true);
        let tx = badge.right() + 12.0;
        let tw = (card.right() - 52.0 - tx).max(40.0);
        cv.text("Update available", Rect::new(tx, card.y + 17.0, tw, 20.0), ui::BODY + 1.0, 600, t.text, Align::Leading);
        cv.text(
            &format!("SuiDock v{} is available (current v{})", rel.version, env!("CARGO_PKG_VERSION")),
            Rect::new(tx, card.y + 38.0, tw, 18.0),
            ui::SMALL,
            400,
            t.text3,
            Align::Leading,
        );
        ui::icon_button(cv, Self::modal_close_rect(card), "close", false, self.hover == Some(Hit::UpdateModalClose), env);

        let notes_box = Rect::new(card.x + 20.0, card.y + 68.0, card.w - 40.0, card.h - 134.0);
        cv.fill_rrect(notes_box, theme::RADIUS_MD, t.surface2);
        cv.stroke_rrect(notes_box.inset(0.5, 0.5), theme::RADIUS_MD, t.line, 1.0);
        let notes_text = if rel.notes.trim().is_empty() {
            "A new version of SuiDock is ready to download and install."
        } else {
            rel.notes.trim()
        };
        let parsed = parse_note_lines(notes_text, (notes_box.w - 32.0).max(80.0), env);
        let content_area = notes_box.inset(0.0, 8.0);
        cv.clip(content_area);
        let mut ny = content_area.y;
        for line in &parsed {
            let lh = if line.heading { 22.0 } else { 20.0 };
            if ny + lh > content_area.bottom() + 2.0 {
                break;
            }
            if line.heading && ny > content_area.y {
                ny += 2.0;
            }
            draw_note_line(cv, Rect::new(notes_box.x, ny, notes_box.w, lh), &line.text, line.heading, line.bullet, env);
            ny += lh;
        }
        cv.unclip();

        let (install_r, updates_r, later_r) = Self::update_modal_buttons(card);
        let draw_btn = |br: Rect, label: &str, primary: bool, hovered: bool| {
            let bg = if primary {
                if hovered { t.accent.lerp(C::rgb(0xffffff), 0.15) } else { t.accent }
            } else if hovered {
                t.surface3
            } else {
                t.surface2
            };
            let fg = if primary { C::rgb(0xffffff) } else { t.text2 };
            cv.fill_rrect(br, theme::RADIUS_SM, bg);
            if !primary {
                cv.stroke_rrect(br.inset(0.5, 0.5), theme::RADIUS_SM, t.line, 1.0);
            }
            cv.text(label, br, ui::SMALL, 600, fg, Align::Center);
        };
        draw_btn(later_r, "Later", false, self.hover == Some(Hit::UpdateModalClose));
        draw_btn(updates_r, "Open Updates", false, self.hover == Some(Hit::UpdateModalUpdates));
        draw_btn(install_r, "Install & restart", true, self.hover == Some(Hit::UpdateModalInstall));
    }

    fn draw_modal(&self, cv: &mut Canvas, r: Rect, k: Kind, env: &Env) {
        let t = env.t;
        cv.fill_rrect(r, theme::RADIUS, C::rgba(0x000000, if t.dark { 0.55 } else { 0.32 }));
        let (card, b) = self.build_modal(k, r, env);
        for i in 1..=3 {
            let g = i as f32 * 4.0;
            cv.fill_rrect(
                Rect::new(card.x - g, card.y - g + 4.0, card.w + 2.0 * g, card.h + 2.0 * g),
                theme::RADIUS + g,
                C::rgba(0x000000, if t.dark { 0.14 } else { 0.06 }),
            );
        }
        cv.fill_rrect(card, theme::RADIUS, t.surface_solid);
        cv.stroke_rrect(card.inset(0.5, 0.5), theme::RADIUS, t.line_strong, 1.0);

        let badge = Rect::new(card.x + 20.0, card.y + 16.0, 36.0, 36.0);
        cv.fill_rrect(badge, theme::RADIUS_SM, t.accent_soft);
        cv.icon(widget_icon(k), badge.cx(), badge.cy(), 20.0, t.accent, true);
        let tx = badge.right() + 12.0;
        let tw = (card.right() - 52.0 - tx).max(40.0);
        cv.text(k.name(), Rect::new(tx, card.y + 15.0, tw, 20.0), ui::BODY + 1.0, 600, t.text, Align::Leading);
        cv.paragraph(widget_desc(k), Rect::new(tx, card.y + 35.0, tw, 24.0), ui::SMALL, 400, t.text3);

        self.draw_modal_stage(cv, Self::modal_stage(card, env), k, env);
        let sw = Self::modal_switcher_rect(card, env);
        let sw_sel = if self.modal_tab == ModalTab::Options { 0 } else { 1 };
        let sw_hover = match self.hover {
            Some(Hit::ModalTab(t)) => Some(if t == ModalTab::Options { 0 } else { 1 }),
            _ => None,
        };
        ui::segmented(cv, sw, &["Options", "Style"], Some(ui::SegPill::at(sw_sel, None, env)), sw_hover, env);
        self.draw_modal_foot(cv, card, k, env);

        let cr = Self::modal_close_rect(card);
        ui::icon_button(cv, cr, "close", false, self.hover == Some(Hit::ModalClose), env);

        cv.clip(Self::modal_body(card, env));
        for it in &b.items {
            match it {
                Item::Section { r: sr, title, icon } => {
                    let mut x = sr.x + 2.0;
                    if let Some(i) = icon {
                        cv.icon(i, x + 7.0, sr.cy(), 15.0, t.text3, false);
                        x += 20.0;
                    }
                    cv.text(title, Rect::new(x, sr.y, sr.w - (x - sr.x), sr.h), ui::SMALL + 0.5, 600, t.text3, Align::Leading);
                }
                Item::Card { r: cr } => {
                    cv.fill_rrect(*cr, theme::RADIUS_MD, t.surface2);
                    cv.stroke_rrect(cr.inset(0.5, 0.5), theme::RADIUS_MD, t.line, 1.0);
                }
                Item::Divider { r: dr } => cv.fill_rect(*dr, t.line),
                Item::Row { r: row, label, hint, ctl, id, disabled } => {
                    self.draw_row(cv, *row, label, hint.as_deref(), ctl, *id, *disabled, env);
                }
                _ => {}
            }
        }
        cv.unclip();
    }

    fn draw_modal_stage(&self, cv: &mut Canvas, stage: Rect, k: Kind, env: &Env) {
        let t = env.t;
        cv.fill_rrect(stage, theme::RADIUS_MD, t.surface2);
        cv.stroke_rrect(stage.inset(0.5, 0.5), theme::RADIUS_MD, t.line, 1.0);
        let shown = env.dock.map_or(crate::dock::preview::Shown::NotHere, |dock| dock.draw_preview(cv, k, stage, env.cfg));
        if let Some(message) = shown.message() {
            cv.text(message, stage, ui::SMALL, 400, t.text3, Align::Center);
        }
    }

    fn draw_modal_foot(&self, cv: &mut Canvas, card: Rect, k: Kind, env: &Env) {
        let t = env.t;
        let foot = Self::modal_foot(card);
        cv.fill_rect(Rect::new(card.x + 1.0, card.bottom() - MODAL_FOOT, card.w - 2.0, 1.0), t.line);
        if let Some(zone) = zone_of(env.cfg, k) {
            let hover = match self.hover {
                Some(Hit::Zone(hk, z)) if hk == k => Some(z),
                _ => None,
            };
            ui::segmented(cv, Self::footer_zone_rect(foot), &ZONES, Some(ui::SegPill::at(zone, None, env)), hover, env);
        } else {
            let place = if on_any_dock(env.cfg, k) { "On a custom dock" } else { "Not on the dock" };
            cv.text(place, Rect::new(foot.x, foot.y, 210.0, foot.h), ui::SMALL, 500, t.text3, Align::Leading);
        }
        let actions = self.footer_actions(k, env.cfg);
        for (at, a) in groups::action_rects(foot, &actions, env).into_iter().zip(&actions) {
            groups::draw_button(cv, at, a.label, a.icon, a.danger, self.hover == Some(Hit::Button(a.id)), env);
        }
    }

    /// Closes the number editor, keeping what was typed. True when it was open.
    fn commit_edit(&mut self) -> bool {
        let Some((id, edit)) = self.edit.take() else {
            return false;
        };
        if let Some(v) = range(id).and_then(|range| range.typed(&edit)) {
            self.commit_slider_value(id, v);
        }
        true
    }
}

/// Ms until a widget popup's moving preview shows its next frame.
fn preview_frame_ms(k: Kind, cfg: &Config) -> Option<u32> {
    match k {
        Kind::Start => crate::widgets::start_icon::next_frame_ms(&cfg.opt(Kind::Start.id())),
        Kind::Temperature => crate::widgets::monitors::next_frame_ms(&cfg.opt(Kind::Temperature.id())),
        Kind::VirtualDesktops => crate::widgets::vdesktop::next_frame_ms(&cfg.opt(Kind::VirtualDesktops.id())),
        Kind::AiLimits => crate::widgets::limits::next_frame_ms(cfg),
        Kind::NowPlaying => crate::widgets::media::preview_frame_ms(cfg),
        _ => None,
    }
}

fn widget_preview_ticks(k: Kind) -> bool {
    matches!(
        k,
        Kind::Clock
            | Kind::WorldClock
            | Kind::SunTimes
            | Kind::Pomodoro
            | Kind::Timer
            | Kind::Stopwatch
            | Kind::Cpu
            | Kind::Ram
            | Kind::Network
            | Kind::Storage
            | Kind::Temperature
            | Kind::NowPlaying
            | Kind::Microphone
    )
}

impl Panel for Customize {
    fn size(&self, _env: &Env) -> (f32, f32) {
        self.win_size
    }

    fn zoom(&self, _env: &Env) -> f32 {
        1.0
    }

    fn own_theme(&self) -> bool {
        true
    }

    fn min_size(&self) -> Option<(f32, f32)> {
        Some((MIN_W, MIN_H))
    }

    fn title(&self) -> &'static str {
        "SuiDock — Customize"
    }

    fn caption_hit(&self, at: Pt, r: Rect, env: &Env) -> bool {
        // A list opened upwards may cover the header.
        if self.output_list(r, env).is_some_and(|(_, list, _)| list.contains(at)) {
            return false;
        }
        if !(at.x >= r.x && at.x <= r.right() && at.y >= r.y && at.y < r.y + HEADER) {
            return false;
        }
        // A modal card that reaches up into the header is clicked, not dragged by: its close
        // button would otherwise start moving the window.
        if self.update_modal.is_some() && Self::update_modal_rect(r).contains(at) {
            return false;
        }
        if let Some(k) = self.modal {
            if self.build_modal(k, r, env).0.contains(at) {
                return false;
            }
        }
        !Self::close_rect(r).contains(at) && !Self::header_search_rect(r).contains(at)
    }

    fn resized(&mut self, size: (f32, f32), env: &Env) {
        self.win_size = size;
        self.output_menu = false;
        let r = Rect::new(0.0, 0.0, size.0, size.1);
        let v = self.view_for(r, env);
        let content = self.build(r, env).height();
        self.scroll.clamp(content, v.h);
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        self.styles_visible.set(false);
        let t = env.t;
        self.draw_side(cv, r, env);

        let main_x = r.x + SIDE + 1.0 + INSET;
        let sr = Self::header_search_rect(r);
        let searching = !self.global_query.text.trim().is_empty();
        let (_, tab_title, _, tab_sub) = TABS.iter().find(|x| x.0 == self.tab).copied().unwrap_or(TABS[0]);
        let (title, sub) = if searching {
            ("Search results", "Matching settings and widgets across all tabs.")
        } else {
            (tab_title, tab_sub)
        };
        let title_w = (sr.x - 12.0 - main_x).max(80.0);
        cv.text(title, Rect::new(main_x, r.y + 18.0, title_w, 28.0), 19.0, 600, t.text, Align::Leading);
        cv.text(sub, Rect::new(main_x, r.y + 46.0, title_w, 18.0), ui::SMALL + 0.5, 400, t.text3, Align::Leading);
        self.global_query.draw(cv, sr, "Search settings… (Ctrl+F)", self.search_focused, env);
        if !self.global_query.text.is_empty() {
            let clr = Self::header_clear_rect(r);
            ui::icon_button(cv, clr, "close", false, self.hover == Some(Hit::ClearGlobalQuery), env);
        }
        let cr = Self::close_rect(r);
        ui::icon_button(cv, cr, "close", false, self.hover == Some(Hit::Close), env);

        if !searching && self.tab == Tab::Widgets {
            self.draw_gallery_header(cv, self.body(r, env), env);
        }

        if !searching && self.tab == Tab::Pulse {
            pulse_page::draw_preview(cv, pulse_page::preview_rect(self.body(r, env)), &self.pulse, env);
        }

        if let Some((area, pages)) = self.switcher(r, env.cfg) {
            let labels: Vec<&str> = pages.iter().map(|p| p.1).collect();
            let sel = pages.iter().position(|p| p.0 == self.tab);
            let hovered = pages.iter().position(|p| self.hover == Some(Hit::Page(p.0)));
            ui::segmented(cv, area, &labels, sel.map(|i| ui::SegPill::at(i, None, env)), hovered, env);
        }

        let v = self.view_for(r, env);
        let b = self.build(r, env);
        cv.clip(Rect::new(v.x - 2.0, v.y, v.w + 4.0, v.h));
        for it in &b.items {
            match it {
                Item::Section { r: sr, title, icon } if sr.bottom() >= v.y && sr.y <= v.bottom() => {
                    let mut x = sr.x + 2.0;
                    if let Some(i) = icon {
                        cv.icon(i, x + 7.0, sr.cy(), 15.0, t.text3, false);
                        x += 20.0;
                    }
                    cv.text(title, Rect::new(x, sr.y, sr.w - (x - sr.x), sr.h), ui::SMALL + 0.5, 600, t.text3, Align::Leading);
                }
                Item::Banner { r: br, icon, text, action } if br.bottom() >= v.y && br.y <= v.bottom() => {
                    cv.fill_rrect(*br, theme::RADIUS_MD, t.accent_soft);
                    cv.stroke_rrect(br.inset(0.5, 0.5), theme::RADIUS_MD, t.accent.a(0.35), 1.0);
                    cv.icon(icon, br.x + 22.0, br.cy(), 18.0, t.accent, false);
                    let right_reserve = action.map(|(label, _)| br.right() - button_rect(*br, label, env).x + 8.0).unwrap_or(16.0);
                    let tw = (br.w - 42.0 - right_reserve).max(40.0);
                    cv.text(text, Rect::new(br.x + 40.0, br.y, tw, br.h), ui::SMALL + 0.5, 500, t.text, Align::Leading);
                    if let Some((label, id)) = action {
                        let btn_r = button_rect(*br, label, env);
                        let hovered = self.hover == Some(Hit::Button(*id));
                        ui::button(cv, btn_r, label, Some("palette"), true, hovered, env);
                    }
                }
                Item::Card { r: cr } if cr.bottom() >= v.y && cr.y <= v.bottom() => {
                    cv.fill_rrect(*cr, theme::RADIUS_MD, t.surface2);
                    cv.stroke_rrect(cr.inset(0.5, 0.5), theme::RADIUS_MD, t.line, 1.0);
                }
                Item::Divider { r: dr } if dr.bottom() >= v.y && dr.y <= v.bottom() => cv.fill_rect(*dr, t.line),
                Item::Row { r: row, label, hint, ctl, id, disabled } if row.bottom() >= v.y && row.y <= v.bottom() => {
                    self.draw_row(cv, *row, label, hint.as_deref(), ctl, *id, *disabled, env);
                }
                Item::WidgetRow { r: row, cols, cards } if row.bottom() >= v.y && row.y <= v.bottom() => {
                    for (ci, &k) in cards.iter().enumerate() {
                        let card = card_rect(*row, *cols, ci);
                        self.draw_widget_card(cv, card, k, env);
                        if self.card_drag.is_some_and(|d| d.active && d.kind == k) {
                            Self::draw_lifted_card(cv, card, env);
                        }
                    }
                }
                Item::Empty { r: er } => {
                    cv.icon("search", er.cx(), er.y + 26.0, 26.0, t.text3, false);
                    let msg = if self.global_query.text.trim().is_empty() { "No matching widgets" } else { "No matching settings or widgets" };
                    cv.text(msg, Rect::new(er.x, er.y + 50.0, er.w, 24.0), ui::BODY, 500, t.text2, Align::Center);
                }
                Item::Styles { r: sr, sel } if sr.bottom() >= v.y && sr.y <= v.bottom() => self.draw_styles(cv, *sr, *sel, env),
                Item::Hero { r: hr } if hr.bottom() >= v.y && hr.y <= v.bottom() => self.draw_hero(cv, *hr, env),
                Item::NoteLine { r: nr, text, heading, bullet } if nr.bottom() >= v.y && nr.y <= v.bottom() => {
                    draw_note_line(cv, *nr, text, *heading, *bullet, env);
                }
                _ => {}
            }
        }
        cv.unclip();

        // Scroll thumb when the tab is taller than the view.
        let content = b.height();
        let track = Self::track_rect(r, v);
        if let Some(thumb) = self.scroll.thumb_rect(track, content, v.h) {
            let col = if self.scroll.is_dragging() { t.accent } else { t.line_strong };
            cv.fill_rrect(thumb, 2.0, col);
        }

        // Subtle bottom-right resize grip inside the card corner.
        let grip = t.text3.a(0.45);
        for (dx, dy) in [(6.0, 6.0), (10.0, 6.0), (6.0, 10.0), (14.0, 6.0), (10.0, 10.0), (6.0, 14.0)] {
            cv.fill_circle(r.right() - dx, r.bottom() - dy, 1.1, grip);
        }

        if let Some((_, list, choices)) = self.output_list(r, env) {
            self.draw_output_list(cv, list, &choices, env);
        }

        if let Some(k) = self.modal {
            self.draw_modal(cv, r, k, env);
        }
        if let Some(ref rel) = self.update_modal {
            self.draw_update_modal(cv, r, rel, env);
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(p, r, env));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn press(&mut self, at: Pt, r: Rect, env: &Env) -> Reply {
        self.swallow_click = false;
        let mut committed = false;
        let on_name = || matches!(self.hit(at, r, env), Some(Hit::Toggle(Id::PulseRename) | Hit::Button(Id::PulseRename)));
        if self.pulse.rename.is_some() && !on_name() {
            pulse_page::finish_rename(&mut self.pulse);
            committed = true;
        }
        if let Some(id) = self.edit.as_ref().map(|e| e.0) {
            if self.hit(at, r, env) == Some(Hit::Readout(id)) {
                return Reply::None;
            }
            committed = self.commit_edit();
        }
        // Nothing behind the open list is to be dragged or scrolled.
        if self.output_list(r, env).is_some() {
            return Reply::redraw(committed);
        }
        // On a card the press drags the widget, not the list (the wheel and the thumb scroll).
        if self.modal.is_none() {
            if let Some(kind) = self.card_at(at, r, env) {
                self.scroll.take_dragged();
                self.card_drag = Some(CardDrag { kind, start: at, active: false });
                return Reply::redraw(committed);
            }
        }
        if let Some(Hit::Slider(id)) = self.hit(at, r, env) {
            let on_handle = self
                .slider_row_info(id, r, env)
                .is_some_and(|(sr, val)| ui::slider_handle_hit(sr, val, false, at));
            if on_handle {
                if self.slider_clicks.click(id) {
                    self.dragging = None;
                    self.slider_drag_start = None;
                    self.slider_drag_raw = None;
                    self.pending_slider = None;
                    self.reset_slider(id, env);
                    return Reply::Redraw;
                }
                self.dragging = Some(id);
                self.slider_drag_start = Some(at);
                return Reply::None;
            }
            self.slider_clicks.reset();
            self.dragging = Some(id);
            self.slider_drag_start = None;
            return self.apply_slider(id, at, r, env);
        }
        if let Some(Hit::GlobalQuery) = self.hit(at, r, env) {
            self.commit_edit();
            self.pulse.rename = None;
            self.search_focused = true;
            let sr = Self::header_search_rect(r);
            let i = self.global_query.index_at(sr, at.x, |s| env.measure(s, Font::Text, ui::BODY, 400));
            self.global_query.move_to(i, false);
            return Reply::Redraw;
        }
        if let Some(Hit::GalleryQuery) = self.hit(at, r, env) {
            self.commit_edit();
            self.pulse.rename = None;
            self.search_focused = false;
            let sr = Self::gallery_search_rect(self.body(r, env), env.cfg, env);
            let i = self.query.index_at(sr, at.x, |s| env.measure(s, Font::Text, ui::BODY, 400));
            self.query.move_to(i, false);
            return Reply::Redraw;
        }
        if self.modal.is_some() || self.update_modal.is_some() {
            self.scroll.take_dragged();
            return Reply::redraw(committed);
        }
        let v = self.view_for(r, env);
        let content = self.build(r, env).height();
        let track = Self::track_rect(r, v);
        let jumped = self.scroll.press(at, v, Some(track), content);
        Reply::redraw(jumped || committed)
    }

    fn drag(&mut self, at: Pt, r: Rect, env: &Env) -> Reply {
        if let Some(d) = self.card_drag.as_mut() {
            let started = !d.active && (at.x - d.start.x).hypot(at.y - d.start.y) > DRAG_SLOP;
            d.active |= started;
            if d.active {
                drag_card(d.kind);
            }
            if started {
                self.hover = None;
            }
            return Reply::redraw(started);
        }
        if let Some(id) = self.dragging {
            if let Some(s) = self.slider_drag_start {
                if (at.x - s.x).hypot(at.y - s.y) <= 8.0 {
                    return Reply::None;
                }
                self.slider_drag_start = None;
                self.slider_clicks.reset();
            }
            let reply = self.apply_slider(id, at, r, env);
            if reply == Reply::None && self.slider_drag_raw.is_some_and(|(_, raw)| !(0.0..=1.0).contains(&raw)) {
                return Reply::Redraw;
            }
            return reply;
        }
        if !self.scroll.drag(at) {
            return Reply::None;
        }
        self.outline_pick = None;
        if self.scroll.is_dragging() {
            self.hover = None;
        }
        Reply::Redraw
    }

    fn release(&mut self, at: Pt, r: Rect, _env: &Env) -> Reply {
        if let Some(d) = self.card_drag.take() {
            if d.active {
                self.swallow_click = true;
                end_card_drag(d.kind, true);
                return Reply::Redraw;
            }
        }
        if self.dragging.is_some() && !r.contains(at) {
            self.dragging = None;
            self.slider_drag_start = None;
            self.slider_drag_raw = None;
            let committed = self.commit_slider() || self.commit_picker();
            return Reply::redraw(committed || self.scroll.release());
        }
        Reply::redraw(self.scroll.release())
    }

    fn cancel(&mut self, _env: &Env) -> Reply {
        self.dragging = None;
        self.slider_drag_start = None;
        self.slider_drag_raw = None;
        let committed = self.commit_slider() || self.commit_picker();
        self.scroll.release();
        Reply::redraw(self.drop_card_drag() || committed)
    }

    fn pause(&mut self) {
        self.pulse.pause();
    }

    fn steady_tick(&self) -> bool {
        true
    }

    fn closed(&mut self, _env: &Env) {
        let _ = self.commit_slider();
        let _ = self.commit_picker();
        sync_tray_modal_open(None);
        // The preview must not go on listening.
        self.pulse.stop();
        self.drop_card_drag();
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> Reply {
        if std::mem::take(&mut self.swallow_click) {
            return Reply::None;
        }
        self.slider_drag_start = None;
        self.slider_drag_raw = None;
        if self.dragging.take().is_some() {
            let _ = self.commit_slider();
            let _ = self.commit_picker();
            return Reply::Redraw;
        }
        if btn == Btn::Left && self.scroll.take_dragged() {
            return Reply::redraw(self.commit_picker());
        }
        if btn != Btn::Left {
            return Reply::None;
        }
        match self.hit(at, r, env) {
            Some(Hit::Readout(id)) => {
                if self.edit.is_none() && self.readout_clicks.click(id) {
                    self.start_edit(id, r, env)
                } else {
                    Reply::None
                }
            }
            Some(h) => self.act(h, env),
            None => {
                if std::mem::take(&mut self.search_focused) {
                    Reply::Redraw
                } else {
                    Reply::None
                }
            }
        }
    }

    fn wheel(&mut self, delta: f32, _at: Pt, r: Rect, env: &Env) -> Reply {
        if let Some(k) = self.modal {
            let (card, b) = self.build_modal(k, r, env);
            let max_scroll = (b.height() - Self::modal_body(card, env).h).max(0.0);
            let cur = self.modal_scroll.get();
            let to = (cur - delta * 72.0).clamp(0.0, max_scroll);
            self.modal_scroll.set(to);
            return Reply::redraw((to - cur).abs() > 0.01);
        }
        if self.update_modal.is_some() {
            return Reply::None;
        }
        // While the list is open the wheel is its own; the page stays put under it.
        if let Some((_, list, choices)) = self.output_list(r, env) {
            let to = (self.output_scroll - delta * OPTION_H).clamp(0.0, list_overflow(list, choices.len()));
            return Reply::redraw(std::mem::replace(&mut self.output_scroll, to) != to);
        }
        let v = self.view_for(r, env);
        let content = self.build(r, env).height();
        let animated = !self.motion_held && crate::sys::animations_enabled();
        let moved = self.scroll.wheel_scaled(delta, content, v.h, 1.65, animated);
        if moved {
            self.outline_pick = None;
        }
        Reply::redraw(moved)
    }

    fn hold_motion(&mut self, held: bool) {
        self.motion_held = held;
    }

    fn step(&mut self, env: &Env) -> bool {
        let scrolled = self.scroll.step();
        let now = Instant::now();
        let dt = self.seg_frame.map_or(1.0 / 60.0, |t| now.duration_since(t).as_secs_f32()).min(0.05);
        let (mut moved, mut sliding) = (false, false);
        for (_, a) in self.segs.get_mut() {
            moved |= a.step(dt);
            sliding |= a.animating();
        }
        for (_, a) in self.sliders.get_mut() {
            moved |= a.step(dt);
            sliding |= a.animating();
        }
        let styles_active = self.styles_visible.get() && self.win_motion;
        let sel = STYLES.iter().position(|s| s.0 == env.cfg.style);
        let rate = (dt * 10.0).min(1.0);
        let mut hover_moving = false;
        for (i, v) in self.style_hover.iter_mut().enumerate() {
            let target = if self.hover == Some(Hit::Style(i)) {
                1.0
            } else if sel == Some(i) {
                0.55
            } else {
                0.0
            };
            let delta = (target - *v) * rate;
            if delta.abs() > 0.001 {
                *v += delta;
                moved = true;
                hover_moving = true;
            } else if (*v - target).abs() > 0.0001 {
                *v = target;
                moved = true;
            }
        }
        self.style_hover_moving = hover_moving;
        self.seg_frame = (sliding || styles_active).then_some(now);
        scrolled || moved || styles_active
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
            || self.segs.borrow().iter().any(|s| s.1.animating())
            || self.sliders.borrow().iter().any(|s| s.1.animating())
            || (self.styles_visible.get() && self.win_motion)
    }

    fn ambient_only(&self) -> bool {
        self.styles_visible.get()
            && self.win_motion
            && !self.style_hover_moving
            && !self.scroll.animating()
            && !self.segs.borrow().iter().any(|s| s.1.animating())
            && !self.sliders.borrow().iter().any(|s| s.1.animating())
    }

    fn key(&mut self, vk: u16, mods: Mods, env: &Env) -> Reply {
        if self.pulse.rename.is_some() {
            // Every key is the name's, so Esc does not close the window.
            match VIRTUAL_KEY(vk) {
                VK_ESCAPE => self.pulse.rename = None,
                VK_RETURN | VK_TAB => pulse_page::finish_rename(&mut self.pulse),
                _ => {
                    if let Some(field) = self.pulse.rename.as_mut() {
                        field.key(vk, mods);
                    }
                }
            }
            return Reply::Redraw;
        }
        // Esc closes the list, not the window; paging would move the page from under it.
        if self.output_menu && (vk == VK_ESCAPE.0 || vk == VK_NEXT.0 || vk == VK_PRIOR.0) {
            self.output_menu = false;
            return Reply::Redraw;
        }
        if vk == VK_ESCAPE.0 && self.update_modal.take().is_some() {
            self.hover = None;
            return Reply::Redraw;
        }
        if vk == VK_ESCAPE.0 && self.modal.is_some() {
            self.close_modal();
            return Reply::Redraw;
        }
        // Esc during a drag puts the widget back instead of closing the window.
        if vk == VK_ESCAPE.0 && self.drop_card_drag() {
            return Reply::Redraw;
        }
        if let Some((_, edit)) = self.edit.as_mut() {
            // Every key is the editor's, so Esc does not close the window.
            match VIRTUAL_KEY(vk) {
                VK_ESCAPE => self.edit = None,
                VK_RETURN => {
                    self.commit_edit();
                }
                VK_TAB if !mods.ctrl => {
                    self.commit_edit();
                }
                VK_TAB => {}
                _ => edit.key(vk, mods),
            }
            if vk != VK_TAB.0 || !mods.ctrl {
                return Reply::Redraw;
            }
        }
        if vk == VK_TAB.0 && mods.ctrl {
            let tabs: Vec<Tab> = Self::visible_tabs(env.cfg).map(|t| t.0).collect();
            let i = tabs.iter().position(|&t| t == self.tab).unwrap_or(0) as i32;
            let n = tabs.len() as i32;
            let next = (i + if mods.shift { -1 } else { 1 }).rem_euclid(n);
            self.set_tab(tabs[next as usize]);
            return Reply::Redraw;
        }
        if vk == VK_NEXT.0 || vk == VK_PRIOR.0 {
            let r = Rect::new(0.0, 0.0, self.win_size.0, self.win_size.1);
            let v = self.view_for(r, env);
            let content = self.build(r, env).height();
            let notches = v.h / (ui::ROW * 1.5) * if vk == VK_NEXT.0 { -1.0 } else { 1.0 };
            return Reply::redraw(self.scroll.wheel(notches, content, v.h));
        }
        if vk == u16::from(b'F') && mods.ctrl {
            self.commit_edit();
            self.pulse.rename = None;
            self.search_focused = true;
            self.global_query.select_all();
            return Reply::Redraw;
        }
        if vk == VK_ESCAPE.0 && (self.search_focused || !self.global_query.text.is_empty()) {
            self.global_query.set("");
            self.search_focused = false;
            self.scroll = ui::Scroll::default();
            return Reply::Redraw;
        }
        if self.search_focused && self.global_query.key(vk, mods) {
            self.scroll = ui::Scroll::default();
            return Reply::Redraw;
        }
        if self.tab == Tab::Widgets && self.query.key(vk, mods) {
            self.scroll = ui::Scroll::default();
            return Reply::Redraw;
        }
        Reply::None
    }

    fn char(&mut self, ch: char, _env: &Env) -> Reply {
        if let Some(field) = self.pulse.rename.as_mut() {
            return Reply::redraw(field.char(ch));
        }
        if let Some((_, edit)) = self.edit.as_mut() {
            return Reply::redraw(edit.char(ch));
        }
        if self.search_focused && self.global_query.char(ch) {
            self.scroll = ui::Scroll::default();
            return Reply::Redraw;
        }
        if self.tab == Tab::Widgets && self.query.char(ch) {
            self.scroll = ui::Scroll::default();
            return Reply::Redraw;
        }
        Reply::None
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        if self.tab == Tab::Pulse {
            return Some(self.pulse.tick_ms(env.cfg));
        }
        // A button waiting to be confirmed goes back to its own name.
        if self.armed.is_some() {
            return Some(500);
        }
        // The preview follows readings that change by themselves.
        if let Some(k) = self.modal {
            if let Some(ms) = preview_frame_ms(k, env.cfg) {
                return Some(ms);
            }
            if widget_preview_ticks(k) {
                return Some(1000);
            }
        }
        // Windows need not say when its taskbar is moved: look while the tab shows it.
        (self.tab == Tab::Dock).then_some(1500)
    }

    fn notify(&mut self, n: &Note, env: &Env) -> Reply {
        if matches!(n, Note::Setting | Note::Display) {
            self.win_transparent = crate::sys::transparency_enabled();
            self.win_motion = crate::sys::animations_enabled();
            self.monitors.borrow_mut().clear();
        }
        let beat = self.tab == Tab::Pulse && matches!(n, Note::Tick) && self.pulse.tick(env);
        let disarmed = matches!(n, Note::Tick) && self.armed.is_some_and(|(_, at)| at.elapsed() >= ARM_TIME);
        if disarmed {
            self.armed = None;
        }
        // A saved setting may have added or taken away rows.
        if self.tab == Tab::Pulse && matches!(n, Note::Setting) {
            if !env.cfg.effects.music_pulse {
                self.set_tab(Tab::Effects);
            } else {
                self.clamp_scroll(env);
            }
        }
        let looked = self.tab == Tab::Dock && matches!(n, Note::Tick | Note::Setting | Note::Display);
        let moved = looked && {
            let edge = windows_taskbar_edge();
            std::mem::replace(&mut self.windows_edge, edge) != edge
        };
        let listed = match n {
            // Plugged in or out while the picker may be showing.
            Note::Event(Event::AudioDeviceChanged) => {
                if self.tab == Tab::Pulse {
                    audio::request_outputs();
                }
                false
            }
            Note::Event(Event::Update(st)) => {
                self.update_status.receive(st.clone());
                let mut open_modal = false;
                if let crate::update::Status::Available(rel) = st {
                    if self.update_notified_ver.as_deref() != Some(rel.version.as_str()) {
                        self.update_notified_ver = Some(rel.version.clone());
                        self.update_modal = Some(rel.clone());
                        open_modal = true;
                    }
                }
                self.tab == Tab::Updates || self.tab == Tab::Dev || open_modal
            }
            Note::Event(Event::Companion) => self.tab == Tab::About,
            // The Start card says what became of the picture.
            Note::Event(Event::Data { data, .. }) if data.is::<crate::widgets::start_icon::Decoded>() => true,
            Note::Event(Event::Data { data, .. }) => match data.downcast_ref::<OutMsg>() {
                Some(OutMsg::List(list)) if *list != self.outputs => {
                    self.outputs.clone_from(list);
                    self.tab == Tab::Pulse
                }
                _ => false,
            },
            _ => false,
        };
        let preview = self.modal.is_some_and(|k| widget_preview_ticks(k) || preview_frame_ms(k, env.cfg).is_some()) && matches!(n, Note::Tick);
        Reply::redraw(beat || disarmed || preview || moved || listed || matches!(n, Note::Setting | Note::Display))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_customize() -> Customize {
        Customize {
            tab: Tab::Widgets,
            hover: None,
            scroll: ui::Scroll::default(),
            segs: RefCell::default(),
            motion_held: false,
            sliders: RefCell::default(),
            seg_frame: None,
            styles_visible: std::cell::Cell::new(false),
            style_hover: [0.0; 4],
            style_hover_moving: false,
            style_epoch: Instant::now(),
            diag: Rc::new(RefCell::new(String::new())),
            widget_cat: 0,
            query: ui::TextField::new(false),
            dragging: None,
            edit: None,
            readout_clicks: Default::default(),
            slider_clicks: Default::default(),
            slider_drag_start: None,
            slider_drag_raw: None,
            pending_slider: None,
            slider_initials: Vec::new(),
            last_hover_preset: None,
            last_glass_preset: None,
            card_drag: None,
            swallow_click: false,
            modal: None,
            modal_tab: ModalTab::Options,
            expanded: Vec::new(),
            grad_slot: 0,
            modal_scroll: std::cell::Cell::new(0.0),
            win_size: (W, H),
            startup: false,
            outputs: Vec::new(),
            output_menu: false,
            output_scroll: 0.0,
            windows_edge: None,
            pulse: Default::default(),
            outline_pick: None,
            color_picker: None,
            picker_hsv: None,
            picker_dirty: false,
            update_status: Default::default(),
            update_modal: None,
            update_notified_ver: None,
            win_transparent: true,
            win_motion: true,
            notes_cache: RefCell::new(None),
            global_query: ui::TextField::new(false),
            search_focused: false,
            adv_reset_armed: None,
            armed: None,
            custom_open: Vec::new(),
            drives: Default::default(),
            options_pick: None,
            monitors: RefCell::new(Vec::new()),
        }
    }

    #[test]
    fn output_picker_always_shows_the_choice_in_use() {
        let device = |id: &str, name: &str| OutDevice { id: id.into(), name: name.into(), form_factor: 1, is_default: false };
        let devices = [device("a", "Speakers"), device("b", "Headset")];
        let on = |chosen: &str| {
            let rows = output_choices(&devices, chosen);
            let lit: Vec<(String, String)> = rows.iter().filter(|r| r.on).map(|r| (r.label.clone(), r.id.clone())).collect();
            (rows.len(), lit)
        };
        assert_eq!(on(""), (3, vec![("Windows default".into(), String::new())]));
        assert_eq!(on("b"), (3, vec![("Headset".into(), "b".into())]));
        // Unplugged: still shown, and picking it again keeps it.
        assert_eq!(on("gone"), (4, vec![("Your chosen output (not connected)".into(), "gone".into())]));
    }

    #[test]
    fn output_list_marks_the_default_device() {
        let device = |id: &str, name: &str, is_default| OutDevice { id: id.into(), name: name.into(), form_factor: 1, is_default };
        let rows = output_choices(&[device("a", "Speakers", false), device("b", "Headset", true)], "a");
        assert_eq!(rows[0].note, "Headset");
        assert_eq!(rows.iter().map(|r| r.default).collect::<Vec<_>>(), [false, false, true]);
        assert!(rows[1].on && !rows[2].on);
    }

    #[test]
    fn output_list_stays_in_the_window_and_scrolls() {
        let window = Rect::new(0.0, 0.0, 900.0, 600.0);
        let high = Rect::new(560.0, 150.0, 300.0, 32.0);
        let below = list_rect(high, window, 5);
        assert_eq!((below.y, below.h), (186.0, 5.0 * OPTION_H + 2.0 * LIST_PAD));
        assert!(below.right() == high.right() && below.w == 420.0);
        let low = Rect { y: 520.0, ..high };
        let above = list_rect(low, window, 5);
        assert_eq!(above.bottom(), low.y - 4.0);
        // Too many for either side: shortened, and the rest scrolls into reach.
        let long = list_rect(high, window, 20);
        assert!(long.bottom() <= window.bottom() - 8.0 && list_overflow(long, 20) > 0.0);
        let last = Pt { x: long.x + 20.0, y: long.bottom() - LIST_PAD - 1.0 };
        assert_eq!(list_row_at(long, list_overflow(long, 20), 20, last), Some(19));
        assert_eq!(list_row_at(long, 0.0, 20, Pt { x: long.x + 20.0, y: long.y + LIST_PAD + 1.0 }), Some(0));
        assert_eq!(list_row_at(long, 0.0, 20, Pt { x: long.x + 20.0, y: long.y + 1.0 }), None);
    }

    #[test]
    fn typed_slider_values_respect_limits() {
        let typed = |id, readout: &str, text: &str| {
            let mut e = ui::NumberEdit::new(readout);
            text.chars().for_each(|c| {
                e.char(c);
            });
            range(id).and_then(|r| r.typed(&e))
        };
        // Percentages are typed as shown and stored as fractions.
        assert_eq!(typed(Id::GlassTintOpacity, "12%", "50"), Some(0.5));
        assert_eq!(typed(Id::GlassShadow, "22%", "90"), Some(0.5));
        assert_eq!(typed(Id::GlassDispersion, "0.000", "1"), Some(0.06));
        // Finer than the drag step is kept.
        assert_eq!(typed(Id::GlassDispersion, "0.000", "0.015"), Some(0.015));
        assert_eq!(typed(Id::CustomSize, "48 px", "5"), Some(CUSTOM_SIZE_MIN));
        assert_eq!(range(Id::GlassTintOpacity).unwrap().limits(), "Min 0%, max 85%. Enter saves, Esc cancels");
        // The limits agree with what loading the settings allows.
        let mut c = Config::default();
        c.glass.ior = Some(range(Id::GlassIor).unwrap().max);
        c.glass.saturation = Some(range(Id::GlassSaturation).unwrap().min);
        let c = c.sanitized();
        assert_eq!((c.glass.ior, c.glass.saturation), (Some(2.0), Some(0.5)));
    }

    #[test]
    fn segmented_hit_maps_columns() {
        let r = Rect::new(0.0, 0.0, 304.0, 30.0);
        assert_eq!(ui::segmented_hit(r, 3, Pt { x: 5.0, y: 10.0 }), Some(0));
        assert_eq!(ui::segmented_hit(r, 3, Pt { x: 152.0, y: 10.0 }), Some(1));
        assert_eq!(ui::segmented_hit(r, 3, Pt { x: 303.0, y: 10.0 }), Some(2));
        assert_eq!(ui::segmented_hit(r, 3, Pt { x: 10.0, y: 40.0 }), None);
    }

    #[test]
    fn live_glass_switch_selects_the_gpu_renderer() {
        let mut c = Config::default();
        set_live_glass(&mut c, true);
        assert!(live_glass_on(&c) && c.renderer == Renderer::Gpu);
        set_live_glass(&mut c, false);
        assert!(!live_glass_on(&c) && c.renderer == Renderer::Gpu);
        let stale = Config { live_glass: true, renderer: Renderer::Cpu, ..Config::default() };
        assert!(!live_glass_on(&stale));
    }

    #[test]
    fn picking_an_attached_shape_leaves_the_floating_behaviour() {
        let mut c = Config { mode: DockMode::Floating, ..Config::default() };
        set_shape(&mut c, Shape::Floating);
        assert_eq!(c.mode, DockMode::Floating);
        set_shape(&mut c, Shape::Docked);
        assert_eq!((c.mode, c.effective_shape()), (DockMode::Reserved, Shape::Docked));
    }

    #[test]
    fn the_taskbar_note_shows_only_when_the_edges_differ() {
        assert!(taskbar_mismatch(Some(Edge::Top), Edge::Bottom).is_some_and(|n| n.contains("to the bottom")));
        assert!(taskbar_mismatch(Some(Edge::Bottom), Edge::Top).is_some_and(|n| n.contains("to the top")));
        assert_eq!(taskbar_mismatch(Some(Edge::Bottom), Edge::Bottom), None);
        assert_eq!(taskbar_mismatch(None, Edge::Bottom), None);
    }

    #[test]
    fn a_highlight_does_not_stick_while_frames_are_held_back() {
        let mut c = test_customize();
        let pill = |i: usize| ui::SegPill { pos: i as f32, fill: theme::C::rgb(0), ink: theme::C::rgb(0xffffff) };
        let key = SegKey::Zone(Kind::Clock);
        c.seg_pill(key, Some(pill(2)));
        c.hold_motion(true);
        assert_eq!(c.seg_pill(key, Some(pill(1))).map(|p| p.pos), Some(1.0));
        assert!(!c.animating());
    }

    #[test]
    fn zone_lookup() {
        let mut cfg = Config { left: vec![], center: vec!["clock".into()], right: vec!["tray".into()], ..Config::default() };
        assert_eq!(zone_of(&cfg, Kind::Clock), Some(1));
        assert_eq!(zone_of(&cfg, Kind::Tray), Some(2));
        assert_eq!(zone_of(&cfg, Kind::Notes), None);
        cfg.custom_docks.push(crate::config::CustomDockCfg { id: "c1".into(), widgets: vec!["notes".into()], ..Default::default() });
        assert!(on_any_dock(&cfg, Kind::Notes));
        remove_widget(&mut cfg, Kind::Notes);
        assert!(!on_any_dock(&cfg, Kind::Notes));
    }

    #[test]
    fn every_icon_in_the_start_popup_can_be_clicked() {
        let cfg = Config::default();
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, &cfg);
        let mut c = test_customize();
        c.modal = Some(Kind::Start);
        let r = Rect::new(0.0, 0.0, W, H);
        let (_, b) = c.build_modal(Kind::Start, r, &env);
        let tiles = b
            .items
            .iter()
            .find_map(|it| match it {
                Item::Row { r: row, hint, ctl: ctl @ Ctl::Icons(..), .. } => Some(pulse_page::row_chips(*row, hint.is_some(), ctl, &env)),
                _ => None,
            })
            .expect("the icon row");
        assert_eq!(tiles.len(), crate::widgets::start_icon::PRESETS.len());
        for (i, tile) in tiles.iter().enumerate() {
            let hit = c.hit(Pt { x: tile.cx(), y: tile.cy() }, r, &env);
            assert_eq!(hit, Some(Hit::Seg(Id::WidgetOptSeg(Kind::Start, 0), i)), "tile {i}");
        }
    }

    #[test]
    fn featured_settings_open_on_general_and_stay_out_of_search() {
        let cfg = Config::default();
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, &cfg);
        let mut c = test_customize();
        c.tab = Tab::General;
        let r = Rect::new(0.0, 0.0, W, H);
        let rows = |c: &Customize, id: Id| {
            c.build(r, &env).items.iter().filter(|it| matches!(it, Item::Row { id: Some(i), .. } if *i == id)).count()
        };
        for id in [Id::LiveMode, Id::FeaturedGlass, Id::GlassGradAnim, Id::GlassGradSong, Id::Minimal, Id::FeaturedStartIcon, Id::DesktopPeek] {
            assert_eq!(rows(&c, id), 1, "{id:?}");
        }
        // Focus mode's own widget is not on the dock by default, so search falls back on
        // the featured row; with Pomodoro docked the original is the one listed.
        let docked = {
            let mut cfg = Config::default();
            add_widget(&mut cfg, Kind::Pomodoro);
            cfg
        };
        let mut without = Config::default();
        remove_widget(&mut without, Kind::Pomodoro);
        c.global_query.set("focus mode");
        for cfg in [&docked, &without] {
            let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
            let env = test_env(&t, cfg);
            let count = c.build(r, &env).items.iter().filter(|it| row_ids(it).contains(&Id::FocusMode)).count();
            assert_eq!(count, 1);
        }
        // The original on its own tab is the only match.
        c.global_query.set("playing song");
        assert_eq!(rows(&c, Id::GlassGradSong), 1);
        assert_eq!(rows(&c, Id::FeaturedStartIcon), 0);
    }

    /// The ids a laid out page or popup can act on.
    fn acting_ids(b: &Builder) -> Vec<Id> {
        let mut out = Vec::new();
        for it in &b.items {
            match it {
                Item::Row { ctl: Ctl::Multi(chips), .. } => out.extend(chips.iter().map(|c| c.id)),
                Item::Row { ctl: Ctl::Buttons(actions), .. } => out.extend(actions.iter().map(|a| a.id)),
                Item::Row { id: Some(id), .. } => out.push(*id),
                Item::Banner { action: Some((_, id)), .. } => out.push(*id),
                _ => {}
            }
        }
        out
    }

    /// Settings states that between them show every conditional row.
    fn inventory_states() -> Vec<Config> {
        let mut full = Config::default();
        for k in Kind::ALL {
            if !on_any_dock(&full, k) {
                full.right.push(k.id().to_string());
            }
        }
        full.style = Style::LiquidGlass;
        full.text_shadow.enabled = true;
        full.glass.gradient_animated = true;
        full.glass.tint_color2 = Some("#8b5cf6".into());
        full.capsules.custom_caps = true;
        full.capsules.scroll_enabled = true;
        full.custom_size = Some(60.0);
        full.effects.music_pulse = true;
        full.custom_docks.push(Default::default());
        let mut tray: crate::widgets::tray::Opts = full.opt(Kind::Tray.id());
        tray.custom_style = true;
        full.set_opt(Kind::Tray.id(), &tray);
        let mut apps: crate::widgets::apps::Opts = full.opt(Kind::Apps.id());
        apps.sort = crate::widgets::apps::AppSort::Name;
        full.set_opt(Kind::Apps.id(), &apps);
        let black = Config { style: Style::Black, ..Config::default() };
        let minimal = Config { minimal: true, ..Config::default() };
        vec![Config::default(), full, black, minimal]
    }

    /// Every id reachable on a page or in a widget's popup, as text. Monitor rows depend on
    /// the PC and the Dev page on how SuiDock was started, so neither is listed.
    fn inventory() -> std::collections::BTreeSet<String> {
        let mut seen = std::collections::BTreeSet::new();
        for cfg in inventory_states() {
            let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
            let env = test_env(&t, &cfg);
            let mut c = test_customize();
            c.expanded = ALL_MORE.to_vec();
            c.custom_open = Preset::all();
            let r = Rect::new(0.0, 0.0, W, H);
            let mut ids = Vec::new();
            for (tab, ..) in TABS {
                if tab == Tab::Dev {
                    continue;
                }
                c.tab = tab;
                for slot in 0..4 {
                    c.grad_slot = slot;
                    ids.extend(acting_ids(&c.build(r, &env)));
                }
            }
            for k in Kind::ALL.into_iter().filter(|&k| widget_has_settings(k)) {
                ids.extend(acting_ids(&c.build_modal(k, r, &env).1));
            }
            seen.extend(ids.iter().map(|id| format!("{id:?}")).filter(|s| (!s.starts_with("Monitor") || s.starts_with("MonitorWarn")) && !s.starts_with("CustomDockOn")));
        }
        seen
    }

    #[test]
    fn every_chip_and_grouped_button_is_hit_where_it_is_drawn() {
        let mut checked = 0;
        for cfg in inventory_states() {
            let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
            let env = test_env(&t, &cfg);
            for width in [MIN_W, W] {
                let mut c = test_customize();
                // Tall enough that nothing is scrolled out of reach.
                let r = Rect::new(0.0, 0.0, width, 8000.0);
                let mut pages: Vec<(Option<(Kind, ModalTab)>, Tab)> = TABS.iter().map(|t| (None, t.0)).collect();
                for k in Kind::ALL.into_iter().filter(|&k| widget_has_settings(k)) {
                    pages.push((Some((k, ModalTab::Options)), Tab::Widgets));
                    pages.push((Some((k, ModalTab::Style)), Tab::Widgets));
                }
                for (modal, tab) in pages {
                    c.tab = tab;
                    c.modal = modal.map(|m| m.0);
                    if let Some((_, mt)) = modal {
                        c.modal_tab = mt;
                    }
                    let (area, b) = match modal {
                        Some((k, _)) => {
                            let (card, b) = c.build_modal(k, r, &env);
                            (card, b)
                        }
                        None => (r, c.build(r, &env)),
                    };
                    for it in &b.items {
                        let Item::Row { r: row, hint, ctl, id, disabled: false, .. } = it else { continue };
                        let wanted: Vec<(Rect, Hit)> = match ctl {
                            Ctl::Multi(chips) => pulse_page::row_chips(*row, true, ctl, &env)
                                .into_iter()
                                .zip(chips)
                                .map(|(at, c)| (at, if c.reason.is_some() { Hit::ChipNote(c.id) } else { Hit::Toggle(c.id) }))
                                .collect(),
                            Ctl::Chips(labels, _) => {
                                let Some(id) = *id else { continue };
                                pulse_page::row_chips(*row, hint.is_some(), ctl, &env)
                                    .into_iter()
                                    .enumerate()
                                    .take(labels.len())
                                    .map(|(i, at)| (at, Hit::Seg(id, i)))
                                    .collect()
                            }
                            Ctl::Buttons(actions) => groups::action_rects(*row, actions, &env).into_iter().zip(actions).map(|(at, a)| (at, Hit::Button(a.id))).collect(),
                            Ctl::Seg(labels, _) => {
                                if let Some(id) = *id {
                                    let sr = seg_rect(*row, labels, row.right() - 16.0, &env);
                                    let seg_w = sr.w / labels.len().max(1) as f32;
                                    assert!(seg_w >= 36.0, "{id:?} seg too narrow ({seg_w:.1} px) in {row:?}");
                                }
                                continue;
                            }
                            Ctl::IconSeg(items, _) => {
                                if let Some(id) = *id {
                                    let sr = icon_seg_rect(*row, items, row.right() - 16.0, &env);
                                    let seg_w = sr.w / items.len().max(1) as f32;
                                    assert!(seg_w >= 36.0, "{id:?} icon seg too narrow ({seg_w:.1} px) in {row:?}");
                                }
                                continue;
                            }
                            _ => continue,
                        };
                        for (at, want) in wanted {
                            assert!(at.x >= row.x && at.right() <= row.right() + 0.5 && at.bottom() <= row.bottom() + 0.5, "{want:?} spills out of {row:?}: {at:?}");
                            let point = Pt { x: at.cx(), y: at.cy() };
                            // A popup taller than the window clips its rows.
                            if area.contains(point) {
                                assert_eq!(c.hit(point, r, &env), Some(want), "{tab:?} {modal:?} {width}");
                                checked += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(checked > 50, "{checked}");
    }

    #[test]
    fn search_finds_a_chip_and_lists_only_the_matching_ones() {
        let cfg = Config::default();
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, &cfg);
        let mut c = test_customize();
        c.global_query.set("launch hop");
        let found: Vec<Vec<Id>> = c
            .build(Rect::new(0.0, 0.0, W, H), &env)
            .items
            .iter()
            .filter_map(|it| match it {
                Item::Row { ctl: Ctl::Multi(chips), .. } => Some(chips.iter().map(|c| c.id).collect()),
                _ => None,
            })
            .collect();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].len(), 1, "{found:?}");
    }

    #[test]
    fn button_groups_leave_their_text_room_in_any_window() {
        let cfg = Config::default();
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, &cfg);
        let mut checked = 0;
        for width in [MIN_W, 800.0, W] {
            for tab in [Tab::General, Tab::Advanced, Tab::Updates] {
                let mut c = test_customize();
                c.tab = tab;
                c.update_status.receive(crate::update::Status::Available(Customize::sample_dev_release()));
                for it in c.build(Rect::new(0.0, 0.0, width, 8000.0), &env).items {
                    let Item::Row { r: row, ctl: Ctl::Buttons(actions), .. } = it else { continue };
                    let first = groups::action_rects(row, &actions, &env)[0];
                    if groups::stacked(row.w, &actions) {
                        assert!(first.y >= row.y + 34.0 && first.x >= row.x, "{tab:?} {width}: {first:?} in {row:?}");
                    } else {
                        assert!(first.x - row.x - 28.0 >= 180.0, "{tab:?} {width}: {first:?} in {row:?}");
                    }
                    checked += 1;
                }
            }
        }
        assert!(checked >= 15, "{checked}");
    }

    #[test]
    fn search_still_finds_renamed_and_merged_settings() {
        let mut cfg = Config::default();
        cfg.capsules.custom_caps = true;
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, &cfg);
        let r = Rect::new(0.0, 0.0, W, H);
        for (query, id) in [
            ("contrast", Id::DockTextMode),
            ("24-hour", Id::Clock24),
            ("24 hour", Id::Clock24),
            ("sunday", Id::WidgetOptToggle(Kind::Clock, 1)),
            ("import settings", Id::Import),
            ("carousel", Id::CapsTaper),
            ("scroll arrows", Id::CapsEdgeFade),
            ("group windows", Id::WidgetOptToggle(Kind::Apps, 0)),
            ("data folder", Id::AdvOpenDataDir),
            ("log file", Id::AdvOpenLogFile),
            ("gradient colors", Id::GlassTintColor2),
        ] {
            let mut c = test_customize();
            c.global_query.set(query);
            let found: Vec<Id> = c.build(r, &env).items.iter().flat_map(row_ids).collect();
            assert!(found.contains(&id), "{query}: {found:?}");
            assert!(!found.contains(&Id::GlassStops), "{query}");
        }
    }

    /// Moving or merging rows must not lose a setting. A line leaves the list only when the
    /// control it names is replaced on purpose.
    #[test]
    fn every_setting_stays_reachable() {
        let seen = inventory();
        if std::env::var_os("SUIDOCK_PRINT_IDS").is_some() {
            for id in &seen {
                println!("ID {id}");
            }
        }
        let missing: Vec<&str> = include_str!("customize_ids.txt").lines().map(str::trim).filter(|l| !l.is_empty() && !seen.contains(*l)).collect();
        assert!(missing.is_empty(), "no longer reachable: {missing:?}");
    }

    /// Draws every page as raw BGRA into the folder `SUIDOCK_FRAMES`, to compare layouts.
    #[test]
    #[ignore]
    fn page_snapshots() {
        let Some(dir) = std::env::var_os("SUIDOCK_FRAMES").map(std::path::PathBuf::from) else { return };
        let gpu = crate::render::Gpu::new(false).unwrap();
        let cfg = Config::default();
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, &cfg);
        for (tab, name, ..) in TABS {
            let mut c = test_customize();
            c.tab = tab;
            let page = c.build(Rect::new(0.0, 0.0, W, H), &env);
            let view = c.view_for(Rect::new(0.0, 0.0, W, H), &env);
            let height = (view.y + page.height() + 24.0).max(H).ceil();
            let rows = page.items.iter().filter(|i| matches!(i, Item::Row { .. })).count();
            println!("{name}: rows={rows} screens={:.1}", page.height() / view.h);
            let target = crate::dock::pulse::render_check::Target::new(&gpu, W as u32, height as u32, 1.0);
            let r = Rect::new(0.0, 0.0, W, height);
            target.paint(&gpu, None, &|cv| {
                cv.fill_rect(r, t.surface_solid);
                c.draw(&mut Canvas::new(&gpu, 1.0), r, &env);
            });
            let file = format!("{}_{}x{}.bgra", name.replace(' ', "_"), W as u32, height as u32);
            std::fs::write(dir.join(file), target.pixels(&gpu)).unwrap();
        }
        // Every widget's settings popup, with tray styling on so that all its rows show.
        let mut cfg = Config::default();
        for k in Kind::ALL {
            if !on_any_dock(&cfg, k) {
                cfg.right.push(k.id().to_string());
            }
        }
        let env = test_env(&t, &cfg);
        for (size, prefix) in [((W, H), "popup"), ((MIN_W, MIN_H), "small")] {
            for k in Kind::ALL.into_iter().filter(|&k| widget_has_settings(k)) {
                let mut c = test_customize();
                c.modal = Some(k);
                let r = Rect::new(0.0, 0.0, size.0, size.1);
                let (card, _) = c.build_modal(k, r, &env);
                println!("{prefix} {}: height={}", k.id(), card.h);
                let target = crate::dock::pulse::render_check::Target::new(&gpu, r.w as u32, r.h as u32, 1.0);
                target.paint(&gpu, None, &|cv| {
                    cv.fill_rect(r, t.surface_solid);
                    let mut canvas = Canvas::new(&gpu, 1.0);
                    c.draw(&mut canvas, r, &env);
                    // There is no dock to preview from here, so a fresh widget stands in
                    // wherever drawing one has no side effects worth speaking of.
                    if matches!(k, Kind::Clock | Kind::Volume | Kind::Pomodoro | Kind::Start | Kind::VirtualDesktops) {
                        let stage = Customize::modal_stage(card, &env);
                        canvas.fill_rrect(stage, theme::RADIUS_MD, t.surface2);
                        let widget = crate::widgets::create(k);
                        let width = widget.width(&env, stage.w);
                        crate::dock::preview::draw_on_bar(&mut canvas, widget.as_ref(), width, stage, &env);
                    }
                });
                let file = format!("{prefix}-{}_{}x{}_{}_{}_{}_{}.bgra", k.id(), r.w as u32, r.h as u32, card.x as u32, card.y as u32, card.w.ceil() as u32, card.h.ceil() as u32);
                std::fs::write(dir.join(file), target.pixels(&gpu)).unwrap();
            }
        }
        let mut c = test_customize();
        c.tab = Tab::Options;
        c.options_pick = Some(Kind::Volume);
        let r = Rect::new(0.0, 0.0, MIN_W, 900.0);
        let target = crate::dock::pulse::render_check::Target::new(&gpu, r.w as u32, r.h as u32, 1.0);
        target.paint(&gpu, None, &|cv| {
            cv.fill_rect(r, t.surface_solid);
            c.draw(&mut Canvas::new(&gpu, 1.0), r, &env);
        });
        let file = format!("page-options_{0}x{1}_0_0_{0}_{1}.bgra", r.w as u32, r.h as u32);
        std::fs::write(dir.join(file), target.pixels(&gpu)).unwrap();
    }

    #[test]
    fn the_glass_shortcut_opens_the_glass_page_even_from_a_search() {
        let cfg = Config::default();
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, &cfg);
        for query in ["", "glass settings"] {
            let mut c = test_customize();
            c.tab = Tab::General;
            c.global_query.set(query);
            assert_eq!(c.act(Hit::Button(Id::FeaturedGlass), &env), Reply::Redraw);
            assert_eq!((c.tab, c.global_query.text.as_str()), (Tab::Glass, ""), "{query:?}");
        }
    }

    #[test]
    fn tabs_fit_sidebar() {
        let r = Rect::new(0.0, 0.0, W, H);
        let mut cfg = Config::default();
        cfg.effects.music_pulse = true;
        let last = Customize::entry_rects(r, &cfg).last().map(|(_, t)| t.bottom()).unwrap_or(0.0);
        assert!(last < H - 44.0, "tabs overlap the sidebar footer");
    }

    #[test]
    fn every_page_has_one_sidebar_entry_and_the_switcher_reaches_it() {
        for (tab, name, ..) in TABS {
            assert_eq!(GROUPS.iter().flat_map(|g| g.pages).filter(|p| p.0 == tab).count(), 1, "{name}");
        }
        let mut cfg = Config::default();
        cfg.effects.music_pulse = true;
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, &cfg);
        for width in [MIN_W, W] {
            let r = Rect::new(0.0, 0.0, width, H);
            for g in GROUPS.iter().filter(|g| g.pages.len() > 1) {
                let mut c = test_customize();
                c.tab = g.pages[0].0;
                let (area, pages) = c.switcher(r, &cfg).expect(g.name);
                assert!(area.right() <= r.right() && c.view_for(r, &env).y >= area.bottom(), "{}", g.name);
                for (i, (page, _)) in pages.iter().enumerate() {
                    let x = area.x + area.w * (i as f32 + 0.5) / pages.len() as f32;
                    assert_eq!(c.hit(Pt { x, y: area.cy() }, r, &env), Some(Hit::Page(*page)), "{}", g.name);
                }
                // The entry keeps the page already open.
                c.tab = g.pages[1].0;
                assert_eq!(c.entry_page(g, &cfg), g.pages[1].0);
            }
        }
        // Turning the pulse off must not take the switcher away and move the page.
        let mut off = cfg.clone();
        off.effects.music_pulse = false;
        let mut c = test_customize();
        c.tab = Tab::Effects;
        assert!(c.switcher(Rect::new(0.0, 0.0, W, H), &off).is_some());
    }

    #[test]
    fn every_widget_has_gallery_icon_and_desc() {
        for k in Kind::ALL {
            assert!(!widget_icon(k).is_empty(), "missing icon for {:?}", k);
            assert!(!widget_desc(k).is_empty(), "missing desc for {:?}", k);
        }
    }

    #[test]
    fn gallery_filters_by_category_and_query() {
        let cfg = Config::default();
        let mut c = test_customize();
        assert_eq!(c.filtered_widgets(&cfg).len(), Kind::ALL.len());
        c.widget_cat = 1; // On dock
        let active = c.filtered_widgets(&cfg);
        assert!(!active.is_empty() && active.iter().all(|k| zone_of(&cfg, *k).is_some()));
        c.widget_cat = 0;
        c.query.set("pomodoro");
        assert_eq!(c.filtered_widgets(&cfg), vec![Kind::Pomodoro]);
    }

    #[test]
    fn gallery_cards_stay_inside_row_bounds() {
        assert_eq!(gallery_cols(395.0), 1);
        assert_eq!(gallery_cols(515.0), 2);
        assert_eq!(gallery_cols(755.0), 3);
        assert_eq!(gallery_cols(1000.0), 4);
        for w in [395.0, 515.0, 755.0, 1000.0] {
            let cols = gallery_cols(w);
            let ch = gallery_card_h(gallery_card_w(w, cols));
            let row = Rect::new(220.0, 150.0, w, ch);
            for c in 0..cols {
                let card = card_rect(row, cols, c);
                assert!(card.w >= 235.0);
                assert!(card.h >= 120.0 && card.h <= 130.0);
                assert!(card_remove_rect(card).right() < card.right());
                assert!(card_zone_rect(card).bottom() < card.bottom());
                if c > 0 {
                    let prev = card_rect(row, cols, c - 1);
                    assert!((card.x - (prev.right() + CARD_GAP)).abs() < 0.01);
                }
            }
            let last = card_rect(row, cols, cols - 1);
            assert!((last.right() - row.right()).abs() < 0.05);
        }
    }

    #[test]
    fn customize_caption_and_min_size_layout() {
        let c = test_customize();
        let (mw, mh) = c.min_size().expect("customize must be resizable");
        assert_eq!((mw, mh), (MIN_W, MIN_H));
        let cfg = Config::default();
        let tk = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = Env {
            t: &tk,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: windows::Win32::Foundation::HWND::default(),
            scale: 1.0,
            bar: cfg.bar_height(),
            icon: cfg.icon_size(),
            edge: cfg.edge,
            monitor: windows::Win32::Foundation::RECT::default(),
            window: windows::Win32::Foundation::RECT::default(),
            primary: true,
            multi: false, dock: None,
        };
        let r = Rect::new(16.0, 16.0, mw, mh);
        assert!(c.caption_hit(Pt { x: r.x + 60.0, y: r.y + 30.0 }, r, &env));
        assert!(c.caption_hit(Pt { x: r.x + SIDE + 100.0, y: r.y + 30.0 }, r, &env));
        let cr = Customize::close_rect(r);
        assert!(!c.caption_hit(Pt { x: cr.cx(), y: cr.cy() }, r, &env));
        assert!(!c.caption_hit(Pt { x: r.x + SIDE + 100.0, y: r.y + HEADER + 20.0 }, r, &env));

        let last_tab = Customize::entry_rects(r, &cfg).last().map(|(_, t)| t.bottom()).unwrap_or(0.0);
        assert!(last_tab < r.bottom() - 44.0, "tabs overlap sidebar footer at min size");
        let v = Customize::view(r);
        let cols = gallery_cols(v.w);
        assert_eq!(cols, 1);
        let ch = gallery_card_h(gallery_card_w(v.w, cols));
        let card = card_rect(Rect::new(v.x, v.y, v.w, ch), cols, 0);
        assert!((card.w - v.w).abs() < 0.01 && card.right() <= v.right() + 0.01);
        assert_eq!(gallery_cols(Customize::view(Rect::new(0.0, 0.0, W, H)).w), 4);
    }

    #[test]
    fn glass_preset_highlights_and_custom_persists() {
        let mut c = Config::default();
        assert_eq!(c.glass_preset, Some(GlassPreset::Clear));

        apply_glass_preset(&mut c, GlassPreset::Frost);
        assert_eq!(c.glass_preset, Some(GlassPreset::Frost));
        assert_eq!(c.glass.frost, Some(4.2));

        mutate_glass(&mut c, |c| c.glass.frost = Some(2.7));
        assert_eq!(c.glass_preset, Some(GlassPreset::Custom));
        assert_eq!(c.custom_glass.as_ref().and_then(|g| g.frost), Some(2.7));

        apply_glass_preset(&mut c, GlassPreset::Frost);
        assert_eq!(c.glass_preset, Some(GlassPreset::Frost));
        assert_eq!(c.glass.frost, Some(4.2));

        apply_glass_preset(&mut c, GlassPreset::Custom);
        assert_eq!(c.glass_preset, Some(GlassPreset::Custom));
        assert_eq!(c.glass.frost, Some(2.7));
    }

    fn test_env<'a>(t: &'a theme::Tokens, cfg: &'a Config) -> Env<'a> {
        Env {
            t,
            cfg,
            now: chrono::Local::now(),
            hwnd: windows::Win32::Foundation::HWND::default(),
            scale: 1.0,
            bar: cfg.bar_height(),
            icon: cfg.icon_size(),
            edge: cfg.edge,
            monitor: windows::Win32::Foundation::RECT::default(),
            window: windows::Win32::Foundation::RECT::default(),
            primary: true,
            multi: false, dock: None,
        }
    }

    fn row_disabled_state(c: &Customize, cfg: &Config, id: Id) -> bool {
        let tk = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&tk, cfg);
        let r = Rect::new(0.0, 0.0, W, H);
        c.build(r, &env)
            .items
            .into_iter()
            .find_map(|it| match it {
                Item::Row { ctl: Ctl::Multi(chips), disabled, .. } => chips.iter().find(|c| c.id == id).map(|c| disabled || c.reason.is_some()),
                Item::Row { id: Some(row_id), disabled, .. } if row_id == id => Some(disabled),
                _ => None,
            })
            .unwrap_or_else(|| panic!("row {id:?} missing on {:?}", c.tab))
    }

    #[test]
    fn solid_style_disables_glass_rows_and_exposes_banner_action() {
        let mut c = test_customize();
        c.tab = Tab::Glass;
        let cfg = Config { style: Style::Black, ..Config::default() };
        c.expanded = ALL_MORE.to_vec();
        assert!(row_disabled_state(&c, &cfg, Id::LiveMode));
        assert!(row_disabled_state(&c, &cfg, Id::GlassFrost));
        assert!(row_disabled_state(&c, &cfg, Id::GlassSaturation));
        assert!(!row_disabled_state(&c, &cfg, Id::GlassTintColor));
        assert!(!row_disabled_state(&c, &cfg, Id::GlassShadow));

        let tk = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&tk, &cfg);
        let r = Rect::new(0.0, 0.0, W, H);
        let items = c.build(r, &env).items;

        // Disabled row cannot be hit.
        let frost_row = items
            .iter()
            .find_map(|it| match it {
                Item::Row { r, id: Some(Id::GlassFrost), .. } => Some(*r),
                _ => None,
            })
            .unwrap();
        let sr = slider_rect(frost_row);
        assert_eq!(c.hit(Pt { x: sr.cx(), y: sr.cy() }, r, &env), None);

        // Banner's one-click SwitchToGlass button is hit-tested cleanly.
        let (br, label) = items
            .iter()
            .find_map(|it| match it {
                Item::Banner { r, action: Some((label, Id::SwitchToGlass)), .. } => Some((*r, *label)),
                _ => None,
            })
            .unwrap();
        let btn = button_rect(br, label, &env);
        assert_eq!(c.hit(Pt { x: btn.cx(), y: btn.cy() }, r, &env), Some(Hit::Button(Id::SwitchToGlass)));
    }

    #[test]
    fn global_search_focus_and_typing_across_tabs() {
        let mut c = test_customize();
        c.tab = Tab::General;
        let cfg = Config::default();
        let tk = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = Env {
            t: &tk,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: windows::Win32::Foundation::HWND::default(),
            scale: 1.0,
            bar: cfg.bar_height(),
            icon: cfg.icon_size(),
            edge: cfg.edge,
            monitor: windows::Win32::Foundation::RECT::default(),
            window: windows::Win32::Foundation::RECT::default(),
            primary: true,
            multi: false, dock: None,
        };
        let r = Rect::new(16.0, 16.0, W, H);
        let sr = Customize::header_search_rect(r);
        let click_pt = Pt { x: sr.cx(), y: sr.cy() };
        assert!(!c.caption_hit(click_pt, r, &env));
        assert_eq!(c.hit(click_pt, r, &env), Some(Hit::GlobalQuery));
        c.click(click_pt, r, Btn::Left, Mods { shift: false, ctrl: false }, &env);
        assert!(c.search_focused);

        for ch in "glass".chars() {
            assert_eq!(c.char(ch, &env), Reply::Redraw);
        }
        assert_eq!(c.global_query.text, "glass");
        let built = c.build(r, &env);
        assert!(built.items.iter().any(|it| matches!(it, Item::Section { title, .. } if *title == "Glass")));

        assert_eq!(c.key(VK_ESCAPE.0, Mods { shift: false, ctrl: false }, &env), Reply::Redraw);
        assert!(!c.search_focused);
        assert!(c.global_query.text.is_empty());
    }

    fn has_row(c: &Customize, cfg: &Config, id: Id) -> bool {
        let tk = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&tk, cfg);
        c.build(Rect::new(0.0, 0.0, W, H), &env).items.iter().any(|it| matches!(it, Item::Row { id: Some(i), .. } if *i == id))
    }

    #[test]
    fn one_text_color_choice_sets_both_settings() {
        let mut c = Config { dock_text_color: "#ff0000".into(), ..Config::default() };
        set_text_mode(&mut c, 2);
        assert_eq!((c.adaptive_contrast, c.dock_text_color.as_str()), (AdaptiveContrast::Dark, ""));
        set_text_mode(&mut c, 3);
        // The accent leaves the contrast choice as it was, for when it is dropped again.
        assert_eq!((c.adaptive_contrast, c.dock_text_color.as_str()), (AdaptiveContrast::Dark, "accent"));
        set_text_mode(&mut c, 0);
        assert_eq!((c.adaptive_contrast, c.dock_text_color.as_str()), (AdaptiveContrast::Auto, ""));
    }

    #[test]
    fn fine_tuning_is_folded_until_asked_for_but_always_searchable() {
        let cfg = Config::default();
        let mut c = test_customize();
        c.tab = Tab::Glass;
        assert!(!has_row(&c, &cfg, Id::GlassIor));
        c.expanded.push(More::Optics);
        assert!(has_row(&c, &cfg, Id::GlassIor));
        c.expanded.clear();
        c.global_query.set("refractiveness");
        assert!(has_row(&c, &cfg, Id::GlassIor));
    }

    #[test]
    fn conditional_disabled_rules_across_tabs() {
        let mut c = test_customize();

        // Glass sub-dependencies under Liquid Glass.
        c.tab = Tab::Glass;
        c.expanded = ALL_MORE.to_vec();
        let default_glass = Config { style: Style::LiquidGlass, glass: GlassOverrides::default(), glass_preset: None, ..Config::default() };
        assert!(row_disabled_state(&c, &default_glass, Id::GlassReset));
        let mut cfg = Config { style: Style::LiquidGlass, live_mode: Some(LiveMode::Off), ..Config::default() };
        cfg.glass.capsules = Some(false);
        assert!(!row_disabled_state(&c, &cfg, Id::LiveMode));
        // Rows under something that is off are left out.
        assert!(!has_row(&c, &cfg, Id::LiveFps));
        assert!(!has_row(&c, &cfg, Id::GlassGradientAngle));
        assert!(row_disabled_state(&c, &cfg, Id::GlassSmoothK));
        assert!(!row_disabled_state(&c, &cfg, Id::GlassReset));

        cfg.renderer = Renderer::Gpu;
        cfg.live_mode = Some(LiveMode::Auto);
        cfg.glass.tint_color2 = Some("#8b5cf6".into());
        cfg.glass.capsules = Some(true);
        assert!(!row_disabled_state(&c, &cfg, Id::LiveFps));
        assert!(!row_disabled_state(&c, &cfg, Id::GlassGradientAngle));
        assert!(!row_disabled_state(&c, &cfg, Id::GlassSmoothK));
        assert!(!row_disabled_state(&c, &cfg, Id::GlassReset));

        // Dock: multi-monitor rows disabled when all_monitors is false.
        c.tab = Tab::Dock;
        cfg.all_monitors = false;
        assert!(row_disabled_state(&c, &cfg, Id::SecondaryMinimal));
        assert!(row_disabled_state(&c, &cfg, Id::AppsPerMonitor));
        cfg.all_monitors = true;
        assert!(!row_disabled_state(&c, &cfg, Id::SecondaryMinimal));
        assert!(!row_disabled_state(&c, &cfg, Id::AppsPerMonitor));

        // Options: Clock24 disabled for Analog, ClockSeconds disabled for Flip.
        c.tab = Tab::Options;
        c.options_pick = Some(Kind::Clock);
        cfg.clock_style = ClockStyle::Analog;
        assert!(row_disabled_state(&c, &cfg, Id::Clock24));
        assert!(!row_disabled_state(&c, &cfg, Id::ClockSeconds));
        cfg.clock_style = ClockStyle::Flip;
        assert!(!row_disabled_state(&c, &cfg, Id::Clock24));
        assert!(row_disabled_state(&c, &cfg, Id::ClockSeconds));

        // Command Bar: Not over fullscreen apps disabled when shortcut is Off.
        c.tab = Tab::Bar;
        let mut bar_cfg = Config::default();
        let mut opts = BarOpts::read(&bar_cfg);
        opts.hotkey = BarHotkey::Off;
        bar_cfg.set_opt(crate::bar::opts::KEY, &opts);
        assert!(row_disabled_state(&c, &bar_cfg, Id::BarFullscreen));
    }

    #[test]
    fn slider_reset_respects_active_presets_and_defaults() {
        // Custom size resets to None (the active Size preset).
        let mut c = Config { custom_size: Some(60.0), ..Config::default() };
        reset_slider_config(&mut c, Id::CustomSize, None, None, None);
        assert_eq!(c.custom_size, None);

        // Hover slider resets to active HoverPreset (Playful = 2 -> 1.45), or default without one.
        let mut c = Config { hover_effect: Some(HoverEffect::Magnify), ..Config::default() };
        c.hover.mag_scale = 1.75;
        reset_slider_config(&mut c, Id::HoverMagScale, None, Some(2), None);
        assert!((c.hover.mag_scale - 1.45).abs() < 0.001);
        reset_slider_config(&mut c, Id::HoverMagScale, None, None, None);
        assert!((c.hover.mag_scale - crate::config::HoverOpts::default().mag_scale).abs() < 0.001);

        // Glass slider resets to active GlassPreset (Frost) for preset-set fields, or None for others.
        let mut c = Config { style: Style::LiquidGlass, ..Config::default() };
        apply_glass_preset(&mut c, GlassPreset::Frost);
        mutate_glass(&mut c, |c| {
            c.glass.frost = Some(0.5);
            c.glass.thickness = Some(28.0);
        });
        reset_slider_config(&mut c, Id::GlassFrost, None, None, Some(GlassPreset::Frost));
        assert_eq!(c.glass.frost, Some(4.2));
        reset_slider_config(&mut c, Id::GlassThickness, None, None, Some(GlassPreset::Frost));
        assert_eq!(c.glass.thickness, None);
        // Without a glass preset, frost resets to None (the style default).
        reset_slider_config(&mut c, Id::GlassFrost, None, None, None);
        assert_eq!(c.glass.frost, None);

        // Light angle, Pomodoro, Timer, Media, Monitor, Clipboard, Files all reset to defaults.
        c.light_angle = 90.0;
        reset_slider_config(&mut c, Id::GlassLightAngle, None, None, None);
        assert_eq!(c.light_angle, -35.0);

        c.pomodoro.focus_min = 50;
        reset_slider_config(&mut c, Id::PomodoroFocus, None, None, None);
        assert_eq!(c.pomodoro.focus_min, crate::config::Pomodoro::default().focus_min);

        c.timer_minutes = 45;
        reset_slider_config(&mut c, Id::TimerMinutes, None, None, None);
        c.panel_frost = 4.0;
        reset_slider_config(&mut c, Id::PanelFrost, None, None, None);
        assert_eq!(c.panel_frost, crate::config::PANEL_FROST);
        assert_eq!(c.timer_minutes, Config::default().timer_minutes);

        let mut m = crate::widgets::media::Opts { max_width: 300.0, ..Default::default() };
        c.set_opt(Kind::NowPlaying.id(), &m);
        reset_slider_config(&mut c, Id::MediaMaxWidth, Some(Kind::NowPlaying), None, None);
        m = c.opt(Kind::NowPlaying.id());
        assert_eq!(m.max_width, crate::widgets::media::Opts::default().max_width);

        let mut mon = crate::widgets::monitors::Opts { warn_threshold: 85.0, ..Default::default() };
        c.set_opt(Kind::Cpu.id(), &mon);
        reset_slider_config(&mut c, Id::MonitorWarnThreshold(Kind::Cpu), Some(Kind::Cpu), None, None);
        mon = c.opt(Kind::Cpu.id());
        assert_eq!(mon.warn_threshold, crate::widgets::monitors::Opts::default().warn_threshold);

        let mut clips = crate::widgets::clips::ClipsCfg { max_items: 80, ..Default::default() };
        c.set_opt(Kind::Clipboard.id(), &clips);
        reset_slider_config(&mut c, Id::ClipsMaxItems, Some(Kind::Clipboard), None, None);
        clips = c.opt(Kind::Clipboard.id());
        assert_eq!(clips.max_items, crate::widgets::clips::ClipsCfg::default().max_items);

        let mut files = crate::widgets::files::Opts { max_items: 25, ..Default::default() };
        c.set_opt(Kind::Downloads.id(), &files);
        reset_slider_config(&mut c, Id::FilesMaxItems(Kind::Downloads), Some(Kind::Downloads), None, None);
        files = c.opt(Kind::Downloads.id());
        assert_eq!(files.max_items, crate::widgets::files::Opts::default().max_items);
    }

    #[test]
    fn dev_tab_visibility_and_update_modal() {
        let cfg = Config::default();
        let has_dev = Customize::visible_tabs(&cfg).any(|(t, ..)| t == Tab::Dev);
        assert_eq!(has_dev, crate::dev_mode());

        let mut c = test_customize();
        c.tab = Tab::Dev;
        let rel = Customize::sample_dev_release();
        c.update_notified_ver = Some(rel.version.clone());
        c.update_modal = Some(rel.clone());
        c.update_status.receive(crate::update::Status::Available(rel));
        assert!(c.update_modal.is_some());
        assert!(matches!(c.update_status, crate::update::Status::Available(_)));
    }

    #[test]
    fn a_monitor_view_picked_in_settings_always_takes_effect() {
        use crate::widgets::monitors::{MonitorView, Opts, Style as MonitorStyle};
        for from in 0..4 {
            for to in 0..4 {
                let mut c = Config::default();
                apply_widget_seg(&mut c, Kind::Cpu, 0, from);
                apply_widget_seg(&mut c, Kind::Cpu, 0, to);
                assert_eq!(c.opt::<Opts>(Kind::Cpu.id()).view_index(), to, "{from} to {to}");
            }
        }
        // What older configs saved still reads as the view they showed.
        let old = |style, view| Opts { style, view, ..Opts::default() }.view_index();
        assert_eq!(old(MonitorStyle::Spark, MonitorView::Value), 1);
        assert_eq!(old(MonitorStyle::Value, MonitorView::Sparkline), 1);
        assert_eq!(old(MonitorStyle::Icon, MonitorView::Bar), 3);
    }

    #[test]
    fn the_default_wheel_step_is_one_of_the_choices() {
        use crate::widgets::WHEEL_STEPS;
        assert!(WHEEL_STEPS.contains(&crate::widgets::volume::Opts::default().wheel_step));
        assert!(WHEEL_STEPS.contains(&crate::widgets::controls::brightness::Opts::default().wheel_step));
    }

    #[test]
    fn the_digital_clock_keeps_its_date_until_it_is_switched_off() {
        use crate::widgets::calendar::{CalendarCfg, DateDisplay};
        // What every earlier config that saved clock options holds.
        let old: CalendarCfg = serde_json::from_str(r#"{"show_date":"off"}"#).unwrap();
        assert_eq!(old.date_in(ClockStyle::Digital), DateDisplay::Short);
        assert_eq!(old.date_in(ClockStyle::Minimal), DateDisplay::Off);
        let mut c = Config::default();
        apply_widget_seg(&mut c, Kind::Clock, 0, 0);
        assert_eq!(c.opt::<CalendarCfg>(Kind::Clock.id()).date_in(ClockStyle::Digital), DateDisplay::Off);
        apply_widget_seg(&mut c, Kind::Clock, 0, 2);
        assert_eq!(c.opt::<CalendarCfg>(Kind::Clock.id()).date_in(ClockStyle::Digital), DateDisplay::WeekdayDate);
    }

    fn popup_ids(c: &Customize, cfg: &Config, k: Kind) -> Vec<Id> {
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, cfg);
        acting_ids(&c.build_modal(k, Rect::new(0.0, 0.0, W, H), &env).1)
    }

    #[test]
    fn a_search_ignores_punctuation_and_spaces() {
        assert!(text_matches("Wi-Fi", "wifi"));
        assert!(text_matches("Wireless connection toggle", "wireless toggle"));
        assert!(text_matches("Dark mode", "darkmode"));
        assert!(text_matches("Wi-Fi", "wi-fi"));
        assert!(!text_matches("Bluetooth", "wifi"));
        assert!(text_matches("anything", ""));
    }

    #[test]
    fn settings_that_do_nothing_are_not_offered() {
        let c = test_customize();
        let cfg = Config::default();
        assert!(!popup_ids(&c, &cfg, Kind::Network).contains(&Id::WidgetPreset(Preset::Alert(Kind::Network))));
        assert!(popup_ids(&c, &cfg, Kind::Cpu).contains(&Id::WidgetPreset(Preset::Alert(Kind::Cpu))));
        assert!(!popup_ids(&c, &cfg, Kind::Storage).contains(&Id::WidgetOptSeg(Kind::Storage, 1)));
        assert!(popup_ids(&c, &cfg, Kind::Ram).contains(&Id::WidgetOptSeg(Kind::Ram, 1)));
        let stack = popup_ids(&c, &cfg, Kind::Stack);
        assert!(!stack.iter().any(|id| matches!(id, Id::WidgetMenu(..))), "{stack:?}");
    }

    #[test]
    fn ai_limits_settings_offer_its_looks_and_reset_keeps_the_accounts() {
        use crate::limits::Opts;
        use crate::widgets::limits_styles::Style;
        let k = Kind::AiLimits;
        assert!(widget_has_options(k));
        let c = test_customize();
        let mut cfg = Config::default();
        let ids = popup_ids(&c, &cfg, k);
        for id in [Id::WidgetOptSeg(k, 0), Id::WidgetOptSeg(k, 1), Id::WidgetOptToggle(k, 0), Id::WidgetOptToggle(k, 1)] {
            assert!(ids.contains(&id), "{id:?} {ids:?}");
        }
        apply_widget_seg(&mut cfg, k, 1, 1);
        assert!(Opts::of(&cfg).upright());
        assert_eq!(Opts::of(&cfg).pools, crate::limits::Pools::Gemini);
        assert!(ids.contains(&Id::WidgetOptSeg(k, 2)), "{ids:?}");
        apply_widget_seg(&mut cfg, k, 2, 2);
        assert_eq!(Opts::of(&cfg).pools, crate::limits::Pools::Both);
        apply_widget_seg(&mut cfg, k, 0, 4);
        assert_eq!(Opts::of(&cfg).style, Style::ALL[4]);
        // The round styles have no direction.
        assert!(!popup_ids(&c, &cfg, k).contains(&Id::WidgetOptSeg(k, 1)));
        cfg.set_opt(k.id(), &Opts { codex: true, letters: true, ..Opts::of(&cfg) });
        widget_settings::reset_widget(&mut cfg, k);
        assert_eq!(Opts::of(&cfg), Opts { codex: true, ..Opts::default() });
    }

    #[test]
    fn preset_sliders_come_out_for_custom_values() {
        let mut c = test_customize();
        let mut cfg = Config::default();
        assert!(!popup_ids(&c, &cfg, Kind::Pomodoro).contains(&Id::PomodoroFocus));
        // Custom picked while the values still match a preset.
        c.custom_open.push(Preset::Pomodoro);
        assert!(popup_ids(&c, &cfg, Kind::Pomodoro).contains(&Id::PomodoroFocus));
        c.custom_open.clear();
        // Values that match none.
        cfg.pomodoro.focus_min = 33;
        assert!(popup_ids(&c, &cfg, Kind::Pomodoro).contains(&Id::PomodoroFocus));
    }

    #[test]
    fn every_preset_matches_itself_once_applied() {
        for p in Preset::all() {
            for i in 0..p.custom() {
                let mut c = Config::default();
                p.apply(&mut c, i);
                assert_eq!(p.matching(&c.sanitized()), Some(i), "{p:?} {i}");
            }
        }
    }

    #[test]
    fn widget_settings_page_shows_the_picked_widget_only() {
        let cfg = Config::default();
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, &cfg);
        let mut c = test_customize();
        c.tab = Tab::Options;
        let sections = |c: &Customize| -> Vec<&'static str> {
            c.build(Rect::new(0.0, 0.0, W, H), &env).items.iter().filter_map(|it| match it {
                Item::Section { title, .. } => Some(*title),
                _ => None,
            }).collect()
        };
        let widgets = options_widgets(&cfg);
        assert_eq!(sections(&c), vec![widgets[0].name()]);
        c.options_pick = Some(Kind::Clock);
        assert_eq!(sections(&c), vec![Kind::Clock.name()]);
        // A widget that has left the dock is not shown on.
        c.options_pick = Some(Kind::Stack);
        assert_eq!(sections(&c), vec![widgets[0].name()]);
    }

    #[test]
    fn popup_footer_buttons_are_hit_where_drawn_and_leave_room_at_the_smallest_size() {
        let mut off_dock = Config::default();
        off_dock.right.retain(|id| id != Kind::Clock.id());
        for cfg in [Config::default(), off_dock, Config { custom_size: Some(CUSTOM_SIZE_MAX), ..Config::default() }] {
            let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
            let env = test_env(&t, &cfg);
            let r = Rect::new(0.0, 0.0, MIN_W, MIN_H);
            let mut c = test_customize();
            c.modal = Some(Kind::Clock);
            let (card, _) = c.build_modal(Kind::Clock, r, &env);
            let (body, foot) = (Customize::modal_body(card, &env), Customize::modal_foot(card));
            assert!(card.y >= 0.0 && card.bottom() <= r.bottom(), "{card:?}");
            assert!(body.h >= 120.0, "{body:?}");
            assert!(body.bottom() <= foot.y && foot.bottom() <= card.bottom(), "{body:?} {foot:?}");
            for armed in [false, true] {
                c.armed = armed.then(|| (Id::ModalReset(Kind::Clock), Instant::now()));
                let actions = c.footer_actions(Kind::Clock, &cfg);
                for (at, a) in groups::action_rects(foot, &actions, &env).into_iter().zip(&actions) {
                    assert_eq!(c.hit(Pt { x: at.cx(), y: at.cy() }, r, &env), Some(Hit::Button(a.id)), "{armed}");
                }
            }
            if zone_of(&cfg, Kind::Clock).is_some() {
                let seg = Customize::footer_zone_rect(foot);
                assert_eq!(c.hit(Pt { x: seg.right() - 20.0, y: seg.cy() }, r, &env), Some(Hit::Zone(Kind::Clock, 2)));
            }
        }
    }

    #[test]
    fn the_second_click_of_reset_lands_on_the_same_button() {
        let cfg = Config::default();
        let t = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&t, &cfg);
        let r = Rect::new(0.0, 0.0, MIN_W, MIN_H);
        let mut c = test_customize();
        c.modal = Some(Kind::Clock);
        let (card, _) = c.build_modal(Kind::Clock, r, &env);
        let at = groups::action_rects(Customize::modal_foot(card), &c.footer_actions(Kind::Clock, &cfg), &env)[0];
        let point = Pt { x: at.cx(), y: at.cy() };
        c.armed = Some((Id::ModalReset(Kind::Clock), Instant::now()));
        assert_eq!(c.hit(point, r, &env), Some(Hit::Button(Id::ModalReset(Kind::Clock))));
    }

    #[test]
    fn reset_puts_looks_back_and_keeps_what_the_user_made() {
        use widget_settings::reset_widget;
        let mut c = Config::default();
        let mut files: crate::widgets::files::Opts = c.opt(Kind::Stack.id());
        (files.folder, files.max_items) = ("D:/stack".into(), 30);
        c.set_opt(Kind::Stack.id(), &files);
        reset_widget(&mut c, Kind::Stack);
        let files: crate::widgets::files::Opts = c.opt(Kind::Stack.id());
        assert_eq!((files.folder.as_str(), files.max_items), ("D:/stack", 15));

        let mut world: crate::widgets::worldclock::WorldCfg = c.opt(Kind::WorldClock.id());
        world.zones = serde_json::from_str(r#"[{"label":"Tokyo","tz":"Tokyo Standard Time"}]"#).unwrap();
        world.show_offset = !world.show_offset;
        c.set_opt(Kind::WorldClock.id(), &world);
        reset_widget(&mut c, Kind::WorldClock);
        let after: crate::widgets::worldclock::WorldCfg = c.opt(Kind::WorldClock.id());
        assert_eq!(after.zones, world.zones);
        assert_eq!(after.show_offset, crate::widgets::worldclock::WorldCfg::default().show_offset);

        let mut clips: crate::widgets::clips::ClipsCfg = c.opt(Kind::Clipboard.id());
        (clips.persist, clips.max_items) = (true, 80);
        c.set_opt(Kind::Clipboard.id(), &clips);
        c.background_clipboard = false;
        reset_widget(&mut c, Kind::Clipboard);
        let clips: crate::widgets::clips::ClipsCfg = c.opt(Kind::Clipboard.id());
        assert_eq!((clips.persist, clips.max_items, c.background_clipboard), (true, 30, false));

        c.pomodoro.focus_min = 50;
        c.clock_style = ClockStyle::Flip;
        reset_widget(&mut c, Kind::Pomodoro);
        assert_eq!(c.pomodoro.focus_min, 25);
        assert_eq!(c.clock_style, ClockStyle::Flip, "another widget's setting");
    }

    #[test]
    fn the_widget_picker_is_sorted_alphabetically() {
        let cfg = Config::default();
        let tk = theme::resolve(cfg.style, cfg.theme, true, None, None);
        let env = test_env(&tk, &cfg);
        let mut c = test_customize();
        c.tab = Tab::Options;
        let b = c.build(Rect::new(0.0, 0.0, W, H), &env);
        let names = b
            .items
            .iter()
            .find_map(|it| match it {
                Item::Row { ctl: Ctl::Chips(names, _), id: Some(Id::OptionsPick), .. } => Some(names.clone()),
                _ => None,
            })
            .expect("the picker");
        let mut sorted = names.clone();
        sorted.sort_by_key(|s| s.to_ascii_lowercase());
        assert_eq!(names, sorted);
    }
}
