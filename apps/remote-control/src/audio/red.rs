use std::collections::VecDeque;

use rc_stream::wire::{T_AUDIO, T_AUDIO_RED};

pub use rc_audio::decode_audio_datagram;

/// Maximum total datagram size (in bytes) when attaching redundant audio copies.
///
/// Fits comfortably inside a single QUIC datagram over the 1380-byte UDP relay ceiling
/// (`max_datagram_size <= ~1342` bytes) while giving room for bitrate transition frames.
pub const MAX_RED_DATAGRAM: usize = 1280;

/// Duration (in ms) that a path switch holds redundancy at level 2.
pub const PATH_BOOST_MS: u64 = 3000;

const SILENCE_GAP_MS: u64 = 100;
const DECAY_2_TO_1_MS: u64 = 8000;
const DECAY_1_TO_0_MS: u64 = 6000;
const TIMEOUT_ESCALATE_MS: u64 = 2000;

/// Stateful encoder that bundles up to 2 prior Opus frames into `T_AUDIO_RED` datagrams,
/// falling back to plain `T_AUDIO` when redundancy is 0, unavailable, or exceeds MTU.
#[derive(Debug, Default)]
pub struct RedEncoder {
    /// Recent frames stored newest-first (`[seq - 1, seq - 2]`).
    history: VecDeque<Vec<u8>>,
    last_seq: Option<u16>,
    last_ms: Option<u64>,
    last_ch: Option<u8>,
}

impl RedEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.history.clear();
        self.last_seq = None;
        self.last_ms = None;
        self.last_ch = None;
    }

    #[cfg(test)]
    pub fn encode(
        &mut self,
        seq: u16,
        ch: u8,
        payload: &[u8],
        level: u8,
        now_ms: u64,
    ) -> Vec<u8> {
        self.encode_with_limit(seq, ch, payload, level, now_ms, MAX_RED_DATAGRAM)
    }

    pub fn encode_with_limit(
        &mut self,
        seq: u16,
        ch: u8,
        payload: &[u8],
        level: u8,
        now_ms: u64,
        max_datagram: usize,
    ) -> Vec<u8> {
        let discontinuity = self.last_seq.is_some_and(|prev| seq != prev.wrapping_add(1))
            || self.last_ms.is_some_and(|prev| now_ms.saturating_sub(prev) > SILENCE_GAP_MS)
            || self.last_ch.is_some_and(|prev| prev != ch);
        if discontinuity {
            self.history.clear();
        }

        let max_copies = (level as usize).min(2).min(self.history.len());
        let mut copies = 0usize;
        let mut red_len = 5usize.saturating_add(2).saturating_add(payload.len());

        if !payload.is_empty() && payload.len() <= u16::MAX as usize {
            for copy in self.history.iter().take(max_copies) {
                if copy.is_empty() || copy.len() > u16::MAX as usize {
                    break;
                }
                let next_len = red_len.saturating_add(2).saturating_add(copy.len());
                if next_len > max_datagram {
                    break;
                }
                red_len = next_len;
                copies += 1;
            }
        }

        let out = if copies == 0 {
            let mut pkt = Vec::with_capacity(4 + payload.len());
            pkt.push(T_AUDIO);
            pkt.extend_from_slice(&seq.to_be_bytes());
            pkt.push(ch);
            pkt.extend_from_slice(payload);
            pkt
        } else {
            let count = (1 + copies) as u8;
            let mut pkt = Vec::with_capacity(red_len);
            pkt.push(T_AUDIO_RED);
            pkt.extend_from_slice(&seq.to_be_bytes());
            pkt.push(ch);
            pkt.push(count);
            pkt.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            pkt.extend_from_slice(payload);
            for copy in self.history.iter().take(copies) {
                pkt.extend_from_slice(&(copy.len() as u16).to_be_bytes());
                pkt.extend_from_slice(copy);
            }
            pkt
        };

        if !payload.is_empty() {
            let mut slot = if self.history.len() == 2 {
                self.history.pop_back().unwrap()
            } else {
                Vec::with_capacity(payload.len())
            };
            slot.clear();
            slot.extend_from_slice(payload);
            self.history.push_front(slot);
        } else {
            self.history.clear();
        }
        self.last_seq = Some(seq);
        self.last_ms = Some(now_ms);
        self.last_ch = Some(ch);

        out
    }
}

