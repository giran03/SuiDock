//! Screen time and day timeline widgets, both fed by `sensors::activity` (foreground exe
//! stems per minute, idle minutes not counted). They hold a ref-counted handle on the sensor,
//! so the WinEvent hook only exists while one of them is in the dock.
//!
//! ScreenTime bar: today's total in one of the `reading` looks; panel: top apps with progress
//! bars and a 7-day strip. Timeline bar: the day by category as a strip, hour columns, a dial
//! or a breakdown; panel: larger strip,
//! legend, and per-app category (click an app to cycle it). The exe -> category map is
//! user-editable in `cfg.opt("timeline")` and has sensible defaults.
//!
//! Both panels browse back through the saved month (arrows or Left / Right).
//!
//! Completed Pomodoro focus sessions are read from `focus::today_sessions` and drawn
//! as accent bands along the top of the timeline strip.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, NaiveDate, Timelike};
use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LEFT, VK_RIGHT};

use super::clock::ms_to_boundary;
use super::focus::{self, Session};
use super::reading::{self, Look};
use super::ui;
use super::{Btn, Env, Kind, Mods, Note, Widget};
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::activity::{self, DayData, Run};
use crate::theme::{Tokens, C};

pub fn create(kind: Kind) -> Box<dyn Widget> {
    match kind {
        Kind::Timeline => Box::new(Timeline { handle: None, day: DayData::default(), pomo: Vec::new() }),
        _ => Box::new(ScreenTime { handle: None, total: 0 }),
    }
}

// ---------------------------------------------------------------- categories

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cat {
    Work,
    Web,
    Play,
    Social,
    Other,
}

impl Cat {
    pub const ALL: [Cat; 5] = [Cat::Work, Cat::Web, Cat::Play, Cat::Social, Cat::Other];

    pub fn name(self) -> &'static str {
        match self {
            Cat::Work => "Work",
            Cat::Web => "Web",
            Cat::Play => "Play",
            Cat::Social => "Social",
            Cat::Other => "Other",
        }
    }

    fn parse(s: &str) -> Option<Cat> {
        Cat::ALL.into_iter().find(|c| c.name().eq_ignore_ascii_case(s.trim()))
    }

    fn next(self) -> Cat {
        Cat::ALL[(self as usize + 1) % Cat::ALL.len()]
    }

    fn color(self, t: &Tokens) -> C {
        match self {
            Cat::Work => t.accent,
            Cat::Web => t.ok,
            Cat::Play => t.warn,
            Cat::Social => t.danger,
            Cat::Other => t.text3,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineStyle {
    /// The day as one strip.
    #[default]
    Strip,
    /// A column per hour, as tall as the minutes used.
    Hours,
    /// The day round a 24 hour dial.
    Ring,
    /// The share of each category.
    Breakdown,
}

pub const TIMELINE_STYLES: [TimelineStyle; 4] = [TimelineStyle::Strip, TimelineStyle::Hours, TimelineStyle::Ring, TimelineStyle::Breakdown];
/// Widths and thicknesses of the strip, DIPs.
pub const LENGTHS: [f32; 3] = [80.0, 120.0, 180.0];
pub const THICKNESS: [f32; 3] = [4.0, 8.0, 14.0];

/// The Day timeline's options. `categories` maps an exe stem to a category name, overriding
/// the built-in defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimelineCfg {
    pub categories: BTreeMap<String, String>,
    pub style: TimelineStyle,
    /// Everything in the accent color instead of a color per category.
    pub mono: bool,
    /// Index into [`LENGTHS`] and [`THICKNESS`].
    pub length: u8,
    pub thickness: u8,
    /// From the first use to now instead of midnight to midnight.
    pub active_only: bool,
    pub now_marker: bool,
    pub focus_bands: bool,
    pub show_total: bool,
}

impl Default for TimelineCfg {
    fn default() -> Self {
        Self {
            categories: BTreeMap::new(),
            style: TimelineStyle::Strip,
            mono: false,
            length: 1,
            thickness: 1,
            active_only: false,
            now_marker: true,
            focus_bands: true,
            show_total: false,
        }
    }
}

impl TimelineCfg {
    fn length(&self) -> f32 {
        LENGTHS[usize::from(self.length).min(LENGTHS.len() - 1)]
    }

    fn thickness(&self) -> f32 {
        THICKNESS[usize::from(self.thickness).min(THICKNESS.len() - 1)]
    }

    fn color(&self, cat: Cat, t: &Tokens) -> C {
        match (self.mono, cat) {
            (false, _) => cat.color(t),
            (true, Cat::Other) => t.accent.a(0.45),
            (true, _) => t.accent,
        }
    }
}

/// Screen time's options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenOpts {
    pub look: Look,
    pub format: TimeFormat,
    /// Minutes a day to stay under; 0 for no limit.
    pub limit: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeFormat {
    /// "3 h 12 m".
    #[default]
    Long,
    /// "3:12".
    Clock,
    /// "3.2 h".
    Hours,
}

pub const FORMATS: [TimeFormat; 3] = [TimeFormat::Long, TimeFormat::Clock, TimeFormat::Hours];
pub const SCREEN_ICONS: [&str; 4] = ["hourglass_top", "monitoring", "visibility", "devices"];
/// What the ring fills toward when no limit is set.
const RING_MINUTES: u32 = 480;

impl ScreenOpts {
    fn text(&self, minutes: u32) -> String {
        match self.format {
            TimeFormat::Long => fmt_duration(minutes),
            TimeFormat::Clock => format!("{}:{:02}", minutes / 60, minutes % 60),
            TimeFormat::Hours => format!("{:.1} h", minutes as f32 / 60.0),
        }
    }

    fn over(&self, minutes: u32) -> bool {
        self.limit > 0 && minutes > self.limit
    }
}

pub fn default_category(exe: &str) -> Cat {
    match exe {
        "code" | "code - insiders" | "cursor" | "windsurf" | "zed" | "devenv" | "rider64" | "idea64" | "pycharm64" | "webstorm64" | "clion64" | "goland64" | "studio64" | "sublime_text" | "notepad++" | "notepad" | "windowsterminal" | "wt" | "cmd" | "powershell" | "pwsh" | "conhost" | "alacritty" | "wezterm-gui" | "claude" | "unity" | "unityhub" | "blender" | "figma" | "winword" | "excel" | "powerpnt" | "onenote" | "obsidian" | "notion" => Cat::Work,
        "chrome" | "msedge" | "firefox" | "brave" | "opera" | "vivaldi" | "arc" | "zen" | "iexplore" => Cat::Web,
        "steam" | "steamwebhelper" | "epicgameslauncher" | "battle.net" | "riotclientservices" | "valorant" | "javaw" | "minecraft" | "gog galaxy" | "goggalaxy" | "eldenring" | "fortniteclient-win64-shipping" | "leagueclient" => Cat::Play,
        "discord" | "slack" | "teams" | "ms-teams" | "telegram" | "whatsapp" | "signal" | "element" | "zoom" | "skype" | "outlook" | "thunderbird" => Cat::Social,
        _ => Cat::Other,
    }
}

pub fn category_of(exe: &str, map: &BTreeMap<String, String>) -> Cat {
    map.get(exe).and_then(|c| Cat::parse(c)).unwrap_or_else(|| default_category(exe))
}

/// A stretch of the day in one category (minutes of the day).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seg {
    pub s: u16,
    pub e: u16,
    pub cat: Cat,
}

