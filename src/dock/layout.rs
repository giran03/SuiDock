//! Zone layout: left and right zones hug their edges, the center zone is centred and gets
//! whatever room is left. Widgets that do not fit are hidden from the end of the zone.

use super::{dnd, shape, Slot, GAP, PAD, SPACING};
use crate::config::{ContentAlign, Shape};
use crate::render::{Pt, Rect};
use crate::widgets::{Env, Kind};

/// Reserved horizontal space (DIPs) on each side of a scrolled capsule for edge scroll arrows.
pub const SCROLL_ARROW_W: f32 = 16.0;

/// The glass capsules (rect, zone) in DIPs, and the room made for a dragged widget.
pub struct Laid {
    pub capsules: Vec<(Rect, usize)>,
    pub gap: Option<Rect>,
    /// Unclamped content width (slots + spacing, excluding outer capsule padding) per zone.
    pub content_widths: [f32; 3],
    /// Visible inner clip rect (capsule rect inset horizontally by `pad`) per zone.
    pub inner_rects: [Rect; 3],
    /// Laid-out inline custom docks (`rect`, `inner`, `content_w`) in config order.
    pub inline: Vec<InlineDockOut>,
}

/// Input specification for one inline custom dock laid out beside the center zone.
pub struct InlineDockIn<'a> {
    pub slots: &'a mut [Slot],
    pub placement: crate::config::InlineSide,
    pub align: ContentAlign,
    pub width: Option<f32>,
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub scroll: bool,
}

/// Computed geometry for one inline custom dock.
#[derive(Clone, Copy, Debug, Default)]
pub struct InlineDockOut {
    pub rect: Rect,
    pub inner: Rect,
    pub content_w: f32,
}

/// Where a zone's room goes: in front of the slot at this index, and how wide.
type Room = Option<(usize, f32)>;

/// Optional per-call overrides for manual bar width and live edge drag-resizing.
#[derive(Clone, Copy, Debug, Default)]
pub struct LayoutOverride {
    /// Transient outer width during an active edge drag-resize:
    /// `Some((Some(zi), w))` for a separated capsule (or inline dock `100 + idx`), or `Some((None, w))` for a floating bar.
    pub live_resize: Option<(Option<usize>, f32)>,
    /// Manual bar width in DIPs when `!capsules && floating`.
    pub bar_width: Option<f32>,
    /// Optional per-monitor `(min, max)` outer capsule bounds `[left, center, right]`.
    pub capsule_bounds: Option<[(Option<f32>, Option<f32>); 3]>,
    /// Enable horizontal scrolling on overflowing zones even when `!capsules`.
    pub force_scroll: bool,
}

/// Lays out the slots. `edit` leaves the dragged widget out and makes room where it would
/// land; the room is dropped when the zone has no space for it, as the widget would be.
pub fn layout(zones: &mut [Vec<Slot>; 3], env: &Env, width: f32, capsules: bool, floating: bool, focusing: bool, edit: Option<dnd::Edit>) -> Laid {
    layout_with(zones, &mut [], env, width, capsules, floating, focusing, edit, LayoutOverride::default())
}

