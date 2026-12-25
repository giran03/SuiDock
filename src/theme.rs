//! Sui-family tokens (see the Suivelle page "Default design system: Sui-family theme"),
//! ported verbatim to native colors, plus the glass parameters for each dock style.

use crate::config::{Style, ThemeMode};

/// Straight (non-premultiplied) RGBA, 0..1.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct C {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl C {
    pub const fn rgb(hex: u32) -> C {
        C {
            r: ((hex >> 16) & 0xff) as f32 / 255.0,
            g: ((hex >> 8) & 0xff) as f32 / 255.0,
            b: (hex & 0xff) as f32 / 255.0,
            a: 1.0,
        }
    }
    pub const fn rgba(hex: u32, a: f32) -> C {
        let c = C::rgb(hex);
        C { a, ..c }
    }
    pub fn a(self, a: f32) -> C {
        C { a: self.a * a, ..self }
    }
    pub fn lerp(self, o: C, t: f32) -> C {
        let l = |a: f32, b: f32| a + (b - a) * t;
        C { r: l(self.r, o.r), g: l(self.g, o.g), b: l(self.b, o.b), a: l(self.a, o.a) }
    }
    pub fn luminance(self) -> f32 {
        let lin = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }
}

pub fn parse_hex(s: &str) -> Option<C> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(h, 16).ok().map(C::rgb)
}

pub fn contrast(a: C, b: C) -> f32 {
    let (la, lb) = (a.luminance() + 0.05, b.luminance() + 0.05);
    la.max(lb) / la.min(lb)
}

#[derive(Clone, Copy, Debug)]
pub struct Tokens {
    pub dark: bool,
    #[allow(dead_code)]
    pub bg: C,
    #[allow(dead_code)]
    pub surface: C,
    pub surface2: C,
    pub surface3: C,
    pub surface_solid: C,
    pub line: C,
    pub line_strong: C,
    pub text: C,
    pub text2: C,
    pub text3: C,
    pub accent: C,
    pub accent_strong: C,
    pub accent_soft: C,
    pub on_accent: C,
    pub danger: C,
    pub ok: C,
    pub warn: C,
    /// The color picked for a widget's icons (*Customize → Style*); None follows the text.
    pub icon_ink: Option<C>,
    /// The plain, second and third shades for icons when only the text was recolored.
    pub icon_base: Option<[C; 3]>,
}

impl Tokens {
    fn icon_shades(&self) -> [C; 3] {
        self.icon_base.unwrap_or([self.text, self.text2, self.text3])
    }
    /// The main color of an icon.
    pub fn icon(&self) -> C {
        self.icon_or(self.icon_shades()[0])
    }
    /// An icon drawn quieter than the text beside it.
    pub fn icon2(&self) -> C {
        self.icon_or(self.icon_shades()[1])
    }
    /// The quietest icon, when the shade does not stand for a state.
    pub fn icon3(&self) -> C {
        self.icon_or(self.icon_shades()[2])
    }
    /// An icon for something switched off or missing: stays grey whatever color is picked.
    pub fn icon_off(&self) -> C {
        self.icon_shades()[2]
    }
    /// The picked icon color, else `plain`.
    pub fn icon_or(&self, plain: C) -> C {
        self.icon_ink.unwrap_or(plain)
    }
}

pub const DARK: Tokens = Tokens {
    dark: true,
    bg: C::rgb(0x131417),
    surface: C::rgba(0xffffff, 0.05),
    surface2: C::rgba(0xffffff, 0.07),
    surface3: C::rgba(0xffffff, 0.10),
    surface_solid: C::rgb(0x1c1d22),
    line: C::rgba(0xffffff, 0.07),
    line_strong: C::rgba(0xffffff, 0.14),
    text: C::rgb(0xffffff),
    text2: C::rgba(0xffffff, 0.62),
    text3: C::rgba(0xffffff, 0.40),
    accent: C::rgb(0x3ba7ff),
    accent_strong: C::rgb(0x62b9ff),
    accent_soft: C::rgba(0x3ba7ff, 0.16),
    on_accent: C::rgb(0x06121d),
    danger: C::rgb(0xff453a),
    ok: C::rgb(0x30d158),
    warn: C::rgb(0xffb340),
    icon_ink: None,
    icon_base: None,
};

