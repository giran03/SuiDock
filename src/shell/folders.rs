//! Known folders, folder listing, change watching, thumbnails, folder picking and Recycle Bin
//! calls for the file widgets. Everything here that can take time runs on worker threads and
//! reports through `events::post_data`; the UI thread only calls the cheap helpers.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, SIZE, WAIT_EVENT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject};
use windows::Win32::UI::Shell::*;

use crate::events;
use crate::render::image::Pixels;
use crate::widgets::Kind;

/// Most entries a panel shows.
pub const CAP: usize = 60;

/// One file or folder in a listing.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    /// Modified time, seconds since the Unix epoch.
    pub modified: i64,
    pub is_dir: bool,
}

/// Worker result: a folder was scanned.
pub struct Listed {
    pub dir: PathBuf,
    pub entries: Vec<Entry>,
    /// The folder is not there (moved, or its drive is unplugged).
    pub missing: bool,
}

/// Worker result: an icon or thumbnail for `path` (None when the shell had none).
pub struct Thumb {
    pub path: PathBuf,
    pub pixels: Option<Pixels>,
}

/// Worker result: Recycle Bin totals.
pub struct BinInfo {
    pub items: i64,
    pub bytes: i64,
}

// ---- pure helpers ----------------------------------------------------------------------

/// Sorts newest modified first (ties by name) and keeps at most `cap`.
pub fn newest_first(mut v: Vec<Entry>, cap: usize) -> Vec<Entry> {
    v.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v.truncate(cap);
    v
}

/// Entries modified after `seen`.
pub fn count_new(entries: &[Entry], seen: i64) -> usize {
    entries.iter().filter(|e| e.modified > seen).count()
}

/// "1.4 MB" style size.
pub fn human_size(b: u64) -> String {
    const U: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if b < 1024 {
        return format!("{b} B");
    }
    let mut v = b as f64 / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v >= 100.0 { format!("{v:.0} {}", U[i]) } else { format!("{v:.1} {}", U[i]) }
}

// ---- known folders ---------------------------------------------------------------------

fn known(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty()).map(PathBuf::from)
    }
}

/// The folder behind Downloads, Screenshots or Recent.
pub fn known_dir(kind: Kind) -> Option<PathBuf> {
    match kind {
        Kind::Downloads => known(&FOLDERID_Downloads),
        Kind::Recent => known(&FOLDERID_Recent),
        Kind::Screenshots => known(&FOLDERID_Screenshots)
            .filter(|p| p.is_dir())
            .or_else(|| known(&FOLDERID_Pictures).map(|p| p.join("Screenshots"))),
        _ => None,
    }
}

// ---- listing ---------------------------------------------------------------------------

fn unix(t: std::io::Result<std::time::SystemTime>) -> i64 {
    t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// True for files Explorer hides (hidden/system attributes, desktop.ini).
fn hidden(md: &std::fs::Metadata, name: &str) -> bool {
    use std::os::windows::fs::MetadataExt;
    let a = md.file_attributes();
    a & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0 || name.eq_ignore_ascii_case("desktop.ini")
}

/// Plain folder listing, newest first, capped. Worker only.
pub fn list_dir(dir: &Path, cap: usize) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if hidden(&md, &name) || name.ends_with(".crdownload") || name.ends_with(".tmp") {
            continue;
        }
        out.push(Entry { path: e.path(), name, size: md.len(), modified: unix(md.modified()), is_dir: md.is_dir() });
    }
    newest_first(out, cap)
}

/// Target of a .lnk file. Needs COM on the calling thread.
fn resolve_lnk(p: &Path) -> Option<PathBuf> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(p.as_os_str()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        let mut fd = WIN32_FIND_DATAW::default();
        link.GetPath(&mut buf, &mut fd, 0).ok()?;
        let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        (n > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
    }
}

/// Recent items: shortcuts newest first, resolved to their targets, missing targets skipped.
pub fn list_recent(dir: &Path, cap: usize) -> Vec<Entry> {
    let mut links = list_dir(dir, cap * 3);
    links.retain(|e| e.path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")));
    let mut out: Vec<Entry> = Vec::new();
    for l in links {
        let Some(target) = resolve_lnk(&l.path) else { continue };
        let Ok(md) = std::fs::metadata(&target) else { continue };
        if out.iter().any(|e| e.path == target) {
            continue;
        }
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        out.push(Entry { path: target, name, size: md.len(), modified: l.modified, is_dir: md.is_dir() });
        if out.len() >= cap {
            break;
        }
    }
    out
}

/// Scans on a worker thread and posts a `Listed` for `kind`.
pub fn scan(kind: Kind, dir: PathBuf) {
    let _ = std::thread::Builder::new().name("suidock-files".into()).spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let entries = if kind == Kind::Recent { list_recent(&dir, CAP) } else { list_dir(&dir, CAP) };
        let missing = entries.is_empty() && !dir.is_dir();
        events::post_data(kind, Listed { dir, entries, missing });
    });
}

