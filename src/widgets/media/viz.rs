//! The visualizer: bars, dots or a wave. It dances to made-up levels unless the user
//! asked it to listen, in which case only the ten levels of `sensors::spectrum` reach it.

use super::opts::Visualizer;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::spectrum::{Levels, BANDS};
use crate::theme::C;

/// Width it takes beside the text.
pub const WIDTH: f32 = 30.0;
/// How much of the last level is left a frame later.
const DECAY: f32 = 0.78;

/// Levels that look like music without hearing any.
pub fn made_up(time: f32) -> [f32; BANDS] {
    std::array::from_fn(|i| {
        let i = i as f32;
        let a = (time * (3.1 + i * 0.47) + i * 1.7).sin();
        let b = (time * (5.3 - i * 0.31) + i * 0.9).sin();
        (0.5 + 0.32 * a + 0.18 * b).clamp(0.08, 1.0)
    })
}

/// Linear amplitudes spread out so that quiet music still shows.
pub fn heard(levels: Levels) -> [f32; BANDS] {
    levels.bands.map(|v| if v.is_finite() { (v.max(0.0) * 6.0).sqrt().min(1.0) } else { 0.0 })
}

/// Jumps up at once and falls back gently.
pub fn eased(last: &mut [f32; BANDS], next: [f32; BANDS]) -> [f32; BANDS] {
    for (l, n) in last.iter_mut().zip(next) {
        *l = n.max(*l * DECAY);
    }
    *last
}

pub fn draw(cv: &mut Canvas, style: Visualizer, r: Rect, levels: &[f32; BANDS], colors: [C; 2]) {
    let step = r.w / BANDS as f32;
    let color = |i: usize| colors[0].lerp(colors[1], i as f32 / (BANDS - 1) as f32);
    match style {
        Visualizer::Off => {}
        Visualizer::Bars => {
            for (i, level) in levels.iter().enumerate() {
                let h = (level * r.h).max(2.0);
                let w = (step - 1.5).clamp(1.5, 8.0);
                cv.fill_rrect(Rect::new(r.x + i as f32 * step, r.cy() - h / 2.0, w, h), w / 2.0, color(i));
            }
        }
        Visualizer::Dots => {
            for (i, level) in levels.iter().enumerate() {
                let x = r.x + (i as f32 + 0.5) * step;
                let radius = (step * 0.42).min(3.0);
                cv.fill_circle(x, r.bottom() - radius - level * (r.h - 2.0 * radius), radius * (0.6 + 0.4 * level), color(i));
            }
        }
        Visualizer::Wave => {
            let point = |i: usize| {
                let side = if i.is_multiple_of(2) { -1.0 } else { 1.0 };
                Pt { x: r.x + i as f32 * r.w / (BANDS - 1) as f32, y: r.cy() + side * levels[i] * r.h / 2.0 }
            };
            for i in 1..BANDS {
                cv.line(point(i - 1), point(i), color(i), 1.6);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_stay_in_range_and_fall_gently() {
        for t in 0..400 {
            assert!(made_up(t as f32 * 0.037).iter().all(|v| (0.0..=1.0).contains(v)));
        }
        let loud = Levels { bands: [4.0; BANDS], ..Default::default() };
        assert_eq!(heard(loud), [1.0; BANDS]);
        let odd = Levels { bands: [f32::NAN; BANDS], ..Default::default() };
        assert_eq!(heard(odd), [0.0; BANDS]);
        let mut last = [1.0; BANDS];
        assert_eq!(eased(&mut last, [0.0; BANDS]), [DECAY; BANDS]);
        assert_eq!(eased(&mut last, [0.9; BANDS]), [0.9; BANDS]);
    }
}
