//! Layer 0 deterministic virtual-clock invariant test suite.
//!
//! Covers the three physical invariants from `docs/plans/network-layers-1-3-redesign.md`:
//! 1. Byte conservation and bounded backlog over FIFO bottleneck and token-bucket policer links.
//! 2. Finite time to picture without `NeedKey` storm/oscillation after burst loss/blackout.
//! 3. Demand-gated, load-evidence-driven, label-symmetric path switching via `PathReferee`.

#[allow(dead_code)]
#[path = "../../../spikes/netshape/src/link.rs"]
mod link;

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use link::{Link, LinkConfig};
use rc_net::referee::{
    ActiveDemand, DeliverySnapshot, PathCandidate, PathReferee, PathTier, RefereeDecision,
};
use rc_proto::{
    proto::{FRAME_HDR, FrameHeader, KeyframeStreamHeader, Msg},
    reorder::Reorder,
};
use rc_stream::{
    fec::{Assembler, FrameEncoder, ShardLayout},
    ledger::{ByteLedger, DeliverySample, PathSignal},
};

const MAX_DATAGRAM: usize = 1200;
const PLAYOUT_WINDOW: Duration = Duration::from_millis(120);
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const REPORT_INTERVAL: Duration = Duration::from_millis(100);
const ASSEMBLER_LINGER: Duration = Duration::from_millis(150);

fn frame_header(key: bool, frame_idx: u32) -> FrameHeader {
    FrameHeader {
        key,
        hevc: false,
        yuv444: false,
        width: 1280,
        height: 720,
        host_us: frame_idx.saturating_mul(33_000),
    }
}

