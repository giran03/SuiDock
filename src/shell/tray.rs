//! System tray host. A hidden top-level `Shell_TrayWnd` window of our own sits above
//! Explorer's in Z-order, so `Shell_NotifyIcon` (which sends `WM_COPYDATA` to
//! `FindWindow("Shell_TrayWnd")`) reaches us first. We parse the copy, keep an icon table
//! (thread-local, UI thread only) and forward every copy to Explorer's real tray window so
//! its state stays consistent; its result is what the sender gets back.
//!
//! Safety rules: every byte of foreign data is bounds-checked, calls into Explorer use
//! `SendMessageTimeout(SMTO_ABORTIFHUNG)`, calls into apps are `PostMessage` only, and any
//! failure leaves an empty table (the widget then shows no icons). ⚠ undocumented protocol
//! (ManagedShell / RetroBar behaviour, re-implemented).
//!
//! Lead hooks: `start()` (idempotent, UI thread), `stop()` (safe any time, any thread),
//! `explorer_restarted()` (optional, our window handles `TaskbarCreated` itself) and
//! `explorer_tray()` (Explorer's real tray window, never ours).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::tray_saved;
use crate::render::image::Pixels;
use crate::widgets::Kind;

pub const SIGNATURE: u32 = 0x3475_3423;
pub const NIM_ADD: u32 = 0;
pub const NIM_MODIFY: u32 = 1;
pub const NIM_DELETE: u32 = 2;
pub const NIM_SETFOCUS: u32 = 3;
pub const NIM_SETVERSION: u32 = 4;

const NIF_MESSAGE: u32 = 0x01;
const NIF_ICON: u32 = 0x02;
const NIF_TIP: u32 = 0x04;
const NIF_STATE: u32 = 0x08;
const NIF_GUID: u32 = 0x20;
const NIS_HIDDEN: u32 = 0x01;

const NIN_SELECT: u32 = WM_USER;
const NIN_POPUPOPEN: u32 = WM_USER + 6;

/// 32-bit NOTIFYICONDATAW offsets (handles are 32-bit in the copy, even from x64 senders).
mod off {
    pub const HWND: usize = 4;
    pub const UID: usize = 8;
    pub const FLAGS: usize = 12;
    pub const CALLBACK: usize = 16;
    pub const HICON: usize = 20;
    pub const TIP: usize = 24;
    pub const STATE: usize = 280;
    pub const STATE_MASK: usize = 284;
    pub const VERSION: usize = 800;
    pub const GUID: usize = 936;
    /// Full size of the 32-bit layout; V1 = 152, V2 = 936, V3 = 952.
    pub const FULL: usize = 956;
}
/// SHELLTRAYDATA header: dwSignature, dwMessage.
const HEADER: usize = 8;
/// Upper bound for a copy we look at; real ones are under 1 KB.
const MAX_COPY: usize = 64 * 1024;
/// Largest icon bitmap read, px per side; some apps hand over 512 px ones.
const MAX_ICON_PX: i32 = 1024;
/// Icons are kept no larger than this: the dock draws them at a few dozen pixels.
pub const KEEP_ICON_PX: u32 = 64;

const TIMEOUT_ICON_MS: u32 = 300;
/// Appbar round trips into Explorer take ~100 ms; cutting them breaks the dock's reservation.
const TIMEOUT_APPBAR_MS: u32 = 1000;
const TIMER_ID: usize = 1;
/// Dead-window and position check period (one IsWindow per icon).
const TIMER_MS: u32 = 5000;
const FRONT_TIMER_ID: usize = 2;
/// How often our window is put back in front: Explorer raises its own over it at will, and
/// whatever an app sends meanwhile never reaches us. One FindWindow when nothing changed.
const FRONT_MS: u32 = 500;
const FRONT_FULLSCREEN_MS: u32 = 2000;
const ANNOUNCE_TIMER_ID: usize = 3;
const LATE_TIMER_ID: usize = 4;
/// Apps that were busy or slow to start when first asked are asked again, but only the
/// ones with no icon yet, so a registered app never removes and re-adds its icon again.
const LATE_MS: u32 = 8000;
const LATE_SWEEPS: u8 = 2;
/// Most message-only windows looked at in one sweep.
const MAX_MESSAGE_WINDOWS: usize = 512;
/// Apps are asked for their icons once the dock's own start-up calls into Explorer, which
/// need our window out of the way, are over.
const ANNOUNCE_MS: u32 = 1500;
/// An app that removed its icon and added none back within this is asked again.
const REASK_AFTER: Duration = Duration::from_secs(3);
/// How often one window is asked again, ever.
const REASKS: u8 = 2;
const WM_HOST_RECREATE: u32 = WM_APP + 0x31;
const WM_HOST_STOP: u32 = WM_APP + 0x32;
const WM_HOST_FULLSCREEN: u32 = WM_APP + 0x33;

static FULLSCREEN_HINT: AtomicBool = AtomicBool::new(false);

/// Slows down the Z-order check while any monitor has a fullscreen app.
pub fn set_fullscreen_hint(fullscreen: bool) {
    if FULLSCREEN_HINT.swap(fullscreen, Ordering::SeqCst) == fullscreen {
        return;
    }
    if let Some(h) = host() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_HOST_FULLSCREEN, WPARAM(usize::from(fullscreen)), LPARAM(0));
        }
    }
}

/// One `Shell_NotifyIcon` call, parsed from the copy data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NotifyData {
    pub msg: u32,
    pub hwnd: u32,
    pub uid: u32,
    pub flags: u32,
    pub callback: u32,
    pub hicon: u32,
    pub tip: Option<String>,
    pub state: u32,
    pub state_mask: u32,
    pub version: u32,
    /// 0 = no GUID.
    pub guid: u128,
}

