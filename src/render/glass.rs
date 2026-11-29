//! The liquid-glass pass (shaders/glass.hlsl): one draw call for every capsule.

use windows::core::Result;
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::*;

use super::backdrop::Backdrop;
use crate::theme::C;

pub const MAX_SHAPES: usize = 32;
/// Shadow reach of popups, which leave plenty of room around their cards, px.
const SHADOW_REACH: f32 = 19.0;

static VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/vs_main.cso"));
static PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ps_main.cso"));

/// Mirrors `cbuffer Params` in glass.hlsl (16-byte rows).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub view_size: [f32; 2],
    pub tex_origin: [f32; 2],
    pub tex_size: [f32; 2],
    pub ior: f32,
    pub thickness: f32,
    pub bezel: f32,
    pub dispersion: f32,
    pub frost: f32,
    pub rim: f32,
    pub tint: [f32; 4],
    pub light: [f32; 2],
    pub saturation: f32,
    pub smooth_k: f32,
    pub shadow: f32,
    pub count: f32,
    pub solid: f32,
    /// How far past the glass its shadow fades out, px.
    pub shadow_reach: f32,
    /// Texture-coordinate box that holds real picture: min u, min v, max u, max v.
    pub valid: [f32; 4],
    pub reflection: f32,
    pub grain: f32,
    /// Extra colour fringing on a capsule as it swells under the pointer, 0 or 1.
    pub prism: f32,
    pub _pad: f32,
    /// A dip pressed into the glass: centre x, y and radius (px), strength.
    pub press: [f32; 4],
    /// Secondary gradient tint rgb, a = 1 when gradient active.
    pub tint2: [f32; 4],
    pub tint3: [f32; 4],
    pub tint4: [f32; 4],
    pub grad_dir: [f32; 2],
    pub grad_time: f32,
    pub grad_anim: f32,
    pub grad_scale: [f32; 2],
    pub _pad3: [f32; 2],
    pub shapes: [[f32; 4]; MAX_SHAPES],
    pub shape_p: [[f32; 4]; MAX_SHAPES],
}

impl Default for Params {
    fn default() -> Self {
        Params {
            view_size: [1.0, 1.0],
            tex_origin: [0.0, 0.0],
            tex_size: [1.0, 1.0],
            ior: 1.5,
            thickness: 18.0,
            bezel: 16.0,
            dispersion: 0.02,
            frost: 1.5,
            rim: 0.6,
            tint: [1.0, 1.0, 1.0, 0.06],
            light: [-0.57, -0.82],
            saturation: 1.4,
            smooth_k: 8.0,
            shadow: 0.22,
            count: 0.0,
            solid: 0.0,
            shadow_reach: SHADOW_REACH,
            valid: [0.0, 0.0, 1.0, 1.0],
            reflection: 1.0,
            grain: 0.0,
            prism: 0.0,
            _pad: 0.0,
            press: [0.0; 4],
            tint2: [0.0; 4],
            tint3: [0.0; 4],
            tint4: [0.0; 4],
            grad_dir: [1.0, 0.0],
            grad_time: 0.0,
            grad_anim: 0.0,
            grad_scale: [1.8, 1.0],
            _pad3: [0.0; 2],
            shapes: [[0.0; 4]; MAX_SHAPES],
            shape_p: [[0.0; 4]; MAX_SHAPES],
        }
    }
}

impl Params {
    /// Fills the optics from a style; `scale` converts DIPs to pixels.
    pub fn set_style(&mut self, g: &crate::theme::Glass, scale: f32, light_deg: f32) {
        self.ior = g.ior;
        self.dispersion = g.dispersion;
        self.frost = g.frost;
        self.rim = g.rim;
        self.saturation = g.saturation;
        self.thickness = g.thickness * scale;
        self.bezel = g.bezel * scale;
        self.smooth_k = g.smooth_k * scale;
        self.shadow = g.shadow;
        self.shadow_reach = SHADOW_REACH;
        self.solid = if g.solid { 1.0 } else { 0.0 };
        self.reflection = g.reflection;
        self.grain = g.grain;
        let C { r, g: gg, b, a } = g.tint;
        self.tint = [r, gg, b, a];
        self.tint2 = match g.tint2 {
            Some(c2) => [c2.r, c2.g, c2.b, 1.0],
            None => [0.0; 4],
        };
        self.tint3 = match g.tint3 {
            Some(c3) => [c3.r, c3.g, c3.b, 1.0],
            None => [0.0; 4],
        };
        self.tint4 = match g.tint4 {
            Some(c4) => [c4.r, c4.g, c4.b, 1.0],
            None => [0.0; 4],
        };
        let grad_rad = g.grad_angle.to_radians();
        self.grad_dir = [grad_rad.cos(), grad_rad.sin()];
        self.grad_anim = if g.grad_anim { 1.0 } else { 0.0 };
        self.grad_scale = g.grad_scale;
        // 0 deg = light from the top; screen y points down.
        let rad = light_deg.to_radians();
        self.light = [rad.sin(), -rad.cos()];
    }

