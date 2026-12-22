//! Host side of the video stream: accounts wire bytes in a single `ByteLedger`,
//! delivers recovery keyframes on `STREAM_KEYFRAME`, and hands datagram shards
//! directly to native QUIC BBRv3 pacing.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use bytes::Bytes;
use iroh::endpoint::Connection;
use rc_stream::{
    fec::{FrameEncoder, ShardLayout},
    ledger::{ByteLedger, DeliverySample, PathSignal, RtxOnce, VideoGrant},
    wire::{self, Ack, Report, Resend, ShardHeader, T_ACK, T_REPORT, T_RESEND},
};
use tokio::task::AbortHandle;

use crate::{
    net::{self, SEND_BUFFER},
    proto::{HostStats, KeyframeStreamHeader, STREAM_KEYFRAME},
    stats::percentile,
};

pub const REPORT_EVERY: Duration = Duration::from_millis(100);
const PLAYOUT_BUDGET: Duration = Duration::from_millis(80);
const FRAME_DEADLINE: Duration = Duration::from_millis(250);
const FRAME_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_DATAGRAM: usize = 1400;
const MIN_PAYLOAD_BYTES: usize = 512;
const MIN_ENCODER_BPS: u64 = 250_000;
const STARTUP_GRACE: Duration = Duration::from_secs(1);
const PRESSURE_HOLD: Duration = Duration::from_millis(500);
const CONTROL_QUEUE_QUIET: Duration = Duration::from_millis(10);
const RESEND_KEEP: Duration = Duration::from_secs(2);
const RESEND_KEEP_BYTES: usize = 16 << 20;

/// Odd generations block output. Work begun before a privacy switch never becomes valid again.
#[derive(Default)]
pub struct OutputFence {
    generation: AtomicU64,
    pending: AtomicU64,
    closed: AtomicBool,
}

/// While queued, privacy enable owns an independent hold. Resuming an older
/// topology operation changes the generation, never the queued hold count.
pub(crate) struct PrivacyHold(Arc<OutputFence>);

impl Drop for PrivacyHold {
    fn drop(&mut self) { self.0.pending.fetch_sub(1, Ordering::Release); }
}

impl OutputFence {
    pub(crate) fn hold(self: &Arc<Self>) -> PrivacyHold {
        self.pending.fetch_add(1, Ordering::AcqRel);
        PrivacyHold(self.clone())
    }
    pub fn generation(&self) -> u64 { self.generation.load(Ordering::Acquire) }
    pub(crate) fn close(&self) { self.closed.store(true, Ordering::Release); }
    pub fn permits(&self, generation: u64) -> bool {
        generation & 1 == 0 && self.pending.load(Ordering::Acquire) == 0
            && !self.closed.load(Ordering::Acquire) && self.generation() == generation
    }
    pub fn block(&self) -> bool { self.generation.fetch_or(1, Ordering::AcqRel) & 1 == 0 }
    pub fn block_generation(&self, generation: u64) -> Option<u64> {
        let blocked = generation.wrapping_add(1);
        (generation & 1 == 0 && self.generation.compare_exchange(
            generation, blocked, Ordering::AcqRel, Ordering::Acquire,
        ).is_ok()).then_some(blocked)
    }
    pub fn resume(&self) { self.generation.fetch_add(1, Ordering::Release); }
    pub fn resume_verified(&self, blocked: u64, verified: bool) -> bool {
        verified && blocked & 1 != 0 && self.generation.compare_exchange(
            blocked, blocked.wrapping_add(1), Ordering::Release, Ordering::Relaxed,
        ).is_ok()
    }
}

/// Codec changes are ordered within one authenticated stream. Zero is the
/// initial Hello; never exceed capabilities negotiated there.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CodecPreference {
    pub epoch: u32,
    hevc: bool,
    yuv444: bool,
}

impl CodecPreference {
    pub fn update(&mut self, hevc: bool, yuv444: bool, epoch: u32) -> bool {
        if epoch <= self.epoch { return false; }
        *self = Self { epoch, hevc, yuv444: hevc && yuv444 };
        true
    }

    pub fn allowed(self, hevc: bool, yuv444: bool) -> (bool, bool) {
        let h = hevc && (self.epoch == 0 || self.hevc);
        (h, h && yuv444 && (self.epoch == 0 || self.yuv444))
    }
}

pub enum Plan {
    Skip,
    /// Encode it. `chosen` is the target bitrate.
    Encode { chosen: u32 },
}

#[derive(Default)]
struct Second {
    sent: u64,
    skipped: u64,
    bytes: u64,
    frame_rtt: Vec<f64>,
    host_us: Vec<f64>,
    encode_us: Vec<f64>,
    size_ratio: Vec<f64>,
    queued_max: usize,
    big: Vec<(usize, usize, bool)>,
    resend_requests: u64,
    resent_shards: u64,
}

/// Contiguous FEC shard slab shared with the resend cache.
#[derive(Clone)]
struct PacketSlab {
    slab: Bytes,
    pkt_len: usize,
    count: usize,
}

impl PacketSlab {
    fn new(slab: Bytes, pkt_len: usize) -> Self {
        let count = if pkt_len == 0 { 0 } else { slab.len() / pkt_len };
        Self { slab, pkt_len, count }
    }

    fn len(&self) -> usize { self.count }
    fn byte_len(&self) -> usize { self.slab.len() }

    fn slice_at(&self, i: usize) -> Option<&[u8]> {
        if i >= self.count { return None; }
        let start = i * self.pkt_len;
        Some(&self.slab[start..start + self.pkt_len])
    }

    fn packet(&self, i: usize) -> Option<Bytes> {
        if i >= self.count { return None; }
        let start = i * self.pkt_len;
        Some(self.slab.slice(start..start + self.pkt_len))
    }
}

struct SentEntry {
    frame: u32,
    path_epoch: u64,
    sent_at: Instant,
    deadline: Instant,
    rtx: RtxOnce,
    packets: PacketSlab,
}

/// Recent frames cached for bounded single-round selective retransmission.
#[derive(Default)]
struct Sent {
    generation: u64,
    frames: VecDeque<SentEntry>,
    bytes: usize,
}

impl Sent {
    fn add(&mut self, generation: u64, frame: u32, path_epoch: u64, now: Instant, deadline: Instant, packets: PacketSlab) {
        if self.generation != generation { *self = Self { generation, ..Self::default() }; }
        self.bytes += packets.byte_len();
        self.frames.push_back(SentEntry {
            frame, path_epoch, sent_at: now, deadline, rtx: RtxOnce::default(), packets,
        });
        while let Some(front) = self.frames.front()
            && (now.duration_since(front.sent_at) > RESEND_KEEP || self.bytes > RESEND_KEEP_BYTES)
        {
            self.bytes -= front.packets.byte_len();
            self.frames.pop_front();
        }
    }

