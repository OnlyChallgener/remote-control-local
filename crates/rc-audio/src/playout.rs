//! Unified cross-platform audio playout state machine: zero-alloc wire packet
//! parsing, 16-bit sequence unwrapping, RED deduplication, adaptive jitter
//! buffering, Opus / PCM24 decoding, PLC, and 15 ms anti-click gain ramping.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use anyhow::Result;
use bytes::Bytes;
use rc_stream::wire::{T_AUDIO, T_AUDIO_PCM24, T_AUDIO_RED};

use crate::{
    CODEC_OPUS, CODEC_PCM24, Decoder, FRAME_SAMPLES, JitterCtrl, SAMPLE_RATE, audio_frames,
    normalize_lossless_rate,
};

/// A single decoded wire packet ready for [`AudioPlayout::push_packet`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayoutPacket {
    pub codec: u8,
    pub seq: u16,
    pub ch: u8,
    pub rate: u32,
    pub payload: Bytes,
    pub is_redundant: bool,
}

/// Zero-allocation parser for `T_AUDIO`, `T_AUDIO_RED`, and internal `T_AUDIO_PCM24`
/// packets, yielding frames ordered oldest-to-newest.
pub fn parse_wire_packets(d: &Bytes) -> Option<impl Iterator<Item = PlayoutPacket> + use<>> {
    let mut pkts: [Option<PlayoutPacket>; 3] = [None, None, None];
    match *d.first()? {
        T_AUDIO | T_AUDIO_RED => {
            for (slot, f) in pkts.iter_mut().zip(audio_frames(d)?) {
                *slot = Some(PlayoutPacket {
                    codec: CODEC_OPUS,
                    seq: f.seq,
                    ch: f.ch,
                    rate: SAMPLE_RATE,
                    payload: f.payload,
                    is_redundant: f.is_redundant,
                });
            }
        }
        T_AUDIO_PCM24 if d.len() >= 8 => {
            let rate = normalize_lossless_rate(u32::from_be_bytes([d[4], d[5], d[6], d[7]]));
            pkts[0] = Some(PlayoutPacket {
                codec: CODEC_PCM24,
                seq: u16::from_be_bytes([d[1], d[2]]),
                ch: d[3].clamp(1, 2),
                rate,
                payload: d.slice(8..),
                is_redundant: false,
            });
        }
        _ => return None,
    }
    Some(pkts.into_iter().flatten())
}

/// Unwraps a wrapping 16-bit sequence number into a monotonic `i64` timeline,
/// advancing `last_rx` only on forward progress.
pub fn unwrap_seq(last_rx: &mut Option<(u16, i64)>, seq: u16) -> i64 {
    match *last_rx {
        None => {
            *last_rx = Some((seq, seq as i64));
            seq as i64
        }
        Some((prev_u16, prev_u)) => {
            let diff = seq.wrapping_sub(prev_u16) as i16 as i64;
            let val = prev_u + diff;
            if diff > 0 {
                *last_rx = Some((seq, val));
            }
            val
        }
    }
}

/// Per-frame gain delta for a 15 ms full-scale ramp at `rate` Hz.
#[inline]
pub fn gain_step_15ms(rate: u32) -> f32 {
    1.0 / (rate as f32 * 0.015).max(1.0)
}

/// Advances `gain` one frame toward `target` by `step`.
#[inline]
pub fn next_gain(gain: &mut f32, target: f32, step: f32) -> f32 {
    if (*gain - target).abs() <= step {
        *gain = target;
    } else if *gain < target {
        *gain += step;
    } else {
        *gain -= step;
    }
    *gain
}

/// Applies a smoothly ramped 15 ms volume gain in-place, leaving steady unity
/// gain bit-identical.
pub fn apply_gain_ramp(
    samples: &mut [f32],
    ch: usize,
    rate: u32,
    cur_gain: &mut f32,
    target_gain: f32,
) {
    if ch == 0 || (*cur_gain == 1.0 && target_gain == 1.0) {
        return;
    }
    let step = gain_step_15ms(rate);
    for frame in samples.chunks_exact_mut(ch) {
        let g = next_gain(cur_gain, target_gain, step);
        for s in frame {
            *s *= g;
        }
    }
}

