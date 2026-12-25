//! Wi-Fi: the bar icon (signal, name) and the network list it opens, like the taskbar's flyout.
//!
//! The radio state comes from `sensors/radios.rs`; nearby networks and joining them from
//! `sensors/wlan.rs`. The widget and its panel share one `Shared` (single UI thread).

use std::cell::RefCell;
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

use super::{icon, open_settings};
use crate::app;
use crate::dock::panel::{self, Panel, Reply};
use crate::events::Event;
use crate::render::text::{Align, Font};
use crate::render::{Canvas, Pt, Rect};
use crate::sensors::radios::{self, RadioMsg, RadioSnap};
use crate::sensors::wlan::{self, Auth, Network, WlanMsg};
use crate::widgets::{icon_cell, ui, Btn, Env, Kind, MenuItem, Mods, Note, Widget};

const SETTINGS: &str = "ms-settings:network-wifi";

/// What a left click on the widget does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WifiClick {
    /// Opens the list of networks.
    #[default]
    Networks,
    /// Switches Wi-Fi on or off.
    Toggle,
    /// Opens Windows' Wi-Fi settings.
    Settings,
}

impl WifiClick {
    pub const ALL: [WifiClick; 3] = [WifiClick::Networks, WifiClick::Toggle, WifiClick::Settings];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WifiOpts {
    /// The network name beside the icon.
    pub show_label: bool,
    /// The icon follows the signal strength.
    pub signal_icon: bool,
    pub click: WifiClick,
    /// Middle-click switches Wi-Fi on or off.
    pub middle_toggle: bool,
    /// The panel offers the airplane-mode switch.
    pub airplane_button: bool,
}

impl Default for WifiOpts {
    fn default() -> Self {
        WifiOpts { show_label: false, signal_icon: true, click: WifiClick::Networks, middle_toggle: true, airplane_button: true }
    }
}

#[derive(Default)]
struct Shared {
    nets: Vec<Network>,
    radio: Option<RadioSnap>,
    /// The name being joined now.
    joining: Option<String>,
    /// The name that could not be joined.
    failed: Option<String>,
    /// Windows does not show networks to apps.
    refused: bool,
}

impl Shared {
    fn on(&self) -> bool {
        self.radio.as_ref().is_some_and(|s| s.wifi == Some(true))
    }

    fn airplane(&self) -> bool {
        self.radio.as_ref().is_some_and(|s| s.airplane)
    }

    fn connected(&self) -> Option<&Network> {
        self.nets.iter().find(|n| n.connected)
    }
}

type Sh = Rc<RefCell<Shared>>;

/// The bars that stand for a 0..=100 signal.
pub fn signal_icon(signal: u8) -> &'static str {
    match signal {
        67.. => "wifi",
        34..=66 => "wifi_2_bar",
        _ => "wifi_1_bar",
    }
}

pub struct WifiWidget {
    opts: WifiOpts,
    sh: Sh,
    hovering: bool,
}

impl WifiWidget {
    pub fn new() -> Self {
        WifiWidget { opts: WifiOpts::default(), sh: Rc::new(RefCell::new(Shared::default())), hovering: false }
    }

    fn exists(&self) -> bool {
        self.sh.borrow().radio.as_ref().is_some_and(|s| s.wifi.is_some())
    }

    fn label(&self) -> Option<String> {
        let s = self.sh.borrow();
        if !self.opts.show_label || !s.on() {
            return None;
        }
        let name = s.connected().map(|n| n.ssid.clone()).or_else(|| s.radio.as_ref().and_then(|r| r.ssid.clone()));
        name.filter(|n| !n.is_empty())
    }

    fn glyph(&self) -> &'static str {
        let s = self.sh.borrow();
        if !s.on() {
            return "wifi_off";
        }
        match s.connected() {
            Some(n) if self.opts.signal_icon => signal_icon(n.signal),
            Some(_) => "wifi",
            None if s.radio.as_ref().is_some_and(|r| r.ssid.is_some()) => "wifi",
            None => "wifi_find",
        }
    }

    fn open_panel(&self) {
        radios::refresh();
        wlan::scan();
        let opts = self.opts;
        panel::open(Kind::Wifi, Box::new(WifiPanel::new(self.sh.clone(), opts)));
    }
}

