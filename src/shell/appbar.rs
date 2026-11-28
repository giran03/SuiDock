//! Registers a dock as a shell appbar so maximized windows stop at its edge, like the real
//! taskbar. The shell notifies us through WM_APP_APPBAR (ABN_* codes in wParam). Every call
//! goes through `send`, and the work area is also set directly: see "work area" below.

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_SETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};

use crate::config::Edge;
use crate::events::WM_APP_APPBAR;

fn data(hwnd: HWND) -> APPBARDATA {
    APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: hwnd, ..Default::default() }
}

/// One appbar call, straight to Explorer even while our tray window is in front of it.
fn send(message: u32, abd: &mut APPBARDATA) -> usize {
    crate::shell::tray::direct(|| unsafe { SHAppBarMessage(message, abd) })
}

pub fn register(hwnd: HWND) -> bool {
    let mut abd = data(hwnd);
    abd.uCallbackMessage = WM_APP_APPBAR;
    send(ABM_NEW, &mut abd) != 0
}

pub fn remove(hwnd: HWND) {
    let mut abd = data(hwnd);
    send(ABM_REMOVE, &mut abd);
}

fn edge_code(edge: Edge) -> u32 {
    match edge {
        Edge::Bottom => ABE_BOTTOM,
        Edge::Top => ABE_TOP,
    }
}

/// Reserves `thickness` pixels on `edge` of `monitor` and returns the rectangle granted.
pub fn reserve(hwnd: HWND, edge: Edge, monitor: RECT, thickness: i32) -> RECT {
    let mut abd = data(hwnd);
    abd.uEdge = edge_code(edge);
    abd.rc = monitor;
    place(&mut abd.rc, edge, thickness);
    send(ABM_QUERYPOS, &mut abd);
    // Explorer's hidden bar keeps its reservation when the shell ignores ABM_SETSTATE (seen on
    // Windows 11 26xxx). On the same edge we sit over its band instead of below it; the work
    // area is the union of both reservations, so windows still stop at the dock.
    if let Some((tb_edge, tb)) = crate::shell::taskbar::explorer_rect_on(monitor) {
        let same_monitor = tb.left < monitor.right && tb.right > monitor.left && tb.top < monitor.bottom && tb.bottom > monitor.top;
        if same_monitor && tb_edge == edge {
            match edge {
                Edge::Top if abd.rc.top >= tb.bottom => abd.rc.top -= tb.bottom - tb.top,
                Edge::Bottom if abd.rc.bottom <= tb.top => abd.rc.bottom += tb.bottom - tb.top,
                _ => {}
            }
        }
    }
    // QUERYPOS may move the side we anchor to; keep our thickness from the edge.
    place(&mut abd.rc, edge, thickness);
    let wanted = abd.rc;
    send(ABM_SETPOS, &mut abd);
    // SETPOS writes back a rectangle pushed below Explorer's band again; the reservation we
    // asked for still applies, so the window goes where we asked.
    wanted
}

// ---- work area ----------------------------------------------------------------------------
//
// A correctly filed reservation (`reserve`) is what keeps the shell's own periodic
// recalculation right: without one it hands the whole monitor back every few seconds and
// maximized windows jump. Windows 11 26xxx can still apply a reservation late or not at
// all, so each reserving dock also *claims* its band: it sets the work area itself and
// re-checks it while it runs. Claims are saved so quitting, a crash or `--restore` can
// give the space back. Windows re-fits maximized windows whenever the work area changes.
//
// That same build can also keep reserving room for Explorer's hidden bar. So while SuiDock
// runs, a monitor whose dock reserves nothing (or that has no dock) gets an empty claim
// that frees the bar's band.

const CLAIMS_FILE: &str = "work-areas.json";

/// A band a dock took from one monitor's work area, in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Claim {
    /// left, top, right, bottom of the whole monitor.
    monitor: [i32; 4],
    top: bool,
    /// 0 for a monitor where only Explorer's band was freed.
    thickness: i32,
    /// Explorer's band that this claim removed, to put back: its edge and height (0 = none).
    bar_top: bool,
    bar: i32,
}

fn key(r: RECT) -> [i32; 4] {
    [r.left, r.top, r.right, r.bottom]
}

/// `work` with exactly `thickness` taken from `edge`. `free_opposite` also hands back the
/// opposite side (Explorer's hidden bar there would leave a dead strip).
fn with_band(monitor: RECT, work: RECT, edge: Edge, thickness: i32, free_opposite: bool) -> RECT {
    let mut r = work;
    match edge {
        Edge::Top => {
            r.top = monitor.top + thickness;
            if free_opposite {
                r.bottom = monitor.bottom;
            }
        }
        Edge::Bottom => {
            r.bottom = monitor.bottom - thickness;
            if free_opposite {
                r.top = monitor.top;
            }
        }
    }
    r
}

