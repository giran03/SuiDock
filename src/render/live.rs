//! T2 live glass capture via DXGI Desktop Duplication, strictly gated on the GPU
//! renderer (`!gpu.warp`). Captures only the dock window rectangle plus margin, skips
//! frames whose dirty rectangles do not touch it, and falls back to T1 with backoff on
//! `DXGI_ERROR_ACCESS_LOST`. Each monitor has one duplication, shared by its dock and popup.
//!
//! On a rotated screen the duplicated surface (and its dirty rectangles) stay in the
//! panel's own, unrotated orientation, while window rectangles are in desktop orientation.
//! The wanted region is found in surface space and turned upright with Direct2D.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use windows::core::Interface;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_IGNORE, D2D1_PIXEL_FORMAT, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270,
    DXGI_MODE_ROTATION_ROTATE90, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, IDXGISurface, DXGI_ERROR_MORE_DATA,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT,
};
use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE};

use super::backdrop::Backdrop;
use super::Gpu;

const BACKOFF_SECS: [u64; 5] = [1, 2, 5, 10, 30];

/// Timer period for polling: capped by `max_fps` (and 30 fps on battery).
pub fn poll_ms(on_battery: bool, max_fps: u32) -> u32 {
    let fps = max_fps.clamp(15, 60);
    let effective = if on_battery { fps.min(30) } else { fps };
    if effective >= 60 { 15 } else { (1000 / effective).max(15) }
}

/// How the panel is turned relative to the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn { None, Quarter, Half, ThreeQuarter }

impl Turn {
    fn of(r: DXGI_MODE_ROTATION) -> Turn {
        match r {
            DXGI_MODE_ROTATION_ROTATE90 => Turn::Quarter,
            DXGI_MODE_ROTATION_ROTATE180 => Turn::Half,
            DXGI_MODE_ROTATION_ROTATE270 => Turn::ThreeQuarter,
            _ => Turn::None,
        }
    }

    /// Where the monitor-local desktop rectangle `r` lies on the duplicated surface of a
    /// monitor that is `w`x`h` on the desktop.
    fn to_surface(self, r: RECT, w: i32, h: i32) -> RECT {
        match self {
            Turn::None => r,
            Turn::Quarter => RECT { left: r.top, top: w - r.right, right: r.bottom, bottom: w - r.left },
            Turn::Half => RECT { left: w - r.right, top: h - r.bottom, right: w - r.left, bottom: h - r.top },
            Turn::ThreeQuarter => RECT { left: h - r.bottom, top: r.left, right: h - r.top, bottom: r.right },
        }
    }

    /// Direct2D matrix (M11, M12, M21, M22, M31, M32) that draws a surface-oriented image
    /// upright into a `w`x`h` desktop-oriented one.
    fn upright(self, w: f32, h: f32) -> [f32; 6] {
        match self {
            Turn::None => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            Turn::Quarter => [0.0, 1.0, -1.0, 0.0, w, 0.0],
            Turn::Half => [-1.0, 0.0, 0.0, -1.0, w, h],
            Turn::ThreeQuarter => [0.0, -1.0, 1.0, 0.0, 0.0, h],
        }
    }
}

const FINGERPRINT_SEED: u64 = 0xcbf2_9ce4_8422_2325;

/// Folds `bytes` into a running fingerprint, eight at a time (change detection only).
fn fingerprint(mut hash: u64, bytes: &[u8]) -> u64 {
    let step = |h: u64, v: u64| (h ^ v).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
    let mut words = bytes.chunks_exact(8);
    for w in &mut words {
        hash = step(hash, u64::from_le_bytes(w.try_into().unwrap_or_default()));
    }
    words.remainder().iter().fold(hash, |h, &b| step(h, u64::from(b)))
}

fn readable_texture(gpu: &Gpu, w: u32, h: u32) -> Option<ID3D11Texture2D> {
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

/// Intermediate images for turning a rotated crop upright, reused between frames.
struct Rotator {
    size: (u32, u32),
    side_tex: ID3D11Texture2D,
    side: ID2D1Bitmap1,
    up_tex: ID3D11Texture2D,
    up: ID2D1Bitmap1,
}

fn plain_texture(gpu: &Gpu, w: u32, h: u32, options: D2D1_BITMAP_OPTIONS) -> Option<(ID3D11Texture2D, ID2D1Bitmap1)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        colorContext: std::mem::ManuallyDrop::new(None),
    };
    unsafe {
        let mut tex = None;
        gpu.d3d.CreateTexture2D(&desc, None, Some(&mut tex)).ok()?;
        let tex = tex?;
        let surface: IDXGISurface = tex.cast().ok()?;
        let bitmap = gpu.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props)).ok()?;
        Some((tex, bitmap))
    }
}

