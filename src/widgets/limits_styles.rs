//! The looks the AI limits widget can draw a usage window in: strips (a wide, low rectangle,
//! or the same stood on end) and dials (a square). `time` is seconds on a running clock, held
//! at 0 when nothing moves.
//! In every look a number SuiDock does not have is drawn broken, so it never reads as zero.

use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::limits::{self, Level};
use crate::render::canvas::Ink;
use crate::render::{Canvas, Pt, Rect};
use crate::theme::{Tokens, C};

/// Ms between frames of a moving look.
pub const FRAME_MS: u32 = 66;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Style {
    #[default]
    Bars,
    Liquid,
    Blocks,
    Chomp,
    Rings,
    Orbs,
    Gauge,
    Orbit,
    Hourglass,
}

impl Style {
    pub const ALL: [Style; 9] =
        [Style::Bars, Style::Liquid, Style::Blocks, Style::Chomp, Style::Rings, Style::Orbs, Style::Gauge, Style::Orbit, Style::Hourglass];

    pub fn name(self) -> &'static str {
        match self {
            Style::Bars => "Bars",
            Style::Liquid => "Liquid",
            Style::Blocks => "Blocks",
            Style::Chomp => "Chomp",
            Style::Rings => "Rings",
            Style::Orbs => "Orbs",
            Style::Gauge => "Gauge",
            Style::Orbit => "Orbit",
            Style::Hourglass => "Hourglass",
        }
    }

    /// Drawn in a square rather than a strip.
    pub fn is_dial(self) -> bool {
        matches!(self, Style::Rings | Style::Orbs | Style::Gauge | Style::Orbit | Style::Hourglass)
    }

    /// A strip that can also be stood on end.
    pub fn can_stand(self) -> bool {
        !self.is_dial()
    }

    /// Width of the strip stood on end.
    pub fn column_width(self) -> f32 {
        match self {
            Style::Liquid | Style::Blocks => 9.0,
            Style::Chomp => 11.0,
            _ => 6.0,
        }
    }

    pub fn moves(self) -> bool {
        matches!(self, Style::Liquid | Style::Chomp | Style::Orbs | Style::Orbit | Style::Hourglass)
    }

    /// Height of the strip on the bar.
    pub fn strip_height(self) -> f32 {
        match self {
            Style::Liquid => 8.0,
            Style::Blocks => 8.0,
            Style::Chomp => 10.0,
            _ => 4.0,
        }
    }

    /// How much longer than a plain bar the strip needs to be.
    pub fn strip_stretch(self) -> f32 {
        match self {
            Style::Liquid | Style::Blocks => 1.3,
            Style::Chomp => 1.45,
            _ => 1.0,
        }
    }
}

/// Seconds since the first moving frame.
pub fn clock() -> f32 {
    static START: OnceLock<Instant> = OnceLock::new();
    // Wrapped so the number stays precise on a dock left running for weeks.
    (START.get_or_init(Instant::now).elapsed().as_millis() % 3_600_000) as f32 / 1000.0
}

pub fn color(pct: u8, t: &Tokens) -> C {
    match limits::level(f32::from(pct)) {
        Level::Ok => t.accent,
        Level::Warn => t.warn,
        Level::High => t.danger,
    }
}

/// The color of a quota showing `shown` percent. It warns by how much is used up, so in
/// `remaining` mode it turns near 0% and not near 100%.
fn ink_for(shown: u8, remaining: bool, t: &Tokens) -> C {
    color(used_of(shown, remaining), t)
}

fn used_of(shown: u8, remaining: bool) -> u8 {
    if remaining {
        100 - shown.min(100)
    } else {
        shown
    }
}

fn share(pct: u8) -> f32 {
    f32::from(pct.min(100)) / 100.0
}

// ---------------------------------------------------------------- shapes

/// A point at `turn` of a full circle, clockwise from 12 o'clock.
fn polar(c: Pt, radius: f32, turn: f32) -> Pt {
    Pt { x: c.x + radius * (turn * TAU).sin(), y: c.y - radius * (turn * TAU).cos() }
}

