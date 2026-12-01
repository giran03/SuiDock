//! Virtual desktop indicator and switcher (P2).

use serde::{Deserialize, Serialize};

use super::{ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};
use crate::app;
use crate::dock::panel::{self, Panel, Reply};
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::shell::vdesktop::{self, DesktopInfo};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VDesktopStyle {
    #[default]
    Dots,
    Numbers,
    Names,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub style: VDesktopStyle,
    pub wheel_switch: bool,
    #[serde(default = "default_true")]
    pub active_capsule: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            style: VDesktopStyle::Dots,
            wheel_switch: true,
            active_capsule: true,
        }
    }
}

pub fn create(_kind: Kind) -> Box<dyn Widget> {
    Box::new(VirtualDesktops { info: DesktopInfo::default() })
}

pub struct VirtualDesktops {
    info: DesktopInfo,
}

impl VirtualDesktops {
    fn label(&self) -> String {
        format!("{}/{}", self.info.current + 1, self.info.count.max(1))
    }
}

impl Widget for VirtualDesktops {
    fn kind(&self) -> Kind {
        Kind::VirtualDesktops
    }

    fn attach(&mut self, _env: &Env) {
        self.info = vdesktop::query();
    }

    fn width(&self, env: &Env, max: f32) -> f32 {
        let o: Opts = env.cfg.opt(Kind::VirtualDesktops.id());
        match o.style {
            VDesktopStyle::Dots => {
                let n = self.info.count.max(1).min(12);
                16.0 + n as f32 * 12.0 + if o.active_capsule { 8.0 } else { 0.0 }
            }
            VDesktopStyle::Numbers => 10.0 + env.icon + 5.0 + env.measure(&self.label(), Font::Text, 12.5, 600) + 10.0,
            VDesktopStyle::Names => {
                let name = self.info.names.get(self.info.current).map(String::as_str).unwrap_or("Desktop 1");
                (10.0 + env.icon + 5.0 + env.measure(name, Font::Text, 12.5, 600) + 10.0).min(max.max(60.0))
            }
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let o: Opts = env.cfg.opt(Kind::VirtualDesktops.id());
        match o.style {
            VDesktopStyle::Dots => {
                let n = self.info.count.max(1).min(12);
                if o.active_capsule {
                    let gap = 6.0;
                    let total_w = (n.saturating_sub(1) as f32) * 6.0 + 14.0 + (n.saturating_sub(1) as f32) * gap;
                    let mut x = r.cx() - total_w * 0.5;
                    for i in 0..n {
                        let active = i == self.info.current;
                        let w = if active { 14.0 } else { 6.0 };
                        let color = if active { env.t.accent } else { env.t.text3 };
                        cv.fill_rrect(Rect::new(x, r.cy() - 3.0, w, 6.0), 3.0, color);
                        x += w + gap;
                    }
                } else {
                    let span = (n as f32 - 1.0) * 12.0;
                    let start_x = r.cx() - span / 2.0;
                    for i in 0..n {
                        let active = i == self.info.current;
                        let radius = if active { 4.0 } else { 3.0 };
                        let color = if active { env.t.accent } else { env.t.text3 };
                        cv.fill_circle(start_x + i as f32 * 12.0, r.cy(), radius, color);
                    }
                }
            }
            VDesktopStyle::Numbers => {
                cv.icon("desktop_windows", r.x + 10.0 + env.icon / 2.0, r.cy(), env.icon, env.t.text, false);
                let x = r.x + 10.0 + env.icon + 5.0;
                cv.text(&self.label(), Rect::new(x, r.y, r.right() - x, r.h), 12.5, 600, env.t.text, Align::Leading);
            }
            VDesktopStyle::Names => {
                cv.icon("desktop_windows", r.x + 10.0 + env.icon / 2.0, r.cy(), env.icon, env.t.text, false);
                let x = r.x + 10.0 + env.icon + 5.0;
                let name = self.info.names.get(self.info.current).map(String::as_str).unwrap_or("Desktop 1");
                cv.text(name, Rect::new(x, r.y, (r.right() - x - 6.0).max(10.0), r.h), 12.5, 600, env.t.text, Align::Leading);
            }
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if btn == Btn::Left {
            self.info = vdesktop::query();
            panel::open(Kind::VirtualDesktops, Box::new(DesktopPanel::new()));
        }
        false
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, env: &Env) -> bool {
        let o: Opts = env.cfg.opt(Kind::VirtualDesktops.id());
        if !o.wheel_switch || delta == 0.0 {
            return false;
        }
        let step = if delta > 0.0 { -1 } else { 1 };
        app::defer(move || vdesktop::switch_by(step));
        false
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        let o: Opts = env.cfg.opt(Kind::VirtualDesktops.id());
        vec![
            MenuItem::new(1, "Style: Dots", o.style == VDesktopStyle::Dots),
            MenuItem::new(2, "Style: Numbers", o.style == VDesktopStyle::Numbers),
            MenuItem::new(3, "Style: Names", o.style == VDesktopStyle::Names),
        ]
    }

    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        let mut o: Opts = env.cfg.opt(Kind::VirtualDesktops.id());
        match id {
            1 => o.style = VDesktopStyle::Dots,
            2 => o.style = VDesktopStyle::Numbers,
            3 => o.style = VDesktopStyle::Names,
            _ => return false,
        }
        app::update_config(move |c| c.set_opt(Kind::VirtualDesktops.id(), &o));
        true
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        let name = self.info.names.get(self.info.current).map(String::as_str).unwrap_or("Desktop 1");
        Some(format!("{name} ({}/{}) · Scroll to switch", self.info.current + 1, self.info.count))
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> bool {
        if !matches!(n, Note::Tick | Note::WindowsChanged) {
            return false;
        }
        let next = vdesktop::query();
        if next != self.info {
            self.info = next;
            return true;
        }
        false
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(2000)
    }
}

const W: f32 = 280.0;

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Desktop(usize),
    NewDesktop,
    TaskView,
}

struct DesktopPanel {
    info: DesktopInfo,
    hover: Option<Hit>,
}

impl DesktopPanel {
    fn new() -> Self {
        DesktopPanel { info: vdesktop::query(), hover: None }
    }

