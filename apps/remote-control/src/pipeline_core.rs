//! Platform-neutral host video pipeline state, sizing, pacing, and quality
//! adaptation shared by Windows (`pipeline.rs`) and macOS (`mac/pipeline.rs`).

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{encode::EncOptions, log, proto::Quality};

#[derive(Clone, Copy)]
pub struct PipeConfig {
    /// Highest frame rate this host sends; the viewer chooses below it.
    pub max_fps: u32,
    /// Highest bitrate this host sends; `None`: what the viewer chose.
    pub max_bps: Option<u32>,
    /// 0 = encode at the display's size.
    pub max_width: u32,
    pub enc: EncOptions,
    /// Encode HEVC if this adapter has a hardware HEVC encoder (the viewer
    /// can decode it); H.264 otherwise or if it fails to start.
    pub hevc: bool,
    /// The viewer decodes and draws HEVC 4:4:4 (its 文字清晰 choice can be met).
    pub viewer444: bool,
}

#[cfg(windows)]
#[derive(Default)]
pub(crate) struct DisplayAbsence {
    since: Option<Instant>,
    confirmed: Option<Instant>,
}

#[cfg(windows)]
impl DisplayAbsence {
    // Only a fresh NoDisplay probe can confirm absence. A stalled probe cannot.
    pub(crate) fn observe(&mut self, absent: bool, now: Instant) -> bool {
        let old = self.confirmed;
        if absent {
            let start = *self.since.get_or_insert(now);
            if now.duration_since(start) >= Duration::from_secs(2) {
                self.confirmed = Some(start);
            }
        } else {
            *self = Self::default();
        }
        old != self.confirmed
    }

    pub(crate) fn ticket(&self) -> Option<Instant> {
        self.confirmed
    }
}

#[cfg(all(test, windows))]
#[test]
fn absence_requires_continuous_probes_and_expires_old_tickets() {
    let mut state = DisplayAbsence::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    for ms in [0, 100, 500, 1500, 1999] {
        assert!(!state.observe(true, at(ms)));
        assert_eq!(state.ticket(), None);
    }
    state.observe(false, at(2000));
    assert!(!state.observe(true, at(2100)));
    assert!(!state.observe(true, at(3600)));
    assert!(state.observe(true, at(4100)));
    let old = state.ticket().unwrap();
    assert!(!state.observe(true, at(4600)));
    assert!(state.observe(false, at(4700)));
    assert_eq!(state.ticket(), None);
    state.observe(true, at(4800));
    assert!(state.observe(true, at(6800)));
    assert_ne!(state.ticket(), Some(old));
}

pub struct PipeShared {
    #[cfg(windows)]
    pub(crate) absence: Mutex<DisplayAbsence>,
    #[cfg(windows)]
    pub(crate) hint_changed: tokio::sync::Notify,
    #[cfg(windows)]
    pub(crate) read_only: bool,
    pub output: Arc<crate::video_tx::OutputFence>,
    /// Serializes background display restoration with interactive display operations so
    /// `during_private_display_change` never makes `display_op_worker` see an odd generation.
    pub(crate) display_op_lock: tokio::sync::Mutex<()>,
    #[cfg(windows)]
    pub(crate) privacy: Option<crate::privacy::PrivacyController>,
    #[cfg(windows)]
    pub(crate) allow_privacy: bool,
    pub want_key: Arc<AtomicBool>,
    pub stop: AtomicBool,
    /// The captured display in desktop pixels, for mapping input.
    #[cfg(windows)]
    pub display: Mutex<windows::Win32::Foundation::RECT>,
    #[cfg(target_os = "macos")]
    pub display: Mutex<crate::macsys::Rect>,
    /// Which display to capture.
    pub monitors: crate::monitors::Selection,
    /// The desktop has no display (a laptop with its lid closed): nothing to capture.
    pub no_display: AtomicBool,
    /// What the viewer wants the picture to be, and whether that changed
    /// since the capture loop last started.
    pub quality: Mutex<Quality>,
    pub quality_changed: AtomicBool,
    pub(crate) codec: Mutex<crate::video_tx::CodecPreference>,
    /// Optional lightweight capture FPS cap from `Msg::Throttle` (`0` = full
    /// chosen fps, `>0` = throttle pacing without rebuilding the encoder).
    pub throttle_fps: AtomicU8,
    /// The viewer is in the background (`Msg::Throttle` with `THROTTLE_AWAY`):
    /// the picture pauses as for a public relay (`host::watch_path`).
    pub viewer_away: AtomicBool,
    /// Optional single-window exclusive capture HWND (`0` = stream full monitor).
    pub target_window: AtomicU64,
    pub target_window_changed: AtomicBool,
    /// Session start timestamp + last controller pointer-injection timestamp (ms since epoch),
    /// so `cursor::watch` can distinguish host-local mouse motion from controller-driven moves.
    pub session_epoch: Instant,
    pub last_inject_ms: AtomicU64,
    /// On-demand window-watcher mode (`proto::WIN_WATCH_*`), woken immediately on change/stop.
    pub win_watch_mode: AtomicU8,
    pub win_watch_wake: (Mutex<u64>, std::sync::Condvar),
    #[cfg(windows)]
    pub pause_wake: (Mutex<u64>, std::sync::Condvar),
    #[cfg(target_os = "macos")]
    pub(crate) pause_wake: (Mutex<crate::pipeline::Recovery>, std::sync::Condvar),
}

