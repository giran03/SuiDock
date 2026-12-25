//! Default audio endpoints. Windows pushes changes through IAudioEndpointVolumeCallback
//! (volume, mute) and IMMNotificationClient (default device switched); both post events to
//! the UI thread, where the widget calls `rebind` on a device change.
//!
//! `Audio::new()` follows the default render device (Volume, Audio output); `Audio::capture()`
//! the default microphone, whose events are `MicMsg` values tagged `Kind::Microphone`.
//! Listing and switching output devices (`request_outputs`, `set_default_output`) and the
//! microphone "in use" registry watcher run on short-lived or dedicated worker threads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::{implement, GUID, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioMeterInformation, IAudioEndpointVolume,IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, MMDeviceEnumerator, AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};

use crate::events::{self, Event};
use crate::widgets::Kind;

/// Context passed with our own changes so the callback does not echo them back.
const OWN_CONTEXT: GUID = GUID::from_u128(0x5d1d0c4b_7a0e_4a6b_9a55_2f6c9e0a51d0);

/// PKEY_Device_FriendlyName.
const FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
/// PKEY_AudioEndpoint_FormFactor.
const FORM_FACTOR: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e), pid: 0 };
/// EndpointFormFactor value for "unknown".
const FORM_UNKNOWN: u32 = 10;
/// How often the meter looks again for the output it should be on (a new default, or the
/// chosen one coming back).
const METER_REBIND: Duration = Duration::from_secs(5);
/// More channels than this and the sides are not told apart.
const MAX_CHANNELS: usize = 32;

/// One output's level meter, for the dock's music pulse. UI thread only (COM is
/// already initialised there). It reads how loud the output is, never the sound.
#[derive(Default)]
pub struct Meter {
    meter: Option<IAudioMeterInformation>,
    bound: Option<Instant>,
    /// The output asked for when the meter was bound.
    wanted: String,
}

impl Meter {
    /// The meter of the output asked for, looked for again every few seconds.
    fn bind(&mut self, wanted: &str) -> Option<&IAudioMeterInformation> {
        if self.wanted != wanted || self.bound.is_none_or(|t| t.elapsed() >= METER_REBIND) {
            self.bound = Some(Instant::now());
            wanted.clone_into(&mut self.wanted);
            self.meter = open_meter(wanted);
        }
        self.meter.as_ref()
    }

    /// Like `peak`, for the left and right channels apart; both alike on a mono output.
    pub fn sides(&mut self, wanted: &str) -> [f32; 2] {
        let whole = self.peak(wanted);
        let Some(meter) = self.bind(wanted) else { return [0.0; 2] };
        unsafe {
            let count = meter.GetMeteringChannelCount().unwrap_or(0) as usize;
            // The meter wants room for exactly as many channels as it has.
            let mut peaks = vec![0.0f32; count.min(MAX_CHANNELS)];
            if peaks.len() < 2 || peaks.len() != count || meter.GetChannelsPeakValues(&mut peaks).is_err() {
                return [whole; 2];
            }
            [peaks[0], peaks[1]]
        }
    }

    /// The loudest sample just played, 0..1, on the output `wanted` (an endpoint id), or on
    /// the default one when that is empty or not connected. 0 without an output device.
    pub fn peak(&mut self, wanted: &str) -> f32 {
        let Some(meter) = self.bind(wanted) else { return 0.0 };
        match unsafe { meter.GetPeakValue() } {
            Ok(peak) => peak,
            Err(_) => {
                self.meter = None;
                0.0
            }
        }
    }
}

/// Default capture device's level meter (`eCapture`), UI thread only.
#[derive(Default)]
pub struct CaptureMeter {
    meter: Option<IAudioMeterInformation>,
    bound: Option<Instant>,
}

impl CaptureMeter {
    pub fn reset(&mut self) {
        self.meter = None;
        self.bound = None;
    }

    pub fn peak(&mut self) -> f32 {
        if self.bound.is_none_or(|t| t.elapsed() >= METER_REBIND) {
            self.bound = Some(Instant::now());
            self.meter = unsafe {
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .ok()
                    .and_then(|en| en.GetDefaultAudioEndpoint(eCapture, eConsole).ok())
                    .and_then(|d| d.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok())
            };
        }
        let Some(m) = self.meter.as_ref() else { return 0.0 };
        match unsafe { m.GetPeakValue() } {
            Ok(p) => p,
            Err(_) => {
                self.meter = None;
                0.0
            }
        }
    }
}