impl Rotator {
    /// For an upright `w`x`h` crop of a monitor turned by `turn`.
    fn new(gpu: &Gpu, turn: Turn, w: u32, h: u32) -> Option<Rotator> {
        let (sw, sh) = if turn == Turn::Half { (w, h) } else { (h, w) };
        let (side_tex, side) = plain_texture(gpu, sw, sh, D2D1_BITMAP_OPTIONS_NONE)?;
        let (up_tex, up) = plain_texture(gpu, w, h, D2D1_BITMAP_OPTIONS_TARGET)?;
        Some(Rotator { size: (w, h), side_tex, side, up_tex, up })
    }

    /// Draws `side` upright into `up`. Must run outside any other Direct2D frame.
    fn turn(&self, gpu: &Gpu, turn: Turn) -> bool {
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let [m11, m12, m21, m22, m31, m32] = turn.upright(w, h);
        let (sw, sh) = if turn == Turn::Half { (w, h) } else { (h, w) };
        let dest = D2D_RECT_F { left: 0.0, top: 0.0, right: sw, bottom: sh };
        unsafe {
            gpu.d2d.SetTarget(&self.up);
            gpu.d2d.SetDpi(96.0, 96.0);
            gpu.d2d.BeginDraw();
            gpu.d2d.SetTransform(&windows_numerics::Matrix3x2 { M11: m11, M12: m12, M21: m21, M22: m22, M31: m31, M32: m32 });
            gpu.d2d.DrawBitmap(&self.side, Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
            gpu.d2d.SetTransform(&windows_numerics::Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 });
            let ok = gpu.d2d.EndDraw(None, None).is_ok();
            gpu.d2d.SetTarget(None);
            ok
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    Updated,
    Unchanged,
    Lost,
}

#[derive(Default)]
pub struct LiveBackoff {
    failures: usize,
    next_try: Option<Instant>,
}

impl LiveBackoff {
    pub fn ready(&self, now: Instant) -> bool {
        self.next_try.is_none_or(|t| now >= t)
    }

    pub fn record_failure(&mut self, now: Instant) {
        let secs = BACKOFF_SECS[self.failures.min(BACKOFF_SECS.len() - 1)];
        self.failures += 1;
        self.next_try = Some(now + Duration::from_secs(secs));
    }

    pub fn reset(&mut self) {
        self.failures = 0;
        self.next_try = None;
    }
}

/// How a view's wanted rectangle changed since the last poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retarget {
    Same,
    /// Same size elsewhere: the picture must be copied again.
    Moved,
    /// A different size: the backdrop must be rebuilt.
    Resized,
}

fn retarget(old: RECT, new: RECT) -> Retarget {
    if old == new {
        Retarget::Same
    } else if (old.right - old.left, old.bottom - old.top) == (new.right - new.left, new.bottom - new.top) {
        Retarget::Moved
    } else {
        Retarget::Resized
    }
}

/// One user's part of a monitor: the rectangle it wants and the picture of it.
struct View {
    want: RECT,
    backdrop: Backdrop,
    /// Set for a new or moved view: its next frame is copied whatever changed.
    needs_copy: bool,
    filled: bool,
    /// The picture changed since its owner last polled.
    fresh: bool,
    rotator: Option<Rotator>,
    /// CPU-readable copy of the crop and the fingerprint of the last one used.
    probe: Option<((u32, u32), ID3D11Texture2D)>,
    seen: Option<u64>,
}

/// The desktop duplication of one monitor. Windows refuses a second one from the same
/// process, so the dock and its popup share it; one acquired frame serves every view.
struct Source {
    /// None once access is lost: it must be released before a new one can be opened.
    dup: Option<IDXGIOutputDuplication>,
    monitor: RECT,
    turn: Turn,
    views: Vec<Weak<RefCell<View>>>,
    last_poll: Instant,
    dirty_buf: Vec<RECT>,
    move_buf: Vec<DXGI_OUTDUPL_MOVE_RECT>,
}

thread_local! {
    /// Duplications in use (the UI thread owns every capture).
    static SOURCES: RefCell<Vec<Weak<RefCell<Source>>>> = const { RefCell::new(Vec::new()) };
}

impl Source {
    /// The working duplication of `monitor`, opened if nobody holds one.
    fn shared(gpu: &Gpu, monitor: RECT) -> Option<Rc<RefCell<Source>>> {
        SOURCES.with(|all| {
            let mut all = all.borrow_mut();
            all.retain(|s| s.strong_count() > 0);
            let open = all.iter().filter_map(Weak::upgrade).find(|s| {
                let s = s.borrow();
                s.monitor == monitor && s.dup.is_some()
            });
            if open.is_some() {
                return open;
            }
            let source = Rc::new(RefCell::new(Source::open(gpu, monitor)?));
            all.push(Rc::downgrade(&source));
            Some(source)
        })
    }

