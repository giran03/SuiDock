//! Temperatures Windows hands out without admin rights or a driver: each graphics card's
//! sensor (the one Task Manager shows) and each drive's own. The CPU's die temperature is
//! not among them. Reading can wait on a sleeping disk, so call from a worker thread.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Wdk::Graphics::Direct3D::{
    D3DKMTCloseAdapter, D3DKMTEnumAdapters2, D3DKMTQueryAdapterInfo, D3DKMT_ADAPTERINFO, D3DKMT_ADAPTERREGISTRYINFO,
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_CLOSEADAPTER, D3DKMT_ENUMADAPTERS2, D3DKMT_QUERYADAPTERINFO, KMTQAITYPE_ADAPTERPERFDATA,
    KMTQAITYPE_ADAPTERREGISTRYINFO, KMTQUERYADAPTERINFOTYPE,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, StorageDeviceTemperatureProperty, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_ID,
    STORAGE_PROPERTY_QUERY,
};
use windows::Win32::System::IO::DeviceIoControl;

/// The key of the ACPI thermal zone, which the widget reads through WMI.
pub const ZONE: &str = "zone";

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// What the settings keep: "gpu:<name>" or "drive:<model>", numbered when repeated.
    pub key: String,
    pub name: String,
    at: At,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Gpu(u32, u32),
    Drive(u32),
}

impl At {
    /// The symbol for this kind of hardware.
    fn icon(self) -> &'static str {
        match self {
            At::Gpu(..) => "developer_board",
            At::Drive(_) => "hard_drive",
        }
    }
}

fn plausible(c: f32) -> bool {
    (1.0..=150.0).contains(&c)
}

fn query<T>(adapter: u32, kind: KMTQUERYADAPTERINFOTYPE, out: &mut T) -> bool {
    let mut q = D3DKMT_QUERYADAPTERINFO {
        hAdapter: adapter,
        Type: kind,
        pPrivateDriverData: (out as *mut T).cast(),
        PrivateDriverDataSize: std::mem::size_of::<T>() as u32,
    };
    unsafe { D3DKMTQueryAdapterInfo(&mut q) }.is_ok()
}

/// Calls `each` with every graphics adapter's handle and LUID, closing the handles after.
fn adapters(mut each: impl FnMut(u32, (u32, u32))) {
    let mut list = [D3DKMT_ADAPTERINFO::default(); 16];
    let mut e = D3DKMT_ENUMADAPTERS2 { NumAdapters: list.len() as u32, pAdapters: list.as_mut_ptr() };
    if unsafe { D3DKMTEnumAdapters2(&mut e) }.is_err() {
        return;
    }
    for a in list.iter().take(e.NumAdapters as usize) {
        each(a.hAdapter, (a.AdapterLuid.LowPart, a.AdapterLuid.HighPart as u32));
        let _ = unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: a.hAdapter }) };
    }
}

fn gpu_temp(adapter: u32) -> Option<f32> {
    let mut perf = D3DKMT_ADAPTER_PERFDATA::default();
    // Reported in tenths of a degree; adapters without a sensor say 0.
    query(adapter, KMTQAITYPE_ADAPTERPERFDATA, &mut perf).then(|| perf.Temperature as f32 / 10.0).filter(|c| plausible(*c))
}

struct Drive(HANDLE);

impl Drive {
    /// Opened with no access rights, which queries allow and admin rights are not needed for.
    fn open(n: u32) -> Option<Drive> {
        let path: Vec<u16> = format!(r"\\.\PhysicalDrive{n}").encode_utf16().chain(Some(0)).collect();
        unsafe {
            CreateFileW(PCWSTR(path.as_ptr()), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None)
        }
        .ok()
        .map(Drive)
    }

    /// A storage property's bytes, as far as the driver filled them.
    fn property(&self, id: STORAGE_PROPERTY_ID) -> Option<Vec<u8>> {
        let q = STORAGE_PROPERTY_QUERY { PropertyId: id, QueryType: PropertyStandardQuery, ..Default::default() };
        let mut out = vec![0u8; 1024];
        let mut got = 0u32;
        unsafe {
            DeviceIoControl(
                self.0,
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some((&q as *const STORAGE_PROPERTY_QUERY).cast()),
                std::mem::size_of_val(&q) as u32,
                Some(out.as_mut_ptr().cast()),
                out.len() as u32,
                Some(&mut got),
                None,
            )
        }
        .ok()?;
        out.truncate(got as usize);
        Some(out)
    }

    fn temp(&self) -> Option<f32> {
        temp_in(&self.property(StorageDeviceTemperatureProperty)?)
    }

