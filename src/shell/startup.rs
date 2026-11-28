//! "Start with Windows": the per-user Run entry, the same one the installer writes. It is the
//! only record of the choice, so the switch always shows what Windows will really do.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
/// Where Task Manager and Settings record that a Run entry is switched off.
const APPROVED_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const VALUE: PCWSTR = w!("SuiDock");

/// True when Windows will start SuiDock at sign-in.
pub fn enabled() -> bool {
    let registered = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE, RRF_RT_REG_SZ, None, None, None) } == ERROR_SUCCESS;
    let mut state = [0u8; 12];
    let mut size = state.len() as u32;
    let read = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, APPROVED_KEY, VALUE, RRF_RT_REG_BINARY, None, Some(state.as_mut_ptr() as *mut _), Some(&mut size))
    };
    registered && !(read == ERROR_SUCCESS && switched_off(&state[..(size as usize).min(state.len())]))
}

/// A `StartupApproved` record: an odd first byte means switched off.
fn switched_off(state: &[u8]) -> bool {
    state.first().is_some_and(|b| b & 1 == 1)
}

/// The command Windows runs: quoted, so a path with spaces stays one program.
fn command(exe: &str) -> Vec<u16> {
    format!("\"{exe}\"").encode_utf16().chain(Some(0)).collect()
}

fn check(result: WIN32_ERROR) -> Result<(), String> {
    // Deleting what is not there is what was asked for.
    if result == ERROR_SUCCESS || result == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!("registry error {}", result.0))
    }
}

/// Registers or removes the sign-in entry for the running executable.
pub fn set(on: bool) -> Result<(), String> {
    if !on {
        return check(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE) });
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_str().ok_or("the program's path is not valid text")?;
    let data = command(exe);
    let size = (data.len() * std::mem::size_of::<u16>()) as u32;
    check(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE, REG_SZ.0, Some(data.as_ptr() as *const _), size) })?;
    // An earlier "off" from Task Manager would keep overriding the new entry.
    check(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED_KEY, VALUE) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_manager_can_switch_the_entry_off() {
        assert!(!switched_off(&[2, 0, 0, 0]));
        assert!(!switched_off(&[6, 0, 0, 0]));
        assert!(switched_off(&[3, 0, 0, 0]));
        assert!(!switched_off(&[]));
    }

    #[test]
    fn the_command_is_quoted_and_terminated() {
        let c = command(r"C:\Program Files\SuiDock\SuiDock.exe");
        assert_eq!(c.last(), Some(&0));
        assert_eq!(String::from_utf16_lossy(&c[..c.len() - 1]), "\"C:\\Program Files\\SuiDock\\SuiDock.exe\"");
    }
}
