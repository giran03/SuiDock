//! Now playing: cover art, the track's words and transport buttons, styled as the user
//! likes. `opts` holds the choices, the other modules draw one thing each.

mod art;
mod color;
mod motion;
pub mod opts;
mod progress;
mod text;
mod viz;

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

pub use opts::{MediaLayout, Opts};

use super::{Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::app;
use crate::dock::pulse::away;
use crate::dock::pulse::color::Fade;
use crate::events::{Event, MediaInfo};
use crate::media::{self, Command};
use crate::render::image::Pixels;
use crate::render::palette::{self, CoverColors};
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::spectrum::{self, BANDS};
use crate::theme::{self, C};
use opts::{ArtStyle, Background, ButtonStyle, Paint, Progress, Transition, Visualizer};

const PAD: f32 = 6.0;
const BTN: f32 = 26.0;

/// Transport button cell, kept inside the bar.
fn btn(env: &Env) -> f32 {
    (BTN * super::icon_zoom(env)).round().min((env.bar - 4.0).max(BTN * 0.6))
}
const ART_GAP: f32 = 8.0;
const TEXT_GAP: f32 = 6.0;
const MAX_TEXT: f32 = 220.0;
const MAX_COMPACT_TEXT: f32 = 120.0;
const MIN_TEXT: f32 = 40.0;
/// Least widget width and bar height at which Wide differs from Full.
const WIDE_ROOM: f32 = 220.0;
const WIDE_BAR: f32 = 40.0;
const FRAME_MS: u32 = 33;
/// The same without a graphics card, where each frame costs more.
const CPU_FRAME_MS: u32 = 66;
/// How long a widget may go undrawn before it stops listening.
const UNSEEN: Duration = Duration::from_secs(2);
const PREVIOUS: usize = 0;
const PLAY: usize = 1;
const NEXT: usize = 2;
const SWITCH: usize = 3;

struct Art {
    key: u64,
    pixels: Pixels,
    colors: CoverColors,
    blur: Option<Pixels>,
}

impl Art {
    fn new(key: u64, pixels: Pixels, colors: CoverColors) -> Art {
        let blur = art::blurred(&pixels);
        Art { key, pixels, colors, blur }
    }

    /// The cover's two colors; None for a grey one.
    fn pair(&self) -> Option<[C; 2]> {
        self.colors.vivid.or(self.colors.soft)
    }
}

#[derive(Default)]
pub struct NowPlaying {
    info: Option<MediaInfo>,
    /// When `info` was reported.
    read: Option<Instant>,
    playback: motion::Playback,
    art: Option<Art>,
    /// When the track last changed.
    changed: Option<Instant>,
    hover: Option<usize>,
    /// The pointer is on the widget.
    inside: bool,
    /// The made-up track of the settings preview.
    sample: bool,
    /// The last drawing had a line scrolling.
    scrolling: Cell<bool>,
    fade: RefCell<Fade>,
    /// Open only while the visualizer is listening to music that plays.
    listener: RefCell<Option<spectrum::Listener>>,
    /// When it was last read: a widget no longer drawn lets go of it.
    listened: Cell<Option<Instant>>,
    /// The dock is out of sight: no listening.
    hidden: bool,
    levels: RefCell<[f32; BANDS]>,
}

/// Where everything goes in a widget drawn in `r`.
struct Parts {
    wide: bool,
    /// The art, as tall as it is meant to be.
    art: Rect,
    text: Rect,
    /// The visualizer's place beside the text.
    beside: Option<Rect>,
    buttons: Vec<(usize, Rect)>,
}

fn motion_allowed(opts: &Opts) -> bool {
    opts.motion && crate::sys::animations_enabled()
}

fn frame() -> u32 {
    if crate::render::running_on_cpu() {
        CPU_FRAME_MS
    } else {
        FRAME_MS
    }
}

/// The frame for a line going round without rest: twice as often, or the steady
/// movement shows its steps.
fn scroll_frame(opts: &Opts) -> u32 {
    if opts.overflow == opts::Overflow::Endless {
        frame() / 2
    } else {
        frame()
    }
}

/// True when something on the widget moves for as long as music plays.
fn keeps_moving(opts: &Opts) -> bool {
    art::spins(opts.art_shown()) || opts.visualizer != Visualizer::Off || opts.drift
}

/// True when something on the widget follows the song second by second.
fn follows_song(opts: &Opts, wide: bool) -> bool {
    opts.fields.time || opts.karaoke || opts.progress_shown(wide) != Progress::None || opts.buttons == ButtonStyle::Ring
}

/// How often the settings preview wants a new frame; None while its sample holds still.
pub fn preview_frame_ms(cfg: &crate::config::Config) -> Option<u32> {
    let opts = cfg.opt::<Opts>(Kind::NowPlaying.id());
    if !motion_allowed(&opts) {
        None
    } else if keeps_moving(&opts) || matches!(opts.overflow, opts::Overflow::Scroll | opts::Overflow::Endless) {
        Some(scroll_frame(&opts))
    } else {
        follows_song(&opts, opts.layout == MediaLayout::Wide).then_some(500)
    }
}

impl NowPlaying {
    pub fn new() -> Self {
        NowPlaying::default()
    }

    /// A made-up track with every field filled and cover art colorful enough to show
    /// what takes its colors.
    fn placeholder() -> Self {
        const SIDE: u32 = 32;
        let info = MediaInfo {
            title: "Your song title".into(),
            artist: "Artist name".into(),
            album: "Album name".into(),
            album_artist: "Album artist".into(),
            subtitle: "Subtitle".into(),
            genres: vec!["Genre".into()],
            track_number: 3,
            track_count: 12,
            app_id: "Spotify.exe".into(),
            playing: true,
            position_ms: 72_000,
            duration_ms: 200_000,
            sources: 2,
            ..Default::default()
        };
        let pbgra = (0..SIDE * SIDE)
            .flat_map(|i| {
                let t = (i % SIDE + i / SIDE) as u8 * 2;
                [220 - t, 80 + t, 130 + t, 255]
            })
            .collect();
        let pixels = Pixels { w: SIDE, h: SIDE, pbgra };
        let colors = palette::cover_colors(&pixels);
        NowPlaying {
            art: Some(Art::new(info.track_key(), pixels, colors)),
            info: Some(info),
            playback: motion::Playback::always(),
            sample: true,
            ..NowPlaying::default()
        }
    }

    fn visible(&self, opts: &Opts) -> Option<&MediaInfo> {
        let info = self.info.as_ref()?;
        if opts.hide_idle && !info.playing {
            return None;
        }
        Some(info)
    }

    fn position(&self, info: &MediaInfo, now: Instant) -> u64 {
        if self.sample {
            (info.position_ms + (motion::clock() * 1000.0) as u64) % info.duration_ms.max(1)
        } else {
            motion::position_ms(info, self.read, now)
        }
    }

    /// The cover of the track that is on, not the one before.
    fn cover(&self, info: &MediaInfo) -> Option<&Art> {
        self.art.as_ref().filter(|a| a.key == info.track_key())
    }

    fn button_ids(opts: &Opts, sources: usize) -> Vec<usize> {
        if !opts.show_controls {
            return Vec::new();
        }
        let compact = opts.layout == MediaLayout::Compact;
        [
            (PREVIOUS, opts.show_prev && !compact),
            (PLAY, opts.show_play),
            (NEXT, opts.show_next && !compact),
            (SWITCH, opts.show_switch && sources >= 2),
        ]
        .into_iter()
        .filter_map(|(id, on)| on.then_some(id))
        .collect()
    }

    /// The widget's width without its text, and the pieces that make it up.
    fn fixed(opts: &Opts, side: f32, buttons: usize, btn: f32) -> f32 {
        let art = art::width(opts.art_shown(), side);
        let art = if art > 0.0 { art + ART_GAP } else { 0.0 };
        let viz = if Self::viz_beside(opts) { TEXT_GAP + viz::WIDTH } else { 0.0 };
        let controls = if buttons > 0 { btn * buttons as f32 + 4.0 } else { PAD };
        PAD + art + TEXT_GAP + viz + controls
    }

    fn viz_beside(opts: &Opts) -> bool {
        opts.visualizer != Visualizer::Off && !opts.viz_behind
    }

    fn parts(&self, r: Rect, env: &Env, opts: &Opts, sources: usize) -> Parts {
        let wide = opts.layout == MediaLayout::Wide && env.bar >= WIDE_BAR && r.w >= WIDE_ROOM;
        let side = art::side(opts.art_size, wide, env.bar);
        let ids = Self::button_ids(opts, sources);
        let art_w = art::width(opts.art_shown(), side);
        let art = Rect::new(r.x + PAD, r.cy() - side / 2.0, art_w, side);
        let x = if art_w > 0.0 { art.right() + ART_GAP } else { r.x + PAD };
        let room = (r.w - Self::fixed(opts, side, ids.len(), btn(env))).max(0.0);
        let text = Rect::new(x, r.y, room, r.h);
        let beside = Self::viz_beside(opts).then(|| {
            let h = side.min(22.0);
            // With no words it follows the art directly.
            let left = if room > 0.0 { text.right() + TEXT_GAP } else { x };
            Rect::new(left, r.cy() - h / 2.0, viz::WIDTH, h)
        });
        let b = btn(env);
        let first = r.right() - 4.0 - b * ids.len() as f32;
        let buttons = ids.into_iter().enumerate().map(|(i, id)| (id, Rect::new(first + b * i as f32, r.cy() - b / 2.0, b, b))).collect();
        Parts { wide, art, text, beside, buttons }
    }

    fn button_at(&self, at: Pt, r: Rect, env: &Env, opts: &Opts) -> Option<usize> {
        let info = self.visible(opts)?;
        self.parts(r, env, opts, info.sources).buttons.into_iter().find(|(_, b)| b.contains(at)).map(|(id, _)| id)
    }

    /// The time a click at `at` asks the player to jump to.
    fn seek_at(&self, at: Pt, r: Rect, env: &Env, opts: &Opts) -> Option<u64> {
        let info = self.visible(opts).filter(|i| opts.click_seek && i.duration_ms > 0)?;
        let wide = self.parts(r, env, opts, info.sources).wide;
        let strip = progress::seek_rect(opts.progress_shown(wide), r, PAD)?;
        strip.contains(at).then(|| progress::seek_ms(strip, at.x, info.duration_ms))
    }

    /// What the visualizer shows now, opening or closing the capture to match.
    fn levels(&self, env: &Env, opts: &Opts, playing: bool) -> [f32; BANDS] {
        let live = playing && motion_allowed(opts);
        // Nor while locked or behind a fullscreen app, as the music pulse.
        let may_listen = !self.hidden && !away::locked() && !away::game_or_fullscreen_active();
        if !(live && may_listen && opts.viz_real && opts.visualizer != Visualizer::Off) || self.sample {
            self.listener.replace(None);
        }
        let next = if !live {
            [0.08; BANDS]
        } else if opts.viz_real && !self.sample && !may_listen {
            [0.0; BANDS]
        } else if opts.viz_real && !self.sample {
            self.listened.set(Some(Instant::now()));
            let mut listener = self.listener.borrow_mut();
            listener.get_or_insert_with(Default::default).read(&env.cfg.pulse_output).map_or([0.0; BANDS], viz::heard)
        } else {
            viz::made_up(motion::clock())
        };
        viz::eased(&mut self.levels.borrow_mut(), next)
    }

    fn draw_background(&self, cv: &mut Canvas, r: Rect, opts: &Opts, cover: Option<&Art>, pair: Option<[C; 2]>) {
        let area = r.inset(1.0, 4.0);
        let alpha = opts.strength.alpha();
        match (opts.backdrop(), cover, pair) {
            (Background::Tint, _, Some([a, _])) => cv.fill_rrect(area, theme::RADIUS_MD, a.a(alpha)),
            (Background::Gradient, _, Some([a, b])) => {
                if let Some(ink) = cv.gradient(Pt { x: area.x, y: area.y }, Pt { x: area.right(), y: area.y }, a, b) {
                    cv.fill_rrect_ink(area, theme::RADIUS_MD, &ink, alpha);
                }
            }
            (Background::Blur, Some(art), _) => {
                if let Some(blur) = &art.blur {
                    cv.push_opacity(alpha * 1.4);
                    cv.image(&format!("artblur:{}", art.key), blur, area, theme::RADIUS_MD);
                    cv.pop_opacity();
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_buttons(&self, cv: &mut Canvas, buttons: &[(usize, Rect)], opts: &Opts, playing: bool, share: f32, accent: C, env: &Env) {
        let t = env.t;
        for &(id, b) in buttons {
            let hovered = self.hover == Some(id);
            if hovered {
                cv.fill_circle(b.cx(), b.cy(), b.w / 2.0 - 1.0, t.surface3);
            }
            let name = match id {
                PREVIOUS => "skip_previous",
                PLAY if playing => "pause",
                PLAY => "play_arrow",
                NEXT => "skip_next",
                _ => "swap_horiz",
            };
            let mut ink = t.icon();
            if id == PLAY {
                match opts.buttons {
                    ButtonStyle::Plain => {}
                    ButtonStyle::Filled => {
                        cv.fill_circle(b.cx(), b.cy(), b.w / 2.0 - 2.0, t.accent);
                        ink = t.on_accent;
                    }
                    ButtonStyle::Ring => {
                        cv.stroke_circle(b.cx(), b.cy(), b.w / 2.0 - 2.0, t.surface3, 1.6);
                        cv.arc(b.cx(), b.cy(), b.w / 2.0 - 2.0, 0.0, share, accent, 1.6);
                    }
                }
            }
            let size = (if id == PLAY && opts.buttons != ButtonStyle::Plain { 17.0 } else { 20.0 }) * b.w / BTN;
            cv.icon(name, b.cx(), b.cy(), size, ink, true);
        }
    }
}

impl Widget for NowPlaying {
    fn kind(&self) -> Kind {
        Kind::NowPlaying
    }

    fn preview_sample(&self, env: &Env) -> Option<Box<dyn Widget>> {
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        let wanted = opts.placeholder_preview || self.visible(&opts).is_none();
        wanted.then(|| Box::new(NowPlaying::placeholder()) as Box<dyn Widget>)
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        let Some(info) = self.visible(&opts) else { return 0.0 };
        let wide = opts.layout == MediaLayout::Wide && env.bar >= WIDE_BAR && max >= WIDE_ROOM;
        let side = art::side(opts.art_size, wide, env.bar);
        let chosen = if wide { opts.clamped_max_width().max(260.0) } else { opts.clamped_max_width() };
        // A wider kind of art and a visualizer come on top, so that they do not eat the words.
        let wider = (art::width(opts.art_shown(), side) - side).max(0.0);
        let beside = if Self::viz_beside(&opts) { TEXT_GAP + viz::WIDTH } else { 0.0 };
        let cap = max.min(chosen + wider + beside);
        let buttons = Self::button_ids(&opts, info.sources).len();
        let fixed = Self::fixed(&opts, side, buttons, btn(env));
        let compact = opts.layout == MediaLayout::Compact;
        let (first, second) = text::lines(&opts, info, self.position(info, Instant::now()));
        // Nothing but the art and the visualizer: the same gap on both sides.
        if first.is_none() && buttons == 0 {
            let art = art::width(opts.art_shown(), side);
            let gap = if art > 0.0 && Self::viz_beside(&opts) { ART_GAP } else { 0.0 };
            let viz = if Self::viz_beside(&opts) { viz::WIDTH } else { 0.0 };
            return (PAD * 2.0 + art + gap + viz).min(cap);
        }
        let widest = [first, second.filter(|_| !compact)]
            .into_iter()
            .zip(text::faces(&opts, compact))
            .filter_map(|(line, face)| Some(env.measure(&text::steady(&line?), face.font, face.size, face.weight).ceil() + 2.0))
            .fold(None, |most: Option<f32>, w| Some(most.map_or(w, |m| m.max(w))));
        let most = if compact { MAX_COMPACT_TEXT } else { MAX_TEXT };
        let words = widest.map_or(0.0, |w| w.clamp(MIN_TEXT, most).min((cap - fixed).max(0.0)));
        (fixed + words).min(cap)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        let Some(info) = self.visible(&opts) else {
            self.listener.replace(None);
            return;
        };
        let t = env.t;
        let now = Instant::now();
        let animate = motion_allowed(&opts);
        let moving = animate && info.playing;
        let parts = self.parts(r, env, &opts, info.sources);
        let position = self.position(info, now);
        let share = motion::fraction(position, info.duration_ms).unwrap_or(0.0);
        let cover = self.cover(info);
        let pair = cover.and_then(Art::pair).map(|pair| {
            let shown = self.fade.borrow_mut().toward(pair, !animate, now);
            if opts.drift && moving {
                color::drifted(shown, motion::clock())
            } else {
                shown
            }
        });
        let title_color = color::text_color(&opts.title_color, t.text, pair.map(|p| p[0]), t);
        let detail_color = color::text_color(&opts.detail_color, t.text2, pair.map(|p| p[1]), t);
        let uses_cover = opts.drift || opts.title_color == Paint::Cover || opts.detail_color == Paint::Cover;
        let accent = match pair {
            Some([a, _]) if uses_cover => color::readable(a, t.surface_solid, t.text),
            _ => t.accent,
        };

        let dim = opts.dim_paused && !info.playing;
        if dim {
            cv.push_opacity(0.55);
        }
        self.draw_background(cv, r, &opts, cover, pair);
        let progress_kind = opts.progress_shown(parts.wide);
        if progress_kind == Progress::Fill {
            progress::draw_fill(cv, r, share, accent);
        }
        let levels = (opts.visualizer != Visualizer::Off).then(|| self.levels(env, &opts, info.playing));
        if levels.is_none() {
            self.listener.replace(None);
        }
        let viz_colors = pair.map_or([t.accent, t.accent], |[a, b]| [color::readable(a, t.surface_solid, t.text), color::readable(b, t.surface_solid, t.text)]);
        if let (Some(levels), true) = (&levels, opts.viz_behind) {
            cv.push_opacity(0.35);
            viz::draw(cv, opts.visualizer, parts.text.inset(0.0, 8.0), levels, viz_colors);
            cv.pop_opacity();
        }

        // A new track arrives: the art and the words come in together.
        let arrived = if animate && opts.transition != Transition::None { motion::transition(self.changed, now) } else { 1.0 };
        let entering = arrived < 1.0;
        if entering {
            cv.clip(r);
        }
        let shifted = (entering && opts.transition == Transition::Slide).then(|| cv.push_offset(0.0, (1.0 - arrived) * 12.0));
        if entering && opts.transition != Transition::Flip {
            cv.push_opacity(arrived);
        }

        let style = opts.art_shown();
        if style != ArtStyle::Hidden {
            let main = cover.and_then(|a| a.colors.vivid.or(a.colors.soft)).map_or(t.accent, |p| p[0]);
            let square = Rect::new(parts.art.x, parts.art.y, parts.art.h, parts.art.h);
            if opts.glow {
                cv.glow(r, theme::RADIUS_MD, Pt { x: square.cx(), y: square.cy() }, square.w, main.a(0.55));
            }
            let flipped = (entering && opts.transition == Transition::Flip)
                .then(|| cv.push_transform(Pt { x: parts.art.cx(), y: parts.art.cy() }, 0.0, arrived.max(0.05), 1.0));
            let image = cover.map(|a| (a.key, &a.pixels));
            let disc = art::Disc {
                angle: if animate { self.playback.angle(opts.spin.rpm(), now) } else { 0.0 },
                out: self.playback.out(animate, now),
                record: opts.record,
                tonearm: opts.tonearm,
            };
            art::draw(cv, style, &art::Cover { image, color: main }, parts.art, &disc, t);
            if progress_kind == Progress::Ring {
                progress::draw_ring(cv, square, share, accent, t);
            }
            if let Some(old) = flipped {
                cv.pop_transform(old);
            }
        }

        let compact = opts.layout == MediaLayout::Compact;
        let (first, second) = text::lines(&opts, info, position);
        let second = second.filter(|_| !compact);
        let [head, detail] = text::faces(&opts, compact);
        let mut scrolling = false;
        if parts.text.w >= MIN_TEXT * 0.5 {
            // Clear of the waveform, which stands taller than a line.
            let lift = if progress_kind == Progress::Wave { 3.0 } else { 0.0 };
            let middle = r.cy() - lift;
            let time = motion::clock();
            if let Some(line) = &first {
                let y = if second.is_some() { middle + 1.0 - head.height } else { middle - head.height / 2.0 };
                let at = Rect::new(parts.text.x, y, parts.text.w, head.height);
                scrolling |= text::draw_line(cv, line, at, head, title_color, &opts, moving, time);
                if opts.karaoke && share > 0.0 {
                    let sung = if opts.title_color == Paint::Cover { t.accent } else { pair.map_or(t.accent, |p| color::readable(p[0], t.surface_solid, t.text)) };
                    cv.clip(Rect { w: at.w * share, ..at });
                    text::draw_line(cv, line, at, head, sung, &opts, moving, time);
                    cv.unclip();
                }
            }
            if let Some(line) = &second {
                let y = if first.is_some() { middle + 1.0 } else { middle - detail.height / 2.0 };
                scrolling |= text::draw_line(cv, line, Rect::new(parts.text.x, y, parts.text.w, detail.height), detail, detail_color, &opts, moving, time);
            }
        }
        self.scrolling.set(scrolling);

        if entering && opts.transition != Transition::Flip {
            cv.pop_opacity();
        }
        if let Some(old) = shifted {
            cv.pop_transform(old);
        }
        if entering {
            cv.unclip();
        }

        if let (Some(levels), Some(place)) = (&levels, parts.beside) {
            viz::draw(cv, opts.visualizer, place, levels, viz_colors);
        }
        progress::draw_strip(cv, progress_kind, r, PAD, share, info.track_key(), accent, t);
        if !opts.hover_controls || self.inside || self.sample {
            self.draw_buttons(cv, &parts.buttons, &opts, info.playing, share, accent, env);
        }
        if dim {
            cv.pop_opacity();
        }
    }

    fn unseen(&mut self, unseen: bool) {
        self.hidden = unseen;
        if unseen {
            self.listener.replace(None);
            self.listened.set(None);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        match self.button_at(at, r, env, &opts) {
            Some(PREVIOUS) => media::command(Command::Previous),
            Some(PLAY) => media::command(Command::PlayPause),
            Some(NEXT) => media::command(Command::Next),
            Some(_) => media::command(Command::NextSource),
            None => {
                let Some(ms) = self.seek_at(at, r, env, &opts) else { return false };
                media::command(Command::Seek(ms));
                // Shown at once; the player's report follows.
                if let Some(info) = self.info.as_mut() {
                    info.position_ms = ms;
                    self.read = Some(Instant::now());
                }
            }
        }
        true
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> bool {
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        let next = at.and_then(|p| self.button_at(p, r, env, &opts));
        let inside = at.is_some();
        let changed = next != self.hover || (opts.hover_controls && inside != self.inside);
        self.hover = next;
        self.inside = inside;
        changed
    }

    fn hover_pill(&self) -> bool {
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let i = self.info.as_ref()?;
        let mut s = i.title.clone();
        if !i.artist.is_empty() {
            s.push_str(" — ");
            s.push_str(&i.artist);
        }
        if !i.app_id.is_empty() {
            s.push_str(" · ");
            s.push_str(&media::source_name(&i.app_id));
        }
        Some(s)
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        let info = self.visible(&opts).filter(|i| i.playing)?;
        let listening = self.listener.borrow().is_some();
        (listening || follows_song(&opts, opts.layout == MediaLayout::Wide && info.duration_ms > 0)).then_some(1000)
    }

    fn frame_ms(&self, env: &Env) -> Option<u32> {
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        let info = self.visible(&opts).filter(|_| motion_allowed(&opts))?;
        let now = Instant::now();
        let settling = (opts.transition != Transition::None && motion::transition(self.changed, now) < 1.0)
            || (opts.art_shown() == ArtStyle::Sleeve && self.playback.sliding(now))
            || self.fade.borrow().fading();
        let running = info.playing && (keeps_moving(&opts) || self.scrolling.get());
        (settling || running).then(|| if info.playing && self.scrolling.get() { scroll_frame(&opts) } else { frame() })
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Event(Event::Media(m)) => {
                let now = Instant::now();
                // Position updates arrive often; only redraw when something drawn changed.
                let drawn = |i: &Option<MediaInfo>| i.clone().map(|i| MediaInfo { position_ms: 0, ..i });
                let same = drawn(&self.info) == drawn(m);
                let moved = matches!((&self.info, m), (Some(a), Some(b)) if a.position_ms / 500 != b.position_ms / 500);
                let key = |i: &Option<MediaInfo>| i.as_ref().map(MediaInfo::track_key);
                if self.info.is_some() && key(&self.info) != key(m) {
                    self.changed = Some(now);
                }
                if m.is_none() || self.art.as_ref().is_some_and(|a| key(m) != Some(a.key)) {
                    self.art = None;
                }
                self.playback.set(m.as_ref().is_some_and(|i| i.playing), now);
                self.info = m.clone();
                self.read = Some(now);
                if !m.as_ref().is_some_and(|i| i.playing) {
                    self.listener.replace(None);
                }
                if !same {
                    return true;
                }
                let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
                moved && follows_song(&opts, opts.layout == MediaLayout::Wide)
            }
            Note::Event(Event::Artwork { key, art, colors }) => {
                match art {
                    Some(pixels) => self.art = Some(Art::new(*key, pixels.clone(), *colors)),
                    None if self.art.as_ref().is_some_and(|a| a.key == *key) => self.art = None,
                    None => return false,
                }
                self.info.as_ref().is_some_and(|i| i.track_key() == *key)
            }
            Note::Tick => {
                // Nothing drew it lately: it is out of sight, so stop listening.
                if self.listened.get().is_some_and(|at| at.elapsed() > UNSEEN) {
                    self.listener.replace(None);
                    self.listened.set(None);
                    return false;
                }
                self.tick_ms(env).is_some()
            }
            Note::Setting => {
                let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
                if !(opts.viz_real && opts.visualizer != Visualizer::Off) {
                    self.listener.replace(None);
                }
                false
            }
            _ => false,
        }
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        vec![
            MenuItem::new(10, "Layout: Art, title & controls", o.layout == MediaLayout::ArtTitleControls),
            MenuItem::new(11, "Layout: Title & controls", o.layout == MediaLayout::TitleControls),
            MenuItem::new(12, "Layout: Compact", o.layout == MediaLayout::Compact),
        ]
    }

    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        let mut o = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        o.layout = match id {
            10 => MediaLayout::ArtTitleControls,
            11 => MediaLayout::TitleControls,
            12 => MediaLayout::Compact,
            _ => return false,
        };
        app::update_config(move |c| c.set_opt(Kind::NowPlaying.id(), &o));
        true
    }
}

#[cfg(test)]
mod tests;
