//! What the user can choose for the Now playing widget, and the one-click looks.
//!
//! The defaults are the widget's classic look, but long text scrolls endlessly. A value this
//! build does not know falls back without losing the rest.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

pub const MIN_MAX_WIDTH: f32 = 100.0;
pub const MAX_MAX_WIDTH: f32 = 340.0;

/// A value that cannot be read becomes the default.
fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// An enum of choices, listed in the order the settings offer them.
macro_rules! choices {
    ($(#[$doc:meta])* $name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            #[default]
            $($variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn labels() -> Vec<&'static str> {
                vec![$($label),+]
            }

            pub fn index(self) -> usize {
                Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
            }

            pub fn at(i: usize) -> Self {
                Self::ALL.get(i).copied().unwrap_or_default()
            }
        }
    };
}

choices!(MediaLayout { ArtTitleControls => "Full", TitleControls => "Text", Compact => "Compact", Wide => "Wide" });

/// Sizes, with the middle one the classic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    Small,
    #[default]
    Medium,
    Large,
}

impl Size {
    pub const ALL: [Size; 3] = [Size::Small, Size::Medium, Size::Large];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|v| *v == self).unwrap_or(1)
    }

    pub fn at(i: usize) -> Size {
        Self::ALL.get(i).copied().unwrap_or_default()
    }
}

choices!(TextAlign { Left => "Left", Center => "Center" });
choices!(
    /// What text too long for its room does.
    Overflow { Cut => "Cut off", Scroll => "Scroll", Fade => "Fade out", Endless => "Endless" }
);
choices!(ArtStyle { Rounded => "Rounded", Circle => "Circle", Vinyl => "Vinyl", Cd => "CD", Sleeve => "Sleeve", Cassette => "Cassette", Hidden => "Hidden" });
choices!(Spin { Rpm33 => "33", Rpm45 => "45", Rpm78 => "78" });
choices!(Record { Black => "Black", Cover => "Cover color", Clear => "Clear" });
choices!(Background { None => "None", Tint => "Cover tint", Blur => "Blurred cover", Gradient => "Gradient" });
choices!(Strength { Soft => "Soft", Medium => "Medium", Strong => "Strong" });
choices!(Progress { Auto => "Per layout", None => "None", Line => "Line", Ring => "Art ring", Fill => "Fill", Wave => "Waveform" });
choices!(Visualizer { Off => "Off", Bars => "Bars", Dots => "Dots", Wave => "Wave" });
choices!(ButtonStyle { Plain => "Plain", Filled => "Filled", Ring => "Ring" });
choices!(Transition { None => "None", Fade => "Fade", Slide => "Slide", Flip => "Flip" });

impl Spin {
    pub fn rpm(self) -> f32 {
        match self {
            Spin::Rpm33 => 33.3,
            Spin::Rpm45 => 45.0,
            Spin::Rpm78 => 78.0,
        }
    }
}

impl Strength {
    pub fn alpha(self) -> f32 {
        match self {
            Strength::Soft => 0.18,
            Strength::Medium => 0.32,
            Strength::Strong => 0.5,
        }
    }
}

/// The color of a line of text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Paint {
    #[default]
    Theme,
    Cover,
    Accent,
    /// `#rrggbb`.
    Custom(String),
}

/// The colors offered by name.
pub const NAMED_COLORS: [(&str, &str); 7] = [
    ("White", "#ffffff"),
    ("Pink", "#ff6fae"),
    ("Orange", "#ff9f45"),
    ("Yellow", "#ffd60a"),
    ("Green", "#4cd964"),
    ("Cyan", "#4fd8eb"),
    ("Purple", "#b388ff"),
];

impl Paint {
    pub fn labels() -> Vec<&'static str> {
        ["Theme", "From cover", "Accent"].into_iter().chain(NAMED_COLORS.iter().map(|c| c.0)).collect()
    }

    pub fn index(&self) -> Option<usize> {
        match self {
            Paint::Theme => Some(0),
            Paint::Cover => Some(1),
            Paint::Accent => Some(2),
            Paint::Custom(hex) => NAMED_COLORS.iter().position(|c| c.1.eq_ignore_ascii_case(hex)).map(|i| i + 3),
        }
    }

    pub fn at(i: usize) -> Paint {
        match i {
            1 => Paint::Cover,
            2 => Paint::Accent,
            i => i.checked_sub(3).and_then(|i| NAMED_COLORS.get(i)).map_or(Paint::Theme, |c| Paint::Custom(c.1.into())),
        }
    }
}

