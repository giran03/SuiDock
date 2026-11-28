//! Windows services: "svc nvidia" lists matching services with their state; Enter opens
//! the Services console. Start, stop and restart ask for elevation (UAC). The list is read
//! on a worker and kept for ten seconds.

use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_MORE_DATA;
use windows::Win32::System::Services::*;

use super::{spawn, Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;
use crate::shell::index::score;

const ID: &str = "services";
const PREFIX: &str = "services:";
/// How long a read of the service list is reused.
const TTL: Duration = Duration::from_secs(10);
/// Unscoped queries only show services that match this well (a name prefix or word start).
const STRONG: i32 = 6_000;
/// ... and at most this many, so a word like "windows" does not flood the results.
const UNSCOPED_MAX: usize = 3;
const SERVICES_MSC: &str = "services.msc";

#[derive(Default)]
pub struct Services {
    cache: Vec<Item>,
    fetched: Option<Instant>,
    /// Counter in the job key, bumped to read the list again.
    generation: u32,
    adopted: bool,
}

impl Services {
    /// Adopts a finished read, asks for a new one when the cache is stale or missing.
    fn refresh(&mut self, cx: &Cx) {
        let key = format!("list{}", self.generation);
        if !self.adopted {
            if let Some(items) = cx.ready(ID, &key) {
                self.cache = items.to_vec();
                self.adopted = true;
                self.fetched = Some(Instant::now());
            }
        }
        if self.adopted && self.fetched.is_none_or(|t| t.elapsed() >= TTL) {
            self.generation += 1;
            self.adopted = false;
        }
        if !self.adopted {
            spawn(ID, format!("list{}", self.generation), 0, list_items);
        }
    }

    fn matches(&self, text: &str, scoped: bool, limit: usize) -> Vec<Item> {
        let mut hits: Vec<(i32, usize)> = self
            .cache
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match_score(text, &it.title, it.id.strip_prefix(PREFIX).unwrap_or(&it.id)).map(|s| (s, i)))
            .filter(|(s, _)| scoped || *s >= STRONG)
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        hits.truncate(if scoped { limit } else { limit.min(UNSCOPED_MAX) });
        hits.into_iter().map(|(s, i)| self.cache[i].clone().score(s)).collect()
    }
}

impl Provider for Services {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Windows services"
    }

    fn icon(&self) -> &'static str {
        "manufacturing"
    }

    fn alias(&self) -> Option<&'static str> {
        Some("svc ")
    }

    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope == Some(ID);
        if !scoped && q.text.chars().count() < 3 {
            return;
        }
        self.refresh(cx);
        out.extend(self.matches(&q.text, scoped, limit));
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope != Some(ID) {
            return;
        }
        self.refresh(cx);
        out.extend(self.cache.iter().take(limit).enumerate().map(|(i, it)| it.clone().score(1_000 - i as i32)));
    }

    fn busy(&self) -> bool {
        !self.adopted && self.cache.is_empty()
    }
}

/// Fuzzy score of `query` against a service's display name or its short name.
pub fn match_score(query: &str, display: &str, name: &str) -> Option<i32> {
    score(query, display).max(score(query, name))
}

/// "Running", "Stopped", ... for a `dwCurrentState` value.
pub fn state_label(state: u32) -> &'static str {
    match state {
        1 => "Stopped",
        2 => "Starting",
        3 => "Stopping",
        4 => "Running",
        5 => "Resuming",
        6 => "Pausing",
        7 => "Paused",
        _ => "Unknown",
    }
}

/// "Automatic", "Manual", ... for a `dwStartType` value.
pub fn start_label(start: u32) -> &'static str {
    match start {
        0 => "Boot",
        1 => "System",
        2 => "Automatic",
        3 => "Manual",
        4 => "Disabled",
        _ => "Unknown",
    }
}

/// Service names go into a command line that runs elevated: only plain characters pass.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 256 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '$' | ' ')) && !name.starts_with(' ')
}

/// What the worker found for one service.
struct Svc {
    name: String,
    display: String,
    state: u32,
    start: Option<u32>,
    pid: u32,
}

fn admin(args: String) -> Action {
    Action::Run { exe: "net.exe".into(), args, admin: true }
}

fn item(s: &Svc) -> Item {
    let name = &s.name;
    let mut it = Item::new(format!("{PREFIX}{name}"), s.display.clone(), state_label(s.state), Icon::sym("manufacturing"), Action::Open(SERVICES_MSC.into()))
        .detail("Service name", name.clone())
        .detail("Status", state_label(s.state));
    if let Some(t) = s.start {
        it = it.detail("Start type", start_label(t));
    }
    if s.pid != 0 {
        it = it.detail("Process ID", s.pid.to_string());
    }
    if valid_name(name) {
        let running = s.state == 4;
        let stopped = s.state == 1;
        if !running {
            it = it.more("Start", None, admin(format!("start \"{name}\"")));
        }
        if !stopped {
            it = it.more("Stop", None, Action::confirm("Stop this service?", admin(format!("stop \"{name}\" /y"))));
            let restart = Action::Run { exe: "cmd.exe".into(), args: format!("/c net stop \"{name}\" /y & net start \"{name}\""), admin: true };
            it = it.more("Restart", None, Action::confirm("Restart this service?", restart));
        }
    }
    it.more("Copy service name", Some("Ctrl+Shift+C"), Action::Copy(name.clone()))
}

