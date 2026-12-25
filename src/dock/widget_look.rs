//! Shared per-widget visual style (`Look`), presets, contrast-safe token overrides,
//! outer/inner rect sizing, and backdrop drawing.

use serde::{Deserialize, Serialize};

use crate::render::{Canvas, Rect};
use crate::theme::{self, Tokens, C};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidthMode {
    #[default]
    Auto,
    Roomy,
    Wide,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackdropStyle {
    #[default]
    None,
    Pill,
    Tile,
    Outline,
    Underline,
    GlassChip,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LookColor {
    #[default]
    Theme,
    Accent,
    Muted,
    Custom(String),
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width_mode: Option<WidthMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pad: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_before: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_after: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<BackdropStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop_color: Option<LookColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop_opacity: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop_radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop_border: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_color: Option<LookColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_color: Option<LookColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub divider_before: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub divider_after: Option<bool>,
}

pub const DEFAULT_LOOK: Look = Look {
    width_mode: None,
    custom_width: None,
    pad: None,
    margin_before: None,
    margin_after: None,
    backdrop: None,
    backdrop_color: None,
    backdrop_opacity: None,
    backdrop_radius: None,
    backdrop_border: None,
    accent: None,
    icon_color: None,
    text_color: None,
    icon_scale: None,
    divider_before: None,
    divider_after: None,
};

impl Look {
    pub fn is_default(&self) -> bool {
        self.width_mode.is_none()
            && self.custom_width.is_none()
            && self.pad.is_none()
            && self.margin_before.is_none()
            && self.margin_after.is_none()
            && self.backdrop.is_none()
            && self.backdrop_color.is_none()
            && self.backdrop_opacity.is_none()
            && self.backdrop_radius.is_none()
            && self.backdrop_border.is_none()
            && self.accent.is_none()
            && self.icon_color.is_none()
            && self.text_color.is_none()
            && self.icon_scale.is_none()
            && self.divider_before.is_none()
            && self.divider_after.is_none()
    }

    pub fn sanitized(mut self) -> Self {
        let clamp = |v: Option<f32>, lo: f32, hi: f32| v.filter(|x| x.is_finite()).map(|x| x.clamp(lo, hi));
        self.custom_width = clamp(self.custom_width, 24.0, 480.0);
        self.pad = clamp(self.pad, 0.0, 32.0);
        self.margin_before = clamp(self.margin_before, 0.0, 48.0);
        self.margin_after = clamp(self.margin_after, 0.0, 48.0);
        self.backdrop_opacity = clamp(self.backdrop_opacity, 0.0, 1.0);
        self.backdrop_radius = clamp(self.backdrop_radius, 0.0, 24.0);
        self.backdrop_border = clamp(self.backdrop_border, 0.0, 4.0);
        self.icon_scale = clamp(self.icon_scale, 0.6, 1.6);
        self.accent = self.accent.filter(|s| theme::parse_hex(s).is_some());
        let clean_color = |c: Option<LookColor>| match c {
            Some(LookColor::Custom(s)) if theme::parse_hex(&s).is_none() => None,
            Some(LookColor::Theme) => None,
            other => other,
        };
        self.backdrop_color = clean_color(self.backdrop_color);
        self.icon_color = clean_color(self.icon_color);
        self.text_color = clean_color(self.text_color);
        if self.divider_before == Some(false) {
            self.divider_before = None;
        }
        if self.divider_after == Some(false) {
            self.divider_after = None;
        }
        if self.width_mode == Some(WidthMode::Auto) {
            self.width_mode = None;
        }
        if self.backdrop == Some(BackdropStyle::None) {
            self.backdrop = None;
        }
        self
    }

    /// What the backdrop is drawn with: this look's own values, else its style's. `body_h` is
    /// the backdrop's height.
    pub fn backdrop_shape(&self, body_h: f32, t: &Tokens) -> BackdropShape {
        let plain = matches!(self.backdrop_color, None | Some(LookColor::Theme));
        let (opacity, radius, border) = match self.backdrop.unwrap_or_default() {
            BackdropStyle::None => (0.0, 0.0, 0.0),
            BackdropStyle::Pill => (if plain { t.surface2.a } else { 0.22 }, body_h * 0.5, 0.0),
            BackdropStyle::Tile => (if plain { t.surface2.a } else { 0.22 }, theme::RADIUS_MD, 0.0),
            BackdropStyle::Outline => (0.0, theme::RADIUS_MD, 1.0),
            BackdropStyle::Underline => (1.0, 1.0, 2.0),
            BackdropStyle::GlassChip => (if plain { t.surface3.a } else { 0.18 }, theme::RADIUS_MD, 1.0),
        };
        BackdropShape {
            opacity: self.backdrop_opacity.unwrap_or(opacity),
            radius: self.backdrop_radius.unwrap_or(radius),
            border: self.backdrop_border.unwrap_or(border),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackdropShape {
    pub opacity: f32,
    pub radius: f32,
    pub border: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StylePreset {
    Plain,
    SoftPill,
    AccentPill,
    Outline,
    Underline,
    GlassChip,
    Terminal,
    Neon,
}

impl StylePreset {
    pub const ALL: [StylePreset; 8] = [
        StylePreset::Plain,
        StylePreset::SoftPill,
        StylePreset::AccentPill,
        StylePreset::Outline,
        StylePreset::Underline,
        StylePreset::GlassChip,
        StylePreset::Terminal,
        StylePreset::Neon,
    ];

    pub fn labels() -> &'static [&'static str] {
        &["Plain", "Soft pill", "Accent pill", "Outline", "Underline", "Glass chip", "Terminal", "Neon"]
    }

    pub fn apply(self) -> Look {
        match self {
            StylePreset::Plain => Look::default(),
            StylePreset::SoftPill => Look {
                backdrop: Some(BackdropStyle::Pill),
                pad: Some(6.0),
                ..Default::default()
            },
            StylePreset::AccentPill => Look {
                backdrop: Some(BackdropStyle::Pill),
                backdrop_color: Some(LookColor::Accent),
                backdrop_opacity: Some(0.24),
                pad: Some(6.0),
                icon_color: Some(LookColor::Accent),
                ..Default::default()
            },
            StylePreset::Outline => Look {
                backdrop: Some(BackdropStyle::Outline),
                backdrop_border: Some(1.2),
                pad: Some(6.0),
                ..Default::default()
            },
            StylePreset::Underline => Look {
                backdrop: Some(BackdropStyle::Underline),
                backdrop_color: Some(LookColor::Accent),
                pad: Some(4.0),
                ..Default::default()
            },
            StylePreset::GlassChip => Look {
                backdrop: Some(BackdropStyle::GlassChip),
                pad: Some(6.0),
                ..Default::default()
            },
            StylePreset::Terminal => Look {
                backdrop: Some(BackdropStyle::Outline),
                backdrop_radius: Some(4.0),
                backdrop_border: Some(1.0),
                pad: Some(6.0),
                icon_color: Some(LookColor::Accent),
                text_color: Some(LookColor::Accent),
                ..Default::default()
            },
            StylePreset::Neon => Look {
                backdrop: Some(BackdropStyle::Outline),
                backdrop_color: Some(LookColor::Accent),
                backdrop_border: Some(1.5),
                backdrop_opacity: Some(0.18),
                pad: Some(6.0),
                icon_color: Some(LookColor::Accent),
                ..Default::default()
            },
        }
    }

    pub fn matching(look: &Look) -> Option<usize> {
        let norm = look.clone().sanitized();
        Self::ALL.iter().position(|p| p.apply().sanitized() == norm)
    }
}

pub fn effective_icon(base_icon: f32, look: &Look) -> f32 {
    match look.icon_scale {
        Some(s) if s.is_finite() => (base_icon * s.clamp(0.6, 1.6)).round(),
        _ => base_icon,
    }
}

/// The picked color; None for the theme's own, or one that could not be read on the dock.
fn resolve_color(c: &LookColor, base: &Tokens, min_contrast: f32) -> Option<C> {
    let picked = match c {
        LookColor::Theme => return None,
        LookColor::Accent => base.accent,
        LookColor::Muted => base.text2,
        LookColor::Custom(hex) => theme::parse_hex(hex)?,
    };
    (theme::contrast(picked, base.surface_solid) >= min_contrast).then_some(picked)
}

pub fn effective_tokens(base: &Tokens, look: &Look) -> Tokens {
    if look.is_default() {
        return *base;
    }
    let mut t = *base;
    if let Some(hex) = &look.accent {
        if let Some(c) = theme::parse_hex(hex) {
            if theme::contrast(c, base.surface_solid) >= 2.5 {
                t.accent = c;
                t.accent_strong = c;
                t.accent_soft = c.a(0.16);
            }
        }
    }
    t.icon_ink = look.icon_color.as_ref().and_then(|c| resolve_color(c, &t, 2.5));
    if let Some((picked, c)) = look.text_color.as_ref().and_then(|p| Some((p, resolve_color(p, &t, 3.0)?))) {
        // Icons keep the theme's shades: they have a color of their own.
        t.icon_base = Some([t.text, t.text2, t.text3]);
        t.text = c;
        // "Muted" is already the second shade.
        if *picked != LookColor::Muted {
            t.text2 = c.a(0.72);
            t.text3 = c.a(0.48);
        }
    }
    t
}

/// Computes `(outer_w, margin_before, margin_after)` from natural widget width `nat_w`.
pub fn measure_outer(nat_w: f32, bar_h: f32, look: &Look) -> (f32, f32, f32) {
    if look.is_default() || nat_w <= 0.0 {
        return (nat_w, 0.0, 0.0);
    }
    let pad = look.pad.unwrap_or(0.0).clamp(0.0, 32.0);
    let mb = look.margin_before.unwrap_or(0.0).clamp(0.0, 48.0);
    let ma = look.margin_after.unwrap_or(0.0).clamp(0.0, 48.0);
    let min_w = match look.width_mode.unwrap_or(WidthMode::Auto) {
        WidthMode::Auto => 0.0,
        WidthMode::Roomy => (nat_w + 16.0).max(bar_h * 1.2),
        WidthMode::Wide => (nat_w + 36.0).max(bar_h * 2.0),
        WidthMode::Custom => look.custom_width.unwrap_or(nat_w).clamp(24.0, 480.0),
    };
    let body_w = (nat_w + 2.0 * pad).max(min_w);
    (body_w + mb + ma, mb, ma)
}

/// Computes the centered inner content rect inside `slot_rect` for drawing & widget interaction.
pub fn inner_rect(slot_rect: Rect, nat_w: f32, look: &Look) -> Rect {
    if look.is_default() || slot_rect.w <= 0.0 {
        return slot_rect;
    }
    let mb = look.margin_before.unwrap_or(0.0).clamp(0.0, 48.0);
    let ma = look.margin_after.unwrap_or(0.0).clamp(0.0, 48.0);
    let body_x = slot_rect.x + mb;
    let body_w = (slot_rect.w - mb - ma).max(0.0);
    let inner_w = nat_w.min(body_w);
    Rect::new(body_x + (body_w - inner_w) * 0.5, slot_rect.y, inner_w, slot_rect.h)
}

/// Draws the per-widget backdrop and optional dividers inside `slot_rect` (before hover & widget draw).
pub fn draw_backdrop(cv: &mut Canvas, slot_rect: Rect, look: &Look, t: &Tokens) {
    if look.is_default() || slot_rect.w <= 0.0 {
        return;
    }
    let mb = look.margin_before.unwrap_or(0.0).clamp(0.0, 48.0);
    let ma = look.margin_after.unwrap_or(0.0).clamp(0.0, 48.0);
    let body = Rect::new(slot_rect.x + mb, slot_rect.y + 4.0, (slot_rect.w - mb - ma).max(0.0), (slot_rect.h - 8.0).max(4.0));
    if body.w > 0.0 {
        let style = look.backdrop.unwrap_or(BackdropStyle::None);
        let base_c = match look.backdrop_color.as_ref().unwrap_or(&LookColor::Theme) {
            LookColor::Theme => t.surface2,
            LookColor::Accent => t.accent,
            LookColor::Muted => t.text2,
            LookColor::Custom(hex) => theme::parse_hex(hex).unwrap_or(t.surface2),
        };
        let is_theme = matches!(look.backdrop_color.as_ref().unwrap_or(&LookColor::Theme), LookColor::Theme);
        let shape = look.backdrop_shape(body.h, t);
        let rad = shape.radius.min(body.h * 0.5);
        let line_c = if is_theme { t.line_strong } else { base_c };
        let fill = C { a: shape.opacity, ..if style == BackdropStyle::GlassChip && is_theme { t.surface3 } else { base_c } };
        let stroke = |cv: &mut Canvas, c: C| {
            if shape.border > 0.0 {
                cv.stroke_rrect(body.inset(0.5, 0.5), rad, c, shape.border);
            }
        };
        match style {
            BackdropStyle::None => {}
            BackdropStyle::Pill | BackdropStyle::Tile | BackdropStyle::Outline => {
                if shape.opacity > 0.0 {
                    cv.fill_rrect(body, rad, fill);
                }
                stroke(cv, line_c);
            }
            BackdropStyle::Underline => {
                let c = C { a: shape.opacity, ..if is_theme { t.accent } else { base_c } };
                let h = shape.border;
                cv.fill_rrect(Rect::new(body.x + 6.0, body.bottom() - h, (body.w - 12.0).max(2.0), h), h * 0.5, c);
            }
            BackdropStyle::GlassChip => {
                cv.fill_rrect(body, rad, fill);
                stroke(cv, t.line_strong);
            }
        }
    }

    if look.divider_before == Some(true) {
        let div = Rect::new(slot_rect.x + (mb * 0.5).max(1.0), slot_rect.y + 8.0, 1.0, (slot_rect.h - 16.0).max(4.0));
        cv.fill_rect(div, t.line_strong);
    }
    if look.divider_after == Some(true) {
        let div = Rect::new(slot_rect.right() - (ma * 0.5).max(1.0) - 1.0, slot_rect.y + 8.0, 1.0, (slot_rect.h - 16.0).max(4.0));
        cv.fill_rect(div, t.line_strong);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_look_is_noop() {
        let look = Look::default();
        assert!(look.is_default());
        assert_eq!(measure_outer(44.0, 52.0, &look), (44.0, 0.0, 0.0));
        let base = theme::DARK;
        let eff = effective_tokens(&base, &look);
        assert_eq!(eff.text, base.text);
        assert_eq!(eff.accent, base.accent);
        assert_eq!(effective_icon(24.0, &look), 24.0);
    }

    #[test]
    fn sanitize_clamps_and_drops_invalid_hex() {
        let look = Look {
            custom_width: Some(9999.0),
            pad: Some(-5.0),
            margin_before: Some(100.0),
            icon_scale: Some(5.0),
            accent: Some("not-a-color".into()),
            divider_before: Some(false),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(look.custom_width, Some(480.0));
        assert_eq!(look.pad, Some(0.0));
        assert_eq!(look.margin_before, Some(48.0));
        assert_eq!(look.icon_scale, Some(1.6));
        assert_eq!(look.accent, None);
        assert_eq!(look.divider_before, None);
    }

    #[test]
    fn presets_round_trip() {
        for (i, p) in StylePreset::ALL.iter().enumerate() {
            let look = p.apply();
            assert_eq!(StylePreset::matching(&look), Some(i), "preset {p:?}");
        }
    }

    #[test]
    fn icon_and_text_colors_are_separate() {
        let base = theme::DARK;
        let (pink, green) = (C::rgb(0xff40ff), C::rgb(0x40ff40));
        let custom = |s: &str| Some(LookColor::Custom(s.into()));
        let t = effective_tokens(&base, &Look { icon_color: custom("#ff40ff"), ..Default::default() });
        assert_eq!((t.icon(), t.icon2(), t.icon_off(), t.text, t.text2), (pink, pink, base.text3, base.text, base.text2));
        let t = effective_tokens(&base, &Look { text_color: custom("#40ff40"), ..Default::default() });
        assert_eq!((t.icon(), t.icon2(), t.icon3(), t.text, t.text2), (base.text, base.text2, base.text3, green, green.a(0.72)));
        let t = effective_tokens(&base, &Look { icon_color: custom("#ff40ff"), text_color: custom("#40ff40"), ..Default::default() });
        assert_eq!((t.icon(), t.text), (pink, green));
        // Unstyled widgets draw icons in the text's shades.
        assert_eq!((base.icon(), base.icon2(), base.icon3()), (base.text, base.text2, base.text3));
    }

    #[test]
    fn choosing_the_theme_colors_is_still_plain() {
        let look = Look { icon_color: Some(LookColor::Theme), text_color: Some(LookColor::Theme), ..Default::default() };
        assert_eq!(StylePreset::matching(&look), Some(0));
        assert!(look.sanitized().is_default());
    }

    #[test]
    fn contrast_fallback_protects_unreadable_text() {
        let base = theme::DARK; // dark surface_solid ~ #1c1d22
        let look = Look {
            text_color: Some(LookColor::Custom("#1c1d22".into())),
            ..Default::default()
        };
        let eff = effective_tokens(&base, &look);
        assert_eq!(eff.text, base.text);
    }

    #[test]
    fn inner_rect_centers_inside_outer_with_margins() {
        let look = Look {
            width_mode: Some(WidthMode::Custom),
            custom_width: Some(80.0),
            margin_before: Some(10.0),
            margin_after: Some(6.0),
            ..Default::default()
        };
        let (outer_w, mb, ma) = measure_outer(40.0, 52.0, &look);
        assert_eq!((outer_w, mb, ma), (96.0, 10.0, 6.0));
        let slot = Rect::new(100.0, 0.0, outer_w, 52.0);
        let inner = inner_rect(slot, 40.0, &look);
        assert_eq!(inner, Rect::new(130.0, 0.0, 40.0, 52.0));
    }
}