fn rd_u32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at.checked_add(4)?).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Parses a `WM_COPYDATA` (dwData = 1) payload. Fields past the sender's `cbSize` or past the
/// buffer are treated as absent. Returns None for anything that is not a tray message.
pub fn parse(buf: &[u8]) -> Option<NotifyData> {
    if rd_u32(buf, 0)? != SIGNATURE {
        return None;
    }
    let msg = rd_u32(buf, 4)?;
    if msg > NIM_SETVERSION {
        return None;
    }
    let body = &buf[HEADER..];
    let declared = rd_u32(body, 0)? as usize;
    // A bogus cbSize falls back to what was actually sent.
    let limit = if declared >= off::HICON + 4 { declared.min(body.len()) } else { body.len().min(off::FULL) };
    let nid = &body[..limit];
    let field = |at: usize| rd_u32(nid, at);
    let flags = field(off::FLAGS).unwrap_or(0);
    let mut d = NotifyData {
        msg,
        hwnd: field(off::HWND)?,
        uid: field(off::UID)?,
        flags,
        callback: field(off::CALLBACK).unwrap_or(0),
        hicon: field(off::HICON).unwrap_or(0),
        state: field(off::STATE).unwrap_or(0),
        state_mask: field(off::STATE_MASK).unwrap_or(0),
        version: field(off::VERSION).unwrap_or(0),
        ..Default::default()
    };
    if flags & NIF_TIP != 0 {
        d.tip = Some(read_wstr(nid, off::TIP, 128));
    }
    if flags & NIF_GUID != 0 {
        if let Some(g) = nid.get(off::GUID..off::GUID + 16) {
            d.guid = u128::from_le_bytes(g.try_into().ok()?);
        }
    }
    Some(d)
}

/// NUL-terminated UTF-16 at `at`, at most `max` units, clipped to the buffer.
fn read_wstr(b: &[u8], at: usize, max: usize) -> String {
    let Some(tail) = b.get(at..) else { return String::new() };
    let units: Vec<u16> = tail.chunks_exact(2).take(max).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    String::from_utf16_lossy(&units)
}

/// An icon in the table.
#[derive(Clone, Debug, Default)]
pub struct TrayIcon {
    pub hwnd: isize,
    pub uid: u32,
    pub guid: u128,
    pub callback: u32,
    pub version: u32,
    pub tip: String,
    pub hicon: u32,
    pub pixels: Option<Rc<Pixels>>,
    /// Changes whenever the image does (bitmap cache key).
    pub serial: u64,
    pub state: u32,
    pub pid: u32,
    /// Lower-case owner exe path ("" when unknown).
    pub exe: String,
    /// Brought back from before a restart and not heard from since.
    pub restored: bool,
}

