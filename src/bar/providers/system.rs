//! System commands: lock, sleep, shut down, the Recycle Bin and the network addresses of
//! each active adapter. Power and session actions always ask first.

use std::os::windows::process::CommandExt;

use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC};
use windows::Win32::System::Power::{GetPwrCapabilities, SetSuspendState, SYSTEM_POWER_CAPABILITIES};
use windows::Win32::System::Shutdown::{ExitWindowsEx, LockWorkStation, EWX_LOGOFF, SHUTDOWN_REASON};

use super::{spawn, Cx, Provider};
use crate::bar::item::{Action, Done, Icon, Item};
use crate::bar::query::Query;
use crate::shell::index;

/// Below this a fuzzy match is not shown unscoped (power actions must not appear by accident).
const STRONG: i32 = 5_000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const NET_KEY: &str = "net";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Op {
    Lock,
    Sleep,
    Hibernate,
    Shutdown,
    Restart,
    Firmware,
    SignOut,
    EmptyBin,
    OpenBin,
}

struct Cmd {
    op: Op,
    id: &'static str,
    name: &'static str,
    keywords: &'static [&'static str],
    icon: &'static str,
    /// Question asked before running (None: runs at once).
    confirm: Option<&'static str>,
}

const CMDS: [Cmd; 9] = [
    Cmd { op: Op::Lock, id: "lock", name: "Lock", keywords: &["lock screen", "lock computer"], icon: "lock", confirm: None },
    Cmd { op: Op::Sleep, id: "sleep", name: "Sleep", keywords: &["suspend", "standby"], icon: "bedtime", confirm: Some("Put the PC to sleep?") },
    Cmd { op: Op::Hibernate, id: "hibernate", name: "Hibernate", keywords: &[], icon: "mode_standby", confirm: Some("Hibernate now?") },
    Cmd { op: Op::Shutdown, id: "shutdown", name: "Shut down", keywords: &["power off", "turn off"], icon: "power_settings_new", confirm: Some("Shut down now?") },
    Cmd { op: Op::Restart, id: "restart", name: "Restart", keywords: &["reboot"], icon: "restart_alt", confirm: Some("Restart now?") },
    Cmd {
        op: Op::Firmware,
        id: "firmware",
        name: "Restart to UEFI firmware settings",
        keywords: &["bios", "uefi", "firmware"],
        icon: "memory",
        confirm: Some("Restart into the firmware settings?"),
    },
    Cmd { op: Op::SignOut, id: "signout", name: "Sign out", keywords: &["log off", "logoff", "log out", "logout"], icon: "logout", confirm: Some("Sign out now?") },
    Cmd { op: Op::EmptyBin, id: "emptybin", name: "Empty Recycle Bin", keywords: &["trash", "empty trash"], icon: "delete_forever", confirm: None },
    Cmd { op: Op::OpenBin, id: "openbin", name: "Open Recycle Bin", keywords: &["trash"], icon: "delete", confirm: None },
];

#[derive(Default)]
pub struct System {
    hibernate: Option<bool>,
}

impl Provider for System {
    fn id(&self) -> &'static str {
        "system"
    }

    fn name(&self) -> &'static str {
        "System"
    }

    fn icon(&self) -> &'static str {
        "power_settings_new"
    }

    fn query(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        let scoped = q.scope.is_some();
        let can_hibernate = *self.hibernate.get_or_insert_with(hibernate_supported);
        let mut found = Vec::new();
        for c in CMDS.iter().filter(|c| c.op != Op::Hibernate || can_hibernate) {
            if let Some(s) = score_cmd(&q.text, c) {
                if scoped || s >= STRONG {
                    found.push(item(c, s));
                }
            }
        }
        if scoped || net_wanted(&q.text) {
            spawn(self.id(), NET_KEY.into(), 0, adapter_items);
            if let Some(list) = cx.ready(self.id(), NET_KEY) {
                found.extend(list.iter().filter(|i| scoped_net_match(&q.text, i, scoped)).cloned().map(|i| i.score(STRONG + 500)));
            }
        }
        found.sort_by_key(|i| std::cmp::Reverse(i.score));
        found.truncate(limit);
        out.extend(found);
    }

    fn home(&mut self, q: &Query, cx: &Cx, limit: usize, out: &mut Vec<Item>) {
        if q.scope.is_some() {
            let all = Query { text: String::new(), ..q.clone() };
            self.query(&all, cx, limit, out);
        }
    }

    fn act(&mut self, op: &str, _cx: &Cx) -> Done {
        if let Some(c) = CMDS.iter().find(|c| c.id == op) {
            let op = c.op;
            crate::app::defer(move || perform(op));
        }
        Done::Close
    }
}