/// Microphone events (posted as `Kind::Microphone` data).
#[derive(Clone, Debug, PartialEq)]
pub enum MicMsg {
    State { muted: bool },
    DeviceChanged,
    InUse(bool),
    /// The active microphones, for the popup.
    Inputs(Vec<OutDevice>),
    /// Switching the default microphone failed.
    SwitchFailed,
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCallback {
    capture: bool,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if let Some(d) = unsafe { data.as_ref() } {
            if d.guidEventContext != OWN_CONTEXT {
                if self.capture {
                    events::post_data(Kind::Microphone, MicMsg::State { muted: d.bMuted.as_bool() });
                } else {
                    events::post(Event::Volume { level: d.fMasterVolume, muted: d.bMuted.as_bool() });
                }
            }
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceCallback {
    capture: bool,
}

impl IMMNotificationClient_Impl for DeviceCallback_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> windows::core::Result<()> {
        if self.capture {
            if flow == eCapture && role == eConsole {
                events::post_data(Kind::Microphone, MicMsg::DeviceChanged);
            }
        } else if flow == eRender && role == eMultimedia {
            events::post(Event::AudioDeviceChanged);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

pub struct Audio {
    enumerator: IMMDeviceEnumerator,
    endpoint: Option<IAudioEndpointVolume>,
    volume_cb: IAudioEndpointVolumeCallback,
    device_cb: IMMNotificationClient,
    pub name: String,
    /// EndpointFormFactor of the bound device (10 = unknown).
    pub form_factor: u32,
    flow: EDataFlow,
}

impl Audio {
    /// Follows the default render device.
    pub fn new() -> Option<Audio> {
        Self::open(false)
    }

    /// Follows the default capture device (microphone).
    pub fn capture() -> Option<Audio> {
        Self::open(true)
    }

    fn open(capture: bool) -> Option<Audio> {
        unsafe {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device_cb: IMMNotificationClient = DeviceCallback { capture }.into();
            enumerator.RegisterEndpointNotificationCallback(&device_cb).ok()?;
            let mut a = Audio {
                enumerator,
                endpoint: None,
                volume_cb: VolumeCallback { capture }.into(),
                device_cb,
                name: String::new(),
                form_factor: FORM_UNKNOWN,
                flow: if capture { eCapture } else { eRender },
            };
            a.rebind();
            Some(a)
        }
    }

    /// True when a default device is bound.
    pub fn has_device(&self) -> bool {
        self.endpoint.is_some()
    }

    /// Re-attaches to the current default device.
    pub fn rebind(&mut self) {
        unsafe {
            if let Some(old) = self.endpoint.take() {
                let _ = old.UnregisterControlChangeNotify(&self.volume_cb);
            }
            self.name.clear();
            self.form_factor = FORM_UNKNOWN;
            let role = if self.flow == eCapture { eConsole } else { eMultimedia };
            let Ok(dev) = self.enumerator.GetDefaultAudioEndpoint(self.flow, role) else { return };
            (self.name, self.form_factor) = device_props(&dev);
            if let Ok(ep) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                let _ = ep.RegisterControlChangeNotify(&self.volume_cb);
                self.endpoint = Some(ep);
            }
        }
    }

    /// Current (level 0..1, muted); None when there is no device.
    pub fn state(&self) -> Option<(f32, bool)> {
        let ep = self.endpoint.as_ref()?;
        unsafe { Some((ep.GetMasterVolumeLevelScalar().ok()?, ep.GetMute().ok()?.as_bool())) }
    }

    pub fn set_level(&self, level: f32) {
        if let Some(ep) = &self.endpoint {
            unsafe {
                let _ = ep.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), &OWN_CONTEXT);
            }
        }
    }

    pub fn set_muted(&self, muted: bool) {
        if let Some(ep) = &self.endpoint {
            unsafe {
                let _ = ep.SetMute(muted, &OWN_CONTEXT);
            }
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        unsafe {
            if let Some(ep) = self.endpoint.take() {
                let _ = ep.UnregisterControlChangeNotify(&self.volume_cb);
            }
            let _ = self.enumerator.UnregisterEndpointNotificationCallback(&self.device_cb);
        }
    }
}

/// Whether `device` plays sound rather than records it.
pub fn is_output(device: &IMMDevice) -> bool {
    use windows::core::Interface;
    device.cast::<windows::Win32::Media::Audio::IMMEndpoint>().is_ok_and(|e| unsafe { e.GetDataFlow() }.is_ok_and(|f| f == eRender))
}

fn open_meter(wanted: &str) -> Option<IAudioMeterInformation> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let chosen = (!wanted.is_empty())
            .then(|| {
                let id: Vec<u16> = wanted.encode_utf16().chain(std::iter::once(0)).collect();
                en.GetDevice(PCWSTR(id.as_ptr())).ok()
            })
            .flatten()
            .filter(|d| d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE) && is_output(d));
        let device = match chosen {
            Some(d) => d,
            None => en.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?,
        };
        device.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok()
    }
}