impl TrayIcon {
    pub fn hidden(&self) -> bool {
        self.state & NIS_HIDDEN != 0
    }
    pub fn id(&self) -> IconId {
        IconId { hwnd: self.hwnd, uid: self.uid, guid: self.guid }
    }
    pub fn image_key(&self) -> String {
        format!("tray:{}", self.serial)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IconId {
    pub hwnd: isize,
    pub uid: u32,
    pub guid: u128,
}

fn find(icons: &[TrayIcon], hwnd: isize, uid: u32, guid: u128) -> Option<usize> {
    if guid != 0 {
        icons.iter().position(|i| i.guid == guid)
    } else {
        icons.iter().position(|i| i.guid == 0 && i.hwnd == hwnd && i.uid == uid)
    }
}

/// Side effects `apply` needs from the system, so the table logic stays testable.
pub trait Source {
    fn pixels(&mut self, hicon: u32) -> Option<Pixels>;
    fn owner(&mut self, hwnd: isize) -> (u32, String);
    fn serial(&mut self) -> u64;
}

/// True when a call carries all it takes to show an icon and click it. Some apps answer
/// `TaskbarCreated` with such an update instead of an add, as Explorer still has the icon.
fn registers(d: &NotifyData) -> bool {
    d.flags & NIF_MESSAGE != 0 && d.callback != 0 && d.flags & NIF_ICON != 0 && d.hicon != 0
}

/// True when `d` removes an icon the app has not itself registered with this run: one we
/// never had, or one only brought back from before. Its add must still reach us.
fn removes_unconfirmed(icons: &[TrayIcon], d: &NotifyData) -> bool {
    d.msg == NIM_DELETE && find(icons, d.hwnd as i32 as isize, d.uid, d.guid).is_none_or(|i| icons[i].restored)
}

/// Applies one call to the table. Returns (accepted, table changed).
pub fn apply(icons: &mut Vec<TrayIcon>, d: &NotifyData, src: &mut dyn Source) -> (bool, bool) {
    let hwnd = d.hwnd as i32 as isize;
    let idx = find(icons, hwnd, d.uid, d.guid);
    match d.msg {
        NIM_ADD | NIM_MODIFY => {
            let i = match (idx, d.msg) {
                (Some(i), _) => i,
                (None, _) if (d.msg == NIM_ADD && (hwnd != 0 || d.guid != 0)) || (hwnd != 0 && registers(d)) => {
                    let (pid, exe) = src.owner(hwnd);
                    icons.push(TrayIcon { hwnd, uid: d.uid, guid: d.guid, pid, exe, ..Default::default() });
                    icons.len() - 1
                }
                _ => return (false, false),
            };
            let ic = &mut icons[i];
            ic.restored = false;
            if hwnd != 0 && ic.hwnd != hwnd {
                ic.hwnd = hwnd;
                let (pid, exe) = src.owner(hwnd);
                ic.pid = pid;
                ic.exe = exe;
            }
            if d.flags & NIF_MESSAGE != 0 {
                ic.callback = d.callback;
            }
            if d.flags & NIF_ICON != 0 {
                ic.hicon = d.hicon;
                ic.pixels = src.pixels(d.hicon).map(Rc::new);
                ic.serial = src.serial();
            }
            if let Some(t) = &d.tip {
                ic.tip = t.clone();
            }
            if d.flags & NIF_STATE != 0 {
                ic.state = (ic.state & !d.state_mask) | (d.state & d.state_mask);
            }
            (true, true)
        }
        NIM_DELETE => match idx {
            Some(i) => {
                icons.remove(i);
                (true, true)
            }
            None => (false, false),
        },
        NIM_SETVERSION => match idx {
            Some(i) => {
                icons[i].version = d.version;
                (true, true)
            }
            None => (false, false),
        },
        NIM_SETFOCUS => (idx.is_some(), false),
        _ => (false, false),
    }
}

// ---------------------------------------------------------------- lost registrations

/// Windows that removed an icon we never had. Answering `TaskbarCreated`, an app removes
/// its icon and adds it again; the add goes to Explorer alone if our window was not in front
/// just then, so such a window is asked once more.
#[derive(Default)]
pub struct Reasks(HashMap<isize, Reask>);

#[derive(Clone, Copy)]
struct Reask {
    asked: u8,
    /// When it removed an icon with nothing added since.
    waiting_since: Option<Instant>,
}

impl Reasks {
    /// Follows one call, after `apply` handled it.
    pub fn saw(&mut self, d: &NotifyData, accepted: bool, now: Instant) {
        let hwnd = d.hwnd as i32 as isize;
        if hwnd == 0 {
            return;
        }
        match (d.msg, accepted) {
            (NIM_DELETE, false) => {
                self.0.entry(hwnd).or_insert(Reask { asked: 0, waiting_since: None }).waiting_since = Some(now);
            }
            (NIM_ADD | NIM_MODIFY, true) => {
                if let Some(r) = self.0.get_mut(&hwnd) {
                    r.waiting_since = None;
                }
            }
            _ => {}
        }
    }

    /// The windows to ask again now.
    pub fn due(&mut self, now: Instant) -> Vec<isize> {
        let mut due = Vec::new();
        for (hwnd, r) in &mut self.0 {
            if r.asked < REASKS && r.waiting_since.is_some_and(|t| now.duration_since(t) >= REASK_AFTER) {
                r.asked += 1;
                r.waiting_since = None;
                due.push(*hwnd);
            }
        }
        due
    }
}

// ---------------------------------------------------------------- clicks

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Left,
    Double,
    Right,
    Hover,
}

/// Messages a click produces, in order, for an icon's `uVersion`.
pub fn click_messages(version: u32, c: Click) -> Vec<u32> {
    let modern = version >= 3;
    match c {
        Click::Left if modern => vec![WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT],
        Click::Left => vec![WM_LBUTTONDOWN, WM_LBUTTONUP],
        Click::Double => vec![WM_LBUTTONDBLCLK, WM_LBUTTONUP],
        Click::Right if modern => vec![WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU],
        Click::Right => vec![WM_RBUTTONDOWN, WM_RBUTTONUP],
        Click::Hover if version >= 4 => vec![WM_MOUSEMOVE, NIN_POPUPOPEN],
        Click::Hover => vec![WM_MOUSEMOVE],
    }
}

/// (wParam, lParam) for one callback message. v4: wParam = MAKEWPARAM(x, y),
/// lParam = MAKELPARAM(msg, uID); older: wParam = uID, lParam = msg.
pub fn pack(version: u32, uid: u32, msg: u32, x: i32, y: i32) -> (usize, isize) {
    if version >= 4 {
        let wp = ((x as u16 as u32) | ((y as u16 as u32) << 16)) as usize;
        let lp = ((msg & 0xffff) | ((uid & 0xffff) << 16)) as isize;
        (wp, lp)
    } else {
        (uid as usize, msg as isize)
    }
}

/// Sends a click to the icon's owner (non-blocking). `at` is in screen pixels.
pub fn click(id: IconId, c: Click, at: (i32, i32)) {
    let Some(ic) = TABLE.with(|t| t.try_borrow().ok().and_then(|t| find(&t, id.hwnd, id.uid, id.guid).map(|i| t[i].clone()))) else {
        return;
    };
    let hwnd = HWND(ic.hwnd as *mut _);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            prune();
            return;
        }
        if ic.callback == 0 {
            return;
        }
        if c != Click::Hover && ic.pid != 0 {
            let _ = AllowSetForegroundWindow(ic.pid);
        }
        for m in click_messages(ic.version, c) {
            let (wp, lp) = pack(ic.version, ic.uid, m, at.0, at.1);
            let _ = PostMessageW(Some(hwnd), ic.callback, WPARAM(wp), LPARAM(lp));
        }
    }
}

// ---------------------------------------------------------------- pins

/// Stable key for pins: the GUID when the app gives one, else owner exe + uID.
pub fn pin_key(ic: &TrayIcon) -> Option<String> {
    if ic.guid != 0 {
        Some(format!("guid:{:032x}", ic.guid))
    } else if !ic.exe.is_empty() {
        Some(format!("exe:{}|{}", ic.exe.to_lowercase(), ic.uid))
    } else {
        None
    }
}

pub fn pin_matches(pin: &str, ic: &TrayIcon) -> bool {
    pin_key(ic).is_some_and(|k| k.eq_ignore_ascii_case(pin))
}

// ---------------------------------------------------------------- table access

thread_local! {
    static TABLE: RefCell<Vec<TrayIcon>> = const { RefCell::new(Vec::new()) };
    static SERIAL: Cell<u64> = const { Cell::new(0) };
    static PENDING: Cell<bool> = const { Cell::new(false) };
    /// How many `direct` calls are running.
    static DIRECT: Cell<u32> = const { Cell::new(0) };
    static LATE_LEFT: Cell<u8> = const { Cell::new(0) };
    static REASKING: RefCell<Reasks> = RefCell::new(Reasks::default());
    static WRITER: RefCell<tray_saved::Writer> = RefCell::new(tray_saved::Writer::default());
}

static HOST: AtomicIsize = AtomicIsize::new(0);
static HOST_THREAD: AtomicU32 = AtomicU32::new(0);

/// Change notice posted to the widgets (`events::post_data(Kind::Tray, Changed)`).
#[derive(Debug)]
pub struct Changed;

/// Snapshot of the visible icons, in arrival order.
pub fn icons() -> Vec<TrayIcon> {
    TABLE.with(|t| t.try_borrow().map(|t| t.iter().filter(|i| !i.hidden()).cloned().collect()).unwrap_or_default())
}

