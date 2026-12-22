//! One datagram reader per connection. Playback queues, audio sinks and diagnostics
//! belong to the endpoint, but ACK timing, repair and ordering do not.

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use bytes::Bytes;
use iroh::endpoint::Connection;
use rc_proto::{
    proto::{FrameHeader, KeyframeStreamHeader, Msg},
    reorder::{Delivered, FRAME_LINGER, REPORT_EVERY, RESEND_SLACK, Reorder},
};
use rc_stream::{
    fec::Assembler,
    wire::{self, Ack, Resend, ShardHeader, T_AUDIO, T_AUDIO_RED},
};
use tokio::sync::mpsc;

pub const MAX_KEYFRAME_BYTES: u32 = 16 * 1024 * 1024;

pub async fn read_keyframe_stream(
    recv: &mut iroh::endpoint::RecvStream,
) -> Result<(KeyframeStreamHeader, Bytes), Option<u32>> {
    let mut hdr = [0u8; KeyframeStreamHeader::SIZE];
    if recv.read_exact(&mut hdr).await.is_err() {
        let _ = recv.stop(0u32.into());
        return Err(None);
    }
    let Some(header) = KeyframeStreamHeader::parse(&hdr, MAX_KEYFRAME_BYTES) else {
        let _ = recv.stop(0u32.into());
        return Err(None);
    };
    let mut payload = vec![0u8; header.len as usize];
    if recv.read_exact(&mut payload).await.is_err() {
        let _ = recv.stop(0u32.into());
        return Err(Some(header.epoch));
    }
    Ok((header, payload.into()))
}

pub enum FramePush {
    Queued,
    DroppedPFrame,
    Closed,
}

/// Reliable keyframe stream and lifecycle events fed into `video_rx::run` so it
/// stays the single owner of `Reorder` and `Assembler`.
pub enum RxEvent {
    Keyframe { header: KeyframeStreamHeader, payload: Bytes },
    KeyDecoded { epoch: u32, frame: u32 },
    KeyNoOutput { epoch: u32, frame: u32 },
    /// Output-aware asynchronous decoder accepted a key for processing.
    WatchKeyOutput { epoch: u32, frame: u32 },
    OutputDemandChanged,
    // A decoder error also invalidates a live datagram chain. A buffered
    // picture, by contrast, can still be released by the next datagram.
    DecodeFailed { epoch: u32 },
    // Decoder output couldn't produce a valid visible frame for this epoch.
    InvalidFrame { epoch: u32 },
    /// Restart recovery; when `Some(epoch)`, only restart if that epoch is still active.
    RestartEpoch(Option<u32>),
    ExpectPathEpoch(u64),
    PathEpoch(u64),
}

/// Synchronous taps for tracing and counters, not a second media queue.
pub enum Sample {
    Shard(ShardHeader, usize),
    Complete(u32),
    Picture { frame: u32, host_us: u32, bytes: usize, recovered: bool },
    Recovered(Duration, Option<Duration>),
    Loss { missing: Option<u32>, asked: bool },
    Report {
        key_requests: u64,
        lost: u64,
        resend_asked: u64,
        resend_saved: u64,
        failed: u16,
        path_epoch: u64,
        rx_bytes_delta: u64,
        span: Duration,
    },
}

struct Pictures {
    asm: Assembler,
    ro: Reorder,
    recent_acked: VecDeque<u32>,
    /// Tracks `(path_epoch, repaired)` for assembled frames until `push()` confirms they are queued.
    assembled_meta: HashMap<(u32, u32), (u64, bool)>,
}

impl Pictures {
    fn new() -> Self {
        Self {
            asm: Assembler::new(FRAME_LINGER),
            ro: Reorder::default(),
            recent_acked: VecDeque::with_capacity(64),
            assembled_meta: HashMap::new(),
        }
    }