impl Default for PipeShared {
    fn default() -> Self {
        Self {
            #[cfg(windows)]
            read_only: true,
            output: Default::default(),
            display_op_lock: tokio::sync::Mutex::new(()),
            #[cfg(windows)]
            privacy: None,
            #[cfg(windows)]
            allow_privacy: false,
            want_key: Arc::new(AtomicBool::new(false)),
            stop: AtomicBool::new(false),
            display: Mutex::default(),
            monitors: crate::monitors::Selection::default(),
            no_display: AtomicBool::new(false),
            #[cfg(windows)]
            absence: Mutex::default(),
            #[cfg(windows)]
            hint_changed: tokio::sync::Notify::new(),
            quality: Mutex::new(Quality::default()),
            quality_changed: AtomicBool::new(false),
            codec: Mutex::default(),
            throttle_fps: AtomicU8::new(0),
            viewer_away: AtomicBool::new(false),
            target_window: AtomicU64::new(0),
            target_window_changed: AtomicBool::new(false),
            session_epoch: Instant::now(),
            last_inject_ms: AtomicU64::new(0),
            win_watch_mode: AtomicU8::new(crate::proto::WIN_WATCH_FULL),
            win_watch_wake: (Mutex::new(0), std::sync::Condvar::new()),
            #[cfg(windows)]
            pause_wake: (Mutex::new(0), std::sync::Condvar::new()),
            #[cfg(target_os = "macos")]
            pause_wake: Default::default(),
        }
    }
}

impl PipeShared {
    pub(crate) fn set_codec(&self, hevc: bool, yuv444: bool, epoch: u32) {
        if self.codec.lock().unwrap().update(hevc, yuv444, epoch) {
            self.quality_changed.store(true, Ordering::Release);
            self.notify_wake();
        }
    }

    pub fn mark_pointer_inject(&self) {
        let ms = self.session_epoch.elapsed().as_millis() as u64;
        self.last_inject_ms.store(ms.max(1), Ordering::Relaxed);
    }

    pub fn set_win_watch_mode(&self, mode: u8) {
        self.win_watch_mode.store(mode, Ordering::Relaxed);
        self.wake_win_watch();
    }

    pub fn wake_win_watch(&self) {
        let (lock, cv) = &self.win_watch_wake;
        let mut seq = lock.lock().unwrap();
        *seq = seq.wrapping_add(1);
        cv.notify_all();
    }

    /// Wakes the capture loop out of a paused picture (see `stream`).
    pub fn notify_wake(&self) {
        #[cfg(windows)]
        {
            let (lock, cv) = &self.pause_wake;
            let mut seq = lock.lock().unwrap();
            *seq = seq.wrapping_add(1);
            cv.notify_all();
        }
        #[cfg(target_os = "macos")]
        {
            let _guard = self.pause_wake.0.lock().unwrap();
            self.pause_wake.1.notify_all();
        }
    }

    pub fn ms_since_pointer_inject(&self) -> u64 {
        let last = self.last_inject_ms.load(Ordering::Relaxed);
        if last == 0 {
            u64::MAX
        } else {
            (self.session_epoch.elapsed().as_millis() as u64).saturating_sub(last)
        }
    }
}

/// The authorized output could not start or resume capture.
#[derive(Debug)]
pub(crate) struct ExactCaptureUnavailable {
    pub interrupted: bool,
}

impl std::fmt::Display for ExactCaptureUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.interrupted {
            "private output capture interrupted"
        } else {
            "private output capture could not start"
        })
    }
}

#[derive(Debug)]
pub(crate) struct CaptureFailed(pub(crate) &'static str);

impl std::fmt::Display for CaptureFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for CaptureFailed {}

/// Why the stream of one picture ended.
pub(crate) enum Next {
    /// Another picture (size, frame rate, 4:4:4, encoder) from the same capture.
    Picture,
    /// The capture is opened again: another display or window, a desktop switch,
    /// or the capture stopped / was lost.
    Capture,
}

/// After a screen change, the same picture is encoded again for at most this
/// long...
pub(crate) const REFINE: Duration = Duration::from_secs(4);
/// ...waiting this long after the last real screen update before starting to
/// re-encode the still picture, so refining never races a live 60 Hz drag or
/// scroll and steals its encode slot.
pub(crate) const REFINE_IDLE: Duration = Duration::from_millis(80);
/// ...or until ~330 ms of consecutive frames came out nearly empty
/// (`refine_done`), at most 15 frames at high frame rates. The NVIDIA encoder
/// paused for up to 10 nearly empty frames before it went on refining.
pub(crate) fn refine_tiny_run(fps: u32) -> u32 {
    (fps / 3).clamp(10, 15)
}

/// How long to wait in `cap.grab` given whether a frame is already pending and
/// when the still-frame refiner should next run.
pub(crate) fn capture_wait(has_pending: bool, refine_armed: bool, since_new: Duration, next_slot: Duration) -> Duration {
    if has_pending {
        return next_slot;
    }
    if refine_armed {
        if since_new >= REFINE_IDLE {
            return next_slot.max(Duration::from_millis(1));
        }
        return REFINE_IDLE
            .saturating_sub(since_new)
            .clamp(Duration::from_millis(1), Duration::from_millis(50));
    }
    Duration::from_millis(50)
}

/// A frame this small adds nothing: a tenth of its budget, at least 250 bytes.
pub(crate) fn refine_done(bytes: usize, budget: usize) -> bool {
    bytes < (budget / 10).max(250)
}

/// A refine frame of at least a quarter of its budget and within 10% of the
/// one before. Intel QSV HEVC does this on a still picture even under VBR
/// (~29 KB, half its budget, every frame, PSNR flat, ROG 2026-12-01): it pads
/// to the rate instead of adding detail. Checked on QSV only, as the Media
/// Foundation encoders (CBR) also give even frames while they still sharpen.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn refine_flat(bytes: usize, prev: usize, budget: usize) -> bool {
    prev > 0 && bytes >= budget / 4 && bytes.abs_diff(prev) * 10 <= prev
}

/// That many such frames in a row end the refining.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) const REFINE_FLAT_RUN: u32 = 8;