/// True while our tray window exists.
pub fn running() -> bool {
    HOST.load(Ordering::SeqCst) != 0
}

/// Widgets call this when they receive `Changed`, so the next change is posted again.
pub fn ack() {
    PENDING.with(|p| p.set(false));
}

fn changed() {
    if !PENDING.with(|p| p.replace(true)) {
        crate::events::post_data(Kind::Tray, Changed);
    }
}

fn prune() {
    let gone = TABLE.with(|t| {
        let Ok(mut t) = t.try_borrow_mut() else { return false };
        let n = t.len();
        t.retain(|i| unsafe { IsWindow(Some(HWND(i.hwnd as *mut _))).as_bool() });
        t.len() != n
    });
    if gone {
        changed();
    }
}

struct Live;

impl Source for Live {
    fn pixels(&mut self, hicon: u32) -> Option<Pixels> {
        if hicon == 0 {
            return None;
        }
        unsafe { icon_pixels(HICON(hicon as i32 as isize as *mut _)) }
    }
    fn owner(&mut self, hwnd: isize) -> (u32, String) {
        owner_of(HWND(hwnd as *mut _))
    }
    fn serial(&mut self) -> u64 {
        SERIAL.with(|s| {
            s.set(s.get() + 1);
            s.get()
        })
    }
}

fn owner_of(hwnd: HWND) -> (u32, String) {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return (0, String::new());
    }
    let exe = unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(p) => {
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
                let _ = CloseHandle(p);
                if ok { String::from_utf16_lossy(&buf[..len as usize]).to_lowercase() } else { String::new() }
            }
            Err(_) => String::new(),
        }
    };
    (pid, exe)
}

// ---------------------------------------------------------------- HICON -> Pixels

unsafe fn icon_pixels(h: HICON) -> Option<Pixels> {
    let mut ii = ICONINFO::default();
    GetIconInfo(h, &mut ii).ok()?;
    let out = if ii.hbmColor.is_invalid() { None } else { compose(ii.hbmColor, ii.hbmMask) };
    if !ii.hbmColor.is_invalid() {
        let _ = DeleteObject(ii.hbmColor.into());
    }
    if !ii.hbmMask.is_invalid() {
        let _ = DeleteObject(ii.hbmMask.into());
    }
    out
}

/// Colour + mask -> premultiplied BGRA. Icon alpha is straight; icons without alpha use the mask.
unsafe fn compose(color: HBITMAP, mask: HBITMAP) -> Option<Pixels> {
    let (w, h, mut px) = read_bgra(color)?;
    if px.chunks_exact(4).all(|p| p[3] == 0) {
        let m = if mask.is_invalid() { None } else { read_bgra(mask).filter(|m| m.0 == w && m.1 >= h) };
        for (i, p) in px.chunks_exact_mut(4).enumerate() {
            let transparent = m.as_ref().is_some_and(|m| m.2.get(i * 4).is_some_and(|&b| b != 0));
            if transparent {
                p.copy_from_slice(&[0, 0, 0, 0]);
            } else {
                p[3] = 255;
            }
        }
    } else {
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
    Some(shrink(Pixels { w, h, pbgra: px }, KEEP_ICON_PX))
}

/// Averages blocks of pixels until the icon fits in `max`. Right for premultiplied pixels.
fn shrink(p: Pixels, max: u32) -> Pixels {
    let step = p.w.max(p.h).div_ceil(max.max(1)).max(1);
    if step == 1 {
        return p;
    }
    let (w, h) = ((p.w / step).max(1), (p.h / step).max(1));
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; 4];
            let mut n = 0u32;
            for yy in y * step..((y + 1) * step).min(p.h) {
                for xx in x * step..((x + 1) * step).min(p.w) {
                    let at = ((yy * p.w + xx) * 4) as usize;
                    for (s, v) in sum.iter_mut().zip(&p.pbgra[at..at + 4]) {
                        *s += u32::from(*v);
                    }
                    n += 1;
                }
            }
            out.extend(sum.map(|s| ((s + n / 2) / n.max(1)) as u8));
        }
    }
    Pixels { w, h, pbgra: out }
}

