//! The Pulse tab of Customize: a live preview, the presets and every setting of the music
//! pulse. A child of `customize`, which lays rows out, hit-tests and draws them.

use std::time::Instant;

use super::{app, audio, frac_of, ui, Builder, ColorTarget, Ctl, Id, Range, ROW_H};
use crate::config::{Config, Shape};
use crate::dock::pulse::{self, color};
use crate::dock::shape;
use crate::pulse_config::*;
use crate::render::canvas::Ink;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::spectrum::{self, Levels, BANDS};
use crate::theme::{self, C};
use crate::widgets::Env;

/// Height of the preview.
const PREVIEW_H: f32 = 128.0;
/// How often the preview looks again while there is nothing to show.
const IDLE_MS: u32 = 250;
/// Chip sizes.
const CHIP_H: f32 = 28.0;
const CHIP_GAP: f32 = 8.0;
const SWATCH: f32 = 26.0;

/// The colours offered for the custom pair.
const SWATCHES: [u32; 12] = [0x1a6ad3, 0x22d3ee, 0x14b8a6, 0x22c55e, 0xa3e635, 0xfacc15, 0xf97316, 0xef4444, 0xec4899, 0xd946ef, 0x8b5cf6, 0xffffff];

/// Curated two-colour gradient presets for custom mode.
const GRADIENT_PRESETS: [(&str, u32, u32); 9] = [
    ("Ocean", 0x0ea5e9, 0x6366f1),
    ("Sunset", 0xf97316, 0xec4899),
    ("Cyber", 0x06b6d4, 0xd946ef),
    ("Aurora", 0x10b981, 0x8b5cf6),
    ("Flame", 0xef4444, 0xf59e0b),
    ("Berry", 0xec4899, 0x8b5cf6),
    ("Mint", 0x22c55e, 0x06b6d4),
    ("Gold", 0xfacc15, 0xf97316),
    ("Frost", 0xbae6fd, 0xffffff),
];

/// Names for the preview's backdrops.
const BACKDROPS: [&str; 3] = ["Dark", "Light", "Accent"];

/// Where the preview sits at the top of the tab's content area.
pub(super) fn preview_rect(content: Rect) -> Rect {
    Rect::new(content.x, content.y, content.w, PREVIEW_H.min(content.h))
}

/// The rest of the content area, where the settings scroll.
pub(super) fn settings_view(content: Rect) -> Rect {
    let y = preview_rect(content).bottom() + 12.0;
    Rect::new(content.x, y, content.w, (content.bottom() - y).max(60.0))
}

/// The tab's own state, kept while Customize is open.
#[derive(Default)]
pub(super) struct Page {
    /// Fine-tuning rows are shown.
    fine: bool,
    backdrop: usize,
    /// The preview plays a made-up beat instead of listening.
    demo: bool,
    engine: pulse::Pulse,
    meter: audio::Meter,
    /// The preview's capture, only for a reaction that needs one.
    listener: Option<spectrum::Listener>,
    last: Option<Instant>,
    heard: Option<Instant>,
    since: Option<Instant>,
    /// What the last preset action came to.
    message: Option<&'static str>,
    /// The saved preset being worked on.
    selected: Option<usize>,
    /// The last built-in preset picked, used as the reset baseline when sliders are tweaked.
    last_builtin: Option<Builtin>,
    /// Delete was pressed once.
    confirm_delete: bool,
    /// The selected preset's new name, while it is typed.
    pub rename: Option<ui::TextField>,
}

impl Page {
    /// Stops listening while the window cannot be seen. The next tick picks up again.
    pub fn pause(&mut self) {
        self.listener = None;
        self.meter = Default::default();
        self.engine = Default::default();
        (self.last, self.heard, self.since) = (None, None, None);
    }

    /// Lets go of everything that listens, on leaving the tab or closing the window.
    pub fn stop(&mut self) {
        let (fine, backdrop, selected, last_builtin) = (self.fine, self.backdrop, self.selected, self.last_builtin);
        *self = Page { fine, backdrop, selected, last_builtin, ..Default::default() };
    }

    /// Milliseconds until the preview next needs a look.
    pub fn tick_ms(&self, cfg: &Config) -> u32 {
        if self.demo || !self.engine.silent() {
            cfg.pulse.look.smoothness.interval_ms()
        } else {
            IDLE_MS
        }
    }

    /// Moves the preview on. True when it has to be redrawn.
    pub fn tick(&mut self, env: &Env) -> bool {
        let cfg = env.cfg;
        let set = &cfg.pulse;
        let now = Instant::now();
        // A message may bring a tick early; the preview keeps to the look's own pace.
        let ticks = match self.last {
            Some(at) => {
                let ms = now.duration_since(at).as_millis() as u32;
                if ms + 4 < set.look.smoothness.interval_ms() {
                    return false;
                }
                ms as f32 / 33.0
            }
            None => 1.0,
        };
        self.last = Some(now);
        let heard = if self.demo {
            self.listener = None;
            let since = *self.since.get_or_insert(now);
            demo(now.duration_since(since).as_secs_f32(), set.reaction, set.look.stereo)
        } else {
            let mut heard = pulse::Heard {
                peaks: if set.look.stereo { self.meter.sides(&cfg.pulse_output) } else { [self.meter.peak(&cfg.pulse_output); 2] },
                spectrum: None,
            };
            if heard.peaks[0].max(heard.peaks[1]) > 0.004 {
                self.heard = Some(now);
            }
            let sounding = self.heard.is_some_and(|at| now.duration_since(at).as_secs() < 5);
            if set.reaction.captures() && sounding {
                heard.spectrum = self.listener.get_or_insert_with(Default::default).read(&cfg.pulse_output);
            } else {
                self.listener = None;
            }
            heard
        };
        let sources = color::Sources {
            accent: env.t.accent,
            system: (set.look.color == ColorSource::System).then(crate::sys::system_accent).flatten(),
            app: None,
            song: set.song_colors,
        };
        let played = self.engine.played();
        let colors = color::with_now(|n| color::resolve(&set.look, sources, n, played, now));
        self.engine.feed(heard, set.reaction, &set.look, colors, ticks, now)
    }
}