impl Widget for WifiWidget {
    fn kind(&self) -> Kind {
        Kind::Wifi
    }

    fn attach(&mut self, env: &Env) {
        self.opts = env.cfg.opt::<WifiOpts>(Kind::Wifi.id());
        radios::start();
        wlan::start();
        let mut s = self.sh.borrow_mut();
        s.radio = radios::last();
        s.nets = wlan::last().unwrap_or_default();
        drop(s);
        wlan::list();
    }

    fn width(&self, env: &Env, _max: f32) -> f32 {
        if !self.exists() {
            return 0.0;
        }
        match self.label() {
            Some(lbl) => icon_cell(env) + env.measure(&lbl, Font::Text, 12.0, 500).min(110.0) + 6.0,
            None => icon_cell(env),
        }
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        if !self.exists() {
            return;
        }
        let t = env.t;
        let on = self.sh.borrow().on();
        let (ink, color) = if on { (t.icon(), t.text) } else { (t.icon_off(), t.text3) };
        let name = self.glyph();
        match self.label() {
            Some(lbl) => {
                let cell = icon_cell(env);
                cv.icon(name, r.x + cell / 2.0, r.cy(), env.icon, ink, false);
                cv.text(&lbl, Rect::new(r.x + cell, r.y, (r.w - cell - 6.0).max(0.0), r.h), 12.0, 500, color, Align::Leading);
            }
            None => icon(cv, r, env, name, ink, false),
        }
    }

    fn click(&mut self, _at: Pt, _r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> bool {
        if !self.exists() {
            return false;
        }
        match btn {
            Btn::Left => match self.opts.click {
                WifiClick::Networks => self.open_panel(),
                WifiClick::Toggle => radios::set_wifi(!self.sh.borrow().on()),
                WifiClick::Settings => open_settings(SETTINGS),
            },
            Btn::Middle if self.opts.middle_toggle => radios::set_wifi(!self.sh.borrow().on()),
            _ => return false,
        }
        true
    }

    fn hover(&mut self, at: Option<Pt>, _r: Rect, _env: &Env) -> bool {
        let now = at.is_some();
        if now && !self.hovering {
            radios::refresh();
            wlan::list();
        }
        self.hovering = now;
        false
    }

    fn tooltip(&self, _at: Pt, _r: Rect, _env: &Env) -> Option<String> {
        if !self.exists() {
            return None;
        }
        let s = self.sh.borrow();
        if s.airplane() {
            return Some("Wi-Fi · airplane mode".into());
        }
        if !s.on() {
            return Some("Wi-Fi · off".into());
        }
        Some(match s.connected() {
            Some(n) => format!("Wi-Fi · {} · {}%", n.ssid, n.signal),
            None => match s.radio.as_ref().and_then(|r| r.ssid.clone()) {
                Some(n) => format!("Wi-Fi · {n}"),
                None => "Wi-Fi · not connected".into(),
            },
        })
    }

    fn notify(&mut self, n: &Note, env: &Env) -> bool {
        match n {
            Note::Event(Event::Data { data, .. }) => {
                if let Some(m) = data.downcast_ref::<RadioMsg>() {
                    return match m {
                        RadioMsg::Snap(snap) => {
                            let changed = self.sh.borrow().radio.as_ref() != Some(snap);
                            self.sh.borrow_mut().radio = Some(snap.clone());
                            if changed {
                                panel::refresh();
                            }
                            changed
                        }
                        RadioMsg::Fallback { kind: Kind::Wifi, uri } => {
                            open_settings(uri);
                            false
                        }
                        _ => false,
                    };
                }
                match data.downcast_ref::<WlanMsg>() {
                    Some(WlanMsg::List(list)) => {
                        let changed = self.sh.borrow().nets != *list;
                        let mut s = self.sh.borrow_mut();
                        s.nets = list.clone();
                        let changed = std::mem::take(&mut s.refused) || changed;
                        drop(s);
                        if changed {
                            panel::refresh();
                        }
                        changed
                    }
                    Some(WlanMsg::Refused) => {
                        let mut s = self.sh.borrow_mut();
                        s.nets.clear();
                        let changed = !std::mem::replace(&mut s.refused, true);
                        drop(s);
                        if changed {
                            panel::refresh();
                        }
                        changed
                    }
                    Some(WlanMsg::Joined { ssid, ok }) => {
                        let mut s = self.sh.borrow_mut();
                        s.joining = None;
                        s.failed = (!ok).then(|| ssid.clone());
                        drop(s);
                        radios::refresh();
                        panel::refresh();
                        true
                    }
                    None => false,
                }
            }
            Note::Display | Note::Setting => {
                let before = self.opts;
                self.opts = env.cfg.opt::<WifiOpts>(Kind::Wifi.id());
                before != self.opts
            }
            _ => false,
        }
    }

    fn menu(&self, _env: &Env) -> Vec<MenuItem> {
        let on = self.sh.borrow().on();
        vec![
            MenuItem::new(0, "Show networks", false),
            MenuItem::new(1, if on { "Turn Wi-Fi off" } else { "Turn Wi-Fi on" }, false),
            MenuItem::new(2, "Wi-Fi settings", false),
            MenuItem::separator(),
            MenuItem::new(3, "Show network name", self.opts.show_label),
            MenuItem::new(4, "Show signal strength", self.opts.signal_icon),
        ]
    }

    fn menu_pick(&mut self, id: u32, _env: &Env) -> bool {
        match id {
            0 => {
                self.open_panel();
                false
            }
            1 => {
                radios::set_wifi(!self.sh.borrow().on());
                false
            }
            2 => {
                open_settings(SETTINGS);
                false
            }
            3 | 4 => {
                if id == 3 {
                    self.opts.show_label = !self.opts.show_label;
                } else {
                    self.opts.signal_icon = !self.opts.signal_icon;
                }
                let o = self.opts;
                app::update_config(move |c| c.set_opt(Kind::Wifi.id(), &o));
                true
            }
            _ => false,
        }
    }
}

const PANEL_W: f32 = 340.0;
const HEAD_H: f32 = 34.0;
const ROW_H: f32 = 46.0;
const VIEW_MAX: f32 = ROW_H * 7.0;
const EMPTY_H: f32 = 64.0;
const REFUSED_H: f32 = 104.0;
/// Where Windows lets desktop apps use the location, which its network list needs.
const LOCATION: &str = "ms-settings:privacy-location";
const EXTRA_BUTTONS: f32 = 48.0;
const EXTRA_PASSWORD: f32 = 96.0;
const BTN_H: f32 = 32.0;
/// How often the open panel asks the radio to look again.
const RESCAN_MS: u32 = 12_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Toggle,
    Refresh,
    Settings,
    /// The header's button to Windows settings.
    Gear,
    Airplane,
    Row(usize),
    Connect,
    Disconnect,
    Forget,
    Cancel,
    Eye,
    Field,
    Location,
}

