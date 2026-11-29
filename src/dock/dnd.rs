//! Moving widgets by dragging, along the dock or from the Customize window onto a dock: where
//! a drop lands, the room the dock makes for it, the skeleton shown there, the springs that
//! move everything, and the card that follows the pointer.
//!
//! Nothing here runs between drags: a dock redraws only when the drop target changes or while
//! something is still moving, and the card is drawn when what it says changes and otherwise
//! only moved.

use std::collections::HashMap;

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use super::{popup, Dock, Slot};
use crate::anim::Spring;
use crate::app::{self, App};
use crate::config::{Config, Edge};
use crate::render::{Canvas, Rect};
use crate::theme::{self, Tokens};
use crate::widgets::{self, Env, Kind};

/// How far past the dock's inner edge a drag from Customize already counts as on it, DIPs.
const REACH: f32 = 36.0;
/// How far a capsule reaches past its widgets, DIPs.
const ZONE_PAD: f32 = super::PAD;

/// Where a dragged widget would go. `before` names the widget it goes in front of (None: the
/// end of the zone), which stays right when hidden widgets sit in between.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gap {
    pub zone: usize,
    pub before: Option<Kind>,
    pub width: f32,
}

/// What the layout leaves out and what it makes room for.
#[derive(Clone, Copy, Debug)]
pub struct Edit {
    /// The widget being dragged: it takes no space where it was.
    pub skip: Kind,
    pub gap: Gap,
}

/// A visible widget where the layout put it, before any animation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub kind: Kind,
    pub x: f32,
    pub w: f32,
}

/// The layout a drop is aimed at.
#[derive(Clone, Debug, Default)]
pub struct Targets {
    pub zones: [Vec<Span>; 3],
    /// Inline custom docks (`(rect, spans)`), indexed at `100 + idx`.
    pub inline: Vec<(Rect, Vec<Span>)>,
    /// The room made for the dragged widget, with its zone.
    pub gap: Option<(usize, Rect)>,
}

impl Targets {
    pub fn read(zones: &[Vec<Slot>; 3], gap: Option<(usize, Rect)>) -> Targets {
        Self::read_with(zones, &[], gap)
    }

    pub fn read_with(zones: &[Vec<Slot>; 3], inline: &[(Rect, &[Slot])], gap: Option<(usize, Rect)>) -> Targets {
        let spans = |z: &[Slot]| z.iter().filter(|s| s.visible).map(|s| Span { kind: s.w.kind(), x: s.rect.x, w: s.rect.w }).collect();
        let inline = inline.iter().map(|(r, sl)| (*r, spans(sl))).collect();
        Targets { zones: [spans(&zones[0]), spans(&zones[1]), spans(&zones[2])], inline, gap }
    }

    /// The zone and neighbour for a drop at `x`: inline custom docks or the zone whose widgets
    /// (or room) are under the pointer, else the third of the dock, in front of the first widget
    /// whose middle is past the pointer.
    pub fn aim(&self, x: f32, width: f32, skip: Kind) -> (usize, Option<Kind>) {
        if let Some((idx, (_, spans))) = self.inline.iter().enumerate().find(|(idx, (r, sp))| {
            let zi = 100 + *idx;
            let gap = self.gap.filter(|g| g.0 == zi).map(|g| (g.1.x, g.1.right()));
            let lo = gap.map_or(r.x, |g| r.x.min(g.0));
            let hi = gap.map_or(r.right(), |g| r.right().max(g.1));
            let _ = sp;
            x >= lo - ZONE_PAD * 0.5 && x < hi + ZONE_PAD * 0.5
        }) {
            let before = spans.iter().find(|s| s.kind != skip && x < s.x + s.w / 2.0).map(|s| s.kind);
            return (100 + idx, before);
        }
        let under = (0..3).find(|&z| {
            // The dragged widget counts too: it is only listed before any room is made.
            let spans = self.zones[z].iter().map(|s| (s.x, s.x + s.w));
            let gap = self.gap.filter(|g| g.0 == z).map(|g| (g.1.x, g.1.right()));
            let extent = spans.chain(gap).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
            extent.is_some_and(|(a, b)| x >= a - ZONE_PAD && x < b + ZONE_PAD)
        });
        let zone = under.unwrap_or(if x < width / 3.0 {
            0
        } else if x > width * 2.0 / 3.0 {
            2
        } else {
            1
        });
        let before = self.zones[zone].iter().find(|s| s.kind != skip && x < s.x + s.w / 2.0).map(|s| s.kind);
        (zone, before)
    }
}