fn synthetic_frame_body(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

struct LedgerRunStats {
    total_offered_bytes: u64,
    total_delivered_bytes: u64,
    link_in_bytes: u64,
    link_dropped_bytes: u64,
    dropped_queue: u64,
    max_queue_ms: f64,
    delivered_frames: u64,
    offered_frames: u64,
    saw_undersupplied: bool,
    min_undersupplied_bps: Option<u64>,
    initial_grant_bytes: usize,
    min_grant_bytes: usize,
}

fn run_ledger_over_link(
    cfg: LinkConfig,
    seed: u64,
    initial_ledger_bps: u64,
    duration: Duration,
) -> LedgerRunStats {
    let base = Instant::now();
    let drain_time = cfg.delay + cfg.queue + Duration::from_millis(200);
    let mut net = Link::<Vec<u8>>::new(cfg, seed);
    let mut ledger = ByteLedger::new(1, initial_ledger_bps, base, PLAYOUT_WINDOW);
    let mut encoder = FrameEncoder::new();
    let mut assembler = Assembler::new(ASSEMBLER_LINGER);
    assembler.set_path_epoch(1);

    let mut next_frame = Duration::ZERO;
    let mut next_report = REPORT_INTERVAL;
    let mut frame_id = 0u32;
    let mut offered_frames = 0u64;
    let mut delivered_frames = 0u64;
    let mut total_offered_bytes = 0u64;
    let mut total_delivered_bytes = 0u64;
    let mut max_queue_ms = 0.0f64;
    let mut saw_undersupplied = false;
    let mut min_undersupplied_bps: Option<u64> = None;
    let mut initial_grant_bytes = 0usize;
    let mut min_grant_bytes = usize::MAX;

    let total_steps = (duration + drain_time).as_millis() as u64;
    for ms in 0..=total_steps {
        let t = Duration::from_millis(ms);
        let now = base + t;

        if t < duration && t >= next_frame {
            next_frame += FRAME_INTERVAL;
            let control_bytes = 32usize;
            let audio_bytes = 120usize;
            let grant = ledger.frame_grant(now, FRAME_INTERVAL, control_bytes, audio_bytes, 64);
            ledger.charge_sent(1, now, control_bytes + audio_bytes);

            if let Some(grant) = grant {
                if initial_grant_bytes == 0 {
                    initial_grant_bytes = grant.payload_bytes;
                }
                min_grant_bytes = min_grant_bytes.min(grant.payload_bytes);
                // Keep synthetic encoded frames inside a realistic size bound while respecting the grant.
                let codec_payload = grant.payload_bytes.clamp(64, 16_000);
                let hdr = frame_header(frame_id == 0, frame_id).to_bytes();
                let body = synthetic_frame_body(codec_payload, frame_id as u8);
                let data_layout = ShardLayout::new(FRAME_HDR + body.len(), MAX_DATAGRAM);

                if let Some(mut committed) = ledger.commit_frame(now, grant, data_layout, body.len())
                {
                    let layout = committed.layout();
                    let encoded = encoder.encode_frame_parts_with_layout(
                        frame_id, 1, &hdr, &body, layout,
                    );
                    let admitter = ledger.admitter(now, MAX_DATAGRAM);
                    let deadline = now + PLAYOUT_WINDOW;
                    let mut local_queued = 0usize;
                    let mut sent_count = 0usize;

                    for pkt in encoded.iter() {
                        if admitter.admits(local_queued, pkt.len(), now, deadline) {
                            let pkt_len = pkt.len();
                            net.push(t, pkt.to_vec(), pkt_len);
                            ledger.shards_sent(now, &mut committed, 1);
                            total_offered_bytes += pkt_len as u64;
                            local_queued += pkt_len;
                            sent_count += 1;
                        } else {
                            break;
                        }
                    }

                    if sent_count > 0 {
                        offered_frames += 1;
                    }
                    ledger.discard_unsent(committed);
                    frame_id = frame_id.wrapping_add(1);
                }
            }
        }

        for pkt in net.pop_ready(t) {
            total_delivered_bytes += pkt.len() as u64;
            if let Some(completed) = assembler.push(&pkt, now) {
                assembler.note_valid_frame(
                    completed.path_epoch,
                    completed.recovered || completed.resent,
                );
                delivered_frames += 1;
            }
        }

        max_queue_ms = max_queue_ms.max(net.queue_ms());
        assembler.expire(now);

        if t >= next_report {
            next_report += REPORT_INTERVAL;
            let report = assembler.take_report();
            ledger.observe(DeliverySample {
                at: now,
                report,
                sent_shard_bytes: total_offered_bytes,
                offered_frames,
                repaired_on_time: report.repaired_on_time,
            });
            if let PathSignal::Undersupplied { media_bps } = ledger.signal(now) {
                saw_undersupplied = true;
                min_undersupplied_bps = Some(
                    min_undersupplied_bps.map_or(media_bps, |prev| prev.min(media_bps)),
                );
                // Layer 2 caps video wire demand at measured delivery when undersupplied.
                ledger.set_path(1, media_bps, now);
            }
        }
    }

    let c = net.counters;
    let link_dropped_bytes =
        c.dropped_queue_bytes + c.dropped_loss_bytes + c.dropped_policer_bytes;
    assert_eq!(
        c.in_bytes,
        c.out_bytes + link_dropped_bytes,
        "link byte conservation violated: {c:?}"
    );
    assert_eq!(total_delivered_bytes, c.out_bytes);

    LedgerRunStats {
        total_offered_bytes,
        total_delivered_bytes,
        link_in_bytes: c.in_bytes,
        link_dropped_bytes,
        dropped_queue: c.dropped_queue,
        max_queue_ms,
        delivered_frames,
        offered_frames,
        saw_undersupplied,
        min_undersupplied_bps,
        initial_grant_bytes,
        min_grant_bytes: if min_grant_bytes == usize::MAX {
            0
        } else {
            min_grant_bytes
        },
    }
}

#[test]
fn invariant_1_byte_conservation_and_bounded_backlog() {
    let run_duration = Duration::from_secs(4);

    // 1a. FIFO bottleneck: 2.5 Mbps, 500 ms link queue (much larger than bound), 20 ms delay, 1% loss.
    let fifo_bps = 2_500_000u64;
    let fifo_cfg = LinkConfig {
        schedule: vec![(fifo_bps as f64, Duration::from_secs(1))],
        queue: Duration::from_millis(500),
        policer_burst: None,
        delay: Duration::from_millis(20),
        loss: 0.01,
        loss_burst: 1,
        hiccup_every: None,
        hiccup: Duration::ZERO,
        hiccup_factor: 1.0,
        catchup_factor: 1.0,
    };
    let fifo_stats = run_ledger_over_link(fifo_cfg, 101, fifo_bps, run_duration);
    // Expected budget over 4 s at 2.5 Mbps plus one playout window and one frame headroom.
    let fifo_budget =
        (fifo_bps as f64 * run_duration.as_secs_f64() / 8.0) as u64 + 64 * 1024;
    assert!(
        fifo_stats.total_offered_bytes <= fifo_budget,
        "FIFO offered bytes {} exceeded budget {}",
        fifo_stats.total_offered_bytes,
        fifo_budget
    );
    assert_eq!(fifo_stats.total_offered_bytes, fifo_stats.link_in_bytes);
    assert!(
        fifo_stats.max_queue_ms < 250.0,
        "FIFO queue depth {} ms exceeded 250 ms bound",
        fifo_stats.max_queue_ms
    );
    assert_eq!(
        fifo_stats.dropped_queue, 0,
        "ByteLedger must bound queue well below the 500 ms link queue limit"
    );
    assert!(
        fifo_stats.delivered_frames > 0 && fifo_stats.total_delivered_bytes > 0,
        "FIFO delivered no valid frames: offered={}",
        fifo_stats.offered_frames
    );

    // 1b. Token-bucket policer (Issue #105 style): start ByteLedger above the 2 Mbps policer
    // so DeliverySamples force PathSignal::Undersupplied and downward budget convergence.
    let policer_bps = 2_000_000u64;
    let over_bps = 4_000_000u64;
    let policer_cfg = LinkConfig {
        schedule: vec![(policer_bps as f64, Duration::from_secs(1))],
        queue: Duration::from_millis(10),
        policer_burst: Some(32 * 1024),
        delay: Duration::from_millis(15),
        loss: 0.0,
        loss_burst: 1,
        hiccup_every: None,
        hiccup: Duration::ZERO,
        hiccup_factor: 1.0,
        catchup_factor: 1.0,
    };
    let policer_stats = run_ledger_over_link(policer_cfg, 202, over_bps, run_duration);
    assert_eq!(policer_stats.total_offered_bytes, policer_stats.link_in_bytes);
    assert_eq!(
        policer_stats.max_queue_ms, 0.0,
        "policer must never build a FIFO queue"
    );
    assert!(
        policer_stats.saw_undersupplied,
        "ByteLedger must emit PathSignal::Undersupplied when initialized at 4 Mbps over a 2 Mbps policer"
    );
    let min_bps = policer_stats
        .min_undersupplied_bps
        .expect("min_undersupplied_bps recorded");
    assert!(
        min_bps < over_bps,
        "undersupplied media_bps {min_bps} must be below initial ledger rate {over_bps}"
    );
    assert!(
        policer_stats.min_grant_bytes < policer_stats.initial_grant_bytes,
        "ByteLedger must converge frame grant downward (initial={}, min={})",
        policer_stats.initial_grant_bytes,
        policer_stats.min_grant_bytes
    );
    assert!(
        policer_stats.delivered_frames > 20 && policer_stats.total_delivered_bytes > 0,
        "policer delivered too few valid frames: {} (dropped={})",
        policer_stats.delivered_frames,
        policer_stats.link_dropped_bytes
    );

    // 1c. DeadlineAdmitter explicitly rejects expired deadlines and over-watermark frames.
    let now = Instant::now();
    let admit_ledger = ByteLedger::new(1, 2_000_000, now, PLAYOUT_WINDOW);
    let admitter = admit_ledger.admitter(now, MAX_DATAGRAM);
    let watermark =
        MAX_DATAGRAM.max((2_000_000u128 * PLAYOUT_WINDOW.as_nanos() / 8_000_000_000) as usize);
    assert!(
        admitter.admits(0, MAX_DATAGRAM, now, now + PLAYOUT_WINDOW),
        "in-budget frame before deadline must be admitted"
    );
    assert!(
        !admitter.admits(0, MAX_DATAGRAM, now, now),
        "frame with now >= deadline must be rejected"
    );
    assert!(
        !admitter.admits(0, MAX_DATAGRAM, now + Duration::from_millis(1), now),
        "frame past deadline must be rejected"
    );
    assert!(
        !admitter.admits(watermark, 1, now, now + PLAYOUT_WINDOW),
        "frame whose queued_bytes + frame_bytes exceeds watermark must be rejected"
    );
}

#[test]
fn invariant_2_finite_time_to_picture_without_oscillation() {
    let base = Instant::now();
    let cfg = LinkConfig {
        schedule: vec![(4_000_000.0, Duration::from_secs(1))],
        queue: Duration::from_millis(150),
        policer_burst: None,
        delay: Duration::from_millis(15),
        loss: 0.0,
        loss_burst: 1,
        hiccup_every: None,
        hiccup: Duration::ZERO,
        hiccup_factor: 1.0,
        catchup_factor: 1.0,
    };
    let mut net = Link::<Vec<u8>>::new(cfg, 303);
    let mut encoder = FrameEncoder::new();
    let mut assembler = Assembler::new(ASSEMBLER_LINGER);
    let mut reorder = Reorder::default();
    reorder.rtt = Duration::from_millis(30);

    let mut sent_key_epochs = HashSet::<u32>::new();
    let mut inflight_key: Option<(u32, u32, Duration)> = None;
    let mut pending_decode: Option<(u32, u32, Duration)> = None;
    let mut delivered_before_blackout = 0u32;
    let mut delivered_after_recovery = 0u32;
    let mut recovered_at: Option<Duration> = None;

    let blackout_start = Duration::from_millis(600);
    let blackout_end = Duration::from_millis(900);
    let stream_delay = Duration::from_millis(30);
    let decode_delay = Duration::from_millis(10);

    let send_p_frame = |net: &mut Link<Vec<u8>>,
                        enc: &mut FrameEncoder,
                        t: Duration,
                        epoch: u32,
                        frame: u32| {
        let hdr = frame_header(false, frame).to_bytes();
        let body = synthetic_frame_body(2_000, frame as u8);
        let layout = ShardLayout::new(FRAME_HDR + body.len(), MAX_DATAGRAM);
        let encoded = enc.encode_frame_parts_with_layout(frame, epoch, &hdr, &body, layout);
        for pkt in encoded.iter() {
            net.push(t, pkt.to_vec(), pkt.len());
        }
    };

    let schedule_keyframe =
        |epoch: u32, frame: u32, t: Duration, sent: &mut HashSet<u32>, inflight: &mut Option<(u32, u32, Duration)>| {
            assert!(
                sent.insert(epoch),
                "sent more than one recovery IDR for epoch {epoch}"
            );
            *inflight = Some((epoch, frame, t + stream_delay));
        };

    // Initial startup request for epoch 1.
    let start_msg = reorder.tick(base);
    assert_eq!(start_msg, Some(Msg::NeedKey { epoch: 1 }));
    let mut host_epoch = 1u32;
    let mut host_frame = 0u32;
    assembler.set_path_epoch(u64::from(host_epoch));
    schedule_keyframe(host_epoch, host_frame, Duration::ZERO, &mut sent_key_epochs, &mut inflight_key);

    let mut next_frame = FRAME_INTERVAL;
    let mut out = Vec::new();

    for ms in 0..=2_500u64 {
        let t = Duration::from_millis(ms);
        let now = base + t;
        let in_blackout = t >= blackout_start && t < blackout_end;

        // Deliver reliable STREAM_KEYFRAME once stream transfer finishes (and blackout is over).
        if !in_blackout
            && let Some((epoch, frame, arrive_at)) = inflight_key
            && t >= arrive_at
        {
            inflight_key = None;
            let hdr = frame_header(true, frame);
            let mut payload = hdr.to_bytes().to_vec();
            payload.extend_from_slice(&synthetic_frame_body(4_000, epoch as u8));
            let key_hdr = KeyframeStreamHeader {
                epoch,
                codec: 0,
                frame,
                len: payload.len() as u32,
            };
            if let Some(d) = reorder.keyframe_received(key_hdr, payload.into(), now) {
                pending_decode = Some((d.epoch, d.frame, t + decode_delay));
            }
        }

        // Confirm keyframe decode -> Msg::KeyReady opens the P-frame gate.
        if let Some((epoch, frame, done_at)) = pending_decode
            && t >= done_at
        {
            pending_decode = None;
            let ready = reorder.key_decoded(epoch, frame);
            assert_eq!(ready, Some(Msg::KeyReady { epoch, frame }));
            if epoch == 2 && recovered_at.is_none() {
                recovered_at = Some(t);
            }
        }

        // Host generates P-frames only while not waiting for recovery IDR.
        if t >= next_frame {
            next_frame += FRAME_INTERVAL;
            if reorder.next().is_some() || (host_epoch == 2 && t >= blackout_end) {
                let id = host_frame.wrapping_add(1);
                host_frame = id;
                if !in_blackout {
                    send_p_frame(&mut net, &mut encoder, t, host_epoch, id);
                } else {
                    // During blackout, drop outgoing datagrams to advance frame IDs and create a gap.
                    let _ = id;
                }
            }
        }

        // Deliver arrived datagrams through Assembler -> Reorder.
        out.clear();
        for pkt in net.pop_ready(t) {
            if let Some(completed) = assembler.push(&pkt, now) {
                let (hdr, body) = FrameHeader::parse(&completed.data).expect("valid frame header");
                reorder.on_shard(completed.path_epoch as u32, completed.frame, now);
                let delivered = rc_proto::reorder::Delivered {
                    recovery_key: false,
                    epoch: completed.path_epoch as u32,
                    frame: completed.frame,
                    header: hdr,
                    data: body.to_vec().into(),
                    complete_at: now,
                };
                reorder.push_into(delivered, now, &mut out);
            }
        }

        for d in &out {
            if d.epoch == 1 {
                delivered_before_blackout += 1;
            } else if d.epoch == 2 {
                delivered_after_recovery += 1;
            }
        }

        // Drive Reorder timers.
        let _ = reorder.resends(now);
        if let Some(Msg::NeedKey { epoch }) = reorder.tick(now) {
            host_epoch = epoch;
            host_frame = host_frame.wrapping_add(1);
            assembler.set_path_epoch(u64::from(epoch));
            let send_at = if in_blackout { blackout_end } else { t };
            schedule_keyframe(epoch, host_frame, send_at, &mut sent_key_epochs, &mut inflight_key);
        }

        assembler.expire(now);
    }

    assert!(
        delivered_before_blackout >= 10,
        "expected normal P-frame delivery before blackout, got {delivered_before_blackout}"
    );
    let rec_t = recovered_at.expect("must recover to Phase::Playing after blackout");
    assert!(
        rec_t - blackout_end < Duration::from_millis(500),
        "recovery took too long after blackout ended: {:?}",
        rec_t - blackout_end
    );
    assert_eq!(
        reorder.key_requests, 2,
        "expected exactly 1 initial + 1 recovery key request (no NeedKey storm), got {}",
        reorder.key_requests
    );
    assert_eq!(sent_key_epochs.len(), 2);
    assert!(
        reorder.recovered.is_some(),
        "recovered duration must be recorded after key_decoded"
    );
    assert!(
        delivered_after_recovery >= 10,
        "expected resumed P-frame delivery after recovery, got {delivered_after_recovery}"
    );
    assert!(reorder.next().is_some(), "must remain in Phase::Playing");
}

fn measure_link_delivery(
    link: &mut Link<usize>,
    base_t: Duration,
    epoch: u32,
    offered_bps: u64,
    span: Duration,
    control_ok: bool,
) -> DeliverySnapshot {
    let pkt_len = 1200usize;
    let total_offered = ((offered_bps as u128 * span.as_nanos()) / 8_000_000_000) as usize;
    let pkt_count = (total_offered / pkt_len).max(1);
    let gap = span.div_f64(pkt_count as f64);

    let before_out = link.counters.out_bytes;
    let mut offered_bytes = 0u64;
    let mut next_send = base_t;
    let end_t = base_t + span;
    let drain_t = end_t + Duration::from_millis(120);

    let mut t = base_t;
    let mut sent = 0usize;
    while t <= drain_t {
        while sent < pkt_count && t >= next_send && next_send < end_t {
            link.push(next_send, sent, pkt_len);
            offered_bytes += pkt_len as u64;
            sent += 1;
            next_send += gap;
        }
        let _ = link.pop_ready(t);
        t += Duration::from_millis(1);
    }

    let rx_bytes = link.counters.out_bytes - before_out;
    let offered_frames = (span.as_millis() / 33).max(1) as u64;
    let valid_frames = if offered_bytes == 0 {
        0
    } else {
        (offered_frames * rx_bytes / offered_bytes).min(offered_frames)
    };

    DeliverySnapshot {
        path_epoch: epoch,
        offered_bytes,
        rx_bytes,
        valid_frames,
        offered_frames,
        span,
        control_ok,
    }
}

fn throttled_cfg() -> LinkConfig {
    LinkConfig {
        schedule: vec![(800_000.0, Duration::from_secs(1))],
        queue: Duration::from_millis(10),
        policer_burst: Some(16 * 1024),
        delay: Duration::from_micros(7_500),
        loss: 0.0,
        loss_burst: 1,
        hiccup_every: None,
        hiccup: Duration::ZERO,
        hiccup_factor: 1.0,
        catchup_factor: 1.0,
    }
}

fn healthy_cfg() -> LinkConfig {
    LinkConfig {
        schedule: vec![(6_000_000.0, Duration::from_secs(1))],
        queue: Duration::from_millis(150),
        policer_burst: None,
        delay: Duration::from_micros(22_500),
        loss: 0.0,
        loss_burst: 1,
        hiccup_every: None,
        hiccup: Duration::ZERO,
        hiccup_factor: 1.0,
        catchup_factor: 1.0,
    }
}

fn run_symmetric_orientation(throttled_id: u32, healthy_id: u32) -> (RefereeDecision, u32) {
    let t0 = Instant::now();
    let mut referee = PathReferee::new(throttled_id);
    assert_eq!(referee.active_epoch(), 0);
    let mut throttled_link = Link::<usize>::new(throttled_cfg(), 404);
    let mut healthy_link = Link::<usize>::new(healthy_cfg(), 505);

    let candidates = [
        PathCandidate {
            id: throttled_id,
            tier: PathTier::Direct,
            alive: true,
            verified: true,
            rtt: Duration::from_millis(15),
            route_group: Default::default(),
        },
        PathCandidate {
            id: healthy_id,
            tier: PathTier::Direct,
            alive: true,
            verified: true,
            rtt: Duration::from_millis(45),
            route_group: Default::default(),
        },
    ];
    let demand = ActiveDemand {
        demanded_bps: 3_000_000,
        active: true,
    };

    // Measure throttled active path under 3 Mbps demand.
    referee.update_demand(demand);
    let active_snap = measure_link_delivery(
        &mut throttled_link,
        Duration::ZERO,
        referee.active_epoch(),
        demand.demanded_bps,
        Duration::from_secs(1),
        true,
    );
    assert_eq!(referee.on_delivery(t0, active_snap), RefereeDecision::Keep);

    let trial_epoch = match referee.tick(t0, &candidates, demand) {
        RefereeDecision::StartTrial {
            epoch, path_id, ..
        } => {
            assert_eq!(path_id, healthy_id);
            epoch
        }
        other => panic!("expected StartTrial for healthy path {healthy_id}, got {other:?}"),
    };

    assert_eq!(
        referee.on_nomination_ack(t0, trial_epoch, true),
        RefereeDecision::Keep
    );

    // Feed real delivery snapshots from the healthy link during the trial window.
    let mut sim_offset = Duration::ZERO;
    let mut commit = None;
    for step in 0..4 {
        let now = t0 + Duration::from_millis(500 * (step + 1));
        let snap = measure_link_delivery(
            &mut healthy_link,
            sim_offset,
            trial_epoch,
            demand.demanded_bps,
            Duration::from_millis(500),
            true,
        );
        sim_offset += Duration::from_secs(1);
        let d1 = referee.on_delivery(now, snap);
        let d2 = referee.tick(now, &candidates, demand);
        for d in [d1, d2] {
            if !matches!(d, RefereeDecision::Keep) {
                commit = Some(d);
            }
        }
        if commit.is_some() {
            break;
        }
    }

    let decision = commit.expect("expected CommitTrial to healthy path");
    assert_eq!(referee.active_path(), healthy_id);

    // Confirm no oscillation back to the lower-RTT throttled path over 30 s.
    for s in 1..=30 {
        let now = t0 + Duration::from_secs(10 + s);
        let snap = measure_link_delivery(
            &mut healthy_link,
            sim_offset,
            trial_epoch,
            demand.demanded_bps,
            Duration::from_millis(500),
            true,
        );
        sim_offset += Duration::from_secs(1);
        assert_eq!(referee.on_delivery(now, snap), RefereeDecision::Keep);
        assert_eq!(referee.tick(now, &candidates, demand), RefereeDecision::Keep);
    }

    (decision, referee.active_path())
}

#[test]
fn invariant_3_load_evidence_symmetric_path_switching() {
    // (a) Under zero demand, lower RTT never starts a trial.
    let t0 = Instant::now();
    let mut idle_ref = PathReferee::new(1);
    let cands = [
        PathCandidate {
            id: 1,
            tier: PathTier::Direct,
            alive: true,
            verified: true,
            rtt: Duration::from_millis(45),
            route_group: Default::default(),
        },
        PathCandidate {
            id: 2,
            tier: PathTier::Direct,
            alive: true,
            verified: true,
            rtt: Duration::from_millis(15),
            route_group: Default::default(),
        },
    ];
    let idle = ActiveDemand {
        demanded_bps: 3_000_000,
        active: false,
    };
    for s in 0..=60 {
        assert_eq!(
            idle_ref.tick(t0 + Duration::from_secs(s), &cands, idle),
            RefereeDecision::Keep
        );
    }
    assert_eq!(idle_ref.active_path(), 1);

    // (b) & (c) Under active demand (3 Mbps), switch to healthy path and stay there,
    // symmetrically regardless of path ID assignment.
    let (d_ab, active_ab) = run_symmetric_orientation(1, 2);
    let (d_ba, active_ba) = run_symmetric_orientation(2, 1);

    match (d_ab, d_ba) {
        (
            RefereeDecision::CommitTrial {
                epoch: e1,
                path_id: p1,
                reason: r1,
            },
            RefereeDecision::CommitTrial {
                epoch: e2,
                path_id: p2,
                reason: r2,
            },
        ) => {
            assert_eq!(e1, 1);
            assert_eq!(e1, e2);
            assert_eq!(p1, 2);
            assert_eq!(p2, 1);
            assert_eq!(r1, r2);
        }
        other => panic!("expected symmetric CommitTrial decisions, got {other:?}"),
    }
    assert_eq!(active_ab, 2);
    assert_eq!(active_ba, 1);
}