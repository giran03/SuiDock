//! Colours read from cover art, for the music pulse.

use super::image::Pixels;
use crate::theme::C;

/// A main and a second colour by each method (see `pulse_config::CoverMode`); None when
/// the art gives that method nothing to use.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CoverColors {
    pub vivid: Option<[C; 2]>,
    pub soft: Option<[C; 2]>,
}

pub fn cover_colors(art: &Pixels) -> CoverColors {
    // The art comes from outside: the buffer must be exactly what the size says.
    let len = (art.w as usize).checked_mul(art.h as usize).and_then(|n| n.checked_mul(4));
    if art.w == 0 || art.h == 0 || len != Some(art.pbgra.len()) {
        return CoverColors::default();
    }
    CoverColors { vivid: vivid(art), soft: soft(art) }
}

/// Points sampled per axis, at most.
const SAMPLES: usize = 64;
/// Hue groups of 30 degrees, centred on 0, 30, 60 and so on.
const GROUPS: usize = 12;
/// Below this max-min spread a pixel counts as grey (compression noise, faint tints).
const MIN_CHROMA: f32 = 0.12;
/// Share of the opaque samples that must be colourful for the art to count as coloured.
const MIN_COLOURFUL: f32 = 0.02;
const SECOND_MIN_HUE: f32 = 60.0;
const SECOND_MIN_WEIGHT: f32 = 0.15;
const SECOND_LIGHTEN: f32 = 0.4;
/// HSV floors that keep a glow visible on dark glass.
const MIN_VALUE: f32 = 0.7;
const MIN_SATURATION: f32 = 0.45;

const WHITE: C = C::rgb(0xffffff);

fn max_min(rgb: [f32; 3]) -> (f32, f32) {
    let [r, g, b] = rgb;
    (r.max(g).max(b), r.min(g).min(b))
}

/// Hue in degrees, 0..360; 0 for a grey.
fn hue(rgb: [f32; 3]) -> f32 {
    let [r, g, b] = rgb;
    let (max, min) = max_min(rgb);
    let d = max - min;
    if d <= f32::EPSILON {
        return 0.0;
    }
    let sixth = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    sixth * 60.0
}

fn hue_distance(a: f32, b: f32) -> f32 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

#[derive(Clone, Copy, Default)]
struct Group {
    sum: [f32; 3],
    weight: f32,
}

impl Group {
    fn add(&mut self, rgb: [f32; 3], weight: f32) {
        for (s, v) in self.sum.iter_mut().zip(rgb) {
            *s += v * weight;
        }
        self.weight += weight;
    }

    fn merged(self, o: Group) -> Group {
        let sum = std::array::from_fn(|i| self.sum[i] + o.sum[i]);
        Group { sum, weight: self.weight + o.weight }
    }

    /// Only meaningful when `weight` is above zero.
    fn mean(&self) -> [f32; 3] {
        self.sum.map(|v| v / self.weight)
    }
}

/// Raises brightness and saturation (HSV) to their floors without moving the hue.
fn readable(rgb: [f32; 3]) -> C {
    let (max, min) = max_min(rgb);
    let spread = max - min;
    let value = max.max(MIN_VALUE);
    let saturation = (spread / max.max(f32::EPSILON)).max(MIN_SATURATION);
    // Each channel keeps its relative place between the largest and the smallest.
    let [r, g, b] = rgb.map(|v| {
        let depth = if spread > f32::EPSILON { (max - v) / spread } else { 0.0 };
        (value * (1.0 - saturation * depth)).clamp(0.0, 1.0)
    });
    C { r, g, b, a: 1.0 }
}