    fn entry_mut(&mut self, frame: u32, path_epoch: u64) -> Option<&mut SentEntry> {
        self.frames.iter_mut().rev().find(|e| e.frame == frame && e.path_epoch == path_epoch)
    }
}

impl SentEntry {
    fn wanted(&self, r: &Resend) -> Vec<Bytes> {
        let pick = |p: &[u8]| Bytes::from(wire::resent_shard(p));
        if r.shards.is_empty() {
            let data = self.packets.slice_at(0).and_then(ShardHeader::parse).map_or(0, |(h, _)| h.data as usize);
            (0..data.min(self.packets.len())).filter_map(|i| self.packets.slice_at(i)).map(pick).collect()
        } else {
            r.shards.iter().filter_map(|&i| self.packets.slice_at(i as usize)).map(pick).collect()
        }
    }
}

struct State {
    ledger: ByteLedger,
    max_bps: u64,
    last_bw_bps: u64,
    path_epoch: u64,
    pending_grant: Option<VideoGrant>,
    in_flight: HashMap<u32, (Instant, u64)>,
    frame: u32,
    sent_shard_bytes: u64,
    offered_frames: u64,
    sec: Second,
    /// Layer 2 recovery state: latest requested epoch, highest acked epoch, in-flight recovery
    /// IDR awaiting `KeyReady`, and abort handle for cancelling a stale `STREAM_KEYFRAME` send.
    recovery_epoch: u32,
    recovery_acked_epoch: u32,
    recovery_sent: Option<(u32, u32)>,
    recovery_abort: Option<AbortHandle>,
    red_ctrl: crate::audio::red::RedLevelCtrl,
    started_at: Instant,
    last_tx_at: Option<Instant>,
    tick_queued_max: usize,
    tick_tx_bytes: u64,
    last_bw_tick: Instant,
    pressure_until: Option<Instant>,
    overshoot: f64,
}

impl State {
    fn effective_bps(&self, _now: Instant) -> u64 {
        // Reserve 20% wire headroom for QUIC/UDP/shard headers, audio, and encoder VBR overshoot,
        // and back off encoder target proportionally when P-frames persistently overshoot budget.
        let target = ((self.last_bw_bps.saturating_mul(4) / 5) as f64 / self.overshoot) as u64;
        target.clamp(MIN_ENCODER_BPS.min(self.max_bps), self.max_bps)
    }

    fn on_native_bw(&mut self, native_bps: u64, queued_peak: usize, tx_bps: u64, now: Instant) {
        let floor = MIN_ENCODER_BPS.min(self.max_bps);
        let wire_cap = self.max_bps.saturating_mul(5) / 4;
        let undersupplied_bps = match self.ledger.signal(now) {
            PathSignal::Undersupplied { media_bps } => Some(media_bps),
            _ => None,
        };
        let capped = undersupplied_bps
            .map_or(native_bps, |u| native_bps.min(u))
            .clamp(floor, wire_cap);
        let in_startup = now.saturating_duration_since(self.started_at) < STARTUP_GRACE
            || (self.recovery_epoch > 0 && self.recovery_acked_epoch == 0);
        // Normal QUIC pacing briefly queues a single frame (~10-25 KB) even on an uncongested link;
        // only treat real queue buildup (>= 40 ms at current rate, floor 32 KB) as congestion pressure.
        let queue_pressure_bytes = (self.last_bw_bps / 200).max(32_768) as usize;
        if (queued_peak >= queue_pressure_bytes && !in_startup) || undersupplied_bps.is_some() {
            self.pressure_until = Some(now + PRESSURE_HOLD);
        }
        let under_pressure = self.pressure_until.is_some_and(|u| now <= u);
        if capped <= self.last_bw_bps {
            if !under_pressure {
                // App-limited BBRv3 stays at or below last_bw_bps when encoder outputs less than ceiling;
                // relax ceiling smoothly upward whenever the stream is active with an empty send queue.
                if self.last_bw_bps < wire_cap && queued_peak == 0 && tx_bps > 0 {
                    let next = (self.last_bw_bps + (self.last_bw_bps / 25).max(80_000)).min(wire_cap);
                    self.last_bw_bps = next;
                    let epoch = self.path_epoch;
                    self.ledger.set_path(epoch, next, now);
                }
                return;
            }
            if capped < self.last_bw_bps {
                // Damp downward drops to at most -25% per 100 ms tick so a single transient hiccup
                // cannot snap the encoder down to a stale app-limited BBR floor.
                let next = (self.last_bw_bps * 3 / 4).max(capped);
                self.last_bw_bps = next;
                let epoch = self.path_epoch;
                self.ledger.set_path(epoch, next, now);
            }
            return;
        }
        self.last_bw_bps = capped;
        let epoch = self.path_epoch;
        self.ledger.set_path(epoch, capped, now);
    }

    fn grant_window(&self, now: Instant, interval: Duration) -> Duration {
        self.last_tx_at
            .map_or(interval, |t| now.saturating_duration_since(t).clamp(interval, PLAYOUT_BUDGET.max(interval)))
    }
}

pub struct VideoTx {
    output: Arc<OutputFence>,
    conn: Connection,
    rt: tokio::runtime::Handle,
    st: Arc<Mutex<State>>,
    encoder: Mutex<FrameEncoder>,
    sent: Mutex<Sent>,
    wire_sent: AtomicU64,
    key_end: AtomicU64,
    fps: Arc<AtomicU32>,
    want_key: Arc<AtomicBool>,
    pub paused: AtomicBool,
    audio_red_level: Arc<AtomicU8>,
    /// Value-preserving signal flipped to `true` as soon as the first frame is
    /// accepted (`send_replace` retains the value even before any subscriber
    /// attaches).
    first_frame_tx: tokio::sync::watch::Sender<bool>,
}

pub(crate) enum SubmitOutcome {
    Accepted(u32),
    Rejected,
}

