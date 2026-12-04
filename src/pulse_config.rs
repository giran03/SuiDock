//! The music pulse's settings: its look (what a preset fills in), where and when it shows,
//! the built-in and saved presets, and presets as text to copy and paste.
//!
//! Frequency capture (`Reaction` other than `Loudness`) is deliberately outside `PulseLook`,
//! so that neither a preset nor pasted text can ever start it.

use serde::{Deserialize, Deserializer, Serialize};

use crate::theme::parse_hex;

macro_rules! choices {
    ($(#[$m:meta])* $name:ident { $first:ident => $first_label:literal $(, $v:ident => $label:literal)* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { #[default] $first $(, $v)* }
        impl $name {
            /// In the order offered, with `LABELS` naming each.
            pub const ALL: &'static [$name] = &[$name::$first $(, $name::$v)*];
            pub const LABELS: &'static [&'static str] = &[$first_label $(, $label)*];
            pub fn index(self) -> usize {
                Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
            }
        }
    };
}

choices!(
    /// Where the pulse takes its colour from. The first value is the default.
    ColorSource { Accent => "Dock accent", System => "Windows", Cover => "Cover art", ActiveApp => "Active app", Custom => "Custom", Drift => "Drift", Cycle => "Cover cycle" }
);
choices!(Blend { Solid => "Solid", Gradient => "Gradient", TwoTone => "Two-tone" });
choices!(
    /// How colours are read from cover art; `Soft` matches SuiNotch.
    CoverMode { Vivid => "Vivid", Soft => "Soft" }
);
choices!(LineColor { Pale => "Pale tint", White => "White", Band => "Same as glow" });
choices!(EmberShape { Dots => "Dots", Stars => "Stars", Diamonds => "Diamonds", Sparks => "Sparks" });
choices!(EmberMotion { Twinkle => "Twinkle", Rise => "Rise", Drift => "Drift" });
choices!(EmberSpread { Rim => "Rim", Scatter => "Scatter", Both => "Both" });
choices!(BarStyle { Gradient => "Gradient", Segmented => "LED", Pills => "Pills", Peaks => "Peaks" });
choices!(BarAnchor { Far => "Outer", Near => "Inner", Center => "Center" });
choices!(PulseStyle {
    Climb => "Climb",
    Breathe => "Breathe",
    Comet => "Comet",
    Underglow => "Underglow",
    Horizon => "Horizon",
    Wave => "Wave",
    Shockwave => "Shockwave",
    Bars => "Bars",
    Orbit => "Orbit",
    Aurora => "Aurora",
    Ember => "Ember",
    Split => "Split",
});
choices!(Direction { EdgeToFar => "From the edge", FarToEdge => "To the edge", MiddleOut => "Middle out" });
choices!(Smoothness { Smooth => "Smooth", Balanced => "Balanced", Saver => "Saver" });
choices!(Monitors { All => "All", Primary => "Primary" });
choices!(Capsules { All => "All", Centre => "Center", NowPlaying => "Now playing" });
choices!(ReactTo { AnySound => "Any sound", Player => "Player only" });
choices!(BatteryRule { Same => "Same", Saver => "Saver", Off => "Off" });
choices!(FocusRule { Same => "Same", Dimmed => "Dimmed", Off => "Off" });
choices!(
    /// What the pulse follows. Everything but `Loudness` captures the played audio.
    Reaction { Loudness => "Loudness", Bass => "Bass", Treble => "Treble", Split => "Bass + treble", Spectrum => "Spectrum" }
);

impl Reaction {
    pub fn captures(self) -> bool {
        self != Reaction::Loudness
    }
}

impl Smoothness {
    /// Milliseconds between level reads while something plays.
    pub fn interval_ms(self) -> u32 {
        match self {
            Smoothness::Smooth => 33,
            Smoothness::Balanced => 50,
            Smoothness::Saver => 66,
        }
    }
}

/// The most saved presets, and the longest name one may have, in characters.
pub const MAX_USER_PRESETS: usize = 12;
pub const MAX_PRESET_NAME: usize = 32;
/// The longest pasted preset read, in bytes.
const MAX_IMPORT: usize = 4096;
/// Marks pasted text as a preset, with its format's version.
const MARKER: &str = "suidock_pulse_preset";

