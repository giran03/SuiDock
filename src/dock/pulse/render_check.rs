//! On-demand checks that need a real GPU device, so they are ignored by default:
//!
//! ```text
//! cargo test render_check -- --ignored --nocapture
//! ```
//!
//! The glass comes from the real shader, so "inside the glass" means what is on screen.
//! Set `SUIDOCK_FRAMES` to a folder to also get each frame as raw BGRA.

use std::time::Instant;

use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGISurface;

use super::{draw, Frame, Where};
use crate::config::{Edge, Shape};
use crate::dock::shape;
use crate::pulse_config::{Blend, Builtin, Direction, PulseLook, PulseStyle};
use crate::render::{glass, Canvas, Gpu, Rect};
use crate::theme::C;

/// An offscreen target the glass shader and Direct2D can both draw on.
pub(crate) struct Target {
    w: u32,
    h: u32,
    tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    read: ID3D11Texture2D,
    bitmap: ID2D1Bitmap1,
    scale: f32,
}

impl Target {
    pub fn new(gpu: &Gpu, w: u32, h: u32, scale: f32) -> Target {
        unsafe {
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
            let mut tex = None;
            gpu.d3d.CreateTexture2D(&desc, None, Some(&mut tex)).unwrap();
            let tex = tex.unwrap();
            let mut rtv = None;
            gpu.d3d.CreateRenderTargetView(&tex, None, Some(&mut rtv)).unwrap();
            let staging = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc };
            let mut read = None;
            gpu.d3d.CreateTexture2D(&staging, None, Some(&mut read)).unwrap();
            let surface: IDXGISurface = tex.cast().unwrap();
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let bitmap = gpu.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props)).unwrap();
            Target { w, h, tex, rtv: rtv.unwrap(), read: read.unwrap(), bitmap, scale }
        }
    }

    /// Clears, shades the glass of `params` if given, then runs `paint`.
    pub fn paint(&self, gpu: &Gpu, params: Option<&glass::Params>, paint: &dyn Fn(&Canvas)) {
        unsafe {
            gpu.ctx.ClearRenderTargetView(&self.rtv, &[0.0; 4]);
            if let Some(p) = params {
                gpu.glass.draw(&gpu.ctx, &self.rtv, self.w, self.h, p, &gpu.blank, None);
            }
            gpu.d2d.SetTarget(&self.bitmap);
            gpu.d2d.SetDpi(96.0 * self.scale, 96.0 * self.scale);
            gpu.d2d.BeginDraw();
            paint(&Canvas::new(gpu, self.scale));
            gpu.d2d.EndDraw(None, None).unwrap();
            gpu.d2d.SetTarget(None);
        }
    }

    /// The premultiplied BGRA pixels. Waits for the GPU to finish.
    pub fn pixels(&self, gpu: &Gpu) -> Vec<u8> {
        unsafe {
            gpu.ctx.CopyResource(&self.read, &self.tex);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.ctx.Map(&self.read, 0, D3D11_MAP_READ, 0, Some(&mut map)).unwrap();
            let mut out = Vec::with_capacity((self.w * self.h * 4) as usize);
            for y in 0..self.h {
                let row = (map.pData as *const u8).add((y * map.RowPitch) as usize);
                out.extend_from_slice(std::slice::from_raw_parts(row, (self.w * 4) as usize));
            }
            gpu.ctx.Unmap(&self.read, 0);
            out
        }
    }
}

/// One capsule in a small window, and the glass for it.
pub(super) fn scene(shaped: Shape, edge: Edge, scale: f32) -> (Where, glass::Params, u32, u32) {
    let (width, height) = (180.0f32, if shaped == Shape::Floating { 50.0 } else { 44.0 });
    let y = if edge == Edge::Top && shaped != Shape::Floating { 0.0 } else { 6.0 };
    let rect = Rect::new(30.3, y, 119.6, 38.0);
    let radius = rect.h * 0.42;
    let px = shape::pixel_rect(shape::glass_rect(rect, radius, shaped, edge, width), scale);
    let mut p = glass::Params { shadow: 0.0, solid: 1.0, rim: 0.0, tint: [0.10, 0.12, 0.17, 1.0], ..Default::default() };
    p.push_shape(px.x, px.y, px.w, px.h, radius * scale, 1.0);
    if shaped == Shape::Docked {
        p.flare_last(shape::FLARE * scale, edge == Edge::Top);
    }
    let at = Where { rect, shape: shaped, edge, window: (width, height), scale };
    (at, p, (width * scale).round() as u32, (height * scale).round() as u32)
}

