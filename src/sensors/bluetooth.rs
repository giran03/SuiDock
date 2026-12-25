//! Paired Bluetooth devices: which are connected and how charged they are
//! (Windows.Devices.Enumeration). The radio itself is in `sensors/radios.rs`.
//!
//! One worker thread (MTA) reads the list when asked and posts it through `events::post_data`
//! (tagged `Kind::Bluetooth`). Requests that pile up are answered by one read.
//!
//! Audio devices can also be connected, disconnected and made the default output. Their sound
//! endpoints are matched by container; the request goes to the Bluetooth audio driver
//! (`KSPROPSETID_BtAudio`), and the outcome is read back from the endpoints.

use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{Array, Interface, GUID, HSTRING, PCWSTR, PWSTR};
use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind};
use windows::Foundation::IPropertyValue;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IDeviceTopology, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_UNPLUGGED,
};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, KSIDENTIFIER, KSIDENTIFIER_0, KSIDENTIFIER_0_0, KSPROPERTY_ONESHOT_DISCONNECT, KSPROPERTY_ONESHOT_RECONNECT, KSPROPERTY_TYPE_GET, KSPROPSETID_BtAudio,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToGUID;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows_collections::IIterable;

use crate::events;
use crate::sensors::audio;
use crate::widgets::Kind;

const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const CATEGORY: &str = "System.Devices.Aep.Category";
const AEP_CONTAINER: &str = "System.Devices.Aep.ContainerId";
const CONTAINER: &str = "System.Devices.ContainerId";
/// The battery level Windows Settings shows, set on one of the device's driver nodes.
const BATTERY: &str = "{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub connected: bool,
    /// Percent; None when the device does not report it.
    pub battery: Option<u8>,
    /// Windows' category, such as "Audio.Headphone"; empty when it has none.
    pub category: String,
    /// What ties the classic and low-energy halves of one device together.
    pub container: u128,
}

#[derive(Clone, Debug)]
pub struct BtMsg(pub Vec<Device>);

static TX: OnceLock<Sender<()>> = OnceLock::new();
static LAST: Mutex<Option<Vec<Device>>> = Mutex::new(None);

/// Starts the worker (once) and asks it for a fresh list.
pub fn refresh() {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || run(rx));
        tx
    });
    let _ = tx.send(());
}

/// The last list read, for widgets that attach later.
pub fn last() -> Option<Vec<Device>> {
    LAST.lock().ok().and_then(|g| g.clone())
}

fn run(rx: Receiver<()>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut failed = false;
    while rx.recv().is_ok() {
        let _ = rx.try_iter().count();
        match read() {
            Ok(list) => {
                failed = false;
                if let Ok(mut g) = LAST.lock() {
                    *g = Some(list.clone());
                }
                events::post_data(Kind::Bluetooth, BtMsg(list));
            }
            // Logged once per run of failures; the last good list stays.
            Err(e) if !failed => {
                failed = true;
                crate::log(&format!("Bluetooth devices: {e}"));
            }
            Err(_) => {}
        }
    }
}

fn find(filter: &HSTRING, properties: &[&str], kind: DeviceInformationKind) -> windows::core::Result<Vec<DeviceInformation>> {
    let wanted: IIterable<HSTRING> = properties.iter().map(|p| HSTRING::from(*p)).collect::<Vec<_>>().into();
    let found = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(filter, &wanted, kind)?.get()?;
    Ok(found.into_iter().collect())
}

fn property(d: &DeviceInformation, key: &str) -> Option<IPropertyValue> {
    d.Properties().ok()?.Lookup(&HSTRING::from(key)).ok()?.cast().ok()
}

fn guid(d: &DeviceInformation, key: &str) -> u128 {
    property(d, key).and_then(|p| p.GetGuid().ok()).unwrap_or(GUID::zeroed()).to_u128()
}