fn circle(c: Pt, radius: f32) -> Vec<Pt> {
    (0..48).map(|i| polar(c, radius, i as f32 / 48.0)).collect()
}

/// The outline of a pill filling `r`, lying or standing.
fn capsule(r: Rect) -> Vec<Pt> {
    let half = r.w.min(r.h) / 2.0;
    let cap = |c: Pt, from: f32| (0..=12).map(move |i| polar(c, half, from + i as f32 / 24.0));
    if r.h > r.w {
        cap(Pt { x: r.cx(), y: r.y + half }, 0.75).chain(cap(Pt { x: r.cx(), y: r.bottom() - half }, 0.25)).collect()
    } else {
        cap(Pt { x: r.right() - half, y: r.cy() }, 0.0).chain(cap(Pt { x: r.x + half, y: r.cy() }, 0.5)).collect()
    }
}

/// A body of liquid filling `area` up to the height `level`, with a rippled surface.
fn pool(area: Rect, level: f32, amp: f32, phase: f32) -> Vec<Pt> {
    let mut out: Vec<Pt> = (0..=24)
        .map(|i| {
            let f = i as f32 / 24.0;
            Pt { x: area.x + area.w * f, y: level + amp * (f * TAU * 1.3 + phase).sin() }
        })
        .collect();
    out.push(Pt { x: area.right(), y: area.bottom() + 1.0 });
    out.push(Pt { x: area.x, y: area.bottom() + 1.0 });
    out
}

fn dashed_circle(cv: &Canvas, c: Pt, radius: f32, width: f32, t: &Tokens) {
    for i in 0..10 {
        cv.arc(c.x, c.y, radius, i as f32 / 10.0, 0.04, t.surface3, width);
    }
}

// ---------------------------------------------------------------- strips

/// A usage strip in `r`.
pub fn strip(cv: &Canvas, r: Rect, style: Style, pct: Option<u8>, remaining: bool, time: f32, t: &Tokens) {
    let Some(p) = pct else { return broken(cv, r, t) };
    let ink = ink_for(p, remaining, t);
    match style {
        Style::Liquid => liquid(cv, r, p, time, ink, t),
        Style::Blocks => blocks(cv, r, p, ink, t),
        Style::Chomp => chomp(cv, r, p, time, ink, t),
        _ => plain(cv, r, p, ink, t),
    }
}

fn broken(cv: &Canvas, r: Rect, t: &Tokens) {
    let h = r.h.min(5.0);
    let n = (r.w / 7.0).floor().max(3.0);
    let step = r.w / n;
    for i in 0..n as u32 {
        cv.fill_rrect(Rect::new(r.x + i as f32 * step + 1.0, r.cy() - h / 2.0, (step - 2.0).max(1.0), h), h / 2.0, t.surface3);
    }
}

fn plain(cv: &Canvas, r: Rect, p: u8, ink: C, t: &Tokens) {
    cv.fill_rrect(r, r.h / 2.0, t.surface3);
    if p > 0 {
        let w = (r.w * share(p)).max(r.h).min(r.w);
        cv.fill_rrect(Rect { w, ..r }, r.h / 2.0, ink);
    }
}

/// A glass tube; the liquid's front sloshes and bubbles drift through it.
fn liquid(cv: &Canvas, r: Rect, p: u8, time: f32, ink: C, t: &Tokens) {
    cv.fill_rrect(r, r.h / 2.0, t.surface3);
    if p == 0 || !cv.clip_path(&capsule(r)) {
        return;
    }
    // A full tube has no front left to slosh.
    let front = if p >= 100 { r.right() + r.h } else { r.x + (r.w * share(p)).max(3.0) };
    let wave = |shift: f32, amp: f32| {
        let mut out: Vec<Pt> = (0..=10)
            .map(|i| {
                let f = i as f32 / 10.0;
                Pt { x: front + amp * (f * PI * 2.0 + time * 4.0 + shift).sin(), y: r.y + r.h * f }
            })
            .collect();
        out.push(Pt { x: r.x - 1.0, y: r.bottom() });
        out.push(Pt { x: r.x - 1.0, y: r.y });
        out
    };
    cv.fill_path(&wave(2.2, 2.6), &Ink::Solid(ink), 0.4);
    cv.fill_path(&wave(0.0, 1.6), &Ink::Solid(ink), 1.0);
    let inside = (front - r.x - 4.0).max(0.0);
    for (i, speed) in [7.0f32, 11.0, 5.0].into_iter().enumerate() {
        if inside > 6.0 {
            let x = r.x + 2.0 + (time * speed + i as f32 * inside / 3.0) % inside;
            let y = r.y + r.h * (0.35 + 0.18 * i as f32) + (time * 3.0 + i as f32).sin() * 0.6;
            cv.fill_circle(x, y, r.h * 0.11, C::rgb(0xffffff).a(0.6));
        }
    }
    cv.fill_rrect(Rect::new(r.x + 2.0, r.y + 1.0, (r.w - 4.0).max(0.0), r.h * 0.22), r.h * 0.11, C::rgb(0xffffff).a(0.22));
    cv.unclip_path();
}

