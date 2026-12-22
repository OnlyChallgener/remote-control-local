//! macOS host capture loop, on its own thread: ScreenCaptureKit scales the
//! display to the picture size and hands over NV12 (`sck`), VideoToolbox
//! encodes it (`encode`), the sender paces it (`VideoTx`). Same behaviour as
//! the Windows loop (`pipeline.rs`): at most `fps` frames a second, a newer
//! update replaces one waiting for its slot, the still picture is refined
//! for a while after a change, and the picture follows the viewer's choice
//! and the link's rate (`AutoSize`). The rate and size logic below is the
//! Windows loop's, unchanged.

#![allow(dead_code)]

use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    encode::{EncOptions, Encoder},
    log,
    macsck::{Capture, Cause, Config, Target},
    macsys::{self, Rect},
    mf::Codec,
    proto::{FrameHeader, Msg, Streaming},
    video_tx::{Plan, SubmitOutcome, VideoTx},
};

pub use crate::pipeline_core::{PipeConfig, PipeShared, encode_size, picture_size};
pub(crate) use crate::pipeline_core::{CaptureFailed, ExactCaptureUnavailable, effective_pace_fps};
use crate::pipeline_core::{
    AutoSize, ENCODE_TIMEOUT, Next, Pace, REFINE, REFINE_IDLE, capture_wait, log_refined,
    normalize_quality_orientation, refine_done, refine_tiny_run, should_change, stream_bps, stream_fps,
};

impl PipeShared {
    /// Only a known, unchanged desktop can resume after a failed cover start.
    /// Reopening a missing window or monitor would otherwise pick a different source.
    pub(crate) fn uncovered_output(&self) -> Option<crate::proto::MonitorDesc> {
        if self.target_window.load(Ordering::Acquire) != 0 || self.no_display.load(Ordering::Relaxed)
            || self.monitors.requires_exact_output() || crate::monitors::switch_pending(&self.monitors)
            || crate::privacy::cover_pid() != 0
        {
            return None;
        }
        let Msg::Monitors { list, current } = crate::monitors::message(&self.monitors) else { return None };
        let screen = list.get(current as usize)?;
        (list == crate::monitors::observe_now(&self.monitors)).then(|| screen.clone())
    }

    fn recovery(&self) -> std::sync::MutexGuard<'_, Recovery> {
        self.pause_wake.0.lock().unwrap()
    }

    /// The CG probe can block. Recheck the preference and session after it,
    /// then account and submit under the same pause lock as outer retries.
    fn wake_if_asleep(&self, tx: &VideoTx, generation: u64) -> Result<()> {
        if !crate::power::wake_on_connect() { return Ok(()); }
        let asleep = !crate::monitors::has_active_display()?;
        let mut recovery = self.recovery();
        if !self.stop.load(Ordering::Acquire) && !self.viewer_away.load(Ordering::Acquire)
            && !tx.is_paused() && self.output.permits(generation)
            && recovery.first_frame_wake(Instant::now(), crate::power::wake_on_connect(), asleep)
        {
            crate::power::wake_display_for(Duration::from_secs(10));
        }
        Ok(())
    }

    // Freeze at the actual pause edge, even during SCK calls or retry sleeps.
    pub(crate) fn set_paused(&self, tx: &VideoTx, paused: bool) {
        let mut recovery = self.recovery();
        let now = Instant::now();
        if paused { recovery.pause(now); } else { recovery.resume(now); }
        tx.paused.store(paused, Ordering::Release);
    }

    pub(crate) fn limit(&self, wait: Duration) -> Duration {
        self.recovery().limit(wait)
    }

    fn wait_paused(&self, tx: &VideoTx, generation: u64, cap: Option<&Capture>,
        awake: &mut Option<crate::power::DisplayAwakeGuard>) -> Result<bool> {
        let paused = tx.is_paused();
        sync_display_awake(awake, !paused, crate::power::DisplayAwakeGuard::enter);
        if !paused { return Ok(false); }
        if let Some(cap) = cap { cap.check_running()?; }
        crate::macsck::ensure_permission()?;
        let _ = self.pause_wake.1.wait_timeout_while(self.recovery(), Duration::from_millis(180), |_| {
            tx.is_paused() && !self.stop.load(Ordering::Relaxed) && self.output.permits(generation)
                && !cap.is_some_and(Capture::stopped)
        });
        Ok(true)
    }
}


/// Keeps the Mac and its display awake and the process out of App Nap while
/// someone is connected.
pub(crate) struct StreamingBoost {
    _activity: Option<objc2::rc::Retained<objc2::runtime::NSObject>>,
}

impl StreamingBoost {
    pub(crate) fn enter() -> Self {
        use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
        let opts = NSActivityOptions::UserInitiated | NSActivityOptions::LatencyCritical | NSActivityOptions::IdleDisplaySleepDisabled;
        let reason = NSString::from_str("remote control session");
        let token = NSProcessInfo::processInfo().beginActivityWithOptions_reason(opts, &reason);
        let token: objc2::rc::Retained<objc2::runtime::NSObject> = unsafe { objc2::rc::Retained::cast_unchecked(token) };
        StreamingBoost { _activity: Some(token) }
    }
}

impl Drop for StreamingBoost {
    fn drop(&mut self) {
        if let Some(t) = self._activity.take() {
            unsafe {
                let t: objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>> =
                    objc2::rc::Retained::cast_unchecked(t);
                objc2_foundation::NSProcessInfo::processInfo().endActivity(&t);
            }
        }
    }
}

