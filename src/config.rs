//! Settings in %APPDATA%\SuiDock\config.json. Every field has a serde default so older or
//! partial files keep loading; `sanitized` clamps values and drops unknown widget ids.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::pulse_config::{PulseSettings, UserPreset};
use crate::widgets::Kind;

pub const VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Edge { #[default] Bottom, Top }

pub const CUSTOM_SIZE_MIN: f32 = 28.0;
pub const CUSTOM_SIZE_MAX: f32 = 80.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Size { Small, #[default] Medium, Large }

impl Size {
    /// Bar height in DIPs.
    pub fn bar(self) -> f32 {
        match self { Size::Small => 32.0, Size::Medium => 52.0, Size::Large => 64.0 }
    }
    pub fn icon(self) -> f32 {
        match self { Size::Small => 16.0, Size::Medium => 24.0, Size::Large => 28.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    #[default]
    #[serde(alias = "classic_glass", alias = "ios_glass")]
    LiquidGlass,
    Midnight,
    Black,
    White,
}

/// How the dock's glass meets the screen edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// Detached capsules with a gap to the screen edge.
    #[default]
    Floating,
    /// Curved shoulders blend into the screen edge.
    Docked,
    /// Flush with the edge, with square corners there.
    Flat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode { #[default] System, Dark, Light }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BatteryStyle { #[default] Battery, Ring, Core, Dots, Gauge }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClockStyle { #[default] Digital, Flip, Analog, Minimal, Stacked, Wide }

/// Who shades the glass. `Cpu` (WARP) costs ~1 MB and starts in milliseconds; `Gpu` costs
/// the graphics driver's ~50 MB and ~300 ms but frees the CPU during animations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Renderer { Cpu, #[default] Gpu }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DockMode { #[default] Reserved, AutoHide, Floating }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LiveMode { #[default] Off, Auto, Always }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AdaptiveContrast { #[default] Auto, Light, Dark }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlassPreset { Clear, Frost, Prism, Smoked, Custom }

/// What app icons do under the pointer. Legacy single-choice enum kept for config compatibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HoverEffect { #[default] None, Magnify, Lift, Wave, Jelly, Tilt }

/// Combinable hover animations for app icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HoverFlags {
    /// Gaussian magnification and smooth neighbor spacing.
    pub magnify: bool,
    /// Allow hovered icons to rise above/below the dock capsule.
    pub pop_out: bool,
    /// Gaussian vertical arch across hovered icon and neighbors.
    pub wave: bool,
    /// Focused vertical rise with a soft shadow beneath the icon.
    pub lift: bool,
    /// Cursor-tracking lean angle across the icon.
    pub tilt: bool,
    /// Elastic squash-and-stretch wobble on hover enter.
    pub jelly: bool,
    /// Crisp spring hop on hover enter.
    pub bounce: bool,
    /// Gentle continuous levitation while hovered.
    pub float_bob: bool,
}

impl HoverFlags {
    pub fn any(self) -> bool {
        self.magnify || self.pop_out || self.wave || self.lift || self.tilt || self.jelly || self.bounce || self.float_bob
    }

    /// Converts a legacy single `HoverEffect` into combinable flags.
    pub fn from_effect(e: HoverEffect) -> Self {
        match e {
            HoverEffect::None => Self::default(),
            HoverEffect::Magnify => Self { magnify: true, ..Self::default() },
            HoverEffect::Lift => Self { lift: true, ..Self::default() },
            HoverEffect::Wave => Self { wave: true, ..Self::default() },
            HoverEffect::Jelly => Self { jelly: true, ..Self::default() },
            HoverEffect::Tilt => Self { tilt: true, ..Self::default() },
        }
    }

    /// Best-matching legacy `HoverEffect` for backward compatibility.
    pub fn to_effect(self) -> HoverEffect {
        if !self.any() {
            HoverEffect::None
        } else if self.magnify {
            HoverEffect::Magnify
        } else if self.wave {
            HoverEffect::Wave
        } else if self.tilt {
            HoverEffect::Tilt
        } else if self.lift {
            HoverEffect::Lift
        } else if self.jelly {
            HoverEffect::Jelly
        } else {
            HoverEffect::Lift
        }
    }

    /// Curated combo presets: Off, Pop & Bounce, Pop & Tilt, Wave & Tilt, Jelly Pop.
    pub const PRESET_COUNT: usize = 5;

    pub fn from_preset(idx: usize) -> Self {
        match idx {
            0 => Self::default(),
            1 => Self { magnify: true, pop_out: true, bounce: true, ..Self::default() },
            2 => Self { magnify: true, pop_out: true, tilt: true, wave: true, ..Self::default() },
            3 => Self { wave: true, tilt: true, ..Self::default() },
            4 => Self { magnify: true, jelly: true, bounce: true, ..Self::default() },
            _ => Self::default(),
        }
    }

    pub fn preset_match(self) -> Option<usize> {
        (0..Self::PRESET_COUNT).find(|&i| Self::from_preset(i) == self)
    }
}

/// Fine-tuning parameters for app icon hover effects.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HoverOpts {
    pub mag_scale: f32,
    pub mag_spread: f32,
    pub lift_rise: f32,
    pub lift_shadow: f32,
    pub wave_rise: f32,
    pub jelly_amp: f32,
    pub tilt_deg: f32,
    pub bounce_height: f32,
    pub float_amp: f32,
    pub response: f32,
}

impl Default for HoverOpts {
    fn default() -> Self {
        Self {
            mag_scale: 1.0,
            mag_spread: 1.6,
            lift_rise: 5.0,
            lift_shadow: 0.22,
            wave_rise: 7.0,
            jelly_amp: 0.20,
            tilt_deg: 12.0,
            bounce_height: 7.0,
            float_amp: 2.5,
            response: 0.14,
        }
    }
}

/// Optional animations and glass effects. Short ones that answer something the user did
/// are on by default; the rest are off. Only `music_pulse` runs a timer while there is
/// nothing to show, and only while it is switched on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    pub spotlight: bool,
    /// The highlight behind the item under the pointer; off leaves it unmarked.
    pub hover_pill: bool,
    pub sliding_pill: bool,
    pub press_squish: bool,
    pub launch_hop: bool,
    pub attention_wiggle: bool,
    pub indicator_morph: bool,
    pub badge_pop: bool,
    pub pop_in_out: bool,
    pub startup_cascade: bool,
    pub liquid_press: bool,
    pub droplet: bool,
    pub prism_hover: bool,
    pub accent_bleed: bool,
    pub music_pulse: bool,
}

impl Default for Effects {
    fn default() -> Self {
        Effects {
            spotlight: false,
            hover_pill: true,
            sliding_pill: true,
            press_squish: true,
            launch_hop: true,
            attention_wiggle: true,
            indicator_morph: true,
            badge_pop: true,
            pop_in_out: true,
            startup_cascade: true,
            liquid_press: false,
            droplet: false,
            prism_hover: false,
            accent_bleed: false,
            music_pulse: true,
        }
    }
}

/// Optional per-parameter overrides on top of the active `Style` preset.
/// `None` inherits from the style so switching styles keeps uncustomized optics intact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlassOverrides {
    pub frost: Option<f32>,
    pub ior: Option<f32>,
    pub dispersion: Option<f32>,
    pub thickness: Option<f32>,
    pub bezel: Option<f32>,
    pub rim: Option<f32>,
    pub saturation: Option<f32>,
    pub tint_opacity: Option<f32>,
    /// "", "dark", "light", "accent", or "#rrggbb".
    pub tint_color: Option<String>,
    /// Optional second tint color for a glass gradient ("", "dark", "light", "accent", or "#rrggbb").
    pub tint_color2: Option<String>,
    /// Optional 3rd and 4th gradient stops for rich multi-color / Neat-style gradients.
    pub tint_color3: Option<String>,
    pub tint_color4: Option<String>,
    /// Gradient angle in degrees (-180..=180, 0 = left to right).
    pub tint_gradient_angle: Option<f32>,
    /// Animate gradient colors with a smooth Neat-inspired multi-wave flow.
    pub gradient_animated: bool,
    /// Gradient colours from the playing song's cover art, while it plays. Read from the
    /// dock's overrides only.
    pub gradient_from_music: bool,
    /// Animated gradient speed multiplier (0.2..=4.0, default 1.0).
    pub gradient_speed: Option<f32>,
    /// Horizontal and vertical gradient tightness/scale (0.5..=6.0).
    pub gradient_scale_x: Option<f32>,
    pub gradient_scale_y: Option<f32>,
    pub shadow: Option<f32>,
    pub smooth_k: Option<f32>,
    pub capsules: Option<bool>,
    pub reflection: Option<f32>,
    pub grain: Option<f32>,
    pub hover_lift: Option<f32>,
}

impl Default for GlassOverrides {
    fn default() -> Self {
        GlassOverrides {
            frost: Default::default(),
            ior: Default::default(),
            dispersion: Default::default(),
            thickness: Default::default(),
            bezel: Default::default(),
            rim: Default::default(),
            saturation: Default::default(),
            tint_opacity: Default::default(),
            tint_color: Default::default(),
            tint_color2: Default::default(),
            tint_color3: Default::default(),
            tint_color4: Default::default(),
            tint_gradient_angle: Default::default(),
            gradient_animated: Default::default(),
            gradient_from_music: true,
            gradient_speed: Default::default(),
            gradient_scale_x: Default::default(),
            gradient_scale_y: Default::default(),
            shadow: Default::default(),
            smooth_k: Default::default(),
            capsules: Default::default(),
            reflection: Default::default(),
            grain: Default::default(),
            hover_lift: Default::default(),
        }
    }
}

/// Mouse wheel precedence when hovering a scrollable separate capsule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WheelMode {
    /// Scroll the capsule horizontally first; cycle app windows only when not overflowing.
    #[default]
    ScrollFirst,
    /// Cycle hovered app windows first; hold Shift or use horizontal wheel to scroll the capsule.
    AppCycleFirst,
}

/// How widgets/apps are aligned inside a dock or capsule when it has extra width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentAlign {
    Left,
    #[default]
    Center,
    Right,
    Distributed,
}

impl ContentAlign {
    pub const ALL: [ContentAlign; 4] = [
        ContentAlign::Left,
        ContentAlign::Center,
        ContentAlign::Right,
        ContentAlign::Distributed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ContentAlign::Left => "Left",
            ContentAlign::Center => "Center",
            ContentAlign::Right => "Right",
            ContentAlign::Distributed => "Distributed",
        }
    }

    pub fn index(self) -> usize {
        match self {
            ContentAlign::Left => 0,
            ContentAlign::Center => 1,
            ContentAlign::Right => 2,
            ContentAlign::Distributed => 3,
        }
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(ContentAlign::Center)
    }

    pub fn next(self) -> Self {
        Self::from_index((self.index() + 1) % Self::ALL.len())
    }
}

