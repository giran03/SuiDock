//! WMI access (temperature, brightness...), opened only on demand and only on worker threads.
//!
//! Two entry points, both for non-UI threads (they initialise COM as MTA themselves):
//! - `query_u32(namespace, wql, prop)`: one-shot. Connects, runs the query, returns the
//!   numeric property of every row, disconnects. Use for rare reads.
//! - `Session`: keeps one connection on its own worker thread for repeated polling. The
//!   thread closes the connection after 60 s without a request, or when the `Session` is
//!   dropped, and is respawned transparently by the next `query`. Results arrive through a
//!   callback on that thread; post them with `events::post_data`.
//!
//! Failures (namespace missing, access denied, class unsupported) come back as `Err`.

use std::sync::mpsc::{channel, Sender};
use std::time::Duration;

use windows::core::{BSTR, PCWSTR};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, EOAC_NONE};
use windows::Win32::System::Variant::{VariantClear, VARIANT};
use windows::Win32::System::Wmi::{IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_INFINITE};

/// Idle time after which a `Session` closes its connection.
pub const IDLE: Duration = Duration::from_secs(60);

/// RPC_C_AUTHN_WINNT / RPC_C_AUTHZ_NONE.
const AUTHN_WINNT: u32 = 10;
const AUTHZ_NONE: u32 = 0;

/// COM initialised for the current thread; uninitialised on drop when this guard did it.
struct ComGuard(bool);

impl ComGuard {
    fn init() -> Result<ComGuard, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(ComGuard(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(ComGuard(false))
        } else {
            Err(format!("CoInitializeEx: {hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn connect(namespace: &str) -> Result<IWbemServices, String> {
    unsafe {
        let loc: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        let svc = loc.ConnectServer(&BSTR::from(namespace), &BSTR::new(), &BSTR::new(), &BSTR::new(), 0, &BSTR::new(), None).map_err(|e| e.to_string())?;
        CoSetProxyBlanket(&svc, AUTHN_WINNT, AUTHZ_NONE, PCWSTR::null(), RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE).map_err(|e| e.to_string())?;
        Ok(svc)
    }
}

fn run(svc: &IWbemServices, wql: &str, prop: &str) -> Result<Vec<u32>, String> {
    let name: Vec<u16> = prop.encode_utf16().chain(std::iter::once(0)).collect();
    let mut out = Vec::new();
    unsafe {
        let en = svc
            .ExecQuery(&BSTR::from("WQL"), &BSTR::from(wql), WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None)
            .map_err(|e| e.to_string())?;
        loop {
            let mut rows = [None];
            let mut got = 0u32;
            let hr = en.Next(WBEM_INFINITE, &mut rows, &mut got);
            if hr.is_err() || got == 0 {
                break;
            }
            let Some(obj) = rows[0].take() else { break };
            let mut v = VARIANT::default();
            if obj.Get(PCWSTR(name.as_ptr()), 0, &mut v, None, None).is_ok() {
                if let Some(d) = variant_number(&v) {
                    if d >= 0.0 && d <= u32::MAX as f64 {
                        out.push(d as u32);
                    }
                }
            }
            let _ = VariantClear(&mut v);
        }
    }
    Ok(out)
}

/// Numeric value of the common integer/float VARIANT types WMI uses.
unsafe fn variant_number(v: &VARIANT) -> Option<f64> {
    let a = &v.Anonymous.Anonymous;
    let u = &a.Anonymous;
    Some(match a.vt.0 {
        2 => u.iVal as f64,
        3 => u.lVal as f64,
        4 => u.fltVal as f64,
        5 => u.dblVal,
        17 => u.bVal as f64,
        18 => u.uiVal as f64,
        19 => u.ulVal as f64,
        _ => return None,
    })
}

/// One-shot query: the numeric property `prop` of every row `wql` returns in `namespace`
/// (for example `query_u32("root\\WMI", "SELECT CurrentTemperature FROM MSAcpi_ThermalZoneTemperature",
/// "CurrentTemperature")`). Blocks while connecting: call it from a worker thread, never the UI thread.
#[allow(dead_code)]
pub fn query_u32(namespace: &str, wql: &str, prop: &str) -> Result<Vec<u32>, String> {
    let _com = ComGuard::init()?;
    let svc = connect(namespace)?;
    run(&svc, wql, prop)
}

type Done = Box<dyn FnOnce(Result<Vec<u32>, String>) + Send>;

struct Job {
    wql: String,
    prop: String,
    done: Done,
}

/// A WMI namespace connection kept on its own thread between polls (see module docs).
pub struct Session {
    namespace: String,
    tx: Option<Sender<Job>>,
}

impl Session {
    pub fn new(namespace: &str) -> Self {
        Session { namespace: namespace.to_string(), tx: None }
    }

    /// Runs `wql` on the session thread and hands the numeric `prop` of every row to `done`
    /// (on that thread). Returns immediately.
    pub fn query(&mut self, wql: &str, prop: &str, done: impl FnOnce(Result<Vec<u32>, String>) + Send + 'static) {
        let mut job = Job { wql: wql.to_string(), prop: prop.to_string(), done: Box::new(done) };
        if let Some(tx) = &self.tx {
            match tx.send(job) {
                Ok(()) => return,
                Err(e) => job = e.0, // the thread idled out: start a new one
            }
        }
        let (tx, rx) = channel::<Job>();
        let ns = self.namespace.clone();
        let _ = tx.send(job);
        self.tx = Some(tx);
        std::thread::spawn(move || worker(&ns, rx));
    }
}

fn worker(ns: &str, rx: std::sync::mpsc::Receiver<Job>) {
    let com = ComGuard::init();
    let svc = com.as_ref().map_err(|e| e.clone()).and_then(|_| connect(ns));
    while let Ok(job) = rx.recv_timeout(IDLE) {
        let r = match &svc {
            Ok(s) => run(s, &job.wql, &job.prop),
            Err(e) => Err(e.clone()),
        };
        (job.done)(r);
    }
    drop(svc); // release the interface before COM goes away
    drop(com);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_namespace_is_an_error_not_a_panic() {
        assert!(query_u32("root\\SuiDockDoesNotExist", "SELECT x FROM y", "x").is_err());
    }

    #[test]
    fn session_reports_failures_through_the_callback() {
        let mut s = Session::new("root\\SuiDockDoesNotExist");
        let (tx, rx) = channel();
        s.query("SELECT x FROM y", "x", move |r| {
            let _ = tx.send(r.is_err());
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(true));
    }
}