    /// Gives the last shape curved shoulders of radius `flare` px where it meets the window's
    /// bottom edge, or its top edge.
    pub fn flare_last(&mut self, flare: f32, top: bool) {
        if let Some(i) = (self.count as usize).checked_sub(1) {
            self.shape_p[i][2] = flare;
            self.shape_p[i][3] = if top { -1.0 } else { 1.0 };
        }
    }

    pub fn clear_shapes(&mut self) {
        self.count = 0.0;
    }

    /// Adds a capsule in pixels. `lift` scales its thickness (hover/press).
    pub fn push_shape(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, lift: f32) {
        let i = self.count as usize;
        if i >= MAX_SHAPES || w <= 0.0 || h <= 0.0 {
            return;
        }
        self.shapes[i] = [x, y, w, h];
        self.shape_p[i] = [radius, lift, 0.0, 0.0];
        self.count += 1.0;
    }
}

pub struct Pipeline {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    scissor_state: ID3D11RasterizerState,
}

/// How far a capsule's pixels reach (flare, shadow, and smooth-min merge), matching vs_main.
pub fn reach(p: &Params) -> f32 {
    let n = (p.count.max(0.0) as usize).min(p.shape_p.len());
    let max_flare = p.shape_p[..n].iter().map(|s| s[2]).fold(0.0_f32, f32::max);
    22.0 + p.shadow_reach + max_flare + p.smooth_k
}

/// The pixel rectangle that must be reshaded when only some capsules' lift or the press
/// dip changed (same rectangles, same optics, same backdrop). None = everything must be
/// redrawn.
pub fn partial_region(old: &Params, new: &Params) -> Option<[i32; 4]> {
    let outline = |p: &Params| p.shape_p.map(|s| [s[2], s[3]]);
    if old.count != new.count || old.shapes != new.shapes || outline(old) != outline(new) {
        return None;
    }
    let mut a = *old;
    a.shape_p = new.shape_p;
    a.press = new.press;
    if a != *new {
        return None;
    }
    let g = reach(new);
    let mut r: Option<[f32; 4]> = None;
    let mut add = |b: [f32; 4]| {
        r = Some(match r {
            None => b,
            Some(o) => [o[0].min(b[0]), o[1].min(b[1]), o[2].max(b[2]), o[3].max(b[3])],
        });
    };
    for i in 0..new.count as usize {
        if old.shape_p[i] == new.shape_p[i] {
            continue;
        }
        let s = new.shapes[i];
        add([s[0] - g, s[1] - g, s[0] + s[2] + g, s[1] + s[3] + g]);
    }
    if old.press != new.press {
        // Both where the dip was and where it is.
        for [x, y, radius, _] in [old.press, new.press] {
            if radius > 0.0 {
                add([x - radius, y - radius, x + radius, y + radius]);
            }
        }
    }
    // Nothing changed at all: an empty region.
    let r = r.unwrap_or([0.0; 4]);
    Some([r[0].floor() as i32, r[1].floor() as i32, r[2].ceil() as i32, r[3].ceil() as i32])
}