fn category(d: &DeviceInformation) -> String {
    let mut all = Array::<HSTRING>::new();
    match property(d, CATEGORY) {
        Some(p) if p.GetStringArray(&mut all).is_ok() => all.first().map(|c| c.to_string()).unwrap_or_default(),
        _ => String::new(),
    }
}

/// Battery levels by container, from the driver nodes under the Bluetooth bus.
fn batteries() -> windows::core::Result<Vec<(u128, u8)>> {
    let nodes = find(&HSTRING::from(r#"System.Devices.DeviceInstanceId:~<"BTH""#), &[BATTERY, CONTAINER], DeviceInformationKind::Device)?;
    Ok(nodes
        .iter()
        .filter_map(|n| {
            let level = property(n, BATTERY)?.GetUInt8().ok()?;
            Some((guid(n, CONTAINER), level.min(100)))
        })
        .filter(|(container, _)| *container != 0)
        .collect())
}

fn read() -> windows::core::Result<Vec<Device>> {
    let selectors = [BluetoothDevice::GetDeviceSelectorFromPairingState(true)?, BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)?];
    let mut all = Vec::new();
    for filter in &selectors {
        for d in find(filter, &[CONNECTED, CATEGORY, AEP_CONTAINER], DeviceInformationKind::AssociationEndpoint)? {
            all.push(Device {
                name: d.Name()?.to_string(),
                connected: property(&d, CONNECTED).and_then(|p| p.GetBoolean().ok()).unwrap_or(false),
                battery: None,
                category: category(&d),
                container: guid(&d, AEP_CONTAINER),
            });
        }
    }
    // A missing battery level is no reason to lose the list.
    let levels = batteries().unwrap_or_default();
    Ok(merge(all, &levels))
}

// --- audio devices ----------------------------------------------------------------------

/// PKEY_Device_ContainerId.
const PKEY_CONTAINER: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c), pid: 2 };
/// The container of everything built into the computer, which is never a paired device.
const SYSTEM_CONTAINER: u128 = 0x00000000_0000_0000_ffff_ffffffffffff;
/// How long each action may take before it counts as failed.
const CONNECT_LIMIT: Duration = Duration::from_secs(15);
const DISCONNECT_LIMIT: Duration = Duration::from_secs(10);
const SWITCH_LIMIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(500);

/// A sound endpoint (playback or recording) that belongs to some device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioEnd {
    pub id: String,
    pub container: u128,
    /// Plays sound; else it records.
    pub render: bool,
    /// Ready to use; else unplugged, which is how a paired device that is away shows.
    pub active: bool,
    pub default: bool,
}

#[derive(Clone, Debug)]
pub struct AudioMsg(pub Vec<AudioEnd>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Connect,
    Disconnect,
    PlayHere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The device state now is what was asked for.
    Done,
    /// The request was sent and the state did not change.
    Unchanged,
    /// Windows or the driver took no request.
    Refused,
    /// The request did not come back in time.
    NoAnswer,
}

/// Where the latest action on a device stands: no outcome yet while it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub act: Act,
    pub outcome: Option<Outcome>,
}

/// An action ended; the status says how.
#[derive(Clone, Copy, Debug)]
pub struct ActDone;

/// Process-wide: every monitor's list shows the same progress.
static STATUS: Mutex<BTreeMap<u128, Status>> = Mutex::new(BTreeMap::new());

pub fn status(container: u128) -> Option<Status> {
    STATUS.lock().ok().and_then(|s| s.get(&container).copied())
}

fn set_status(container: u128, status: Status) {
    if let Ok(mut s) = STATUS.lock() {
        s.insert(container, status);
    }
}

/// Drops the results of actions that ended, so an old failure does not greet a new list.
pub fn forget_results() {
    if let Ok(mut s) = STATUS.lock() {
        s.retain(|_, st| st.outcome.is_none());
    }
}

