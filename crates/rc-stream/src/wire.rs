//! Datagram layout. All integers are big-endian.
//!
//! - Shard (sender -> receiver): type, frame, shard index, data shard count,
//!   parity shard count, frame length in bytes, then the shard bytes.
//!   Indexes `0..data` are data shards, `data..data + parity` are parity shards.
//!   A shard sent again on request has type `T_SHARD_RESENT`, otherwise the same.
//! - Ack (receiver -> sender): type, frame, flags (bit 0: parity was needed,
//!   bit 1: shards sent again were needed), and a 4-byte `prev_mask` bitmap
//!   of recent prior frames already assembled. Sent as soon as a frame can be
//!   decoded.
//! - Resend request (receiver -> sender): type, frame, then the shard indexes
//!   wanted, 2 bytes each; none means all data shards (nothing of the frame came).
//! - Report (receiver -> sender, every 100 ms): shard and frame counts for frames
//!   the receiver has finished with since the last report, and the longest run
//!   of consecutive shards missing from any one of them.
//!   The same report includes path-scoped cumulative unique shard bytes and usable on-time frames.

pub const T_SHARD: u8 = 0x10;
pub const T_ACK: u8 = 0x11;
pub const T_REPORT: u8 = 0x12;
pub const T_AUDIO: u8 = 0x13;
pub const T_AUDIO_PCM24: u8 = 0x14;
pub const T_RESEND: u8 = 0x17;
pub const T_SHARD_RESENT: u8 = 0x18;
/// Opus audio datagram carrying primary + 1–2 historical redundant copies (RED).
pub const T_AUDIO_RED: u8 = 0x19;

/// Most shard indexes one resend request names.
pub const RESEND_MAX: usize = 256;

pub const SHARD_HDR: usize = 1 + 4 + 2 + 2 + 2 + 4 + 4;
pub const ACK_LEN: usize = 10;
pub const REPORT_LEN: usize = 16 + 8 + 8 + 8 + 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShardHeader {
    pub frame: u32,
    pub index: u16,
    pub data: u16,
    pub parity: u16,
    pub frame_len: u32,
    pub path_epoch: u32,
}

impl ShardHeader {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(T_SHARD);
        out.extend_from_slice(&self.frame.to_be_bytes());
        out.extend_from_slice(&self.index.to_be_bytes());
        out.extend_from_slice(&self.data.to_be_bytes());
        out.extend_from_slice(&self.parity.to_be_bytes());
        out.extend_from_slice(&self.frame_len.to_be_bytes());
        out.extend_from_slice(&self.path_epoch.to_be_bytes());
    }

    /// Returns the header and the shard bytes, or `None` if this is not a
    /// valid shard (sent first or again).
    pub fn parse(b: &[u8]) -> Option<(ShardHeader, &[u8])> {
        if b.len() <= SHARD_HDR || !is_shard(b) {
            return None;
        }
        let h = ShardHeader {
            frame: u32::from_be_bytes(b[1..5].try_into().ok()?),
            index: u16::from_be_bytes(b[5..7].try_into().ok()?),
            data: u16::from_be_bytes(b[7..9].try_into().ok()?),
            parity: u16::from_be_bytes(b[9..11].try_into().ok()?),
            frame_len: u32::from_be_bytes(b[11..15].try_into().ok()?),
            path_epoch: u32::from_be_bytes(b[15..19].try_into().ok()?),
        };
        let total = h.data as u32 + h.parity as u32;
        if h.data == 0 || total > u16::MAX as u32 || (h.index as u32) >= total {
            return None;
        }
        Some((h, &b[SHARD_HDR..]))
    }
}

/// A shard, sent first or again.
pub fn is_shard(b: &[u8]) -> bool {
    matches!(b.first(), Some(&T_SHARD | &T_SHARD_RESENT))
}

