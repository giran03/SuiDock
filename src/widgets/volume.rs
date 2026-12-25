//! Volume: icon by level, small level bar, wheel to adjust, click to mute.
use serde::{Deserialize, Serialize};

use super::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::app;
use crate::events::Event;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::dock::panel;
use crate::sensors::audio::Audio;
use crate::sensors::mixer::Flow;
use crate::widgets::mixer::MixerPanel;

const BAR_W: f32 = 26.0;
const BAR_V_W: f32 = 4.0;
const SIDE_PAD: f32 = 10.0;
const ICON_BAR_GAP: f32 = 7.0;

/// What a left click on the speaker does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VolumeClick {
    #[default]
    Mute,
    /// Opens the volume mixer.
    Mixer,
}

impl VolumeClick {
    pub const ALL: [VolumeClick; 2] = [VolumeClick::Mute, VolumeClick::Mixer];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub show_percent: bool,
    pub wheel_step: u32,
    pub middle_mute: bool,
    pub show_bar: bool,
    pub vertical_bar: bool,
    #[serde(default)]
    pub ring: bool,
    pub click: VolumeClick,
}

impl Default for Opts {
    fn default() -> Self {
        Self { show_percent: false, wheel_step: 4, middle_mute: true, show_bar: true, vertical_bar: false, ring: false, click: VolumeClick::Mute }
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

    fn open_mixer(&self) {
        panel::open(Kind::Volume, Box::new(MixerPanel::open(Flow::Output, self.opts.wheel_step, false)));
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

/// Level after `delta` wheel notches of `pct_step` percent (1..=20), clamped to 0..1 and
/// snapped to whole percent.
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
        if !self.opts.show_bar && !self.opts.show_percent {
            return icon_cell(env);
        }
        let bar_area = if self.opts.show_bar && !self.opts.ring {
            ICON_BAR_GAP + if self.opts.vertical_bar { BAR_V_W } else { BAR_W }
        } else {
            0.0
        };
        let base = if self.opts.show_bar && self.opts.ring && !self.opts.show_percent {
            return icon_cell(env);
        } else if self.opts.show_bar && self.opts.ring {
            icon_cell(env)
        } else {
            SIDE_PAD + env.icon + bar_area + SIDE_PAD
        };
        if self.opts.show_percent {
            let gap = if self.opts.show_bar && self.opts.ring { 10.0 } else { 6.0 };
            base + gap + env.measure("100%", crate::render::text::Font::Text, 12.0, 600)
        } else {
            base
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let shown = if self.muted { 0.0 } else { self.level };
        let (ic, ink) = if self.muted { (t.icon2(), t.text2) } else { (t.icon(), t.text) };
        if !self.opts.show_bar && !self.opts.show_percent {
            cv.icon(icon_for(self.level, self.muted), r.cx(), r.cy(), env.icon, ic, false);
            return;
        }
        if self.opts.show_bar && self.opts.ring {
            let cell = icon_cell(env);
            let cx = if self.opts.show_percent { r.x + cell * 0.5 } else { r.cx() };
            let rad = ((env.icon * 0.65).min(r.h * 0.5 - 3.0)).max(9.0);
            cv.stroke_circle(cx, r.cy(), rad, t.surface3, 2.2);
            if shown > 0.0 {
                cv.arc(cx, r.cy(), rad, 0.0, shown, t.accent, 2.2);
            }
            cv.icon(icon_for(self.level, self.muted), cx, r.cy(), env.icon * 0.85, ic, false);
            if self.opts.show_percent {
                let pct = format!("{}%", (self.level * 100.0).round() as u32);
                let tx = r.x + cell + 4.0;
                cv.text(&pct, Rect::new(tx, r.y, (r.right() - tx - 4.0).max(0.0), r.h), 12.0, 600, ink, Align::Leading);
            }
            return;
        }
        cv.icon(icon_for(self.level, self.muted), r.x + SIDE_PAD + env.icon * 0.5, r.cy(), env.icon, ic, false);
        let mut text_x = r.x + SIDE_PAD + env.icon + 6.0;
        if self.opts.show_bar {
            let bar_x = r.x + SIDE_PAD + env.icon + ICON_BAR_GAP;
            let bar = if self.opts.vertical_bar {
                let bh = (env.icon + 2.0).min(r.h - 14.0).max(14.0);
                let b = Rect::new(bar_x, r.cy() - bh * 0.5, BAR_V_W, bh);
                cv.fill_rrect(b, 2.0, t.surface3);
                if shown > 0.0 {
                    let fh = (b.h * shown).max(4.0);
                    cv.fill_rrect(Rect::new(b.x, b.bottom() - fh, b.w, fh), 2.0, t.accent);
                }
                b
            } else {
                let b = Rect::new(bar_x, r.cy() - 2.0, BAR_W, 4.0);
                cv.fill_rrect(b, 2.0, t.surface3);
                if shown > 0.0 {
                    cv.fill_rrect(Rect { w: (b.w * shown).max(4.0), ..b }, 2.0, t.accent);
                }
                b
            };
            text_x = bar.right() + 6.0;
        }
        if self.opts.show_percent {
            let pct = format!("{}%", (self.level * 100.0).round() as u32);
            cv.text(&pct, Rect::new(text_x, r.y, (r.right() - text_x - SIDE_PAD * 0.5).max(0.0), r.h), 12.0, 600, ink, Align::Leading);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        match btn {
            Btn::Left if self.opts.click == VolumeClick::Mixer => {
                self.open_mixer();
                return false;
            }
            Btn::Left => {}
            Btn::Middle if self.opts.middle_mute => {}
            _ => return false,
        }
        self.muted = !self.muted;
        if let Some(a) = &self.audio {
            a.set_muted(self.muted);
        }
        true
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
            MenuItem::new(1, "Volume mixer", false),
            MenuItem::separator(),
            MenuItem::new(0, "Show percentage", self.opts.show_percent),
            MenuItem::new(3, "Show level bar", self.opts.show_bar),
        ]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        match id {
            0 => self.opts.show_percent = !self.opts.show_percent,
            3 => self.opts.show_bar = !self.opts.show_bar,
            1 => {
                self.open_mixer();
                return false;
            }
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
        assert_eq!(step_by(0.5, 1.0, 2), 0.52);
        assert_eq!(step_by(0.5, -2.0, 2), 0.46);
        assert_eq!(step_by(0.99, 1.0, 2), 1.0);
        assert_eq!(step_by(0.01, -1.0, 2), 0.0);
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
        assert!(o.show_bar);
        assert_eq!(o.click, VolumeClick::Mute);
        let old: Opts = serde_json::from_str(r#"{"wheel_step":10,"middle_mute":false}"#).unwrap();
        assert_eq!(old.click, VolumeClick::Mute);

        let custom = Opts { show_percent: true, wheel_step: 10, middle_mute: false, show_bar: false, vertical_bar: true, ..Opts::default() };
        let json = serde_json::to_string(&custom).unwrap();
        let back: Opts = serde_json::from_str(&json).unwrap();
        assert_eq!(custom, back);
    }
}
