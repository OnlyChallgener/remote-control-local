//! Viewer-side datagram ordering and reliable keyframe recovery. All time is supplied by the caller.
use std::{
    collections::{BTreeMap, HashSet},
    time::{Duration, Instant},
};

use crate::proto::{FRAME_HDR, FrameHeader, KeyframeStreamHeader, Msg};

/// How long the FEC assembler keeps a frame open after its latest shard.
pub const FRAME_LINGER: Duration = Duration::from_millis(150);
/// A later frame is complete but this one is not: give it this long. The host
/// sends frames one after another, so only the network can reorder them, by
/// a few milliseconds at most; every millisecond more is frozen picture.
const GAP_WAIT: Duration = Duration::from_millis(12);
/// A shard of a later frame came this long ago and this one is still
/// missing shards: ask for them again.
const RESEND_AFTER: Duration = Duration::from_millis(3);
/// The newest frame is missing shards and none came for this long: ask for
/// them again.
const TAIL_WAIT: Duration = Duration::from_millis(50);
/// What shards sent again may take beyond one and a half round trips.
pub const RESEND_SLACK: Duration = Duration::from_millis(60);
/// No shard of an incomplete frame for this long, and nothing came after it.
/// Counted from the latest shard, so a large frame on a slow link may take
/// as long as it needs.
const STUCK_WAIT: Duration = Duration::from_millis(120);
/// How often missing frames are looked for. Every millisecond here is a
/// millisecond of frozen picture after a loss (the report interval, 100 ms,
/// made the freeze about 50 ms longer on average).
pub const CHECK_EVERY: Duration = Duration::from_millis(4);
/// How often the viewer reports what arrived.
pub const REPORT_EVERY: Duration = Duration::from_millis(100);
/// More frames than this missing at once (an outage, not a loss): a key
/// frame costs less than sending them all again.
const BEHIND_MAX: u32 = 8;
const ASYNC_KEY_WAIT: Duration = Duration::from_millis(1500);
const MAX_ASYNC_KEY_RETRIES: u8 = 3;
const EMPTY_KEY_RETRY: Duration = Duration::from_millis(500);

pub struct Delivered {
    /// Local provenance only; an in-band IDR during normal playback has no KeyReady gate.
    pub recovery_key: bool,
    /// Generation stamped by the sender; keep it with the frame through decoder output.
    pub epoch: u32,
    pub frame: u32,
    pub header: FrameHeader,
    /// Annex B access unit (H.264, or HEVC if header.hevc).
    pub data: bytes::Bytes,
    pub complete_at: Instant,
}

#[derive(Default)]
enum Phase {
    #[default]
    Start,
    Waiting,
    Decoding { frame: u32, received: Instant, retry_at: Option<Instant>, async_watch: bool },
    OutputHeld { frame: u32, received: Instant },
    OutputFailed { frame: u32 },
    Playing { next: u32 },
}

#[derive(Default)]
pub struct Reorder {
    epoch: u32,
    empty_key_streak: u8,
    async_retries: u8,
    output_held: bool,
    phase: Phase,
    pending: BTreeMap<u32, Delivered>,
    gap_since: Option<Instant>,
    incomplete: BTreeMap<u32, Instant>,
    behind: BTreeMap<u32, Instant>,
    asked: HashSet<u32>,
    newest: Option<u32>,
    lost_at: Option<Instant>,
    last_out: Option<Instant>,
    /// Time to receive a usable recovery frame, published only after decoder confirmation.
    pub recovered: Option<(Duration, Option<Duration>)>,
    pub key_requests: u64,
    pub lost: u64,
    pub rtt: Duration,
    pub resend_asked: u64,
    pub resend_saved: u64,
}

impl Reorder {
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    pub fn next(&self) -> Option<u32> {
        match self.phase {
            Phase::Playing { next } => Some(next),
            _ => None,
        }
    }

    /// A display/codec change or cancelled recovery explicitly supersedes this generation.
    /// A late cancellation may not restart a newer generation.
    pub fn restart_epoch(&mut self, epoch: u32) -> Option<Msg> {
        if epoch != self.epoch {
            return None;
        }
        self.async_retries = 0; // Explicit restart, e.g. reattached surface or new monitor.
        Some(self.request_key())
    }

