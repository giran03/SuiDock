//! Frequency levels of the played audio, for the music pulse's opt-in reactions.
//!
//! One WASAPI shared-mode loopback stream per UI thread serves every [`Listener`] (one per
//! dock). It is opened on the first `read`, rebinds when the chosen output changes or goes
//! away (the same rules as `audio::Meter`), and is stopped and released when the last
//! listener that has read is dropped. `read` never waits: it drains the packets already
//! queued (bounded per call), then runs ten band-pass filters over the most recent samples.
//!
//! Privacy: the captured sound is mixed down to mono and kept only in a fixed in-memory ring
//! of `RING` samples (about 0.1 s at the usual 48 kHz, longer at low rates), overwritten as new sound arrives, zeroed when nothing has
//! played for a moment and when the stream is released. This module never writes samples to
//! disk, never logs them, never sends them anywhere, and never hands them out: only `Levels`
//! (ten numbers) leave it. The raw packets stay in the WASAPI buffer, which Windows owns and
//! reuses. Like any process memory the ring could be paged out by the OS; nothing here
//! copies it anywhere else.

use std::cell::RefCell;
use std::marker::PhantomData;
use std::time::{Duration, Instant};

use windows::core::{GUID, PCWSTR};
use windows::Win32::Media::Audio::{
    eRender, eMultimedia, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    DEVICE_STATE_ACTIVE, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};

pub const BANDS: usize = 8;

/// How loud each part of the sound just was, linear amplitude 0..1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Levels {
    pub bass: f32,
    pub treble: f32,
    /// Low to high.
    pub bands: [f32; BANDS],
}

/// One user of the shared capture, which runs only while a listener that has read exists.
/// UI thread only (not Send). Creating one is free and starts nothing.
#[derive(Default)]
pub struct Listener {
    joined: bool,
    _not_send: PhantomData<*const ()>,
}

impl Listener {
    /// The levels on the output `wanted` (an endpoint id; empty = the Windows default, also
    /// used when the chosen one is not active). Zeros while nothing plays. None when it
    /// cannot be captured.
    pub fn read(&mut self, wanted: &str) -> Option<Levels> {
        SHARED
            .try_with(|s| {
                let mut s = s.borrow_mut();
                if !self.joined {
                    self.joined = true;
                    s.users += 1;
                }
                s.read(wanted, Instant::now())
            })
            .ok()
            .flatten()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if !self.joined {
            return;
        }
        let _ = SHARED.try_with(|s| {
            if let Ok(mut s) = s.try_borrow_mut() {
                s.users = s.users.saturating_sub(1);
                if s.users == 0 {
                    s.release();
                }
            }
        });
    }
}

// --- shared stream ------------------------------------------------------------------------

/// Mono samples kept for analysis (85 ms at 48 kHz).
const RING: usize = 4096;
/// Docks reading within this of each other get the same result.
const CACHE: Duration = Duration::from_millis(20);
/// How often the stream checks it is still on the output it should be on.
const REBIND: Duration = Duration::from_secs(5);
/// A changed `wanted` rebinds at most this often (so two docks asking differently cannot
/// reopen the stream on every call).
const SWITCH: Duration = Duration::from_secs(1);
/// Wait after a failure before trying again.
const BACKOFF: Duration = Duration::from_secs(5);
/// Wait after the device went away (often a default switch) before rebinding.
const INVALIDATED_RETRY: Duration = Duration::from_millis(500);
/// No packets for this long means nothing is playing.
const STALE: Duration = Duration::from_millis(150);
/// Packets drained per call at most (a packet is ~10 ms; the buffer holds ~1 s).
const MAX_PACKETS: usize = 128;
/// Requested shared buffer, 100 ns units: 1 s, so a 500 ms gap between reads loses nothing.
const BUFFER_HNS: i64 = 10_000_000;

thread_local! {
    static SHARED: RefCell<Shared> = RefCell::default();
}

struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    fmt: Format,
    id: String,
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

#[derive(Default)]
struct Shared {
    users: usize,
    enumerator: Option<IMMDeviceEnumerator>,
    stream: Option<Stream>,
    filters: Filters,
    filters_rate: u32,
    ring: Ring,
    /// The output asked for at the last bind.
    wanted: String,
    /// When the device choice was last looked at.
    checked: Option<Instant>,
    retry_at: Option<Instant>,
    /// When frames last arrived.
    heard: Option<Instant>,
    cache: Option<(Instant, Option<Levels>)>,
}