struct Geo {
    toggle: Rect,
    refresh: Rect,
    view: Rect,
    settings: Rect,
    air: Rect,
    content_h: f32,
}

struct WifiPanel {
    sh: Sh,
    opts: WifiOpts,
    /// The network whose row is open.
    sel: Option<String>,
    pw: ui::TextField,
    show_pw: bool,
    /// The last Connect had a key that could not work.
    bad_key: bool,
    /// Forget was clicked once: it loses the password, so it asks for a second click.
    forgetting: bool,
    scroll: ui::Scroll,
    hover: Option<Hit>,
}

impl WifiPanel {
    fn new(sh: Sh, opts: WifiOpts) -> Self {
        WifiPanel { sh, opts, sel: None, pw: ui::TextField::new(false), show_pw: false, bad_key: false, forgetting: false, scroll: ui::Scroll::default(), hover: None }
    }

    fn extra_h(&self, n: &Network) -> f32 {
        if self.sel.as_deref() != Some(n.ssid.as_str()) {
            0.0
        } else if n.needs_password() {
            EXTRA_PASSWORD
        } else {
            EXTRA_BUTTONS
        }
    }

    fn content_h(&self) -> f32 {
        self.sh.borrow().nets.iter().map(|n| ROW_H + self.extra_h(n)).sum()
    }

    fn view_h(&self) -> f32 {
        let c = self.content_h();
        if c > 0.0 {
            c.min(VIEW_MAX)
        } else if self.refused() {
            REFUSED_H
        } else {
            EMPTY_H
        }
    }