/// Everything a preset fills in. Lengths are DIPs; the rest of the numbers are fractions
/// unless noted. The defaults are the `Classic` preset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PulseLook {
    pub color: ColorSource,
    /// The two custom colours, "#rrggbb".
    pub custom: [String; 2],
    pub blend: Blend,
    pub cover_mode: CoverMode,
    pub line_color: LineColor,
    /// How much darker than the colour the inner glow is, 0..1.
    pub band_depth: f32,
    pub style: PulseStyle,
    /// 0.2..1.5.
    pub intensity: f32,
    /// How soft (blurred) the glow's inner edge is, 0..1.
    pub softness: f32,
    /// Inner glow width at full loudness, 0..14.
    pub glow_width: f32,
    /// Pale line width at full loudness, 0..4.
    pub line_width: f32,
    /// Outer rim width, 0..4.
    pub rim_width: f32,
    /// Light over the whole capsule, 0..0.6.
    pub wash: f32,
    /// The faint line round the whole outline, 0..0.6.
    pub trace: f32,
    /// Length of each of the three steps an arm's tip fades over, 0..20.
    pub tip: f32,
    /// How much the rim, line and glow melt into each other, 0 (crisp stripes) ..1.
    pub smooth: f32,
    /// 0..1; 0.5 is neutral.
    pub sensitivity: f32,
    /// How fast the light falls, 0..1; 0.5 is neutral.
    pub fall: f32,
    /// Exponent that makes beats stand out, 1..5.
    pub punch: f32,
    /// How eased the rise is, 0 (instant) ..1.
    pub rise: f32,
    /// How much of each arm a barely heard sound lights, 0..0.6.
    pub quiet: f32,
    pub direction: Direction,
    /// Each side follows its own channel.
    pub stereo: bool,
    pub smoothness: Smoothness,
    /// Space bars uniformly across capsules based on width instead of fixed 8 bars.
    pub bars_even: bool,
    /// Target spacing between bars in DIPs when `bars_even` is on (6..=28).
    pub bars_spacing: f32,
    pub bar_style: BarStyle,
    pub bar_anchor: BarAnchor,
    pub ember_shape: EmberShape,
    pub ember_spread: EmberSpread,
    /// Twinkle pulses with the sound and slowly moves stars on; Rise and Drift travel.
    pub ember_motion: EmberMotion,
    /// Ember particle density multiplier (0.4..=2.5).
    pub ember_density: f32,
    /// Adds a soft starlight halo and gentle twinkle to Ember particles.
    pub ember_starlight: bool,
    /// Particle size multiplier (0.5..=2.0).
    pub ember_size: f32,
    /// Twinkle speed multiplier (0.5..=2.5).
    pub ember_speed: f32,
    /// White-hot flash on strong beats, 0 (off) ..1.
    pub beat_flash: f32,
}

impl Default for PulseLook {
    fn default() -> Self {
        PulseLook {
            color: ColorSource::Accent,
            custom: ["#22d3ee".into(), "#d946ef".into()],
            blend: Blend::Solid,
            cover_mode: CoverMode::Vivid,
            line_color: LineColor::Pale,
            band_depth: 0.28,
            style: PulseStyle::Climb,
            intensity: 1.0,
            softness: 0.0,
            glow_width: 8.0,
            line_width: 2.0,
            rim_width: 2.0,
            wash: 0.18,
            trace: 0.2,
            tip: 5.0,
            smooth: 1.0,
            sensitivity: 0.5,
            fall: 0.5,
            punch: 3.0,
            rise: 0.0,
            quiet: 0.22,
            direction: Direction::EdgeToFar,
            stereo: false,
            smoothness: Smoothness::Smooth,
            bars_even: true,
            bars_spacing: 12.0,
            bar_style: BarStyle::Gradient,
            bar_anchor: BarAnchor::Far,
            ember_shape: EmberShape::Dots,
            ember_spread: EmberSpread::Rim,
            ember_motion: EmberMotion::Twinkle,
            ember_density: 1.0,
            ember_starlight: false,
            ember_size: 1.0,
            ember_speed: 1.0,
            beat_flash: 0.0,
        }
    }
}

/// A number of the look: its range and where it lives. The UI's sliders and the
/// clamping share this list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Knob {
    BandDepth,
    Intensity,
    Softness,
    GlowWidth,
    LineWidth,
    RimWidth,
    Wash,
    Trace,
    Tip,
    Smooth,
    Sensitivity,
    Fall,
    Punch,
    Rise,
    Quiet,
    BarsSpacing,
    EmberDensity,
    EmberSize,
    EmberSpeed,
    BeatFlash,
}

