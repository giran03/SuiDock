//! Command Bar widget: a search icon, or a "Search" pill, that opens the Command Bar
//! (`crate::bar`). Its config id stays `search` so saved docks keep it.

use super::{icon_cell, Btn, Env, Kind, MenuItem, Mods, Widget};
use crate::bar::opts::Opts;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};

const MENU_BOX: u32 = 1;

pub fn create(kind: Kind) -> Box<dyn Widget> {
    Box::new(Search { kind })
}

pub struct Search {
    kind: Kind,
}

impl Widget for Search {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        if Opts::read(env.cfg).pill {
            env.measure("Search", Font::Text, 13.0, 400) + env.icon + 34.0
        } else {
            icon_cell(env)
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        if Opts::read(env.cfg).pill {
            let p = r.inset(3.0, (r.h - (env.bar - 16.0)).max(0.0) / 2.0);
            cv.fill_rrect(p, p.h / 2.0, t.surface2);
            cv.stroke_rrect(p.inset(0.5, 0.5), p.h / 2.0, t.line, 1.0);
            cv.icon("search", p.x + 8.0 + env.icon * 0.4, p.cy(), env.icon * 0.8, t.icon2(), false);
            cv.text("Search", Rect::new(p.x + env.icon + 12.0, p.y, p.w - env.icon - 14.0, p.h), 13.0, 400, t.text3, Align::Leading);
        } else {
            cv.icon("search", r.cx(), r.cy(), env.icon, t.icon(), false);
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, env: &Env) -> bool {
        if btn == Btn::Left {
            crate::bar::open(env.cfg);
            return true;
        }
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        Some("Command Bar: apps, settings, paths and commands".into())
    }

    fn menu(&self, env: &Env) -> Vec<MenuItem> {
        vec![MenuItem::new(MENU_BOX, "Show search box", Opts::read(env.cfg).pill)]
    }

    fn menu_pick(&mut self, id: u32, env: &Env) -> bool {
        if id == MENU_BOX {
            let mut o = Opts::read(env.cfg);
            o.pill = !o.pill;
            o.write();
        }
        false
    }
}
