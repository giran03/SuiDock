//! AI limits: how much of the Claude, Codex and Antigravity subscription windows is used.
//!
//! Bar: per connected provider its app's icon (or letters) and up to two windows (its shortest and longest),
//! drawn in the chosen style, with less detail as room runs out; the `speed` icon alone when nothing is
//! connected. Panel: every window with its reset countdown, a style picker, and Connect /
//! Disconnect / Refresh, and signing in to Claude. The numbers come from `crate::limits`, and nothing is read until a provider is
//! connected.


use std::cell::Cell as Flag;

use super::limits_icons as icons;
use super::limits_styles::{self as styles, Style};
use super::ui;
use super::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::config::Config;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::limits::login::{self, Stage};
use crate::limits::{self, Failure, Level, Opts, Pools, Provider, Snapshot, Urgency, View, Window};
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::theme::Tokens;
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_RETURN};

/// Shown for a number SuiDock does not have.
const UNKNOWN: &str = "\u{2013}";

fn data_changed(n: &Note) -> bool {
    matches!(n, Note::Event(Event::Data { kind: Kind::AiLimits, .. }))
}

fn poll(opts: Opts, urgency: Urgency) {
    if opts.enabled().next().is_some() {
        limits::poll(opts, urgency);
    }
}

fn poll_scheduled(env: &Env) {
    if !crate::dock::pulse::away::locked() {
        poll(Opts::of(env.cfg), Urgency::Scheduled);
    }
}

// ---------------------------------------------------------------- numbers

/// The whole percent to show; None once the window has reset or the number is unusable.
fn percent(w: &Window, now: i64) -> Option<u8> {
    (!w.expired(now) && w.used.is_finite()).then(|| w.used.clamp(0.0, 100.0).round() as u8)
}

/// Returns `(shown_pct, used_pct)` respecting `remaining`.
fn percent_for(w: &Window, now: i64, remaining: bool) -> (Option<u8>, Option<u8>) {
    let used = percent(w, now);
    let shown = if remaining { used.map(|p| 100 - p) } else { used };
    (shown, used)
}

fn percent_text(pct: Option<u8>) -> String {
    pct.map_or_else(|| UNKNOWN.to_string(), |p| format!("{p}%"))
}

/// Moving styles may move: the user and Windows both allow it.
fn motion(opts: Opts) -> bool {
    !opts.still && crate::sys::animations_enabled()
}

/// The time to draw a moving style at.
fn frame_time(opts: Opts) -> f32 {
    if motion(opts) {
        styles::clock()
    } else {
        0.0
    }
}

/// Ms until the dock cell's next frame; None when it holds still.
pub fn next_frame_ms(cfg: &Config) -> Option<u32> {
    let opts = Opts::of(cfg);
    (opts.style.moves() && opts.on_dock().next().is_some() && motion(opts)).then_some(styles::FRAME_MS)
}

/// "14m", "2h 14m", "3d 4h"; minutes round up, so time left never reads as none.
fn countdown(secs: i64) -> String {
    if secs <= 0 {
        return "now".into();
    }
    let mins = secs.saturating_add(59) / 60;
    match mins {
        m if m < 60 => format!("{m}m"),
        m if m < 1440 => format!("{}h {}m", m / 60, m % 60),
        m => format!("{}d {}h", m / 1440, m % 1440 / 60),
    }
}

fn reset_text(w: &Window, now: i64) -> String {
    match w.resets_at {
        Some(_) if w.expired(now) => "has reset, not read since".into(),
        Some(t) => {
            // Only said when use at this pace would not last.
            let out = w.runs_out(now).map(|at| format!("out {} at this pace \u{b7} ", limits::when(at, now))).unwrap_or_default();
            format!("{out}resets in {}", countdown(t - now))
        }
        None => String::new(),
    }
}

/// How long ago a reading was made.
fn age(secs: i64) -> String {
    match secs {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} d ago", s / 86_400),
    }
}

/// Model pools in the order the provider lists them.
fn groups(s: &Snapshot) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for w in &s.windows {
        if !out.contains(&w.group.as_str()) {
            out.push(&w.group);
        }
    }
    out
}

/// The pool with the highest current use; the first when none stands out.
fn busiest_group(s: &Snapshot, now: i64) -> Option<&str> {
    let top = |g: &str| s.windows.iter().filter(|w| w.group == g).filter_map(|w| percent(w, now)).max();
    let mut best: Option<(&str, Option<u8>)> = None;
    for g in groups(s) {
        let used = top(g);
        if best.is_none_or(|(_, b)| used > b) {
            best = Some((g, used));
        }
    }
    best.map(|(g, _)| g)
}

/// The pools a provider's reading shows on the dock: the ones picked for Antigravity, the
/// busiest for the others.
fn dock_groups(p: Provider, s: &Snapshot, pools: Pools, now: i64) -> Vec<&str> {
    match p {
        Provider::Antigravity => pools.groups().to_vec(),
        _ => busiest_group(s, now).into_iter().collect(),
    }
}

/// The shortest and longest window of a pool: one entry when they are the same.
fn dock_windows<'a>(s: &'a Snapshot, group: &str) -> Vec<&'a Window> {
    let pool: Vec<&Window> = s.windows.iter().filter(|w| w.group == group).collect();
    // A window of unknown length counts as neither the shortest nor the longest.
    let short = pool.iter().copied().min_by_key(|w| if w.minutes == 0 { u32::MAX } else { w.minutes });
    // `max_by_key` keeps the last of equals; walking backwards keeps the first.
    let long = pool.iter().rev().copied().max_by_key(|w| w.minutes);
    match (short, long) {
        (Some(a), Some(b)) if !std::ptr::eq(a, b) => vec![a, b],
        (Some(a), _) => vec![a],
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------- dock cell

#[derive(Clone, Debug, PartialEq)]
struct Meter {
    label: String,
    pct: Option<u8>,
    used: Option<u8>,
}

/// What the bar shows for one connected provider, or for one of its pools.
#[derive(Clone, Debug, PartialEq)]
struct Cell {
    provider: Provider,
    /// The pool picked to be shown; none where the provider has no choice of them.
    pool: Option<&'static str>,
    meters: Vec<Meter>,
    dim: bool,
}

fn mark(p: Provider) -> &'static str {
    match p {
        Provider::Claude => "Cl",
        Provider::Codex => "Cx",
        Provider::Antigravity => "Ag",
    }
}

/// A pool's short name, to tell two cells of one provider apart.
fn pool_tag(group: &str) -> &'static str {
    if group == limits::GEMINI {
        "Gem"
    } else {
        "C&G"
    }
}

/// A provider's cells: one, or one for each pool picked.
fn cells_of(p: Provider, v: &View, pools: Pools, remaining: bool, now: i64) -> Vec<Cell> {
    let chosen: Vec<Option<&'static str>> = match p {
        Provider::Antigravity => pools.groups().iter().map(|g| Some(*g)).collect(),
        _ => vec![None],
    };
    let paired = chosen.len() > 1;
    chosen
        .into_iter()
        .map(|pool| {
            let mut meters: Vec<Meter> = v
                .snapshot
                .as_ref()
                .and_then(|s| pool.or_else(|| busiest_group(s, now)).map(|g| dock_windows(s, g)))
                .unwrap_or_default()
                .into_iter()
                .map(|w| {
                    let label = match pool.filter(|_| paired) {
                        Some(g) => format!("{} {}", pool_tag(g), w.span_label()),
                        None => w.span_label(),
                    };
                    let (pct, used) = percent_for(w, now, remaining);
                    Meter { label, pct, used }
                })
                .collect();
            if meters.is_empty() {
                let label = pool.filter(|_| paired).map_or(UNKNOWN, pool_tag);
                meters.push(Meter { label: label.into(), pct: None, used: None });
            }
            Cell { provider: p, pool, meters, dim: v.snapshot.is_none() || v.stale(now) }
        })
        .collect()
}