/// About how wide a widget not yet on the dock will be, from the width of an icon cell. The
/// real width takes over once it is there. No widget is built to ask it: dropping a spare one
/// is not free of effects (a Pomodoro's ends focus mode).
fn new_width(kind: Kind, cell: f32) -> f32 {
    match kind {
        Kind::ShowDesktop => 14.0,
        Kind::Apps => cell * 3.0,
        Kind::Volume => cell + 56.0,
        Kind::Battery | Kind::VirtualDesktops => cell + 20.0,
        Kind::Clock | Kind::ScreenTime | Kind::Pomodoro | Kind::Timer => cell + 44.0,
        Kind::Timeline => 140.0,
        Kind::NowPlaying => 220.0,
        _ => cell,
    }
}

/// Puts `kind` into `zone` in front of `before` (at the end without it), taking it out of
/// wherever it was.
pub fn move_widget(cfg: &mut Config, kind: Kind, zone: usize, before: Option<Kind>) {
    move_widget_target(cfg, None, kind, zone, before);
}

/// Puts `kind` into `inline_id` (when `Some`) or main `zone` in front of `before`, removing it
/// from any zone or custom dock it was in.
pub fn move_widget_target(cfg: &mut Config, inline_id: Option<&str>, kind: Kind, zone: usize, before: Option<Kind>) {
    for z in [&mut cfg.left, &mut cfg.center, &mut cfg.right] {
        z.retain(|id| id != kind.id());
    }
    for cd in &mut cfg.custom_docks {
        cd.widgets.retain(|id| id != kind.id());
    }
    if let Some(target_id) = inline_id {
        if let Some(cd) = cfg.custom_docks.iter_mut().find(|d| d.id == target_id) {
            let at = before.and_then(|b| cd.widgets.iter().position(|id| id == b.id())).unwrap_or(cd.widgets.len());
            cd.widgets.insert(at, kind.id().to_string());
            return;
        }
    }
    let list = match zone {
        0 => &mut cfg.left,
        1 => &mut cfg.center,
        _ => &mut cfg.right,
    };
    let at = before.and_then(|b| list.iter().position(|id| id == b.id())).unwrap_or(list.len());
    list.insert(at, kind.id().to_string());
}

/// True when the screen point `at` is on the dock occupying `window` (its shown rectangle) or
/// just past its inner edge. Never reaches a neighbouring monitor.
fn reaches(at: (i32, i32), window: RECT, monitor: RECT, edge: Edge, scale: f32) -> bool {
    let reach = (REACH * scale) as i32;
    let (top, bottom) = match edge {
        Edge::Bottom => (window.top - reach, monitor.bottom),
        Edge::Top => (monitor.top, window.bottom + reach),
    };
    let (x, y) = at;
    x >= window.left.max(monitor.left) && x < window.right.min(monitor.right) && y >= top.max(monitor.top) && y < bottom.min(monitor.bottom)
}

/// A widget's position and size on its way somewhere.
#[derive(Clone, Copy)]
struct Glide {
    x: Spring,
    w: Spring,
}

impl Glide {
    fn at(x: f32, w: f32) -> Glide {
        Glide { x: Spring::new(x, 0.3, 0.86), w: Spring::new(w, 0.3, 0.86) }
    }

    fn follow(&mut self, x: f32, w: f32, dt: f32, animate: bool) -> bool {
        self.x.set(x);
        self.w.set(w);
        if !animate {
            self.x.snap(x);
            self.w.snap(w);
            return false;
        }
        let a = self.x.step(dt);
        let b = self.w.step(dt);
        a | b
    }
}