/// Runs coloured by category; touching runs of the same category merge.
pub fn segments(runs: &[Run], map: &BTreeMap<String, String>) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    for r in runs {
        let cat = category_of(&r.app, map);
        let (s, e) = (r.s, r.s + r.n);
        match out.last_mut() {
            Some(last) if last.cat == cat && last.e == s => last.e = e,
            _ => out.push(Seg { s, e, cat }),
        }
    }
    out
}

fn cat_minutes(day: &DayData, map: &BTreeMap<String, String>) -> [u32; 5] {
    let mut m = [0u32; 5];
    for (app, mins) in &day.apps {
        m[category_of(app, map) as usize] += mins;
    }
    m
}

// ---------------------------------------------------------------- formatting

/// "42 m", "3 h 12 m".
pub fn fmt_duration(minutes: u32) -> String {
    if minutes < 60 { format!("{minutes} m") } else { format!("{} h {} m", minutes / 60, minutes % 60) }
}

fn app_label(stem: &str) -> String {
    let mut c = stem.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn pull_day(env: &Env) -> DayData {
    activity::day(env.now.date_naive())
}

// ---------------------------------------------------------------- day browsing

const NAV_BTN: f32 = 24.0;
const NAV_LABEL: f32 = 82.0;

/// The day a panel shows: the picked one while it is still saved, else today.
#[derive(Clone, Copy, Default)]
struct DayNav {
    picked: Option<NaiveDate>,
    /// Arrow under the pointer: false = back, true = forward.
    hover: Option<bool>,
}

impl DayNav {
    fn shown(&self, today: NaiveDate) -> NaiveDate {
        let first = activity::first_kept(today);
        self.picked.map_or(today, |d| d.clamp(first, today))
    }

    /// Moves one day, stopping at the oldest saved day and at today. True when it moved.
    fn step(&mut self, forward: bool, today: NaiveDate) -> bool {
        let from = self.shown(today);
        let to = (from + Duration::days(if forward { 1 } else { -1 })).clamp(activity::first_kept(today), today);
        self.picked = (to != today).then_some(to);
        to != from
    }

    fn rects(r: Rect) -> (Rect, Rect) {
        let next = Rect::new(r.right() - ui::PAD - NAV_BTN + 4.0, r.y + 12.0, NAV_BTN, NAV_BTN);
        (Rect::new(next.x - NAV_LABEL - NAV_BTN, next.y, NAV_BTN, NAV_BTN), next)
    }

    fn hit(at: Pt, r: Rect) -> Option<bool> {
        let (prev, next) = Self::rects(r);
        if prev.contains(at) {
            Some(false)
        } else {
            next.contains(at).then_some(true)
        }
    }

    fn set_hover(&mut self, at: Option<Pt>, r: Rect) -> bool {
        let h = at.and_then(|p| Self::hit(p, r));
        std::mem::replace(&mut self.hover, h) != h
    }

    fn draw(&self, cv: &Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let today = env.now.date_naive();
        let shown = self.shown(today);
        let (prev, next) = Self::rects(r);
        for (rect, icon, forward, enabled) in [
            (prev, "chevron_left", false, shown > activity::first_kept(today)),
            (next, "chevron_right", true, shown < today),
        ] {
            ui::hover_fill(cv, rect, enabled && self.hover == Some(forward), env);
            cv.icon(icon, rect.cx(), rect.cy(), 16.0, if enabled { t.text2 } else { t.text3.a(0.35) }, false);
        }
        cv.text(&day_label(shown, today), Rect::new(prev.right(), prev.y, NAV_LABEL, prev.h), ui::SMALL, 500, t.text2, Align::Center);
    }
}

/// "Today", "Yesterday", "Tue 24 Nov".
fn day_label(day: NaiveDate, today: NaiveDate) -> String {
    match (today - day).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => day.format("%a %-d %b").to_string(),
    }
}