/// How long one frame may take in the encoder. 100 ms failed a single slow
/// frame of Intel UHD (Tiger Lake) HEVC at 2560x1440 and dropped HEVC for the
/// session (ROG, 2026-12-01).
pub(crate) const ENCODE_TIMEOUT: Duration = Duration::from_millis(250);

/// Even dimensions (NV12 needs them), scaled down to `max_width` if set.
pub fn encode_size(w: u32, h: u32, max_width: u32) -> (u32, u32) {
    picture_size(w, h, &Quality::default(), max_width)
}

/// The size to encode a `w` x `h` display at: the largest within every limit
/// `q` sets and `max_width`, never larger than the display, even dimensions.
pub fn picture_size(w: u32, h: u32, q: &Quality, max_width: u32) -> (u32, u32) {
    let (wf, hf) = (w.max(1) as f64, h.max(1) as f64);
    let mut scale: f64 = 1.0;
    if q.fit_w > 0 && q.fit_h > 0 {
        scale = scale.min(q.fit_w as f64 / wf).min(q.fit_h as f64 / hf);
    }
    if q.short > 0 {
        scale = scale.min(q.short as f64 / wf.min(hf));
    }
    if max_width > 0 {
        scale = scale.min(max_width as f64 / wf);
    }
    let size = |v: f64| ((v * scale).round() as u32).max(2) & !1;
    (size(wf), size(hf))
}

/// Aligns the viewer's `fit_w`/`fit_h` orientation with the captured `cw` x `ch`
/// display orientation.
pub(crate) fn normalize_quality_orientation(mut q: Quality, cw: u32, ch: u32) -> Quality {
    if q.fit_w > 0 && q.fit_h > 0 && (cw < ch) != (q.fit_w < q.fit_h) {
        std::mem::swap(&mut q.fit_w, &mut q.fit_h);
    }
    q
}

/// The highest bitrate for 自动, as Moonlight's default: 20 Mbps for 1080p at
/// 60 frames, in proportion to the pixels, with the frame rate's share
/// growing more slowly above 60.
pub fn auto_bps(w: u32, h: u32, fps: u32) -> u32 {
    let pixels = w as f64 * h as f64 / (1920.0 * 1080.0);
    let fps = fps.max(1) as f64;
    let per_fps = if fps <= 60.0 { fps / 30.0 } else { (fps / 60.0).sqrt() * 2.0 };
    (10e6 * pixels * per_fps).clamp(2e6, 150e6) as u32
}

/// The frame rate to stream: what the viewer asked for, at most what this
/// host allows and what the display shows.
pub(crate) fn stream_fps(q: &Quality, cfg: &PipeConfig, refresh_hz: u32) -> u32 {
    let wanted = if q.fps == 0 { 60 } else { q.fps as u32 };
    wanted.min(cfg.max_fps).min(refresh_hz).max(1)
}

/// The highest bitrate to stream at for a `w` x `h` picture at `fps`.
pub(crate) fn stream_bps(q: &Quality, cfg: &PipeConfig, w: u32, h: u32, fps: u32) -> u32 {
    let chosen = if q.kbps == 0 { auto_bps(w, h, fps) } else { q.kbps.saturating_mul(1000) };
    chosen.min(cfg.max_bps.unwrap_or(u32::MAX)).max(1_000_000)
}

/// A picture needs this share of `auto_bps` to look sharp enough: about 10
/// Mbps for 1440p at 60 frames, 5.6 for 1080p, 2.5 for 720p.
const NEED_SHARE: f64 = 0.28;
/// The rate below a picture's need this long makes the picture smaller...
const SHRINK_AFTER: Duration = Duration::from_secs(3);
/// ...and this much over the larger picture's need, this long, makes it
/// larger again, but not sooner than `GROW_GAP` after the last change: each
/// change starts a new encoder and a key frame.
const GROW_MARGIN: f64 = 1.3;
const GROW_AFTER: Duration = Duration::from_secs(5);
const GROW_GAP: Duration = Duration::from_secs(8);
/// Total brief dip duration tolerated before an upscale countdown resets.
const GROW_GRACE: Duration = Duration::from_millis(500);

/// Lowest frame rate a slow link drops to when frame rate is 自动.
const AUTO_FPS_FLOOR: u32 = 30;

#[derive(Clone, Copy)]
struct PendingStep {
    level: usize,
    since: Instant,
    grace_used: Duration,
    dip_since: Option<Instant>,
}

/// A slow link streams a smaller or slower picture than the one chosen, only
/// changing the items the viewer left on 自动. At 3-5 Mbps (a phone hotspot's
/// upload, 2026-11-24) a 1440p picture turns to blocks as soon as it moves and
/// its frames overshoot their budget; 1080p or 720p at the same rate is
/// sharper, and if even 720p is starved, 30 fps gives each frame twice the bits.
#[derive(Default)]
pub(crate) struct AutoSize {
    /// The picture the steps start from; a new choice starts at it.
    chosen: Option<(Quality, (u32, u32), u32)>,
    /// 0 = the chosen picture, then smaller resolutions (if 自动), then 30 fps (if 自动).
    level: usize,
    /// The step the rate points to, and since when.
    pending: Option<PendingStep>,
    changed: Option<Instant>,
}

impl AutoSize {
    /// The pictures to stream at, best first, for `q`, `full` size and `full_fps`.
    pub(crate) fn steps(q: Quality, full: (u32, u32), full_fps: u32) -> Vec<((u32, u32), u32)> {
        let mut sizes = vec![full];
        if q.fit_w > 0 && q.fit_h > 0 {
            for short in [1080, 720] {
                let p = picture_size(full.0, full.1, &Quality { short, ..Quality::default() }, 0);
                let last = sizes[sizes.len() - 1];
                if (p.0 as u64 * p.1 as u64) * 10 < (last.0 as u64 * last.1 as u64) * 8 {
                    sizes.push(p);
                }
            }
        }
        let smallest = sizes[sizes.len() - 1];
        let mut steps: Vec<((u32, u32), u32)> = sizes.into_iter().map(|s| (s, full_fps)).collect();
        if q.auto_fps && full_fps > AUTO_FPS_FLOOR {
            steps.push((smallest, AUTO_FPS_FLOOR));
        }
        steps
    }

