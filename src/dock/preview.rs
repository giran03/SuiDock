//! The live preview in a widget's settings popup: the widget on the dock, drawn a second
//! time with the dock's own colors and sizes, so that a change shows as it is made.

use super::{widget_look, Dock};
use crate::config::Config;
use crate::render::{Canvas, Pt, Rect};
use crate::theme;
use crate::widgets::{Env, Kind, Widget};

/// Room above and below the bar inside the stage the preview stands on.
pub const STAGE_PAD: f32 = 6.0;
/// Room beside the widget inside its piece of bar.
const SIDE: f32 = 10.0;

/// What became of a preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Drawn,
    /// The widget keeps state as it draws, so only the dock may draw it.
    OnDockOnly,
    /// It takes no room just now (nothing playing, no battery).
    Nothing,
    /// This dock does not have it.
    NotHere,
}

impl Shown {
    /// What the stage says in place of a drawing.
    pub fn message(self) -> Option<&'static str> {
        match self {
            Shown::Drawn => None,
            Shown::OnDockOnly => Some("Changes show on the dock as you make them"),
            Shown::Nothing => Some("Nothing to show right now"),
            Shown::NotHere => Some("Add it to the dock to preview it"),
        }
    }
}

/// Apps records where its icons are, in screen pixels, for drops and animations: drawing it
/// anywhere else would move them.
fn safe_to_draw(k: Kind) -> bool {
    k != Kind::Apps
}

/// Draws `w`, `width` wide, on a piece of bar in the middle of `area`. A widget wider than
/// the area is scaled down to fit it.
pub fn draw_on_bar(cv: &mut Canvas, w: &dyn Widget, width: f32, area: Rect, env: &Env) {
    let t = env.t;
    let bar = env.bar;
    let look = env.cfg.look_ref(w.kind());
    let slot_tokens = widget_look::effective_tokens(t, look);
    let slot_env = Env { t: &slot_tokens, icon: widget_look::effective_icon(env.icon, look), ..*env };
    let (outer_w, _, _) = widget_look::measure_outer(width, bar, look);
    let wanted = (outer_w + 2.0 * SIDE).max(1.0);
    let scale = ((area.w - 2.0 * STAGE_PAD) / wanted).clamp(0.1, 1.0);
    let mid = Pt { x: area.cx(), y: area.cy() };
    let strip = Rect::new(mid.x - wanted / 2.0, mid.y - bar / 2.0, wanted, bar);
    let slot_rect = Rect::new(strip.x + SIDE, strip.y, outer_w, bar);
    let inner = widget_look::inner_rect(slot_rect, width, look);
    cv.clip(area);
    let old = (scale < 1.0).then(|| cv.push_transform(mid, 0.0, scale, scale));
    cv.fill_rrect(strip, theme::RADIUS_MD, t.surface_solid);
    cv.stroke_rrect(strip.inset(0.5, 0.5), theme::RADIUS_MD, t.line_strong, 1.0);
    widget_look::draw_backdrop(cv, slot_rect, look, &slot_tokens);
    w.draw(cv, inner, &slot_env);
    if let Some(old) = old {
        cv.pop_transform(old);
    }
    cv.unclip();
}