// ---- watching --------------------------------------------------------------------------

/// Watches one folder (non-recursive) while alive; dropping it stops the worker thread.
pub struct Watcher {
    stop: isize,
}

impl Watcher {
    /// `on_change` runs on the worker thread after changes settle (250 ms).
    pub fn start(dir: &Path, on_change: impl Fn() + Send + 'static) -> Option<Watcher> {
        unsafe {
            let stop = CreateEventW(None, true, false, None).ok()?;
            let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE;
            let Ok(change) = FindFirstChangeNotificationW(&HSTRING::from(dir.as_os_str()), false, filter) else {
                let _ = CloseHandle(stop);
                return None;
            };
            let (s, c) = (stop.0 as isize, change.0 as isize);
            let spawned = std::thread::Builder::new().name("suidock-watch".into()).spawn(move || watch_loop(s, c, on_change));
            if spawned.is_err() {
                let _ = FindCloseChangeNotification(change);
                let _ = CloseHandle(stop);
                return None;
            }
            Some(Watcher { stop: s })
        }
    }
}

fn watch_loop(stop: isize, change: isize, on_change: impl Fn()) {
    let (stop, change) = (HANDLE(stop as *mut _), HANDLE(change as *mut _));
    unsafe {
        loop {
            if WaitForMultipleObjects(&[stop, change], false, u32::MAX) != WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                break;
            }
            // Let a burst of writes settle, then notify once.
            if WaitForSingleObject(stop, 250) == WAIT_OBJECT_0 {
                break;
            }
            on_change();
            if FindNextChangeNotification(change).is_err() {
                break;
            }
        }
        let _ = FindCloseChangeNotification(change);
        let _ = CloseHandle(stop);
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(HANDLE(self.stop as *mut _));
        }
    }
}

// ---- icons and thumbnails --------------------------------------------------------------

struct Job {
    kind: Kind,
    path: PathBuf,
    modified: i64,
    px: u32,
    thumb: bool,
    gen: u64,
}

const MAX_THUMB_CACHE: usize = 256;

#[derive(Hash, PartialEq, Eq, Clone)]
struct ThumbKey {
    path: PathBuf,
    modified: i64,
    px: u32,
    thumb: bool,
}

#[derive(Default)]
struct ThumbCache {
    map: HashMap<ThumbKey, Pixels>,
    order: VecDeque<ThumbKey>,
}

impl ThumbCache {
    fn get(&self, key: &ThumbKey) -> Option<Pixels> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: ThumbKey, px: Pixels) {
        if let Some(slot) = self.map.get_mut(&key) {
            *slot = px;
            return;
        }
        while self.order.len() >= MAX_THUMB_CACHE {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, px);
    }

    fn clear(&mut self) -> usize {
        let n = self.map.len();
        self.map.clear();
        self.order.clear();
        n
    }
}

static GEN: AtomicU64 = AtomicU64::new(1);
static TX: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
static THUMB_CACHE: OnceLock<Mutex<ThumbCache>> = OnceLock::new();

fn cache() -> &'static Mutex<ThumbCache> {
    THUMB_CACHE.get_or_init(|| Mutex::new(ThumbCache::default()))
}

pub fn thumb_cache_len() -> usize {
    cache().lock().map(|c| c.map.len()).unwrap_or(0)
}

pub fn clear_thumb_cache() -> usize {
    GEN.fetch_add(1, Ordering::SeqCst);
    cache().lock().map(|mut c| c.clear()).unwrap_or(0)
}

/// Drops queued icon/thumbnail jobs (call when a panel closes).
pub fn cancel_thumbs() {
    GEN.fetch_add(1, Ordering::SeqCst);
}

/// Queues an icon (or thumbnail when `thumb`) of `px` pixels square; the answer comes back as
/// a `Thumb` for `kind`. Cached hits are posted immediately.
pub fn request_image(kind: Kind, path: PathBuf, modified: i64, px: u32, thumb: bool) {
    let key = ThumbKey { path: path.clone(), modified, px, thumb };
    if let Ok(c) = cache().lock() {
        if let Some(cached) = c.get(&key) {
            events::post_data(kind, Thumb { path, pixels: Some(cached) });
            return;
        }
    }
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel::<Job>();
        let _ = std::thread::Builder::new().name("suidock-thumbs".into()).spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            for job in rx {
                if job.gen != GEN.load(Ordering::SeqCst) {
                    continue;
                }
                let key = ThumbKey { path: job.path.clone(), modified: job.modified, px: job.px, thumb: job.thumb };
                let cached = cache().lock().ok().and_then(|c| c.get(&key));
                let pixels = cached.or_else(|| {
                    let extracted = extract(&job.path, job.px, job.thumb);
                    if let Some(ref px_data) = extracted {
                        if let Ok(mut c) = cache().lock() {
                            c.insert(key, px_data.clone());
                        }
                    }
                    extracted
                });
                events::post_data(job.kind, Thumb { path: job.path, pixels });
            }
        });
        Mutex::new(tx)
    });
    if let Ok(tx) = tx.lock() {
        let _ = tx.send(Job { kind, path, modified, px, thumb, gen: GEN.load(Ordering::SeqCst) });
    }
}