fn vivid(art: &Pixels) -> Option<[C; 2]> {
    let (w, h) = (art.w as usize, art.h as usize);
    let mut groups = [Group::default(); GROUPS];
    let (mut opaque, mut colourful) = (0u32, 0u32);
    for y in (0..h).step_by(h.div_ceil(SAMPLES)) {
        for x in (0..w).step_by(w.div_ceil(SAMPLES)) {
            let i = (y * w + x) * 4;
            let px = &art.pbgra[i..i + 4];
            if px[3] < 128 {
                continue;
            }
            opaque += 1;
            let rgb = [px[2], px[1], px[0]].map(|v| (v as f32 / px[3] as f32).min(1.0));
            let (max, min) = max_min(rgb);
            let chroma = max - min;
            if chroma < MIN_CHROMA {
                continue;
            }
            colourful += 1;
            let group = ((hue(rgb) + 15.0) / 30.0) as usize % GROUPS;
            groups[group].add(rgb, chroma * chroma);
        }
    }
    if colourful == 0 || (colourful as f32) < opaque as f32 * MIN_COLOURFUL {
        return None;
    }

    // The heaviest pair of adjacent groups, so a hue on a boundary isn't split. A pair
    // rather than three: two hues 60 degrees apart must not blend into the one between.
    let pair = |i: usize| groups[i].merged(groups[(i + 1) % GROUPS]);
    let start = (0..GROUPS).max_by(|&a, &b| pair(a).weight.total_cmp(&pair(b).weight))?;
    let main = pair(start);
    let main_hue = hue(main.mean());
    let free = |i: usize| i != start && i != (start + 1) % GROUPS;

    // Each remaining group, joined with its heavier remaining neighbour.
    let second = (0..GROUPS)
        .filter(|&i| free(i) && groups[i].weight > 0.0)
        .map(|i| {
            let neighbour = [(i + GROUPS - 1) % GROUPS, (i + 1) % GROUPS]
                .into_iter()
                .filter(|&n| free(n))
                .map(|n| groups[n])
                .max_by(|a, b| a.weight.total_cmp(&b.weight));
            groups[i].merged(neighbour.unwrap_or_default())
        })
        .filter(|g| g.weight >= main.weight * SECOND_MIN_WEIGHT)
        .filter(|g| hue_distance(hue(g.mean()), main_hue) >= SECOND_MIN_HUE)
        .max_by(|a, b| a.weight.total_cmp(&b.weight));

    let first = readable(main.mean());
    let second = match second {
        Some(g) => readable(g.mean()),
        None => first.lerp(WHITE, SECOND_LIGHTEN),
    };
    Some([first, second])
}

/// Longest side of the grid `soft` averages over.
const SOFT_SIDE: usize = 16;