/// The same shard, marked as sent again.
pub fn resent_shard(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    v[0] = T_SHARD_RESENT;
    v
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ack {
    pub frame: u32,
    /// The frame needed parity shards to decode.
    pub recovered: bool,
    /// The frame needed shards sent again (its ack says nothing about the
    /// path's delay).
    pub resent: bool,
    /// Bit `i` (`0..32`) is 1 if `frame.wrapping_sub(i + 1)` has already been assembled.
    pub prev_mask: u32,
}

impl Ack {
    pub fn encode(&self) -> [u8; ACK_LEN] {
        let mut out = [0u8; ACK_LEN];
        out[0] = T_ACK;
        out[1..5].copy_from_slice(&self.frame.to_be_bytes());
        out[5] = self.recovered as u8 | (self.resent as u8) << 1;
        out[6..10].copy_from_slice(&self.prev_mask.to_be_bytes());
        out
    }

    pub fn parse(b: &[u8]) -> Option<Ack> {
        if b.len() < ACK_LEN || b[0] != T_ACK {
            return None;
        }
        Some(Ack {
            frame: u32::from_be_bytes(b[1..5].try_into().ok()?),
            recovered: b[5] & 1 != 0,
            resent: b[5] & 2 != 0,
            prev_mask: u32::from_be_bytes(b[6..10].try_into().ok()?),
        })
    }
}

/// Asks the sender for shards of `frame` again; no `shards` means all its data shards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resend {
    pub frame: u32,
    pub shards: Vec<u16>,
}

impl Resend {
    pub fn encode(&self) -> Vec<u8> {
        let n = self.shards.len().min(RESEND_MAX);
        let mut v = Vec::with_capacity(5 + 2 * n);
        v.push(T_RESEND);
        v.extend_from_slice(&self.frame.to_be_bytes());
        for s in &self.shards[..n] {
            v.extend_from_slice(&s.to_be_bytes());
        }
        v
    }

    pub fn parse(b: &[u8]) -> Option<Resend> {
        if b.len() < 5 || b[0] != T_RESEND {
            return None;
        }
        let shards = b[5..].chunks_exact(2).take(RESEND_MAX).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        Some(Resend { frame: u32::from_be_bytes(b[1..5].try_into().ok()?), shards })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Shards the sender put on the wire for the finished frames.
    pub shards_expected: u32,
    /// Shards that arrived for those frames.
    pub shards_received: u32,
    /// Frames decoded from data shards alone.
    pub frames_ok: u16,
    /// Frames that needed parity shards.
    pub frames_recovered: u16,
    /// Frames that never had enough shards.
    pub frames_failed: u16,
    /// Longest run of consecutive shards missing from one frame.
    pub max_run: u8,
    /// Unique accepted shard datagram bytes (including parity, padding and headers) in this epoch.
    pub rx_bytes: u64,
    /// Frames confirmed usable by their playout deadline in this epoch, not just assembled.
    pub valid_frames: u64,
    /// The selected path generation. All cumulative counters start over on a new path.
    pub path_epoch: u64,
    /// Subset of `valid_frames` that needed parity or selective retransmission.
    pub repaired_on_time: u64,
}

impl Report {
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(REPORT_LEN);
        v.push(T_REPORT);
        v.extend_from_slice(&self.shards_expected.to_be_bytes());
        v.extend_from_slice(&self.shards_received.to_be_bytes());
        v.extend_from_slice(&self.frames_ok.to_be_bytes());
        v.extend_from_slice(&self.frames_recovered.to_be_bytes());
        v.extend_from_slice(&self.frames_failed.to_be_bytes());
        v.push(self.max_run);
        v.extend_from_slice(&self.rx_bytes.to_be_bytes());
        v.extend_from_slice(&self.valid_frames.to_be_bytes());
        v.extend_from_slice(&self.path_epoch.to_be_bytes());
        v.extend_from_slice(&self.repaired_on_time.to_be_bytes());
        v
    }

    pub fn parse(b: &[u8]) -> Option<Report> {
        if b.len() != REPORT_LEN || b[0] != T_REPORT {
            return None;
        }
        Some(Report {
            shards_expected: u32::from_be_bytes(b[1..5].try_into().ok()?),
            shards_received: u32::from_be_bytes(b[5..9].try_into().ok()?),
            frames_ok: u16::from_be_bytes(b[9..11].try_into().ok()?),
            frames_recovered: u16::from_be_bytes(b[11..13].try_into().ok()?),
            frames_failed: u16::from_be_bytes(b[13..15].try_into().ok()?),
            max_run: b[15],
            rx_bytes: u64::from_be_bytes(b[16..24].try_into().ok()?),
            valid_frames: u64::from_be_bytes(b[24..32].try_into().ok()?),
            path_epoch: u64::from_be_bytes(b[32..40].try_into().ok()?),
            repaired_on_time: u64::from_be_bytes(b[40..48].try_into().ok()?),
        })
    }