const CAPTURE_BUDGET: Duration = Duration::from_secs(8);
const WAKE_BUDGET: Duration = Duration::from_secs(15);
const WAKE_RETRY: Duration = Duration::from_secs(3);
const WAKE_HINT_GRACE: Duration = Duration::from_millis(3500);
const MANUAL_WAKE_GRACE: Duration = Duration::from_secs(2);

/// One budget for all attempts to obtain the next usable output. A static
/// picture has no deadline once its first encoded frame entered the queue.
#[derive(Default)]
pub(crate) struct Recovery {
    generation: u64,
    deadline: Option<Instant>,
    next_wake: Option<Instant>,
    paused_at: Option<Instant>,
    streamed: bool,
    first_wake: Option<Instant>,
    retried_wake: bool,
    pending_since: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RetryReason { Empty, Pending, Sleeping, Unconfirmed }

impl RetryReason {
    fn from_error(e: &anyhow::Error, asleep: impl FnOnce() -> bool) -> Option<Self> {
        use crate::monitors::{DisplayPending, DisplayQueryFailed, NoDisplay};
        if e.is::<NoDisplay>() { Some(Self::Empty) }
        else if e.is::<DisplayPending>() { Some(Self::Pending) }
        else if e.is::<DisplayQueryFailed>() { Some(Self::Unconfirmed) }
        else if crate::macsck::cause(e) == Cause::Topology {
            Some(if asleep() { Self::Sleeping } else { Self::Unconfirmed })
        } else { None }
    }
}

impl Recovery {
    fn pause(&mut self, now: Instant) {
        self.paused_at.get_or_insert(now);
    }

    fn resume(&mut self, now: Instant) {
        if let Some(start) = self.paused_at.take() && let Some(d) = &mut self.deadline {
            let paused = now.saturating_duration_since(start);
            *d += paused;
            if let Some(first) = &mut self.first_wake { *first += paused; }
            if let Some(first) = &mut self.pending_since { *first += paused; }
        }
    }

    fn begin(&mut self, generation: u64, now: Instant) -> Instant {
        if self.generation != generation {
            *self = Self { generation, paused_at: self.paused_at, next_wake: self.next_wake, ..Default::default() };
        }
        *self.deadline.get_or_insert(self.paused_at.unwrap_or(now) + CAPTURE_BUDGET)
    }

    fn request_wake(&mut self, now: Instant, needed: bool) -> bool {
        if !needed || self.paused_at.is_some() || self.deadline.is_none_or(|at| now >= at) {
            return false;
        }
        if let Some(first) = self.first_wake {
            if self.retried_wake || now.saturating_duration_since(first) < WAKE_RETRY { return false; }
            self.retried_wake = true;
        } else {
            // A late wake adds only the difference, not another full budget.
            self.first_wake = Some(now);
            if let Some(at) = &mut self.deadline { *at += WAKE_BUDGET - CAPTURE_BUDGET; }
        }
        true
    }

    fn first_frame_wake(&mut self, now: Instant, automatic: bool, asleep: bool) -> bool {
        if self.next_wake.is_some_and(|at| now < at) || !self.request_wake(now, automatic && asleep) {
            return false;
        }
        self.next_wake = Some(now + Duration::from_millis(2500));
        true
    }

    fn show_no_display(&self, now: Instant, empty: bool) -> bool {
        empty && self.first_wake.is_none_or(|at| now.saturating_duration_since(at) >= WAKE_HINT_GRACE)
    }

    // A pending display is not a confirmed empty desktop. Offer manual wake
    // only after sustained evidence, without extending the capture deadline.
    fn manual_wake_due(&mut self, now: Instant, pending: bool, automatic: bool) -> bool {
        if !pending {
            self.pending_since = None;
            return false;
        }
        let first = *self.pending_since.get_or_insert(now);
        !automatic && now.saturating_duration_since(first) >= MANUAL_WAKE_GRACE
    }

    fn retry_delay(&self, now: Instant) -> Duration {
        match self.first_wake {
            None => Duration::from_millis(180),
            Some(t) if now.saturating_duration_since(t) < Duration::from_secs(1) => Duration::from_millis(200),
            Some(_) => Duration::from_millis(400),
        }
    }

    fn retry(&mut self, generation: u64, no_display: bool, now: Instant) -> Result<()> {
        if no_display {
            // No capture can make progress until a display returns. The next
            // open gets a fresh budget; pending queries alone never renew it.
            self.deadline = None;
            self.first_wake = None;
            self.retried_wake = false;
            self.next_wake = None;
            self.pending_since = None;
            return Ok(());
        }
        self.begin(generation, now);
        self.check(now)
    }

    // Returns (submit automatic wake, show viewer hint).
    fn on_retry(&mut self, generation: u64, now: Instant, reason: RetryReason, automatic: bool) -> Result<(bool, bool)> {
        let empty = reason == RetryReason::Empty;
        self.retry(generation, empty, now)?;
        let wake = self.request_wake(now, automatic && matches!(reason, RetryReason::Pending | RetryReason::Sleeping));
        let manual = self.manual_wake_due(now, reason == RetryReason::Pending, automatic);
        Ok((wake, manual || self.show_no_display(now, empty)))
    }

    fn reconfigured(&mut self, invalidated: bool, now: Instant) {
        if invalidated { self.begin(self.generation, now); }
    }

    fn check(&self, now: Instant) -> Result<()> {
        if self.deadline.is_some_and(|d| self.paused_at.unwrap_or(now) >= d) {
            return Err(anyhow!("no accepted frame before capture deadline"));
        }
        Ok(())
    }