impl Dock {
    /// Draws the widget `k` as this dock shows it now, in `area`.
    pub fn draw_preview(&self, cv: &mut Canvas, k: Kind, area: Rect, cfg: &Config) -> Shown {
        let slot = self
            .zones
            .iter()
            .flatten()
            .chain(self.inline_docks.iter().flat_map(|d| d.slots.iter()))
            .find(|s| s.w.kind() == k);
        let Some(slot) = slot else { return Shown::NotHere };
        if !safe_to_draw(k) {
            return Shown::OnDockOnly;
        }
        let t = self.tokens;
        let env = self.env(&t, cfg);
        let look = cfg.look_ref(k);
        let slot_tokens = widget_look::effective_tokens(&t, look);
        let slot_env = Env { t: &slot_tokens, icon: widget_look::effective_icon(env.icon, look), ..env };
        let sample = slot.w.preview_sample(&slot_env);
        let w = sample.as_deref().unwrap_or(slot.w.as_ref());
        let width = w.width(&slot_env, area.w);
        if width <= 0.0 {
            return Shown::Nothing;
        }
        draw_on_bar(cv, w, width, area, &env);
        Shown::Drawn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dock::widget_look::{BackdropStyle, Look, LookColor};

    /// Every fine-tuning value changes the backdrops it is offered for.
    #[test]
    #[ignore]
    fn backdrops_follow_their_fine_tuning() {
        let gpu = crate::render::Gpu::new(false).unwrap();
        let t = theme::DARK;
        let draw = |look: &Look| {
            let target = crate::dock::pulse::render_check::Target::new(&gpu, 200, 104, 2.0);
            target.paint(&gpu, None, &|_| {
                let mut cv = Canvas::new(&gpu, 2.0);
                cv.fill_rect(Rect::new(0.0, 0.0, 100.0, 52.0), t.surface_solid);
                widget_look::draw_backdrop(&mut cv, Rect::new(0.0, 0.0, 100.0, 52.0), look, &t);
            });
            target.pixels(&gpu)
        };
        use BackdropStyle::{GlassChip, Outline, Pill, Tile, Underline};
        for style in [Pill, Tile, Outline, Underline, GlassChip] {
            let base = Look { backdrop: Some(style), ..Default::default() };
            let plain = draw(&base);
            // The values the sliders start from are the ones drawn.
            let s = base.backdrop_shape(44.0, &t);
            let same = Look { backdrop_opacity: Some(s.opacity), backdrop_radius: Some(s.radius), backdrop_border: Some(s.border), ..base.clone() };
            assert!(draw(&same) == plain, "{style:?} starts elsewhere");
            assert!(draw(&Look { backdrop_opacity: Some(0.5), ..base.clone() }) != plain, "{style:?} opacity");
            assert!(draw(&Look { backdrop_border: Some(4.0), ..base.clone() }) != plain, "{style:?} border");
            if style != Underline {
                assert!(draw(&Look { backdrop_radius: Some(3.0), ..base.clone() }) != plain, "{style:?} radius");
            }
        }
        std::mem::forget(gpu);
    }

    /// How each widget follows the shared style: `cargo test style_audit -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn style_audit() {
        let gpu = crate::render::Gpu::new(false).unwrap();
        let dir = std::env::var_os("SUIDOCK_FRAMES").map(std::path::PathBuf::from);
        let t = theme::DARK;
        let (w, h) = (420.0f32, 64.0f32);
        let ic = || Some(LookColor::Custom("#ff40ff".into()));
        let tc = || Some(LookColor::Custom("#40ff40".into()));
        let looks: [(&str, Look); 6] = [
            ("base", Look::default()),
            ("icon", Look { icon_color: ic(), ..Default::default() }),
            ("text", Look { text_color: tc(), ..Default::default() }),
            ("both", Look { icon_color: ic(), text_color: tc(), ..Default::default() }),
            ("big", Look { icon_scale: Some(1.6), ..Default::default() }),
            ("small", Look { icon_scale: Some(0.6), ..Default::default() }),
        ];
        println!("{:16} {:>5} | {:>24} | {:>24} | {:>24} | big changed", "kind", "width", "icon: pink green white", "text: pink green white", "both: pink green white");
        for kind in Kind::ALL {
            let live = crate::widgets::create(kind);
            let mut line = String::new();
            let mut base = Vec::new();
            for (n, (name, look)) in looks.iter().enumerate() {
                let mut cfg = Config::default();
                cfg.set_look(kind, look.clone());
                let env = crate::widgets::focus::test_env(&t, &cfg);
                let sample = live.preview_sample(&env);
                let wd = sample.as_deref().unwrap_or(live.as_ref());
                let tok = widget_look::effective_tokens(&t, cfg.look_ref(kind));
                let senv = Env { t: &tok, icon: widget_look::effective_icon(env.icon, cfg.look_ref(kind)), ..env };
                let width = wd.width(&senv, w);
                if n == 0 {
                    line = format!("{:16} {:5.0}", kind.id(), width);
                }
                let (wp, hp) = ((w * 2.0) as u32, (h * 2.0) as u32);
                let target = crate::dock::pulse::render_check::Target::new(&gpu, wp, hp, 2.0);
                target.paint(&gpu, None, &|_| {
                    let mut cv = Canvas::new(&gpu, 2.0);
                    cv.fill_rect(Rect::new(0.0, 0.0, w, h), t.surface_solid);
                    if width > 0.0 {
                        draw_on_bar(&mut cv, wd, width, Rect::new(0.0, 0.0, w, h), &env);
                    }
                });
                let px = target.pixels(&gpu);
                if let Some(dir) = &dir {
                    std::fs::write(dir.join(format!("{:02}-{}-{n}{name}_{wp}x{hp}.bgra", kind as u32, kind.id())), &px).unwrap();
                }
                let count = |f: &dyn Fn(i32, i32, i32) -> bool| px.chunks(4).filter(|p| f(p[2] as i32, p[1] as i32, p[0] as i32)).count();
                match *name {
                    "base" => base = px,
                    "big" | "small" => line += &format!(" | {}", px.iter().zip(&base).filter(|(a, b)| a != b).count()),
                    _ => {
                        line += &format!(
                            " | {:8}{:8}{:8}",
                            count(&|r, g, b| r > g + 60 && b > g + 60),
                            count(&|r, g, b| g > r + 60 && g > b + 60),
                            count(&|r, g, b| r.min(g).min(b) > 140 && r.max(g).max(b) - r.min(g).min(b) < 30)
                        );
                    }
                }
            }
            println!("{line}");
        }
        std::mem::forget(gpu);
    }
}