impl Knob {
    pub const ALL: [Knob; 20] = [
        Knob::BandDepth,
        Knob::Intensity,
        Knob::Softness,
        Knob::GlowWidth,
        Knob::LineWidth,
        Knob::RimWidth,
        Knob::Wash,
        Knob::Trace,
        Knob::Tip,
        Knob::Smooth,
        Knob::Sensitivity,
        Knob::Fall,
        Knob::Punch,
        Knob::Rise,
        Knob::Quiet,
        Knob::BarsSpacing,
        Knob::EmberDensity,
        Knob::EmberSize,
        Knob::EmberSpeed,
        Knob::BeatFlash,
    ];

    pub fn range(self) -> (f32, f32) {
        match self {
            Knob::Intensity => (0.2, 1.5),
            Knob::GlowWidth => (0.0, 14.0),
            Knob::LineWidth | Knob::RimWidth => (0.0, 4.0),
            Knob::Wash | Knob::Trace | Knob::Quiet => (0.0, 0.6),
            Knob::Tip => (0.0, 20.0),
            Knob::Punch => (1.0, 5.0),
            Knob::BarsSpacing => (6.0, 28.0),
            Knob::EmberDensity => (0.4, 2.5),
            Knob::EmberSize => (0.5, 2.0),
            Knob::EmberSpeed => (0.5, 2.5),
            Knob::BandDepth | Knob::Softness | Knob::Smooth | Knob::Sensitivity | Knob::Fall | Knob::Rise | Knob::BeatFlash => (0.0, 1.0),
        }
    }

    pub fn field(self, look: &mut PulseLook) -> &mut f32 {
        match self {
            Knob::BandDepth => &mut look.band_depth,
            Knob::Intensity => &mut look.intensity,
            Knob::Softness => &mut look.softness,
            Knob::GlowWidth => &mut look.glow_width,
            Knob::LineWidth => &mut look.line_width,
            Knob::RimWidth => &mut look.rim_width,
            Knob::Wash => &mut look.wash,
            Knob::Trace => &mut look.trace,
            Knob::Tip => &mut look.tip,
            Knob::Smooth => &mut look.smooth,
            Knob::Sensitivity => &mut look.sensitivity,
            Knob::Fall => &mut look.fall,
            Knob::Punch => &mut look.punch,
            Knob::Rise => &mut look.rise,
            Knob::Quiet => &mut look.quiet,
            Knob::BarsSpacing => &mut look.bars_spacing,
            Knob::EmberDensity => &mut look.ember_density,
            Knob::EmberSize => &mut look.ember_size,
            Knob::EmberSpeed => &mut look.ember_speed,
            Knob::BeatFlash => &mut look.beat_flash,
        }
    }

    pub fn get(self, look: &PulseLook) -> f32 {
        let mut copy = look.clone();
        *self.field(&mut copy)
    }
}

impl PulseLook {
    /// Puts every number in its range and replaces unreadable colours.
    pub fn sanitize(&mut self) {
        let fallback = PulseLook::default();
        for knob in Knob::ALL {
            let (min, max) = knob.range();
            let value = knob.get(self);
            *knob.field(self) = if value.is_finite() { value.clamp(min, max) } else { knob.get(&fallback) };
        }
        for (colour, default) in self.custom.iter_mut().zip(fallback.custom) {
            if colour.len() != 7 || parse_hex(colour).is_none() {
                *colour = default;
            }
        }
    }
}

/// The music pulse's settings. Whether it is on at all is `Effects::music_pulse`, and the
/// output it listens to is `Config::pulse_output`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PulseSettings {
    pub look: PulseLook,
    pub monitors: Monitors,
    pub capsules: Capsules,
    pub react_to: ReactTo,
    pub on_battery: BatteryRule,
    pub in_focus: FocusRule,
    /// Chosen only by its own control: it decides whether played audio is captured.
    pub reaction: Reaction,
    /// While a song plays, every style takes its colours from the cover art, whatever the
    /// colour source says. Like the glass gradient's "colors from the playing song".
    pub song_colors: bool,
}

