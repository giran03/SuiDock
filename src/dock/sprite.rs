//! The icon or widget picked up from the dock: its picture in a window of its own, trailing
//! the pointer on a damped spring and coming to rest centred on it. The picture is drawn once
//! and then only moved, and the timer runs only while it is moving. Let go, it springs to where
//! it belongs and goes away; until then whoever owns it leaves it undrawn (see `carries`).

use std::cell::RefCell;
use std::time::Instant;

use windows::core::{w, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::Spring;
use crate::app;
use crate::render::{Canvas, Gpu, Rect, Surface};

const T_MOVE: usize = 1;
/// (response, damping ratio) of the spring: trailing the pointer, a little loose, and the way
/// back, which overshoots less.
const HELD: (f32, f32) = (0.22, 0.72);
const LET_GO: (f32, f32) = (0.3, 0.82);

/// Where the picture's top-left is on its way to.
#[derive(Clone, Copy)]
struct Trail {
    x: Spring,
    y: Spring,
    /// When the springs were last advanced.
    last: Instant,
}

impl Trail {
    fn new(at: (i32, i32), now: Instant) -> Trail {
        let spring = |v: i32| Spring::new(v as f32, HELD.0, HELD.1);
        Trail { x: spring(at.0), y: spring(at.1), last: now }
    }

    fn aim(&mut self, to: (i32, i32)) {
        self.x.set(to.0 as f32);
        self.y.set(to.1 as f32);
    }

    /// Advances to `now`: where it is, and whether it is still moving.
    fn advance(&mut self, now: Instant) -> ((i32, i32), bool) {
        let dt = now.duration_since(self.last).as_secs_f32();
        self.last = now;
        // Half a pixel, at a speed nobody sees.
        let moving = self.x.step_with(dt, 0.5, 8.0) | self.y.step_with(dt, 0.5, 8.0);
        ((self.x.value.round() as i32, self.y.value.round() as i32), moving)
    }
}

struct Sprite {
    hwnd: HWND,
    surface: Surface,
    /// The dock it was picked up from, and what on it: a kind of thing and its id.
    owner: isize,
    tag: char,
    key: String,
    size: (i32, i32),
    /// Top-left, screen pixels.
    at: (i32, i32),
    /// Where its centre was picked up.
    home: (i32, i32),
    trail: Trail,
    /// The timer is on: the picture has not come to rest.
    ticking: bool,
    /// Let go of: it goes away where it comes to rest.
    leaving: bool,
    /// Windows "Animation effects".
    animate: bool,
}

thread_local! {
    static SPRITE: RefCell<Option<Sprite>> = const { RefCell::new(None) };
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_TIMER if wp.0 == T_MOVE => {
            tick();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn cursor() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok()?;
    Some((p.x, p.y))
}

/// Top-left of a picture of `size` centred on `at`.
fn centred(at: (i32, i32), size: (i32, i32)) -> (i32, i32) {
    (at.0 - size.0 / 2, at.1 - size.1 / 2)
}

fn window() -> Result<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let class = w!("SuiDock.Sprite");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: inst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(inst.into()),
            None,
        )
    }
}