/// A row of cells, lit up to the share used.
fn blocks(cv: &Canvas, r: Rect, p: u8, ink: C, t: &Tokens) {
    let n = (r.w / 6.0).floor().clamp(5.0, 24.0) as u32;
    let lit = lit_blocks(p, n);
    let step = r.w / n as f32;
    for i in 0..n {
        let cell = Rect::new(r.x + i as f32 * step, r.y, (step - 1.5).max(1.0), r.h);
        let fill = if i < lit { ink.a(0.55 + 0.45 * (i + 1) as f32 / lit as f32) } else { t.surface3 };
        cv.fill_rrect(cell, 1.5, fill);
    }
}

/// Any use lights a cell, and only all of it lights the last.
fn lit_blocks(p: u8, n: u32) -> u32 {
    match p {
        0 => 0,
        100.. => n,
        p => ((share(p) * n as f32).round() as u32).clamp(1, n - 1),
    }
}

/// A muncher eating its way through the quota: the dots ahead of it are what is left.
fn chomp(cv: &Canvas, r: Rect, p: u8, time: f32, ink: C, t: &Tokens) {
    let radius = r.h / 2.0;
    let at = r.x + radius + (r.w - 2.0 * radius) * share(p);
    cv.fill_rrect(Rect::new(r.x, r.cy() - 0.75, (at - r.x).max(0.0), 1.5), 0.75, ink.a(0.45));
    let spacing = 6.0;
    let mut x = r.right() - 2.0;
    while x > at + radius + 1.0 {
        cv.fill_circle(x, r.cy(), 1.5, t.text3);
        x -= spacing;
    }
    let c = Pt { x: at, y: r.cy() };
    muncher(cv, c, radius, 0.25, time, ink);
    cv.fill_circle(c.x + radius * 0.05, c.y - radius * 0.5, radius * 0.16, t.surface_solid);
}

/// A round body with a working mouth opening towards `facing`, a turn from 12 o'clock.
fn muncher(cv: &Canvas, c: Pt, radius: f32, facing: f32, time: f32, ink: C) {
    // Half the mouth's opening, as a share of a turn.
    let mouth = 0.03 + 0.09 * (0.5 + 0.5 * (time * 9.0 + 1.2).sin());
    let mut body = vec![c];
    body.extend((0..=28).map(|i| polar(c, radius, facing + mouth + (1.0 - 2.0 * mouth) * i as f32 / 28.0)));
    cv.fill_path(&body, &Ink::Solid(ink), 1.0);
}

// ---------------------------------------------------------------- columns

/// A usage strip standing in `r`, filled from the bottom.
pub fn column(cv: &Canvas, r: Rect, style: Style, pct: Option<u8>, remaining: bool, time: f32, t: &Tokens) {
    let Some(p) = pct else { return broken_column(cv, r, t) };
    let ink = ink_for(p, remaining, t);
    match style {
        Style::Liquid => standing_liquid(cv, r, p, time, ink, t),
        Style::Blocks => stacked_blocks(cv, r, p, ink, t),
        Style::Chomp => climbing_chomp(cv, r, p, time, ink, t),
        _ => plain_column(cv, r, p, ink, t),
    }
}