    /// The decoder dropped a frame and its dependents. Repeated loss reports do nothing.
    pub fn mark_need_key(&mut self, epoch: u32, now: Instant) -> Option<Msg> {
        if epoch == self.epoch && matches!(self.phase, Phase::Decoding { .. } | Phase::Playing { .. }) {
            Some(self.lose_chain(now))
        } else {
            None
        }
    }

    fn lose_chain(&mut self, now: Instant) -> Msg {
        self.lost += 1;
        self.lost_at = Some(now);
        self.request_key()
    }

    fn request_key(&mut self) -> Msg {
        self.epoch = self.epoch.wrapping_add(1);
        self.phase = Phase::Waiting;
        self.recovered = None;
        self.pending.clear();
        self.incomplete.clear();
        self.behind.clear();
        self.asked.clear();
        self.newest = None;
        self.gap_since = None;
        self.key_requests += 1;
        Msg::NeedKey { epoch: self.epoch }
    }

    /// The complete keyframe from STREAM_KEYFRAME. Return it for decoding exactly once.
    /// Neither reception nor decoder enqueue opens the P-frame gate.
    pub fn keyframe_received(&mut self, h: KeyframeStreamHeader, payload: bytes::Bytes, now: Instant) -> Option<Delivered> {
        if h.epoch != self.epoch || !matches!(self.phase, Phase::Waiting) || payload.len() != h.len as usize {
            return None;
        }
        let (header, _) = FrameHeader::parse(&payload)?;
        if !header.key || !matches!((h.codec, header.hevc, header.yuv444), (0, false, false) | (1, true, false) | (2, true, true)) {
            return None;
        }
        self.phase = Phase::Decoding { frame: h.frame, received: now, retry_at: None, async_watch: false };
        Some(Delivered { recovery_key: true, epoch: h.epoch, frame: h.frame, header, data: payload.slice(FRAME_HDR..), complete_at: now })
    }

    /// Only a pending recovery picture gets a watchdog. Normal datagram keys, stale readers'
    /// pictures, and duplicate arms cannot allocate timers or postpone the deadline.
    pub fn watch_key_output(&mut self, epoch: u32, frame: u32, now: Instant) {
        if let Phase::Decoding { frame: expected, received, retry_at, async_watch } = &mut self.phase
            && epoch == self.epoch && frame == *expected && retry_at.is_none()
        {
            if self.output_held {
                self.phase = Phase::OutputHeld { frame, received: *received };
            } else {
                *async_watch = true;
                // The final attempt still gets time to render. Expiry of that attempt
                // is a local session error, never another NeedKey or a guessed KeyReady.
                let scale = if self.async_retries == MAX_ASYNC_KEY_RETRIES { 1 } else { 1 << self.async_retries };
                *retry_at = Some(now + ASYNC_KEY_WAIT * scale);
            }
        }
    }

    /// Only an intentionally suspended/asleep viewer may wait without a deadline.
    /// Resuming a held picture asks for one fresh key; redundant resume notifications are inert.
    pub fn set_async_output_held(&mut self, held: bool) -> Option<Msg> {
        self.output_held = held;
        match self.phase {
            Phase::Decoding { frame, received, async_watch: true, .. } if held => {
                self.phase = Phase::OutputHeld { frame, received };
                None
            }
            Phase::OutputHeld { .. } if !held => {
                self.async_retries = 0;
                Some(self.request_key())
            }
            _ => None,
        }
    }

    pub fn final_output_due(&self, now: Instant) -> bool {
        matches!(self.phase, Phase::Decoding { async_watch: true, retry_at: Some(due), .. }
            if self.async_retries == MAX_ASYNC_KEY_RETRIES && due <= now)
    }

    pub fn failed_output(&self) -> Option<(u32, u32)> {
        match self.phase {
            Phase::OutputFailed { frame } => Some((self.epoch, frame)),
            _ => None,
        }
    }

    /// A synchronous decoder consumed this key without producing a picture. No P-frame
    /// can follow until KeyReady. Arm only after that feedback, never on mere arrival.
    pub fn key_no_output(&mut self, epoch: u32, frame: u32, now: Instant) {
        if let Phase::Decoding { frame: expected, retry_at, .. } = &mut self.phase
            && epoch == self.epoch && frame == *expected && retry_at.is_none()
        {
            *retry_at = Some(now + EMPTY_KEY_RETRY * (1 << self.empty_key_streak.min(3)));
            self.empty_key_streak = self.empty_key_streak.saturating_add(1);
        }
    }