    fn limit(&self, wait: Duration) -> Duration {
        if self.paused_at.is_some() { return wait; }
        self.deadline.map_or(wait, |d| d.saturating_duration_since(Instant::now()).min(wait))
    }

    fn submitted(&mut self, outcome: SubmitOutcome) -> Option<u32> {
        let SubmitOutcome::Accepted(frame) = outcome else { return None; };
        self.streamed = true;
        self.deadline = None;
        self.first_wake = None;
        self.retried_wake = false;
        self.pending_since = None;
        Some(frame)
    }

    fn failure(&self, e: anyhow::Error) -> anyhow::Error {
        if e.is::<crate::monitors::DisplayUnavailable>() || e.is::<CaptureFailed>() { return e; }
        let reason = match (self.streamed, crate::macsck::cause(&e)) {
            (false, Cause::Permission) => "Screen recording permission denied",
            (true, Cause::Permission) => "Screen recording permission revoked",
            (false, Cause::Stopped) => "Screen capture stopped before the first frame",
            (true, Cause::Stopped) => "Screen capture stopped by user or system",
            (false, _) => "Video capture could not start",
            (true, _) => "Video capture interrupted",
        };
        e.context(CaptureFailed(reason))
    }
}

#[test]
fn rejected_frames_and_retries_share_a_deadline_until_accepted() {
    let mut r = Recovery::default();
    let start = Instant::now();
    let deadline = r.begin(0, start);
    assert_eq!(r.submitted(SubmitOutcome::Rejected), None);
    assert_eq!(r.begin(0, start + Duration::from_secs(3)), deadline);
    assert!(r.check(deadline).is_err());
    assert_eq!(r.failure(anyhow!("error")).to_string(), "Video capture could not start");
    assert_eq!(r.submitted(SubmitOutcome::Accepted(7)), Some(7));
    assert!(r.check(deadline + Duration::from_secs(90)).is_ok());
    r.begin(0, deadline);
    assert_eq!(r.failure(anyhow!("error")).to_string(), "Video capture interrupted");
    r.begin(2, deadline);
    assert!(!r.streamed);
}

#[test]
fn no_display_waits_indefinitely_but_pending_queries_share_the_next_deadline() {
    let mut r = Recovery::default();
    let start = Instant::now();
    let at = |s| start + Duration::from_secs(s);
    r.begin(0, start);
    r.retry(0, true, at(8)).unwrap();
    assert!(r.check(at(90)).is_ok());
    r.begin(0, at(90));
    r.retry(0, true, at(91)).unwrap();
    r.retry(0, false, at(180)).unwrap();
    assert!(r.retry(0, false, at(187)).is_ok());
    assert!(r.retry(0, false, at(188)).is_err());
}

#[test]
fn capture_error_dispatch_resets_headless_only_and_preserves_query_budget() {
    use crate::monitors::{DisplayPending, DisplayQueryFailed, NoDisplay};
    let t = Instant::now();
    let at = |s| t + Duration::from_secs(s);
    let classify = |err: anyhow::Error| RetryReason::from_error(&err, || panic!("unexpected wake probe")).unwrap();
    let empty = classify(NoDisplay.into());
    let pending = classify(DisplayPending.into());
    let query = classify(anyhow!("CGGetActiveDisplayList failed").context(DisplayQueryFailed));
    assert!(RetryReason::from_error(&anyhow!("system error"), || unreachable!()).is_none());

    let mut r = Recovery::default();
    r.begin(4, t);
    assert_eq!(r.on_retry(4, at(1), pending, true).unwrap(), (true, false));
    assert_eq!(r.on_retry(4, at(4), pending, true).unwrap(), (true, false));
    for s in [5, 16, 90] {
        r.begin(4, at(s)); // run() starts a new open after each headless wait.
        assert_eq!(r.on_retry(4, at(s), empty, true).unwrap(), (false, true));
        assert!(r.deadline.is_none());
    }
    assert_eq!(r.begin(4, at(91)), at(99));
    assert_eq!(r.on_retry(4, at(92), query, true).unwrap(), (false, false));
    assert_eq!(r.deadline, Some(at(99)));
    assert!(r.check(at(93)).is_ok());
    assert_eq!(r.submitted(SubmitOutcome::Accepted(1)), Some(1));
    // A query failure after streaming starts a bounded attempt, not a new
    // budget on each failed recheck. Nor does it carry over the empty hint.
    assert_eq!(r.on_retry(4, at(100), query, true).unwrap(), (false, false));
    assert_eq!(r.on_retry(4, at(107), query, true).unwrap(), (false, false));
    assert!(r.on_retry(4, at(108), query, true).is_err());

    assert_eq!(r.on_retry(4, at(109), empty, true).unwrap(), (false, true));
    assert_eq!(r.on_retry(4, at(110), pending, true).unwrap(), (true, false));
    assert_eq!(r.deadline, Some(at(125)));
    assert!(r.on_retry(4, at(125), pending, true).is_err());
}

#[test]
fn first_frame_wake_and_outer_retries_share_one_deadline() {
    let t = Instant::now();
    let ms = |n| t + Duration::from_millis(n);
    let mut r = Recovery::default();
    r.begin(0, t);
    assert!(!r.first_frame_wake(ms(500), true, false));
    assert!(!r.first_frame_wake(ms(500), false, true));
    assert_eq!(r.deadline, Some(ms(8000)));
    assert!(r.check(ms(8000)).is_err());
    assert!(!r.first_frame_wake(ms(8000), true, true));

    for outer_first in [false, true] {
        let mut r = Recovery::default();
        r.begin(0, t);
        if outer_first {
            assert_eq!(r.on_retry(0, ms(500), RetryReason::Pending, true).unwrap(), (true, false));
            assert!(r.first_frame_wake(ms(3500), true, true));
        } else {
            assert!(r.first_frame_wake(ms(500), true, true));
            assert_eq!(r.on_retry(0, ms(3500), RetryReason::Pending, true).unwrap(), (true, false));
        }
        assert_eq!(r.deadline, Some(ms(15000)));
        assert!(r.check(ms(9000)).is_ok());
        assert!(!r.first_frame_wake(ms(9000), true, true));
        assert!(r.check(ms(15000)).is_err());
    }

    let mut r = Recovery::default();
    r.begin(0, t);
    assert!(r.first_frame_wake(ms(500), true, true));
    assert!(r.check(ms(9000)).is_ok());
    assert_eq!(r.submitted(SubmitOutcome::Accepted(7)), Some(7));
    assert!(r.check(ms(15000)).is_ok());
}

#[test]
fn pause_preserves_the_remaining_time_across_retries_and_resizes() {
    let mut r = Recovery::default();
    let t = Instant::now();
    let at = |s| t + Duration::from_secs(s);
    r.begin(2, t);
    r.pause(at(3));
    r.pause(at(5));
    assert!(r.check(at(20)).is_ok());
    r.resume(at(20));
    r.resume(at(21));
    assert_eq!(r.begin(2, at(22)), at(25));
    assert!(r.check(at(25)).is_err());
    r.submitted(SubmitOutcome::Accepted(1));
    r.reconfigured(false, at(26));
    assert!(r.deadline.is_none());
    r.reconfigured(true, at(27));
    r.reconfigured(true, at(30));
    r.submitted(SubmitOutcome::Rejected);
    assert_eq!(r.deadline, Some(at(35)));
    r.submitted(SubmitOutcome::Accepted(2));
    assert!(r.deadline.is_none());
}

#[test]
fn wake_retries_share_a_bounded_budget_and_delay_only_the_empty_hint() {
    let mut r = Recovery::default();
    let t = Instant::now();
    let ms = |n| t + Duration::from_millis(n);
    assert_eq!(r.begin(2, t), ms(8000));
    assert!(!r.request_wake(ms(500), false));
    assert!(r.show_no_display(ms(500), true));
    assert!(r.request_wake(ms(1000), true));
    assert_eq!(r.begin(2, ms(1100)), ms(15000));
    assert_eq!(r.retry_delay(ms(1100)), Duration::from_millis(200));
    assert_eq!(r.retry_delay(ms(2100)), Duration::from_millis(400));
    assert!(!r.request_wake(ms(3999), true));
    assert!(r.request_wake(ms(4000), true));
    assert!(!r.show_no_display(ms(4499), true));
    assert!(r.show_no_display(ms(4500), true));
    assert!(!r.show_no_display(ms(4500), false));
    r.submitted(SubmitOutcome::Rejected);
    assert!(!r.request_wake(ms(10000), true));
    assert!(r.check(ms(15000)).is_err());
    r.submitted(SubmitOutcome::Accepted(4));
    assert_eq!(r.begin(2, ms(16000)), ms(24000));
    assert!(r.request_wake(ms(16000), true));
    assert_eq!(r.begin(3, ms(17000)), ms(25000));
    assert!(r.show_no_display(ms(17000), true));
    assert!(!r.request_wake(ms(25000), true));
}

#[test]
fn pause_freezes_wake_spacing_grace_and_deadline_together() {
    let mut r = Recovery::default();
    let t = Instant::now();
    let at = |s| t + Duration::from_secs(s);
    r.begin(1, t);
    assert!(r.request_wake(t, true));
    r.pause(at(1));
    assert!(!r.request_wake(at(4), true));
    r.resume(at(21));
    assert_eq!(r.begin(1, at(21)), at(35));
    assert!(!r.request_wake(at(22), true));
    assert!(r.request_wake(at(23), true));
    assert!(!r.show_no_display(at(23), true));
    assert!(r.show_no_display(at(24), true));
}

#[test]
fn manual_wake_hint_needs_two_active_seconds_and_resets_on_recovery() {
    let mut r = Recovery::default();
    let t = Instant::now();
    let ms = |n| t + Duration::from_millis(n);
    r.begin(1, t);
    assert!(!r.manual_wake_due(t, true, false));
    r.pause(ms(1000));
    r.resume(ms(11000));
    assert!(!r.manual_wake_due(ms(11999), true, false));
    assert!(r.manual_wake_due(ms(12000), true, false));
    assert_eq!(r.deadline, Some(ms(18000)));
    assert!(!r.manual_wake_due(ms(12001), true, true));
    assert!(!r.manual_wake_due(ms(12002), false, false));
    assert!(!r.manual_wake_due(ms(12003), true, false));
    assert!(r.manual_wake_due(ms(14003), true, false));
    r.submitted(SubmitOutcome::Accepted(1));
    assert!(!r.manual_wake_due(ms(15000), true, false));
    r.begin(2, ms(17000));
    assert!(!r.manual_wake_due(ms(17000), true, false));
}

// The capture thread owns one lease across reconfigurations. Release it
// before any paused wait, including the inner frame loop.
fn sync_display_awake<T>(lease: &mut Option<T>, active: bool, enter: impl FnOnce() -> T) {
    if active {
        lease.get_or_insert_with(enter);
    } else {
        *lease = None;
    }
}

#[test]
fn display_awake_lease_is_dropped_on_pause_and_reentered_once_on_resume() {
    let token = std::rc::Rc::new(());
    let mut lease = None;
    let mut enters = 0;
    for active in [false, true, true, false, false, true, true] {
        sync_display_awake(&mut lease, active, || { enters += 1; token.clone() });
        assert_eq!(std::rc::Rc::strong_count(&token), if active { 2 } else { 1 });
    }
    assert_eq!(enters, 2);
    drop(lease);
    assert_eq!(std::rc::Rc::strong_count(&token), 1);
}

type Notifications = UnboundedSender<(u64, Option<u64>, Msg)>;

/// Runs until stopped or this authorized source cannot be confirmed.
pub fn run(cfg: PipeConfig, tx: Arc<VideoTx>, sh: Arc<PipeShared>, info: Notifications) -> Result<()> {
    let _boost = StreamingBoost::enter();
    let _wlan = crate::wlan::LowLatency::enter();
    let mut awake = None;
    let mut quirks = Quirks::default();
    let mut auto = AutoSize::default();
    while !sh.stop.load(Ordering::Relaxed) {
        let generation = sh.output.generation();
        if !sh.output.permits(generation) {
            awake = None;
            let (lock, cv) = &sh.pause_wake;
            let _ = cv.wait_timeout_while(lock.lock().unwrap(), Duration::from_millis(180), |_| {
                sh.output.generation() == generation && !sh.output.permits(generation)
                    && !sh.stop.load(Ordering::Relaxed)
            });
            continue;
        }
        if sh.wait_paused(&tx, generation, None, &mut awake).map_err(|e| sh.recovery().failure(e))? { continue; }
        sh.recovery().begin(generation, Instant::now());
        let result = run_once(cfg, &tx, &sh, &info, &mut quirks, &mut auto, generation, &mut awake);
        crate::monitors::invalidate(&sh.monitors);
        if sh.stop.load(Ordering::Relaxed) { break; }
        let Err(e) = result else { continue };
        let cause = crate::macsck::cause(&e);
        if matches!(cause, Cause::Permission | Cause::Stopped) {
            return Err(sh.recovery().failure(e));
        }
        if !sh.output.permits(generation) { continue; }
        crate::macsck::ensure_permission().map_err(|e| sh.recovery().failure(e))?;
        if sh.target_window.load(Ordering::Acquire) != 0 { return Err(sh.recovery().failure(e)); }
        // Query errors from open and both source rechecks retry without
        // treating missing evidence as permission to wake or publish a hint.
        let Some(reason) = RetryReason::from_error(&e, ||
            crate::power::wake_on_connect() && crate::monitors::all_displays_asleep())
        else { return Err(sh.recovery().failure(e)); };
        let mut recovery = sh.recovery();
        if tx.is_paused() || !sh.output.permits(generation) || sh.stop.load(Ordering::Acquire) { continue; }
        let now = Instant::now();
        let Ok((wake, hint)) = recovery.on_retry(generation, now, reason, crate::power::wake_on_connect())
        else { return Err(recovery.failure(e)); };
        sh.no_display.store(hint, Ordering::Release);
        if wake {
            crate::power::wake_display_for(Duration::from_secs(10));
        }
        let wait = recovery.limit(recovery.retry_delay(now));
        let _ = sh.pause_wake.1.wait_timeout_while(recovery, wait, |_| {
            !tx.is_paused() && sh.output.permits(generation) && !sh.stop.load(Ordering::Relaxed)
        });
    }
    Ok(())
}

#[derive(Default)]
struct Quirks {
    /// The HEVC encoder failed: H.264 for the rest of the session.
    no_hevc: bool,
    /// HEVC 4:4:4 failed or came out 4:2:0: not offered again this session.
    no_444: bool,
}

/// This Mac's encoder makes HEVC 4:4:4 (Apple silicon does, in hardware).
fn can_encode_444() -> bool {
    static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CAN.get_or_init(|| {
        let opts = EncOptions { codec: Codec::Hevc, yuv444: true, ..Default::default() };
        let r = Encoder::new(640, 360, 30, 2_000_000, opts);
        if let Err(e) = &r {
            log!("no HEVC 4:4:4 here: {e:#}");
        }
        r.is_ok()
    })
}

/// Pixels per point of a display.
fn display_scale(d: u32) -> f64 {
    let b = macsys::display_bounds(d);
    let (pw, _) = macsys::display_pixels(d);
    if b.width() > 0 { pw as f64 / b.width() as f64 } else { 1.0 }
}

#[allow(clippy::too_many_arguments)]
fn run_once(
    cfg: PipeConfig,
    tx: &VideoTx,
    sh: &PipeShared,
    info: &Notifications,
    quirks: &mut Quirks,
    auto: &mut AutoSize,
    generation: u64,
    awake: &mut Option<crate::power::DisplayAwakeGuard>,
) -> Result<()> {
    crate::macsck::ensure_permission()?;
    sh.recovery().check(Instant::now())?;
    let mut source = crate::monitors::open(&sh.monitors, |_screen| {
        if sh.stop.load(Ordering::Acquire) || !sh.output.permits(generation) {
            return Err(anyhow!("stopped"));
        }
        crate::macsck::ensure_permission()?;
        sh.recovery().check(Instant::now())
    })?;
    let display = source.display;
    let mut rect = source.rect;
    sh.target_window_changed.store(false, Ordering::Release);
    let scale = display_scale(display);
    let mut target = Target::Display(display);
    let (mut cw, mut ch) = macsys::display_pixels(display);
    let window = sh.target_window.load(Ordering::Acquire);
    if window != 0 {
        match crate::winlist::window_rect_matching_size(window, 0, 0) {
            Some(r) if crate::winlist::is_window_capturable(window) => {
                rect = r;
                target = Target::Window(window as u32);
                cw = ((r.width() as f64 * scale).round() as u32).max(2);
                ch = ((r.height() as f64 * scale).round() as u32).max(2);
                log!("streaming single window {window} ({cw}x{ch})");
            }
            _ => return Err(crate::monitors::DisplayUnavailable.into()),
        }
    }
    let mut cap: Option<Capture> = None;
    while !sh.stop.load(Ordering::Relaxed) && sh.output.permits(generation) {
        if sh.wait_paused(tx, generation, cap.as_ref(), awake)? { continue; }
        sh.recovery().check(Instant::now())?;
        if let Next::Capture = stream(cfg, tx, sh, info, quirks, auto, &mut cap, &target,
            (cw, ch), generation, &mut source, &mut rect, awake)? {
            break;
        }
    }
    Ok(())
}

fn new_encoder(w: u32, h: u32, fps: u32, cfg: &PipeConfig, quirks: &mut Quirks, bitrate: u32, yuv444: bool) -> Result<Encoder> {
    if yuv444 && cfg.hevc && !quirks.no_hevc && !quirks.no_444 {
        match Encoder::new(w, h, fps, bitrate, EncOptions { codec: Codec::Hevc, yuv444: true, ..cfg.enc }) {
            Ok(e) => return Ok(e),
            Err(e) => {
                log!("{e:#}; using 4:2:0");
                quirks.no_444 = true;
            }
        }
    }
    if cfg.hevc && !quirks.no_hevc {
        match Encoder::new(w, h, fps, bitrate, EncOptions { codec: Codec::Hevc, ..cfg.enc }) {
            Ok(e) => return Ok(e),
            Err(e) => {
                log!("{e:#}; using H.264");
                quirks.no_hevc = true;
            }
        }
    }
    Encoder::new(w, h, fps, bitrate, EncOptions { codec: Codec::H264, ..cfg.enc })
}

/// Streams one picture until something asks for another one.
#[allow(clippy::too_many_arguments)]
fn stream(
    cfg: PipeConfig,
    tx: &VideoTx,
    sh: &PipeShared,
    info: &Notifications,
    quirks: &mut Quirks,
    auto: &mut AutoSize,
    cap_slot: &mut Option<Capture>,
    target: &Target,
    (cw, ch): (u32, u32),
    generation: u64,
    source: &mut crate::monitors::Source,
    rect: &mut Rect,
    awake: &mut Option<crate::power::DisplayAwakeGuard>,
) -> Result<Next> {
    let quality = {
        let g = sh.quality.lock().unwrap();
        sh.quality_changed.store(false, Ordering::Release);
        *g
    };
    let pref = *sh.codec.lock().unwrap();
    let (hevc, viewer444) = pref.allowed(cfg.hevc, cfg.viewer444);
    let cfg = PipeConfig { hevc, viewer444, ..cfg };
    let quality = normalize_quality_orientation(quality, cw, ch);
    let full = picture_size(cw, ch, &quality, cfg.max_width);
    let refresh = source.refresh_hz();
    let full_fps = stream_fps(&quality, &cfg, refresh);
    let max_bps = stream_bps(&quality, &cfg, full.0, full.1, full_fps);
    let ((w, h), requested_fps) = auto.pick(quality, full, full_fps);
    tx.configure(requested_fps, max_bps as f64);
    let start_bps = (tx.bitrate() as u32).clamp(1_000_000, max_bps);
    let can444 = cfg.viewer444 && cfg.hevc && !quirks.no_hevc && !quirks.no_444 && can_encode_444();
    let mut enc = new_encoder(w, h, requested_fps, &cfg, quirks, start_bps, can444 && quality.yuv444)?;
    let fps = enc.fps;
    if fps != requested_fps {
        tx.configure(fps, max_bps as f64);
    }
    let can444 = can444 && !quirks.no_444;
    let want = Config { width: w, height: h, fps, bgra: enc.yuv444 };
    let mut checked_444 = !enc.yuv444;
    let setup_t0 = Instant::now();
    match cap_slot {
        Some(c) => {
            let invalidated = c.reconfigure(want, sh)?;
            sh.recovery().reconfigured(invalidated, Instant::now());
        }
        None => {
            let t = match target {
                Target::Display(d) => Target::Display(*d),
                Target::Window(id) => Target::Window(*id),
            };
            *cap_slot = Some(Capture::start_until(t, want, sh)?);
        }
    }
    let cap = cap_slot.as_mut().expect("capture started above");
    log!(
        "capturing {cw}x{ch} at {refresh} Hz with ScreenCaptureKit, encoding {w}x{h} at up to {fps} fps and {:.1} Mbps with {} ({quality:?}; setup {} ms)",
        max_bps as f64 / 1e6,
        enc.name,
        setup_t0.elapsed().as_millis()
    );
    let info_msg = |enc: &Encoder| Msg::Info {
        width: w as u16,
        height: h as u16,
        encoder: enc.name.clone(),
        streaming: Streaming {
            fps: fps.min(255) as u8,
            max_kbps: max_bps / 1000,
            can444,
            yuv444: enc.yuv444,
            // No pop-out windows, private display switching or native touch on a Mac host.
            detached_display_supported: false,
            private_primary_switch: false,
            multi_touch_supported: false,
            host_mac: true,
        },
    };
    let mut sent_info = false;
    sh.want_key.store(true, Ordering::Relaxed);

    let mut cur_pace_fps = effective_pace_fps(fps, sh.throttle_fps.load(Ordering::Relaxed));
    let mut pace = Pace::new(cur_pace_fps, refresh);
    let mut pending: Option<u64> = None;
    let mut have_image = cap.last.is_some();
    let stream_start = Instant::now();
    let mut wake_checked = false;
    let mut refine_until: Option<Instant> = None;
    let mut tiny_run = 0u32;
    let mut refining = false;
    let mut refine_next: Option<Instant> = None;
    let mut refined = (0u32, 0usize, Instant::now());
    let mut due: Option<Instant> = None;
    let mut last_new_frame = Instant::now();
    let mut last_change = Instant::now();
    let mut frames = 0u64;
    let mut checked = Instant::now();
    let cover_gen = crate::privacy::cover_gen();
    while !sh.stop.load(Ordering::Relaxed) {
        cap.check_running()?;
        if !sh.output.permits(generation) {
            return Ok(Next::Capture);
        }
        if sh.wait_paused(tx, generation, Some(cap), awake)? {
            pending = None;
            refine_until = None;
            due = None;
            continue;
        }
        sh.recovery().check(Instant::now())?;
        if crate::monitors::switch_pending(&sh.monitors) {
            return Ok(Next::Capture);
        }
        if sh.target_window_changed.swap(false, Ordering::AcqRel) {
            log!("switching capture target (single-window / full-display)");
            return Ok(Next::Capture);
        }
        if sh.quality_changed.load(Ordering::Acquire) {
            log!("the viewer chose another picture");
            return Ok(Next::Picture);
        }
        let throttle = sh.throttle_fps.load(Ordering::Relaxed);
        let eff_fps = effective_pace_fps(fps, throttle);
        if eff_fps != cur_pace_fps {
            let restoring = eff_fps > cur_pace_fps;
            cur_pace_fps = eff_fps;
            pace = Pace::new(eff_fps, refresh);
            if restoring {
                due = None;
            }
        }
        if throttle == 0 && frames > 0 && auto.step(tx.bitrate(), max_bps as f64, Instant::now()) {
            return Ok(Next::Picture);
        }
        if checked.elapsed() >= Duration::from_millis(200) {
            checked = Instant::now();
            crate::macsck::ensure_permission()?;
            if source.should_reopen(false)? {
                return Ok(Next::Capture);
            }
            if crate::privacy::cover_gen() != cover_gen {
                log!("privacy screen cover changed: capturing again without it");
                return Ok(Next::Capture);
            }
            if let Target::Window(id) = target {
                let id = *id as u64;
                match crate::winlist::window_rect_matching_size(id, w, h) {
                    // A resized window needs a picture of the new shape.
                    Some(r) if (r.width(), r.height()) != (rect.width(), rect.height()) => {
                        return Ok(Next::Capture);
                    }
                    Some(r) => *rect = r,
                    None => return Err(crate::monitors::DisplayUnavailable.into()),
                }
            }
        }
        if throttle > 0 {
            refine_until = None;
        }
        if refine_until.is_some_and(|t| Instant::now() >= t) {
            log_refined(&refined, "time up");
            refine_until = None;
        }
        let since_new = last_new_frame.elapsed();
        let next_slot = || due.map_or(Duration::ZERO, |d| d.saturating_duration_since(Instant::now()));
        let refine_slot = || refine_next.map_or(Duration::ZERO, |d| d.saturating_duration_since(Instant::now()));
        let slot = if pending.is_some() { next_slot() } else { next_slot().max(refine_slot()) };
        let wait = capture_wait(pending.is_some(), refine_until.is_some(), since_new, slot);
        let wait = if throttle > 0 { wait.min(Duration::from_millis(50)) } else { wait };
        if cap.grab(sh.limit(wait))? {
            pending = Some(cap.last.as_ref().map_or_else(macsys::host_time_ns, |f| f.at_ns));
            have_image = true;
            last_new_frame = Instant::now();
            refining = false;
        } else if !have_image && !wake_checked && stream_start.elapsed() >= Duration::from_millis(500) {
            wake_checked = true;
            sh.wake_if_asleep(tx, generation)?;
        }
        if should_suppress_duplicate_keyframe(sent_info, sh.want_key.load(Ordering::Relaxed), tx.key_frame_queued()) {
            sh.want_key.store(false, Ordering::Relaxed);
            log!("a key frame was asked for while the last one is still on its way: not sending another");
        }
        if pending.is_none() && have_image && sh.want_key.load(Ordering::Relaxed) {
            pending = Some(macsys::host_time_ns());
            refining = false;
        }
        if pending.is_none()
            && have_image
            && refine_until.is_some()
            && last_new_frame.elapsed() >= REFINE_IDLE
            && refine_next.is_none_or(|t| Instant::now() >= t)
        {
            pending = Some(macsys::host_time_ns());
            refining = true;
        }
        let Some(shown_at) = pending else { continue };
        if due.is_some_and(|d| Instant::now() < d) {
            continue;
        }
        let Plan::Encode { chosen } = tx.plan() else {
            if refining {
                pending = None;
                refining = false;
                refine_next = Some(pace.next_refine(Instant::now()));
            }
            due = Some(pace.next(due, Instant::now()));
            continue;
        };
        if should_change(enc.bitrate, chosen, last_change.elapsed(), false) {
            enc.set_bitrate(chosen);
            last_change = Instant::now();
        }
        let Some(frame) = cap.last.as_ref() else {
            pending = None;
            have_image = false;
            continue;
        };
        due = Some(pace.next(due, Instant::now()));
        if refining {
            refine_next = Some(pace.next_refine(Instant::now()));
        }
        if sh.want_key.swap(false, Ordering::Relaxed) {
            enc.request_key();
        }
        if !sh.output.permits(generation) {
            return Ok(Next::Capture);
        }
        pending = None;
        let t_enc = Instant::now();
        let enc_start_ns = macsys::host_time_ns();
        let e = match enc.encode(frame.pixel_buffer(), sh.limit(ENCODE_TIMEOUT)) {
            Ok(Some(e)) => e,
            Ok(None) => {
                if !sent_info {
                    sh.want_key.store(true, Ordering::Relaxed);
                }
                continue;
            }
            Err(err) if enc.format == Codec::Hevc => {
                log!("HEVC encoder failed ({err:#}); using H.264 from now on");
                quirks.no_hevc = true;
                // Restart the picture so H.264 picks up 4:2:0 capture and any
                // Level 5.2 frame-rate clamp across tx, capture, info and pace.
                return Ok(Next::Picture);
            }
            Err(err) => return Err(anyhow!(err)),
        };
        let encoded_ns = macsys::host_time_ns();
        frames += 1;
        let encode_us = t_enc.elapsed().as_micros() as u32;
        let host_us = (encoded_ns.saturating_sub(shown_at) / 1000).min(u32::MAX as u64) as u32;
        let budget = (enc.bitrate as usize / 8 / fps as usize).max(1);
        if refining {
            tiny_run = if refine_done(e.data.len(), budget) { tiny_run + 1 } else { 0 };
            refined.0 += 1;
            refined.1 += e.data.len();
            if tiny_run >= refine_tiny_run(fps) {
                log_refined(&refined, "nothing left to add");
                refine_until = None;
            }
        } else if !refine_done(e.data.len(), budget) {
            if refine_until.is_none() {
                refined = (0, 0, Instant::now());
            }
            refine_until = Some(Instant::now() + REFINE);
            tiny_run = 0;
        }
        let hevc = enc.format == Codec::Hevc;
        if !checked_444 && e.key {
            // The encoder says 4:4:4 whatever it makes: look at what it made.
            checked_444 = true;
            match crate::encode::hevc_chroma_format(&e.data) {
                Some(3) => log!("HEVC 4:4:4 confirmed in the stream"),
                other => {
                    log!("asked for HEVC 4:4:4, got chroma format {other:?}: 4:2:0 from now on");
                    quirks.no_444 = true;
                    return Ok(Next::Picture);
                }
            }
        }
        let hdr = FrameHeader { key: e.key, hevc, yuv444: enc.yuv444, width: w as u16, height: h as u16, host_us };
        cap.check_running()?;
        if !sent_info && source.should_reopen(true)? { return Ok(Next::Capture); }
        if sh.stop.load(Ordering::Relaxed) || sh.target_window_changed.load(Ordering::Acquire)
            || crate::privacy::cover_gen() != cover_gen { return Ok(Next::Capture); }
        sh.recovery().check(Instant::now())?;
        let Some(outcome) = source.submit(sh, generation, *rect, ||
            tx.submit(generation, hdr, &e.data, budget, host_us, encode_us))
        else { return Ok(Next::Capture); };
        let Some(f) = sh.recovery().submitted(outcome) else {
            if !sent_info { sh.want_key.store(true, Ordering::Relaxed); }
            continue;
        };
        if !sent_info && let Some((rev, msg)) = crate::monitors::ready_message(&sh.monitors, generation) {
            // The viewer needs host_mac before it can accept a physical privacy roster.
            let _ = info.send((generation, Some(rev), info_msg(&enc)));
            let _ = info.send((generation, Some(rev), msg));
            sent_info = true;
        }
        if crate::trace::on() {
            crate::trace::mark(f, "update", Some(shown_at as i64));
            crate::trace::mark(f, "enc_start", Some(enc_start_ns as i64));
            crate::trace::mark(f, "encoded", Some(encoded_ns as i64));
            crate::trace::mark(f, "queued", None);
            crate::trace::value(f, "bytes", (e.data.len() + crate::proto::FRAME_HDR) as i64);
        }
    }
    Ok(Next::Capture)
}

fn should_suppress_duplicate_keyframe(sent_info: bool, want_key: bool, key_frame_queued: bool) -> bool {
    sent_info && want_key && key_frame_queued
}

#[cfg(test)]
mod tests {
    use super::should_suppress_duplicate_keyframe;

    #[test]
    fn duplicate_keyframe_suppression_requires_sent_info() {
        // Before the first frame/info for the current display is sent, a draining
        // keyframe from the previous display must not clear `want_key`.
        assert!(!should_suppress_duplicate_keyframe(false, true, true));
        assert!(!should_suppress_duplicate_keyframe(false, true, false));
        assert!(!should_suppress_duplicate_keyframe(false, false, true));

        // Once info has been sent for the current display, suppress duplicate
        // keyframe requests only when one is already queued.
        assert!(should_suppress_duplicate_keyframe(true, true, true));
        assert!(!should_suppress_duplicate_keyframe(true, true, false));
        assert!(!should_suppress_duplicate_keyframe(true, false, true));
        assert!(!should_suppress_duplicate_keyframe(true, false, false));
    }
}