    fn open(gpu: &Gpu, monitor: RECT) -> Option<Source> {
        unsafe {
            let dxgi: IDXGIDevice = gpu.d3d.cast().ok()?;
            let adapter = dxgi.GetAdapter().ok()?;
            let mut i = 0;
            while let Ok(out) = adapter.EnumOutputs(i) {
                i += 1;
                let Ok(desc) = out.GetDesc() else { continue };
                if desc.DesktopCoordinates != monitor {
                    continue;
                }
                let Ok(out1) = out.cast::<IDXGIOutput1>() else { continue };
                let dup = out1.DuplicateOutput(&gpu.d3d).ok()?;
                let turn = Turn::of(dup.GetDesc().Rotation);
                return Some(Source {
                    dup: Some(dup),
                    monitor,
                    turn,
                    views: Vec::new(),
                    last_poll: Instant::now() - Duration::from_secs(1),
                    dirty_buf: Vec::with_capacity(16),
                    move_buf: Vec::with_capacity(8),
                });
            }
        }
        None
    }

    /// Acquires the next desktop frame (rate-limited to 60 fps on AC, 30 fps on battery) and
    /// copies it into each view whose part of the screen changed.
    fn pump(&mut self, gpu: &Gpu, on_battery: bool) {
        // A little under the timer period, so timer jitter does not drop every other tick.
        let min_dt = Duration::from_millis(u64::from(poll_ms(on_battery, 60)) - 3);
        let now = Instant::now();
        if now.duration_since(self.last_poll) < min_dt {
            return;
        }
        self.last_poll = now;
        let Some(dup) = self.dup.clone() else { return };

        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res = None;
        if let Err(e) = unsafe { dup.AcquireNextFrame(0, &mut info, &mut res) } {
            if e.code() != DXGI_ERROR_WAIT_TIMEOUT {
                self.dup = None;
            }
            return;
        }
        let tex = res.and_then(|r| r.cast::<ID3D11Texture2D>().ok());
        let (monitor, turn) = (self.monitor, self.turn);
        let (mw, mh) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
        self.views.retain(|v| v.strong_count() > 0);
        let views: Vec<_> = self.views.iter().filter_map(Weak::upgrade).collect();
        for view in views {
            let mut view = view.borrow_mut();
            let local = turn.to_surface(to_local(view.want, monitor), mw, mh);
            let changed = info.LastPresentTime != 0 && (info.TotalMetadataBufferSize == 0 || self.any_dirty_intersects(&dup, local));
            // A view's first frame is taken whatever it reports: it holds the whole screen.
            if view.needs_copy || changed {
                if let Some(tex) = tex.as_ref() {
                    if view.copy_from(gpu, tex, monitor, turn) {
                        view.needs_copy = false;
                        view.filled = true;
                        view.fresh = true;
                    }
                }
            }
        }
        unsafe {
            let _ = dup.ReleaseFrame();
        }
    }