impl Shared {
    fn read(&mut self, wanted: &str, now: Instant) -> Option<Levels> {
        if let Some((t, v)) = self.cache {
            if wanted == self.wanted && now.duration_since(t) < CACHE {
                return v;
            }
        }
        let v = self.measure(wanted, now);
        self.cache = Some((now, v));
        v
    }

    fn measure(&mut self, wanted: &str, now: Instant) -> Option<Levels> {
        if self.stream.is_none() {
            if self.retry_at.is_some_and(|t| now < t) {
                return None;
            }
            self.bind(wanted, now);
        } else {
            let since = self.checked.map_or(Duration::MAX, |t| now.duration_since(t));
            if since >= REBIND || (wanted != self.wanted && since >= SWITCH) {
                self.bind(wanted, now);
            }
        }
        let stream = self.stream.as_ref()?;
        match drain(stream, &mut self.ring) {
            Ok(frames) => {
                if frames > 0 {
                    self.heard = Some(now);
                } else if self.heard.is_none_or(|t| now.duration_since(t) > STALE) {
                    self.ring.clear();
                    return Some(Levels::default());
                }
                let (a, b) = self.ring.slices();
                Some(analyze(a, b, &self.filters))
            }
            Err(e) => {
                let wait = if e.code() == AUDCLNT_E_DEVICE_INVALIDATED { INVALIDATED_RETRY } else { BACKOFF };
                self.drop_stream();
                self.retry_at = Some(now + wait);
                None
            }
        }
    }

    /// Makes sure the stream is on the output `wanted` resolves to (reopening only when that
    /// is a different device). On failure the stream is gone and retries wait `BACKOFF`.
    fn bind(&mut self, wanted: &str, now: Instant) {
        self.checked = Some(now);
        wanted.clone_into(&mut self.wanted);
        if self.enumerator.is_none() {
            self.enumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() };
        }
        let Some((device, id)) = self.enumerator.as_ref().and_then(|en| resolve(en, wanted)) else {
            return self.fail(now);
        };
        if self.stream.as_ref().is_some_and(|s| s.id == id) {
            return;
        }
        self.drop_stream();
        match open_stream(&device, id) {
            Some(s) => {
                if s.fmt.rate != self.filters_rate {
                    self.filters = filter_bank(s.fmt.rate as f64);
                    self.filters_rate = s.fmt.rate;
                }
                self.stream = Some(s);
                self.retry_at = None;
            }
            None => self.fail(now),
        }
    }

    fn fail(&mut self, now: Instant) {
        self.drop_stream();
        self.retry_at = Some(now + BACKOFF);
    }

    fn drop_stream(&mut self) {
        self.stream = None;
        self.ring.clear();
        self.heard = None;
    }

    /// The last listener left: stop capturing and forget everything heard.
    fn release(&mut self) {
        self.drop_stream();
        self.enumerator = None;
        self.cache = None;
        self.checked = None;
        self.retry_at = None;
        self.wanted.clear();
    }
}

/// The active output with id `wanted`, else the default render device, with its id.
fn resolve(en: &IMMDeviceEnumerator, wanted: &str) -> Option<(IMMDevice, String)> {
    unsafe {
        let chosen = (!wanted.is_empty())
            .then(|| {
                let id: Vec<u16> = wanted.encode_utf16().chain(std::iter::once(0)).collect();
                en.GetDevice(PCWSTR(id.as_ptr())).ok()
            })
            .flatten()
            .filter(|d| d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE) && super::audio::is_output(d));
        let device = match chosen {
            Some(d) => d,
            None => en.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?,
        };
        let p = device.GetId().ok()?;
        let id = p.to_string();
        CoTaskMemFree(Some(p.0 as *const _));
        Some((device, id.ok()?))
    }
}

