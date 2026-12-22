//! macOS `enc-test`: encodes a moving test picture (or the live screen) with
//! VideoToolbox, stepping the bitrate, and reports what came out (no network).

use std::time::{Duration, Instant};

use anyhow::Result;
use clap::Args;

use crate::{
    encode::{EncOptions, Encoder, PixelBuffer, encoder_name},
    mf::Codec,
};

#[derive(Args)]
pub struct EncTestArgs {
    #[arg(long, default_value_t = 20.0)]
    mbps: f64,
    #[arg(long, default_value_t = 60)]
    fps: u32,
    /// Length of each bitrate step.
    #[arg(long, default_value_t = 2.0)]
    step_seconds: f64,
    /// Pixels the picture scrolls per frame.
    #[arg(long, default_value_t = 6)]
    scroll: u32,
    /// Encode the live screen (ScreenCaptureKit) instead of the test picture.
    #[arg(long)]
    live: bool,
    /// Report which codecs this Mac can encode and decode, then exit.
    #[arg(long)]
    codecs: bool,
    /// Encode HEVC instead of H.264.
    #[arg(long)]
    hevc: bool,
    #[arg(long, default_value_t = 1920)]
    width: u32,
    #[arg(long, default_value_t = 1080)]
    height: u32,
}

pub fn run(a: EncTestArgs) -> Result<()> {
    if a.codecs {
        for c in [Codec::H264, Codec::Hevc] {
            println!("encode {}: {}", c.name(), encoder_name(c).unwrap_or_else(|| "none".into()));
        }
        let hevc_dec = unsafe { crate::macmedia::VTIsHardwareDecodeSupported(crate::macmedia::kCMVideoCodecType_HEVC) };
        println!("decode HEVC in hardware: {hevc_dec}");
        return Ok(());
    }
    let codec = if a.hevc { Codec::Hevc } else { Codec::H264 };
    let (w, h) = (a.width & !1, a.height & !1);
    let mut enc = Encoder::new(w, h, a.fps, (a.mbps * 1e6) as u32, EncOptions { codec, ..Default::default() })?;
    let fps = enc.fps;
    println!("{} {w}x{h} at {fps} fps", enc.name);
    let mut cap = if a.live {
        let d = crate::macsys::active_displays().first().copied().ok_or_else(|| anyhow::anyhow!("no display"))?;
        Some(crate::macsck::Capture::start(crate::macsck::Target::Display(d), crate::macsck::Config { width: w, height: h, fps, bgra: false })?)
    } else {
        None
    };
    let pic = PixelBuffer::nv12(w, h)?;
    let steps = [1.0, 0.5, 0.25, 1.0];
    let frame_time = Duration::from_secs_f64(1.0 / fps.max(1) as f64);
    for (i, k) in steps.iter().enumerate() {
        let bps = (a.mbps * 1e6 * k) as u32;
        enc.set_bitrate(bps);
        let t0 = Instant::now();
        let (mut frames, mut bytes, mut keys, mut enc_ms) = (0u32, 0usize, 0u32, Vec::new());
        let mut n = 0u32;
        while t0.elapsed().as_secs_f64() < a.step_seconds {
            let start = Instant::now();
            let pb = match cap.as_mut() {
                Some(c) => {
                    c.grab(frame_time)?;
                    match c.last.as_ref() {
                        Some(f) => f.pixel_buffer(),
                        None => continue,
                    }
                }
                None => {
                    let off = n * a.scroll;
                    pic.fill(|x, y| {
                        let yy = y + off;
                        let text = ((x / 8) ^ (yy / 12)) & 1 == 0 && (yy / 12) % 3 != 0;
                        (if text { 40 } else { 220 }, 128 + ((x * 3 + yy) % 40) as u8, 128)
                    });
                    pic.0
                }
            };
            n += 1;
            if i == 0 && n == 1 {
                enc.request_key();
            }
            let t = Instant::now();
            if let Some(e) = enc.encode(pb, Duration::from_millis(250))? {
                frames += 1;
                bytes += e.data.len();
                keys += e.key as u32;
                enc_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            if let Some(rest) = frame_time.checked_sub(start.elapsed()) {
                std::thread::sleep(rest);
            }
        }
        enc_ms.sort_by(|a, b| a.total_cmp(b));
        let secs = t0.elapsed().as_secs_f64();
        println!(
            "step {}: asked {:.1} Mbps, got {:.1} Mbps, {frames} frames ({keys} key), encode p50 {:.1} ms p95 {:.1} ms",
            i + 1,
            bps as f64 / 1e6,
            bytes as f64 * 8.0 / secs / 1e6,
            enc_ms.get(enc_ms.len() / 2).copied().unwrap_or(0.0),
            enc_ms.get(enc_ms.len() * 95 / 100).copied().unwrap_or(0.0),
        );
    }
    Ok(())
}