    fn refused(&self) -> bool {
        let s = self.sh.borrow();
        s.refused && s.on()
    }

    fn location_rect(view: Rect) -> Rect {
        Rect::new(view.cx() - 100.0, view.bottom() - BTN_H - 8.0, 200.0, BTN_H)
    }

    fn size_h(&self) -> f32 {
        ui::PAD + HEAD_H + 6.0 + self.view_h() + ui::PAD
    }

    fn geo(&self, r: Rect) -> Geo {
        let x = r.x + ui::PAD;
        let w = r.w - 2.0 * ui::PAD;
        let head_y = r.y + ui::PAD;
        let toggle = Rect::new(r.right() - ui::PAD - 36.0, head_y, 36.0, HEAD_H);
        let refresh = Rect::new(toggle.x - 8.0 - 32.0, head_y + 1.0, 32.0, 32.0);
        let view = Rect::new(x, head_y + HEAD_H + 6.0, w, self.view_h());
        let settings = Rect::new(refresh.x - 2.0 - 32.0, refresh.y, 32.0, 32.0);
        let air = Rect::new(settings.x - 2.0 - 32.0, refresh.y, 32.0, 32.0);
        Geo { toggle, refresh, view, settings, air, content_h: self.content_h() }
    }

    /// Rows with their rects (scrolled) and the open row's extra area.
    fn rows(&self, g: &Geo) -> Vec<(usize, Rect, Option<Rect>)> {
        let mut y = g.view.y - self.scroll.offset;
        let sh = self.sh.borrow();
        sh.nets
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let row = Rect::new(g.view.x, y, g.view.w, ROW_H);
                let extra = self.extra_h(n);
                let ex = (extra > 0.0).then(|| Rect::new(g.view.x, y + ROW_H, g.view.w, extra));
                y += ROW_H + extra;
                (i, row, ex)
            })
            .collect()
    }

    /// The buttons (and password field) inside an open row's extra area.
    fn acts(&self, n: &Network, ex: Rect) -> Vec<(Hit, Rect)> {
        let mut v = Vec::new();
        let mut y = ex.y + 8.0;
        let x = ex.x + 10.0;
        if n.needs_password() {
            let field = Rect::new(x, y, ex.w - 20.0, 36.0);
            v.push((Hit::Field, field));
            v.push((Hit::Eye, Rect::new(field.right() - 34.0, field.y + 2.0, 32.0, 32.0)));
            y = field.bottom() + 8.0;
            v.push((Hit::Connect, Rect::new(x, y, 112.0, BTN_H)));
            v.push((Hit::Cancel, Rect::new(x + 120.0, y, 92.0, BTN_H)));
        } else if n.connected {
            v.push((Hit::Disconnect, Rect::new(x, y, 124.0, BTN_H)));
            if n.known {
                v.push((Hit::Forget, Rect::new(x + 132.0, y, 92.0, BTN_H)));
            }
        } else if !n.joinable() {
            v.push((Hit::Settings, Rect::new(x, y, 200.0, BTN_H)));
        } else {
            v.push((Hit::Connect, Rect::new(x, y, 112.0, BTN_H)));
            if n.known {
                v.push((Hit::Forget, Rect::new(x + 120.0, y, 92.0, BTN_H)));
            }
        }
        v
    }

    fn hit(&self, r: Rect, at: Pt) -> Option<Hit> {
        let g = self.geo(r);
        if g.toggle.contains(at) {
            return Some(Hit::Toggle);
        }
        if g.refresh.contains(at) {
            return Some(Hit::Refresh);
        }
        if self.opts.airplane_button && g.air.contains(at) {
            return Some(Hit::Airplane);
        }
        if g.settings.contains(at) {
            return Some(Hit::Gear);
        }
        if !g.view.contains(at) {
            return None;
        }
        if self.refused() {
            return Self::location_rect(g.view).contains(at).then_some(Hit::Location);
        }
        let sh = self.sh.borrow();
        for (i, row, ex) in self.rows(&g) {
            if let (Some(ex), Some(n)) = (ex, sh.nets.get(i)) {
                if let Some((h, _)) = self.acts(n, ex).into_iter().find(|(_, rc)| rc.contains(at)) {
                    return Some(h);
                }
            }
            if row.contains(at) {
                return Some(Hit::Row(i));
            }
        }
        None
    }

    fn selected(&self) -> Option<Network> {
        let ssid = self.sel.as_deref()?;
        self.sh.borrow().nets.iter().find(|n| n.ssid == ssid).cloned()
    }

    fn select(&mut self, ssid: Option<String>) {
        self.sel = ssid;
        self.pw.set("");
        self.show_pw = false;
        self.bad_key = false;
        self.forgetting = false;
        let (c, v) = (self.content_h(), self.view_h());
        self.scroll.clamp(c, v);
    }

    fn connect(&mut self) -> Reply {
        let Some(net) = self.selected() else { return Reply::None };
        // Enter gets here for every kind of row, also one without a Connect button.
        if net.connected || !net.joinable() || self.sh.borrow().joining.is_some() {
            return Reply::None;
        }
        let password = if net.needs_password() {
            if !wlan_key_ok(&net, &self.pw.text) {
                self.bad_key = true;
                return Reply::Redraw;
            }
            Some(self.pw.text.clone())
        } else {
            None
        };
        {
            let mut s = self.sh.borrow_mut();
            s.joining = Some(net.ssid.clone());
            s.failed = None;
        }
        wlan::connect(net, password);
        self.select(None);
        Reply::Redraw
    }

    fn signal_glyph(n: &Network) -> &'static str {
        signal_icon(n.signal)
    }

    fn detail(&self, n: &Network) -> (String, bool) {
        let s = self.sh.borrow();
        if s.joining.as_deref() == Some(n.ssid.as_str()) {
            return ("Connecting…".into(), false);
        }
        if s.failed.as_deref() == Some(n.ssid.as_str()) {
            let hint = match (n.known, n.auth) {
                (_, Auth::Open) => "Couldn't connect",
                (true, _) => "Couldn't connect. Wrong password?",
                (false, _) => "Couldn't connect. Check the password",
            };
            return (hint.into(), true);
        }
        let text = match (n.connected, n.known, n.auth) {
            (true, _, Auth::Open) => "Connected, open",
            (true, _, _) => "Connected, secured",
            (false, true, _) => "Saved",
            (false, false, Auth::Open) => "Open network",
            (false, false, Auth::Other) => "Needs Windows to join",
            (false, false, _) => "Secured",
        };
        (text.into(), false)
    }

    fn draw_row(&self, cv: &mut Canvas, n: &Network, row: Rect, hovered: bool, env: &Env) {
        let t = env.t;
        let open = self.sel.as_deref() == Some(n.ssid.as_str());
        if open {
            cv.fill_rrect(Rect { h: row.h, ..row }, crate::theme::RADIUS_SM, t.surface2);
        } else {
            ui::hover_fill(cv, row, hovered, env);
        }
        let ink = if n.connected { t.accent } else { t.text2 };
        cv.icon(Self::signal_glyph(n), row.x + 24.0, row.cy(), 20.0, ink, n.connected);
        let (detail, bad) = self.detail(n);
        let name_ink = if n.connected { t.accent } else { t.text };
        let right = if n.secured() { 34.0 } else { 12.0 };
        let text_w = (row.w - 48.0 - right).max(0.0);
        cv.text(&n.ssid, Rect::new(row.x + 46.0, row.y + 6.0, text_w, 20.0), ui::BODY, 500, name_ink, Align::Leading);
        cv.text(&detail, Rect::new(row.x + 46.0, row.y + 24.0, text_w, 16.0), ui::SMALL, 400, if bad { t.danger } else { t.text3 }, Align::Leading);
        if n.secured() {
            cv.icon("lock", row.right() - 20.0, row.cy(), 16.0, t.text3, false);
        }
    }

    fn draw_extra(&self, cv: &mut Canvas, n: &Network, ex: Rect, env: &Env) {
        let t = env.t;
        cv.fill_rrect(Rect { y: ex.y - 4.0, h: ex.h + 4.0, ..ex }, crate::theme::RADIUS_SM, t.surface2);
        for (h, rc) in self.acts(n, ex) {
            let hov = self.hover == Some(h);
            match h {
                Hit::Field => {
                    let tf = &self.pw;
                    let shown: String = if self.show_pw { tf.text.clone() } else { "•".repeat(tf.text.chars().count()) };
                    let border = if self.bad_key { t.danger } else { t.accent };
                    cv.fill_rrect(rc, crate::theme::RADIUS_SM, t.surface);
                    cv.stroke_rrect(rc.inset(0.5, 0.5), crate::theme::RADIUS_SM, border, 1.0);
                    let inner = Rect::new(rc.x + 10.0, rc.y, rc.w - 50.0, rc.h);
                    if shown.is_empty() {
                        let hint = if self.bad_key { "Use 8 to 63 characters" } else { "Network security key" };
                        cv.text(hint, inner, ui::BODY, 400, if self.bad_key { t.danger } else { t.text3 }, Align::Leading);
                    } else {
                        let tail: String = shown.chars().rev().take(30).collect::<Vec<_>>().into_iter().rev().collect();
                        cv.text(&format!("{tail}│"), inner, ui::BODY, 400, t.text, Align::Leading);
                    }
                }
                Hit::Eye => ui::icon_button(cv, rc, if self.show_pw { "visibility_off" } else { "visibility" }, false, hov, env),
                Hit::Connect => ui::button(cv, rc, "Connect", None, true, hov, env),
                Hit::Disconnect => ui::button(cv, rc, "Disconnect", None, false, hov, env),
                Hit::Forget => ui::button(cv, rc, if self.forgetting { "Sure?" } else { "Forget" }, None, false, hov, env),
                Hit::Cancel => ui::button(cv, rc, "Cancel", None, false, hov, env),
                Hit::Settings => ui::button(cv, rc, "Open Windows settings", None, false, hov, env),
                _ => {}
            }
        }
    }
}