/// Springs for everything a drag moves. Lives from the start of a drag until the dock is
/// still again.
#[derive(Default)]
pub struct Motion {
    slots: HashMap<Kind, Glide>,
    caps: [Option<Glide>; 3],
    gap: Option<(Glide, Spring)>,
    /// The widget just dropped, settling into its place.
    landing: Option<(Kind, Spring)>,
}

/// What to draw for the room made: its rectangle now, and how far it has appeared.
#[derive(Clone, Copy)]
pub struct Skeleton {
    pub rect: Rect,
    pub shown: f32,
}

impl Motion {
    /// Starts from the layout on screen, so that the first change is already animated.
    pub fn from(zones: &[Vec<Slot>; 3], capsules: &[(Rect, usize)]) -> Motion {
        let mut m = Motion::default();
        for s in zones.iter().flatten().filter(|s| s.visible) {
            m.slots.insert(s.w.kind(), Glide::at(s.rect.x, s.rect.w));
        }
        for (r, zone) in capsules {
            if *zone < 3 && m.caps[*zone].is_none() {
                m.caps[*zone] = Some(Glide::at(r.x, r.w));
            }
        }
        m
    }

    /// Lets the dropped widget settle in where the skeleton was.
    pub fn land(&mut self, kind: Kind) {
        if let Some((glide, _)) = self.gap.take() {
            self.slots.insert(kind, glide);
        }
        let mut shown = Spring::new(0.0, 0.34, 0.8);
        shown.set(1.0);
        self.landing = Some((kind, shown));
    }

    /// How far the just-dropped widget has settled; None for every other widget.
    pub fn landing(&self, kind: Kind) -> Option<f32> {
        self.landing.filter(|l| l.0 == kind).map(|l| l.1.value)
    }

    /// Moves the freshly laid out rectangles to where the springs have them. Returns the
    /// skeleton to draw, and whether anything is still moving.
    pub fn apply(&mut self, zones: &mut [Vec<Slot>; 3], capsules: &mut [(Rect, usize)], gap: Option<Rect>, dt: f32, animate: bool) -> (Option<Skeleton>, bool) {
        let mut moving = false;
        let mut seen = Vec::new();
        for s in zones.iter_mut().flatten().filter(|s| s.visible) {
            let kind = s.w.kind();
            seen.push(kind);
            let glide = self.slots.entry(kind).or_insert_with(|| Glide::at(s.rect.x, s.rect.w));
            moving |= glide.follow(s.rect.x, s.rect.w, dt, animate);
            // The width follows the layout at once: widgets measure themselves.
            s.rect.x = glide.x.value;
        }
        self.slots.retain(|k, _| seen.contains(k));
        for zone in 0..3 {
            let Some((r, _)) = capsules.iter_mut().find(|c| c.1 == zone) else {
                self.caps[zone] = None;
                continue;
            };
            // A zone that was empty grows its capsule from a pill in the middle.
            let glide = self.caps[zone].get_or_insert_with(|| Glide::at(r.cx() - r.h / 2.0, r.h.min(r.w)));
            moving |= glide.follow(r.x, r.w, dt, animate);
            r.x = glide.x.value;
            r.w = glide.w.value.max(0.0);
        }
        let skeleton = match gap {
            None => {
                self.gap = None;
                None
            }
            Some(to) => {
                let (glide, shown) = self.gap.get_or_insert_with(|| {
                    let mut shown = Spring::new(0.0, 0.24, 1.0);
                    shown.set(1.0);
                    (Glide::at(to.cx() - to.w * 0.3, to.w * 0.6), shown)
                });
                moving |= glide.follow(to.x, to.w, dt, animate);
                if animate {
                    moving |= shown.step_with(dt, 0.01, 0.1);
                } else {
                    shown.snap(1.0);
                }
                Some(Skeleton { rect: Rect::new(glide.x.value, to.y, glide.w.value.max(0.0), to.h), shown: shown.value.clamp(0.0, 1.0) })
            }
        };
        if let Some((_, shown)) = self.landing.as_mut() {
            if animate && shown.step_with(dt, 0.01, 0.1) {
                moving = true;
            } else {
                self.landing = None;
            }
        }
        (skeleton, moving)
    }
}