    /// Call only when the decoder actually outputs the keyframe image.
    pub fn key_decoded(&mut self, epoch: u32, frame: u32) -> Option<Msg> {
        let (Phase::Decoding { frame: expected, received, .. } | Phase::OutputHeld { frame: expected, received }) = self.phase else { return None };
        if epoch != self.epoch || frame != expected {
            return None;
        }
        self.empty_key_streak = 0;
        self.async_retries = 0;
        self.phase = Phase::Playing { next: frame.wrapping_add(1) };
        self.recovered = self.lost_at.take().map(|t| {
            (received.duration_since(t), self.last_out.map(|before| received.duration_since(before)))
        });
        self.last_out = Some(received);
        Some(Msg::KeyReady { epoch, frame })
    }

    /// Only datagrams in the live reference chain participate in selective repair.
    pub fn on_shard(&mut self, epoch: u32, frame: u32, now: Instant) {
        let Some(n) = self.next() else { return };
        if epoch != self.epoch || frame < n || self.pending.contains_key(&frame) {
            return;
        }
        self.incomplete.insert(frame, now);
        if self.newest.is_none_or(|m| frame > m) {
            if frame - n <= BEHIND_MAX {
                for f in n..frame {
                    if !self.pending.contains_key(&f) {
                        self.behind.entry(f).or_insert(now);
                    }
                }
            }
            self.newest = Some(frame);
        }
    }

    /// One selective repair per missing frame; QUIC, not this map, repairs keyframe streams.
    pub fn resends(&mut self, now: Instant) -> Vec<u32> {
        let mut out: Vec<_> = self.behind.iter()
            .filter(|&(f, t)| now.duration_since(*t) >= RESEND_AFTER && !self.asked.contains(f))
            .map(|(&f, _)| f)
            .collect();
        if let Some((&f, &t)) = self.incomplete.last_key_value()
            && self.newest == Some(f)
            && now.duration_since(t) >= TAIL_WAIT
            && !self.asked.contains(&f)
        {
            out.push(f);
        }
        self.asked.extend(&out);
        self.resend_asked += out.len() as u64;
        out
    }

    fn waits(&self, f: u32) -> (Duration, Duration) {
        if self.asked.contains(&f) {
            let back = self.rtt.mul_f64(1.5) + RESEND_SLACK;
            (GAP_WAIT.max(RESEND_AFTER + back), STUCK_WAIT.max(TAIL_WAIT + back))
        } else {
            (GAP_WAIT, STUCK_WAIT)
        }
    }

    /// A complete datagram frame. It cannot start or recover a chain.
    pub fn push_into(&mut self, d: Delivered, now: Instant, out: &mut Vec<Delivered>) {
        let Some(mut n) = self.next() else { return };
        let frame = d.frame;
        if d.epoch != self.epoch || frame < n {
            return;
        }
        self.incomplete.remove(&frame);
        self.behind.remove(&frame);
        if self.asked.remove(&frame) {
            self.resend_saved += 1;
        }
        if frame != n && !d.header.key {
            self.pending.entry(frame).or_insert(d);
            self.gap_since.get_or_insert(now);
            return;
        }
        // A normal intra frame in an already-live epoch can skip an earlier gap.
        if frame != n {
            self.pending.retain(|&f, _| f > frame);
            self.incomplete.retain(|&f, _| f > frame);
            self.behind.retain(|&f, _| f > frame);
            self.asked.retain(|&f| f > frame);
        }
        out.push(d);
        n = frame.wrapping_add(1);
        while let Some(d) = self.pending.remove(&n) {
            out.push(d);
            n = n.wrapping_add(1);
        }
        self.phase = Phase::Playing { next: n };
        self.gap_since = (!self.pending.is_empty()).then_some(now);
        self.last_out = Some(now);
    }