    fn any_dirty_intersects(&mut self, dup: &IDXGIOutputDuplication, local_cap: RECT) -> bool {
        let mut move_bytes = 0u32;
        if self.move_buf.is_empty() {
            self.move_buf.resize(8, DXGI_OUTDUPL_MOVE_RECT::default());
        }
        let mhr = unsafe {
            dup.GetFrameMoveRects(
                (self.move_buf.len() * std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>()) as u32,
                self.move_buf.as_mut_ptr(),
                &mut move_bytes,
            )
        };
        if mhr.is_err() && mhr.as_ref().err().is_some_and(|e| e.code() == DXGI_ERROR_MORE_DATA) {
            return true;
        }
        if move_bytes > 0 {
            return true;
        }

        if self.dirty_buf.is_empty() {
            self.dirty_buf.resize(16, RECT::default());
        }
        let mut dirty_bytes = 0u32;
        let mut dhr = unsafe {
            dup.GetFrameDirtyRects(
                (self.dirty_buf.len() * std::mem::size_of::<RECT>()) as u32,
                self.dirty_buf.as_mut_ptr(),
                &mut dirty_bytes,
            )
        };
        if dhr.as_ref().err().is_some_and(|e| e.code() == DXGI_ERROR_MORE_DATA) {
            let needed = (dirty_bytes as usize).div_ceil(std::mem::size_of::<RECT>()).max(16);
            self.dirty_buf.resize(needed, RECT::default());
            dhr = unsafe {
                dup.GetFrameDirtyRects(
                    (self.dirty_buf.len() * std::mem::size_of::<RECT>()) as u32,
                    self.dirty_buf.as_mut_ptr(),
                    &mut dirty_bytes,
                )
            };
        }
        if dhr.is_err() {
            return true;
        }
        let n = dirty_bytes as usize / std::mem::size_of::<RECT>();
        if n == 0 {
            return true;
        }
        self.dirty_buf[..n].iter().any(|r| rects_intersect(*r, local_cap))
    }

}

impl View {
    /// True when the crop `src` of the surface differs from the one used last. The shell
    /// also reports the dock's own presents as changes, although the dock is excluded from
    /// the picture: without this check every redraw would cause the next one, forever.
    /// When in doubt (no readback) the answer is true.
    fn is_new(&mut self, gpu: &Gpu, tex: &ID3D11Texture2D, src: &D3D11_BOX) -> bool {
        let size = (src.right - src.left, src.bottom - src.top);
        if self.probe.as_ref().is_none_or(|p| p.0 != size) {
            self.probe = readable_texture(gpu, size.0, size.1).map(|t| (size, t));
            self.seen = None;
        }
        let Some((_, probe)) = self.probe.as_ref() else { return true };
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        let hash = unsafe {
            gpu.ctx.CopySubresourceRegion(probe, 0, 0, 0, 0, tex, 0, Some(src));
            if gpu.ctx.Map(probe, 0, D3D11_MAP_READ, 0, Some(&mut map)).is_err() {
                return true;
            }
            let mut hash = FINGERPRINT_SEED;
            // Sample every 4th row: enough to detect content changes and Dock's own absence
            // while cutting CPU readback hashing work by 4x.
            for y in (0..size.1).step_by(4) {
                let row = std::slice::from_raw_parts((map.pData as *const u8).add((y * map.RowPitch) as usize), size.0 as usize * 4);
                hash = fingerprint(hash, row);
            }
            gpu.ctx.Unmap(probe, 0);
            hash
        };
        let new = self.seen != Some(hash);
        self.seen = Some(hash);
        new
    }

    /// Copies the part of the duplicated surface under `capture_rect` into the backdrop,
    /// upright, and rebuilds its mips.
    fn copy_from(&mut self, gpu: &Gpu, tex: &ID3D11Texture2D, monitor: RECT, turn: Turn) -> bool {
        let Some((dx, dy, upright)) = crop_box(monitor, self.want, self.backdrop.w, self.backdrop.h) else { return false };
        let (mw, mh) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
        let local = RECT { left: upright.left as i32, top: upright.top as i32, right: upright.right as i32, bottom: upright.bottom as i32 };
        let on = turn.to_surface(local, mw, mh);
        let side = D3D11_BOX { left: on.left as u32, top: on.top as u32, front: 0, right: on.right as u32, bottom: on.bottom as u32, back: 1 };
        if !self.is_new(gpu, tex, &side) {
            return false;
        }
        if turn == Turn::None {
            unsafe { gpu.ctx.CopySubresourceRegion(&self.backdrop.tex, 0, dx, dy, 0, tex, 0, Some(&upright)) };
        } else {
            let (w, h) = (upright.right - upright.left, upright.bottom - upright.top);
            if self.rotator.as_ref().is_none_or(|r| r.size != (w, h)) {
                self.rotator = Rotator::new(gpu, turn, w, h);
            }
            let Some(rot) = self.rotator.as_ref() else { return false };
            unsafe { gpu.ctx.CopySubresourceRegion(&rot.side_tex, 0, 0, 0, 0, tex, 0, Some(&side)) };
            if !rot.turn(gpu, turn) {
                return false;
            }
            unsafe { gpu.ctx.CopySubresourceRegion(&self.backdrop.tex, 0, dx, dy, 0, &rot.up_tex, 0, None) };
        }
        if self.backdrop.w >= 32 && self.backdrop.h >= 32 {
            unsafe { gpu.ctx.GenerateMips(&self.backdrop.srv) };
        }
        true
    }

}

pub struct LiveCapture {
    source: Rc<RefCell<Source>>,
    view: Rc<RefCell<View>>,
    pub monitor: RECT,
    /// The view's picture (the same GPU texture the shared duplication copies into).
    pub backdrop: Backdrop,
    /// False until the first frame has been copied: before that the backdrop is empty.
    pub filled: bool,
}

fn size_of_rect(r: RECT) -> (u32, u32) {
    ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32)
}