/// The outline of the widget where it would land, with bones in the shape of its content.
pub fn draw_skeleton(cv: &mut Canvas, sk: Skeleton, kind: Kind, env: &Env) {
    let t = env.t;
    let r = sk.rect.inset(2.0, 5.0);
    if r.w < 4.0 || sk.shown <= 0.0 {
        return;
    }
    cv.push_opacity(sk.shown);
    cv.fill_rrect(r, theme::RADIUS_MD, t.accent_soft);
    cv.stroke_rrect(r.inset(0.75, 0.75), theme::RADIUS_MD, t.accent.a(0.85), 1.5);
    let bone = t.text.a(0.16);
    let dot = (env.icon * 0.42).min(r.h * 0.3);
    if r.w <= r.h * 1.5 {
        cv.fill_circle(r.cx(), r.cy(), dot, bone);
    } else if kind == Kind::Apps {
        let cell = widgets::icon_cell(env);
        let n = ((sk.rect.w / cell).round() as usize).clamp(1, 24);
        let step = r.w / n as f32;
        for i in 0..n {
            cv.fill_circle(r.x + step * (i as f32 + 0.5), r.cy(), dot.min(step * 0.34), bone);
        }
    } else {
        let cx = r.x + r.h / 2.0;
        cv.fill_circle(cx, r.cy(), dot, bone);
        let x = cx + dot + 8.0;
        let room = r.right() - x - 8.0;
        if room > 8.0 {
            cv.fill_rrect(Rect::new(x, r.cy() - 8.0, room, 6.0), 3.0, bone);
            cv.fill_rrect(Rect::new(x, r.cy() + 3.0, room * 0.62, 6.0), 3.0, bone);
        }
    }
    cv.pop_opacity();
}

/// A drop being previewed on a dock.
#[derive(Clone, Copy, Debug)]
pub struct Preview {
    pub edit: Edit,
    /// False when the zone has no room: the widget would not show after the drop.
    pub fits: bool,
}

/// What the card under the pointer says about letting go here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Not over a dock.
    Away,
    Add,
    Move,
    NoRoom,
    /// This dock shows a set of widgets that Customize does not edit.
    Fixed,
}

impl Verdict {
    fn text(self) -> &'static str {
        match self {
            Verdict::Away => "Drag onto the dock",
            Verdict::Add => "Release to add",
            Verdict::Move => "Release to move here",
            Verdict::NoRoom => "No room here",
            Verdict::Fixed => "This dock's widgets are fixed",
        }
    }

    fn drops(self) -> bool {
        matches!(self, Verdict::Add | Verdict::Move)
    }
}

impl Dock {
    /// Whether this dock shows the widgets Customize edits: not a profile's own set, and not
    /// the apps-only set of another monitor.
    fn editable(&self, cfg: &Config) -> bool {
        (self.primary || !cfg.secondary_minimal) && self.active_profile.zones().is_none()
    }

    /// The room a widget needs here: what it takes now, else what a new one asks for.
    fn width_for(&self, kind: Kind, cfg: &Config) -> f32 {
        if let Some(p) = self.preview.filter(|p| p.edit.skip == kind) {
            return p.edit.gap.width;
        }
        if let Some(s) = self
            .zones
            .iter()
            .flatten()
            .chain(self.inline_docks.iter().flat_map(|d| d.slots.iter()))
            .find(|s| s.visible && s.w.kind() == kind)
        {
            return s.rect.w;
        }
        let t = self.tokens;
        new_width(kind, widgets::icon_cell(&self.env(&t, cfg)))
    }