impl Default for PulseSettings {
    fn default() -> Self {
        PulseSettings {
            look: Default::default(),
            monitors: Default::default(),
            capsules: Default::default(),
            react_to: Default::default(),
            on_battery: Default::default(),
            in_focus: Default::default(),
            reaction: Default::default(),
            song_colors: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserPreset {
    pub name: String,
    pub look: PulseLook,
}

/// Reads `T`, or its default when the stored value cannot be read, so that one bad or
/// newer value here never costs the user the rest of their settings.
pub fn lenient<'de, D, T>(from: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(from)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// Reads the saved presets one by one, so that an unreadable one costs only itself.
pub fn lenient_list<'de, D>(from: D) -> Result<Vec<UserPreset>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(from)?;
    let items = value.as_array().cloned().unwrap_or_default();
    Ok(items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

/// A name as it may be shown and saved: no control characters, trimmed and cut short.
fn clean_name(name: &str) -> String {
    let kept: String = name.chars().filter(|c| !c.is_control() && !is_unseen(*c)).collect();
    let name = kept.trim().chars().take(MAX_PRESET_NAME).collect::<String>().trim_end().to_string();
    // Variation selectors only alter the character before them: alone they show nothing.
    if name.chars().all(|c| matches!(c, '\u{fe00}'..='\u{fe0f}')) {
        String::new()
    } else {
        name
    }
}

/// Characters that show nothing, break the line or reorder the text around them.
fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}' | '\u{e0000}'..='\u{e007f}'
    )
}

/// Cleans the saved presets: at most `MAX_USER_PRESETS`, each named and in range.
pub fn sanitize_presets(presets: &mut Vec<UserPreset>) {
    presets.truncate(MAX_USER_PRESETS);
    for (i, p) in presets.iter_mut().enumerate() {
        p.name = clean_name(&p.name);
        if p.name.is_empty() {
            p.name = format!("My preset {}", i + 1);
        }
        p.look.sanitize();
    }
}

/// The first "My preset N" not already taken.
pub fn next_preset_name(presets: &[UserPreset]) -> String {
    (1..)
        .map(|n| format!("My preset {n}"))
        .find(|name| presets.iter().all(|p| p.name != *name))
        .unwrap_or_default()
}

/// A preset as text to paste somewhere.
pub fn export_preset(name: &str, look: &PulseLook) -> String {
    let value = serde_json::json!({ MARKER: 1, "name": clean_name(name), "look": look });
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// Reads pasted text as a preset. It is outside input: its size is limited, only known
/// fields are accepted, numbers are clamped and the name is cleaned.
pub fn import_preset(text: &str) -> Result<UserPreset, &'static str> {
    const NOT_ONE: &str = "That is not a SuiDock pulse preset";
    const NEWER: &str = "That preset has settings this version does not know";
    if text.len() > MAX_IMPORT {
        return Err("That text is too long to be a pulse preset");
    }
    let value: serde_json::Value = serde_json::from_str(text.trim()).map_err(|_| NOT_ONE)?;
    let object = value.as_object().ok_or(NOT_ONE)?;
    if object.get(MARKER).and_then(serde_json::Value::as_u64) != Some(1) {
        return Err(NOT_ONE);
    }
    if object.keys().any(|k| ![MARKER, "name", "look"].contains(&k.as_str())) {
        return Err(NEWER);
    }
    let name = object.get("name").and_then(serde_json::Value::as_str).ok_or(NOT_ONE)?;
    let given = object.get("look").and_then(serde_json::Value::as_object).ok_or(NOT_ONE)?;
    let known = serde_json::to_value(PulseLook::default()).map_err(|_| NOT_ONE)?;
    if given.keys().any(|k| known.get(k).is_none()) {
        return Err(NEWER);
    }
    let mut look: PulseLook = serde_json::from_value(serde_json::Value::Object(given.clone())).map_err(|_| NOT_ONE)?;
    look.sanitize();
    Ok(UserPreset { name: clean_name(name), look })
}

/// The presets that come with SuiDock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    Classic,
    Album,
    Aura,
    Neon,
    Minimal,
    Beat,
    Stereo,
    Horizon,
    Wave,
    Shockwave,
    Spectrum,
    Orbit,
    Aurora,
    Starlight,
    Embers,
    Fireflies,
    Split,
}

