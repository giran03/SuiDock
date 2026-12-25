//! The live side of the volume mixer and the microphone popup: the default device's level and,
//! for the output, every program with an audio session (Core Audio session API).
//!
//! One worker thread per open popup, in its own COM apartment. It reads about once a second
//! (the microphone's meter more often) and applies changes, keeping only the latest of those
//! that pile up, so a dragged slider cannot flood the audio service. It ends when the popup
//! drops its `Sender`. Reading a meter never records: it does not open the microphone.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::core::{Interface, GUID, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, S_OK};
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eMultimedia, eRender, AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2,
    IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};

use super::audio::device_props;
use crate::events;
use crate::widgets::Kind;

/// Context of the popup's own changes. It differs from the dock widgets' context, so they
/// hear of these changes and redraw.
const MIXER_CONTEXT: GUID = GUID::from_u128(0x8c2a7f13_4b9e_4e0a_a6d2_71c5e9b30f42);
const READ_EVERY: Duration = Duration::from_millis(1000);
const METER_EVERY: Duration = Duration::from_millis(80);
/// The least time between two rounds of changes.
const APPLY_GAP: Duration = Duration::from_millis(30);
/// A peak above this counts as making sound.
const AUDIBLE: f32 = 0.001;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Output,
    Input,
}

impl Flow {
    /// The widget whose popup this is, which tags its events.
    pub fn kind(self) -> Kind {
        match self {
            Flow::Output => Kind::Volume,
            Flow::Input => Kind::Microphone,
        }
    }
}

/// What makes sessions one row.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AppKey {
    System,
    /// The program's path, lower case.
    Exe(String),
    /// A process whose program could not be read.
    Pid(u32),
    /// A session without one process: its own identifier.
    Other(String),
}

pub fn key_of(system: bool, path: &str, pid: u32, instance: &str) -> AppKey {
    if system {
        AppKey::System
    } else if !path.is_empty() {
        AppKey::Exe(path.to_lowercase())
    } else if pid != 0 {
        AppKey::Pid(pid)
    } else {
        AppKey::Other(instance.to_string())
    }
}

/// One session, or (after `group`) one program.
#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub key: AppKey,
    pub name: String,
    /// The program's path for its icon; empty when unknown.
    pub path: String,
    pub level: f32,
    pub muted: bool,
    pub active: bool,
    pub sounding: bool,
}