fn open_stream(device: &IMMDevice, id: String) -> Option<Stream> {
    unsafe {
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).ok()?;
        let mix = client.GetMixFormat().ok()?;
        if mix.is_null() {
            return None;
        }
        let fmt = read_mix(mix);
        let init = fmt.is_some()
            && client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, BUFFER_HNS, 0, mix, None).is_ok();
        CoTaskMemFree(Some(mix as *const _));
        let fmt = fmt?;
        if !init {
            return None;
        }
        let capture: IAudioCaptureClient = client.GetService().ok()?;
        client.Start().ok()?;
        Some(Stream { client, capture, fmt, id })
    }
}

/// Reads the mix format WASAPI returned.
///
/// Safety: `p` is non-null and points to the WAVEFORMATEX from `GetMixFormat`, which is
/// allocated with `cbSize` extra bytes after the header.
unsafe fn read_mix(p: *const WAVEFORMATEX) -> Option<Format> {
    // The struct is packed(1): copy it out unaligned rather than referencing it.
    let wf = unsafe { std::ptr::read_unaligned(p) };
    let ext_extra = std::mem::size_of::<WAVEFORMATEXTENSIBLE>() - std::mem::size_of::<WAVEFORMATEX>();
    let sub = (wf.wFormatTag == TAG_EXTENSIBLE && wf.cbSize as usize >= ext_extra)
        .then(|| unsafe { std::ptr::read_unaligned(p as *const WAVEFORMATEXTENSIBLE) }.SubFormat);
    parse_format(&RawFormat {
        tag: wf.wFormatTag,
        channels: wf.nChannels,
        rate: wf.nSamplesPerSec,
        block_align: wf.nBlockAlign,
        bits: wf.wBitsPerSample,
        sub,
    })
}

/// Drains the queued packets into the ring; the number of frames read.
fn drain(stream: &Stream, ring: &mut Ring) -> windows::core::Result<usize> {
    let mut total = 0usize;
    for _ in 0..MAX_PACKETS {
        let (mut frames, mut flags) = (0u32, 0u32);
        unsafe {
            if stream.capture.GetNextPacketSize()? == 0 {
                break;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            stream.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
            match (frames as usize).checked_mul(stream.fmt.block_align) {
                Some(len) if !silent && !data.is_null() => {
                    // GetBuffer hands out `frames` whole frames of the format the stream was
                    // initialised with, i.e. frames * nBlockAlign readable bytes, valid until
                    // ReleaseBuffer. The slice does not outlive this arm.
                    let bytes = std::slice::from_raw_parts(data, len);
                    push_bytes(ring, bytes, &stream.fmt);
                }
                _ => ring.push_zeros(frames as usize),
            }
            stream.capture.ReleaseBuffer(frames)?;
        }
        total += frames as usize;
    }
    Ok(total)
}

// --- sample formats -----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sample {
    U8,
    I16,
    I24,
    /// Also 24-bit samples in 32-bit containers (left-justified).
    I32,
    F32,
    F64,
}