/// A made-up beat `t` seconds in: two beats a second with hits between them.
fn demo(t: f32, reaction: Reaction, stereo: bool) -> pulse::Heard {
    let hit = |phase: f32, fall: f32| (-phase.rem_euclid(1.0) * fall).exp();
    let kick = hit(t * 2.0, 6.0);
    let hat = hit(t * 2.0 + 0.5, 10.0);
    let swell = 0.75 + 0.25 * (t * 0.9).sin();
    let main = (0.06 + 0.5 * kick * swell + 0.18 * hat).min(1.0);
    let lean = if stereo { 0.35 * (t * 2.2).sin() } else { 0.0 };
    let spectrum = reaction.captures().then(|| Levels {
        bass: 0.55 * kick * swell + 0.03,
        treble: 0.4 * hat + 0.02,
        bands: std::array::from_fn(|i| {
            let place = i as f32 / (BANDS - 1) as f32;
            0.03 + 0.5 * kick * (1.0 - place) + 0.4 * hat * place + 0.15 * (t * 5.0 + i as f32).sin().abs()
        }),
    });
    pulse::Heard { peaks: [main * (1.0 + lean), main * (1.0 - lean)], spectrum }
}

/// Whether `id` belongs to this tab.
pub(super) fn is_pulse(id: Id) -> bool {
    use Id::*;
    matches!(
        id,
        PulseOn | PulseOpen | PulseBackdrop | PulseDemo | PulseFine | PulsePreset | PulseColor | PulseGradientPreset | PickerSv(_) | PickerHue(_) | PulseBlend | PulseCoverMode | PulseLine
            | PulseStyle | PulseBarsEven | PulseBarStyle | PulseBarAnchor | PulseEmberShape | PulseEmberSpread | PulseEmberMotion | PulseSongColors | PulseEmberStarlight | PulseDirection | PulseStereo | PulseSmooth | PulseKnob(_) | PulseHsv(..) | PulseSwatch(_)
            | PulseMonitors | PulseCapsules | PulseReact | PulseBattery | PulseFocus | PulseReaction | PulseMine | PulseSave
            | PulseUpdate | PulseDelete | PulseRename | PulseCopy | PulsePaste
    )
}

/// A knob's slider: shown as a percentage or with the decimals its step needs.
fn knob_slider(knob: Knob) -> Range {
    let (min, max) = knob.range();
    let (step, decimals, percent) = match knob {
        Knob::GlowWidth => (0.5, 1, false),
        Knob::LineWidth | Knob::RimWidth | Knob::Punch | Knob::EmberDensity | Knob::EmberSize | Knob::EmberSpeed => (0.1, 1, false),
        Knob::Tip | Knob::BarsSpacing => (1.0, 0, false),
        _ => (0.01, 0, true),
    };
    Range { min, max, step, decimals, percent }
}

/// The sliders of a custom colour. Saturation and brightness stop short of zero, where a
/// hue could no longer be told from the stored colour.
fn hsv_slider(part: u8) -> Range {
    match part {
        0 => Range { min: 0.0, max: 359.0, step: 1.0, decimals: 0, percent: false },
        1 => Range { min: 0.05, max: 1.0, step: 0.01, decimals: 0, percent: true },
        _ => Range { min: 0.2, max: 1.0, step: 0.01, decimals: 0, percent: true },
    }
}

pub(super) fn range(id: Id) -> Option<Range> {
    match id {
        Id::PulseKnob(knob) => Some(knob_slider(knob)),
        Id::PulseHsv(_, part) => Some(hsv_slider(part)),
        _ => None,
    }
}

fn readout(range: Range, v: f32) -> String {
    if range.percent {
        format!("{}%", (v * 100.0).round() as i32)
    } else {
        format!("{v:.*}", range.decimals as usize)
    }
}

pub(super) fn custom_colour(cfg: &Config, slot: usize) -> C {
    theme::parse_hex(&cfg.pulse.look.custom[slot.min(1)]).unwrap_or(C::rgb(0x1a6ad3))
}

pub(super) fn hex_of(c: C) -> String {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b))
}

/// The custom colour `slot` with one of its hue, saturation or brightness changed.
fn with_part(c: C, part: u8, v: f32) -> C {
    let (mut h, mut s, mut b) = color::to_hsv(c);
    match part {
        0 => h = v,
        1 => s = v,
        _ => b = v,
    }
    color::from_hsv(h, s.max(hsv_slider(1).min), b.max(hsv_slider(2).min))
}

pub(super) fn set_slider(id: Id, v: f32) {
    match id {
        Id::PulseKnob(knob) => app::update_config(move |c| *knob.field(&mut c.pulse.look) = v),
        Id::PulseHsv(slot, part) => app::update_config(move |c| {
            let slot = usize::from(slot.min(1));
            let changed = with_part(custom_colour(c, slot), part, v);
            c.pulse.look.custom[slot] = hex_of(changed);
        }),
        _ => {}
    }
}

