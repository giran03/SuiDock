//! Settings in %APPDATA%\SuiDock\config.json. Every field has a serde default so older or
//! partial files keep loading; `sanitized` clamps values and drops unknown widget ids.

use std::path::PathBuf;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::pulse_config::{PulseSettings, UserPreset};
use crate::widgets::Kind;

pub const VERSION: u32 = 1;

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
pub enum ClockStyle { #[default] Digital, Flip, Analog, Minimal }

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

/// What app icons do under the pointer. One at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HoverEffect { #[default] None, Magnify, Lift, Wave, Jelly, Tilt }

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
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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
    /// Gradient angle in degrees (-180..=180, 0 = left to right).
    pub tint_gradient_angle: Option<f32>,
    pub shadow: Option<f32>,
    pub smooth_k: Option<f32>,
    pub capsules: Option<bool>,
    pub reflection: Option<f32>,
    pub grain: Option<f32>,
    pub hover_lift: Option<f32>,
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
    /// One dock per monitor; false = primary monitor only.
    pub all_monitors: bool,
    /// Secondary docks show only Apps (plus Start and Clock) when true; else they mirror.
    pub secondary_minimal: bool,
    /// Apps on a dock list only windows on that dock's monitor.
    pub apps_per_monitor: bool,
    /// Live desktop capture behind glass (T2, GPU renderer only).
    pub live_glass: bool,
    /// Live glass capture mode (`None` falls back to `live_glass` for older configs).
    pub live_mode: Option<LiveMode>,
    /// Maximum live-capture frame rate (15..=60).
    pub live_fps: u32,
    /// Apply glass shader to popover panels (false = solid surface).
    pub panel_glass: bool,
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
    /// Capture clipboard history in the background while SuiDock is running.
    pub background_clipboard: bool,
}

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
            start_at_dock: true,
            clock_seconds: false,
            clock_24h: true,
            clock_style: ClockStyle::Digital,
            battery_style: BatteryStyle::Battery,
            pomodoro: Pomodoro::default(),
            timer_minutes: 10,
            widgets: Default::default(),
            all_monitors: true,
            secondary_minimal: true,
            apps_per_monitor: true,
            live_glass: true,
            live_mode: Some(LiveMode::Always),
            live_fps: 60,
            panel_glass: true,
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
            background_screen_time: true,
            background_clipboard: true,
        }
    }
}

impl Config {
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
        self.magnify = effect == HoverEffect::Magnify;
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
        self.widgets.get(id).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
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
        clamp_f(&mut self.hover.mag_scale, def_h.mag_scale, 0.3, 1.8);
        clamp_f(&mut self.hover.mag_spread, def_h.mag_spread, 0.7, 3.2);
        clamp_f(&mut self.hover.lift_rise, def_h.lift_rise, 1.0, 12.0);
        clamp_f(&mut self.hover.lift_shadow, def_h.lift_shadow, 0.0, 0.6);
        clamp_f(&mut self.hover.wave_rise, def_h.wave_rise, 2.0, 14.0);
        clamp_f(&mut self.hover.jelly_amp, def_h.jelly_amp, 0.05, 0.45);
        clamp_f(&mut self.hover.tilt_deg, def_h.tilt_deg, 2.0, 28.0);
        clamp_f(&mut self.hover.response, def_h.response, 0.06, 0.30);
        self.pulse.look.sanitize();
        crate::pulse_config::sanitize_presets(&mut self.pulse_presets);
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
            for tc in [&mut g.tint_color, &mut g.tint_color2] {
                if let Some(ref s) = tc {
                    let valid = s.is_empty() || matches!(s.as_str(), "dark" | "light" | "accent") || crate::theme::parse_hex(s).is_some();
                    if !valid {
                        *tc = None;
                    }
                }
            }
        };
        clamp_glass(&mut self.glass);
        if let Some(ref mut cg) = self.custom_glass {
            clamp_glass(cg);
        }
        self.pins.retain(|p| !p.path.is_empty() || !p.aumid.is_empty());
        self.widgets.retain(|k, _| Kind::from_id(k).is_some());
        self.version = VERSION;
        self
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("SuiDock")
}

pub fn load() -> Config {
    if !data_dir().join("config.json").exists() {
        // First run: sit on the edge Explorer's taskbar used.
        let cfg = Config { edge: crate::shell::taskbar::explorer_edge().unwrap_or_default(), ..Config::default() };
        save(&cfg);
        return cfg;
    }
    load_json::<Config>("config.json").sanitized()
}

pub fn save(cfg: &Config) {
    save_json("config.json", cfg);
}

pub fn load_json<T: DeserializeOwned + Default>(name: &str) -> T {
    std::fs::read(data_dir().join(name))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| crate::log(&format!("{name}: {e}"))).ok())
        .unwrap_or_default()
}

/// Writes through a temporary file and a rename, so a crash never leaves half a file.
pub fn save_json<T: Serialize>(name: &str, value: &T) {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let Ok(bytes) = serde_json::to_vec_pretty(value) else { return };
    let tmp = dir.join(format!("{name}.tmp"));
    let dst = dir.join(name);
    if std::fs::write(&tmp, &bytes).is_ok() {
        // Rename can fail on redirected or virtualised folders; fall back to a plain write.
        if std::fs::rename(&tmp, &dst).is_err() {
            let _ = std::fs::remove_file(&tmp);
            if let Err(e) = std::fs::write(&dst, &bytes) {
                crate::log(&format!("save {name}: {e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
