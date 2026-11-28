//! Battery in five styles. Data is pushed by Windows (see sensors/power.rs); no timers.
use super::{Btn, Env, Kind, Mods, Note, Widget};
use crate::config::BatteryStyle;
use crate::render::text::Align;
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::power::{self, Level, Notifications, Power};
use crate::theme::{Tokens, C};
use crate::{app, sys};

const PAD: f32 = 8.0;
const CORE_CELLS: usize = 12;
const DOT: f32 = 2.6;

pub struct Battery {
    p: Power,
    _reg: Option<Notifications>,
}

impl Battery {
    pub fn new() -> Self {
        Battery { p: power::read(), _reg: None }
    }
}

fn color(t: &Tokens, p: &Power) -> C {
    match power::level(p.percent, p.charging) {
        Level::Ok => t.ok,
        Level::Warn => t.warn,
        Level::Danger => t.danger,
        Level::Normal => t.text,
    }
}

/// 5x7 dot-matrix digits, one row per byte, bit 4 = leftmost column.
const GLYPHS: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
];

pub fn glyph(digit: u8) -> [u8; 7] {
    GLYPHS[(digit % 10) as usize]
}

pub fn digits(percent: u8) -> Vec<u8> {
    percent.min(100).to_string().bytes().map(|b| b - b'0').collect()
}

/// Lit cells of the segmented indicator: any charge lights at least one.
pub fn lit_cells(percent: u8, cells: usize) -> usize {
    let n = (percent.min(100) as usize * cells).div_ceil(100);
    n.min(cells)
}

fn dots_width(percent: u8) -> f32 {
    let n = digits(percent).len() as f32;
    n * 5.0 * DOT + (n - 1.0) * DOT * 1.5 + DOT
}

impl Widget for Battery {
    fn kind(&self) -> Kind {
        Kind::Battery
    }

