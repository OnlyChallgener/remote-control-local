//! One direction on the selected path. Native QUIC owns congestion control and pacing.
//! Times are supplied by the caller; all byte amounts are application-wire bytes.

use std::time::{Duration, Instant};

use crate::{fec::{ParityBudget, ShardLayout}, wire::Report};

// Keep fractional service across separate charges, even below one byte per tick.
const BYTE: u128 = 8_000_000_000;
fn service(bps: u64, span: Duration) -> u128 { u128::from(bps) * span.as_nanos() }
fn bytes(units: u128) -> usize { (units / BYTE).min(usize::MAX as u128) as usize }

/// A matched measurement cut under *natural media demand*. `at` identifies the
/// measurement end (not the feedback packet's arrival time). Sender counters
/// cover the same cohort as the receiver report, on the same path. Use only
/// successful shard sends for S, including headers/padding/FEC/RTX, not audio
/// or QUIC-level bytes. A repaired frame counts only if repair saved it on time
/// (ordinary selective RTX also supplies evidence before the first FEC grant).
#[derive(Clone, Copy, Debug)]
pub struct DeliverySample {
    pub at: Instant,
    pub report: Report,
    pub sent_shard_bytes: u64,
    pub offered_frames: u64,
    pub repaired_on_time: u64,
}

#[derive(Clone, Copy)]
struct Window { s: f64, d: f64, completion: f64 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathSignal {
    NoEvidence,
    /// Repair per data byte, priced from measured first-transmission loss.
    Repair { missing: u32, expected: u32 },
    /// For layer 2. Cap video wire demand at measured delivery, not a QUIC floor.
    Undersupplied { media_bps: u64 },
}

/// One encoder opportunity. Dropping an unused grant spends nothing.
pub struct VideoGrant {
    pub payload_bytes: usize,
    epoch: u64,
    repair_bytes: usize,
}

/// A committed layout. Account each accepted batch, or release its unsent tail on cancellation.
#[must_use]
pub struct CommittedFrame {
    layout: ShardLayout,
    epoch: u64,
    remaining: usize,
}

impl CommittedFrame {
    pub fn layout(&self) -> ShardLayout { self.layout }
}

pub struct ByteLedger {
    epoch: u64,
    bps: u64,
    at: Instant,
    outstanding: u128,
    reserved_shards: usize,
    // Last measured (first-send data datagram bytes, codec payload bytes).
    overhead: (usize, usize),
    playout: Duration,
    parity: ParityBudget,
    last: Option<DeliverySample>,
    previous: Option<Window>,
    evidence: Option<(Instant, PathSignal)>,
    recent_saved_until: Option<Instant>,
    recent_loss: Option<(Instant, u32, u32)>,
    unrepaired_loss_streak: u8,
}

impl ByteLedger {
    pub fn new(epoch: u64, bps: u64, now: Instant, playout: Duration) -> Self {
        Self { epoch, bps, at: now, outstanding: 0, reserved_shards: 0, overhead: (1, 1), playout,
            parity: ParityBudget::new(playout.max(Duration::from_secs(1))), last: None, previous: None,
            evidence: None, recent_saved_until: None, recent_loss: None, unrepaired_loss_streak: 0 }
    }

    fn advance(&mut self, now: Instant) {
        if now <= self.at { return; }
        let drained = match self.evidence {
            Some((until, PathSignal::Undersupplied { media_bps })) if self.at < until => {
                let cap = self.bps.min(media_bps);
                if now <= until {
                    service(cap, now.duration_since(self.at))
                } else {
                    service(cap, until.duration_since(self.at))
                        + service(self.bps, now.duration_since(until))
                }
            }
            _ => service(self.bps, now.duration_since(self.at)),
        };
        self.outstanding = self.outstanding.saturating_sub(drained);
        self.at = now;
    }

    /// Supply the native estimate for *this* path. Never carry service, debt,
    /// overhead, repair change or a previous measurement across a path switch.
    pub fn set_path(&mut self, epoch: u64, bps: u64, now: Instant) {
        if epoch != self.epoch { *self = Self::new(epoch, bps, now, self.playout); }
        else { self.advance(now); self.bps = bps; }
    }

    /// Charge actual control, audio/RED, or accepted selective RTX bytes once.
    /// For first-send data and parity use `shards_sent` against the committed layout.
    pub fn charge_sent(&mut self, epoch: u64, now: Instant, wire_bytes: usize) {
        if epoch != self.epoch { return; }
        self.advance(now);
        self.outstanding += wire_bytes as u128 * BYTE;
    }

