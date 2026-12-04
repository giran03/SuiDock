//! The words: which fields make up the two lines, and how a line too long for its room
//! is drawn.

use super::opts::{Opts, Overflow, Size, TextAlign};
use crate::events::MediaInfo;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Rect};
use crate::theme::C;

/// Gap between the end of a scrolling line and its next round.
const LOOP_GAP: f32 = 32.0;
/// Pixels a second a long line moves.
const SPEED: f32 = 28.0;
/// Seconds a long line rests at its start.
const REST: f32 = 2.0;
const FADE_WIDTH: f32 = 24.0;

/// `1:05`, or `1:02:03` past an hour.
fn minutes(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// The title line and the details line: the first field that is on and has something to say
/// leads, the others share the second.
pub fn lines(opts: &Opts, info: &MediaInfo, position_ms: u64) -> (Option<String>, Option<String>) {
    let f = opts.fields;
    let title = if info.title.is_empty() { "Unknown".to_string() } else { info.title.clone() };
    let track = match (info.track_number, info.track_count) {
        (0, _) => String::new(),
        (n, 0) => format!("Track {n}"),
        (n, all) => format!("Track {n}/{all}"),
    };
    let player = if info.app_id.is_empty() { String::new() } else { crate::media::source_name(&info.app_id) };
    let time = if info.duration_ms > 0 { format!("{} / {}", minutes(position_ms), minutes(info.duration_ms)) } else { String::new() };
    let fields = [
        (f.title, title),
        (f.artist, info.artist.clone()),
        (f.subtitle, info.subtitle.clone()),
        (f.album, info.album.clone()),
        (f.album_artist, info.album_artist.clone()),
        (f.genre, info.genres.join(", ")),
        (f.track, track),
        (f.player, player),
        (f.time, time),
    ];
    let mut shown = fields.into_iter().filter(|(on, text)| *on && !text.is_empty()).map(|(_, text)| if opts.uppercase { text.to_uppercase() } else { text });
    let first = shown.next();
    let rest: Vec<String> = shown.collect();
    (first, (!rest.is_empty()).then(|| rest.join(" \u{b7} ")))
}

/// How one line is set.
#[derive(Clone, Copy)]
pub struct Face {
    pub font: Font,
    pub size: f32,
    pub weight: u32,
    pub height: f32,
}

/// The faces of the two lines.
pub fn faces(opts: &Opts, compact: bool) -> [Face; 2] {
    let font = if opts.mono { Font::Mono } else { Font::Text };
    let (title, detail) = match (opts.text_size, compact) {
        (Size::Small, false) => (11.5, 10.5),
        (Size::Medium, false) => (13.0, 11.5),
        (Size::Large, false) => (15.0, 12.5),
        (Size::Small, true) => (11.0, 10.5),
        (Size::Medium, true) => (12.5, 11.5),
        (Size::Large, true) => (14.0, 12.5),
    };
    [
        Face { font, size: title, weight: 600, height: (title + 4.0).round() },
        Face { font, size: detail, weight: 400, height: (detail + 3.5).round() },
    ]
}

/// `text` as it is measured: running time must not change the widget's width each second.
pub fn steady(text: &str) -> String {
    text.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect()
}

/// Where a scrolling line `over` pixels too long (including its gap) stands at `time`.
pub fn scroll_offset(period: f32, time: f32) -> f32 {
    let travel = period / SPEED;
    let t = time % (REST + travel);
    (t - REST).max(0.0) * SPEED
}

/// The same for a line that never rests: round and round at one pace.
pub fn endless_offset(period: f32, time: f32) -> f32 {
    (time * SPEED) % period
}

/// Draws one line in `r`. True when it was too long and is moving.
#[allow(clippy::too_many_arguments)]
pub fn draw_line(cv: &mut Canvas, text: &str, r: Rect, face: Face, color: C, opts: &Opts, moving: bool, time: f32) -> bool {
    if r.w <= 0.0 {
        return false;
    }
    let width = cv.measure(text, face.font, face.size, face.weight);
    let fits = width <= r.w + 0.5;
    if fits {
        let align = if opts.align == TextAlign::Center { Align::Center } else { Align::Leading };
        cv.text_font(text, r, face.font, face.size, face.weight, color, align);
        return false;
    }
    match opts.overflow {
        Overflow::Scroll | Overflow::Endless if moving => {
            let period = width + LOOP_GAP;
            let offset = if opts.overflow == Overflow::Endless { endless_offset(period, time) } else { scroll_offset(period, time) };
            let x = r.x - offset;
            cv.clip(r);
            for start in [x, x + period] {
                cv.text_font(text, Rect::new(start, r.y, width + 4.0, r.h), face.font, face.size, face.weight, color, Align::Leading);
            }
            cv.unclip();
            true
        }
        Overflow::Fade => {
            let whole = Rect::new(r.x, r.y, width + 4.0, r.h);
            let solid = (r.w - FADE_WIDTH).max(0.0);
            // The tail is drawn in slices, each fainter than the last.
            const SLICES: usize = 6;
            let slice = (r.w - solid) / SLICES as f32;
            let mut parts = vec![(r.x, solid, 1.0)];
            parts.extend((0..SLICES).map(|i| (r.x + solid + i as f32 * slice, slice, 1.0 - (i + 1) as f32 / (SLICES + 1) as f32)));
            for (x, w, alpha) in parts {
                if w <= 0.0 {
                    continue;
                }
                cv.clip(Rect::new(x, r.y, w, r.h));
                cv.push_opacity(alpha);
                cv.text_font(text, whole, face.font, face.size, face.weight, color, Align::Leading);
                cv.pop_opacity();
                cv.unclip();
            }
            false
        }
        _ => {
            cv.text_font(text, r, face.font, face.size, face.weight, color, Align::Leading);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::media::opts::Fields;

    fn info() -> MediaInfo {
        MediaInfo {
            title: "Song".into(),
            artist: "Band".into(),
            album: "Record".into(),
            genres: vec!["Pop".into(), "Rock".into()],
            track_number: 3,
            track_count: 12,
            duration_ms: 200_000,
            ..Default::default()
        }
    }

    #[test]
    fn the_first_field_leads_and_the_rest_share_a_line() {
        let classic = Opts::default();
        assert_eq!(lines(&classic, &info(), 0), (Some("Song".into()), Some("Band".into())));
        let fields = Fields { title: false, artist: false, album: true, genre: true, track: true, time: true, subtitle: true, ..Default::default() };
        let o = Opts { fields, ..Default::default() };
        assert_eq!(lines(&o, &info(), 72_000), (Some("Record".into()), Some("Pop, Rock \u{b7} Track 3/12 \u{b7} 1:12 / 3:20".into())));
        let none = Opts { fields: Fields { title: false, artist: false, ..Default::default() }, ..Default::default() };
        assert_eq!(lines(&none, &info(), 0), (None, None));
        let shout = Opts { uppercase: true, ..Default::default() };
        assert_eq!(lines(&shout, &MediaInfo::default(), 0), (Some("UNKNOWN".into()), None));
    }

    #[test]
    fn time_does_not_resize_and_long_lines_rest_before_moving() {
        assert_eq!(steady("1:12 / 3:20"), "0:00 / 0:00");
        assert_eq!(minutes(3_723_000), "1:02:03");
        assert_eq!(scroll_offset(280.0, 1.0), 0.0);
        assert!((scroll_offset(280.0, REST + 1.0) - SPEED).abs() < 0.01);
        assert_eq!(scroll_offset(280.0, REST + 280.0 / SPEED + 0.5), 0.0);
        assert!((endless_offset(280.0, 0.5) - SPEED * 0.5).abs() < 0.01);
        assert!((endless_offset(280.0, 280.0 / SPEED + 0.5) - SPEED * 0.5).abs() < 0.01);
    }
}