/// Whether the endpoints show what `act` asked for.
pub fn reached(act: Act, ends: &[AudioEnd], container: u128) -> bool {
    let mut own = ends.iter().filter(|e| e.container == container);
    match act {
        Act::Connect => own.any(|e| e.active),
        Act::Disconnect => !own.any(|e| e.active),
        Act::PlayHere => own.any(|e| e.render && e.default),
    }
}

fn com_string(p: PWSTR) -> Option<String> {
    let s = unsafe { p.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

fn container_of(device: &IMMDevice) -> Option<u128> {
    unsafe {
        let value = device.OpenPropertyStore(STGM_READ).ok()?.GetValue(&PKEY_CONTAINER).ok()?;
        PropVariantToGUID(&value).ok().map(|g| g.to_u128())
    }
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Every playback and recording endpoint that is ready or unplugged.
fn audio_ends() -> windows::core::Result<Vec<AudioEnd>> {
    let en = enumerator()?;
    let mut out = Vec::new();
    for flow in [eRender, eCapture] {
        unsafe {
            let default = en.GetDefaultAudioEndpoint(flow, eConsole).ok().and_then(|d| d.GetId().ok()).and_then(com_string);
            let all = en.EnumAudioEndpoints(flow, DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0))?;
            for i in 0..all.GetCount()? {
                let Ok(device) = all.Item(i) else { continue };
                let Some(container) = container_of(&device).filter(|c| *c != 0 && *c != SYSTEM_CONTAINER) else { continue };
                let Some(id) = device.GetId().ok().and_then(com_string) else { continue };
                let active = device.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE);
                let is_default = default.as_deref() == Some(id.as_str());
                out.push(AudioEnd { id, container, render: flow == eRender, active, default: is_default });
            }
        }
    }
    Ok(out)
}

/// Reads the sound endpoints on a worker; they arrive as `AudioMsg`.
pub fn request_audio() {
    std::thread::spawn(|| {
        audio::mta();
        if let Ok(ends) = audio_ends() {
            events::post_data(Kind::Bluetooth, AudioMsg(ends));
        }
    });
}

/// The audio driver's control behind an endpoint: the device its first connector leads to.
fn driver(en: &IMMDeviceEnumerator, endpoint: &str) -> windows::core::Result<(String, IKsControl)> {
    unsafe {
        let device = en.GetDevice(PCWSTR(HSTRING::from(endpoint).as_ptr()))?;
        let topology: IDeviceTopology = device.Activate(CLSCTX_ALL, None)?;
        let other = topology.GetConnector(0)?.GetDeviceIdConnectedTo()?;
        let id = com_string(other).unwrap_or_default();
        let adapter = en.GetDevice(PCWSTR(HSTRING::from(id.as_str()).as_ptr()))?;
        Ok((id, adapter.Activate(CLSCTX_ALL, None)?))
    }
}

/// Asks the Bluetooth audio driver to connect or disconnect: a property read with no data.
fn one_shot(control: &IKsControl, connect: bool) -> windows::core::Result<()> {
    let wanted = if connect { KSPROPERTY_ONESHOT_RECONNECT } else { KSPROPERTY_ONESHOT_DISCONNECT };
    let property = KSIDENTIFIER {
        Anonymous: KSIDENTIFIER_0 { Anonymous: KSIDENTIFIER_0_0 { Set: KSPROPSETID_BtAudio, Id: wanted.0 as u32, Flags: KSPROPERTY_TYPE_GET } },
    };
    let mut returned = 0;
    unsafe { control.KsProperty(&property, std::mem::size_of::<KSIDENTIFIER>() as u32, std::ptr::null_mut(), 0, &mut returned) }
}

/// Sends the request to each driver filter behind the device's endpoints (a headset has one for
/// music and one for calls); true when one took it.
fn send(container: u128, connect: bool) -> windows::core::Result<bool> {
    let en = enumerator()?;
    let mut tried: Vec<String> = Vec::new();
    let mut taken = false;
    for end in audio_ends()?.iter().filter(|e| e.container == container) {
        let Ok((id, control)) = driver(&en, &end.id) else { continue };
        if !tried.contains(&id) {
            taken |= one_shot(&control, connect).is_ok();
            tried.push(id);
        }
    }
    Ok(taken)
}

/// Sends the request and waits, up to `limit`, for the endpoints to show it.
fn attempt(container: u128, act: Act, endpoint: &str, limit: Duration) -> Outcome {
    let deadline = Instant::now() + limit;
    match act {
        Act::PlayHere => audio::set_default_output(endpoint.to_string()),
        Act::Connect | Act::Disconnect => {
            if !send(container, act == Act::Connect).unwrap_or(false) {
                return Outcome::Refused;
            }
        }
    }
    while Instant::now() < deadline {
        if audio_ends().is_ok_and(|ends| reached(act, &ends, container)) {
            return Outcome::Done;
        }
        std::thread::sleep(POLL);
    }
    Outcome::Unchanged
}

/// Runs `act` on the device in `container` with a time limit, unless one is running there.
/// `endpoint` is the output to switch to, for `PlayHere`. UI thread.
pub fn start(container: u128, act: Act, endpoint: String) {
    if status(container).is_some_and(|s| s.outcome.is_none()) {
        return;
    }
    set_status(container, Status { act, outcome: None });
    let limit = match act {
        Act::Connect => CONNECT_LIMIT,
        Act::Disconnect => DISCONNECT_LIMIT,
        Act::PlayHere => SWITCH_LIMIT,
    };
    std::thread::spawn(move || {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            audio::mta();
            let _ = tx.send(attempt(container, act, &endpoint, limit));
        });
        // A driver call that hangs is left behind.
        let outcome = rx.recv_timeout(limit + Duration::from_secs(2)).unwrap_or(Outcome::NoAnswer);
        if outcome != Outcome::Done {
            crate::log(&format!("Bluetooth audio {act:?}: {outcome:?}"));
        }
        set_status(container, Status { act, outcome: Some(outcome) });
        events::post_data(Kind::Bluetooth, ActDone);
    });
}