impl Sample {
    fn size(self) -> usize {
        match self {
            Sample::U8 => 1,
            Sample::I16 => 2,
            Sample::I24 => 3,
            Sample::I32 | Sample::F32 => 4,
            Sample::F64 => 8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Format {
    sample: Sample,
    channels: usize,
    /// Bytes per frame; always `channels * sample.size()`.
    block_align: usize,
    rate: u32,
}

const TAG_PCM: u16 = 1;
const TAG_FLOAT: u16 = 3;
const TAG_EXTENSIBLE: u16 = 0xFFFE;
/// KSDATAFORMAT_SUBTYPE_PCM and KSDATAFORMAT_SUBTYPE_IEEE_FLOAT.
const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const SUBTYPE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

/// The header fields of a WAVEFORMATEX / WAVEFORMATEXTENSIBLE.
struct RawFormat {
    tag: u16,
    channels: u16,
    rate: u32,
    block_align: u16,
    /// Container bits per sample.
    bits: u16,
    /// SubFormat, for WAVE_FORMAT_EXTENSIBLE.
    sub: Option<GUID>,
}

/// A format the converter can read safely, or None.
fn parse_format(r: &RawFormat) -> Option<Format> {
    let float = match r.tag {
        TAG_PCM => false,
        TAG_FLOAT => true,
        TAG_EXTENSIBLE => match r.sub? {
            s if s == SUBTYPE_PCM => false,
            s if s == SUBTYPE_FLOAT => true,
            _ => return None,
        },
        _ => return None,
    };
    let sample = match (float, r.bits) {
        (false, 8) => Sample::U8,
        (false, 16) => Sample::I16,
        (false, 24) => Sample::I24,
        (false, 32) => Sample::I32,
        (true, 32) => Sample::F32,
        (true, 64) => Sample::F64,
        _ => return None,
    };
    let channels = r.channels as usize;
    let block_align = r.block_align as usize;
    let valid = (1..=64).contains(&channels)
        && (8_000..=768_000).contains(&r.rate)
        && block_align == channels * sample.size();
    valid.then_some(Format { sample, channels, block_align, rate: r.rate })
}

/// One sample as -1..1 (`s` is exactly `kind.size()` bytes, little-endian). Non-finite
/// floats read as 0.
fn decode(s: &[u8], kind: Sample) -> f32 {
    let v = match (kind, s) {
        (Sample::U8, [a]) => (*a as f32 - 128.0) / 128.0,
        (Sample::I16, [a, b]) => i16::from_le_bytes([*a, *b]) as f32 / 32_768.0,
        (Sample::I24, [a, b, c]) => i32::from_le_bytes([0, *a, *b, *c]) as f32 / 2_147_483_648.0,
        (Sample::I32, [a, b, c, d]) => i32::from_le_bytes([*a, *b, *c, *d]) as f32 / 2_147_483_648.0,
        (Sample::F32, [a, b, c, d]) => f32::from_le_bytes([*a, *b, *c, *d]),
        (Sample::F64, s) if s.len() == 8 => {
            let mut x = [0u8; 8];
            x.copy_from_slice(s);
            f64::from_le_bytes(x) as f32
        }
        _ => 0.0,
    };
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

/// One frame mixed down to mono (the mean of its channels).
fn frame_mono(frame: &[u8], fmt: &Format) -> f32 {
    let size = fmt.sample.size();
    let Some(used) = frame.get(..fmt.channels * size) else { return 0.0 };
    let sum: f32 = used.chunks_exact(size).map(|s| decode(s, fmt.sample)).sum();
    sum / fmt.channels as f32
}

/// Appends the whole frames in `bytes` to the ring as mono (only the last `RING` matter, so
/// earlier ones are skipped); a trailing partial frame is ignored. Frames pushed.
fn push_bytes(ring: &mut Ring, bytes: &[u8], fmt: &Format) -> usize {
    if fmt.block_align == 0 {
        return 0;
    }
    let frames = bytes.chunks_exact(fmt.block_align);
    let skip = frames.len().saturating_sub(RING);
    let mut n = 0;
    for f in frames.skip(skip) {
        ring.push(frame_mono(f, fmt));
        n += 1;
    }
    n
}

struct Ring {
    buf: [f32; RING],
    /// Next slot to write; also the oldest sample.
    pos: usize,
}

impl Default for Ring {
    fn default() -> Ring {
        Ring { buf: [0.0; RING], pos: 0 }
    }
}

impl Ring {
    fn push(&mut self, v: f32) {
        self.buf[self.pos] = v;
        self.pos = (self.pos + 1) % RING;
    }

    fn push_zeros(&mut self, n: usize) {
        for _ in 0..n.min(RING) {
            self.push(0.0);
        }
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
    }

    /// Oldest to newest, as two runs.
    fn slices(&self) -> (&[f32], &[f32]) {
        (&self.buf[self.pos..], &self.buf[..self.pos])
    }
}

// --- analysis -----------------------------------------------------------------------------

const FILTERS: usize = BANDS + 2;
const BASS: (f64, f64) = (40.0, 160.0);
const TREBLE: (f64, f64) = (4_000.0, 12_000.0);
const BANDS_LO: f64 = 60.0;
const BANDS_HI: f64 = 12_000.0;

/// A band-pass biquad (RBJ, 0 dB peak gain; b1 is 0), normalised by a0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Biquad {
    b0: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

/// Bass, treble, then the bands low to high.
type Filters = [Biquad; FILTERS];

fn bandpass(lo: f64, hi: f64, rate: f64) -> Biquad {
    // Keep the band below Nyquist on low sample rates.
    let hi = hi.min(rate * 0.45);
    let lo = lo.min(hi * 0.5).max(1.0);
    let f0 = (lo * hi).sqrt();
    let q = f0 / (hi - lo);
    let w0 = std::f64::consts::TAU * f0 / rate;
    let alpha = w0.sin() / (2.0 * q);
    let a0 = 1.0 + alpha;
    Biquad { b0: alpha / a0, b2: -alpha / a0, a1: -2.0 * w0.cos() / a0, a2: (1.0 - alpha) / a0 }
}

fn band_edges() -> [f64; BANDS + 1] {
    let ratio = BANDS_HI / BANDS_LO;
    std::array::from_fn(|i| BANDS_LO * ratio.powf(i as f64 / BANDS as f64))
}

fn filter_bank(rate: f64) -> Filters {
    let edges = band_edges();
    std::array::from_fn(|k| match k {
        0 => bandpass(BASS.0, BASS.1, rate),
        1 => bandpass(TREBLE.0, TREBLE.1, rate),
        _ => bandpass(edges[k - 2], edges[k - 1], rate),
    })
}

/// Levels of the mono signal `a` followed by `b` (oldest first). The first half settles the
/// filters; each level is the RMS of the second half × √2, so a full-scale sine at a band's
/// centre reads about 1.0. No allocation.
fn analyze(a: &[f32], b: &[f32], filters: &Filters) -> Levels {
    let total = a.len() + b.len();
    let warm = total / 2;
    let mut state = [[0.0f64; 4]; FILTERS]; // x1, x2, y1, y2
    let mut sum = [0.0f64; FILTERS];
    for (i, &x) in a.iter().chain(b).enumerate() {
        let x = x as f64;
        for (k, f) in filters.iter().enumerate() {
            let [x1, x2, y1, y2] = state[k];
            let y = f.b0 * x + f.b2 * x2 - f.a1 * y1 - f.a2 * y2;
            state[k] = [x, x1, y, y1];
            if i >= warm {
                sum[k] += y * y;
            }
        }
    }
    let n = (total - warm).max(1) as f64;
    let level = |k: usize| {
        let v = (2.0 * sum[k] / n).sqrt();
        if v.is_finite() {
            v.min(1.0) as f32
        } else {
            0.0
        }
    };
    Levels { bass: level(0), treble: level(1), bands: std::array::from_fn(|i| level(i + 2)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn sine(freq: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (std::f64::consts::TAU * freq * i as f64 / RATE).sin() as f32).collect()
    }

    fn levels_of(freq: f64) -> Levels {
        analyze(&sine(freq, RING), &[], &filter_bank(RATE))
    }

    #[test]
    fn bass_sine_lights_bass_not_treble() {
        let l = levels_of(100.0);
        assert!(l.bass > 0.85, "{l:?}");
        assert!(l.treble < 0.05, "{l:?}");
        assert!(l.bands[0] > 0.8, "{l:?}");
        assert!(l.bands[BANDS - 1] < 0.05, "{l:?}");
    }

    #[test]
    fn treble_sine_lights_treble_not_bass() {
        let l = levels_of(8_000.0);
        assert!(l.treble > 0.85, "{l:?}");
        assert!(l.bass < 0.05, "{l:?}");
        assert!(l.bands[BANDS - 1] > 0.85, "{l:?}");
        assert!(l.bands[0] < 0.05, "{l:?}");
    }

    #[test]
    fn a_full_scale_sine_at_each_band_centre_reads_about_one() {
        let e = band_edges();
        for i in 0..BANDS {
            let l = levels_of((e[i] * e[i + 1]).sqrt());
            assert!((0.85..=1.0).contains(&l.bands[i]), "band {i}: {l:?}");
            for (j, &v) in l.bands.iter().enumerate() {
                if j.abs_diff(i) >= 3 {
                    assert!(v < 0.25, "band {i} leaks into {j}: {l:?}");
                }
            }
        }
    }

    #[test]
    fn silence_reads_zero() {
        assert_eq!(analyze(&[0.0; RING], &[], &filter_bank(RATE)), Levels::default());
        assert_eq!(analyze(&[], &[], &filter_bank(RATE)), Levels::default());
    }

    #[test]
    fn split_ring_matches_contiguous() {
        let s = sine(440.0, RING);
        let f = filter_bank(RATE);
        assert_eq!(analyze(&s[..1000], &s[1000..], &f), analyze(&s, &[], &f));
    }

    #[test]
    fn low_sample_rates_stay_finite() {
        for rate in [8_000.0, 22_050.0, 44_100.0, 192_000.0] {
            let f = filter_bank(rate);
            let s: Vec<f32> = (0..RING).map(|i| ((i * 7919) % 200) as f32 / 100.0 - 1.0).collect();
            let l = analyze(&s, &[], &f);
            for v in [l.bass, l.treble].iter().chain(&l.bands) {
                assert!(v.is_finite() && (0.0..=1.0).contains(v), "{rate}: {l:?}");
            }
        }
    }

    fn fmt(tag: u16, channels: u16, bits: u16, sub: Option<GUID>) -> Option<Format> {
        parse_format(&RawFormat { tag, channels, rate: 48_000, block_align: channels * bits / 8, bits, sub })
    }

    #[test]
    fn formats_parse_and_reject() {
        assert_eq!(fmt(TAG_FLOAT, 2, 32, None).map(|f| f.sample), Some(Sample::F32));
        assert_eq!(fmt(TAG_FLOAT, 2, 64, None).map(|f| f.sample), Some(Sample::F64));
        assert_eq!(fmt(TAG_PCM, 2, 16, None).map(|f| f.sample), Some(Sample::I16));
        assert_eq!(fmt(TAG_PCM, 6, 24, None).map(|f| f.sample), Some(Sample::I24));
        assert_eq!(fmt(TAG_PCM, 1, 8, None).map(|f| f.sample), Some(Sample::U8));
        assert_eq!(fmt(TAG_EXTENSIBLE, 8, 32, Some(SUBTYPE_FLOAT)).map(|f| f.sample), Some(Sample::F32));
        assert_eq!(fmt(TAG_EXTENSIBLE, 2, 32, Some(SUBTYPE_PCM)).map(|f| f.sample), Some(Sample::I32));
        assert_eq!(fmt(TAG_EXTENSIBLE, 2, 32, None), None);
        assert_eq!(fmt(TAG_EXTENSIBLE, 2, 32, Some(GUID::zeroed())), None);
        assert_eq!(fmt(0x55, 2, 16, None), None); // MP3
        assert_eq!(fmt(TAG_PCM, 2, 12, None), None);
        assert_eq!(fmt(TAG_FLOAT, 2, 16, None), None);
        assert_eq!(fmt(TAG_PCM, 0, 16, None), None);
        let raw = |block_align, rate| RawFormat { tag: TAG_PCM, channels: 2, rate, block_align, bits: 16, sub: None };
        assert_eq!(parse_format(&raw(3, 48_000)), None);
        assert_eq!(parse_format(&raw(8, 48_000)), None);
        assert_eq!(parse_format(&raw(0, 48_000)), None);
        assert_eq!(parse_format(&raw(4, 0)), None);
        assert_eq!(parse_format(&raw(4, 48_000)).map(|f| (f.channels, f.block_align)), Some((2, 4)));
    }

    fn mono_of(bytes: &[u8], f: Format) -> Vec<f32> {
        let mut ring = Ring::default();
        let n = push_bytes(&mut ring, bytes, &f);
        let (a, b) = ring.slices();
        a.iter().chain(b).copied().skip(RING - n).collect()
    }

    #[test]
    fn each_sample_format_converts() {
        let f = |t, c, b| fmt(t, c, b, None).unwrap();
        let fl: Vec<u8> = [0.5f32, -0.25].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(mono_of(&fl, f(TAG_FLOAT, 1, 32)), [0.5, -0.25]);
        let d: Vec<u8> = [0.5f64, -1.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(mono_of(&d, f(TAG_FLOAT, 1, 64)), [0.5, -1.0]);
        let i16s: Vec<u8> = [i16::MIN, 16_384, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(mono_of(&i16s, f(TAG_PCM, 1, 16)), [-1.0, 0.5, 0.0]);
        // 24-bit: 0x400000 = 0.5, 0x800000 = -1.
        assert_eq!(mono_of(&[0, 0, 0x40, 0, 0, 0x80], f(TAG_PCM, 1, 24)), [0.5, -1.0]);
        let i32s: Vec<u8> = [i32::MIN, 1 << 30].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(mono_of(&i32s, f(TAG_PCM, 1, 32)), [-1.0, 0.5]);
        assert_eq!(mono_of(&[0, 128, 192], f(TAG_PCM, 1, 8)), [-1.0, 0.0, 0.5]);
        let bad: Vec<u8> = [f32::NAN, f32::INFINITY].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(mono_of(&bad, f(TAG_FLOAT, 1, 32)), [0.0, 0.0]);
    }

    #[test]
    fn channels_are_averaged() {
        let st: Vec<u8> = [1.0f32, 0.0, 0.5, 0.5].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(mono_of(&st, fmt(TAG_FLOAT, 2, 32, None).unwrap()), [0.5, 0.5]);
        let six: Vec<u8> = [0.6f32; 6].iter().flat_map(|v| v.to_le_bytes()).collect();
        let m = mono_of(&six, fmt(TAG_EXTENSIBLE, 6, 32, Some(SUBTYPE_FLOAT)).unwrap());
        assert!(m.len() == 1 && (m[0] - 0.6).abs() < 1e-6);
    }

    #[test]
    fn short_and_misaligned_input_is_safe() {
        let f = fmt(TAG_FLOAT, 2, 32, None).unwrap();
        let mut ring = Ring::default();
        assert_eq!(push_bytes(&mut ring, &[], &f), 0);
        assert_eq!(push_bytes(&mut ring, &[1, 2, 3], &f), 0);
        assert_eq!(push_bytes(&mut ring, &[0; 13], &f), 1);
        // A hand-made format whose block is too short for its channels reads zeros.
        let odd = Format { sample: Sample::F32, channels: 4, block_align: 6, rate: 48_000 };
        assert_eq!(push_bytes(&mut ring, &[0xFF; 12], &odd), 2);
        assert_eq!(push_bytes(&mut ring, &[0xFF; 12], &Format { block_align: 0, ..odd }), 0);
        assert_eq!(decode(&[1, 2], Sample::F32), 0.0);
    }

    #[test]
    fn ring_keeps_the_newest_in_order() {
        let mut ring = Ring::default();
        let f = fmt(TAG_PCM, 1, 16, None).unwrap();
        let n = RING + 100;
        let bytes: Vec<u8> = (0..n).flat_map(|i| ((i % 30_000) as i16).to_le_bytes()).collect();
        assert_eq!(push_bytes(&mut ring, &bytes, &f), RING);
        ring.push(0.25);
        let (a, b) = ring.slices();
        let all: Vec<f32> = a.iter().chain(b).copied().collect();
        assert_eq!(all.len(), RING);
        assert_eq!(*all.last().unwrap(), 0.25);
        assert_eq!(all[RING - 2], ((n - 1) % 30_000) as f32 / 32_768.0);
        ring.push_zeros(usize::MAX);
        ring.clear();
        assert!(ring.buf.iter().all(|&v| v == 0.0) && ring.pos == 0);
    }

    #[test]
    fn creating_a_listener_starts_nothing() {
        let l = Listener::default();
        SHARED.with(|s| {
            let s = s.borrow();
            assert_eq!(s.users, 0);
            assert!(s.stream.is_none() && s.enumerator.is_none());
        });
        drop(l);
        SHARED.with(|s| assert_eq!(s.borrow().users, 0));
    }

    /// Needs a real output device. Prints nothing about the sound.
    #[test]
    #[ignore]
    fn hardware_listener_reads_finite_levels() {
        crate::sensors::audio::mta();
        let mut a = Listener::default();
        let mut b = Listener::default();
        let mut got = 0;
        for _ in 0..10 {
            for l in [&mut a, &mut b] {
                if let Some(v) = l.read("") {
                    got += 1;
                    for x in [v.bass, v.treble].iter().chain(&v.bands) {
                        assert!(x.is_finite() && (0.0..=1.0).contains(x));
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        assert!(got > 0, "no capture");
        SHARED.with(|s| assert!(s.borrow().stream.is_some()));
        drop(a);
        SHARED.with(|s| assert_eq!(s.borrow().users, 1));
        drop(b);
        SHARED.with(|s| {
            let s = s.borrow();
            assert!(s.stream.is_none() && s.users == 0 && s.ring.buf.iter().all(|&v| v == 0.0));
        });
    }
}
