//! Clipboard history service (P2, behind `Kind::Clipboard`).
//! Uses a ref-counted hidden message window with `AddClipboardFormatListener` so there is
//! zero overhead when the Clipboard widget is not in the dock. Skips content marked private
//! by password managers (`ExcludeClipboardContentFromMonitorProcessing`, `Clipboard Viewer
//! Ignore`, `CanIncludeInClipboardHistory == 0`).

use std::cell::RefCell;

use serde::{Deserialize, Serialize};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::events;
use crate::render::image::{self, Pixels};
use crate::widgets::Kind;

pub const MAX_ITEMS: usize = 50;
const MAX_TEXT: usize = 20_000;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const BMP_HEADER: usize = 14;
const STORE_FILE: &str = "clips.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub text: Option<String>,
    pub image: Option<(u32, u32)>,
    #[serde(skip)]
    pub thumb: Option<Pixels>,
    #[serde(skip)]
    pub dib: Option<Vec<u8>>,
    #[serde(default)]
    pub pinned: bool,
}

impl Clip {
    pub fn preview(&self) -> String {
        if let Some(t) = &self.text {
            t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(72).collect()
        } else if let Some((w, h)) = self.image {
            format!("Image ({w} × {h})")
        } else {
            String::new()
        }
    }

    pub fn matches(&self, q: &str) -> bool {
        let q = q.trim();
        if q.is_empty() {
            return true;
        }
        let ql = q.to_lowercase();
        self.preview().to_lowercase().contains(&ql) || self.text.as_deref().is_some_and(|t| t.to_lowercase().contains(&ql))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    next_id: u64,
    items: Vec<Clip>,
}

pub struct ClipRing {
    next_id: u64,
    pub items: Vec<Clip>,
    cap: usize,
}

impl Default for ClipRing {
    fn default() -> Self {
        Self::new(MAX_ITEMS)
    }
}

impl ClipRing {
    pub fn new(cap: usize) -> Self {
        ClipRing { next_id: 1, items: Vec::new(), cap: cap.max(1) }
    }