fn cells(opts: Opts, view: fn(Provider) -> View, now: i64) -> Vec<Cell> {
    opts.on_dock().flat_map(|p| cells_of(p, &view(p), opts.pools, opts.remaining, now)).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Detail {
    /// Mark, window names, bars and percents.
    Full,
    /// Mark, window names and bars.
    Named,
    /// Mark and bars.
    Bars,
    /// One icon for everything.
    Icon,
}

const EDGE: f32 = 7.0;
const BETWEEN: f32 = 11.0;
const GAP: f32 = 5.0;
const MARK_SIZE: f32 = 12.0;
const METER_SIZE: f32 = 10.5;
const METER_ROW: f32 = 13.0;
const BETWEEN_DIALS: f32 = 3.0;

fn dial_size(env: &Env, style: Style) -> f32 {
    if style == Style::Rings {
        (env.bar * 0.7).clamp(20.0, 34.0)
    } else {
        (env.bar * 0.6).clamp(18.0, 30.0)
    }
}

/// The app icon that marks a provider, when icons are wanted and it has arrived.
fn mark_icon(opts: Opts, p: Provider) -> Option<icons::Icon> {
    if opts.letters {
        None
    } else {
        icons::get(p)
    }
}

/// The provider app icon: sized from the bar, then by the widget's own icon scale
/// (`env.icon` against the dock's base icon size) from *Customize → Style*.
fn icon_size(env: &Env) -> f32 {
    let base = (env.bar * 0.46).clamp(14.0, 24.0);
    (base * super::icon_zoom(env)).round()
}

fn want_icons(opts: Opts, of: impl Iterator<Item = Provider>) {
    if !opts.letters {
        of.for_each(icons::want);
    }
}

/// Drawn as one shape per window ahead of the text, not as a strip in each text row.
fn boxed(opts: Opts) -> bool {
    opts.style.is_dial() || opts.upright()
}

/// Drawn ahead of the text on the dock: merged strips share one shape there too.
fn ahead(opts: Opts) -> bool {
    boxed(opts) || opts.merged
}

fn graphic_width(env: &Env, opts: Opts) -> f32 {
    if opts.merged && opts.upright() {
        opts.style.column_width() * 2.0 + 1.0
    } else if opts.upright() {
        opts.style.column_width()
    } else {
        dial_size(env, opts.style)
    }
}

fn graphic_height(env: &Env, opts: Opts) -> f32 {
    if opts.merged && !opts.upright() && !opts.style.is_dial() {
        return (opts.style.strip_height() * 1.5).round();
    }
    // The textured columns need more room than a plain bar to read.
    if opts.upright() && opts.style != Style::Bars {
        (env.bar * 0.72).clamp(20.0, 36.0)
    } else {
        dial_size(env, opts.style)
    }
}

/// Rings nest in one dial and merged windows share a shape; otherwise one per window.
fn dials(opts: Opts, c: &Cell) -> usize {
    if opts.style == Style::Rings || (opts.merged && c.meters.len() == 2) {
        1
    } else {
        c.meters.len()
    }
}

/// Whether the meter's window is named on the dock.
fn names(opts: Opts, m: &Meter) -> bool {
    // A pool's tag may lead the name, so the window is told by how it ends.
    if m.label.ends_with("Week") { !opts.no_week_label } else { !opts.no_short_label }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Columns {
    mark: f32,
    label: f32,
    bar: f32,
    pct: f32,
}

impl Columns {
    fn of(env: &Env, c: &Cell, detail: Detail) -> Columns {
        let width = |s: &str, size, weight| env.measure(s, Font::Text, size, weight).ceil();
        let opts = Opts::of(env.cfg);
        let label = c.meters.iter().filter(|m| names(opts, m)).map(|m| width(&m.label, METER_SIZE, 500)).fold(0.0, f32::max);
        let full = if opts.no_percent { 0.0 } else { width("100%", METER_SIZE, 600) };
        let style = opts.style;
        let (label, bar, pct) = if ahead(opts) {
            let n = dials(opts, c) as f32;
            // A merged strip lies as long as a bar in a text row would.
            let each = if opts.merged && !opts.upright() && !style.is_dial() {
                let base = match detail {
                    Detail::Full => 34.0,
                    Detail::Named => 26.0,
                    Detail::Bars | Detail::Icon => 20.0,
                };
                (base * style.strip_stretch()).round()
            } else {
                graphic_width(env, opts)
            };
            let graphic = n * each + (n - 1.0) * BETWEEN_DIALS;
            match detail {
                Detail::Full => (label, graphic, full),
                Detail::Named => (0.0, graphic, full),
                Detail::Bars | Detail::Icon => (0.0, graphic, 0.0),
            }
        } else {
            let stretch = style.strip_stretch();
            match detail {
                Detail::Full => (label, (34.0 * stretch).round(), full),
                Detail::Named => (label, (26.0 * stretch).round(), 0.0),
                Detail::Bars | Detail::Icon => (0.0, (20.0 * stretch).round(), 0.0),
            }
        };
        let mark = match mark_icon(opts, c.provider) {
            Some(_) => icon_size(env),
            None => width(mark(c.provider), MARK_SIZE, 700),
        };
        Columns { mark, label, bar, pct }
    }

    fn total(self) -> f32 {
        [self.mark, self.label, self.bar, self.pct].into_iter().filter(|w| *w > 0.0).map(|w| w + GAP).sum::<f32>() - GAP
    }
}

fn detail_width(env: &Env, cells: &[Cell], detail: Detail) -> f32 {
    if cells.is_empty() || detail == Detail::Icon {
        return icon_cell(env);
    }
    let sum: f32 = cells.iter().map(|c| Columns::of(env, c, detail).total()).sum();
    2.0 * EDGE + sum + BETWEEN * (cells.len() - 1) as f32
}

/// The richest form that fits in `max`.
fn detail_for(env: &Env, cells: &[Cell], max: f32) -> Detail {
    if cells.is_empty() {
        return Detail::Icon;
    }
    [Detail::Full, Detail::Named, Detail::Bars]
        .into_iter()
        .find(|d| detail_width(env, cells, *d) <= max + 0.5)
        .unwrap_or(Detail::Icon)
}

/// Where each provider sits inside the widget; drawing and the tooltip both use it.
fn cell_rects(env: &Env, cells: &[Cell], r: Rect) -> (Detail, Vec<Rect>) {
    let detail = detail_for(env, cells, r.w);
    if detail == Detail::Icon {
        return (detail, Vec::new());
    }
    let mut x = r.x + (r.w - detail_width(env, cells, detail)).max(0.0) / 2.0 + EDGE;
    let rects = cells
        .iter()
        .map(|c| {
            let w = Columns::of(env, c, detail).total();
            let rect = Rect::new(x, r.y, w, r.h);
            x += w + BETWEEN;
            rect
        })
        .collect();
    (detail, rects)
}

/// The color of a percentage in text: the plain one until it is worth a warning.
fn number_color(pct: Option<u8>, plain: crate::theme::C, t: &Tokens) -> crate::theme::C {
    pct.filter(|&p| limits::level(f32::from(p)) != Level::Ok).map_or(plain, |p| styles::color(p, t))
}

/// Resolves effective tokens, replacing `accent` with the playing song's cover color when
/// enabled, or the configured preset/custom color otherwise.
fn effective_tokens(opts: Opts, base: &Tokens) -> Tokens {
    let mut tok = *base;
    if opts.sync_now_playing {
        if let Some([a, _]) = crate::dock::song_tint::playing_colors(std::time::Instant::now()) {
            tok.accent = a;
            return tok;
        }
    }
    if let Some(rgb) = opts.color {
        tok.accent = crate::theme::C::rgb(rgb);
    }
    tok
}

fn draw_cells(cv: &mut Canvas, r: Rect, env: &Env, cells: &[Cell]) {
    let opts = Opts::of(env.cfg);
    let tok = effective_tokens(opts, env.t);
    let t = &tok;
    let (detail, rects) = cell_rects(env, cells, r);
    if detail == Detail::Icon {
        let worst = cells.iter().filter(|c| !c.dim).flat_map(|c| &c.meters).filter_map(|m| m.used).max();
        cv.icon("speed", r.cx(), r.cy(), env.icon, number_color(worst, t.icon(), t), false);
        return;
    }
    let (style, time) = (opts.style, frame_time(opts));
    for (c, area) in cells.iter().zip(rects) {
        let cols = Columns::of(env, c, detail);
        if c.dim {
            cv.push_opacity(0.45);
        }
        match mark_icon(opts, c.provider) {
            Some(icon) => icon.draw(cv, Rect::new(area.x, area.cy() - cols.mark / 2.0, cols.mark, cols.mark), t),
            None => cv.text(mark(c.provider), Rect::new(area.x, area.y, cols.mark + 1.0, area.h), MARK_SIZE, 700, t.text, Align::Leading),
        }
        let mut left = area.x + cols.mark + GAP;
        if ahead(opts) {
            let n = dials(opts, c) as f32;
            let w = (cols.bar - (n - 1.0) * BETWEEN_DIALS) / n;
            let h = graphic_height(env, opts);
            let square = |i: usize| Rect::new(left + i as f32 * (w + BETWEEN_DIALS), area.cy() - h / 2.0, w, h);
            if opts.merged && c.meters.len() == 2 {
                let values = [c.meters[0].pct, c.meters[1].pct];
                styles::merged(cv, square(0), style, opts.upright(), values, opts.remaining, time, t);
            } else if opts.upright() {
                for (i, m) in c.meters.iter().enumerate() {
                    styles::column(cv, square(i), style, m.pct, opts.remaining, time, t);
                }
            } else if !style.is_dial() {
                for (i, m) in c.meters.iter().enumerate() {
                    styles::strip(cv, square(i), style, m.pct, opts.remaining, time, t);
                }
            } else if style == Style::Rings {
                let values: Vec<Option<u8>> = c.meters.iter().map(|m| m.pct).collect();
                styles::rings(cv, square(0), &values, opts.remaining, t);
            } else {
                for (i, m) in c.meters.iter().enumerate() {
                    styles::dial(cv, square(i), style, m.pct, opts.remaining, time, t);
                }
            }
            left += cols.bar + GAP;
        }
        let top = area.cy() - METER_ROW * c.meters.len() as f32 / 2.0;
        for (i, m) in c.meters.iter().enumerate() {
            let row = Rect::new(left, top + i as f32 * METER_ROW, 0.0, METER_ROW);
            let mut x = left;
            if cols.label > 0.0 {
                let name = if names(opts, m) { m.label.as_str() } else { "" };
                cv.text(name, Rect::new(x, row.y, cols.label + 1.0, row.h), METER_SIZE, 500, t.text2, Align::Leading);
                x += cols.label + GAP;
            }
            if !ahead(opts) {
                let h = style.strip_height();
                styles::strip(cv, Rect::new(x, row.cy() - h / 2.0, cols.bar, h), style, m.pct, opts.remaining, time, t);
                x += cols.bar + GAP;
            }
            if cols.pct > 0.0 {
                cv.text(&percent_text(m.pct), Rect::new(x, row.y, cols.pct + 1.0, row.h), METER_SIZE, 600, number_color(m.used, t.text, t), Align::Trailing);
            }
        }
        if c.dim {
            cv.pop_opacity();
        }
    }
}

// ---------------------------------------------------------------- tooltip

/// Why a provider shows no fresh numbers, in a few words.
fn short_state(v: &View) -> Option<String> {
    match &v.failure {
        Some(Failure::NotInstalled) => Some("not installed".into()),
        Some(Failure::NotSignedIn) => Some("not signed in".into()),
        Some(Failure::Waiting(s)) => Some(s.clone()),
        Some(Failure::Error(s)) => Some(s.clone()),
        None if v.snapshot.is_none() => Some(if v.busy { "reading\u{2026}" } else { "not read yet" }.into()),
        None => None,
    }
}

/// One cell on one line: its windows with their countdowns.
fn provider_tip(p: Provider, pool: Option<&str>, v: &View, remaining: bool, now: i64) -> String {
    let mut parts = Vec::new();
    let mut name = p.name().to_string();
    if let Some(s) = &v.snapshot {
        let group = pool.or_else(|| busiest_group(s, now));
        if let Some(g) = group.filter(|g| !g.is_empty() && (pool.is_some() || groups(s).len() > 1)) {
            name = format!("{name} ({g})");
        }
        let suffix = if remaining { " left" } else { "" };
        for w in group.map(|g| dock_windows(s, g)).unwrap_or_default() {
            let reset = reset_text(w, now);
            let reset = if reset.is_empty() { reset } else { format!(", {reset}") };
            let (pct, _) = percent_for(w, now, remaining);
            parts.push(format!("{} {}{suffix}{reset}", w.span_label(), percent_text(pct)));
        }
        if v.stale(now) {
            parts.push(format!("read {}", age(now - s.fetched_at)));
        }
    }
    if parts.is_empty() {
        parts.push(short_state(v).unwrap_or_else(|| "no limits reported".into()));
    }
    format!("{name}: {}", parts.join(" \u{b7} "))
}

/// Every connected provider on one line, for when the pointer is on none in particular.
fn summary_tip(opts: Opts, view: fn(Provider) -> View, now: i64) -> String {
    let suffix = if opts.remaining { " left" } else { "" };
    let parts: Vec<String> = opts
        .on_dock()
        .map(|p| {
            let v = view(p);
            let number = |w: &Window| {
                let left = w.resets_at.filter(|&t| t > now).map(|t| format!(" ({})", countdown(t - now))).unwrap_or_default();
                let (pct, _) = percent_for(w, now, opts.remaining);
                format!("{} {}{suffix}{left}", w.span_label(), percent_text(pct))
            };
            let pooled: Vec<String> = v
                .snapshot
                .as_ref()
                .map(|s| {
                    let chosen = dock_groups(p, s, opts.pools, now);
                    let paired = chosen.len() > 1;
                    chosen
                        .into_iter()
                        .filter_map(|g| {
                            let nums: Vec<String> = dock_windows(s, g).into_iter().map(number).collect();
                            let nums = (!nums.is_empty()).then(|| nums.join(", "))?;
                            Some(if paired { format!("{g} {nums}") } else { nums })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let body = if pooled.is_empty() { short_state(&v).unwrap_or_else(|| UNKNOWN.into()) } else { pooled.join("; ") };
            format!("{} {body}", p.name())
        })
        .collect();
    if parts.is_empty() && opts.enabled().next().is_some() {
        "AI limits: all hidden from the dock".into()
    } else if parts.is_empty() {
        "AI limits: click to connect Claude, Codex or Antigravity".into()
    } else {
        parts.join(" \u{b7} ")
    }
}

// ---------------------------------------------------------------- widget

const MENU_REFRESH: u32 = 1;
const MENU_ANIMATE: u32 = 2;
const MENU_VERTICAL: u32 = 3;
const MENU_ICONS: u32 = 4;
const MENU_MERGED: u32 = 5;
const MENU_SHORT_LABEL: u32 = 6;
const MENU_WEEK_LABEL: u32 = 7;
const MENU_PERCENT: u32 = 8;
const MENU_STYLES: u32 = 10;
const MENU_POOLS: u32 = 30;

pub struct AiLimits {
    view: fn(Provider) -> View,
    /// What the bar showed at the last notification, so ticks redraw only on a change.
    shown: Vec<Cell>,
}

impl Default for AiLimits {
    fn default() -> Self {
        AiLimits { view: limits::view, shown: Vec::new() }
    }
}

impl AiLimits {
    fn cells(&self, env: &Env) -> Vec<Cell> {
        cells(Opts::of(env.cfg), self.view, env.now.timestamp())
    }
}

impl Widget for AiLimits {
    fn kind(&self) -> Kind {
        Kind::AiLimits
    }

    fn attach(&mut self, env: &Env) {
        let opts = Opts::of(env.cfg);
        want_icons(opts, opts.enabled());
        limits::connect_installed(opts);
        poll_scheduled(env);
        self.shown = self.cells(env);
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        let cells = self.cells(env);
        detail_width(env, &cells, detail_for(env, &cells, max))
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        draw_cells(cv, r, env, &self.cells(env));
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn != Btn::Left {
            return false;
        }
        limits::connect_installed(Opts::of(env.cfg));
        poll(Opts::of(env.cfg), Urgency::PanelOpened);
        want_icons(Opts::of(env.cfg), Provider::ALL.into_iter());
        panel::open(Kind::AiLimits, Box::new(LimitsPanel::new(self.view)));
        false
    }

    fn tooltip(&self, at: Pt, r: Rect, env: &Env) -> Option<String> {
        let opts = Opts::of(env.cfg);
        let now = env.now.timestamp();
        let cells = self.cells(env);
        let (_, rects) = cell_rects(env, &cells, r);
        // Each provider's half of the gap between two belongs to it.
        let under = rects.iter().position(|c| at.x >= c.x - BETWEEN / 2.0 && at.x < c.right() + BETWEEN / 2.0);
        Some(match under {
            Some(i) => provider_tip(cells[i].provider, cells[i].pool, &(self.view)(cells[i].provider), opts.remaining, now),
            None => summary_tip(opts, self.view, now),
        })
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        if icons::receive(n) {
            return true;
        }
        if matches!(n, Note::Setting) {
            let opts = Opts::of(env.cfg);
            want_icons(opts, opts.enabled());
        }
        let changed = data_changed(n);
        let music_changed = matches!(n, Note::Event(Event::Media(_) | Event::Artwork { .. })) && Opts::of(env.cfg).sync_now_playing;
        if matches!(n, Note::Tick) {
            poll_scheduled(env);
        }
        if !(changed || music_changed || matches!(n, Note::Tick | Note::Setting)) {
            return false;
        }
        let cells = self.cells(env);
        let differs = cells != self.shown;
        self.shown = cells;
        changed || music_changed || differs
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        // Capped so that expiry and staleness show up between reads.
        limits::next_due_ms(Opts::of(env.cfg)).map(|ms| ms.min(60_000))
    }

    fn frame_ms(&self, env: &Env) -> Option<u32> {
        let ms = next_frame_ms(env.cfg)?;
        // Dimmed and unknown readings alone are not worth redrawing for.
        let live = self.cells(env).iter().any(|c| !c.dim && c.meters.iter().any(|m| m.pct.is_some()));
        (live && !crate::dock::pulse::away::locked()).then_some(ms)
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let opts = Opts::of(env.cfg);
        let mut items = Vec::new();
        if opts.enabled().next().is_some() {
            items.extend([MenuItem::new(MENU_REFRESH, "Refresh now", false), MenuItem::separator()]);
        }
        items.extend(Style::ALL.into_iter().zip(MENU_STYLES..).map(|(s, id)| MenuItem::new(id, s.name(), s == opts.style)));
        items.push(MenuItem::separator());
        if opts.style.can_stand() {
            items.push(MenuItem::new(MENU_VERTICAL, "Vertical", opts.vertical));
        }
        items.push(MenuItem::new(MENU_MERGED, "Merged", opts.merged));
        items.push(MenuItem::new(MENU_SHORT_LABEL, "5h label", !opts.no_short_label));
        items.push(MenuItem::new(MENU_WEEK_LABEL, "Week label", !opts.no_week_label));
        items.push(MenuItem::new(MENU_PERCENT, "Percentages", !opts.no_percent));
        items.push(MenuItem::new(MENU_ICONS, "App icons", !opts.letters));
        items.push(MenuItem::new(MENU_ANIMATE, "Animate", !opts.still));
        if opts.antigravity {
            items.push(MenuItem::separator());
            items.extend(Pools::ALL.into_iter().zip(MENU_POOLS..).map(|(p, id)| {
                let label = match p {
                    Pools::Gemini => "Antigravity: Gemini",
                    Pools::ClaudeGpt => "Antigravity: Claude & GPT",
                    Pools::Both => "Antigravity: both",
                };
                MenuItem::new(id, label, p == opts.pools)
            }));
        }
        items
    }

    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        match id {
            MENU_REFRESH => poll(Opts::of(env.cfg), Urgency::Refresh),
            MENU_ANIMATE => crate::app::defer(limits::toggle_motion),
            MENU_ICONS => crate::app::defer(limits::toggle_icons),
            MENU_SHORT_LABEL => crate::app::defer(limits::toggle_short_label),
            MENU_WEEK_LABEL => crate::app::defer(limits::toggle_week_label),
            MENU_PERCENT => crate::app::defer(limits::toggle_percent),
            MENU_MERGED => {
                let merged = !Opts::of(env.cfg).merged;
                crate::app::defer(move || limits::set_merged(merged));
            }
            MENU_VERTICAL => {
                let vertical = !Opts::of(env.cfg).vertical;
                crate::app::defer(move || limits::set_vertical(vertical));
            }
            MENU_POOLS.. => {
                let Some(&pools) = Pools::ALL.get((id - MENU_POOLS) as usize) else { return false };
                crate::app::defer(move || limits::set_pools(pools));
            }
            _ => {
                let Some(&style) = id.checked_sub(MENU_STYLES).and_then(|i| Style::ALL.get(i as usize)) else { return false };
                crate::app::defer(move || limits::set_style(style));
            }
        }
        true
    }
}

// ---------------------------------------------------------------- panel layout

const W: f32 = 320.0;
const HEAD: f32 = 46.0;
const FOOT: f32 = 8.0;
const LINE: f32 = 16.0;
const SECTION_HEAD: f32 = 28.0;
const METER_BLOCK: f32 = 32.0;
const BUTTON_H: f32 = 26.0;
const FIELD_H: f32 = 32.0;
const ICON_BTN: f32 = 26.0;
/// A provider's two icon buttons in their track.
const GROUP_W: f32 = 2.0 * ICON_BTN + 2.0;
const PANEL_DIAL: f32 = 26.0;
const PANEL_ICON: f32 = 18.0;
const TILE_H: f32 = 60.0;
const TILE_GAP: f32 = 6.0;
const TILE_COLUMNS: usize = 3;
const MAX_LINES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Connect(Provider),
    Disconnect(Provider),
    Refresh,
    /// Opens or closes the style picker.
    Styles,
    Pick(Style),
    /// Which Antigravity limits the dock shows.
    Pools(Pools),
    /// Which way the strips run.
    Vertical(bool),
    Motion,
    /// App icons or letters.
    Icons,
    /// Show remaining quota instead of used percentage.
    Remaining(bool),
    /// Connecting every installed tool by itself.
    Auto(bool),
    /// Leaves a connected provider off the dock (true) or puts it back.
    Hide(Provider, bool),
    /// Signing in to Claude: start, hand over the pasted code, reopen the page, give up.
    SignIn,
    SendCode,
    OpenPage,
    CancelSignIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Plain,
    Faint,
    Bad,
}

#[derive(Clone, Debug, PartialEq)]
enum El {
    Name(Provider),
    /// The app icon ahead of a name.
    Mark(Provider),
    Plan(String),
    Button { label: &'static str, action: Action, primary: bool },
    /// One already wrapped line.
    Text(String, Tone),
    Group(String),
    Window { label: String, pct: Option<u8>, used: Option<u8>, reset: Vec<String>, dim: bool },
    Tile { style: Style, selected: bool },
    /// The button that hides a provider from the dock.
    Eye { provider: Provider, hidden: bool },
    /// The button that disconnects a provider.
    Unlink(Provider),
    /// The background that groups icon buttons.
    Track,
    /// One choice out of a few: label, what picking it does, and whether it is the one.
    Choice(Vec<(&'static str, Action, bool)>),
    /// The switch for connecting by itself, after its label.
    Switch { label: &'static str, on: bool, action: Action },
    /// Where the sign-in code is pasted.
    Field,
    Divider,
}

/// The scrolled part of the panel, in coordinates of its own top-left corner.
#[derive(Clone, Debug, Default, PartialEq)]
struct Layout {
    items: Vec<(Rect, El)>,
    height: f32,
}

impl Layout {
    fn push(&mut self, x: f32, w: f32, h: f32, el: El) {
        self.items.push((Rect::new(x, self.height, w, h), el));
        self.height += h;
    }
}

/// Greedy word wrap into at most `MAX_LINES`; the last one takes the rest and is trimmed
/// when drawn.
fn wrap(text: &str, width: f32, measure: &dyn Fn(&str) -> f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let full = lines.len() >= MAX_LINES;
        match lines.last_mut() {
            Some(line) => {
                let longer = format!("{line} {word}");
                if full || measure(&longer) <= width {
                    *line = longer;
                } else {
                    lines.push(word.to_string());
                }
            }
            None => lines.push(word.to_string()),
        }
    }
    lines
}

/// A reset note as the lines it takes beside its label: whole if it fits, else a line for
/// each of its parts, wrapped further where a part is still too long.
fn reset_lines(text: &str, width: f32, measure: &dyn Fn(&str) -> f32) -> Vec<String> {
    if measure(text) <= width {
        return vec![text.to_string()];
    }
    text.split(" \u{b7} ").flat_map(|part| wrap(part, width, measure)).collect()
}

/// Room left of a window's row for its dial or upright strip.
fn window_indent(opts: Opts) -> f32 {
    match () {
        () if opts.upright() => opts.style.column_width() + 11.0,
        () if opts.style.is_dial() => PANEL_DIAL + 9.0,
        () => 0.0,
    }
}

/// Said once while something is left to connect.
const CONNECT_NOTE: &str = "Each tool's own CLI reports its limits; SuiDock never reads your sign-in.";

fn failure_text(p: Provider, f: &Failure) -> (String, Tone) {
    let command = match p {
        Provider::Claude => "claude",
        Provider::Codex => "codex login",
        Provider::Antigravity => "agy",
    };
    match f {
        Failure::NotInstalled => (format!("The {} command-line tool is not installed.", p.name()), Tone::Plain),
        Failure::NotSignedIn => (format!("Not signed in. Run \"{command}\" in a terminal and sign in, then refresh."), Tone::Plain),
        Failure::Waiting(s) => (s.clone(), Tone::Plain),
        Failure::Error(s) => (s.clone(), Tone::Bad),
    }
}

struct Section {
    provider: Provider,
    /// Its app icon is there to be shown.
    icon: bool,
    connected: bool,
    /// Left off the dock.
    hidden: bool,
    /// The Antigravity pools picked for the dock.
    pools: Pools,
    /// Show remaining quota instead of used percentage.
    remaining: bool,
    view: View,
    /// Claude's sign-in; idle for the other providers.
    login: Stage,
    /// What was last sent is not a whole sign-in code.
    bad_code: bool,
    /// Room left of each window's row for its meter.
    indent: f32,
}

fn layout(sections: &[Section], now: i64, measure: &dyn Fn(&str, f32, u32) -> f32) -> Layout {
    let inner = W - 2.0 * ui::PAD;
    let mut l = Layout::default();
    for (i, s) in sections.iter().enumerate() {
        if i > 0 {
            l.height += 8.0;
            l.push(0.0, inner, 1.0, El::Divider);
            l.height += 6.0;
        }
        section(&mut l, s, inner, now, measure);
    }
    l
}

fn section(l: &mut Layout, s: &Section, inner: f32, now: i64, measure: &dyn Fn(&str, f32, u32) -> f32) {
    let p = s.provider;
    let y = l.height;
    let nw = measure(p.name(), ui::BODY, 600).ceil() + 2.0;
    let lead = if s.icon { PANEL_ICON + 7.0 } else { 0.0 };
    if s.icon {
        l.items.push((Rect::new(0.0, y + (SECTION_HEAD - PANEL_ICON) / 2.0, PANEL_ICON, PANEL_ICON), El::Mark(p)));
    }
    l.items.push((Rect::new(lead, y, nw, SECTION_HEAD), El::Name(p)));
    let actions = if s.connected {
        let track = Rect::new(inner - GROUP_W, y, GROUP_W, SECTION_HEAD);
        let button = |i: f32| Rect::new(track.x + 1.0 + i * ICON_BTN, y + (SECTION_HEAD - ICON_BTN) / 2.0, ICON_BTN, ICON_BTN);
        l.items.push((track, El::Track));
        l.items.push((button(0.0), El::Eye { provider: p, hidden: s.hidden }));
        l.items.push((button(1.0), El::Unlink(p)));
        GROUP_W
    } else {
        let w = measure("Connect", ui::BODY, 500).ceil() + 26.0;
        let at = Rect::new(inner - w, y + (SECTION_HEAD - BUTTON_H) / 2.0, w, BUTTON_H);
        l.items.push((at, El::Button { label: "Connect", action: Action::Connect(p), primary: true }));
        w
    };
    l.height += SECTION_HEAD;
    // Beside the name: the plan and how fresh the numbers are; under it when too long.
    if let Some(about) = about(s, now) {
        let x = lead + nw + 6.0;
        let room = (inner - actions - 6.0 - x).max(0.0);
        if measure(&about, ui::SMALL, 500) <= room {
            l.items.push((Rect::new(x, y, room, SECTION_HEAD), El::Plan(about)));
        } else {
            l.push(lead, inner - lead, LINE, El::Plan(about));
        }
    }

    let text = |l: &mut Layout, text: &str, tone: Tone| {
        for line in wrap(text, inner, &|v| measure(v, ui::SMALL, 400)) {
            l.push(0.0, inner, LINE, El::Text(line, tone));
        }
    };
    if !s.connected {
        return;
    }
    if p == Provider::Antigravity {
        l.height += 4.0;
        pool_picker(l, s.pools, inner, measure);
    }
    let v = &s.view;
    let signing_in = matches!(s.login, Stage::Waiting { .. } | Stage::Checking);
    if p == Provider::Claude && (signing_in || v.failure == Some(Failure::NotSignedIn)) {
        return sign_in(l, s, inner, measure);
    }
    if let Some(f) = &v.failure {
        let (message, tone) = failure_text(p, f);
        text(l, &message, tone);
    }
    let Some(snap) = &v.snapshot else {
        if v.busy {
            text(l, "Reading\u{2026}", Tone::Faint);
        } else if v.failure.is_none() {
            text(l, "Not read yet.", Tone::Faint);
        }
        return;
    };
    let dim = v.stale(now);
    for g in groups(snap) {
        if !g.is_empty() {
            l.push(0.0, inner, LINE + 2.0, El::Group(g.to_string()));
        }
        for w in snap.windows.iter().filter(|w| w.group == g) {
            let (pct, used) = percent_for(w, now, s.remaining);
            let label = w.span_label();
            // What is left of the row between the label and the number.
            let room = inner - s.indent - (measure(&label, ui::SMALL + 0.5, 600).ceil() + 2.0) - 56.0;
            let reset = reset_lines(&reset_text(w, now), room.max(0.0), &|v| measure(v, ui::SMALL, 400));
            let h = METER_BLOCK + reset.len().saturating_sub(1) as f32 * LINE;
            l.push(0.0, inner, h, El::Window { label, pct, used, reset, dim });
        }
    }
    if snap.windows.is_empty() {
        text(l, "No limits reported.", Tone::Faint);
    }
}

/// "Pro \u{b7} 3 min ago" for a connected provider with numbers, or what it is up to.
fn about(s: &Section, now: i64) -> Option<String> {
    let snap = s.view.snapshot.as_ref().filter(|_| s.connected)?;
    let fresh = if s.view.busy {
        "reading\u{2026}".to_string()
    } else if s.view.stale(now) {
        format!("out of date, {}", age(now - snap.fetched_at))
    } else {
        age(now - snap.fetched_at)
    };
    Some(match snap.plan.as_deref().filter(|p| !p.is_empty()) {
        Some(plan) => format!("{plan} \u{b7} {fresh}"),
        None => fresh,
    })
}

/// Claude while it is not signed in: the button, then what the sign-in is waiting for.
fn sign_in(l: &mut Layout, s: &Section, inner: f32, measure: &dyn Fn(&str, f32, u32) -> f32) {
    let text = |l: &mut Layout, text: &str, tone: Tone| {
        for line in wrap(text, inner, &|v| measure(v, ui::SMALL, 400)) {
            l.push(0.0, inner, LINE, El::Text(line, tone));
        }
    };
    let row = |l: &mut Layout, buttons: &[(&'static str, Action, bool)]| {
        l.height += 4.0;
        let n = buttons.len() as f32;
        let w = (inner - (n - 1.0) * TILE_GAP) / n;
        for (i, &(label, action, primary)) in buttons.iter().enumerate() {
            let r = Rect::new(i as f32 * (w + TILE_GAP), l.height, w, BUTTON_H);
            l.items.push((r, El::Button { label, action, primary }));
        }
        l.height += BUTTON_H + 2.0;
    };
    let cancel = ("Cancel", Action::CancelSignIn, false);
    match &s.login {
        Stage::Waiting { url } => {
            text(l, "Finish signing in in your browser. If it shows a code, paste it here.", Tone::Plain);
            l.height += 4.0;
            l.push(0.0, inner, FIELD_H, El::Field);
            if s.bad_code {
                text(l, "That isn't the whole code. Copy all of it.", Tone::Bad);
            }
            let send = ("Send code", Action::SendCode, true);
            match url {
                Some(_) => row(l, &[send, ("Open page", Action::OpenPage, false), cancel]),
                None => row(l, &[send, cancel]),
            }
        }
        Stage::Checking => {
            text(l, "Checking the code\u{2026}", Tone::Faint);
            row(l, &[cancel]);
        }
        Stage::Idle | Stage::Failed(_) => {
            match &s.login {
                Stage::Failed(message) => text(l, message, Tone::Bad),
                _ => text(l, "Not signed in. Signing in opens your browser.", Tone::Plain),
            }
            row(l, &[("Sign in", Action::SignIn, true)]);
        }
    }
}

/// Under the providers: used or remaining, and connecting by itself.
fn footer(l: &mut Layout, auto: bool, remaining: bool, unconnected: bool, measure: &dyn Fn(&str, f32, u32) -> f32) {
    let inner = W - 2.0 * ui::PAD;
    l.height += 8.0;
    l.push(0.0, inner, 1.0, El::Divider);
    l.height += 8.0;
    let choice = vec![("Used", Action::Remaining(false), !remaining), ("Left", Action::Remaining(true), remaining)];
    l.items.push((Rect::new(0.0, l.height, 108.0, BUTTON_H), El::Choice(choice)));
    let label = "Auto-connect";
    let w = measure(label, ui::SMALL, 500).ceil() + 44.0;
    l.items.push((Rect::new(inner - w, l.height, w, BUTTON_H), El::Switch { label, on: auto, action: Action::Auto(!auto) }));
    l.height += BUTTON_H;
    if unconnected {
        l.height += 6.0;
        for line in wrap(CONNECT_NOTE, inner, &|v| measure(v, ui::SMALL, 400)) {
            l.push(0.0, inner, LINE, El::Text(line, Tone::Faint));
        }
    }
}

/// The choice of which Antigravity limits go on the dock.
fn pool_picker(l: &mut Layout, picked: Pools, inner: f32, measure: &dyn Fn(&str, f32, u32) -> f32) {
    let label = "On dock";
    let lw = measure(label, ui::SMALL, 400).ceil() + 2.0;
    l.items.push((Rect::new(0.0, l.height, lw, BUTTON_H), El::Text(label.into(), Tone::Faint)));
    let choice = Pools::ALL.map(|p| (p.name(), Action::Pools(p), p == picked)).to_vec();
    l.items.push((Rect::new(lw + 8.0, l.height, inner - lw - 8.0, BUTTON_H), El::Choice(choice)));
    l.height += BUTTON_H + 6.0;
}

/// The style picker: a grid of live samples, and the switch for movement.
fn picker(opts: Opts) -> Layout {
    let inner = W - 2.0 * ui::PAD;
    let columns = TILE_COLUMNS as f32;
    let width = (inner - (columns - 1.0) * TILE_GAP) / columns;
    let mut l = Layout::default();
    for (i, style) in Style::ALL.into_iter().enumerate() {
        let (column, row) = ((i % TILE_COLUMNS) as f32, (i / TILE_COLUMNS) as f32);
        let r = Rect::new(column * (width + TILE_GAP), row * (TILE_H + TILE_GAP), width, TILE_H);
        l.height = r.bottom();
        l.items.push((r, El::Tile { style, selected: style == opts.style }));
    }
    l.height += 10.0;
    if opts.style.can_stand() {
        let half = (inner - TILE_GAP) / 2.0;
        for (i, (label, vertical)) in [("Horizontal", false), ("Vertical", true)].into_iter().enumerate() {
            let r = Rect::new(i as f32 * (half + TILE_GAP), l.height, half, BUTTON_H);
            l.items.push((r, El::Button { label, action: Action::Vertical(vertical), primary: vertical == opts.vertical }));
        }
        l.height += BUTTON_H + 8.0;
    }
    let half = (inner - TILE_GAP) / 2.0;
    let motion = if opts.still { "Animation off" } else { "Animation on" };
    let marks = if opts.letters { "App icons off" } else { "App icons on" };
    for (i, (label, action, on)) in [(motion, Action::Motion, !opts.still), (marks, Action::Icons, !opts.letters)].into_iter().enumerate() {
        let r = Rect::new(i as f32 * (half + TILE_GAP), l.height, half, BUTTON_H);
        l.items.push((r, El::Button { label, action, primary: on }));
    }
    l.height += BUTTON_H + 4.0;
    l
}

/// The tallest the scrolled part may be on the dock's monitor.
fn view_limit(env: &Env) -> f32 {
    let screen = (env.monitor.bottom - env.monitor.top) as f32 / env.scale.max(0.5);
    if screen <= 0.0 {
        return 560.0;
    }
    (screen - env.bar - HEAD - FOOT - 56.0).clamp(120.0, 720.0)
}

fn body_rect(r: Rect) -> Rect {
    Rect::new(r.x + ui::PAD, r.y + HEAD, r.w - 2.0 * ui::PAD, (r.h - HEAD - FOOT).max(0.0))
}

fn refresh_rect(r: Rect) -> Rect {
    Rect::new(r.right() - ui::PAD - ICON_BTN, r.y + 11.0, ICON_BTN, ICON_BTN)
}

/// Left of Refresh; in its place while there is nothing to refresh.
fn styles_rect(r: Rect, can_refresh: bool) -> Rect {
    let refresh = refresh_rect(r);
    if can_refresh {
        Rect { x: refresh.x - ICON_BTN, ..refresh }
    } else {
        refresh
    }
}

/// A layout rectangle as it appears in the panel.
fn on_screen(item: Rect, body: Rect, offset: f32) -> Rect {
    Rect { x: body.x + item.x, y: body.y + item.y - offset, ..item }
}

fn hit(l: &Layout, at: Pt, r: Rect, offset: f32, can_refresh: bool) -> Option<Action> {
    if can_refresh && refresh_rect(r).contains(at) {
        return Some(Action::Refresh);
    }
    if styles_rect(r, can_refresh).contains(at) {
        return Some(Action::Styles);
    }
    let body = body_rect(r);
    if !body.contains(at) {
        return None;
    }
    l.items.iter().find_map(|(rect, el)| match el {
        El::Button { action, .. } if on_screen(*rect, body, offset).contains(at) => Some(*action),
        El::Tile { style, .. } if on_screen(*rect, body, offset).contains(at) => Some(Action::Pick(*style)),
        El::Switch { action, .. } if on_screen(*rect, body, offset).contains(at) => Some(*action),
        El::Unlink(p) if on_screen(*rect, body, offset).contains(at) => Some(Action::Disconnect(*p)),
        El::Choice(options) => ui::segmented_hit(on_screen(*rect, body, offset), options.len(), at).map(|i| options[i].1),
        El::Eye { provider, hidden } if on_screen(*rect, body, offset).contains(at) => Some(Action::Hide(*provider, !hidden)),
        _ => None,
    })
}

/// The label of the icon button under the pointer, and where that button is.
fn hover_tip(l: &Layout, hovered: Action, picking: bool, r: Rect, offset: f32, can_refresh: bool) -> Option<(Rect, &'static str)> {
    match hovered {
        Action::Styles => Some((styles_rect(r, can_refresh), if picking { "Done" } else { "Style" })),
        Action::Refresh => Some((refresh_rect(r), "Refresh")),
        _ => l.items.iter().find_map(|(rect, el)| {
            let label = match el {
                El::Eye { provider, hidden } if hovered == Action::Hide(*provider, !hidden) => {
                    if *hidden { "Show on dock" } else { "Hide from dock" }
                }
                El::Unlink(p) if hovered == Action::Disconnect(*p) => "Disconnect",
                _ => return None,
            };
            Some((on_screen(*rect, body_rect(r), offset), label))
        }),
    }
}

fn draw_el(cv: &mut Canvas, r: Rect, el: &El, hovered: Option<Action>, env: &Env) {
    let t = env.t;
    match el {
        El::Name(p) => cv.text(p.name(), r, ui::BODY, 600, t.text, Align::Leading),
        El::Mark(p) => {
            if let Some(icon) = icons::get(*p) {
                icon.draw(cv, r, t);
            }
        }
        El::Plan(plan) => cv.text(plan, r, ui::SMALL, 500, t.text3, Align::Leading),
        El::Button { label, action, primary } => ui::button(cv, r, label, None, *primary, hovered == Some(*action), env),
        El::Text(line, tone) => {
            let color = match tone {
                Tone::Plain => t.text2,
                Tone::Faint => t.text3,
                Tone::Bad => t.danger,
            };
            cv.text(line, r, ui::SMALL, 400, color, Align::Leading);
        }
        El::Group(name) => cv.text(name, r, ui::SMALL, 600, t.text2, Align::Leading),
        El::Window { label, pct, used, reset, dim } => {
            if *dim {
                cv.push_opacity(0.5);
            }
            let opts = Opts::of(env.cfg);
            let tok = effective_tokens(opts, env.t);
            let t = &tok;
            let (style, time) = (opts.style, frame_time(opts));
            let indent = window_indent(opts);
            let top = if boxed(opts) { 7.0 } else { 2.0 };
            let row = Rect::new(r.x + indent, r.y + top, r.w - indent, 18.0);
            let lw = cv.measure(label, Font::Text, ui::SMALL + 0.5, 600).ceil() + 2.0;
            cv.text(label, Rect { w: lw, ..row }, ui::SMALL + 0.5, 600, t.text, Align::Leading);
            for (i, line) in reset.iter().enumerate() {
                let at = Rect::new(row.x + lw + 8.0, row.y + i as f32 * LINE, (row.w - lw - 56.0).max(0.0), row.h);
                cv.text(line, at, ui::SMALL, 400, t.text3, Align::Leading);
            }
            cv.text(&percent_text(*pct), Rect::new(row.right() - 44.0, row.y, 44.0, row.h), ui::BODY, 600, number_color(*used, t.text, t), Align::Trailing);
            if opts.upright() {
                styles::column(cv, Rect::new(r.x + 1.0, r.y + 3.0, style.column_width() + 1.0, PANEL_DIAL), style, *pct, opts.remaining, time, t);
            } else if style.is_dial() {
                styles::dial(cv, Rect::new(r.x, r.y + 3.0, PANEL_DIAL, PANEL_DIAL), style, *pct, opts.remaining, time, t);
            } else {
                let h = style.strip_height().max(5.0);
                let below = row.bottom() + reset.len().saturating_sub(1) as f32 * LINE + 1.0;
                styles::strip(cv, Rect::new(r.x, below, r.w, h), style, *pct, opts.remaining, time, t);
            }
            if *dim {
                cv.pop_opacity();
            }
        }
        El::Tile { style, selected } => {
            if hovered == Some(Action::Pick(*style)) {
                cv.fill_rrect(r, 8.0, t.surface3);
            }
            let (edge, width) = if *selected { (t.accent, 1.6) } else { (t.line, 1.0) };
            cv.stroke_rrect(r, 8.0, edge, width);
            let opts = Opts { style: *style, ..Opts::of(env.cfg) };
            sample_of(cv, Rect::new(r.x, r.y + 4.0, r.w, 34.0), opts, frame_time(opts), t);
            let name = Rect::new(r.x, r.bottom() - 20.0, r.w, 16.0);
            cv.text(style.name(), name, ui::SMALL, if *selected { 600 } else { 400 }, t.text, Align::Center);
        }
        El::Eye { provider, hidden } => {
            let icon = if *hidden { "visibility_off" } else { "visibility" };
            ui::icon_button(cv, r, icon, false, hovered == Some(Action::Hide(*provider, !hidden)), env)
        }
        El::Unlink(p) => ui::icon_button(cv, r, "link_off", false, hovered == Some(Action::Disconnect(*p)), env),
        El::Track => cv.fill_rrect(r, r.h / 2.0, t.surface2),
        El::Choice(options) => {
            let labels: Vec<&str> = options.iter().map(|o| o.0).collect();
            let pill = options.iter().position(|o| o.2).map(|i| ui::SegPill { pos: i as f32, fill: t.accent, ink: t.on_accent });
            let over = hovered.and_then(|h| options.iter().position(|o| o.1 == h));
            ui::segmented(cv, r, &labels, pill, over, env);
        }
        El::Switch { label, on, .. } => {
            cv.text(label, Rect { w: r.w - 40.0, ..r }, ui::SMALL, 500, t.text2, Align::Leading);
            ui::toggle(cv, r, *on, env);
        }
        El::Divider => ui::divider(cv, r.x, r.y, r.w, env),
        // Drawn by the panel, which holds the text.
        El::Field => {}
    }
}

/// A style at work on made-up numbers.
fn sample_of(cv: &Canvas, r: Rect, opts: Opts, time: f32, t: &Tokens) {
    let style = opts.style;
    if opts.merged {
        let (w, h) = if opts.upright() {
            (style.column_width() * 2.0 + 1.0, 30.0)
        } else if style.is_dial() {
            (30.0, 30.0)
        } else {
            (r.w - 24.0, (style.strip_height() * 1.5).round())
        };
        let at = Rect::new(r.cx() - w / 2.0, r.cy() - h / 2.0, w, h);
        styles::merged(cv, at, style, opts.upright(), [Some(78), Some(46)], false, time, t);
    } else if opts.upright() {
        let w = style.column_width() + 1.0;
        let left = r.cx() - (3.0 * w + 10.0) / 2.0;
        for (i, pct) in [46, 78, 62].into_iter().enumerate() {
            styles::column(cv, Rect::new(left + i as f32 * (w + 5.0), r.cy() - 15.0, w, 30.0), style, Some(pct), false, time, t);
        }
    } else if style.is_dial() {
        let square = Rect::new(r.cx() - 15.0, r.cy() - 15.0, 30.0, 30.0);
        match style {
            Style::Rings => styles::rings(cv, square, &[Some(78), Some(46)], false, t),
            _ => styles::dial(cv, square, style, Some(64), false, time, t),
        }
    } else {
        let h = style.strip_height().max(5.0);
        styles::strip(cv, Rect::new(r.x + 12.0, r.cy() - h / 2.0, r.w - 24.0, h), style, Some(64), false, time, t);
    }
}

// ---------------------------------------------------------------- panel

struct LimitsPanel {
    view: fn(Provider) -> View,
    hover: Option<Action>,
    scroll: ui::Scroll,
    /// The style picker is showing in place of the limits.
    picking: bool,
    /// Something in the last drawing moves.
    moving: Flag<bool>,
    /// The layout at the last notification, so ticks redraw only on a change.
    shown: Layout,
    stage: fn() -> Stage,
    /// The pasted sign-in code.
    code: ui::TextField,
    bad_code: bool,
}

impl LimitsPanel {
    fn new(view: fn(Provider) -> View) -> Self {
        let mut code = ui::TextField::new(false);
        code.max_len = login::MAX_CODE;
        LimitsPanel {
            view,
            hover: None,
            scroll: ui::Scroll::default(),
            picking: false,
            moving: Flag::new(false),
            shown: Layout::default(),
            stage: login::stage,
            code,
            bad_code: false,
        }
    }

    /// The code field is on show, so typing goes to it.
    fn asking_code(&self, env: &Env) -> bool {
        !self.picking && self.layout(env).items.iter().any(|(_, el)| *el == El::Field)
    }

    fn send_code(&mut self) {
        self.bad_code = !login::submit(&self.code.text);
        if !self.bad_code {
            self.code.set("");
        }
    }

    fn layout(&self, env: &Env) -> Layout {
        let opts = Opts::of(env.cfg);
        if self.picking {
            return picker(opts);
        }
        let sections: Vec<Section> = Provider::ALL
            .into_iter()
            .map(|p| Section {
                provider: p,
                icon: mark_icon(opts, p).is_some(),
                connected: opts.has(p),
                hidden: opts.hides(p),
                pools: opts.pools,
                remaining: opts.remaining,
                view: (self.view)(p),
                login: if p == Provider::Claude { (self.stage)() } else { Stage::Idle },
                bad_code: self.bad_code,
                indent: window_indent(opts),
            })
            .collect();
        let measure = |s: &str, size: f32, weight: u32| env.measure(s, Font::Text, size, weight);
        let mut l = layout(&sections, env.now.timestamp(), &measure);
        footer(&mut l, opts.auto, opts.remaining, sections.iter().any(|s| !s.connected), &measure);
        l
    }

    fn hit(&self, at: Pt, r: Rect, env: &Env) -> Option<Action> {
        let can_refresh = Opts::of(env.cfg).enabled().next().is_some();
        hit(&self.layout(env), at, r, self.scroll.offset, can_refresh)
    }

    fn act(&mut self, action: Action, env: &Env) {
        let (p, connect) = match action {
            Action::Refresh => return poll(Opts::of(env.cfg), Urgency::Refresh),
            Action::Styles => {
                self.picking = !self.picking;
                self.scroll = ui::Scroll::default();
                return;
            }
            Action::Pick(style) => {
                return crate::app::defer(move || {
                    limits::set_style(style);
                    panel::refresh();
                })
            }
            Action::Vertical(vertical) => {
                return crate::app::defer(move || {
                    limits::set_vertical(vertical);
                    panel::refresh();
                })
            }
            Action::Pools(pools) => {
                return crate::app::defer(move || {
                    limits::set_pools(pools);
                    panel::refresh();
                })
            }
            Action::Icons => {
                return crate::app::defer(|| {
                    limits::toggle_icons();
                    panel::refresh();
                })
            }
            Action::Motion => {
                return crate::app::defer(|| {
                    limits::toggle_motion();
                    panel::refresh();
                })
            }
            Action::Remaining(remaining) => {
                if remaining == Opts::of(env.cfg).remaining {
                    return;
                }
                return crate::app::defer(|| {
                    limits::toggle_remaining();
                    panel::refresh();
                });
            }
            Action::Auto(on) => {
                return crate::app::defer(move || {
                    limits::set_auto(on);
                    panel::refresh();
                })
            }
            Action::Hide(p, hidden) => {
                return crate::app::defer(move || {
                    limits::set_hidden(p, hidden);
                    panel::refresh();
                })
            }
            Action::SignIn | Action::CancelSignIn => {
                self.code.set("");
                self.bad_code = false;
                if action == Action::SignIn {
                    login::start();
                } else {
                    login::cancel();
                }
                return panel::refresh();
            }
            Action::SendCode => {
                self.send_code();
                return panel::refresh();
            }
            Action::OpenPage => {
                if let Stage::Waiting { url: Some(url) } = (self.stage)() {
                    crate::app::defer(move || crate::sys::open(&url));
                }
                return;
            }
            Action::Connect(p) => (p, true),
            Action::Disconnect(p) => (p, false),
        };
        crate::app::defer(move || {
            if connect {
                limits::connect(p);
            } else {
                limits::disconnect(p);
            }
            panel::refresh();
        });
    }
}

impl Panel for LimitsPanel {
    fn size(&self, env: &Env) -> (f32, f32) {
        (W, HEAD + self.layout(env).height.min(view_limit(env)) + FOOT)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let opts = Opts::of(env.cfg);
        let title = if self.picking { "Style" } else { "AI limits" };
        ui::title(cv, Rect::new(r.x + ui::PAD, r.y + 12.0, r.w - 2.0 * ui::PAD - 64.0, 24.0), title, env);
        let connected = opts.enabled().next().is_some();
        let style = styles_rect(r, connected);
        let group = if connected { Rect { w: 2.0 * ICON_BTN, ..style } } else { style };
        cv.fill_rrect(group.inset(-1.0, -1.0), group.h / 2.0 + 1.0, env.t.surface2);
        let icon = if self.picking { "check" } else { "palette" };
        ui::icon_button(cv, style, icon, self.picking, self.hover == Some(Action::Styles), env);
        self.moving.set(motion(opts) && (self.picking || (opts.style.moves() && connected)));
        if connected {
            ui::icon_button(cv, refresh_rect(r), "refresh", false, self.hover == Some(Action::Refresh), env);
        }
        let l = self.layout(env);
        let body = body_rect(r);
        // The content may have shrunk since the last scroll.
        let offset = self.scroll.offset.min((l.height - body.h).max(0.0));
        cv.clip(body);
        for (rect, el) in &l.items {
            let at = on_screen(*rect, body, offset);
            if at.bottom() >= body.y && at.y <= body.bottom() {
                if *el == El::Field {
                    self.code.draw(cv, at, "Sign-in code (Ctrl+V)", true, env);
                } else {
                    draw_el(cv, at, el, self.hover, env);
                }
            }
        }
        cv.unclip();
        let track = Rect::new(r.right() - 7.0, body.y, 3.0, body.h);
        if let Some(thumb) = self.scroll.thumb_rect(track, l.height, body.h) {
            cv.fill_rrect(thumb, 1.5, env.t.line_strong);
        }
        // Last, so it lies over whatever is around the button.
        if let Some((button, label)) = self.hover.and_then(|h| hover_tip(&l, h, self.picking, r, offset, connected)) {
            ui::tip(cv, button, label, r, env);
        }
    }

    fn press(&mut self, at: Pt, r: Rect, env: &Env) -> Reply {
        let height = self.layout(env).height;
        Reply::redraw(self.scroll.press(at, body_rect(r), None, height))
    }

    fn drag(&mut self, at: Pt, _r: Rect, _env: &Env) -> Reply {
        if !self.scroll.drag(at) {
            return Reply::None;
        }
        self.hover = None;
        Reply::Redraw
    }

    fn release(&mut self, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        Reply::redraw(self.scroll.release())
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> Reply {
        if btn != Btn::Left || self.scroll.take_dragged() {
            return Reply::None;
        }
        let Some(action) = self.hit(at, r, env) else { return Reply::None };
        self.act(action, env);
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(p, r, env));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn key(&mut self, vk: u16, mods: Mods, env: &Env) -> Reply {
        if !self.asking_code(env) {
            return Reply::None;
        }
        if VIRTUAL_KEY(vk) == VK_RETURN {
            self.send_code();
            return Reply::Redraw;
        }
        let changed = self.code.key(vk, mods);
        self.bad_code &= !changed;
        Reply::redraw(changed)
    }

    fn char(&mut self, c: char, env: &Env) -> Reply {
        if !self.asking_code(env) {
            return Reply::None;
        }
        let changed = self.code.char(c);
        self.bad_code &= !changed;
        Reply::redraw(changed)
    }

    fn wheel(&mut self, delta: f32, _at: Pt, r: Rect, env: &Env) -> Reply {
        let height = self.layout(env).height;
        Reply::redraw(self.scroll.wheel(delta, height, body_rect(r).h))
    }

    fn step(&mut self, env: &Env) -> bool {
        let height = self.layout(env).height;
        self.scroll.clamp(height, height.min(view_limit(env)));
        self.scroll.step() || self.moving.get()
    }

    fn animating(&self) -> bool {
        self.scroll.animating() || self.moving.get()
    }

    fn ambient_only(&self) -> bool {
        self.moving.get() && !self.scroll.animating()
    }

    fn notify(&mut self, n: &Note, env: &Env) -> Reply {
        if icons::receive(n) {
            return Reply::Redraw;
        }
        if matches!(n, Note::Setting) {
            want_icons(Opts::of(env.cfg), Provider::ALL.into_iter());
        }
        let changed = data_changed(n) || matches!(n, Note::Setting);
        if !(changed || matches!(n, Note::Tick)) {
            return Reply::None;
        }
        let l = self.layout(env);
        self.scroll.clamp(l.height, l.height.min(view_limit(env)));
        let differs = l != self.shown;
        self.shown = l;
        Reply::redraw(changed || differs)
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        Opts::of(env.cfg).enabled().next().map(|_| 15_000)
    }

    fn steady_tick(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use chrono::TimeZone;
    use windows::Win32::Foundation::{HWND, RECT};

    const NOW: i64 = 1_800_000_000;

    fn window(group: &str, minutes: u32, used: f32, left: i64) -> Window {
        Window { group: group.into(), minutes, used, resets_at: Some(NOW + left) }
    }

    fn snapshot(windows: Vec<Window>) -> Snapshot {
        Snapshot { plan: Some("Pro".into()), windows, fetched_at: NOW - 180 }
    }

    fn sample(p: Provider) -> View {
        let windows = match p {
            Provider::Claude => vec![window("", 300, 42.0, 8040), window("", 10080, 93.0, 270_000)],
            Provider::Codex => vec![window("", 43200, 78.0, 900_000)],
            Provider::Antigravity => vec![
                window("Gemini", 300, 12.0, 4000),
                window("Gemini", 10080, 30.0, 90_000),
                window("Claude & GPT", 300, 88.0, -5),
                window("Claude & GPT", 10080, 64.0, 90_000),
            ],
        };
        View { snapshot: Some(snapshot(windows)), failure: None, busy: false }
    }

    fn troubled(p: Provider) -> View {
        match p {
            Provider::Claude => View { failure: Some(Failure::Error("The read took too long".into())), ..sample(p) },
            Provider::Codex => View { failure: Some(Failure::NotSignedIn), ..View::default() },
            Provider::Antigravity => View { busy: true, ..View::default() },
        }
    }

    /// A provider's first cell with the default pools.
    fn cell(p: Provider, v: &View, now: i64) -> Cell {
        cells_of(p, v, Pools::default(), false, now).remove(0)
    }

    fn config(claude: bool, codex: bool, antigravity: bool) -> Config {
        let mut cfg = Config::default();
        cfg.set_opt(Kind::AiLimits.id(), &Opts { claude, codex, antigravity, ..Default::default() });
        cfg
    }

    fn env<'a>(t: &'a Tokens, cfg: &'a Config) -> Env<'a> {
        Env {
            t,
            cfg,
            now: chrono::Local.timestamp_opt(NOW, 0).unwrap(),
            hwnd: HWND::default(),
            scale: 1.0,
            bar: cfg.bar_height(),
            icon: cfg.icon_size(),
            edge: cfg.edge,
            monitor: RECT::default(),
            window: RECT::default(),
            primary: true,
            multi: false,
            dock: None,
        }
    }

    #[test]
    fn countdowns_and_ages_read_naturally() {
        let left = |s| countdown(s);
        assert_eq!([left(-1), left(1), left(60), left(61)], ["now", "1m", "1m", "2m"]);
        assert_eq!([left(8040), left(3600), left(273_600)], ["2h 14m", "1h 0m", "3d 4h"]);
        assert_eq!([age(-30), age(59), age(180), age(7200), age(200_000)], ["just now", "just now", "3 min ago", "2 h ago", "2 d ago"]);
        assert_eq!(reset_text(&window("", 300, 1.0, 8040), NOW), "resets in 2h 14m");
        assert_eq!(reset_text(&Window::default(), NOW), "");
    }

    #[test]
    fn a_hidden_provider_stays_connected_but_leaves_the_dock() {
        let opts = Opts { claude: true, codex: true, hidden: [true, false, false], ..Default::default() };
        assert_eq!(cells(opts, sample, NOW).iter().map(|c| c.provider).collect::<Vec<_>>(), [Provider::Codex]);
        assert_eq!(opts.enabled().count(), 2);
        assert!(!summary_tip(opts, sample, NOW).contains("Claude"));
        let all = Opts { hidden: [true; 3], ..opts };
        assert!(cells(all, sample, NOW).is_empty());
        assert_eq!(summary_tip(all, sample, NOW), "AI limits: all hidden from the dock");

        let t = crate::theme::DARK;
        let cfg = config(true, false, false);
        let env = env(&t, &cfg);
        let p = LimitsPanel::new(sample);
        let (w, h) = p.size(&env);
        let r = Rect::new(0.0, 0.0, w, h);
        let l = p.layout(&env);
        let (eye, _) = l.items.iter().find(|(_, el)| matches!(el, El::Eye { .. })).expect("a connected provider has an eye");
        let at = on_screen(*eye, body_rect(r), 0.0);
        assert_eq!(p.hit(Pt { x: at.cx(), y: at.cy() }, r, &env), Some(Action::Hide(Provider::Claude, true)));
        assert_eq!(l.items.iter().filter(|(_, el)| matches!(el, El::Eye { .. })).count(), 1);
    }

    #[test]
    fn a_missing_number_is_never_zero() {
        assert_eq!(percent(&window("", 300, 55.0, -1), NOW), None);
        assert_eq!(percent(&window("", 300, f32::NAN, 60), NOW), None);
        assert_eq!(percent(&window("", 300, 140.0, 60), NOW), Some(100));
        assert_eq!(percent_text(None), UNKNOWN);
        let c = cell(Provider::Codex, &View::default(), NOW);
        assert_eq!((c.meters.len(), c.meters[0].pct, c.dim), (1, None, true));
    }

    #[test]
    fn the_bar_takes_the_shortest_and_longest_window_of_the_busiest_pool() {
        let labels = |p| cell(p, &sample(p), NOW).meters.into_iter().map(|m| (m.label, m.pct)).collect::<Vec<_>>();
        assert_eq!(labels(Provider::Claude), [("5h".to_string(), Some(42)), ("Week".to_string(), Some(93))]);
        assert_eq!(labels(Provider::Codex), [("30d".to_string(), Some(78))]);
        // Antigravity shows Gemini unless told otherwise, however busy the other pool is.
        assert_eq!(labels(Provider::Antigravity), [("5h".to_string(), Some(12)), ("Week".to_string(), Some(30))]);
        // Out of order, with a window of unknown length in between.
        let s = snapshot(vec![window("", 10080, 1.0, 9), window("", 0, 2.0, 9), window("", 300, 3.0, 9)]);
        let picked: Vec<u32> = dock_windows(&s, "").iter().map(|w| w.minutes).collect();
        assert_eq!(picked, [300, 10080]);
        assert!(dock_windows(&Snapshot::default(), "").is_empty());
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn antigravity_shows_the_pools_picked_for_it() {
        let shown = |pools, v: &View| -> Vec<(Option<&str>, Vec<(String, Option<u8>)>)> {
            cells_of(Provider::Antigravity, v, pools, false, NOW).into_iter().map(|c| (c.pool, c.meters.into_iter().map(|m| (m.label, m.pct)).collect())).collect()
        };
        let m = |label: &str, pct| (label.to_string(), pct);
        let v = sample(Provider::Antigravity);
        assert_eq!(shown(Pools::ClaudeGpt, &v), [(Some("Claude & GPT"), vec![m("5h", None), m("Week", Some(64))])]);
        assert_eq!(
            shown(Pools::Both, &v),
            [(Some("Gemini"), vec![m("Gem 5h", Some(12)), m("Gem Week", Some(30))]), (Some("Claude & GPT"), vec![m("C&G 5h", None), m("C&G Week", Some(64))])]
        );
        // A pool the reading lacks is unknown, never filled in from the other one.
        let gemini = View { snapshot: Some(snapshot(vec![window("Gemini", 300, 12.0, 4000)])), ..View::default() };
        assert_eq!(shown(Pools::ClaudeGpt, &gemini), [(Some("Claude & GPT"), vec![m(UNKNOWN, None)])]);
        let mut cfg = config(false, false, true);
        cfg.set_opt(Kind::AiLimits.id(), &Opts { pools: Pools::Both, ..Opts::of(&cfg) });
        let both = summary_tip(Opts::of(&cfg), sample, NOW);
        assert!(both.contains("Gemini 5h 12%") && both.contains("; Claude & GPT 5h"), "{both}");
        let tip = provider_tip(Provider::Antigravity, Some("Claude & GPT"), &v, false, NOW);
        assert!(tip.starts_with("Antigravity (Claude & GPT): 5h"), "{tip}");
    }

    #[test]
    fn remaining_mode_inverts_display_pct_and_keeps_used() {
        let v = sample(Provider::Antigravity);
        let rem = cells_of(Provider::Antigravity, &v, Pools::Gemini, true, NOW);
        assert_eq!(rem[0].meters[0].pct, Some(88));
        assert_eq!(rem[0].meters[0].used, Some(12));
        let tip = provider_tip(Provider::Antigravity, Some("Gemini"), &v, true, NOW);
        assert!(tip.contains("5h 88% left"), "{tip}");
    }

    #[test]
    fn old_readings_are_dimmed() {
        assert!(!cell(Provider::Claude, &sample(Provider::Claude), NOW).dim);
        assert!(cell(Provider::Claude, &sample(Provider::Claude), NOW + 5000).dim);
    }

    #[test]
    fn the_cell_loses_detail_instead_of_overflowing() {
        let cfg = config(true, true, true);
        let t = crate::theme::DARK;
        let env = env(&t, &cfg);
        let cells = cells(Opts::of(&cfg), sample, NOW);
        assert_eq!(cells.len(), 3);
        for (detail, next) in [(Detail::Full, Detail::Named), (Detail::Named, Detail::Bars), (Detail::Bars, Detail::Icon)] {
            let w = detail_width(&env, &cells, detail);
            assert_eq!(detail_for(&env, &cells, w), detail);
            assert_eq!(detail_for(&env, &cells, w - 2.0), next);
            let r = Rect::new(10.0, 0.0, w, env.bar);
            let (_, rects) = cell_rects(&env, &cells, r);
            assert!(rects.first().unwrap().x >= r.x && rects.last().unwrap().right() <= r.right() + 0.01);
        }
        assert_eq!(detail_for(&env, &[], 1000.0), Detail::Icon);
        assert_eq!(detail_width(&env, &[], Detail::Icon), icon_cell(&env));
    }

    #[test]
    fn the_tooltip_speaks_for_the_provider_under_the_pointer() {
        let cfg = config(true, true, false);
        let t = crate::theme::DARK;
        let env = env(&t, &cfg);
        let w = AiLimits { view: sample, shown: Vec::new() };
        let r = Rect::new(0.0, 0.0, w.width(&env, 1000.0), env.bar);
        let (_, rects) = cell_rects(&env, &w.cells(&env), r);
        let tip = |i: usize| w.tooltip(Pt { x: rects[i].cx(), y: 10.0 }, r, &env).unwrap();
        let pace = limits::when(window("", 10080, 93.0, 270_000).runs_out(NOW).unwrap(), NOW);
        assert_eq!(tip(0), format!("Claude: 5h 42%, resets in 2h 14m \u{b7} Week 93%, out {pace} at this pace \u{b7} resets in 3d 3h"));
        assert!(tip(1).starts_with("Codex: 30d 78%"), "{}", tip(1));
        let all = summary_tip(Opts::of(&cfg), sample, NOW);
        assert!(all.starts_with("Claude 5h 42% (2h 14m)") && all.contains("Codex 30d 78%"), "{all}");
        assert!(summary_tip(Opts::default(), sample, NOW).contains("connect"));
    }

    #[test]
    fn long_messages_wrap() {
        let measure = |s: &str| s.len() as f32;
        assert_eq!(wrap("aaa bbb ccc", 7.0, &measure), ["aaa bbb", "ccc"]);
        assert_eq!(wrap("a b c d e f g", 1.0, &measure), ["a", "b", "c", "d e f g"]);
        assert!(wrap("  ", 5.0, &measure).is_empty());
    }

    #[test]
    fn a_long_reset_note_takes_more_lines() {
        let measure = |s: &str| s.chars().count() as f32;
        let note = "out at 06:05 at this pace \u{b7} resets in 3d";
        assert_eq!(reset_lines(note, 80.0, &measure), [note]);
        assert_eq!(reset_lines(note, 30.0, &measure), ["out at 06:05 at this pace", "resets in 3d"]);
        assert_eq!(reset_lines(note, 14.0, &measure), ["out at 06:05", "at this pace", "resets in 3d"]);
    }

    #[test]
    fn every_icon_button_is_named_on_hover() {
        let cfg = config(true, false, false);
        let t = crate::theme::DARK;
        let env = env(&t, &cfg);
        let p = LimitsPanel::new(sample);
        let (w, h) = p.size(&env);
        let r = Rect::new(0.0, 0.0, w, h);
        let l = p.layout(&env);
        let tip = |action| hover_tip(&l, action, false, r, 0.0, true).map(|(button, label)| (ui::tip_rect(button, 90.0, r), label));
        for (action, want) in [
            (Action::Styles, "Style"),
            (Action::Refresh, "Refresh"),
            (Action::Hide(Provider::Claude, true), "Hide from dock"),
            (Action::Disconnect(Provider::Claude), "Disconnect"),
        ] {
            let (at, label) = tip(action).expect(want);
            assert_eq!(label, want);
            assert!(at.x >= r.x && at.right() <= r.right() && at.y >= r.y && at.bottom() <= r.bottom(), "{want}");
        }
        // Buttons with their name on them need none.
        assert!(tip(Action::Connect(Provider::Codex)).is_none() && tip(Action::Auto(true)).is_none());
        let low = ui::tip_rect(Rect::new(280.0, r.bottom() - 30.0, 26.0, 26.0), 90.0, r);
        assert!(low.bottom() < r.bottom() - 30.0);
    }

    #[test]
    fn every_button_is_hit_where_it_is_drawn() {
        let t = crate::theme::DARK;
        for (cfg, view) in [(config(false, false, false), sample as fn(Provider) -> View), (config(true, false, true), sample), (config(true, true, true), troubled)] {
            let env = env(&t, &cfg);
            let p = LimitsPanel::new(view);
            let (w, h) = p.size(&env);
            let r = Rect::new(16.0, 16.0, w, h);
            let l = p.layout(&env);
            let body = body_rect(r);
            assert!((body.h - l.height.min(view_limit(&env))).abs() < 0.01);
            let mut actions = Vec::new();
            for (rect, el) in &l.items {
                assert!(rect.x >= -0.01 && rect.right() <= body.w + 0.01, "{el:?}");
                // Scrolled just far enough for the control to be in view.
                let offset = (rect.bottom() - body.h).max(0.0);
                let at = on_screen(*rect, body, offset);
                let spots: Vec<(f32, Action)> = match el {
                    El::Button { action, .. } | El::Switch { action, .. } => vec![(at.cx(), *action)],
                    El::Unlink(p) => vec![(at.cx(), Action::Disconnect(*p))],
                    El::Choice(options) => {
                        let w = (at.w - 4.0) / options.len() as f32;
                        options.iter().enumerate().map(|(i, o)| (at.x + 2.0 + (i as f32 + 0.5) * w, o.1)).collect()
                    }
                    _ => Vec::new(),
                };
                for (x, action) in spots {
                    assert_eq!(hit(&l, Pt { x, y: at.cy() }, r, offset, true), Some(action));
                    actions.push(action);
                }
            }
            let opts = Opts::of(&cfg);
            let mut wanted: Vec<Action> = Provider::ALL.into_iter().map(|p| if opts.has(p) { Action::Disconnect(p) } else { Action::Connect(p) }).collect();
            if opts.antigravity {
                wanted.extend(Pools::ALL.map(Action::Pools));
            }
            wanted.extend([Action::Remaining(false), Action::Remaining(true)]);
            wanted.push(Action::Auto(true));
            assert_eq!(actions, wanted);
            let refresh = refresh_rect(r);
            let at = Pt { x: refresh.cx(), y: refresh.cy() };
            // With nothing connected the Style button stands there instead.
            assert_eq!(p.hit(at, r, &env), Some(if opts.enabled().next().is_some() { Action::Refresh } else { Action::Styles }));
        }
    }

    #[test]
    fn a_short_screen_scrolls_the_panel() {
        let cfg = config(true, true, true);
        let t = crate::theme::DARK;
        let mut env = env(&t, &cfg);
        env.monitor = RECT { left: 0, top: 0, right: 800, bottom: 480 };
        let p = LimitsPanel::new(sample);
        assert!(p.layout(&env).height > view_limit(&env));
        assert!(p.size(&env).1 + env.bar < 480.0);
    }

    #[test]
    fn states_say_what_to_do() {
        let cfg = config(true, true, true);
        let t = crate::theme::DARK;
        let env = env(&t, &cfg);
        let lines = |p: &LimitsPanel| {
            p.layout(&env).items.into_iter().filter_map(|(_, el)| if let El::Text(s, _) = el { Some(s) } else { None }).collect::<Vec<_>>().join(" ")
        };
        let panel = LimitsPanel::new(troubled);
        let text = lines(&panel);
        assert!(text.contains("The read took too long") && text.contains("codex login") && text.contains("Reading"), "{text}");
        assert!(panel.layout(&env).items.iter().any(|(_, el)| *el == El::Plan("Pro \u{b7} 3 min ago".into())), "old numbers stay under an error");
    }

    #[test]
    fn claude_can_be_signed_in_from_the_panel() {
        fn signed_out(p: Provider) -> View {
            match p {
                Provider::Claude => View { failure: Some(Failure::NotSignedIn), ..View::default() },
                _ => sample(p),
            }
        }
        let cfg = config(true, false, false);
        let t = crate::theme::DARK;
        let env = env(&t, &cfg);
        let mut p = LimitsPanel::new(signed_out);
        let buttons = |p: &LimitsPanel| -> Vec<Action> {
            let claude = [Action::SignIn, Action::SendCode, Action::OpenPage, Action::CancelSignIn];
            p.layout(&env).items.iter().filter_map(|(_, el)| match el {
                El::Button { action, .. } if claude.contains(action) => Some(*action),
                _ => None,
            })
            .collect()
        };
        p.stage = || Stage::Idle;
        assert_eq!(buttons(&p), [Action::SignIn]);
        assert!(!p.asking_code(&env));
        p.stage = || Stage::Waiting { url: None };
        assert_eq!(buttons(&p), [Action::SendCode, Action::CancelSignIn]);
        p.stage = || Stage::Waiting { url: Some("https://claude.ai/x".into()) };
        assert_eq!(buttons(&p), [Action::SendCode, Action::OpenPage, Action::CancelSignIn]);
        assert!(p.asking_code(&env));
        p.stage = || Stage::Checking;
        assert_eq!(buttons(&p), [Action::CancelSignIn]);
        p.stage = || Stage::Failed("no".into());
        assert_eq!(buttons(&p), [Action::SignIn]);
        // Signed in, there is nothing to offer, whatever an earlier attempt said.
        let mut signed_in = LimitsPanel::new(sample);
        signed_in.stage = p.stage;
        assert!(buttons(&signed_in).is_empty());
    }

    #[test]
    fn every_style_keeps_to_its_room_and_can_be_picked() {
        let t = crate::theme::DARK;
        for style in Style::ALL {
            let mut cfg = config(true, true, true);
            cfg.set_opt(Kind::AiLimits.id(), &Opts { style, ..Opts::of(&cfg) });
            let env = env(&t, &cfg);
            let cells = cells(Opts::of(&cfg), sample, NOW);
            let widths: Vec<f32> = [Detail::Full, Detail::Named, Detail::Bars].iter().map(|d| detail_width(&env, &cells, *d)).collect();
            assert!(widths[0] > widths[1] && widths[1] > widths[2], "{style:?} {widths:?}");
            assert!(dial_size(&env, style) <= env.bar);
        }
        let cfg = config(false, false, false);
        let env = env(&t, &cfg);
        let mut p = LimitsPanel::new(sample);
        let (w, h) = p.size(&env);
        let r = Rect::new(0.0, 0.0, w, h);
        let at = styles_rect(r, false);
        assert_eq!(at.right(), body_rect(r).right(), "in line with the Connect buttons");
        assert!(styles_rect(r, true).right() <= refresh_rect(r).x);
        assert_eq!(p.hit(Pt { x: at.cx(), y: at.cy() }, r, &env), Some(Action::Styles));
        p.picking = true;
        let (w, h) = p.size(&env);
        let r = Rect::new(0.0, 0.0, w, h);
        let l = p.layout(&env);
        let body = body_rect(r);
        let picked: Vec<Style> = l
            .items
            .iter()
            .filter_map(|(rect, _)| {
                let offset = (rect.bottom() - body.h).max(0.0);
                let at = on_screen(*rect, body, offset);
                match hit(&l, Pt { x: at.cx(), y: at.cy() }, r, offset, false) {
                    Some(Action::Pick(s)) => Some(s),
                    _ => None,
                }
            })
            .collect();
        assert_eq!(picked, Style::ALL);
    }

    #[test]
    fn strips_can_stand_upright() {
        let t = crate::theme::DARK;
        let mut cfg = config(true, true, true);
        let flat = Opts::of(&cfg);
        cfg.set_opt(Kind::AiLimits.id(), &Opts { vertical: true, ..flat });
        let env = env(&t, &cfg);
        let ways = |opts: Opts| -> Vec<(Action, bool)> {
            picker(opts)
                .items
                .into_iter()
                .filter_map(|(_, el)| match el {
                    El::Button { action: action @ Action::Vertical(_), primary, .. } => Some((action, primary)),
                    _ => None,
                })
                .collect()
        };
        let cell = cell(Provider::Claude, &sample(Provider::Claude), NOW);
        for style in [Style::Bars, Style::Liquid, Style::Blocks, Style::Chomp] {
            let opts = Opts { style, ..Opts::of(&cfg) };
            let mut cfg = cfg.clone();
            cfg.set_opt(Kind::AiLimits.id(), &opts);
            let env = Env { cfg: &cfg, ..env };
            assert!(opts.upright(), "{style:?}");
            assert_eq!(Columns::of(&env, &cell, Detail::Bars).bar, 2.0 * style.column_width() + BETWEEN_DIALS);
            assert!(graphic_height(&env, opts) <= env.bar, "{style:?}");
            assert_eq!(ways(opts), [(Action::Vertical(false), false), (Action::Vertical(true), true)]);
        }
        let round = Opts { style: Style::Rings, ..Opts::of(&cfg) };
        assert!(!round.upright() && ways(round).is_empty());
    }

    /// Draws the cell and the panel as raw BGRA into the folder `SUIDOCK_FRAMES`.
    #[test]
    #[ignore]
    fn limits_snapshots() {
        let Some(dir) = std::env::var_os("SUIDOCK_FRAMES").map(std::path::PathBuf::from) else { return };
        // With the installed apps' icons only on request: after loading them the test
        // program stays open and has to be closed by hand.
        if std::env::var_os("SUIDOCK_APP_ICONS").is_some() {
            icons::load_now();
        }
        let gpu = crate::render::Gpu::new(false).unwrap();
        let scale = 2.0f32;
        let save = |name: &str, w: f32, h: f32, paint: &dyn Fn(&mut Canvas)| {
            let (wp, hp) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
            let target = crate::dock::pulse::render_check::Target::new(&gpu, wp, hp, scale);
            target.paint(&gpu, None, &|_| paint(&mut Canvas::new(&gpu, scale)));
            std::fs::write(dir.join(format!("{name}_{wp}x{hp}.bgra")), target.pixels(&gpu)).unwrap();
        };
        for (theme, t) in [("dark", crate::theme::DARK), ("light", crate::theme::LIGHT)] {
            let cfg = config(true, true, true);
            let mut env = env(&t, &cfg);
            for bar_h in [32.0f32, 52.0] {
                env.bar = bar_h;
                env.icon = if bar_h < 40.0 { 16.0 } else { 24.0 };
                let all = cells(Opts::of(&cfg), sample, NOW);
                let widths: Vec<f32> = [Detail::Full, Detail::Named, Detail::Bars, Detail::Icon].iter().map(|d| detail_width(&env, &all, *d)).collect();
                let total = widths.iter().sum::<f32>() + 50.0;
                save(&format!("cell-{theme}-{bar_h}"), total, bar_h, &|cv| {
                    cv.fill_rect(Rect::new(0.0, 0.0, total, bar_h), t.surface_solid);
                    let mut x = 10.0;
                    for w in &widths {
                        let r = Rect::new(x, 0.0, *w, bar_h);
                        cv.stroke_rrect(r, 8.0, t.line, 1.0);
                        draw_cells(cv, r, &env, &all);
                        x += w + 10.0;
                    }
                });
            }
            for (name, cfg, view) in [("full", config(true, true, true), sample as fn(Provider) -> View), ("trouble", config(true, true, true), troubled), ("empty", config(false, false, false), sample)] {
                let env = Env { cfg: &cfg, ..env };
                let p = LimitsPanel::new(view);
                let (w, h) = p.size(&env);
                save(&format!("panel-{theme}-{name}"), w, h, &|cv| {
                    let r = Rect::new(0.0, 0.0, w, h);
                    cv.fill_rect(r, t.surface_solid);
                    p.draw(cv, r, &env);
                });
            }
            for style in Style::ALL {
                let mut cfg = config(true, true, true);
                cfg.set_opt(Kind::AiLimits.id(), &Opts { style, ..Opts::of(&cfg) });
                let env = Env { cfg: &cfg, bar: 52.0, icon: 24.0, ..env };
                let all = cells(Opts::of(&cfg), sample, NOW);
                let w = detail_width(&env, &all, Detail::Full) + 20.0;
                save(&format!("style-{theme}-{}", style.name()), w, env.bar, &|cv| {
                    cv.fill_rect(Rect::new(0.0, 0.0, w, env.bar), t.surface_solid);
                    draw_cells(cv, Rect::new(10.0, 0.0, w - 20.0, env.bar), &env, &all);
                });
                let p = LimitsPanel::new(sample);
                let (w, h) = p.size(&env);
                save(&format!("rows-{theme}-{}", style.name()), w, h, &|cv| {
                    cv.fill_rect(Rect::new(0.0, 0.0, w, h), t.surface_solid);
                    p.draw(cv, Rect::new(0.0, 0.0, w, h), &env);
                });
            }
            for style in [Style::Liquid, Style::Blocks, Style::Chomp, Style::Bars] {
                let mut cfg = config(true, true, true);
                cfg.set_opt(Kind::AiLimits.id(), &Opts { style, vertical: true, ..Opts::of(&cfg) });
                for bar_h in [32.0f32, 52.0] {
                    let env = Env { cfg: &cfg, bar: bar_h, ..env };
                    let all = cells(Opts::of(&cfg), sample, NOW);
                    let w = detail_width(&env, &all, Detail::Full) + 20.0;
                    save(&format!("upright-{theme}-{}-{bar_h}", style.name()), w, bar_h, &|cv| {
                        cv.fill_rect(Rect::new(0.0, 0.0, w, bar_h), t.surface_solid);
                        draw_cells(cv, Rect::new(10.0, 0.0, w - 20.0, bar_h), &env, &all);
                    });
                }
                let env = Env { cfg: &cfg, ..env };
                let mut p = LimitsPanel::new(sample);
                for picking in [false, true] {
                    p.picking = picking;
                    let (w, h) = p.size(&env);
                    save(&format!("uprightpanel-{theme}-{}-{picking}", style.name()), w, h, &|cv| {
                        cv.fill_rect(Rect::new(0.0, 0.0, w, h), t.surface_solid);
                        p.draw(cv, Rect::new(0.0, 0.0, w, h), &env);
                    });
                }
            }
            {
                let mut cfg = config(true, true, true);
                cfg.set_opt(Kind::AiLimits.id(), &Opts { pools: Pools::Both, ..Opts::of(&cfg) });
                for bar_h in [32.0f32, 52.0] {
                    let env = Env { cfg: &cfg, bar: bar_h, ..env };
                    let all = cells(Opts::of(&cfg), sample, NOW);
                    let w = detail_width(&env, &all, Detail::Full) + 20.0;
                    save(&format!("both-{theme}-{bar_h}"), w, bar_h, &|cv| {
                        cv.fill_rect(Rect::new(0.0, 0.0, w, bar_h), t.surface_solid);
                        draw_cells(cv, Rect::new(10.0, 0.0, w - 20.0, bar_h), &env, &all);
                    });
                }
                let env = Env { cfg: &cfg, ..env };
                let p = LimitsPanel::new(sample);
                let (w, h) = p.size(&env);
                save(&format!("bothpanel-{theme}"), w, h, &|cv| {
                    cv.fill_rect(Rect::new(0.0, 0.0, w, h), t.surface_solid);
                    p.draw(cv, Rect::new(0.0, 0.0, w, h), &env);
                });
            }
            for (name, stage) in [
                ("button", (|| Stage::Idle) as fn() -> Stage),
                ("waiting", || Stage::Waiting { url: Some(String::new()) }),
                ("failed", || Stage::Failed("Sign-in timed out. Try again.".into())),
            ] {
                let cfg = config(true, false, false);
                let env = Env { cfg: &cfg, ..env };
                let mut p = LimitsPanel::new(|_| View { failure: Some(Failure::NotSignedIn), ..View::default() });
                p.stage = stage;
                p.bad_code = name == "waiting";
                let (w, h) = p.size(&env);
                save(&format!("signin-{theme}-{name}"), w, h, &|cv| {
                    cv.fill_rect(Rect::new(0.0, 0.0, w, h), t.surface_solid);
                    p.draw(cv, Rect::new(0.0, 0.0, w, h), &env);
                });
            }
            {
                let cfg = config(true, true, true);
                let env = Env { cfg: &cfg, ..env };
                let mut p = LimitsPanel::new(sample);
                p.hover = Some(Action::Hide(Provider::Claude, true));
                let (w, h) = p.size(&env);
                save(&format!("panel-{theme}-tip"), w, h, &|cv| {
                    cv.fill_rect(Rect::new(0.0, 0.0, w, h), t.surface_solid);
                    p.draw(cv, Rect::new(0.0, 0.0, w, h), &env);
                });
            }
            {
                let mut p = LimitsPanel::new(sample);
                p.picking = true;
                let (w, h) = p.size(&env);
                save(&format!("picker-{theme}"), w, h, &|cv| {
                    cv.fill_rect(Rect::new(0.0, 0.0, w, h), t.surface_solid);
                    p.draw(cv, Rect::new(0.0, 0.0, w, h), &env);
                });
            }
        }
    }
}
