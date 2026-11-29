//! What sits behind the glass. As a reserved appbar only the wallpaper can be behind the
//! dock, so the default source is the wallpaper itself: decoded once per change on a
//! worker, cropped to the dock rectangle plus a margin, uploaded with a mip chain (the mips
//! are the frost). Nothing is captured per frame.

use windows::core::{Result, BOOL, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC,
};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, FindWindowExW, FindWindowW, GetWindowRect, IsWindowVisible};

use super::image::{self, Pixels};

pub const MIP_LEVELS: u32 = 6;

/// Cloning shares the same GPU texture.
#[derive(Clone)]
pub struct Backdrop {
    pub srv: ID3D11ShaderResourceView,
    pub tex: ID3D11Texture2D,
    pub w: u32,
    pub h: u32,
    /// Where the window's top-left pixel sits in the texture.
    pub origin: (i32, i32),
}

impl Backdrop {
    /// Allocates an empty mipmapped BGRA texture + SRV for GPU live-capture copies.
    pub fn new_empty(d3d: &ID3D11Device, w: u32, h: u32, ox: i32, oy: i32) -> Result<Backdrop> {
        let (w, h) = (w.max(1), h.max(1));
        let levels = if w >= 32 && h >= 32 { MIP_LEVELS } else { 1 };
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: levels,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
        };
        unsafe {
            let mut tex = None;
            d3d.CreateTexture2D(&desc, None, Some(&mut tex))?;
            let tex = tex.unwrap();
            let sd = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: levels },
                },
            };
            let mut srv = None;
            d3d.CreateShaderResourceView(&tex, Some(&sd), Some(&mut srv))?;
            let srv = srv.unwrap();
            Ok(Backdrop { srv, tex, w, h, origin: (ox, oy) })
        }
    }

    pub fn from_pixels(d3d: &ID3D11Device, ctx: &ID3D11DeviceContext, px: &Pixels, ox: i32, oy: i32) -> Result<Backdrop> {
        let bd = Self::new_empty(d3d, px.w, px.h, ox, oy)?;
        unsafe {
            ctx.UpdateSubresource(&bd.tex, 0, None, px.pbgra.as_ptr() as *const _, px.w * 4, 0);
            if bd.w >= 32 && bd.h >= 32 {
                ctx.GenerateMips(&bd.srv);
            }
        }
        Ok(bd)
    }
}

/// How Windows places the wallpaper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum Fit { Center, Tile, Stretch, Fit, Fill, Span }

/// Where a `iw`x`ih` image lands on a monitor (screen pixels): x, y, w, h.
pub fn placement(fit: Fit, iw: f32, ih: f32, mon: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
    let (mx, my, mw, mh) = mon;
    let center = |w: f32, h: f32| (mx + (mw - w) / 2.0, my + (mh - h) / 2.0, w, h);
    match fit {
        Fit::Stretch => (mx, my, mw, mh),
        Fit::Center | Fit::Tile => center(iw, ih),
        Fit::Fit => {
            let s = (mw / iw).min(mh / ih);
            center(iw * s, ih * s)
        }
        Fit::Fill | Fit::Span => {
            let s = (mw / iw).max(mh / ih);
            center(iw * s, ih * s)
        }
    }
}

pub struct Wall {
    path: String,
    fit: Fit,
    /// Monitor (or virtual screen for Span) the image is laid out on.
    area: RECT,
    bg: [u8; 4],
}

pub fn is_override_wallpaper(wall: &Wall) -> bool {
    wall.path.to_ascii_lowercase().contains("wallpaperengineoverride")
}

fn reg_string(key: &str, value: &str) -> Option<String> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let (k, v) = (HSTRING::from(key), HSTRING::from(value));
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &k, &v, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)).ok().ok()?;
    }
    let n = (size as usize / 2).saturating_sub(1).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// Reads the wallpaper from the registry (Control Panel\Desktop). No calls into Explorer:
/// IDesktopWallpaper is served by Explorer and can deadlock against an appbar.
pub fn query(screen: RECT) -> Option<Wall> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN};
    let desk = r"Control Panel\Desktop";
    let path = reg_string(desk, "WallPaper").unwrap_or_default();
    let style = reg_string(desk, "WallpaperStyle").and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(10);
    let tile = reg_string(desk, "TileWallpaper").map(|v| v.trim() == "1").unwrap_or(false);
    let fit = fit_from_registry(style, tile);
    let bg = reg_string(r"Control Panel\Colors", "Background")
        .and_then(|v| {
            let p: Vec<u8> = v.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            (p.len() == 3).then(|| [p[2], p[1], p[0], 255])
        })
        .unwrap_or([0, 0, 0, 255]);
    let area = unsafe {
        if fit == Fit::Span {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            RECT { left: x, top: y, right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN), bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN) }
        } else {
            let c = windows::Win32::Foundation::POINT { x: (screen.left + screen.right) / 2, y: (screen.top + screen.bottom) / 2 };
            let m = MonitorFromPoint(c, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(m, &mut mi);
            mi.rcMonitor
        }
    };
    Some(Wall { path, fit, area, bg })
}

