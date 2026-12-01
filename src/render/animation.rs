//! Still and animated images (GIF, animated WebP) decoded through WIC into small
//! premultiplied BGRA frames. WIC hands out finished WebP frames, but GIF frames are the
//! changed rectangles as stored, so those are put together here. Frame timing and placing are
//! read from the file's own blocks. The input is a file the user picked, so its size, canvas
//! and frame count are all limited before anything large is allocated.

use windows::core::{Interface, GUID};
use windows::Win32::Graphics::Imaging::*;

use super::image::{fit, to_pbgra, with_wic, Pixels};

/// Largest file taken, bytes.
pub const MAX_FILE: u64 = 8 * 1024 * 1024;
/// Longest side of the picture, pixels.
const MAX_SIDE: u32 = 2048;
const MAX_FRAMES: u32 = 240;
/// Most pixels decoded over all frames together, which bounds the time spent.
const MAX_TOTAL_PIXELS: u64 = 160_000_000;
/// Shortest time a frame stays up, ms: redrawing the dock faster is not worth the power.
const MIN_DELAY: u32 = 33;
/// What a delay too short to be meant is shown as, ms, as browsers do.
const DEFAULT_DELAY: u32 = 100;

pub struct Frame {
    pub pixels: Pixels,
    pub delay_ms: u32,
}

pub struct Animation {
    pub frames: Vec<Frame>,
    total_ms: u64,
}

impl Animation {
    fn new(frames: Vec<Frame>) -> Animation {
        let total_ms = frames.iter().map(|f| u64::from(f.delay_ms)).sum();
        Animation { frames, total_ms }
    }

    pub fn animated(&self) -> bool {
        self.frames.len() > 1
    }

    /// The frame showing `elapsed` ms into the loop, and the ms until the next one.
    pub fn at(&self, elapsed: u64) -> (usize, u32) {
        let mut left = elapsed % self.total_ms.max(1);
        for (i, f) in self.frames.iter().enumerate() {
            let delay = u64::from(f.delay_ms);
            if left < delay {
                return (i, (delay - left) as u32);
            }
            left -= delay;
        }
        (0, DEFAULT_DELAY)
    }
}

/// What kind of picture a file turned out to be, and how much there is of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    /// The extension its contents call for.
    pub ext: &'static str,
    pub frames: u32,
    /// Size of the whole picture.
    size: (u32, u32),
}

fn extension(container: GUID) -> Option<&'static str> {
    [
        (GUID_ContainerFormatPng, "png"),
        (GUID_ContainerFormatJpeg, "jpg"),
        (GUID_ContainerFormatGif, "gif"),
        (GUID_ContainerFormatBmp, "bmp"),
        (GUID_ContainerFormatWebp, "webp"),
        (GUID_ContainerFormatIco, "ico"),
        (GUID_ContainerFormatTiff, "tif"),
    ]
    .into_iter()
    .find(|(id, _)| *id == container)
    .map(|(_, ext)| ext)
}

/// Where a GIF frame goes and what happens to it after its time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GifFrame {
    left: u32,
    top: u32,
    delay_cs: u32,
    disposal: u8,
}

fn le16(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?])))
}

/// The position after the data sub-blocks that start at `at`.
fn skip_blocks(b: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = usize::from(*b.get(at)?);
        at += 1 + len;
        if len == 0 {
            return Some(at);
        }
    }
}

fn table_len(packed: u8) -> usize {
    if packed & 0x80 != 0 {
        3 << ((packed & 7) + 1)
    } else {
        0
    }
}