pub(crate) fn device_props(dev: &IMMDevice) -> (String, u32) {
    let mut name = String::new();
    let mut form = FORM_UNKNOWN;
    unsafe {
        if let Ok(store) = dev.OpenPropertyStore(STGM_READ) {
            if let Ok(v) = store.GetValue(&FRIENDLY_NAME) {
                name = v.to_string();
            }
            if let Ok(v) = store.GetValue(&FORM_FACTOR) {
                form = u32::try_from(&v).unwrap_or(FORM_UNKNOWN);
            }
        }
    }
    (name, form)
}

// --- output device list and switching ---------------------------------------------------

/// CLSID_PolicyConfigClient and IID_IPolicyConfig (undocumented, stable since Vista).
pub const POLICY_CONFIG_CLSID: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
#[cfg(test)]
pub const POLICY_CONFIG_IID: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

#[derive(Clone, Debug, PartialEq)]
pub struct OutDevice {
    pub id: String,
    pub name: String,
    pub form_factor: u32,
    pub is_default: bool,
}

/// Results for `Kind::AudioOutput`.
#[derive(Clone, Debug)]
pub enum OutMsg {
    List(Vec<OutDevice>),
    /// Switching the default failed (interface missing or refused): open Sound settings.
    Failed,
}

/// `headphones` for headphones and headsets, `speaker` otherwise.
pub fn output_icon(form_factor: u32) -> &'static str {
    match form_factor {
        3 | 5 => "headphones",
        _ => "speaker",
    }
}

pub(crate) fn list_outputs() -> Vec<OutDevice> {
    list_devices(eRender)
}

fn list_devices(flow: EDataFlow) -> Vec<OutDevice> {
    let mut out = Vec::new();
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        let default_id = en
            .GetDefaultAudioEndpoint(flow, eConsole)
            .ok()
            .and_then(|d| d.GetId().ok())
            .and_then(|p| p.to_string().ok());
        let Ok(coll) = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { return out };
        for i in 0..coll.GetCount().unwrap_or(0) {
            let Ok(dev) = coll.Item(i) else { continue };
            let Some(id) = dev.GetId().ok().and_then(|p| p.to_string().ok()) else { continue };
            let (name, form_factor) = device_props(&dev);
            let is_default = default_id.as_deref() == Some(id.as_str());
            out.push(OutDevice { id, name, form_factor, is_default });
        }
    }
    out
}

pub(crate) fn mta() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// Lists active output devices on a worker; the result arrives as `OutMsg::List`.
pub fn request_outputs() {
    std::thread::spawn(|| {
        mta();
        events::post_data(Kind::AudioOutput, OutMsg::List(list_outputs()));
    });
}

/// Makes `id` the default output for every role, then re-lists. Posts `OutMsg::Failed` when
/// the undocumented IPolicyConfig interface is unavailable or refuses.
pub fn set_default_output(id: String) {
    std::thread::spawn(move || {
        mta();
        if policy_set_default(&id).is_err() {
            events::post_data(Kind::AudioOutput, OutMsg::Failed);
        }
        events::post_data(Kind::AudioOutput, OutMsg::List(list_outputs()));
    });
}

