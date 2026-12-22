//! Desktop video queue and diagnostics. Transport, repair and ordering live in rc-viewer.

use std::{
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};

use iroh::endpoint::Connection;
pub use rc_proto::reorder::Delivered;
use rc_viewer::video_rx::{self, FramePush, Sample};
use tokio::sync::mpsc;

use crate::proto::Msg;

type FeedbackTx = mpsc::UnboundedSender<video_rx::RxEvent>;

/// Feedback for a drained batch goes to the reader that queued it, even if
/// reconnect has since installed a new reader using the same epoch/frame IDs.
#[derive(Default, Clone)]
pub(crate) struct BatchFeedback {
    pub(crate) generation: u64,
    sender: Option<FeedbackTx>,
}

impl BatchFeedback {
    pub(crate) fn send(&self, event: video_rx::RxEvent) {
        if let Some(tx) = &self.sender { let _ = tx.send(event); }
    }
}

#[derive(Default)]
pub struct RxCounters {
    generation: u64,
    started: Option<Instant>,
    pub frames: u64,
    pub bytes: u64,
    /// Video shard bytes entering assembly (excludes audio/probe/keepalives).
    pub rx_shard_bytes: u64,
    /// Non-empty reordered pictures handed to the decode queue.
    pub ready_frames: u64,
    pub recovered: u64,
    pub key_requests: u64,
    pub lost: u64,
    /// Frames that never had enough shards (from the FEC assembler).
    pub failed: u64,
    /// Datagrams dropped by `--sim-loss`.
    pub sim_dropped: u64,
    /// Frames asked for again, and of those completed in time.
    pub resend_asked: u64,
    pub resend_saved: u64,
    /// Parity shards per 100 data shards of the largest frame.
    pub fec_pct: u32,
    largest: u16,
}

impl RxCounters {
    fn begin(&mut self, generation: u64, now: Instant) {
        *self = Self { generation, started: Some(now), ..Self::default() };
    }

    pub(crate) fn sample(&mut self, now: Instant) -> (Self, Duration) {
        let interval = self.started.map_or(Duration::ZERO, |start| now.saturating_duration_since(start));
        let generation = self.generation;
        let sample = std::mem::take(self);
        self.begin(generation, now);
        (sample, interval)
    }

    fn picture(&mut self, generation: u64, bytes: usize, recovered: bool) {
        if generation != self.generation { return; }
        self.frames += 1;
        self.bytes += bytes as u64;
        self.recovered += recovered as u64;
    }
}

const FRAME_QUEUE_CAP: usize = 8;
const FRAME_QUEUE_BYTE_CAP: usize = 8 * 1024 * 1024;

/// Wakeable queue between `video_rx::run` and `view::render_loop`: lets window
/// resize / quit events wake the renderer immediately instead of waiting on a
/// 30 ms `mpsc::recv_timeout`.
#[derive(Default)]
pub struct FrameQueue {
    inner: Mutex<FrameQueueState>,
    cv: std::sync::Condvar,
}

#[derive(Default)]
struct FrameQueueState {
    feedback: BatchFeedback,
    first_idr: Option<Instant>,
    frames: Vec<Delivered>,
    queued_bytes: usize,
    woken: bool,
    closed: bool,
}

impl FrameQueue {
    /// Start a reader generation before spawning it. An aborted older reader may still be in push.
    fn reset_generation(&self, sender: Option<FeedbackTx>) -> u64 {
        let mut s = self.inner.lock().unwrap();
        let generation = s.feedback.generation.checked_add(1).expect("reader generation exhausted");
        s.feedback = BatchFeedback { generation, sender };
        s.first_idr = None;
        s.frames.clear();
        s.queued_bytes = 0;
        generation
    }

    /// Original completion time, even if another keyframe superseded the first before rendering.
    pub fn first_idr_at(&self) -> Option<Instant> {
        self.inner.lock().unwrap().first_idr
    }

    pub fn push(&self, f: Delivered) -> bool {
        matches!(self.push_inner(None, f), FramePush::Queued)
    }

    pub(crate) fn is_current(&self, generation: u64) -> bool {
        self.inner.lock().unwrap().feedback.generation == generation
    }