/// One row per key, in the order first met: the loudest session's level, muted only when all
/// its sessions are, active or sounding when any is.
pub fn group(sessions: Vec<App>) -> Vec<App> {
    let mut at: HashMap<AppKey, usize> = HashMap::new();
    let mut out: Vec<App> = Vec::new();
    for s in sessions {
        match at.get(&s.key) {
            Some(&i) => {
                let a = &mut out[i];
                a.level = a.level.max(s.level);
                a.muted &= s.muted;
                a.active |= s.active;
                a.sounding |= s.sounding;
                if a.name.is_empty() {
                    a.name = s.name;
                }
            }
            None => {
                at.insert(s.key.clone(), out.len());
                out.push(s);
            }
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Master,
    App(AppKey),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Level(f32),
    Mute(bool),
}

/// A change and its number, so a reading taken before it was applied can be told apart.
#[derive(Clone, Debug, PartialEq)]
pub struct Cmd {
    pub seq: u64,
    /// The endpoint it was meant for: a level never carries over to another device.
    pub endpoint: String,
    pub target: Target,
    pub change: Change,
}

/// Keeps the latest change of each sort for each target, in the order they first came.
pub fn coalesce(batch: Vec<Cmd>) -> Vec<Cmd> {
    let mut out: Vec<Cmd> = Vec::new();
    for c in batch {
        let same = |o: &&mut Cmd| o.target == c.target && std::mem::discriminant(&o.change) == std::mem::discriminant(&c.change);
        match out.iter_mut().find(same) {
            Some(o) => *o = c,
            None => out.push(c),
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// The default device's endpoint id; empty when there is none.
    pub endpoint: String,
    /// The default device's name; None when there is none.
    pub device: Option<String>,
    /// Its level (0..1) and mute.
    pub master: Option<(f32, bool)>,
    pub apps: Vec<App>,
    /// The programs could not be listed.
    pub apps_failed: bool,
    /// The last change applied before this was read.
    pub seq: u64,
}

/// Posted to the popup, tagged with `Flow::kind`. `id` tells a popup its own worker.
#[derive(Debug)]
pub enum MixMsg {
    Snapshot { id: u64, snap: Snapshot },
    Peak { id: u64, peak: f32 },
}

/// Starts a worker. Returns its id and where to send changes; dropping the sender ends it.
pub fn start(flow: Flow) -> (u64, Sender<Cmd>) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = channel();
    let spawned = std::thread::Builder::new().name("suidock-mixer".into()).spawn(move || unsafe {
        let initialised = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        // Everything that holds COM objects lives inside `run`.
        run(id, flow, rx);
        if initialised {
            CoUninitialize();
        }
    });
    if let Err(e) = spawned {
        crate::log(&format!("mixer worker: {e}"));
    }
    (id, tx)
}

/// The handles of the last reading, which changes are applied to.
#[derive(Default)]
struct Handles {
    /// The endpoint they belong to.
    id: String,
    endpoint: Option<IAudioEndpointVolume>,
    meter: Option<IAudioMeterInformation>,
    apps: HashMap<AppKey, Vec<ISimpleAudioVolume>>,
    /// Program names by path, read once.
    names: HashMap<String, String>,
}

fn run(id: u64, flow: Flow, rx: Receiver<Cmd>) {
    let kind = flow.kind();
    let mut handles = Handles::default();
    let mut seq = 0;
    let mut peak = 0.0f32;
    let mut read_at = Instant::now();
    let mut meter_at = Instant::now();
    loop {
        let now = Instant::now();
        if now >= read_at {
            let mut snap = read(flow, &mut handles);
            snap.seq = seq;
            events::post_data(kind, MixMsg::Snapshot { id, snap });
            read_at = Instant::now() + READ_EVERY;
        }
        if flow == Flow::Input && now >= meter_at {
            let next = handles.meter.as_ref().and_then(|m| unsafe { m.GetPeakValue() }.ok()).unwrap_or(0.0);
            if (next - peak).abs() > 0.01 || (next == 0.0 && peak != 0.0) {
                peak = next;
                events::post_data(kind, MixMsg::Peak { id, peak });
            }
            meter_at = Instant::now() + METER_EVERY;
        }
        let due = if flow == Flow::Input { read_at.min(meter_at) } else { read_at };
        match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(first) => {
                let batch: Vec<Cmd> = std::iter::once(first).chain(rx.try_iter()).collect();
                seq = batch.iter().map(|c| c.seq).max().unwrap_or(seq);
                for c in coalesce(batch.into_iter().filter(|c| c.endpoint == handles.id).collect()) {
                    apply(&handles, &c);
                }
                std::thread::sleep(APPLY_GAP);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn apply(h: &Handles, c: &Cmd) {
    unsafe {
        match (&c.target, c.change) {
            (Target::Master, Change::Level(v)) => {
                if let Some(ep) = &h.endpoint {
                    let _ = ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), &MIXER_CONTEXT);
                }
            }
            (Target::Master, Change::Mute(m)) => {
                if let Some(ep) = &h.endpoint {
                    let _ = ep.SetMute(m, &MIXER_CONTEXT);
                }
            }
            (Target::App(key), change) => {
                for v in h.apps.get(key).into_iter().flatten() {
                    let _ = match change {
                        Change::Level(l) => v.SetMasterVolume(l.clamp(0.0, 1.0), &MIXER_CONTEXT),
                        Change::Mute(m) => v.SetMute(m, &MIXER_CONTEXT),
                    };
                }
            }
        }
    }
}

/// Reads the default device afresh, so a switched or unplugged one is followed.
fn read(flow: Flow, h: &mut Handles) -> Snapshot {
    let mut snap = Snapshot::default();
    h.id.clear();
    h.endpoint = None;
    h.meter = None;
    h.apps.clear();
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return snap };
        let (data_flow, role) = match flow {
            Flow::Output => (eRender, eMultimedia),
            Flow::Input => (eCapture, eConsole),
        };
        let Ok(dev) = en.GetDefaultAudioEndpoint(data_flow, role) else { return snap };
        snap.device = Some(device_props(&dev).0);
        h.id = take(dev.GetId());
        snap.endpoint = h.id.clone();
        h.endpoint = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok();
        snap.master = h.endpoint.as_ref().and_then(|ep| Some((ep.GetMasterVolumeLevelScalar().ok()?, ep.GetMute().ok()?.as_bool())));
        if flow == Flow::Input {
            h.meter = dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok();
            return snap;
        }
        match dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None).and_then(|m| sessions(&m, h)) {
            Ok(list) => snap.apps = group(list),
            Err(e) => {
                snap.apps_failed = true;
                crate::log(&format!("audio sessions: {e}"));
            }
        }
    }
    snap
}

unsafe fn sessions(manager: &IAudioSessionManager2, h: &mut Handles) -> windows::core::Result<Vec<App>> {
    let list = manager.GetSessionEnumerator()?;
    let mut out = Vec::new();
    for i in 0..list.GetCount()? {
        // A session can end while it is being read: leave it out.
        let Ok(control) = list.GetSession(i) else { continue };
        let Ok(state) = control.GetState() else { continue };
        if state == AudioSessionStateExpired {
            continue;
        }
        let Ok(two) = control.cast::<IAudioSessionControl2>() else { continue };
        let Ok(volume) = control.cast::<ISimpleAudioVolume>() else { continue };
        let (Ok(level), Ok(muted)) = (volume.GetMasterVolume(), volume.GetMute()) else { continue };
        let system = two.IsSystemSoundsSession() == S_OK;
        let pid = if system { 0 } else { two.GetProcessId().unwrap_or(0) };
        let path = process_path(pid).unwrap_or_default();
        let instance = if pid == 0 && !system { take(two.GetSessionInstanceIdentifier()) } else { String::new() };
        let key = key_of(system, &path, pid, &instance);
        let name = if system {
            "System sounds".to_string()
        } else {
            let own = take(control.GetDisplayName());
            // A name starting with @ points into a resource file.
            if !own.trim().is_empty() && !own.starts_with('@') {
                own
            } else if path.is_empty() {
                "Unknown app".to_string()
            } else {
                h.names.entry(path.clone()).or_insert_with(|| program_name(&path)).clone()
            }
        };
        let sounding = control.cast::<IAudioMeterInformation>().and_then(|m| m.GetPeakValue()).is_ok_and(|p| p > AUDIBLE);
        h.apps.entry(key.clone()).or_default().push(volume);
        out.push(App { key, name, path, level, muted: muted.as_bool(), active: state == AudioSessionStateActive, sounding });
    }
    Ok(out)
}

/// Reads a string Windows allocated for the caller, and frees it.
unsafe fn take(s: windows::core::Result<PWSTR>) -> String {
    let Ok(s) = s else { return String::new() };
    let out = s.to_string().unwrap_or_default();
    CoTaskMemFree(Some(s.0 as *const _));
    out
}

fn process_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(p);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// The file name without its extension, its first letter in capitals.
pub fn stem_name(path: &str) -> String {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let mut chars = stem.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// What the program calls itself (its file description), else its file name.
pub fn program_name(path: &str) -> String {
    file_description(path).filter(|d| !d.trim().is_empty()).map_or_else(|| stem_name(path), |d| d.trim().to_string())
}

fn file_description(path: &str) -> Option<String> {
    unsafe {
        let file = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, None, size, block.as_mut_ptr() as *mut _).ok()?;
        let query = |sub: &str| {
            let sub = HSTRING::from(sub);
            let (mut at, mut len) = (std::ptr::null_mut(), 0u32);
            let found = VerQueryValueW(block.as_ptr() as *const _, PCWSTR(sub.as_ptr()), &mut at, &mut len).as_bool();
            (found && !at.is_null() && len > 0).then_some((at, len))
        };
        // The first language the file carries: a pair of words.
        let (lang, len) = query(r"\VarFileInfo\Translation")?;
        if len < 4 {
            return None;
        }
        let lang = std::ptr::read_unaligned(lang as *const [u16; 2]);
        let (text, chars) = query(&format!(r"\StringFileInfo\{:04x}{:04x}\FileDescription", lang[0], lang[1]))?;
        let text = std::slice::from_raw_parts(text as *const u16, chars as usize);
        Some(String::from_utf16_lossy(text).trim_end_matches('\0').to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(key: AppKey, level: f32, muted: bool, active: bool) -> App {
        App { key, name: String::new(), path: String::new(), level, muted, active, sounding: false }
    }

    #[test]
    fn sessions_of_one_program_are_one_row() {
        let chrome = key_of(false, r"C:\Apps\Chrome.exe", 10, "");
        let other_process = key_of(false, r"c:\apps\chrome.EXE", 11, "");
        assert_eq!(chrome, other_process);
        let mut named = session(other_process, 0.8, false, true);
        named.name = "Chrome".into();
        let rows = group(vec![session(chrome.clone(), 0.3, true, false), session(AppKey::System, 1.0, false, false), named]);
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].key.clone(), rows[0].name.as_str(), rows[0].level, rows[0].muted, rows[0].active), (chrome, "Chrome", 0.8, false, true));
    }

    #[test]
    fn a_row_is_muted_only_when_all_its_sessions_are() {
        let k = AppKey::Pid(7);
        assert!(group(vec![session(k.clone(), 1.0, true, false), session(k, 1.0, true, false)])[0].muted);
    }

    #[test]
    fn sessions_without_a_program_stay_apart() {
        assert_eq!(key_of(true, r"C:\x.exe", 4, ""), AppKey::System);
        assert_eq!(key_of(false, "", 4, "a"), AppKey::Pid(4));
        assert_ne!(key_of(false, "", 0, "a"), key_of(false, "", 0, "b"));
    }

    fn cmd(seq: u64, target: Target, change: Change) -> Cmd {
        Cmd { seq, endpoint: String::new(), target, change }
    }

    #[test]
    fn piled_up_changes_keep_the_latest() {
        let app = Target::App(AppKey::Pid(1));
        let out = coalesce(vec![
            cmd(1, Target::Master, Change::Level(0.1)),
            cmd(2, app.clone(), Change::Level(0.5)),
            cmd(3, Target::Master, Change::Mute(false)),
            cmd(4, Target::Master, Change::Level(0.9)),
            cmd(5, app.clone(), Change::Level(0.6)),
        ]);
        assert_eq!(out, vec![cmd(4, Target::Master, Change::Level(0.9)), cmd(5, app, Change::Level(0.6)), cmd(3, Target::Master, Change::Mute(false))]);
    }

    #[test]
    fn a_name_comes_from_the_file_name() {
        assert_eq!(stem_name(r"C:\Program Files\x\spotify.exe"), "Spotify");
        assert_eq!(stem_name(""), "");
    }

    /// Reads this PC's sessions without changing anything. Run with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn lists_this_pcs_sessions() {
        super::super::audio::mta();
        let mut h = Handles::default();
        let out = read(Flow::Output, &mut h);
        let input = read(Flow::Input, &mut Handles::default());
        println!(
            "output device: {}, master read: {}, rows: {}, sessions: {}, with a path: {}, active: {}, sounding: {}, failed: {}",
            out.device.is_some(),
            out.master.is_some(),
            out.apps.len(),
            h.apps.values().map(Vec::len).sum::<usize>(),
            out.apps.iter().filter(|a| !a.path.is_empty()).count(),
            out.apps.iter().filter(|a| a.active).count(),
            out.apps.iter().filter(|a| a.sounding).count(),
            out.apps_failed,
        );
        println!("input device: {}, master read: {}", input.device.is_some(), input.master.is_some());
        assert!(!out.apps_failed);
    }
}
