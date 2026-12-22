//! Forward error correction for one video frame.
//!
//! A frame is cut into equal data shards that each fit in one datagram, and
//! Reed-Solomon parity shards are added. The receiver can rebuild the frame from
//! any `data` of the `data + parity` shards, so a lost datagram does not cost a
//! retransmission round trip.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};

use crate::wire::{Report, SHARD_HDR, ShardHeader, T_SHARD_RESENT};

/// Upper bound on data shards per frame (about 45 MB at 1400-byte datagrams).
const MAX_DATA_SHARDS: usize = 32_768;

/// Exact application-datagram geometry for one frame, including shard headers and padding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShardLayout {
    frame_len: u32,
    k: usize,
    shard_size: usize,
    m: usize,
}

impl ShardLayout {
    /// Data-only layout. The MTU includes the shard header; RS payloads must be even.
    pub fn new(frame_len: usize, max_datagram: usize) -> Self {
        assert!(max_datagram >= SHARD_HDR + 2, "datagram too small");
        let max_payload = (max_datagram - SHARD_HDR) & !1;
        let k = frame_len.div_ceil(max_payload).max(1);
        assert!(k <= MAX_DATA_SHARDS, "frame too large");
        let frame_len = u32::try_from(frame_len).expect("frame length must fit the wire header");
        let shard_size = (frame_len as usize).div_ceil(k).max(2).next_multiple_of(2);
        Self { frame_len, k, shard_size, m: 0 }
    }

    pub fn with_parity(mut self, count: usize) -> Self {
        self.m = count.min(MAX_DATA_SHARDS).min(u16::MAX as usize - self.k);
        self
    }

    pub fn data_shards(self) -> usize { self.k }
    pub fn parity_shards(self) -> usize { self.m }
    pub fn shard_size(self) -> usize { self.shard_size }
    pub fn datagram_size(self) -> usize { SHARD_HDR + self.shard_size }
    pub fn wire_bytes(self) -> usize { (self.k + self.m) * self.datagram_size() }
}

/// Buys whole repair datagrams from explicit per-frame byte grants, never from elapsed time.
pub(crate) struct ParityBudget {
    window: Duration,
    // Timestamp of the oldest unspent grant. Adding bytes must not renew old credit.
    carry: Option<(Instant, usize)>,
}

impl ParityBudget {
    pub(crate) fn new(playout_window: Duration) -> Self {
        Self { window: playout_window, carry: None }
    }

    /// A zero grant disables repair and clears credit. Keep only sub-datagram change:
    /// full packets in excess of the RS/wire caps cannot be banked for another frame.
    pub(crate) fn allocate(&mut self, layout: ShardLayout, bytes: usize, now: Instant) -> ShardLayout {
        let previous = self.carry.take();
        if bytes == 0 {
            return layout.with_parity(0);
        }
        let (since, credit) = previous.filter(|(at, _)| now.duration_since(*at) < self.window)
            .unwrap_or((now, 0));
        let available = bytes.saturating_add(credit);
        let cost = layout.datagram_size();
        let layout = layout.with_parity(available / cost);
        let change = available % cost;
        if change != 0 {
            let oldest = if layout.m * cost >= credit { now } else { since };
            self.carry = Some((oldest, change));
        }
        layout
    }
}

/// Equal-length wire datagrams in frame order, all backed by one allocation.
pub struct EncodedFrame {
    pub slab: Vec<u8>,
    pub pkt_len: usize,
}

impl EncodedFrame {
    pub fn iter(&self) -> std::slice::ChunksExact<'_, u8> {
        self.slab.chunks_exact(self.pkt_len)
    }
}

impl std::ops::Index<usize> for EncodedFrame {
    type Output = [u8];

    fn index(&self, index: usize) -> &[u8] {
        self.iter().nth(index).expect("shard index out of range")
    }
}

/// Reusable Reed-Solomon frame encoder that caches its working buffers across
/// frames and writes each shard directly into its outgoing datagram buffer.
#[derive(Default)]
pub struct FrameEncoder {
    rs: Option<ReedSolomonEncoder>,
}

