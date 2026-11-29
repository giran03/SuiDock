//! UI Automation (Narrator) provider for the dock window and its visible widgets.
//! Handles `WM_GETOBJECT` (`UiaRootObjectId`) and raises automation focus events only when
//! `UiaClientsAreListening()` is true, so there is zero overhead when Narrator is off.

#![allow(non_upper_case_globals)]

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows_core::{implement, IUnknown, Interface, Result, BSTR};

use crate::app;
use crate::render::Pt;
use crate::widgets::Btn;

#[derive(Clone, Debug)]
pub struct UiaItem {
    pub zone: usize,
    pub idx: usize,
    pub name: &'static str,
    pub screen_rect: RECT,
    pub center_dip: Pt,
}

pub fn clients_listening() -> bool {
    unsafe { UiaClientsAreListening().as_bool() }
}

#[derive(Default)]
struct Snapshot {
    items: Vec<UiaItem>,
    focused: Option<(usize, usize)>,
    window_rect: RECT,
}

thread_local! {
    static SNAPSHOTS: RefCell<HashMap<isize, Snapshot>> = RefCell::new(HashMap::new());
}

pub fn runtime_id_for(zone: usize, idx: usize) -> [i32; 2] {
    [42, ((zone as i32) << 16) | (idx as i32 & 0xffff)]
}

fn make_runtime_id(ids: &[i32]) -> Result<*mut SAFEARRAY> {
    unsafe {
        let sa = SafeArrayCreateVector(VT_I4, 0, ids.len() as u32);
        if sa.is_null() {
            return Err(windows::core::Error::from_win32());
        }
        for (i, v) in ids.iter().enumerate() {
            let idx = i as i32;
            let _ = SafeArrayPutElement(sa, &idx, v as *const i32 as *const _);
        }
        Ok(sa)
    }
}

pub fn update_snapshot(hwnd: HWND, window_rect: RECT, items: Vec<UiaItem>, focused: Option<(usize, usize)>) {
    SNAPSHOTS.with(|s| {
        s.borrow_mut().insert(hwnd.0 as isize, Snapshot { items, focused, window_rect });
    });
}

pub fn remove_snapshot(hwnd: HWND) {
    SNAPSHOTS.with(|s| {
        s.borrow_mut().remove(&(hwnd.0 as isize));
    });
}

fn with_snap<R>(hwnd: HWND, f: impl FnOnce(&Snapshot) -> R) -> Option<R> {
    SNAPSHOTS.with(|s| s.borrow().get(&(hwnd.0 as isize)).map(f))
}

fn uia_rect(r: RECT) -> UiaRect {
    UiaRect {
        left: r.left as f64,
        top: r.top as f64,
        width: (r.right - r.left).max(0) as f64,
        height: (r.bottom - r.top).max(0) as f64,
    }
}

pub fn handle_get_object(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if lp.0 as i32 != UiaRootObjectId {
        return None;
    }
    let root: IRawElementProviderSimple = DockProvider { hwnd }.into();
    Some(unsafe { UiaReturnRawElementProvider(hwnd, wp, lp, &root) })
}

pub fn notify_focus(hwnd: HWND, zone: usize, idx: usize) {
    unsafe {
        if !UiaClientsAreListening().as_bool() {
            return;
        }
        let item: IRawElementProviderSimple = ItemProvider { hwnd, zone, idx }.into();
        let _ = UiaRaiseAutomationEvent(&item, UIA_AutomationFocusChangedEventId);
    }
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragmentRoot)]
struct DockProvider {
    hwnd: HWND,
}

impl IRawElementProviderSimple_Impl for DockProvider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_ProviderOwnsSetFocus)
    }

    fn GetPatternProvider(&self, _patternid: UIA_PATTERN_ID) -> Result<IUnknown> {
        Err(windows_core::Error::empty())
    }

    fn GetPropertyValue(&self, propertyid: UIA_PROPERTY_ID) -> Result<VARIANT> {
        match propertyid {
            UIA_ControlTypePropertyId => Ok(VARIANT::from(UIA_ToolBarControlTypeId.0)),
            UIA_NamePropertyId => Ok(VARIANT::from("SuiDock")),
            UIA_IsKeyboardFocusablePropertyId => Ok(VARIANT::from(true)),
            _ => Ok(VARIANT::default()),
        }
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        unsafe { UiaHostProviderFromHwnd(self.hwnd) }
    }
}

impl IRawElementProviderFragment_Impl for DockProvider_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let pick = match direction {
            NavigateDirection_FirstChild => with_snap(self.hwnd, |s| s.items.first().map(|i| (i.zone, i.idx))).flatten(),
            NavigateDirection_LastChild => with_snap(self.hwnd, |s| s.items.last().map(|i| (i.zone, i.idx))).flatten(),
            _ => None,
        };
        match pick {
            Some((zone, idx)) => Ok(ItemProvider { hwnd: self.hwnd, zone, idx }.into()),
            None => Err(windows::core::Error::empty()),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        make_runtime_id(&[42, -1])
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(uia_rect(with_snap(self.hwnd, |s| s.window_rect).unwrap_or_default()))
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(DockProvider { hwnd: self.hwnd }.into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for DockProvider_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let (px, py) = (x.round() as i32, y.round() as i32);
        let found = with_snap(self.hwnd, |s| {
            s.items
                .iter()
                .find(|i| px >= i.screen_rect.left && px < i.screen_rect.right && py >= i.screen_rect.top && py < i.screen_rect.bottom)
                .map(|i| (i.zone, i.idx))
        })
        .flatten();
        match found {
            Some((zone, idx)) => Ok(ItemProvider { hwnd: self.hwnd, zone, idx }.into()),
            None => Err(windows::core::Error::empty()),
        }
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let found = with_snap(self.hwnd, |s| s.focused).flatten();
        match found {
            Some((zone, idx)) => Ok(ItemProvider { hwnd: self.hwnd, zone, idx }.into()),
            None => Err(windows::core::Error::empty()),
        }
    }
}