    /// Earliest time without new input at which a resend or loss decision is due.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        if matches!(self.phase, Phase::Start) {
            return Some(now);
        }
        if let Phase::Decoding { retry_at, .. } = self.phase {
            return retry_at;
        }
        let n = self.next()?;
        // Loss expiry is strict; resend thresholds are inclusive.
        let after = Duration::from_nanos(1);
        let mut earliest = self.gap_since.map(|t| t + self.waits(n).0 + after);
        let mut schedule = |t: Instant| {
            earliest = Some(earliest.map_or(t, |prev| prev.min(t)));
        };
        for (&f, &t) in &self.incomplete {
            schedule(t + self.waits(f).1 + after);
            if self.newest == Some(f) && !self.asked.contains(&f) {
                schedule(t + TAIL_WAIT);
            }
        }
        for (&f, &t) in &self.behind {
            if !self.asked.contains(&f) {
                schedule(t + RESEND_AFTER);
            }
        }
        earliest
    }

    /// No retry for a stream in flight or a busy decoder. A confirmed no-output result
    /// advances once to a new epoch; it is not evidence of network packet loss.
    pub fn tick(&mut self, now: Instant) -> Option<Msg> {
        if matches!(self.phase, Phase::Start) {
            return Some(self.request_key());
        }
        if let Phase::Decoding { frame, async_watch, retry_at, .. } = self.phase {
            if !retry_at.is_some_and(|due| now >= due) { return None; }
            if async_watch {
                if self.async_retries == MAX_ASYNC_KEY_RETRIES {
                    self.phase = Phase::OutputFailed { frame };
                    return None;
                }
                self.async_retries += 1;
            }
            return Some(self.request_key());
        }
        let n = self.next()?;
        let gap = self.gap_since.is_some_and(|t| now.duration_since(t) > self.waits(n).0);
        let stuck = self.incomplete.iter().any(|(&f, &t)| now.duration_since(t) > self.waits(f).1);
        (gap || stuck).then(|| self.lose_chain(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(epoch: u32, id: u32, key: bool, t: Instant) -> Delivered {
        Delivered {
            recovery_key: false,
            epoch,
            frame: id,
            header: FrameHeader { key, hevc: false, yuv444: false, width: 64, height: 64, host_us: 0 },
            data: bytes::Bytes::from_static(&[0, 0, 1, 0x65]),
            complete_at: t,
        }
    }

    fn receive(r: &mut Reorder, key: Delivered) -> Option<Delivered> {
        let mut bytes = key.header.to_bytes().to_vec();
        bytes.extend_from_slice(&key.data);
        let header = KeyframeStreamHeader { epoch: key.epoch, codec: 0, frame: key.frame, len: bytes.len() as u32 };
        let parsed = KeyframeStreamHeader::parse(&header.to_bytes(), 4096).unwrap();
        r.keyframe_received(parsed, bytes.into(), key.complete_at)
    }

    fn need(epoch: u32) -> Option<Msg> { Some(Msg::NeedKey { epoch }) }
    fn ready(epoch: u32, frame: u32) -> Option<Msg> { Some(Msg::KeyReady { epoch, frame }) }

    fn decode(r: &mut Reorder, epoch: u32, id: u32, t: Instant) {
        let key = receive(r, frame(epoch, id, true, t)).unwrap();
        assert_eq!(&key.data[..], &[0, 0, 1, 0x65]);
        assert_eq!((key.epoch, key.frame), (epoch, id));
        assert_eq!(r.key_decoded(epoch, id), ready(epoch, id));
    }

    fn playing(t: Instant) -> Reorder {
        let mut r = Reorder { rtt: Duration::from_millis(20), ..Default::default() };
        assert_eq!(r.tick(t), need(1));
        decode(&mut r, 1, 0, t);
        r
    }

    fn push(r: &mut Reorder, epoch: u32, id: u32, key: bool, t: Instant) -> Vec<u32> {
        let mut out = Vec::new();
        r.push_into(frame(epoch, id, key, t), t, &mut out);
        out.iter().map(|d| d.frame).collect()
    }

    fn final_async_attempt(t: Instant) -> (Reorder, Instant) {
        let mut now = t;
        let mut r = Reorder::default();
        assert_eq!(r.tick(now), need(1));
        for e in 1..=4 {
            receive(&mut r, frame(e, 7, true, now)).unwrap();
            r.watch_key_output(e - 1, 7, now);
            r.watch_key_output(e, 8, now);
            assert_eq!(r.next_deadline(now), None);
            r.watch_key_output(e, 7, now);
            r.watch_key_output(e, 7, now + ASYNC_KEY_WAIT);
            if e == 4 { break; }
            now += ASYNC_KEY_WAIT * (1 << (e - 1));
            assert_eq!(r.next_deadline(now), Some(now));
            assert_eq!(r.tick(now), need(e + 1));
            assert_eq!(r.key_decoded(e, 7), None);
        }
        (r, now + ASYNC_KEY_WAIT)
    }

    #[test]
    fn async_key_output_deadlines_are_exact_and_terminate() {
        let (mut r, final_due) = final_async_attempt(Instant::now());
        assert_eq!(r.next_deadline(final_due), Some(final_due));
        assert!(!r.final_output_due(final_due - Duration::from_nanos(1)));
        assert!(r.final_output_due(final_due));
        assert_eq!(r.tick(final_due), None);
        assert_eq!(r.failed_output(), Some((4, 7)), "caller must close this attempt and report failure");
        assert_eq!(r.key_decoded(4, 7), None, "late output cannot resurrect a failed connection");
        assert_eq!(r.tick(final_due + ASYNC_KEY_WAIT), None);
        assert_eq!(r.key_requests, 4);
    }

    #[test]
    fn last_real_output_cancels_failure_and_only_matches_once() {
        let (mut r, due) = final_async_attempt(Instant::now());
        assert_eq!(r.key_decoded(3, 7), None);
        assert_eq!(r.key_decoded(4, 8), None);
        assert_eq!(r.key_decoded(4, 7), ready(4, 7));
        assert_eq!(r.key_decoded(4, 7), None);
        assert_eq!(r.tick(due), None);
        assert_eq!(r.failed_output(), None);
        assert_eq!(r.next(), Some(8));
    }

    #[test]
    fn suspended_decoder_does_not_fail_and_foreground_gets_one_new_budget() {
        let (mut r, due) = final_async_attempt(Instant::now());
        assert_eq!(r.set_async_output_held(true), None);
        assert_eq!(r.next_deadline(due), None);
        assert_eq!(r.tick(due + ASYNC_KEY_WAIT), None);
        assert_eq!(r.failed_output(), None);
        assert_eq!(r.set_async_output_held(false), need(5));
        assert_eq!(r.set_async_output_held(false), None);
        assert_eq!(r.key_decoded(4, 7), None);
        receive(&mut r, frame(5, 7, true, due)).unwrap();
        r.watch_key_output(5, 7, due);
        assert_eq!(r.tick(due + ASYNC_KEY_WAIT), need(6));
    }

    #[test]
    fn stream_payload_is_exact_and_codec_matches_before_decoder_handoff() {
        let t = Instant::now();
        let mut r = Reorder::default();
        assert_eq!(r.tick(t), need(1));
        for (codec, hevc, yuv444) in [(0, false, false), (1, true, false), (2, true, true)] {
            let epoch = r.epoch();
            let mut key = frame(epoch, 7, true, t);
            key.header.hevc = hevc;
            key.header.yuv444 = yuv444;
            let payload = [key.header.to_bytes().as_slice(), &key.data].concat();
            let h = KeyframeStreamHeader { epoch, codec, frame: 7, len: payload.len() as u32 };
            let header = KeyframeStreamHeader::parse(&h.to_bytes(), 4096).unwrap();
            let bytes = bytes::Bytes::from(payload);
            assert!(r.keyframe_received(header, bytes.slice(..bytes.len() - 1), t).is_none());
            assert!(r.keyframe_received(KeyframeStreamHeader { codec: (codec + 1) % 3, ..header }, bytes.clone(), t).is_none());
            assert_eq!(r.key_decoded(epoch, 7), None);
            let delivered = r.keyframe_received(header, bytes, t).unwrap();
            assert_eq!((delivered.epoch, delivered.frame, delivered.header, delivered.data), (epoch, 7, key.header, key.data));
            assert_eq!(r.key_decoded(epoch, 7), ready(epoch, 7));
            assert_eq!(r.restart_epoch(epoch), need(epoch + 1));
        }
    }

    #[test]
    fn first_key_requires_stream_and_actual_matching_decode() {
        let t = Instant::now();
        let later = t + Duration::from_secs(20);
        let mut r = Reorder::default();
        assert_eq!(r.next_deadline(t), Some(t));
        assert_eq!(r.tick(t), need(1));
        assert_eq!(r.tick(later), None);
        assert_eq!(r.key_decoded(1, 10), None);
        for id in 10..50 {
            r.on_shard(1, id, t);
            assert!(push(&mut r, 1, id, true, t).is_empty());
        }
        assert!(receive(&mut r, frame(1, 10, false, t)).is_none());
        assert!(receive(&mut r, frame(2, 10, true, t)).is_none());
        assert!(receive(&mut r, frame(1, 10, true, t)).is_some());
        assert!(receive(&mut r, frame(1, 12, true, t)).is_none());
        assert_eq!(r.key_decoded(1, 11), None);
        assert_eq!(r.key_decoded(2, 10), None);
        assert!(push(&mut r, 1, 11, false, t).is_empty());
        assert_eq!(r.next(), None);
        assert_eq!(r.next_deadline(later), None);
        assert!(r.resends(later).is_empty());
        assert_eq!(r.key_decoded(1, 10), ready(1, 10));
        assert_eq!(r.key_decoded(1, 10), None);
        assert!(receive(&mut r, frame(1, 10, true, t)).is_none());
        assert_eq!(push(&mut r, 1, 11, false, later), [11]);
        assert_eq!((r.key_requests, r.lost, r.resend_asked), (1, 0, 0));
    }

    #[test]
    fn one_request_per_break_cancel_inflight_and_drop_stale_events_even_on_frame_id_reuse() {
        let t = Instant::now();
        let later = t + Duration::from_secs(2);
        let mut r = playing(t);
        r.on_shard(1, 2, t);
        assert!(push(&mut r, 1, 2, false, t).is_empty());
        assert_eq!(r.mark_need_key(1, t), need(2));
        assert_eq!(r.mark_need_key(1, later), None);
        assert_eq!(r.mark_need_key(2, later), None);
        assert!(r.resends(later).is_empty());
        assert!(receive(&mut r, frame(2, 0, true, later)).is_some());
        assert_eq!(r.restart_epoch(2), need(3));
        assert_eq!(r.restart_epoch(2), None);
        assert!(receive(&mut r, frame(2, 0, true, later)).is_none());
        assert!(receive(&mut r, frame(3, 0, true, later)).is_some());
        assert_eq!(r.key_decoded(2, 0), None);
        assert_eq!(r.next(), None);
        assert_eq!(r.recovered, None);
        assert_eq!(r.key_decoded(3, 0), ready(3, 0));
        assert_eq!(r.recovered, Some((later - t, Some(later - t))));
        for old in [1, 2] {
            r.on_shard(old, 2, later);
            assert!(push(&mut r, old, 1, false, later).is_empty());
            assert!(push(&mut r, old, 6, true, later).is_empty());
            assert_eq!(r.mark_need_key(old, later), None);
            assert_eq!(r.key_decoded(old, 0), None);
        }
        assert_eq!(r.next_deadline(later), None);
        assert_eq!(push(&mut r, 3, 1, false, later), [1]); // No buffered P2 from epoch 1.
        assert_eq!(r.mark_need_key(3, later), need(4));
        assert_eq!(r.recovered, None);
        assert_eq!((r.epoch(), r.key_requests, r.lost), (4, 4, 2));
    }

    #[test]
    fn no_output_key_retries_once_and_old_feedback_cannot_unblock_the_new_epoch() {
        let t = Instant::now();
        let mut r = Reorder::default();
        assert_eq!(r.tick(t), need(1));
        receive(&mut r, frame(1, 10, true, t)).unwrap();
        r.key_no_output(0, 10, t);
        r.key_no_output(1, 11, t);
        assert_eq!(r.next_deadline(t), None);
        r.key_no_output(1, 10, t);
        r.key_no_output(1, 10, t + EMPTY_KEY_RETRY / 2);
        let due = t + EMPTY_KEY_RETRY;
        assert_eq!(r.next_deadline(t), Some(due));
        assert_eq!(r.tick(due - Duration::from_nanos(1)), None);
        assert_eq!(r.tick(due), need(2));
        assert_eq!(r.tick(due + Duration::from_secs(30)), None);
        assert_eq!(r.next(), None);
        receive(&mut r, frame(2, 10, true, due)).unwrap();
        r.key_no_output(1, 10, due);
        assert_eq!(r.key_decoded(1, 10), None);
        assert_eq!(r.next_deadline(due), None);
        r.key_no_output(2, 10, due);
        assert_eq!(r.next_deadline(due), Some(due + EMPTY_KEY_RETRY * 2));
        assert_eq!(r.key_decoded(2, 10), ready(2, 10));
        assert_eq!(r.tick(due + EMPTY_KEY_RETRY * 2), None);
        assert_eq!(push(&mut r, 2, 11, false, due), [11]);
        assert_eq!((r.lost, r.key_requests), (0, 2));
    }

    #[test]
    fn empty_key_backoff_caps_and_success_resets_it() {
        let mut now = Instant::now();
        let mut r = Reorder::default();
        assert_eq!(r.tick(now), need(1));
        for (i, ms) in [500, 1000, 2000, 4000, 4000, 4000].into_iter().enumerate() {
            let epoch = i as u32 + 1;
            receive(&mut r, frame(epoch, 7, true, now)).unwrap();
            r.key_no_output(epoch, 7, now);
            now += Duration::from_millis(ms);
            assert_eq!(r.next_deadline(now), Some(now));
            assert_eq!(r.tick(now), need(epoch + 1));
            assert_eq!(r.tick(now), None);
        }
        receive(&mut r, frame(7, 7, true, now)).unwrap();
        assert_eq!(r.key_decoded(7, 7), ready(7, 7));
        assert_eq!(r.restart_epoch(7), need(8));
        receive(&mut r, frame(8, 7, true, now)).unwrap();
        r.key_no_output(8, 7, now);
        assert_eq!(r.next_deadline(now), Some(now + EMPTY_KEY_RETRY));
    }

    #[test]
    fn rejected_bootstrap_key_restarts_once_without_decode_ack_or_timer() {
        let now = Instant::now();
        let mut r = Reorder::default();
        assert_eq!(r.tick(now), need(1));
        assert!(receive(&mut r, frame(1, 10, true, now)).is_some());
        assert_eq!(r.next_deadline(now), None, "decoding has no retry timer");
        assert_eq!(r.mark_need_key(1, now), need(2));
        assert_eq!(r.mark_need_key(1, now), None, "duplicate rejection from old epoch");
        assert_eq!(r.mark_need_key(2, now), None, "waiting for a replacement key");
        assert_eq!(r.key_decoded(1, 10), None, "late old decode cannot acknowledge");
        assert!(receive(&mut r, frame(2, 10, true, now)).is_some());
        assert_eq!(r.key_decoded(2, 10), ready(2, 10));
        assert_eq!(r.mark_need_key(1, now), None, "stale failure can't drop the recovered picture");
        assert_eq!(r.key_requests, 2);
    }

    #[test]
    fn restart_before_key_arrival_discards_old_stream_and_does_not_repeat_by_timer() {
        let t = Instant::now();
        let mut r = Reorder::default();
        assert_eq!(r.tick(t), need(1));
        assert_eq!(r.restart_epoch(1), need(2));
        assert!(receive(&mut r, frame(1, 90, true, t)).is_none());
        for ms in [4, 300, 2000, 30_000] {
            let now = t + Duration::from_millis(ms);
            assert_eq!(r.tick(now), None);
            assert_eq!(r.next_deadline(now), None);
        }
        decode(&mut r, 2, 1, t);
        assert_eq!(push(&mut r, 2, 2, false, t), [2]);
    }

    #[test]
    fn complete_frames_reorder_without_duplicate_output() {
        let t = Instant::now();
        let mut r = playing(t);
        assert!(push(&mut r, 1, 2, false, t).is_empty());
        assert!(push(&mut r, 1, 2, false, t).is_empty());
        assert_eq!(push(&mut r, 1, 1, false, t), [1, 2]);
        assert!(push(&mut r, 1, 1, false, t).is_empty());
        assert_eq!(r.tick(t + Duration::from_secs(1)), None);
        assert_eq!(r.next(), Some(3));
    }

    #[test]
    fn gap_loss_drops_deltas_and_recovery_requires_decode() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut r = playing(t);
        r.on_shard(1, 1, t);
        assert!(push(&mut r, 1, 2, false, t).is_empty());
        assert_eq!(r.tick(ms(5)), None);
        assert_eq!(r.tick(ms(20)), need(2));
        assert!(push(&mut r, 1, 3, false, ms(30)).is_empty());
        assert_eq!(r.tick(ms(400)), None);
        assert!(receive(&mut r, frame(2, 5, true, ms(500))).is_some());
        assert!(push(&mut r, 2, 6, false, ms(500)).is_empty());
        assert_eq!(r.recovered, None);
        assert_eq!(r.key_decoded(2, 5), ready(2, 5));
        assert_eq!(push(&mut r, 2, 6, false, ms(520)), [6]);
        assert_eq!(r.lost, 1);
    }

    #[test]
    fn missing_shards_repair_once_before_loss_and_flush_in_actual_order() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut r = playing(t);
        r.on_shard(1, 1, t);
        r.on_shard(1, 2, ms(1));
        assert!(push(&mut r, 1, 2, false, ms(1)).is_empty());
        assert_eq!(r.next_deadline(ms(1)), Some(ms(4)));
        assert!(r.resends(ms(2)).is_empty());
        assert_eq!(r.resends(ms(4)), [1]);
        assert!(r.resends(ms(6)).is_empty());
        assert_eq!(r.tick(ms(40)), None);
        assert_eq!(push(&mut r, 1, 1, false, ms(45)), [1, 2]);
        assert_eq!((r.lost, r.key_requests, r.resend_asked, r.resend_saved), (0, 1, 1, 1));
        assert_eq!(r.next_deadline(ms(45)), None);
    }

    #[test]
    fn missing_whole_frame_repair_times_out_without_a_keyframe_retry_deadline() {
        let t = Instant::now();
        let mut r = playing(t);
        r.on_shard(1, 2, t);
        assert!(push(&mut r, 1, 2, false, t).is_empty());
        assert_eq!(r.resends(t + RESEND_AFTER), [1]);
        let expire = r.next_deadline(t + RESEND_AFTER).unwrap();
        assert_eq!(r.tick(expire - Duration::from_nanos(1)), None);
        assert_eq!(r.tick(expire), need(2));
        assert_eq!(r.next_deadline(expire), None);
        assert!(r.resends(expire).is_empty());
        assert_eq!(r.lost, 1);
    }

    #[test]
    fn newest_stuck_frame_retries_once_but_progress_postpones_the_timeout() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut r = playing(t);
        for i in 0..10 {
            r.on_shard(1, 1, ms(50 * i));
            assert_eq!(r.tick(ms(50 * i + 40)), None);
        }
        assert_eq!(push(&mut r, 1, 1, false, ms(500)), [1]);
        r.on_shard(1, 2, ms(500));
        assert!(r.resends(ms(540)).is_empty());
        assert_eq!(r.resends(ms(551)), [2]);
        let expire = r.next_deadline(ms(551)).unwrap();
        assert_eq!(r.tick(expire - Duration::from_nanos(1)), None);
        assert_eq!(r.tick(expire), need(2));
        assert_eq!(r.lost, 1);
    }

    #[test]
    fn large_gap_is_not_repaired_frame_by_frame() {
        let t = Instant::now();
        let mut r = playing(t);
        let far = BEHIND_MAX + 2;
        r.on_shard(1, far, t);
        assert!(push(&mut r, 1, far, false, t).is_empty());
        assert!(r.resends(t + RESEND_AFTER).is_empty());
        assert_eq!(r.tick(t + Duration::from_millis(20)), need(2));
    }

    #[test]
    fn normal_intra_frame_in_live_epoch_skips_loss_without_recovery_handshake() {
        let t = Instant::now();
        let mut r = playing(t);
        r.on_shard(1, 1, t);
        r.on_shard(1, 3, t);
        assert!(push(&mut r, 1, 3, false, t).is_empty());
        assert_eq!(push(&mut r, 1, 2, true, t), [2, 3]);
        assert_eq!(r.tick(t + Duration::from_millis(500)), None);
        assert_eq!(r.next_deadline(t), None);
        assert_eq!(r.lost, 0);
    }
}