impl FrameEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Encodes with the exact layout charged by the caller's byte ledger.
    pub fn encode_frame_parts_with_layout(
        &mut self,
        frame: u32,
        path_epoch: u32,
        header: &[u8],
        body: &[u8],
        layout: ShardLayout,
    ) -> EncodedFrame {
        let total_len = layout.frame_len as usize;
        assert_eq!(header.len().checked_add(body.len()), Some(total_len), "layout is for a different frame length");
        let (k, m, shard_len) = (layout.k, layout.m, layout.shard_size);
        let mut rs = if m > 0 {
            if self.rs.as_mut().is_none_or(|rs| rs.reset(k, m, shard_len).is_err()) {
                self.rs = Some(ReedSolomonEncoder::new(k, m, shard_len).expect("shard counts and sizes are valid"));
            }
            self.rs.as_mut()
        } else {
            None
        };

        let pkt_len = layout.datagram_size();
        let mut slab = Vec::with_capacity(layout.wire_bytes());
        for i in 0..k {
            ShardHeader {
                frame,
                index: i as u16,
                data: k as u16,
                parity: m as u16,
                frame_len: total_len as u32,
                path_epoch,
            }
            .write(&mut slab);
            let start = (i * shard_len).min(total_len);
            let end = (start + shard_len).min(total_len);
            if start < header.len() {
                slab.extend_from_slice(&header[start..end.min(header.len())]);
            }
            if end > header.len() {
                slab.extend_from_slice(&body[start.saturating_sub(header.len())..end - header.len()]);
            }
            slab.resize((i + 1) * pkt_len, 0);
            if let Some(rs) = rs.as_mut() {
                rs.add_original_shard(&slab[i * pkt_len + SHARD_HDR..]).expect("shard count and size are valid");
            }
        }

        if let Some(rs) = rs {
            let result = rs.encode().expect("shard counts and sizes are valid");
            for (j, parity_shard) in result.recovery_iter().enumerate() {
                ShardHeader {
                    frame,
                    index: u16::try_from(k + j).expect("total shards fit in u16"),
                    data: k as u16,
                    parity: m as u16,
                    frame_len: total_len as u32,
                    path_epoch,
                }
                .write(&mut slab);
                slab.extend_from_slice(parity_shard);
            }
        }

        EncodedFrame { slab, pkt_len }
    }
}

/// A frame the receiver can hand to the decoder.
#[derive(Debug)]
pub struct Completed {
    pub frame: u32,
    pub path_epoch: u64,
    pub data: Vec<u8>,
    /// Parity shards were needed.
    pub recovered: bool,
    /// Shards sent again were needed.
    pub resent: bool,
}

// Most frames fit in one word; larger bitmaps are sized once from the wire header.
struct ShardBits {
    first: u64,
    tail: Box<[u64]>,
}

impl ShardBits {
    fn new(count: usize) -> Self {
        Self { first: 0, tail: vec![0; (count - 1) / 64].into_boxed_slice() }
    }

    fn has(&self, i: usize) -> bool {
        let word = if i < 64 { self.first } else { self.tail[i / 64 - 1] };
        word & (1 << (i % 64)) != 0
    }

    fn insert(&mut self, i: usize) {
        let word = if i < 64 { &mut self.first } else { &mut self.tail[i / 64 - 1] };
        *word |= 1 << (i % 64);
    }
}

#[derive(Default)]
struct SlabPool(Mutex<Vec<Vec<u8>>>);

impl SlabPool {
    fn take(&self, len: usize) -> Vec<u8> {
        let mut free = self.0.lock().unwrap();
        let mut slab = free.iter().enumerate().min_by_key(|(_, v)| {
            (v.capacity() < len, v.capacity().abs_diff(len))
        }).map(|(i, _)| i).map(|i| free.swap_remove(i)).unwrap_or_default();
        drop(free);
        if slab.len() < len {
            slab.resize(len, 0);
        }
        slab
    }

    fn put(&self, slab: Vec<u8>) {
        const BUDGET: usize = 8 << 20;
        let cap = slab.capacity();
        if cap == 0 || cap > BUDGET { return; }
        let mut free = self.0.lock().unwrap();
        if free.len() < 32 && free.iter().map(Vec::capacity).sum::<usize>() <= BUDGET - cap {
            free.push(slab);
        }
    }
}

struct RecyclableData {
    data: Vec<u8>,
    pool: Arc<SlabPool>,
}

impl AsRef<[u8]> for RecyclableData {
    fn as_ref(&self) -> &[u8] { &self.data }
}

impl Drop for RecyclableData {
    fn drop(&mut self) { self.pool.put(std::mem::take(&mut self.data)); }
}

struct Partial {
    data: u16,
    parity: u16,
    frame_len: u32,
    shard_len: usize,
    /// Data shards are contiguous; the complete frame moves directly to the decoder.
    slab: Vec<u8>,
    parity_slab: Vec<u8>,
    /// Shards here, sent first or again.
    seen: ShardBits,
    /// Shards that came the first time they were sent: what the loss report counts.
    first: ShardBits,
    received: u16,
    data_received: u16,
    resent_used: bool,
    /// When the latest shard of this frame came in.
    last_at: Instant,
    /// `Some(recovered)` once the frame has been handed out.
    done: Option<bool>,
}

impl Partial {
    fn assemble(&mut self) -> Vec<u8> {
        let mut out = std::mem::take(&mut self.slab);
        out.truncate((self.frame_len as usize).min(self.data as usize * self.shard_len));
        out
    }