/// Where items of widths `widths` and height `h` go in a row `row` wide, wrapping, from
/// `top` down.
fn wrap(row: Rect, top: f32, widths: &[f32], h: f32) -> Vec<Rect> {
    let (left, right) = (row.x + 16.0, row.right() - 16.0);
    let (mut x, mut y) = (left, top);
    widths
        .iter()
        .map(|&w| {
            let w = w.min(right - left);
            if x > left && x + w > right {
                (x, y) = (left, y + h + CHIP_GAP);
            }
            let r = Rect::new(x, y, w, h);
            x += w + CHIP_GAP;
            r
        })
        .collect()
}

/// Room above a row's chips or swatches for its label.
fn label_room(hint: bool) -> f32 {
    if hint {
        44.0
    } else {
        30.0
    }
}

fn chip_widths(labels: &[String], env: &Env) -> Vec<f32> {
    labels.iter().map(|l| env.measure(l, crate::render::text::Font::Text, ui::BODY - 0.5, 500) + 26.0).collect()
}

/// The chips of a row laid out by `chips`, in the row at `row`.
pub(super) fn row_chips(row: Rect, hint: bool, ctl: &Ctl, env: &Env) -> Vec<Rect> {
    match ctl {
        Ctl::Chips(labels, _) => wrap(row, row.y + label_room(hint), &chip_widths(labels, env), CHIP_H),
        Ctl::Swatches(colours, _) => wrap(row, row.y + label_room(hint), &vec![SWATCH; colours.len() + 1], SWATCH),
        Ctl::Icons(names, _) => wrap(row, row.y + label_room(hint), &vec![ICON_TILE; names.len()], ICON_TILE),
        Ctl::Stops(colors, _) => wrap(row, row.y + label_room(hint), &vec![SWATCH; colors.len()], SWATCH),
        Ctl::Multi(chips) => wrap(row, row.y + label_room(true), &super::groups::chip_widths(chips, env), CHIP_H),
        _ => Vec::new(),
    }
}

const ICON_TILE: f32 = 36.0;

/// The height of a row of `n` symbol choices in the builder's width, with no hint.
pub(super) fn icon_row_height(b: &Builder, n: usize) -> f32 {
    let bottom = wrap(Rect::new(b.x, 0.0, b.w, 0.0), 0.0, &vec![ICON_TILE; n], ICON_TILE).last().map_or(ICON_TILE, |r| r.bottom());
    label_room(false) + bottom + 10.0
}

/// The height of a toggle group in the builder's width, with room for its note.
pub(super) fn group_height(b: &Builder, chips: &[super::groups::Chip], env: &Env) -> f32 {
    let widths = super::groups::chip_widths(chips, env);
    let bottom = wrap(Rect::new(b.x, 0.0, b.w, 0.0), 0.0, &widths, CHIP_H).last().map_or(CHIP_H, |r| r.bottom());
    label_room(true) + bottom + 10.0
}

/// The height of the gradient's row of four colors, which has a note.
pub(super) fn stops_row_height() -> f32 {
    label_room(true) + SWATCH + 10.0
}

/// A row of choices that wrap under their label.
pub(super) fn chips(b: &mut Builder, env: &Env, label: &str, hint: Option<&'static str>, labels: Vec<String>, sel: Option<usize>, id: Id) {
    let widths = chip_widths(&labels, env);
    let bottom = wrap(Rect::new(b.x, 0.0, b.w, 0.0), 0.0, &widths, CHIP_H).last().map_or(CHIP_H, |r| r.bottom());
    b.row(label_room(hint.is_some()) + bottom + 10.0, label, hint, Ctl::Chips(labels, sel), Some(id));
}

fn named(labels: &[&str]) -> Vec<String> {
    labels.iter().map(|l| l.to_string()).collect()
}

fn seg(b: &mut Builder, label: &str, hint: Option<&'static str>, labels: &'static [&'static str], sel: usize, id: Id) {
    b.row(ROW_H, label, hint, Ctl::Seg(labels.to_vec(), Some(sel)), Some(id));
}

fn button(b: &mut Builder, label: impl Into<String>, hint: Option<&'static str>, text: &'static str, icon: &'static str, id: Id) {
    b.row(ROW_H, label, hint, Ctl::Button { label: text, icon, danger: false }, Some(id));
}

fn knob(b: &mut Builder, cfg: &Config, label: &str, hint: Option<&'static str>, knob: Knob) {
    let range = knob_slider(knob);
    let v = knob.get(&cfg.pulse.look);
    b.row(ROW_H, label, hint, Ctl::Slider { value: frac_of(range, v), readout: readout(range, v) }, Some(Id::PulseKnob(knob)));
}

fn section(b: &mut Builder, title: &'static str) {
    b.section(title, None);
    b.card();
}

/// What the choice in use, and the others, mean for the user's audio. Kept short enough
/// to show whole in the narrowest window.
fn privacy_note(reaction: Reaction) -> &'static str {
    if reaction.captures() {
        "Capturing all played audio, calls included"
    } else {
        "All but Loudness capture the audio being played"
    }
}

/// Shown under the choices, whichever is picked.
const PRIVACY_PROMISE: (&str, &str) = ("Captured audio stays in memory", "Never saved or sent. Loudness reads only the level");

