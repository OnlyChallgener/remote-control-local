//! Linux desktop codecs. One complete Annex B access unit per wire frame.
//! All FFmpeg struct layout and buffer ownership stay inside ffmpeg.c.

use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr::{self, NonNull},
    slice,
    sync::{Mutex, OnceLock},
};

use anyhow::{Result, anyhow, bail, ensure};

use crate::host::Frame;

unsafe extern "C" {
    fn rc_codec_open(out: *mut *mut c_void, w: i32, h: i32, fps: i32, bps: i32) -> c_int;
    fn rc_codec_open_ex(out: *mut *mut c_void, backend: c_int, device: *const c_char,
                        w: i32, h: i32, fps: i32, bps: i32) -> c_int;
    fn rc_codec_has_encoder(backend: c_int) -> c_int;
    fn rc_codec_free(c: *mut c_void);
    fn rc_codec_bitrate(c: *mut c_void, bps: i32);
    fn rc_codec_encode(
        c: *mut c_void, pixels: *const u8, w: i32, h: i32, stride: i32,
        force_idr: i32, bytes: *mut *const u8, key: *mut i32,
    ) -> c_int;
    fn rc_codec_decode(
        c: *mut c_void, bytes: *const u8, len: i32, w: *mut i32, h: *mut i32, full: *mut i32,
    ) -> c_int;
    fn rc_codec_copy(c: *mut c_void, y: *mut u8, u: *mut u8, v: *mut u8);
    fn rc_codec_has_x264() -> c_int;
    fn rc_codec_strerror(error: c_int, message: *mut c_char, len: usize) -> c_int;
}

fn check(operation: &str, status: i32) -> Result<i32> {
    if status < 0 {
        let mut message = [0; 128];
        // rc_codec_strerror writes a terminated string, including for unknown errors.
        let text = unsafe {
            rc_codec_strerror(status, message.as_mut_ptr(), message.len());
            CStr::from_ptr(message.as_ptr()).to_string_lossy()
        };
        bail!("FFmpeg {operation}: {text} ({status})");
    }
    Ok(status)
}

struct Handle(NonNull<c_void>);

// These codecs have no UI thread affinity. The handle is uniquely owned, never
// shared; all access to frames and packets is through &mut Encoder/Decoder.
unsafe impl Send for Handle {}

impl Handle {
    fn open(w: u32, h: u32, fps: u32, bps: u32) -> Result<Self> {
        let mut raw = ptr::null_mut();
        let status = unsafe { rc_codec_open(&mut raw, w as i32, h as i32, fps as i32, bps as i32) };
        check(if w == 0 { "open h264" } else { "open libx264" }, status)?;
        Ok(Self(NonNull::new(raw).expect("rc_codec_open returned success without a codec")))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { rc_codec_free(self.0.as_ptr()) }
    }
}

fn dimensions(w: u32, h: u32) -> Result<()> {
    ensure!((1..=8192).contains(&w) && (1..=8192).contains(&h) && w * h <= 8192 * 4320,
            "unsupported video dimensions {w}x{h}");
    Ok(())
}

fn bitrate(bps: u32) -> Result<i32> {
    ensure!((1000..=i32::MAX as u32).contains(&bps), "invalid video bitrate: {bps} bps");
    Ok(bps as i32)
}

pub struct Encoded {
    pub data: Vec<u8>,
    pub key: bool,
}

// Discriminants match the private FFmpeg shim.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend { VaapiHevc = 2, VaapiH264 = 1, NvencHevc = 4, NvencH264 = 3, X264 = 0 }

impl Backend {
    pub fn is_hw(self) -> bool { self != Self::X264 }
    pub fn is_hevc(self) -> bool { matches!(self, Self::VaapiHevc | Self::NvencHevc) }
    pub fn supports_dynamic_bitrate(self) -> bool {
        !matches!(self, Self::VaapiHevc | Self::VaapiH264)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::VaapiHevc => "Linux VA-API HEVC",
            Self::VaapiH264 => "Linux VA-API H.264",
            Self::NvencHevc => "Linux NVENC HEVC",
            Self::NvencH264 => "Linux NVENC H.264",
            Self::X264 => "Linux FFmpeg H.264",
        }
    }
}

