//! Now playing: cover art, title and artist, previous / play-pause / next.
use serde::{Deserialize, Serialize};

use super::{Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::app;
use crate::events::{Event, MediaInfo};
use crate::media::{self, Command};
use crate::render::image::Pixels;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};

const PAD: f32 = 6.0;
const ART: f32 = 28.0;
const BTN: f32 = 26.0;
const MAX_TEXT: f32 = 220.0;
const MIN_TEXT: f32 = 40.0;
/// Fixed part of the width: padding, art, gaps and three buttons.
const FIXED: f32 = PAD + ART + 8.0 + 6.0 + BTN * 3.0 + 4.0;
const MIN_MAX_WIDTH: f32 = 100.0;
const MAX_MAX_WIDTH: f32 = 340.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaLayout {
    #[default]
    ArtTitleControls,
    TitleControls,
    Compact,
    Wide,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub layout: MediaLayout,
    pub max_width: f32,
    pub hide_idle: bool,
    pub show_controls: bool,
    #[serde(default)]
    pub art_backdrop: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            layout: MediaLayout::ArtTitleControls,
            max_width: 200.0,
            hide_idle: false,
            show_controls: true,
            art_backdrop: false,
        }
    }
}

impl Opts {
    pub fn clamped_max_width(&self) -> f32 {
        if self.max_width.is_finite() {
            self.max_width.clamp(MIN_MAX_WIDTH, MAX_MAX_WIDTH)
        } else {
            200.0
        }
    }
}

pub struct NowPlaying {
    info: Option<MediaInfo>,
    art: Option<(u64, Pixels, Option<crate::theme::C>)>,
    hover: Option<usize>,
}

impl NowPlaying {
    pub fn new() -> Self {
        NowPlaying { info: None, art: None, hover: None }
    }

    fn visible(&self, opts: &Opts) -> Option<&MediaInfo> {
        let info = self.info.as_ref()?;
        if opts.hide_idle && !info.playing {
            return None;
        }
        Some(info)
    }

    fn fixed_for(opts: &Opts, art_sz: f32) -> f32 {
        let ctrl = if !opts.show_controls {
            0.0
        } else if opts.layout == MediaLayout::Compact {
            BTN + 4.0
        } else {
            BTN * 3.0 + 4.0
        };
        let right_pad = if opts.show_controls { 0.0 } else { PAD };
        match opts.layout {
            MediaLayout::ArtTitleControls | MediaLayout::Wide => PAD + art_sz + 8.0 + 6.0 + ctrl + right_pad,
            MediaLayout::TitleControls => PAD + 6.0 + ctrl + right_pad,
            MediaLayout::Compact => PAD + art_sz + 6.0 + ctrl + right_pad,
        }
    }

    fn text_width_for(&self, max: f32, fixed: f32, compact: bool) -> f32 {
        let Some(i) = &self.info else { return 0.0 };
        let chars = if compact { i.title.chars().count() } else { i.title.chars().count().max(i.artist.chars().count()) } as f32;
        let max_t = if compact { 120.0 } else { MAX_TEXT };
        (chars * 7.0).clamp(MIN_TEXT, max_t).min((max - fixed).max(0.0))
    }

    #[allow(dead_code)]
    fn text_width(&self, max: f32) -> f32 {
        self.text_width_for(max, FIXED, false)
    }

    /// Previous, play/pause and next button rectangles inside `r`.
    fn buttons(r: Rect) -> [Rect; 3] {
        let x = r.right() - 4.0 - BTN * 3.0;
        [0, 1, 2].map(|i| Rect::new(x + BTN * i as f32, r.cy() - BTN / 2.0, BTN, BTN))
    }

    fn buttons_for(r: Rect, opts: &Opts) -> Vec<(usize, Rect)> {
        if !opts.show_controls {
            return Vec::new();
        }
        if opts.layout == MediaLayout::Compact {
            let x = r.right() - 4.0 - BTN;
            return vec![(1, Rect::new(x, r.cy() - BTN / 2.0, BTN, BTN))];
        }
        let b = Self::buttons(r);
        vec![(0, b[0]), (1, b[1]), (2, b[2])]
    }