unsafe fn read_bgra(hbmp: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mut bm = BITMAP::default();
    if GetObjectW(hbmp.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    // A mask without colour is twice the icon's height.
    if !(1..=MAX_ICON_PX).contains(&w) || !(1..=2 * MAX_ICON_PX).contains(&h) {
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
    (n != 0).then_some((w as u32, h as u32, buf))
}

// ---------------------------------------------------------------- window

/// Explorer's real primary tray window: the topmost `Shell_TrayWnd` not owned by us.
/// Any thread; sends no messages.
pub fn explorer_tray() -> Option<HWND> {
    let me = unsafe { GetCurrentProcessId() };
    let mut after: Option<HWND> = None;
    for _ in 0..16 {
        let h = unsafe { FindWindowExW(None, after, w!("Shell_TrayWnd"), None) }.ok().filter(|h| !h.0.is_null())?;
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        if pid != me {
            return Some(h);
        }
        after = Some(h);
    }
    None
}

fn host() -> Option<HWND> {
    let h = HOST.load(Ordering::SeqCst);
    (h != 0).then_some(HWND(h as *mut _))
}

fn msg_taskbar_created() -> u32 {
    thread_local!(static M: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    M.with(|m| *m)
}

/// Creates the host window (UI thread). Idempotent; failures are logged and leave the
/// widget with zero icons.
pub fn start() {
    if running() {
        return;
    }
    match create_window() {
        Some(h) => {
            HOST.store(h.0 as isize, Ordering::SeqCst);
            HOST_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
            restore();
            announce_soon(h);
        }
        None => crate::log("tray: host window not created, tray icons unavailable"),
    }
}

/// Brings back the icons of apps that are still running.
fn restore() {
    let back = tray_saved::restore(
        tray_saved::load(),
        |hwnd| {
            let window = HWND(hwnd as *mut _);
            unsafe { IsWindow(Some(window)) }.as_bool().then(|| owner_of(window))
        },
        || Live.serial(),
    );
    if back.is_empty() {
        return;
    }
    TABLE.with(|t| {
        if let Ok(mut t) = t.try_borrow_mut() {
            *t = back;
        }
    });
    changed();
}

/// Writes the table out if it is due, or now with `force`.
fn remember(force: bool) {
    TABLE.with(|t| {
        let Ok(t) = t.try_borrow() else { return };
        let due = WRITER.with(|w| w.try_borrow_mut().is_ok_and(|mut w| w.due(&t, Instant::now())));
        if due || force {
            tray_saved::save(&t);
        }
    });
}

/// Destroys the host window and clears the table. Safe to call any time; from another
/// thread it is posted to the UI thread. Call it before `taskbar::restore`.
pub fn stop() {
    let Some(h) = host() else { return };
    if unsafe { GetCurrentThreadId() } != HOST_THREAD.load(Ordering::SeqCst) {
        unsafe {
            let _ = PostMessageW(Some(h), WM_HOST_STOP, WPARAM(0), LPARAM(0));
        }
        return;
    }
    remember(true);
    HOST.store(0, Ordering::SeqCst);
    unsafe {
        let _ = KillTimer(Some(h), TIMER_ID);
        let _ = KillTimer(Some(h), FRONT_TIMER_ID);
        let _ = DestroyWindow(h);
    }
    TABLE.with(|t| {
        if let Ok(mut t) = t.try_borrow_mut() {
            t.clear();
        }
    });
    WRITER.with(|w| {
        if let Ok(mut w) = w.try_borrow_mut() {
            *w = tray_saved::Writer::default();
        }
    });
    REASKING.with(|r| {
        if let Ok(mut r) = r.try_borrow_mut() {
            *r = Reasks::default();
        }
    });
    changed();
}

#[allow(dead_code)]
/// Explorer restarted (TaskbarCreated): make sure ours is still the window apps find.
/// Our window handles the broadcast itself; calling this as well is harmless.
pub fn explorer_restarted() {
    if let Some(h) = host() {
        if !is_first(h) {
            unsafe {
                let _ = PostMessageW(Some(h), WM_HOST_RECREATE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Runs `f` with our window moved out of the way, so `FindWindow("Shell_TrayWnd")` inside
/// it reaches Explorer. For the dock's own appbar calls: sent to our window from this same
/// process and forwarded, Explorer files them under the wrong monitor. Other processes'
/// calls forward correctly. UI thread only.
pub fn direct<R>(f: impl FnOnce() -> R) -> R {
    let Some(h) = host() else { return f() };
    let order = |after: HWND| unsafe {
        let _ = SetWindowPos(h, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    };
    if DIRECT.with(|d| d.replace(d.get() + 1)) == 0 {
        order(HWND_BOTTOM);
    }
    let r = f();
    if DIRECT.with(|d| d.replace(d.get() - 1)) == 1 {
        order(HWND_TOPMOST);
    }
    r
}

fn is_first(h: HWND) -> bool {
    unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.ok() == Some(h)
}

/// Puts our window back in front, except while `direct` has moved it out of the way: its
/// calls handle messages while they wait, this one's timer among them.
fn keep_front(h: HWND) {
    if DIRECT.with(Cell::get) == 0 && !is_first(h) {
        unsafe {
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

fn create_window() -> Option<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let class = w!("Shell_TrayWnd");
        thread_local!(static REGISTERED: Cell<bool> = const { Cell::new(false) });
        if !REGISTERED.with(|r| r.get()) {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                lpszClassName: class,
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return None;
            }
            REGISTERED.with(|r| r.set(true));
        }
        let rc = explorer_rect();
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            None,
            WS_POPUP,
            rc.left,
            rc.top,
            rc.right - rc.left,
            rc.bottom - rc.top,
            None,
            None,
            Some(inst.into()),
            None,
        )
        .ok()?;
        // Lets lower-integrity apps reach us if the dock runs elevated.
        for m in [WM_COPYDATA, msg_taskbar_created()] {
            let _ = ChangeWindowMessageFilterEx(h, m, MSGFLT_ALLOW, None);
        }
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        let front_ms = if FULLSCREEN_HINT.load(Ordering::Relaxed) { FRONT_FULLSCREEN_MS } else { FRONT_MS };
        SetCoalescableTimer(Some(h), TIMER_ID, TIMER_MS, None, TIMER_MS / 5);
        SetCoalescableTimer(Some(h), FRONT_TIMER_ID, front_ms, None, front_ms / 4);
        if !is_first(h) {
            crate::log("tray: another Shell_TrayWnd stays in front, icons may be missing");
        }
        Some(h)
    }
}

/// Apps position popups from the tray window's rect: mirror Explorer's bar.
fn explorer_rect() -> RECT {
    let mut rc = RECT::default();
    if let Some(e) = explorer_tray() {
        unsafe {
            let _ = GetWindowRect(e, &mut rc);
        }
    }
    rc
}

/// Asks running apps to re-add their icons (TaskbarCreated to every top-level and
/// message-only window except ours, so the dock and this host don't react to their own
/// broadcast). With `unregistered_only`, windows of processes that already have an icon are
/// left alone.
fn announce(unregistered_only: bool) {
    struct Ask {
        me: u32,
        skip: std::collections::HashSet<u32>,
        msg: u32,
    }
    impl Ask {
        fn post(&self, hwnd: HWND) {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid != self.me && !self.skip.contains(&pid) {
                unsafe {
                    let _ = PostMessageW(Some(hwnd), self.msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> windows::core::BOOL {
        (*(lp.0 as *const Ask)).post(hwnd);
        windows::core::BOOL(1)
    }
    let skip = if unregistered_only {
        TABLE.with(|t| t.try_borrow().map(|t| t.iter().map(|i| i.pid).filter(|&p| p != 0).collect()).unwrap_or_default())
    } else {
        Default::default()
    };
    let ask = Ask { me: unsafe { GetCurrentProcessId() }, skip, msg: msg_taskbar_created() };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&ask as *const Ask as isize));
        // Some apps listen on a message-only window, which a broadcast does not reach.
        let mut after: Option<HWND> = None;
        for _ in 0..MAX_MESSAGE_WINDOWS {
            let Ok(w) = FindWindowExW(Some(HWND_MESSAGE), after, None, None) else { break };
            if w.0.is_null() {
                break;
            }
            ask.post(w);
            after = Some(w);
        }
    }
}

fn recreate() {
    let Some(old) = host() else { return };
    // New one first, so there is never a moment without a host.
    let Some(h) = create_window() else { return };
    HOST.store(h.0 as isize, Ordering::SeqCst);
    unsafe {
        let _ = KillTimer(Some(old), TIMER_ID);
        let _ = KillTimer(Some(old), FRONT_TIMER_ID);
        let _ = DestroyWindow(old);
    }
    announce_soon(h);
}

fn announce_soon(h: HWND) {
    LATE_LEFT.with(|l| l.set(LATE_SWEEPS));
    unsafe {
        SetTimer(Some(h), ANNOUNCE_TIMER_ID, ANNOUNCE_MS, None);
    }
}

/// Asks the windows whose icon went missing on the way back to register it again.
fn reask(h: HWND) {
    // Not while our window is out of the way: the answer would miss it again.
    if DIRECT.with(Cell::get) != 0 {
        return;
    }
    keep_front(h);
    let due = REASKING.with(|r| r.try_borrow_mut().map(|mut r| r.due(Instant::now())).unwrap_or_default());
    for app in due {
        unsafe {
            let _ = PostMessageW(Some(HWND(app as *mut _)), msg_taskbar_created(), WPARAM(0), LPARAM(0));
        }
    }
}

/// Icons whose image could not be read when they arrived (the app may have been busy or
/// swapped the handle) get another try; only those, once per timer tick.
fn retry_images() {
    let changed_any = TABLE.with(|t| {
        let Ok(mut t) = t.try_borrow_mut() else { return false };
        let mut any = false;
        for ic in t.iter_mut().filter(|i| i.pixels.is_none() && i.hicon != 0) {
            if let Some(px) = Live.pixels(ic.hicon) {
                ic.pixels = Some(Rc::new(px));
                ic.serial = Live.serial();
                any = true;
            }
        }
        any
    });
    if changed_any {
        changed();
    }
}

fn on_timer(h: HWND) {
    prune();
    retry_images();
    // The dev watcher and a crash end the process without `stop`.
    remember(false);
    reask(h);
    let want = explorer_rect();
    let mut have = RECT::default();
    unsafe {
        let _ = GetWindowRect(h, &mut have);
        if want != have && want.right > want.left {
            let _ = SetWindowPos(h, None, want.left, want.top, want.right - want.left, want.bottom - want.top, SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }
}

/// Handles one copy; the result Explorer gives (or ours when Explorer is absent).
unsafe fn on_copydata(wp: WPARAM, lp: LPARAM) -> LRESULT {
    let cds = lp.0 as *const COPYDATASTRUCT;
    if cds.is_null() {
        return LRESULT(0);
    }
    let (kind, cb, data) = ((*cds).dwData, (*cds).cbData as usize, (*cds).lpData as *const u8);
    let ours = if kind == 1 && !data.is_null() && cb > 0 {
        let bytes = std::slice::from_raw_parts(data, cb.min(MAX_COPY));
        parse(bytes).and_then(|d| {
            let mut unconfirmed = false;
            let r = TABLE.with(|t| {
                t.try_borrow_mut().ok().map(|mut t| {
                    unconfirmed = removes_unconfirmed(&t, &d);
                    apply(&mut t, &d, &mut Live)
                })
            });
            if let Some((_, true)) = r {
                changed();
            }
            if let Some((accepted, _)) = r {
                REASKING.with(|q| {
                    if let Ok(mut q) = q.try_borrow_mut() {
                        q.saw(&d, accepted && !unconfirmed, Instant::now());
                    }
                });
            }
            r.map(|r| r.0)
        })
    } else {
        None
    };
    let timeout = if kind == 0 { TIMEOUT_APPBAR_MS } else { TIMEOUT_ICON_MS };
    let reply = forward_sync(WM_COPYDATA, wp, lp, timeout);
    // Explorer may raise itself on a call, and an app's next one follows at once.
    if let Some(h) = host() {
        keep_front(h);
    }
    match reply {
        Some(r) => LRESULT(r),
        None => LRESULT(ours.map(|b| b as isize).unwrap_or(0)),
    }
}

/// Sends to Explorer's tray with a timeout; None when there is no Explorer or it timed out.
fn forward_sync(msg: u32, wp: WPARAM, lp: LPARAM, timeout: u32) -> Option<isize> {
    let e = explorer_tray()?;
    let mut res = 0usize;
    let ok = unsafe { SendMessageTimeoutW(e, msg, wp, lp, SMTO_ABORTIFHUNG | SMTO_NORMAL, timeout, Some(&mut res)) };
    (ok.0 != 0).then_some(res as isize)
}

/// Explorer-private messages (WM_USER range) and WM_COMMAND go on to Explorer.
fn forward_other(msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if unsafe { InSendMessage().as_bool() } {
        LRESULT(forward_sync(msg, wp, lp, TIMEOUT_ICON_MS).unwrap_or(0))
    } else {
        if let Some(e) = explorer_tray() {
            unsafe {
                let _ = PostMessageW(Some(e), msg, wp, lp);
            }
        }
        LRESULT(0)
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Other programs send this window their icons: their data must not be able to end the app.
    crate::shell::guard::contain("the tray", || tray_message(h, msg, wp, lp)).unwrap_or(LRESULT(0))
}

unsafe fn tray_message(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA => on_copydata(wp, lp),
        WM_TIMER if wp.0 == FRONT_TIMER_ID => {
            if host() == Some(h) {
                keep_front(h);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == ANNOUNCE_TIMER_ID => {
            let _ = KillTimer(Some(h), ANNOUNCE_TIMER_ID);
            if host() == Some(h) {
                keep_front(h);
                announce(false);
                if LATE_LEFT.with(Cell::get) > 0 {
                    SetTimer(Some(h), LATE_TIMER_ID, LATE_MS, None);
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == LATE_TIMER_ID => {
            if host() == Some(h) && DIRECT.with(Cell::get) == 0 {
                keep_front(h);
                announce(true);
            }
            if LATE_LEFT.with(|l| {
                l.set(l.get().saturating_sub(1));
                l.get()
            }) == 0
            {
                let _ = KillTimer(Some(h), LATE_TIMER_ID);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_ID => {
            if host() == Some(h) {
                on_timer(h);
            }
            LRESULT(0)
        }
        WM_HOST_RECREATE => {
            if host() == Some(h) && !is_first(h) {
                recreate();
            }
            LRESULT(0)
        }
        WM_HOST_STOP => {
            stop();
            LRESULT(0)
        }
        WM_HOST_FULLSCREEN => {
            if host() == Some(h) {
                let ms = if wp.0 != 0 { FRONT_FULLSCREEN_MS } else { FRONT_MS };
                SetCoalescableTimer(Some(h), FRONT_TIMER_ID, ms, None, ms / 4);
            }
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        WM_COMMAND => forward_other(msg, wp, lp),
        m if (WM_USER..WM_APP).contains(&m) => forward_other(msg, wp, lp),
        m if m == msg_taskbar_created() && m != 0 => {
            // Explorer's new tray now sits in front of ours: come back on top.
            if host() == Some(h) && !is_first(h) {
                let _ = PostMessageW(Some(h), WM_HOST_RECREATE, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nid(msg: u32, cb_size: u32, len: usize, flags: u32) -> Vec<u8> {
        let mut b = vec![0u8; HEADER + len];
        b[0..4].copy_from_slice(&SIGNATURE.to_le_bytes());
        b[4..8].copy_from_slice(&msg.to_le_bytes());
        let put = |b: &mut Vec<u8>, at: usize, v: u32| {
            if HEADER + at + 4 <= b.len() {
                b[HEADER + at..HEADER + at + 4].copy_from_slice(&v.to_le_bytes());
            }
        };
        put(&mut b, 0, cb_size);
        put(&mut b, off::HWND, 0x0001_0abc);
        put(&mut b, off::UID, 7);
        put(&mut b, off::FLAGS, flags);
        put(&mut b, off::CALLBACK, 0x8001);
        put(&mut b, off::HICON, 0x1234);
        for (i, u) in "Hi".encode_utf16().enumerate() {
            let at = HEADER + off::TIP + i * 2;
            if at + 2 <= b.len() {
                b[at..at + 2].copy_from_slice(&u.to_le_bytes());
            }
        }
        put(&mut b, off::STATE, NIS_HIDDEN);
        put(&mut b, off::STATE_MASK, NIS_HIDDEN);
        put(&mut b, off::VERSION, 4);
        if HEADER + off::GUID + 16 <= b.len() {
            b[HEADER + off::GUID..HEADER + off::GUID + 16].copy_from_slice(&0xfeed_u128.to_le_bytes());
        }
        b
    }

    const ALL: u32 = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_STATE | NIF_GUID;

    #[test]
    fn parses_full_layout_from_64_bit_sender() {
        // x64 senders report their own 976-byte cbSize; the copy still uses 32-bit handles.
        let d = parse(&nid(NIM_ADD, 976, off::FULL, ALL)).unwrap();
        assert_eq!((d.hwnd, d.uid, d.callback, d.hicon), (0x0001_0abc, 7, 0x8001, 0x1234));
        assert_eq!(d.tip.as_deref(), Some("Hi"));
        assert_eq!((d.state, d.version, d.guid), (NIS_HIDDEN, 4, 0xfeed));
    }

    #[test]
    fn parses_legacy_sizes() {
        let v1 = parse(&nid(NIM_MODIFY, 152, 152, ALL)).unwrap();
        assert_eq!((v1.uid, v1.tip.as_deref(), v1.state, v1.version, v1.guid), (7, Some("Hi"), 0, 0, 0));
        let v2 = parse(&nid(NIM_ADD, 936, 956, ALL)).unwrap();
        assert_eq!((v2.state, v2.version, v2.guid), (NIS_HIDDEN, 4, 0));
        let v3 = parse(&nid(NIM_ADD, 952, 952, ALL)).unwrap();
        assert_eq!(v3.guid, 0xfeed);
    }

    #[test]
    fn rejects_malformed() {
        assert!(parse(&[]).is_none());
        assert!(parse(&[0u8; 64]).is_none());
        let mut b = nid(NIM_ADD, 956, off::FULL, ALL);
        b[4] = 9;
        assert!(parse(&b).is_none());
        assert!(parse(&nid(NIM_ADD, 956, 10, ALL)).is_none());
        // Truncated buffer with a lying cbSize: no panic, missing fields absent.
        let d = parse(&nid(NIM_ADD, 956, 30, ALL)).unwrap();
        assert_eq!((d.hicon, d.tip.as_deref(), d.state, d.guid), (0x1234, Some("Hi"), 0, 0));
        // Unterminated tip is capped at 128 units.
        let mut b = nid(NIM_ADD, 956, off::FULL, NIF_TIP);
        for i in 0..200 {
            let at = HEADER + off::TIP + i * 2;
            if at + 2 <= HEADER + off::STATE {
                b[at] = b'a';
                b[at + 1] = 0;
            }
        }
        assert_eq!(parse(&b).unwrap().tip.unwrap().len(), 128);
    }

    struct Fake(u64);
    impl Source for Fake {
        fn pixels(&mut self, _: u32) -> Option<Pixels> {
            Some(Pixels::solid(1, 1, [0, 0, 0, 255]))
        }
        fn owner(&mut self, _: isize) -> (u32, String) {
            (42, "c:\\app.exe".into())
        }
        fn serial(&mut self) -> u64 {
            self.0 += 1;
            self.0
        }
    }

    #[test]
    fn table_add_modify_delete() {
        let mut t = Vec::new();
        let mut f = Fake(0);
        let mut d = parse(&nid(NIM_MODIFY, 956, off::FULL, NIF_ICON)).unwrap();
        assert_eq!(apply(&mut t, &d, &mut f), (false, false));
        d.msg = NIM_ADD;
        d.flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        d.tip = Some("a".into());
        assert!(apply(&mut t, &d, &mut f).0);
        assert_eq!((t.len(), t[0].pid, t[0].callback, t[0].tip.as_str()), (1, 42, 0x8001, "a"));
        assert!(apply(&mut t, &d, &mut f).0, "re-add merges");
        assert_eq!(t.len(), 1);
        d.msg = NIM_SETVERSION;
        apply(&mut t, &d, &mut f);
        assert_eq!(t[0].version, 4);
        d.msg = NIM_DELETE;
        assert_eq!(apply(&mut t, &d, &mut f), (true, true));
        assert!(t.is_empty());
    }

    #[test]
    fn a_full_update_of_an_unseen_icon_registers_it() {
        let mut t = Vec::new();
        let mut f = Fake(0);
        // Updates without the callback or the image would give a dead or a blank button.
        for flags in [NIF_TIP, NIF_ICON, NIF_MESSAGE | NIF_TIP] {
            let d = parse(&nid(NIM_MODIFY, 956, off::FULL, flags)).unwrap();
            assert_eq!(apply(&mut t, &d, &mut f), (false, false), "flags {flags:#x}");
        }
        let d = parse(&nid(NIM_MODIFY, 956, off::FULL, NIF_MESSAGE | NIF_ICON | NIF_TIP)).unwrap();
        assert_eq!(apply(&mut t, &d, &mut f), (true, true));
        assert_eq!((t.len(), t[0].callback, t[0].pid, t[0].pixels.is_some()), (1, 0x8001, 42, true));
    }

    #[test]
    fn a_window_whose_icon_did_not_come_back_is_asked_again() {
        let mut q = Reasks::default();
        let start = Instant::now();
        let later = |s| start + Duration::from_secs(s);
        let del = parse(&nid(NIM_DELETE, 956, off::FULL, 0)).unwrap();
        let add = parse(&nid(NIM_ADD, 956, off::FULL, ALL)).unwrap();
        // Removed and added back: nothing to do.
        q.saw(&del, false, start);
        q.saw(&add, true, start);
        assert!(q.due(later(10)).is_empty());
        // Removed only: asked after a while, and no more than twice in all.
        for round in 0..4u64 {
            let at = 20 + round * 10;
            q.saw(&del, false, later(at));
            assert!(q.due(later(at + 1)).is_empty(), "too soon");
            assert_eq!(q.due(later(at + 3)).len(), usize::from(round < 2), "round {round}");
            assert!(q.due(later(at + 4)).is_empty());
        }
        // Removing an icon we did have is an ordinary removal.
        let mut q = Reasks::default();
        q.saw(&del, true, start);
        assert!(q.due(later(10)).is_empty());
    }

    #[test]
    fn removing_a_restored_icon_still_expects_its_add() {
        let mut t = Vec::new();
        let mut f = Fake(0);
        let add = parse(&nid(NIM_ADD, 956, off::FULL, NIF_MESSAGE | NIF_ICON)).unwrap();
        let del = parse(&nid(NIM_DELETE, 956, off::FULL, 0)).unwrap();
        assert!(removes_unconfirmed(&t, &del), "never had it");
        apply(&mut t, &add, &mut f);
        assert!(!removes_unconfirmed(&t, &del) && !removes_unconfirmed(&t, &add));
        t[0].restored = true;
        assert!(removes_unconfirmed(&t, &del));
        // Hearing from the app confirms it.
        apply(&mut t, &add, &mut f);
        assert!(!t[0].restored && !removes_unconfirmed(&t, &del));
    }

    #[test]
    fn large_icons_are_shrunk() {
        let big = Pixels::solid(512, 512, [10, 20, 30, 255]);
        let small = shrink(big, 64);
        assert_eq!((small.w, small.h, small.pbgra.len()), (64, 64, 64 * 64 * 4));
        assert_eq!(small.pbgra[..4], [10, 20, 30, 255]);
        let kept = shrink(Pixels::solid(32, 32, [1, 2, 3, 4]), 64);
        assert_eq!((kept.w, kept.h), (32, 32));
        // Blocks are averaged, uneven sizes included.
        let two = Pixels { w: 2, h: 1, pbgra: vec![0, 0, 0, 0, 200, 100, 50, 255] };
        assert_eq!(shrink(two, 1).pbgra, [100, 50, 25, 128]);
        assert_eq!(shrink(Pixels::solid(100, 70, [9, 9, 9, 9]), 64).w, 50);
    }

    #[test]
    fn click_packing() {
        assert_eq!(pack(4, 7, WM_CONTEXTMENU, 100, 200), (100 | (200 << 16), (WM_CONTEXTMENU | (7 << 16)) as isize));
        let (wp, _) = pack(4, 1, NIN_SELECT, -5, 10);
        assert_eq!(wp & 0xffff, 0xfffb);
        assert_eq!(pack(0, 7, WM_LBUTTONUP, 1, 2), (7, WM_LBUTTONUP as isize));
        assert_eq!(click_messages(4, Click::Right), vec![WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU]);
        assert_eq!(click_messages(0, Click::Left), vec![WM_LBUTTONDOWN, WM_LBUTTONUP]);
    }

    #[test]
    fn pin_keys() {
        let mut ic = TrayIcon { uid: 3, exe: "C:\\Apps\\X.exe".into(), ..Default::default() };
        assert_eq!(pin_key(&ic).unwrap(), "exe:c:\\apps\\x.exe|3");
        assert!(pin_matches("EXE:C:\\apps\\x.exe|3", &ic));
        assert!(!pin_matches("exe:c:\\apps\\x.exe|4", &ic));
        ic.guid = 0xabc;
        assert!(pin_matches(&format!("guid:{:032x}", 0xabc), &ic));
        assert!(pin_key(&TrayIcon::default()).is_none());
    }
}