impl Pipeline {
    pub fn new(d3d: &ID3D11Device) -> Result<Pipeline> {
        unsafe {
            let mut vs = None;
            d3d.CreateVertexShader(VS, None, Some(&mut vs))?;
            let mut ps = None;
            d3d.CreatePixelShader(PS, None, Some(&mut ps))?;
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<Params>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut cb = None;
            d3d.CreateBuffer(&desc, None, Some(&mut cb))?;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            d3d.CreateSamplerState(&sd, Some(&mut sampler))?;
            let rd = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: true.into(),
                ScissorEnable: true.into(),
                ..Default::default()
            };
            let mut scissor_state = None;
            d3d.CreateRasterizerState(&rd, Some(&mut scissor_state))?;
            Ok(Pipeline {
                vs: vs.unwrap(),
                ps: ps.unwrap(),
                cb: cb.unwrap(),
                sampler: sampler.unwrap(),
                scissor_state: scissor_state.unwrap(),
            })
        }
    }

    /// # Safety
    /// `rtv` must belong to the device that created this pipeline.
    /// `scissor` limits shading to a pixel rectangle (left, top, right, bottom).
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn draw(
        &self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        p: &Params,
        bd: &Backdrop,
        scissor: Option<[i32; 4]>,
    ) {
        if p.count <= 0.0 {
            return;
        }
        let mut params = *p;
        params.view_size = [w as f32, h as f32];
        params.tex_origin = [bd.origin.0 as f32, bd.origin.1 as f32];
        params.tex_size = [bd.w as f32, bd.h as f32];
        ctx.UpdateSubresource(&self.cb, 0, None, &params as *const Params as *const _, 0, 0);
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0 };
        ctx.RSSetViewports(Some(&[vp]));
        match scissor {
            Some([l, t, r, b]) => {
                ctx.RSSetState(&self.scissor_state);
                ctx.RSSetScissorRects(Some(&[windows::Win32::Foundation::RECT { left: l, top: t, right: r, bottom: b }]));
            }
            None => ctx.RSSetState(None),
        }
        ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        ctx.OMSetBlendState(None, None, 0xffff_ffff);
        ctx.IASetInputLayout(None);
        ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.VSSetShader(&self.vs, None);
        ctx.VSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        ctx.PSSetShader(&self.ps, None);
        ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        ctx.PSSetShaderResources(0, Some(&[Some(bd.srv.clone())]));
        ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        ctx.Draw(6 * params.count as u32, 0);
        ctx.PSSetShaderResources(0, Some(&[None]));
        ctx.RSSetState(None);
        ctx.OMSetRenderTargets(None, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_layout_matches_cbuffer() {
        // 14 rows of scalars and boxes + 64 float4 shape rows.
        assert_eq!(std::mem::size_of::<Params>(), 14 * 16 + 64 * 16);
        // HLSL starts a float4 on a 16-byte row.
        assert_eq!(std::mem::offset_of!(Params, valid) % 16, 0);
        assert_eq!(std::mem::offset_of!(Params, press) % 16, 0);
        assert_eq!(std::mem::offset_of!(Params, tint2) % 16, 0);
        assert_eq!(std::mem::offset_of!(Params, tint3) % 16, 0);
        assert_eq!(std::mem::offset_of!(Params, tint4) % 16, 0);
        assert_eq!(std::mem::offset_of!(Params, shapes) % 16, 0);
    }

    #[test]
    fn a_dip_reshades_only_around_itself() {
        let mut a = Params::default();
        a.push_shape(100.0, 6.0, 600.0, 52.0, 20.0, 1.0);
        let mut b = a;
        b.press = [200.0, 30.0, 40.0, 0.3];
        assert_eq!(partial_region(&a, &b), Some([160, -10, 240, 70]));
        // Going away reshades where it was.
        assert_eq!(partial_region(&b, &a), Some([160, -10, 240, 70]));
    }

    #[test]
    fn shapes_cap_at_max() {
        let mut p = Params::default();
        for _ in 0..40 {
            p.push_shape(0.0, 0.0, 10.0, 10.0, 4.0, 1.0);
        }
        assert_eq!(p.count as usize, MAX_SHAPES);
    }

    #[test]
    fn partial_region_only_for_lift_changes() {
        let mut a = Params::default();
        a.push_shape(100.0, 6.0, 200.0, 52.0, 20.0, 1.0);
        a.push_shape(800.0, 6.0, 300.0, 52.0, 20.0, 1.0);
        let mut b = a;
        b.shape_p[1][1] = 1.1;
        let r = partial_region(&a, &b).unwrap();
        assert!(r[0] < 800 && r[2] > 1100 && r[0] > 300);
        let mut c = a;
        c.shapes[0][0] = 120.0;
        assert!(partial_region(&a, &c).is_none());
        let mut e = a;
        e.flare_last(10.0, false);
        assert!(partial_region(&a, &e).is_none());
        let mut d = a;
        d.ior = 1.3;
        assert!(partial_region(&a, &d).is_none());
        assert_eq!(partial_region(&a, &a), Some([0, 0, 0, 0]));
    }

    #[test]
    fn light_from_top() {
        let mut p = Params::default();
        p.set_style(&crate::theme::glass(crate::config::Style::LiquidGlass, true), 1.0, 0.0);
        assert!(p.light[0].abs() < 1e-5 && (p.light[1] + 1.0).abs() < 1e-5);
    }
}