fn extract(path: &Path, px: u32, thumb: bool) -> Option<Pixels> {
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None::<&IBindCtx>).ok()?;
        let flags = if thumb { SIIGBF_BIGGERSIZEOK } else { SIIGBF_ICONONLY };
        let hbmp = item.GetImage(SIZE { cx: px as i32, cy: px as i32 }, flags).ok()?;
        let out = bitmap_to_pixels(hbmp);
        let _ = DeleteObject(hbmp.into());
        out
    }
}

unsafe fn bitmap_to_pixels(hbmp: HBITMAP) -> Option<Pixels> {
    let mut bm = BITMAP::default();
    if GetObjectW(hbmp.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let dc = GetDC(None);
    let n = GetDIBits(dc, hbmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
    ReleaseDC(None, dc);
    if n == 0 {
        return None;
    }
    super::icons::normalize_bgra(&mut buf);
    Some(Pixels { w: w as u32, h: h as u32, pbgra: buf })
}

// ---- dialogs and shell actions (call from `app::defer`) -----------------------------------

/// Folder picker (FOS_PICKFOLDERS). Pumps messages, so call it from `app::defer`.
pub fn pick_folder() -> Option<PathBuf> {
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        dlg.SetTitle(w!("Choose a folder")).ok()?;
        dlg.Show(Some(events::target())).ok()?;
        let item = dlg.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        s.filter(|s| !s.is_empty()).map(PathBuf::from)
    }
}

/// Opens Explorer with `path` selected.
pub fn show_in_folder(path: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}

// ---- Recycle Bin -----------------------------------------------------------------------

/// Queries the bin on a worker and posts a `BinInfo` for `Kind::RecycleBin`.
pub fn query_bin_async() {
    let _ = std::thread::Builder::new().name("suidock-bin".into()).spawn(|| {
        let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        let ok = unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info).is_ok() };
        if ok {
            events::post_data(Kind::RecycleBin, BinInfo { items: info.i64NumItems, bytes: info.i64Size });
        }
    });
}

/// Empties the bin. Windows shows its own confirmation (never passes NOCONFIRMATION), so call
/// it from `app::defer`. Re-queries afterwards.
pub fn empty_bin() {
    unsafe {
        let _ = SHEmptyRecycleBinW(Some(events::target()), PCWSTR::null(), 0);
    }
    query_bin_async();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, modified: i64) -> Entry {
        Entry { path: PathBuf::from(name), name: name.into(), size: 0, modified, is_dir: false }
    }

    #[test]
    fn newest_first_and_cap() {
        let v = vec![e("b", 5), e("a", 5), e("old", 1), e("new", 9)];
        let s = newest_first(v, 3);
        let names: Vec<_> = s.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["new", "a", "b"]);
        let many: Vec<Entry> = (0..100).map(|i| e(&format!("f{i}"), i)).collect();
        let s = newest_first(many, CAP);
        assert_eq!(s.len(), CAP);
        assert_eq!(s[0].modified, 99);
    }

    #[test]
    fn new_since_seen() {
        let v = vec![e("a", 10), e("b", 20), e("c", 30)];
        assert_eq!(count_new(&v, 0), 3);
        assert_eq!(count_new(&v, 20), 1);
        assert_eq!(count_new(&v, 30), 0);
        assert_eq!(count_new(&[], 5), 0);
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(10), "10 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(human_size(300 * 1024 * 1024), "300 MB");
    }

    #[test]
    fn lists_a_real_folder_newest_first() {
        let dir = std::env::temp_dir().join(format!("suidock-folders-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        std::fs::write(dir.join("desktop.ini"), b"x").unwrap();
        let l = list_dir(&dir, 10);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].name, "a.txt");
    }

    #[test]
    fn thumb_cache_stores_caps_and_clears() {
        let mut tc = ThumbCache::default();
        let px = Pixels { w: 1, h: 1, pbgra: vec![0, 0, 0, 255] };
        for i in 0..(MAX_THUMB_CACHE + 10) {
            let k = ThumbKey { path: PathBuf::from(format!("f{i}.png")), modified: 1, px: 64, thumb: true };
            tc.insert(k, px.clone());
        }
        assert_eq!(tc.map.len(), MAX_THUMB_CACHE);
        assert!(tc.get(&ThumbKey { path: PathBuf::from("f0.png"), modified: 1, px: 64, thumb: true }).is_none());
        assert!(tc.get(&ThumbKey { path: PathBuf::from(format!("f{}.png", MAX_THUMB_CACHE + 9)), modified: 1, px: 64, thumb: true }).is_some());
        assert_eq!(tc.clear(), MAX_THUMB_CACHE);
        assert_eq!(tc.map.len(), 0);
    }
}
