//! Wi-Fi, Bluetooth, airplane mode and hotspot (Windows.Devices.Radios, NetworkOperators).
//!
//! One worker thread (MTA) owns the WinRT radio objects. Widgets send it commands and get a
//! `RadioMsg` through `events::post_data` (tagged `Kind::Wifi`; every widget downcasts it).
//! `StateChanged` and network-status callbacks only enqueue a refresh, so bursts coalesce.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};

use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
use windows::Foundation::TypedEventHandler;
use windows::Networking::Connectivity::{NetworkInformation, NetworkStatusChangedEventHandler};
use windows::Networking::NetworkOperators::{NetworkOperatorTetheringManager, TetheringOperationStatus, TetheringOperationalState};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

use crate::events;
use crate::widgets::Kind;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hotspot {
    /// No internet connection profile or no tethering support.
    #[default]
    Unavailable,
    Off,
    On { clients: u32 },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RadioSnap {
    /// None when the machine has no such radio.
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    /// At least one radio exists and every radio is off.
    pub airplane: bool,
    pub has_radios: bool,
    pub ssid: Option<String>,
    pub hotspot: Hotspot,
}

#[derive(Clone, Debug)]
pub enum RadioMsg {
    Snap(RadioSnap),
    /// An operation was refused or failed: open this `ms-settings:` page instead.
    Fallback { kind: Kind, uri: &'static str },
}

enum Cmd {
    Refresh,
    SetWifi(bool),
    SetBluetooth(bool),
    ToggleAirplane,
    ToggleHotspot,
}

static TX: OnceLock<Sender<Cmd>> = OnceLock::new();
static LAST: Mutex<Option<RadioSnap>> = Mutex::new(None);

/// Starts the worker (once) and asks it for a fresh snapshot.
pub fn start() {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel();
        let own = tx.clone();
        std::thread::spawn(move || run(rx, own));
        tx
    });
    let _ = tx.send(Cmd::Refresh);
}

/// Last snapshot posted by the worker, for widgets that attach later.
pub fn last() -> Option<RadioSnap> {
    LAST.lock().ok().and_then(|g| g.clone())
}

fn send(c: Cmd) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(c);
    }
}

pub fn refresh() {
    send(Cmd::Refresh);
}
pub fn set_wifi(on: bool) {
    send(Cmd::SetWifi(on));
}
pub fn set_bluetooth(on: bool) {
    send(Cmd::SetBluetooth(on));
}
pub fn toggle_airplane() {
    send(Cmd::ToggleAirplane);
}
pub fn toggle_hotspot() {
    send(Cmd::ToggleHotspot);
}

/// Airplane mode: radios exist and all are off.
pub fn is_airplane(states: &[bool]) -> bool {
    !states.is_empty() && states.iter().all(|s| !s)
}

/// Target state of every radio when airplane mode is switched. Turning it off restores the
/// radios that were on before (all of them when nothing was remembered).
pub fn airplane_targets(current: &[bool], remembered: &[bool], enable: bool) -> Vec<bool> {
    if enable {
        return vec![false; current.len()];
    }
    if remembered.len() == current.len() && remembered.iter().any(|s| *s) {
        remembered.to_vec()
    } else {
        vec![true; current.len()]
    }
}

struct Worker {
    radios: Vec<Radio>,
    remembered: Vec<bool>,
    subscribed: Vec<String>,
    tx: Sender<Cmd>,
}

fn run(rx: Receiver<Cmd>, tx: Sender<Cmd>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let _ = Radio::RequestAccessAsync().and_then(|op| op.get());
    watch_network(tx.clone());
    let mut w = Worker { radios: Vec::new(), remembered: Vec::new(), subscribed: Vec::new(), tx };
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        batch.extend(rx.try_iter());
        w.reload();
        for cmd in batch {
            w.apply(cmd);
        }
        w.reload();
        publish(w.snapshot());
    }
}

fn watch_network(tx: Sender<Cmd>) {
    let h = NetworkStatusChangedEventHandler::new(move |_| {
        let _ = tx.send(Cmd::Refresh);
        Ok(())
    });
    let _ = NetworkInformation::NetworkStatusChanged(&h);
}

fn publish(s: RadioSnap) {
    if let Ok(mut g) = LAST.lock() {
        *g = Some(s.clone());
    }
    events::post_data(Kind::Wifi, RadioMsg::Snap(s));
}

fn fallback(kind: Kind, uri: &'static str) {
    events::post_data(Kind::Wifi, RadioMsg::Fallback { kind, uri });
}

impl Worker {
    /// Re-reads the radio list (devices can come and go) and subscribes to new ones.
    fn reload(&mut self) {
        let Ok(list) = Radio::GetRadiosAsync().and_then(|op| op.get()) else { return };
        self.radios = list.into_iter().collect();
        for r in &self.radios {
            let name = r.Name().map(|n| n.to_string()).unwrap_or_default();
            if self.subscribed.contains(&name) {
                continue;
            }
            let tx = self.tx.clone();
            let h = TypedEventHandler::<Radio, windows::core::IInspectable>::new(move |_, _| {
                let _ = tx.send(Cmd::Refresh);
                Ok(())
            });
            if r.StateChanged(&h).is_ok() {
                self.subscribed.push(name);
            }
        }
    }

