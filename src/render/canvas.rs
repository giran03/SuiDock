//! Drawing API for widgets. Coordinates are DIPs; the D2D context applies the DPI.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_numerics::{Matrix3x2, Vector2};

use super::image::Pixels;
use super::text::{Align, Font};
use super::Gpu;
use crate::theme::C;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, p: Pt) -> bool {
        p.x >= self.x && p.x < self.x + self.w && p.y >= self.y && p.y < self.y + self.h
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        Rect { x: self.x + dx, y: self.y + dy, w: (self.w - 2.0 * dx).max(0.0), h: (self.h - 2.0 * dy).max(0.0) }
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    /// Splits off `w` from the left.
    #[allow(dead_code)]
    pub fn take_left(&self, w: f32) -> (Rect, Rect) {
        let w = w.min(self.w);
        (Rect { w, ..*self }, Rect { x: self.x + w, w: self.w - w, ..*self })
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

/// What a path is painted with.
pub enum Ink {
    Solid(C),
    /// From `Canvas::gradient`; it only works on the canvas that made it.
    Gradient(ID2D1LinearGradientBrush),
}

fn col(c: C) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a: c.a }
}

/// Scale, then rotation, about `at` (row vectors, as Direct2D uses them).
fn about(at: Pt, degrees: f32, sx: f32, sy: f32) -> Matrix3x2 {
    let (s, c) = degrees.to_radians().sin_cos();
    let (m11, m12, m21, m22) = (sx * c, sx * s, -sy * s, sy * c);
    Matrix3x2 { M11: m11, M12: m12, M21: m21, M22: m22, M31: at.x - at.x * m11 - at.y * m21, M32: at.y - at.x * m12 - at.y * m22 }
}

/// `a` applied first, then `b`.
fn concat(a: Matrix3x2, b: Matrix3x2) -> Matrix3x2 {
    Matrix3x2 {
        M11: a.M11 * b.M11 + a.M12 * b.M21,
        M12: a.M11 * b.M12 + a.M12 * b.M22,
        M21: a.M21 * b.M11 + a.M22 * b.M21,
        M22: a.M21 * b.M12 + a.M22 * b.M22,
        M31: a.M31 * b.M11 + a.M32 * b.M21 + b.M31,
        M32: a.M31 * b.M12 + a.M32 * b.M22 + b.M32,
    }
}

thread_local! {
    /// Device bitmaps by key (app icons, cover art). Cleared on device loss.
    static BITMAPS: RefCell<HashMap<String, (ID2D1Bitmap1, u64)>> = RefCell::new(HashMap::new());
    /// Single-slot reusable device bitmaps for animated icons, keyed by image name.
    static DYNAMIC_BITMAPS: RefCell<HashMap<String, (ID2D1Bitmap1, u64, u32, u32)>> = RefCell::new(HashMap::new());
    static USE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
const BITMAP_CAP: usize = 192;
const DYNAMIC_BITMAP_CAP: usize = 8;
/// Two-colour gradient ramps by their colours. Building one costs far more than the brush
/// that uses it. They live in the `Gpu`, so they go with their device, and the cache is
/// emptied when full.
pub type Ramps = RefCell<HashMap<[u32; 2], ID2D1GradientStopCollection>>;
const RAMP_CAP: usize = 96;
/// Multi-stop gradient stop collections keyed by quantized `(position_u16, rgba_u32)`.
pub type MultiRamps = RefCell<HashMap<Vec<(u16, u32)>, ID2D1GradientStopCollection>>;
const MULTI_RAMP_CAP: usize = 64;
/// Material Symbols `wght` axis value used for every icon.
const ICON_WEIGHT: u32 = 200;

pub fn clear_bitmaps() {
    BITMAPS.with(|b| b.borrow_mut().clear());
    DYNAMIC_BITMAPS.with(|b| b.borrow_mut().clear());
}

#[derive(Clone, Copy, Debug)]
pub struct TextShadow {
    pub color: C,
    pub offset_x: f32,
    pub offset_y: f32,
    pub softness: f32,
    pub icons: bool,
    /// Drawn all around the text, and as strong behind faint text as behind strong.
    pub edge: bool,
}

impl TextShadow {
    /// Opacity behind text of opacity `a`. An edge does not fade with quiet text, only with
    /// text that is itself fading out.
    fn strength(&self, a: f32) -> f32 {
        if self.edge { (a * 2.5).min(1.0) } else { a }
    }

    /// Where the soft copies go, around the shadow itself.
    fn spread(&self) -> &'static [(f32, f32)] {
        if self.edge { &[(-1.0, 1.0), (1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)] } else { &[(-1.0, 1.0), (1.0, 1.0)] }
    }

    pub fn from_config(cfg: &crate::config::TextShadowCfg) -> Option<Self> {
        if !cfg.enabled || cfg.opacity <= 0.0 {
            return None;
        }
        let c = crate::theme::parse_hex(&cfg.color).unwrap_or(C::rgb(0x000000));
        Some(TextShadow {
            color: c.a(cfg.opacity),
            offset_x: cfg.offset_x,
            offset_y: cfg.offset_y,
            softness: cfg.softness,
            icons: cfg.icons,
            edge: false,
        })
    }
}