/// The screen size and the frames of a GIF. A file cut short keeps the frames read so far.
fn gif_frames(b: &[u8]) -> Option<((u32, u32), Vec<GifFrame>)> {
    if !b.starts_with(b"GIF8") {
        return None;
    }
    let screen = (le16(b, 6)?, le16(b, 8)?);
    let mut at = 13 + table_len(*b.get(10)?);
    let mut frames = Vec::new();
    let mut next = GifFrame::default();
    while frames.len() <= MAX_FRAMES as usize {
        let step = match b.get(at) {
            Some(0x21) => {
                // A graphic control extension describes the picture that follows it.
                if b.get(at + 1) == Some(&0xF9) && b.get(at + 2) == Some(&4) {
                    next.disposal = (b.get(at + 3).copied().unwrap_or(0) >> 2) & 7;
                    next.delay_cs = le16(b, at + 4).unwrap_or(0);
                }
                skip_blocks(b, at + 2)
            }
            Some(0x2C) => (|| {
                next.left = le16(b, at + 1)?;
                next.top = le16(b, at + 3)?;
                // Descriptor, local colour table, then the LZW code size and the data.
                let data = at + 10 + table_len(*b.get(at + 9)?);
                let end = skip_blocks(b, data + 1)?;
                frames.push(std::mem::take(&mut next));
                Some(end)
            })(),
            _ => None,
        };
        let Some(step) = step else { break };
        at = step;
    }
    Some((screen, frames))
}

/// How long each frame of an animated WebP shows, ms.
fn webp_delays(b: &[u8]) -> Vec<u32> {
    let mut delays = Vec::new();
    let mut at = 12usize;
    while let Some(head) = b.get(at..at + 8) {
        let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        if &head[..4] == b"ANMF" {
            if let Some(d) = b.get(at + 20..at + 23) {
                delays.push(u32::from(d[0]) | u32::from(d[1]) << 8 | u32::from(d[2]) << 16);
            }
        }
        // Chunks are padded to even lengths.
        let Some(next) = at.checked_add(8 + len + (len & 1)) else { break };
        at = next;
    }
    delays
}

fn delay_of(ms: u32) -> u32 {
    if ms <= 10 {
        DEFAULT_DELAY
    } else {
        ms.max(MIN_DELAY)
    }
}

fn limits(size: (u32, u32), frames: u32) -> Result<(), String> {
    let (w, h) = size;
    if w == 0 || h == 0 || frames == 0 {
        Err("the image is empty".into())
    } else if w > MAX_SIDE || h > MAX_SIDE {
        Err(format!("the image is larger than {MAX_SIDE} x {MAX_SIDE} pixels"))
    } else if frames > MAX_FRAMES {
        Err(format!("the animation has more than {MAX_FRAMES} frames"))
    } else if u64::from(w) * u64::from(h) * u64::from(frames) > MAX_TOTAL_PIXELS {
        Err("the animation is too large; use fewer frames or a smaller size".into())
    } else {
        Ok(())
    }
}

/// Opens `bytes` and checks its limits. The decoder reads from `bytes` as it goes.
fn open(wic: &IWICImagingFactory, bytes: &[u8]) -> Result<(IWICBitmapDecoder, Info), String> {
    if bytes.len() as u64 > MAX_FILE {
        return Err("the file is larger than 8 MB".into());
    }
    let unreadable = |_| "Windows could not read this image".to_string();
    unsafe {
        let stream = wic.CreateStream().map_err(unreadable)?;
        stream.InitializeFromMemory(bytes).map_err(unreadable)?;
        let dec = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).map_err(unreadable)?;
        let ext = dec.GetContainerFormat().ok().and_then(extension).ok_or("this image format is not supported")?;
        let mut frames = dec.GetFrameCount().map_err(unreadable)?;
        // Only these two hold animations; the others' extra frames are pages or other sizes.
        if !matches!(ext, "gif" | "webp") {
            frames = frames.min(1);
        }
        let first = dec.GetFrame(0).map_err(unreadable)?;
        let (mut w, mut h) = (0, 0);
        first.GetSize(&mut w, &mut h).map_err(unreadable)?;
        if let Some((screen, _)) = gif_frames(bytes) {
            (w, h) = (w.max(screen.0), h.max(screen.1));
        }
        limits((w, h), frames)?;
        Ok((dec, Info { ext, frames, size: (w, h) }))
    }
}

/// Checks that `bytes` is a picture within the limits, without decoding all of it.
pub fn probe(bytes: &[u8]) -> Result<Info, String> {
    with_wic(|wic| Some(open(wic, bytes).and_then(|(dec, info)| {
        let frame = unsafe { dec.GetFrame(0) }.ok().and_then(|f| f.cast::<IWICBitmapSource>().ok());
        frame.and_then(|f| fit(wic, &f, 16)).map(|_| info).ok_or_else(|| "Windows could not read this image".to_string())
    })))
    .unwrap_or_else(|| Err("Windows imaging is not available".into()))
}