fn render_nodes() -> Vec<String> {
    let entries = match std::fs::read_dir("/dev/dri") {
        Ok(entries) => entries,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound { crate::log!("reading /dev/dri: {e}"); }
            return Vec::new();
        }
    };
    let mut nodes = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => { crate::log!("reading /dev/dri entry: {e}"); continue; }
        };
        let name = entry.file_name();
        let Some(n) = name.to_str().and_then(|s| s.strip_prefix("renderD")) else { continue };
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) { continue; }
        let path = format!("/dev/dri/renderD{n}");
        let c = CString::new(path.as_str()).expect("numeric render node");
        if unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::W_OK) } == 0 { nodes.push(path); }
    }
    nodes.sort_unstable();
    nodes
}

fn encoder_mode() -> Result<String> {
    match std::env::var("RC_LINUX_ENCODER") {
        Ok(mode) => {
            let trimmed = mode.trim();
            Ok(if trimmed.is_empty() { "x264".into() } else { trimmed.to_ascii_lowercase() })
        }
        Err(std::env::VarError::NotPresent) => Ok("x264".into()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(feature = "wayland-host")]
pub fn hw_requested() -> bool {
    matches!(encoder_mode().as_deref(), Ok("auto" | "vaapi" | "nvenc"))
}

fn candidates(allow_hevc: bool) -> Result<Vec<(Backend, String)>> {
    use Backend::*;
    let mode = encoder_mode()?;
    let (va, nv, sw) = match mode.as_str() {
        "auto" => (true, true, true),
        "vaapi" => (true, false, false),
        "nvenc" => (false, true, false),
        "x264" | "sw" | "cpu" => (false, false, true),
        _ => bail!("invalid RC_LINUX_ENCODER: {mode}"),
    };
    let nodes = if va { render_nodes() } else { Vec::new() };
    let mut choices = Vec::new();
    for (va_codec, nv_codec) in [(VaapiHevc, NvencHevc), (VaapiH264, NvencH264)] {
        if va_codec.is_hevc() && !allow_hevc { continue; }
        choices.extend(nodes.iter().cloned().map(|node| (va_codec, node)));
        if nv { choices.push((nv_codec, String::new())); }
    }
    if sw { choices.push((X264, String::new())); }
    Ok(choices)
}

// Three- and four-byte start codes both end in 00 00 01. Trailing zeros
// before the next prefix do not count as a NAL payload.
fn annex_b_key(data: &[u8], hevc: bool) -> bool {
    let mut starts = data.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1])
        .map(|(i, _)| i).peekable();
    let Some(&first) = starts.peek() else { return false };
    if data[..first].iter().any(|&v| v != 0) { return false; }
    let mut types = 0u64;
    while let Some(i) = starts.next() {
        let nal = &data[i + 3..starts.peek().copied().unwrap_or(data.len())];
        let header_len = if hevc { 2 } else { 1 };
        if nal.len() <= header_len || nal[0] & 0x80 != 0 || (hevc && nal[1] & 7 == 0)
            || !nal[header_len..].iter().any(|&b| b != 0) { return false; }
        let ty = if hevc { (nal[0] >> 1) & 63 } else { nal[0] & 31 };
        types |= 1u64 << ty;
    }
    let has = |n: u8| types & (1u64 << n) != 0;
    if hevc { has(32) && has(33) && has(34) && (has(19) || has(20)) }
    else { has(7) && has(8) && has(5) }
}