    pub fn push_text(&mut self, text: &str) -> bool {
        let text: String = text.trim().chars().take(MAX_TEXT).collect();
        if text.is_empty() {
            return false;
        }
        let mut pinned = false;
        if let Some(pos) = self.items.iter().position(|c| c.text.as_deref() == Some(text.as_str())) {
            pinned = self.items[pos].pinned;
            self.items.remove(pos);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.items.insert(0, Clip { id, text: Some(text), image: None, thumb: None, dib: None, pinned });
        self.trim();
        true
    }

    pub fn push_image(&mut self, w: u32, h: u32, dib: Vec<u8>, thumb: Option<Pixels>) -> bool {
        if w == 0 || h == 0 || dib.is_empty() {
            return false;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.items.insert(0, Clip { id, text: None, image: Some((w, h)), thumb, dib: Some(dib), pinned: false });
        self.trim();
        true
    }

    pub fn toggle_pin(&mut self, id: u64) -> bool {
        let Some(c) = self.items.iter_mut().find(|c| c.id == id) else { return false };
        c.pinned = !c.pinned;
        true
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|c| c.id != id);
        self.items.len() != before
    }

    pub fn clear_unpinned(&mut self) {
        self.items.retain(|c| c.pinned);
    }

    fn trim(&mut self) {
        let mut unpinned = 0usize;
        self.items.retain(|c| {
            if c.pinned {
                true
            } else {
                unpinned += 1;
                unpinned <= self.cap
            }
        });
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Changed;

struct Host {
    hwnd: HWND,
    users: u32,
    persist: bool,
    ignore_seq: Option<u32>,
    ring: ClipRing,
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

pub struct Handle;

impl Drop for Handle {
    fn drop(&mut self) {
        release();
    }
}

pub fn acquire(persist: bool) -> Handle {
    HOST.with(|h| {
        let mut slot = h.borrow_mut();
        if let Some(host) = slot.as_mut() {
            host.users += 1;
            set_persist_inner(host, persist);
            return;
        }
        let Some(hwnd) = create_listener() else { return };
        let mut ring = ClipRing::default();
        if persist {
            let saved: Saved = crate::store::load(STORE_FILE);
            ring.next_id = saved.next_id.max(1);
            ring.items = saved.items.into_iter().filter(|c| c.text.is_some()).collect();
            ring.trim();
        }
        *slot = Some(Host { hwnd, users: 1, persist, ignore_seq: None, ring });
    });
    Handle
}

fn release() {
    HOST.with(|h| {
        let mut slot = h.borrow_mut();
        let drop_it = match slot.as_mut() {
            Some(host) => {
                host.users = host.users.saturating_sub(1);
                host.users == 0
            }
            None => false,
        };
        if drop_it {
            if let Some(host) = slot.take() {
                destroy_listener(host.hwnd);
            }
        }
    });
}

pub fn stop() {
    HOST.with(|h| {
        if let Some(host) = h.borrow_mut().take() {
            destroy_listener(host.hwnd);
        }
    });
}

pub fn set_persist(persist: bool) {
    HOST.with(|h| {
        if let Some(host) = h.borrow_mut().as_mut() {
            set_persist_inner(host, persist);
        }
    });
}

fn set_persist_inner(host: &mut Host, persist: bool) {
    if host.persist == persist {
        return;
    }
    host.persist = persist;
    if persist {
        save_ring(host);
    } else {
        let _ = std::fs::remove_file(crate::store::path(STORE_FILE));
    }
}

fn save_ring(host: &Host) {
    if !host.persist {
        return;
    }
    let items: Vec<Clip> = host.ring.items.iter().filter(|c| c.text.is_some()).cloned().collect();
    crate::store::save(STORE_FILE, &Saved { next_id: host.ring.next_id, items });
}

pub fn snapshot() -> Vec<Clip> {
    HOST.with(|h| h.borrow().as_ref().map(|host| host.ring.items.clone()).unwrap_or_default())
}

pub fn toggle_pin(id: u64) {
    HOST.with(|h| {
        if let Some(host) = h.borrow_mut().as_mut() {
            if host.ring.toggle_pin(id) {
                save_ring(host);
                events::post_data(Kind::Clipboard, Changed);
            }
        }
    });
}

pub fn remove(id: u64) {
    HOST.with(|h| {
        if let Some(host) = h.borrow_mut().as_mut() {
            if host.ring.remove(id) {
                save_ring(host);
                events::post_data(Kind::Clipboard, Changed);
            }
        }
    });
}

pub fn clear_unpinned() {
    HOST.with(|h| {
        if let Some(host) = h.borrow_mut().as_mut() {
            host.ring.clear_unpinned();
            save_ring(host);
            events::post_data(Kind::Clipboard, Changed);
        }
    });
}

pub fn copy_clip(id: u64) {
    let item = HOST.with(|h| h.borrow().as_ref().and_then(|host| host.ring.items.iter().find(|c| c.id == id).cloned()));
    let Some(clip) = item else { return };
    let hwnd = HOST.with(|h| h.borrow().as_ref().map(|host| host.hwnd));
    let Some(hwnd) = hwnd else { return };
    let ok = if let Some(text) = &clip.text {
        write_text(hwnd, text)
    } else if let Some(dib) = &clip.dib {
        write_dib(hwnd, dib)
    } else {
        false
    };
    if ok {
        let seq = unsafe { GetClipboardSequenceNumber() };
        HOST.with(|h| {
            if let Some(host) = h.borrow_mut().as_mut() {
                host.ignore_seq = Some(seq);
            }
        });
    }
}

fn write_text(hwnd: HWND, s: &str) -> bool {
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(g);
                SetClipboardData(CF_UNICODETEXT, Some(HANDLE(g.0))).is_ok()
            } else {
                false
            }
        } else {
            false
        };
        let _ = CloseClipboard();
        ok
    }
}

fn write_dib(hwnd: HWND, dib: &[u8]) -> bool {
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, dib.len()) {
            let p = GlobalLock(g) as *mut u8;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(dib.as_ptr(), p, dib.len());
                let _ = GlobalUnlock(g);
                SetClipboardData(CF_DIB, Some(HANDLE(g.0))).is_ok()
            } else {
                false
            }
        } else {
            false
        };
        let _ = CloseClipboard();
        ok
    }
}

fn create_listener() -> Option<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let class = w!("SuiDockClips");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(inst.into()), None).ok()?;
        if AddClipboardFormatListener(hwnd).is_err() {
            let _ = DestroyWindow(hwnd);
            return None;
        }
        Some(hwnd)
    }
}