    /// Shows where `kind` would land with the pointer at dock position `x`. Redraws only when
    /// that changes.
    pub(super) fn preview_at(&mut self, kind: Kind, x: f32, cfg: &Config) -> Verdict {
        if !self.editable(cfg) {
            self.clear_preview(cfg);
            return Verdict::Fixed;
        }
        let width = (self.window.right - self.window.left) as f32 / self.scale;
        let room = self.width_for(kind, cfg);
        let fresh;
        let targets = match self.targets.as_ref() {
            Some(t) => t,
            None => {
                let inline_t: Vec<(Rect, &[Slot])> = self.inline_docks.iter().map(|d| (d.rect, d.slots.as_slice())).collect();
                fresh = Targets::read_with(&self.zones, &inline_t, None);
                &fresh
            }
        };
        let (zone, before) = targets.aim(x, width, kind);
        let gap = Gap { zone, before, width: room };
        let known = self
            .zones
            .iter()
            .flatten()
            .chain(self.inline_docks.iter().flat_map(|d| d.slots.iter()))
            .any(|s| s.w.kind() == kind);
        if self.preview.map(|p| (p.edit.skip, p.edit.gap)) != Some((kind, gap)) {
            if self.motion_state.is_none() {
                self.motion_state = Some(Motion::from(&self.zones, &self.capsules));
            }
            self.preview = Some(Preview { edit: Edit { skip: kind, gap }, fits: false });
            let t = self.tokens;
            self.relayout(&t, cfg);
            self.tooltip.hide();
            self.dirty_own();
        }
        match self.preview {
            Some(p) if !p.fits => Verdict::NoRoom,
            _ if known => Verdict::Move,
            _ => Verdict::Add,
        }
    }

    /// Closes the room made for a drag; the widgets glide back.
    pub(super) fn clear_preview(&mut self, cfg: &Config) {
        if self.preview.take().is_none() {
            return;
        }
        self.targets = None;
        if cfg.retracts() && self.drag.is_none() {
            self.arm_retract();
        }
        self.dirty_own();
    }

    /// Ends the preview as a drop. Returns the change to the settings, if the drop counts.
    pub(super) fn take_drop(&mut self, cfg: &Config) -> Option<(Kind, Gap)> {
        let p = self.preview?;
        if p.fits {
            if let Some(m) = self.motion_state.as_mut() {
                m.land(p.edit.skip);
            }
        }
        self.clear_preview(cfg);
        // A tucked-away dock stays out long enough for the widget to be seen landing.
        if p.fits && cfg.retracts() {
            if cfg.minimal {
                let gz = if p.edit.gap.zone >= 100 { 1 } else { p.edit.gap.zone };
                self.reveal_zone = Some(super::shape::group(&self.capsules, gz));
                self.sync_reveal();
            }
            self.linger();
        }
        p.fits.then_some((p.edit.skip, p.edit.gap))
    }

    pub(super) fn inline_id_for_gap(&self, gap: Gap) -> Option<String> {
        (gap.zone >= 100).then(|| self.inline_docks.get(gap.zone - 100).map(|d| d.id.clone())).flatten()
    }

    /// A drag from another window is at screen point `at`; None when it is not over this dock.
    fn drag_from_outside(&mut self, kind: Kind, at: (i32, i32), cfg: &Config) -> Option<Verdict> {
        if self.fullscreen || !reaches(at, self.window, self.monitor, cfg.edge, self.scale) {
            self.clear_preview(cfg);
            return None;
        }
        let entering = self.preview.is_none();
        let x = (at.0 - self.window.left) as f32 / self.scale;
        let verdict = self.preview_at(kind, x, cfg);
        // A tucked-away dock comes out to receive the widget. It sees no mouse messages
        // meanwhile: the window the drag started in holds the pointer.
        if entering && self.preview.is_some() && cfg.retracts() {
            self.stay_out();
        }
        Some(verdict)
    }
}

/// Commits a drop to the settings.
pub(super) fn commit(inline_id: Option<String>, kind: Kind, gap: Gap) {
    app::update_config(move |c| move_widget_target(c, inline_id.as_deref(), kind, gap.zone, gap.before));
}

/// The card that follows the pointer.
pub struct Ghost {
    card: popup::Popup,
    shows: Option<(Kind, Verdict, i32)>,
    size: (i32, i32),
}

fn cursor() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok()?;
    Some((p.x, p.y))
}

fn monitor_at(at: (i32, i32)) -> RECT {
    unsafe {
        let m = MonitorFromPoint(POINT { x: at.0, y: at.1 }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut mi);
        mi.rcMonitor
    }
}