/// The looks checked: every preset, every style in every direction, and the extremes.
fn looks() -> Vec<(String, PulseLook)> {
    let mut out: Vec<(String, PulseLook)> = Builtin::ALL.iter().map(|b| (b.name().to_string(), b.look())).collect();
    for style in PulseStyle::ALL {
        for direction in Direction::ALL {
            out.push((format!("{style:?}_{direction:?}"), PulseLook { style: *style, direction: *direction, blend: Blend::Gradient, color: crate::pulse_config::ColorSource::Custom, ..Default::default() }));
        }
    }
    let widest = PulseLook { glow_width: 14.0, softness: 1.0, line_width: 4.0, rim_width: 4.0, wash: 0.6, trace: 0.6, tip: 20.0, intensity: 1.5, ..Default::default() };
    out.push(("widest".into(), widest.clone()));
    out.push(("widest_underglow".into(), PulseLook { style: PulseStyle::Underglow, ..widest }));
    out
}

fn frames(strength: f32) -> [(&'static str, Frame); 3] {
    let colors = [C::rgb(0x1a6ad3), C::rgb(0xd946ef)];
    let plain = Frame { arms: [strength; 2], line: None, bands: None, colors, clock: 0.0, flash: 0.0 };
    let split = Frame { arms: [strength, strength * 0.4], line: Some(1.0 - strength * 0.5), ..plain };
    let spectrum = Frame { bands: Some(std::array::from_fn(|i| if i % 2 == 0 { strength } else { strength * 0.35 })), ..plain };
    [("plain", plain), ("split", split), ("spectrum", spectrum)]
}

#[test]
#[ignore]
fn nothing_is_lit_outside_the_glass() {
    let gpu = Gpu::new(false).unwrap();
    let save = std::env::var_os("SUIDOCK_FRAMES").map(std::path::PathBuf::from);
    let (mut checked, mut worst) = (0u32, Vec::new());
    for shaped in [Shape::Docked, Shape::Floating, Shape::Flat] {
        for edge in [Edge::Bottom, Edge::Top] {
            for scale in [1.0f32, 1.5] {
                let (at, params, w, h) = scene(shaped, edge, scale);
                let target = Target::new(&gpu, w, h, scale);
                target.paint(&gpu, Some(&params), &|_| {});
                let under = target.pixels(&gpu);
                for (name, look) in looks() {
                    for strength in [0.2f32, 0.6, 1.0] {
                        for (kind, frame) in frames(strength) {
                            target.paint(&gpu, None, &|cv| draw(cv, &at, &look, &frame, 1.0));
                            let lit = target.pixels(&gpu);
                            let spilled: Vec<u32> = (0..w * h).filter(|i| lit[(i * 4 + 3) as usize] > 24 && under[(i * 4 + 3) as usize] == 0).collect();
                            // The tip of a docked shoulder covers less of its pixel than the
                            // shader shades, which Direct2D's coverage may still light.
                            let tips = spilled.iter().filter(|i| shaped == Shape::Docked && (*i / w == 0 || *i / w == h - 1)).count().min(2);
                            let outside = spilled.len() - tips;
                            checked += 1;
                            if outside > 0 {
                                worst.push(format!("{name} {kind} {shaped:?} {edge:?} x{scale} at {strength}: {outside} px"));
                            }
                            if let Some(dir) = &save {
                                if scale == 1.0 && shaped == Shape::Docked && edge == Edge::Bottom {
                                    target.paint(&gpu, Some(&params), &|cv| draw(cv, &at, &look, &frame, 1.0));
                                    let file = format!("{name}_{kind}_{}_{w}x{h}.bgra", (strength * 10.0) as u32);
                                    std::fs::write(dir.join(file), target.pixels(&gpu)).unwrap();
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    println!("{checked} frames checked, {} with light outside the glass", worst.len());
    assert!(worst.is_empty(), "{:#?}", &worst[..worst.len().min(20)]);
}

/// Draw time of each preset over a fixed run of strengths, three capsules a frame.
#[test]
#[ignore]
fn draw_times() {
    let gpu = Gpu::new(false).unwrap();
    let (at, _, w, h) = scene(Shape::Docked, Edge::Bottom, 1.0);
    let target = Target::new(&gpu, w, h, 1.0);
    let mut all: Vec<(String, PulseLook)> = Builtin::ALL.iter().map(|b| (b.name().to_string(), b.look())).collect();
    all.extend(looks().into_iter().filter(|l| l.0.starts_with("widest")));
    for (name, look) in all {
        let mut best = f64::MAX;
        for _ in 0..5 {
            let started = Instant::now();
            for i in 0..120 {
                let strength = 0.1 + 0.9 * ((i % 24) as f32 / 23.0);
                let frame = frames(strength)[0].1;
                target.paint(&gpu, None, &|cv| {
                    for _ in 0..3 {
                        draw(cv, &at, &look, &frame, 1.0);
                    }
                });
            }
            // Reading back waits for the GPU, so its work is timed too.
            target.pixels(&gpu);
            best = best.min(started.elapsed().as_secs_f64() * 1000.0 / 120.0);
        }
        println!("{name:18} {best:.3} ms a frame");
    }
}
