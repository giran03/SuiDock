//! GPU rendering: one D3D11 device shared by every SuiDock window. Each window is a
//! DirectComposition visual over a flip-model swap chain; the glass pass draws first with
//! D3D11, then Direct2D draws the content on the same back buffer. Frames are only drawn
//! when something changed.

pub mod animation;
pub mod backdrop;
pub mod canvas;
pub mod glass;
pub mod image;
pub mod live;
pub mod palette;
pub mod text;

use windows::core::{Interface, Result};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

pub use canvas::{Canvas, Pt, Rect};

/// Width in pixels of the strips `Surface::glass_columns` measures.
pub const GLASS_COLUMN: u32 = 8;
/// The glass is measured at most this often: often enough for text, and cheap.
const GLASS_SAMPLE_MS: u128 = 350;

static SOFTWARE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True when the running renderer draws on the CPU (known once the `Gpu` exists).
pub fn running_on_cpu() -> bool {
    SOFTWARE.load(std::sync::atomic::Ordering::Relaxed)
}

pub struct Gpu {
    pub d3d: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub dxgi_factory: IDXGIFactory2,
    pub d2d_factory: ID2D1Factory1,
    pub d2d: ID2D1DeviceContext,
    pub dcomp: IDCompositionDevice,
    pub text: std::rc::Rc<text::Text>,
    pub glass: glass::Pipeline,
    /// 1x1 backdrop used before a wallpaper is ready and for solid styles.
    pub blank: backdrop::Backdrop,
    pub warp: bool,
    pub ramps: canvas::Ramps,
    pub multi_ramps: canvas::MultiRamps,
    pub solid_brush: std::cell::OnceCell<Option<ID2D1SolidColorBrush>>,
    /// The stroke style of paths, made on first use.
    pub round_joins: std::cell::OnceCell<Option<ID2D1StrokeStyle>>,
}

impl Gpu {
    /// `cpu` asks for WARP (software) first; otherwise the hardware device, with WARP as
    /// the fallback.
    pub fn new(cpu: bool) -> Result<Gpu> {
        let (d3d, ctx, warp) = create_d3d(cpu)?;
        SOFTWARE.store(warp, std::sync::atomic::Ordering::Relaxed);
        let dxgi: IDXGIDevice = d3d.cast()?;
        let adapter = unsafe { dxgi.GetAdapter()? };
        let dxgi_factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };
        let d2d_factory: ID2D1Factory1 = unsafe {
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&D2D1_FACTORY_OPTIONS::default()))?
        };
        let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi)? };
        let d2d = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        unsafe { d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE) };
        let dcomp: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi)? };
        let dwrite: IDWriteFactory5 = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let text = std::rc::Rc::new(text::Text::new(dwrite)?);
        canvas::set_measurer(text.clone());
        let glass = glass::Pipeline::new(&d3d)?;
        let blank = backdrop::Backdrop::from_pixels(&d3d, &ctx, &image::Pixels::solid(1, 1, [40, 40, 44, 255]), 0, 0)?;
        Ok(Gpu {
            d3d,
            ctx,
            dxgi_factory,
            d2d_factory,
            d2d,
            dcomp,
            text,
            glass,
            blank,
            warp,
            ramps: Default::default(),
            multi_ramps: Default::default(),
            solid_brush: Default::default(),
            round_joins: Default::default(),
        })
    }
}

fn create_d3d(cpu: bool) -> Result<(ID3D11Device, ID3D11DeviceContext, bool)> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
    let order = if cpu {
        [(D3D_DRIVER_TYPE_WARP, true), (D3D_DRIVER_TYPE_HARDWARE, false)]
    } else {
        [(D3D_DRIVER_TYPE_HARDWARE, false), (D3D_DRIVER_TYPE_WARP, true)]
    };
    for (driver, warp) in order {
        let mut device = None;
        let mut ctx = None;
        let ok = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
        };
        if ok.is_ok() {
            if let (Some(d), Some(c)) = (device, ctx) {
                return Ok((d, c, warp));
            }
        }
    }
    Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
}