fn probe(backend: Backend, device: &str) -> Result<()> {
    ensure!(unsafe { rc_codec_has_encoder(backend as c_int) } > 0, "encoder not installed");
    let mut enc = Encoder::open(backend, device, 640, 360, 30, 1_000_000)?;
    let frame = Frame { width: 640, height: 360, stride: 640 * 4, bgra: vec![0; 640 * 360 * 4] };
    let packet = enc.encode(&frame)?;
    ensure!(annex_b_key(&packet.data, backend.is_hevc()), "missing Annex B headers or IDR");
    if !backend.is_hevc() {
        let picture = Decoder::new()?.decode(&packet.data)?
            .ok_or_else(|| anyhow!("probe IDR did not decode"))?;
        ensure!((picture.width, picture.height) == (640, 360), "wrong probe dimensions");
    }
    Ok(())
}

fn probed(backend: Backend, device: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<(u8, String), bool>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Mutex::default).lock().expect("encoder probe cache poisoned");
    *cache.entry((backend as u8, device.to_owned())).or_insert_with(|| {
        match probe(backend, device) {
            Ok(()) => true,
            Err(e) => { crate::log!("{} {device} probe: {e:#}", backend.label()); false }
        }
    })
}

pub fn hw_available(allow_hevc: bool) -> bool {
    match candidates(allow_hevc) {
        Ok(choices) => choices.into_iter().any(|(b, d)| b.is_hw() && probed(b, &d)),
        Err(e) => { crate::log!("encoder selection: {e}"); false }
    }
}

pub struct Encoder {
    backend: Backend,
    codec: Handle,
    force_idr: bool,
    padded: Vec<u8>,
}

impl Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bps: u32) -> Result<Self> {
        Self::validate(width, height, fps, bps)?;
        Self::open(Backend::X264, "", width, height, fps, bps)
    }

    fn validate(width: u32, height: u32, fps: u32, bps: u32) -> Result<()> {
        dimensions(width, height)?;
        ensure!(width >= 16 && height >= 16 && (width | height) & 1 == 0, "4:2:0 requires even dimensions >= 16");
        ensure!((1..=240).contains(&fps), "invalid frame rate: {fps}");
        bitrate(bps)?;
        Ok(())
    }

    fn open(backend: Backend, device: &str, width: u32, height: u32, fps: u32, bps: u32) -> Result<Self> {
        let codec = if backend == Backend::X264 {
            Handle::open(width, height, fps, bps)?
        } else {
            let device = CString::new(device)?;
            let name = if device.is_empty() { ptr::null() } else { device.as_ptr() };
            let mut raw = ptr::null_mut();
            check(backend.label(), unsafe {
                rc_codec_open_ex(&mut raw, backend as c_int, name, width as i32, height as i32, fps as i32, bps as i32)
            })?;
            Handle(NonNull::new(raw).expect("rc_codec_open_ex returned success without a codec"))
        };
        Ok(Self { backend, codec, force_idr: true, padded: Vec::new() })
    }

    pub fn open_auto(width: u32, height: u32, fps: u32, bps: u32, allow_hevc: bool) -> Result<Self> {
        Self::validate(width, height, fps, bps)?;
        let mut last = anyhow!("no usable encoder for RC_LINUX_ENCODER");
        for (backend, device) in candidates(allow_hevc)? {
            if backend.is_hw() && !probed(backend, &device) { continue; }
            // A real-size open can still fail; don't poison the small-probe cache.
            match Self::open(backend, &device, width, height, fps, bps) {
                Ok(enc) => return Ok(enc),
                Err(e) => {
                    crate::log!("{} {device} open at {width}x{height}: {e:#}", backend.label());
                    last = e;
                }
            }
        }
        Err(last)
    }

    pub fn backend(&self) -> Backend { self.backend }
    pub fn is_hw(&self) -> bool { self.backend.is_hw() }
    pub fn is_hevc(&self) -> bool { self.backend.is_hevc() }
    pub fn label(&self) -> &'static str { self.backend.label() }

    /// Change the ABR target on the next frame. Actual encoded sizes depend on content.
    pub fn set_bitrate(&mut self, bps: u32) -> Result<()> {
        ensure!(self.backend.supports_dynamic_bitrate(), "{} requires reopening for bitrate changes", self.label());
        unsafe { rc_codec_bitrate(self.codec.0.as_ptr(), bitrate(bps)?) };
        Ok(())
    }

    pub fn request_key(&mut self) {
        self.force_idr = true;
    }

    pub fn encode(&mut self, frame: &Frame) -> Result<Encoded> {
        let Frame { width, height, stride, bgra } = frame;
        dimensions(*width, *height)?;
        let row = *width as usize * 4;
        ensure!(*stride >= row && *stride <= i32::MAX as usize, "invalid BGRA stride");
        let end = (*height as usize - 1)
            .checked_mul(*stride)
            .and_then(|v| v.checked_add(row))
            .ok_or_else(|| anyhow!("BGRA frame dimensions overflow"))?;
        let padded_len = end.checked_add(16).ok_or_else(|| anyhow!("BGRA frame size overflow"))?;
        ensure!(end <= bgra.len(), "truncated BGRA frame");
        // swscale may read 16 bytes past the final row. Normal capture supplies
        // this padding; a tightly allocated input must never be read out of bounds.
        let pixels = if bgra.len() >= padded_len {
            bgra.as_ptr()
        } else {
            self.padded.clear();
            self.padded.extend_from_slice(&bgra[..end]);
            self.padded.resize(padded_len, 0);
            self.padded.as_ptr()
        };
        let mut bytes = ptr::null();
        let mut key = 0;
        let len = check(self.label(), unsafe {
            rc_codec_encode(self.codec.0.as_ptr(), pixels, *width as i32, *height as i32,
                            *stride as i32, self.force_idr.into(), &mut bytes, &mut key)
        })?;
        ensure!(len > 0 && !bytes.is_null(), "empty video packet");
        ensure!(!self.force_idr || key != 0, "encoder did not honor the IDR request");
        self.force_idr = false;
        // Packet storage belongs to the handle until the next encode or Drop.
        let data = unsafe { slice::from_raw_parts(bytes, len as usize) }.to_vec();
        Ok(Encoded { data, key: key != 0 })
    }
}