    /// The size and frame rate to stream now, for the viewer's `q` and full choice.
    pub(crate) fn pick(&mut self, q: Quality, full: (u32, u32), full_fps: u32) -> ((u32, u32), u32) {
        // Ignore bitrate-only changes (`kbps`), which are applied in place without
        // reopening the pipeline and must not reset the adaptive picture tier.
        let key = Quality { kbps: 0, ..q };
        if self.chosen != Some((key, full, full_fps)) {
            *self = AutoSize { chosen: Some((key, full, full_fps)), ..AutoSize::default() };
        }
        let steps = Self::steps(key, full, full_fps);
        self.level = self.level.min(steps.len() - 1);
        steps[self.level]
    }

    /// Whether the rate now asks for another picture (then `pick` gives it).
    /// Only a link that holds the rate under `max_bps` counts: a highest
    /// bitrate the viewer chose keeps its picture.
    pub(crate) fn step(&mut self, rate: f64, max_bps: f64, now: Instant) -> bool {
        let Some((q, full, full_fps)) = self.chosen else { return false };
        let steps = Self::steps(q, full, full_fps);
        let need = |i: usize| auto_bps(steps[i].0.0, steps[i].0.1, steps[i].1) as f64 * NEED_SHARE;
        let free = rate >= 0.9 * max_bps;
        let want = if self.level + 1 < steps.len() && rate < need(self.level) && !free {
            Some((self.level + 1, SHRINK_AFTER))
        } else if self.level > 0 {
            (0..self.level)
                .find(|&i| free || rate >= GROW_MARGIN * need(i))
                .map(|target| (target, GROW_AFTER))
        } else {
            None
        };
        let Some((level, after)) = want else {
            if let Some(p) = self.pending.as_mut()
                && p.level < self.level
            {
                let d = *p.dip_since.get_or_insert(now);
                if p.grace_used + now.saturating_duration_since(d) > GROW_GRACE {
                    self.pending = None;
                }
            } else {
                self.pending = None;
            }
            return false;
        };
        let since = match self.pending.as_mut() {
            Some(p) if p.level == level => {
                if let Some(d) = p.dip_since.take() {
                    let dip = now.saturating_duration_since(d);
                    p.grace_used += dip;
                    if p.grace_used > GROW_GRACE {
                        p.since = now;
                        p.grace_used = Duration::ZERO;
                    } else {
                        p.since += dip;
                    }
                }
                p.since
            }
            // Brief dip from a higher upscale target (e.g. 1080p60) to a lower
            // upscale target (e.g. 720p60): absorb within the same GROW_GRACE
            // budget instead of immediately wiping out the higher countdown.
            Some(p) if p.level < self.level && level < self.level && level > p.level => {
                let d = *p.dip_since.get_or_insert(now);
                if p.grace_used + now.saturating_duration_since(d) <= GROW_GRACE {
                    return false;
                }
                self.pending = Some(PendingStep {
                    level,
                    since: now,
                    grace_used: Duration::ZERO,
                    dip_since: None,
                });
                now
            }
            _ => {
                self.pending = Some(PendingStep {
                    level,
                    since: now,
                    grace_used: Duration::ZERO,
                    dip_since: None,
                });
                now
            }
        };
        let soon = level < self.level && self.changed.is_some_and(|t| now.duration_since(t) < GROW_GAP);
        if now.duration_since(since) < after || soon {
            return false;
        }
        log!(
            "rate {:.1} Mbps: streaming {}x{}@{} instead of {}x{}@{}",
            rate / 1e6,
            steps[level].0.0,
            steps[level].0.1,
            steps[level].1,
            steps[self.level].0.0,
            steps[self.level].0.1,
            steps[self.level].1,
        );
        self.level = level;
        self.pending = None;
        self.changed = Some(now);
        true
    }
}

/// Computes the active capture pacing FPS given the encoder's configured `fps`
/// and optional lightweight `throttle_fps` (`0` = unthrottled).
pub(crate) fn effective_pace_fps(fps: u32, throttle_fps: u8) -> u32 {
    if throttle_fps > 0 {
        fps.min(throttle_fps as u32).max(1)
    } else {
        fps.max(1)
    }
}

/// Minimum spacing between encoded frames. When streaming at the display's
/// full refresh rate, capture already paces to VSync, so a looser guard avoids
/// slipping a frame whenever the previous encode finishes slightly late. When
/// down-sampling (e.g. 60 fps on a 120 Hz display), keep a tight guard so
/// intermediate VSync frames are cleanly skipped.
pub(crate) fn frame_min_gap(fps: u32, refresh_hz: u32) -> Duration {
    let frac = if fps >= refresh_hz { 0.5 } else { 0.85 };
    Duration::from_secs_f64(frac / fps.max(1) as f64)
}

/// When the next frame may start encoding. Below the display's refresh rate
/// the slots are a frame interval apart: the guard alone let 128 frames a
/// second through when 120 were asked of a 180 Hz display (measured
/// 2026-11-20), more than the viewer's 120 Hz screen shows. A late frame
/// moves the slots on, by no more than the guard.
pub(crate) struct Pace {
    interval: Duration,
    guard: Duration,
    slots: bool,
}

impl Pace {
    pub(crate) fn new(fps: u32, refresh_hz: u32) -> Pace {
        Pace {
            interval: Duration::from_secs_f64(1.0 / fps.max(1) as f64),
            guard: frame_min_gap(fps, refresh_hz),
            slots: fps < refresh_hz,
        }
    }