fn arrow_key(vk: u16) -> Option<bool> {
    match vk {
        v if v == VK_LEFT.0 => Some(false),
        v if v == VK_RIGHT.0 => Some(true),
        _ => None,
    }
}

// ---------------------------------------------------------------- ScreenTime

pub struct ScreenTime {
    handle: Option<activity::Handle>,
    total: u32,
}

impl Widget for ScreenTime {
    fn kind(&self) -> Kind {
        Kind::ScreenTime
    }

    fn attach(&mut self, env: &Env) {
        self.handle = Some(activity::acquire());
        self.total = pull_day(env).total();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let o = env.cfg.opt::<ScreenOpts>(Kind::ScreenTime.id());
        o.look.width(env, &o.text(self.total), "Screen time")
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let o = env.cfg.opt::<ScreenOpts>(Kind::ScreenTime.id());
        let full = if o.limit > 0 { o.limit } else { RING_MINUTES };
        let icon = SCREEN_ICONS[usize::from(o.look.icon).min(SCREEN_ICONS.len() - 1)];
        let read = reading::Reading { icon, text: &o.text(self.total), label: "Screen time", frac: self.total as f32 / full as f32, over: o.over(self.total) };
        o.look.draw(cv, r, env, &read);
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn == Btn::Left {
            panel::open(Kind::ScreenTime, Box::new(ScreenPanel::new(env)));
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let o = env.cfg.opt::<ScreenOpts>(Kind::ScreenTime.id());
        let mut s = format!("Screen time today: {}", fmt_duration(self.total));
        if o.limit > 0 {
            let word = if o.over(self.total) { "over" } else { "of" };
            s.push_str(&format!(" \u{b7} {word} your {} limit", fmt_duration(o.limit)));
        }
        Some(s)
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        if !matches!(n, Note::Tick) {
            return false;
        }
        activity::sample(env.now);
        let total = pull_day(env).total();
        std::mem::replace(&mut self.total, total) != total
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        Some(ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), false))
    }
}

struct ScreenPanel {
    day: DayData,
    week: [u32; 7],
    /// The day on show; the week strip ends on it.
    shown: NaiveDate,
    nav: DayNav,
}

const W: f32 = 320.0;

impl ScreenPanel {
    fn new(env: &Env) -> Self {
        Self::showing(DayNav::default(), env)
    }

    fn showing(nav: DayNav, env: &Env) -> Self {
        let shown = nav.shown(env.now.date_naive());
        ScreenPanel { day: activity::day(shown), week: activity::week(shown), shown, nav }
    }

    fn go(&mut self, forward: bool, env: &Env) -> Reply {
        let moved = self.nav.step(forward, env.now.date_naive());
        if moved {
            *self = Self::showing(self.nav, env);
        }
        Reply::redraw(moved)
    }

    fn rows(&self) -> usize {
        self.day.apps.len().min(6)
    }
}