    fn push_inner(&self, generation: Option<u64>, f: Delivered) -> FramePush {
        let mut s = self.inner.lock().unwrap();
        if s.closed || generation.is_some_and(|g| g != s.feedback.generation) {
            return FramePush::Closed;
        }
        if f.header.key {
            if !f.data.is_empty() { s.first_idr.get_or_insert(f.complete_at); }
            // Always accept a recovery key, even if it alone exceeds the byte budget.
            s.frames.clear();
            s.queued_bytes = 0;
        } else if s.frames.len() >= FRAME_QUEUE_CAP
            || s.queued_bytes.saturating_add(f.data.len()) > FRAME_QUEUE_BYTE_CAP
        {
            // Dropping a delta breaks the decoder reference chain; report it so
            // the existing recovery path asks for a fresh keyframe.
            return FramePush::DroppedPFrame;
        }
        s.queued_bytes = s.queued_bytes.saturating_add(f.data.len());
        s.frames.push(f);
        self.cv.notify_one();
        FramePush::Queued
    }

    pub fn wake(&self) {
        let mut s = self.inner.lock().unwrap();
        s.woken = true;
        self.cv.notify_one();
    }

    pub fn close(&self) {
        let mut s = self.inner.lock().unwrap();
        s.closed = true;
        self.cv.notify_all();
    }

    /// Blocks until at least one frame arrives, `wake()` is called, the queue
    /// closes, or `timeout` elapses. Clears `out` and swaps in queued frames so
    /// `Vec` capacity is reused across drains. Returns `false` once closed and empty.
    /// A drain contains at most one keyframe, at the front: `push` drops its predecessors.
    pub fn take_wait_into(&self, timeout: Duration, out: &mut Vec<Delivered>) -> bool {
        self.take_with_feedback(timeout, out).is_some()
    }

    pub(crate) fn take_with_feedback(&self, timeout: Duration, out: &mut Vec<Delivered>) -> Option<BatchFeedback> {
        out.clear();
        let mut s = self.inner.lock().unwrap();
        if s.frames.is_empty() && !s.woken && !s.closed && !timeout.is_zero() {
            let (guard, _) = self.cv.wait_timeout(s, timeout).unwrap();
            s = guard;
        }
        s.woken = false;
        if s.frames.is_empty() && s.closed {
            return None;
        }
        std::mem::swap(&mut s.frames, out);
        s.queued_bytes = 0;
        Some(s.feedback.clone())
    }

    /// Blocks until at least one frame arrives, `wake()` is called, the queue
    /// closes, or `timeout` elapses. Returns `None` once closed and empty.
    /// A drain contains at most one keyframe, at the front: `push` drops its predecessors.
    pub fn take_wait(&self, timeout: Duration) -> Option<Vec<Delivered>> {
        let mut out = Vec::new();
        self.take_wait_into(timeout, &mut out).then_some(out)
    }
}

/// Runs until the connection closes. Decodable frames go to `frames`; key
/// frame requests go to the control stream writer through `ctrl`.
/// `sim` drops some received video datagrams (for tests).
pub fn run(
    conn: Connection,
    frames: Arc<FrameQueue>,
    first_video: Arc<AtomicBool>,
    ctrl: mpsc::UnboundedSender<Msg>,
    rx_events: Option<(FeedbackTx, mpsc::UnboundedReceiver<video_rx::RxEvent>)>,
    counters: Arc<Mutex<RxCounters>>,
    sim: Option<crate::lossim::LossSim>,
    audio: Option<mpsc::UnboundedSender<bytes::Bytes>>,
    referee: Option<mpsc::UnboundedSender<rc_net::referee::DeliverySnapshot>>,
) -> impl Future<Output = ()> {
    let (feedback, rx_events) = rx_events.unzip();
    let generation = frames.reset_generation(feedback);
    counters.lock().unwrap().begin(generation, Instant::now());
    run_reader(conn, frames, generation, first_video, ctrl, rx_events, counters, sim, audio, referee)
}