    fn push(
        &mut self,
        datagram: &[u8],
        now: Instant,
        out: &mut Vec<Delivered>,
        ack: impl FnOnce(Ack),
        sample: &mut impl FnMut(Sample),
    ) {
        if let Some((h, _)) = ShardHeader::parse(datagram)
            && self.asm.accepts_path_epoch(u64::from(h.path_epoch))
        {
            self.ro.on_shard(self.ro.epoch(), h.frame, now);
            sample(Sample::Shard(h, datagram.len()));
        }
        let Some(c) = self.asm.push(datagram, now) else { return };
        sample(Sample::Complete(c.frame));
        let mut prev_mask = 0u32;
        for &f in &self.recent_acked {
            let diff = c.frame.wrapping_sub(f);
            if (1..=32).contains(&diff) {
                prev_mask |= 1u32 << (diff - 1);
            }
        }
        if self.recent_acked.len() == 64 {
            self.recent_acked.pop_front();
        }
        self.recent_acked.push_back(c.frame);
        // ACK assembly, not playout: out-of-order frames can wait for their predecessors.
        ack(Ack { frame: c.frame, recovered: c.recovered, resent: c.resent, prev_mask });

        let Some((header, body)) = FrameHeader::parse(&c.data) else { return };
        let bytes = c.data.len();
        let body_at = bytes - body.len();
        let epoch = self.ro.epoch();
        self.assembled_meta.insert((epoch, c.frame), (c.path_epoch, c.recovered || c.resent));
        sample(Sample::Picture { frame: c.frame, host_us: header.host_us, bytes, recovered: c.recovered });
        let d = Delivered {
            recovery_key: false,
            epoch,
            frame: c.frame,
            header,
            data: Bytes::from_owner(self.asm.pooled_data(c.data)).slice(body_at..),
            complete_at: now,
        };
        self.ro.push_into(d, now, out);
    }

    /// Same logical picture-byte unit as assembled datagrams, excluding transport
    /// overhead. Sample accepted recovery payloads exactly once, before decode/ACK.
    fn receive_key(&mut self, header: KeyframeStreamHeader, payload: Bytes, now: Instant, sample: &mut impl FnMut(Sample)) -> Option<Delivered> {
        let bytes = payload.len();
        let d = self.ro.keyframe_received(header, payload, now)?;
        sample(Sample::Picture { frame: d.frame, host_us: d.header.host_us, bytes, recovered: false });
        Some(d)
    }

    fn note_queued(&mut self, epoch: u32, frame: u32) {
        if let Some((path_epoch, repaired)) = self.assembled_meta.remove(&(epoch, frame)) {
            self.asm.note_valid_frame(path_epoch, repaired);
        }
    }

    fn clear_meta(&mut self) {
        self.assembled_meta.clear();
    }
}