/// Draws `part` over `canvas` (both premultiplied BGRA) with its corner at `left`, `top`.
fn draw_over(canvas: &mut Pixels, part: &Pixels, left: u32, top: u32) {
    let w = part.w.min(canvas.w.saturating_sub(left)) as usize;
    let h = part.h.min(canvas.h.saturating_sub(top));
    for y in 0..h {
        let from = (y * part.w) as usize * 4;
        let to = (((top + y) * canvas.w + left) as usize) * 4;
        let (Some(src), Some(dst)) = (part.pbgra.get(from..from + w * 4), canvas.pbgra.get_mut(to..to + w * 4)) else { return };
        for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            let keep = 255 - u32::from(s[3]);
            for (s, d) in s.iter().zip(d) {
                *d = (u32::from(*s) + u32::from(*d) * keep / 255).min(255) as u8;
            }
        }
    }
}

fn clear(canvas: &mut Pixels, left: u32, top: u32, w: u32, h: u32) {
    let w = w.min(canvas.w.saturating_sub(left)) as usize;
    for y in top..top.saturating_add(h).min(canvas.h) {
        let from = ((y * canvas.w + left) as usize) * 4;
        if let Some(row) = canvas.pbgra.get_mut(from..from + w * 4) {
            row.fill(0);
        }
    }
}

/// `px` scaled to fit within `max_px`.
fn shrink(wic: &IWICImagingFactory, px: &Pixels, max_px: u32) -> Option<Pixels> {
    if px.w.max(px.h) <= max_px {
        return Some(px.clone());
    }
    let bitmap = unsafe { wic.CreateBitmapFromMemory(px.w, px.h, &GUID_WICPixelFormat32bppPBGRA, px.w * 4, &px.pbgra) }.ok()?;
    fit(wic, &bitmap.cast().ok()?, max_px)
}

/// Decodes every frame, each fitted within `max_px`.
pub fn load(bytes: &[u8], max_px: u32) -> Result<Animation, String> {
    with_wic(|wic| Some(load_with(wic, bytes, max_px))).unwrap_or_else(|| Err("Windows imaging is not available".into()))
}