#[allow(clippy::too_many_arguments)]
async fn run_reader(
    conn: Connection,
    frames: Arc<FrameQueue>,
    generation: u64,
    first_video: Arc<AtomicBool>,
    ctrl: mpsc::UnboundedSender<Msg>,
    rx_events: Option<mpsc::UnboundedReceiver<video_rx::RxEvent>>,
    counters: Arc<Mutex<RxCounters>>,
    mut sim: Option<crate::lossim::LossSim>,
    audio: Option<mpsc::UnboundedSender<bytes::Bytes>>,
    referee: Option<mpsc::UnboundedSender<rc_net::referee::DeliverySnapshot>>,
) {
    let mut last_first: Option<u32> = None;
    let mut first = Some(first_video);
    video_rx::run(
        conn,
        ctrl,
        rx_events,
        |f| {
            let non_empty = !f.data.is_empty();
            let result = frames.push_inner(Some(generation), f);
            if matches!(result, FramePush::Queued) {
                if non_empty {
                    let mut k = counters.lock().unwrap();
                    if k.generation == generation { k.ready_frames += 1; }
                }
                if let Some(flag) = first.take() { flag.store(true, Ordering::Relaxed); }
            }
            result
        },
        |d| {
            if let Some(a) = &audio {
                let _ = a.send(d);
            }
        },
        || {
            let drop = sim.as_mut().is_some_and(|s| s.drop_next());
            if drop {
                let mut k = counters.lock().unwrap();
                if k.generation == generation { k.sim_dropped += 1; }
            }
            drop
        },
        |sample| match sample {
            Sample::Shard(h, len) => {
                {
                    let mut k = counters.lock().unwrap();
                    if k.generation != generation { return; }
                    k.rx_shard_bytes += len as u64;
                    if (h.index == 0 || h.index == h.data) && h.data >= k.largest {
                        k.largest = h.data;
                        k.fec_pct = h.parity as u32 * 100 / h.data.max(1) as u32;
                    }
                }
                if crate::trace::on() && last_first.is_none_or(|f| h.frame > f) {
                    last_first = Some(h.frame);
                    crate::trace::mark(h.frame, "first_shard", None);
                }
            }
            Sample::Complete(frame) => crate::trace::mark(frame, "complete", None),
            Sample::Picture { frame, host_us, bytes, recovered } => {
                if crate::trace::on() {
                    crate::trace::value(frame, "host_us", host_us as i64);
                    crate::trace::value(frame, "bytes", bytes as i64);
                }
                counters.lock().unwrap().picture(generation, bytes, recovered);
            }
            Sample::Recovered(after, still) => crate::log!(
                "video: key frame {} ms after the loss was noticed, picture still for {} ms",
                after.as_millis(),
                still.map_or(0, |s| s.as_millis())
            ),
            Sample::Loss { missing: Some(f), asked: true } => crate::log!("video: frame {f} lost, asking for a key frame"),
            Sample::Loss { missing: Some(f), asked: false } => crate::log!("video: frame {f} lost, key frame asked for shortly before"),
            Sample::Loss { missing: None, .. } => crate::log!("video: asking for a key frame again"),
            Sample::Report {
                key_requests,
                lost,
                resend_asked,
                resend_saved,
                failed,
                path_epoch,
                rx_bytes_delta,
                span,
            } => {
                {
                    let mut k = counters.lock().unwrap();
                    if k.generation != generation { return; }
                    k.key_requests += key_requests;
                    k.lost += lost;
                    k.resend_asked += resend_asked;
                    k.resend_saved += resend_saved;
                    k.failed += failed as u64;
                }
                if let Some(ref_tx) = &referee {
                    let _ = ref_tx.send(rc_net::referee::DeliverySnapshot {
                        path_epoch: path_epoch as u32,
                        offered_bytes: rx_bytes_delta,
                        rx_bytes: rx_bytes_delta,
                        valid_frames: 0,
                        offered_frames: 0,
                        span,
                        control_ok: true,
                    });
                }
            }
        },
    ).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::FrameHeader;

    fn mk_frame(frame: u32, key: bool) -> Delivered {
        Delivered {
            recovery_key: false,
            epoch: 0,
            header: FrameHeader {
                key,
                hevc: false,
                yuv444: false,
                width: 1920,
                height: 1080,
                host_us: 0,
            },
            data: bytes::Bytes::new(),
            complete_at: Instant::now(),
            frame,
        }
    }

    fn idr(frame: u32, complete_at: Instant) -> Delivered {
        Delivered { data: bytes::Bytes::from_static(b"IDR"), complete_at, ..mk_frame(frame, true) }
    }

    #[test]
    fn rate_window_resets_on_reader_change_and_ignores_old_bytes() {
        let start = Instant::now();
        let mut k = RxCounters::default();
        k.begin(1, start);
        k.picture(1, 999, false);
        k.begin(2, start + Duration::from_secs(3));
        k.picture(1, 999, false);
        k.picture(2, 125000, false);
        let (sample, elapsed) = k.sample(start + Duration::from_millis(3500));
        assert_eq!((sample.bytes, sample.frames, elapsed), (125000, 1, Duration::from_millis(500)));
        assert_eq!(k.sample(start + Duration::from_secs(4)).0.bytes, 0);
    }

    #[test]
    fn first_idr_is_recorded_at_ingress_before_superseding_keys_render() {
        let q = FrameQueue::default();
        let a = Instant::now();
        let b = a + Duration::from_millis(1);
        assert!(q.push(mk_frame(0, true)));
        assert_eq!(q.first_idr_at(), None);
        assert!(q.push(idr(1, a)));
        assert!(q.push(idr(2, b)));
        assert_eq!(q.first_idr_at(), Some(a));
        let frames = q.take_wait(Duration::ZERO).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!((frames[0].frame, frames[0].complete_at), (2, b));
    }

    #[test]
    fn reconnect_discards_queued_frames_and_rejects_late_old_reader() {
        let q = FrameQueue::default();
        let t = Instant::now();
        let (old_tx, mut old_ev) = mpsc::unbounded_channel();
        let old = q.reset_generation(Some(old_tx));
        assert!(matches!(q.push_inner(Some(old), idr(1, t)), FramePush::Queued));
        let mut batch = vec![];
        let feedback = q.take_with_feedback(Duration::ZERO, &mut batch).unwrap();
        let (new_tx, mut new_ev) = mpsc::unbounded_channel();
        let new = q.reset_generation(Some(new_tx));
        feedback.send(video_rx::RxEvent::KeyNoOutput { epoch: 1, frame: 1 });
        assert!(matches!(old_ev.try_recv(), Ok(video_rx::RxEvent::KeyNoOutput { epoch: 1, frame: 1 })));
        assert!(new_ev.try_recv().is_err());
        assert!(matches!(q.push_inner(Some(old), idr(2, t)), FramePush::Closed));
        assert_eq!(q.first_idr_at(), None);
        assert!(q.take_wait(Duration::ZERO).unwrap().is_empty());
        let later = t + Duration::from_secs(1);
        assert!(matches!(q.push_inner(Some(new), idr(3, later)), FramePush::Queued));
        assert!(matches!(q.push_inner(Some(old), idr(4, t)), FramePush::Closed));
        assert_eq!(q.first_idr_at(), Some(later));
        assert_eq!(q.take_wait(Duration::ZERO).unwrap()[0].frame, 3);
    }

    #[test]
    fn frame_limit_drops_only_the_incoming_delta_and_preserves_order() {
        let q = FrameQueue::default();
        for i in 0..FRAME_QUEUE_CAP as u32 {
            assert!(matches!(q.push_inner(None, mk_frame(i, i == 0)), FramePush::Queued));
        }
        let overflow = FRAME_QUEUE_CAP as u32;
        assert!(matches!(
            q.push_inner(None, mk_frame(overflow, false)),
            FramePush::DroppedPFrame
        ));
        let frames = q.take_wait(Duration::ZERO).unwrap();
        assert!(frames.iter().map(|f| f.frame).eq(0..overflow));
        // Draining resets the byte accounting, so a fresh delta is accepted.
        assert!(matches!(q.push_inner(None, mk_frame(99, false)), FramePush::Queued));
    }

    #[test]
    fn byte_limit_accounts_for_the_batch_and_resets_after_drain_and_reconnect() {
        let q = FrameQueue::default();
        let data = bytes::Bytes::from(vec![0; FRAME_QUEUE_BYTE_CAP / 2]);
        let half = |i| Delivered { data: data.clone(), ..mk_frame(i, false) };
        assert!(matches!(q.push_inner(None, half(1)), FramePush::Queued));
        assert!(matches!(q.push_inner(None, half(2)), FramePush::Queued));
        let extra = Delivered { data: bytes::Bytes::from_static(b"x"), ..mk_frame(3, false) };
        assert!(matches!(q.push_inner(None, extra), FramePush::DroppedPFrame));
        assert!(q.take_wait(Duration::ZERO).unwrap().iter().map(|f| f.frame).eq([1, 2]));
        assert!(matches!(q.push_inner(None, half(4)), FramePush::Queued));
        q.reset_generation(None);
        assert!(matches!(q.push_inner(None, half(5)), FramePush::Queued));
        assert!(matches!(q.push_inner(None, half(6)), FramePush::Queued));
        // Byte budget is also per-reader: a late old reader cannot consume it.
        let (tx, _ev) = mpsc::unbounded_channel();
        let new = q.reset_generation(Some(tx));
        assert!(matches!(q.push_inner(Some(new), half(7)), FramePush::Queued));
        assert!(matches!(q.push_inner(Some(new), half(8)), FramePush::Queued));
        assert!(matches!(q.push_inner(Some(new - 1), half(9)), FramePush::Closed));
        assert!(matches!(q.push_inner(Some(new), half(10)), FramePush::DroppedPFrame));
    }

    #[test]
    fn oversized_key_replaces_backlog_and_resets_the_byte_budget() {
        let q = FrameQueue::default();
        let data = bytes::Bytes::from(vec![0; FRAME_QUEUE_BYTE_CAP + 1]);
        let t = Instant::now();
        assert!(matches!(q.push_inner(None, idr(1, t)), FramePush::Queued));
        assert!(matches!(
            q.push_inner(None, Delivered { data: data.clone(), ..idr(2, t + Duration::from_millis(1)) }),
            FramePush::Queued
        ));
        let delta = |i| Delivered { data: data.slice(..1), ..mk_frame(i, false) };
        assert!(matches!(q.push_inner(None, delta(3)), FramePush::DroppedPFrame));
        let frames = q.take_wait(Duration::ZERO).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].frame, 2);
        assert!(matches!(q.push_inner(None, delta(4)), FramePush::Queued));
        // Key supersedes queued deltas and discards their byte accounting.
        assert!(matches!(q.push_inner(None, idr(5, t)), FramePush::Queued));
        assert!(matches!(q.push_inner(None, delta(6)), FramePush::Queued));
        let frames = q.take_wait(Duration::ZERO).unwrap();
        assert!(frames.iter().map(|f| f.frame).eq([5, 6]));
    }

    #[test]
    fn frame_queue_clears_superseded_frames_on_keyframe() {
        let q = FrameQueue::default();
        assert!(q.push(mk_frame(1, true)));
        assert!(q.push(mk_frame(2, false)));
        assert!(q.push(mk_frame(3, false)));
        // Keyframe supersedes all older queued frames.
        assert!(q.push(mk_frame(4, true)));
        // Subsequent delta frames stay behind the new keyframe.
        assert!(q.push(mk_frame(5, false)));

        let batch = q.take_wait(Duration::ZERO).expect("queue open");
        let ids: Vec<u32> = batch.iter().map(|f| f.frame).collect();
        assert_eq!(ids, vec![4, 5]);

        // Pushing P-frames without a keyframe preserves all of them in order.
        assert!(q.push(mk_frame(6, false)));
        assert!(q.push(mk_frame(7, false)));
        let batch = q.take_wait(Duration::ZERO).expect("queue open");
        let ids: Vec<u32> = batch.iter().map(|f| f.frame).collect();
        assert_eq!(ids, vec![6, 7]);
        assert!(q.take_wait(Duration::ZERO).expect("queue open").is_empty());

        // Back-to-back keys after a fresh drain retain only the latest.
        assert!(q.push(mk_frame(8, true)));
        assert!(q.push(mk_frame(9, true)));
        let batch = q.take_wait(Duration::ZERO).expect("queue open");
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].frame, 9);
        assert!(batch[0].header.key);

        q.close();
        assert!(!q.push(mk_frame(10, true)));
        assert!(q.take_wait(Duration::ZERO).is_none());
    }
}