fn wlan_key_ok(n: &Network, key: &str) -> bool {
    match n.auth {
        Auth::Wpa3Sae => !key.is_empty() && key.len() <= 63,
        _ => wlan::valid_password(key),
    }
}

impl Panel for WifiPanel {
    fn size(&self, _env: &Env) -> (f32, f32) {
        (PANEL_W, self.size_h())
    }

    fn draw(&self, cv: &mut Canvas, r: Rect, env: &Env) {
        let t = env.t;
        let g = self.geo(r);
        let (on, airplane) = {
            let s = self.sh.borrow();
            (s.on(), s.airplane())
        };
        ui::title(cv, Rect::new(r.x + ui::PAD + 4.0, g.toggle.y, 140.0, HEAD_H), "Wi-Fi", env);
        if on {
            ui::icon_button(cv, g.refresh, "refresh", false, self.hover == Some(Hit::Refresh), env);
        }
        ui::toggle(cv, g.toggle, on, env);

        if self.refused() {
            let text = Rect { h: REFUSED_H - BTN_H - 16.0, ..g.view };
            cv.text("Windows hides the networks from apps", Rect { h: text.h / 2.0, ..text }, ui::BODY, 500, t.text2, Align::Center);
            cv.text("Allow location access for desktop apps", Rect { y: text.cy(), h: text.h / 2.0, ..text }, ui::SMALL, 400, t.text3, Align::Center);
            ui::button(cv, Self::location_rect(g.view), "Location settings", None, true, self.hover == Some(Hit::Location), env);
        } else if !on || self.sh.borrow().nets.is_empty() {
            let msg = if airplane {
                "Airplane mode is on"
            } else if !on {
                "Wi-Fi is off"
            } else {
                "Looking for networks…"
            };
            cv.text(msg, g.view, ui::BODY, 400, t.text3, Align::Center);
        } else {
            cv.clip(g.view);
            let sh_nets = self.sh.borrow().nets.clone();
            for (i, row, ex) in self.rows(&g) {
                if row.bottom() < g.view.y || row.y > g.view.bottom() {
                    continue;
                }
                let Some(n) = sh_nets.get(i) else { continue };
                self.draw_row(cv, n, row, self.hover == Some(Hit::Row(i)), env);
                if let Some(ex) = ex {
                    self.draw_extra(cv, n, ex, env);
                }
            }
            cv.unclip();
            if g.content_h > g.view.h {
                let bar_h = (g.view.h * g.view.h / g.content_h).max(24.0);
                let max = (g.content_h - g.view.h).max(1.0);
                let y = g.view.y + (g.view.h - bar_h) * (self.scroll.offset / max).clamp(0.0, 1.0);
                cv.fill_rrect(Rect::new(g.view.right() - 3.0, y, 3.0, bar_h), 1.5, t.text3.a(0.5));
            }
        }

        ui::icon_button(cv, g.settings, "settings", false, self.hover == Some(Hit::Gear), env);
        if self.opts.airplane_button {
            ui::icon_button(cv, g.air, "airplanemode_active", airplane, self.hover == Some(Hit::Airplane), env);
        }
        // Last, so it lies over the list.
        let tip = match self.hover {
            Some(Hit::Gear) => Some((g.settings, "Wi-Fi settings")),
            Some(Hit::Airplane) => Some((g.air, if airplane { "Airplane mode off" } else { "Airplane mode" })),
            Some(Hit::Refresh) if on => Some((g.refresh, "Refresh")),
            _ => None,
        };
        if let Some((button, label)) = tip {
            ui::tip(cv, button, label, r, env);
        }
    }