#[repr(C)]
struct RawPicture {
    frame: *mut c_void,
    free_fn: Option<unsafe extern "C" fn(*mut c_void)>,
    data: [*const u8; 3],
    linesize: [c_int; 3],
}

/// Owned decoded I420 AVFrame with direct plane pointers and linesizes (zero-copy).
pub struct Picture {
    frame: NonNull<c_void>,
    free_fn: unsafe extern "C" fn(*mut c_void),
    data: [*const u8; 3],
    strides: [u32; 3],
    pub width: u32,
    pub height: u32,
    pub full_range: bool,
}

// FFmpeg AVFrame buffers are refcounted and safe to read or release on another thread;
// Picture is uniquely owned and never mutated after decode.
unsafe impl Send for Picture {}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe { (self.free_fn)(self.frame.as_ptr()) }
    }
}

impl Picture {
    /// Returns `(plane_bytes, bytes_per_row)` for plane `idx` (0=Y, 1=U, 2=V).
    pub fn plane(&self, idx: usize) -> (&[u8], u32) {
        let h = if idx == 0 { self.height } else { self.height.div_ceil(2) } as usize;
        let stride = self.strides[idx];
        let len = (stride as usize) * h;
        // SAFETY: `self.frame` owns the AVFrame whose plane holds at least `stride * h` bytes.
        let bytes = unsafe { slice::from_raw_parts(self.data[idx], len) };
        (bytes, stride)
    }

    /// Returns `[(y, y_stride), (u, u_stride), (v, v_stride)]`.
    pub fn planes(&self) -> [(&[u8], u32); 3] {
        [self.plane(0), self.plane(1), self.plane(2)]
    }
}

pub struct Decoder {
    codec: Handle,
}

impl Decoder {
    pub fn new() -> Result<Self> {
        Ok(Self { codec: Handle::open(0, 0, 0, 0)? })
    }

