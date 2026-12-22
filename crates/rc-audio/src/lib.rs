//! The audio wire format and playback logic shared by the Windows and Android
//! viewers: datagram, Opus and PCM24 decoding, volume curve and jitter buffer sizing.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use bytes::Bytes;
use rc_stream::wire::{T_AUDIO, T_AUDIO_RED};
use rusty_opus::OpusDecoder;

pub mod playout;
pub use playout::{
    AudioPlayout, DecodedFrame, IdleAction, PlayoutPacket, PushEvent, apply_gain_ramp,
    gain_step_15ms, next_gain, parse_wire_packets, unwrap_seq,
};

pub const SAMPLE_RATE: u32 = 48_000;
/// 20 ms at 48 kHz.
pub const FRAME_SAMPLES: usize = 960;
pub const CODEC_OPUS: u8 = 0;
pub const CODEC_PCM24: u8 = 1;

/// Snaps a sample rate to a standard PCM rate for lossless transport; any
/// other rate (0 included) becomes 48 kHz.
pub fn normalize_lossless_rate(rate: u32) -> u32 {
    match rate {
        44_100 | 48_000 | 88_200 | 96_000 | 176_400 | 192_000 => rate,
        _ => SAMPLE_RATE,
    }
}

/// Encodes interleaved f32 samples (-1.0..=1.0) into packed 24-bit signed little-endian PCM.
pub fn encode_pcm24(pcm: &[f32], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(pcm.len() * 3);
    for &s in pcm {
        let q = (s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
        let b = q.to_le_bytes();
        out.extend_from_slice(&b[..3]);
    }
}

/// Decodes packed 24-bit signed little-endian PCM into f32 samples.
pub fn decode_pcm24(bytes: &[u8], out: &mut Vec<f32>) {
    out.clear();
    out.reserve(bytes.len() / 3);
    out.extend(pcm24_samples(bytes));
}

/// Iterates over whole signed 24-bit samples without an intermediate buffer.
pub fn pcm24_samples(bytes: &[u8]) -> impl ExactSizeIterator<Item = f32> + '_ {
    bytes.chunks_exact(3).map(|b| {
        let q = i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8;
        q as f32 / 8_388_608.0
    })
}

/// Maps UI volume percentage `0..=100` to linear amplitude using a quadratic
/// perceptual curve (`(v/100)^2`), giving fine control at low background levels.
pub fn volume_gain(pct: u8) -> f32 {
    if pct == 0 {
        0.0
    } else if pct >= 100 {
        1.0
    } else {
        let x = pct as f32 / 100.0;
        x * x
    }
}

/// A single Opus frame extracted from an audio datagram.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RedFrame {
    pub seq: u16,
    pub ch: u8,
    pub payload: Bytes,
    /// `false` for the primary (newest) frame in the datagram, `true` for historical copies.
    pub is_redundant: bool,
}

/// Decodes a `T_AUDIO` or `T_AUDIO_RED` datagram into frames ordered oldest-to-newest.
pub fn decode_audio_datagram(d: &Bytes) -> Option<Vec<RedFrame>> {
    Some(audio_frames(d)?.collect())
}