/// Best of name and keywords; the name counts in full, keywords a little less.
fn score_cmd(text: &str, c: &Cmd) -> Option<i32> {
    let name = index::score(text, c.name);
    let kw = c.keywords.iter().filter_map(|k| index::score(text, k)).max().map(|s| s - 200);
    name.max(kw)
}

fn item(c: &Cmd, score: i32) -> Item {
    let run = Action::call("system", c.id);
    let action = match c.confirm {
        Some(p) => Action::confirm(p, run),
        None if c.op == Op::OpenBin => Action::Open("shell:RecycleBinFolder".into()),
        None => run,
    };
    Item::new(format!("system:{}", c.id), c.name, "System", Icon::sym(c.icon), action).score(score)
}

/// Words that ask for the network list.
fn net_wanted(text: &str) -> bool {
    ["ip", "network", "mac address", "ip address", "adapter"].iter().any(|k| index::score(text, k).is_some_and(|s| s >= STRONG))
}

/// Scoped: the adapter list narrowed by the text (when it is not just a command name).
fn scoped_net_match(text: &str, i: &Item, scoped: bool) -> bool {
    !scoped || text.is_empty() || index::score(text, &i.title).is_some() || net_wanted(text)
}

fn perform(op: Op) {
    match op {
        Op::Lock => unsafe {
            let _ = LockWorkStation();
        },
        Op::Sleep => unsafe {
            SetSuspendState(false, false, false);
        },
        Op::Hibernate => unsafe {
            SetSuspendState(true, false, false);
        },
        Op::SignOut => unsafe {
            let _ = ExitWindowsEx(EWX_LOGOFF, SHUTDOWN_REASON(0));
        },
        Op::Shutdown => shutdown(&["/s", "/t", "0"]),
        Op::Restart => shutdown(&["/r", "/t", "0"]),
        Op::Firmware => shutdown(&["/r", "/fw", "/t", "0"]),
        Op::EmptyBin => crate::shell::folders::empty_bin(),
        Op::OpenBin => crate::bar::exec::shell("open", "shell:RecycleBinFolder", ""),
    }
}

fn shutdown(args: &[&str]) {
    let _ = std::process::Command::new("shutdown.exe").args(args).creation_flags(CREATE_NO_WINDOW).spawn();
}

fn hibernate_supported() -> bool {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    unsafe { GetPwrCapabilities(&mut caps) && caps.SystemS4 && caps.HiberFilePresent }
}

// ---- network adapters ------------------------------------------------------------------

#[derive(Debug, Default, PartialEq)]
struct Adapter {
    name: String,
    v4: Vec<String>,
    v6: Vec<String>,
    mac: String,
}

fn adapter_items() -> Vec<Item> {
    adapters().into_iter().map(adapter_item).collect()
}

fn adapter_item(a: Adapter) -> Item {
    let first = a.v4.first().or(a.v6.first()).cloned();
    let subtitle = first.clone().unwrap_or_else(|| "No address".into());
    let join = |v: &[String]| if v.is_empty() { "None".to_string() } else { v.join(", ") };
    let mut it = Item::new(
        format!("system:net:{}", a.name),
        a.name.clone(),
        subtitle,
        Icon::sym("lan"),
        Action::Copy(first.unwrap_or_default()),
    )
    .detail("IPv4", join(&a.v4))
    .detail("IPv6", join(&a.v6))
    .detail("MAC", if a.mac.is_empty() { "None".to_string() } else { a.mac.clone() });
    if let Some(v6) = a.v6.first() {
        it = it.more("Copy IPv6 address", Some("Ctrl+Shift+D"), Action::Copy(v6.clone()));
    }
    if !a.mac.is_empty() {
        it = it.more("Copy MAC address", Some("Ctrl+Shift+C"), Action::Copy(a.mac));
    }
    it
}

pub(crate) fn format_mac(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join("-")
}

/// Reads a raw `SOCKADDR` of family IPv4 or IPv6 into text.
fn sockaddr_text(sa: &[u8]) -> Option<(bool, String)> {
    let family = u16::from_ne_bytes([*sa.first()?, *sa.get(1)?]);
    if family == AF_INET.0 {
        let b: [u8; 4] = sa.get(4..8)?.try_into().ok()?;
        Some((false, std::net::Ipv4Addr::from(b).to_string()))
    } else if family == AF_INET6.0 {
        let b: [u8; 16] = sa.get(8..24)?.try_into().ok()?;
        Some((true, std::net::Ipv6Addr::from(b).to_string()))
    } else {
        None
    }
}

