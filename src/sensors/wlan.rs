//! Nearby Wi-Fi networks and connecting to them (Native Wifi API, `wlanapi.dll`).
//!
//! One worker thread owns every WLAN call, so the dock never waits on the radio. Widgets send it
//! commands and get a `WlanMsg` through `events::post_data` (tagged `Kind::Wifi`). A plain
//! list read is cheap and uses the driver's cache; `scan` asks the radio to look again and posts
//! the list a moment later. Passwords only travel inside a `Connect` command and into the profile
//! Windows stores; they are never kept or logged here.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE, WIN32_ERROR};
use windows::Win32::NetworkManagement::WiFi::*;

use crate::events;
use crate::widgets::Kind;

/// How a network wants to be joined, as far as this panel can do it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    Open,
    /// WPA2-Personal: a passphrase.
    Wpa2Psk,
    /// WPA3-Personal: a passphrase.
    Wpa3Sae,
    /// Enterprise, legacy or anything else: only an existing profile can join it.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub ssid: String,
    /// 0..=100, as Windows reports it.
    pub signal: u8,
    pub auth: Auth,
    /// Windows has a saved profile for it.
    pub known: bool,
    pub connected: bool,
    /// The profile to connect with (the SSID unless Windows named it otherwise).
    pub profile: String,
}

impl Network {
    pub fn secured(&self) -> bool {
        self.auth != Auth::Open
    }

    /// Needs a passphrase from the user before it can be joined.
    pub fn needs_password(&self) -> bool {
        !self.known && matches!(self.auth, Auth::Wpa2Psk | Auth::Wpa3Sae)
    }

    /// Can be joined from here at all.
    pub fn joinable(&self) -> bool {
        self.known || self.auth != Auth::Other
    }
}

#[derive(Clone, Debug)]
pub enum WlanMsg {
    List(Vec<Network>),
    /// Windows does not let apps see networks (location access is off).
    Refused,
    /// A connect attempt ended: joined or not.
    Joined { ssid: String, ok: bool },
}

enum Cmd {
    List,
    Scan,
    Connect { net: Network, password: Option<String> },
    Disconnect,
    Forget(String),
}

static TX: OnceLock<Sender<Cmd>> = OnceLock::new();
static LAST: Mutex<Option<Vec<Network>>> = Mutex::new(None);

pub fn start() {
    TX.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || run(rx));
        tx
    });
}

pub fn last() -> Option<Vec<Network>> {
    LAST.lock().ok().and_then(|g| g.clone())
}

fn send(c: Cmd) {
    start();
    if let Some(tx) = TX.get() {
        let _ = tx.send(c);
    }
}

/// Re-reads the driver's list without waking the radio.
pub fn list() {
    send(Cmd::List);
}
/// Asks the radio to look for networks again.
pub fn scan() {
    send(Cmd::Scan);
}
pub fn connect(net: Network, password: Option<String>) {
    send(Cmd::Connect { net, password });
}
pub fn disconnect() {
    send(Cmd::Disconnect);
}
/// Removes the saved profile so the network asks for its password again.
pub fn forget(profile: String) {
    send(Cmd::Forget(profile));
}

/// Reads the networks and tells the widget.
fn publish() {
    let list = match read() {
        Ok(list) => list,
        Err(ERROR_ACCESS_DENIED) => {
            if let Ok(mut g) = LAST.lock() {
                *g = None;
            }
            events::post_data(Kind::Wifi, WlanMsg::Refused);
            return;
        }
        Err(_) => Vec::new(),
    };
    if let Ok(mut g) = LAST.lock() {
        *g = Some(list.clone());
    }
    events::post_data(Kind::Wifi, WlanMsg::List(list));
}