    fn row_rect(r: Rect, i: usize) -> Rect {
        Rect::new(r.x + ui::PAD, r.y + 42.0 + i as f32 * ui::ROW, r.w - 2.0 * ui::PAD, ui::ROW)
    }

    fn new_rect(&self, r: Rect) -> Rect {
        let y = r.y + 42.0 + self.info.names.len() as f32 * ui::ROW + 12.0;
        let w = (r.w - 2.0 * ui::PAD - 8.0) / 2.0;
        Rect::new(r.x + ui::PAD, y, w, 32.0)
    }

    fn view_rect(&self, r: Rect) -> Rect {
        let nr = self.new_rect(r);
        Rect::new(nr.right() + 8.0, nr.y, nr.w, nr.h)
    }

    fn hit(&self, p: Pt, r: Rect) -> Option<Hit> {
        if self.new_rect(r).contains(p) {
            return Some(Hit::NewDesktop);
        }
        if self.view_rect(r).contains(p) {
            return Some(Hit::TaskView);
        }
        (0..self.info.names.len()).find(|i| Self::row_rect(r, *i).contains(p)).map(Hit::Desktop)
    }
}

impl Panel for DesktopPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (W, 42.0 + self.info.names.len().max(1) as f32 * ui::ROW + 58.0)
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        ui::title(cv, Rect::new(x, r.y + 12.0, w, 24.0), "Virtual desktops", env);
        for (i, name) in self.info.names.iter().enumerate() {
            let rr = Self::row_rect(r, i);
            let active = i == self.info.current;
            ui::hover_fill(cv, rr, self.hover == Some(Hit::Desktop(i)), env);
            cv.fill_circle(rr.x + 12.0, rr.cy(), 4.0, if active { t.accent } else { t.surface3 });
            cv.text(name, Rect::new(rr.x + 26.0, rr.y, rr.w - 40.0, rr.h), ui::BODY, if active { 600 } else { 400 }, t.text, Align::Leading);
        }
        let nr = self.new_rect(r);
        ui::divider(cv, x, nr.y - 7.0, w, env);
        ui::button(cv, nr, "New", Some("add"), false, self.hover == Some(Hit::NewDesktop), env);
        ui::button(cv, self.view_rect(r), "Task View", None, true, self.hover == Some(Hit::TaskView), env);
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        match self.hit(at, r) {
            Some(Hit::Desktop(target)) => {
                let cur = self.info.current;
                app::defer(move || vdesktop::switch_to(cur, target));
                Reply::Close
            }
            Some(Hit::NewDesktop) => {
                app::defer(vdesktop::new_desktop);
                Reply::Close
            }
            Some(Hit::TaskView) => {
                app::defer(vdesktop::task_view);
                Reply::Close
            }
            None => Reply::None,
        }
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(p, r));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        if matches!(n, Note::Tick | Note::WindowsChanged) {
            let next = vdesktop::query();
            if next != self.info {
                self.info = next;
                return Reply::Redraw;
            }
        }
        Reply::None
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(2000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opts_defaults_and_serde() {
        let def = Opts::default();
        assert_eq!(def.style, VDesktopStyle::Dots);
        assert!(def.wheel_switch);

        let o = Opts { style: VDesktopStyle::Names, wheel_switch: false, ..Opts::default() };
        let v = serde_json::to_value(&o).unwrap();
        let b: Opts = serde_json::from_value(v).unwrap();
        assert_eq!(b, o);

        let empty: Opts = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, def);
    }
}
