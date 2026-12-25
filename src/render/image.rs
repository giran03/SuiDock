//! WIC decoding on worker threads. Output is premultiplied BGRA ready for D2D or D3D.

use windows::core::Result;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub pbgra: Vec<u8>,
}

impl Pixels {
    pub fn solid(w: u32, h: u32, bgra: [u8; 4]) -> Pixels {
        let mut pbgra = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..w * h {
            pbgra.extend_from_slice(&bgra);
        }
        Pixels { w, h, pbgra }
    }

    /// The colour the image is mostly about: the average of its sampled pixels weighted by
    /// how colourful they are. None for a grey, white or empty one.
    pub fn accent(&self) -> Option<crate::theme::C> {
        if self.w == 0 || self.h == 0 || self.pbgra.len() < (self.w * self.h * 4) as usize {
            return None;
        }
        let (mut sum, mut weight) = ([0.0f32; 3], 0.0f32);
        let (step_x, step_y) = ((self.w / 32).max(1), (self.h / 32).max(1));
        for y in (0..self.h).step_by(step_y as usize) {
            for x in (0..self.w).step_by(step_x as usize) {
                let i = ((y * self.w + x) * 4) as usize;
                let a = self.pbgra[i + 3] as f32;
                if a < 128.0 {
                    continue;
                }
                // Undo the premultiplication.
                let rgb = [self.pbgra[i + 2], self.pbgra[i + 1], self.pbgra[i]].map(|v| (v as f32 / a).min(1.0));
                let colour = rgb.iter().fold(0.0f32, |m, v| m.max(*v)) - rgb.iter().fold(1.0f32, |m, v| m.min(*v));
                for (s, v) in sum.iter_mut().zip(rgb) {
                    *s += v * colour * colour;
                }
                weight += colour * colour;
            }
        }
        (weight > 1.0).then(|| crate::theme::C { r: sum[0] / weight, g: sum[1] / weight, b: sum[2] / weight, a: 1.0 })
    }

    /// Average relative luminance (0..1), sampled on a coarse grid.
    pub fn luminance(&self) -> f32 {
        if self.w == 0 || self.h == 0 {
            return 0.0;
        }
        let (mut sum, mut n) = (0.0f32, 0u32);
        let step_x = (self.w / 32).max(1);
        let step_y = (self.h / 8).max(1);
        let mut y = 0;
        while y < self.h {
            let mut x = 0;
            while x < self.w {
                let i = ((y * self.w + x) * 4) as usize;
                let c = crate::theme::C {
                    b: self.pbgra[i] as f32 / 255.0,
                    g: self.pbgra[i + 1] as f32 / 255.0,
                    r: self.pbgra[i + 2] as f32 / 255.0,
                    a: 1.0,
                };
                sum += c.luminance();
                n += 1;
                x += step_x;
            }
            y += step_y;
        }
        sum / n.max(1) as f32
    }
}

thread_local! {
    static WIC: Option<IWICImagingFactory> = unsafe {
        // Tests end threads with no main one to keep COM loaded until the factory is let go.
        #[cfg(test)]
        let _ = windows::Win32::System::Com::CoIncrementMTAUsage();
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()
    };
}

pub fn with_wic<T>(f: impl FnOnce(&IWICImagingFactory) -> Option<T>) -> Option<T> {
    WIC.with(|w| w.as_ref().and_then(f))
}

/// Decodes image bytes and scales them to fit within `max_px` (keeping aspect).
pub fn decode(bytes: &[u8], max_px: u32) -> Option<Pixels> {
    with_wic(|wic| unsafe {
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let dec = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame: IWICBitmapSource = dec.GetFrame(0).ok()?.into();
        fit(wic, &frame, max_px)
    })
}

pub fn fit(wic: &IWICImagingFactory, src: &IWICBitmapSource, max_px: u32) -> Option<Pixels> {
    unsafe {
        let (mut w, mut h) = (0, 0);
        src.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let s = (max_px as f32 / w.max(h) as f32).min(1.0);
        let (tw, th) = (((w as f32 * s).round() as u32).max(1), ((h as f32 * s).round() as u32).max(1));
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler.Initialize(src, tw, th, WICBitmapInterpolationModeHighQualityCubic).ok()?;
        to_pbgra(wic, &scaler.into(), None)
    }
}

/// Converts any WIC source (optionally a sub-rectangle) to premultiplied BGRA.
pub fn to_pbgra(wic: &IWICImagingFactory, src: &IWICBitmapSource, rect: Option<WICRect>) -> Option<Pixels> {
    unsafe {
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(src, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
            .ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        conv.GetSize(&mut w, &mut h).ok()?;
        let r = rect.unwrap_or(WICRect { X: 0, Y: 0, Width: w as i32, Height: h as i32 });
        let (w, h) = (r.Width.max(0) as u32, r.Height.max(0) as u32);
        let mut pbgra = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(&r, w * 4, &mut pbgra).ok()?;
        Some(Pixels { w, h, pbgra })
    }
}

/// Opens an image file as a WIC source.
pub fn open_file(wic: &IWICImagingFactory, path: &str) -> Result<IWICBitmapSource> {
    unsafe {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let dec = wic.CreateDecoderFromFilename(
            windows::core::PCWSTR(wide.as_ptr()),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        Ok(dec.GetFrame(0)?.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_of_colour_and_grey() {
        let blue = Pixels::solid(16, 16, [255, 0, 0, 255]).accent().unwrap();
        assert!(blue.b > 0.99 && blue.r < 0.01 && blue.g < 0.01);
        assert!(Pixels::solid(16, 16, [128, 128, 128, 255]).accent().is_none());
        assert!(Pixels::solid(16, 16, [0, 0, 0, 0]).accent().is_none());
    }

    #[test]
    fn luminance_of_solids() {
        assert!(Pixels::solid(4, 4, [255, 255, 255, 255]).luminance() > 0.99);
        assert!(Pixels::solid(4, 4, [0, 0, 0, 255]).luminance() < 0.01);
    }
}