/// Parses the whole datagram before exposing any frame; RED carries at most three.
pub fn audio_frames(d: &Bytes) -> Option<impl Iterator<Item = RedFrame> + use<>> {
    let mut frames = [None, None, None];
    let tag = *d.first()?;
    match tag {
        T_AUDIO => {
            if d.len() < 4 {
                return None;
            }
            let seq = u16::from_be_bytes([d[1], d[2]]);
            let ch = d[3].clamp(1, 2);
            frames[0] = Some(RedFrame { seq, ch, payload: d.slice(4..), is_redundant: false });
        }
        T_AUDIO_RED => {
            if d.len() < 5 {
                return None;
            }
            let seq = u16::from_be_bytes([d[1], d[2]]);
            let ch = d[3].clamp(1, 2);
            let count = d[4];
            if count == 0 || count > 3 {
                return None;
            }

            let mut cursor = 5usize;
            for i in 0..count as usize {
                if d.len() - cursor < 2 {
                    return None;
                }
                let len = u16::from_be_bytes([d[cursor], d[cursor + 1]]) as usize;
                cursor += 2;
                if len == 0 || d.len() - cursor < len {
                    return None;
                }
                frames[count as usize - i - 1] = Some(RedFrame {
                    seq: seq.wrapping_sub(i as u16),
                    ch,
                    payload: d.slice(cursor..cursor + len),
                    is_redundant: i > 0,
                });
                cursor += len;
            }

            if cursor != d.len() {
                return None;
            }

        }
        _ => return None,
    }
    Some(frames.into_iter().flatten())
}

/// 48 kHz Opus decoder for 20 ms frames; recreates itself when the channel count changes.
pub struct Decoder {
    dec: OpusDecoder,
    channels: u8,
}

impl Decoder {
    pub fn new(channels: u8) -> Result<Self> {
        let channels = channels.clamp(1, 2);
        let dec = OpusDecoder::new(SAMPLE_RATE as i32, channels as usize)?;
        Ok(Self { dec, channels })
    }

    pub fn channels(&self) -> u8 {
        self.channels
    }

    pub fn decode(&mut self, channels: u8, packet: &[u8], out: &mut [f32]) -> Result<usize> {
        let channels = channels.clamp(1, 2);
        if self.channels != channels {
            *self = Self::new(channels)?;
        }
        let need = FRAME_SAMPLES * channels as usize;
        if out.len() < need {
            bail!("pcm output buffer too small");
        }
        Ok(self.dec.decode(packet, FRAME_SAMPLES, &mut out[..need])?)
    }

    pub fn decode_plc(&mut self, out: &mut [f32]) -> Result<usize> {
        let need = FRAME_SAMPLES * self.channels as usize;
        if out.len() < need {
            bail!("pcm output buffer too small");
        }
        Ok(self.dec.decode(&[], FRAME_SAMPLES, &mut out[..need])?)
    }
}

/// Adaptive jitter buffer target for viewer audio playback: grows on late or
/// missing packets, decays slowly once playback has been stable.
pub struct JitterCtrl {
    target_ms: u32,
    last_bump: Option<Instant>,
    last_decay: Option<Instant>,
    gap_since: Option<Instant>,
}

impl Default for JitterCtrl {
    fn default() -> Self {
        Self::new()
    }
}

impl JitterCtrl {
    pub const BASE_MS: u32 = 10;
    pub const MAX_MS: u32 = 45;
    const STEP_UP_MS: u32 = 10;
    const DECAY_STEP_MS: u32 = 5;
    const LOW_BUFFER_MS: u32 = 12;
    const STABLE_HOLD: Duration = Duration::from_secs(15);
    const DECAY_INTERVAL: Duration = Duration::from_secs(5);

    pub fn new() -> Self {
        Self { target_ms: Self::BASE_MS, last_bump: None, last_decay: None, gap_since: None }
    }

    pub fn target_ms(&self) -> u32 {
        self.target_ms
    }

    /// Playback starts with `target_ms` of margin: `target_ms` after the first
    /// packet, or as soon as enough packets are queued to cover it beyond the
    /// one playing (a burst).
    pub fn prime_params(&self, frame_ms: u32) -> (usize, Duration) {
        let frame_ms = frame_ms.max(1);
        let packets = self.target_ms.div_ceil(frame_ms) as usize + 1;
        let timeout = Duration::from_millis(self.target_ms as u64);
        (packets, timeout)
    }

    pub fn max_pending(&self, codec: u8) -> usize {
        let (base_max, frame_ms) = if codec == CODEC_PCM24 { (10usize, 10u32) } else { (5usize, 20u32) };
        let extra = self.target_ms.saturating_sub(Self::BASE_MS).div_ceil(frame_ms) as usize;
        base_max + extra
    }