impl VideoTx {
    pub fn start(conn: Connection, fps: u32, max_bps: f64, want_key: Arc<AtomicBool>, output: Arc<OutputFence>) -> Arc<Self> {
        let fps = Arc::new(AtomicU32::new(fps.max(1)));
        let audio_red_level = Arc::new(AtomicU8::new(0));
        let (first_frame_tx, _) = tokio::sync::watch::channel(false);
        let now = Instant::now();
        let max_u64 = (max_bps.max(MIN_ENCODER_BPS as f64)) as u64;
        let init_bps = max_u64.saturating_mul(5) / 4;
        let tx = Arc::new(VideoTx {
            output,
            conn,
            rt: tokio::runtime::Handle::current(),
            st: Arc::new(Mutex::new(State {
                ledger: ByteLedger::new(0, init_bps, now, PLAYOUT_BUDGET),
                max_bps: max_u64,
                last_bw_bps: init_bps,
                path_epoch: 0,
                pending_grant: None,
                in_flight: HashMap::new(),
                frame: 0,
                sent_shard_bytes: 0,
                offered_frames: 0,
                sec: Second::default(),
                recovery_epoch: 0,
                recovery_acked_epoch: 0,
                recovery_sent: None,
                recovery_abort: None,
                red_ctrl: crate::audio::red::RedLevelCtrl::new(),
                started_at: now,
                last_tx_at: None,
                tick_queued_max: 0,
                tick_tx_bytes: 0,
                last_bw_tick: now,
                pressure_until: None,
                overshoot: 1.0,
            })),
            encoder: Mutex::new(FrameEncoder::new()),
            sent: Mutex::new(Sent::default()),
            wire_sent: AtomicU64::new(0),
            key_end: AtomicU64::new(0),
            fps,
            want_key,
            paused: AtomicBool::new(false),
            audio_red_level,
            first_frame_tx,
        });
        tokio::spawn(tx.clone().read_feedback());
        tokio::spawn(tx.clone().control());
        tx
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn configure(&self, fps: u32, max_bps: f64) {
        self.fps.store(fps.max(1), Ordering::Relaxed);
        let max_u64 = (max_bps.max(MIN_ENCODER_BPS as f64)) as u64;
        let mut s = self.st.lock().unwrap();
        s.max_bps = max_u64;
        let wire_cap = max_u64.saturating_mul(5) / 4;
        if s.frame == 0 || s.last_bw_bps > wire_cap {
            s.last_bw_bps = wire_cap;
            let epoch = s.path_epoch;
            s.ledger.set_path(epoch, wire_cap, Instant::now());
        }
    }

    /// Viewer requested one reliable recovery keyframe for `epoch` (`0` = plain rekey without epoch advance).
    pub fn on_need_key(&self, epoch: u32) {
        if epoch == 0 {
            self.want_key.store(true, Ordering::Release);
            return;
        }
        let mut s = self.st.lock().unwrap();
        if epoch < s.recovery_epoch {
            return;
        }
        if epoch > s.recovery_epoch {
            s.recovery_epoch = epoch;
            s.recovery_sent = None;
            if let Some(abort) = s.recovery_abort.take() {
                abort.abort();
            }
            self.want_key.store(true, Ordering::Release);
        } else if s.recovery_epoch > s.recovery_acked_epoch && s.recovery_sent.is_none() {
            self.want_key.store(true, Ordering::Release);
        }
    }

    /// Viewer decoded the recovery keyframe; dependent P-frames may resume.
    pub fn on_key_ready(&self, epoch: u32, frame: u32) {
        let mut s = self.st.lock().unwrap();
        #[cfg(windows)]
        if !matches_recovery(s.recovery_epoch, s.recovery_sent, epoch, frame) { return; }
        s.recovery_acked_epoch = s.recovery_acked_epoch.max(epoch);
        if s.recovery_sent.is_some_and(|(e, f)| e == epoch && f == frame) || s.recovery_acked_epoch >= s.recovery_epoch {
            s.recovery_sent = None;
            s.recovery_abort = None;
        }
    }

    /// Viewer nominated a new path epoch: reset Layer 3 observation window and old-epoch debt.
    pub fn set_path_epoch(&self, epoch: u64) {
        let now = Instant::now();
        let mut s = self.st.lock().unwrap();
        if s.path_epoch == epoch {
            return;
        }
        let bps = s.last_bw_bps.min(s.max_bps.saturating_mul(5) / 4);
        s.path_epoch = epoch;
        s.pending_grant = None;
        s.sent_shard_bytes = 0;
        s.offered_frames = 0;
        s.tick_queued_max = 0;
        s.tick_tx_bytes = 0;
        s.last_bw_tick = now;
        s.pressure_until = None;
        s.overshoot = 1.0;
        s.ledger.set_path(epoch, bps, now);
        let now_ms = now.saturating_duration_since(s.started_at).as_millis() as u64;
        s.red_ctrl.on_path_change(now_ms);
    }

    fn queued_bytes(&self) -> usize {
        transport_queued(self.conn.datagram_send_buffer_space())
    }

    /// True while a recovery keyframe is awaiting `KeyReady` or the latest datagram keyframe is still queued.
    pub fn key_frame_queued(&self) -> bool {
        {
            let s = self.st.lock().unwrap();
            if s.recovery_sent.is_some() {
                return true;
            }
            if s.recovery_epoch > s.recovery_acked_epoch && s.recovery_sent.is_none() {
                return false;
            }
        }
        let end = self.key_end.load(Ordering::Relaxed);
        if end == 0 {
            return false;
        }
        let queued = self.queued_bytes();
        let total = self.wire_sent.load(Ordering::Relaxed);
        total.saturating_sub(queued as u64) < end
    }

    pub fn bitrate(&self) -> f64 {
        self.st.lock().unwrap().effective_bps(Instant::now()) as f64
    }

    pub fn plan(&self) -> Plan {
        let now = Instant::now();
        let fps = self.fps.load(Ordering::Relaxed).max(1);
        let queued = self.queued_bytes();
        let mut s = self.st.lock().unwrap();
        s.sec.queued_max = s.sec.queued_max.max(queued);
        s.tick_queued_max = s.tick_queued_max.max(queued);

        // Layer 2: hold dependent P-frames until the viewer confirms KeyReady.
        if s.recovery_sent.is_some() {
            return Plan::Skip;
        }
        let chosen = s.effective_bps(now).min(u32::MAX as u64) as u32;
        // One recovery IDR is needed on STREAM_KEYFRAME for the active recovery epoch.
        if s.recovery_epoch > s.recovery_acked_epoch && self.want_key.load(Ordering::Relaxed) {
            return Plan::Encode { chosen };
        }

        let interval = Duration::from_secs_f64(1.0 / fps as f64);
        let window = s.grant_window(now, interval);
        if let Some(grant) = s.ledger.frame_grant(now, window, 0, 0, MIN_PAYLOAD_BYTES) {
            // Gate frames against real QUIC datagram backlog BEFORE encoding:
            // skipping before encode preserves the encoder reference chain with zero keyframes,
            // and capping datagram keyframes keeps the shared QUIC send buffer from starving control Msg::Pong.
            if queued > 0 {
                if self.want_key.load(Ordering::Relaxed) {
                    if queued >= SEND_BUFFER / 4 {
                        s.sec.skipped += 1;
                        return Plan::Skip;
                    }
                } else {
                    let max = self.conn.max_datagram_size().unwrap_or(1200).min(MAX_DATAGRAM);
                    let admitter = s.ledger.admitter(now, max);
                    let frame_budget = (u64::from(chosen) / (8 * u64::from(fps))) as usize;
                    let expected = frame_budget.min(grant.payload_bytes).max(MIN_PAYLOAD_BYTES);
                    if !admitter.admits(queued, expected, now, now + FRAME_DEADLINE) {
                        s.sec.skipped += 1;
                        return Plan::Skip;
                    }
                }
            }
            s.pending_grant = Some(grant);
            return Plan::Encode { chosen };
        }
        s.sec.skipped += 1;
        Plan::Skip
    }

    pub fn submit(
        &self,
        generation: u64,
        header: crate::proto::FrameHeader,
        body: &[u8],
        budget: usize,
        host_us: u32,
        encode_us: u32,
    ) -> SubmitOutcome {
        if !self.output.permits(generation) || self.paused.load(Ordering::Relaxed) {
            // Encoder DPB already advanced past this frame; force next frame to be an IDR.
            self.key_end.store(0, Ordering::Relaxed);
            self.want_key.store(true, Ordering::Release);
            return SubmitOutcome::Rejected;
        }
        let now = Instant::now();
        let max = self.conn.max_datagram_size().unwrap_or(1200).min(MAX_DATAGRAM);
        let is_key = header.key;
        let hdr = header.to_bytes();
        let payload_len = hdr.len() + body.len();

        // Check if this keyframe answers a Layer 2 NeedKey epoch via STREAM_KEYFRAME.
        let recovery_target = {
            let mut s = self.st.lock().unwrap();
            if is_key && s.recovery_epoch > s.recovery_acked_epoch && s.recovery_sent.is_none() {
                let f = s.frame;
                s.frame = s.frame.wrapping_add(1);
                let epoch = s.recovery_epoch;
                let path_epoch = s.path_epoch;
                s.recovery_sent = Some((epoch, f));
                s.last_tx_at = Some(now);
                let wire_bytes = 1 + KeyframeStreamHeader::SIZE + payload_len;
                s.ledger.charge_sent(path_epoch, now, wire_bytes);
                s.sec.sent += 1;
                s.sec.bytes += payload_len as u64;
                s.sec.host_us.push(host_us as f64);
                s.sec.encode_us.push(encode_us as f64);
                s.sec.size_ratio.push(payload_len as f64 / budget.max(1) as f64);
                Some((epoch, f))
            } else if !is_key && s.recovery_epoch > s.recovery_acked_epoch && s.recovery_sent.is_none() {
                self.want_key.store(true, Ordering::Release);
                return SubmitOutcome::Rejected;
            } else {
                None
            }
        };

        if let Some((epoch, f)) = recovery_target {
            let codec = if !header.hevc { 0 } else if header.yuv444 { 2 } else { 1 };
            let kf_hdr = KeyframeStreamHeader { epoch, codec, frame: f, len: payload_len as u32 };
            let mut payload = Vec::with_capacity(1 + KeyframeStreamHeader::SIZE + payload_len);
            payload.push(STREAM_KEYFRAME);
            payload.extend_from_slice(&kf_hdr.to_bytes());
            payload.extend_from_slice(&hdr);
            payload.extend_from_slice(body);
            let conn = self.conn.clone();
            let output = self.output.clone();
            let st = self.st.clone();
            let want_key = self.want_key.clone();
            let handle = self.rt.spawn(async move {
                let mut ok = false;
                if output.permits(generation)
                    && let Ok(mut send) = conn.open_uni().await
                {
                    let _ = send.set_priority(50);
                    if output.permits(generation)
                        && send.write_all(&payload).await.is_ok()
                        && send.finish().is_ok()
                        && matches!(send.stopped().await, Ok(None))
                    {
                        ok = true;
                    }
                }
                if !ok {
                    let mut s = st.lock().unwrap();
                    if s.recovery_sent == Some((epoch, f)) {
                        s.recovery_sent = None;
                        s.recovery_abort = None;
                        want_key.store(true, Ordering::Release);
                    }
                }
            }).abort_handle();
            let mut s = self.st.lock().unwrap();
            if s.recovery_sent == Some((epoch, f)) {
                if let Some(old) = s.recovery_abort.replace(handle) {
                    old.abort();
                }
            } else {
                handle.abort();
            }
            if !*self.first_frame_tx.borrow() {
                let _ = self.first_frame_tx.send_replace(true);
            }
            return SubmitOutcome::Accepted(f);
        }

        // Ordinary datagram frame accounted through ByteLedger (backlog admission ran pre-encode in plan()).
        let data_layout = ShardLayout::new(payload_len, max);
        let rtt_ms = net::selected_path_kind_rtt(&self.conn).1;
        let rtx_window = FRAME_DEADLINE
            .max(Duration::from_secs_f64(rtt_ms.max(0.0) * 3.0 / 1000.0 + 0.08))
            .min(Duration::from_secs(3));
        let deadline = now + rtx_window;
        let (f, path_epoch, mut committed) = {
            let mut s = self.st.lock().unwrap();
            let grant = match s.pending_grant.take() {
                Some(g) => g,
                None => {
                    let fps = self.fps.load(Ordering::Relaxed).max(1);
                    let interval = Duration::from_secs_f64(1.0 / fps as f64);
                    match s.ledger.frame_grant(now, interval, 0, 0, 1) {
                        Some(g) => g,
                        None => {
                            self.key_end.store(0, Ordering::Relaxed);
                            self.want_key.store(true, Ordering::Release);
                            return SubmitOutcome::Rejected;
                        }
                    }
                }
            };
            let Some(committed) = s.ledger.commit_frame(now, grant, data_layout, payload_len) else {
                self.key_end.store(0, Ordering::Relaxed);
                self.want_key.store(true, Ordering::Release);
                return SubmitOutcome::Rejected;
            };
            let f = s.frame;
            s.frame = s.frame.wrapping_add(1);
            let path_epoch = s.path_epoch;
            s.last_tx_at = Some(now);
            (f, path_epoch, committed)
        };

        let layout = committed.layout();
        let encoded = self.encoder.lock().unwrap().encode_frame_parts_with_layout(
            f, path_epoch as u32, &hdr, body, layout,
        );
        let pkt_len = encoded.pkt_len;
        let packets = PacketSlab::new(Bytes::from(encoded.slab), pkt_len);

        let mut sent_shards = 0usize;
        let mut sent_bytes = 0usize;
        for i in 0..packets.len() {
            if !self.output.permits(generation) { break; }
            let Some(p) = packets.packet(i) else { break };
            let len = p.len();
            if self.conn.send_datagram(p).is_err() { break; }
            sent_shards += 1;
            sent_bytes += len;
        }

        {
            let mut s = self.st.lock().unwrap();
            if sent_shards > 0 {
                s.ledger.shards_sent(now, &mut committed, sent_shards);
            }
            s.ledger.discard_unsent(committed);
            if sent_shards == 0 {
                s.sec.skipped += 1;
                self.key_end.store(0, Ordering::Relaxed);
                self.want_key.store(true, Ordering::Release);
                return SubmitOutcome::Rejected;
            }
            s.sent_shard_bytes += sent_bytes as u64;
            s.tick_tx_bytes += sent_bytes as u64;
            s.offered_frames += 1;
            s.in_flight.insert(f, (now, payload_len as u64));
            s.sec.sent += 1;
            s.sec.bytes += payload_len as u64;
            s.sec.host_us.push(host_us as f64);
            s.sec.encode_us.push(encode_us as f64);
            let ratio = payload_len as f64 / budget.max(1) as f64;
            s.sec.size_ratio.push(ratio);
            if !is_key {
                let sample = ratio.clamp(0.5, 2.0);
                s.overshoot = (s.overshoot * 0.9 + sample * 0.1).clamp(1.0, 2.0);
            }
            if payload_len > 3 * budget {
                s.sec.big.push((payload_len, budget, is_key));
            }
        }

        let wire_total = self.wire_sent.fetch_add(sent_bytes as u64, Ordering::Relaxed) + sent_bytes as u64;
        if is_key {
            self.key_end.store(wire_total, Ordering::Relaxed);
        }
        self.sent.lock().unwrap().add(generation, f, path_epoch, now, deadline, packets);
        if !*self.first_frame_tx.borrow() {
            let _ = self.first_frame_tx.send_replace(true);
        }
        SubmitOutcome::Accepted(f)
    }

    /// Subscribes to the single value-preserving first-frame-accepted signal.
    pub fn subscribe_first_frame(&self) -> tokio::sync::watch::Receiver<bool> {
        self.first_frame_tx.subscribe()
    }

    pub fn take_stats(&self) -> HostStats {
        let now = Instant::now();
        let (sec, rate) = {
            let mut s = self.st.lock().unwrap();
            (std::mem::take(&mut s.sec), s.effective_bps(now) as f64)
        };
        let (cwnd, bw, lost, events) = net::path_congestion(&self.conn).unwrap_or_default();
        let big: Vec<String> = sec
            .big
            .iter()
            .map(|(b, budget, key)| format!("{}{}/{} KB", if *key { "key " } else { "" }, b / 1000, budget / 1000))
            .collect();
        crate::log!(
            "tx {} sent {} skipped, rate {:.1} Mbps, queue max {} KB, window {} KB, BBR estimate {:.1} Mbps, lost pkts {lost}, cc events {events}{}{}",
            sec.sent,
            sec.skipped,
            rate / 1e6,
            sec.queued_max / 1000,
            cwnd / 1000,
            bw.unwrap_or(0) as f64 / 1e6,
            if sec.resend_requests == 0 {
                String::new()
            } else {
                format!(", {} shards sent again for {} requests", sec.resent_shards, sec.resend_requests)
            },
            if big.is_empty() { String::new() } else { format!(", big frames: {}", big.join(", ")) },
        );
        let (path, rtt) = net::selected_path_kind_rtt(&self.conn);
        let due = (sec.sent + sec.skipped).max(1);
        HostStats {
            fps: sec.sent as u16,
            kbps: (sec.bytes * 8 / 1000) as u32,
            skipped_pm: (sec.skipped * 1000 / due) as u16,
            frame_rtt_p50_us: (percentile(&sec.frame_rtt, 50.0) * 1000.0) as u32,
            frame_rtt_p95_us: (percentile(&sec.frame_rtt, 95.0) * 1000.0) as u32,
            host_p50_us: percentile(&sec.host_us, 50.0) as u32,
            host_p95_us: percentile(&sec.host_us, 95.0) as u32,
            encode_p50_us: percentile(&sec.encode_us, 50.0) as u32,
            encode_p95_us: percentile(&sec.encode_us, 95.0) as u32,
            path: path.code(),
            path_rtt_us: (rtt * 1000.0) as u32,
            rate_kbps: (rate / 1000.0) as u32,
            size_p50_pct: pct(percentile(&sec.size_ratio, 50.0)),
            size_max_pct: pct(sec.size_ratio.iter().copied().fold(0.0, f64::max)),
        }
    }

    pub fn audio_red_level(&self) -> Arc<AtomicU8> {
        self.audio_red_level.clone()
    }

    async fn read_feedback(self: Arc<Self>) {
        while let Ok(d) = self.conn.read_datagram().await {
            match d.first() {
                Some(&T_ACK) => {
                    let Some(ack) = Ack::parse(&d) else { continue };
                    let mut s = self.st.lock().unwrap();
                    if let Some((sent_at, _)) = s.in_flight.remove(&ack.frame) && !ack.resent {
                        s.sec.frame_rtt.push(sent_at.elapsed().as_secs_f64() * 1000.0);
                    }
                    let mut mask = ack.prev_mask;
                    while mask != 0 {
                        let bit = mask.trailing_zeros();
                        mask &= mask - 1;
                        s.in_flight.remove(&ack.frame.wrapping_sub(bit + 1));
                    }
                }
                Some(&T_REPORT) => {
                    let Some(r) = Report::parse(&d) else { continue };
                    let now = Instant::now();
                    let mut s = self.st.lock().unwrap();
                    let sample = DeliverySample {
                        at: now,
                        report: r,
                        sent_shard_bytes: s.sent_shard_bytes,
                        offered_frames: s.offered_frames,
                        repaired_on_time: r.repaired_on_time,
                    };
                    s.ledger.observe(sample);
                    let now_ms = now.saturating_duration_since(s.started_at).as_millis() as u64;
                    let lost = r.shards_expected.saturating_sub(r.shards_received);
                    s.red_ctrl.on_report(r.shards_expected, lost, r.max_run, now_ms);
                    self.audio_red_level.store(s.red_ctrl.level(), Ordering::Relaxed);
                }
                Some(&T_RESEND) => {
                    let Some(r) = Resend::parse(&d) else { continue };
                    let now = Instant::now();
                    let max = self.conn.max_datagram_size().unwrap_or(1200).min(MAX_DATAGRAM);
                    let rtt_ms = net::selected_path_kind_rtt(&self.conn).1;
                    let rtt = Duration::from_secs_f64(rtt_ms.max(1.0) / 1000.0);
                    let (path_epoch, admitter) = {
                        let s = self.st.lock().unwrap();
                        (s.path_epoch, s.ledger.admitter(now, max))
                    };
                    let queued = self.queued_bytes();
                    let (generation, again) = {
                        let mut sent = self.sent.lock().unwrap();
                        let generation = sent.generation;
                        if !self.output.permits(generation) { continue; }
                        let Some(entry) = sent.entry_mut(r.frame, path_epoch) else { continue };
                        let packets = entry.wanted(&r);
                        let selected_bytes: usize = packets.iter().map(Bytes::len).sum();
                        if !admitter.admit_rtx(&mut entry.rtx, queued, selected_bytes, now, entry.deadline, rtt) {
                            continue;
                        }
                        (generation, packets)
                    };
                    let mut resent_shards = 0u64;
                    let mut resent_bytes = 0usize;
                    for p in again {
                        if !self.output.permits(generation) { break; }
                        let len = p.len();
                        if self.conn.send_datagram(p).is_err() { break; }
                        resent_shards += 1;
                        resent_bytes += len;
                    }
                    if resent_bytes > 0 {
                        self.wire_sent.fetch_add(resent_bytes as u64, Ordering::Relaxed);
                        let mut s = self.st.lock().unwrap();
                        s.ledger.charge_sent(path_epoch, now, resent_bytes);
                        s.sent_shard_bytes += resent_bytes as u64;
                        s.tick_tx_bytes += resent_bytes as u64;
                        s.sec.resend_requests += 1;
                        s.sec.resent_shards += resent_shards;
                    }
                }
                _ => {}
            }
        }
    }

    async fn control(self: Arc<Self>) {
        let mut tick = tokio::time::interval(REPORT_EVERY);
        while self.conn.close_reason().is_none() {
            tick.tick().await;
            let (bw, _kind, rtt) = net::pacing_path(&self.conn);
            let timeout = Duration::from_secs_f64(rtt.max(0.0) * 2.0 / 1000.0).clamp(FRAME_TIMEOUT, MAX_FRAME_TIMEOUT);
            let now = Instant::now();
            let mut s = self.st.lock().unwrap();
            let before = s.in_flight.len();
            let rate = s.effective_bps(now).max(1) as f64;
            s.in_flight
                .retain(|_, (at, b)| now.duration_since(*at) < timeout + Duration::from_secs_f64(*b as f64 * 8.0 / rate));
            let now_ms = now.saturating_duration_since(s.started_at).as_millis() as u64;
            if s.in_flight.len() < before {
                s.red_ctrl.on_timeout(now_ms);
            }
            let dt = now.saturating_duration_since(s.last_bw_tick).as_secs_f64();
            s.last_bw_tick = now;
            let tick_bytes = std::mem::take(&mut s.tick_tx_bytes);
            let tx_bps = if dt > 0.0 { (tick_bytes as f64 * 8.0 / dt) as u64 } else { 0 };
            let quiet_for_ctrl_queue = s
                .last_tx_at
                .is_none_or(|t| now.saturating_duration_since(t) >= CONTROL_QUEUE_QUIET);
            let ctrl_queued = if quiet_for_ctrl_queue { self.queued_bytes() } else { 0 };
            let queued_peak = std::mem::take(&mut s.tick_queued_max).max(ctrl_queued);
            if let Some(native_bps) = bw.filter(|&b| b > 0) {
                s.on_native_bw(native_bps, queued_peak, tx_bps, now);
            }
            let red_lv = s.red_ctrl.tick(now_ms);
            self.audio_red_level.store(red_lv, Ordering::Relaxed);
        }
    }
}

#[cfg(windows)]
fn matches_recovery(current: u32, sent: Option<(u32, u32)>, epoch: u32, frame: u32) -> bool {
    current == epoch && sent == Some((epoch, frame))
}

#[cfg(all(windows, test))]
#[test]
fn recovery_requires_exact_pending_key() {
    let sent = Some((2, 100));
    assert!(matches_recovery(2, sent, 2, 100));
    for (epoch, frame) in [(1, 100), (3, 100), (2, 50)] {
        assert!(!matches_recovery(2, sent, epoch, frame));
    }
    assert!(!matches_recovery(2, None, 2, 100));
    assert!(!matches_recovery(3, sent, 2, 100));
}

/// noq-proto reserves space for one Datagram even when no payload is queued.
fn transport_queued(space: usize) -> usize {
    const EMPTY_SPACE: usize = SEND_BUFFER - size_of::<noq_proto::Datagram>();
    EMPTY_SPACE.saturating_sub(space)
}

fn pct(ratio: f64) -> u16 {
    if ratio.is_nan() { 0 } else { (ratio * 100.0).min(65535.0) as u16 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_resume_does_not_release_later_enable_or_revive_old_frames() {
        let out = Arc::new(OutputFence::default());
        let initial = out.generation();
        assert!(out.block());
        let one = out.hold();
        let two = out.hold();
        assert!(out.resume_verified(out.generation(), true));
        assert!(!out.permits(out.generation()));
        assert!(out.block());
        out.resume();
        drop(one);
        assert!(!out.permits(out.generation()));
        drop(two);
        assert!(!out.permits(initial));
        assert!(out.permits(out.generation()));
    }

    #[test]
    fn failed_enable_and_disconnect_stay_closed_after_queue_drops() {
        let out = Arc::new(OutputFence::default());
        let held = out.hold();
        assert!(out.block());
        assert!(!out.resume_verified(out.generation(), false));
        drop(held);
        assert!(!out.permits(out.generation()));
        let queued = out.hold();
        out.close();
        out.resume();
        drop(queued);
        assert!(!out.permits(out.generation()));
    }

    #[test]
    fn codec_refuses_stale_epochs_and_cannot_expand_hello() {
        let mut c = CodecPreference::default();
        assert_eq!(c.allowed(true, true), (true, true));
        assert!(c.update(false, true, 2));
        assert!(!c.update(true, true, 1));
        assert!(!c.update(true, true, 2));
        assert_eq!(c.allowed(true, true), (false, false));
        assert!(c.update(true, true, 3));
        assert_eq!(c.allowed(false, true), (false, false));
    }

    #[test]
    fn issue11_privacy_switch_never_revalidates_queued_output() {
        let fence = OutputFence::default();
        let old = fence.generation();
        fence.block();
        let blocked = fence.generation();
        assert!(!fence.permits(old) && !fence.permits(blocked));
        assert!(!fence.resume_verified(blocked, false));
        assert_eq!(fence.generation(), blocked);
        assert!(fence.resume_verified(blocked, true));
        assert!(!fence.permits(old) && !fence.permits(blocked) && fence.permits(fence.generation()));
        fence.block();
        assert!(!fence.resume_verified(blocked, true));
        assert!(!fence.permits(fence.generation()));
    }

    #[test]
    fn transport_queue_counts_payload_only() {
        let empty = SEND_BUFFER - size_of::<noq_proto::Datagram>();
        let threshold = MAX_DATAGRAM * 4;
        for bytes in [0, 1, MAX_DATAGRAM, threshold - 1, threshold, threshold + 1, empty - 1, empty] {
            assert_eq!(transport_queued(empty - bytes), bytes);
        }
        assert_eq!(transport_queued(empty + 1), 0);
        assert_eq!(transport_queued(SEND_BUFFER), 0);
    }

    #[test]
    fn idle_bbr_decay_does_not_collapse_rate_or_deadlock_low_bps_cadence() {
        let t0 = Instant::now();
        let mut s = State {
            ledger: ByteLedger::new(0, 20_000_000, t0, PLAYOUT_BUDGET),
            max_bps: 20_000_000,
            last_bw_bps: 20_000_000,
            path_epoch: 0,
            pending_grant: None,
            in_flight: HashMap::new(),
            frame: 0,
            sent_shard_bytes: 0,
            offered_frames: 0,
            sec: Second::default(),
            recovery_epoch: 0,
            recovery_acked_epoch: 0,
            recovery_sent: None,
            recovery_abort: None,
            red_ctrl: crate::audio::red::RedLevelCtrl::new(),
            started_at: t0,
            last_tx_at: Some(t0),
            tick_queued_max: 0,
            tick_tx_bytes: 0,
            last_bw_tick: t0,
            pressure_until: None,
            overshoot: 1.0,
        };
        // Static desktop sending 20 fps tiny P-frames (~200 kbps) with empty queue must not crush rate.
        let t1 = t0 + Duration::from_millis(50);
        s.last_tx_at = Some(t1);
        s.on_native_bw(100_000, 0, 200_000, t1 + Duration::from_millis(50));
        assert!(s.last_bw_bps >= 20_000_000);
        assert!(s.ledger.frame_grant(t1, s.grant_window(t1, Duration::from_millis(33)), 0, 0, MIN_PAYLOAD_BYTES).is_some());

        // Under active backlog (>= 40 ms / 32 KB) after startup grace, BBR drop damps -25%/tick and PRESSURE_HOLD sustains downward tracking.
        let t2 = t0 + STARTUP_GRACE + Duration::from_millis(100);
        let before_drop = s.last_bw_bps;
        s.on_native_bw(4_000_000, 128_000, 200_000, t2);
        assert_eq!(s.last_bw_bps, before_drop * 3 / 4);
        let after_first = s.last_bw_bps;
        s.on_native_bw(3_000_000, 0, 200_000, t2 + Duration::from_millis(200));
        assert_eq!(s.last_bw_bps, after_first * 3 / 4);

        // Once PRESSURE_HOLD expires with empty queue, app-limited BBR decay is ignored and ceiling relaxes upward.
        let t3 = t2 + PRESSURE_HOLD + Duration::from_millis(50);
        let before_relax = s.last_bw_bps;
        s.on_native_bw(100_000, 0, 200_000, t3);
        assert!(s.last_bw_bps > before_relax);

        // Under sustained real backlog and severe bottleneck, damped drop converges to floor + cadence widening avoids 0 fps deadlock.
        let mut t4 = t3 + Duration::from_millis(100);
        for _ in 0..20 {
            s.on_native_bw(5_000, 64_000, 2_000_000, t4);
            t4 += Duration::from_millis(100);
        }
        s.last_tx_at = Some(t4);
        assert_eq!(s.last_bw_bps, MIN_ENCODER_BPS);
        let interval_120 = Duration::from_secs_f64(1.0 / 120.0);
        let t_one = t4 + Duration::from_millis(8);
        assert!(s.ledger.frame_grant(t_one, s.grant_window(t_one, interval_120), 0, 0, MIN_PAYLOAD_BYTES).is_none());
        let t_two = t4 + Duration::from_millis(20);
        assert!(s.ledger.frame_grant(t_two, s.grant_window(t_two, interval_120), 0, 0, MIN_PAYLOAD_BYTES).is_some());

        // PathSignal::Undersupplied also allows downward BBR latching even with queued_peak == 0 and low tx_bps.
        let t5 = t4 + Duration::from_secs(2);
        s.on_native_bw(10_000_000, 0, 200_000, t5);
        assert_eq!(s.last_bw_bps, 10_000_000);
        s.ledger.observe(DeliverySample {
            at: t5, sent_shard_bytes: 0, offered_frames: 0, repaired_on_time: 0,
            report: Report { path_epoch: 0, ..Default::default() },
        });
        s.ledger.observe(DeliverySample {
            at: t5 + Duration::from_millis(100), sent_shard_bytes: 50_000, offered_frames: 3, repaired_on_time: 0,
            report: Report { path_epoch: 0, rx_bytes: 25_000, valid_frames: 2, shards_expected: 10, shards_received: 5, ..Default::default() },
        });
        let t6 = t5 + Duration::from_millis(200);
        s.ledger.observe(DeliverySample {
            at: t6, sent_shard_bytes: 120_000, offered_frames: 6, repaired_on_time: 0,
            report: Report { path_epoch: 0, rx_bytes: 45_000, valid_frames: 3, shards_expected: 10, shards_received: 5, ..Default::default() },
        });
        assert!(matches!(s.ledger.signal(t6), PathSignal::Undersupplied { .. }));
        s.on_native_bw(1_500_000, 0, 200_000, t6);
        assert_eq!(s.last_bw_bps, 7_500_000);
    }

    #[tokio::test]
    async fn acked_recovery_epoch_does_not_reenter_recovery_on_normal_keyframe() {
        use iroh::{Endpoint, SecretKey, endpoint::presets};

        const TEST_ALPN: &[u8] = b"rc-video-tx-test";
        let server = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![TEST_ALPN.to_vec()])
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let client = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .transport_config(net::transport_config())
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let addr = server.addr();
        let accept = tokio::spawn(async move { server.accept().await.unwrap().await.unwrap() });
        let conn = client.connect(addr, TEST_ALPN).await.unwrap();
        let _peer = accept.await.unwrap();

        let want_key = Arc::new(AtomicBool::new(false));
        let output = Arc::new(OutputFence::default());
        let tx = VideoTx::start(conn, 60, 8_000_000.0, want_key.clone(), output.clone());
        let generation = output.generation();
        let hdr = crate::proto::FrameHeader { key: true, hevc: false, yuv444: false, width: 64, height: 64, host_us: 0 };

        tx.on_need_key(1);
        assert!(want_key.load(Ordering::Acquire));
        assert!(!tx.key_frame_queued());
        // Must work from an OS thread outside any Tokio runtime (the real 'capture' thread).
        let tx_cap = tx.clone();
        let SubmitOutcome::Accepted(f1) = std::thread::spawn(move || {
            tx_cap.submit(generation, hdr, &[1u8; 64], 1024, 0, 0)
        })
        .join()
        .unwrap()
        else {
            panic!("recovery keyframe should be accepted");
        };
        assert!(matches!(tx.plan(), Plan::Skip));
        tx.on_key_ready(1, f1);
        want_key.store(false, Ordering::Release);

        // Subsequent normal keyframe must go via datagram path, not re-enter recovery mode.
        let SubmitOutcome::Accepted(_) = tx.submit(generation, hdr, &[2u8; 64], 1024, 0, 0) else {
            panic!("normal keyframe should be accepted");
        };
        assert!(tx.st.lock().unwrap().recovery_sent.is_none());
        assert!(matches!(tx.plan(), Plan::Encode { .. }));
        tx.conn.close(0u32.into(), b"done");
        client.close().await;
    }

    #[tokio::test]
    async fn rejected_post_encode_p_frame_requests_keyframe_to_prevent_artifacting() {
        use iroh::{Endpoint, SecretKey, endpoint::presets};

        const TEST_ALPN: &[u8] = b"rc-video-tx-reject-test";
        let server = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![TEST_ALPN.to_vec()])
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let client = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .transport_config(net::transport_config())
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let addr = server.addr();
        let accept = tokio::spawn(async move { server.accept().await.unwrap().await.unwrap() });
        let conn = client.connect(addr, TEST_ALPN).await.unwrap();
        let _peer = accept.await.unwrap();

        let want_key = Arc::new(AtomicBool::new(false));
        let output = Arc::new(OutputFence::default());
        let tx = VideoTx::start(conn, 60, 8_000_000.0, want_key.clone(), output.clone());
        let generation = output.generation();
        let key_hdr = crate::proto::FrameHeader { key: true, hevc: false, yuv444: false, width: 64, height: 64, host_us: 0 };
        let p_hdr = crate::proto::FrameHeader { key: false, ..key_hdr };

        // Frame 0 accepted as reference IDR.
        assert!(matches!(tx.plan(), Plan::Encode { .. }));
        assert!(matches!(tx.submit(generation, key_hdr, &[1u8; 64], 1024, 0, 0), SubmitOutcome::Accepted(0)));
        assert!(!want_key.load(Ordering::Acquire));

        // Encoder plans & encodes P-frame 1, then pause/fence/path-change rejects it post-encode.
        assert!(matches!(tx.plan(), Plan::Encode { .. }));
        tx.paused.store(true, Ordering::Relaxed);
        assert!(matches!(tx.submit(generation, p_hdr, &[2u8; 64], 1024, 0, 0), SubmitOutcome::Rejected));
        // Because encoder DPB already advanced past the rejected P-frame, want_key MUST be set;
        // otherwise the next P-frame gets contiguous frame id 1 and decodes against a stale reference (artifacting).
        assert!(want_key.load(Ordering::Acquire), "post-encode Rejected P-frame must set want_key");

        tx.conn.close(0u32.into(), b"done");
        client.close().await;
    }

