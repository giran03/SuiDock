//! How far into the song: a line, a ring round the art, the widget filling up, or bars
//! shaped like a waveform. The line and the bars can be clicked to jump.

use super::opts::Progress;
use crate::render::{Canvas, Rect};
use crate::theme::{Tokens, C};

const BARS: usize = 28;
const WAVE_H: f32 = 7.0;

/// The strip along the widget's foot a line or waveform lies in.
fn strip(r: Rect, pad: f32, h: f32) -> Rect {
    Rect::new(r.x + pad, r.bottom() - 3.0 - h, (r.w - pad * 2.0).max(8.0), h)
}

/// Where a click jumps to a point in the song; None for the displays that cannot be.
pub fn seek_rect(kind: Progress, r: Rect, pad: f32) -> Option<Rect> {
    matches!(kind, Progress::Line | Progress::Wave).then(|| strip(r, pad, 10.0))
}

/// The time a click at `x` in `rect` asks for.
pub fn seek_ms(rect: Rect, x: f32, duration_ms: u64) -> u64 {
    let share = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
    (f64::from(share) * duration_ms as f64) as u64
}

/// The height of bar `i` for the song `key`, 0.25..1: made up, but the song's own.
fn bar_height(key: u64, i: usize) -> f32 {
    let mixed = (key ^ (i as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    0.25 + 0.75 * ((mixed >> 40) % 1000) as f32 / 999.0
}

/// Behind everything: the widget filled up to where the song has got.
pub fn draw_fill(cv: &mut Canvas, r: Rect, share: f32, color: C) {
    let area = r.inset(1.0, 4.0);
    if share <= 0.0 {
        return;
    }
    cv.clip(Rect::new(area.x, area.y, area.w * share, area.h));
    cv.fill_rrect(area, crate::theme::RADIUS_MD, color.a(0.22));
    cv.unclip();
}

/// A ring round the art, `art` being its square.
pub fn draw_ring(cv: &mut Canvas, art: Rect, share: f32, color: C, t: &Tokens) {
    let radius = art.w / 2.0 + 2.0;
    cv.stroke_circle(art.cx(), art.cy(), radius, t.surface3, 1.5);
    cv.arc(art.cx(), art.cy(), radius, 0.0, share, color, 1.5);
}

/// The line or the waveform along the foot.
#[allow(clippy::too_many_arguments)]
pub fn draw_strip(cv: &mut Canvas, kind: Progress, r: Rect, pad: f32, share: f32, key: u64, color: C, t: &Tokens) {
    match kind {
        Progress::Line => {
            let track = strip(r, pad, 2.0);
            cv.fill_rrect(track, 1.0, t.surface3);
            if share > 0.0 {
                cv.fill_rrect(Rect { w: (track.w * share).max(3.0), ..track }, 1.0, color);
            }
        }
        Progress::Wave => {
            let area = strip(r, pad, WAVE_H);
            let step = area.w / BARS as f32;
            for i in 0..BARS {
                let h = (bar_height(key, i) * WAVE_H).max(1.5);
                let played = (i as f32 + 0.5) / BARS as f32 <= share;
                let bar = Rect::new(area.x + i as f32 * step, area.bottom() - h, (step - 1.2).max(1.0), h);
                cv.fill_rrect(bar, 0.75, if played { color } else { t.surface3 });
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Pt;

    #[test]
    fn only_a_line_or_waveform_takes_a_click_and_it_stays_in_the_song() {
        let r = Rect::new(10.0, 0.0, 200.0, 40.0);
        for kind in [Progress::None, Progress::Ring, Progress::Fill, Progress::Auto] {
            assert!(seek_rect(kind, r, 6.0).is_none());
        }
        let s = seek_rect(Progress::Line, r, 6.0).unwrap();
        assert!(s.contains(Pt { x: s.cx(), y: r.bottom() - 5.0 }) && !s.contains(Pt { x: s.cx(), y: r.cy() }));
        assert_eq!((seek_ms(s, s.x - 50.0, 1000), seek_ms(s, s.cx(), 1000), seek_ms(s, s.right() + 50.0, 1000)), (0, 500, 1000));
    }

    #[test]
    fn bars_keep_their_shape_for_a_song() {
        for i in 0..BARS {
            assert!((0.25..=1.0).contains(&bar_height(42, i)));
        }
        assert_eq!(bar_height(42, 3), bar_height(42, 3));
        assert!((0..BARS).any(|i| bar_height(42, i) != bar_height(43, i)));
    }
}
