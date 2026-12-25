//! Light or dark text for each widget, picked from the finished glass behind it (wallpaper,
//! live windows, tint and gradient together) instead of one choice for the whole dock.

use super::widget_look::{self, BackdropStyle, Look, LookColor};
use crate::config::{AdaptiveContrast, Config, Style};
use crate::render::canvas::TextShadow;
use crate::render::Rect;
use crate::theme::{self, Tokens, C};

/// Light text turns dark above the first luminance and light again below the second: white
/// has a contrast of about 2.6 at the first. Without a past the middle decides.
const TO_DARK: f32 = 0.36;
const TO_LIGHT: f32 = 0.26;
const FIRST: f32 = 0.31;
/// The contrast wanted for the quieter shades, and how strong they may get for it.
const SECOND: (f32, f32) = (4.0, 0.92);
const THIRD: (f32, f32) = (3.0, 0.78);
/// A shadow closer than this to the text does not set it apart.
const SHADOW_APART: f32 = 3.0;

/// Whether the dock picks its text by itself: Auto, over real glass.
pub fn automatic(cfg: &Config, solid: bool) -> bool {
    !solid && cfg.style == Style::LiquidGlass && cfg.adaptive_contrast == AdaptiveContrast::Auto && cfg.dock_text_color.is_empty()
}

/// Both sets of colors to pick from.
#[derive(Clone, Copy)]
pub struct Palette {
    pub on_dark: Tokens,
    pub on_bright: Tokens,
}

/// One widget's choice. `mix` runs from 0 (dark text) to 1 (light text).
#[derive(Clone, Copy, Debug, Default)]
pub struct Ink(Option<Seen>);

#[derive(Clone, Copy, Debug)]
struct Seen {
    light: bool,
    mix: f32,
    lum: f32,
}

impl Ink {
    /// Moves towards what suits a background of luminance `lum` (None: not known now).
    /// True while still changing.
    pub fn step(&mut self, lum: Option<f32>, dt: f32, motion: bool) -> bool {
        let Some(lum) = lum.or(self.0.map(|s| s.lum)) else { return false };
        let Some(s) = self.0.as_mut() else {
            let light = lum < FIRST;
            self.0 = Some(Seen { light, mix: if light { 1.0 } else { 0.0 }, lum });
            return false;
        };
        s.light = lum < if s.light { TO_DARK } else { TO_LIGHT };
        let want = if s.light { 1.0 } else { 0.0 };
        let k = if motion { 1.0 - (-14.0 * dt).exp() } else { 1.0 };
        let mut moving = false;
        for (v, to) in [(&mut s.mix, want), (&mut s.lum, lum)] {
            *v += (to - *v) * k;
            if (to - *v).abs() < 0.01 {
                *v = to;
            } else {
                moving = true;
            }
        }
        moving
    }

    /// The widget's own tokens; the dock's while nothing is known.
    pub fn tokens(&self, base: &Tokens, palette: Option<&Palette>) -> Tokens {
        let (Some(s), Some(p)) = (self.0, palette) else { return *base };
        let mut t = mixed(&p.on_bright, &p.on_dark, s.mix);
        t.text2 = strengthened(t.text2, s.lum, SECOND);
        t.text3 = strengthened(t.text3, s.lum, THIRD);
        t
    }
}

fn mixed(a: &Tokens, b: &Tokens, k: f32) -> Tokens {
    let near = if k > 0.5 { *b } else { *a };
    if k <= 0.0 || k >= 1.0 {
        return near;
    }
    Tokens {
        surface2: a.surface2.lerp(b.surface2, k),
        surface3: a.surface3.lerp(b.surface3, k),
        line: a.line.lerp(b.line, k),
        line_strong: a.line_strong.lerp(b.line_strong, k),
        text: a.text.lerp(b.text, k),
        text2: a.text2.lerp(b.text2, k),
        text3: a.text3.lerp(b.text3, k),
        ..near
    }
}

/// `c` with just enough opacity to reach the wanted contrast over a background of luminance
/// `lum`, up to a limit. Never weaker than it was.
fn strengthened(c: C, lum: f32, (contrast, limit): (f32, f32)) -> C {
    let lum = lum.clamp(0.0, 1.0);
    let g = if lum <= 0.0031308 { lum * 12.92 } else { 1.055 * lum.powf(1.0 / 2.4) - 0.055 };
    let behind = C { r: g, g, b: g, a: 1.0 };
    let solid = C { a: 1.0, ..c };
    let mut a = c.a;
    while a < limit && theme::contrast(behind.lerp(solid, a), behind) < contrast {
        a = (a + 0.02).min(limit);
    }
    C { a, ..c }
}