    pub fn decode(&mut self, data: &[u8]) -> Result<Option<Picture>> {
        ensure!(!data.is_empty(), "empty H.264 access unit");
        let (mut w, mut h, mut full) = (0, 0, 0);
        let codec = self.codec.0.as_ptr();
        let status = unsafe {
            rc_codec_decode(codec, data.as_ptr(), data.len().try_into()?, &mut w, &mut h, &mut full)
        };
        if check("decode H.264", status)? == 0 {
            return Ok(None);
        }
        dimensions(w as u32, h as u32)?;
        let (width, height) = (w as u32, h as u32);
        let mut raw = RawPicture {
            frame: ptr::null_mut(),
            free_fn: None,
            data: [ptr::null(); 3],
            linesize: [0; 3],
        };
        // Detach the decoded AVFrame into Picture without copying plane bytes.
        unsafe {
            rc_codec_copy(
                codec,
                (&mut raw as *mut RawPicture).cast::<u8>(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
        }
        let frame = NonNull::new(raw.frame)
            .ok_or_else(|| anyhow!("FFmpeg decode: failed to detach AVFrame"))?;
        let free_fn = raw
            .free_fn
            .ok_or_else(|| anyhow!("FFmpeg decode: missing AVFrame free helper"))?;
        let cw = width.div_ceil(2);
        let plane_widths = [width, cw, cw];
        let mut strides = [0u32; 3];
        for i in 0..3 {
            let ls = raw.linesize[i];
            if raw.data[i].is_null() || ls < plane_widths[i] as i32 {
                unsafe { free_fn(frame.as_ptr()) };
                bail!("FFmpeg decode: invalid I420 plane {i} (linesize {ls})");
            }
            strides[i] = ls as u32;
        }
        Ok(Some(Picture {
            frame,
            free_fn,
            data: raw.data,
            strides,
            width,
            height,
            full_range: full != 0,
        }))
    }
}

/// A decoder-only distribution is usable as a viewer. An installed libx264
/// that cannot open or round-trip a keyframe is an error, not a skip.
pub(crate) fn selftest() -> Result<()> {
    let mut decoder = Decoder::new()?;
    if unsafe { rc_codec_has_x264() } == 0 {
        return Ok(());
    }
    let mut encoder = Encoder::new(64, 64, 30, 300_000)?;
    let frame = Frame { width: 64, height: 64, stride: 256, bgra: [0, 0, 255, 255].repeat(64 * 64) };
    let packet = encoder.encode(&frame)?;
    let picture = decoder.decode(&packet.data)?
        .ok_or_else(|| anyhow!("H.264 selftest: missing first picture"))?;
    let plane_ok = |idx: usize, pw: usize, ph: usize, expected: u8| {
        let (data, stride) = picture.plane(idx);
        data.chunks_exact(stride as usize)
            .take(ph)
            .all(|row| row[..pw].iter().all(|value| value.abs_diff(expected) <= 5))
    };
    ensure!(
        (picture.width, picture.height) == (64, 64)
            && !picture.full_range
            && plane_ok(0, 64, 64, 63)
            && plane_ok(1, 32, 32, 102)
            && plane_ok(2, 32, 32, 240),
        "H.264 selftest: expected 64x64 limited-range BT.709 red"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red(width: u32, height: u32, stride: usize) -> Frame {
        let mut bgra = vec![0; height as usize * stride];
        for row in bgra.chunks_exact_mut(stride) {
            for pixel in row[..width as usize * 4].chunks_exact_mut(4) {
                pixel.copy_from_slice(&[0, 0, 255, 255]);
            }
        }
        Frame { width, height, stride, bgra }
    }

    fn check_idr(packet: &Encoded) {
        assert!(packet.key);
        assert!(annex_b_key(&packet.data, false));
        let nals: Vec<_> = packet.data.windows(4).filter(|w| w[..3] == [0, 0, 1]).map(|w| w[3] & 31).collect();
        assert!(nals.contains(&7) && nals.contains(&8) && nals.contains(&5), "SPS/PPS/IDR missing: {nals:?}");
    }

    #[test]
    fn hevc_probe_requires_parameter_sets_and_idr_not_cra() {
        let mut au = vec![0, 0, 0, 1, 64, 1, 128, 0, 0, 1, 66, 1, 128,
                          0, 0, 1, 68, 1, 128, 0, 0, 0, 1, 38, 1, 128];
        assert!(annex_b_key(&au, true));
        assert!(!annex_b_key(&au[7..], true)); // no VPS
        let header = au.len() - 3;
        au[header] = 42; // CRA, not IDR
        assert!(!annex_b_key(&au, true));
    }

    #[test]
    fn annex_b_low_delay_strides_recovery_and_resize() -> Result<()> {
        let mut enc = Encoder::new(130, 74, 30, 800_000)?;
        let mut dec = Decoder::new()?;
        let frame = red(130, 74, 130 * 4 + 12);
        let first = enc.encode(&frame)?;
        check_idr(&first);
        let p = dec.decode(&first.data)?.expect("the first frame must not be delayed");
        assert_eq!((p.width, p.height, p.full_range), (130, 74, false));
        for (idx, pw, ph, value) in [(0, 130, 74, 63), (1, 65, 37, 102), (2, 65, 37, 240)] {
            let (plane, stride) = p.plane(idx);
            assert!(stride as usize >= pw);
            assert_eq!(plane.len(), stride as usize * ph);
            assert!(
                plane
                    .chunks_exact(stride as usize)
                    .all(|row| row[..pw].iter().all(|x| x.abs_diff(value) <= 5)),
                "expected limited BT.709 red on plane {idx}"
            );
        }
        let next = enc.encode(&frame)?;
        assert!(!next.key);
        assert!(dec.decode(&next.data)?.is_some());
        enc.set_bitrate(350_000)?;
        enc.request_key();
        let recovery = enc.encode(&red(260, 148, 260 * 4))?;
        check_idr(&recovery);
        assert!(Decoder::new()?.decode(&recovery.data)?.is_some());
        let resized = Encoder::new(160, 90, 30, 600_000)?.encode(&frame)?;
        check_idr(&resized);
        let p = dec.decode(&resized.data)?.expect("fresh SPS must reconfigure the decoder");
        assert_eq!((p.width, p.height), (160, 90));
        Ok(())
    }

    #[test]
    fn bitrate_changes_take_effect_on_the_same_encoder() -> Result<()> {
        // Busy video makes both ABR targets reachable; allow time for VBV to settle.
        let mut input = red(320, 180, 320 * 4);
        input.bgra.extend([0; 16]);
        let mut enc = Encoder::new(320, 180, 30, 3_500_000)?;
        let mut seed = 123u32;
        let mut sizes = [0; 3];
        for (size, bps) in sizes.iter_mut().zip([3_500_000, 650_000, 3_500_000]) {
            enc.set_bitrate(bps)?;
            for n in 0..90 {
                for pixel in input.bgra[..320 * 180 * 4].chunks_exact_mut(4) {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    pixel.copy_from_slice(&seed.to_le_bytes());
                }
                let packet = enc.encode(&input)?;
                if n >= 60 {
                    *size += packet.data.len();
                }
            }
        }
        assert!(sizes[1] * 2 < sizes[0].min(sizes[2]), "ABR targets not reflected in output: {sizes:?}");
        Ok(())
    }

    #[test]
    fn rejects_invalid_input_before_native_access() -> Result<()> {
        assert!(Encoder::new(63, 64, 30, 300_000).is_err());
        let mut enc = Encoder::new(64, 64, 30, 300_000)?;
        assert!(enc.set_bitrate(0).is_err());
        let mut input = red(64, 64, 256);
        input.bgra.pop();
        assert!(enc.encode(&input).is_err());
        input.stride = 250;
        assert!(enc.encode(&input).is_err());
        assert!(Decoder::new()?.decode(&[]).is_err());
        Ok(())
    }
}