    fn try_recover(&mut self, decoder: &mut Option<ReedSolomonDecoder>) -> Option<Vec<u8>> {
        let (k, m, sl) = (self.data as usize, self.parity as usize, self.shard_len);
        if let Some(rs) = decoder.as_mut()
            && rs.reset(k, m, sl).is_err()
        {
            *decoder = None;
            return None;
        }
        let rs = match decoder {
            Some(rs) => rs,
            None => decoder.insert(ReedSolomonDecoder::new(k, m, sl).ok()?),
        };
        for i in 0..k {
            if self.seen.has(i) {
                rs.add_original_shard(i, &self.slab[i * sl..(i + 1) * sl]).ok()?;
            }
        }
        for j in 0..m {
            if self.seen.has(k + j) {
                rs.add_recovery_shard(j, &self.parity_slab[j * sl..(j + 1) * sl]).ok()?;
            }
        }
        for (i, shard) in rs.decode().ok()?.restored_original_iter() {
            self.slab[i * sl..(i + 1) * sl].copy_from_slice(shard);
        }
        Some(self.assemble())
    }
}

/// Collects shards and hands out each frame as soon as it can be decoded.
/// Nothing is held back for ordering: a frame that completes is returned at once.
pub struct Assembler {
    frames: HashMap<u32, Partial>,
    retired: HashSet<u32>,
    newest_retired: u32,
    retired_floor: Option<u32>,
    linger: Duration,
    pending: Report,
    expected_epoch: Option<u64>,
    pool: Arc<SlabPool>,
    decoder: Option<ReedSolomonDecoder>,
    expired: Vec<u32>,
}

impl Assembler {
    /// `linger`: how long a frame is kept after its latest shard, to count late
    /// shards, before it goes into the loss report. Counting from the latest
    /// shard rather than the first lets a large frame on a slow link finish
    /// arriving instead of being written off half way.
    pub fn new(linger: Duration) -> Self {
        Assembler {
            frames: HashMap::new(), retired: HashSet::new(), newest_retired: 0, retired_floor: None, linger,
            pending: Report::default(), expected_epoch: None, pool: Arc::default(), decoder: None, expired: Vec::new(),
        }
    }

    /// Retains the frame without copying and returns its slab after the last consumer drops it.
    pub fn pooled_data(&self, data: Vec<u8>) -> impl AsRef<[u8]> + Send + Sync + use<> {
        RecyclableData { data, pool: self.pool.clone() }
    }

    /// See `new`.
    pub fn set_linger(&mut self, linger: Duration) {
        self.linger = linger;
    }

    /// Whether some frame is still kept (see `new`) and will go into a report.
    pub fn has_partials(&self) -> bool {
        !self.frames.is_empty()
    }

    pub fn path_epoch(&self) -> u64 {
        self.pending.path_epoch
    }

    pub fn accepts_path_epoch(&self, epoch: u64) -> bool {
        epoch == self.pending.path_epoch || self.expected_epoch == Some(epoch)
    }

    /// Prepare to accept datagrams stamped with `epoch` as soon as the host switches,
    /// avoiding a 1-RTT silent drop window before `PathEpochAck` returns.
    pub fn expect_path_epoch(&mut self, epoch: u64) {
        self.expected_epoch = (epoch > self.pending.path_epoch).then_some(epoch);
    }

    /// Only the path owner changes generation; a late datagram or delayed ack must never switch it back.
    pub fn set_path_epoch(&mut self, epoch: u64) {
        if epoch < self.pending.path_epoch {
            return;
        }
        if self.expected_epoch.is_none_or(|e| e <= epoch) {
            self.expected_epoch = None;
        }
        if epoch != self.pending.path_epoch {
            self.frames.clear();
            self.retired.clear();
            self.retired_floor = None;
            self.pending = Report { path_epoch: epoch, ..Default::default() };
        }
    }

    /// Called once per usable on-time frame by the consumer, not by the assembler.
    pub fn note_valid_frame(&mut self, epoch: u64, repaired: bool) {
        if epoch == self.pending.path_epoch {
            self.pending.valid_frames += 1;
            if repaired {
                self.pending.repaired_on_time += 1;
            }
        }
    }

    fn is_retired(&self, frame: u32) -> bool {
        self.retired.contains(&frame) || self.retired_floor.is_some_and(|floor|
            (frame.wrapping_sub(floor) as i32) < 0 && !self.frames.contains_key(&frame))
    }