/// `look` on top of the widget's own tokens. Colors picked by hand are judged against the
/// dock's theme as before, whichever text this widget has just now.
pub fn styled(own: &Tokens, base: &Tokens, look: &Look) -> Tokens {
    let judged = Tokens { surface_solid: base.surface_solid, ..*own };
    Tokens { surface_solid: own.surface_solid, ..widget_look::effective_tokens(&judged, look) }
}

/// The dock's shadow for text of color `text`: an even edge around it, and in the opposite
/// shade when the chosen color would blend in with the text.
pub fn shadow(chosen: TextShadow, text: C) -> TextShadow {
    let solid = C { a: 1.0, ..chosen.color };
    let color = if theme::contrast(solid, C { a: 1.0, ..text }) >= SHADOW_APART {
        solid
    } else if text.luminance() > 0.2 {
        theme::LIGHT.text
    } else {
        theme::DARK.text
    };
    TextShadow { color: C { a: chosen.color.a, ..color }, edge: true, ..chosen }
}

/// The luminance behind a widget: the glass under `r`, with the colored backdrop of its look.
pub fn behind(columns: &[f32], r: Rect, scale: f32, look: &Look, accent: C) -> Option<f32> {
    let step = crate::render::GLASS_COLUMN as f32;
    let from = ((r.x * scale / step).floor().max(0.0) as usize).min(columns.len());
    let to = ((r.right() * scale / step).ceil().max(0.0) as usize).min(columns.len());
    let (mut sum, mut n) = (0.0, 0u32);
    for l in columns.get(from..to)?.iter().filter(|l| l.is_finite()) {
        sum += l;
        n += 1;
    }
    let lum = (n > 0).then(|| sum / n as f32)?;
    let fill = match (look.backdrop.unwrap_or_default(), look.backdrop_color.as_ref()) {
        (BackdropStyle::None | BackdropStyle::Underline, _) => None,
        (_, Some(LookColor::Accent)) => Some(accent),
        (_, Some(LookColor::Custom(hex))) => theme::parse_hex(hex),
        _ => None,
    };
    let Some(fill) = fill else { return Some(lum) };
    // Only the opacity is needed, which does not depend on the height or, with a color, the theme.
    let a = look.backdrop_shape(1.0, &theme::DARK).opacity.clamp(0.0, 1.0);
    Some(lum + (fill.luminance() - lum) * a)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: Palette = Palette { on_dark: theme::DARK, on_bright: theme::LIGHT };

    fn ink(lum: f32) -> Ink {
        let mut i = Ink::default();
        assert!(!i.step(Some(lum), 0.016, true), "the first choice does not fade");
        i
    }

    #[test]
    fn each_background_gets_the_text_that_reads() {
        assert_eq!(ink(0.65).tokens(&theme::DARK, Some(&BOTH)).text, theme::LIGHT.text);
        assert_eq!(ink(0.05).tokens(&theme::LIGHT, Some(&BOTH)).text, theme::DARK.text);
        // Nothing known, or not automatic: the dock's own.
        assert_eq!(Ink::default().tokens(&theme::DARK, Some(&BOTH)).text, theme::DARK.text);
        assert_eq!(ink(0.65).tokens(&theme::DARK, None).text, theme::DARK.text);
    }

    #[test]
    fn small_changes_do_not_flip_the_text() {
        let mut i = ink(0.30);
        i.step(Some(0.34), 1.0, false);
        assert_eq!(i.tokens(&theme::DARK, Some(&BOTH)).text, theme::DARK.text);
        i.step(Some(0.40), 1.0, false);
        assert_eq!(i.tokens(&theme::DARK, Some(&BOTH)).text, theme::LIGHT.text);
        i.step(Some(0.30), 1.0, false);
        assert_eq!(i.tokens(&theme::DARK, Some(&BOTH)).text, theme::LIGHT.text);
    }

    #[test]
    fn a_clear_change_fades_and_settles() {
        let mut i = ink(0.05);
        assert!(i.step(Some(0.9), 0.016, true));
        let steps = (0..200).take_while(|_| i.step(Some(0.9), 0.016, true)).count();
        assert!(steps < 60, "{steps}");
        assert_eq!(i.tokens(&theme::DARK, Some(&BOTH)).text, theme::LIGHT.text);
        assert!(!i.step(None, 0.016, true), "an unknown background keeps the choice");
    }

    #[test]
    fn faint_shades_are_raised_only_where_they_need_it() {
        // A dark background keeps the theme's quiet shades.
        assert_eq!(ink(0.02).tokens(&theme::DARK, Some(&BOTH)).text3, theme::DARK.text3);
        for l in 0..=100 {
            let t = ink(l as f32 / 100.0).tokens(&theme::DARK, Some(&BOTH));
            assert!(t.text3.a < t.text2.a && t.text2.a < 1.0, "the order stays at {l}");
            let behind = theme::contrast(strengthened(t.text3, l as f32 / 100.0, THIRD), t.text3);
            assert!(behind < 1.01, "already strong enough at {l}");
        }
        assert!(ink(0.28).tokens(&theme::DARK, Some(&BOTH)).text3.a > 0.7);
    }

    #[test]
    fn the_shadow_is_never_the_text_color() {
        let chosen = TextShadow { color: C::rgba(0x1e293b, 0.5), offset_x: 0.0, offset_y: 1.0, softness: 1.0, icons: true, edge: false };
        let on_light = shadow(chosen, theme::DARK.text);
        assert_eq!((on_light.color, on_light.edge), (chosen.color, true));
        let on_dark = shadow(chosen, theme::LIGHT.text);
        assert_eq!(on_dark.color, C::rgba(0xffffff, 0.5));
        let white = TextShadow { color: C::rgba(0xffffff, 0.5), ..chosen };
        assert!(shadow(white, theme::DARK.text).color.luminance() < 0.05);
    }

    #[test]
    fn the_background_is_read_under_the_widget() {
        let mut columns = vec![0.1; 10];
        columns.extend([0.9; 10]);
        columns.push(f32::NAN);
        let step = crate::render::GLASS_COLUMN as f32;
        let at = |x: f32, w: f32, look: &Look| behind(&columns, Rect::new(x * step / 2.0, 0.0, w * step / 2.0, 40.0), 2.0, look, theme::DARK.accent);
        let plain = Look::default();
        assert!((at(0.0, 10.0, &plain).unwrap() - 0.1).abs() < 1e-4);
        assert!((at(10.0, 10.0, &plain).unwrap() - 0.9).abs() < 1e-4);
        assert!((at(5.0, 10.0, &plain).unwrap() - 0.5).abs() < 1e-4);
        assert_eq!(at(20.0, 5.0, &plain), None);
        assert_eq!(at(-50.0, 5.0, &plain), None);
        let black = Look { backdrop: Some(BackdropStyle::Pill), backdrop_color: Some(LookColor::Custom("#000000".into())), backdrop_opacity: Some(1.0), ..Default::default() };
        assert!(at(10.0, 10.0, &black).unwrap() < 0.01);
    }

    #[test]
    fn colors_picked_by_hand_stay() {
        let look = Look { icon_color: Some(LookColor::Custom("#ffffff".into())), ..Default::default() };
        let own = ink(0.9).tokens(&theme::DARK, Some(&BOTH));
        let t = styled(&own, &theme::DARK, &look);
        assert_eq!(t.icon(), C::rgb(0xffffff));
        assert_eq!((t.text, t.surface_solid), (theme::LIGHT.text, theme::LIGHT.surface_solid));
    }

    /// Before and after over bright, dark and mixed glass, through the real glass pass:
    /// `SUIDOCK_FRAMES=<dir> cargo test text_over_glass -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn text_over_glass() {
        use crate::render::{backdrop::Backdrop, glass, image::Pixels, Canvas, Gpu, Surface};
        use crate::widgets::{Env, Kind};
        use windows::Win32::UI::WindowsAndMessaging::*;
        let mut gpu = Gpu::new(true).unwrap();
        let (w, h, scale) = (1200u32, 128u32, 2.0f32);
        let class = windows::core::w!("STATIC");
        let hwnd = unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, class, class, WS_POPUP, 0, 0, w as i32, h as i32, None, None, None, None) }.unwrap();
        let mut surface = Surface::new(&gpu, hwnd, w, h, 96.0 * scale).unwrap();
        surface.measure_glass = true;
        let dir = std::env::var_os("SUIDOCK_FRAMES").map(std::path::PathBuf::from);
        let oil = theme::GRADIENT_PRESETS.iter().find(|p| p.id == "oil-slick").unwrap();
        let slick = crate::config::GlassOverrides {
            tint_color: Some(oil.colors[0].into()),
            tint_color2: Some(oil.colors[1].into()),
            tint_color3: Some(oil.colors[2].into()),
            tint_color4: Some(oil.colors[3].into()),
            tint_opacity: Some(oil.opacity),
            ..Default::default()
        };
        // Name, wallpaper left and right (BGR), gradient, light text expected at each end.
        let scenes = [
            ("bright", [225u8, 215, 230], [120u8, 245, 250], true, (false, false)),
            ("dark", [40, 30, 25], [60, 40, 30], false, (true, true)),
            ("half", [30, 25, 20], [240, 235, 230], false, (true, false)),
            ("middle", [150, 140, 130], [150, 140, 130], false, (true, true)),
        ];
        let kinds = [Kind::Cpu, Kind::Volume, Kind::Clock, Kind::Todos, Kind::Notes, Kind::Timer, Kind::ShowDesktop, Kind::Ram];
        for (name, left, right, gradient, (first, last)) in scenes {
            let mut px = Pixels::solid(w, h, [0, 0, 0, 255]);
            for (i, p) in px.pbgra.chunks_mut(4).enumerate() {
                p[..3].copy_from_slice(if (i as u32 % w) < w / 2 { &left } else { &right });
            }
            gpu.blank = Backdrop::from_pixels(&gpu.d3d, &gpu.ctx, &px, 0, 0).unwrap();
            let dark = theme::backdrop_is_dark(px.luminance(), true);
            let base = theme::content(dark, None);
            let over = if gradient { slick.clone() } else { Default::default() };
            let mut params = glass::Params::default();
            params.set_style(&theme::resolve_glass(Style::LiquidGlass, dark, None, &over), scale, 0.0);
            params.push_shape(8.0, 12.0, w as f32 - 16.0, 104.0, 44.0, 1.0);
            // A fresh surface each time: the glass is measured at most every so often.
            surface.detach();
            surface = Surface::new(&gpu, hwnd, w, h, 96.0 * scale).unwrap();
            surface.measure_glass = true;
            drop(surface.begin(&gpu, Some((&params, &gpu.blank))));
            surface.end(&gpu).unwrap();
            let columns = surface.glass_columns().to_vec();
            assert_eq!(columns.len(), 150);
            assert!(!surface.glass_unmeasured());
            let cfg = Config::default();
            let chosen = TextShadow::from_config(&cfg.text_shadow);
            for after in [false, true] {
                let target = crate::dock::pulse::render_check::Target::new(&gpu, w, h, scale);
                let mut ends = Vec::new();
                let ends_in = std::cell::RefCell::new(&mut ends);
                target.paint(&gpu, Some(&params), &|_| {
                    let mut cv = Canvas::new(&gpu, scale);
                    let mut x = 16.0;
                    for kind in kinds {
                        let wd = crate::widgets::create(kind);
                        let env = crate::widgets::focus::test_env(&base, &cfg);
                        let width = wd.width(&env, 400.0);
                        let r = Rect::new(x, 6.0, width.max(8.0), 52.0);
                        x += width + 4.0;
                        let t = if after {
                            let mut i = Ink::default();
                            i.step(behind(&columns, r, scale, &Look::default(), base.accent), 0.0, false);
                            i.tokens(&base, Some(&BOTH))
                        } else {
                            base
                        };
                        cv.set_text_shadow(if after { chosen.map(|s| shadow(s, t.text)) } else { chosen });
                        wd.draw(&mut cv, r, &Env { t: &t, ..env });
                        // The quietest icons and a number, as in a panel of switches.
                        ends_in.borrow_mut().push(t.dark);
                    }
                    for (icon, at) in ["visibility_off", "link_off", "bluetooth_disabled", "wifi_off"].into_iter().zip(0..) {
                        let r = Rect::new(440.0 + at as f32 * 34.0, 6.0, 30.0, 52.0);
                        let t = if after {
                            let mut i = Ink::default();
                            i.step(behind(&columns, r, scale, &Look::default(), base.accent), 0.0, false);
                            i.tokens(&base, Some(&BOTH))
                        } else {
                            base
                        };
                        cv.set_text_shadow(if after { chosen.map(|s| shadow(s, t.text)) } else { chosen });
                        cv.icon(icon, r.cx(), r.cy(), 22.0, t.text3, false);
                        ends_in.borrow_mut().push(t.dark);
                    }
                });
                if let Some(dir) = &dir {
                    std::fs::write(dir.join(format!("{name}-{}_{w}x{h}.bgra", if after { "after" } else { "before" })), target.pixels(&gpu)).unwrap();
                }
                if after {
                    println!("{name}: {:.2} {:.2} {:.2} {ends:?}", columns[20], columns[75], columns[130]);
                    assert_eq!((ends[0], ends[ends.len() - 1]), (first, last), "{name}");
                }
            }
        }
        surface.detach();
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        std::mem::forget(gpu);
    }

    #[test]
    fn only_auto_over_glass_is_automatic() {
        let auto = Config { style: Style::LiquidGlass, ..Default::default() };
        assert!(automatic(&auto, false));
        assert!(!automatic(&auto, true));
        assert!(!automatic(&Config { adaptive_contrast: AdaptiveContrast::Light, ..auto.clone() }, false));
        assert!(!automatic(&Config { dock_text_color: "#112233".into(), ..auto.clone() }, false));
        assert!(!automatic(&Config { style: Style::Black, ..auto }, false));
    }
}