impl Panel for ScreenPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (W, 96.0 + self.rows().max(1) as f32 * 38.0 + 16.0 + 92.0)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        ui::title(cv, Rect::new(x, r.y + 12.0, w, 22.0), "Screen time", env);
        self.nav.draw(cv, r, env);
        cv.text(&fmt_duration(self.day.total()), Rect::new(x, r.y + 36.0, w, 34.0), 26.0, 600, t.text, Align::Leading);
        let today = env.now.date_naive();
        let when = if self.shown == today { "today".to_string() } else { day_label(self.shown, today) };
        ui::caption(cv, Rect::new(x, r.y + 70.0, w, 18.0), &format!("{when}, idle time excluded"), env);
        let top = self.day.top(6);
        let max = top.first().map(|a| a.1).unwrap_or(1).max(1) as f32;
        let mut y = r.y + 96.0;
        if top.is_empty() {
            let empty = if self.shown == today { "Nothing recorded yet. Counts update every minute." } else { "Nothing recorded that day." };
            ui::caption(cv, Rect::new(x, y, w, 30.0), empty, env);
            y += 38.0;
        }
        for (app, mins) in &top {
            cv.text(&app_label(app), Rect::new(x, y, w - 80.0, 22.0), ui::BODY, 400, t.text, Align::Leading);
            cv.text(&fmt_duration(*mins), Rect::new(r.right() - ui::PAD - 80.0, y, 80.0, 22.0), ui::SMALL, 500, t.text2, Align::Trailing);
            ui::progress(cv, Rect::new(x, y + 24.0, w, 5.0), *mins as f32 / max, t.accent, env);
            y += 38.0;
        }
        y += 8.0;
        ui::divider(cv, x, y, w, env);
        self.draw_week(cv, Rect::new(x, y + 8.0, w, 76.0), env);
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> Reply {
        match DayNav::hit(at, r) {
            Some(forward) if btn == Btn::Left => self.go(forward, env),
            _ => Reply::None,
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        Reply::redraw(self.nav.set_hover(at, r))
    }

    fn key(&mut self, vk: u16, _mods: Mods, env: &Env) -> Reply {
        arrow_key(vk).map_or(Reply::None, |forward| self.go(forward, env))
    }

    fn notify(&mut self, n: &Note, env: &Env) -> Reply {
        if !matches!(n, Note::Tick) {
            return Reply::None;
        }
        *self = Self::showing(self.nav, env);
        Reply::Redraw
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        Some(ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), false))
    }
}

impl ScreenPanel {
    fn draw_week(&self, cv: &Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let max = (*self.week.iter().max().unwrap_or(&1)).max(1) as f32;
        let colw = r.w / 7.0;
        let bar_h = r.h - 18.0;
        for (i, mins) in self.week.iter().enumerate() {
            let date = self.shown - Duration::days(6 - i as i64);
            let h = (*mins as f32 / max * bar_h).max(2.0);
            let bar = Rect::new(r.x + i as f32 * colw + colw / 2.0 - 7.0, r.y + bar_h - h, 14.0, h);
            cv.fill_rrect(bar, 4.0, if i == 6 { t.accent } else { t.surface3 });
            let name = ["M", "T", "W", "T", "F", "S", "S"][date.weekday().num_days_from_monday() as usize];
            cv.text(name, Rect::new(r.x + i as f32 * colw, r.y + bar_h + 2.0, colw, 14.0), 10.5, 500, t.text3, Align::Center);
        }
    }
}

impl Drop for ScreenTime {
    fn drop(&mut self) {
        self.handle = None;
    }
}

// ---------------------------------------------------------------- Timeline

pub struct Timeline {
    handle: Option<activity::Handle>,
    day: DayData,
    pomo: Vec<Session>,
}

pub fn pomo_minutes(sessions: &[Session]) -> u32 {
    sessions.iter().map(|s| s.end.saturating_sub(s.start) as u32).sum()
}

/// How a strip is drawn: the minutes of the day it spans and what goes on it.
struct StripLook<'a> {
    cfg: &'a TimelineCfg,
    from: u32,
    to: u32,
}

/// The minutes of the day on show: all of it, or from the first use to now in whole hours.
fn span(cfg: &TimelineCfg, runs: &[Run], now_min: u32) -> (u32, u32) {
    match runs.first() {
        Some(first) if cfg.active_only => {
            let from = u32::from(first.s) / 60 * 60;
            (from, (now_min / 60 * 60 + 60).clamp(from + 60, 1440))
        }
        _ => (0, 1440),
    }
}