/// Where an inline custom dock pill sits on the dock bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InlineSide {
    BesideLeft,
    Left,
    #[default]
    Right,
    BesideRight,
}

impl InlineSide {
    pub const ALL: [InlineSide; 4] = [InlineSide::BesideLeft, InlineSide::Left, InlineSide::Right, InlineSide::BesideRight];

    pub fn index(self) -> usize {
        match self {
            InlineSide::BesideLeft => 0,
            InlineSide::Left => 1,
            InlineSide::Right => 2,
            InlineSide::BesideRight => 3,
        }
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or_default()
    }
}

impl CapsuleOpts {
    pub fn effective_min(&self, zi: usize) -> Option<f32> {
        match zi {
            0 => self.min_left_width.or(self.min_side_width),
            1 => self.min_center_width,
            2 => self.min_right_width.or(self.min_side_width),
            _ => None,
        }
    }

    pub fn effective_max(&self, zi: usize) -> Option<f32> {
        match zi {
            0 => self.max_left_width.or(self.max_side_width),
            1 => self.max_center_width,
            2 => self.max_right_width.or(self.max_side_width),
            _ => None,
        }
    }

    pub fn align(&self, zi: usize) -> ContentAlign {
        match zi {
            0 => self.left_align,
            1 => self.center_align,
            2 => self.right_align,
            _ => ContentAlign::Center,
        }
    }

    pub fn set_align(&mut self, zi: usize, align: ContentAlign) {
        match zi {
            0 => self.left_align = align,
            1 => self.center_align = align,
            2 => self.right_align = align,
            _ => {}
        }
    }
}

/// User-created inline custom dock pill rendered beside the main center dock.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomDockCfg {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Place to the Left or Right of the main center dock.
    pub placement: InlineSide,
    /// Where widgets anchor inside this dock when it has extra width.
    pub align: ContentAlign,
    /// Show only on the main (primary) monitor by default: what a monitor does that has
    /// no entry in `monitors`.
    pub main_only: bool,
    /// Monitors this dock was switched on or off for, by Windows device name.
    pub monitors: std::collections::BTreeMap<String, bool>,
    /// Manual dock width in DIPs (`None` = auto-fit content).
    pub width: Option<f32>,
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub scroll_on_overflow: bool,
    pub widgets: Vec<String>,
}

impl Default for CustomDockCfg {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "Custom Dock".into(),
            enabled: true,
            placement: InlineSide::Right,
            align: ContentAlign::Center,
            main_only: true,
            monitors: Default::default(),
            width: None,
            min_width: None,
            max_width: None,
            scroll_on_overflow: true,
            widgets: vec!["notes".into(), "todos".into()],
        }
    }
}

impl CustomDockCfg {
    /// Whether this dock appears on the monitor `device`.
    pub fn shown_on(&self, device: &str, primary: bool) -> bool {
        self.monitors.get(device).copied().unwrap_or(primary || !self.main_only)
    }

    /// Shows or hides the dock on `device`. `connected` lists every monitor there is now,
    /// with whether it is the main one: choosing all of them, or the main one alone, also
    /// settles what a monitor plugged in later does.
    pub fn set_shown_on(&mut self, device: &str, shown: bool, connected: &[(String, bool)]) {
        if device.trim().is_empty() {
            return;
        }
        self.monitors.insert(device.to_string(), shown);
        let on: Vec<bool> = connected.iter().map(|(d, primary)| self.shown_on(d, *primary)).collect();
        if connected.len() > 1 {
            if on.iter().all(|&o| o) {
                self.main_only = false;
            } else if connected.iter().zip(&on).all(|((_, primary), &o)| o == *primary) {
                self.main_only = true;
            }
        }
    }
}

/// Per-monitor dock visibility, side-capsule selection, and optional layout/appearance overrides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorDockOpts {
    /// Whether a dock is shown on this monitor.
    pub enabled: bool,
    /// Show the Left zone / side dock on this monitor.
    pub show_left: bool,
    /// Show the Center zone / dock on this monitor.
    pub show_center: bool,
    /// Show the Right zone / side dock on this monitor.
    pub show_right: bool,
    /// When true, the optional per-monitor overrides below apply instead of global Dock settings.
    pub custom_settings: bool,
    /// Per-monitor dock edge (`None` = inherit global `cfg.edge`).
    pub edge: Option<Edge>,
    /// Per-monitor behavior mode (`None` = inherit global `cfg.mode`).
    pub mode: Option<DockMode>,
    /// Per-monitor dock shape (`None` = inherit global `cfg.shape`).
    pub shape: Option<Shape>,
    /// Per-monitor capsule grouping (`None` = inherit global `cfg.glass.capsules`).
    pub capsules: Option<Option<bool>>,
    /// Per-monitor minimal dock (`None` = inherit global `cfg.minimal`).
    pub minimal: Option<bool>,
    /// Per-monitor overlay windows (`None` = inherit global `cfg.overlap_windows`).
    pub overlap_windows: Option<bool>,
    /// Per-monitor dock size (`None` = inherit global `cfg.size` / `cfg.custom_size`).
    pub size: Option<Size>,
}

impl Default for MonitorDockOpts {
    fn default() -> Self {
        Self {
            enabled: true,
            show_left: true,
            show_center: true,
            show_right: true,
            custom_settings: false,
            edge: None,
            mode: None,
            shape: None,
            capsules: None,
            minimal: None,
            overlap_windows: None,
            size: None,
        }
    }
}

impl MonitorDockOpts {
    /// True if this monitor should host a dock window at all.
    pub fn any_visible(&self) -> bool {
        self.enabled && (self.show_left || self.show_center || self.show_right)
    }
}

/// Per-monitor drag-resized dock widths when `drag_resize_sync` is off.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorResizeOpts {
    pub bar_width: Option<f32>,
    pub min_left_width: Option<f32>,
    pub max_left_width: Option<f32>,
    pub min_center_width: Option<f32>,
    pub max_center_width: Option<f32>,
    pub min_right_width: Option<f32>,
    pub max_right_width: Option<f32>,
    pub custom_docks: std::collections::BTreeMap<String, f32>,
}

impl MonitorResizeOpts {
    pub fn is_empty(&self) -> bool {
        self.bar_width.is_none()
            && self.min_left_width.is_none()
            && self.max_left_width.is_none()
            && self.min_center_width.is_none()
            && self.max_center_width.is_none()
            && self.min_right_width.is_none()
            && self.max_right_width.is_none()
            && self.custom_docks.is_empty()
    }

    pub fn bounds(&self, zi: usize) -> (Option<f32>, Option<f32>) {
        match zi {
            0 => (self.min_left_width, self.max_left_width),
            1 => (self.min_center_width, self.max_center_width),
            2 => (self.min_right_width, self.max_right_width),
            _ => (None, None),
        }
    }
}

/// Fine customization for separate zone capsules (`glass.capsules == true`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CapsuleOpts {
    pub custom_caps: bool,
    /// Min width of the center capsule in DIPs (`None` = auto fit content).
    pub min_center_width: Option<f32>,
    /// Max width of the center capsule in DIPs (`None` = auto screen-fit).
    pub max_center_width: Option<f32>,
    /// Min width of each side capsule in DIPs (`None` = auto fit content).
    pub min_side_width: Option<f32>,
    /// Max width of each side capsule in DIPs (`None` = auto 1/3 screen).
    pub max_side_width: Option<f32>,
    /// Independent Left capsule min/max width overrides (set by on-dock drag-resize).
    pub min_left_width: Option<f32>,
    pub max_left_width: Option<f32>,
    /// Independent Right capsule min/max width overrides (set by on-dock drag-resize).
    pub min_right_width: Option<f32>,
    pub max_right_width: Option<f32>,
    /// Per-capsule content alignment when a capsule has extra width.
    pub left_align: ContentAlign,
    pub center_align: ContentAlign,
    pub right_align: ContentAlign,
    pub scroll_enabled: bool,
    /// Seamless wrap-around carousel looping when a capsule overflows.
    pub scroll_loop: bool,
    /// Snap to the nearest slot boundary when scrolling settles.
    pub scroll_snap: bool,
    /// Soft alpha fade on clipped capsule edges.
    pub scroll_edge_fade: bool,
    /// Thin 2 px scroll thumb along the bottom/top edge of a scrolled capsule.
    pub scroll_indicator: bool,
    /// Gentle auto-pan when hovering within 16 px of a clipped edge.
    pub scroll_edge_pan: bool,
    pub wheel_priority: WheelMode,
    /// Space between separate capsules in DIPs (`None` = default GAP).
    pub capsule_gap: Option<f32>,
    /// Horizontal inner padding inside each capsule in DIPs (`None` = default PAD).
    pub capsule_pad: Option<f32>,
    /// Keep the center capsule dead-center on screen even if side capsules are asymmetric.
    pub center_lock: bool,
    /// Gently dim non-hovered capsules when the pointer is over a capsule.
    pub dim_inactive: bool,
    /// Subtle scale taper near clipped edges in scrollable capsules.
    pub carousel_taper: bool,
}

impl Default for CapsuleOpts {
    fn default() -> Self {
        Self {
            custom_caps: false,
            min_center_width: None,
            max_center_width: None,
            min_side_width: None,
            max_side_width: None,
            min_left_width: None,
            max_left_width: None,
            min_right_width: None,
            max_right_width: None,
            left_align: ContentAlign::Center,
            center_align: ContentAlign::Center,
            right_align: ContentAlign::Center,
            scroll_enabled: true,
            scroll_loop: false,
            scroll_snap: true,
            scroll_edge_fade: true,
            scroll_indicator: true,
            scroll_edge_pan: false,
            wheel_priority: WheelMode::ScrollFirst,
            capsule_gap: None,
            capsule_pad: None,
            center_lock: false,
            dim_inactive: false,
            carousel_taper: false,
        }
    }
}

/// Lightweight drop shadow for dock text and icons.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextShadowCfg {
    pub enabled: bool,
    /// "#rrggbb", empty = black (#000000).
    pub color: String,
    pub opacity: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub softness: f32,
    pub icons: bool,
}

