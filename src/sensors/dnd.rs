//! Do not disturb. Windows has no public API for it: this is the quiet-hours COM
//! server its own notification center talks to. Every call here goes to another
//! process, so make them from a worker thread.

use windows::core::{w, GUID, PCWSTR, PWSTR};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED};
use windows_core::{IUnknown, IUnknown_Vtbl, HRESULT};

const CLSID_QUIET_HOURS: GUID = GUID::from_u128(0xf53321fa_34f8_4b7f_b9a3_361877cb94cf);
/// The profile with nothing held back: Do not disturb is off.
const OFF: &str = "Microsoft.QuietHoursProfile.Unrestricted";

#[windows_core::interface("6bff4732-81ec-4ffb-ae67-b6c1bc29631f")]
unsafe trait IQuietHoursSettings: IUnknown {
    unsafe fn selected_profile(&self, id: *mut PWSTR) -> HRESULT;
    unsafe fn set_selected_profile(&self, id: PCWSTR) -> HRESULT;
}

/// Runs `f` against the server on this thread; None when Windows does not offer it.
fn with<T>(f: impl FnOnce(&IQuietHoursSettings) -> Option<T>) -> Option<T> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let out = CoCreateInstance::<_, IQuietHoursSettings>(&CLSID_QUIET_HOURS, None, CLSCTX_LOCAL_SERVER).ok().and_then(|q| f(&q));
        if init.is_ok() {
            CoUninitialize();
        }
        out
    }
}

fn read(q: &IQuietHoursSettings) -> Option<bool> {
    unsafe {
        let mut id = PWSTR::null();
        if q.selected_profile(&mut id).is_err() || id.is_null() {
            return None;
        }
        let on = id.to_string().ok().map(|s| is_on(&s));
        CoTaskMemFree(Some(id.0 as *const _));
        on
    }
}

/// Priority only and Alarms only both hold notifications back.
fn is_on(profile: &str) -> bool {
    profile != OFF
}

/// Whether Do not disturb is on.
pub fn get() -> Option<bool> {
    with(read)
}

/// Turns it on (Windows 11's "priority only") or off, and returns what Windows reports after.
pub fn set(on: bool) -> Option<bool> {
    with(|q| {
        let profile = if on { w!("Microsoft.QuietHoursProfile.PriorityOnly") } else { w!("Microsoft.QuietHoursProfile.Unrestricted") };
        unsafe { q.set_selected_profile(profile) }.ok().ok()?;
        read(q)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profile_but_unrestricted_is_on() {
        assert!(!is_on(OFF));
        assert!(is_on("Microsoft.QuietHoursProfile.PriorityOnly"));
        assert!(is_on("Microsoft.QuietHoursProfile.AlarmsOnly"));
    }

    /// Reads this PC's real state; changes nothing.
    #[test]
    #[ignore]
    fn dnd_on_this_pc() {
        println!("do not disturb: {:?}", get());
    }
}