fn draw_strip(cv: &Canvas, r: Rect, day: &DayData, pomo: &[Session], look: &StripLook, now_min: Option<u32>, env: &Env) {
    let t = env.t;
    let span = (look.to - look.from).max(1) as f32;
    let x_of = |minute: f32| r.x + r.w * (minute - look.from as f32) / span;
    cv.fill_rrect(r, r.h / 2.0, t.surface3);
    cv.clip(r);
    for seg in segments(&day.runs, &look.cfg.categories) {
        let w = (r.w * (seg.e - seg.s) as f32 / span).max(1.0);
        cv.fill_rect(Rect::new(x_of(seg.s as f32), r.y, w, r.h), look.cfg.color(seg.cat, t));
    }
    let ph = (r.h * 0.35).max(2.5).min(r.h);
    for s in pomo {
        if s.end <= s.start {
            continue;
        }
        let w = (r.w * (s.end - s.start) as f32 / span).max(2.0);
        cv.fill_rect(Rect::new(x_of(s.start as f32), r.y, w, ph), t.accent_strong);
    }
    cv.unclip();
    if let Some(now_min) = now_min {
        cv.fill_rect(Rect::new(x_of(now_min as f32) - 0.5, r.y - 2.0, 1.5, r.h + 4.0), t.text);
    }
}

/// Minutes used in each category, per hour of the day.
fn hour_minutes(runs: &[Run], map: &BTreeMap<String, String>) -> [[u32; 5]; 24] {
    let mut hours = [[0u32; 5]; 24];
    for r in runs {
        let cat = category_of(&r.app, map) as usize;
        for m in r.s..r.s + r.n {
            if let Some(hour) = hours.get_mut(usize::from(m) / 60) {
                hour[cat] += 1;
            }
        }
    }
    hours
}

fn draw_hours(cv: &Canvas, r: Rect, day: &DayData, pomo: &[Session], look: &StripLook, now_min: Option<u32>, env: &Env) {
    let t = env.t;
    let hours = hour_minutes(&day.runs, &look.cfg.categories);
    let (first, last) = (look.from / 60, look.to.div_ceil(60));
    let step = r.w / (last - first).max(1) as f32;
    let w = (step - 1.0).max(1.5);
    for h in first..last {
        let x = r.x + (h - first) as f32 * step;
        cv.fill_rrect(Rect::new(x, r.bottom() - 2.0, w, 2.0), 1.0, t.surface3);
        let mut base = r.bottom();
        for cat in Cat::ALL {
            let mins = hours[h as usize % 24][cat as usize];
            if mins > 0 {
                let height = (r.h * mins as f32 / 60.0).max(1.5).min(base - r.y);
                base -= height;
                cv.fill_rect(Rect::new(x, base, w, height), look.cfg.color(cat, t));
            }
        }
        if pomo.iter().any(|s| u32::from(s.start) < (h + 1) * 60 && u32::from(s.end) > h * 60) {
            cv.fill_circle(x + w / 2.0, r.y - 3.0, 1.5, t.accent_strong);
        }
    }
    if let Some(now_min) = now_min {
        let x = r.x + (now_min.saturating_sub(look.from)) as f32 / 60.0 * step;
        cv.fill_rect(Rect::new(x - 0.5, r.y - 2.0, 1.5, r.h + 4.0), t.text.a(0.6));
    }
}

/// The day round a dial, midnight at the top.
#[allow(clippy::too_many_arguments)]
fn draw_dial(cv: &Canvas, (cx, cy): (f32, f32), d: f32, day: &DayData, pomo: &[Session], look: &StripLook, now_min: Option<u32>, env: &Env) {
    let t = env.t;
    let width = (d * 0.16).max(3.0);
    let rad = d / 2.0 - width / 2.0;
    let turn = |minute: u32| minute as f32 / 1440.0;
    cv.stroke_circle(cx, cy, rad, t.surface3, width);
    for seg in segments(&day.runs, &look.cfg.categories) {
        cv.arc(cx, cy, rad, turn(seg.s.into()), turn((seg.e - seg.s).into()).max(0.004), look.cfg.color(seg.cat, t), width);
    }
    for s in pomo.iter().filter(|s| s.end > s.start) {
        cv.arc(cx, cy, rad - width, turn(s.start.into()), turn((s.end - s.start).into()).max(0.004), t.accent_strong, 2.0);
    }
    if let Some(now_min) = now_min {
        let a = turn(now_min) * std::f32::consts::TAU;
        cv.fill_circle(cx + rad * a.sin(), cy - rad * a.cos(), width * 0.55, t.text);
    }
}

/// A bar split by the share of each category.
fn draw_breakdown(cv: &Canvas, r: Rect, day: &DayData, cfg: &TimelineCfg, env: &Env) {
    let t = env.t;
    let minutes = cat_minutes(day, &cfg.categories);
    let total: u32 = minutes.iter().sum();
    cv.fill_rrect(r, r.h / 2.0, t.surface3);
    if total == 0 {
        return;
    }
    cv.clip(r);
    let mut x = r.x;
    for cat in Cat::ALL {
        let w = r.w * minutes[cat as usize] as f32 / total as f32;
        if w > 0.0 {
            // A hairline keeps neighbors apart when they share the accent.
            cv.fill_rect(Rect::new(x, r.y, (w - 1.0).max(1.0), r.h), cfg.color(cat, t));
            x += w;
        }
    }
    cv.unclip();
}