/// State transition reported by [`AudioPlayout::push_packet`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushEvent {
    None,
    /// Idle gap >= 250 ms reset sequence tracking before enqueueing.
    StaleReset,
    /// Codec switched at the same sample rate (caller should fade out / reset resampler).
    CodecChanged,
    /// Sample rate changed; the triggering packet is already queued for the new stream.
    RateChanged(u32),
    /// Channel count changed (only emitted when `reset_on_ch_change` is enabled).
    ChannelChanged(u8),
    /// Large sequence jump (> 100) reset the stream.
    SeqJump,
}

/// Stream-pause cleanup action reported by [`AudioPlayout::check_idle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleAction {
    None,
    /// >= 250 ms idle with empty queues -> full stream reset.
    FullReset,
    /// >= 120 ms idle with empty output -> unprimed until next burst.
    Unprimed,
}

/// A single decoded or ready-to-convert audio frame yielded by [`AudioPlayout::next_frame`].
pub enum DecodedFrame<'a> {
    /// Decoded Opus (or PLC) interleaved f32 samples at [`SAMPLE_RATE`].
    Opus { ch: u8, samples: &'a mut [f32] },
    /// Raw lossless PCM24 payload bytes at `rate` Hz.
    Pcm24 { ch: u8, rate: u32, payload: Bytes },
}

struct PendingPkt {
    codec: u8,
    ch: u8,
    payload: Bytes,
}

/// Shared jitter-buffer, RED dedup, Opus/PCM24 decode, and PLC playout engine.
pub struct AudioPlayout {
    decoder: Decoder,
    pending: BTreeMap<i64, PendingPkt>,
    decode_buf: Vec<f32>,
    last_rx: Option<(u16, i64)>,
    expected_seq: Option<i64>,
    last_rx_at: Option<Instant>,
    active_rate: u32,
    active_ch: u8,
    cur_codec: u8,
    jitter: JitterCtrl,
    primed: bool,
    first_pending_at: Option<Instant>,
    underrun_armed: bool,
    reset_on_ch_change: bool,
}

impl AudioPlayout {
    /// Creates a new playout engine. Set `reset_on_ch_change = true` when the
    /// downstream sink outputs the packet's native channel count directly (mobile
    /// PCM16 callback) rather than downmixing/upmixing to a fixed device layout.
    pub fn new(reset_on_ch_change: bool) -> Result<Self> {
        Ok(Self {
            decoder: Decoder::new(2)?,
            pending: BTreeMap::new(),
            decode_buf: vec![0.0f32; FRAME_SAMPLES * 2],
            last_rx: None,
            expected_seq: None,
            last_rx_at: None,
            active_rate: SAMPLE_RATE,
            active_ch: 2,
            cur_codec: CODEC_OPUS,
            jitter: JitterCtrl::new(),
            primed: false,
            first_pending_at: None,
            underrun_armed: false,
            reset_on_ch_change,
        })
    }