    #[test]
    fn zero_loss_active_scene_does_not_ratchet_bitrate_down_and_startup_is_protected() {
        let t0 = Instant::now();
        let mut s = State {
            ledger: ByteLedger::new(0, 20_000_000, t0, PLAYOUT_BUDGET),
            max_bps: 20_000_000,
            last_bw_bps: 20_000_000,
            path_epoch: 0,
            pending_grant: None,
            in_flight: HashMap::new(),
            frame: 0,
            sent_shard_bytes: 0,
            offered_frames: 0,
            sec: Second::default(),
            recovery_epoch: 0,
            recovery_acked_epoch: 0,
            recovery_sent: None,
            recovery_abort: None,
            red_ctrl: crate::audio::red::RedLevelCtrl::new(),
            started_at: t0,
            last_tx_at: Some(t0),
            tick_queued_max: 0,
            tick_tx_bytes: 0,
            last_bw_tick: t0,
            pressure_until: None,
            overshoot: 1.0,
        };
        // Startup grace: tiny initial BBRv3 handshake cwnd estimate during first second must not crush first IDR bitrate.
        s.on_native_bw(300_000, 16_000, 12_000_000, t0 + Duration::from_millis(200));
        assert!(s.last_bw_bps >= 10_000_000, "startup BBRv3 estimate crushed bitrate to {}", s.last_bw_bps);

        // Steady-state 0-loss active scene (tx_bps at 65% of last_bw_bps, queued_peak == 0):
        // app-limited BBRv3 estimate below last_bw_bps must NOT ratchet bitrate down.
        let t1 = t0 + Duration::from_secs(3);
        s.last_bw_bps = 10_000_000;
        s.ledger.set_path(0, 10_000_000, t1);
        for step in 1..=10 {
            let now = t1 + Duration::from_millis(step * 100);
            let tx_bps = s.last_bw_bps * 65 / 100;
            let app_limited_bbr = s.last_bw_bps * 55 / 100;
            s.on_native_bw(app_limited_bbr, 0, tx_bps, now);
        }
        assert!(s.last_bw_bps >= 10_000_000, "0-loss app-limited BBR ratcheted bitrate down to {}", s.last_bw_bps);
        assert!(s.last_bw_bps > 10_000_000, "0-loss active scene failed to probe upward past app-limited ceiling");
    }

    #[test]
    fn low_fps_grant_window_does_not_panic() {
        let t0 = Instant::now();
        let s = State {
            ledger: ByteLedger::new(0, 8_000_000, t0, PLAYOUT_BUDGET),
            max_bps: 8_000_000,
            last_bw_bps: 8_000_000,
            path_epoch: 0,
            pending_grant: None,
            in_flight: HashMap::new(),
            frame: 0,
            sent_shard_bytes: 0,
            offered_frames: 0,
            sec: Second::default(),
            recovery_epoch: 0,
            recovery_acked_epoch: 0,
            recovery_sent: None,
            recovery_abort: None,
            red_ctrl: crate::audio::red::RedLevelCtrl::new(),
            started_at: t0,
            last_tx_at: Some(t0),
            tick_queued_max: 0,
            tick_tx_bytes: 0,
            last_bw_tick: t0,
            pressure_until: None,
            overshoot: 1.0,
        };
        // 10 fps => interval = 100ms > PLAYOUT_BUDGET (80ms); must not panic on clamp(min > max).
        let w = s.grant_window(t0 + Duration::from_millis(100), Duration::from_millis(100));
        assert_eq!(w, Duration::from_millis(100));
    }
}