fn dial_size(env: &Env) -> f32 {
    (env.bar - 10.0).max(22.0)
}

impl Timeline {
    /// The room the total takes after the graphic, when it is shown.
    fn total_width(&self, o: &TimelineCfg, env: &Env) -> f32 {
        if o.show_total { env.measure(&fmt_duration(self.day.total()), Font::Text, 13.0, 600) + 8.0 } else { 0.0 }
    }
}

fn now_minute(env: &Env) -> u32 {
    env.now.hour() * 60 + env.now.minute()
}

impl Widget for Timeline {
    fn kind(&self) -> Kind {
        Kind::Timeline
    }

    fn attach(&mut self, env: &Env) {
        self.handle = Some(activity::acquire());
        self.day = pull_day(env);
        self.pomo = focus::today_sessions(env.now.date_naive());
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let o = env.cfg.opt::<TimelineCfg>(Kind::Timeline.id());
        let graphic = if o.style == TimelineStyle::Ring { dial_size(env) } else { o.length() };
        graphic + 20.0 + self.total_width(&o, env)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let o = env.cfg.opt::<TimelineCfg>(Kind::Timeline.id());
        let now = now_minute(env);
        let marker = o.now_marker.then_some(now);
        let pomo: &[Session] = if o.focus_bands { &self.pomo } else { &[] };
        let (from, to) = span(&o, &self.day.runs, now);
        let look = StripLook { cfg: &o, from, to };
        let (x, len, h) = (r.x + 10.0, o.length(), o.thickness());
        let strip = Rect::new(x, r.cy() - h / 2.0, len, h);
        let end = match o.style {
            TimelineStyle::Strip => {
                draw_strip(cv, strip, &self.day, pomo, &look, marker, env);
                strip.right()
            }
            TimelineStyle::Hours => {
                let tall = (env.bar - 18.0).max(14.0);
                draw_hours(cv, Rect::new(x, r.cy() - tall / 2.0, len, tall), &self.day, pomo, &look, marker, env);
                x + len
            }
            TimelineStyle::Ring => {
                let d = dial_size(env);
                draw_dial(cv, (x + d / 2.0, r.cy()), d, &self.day, pomo, &look, marker, env);
                x + d
            }
            TimelineStyle::Breakdown => {
                draw_breakdown(cv, strip, &self.day, &o, env);
                strip.right()
            }
        };
        if o.show_total {
            let text = fmt_duration(self.day.total());
            cv.text(&text, Rect::new(end + 8.0, r.y, r.right() - end - 8.0, r.h), 13.0, 600, env.t.text, Align::Leading);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn == Btn::Left {
            panel::open(Kind::Timeline, Box::new(TimelinePanel::new(env)));
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, env: &Env) -> Option<String> {
        let map = env.cfg.opt::<TimelineCfg>(Kind::Timeline.id()).categories;
        let m = cat_minutes(&self.day, &map);
        let mut parts: Vec<String> = Cat::ALL.iter().filter(|c| m[**c as usize] > 0).map(|c| format!("{} {}", c.name(), fmt_duration(m[*c as usize]))).collect();
        if !self.pomo.is_empty() {
            parts.push(format!("Focus {} ({}×)", fmt_duration(pomo_minutes(&self.pomo)), self.pomo.len()));
        }
        Some(if parts.is_empty() { "Day timeline: nothing recorded yet".into() } else { parts.join(", ") })
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        let refresh = match n {
            Note::Tick => {
                activity::sample(env.now);
                true
            }
            Note::Setting => true,
            Note::Event(Event::Data { kind: Kind::Timeline, .. }) => true,
            _ => false,
        };
        if !refresh {
            return false;
        }
        self.day = pull_day(env);
        self.pomo = focus::today_sessions(env.now.date_naive());
        true
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        Some(ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), false))
    }
}

impl Drop for Timeline {
    fn drop(&mut self) {
        self.handle = None;
    }
}

struct TimelinePanel {
    day: DayData,
    pomo: Vec<Session>,
    map: BTreeMap<String, String>,
    hover: Option<usize>,
    nav: DayNav,
}

const APP_ROW: f32 = 30.0;
const TL_TOP: f32 = 46.0;

impl TimelinePanel {
    fn new(env: &Env) -> Self {
        let mut p = TimelinePanel {
            day: DayData::default(),
            pomo: Vec::new(),
            map: env.cfg.opt::<TimelineCfg>(Kind::Timeline.id()).categories,
            hover: None,
            nav: DayNav::default(),
        };
        p.load(env);
        p
    }

    /// Reads the day on show. Focus sessions are only stored for today.
    fn load(&mut self, env: &Env) {
        let shown = self.nav.shown(env.now.date_naive());
        self.day = activity::day(shown);
        self.pomo = focus::today_sessions(shown);
    }