    #[allow(dead_code)]
    fn hit(r: Rect, at: Pt) -> Option<usize> {
        Self::buttons(r).iter().position(|b| b.contains(at))
    }

    fn hit_for(r: Rect, at: Pt, opts: &Opts) -> Option<usize> {
        Self::buttons_for(r, opts).into_iter().find(|(_, b)| b.contains(at)).map(|(idx, _)| idx)
    }
}

impl Widget for NowPlaying {
    fn kind(&self) -> Kind {
        Kind::NowPlaying
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        if self.visible(&opts).is_none() {
            return 0.0;
        }
        let wide = opts.layout == MediaLayout::Wide && env.bar >= 40.0 && max >= 220.0;
        let art_sz = if wide { (env.bar - 14.0).clamp(28.0, 36.0) } else { ART };
        let cap = if wide { max.min(opts.clamped_max_width().max(260.0)) } else { max.min(opts.clamped_max_width()) };
        let fixed = Self::fixed_for(&opts, art_sz);
        let tw = self.text_width_for(cap, fixed, opts.layout == MediaLayout::Compact);
        (fixed + tw).min(cap)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        let Some(info) = self.visible(&opts) else { return };
        let t = env.t;
        let wide = opts.layout == MediaLayout::Wide && env.bar >= 40.0 && r.w >= 220.0;
        if opts.art_backdrop {
            if let Some((key, _, Some(c))) = &self.art {
                if *key == info.track_key() {
                    cv.fill_rrect(r.inset(1.0, 4.0), crate::theme::RADIUS_MD, c.a(0.18));
                }
            }
        }
        let show_art = opts.layout != MediaLayout::TitleControls;
        let compact = opts.layout == MediaLayout::Compact;
        let art_sz = if wide { (env.bar - 14.0).clamp(28.0, 36.0) } else { ART };
        if show_art {
            let art = Rect::new(r.x + PAD, r.cy() - art_sz / 2.0, art_sz, art_sz);
            match &self.art {
                Some((key, px, _)) if *key == info.track_key() => cv.image(&format!("art:{key}"), px, art, 7.0),
                _ => {
                    cv.fill_rrect(art, 7.0, t.surface3);
                    cv.icon("music_note", art.cx(), art.cy(), 16.0, t.text2, false);
                }
            }
        }
        let fixed = Self::fixed_for(&opts, art_sz);
        let tw = self.text_width_for(r.w + 1000.0, fixed, compact).min((r.w - fixed).max(0.0));
        if tw >= MIN_TEXT * 0.5 {
            let x = if show_art { r.x + PAD + art_sz + 8.0 } else { r.x + PAD };
            let title = if info.title.is_empty() { "Unknown" } else { &info.title };
            if compact {
                cv.text(title, Rect::new(x, r.cy() - 8.5, tw, 17.0), 12.5, 600, t.text, Align::Leading);
            } else {
                cv.text(title, Rect::new(x, r.cy() - 16.0, tw, 17.0), 13.0, 600, t.text, Align::Leading);
                cv.text(&info.artist, Rect::new(x, r.cy() + 1.0, tw, 15.0), 11.5, 400, t.text2, Align::Leading);
            }
        }
        if wide {
            let track = Rect::new(r.x + PAD, r.bottom() - 5.0, (r.w - PAD * 2.0).max(8.0), 2.0);
            cv.fill_rrect(track, 1.0, t.surface3);
            let frac = if info.duration_ms > 0 {
                (info.position_ms as f32 / info.duration_ms as f32).clamp(0.0, 1.0)
            } else if info.playing {
                0.35
            } else {
                0.0
            };
            if frac > 0.0 {
                cv.fill_rrect(Rect { w: (track.w * frac).max(3.0), ..track }, 1.0, t.accent);
            }
        }
        for (idx, b) in Self::buttons_for(r, &opts) {
            if self.hover == Some(idx) {
                cv.fill_circle(b.cx(), b.cy(), BTN / 2.0 - 1.0, t.surface3);
            }
            let name = match idx {
                0 => "skip_previous",
                1 => if info.playing { "pause" } else { "play_arrow" },
                _ => "skip_next",
            };
            cv.icon(name, b.cx(), b.cy(), 20.0, t.text, true);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        match Self::hit_for(r, at, &opts) {
            Some(0) => media::command(Command::Previous),
            Some(1) => media::command(Command::PlayPause),
            Some(2) => media::command(Command::Next),
            _ => return false,
        }
        true
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> bool {
        let opts = env.cfg.opt::<Opts>(Kind::NowPlaying.id());
        let next = at.and_then(|p| Self::hit_for(r, p, &opts));
        let changed = next != self.hover;
        self.hover = next;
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

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Event(Event::Media(m)) => {
                // Position updates arrive often; only redraw when something drawn changed.
                let shown = |i: &Option<crate::events::MediaInfo>| {
                    i.as_ref().map(|i| (i.title.clone(), i.artist.clone(), i.playing, i.app_id.clone()))
                };
                if shown(&self.info) == shown(m) {
                    let wide_pos = matches!((&self.info, m), (Some(a), Some(b)) if (a.position_ms / 500, a.duration_ms) != (b.position_ms / 500, b.duration_ms))
                        && env.cfg.opt::<Opts>(Kind::NowPlaying.id()).layout == MediaLayout::Wide;
                    self.info = m.clone();
                    return wide_pos;
                }
                let key = m.as_ref().map(|i| i.track_key());
                if key.is_none() || self.art.as_ref().is_some_and(|(k, _, _)| Some(*k) != key) {
                    self.art = None;
                }
                self.info = m.clone();
                true
            }
            Note::Event(Event::Artwork { key, art, .. }) => {
                match art {
                    Some(px) => self.art = Some((*key, px.clone(), px.accent())),
                    None if self.art.as_ref().is_some_and(|(k, _, _)| k == key) => self.art = None,
                    None => return false,
                }
                self.info.as_ref().is_some_and(|i| i.track_key() == *key)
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
mod tests {
    use super::*;

    #[test]
    fn opts_defaults_and_serde() {
        let d = Opts::default();
        assert_eq!(d.layout, MediaLayout::ArtTitleControls);
        assert_eq!(d.max_width, 200.0);
        assert!(!d.hide_idle);
        assert!(d.show_controls);

        let custom = Opts {
            layout: MediaLayout::Compact,
            max_width: 280.0,
            hide_idle: true,
            show_controls: false,
            ..Opts::default()
        };
        let json = serde_json::to_string(&custom).unwrap();
        let back: Opts = serde_json::from_str(&json).unwrap();
        assert_eq!(back, custom);

        let partial: Opts = serde_json::from_str("{}").unwrap();
        assert_eq!(partial, d);

        assert_eq!(Opts { max_width: 50.0, ..Default::default() }.clamped_max_width(), 100.0);
        assert_eq!(Opts { max_width: 500.0, ..Default::default() }.clamped_max_width(), 340.0);
    }

    #[test]
    fn buttons_inside_and_ordered() {
        let r = Rect::new(10.0, 0.0, 300.0, 40.0);
        let b = NowPlaying::buttons(r);
        assert!(b[0].right() <= b[1].x + 0.01 && b[1].right() <= b[2].x + 0.01);
        assert!(b[2].right() <= r.right());
        assert_eq!(NowPlaying::hit(r, Pt { x: b[1].cx(), y: r.cy() }), Some(1));
        assert_eq!(NowPlaying::hit(r, Pt { x: r.x + 2.0, y: r.cy() }), None);
    }

    #[test]
    fn text_width_clamps() {
        let mut w = NowPlaying::new();
        assert_eq!(w.text_width(500.0), 0.0);
        w.info = Some(MediaInfo { title: "x".repeat(100), ..Default::default() });
        assert_eq!(w.text_width(1000.0), MAX_TEXT);
        assert_eq!(w.text_width(FIXED + 90.0), 90.0);
    }
}