impl Default for TextShadowCfg {
    fn default() -> Self {
        TextShadowCfg {
            enabled: true,
            color: "#1e293b".into(),
            opacity: 0.5,
            offset_x: 0.0,
            offset_y: 1.0,
            softness: 1.0,
            icons: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    #[default]
    Default,
    Work,
    Gaming,
    Minimal,
}

impl Profile {
    #[allow(dead_code)]
    pub fn name(self) -> &'static str {
        match self {
            Profile::Default => "Default",
            Profile::Work => "Work",
            Profile::Gaming => "Gaming",
            Profile::Minimal => "Minimal",
        }
    }

    /// Widget preset for the profile (`None` = use the user's configured left/center/right).
    pub fn zones(self) -> Option<[Vec<String>; 3]> {
        let ids = |v: &[Kind]| v.iter().map(|k| k.id().to_string()).collect();
        match self {
            Profile::Default => None,
            Profile::Work => Some([
                ids(&[Kind::Start, Kind::Pomodoro]),
                ids(&[Kind::Apps]),
                ids(&[Kind::Todos, Kind::Notes, Kind::Clock, Kind::ShowDesktop]),
            ]),
            Profile::Gaming => Some([ids(&[Kind::Start]), ids(&[Kind::Apps]), ids(&[Kind::Volume, Kind::Clock])]),
            Profile::Minimal => Some([ids(&[Kind::Start]), ids(&[Kind::Apps]), ids(&[Kind::Clock, Kind::ShowDesktop])]),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Pin {
    pub path: String,
    pub args: String,
    /// AppUserModelID when known, used to match running windows to the pin.
    pub aumid: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Pomodoro {
    pub focus_min: u32,
    pub short_break_min: u32,
    pub long_break_min: u32,
    pub rounds_before_long: u32,
}

impl Default for Pomodoro {
    fn default() -> Self {
        Pomodoro { focus_min: 25, short_break_min: 5, long_break_min: 15, rounds_before_long: 4 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub edge: Edge,
    pub size: Size,
    /// Custom bar height in DIPs from the size slider; `None` uses the `size` preset.
    pub custom_size: Option<f32>,
    pub style: Style,
    pub theme: ThemeMode,
    /// "#rrggbb", empty = Sui Blue, "system" = Windows accent.
    pub accent: String,
    pub mode: DockMode,
    /// See `effective_shape`.
    pub shape: Shape,
    /// Tuck the dock into a thin line while the pointer is away; windows get the full screen.
    /// Takes precedence over reserving space or sliding away (`mode`).
    pub minimal: bool,
    /// Keep the full dock visible while apps ignore its reserved space and use the full screen.
    pub overlap_windows: bool,
    pub renderer: Renderer,
    /// Widget ids per zone (see `widgets::Kind::id`).
    pub left: Vec<String>,
    pub center: Vec<String>,
    pub right: Vec<String>,
    pub pins: Vec<Pin>,
    /// Light direction in degrees, 0 = from the top, clockwise.
    pub light_angle: f32,
    /// Read only while `hover_effect` is unset (older configs).
    pub magnify: bool,
    /// See `effective_hover`.
    pub hover_effect: Option<HoverEffect>,
    /// Combinable hover animations; falls back to `effective_hover()` while unset.
    pub hover_fx: Option<HoverFlags>,
    pub hover: HoverOpts,
    pub effects: Effects,
    /// Endpoint id of the output the music pulse listens to; empty = the Windows default.
    pub pulse_output: String,
    #[serde(deserialize_with = "crate::pulse_config::lenient")]
    pub pulse: PulseSettings,
    /// The user's own pulse presets.
    #[serde(deserialize_with = "crate::pulse_config::lenient_list")]
    pub pulse_presets: Vec<UserPreset>,
    /// Restore the taskbar from a watchdog process if SuiDock dies.
    pub guard: bool,
    /// Auto-update mode: 0 off, 1 notify, 2 automatic.
    pub update_mode: usize,
    /// The newest version the update widget was placed for, so each version places it once.
    pub update_announced: String,
    /// Move the Windows Start menu to the dock's Start button when it opens.
    pub start_at_dock: bool,
    pub clock_seconds: bool,
    pub clock_24h: bool,
    pub clock_style: ClockStyle,
    pub battery_style: BatteryStyle,
    pub pomodoro: Pomodoro,
    pub timer_minutes: u32,
    /// Per-widget settings owned by each widget module, keyed by widget id (see `opt`).
    pub widgets: std::collections::BTreeMap<String, serde_json::Value>,
    /// Shared per-widget visual style overrides (`Look`), keyed by widget id.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub widget_looks: std::collections::BTreeMap<String, crate::dock::widget_look::Look>,
    /// One dock per monitor; false = primary monitor only.
    pub all_monitors: bool,
    /// Secondary docks show only Apps (plus Start and Clock) when true; else they mirror.
    pub secondary_minimal: bool,
    /// Apps on a dock list only windows on that dock's monitor.
    pub apps_per_monitor: bool,
    /// Show pinned apps only on the primary (main) monitor dock.
    pub pinned_primary_only: bool,
    /// Live desktop capture behind glass (T2, GPU renderer only).
    pub live_glass: bool,
    /// Live glass capture mode (`None` falls back to `live_glass` for older configs).
    pub live_mode: Option<LiveMode>,
    /// Maximum live-capture frame rate (15..=60).
    pub live_fps: u32,
    /// Apply glass shader to popover panels (false = solid surface).
    pub panel_glass: bool,
    /// Live desktop capture behind popover panels (also needs `live_mode` on and the GPU renderer).
    pub panel_live: bool,
    /// Blur / frost of popover panels, independent of the dock's own glass frost.
    pub panel_frost: f32,
    /// Override adaptive text contrast over glass on the dock itself.
    pub adaptive_contrast: AdaptiveContrast,
    /// Custom dock text color ("", "accent", or "#rrggbb").
    pub dock_text_color: String,
    /// Lightweight drop shadow behind dock text and icons.
    pub text_shadow: TextShadowCfg,
    /// Fine-grained overrides for the active glass style.
    pub glass: GlassOverrides,
    /// Active optical preset (`None` = style default).
    pub glass_preset: Option<GlassPreset>,
    /// Saved user-customized glass preset, persisted across preset switches.
    pub custom_glass: Option<GlassOverrides>,
    /// Active widget profile (`Default` uses `left`/`center`/`right`).
    pub profile: Profile,
    /// Automatically switch to `Profile::Gaming` while a fullscreen app runs.
    pub auto_profile_fullscreen: bool,
    /// Automatically switch to `Profile::Minimal` while Windows battery saver is on.
    pub auto_profile_battery: bool,
    /// Dim distractions and shift glass tint during Pomodoro focus rounds.
    pub focus_mode: bool,
    /// Hovering Show desktop activates DWM desktop peek.
    pub desktop_peek: bool,
    /// Show app progress bars and unread badges on app icons.
    pub app_badges: bool,
    /// Track foreground app screen time & timeline in the background while SuiDock is running.
    pub background_screen_time: bool,
    /// Sound and behaviour of the alert cards (timers, reminders).
    pub alerts: crate::alerts::AlertCfg,
    /// Capture clipboard history in the background while SuiDock is running.
    pub background_clipboard: bool,
    /// Fine customization for separate zone capsules.
    pub capsules: CapsuleOpts,
    /// Allow dragging the left/right edges of separated capsules, bar docks, or custom docks to resize.
    pub drag_resize: bool,
    /// When true, drag-resizing updates all monitors; when false, each monitor keeps its own sizes.
    pub drag_resize_sync: bool,
    /// Manual width in DIPs for a unified floating bar dock (`None` = auto-fit).
    pub bar_width: Option<f32>,
    /// Per-monitor dock & side-dock visibility keyed by Windows display device name (e.g. `\\.\DISPLAY2`).
    pub monitor_docks: std::collections::BTreeMap<String, MonitorDockOpts>,
    /// Per-monitor drag-resized dock widths keyed by Windows display device name.
    pub monitor_resizes: std::collections::BTreeMap<String, MonitorResizeOpts>,
    /// User-created custom docks (bar or separated capsules).
    pub custom_docks: Vec<CustomDockCfg>,
}

/// Default blur / frost of popover panels and menus.
pub const PANEL_FROST: f32 = 2.0;

impl Default for Config {
    fn default() -> Self {
        let ids = |v: &[Kind]| v.iter().map(|k| k.id().to_string()).collect();
        Config {
            version: VERSION,
            edge: Edge::Bottom,
            size: Size::Medium,
            custom_size: None,
            style: Style::LiquidGlass,
            theme: ThemeMode::System,
            accent: "system".into(),
            mode: DockMode::Reserved,
            shape: Shape::Floating,
            minimal: false,
            overlap_windows: false,
            renderer: Renderer::Gpu,
            left: ids(&[Kind::Start, Kind::Pomodoro]),
            center: ids(&[Kind::Apps]),
            right: ids(&[Kind::NowPlaying, Kind::Tray, Kind::Volume, Kind::Battery, Kind::Notifications, Kind::Clock, Kind::ShowDesktop]),
            pins: Vec::new(),
            light_angle: -35.0,
            magnify: false,
            hover_effect: Some(HoverEffect::Lift),
            hover_fx: None,
            hover: HoverOpts::default(),
            effects: Effects::default(),
            pulse_output: String::new(),
            pulse: crate::pulse_config::PulseSettings {
                look: crate::pulse_config::Builtin::Minimal.look(),
                ..crate::pulse_config::PulseSettings::default()
            },
            pulse_presets: Vec::new(),
            guard: true,
            update_mode: crate::update::MODE_NOTIFY,
            update_announced: String::new(),
            start_at_dock: true,
            clock_seconds: false,
            clock_24h: true,
            clock_style: ClockStyle::Digital,
            battery_style: BatteryStyle::Battery,
            pomodoro: Pomodoro::default(),
            timer_minutes: 10,
            widgets: Default::default(),
            widget_looks: Default::default(),
            all_monitors: true,
            secondary_minimal: true,
            apps_per_monitor: true,
            pinned_primary_only: false,
            live_glass: true,
            live_mode: Some(LiveMode::Always),
            live_fps: 60,
            panel_glass: true,
            panel_live: true,
            panel_frost: PANEL_FROST,
            adaptive_contrast: AdaptiveContrast::Auto,
            dock_text_color: String::new(),
            text_shadow: TextShadowCfg::default(),
            glass: GlassOverrides {
                frost: Some(0.4),
                ior: Some(1.65),
                dispersion: Some(0.015),
                tint_opacity: Some(0.06),
                reflection: Some(1.2),
                ..GlassOverrides::default()
            },
            glass_preset: Some(GlassPreset::Clear),
            custom_glass: None,
            profile: Profile::Default,
            auto_profile_fullscreen: false,
            auto_profile_battery: false,
            focus_mode: false,
            desktop_peek: false,
            app_badges: false,
            alerts: Default::default(),
            background_screen_time: true,
            background_clipboard: true,
            capsules: CapsuleOpts::default(),
            drag_resize: true,
            drag_resize_sync: true,
            bar_width: None,
            monitor_docks: Default::default(),
            monitor_resizes: Default::default(),
            custom_docks: Vec::new(),
        }
    }
}

impl Config {
    pub fn look(&self, k: Kind) -> crate::dock::widget_look::Look {
        self.widget_looks.get(k.id()).cloned().unwrap_or_default()
    }

    pub fn look_ref(&self, k: Kind) -> &crate::dock::widget_look::Look {
        self.widget_looks.get(k.id()).unwrap_or(&crate::dock::widget_look::DEFAULT_LOOK)
    }

    pub fn set_look(&mut self, k: Kind, look: crate::dock::widget_look::Look) {
        let clean = look.sanitized();
        if clean.is_default() {
            self.widget_looks.remove(k.id());
        } else {
            self.widget_looks.insert(k.id().to_string(), clean);
        }
    }

    /// Returns per-monitor dock visibility options for `device`, defaulting to all enabled.
    pub fn monitor_opts(&self, device: &str) -> MonitorDockOpts {
        self.monitor_docks.get(device).cloned().unwrap_or_default()
    }

    /// Whether another monitor than the main one needs a dock window: for one of its own
    /// zones, or for a custom dock shown there.
    pub fn hosts_dock(&self, device: &str) -> bool {
        let m = self.monitor_opts(device);
        m.any_visible() || (m.enabled && self.custom_docks.iter().any(|d| d.enabled && d.shown_on(device, false)))
    }

    /// Updates per-monitor dock visibility options for `device` (prunes default entries).
    pub fn set_monitor_opts(&mut self, device: String, opts: MonitorDockOpts) {
        if device.trim().is_empty() {
            return;
        }
        if opts == MonitorDockOpts::default() {
            self.monitor_docks.remove(&device);
        } else {
            self.monitor_docks.insert(device, opts);
        }
    }

    /// Changes how the dock on one monitor sits and behaves (edge, mode, minimal, overlay):
    /// `change` sees that monitor's effective settings, and what it alters becomes the
    /// monitor's own. The main monitor keeps changing the shared settings until it has
    /// its own.
    pub fn change_dock_on(&mut self, device: &str, primary: bool, change: impl FnOnce(&mut Config)) {
        let mut mo = self.monitor_opts(device);
        if device.trim().is_empty() || (primary && !mo.custom_settings) {
            return change(self);
        }
        if !mo.custom_settings {
            // Left over from an earlier time it had its own: they must not come back.
            mo = MonitorDockOpts { enabled: mo.enabled, show_left: mo.show_left, show_center: mo.show_center, show_right: mo.show_right, custom_settings: true, ..Default::default() };
            self.set_monitor_opts(device.to_string(), mo.clone());
        }
        let before = self.for_monitor(device).into_owned();
        let mut after = before.clone();
        change(&mut after);
        if after.edge != before.edge {
            mo.edge = Some(after.edge);
        }
        // Picking a behaviour settles all three, so none is left to the shared settings.
        if (after.mode, after.minimal, after.overlap_windows) != (before.mode, before.minimal, before.overlap_windows) {
            mo.mode = Some(after.mode);
            mo.minimal = Some(after.minimal);
            mo.overlap_windows = Some(after.overlap_windows && !after.minimal);
        }
        self.set_monitor_opts(device.to_string(), mo);
    }

    /// Returns the effective `Config` for `device`, borrowing `self` when no per-monitor
    /// overrides are enabled.
    pub fn for_monitor(&self, device: &str) -> std::borrow::Cow<'_, Config> {
        let Some(mo) = self.monitor_docks.get(device).filter(|m| m.custom_settings) else {
            return std::borrow::Cow::Borrowed(self);
        };
        let mut c = self.clone();
        if let Some(edge) = mo.edge {
            c.edge = edge;
        }
        if let Some(mode) = mo.mode {
            c.mode = mode;
        }
        if let Some(shape) = mo.shape {
            c.shape = shape;
        }
        if let Some(capsules) = mo.capsules {
            c.glass.capsules = capsules;
        }
        if let Some(minimal) = mo.minimal {
            c.minimal = minimal;
            if minimal {
                c.overlap_windows = false;
            }
        }
        if let Some(overlap) = mo.overlap_windows {
            c.overlap_windows = overlap;
            if overlap {
                c.minimal = false;
            }
        }
        if let Some(size) = mo.size {
            c.size = size;
            c.custom_size = None;
        }
        std::borrow::Cow::Owned(c)
    }

    pub fn effective_capsule_bounds(&self, device: &str, zi: usize) -> (Option<f32>, Option<f32>) {
        if !self.drag_resize_sync {
            if let Some(mr) = self.monitor_resizes.get(device) {
                let (m_min, m_max) = mr.bounds(zi);
                if m_min.is_some() || m_max.is_some() {
                    return (m_min, m_max);
                }
            }
        }
        (self.capsules.effective_min(zi), self.capsules.effective_max(zi))
    }

    pub fn effective_bar_width(&self, device: &str) -> Option<f32> {
        if !self.drag_resize_sync {
            if let Some(w) = self.monitor_resizes.get(device).and_then(|m| m.bar_width) {
                return Some(w);
            }
        }
        self.bar_width
    }

    pub fn effective_custom_dock_width(&self, device: &str, id: &str, default_w: Option<f32>) -> Option<f32> {
        if !self.drag_resize_sync {
            if let Some(w) = self.monitor_resizes.get(device).and_then(|m| m.custom_docks.get(id).copied()) {
                return Some(w);
            }
        }
        default_w
    }

    /// Effective live-glass mode, honoring legacy `live_glass` when `live_mode` is unset.
    pub fn effective_live_mode(&self) -> LiveMode {
        self.live_mode.unwrap_or(if self.live_glass { LiveMode::Always } else { LiveMode::Off })
    }

    /// The hover effect in use, honoring the older `magnify` switch while unset.
    pub fn effective_hover(&self) -> HoverEffect {
        self.hover_effect.unwrap_or(if self.magnify { HoverEffect::Magnify } else { HoverEffect::None })
    }

    pub fn set_hover(&mut self, effect: HoverEffect) {
        self.hover_effect = Some(effect);
        self.hover_fx = Some(HoverFlags::from_effect(effect));
        self.magnify = effect == HoverEffect::Magnify;
    }

    /// Active combinable hover flags, honoring legacy `hover_effect` / `magnify` while unset.
    pub fn effective_hover_fx(&self) -> HoverFlags {
        self.hover_fx.unwrap_or_else(|| HoverFlags::from_effect(self.effective_hover()))
    }

    /// Updates the combinable hover flags and keeps legacy fields in sync.
    pub fn set_hover_fx(&mut self, fx: HoverFlags) {
        self.hover_fx = Some(fx);
        self.hover_effect = Some(fx.to_effect());
        self.magnify = fx.magnify;
    }

    /// Effective bar height in DIPs (custom slider value if set, else the preset).
    pub fn bar_height(&self) -> f32 {
        self.custom_size.unwrap_or_else(|| self.size.bar())
    }

    /// The shape to draw: the floating behaviour is always the floating shape.
    pub fn effective_shape(&self) -> Shape {
        if self.mode == DockMode::Floating { Shape::Floating } else { self.shape }
    }

    /// The dock keeps other windows off its screen edge.
    pub fn reserves(&self) -> bool {
        !self.minimal && !self.overlap_windows && self.mode == DockMode::Reserved
    }

    /// The whole window slides off screen when the pointer leaves.
    pub fn slides(&self) -> bool {
        !self.minimal && self.mode == DockMode::AutoHide
    }

    /// The dock gets out of the way when the pointer leaves.
    pub fn retracts(&self) -> bool {
        self.minimal || self.mode == DockMode::AutoHide
    }

    /// Effective icon size in DIPs.
    pub fn icon_size(&self) -> f32 {
        match self.custom_size {
            Some(bar) => (bar * 0.375 + 4.0).clamp(14.0, 36.0),
            None => self.size.icon(),
        }
    }

    /// A widget's own settings (`T` is defined in the widget module), defaults when absent
    /// or unreadable.
    pub fn opt<T: DeserializeOwned + Default>(&self, id: &str) -> T {
        self.widgets.get(id).and_then(|v| T::deserialize(v).ok()).unwrap_or_default()
    }

    pub fn set_opt<T: Serialize>(&mut self, id: &str, value: &T) {
        if let Ok(v) = serde_json::to_value(value) {
            self.widgets.insert(id.to_string(), v);
        }
    }

    pub fn sanitized(mut self) -> Self {
        let keep = |v: &mut Vec<String>| {
            let mut seen = Vec::new();
            v.retain(|id| {
                let ok = Kind::from_id(id).is_some() && !seen.contains(id);
                seen.push(id.clone());
                ok
            });
        };
        keep(&mut self.left);
        keep(&mut self.center);
        keep(&mut self.right);
        // The same widget cannot sit in two zones.
        let center: Vec<String> = self.center.clone();
        self.left.retain(|id| !center.contains(id));
        let lc: Vec<String> = self.left.iter().chain(self.center.iter()).cloned().collect();
        self.right.retain(|id| !lc.contains(id));
        if !self.light_angle.is_finite() {
            self.light_angle = -35.0;
        }
        self.light_angle = self.light_angle.clamp(-180.0, 180.0);
        self.custom_size = self.custom_size.filter(|v| v.is_finite()).map(|v| v.clamp(CUSTOM_SIZE_MIN, CUSTOM_SIZE_MAX));
        self.capsules.min_center_width = self.capsules.min_center_width.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(80.0, 1200.0));
        self.capsules.max_center_width = self.capsules.max_center_width.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(200.0, 2400.0));
        if let (Some(min), Some(max)) = (self.capsules.min_center_width, self.capsules.max_center_width) {
            if min > max {
                self.capsules.min_center_width = Some(max);
            }
        }
        self.capsules.min_side_width = self.capsules.min_side_width.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(60.0, 800.0));
        self.capsules.max_side_width = self.capsules.max_side_width.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(100.0, 1200.0));
        if let (Some(min), Some(max)) = (self.capsules.min_side_width, self.capsules.max_side_width) {
            if min > max {
                self.capsules.min_side_width = Some(max);
            }
        }
        for (min_f, max_f) in [
            (&mut self.capsules.min_left_width, &mut self.capsules.max_left_width),
            (&mut self.capsules.min_right_width, &mut self.capsules.max_right_width),
        ] {
            *min_f = min_f.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(60.0, 1200.0));
            *max_f = max_f.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(100.0, 1200.0));
            if let (Some(min), Some(max)) = (*min_f, *max_f) {
                if min > max {
                    *min_f = Some(max);
                }
            }
        }
        self.capsules.capsule_gap = self.capsules.capsule_gap.filter(|v| v.is_finite()).map(|v| v.clamp(2.0, 48.0));
        self.capsules.capsule_pad = self.capsules.capsule_pad.filter(|v| v.is_finite()).map(|v| v.clamp(2.0, 28.0));
        self.bar_width = self.bar_width.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(160.0, 7680.0));
        self.monitor_docks.retain(|k, _| !k.trim().is_empty());
        let clamp_pair = |min_f: &mut Option<f32>, max_f: &mut Option<f32>, lo: f32, hi_min: f32, hi_max: f32| {
            *min_f = min_f.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(lo, hi_max));
            *max_f = max_f.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(hi_min, hi_max));
            if let (Some(min), Some(max)) = (*min_f, *max_f) {
                if min > max {
                    *min_f = Some(max);
                }
            }
        };
        self.monitor_resizes.retain(|k, mr| {
            if k.trim().is_empty() {
                return false;
            }
            mr.bar_width = mr.bar_width.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(160.0, 7680.0));
            clamp_pair(&mut mr.min_center_width, &mut mr.max_center_width, 80.0, 200.0, 2400.0);
            clamp_pair(&mut mr.min_left_width, &mut mr.max_left_width, 60.0, 100.0, 1200.0);
            clamp_pair(&mut mr.min_right_width, &mut mr.max_right_width, 60.0, 100.0, 1200.0);
            mr.custom_docks.retain(|id, v| !id.trim().is_empty() && v.is_finite() && *v > 0.0);
            for v in mr.custom_docks.values_mut() {
                *v = v.clamp(80.0, 2400.0);
            }
            !mr.is_empty()
        });
        let mut seen_ids = std::collections::HashSet::new();
        self.custom_docks.retain_mut(|d| {
            let id = d.id.trim().to_string();
            if id.is_empty() || !seen_ids.insert(id.clone()) {
                return false;
            }
            d.id = id;
            d.monitors.retain(|device, _| !device.trim().is_empty());
            if d.name.trim().is_empty() {
                d.name = "Custom Dock".into();
            }
            d.width = d.width.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(80.0, 2400.0));
            d.min_width = d.min_width.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(60.0, 2400.0));
            d.max_width = d.max_width.filter(|v| v.is_finite() && *v > 0.0).map(|v| v.clamp(80.0, 2400.0));
            if let (Some(min), Some(max)) = (d.min_width, d.max_width) {
                if min > max {
                    d.min_width = Some(max);
                }
            }
            true
        });
        let p = &mut self.pomodoro;
        p.focus_min = p.focus_min.clamp(1, 180);
        p.short_break_min = p.short_break_min.clamp(1, 60);
        p.long_break_min = p.long_break_min.clamp(1, 120);
        p.rounds_before_long = p.rounds_before_long.clamp(1, 12);
        self.timer_minutes = self.timer_minutes.clamp(1, 600);
        if !(self.accent.is_empty() || self.accent == "system" || crate::theme::parse_hex(&self.accent).is_some()) {
            self.accent.clear();
        }
        if !(self.dock_text_color.is_empty() || self.dock_text_color == "accent" || crate::theme::parse_hex(&self.dock_text_color).is_some()) {
            self.dock_text_color.clear();
        }
        if !(self.text_shadow.color.is_empty() || crate::theme::parse_hex(&self.text_shadow.color).is_some()) {
            self.text_shadow.color.clear();
        }
        let def_ts = TextShadowCfg::default();
        self.text_shadow.opacity = if self.text_shadow.opacity.is_finite() { self.text_shadow.opacity.clamp(0.0, 1.0) } else { def_ts.opacity };
        self.text_shadow.offset_x = if self.text_shadow.offset_x.is_finite() { self.text_shadow.offset_x.clamp(-4.0, 4.0) } else { def_ts.offset_x };
        self.text_shadow.offset_y = if self.text_shadow.offset_y.is_finite() { self.text_shadow.offset_y.clamp(-4.0, 4.0) } else { def_ts.offset_y };
        self.text_shadow.softness = if self.text_shadow.softness.is_finite() { self.text_shadow.softness.clamp(0.0, 2.0) } else { def_ts.softness };
        self.live_fps = self.live_fps.clamp(15, 60);
        self.update_mode = self.update_mode.min(crate::update::MODE_LABELS.len() - 1);
        let clamp_f = |v: &mut f32, def: f32, min: f32, max: f32| {
            *v = if v.is_finite() { v.clamp(min, max) } else { def };
        };
        let def_h = HoverOpts::default();
        clamp_f(&mut self.hover.mag_scale, def_h.mag_scale, 0.3, 2.2);
        clamp_f(&mut self.hover.mag_spread, def_h.mag_spread, 0.7, 3.2);
        clamp_f(&mut self.hover.lift_rise, def_h.lift_rise, 1.0, 12.0);
        clamp_f(&mut self.hover.lift_shadow, def_h.lift_shadow, 0.0, 0.6);
        clamp_f(&mut self.hover.wave_rise, def_h.wave_rise, 2.0, 14.0);
        clamp_f(&mut self.hover.jelly_amp, def_h.jelly_amp, 0.05, 0.45);
        clamp_f(&mut self.hover.tilt_deg, def_h.tilt_deg, 2.0, 28.0);
        clamp_f(&mut self.hover.bounce_height, def_h.bounce_height, 2.0, 16.0);
        clamp_f(&mut self.hover.float_amp, def_h.float_amp, 0.5, 6.0);
        clamp_f(&mut self.hover.response, def_h.response, 0.06, 0.30);
        self.pulse.look.sanitize();
        crate::pulse_config::sanitize_presets(&mut self.pulse_presets);
        self.widget_looks = std::mem::take(&mut self.widget_looks)
            .into_iter()
            .filter_map(|(k, v)| {
                let _ = Kind::from_id(&k)?;
                let clean = v.sanitized();
                (!clean.is_default()).then_some((k, clean))
            })
            .collect();
        let clamp_opt = |v: &mut Option<f32>, min: f32, max: f32| {
            *v = v.filter(|x| x.is_finite()).map(|x| x.clamp(min, max));
        };
        let clamp_glass = |g: &mut GlassOverrides| {
            clamp_opt(&mut g.frost, 0.0, 5.0);
            clamp_opt(&mut g.ior, 1.0, 2.0);
            clamp_opt(&mut g.dispersion, 0.0, 0.06);
            clamp_opt(&mut g.thickness, 4.0, 40.0);
            clamp_opt(&mut g.bezel, 4.0, 32.0);
            clamp_opt(&mut g.rim, 0.0, 1.5);
            clamp_opt(&mut g.saturation, 0.5, 2.2);
            clamp_opt(&mut g.tint_opacity, 0.0, 0.85);
            clamp_opt(&mut g.shadow, 0.0, 0.5);
            clamp_opt(&mut g.smooth_k, 0.0, 20.0);
            clamp_opt(&mut g.reflection, 0.0, 1.5);
            clamp_opt(&mut g.grain, 0.0, 0.08);
            clamp_opt(&mut g.hover_lift, 0.5, 2.0);
            clamp_opt(&mut g.tint_gradient_angle, -180.0, 180.0);
            clamp_opt(&mut g.gradient_speed, 0.2, 4.0);
            clamp_opt(&mut g.gradient_scale_x, 0.5, 6.0);
            clamp_opt(&mut g.gradient_scale_y, 0.5, 6.0);
            for tc in [&mut g.tint_color, &mut g.tint_color2, &mut g.tint_color3, &mut g.tint_color4] {
                if let Some(ref s) = tc {
                    let valid = s.is_empty() || matches!(s.as_str(), "dark" | "light" | "accent") || crate::theme::parse_hex(s).is_some();
                    if !valid {
                        *tc = None;
                    }
                }
            }
        };
        clamp_glass(&mut self.glass);
        self.panel_frost = if self.panel_frost.is_finite() { self.panel_frost.clamp(0.0, 5.0) } else { PANEL_FROST };
        if let Some(ref mut cg) = self.custom_glass {
            clamp_glass(cg);
        }
        self.pins.retain(|p| !p.path.is_empty() || !p.aumid.is_empty());
        self.widgets.retain(|k, _| Kind::from_id(k).is_some());
        if self.version < 2 {
            self.adopt_automatic_text();
        }
        self.version = VERSION;
        self
    }
}