    fn go(&mut self, forward: bool, env: &Env) -> Reply {
        let moved = self.nav.step(forward, env.now.date_naive());
        if moved {
            self.hover = None;
            self.load(env);
        }
        Reply::redraw(moved)
    }

    fn apps(&self) -> Vec<(String, u32)> {
        self.day.top(6)
    }

    fn apps_y(&self, r: Rect) -> f32 {
        r.y + TL_TOP + 22.0 + 4.0 + 14.0 + 10.0 + 3.0 * 22.0 + 10.0 + 22.0
    }

    fn row_rect(&self, r: Rect, i: usize) -> Rect {
        Rect::new(r.x + ui::PAD - 4.0, self.apps_y(r) + i as f32 * APP_ROW, r.w - 2.0 * ui::PAD + 8.0, APP_ROW)
    }

    fn hit(&self, at: Pt, r: Rect) -> Option<usize> {
        (0..self.apps().len()).find(|i| self.row_rect(r, *i).contains(at))
    }
}

impl Panel for TimelinePanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (W, TL_TOP + 22.0 + 4.0 + 14.0 + 10.0 + 66.0 + 10.0 + 22.0 + self.apps().len().max(1) as f32 * APP_ROW + 14.0)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        ui::title(cv, Rect::new(x, r.y + 12.0, w, 24.0), "Day timeline", env);
        self.nav.draw(cv, r, env);
        let is_today = self.nav.shown(env.now.date_naive()) == env.now.date_naive();
        let strip = Rect::new(x, r.y + TL_TOP, w, 22.0);
        let cfg = TimelineCfg { categories: self.map.clone(), ..Default::default() };
        draw_strip(cv, strip, &self.day, &self.pomo, &StripLook { cfg: &cfg, from: 0, to: 1440 }, is_today.then(|| now_minute(env)), env);
        for h in [0u32, 6, 12, 18, 24] {
            let lx = x + w * h as f32 / 24.0;
            let (rect, align) = match h {
                0 => (Rect::new(lx, strip.bottom() + 4.0, 40.0, 14.0), Align::Leading),
                24 => (Rect::new(lx - 40.0, strip.bottom() + 4.0, 40.0, 14.0), Align::Trailing),
                _ => (Rect::new(lx - 20.0, strip.bottom() + 4.0, 40.0, 14.0), Align::Center),
            };
            cv.text(&format!("{h:02}"), rect, 10.5, 500, t.text3, align);
        }
        let mins = cat_minutes(&self.day, &self.map);
        let ly = strip.bottom() + 4.0 + 14.0 + 10.0;
        for (i, c) in Cat::ALL.iter().enumerate() {
            let (col, row) = (i % 2, i / 2);
            let (cx, cy) = (x + col as f32 * (w / 2.0), ly + row as f32 * 22.0);
            cv.fill_circle(cx + 5.0, cy + 11.0, 4.0, c.color(t));
            cv.text(c.name(), Rect::new(cx + 16.0, cy, 56.0, 22.0), ui::SMALL + 0.5, 500, t.text, Align::Leading);
            cv.text(&fmt_duration(mins[*c as usize]), Rect::new(cx + 66.0, cy, w / 2.0 - 70.0, 22.0), ui::SMALL, 400, t.text2, Align::Leading);
        }
        if !self.pomo.is_empty() {
            let (cx, cy) = (x + w / 2.0, ly + 2.0 * 22.0);
            cv.fill_rrect(Rect::new(cx + 1.0, cy + 8.5, 8.0, 5.0), 2.0, t.accent_strong);
            cv.text("Focus", Rect::new(cx + 16.0, cy, 56.0, 22.0), ui::SMALL + 0.5, 500, t.text, Align::Leading);
            let pm = fmt_duration(pomo_minutes(&self.pomo));
            cv.text(&format!("{pm} ({}×)", self.pomo.len()), Rect::new(cx + 66.0, cy, w / 2.0 - 70.0, 22.0), ui::SMALL, 400, t.text2, Align::Leading);
        }
        let ay = self.apps_y(r);
        ui::divider(cv, x, ay - 22.0 - 2.0, w, env);
        let heading = if is_today { "Apps today (click to change category)" } else { "Apps that day (click to change category)" };
        ui::caption(cv, Rect::new(x, ay - 22.0, w, 20.0), heading, env);
        let apps = self.apps();
        if apps.is_empty() {
            let empty = if is_today { "Nothing recorded yet." } else { "Nothing recorded that day." };
            ui::caption(cv, Rect::new(x, ay, w, APP_ROW), empty, env);
        }
        for (i, (app, m)) in apps.iter().enumerate() {
            let row = self.row_rect(r, i);
            ui::hover_fill(cv, row, self.hover == Some(i), env);
            let cat = category_of(app, &self.map);
            cv.fill_circle(row.x + 14.0, row.cy(), 4.0, cat.color(t));
            cv.text(&app_label(app), Rect::new(row.x + 26.0, row.y, 130.0, row.h), ui::BODY, 400, t.text, Align::Leading);
            cv.text(cat.name(), Rect::new(row.x + 158.0, row.y, 56.0, row.h), ui::SMALL, 500, t.text2, Align::Leading);
            cv.text(&fmt_duration(*m), Rect::new(row.right() - 76.0, row.y, 70.0, row.h), ui::SMALL, 400, t.text3, Align::Trailing);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        if let Some(forward) = DayNav::hit(at, r) {
            return self.go(forward, env);
        }
        let Some(i) = self.hit(at, r) else { return Reply::None };
        let Some((app, _)) = self.apps().into_iter().nth(i) else { return Reply::None };
        let next = category_of(&app, &self.map).next();
        self.map.insert(app, next.name().to_string());
        let map = self.map.clone();
        crate::app::update_config(move |c| {
            let mut o: TimelineCfg = c.opt(Kind::Timeline.id());
            o.categories = map;
            c.set_opt(Kind::Timeline.id(), &o);
        });
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(p, r));
        let changed = h != self.hover;
        self.hover = h;
        let arrow = self.nav.set_hover(at, r);
        Reply::redraw(changed || arrow)
    }

    fn key(&mut self, vk: u16, _mods: Mods, env: &Env) -> Reply {
        arrow_key(vk).map_or(Reply::None, |forward| self.go(forward, env))
    }

    fn notify(&mut self, n: &Note, env: &Env) -> Reply {
        if !matches!(n, Note::Tick | Note::Event(Event::Data { kind: Kind::Timeline, .. })) {
            return Reply::None;
        }
        self.load(env);
        Reply::Redraw
    }

    fn tick_ms(&self, env: &Env) -> Option<u32> {
        Some(ms_to_boundary(env.now.second(), env.now.timestamp_subsec_millis(), false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: u16, n: u16, app: &str) -> Run {
        Run { s, n, app: app.into() }
    }

    #[test]
    fn default_and_user_categories() {
        let mut map = BTreeMap::new();
        assert_eq!(category_of("code", &map), Cat::Work);
        assert_eq!(category_of("chrome", &map), Cat::Web);
        assert_eq!(category_of("steam", &map), Cat::Play);
        assert_eq!(category_of("discord", &map), Cat::Social);
        assert_eq!(category_of("mystery", &map), Cat::Other);
        map.insert("chrome".into(), "work".into());
        map.insert("mystery".into(), "nonsense".into());
        assert_eq!(category_of("chrome", &map), Cat::Work);
        assert_eq!(category_of("mystery", &map), Cat::Other);
        assert_eq!(Cat::Other.next(), Cat::Work);
    }

    #[test]
    fn segments_merge_same_category() {
        let map = BTreeMap::new();
        let runs = [run(60, 10, "code"), run(70, 5, "cmd"), run(75, 5, "chrome"), run(90, 5, "chrome")];
        let segs = segments(&runs, &map);
        assert_eq!(segs, vec![Seg { s: 60, e: 75, cat: Cat::Work }, Seg { s: 75, e: 80, cat: Cat::Web }, Seg { s: 90, e: 95, cat: Cat::Web }]);
    }

    #[test]
    fn category_totals() {
        let mut d = DayData::default();
        d.credit(1, "code");
        d.credit(2, "code");
        d.credit(3, "chrome");
        let m = cat_minutes(&d, &BTreeMap::new());
        assert_eq!((m[Cat::Work as usize], m[Cat::Web as usize]), (2, 1));
    }

    #[test]
    fn day_browsing_stays_inside_the_saved_month() {
        let today: NaiveDate = "2026-12-03".parse().unwrap();
        let mut nav = DayNav::default();
        assert!(!nav.step(true, today), "nothing after today");
        assert!(nav.step(false, today));
        assert_eq!(day_label(nav.shown(today), today), "Yesterday");
        assert_eq!((0..60).filter(|_| nav.step(false, today)).count(), 28);
        assert_eq!(nav.shown(today), activity::first_kept(today));
        assert_eq!(day_label(nav.shown(today), today), "Wed 4 Nov");
        // A day later the picked day has expired, so the oldest saved one shows instead.
        let tomorrow = today + Duration::days(1);
        assert_eq!(nav.shown(tomorrow), activity::first_kept(tomorrow));
        while nav.step(true, today) {}
        assert!(nav.picked.is_none(), "back at today it follows the date again");
    }

    #[test]
    fn durations_and_labels() {
        assert_eq!(fmt_duration(0), "0 m");
        assert_eq!(fmt_duration(59), "59 m");
        assert_eq!(fmt_duration(192), "3 h 12 m");
        assert_eq!(app_label("code"), "Code");
        assert_eq!(pomo_minutes(&[Session { start: 540, end: 565 }, Session { start: 600, end: 625 }]), 50);
    }
}