/// A window's composition swap chain and its render targets.
pub struct Surface {
    pub swap: IDXGISwapChain1,
    target: Option<IDCompositionTarget>,
    _visual: IDCompositionVisual,
    rtv: Option<ID3D11RenderTargetView>,
    back: Option<ID3D11Texture2D>,
    bitmap: Option<ID2D1Bitmap1>,
    /// Last glass pass, reused while its inputs are unchanged: frames that only change
    /// content (hover pill, clock, media) then cost a copy instead of a shading pass.
    cache: Option<(ID3D11Texture2D, ID3D11RenderTargetView)>,
    cache_key: Option<(glass::Params, usize)>,
    last_hit: bool,
    /// Whether to keep `columns` up to date (only automatic text needs them).
    pub measure_glass: bool,
    /// Luminance of the finished glass by strip, left to right; NaN where there is none.
    columns: Vec<f32>,
    /// The glass changed since it was measured.
    unmeasured: bool,
    measured: Option<std::time::Instant>,
    readback: Option<ID3D11Texture2D>,
    pub w: u32,
    pub h: u32,
    pub dpi: f32,
}

impl Surface {
    pub fn new(gpu: &Gpu, hwnd: HWND, w: u32, h: u32, dpi: f32) -> Result<Surface> {
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w.max(1),
            Height: h.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Scaling: DXGI_SCALING_STRETCH,
            ..Default::default()
        };
        unsafe {
            let swap = gpu.dxgi_factory.CreateSwapChainForComposition(&gpu.d3d, &desc, None)?;
            let target = gpu.dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = gpu.dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            gpu.dcomp.Commit()?;
            let mut s = Surface {
                swap,
                target: Some(target),
                _visual: visual,
                rtv: None,
                back: None,
                bitmap: None,
                cache: None,
                cache_key: None,
                last_hit: false,
                measure_glass: false,
                columns: Vec::new(),
                unmeasured: true,
                measured: None,
                readback: None,
                w: w.max(1),
                h: h.max(1),
                dpi,
            };
            s.bind(gpu)?;
            Ok(s)
        }
    }

    /// Lets go of the window, which takes one composition target at a time. Call it before
    /// making the window a new surface; nothing drawn to this one shows afterwards.
    pub fn detach(&mut self) {
        if let Some(target) = self.target.take() {
            // Fails on a lost device, where releasing the target is all there is to do.
            let _ = unsafe { target.SetRoot(None::<&IDCompositionVisual>) };
        }
    }

    fn bind(&mut self, gpu: &Gpu) -> Result<()> {
        unsafe {
            let tex: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            let mut rtv = None;
            gpu.d3d.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
            self.rtv = rtv;
            self.back = Some(tex);
            self.cache = None;
            self.cache_key = None;
            self.readback = None;
            let surface: IDXGISurface = self.swap.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: self.dpi,
                dpiY: self.dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            self.bitmap = Some(gpu.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props))?);
        }
        Ok(())
    }

    pub fn resize(&mut self, gpu: &Gpu, w: u32, h: u32, dpi: f32) -> Result<()> {
        let (w, h) = (w.max(1), h.max(1));
        if w == self.w && h == self.h && dpi == self.dpi {
            return Ok(());
        }
        self.rtv = None;
        self.back = None;
        self.bitmap = None;
        self.cache = None;
        unsafe {
            gpu.d2d.SetTarget(None);
            gpu.ctx.OMSetRenderTargets(None, None);
            gpu.ctx.Flush();
            self.swap.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.w = w;
        self.h = h;
        self.dpi = dpi;
        self.bind(gpu)
    }

    /// Clears to transparent and runs the glass pass (when `glass` is given).
    pub fn begin<'g>(&mut self, gpu: &'g Gpu, glass: Option<(&glass::Params, &backdrop::Backdrop)>) -> Canvas<'g> {
        match (glass, &self.rtv, &self.back) {
            (Some((params, bd)), Some(_), Some(back)) => unsafe {
                let key = (*params, windows::core::Interface::as_raw(&bd.srv) as usize);
                if self.cache.is_none() {
                    self.cache = make_cache(gpu, self.w, self.h);
                    self.cache_key = None;
                }
                if let Some((tex, crtv)) = &self.cache {
                    self.last_hit = self.cache_key == Some(key);
                    if !self.last_hit {
                        self.unmeasured = true;
                        // Same backdrop and only some capsules' lift changed: reshade just them.
                        let partial = match &self.cache_key {
                            Some((old, srv)) if *srv == key.1 => glass::partial_region(old, params),
                            _ => None,
                        };
                        match partial {
                            Some(r) if r[2] > r[0] && r[3] > r[1] => {
                                gpu.glass.draw(&gpu.ctx, crtv, self.w, self.h, params, bd, Some(r));
                            }
                            Some(_) => {}
                            None => {
                                gpu.ctx.ClearRenderTargetView(crtv, &[0.0, 0.0, 0.0, 0.0]);
                                gpu.glass.draw(&gpu.ctx, crtv, self.w, self.h, params, bd, None);
                            }
                        }
                        self.cache_key = Some(key);
                    }
                    gpu.ctx.CopyResource(back, tex);
                }
                self.measure(gpu);
            },
            (_, Some(rtv), _) => unsafe {
                gpu.ctx.ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 0.0]);
            },
            _ => {}
        }
        unsafe {
            if let Some(b) = &self.bitmap {
                gpu.d2d.SetTarget(b);
            }
            gpu.d2d.SetDpi(self.dpi, self.dpi);
            gpu.d2d.BeginDraw();
        }
        Canvas::new(gpu, self.dpi / 96.0)
    }

    /// Brings `columns` up to date when the glass changed, unless that was done just now.
    fn measure(&mut self, gpu: &Gpu) {
        if !self.measure_glass || !self.unmeasured || self.measured.is_some_and(|at| at.elapsed().as_millis() < GLASS_SAMPLE_MS) {
            return;
        }
        // Also when it fails: the next change of the glass tries again, not every frame.
        self.measured = Some(std::time::Instant::now());
        self.unmeasured = false;
        let Some((tex, _)) = &self.cache else { return };
        if self.readback.is_none() {
            self.readback = readable_copy(gpu, self.w, self.h);
        }
        let Some(copy) = &self.readback else { return };
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            gpu.ctx.CopyResource(copy, tex);
            if gpu.ctx.Map(copy, 0, D3D11_MAP_READ, 0, Some(&mut map)).is_err() || map.pData.is_null() {
                return;
            }
            // The last row need not be padded to the full pitch.
            let len = (self.h as usize - 1) * map.RowPitch as usize + self.w as usize * 4;
            let bytes = std::slice::from_raw_parts(map.pData as *const u8, len);
            glass_columns(bytes, self.w as usize, map.RowPitch as usize, &mut self.columns);
            gpu.ctx.Unmap(copy, 0);
        }
    }

    /// How bright the glass is, by strip of `GLASS_COLUMN` pixels. Empty until measured.
    pub fn glass_columns(&self) -> &[f32] {
        &self.columns
    }

    /// The glass has changed but was measured too recently: another frame has to follow.
    pub fn glass_unmeasured(&self) -> bool {
        self.measure_glass && self.unmeasured
    }

    pub fn glass_was_cached(&self) -> bool {
        self.last_hit
    }

    /// Forgets the cached glass (call when the backdrop texture is replaced).
    pub fn invalidate_glass(&mut self) {
        self.cache_key = None;
    }

    /// Ends drawing and presents. Returns Err on device loss so the caller can rebuild.
    pub fn end(&self, gpu: &Gpu) -> Result<()> {
        unsafe {
            gpu.d2d.EndDraw(None, None)?;
            gpu.d2d.SetTarget(None);
            self.swap.Present(1, DXGI_PRESENT(0)).ok()
        }
    }
}