impl Config {
    /// Settings from before each widget chose its own text start with that once, over glass.
    /// Whatever is picked afterwards stays, and so do the shadow's color and tuning.
    fn adopt_automatic_text(&mut self) {
        if self.style != Style::LiquidGlass {
            return;
        }
        self.adaptive_contrast = AdaptiveContrast::Auto;
        self.dock_text_color.clear();
        self.text_shadow.enabled = true;
        self.text_shadow.icons = true;
    }

    /// The version the update widget announces, if it is newer than this one.
    pub fn waiting_update(&self) -> Option<&str> {
        Some(self.update_announced.as_str()).filter(|v| crate::update::is_newer(v, env!("CARGO_PKG_VERSION")))
    }

    /// Puts the update widget first on the right when `version` is announced for the first
    /// time; a widget already placed anywhere stays where it is. False for a version
    /// announced before, so a widget the user removed stays removed.
    pub fn place_update_widget(&mut self, version: &str) -> bool {
        if version.is_empty() || self.update_announced == version {
            return false;
        }
        self.update_announced = version.to_string();
        let id = Kind::Update.id();
        let docks = self.custom_docks.iter().map(|d| &d.widgets);
        if ![&self.left, &self.center, &self.right].into_iter().chain(docks).any(|z| z.iter().any(|w| w == id)) {
            self.right.insert(0, id.to_string());
        }
        true
    }