/// Lays the tab out. `outputs` adds the "Listen to" row, which `customize` owns.
pub(super) fn rows(b: &mut Builder, page: &Page, picker: Option<ColorTarget>, picker_hsv: Option<(ColorTarget, f32, f32, f32)>, env: &Env, outputs: impl FnOnce(&mut Builder)) {
    let cfg = env.cfg;
    let set = &cfg.pulse;
    let look = &set.look;
    let fine = page.fine;

    b.card();
    let on = cfg.effects.music_pulse;
    let hint = if !crate::sys::animations_enabled() {
        "Windows animation effects are off, so the docks stay still"
    } else {
        "The docks light up with the sound"
    };
    b.row(ROW_H, "Music pulse", Some(hint), Ctl::Toggle(on), Some(Id::PulseOn));
    seg(b, "Preview backdrop", Some("See it against what your wallpaper might be"), &BACKDROPS, page.backdrop, Id::PulseBackdrop);
    b.row(ROW_H, "Demo beat", Some("Try settings without music. Only the preview moves"), Ctl::Toggle(page.demo), Some(Id::PulseDemo));
    b.end();

    section(b, "Presets");
    let sel = Builtin::matching(look);
    let about: &'static str = sel.map_or("Your own mix. Save it below to keep it", Builtin::about);
    chips(b, env, "Preset", Some(about), Builtin::ALL.iter().map(|p| p.name().to_string()).collect(), sel.and_then(|s| Builtin::ALL.iter().position(|p| *p == s)), Id::PulsePreset);
    let mine = &cfg.pulse_presets;
    let selected = page.selected.filter(|&i| i < mine.len());
    if !mine.is_empty() {
        let in_use = mine.iter().position(|p| p.look == *look);
        chips(b, env, "My presets", None, mine.iter().map(|p| p.name.clone()).collect(), selected.or(in_use), Id::PulseMine);
    }
    if mine.len() < MAX_USER_PRESETS {
        button(b, "Save these settings", Some("Keeps the current look as your own preset"), "Save", "save", Id::PulseSave);
    }
    if let Some(i) = selected {
        let name = mine[i].name.as_str();
        match &page.rename {
            Some(_) => b.row(ROW_H, "New name", Some("Enter saves, Esc cancels"), Ctl::NameField, Some(Id::PulseRename)),
            None => button(b, format!("Rename \u{201c}{name}\u{201d}"), None, "Rename", "edit", Id::PulseRename),
        }
        if mine[i].look != *look {
            button(b, format!("Save changes to \u{201c}{name}\u{201d}"), None, "Update", "sync", Id::PulseUpdate);
        }
        let ask = if page.confirm_delete { "Confirm" } else { "Delete" };
        b.row(ROW_H, format!("Delete \u{201c}{name}\u{201d}"), None, Ctl::Button { label: ask, icon: "delete", danger: page.confirm_delete }, Some(Id::PulseDelete));
    }
    button(b, "Copy as text", Some("Share the current look"), "Copy", "content_copy", Id::PulseCopy);
    button(b, "Paste a preset", page.message.or(Some("Adds the preset on the clipboard to yours")), "Paste", "content_paste", Id::PulsePaste);
    b.end();

    section(b, "Color");
    b.row(ROW_H, "Colors from the playing song", Some("Every style takes the cover art's colors while music plays, then goes back to the source below"), Ctl::Toggle(set.song_colors), Some(Id::PulseSongColors));
    chips(b, env, "Color from", None, named(ColorSource::LABELS), Some(look.color.index()), Id::PulseColor);
    match look.color {
        ColorSource::Cover => seg(b, "Cover colors", Some("Soft matches SuiNotch. Your accent is used while nothing plays"), CoverMode::LABELS, look.cover_mode.index(), Id::PulseCoverMode),
        ColorSource::Cycle => b.row(ROW_H, "Cover cycle", Some("Sways between the cover's two colors. Your accent is used while nothing plays"), Ctl::Detail(String::new()), None),
        ColorSource::ActiveApp => b.row(ROW_H, "Active app", Some("The docks take the app's color. The preview shows your accent"), Ctl::Detail(String::new()), None),
        ColorSource::Custom => {
            let grad_sel = GRADIENT_PRESETS.iter().position(|&(_, a, b)| {
                look.custom[0].eq_ignore_ascii_case(&hex_of(C::rgb(a)))
                    && look.custom[1].eq_ignore_ascii_case(&hex_of(C::rgb(b)))
            });
            chips(
                b,
                env,
                "Gradient presets",
                Some("Two-color pairs for Gradient and Two-tone blends"),
                GRADIENT_PRESETS.iter().map(|&(n, _, _)| n.to_string()).collect(),
                grad_sel,
                Id::PulseGradientPreset,
            );
            for (slot, name) in ["First color", "Second color"].into_iter().enumerate() {
                let current = custom_colour(cfg, slot);
                let sel = SWATCHES.iter().position(|&s| hex_of(C::rgb(s)) == look.custom[slot].to_ascii_lowercase());
                let wrapped = wrap(Rect::new(b.x, 0.0, b.w, 0.0), 0.0, &[SWATCH; SWATCHES.len() + 1], SWATCH);
                let height = wrapped.last().map_or(SWATCH, |r| r.bottom());
                b.row(label_room(false) + height + 12.0, name, None, Ctl::Swatches(SWATCHES.map(C::rgb).to_vec(), sel), Some(Id::PulseSwatch(slot as u8)));
                let target = ColorTarget::Pulse(slot as u8);
                if picker == Some(target) {
                    let (h, s, v) = picker_hsv
                        .filter(|p| p.0 == target)
                        .map(|p| (p.1, p.2, p.3))
                        .unwrap_or_else(|| color::to_hsv(current));
                    let preview = color::from_hsv(h, s, v);
                    b.row(156.0, "", None, Ctl::ColorPicker { h, s, v, hex: hex_of(preview) }, Some(Id::PickerSv(target)));
                }
                if fine {
                    let (h, s, v) = color::to_hsv(current);
                    for (part, (label, value)) in [("Hue", h.min(359.0)), ("Saturation", s), ("Brightness", v)].into_iter().enumerate() {
                        let range = hsv_slider(part as u8);
                        b.row(ROW_H, label, None, Ctl::Slider { value: frac_of(range, value), readout: readout(range, value) }, Some(Id::PulseHsv(slot as u8, part as u8)));
                    }
                }
            }
        }
        _ => {}
    }
    seg(b, "Blend", Some("How the two colors are shared out"), Blend::LABELS, look.blend.index(), Id::PulseBlend);
    if fine {
        seg(b, "Line color", None, LineColor::LABELS, look.line_color.index(), Id::PulseLine);
        knob(b, cfg, "Glow depth", Some("How much darker the inner glow is"), Knob::BandDepth);
    }
    b.end();

    section(b, "Look");
    chips(b, env, "Style", None, named(PulseStyle::LABELS), Some(look.style.index()), Id::PulseStyle);
    if look.style == PulseStyle::Bars {
        b.end();
        section(b, "Bars options");
        seg(b, "Bar style", None, BarStyle::LABELS, look.bar_style.index(), Id::PulseBarStyle);
        seg(b, "Anchor", Some("Where bars grow from"), BarAnchor::LABELS, look.bar_anchor.index(), Id::PulseBarAnchor);
        b.row(ROW_H, "Even bar spacing", Some("Keep spacing uniform across narrow and wide capsules"), Ctl::Toggle(look.bars_even), Some(Id::PulseBarsEven));
        if look.bars_even {
            knob(b, cfg, "Bar spacing", Some("Target distance between bars in pixels"), Knob::BarsSpacing);
        }
        b.end();
        section(b, "Global look");
    } else if look.style == PulseStyle::Ember {
        b.end();
        section(b, "Ember options");
        seg(b, "Ember shape", None, EmberShape::LABELS, look.ember_shape.index(), Id::PulseEmberShape);
        seg(b, "Placement", Some("Rim follows the edge; Scatter fills the capsule"), EmberSpread::LABELS, look.ember_spread.index(), Id::PulseEmberSpread);
        seg(b, "Motion", Some("Twinkle pulses in place. Rise lifts sparks that cool and fade. Drift wanders lazily"), EmberMotion::LABELS, look.ember_motion.index(), Id::PulseEmberMotion);
        knob(b, cfg, "Ember density", Some("How many particles appear"), Knob::EmberDensity);
        knob(b, cfg, "Particle size", None, Knob::EmberSize);
        knob(b, cfg, "Motion speed", Some("How fast embers twinkle, rise and drift. Embers keep moving to new spots across the whole area"), Knob::EmberSpeed);
        b.row(ROW_H, "Starlight glow", Some("Adds a soft halo around each particle"), Ctl::Toggle(look.ember_starlight), Some(Id::PulseEmberStarlight));
        b.end();
        section(b, "Global look");
    }
    knob(b, cfg, "Intensity", None, Knob::Intensity);
    knob(b, cfg, "Blur", Some("Softens the inner edge of the glow"), Knob::Softness);
    knob(b, cfg, "Edge blending", Some("Melts the colors together. 0% keeps crisp lines"), Knob::Smooth);
    knob(b, cfg, "Glow width", Some("0 hides the inner glow"), Knob::GlowWidth);
    knob(b, cfg, "Beat flash", Some("A white-hot flash on strong beats. 0 turns it off"), Knob::BeatFlash);
    if fine {
        knob(b, cfg, "Line thickness", Some("0 hides the bright line"), Knob::LineWidth);
        knob(b, cfg, "Outer rim", None, Knob::RimWidth);
        knob(b, cfg, "Background wash", None, Knob::Wash);
        knob(b, cfg, "Faint full outline", None, Knob::Trace);
        knob(b, cfg, "Tip fade", None, Knob::Tip);
    }
    b.end();

    section(b, "Motion");
    knob(b, cfg, "Sensitivity", Some("50% adjusts itself to the volume"), Knob::Sensitivity);
    knob(b, cfg, "Fall speed", None, Knob::Fall);
    seg(b, "Direction", None, Direction::LABELS, look.direction.index(), Id::PulseDirection);
    if fine {
        knob(b, cfg, "Beat punch", Some("Higher shows only the strong beats"), Knob::Punch);
        knob(b, cfg, "Eased rise", Some("0% jumps to each beat"), Knob::Rise);
        knob(b, cfg, "Quiet climb", Some("How far a soft sound reaches"), Knob::Quiet);
        b.row(ROW_H, "Stereo sides", Some("Each side follows its own channel. Loudness only"), Ctl::Toggle(look.stereo), Some(Id::PulseStereo));
        seg(b, "Smoothness", Some("Saver redraws about half as often"), Smoothness::LABELS, look.smoothness.index(), Id::PulseSmooth);
    }
    b.end();
    b.y += 10.0;
    b.card();
    b.row(ROW_H, "Show fine-tuning", Some("Every other setting of the look"), Ctl::Toggle(fine), Some(Id::PulseFine));
    b.end();

    section(b, "Where and when");
    outputs(b);
    seg(b, "Monitors", None, Monitors::LABELS, set.monitors.index(), Id::PulseMonitors);
    seg(b, "Capsules", Some("Now playing falls back to the center without that widget"), Capsules::LABELS, set.capsules.index(), Id::PulseCapsules);
    seg(b, "React to", Some("Player only ignores sound while no player is playing"), ReactTo::LABELS, set.react_to.index(), Id::PulseReact);
    seg(b, "On battery", None, BatteryRule::LABELS, set.on_battery.index(), Id::PulseBattery);
    seg(b, "During focus", None, FocusRule::LABELS, set.in_focus.index(), Id::PulseFocus);
    b.end();

    section(b, "Bass and treble");
    chips(b, env, "Frequencies", Some(privacy_note(set.reaction)), named(Reaction::LABELS), Some(set.reaction.index()), Id::PulseReaction);
    b.row(ROW_H, PRIVACY_PROMISE.0, Some(PRIVACY_PROMISE.1), Ctl::Detail(String::new()), None);
    b.end();
}