/// True when a DXGI / Direct2D error means the GPU device was lost or reset and all
/// device-dependent resources must be recreated.
pub fn is_device_lost(err: &windows::core::Error) -> bool {
    let code = err.code();
    code == DXGI_ERROR_DEVICE_REMOVED
        || code == DXGI_ERROR_DEVICE_RESET
        || code == DXGI_ERROR_DEVICE_HUNG
        || code == DXGI_ERROR_DRIVER_INTERNAL_ERROR
        || code == windows::Win32::Foundation::D2DERR_RECREATE_TARGET
}

/// Average relative luminance of each strip of `GLASS_COLUMN` pixels in premultiplied BGRA
/// rows, over the opaque pixels only: the rest is shadow and corners.
fn glass_columns(bytes: &[u8], w: usize, pitch: usize, out: &mut Vec<f32>) {
    let strip = GLASS_COLUMN as usize;
    let linear: [f32; 256] = std::array::from_fn(|i| {
        let c = i as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    });
    let mut sums = vec![(0.0f32, 0u32); w.div_ceil(strip)];
    for row in bytes.chunks(pitch.max(1)).step_by(4) {
        for (x, p) in row.chunks_exact(4).take(w).enumerate().step_by(2) {
            if p[3] == 255 {
                let s = &mut sums[x / strip];
                s.0 += 0.0722 * linear[p[0] as usize] + 0.7152 * linear[p[1] as usize] + 0.2126 * linear[p[2] as usize];
                s.1 += 1;
            }
        }
    }
    out.clear();
    out.extend(sums.iter().map(|(sum, n)| if *n > 0 { sum / *n as f32 } else { f32::NAN }));
}