    fn attach(&mut self, env: &Env) {
        self._reg = Some(Notifications::register(env.hwnd));
        self.p = power::read();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        if !self.p.has_battery {
            return 0.0;
        }
        match env.cfg.battery_style {
            BatteryStyle::Battery => PAD * 2.0 + 28.0 + 3.0 + 6.0 + 30.0,
            BatteryStyle::Ring => PAD * 2.0 + 28.0,
            BatteryStyle::Core => PAD * 2.0 + CORE_CELLS as f32 * 4.5,
            BatteryStyle::Dots => PAD * 2.0 + dots_width(self.p.percent),
            BatteryStyle::Gauge => PAD * 2.0 + 32.0,
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        if !self.p.has_battery {
            return;
        }
        let t = env.t;
        let c = color(t, &self.p);
        let pct = self.p.percent as f32 / 100.0;
        let label = format!("{}%", self.p.percent);
        match env.cfg.battery_style {
            BatteryStyle::Battery => {
                let body = Rect::new(r.x + PAD, r.cy() - 7.0, 28.0, 14.0);
                cv.stroke_rrect(body.inset(0.75, 0.75), 4.0, t.text3, 1.5);
                cv.fill_rrect(Rect::new(body.right() + 1.0, r.cy() - 3.0, 2.5, 6.0), 1.2, t.text3);
                let inner = body.inset(2.5, 2.5);
                cv.fill_rrect(Rect { w: (inner.w * pct).max(2.0), ..inner }, 2.0, c);
                if self.p.charging {
                    cv.icon("bolt", body.cx(), body.cy(), 12.0, t.on_accent, true);
                }
                let tr = Rect::new(body.right() + 9.0, r.y, 30.0, r.h);
                cv.text(&label, tr, 12.0, 600, if self.p.charging { c } else { t.text }, Align::Leading);
            }
            BatteryStyle::Ring => {
                let rad = 11.5;
                cv.stroke_circle(r.cx(), r.cy(), rad, t.surface3, 2.5);
                cv.arc(r.cx(), r.cy(), rad, 0.0, pct, c, 2.5);
                let tr = Rect::new(r.cx() - 14.0, r.cy() - 8.0, 28.0, 16.0);
                cv.text(&self.p.percent.to_string(), tr, 10.0, 700, t.text, Align::Center);
                if self.p.charging {
                    cv.icon("bolt", r.cx() + rad - 1.0, r.cy() - rad + 1.0, 9.0, c, true);
                }
            }
            BatteryStyle::Core => {
                let lit = lit_cells(self.p.percent, CORE_CELLS);
                let x0 = r.x + PAD;
                for i in 0..CORE_CELLS {
                    let cell = Rect::new(x0 + i as f32 * 4.5, r.cy() - 7.0, 3.0, 14.0);
                    cv.fill_rrect(cell, 1.2, if i < lit { c } else { t.surface3 });
                }
            }
            BatteryStyle::Dots => {
                let ds = digits(self.p.percent);
                let mut x = r.x + PAD + DOT;
                let y0 = r.cy() - 3.0 * DOT;
                for d in ds {
                    let g = glyph(d);
                    for (row, bits) in g.iter().enumerate() {
                        for col in 0..5 {
                            let on = bits >> (4 - col) & 1 == 1;
                            let col_c = if on { c } else { t.surface3 };
                            cv.fill_circle(x + col as f32 * DOT, y0 + row as f32 * DOT, if on { 1.05 } else { 0.7 }, col_c);
                        }
                    }
                    x += 5.0 * DOT + DOT * 1.5 - DOT;
                }
            }
            BatteryStyle::Gauge => {
                let rad = 13.0;
                let (cx, cy) = (r.cx(), r.cy() + 6.0);
                cv.arc(cx, cy, rad, -0.25, 0.5, t.surface3, 3.0);
                cv.arc(cx, cy, rad, -0.25, 0.5 * pct, c, 3.0);
                let a = (-0.25 + 0.5 * pct) * std::f32::consts::TAU;
                let tip = Pt { x: cx + (rad - 3.0) * a.sin(), y: cy - (rad - 3.0) * a.cos() };
                cv.line(Pt { x: cx, y: cy }, tip, t.text, 1.6);
                cv.fill_circle(cx, cy, 2.0, t.text);
                cv.text("E", Rect::new(cx - rad - 4.0, cy + 1.0, 8.0, 9.0), 8.0, 600, t.text3, Align::Center);
                cv.text("F", Rect::new(cx + rad - 4.0, cy + 1.0, 8.0, 9.0), 8.0, 600, t.text3, Align::Center);
            }
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left {
            app::defer(|| sys::open("ms-settings:batterysaver"));
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        self.p.has_battery.then(|| power::describe(&self.p))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        if !matches!(n, Note::Power) {
            return false;
        }
        let next = power::read();
        let changed = next != self.p;
        self.p = next;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        let t = &crate::theme::DARK;
        let mk = |percent, charging| Power { has_battery: true, percent, charging, ..Power::default() };
        assert_eq!(color(t, &mk(15, true)), t.ok);
        assert_eq!(color(t, &mk(15, false)), t.warn);
        assert_eq!(color(t, &mk(9, false)), t.danger);
        assert_eq!(color(t, &mk(60, false)), t.text);
    }

    #[test]
    fn cells() {
        assert_eq!(lit_cells(0, 12), 0);
        assert_eq!(lit_cells(1, 12), 1);
        assert_eq!(lit_cells(50, 12), 6);
        assert_eq!(lit_cells(100, 12), 12);
    }

    #[test]
    fn dot_glyphs() {
        assert_eq!(digits(82), vec![8, 2]);
        assert_eq!(digits(100), vec![1, 0, 0]);
        assert_eq!(glyph(1)[0], 0b00100);
        for d in 0..10 {
            assert!(glyph(d).iter().all(|row| row < &32));
        }
    }
}