/// Top-left of the card: above the pointer, clear of the dock so that the skeleton stays in
/// view, and on the pointer's monitor.
fn card_place(at: (i32, i32), size: (i32, i32), over: Option<(RECT, Edge)>, monitor: RECT, scale: f32) -> (i32, i32) {
    let px = |v: f32| (v * scale) as i32;
    let (w, h) = size;
    let y = match over {
        Some((dock, Edge::Bottom)) => (at.1 - h - px(14.0)).min(dock.top - h - px(8.0)),
        Some((dock, Edge::Top)) => (at.1 + px(22.0)).max(dock.bottom + px(8.0)),
        None => at.1 - h - px(14.0),
    };
    let fit = |v: i32, len: i32, lo: i32, hi: i32| v.min(hi - len).max(lo);
    (fit(at.0 - w / 2, w, monitor.left, monitor.right), fit(y, h, monitor.top, monitor.bottom))
}

/// Draws the card if what it says changed, and moves it to the pointer.
fn show_ghost(a: &mut App, kind: Kind, verdict: Verdict, at: (i32, i32), over: Option<(RECT, Edge)>, scale: f32) {
    if a.ghost.is_none() {
        match popup::Popup::create(&a.gpu) {
            Ok(card) => a.ghost = Some(Ghost { card, shows: None, size: (0, 0) }),
            Err(e) => {
                crate::log(&format!("drag card: {e}"));
                return;
            }
        }
    }
    let Some(g) = a.ghost.as_mut() else { return };
    let key = (kind, verdict, (scale * 100.0) as i32);
    let t: Tokens = a.dock.tokens;
    if g.shows != Some(key) {
        let icon = super::customize::widget_icon(kind);
        g.size = g.card.chip(&a.gpu, &t, icon, kind.name(), verdict.text(), verdict.drops(), scale);
        g.shows = Some(key);
    }
    let (x, y) = card_place(at, g.size, over, monitor_at(at), scale);
    g.card.move_to(x, y);
}

/// Removes the card.
pub fn end_ghost(a: &mut App) {
    if let Some(mut g) = a.ghost.take() {
        g.card.destroy();
    }
}

/// The card for a drag along dock `dock`, which previews the drop itself.
pub(super) fn ghost_for(dock: isize, kind: Kind, verdict: Verdict) {
    app::defer(move || {
        app::with(|a| {
            let Some(at) = cursor() else { return };
            let Some(d) = std::iter::once(&a.dock).chain(a.extra.iter()).find(|d| d.hwnd.0 as isize == dock) else { return };
            // Released or cancelled since this was queued.
            if d.drag.is_none_or(|g| !g.active) {
                return;
            }
            let (over, scale) = (Some((d.window, a.cfg.edge)), d.scale);
            show_ghost(a, kind, verdict, at, over, scale);
        });
    });
}

/// A widget dragged out of Customize is wherever the pointer is now. Call deferred.
pub fn drag_over(a: &mut App, kind: Kind) {
    let Some(at) = cursor() else { return };
    let mut found = None;
    let mut scale = a.dock.scale;
    let monitor = monitor_at(at);
    for d in std::iter::once(&mut a.dock).chain(a.extra.iter_mut()) {
        if d.monitor == monitor {
            scale = d.scale;
        }
        if let Some(v) = d.drag_from_outside(kind, at, &a.cfg) {
            found = Some((v, d.window, d.scale));
        }
    }
    match found {
        Some((v, window, s)) => show_ghost(a, kind, v, at, Some((window, a.cfg.edge)), s),
        None => show_ghost(a, kind, Verdict::Away, at, None, scale),
    }
}

/// True while any dock is currently showing a drop preview for an outside drag.
pub fn has_preview(a: &App) -> bool {
    a.dock.preview.is_some() || a.extra.iter().any(|d| d.preview.is_some())
}