/// Adaptive redundancy level controller (`0..=2`) with hysteresis and path-switch boost.
#[derive(Debug, Default)]
pub struct RedLevelCtrl {
    level: u8,
    last_high_loss_ms: Option<u64>,
    last_any_loss_ms: Option<u64>,
    path_boost_until_ms: Option<u64>,
    last_timeout_ms: Option<u64>,
}

impl RedLevelCtrl {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn level(&self) -> u8 {
        self.level
    }

    pub fn on_path_change(&mut self, now_ms: u64) {
        self.level = 2;
        let until = now_ms.saturating_add(PATH_BOOST_MS);
        self.path_boost_until_ms = Some(
            self.path_boost_until_ms
                .map_or(until, |prev| prev.max(until)),
        );
    }

    pub fn on_report(&mut self, expected: u32, lost: u32, max_run: u8, now_ms: u64) {
        let loss = if expected > 0 {
            lost as f64 / expected as f64
        } else {
            0.0
        };

        if loss >= 0.05 || max_run >= 2 {
            self.level = 2;
            self.last_high_loss_ms = Some(now_ms);
            self.last_any_loss_ms = Some(now_ms);
        } else if loss >= 0.01 || lost > 0 || max_run >= 1 {
            self.level = self.level.max(1);
            self.last_any_loss_ms = Some(now_ms);
            if loss >= 0.02 {
                self.last_high_loss_ms = Some(now_ms);
            }
        }

        self.tick(now_ms);
    }

    pub fn on_timeout(&mut self, now_ms: u64) {
        let repeat = self
            .last_timeout_ms
            .is_some_and(|prev| now_ms.saturating_sub(prev) <= TIMEOUT_ESCALATE_MS);
        self.last_timeout_ms = Some(now_ms);
        self.last_any_loss_ms = Some(now_ms);
        if repeat {
            self.level = 2;
            self.last_high_loss_ms = Some(now_ms);
        } else {
            self.level = self.level.max(1);
        }
    }