    /// Fraction of shards lost, 0.0..=1.0.
    pub fn shard_loss(&self) -> f64 {
        if self.shards_expected == 0 {
            return 0.0;
        }
        1.0 - (self.shards_received.min(self.shards_expected) as f64 / self.shards_expected as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let h = ShardHeader { frame: 7, index: 3, data: 30, parity: 6, frame_len: 41_666, path_epoch: 19 };
        let mut v = Vec::new();
        h.write(&mut v);
        v.extend_from_slice(&[1, 2]);
        assert_eq!(ShardHeader::parse(&v), Some((h, &[1u8, 2][..])));

        let a = Ack { frame: 9, recovered: true, resent: false, prev_mask: 0xdead_beef };
        assert_eq!(Ack::parse(&a.encode()), Some(a));
        let a = Ack { frame: 9, recovered: false, resent: true, prev_mask: 0 };
        assert_eq!(Ack::parse(&a.encode()), Some(a));

        let q = Resend { frame: 12, shards: vec![0, 3, 7] };
        assert_eq!(Resend::parse(&q.encode()), Some(q));
        let all = Resend { frame: 13, shards: vec![] };
        assert_eq!(Resend::parse(&all.encode()), Some(all));

        let mut s = Vec::new();
        h.write(&mut s);
        s.extend_from_slice(&[1, 2]);
        let again = resent_shard(&s);
        assert_eq!((again[0], ShardHeader::parse(&again)), (T_SHARD_RESENT, Some((h, &[1u8, 2][..]))));

        let r = Report { shards_expected: 100, shards_received: 90, frames_ok: 2, frames_recovered: 1, frames_failed: 0, max_run: 4,
            rx_bytes: (1 << 40) + 17, valid_frames: (1 << 32) + 3, path_epoch: 0x1122334455667788, repaired_on_time: 5 };
        let encoded = r.encode();
        assert_eq!(&encoded[16..], &[
            0, 0, 1, 0, 0, 0, 0, 17, 0, 0, 0, 1, 0, 0, 0, 3,
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
            0, 0, 0, 0, 0, 0, 0, 5,
        ]);
        assert_eq!(Report::parse(&encoded), Some(r));
        assert!((r.shard_loss() - 0.1).abs() < 1e-9);
    }

    #[test]
    fn rejects_bad_shards() {
        let mut v = Vec::new();
        ShardHeader { frame: 1, index: 5, data: 3, parity: 2, frame_len: 10, path_epoch: 0 }.write(&mut v);
        v.push(0);
        assert!(ShardHeader::parse(&v).is_none(), "index past data + parity");

        let mut overflow = Vec::new();
        ShardHeader { frame: 1, index: 0, data: 32_768, parity: 32_768, frame_len: 10, path_epoch: 0 }.write(&mut overflow);
        overflow.push(0);
        assert!(ShardHeader::parse(&overflow).is_none(), "data + parity overflows u16");

        assert!(ShardHeader::parse(&[T_SHARD; 4]).is_none(), "too short");
    }

    #[test]
    fn acks_and_reports_need_their_full_length() {
        let a = Ack { frame: 42, recovered: true, resent: false, prev_mask: 0b1010_0101 }.encode();
        assert_eq!(a.len(), ACK_LEN);
        assert!(Ack::parse(&a[..ACK_LEN - 1]).is_none());
        let mut wrong = a;
        wrong[0] = T_REPORT;
        assert!(Ack::parse(&wrong).is_none());

        let r = Report { shards_expected: 10, ..Default::default() }.encode();
        assert_eq!(r.len(), REPORT_LEN);
        assert!((0..REPORT_LEN).all(|n| Report::parse(&r[..n]).is_none()));
        let mut wrong = r.clone();
        wrong[0] = T_ACK;
        assert!(Report::parse(&wrong).is_none());
    }
}