fn load_with(wic: &IWICImagingFactory, bytes: &[u8], max_px: u32) -> Result<Animation, String> {
    let (dec, info) = open(wic, bytes)?;
    let broken = || "part of the image could not be read".to_string();
    let gif = (info.ext == "gif").then(|| gif_frames(bytes).map(|g| g.1)).flatten().unwrap_or_default();
    let delays = if info.ext == "webp" { webp_delays(bytes) } else { Vec::new() };
    let (w, h) = info.size;
    let mut canvas = if info.ext == "gif" { Pixels::solid(w, h, [0; 4]) } else { Pixels::default() };
    let mut frames = Vec::with_capacity(info.frames as usize);
    for i in 0..info.frames {
        let source: IWICBitmapSource = unsafe { dec.GetFrame(i) }.ok().and_then(|f| f.cast().ok()).ok_or_else(broken)?;
        let (mut fw, mut fh) = (0, 0);
        unsafe { source.GetSize(&mut fw, &mut fh) }.map_err(|_| broken())?;
        // A later frame may claim any size, so each is checked before it is decoded.
        if fw > w || fh > h {
            return Err(broken());
        }
        let index = i as usize;
        let (pixels, ms) = if info.ext == "gif" {
            let place = gif.get(index).copied().unwrap_or_default();
            let part = to_pbgra(wic, &source, None).ok_or_else(broken)?;
            let before = (place.disposal == 3).then(|| canvas.clone());
            draw_over(&mut canvas, &part, place.left, place.top);
            let shown = shrink(wic, &canvas, max_px).ok_or_else(broken)?;
            match (place.disposal, before) {
                (2, _) => clear(&mut canvas, place.left, place.top, part.w, part.h),
                (_, Some(before)) => canvas = before,
                _ => {}
            }
            (shown, place.delay_cs * 10)
        } else {
            (fit(wic, &source, max_px).ok_or_else(broken)?, delays.get(index).copied().unwrap_or(0))
        };
        frames.push(Frame { pixels, delay_ms: delay_of(ms) });
    }
    Ok(Animation::new(frames))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2 x 1 GIF of two frames: red then, over only the right pixel, blue.
    fn two_frame_gif() -> Vec<u8> {
        let mut g = b"GIF89a".to_vec();
        // Screen 2 x 1 with a 4-colour table: black, red, blue, green.
        g.extend([2, 0, 1, 0, 0x81, 0, 0]);
        g.extend([0, 0, 0, 255, 0, 0, 0, 0, 255, 0, 255, 0]);
        // Frame 1: 20 cs, both pixels red. LZW codes: clear, 1, 1, end.
        g.extend([0x21, 0xF9, 4, 0x04, 20, 0, 0, 0]);
        g.extend([0x2C, 0, 0, 0, 0, 2, 0, 1, 0, 0, 2, 2, 0x4C, 0x0A, 0]);
        // Frame 2: 5 cs, the right pixel blue. LZW codes: clear, 2, end.
        g.extend([0x21, 0xF9, 4, 0x04, 5, 0, 0, 0]);
        g.extend([0x2C, 1, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x54, 0x01, 0]);
        g.push(0x3B);
        g
    }

    #[test]
    fn gif_blocks_give_places_and_delays() {
        let (screen, frames) = gif_frames(&two_frame_gif()).unwrap();
        assert_eq!(screen, (2, 1));
        assert_eq!(frames, vec![
            GifFrame { left: 0, top: 0, delay_cs: 20, disposal: 1 },
            GifFrame { left: 1, top: 0, delay_cs: 5, disposal: 1 },
        ]);
        // A file cut short keeps what it had, and other files are not GIFs.
        let cut = two_frame_gif();
        assert_eq!(gif_frames(&cut[..cut.len() - 6]).unwrap().1.len(), 1);
        assert!(gif_frames(b"\x89PNG").is_none());
    }

    #[test]
    fn gif_frames_are_put_together() {
        let a = load(&two_frame_gif(), 64).unwrap();
        assert!(a.animated());
        assert_eq!(a.frames.iter().map(|f| f.delay_ms).collect::<Vec<_>>(), vec![200, 50]);
        assert_eq!(a.frames[0].pixels.pbgra, vec![0, 0, 255, 255, 0, 0, 255, 255]);
        // The left pixel of the first frame stays under the second one.
        assert_eq!(a.frames[1].pixels.pbgra, vec![0, 0, 255, 255, 255, 0, 0, 255]);
        assert_eq!(probe(&two_frame_gif()).map(|i| (i.ext, i.frames)), Ok(("gif", 2)));
    }

    #[test]
    fn loops_by_each_frames_own_time() {
        let frame = |delay_ms| Frame { pixels: Pixels::solid(1, 1, [0; 4]), delay_ms };
        let a = Animation::new(vec![frame(100), frame(40)]);
        assert_eq!(a.at(0), (0, 100));
        assert_eq!(a.at(99), (0, 1));
        assert_eq!(a.at(100), (1, 40));
        assert_eq!(a.at(140 * 3 + 120), (1, 20));
        assert_eq!((delay_of(0), delay_of(10), delay_of(20), delay_of(250)), (100, 100, 33, 250));
    }

    #[test]
    fn limits_and_bad_input_are_refused() {
        assert!(limits((64, 64), 10).is_ok());
        assert!(limits((4096, 64), 1).is_err());
        assert!(limits((64, 64), MAX_FRAMES + 1).is_err());
        assert!(limits((2048, 2048), 100).is_err());
        assert!(probe(b"not an image").is_err());
        assert!(probe(&vec![0; MAX_FILE as usize + 1]).is_err());
    }

    #[test]
    fn webp_delays_are_read_from_its_frames() {
        let mut b = b"RIFF\0\0\0\0WEBP".to_vec();
        // An odd-sized chunk and its padding byte come before the frame.
        b.extend(b"JUNK\x01\0\0\0x\0");
        b.extend(b"ANMF\x10\0\0\0");
        b.extend([0u8; 12]);
        b.extend([0x2C, 0x01, 0, 0]);
        assert_eq!(webp_delays(&b), vec![300]);
    }
}