/// `work` with the claimed band given back. A side that no longer matches the claim was
/// changed by someone else and is left alone.
fn without_band(work: RECT, c: Claim) -> RECT {
    let [_, top, _, bottom] = c.monitor;
    let mut r = work;
    if c.top && r.top == top + c.thickness {
        r.top = top;
    } else if !c.top && r.bottom == bottom - c.thickness {
        r.bottom = bottom;
    }
    if c.bar_top && r.top == top {
        r.top = top + c.bar;
    } else if !c.bar_top && r.bottom == bottom {
        r.bottom = bottom - c.bar;
    }
    r
}

/// The work area of the monitor that is exactly `monitor`; None once it is gone.
fn work_area(monitor: RECT) -> Option<RECT> {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let ok = unsafe { GetMonitorInfoW(MonitorFromRect(&monitor, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() };
    (ok && mi.rcMonitor == monitor).then_some(mi.rcWork)
}

/// No `SPIF_SENDCHANGE`: its broadcast makes the shell recompute every monitor, which undoes
/// the claims on the others.
fn set_work_area(mut want: RECT) {
    unsafe {
        let _ = SystemParametersInfoW(SPI_SETWORKAREA, 0, Some(&mut want as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
}

/// Makes maximized windows on `monitor` stop `thickness` pixels from `edge`. Cheap when the
/// work area is already right, so docks call it repeatedly.
pub fn claim(edge: Edge, monitor: RECT, thickness: i32) {
    let Some(mut work) = work_area(monitor) else { return };
    let mut claims: Vec<Claim> = crate::config::load_json(CLAIMS_FILE);
    let old = claims.iter().copied().find(|c| c.monitor == key(monitor));
    let band = crate::shell::taskbar::reserved_bands().into_iter().find(|b| b.0 == monitor);
    // While Explorer's bar cannot be found, what is already known about it stands.
    let (bar_top, bar) = match band {
        Some((_, e, height)) => (e == Edge::Top, height),
        None => old.map_or((false, 0), |c| (c.bar_top, c.bar)),
    };
    let new = Claim { monitor: key(monitor), top: edge == Edge::Top, thickness, bar_top, bar };
    if old != Some(new) {
        // The dock changed size or edge: the previous band goes back first.
        if let Some(old) = old {
            work = without_band(work, old);
        }
        claims.retain(|c| c.monitor != new.monitor);
        claims.push(new);
        // Saved before the change, so a crash in between can still undo it.
        crate::config::save_json(CLAIMS_FILE, &claims);
    }
    let free_opposite = crate::shell::taskbar::explorer_rect_on(monitor).is_some_and(|(e, _)| e != edge);
    let want = with_band(monitor, work, edge, thickness, free_opposite);
    if work_area(monitor) != Some(want) {
        set_work_area(want);
    }
}

fn give_back(c: Claim) {
    let [left, top, right, bottom] = c.monitor;
    let Some(work) = work_area(RECT { left, top, right, bottom }) else { return };
    let want = without_band(work, c);
    if want != work {
        set_work_area(want);
    }
}

/// True when the `reserved` pixels on a taskbar's edge can only be that taskbar's, `bar`
/// pixels tall. More than that means another appbar shares the edge: it is left alone.
fn is_only_the_taskbar(reserved: i32, bar: i32) -> bool {
    reserved > 0 && reserved <= bar + 2
}

/// Frees the room still reserved for Explorer's hidden bars on monitors where no dock
/// reserves space. Does nothing unless SuiDock has the taskbar hidden.
pub fn free_taskbar_bands() {
    if !crate::shell::taskbar::is_hidden() {
        return;
    }
    let claims: Vec<Claim> = crate::config::load_json(CLAIMS_FILE);
    for (monitor, edge, bar) in crate::shell::taskbar::reserved_bands() {
        if claims.iter().any(|c| c.monitor == key(monitor) && c.thickness > 0) {
            continue;
        }
        let Some(work) = work_area(monitor) else { continue };
        let reserved = match edge {
            Edge::Top => work.top - monitor.top,
            Edge::Bottom => monitor.bottom - work.bottom,
        };
        if is_only_the_taskbar(reserved, bar) {
            claim(edge, monitor, 0);
        }
    }
}

/// Gives back the band a dock claimed on `monitor`, if any (auto-hide, floating, monitor
/// removed). An empty claim stays until `unclaim_all`: Explorer's bar is still hidden.
pub fn unclaim(monitor: RECT) {
    let mut claims: Vec<Claim> = crate::config::load_json(CLAIMS_FILE);
    let Some(i) = claims.iter().position(|c| c.monitor == key(monitor) && c.thickness > 0) else { return };
    give_back(claims.remove(i));
    crate::config::save_json(CLAIMS_FILE, &claims);
}

/// Gives back every claimed band (quit, crash, `--restore`).
pub fn unclaim_all() {
    let claims: Vec<Claim> = crate::config::load_json(CLAIMS_FILE);
    if claims.is_empty() {
        return;
    }
    claims.into_iter().for_each(give_back);
    crate::config::save_json(CLAIMS_FILE, &Vec::<Claim>::new());
}

/// Gives the reserved space back (auto-hide mode keeps the registration only).
pub fn release(hwnd: HWND, edge: Edge, monitor: RECT) {
    let mut abd = data(hwnd);
    abd.uEdge = edge_code(edge);
    abd.rc = monitor;
    place(&mut abd.rc, edge, 0);
    send(ABM_SETPOS, &mut abd);
}

pub fn set_autohide(hwnd: HWND, edge: Edge, monitor: RECT, on: bool) -> bool {
    let mut abd = data(hwnd);
    abd.uEdge = edge_code(edge);
    abd.rc = monitor;
    abd.lParam = LPARAM(on as isize);
    send(ABM_SETAUTOHIDEBAREX, &mut abd) != 0
}

pub fn activated(hwnd: HWND) {
    let mut abd = data(hwnd);
    send(ABM_ACTIVATE, &mut abd);
}

pub fn window_pos_changed(hwnd: HWND) {
    let mut abd = data(hwnd);
    send(ABM_WINDOWPOSCHANGED, &mut abd);
}

pub fn place(rc: &mut RECT, edge: Edge, thickness: i32) {
    match edge {
        Edge::Bottom => rc.top = rc.bottom - thickness,
        Edge::Top => rc.bottom = rc.top + thickness,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_on_edges() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let mut r = mon;
        place(&mut r, Edge::Bottom, 64);
        assert_eq!((r.top, r.bottom), (1016, 1080));
        let mut r = mon;
        place(&mut r, Edge::Top, 64);
        assert_eq!((r.top, r.bottom), (0, 64));
    }

    fn rc(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn band_follows_the_dock_size_in_both_directions() {
        let mon = rc(1920, 20, 3840, 1100);
        // Untouched work area, then Medium -> Large -> Small.
        let mut work = mon;
        for t in [64, 76, 52] {
            work = with_band(mon, work, Edge::Top, t, false);
            assert_eq!(work, rc(1920, 20 + t, 3840, 1100));
        }
    }

    #[test]
    fn band_keeps_other_sides_unless_the_opposite_one_is_dead() {
        let mon = rc(0, 0, 1920, 1080);
        let work = rc(40, 0, 1920, 1032);
        assert_eq!(with_band(mon, work, Edge::Top, 64, false), rc(40, 64, 1920, 1032));
        assert_eq!(with_band(mon, work, Edge::Top, 64, true), rc(40, 64, 1920, 1080));
        assert_eq!(with_band(mon, mon, Edge::Bottom, 76, false), rc(0, 0, 1920, 1004));
    }

    #[test]
    fn only_our_own_band_is_given_back() {
        let top = Claim { monitor: [-1080, -851, 0, 1709], top: true, thickness: 64, ..Claim::default() };
        assert_eq!(without_band(rc(-1080, -787, 0, 1709), top), rc(-1080, -851, 0, 1709));
        // Someone else moved that side since: leave it.
        assert_eq!(without_band(rc(-1080, -700, 0, 1709), top), rc(-1080, -700, 0, 1709));
        let bottom = Claim { monitor: [0, 0, 1920, 1080], top: false, thickness: 52, ..Claim::default() };
        assert_eq!(without_band(rc(0, 0, 1920, 1028), bottom), rc(0, 0, 1920, 1080));
    }

    #[test]
    fn giving_back_restores_the_taskbar_band() {
        let mon = rc(0, 0, 1920, 1080);
        // Only the taskbar's band was freed.
        let freed = Claim { monitor: [0, 0, 1920, 1080], top: true, thickness: 0, bar_top: true, bar: 32 };
        assert_eq!(without_band(mon, freed), rc(0, 32, 1920, 1080));
        // A dock at the bottom had freed a taskbar at the top.
        let dock = Claim { monitor: [0, 0, 1920, 1080], top: false, thickness: 64, bar_top: true, bar: 32 };
        assert_eq!(without_band(rc(0, 0, 1920, 1016), dock), rc(0, 32, 1920, 1080));
        // Same edge: the dock's band goes and the taskbar's returns.
        let same = Claim { monitor: [0, 0, 1920, 1080], top: false, thickness: 64, bar_top: false, bar: 48 };
        assert_eq!(without_band(rc(0, 0, 1920, 1016), same), rc(0, 0, 1920, 1032));
        // Already restored by the shell: nothing is added twice.
        assert_eq!(without_band(rc(0, 32, 1920, 1080), freed), rc(0, 32, 1920, 1080));
    }

    #[test]
    fn another_appbar_on_the_taskbar_edge_is_left_alone() {
        assert!(is_only_the_taskbar(32, 32) && is_only_the_taskbar(48, 48));
        assert!(!is_only_the_taskbar(0, 32));
        assert!(!is_only_the_taskbar(72, 32));
    }

    #[test]
    fn claims_saved_by_an_older_version_restore_nothing_extra() {
        let c: Claim = serde_json::from_str(r#"{"monitor":[0,0,1920,1080],"top":false,"thickness":52}"#).unwrap();
        assert_eq!((c.bar, without_band(rc(0, 0, 1920, 1028), c)), (0, rc(0, 0, 1920, 1080)));
    }
}