    /// A frame starts now; `due` was its slot.
    pub(crate) fn next(&self, due: Option<Instant>, now: Instant) -> Instant {
        match due {
            Some(d) if self.slots => (d + self.interval).max(now + self.guard),
            _ => now + self.guard,
        }
    }

    /// Next slot for still-frame refining: there is no display VSync pacing
    /// idle refines, so always space by a full frame interval (never the loose
    /// `0.5 / fps` VSync guard, which ran 60 Hz still refines at ~102–120 fps).
    pub(crate) fn next_refine(&self, now: Instant) -> Instant {
        now + self.interval
    }
}

pub(crate) fn log_refined(r: &(u32, usize, Instant), why: &str) {
    if r.0 > 0 {
        log!(
            "refined the still picture with {} frames, {} KB in {:.1} s ({why})",
            r.0,
            r.1 / 1000,
            r.2.elapsed().as_secs_f64()
        );
    }
}

/// Whether to hand the encoder a new bitrate now. Most encoders follow every
/// change, even for a single frame. One that starts a key frame on each change
/// (`Encoder::rekeys_on_rate_change`) only gets large, lasting changes: down
/// by a fifth at most once a second, up by a quarter at most every 3 s.
pub(crate) fn should_change(current: u32, wanted: u32, since_last: Duration, expensive: bool) -> bool {
    let ratio = wanted as f64 / current.max(1) as f64;
    if !expensive {
        return (ratio - 1.0).abs() > 0.03;
    }
    (ratio < 0.8 && since_last >= Duration::from_secs(1)) || (ratio > 1.25 && since_last >= Duration::from_secs(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_link_streams_a_smaller_picture() {
        let q = Quality { fit_w: 2560, fit_h: 1440, short: 0, fps: 60, kbps: 0, yuv444: false, auto_fps: true };
        let full = picture_size(2880, 1920, &q, 0);
        assert_eq!(full, (2160, 1440));
        assert_eq!(
            AutoSize::steps(q, full, 60),
            vec![((2160, 1440), 60), ((1620, 1080), 60), ((1080, 720), 60), ((1080, 720), 30)]
        );
        let max = auto_bps(2160, 1440, 60) as f64;
        let mut a = AutoSize::default();
        assert_eq!(a.pick(q, full, 60), (full, 60));
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mbps = 1e6;
        // 1440p@60 needs about 8.4 Mbps: 3 s under it gives 1080p@60.
        assert!(!a.step(6.0 * mbps, max, at(0)));
        assert!(!a.step(6.0 * mbps, max, at(2_900)));
        assert!(a.step(6.0 * mbps, max, at(3_000)));
        assert_eq!(a.pick(q, full, 60), ((1620, 1080), 60));
        // 1080p@60 needs about 4.7: a dip that recovers within 3 s changes nothing.
        assert!(!a.step(3.0 * mbps, max, at(4_000)));
        assert!(!a.step(6.0 * mbps, max, at(6_000)));
        assert!(!a.step(3.0 * mbps, max, at(7_000)));
        assert!(a.step(3.0 * mbps, max, at(10_000)));
        assert_eq!(a.pick(q, full, 60), ((1080, 720), 60));
        // 720p@60 needs 2.1 Mbps: still lower drops the frame rate to 30 fps.
        assert!(!a.step(1.5 * mbps, max, at(11_000)));
        assert!(!a.step(1.5 * mbps, max, at(13_900)));
        assert!(a.step(1.5 * mbps, max, at(14_000)));
        assert_eq!(a.pick(q, full, 60), ((1080, 720), 30));
        // Recovery reverses the order: 30->60 fps first (needs 1.3 * 2.1 = 2.73 Mbps),
        // respecting GROW_AFTER (5 s) and GROW_GAP (8 s since last change at 14 s).
        assert!(!a.step(3.0 * mbps, max, at(15_000)));
        assert!(!a.step(3.0 * mbps, max, at(20_000)), "6 s after last change < 8 s GROW_GAP");
        assert!(!a.step(3.0 * mbps, max, at(21_900)), "7.9 s after last change");
        assert!(a.step(3.0 * mbps, max, at(22_000)));
        assert_eq!(a.pick(q, full, 60), ((1080, 720), 60));
        // Then 720p->1080p (needs 1.3 * 4.725 = 6.14 Mbps).
        assert!(!a.step(6.5 * mbps, max, at(23_000)));
        assert!(!a.step(6.5 * mbps, max, at(28_000)), "5 s at rate, but 6 s since change < 8 s");
        assert!(a.step(6.5 * mbps, max, at(30_000)));
        assert_eq!(a.pick(q, full, 60), ((1620, 1080), 60));
        // Then 1080p->full (at max = free link, respecting GROW_AFTER and GROW_GAP).
        assert!(!a.step(max, max, at(35_000)));
        assert!(!a.step(max, max, at(39_000)), "4 s at rate");
        assert!(a.step(max, max, at(40_000)));
        assert_eq!(a.pick(q, full, 60), (full, 60));
        // A highest bitrate the viewer chose below the need (rate == max) keeps the picture...
        let low = 5.0 * mbps;
        assert!(!a.step(low, low, at(70_000)));
        assert!(!a.step(low, low, at(80_000)));
        assert_eq!(a.pick(q, full, 60), (full, 60));
        // ...and another choice starts at the chosen picture again.
        assert!(a.step(1.0 * mbps, max, at(81_000)) || a.step(1.0 * mbps, max, at(84_000)));
        let q720 = Quality { short: 720, fit_w: 0, fit_h: 0, ..q };
        let small = picture_size(2880, 1920, &q720, 0);
        assert_eq!(a.pick(q720, small, 60), (small, 60));
        assert_eq!(AutoSize::steps(q720, small, 60), vec![(small, 60), (small, 30)], "fixed 720p only steps fps");
        assert_eq!(AutoSize::steps(q720, small, 30), vec![(small, 30)], "never below 30 fps");
    }

    #[test]
    fn auto_size_pick_preserves_level_across_bitrate_only_change() {
        let q = Quality { fit_w: 1920, fit_h: 1080, short: 0, fps: 60, kbps: 12_000, yuv444: false, auto_fps: true };
        let full = (1920, 1080);
        let mut a = AutoSize::default();
        assert_eq!(a.pick(q, full, 60), (full, 60));
        let t0 = Instant::now();
        assert!(!a.step(2.0e6, 20.0e6, t0));
        assert!(a.step(2.0e6, 20.0e6, t0 + Duration::from_secs(3)));
        // In-place bitrate adjustment changes `kbps` before `Next::Picture` calls `pick`.
        let q_new_kbps = Quality { kbps: 8_000, ..q };
        assert_eq!(a.pick(q_new_kbps, full, 60), ((1280, 720), 60));
    }

    #[test]
    fn auto_size_multitier_jump_does_not_inherit_timer_and_grace_is_bounded() {
        let q = Quality { fit_w: 1920, fit_h: 1080, short: 0, fps: 60, kbps: 0, yuv444: false, auto_fps: true };
        let full = (1920, 1080);
        let max = auto_bps(1920, 1080, 60) as f64; // 20 Mbps
        let mut a = AutoSize::default();
        assert_eq!(a.pick(q, full, 60), (full, 60));
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mbps = 1e6;

        // Drop 1080p60 -> 720p60 -> 720p30.
        assert!(!a.step(1.5 * mbps, max, at(0)));
        assert!(a.step(1.5 * mbps, max, at(3_000)));
        assert_eq!(a.pick(q, full, 60), ((1280, 720), 60));
        assert!(!a.step(1.5 * mbps, max, at(3_100)));
        assert!(a.step(1.5 * mbps, max, at(6_100)));
        assert_eq!(a.pick(q, full, 60), ((1280, 720), 30));

        // Qualify for 720p60 (4.0M >= 3.24M) for 4s, then jump to 10.0M (>= 7.28M for 1080p60).
        // 1080p60 MUST NOT inherit 720p60's 4s timer: it must earn its own full 5s.
        assert!(!a.step(4.0 * mbps, max, at(15_000)));
        assert!(!a.step(4.0 * mbps, max, at(19_000)));
        assert!(!a.step(10.0 * mbps, max, at(19_100)), "target upgraded to 1080p60, timer restarts");
        assert!(!a.step(10.0 * mbps, max, at(23_900)), "4.8s at 1080p60 target < 5s");
        // Single 200ms dip at 24.0s (below 7.28M, still above 3.24M) is absorbed by 500ms grace.
        assert!(!a.step(5.0 * mbps, max, at(24_000)));
        assert!(!a.step(10.0 * mbps, max, at(24_200)), "200ms dip paused timer, needs 5.2s wall clock");
        assert!(a.step(10.0 * mbps, max, at(24_300)), "direct jump 720p30 -> 1080p60 after 5s qualified");
        assert_eq!(a.pick(q, full, 60), ((1920, 1080), 60));

        // Drop back to 720p60 and verify total grace > 500ms resets countdown (no infinite refill).
        assert!(!a.step(1.5 * mbps, max, at(25_000)));
        assert!(a.step(1.5 * mbps, max, at(28_000)));
        assert_eq!(a.pick(q, full, 60), ((1280, 720), 60));
        assert!(!a.step(10.0 * mbps, max, at(37_000)));
        assert!(!a.step(6.0 * mbps, max, at(40_000))); // dip 1: 300ms
        assert!(!a.step(10.0 * mbps, max, at(40_300)));
        assert!(!a.step(6.0 * mbps, max, at(41_000))); // dip 2: 300ms -> total 600ms > 500ms -> reset!
        assert!(!a.step(10.0 * mbps, max, at(41_300)));
        assert!(!a.step(10.0 * mbps, max, at(43_000)), "countdown was reset after exceeding 500ms total grace");
        assert!(a.step(10.0 * mbps, max, at(46_300)), "completes 5s after reset");
    }

    #[test]
    fn auto_size_free_requires_proven_rate_and_grace_never_counts_toward_5s() {
        let q = Quality { fit_w: 1920, fit_h: 1080, short: 0, fps: 60, kbps: 0, yuv444: false, auto_fps: true };
        let full = (1920, 1080);
        let max = auto_bps(1920, 1080, 60) as f64; // 20 Mbps
        let mut a = AutoSize::default();
        assert_eq!(a.pick(q, full, 60), (full, 60));
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mbps = 1e6;

        // Drop 1080p60 -> 720p60 -> 720p30.
        assert!(!a.step(1.5 * mbps, max, at(0)));
        assert!(a.step(1.5 * mbps, max, at(3_000)));
        assert_eq!(a.pick(q, full, 60), ((1280, 720), 60));
        assert!(!a.step(1.5 * mbps, max, at(3_100)));
        assert!(a.step(1.5 * mbps, max, at(6_100)));
        assert_eq!(a.pick(q, full, 60), ((1280, 720), 30));

        // Multiple dips totaling 450 ms (200 ms + 250 ms) must shift the 5 s
        // deadline by exactly 450 ms (grace time never counts toward 5 s).
        assert!(!a.step(10.0 * mbps, max, at(15_000)));
        assert!(!a.step(5.0 * mbps, max, at(17_000))); // dip 1 start
        assert!(!a.step(10.0 * mbps, max, at(17_200))); // +200 ms
        assert!(!a.step(2.0 * mbps, max, at(18_500))); // dip 2 start (want == None)
        assert!(!a.step(10.0 * mbps, max, at(18_750))); // +250 ms -> total 450 ms
        assert!(!a.step(10.0 * mbps, max, at(20_449)), "450 ms grace must not count toward 5 s");
        assert!(a.step(10.0 * mbps, max, at(20_450)), "exactly 5000 ms qualified time");
        assert_eq!(a.pick(q, full, 60), ((1920, 1080), 60));

        // Low manual max_bps (5 Mbps): `free` (>= 4.5 Mbps) still requires
        // holding the proven rate for the full 5 s + 8 s gap, never instant.
        let low_max = 5.0 * mbps;
        assert!(!a.step(1.5 * mbps, low_max, at(21_000)));
        assert!(a.step(1.5 * mbps, low_max, at(24_000)));
        assert_eq!(a.pick(q, full, 60), ((1280, 720), 60));
        assert!(!a.step(1.5 * mbps, low_max, at(24_100)));
        assert!(a.step(1.5 * mbps, low_max, at(27_100)));
        assert_eq!(a.pick(q, full, 60), ((1280, 720), 30));
        // Below 0.9 * low_max (4.5M) and below 7.28M: cannot jump to 1080p60.
        assert!(!a.step(4.0 * mbps, low_max, at(36_000)));
        assert!(a.step(4.0 * mbps, low_max, at(41_000)), "4.0M only qualifies for 720p60, not free");
        assert_eq!(a.pick(q, full, 60), ((1280, 720), 60));
        // At 4.6M (>= 0.9 * low_max): `free` qualifies for 1080p60, but must wait full 5 s + 8 s gap.
        assert!(!a.step(4.6 * mbps, low_max, at(42_000)));
        assert!(!a.step(4.6 * mbps, low_max, at(46_999)), "4.999 s < 5 s");
        assert!(!a.step(4.6 * mbps, low_max, at(48_999)), "7.999 s since last change < 8 s GROW_GAP");
        assert!(a.step(4.6 * mbps, low_max, at(49_000)));
        assert_eq!(a.pick(q, full, 60), ((1920, 1080), 60));
    }

    #[test]
    fn auto_degrade_respects_fixed_choices() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mbps = 1e6;

        // Fixed resolution (short: 1440, fit 0) + auto fps: only fps drops to 30, never size.
        let q_fixed_res = Quality { fit_w: 0, fit_h: 0, short: 1440, fps: 60, kbps: 0, yuv444: false, auto_fps: true };
        let full = picture_size(2880, 1920, &q_fixed_res, 0);
        assert_eq!(full, (2160, 1440));
        let max = auto_bps(full.0, full.1, 60) as f64;
        let mut a = AutoSize::default();
        assert_eq!(a.pick(q_fixed_res, full, 60), (full, 60));
        assert!(!a.step(2.0 * mbps, max, at(0)));
        assert!(a.step(2.0 * mbps, max, at(3_000)));
        assert_eq!(a.pick(q_fixed_res, full, 60), (full, 30));
        // Stays at full@30 even at 1 Mbps.
        assert!(!a.step(1.0 * mbps, max, at(4_000)));
        assert!(!a.step(1.0 * mbps, max, at(10_000)));
        assert_eq!(a.pick(q_fixed_res, full, 60), (full, 30));

        // Fixed resolution + fixed fps: nothing ever changes.
        let q_fixed_both = Quality { auto_fps: false, ..q_fixed_res };
        let mut a = AutoSize::default();
        assert_eq!(a.pick(q_fixed_both, full, 60), (full, 60));
        assert!(!a.step(1.0 * mbps, max, at(0)));
        assert!(!a.step(1.0 * mbps, max, at(10_000)));
        assert_eq!(a.pick(q_fixed_both, full, 60), (full, 60));

        // Auto resolution + fixed fps: only the size changes, fps never drops.
        let q_auto_res = Quality { fit_w: 2560, fit_h: 1440, short: 0, fps: 60, kbps: 0, yuv444: false, auto_fps: false };
        let mut a = AutoSize::default();
        assert_eq!(a.pick(q_auto_res, full, 60), (full, 60));
        assert!(!a.step(1.0 * mbps, max, at(0)));
        assert!(a.step(1.0 * mbps, max, at(3_000)));
        assert_eq!(a.pick(q_auto_res, full, 60), ((1620, 1080), 60));
        assert!(!a.step(1.0 * mbps, max, at(3_100)));
        assert!(a.step(1.0 * mbps, max, at(6_100)));
        assert_eq!(a.pick(q_auto_res, full, 60), ((1080, 720), 60));
        assert!(!a.step(1.0 * mbps, max, at(6_200)));
        assert!(!a.step(1.0 * mbps, max, at(20_000)));
        assert_eq!(a.pick(q_auto_res, full, 60), ((1080, 720), 60));
    }

    #[test]
    fn encode_size_is_even_and_scaled() {
        assert_eq!(encode_size(2880, 1920, 0), (2880, 1920));
        assert_eq!(encode_size(1365, 767, 0), (1364, 766));
        assert_eq!(encode_size(3840, 2160, 1920), (1920, 1080));
    }

    #[test]
    fn picture_size_follows_the_viewers_choice() {
        let q = |fit_w, fit_h, short| Quality { fit_w, fit_h, short, fps: 60, kbps: 0, yuv444: false, auto_fps: false };
        let size = picture_size;
        assert_eq!(size(3840, 2160, &q(2560, 1440, 0), 0), (2560, 1440), "自动 fits the viewer's screen");
        assert_eq!(size(1920, 1080, &q(2560, 1440, 0), 0), (1920, 1080), "never larger than the display");
        assert_eq!(size(2560, 1600, &q(1920, 1080, 0), 0), (1728, 1080), "fits both sides");
        assert_eq!(size(3840, 2160, &q(0, 0, 1080), 0), (1920, 1080), "1080p limits the shorter side");
        assert_eq!(size(2160, 3840, &q(0, 0, 720), 0), (720, 1280), "a portrait display too");
        assert_eq!(size(3840, 2160, &q(0, 0, 0), 0), (3840, 2160), "原生");
        assert_eq!(size(3840, 2160, &q(0, 0, 1440), 1920), (1920, 1080), "the host's limit still holds");
    }

    #[test]
    fn auto_bitrate_as_moonlight() {
        let mbps = |w, h, fps| auto_bps(w, h, fps) as f64 / 1e6;
        assert!((mbps(1920, 1080, 60) - 20.0).abs() < 0.01);
        assert!((mbps(1920, 1080, 30) - 10.0).abs() < 0.01);
        assert!((mbps(2560, 1440, 60) - 35.6).abs() < 0.1);
        assert!((mbps(1920, 1080, 120) - 28.3).abs() < 0.1);
        assert_eq!(mbps(640, 360, 30), 2.0, "at least 2 Mbps");
        assert_eq!(mbps(7680, 4320, 144), 150.0, "at most 150 Mbps");
    }

    #[test]
    fn refining_stops_on_nearly_empty_frames() {
        // 20 Mbps at 60 fps: a 41 KB budget.
        assert!(refine_done(3_000, 41_666));
        assert!(!refine_done(5_000, 41_666));
        // At 2 Mbps / 120 fps (~2 KB budget), real 500 B detail deltas
        // still refine; only frames under 250 B count as empty.
        assert!(!refine_done(500, 2_083));
        assert!(refine_done(200, 2_083));
        assert_eq!(refine_tiny_run(60), 15);
        assert_eq!(refine_tiny_run(120), 15);
        assert_eq!(refine_tiny_run(144), 15);
        assert_eq!(refine_tiny_run(15), 10);
    }

    #[test]
    fn refine_waits_for_motion_to_settle() {
        let ms = Duration::from_millis;
        // During active 60 Hz motion (e.g. 16 ms since last new frame), do not
        // wake up at next_slot (~2 ms) to re-encode a stale frame: wait for
        // either a new DWM frame or the remaining idle window (capped at 50 ms).
        assert_eq!(capture_wait(false, true, ms(16), ms(2)), ms(50));
        assert_eq!(capture_wait(false, true, ms(60), ms(2)), ms(20));
        // Once idle >= REFINE_IDLE, pace refine frames by next_slot (min 1 ms).
        assert_eq!(capture_wait(false, true, ms(80), ms(0)), ms(1));
        assert_eq!(capture_wait(false, true, ms(120), ms(12)), ms(12));
        // Pending real frames always honor next_slot directly.
        assert_eq!(capture_wait(true, true, ms(5), ms(4)), ms(4));
    }

    #[test]
    fn still_refines_run_at_the_frame_rate() {
        // 60 fps on a 60 Hz display: live frames keep the loose VSync guard,
        // refines are a full frame apart (they ran at ~102-120 fps).
        let pace = Pace::new(60, 60);
        let now = Instant::now();
        assert!(pace.next(None, now) - now < Duration::from_millis(9));
        let gap = pace.next_refine(now) - now;
        assert!(gap > Duration::from_millis(16) && gap < Duration::from_millis(17));
    }

    #[test]
    fn padded_refines_stop() {
        let budget = 62_000;
        assert!(refine_flat(29_300, 29_300, budget), "QSV HEVC padding: big and flat");
        assert!(!refine_flat(29_300, 0, budget), "nothing to compare with yet");
        assert!(!refine_flat(20_000, 29_300, budget), "still shrinking");
        assert!(!refine_flat(9_000, 9_100, budget), "small frames end by refine_done");
    }

    #[test]
    fn expensive_rate_changes_are_rare_and_large() {
        let s = |n| Duration::from_secs(n);
        let change = should_change;
        assert!(change(20_000_000, 19_000_000, s(0), false));
        assert!(!change(20_000_000, 19_800_000, s(9), false));
        assert!(!change(20_000_000, 17_000_000, s(9), true), "a 15% cut waits for a bigger one");
        assert!(!change(20_000_000, 15_000_000, Duration::from_millis(500), true));
        assert!(change(20_000_000, 15_000_000, s(1), true));
        assert!(!change(10_000_000, 13_000_000, s(2), true));
        assert!(change(10_000_000, 13_000_000, s(3), true));
    }

    #[test]
    fn frame_min_gap_avoids_phase_slip_at_native_refresh() {
        // Streaming at native 120 Hz: allows a slightly late frame without
        // delaying the next VSync (8.33 ms) frame.
        let g120 = frame_min_gap(120, 120);
        assert!(g120 < Duration::from_millis(5));
        // Down-sampling 60 fps on a 120 Hz screen: still skips the 8.33 ms
        // intermediate VSync frame and encodes every 16.67 ms frame.
        let g60 = frame_min_gap(60, 120);
        assert!(g60 > Duration::from_millis(12) && g60 < Duration::from_millis(16));
    }

    /// Frames sent in 10 s from a display showing a new image at every
    /// refresh: an image waits for its slot unless the next image comes first.
    fn sent_per_second(fps: u32, hz: u32) -> f64 {
        let pace = Pace::new(fps, hz);
        let t0 = Instant::now();
        let refresh = Duration::from_secs_f64(1.0 / hz as f64);
        let (mut due, mut sent) = (None, 0);
        for k in 0..hz * 10 {
            let image = t0 + refresh * k;
            let at = due.map_or(image, |d: Instant| d.max(image));
            if at < image + refresh {
                due = Some(pace.next(due, at));
                sent += 1;
            }
        }
        sent as f64 / 10.0
    }

    #[test]
    fn pacing_keeps_to_the_frame_rate() {
        for (fps, hz) in [(120, 180), (60, 120), (30, 60), (90, 144), (120, 120), (144, 120)] {
            let want = fps.min(hz) as f64;
            let got = sent_per_second(fps, hz);
            assert!((got - want).abs() <= 1.0, "{fps} fps from a {hz} Hz display: {got} a second");
        }
    }
}