/// Which pieces of text are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fields {
    pub title: bool,
    pub artist: bool,
    pub subtitle: bool,
    pub album: bool,
    pub album_artist: bool,
    pub genre: bool,
    pub track: bool,
    pub player: bool,
    pub time: bool,
}

impl Default for Fields {
    fn default() -> Self {
        Fields { title: true, artist: true, subtitle: false, album: false, album_artist: false, genre: false, track: false, player: false, time: false }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    #[serde(deserialize_with = "lenient")]
    pub layout: MediaLayout,
    pub max_width: f32,
    pub hide_idle: bool,
    /// The settings preview shows a made-up track even while something is playing.
    pub placeholder_preview: bool,

    pub fields: Fields,
    #[serde(deserialize_with = "lenient")]
    pub text_size: Size,
    #[serde(deserialize_with = "lenient")]
    pub align: TextAlign,
    pub uppercase: bool,
    pub mono: bool,
    #[serde(deserialize_with = "lenient")]
    pub overflow: Overflow,
    #[serde(deserialize_with = "lenient")]
    pub title_color: Paint,
    #[serde(deserialize_with = "lenient")]
    pub detail_color: Paint,
    /// The title fills with color as the song plays.
    pub karaoke: bool,
    /// Cover colors sway from one to the other.
    pub drift: bool,

    #[serde(deserialize_with = "lenient")]
    pub art: ArtStyle,
    #[serde(deserialize_with = "lenient")]
    pub art_size: Size,
    #[serde(deserialize_with = "lenient")]
    pub spin: Spin,
    pub tonearm: bool,
    #[serde(deserialize_with = "lenient")]
    pub record: Record,
    pub glow: bool,

    #[serde(deserialize_with = "lenient")]
    pub background: Background,
    /// The cover tint switch of earlier versions; read through [`Opts::backdrop`].
    pub art_backdrop: bool,
    #[serde(deserialize_with = "lenient")]
    pub strength: Strength,

    #[serde(deserialize_with = "lenient")]
    pub progress: Progress,
    pub click_seek: bool,

    #[serde(deserialize_with = "lenient")]
    pub visualizer: Visualizer,
    pub viz_behind: bool,
    /// Captures the played sound for the visualizer. The user's consent: never set by a
    /// look or taken from an imported file.
    pub viz_real: bool,

    pub show_controls: bool,
    pub show_prev: bool,
    pub show_play: bool,
    pub show_next: bool,
    /// A button for the next player while two or more are open.
    pub show_switch: bool,
    pub hover_controls: bool,
    #[serde(deserialize_with = "lenient")]
    pub buttons: ButtonStyle,

    #[serde(deserialize_with = "lenient")]
    pub transition: Transition,
    pub dim_paused: bool,
    pub motion: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            layout: MediaLayout::ArtTitleControls,
            max_width: 200.0,
            hide_idle: false,
            placeholder_preview: true,
            fields: Fields::default(),
            text_size: Size::Medium,
            align: TextAlign::Left,
            uppercase: false,
            mono: false,
            overflow: Overflow::Endless,
            title_color: Paint::Theme,
            detail_color: Paint::Theme,
            karaoke: false,
            drift: false,
            art: ArtStyle::Rounded,
            art_size: Size::Medium,
            spin: Spin::Rpm33,
            tonearm: false,
            record: Record::Black,
            glow: false,
            background: Background::None,
            art_backdrop: false,
            strength: Strength::Soft,
            progress: Progress::Auto,
            click_seek: false,
            visualizer: Visualizer::Off,
            viz_behind: false,
            viz_real: false,
            show_controls: true,
            show_prev: true,
            show_play: true,
            show_next: true,
            show_switch: false,
            hover_controls: false,
            buttons: ButtonStyle::Plain,
            transition: Transition::None,
            dim_paused: false,
            motion: true,
        }
    }
}