/// Worker job: every Win32 service, sorted by display name.
fn list_items() -> Vec<Item> {
    let mut all = read_services();
    all.sort_by_key(|s| s.display.to_lowercase());
    all.iter().map(item).collect()
}

fn read_services() -> Vec<Svc> {
    let mut out = Vec::new();
    unsafe {
        let Ok(scm) = OpenSCManagerW(None, None, SC_MANAGER_ENUMERATE_SERVICE) else { return out };
        enumerate(scm, &mut out);
        let _ = CloseServiceHandle(scm);
    }
    out
}

unsafe fn enumerate(scm: SC_HANDLE, out: &mut Vec<Svc>) {
    let (mut needed, mut count, mut resume) = (0u32, 0u32, 0u32);
    // The first call only reports the size; 8-byte units keep the records aligned.
    let _ = EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, None, &mut needed, &mut count, Some(&mut resume), PCWSTR::null());
    let mut buf = vec![0u64; (needed as usize + 65_536) / 8];
    loop {
        let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8);
        let r = EnumServicesStatusExW(scm, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, Some(bytes), &mut needed, &mut count, Some(&mut resume), PCWSTR::null());
        let rows = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize);
        for row in rows {
            let (Ok(name), Ok(display)) = (row.lpServiceName.to_string(), row.lpDisplayName.to_string()) else { continue };
            let st = &row.ServiceStatusProcess;
            out.push(Svc { start: start_type(scm, &row.lpServiceName), name, display, state: st.dwCurrentState.0, pid: st.dwProcessId });
        }
        match r {
            Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() && count > 0 => continue,
            _ => break,
        }
    }
}

unsafe fn start_type(scm: SC_HANDLE, name: &windows::core::PWSTR) -> Option<u32> {
    let svc = OpenServiceW(scm, PCWSTR(name.0), SERVICE_QUERY_CONFIG).ok()?;
    let mut needed = 0u32;
    let _ = QueryServiceConfigW(svc, None, 0, &mut needed);
    let mut buf = vec![0u64; needed as usize / 8 + 1];
    let cfg = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
    let r = QueryServiceConfigW(svc, Some(cfg), (buf.len() * 8) as u32, &mut needed).ok().map(|_| (*cfg).dwStartType.0);
    let _ = CloseServiceHandle(svc);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_validated() {
        assert!(valid_name("Spooler"));
        assert!(valid_name("wuauserv"));
        assert!(valid_name("CDPUserSvc_4a7b2"));
        assert!(valid_name("MSSQL$SQLEXPRESS"));
        assert!(valid_name("Some Service-1.0"));
        for bad in ["", " lead", "a&b", "a\"b", "a|b", "a%b%", "a;b", "a^b", "a\\b", "a\nb", "é"] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn labels() {
        assert_eq!(state_label(4), "Running");
        assert_eq!(state_label(1), "Stopped");
        assert_eq!(state_label(99), "Unknown");
        assert_eq!(start_label(2), "Automatic");
        assert_eq!(start_label(4), "Disabled");
    }

    #[test]
    fn matches_display_or_service_name() {
        assert!(match_score("spooler", "Print Spooler", "Spooler") > Some(7_000));
        assert!(match_score("print", "Print Spooler", "Spooler") >= Some(STRONG));
        assert!(match_score("wuauserv", "Windows Update", "wuauserv").is_some());
        assert!(match_score("zzzz", "Print Spooler", "Spooler").is_none());
    }

    fn svc(name: &str, state: u32) -> Svc {
        Svc { name: name.into(), display: format!("{name} display"), state, start: Some(2), pid: 0 }
    }

    #[test]
    fn actions_follow_state_and_confirm_destructive_ones() {
        let labels = |s: &Svc| item(s).more.iter().map(|m| m.label.clone()).collect::<Vec<_>>();
        assert_eq!(labels(&svc("Spooler", 4)), ["Stop", "Restart", "Copy service name"]);
        assert_eq!(labels(&svc("Spooler", 1)), ["Start", "Copy service name"]);
        let it = item(&svc("Spooler", 4));
        assert!(it.more.iter().filter(|m| m.label != "Copy service name").all(|m| matches!(m.action, Action::Confirm { .. })));
        assert_eq!(it.action, Action::Open("services.msc".into()));
        assert_eq!(it.subtitle, "Running");
    }

    #[test]
    fn unsafe_names_get_no_elevated_actions() {
        let it = item(&svc("a&calc", 4));
        assert_eq!(it.more.len(), 1);
        assert_eq!(it.more[0].label, "Copy service name");
    }

    #[test]
    fn unscoped_needs_a_strong_match_and_is_capped() {
        let s = Services { cache: (0..10).map(|i| item(&svc(&format!("Wind{i}"), 4))).chain([item(&svc("Zeta", 1))]).collect(), ..Default::default() };
        assert!(s.matches("zzz", false, 8).is_empty());
        assert_eq!(s.matches("wind", false, 8).len(), UNSCOPED_MAX);
        assert_eq!(s.matches("wind", true, 8).len(), 8);
    }

    #[test]
    fn lists_real_services_when_available() {
        // The service manager is readable by any user; skip quietly where it is not.
        let items = list_items();
        if items.is_empty() {
            return;
        }
        assert!(items.iter().all(|i| i.id.starts_with(PREFIX)));
    }
}
