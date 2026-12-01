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
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    rtv: Option<ID3D11RenderTargetView>,
    back: Option<ID3D11Texture2D>,
    bitmap: Option<ID2D1Bitmap1>,
    /// Last glass pass, reused while its inputs are unchanged: frames that only change
    /// content (hover pill, clock, media) then cost a copy instead of a shading pass.
    cache: Option<(ID3D11Texture2D, ID3D11RenderTargetView)>,
    cache_key: Option<(glass::Params, usize)>,
    last_hit: bool,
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
                _target: target,
                _visual: visual,
                rtv: None,
                back: None,
                bitmap: None,
                cache: None,
                cache_key: None,
                last_hit: false,
                w: w.max(1),
                h: h.max(1),
                dpi,
            };
            s.bind(gpu)?;
            Ok(s)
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
        || code == windows::Win32::Foundation::D2DERR_RECREATE_TARGET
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
    fn recognizes_device_lost_errors() {
        assert!(is_device_lost(&windows::core::Error::from(DXGI_ERROR_DEVICE_REMOVED)));
        assert!(is_device_lost(&windows::core::Error::from(DXGI_ERROR_DEVICE_RESET)));
        assert!(is_device_lost(&windows::core::Error::from(windows::Win32::Foundation::D2DERR_RECREATE_TARGET)));
        assert!(!is_device_lost(&windows::core::Error::from(windows::Win32::Foundation::E_FAIL)));
    }
}