fn broken_column(cv: &Canvas, r: Rect, t: &Tokens) {
    let w = r.w.min(6.0);
    let n = (r.h / 7.0).floor().max(3.0);
    let step = r.h / n;
    for i in 0..n as u32 {
        cv.fill_rrect(Rect::new(r.cx() - w / 2.0, r.y + i as f32 * step + 1.0, w, (step - 2.0).max(1.0)), w / 2.0, t.surface3);
    }
}

fn plain_column(cv: &Canvas, r: Rect, p: u8, ink: C, t: &Tokens) {
    let radius = r.w / 2.0;
    cv.fill_rrect(r, radius, t.surface3);
    if p > 0 {
        let h = (r.h * share(p)).max(r.w).min(r.h);
        cv.fill_rrect(Rect::new(r.x, r.bottom() - h, r.w, h), radius, ink);
    }
}

/// The tube stood on end; the surface sloshes and bubbles rise through it.
fn standing_liquid(cv: &Canvas, r: Rect, p: u8, time: f32, ink: C, t: &Tokens) {
    cv.fill_rrect(r, r.w / 2.0, t.surface3);
    if p == 0 || !cv.clip_path(&capsule(r)) {
        return;
    }
    // The surface calms near the top, so the room left stays visible.
    let calm = ((1.0 - share(p)) * 4.0).min(1.0);
    let level = if p >= 100 { r.y - r.w } else { r.bottom() - (r.h * share(p)).max(3.0) };
    let wave = |shift: f32, amp: f32| {
        let mut out: Vec<Pt> = (0..=10)
            .map(|i| {
                let f = i as f32 / 10.0;
                Pt { x: r.x + r.w * f, y: level + amp * calm * (f * PI * 2.0 + time * 4.0 + shift).sin() }
            })
            .collect();
        out.push(Pt { x: r.right(), y: r.bottom() + 1.0 });
        out.push(Pt { x: r.x, y: r.bottom() + 1.0 });
        out
    };
    cv.fill_path(&wave(2.2, 1.8), &Ink::Solid(ink), 0.4);
    cv.fill_path(&wave(0.0, 1.1), &Ink::Solid(ink), 1.0);
    let inside = (r.bottom() - level - 4.0).min(r.h - 4.0);
    for (i, speed) in [7.0f32, 11.0, 5.0].into_iter().enumerate() {
        if inside > 6.0 {
            let y = r.bottom() - 2.0 - (time * speed + i as f32 * inside / 3.0) % inside;
            let x = r.x + r.w * (0.35 + 0.18 * i as f32) + (time * 3.0 + i as f32).sin() * 0.6;
            cv.fill_circle(x, y, r.w * 0.1, C::rgb(0xffffff).a(0.6));
        }
    }
    cv.fill_rrect(Rect::new(r.x + 1.0, r.y + 2.0, r.w * 0.22, (r.h - 4.0).max(0.0)), r.w * 0.11, C::rgb(0xffffff).a(0.22));
    cv.unclip_path();
}

/// Cells stacked up to the share used.
fn stacked_blocks(cv: &Canvas, r: Rect, p: u8, ink: C, t: &Tokens) {
    let n = (r.h / 4.0).floor().clamp(5.0, 12.0) as u32;
    let lit = lit_blocks(p, n);
    let step = r.h / n as f32;
    for i in 0..n {
        let h = (step - 1.2).max(1.0);
        let cell = Rect::new(r.x, r.bottom() - i as f32 * step - h, r.w, h);
        let fill = if i < lit { ink.a(0.55 + 0.45 * (i + 1) as f32 / lit as f32) } else { t.surface3 };
        cv.fill_rrect(cell, 1.0, fill);
    }
}