// --- low battery ------------------------------------------------------------------------

/// A battery at or under this raises the alert, and it must pass the second to raise another.
const ALERT_AT: u8 = 20;
const REARM_ABOVE: u8 = 30;

/// Which devices can still raise the alert: those last seen above the limit.
#[derive(Debug, Default)]
pub struct LowWatch(BTreeMap<u128, bool>);

impl LowWatch {
    /// Takes in a list and returns the connected devices whose battery just fell to the limit.
    pub fn update<'a>(&mut self, devices: &'a [Device]) -> Vec<&'a Device> {
        let mut fell = Vec::new();
        for d in devices.iter().filter(|d| d.connected && d.container != 0) {
            let Some(level) = d.battery else { continue };
            let armed = self.0.entry(d.container).or_insert(level > ALERT_AT);
            if *armed && level <= ALERT_AT {
                *armed = false;
                fell.push(d);
            } else if level > REARM_ABOVE {
                *armed = true;
            }
        }
        fell
    }
}

/// One entry for each device, with its battery level: connected ones first, then by name.
fn merge(found: Vec<Device>, levels: &[(u128, u8)]) -> Vec<Device> {
    let mut out: Vec<Device> = Vec::new();
    for d in found.into_iter().filter(|d| !d.name.is_empty()) {
        let same = |o: &&mut Device| if d.container == 0 { o.container == 0 && o.name == d.name } else { o.container == d.container };
        match out.iter_mut().find(same) {
            Some(o) => {
                o.connected |= d.connected;
                if o.category.is_empty() {
                    o.category = d.category;
                }
            }
            None => out.push(d),
        }
    }
    for d in &mut out {
        d.battery = levels.iter().find(|(c, _)| *c == d.container).map(|(_, level)| *level);
    }
    out.sort_by_cached_key(|d| (!d.connected, d.name.to_lowercase()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, connected: bool, container: u128) -> Device {
        Device { name: name.into(), connected, container, ..Default::default() }
    }

    #[test]
    fn the_two_halves_of_a_device_become_one_with_its_battery() {
        let le = Device { category: "Input.Mouse".into(), ..dev("Mouse", true, 7) };
        let got = merge(vec![dev("Mouse", false, 7), le, dev("", true, 9)], &[(7, 60)]);
        assert_eq!(got, vec![Device { battery: Some(60), category: "Input.Mouse".into(), ..dev("Mouse", true, 7) }]);
    }

    #[test]
    fn connected_devices_come_first_and_unknown_containers_stay_apart() {
        let got = merge(vec![dev("b", false, 0), dev("z", true, 0), dev("a", false, 0)], &[(0, 5)]);
        assert_eq!(got.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["z", "a", "b"]);
    }

    #[test]
    fn the_low_battery_alert_fires_once_and_rearms_above_thirty() {
        let at = |level| vec![Device { battery: Some(level), ..dev("Pad", true, 7) }];
        let mut watch = LowWatch::default();
        let fired: Vec<bool> = [50, 20, 15, 25, 20, 30, 19, 31, 18].into_iter().map(|l| !watch.update(&at(l)).is_empty()).collect();
        assert_eq!(fired, [false, true, false, false, false, false, false, false, true]);
    }

    #[test]
    fn no_alert_without_a_fall_from_above() {
        let mut watch = LowWatch::default();
        let low = Device { battery: Some(10), ..dev("Pad", true, 7) };
        assert!(watch.update(std::slice::from_ref(&low)).is_empty());
        assert!(watch.update(std::slice::from_ref(&low)).is_empty());
        // A level from a device that is away, or one that cannot be told apart, is ignored.
        assert!(watch.update(&[Device { battery: Some(90), ..dev("Away", false, 8) }, Device { battery: Some(90), ..dev("?", true, 0) }]).is_empty());
        assert!(watch.0.len() == 1);
    }

    #[test]
    fn an_action_counts_only_when_the_endpoints_show_it() {
        let end = |container, render, active, default| AudioEnd { container, render, active, default, ..Default::default() };
        let ends = [end(7, true, false, false), end(7, false, true, true), end(8, true, true, true)];
        assert!(reached(Act::Connect, &ends, 7) && !reached(Act::Disconnect, &ends, 7));
        assert!(!reached(Act::Connect, &ends, 9) && reached(Act::Disconnect, &ends, 9));
        // The default microphone is not the default output.
        assert!(!reached(Act::PlayHere, &ends, 7) && reached(Act::PlayHere, &ends, 8));
    }

    /// Counts, without names, the paired devices that have sound endpoints with a driver control:
    /// `cargo test matches_audio_endpoints -- --ignored --nocapture`. Sends nothing.
    #[test]
    #[ignore]
    fn matches_audio_endpoints() {
        audio::mta();
        let devices = read().unwrap();
        let ends = audio_ends().unwrap();
        let en = enumerator().unwrap();
        let matched: Vec<&AudioEnd> = ends.iter().filter(|e| devices.iter().any(|d| d.container == e.container)).collect();
        let with_audio = devices.iter().filter(|d| ends.iter().any(|e| e.container == d.container)).count();
        let controls = matched.iter().filter(|e| driver(&en, &e.id).is_ok()).count();
        println!("{} paired, {with_audio} with audio, {} endpoints matched ({} active), {controls} of them with a driver control", devices.len(), matched.len(), matched.iter().filter(|e| e.active).count());
        // The walk to the driver, on every endpoint, so it is tried without a Bluetooth headset too.
        println!("{} endpoints in all, {} lead to a driver control", ends.len(), ends.iter().filter(|e| driver(&en, &e.id).is_ok()).count());
    }

    /// Reads this computer's devices: `cargo test reads_the_paired_devices -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn reads_the_paired_devices() {
        for d in read().unwrap() {
            println!("{} connected={} battery={:?} {}", d.name, d.connected, d.battery, d.category);
        }
    }
}