    pub fn tick(&mut self, now_ms: u64) -> u8 {
        if let Some(until) = self.path_boost_until_ms {
            if now_ms < until {
                return self.level;
            }
            self.path_boost_until_ms = None;
        }

        if self.level == 2 {
            let can_step_down = self
                .last_high_loss_ms
                .is_none_or(|t| now_ms.saturating_sub(t) >= DECAY_2_TO_1_MS);
            if can_step_down {
                self.level = 1;
                // Hold level 1 for at least DECAY_1_TO_0_MS before stepping down to 0.
                self.last_any_loss_ms = Some(
                    self.last_any_loss_ms
                        .map_or(now_ms, |prev| prev.max(now_ms)),
                );
            }
        } else if self.level == 1 {
            let can_step_down = self
                .last_any_loss_ms
                .is_none_or(|t| now_ms.saturating_sub(t) >= DECAY_1_TO_0_MS);
            if can_step_down {
                self.level = 0;
            }
        }

        self.level
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use rc_audio::RedFrame;

    use super::*;

    #[test]
    fn level_zero_emits_plain_t_audio() {
        let mut enc = RedEncoder::new();
        let p1 = enc.encode(10, 2, b"abc", 0, 100);
        assert_eq!(p1, vec![T_AUDIO, 0, 10, 2, b'a', b'b', b'c']);

        let p2 = enc.encode(11, 2, b"defg", 0, 120);
        assert_eq!(p2, vec![T_AUDIO, 0, 11, 2, b'd', b'e', b'f', b'g']);

        let decoded = decode_audio_datagram(&Bytes::from(p2)).unwrap();
        assert_eq!(
            decoded,
            vec![RedFrame {
                seq: 11,
                ch: 2,
                payload: Bytes::from_static(b"defg"),
                is_redundant: false,
            }]
        );
    }

    #[test]
    fn level_one_and_two_round_trip_with_wraparound() {
        let mut enc = RedEncoder::new();

        // First packet has no history -> plain T_AUDIO.
        let p0 = enc.encode(u16::MAX - 1, 2, b"f0", 2, 0);
        assert_eq!(p0[0], T_AUDIO);

        // Second packet at level 1 -> primary + 1 historical copy.
        let p1 = enc.encode(u16::MAX, 2, b"f1", 1, 20);
        assert_eq!(p1[0], T_AUDIO_RED);
        let d1 = decode_audio_datagram(&Bytes::from(p1)).unwrap();
        assert_eq!(
            d1,
            vec![
                RedFrame {
                    seq: u16::MAX - 1,
                    ch: 2,
                    payload: Bytes::from_static(b"f0"),
                    is_redundant: true,
                },
                RedFrame {
                    seq: u16::MAX,
                    ch: 2,
                    payload: Bytes::from_static(b"f1"),
                    is_redundant: false,
                },
            ]
        );

        // Third packet wraps seq to 0 at level 2 -> oldest-to-newest: [MAX-1, MAX, 0].
        let p2 = enc.encode(0, 2, b"f2", 2, 40);
        assert_eq!(p2[0], T_AUDIO_RED);
        let d2 = decode_audio_datagram(&Bytes::from(p2)).unwrap();
        assert_eq!(
            d2,
            vec![
                RedFrame {
                    seq: u16::MAX - 1,
                    ch: 2,
                    payload: Bytes::from_static(b"f0"),
                    is_redundant: true,
                },
                RedFrame {
                    seq: u16::MAX,
                    ch: 2,
                    payload: Bytes::from_static(b"f1"),
                    is_redundant: true,
                },
                RedFrame {
                    seq: 0,
                    ch: 2,
                    payload: Bytes::from_static(b"f2"),
                    is_redundant: false,
                },
            ]
        );

        // Fourth packet wraps seq to 1 at level 2 -> oldest-to-newest: [MAX, 0, 1].
        let p3 = enc.encode(1, 2, b"f3", 2, 60);
        let d3 = decode_audio_datagram(&Bytes::from(p3)).unwrap();
        assert_eq!(
            d3,
            vec![
                RedFrame {
                    seq: u16::MAX,
                    ch: 2,
                    payload: Bytes::from_static(b"f1"),
                    is_redundant: true,
                },
                RedFrame {
                    seq: 0,
                    ch: 2,
                    payload: Bytes::from_static(b"f2"),
                    is_redundant: true,
                },
                RedFrame {
                    seq: 1,
                    ch: 2,
                    payload: Bytes::from_static(b"f3"),
                    is_redundant: false,
                },
            ]
        );
    }

    #[test]
    fn silence_gap_seq_jump_channel_switch_and_reset_clear_history() {
        let mut enc = RedEncoder::new();

        // Build up 2 frames of history.
        assert_eq!(enc.encode(1, 2, b"a", 2, 0)[0], T_AUDIO);
        assert_eq!(enc.encode(2, 2, b"b", 2, 20)[0], T_AUDIO_RED);

        // Exactly 100ms is NOT a silence gap.
        let ok = enc.encode(3, 2, b"c", 2, 120);
        assert_eq!(ok[0], T_AUDIO_RED);
        assert_eq!(decode_audio_datagram(&Bytes::from(ok)).unwrap().len(), 3);

        // >100ms clears history: first post-silence packet is plain T_AUDIO.
        let after_gap = enc.encode(4, 2, b"d", 2, 221);
        assert_eq!(after_gap[0], T_AUDIO);
        let after_gap2 = enc.encode(5, 2, b"e", 2, 241);
        assert_eq!(after_gap2[0], T_AUDIO_RED);
        assert_eq!(
            decode_audio_datagram(&Bytes::from(after_gap2))
                .unwrap()
                .iter()
                .map(|f| f.seq)
                .collect::<Vec<_>>(),
            vec![4, 5]
        );

        // Seq jump clears history.
        let after_jump = enc.encode(7, 2, b"f", 2, 261);
        assert_eq!(after_jump[0], T_AUDIO);

        // Channel switch clears history.
        let after_ch = enc.encode(8, 1, b"g", 2, 281);
        assert_eq!(after_ch[0], T_AUDIO);

        // Explicit reset clears history.
        let p9 = enc.encode(9, 1, b"h", 2, 301);
        assert_eq!(p9[0], T_AUDIO_RED);
        enc.reset();
        let p10 = enc.encode(10, 1, b"i", 2, 321);
        assert_eq!(p10[0], T_AUDIO);
    }

    #[test]
    fn oversized_payload_respects_max_red_datagram() {
        let mut enc = RedEncoder::new();

        // Three 500-byte frames: primary (5+2+500 = 507) + 1 copy (502) = 1009 <= 1150,
        // adding a 2nd copy (502) = 1511 > 1150 -> truncates to 1 historical copy (count = 2).
        let big = vec![0xAAu8; 500];
        let _ = enc.encode(1, 2, &big, 2, 0);
        let _ = enc.encode(2, 2, &big, 2, 20);
        let pkt = enc.encode(3, 2, &big, 2, 40);
        assert!(pkt.len() <= MAX_RED_DATAGRAM);
        assert_eq!(pkt[0], T_AUDIO_RED);
        let decoded = decode_audio_datagram(&Bytes::from(pkt)).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].seq, 2);
        assert!(decoded[0].is_redundant);
        assert_eq!(decoded[1].seq, 3);
        assert!(!decoded[1].is_redundant);