/// The one-click looks, in the order offered.
pub const LOOKS: [&str; 7] = ["Classic", "Vinyl", "Sleeve", "Cassette", "Neon", "Minimal", "Poster"];

impl Opts {
    pub fn clamped_max_width(&self) -> f32 {
        if self.max_width.is_finite() {
            self.max_width.clamp(MIN_MAX_WIDTH, MAX_MAX_WIDTH)
        } else {
            200.0
        }
    }

    pub fn backdrop(&self) -> Background {
        match self.background {
            Background::None if self.art_backdrop => Background::Tint,
            b => b,
        }
    }

    pub fn set_backdrop(&mut self, b: Background) {
        self.background = b;
        self.art_backdrop = false;
    }

    /// The art as drawn: the Text layout has none.
    pub fn art_shown(&self) -> ArtStyle {
        if self.layout == MediaLayout::TitleControls {
            ArtStyle::Hidden
        } else {
            self.art
        }
    }

    /// The progress display as drawn, `wide` being the Wide layout with room to be one.
    pub fn progress_shown(&self, wide: bool) -> Progress {
        match self.progress {
            Progress::Auto if wide => Progress::Line,
            Progress::Auto => Progress::None,
            // A ring needs something to go round.
            Progress::Ring if self.art_shown() == ArtStyle::Hidden => Progress::Line,
            p => p,
        }
    }

    /// Everything about how the widget looks set as for a fresh install, keeping what the
    /// user chose about its behaviour, its size and capturing sound.
    fn unstyled(&self) -> Opts {
        Opts {
            layout: self.layout,
            max_width: self.max_width,
            hide_idle: self.hide_idle,
            placeholder_preview: self.placeholder_preview,
            viz_real: self.viz_real,
            click_seek: self.click_seek,
            show_controls: self.show_controls,
            show_prev: self.show_prev,
            show_play: self.show_play,
            show_next: self.show_next,
            show_switch: self.show_switch,
            motion: self.motion,
            ..Opts::default()
        }
    }

    /// Look `i` of [`LOOKS`] applied over the user's behaviour choices.
    pub fn with_look(&self, i: usize) -> Opts {
        let mut o = self.unstyled();
        match LOOKS.get(i).copied() {
            Some("Vinyl") => {
                o.art = ArtStyle::Vinyl;
                o.tonearm = true;
                o.title_color = Paint::Cover;
                o.progress = Progress::Ring;
                o.transition = Transition::Fade;
            }
            Some("Sleeve") => {
                o.art = ArtStyle::Sleeve;
                o.record = Record::Cover;
                o.background = Background::Tint;
                o.transition = Transition::Slide;
            }
            Some("Cassette") => {
                o.art = ArtStyle::Cassette;
                o.mono = true;
                o.uppercase = true;
                o.text_size = Size::Small;
                o.title_color = Paint::Custom("#ff9f45".into());
                o.visualizer = Visualizer::Dots;
            }
            Some("Neon") => {
                o.art = ArtStyle::Circle;
                o.glow = true;
                o.title_color = Paint::Cover;
                o.detail_color = Paint::Cover;
                o.drift = true;
                o.background = Background::Gradient;
                o.visualizer = Visualizer::Bars;
                o.buttons = ButtonStyle::Filled;
            }
            Some("Minimal") => {
                o.art = ArtStyle::Hidden;
                o.align = TextAlign::Center;
                o.overflow = Overflow::Fade;
                o.progress = Progress::Fill;
                o.karaoke = true;
                o.hover_controls = true;
            }
            Some("Poster") => {
                o.art_size = Size::Large;
                o.uppercase = true;
                o.background = Background::Blur;
                o.strength = Strength::Strong;
                o.overflow = Overflow::Scroll;
                o.progress = Progress::Wave;
                o.dim_paused = true;
            }
            _ => {}
        }
        o
    }

    /// The look the settings now match exactly.
    pub fn look(&self) -> Option<usize> {
        (0..LOOKS.len()).find(|&i| *self == self.with_look(i))
    }