pub(super) fn baseline_look(page: &Page, cfg: &Config) -> PulseLook {
    if let Some(p) = page.selected.and_then(|i| cfg.pulse_presets.get(i)) {
        return p.look.clone();
    }
    if let Some(b) = page.last_builtin {
        return b.look();
    }
    Builtin::matching(&cfg.pulse.look).map(|b| b.look()).unwrap_or_default()
}

pub(super) fn reset_slider(page: &Page, id: Id, cfg: &Config) {
    let base = baseline_look(page, cfg);
    match id {
        Id::PulseKnob(knob) => {
            let val = {
                let mut b = base;
                *knob.field(&mut b)
            };
            app::update_config(move |c| *knob.field(&mut c.pulse.look) = val);
        }
        Id::PulseHsv(slot, part) => {
            let c = theme::parse_hex(&base.custom[usize::from(slot.min(1))]).unwrap_or(C::rgb(0x1a6ad3));
            let (h, s, v) = color::to_hsv(c);
            let val = match part {
                0 => h,
                1 => s,
                _ => v,
            };
            set_slider(Id::PulseHsv(slot, part), val);
        }
        _ => {}
    }
}

/// A click on choice `i` of the row `id`, whether a segment, a chip or a swatch.
pub(super) fn choose(page: &mut Page, id: Id, i: usize, cfg: &Config) {
    fn nth<T: Copy>(all: &[T], i: usize) -> T {
        all[i.min(all.len() - 1)]
    }
    match id {
        Id::PulseBackdrop => page.backdrop = i,
        Id::PulsePreset => {
            if let Some(&preset) = Builtin::ALL.get(i) {
                page.selected = None;
                page.last_builtin = Some(preset);
                page.rename = None;
                page.message = None;
                app::update_config(move |c| c.pulse.look = preset.look());
            }
        }
        Id::PulseMine => {
            if let Some(p) = cfg.pulse_presets.get(i) {
                page.selected = Some(i);
                page.last_builtin = None;
                page.confirm_delete = false;
                page.rename = None;
                let look = p.look.clone();
                app::update_config(move |c| c.pulse.look = look);
            }
        }
        _ => app::update_config(move |c| {
            let set = &mut c.pulse;
            match id {
                Id::PulseColor => set.look.color = nth(ColorSource::ALL, i),
                Id::PulseBlend => set.look.blend = nth(Blend::ALL, i),
                Id::PulseCoverMode => set.look.cover_mode = nth(CoverMode::ALL, i),
                Id::PulseLine => set.look.line_color = nth(LineColor::ALL, i),
                Id::PulseStyle => set.look.style = nth(PulseStyle::ALL, i),
                Id::PulseBarStyle => set.look.bar_style = nth(BarStyle::ALL, i),
                Id::PulseBarAnchor => set.look.bar_anchor = nth(BarAnchor::ALL, i),
                Id::PulseEmberShape => set.look.ember_shape = nth(EmberShape::ALL, i),
                Id::PulseEmberSpread => set.look.ember_spread = nth(EmberSpread::ALL, i),
                Id::PulseEmberMotion => set.look.ember_motion = nth(EmberMotion::ALL, i),
                Id::PulseDirection => set.look.direction = nth(Direction::ALL, i),
                Id::PulseSmooth => set.look.smoothness = nth(Smoothness::ALL, i),
                Id::PulseMonitors => set.monitors = nth(Monitors::ALL, i),
                Id::PulseCapsules => set.capsules = nth(Capsules::ALL, i),
                Id::PulseReact => set.react_to = nth(ReactTo::ALL, i),
                Id::PulseBattery => set.on_battery = nth(BatteryRule::ALL, i),
                Id::PulseFocus => set.in_focus = nth(FocusRule::ALL, i),
                Id::PulseReaction => set.reaction = nth(Reaction::ALL, i),
                Id::PulseSwatch(slot) => {
                    if let Some(&swatch) = SWATCHES.get(i) {
                        set.look.custom[usize::from(slot.min(1))] = hex_of(C::rgb(swatch));
                    }
                }
                Id::PulseGradientPreset => {
                    if let Some(&(_, a, b)) = GRADIENT_PRESETS.get(i) {
                        set.look.custom = [hex_of(C::rgb(a)), hex_of(C::rgb(b))];
                    }
                }
                _ => {}
            }
        }),
    }
}