pub async fn run(
    conn: Connection, ctrl: mpsc::UnboundedSender<Msg>, rx_events: Option<mpsc::UnboundedReceiver<RxEvent>>,
    push: impl FnMut(Delivered) -> FramePush, audio: impl FnMut(Bytes), drop_shard: impl FnMut() -> bool,
    sample: impl FnMut(Sample),
) {
    // Desktop decoders never arm the async mobile watchdog.
    let _ = run_with_decode_outcome(conn, ctrl, rx_events, push, audio, drop_shard, sample, || false).await;
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_with_decode_outcome(
    conn: Connection,
    ctrl: mpsc::UnboundedSender<Msg>,
    mut rx_events: Option<mpsc::UnboundedReceiver<RxEvent>>,
    mut push: impl FnMut(Delivered) -> FramePush,
    mut audio: impl FnMut(Bytes),
    mut drop_shard: impl FnMut() -> bool,
    mut sample: impl FnMut(Sample),
    output_held: impl Fn() -> bool,
) -> Option<(u32, u32)> {
    let mut first_idr_since = Some(Instant::now());
    let mut rx = Pictures::new();
    let _ = rx.ro.set_async_output_held(output_held());
    let mut tick = tokio::time::interval(REPORT_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut delivered = Vec::new();
    let mut prev_key_requests = 0u64;
    let mut prev_lost = 0u64;
    let mut prev_resends = (0u64, 0u64);
    let mut prev_report_epoch: Option<u64> = None;
    let mut prev_rx_bytes = 0u64;
    let mut prev_report_at: Option<Instant> = None;
    loop {
        // Both timers stop while there is nothing to look for or report.
        let now = Instant::now();
        let mut deadline = rx.ro.next_deadline(now);
        if deadline.is_some_and(|d| d <= now) {
            // Activity may already have moved into the background before its control
            // wake crossed threads. Never fail an intentionally parked viewer.
            sync_output_demand(&mut rx, &ctrl, output_held());
            if rx.ro.final_output_due(now) {
                // Give receipts already queued when the last timer fired precedence. Only
                // drain the existing snapshot; continuing producers cannot starve the timer.
                if !drain_final_events(rx_events.as_mut(), |ev| {
                    let live = handle_reader_event(ev, &mut rx, &ctrl, &mut delivered, &mut first_idr_since, &mut push, &mut sample, &output_held, now);
                    (live, rx.ro.final_output_due(now))
                }) { return None; }
                sync_output_demand(&mut rx, &ctrl, output_held());
            }
            run_deadline(&mut rx, &conn, &ctrl, now, &mut sample);
            if let Some(stall) = rx.ro.failed_output() { return Some(stall); }
            deadline = rx.ro.next_deadline(Instant::now());
        }
        let reporting = deadline.is_some() || rx.asm.has_partials();
        tokio::select! {
            d = conn.read_datagram() => {
                let Ok(d) = d else { return None };
                if matches!(d.first(), Some(&T_AUDIO | &T_AUDIO_RED)) {
                    audio(d);
                    continue;
                }
                if !wire::is_shard(&d) || drop_shard() {
                    continue;
                }
                let now = Instant::now();
                let ack = |a: Ack| {
                    let _ = conn.send_datagram(Bytes::copy_from_slice(&a.encode()));
                };
                rx.push(&d, now, &mut delivered, ack, &mut sample);
                if !deliver_frames(&mut rx, &ctrl, &mut delivered, &mut first_idr_since, &mut push, now) {
                    return None;
                }
                if let Some((after, still)) = rx.ro.recovered.take() {
                    sample(Sample::Recovered(after, still));
                }
            }
            ev = async {
                match rx_events.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                let Some(ev) = ev else {
                    rx_events = None;
                    continue;
                };
                let now = Instant::now();
                if !handle_reader_event(ev, &mut rx, &ctrl, &mut delivered, &mut first_idr_since, &mut push, &mut sample, &output_held, now) { return None; }
            }
            _ = tokio::time::sleep_until(deadline.unwrap_or(now).into()), if deadline.is_some() => {
                // One deadline owner: the top of the loop first applies lifecycle
                // transitions and drains any already-queued final acknowledgement.
            }
            _ = tick.tick(), if reporting => {
                let now = Instant::now();
                rx.ro.rtt = Duration::from_secs_f64(rc_net::net::selected_path(&conn).1.max(0.0) / 1000.0);
                // Shards sent again must still find their frame.
                rx.asm.set_linger(FRAME_LINGER.max(rx.ro.rtt * 2 + RESEND_SLACK));
                rx.asm.expire(now);
                let r = rx.asm.take_report();
                if r.shards_expected > 0 {
                    let _ = conn.send_datagram(r.encode().into());
                }
                let (rx_bytes_delta, span) = if prev_report_epoch == Some(r.path_epoch) {
                    (
                        r.rx_bytes.saturating_sub(prev_rx_bytes),
                        prev_report_at
                            .map_or(REPORT_EVERY, |at| now.saturating_duration_since(at))
                            .min(REPORT_EVERY * 2),
                    )
                } else {
                    (r.rx_bytes, REPORT_EVERY)
                };
                prev_report_epoch = Some(r.path_epoch);
                prev_rx_bytes = r.rx_bytes;
                prev_report_at = Some(now);
                sample(Sample::Report {
                    key_requests: rx.ro.key_requests - prev_key_requests,
                    lost: rx.ro.lost - prev_lost,
                    resend_asked: rx.ro.resend_asked - prev_resends.0,
                    resend_saved: rx.ro.resend_saved - prev_resends.1,
                    failed: r.frames_failed,
                    path_epoch: r.path_epoch,
                    rx_bytes_delta,
                    span,
                });
                prev_key_requests = rx.ro.key_requests;
                prev_lost = rx.ro.lost;
                prev_resends = (rx.ro.resend_asked, rx.ro.resend_saved);
            }
        }
    }
}

// Process only the snapshot present at expiry, stopping if the deadline no longer
// exists. Returning false preserves frame-queue shutdown as an ordinary reader exit.
fn drain_final_events(
    events: Option<&mut mpsc::UnboundedReceiver<RxEvent>>,
    mut visit: impl FnMut(RxEvent) -> (bool, bool),
) -> bool {
    let Some(events) = events else { return true };
    for _ in 0..events.len() {
        let Ok(ev) = events.try_recv() else { break };
        let (live, deadline_still_due) = visit(ev);
        if !live { return false; }
        if !deadline_still_due { break; }
    }
    true
}

fn sync_output_demand(rx: &mut Pictures, ctrl: &mpsc::UnboundedSender<Msg>, held: bool) {
    if let Some(msg) = rx.ro.set_async_output_held(held) {
        rx.clear_meta();
        let _ = ctrl.send(msg);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_reader_event(
    ev: RxEvent, rx: &mut Pictures, ctrl: &mpsc::UnboundedSender<Msg>, delivered: &mut Vec<Delivered>,
    first_idr_since: &mut Option<Instant>, push: &mut impl FnMut(Delivered) -> FramePush,
    sample: &mut impl FnMut(Sample), output_held: &impl Fn() -> bool, now: Instant,
) -> bool {
    match ev {
        RxEvent::Keyframe { header, payload } => {
            if let Some(d) = rx.receive_key(header, payload, now, sample) {
                delivered.push(d);
                if !deliver_frames(rx, ctrl, delivered, first_idr_since, push, now) {
                    return false;
                }
            }
        }
        RxEvent::OutputDemandChanged => sync_output_demand(rx, ctrl, output_held()),
        RxEvent::WatchKeyOutput { epoch, frame } => rx.ro.watch_key_output(epoch, frame, now),
        RxEvent::KeyNoOutput { epoch, frame } => rx.ro.key_no_output(epoch, frame, now),
        RxEvent::KeyDecoded { epoch, frame } => {
            if let Some(msg) = rx.ro.key_decoded(epoch, frame) {
                let _ = ctrl.send(msg);
            }
            if let Some((after, still)) = rx.ro.recovered.take() {
                sample(Sample::Recovered(after, still));
            }
        }
        RxEvent::DecodeFailed { epoch } | RxEvent::InvalidFrame { epoch } => {
            if let Some(msg) = rx.ro.mark_need_key(epoch, now) {
                rx.clear_meta();
                let _ = ctrl.send(msg);
                sample(Sample::Loss { missing: None, asked: true });
            }
        }
        RxEvent::RestartEpoch(target_epoch) => {
            let epoch = target_epoch.unwrap_or_else(|| rx.ro.epoch());
            if let Some(msg) = rx.ro.restart_epoch(epoch) {
                rx.clear_meta();
                let _ = ctrl.send(msg);
                sample(Sample::Loss { missing: None, asked: true });
            }
        }
        RxEvent::ExpectPathEpoch(epoch) => {
            rx.asm.expect_path_epoch(epoch);
        }
        RxEvent::PathEpoch(epoch) => {
            rx.asm.set_path_epoch(epoch);
            let cur = rx.asm.path_epoch();
            rx.assembled_meta.retain(|_, (pe, _)| *pe == cur);
        }
    }
    true
}

fn deliver_frames(
    rx: &mut Pictures,
    ctrl: &mpsc::UnboundedSender<Msg>,
    delivered: &mut Vec<Delivered>,
    first_idr_since: &mut Option<Instant>,
    push: &mut impl FnMut(Delivered) -> FramePush,
    now: Instant,
) -> bool {
    for f in delivered.drain(..) {
        let epoch = f.epoch;
        let frame = f.frame;
        // Assembly time is carried by the reordered frame. Report it only
        // after the decoder queue accepted a complete keyframe, once per reader.
        let first_idr = first_idr_since.filter(|_| f.header.key && !f.data.is_empty())
            .map(|start| (start, f.frame, f.complete_at));
        match push(f) {
            FramePush::Queued => {
                rx.note_queued(epoch, frame);
                if let Some((start, frame, assembled)) = first_idr {
                    *first_idr_since = None;
                    tracing::info!(frame, assembled_us = assembled.duration_since(start).as_micros() as u64,
                        queued_us = start.elapsed().as_micros() as u64, "first_idr_assembled");
                }
            }
            FramePush::DroppedPFrame => {
                // The frames after it cannot be decoded either.
                if let Some(msg) = rx.ro.mark_need_key(epoch, now) {
                    rx.clear_meta();
                    let _ = ctrl.send(msg);
                }
                break;
            }
            FramePush::Closed => return false,
        }
    }
    true
}

fn run_deadline(
    rx: &mut Pictures,
    conn: &Connection,
    ctrl: &mpsc::UnboundedSender<Msg>,
    now: Instant,
    sample: &mut impl FnMut(Sample),
) {
    for f in rx.ro.resends(now) {
        if let Some(shards) = rx.asm.wanted(f) {
            let _ = conn.send_datagram(Resend { frame: f, shards }.encode().into());
        }
    }
    let lost = rx.ro.lost;
    let prev_next = rx.ro.next();
    let asked_msg = rx.ro.tick(now);
    let asked = asked_msg.is_some();
    if let Some(msg) = asked_msg {
        rx.clear_meta();
        let _ = ctrl.send(msg);
    }
    if rx.ro.lost > lost || asked {
        let missing = (rx.ro.lost > lost).then(|| prev_next.unwrap_or(0));
        sample(Sample::Loss { missing, asked });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rc_stream::fec::{FrameEncoder, ShardLayout};

    fn make_keyframe_stream(epoch: u32, frame: u32, body: &[u8]) -> (KeyframeStreamHeader, Bytes) {
        let fh = FrameHeader { key: true, hevc: false, yuv444: false, width: 640, height: 480, host_us: frame };
        let mut payload = fh.to_bytes().to_vec();
        payload.extend_from_slice(body);
        let h = KeyframeStreamHeader { epoch, codec: 0, frame, len: payload.len() as u32 };
        (h, Bytes::from(payload))
    }

    fn start_epoch(rx: &mut Pictures, now: Instant) -> u32 {
        let Some(Msg::NeedKey { epoch }) = rx.ro.tick(now) else {
            panic!("expected initial NeedKey");
        };
        let (kh, payload) = make_keyframe_stream(epoch, 10, &[10u8; 12]);
        let key = rx.ro.keyframe_received(kh, payload, now).expect("keyframe accepted");
        assert_eq!((key.epoch, key.frame), (epoch, 10));
        assert_eq!(rx.ro.key_decoded(epoch, 10), Some(Msg::KeyReady { epoch, frame: 10 }));
        epoch
    }

    #[test]
    fn queued_last_receipt_wins_expired_timer_on_same_reader() {
        let mut now = Instant::now();
        let mut rx = Pictures::new();
        let (ctrl, mut outbound) = mpsc::unbounded_channel();
        let (tx, mut events) = mpsc::unbounded_channel();
        let mut delivered = Vec::new();
        let mut first_idr_since = None;
        let mut push = |_| FramePush::Queued;
        let mut sample = |_| {};
        let mut request = rx.ro.tick(now);
        for epoch in 1..=4 {
            assert_eq!(request, Some(Msg::NeedKey { epoch }));
            let (header, payload) = make_keyframe_stream(epoch, 7, &[3; 12]);
            for ev in [RxEvent::Keyframe { header, payload }, RxEvent::WatchKeyOutput { epoch, frame: 7 }] {
                assert!(handle_reader_event(ev, &mut rx, &ctrl, &mut delivered, &mut first_idr_since, &mut push, &mut sample, &|| false, now));
            }
            now = rx.ro.next_deadline(now).expect("output deadline");
            if epoch != 4 { request = rx.ro.tick(now); }
        }
        assert!(rx.ro.final_output_due(now));
        tx.send(RxEvent::KeyDecoded { epoch: 3, frame: 7 }).unwrap();
        tx.send(RxEvent::KeyDecoded { epoch: 4, frame: 7 }).unwrap();
        assert!(drain_final_events(Some(&mut events), |ev| {
            let live = handle_reader_event(ev, &mut rx, &ctrl, &mut delivered, &mut first_idr_since, &mut push, &mut sample, &|| false, now);
            (live, rx.ro.final_output_due(now))
        }));
        assert_eq!(rx.ro.tick(now), None);
        assert_eq!(rx.ro.failed_output(), None);
        assert_eq!(outbound.try_recv().unwrap(), Msg::KeyReady { epoch: 4, frame: 7 });
        assert!(outbound.try_recv().is_err());
    }

    #[test]
    fn dropped_delta_frame_requests_a_keyframe_instead_of_breaking_the_chain() {
        let now = Instant::now();
        let mut rx = Pictures::new();
        let epoch = start_epoch(&mut rx, now);
        let next = rx.ro.next().expect("playing");
        let (ctrl, mut outbound) = mpsc::unbounded_channel();
        let mut delivered = vec![Delivered {
            recovery_key: false,
            epoch,
            frame: next,
            header: FrameHeader { key: false, hevc: false, yuv444: false, width: 640, height: 480, host_us: 1 },
            data: Bytes::from_static(b"delta"),
            complete_at: now,
        }];
        let mut first_idr_since = None;
        let mut push = |_| FramePush::DroppedPFrame;
        assert!(deliver_frames(&mut rx, &ctrl, &mut delivered, &mut first_idr_since, &mut push, now));
        assert_eq!(outbound.try_recv().unwrap(), Msg::NeedKey { epoch: epoch + 1 });
        assert!(delivered.is_empty());
        assert!(outbound.try_recv().is_err());
    }

    #[test]
    fn ack_recovered_frame_and_reorder_before_playout() {
        let now = Instant::now();
        let mut rx = Pictures::new();
        let epoch = start_epoch(&mut rx, now);
        let mut encoder = FrameEncoder::new();
        let mut acks = Vec::new();
        let mut delivered = Vec::new();
        for frame in [11u32, 13, 12] {
            let header = FrameHeader { key: frame == 11, hevc: false, yuv444: false, width: 640, height: 480, host_us: frame };
            let body = [frame as u8; 12];
            let data_only = ShardLayout::new(header.to_bytes().len() + body.len(), wire::SHARD_HDR + 12);
            // Frame 11 gets parity so we can drop one data shard and verify RS recovery.
            let layout = if frame == 11 {
                assert_eq!(data_only.data_shards(), 2);
                data_only.with_parity(2)
            } else {
                data_only
            };
            let encoded = encoder.encode_frame_parts_with_layout(frame, 0, &header.to_bytes(), &body, layout);
            let shards: Vec<&[u8]> = encoded.iter().collect();
            for (i, pkt) in shards.into_iter().enumerate() {
                if frame == 11 && i == 0 {
                    continue;
                }
                rx.push(pkt, now, &mut delivered, |a| acks.push(a), &mut |_| {});
            }
            if frame == 13 {
                assert_eq!(acks[1].frame, 13);
                assert_eq!(acks[1].prev_mask, 0b10);
                assert_eq!(delivered.len(), 1);
            }
        }
        assert_eq!(acks[2].prev_mask, 1);
        assert_eq!(delivered.iter().map(|d| (d.epoch, d.frame)).collect::<Vec<_>>(), [(epoch, 11), (epoch, 12), (epoch, 13)]);
        for d in delivered {
            assert_eq!(d.header.host_us, d.frame);
            assert_eq!(&d.data[..], &[d.frame as u8; 12]);
            rx.note_queued(d.epoch, d.frame);
        }
        let report = rx.asm.take_report();
        assert_eq!(report.valid_frames, 3);
        assert_eq!(report.repaired_on_time, 1);
    }

    #[test]
    fn reliable_key_bytes_are_sampled_once_without_fabricating_datagram_or_decode_stats() {
        let now = Instant::now();
        let mut rx = Pictures::new();
        assert_eq!(rx.ro.tick(now), Some(Msg::NeedKey { epoch: 1 }));
        let (h, payload) = make_keyframe_stream(1, 7, &[1; 100]);
        let mut sizes = Vec::new();
        let mut sample = |s| match s {
            Sample::Picture { bytes, recovered: false, .. } => sizes.push(bytes),
            _ => panic!("not a datagram, FEC recovery or decoder output"),
        };
        assert!(rx.receive_key(KeyframeStreamHeader { epoch: 0, ..h }, payload.clone(), now, &mut sample).is_none());
        assert!(rx.receive_key(h, payload.clone(), now, &mut sample).is_some());
        assert!(rx.receive_key(h, payload.clone(), now, &mut sample).is_none());
        assert_eq!(sizes, [payload.len()]);
        assert_eq!(rx.ro.next(), None);
    }

    #[test]
    fn keyframe_stream_and_stale_path_epoch_filtering() {
        let now = Instant::now();
        let mut rx = Pictures::new();
        rx.asm.set_path_epoch(5);
        assert_eq!(rx.ro.tick(now), Some(Msg::NeedKey { epoch: 1 }));

        // Stale recovery epoch keyframe is ignored.
        let (stale_kh, stale_payload) = make_keyframe_stream(0, 1, &[1u8; 8]);
        assert!(rx.ro.keyframe_received(stale_kh, stale_payload, now).is_none());

        // Matching epoch keyframe requires key_decoded to emit KeyReady and open P-frame gate.
        let (kh, payload) = make_keyframe_stream(1, 1, &[1u8; 8]);
        let key = rx.ro.keyframe_received(kh, payload, now).expect("current epoch keyframe");
        assert_eq!(key.frame, 1);
        assert_eq!(rx.ro.key_decoded(1, 1), Some(Msg::KeyReady { epoch: 1, frame: 1 }));

        // Stale path_epoch datagram is ignored by Assembler; current path_epoch completes.
        let mut enc = FrameEncoder::new();
        let fh = FrameHeader { key: false, hevc: false, yuv444: false, width: 64, height: 64, host_us: 2 };
        let body = [2u8; 12];
        let layout = ShardLayout::new(fh.to_bytes().len() + body.len(), wire::SHARD_HDR + 12);
        let stale = enc.encode_frame_parts_with_layout(2, 4, &fh.to_bytes(), &body, layout);
        let mut out = Vec::new();
        for pkt in stale.iter() {
            rx.push(pkt, now, &mut out, |_| panic!("stale path_epoch must not ack"), &mut |_| {});
        }
        assert!(out.is_empty());

        let cur = enc.encode_frame_parts_with_layout(2, 5, &fh.to_bytes(), &body, layout);
        let mut acks = Vec::new();
        for pkt in cur.iter() {
            rx.push(pkt, now, &mut out, |a| acks.push(a), &mut |_| {});
        }
        assert_eq!(acks.len(), 1);
        assert_eq!(out.len(), 1);
        rx.note_queued(out[0].epoch, out[0].frame);
        let r = rx.asm.take_report();
        assert_eq!((r.path_epoch, r.valid_frames), (5, 1));
    }
}