/// Active, non-loopback adapters (`IfType` 24 is the software loopback).
fn adapters() -> Vec<Adapter> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 16 * 1024u32;
    let mut buf: Vec<u64> = Vec::new();
    for _ in 0..3 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        let p = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        let rc = unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(p), &mut size) };
        match rc {
            0 => break,
            111 => continue, // ERROR_BUFFER_OVERFLOW: `size` now holds the need
            _ => return Vec::new(),
        }
    }
    let mut out = Vec::new();
    let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    // SAFETY: the list lives inside `buf`, which outlives this loop, and was filled by Windows.
    unsafe {
        while !cur.is_null() {
            let a = &*cur;
            if a.OperStatus.0 == 1 && a.IfType != 24 {
                let mut ad = Adapter {
                    name: a.FriendlyName.to_string().unwrap_or_default(),
                    mac: format_mac(&a.PhysicalAddress[..(a.PhysicalAddressLength as usize).min(8)]),
                    ..Default::default()
                };
                let mut u = a.FirstUnicastAddress;
                while !u.is_null() {
                    let sock = (*u).Address;
                    if !sock.lpSockaddr.is_null() && sock.iSockaddrLength > 0 {
                        let raw = std::slice::from_raw_parts(sock.lpSockaddr as *const u8, sock.iSockaddrLength as usize);
                        match sockaddr_text(raw) {
                            Some((false, t)) => ad.v4.push(t),
                            Some((true, t)) => ad.v6.push(t),
                            None => {}
                        }
                    }
                    u = (*u).Next;
                }
                out.push(ad);
            }
            cur = a.Next;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(text: &str) -> Vec<&'static str> {
        CMDS.iter().filter(|c| score_cmd(text, c).is_some_and(|s| s >= STRONG)).map(|c| c.id).collect()
    }

    #[test]
    fn names_and_keywords_match_strongly() {
        assert_eq!(find("lock"), ["lock"]);
        assert!(find("shut").contains(&"shutdown"));
        assert!(find("reboot").contains(&"restart"));
        assert!(find("bios").contains(&"firmware"));
        assert!(find("log off").contains(&"signout"));
    }

    #[test]
    fn unrelated_text_matches_nothing_strongly() {
        assert!(find("notepad").is_empty());
        assert!(find("chrome").is_empty());
    }

    #[test]
    fn power_actions_confirm() {
        // Emptying the bin is confirmed by Windows itself (SHEmptyRecycleBin with its own prompt).
        for c in CMDS.iter().filter(|c| !matches!(c.op, Op::Lock | Op::OpenBin | Op::EmptyBin)) {
            assert!(matches!(item(c, 0).action, Action::Confirm { .. }), "{}", c.id);
        }
        assert!(matches!(item(&CMDS[0], 0).action, Action::Call { .. }));
    }

    #[test]
    fn ids_are_unique() {
        let mut seen = std::collections::HashSet::new();
        assert!(CMDS.iter().all(|c| seen.insert(c.id)));
    }

    #[test]
    fn mac_and_sockaddr_formatting() {
        assert_eq!(format_mac(&[0, 0x1A, 0xFF, 5, 6, 7]), "00-1A-FF-05-06-07");
        let mut v4 = vec![0u8; 16];
        v4[..2].copy_from_slice(&AF_INET.0.to_ne_bytes());
        v4[4..8].copy_from_slice(&[192, 168, 1, 20]);
        assert_eq!(sockaddr_text(&v4), Some((false, "192.168.1.20".into())));
        let mut v6 = vec![0u8; 28];
        v6[..2].copy_from_slice(&AF_INET6.0.to_ne_bytes());
        v6[23] = 1;
        assert_eq!(sockaddr_text(&v6), Some((true, "::1".into())));
        assert_eq!(sockaddr_text(&[1]), None);
    }

    #[test]
    fn adapter_item_copies_the_first_address() {
        let a = Adapter { name: "Ethernet".into(), v4: vec!["10.0.0.2".into()], v6: vec!["fe80::1".into()], mac: "00-11-22-33-44-55".into() };
        let it = adapter_item(a);
        assert_eq!(it.action, Action::Copy("10.0.0.2".into()));
        assert_eq!(it.subtitle, "10.0.0.2");
        assert_eq!(it.more.len(), 2);
        assert_eq!(it.details.len(), 3);
    }

    #[test]
    fn network_words_are_recognised() {
        assert!(net_wanted("ip"));
        assert!(net_wanted("network"));
        assert!(!net_wanted("calculator"));
    }
}