/// Variant of [`layout`] accepting inline custom docks and [`LayoutOverride`].
pub fn layout_with(
    zones: &mut [Vec<Slot>; 3],
    inline: &mut [InlineDockIn<'_>],
    env: &Env,
    width: f32,
    capsules: bool,
    floating: bool,
    focusing: bool,
    edit: Option<dnd::Edit>,
    ov: LayoutOverride,
) -> Laid {
    let skip = edit.map(|e| e.skip);
    // Per zone, the room asked for, then what is left of it after fitting.
    let mut rooms: [Room; 3] = [None; 3];
    if let Some(e) = edit.filter(|e| e.gap.zone < 3) {
        let zone = &zones[e.gap.zone];
        let at = e.gap.before.and_then(|b| zone.iter().position(|s| s.w.kind() == b)).unwrap_or(zone.len());
        rooms[e.gap.zone] = Some((at, e.gap.width));
    }
    let shaped = env.cfg.effective_shape();
    let y = shape::content_y(shaped, env.edge);
    // Space between the outermost capsules and the sides of the screen.
    let side = shape::side_margin(shaped);
    let h = env.bar;
    let co = &env.cfg.capsules;
    let custom = capsules && co.custom_caps;
    let gap_w = if custom { co.capsule_gap.unwrap_or(GAP) } else { GAP };
    let pad_w = if custom { co.capsule_pad.unwrap_or(PAD) } else { PAD };
    let scroll_on = (custom && co.scroll_enabled) || ov.force_scroll;
    let live_zone = ov.live_resize.and_then(|(z, w)| z.map(|zi| (zi, w)));
    let eff_bar_w = ov.live_resize.filter(|(z, _)| z.is_none()).map(|(_, w)| w).or(ov.bar_width);

    if focusing {
        for z in zones.iter_mut() {
            for s in z.iter_mut() {
                if s.w.kind().is_distracting() {
                    s.visible = false;
                    s.rect.w = 0.0;
                }
            }
        }
    }
    let raw_content_w = |z: &[Slot], room: Room| -> f32 {
        let widths = z.iter().filter(|s| s.visible).map(|s| s.rect.w).chain(room.map(|r| r.1));
        let (sum, n) = widths.fold((0.0, 0usize), |(sum, n), w| (sum + w, n + 1));
        if n > 0 { sum + SPACING * (n - 1) as f32 } else { 0.0 }
    };
    let step = crate::widgets::icon_cell(env);
    let apps_no_labels = env.cfg.opt::<crate::widgets::apps::Opts>(Kind::Apps.id()).labels == crate::widgets::apps::LabelMode::Never;
    let cap_w_from = |zone: &[Slot], cw: f32, min_inner: f32, max_inner: f32| -> f32 {
        if cw > 0.0 {
            let align = !co.scroll_loop
                && apps_no_labels
                && zone.iter().filter(|s| s.visible).all(|s| s.w.kind() == Kind::Apps);
            let arrow_total = if scroll_on && co.scroll_edge_fade && max_inner > SCROLL_ARROW_W * 2.5 {
                2.0 * SCROLL_ARROW_W
            } else {
                0.0
            };
            let inner = if scroll_on {
                aligned_scroll_inner(cw, max_inner, step, arrow_total, align)
            } else {
                cw
            }
            .max(min_inner.min(max_inner));
            inner + 2.0 * pad_w
        } else {
            0.0
        }
    };

    let zone_bounds = |zi: usize| -> (Option<f32>, Option<f32>) {
        if let Some(b) = ov.capsule_bounds {
            b[zi]
        } else if custom {
            (co.effective_min(zi), co.effective_max(zi))
        } else {
            (None, None)
        }
    };

    let side_bounds = |zi: usize, default_side: f32| -> (f32, f32) {
        let (zmin, zmax) = zone_bounds(zi);
        let mut smax = zmax.map(|m| (m - 2.0 * pad_w).max(0.0).min(default_side)).unwrap_or(default_side);
        let mut smin = zmin.map(|m| (m - 2.0 * pad_w).max(0.0).min(smax)).unwrap_or(0.0);
        if let Some((_, w)) = live_zone.filter(|(z, _)| *z == zi) {
            let live_inner = (w - 2.0 * pad_w).max(0.0).min(default_side);
            smax = live_inner;
            smin = live_inner;
        }
        (smin, smax)
    };
    let mut content_widths = [0.0f32; 3];
    let (starts, widths) = if floating {
        let default_side = (width / 3.0 - gap_w - 2.0 * pad_w).max(0.0);
        let (lmin, lmax) = side_bounds(0, default_side);
        let (rmin, rmax) = side_bounds(2, default_side);
        for (zi, smax) in [(0, lmax), (2, rmax)] {
            if scroll_on {
                rooms[zi] = measure_unclamped(&mut zones[zi], env, focusing, skip, rooms[zi]);
            } else {
                rooms[zi] = fit_filtered(&mut zones[zi], env, smax, focusing, skip, rooms[zi]);
            }
            content_widths[zi] = raw_content_w(&zones[zi], rooms[zi]);
        }
        let lw = cap_w_from(&zones[0], content_widths[0], lmin, lmax);
        let rw = cap_w_from(&zones[2], content_widths[2], rmin, rmax);
        let default_center = (width - lw - rw - 4.0 * gap_w - 2.0 * pad_w).max(0.0);
        let (cmin_opt, cmax_opt) = zone_bounds(1);
        let mut center_max = cmax_opt.map(|m| (m - 2.0 * pad_w).max(0.0).min(default_center)).unwrap_or(default_center);
        let mut center_min = cmin_opt.map(|m| (m - 2.0 * pad_w).max(0.0).min(center_max)).unwrap_or(0.0);
        if let Some((_, w)) = live_zone.filter(|(z, _)| *z == 1) {
            let live_inner = (w - 2.0 * pad_w).max(0.0).min(default_center);
            center_max = live_inner;
            center_min = live_inner;
        } else if !capsules {
            if let Some(bw) = eff_bar_w {
                let clamped_bw = bw.clamp(120.0, (width - 2.0 * gap_w).max(120.0));
                let non_empty_sides = usize::from(lw > 0.0) + usize::from(rw > 0.0);
                let side_gaps = gap_w * non_empty_sides as f32;
                let avail_c = (clamped_bw - lw - rw - side_gaps - 2.0 * pad_w).max(0.0).min(default_center);
                center_max = avail_c;
                if co.center_align == ContentAlign::Distributed && lw == 0.0 && rw == 0.0 {
                    center_min = avail_c;
                }
            }
        }
        if scroll_on {
            rooms[1] = measure_unclamped(&mut zones[1], env, focusing, skip, rooms[1]);
        } else {
            rooms[1] = fit_filtered(&mut zones[1], env, center_max, focusing, skip, rooms[1]);
        }
        content_widths[1] = raw_content_w(&zones[1], rooms[1]);
        let cw = cap_w_from(&zones[1], content_widths[1], center_min, center_max);
        let non_empty = [lw > 0.0, cw > 0.0, rw > 0.0].into_iter().filter(|&b| b).count();
        let gaps = gap_w * non_empty.saturating_sub(1) as f32;
        let total = lw + cw + rw + gaps;
        let max_x = (width - gap_w - total).max(gap_w);
        let mut x = ((width - total) / 2.0).clamp(gap_w, max_x);
        let mut starts = [x; 3];
        let widths = [lw, cw, rw];
        for zi in 0..3 {
            starts[zi] = x;
            if widths[zi] > 0.0 {
                x += widths[zi] + gap_w;
            }
        }
        if custom && co.center_lock && cw > 0.0 {
            let min_c = if lw > 0.0 { starts[0] + lw + gap_w } else { gap_w };
            let max_c = if rw > 0.0 { (starts[2] - gap_w - cw).max(min_c) } else { width - gap_w - cw };
            starts[1] = ((width - cw) / 2.0).clamp(min_c, max_c);
        }
        (starts, widths)
    } else {
        // Side zones first, each limited to a third of the width.
        let default_side = (width / 3.0 - gap_w - 2.0 * pad_w).max(0.0);
        let (lmin, lmax) = side_bounds(0, default_side);
        let (rmin, rmax) = side_bounds(2, default_side);
        for (zi, smax) in [(0, lmax), (2, rmax)] {
            if scroll_on {
                rooms[zi] = measure_unclamped(&mut zones[zi], env, focusing, skip, rooms[zi]);
            } else {
                rooms[zi] = fit_filtered(&mut zones[zi], env, smax, focusing, skip, rooms[zi]);
            }
            content_widths[zi] = raw_content_w(&zones[zi], rooms[zi]);
        }
        let lw = cap_w_from(&zones[0], content_widths[0], lmin, lmax);
        let rw = cap_w_from(&zones[2], content_widths[2], rmin, rmax);
        let default_center = (width - lw - rw - 2.0 * side - 2.0 * gap_w - 2.0 * pad_w).max(0.0);
        let (cmin_opt, cmax_opt) = zone_bounds(1);
        let mut center_max = cmax_opt.map(|m| (m - 2.0 * pad_w).max(0.0).min(default_center)).unwrap_or(default_center);
        let mut center_min = cmin_opt.map(|m| (m - 2.0 * pad_w).max(0.0).min(center_max)).unwrap_or(0.0);
        if let Some((_, w)) = live_zone.filter(|(z, _)| *z == 1) {
            let live_inner = (w - 2.0 * pad_w).max(0.0).min(default_center);
            center_max = live_inner;
            center_min = live_inner;
        }
        if scroll_on {
            rooms[1] = measure_unclamped(&mut zones[1], env, focusing, skip, rooms[1]);
        } else {
            rooms[1] = fit_filtered(&mut zones[1], env, center_max, focusing, skip, rooms[1]);
        }
        content_widths[1] = raw_content_w(&zones[1], rooms[1]);
        let cw = cap_w_from(&zones[1], content_widths[1], center_min, center_max);

        let lx = side;
        let rx = width - side - rw;
        let min_c = lx + lw + gap_w;
        let max_c = (rx - gap_w - cw).max(min_c);
        let cx = ((width - cw) / 2.0).clamp(min_c, max_c);
        ([lx, cx, rx], [lw, cw, rw])
    };

    let mut out = Vec::new();
    let mut gap = None;
    let mut inner_rects = [Rect::default(); 3];
    for zi in 0..3 {
        let raw_inner = (widths[zi] - 2.0 * pad_w).max(0.0);
        let arrow_pad = if scroll_on
            && co.scroll_edge_fade
            && content_widths[zi] > raw_inner + 0.5
            && raw_inner > SCROLL_ARROW_W * 2.5
        {
            SCROLL_ARROW_W
        } else {
            0.0
        };
        let inner_w = (raw_inner - 2.0 * arrow_pad).max(0.0);
        let inner_x = starts[zi] + pad_w + arrow_pad;
        if let Some(g) = place_slots(
            &mut zones[zi],
            inner_x,
            y,
            inner_w,
            h,
            content_widths[zi],
            rooms[zi],
            co.align(zi),
            false,
        ) {
            gap = Some(g);
        }
        if widths[zi] > 0.0 {
            inner_rects[zi] = Rect::new(inner_x, y, inner_w, h);
        }
        if capsules && widths[zi] > 0.0 {
            out.push((Rect::new(starts[zi], y, widths[zi], h), zi));
        }
    }
    if !capsules {
        if floating {
            let mut min_x = f32::MAX;
            let mut max_r = 0.0f32;
            for zi in 0..3 {
                if widths[zi] > 0.0 {
                    min_x = min_x.min(starts[zi]);
                    max_r = max_r.max(starts[zi] + widths[zi]);
                }
            }
            if max_r > min_x {
                let mut bar_x = min_x;
                let mut bar_w = max_r - min_x;
                if let Some(bw) = eff_bar_w {
                    let target_w = bw.clamp(120.0, (width - 2.0 * gap_w).max(120.0));
                    if target_w > bar_w {
                        let max_bx = (width - gap_w - target_w).max(gap_w);
                        let new_x = ((width - target_w) * 0.5).clamp(gap_w, max_bx);
                        let shift = match co.center_align {
                            ContentAlign::Left => new_x - bar_x,
                            ContentAlign::Right => (new_x + target_w) - (bar_x + bar_w),
                            ContentAlign::Center | ContentAlign::Distributed => (new_x + target_w * 0.5) - (bar_x + bar_w * 0.5),
                        };
                        if shift.abs() > 0.1 {
                            for z in zones.iter_mut() {
                                for s in z.iter_mut() {
                                    if s.visible {
                                        s.rect.x += shift;
                                    }
                                }
                            }
                            for ir in inner_rects.iter_mut() {
                                if ir.w > 0.0 {
                                    ir.x += shift;
                                }
                            }
                            if let Some(ref mut g) = gap {
                                g.x += shift;
                            }
                        }
                        bar_x = new_x;
                        bar_w = target_w;
                    }
                }
                out.push((Rect::new(bar_x, y, bar_w, h), 1));
            }
        } else {
            // A flat bar spans the screen; the others stop short of its sides.
            let inset = if shaped == Shape::Flat { 0.0 } else { side };
            out.push((Rect::new(inset, y, (width - 2.0 * inset).max(0.0), h), 1));
        }
    }
    // Measure inline custom docks and center [left-inline..., main center, right-inline...] by average.
    let mut inline_out = vec![InlineDockOut::default(); inline.len()];
    if !inline.is_empty() {
        let mut inline_widths = vec![0.0f32; inline.len()];
        let mut inline_cws = vec![0.0f32; inline.len()];
        let edit_inline = edit.filter(|e| e.gap.zone >= 100).map(|e| (e.gap.zone - 100, e.gap.before, e.gap.width));
        for (idx, d) in inline.iter_mut().enumerate() {
            if focusing {
                for s in d.slots.iter_mut() {
                    if s.w.kind().is_distracting() {
                        s.visible = false;
                        s.rect.w = 0.0;
                    }
                }
            }
            let room = edit_inline.filter(|(zi, _, _)| *zi == idx).map(|(_, before, w)| {
                let at = before.and_then(|b| d.slots.iter().position(|s| s.w.kind() == b)).unwrap_or(d.slots.len());
                (at, w)
            });
            if d.scroll {
                measure_unclamped(d.slots, env, focusing, skip, room);
            } else {
                fit_filtered(d.slots, env, (width * 0.45).max(120.0), focusing, skip, room);
            }
            let icw = raw_content_w(d.slots, room);
            inline_cws[idx] = icw;
            let live_w = live_zone.and_then(|(z, w)| (z == 100 + idx).then_some(w));
            let target_w = live_w.or(d.width);
            let outer_w = if let Some(w) = target_w {
                w.clamp(80.0, (width - 2.0 * gap_w).max(80.0))
            } else if icw > 0.0 {
                let mut w = icw + 2.0 * pad_w;
                if let Some(min_w) = d.min_width {
                    w = w.max(min_w);
                }
                if let Some(max_w) = d.max_width {
                    w = w.min(max_w);
                }
                w
            } else {
                // Empty custom dock still keeps a small drop target pill so users can drag widgets onto it.
                80.0
            };
            inline_widths[idx] = outer_w;
        }
        let main_idx = out.iter().position(|c| c.1 == 1);
        let main_rect = main_idx.map(|i| out[i].0);
        let main_w = main_rect.map_or(0.0, |r| r.w);
        let left_inline_w: f32 = inline.iter().enumerate().filter(|(_, d)| d.placement == crate::config::InlineSide::Left).map(|(i, _)| inline_widths[i] + gap_w).sum();
        let right_inline_w: f32 = inline.iter().enumerate().filter(|(_, d)| d.placement == crate::config::InlineSide::Right).map(|(i, _)| inline_widths[i] + gap_w).sum();
        let total_group_w = left_inline_w + main_w + right_inline_w;
        let min_c = if let Some(lc) = out.iter().find(|c| c.1 == 0) { lc.0.right() + gap_w } else { gap_w };
        let max_c = if let Some(rc) = out.iter().find(|c| c.1 == 2) { (rc.0.x - gap_w).max(min_c) } else { width - gap_w };
        let mut gx = ((width - total_group_w) * 0.5).clamp(min_c, (max_c - total_group_w).max(min_c));

        let placements: Vec<crate::config::InlineSide> = inline.iter().map(|d| d.placement).collect();
        let mut inline_gap: Option<Rect> = None;
        let mut place_inline = |idx: usize, x_pos: f32| {
            let w = inline_widths[idx];
            let icw = inline_cws[idx];
            let raw_inner = (w - 2.0 * pad_w).max(0.0);
            let arrow_pad = if inline[idx].scroll && co.scroll_edge_fade && icw > raw_inner + 0.5 && raw_inner > SCROLL_ARROW_W * 2.5 {
                SCROLL_ARROW_W
            } else {
                0.0
            };
            let inner_w = (raw_inner - 2.0 * arrow_pad).max(0.0);
            let inner_x = x_pos + pad_w + arrow_pad;
            let iroom = edit_inline.filter(|(zi, _, _)| *zi == idx).map(|(_, before, w)| {
                let at = before.and_then(|b| inline[idx].slots.iter().position(|s| s.w.kind() == b)).unwrap_or(inline[idx].slots.len());
                (at, w)
            });
            let align = inline[idx].align;
            if let Some(g) = place_slots(inline[idx].slots, inner_x, y, inner_w, h, icw, iroom, align, true) {
                inline_gap = Some(g);
            }
            let r = Rect::new(x_pos, y, w, h);
            let inner = Rect::new(x_pos + pad_w + arrow_pad, y, inner_w, h);
            inline_out[idx] = InlineDockOut { rect: r, inner, content_w: icw };
        };

        for (idx, &pl) in placements.iter().enumerate() {
            if pl == crate::config::InlineSide::Left {
                place_inline(idx, gx);
                gx += inline_widths[idx] + gap_w;
            }
        }
        if let (Some(mi), Some(mr)) = (main_idx, main_rect) {
            let shift = gx - mr.x;
            if shift.abs() > 0.1 {
                out[mi].0.x += shift;
                if capsules {
                    for s in zones[1].iter_mut() {
                        if s.visible {
                            s.rect.x += shift;
                        }
                    }
                    if inner_rects[1].w > 0.0 {
                        inner_rects[1].x += shift;
                    }
                } else {
                    for z in zones.iter_mut() {
                        for s in z.iter_mut() {
                            if s.visible {
                                s.rect.x += shift;
                            }
                        }
                    }
                    for ir in inner_rects.iter_mut() {
                        if ir.w > 0.0 {
                            ir.x += shift;
                        }
                    }
                }
                if let Some(ref mut g) = gap {
                    g.x += shift;
                }
            }
            gx += mr.w + gap_w;
        }
        for (idx, &pl) in placements.iter().enumerate() {
            if pl == crate::config::InlineSide::Right {
                place_inline(idx, gx);
                gx += inline_widths[idx] + gap_w;
            }
        }
        for o in &inline_out {
            out.push((o.rect, 1));
        }
        if let Some(ig) = inline_gap {
            gap = Some(ig);
        }
    }
    Laid { capsules: out, gap, content_widths, inner_rects, inline: inline_out }
}

/// Positions visible `slots` (plus optional drag `room`) inside `inner_x..inner_x + inner_w`.
#[allow(clippy::too_many_arguments)]
fn place_slots(
    slots: &mut [Slot],
    inner_x: f32,
    y: f32,
    inner_w: f32,
    h: f32,
    content_w: f32,
    mut room: Room,
    align: ContentAlign,
    clamp_gap: bool,
) -> Option<Rect> {
    let slack = (inner_w - content_w).max(0.0);
    let item_count = slots.iter().filter(|s| s.visible).count() + usize::from(room.is_some());
    let (mut x, step_gap) = match align {
        ContentAlign::Left => (inner_x, SPACING),
        ContentAlign::Center => (inner_x + slack * 0.5, SPACING),
        ContentAlign::Right => (inner_x + slack, SPACING),
        ContentAlign::Distributed if item_count >= 2 && slack > 0.0 => (inner_x, SPACING + slack / (item_count - 1) as f32),
        ContentAlign::Distributed => (inner_x + slack * 0.5, SPACING),
    };
    let make_gap = |gx: f32, rw: f32| {
        if clamp_gap {
            let l = gx.max(inner_x);
            let r = (gx + rw).min(inner_x + inner_w);
            Rect::new(l, y, (r - l).max(0.0), h)
        } else {
            Rect::new(gx, y, rw, h)
        }
    };
    let mut gap = None;
    for (i, s) in slots.iter_mut().enumerate() {
        if let Some((_, rw)) = room.take_if(|r| r.0 <= i) {
            gap = Some(make_gap(x, rw));
            x += rw + step_gap;
        }
        if s.visible {
            s.rect = Rect::new(x, y, s.rect.w, h);
            x += s.rect.w + step_gap;
        }
    }
    if let Some((_, rw)) = room {
        gap = Some(make_gap(x, rw));
    }
    gap
}

/// Measures all slots of one zone without hiding overflowing items (for scrollable capsules).
fn measure_unclamped(zone: &mut [Slot], env: &Env, focusing: bool, skip: Option<Kind>, room: Room) -> Room {
    for s in zone.iter_mut() {
        if skip == Some(s.w.kind()) || (focusing && s.w.kind().is_distracting()) {
            s.visible = false;
            s.rect.w = 0.0;
            continue;
        }
        let w = s.w.width(env, 10_000.0).max(0.0);
        s.visible = w > 0.0;
        s.rect.w = w;
    }
    room
}

/// Measures the slots of one zone and hides the trailing ones that do not fit in `max`. The
/// room for a dragged widget takes its turn in line, as the widget will; returns it if it fits.
fn fit_filtered(zone: &mut [Slot], env: &Env, max: f32, focusing: bool, skip: Option<Kind>, room: Room) -> Room {
    let mut used = 0.0;
    let mut kept = None;
    let mut take = |used: &mut f32, r: (usize, f32)| {
        if *used + r.1 <= max + 0.5 {
            *used += r.1 + SPACING;
            kept = Some(r);
        }
    };
    for (i, s) in zone.iter_mut().enumerate() {
        if let Some(r) = room.filter(|r| r.0 == i) {
            take(&mut used, r);
        }
        if skip == Some(s.w.kind()) || (focusing && s.w.kind().is_distracting()) {
            s.visible = false;
            s.rect.w = 0.0;
            continue;
        }
        let left = (max - used).max(0.0);
        let w = s.w.width(env, left).max(0.0);
        s.visible = w > 0.0 && used + w <= max + 0.5;
        s.rect.w = w;
        if s.visible {
            used += w + SPACING;
        }
    }
    if let Some(r) = room.filter(|r| r.0 >= zone.len()) {
        take(&mut used, r);
    }
    kept
}

pub fn zone_at(caps: &[(Rect, usize)], p: Pt) -> Option<usize> {
    caps.iter().find(|(r, _)| r.contains(p)).map(|c| c.1)
}

/// Scale factor (`0.72..=1.0`) for items near the horizontal edges of a clipped, scrollable
/// capsule when `carousel_taper` is enabled.
pub fn carousel_taper_scale(cx: f32, clip: Rect, bar: f32) -> f32 {
    let reach = (bar * 1.15).max(44.0);
    let edge_dist = (cx - clip.x).min(clip.right() - cx).max(0.0);
    let zone_t = (edge_dist / reach).clamp(0.0, 1.0);
    0.72 + 0.28 * zone_t
}

/// Clamps an overflowing scrollable zone's inner width, snapping down to an integer multiple
/// of `step` (outside the reserved `arrow_total` gutters) when `align` is set so icons aren't
/// sliced in half at rest or snap stops.
fn aligned_scroll_inner(cw: f32, max_inner: f32, step: f32, arrow_total: f32, align: bool) -> f32 {
    if align && cw > max_inner + 0.5 && step > 0.0 {
        let avail = (max_inner - arrow_total).max(0.0);
        let aligned = (avail / step).floor() * step;
        if aligned >= step {
            return aligned + arrow_total;
        }
    }
    cw.min(max_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::theme;
    use crate::widgets;
    use windows::Win32::Foundation::{HWND, RECT};

    fn slot(k: Kind) -> Slot {
        Slot { w: widgets::create(k), rect: Rect::default(), visible: true }
    }

    #[test]
    fn floating_centers_and_focus_hides_distracting() {
        let cfg = Config::default();
        let env = Env {
            t: &theme::DARK,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: HWND::default(),
            scale: 1.0,
            bar: 52.0,
            icon: 24.0,
            edge: cfg.edge,
            monitor: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            window: RECT { left: 0, top: 1000, right: 1920, bottom: 1080 },
            primary: true,
            multi: false,
        };
        let mut zones = [vec![slot(Kind::Start)], vec![slot(Kind::Apps)], vec![slot(Kind::Notifications), slot(Kind::ShowDesktop)]];
        let caps = layout(&mut zones, &env, 1000.0, true, true, true, None).capsules;
        // Notifications is hidden during focus mode.
        assert!(!zones[2][0].visible);
        assert!(zones[2][1].visible);
        // Floating capsules are grouped around the horizontal center (500.0).
        let left_edge = caps.first().unwrap().0.x;
        let right_edge = caps.last().unwrap().0.right();
        let mid = (left_edge + right_edge) / 2.0;
        assert!((mid - 500.0).abs() < 1.0);
    }

    #[test]
    fn a_drag_takes_the_widget_out_and_makes_room_where_it_would_land() {
        let cfg = Config::default();
        let env = Env {
            t: &theme::DARK,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: HWND::default(),
            scale: 1.0,
            bar: 52.0,
            icon: 24.0,
            edge: cfg.edge,
            monitor: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            window: RECT { left: 0, top: 1000, right: 1920, bottom: 1080 },
            primary: true,
            multi: false,
        };
        let mut zones = [vec![slot(Kind::Start)], Vec::new(), vec![slot(Kind::Notifications), slot(Kind::ShowDesktop)]];
        // Start goes between the two on the right; its own zone empties.
        let edit = dnd::Edit { skip: Kind::Start, gap: dnd::Gap { zone: 2, before: Some(Kind::ShowDesktop), width: 44.0 } };
        let laid = layout(&mut zones, &env, 1000.0, true, false, false, Some(edit));
        let gap = laid.gap.expect("room");
        assert!(!zones[0][0].visible);
        assert!(zones[2][0].rect.right() <= gap.x && gap.right() <= zones[2][1].rect.x);
        assert_eq!(laid.capsules.iter().map(|c| c.1).collect::<Vec<_>>(), [2]);
        // Into the empty centre: a capsule appears around the room.
        let edit = dnd::Edit { skip: Kind::Notes, gap: dnd::Gap { zone: 1, before: None, width: 44.0 } };
        let laid = layout(&mut zones, &env, 1000.0, true, false, false, Some(edit));
        let (gap, centre) = (laid.gap.expect("room"), laid.capsules.iter().find(|c| c.1 == 1).expect("capsule").0);
        assert!(centre.x < gap.x && gap.right() < centre.right());
        // No room: none is made.
        let edit = dnd::Edit { skip: Kind::Notes, gap: dnd::Gap { zone: 0, before: None, width: 900.0 } };
        assert!(layout(&mut zones, &env, 1000.0, true, false, false, Some(edit)).gap.is_none());
    }

    #[test]
    fn separate_capsules_clamp_max_width_and_preserve_content_width() {
        let mut cfg = Config::default();
        cfg.capsules.custom_caps = true;
        cfg.capsules.scroll_enabled = true;
        cfg.capsules.max_center_width = Some(220.0);
        let env = Env {
            t: &theme::DARK,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: HWND::default(),
            scale: 1.0,
            bar: 52.0,
            icon: 24.0,
            edge: cfg.edge,
            monitor: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            window: RECT { left: 0, top: 1000, right: 1920, bottom: 1080 },
            primary: true,
            multi: false,
        };
        let mut zones = [
            vec![slot(Kind::Start)],
            vec![slot(Kind::Volume), slot(Kind::Pomodoro), slot(Kind::Notifications), slot(Kind::Clock), slot(Kind::ShowDesktop), slot(Kind::Search)],
            vec![slot(Kind::Battery)],
        ];
        let laid = layout(&mut zones, &env, 1200.0, true, true, false, None);
        let center = laid.capsules.iter().find(|c| c.1 == 1).expect("center capsule").0;
        assert!((center.w - 220.0).abs() < 0.5);
        assert!(laid.content_widths[1] > laid.inner_rects[1].w);
        assert!(zones[1].iter().all(|s| s.visible));
    }

    #[test]
    fn non_looping_scrolled_apps_align_inner_width_to_whole_cells() {
        let step = 44.0;
        let arrows = 2.0 * SCROLL_ARROW_W;
        let cw = 6.0 * step;
        let max_inner = 3.5 * step + arrows;
        let inner = aligned_scroll_inner(cw, max_inner, step, arrows, true);
        assert!((inner - (3.0 * step + arrows)).abs() < 0.01);
        // When alignment is off (e.g., seamless loop), preserve exact max_inner.
        let unaligned = aligned_scroll_inner(cw, max_inner, step, arrows, false);
        assert!((unaligned - max_inner).abs() < 0.01);
    }

    #[test]
    fn separate_capsules_enforce_min_widths_and_center_content() {
        let mut cfg = Config::default();
        cfg.capsules.custom_caps = true;
        cfg.capsules.min_center_width = Some(300.0);
        cfg.capsules.min_side_width = Some(160.0);
        let env = Env {
            t: &theme::DARK,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: HWND::default(),
            scale: 1.0,
            bar: 52.0,
            icon: 24.0,
            edge: cfg.edge,
            monitor: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            window: RECT { left: 0, top: 1000, right: 1920, bottom: 1080 },
            primary: true,
            multi: false,
        };
        let mut zones = [vec![slot(Kind::Start)], vec![slot(Kind::Search)], vec![slot(Kind::ShowDesktop)]];
        let laid = layout(&mut zones, &env, 1200.0, true, true, false, None);
        let left = laid.capsules.iter().find(|c| c.1 == 0).expect("left").0;
        let center = laid.capsules.iter().find(|c| c.1 == 1).expect("center").0;
        let right = laid.capsules.iter().find(|c| c.1 == 2).expect("right").0;
        assert!((left.w - 160.0).abs() < 0.5);
        assert!((center.w - 300.0).abs() < 0.5);
        assert!((right.w - 160.0).abs() < 0.5);
        assert!((zones[1][0].rect.cx() - center.cx()).abs() < 0.5);
    }

    #[test]
    fn carousel_taper_scale_shrinks_near_clipped_edges_and_is_one_in_center() {
        let clip = Rect::new(100.0, 0.0, 200.0, 48.0);
        let edge = carousel_taper_scale(100.0, clip, 48.0);
        let near = carousel_taper_scale(122.0, clip, 48.0);
        let mid = carousel_taper_scale(200.0, clip, 48.0);
        let right_near = carousel_taper_scale(278.0, clip, 48.0);
        assert!((edge - 0.72).abs() < 0.001);
        assert!(near > edge && near < mid);
        assert!((mid - 1.0).abs() < 0.001);
        assert!((right_near - near).abs() < 0.001);
    }

    #[test]
    fn bar_width_and_live_resize_override_clamp_and_expand() {
        let cfg = Config::default();
        let env = Env {
            t: &theme::DARK,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: HWND::default(),
            scale: 1.0,
            bar: 52.0,
            icon: 24.0,
            edge: cfg.edge,
            monitor: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            window: RECT { left: 0, top: 1000, right: 1920, bottom: 1080 },
            primary: true,
            multi: false,
        };
        let mut zones = [vec![slot(Kind::Start)], vec![slot(Kind::Search)], vec![slot(Kind::ShowDesktop)]];
        let laid = layout_with(
            &mut zones,
            &mut [],
            &env,
            1200.0,
            false,
            true,
            false,
            None,
            LayoutOverride { bar_width: Some(420.0), ..Default::default() },
        );
        let bar = laid.capsules[0].0;
        assert!((bar.w - 420.0).abs() < 0.5);
        assert!((bar.cx() - 600.0).abs() < 0.5);

        // Live resize on separated center capsule overrides width directly.
        let laid_sep = layout_with(
            &mut zones,
            &mut [],
            &env,
            1200.0,
            true,
            true,
            false,
            None,
            LayoutOverride { live_resize: Some((Some(1), 260.0)), ..Default::default() },
        );
        let center = laid_sep.capsules.iter().find(|c| c.1 == 1).expect("center").0;
        assert!((center.w - 260.0).abs() < 0.5);
    }

    #[test]
    fn center_and_inline_dock_center_by_average() {
        let cfg = Config::default();
        let env = Env {
            t: &theme::DARK,
            cfg: &cfg,
            now: chrono::Local::now(),
            hwnd: HWND::default(),
            scale: 1.0,
            bar: 52.0,
            icon: 24.0,
            edge: cfg.edge,
            monitor: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            window: RECT { left: 0, top: 1000, right: 1920, bottom: 1080 },
            primary: true,
            multi: false,
        };
        let mut zones = [Vec::new(), vec![slot(Kind::Search)], Vec::new()];
        let mut inline_slots = vec![slot(Kind::Notes)];
        let mut inline = [InlineDockIn {
            slots: &mut inline_slots,
            placement: crate::config::InlineSide::Right,
            align: ContentAlign::Center,
            width: Some(120.0),
            min_width: None,
            max_width: None,
            scroll: true,
        }];
        let laid = layout_with(&mut zones, &mut inline, &env, 1200.0, true, true, false, None, LayoutOverride::default());
        let center = laid.capsules.iter().find(|c| c.1 == 1).expect("center").0;
        let inline_r = laid.inline[0].rect;
        // Placed to the right of center, with combined group centered around 600.0.
        assert!(inline_r.x > center.right());
        let avg_cx = (center.x + inline_r.right()) * 0.5;
        assert!((avg_cx - 600.0).abs() < 0.5);

        // Dragging a wide widget onto a narrow inline dock (`gap.zone == 100`) clamps the gap inside the capsule.
        let edit = dnd::Edit { skip: Kind::NowPlaying, gap: dnd::Gap { zone: 100, before: None, width: 220.0 } };
        let laid_edit = layout_with(&mut zones, &mut inline, &env, 1200.0, true, true, false, Some(edit), LayoutOverride::default());
        let g_rect = laid_edit.gap.expect("inline gap");
        let i_rect = laid_edit.inline[0].rect;
        assert!(g_rect.x >= i_rect.x && g_rect.right() <= i_rect.right());
    }

    #[test]
    fn content_align_anchors_and_distributes_slots() {
        let mut cfg = Config::default();
        cfg.capsules.custom_caps = true;
        cfg.capsules.min_left_width = Some(240.0);
        fn mk_env(c: &Config) -> Env<'_> {
            Env {
                t: &theme::DARK,
                cfg: c,
                now: chrono::Local::now(),
                hwnd: HWND::default(),
                scale: 1.0,
                bar: 52.0,
                icon: 24.0,
                edge: c.edge,
                monitor: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
                window: RECT { left: 0, top: 1000, right: 1920, bottom: 1080 },
                primary: true,
                multi: false,
            }
        }

        // Left alignment anchors first slot at inner_rects[0].x
        cfg.capsules.left_align = ContentAlign::Left;
        let mut zones = [vec![slot(Kind::Notes), slot(Kind::Todos)], Vec::new(), Vec::new()];
        let laid_l = layout_with(&mut zones, &mut [], &mk_env(&cfg), 1200.0, true, true, false, None, LayoutOverride::default());
        assert!((zones[0][0].rect.x - laid_l.inner_rects[0].x).abs() < 0.1);

        // Right alignment anchors last slot at inner_rects[0].right()
        cfg.capsules.left_align = ContentAlign::Right;
        let laid_r = layout_with(&mut zones, &mut [], &mk_env(&cfg), 1200.0, true, true, false, None, LayoutOverride::default());
        assert!((zones[0][1].rect.right() - laid_r.inner_rects[0].right()).abs() < 0.1);

        // Distributed alignment anchors first at left and last at right
        cfg.capsules.left_align = ContentAlign::Distributed;
        let laid_d = layout_with(&mut zones, &mut [], &mk_env(&cfg), 1200.0, true, true, false, None, LayoutOverride::default());
        assert!((zones[0][0].rect.x - laid_d.inner_rects[0].x).abs() < 0.1);
        assert!((zones[0][1].rect.right() - laid_d.inner_rects[0].right()).abs() < 0.1);
    }
}
