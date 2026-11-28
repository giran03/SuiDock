//! OLE drop target on the dock: dropping files on an app opens them with that app, and
//! hovering a running app for 600 ms during any drag activates it (drag-to-switch).
//!
//! The Apps widget shares its cell layout (screen px) through `Shared`; the target reads it
//! on every DragOver and writes `hot` back so the widget can highlight the cell.
//! `register` is called from `Apps::attach`; the lead calls `stop()` at shutdown (before the
//! dock window is destroyed). One target per dock window: re-registering the same window
//! only swaps the layout it reads.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use windows::core::{implement, Ref};
use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY,
    DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use crate::app;
use crate::shell::launch;

/// Hover time over a running app before it is brought to the front.
const SWITCH_MS: u32 = 600;

/// One app cell as the drop target sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    /// Screen rectangle, physical px.
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    /// Window to activate on hover (0 when the app is not running).
    pub win: isize,
    /// Executable that receives dropped files (empty: dropping is refused, e.g. packaged apps).
    pub exe: String,
}

impl Target {
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

#[derive(Debug, Default)]
pub struct Layout {
    pub targets: Vec<Target>,
    /// Cell under a drag, for the widget's highlight.
    pub hot: Option<usize>,
}

pub type Shared = Rc<RefCell<Layout>>;

/// Command line for dropped paths: each quoted with CommandLineToArgvW escaping.
pub fn quote_args(paths: &[String]) -> String {
    paths.iter().map(|p| quote(p)).collect::<Vec<_>>().join(" ")
}

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for ch in s.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            c => {
                out.extend(std::iter::repeat_n('\\', slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    // Backslashes before the closing quote must be doubled.
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// Effect to report: copy only for files over an app that accepts them.
fn effect(has_files: bool, t: Option<&Target>) -> DROPEFFECT {
    match t {
        Some(t) if has_files && !t.exe.is_empty() => DROPEFFECT_COPY,
        _ => DROPEFFECT_NONE,
    }
}

fn hdrop_format() -> FORMATETC {
    FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}

fn has_files(data: &IDataObject) -> bool {
    let f = hdrop_format();
    unsafe { data.QueryGetData(&f).is_ok() }
}

fn dropped_paths(data: &IDataObject) -> Vec<String> {
    let f = hdrop_format();
    let mut out = Vec::new();
    unsafe {
        let Ok(mut medium) = data.GetData(&f) else { return out };
        let hdrop = HDROP(medium.u.hGlobal.0);
        let n = DragQueryFileW(hdrop, u32::MAX, None);
        for i in 0..n {
            let len = DragQueryFileW(hdrop, i, None) as usize;
            let mut buf = vec![0u16; len + 1];
            let got = DragQueryFileW(hdrop, i, Some(&mut buf)) as usize;
            out.push(String::from_utf16_lossy(&buf[..got.min(len)]));
        }
        ReleaseStgMedium(&mut medium);
    }
    out
}

// ---- drag-to-switch timer ------------------------------------------------------------------

thread_local! {
    static TIMER: Cell<usize> = const { Cell::new(0) };
    static PENDING: Cell<isize> = const { Cell::new(0) };
}

unsafe extern "system" fn on_timer(_h: HWND, _m: u32, _id: usize, _t: u32) {
    let win = PENDING.with(|p| p.replace(0));
    cancel_switch();
    if win != 0 {
        app::defer(move || launch::activate(win));
        app::redraw();
    }
}

fn arm_switch(win: isize) {
    cancel_switch();
    PENDING.with(|p| p.set(win));
    let id = unsafe { SetTimer(None, 0, SWITCH_MS, Some(on_timer)) };
    TIMER.with(|t| t.set(id));
}

fn cancel_switch() {
    let id = TIMER.with(|t| t.replace(0));
    if id != 0 {
        unsafe {
            let _ = KillTimer(None, id);
        }
    }
}

// ---- IDropTarget ---------------------------------------------------------------------------

#[implement(IDropTarget)]
struct DropTarget {
    slot: Rc<RefCell<Shared>>,
    files: Cell<bool>,
}

impl DropTarget {
    /// Updates the hot cell for a pointer position; returns the target under it.
    fn track(&self, pt: &POINTL) -> Option<Target> {
        let shared = self.slot.borrow().clone();
        let mut l = shared.borrow_mut();
        let idx = l.targets.iter().position(|t| t.contains(pt.x, pt.y));
        if idx != l.hot {
            l.hot = idx;
            cancel_switch();
            if let Some(t) = idx.map(|i| &l.targets[i]).filter(|t| t.win != 0) {
                arm_switch(t.win);
            }
            app::redraw();
        }
        idx.map(|i| l.targets[i].clone())
    }

    fn leave(&self) {
        cancel_switch();
        PENDING.with(|p| p.set(0));
        let shared = self.slot.borrow().clone();
        let mut l = shared.borrow_mut();
        if l.hot.take().is_some() {
            app::redraw();
        }
    }
}

fn set_effect(out: *mut DROPEFFECT, e: DROPEFFECT) {
    if let Some(p) = unsafe { out.as_mut() } {
        *p = e;
    }
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(&self, data: Ref<'_, IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> windows::core::Result<()> {
        crate::shell::guard::contain("drag and drop", || {
            self.files.set(data.as_ref().is_some_and(has_files));
            let t = self.track(pt);
            set_effect(out, effect(self.files.get(), t.as_ref()));
        });
        Ok(())
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> windows::core::Result<()> {
        crate::shell::guard::contain("drag and drop", || {
            let t = self.track(pt);
            set_effect(out, effect(self.files.get(), t.as_ref()));
        });
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        crate::shell::guard::contain("drag and drop", || {
            self.leave();
        });
        Ok(())
    }

    fn Drop(&self, data: Ref<'_, IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> windows::core::Result<()> {
        crate::shell::guard::contain("drag and drop", || {
            let t = self.track(pt);
            self.leave();
            let e = effect(self.files.get(), t.as_ref());
            set_effect(out, e);
            if let (Some(t), Some(data)) = (t.filter(|_| e == DROPEFFECT_COPY), data.as_ref()) {
                let paths = dropped_paths(data);
                if !paths.is_empty() {
                    let args = quote_args(&paths);
                    app::defer(move || launch::launch(&t.exe, &args, false));
                    app::redraw();
                }
            }
        });
        Ok(())
    }
}

thread_local! {
    static REGISTERED: RefCell<Vec<(isize, Rc<RefCell<Shared>>)>> = const { RefCell::new(Vec::new()) };
}

/// Makes `hwnd` a drop target reading `layout` (UI thread, OLE initialized).
pub fn register(hwnd: HWND, layout: Shared) {
    let id = hwnd.0 as isize;
    let existing = REGISTERED.with(|r| r.borrow().iter().find(|(h, _)| *h == id).map(|(_, s)| s.clone()));
    if let Some(slot) = existing {
        *slot.borrow_mut() = layout;
        return;
    }
    let slot = Rc::new(RefCell::new(layout));
    let target: IDropTarget = DropTarget { slot: slot.clone(), files: Cell::new(false) }.into();
    match unsafe { RegisterDragDrop(hwnd, &target) } {
        Ok(()) => REGISTERED.with(|r| r.borrow_mut().push((id, slot))),
        Err(e) => crate::log(&format!("drop target: {e}")),
    }
}

/// Revokes every registered drop target. Called by the lead at shutdown.
pub fn stop() {
    cancel_switch();
    let all = REGISTERED.with(|r| std::mem::take(&mut *r.borrow_mut()));
    for (h, _) in all {
        unsafe {
            let _ = RevokeDragDrop(HWND(h as *mut _));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote_args(&["C:\\a b\\c.txt".into()]), "\"C:\\a b\\c.txt\"");
        assert_eq!(quote_args(&["C:\\x".into(), "D:\\".into()]), "\"C:\\x\" \"D:\\\\\"");
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote("a\\\"b"), "\"a\\\\\\\"b\"");
        assert_eq!(quote_args(&[]), "");
    }

    #[test]
    fn effects() {
        let t = Target { exe: "C:\\a.exe".into(), ..Default::default() };
        let uwp = Target::default();
        assert_eq!(effect(true, Some(&t)), DROPEFFECT_COPY);
        assert_eq!(effect(false, Some(&t)), DROPEFFECT_NONE);
        assert_eq!(effect(true, Some(&uwp)), DROPEFFECT_NONE);
        assert_eq!(effect(true, None), DROPEFFECT_NONE);
    }

    #[test]
    fn hit_rect() {
        let t = Target { left: 10, top: 0, right: 20, bottom: 5, ..Default::default() };
        assert!(t.contains(10, 0) && t.contains(19, 4));
        assert!(!t.contains(20, 0) && !t.contains(5, 2));
    }
}