fn place(hwnd: HWND, at: (i32, i32)) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), at.0, at.1, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// Picks up `tag`/`key` of the dock `owner`: a picture `w` by `h` DIPs, drawn by `draw`, whose
/// centre came from screen point `home`.
#[allow(clippy::too_many_arguments)]
pub fn lift(gpu: &Gpu, owner: HWND, tag: char, key: &str, (w, h): (f32, f32), scale: f32, home: (i32, i32), draw: impl FnOnce(&mut Canvas, Rect)) {
    end();
    let size = ((w * scale).ceil() as i32, (h * scale).ceil() as i32);
    // It starts where it was and springs out to the pointer.
    let at = centred(home, size);
    let made = window().and_then(|hwnd| {
        unsafe {
            let _ = SetWindowPos(hwnd, None, at.0, at.1, size.0, size.1, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        let mut surface = Surface::new(gpu, hwnd, size.0 as u32, size.1 as u32, scale * 96.0).inspect_err(|_| unsafe {
            let _ = DestroyWindow(hwnd);
        })?;
        let mut cv = surface.begin(gpu, None);
        draw(&mut cv, Rect::new(0.0, 0.0, w, h));
        drop(cv);
        surface.end(gpu).inspect_err(|_| unsafe {
            let _ = DestroyWindow(hwnd);
        })?;
        Ok((hwnd, surface))
    });
    match made {
        Ok((hwnd, surface)) => {
            place(hwnd, at);
            let trail = Trail::new(at, Instant::now());
            let animate = crate::sys::animations_enabled();
            let sprite = Sprite { hwnd, surface, owner: owner.0 as isize, tag, key: key.to_string(), size, at, home, trail, ticking: false, leaving: false, animate };
            SPRITE.with(|s| *s.borrow_mut() = Some(sprite));
            follow();
        }
        Err(e) => crate::log(&format!("drag picture: {e}")),
    }
}

/// Has the picture head for the pointer.
pub fn follow() {
    let Some(p) = cursor() else { return };
    drive(|s| {
        if !s.leaving {
            s.trail.aim(centred(p, s.size));
        }
    });
}

/// Sends the picture's centre to screen point `to`, or back where it came from.
pub fn release(to: Option<(i32, i32)>) {
    if !crate::sys::animations_enabled() {
        return end();
    }
    drive(|s| {
        if s.leaving {
            return;
        }
        s.leaving = true;
        s.trail.x.tune(LET_GO.0, LET_GO.1);
        s.trail.y.tune(LET_GO.0, LET_GO.1);
        s.trail.aim(centred(to.unwrap_or(s.home), s.size));
    });
}

fn tick() {
    drive(|_| {});
}

/// What moving the picture leaves to be done with its window.
enum Then {
    Stay,
    Start,
    Stop,
    End,
}

/// Retargets with `aim`, advances the spring and moves the window. Pointer moves and the timer
/// both come here, so a fast mouse moves it more often than the timer alone would.
fn drive(aim: impl FnOnce(&mut Sprite)) {
    let step = SPRITE.with(|s| {
        let mut s = s.borrow_mut();
        let s = s.as_mut()?;
        aim(s);
        let now = Instant::now();
        let (at, moving) = if !s.animate {
            ((s.trail.x.target as i32, s.trail.y.target as i32), false)
        } else {
            // Time spent at rest is not motion.
            if !s.ticking {
                s.trail.last = now;
            }
            let (at, moving) = s.trail.advance(now);
            // Just retargeted from rest, it has not moved yet but has somewhere to go.
            let off = !s.trail.x.is_resting_with(0.5, 8.0) || !s.trail.y.is_resting_with(0.5, 8.0);
            (at, moving || off)
        };
        let then = match (moving, s.ticking) {
            (true, false) => Then::Start,
            (true, true) => Then::Stay,
            (false, _) if s.leaving => Then::End,
            (false, true) => Then::Stop,
            (false, false) => Then::Stay,
        };
        s.ticking = moving;
        let moved = at != s.at;
        s.at = at;
        Some((s.hwnd, moved.then_some(at), then))
    });
    // Outside the borrow: moving a window calls back into its procedure.
    let Some((hwnd, at, then)) = step else { return };
    if let Some(at) = at {
        place(hwnd, at);
    }
    match then {
        Then::Stay => {}
        Then::Start => {
            if unsafe { SetTimer(Some(hwnd), T_MOVE, 10, None) } == 0 {
                end();
            }
        }
        Then::Stop => unsafe {
            let _ = KillTimer(Some(hwnd), T_MOVE);
        },
        Then::End => end(),
    }
}

/// Removes the picture at once, and has the docks draw what it showed again.
pub fn end() {
    let Some(mut s) = SPRITE.with(|s| s.borrow_mut().take()) else { return };
    s.surface.detach();
    unsafe {
        let _ = DestroyWindow(s.hwnd);
    }
    app::defer(|| {
        app::with(|a| {
            a.dock.dirty();
            a.extra.iter_mut().for_each(crate::dock::Dock::dirty);
        });
    });
}

/// Whether `tag`/`key` of the dock `owner` is picked up, so is not to be drawn there.
pub fn carries(owner: HWND, tag: char, key: &str) -> bool {
    SPRITE.with(|s| s.borrow().as_ref().is_some_and(|s| s.owner == owner.0 as isize && s.tag == tag && s.key == key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_is_centred_on_the_pointer() {
        assert_eq!(centred((100, 200), (48, 48)), (76, 176));
        assert_eq!(centred((-1900, 10), (221, 40)), (-2010, -10));
    }

    #[test]
    fn the_picture_trails_its_target_and_comes_to_rest_on_it() {
        let mut now = Instant::now();
        let mut trail = Trail::new((0, 0), now);
        trail.aim((300, -100));
        let frame = std::time::Duration::from_millis(16);
        now += frame;
        let (at, moving) = trail.advance(now);
        assert!(moving && at.0 > 0 && at.0 < 150, "jumped or stuck: {at:?}");
        for _ in 0..200 {
            now += frame;
            if let (at, false) = trail.advance(now) {
                assert_eq!(at, (300, -100));
                return;
            }
        }
        panic!("never came to rest");
    }
}
