//! "Start with Windows": registers a per-user Task Scheduler `OnLogon` task with Above Normal
//! priority (4) and zero logon delay so SuiDock starts before Explorer's throttled `Run` queue.
//! Legacy `HKCU\...\Run` entries (e.g. from older versions or the installer) are still detected
//! by `enabled()` and cleaned up whenever `set(...)` is called.

use windows::core::{w, BSTR, Interface, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, S_FALSE, S_OK, VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE, WIN32_ERROR};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ILogonTrigger, IRegisteredTask, ITaskFolder, ITaskService, TaskScheduler,
    TASK_ACTION_EXEC, TASK_CREATE_OR_UPDATE, TASK_INSTANCES_IGNORE_NEW, TASK_LOGON_INTERACTIVE_TOKEN,
    TASK_RUNLEVEL_LUA, TASK_STATE_DISABLED, TASK_TRIGGER_LOGON,
};
use windows::Win32::System::Variant::VARIANT;

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
/// Where Task Manager and Settings record that a Run entry is switched off.
const APPROVED_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const VALUE: PCWSTR = w!("SuiDock");
const TASK_NAME: &str = "SuiDock";
/// Task Scheduler priority 4 = Above Normal (default is 7 = Below Normal).
const STARTUP_TASK_PRIORITY: i32 = 4;

struct ComGuard {
    uninit: bool,
}

impl ComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self { uninit: hr == S_OK || hr == S_FALSE }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// True when Windows will start SuiDock at sign-in.
pub fn enabled() -> bool {
    if task_enabled().unwrap_or(false) {
        return true;
    }
    legacy_run_enabled()
}

fn legacy_run_enabled() -> bool {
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

fn check_reg(result: WIN32_ERROR) -> Result<(), String> {
    // Deleting what is not there is what was asked for.
    if result == ERROR_SUCCESS || result == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!("registry error {}", result.0))
    }
}

fn clear_legacy_run() -> Result<(), String> {
    check_reg(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE) })?;
    check_reg(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED_KEY, VALUE) })
}

fn root_folder() -> Result<(ComGuard, ITaskService, ITaskFolder), String> {
    let guard = ComGuard::init();
    let service: ITaskService = unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("TaskScheduler unavailable: {e}"))?;
    let empty = VARIANT::default();
    unsafe {
        service
            .Connect(&empty, &empty, &empty, &empty)
            .map_err(|e| format!("TaskScheduler connect failed: {e}"))?;
    }
    let folder = unsafe { service.GetFolder(&BSTR::from("\\")) }
        .map_err(|e| format!("TaskScheduler root folder failed: {e}"))?;
    Ok((guard, service, folder))
}

fn task_enabled() -> Result<bool, String> {
    let (_guard, _service, folder) = root_folder()?;
    let task: IRegisteredTask = match unsafe { folder.GetTask(&BSTR::from(TASK_NAME)) } {
        Ok(t) => t,
        Err(_) => return Ok(false),
    };
    let enabled: VARIANT_BOOL = unsafe { task.Enabled() }.map_err(|e| e.to_string())?;
    let state = unsafe { task.State() }.map_err(|e| e.to_string())?;
    Ok(enabled == VARIANT_TRUE && state != TASK_STATE_DISABLED)
}

fn current_user_id() -> Option<String> {
    let user = std::env::var("USERNAME").ok().filter(|s| !s.is_empty())?;
    match std::env::var("USERDOMAIN").ok().filter(|s| !s.is_empty()) {
        Some(domain) => Some(format!("{domain}\\{user}")),
        None => Some(user),
    }
}

fn delete_task(folder: &ITaskFolder) -> Result<(), String> {
    match unsafe { folder.DeleteTask(&BSTR::from(TASK_NAME), 0) } {
        Ok(()) => Ok(()),
        // ERROR_FILE_NOT_FOUND / HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)
        Err(e) if e.code().0 == 0x8007_0002u32 as i32 => Ok(()),
        Err(e) => Err(format!("failed to remove startup task: {e}")),
    }
}

/// Registers or removes the sign-in task for the running executable.
pub fn set(on: bool) -> Result<(), String> {
    let (_guard, service, folder) = root_folder()?;
    if !on {
        delete_task(&folder)?;
        return clear_legacy_run();
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_str = exe.to_str().ok_or("the program's path is not valid text")?;
    let work_dir = exe.parent().and_then(|p| p.to_str()).unwrap_or("");

    unsafe {
        let task = service.NewTask(0).map_err(|e| e.to_string())?;

        let info = task.RegistrationInfo().map_err(|e| e.to_string())?;
        info.SetDescription(&BSTR::from("Start SuiDock at sign-in with priority"))
            .map_err(|e| e.to_string())?;

        let principal = task.Principal().map_err(|e| e.to_string())?;
        principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN).map_err(|e| e.to_string())?;
        principal.SetRunLevel(TASK_RUNLEVEL_LUA).map_err(|e| e.to_string())?;

        let settings = task.Settings().map_err(|e| e.to_string())?;
        settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE).map_err(|e| e.to_string())?;
        settings.SetStopIfGoingOnBatteries(VARIANT_FALSE).map_err(|e| e.to_string())?;
        settings.SetStartWhenAvailable(VARIANT_TRUE).map_err(|e| e.to_string())?;
        settings.SetExecutionTimeLimit(&BSTR::from("PT0S")).map_err(|e| e.to_string())?;
        settings.SetAllowDemandStart(VARIANT_TRUE).map_err(|e| e.to_string())?;
        settings.SetAllowHardTerminate(VARIANT_TRUE).map_err(|e| e.to_string())?;
        settings.SetMultipleInstances(TASK_INSTANCES_IGNORE_NEW).map_err(|e| e.to_string())?;
        settings.SetPriority(STARTUP_TASK_PRIORITY).map_err(|e| e.to_string())?;

        let triggers = task.Triggers().map_err(|e| e.to_string())?;
        let trigger = triggers.Create(TASK_TRIGGER_LOGON).map_err(|e| e.to_string())?;
        let logon: ILogonTrigger = trigger.cast().map_err(|e| e.to_string())?;
        logon.SetId(&BSTR::from("LogonTrigger")).map_err(|e| e.to_string())?;
        logon.SetDelay(&BSTR::from("PT0S")).map_err(|e| e.to_string())?;
        logon.SetEnabled(VARIANT_TRUE).map_err(|e| e.to_string())?;
        if let Some(uid) = current_user_id() {
            logon.SetUserId(&BSTR::from(uid)).map_err(|e| e.to_string())?;
        }

        let actions = task.Actions().map_err(|e| e.to_string())?;
        let action = actions.Create(TASK_ACTION_EXEC).map_err(|e| e.to_string())?;
        let exec: IExecAction = action.cast().map_err(|e| e.to_string())?;
        exec.SetPath(&BSTR::from(exe_str)).map_err(|e| e.to_string())?;
        if !work_dir.is_empty() {
            exec.SetWorkingDirectory(&BSTR::from(work_dir)).map_err(|e| e.to_string())?;
        }

        let empty = VARIANT::default();
        folder
            .RegisterTaskDefinition(
                &BSTR::from(TASK_NAME),
                &task,
                TASK_CREATE_OR_UPDATE.0,
                &empty,
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &empty,
            )
            .map_err(|e| format!("failed to register startup task: {e}"))?;
    }

    // Remove any legacy Run entry so Windows does not launch SuiDock twice.
    clear_legacy_run()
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
    fn current_user_id_is_non_empty() {
        if std::env::var_os("USERNAME").is_some() {
            assert!(current_user_id().is_some());
        }
    }
}
