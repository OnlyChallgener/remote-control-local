//! Linux desktop sender. Apply congestion control before encoding; never drop
//! an encoded reference frame to shorten the render queue.
use std::{
    sync::{Arc, atomic::{AtomicBool, AtomicU32, Ordering}},
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use tokio::sync::{mpsc, watch};

use super::Frame;
use crate::{
    codec::{self, Backend, Encoder},
    proto::{FrameHeader, Msg, Quality, Streaming},
    video_tx::{OutputFence, Plan, SubmitOutcome, VideoTx},
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Format {
    width: u32,
    height: u32,
    fps: u32,
    allow_hevc: bool,
}

impl Format {
    fn choose(width: u32, height: u32, q: Quality, hw: bool, allow_hevc: bool) -> Result<(Self, u32)> {
        ensure!(width >= 16 && height >= 16, "desktop image too small");
        let mut scale = 1.0_f64;
        for (size, limit) in [(width, q.fit_w), (height, q.fit_h), (width.min(height), q.short)] {
            if limit != 0 {
                scale = scale.min(f64::from(limit) / f64::from(size));
            }
        }
        let width = (f64::from(width) * scale) as u32 & !1;
        let height = (f64::from(height) * scale) as u32 & !1;
        ensure!(width >= 16 && height >= 16, "requested picture too small");
        let fps = if q.fps == 0 { 60 } else { q.fps.min(if hw { 144 } else { 60 }) as u32 };
        let max_bps = if q.kbps == 0 { 20_000_000 } else { q.kbps.clamp(128, 100_000) * 1000 };
        Ok((Self { width, height, fps, allow_hevc }, max_bps))
    }

    fn info(self, encoder: &Encoder, max_bps: u32) -> Msg {
        Msg::Info {
            width: self.width as u16,
            height: self.height as u16,
            encoder: encoder.label().into(),
            streaming: Streaming {
                fps: self.fps as u8, max_kbps: max_bps / 1000, ..Default::default()
            },
        }
    }
}

// A VA-API rate change costs a fresh encoder and a keyframe. Ignore brief
// excursions (and excursions that reverse direction) instead of chasing them.
struct RateChanges {
    last: Instant,
    drift: Option<(bool, Instant)>,
}

impl RateChanges {
    fn new(now: Instant) -> Self {
        Self { last: now, drift: None }
    }

    fn due(&mut self, backend: Backend, current: u32, target: u32, now: Instant) -> bool {
        let delta = target.abs_diff(current);
        if backend.supports_dynamic_bitrate() {
            return delta > current / 5 && (!backend.is_hw() || now.duration_since(self.last) >= Duration::from_secs(1));
        }
        if delta <= current * 2 / 5 {
            self.drift = None;
            return false;
        }
        let rising = target > current;
        match self.drift {
            Some((direction, since)) if direction == rising => now.duration_since(since) >= Duration::from_secs(3),
            _ => {
                self.drift = Some((rising, now));
                false
            }
        }
    }
}

pub(super) struct Video {
    pub caps: u8,
    pub target_fps: Arc<AtomicU32>,
    pub tx: Arc<VideoTx>,
    pub key: Arc<AtomicBool>,
    pub ready: Arc<AtomicBool>,
    pub output: Arc<OutputFence>,
    pub response: mpsc::Sender<Msg>,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Settings {
    pub quality: Quality,
    pub codec: crate::video_tx::CodecPreference,
}

impl Video {
    fn open(&self, format: &mut Format, bitrate: u32, max_bps: u32, hw_disabled: &mut bool, notify: bool) -> Result<Encoder> {
        let requested = format.fps;
        let was_disabled = *hw_disabled;
        let mut encoder = if *hw_disabled {
            format.fps = format.fps.min(60);
            Encoder::new(format.width, format.height, format.fps, bitrate)?
        } else {
            Encoder::open_auto(format.width, format.height, format.fps, bitrate, format.allow_hevc)?
        };
        if !encoder.is_hw() {
            *hw_disabled = true;
            if format.fps > 60 {
                format.fps = 60;
                encoder = Encoder::new(format.width, format.height, format.fps, bitrate)?;
            }
        }
        if requested != format.fps {
            self.tx.configure(format.fps, f64::from(max_bps));
        }
        self.target_fps.store(format.fps, Ordering::Relaxed);
        if notify || (!was_disabled && *hw_disabled) || requested != format.fps {
            self.response.blocking_send(format.info(&encoder, max_bps))?;
        }
        Ok(encoder)
    }

    pub fn run(self, mut frames: mpsc::Receiver<Frame>, settings: watch::Receiver<Settings>,
               recycle: std::sync::mpsc::SyncSender<Vec<u8>>) -> Result<()> {
        let mut stream: Option<(Format, Encoder)> = None;
        let mut keyed_generation = None;
        let allow_hevc = self.caps & crate::proto::CAN_HEVC != 0;
        let mut hw_available = codec::hw_available(allow_hevc);
        let mut previous_hevc = allow_hevc;
        let mut hw_disabled = false;
        let mut max_bps = 0;
        let mut bitrate = 0;
        let mut rates = RateChanges::new(Instant::now());
        let mut last = Instant::now() - Duration::from_secs(1);
        // Returning the previous frame here also covers every pacing/pause skip.
        let mut previous: Option<Frame> = None;
        loop {
            if let Some(done) = previous.take() {
                let _ = recycle.try_send(done.bgra);
            }
            let Some(next) = frames.blocking_recv() else { break };
            let frame = previous.insert(next);
            let started = Instant::now();
            let generation = self.output.generation();
            if !self.output.permits(generation) {
                continue;
            }
            if self.tx.is_paused() {
                continue;
            }
            let settings = *settings.borrow();
            let (allow_hevc, _) = settings.codec.allowed(allow_hevc, false);
            if previous_hevc != allow_hevc {
                hw_available = codec::hw_available(allow_hevc);
                previous_hevc = allow_hevc;
                hw_disabled = false; // This is a new encoder selection, not a retry of the failed format.
            }
            let (mut format, limit) = Format::choose(frame.width, frame.height, settings.quality, hw_available && !hw_disabled, allow_hevc)?;
            let rebuild = stream.as_ref().is_none_or(|(current, _)| *current != format);
            if rebuild || limit != max_bps {
                self.tx.configure(format.fps, f64::from(limit));
                max_bps = limit;
                if rebuild {
                    drop(stream.take()); // Release the old hardware session before opening its replacement.
                    bitrate = (self.tx.bitrate() as u32).min(limit);
                    let encoder = self.open(&mut format, bitrate, limit, &mut hw_disabled, true)?;
                    stream = Some((format, encoder));
                    rates = RateChanges::new(Instant::now());
                    keyed_generation = None;
                } else if let Some((_, encoder)) = &stream {
                    self.response.blocking_send(format.info(encoder, limit))?;
                }
            }
            // Only a usable key of this format and generation can cover a
            // duplicate request. Keep a required key pending across Plan::Skip.
            if self.key.swap(false, Ordering::AcqRel)
                && keyed_generation == Some(generation) && !self.tx.key_frame_queued()
            {
                keyed_generation = None;
            }
            let force_key = keyed_generation != Some(generation);
            if !force_key
                && started.duration_since(last).as_micros() + 750 < 1_000_000 / u128::from(format.fps)
            {
                continue;
            }
            let Plan::Encode { chosen, normal } = self.tx.plan(bitrate) else { continue };
            let (_, mut encoder) = stream.take().expect("configured above");
            let chosen = chosen.min(limit);
            let backend = encoder.backend();
            if limit < bitrate || rates.due(backend, bitrate, chosen, Instant::now()) {
                if backend.supports_dynamic_bitrate() {
                    encoder.set_bitrate(chosen)?;
                } else {
                    drop(encoder);
                    encoder = self.open(&mut format, chosen, limit, &mut hw_disabled, false)?;
                }
                bitrate = chosen;
                rates = RateChanges::new(Instant::now());
            }
            if force_key {
                encoder.request_key();
            }
            let encode = Instant::now();
            let packet = match encoder.encode(&frame) {
                Ok(packet) => packet,
                Err(err) if encoder.is_hw() => {
                    crate::log!("{} encode failed; switching to x264 for this session: {err:#}", encoder.label());
                    drop(encoder);
                    hw_disabled = true;
                    bitrate = chosen;
                    encoder = self.open(&mut format, bitrate, limit, &mut hw_disabled, true)?;
                    encoder.request_key();
                    encoder.encode(&frame)?
                }
                Err(err) => return Err(err),
            };
            let encode_us = encode.elapsed().as_micros() as u32;
            let host_us = started.elapsed().as_micros() as u32;
            let header = FrameHeader {
                width: format.width as u16, height: format.height as u16,
                hevc: encoder.is_hevc(), yuv444: false, key: packet.key, host_us,
            };
            let budget = (bitrate / 8 / format.fps).max(1) as usize;
            let outcome = self.tx.submit(generation, header, &packet.data, normal, budget, host_us, encode_us);
            stream = Some((format, encoder));
            if let SubmitOutcome::Accepted(_frame) = outcome && self.output.permits(generation) {
                keyed_generation = Some(generation);
                self.ready.store(true, Ordering::Release);
                last = started;
            } else {
                // The encoder has advanced past a reference the peer won't see.
                keyed_generation = None;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_queued_key_only_suppresses_duplicate_requests() -> Result<()> {
        use crate::{cc, net};
        use rc_stream::wire::ShardHeader;

        // Leave a small, deterministic queue bias: the previous key still
        // looks queued but the normal frame budget easily covers it.
        let config = iroh::endpoint::QuicTransportConfig::builder()
            .datagram_send_buffer_size(net::SEND_BUFFER - 4096).build();
        let (_host, _peer, local, remote) = super::super::tests::test_pair(config, Default::default()).await?;
        let key = Arc::new(AtomicBool::new(true));
        let output = Arc::new(OutputFence::default());
        let ready = Arc::new(AtomicBool::new(false));
        let tx = VideoTx::start(local, 60, 20e6, key.clone(), output.clone());
        let (response, _rx) = mpsc::channel(2);
        let video = Video {
            caps: 0,
            target_fps: Arc::new(AtomicU32::new(60)),
            tx: tx.clone(),
            key: key.clone(),
            ready: ready.clone(),
            output: output.clone(),
            response,
        };
        let (frames, rx) = mpsc::channel(1);
        let worker = tokio::task::spawn_blocking(move || video.run(rx, watch::channel(Settings::default()).1, std::sync::mpsc::sync_channel(3).0));
        for (n, width, expected_key) in [(0, 64, true), (1, 64, false), (2, 64, false), (3, 64, true), (4, 80, true)] {
            if n > 0 {
                tokio::time::sleep(Duration::from_millis(25)).await;
                assert!(tx.key_frame_queued());
            }
            if n == 2 { key.store(true, Ordering::Release); }
            if n == 3 { output.block(); output.resume(); }
            let stride = width as usize * 4;
            frames.send(Frame { width, height: 64, stride, bgra: vec![0; stride * 64] }).await?;
            let header = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let datagram = remote.read_datagram().await.unwrap();
                    if let Some((shard, bytes)) = ShardHeader::parse(&datagram)
                        && shard.frame == n && shard.index == 0
                    {
                        break FrameHeader::parse(bytes).unwrap().0;
                    }
                }
            }).await?;
            assert_eq!((header.width, header.key), (width as u16, expected_key), "frame {n}");
            assert!(ready.load(Ordering::Acquire));
        }
        drop(frames);
        worker.await?
    }

    /// Run with RC_LINUX_ENCODER=nvenc (or vaapi) on a HEVC-capable machine.
    #[tokio::test]
    #[ignore = "requires a real HEVC hardware encoder"]
    async fn codec_message_switches_live_quic_stream_to_h264() -> Result<()> {
        use super::super::{Access, Display, handle, tests::{test_channels, test_pair}};
        use rc_stream::wire::ShardHeader;
        let config = iroh::endpoint::QuicTransportConfig::builder().datagram_send_buffer_size(crate::net::SEND_BUFFER).build();
        let (_host, _peer, local, remote) = test_pair(config, Default::default()).await?;
        let (ch, _input) = test_channels();
        let settings = ch.quality.subscribe();
        let tx = VideoTx::start(local, 60, 20e6, ch.key.clone(), ch.output.clone());
        let (response, _messages) = mpsc::channel(8);
        let video = Video { caps: crate::proto::CAN_HEVC, target_fps: Arc::new(AtomicU32::new(60)),
            tx: tx.clone(), key: ch.key.clone(), ready: ch.ready.clone(), output: ch.output.clone(), response };
        let (frames, rx) = mpsc::channel(1);
        let mut worker = tokio::task::spawn_blocking(move || video.run(rx, settings, std::sync::mpsc::sync_channel(1).0));
        let access = Access { display: Display::X11, control: false, clipboard: false };
        for n in 0..3 {
            if n > 0 {
                handle(Msg::SetCodec { hevc: n == 2, yuv444: false, epoch: if n == 1 { 2 } else { 1 } },
                    &access, &ch, &tx, &mut None).await?;
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            frames.send(Frame { width: 640, height: 360, stride: 2560, bgra: vec![0; 640*360*4] }).await?;
            let read = async {
                loop {
                    let packet = remote.read_datagram().await?;
                    if let Some((shard, bytes)) = ShardHeader::parse(&packet)
                        && shard.frame == n && shard.index == 0 {
                        return FrameHeader::parse(bytes).map(|x| x.0).ok_or_else(|| anyhow::anyhow!("invalid frame header"));
                    }
                }
            };
            let hdr = tokio::select! {
                hdr = tokio::time::timeout(Duration::from_secs(10), read) => hdr.map_err(|e| anyhow::anyhow!("frame {n}: {e}"))??,
                stopped = &mut worker => { stopped??; anyhow::bail!("encoder exited before frame {n}") }
            };
            assert_eq!((hdr.hevc, hdr.key), (n == 0, n < 2));
        }
        drop(frames);
        worker.await?
    }

    #[test]
    fn stream_respects_even_dimensions_and_both_viewer_bounds() {
        let q = Quality { fit_w: 1281, fit_h: 900, short: 720, fps: 30, kbps: 8_000, ..Default::default() };
        let (f, max_bps) = Format::choose(1920, 1080, q, false, false).unwrap();
        assert_eq!((f.width, f.height, f.fps, max_bps), (1280, 720, 30, 8_000_000));
        let (f, _) = Format::choose(801, 601, q, false, false).unwrap();
        assert_eq!((f.width, f.height), (800, 600));
        assert!(Format::choose(0, 480, q, false, false).is_err());
    }

    #[test]
    fn requested_fps_depends_on_backend_but_bitrate_is_not_a_format_change() {
        let mut q = Quality { fps: 200, ..Default::default() };
        let (hardware, old_limit) = Format::choose(1920, 1080, q, true, true).unwrap();
        assert_eq!(hardware.fps, 144);
        assert_eq!(Format::choose(1920, 1080, q, false, true).unwrap().0.fps, 60);
        q.kbps = 8000;
        let (new, limit) = Format::choose(1920, 1080, q, true, true).unwrap();
        assert!(new == hardware);
        assert_ne!(limit, old_limit);
        q.fps = 0;
        assert_eq!(Format::choose(1920, 1080, q, true, true).unwrap().0.fps, 60);
    }

    #[test]
    fn hardware_rate_changes_ignore_pulses_and_restart_on_reversal() {
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        let mut rates = RateChanges::new(now);
        assert!(rates.due(Backend::X264, 1000, 799, now));
        assert!(!rates.due(Backend::NvencH264, 1000, 799, at(999)));
        assert!(rates.due(Backend::NvencHevc, 1000, 799, at(1000)));
        let va = Backend::VaapiH264;
        assert!(!rates.due(va, 1000, 599, at(1000)));
        assert!(!rates.due(va, 1000, 600, at(3900))); // Back inside the band.
        assert!(!rates.due(va, 1000, 590, at(4100)));
        assert!(!rates.due(va, 1000, 1500, at(6000)));
        assert!(!rates.due(va, 1000, 1500, at(8999)));
        assert!(rates.due(va, 1000, 1490, at(9000)));
    }
}