#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IInvokeProvider)]
struct ItemProvider {
    hwnd: HWND,
    zone: usize,
    idx: usize,
}

impl IRawElementProviderSimple_Impl for ItemProvider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_ProviderOwnsSetFocus)
    }

    fn GetPatternProvider(&self, patternid: UIA_PATTERN_ID) -> Result<IUnknown> {
        if patternid == UIA_InvokePatternId {
            let inv: IInvokeProvider = ItemProvider { hwnd: self.hwnd, zone: self.zone, idx: self.idx }.into();
            Ok(inv.into())
        } else {
            Err(windows_core::Error::empty())
        }
    }

    fn GetPropertyValue(&self, propertyid: UIA_PROPERTY_ID) -> Result<VARIANT> {
        match propertyid {
            UIA_ControlTypePropertyId => Ok(VARIANT::from(UIA_ButtonControlTypeId.0)),
            UIA_NamePropertyId => {
                let name = with_snap(self.hwnd, |s| {
                    s.items.iter().find(|i| i.zone == self.zone && i.idx == self.idx).map(|i| i.name)
                })
                .flatten()
                .unwrap_or("Dock item");
                Ok(VARIANT::from(BSTR::from(name)))
            }
            UIA_IsKeyboardFocusablePropertyId => Ok(VARIANT::from(true)),
            UIA_HasKeyboardFocusPropertyId => {
                let has = with_snap(self.hwnd, |s| s.focused == Some((self.zone, self.idx))).unwrap_or(false);
                Ok(VARIANT::from(has))
            }
            _ => Ok(VARIANT::default()),
        }
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        Err(windows::core::Error::empty())
    }
}

impl IRawElementProviderFragment_Impl for ItemProvider_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        match direction {
            NavigateDirection_Parent => {
                let root: IRawElementProviderFragmentRoot = DockProvider { hwnd: self.hwnd }.into();
                root.cast()
            }
            NavigateDirection_NextSibling | NavigateDirection_PreviousSibling => {
                let next = with_snap(self.hwnd, |s| {
                    let pos = s.items.iter().position(|i| i.zone == self.zone && i.idx == self.idx)?;
                    if direction == NavigateDirection_NextSibling {
                        s.items.get(pos + 1).map(|i| (i.zone, i.idx))
                    } else {
                        pos.checked_sub(1).and_then(|p| s.items.get(p)).map(|i| (i.zone, i.idx))
                    }
                })
                .flatten();
                match next {
                    Some((zone, idx)) => Ok(ItemProvider { hwnd: self.hwnd, zone, idx }.into()),
                    None => Err(windows::core::Error::empty()),
                }
            }
            _ => Err(windows::core::Error::empty()),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        make_runtime_id(&runtime_id_for(self.zone, self.idx))
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let r = with_snap(self.hwnd, |s| {
            s.items.iter().find(|i| i.zone == self.zone && i.idx == self.idx).map(|i| i.screen_rect)
        })
        .flatten()
        .unwrap_or_default();
        Ok(uia_rect(r))
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        let hwnd = self.hwnd;
        let (zone, idx) = (self.zone, self.idx);
        app::defer(move || {
            app::with(|a| {
                let d = if a.dock.hwnd == hwnd { Some(&mut a.dock) } else { a.extra.iter_mut().find(|d| d.hwnd == hwnd) };
                if let Some(d) = d {
                    d.set_uia_focus(zone, idx);
                }
            });
        });
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(DockProvider { hwnd: self.hwnd }.into())
    }
}

impl IInvokeProvider_Impl for ItemProvider_Impl {
    fn Invoke(&self) -> Result<()> {
        let hwnd = self.hwnd;
        let center = with_snap(self.hwnd, |s| {
            s.items.iter().find(|i| i.zone == self.zone && i.idx == self.idx).map(|i| i.center_dip)
        })
        .flatten();
        if let Some(pt) = center {
            app::defer(move || {
                app::with(|a| {
                    let gpu = &a.gpu;
                    let cfg = &a.cfg;
                    let d = if a.dock.hwnd == hwnd { Some(&mut a.dock) } else { a.extra.iter_mut().find(|d| d.hwnd == hwnd) };
                    if let Some(d) = d {
                        d.invoke_at(pt, Btn::Left, cfg);
                    }
                    let _ = gpu;
                });
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_id_and_snapshot_lookup() {
        assert_eq!(runtime_id_for(1, 3), [42, (1 << 16) | 3]);
        let h = HWND(1234 as *mut _);
        update_snapshot(
            h,
            RECT { left: 0, top: 1000, right: 1920, bottom: 1080 },
            vec![UiaItem {
                zone: 0,
                idx: 0,
                name: "Start",
                screen_rect: RECT { left: 10, top: 1010, right: 50, bottom: 1070 },
                center_dip: Pt { x: 30.0, y: 40.0 },
            }],
            Some((0, 0)),
        );
        assert_eq!(with_snap(h, |s| s.items.len()), Some(1));
        remove_snapshot(h);
        assert_eq!(with_snap(h, |s| s.items.len()), None);
    }
}