    fn click(&mut self, at: Pt, r: Rect, btn: Btn, _mods: Mods, _env: &Env) -> Reply {
        if btn != Btn::Left {
            return Reply::None;
        }
        let Some(h) = self.hit(r, at) else { return Reply::None };
        match h {
            Hit::Toggle => {
                let on = self.sh.borrow().on();
                radios::set_wifi(!on);
                self.select(None);
            }
            Hit::Refresh => wlan::scan(),
            Hit::Settings | Hit::Gear => {
                app::defer(|| crate::sys::open(SETTINGS));
                return Reply::Close;
            }
            Hit::Location => {
                app::defer(|| crate::sys::open(LOCATION));
                return Reply::Close;
            }
            Hit::Airplane => radios::toggle_airplane(),
            Hit::Row(i) => {
                let ssid = self.sh.borrow().nets.get(i).map(|n| n.ssid.clone());
                let same = ssid.is_some() && ssid == self.sel;
                self.select(if same { None } else { ssid });
            }
            Hit::Connect => return self.connect(),
            Hit::Disconnect => {
                wlan::disconnect();
                self.select(None);
            }
            Hit::Forget if !self.forgetting => self.forgetting = true,
            Hit::Forget => {
                if let Some(n) = self.selected() {
                    wlan::forget(n.profile);
                }
                self.select(None);
            }
            Hit::Cancel => self.select(None),
            Hit::Eye => self.show_pw = !self.show_pw,
            Hit::Field => {}
        }
        Reply::Redraw
    }