    /// A random mix of styles, from `seed`.
    pub fn surprise(&self, seed: u64) -> Opts {
        let mut state = seed | 1;
        let mut roll = move |n: usize| {
            // xorshift: plenty for picking styles.
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let mut o = self.unstyled();
        // Any art but none.
        o.art = ArtStyle::at(roll(ArtStyle::ALL.len() - 1));
        o.spin = Spin::at(roll(Spin::ALL.len()));
        o.tonearm = roll(2) == 0;
        o.record = Record::at(roll(Record::ALL.len()));
        o.glow = roll(3) == 0;
        o.title_color = Paint::at(roll(Paint::labels().len()));
        o.detail_color = if roll(2) == 0 { Paint::Theme } else { Paint::Cover };
        o.karaoke = roll(4) == 0;
        o.drift = roll(3) == 0;
        o.background = Background::at(roll(Background::ALL.len()));
        o.progress = Progress::at(roll(Progress::ALL.len()));
        o.visualizer = Visualizer::at(roll(Visualizer::ALL.len()));
        o.buttons = ButtonStyle::at(roll(ButtonStyle::ALL.len()));
        o.transition = Transition::at(roll(Transition::ALL.len()));
        o.overflow = Overflow::at(roll(Overflow::ALL.len()));
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_classic_look_and_old_settings_still_read() {
        let d = Opts::default();
        assert_eq!(d.layout, MediaLayout::ArtTitleControls);
        assert_eq!(d.max_width, 200.0);
        assert!(!d.hide_idle && d.show_controls && d.placeholder_preview && !d.viz_real);
        assert!(d.fields.title && d.fields.artist && !d.fields.album);
        assert_eq!(d.overflow, Overflow::Endless);
        assert_eq!((d.art, d.progress, d.visualizer, d.backdrop()), (ArtStyle::Rounded, Progress::Auto, Visualizer::Off, Background::None));
        assert_eq!(serde_json::from_str::<Opts>("{}").unwrap(), d);

        let old: Opts = serde_json::from_str(r#"{"layout":"compact","art_backdrop":true,"max_width":280}"#).unwrap();
        assert_eq!((old.layout, old.backdrop(), old.max_width), (MediaLayout::Compact, Background::Tint, 280.0));
        let mut off = old;
        off.set_backdrop(Background::None);
        assert_eq!(off.backdrop(), Background::None);
    }

    #[test]
    fn an_unknown_value_costs_only_itself() {
        let o: Opts = serde_json::from_str(r#"{"art":"hologram","title_color":7,"uppercase":true,"max_width":300}"#).unwrap();
        assert_eq!((o.art, o.title_color, o.uppercase, o.max_width), (ArtStyle::Rounded, Paint::Theme, true, 300.0));
        assert_eq!(Opts { max_width: 50.0, ..Default::default() }.clamped_max_width(), 100.0);
        assert_eq!(Opts { max_width: f32::NAN, ..Default::default() }.clamped_max_width(), 200.0);
    }

    #[test]
    fn looks_keep_behaviour_and_never_turn_capture_on() {
        let mine = Opts { hide_idle: true, max_width: 260.0, show_next: false, ..Default::default() };
        for (i, name) in LOOKS.iter().enumerate() {
            let o = mine.with_look(i);
            assert!(o.hide_idle && o.max_width == 260.0 && !o.show_next && !o.viz_real, "{name}");
            assert_eq!(o.look(), Some(i), "{name}");
        }
        for seed in 0..200 {
            let o = mine.surprise(seed * 7919);
            assert!(!o.viz_real && o.art != ArtStyle::Hidden && o.hide_idle);
        }
        assert!(Opts { viz_real: true, ..mine }.with_look(4).viz_real, "a look leaves consent as it is");
    }

    #[test]
    fn named_colors_round_trip() {
        for i in 0..Paint::labels().len() {
            assert_eq!(Paint::at(i).index(), Some(i));
        }
        assert_eq!(Paint::Custom("#123456".into()).index(), None);
    }

    #[test]
    fn progress_follows_the_layout_and_the_art() {
        let o = Opts::default();
        assert_eq!((o.progress_shown(true), o.progress_shown(false)), (Progress::Line, Progress::None));
        let ring = Opts { progress: Progress::Ring, layout: MediaLayout::TitleControls, ..Default::default() };
        assert_eq!(ring.progress_shown(false), Progress::Line);
    }
}