    /// Attributes the packet strictly by the `path_epoch` stamped in its wire header.
    pub fn push(&mut self, datagram: &[u8], now: Instant) -> Option<Completed> {
        let (h, body) = ShardHeader::parse(datagram)?;
        let pkt_epoch = u64::from(h.path_epoch);
        if self.expected_epoch == Some(pkt_epoch) {
            self.set_path_epoch(pkt_epoch);
        }
        if pkt_epoch != self.pending.path_epoch || self.is_retired(h.frame) {
            return None;
        }
        let resent = datagram[0] == T_SHARD_RESENT;
        let total = h.data as usize + h.parity as usize;
        let data_bytes = (h.data as usize).checked_mul(body.len())?;
        let parity_bytes = (h.parity as usize).checked_mul(body.len())?;
        let p = self.frames.entry(h.frame).or_insert_with(|| Partial {
            data: h.data,
            parity: h.parity,
            frame_len: h.frame_len,
            shard_len: body.len(),
            slab: self.pool.take(data_bytes),
            parity_slab: Vec::new(),
            seen: ShardBits::new(total),
            first: ShardBits::new(total),
            received: 0,
            data_received: 0,
            resent_used: false,
            last_at: now,
            done: None,
        });
        let i = h.index as usize;
        if p.data != h.data || p.parity != h.parity || p.shard_len != body.len() {
            return None;
        }
        if !resent {
            p.first.insert(i);
        }
        if p.seen.has(i) {
            return None;
        }
        self.pending.rx_bytes += datagram.len() as u64;
        p.seen.insert(i);
        p.last_at = now;
        p.received += 1;
        if i < p.data as usize {
            p.data_received += 1;
        }
        if p.done.is_some() {
            return None;
        }
        p.resent_used |= resent;
        let (slab, index) = if i < h.data as usize {
            (&mut p.slab, i)
        } else {
            if p.parity_slab.is_empty() { p.parity_slab = self.pool.take(parity_bytes); }
            (&mut p.parity_slab, i - h.data as usize)
        };
        slab[index * p.shard_len..(index + 1) * p.shard_len].copy_from_slice(body);
        let (data, recovered) = if p.data_received == p.data {
            (p.assemble(), false)
        } else if p.parity > 0 && p.received >= p.data {
            (p.try_recover(&mut self.decoder)?, true)
        } else {
            return None;
        };
        self.pool.put(std::mem::take(&mut p.parity_slab));
        p.done = Some(recovered);
        Some(Completed { frame: h.frame, path_epoch: u64::from(h.path_epoch), data, recovered, resent: p.resent_used })
    }

    /// The shards of `frame` to ask for again: as many of the missing ones
    /// as it still needs (data shards first) and one more, in case one of
    /// them is lost too. Empty when nothing of it came: then all its data
    /// shards. `None` when it is complete or already given up.
    pub fn wanted(&self, frame: u32) -> Option<Vec<u16>> {
        if self.is_retired(frame) {
            return None;
        }
        let Some(p) = self.frames.get(&frame) else { return Some(Vec::new()) };
        if p.done.is_some() {
            return None;
        }
        let need = (p.data.saturating_sub(p.received)).max(1) as usize + 1;
        Some(
            (0..p.data as usize + p.parity as usize)
                .filter(|&i| !p.seen.has(i))
                .take(need.min(crate::wire::RESEND_MAX))
                .map(|i| i as u16)
                .collect(),
        )
    }

    /// Moves frames with no shard for more than `linger` into the report.
    pub fn expire(&mut self, now: Instant) {
        let linger = self.linger;
        self.expired.extend(self.frames.iter().filter(|(_, p)| now.duration_since(p.last_at) > linger).map(|(f, _)| *f));
        for f in self.expired.drain(..) {
            let p = self.frames.remove(&f).expect("listed above");
            let r = &mut self.pending;
            r.shards_expected += p.data as u32 + p.parity as u32;
            let mut run = 0u8;
            for i in 0..p.data as usize + p.parity as usize {
                if p.first.has(i) {
                    r.shards_received += 1;
                    run = 0;
                } else {
                    run = run.saturating_add(1);
                    r.max_run = r.max_run.max(run);
                }
            }
            self.pool.put(p.slab);
            self.pool.put(p.parity_slab);
            // A frame saved by shards sent again was more than parity could
            // repair: the sender should hear of it like of a lost one.
            match p.done {
                Some(_) if p.resent_used => r.frames_failed += 1,
                Some(false) => r.frames_ok += 1,
                Some(true) => r.frames_recovered += 1,
                None => r.frames_failed += 1,
            }
            if self.retired.is_empty() || (f.wrapping_sub(self.newest_retired) as i32) > 0 {
                self.newest_retired = f;
            }
            self.retired.insert(f);
        }
        if self.retired.len() > 4096 {
            let floor = self.newest_retired.wrapping_sub(2048);
            self.retired.retain(|f| (f.wrapping_sub(floor) as i32) >= 0);
            self.retired_floor = Some(floor);
        }
    }