    fn states(&self) -> Vec<bool> {
        self.radios.iter().map(|r| r.State().map(|s| s == RadioState::On).unwrap_or(false)).collect()
    }

    fn of_kind(&self, k: RadioKind) -> Option<bool> {
        let mut found = None;
        for r in &self.radios {
            if r.Kind().ok() == Some(k) {
                found = Some(found.unwrap_or(false) || r.State().map(|s| s == RadioState::On).unwrap_or(false));
            }
        }
        found
    }

    fn snapshot(&self) -> RadioSnap {
        let wifi = self.of_kind(RadioKind::WiFi);
        RadioSnap {
            wifi,
            bluetooth: self.of_kind(RadioKind::Bluetooth),
            airplane: is_airplane(&self.states()),
            has_radios: !self.radios.is_empty(),
            ssid: if wifi == Some(true) { ssid() } else { None },
            hotspot: hotspot_state(),
        }
    }

    fn apply(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Refresh => {}
            Cmd::SetWifi(on) => self.set_kind(RadioKind::WiFi, on, Kind::Wifi, "ms-settings:network-wifi"),
            Cmd::SetBluetooth(on) => self.set_kind(RadioKind::Bluetooth, on, Kind::Bluetooth, "ms-settings:bluetooth"),
            Cmd::ToggleAirplane => self.toggle_airplane(),
            Cmd::ToggleHotspot => toggle_hotspot_now(),
        }
    }

    fn set_one(&self, r: &Radio, on: bool) -> bool {
        let state = if on { RadioState::On } else { RadioState::Off };
        matches!(r.SetStateAsync(state).and_then(|op| op.get()), Ok(RadioAccessStatus::Allowed))
    }

    fn set_kind(&mut self, k: RadioKind, on: bool, kind: Kind, uri: &'static str) {
        let mut ok = true;
        for r in self.radios.iter().filter(|r| r.Kind().ok() == Some(k)) {
            ok &= self.set_one(r, on);
        }
        if !ok {
            fallback(kind, uri);
        }
    }

    fn toggle_airplane(&mut self) {
        let current = self.states();
        let enable = !is_airplane(&current);
        if enable {
            self.remembered = current.clone();
        }
        let targets = airplane_targets(&current, &self.remembered, enable);
        let mut ok = true;
        for (r, on) in self.radios.iter().zip(targets) {
            ok &= self.set_one(r, on);
        }
        if !ok {
            fallback(Kind::Airplane, "ms-settings:network-airplanemode");
        }
    }
}

fn ssid() -> Option<String> {
    let profile = NetworkInformation::GetInternetConnectionProfile().ok()?;
    let s = profile.WlanConnectionProfileDetails().ok()?.GetConnectedSsid().ok()?.to_string();
    (!s.is_empty()).then_some(s)
}

fn tethering() -> Option<NetworkOperatorTetheringManager> {
    let profile = NetworkInformation::GetInternetConnectionProfile().ok()?;
    NetworkOperatorTetheringManager::CreateFromConnectionProfile(&profile).ok()
}

fn hotspot_state() -> Hotspot {
    let Some(m) = tethering() else { return Hotspot::Unavailable };
    match m.TetheringOperationalState() {
        Ok(TetheringOperationalState::On) => Hotspot::On { clients: m.ClientCount().unwrap_or(0) },
        Ok(_) => Hotspot::Off,
        Err(_) => Hotspot::Unavailable,
    }
}

fn toggle_hotspot_now() {
    let result = (|| -> windows::core::Result<bool> {
        let m = tethering().ok_or_else(windows::core::Error::empty)?;
        let on = m.TetheringOperationalState()? == TetheringOperationalState::On;
        let res = if on { m.StopTetheringAsync()?.get()? } else { m.StartTetheringAsync()?.get()? };
        Ok(res.Status()? == TetheringOperationStatus::Success)
    })();
    if !matches!(result, Ok(true)) {
        fallback(Kind::Hotspot, "ms-settings:network-mobilehotspot");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airplane_detection() {
        assert!(!is_airplane(&[]));
        assert!(!is_airplane(&[true, false]));
        assert!(is_airplane(&[false, false]));
    }

    #[test]
    fn airplane_enable_turns_everything_off() {
        assert_eq!(airplane_targets(&[true, false, true], &[], true), vec![false, false, false]);
    }

    #[test]
    fn airplane_disable_restores_remembered_set() {
        assert_eq!(airplane_targets(&[false, false, false], &[true, false, true], false), vec![true, false, true]);
    }

    #[test]
    fn airplane_disable_without_memory_turns_all_on() {
        assert_eq!(airplane_targets(&[false, false], &[], false), vec![true, true]);
        assert_eq!(airplane_targets(&[false, false], &[false, false], false), vec![true, true]);
        assert_eq!(airplane_targets(&[false, false], &[true], false), vec![true, true]);
    }
}