    pub fn on_jitter_event(&mut self, now: Instant) {
        self.target_ms = (self.target_ms + Self::STEP_UP_MS).min(Self::MAX_MS);
        self.last_bump = Some(now);
        self.last_decay = None;
    }

    pub fn tick(&mut self, now: Instant) {
        let Some(bumped) = self.last_bump else {
            return;
        };
        // By the clock (a step when the hold ends, then one per interval), so a
        // worker that slept through a silence catches up when it wakes.
        let mut due = self.last_decay.map_or(bumped + Self::STABLE_HOLD, |prev| prev + Self::DECAY_INTERVAL);
        while self.target_ms > Self::BASE_MS && now >= due {
            self.target_ms = self.target_ms.saturating_sub(Self::DECAY_STEP_MS).max(Self::BASE_MS);
            self.last_decay = Some(due);
            due += Self::DECAY_INTERVAL;
        }
    }

    /// Whether to hold playback for a missing packet: up to `target_ms`, and
    /// only while more than a few ms are still buffered.
    pub fn should_wait_gap(&mut self, now: Instant, buffered_ms: u32) -> bool {
        if buffered_ms <= Self::LOW_BUFFER_MS {
            self.gap_since = None;
            return false;
        }
        let since = *self.gap_since.get_or_insert(now);
        if now.saturating_duration_since(since) < Duration::from_millis(self.target_ms as u64) {
            true
        } else {
            self.gap_since = None;
            false
        }
    }

    pub fn clear_gap(&mut self) {
        self.gap_since = None;
    }

    pub fn reset_stream(&mut self) {
        self.gap_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_lossless_rate_keeps_standard_rates() {
        for r in [44_100, 48_000, 88_200, 96_000, 176_400, 192_000] {
            assert_eq!(normalize_lossless_rate(r), r);
        }
        for r in [0, 32_000, 64_000, 384_000] {
            assert_eq!(normalize_lossless_rate(r), SAMPLE_RATE);
        }
    }

    #[test]
    fn pcm24_round_trip_precision() {
        let src = [-1.0f32, -0.5, -0.0001, 0.0, 0.0001, 0.25, 0.75, 1.0];
        let mut encoded = Vec::new();
        encode_pcm24(&src, &mut encoded);
        assert_eq!(encoded.len(), src.len() * 3);
        let mut decoded = Vec::new();
        decode_pcm24(&encoded, &mut decoded);
        assert_eq!(decoded.len(), src.len());
        for (&a, &b) in src.iter().zip(decoded.iter()) {
            assert!((a - b).abs() < 3e-7, "pcm24 mismatch: {a} vs {b}");
        }
    }

    #[test]
    fn opus_decoder_round_trip_and_plc() {
        use rusty_opus::{Application, Bandwidth, OpusEncoder, SignalType};

        for ch in [1u8, 2u8] {
            let mut enc = OpusEncoder::new(SAMPLE_RATE as i32, ch as usize, Application::Audio).unwrap();
            enc.bitrate_bps = if ch == 1 { 128_000 } else { 256_000 };
            enc.max_bandwidth = Bandwidth::Fullband;
            enc.signal_type = Some(SignalType::Music);

            let mut dec = Decoder::new(ch).unwrap();
            let mut pkt = [0u8; 1500];
            let mut out = vec![0.0f32; FRAME_SAMPLES * ch as usize];

            let mut pcm = Vec::with_capacity(FRAME_SAMPLES * ch as usize);
            for i in 0..FRAME_SAMPLES {
                let s = 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / SAMPLE_RATE as f32).sin();
                for c in 0..ch {
                    pcm.push(if c == 0 { s } else { -s });
                }
            }

            for _ in 0..3 {
                let n = enc.encode(&pcm, FRAME_SAMPLES, &mut pkt).unwrap();
                assert!(n > 2);
                let decoded = dec.decode(ch, &pkt[..n], &mut out).unwrap();
                assert_eq!(decoded, FRAME_SAMPLES);
            }
            let rms = (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32).sqrt();
            assert!(rms > 0.1, "ch={ch} decoded rms too low: {rms}");

            let plc = dec.decode_plc(&mut out).unwrap();
            assert_eq!(plc, FRAME_SAMPLES);
        }
    }