/// Like `request_outputs`, for microphones; the result arrives as `MicMsg::Inputs`.
pub fn request_inputs() {
    std::thread::spawn(|| {
        mta();
        events::post_data(Kind::Microphone, MicMsg::Inputs(list_devices(eCapture)));
    });
}

/// Like `set_default_output`, for the microphone.
pub fn set_default_input(id: String) {
    std::thread::spawn(move || {
        mta();
        if policy_set_default(&id).is_err() {
            events::post_data(Kind::Microphone, MicMsg::SwitchFailed);
        }
        events::post_data(Kind::Microphone, MicMsg::Inputs(list_devices(eCapture)));
    });
}

#[allow(non_snake_case, dead_code)]
mod policy {
    use super::*;
/// Undocumented IPolicyConfig; only `SetDefaultEndpoint` is called. The slots before it must
/// keep this order (GetMixFormat .. SetPropertyValue).
#[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
pub unsafe trait IPolicyConfig: windows::core::IUnknown {
    pub unsafe fn GetMixFormat(&self, device: PCWSTR, format: *mut *mut core::ffi::c_void) -> windows::core::HRESULT;
    pub unsafe fn GetDeviceFormat(&self, device: PCWSTR, default: i32, format: *mut *mut core::ffi::c_void) -> windows::core::HRESULT;
    pub unsafe fn ResetDeviceFormat(&self, device: PCWSTR) -> windows::core::HRESULT;
    pub unsafe fn SetDeviceFormat(&self, device: PCWSTR, endpoint: *mut core::ffi::c_void, mix: *mut core::ffi::c_void) -> windows::core::HRESULT;
    pub unsafe fn GetProcessingPeriod(&self, device: PCWSTR, default: i32, default_period: *mut i64, min_period: *mut i64) -> windows::core::HRESULT;
    pub unsafe fn SetProcessingPeriod(&self, device: PCWSTR, period: *mut i64) -> windows::core::HRESULT;
    pub unsafe fn GetShareMode(&self, device: PCWSTR, mode: *mut core::ffi::c_void) -> windows::core::HRESULT;
    pub unsafe fn SetShareMode(&self, device: PCWSTR, mode: *mut core::ffi::c_void) -> windows::core::HRESULT;
    pub unsafe fn GetPropertyValue(&self, device: PCWSTR, fx: i32, key: *const PROPERTYKEY, value: *mut core::ffi::c_void) -> windows::core::HRESULT;
    pub unsafe fn SetPropertyValue(&self, device: PCWSTR, fx: i32, key: *const PROPERTYKEY, value: *mut core::ffi::c_void) -> windows::core::HRESULT;
    pub unsafe fn SetDefaultEndpoint(&self, device: PCWSTR, role: ERole) -> windows::core::HRESULT;
    pub unsafe fn SetEndpointVisibility(&self, device: PCWSTR, visible: i32) -> windows::core::HRESULT;
}

}
use policy::IPolicyConfig;

fn policy_set_default(id: &str) -> windows::core::Result<()> {
    unsafe {
        let policy: IPolicyConfig = CoCreateInstance(&POLICY_CONFIG_CLSID, None, CLSCTX_ALL)?;
        let wide = windows::core::HSTRING::from(id);
        for role in [eConsole, eMultimedia, eCommunications] {
            policy.SetDefaultEndpoint(PCWSTR(wide.as_ptr()), role).ok()?;
        }
    }
    Ok(())
}

// --- microphone "in use" ----------------------------------------------------------------

/// True when any app's microphone usage record is open (start set, stop still 0).
pub fn mic_in_use(stamps: &[(u64, u64)]) -> bool {
    stamps.iter().any(|&(start, stop)| start != 0 && stop == 0)
}

static WATCHING: AtomicBool = AtomicBool::new(false);

/// Starts the ConsentStore watcher (once per process); changes arrive as `MicMsg::InUse`.
pub fn watch_mic_usage() {
    if !WATCHING.swap(true, Ordering::SeqCst) {
        std::thread::spawn(consent::watch);
    }
}