fn readable_copy(gpu: &Gpu, w: u32, h: u32) -> Option<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { gpu.d3d.CreateTexture2D(&desc, None, Some(&mut tex)).ok()? };
    tex
}

/// Offscreen target for the cached glass pass, same size and format as the back buffer.
fn make_cache(gpu: &Gpu, w: u32, h: u32) -> Option<(ID3D11Texture2D, ID3D11RenderTargetView)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    unsafe {
        let mut tex = None;
        gpu.d3d.CreateTexture2D(&desc, None, Some(&mut tex)).ok()?;
        let tex = tex?;
        let mut rtv = None;
        gpu.d3d.CreateRenderTargetView(&tex, None, Some(&mut rtv)).ok()?;
        Some((tex, rtv?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_is_measured_by_strip_and_only_where_opaque() {
        let w = 20;
        let pitch = w * 4 + 12;
        let mut bytes = vec![0u8; pitch * 8];
        for row in bytes.chunks_mut(pitch) {
            for x in 0..16 {
                let v = if x < 8 { 255 } else { 0 };
                row[x * 4..x * 4 + 4].copy_from_slice(&[v, v, v, 255]);
            }
            // Shadow, not glass.
            row[17 * 4 + 3] = 60;
        }
        let mut out = vec![9.0; 40];
        glass_columns(&bytes, w, pitch, &mut out);
        assert_eq!(out.len(), 3);
        assert!((out[0] - 1.0).abs() < 1e-3 && out[1] == 0.0 && out[2].is_nan());
    }

    #[test]
    fn recognizes_device_lost_errors() {
        assert!(is_device_lost(&windows::core::Error::from(DXGI_ERROR_DEVICE_REMOVED)));
        assert!(is_device_lost(&windows::core::Error::from(DXGI_ERROR_DEVICE_RESET)));
        assert!(is_device_lost(&windows::core::Error::from(windows::Win32::Foundation::D2DERR_RECREATE_TARGET)));
        assert!(!is_device_lost(&windows::core::Error::from(windows::Win32::Foundation::E_FAIL)));
    }

    /// The device-loss rebuild: a window takes only one composition target, so the old
    /// surface has to let go of it before the new device can make another.
    #[test]
    fn a_detached_surface_frees_its_window_for_a_new_device() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                windows::core::w!("STATIC"),
                windows::core::w!(""),
                WS_POPUP,
                0,
                0,
                16,
                16,
                None,
                None,
                None,
                None,
            )
        }
        .expect("window");
        let old_gpu = Gpu::new(true).expect("gpu");
        let mut old = Surface::new(&old_gpu, hwnd, 16, 16, 96.0).expect("surface");
        let new_gpu = Gpu::new(true).expect("second gpu");
        let taken = Surface::new(&new_gpu, hwnd, 16, 16, 96.0).err().map(|e| e.code());
        assert_eq!(taken, Some(windows::core::HRESULT(0x8898_0800_u32 as i32)));
        old.detach();
        assert!(Surface::new(&new_gpu, hwnd, 16, 16, 96.0).is_ok());
        drop(old);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