pub const LIGHT: Tokens = Tokens {
    dark: false,
    bg: C::rgb(0xeef0f4),
    surface: C::rgba(0xffffff, 0.85),
    surface2: C::rgba(0x0f141e, 0.05),
    surface3: C::rgba(0x0f141e, 0.09),
    surface_solid: C::rgb(0xffffff),
    line: C::rgba(0x0f141e, 0.08),
    line_strong: C::rgba(0x0f141e, 0.16),
    text: C::rgb(0x14161a),
    text2: C::rgba(0x14161a, 0.64),
    text3: C::rgba(0x14161a, 0.56),
    accent: C::rgb(0x1b8ff0),
    accent_strong: C::rgb(0x0a7bdc),
    accent_soft: C::rgba(0x1b8ff0, 0.14),
    on_accent: C::rgb(0xffffff),
    danger: C::rgb(0xe5362b),
    ok: C::rgb(0x1f9d46),
    warn: C::rgb(0xb45309),
    icon_ink: None,
    icon_base: None,
};

pub const RADIUS: f32 = 14.0;
pub const RADIUS_MD: f32 = 10.0;
pub const RADIUS_SM: f32 = 9.0;
#[allow(dead_code)]
pub const FAST_MS: f32 = 140.0;
#[allow(dead_code)]
pub const MED_MS: f32 = 260.0;

/// Glass optics for one style; mirrors the shader constants.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glass {
    pub solid: bool,
    pub ior: f32,
    pub dispersion: f32,
    pub frost: f32,
    pub tint: C,
    pub tint2: Option<C>,
    pub tint3: Option<C>,
    pub tint4: Option<C>,
    pub grad_angle: f32,
    pub grad_anim: bool,
    pub grad_speed: f32,
    pub grad_scale: [f32; 2],
    pub rim: f32,
    pub saturation: f32,
    pub thickness: f32,
    pub bezel: f32,
    pub shadow: f32,
    pub smooth_k: f32,
    pub reflection: f32,
    pub grain: f32,
    /// Separate capsules per zone (true) or one continuous bar.
    pub capsules: bool,
}

pub fn glass(style: Style, dark: bool) -> Glass {
    let base = Glass {
        solid: false,
        ior: 1.5,
        dispersion: 0.02,
        frost: 2.0,
        tint: if dark { C::rgba(0x101114, 0.12) } else { C::rgba(0xffffff, 0.10) },
        tint2: None,
        tint3: None,
        tint4: None,
        grad_angle: 0.0,
        grad_anim: false,
        grad_speed: 1.0,
        grad_scale: [1.8, 1.0],
        rim: 0.7,
        saturation: 1.4,
        thickness: 24.0,
        bezel: 18.0,
        shadow: 0.22,
        smooth_k: 8.0,
        reflection: 1.0,
        grain: 0.0,
        capsules: true,
    };
    match style {
        Style::LiquidGlass => base,
        Style::Midnight => Glass { solid: true, tint: C::rgb(0x0d0e12), rim: 0.0, capsules: true, ..base },
        Style::Black => Glass { solid: true, tint: C::rgb(0x000000), rim: 0.0, capsules: false, shadow: 0.0, ..base },
        Style::White => Glass { solid: true, tint: C::rgb(0xf6f7f9), rim: 0.2, capsules: false, shadow: 0.12, ..base },
    }
}

/// Resolves `Glass` optics for `style` with any user `GlassOverrides` applied.
pub fn resolve_glass(style: Style, dark: bool, accent: Option<C>, o: &crate::config::GlassOverrides) -> Glass {
    apply_glass_overrides(glass(style, dark), o, accent)
}

/// Applies `GlassOverrides` on top of an already-resolved `Glass` value.
pub fn apply_glass_overrides(mut g: Glass, o: &crate::config::GlassOverrides, accent: Option<C>) -> Glass {
    if let Some(v) = o.frost { g.frost = v; }
    if let Some(v) = o.ior { g.ior = v; }
    if let Some(v) = o.dispersion { g.dispersion = v; }
    if let Some(v) = o.thickness { g.thickness = v; }
    if let Some(v) = o.bezel { g.bezel = v; }
    if let Some(v) = o.rim { g.rim = v; }
    if let Some(v) = o.saturation { g.saturation = v; }
    if let Some(v) = o.shadow { g.shadow = v; }
    if let Some(v) = o.smooth_k { g.smooth_k = v; }
    if let Some(v) = o.capsules { g.capsules = v; }
    if let Some(v) = o.reflection { g.reflection = v; }
    if let Some(v) = o.grain { g.grain = v; }
    let pick_rgb = |tc: &str| -> Option<C> {
        match tc {
            "dark" => Some(C::rgb(0x101114)),
            "light" => Some(C::rgb(0xffffff)),
            "accent" => Some(accent.unwrap_or(DARK.accent)),
            hex => parse_hex(hex),
        }
    };
    if let Some(ref tc) = o.tint_color {
        if let Some(rgb) = pick_rgb(tc) {
            g.tint = C { r: rgb.r, g: rgb.g, b: rgb.b, a: g.tint.a };
        }
    }
    if let Some(ref tc2) = o.tint_color2 {
        g.tint2 = pick_rgb(tc2);
    }
    if let Some(ref tc3) = o.tint_color3 {
        g.tint3 = pick_rgb(tc3);
    }
    if let Some(ref tc4) = o.tint_color4 {
        g.tint4 = pick_rgb(tc4);
    }
    if let Some(ang) = o.tint_gradient_angle {
        g.grad_angle = ang;
    }
    // Only what `o` sets: a popup's own overrides must not switch off the dock's gradient.
    g.grad_anim |= o.gradient_animated;
    g.grad_speed = o.gradient_speed.unwrap_or(g.grad_speed);
    g.grad_scale = [o.gradient_scale_x.unwrap_or(g.grad_scale[0]), o.gradient_scale_y.unwrap_or(g.grad_scale[1])];
    if let Some(a) = o.tint_opacity {
        g.tint.a = a;
    }
    g
}