mod consent {
    use super::{events, mic_in_use, Kind, MicMsg};
    use windows::core::{w, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_READ,
        REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, RRF_RT_REG_QWORD,
    };
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};

    const KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone");

    fn subkeys(hk: HKEY) -> Vec<String> {
        let mut out = Vec::new();
        for i in 0.. {
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let r = unsafe { RegEnumKeyExW(hk, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) };
            if r != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        out
    }

    fn qword(hk: HKEY, name: PCWSTR) -> Option<u64> {
        let (mut v, mut size) = (0u64, 8u32);
        let r = unsafe { RegGetValueW(hk, None, name, RRF_RT_REG_QWORD, None, Some(&mut v as *mut u64 as *mut _), Some(&mut size)) };
        (r == ERROR_SUCCESS).then_some(v)
    }

    fn open(parent: HKEY, name: &str) -> Option<HKEY> {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut hk = HKEY::default();
        (unsafe { RegOpenKeyExW(parent, PCWSTR(wide.as_ptr()), None, KEY_READ, &mut hk) } == ERROR_SUCCESS).then_some(hk)
    }

    fn stamps_of(parent: HKEY, name: &str) -> Option<(u64, u64)> {
        let hk = open(parent, name)?;
        let r = qword(hk, w!("LastUsedTimeStart")).zip(qword(hk, w!("LastUsedTimeStop")));
        unsafe {
            let _ = RegCloseKey(hk);
        }
        r
    }

    fn read_all(root: HKEY) -> bool {
        let mut stamps = Vec::new();
        for name in subkeys(root) {
            if name == "NonPackaged" {
                if let Some(np) = open(root, &name) {
                    stamps.extend(subkeys(np).iter().filter_map(|c| stamps_of(np, c)));
                    unsafe {
                        let _ = RegCloseKey(np);
                    }
                }
            } else if let Some(s) = stamps_of(root, &name) {
                stamps.push(s);
            }
        }
        mic_in_use(&stamps)
    }

    /// Posts the current state, then waits for the key to change and repeats.
    pub fn watch() {
        let mut last = None;
        loop {
            let mut root = HKEY::default();
            if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, KEY, None, KEY_READ | KEY_NOTIFY, &mut root) } != ERROR_SUCCESS {
                std::thread::sleep(std::time::Duration::from_secs(30));
                continue;
            }
            let Ok(ev) = (unsafe { CreateEventW(None, false, false, None) }) else { return };
            loop {
                let used = read_all(root);
                if last != Some(used) {
                    last = Some(used);
                    events::post_data(Kind::Microphone, MicMsg::InUse(used));
                }
                let filter = REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME;
                let armed = unsafe { RegNotifyChangeKeyValue(root, true, filter, Some(ev), true) };
                if armed != ERROR_SUCCESS || unsafe { WaitForSingleObject(ev, INFINITE) }.0 != 0 {
                    break;
                }
            }
            unsafe {
                let _ = CloseHandle(ev);
                let _ = RegCloseKey(root);
            }
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meter_opens_on_each_real_output_and_falls_back_for_a_missing_one() {
        mta();
        let outputs = list_outputs();
        println!("outputs: {}", outputs.len());
        for d in &outputs {
            let mut m = Meter::default();
            assert!((0.0..=1.0).contains(&m.peak(&d.id)));
            assert!(m.meter.is_some(), "no meter on {}", d.name);
        }
        if !outputs.is_empty() {
            assert!(open_meter("{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}").is_some());
        }
    }

    #[test]
    fn policy_config_guids() {
        assert_eq!(POLICY_CONFIG_CLSID, GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9));
        assert_eq!(POLICY_CONFIG_IID, GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8));
        assert_eq!(<IPolicyConfig as windows::core::Interface>::IID, POLICY_CONFIG_IID);
    }

    #[test]
    fn consent_in_use() {
        assert!(!mic_in_use(&[]));
        assert!(!mic_in_use(&[(100, 200), (0, 0)]));
        assert!(mic_in_use(&[(100, 200), (300, 0)]));
    }

    #[test]
    fn output_icons() {
        assert_eq!(output_icon(3), "headphones");
        assert_eq!(output_icon(5), "headphones");
        assert_eq!(output_icon(1), "speaker");
        assert_eq!(output_icon(10), "speaker");
    }
}