    /// Reserve *yet to be sent* control and audio first. Never bank unused idle
    /// time. None means reduce cadence/resolution or suspend; no bitrate floor.
    pub fn frame_grant(&mut self, now: Instant, interval: Duration, control: usize, audio: usize,
                       min_payload: usize) -> Option<VideoGrant> {
        self.advance(now);
        let mut media = bytes(service(self.bps, interval).saturating_sub(self.outstanding))
            .saturating_sub(self.reserved_shards).saturating_sub(control).saturating_sub(audio);
        let repair_bytes = match self.signal(now) {
            PathSignal::Undersupplied { media_bps } => {
                let cap = bytes(service(media_bps, interval).saturating_sub(self.outstanding))
                    .saturating_sub(self.reserved_shards);
                media = media.min(cap);
                0
            }
            PathSignal::Repair { missing, expected } =>
                (media as u128 * u128::from(missing) / (u128::from(expected) + u128::from(missing))) as usize,
            PathSignal::NoEvidence => 0,
        };
        let (wire, payload) = self.overhead;
        let payload_bytes = ((media - repair_bytes) as u128 * payload as u128 / wire as u128) as usize;
        (payload_bytes >= min_payload.max(1)).then_some(VideoGrant { payload_bytes, epoch: self.epoch, repair_bytes })
    }

    /// Commit a complete encoded frame for transmission. The returned layout
    /// (`frame.layout()`) is the one to pass to `encode_frame_parts_with_layout`. Reserve its exact
    /// geometry once, even when the encoder overshot; the next grant repays it.
    /// A stale encoded frame after a path switch is not committed on the new path.
    pub fn commit_frame(&mut self, now: Instant, grant: VideoGrant, data: ShardLayout,
                        codec_payload: usize) -> Option<CommittedFrame> {
        if grant.epoch != self.epoch { return None; }
        let first = data.wire_bytes();
        assert!(data.parity_shards() == 0 && codec_payload > 0 && codec_payload <= first);
        let repair = match self.signal(now) {
            PathSignal::Repair { missing, expected } =>
                ((first as u128 * u128::from(missing) / u128::from(expected)) as usize).min(grant.repair_bytes),
            _ => 0,
        };
        let layout = self.parity.allocate(data, repair, now);
        self.overhead = (first, codec_payload);
        self.reserved_shards += layout.wire_bytes();
        Some(CommittedFrame { epoch: self.epoch, layout, remaining: layout.data_shards() + layout.parity_shards() })
    }

    /// Move accepted datagrams from the reservation into actual wire spending.
    /// A stalled local queue cannot silently pay off bytes that have not left it.
    pub fn shards_sent(&mut self, now: Instant, frame: &mut CommittedFrame, count: usize) {
        if frame.epoch != self.epoch { return; }
        assert!(count <= frame.remaining);
        let sent = count * frame.layout.datagram_size();
        self.reserved_shards -= sent;
        frame.remaining -= count;
        self.charge_sent(frame.epoch, now, sent);
    }

    /// Cancelling a partly submitted frame never rebates already sent datagrams.
    pub fn discard_unsent(&mut self, frame: CommittedFrame) {
        if frame.epoch == self.epoch {
            self.reserved_shards -= frame.remaining * frame.layout.datagram_size();
        }
    }

    pub fn signal(&self, now: Instant) -> PathSignal {
        self.evidence.filter(|(until, _)| now < *until).map_or(PathSignal::NoEvidence, |(_, s)| s)
    }