fn run(rx: Receiver<Cmd>) {
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        batch.extend(rx.try_iter());
        // Asks that pile up while the radio is busy are answered once: a scan already
        // publishes the list, and it holds this thread for over two seconds.
        let (mut scanned, mut listed) = (false, false);
        for cmd in batch {
            match cmd {
                Cmd::List if scanned || listed => {}
                Cmd::Scan if scanned => {}
                Cmd::List => {
                    listed = true;
                    publish();
                }
                Cmd::Scan => {
                    scanned = true;
                    publish();
                    scan_now();
                    std::thread::sleep(Duration::from_millis(2200));
                    publish();
                }
                Cmd::Connect { net, password } => {
                    let ok = join(&net, password.as_deref());
                    events::post_data(Kind::Wifi, WlanMsg::Joined { ssid: net.ssid.clone(), ok });
                    publish();
                }
                Cmd::Disconnect => {
                    with_interface(|h, guid| unsafe {
                        WlanDisconnect(h, guid, None);
                    });
                    std::thread::sleep(Duration::from_millis(400));
                    publish();
                }
                Cmd::Forget(profile) => {
                    let name = wide(&profile);
                    with_interface(|h, guid| unsafe {
                        WlanDeleteProfile(h, guid, PCWSTR(name.as_ptr()), None);
                    });
                    publish();
                }
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Owns a WLAN client handle for the length of a scope.
struct Client(HANDLE);

impl Client {
    fn open() -> Option<Client> {
        let (mut ver, mut h) = (0u32, HANDLE::default());
        let err = unsafe { WlanOpenHandle(2, None, &mut ver, &mut h) };
        (err == 0).then_some(Client(h))
    }

    /// The first wireless interface.
    fn interface(&self) -> Option<GUID> {
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if unsafe { WlanEnumInterfaces(self.0, None, &mut list) } != 0 || list.is_null() {
            return None;
        }
        let guid = unsafe {
            let n = (*list).dwNumberOfItems as usize;
            let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
            items.first().map(|i| i.InterfaceGuid)
        };
        unsafe { WlanFreeMemory(list as _) };
        guid
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe { WlanCloseHandle(self.0, None) };
    }
}

fn with_interface(f: impl FnOnce(HANDLE, &GUID)) {
    if let Some(c) = Client::open() {
        if let Some(g) = c.interface() {
            f(c.0, &g);
        }
    }
}

fn scan_now() {
    with_interface(|h, guid| unsafe {
        WlanScan(h, guid, None, None, None);
    });
}

fn ssid_text(s: &DOT11_SSID) -> String {
    let n = (s.uSSIDLength as usize).min(32);
    String::from_utf8_lossy(&s.ucSSID[..n]).into_owned()
}

fn profile_text(buf: &[u16; 256]) -> String {
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

fn auth_of(secured: bool, algo: DOT11_AUTH_ALGORITHM) -> Auth {
    if !secured {
        Auth::Open
    } else if algo == DOT11_AUTH_ALGO_RSNA_PSK {
        Auth::Wpa2Psk
    } else if algo == DOT11_AUTH_ALGO_WPA3_SAE {
        Auth::Wpa3Sae
    } else {
        Auth::Other
    }
}

/// Reads the visible networks: one row per name, strongest signal, connected first. The
/// error is Windows' own, for the network list only.
fn read() -> Result<Vec<Network>, WIN32_ERROR> {
    let Some(c) = Client::open() else { return Ok(Vec::new()) };
    let Some(guid) = c.interface() else { return Ok(Vec::new()) };
    let mut out: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
    let err = unsafe { WlanGetAvailableNetworkList(c.0, &guid, 0, None, &mut out) };
    if err != 0 {
        return Err(WIN32_ERROR(err));
    }
    if out.is_null() {
        return Ok(Vec::new());
    }
    let raw: Vec<Network> = unsafe {
        let n = (*out).dwNumberOfItems as usize;
        let items = std::slice::from_raw_parts((*out).Network.as_ptr(), n);
        items
            .iter()
            .filter(|i| i.dot11BssType.0 == 1)
            .map(|i| {
                let ssid = ssid_text(&i.dot11Ssid);
                let known = i.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0;
                let profile = if known { profile_text(&i.strProfileName) } else { ssid.clone() };
                Network {
                    ssid,
                    signal: i.wlanSignalQuality.min(100) as u8,
                    auth: auth_of(i.bSecurityEnabled.as_bool(), i.dot11DefaultAuthAlgorithm),
                    known,
                    connected: i.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                    profile,
                }
            })
            .collect()
    };
    unsafe { WlanFreeMemory(out as _) };
    Ok(tidy(raw))
}

/// Hidden names dropped, doubles merged, connected first, then by signal.
pub fn tidy(raw: Vec<Network>) -> Vec<Network> {
    let mut v: Vec<Network> = Vec::new();
    for n in raw.into_iter().filter(|n| !n.ssid.is_empty()) {
        match v.iter_mut().find(|m| m.ssid == n.ssid) {
            Some(m) => {
                m.signal = m.signal.max(n.signal);
                m.connected |= n.connected;
                if n.known && !m.known {
                    m.known = true;
                    m.profile = n.profile;
                }
            }
            None => v.push(n),
        }
    }
    v.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.known.cmp(&a.known)).then(b.signal.cmp(&a.signal)).then(a.ssid.cmp(&b.ssid)));
    v
}

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            _ => o.push(ch),
        }
    }
    o
}

/// The profile Windows stores for a network joined from here; None when it cannot be built.
pub fn profile_xml(ssid: &str, auth: Auth, password: Option<&str>) -> Option<String> {
    let name = xml_escape(ssid);
    let (algo, key) = match (auth, password) {
        (Auth::Open, _) => ("open", None),
        (Auth::Wpa2Psk, Some(p)) if valid_password(p) => ("WPA2PSK", Some(p)),
        (Auth::Wpa3Sae, Some(p)) if !p.is_empty() && p.len() <= 63 => ("WPA3SAE", Some(p)),
        _ => return None,
    };
    let enc = if auth == Auth::Open { "none" } else { "AES" };
    let shared = key
        .map(|p| format!("<sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", xml_escape(p)))
        .unwrap_or_default();
    Some(format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name><SSIDConfig><SSID><name>{name}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode><MSM><security><authEncryption><authentication>{algo}</authentication><encryption>{enc}</encryption><useOneX>false</useOneX></authEncryption>{shared}</security></MSM></WLANProfile>"
    ))
}