    /// Reset interval loss statistics, never the current path's cumulative counters.
    pub fn take_report(&mut self) -> Report {
        let totals = Report {
            rx_bytes: self.pending.rx_bytes,
            valid_frames: self.pending.valid_frames,
            path_epoch: self.pending.path_epoch,
            repaired_on_time: self.pending.repaired_on_time,
            ..Default::default()
        };
        std::mem::replace(&mut self.pending, totals)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packets(frame: u32, data: &[u8], mtu: usize, parity: usize) -> Vec<Vec<u8>> {
        let layout = ShardLayout::new(data.len(), mtu).with_parity(parity);
        FrameEncoder::new().encode_frame_parts_with_layout(frame, 0, &[], data, layout)
            .iter().map(<[u8]>::to_vec).collect()
    }

    fn frame_bytes(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 + 3) as u8).collect()
    }

    #[test]
    fn layout_matches_integer_wire_cost_for_every_size_and_share() {
        let now = Instant::now();
        for n in 1usize..=4096 {
            for mtu in [1200, 1201] {
                let max_payload = (mtu - SHARD_HDR) / 2 * 2;
                // Exercise N both as a byte length and as a data shard count.
                for len in [n, n * max_payload - 1] {
                    let k = 1 + (len - 1) / max_payload;
                    let shard_size = 2 * len.div_ceil(2 * k);
                    let cost = SHARD_HDR + shard_size;
                    assert!(cost <= mtu && shard_size * k >= len);
                    for pct in [0, 10, 25, 100] {
                        let bytes = k * cost * pct / 100;
                        let layout = ParityBudget::new(Duration::from_millis(40))
                            .allocate(ShardLayout::new(len, mtu), bytes, now);
                        assert_eq!((layout.data_shards(), layout.shard_size()), (k, shard_size));
                        assert_eq!(layout.datagram_size(), cost);
                        assert_eq!(layout.parity_shards(), k * pct / 100);
                        assert_eq!(layout.wire_bytes(), (k + k * pct / 100) * cost);
                    }
                }
            }
        }
    }

    #[test]
    fn paid_layout_matches_real_rs_slab_and_recovers() {
        let now = Instant::now();
        let mut encoder = FrameEncoder::new();
        let header = [0x5a; 9];
        for (body_len, pct) in [(991, 100), (1_048_576, 25), (4096, 0)] {
            let body = frame_bytes(body_len);
            let len = header.len() + body.len();
            let data_only = ShardLayout::new(len, 1200);
            let layout = ParityBudget::new(Duration::from_millis(40))
                .allocate(data_only, data_only.wire_bytes() * pct / 100, now);
            let encoded = encoder.encode_frame_parts_with_layout(7, 0, &header, &body, layout);
            assert_eq!(encoded.slab.len(), layout.wire_bytes());
            assert_eq!(encoded.iter().count(), layout.data_shards() + layout.parity_shards());
            let mut asm = Assembler::new(Duration::from_secs(1));
            let mut complete = None;
            for (i, pkt) in encoded.iter().enumerate() {
                let (h, payload) = ShardHeader::parse(pkt).unwrap();
                assert_eq!((h.frame, h.index as usize, h.frame_len as usize), (7, i, len));
                assert_eq!((h.data as usize, h.parity as usize), (layout.k, layout.m));
                assert_eq!(payload.len(), layout.shard_size());
                if !(pct > 0 && i == 0) && let Some(c) = asm.push(pkt, now) { complete = Some(c); }
            }
            let completed = complete.unwrap();
            assert_eq!(completed.recovered, pct > 0);
            assert_eq!(completed.data.split_at(header.len()), (header.as_slice(), body.as_slice()));
        }
    }

    #[test]
    fn repair_credit_expires_without_banking_idle_time_or_refreshing_old_change() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let layout = ShardLayout::new(1000, 1200);
        let cost = layout.datagram_size();
        let mut budget = ParityBudget::new(ms(10));
        assert_eq!(budget.allocate(layout, cost - 2, t).m, 0);
        assert_eq!(budget.allocate(layout, 1, t + ms(9)).m, 0);
        assert_eq!(budget.allocate(layout, 1, t + ms(10)).m, 0, "first grant expired");
        assert_eq!(budget.allocate(layout, cost - 1, t + ms(11)).m, 1);
        assert_eq!(budget.allocate(layout, cost - 1, t + ms(12)).m, 0);
        assert_eq!(budget.allocate(layout, 1, t + ms(5000)).m, 0, "idle time earns no credit");
        // Even a smaller packet that the change could buy must not get FEC on a zero grant.
        assert_eq!(budget.allocate(layout, cost - 2, t + ms(5001)).m, 0);
        assert_eq!(budget.allocate(ShardLayout::new(1, 1200), 0, t + ms(5002)).m, 0);
        assert_eq!(budget.allocate(layout, 1, t + ms(5003)).m, 0);
    }

    #[test]
    fn capped_repair_does_not_bank_whole_shards() {
        let layout = ShardLayout::new(65_536, SHARD_HDR + 2);
        let cost = layout.datagram_size();
        let mut budget = ParityBudget::new(Duration::from_millis(40));
        let t = Instant::now();
        let capped = budget.allocate(layout, 40_000 * cost + 1, t);
        assert_eq!((capped.k, capped.m), (32_768, 32_767));
        assert_eq!(budget.allocate(layout, cost - 2, t).m, 0);
        assert_eq!(budget.allocate(layout, 1, t).m, 1);
    }

    #[test]
    fn returned_data_reused_across_multiword_frames_with_burst_loss() {
        let now = Instant::now();
        let mut asm = Assembler::new(Duration::from_secs(1));
        let mut prev = None;
        for id in 1..=3 {
            let data: Vec<u8> = (0..8192).map(|i| (i ^ id) as u8).collect();
            let shards = packets(id, &data, SHARD_HDR + 100, 17);
            let (h, _) = ShardHeader::parse(&shards[0]).unwrap();
            assert!(h.data > 64);
            // Alternate no loss and a full parity-sized burst across the 64-bit boundary.
            let missing = if id == 1 { 0 } else { h.parity as usize };
            let mut completed = None;
            for (i, shard) in shards.iter().enumerate() {
                if !(60..60 + missing).contains(&i) && let Some(c) = asm.push(shard, now) { completed = Some(c); }
            }
            let c = completed.unwrap();
            assert_eq!(c.recovered, missing > 0);
            assert_eq!(c.data, data);
            if let Some(ptr) = prev { assert_eq!(c.data.as_ptr(), ptr); }
            prev = Some(c.data.as_ptr());
            drop(asm.pooled_data(c.data));
        }
    }

    #[test]
    fn splits_to_fit_datagrams() {
        let data = frame_bytes(41_666);
        let pkts = packets(1, &data, 1200, 8);
        let (h, _) = ShardHeader::parse(&pkts[0]).unwrap();
        assert!(pkts.iter().all(|p| p.len() <= 1200));
        assert_eq!(h.data as usize + h.parity as usize, pkts.len());
        assert_eq!(h.parity as usize, (h.data as usize * 20).div_ceil(100));
    }

    #[test]
    fn recovers_from_losses_up_to_parity() {
        let data = frame_bytes(41_666);
        let pkts = packets(5, &data, 1400, 7);
        let (h, _) = ShardHeader::parse(&pkts[0]).unwrap();
        let lose = h.parity as usize;
        let mut a = Assembler::new(Duration::from_millis(100));
        let t0 = Instant::now();
        let mut out = None;
        // Drop the first `lose` data shards, then deliver the rest in reverse order.
        for p in pkts.iter().skip(lose).rev() {
            if let Some(c) = a.push(p, t0) {
                out = Some(c);
            }
        }
        let c = out.expect("recovered");
        assert!(c.recovered);
        assert_eq!(c.data, data);
        a.expire(t0 + Duration::from_millis(200));
        let r = a.take_report();
        assert_eq!((r.frames_ok, r.frames_recovered, r.frames_failed), (0, 1, 0));
        assert_eq!(r.shards_expected as usize, pkts.len());
        assert_eq!(r.shards_received as usize, pkts.len() - lose);
        assert_eq!(r.max_run as usize, lose, "the first `lose` shards in a row");
    }

    #[test]
    fn slow_large_frame_is_not_written_off_while_arriving() {
        let data = frame_bytes(60_000);
        let pkts = packets(4, &data, 1400, 0);
        let mut a = Assembler::new(Duration::from_millis(100));
        let t0 = Instant::now();
        let mut out = None;
        // One shard every 10 ms: the whole frame takes far longer than `linger`.
        for (i, p) in pkts.iter().enumerate() {
            let t = t0 + Duration::from_millis(10 * i as u64);
            a.expire(t);
            if let Some(c) = a.push(p, t) {
                out = Some(c);
            }
        }
        assert!(pkts.len() * 10 > 300);
        assert_eq!(out.expect("completes").data, data);
        assert_eq!(a.take_report().frames_failed, 0);
    }

    #[test]
    fn reports_failed_frame_when_too_many_lost() {
        let data = frame_bytes(10_000);
        let pkts = packets(9, &data, 1400, 2);
        let (h, _) = ShardHeader::parse(&pkts[0]).unwrap();
        let mut a = Assembler::new(Duration::from_millis(100));
        let t0 = Instant::now();
        for p in pkts.iter().skip(h.parity as usize + 1) {
            assert!(a.push(p, t0).is_none());
        }
        a.expire(t0 + Duration::from_millis(200));
        let r = a.take_report();
        assert_eq!((r.frames_failed, r.max_run as u16), (1, h.parity + 1));
        // Shards arriving after the frame was reported are ignored.
        assert!(a.push(&pkts[0], t0 + Duration::from_millis(300)).is_none());
        a.expire(t0 + Duration::from_millis(500));
        assert_eq!(a.take_report(), Report { rx_bytes: r.rx_bytes, ..Default::default() });
    }

    #[test]
    fn shards_sent_again_complete_a_frame_but_not_the_loss_count() {
        let data = frame_bytes(10_000);
        let pkts = packets(9, &data, 1400, 2);
        let (h, _) = ShardHeader::parse(&pkts[0]).unwrap();
        let lost = h.parity as usize + 2;
        let mut a = Assembler::new(Duration::from_millis(100));
        let t0 = Instant::now();
        assert_eq!(a.wanted(9), Some(vec![]), "nothing came: all of it");
        for p in &pkts[lost..] {
            assert!(a.push(p, t0).is_none());
        }
        // Two shards short: the first three missing ones.
        assert_eq!(a.wanted(9), Some(vec![0, 1, 2]));
        assert!(a.push(&crate::wire::resent_shard(&pkts[0]), t0).is_none());
        let c = a.push(&crate::wire::resent_shard(&pkts[2]), t0).expect("complete");
        assert_eq!((c.data, c.resent), (data, true));
        assert_eq!(a.wanted(9), None);
        a.expire(t0 + Duration::from_millis(200));
        let r = a.take_report();
        assert_eq!(r.shards_received as usize, pkts.len() - lost, "resent shards are not first arrivals");
        assert_eq!((r.frames_failed, r.max_run as usize), (1, lost));
        assert_eq!(a.wanted(9), None, "given up");
    }

    #[test]
    fn small_frame_only_gets_paid_parity() {
        let now = Instant::now();
        let data = [1, 2, 3];
        let base = ShardLayout::new(data.len(), 1400);
        let mut budget = ParityBudget::new(Duration::from_millis(40));
        let mut enc = FrameEncoder::new();
        let zero = budget.allocate(base, 0, now);
        assert_eq!(enc.encode_frame_parts_with_layout(0, 0, &[], &data, zero).iter().count(), 1);
        let paid = budget.allocate(base, 2 * base.datagram_size(), now);
        let encoded = enc.encode_frame_parts_with_layout(1, 0, &[], &data, paid);
        let pkts = encoded.iter().collect::<Vec<_>>();
        assert_eq!(pkts.len(), 3);
        let mut a = Assembler::new(Duration::from_millis(100));
        let c = a.push(pkts[2], now).expect("one parity shard is enough for one data shard");
        assert_eq!(c.data, vec![1, 2, 3]);
    }

    #[test]
    fn rejects_u16_overflow_shard_header() {
        let mut pkt = Vec::new();
        ShardHeader { frame: 1, index: 0, data: 32_768, parity: 32_768, frame_len: 100, path_epoch: 0 }.write(&mut pkt);
        pkt.extend_from_slice(&[0u8; 4]);
        let mut a = Assembler::new(Duration::from_millis(100));
        assert!(a.push(&pkt, Instant::now()).is_none());
    }

    #[test]
    fn encode_frame_clamps_total_shards_to_u16_max() {
        let data = vec![0x5a; 65_536];
        let pkts = packets(1, &data, SHARD_HDR + 2, 32_768);
        assert_eq!(pkts.len(), u16::MAX as usize);
        let (first, _) = ShardHeader::parse(&pkts[0]).expect("first shard parses");
        assert_eq!(first.data, 32_768);
        assert_eq!(first.parity, 32_767);
        let (last, _) = ShardHeader::parse(pkts.last().unwrap()).expect("last shard parses");
        assert_eq!(last.index, u16::MAX - 1);
    }

    #[test]
    fn frame_encoder_reuses_across_varying_sizes_and_parity() {
        let mut enc = FrameEncoder::new();
        let cases: &[(u32, usize, usize, usize)] = &[
            (1, 0, 1400, 2),
            (2, 3, 1400, 2),
            (3, 5_000, 1200, 0),
            (4, 41_666, 1400, 7),
            (5, 1_200, 1400, 2),
            (6, 90_000, 1200, 8),
            (7, 10_000, 1400, 0),
            (8, 25_000, 1400, 7),
        ];

        for &(frame, len, max_datagram, parity) in cases {
            let data = frame_bytes(len);
            let layout = ShardLayout::new(len, max_datagram).with_parity(parity);
            let encoded = enc.encode_frame_parts_with_layout(frame, 0, &[], &data, layout);
            let reused = encoded.iter().collect::<Vec<_>>();
            let fresh = packets(frame, &data, max_datagram, parity);
            assert_eq!(reused, fresh, "mismatch on frame {frame} (len={len}, parity={parity})");

            let (h, _) = ShardHeader::parse(reused[0]).unwrap();
            let mut a = Assembler::new(Duration::from_millis(100));
            let now = Instant::now();
            // Drop up to `h.parity` data shards when parity is enabled to verify RS recovery.
            let drop_count = (h.parity as usize).min(h.data as usize);
            let mut out = None;
            for p in reused.iter().skip(drop_count) {
                if let Some(c) = a.push(p, now) {
                    out = Some(c);
                }
            }
            let c = out.expect("frame decodes");
            assert_eq!(c.frame, frame);
            assert_eq!(c.data, data);
            if parity == 0 {
                assert!(!c.recovered, "in-order frame {frame} needed no recovery");
            }
        }
    }

    #[test]
    fn encode_frame_parts_matches_encode_frame_byte_for_byte() {
        let mut enc_parts = FrameEncoder::new();
        let mut enc_flat = FrameEncoder::new();
        // (frame, header_len, body_len, max_datagram, parity)
        let cases: &[(u32, usize, usize, usize, usize)] = &[
            (1, 0, 0, 1400, 2),                // both empty
            (2, 0, 3, 1400, 2),                // empty header, single shard
            (3, 0, 5_000, 1200, 2),            // empty header, multi-shard
            (4, 9, 0, 1400, 2),                // empty body, single shard
            (5, 9, 0, SHARD_HDR + 2, 2),       // empty body, header spans multiple shards
            (6, 9, 100, 1400, 2),              // normal 9-byte header, single shard
            (7, 9, 41_666, 1200, 8),           // normal 9-byte header, multi-shard with parity
            (8, 9, 12_345, 1200, 0),            // normal 9-byte header, multi-shard without parity
            (9, 9, 5, SHARD_HDR + 2, 3),       // header > shard_len, odd straddle across shard boundary
            (10, 8, 7, SHARD_HDR + 2, 3),      // header > shard_len, exact shard boundary
            (11, 25, 31, SHARD_HDR + 4, 3),    // header spans 7 shards + body
            (12, 9, 5_091, SHARD_HDR + 100, 11),// exact shard-multiple total length (51 * 100)
        ];

        for &(frame, hdr_len, body_len, max_datagram, parity) in cases {
            let header: Vec<u8> = (0..hdr_len).map(|i| (i * 13 + 5) as u8).collect();
            let body = frame_bytes(body_len);
            let mut combined = Vec::with_capacity(hdr_len + body_len);
            combined.extend_from_slice(&header);
            combined.extend_from_slice(&body);

            let layout = ShardLayout::new(combined.len(), max_datagram).with_parity(parity);
            let by_parts = enc_parts.encode_frame_parts_with_layout(frame, 0, &header, &body, layout);
            let flat = enc_flat.encode_frame_parts_with_layout(frame, 0, &[], &combined, layout);
            assert_eq!(by_parts.slab.len(), by_parts.pkt_len * flat.iter().len());
            assert_eq!(
                by_parts.slab, flat.slab,
                "mismatch on frame {frame} (hdr={hdr_len}, body={body_len}, max_dgram={max_datagram})"
            );

            // Verify assembled payload matches `combined` even when dropping up to `parity` data shards.
            let (h, _) = ShardHeader::parse(&by_parts[0]).unwrap();
            let mut a = Assembler::new(Duration::from_millis(100));
            let now = Instant::now();
            let drop_count = (h.parity as usize).min(h.data as usize);
            let mut out = None;
            for p in by_parts.iter().skip(drop_count) {
                if let Some(c) = a.push(p, now) {
                    out = Some(c);
                }
            }
            assert_eq!(out.expect("frame decodes").data, combined);
        }
    }

    #[test]
    fn malformed_odd_shard_does_not_poison_cached_decoder() {
        let now = Instant::now();
        let mut a = Assembler::new(Duration::from_millis(100));

        // Populate the cached ReedSolomonDecoder with a valid recovery.
        let data1 = frame_bytes(100);
        let pkts1 = packets(1, &data1, SHARD_HDR + 40, 2);
        let mut out1 = None;
        for p in pkts1.iter().skip(1) {
            if let Some(c) = a.push(p, now) {
                out1 = Some(c);
            }
        }
        let c1 = out1.expect("first recovery succeeds");
        assert!(c1.recovered);
        assert_eq!(c1.data, data1);

        // Trigger rs.reset() failure via a malformed odd-length parity shard.
        let mut bad = Vec::new();
        ShardHeader { frame: 2, index: 1, data: 1, parity: 1, frame_len: 3, path_epoch: 0 }.write(&mut bad);
        bad.extend_from_slice(&[1, 2, 3]);
        assert!(a.push(&bad, now).is_none());

        // Subsequent valid RS recovery must succeed without panicking.
        let data3 = frame_bytes(120);
        let pkts3 = packets(3, &data3, SHARD_HDR + 40, 2);
        let mut out3 = None;
        for p in pkts3.iter().skip(1) {
            if let Some(c) = a.push(p, now) {
                out3 = Some(c);
            }
        }
        let c3 = out3.expect("recovery after malformed shard succeeds");
        assert!(c3.recovered);
        assert_eq!(c3.data, data3);
    }

    #[test]
    fn expect_path_epoch_accepts_new_epoch_immediately_without_ack_drop() {
        let now = Instant::now();
        let mut a = Assembler::new(Duration::from_millis(100));
        let mut enc = FrameEncoder::new();

        // Receive an initial frame on epoch 0.
        let data1 = frame_bytes(100);
        let layout1 = ShardLayout::new(data1.len(), 1200);
        let pkts1 = enc.encode_frame_parts_with_layout(1, 0, &[], &data1, layout1);
        let c1 = a.push(&pkts1[0], now).expect("epoch 0 frame decodes");
        assert_eq!(c1.frame, 1);

        // Viewer announces PathEpoch(1) and pre-registers it before PathEpochAck returns.
        a.expect_path_epoch(1);

        // An unexpected epoch 2 packet is still dropped.
        let data_bad = frame_bytes(100);
        let layout_bad = ShardLayout::new(data_bad.len(), 1200);
        let pkts_bad = enc.encode_frame_parts_with_layout(2, 2, &[], &data_bad, layout_bad);
        assert!(a.push(&pkts_bad[0], now).is_none());

        // Host immediately sends frame 2 on epoch 1; viewer accepts it without waiting for PathEpochAck.
        let data2 = frame_bytes(120);
        let layout2 = ShardLayout::new(data2.len(), 1200);
        let pkts2 = enc.encode_frame_parts_with_layout(2, 1, &[], &data2, layout2);
        let c2 = a.push(&pkts2[0], now).expect("expected epoch 1 frame decodes immediately");
        assert_eq!(c2.frame, 2);
        assert_eq!(c2.data, data2);
        assert_eq!(a.path_epoch(), 1);
    }
}