/// The muncher eating its way upwards.
fn climbing_chomp(cv: &Canvas, r: Rect, p: u8, time: f32, ink: C, t: &Tokens) {
    let radius = r.w / 2.0;
    let at = r.bottom() - radius - (r.h - 2.0 * radius) * share(p);
    cv.fill_rrect(Rect::new(r.cx() - 0.75, at, 1.5, (r.bottom() - at).max(0.0)), 0.75, ink.a(0.45));
    let spacing = 5.0;
    let mut y = r.y + 1.5;
    while y < at - radius - 1.0 {
        cv.fill_circle(r.cx(), y, 1.4, t.text3);
        y += spacing;
    }
    let c = Pt { x: r.cx(), y: at };
    muncher(cv, c, radius, 0.0, time, ink);
    cv.fill_circle(c.x - radius * 0.5, c.y + radius * 0.05, radius * 0.16, t.surface_solid);
}

// ---------------------------------------------------------------- dials

/// One window as a dial in the square `r`.
pub fn dial(cv: &Canvas, r: Rect, style: Style, pct: Option<u8>, remaining: bool, time: f32, t: &Tokens) {
    if style == Style::Rings {
        return rings(cv, r, &[pct], remaining, t);
    }
    let c = Pt { x: r.cx(), y: r.cy() };
    let radius = r.w.min(r.h) / 2.0;
    let Some(p) = pct else { return dashed_circle(cv, c, radius - 1.5, 2.0, t) };
    let ink = ink_for(p, remaining, t);
    match style {
        Style::Orbs => orb(cv, c, radius, p, time, ink, t),
        Style::Gauge => gauge(cv, c, radius, p, remaining, ink, t),
        Style::Orbit => orbit(cv, c, radius, p, time, ink, t),
        _ => hourglass(cv, c, radius, p, time, ink, t),
    }
}

/// Nested rings, one per window; the last of `values` is outermost.
pub fn rings(cv: &Canvas, r: Rect, values: &[Option<u8>], remaining: bool, t: &Tokens) {
    let c = Pt { x: r.cx(), y: r.cy() };
    let outer = r.w.min(r.h) / 2.0;
    let width = (outer * if values.len() > 1 { 0.27 } else { 0.32 }).max(2.0);
    for (i, pct) in values.iter().rev().take(2).enumerate() {
        let radius = outer - width / 2.0 - i as f32 * (width + 1.5);
        match pct {
            Some(p) => {
                cv.stroke_circle(c.x, c.y, radius, t.surface3, width);
                cv.arc(c.x, c.y, radius, 0.0, share(*p), ink_for(*p, remaining, t), width);
            }
            None => dashed_circle(cv, c, radius, width, t),
        }
    }
}

/// A glass ball filling from the bottom.
fn orb(cv: &Canvas, c: Pt, radius: f32, p: u8, time: f32, ink: C, t: &Tokens) {
    let inner = radius - 1.5;
    let area = Rect::new(c.x - inner, c.y - inner, 2.0 * inner, 2.0 * inner);
    cv.fill_circle(c.x, c.y, inner, t.surface3);
    if p > 0 && cv.clip_path(&circle(c, inner)) {
        // The surface calms near the top, so the room left stays visible.
        let amp = inner * 0.1 * ((1.0 - share(p)) * 4.0).min(1.0);
        let level = if p >= 100 { area.y - 2.0 } else { area.bottom() - (area.h * share(p)).max(2.0) };
        cv.fill_path(&pool(area, level - amp * 0.4, amp * 1.3, time * 2.3 + 2.4), &Ink::Solid(ink), 0.4);
        cv.fill_path(&pool(area, level, amp, time * 3.4), &Ink::Solid(ink), 0.95);
        let rise = (time * 0.7) % 1.0;
        let y = area.bottom() - (area.bottom() - level).max(0.0) * rise;
        cv.fill_circle(c.x + inner * 0.3, y, inner * 0.09, C::rgb(0xffffff).a(0.55 * (1.0 - rise)));
        cv.unclip_path();
    }
    cv.stroke_circle(c.x, c.y, inner + 0.5, ink.a(0.75), 1.2);
    cv.fill_ellipse(c.x - inner * 0.38, c.y - inner * 0.45, inner * 0.24, inner * 0.14, C::rgb(0xffffff).a(0.45));
}