    /// Two adjacent measured intervals are needed to compare rates. Do not
    /// substitute ACK arrival spacing or use a flat RTT as evidence of spare
    /// capacity. Stale, regressive and other-path reports do not change state.
    pub fn observe(&mut self, next: DeliverySample) {
        if next.report.path_epoch != self.epoch { return; }
        let Some(old) = self.last else { self.last = Some(next); return };
        if next.at <= old.at || next.sent_shard_bytes < old.sent_shard_bytes ||
           next.offered_frames < old.offered_frames || next.repaired_on_time < old.repaired_on_time ||
           next.report.rx_bytes < old.report.rx_bytes || next.report.valid_frames < old.report.valid_frames { return; }
        let span = next.at.duration_since(old.at);
        let offered = next.offered_frames - old.offered_frames;
        let tx = next.sent_shard_bytes - old.sent_shard_bytes;
        let rx = next.report.rx_bytes - old.report.rx_bytes;
        let valid = next.report.valid_frames - old.report.valid_frames;
        let saved = next.repaired_on_time - old.repaired_on_time;
        self.last = Some(next);
        if offered == 0 || tx == 0 {
            return;
        }
        let expected = next.report.shards_expected;
        let missing = expected.saturating_sub(next.report.shards_received);
        let pair_window = span.saturating_mul(4);
        if saved != 0 {
            self.recent_saved_until = Some(next.at + pair_window);
        }
        if missing != 0 {
            self.recent_loss = Some((next.at + pair_window, missing, expected));
        }
        let prior_signal = self.evidence.take();
        let w = Window { s: tx as f64 / span.as_secs_f64(), d: rx as f64 / span.as_secs_f64(),
            completion: (valid as f64 / offered as f64).min(1.0) };
        let Some(prev) = self.previous.replace(w) else { return };
        let has_recent_save = self.recent_saved_until.is_some_and(|u| next.at <= u);
        let effective_loss = self.recent_loss.filter(|(u, _, _)| next.at <= *u).map(|(_, m, e)| (m, e));
        let fresh_repair = (saved != 0 && effective_loss.is_some()) || (missing != 0 && has_recent_save);
        let unassisted = (valid.saturating_sub(saved) as f64 / offered as f64).min(1.0);
        let improvement = w.s > prev.s && w.d > prev.d && w.completion > prev.completion &&
            unassisted <= prev.completion;
        let steady_repair = valid == offered && prev.completion >= 1.0 && unassisted < 1.0 && w.d > 0.0;
        let active_repair = prior_signal.filter(|(until, s)| next.at <= *until && matches!(s, PathSignal::Repair { .. }));
        let sustained_repair = active_repair.is_some() && w.d > 0.0 && w.completion >= prev.completion;
        let severe_gap = rx > 0 && rx.saturating_mul(10) < tx.saturating_mul(9);
        let severe_loss = effective_loss
            .is_some_and(|(m, e)| e > 0 && u64::from(m).saturating_mul(10) >= u64::from(e));
        let mild_repair = !severe_gap && rx > 0 && w.d > 0.0;
        if missing > 0 && !severe_loss && !severe_gap && valid < offered && saved == 0 {
            self.unrepaired_loss_streak = self.unrepaired_loss_streak.saturating_add(1);
        } else {
            self.unrepaired_loss_streak = 0;
        }
        let sustained_unrepaired = self.unrepaired_loss_streak >= 3 && !severe_loss && !severe_gap && effective_loss.is_some();
        let sustained_undersupplied = prior_signal.is_some_and(|(until, s)| next.at <= until && matches!(s, PathSignal::Undersupplied { .. }))
            && severe_loss && severe_gap && valid < offered && w.d <= prev.d;
        if (severe_loss && w.s > prev.s && w.d <= prev.d && severe_gap && valid < offered && w.completion <= prev.completion)
            || sustained_undersupplied
        {
            self.recent_saved_until = None;
            self.unrepaired_loss_streak = 0;
            self.evidence = Some((next.at + span.saturating_mul(2), PathSignal::Undersupplied { media_bps: (w.d * 8.0) as u64 }));
        } else if (fresh_repair || sustained_unrepaired)
            && let Some((m, e)) = effective_loss
            && (improvement || steady_repair || sustained_repair || mild_repair)
        {
            self.evidence = Some((next.at + span.saturating_mul(3), PathSignal::Repair { missing: m, expected: e }));
        } else if let Some((until, sig)) = active_repair {
            self.evidence = Some((until, sig));
        } else {
            self.evidence = Some((next.at + span.saturating_mul(2), PathSignal::NoEvidence));
        }
    }

    /// A snapshot for the current send attempt; pass the real unsent queue size.
    pub fn admitter(&self, now: Instant, max_datagram: usize) -> DeadlineAdmitter {
        let bps = match self.signal(now) {
            PathSignal::Undersupplied { media_bps } => self.bps.min(media_bps),
            _ => self.bps,
        };
        DeadlineAdmitter { bps, watermark: max_datagram.max(bytes(service(bps, self.playout))) }
    }
}

/// No timer, packet scheduler, or simulated queue: QUIC owns pacing.
pub struct DeadlineAdmitter { bps: u64, watermark: usize }

/// Keep with a cached frame, not with each incoming resend request.
#[derive(Default)]
pub struct RtxOnce { used: bool }

impl DeadlineAdmitter {
    /// Same queue for first transmissions, parity and selective retransmission.
    pub fn admits(&self, queued: usize, incoming: usize, now: Instant, deadline: Instant) -> bool {
        now < deadline && incoming != 0 && incoming <= self.watermark.saturating_sub(queued)
    }

    /// Reserve at most one nonempty selected round. Estimate finish of its
    /// *last* shard, behind the actual queue plus one RTT, before admitting any.
    pub fn admit_rtx(&self, round: &mut RtxOnce, queued: usize, selected: usize,
                     now: Instant, deadline: Instant, rtt: Duration) -> bool {
        if round.used || !self.admits(queued, selected, now, deadline) { return false; }
        let available = deadline.duration_since(now).saturating_sub(rtt);
        if (queued as u128 + selected as u128) * BYTE > service(self.bps, available) { return false; }
        round.used = true;
        true
    }
}