pub(super) fn toggle(page: &mut Page, id: Id) {
    match id {
        Id::PulseFine => page.fine = !page.fine,
        Id::PulseDemo => {
            page.demo = !page.demo;
            page.since = None;
        }
        Id::PulseStereo => app::update_config(|c| c.pulse.look.stereo = !c.pulse.look.stereo),
        Id::PulseBarsEven => app::update_config(|c| c.pulse.look.bars_even = !c.pulse.look.bars_even),
        Id::PulseSongColors => app::update_config(|c| c.pulse.song_colors = !c.pulse.song_colors),
        Id::PulseEmberStarlight => app::update_config(|c| c.pulse.look.ember_starlight = !c.pulse.look.ember_starlight),
        Id::PulseOn => app::update_config(|c| c.effects.music_pulse = !c.effects.music_pulse),
        _ => {}
    }
}

/// Adds `preset` to the user's, giving it a free name if it has none or a taken one.
fn add_preset(presets: &mut Vec<UserPreset>, mut preset: UserPreset) {
    if presets.len() >= MAX_USER_PRESETS {
        return;
    }
    if preset.name.is_empty() || presets.iter().any(|p| p.name == preset.name) {
        preset.name = next_preset_name(presets);
    }
    presets.push(preset);
}

pub(super) fn press_button(page: &mut Page, id: Id, cfg: &Config) {
    let selected = page.selected.filter(|&i| i < cfg.pulse_presets.len());
    if id != Id::PulseDelete {
        page.confirm_delete = false;
    }
    page.message = None;
    match id {
        Id::PulseSave => {
            page.selected = Some(cfg.pulse_presets.len());
            app::update_config(|c| {
                let look = c.pulse.look.clone();
                add_preset(&mut c.pulse_presets, UserPreset { name: String::new(), look });
            });
        }
        Id::PulseUpdate => {
            if let Some(i) = selected {
                app::update_config(move |c| {
                    let look = c.pulse.look.clone();
                    if let Some(p) = c.pulse_presets.get_mut(i) {
                        p.look = look;
                    }
                });
            }
        }
        Id::PulseDelete => {
            if let Some(i) = selected {
                if std::mem::replace(&mut page.confirm_delete, true) {
                    page.confirm_delete = false;
                    page.selected = None;
                    page.rename = None;
                    app::update_config(move |c| {
                        if i < c.pulse_presets.len() {
                            c.pulse_presets.remove(i);
                        }
                    });
                }
            }
        }
        Id::PulseRename => {
            if let Some(i) = selected {
                let mut field = ui::TextField::new(false);
                field.max_len = MAX_PRESET_NAME;
                field.set(&cfg.pulse_presets[i].name);
                page.rename = Some(field);
            }
        }
        Id::PulseCopy => {
            let name = selected.map(|i| &cfg.pulse_presets[i]).filter(|p| p.look == cfg.pulse.look).map(|p| p.name.clone());
            let name = name.or_else(|| Builtin::matching(&cfg.pulse.look).map(|b| b.name().to_string())).unwrap_or_else(|| "My pulse".into());
            ui::copy_text(&export_preset(&name, &cfg.pulse.look));
            page.message = Some("Copied. Paste it here or send it to someone");
        }
        Id::PulsePaste => match ui::paste_text().ok_or("The clipboard holds no text").and_then(|t| import_preset(&t)) {
            Ok(_) if cfg.pulse_presets.len() >= MAX_USER_PRESETS => page.message = Some("You have 12 presets. Delete one first"),
            Ok(preset) => {
                page.selected = Some(cfg.pulse_presets.len());
                page.message = Some("Added to your presets");
                app::update_config(move |c| {
                    c.pulse.look = preset.look.clone();
                    add_preset(&mut c.pulse_presets, preset);
                });
            }
            Err(why) => page.message = Some(why),
        },
        _ => {}
    }
}