/// A speedometer over three quarters of a turn, with the red zone marked.
fn gauge(cv: &Canvas, c: Pt, radius: f32, p: u8, remaining: bool, ink: C, t: &Tokens) {
    const FROM: f32 = 0.625;
    const SWEEP: f32 = 0.75;
    let width = (radius * 0.2).max(2.0);
    let track = radius - width / 2.0;
    cv.arc(c.x, c.y, track, FROM, SWEEP, t.surface3, width);
    let red = if remaining { 0.0 } else { 0.9 };
    cv.arc(c.x, c.y, track, FROM + SWEEP * red, SWEEP * 0.1, t.danger.a(0.45), width);
    if p > 0 {
        cv.arc(c.x, c.y, track, FROM, SWEEP * share(p), ink, width);
    }
    let turn = FROM + SWEEP * share(p);
    cv.line(c, polar(c, track - width * 0.9, turn), t.text, (radius * 0.12).max(1.4));
    cv.fill_circle(c.x, c.y, (radius * 0.17).max(1.8), t.text);
}

/// A planet that has travelled as far round its sun as the quota is used.
fn orbit(cv: &Canvas, c: Pt, radius: f32, p: u8, time: f32, ink: C, t: &Tokens) {
    let planet = (radius * 0.2).max(2.0);
    let track = radius - planet;
    cv.stroke_circle(c.x, c.y, track, t.surface3, 1.2);
    // The tail brightens towards the planet.
    const PIECES: u32 = 8;
    for i in 0..PIECES {
        let length = share(p) / PIECES as f32;
        cv.arc(c.x, c.y, track, length * i as f32, length, ink.a(0.18 + 0.72 * (i + 1) as f32 / PIECES as f32), 2.0);
    }
    let beat = 0.5 + 0.5 * (time * 2.0).sin();
    cv.fill_circle(c.x, c.y, radius * (0.26 + 0.05 * beat), ink.a(0.22));
    cv.fill_circle(c.x, c.y, radius * 0.17, ink);
    let at = polar(c, track, share(p));
    cv.fill_circle(at.x, at.y, planet * (1.4 + 0.35 * beat), ink.a(0.25));
    cv.fill_circle(at.x, at.y, planet, ink);
    let moon = polar(at, planet * 1.7, time * 0.55 + 0.15);
    cv.fill_circle(moon.x, moon.y, planet * 0.36, t.text);
}

/// Sand running down: what is still on top is what is left.
fn hourglass(cv: &Canvas, c: Pt, radius: f32, p: u8, time: f32, ink: C, t: &Tokens) {
    let (w, h) = (radius * 0.68, radius * 0.88);
    let neck = Pt { x: c.x, y: c.y };
    let top = [Pt { x: c.x - w, y: c.y - h }, Pt { x: c.x + w, y: c.y - h }, neck];
    let bottom = [neck, Pt { x: c.x + w, y: c.y + h }, Pt { x: c.x - w, y: c.y + h }];
    cv.fill_path(&top, &Ink::Solid(t.surface3), 1.0);
    cv.fill_path(&bottom, &Ink::Solid(t.surface3), 1.0);
    // Heights that keep the area of sand in proportion in a triangle.
    let above = h * (1.0 - share(p)).sqrt();
    if above > 0.5 {
        let half = w * above / h;
        cv.fill_path(&[Pt { x: c.x - half, y: c.y - above }, Pt { x: c.x + half, y: c.y - above }, neck], &Ink::Solid(ink), 0.95);
    }
    let below = h * (1.0 - (1.0 - share(p)).sqrt());
    if below > 0.5 {
        let half = w * (1.0 - below / h);
        let surface = c.y + h - below;
        let heap = [Pt { x: c.x - half, y: surface }, Pt { x: c.x + half, y: surface }, Pt { x: c.x + w, y: c.y + h }, Pt { x: c.x - w, y: c.y + h }];
        cv.fill_path(&heap, &Ink::Solid(ink), 0.95);
    }
    if p < 100 {
        let fall = (h - below).max(0.0);
        for i in 0..4 {
            let f = (time * 1.6 + i as f32 / 4.0) % 1.0;
            cv.fill_circle(c.x, c.y + fall * f, (radius * 0.06).max(0.7), ink);
        }
    }
    for y in [c.y - h, c.y + h] {
        cv.fill_rrect(Rect::new(c.x - w - 1.5, y - 1.0, 2.0 * w + 3.0, 2.0), 1.0, t.text2);
    }
}