/// Curated color & animated mesh-gradient presets (inspired by TakoGrabber's Neat palettes).
pub struct GradientPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub colors: [&'static str; 4],
    pub angle: f32,
    pub speed: f32,
    pub animated: bool,
    pub opacity: f32,
}

pub const GRADIENT_PRESETS: &[GradientPreset] = &[
    GradientPreset { id: "default", name: "Default", colors: ["", "", "", ""], angle: 0.0, speed: 1.0, animated: false, opacity: 0.12 },
    GradientPreset { id: "oil-slick", name: "Oil Slick", colors: ["#d6d4d1", "#c6a8f0", "#ffc3da", "#fff700"], angle: 25.0, speed: 1.1, animated: true, opacity: 0.34 },
    GradientPreset { id: "cosmic-vortex", name: "Cosmic", colors: ["#0f0635", "#ff00ea", "#00efff", "#8b6ae6"], angle: 35.0, speed: 1.6, animated: true, opacity: 0.36 },
    GradientPreset { id: "bubble-gum", name: "Bubble Gum", colors: ["#ff5772", "#00b7ff", "#ffc600", "#8b6ae6"], angle: 20.0, speed: 1.3, animated: true, opacity: 0.34 },
    GradientPreset { id: "aurora", name: "Aurora", colors: ["#03120f", "#00e5a0", "#2b7bff", "#8b5cf6"], angle: 15.0, speed: 1.0, animated: true, opacity: 0.34 },
    GradientPreset { id: "ember", name: "Ember", colors: ["#140403", "#ff3d00", "#ffb300", "#b3123a"], angle: 15.0, speed: 1.1, animated: true, opacity: 0.34 },
    GradientPreset { id: "dark-mode", name: "Dark Mode", colors: ["#000000", "#001129", "#0f0025", "#14080a"], angle: 0.0, speed: 0.9, animated: true, opacity: 0.42 },
    GradientPreset { id: "ocean", name: "Ocean", colors: ["#0ea5e9", "#6366f1", "", ""], angle: 0.0, speed: 1.0, animated: false, opacity: 0.28 },
    GradientPreset { id: "sunset", name: "Sunset", colors: ["#f97316", "#ec4899", "", ""], angle: 0.0, speed: 1.0, animated: false, opacity: 0.28 },
    GradientPreset { id: "berry", name: "Berry", colors: ["#8b5cf6", "#ec4899", "", ""], angle: 0.0, speed: 1.0, animated: false, opacity: 0.28 },
];

/// Applies dock-only text contrast & custom text color overrides without altering
/// glass polarity or the Customization window's theme.
pub fn apply_dock_text(tokens: &mut Tokens, contrast: crate::config::AdaptiveContrast, text_color: &str) {
    let custom = match text_color {
        "" => None,
        "accent" => Some(tokens.accent),
        hex => parse_hex(hex),
    };
    if let Some(c) = custom {
        tokens.text = c;
        tokens.text2 = c.a(0.72);
        tokens.text3 = c.a(0.48);
        return;
    }
    match contrast {
        crate::config::AdaptiveContrast::Auto => {}
        crate::config::AdaptiveContrast::Light => {
            tokens.text = DARK.text;
            tokens.text2 = DARK.text2;
            tokens.text3 = DARK.text3;
        }
        crate::config::AdaptiveContrast::Dark => {
            tokens.text = LIGHT.text;
            tokens.text2 = LIGHT.text2;
            tokens.text3 = LIGHT.text3;
        }
    }
}