/// Saves the typed name, unless it is blank.
pub(super) fn finish_rename(page: &mut Page) {
    let (Some(field), Some(i)) = (page.rename.take(), page.selected) else { return };
    let name = field.text.trim().to_string();
    if !name.is_empty() {
        app::update_config(move |c| {
            if let Some(p) = c.pulse_presets.get_mut(i) {
                p.name = name;
            }
        });
    }
}

/// A mock dock with the pulse on it, drawn exactly as the docks draw theirs.
pub(super) fn draw_preview(cv: &mut Canvas, r: Rect, page: &Page, env: &Env) {
    let t = env.t;
    let cfg = env.cfg;
    let backdrop = match page.backdrop {
        1 => C::rgb(0xdfe3ea),
        2 => t.accent,
        _ => C::rgb(0x101217),
    };
    cv.fill_rrect(r, theme::RADIUS_MD, backdrop);
    cv.stroke_rrect(r.inset(0.5, 0.5), theme::RADIUS_MD, t.line, 1.0);

    let shaped = cfg.effective_shape();
    let bar = cfg.bar_height().min(64.0);
    let height = shape::thickness(cfg).min(PREVIEW_H - 28.0);
    let width = (r.w - 40.0).clamp(120.0, 460.0);
    // The mock window sits against the preview's edge on the dock's screen side.
    let top = if cfg.edge == crate::config::Edge::Top { r.y + 1.0 } else { r.bottom() - height - 1.0 };
    let old = cv.push_offset(r.cx() - width / 2.0, top);
    let y = shape::content_y(shaped, cfg.edge);
    let side = if shaped == Shape::Docked { shape::FLARE + 2.0 } else { 6.0 };
    let small = Rect::new(side, y, bar, bar);
    let wide = Rect::new(side + bar + 28.0, y, width - bar - 28.0 - 2.0 * side, bar);
    // The preview's window is the capsules' own, so that none counts as a full-width bar.
    let window = (width, height);
    for rect in [small, wide] {
        let at = pulse::Where { rect, shape: shaped, edge: cfg.edge, window, scale: env.scale };
        cv.fill_path(&pulse::silhouette(&at), &Ink::Solid(C::rgb(0x252a36)), 0.82);
        if let Some(frame) = page.engine.frame() {
            pulse::draw(cv, &at, &cfg.pulse.look, &frame, 1.0);
        }
    }
    // Stand-ins for the icons.
    let n = ((wide.w - 24.0) / (bar * 0.9)).floor().clamp(1.0, 6.0) as usize;
    let size = cfg.icon_size().min(bar * 0.6);
    let start = wide.cx() - (n as f32 - 1.0) * bar * 0.45;
    for i in 0..n {
        cv.fill_circle(start + i as f32 * bar * 0.9, wide.cy(), size / 2.0, C::rgb(0xffffff).a(0.28));
    }
    cv.fill_circle(small.cx(), small.cy(), size / 2.0, C::rgb(0xffffff).a(0.4));
    cv.pop_transform(old);

    let status = if page.demo {
        "Demo beat"
    } else if page.engine.silent() {
        "Play something, or turn on Demo beat"
    } else {
        "Following your audio"
    };
    let ink = if page.backdrop == 1 { C::rgb(0x2a2f3a) } else { C::rgb(0xffffff) };
    let label_y = if cfg.edge == crate::config::Edge::Top { r.bottom() - 24.0 } else { r.y + 6.0 };
    cv.text(status, Rect::new(r.x + 12.0, label_y, r.w - 24.0, 18.0), ui::SMALL, 500, ink.a(0.7), crate::render::text::Align::Center);
}