    /// Full stream reset (on reconnect, host handoff, or playback disable).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.last_rx = None;
        self.expected_seq = None;
        self.last_rx_at = None;
        self.primed = false;
        self.first_pending_at = None;
        self.underrun_armed = false;
        self.jitter.reset_stream();
    }

    /// Resets priming and gap state after reopening an output device while
    /// preserving any packet queued by a preceding `RateChanged`.
    pub fn on_device_reopened(&mut self) {
        self.primed = false;
        self.first_pending_at = None;
        self.underrun_armed = false;
        self.jitter.reset_stream();
    }

    pub fn active_rate(&self) -> u32 {
        self.active_rate
    }

    pub fn cur_codec(&self) -> u8 {
        self.cur_codec
    }

    pub fn target_ms(&self) -> u32 {
        self.jitter.target_ms()
    }

    pub fn is_primed(&self) -> bool {
        self.primed
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn last_rx_at(&self) -> Option<Instant> {
        self.last_rx_at
    }

    pub fn arm_underrun(&mut self) {
        self.underrun_armed = true;
    }

    /// Inserts an incoming packet into the sequence-ordered reorder map,
    /// handling stale-stream reset, codec/rate/channel transitions, RED
    /// deduplication, and late-packet jitter signaling.
    pub fn push_packet(
        &mut self,
        pkt: PlayoutPacket,
        now: Instant,
        queue_empty: bool,
    ) -> PushEvent {
        let mut stale_reset = false;
        if queue_empty
            && self.pending.is_empty()
            && self
                .last_rx_at
                .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(250))
        {
            self.expected_seq = None;
            self.last_rx = None;
            self.primed = false;
            self.first_pending_at = None;
            self.underrun_armed = false;
            self.jitter.reset_stream();
            stale_reset = true;
        }
        self.last_rx_at = Some(now);

        // Drop stale in-flight packets from the previous codec so Opus <-> PCM24
        // transitions never ping-pong and flush the playback queue.
        if pkt.codec != self.cur_codec
            && let Some((prev_u16, _)) = self.last_rx
            && (pkt.seq.wrapping_sub(prev_u16) as i16) <= 0
        {
            return if stale_reset {
                PushEvent::StaleReset
            } else {
                PushEvent::None
            };
        }

        if pkt.rate != self.active_rate {
            self.active_rate = pkt.rate;
            self.cur_codec = pkt.codec;
            self.active_ch = pkt.ch;
            self.pending.clear();
            self.jitter.reset_stream();
            self.primed = false;
            self.first_pending_at = Some(now);
            self.underrun_armed = false;
            let u_seq = pkt.seq as i64;
            self.last_rx = Some((pkt.seq, u_seq));
            self.expected_seq = Some(u_seq);
            self.pending.insert(
                u_seq,
                PendingPkt {
                    codec: pkt.codec,
                    ch: pkt.ch,
                    payload: pkt.payload,
                },
            );
            return PushEvent::RateChanged(pkt.rate);
        }

        let mut event = if stale_reset {
            PushEvent::StaleReset
        } else {
            PushEvent::None
        };
        let codec_changed = pkt.codec != self.cur_codec;
        let ch_changed = self.reset_on_ch_change && pkt.ch != self.active_ch;
        if codec_changed || ch_changed {
            self.cur_codec = pkt.codec;
            self.active_ch = pkt.ch;
            self.pending.clear();
            self.last_rx = None;
            self.expected_seq = None;
            self.primed = false;
            self.first_pending_at = Some(now);
            self.underrun_armed = false;
            self.jitter.reset_stream();
            event = if codec_changed {
                PushEvent::CodecChanged
            } else {
                PushEvent::ChannelChanged(pkt.ch)
            };
        }

        let u_seq = unwrap_seq(&mut self.last_rx, pkt.seq);
        match self.expected_seq {
            None => {
                self.expected_seq = Some(u_seq);
                self.primed = false;
                self.first_pending_at = Some(now);
                self.jitter.reset_stream();
            }
            Some(e) if (u_seq - e).abs() > 100 => {
                self.pending.clear();
                self.expected_seq = Some(u_seq);
                self.primed = false;
                self.first_pending_at = Some(now);
                self.underrun_armed = false;
                self.jitter.reset_stream();
                if matches!(event, PushEvent::None | PushEvent::StaleReset) {
                    event = PushEvent::SeqJump;
                }
            }
            _ => {}
        }

        if self.underrun_armed && !pkt.is_redundant {
            self.jitter.on_jitter_event(now);
            self.underrun_armed = false;
        }

        if let Some(e) = self.expected_seq {
            if u_seq >= e {
                self.pending.entry(u_seq).or_insert(PendingPkt {
                    codec: pkt.codec,
                    ch: pkt.ch,
                    payload: pkt.payload,
                });
                if !self.primed && self.first_pending_at.is_none() {
                    self.first_pending_at = Some(now);
                }
            } else if !pkt.is_redundant {
                // Historical RED copies for already-played frames must NOT inflate JitterCtrl.
                self.jitter.on_jitter_event(now);
            }
        }
        event
    }

    /// Advances jitter decay, evaluates priming, and trims excess queued packets.
    pub fn tick_and_prime(&mut self, now: Instant) {
        self.jitter.tick(now);
        let frame_ms = if self.cur_codec == CODEC_PCM24 { 10 } else { 20 };
        let (prime_packets, prime_timeout) = self.jitter.prime_params(frame_ms);
        if !self.primed
            && !self.pending.is_empty()
            && (self.pending.len() >= prime_packets
                || self
                    .first_pending_at
                    .is_some_and(|t| now.saturating_duration_since(t) >= prime_timeout))
        {
            self.primed = true;
        }
        if self.primed {
            let max_pending = self.jitter.max_pending(self.cur_codec);
            while self.pending.len() > max_pending {
                if let Some((&k, _)) = self.pending.first_key_value() {
                    self.pending.remove(&k);
                    self.expected_seq = Some(k + 1);
                    self.jitter.clear_gap();
                }
            }
        }
    }

    /// Decodes the next due frame (or synthesizes Opus PLC across a 1..=3 gap),
    /// returning `None` when not primed, waiting out a gap, or out of packets.
    pub fn next_frame(&mut self, now: Instant, buffered_ms: u32) -> Option<DecodedFrame<'_>> {
        if !self.primed {
            return None;
        }
        loop {
            let exp = self.expected_seq?;
            if let Some(pkt) = self.pending.remove(&exp) {
                self.jitter.clear_gap();
                self.expected_seq = Some(exp + 1);
                if pkt.codec == CODEC_PCM24 {
                    return Some(DecodedFrame::Pcm24 {
                        ch: pkt.ch,
                        rate: self.active_rate,
                        payload: pkt.payload,
                    });
                }
                if let Ok(n) = self.decoder.decode(pkt.ch, &pkt.payload, &mut self.decode_buf) {
                    return Some(DecodedFrame::Opus {
                        ch: pkt.ch,
                        samples: &mut self.decode_buf[..n * pkt.ch as usize],
                    });
                }
            } else if let Some(&next_k) = self.pending.keys().next() {
                let gap = next_k - exp;
                if gap <= 0 {
                    self.pending.remove(&next_k);
                    continue;
                }
                if self.jitter.should_wait_gap(now, buffered_ms) {
                    return None;
                }
                self.jitter.on_jitter_event(now);
                if self.cur_codec == CODEC_OPUS && (1..=3).contains(&gap) {
                    self.expected_seq = Some(exp + 1);
                    if self.decoder.decode_plc(&mut self.decode_buf).is_ok() {
                        let ch = self.decoder.channels();
                        return Some(DecodedFrame::Opus {
                            ch,
                            samples: &mut self.decode_buf[..FRAME_SAMPLES * ch as usize],
                        });
                    }
                } else {
                    self.expected_seq = Some(next_k);
                }
            } else {
                return None;
            }
        }
    }

    /// Evaluates stream-pause idle resets after draining frames.
    pub fn check_idle(
        &mut self,
        now: Instant,
        queue_empty: bool,
        playout_empty: bool,
    ) -> IdleAction {
        if !self.primed || !self.pending.is_empty() || !queue_empty {
            return IdleAction::None;
        }
        if self
            .last_rx_at
            .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(250))
        {
            self.expected_seq = None;
            self.last_rx = None;
            self.primed = false;
            self.first_pending_at = None;
            self.underrun_armed = false;
            self.jitter.reset_stream();
            IdleAction::FullReset
        } else if playout_empty
            && self
                .last_rx_at
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(120))
        {
            self.primed = false;
            self.first_pending_at = None;
            self.underrun_armed = false;
            self.jitter.reset_stream();
            IdleAction::Unprimed
        } else {
            IdleAction::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_wire_packets_handles_opus_red_and_pcm24() {
        let plain = Bytes::from_static(&[T_AUDIO, 0x00, 0x05, 2, 1, 2, 3]);
        let pkts: Vec<_> = parse_wire_packets(&plain).unwrap().collect();
        assert_eq!(pkts.len(), 1);
        assert_eq!(pkts[0].codec, CODEC_OPUS);
        assert_eq!(pkts[0].seq, 5);
        assert_eq!(pkts[0].ch, 2);
        assert_eq!(pkts[0].rate, SAMPLE_RATE);
        assert!(!pkts[0].is_redundant);

        let mut pcm24 = vec![T_AUDIO_PCM24, 0x00, 0x09, 2];
        pcm24.extend_from_slice(&96_000u32.to_be_bytes());
        pcm24.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
        let pkts: Vec<_> = parse_wire_packets(&Bytes::from(pcm24)).unwrap().collect();
        assert_eq!(pkts.len(), 1);
        assert_eq!(pkts[0].codec, CODEC_PCM24);
        assert_eq!(pkts[0].seq, 9);
        assert_eq!(pkts[0].rate, 96_000);
        assert_eq!(&pkts[0].payload[..], &[0xAA, 0xBB, 0xCC]);

        assert!(parse_wire_packets(&Bytes::from_static(&[T_AUDIO_PCM24, 0, 1])).is_none());
    }

    #[test]
    fn unwrap_seq_handles_wraparound_and_late_packets() {
        let mut last = None;
        assert_eq!(unwrap_seq(&mut last, u16::MAX - 1), (u16::MAX - 1) as i64);
        assert_eq!(unwrap_seq(&mut last, u16::MAX), u16::MAX as i64);
        assert_eq!(unwrap_seq(&mut last, 0), u16::MAX as i64 + 1);
        // Late packet does not regress last_rx.
        assert_eq!(unwrap_seq(&mut last, u16::MAX), u16::MAX as i64);
        assert_eq!(unwrap_seq(&mut last, 1), u16::MAX as i64 + 2);
    }

    #[test]
    fn playout_dedup_red_plc_and_rate_change() {
        use rusty_opus::{Application, OpusEncoder};

        let mut enc = OpusEncoder::new(SAMPLE_RATE as i32, 2, Application::Audio).unwrap();
        let pcm = vec![0.1f32; FRAME_SAMPLES * 2];
        let mut wire = [0u8; 1500];
        let n = enc.encode(&pcm, FRAME_SAMPLES, &mut wire).unwrap();
        let payload = Bytes::copy_from_slice(&wire[..n]);

        let t0 = Instant::now();
        let mut p = AudioPlayout::new(false).unwrap();
        let pkt = |seq, is_redundant| PlayoutPacket {
            codec: CODEC_OPUS,
            seq,
            ch: 2,
            rate: SAMPLE_RATE,
            payload: payload.clone(),
            is_redundant,
        };

        assert_eq!(p.push_packet(pkt(1, false), t0, true), PushEvent::None);
        assert_eq!(p.push_packet(pkt(2, false), t0, true), PushEvent::None);
        p.tick_and_prime(t0);
        assert!(p.is_primed());
        assert!(matches!(p.next_frame(t0, 0), Some(DecodedFrame::Opus { ch: 2, .. })));

        // Redundant copy of already-played seq 1 must not inflate jitter target.
        let before = p.target_ms();
        assert_eq!(p.push_packet(pkt(1, true), t0, true), PushEvent::None);
        assert_eq!(p.target_ms(), before);

        // Non-redundant late packet DOES bump jitter target.
        assert_eq!(p.push_packet(pkt(1, false), t0, true), PushEvent::None);
        assert!(p.target_ms() > before);

        // Gap of 1 packet (seq 2 played, seq 3 missing, seq 4 present) triggers PLC when buffer is low.
        assert!(matches!(p.next_frame(t0, 0), Some(DecodedFrame::Opus { ch: 2, .. })));
        assert_eq!(p.push_packet(pkt(4, false), t0, true), PushEvent::None);
        assert!(matches!(p.next_frame(t0, 0), Some(DecodedFrame::Opus { ch: 2, .. }))); // PLC for seq 3
        assert!(matches!(p.next_frame(t0, 0), Some(DecodedFrame::Opus { ch: 2, .. }))); // seq 4

        // Rate change queues the triggering PCM24 packet and reports RateChanged.
        let hi_res = PlayoutPacket {
            codec: CODEC_PCM24,
            seq: 5,
            ch: 2,
            rate: 96_000,
            payload: Bytes::from_static(&[0; 6]),
            is_redundant: false,
        };
        assert_eq!(p.push_packet(hi_res, t0, true), PushEvent::RateChanged(96_000));
        assert_eq!(p.active_rate(), 96_000);
        assert!(p.has_pending());
    }
}