impl Builtin {
    pub const ALL: [Builtin; 17] = [
        Builtin::Classic,
        Builtin::Album,
        Builtin::Aura,
        Builtin::Neon,
        Builtin::Minimal,
        Builtin::Beat,
        Builtin::Stereo,
        Builtin::Horizon,
        Builtin::Wave,
        Builtin::Shockwave,
        Builtin::Spectrum,
        Builtin::Orbit,
        Builtin::Aurora,
        Builtin::Starlight,
        Builtin::Embers,
        Builtin::Fireflies,
        Builtin::Split,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Builtin::Classic => "Classic",
            Builtin::Album => "Album",
            Builtin::Aura => "Aura",
            Builtin::Neon => "Neon",
            Builtin::Minimal => "Minimal",
            Builtin::Beat => "Beat",
            Builtin::Stereo => "Stereo",
            Builtin::Horizon => "Horizon",
            Builtin::Wave => "Wave",
            Builtin::Shockwave => "Shockwave",
            Builtin::Spectrum => "Spectrum",
            Builtin::Orbit => "Orbit",
            Builtin::Aurora => "Aurora",
            Builtin::Starlight => "Starlight",
            Builtin::Embers => "Embers",
            Builtin::Fireflies => "Fireflies",
            Builtin::Split => "Split",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Builtin::Classic => "Light climbing the dock's outline",
            Builtin::Album => "Two colors from the cover of what is playing",
            Builtin::Aura => "A wide soft glow breathing in the cover's colors",
            Builtin::Neon => "A tight, punchy two-color underglow",
            Builtin::Minimal => "One thin, quiet line along the edge",
            Builtin::Beat => "Only strong beats, snapping back",
            Builtin::Stereo => "Each side follows its own channel",
            Builtin::Horizon => "A sleek glowing horizon line along the edge",
            Builtin::Wave => "A flowing sine ribbon riding the beat",
            Builtin::Shockwave => "Expanding shockwaves snapping outward on strong beats",
            Builtin::Spectrum => "Crisp segmented equalizer bars across the dock",
            Builtin::Orbit => "Twin glowing comets circling the capsules",
            Builtin::Aurora => "Drifting northern-lights wash over the glass",
            Builtin::Starlight => "Twinkling stars scattered across the dock",
            Builtin::Embers => "Glowing sparks lifting off the dock, cooling as they fade",
            Builtin::Fireflies => "Soft lights drifting lazily in the cover's colors",
            Builtin::Split => "Mirrored stereo beams expanding from the center",
        }
    }

    pub fn look(self) -> PulseLook {
        let base = PulseLook::default();
        match self {
            Builtin::Classic => base,
            Builtin::Album => PulseLook {
                color: ColorSource::Cover,
                blend: Blend::Gradient,
                softness: 0.6,
                fall: 0.4,
                ..base
            },
            Builtin::Aura => PulseLook {
                color: ColorSource::Cover,
                blend: Blend::Gradient,
                style: PulseStyle::Breathe,
                softness: 0.85,
                glow_width: 14.0,
                line_width: 0.0,
                rim_width: 1.0,
                wash: 0.22,
                trace: 0.0,
                punch: 2.0,
                fall: 0.2,
                rise: 0.5,
                ..base
            },
            Builtin::Neon => PulseLook {
                style: PulseStyle::Underglow,
                color: ColorSource::Custom,
                blend: Blend::TwoTone,
                band_depth: 0.1,
                softness: 0.35,
                glow_width: 8.5,
                line_width: 1.8,
                rim_width: 1.5,
                wash: 0.06,
                intensity: 1.2,
                fall: 0.75,
                punch: 3.5,
                ..base
            },
            Builtin::Minimal => PulseLook {
                style: PulseStyle::Horizon,
                glow_width: 0.0,
                line_width: 1.4,
                rim_width: 0.0,
                wash: 0.0,
                trace: 0.0,
                intensity: 0.8,
                smooth: 0.0,
                punch: 2.0,
                fall: 0.35,
                smoothness: Smoothness::Balanced,
                ..base
            },
            Builtin::Beat => PulseLook { wash: 0.32, punch: 5.0, fall: 0.9, quiet: 0.1, beat_flash: 0.6, ..base },
            Builtin::Stereo => PulseLook { stereo: true, ..base },
            Builtin::Horizon => PulseLook {
                style: PulseStyle::Horizon,
                color: ColorSource::Cover,
                blend: Blend::Gradient,
                line_width: 1.8,
                glow_width: 7.0,
                softness: 0.5,
                wash: 0.05,
                ..base
            },
            Builtin::Wave => PulseLook {
                style: PulseStyle::Wave,
                color: ColorSource::Cover,
                blend: Blend::Gradient,
                line_width: 1.6,
                glow_width: 6.0,
                softness: 0.55,
                intensity: 1.05,
                ..base
            },
            Builtin::Shockwave => PulseLook {
                style: PulseStyle::Shockwave,
                wash: 0.26,
                glow_width: 10.0,
                punch: 4.6,
                fall: 0.85,
                quiet: 0.1,
                beat_flash: 0.45,
                ..base
            },
            Builtin::Spectrum => PulseLook {
                style: PulseStyle::Bars,
                bar_style: BarStyle::Segmented,
                bar_anchor: BarAnchor::Far,
                bars_even: true,
                bars_spacing: 10.0,
                color: ColorSource::Cover,
                blend: Blend::Gradient,
                intensity: 1.15,
                smoothness: Smoothness::Smooth,
                ..base
            },
            Builtin::Orbit => PulseLook {
                style: PulseStyle::Orbit,
                color: ColorSource::Custom,
                blend: Blend::TwoTone,
                tip: 6.0,
                glow_width: 8.0,
                line_width: 1.5,
                trace: 0.35,
                intensity: 1.15,
                ..base
            },
            Builtin::Aurora => PulseLook {
                style: PulseStyle::Aurora,
                color: ColorSource::Cover,
                blend: Blend::Gradient,
                glow_width: 12.0,
                softness: 0.85,
                wash: 0.26,
                line_width: 0.0,
                fall: 0.25,
                rise: 0.45,
                ..base
            },
            Builtin::Starlight => PulseLook {
                style: PulseStyle::Ember,
                ember_shape: EmberShape::Stars,
                ember_spread: EmberSpread::Scatter,
                ember_starlight: true,
                ember_density: 1.4,
                ember_size: 1.0,
                ember_speed: 0.8,
                color: ColorSource::Cover,
                blend: Blend::Gradient,
                glow_width: 6.0,
                line_width: 0.0,
                wash: 0.08,
                ..base
            },
            Builtin::Embers => PulseLook {
                style: PulseStyle::Ember,
                ember_motion: EmberMotion::Rise,
                ember_shape: EmberShape::Sparks,
                ember_spread: EmberSpread::Both,
                ember_density: 1.5,
                ember_speed: 1.0,
                color: ColorSource::Custom,
                custom: ["#ff9a2e".into(), "#ff3b1f".into()],
                blend: Blend::Gradient,
                glow_width: 5.0,
                line_width: 0.0,
                wash: 0.1,
                ..base
            },
            Builtin::Fireflies => PulseLook {
                style: PulseStyle::Ember,
                ember_motion: EmberMotion::Drift,
                ember_shape: EmberShape::Dots,
                ember_spread: EmberSpread::Scatter,
                ember_starlight: true,
                ember_density: 0.8,
                ember_size: 1.2,
                ember_speed: 0.7,
                color: ColorSource::Cover,
                blend: Blend::Gradient,
                glow_width: 5.0,
                line_width: 0.0,
                wash: 0.06,
                ..base
            },
            Builtin::Split => PulseLook {
                style: PulseStyle::Split,
                stereo: true,
                color: ColorSource::Custom,
                blend: Blend::TwoTone,
                glow_width: 8.0,
                line_width: 1.6,
                punch: 3.5,
                fall: 0.65,
                ..base
            },
        }
    }

    /// The built-in preset `look` is exactly, if any.
    pub fn matching(look: &PulseLook) -> Option<Builtin> {
        Builtin::ALL.into_iter().find(|b| b.look() == *look)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_is_the_default_and_every_preset_is_in_range() {
        assert_eq!(Builtin::matching(&PulseSettings::default().look), Some(Builtin::Classic));
        for b in Builtin::ALL {
            let mut look = b.look();
            look.sanitize();
            assert_eq!(look, b.look(), "{}", b.name());
            assert_eq!(Builtin::matching(&look), Some(b));
        }
    }

    #[test]
    fn nothing_captures_unless_the_reaction_is_chosen() {
        assert!(!PulseSettings::default().reaction.captures());
        assert!(Reaction::ALL[1..].iter().all(|r| r.captures()));
        // A look has no field that could ask for capture.
        let keys = serde_json::to_value(PulseLook::default()).unwrap();
        assert!(keys.get("reaction").is_none());
    }

    #[test]
    fn sanitize_clamps_numbers_and_colours() {
        let mut look = PulseLook { intensity: 99.0, softness: -3.0, punch: f32::NAN, custom: ["red".into(), "#00ff00".into()], ..Default::default() };
        look.sanitize();
        assert_eq!((look.intensity, look.softness, look.punch), (1.5, 0.0, 3.0));
        assert_eq!(look.custom, [PulseLook::default().custom[0].clone(), "#00ff00".to_string()]);
    }

    #[test]
    fn a_preset_survives_copy_and_paste() {
        let look = Builtin::Neon.look();
        let back = import_preset(&export_preset("  Night ", &look)).unwrap();
        assert_eq!((back.name.as_str(), back.look), ("Night", look));
    }

    #[test]
    fn hostile_text_is_refused_or_cleaned() {
        let wrap = |look: &str, extra: &str| format!(r#"{{"suidock_pulse_preset":1,"name":"x","look":{look}{extra}}}"#);
        assert!(import_preset("").is_err() && import_preset("[1,2]").is_err() && import_preset("{}").is_err());
        assert!(import_preset(&"x".repeat(MAX_IMPORT + 1)).is_err());
        assert!(import_preset(&wrap("{}", r#","reaction":"bass""#)).is_err());
        assert!(import_preset(&wrap(r#"{"reaction":"bass"}"#, "")).is_err());
        assert!(import_preset(&wrap(r#"{"intensity":"loud"}"#, "")).is_err());
        assert!(import_preset(&wrap(r#"{"intensity":1e999}"#, "")).is_err());
        assert!(import_preset(&("[".repeat(2000) + &"]".repeat(2000))).is_err());
        assert_eq!(import_preset(&wrap(r#"{"glow_width":9000}"#, "")).unwrap().look.glow_width, 14.0);
        let named = r#"{"suidock_pulse_preset":1,"name":"a\n\u202eb cccccccccccccccccccccccccccccccccccccccc","look":{}}"#;
        let name = import_preset(named).unwrap().name;
        assert!(name.starts_with("ab c") && name.chars().count() <= MAX_PRESET_NAME);
    }

    #[test]
    fn invisible_characters_do_not_make_a_name() {
        assert_eq!(clean_name("\u{200b}\u{feff}\u{2060}\u{e0041}"), "");
        assert_eq!(clean_name("\u{2800}\u{fe0f}"), "");
        assert_eq!(clean_name("Cla\u{200b}ssic\u{2028}x"), "Classicx");
    }

    #[test]
    fn one_unreadable_saved_preset_keeps_the_rest() {
        #[derive(Deserialize)]
        struct Holder {
            #[serde(deserialize_with = "lenient_list")]
            list: Vec<UserPreset>,
        }
        let h: Holder = serde_json::from_str(r#"{"list":[{"name":"a","look":{}},{"name":"b","look":{"style":"from_the_future"}},7,{"name":"c","look":{}}]}"#).unwrap();
        assert_eq!(h.list.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["a", "c"]);
    }

    #[test]
    fn saved_presets_are_limited_and_named() {
        let mut list = vec![UserPreset { name: " \t ".into(), look: PulseLook::default() }; 20];
        sanitize_presets(&mut list);
        assert_eq!(list.len(), MAX_USER_PRESETS);
        assert_eq!(list[0].name, "My preset 1");
        assert_eq!(next_preset_name(&list[..2]), "My preset 3");
    }

    #[test]
    fn a_bad_value_costs_only_the_pulse_settings() {
        #[derive(Deserialize)]
        struct Holder {
            #[serde(deserialize_with = "lenient")]
            pulse: PulseSettings,
            other: u32,
        }
        let h: Holder = serde_json::from_str(r#"{"pulse":{"look":{"style":"from_the_future"}},"other":7}"#).unwrap();
        assert_eq!((h.pulse, h.other), (PulseSettings::default(), 7));
    }

    #[test]
    fn pulse_styles_include_all_twelve_variants() {
        assert_eq!(PulseStyle::ALL.len(), 12);
        assert_eq!(PulseStyle::LABELS.len(), 12);
        assert_eq!(PulseStyle::Horizon.index(), 4);
        assert_eq!(PulseStyle::Split.index(), 11);
    }
}
