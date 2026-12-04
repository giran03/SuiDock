//! App icon extraction on a single worker thread. Results come back as `Event::Icon`.

use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

use windows::core::HSTRING;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, IBindCtx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY};

use crate::events::{self, Event};
use crate::render::image::Pixels;

struct Job {
    key: String,
    source: String,
    px: u32,
}

static TX: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();

/// Queues an extraction of `source` (an exe path or `shell:AppsFolder\<AUMID>`) at `px`
/// pixels square. Non-blocking; the result arrives as `Event::Icon { key, .. }`.
pub fn request(key: String, source: String, px: u32) {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel::<Job>();
        let _ = std::thread::Builder::new().name("suidock-icons".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            for job in rx {
                let pixels = extract(&job.source, job.px);
                events::post(Event::Icon { key: job.key, pixels });
            }
        });
        Mutex::new(tx)
    });
    if let Ok(tx) = tx.lock() {
        let _ = tx.send(Job { key, source, px });
    }
}

pub(crate) fn extract(source: &str, px: u32) -> Option<Pixels> {
    unsafe {
        let name = HSTRING::from(source);
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&name, None::<&IBindCtx>).ok()?;
        let hbmp = factory.GetImage(SIZE { cx: px as i32, cy: px as i32 }, SIIGBF_ICONONLY).ok()?;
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
    normalize_bgra(&mut buf);
    Some(Pixels { w: w as u32, h: h as u32, pbgra: buf })
}

/// Makes shell-provided BGRA safe to use as premultiplied: fully transparent data (no alpha
/// channel) becomes opaque, and straight-alpha data (some channel above alpha) is premultiplied.
pub fn normalize_bgra(px: &mut [u8]) {
    if px.chunks_exact(4).all(|p| p[3] == 0) {
        for p in px.chunks_exact_mut(4) {
            p[3] = 255;
        }
        return;
    }
    let straight = px.chunks_exact(4).any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]);
    if straight {
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_alpha_becomes_opaque() {
        let mut p = vec![10, 20, 30, 0, 1, 2, 3, 0];
        normalize_bgra(&mut p);
        assert_eq!(p, vec![10, 20, 30, 255, 1, 2, 3, 255]);
    }

    #[test]
    fn straight_alpha_is_premultiplied() {
        let mut p = vec![255, 255, 255, 128, 0, 0, 0, 255];
        normalize_bgra(&mut p);
        assert_eq!(p, vec![128, 128, 128, 128, 0, 0, 0, 255]);
    }

    #[test]
    fn premultiplied_is_untouched() {
        let mut p = vec![64, 64, 64, 128, 0, 0, 0, 0];
        let q = p.clone();
        normalize_bgra(&mut p);
        assert_eq!(p, q);
    }
}