    /// Takes the update widget off every dock and forgets the announced version.
    pub fn remove_update_widget(&mut self) {
        let id = Kind::Update.id();
        let docks = self.custom_docks.iter_mut().map(|d| &mut d.widgets);
        for zone in [&mut self.left, &mut self.center, &mut self.right].into_iter().chain(docks) {
            zone.retain(|w| w != id);
        }
        self.update_announced.clear();
    }

    /// Once the announced version is installed, its widget has nothing left to say.
    fn retire_update_widget(mut self) -> Config {
        if !self.update_announced.is_empty() && self.waiting_update().is_none() {
            self.remove_update_widget();
        }
        self
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("SuiDock")
}

const FILE: &str = "config.json";
/// The settings as they were at the last start that could read all of them.
const LAST_GOOD: &str = "config.json.bak";
/// The settings from before the last import or factory reset.
const BEFORE_CHANGE: &str = "config.before-change.json";

pub fn load() -> Config {
    let dir = data_dir();
    if !dir.join(FILE).exists() && !dir.join(LAST_GOOD).exists() {
        // First run: sit on the edge Explorer's taskbar used.
        let cfg = Config { edge: crate::shell::taskbar::explorer_edge().unwrap_or_default(), ..Config::default() };
        save(&cfg);
        return cfg;
    }
    let (cfg, trouble) = load_from(&dir);
    let cfg = cfg.sanitized().retire_update_widget();
    if let Some(text) = trouble {
        // The old file was moved away. Without a new one the next start would be a first run.
        if !dir.join(FILE).exists() {
            save(&cfg);
        }
        crate::app::defer(move || crate::widgets::ui::alert_dialog("Settings", text, "warning"));
    }
    cfg
}

/// Reads the settings, and what to tell the user when some of them were lost. The file that
/// could not be read is kept under another name, because the next change writes a new one.
fn load_from(dir: &Path) -> (Config, Option<&'static str>) {
    let path = dir.join(FILE);
    let bytes = match read_patiently(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return last_good(dir, "The settings file was gone. Your settings from an earlier start are back.", "The settings file was gone, so the defaults are used.");
        }
        Err(e) => {
            // Locked, not damaged: it stays where it is.
            crate::log(&format!("{FILE}: {e}"));
            hold(&path);
            return last_good(
                dir,
                "The settings file could not be opened. Your settings from an earlier start are used for now.",
                "The settings file could not be opened, so the defaults are used for now.",
            );
        }
    };
    match serde_json::from_slice(&bytes).ok().and_then(salvage) {
        Some((cfg, 0)) => {
            keep_last_good(dir, &bytes);
            (cfg, None)
        }
        Some((cfg, lost)) => {
            crate::log(&format!("{FILE}: {lost} settings could not be read"));
            set_aside(&path);
            (cfg, Some("Some settings could not be read and are back to their defaults. The old file is kept in the data folder."))
        }
        None => {
            crate::log(&format!("{FILE}: not readable"));
            set_aside(&path);
            last_good(
                dir,
                "The settings file was damaged. Your settings from an earlier start are back.",
                "The settings file was damaged, so the defaults are used. The old file is kept in the data folder.",
            )
        }
    }
}

