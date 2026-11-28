//! "rdp <host>": Remote Desktop to hosts from mstsc's own history (its MRU list and saved
//! servers under HKCU), or to a typed host name or address. The history is read when the bar
//! opens. Only text that passes `is_host` ever reaches the mstsc command line.

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ};

use super::run::DIRECT_SCORE;
use super::{Cx, Provider};
use crate::bar::item::{Action, Icon, Item};
use crate::bar::query::Query;
use crate::shell::index;

const ID: &str = "rdp";
const CLIENT_KEY: &str = r"Software\Microsoft\Terminal Server Client";
const MRU_COUNT: usize = 10;
/// Unscoped queries only show hosts that match this well.
const STRONG: i32 = 5_000;
/// DNS names are at most 253 characters; a port or brackets add a few.
const MAX_HOST: usize = 260;

#[derive(Default)]
pub struct Rdp {
    hosts: Vec<String>,
}

impl Provider for Rdp {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Remote Desktop"
    }

    fn icon(&self) -> &'static str {
        "computer"
    }

    fn alias(&self) -> Option<&'static str> {
        Some("rdp ")
    }

    fn query(&mut self, q: &Query, _cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope == Some(ID);
        let typed = q.text.trim();
        let strong = if scoped { 0 } else { STRONG };
        let mut known = false;
        for h in &self.hosts {
            if let Some(s) = index::score(typed, h).filter(|s| *s >= strong) {
                known |= h.eq_ignore_ascii_case(typed);
                out.push(connect(h, s, "Remote Desktop"));
            }
        }
        if scoped && !known && is_host(typed) {
            out.push(connect(typed, DIRECT_SCORE, "Remote Desktop"));
        }
        out.truncate(limit.max(1));
    }

    fn home(&mut self, q: &Query, _cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope != Some(ID) {
            return;
        }
        out.push(Item::new("rdp:mstsc", "Remote Desktop Connection", "App", Icon::sym("computer"), Action::run("mstsc.exe", "")).score(1_000_000).learn());
        let n = self.hosts.len() as i32;
        out.extend(self.hosts.iter().take(limit).enumerate().map(|(i, h)| connect(h, n - i as i32, "Recent")));
    }

    fn warm(&mut self) {
        self.hosts = known_hosts(read_mru(), read_servers());
    }
}

fn connect(host: &str, score: i32, subtitle: &str) -> Item {
    Item::new(format!("rdp:{}", host.to_lowercase()), format!("Connect to {host}"), subtitle, Icon::sym("computer"), Action::run("mstsc.exe", &format!("/v:{host}")))
        .score(score)
        .learn()
        .more("Connect full screen", None, Action::run("mstsc.exe", &format!("/v:{host} /f")))
        .more("Copy host name", Some("Ctrl+Shift+C"), Action::Copy(host.to_string()))
        .detail("Host", host)
}

/// A host name, IPv4 address, `[IPv6]` or bare IPv6, with an optional `:port`. No spaces,
/// quotes, slashes or anything else that could change the meaning of a command line, and it
/// cannot start like a switch.
fn is_host(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_HOST
        && !s.starts_with(['-', '.', ':'])
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'))
        && s.chars().any(|c| c.is_ascii_alphanumeric())
        && s.matches('[').count() == s.matches(']').count()
        && s.matches('[').count() <= 1
}

/// MRU first (most recent first), then saved servers; valid hosts only, case-insensitively
/// unique.
fn known_hosts(mru: Vec<String>, servers: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for h in mru.into_iter().chain(servers) {
        let h = h.trim().to_string();
        if is_host(&h) && !out.iter().any(|o| o.eq_ignore_ascii_case(&h)) {
            out.push(h);
        }
    }
    out
}

fn read_mru() -> Vec<String> {
    let Some(hk) = open(&format!(r"{CLIENT_KEY}\Default")) else { return Vec::new() };
    let out = (0..MRU_COUNT).filter_map(|i| string_value(hk, &format!("MRU{i}"))).collect();
    close(hk);
    out
}

fn read_servers() -> Vec<String> {
    let Some(hk) = open(&format!(r"{CLIENT_KEY}\Servers")) else { return Vec::new() };
    let mut out = Vec::new();
    for i in 0..1_000 {
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        if unsafe { RegEnumKeyExW(hk, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) } != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    close(hk);
    out
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn open(path: &str) -> Option<HKEY> {
    let w = wide(path);
    let mut hk = HKEY::default();
    (unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr()), None, KEY_READ, &mut hk) } == ERROR_SUCCESS).then_some(hk)
}

fn close(hk: HKEY) {
    unsafe {
        let _ = RegCloseKey(hk);
    }
}

fn string_value(hk: HKEY, name: &str) -> Option<String> {
    let n = wide(name);
    let mut buf = [0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(hk, None, PCWSTR(n.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) };
    if r != ERROR_SUCCESS {
        return None;
    }
    let chars = (size as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..chars]);
    let s = s.trim_end_matches('\0').trim();
    (!s.is_empty()).then(|| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_validator() {
        for ok in ["server01", "srv.corp.example.com", "10.0.0.5", "10.0.0.5:3390", "[fe80::1]:3389", "fe80::1", "my_host"] {
            assert!(is_host(ok), "{ok}");
        }
        for bad in ["", "two words", "a\"b", "-admin", "/v:x", "a;b", "a&b", "..", "a/b", "a\\b", "[a", "[a]]", ":3389", "é.com"] {
            assert!(!is_host(bad), "{bad}");
        }
        assert!(!is_host(&"a".repeat(MAX_HOST + 1)));
    }

    #[test]
    fn known_hosts_dedupes_and_validates() {
        let got = known_hosts(vec!["Alpha".into(), " beta ".into(), "bad host".into()], vec!["alpha".into(), "gamma:3390".into()]);
        assert_eq!(got, ["Alpha", "beta", "gamma:3390"]);
    }

    #[test]
    fn typed_host_only_when_scoped() {
        let (store, opts, ready) = super::super::tests::cx_parts();
        let cfg = crate::config::Config::default();
        let cx = Cx { store: &store, opts: &opts, cfg: &cfg, now: 0, ready: &ready };
        let mut p = Rdp { hosts: vec!["build-server".into()] };
        let mut out = Vec::new();
        p.query(&Query { raw: "rdp 10.1.2.3".into(), text: "10.1.2.3".into(), scope: Some(ID) }, &cx, 8, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].action, Action::run("mstsc.exe", "/v:10.1.2.3"));
        out.clear();
        p.query(&Query { raw: "rdp a b".into(), text: "a b".into(), scope: Some(ID) }, &cx, 8, &mut out);
        assert!(out.iter().all(|i| !i.title.contains("a b")));
        out.clear();
        p.query(&Query { raw: "10.1.2.3".into(), text: "10.1.2.3".into(), scope: None }, &cx, 8, &mut out);
        assert!(out.is_empty());
        p.query(&Query { raw: "build".into(), text: "build".into(), scope: None }, &cx, 8, &mut out);
        assert_eq!(out[0].title, "Connect to build-server");
    }

    /// Reads this machine's mstsc history; prints only a count.
    #[test]
    #[ignore]
    fn live_hosts() {
        println!("hosts: {}", known_hosts(read_mru(), read_servers()).len());
    }
}