/// A WPA2 passphrase: 8 to 63 characters, or exactly 64 hex digits.
pub fn valid_password(p: &str) -> bool {
    let n = p.chars().count();
    (8..=63).contains(&n) || (n == 64 && p.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Joins `net`; true once Windows reports it connected.
fn join(net: &Network, password: Option<&str>) -> bool {
    let Some(c) = Client::open() else { return false };
    let Some(guid) = c.interface() else { return false };
    let mut made = false;
    let profile = if net.known {
        net.profile.clone()
    } else {
        let Some(xml) = profile_xml(&net.ssid, net.auth, password) else { return false };
        let (xml_w, mut reason) = (wide(&xml), 0u32);
        let err = unsafe { WlanSetProfile(c.0, &guid, 0, PCWSTR(xml_w.as_ptr()), PCWSTR::null(), true, None, &mut reason) };
        if err != 0 {
            return false;
        }
        made = true;
        net.ssid.clone()
    };
    let profile_w = wide(&profile);
    let params = WLAN_CONNECTION_PARAMETERS {
        wlanConnectionMode: wlan_connection_mode_profile,
        strProfile: PCWSTR(profile_w.as_ptr()),
        pDot11Ssid: std::ptr::null_mut(),
        pDesiredBssidList: std::ptr::null_mut(),
        dot11BssType: DOT11_BSS_TYPE(1),
        dwFlags: 0,
    };
    let started = unsafe { WlanConnect(c.0, &guid, &params, None) } == 0;
    let joined = started && wait_connected(&net.ssid);
    if made && !joined {
        // A profile with a wrong passphrase would keep failing and hide the real prompt.
        unsafe { WlanDeleteProfile(c.0, &guid, PCWSTR(profile_w.as_ptr()), None) };
    }
    joined
}

fn wait_connected(ssid: &str) -> bool {
    for _ in 0..12 {
        std::thread::sleep(Duration::from_millis(800));
        if read().unwrap_or_default().iter().any(|n| n.ssid == ssid && n.connected) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(ssid: &str, signal: u8, connected: bool, known: bool) -> Network {
        Network { ssid: ssid.into(), signal, auth: Auth::Wpa2Psk, known, connected, profile: ssid.into() }
    }

    /// Needs a Wi-Fi adapter: `cargo test wlan_reads -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn wlan_reads_the_networks_around() {
        for n in read().unwrap() {
            println!("{} {}% {:?} known={} connected={}", n.ssid, n.signal, n.auth, n.known, n.connected);
        }
    }

    #[test]
    fn the_list_merges_doubles_and_puts_the_connected_one_first() {
        let v = tidy(vec![net("a", 40, false, false), net("", 90, false, false), net("b", 20, true, true), net("a", 70, false, false)]);
        assert_eq!(v.iter().map(|n| (n.ssid.as_str(), n.signal)).collect::<Vec<_>>(), vec![("b", 20), ("a", 70)]);
    }

    #[test]
    fn saved_networks_come_before_new_ones_of_the_same_state() {
        let v = tidy(vec![net("new", 90, false, false), net("saved", 30, false, true)]);
        assert_eq!(v[0].ssid, "saved");
    }

    #[test]
    fn passphrases_follow_the_wpa2_rules() {
        assert!(!valid_password("short"));
        assert!(valid_password("12345678"));
        assert!(valid_password(&"a".repeat(63)));
        assert!(!valid_password(&"z".repeat(64)));
        assert!(valid_password(&"ab12".repeat(16)));
    }

    #[test]
    fn a_profile_escapes_the_name_and_key_and_refuses_a_bad_key() {
        let x = profile_xml("A&B <1>", Auth::Wpa2Psk, Some("pa\"ss&word")).unwrap();
        assert!(x.contains("<name>A&amp;B &lt;1&gt;</name>"));
        assert!(x.contains("pa&quot;ss&amp;word"));
        assert!(x.contains("WPA2PSK"));
        assert!(profile_xml("x", Auth::Wpa2Psk, Some("short")).is_none());
        assert!(profile_xml("x", Auth::Wpa2Psk, None).is_none());
        assert!(profile_xml("x", Auth::Other, Some("12345678")).is_none());
        let open = profile_xml("cafe", Auth::Open, None).unwrap();
        assert!(open.contains("<authentication>open</authentication>") && !open.contains("sharedKey"));
    }

    #[test]
    fn what_a_network_needs_follows_its_security_and_profile() {
        let mut n = net("a", 50, false, false);
        assert!(n.needs_password() && n.joinable());
        n.known = true;
        assert!(!n.needs_password());
        n.known = false;
        n.auth = Auth::Other;
        assert!(!n.joinable());
        n.auth = Auth::Open;
        assert!(!n.needs_password() && !n.secured());
    }
}