/// The settings of the last good start with the message `found`, or the defaults with `none`.
fn last_good(dir: &Path, found: &'static str, none: &'static str) -> (Config, Option<&'static str>) {
    let kept = read_patiently(&dir.join(LAST_GOOD)).ok().and_then(|b| serde_json::from_slice(&b).ok()).and_then(salvage);
    match kept {
        Some((cfg, _)) => (cfg, Some(found)),
        None => (Config::default(), Some(none)),
    }
}

fn keep_last_good(dir: &Path, bytes: &[u8]) {
    if std::fs::read(dir.join(LAST_GOOD)).is_ok_and(|b| b == bytes) {
        return;
    }
    if let Err(e) = write_whole(dir, LAST_GOOD, bytes) {
        crate::log(&format!("{LAST_GOOD}: {e}"));
    }
}

/// Makes `cfg` what a damaged file falls back to, so that a permission the user has just
/// withdrawn does not come back with it.
pub fn save_last_good(cfg: &Config) {
    if let Ok(bytes) = serde_json::to_vec_pretty(cfg) {
        keep_last_good(&data_dir(), &bytes);
    }
}

/// The settings in `value`, and how many had to be left out because they do not fit. None
/// when it is not a settings object at all.
pub fn salvage(value: serde_json::Value) -> Option<(Config, usize)> {
    let serde_json::Value::Object(mut map) = value else { return None };
    if let Ok(cfg) = serde_json::from_value(serde_json::Value::Object(map.clone())) {
        return Some((cfg, 0));
    }
    let before = map.len();
    map.retain(|key, v| {
        let alone = serde_json::Map::from_iter([(key.clone(), v.clone())]);
        serde_json::from_value::<Config>(serde_json::Value::Object(alone)).is_ok()
    });
    let lost = before - map.len();
    serde_json::from_value(serde_json::Value::Object(map)).ok().map(|cfg| (cfg, lost.max(1)))
}

/// False when the settings could not be written.
pub fn save(cfg: &Config) -> bool {
    save_json(FILE, cfg)
}

/// Keeps a copy of the settings before something replaces all of them.
pub fn keep_before_change(cfg: &Config) -> bool {
    let kept = save_json(BEFORE_CHANGE, cfg);
    if kept {
        HAS_BEFORE_CHANGE.get_or_init(Default::default).store(true, Ordering::Relaxed);
    }
    kept
}

/// Whether `before_change` has settings to go back to. Asked on every draw, so the disk is
/// looked at once.
pub fn has_before_change() -> bool {
    HAS_BEFORE_CHANGE.get_or_init(|| data_dir().join(BEFORE_CHANGE).is_file().into()).load(Ordering::Relaxed)
}

static HAS_BEFORE_CHANGE: OnceLock<AtomicBool> = OnceLock::new();

pub fn before_change() -> Option<Config> {
    let bytes = read_patiently(&data_dir().join(BEFORE_CHANGE)).ok()?;
    serde_json::from_slice::<Config>(&bytes).ok().map(Config::sanitized)
}

pub fn load_json<T: DeserializeOwned + Default>(name: &str) -> T {
    load_json_from(&data_dir().join(name))
}

/// A missing file is empty. One that is there but cannot be used is moved out of the way,
/// so that the next save does not replace what the user had in it.
fn load_json_from<T: DeserializeOwned + Default>(path: &Path) -> T {
    match read_patiently(path) {
        Ok(bytes) => {
            held().retain(|p| p != path);
            match serde_json::from_slice(&bytes) {
                Ok(v) => return v,
                Err(e) => crate::log(&format!("{}: {e}", path.display())),
            }
            set_aside(path);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            crate::log(&format!("{}: {e}", path.display()));
            hold(path);
        }
    }
    T::default()
}

/// Files with content that was neither read nor kept: nothing may be written over them.
static HELD: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn held() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

fn hold(path: &Path) {
    let mut held = held();
    if !held.iter().any(|p| p == path) {
        held.push(path.to_path_buf());
    }
}

/// Whether `path` may be written: a held file is moved aside first.
fn make_way(path: &Path) -> bool {
    if !held().iter().any(|p| p == path) {
        return true;
    }
    if path.exists() {
        set_aside(path);
    } else {
        held().retain(|p| p != path);
    }
    !held().iter().any(|p| p == path)
}

/// Reads a file, waiting a moment for a virus scanner or backup that holds it.
pub fn read_patiently(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && tries < 3 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            result => return result,
        }
    }
}

/// Renames `path` to `<name>.unreadable-<time>`, or holds it when that is not possible.
pub(crate) fn set_aside(path: &Path) -> bool {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".unreadable-{stamp}"));
    let to = path.with_file_name(name);
    match std::fs::rename(path, &to).or_else(|_| std::fs::copy(path, &to).map(|_| ())) {
        Ok(()) => {
            held().retain(|p| p != path);
            true
        }
        Err(e) => {
            crate::log(&format!("{} could not be kept: {e}", path.display()));
            hold(path);
            false
        }
    }
}

/// Writes through a temporary file and a rename, so a crash never leaves half a file. False
/// when nothing could be written.
pub fn save_json<T: Serialize>(name: &str, value: &T) -> bool {
    save_json_in(&data_dir(), name, value)
}

pub(crate) fn save_json_in<T: Serialize + ?Sized>(dir: &Path, name: &str, value: &T) -> bool {
    if !make_way(&dir.join(name)) {
        return false;
    }
    let result = serde_json::to_vec_pretty(value).map_err(std::io::Error::from).and_then(|bytes| write_whole(dir, name, &bytes));
    if let Err(e) = &result {
        crate::log(&format!("save {name}: {e}"));
    }
    result.is_ok()
}