    fn model(&self) -> Option<String> {
        model_in(&self.property(StorageDeviceProperty)?)
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The first sensor of a STORAGE_TEMPERATURE_DATA_DESCRIPTOR: a u16 count at byte 12, then
/// entries from byte 24, each with its i16 temperature after a u16 index.
fn temp_in(d: &[u8]) -> Option<f32> {
    let word = |at: usize| Some(i16::from_le_bytes([*d.get(at)?, *d.get(at + 1)?]));
    if word(12)? < 1 {
        return None;
    }
    Some(f32::from(word(26)?)).filter(|c| plausible(*c))
}

/// The product name of a STORAGE_DEVICE_DESCRIPTOR: the u32 at byte 16 is where its
/// zero-ended text starts.
fn model_in(d: &[u8]) -> Option<String> {
    let at = u32::from_le_bytes(d.get(16..20)?.try_into().ok()?) as usize;
    let text = d.get(at..).filter(|_| at > 0)?;
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    let name = String::from_utf8_lossy(&text[..end]).trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Adds a source under a name no earlier one has.
fn push(out: &mut Vec<Source>, prefix: &str, name: String, at: At) {
    let same = out.iter().filter(|s| s.name == name || s.name.starts_with(&format!("{name} #"))).count();
    let name = if same == 0 { name } else { format!("{name} #{}", same + 1) };
    out.push(Source { key: format!("{prefix}:{name}"), name, at });
}

/// Every source that gives a reading now: graphics cards first, then drives.
fn scan() -> Vec<Source> {
    let mut out = Vec::new();
    adapters(|a, (low, high)| {
        if gpu_temp(a).is_none() {
            return;
        }
        // A virtual display repeats its card's sensor under no name: leave those out.
        let mut info = D3DKMT_ADAPTERREGISTRYINFO::default();
        if !query(a, KMTQAITYPE_ADAPTERREGISTRYINFO, &mut info) {
            return;
        }
        let end = info.AdapterString.iter().position(|&c| c == 0).unwrap_or(info.AdapterString.len());
        let name = String::from_utf16_lossy(&info.AdapterString[..end]);
        if !name.is_empty() {
            push(&mut out, "gpu", name, At::Gpu(low, high));
        }
    });
    for n in 0..16 {
        let Some(d) = Drive::open(n).filter(|d| d.temp().is_some()) else { continue };
        push(&mut out, "drive", d.model().unwrap_or_else(|| format!("Drive {n}")), At::Drive(n));
    }
    out
}

static FOUND: Mutex<Option<(Vec<Source>, Instant)>> = Mutex::new(None);

fn found(max_age: Option<Duration>) -> Vec<Source> {
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((list, at)) = found.as_ref() {
        if max_age.is_none_or(|age| at.elapsed() < age) {
            return list.clone();
        }
    }
    let list = scan();
    *found = Some((list.clone(), Instant::now()));
    list
}

/// The sources to offer, scanned once and again when a reading fails.
pub fn sources() -> Vec<Source> {
    found(None)
}

fn read_at(at: At) -> Option<f32> {
    match at {
        At::Gpu(low, high) => {
            let mut c = None;
            adapters(|a, luid| {
                if luid == (low, high) {
                    c = gpu_temp(a);
                }
            });
            c
        }
        At::Drive(n) => Drive::open(n)?.temp(),
    }
}

/// The chosen source, else (for "" or one that is gone) the first there is.
fn pick<'a>(list: &'a [Source], key: &str) -> Option<&'a Source> {
    list.iter().find(|s| s.key == key).or_else(|| list.first())
}

/// The reading for `key` with its source's name and its hardware's symbol. None when there
/// is no card or drive to read, which leaves the thermal zone.
pub fn read(key: &str) -> Option<(String, &'static str, f32)> {
    if key == ZONE {
        return None;
    }
    let attempt = |list: Vec<Source>| {
        let s = pick(&list, key)?;
        Some((s.name.clone(), s.at.icon(), read_at(s.at)?))
    };
    // A card reset or a drive unplugged changes where things are: look again, not too often.
    attempt(sources()).or_else(|| attempt(found(Some(Duration::from_secs(60)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_are_read_within_their_bytes() {
        let mut d = vec![0u8; 40];
        assert_eq!(temp_in(&d), None);
        d[12] = 1;
        d[26] = 47;
        assert_eq!(temp_in(&d), Some(47.0));
        assert_eq!(temp_in(&d[..20]), None);
        d[16] = 30;
        d[30..34].copy_from_slice(b"SSD ");
        assert_eq!(model_in(&d).as_deref(), Some("SSD"));
        d[16] = 200;
        assert_eq!(model_in(&d), None);
    }

    #[test]
    fn repeated_names_are_numbered_and_a_missing_choice_falls_back() {
        let mut list = Vec::new();
        push(&mut list, "drive", "SSD".into(), At::Drive(0));
        push(&mut list, "drive", "SSD".into(), At::Drive(1));
        assert_eq!(list[1].key, "drive:SSD #2");
        assert_eq!(pick(&list, "drive:SSD #2"), Some(&list[1]));
        assert_eq!(pick(&list, "gpu:gone"), Some(&list[0]));
        assert_eq!(pick(&[], ""), None);
    }

    /// `cargo test temps_on_this_pc -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn temps_on_this_pc() {
        for s in scan() {
            println!("{}: {:?}", s.key, read_at(s.at));
        }
    }
}