        // If even primary + 1 historical copy exceeds MAX_RED_DATAGRAM, emit plain T_AUDIO.
        let mut enc2 = RedEncoder::new();
        let huge = vec![0xBBu8; 700];
        let _ = enc2.encode(10, 2, &huge, 2, 0);
        let pkt2 = enc2.encode(11, 2, &huge, 2, 20);
        assert_eq!(pkt2[0], T_AUDIO);
        assert_eq!(pkt2.len(), 4 + 700);
    }

    #[test]
    fn level_ctrl_escalation_hysteresis_and_path_boost() {
        let mut ctrl = RedLevelCtrl::new();
        assert_eq!(ctrl.level(), 0);

        // Minor loss -> level 1.
        ctrl.on_report(100, 1, 1, 1000);
        assert_eq!(ctrl.level(), 1);

        // Clean for 5999 ms -> still 1; at 6000 ms -> decays to 0.
        ctrl.on_report(100, 0, 0, 6999);
        assert_eq!(ctrl.level(), 1);
        ctrl.on_report(100, 0, 0, 7000);
        assert_eq!(ctrl.level(), 0);

        // High loss (>= 5% or max_run >= 2) -> immediate level 2.
        ctrl.on_report(100, 5, 1, 10_000);
        assert_eq!(ctrl.level(), 2);

        // Moderate loss (2..5%) keeps level 2 from decaying.
        ctrl.on_report(100, 3, 1, 15_000);
        assert_eq!(ctrl.level(), 2);
        assert_eq!(ctrl.tick(22_999), 2);
        assert_eq!(ctrl.tick(23_000), 1);

        // Then 6000 ms clean -> decays 1 -> 0.
        assert_eq!(ctrl.tick(28_999), 1);
        assert_eq!(ctrl.tick(29_000), 0);

        // Path switch boosts to level 2 for at least 3000 ms.
        ctrl.on_path_change(30_000);
        assert_eq!(ctrl.level(), 2);
        ctrl.on_report(100, 0, 0, 32_999);
        assert_eq!(ctrl.level(), 2);
        assert_eq!(ctrl.tick(33_000), 1);
        assert_eq!(ctrl.tick(39_000), 0);

        // Single timeout -> 1; repeat timeout within 2000 ms -> 2.
        ctrl.on_timeout(40_000);
        assert_eq!(ctrl.level(), 1);
        ctrl.on_timeout(41_500);
        assert_eq!(ctrl.level(), 2);
        assert_eq!(ctrl.tick(49_499), 2);
        assert_eq!(ctrl.tick(49_500), 1);
        assert_eq!(ctrl.tick(55_500), 0);
    }

    #[test]
    fn stereo_opus_dynamic_bitrate_enables_red_copies() {
        use super::super::codec::{Encoder, FRAME_SAMPLES, MAX_PACKET_BYTES, SAMPLE_RATE};

        let mut opus = Encoder::new(2).unwrap();
        let mut red = RedEncoder::new();
        let mut out = [0u8; MAX_PACKET_BYTES];

        // Rich stereo audio (different multi-tone frequencies per channel) so Opus uses
        // its full target bitrate rather than compressing silence.
        let mut pcm = vec![0.0f32; FRAME_SAMPLES * 2];
        let fill_frame = |idx: u32, pcm: &mut [f32]| {
            let base = idx as usize * FRAME_SAMPLES;
            for i in 0..FRAME_SAMPLES {
                let t = (base + i) as f32 / SAMPLE_RATE as f32;
                let l = 0.35 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
                    + 0.25 * (2.0 * std::f32::consts::PI * 3310.0 * t).sin()
                    + 0.20 * (2.0 * std::f32::consts::PI * 9870.0 * t).sin();
                let r = 0.35 * (2.0 * std::f32::consts::PI * 660.0 * t).sin()
                    + 0.25 * (2.0 * std::f32::consts::PI * 5120.0 * t).sin()
                    + 0.20 * (2.0 * std::f32::consts::PI * 12450.0 * t).sin();
                pcm[2 * i] = l;
                pcm[2 * i + 1] = r;
            }
        };

        // Level 0: full 256 kbps stereo, plain T_AUDIO.
        assert_eq!(opus.bitrate_bps(), 256_000);
        for i in 0..5u32 {
            fill_frame(i, &mut pcm);
            let n = opus.encode(2, &pcm, &mut out).unwrap();
            let pkt = red.encode(i as u16, 2, &out[..n], 0, i as u64 * 20);
            assert_eq!(pkt[0], T_AUDIO);
        }

        // Level 1: dynamically drops to 160 kbps so primary + 1 redundant copy fits.
        opus.set_red_level(1);
        assert_eq!(opus.bitrate_bps(), 160_000);
        for i in 5..12u32 {
            fill_frame(i, &mut pcm);
            let n = opus.encode(2, &pcm, &mut out).unwrap();
            let pkt = red.encode(i as u16, 2, &out[..n], 1, i as u64 * 20);
            assert!(pkt.len() <= MAX_RED_DATAGRAM);
            assert_eq!(pkt[0], T_AUDIO_RED, "frame {i} should carry RED1 copy");
            let frames = decode_audio_datagram(&Bytes::from(pkt)).unwrap();
            assert_eq!(frames.len(), 2, "frame {i} must carry primary + 1 redundant copy");
        }

        // Level 2: dynamically drops to 112 kbps so primary + 2 redundant copies fit
        // even under a conservative 1150-byte QUIC initial-MTU datagram limit.
        opus.set_red_level(2);
        assert_eq!(opus.bitrate_bps(), 112_000);
        for i in 12..20u32 {
            fill_frame(i, &mut pcm);
            let n = opus.encode(2, &pcm, &mut out).unwrap();
            let pkt = red.encode(i as u16, 2, &out[..n], 2, i as u64 * 20);
            let pkt_len = pkt.len();
            assert!(pkt_len <= MAX_RED_DATAGRAM);
            assert_eq!(pkt[0], T_AUDIO_RED, "frame {i} should carry RED2 copies");
            let frames = decode_audio_datagram(&Bytes::from(pkt)).unwrap();
            if i >= 14 {
                assert!(pkt_len <= 1150, "steady RED2 packet ({pkt_len} B) should fit 1200-MTU floor");
                assert_eq!(frames.len(), 3, "frame {i} must carry primary + 2 redundant copies");
            }
        }

        // Recovery to level 0 restores full 256 kbps stereo.
        opus.set_red_level(0);
        assert_eq!(opus.bitrate_bps(), 256_000);
    }
}