impl LiveCapture {
    /// Starts a live picture of `capture_rect` on `monitor`. Returns `None` on CPU (WARP) or
    /// when desktop duplication is unavailable.
    pub fn new(gpu: &Gpu, monitor: RECT, capture_rect: RECT, ox: i32, oy: i32) -> Option<Self> {
        if gpu.warp {
            return None;
        }
        let source = Source::shared(gpu, monitor)?;
        let (w, h) = size_of_rect(capture_rect);
        let backdrop = Backdrop::new_empty(&gpu.d3d, w, h, ox, oy).ok()?;
        let view = Rc::new(RefCell::new(View {
            want: capture_rect,
            backdrop: backdrop.clone(),
            needs_copy: true,
            filled: false,
            fresh: false,
            rotator: None,
            probe: None,
            seen: None,
        }));
        source.borrow_mut().views.push(Rc::downgrade(&view));
        Some(LiveCapture { source, view, monitor, backdrop, filled: false })
    }

    /// Brings the picture of `capture_rect` up to date. `Updated` when it changed since the
    /// last call, even if another user of the same monitor acquired the frame.
    pub fn poll(&mut self, gpu: &Gpu, capture_rect: RECT, on_battery: bool) -> Poll {
        {
            let mut view = self.view.borrow_mut();
            let change = retarget(view.want, capture_rect);
            if change == Retarget::Resized {
                let (w, h) = size_of_rect(capture_rect);
                let (ox, oy) = view.backdrop.origin;
                let Ok(backdrop) = Backdrop::new_empty(&gpu.d3d, w, h, ox, oy) else { return Poll::Lost };
                view.backdrop = backdrop.clone();
                view.filled = false;
                self.backdrop = backdrop;
                self.filled = false;
            }
            if change != Retarget::Same {
                view.want = capture_rect;
                view.needs_copy = true;
                view.fresh = false;
                view.seen = None;
            }
        }
        let mut source = self.source.borrow_mut();
        source.pump(gpu, on_battery);
        if source.dup.is_none() {
            return Poll::Lost;
        }
        let mut view = self.view.borrow_mut();
        self.filled = view.filled;
        if std::mem::take(&mut view.fresh) { Poll::Updated } else { Poll::Unchanged }
    }
}

pub fn set_exclude_capture(hwnd: HWND, exclude: bool) {
    unsafe {
        let _ = SetWindowDisplayAffinity(hwnd, if exclude { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE });
    }
}

fn to_local(r: RECT, monitor: RECT) -> RECT {
    RECT {
        left: r.left - monitor.left,
        top: r.top - monitor.top,
        right: r.right - monitor.left,
        bottom: r.bottom - monitor.top,
    }
}