pub struct Canvas<'a> {
    pub gpu: &'a Gpu,
    #[allow(dead_code)]
    pub scale: f32,
    brush: Option<&'a ID2D1SolidColorBrush>,
    opacity: Vec<f32>,
    clips: RefCell<Vec<Rect>>,
    text_shadow: Option<TextShadow>,
}

impl<'a> Canvas<'a> {
    pub fn new(gpu: &'a Gpu, scale: f32) -> Canvas<'a> {
        let brush = gpu
            .solid_brush
            .get_or_init(|| unsafe { gpu.d2d.CreateSolidColorBrush(&col(C::rgb(0xffffff)), None).ok() })
            .as_ref();
        Canvas { gpu, scale, brush, opacity: vec![1.0], clips: RefCell::new(Vec::new()), text_shadow: None }
    }

    pub fn set_text_shadow(&mut self, shadow: Option<TextShadow>) {
        self.text_shadow = shadow;
    }

    fn dc(&self) -> &ID2D1DeviceContext {
        &self.gpu.d2d
    }

    fn paint(&self, c: C) -> Option<&ID2D1SolidColorBrush> {
        let a = *self.opacity.last().unwrap_or(&1.0);
        let b = self.brush?;
        unsafe { b.SetColor(&col(c.a(a))) };
        Some(b)
    }

    /// Multiplies the alpha of everything drawn until `pop_opacity`.
    pub fn push_opacity(&mut self, a: f32) {
        let top = *self.opacity.last().unwrap_or(&1.0);
        self.opacity.push(top * a.clamp(0.0, 1.0));
    }
    pub fn pop_opacity(&mut self) {
        if self.opacity.len() > 1 {
            self.opacity.pop();
        }
    }

    /// Rotates (degrees) and scales, about `at`, everything drawn until `pop_transform`.
    /// Returns the transform to hand back to it.
    pub fn push_transform(&self, at: Pt, degrees: f32, sx: f32, sy: f32) -> Matrix3x2 {
        let mut old = Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 };
        unsafe {
            self.dc().GetTransform(&mut old);
            self.dc().SetTransform(&concat(about(at, degrees, sx, sy), old));
        }
        old
    }
    /// Moves everything drawn until `pop_transform` by `(dx, dy)`.
    pub fn push_offset(&self, dx: f32, dy: f32) -> Matrix3x2 {
        let mut old = Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 };
        unsafe {
            self.dc().GetTransform(&mut old);
            self.dc().SetTransform(&concat(Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: dx, M32: dy }, old));
        }
        old
    }
    pub fn pop_transform(&self, old: Matrix3x2) {
        unsafe { self.dc().SetTransform(&old) }
    }

    /// Fills the rounded rectangle `r` with a soft round glow of `c` centred on `at`,
    /// fading to nothing at `reach`.
    pub fn glow(&self, r: Rect, radius: f32, at: Pt, reach: f32, c: C) {
        let a = *self.opacity.last().unwrap_or(&1.0);
        let stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: col(c.a(a)) },
            D2D1_GRADIENT_STOP { position: 1.0, color: col(C { a: 0.0, ..c }) },
        ];
        unsafe {
            let Ok(stops) = self.dc().CreateGradientStopCollection(
                &stops,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_BUFFER_PRECISION_8BPC_UNORM,
                D2D1_EXTEND_MODE_CLAMP,
                D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
            ) else {
                return;
            };
            let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center: Vector2 { X: at.x, Y: at.y },
                gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
                radiusX: reach,
                radiusY: reach,
            };
            let Ok(brush) = self.dc().CreateRadialGradientBrush(&props, None, &stops) else { return };
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            self.dc().FillRoundedRectangle(&rr, &brush);
        }
    }

    pub fn clip(&self, r: Rect) {
        self.clips.borrow_mut().push(r);
        unsafe { self.dc().PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) }
    }
    pub fn unclip(&self) {
        self.clips.borrow_mut().pop();
        unsafe { self.dc().PopAxisAlignedClip() }
    }
    pub fn current_clip(&self) -> Option<Rect> {
        self.clips.borrow().last().copied()
    }

    pub fn fill_rect(&self, r: Rect, c: C) {
        if let Some(b) = self.paint(c) {
            unsafe { self.dc().FillRectangle(&r.d2d(), b) }
        }
    }

    pub fn fill_rrect(&self, r: Rect, radius: f32, c: C) {
        if let Some(b) = self.paint(c) {
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            unsafe { self.dc().FillRoundedRectangle(&rr, b) }
        }
    }

    pub fn fill_rrect_ink(&self, r: Rect, radius: f32, ink: &Ink, alpha: f32) {
        if let Some(brush) = self.brush_for(ink, alpha) {
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            unsafe { self.dc().FillRoundedRectangle(&rr, &brush) }
        }
    }

    pub fn stroke_rrect(&self, r: Rect, radius: f32, c: C, width: f32) {
        if let Some(b) = self.paint(c) {
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            unsafe { self.dc().DrawRoundedRectangle(&rr, b, width, None) }
        }
    }

    /// A path through `points`, filled or left open.
    fn path(&self, points: &[Pt], filled: bool) -> Option<ID2D1PathGeometry1> {
        let (first, rest) = points.split_first()?;
        let rest: Vec<Vector2> = rest.iter().map(|p| Vector2 { X: p.x, Y: p.y }).collect();
        unsafe {
            let geo = self.gpu.d2d_factory.CreatePathGeometry().ok()?;
            let sink = geo.Open().ok()?;
            let begin = if filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW };
            sink.BeginFigure(Vector2 { X: first.x, Y: first.y }, begin);
            sink.AddLines(&rest);
            sink.EndFigure(if filled { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
            sink.Close().ok()?;
            Some(geo)
        }
    }

    /// The SuiDock app icon (Sui resting on the dock), drawn as shapes so it is sharp at any
    /// size. Same geometry as assets/suidock.ico; needs 32 px or more for the eyes to read.
    pub fn app_mark(&self, r: Rect) {
        const TILE: C = C::rgb(0x0e0f12);
        const SUI: C = C::rgb(0xf2f2f4);
        const DOCK: C = C::rgb(0x3ba7ff);
        // The artwork's 256 grid, scaled to 74 % inside the tile.
        let unit = r.w / 256.0;
        let at = |x: f32, y: f32| Pt { x: r.x + (33.28 + x * 0.74) * unit, y: r.y + (31.28 + y * 0.74) * unit };
        let len = |v: f32| v * 0.74 * unit;
        self.fill_rrect(r, 56.0 * unit, TILE);
        let drop: Vec<Pt> = sui_outline().iter().map(|&(x, y)| at(x, y)).collect();
        if let (Some(geo), Some(brush)) = (self.path(&drop, true), self.paint(SUI)) {
            unsafe { self.dc().FillGeometry(&geo, brush, None) }
        }
        for eye in [109.0, 147.0] {
            let c = at(eye, 122.0);
            self.fill_circle(c.x, c.y, len(10.0), TILE);
        }
        let o = at(24.0, 188.0);
        self.fill_rrect(Rect::new(o.x, o.y, len(208.0), len(48.0)), len(24.0), DOCK);
    }

    /// A brush shading from colour `a` at `from` to colour `b` at `to`, held beyond both.
    pub fn gradient(&self, from: Pt, to: Pt, a: C, b: C) -> Option<Ink> {
        let stops = self.ramp(a, b)?;
        unsafe {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { X: from.x, Y: from.y },
                endPoint: Vector2 { X: to.x, Y: to.y },
            };
            self.dc().CreateLinearGradientBrush(&props, None, &stops).ok().map(Ink::Gradient)
        }
    }

    /// Multi-stop linear gradient brush from `from` to `to`.
    pub fn gradient_stops(&self, from: Pt, to: Pt, stops: &[(f32, C)]) -> Option<Ink> {
        if stops.len() < 2 {
            return None;
        }
        let pack = |c: C| u32::from_be_bytes([c.r, c.g, c.b, c.a].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
        let key: Vec<(u16, u32)> = stops
            .iter()
            .map(|&(pos, c)| ((pos.clamp(0.0, 1.0) * 65535.0).round() as u16, pack(c)))
            .collect();
        let cached = self.gpu.multi_ramps.borrow().get(&key).cloned();
        let collection = match cached {
            Some(found) => found,
            None => {
                let d2d_stops: Vec<D2D1_GRADIENT_STOP> = stops
                    .iter()
                    .map(|&(position, c)| D2D1_GRADIENT_STOP { position, color: col(c) })
                    .collect();
                let made = unsafe {
                    self.dc()
                        .CreateGradientStopCollection(
                            &d2d_stops,
                            D2D1_COLOR_SPACE_SRGB,
                            D2D1_COLOR_SPACE_SRGB,
                            D2D1_BUFFER_PRECISION_8BPC_UNORM,
                            D2D1_EXTEND_MODE_CLAMP,
                            D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
                        )
                        .ok()?
                        .cast::<ID2D1GradientStopCollection>()
                        .ok()?
                };
                let mut multi = self.gpu.multi_ramps.borrow_mut();
                if multi.len() >= MULTI_RAMP_CAP {
                    multi.clear();
                }
                multi.insert(key, made.clone());
                made
            }
        };
        unsafe {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { X: from.x, Y: from.y },
                endPoint: Vector2 { X: to.x, Y: to.y },
            };
            self.dc().CreateLinearGradientBrush(&props, None, &collection).ok().map(Ink::Gradient)
        }
    }

    /// The stops from `a` to `b`, from the cache or made now.
    fn ramp(&self, a: C, b: C) -> Option<ID2D1GradientStopCollection> {
        // Colours a step of 1/255 apart look alike.
        let pack = |c: C| u32::from_be_bytes([c.r, c.g, c.b, c.a].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
        let key = [pack(a), pack(b)];
        if let Some(found) = self.gpu.ramps.borrow().get(&key) {
            return Some(found.clone());
        }
        let stops = [D2D1_GRADIENT_STOP { position: 0.0, color: col(a) }, D2D1_GRADIENT_STOP { position: 1.0, color: col(b) }];
        let made = unsafe {
            self.dc()
                .CreateGradientStopCollection(
                    &stops,
                    D2D1_COLOR_SPACE_SRGB,
                    D2D1_COLOR_SPACE_SRGB,
                    D2D1_BUFFER_PRECISION_8BPC_UNORM,
                    D2D1_EXTEND_MODE_CLAMP,
                    D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
                )
                .ok()?
                .cast::<ID2D1GradientStopCollection>()
                .ok()?
        };
        let mut ramps = self.gpu.ramps.borrow_mut();
        if ramps.len() >= RAMP_CAP {
            ramps.clear();
        }
        ramps.insert(key, made.clone());
        Some(made)
    }

    /// The brush for `ink` at `alpha`, under the current opacity.
    fn brush_for(&self, ink: &Ink, alpha: f32) -> Option<ID2D1Brush> {
        match ink {
            Ink::Solid(c) => self.paint(c.a(alpha))?.cast().ok(),
            Ink::Gradient(b) => {
                let opacity = alpha * self.opacity.last().copied().unwrap_or(1.0);
                unsafe { b.SetOpacity(opacity) };
                b.cast().ok()
            }
        }
    }

    /// The open line through `points`, with round joins. Its ends are flat, so lines that
    /// meet end to end do not overlap.
    pub fn stroke_path(&self, points: &[Pt], ink: &Ink, alpha: f32, width: f32) {
        if points.len() < 2 || alpha <= 0.0 {
            return;
        }
        let (Some(geo), Some(brush)) = (self.path(points, false), self.brush_for(ink, alpha)) else { return };
        let style = self.gpu.round_joins.get_or_init(|| {
            let props = D2D1_STROKE_STYLE_PROPERTIES { lineJoin: D2D1_LINE_JOIN_ROUND, ..Default::default() };
            unsafe { ID2D1Factory::CreateStrokeStyle(&self.gpu.d2d_factory, &props, None).ok() }
        });
        unsafe { self.dc().DrawGeometry(&geo, &brush, width, style.as_ref()) }
    }

    /// Fills the shape bounded by `points` and the line back to the first.
    pub fn fill_path(&self, points: &[Pt], ink: &Ink, alpha: f32) {
        if alpha <= 0.0 {
            return;
        }
        let (Some(geo), Some(brush)) = (self.path(points, true), self.brush_for(ink, alpha)) else { return };
        unsafe { self.dc().FillGeometry(&geo, &brush, None) }
    }

    /// Keeps what is drawn until `unclip_path` inside the shape bounded by `points`. False,
    /// with nothing to undo, when it could not be set up.
    pub fn clip_path(&self, points: &[Pt]) -> bool {
        let Some(geo) = self.path(points, true) else { return false };
        let Ok(mask) = geo.cast::<ID2D1Geometry>() else { return false };
        let layer = D2D1_LAYER_PARAMETERS1 {
            contentBounds: D2D_RECT_F { left: f32::MIN, top: f32::MIN, right: f32::MAX, bottom: f32::MAX },
            geometricMask: std::mem::ManuallyDrop::new(Some(mask)),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 },
            opacity: 1.0,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
        };
        unsafe {
            self.dc().PushLayer(&layer, None);
            // The call borrows the mask; the reference held here is released.
            drop(std::mem::ManuallyDrop::into_inner(layer.geometricMask));
        }
        true
    }
    pub fn unclip_path(&self) {
        unsafe { self.dc().PopLayer() }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, radius: f32, c: C) {
        self.fill_ellipse(cx, cy, radius, radius, c);
    }

    pub fn fill_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: C) {
        if let Some(b) = self.paint(c) {
            let e = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: rx, radiusY: ry };
            unsafe { self.dc().FillEllipse(&e, b) }
        }
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, radius: f32, c: C, width: f32) {
        self.stroke_ellipse(cx, cy, radius, radius, c, width);
    }

    pub fn stroke_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: C, width: f32) {
        if let Some(b) = self.paint(c) {
            let e = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: rx, radiusY: ry };
            unsafe { self.dc().DrawEllipse(&e, b, width, None) }
        }
    }

    pub fn line(&self, a: Pt, b: Pt, c: C, width: f32) {
        if let Some(br) = self.paint(c) {
            unsafe { self.dc().DrawLine(Vector2 { X: a.x, Y: a.y }, Vector2 { X: b.x, Y: b.y }, br, width, None) }
        }
    }

    /// Ring segment from `start` (0 = 12 o'clock) sweeping `frac` of a full turn, round caps.
    #[allow(clippy::too_many_arguments)]
    pub fn arc(&self, cx: f32, cy: f32, radius: f32, start: f32, frac: f32, c: C, width: f32) {
        let frac = frac.clamp(0.0, 1.0);
        if frac <= 0.0 {
            return;
        }
        if frac >= 0.999 {
            self.stroke_circle(cx, cy, radius, c, width);
            return;
        }
        let Some(br) = self.paint(c) else { return };
        let pt = |t: f32| {
            let a = (start + t) * std::f32::consts::TAU;
            Vector2 { X: cx + radius * a.sin(), Y: cy - radius * a.cos() }
        };
        unsafe {
            let Ok(geo) = self.gpu.d2d_factory.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(pt(0.0), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: pt(frac),
                size: D2D_SIZE_F { width: radius, height: radius },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if frac > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            let props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                ..Default::default()
            };
            let style = ID2D1Factory::CreateStrokeStyle(&self.gpu.d2d_factory, &props, None).ok();
            self.dc().DrawGeometry(&geo, br, width, style.as_ref());
        }
    }

    /// Single-line text, vertically centred in `r`, trimmed with an ellipsis.
    pub fn text(&self, s: &str, r: Rect, size: f32, weight: u32, c: C, align: Align) {
        self.text_font(s, r, Font::Text, size, weight, c, align);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text_font(&self, s: &str, r: Rect, font: Font, size: f32, weight: u32, c: C, align: Align) {
        let Some(fmt) = self.gpu.text.format(font, size, weight, align) else { return };
        let wide: Vec<u16> = s.encode_utf16().collect();
        if let Some(ts) = self.text_shadow.filter(|_| c.a > 0.05) {
            if ts.softness > 0.25 {
                let halo = ts.color.a(ts.strength(c.a) * 0.32);
                if let Some(sb) = self.paint(halo) {
                    for (dx, dy) in ts.spread().iter().map(|(x, y)| (x * ts.softness, y * ts.softness)) {
                        let sr = Rect::new(r.x + ts.offset_x + dx, r.y + ts.offset_y + dy, r.w, r.h);
                        unsafe {
                            self.dc().DrawText(&wide, &fmt, &sr.d2d(), sb, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                        }
                    }
                }
            }
            if let Some(sb) = self.paint(ts.color.a(ts.strength(c.a))) {
                let sr = Rect::new(r.x + ts.offset_x, r.y + ts.offset_y, r.w, r.h);
                unsafe {
                    self.dc().DrawText(&wide, &fmt, &sr.d2d(), sb, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
        }
        let Some(b) = self.paint(c) else { return };
        unsafe {
            self.dc().DrawText(&wide, &fmt, &r.d2d(), b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    /// Multi-line text, top-left aligned and word-wrapped inside `r`, clipped at its bottom.
    pub fn paragraph(&self, s: &str, r: Rect, size: f32, weight: u32, c: C) {
        let Some(layout) = self.layout(s, r, size, weight) else { return };
        let Some(b) = self.paint(c) else { return };
        unsafe {
            self.dc().PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
            self.dc().DrawTextLayout(Vector2 { X: r.x, Y: r.y }, &layout, b, D2D1_DRAW_TEXT_OPTIONS_NONE);
            self.dc().PopAxisAlignedClip();
        }
    }

    /// Top of the caret before UTF-16 offset `pos` in `paragraph(s, r, ..)`, and line height.
    pub fn caret(&self, s: &str, pos: usize, r: Rect, size: f32, weight: u32) -> (Pt, f32) {
        let Some(layout) = self.layout(s, r, size, weight) else { return (Pt { x: r.x, y: r.y }, size * 1.3) };
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = layout.HitTestTextPosition(pos as u32, false, &mut x, &mut y, &mut m);
        }
        (Pt { x: r.x + x, y: r.y + y }, if m.height > 0.0 { m.height } else { size * 1.3 })
    }

    /// Height the wrapped `paragraph` needs at width `r.w`.
    #[allow(dead_code)]
    pub fn paragraph_height(&self, s: &str, r: Rect, size: f32, weight: u32) -> f32 {
        let Some(layout) = self.layout(s, Rect { h: 100_000.0, ..r }, size, weight) else { return 0.0 };
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            if layout.GetMetrics(&mut m).is_ok() {
                return m.height;
            }
        }
        0.0
    }

    fn layout(&self, s: &str, r: Rect, size: f32, weight: u32) -> Option<IDWriteTextLayout> {
        let fmt = self.gpu.text.format(Font::Text, size, weight, Align::Leading)?;
        let wide: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let layout = self.gpu.text.factory.CreateTextLayout(&wide, &fmt, r.w.max(1.0), r.h.max(1.0)).ok()?;
            let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let none = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_NONE, delimiter: 0, delimiterCount: 0 };
            let _ = layout.SetTrimming(&none, None);
            Some(layout)
        }
    }

    /// Width of a single line of text in DIPs.
    pub fn measure(&self, s: &str, font: Font, size: f32, weight: u32) -> f32 {
        measure(self.gpu, s, font, size, weight)
    }

    /// Material Symbols icon by ligature name, centred on (cx, cy).
    pub fn icon(&self, name: &str, cx: f32, cy: f32, size: f32, c: C, fill: bool) {
        let Some(fmt) = self.gpu.text.icon_format(size, fill, ICON_WEIGHT) else { return };
        let wide: Vec<u16> = name.encode_utf16().collect();
        let r = Rect::new(cx - size, cy - size, size * 2.0, size * 2.0);
        if let Some(ts) = self.text_shadow.filter(|ts| ts.icons && c.a > 0.05) {
            if ts.softness > 0.25 {
                let halo = ts.color.a(ts.strength(c.a) * 0.32);
                if let Some(sb) = self.paint(halo) {
                    for (dx, dy) in ts.spread().iter().map(|(x, y)| (x * ts.softness, y * ts.softness)) {
                        let sr = Rect::new(r.x + ts.offset_x + dx, r.y + ts.offset_y + dy, r.w, r.h);
                        unsafe {
                            self.dc().DrawText(&wide, &fmt, &sr.d2d(), sb, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                        }
                    }
                }
            }
            if let Some(sb) = self.paint(ts.color.a(ts.strength(c.a))) {
                let sr = Rect::new(r.x + ts.offset_x, r.y + ts.offset_y, r.w, r.h);
                unsafe {
                    self.dc().DrawText(&wide, &fmt, &sr.d2d(), sb, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
        }
        let Some(b) = self.paint(c) else { return };
        unsafe {
            self.dc().DrawText(&wide, &fmt, &r.d2d(), b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    /// Draws cached pixels under `key`, creating the device bitmap on first use.
    pub fn image(&self, key: &str, px: &Pixels, r: Rect, radius: f32) {
        let Some(bmp) = self.bitmap(key, px) else { return };
        self.draw_bitmap(&bmp, px, r, radius);
    }

    /// Draws an animated image frame under `key`, reusing a single device bitmap per `key`
    /// and uploading new pixels only when `frame_tag` or dimensions change.
    pub fn image_frame(&self, key: &str, frame_tag: u64, px: &Pixels, r: Rect, radius: f32) {
        let Some(bmp) = self.dynamic_bitmap(key, frame_tag, px) else { return };
        self.draw_bitmap(&bmp, px, r, radius);
    }

    fn draw_bitmap(&self, bmp: &ID2D1Bitmap1, px: &Pixels, r: Rect, radius: f32) {
        unsafe {
            if radius > 0.0 {
                // Rounded image: paint with a bitmap brush through a rounded rectangle.
                let Ok(brush) = self.dc().CreateBitmapBrush(bmp, None, None) else { return };
                let sx = r.w / px.w.max(1) as f32;
                let sy = r.h / px.h.max(1) as f32;
                let m = windows_numerics::Matrix3x2 { M11: sx, M12: 0.0, M21: 0.0, M22: sy, M31: r.x, M32: r.y };
                brush.SetTransform(&m);
                brush.SetInterpolationMode(D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
                brush.SetOpacity(*self.opacity.last().unwrap_or(&1.0));
                let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
                self.dc().FillRoundedRectangle(&rr, &brush);
            } else {
                self.dc().DrawBitmap(
                    bmp,
                    Some(&r.d2d()),
                    *self.opacity.last().unwrap_or(&1.0),
                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                    None,
                    None,
                );
            }
        }
    }

    fn create_bitmap(&self, px: &Pixels) -> Option<ID2D1Bitmap1> {
        if px.w == 0 || px.h == 0 || px.pbgra.len() < (px.w * px.h * 4) as usize {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        unsafe {
            self.dc()
                .CreateBitmap(D2D_SIZE_U { width: px.w, height: px.h }, Some(px.pbgra.as_ptr() as *const _), px.w * 4, &props)
                .ok()
        }
    }

    fn dynamic_bitmap(&self, key: &str, frame_tag: u64, px: &Pixels) -> Option<ID2D1Bitmap1> {
        if px.w == 0 || px.h == 0 || px.pbgra.len() < (px.w * px.h * 4) as usize {
            return None;
        }
        if let Some(existing) = DYNAMIC_BITMAPS.with(|m| {
            let mut m = m.borrow_mut();
            if let Some((bmp, tag, w, h)) = m.get_mut(key) {
                if *w == px.w && *h == px.h {
                    if *tag != frame_tag {
                        let ok = unsafe { bmp.CopyFromMemory(None, px.pbgra.as_ptr() as *const _, px.w * 4) }.is_ok();
                        if ok {
                            *tag = frame_tag;
                        }
                    }
                    return Some(bmp.clone());
                }
            }
            None
        }) {
            return Some(existing);
        }
        let bmp = self.create_bitmap(px)?;
        DYNAMIC_BITMAPS.with(|m| {
            let mut m = m.borrow_mut();
            if m.len() >= DYNAMIC_BITMAP_CAP && !m.contains_key(key) {
                m.clear();
            }
            m.insert(key.to_string(), (bmp.clone(), frame_tag, px.w, px.h));
        });
        Some(bmp)
    }

    fn bitmap(&self, key: &str, px: &Pixels) -> Option<ID2D1Bitmap1> {
        let n = USE.with(|u| {
            u.set(u.get() + 1);
            u.get()
        });
        if let Some(b) = BITMAPS.with(|m| {
            m.borrow_mut().get_mut(key).map(|e| {
                e.1 = n;
                e.0.clone()
            })
        }) {
            return Some(b);
        }
        if px.w == 0 || px.h == 0 || px.pbgra.len() < (px.w * px.h * 4) as usize {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let bmp = unsafe {
            self.dc()
                .CreateBitmap(D2D_SIZE_U { width: px.w, height: px.h }, Some(px.pbgra.as_ptr() as *const _), px.w * 4, &props)
                .ok()?
        };
        BITMAPS.with(|m| {
            let mut m = m.borrow_mut();
            if m.len() >= BITMAP_CAP {
                // Evict the least recently drawn quarter.
                let mut uses: Vec<(String, u64)> = m.iter().map(|(k, v)| (k.clone(), v.1)).collect();
                uses.sort_by_key(|u| u.1);
                for (k, _) in uses.into_iter().take(BITMAP_CAP / 4) {
                    m.remove(&k);
                }
            }
            m.insert(key.to_string(), (bmp.clone(), n));
        });
        Some(bmp)
    }

    #[allow(dead_code)]
    pub fn has_image(key: &str) -> bool {
        BITMAPS.with(|m| m.borrow().contains_key(key))
    }
}

pub fn measure(gpu: &Gpu, s: &str, font: Font, size: f32, weight: u32) -> f32 {
    measure_with(&gpu.text, s, font, size, weight)
}

thread_local! {
    static MEASURER: RefCell<Option<std::rc::Rc<super::text::Text>>> = const { RefCell::new(None) };
}

/// Registers the UI thread's text formats so `text_width` works without a device context.
pub fn set_measurer(t: std::rc::Rc<super::text::Text>) {
    MEASURER.with(|m| *m.borrow_mut() = Some(t));
}

/// Width of one line of text in DIPs, usable from `Widget::width` (UI thread only).
pub fn text_width(s: &str, font: Font, size: f32, weight: u32) -> f32 {
    MEASURER.with(|m| match &*m.borrow() {
        Some(t) => measure_with(t, s, font, size, weight),
        None => s.chars().count() as f32 * size * 0.58,
    })
}

fn measure_with(text: &super::text::Text, s: &str, font: Font, size: f32, weight: u32) -> f32 {
    let Some(fmt) = text.format(font, size, weight, Align::Leading) else { return 0.0 };
    let wide: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let Ok(layout) = text.factory.CreateTextLayout(&wide, &fmt, 10_000.0, 1_000.0) else { return 0.0 };
        let mut m = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut m).is_ok() {
            m.widthIncludingTrailingWhitespace.ceil()
        } else {
            0.0
        }
    }
}

impl Drop for Canvas<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let clip_count = self.clips.borrow().len();
            unsafe {
                for _ in 0..clip_count {
                    self.dc().PopAxisAlignedClip();
                }
                let _ = self.gpu.d2d.EndDraw(None, None);
                self.gpu.d2d.SetTarget(None);
            }
        }
    }
}

/// Sui's outline on the logo's 256 grid: the tip, then clockwise round the circle (radius 52
/// at 128, 120) from the right flank to the left one.
fn sui_outline() -> Vec<(f32, f32)> {
    const STEPS: u32 = 48;
    let arc = (0..=STEPS).map(|i| {
        // Screen degrees, clockwise from the right: -30 round the bottom to 210.
        let a = (-30.0 + 240.0 * i as f32 / STEPS as f32).to_radians();
        (128.0 + 52.0 * a.cos(), 120.0 + 52.0 * a.sin())
    });
    std::iter::once((128.0, 16.0)).chain(arc).collect()
}

#[cfg(test)]
mod brand_tests {
    use super::sui_outline;

    #[test]
    fn sui_matches_the_logo_geometry() {
        let p = sui_outline();
        let near = |a: (f32, f32), x: f32, y: f32| (a.0 - x).abs() < 0.01 && (a.1 - y).abs() < 0.01;
        assert!(near(p[0], 128.0, 16.0), "tip");
        assert!(near(p[1], 173.03, 94.0), "right flank");
        assert!(near(p[p.len() - 1], 82.97, 94.0), "left flank");
        assert!(near(p[p.len() / 2], 128.0, 172.0), "bottom");
    }

    #[test]
    fn multi_ramps_lookup_miss_then_insert_does_not_reborrow() {
        let multi: super::MultiRamps = Default::default();
        let key = vec![(0u16, 0xff0000ffu32), (65535u16, 0x0000ffffu32)];
        let cached = multi.borrow().get(&key).cloned();
        assert!(cached.is_none());
        let mut guard = multi.borrow_mut();
        assert!(guard.is_empty());
        guard.clear();
    }
}