/// Centre of the preview's `i`th swatch and its radius, for drawing.
pub(super) fn draw_swatch(cv: &Canvas, r: Rect, colour: C, chosen: bool, hovered: bool, env: &Env) {
    let at = Pt { x: r.cx(), y: r.cy() };
    cv.fill_circle(at.x, at.y, r.w / 2.0 - 3.0, colour);
    cv.stroke_circle(at.x, at.y, r.w / 2.0 - 3.0, env.t.line_strong, 1.0);
    if chosen {
        cv.stroke_circle(at.x, at.y, r.w / 2.0 - 0.5, env.t.accent, 2.0);
    } else if hovered {
        cv.stroke_circle(at.x, at.y, r.w / 2.0 - 0.5, env.t.line_strong, 1.5);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_wrap_inside_the_row() {
        let row = Rect::new(100.0, 0.0, 300.0, 100.0);
        let rects = wrap(row, 30.0, &[90.0, 90.0, 90.0, 120.0, 900.0], CHIP_H);
        // The swatches at the narrowest window all stay inside their row.
        let swatches = wrap(Rect::new(0.0, 0.0, 395.0, 100.0), 30.0, &[SWATCH; SWATCHES.len()], SWATCH);
        assert!(swatches.iter().all(|r| r.right() <= 379.01 && r.w == SWATCH));
        assert!(rects.iter().all(|r| r.x >= 116.0 && r.right() <= 384.01));
        assert_eq!((rects[0].y, rects[1].y), (30.0, 30.0));
        assert!(rects[4].y > rects[0].y);
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                assert!(a.right() <= b.x || b.right() <= a.x || a.bottom() <= b.y || b.bottom() <= a.y, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn every_slider_covers_its_whole_setting() {
        for k in Knob::ALL {
            let s = knob_slider(k);
            assert_eq!((s.min, s.max), k.range(), "{k:?}");
            assert!(s.step > 0.0 && s.step < s.max - s.min);
        }
        assert_eq!(readout(knob_slider(Knob::Wash), 0.18), "18%");
        assert_eq!(readout(knob_slider(Knob::LineWidth), 2.0), "2.0");
    }

    #[test]
    fn colour_sliders_keep_the_hue() {
        let mut c = C::rgb(0x22d3ee);
        let hue = color::to_hsv(c).0;
        for (part, v) in [(1, 0.05), (2, 0.2), (1, 0.9), (2, 1.0)] {
            c = theme::parse_hex(&hex_of(with_part(c, part, v))).unwrap();
        }
        assert!((color::to_hsv(c).0 - hue).abs() < 25.0, "{hue} {}", color::to_hsv(c).0);
        assert_eq!(hex_of(C::rgb(0x1a6ad3)), "#1a6ad3");
    }

    #[test]
    fn added_presets_get_free_names_and_stay_within_the_limit() {
        let preset = |name: &str| UserPreset { name: name.into(), look: PulseLook::default() };
        let mut list = Vec::new();
        for name in ["", "Night", "Night"] {
            add_preset(&mut list, preset(name));
        }
        assert_eq!(list.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["My preset 1", "Night", "My preset 2"]);
        for _ in 0..20 {
            add_preset(&mut list, preset(""));
        }
        assert_eq!(list.len(), MAX_USER_PRESETS);
    }

    #[test]
    fn the_demo_beat_stays_in_range_and_captures_nothing_for_loudness() {
        for i in 0..200 {
            let heard = demo(i as f32 * 0.037, Reaction::Spectrum, true);
            assert!(heard.peaks.iter().all(|p| (0.0..=1.0).contains(p)));
            assert!(heard.spectrum.unwrap().bands.iter().all(|b| (0.0..=1.0).contains(b)));
        }
        assert!(demo(1.0, Reaction::Loudness, false).spectrum.is_none());
    }

    #[test]
    fn the_privacy_note_warns_before_and_after_choosing_to_capture() {
        for r in Reaction::ALL {
            assert_eq!(privacy_note(*r).starts_with("Capturing"), r.captures());
            assert!(privacy_note(*r).to_lowercase().contains("captur"));
        }
    }

    #[test]
    fn pausing_stops_listening_and_keeps_the_page() {
        let mut page = Page { demo: true, fine: true, listener: Some(Default::default()), last: Some(Instant::now()), ..Default::default() };
        page.pause();
        assert!(page.listener.is_none() && page.last.is_none() && page.demo && page.fine);
        page.listener = Some(Default::default());
        page.stop();
        assert!(page.listener.is_none() && !page.demo && page.fine);
    }

    #[test]
    fn baseline_look_prefers_user_then_builtin_then_default() {
        let mut cfg = Config::default();
        let mut page = Page::default();
        assert_eq!(baseline_look(&page, &cfg), cfg.pulse.look);

        page.last_builtin = Some(Builtin::Aurora);
        assert_eq!(baseline_look(&page, &cfg), Builtin::Aurora.look());

        let custom = UserPreset { name: "Mine".into(), look: Builtin::Neon.look() };
        cfg.pulse_presets.push(custom);
        page.selected = Some(0);
        assert_eq!(baseline_look(&page, &cfg), Builtin::Neon.look());
    }
}