pub fn rects_intersect(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

/// Computes destination `(x, y)` inside the backdrop texture and clamped monitor-local
/// `D3D11_BOX` for `capture_rect`.
pub fn crop_box(monitor: RECT, capture_rect: RECT, dst_w: u32, dst_h: u32) -> Option<(u32, u32, D3D11_BOX)> {
    let left = capture_rect.left.max(monitor.left);
    let top = capture_rect.top.max(monitor.top);
    let right = capture_rect.right.min(monitor.right);
    let bottom = capture_rect.bottom.min(monitor.bottom);
    if right <= left || bottom <= top {
        return None;
    }
    let dx = (left - capture_rect.left).max(0) as u32;
    let dy = (top - capture_rect.top).max(0) as u32;
    let w = ((right - left) as u32).min(dst_w.saturating_sub(dx));
    let h = ((bottom - top) as u32).min(dst_h.saturating_sub(dy));
    if w == 0 || h == 0 {
        return None;
    }
    let sl = (left - monitor.left) as u32;
    let st = (top - monitor.top) as u32;
    Some((dx, dy, D3D11_BOX { left: sl, top: st, front: 0, right: sl + w, bottom: st + h, back: 1 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_intersection_and_crop_clamping() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let cap = RECT { left: -48, top: 968, right: 1968, bottom: 1128 };
        let (dx, dy, b) = crop_box(mon, cap, 2016, 160).unwrap();
        assert_eq!((dx, dy), (48, 0));
        assert_eq!((b.left, b.top, b.right, b.bottom), (0, 968, 1920, 1080));

        let local = to_local(cap, mon);
        assert!(!rects_intersect(RECT { left: 0, top: 0, right: 500, bottom: 500 }, local));
        assert!(rects_intersect(RECT { left: 100, top: 900, right: 200, bottom: 970 }, local));
    }

    #[test]
    fn rotated_screens_map_between_desktop_and_surface() {
        // A portrait desktop of 1080x2560 shown by a 2560x1080 panel.
        let (w, h) = (1080, 2560);
        let strip = RECT { left: 0, top: 0, right: 1080, bottom: 112 };
        for turn in [Turn::None, Turn::Quarter, Turn::Half, Turn::ThreeQuarter] {
            let s = turn.to_surface(strip, w, h);
            let sideways = matches!(turn, Turn::Quarter | Turn::ThreeQuarter);
            let (sw, sh) = (s.right - s.left, s.bottom - s.top);
            assert_eq!((sw, sh), if sideways { (112, 1080) } else { (1080, 112) }, "{turn:?}");
            let (pw, ph) = if sideways { (h, w) } else { (w, h) };
            assert!(s.left >= 0 && s.top >= 0 && s.right <= pw && s.bottom <= ph, "{turn:?}");
            // Drawing the surface crop with `upright` fills exactly the desktop-sized image.
            let [a, b, c, d, e, f] = turn.upright(1080.0, 112.0);
            let map = |x: f32, y: f32| (x * a + y * c + e, x * b + y * d + f);
            let corners = [map(0.0, 0.0), map(sw as f32, 0.0), map(0.0, sh as f32), map(sw as f32, sh as f32)];
            let xs = corners.map(|p| p.0);
            let ys = corners.map(|p| p.1);
            let span = |v: [f32; 4]| (v.into_iter().fold(f32::MAX, f32::min), v.into_iter().fold(f32::MIN, f32::max));
            assert_eq!((span(xs), span(ys)), ((0.0, 1080.0), (0.0, 112.0)), "{turn:?}");
        }
    }

    #[test]
    fn quarter_turn_follows_the_dxgi_mapping() {
        // DXGI: a surface point (x, y) of a 90 degree output is at (width - y, x) on the desktop.
        let s = Turn::Quarter.to_surface(RECT { left: 10, top: 20, right: 30, bottom: 50 }, 1080, 2560);
        assert_eq!((s.left, s.top, s.right, s.bottom), (20, 1050, 50, 1070));
    }

    #[test]
    fn a_popup_that_moves_or_grows_gets_a_new_picture() {
        let r = RECT { left: 10, top: 20, right: 110, bottom: 70 };
        assert_eq!(retarget(r, r), Retarget::Same);
        assert_eq!(retarget(r, RECT { left: 30, top: 20, right: 130, bottom: 70 }), Retarget::Moved);
        assert_eq!(retarget(r, RECT { left: 10, top: 20, right: 110, bottom: 95 }), Retarget::Resized);
    }

    #[test]
    fn fingerprint_notices_any_single_byte() {
        let base = [7u8; 43];
        let same = fingerprint(FINGERPRINT_SEED, &base);
        assert_eq!(same, fingerprint(FINGERPRINT_SEED, &base));
        for i in 0..base.len() {
            let mut other = base;
            other[i] ^= 1;
            assert_ne!(fingerprint(FINGERPRINT_SEED, &other), same, "byte {i}");
        }
    }

    #[test]
    fn backoff_progresses_and_resets() {
        let t0 = Instant::now();
        let mut b = LiveBackoff::default();
        assert!(b.ready(t0));
        b.record_failure(t0);
        assert!(!b.ready(t0 + Duration::from_millis(500)));
        assert!(b.ready(t0 + Duration::from_secs(1)));
        for _ in 0..8 {
            b.record_failure(t0);
        }
        assert!(!b.ready(t0 + Duration::from_secs(29)));
        assert!(b.ready(t0 + Duration::from_secs(30)));
        b.reset();
        assert!(b.ready(t0));
    }
}