// ---------------------------------------------------------------- merged

/// Two windows as one shape cut down the middle: the first on the left, the second on the
/// right. `dial` styles fill a square; the others a lying strip or, `upright`, a column.
#[allow(clippy::too_many_arguments)]
pub fn merged(cv: &Canvas, r: Rect, style: Style, upright: bool, values: [Option<u8>; 2], remaining: bool, time: f32, t: &Tokens) {
    if matches!(style, Style::Rings | Style::Gauge | Style::Orbit) {
        for (side, pct) in values.into_iter().enumerate() {
            half_ring(cv, r, style, side == 1, pct, remaining, time, t);
        }
        return;
    }
    if !upright && matches!(style, Style::Bars | Style::Liquid) {
        return split_bar(cv, r, style, values, remaining, time, t);
    }
    // Room for what a half draws past its edges.
    let spill = 3.0;
    let half = Rect::new(r.x - spill, r.y - spill, r.w / 2.0 + spill, r.h + 2.0 * spill);
    for (side, pct) in values.into_iter().enumerate() {
        // A muncher cut in two does not read, so each half gets a strip of its own, as do
        // the lying strips, whose fill would otherwise hide in the other half.
        let own = !style.is_dial() && (style == Style::Chomp || !upright);
        if own {
            let w = (r.w - 2.0) / 2.0;
            let part = Rect::new(r.x + side as f32 * (w + 2.0), r.y, w, r.h);
            if upright {
                column(cv, part, style, pct, remaining, time, t);
            } else {
                strip(cv, part, style, pct, remaining, time, t);
            }
            continue;
        }
        cv.clip(Rect { x: half.x + side as f32 * half.w, ..half });
        if style.is_dial() {
            dial(cv, r, style, pct, remaining, time, t);
        } else {
            column(cv, r, style, pct, remaining, time, t);
        }
        cv.unclip();
    }
    if style.is_dial() || (upright && style != Style::Chomp) {
        // An orb's line stops at its rim, which sits inside the square.
        let inset = match style {
            Style::Orbs => 0.6,
            // Its end caps stop short of the square.
            Style::Hourglass => r.h * 0.05,
            _ => 0.0,
        };
        separator(cv, Rect::new(r.cx(), r.y + inset, 0.0, r.h - 2.0 * inset), values, remaining, t);
    }
}

/// The cut down the middle of `r`, each side of it a lighter shade of its own half's color, so it
/// shows over that half's fill too.
fn separator(cv: &Canvas, r: Rect, values: [Option<u8>; 2], remaining: bool, t: &Tokens) {
    for (side, pct) in values.into_iter().enumerate() {
        let color = pct.map_or(t.surface3, |p| ink_for(p, remaining, t).lerp(C::rgb(0xffffff), 0.55));
        cv.fill_rect(Rect::new(r.cx() - 0.75 + side as f32 * 0.75, r.y, 0.75, r.h), color);
    }
}

/// One lying capsule cut down the middle, each half filling rightwards from its own left edge.
fn split_bar(cv: &Canvas, r: Rect, style: Style, values: [Option<u8>; 2], remaining: bool, time: f32, t: &Tokens) {
    if !cv.clip_path(&capsule(r)) {
        return;
    }
    cv.fill_rect(r, t.surface3);
    let half = r.w / 2.0;
    for (side, pct) in values.into_iter().enumerate() {
        let x = r.x + side as f32 * half;
        let area = Rect::new(x, r.y, half, r.h);
        let Some(p) = pct else {
            cv.clip(area);
            broken(cv, area, t);
            cv.unclip();
            continue;
        };
        if p == 0 {
            continue;
        }
        let ink = ink_for(p, remaining, t);
        let w = (half * share(p)).max(2.0).min(half);
        if style == Style::Liquid && p < 100 {
            let wave: Vec<Pt> = (0..=10)
                .map(|i| {
                    let f = i as f32 / 10.0;
                    Pt { x: x + w + 1.2 * (f * TAU + time * 4.0 + side as f32 * 2.0).sin(), y: r.y + r.h * f }
                })
                .chain([Pt { x, y: r.bottom() }, Pt { x, y: r.y }])
                .collect();
            cv.clip(area);
            cv.fill_path(&wave, &Ink::Solid(ink), 1.0);
            cv.unclip();
        } else {
            cv.fill_rect(Rect::new(x, r.y, w, r.h), ink);
        }
    }
    if style == Style::Liquid {
        cv.fill_rect(Rect::new(r.x + 2.0, r.y + 1.0, (r.w - 4.0).max(0.0), r.h * 0.22), C::rgb(0xffffff).a(0.22));
    }
    separator(cv, r, values, remaining, t);
    cv.unclip_path();
}