fn write_whole(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::create_dir_all(dir);
    let (tmp, dst) = (dir.join(format!("{name}.tmp")), dir.join(name));
    std::fs::write(&tmp, bytes)?;
    // Rename can fail on redirected or virtualised folders; fall back to a plain write.
    std::fs::rename(&tmp, &dst).or_else(|_| {
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(&dst, bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("suidock-config-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn set_aside_files(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".unreadable-")).count()
    }

    #[test]
    fn one_bad_setting_costs_only_itself_and_the_file_is_kept() {
        let dir = scratch("one-bad");
        std::fs::write(dir.join(FILE), r#"{"minimal":true,"timer_minutes":"soon","left":["start"]}"#).unwrap();
        let (cfg, trouble) = load_from(&dir);
        assert!(cfg.minimal && trouble.is_some());
        assert_eq!((cfg.left, cfg.timer_minutes), (vec!["start".to_string()], Config::default().timer_minutes));
        assert_eq!(set_aside_files(&dir), 1);
        assert!(!dir.join(LAST_GOOD).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_settings_file_falls_back_to_the_last_good_start() {
        let dir = scratch("damaged");
        std::fs::write(dir.join(FILE), r#"{"minimal":true}"#).unwrap();
        assert!(load_from(&dir).1.is_none());
        for broken in [&b"{\"minimal\":tr"[..], &[0; 40], b"[]", b""] {
            std::fs::write(dir.join(FILE), broken).unwrap();
            let (cfg, trouble) = load_from(&dir);
            assert!(cfg.minimal && trouble.is_some());
        }
        std::fs::remove_file(dir.join(LAST_GOOD)).unwrap();
        std::fs::write(dir.join(FILE), "no").unwrap();
        assert!(!load_from(&dir).0.minimal);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_settings_file_falls_back_to_the_last_good_start() {
        let dir = scratch("gone");
        std::fs::write(dir.join(LAST_GOOD), r#"{"minimal":true}"#).unwrap();
        let (cfg, trouble) = load_from(&dir);
        assert!(cfg.minimal && trouble.is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_locked_file_is_never_written_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = scratch("locked");
        std::fs::write(dir.join(LAST_GOOD), r#"{"minimal":true}"#).unwrap();
        for name in [FILE, "todos.json"] {
            std::fs::write(dir.join(name), "[1]").unwrap();
        }
        let lock = |name: &str| std::fs::OpenOptions::new().read(true).share_mode(0).open(dir.join(name)).unwrap();
        let locks = [lock(FILE), lock("todos.json")];
        assert!(load_from(&dir).0.minimal);
        assert!(load_json_from::<Vec<u32>>(&dir.join("todos.json")).is_empty());
        assert!(!save_json_in(&dir, FILE, &1) && !save_json_in(&dir, "todos.json", &[2]));
        drop(locks);
        // Readable again: the content is back, and saving is normal.
        assert_eq!(load_json_from::<Vec<u32>>(&dir.join("todos.json")), [1]);
        assert!(save_json_in(&dir, "todos.json", &[2]));
        assert_eq!(set_aside_files(&dir), 0);
        // Written without having been read: the old content is kept beside it.
        assert!(save_json_in(&dir, FILE, &1));
        assert_eq!(set_aside_files(&dir), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unreadable_store_is_moved_aside_and_a_missing_one_is_empty() {
        let dir = scratch("store");
        let file = dir.join("todos.json");
        assert!(load_json_from::<Vec<u32>>(&file).is_empty());
        assert_eq!(set_aside_files(&dir), 0);
        std::fs::write(&file, "[1, 2").unwrap();
        assert!(load_json_from::<Vec<u32>>(&file).is_empty());
        assert!(!file.exists());
        assert_eq!(set_aside_files(&dir), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_custom_dock_is_switched_per_monitor() {
        let connected: Vec<(String, bool)> = [("A", true), ("B", false), ("C", false)].map(|(d, p)| (d.to_string(), p)).to_vec();
        let on = |d: &CustomDockCfg| connected.iter().map(|(dev, p)| d.shown_on(dev, *p)).collect::<Vec<_>>();
        // Settings saved before monitors could be picked behave as they did.
        let mut dock: CustomDockCfg = serde_json::from_str(r#"{"id":"custom-1","main_only":false}"#).unwrap();
        assert_eq!(on(&dock), [true, true, true]);
        dock = CustomDockCfg::default();
        assert_eq!(on(&dock), [true, false, false]);
        dock.set_shown_on("C", true, &connected);
        assert_eq!(on(&dock), [true, false, true]);
        // Only a monitor not seen before follows `main_only`.
        assert!(!dock.shown_on("D", false));
        dock.set_shown_on("B", true, &connected);
        assert!(!dock.main_only && dock.shown_on("D", false));
        dock.set_shown_on("A", false, &connected);
        assert_eq!(on(&dock), [false, true, true]);
        for (dev, shown) in [("A", true), ("B", false), ("C", false)] {
            dock.set_shown_on(dev, shown, &connected);
        }
        assert!(dock.main_only);
        // A single monitor says nothing about others.
        dock.main_only = false;
        dock.set_shown_on("A", true, &connected[..1]);
        assert!(!dock.main_only);
    }

    #[test]
    fn a_dock_menu_change_on_another_monitor_stays_on_that_monitor() {
        let mut c = Config::default();
        c.set_monitor_opts("B".into(), MonitorDockOpts { edge: Some(Edge::Top), show_left: false, ..Default::default() });
        c.change_dock_on("B", false, |c| c.minimal = !c.minimal);
        assert!(!c.minimal && c.for_monitor("B").minimal);
        // The stale edge stays gone, and the zones picked for the monitor stay.
        assert_eq!(c.for_monitor("B").edge, Edge::Bottom);
        assert!(!c.monitor_opts("B").show_left);
        c.change_dock_on("B", false, |c| c.mode = DockMode::Floating);
        c.change_dock_on("B", false, |c| c.edge = Edge::Top);
        let b = c.for_monitor("B").into_owned();
        assert_eq!((b.mode, b.edge, b.minimal), (DockMode::Floating, Edge::Top, true));
        assert_eq!((c.mode, c.edge), (DockMode::Reserved, Edge::Bottom));
    }

    #[test]
    fn a_dock_menu_change_on_the_main_monitor_is_shared_until_it_has_its_own() {
        let mut c = Config::default();
        c.change_dock_on("A", true, |c| c.minimal = true);
        assert!(c.minimal && c.monitor_docks.is_empty());
        c.set_monitor_opts("A".into(), MonitorDockOpts { custom_settings: true, ..Default::default() });
        c.change_dock_on("A", true, |c| c.minimal = false);
        assert!(c.minimal && !c.for_monitor("A").minimal);
    }

    #[test]
    fn a_monitor_with_only_a_custom_dock_still_gets_a_window() {
        let mut c = Config::default();
        let parts_off = MonitorDockOpts { show_left: false, show_center: false, show_right: false, ..Default::default() };
        c.set_monitor_opts("B".into(), parts_off.clone());
        assert!(!c.hosts_dock("B"));
        c.custom_docks.push(CustomDockCfg { id: "custom-1".into(), monitors: [("B".to_string(), true)].into(), ..Default::default() });
        assert!(c.hosts_dock("B"));
        c.custom_docks[0].enabled = false;
        assert!(!c.hosts_dock("B"));
        c.custom_docks[0].enabled = true;
        c.set_monitor_opts("B".into(), MonitorDockOpts { enabled: false, ..parts_off });
        assert!(!c.hosts_dock("B"));
    }

    #[test]
    fn hover_effect_follows_the_old_magnify_switch_until_chosen() {
        let old = Config { magnify: true, hover_effect: None, ..Config::default() };
        assert_eq!(old.effective_hover(), HoverEffect::Magnify);
        assert_eq!(old.effects, Effects::default());
        let mut c = old;
        c.set_hover(HoverEffect::Wave);
        assert_eq!((c.effective_hover(), c.magnify), (HoverEffect::Wave, false));
        let some: Config = serde_json::from_str(r#"{"effects":{"music_pulse":true}}"#).unwrap();
        assert!(some.effects.music_pulse && some.effects.sliding_pill && !some.effects.droplet);
    }

    #[test]
    fn older_settings_get_the_automatic_text_once() {
        let read = |json: &str| serde_json::from_str::<Config>(json).unwrap().sanitized();
        let old = read(r##"{"version":1,"style":"liquid_glass","adaptive_contrast":"light","dock_text_color":"#112233","text_shadow":{"enabled":false,"color":"#3ba7ff","opacity":0.8}}"##);
        assert_eq!((old.adaptive_contrast, old.dock_text_color.as_str()), (AdaptiveContrast::Auto, ""));
        assert!(old.text_shadow.enabled && old.text_shadow.icons);
        assert_eq!((old.text_shadow.color.as_str(), old.text_shadow.opacity), ("#3ba7ff", 0.8));
        // Picked again later, it stays.
        let mut again = old;
        again.adaptive_contrast = AdaptiveContrast::Light;
        again.text_shadow.enabled = false;
        let again = read(&serde_json::to_string(&again).unwrap());
        assert_eq!((again.adaptive_contrast, again.text_shadow.enabled), (AdaptiveContrast::Light, false));
        // A solid dock has nothing to adapt to.
        assert_eq!(read(r##"{"version":1,"style":"black","dock_text_color":"#112233"}"##).dock_text_color, "#112233");
    }

    #[test]
    fn hover_flags_presets_and_legacy_fallback() {
        let mut c = Config { hover_effect: Some(HoverEffect::Wave), hover_fx: None, ..Config::default() };
        assert!(c.effective_hover_fx().wave && !c.effective_hover_fx().magnify);
        let pop_tilt = HoverFlags::from_preset(2);
        assert!(pop_tilt.magnify && pop_tilt.pop_out && pop_tilt.tilt && pop_tilt.wave);
        assert_eq!(pop_tilt.preset_match(), Some(2));
        c.set_hover_fx(pop_tilt);
        assert_eq!(c.effective_hover_fx(), pop_tilt);
        assert!(c.magnify);
        let custom = HoverFlags { wave: true, bounce: true, ..Default::default() };
        assert_eq!(custom.preset_match(), None);
    }

    #[test]
    fn older_settings_keep_the_floating_shape() {
        let c: Config = serde_json::from_str(r#"{"mode":"reserved"}"#).unwrap();
        assert!(c.shape == Shape::Floating && !c.minimal && c.reserves());
    }

    #[test]
    fn minimal_overrides_reserving_and_sliding() {
        for mode in [DockMode::Reserved, DockMode::AutoHide, DockMode::Floating] {
            let c = Config { mode, minimal: true, ..Config::default() };
            assert!(c.retracts() && !c.reserves() && !c.slides(), "{mode:?}");
        }
        let overlay = Config { mode: DockMode::Reserved, overlap_windows: true, ..Config::default() };
        assert!(!overlay.reserves() && !overlay.retracts() && !overlay.slides() && !overlay.minimal);
    }

    #[test]
    fn each_new_version_places_the_update_widget_once() {
        let id = Kind::Update.id().to_string();
        let mut c = Config::default();
        assert!(c.place_update_widget("99.0.0"));
        assert_eq!(c.right.first(), Some(&id));
        assert_eq!(c.waiting_update(), Some("99.0.0"));
        // Removed by the user: the same version does not bring it back.
        c.right.retain(|w| *w != id);
        assert!(!c.place_update_widget("99.0.0") && !c.right.contains(&id));
        // The next version does, and never twice.
        assert!(c.place_update_widget("99.1.0"));
        c.right.retain(|w| *w != id);
        c.left.push(id.clone());
        assert!(c.place_update_widget("99.2.0") && !c.right.contains(&id));
        assert_eq!(c.sanitized().left.iter().filter(|w| **w == id).count(), 1);
    }

    #[test]
    fn the_update_widget_goes_once_its_version_is_installed() {
        let id = Kind::Update.id().to_string();
        let mut c = Config::default();
        c.place_update_widget("99.0.0");
        let c = c.retire_update_widget();
        assert!(c.right.contains(&id), "still waiting");
        let installed = Config { update_announced: env!("CARGO_PKG_VERSION").into(), ..c }.retire_update_widget();
        assert!(!installed.right.contains(&id) && installed.update_announced.is_empty());
        // One the user added without any announcement is theirs.
        let mut own = Config::default();
        own.right.push(id.clone());
        assert!(own.retire_update_widget().right.contains(&id));
    }

    #[test]
    fn partial_json_gets_defaults() {
        let c: Config = serde_json::from_str(r#"{"edge":"top"}"#).unwrap();
        let c = c.sanitized();
        assert_eq!(c.edge, Edge::Top);
        assert_eq!(c.size, Size::Medium);
        assert!(c.center.contains(&"apps".to_string()));
    }

    #[test]
    fn unknown_and_duplicate_widgets_dropped() {
        let c = Config {
            left: vec!["start".into(), "bogus".into(), "start".into()],
            center: vec!["apps".into()],
            right: vec!["apps".into(), "clock".into()],
            ..Config::default()
        }
        .sanitized();
        assert_eq!(c.left, vec!["start".to_string()]);
        assert_eq!(c.right, vec!["clock".to_string()]);
    }

    #[test]
    fn bad_values_clamped() {
        let c = Config {
            light_angle: f32::NAN,
            accent: "red; drop".into(),
            pomodoro: Pomodoro { focus_min: 0, ..Default::default() },
            ..Default::default()
        };
        let c = c.sanitized();
        assert_eq!(c.light_angle, -35.0);
        assert_eq!(c.pomodoro.focus_min, 1);
        assert!(c.accent.is_empty());
    }

    #[test]
    fn p2_flags_default_off_and_profiles_resolve() {
        let c = serde_json::from_str::<Config>(r#"{"mode":"floating"}"#).unwrap().sanitized();
        assert_eq!(c.mode, DockMode::Floating);
        assert!(c.live_glass);
        assert_eq!(c.effective_live_mode(), LiveMode::Always);
        assert_eq!(c.profile, Profile::Default);
        assert!(!c.auto_profile_fullscreen && !c.auto_profile_battery);
        assert!(!c.focus_mode && !c.desktop_peek && !c.app_badges);
        assert!(Profile::Default.zones().is_none());
        assert!(Profile::Work.zones().is_some());
        assert!(Profile::Gaming.zones().is_some());
        assert!(Profile::Minimal.zones().is_some());
    }

    #[test]
    fn small_preset_and_custom_size() {
        assert!(Size::Small.bar() < 36.0 && Size::Small.icon() <= 16.0);
        let mut c = Config::default();
        assert_eq!(c.bar_height(), Size::Medium.bar());
        assert_eq!(c.icon_size(), Size::Medium.icon());

        c.custom_size = Some(44.0);
        assert_eq!(c.bar_height(), 44.0);
        assert!(c.icon_size() > Size::Small.icon() && c.icon_size() < Size::Medium.icon());

        let clamped = Config { custom_size: Some(200.0), ..Config::default() }.sanitized();
        assert_eq!(clamped.custom_size, Some(CUSTOM_SIZE_MAX));

        let nan = Config { custom_size: Some(f32::NAN), ..Config::default() }.sanitized();
        assert_eq!(nan.custom_size, None);
    }

    #[test]
    fn panel_glass_settings_default_and_clamp() {
        let old = serde_json::from_str::<Config>(r#"{"panel_glass":true}"#).unwrap().sanitized();
        assert!(old.panel_live);
        assert_eq!(old.panel_frost, 2.0);
        let wild = Config { panel_frost: 99.0, ..Config::default() }.sanitized();
        assert_eq!(wild.panel_frost, 5.0);
        let nan = Config { panel_frost: f32::NAN, ..Config::default() }.sanitized();
        assert_eq!(nan.panel_frost, PANEL_FROST);
    }

    #[test]
    fn glass_overrides_sanitized_and_live_mode_compat() {
        let legacy = serde_json::from_str::<Config>(r#"{"live_glass":true}"#).unwrap().sanitized();
        assert_eq!(legacy.effective_live_mode(), LiveMode::Always);

        let mut c = Config {
            live_fps: 999,
            glass: GlassOverrides {
                frost: Some(99.0),
                ior: Some(0.2),
                dispersion: Some(f32::NAN),
                tint_color: Some("not-a-color".into()),
                hover_lift: Some(5.0),
                ..Default::default()
            },
            ..Config::default()
        };
        c = c.sanitized();
        assert_eq!(c.live_fps, 60);
        assert_eq!(c.glass.frost, Some(5.0));
        assert_eq!(c.glass.ior, Some(1.0));
        assert_eq!(c.glass.dispersion, None);
        assert_eq!(c.glass.tint_color, None);
        assert_eq!(c.glass.hover_lift, Some(2.0));
    }

    #[test]
    fn monitor_dock_opts_round_trip_and_visibility() {
        let mut c = Config::default();
        let dev = r"\\.\DISPLAY2".to_string();
        assert_eq!(c.monitor_opts(&dev), MonitorDockOpts::default());
        assert!(c.monitor_opts(&dev).any_visible());

        let custom = MonitorDockOpts { enabled: true, show_left: false, show_center: true, show_right: false, ..Default::default() };
        assert!(custom.any_visible());
        c.set_monitor_opts(dev.clone(), custom.clone());
        assert_eq!(c.monitor_opts(&dev), custom);

        let all_hidden = MonitorDockOpts { enabled: true, show_left: false, show_center: false, show_right: false, ..Default::default() };
        assert!(!all_hidden.any_visible());

        // Resetting to default prunes the map entry.
        c.set_monitor_opts(dev.clone(), MonitorDockOpts::default());
        assert!(!c.monitor_docks.contains_key(&dev));
    }

    #[test]
    fn config_for_monitor_applies_overrides_only_when_custom_enabled() {
        let mut c = Config::default();
        let dev = r"\\.\DISPLAY2".to_string();
        assert!(matches!(c.for_monitor(&dev), std::borrow::Cow::Borrowed(_)));

        c.set_monitor_opts(
            dev.clone(),
            MonitorDockOpts {
                custom_settings: false,
                edge: Some(Edge::Top),
                minimal: Some(true),
                ..Default::default()
            },
        );
        assert!(matches!(c.for_monitor(&dev), std::borrow::Cow::Borrowed(_)));

        c.set_monitor_opts(
            dev.clone(),
            MonitorDockOpts {
                custom_settings: true,
                edge: Some(Edge::Top),
                capsules: Some(Some(false)),
                minimal: Some(true),
                overlap_windows: Some(false),
                size: Some(Size::Large),
                ..Default::default()
            },
        );
        let eff = c.for_monitor(&dev);
        assert_eq!(eff.edge, Edge::Top);
        assert_eq!(eff.glass.capsules, Some(false));
        assert!(eff.minimal);
        assert!(!eff.overlap_windows);
        assert_eq!(eff.size, Size::Large);
        // Global config remains unchanged.
        assert_eq!(c.edge, Edge::Bottom);
        assert!(!c.minimal);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn custom_dock_cfg_sanitizes_and_round_trips() {
        let mut c = Config::default();
        c.bar_width = Some(50.0);
        c.custom_docks.push(CustomDockCfg {
            id: "".into(),
            ..Default::default()
        });
        c.custom_docks.push(CustomDockCfg {
            id: "dock-a".into(),
            name: "".into(),
            width: Some(500.0),
            min_width: Some(400.0),
            max_width: Some(300.0),
            ..Default::default()
        });
        c.custom_docks.push(CustomDockCfg {
            id: "dock-a".into(),
            ..Default::default()
        });
        c = c.sanitized();
        assert_eq!(c.bar_width, Some(160.0));
        assert_eq!(c.custom_docks.len(), 1);
        let d = &c.custom_docks[0];
        assert_eq!(d.name, "Custom Dock");
        assert_eq!(d.min_width, Some(300.0));
        assert_eq!(d.max_width, Some(300.0));
        let json = serde_json::to_string(&c).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.custom_docks, c.custom_docks);
    }

    #[test]
    fn capsule_side_bounds_resolve_independently() {
        let mut c = Config::default();
        c.capsules.min_side_width = Some(80.0);
        c.capsules.max_side_width = Some(400.0);
        c.capsules.min_left_width = Some(20.0); // clamps to 60
        c.capsules.max_left_width = Some(260.0);
        c.capsules.min_right_width = Some(150.0);
        c.capsules.max_right_width = Some(120.0); // clamps min <= max

        c = c.sanitized();
        assert_eq!(c.capsules.effective_min(0), Some(60.0));
        assert_eq!(c.capsules.effective_max(0), Some(260.0));
        assert_eq!(c.capsules.effective_min(2), Some(120.0));
        assert_eq!(c.capsules.effective_max(2), Some(120.0));

        // Clearing one side leaves the other side's independent bounds intact.
        c.capsules.min_left_width = None;
        c.capsules.max_left_width = None;
        assert_eq!(c.capsules.effective_min(0), Some(80.0));
        assert_eq!(c.capsules.effective_max(0), Some(400.0));
        assert_eq!(c.capsules.effective_min(2), Some(120.0));
        assert_eq!(c.capsules.effective_max(2), Some(120.0));
    }

    #[test]
    fn content_align_cycles_and_resolves_per_zone() {
        assert_eq!(ContentAlign::Left.next(), ContentAlign::Center);
        assert_eq!(ContentAlign::Center.next(), ContentAlign::Right);
        assert_eq!(ContentAlign::Right.next(), ContentAlign::Distributed);
        assert_eq!(ContentAlign::Distributed.next(), ContentAlign::Left);

        let mut opts = CapsuleOpts::default();
        assert_eq!(opts.align(0), ContentAlign::Center);
        assert_eq!(opts.align(1), ContentAlign::Center);
        assert_eq!(opts.align(2), ContentAlign::Center);

        opts.set_align(0, ContentAlign::Left);
        opts.set_align(1, ContentAlign::Distributed);
        opts.set_align(2, ContentAlign::Right);
        assert_eq!(opts.align(0), ContentAlign::Left);
        assert_eq!(opts.align(1), ContentAlign::Distributed);
        assert_eq!(opts.align(2), ContentAlign::Right);
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn monitor_resizes_apply_only_when_sync_off() {
        let mut c = Config::default();
        c.capsules.min_left_width = Some(120.0);
        c.bar_width = Some(400.0);
        let mut m2 = MonitorResizeOpts::default();
        m2.min_left_width = Some(220.0);
        m2.bar_width = Some(600.0);
        m2.custom_docks.insert("custom-1".into(), 260.0);
        c.monitor_resizes.insert(r"\\.\DISPLAY2".into(), m2);
        c = c.sanitized();

        // Synced (default): global sizes apply on all monitors.
        assert!(c.drag_resize_sync);
        assert_eq!(c.effective_capsule_bounds(r"\\.\DISPLAY2", 0), (Some(120.0), None));
        assert_eq!(c.effective_bar_width(r"\\.\DISPLAY2"), Some(400.0));
        assert_eq!(c.effective_custom_dock_width(r"\\.\DISPLAY2", "custom-1", Some(180.0)), Some(180.0));

        // Unsynced: DISPLAY2 uses its own sizes while DISPLAY1 falls back to global.
        c.drag_resize_sync = false;
        assert_eq!(c.effective_capsule_bounds(r"\\.\DISPLAY2", 0), (Some(220.0), None));
        assert_eq!(c.effective_bar_width(r"\\.\DISPLAY2"), Some(600.0));
        assert_eq!(c.effective_custom_dock_width(r"\\.\DISPLAY2", "custom-1", Some(180.0)), Some(260.0));
        assert_eq!(c.effective_capsule_bounds(r"\\.\DISPLAY1", 0), (Some(120.0), None));
        assert_eq!(c.effective_bar_width(r"\\.\DISPLAY1"), Some(400.0));
    }
}