    #[test]
    fn volume_gain_is_quadratic_and_clamped() {
        assert_eq!(volume_gain(0), 0.0);
        assert_eq!(volume_gain(100), 1.0);
        assert_eq!(volume_gain(255), 1.0);
        assert!((volume_gain(50) - 0.25).abs() < 1e-6);
        assert!(volume_gain(20) > 0.0 && volume_gain(20) < volume_gain(50));
    }

    #[test]
    fn decode_audio_datagram_plain_and_red_with_wraparound() {
        let plain = Bytes::from_static(&[T_AUDIO, 0x00, 0x0B, 2, b'd', b'e', b'f']);
        assert_eq!(
            decode_audio_datagram(&plain),
            Some(vec![RedFrame { seq: 11, ch: 2, payload: Bytes::from_static(b"def"), is_redundant: false }])
        );

        // seq 0 with two copies: oldest-to-newest [u16::MAX - 1, u16::MAX, 0].
        let mut red = vec![T_AUDIO_RED];
        red.extend_from_slice(&0u16.to_be_bytes());
        red.extend_from_slice(&[2, 3]);
        for p in [b"f2", b"f1", b"f0"] {
            red.extend_from_slice(&2u16.to_be_bytes());
            red.extend_from_slice(p);
        }
        let frame = |seq, p: &'static [u8], is_redundant| RedFrame { seq, ch: 2, payload: Bytes::from_static(p), is_redundant };
        assert_eq!(
            decode_audio_datagram(&Bytes::from(red)).unwrap(),
            vec![frame(u16::MAX - 1, b"f0", true), frame(u16::MAX, b"f1", true), frame(0, b"f2", false)]
        );
    }

    #[test]
    fn malformed_packets_return_none() {
        assert!(decode_audio_datagram(&Bytes::new()).is_none());
        assert!(decode_audio_datagram(&Bytes::from_static(&[0x00, 0, 1, 2])).is_none());
        assert!(decode_audio_datagram(&Bytes::from_static(&[T_AUDIO, 0, 1])).is_none());
        assert!(decode_audio_datagram(&Bytes::from_static(&[T_AUDIO_RED, 0, 1, 2])).is_none());

        // count == 0 and count == 4
        assert!(decode_audio_datagram(&Bytes::from_static(&[T_AUDIO_RED, 0, 1, 2, 0])).is_none());
        assert!(
            decode_audio_datagram(&Bytes::from_static(&[T_AUDIO_RED, 0, 1, 2, 4, 0, 1, 1, 0, 1, 2, 0, 1, 3, 0, 1, 4]))
                .is_none()
        );

        // Zero-length frame inside RED
        assert!(decode_audio_datagram(&Bytes::from_static(&[T_AUDIO_RED, 0, 1, 2, 1, 0, 0])).is_none());

        // Truncated length prefix / truncated payload
        assert!(decode_audio_datagram(&Bytes::from_static(&[T_AUDIO_RED, 0, 1, 2, 1, 0])).is_none());
        assert!(decode_audio_datagram(&Bytes::from_static(&[T_AUDIO_RED, 0, 1, 2, 1, 0, 3, 1, 2])).is_none());

        // Trailing junk bytes after valid RED frames
        assert!(decode_audio_datagram(&Bytes::from_static(&[T_AUDIO_RED, 0, 1, 2, 1, 0, 1, 9, 99])).is_none());
    }