/// One side of a split dial, filling from the bottom up to the top.
#[allow(clippy::too_many_arguments)]
fn half_ring(cv: &Canvas, r: Rect, style: Style, right: bool, pct: Option<u8>, remaining: bool, time: f32, t: &Tokens) {
    let c = Pt { x: r.cx(), y: r.cy() };
    let outer = r.w.min(r.h) / 2.0;
    let width = (outer * if style == Style::Orbit { 0.14 } else { 0.3 }).max(2.0);
    let radius = outer - width / 2.0 - if style == Style::Orbit { outer * 0.14 } else { 0.0 };
    // Turns left clear at the top and bottom, so the two sides stay apart with round ends.
    let gap = (width * 0.75 / (radius * TAU)).min(0.06);
    let sweep = 0.5 - 2.0 * gap;
    // From `a` to `b` of the way up this side.
    let piece = |a: f32, b: f32, color: C, width: f32| {
        let from = if right { 0.5 - gap - sweep * b } else { 0.5 + gap + sweep * a };
        cv.arc(c.x, c.y, radius, from, sweep * (b - a), color, width);
    };
    let Some(p) = pct else {
        for i in 0..4 {
            piece(i as f32 / 4.0, i as f32 / 4.0 + 0.1, t.surface3, width);
        }
        return;
    };
    let ink = ink_for(p, remaining, t);
    piece(0.0, 1.0, t.surface3, width);
    if style == Style::Gauge && !remaining {
        piece(0.9, 1.0, t.danger.a(0.45), width);
    }
    if p > 0 {
        piece(0.0, share(p), ink, width);
    }
    let up = gap + sweep * share(p);
    let at = polar(c, radius, if right { 0.5 - up } else { 0.5 + up });
    if style == Style::Orbit {
        let beat = 0.5 + 0.5 * (time * 2.0).sin();
        cv.fill_circle(at.x, at.y, outer * (0.17 + 0.03 * beat), ink);
    }
    if style == Style::Gauge {
        // A needle per side, short of the middle so the two never cross.
        cv.line(polar(c, radius * 0.2, if right { 0.5 - up } else { 0.5 + up }), polar(c, radius - width, if right { 0.5 - up } else { 0.5 + up }), t.text, (outer * 0.1).max(1.2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_mode_warns_near_zero_and_not_near_full() {
        let at = |shown| limits::level(f32::from(used_of(shown, true)));
        assert_eq!([at(100), at(26), at(25), at(10), at(0)], [Level::Ok, Level::Ok, Level::Warn, Level::High, Level::High]);
        assert_eq!(used_of(90, false), 90);
    }

    #[test]
    fn blocks_never_round_use_away_or_up_to_full() {
        assert_eq!([lit_blocks(0, 8), lit_blocks(1, 8), lit_blocks(50, 8), lit_blocks(99, 8), lit_blocks(100, 8)], [0, 1, 4, 7, 8]);
    }

    #[test]
    fn every_style_has_its_own_name_and_survives_the_settings_file() {
        for (i, s) in Style::ALL.into_iter().enumerate() {
            assert!(Style::ALL.iter().skip(i + 1).all(|o| o.name() != s.name()));
            assert_eq!(serde_json::from_str::<Style>(&serde_json::to_string(&s).unwrap()).unwrap(), s);
        }
    }
}