/// Resolves the content tokens: theme mode, accent override and, for glass styles, what is
/// actually behind the glass (dark text on a bright wallpaper and the other way round).
pub fn resolve(style: Style, mode: ThemeMode, system_dark: bool, accent: Option<C>, backdrop_lum: Option<f32>) -> Tokens {
    resolve_with_contrast(style, mode, system_dark, accent, backdrop_lum, crate::config::AdaptiveContrast::Auto)
}

pub fn resolve_with_contrast(
    style: Style,
    mode: ThemeMode,
    system_dark: bool,
    accent: Option<C>,
    backdrop_lum: Option<f32>,
    contrast_mode: crate::config::AdaptiveContrast,
) -> Tokens {
    let dark = match style {
        Style::Black | Style::Midnight => true,
        Style::White => false,
        Style::LiquidGlass => match contrast_mode {
            crate::config::AdaptiveContrast::Dark => true,
            crate::config::AdaptiveContrast::Light => false,
            crate::config::AdaptiveContrast::Auto => match backdrop_lum {
                Some(l) => l < 0.45,
                None => match mode {
                    ThemeMode::Dark => true,
                    ThemeMode::Light => false,
                    ThemeMode::System => system_dark,
                },
            },
        },
    };
    content(dark, accent)
}

/// The dark or light tokens with the picked accent.
pub fn content(dark: bool, accent: Option<C>) -> Tokens {
    let mut t = if dark { DARK } else { LIGHT };
    if let Some(a) = accent {
        t.accent = a;
        t.accent_strong = a.lerp(if dark { C::rgb(0xffffff) } else { C::rgb(0x000000) }, 0.15);
        t.accent_soft = a.a(if dark { 0.16 } else { 0.14 });
        t.on_accent = if contrast(C::rgb(0xffffff), a) >= 4.5 { C::rgb(0xffffff) } else { C::rgb(0x06121d) };
    }
    t
}

/// Adaptive-contrast switch with hysteresis so the dock does not flicker on mid-grey walls.
pub fn backdrop_is_dark(lum: f32, was_dark: bool) -> bool {
    if was_dark { lum < 0.55 } else { lum < 0.45 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_meet_contrast() {
        for t in [DARK, LIGHT] {
            let bg = t.surface_solid;
            assert!(contrast(t.text, bg) >= 4.5);
            assert!(contrast(t.on_accent, t.accent) >= 4.5 || !t.dark);
        }
    }

    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex("#3ba7ff"), Some(C::rgb(0x3ba7ff)));
        assert_eq!(parse_hex("3ba7ff"), None);
        assert_eq!(parse_hex("#zzzzzz"), None);
    }

    #[test]
    fn hysteresis() {
        assert!(backdrop_is_dark(0.5, true));
        assert!(!backdrop_is_dark(0.5, false));
    }

    #[test]
    fn bright_wallpaper_gets_dark_text() {
        let t = resolve(Style::LiquidGlass, ThemeMode::Dark, true, None, Some(0.8));
        assert!(!t.dark);
    }

    #[test]
    fn resolve_glass_inherits_and_overrides() {
        let base = glass(Style::LiquidGlass, true);
        let o = crate::config::GlassOverrides {
            frost: Some(4.2),
            tint_color: Some("accent".into()),
            tint_color2: Some("#ff00aa".into()),
            tint_gradient_angle: Some(45.0),
            tint_opacity: Some(0.4),
            capsules: Some(false),
            ..Default::default()
        };
        let g = resolve_glass(Style::LiquidGlass, true, Some(C::rgb(0x112233)), &o);
        assert_eq!(g.frost, 4.2);
        assert_eq!(g.ior, base.ior);
        assert!(!g.capsules);
        assert!((g.tint.a - 0.4).abs() < 1e-5);
        assert!((g.tint.r - C::rgb(0x112233).r).abs() < 1e-5);
        assert!(g.tint2.is_some());
        assert_eq!(g.grad_angle, 45.0);
    }

    #[test]
    fn dock_text_contrast_only_affects_text_colors() {
        let mut t = resolve(Style::LiquidGlass, ThemeMode::Dark, true, None, Some(0.8));
        assert!(!t.dark);
        apply_dock_text(&mut t, crate::config::AdaptiveContrast::Light, "");
        assert!(!t.dark);
        assert_eq!(t.text, DARK.text);

        apply_dock_text(&mut t, crate::config::AdaptiveContrast::Auto, "#112233");
        assert!((t.text.r - C::rgb(0x112233).r).abs() < 1e-5);
        assert!(!t.dark);
    }
}