    fn hover(&mut self, at: Option<Pt>, r: Rect, _env: &Env) -> Reply {
        let h = at.and_then(|p| self.hit(r, p));
        let changed = h != self.hover;
        self.hover = h;
        Reply::redraw(changed)
    }

    fn wheel(&mut self, delta: f32, _at: Pt, _r: Rect, _env: &Env) -> Reply {
        Reply::redraw(self.scroll.wheel(delta, self.content_h(), self.view_h()))
    }

    fn step(&mut self, _env: &Env) -> bool {
        self.scroll.step()
    }

    fn animating(&self) -> bool {
        self.scroll.animating()
    }

    fn key(&mut self, vk: u16, mods: Mods, _env: &Env) -> Reply {
        let typing = self.selected().is_some_and(|n| n.needs_password());
        if vk == VK_ESCAPE.0 && self.sel.is_some() {
            self.select(None);
            return Reply::Redraw;
        }
        if vk == VK_RETURN.0 && self.sel.is_some() {
            return self.connect();
        }
        if typing && self.pw.key(vk, mods) {
            self.bad_key = false;
            return Reply::Redraw;
        }
        Reply::None
    }

    fn char(&mut self, c: char, _env: &Env) -> Reply {
        if self.selected().is_some_and(|n| n.needs_password()) && self.pw.char(c) {
            self.bad_key = false;
            return Reply::Redraw;
        }
        Reply::None
    }

    fn tick_ms(&self, _env: &Env) -> Option<u32> {
        Some(RESCAN_MS)
    }

