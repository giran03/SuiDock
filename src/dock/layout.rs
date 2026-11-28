//! Zone layout: left and right zones hug their edges, the center zone is centred and gets
//! whatever room is left. Widgets that do not fit are hidden from the end of the zone.

use super::{dnd, shape, Slot, GAP, PAD, SPACING};
use crate::config::Shape;
use crate::render::{Pt, Rect};
use crate::widgets::{Env, Kind};

/// The glass capsules (rect, zone) in DIPs, and the room made for a dragged widget.
pub struct Laid {
    pub capsules: Vec<(Rect, usize)>,
    pub gap: Option<Rect>,
}

/// Where a zone's room goes: in front of the slot at this index, and how wide.
type Room = Option<(usize, f32)>;

/// Lays out the slots. `edit` leaves the dragged widget out and makes room where it would
/// land; the room is dropped when the zone has no space for it, as the widget would be.
pub fn layout(zones: &mut [Vec<Slot>; 3], env: &Env, width: f32, capsules: bool, floating: bool, focusing: bool, edit: Option<dnd::Edit>) -> Laid {
    let skip = edit.map(|e| e.skip);
    // Per zone, the room asked for, then what is left of it after fitting.
    let mut rooms: [Room; 3] = [None; 3];
    if let Some(e) = edit {
        let zone = &zones[e.gap.zone];
        let at = e.gap.before.and_then(|b| zone.iter().position(|s| s.w.kind() == b)).unwrap_or(zone.len());
        rooms[e.gap.zone] = Some((at, e.gap.width));
    }
    let shaped = env.cfg.effective_shape();
    let y = shape::content_y(shaped, env.edge);
    // Space between the outermost capsules and the sides of the screen.
    let side = shape::side_margin(shaped);
    let h = env.bar;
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
    let cap_w = |z: &[Slot], room: Room| -> f32 {
        let widths = z.iter().filter(|s| s.visible).map(|s| s.rect.w).chain(room.map(|r| r.1));
        let (sum, n) = widths.fold((0.0, 0usize), |(sum, n), w| (sum + w, n + 1));
        if n > 0 { sum + SPACING * (n - 1) as f32 + 2.0 * PAD } else { 0.0 }
    };

    let (starts, widths) = if floating {
        let side_max = (width / 3.0 - GAP - 2.0 * PAD).max(0.0);
        for zi in [0, 2] {
            rooms[zi] = fit_filtered(&mut zones[zi], env, side_max, focusing, skip, rooms[zi]);
        }
        let lw = cap_w(&zones[0], rooms[0]);
        let rw = cap_w(&zones[2], rooms[2]);
        let center_max = (width - lw - rw - 4.0 * GAP - 2.0 * PAD).max(0.0);
        rooms[1] = fit_filtered(&mut zones[1], env, center_max, focusing, skip, rooms[1]);
        let cw = cap_w(&zones[1], rooms[1]);
        let non_empty = [lw > 0.0, cw > 0.0, rw > 0.0].into_iter().filter(|&b| b).count();
        let gaps = GAP * non_empty.saturating_sub(1) as f32;
        let total = lw + cw + rw + gaps;
        let mut x = ((width - total) / 2.0).max(GAP);
        let mut starts = [x; 3];
        let widths = [lw, cw, rw];
        for zi in 0..3 {
            starts[zi] = x;
            if widths[zi] > 0.0 {
                x += widths[zi] + GAP;
            }
        }
        (starts, widths)
    } else {
        // Side zones first, each limited to a third of the width.
        let side_max = (width / 3.0 - GAP - 2.0 * PAD).max(0.0);
        for zi in [0, 2] {
            rooms[zi] = fit_filtered(&mut zones[zi], env, side_max, focusing, skip, rooms[zi]);
        }
        let lw = cap_w(&zones[0], rooms[0]);
        let rw = cap_w(&zones[2], rooms[2]);
        let center_max = (width - lw - rw - 2.0 * side - 2.0 * GAP - 2.0 * PAD).max(0.0);
        rooms[1] = fit_filtered(&mut zones[1], env, center_max, focusing, skip, rooms[1]);
        let cw = cap_w(&zones[1], rooms[1]);

        let lx = side;
        let rx = width - side - rw;
        let min_c = lx + lw + GAP;
        let max_c = (rx - GAP - cw).max(min_c);
        let cx = ((width - cw) / 2.0).clamp(min_c, max_c);
        ([lx, cx, rx], [lw, cw, rw])
    };

    let mut out = Vec::new();
    let mut gap = None;
    for zi in 0..3 {
        let mut x = starts[zi] + PAD;
        let mut room = rooms[zi];
        for (i, s) in zones[zi].iter_mut().enumerate() {
            if let Some((_, w)) = room.take_if(|r| r.0 <= i) {
                gap = Some(Rect::new(x, y, w, h));
                x += w + SPACING;
            }
            if s.visible {
                s.rect = Rect::new(x, y, s.rect.w, h);
                x += s.rect.w + SPACING;
            }
        }
        if let Some((_, w)) = room {
            gap = Some(Rect::new(x, y, w, h));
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
                out.push((Rect::new(min_x, y, max_r - min_x, h), 1));
            }
        } else {
            // A flat bar spans the screen; the others stop short of its sides.
            let inset = if shaped == Shape::Flat { 0.0 } else { side };
            out.push((Rect::new(inset, y, (width - 2.0 * inset).max(0.0), h), 1));
        }
    }
    Laid { capsules: out, gap }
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
}