fn destroy_listener(hwnd: HWND) {
    unsafe {
        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = DestroyWindow(hwnd);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CLIPBOARDUPDATE {
        crate::shell::guard::contain("the clipboard watcher", || on_clipboard_update(hwnd));
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Closes the clipboard when dropped, however the reading ends.
pub struct CloseOnDrop;

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn on_clipboard_update(hwnd: HWND) {
    let seq = unsafe { GetClipboardSequenceNumber() };
    let skip = HOST.with(|h| {
        let mut b = h.borrow_mut();
        let Some(host) = b.as_mut() else { return true };
        if host.ignore_seq == Some(seq) {
            host.ignore_seq = None;
            return true;
        }
        false
    });
    if skip {
        return;
    }
    let cap = read_clipboard(hwnd);
    let Some(cap) = cap else { return };
    HOST.with(|h| {
        let mut b = h.borrow_mut();
        let Some(host) = b.as_mut() else { return };
        let changed = match cap {
            Captured::Text(t) => host.ring.push_text(&t),
            Captured::Image { w, h, dib, thumb } => host.ring.push_image(w, h, dib, thumb),
        };
        if changed {
            save_ring(host);
            events::post_data(Kind::Clipboard, Changed);
        }
    });
}

enum Captured {
    Text(String),
    Image { w: u32, h: u32, dib: Vec<u8>, thumb: Option<Pixels> },
}

fn format_id(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}

fn read_clipboard(hwnd: HWND) -> Option<Captured> {
    unsafe {
        if GetClipboardOwner().is_ok_and(|o| o == hwnd) {
            return None;
        }
        for private in [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("Clipboard Viewer Ignore")] {
            if IsClipboardFormatAvailable(format_id(private)).is_ok() {
                return None;
            }
        }
        if OpenClipboard(Some(hwnd)).is_err() {
            return None;
        }
        let _open = CloseOnDrop;
        (|| {
            let history = format_id(w!("CanIncludeInClipboardHistory"));
            if let Some(bytes) = read_format(history) {
                if bytes.len() >= 4 && u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) == 0 {
                    return None;
                }
            }
            if let Some(bytes) = read_format(CF_UNICODETEXT) {
                let wide: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                return Some(Captured::Text(String::from_utf16_lossy(&wide)));
            }
            if let Some(dib) = read_format(CF_DIB).filter(|d| d.len() <= MAX_IMAGE_BYTES) {
                if let Some((w, h, bmp)) = bmp_from_dib(&dib) {
                    let thumb = image::decode(&bmp, 48);
                    return Some(Captured::Image { w, h, dib, thumb });
                }
            }
            None
        })()
    }
}

unsafe fn read_format(format: u32) -> Option<Vec<u8>> {
    if IsClipboardFormatAvailable(format).is_err() {
        return None;
    }
    let h = GetClipboardData(format).ok()?;
    let mem = HGLOBAL(h.0);
    let size = GlobalSize(mem);
    let ptr = GlobalLock(mem) as *const u8;
    if ptr.is_null() || size == 0 {
        return None;
    }
    let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
    let _ = GlobalUnlock(mem);
    Some(bytes)
}

fn bmp_from_dib(dib: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let u32_at = |o: usize| dib.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let header = u32_at(0)? as usize;
    if header < 40 || dib.len() <= header {
        return None;
    }
    let w = (u32_at(4)? as i32).unsigned_abs();
    let h = (u32_at(8)? as i32).unsigned_abs();
    let bits = u16::from_le_bytes([*dib.get(14)?, *dib.get(15)?]) as u32;
    let compression = u32_at(16)?;
    let used = u32_at(32)?;
    let masks = if header == 40 && compression == 3 { 12 } else { 0 };
    let colors = if used > 0 { used } else if bits <= 8 { 1 << bits } else { 0 } as usize;
    let offset = BMP_HEADER + header + masks + colors * 4;
    let mut out = Vec::with_capacity(BMP_HEADER + dib.len());
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((BMP_HEADER + dib.len()) as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(offset as u32).to_le_bytes());
    out.extend_from_slice(dib);
    Some((w, h, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_dedupes_preserves_pins_and_caps() {
        let mut r = ClipRing::new(2);
        assert!(r.push_text("  first  "));
        assert!(!r.push_text("   "));
        let id1 = r.items[0].id;
        assert!(r.toggle_pin(id1));
        assert!(r.push_text("second"));
        assert!(r.push_text("third"));
        // Pinned item survives even though cap is 2 unpinned.
        assert_eq!(r.items.len(), 3);
        assert!(r.items.iter().any(|c| c.text.as_deref() == Some("first") && c.pinned));
        // Pushing "first" again keeps its pin and moves it to the front.
        assert!(r.push_text("first"));
        assert_eq!(r.items[0].text.as_deref(), Some("first"));
        assert!(r.items[0].pinned);
        r.clear_unpinned();
        assert_eq!(r.items.len(), 1);
    }

    #[test]
    fn preview_normalizes_whitespace() {
        let c = Clip {
            id: 1,
            text: Some("hello\n   world\t!".into()),
            image: None,
            thumb: None,
            dib: None,
            pinned: false,
        };
        assert_eq!(c.preview(), "hello world !");
        assert!(c.matches("WORLD"));
    }
}