    #[test]
    fn jitter_ctrl_starts_at_base_and_caps_at_max() {
        let t0 = Instant::now();
        let mut jc = JitterCtrl::new();
        assert_eq!(jc.target_ms(), JitterCtrl::BASE_MS);
        assert_eq!(jc.prime_params(20), (2, Duration::from_millis(10)));
        assert_eq!(jc.prime_params(10), (2, Duration::from_millis(10)));
        assert_eq!(jc.max_pending(CODEC_OPUS), 5);
        assert_eq!(jc.max_pending(CODEC_PCM24), 10);

        for (i, want) in [20, 30, 40, JitterCtrl::MAX_MS, JitterCtrl::MAX_MS].into_iter().enumerate() {
            jc.on_jitter_event(t0 + Duration::from_millis(10 * i as u64));
            assert_eq!(jc.target_ms(), want);
        }
        // Rounds up: 45 ms of 20 ms frames is 3 packets, not 2.
        assert_eq!(jc.prime_params(20), (4, Duration::from_millis(45)));
        assert_eq!(jc.prime_params(10), (6, Duration::from_millis(45)));
        assert_eq!(jc.max_pending(CODEC_OPUS), 7);
        assert_eq!(jc.max_pending(CODEC_PCM24), 14);
    }

    #[test]
    fn jitter_ctrl_decays_slowly_after_stable_period() {
        let t0 = Instant::now();
        let mut jc = JitterCtrl::new();
        jc.on_jitter_event(t0);
        jc.on_jitter_event(t0);
        assert_eq!(jc.target_ms(), 30);

        jc.tick(t0 + Duration::from_secs(14));
        assert_eq!(jc.target_ms(), 30);
        jc.tick(t0 + Duration::from_secs(15));
        assert_eq!(jc.target_ms(), 25);
        jc.tick(t0 + Duration::from_secs(19));
        assert_eq!(jc.target_ms(), 25);
        jc.tick(t0 + Duration::from_secs(20));
        assert_eq!(jc.target_ms(), 20);

        // A new event restarts the hold.
        let t1 = t0 + Duration::from_secs(21);
        jc.on_jitter_event(t1);
        assert_eq!(jc.target_ms(), 30);
        jc.tick(t1 + Duration::from_secs(10));
        assert_eq!(jc.target_ms(), 30);
        jc.tick(t1 + Duration::from_secs(15));
        assert_eq!(jc.target_ms(), 25);

        // A late tick catches up on every step it slept through (20, 25 and 30 s).
        jc.tick(t1 + Duration::from_secs(30));
        assert_eq!(jc.target_ms(), JitterCtrl::BASE_MS);
        jc.tick(t1 + Duration::from_secs(40));
        assert_eq!(jc.target_ms(), JitterCtrl::BASE_MS);
    }

    #[test]
    fn jitter_ctrl_gap_wait_respects_buffer_and_deadline() {
        let t0 = Instant::now();
        let mut jc = JitterCtrl::new();
        jc.on_jitter_event(t0);
        assert_eq!(jc.target_ms(), 20);

        // Buffered audio sufficient (> 12 ms): wait until target_ms expires.
        assert!(jc.should_wait_gap(t0, 25));
        assert!(jc.should_wait_gap(t0 + Duration::from_millis(12), 20));
        assert!(!jc.should_wait_gap(t0 + Duration::from_millis(20), 20));

        // Low buffer (<= 12 ms): release immediately to prevent underrun.
        let t1 = t0 + Duration::from_millis(30);
        assert!(jc.should_wait_gap(t1, 25));
        assert!(!jc.should_wait_gap(t1 + Duration::from_millis(4), 12));

        // Late packet arrival clears gap timer cleanly.
        let t2 = t0 + Duration::from_millis(50);
        assert!(jc.should_wait_gap(t2, 25));
        jc.clear_gap();
        let t3 = t2 + Duration::from_millis(100);
        assert!(jc.should_wait_gap(t3, 25));
    }
}
