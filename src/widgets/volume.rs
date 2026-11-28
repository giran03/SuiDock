//! Volume: icon by level, small level bar, wheel to adjust, click to mute.
use serde::{Deserialize, Serialize};

use super::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::app;
use crate::events::Event;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::audio::Audio;

const BAR_W: f32 = 26.0;
const NOTCH: f32 = 0.02;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub show_percent: bool,
    pub wheel_step: u32,
    pub middle_mute: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self { show_percent: false, wheel_step: 4, middle_mute: true }
    }
}

pub struct Volume {
    audio: Option<Audio>,
    opts: Opts,
    level: f32,
    muted: bool,
}

impl Volume {
    pub fn new() -> Self {
        Volume { audio: None, opts: Opts::default(), level: 0.0, muted: false }
    }

    fn sync(&mut self) {
        if let Some((l, m)) = self.audio.as_ref().and_then(|a| a.state()) {
            self.level = l;
            self.muted = m;
        }
    }

    fn save_opts(&self) {
        let o = self.opts.clone();
        app::update_config(move |c| c.set_opt(Kind::Volume.id(), &o));
    }
}

pub fn icon_for(level: f32, muted: bool) -> &'static str {
    if muted || level <= 0.0 {
        "volume_off"
    } else if level < 0.2 {
        "volume_mute"
    } else if level < 0.6 {
        "volume_down"
    } else {
        "volume_up"
    }
}

/// Level after `delta` wheel notches, clamped to 0..1 and snapped to whole percent.
pub fn step(level: f32, delta: f32) -> f32 {
    (((level + delta * NOTCH).clamp(0.0, 1.0)) * 100.0).round() / 100.0
}

/// Level after `delta` wheel notches with a custom percentage step (1..=20).
pub fn step_by(level: f32, delta: f32, pct_step: u32) -> f32 {
    let notch = (pct_step.clamp(1, 20) as f32) / 100.0;
    (((level + delta * notch).clamp(0.0, 1.0)) * 100.0).round() / 100.0
}

impl Widget for Volume {
    fn kind(&self) -> Kind {
        Kind::Volume
    }

    fn attach(&mut self, env: &Env) {
        self.opts = env.cfg.opt::<Opts>(Kind::Volume.id());
        if self.audio.is_none() {
            self.audio = Audio::new();
        }
        self.sync();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        let base = icon_cell(env) + BAR_W + 2.0;
        if self.opts.show_percent {
            base + 4.0 + env.measure("100%", crate::render::text::Font::Text, 12.0, 600) + 4.0
        } else {
            base
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let cell = icon_cell(env);
        let shown = if self.muted { 0.0 } else { self.level };
        let ic = if self.muted { t.text2 } else { t.text };
        cv.icon(icon_for(self.level, self.muted), r.x + cell / 2.0 + 1.0, r.cy(), env.icon, ic, false);
        let bar = Rect::new(r.x + cell, r.cy() - 2.0, BAR_W, 4.0);
        cv.fill_rrect(bar, 2.0, t.surface3);
        if shown > 0.0 {
            cv.fill_rrect(Rect { w: (bar.w * shown).max(4.0), ..bar }, 2.0, t.accent);
        }
        if self.opts.show_percent {
            let pct = format!("{}%", (self.level * 100.0).round() as u32);
            let tx = bar.right() + 6.0;
            cv.text(&pct, Rect::new(tx, r.y, (r.right() - tx - 2.0).max(0.0), r.h), 12.0, 600, ic, Align::Leading);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        match btn {
            Btn::Left => {
                self.muted = !self.muted;
                if let Some(a) = &self.audio {
                    a.set_muted(self.muted);
                }
                true
            }
            Btn::Middle if self.opts.middle_mute => {
                self.muted = !self.muted;
                if let Some(a) = &self.audio {
                    a.set_muted(self.muted);
                }
                true
            }
            _ => false,
        }
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> bool {
        let Some(a) = &self.audio else { return false };
        let next = step_by(self.level, delta, self.opts.wheel_step);
        if self.muted && delta > 0.0 {
            self.muted = false;
            a.set_muted(false);
        }
        self.level = next;
        a.set_level(next);
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let name = self.audio.as_ref().map(|a| a.name.as_str()).filter(|n| !n.is_empty()).unwrap_or("Speakers");
        if self.muted {
            Some(format!("{name} · muted"))
        } else {
            Some(format!("{name} · {}%", (self.level * 100.0).round() as u32))
        }
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Event(Event::Volume { level, muted }) => {
                let changed = (self.level - level).abs() > f32::EPSILON || self.muted != *muted;
                self.level = *level;
                self.muted = *muted;
                changed
            }
            Note::Event(Event::AudioDeviceChanged) => {
                if let Some(a) = &mut self.audio {
                    a.rebind();
                }
                self.sync();
                true
            }
            Note::Display | Note::Setting => {
                let before = self.opts.clone();
                self.opts = env.cfg.opt::<Opts>(Kind::Volume.id());
                before != self.opts
            }
            _ => false,
        }
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        vec![
            MenuItem::new(0, "Show percentage", self.opts.show_percent),
            MenuItem::new(1, "Middle-click mutes", self.opts.middle_mute),
            MenuItem::separator(),
            MenuItem::new(10, "Wheel step: 1%", self.opts.wheel_step == 1),
            MenuItem::new(11, "Wheel step: 2%", self.opts.wheel_step == 2),
            MenuItem::new(12, "Wheel step: 4%", self.opts.wheel_step == 4),
            MenuItem::new(13, "Wheel step: 5%", self.opts.wheel_step == 5),
            MenuItem::new(14, "Wheel step: 10%", self.opts.wheel_step == 10),
        ]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        match id {
            0 => self.opts.show_percent = !self.opts.show_percent,
            1 => self.opts.middle_mute = !self.opts.middle_mute,
            10 => self.opts.wheel_step = 1,
            11 => self.opts.wheel_step = 2,
            12 => self.opts.wheel_step = 4,
            13 => self.opts.wheel_step = 5,
            14 => self.opts.wheel_step = 10,
            _ => return false,
        }
        self.save_opts();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons() {
        assert_eq!(icon_for(0.5, true), "volume_off");
        assert_eq!(icon_for(0.0, false), "volume_off");
        assert_eq!(icon_for(0.1, false), "volume_mute");
        assert_eq!(icon_for(0.4, false), "volume_down");
        assert_eq!(icon_for(0.8, false), "volume_up");
    }

    #[test]
    fn wheel_step() {
        assert_eq!(step(0.5, 1.0), 0.52);
        assert_eq!(step(0.5, -2.0), 0.46);
        assert_eq!(step(0.99, 1.0), 1.0);
        assert_eq!(step(0.01, -1.0), 0.0);
        assert_eq!(step_by(0.5, 1.0, 4), 0.54);
        assert_eq!(step_by(0.5, -1.0, 10), 0.4);
    }

    #[test]
    fn opts_default_and_serde() {
        let o: Opts = serde_json::from_str("{}").unwrap();
        assert_eq!(o, Opts::default());
        assert!(!o.show_percent);
        assert_eq!(o.wheel_step, 4);
        assert!(o.middle_mute);

        let custom = Opts { show_percent: true, wheel_step: 10, middle_mute: false };
        let json = serde_json::to_string(&custom).unwrap();
        let back: Opts = serde_json::from_str(&json).unwrap();
        assert_eq!(custom, back);
    }
}