/// The drag out of Customize ended: `dropped` when the button was let go, not cancelled.
/// Call deferred.
pub fn drag_end(a: &mut App, kind: Kind, dropped: bool) {
    if dropped {
        drag_over(a, kind);
    }
    end_ghost(a);
    for d in std::iter::once(&mut a.dock).chain(a.extra.iter_mut()) {
        if dropped {
            if let Some((kind, gap)) = d.take_drop(&a.cfg) {
                let inline_id = d.inline_id_for_gap(gap);
                commit(inline_id, kind, gap);
            }
        } else {
            d.clear_preview(&a.cfg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets() -> Targets {
        let span = |kind, x| Span { kind, x, w: 40.0 };
        Targets { zones: [vec![span(Kind::Start, 10.0)], vec![span(Kind::Apps, 480.0)], vec![span(Kind::Tray, 900.0), span(Kind::Clock, 942.0)]], inline: Vec::new(), gap: None }
    }

    #[test]
    fn aims_in_front_of_the_first_widget_past_the_pointer() {
        let t = targets();
        assert_eq!(t.aim(915.0, 1000.0, Kind::Notes), (2, Some(Kind::Tray)));
        assert_eq!(t.aim(930.0, 1000.0, Kind::Notes), (2, Some(Kind::Clock)));
        assert_eq!(t.aim(975.0, 1000.0, Kind::Notes), (2, None));
        assert_eq!(t.aim(12.0, 1000.0, Kind::Notes), (0, Some(Kind::Start)));
    }

    #[test]
    fn empty_space_falls_to_the_third_of_the_dock() {
        let t = targets();
        assert_eq!(t.aim(250.0, 1000.0, Kind::Notes).0, 0);
        assert_eq!(t.aim(420.0, 1000.0, Kind::Notes).0, 1);
        assert_eq!(t.aim(800.0, 1000.0, Kind::Notes).0, 2);
        assert_eq!(Targets::default().aim(500.0, 1000.0, Kind::Notes), (1, None));
    }

    #[test]
    fn the_dragged_widget_is_not_its_own_neighbour() {
        assert_eq!(targets().aim(905.0, 1000.0, Kind::Tray), (2, Some(Kind::Clock)));
    }

    #[test]
    fn the_room_just_made_keeps_the_same_aim() {
        // Room in front of Clock pushed it along: pointing anywhere in the room stays there.
        let mut t = targets();
        t.zones[2][1].x = 992.0;
        t.gap = Some((2, Rect::new(942.0, 0.0, 48.0, 40.0)));
        for x in [943.0, 966.0, 989.0] {
            assert_eq!(t.aim(x, 1100.0, Kind::Notes), (2, Some(Kind::Clock)), "x = {x}");
        }
    }

    #[test]
    fn moving_a_widget_places_it_before_its_neighbour() {
        let mut c = Config { left: vec!["start".into()], center: vec!["apps".into()], right: vec!["tray".into(), "clock".into()], ..Config::default() };
        move_widget(&mut c, Kind::Start, 2, Some(Kind::Clock));
        assert!(c.left.is_empty());
        assert_eq!(c.right, ["tray", "start", "clock"]);
        // Within its own zone, to the end.
        move_widget(&mut c, Kind::Tray, 2, None);
        assert_eq!(c.right, ["start", "clock", "tray"]);
        // A neighbour the settings do not have (any more): the end.
        move_widget(&mut c, Kind::Notes, 1, Some(Kind::Cpu));
        assert_eq!(c.center, ["apps", "notes"]);
    }

    #[test]
    fn a_drag_reaches_a_dock_from_just_inside_the_screen_only() {
        let monitor = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        let window = RECT { left: 1920, top: 1016, right: 3840, bottom: 1080 };
        assert!(reaches((2000, 1050), window, monitor, Edge::Bottom, 1.0));
        assert!(reaches((2000, 985), window, monitor, Edge::Bottom, 1.0));
        assert!(!reaches((2000, 970), window, monitor, Edge::Bottom, 1.0));
        assert!(!reaches((1919, 1050), window, monitor, Edge::Bottom, 1.0));
        assert!(!reaches((2000, 1080), window, monitor, Edge::Bottom, 1.0));
        let top = RECT { left: 1920, top: 0, right: 3840, bottom: 64 };
        assert!(reaches((2000, 90), top, monitor, Edge::Top, 1.0));
        assert!(!reaches((2000, 120), top, monitor, Edge::Top, 1.0));
    }

    #[test]
    fn the_card_stays_clear_of_the_dock_and_on_the_monitor() {
        let monitor = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let dock = RECT { left: 0, top: 1016, right: 1920, bottom: 1080 };
        let (_, y) = card_place((900, 1050), (180, 48), Some((dock, Edge::Bottom)), monitor, 1.0);
        assert_eq!(y, 1016 - 48 - 8);
        assert_eq!(card_place((5, 500), (180, 48), None, monitor, 1.0), (0, 438));
        assert_eq!(card_place((1918, 20), (180, 48), None, monitor, 1.0), (1740, 0));
        let top = RECT { left: 0, top: 0, right: 1920, bottom: 64 };
        assert_eq!(card_place((900, 10), (180, 48), Some((top, Edge::Top)), monitor, 1.0).1, 72);
    }

    #[test]
    fn a_widget_alone_in_its_zone_stays_there_when_its_drag_starts() {
        let mut t = targets();
        // The only centre widget reaches past the middle third.
        t.zones[1][0] = Span { kind: Kind::Apps, x: 300.0, w: 420.0 };
        assert_eq!(t.aim(700.0, 1000.0, Kind::Apps), (1, None));
    }

    #[test]
    fn new_widgets_get_room_without_being_built() {
        for k in Kind::ALL {
            assert!(new_width(k, 44.0) > 0.0);
        }
    }

    #[test]
    fn motion_comes_to_rest_on_the_layout() {
        let slot = |k, x| Slot { w: widgets::create(k), rect: Rect::new(x, 0.0, 40.0, 40.0), visible: true };
        let mut zones = [vec![slot(Kind::Start, 10.0)], Vec::new(), Vec::new()];
        let mut capsules = vec![(Rect::new(4.0, 0.0, 52.0, 40.0), 0)];
        let mut m = Motion::from(&zones, &capsules);
        let mut frames = 0;
        loop {
            zones[0][0].rect.x = 60.0;
            capsules[0].0 = Rect::new(4.0, 0.0, 102.0, 40.0);
            let (skeleton, moving) = m.apply(&mut zones, &mut capsules, Some(Rect::new(10.0, 0.0, 48.0, 40.0)), 1.0 / 60.0, true);
            if frames == 0 {
                assert!(zones[0][0].rect.x < 30.0, "jumped instead of gliding");
                assert!(skeleton.is_some_and(|s| s.shown < 1.0));
            }
            if !moving {
                break;
            }
            frames += 1;
            assert!(frames < 600, "never came to rest");
        }
        assert_eq!(zones[0][0].rect.x, 60.0);
        assert_eq!(capsules[0].0.w, 102.0);
        // With animation effects off, everything is there at once.
        zones[0][0].rect.x = 10.0;
        assert!(!m.apply(&mut zones, &mut capsules, None, 1.0 / 60.0, false).1);
        assert_eq!(zones[0][0].rect.x, 10.0);
    }

    #[test]
    fn aim_and_move_widget_target_into_inline_custom_dock() {
        let t = Targets {
            zones: [vec![], vec![Span { kind: Kind::Apps, x: 400.0, w: 120.0 }], vec![]],
            inline: vec![(Rect::new(540.0, 0.0, 100.0, 40.0), vec![Span { kind: Kind::Notes, x: 546.0, w: 40.0 }])],
            gap: None,
        };
        assert_eq!(t.aim(595.0, 1000.0, Kind::Todos), (100, None));
        assert_eq!(t.aim(550.0, 1000.0, Kind::Todos), (100, Some(Kind::Notes)));

        let mut cfg = Config::default();
        cfg.custom_docks.push(crate::config::CustomDockCfg {
            id: "c1".into(),
            widgets: vec!["notes".into()],
            ..Default::default()
        });
        move_widget_target(&mut cfg, Some("c1"), Kind::Volume, 100, Some(Kind::Notes));
        assert_eq!(cfg.custom_docks[0].widgets, vec!["volume", "notes"]);
        assert!(!cfg.right.contains(&"volume".to_string()));
    }
}