/// SuiNotch's `average_color` (gfx.rs), with a box average standing in for its WIC
/// downscale, so both apps pick matching colours.
fn soft(art: &Pixels) -> Option<[C; 2]> {
    let (w, h) = (art.w as usize, art.h as usize);
    let scale = (SOFT_SIDE as f32 / w.max(h) as f32).min(1.0);
    let side = |v: usize| ((v as f32 * scale).round() as usize).clamp(1, v);
    let (tw, th) = (side(w), side(h));
    let (mut sum, mut n) = ([0.0f32; 3], 0.0f32);
    for ty in 0..th {
        for tx in 0..tw {
            // Averaged while still premultiplied, as a scaler does.
            let mut cell = [0u64; 4];
            let mut count = 0u64;
            for y in ty * h / th..(ty + 1) * h / th {
                for x in tx * w / tw..(tx + 1) * w / tw {
                    let i = (y * w + x) * 4;
                    for (c, v) in cell.iter_mut().zip(&art.pbgra[i..i + 4]) {
                        *c += *v as u64;
                    }
                    count += 1;
                }
            }
            let [b, g, r, a] = cell.map(|v| v as f32 / count as f32);
            if a < 0.1 * 255.0 {
                continue;
            }
            for (s, v) in sum.iter_mut().zip([r, g, b]) {
                *s += (v / a).min(1.0);
            }
            n += 1.0;
        }
    }
    if n == 0.0 {
        return None;
    }
    let mean = sum.map(|v| v / n);
    let boost = (0.85 / max_min(mean).0.max(0.05)).min(2.5);
    let [r, g, b] = mean.map(|v| (v * boost).min(1.0));
    let first = C { r, g, b, a: 1.0 };
    Some([first, first.lerp(WHITE, 0.35)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vertical stripes of opaque RGB colours, each as wide as its share in pixels.
    fn stripes(parts: &[([u8; 3], u32)]) -> Pixels {
        let w: u32 = parts.iter().map(|p| p.1).sum();
        let row: Vec<u8> = parts
            .iter()
            .flat_map(|&([r, g, b], n)| [b, g, r, 255].repeat(n as usize))
            .collect();
        Pixels { w, h: 16, pbgra: row.repeat(16) }
    }

    fn hue_of(c: C) -> f32 {
        hue([c.r, c.g, c.b])
    }

    fn close(c: C, rgb: [f32; 3]) -> bool {
        [c.r - rgb[0], c.g - rgb[1], c.b - rgb[2]].iter().all(|d| d.abs() < 0.005)
    }

    #[test]
    fn red_and_blue_stay_two_hues() {
        let [a, b] = cover_colors(&stripes(&[([220, 20, 20], 40), ([20, 20, 220], 24)])).vivid.unwrap();
        assert!(hue_distance(hue_of(a), 0.0) < 2.0, "{a:?}");
        assert!(hue_distance(hue_of(b), 240.0) < 2.0, "{b:?}");
    }

    #[test]
    fn single_hue_gets_a_lighter_second() {
        let [a, b] = cover_colors(&Pixels::solid(32, 32, [20, 20, 220, 255])).vivid.unwrap();
        assert!(close(b, [a.lerp(WHITE, 0.4).r, a.lerp(WHITE, 0.4).g, a.lerp(WHITE, 0.4).b]));
        assert!(b.luminance() > a.luminance());
    }

    #[test]
    fn hue_across_a_group_boundary_is_not_split() {
        // Hues of 10 and 20 degrees fall in different groups; blue beats either alone.
        let art = stripes(&[([220, 53, 20], 20), ([220, 87, 20], 20), ([20, 20, 220], 24)]);
        let [a, b] = cover_colors(&art).vivid.unwrap();
        assert!((hue_of(a) - 15.0).abs() < 2.0, "{a:?}");
        assert!(hue_distance(hue_of(b), 240.0) < 2.0, "{b:?}");
    }

    #[test]
    fn hues_sixty_apart_do_not_blend() {
        let art = stripes(&[([220, 20, 20], 32), ([220, 225, 20], 32)]);
        let [a, b] = cover_colors(&art).vivid.unwrap();
        let (a, b) = (hue_of(a), hue_of(b));
        assert!(hue_distance(a, b) >= 60.0, "{a} {b}");
    }

    #[test]
    fn grey_art_has_only_soft_colours() {
        for v in [0u8, 128, 255] {
            let got = cover_colors(&Pixels::solid(64, 64, [v, v, v, 255]));
            assert!(got.vivid.is_none() && got.soft.is_some(), "{v}");
        }
    }

    #[test]
    fn a_few_stray_pixels_do_not_colour_grey_art() {
        let mut art = Pixels::solid(64, 64, [128, 128, 128, 255]);
        for px in art.pbgra.chunks_exact_mut(4).take(20) {
            px.copy_from_slice(&[0, 0, 255, 255]);
        }
        assert!(cover_colors(&art).vivid.is_none());
    }

    #[test]
    fn transparent_art_gives_nothing() {
        assert_eq!(cover_colors(&Pixels::solid(32, 32, [0, 0, 0, 0])), CoverColors::default());
    }

    #[test]
    fn bad_sizes_give_nothing() {
        for (w, h, len) in [(0, 0, 0), (0, 4, 0), (4, 4, 63), (4, 4, 68), (u32::MAX, u32::MAX, 4)] {
            let art = Pixels { w, h, pbgra: vec![255; len] };
            assert_eq!(cover_colors(&art), CoverColors::default(), "{w}x{h} {len}");
        }
    }

    #[test]
    fn extreme_aspects_work() {
        for (w, h) in [(1, 1), (128, 1), (1, 128), (128, 3), (77, 128)] {
            let got = cover_colors(&Pixels::solid(w, h, [0, 0, 255, 255]));
            assert!(got.vivid.is_some() && got.soft.is_some(), "{w}x{h}");
        }
    }

    #[test]
    fn dark_and_washed_out_colours_are_raised() {
        let [dark, _] = cover_colors(&Pixels::solid(16, 16, [0, 0, 60, 255])).vivid.unwrap();
        assert!(close(dark, [MIN_VALUE, 0.0, 0.0]), "{dark:?}");
        let [pale, _] = cover_colors(&Pixels::solid(16, 16, [200, 200, 240, 255])).vivid.unwrap();
        let v = 240.0 / 255.0;
        let low = v * (1.0 - MIN_SATURATION);
        assert!(close(pale, [v, low, low]), "{pale:?}");
    }

    #[test]
    fn soft_follows_the_formula() {
        // Below the boost cap: the largest channel lands on 0.85.
        let [a, b] = cover_colors(&Pixels::solid(40, 20, [50, 100, 200, 255])).soft.unwrap();
        assert!(close(a, [0.85, 0.425, 0.2125]), "{a:?}");
        assert!(close(b, [0.9025, 0.62625, 0.488125]), "{b:?}");
        // At the cap of 2.5.
        let [dark, _] = cover_colors(&Pixels::solid(16, 16, [0, 0, 51, 255])).soft.unwrap();
        assert!(close(dark, [0.5, 0.0, 0.0]), "{dark:?}");
        // Premultiplied half-transparent pixels read as their straight colour.
        let [half, _] = cover_colors(&Pixels::solid(16, 16, [25, 50, 100, 128])).soft.unwrap();
        assert!((half.r - 0.85).abs() < 0.01 && (half.g - 0.425).abs() < 0.01, "{half:?}");
    }
}