    fn notify(&mut self, n: &Note, _env: &Env) -> Reply {
        if matches!(n, Note::Tick) && self.sh.borrow().on() {
            wlan::scan();
        }
        let (c, v) = (self.content_h(), self.view_h());
        self.scroll.clamp(c, v);
        Reply::None
    }

    fn closed(&mut self, _env: &Env) {
        self.pw.set("");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(ssid: &str, auth: Auth, known: bool, connected: bool) -> Network {
        Network { ssid: ssid.into(), signal: 60, auth, known, connected, profile: ssid.into() }
    }

    #[test]
    fn options_default_to_the_network_list_and_old_settings_still_load() {
        assert_eq!(WifiOpts::default().click, WifiClick::Networks);
        let o: WifiOpts = serde_json::from_str(r#"{"show_label":true}"#).unwrap();
        assert!(o.show_label && o.signal_icon && o.middle_toggle && o.click == WifiClick::Networks);
        let back: WifiOpts = serde_json::from_str(&serde_json::to_string(&WifiOpts { click: WifiClick::Settings, ..o }).unwrap()).unwrap();
        assert_eq!(back.click, WifiClick::Settings);
    }

    #[test]
    fn signal_picks_the_bars() {
        assert_eq!(signal_icon(100), "wifi");
        assert_eq!(signal_icon(67), "wifi");
        assert_eq!(signal_icon(50), "wifi_2_bar");
        assert_eq!(signal_icon(10), "wifi_1_bar");
    }

    #[test]
    fn a_new_secured_network_gets_a_password_field_and_a_saved_one_does_not() {
        let panel = |nets: Vec<Network>| {
            let sh: Sh = Rc::new(RefCell::new(Shared { nets, ..Default::default() }));
            WifiPanel::new(sh, WifiOpts::default())
        };
        let mut p = panel(vec![net("new", Auth::Wpa2Psk, false, false), net("saved", Auth::Wpa2Psk, true, false)]);
        assert_eq!(p.content_h(), 2.0 * ROW_H);
        p.select(Some("new".into()));
        assert_eq!(p.content_h(), 2.0 * ROW_H + EXTRA_PASSWORD);
        p.select(Some("saved".into()));
        assert_eq!(p.content_h(), 2.0 * ROW_H + EXTRA_BUTTONS);
        let n = p.selected().unwrap();
        let ex = Rect::new(0.0, 0.0, 300.0, EXTRA_BUTTONS);
        let hits: Vec<Hit> = p.acts(&n, ex).into_iter().map(|(h, _)| h).collect();
        assert_eq!(hits, vec![Hit::Connect, Hit::Forget]);
    }

    #[test]
    fn enter_only_joins_what_has_a_connect_button() {
        let nets = vec![net("here", Auth::Wpa2Psk, true, true), net("work", Auth::Other, false, false)];
        let sh: Sh = Rc::new(RefCell::new(Shared { nets, ..Default::default() }));
        let mut p = WifiPanel::new(sh.clone(), WifiOpts::default());
        for name in ["here", "work"] {
            p.select(Some(name.into()));
            assert_eq!(p.connect(), Reply::None);
            assert!(sh.borrow().joining.is_none());
        }
    }

    #[test]
    fn a_bad_key_is_caught_before_anything_is_sent() {
        let sh: Sh = Rc::new(RefCell::new(Shared { nets: vec![net("new", Auth::Wpa2Psk, false, false)], ..Default::default() }));
        let mut p = WifiPanel::new(sh.clone(), WifiOpts::default());
        p.select(Some("new".into()));
        p.pw.set("short");
        assert_eq!(p.connect(), Reply::Redraw);
        assert!(p.bad_key);
        assert!(sh.borrow().joining.is_none());
    }

    #[test]
    fn the_panel_grows_with_the_list_up_to_seven_rows() {
        let many: Vec<Network> = (0..12).map(|i| net(&format!("n{i}"), Auth::Open, false, false)).collect();
        let sh: Sh = Rc::new(RefCell::new(Shared { nets: many, ..Default::default() }));
        let p = WifiPanel::new(sh, WifiOpts::default());
        assert_eq!(p.view_h(), VIEW_MAX);
        let empty = WifiPanel::new(Rc::new(RefCell::new(Shared::default())), WifiOpts::default());
        assert_eq!(empty.view_h(), EMPTY_H);
    }
}