/// WallpaperStyle/TileWallpaper values as written by Settings > Personalization.
pub fn fit_from_registry(style: u32, tile: bool) -> Fit {
    match (style, tile) {
        (0, true) => Fit::Tile,
        (0, false) => Fit::Center,
        (2, _) => Fit::Stretch,
        (6, _) => Fit::Fit,
        (22, _) => Fit::Span,
        _ => Fit::Fill,
    }
}

/// Builds the backdrop for `screen` (the dock window rectangle grown by the margin), in
/// screen pixels, from a `query` result. Runs on a worker thread.
pub fn wallpaper(screen: RECT, wall: Wall) -> Option<Pixels> {
    let w = (screen.right - screen.left).max(1) as u32;
    let h = (screen.bottom - screen.top).max(1) as u32;
    let mut out = Pixels::solid(w, h, wall.bg);
    if wall.path.is_empty() || !std::path::Path::new(&wall.path).exists() {
        crate::log(&format!("wallpaper: no image file ({:?}), using the background colour", wall.path));
        return Some(out);
    }
    let done = image::with_wic(|wic| unsafe {
        let src = match image::open_file(wic, &wall.path) {
            Ok(s) => s,
            Err(e) => {
                crate::log(&format!("wallpaper: cannot decode {}: {e}", wall.path));
                return None;
            }
        };
        let (mut iw, mut ih) = (0u32, 0u32);
        src.GetSize(&mut iw, &mut ih).ok()?;
        if iw == 0 || ih == 0 {
            return Some(());
        }
        let a = &wall.area;
        let mon = (a.left as f32, a.top as f32, (a.right - a.left) as f32, (a.bottom - a.top) as f32);
        let tiles: Vec<(f32, f32, f32, f32)> = if wall.fit == Fit::Tile {
            // Tiles start at the monitor's top-left corner, unscaled.
            let mut v = Vec::new();
            let mut ty = a.top as f32;
            while ty < a.bottom as f32 {
                let mut tx = a.left as f32;
                while tx < a.right as f32 {
                    v.push((tx, ty, iw as f32, ih as f32));
                    tx += iw as f32;
                }
                ty += ih as f32;
            }
            v
        } else {
            vec![placement(wall.fit, iw as f32, ih as f32, mon)]
        };
        for (px, py, pw, ph) in tiles {
            let (pw_i, ph_i) = (pw.round().max(1.0) as u32, ph.round().max(1.0) as u32);
            let src_scaled: IWICBitmapSource = if (pw_i, ph_i) == (iw, ih) {
                src.clone()
            } else {
                let sc = wic.CreateBitmapScaler().ok()?;
                sc.Initialize(&src, pw_i, ph_i, WICBitmapInterpolationModeFant).ok()?;
                sc.into()
            };
            // Intersection of the placed image with the requested screen rectangle.
            let x0 = (px.round() as i32).max(screen.left);
            let y0 = (py.round() as i32).max(screen.top);
            let x1 = (px.round() as i32 + pw_i as i32).min(screen.right);
            let y1 = (py.round() as i32 + ph_i as i32).min(screen.bottom);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let rect = WICRect { X: x0 - px.round() as i32, Y: y0 - py.round() as i32, Width: x1 - x0, Height: y1 - y0 };
            let part = image::to_pbgra(wic, &src_scaled, Some(rect))?;
            for row in 0..part.h {
                let dy = (y0 - screen.top) as u32 + row;
                let dx = (x0 - screen.left) as u32;
                let d = ((dy * w + dx) * 4) as usize;
                let s = (row * part.w * 4) as usize;
                let n = (part.w * 4) as usize;
                out.pbgra[d..d + n].copy_from_slice(&part.pbgra[s..s + n]);
            }
        }
        Some(())
    });
    if done.is_none() {
        crate::log("wallpaper: crop failed, using the background colour");
    }
    Some(out)
}

#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, hdc_blt: HDC, flags: u32) -> BOOL;
}

/// Captures ONLY the Windows desktop wallpaper host window (`WorkerW` / `Progman`) for `screen`,
/// never capturing application windows above it. Used as a fallback when the registry wallpaper
/// path points to a black/override placeholder (e.g. Wallpaper Engine).
pub fn capture_desktop_wallpaper(screen: RECT) -> Option<Pixels> {
    const PW_RENDERFULLCONTENT: u32 = 2;
    let w = (screen.right - screen.left).max(1) as u32;
    let h = (screen.bottom - screen.top).max(1) as u32;

    unsafe {
        struct Search {
            worker: HWND,
        }
        unsafe extern "system" fn enum_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
            let st = &mut *(lp.0 as *mut Search);
            let shell = FindWindowExW(Some(hwnd), None, windows::core::w!("SHELLDLL_DefView"), None).unwrap_or_default();
            if !shell.0.is_null() {
                let w = FindWindowExW(None, Some(hwnd), windows::core::w!("WorkerW"), None).unwrap_or_default();
                if !w.0.is_null() {
                    st.worker = w;
                    return BOOL(0);
                }
            }
            BOOL(1)
        }

        let mut st = Search { worker: HWND::default() };
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut st as *mut Search as isize));
        let progman = FindWindowW(windows::core::w!("Progman"), None).unwrap_or_default();
        let progman_worker = if !progman.0.is_null() {
            FindWindowExW(Some(progman), None, windows::core::w!("WorkerW"), None).unwrap_or_default()
        } else {
            HWND::default()
        };

        let mut candidates = Vec::new();
        for c in [st.worker, progman_worker, progman] {
            if !c.0.is_null() && IsWindowVisible(c).as_bool() && !candidates.contains(&c) {
                candidates.push(c);
            }
        }

        let mem_dc = CreateCompatibleDC(None);
        if mem_dc.is_invalid() {
            return None;
        }

        let mut result = None;
        for wall_hwnd in candidates {
            let mut wr = RECT::default();
            if GetWindowRect(wall_hwnd, &mut wr).is_err() {
                continue;
            }
            if wr.right <= screen.left || wr.left >= screen.right || wr.bottom <= screen.top || wr.top >= screen.bottom {
                continue;
            }
            let ww = (wr.right - wr.left).max(1) as u32;
            let wh = (wr.bottom - wr.top).max(1) as u32;
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: ww as i32,
                    biHeight: -(wh as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(hbmp) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                continue;
            };
            if hbmp.is_invalid() || bits.is_null() {
                let _ = DeleteObject(hbmp.into());
                continue;
            }
            let old = SelectObject(mem_dc, hbmp.into());
            let ok = PrintWindow(wall_hwnd, mem_dc, PW_RENDERFULLCONTENT).as_bool();
            if ok {
                let mut pbgra = vec![0u8; (w * h * 4) as usize];
                let src_stride = (ww * 4) as usize;
                let dst_stride = (w * 4) as usize;
                let full_slice = std::slice::from_raw_parts(bits as *const u8, (ww * wh * 4) as usize);
                let x_off = (screen.left - wr.left).max(0) as usize;
                let y_off = (screen.top - wr.top).max(0) as usize;
                let copy_w = (w as usize).min((ww as usize).saturating_sub(x_off));
                let copy_h = (h as usize).min((wh as usize).saturating_sub(y_off));
                for row in 0..copy_h {
                    let s0 = (y_off + row) * src_stride + x_off * 4;
                    let d0 = row * dst_stride;
                    pbgra[d0..d0 + copy_w * 4].copy_from_slice(&full_slice[s0..s0 + copy_w * 4]);
                }
                for px in pbgra.chunks_exact_mut(4) {
                    px[3] = 255;
                }
                let pixels = Pixels { w, h, pbgra };
                if pixels.luminance() >= 0.005 {
                    result = Some(pixels);
                }
            }
            SelectObject(mem_dc, old);
            let _ = DeleteObject(hbmp.into());
            if result.is_some() {
                break;
            }
        }

        let _ = DeleteDC(mem_dc);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_covers_and_centers() {
        let (x, y, w, h) = placement(Fit::Fill, 1000.0, 500.0, (0.0, 0.0, 1920.0, 1080.0));
        assert!(w >= 1920.0 && h >= 1080.0);
        assert!((x + w / 2.0 - 960.0).abs() < 0.5 && (y + h / 2.0 - 540.0).abs() < 0.5);
    }

    #[test]
    fn registry_styles() {
        assert_eq!(fit_from_registry(10, false), Fit::Fill);
        assert_eq!(fit_from_registry(22, false), Fit::Span);
        assert_eq!(fit_from_registry(0, true), Fit::Tile);
        assert_eq!(fit_from_registry(0, false), Fit::Center);
    }

    #[test]
    fn fit_is_contained() {
        let (_, _, w, h) = placement(Fit::Fit, 1000.0, 1000.0, (0.0, 0.0, 1920.0, 1080.0));
        assert!(w <= 1920.0 && h <= 1080.0 && (h - 1080.0).abs() < 0.5);
    }
}
