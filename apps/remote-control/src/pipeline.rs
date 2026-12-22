//! Host capture loop, on its own thread: wait for a screen update, ask the
//! sender how big the frame may be, convert to NV12 (AYUV for 4:4:4, see
//! `yuv444`), encode, hand over.
//! At most `fps` frames per second; an update that arrives early waits for
//! its slot, and a newer update replaces it while it waits.
//!
//! The picture's size, frame rate and highest bitrate follow the viewer's
//! choice (`proto::Quality`); a new choice rebuilds the encoder, and goes on
//! with the same capture (see `Next`).
//!
//! After the screen changes, the same picture keeps being encoded at the
//! frame rate for a while (`REFINE`): on a slow link the frames of a moving
//! picture are coarse, and the frames after it fill in the detail, so text
//! that was scrolled turns sharp once it stops. They cost no more than
//! motion would: each gets the same budget, and once the picture is as good
//! as the bitrate makes it they are nearly empty and stop. Measured with
//! `enc-test --refine` on NVIDIA H.264 at 2560x1440, scrolling 40 px per
//! frame (2026-11-19): at 8 Mbps the last moving frame was 44.7 dB and 20
//! frames later 48.8; at 2 Mbps 25.4 dB, 30.7 after 30 frames, 42.6 after
//! 150. Raising the bitrate for these frames got there in fewer frames but
//! sent several times a frame's budget per frame, which a slow link cannot
//! carry without delaying the next moving frame.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::{
    Foundation::{CLASS_E_CLASSNOTAVAILABLE, E_ACCESSDENIED, E_INVALIDARG, E_OUTOFMEMORY, E_NOINTERFACE, E_NOTIMPL, REGDB_E_CLASSNOTREG, LUID, RECT},
    Graphics::{
        Direct3D11::{
            D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_FLAG, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE,
            D3D11_MAP_READ, D3D11_MAP_WRITE, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
            D3D11_USAGE_STAGING, ID3D11Texture2D,
        },
        Dxgi::{
            Common::{DXGI_FORMAT_AYUV, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC},
            DXGI_ERROR_ACCESS_DENIED, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
            DXGI_ERROR_NOT_FOUND, DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_UNSUPPORTED,
        },
    },
    System::{
        Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState},
    },
};

use crate::{
    capture::{Capture, Grab},
    encode::{EncOptions, Encoder},
    gpu::Gpu,
    log,
    mf::{self, Codec},
    proto::{FrameHeader, Msg, Quality, Streaming},
    video_tx::{Plan, SubmitOutcome, VideoTx},
    vp::{self, Vp},
};

pub use crate::pipeline_core::{PipeConfig, PipeShared, encode_size, picture_size};
pub(crate) use crate::pipeline_core::{CaptureFailed, ExactCaptureUnavailable, effective_pace_fps};
use crate::pipeline_core::{
    AutoSize, ENCODE_TIMEOUT, Next, Pace, REFINE, REFINE_FLAT_RUN, REFINE_IDLE, capture_wait, log_refined,
    normalize_quality_orientation, refine_done, refine_flat, refine_tiny_run, should_change, stream_bps, stream_fps,
};

/// HEVC encoders built before H.264 takes over for the session.
const HEVC_TRIES: u32 = 2;
/// Transient H.264 encoder rebuild attempts before rejecting the current encoder.
const ENCODE_TRIES: u32 = 3;

fn qpc() -> i64 {
    let mut v = 0;
    unsafe {
        let _ = QueryPerformanceCounter(&mut v);
    }
    v
}

fn qpc_freq() -> i64 {
    let mut v = 0;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut v);
    }
    v.max(1)
}

pub fn nv12_texture(gpu: &Gpu, w: u32, h: u32) -> Result<ID3D11Texture2D> {
    yuv_texture(gpu, w, h, false)
}

/// The encoder's input picture: NV12, or AYUV for 4:4:4.
pub fn yuv_texture(gpu: &Gpu, w: u32, h: u32, yuv444: bool) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: if yuv444 { DXGI_FORMAT_AYUV } else { DXGI_FORMAT_NV12 },
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32 | if yuv444 { crate::yuv444::AYUV_BIND } else { 0 },
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut t = None;
    unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut t))? };
    t.context("CreateTexture2D for the encoder")
}

fn nv12_staging_texture(gpu: &Gpu, w: u32, h: u32, cpu_access: D3D11_CPU_ACCESS_FLAG) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: cpu_access.0 as u32,
        MiscFlags: 0,
    };
    let mut t = None;
    unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut t))? };
    t.context("CreateTexture2D NV12 staging")
}

/// Copies an NV12 surface (`height` luma rows + `height / 2` interleaved UV
/// rows, each `width` active bytes) between buffers with arbitrary row pitches.
unsafe fn copy_nv12_planes(
    src: *const u8,
    src_pitch: usize,
    dst: *mut u8,
    dst_pitch: usize,
    width: usize,
    height: usize,
) {
    let rows = height + height / 2;
    if src_pitch == dst_pitch && src_pitch >= width {
        unsafe { std::ptr::copy_nonoverlapping(src, dst, rows * src_pitch) };
    } else {
        for r in 0..rows {
            unsafe {
                std::ptr::copy_nonoverlapping(src.add(r * src_pitch), dst.add(r * dst_pitch), width);
            }
        }
    }
}

/// Raises process priority, disables Windows 11 EcoQoS power throttling, and
/// opts out of Windows 11 background timer-resolution ignoring while a
/// streaming session is active, restoring defaults on drop.
/// Background/service processes on hybrid CPUs (e.g. Intel Core Ultra) are
/// otherwise scheduled on LP-E cores with half-clock VDBOX (~2x slower encode).
pub(crate) struct StreamingBoost {
    _timer: crate::audio::TimerPeriodGuard,
}

impl StreamingBoost {
    pub(crate) fn enter() -> Self {
        use windows::Win32::System::Threading::{
            GetCurrentProcess, HIGH_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling,
            SetPriorityClass, SetProcessInformation,
        };
        // Win11 22H2+ (processthreadsapi.h): keep timeBeginPeriod(1) effective
        // even when this process has no foreground window.
        const IGNORE_TIMER_RESOLUTION: u32 = 0x4;
        let _timer = crate::audio::TimerPeriodGuard::enter(1);
        unsafe {
            let p = GetCurrentProcess();
            let _ = SetPriorityClass(p, HIGH_PRIORITY_CLASS);
            let state = PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | IGNORE_TIMER_RESOLUTION,
                StateMask: 0,
            };
            let _ = SetProcessInformation(
                p,
                ProcessPowerThrottling,
                &state as *const _ as *const _,
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            );
        }
        StreamingBoost { _timer }
    }
}

impl Drop for StreamingBoost {
    fn drop(&mut self) {
        use windows::Win32::System::Threading::{
            GetCurrentProcess, NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
        };
        unsafe {
            let p = GetCurrentProcess();
            let _ = SetPriorityClass(p, NORMAL_PRIORITY_CLASS);
            let state = PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: 0,
                StateMask: 0,
            };
            let _ = SetProcessInformation(
                p,
                ProcessPowerThrottling,
                &state as *const _ as *const _,
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            );
        }
    }
}

fn first_frame_nudge_allowed(backend: Backend, read_only: bool) -> bool {
    backend == Backend::Dxgi && !read_only
}

/// Sends a benign 1-pixel round-trip relative mouse move as two separate
/// `SendInput` calls separated by a short pause so Windows does not collapse
/// the `(+1, -1)` delta in a single batch (zero net cursor displacement).
/// Returns `(sent1, sent2, last_err)` for diagnostic logging.
fn nudge_desktop_composition() -> (u32, u32, u32) {
    use windows::Win32::Foundation::GetLastError;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
    };
    let forward = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx: 1, dy: 0, dwFlags: MOUSEEVENTF_MOVE, ..Default::default() },
        },
    }];
    let back = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx: -1, dy: 0, dwFlags: MOUSEEVENTF_MOVE, ..Default::default() },
        },
    }];
    unsafe {
        let s1 = SendInput(&forward, size_of::<INPUT>() as i32);
        let e1 = if s1 == 0 { GetLastError().0 } else { 0 };
        std::thread::sleep(Duration::from_millis(30));
        let s2 = SendInput(&back, size_of::<INPUT>() as i32);
        let e2 = if s2 == 0 { GetLastError().0 } else { e1 };
        (s1, s2, e2)
    }
}

#[derive(Debug)]
pub(crate) struct OverlayPrivacyBroken(pub(crate) &'static str);
impl std::fmt::Display for OverlayPrivacyBroken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.0) }
}
impl std::error::Error for OverlayPrivacyBroken {}

fn overlay_active(sh: &PipeShared) -> bool {
    sh.privacy.as_ref().is_some_and(|p| p.is_overlay_active())
}

fn check_overlay_integrity(
    sh: &PipeShared,
    info: &UnboundedSender<Msg>,
    users_desktop: bool,
    bound_overlay_lease: &mut Option<u64>,
) -> Result<()> {
    let Some(p) = &sh.privacy else { return Ok(()); };
    let current_overlay = p.is_overlay_active().then(|| p.active_lease_id()).flatten();
    if let Some(prev_id) = *bound_overlay_lease && current_overlay != Some(prev_id) {
        *bound_overlay_lease = current_overlay;
        if p.was_overlay_lease_broken(prev_id) {
            sh.output.block();
            sh.stop.store(true, Ordering::Release);
            sh.notify_wake();
            let _ = info.send(Msg::PrivacyScreenState {
                on: false,
                error: crate::i18n::tr(
                    "黑屏遮罩隐私保护已中断，画面已停止",
                    "Black-screen overlay privacy protection ended; streaming stopped",
                )
                .into(),
                allowed: sh.allow_privacy,
                physical: false,
            });
            std::thread::sleep(Duration::from_millis(50));
            return Err(OverlayPrivacyBroken("Overlay privacy lease broken").into());
        }
    }
    let Some(lease_id) = current_overlay else { return Ok(()); };
    *bound_overlay_lease = Some(lease_id);
    let broken = if !users_desktop || !crate::desktop::user_desktop_shown() {
        Some((
            "secure_desktop",
            "Overlay privacy ended on secure desktop",
            crate::i18n::tr(
                "已切换到锁屏或 UAC 安全桌面，黑屏遮罩兼容模式已自动关闭并停止画面",
                "Switched to lock screen or UAC secure desktop; black-screen overlay mode was disabled and streaming stopped",
            ),
        ))
    } else if !p.overlay_healthy() {
        Some((
            "overlay_exited",
            "Overlay privacy process exited",
            crate::i18n::tr(
                "黑屏遮罩窗口异常退出，隐私保护已中断并停止画面",
                "Black-screen overlay exited unexpectedly; privacy protection stopped",
            ),
        ))
    } else {
        None
    };
    if let Some((reason, code, user_msg)) = broken {
        sh.output.block();
        sh.stop.store(true, Ordering::Release);
        sh.notify_wake();
        p.disable_overlay_on_break(lease_id, reason);
        let _ = info.send(Msg::PrivacyScreenState {
            on: false,
            error: user_msg.into(),
            allowed: sh.allow_privacy,
            physical: false,
        });
        std::thread::sleep(Duration::from_millis(50));
        return Err(OverlayPrivacyBroken(code).into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend { Wgc, Dxgi, Gdi, Window }

impl std::fmt::Display for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{self:?} capture") }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum WgcTarget {
    Private(String),
    Detached { id: String, name: String },
    Normal { id: String, name: String },
}

#[derive(Debug)]
struct WgcOpen(Option<WgcTarget>);

#[derive(Debug, PartialEq, Eq)]
enum WgcStep { Reselect, Retry, Fallback }

impl std::fmt::Display for WgcOpen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("WGC open") }
}

fn observe_absence(sh: &PipeShared, absent: bool) {
    if sh.absence.lock().unwrap().observe(absent, Instant::now()) {
        sh.hint_changed.notify_one();
    }
}

fn capture_changed(sh: &PipeShared, generation: u64) -> bool {
    !sh.output.permits(generation) || sh.stop.load(Ordering::Relaxed)
        || crate::monitors::switch_pending(&sh.monitors) || sh.target_window_changed.load(Ordering::Acquire)
}

const MAX_PRIVACY_RECONCILE_ATTEMPTS: u8 = 3;
const PRIVACY_RECONCILE_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrivacyReconcileStep {
    Reconcile,
    Throttle,
    Exhausted,
}

fn is_ccd_physical_active(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.to_string() == crate::monitors::CCD_PHYSICAL_ACTIVE)
}

// One deadline across opens, device rebuilds and quality changes. Only an encoded
// picture for the current output (not Info or a mouse-only update) ends recovery.
#[derive(Default)]
struct Recovery {
    deadline: Option<Instant>,
    retry: Option<Backend>,
    restricted: bool,
    blocked_wait: bool,
    wgc_retry_target: Option<WgcTarget>,
    // Reserved at most once per recovery, including any pre-frame format reopen.
    dxgi_attempted: bool,
    // Survives retries and encoder restarts, not an output generation change.
    streamed: bool,
    privacy_reconcile_attempts: u8,
    last_privacy_reconcile: Option<Instant>,
}

impl Recovery {
    fn submitted(&mut self, outcome: SubmitOutcome) -> Option<u32> {
        let SubmitOutcome::Accepted(frame) = outcome else { return None; };
        if self.deadline.is_some() || !self.streamed {
            *self = Self { streamed: true, ..Self::default() };
        }
        Some(frame)
    }

    fn failure(&self, exact: bool, e: anyhow::Error) -> anyhow::Error {
        if e.is::<crate::monitors::DisplayUnavailable>() { return e; }
        if exact {
            e.context(ExactCaptureUnavailable { interrupted: self.streamed }).context(crate::monitors::DisplayUnavailable)
        } else if e.is::<CaptureFailed>() { e }
        else { e.context(CaptureFailed("Video capture failed")) }
    }

    fn begin(&mut self, now: Instant) -> Instant {
        *self.deadline.get_or_insert(now + Duration::from_secs(8))
    }

    fn check(&self, now: Instant) -> Result<()> {
        if self.deadline.is_some_and(|d| now >= d) {
            return Err(CaptureFailed(if self.restricted { "Desktop access unavailable" }
                else { "No video frame before capture deadline" }).into());
        }
        Ok(())
    }

    fn can_reserve_dxgi(&self) -> bool {
        !self.restricted && !self.dxgi_attempted
    }

    // A slow initial open must not spend the entire budget before duplication
    // gets a chance. Reserve at dispatch, not on every repeat of a failed open.
    fn reserve_dxgi(&mut self, now: Instant) -> bool {
        if !self.can_reserve_dxgi() { return false; }
        self.dxgi_attempted = true;
        let minimum = now + Duration::from_millis(2500);
        if self.begin(now) < minimum {
            self.deadline = Some(minimum);
            log!("capture: allowing one 2500 ms DXGI open and first-frame attempt");
        }
        true
    }

    fn restrict(&mut self, now: Instant) {
        self.discard_wgc();
        self.restricted = true;
        self.deadline = Some(self.begin(now).min(now + Duration::from_secs(3)));
    }

    fn desktop_unavailable(&mut self, e: anyhow::Error) {
        self.restrict(Instant::now());
        self.blocked_wait = true;
        log!("input desktop unavailable: {e:#}; rechecking");
        std::thread::sleep(Duration::from_millis(180));
    }

    fn retry_switch(&mut self, sh: &PipeShared, in_time: bool) -> bool {
        let window = sh.target_window_changed.load(Ordering::Acquire);
        if in_time {
            if !window && !crate::monitors::switch_pending(&sh.monitors) { return false; }
            self.discard_wgc();
        } else {
            if self.restricted || (!window && !sh.monitors.take_expired_switch()) { return false; }
            *self = Self::default();
        }
        true
    }

    /// Failed or superseded verification must not spend the one DXGI attempt.
    fn dispatch(&mut self, sh: &PipeShared, generation: u64, backend: Backend, verified: Result<bool>) -> Result<bool> {
        let changed = capture_changed(sh, generation);
        let valid = match verified {
            Err(e) if changed && e.is::<crate::monitors::DisplayUnavailable>() && sh.monitors.is_plain_detached() => false,
            result => result?,
        };
        if changed || !valid {
            // Plain detached retries deliberately enumerate the same ID again.
            // prepare_wgc will discard the retry if the new selection differs.
            if changed || !sh.monitors.is_plain_detached() { self.discard_wgc(); }
            return Ok(false);
        }
        let now = Instant::now();
        if backend == Backend::Dxgi { self.reserve_dxgi(now); }
        self.check(now)?;
        Ok(true)
    }

    fn after_capture(&mut self) {
        // An accepted picture already cleared retry. Until then a DXGI SDR
        // format reopen must keep DXGI, even after a slow initial enumeration.
        if !self.restricted && self.wgc_retry_target.is_none() && self.retry != Some(Backend::Dxgi) {
            self.retry = None;
        }
    }

    fn denied(hr: windows::core::HRESULT) -> bool {
        matches!(hr, E_ACCESSDENIED | DXGI_ERROR_ACCESS_DENIED | DXGI_ERROR_SESSION_DISCONNECTED)
    }

    fn discard_wgc(&mut self) {
        if self.wgc_retry_target.take().is_some() && !self.restricted { self.retry = None; }
    }

    fn after_output_wait(&mut self, now: Instant) {
        self.deadline = None;
        self.wgc_retry_target = None;
        self.dxgi_attempted = false;
        if self.restricted { self.restrict(now); } else { self.retry = None; }
    }

    fn clear_restricted(&mut self) {
        if self.restricted || self.blocked_wait {
            self.restricted = false;
            self.blocked_wait = false;
            self.deadline = None;
            self.dxgi_attempted = false;
            self.retry = None;
            self.wgc_retry_target = None;
        }
    }

    fn privacy_reconcile_step(&self, now: Instant) -> PrivacyReconcileStep {
        let cooled_down = self
            .last_privacy_reconcile
            .is_none_or(|t| now.saturating_duration_since(t) >= PRIVACY_RECONCILE_INTERVAL);
        if self.privacy_reconcile_attempts >= MAX_PRIVACY_RECONCILE_ATTEMPTS {
            if cooled_down {
                PrivacyReconcileStep::Exhausted
            } else {
                PrivacyReconcileStep::Throttle
            }
        } else if cooled_down {
            PrivacyReconcileStep::Reconcile
        } else {
            PrivacyReconcileStep::Throttle
        }
    }

    fn record_privacy_reconcile(&mut self, at: Instant) {
        self.privacy_reconcile_attempts = self.privacy_reconcile_attempts.saturating_add(1);
        self.last_privacy_reconcile = Some(at);
    }

    fn extend_deadline(&mut self, elapsed: Duration) {
        if let Some(d) = &mut self.deadline {
            *d += elapsed;
        }
    }

    fn before_open(&mut self, sh: &PipeShared, desktop_changed: bool) {
        if sh.target_window_changed.swap(false, Ordering::AcqRel) || desktop_changed {
            self.wgc_retry_target = None;
            self.retry = None;
        } else if self.wgc_retry_target.is_some() && crate::monitors::switch_pending(&sh.monitors) {
            // open_with_gpu consumes this flag, even after A -> B -> A.
            self.discard_wgc();
        }
    }

    // An ordinary selection is not a privacy pin. Use the streamed index,
    // never active_id(), which can already refer to the viewer's next choice.
    fn wgc_target(&self, monitors: &crate::monitors::Selection, snapshot: &Msg, exact: bool,
        target_hwnd: u64, users_desktop: bool) -> Option<WgcTarget> {
        if self.restricted || !users_desktop || target_hwnd != 0 { return None; }
        if let Some(id) = monitors.private_primary() { return Some(WgcTarget::Private(id)); }
        if exact {
            return monitors.detached_output().map(|(id, name)| WgcTarget::Detached { id, name });
        }
        let Msg::Monitors { list, current } = snapshot else { return None; };
        let m = list.get(usize::from(*current))?;
        if m.id.is_empty() || m.name.is_empty() { return None; }
        Some(WgcTarget::Normal { id: m.id.clone(), name: m.name.clone() })
    }

    // Check the actual output again before a queued backend can override
    // selection. Adapter/output indices may have moved during enumeration.
    fn prepare_wgc(&mut self, selected: Option<&WgcTarget>, display_name: &str) -> Result<()> {
        if let Some(WgcTarget::Normal { name, .. } | WgcTarget::Detached { name, .. }) = selected
            && name != display_name {
            self.discard_wgc();
            return Err(anyhow::Error::msg(crate::monitors::DisplayPending));
        }
        if self.wgc_retry_target.as_ref() != selected { self.discard_wgc(); }
        Ok(())
    }

    fn retry_wgc_open(&mut self, now: Instant, e: &anyhow::Error, current: Option<&WgcTarget>,
        sh: &PipeShared, generation: u64) -> Option<WgcStep> {
        let WgcOpen(Some(opened)) = e.downcast_ref::<WgcOpen>()? else { return None; };
        let invalid = e.downcast_ref::<windows::core::Error>().is_some_and(|e| e.code() == E_INVALIDARG);
        let timeout = e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut);
        if self.restricted || (!invalid && !timeout) { return None; }
        if current != Some(opened) || capture_changed(sh, generation) {
            self.discard_wgc();
            return Some(WgcStep::Reselect);
        }
        match self.wgc_retry_target.as_ref() {
            None => {
                self.wgc_retry_target = Some(opened.clone());
                if invalid && self.begin(now).saturating_duration_since(now) >= Duration::from_secs(4) {
                    self.retry = Some(Backend::Wgc);
                    return Some(WgcStep::Retry);
                }
            }
            Some(target) if target == opened && self.retry == Some(Backend::Wgc) => {}
            _ => return None,
        }
        self.retry = Some(Backend::Dxgi);
        Some(WgcStep::Fallback)
    }

    fn recheck(&mut self, now: Instant, e: &anyhow::Error) -> bool {
        let backend = e.downcast_ref::<Backend>().copied();
        let hr = e.downcast_ref::<windows::core::Error>().map(|e| e.code());
        // Only a live duplication's AcquireNextFrame failure warrants this retry, not DuplicateOutput.
        let invalid_frame = backend == Some(Backend::Dxgi) && e.is::<crate::capture::AcquireFrameInvalidCall>();
        if !invalid_frame && !hr.is_some_and(crate::capture::needs_recheck) && hr != Some(DXGI_ERROR_NOT_FOUND) {
            return false;
        }
        if hr.is_some_and(Self::denied) {
            self.restrict(now);
        }
        self.retry = backend.or(self.retry);
        true
    }

    fn wait_for_output(&self, exact: bool, e: &anyhow::Error, blocked_desktop: bool) -> bool {
        if exact { return false; }
        if e.is::<crate::monitors::NoDisplay>() { return !self.restricted; }
        blocked_desktop && self.restricted && (e.is::<CaptureFailed>() ||
            e.downcast_ref::<windows::core::Error>().is_some_and(|e| Self::denied(e.code())))
    }

    fn fallback(&self, from: Backend, exact: bool, e: &anyhow::Error) -> Option<Backend> {
        use std::io::ErrorKind;
        use windows::{Win32::Foundation::{ERROR_NOT_SUPPORTED, ERROR_SERVICE_DOES_NOT_EXIST}, core::HRESULT};
        if self.restricted { return None; }
        let hr = e.downcast_ref::<windows::core::Error>().map(|e| e.code());
        let io = e.downcast_ref::<std::io::Error>().map(|e| e.kind());
        let stalled = io == Some(ErrorKind::TimedOut);
        match from {
            Backend::Wgc if stalled || io == Some(ErrorKind::BrokenPipe) || e.is::<crate::wgc::Unavailable>()
                || matches!(hr, Some(DXGI_ERROR_UNSUPPORTED | E_NOINTERFACE | E_NOTIMPL | REGDB_E_CLASSNOTREG | CLASS_E_CLASSNOTAVAILABLE))
                || hr == Some(HRESULT::from_win32(ERROR_SERVICE_DOES_NOT_EXIST.0))
                || hr == Some(HRESULT::from_win32(ERROR_NOT_SUPPORTED.0)) => Some(Backend::Dxgi),
            Backend::Dxgi if !exact && (stalled || hr == Some(DXGI_ERROR_UNSUPPORTED)) => Some(Backend::Gdi),
            _ => None,
        }
    }
}

pub(crate) struct StartupTiming {
    sid: usize,
    hello: Instant,
    admit: Instant,
    display: Option<Instant>,
    capture: Option<Instant>,
    encoder: Option<Instant>,
    backend: &'static str,
    agent: Option<(Duration, Duration)>,
    reported: bool,
}

impl StartupTiming {
    pub(crate) fn new(sid: usize, hello: Instant, admit: Instant) -> Self {
        Self { sid, hello, admit, display: None, capture: None, encoder: None, backend: "none", agent: None, reported: false }
    }

    pub(crate) fn selected(&mut self) { self.display = Some(Instant::now()); }

    fn report(&mut self, first: Option<Instant>) {
        if self.reported { return; }
        self.reported = true;
        let ms = |a: Option<Instant>, b: Option<Instant>| a.zip(b).map_or(-1, |(a,b)| (b-a).as_millis() as i64);
        let (spawn, ring) = self.agent.map_or((-1,-1), |(s,r)| (s.as_millis() as i64, r.as_millis() as i64));
        log!("host startup timing: sid={} hello_to_admit={}ms admit_to_display={}ms display_to_capture={}ms capture_to_encoder={}ms encoder_to_first_frame={}ms total={}ms backend={} agent_spawn_ms={} agent_ring_ms={} first_submitted={}",
            self.sid, ms(Some(self.hello),Some(self.admit)), ms(Some(self.admit),self.display), ms(self.display,self.capture),
            ms(self.capture,self.encoder), ms(self.encoder,first), ms(Some(self.hello),first), self.backend, spawn, ring, first.is_some());
    }
}
impl Drop for StartupTiming {
    fn drop(&mut self) { self.report(None); }
}

/// Runs until stopped or the authorized output cannot produce a picture.
pub fn run(cfg: PipeConfig, tx: Arc<VideoTx>, sh: Arc<PipeShared>, info: UnboundedSender<Msg>,
    mut snapshot: Option<crate::monitors::DisplaySnapshot>, mut startup: StartupTiming)
    -> Result<()>
{
    mf::init_thread().map_err(|e| anyhow::Error::new(e).context(CaptureFailed(e.host_reason())))?;
    let _boost = StreamingBoost::enter();
    let _display_awake = crate::power::DisplayAwakeGuard::enter();
    // Keep the machine and its screen awake while someone is connected.
    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
    }
    let mut recovery = Recovery::default();
    // What this machine's encoder does on a bitrate change; kept when the
    // encoder is rebuilt after a desktop switch.
    let mut quirks = RateQuirks::default();
    let mut auto = AutoSize::default();
    let mut cached_gpu: Option<Gpu> = None;
    let mut previous_desktop = None;
    // The capture agent between captures, moved to the next target instead of
    // starting a new one (another display: about 0.2 s sooner).
    let mut parked: Option<crate::wgc::Agent> = None;
    let mut result = Ok(());
    const MAX_DISPLAY_WAKE_ATTEMPTS: u8 = 4;
    let mut previous = sh.output.generation();
    let mut private_blocked: Option<u64> = None;
    let mut bound_overlay_lease: Option<u64> = sh
        .privacy
        .as_ref()
        .and_then(|p| p.is_overlay_active().then(|| p.active_lease_id()).flatten());
    let mut next_display_wake = Instant::now();
    let mut display_wake_attempts = 0u8;
    while !sh.stop.load(Ordering::Relaxed) {
        let mut generation = sh.output.generation();
        if generation != previous {
            parked = None;
            recovery = Recovery::default();
            display_wake_attempts = 0;
            private_blocked = None;
            previous = generation;
            observe_absence(&sh, false);
        }
        let Err(e) = run_once(cfg, &tx, &sh, &info, &mut quirks, &mut auto, &mut cached_gpu,
            &mut previous_desktop, &mut parked, &mut generation, &mut private_blocked,
            &mut bound_overlay_lease, &mut recovery, &mut snapshot, &mut startup) else {
            if private_blocked.is_none() {
                previous = generation;
            }
            display_wake_attempts = 0;
            continue;
        };
        if private_blocked.is_none() {
            previous = generation;
        }
        if e.is::<OverlayPrivacyBroken>() {
            result = Err(e);
            break;
        }
        let still_ours = sh.output.permits(generation)
            || (private_blocked == Some(generation) && sh.output.generation() == generation);
        if !still_ours || sh.stop.load(Ordering::Relaxed) { continue; }
        parked = None;
        let now = Instant::now();
        let exact = sh.monitors.requires_exact_output() || sh.monitors.needs_output_bound_capture();
        let backend = e.downcast_ref::<Backend>().copied();
        let code = e.downcast_ref::<windows::core::Error>().map(|e| e.code());
        let no_display = e.is::<crate::monitors::NoDisplay>();
        let missing = e.is::<crate::monitors::DisplayUnavailable>();
        if missing && sh.monitors.is_detached() { result = Err(e); break; }
        if missing && sh.monitors.private_primary().is_some() && private_blocked.is_none() {
            if let Some(blocked) = sh.output.block_generation(generation) {
                private_blocked = Some(blocked);
                previous = blocked;
                sh.wake_win_watch();
            } else {
                continue;
            }
        }
        if let Err(err) = check_overlay_integrity(&sh, &info, true, &mut bound_overlay_lease) {
            result = Err(err);
            break;
        }
        let recheck = recovery.recheck(now, &e);
        if code.is_some_and(Recovery::denied) { cached_gpu = None; }
        let full_display_restricted =
            recovery.restricted && !exact && sh.target_window.load(Ordering::Acquire) == 0;
        let rdp = full_display_restricted && crate::desktop::active_rdp_session();
        let blocked_desktop = rdp || (full_display_restricted && !crate::desktop::user_desktop_shown());
        let waiting = recovery.wait_for_output(exact || overlay_active(&sh), &e, blocked_desktop);
        if !waiting { observe_absence(&sh, false); }
        if waiting {
            if blocked_desktop { recovery.blocked_wait = true; }
            if no_display && !sh.no_display.swap(true, Ordering::AcqRel) {
                log!("capture: no display attached; waiting for an output");
                let _ = info.send(crate::monitors::message(&sh.monitors));
            }
            // A remote session can temporarily own the only display. Never
            // count that time towards a local headless interval.
            let console_absent = no_display && !rdp && !crate::desktop::active_rdp_session();
            observe_absence(&sh, console_absent && sh.output.permits(generation));
            if no_display && display_wake_attempts < MAX_DISPLAY_WAKE_ATTEMPTS && now >= next_display_wake {
                next_display_wake = now + Duration::from_millis(2500);
                if console_absent {
                    display_wake_attempts += 1;
                    if sh.read_only {
                        crate::power::request_display();
                    } else {
                        crate::power::wake_screen();
                    }
                }
            }
            // Deliberate waits are not failed capture attempts. Only RDP holds the
            // console structurally; non-RDP secure/locked desktops re-probe every tick
            // so transient Winlogon/UAC denials recover immediately.
            loop {
                std::thread::sleep(Duration::from_millis(500));
                if !rdp || sh.stop.load(Ordering::Relaxed) || !sh.output.permits(generation)
                    || !crate::desktop::active_rdp_session() { break; }
            }
            recovery.after_output_wait(Instant::now());
            continue;
        }
        recovery.begin(now);
        let next = backend.and_then(|b| recovery.fallback(b, exact || overlay_active(&sh), &e));
        let in_time = recovery.check(now).is_ok();
        // The deadline can also expire while waiting for a WGC picture, or
        // before reopening after an otherwise recoverable WGC failure.
        if !in_time && (e.is::<CaptureFailed>() || next == Some(Backend::Dxgi))
            && sh.target_window.load(Ordering::Acquire) == 0 && !capture_changed(&sh, generation)
            && recovery.can_reserve_dxgi() {
            recovery.retry = Some(Backend::Dxgi);
            continue;
        }
        if in_time && code != Some(E_OUTOFMEMORY) {
            let lost = matches!(code, Some(DXGI_ERROR_DEVICE_HUNG | DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET))
                || cached_gpu.as_ref().is_some_and(|g| g.device_removed_reason().is_some());
            if recheck || lost || missing || e.is::<crate::monitors::DisplayPending>() {
                if missing && private_blocked.is_some() && is_ccd_physical_active(&e)
                    && let Some(vd) = sh.privacy.as_ref().and_then(|p| p.vdisplay())
                    && vd.is_physical_privacy_active()
                {
                    match recovery.privacy_reconcile_step(now) {
                        PrivacyReconcileStep::Reconcile => {
                            let attempt = recovery.privacy_reconcile_attempts + 1;
                            log!("privacy: physical output active during privacy; reconciling ({attempt}/{MAX_PRIVACY_RECONCILE_ATTEMPTS})");
                            let reconcile_start = Instant::now();
                            if let Err(re) = vd.reconcile() {
                                log!("privacy: reconcile failed: {re:#}");
                            }
                            recovery.record_privacy_reconcile(Instant::now());
                            std::thread::sleep(Duration::from_millis(180));
                            recovery.extend_deadline(reconcile_start.elapsed());
                            continue;
                        }
                        PrivacyReconcileStep::Throttle => {
                            log!("capture: {e:#}; waiting before next privacy reconcile");
                            std::thread::sleep(Duration::from_millis(180));
                            continue;
                        }
                        PrivacyReconcileStep::Exhausted => {
                            log!("privacy: physical output still active after {} reconciles; stopping capture",
                                recovery.privacy_reconcile_attempts);
                            result = Err(recovery.failure(exact, e));
                            break;
                        }
                    }
                }
                if missing
                    && private_blocked.is_some()
                    && format!("{e:#}").contains("ccd_pin_missing")
                    && let Some(vd) = sh.privacy.as_ref().and_then(|p| p.vdisplay())
                    && let Some(fallback_id) = vd.privacy_target_display_id()
                    && sh.monitors.private_primary().as_deref() != Some(fallback_id.as_str())
                {
                    log!("privacy: pinned virtual display closed; switching pin to {fallback_id}");
                    sh.monitors.protect(fallback_id, false);
                    recovery = Recovery::default();
                    continue;
                }
                if lost { cached_gpu = None; }
                log!("capture: {e:#}; rechecking desktop and output");
                std::thread::sleep(Duration::from_millis(180));
                continue;
            }
            if let Some(next) = next {
                log!("capture: {e:#}; trying {next}");
                recovery.retry = Some(next);
                continue;
            }
        }
        if recovery.retry_switch(&sh, in_time) { continue; }
        log!("capture stopped: {e:#}");
        result = Err(recovery.failure(exact, e));
        break;
    }
    drop(parked);
    if let Some(gpu) = cached_gpu { gpu.park(); }
    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS);
    }
    result
}

#[derive(Default)]
struct RateQuirks {
    /// It starts a key frame on every change (`Encoder::rekeys_on_rate_change`).
    rekeys: bool,
    /// It dies on some changes (Intel, see `Encoder::set_bitrate`): change the
    /// bitrate by building a new encoder instead.
    dies: bool,
    /// The HEVC encoder failed: H.264 for the rest of the session.
    no_hevc: bool,
    /// HEVC encode failures so far; a single slow frame (sync timeout) gets a
    /// fresh HEVC encoder before H.264 takes over for good.
    hevc_failures: u32,
    /// Transient post-first-frame H.264 encode failures (e.g. QSV sync timeout).
    encode_failures: u32,
    /// 4:4:4 failed: 4:2:0 for the rest of the session.
    no_444: bool,
    /// Suppress DXGI FP16 capture for this `(desktop_name, display_device_name)`
    /// after `AcquireNextFrame` delivered SDR frames on an HDR output.
    dxgi_no_fp16_for: Option<(Option<String>, String)>,
    /// A hardware encoder that failed before its first output is skipped until capture reopens.
    failed_encoders: Vec<LUID>,
}

// Cache only rate observations; desktop and failed-capture state are session-local.
static RATE_CACHE: Mutex<Vec<(LUID, String, Codec, bool, bool)>> = Mutex::new(Vec::new());

impl RateQuirks {
    fn load_cached(&mut self, adapter: LUID, name: &str, codec: Codec, is_qsv: bool) {
        let cache = RATE_CACHE.lock().unwrap();
        let learned = cache.iter().find(|(id, n, c, ..)|
            *id == adapter && n == name && *c == codec);
        self.rekeys = learned.is_some_and(|x| x.3);
        self.dies = !is_qsv && learned.is_some_and(|x| x.4);
    }

    fn save_cached(&self, id: LUID, name: &str, codec: Codec) {
        let mut cache = RATE_CACHE.lock().unwrap();
        if let Some((_, _, _, rekeys, dies)) = cache.iter_mut().find(|(l, n, c, ..)| *l == id && n == name && *c == codec) {
            *rekeys |= self.rekeys;
            *dies |= self.dies;
        } else {
            cache.push((id, name.to_owned(), codec, self.rekeys, self.dies));
        }
    }

    fn bind_rate(&mut self, adapter: LUID, enc: &mut Encoder) {
        self.load_cached(adapter, &enc.name, enc.format, enc.is_qsv());
        enc.rekeys_on_rate_change |= self.rekeys;
    }

    fn remember_rate(&self, id: LUID, enc: &Encoder) {
        self.save_cached(id, &enc.name, enc.format);
    }
}

/// Whether DXGI duplication may request FP16 HDR surfaces on this `(desktop, display)`.
fn allow_dxgi_fp16(
    users_desktop: bool,
    current_key: &(Option<String>, String),
    suppressed: Option<&(Option<String>, String)>,
) -> bool {
    users_desktop && suppressed != Some(current_key)
}

fn capture_backend(retry: Option<Backend>, users_desktop: bool, warp: bool, exact: bool) -> Backend {
    if let Some(b) = retry { return b; }
    if warp && !exact { Backend::Gdi }
    else if users_desktop { Backend::Wgc }
    else { Backend::Dxgi }
}

/// A cold 4:4:4 probe starts only after the first delivered picture and
/// uses its own device. Never share an immediate context with the stream.
#[derive(Default)]
struct Probe444 {
    started: AtomicBool,
    result: std::sync::OnceLock<bool>,
}

impl Probe444 {
    fn for_adapter(luid: LUID) -> Arc<Self> {
        static SEEN: Mutex<Vec<(LUID, Arc<Probe444>)>> = Mutex::new(Vec::new());
        let mut cache = SEEN.lock().unwrap();
        if let Some((_, state)) = cache.iter().find(|(id, _)| *id == luid) { return state.clone(); }
        let state = Arc::new(Self::default());
        cache.push((luid, state.clone()));
        state
    }

    fn start(self: &Arc<Self>, gpu: &Gpu) -> Result<()> {
        if self.started.swap(true, Ordering::AcqRel) { return Ok(()); }
        let (probe, adapter) = (self.clone(), gpu.adapter.clone());
        if let Err(err) = std::thread::Builder::new().name("probe-444".into()).spawn(move || {
            let check = || -> Result<bool> {
                mf::init_thread()?;
                let gpu = Gpu::new(adapter)?;
                probe_hevc444(&gpu, (640, 360))?;
                Ok(true)
            };
            let ok = check().unwrap_or_else(|err| { log!("4:4:4 probe: {err:#}"); false });
            probe.result.set(ok).expect("only the claiming thread publishes");
        }) {
            self.started.store(false, Ordering::Release);
            return Err(err.into());
        }
        Ok(())
    }
}

/// Probe with a synthetic picture, never a desktop image. The encoder output gate
/// verifies the first random-access picture's SPS on this exact device.
fn probe_hevc444(gpu: &Gpu, size: (u32, u32)) -> Result<()> {
    anyhow::ensure!(crate::yuv444::can_write(gpu), "device cannot write AYUV");
    let (w, h) = size;
    let opts = EncOptions { codec: Codec::Hevc, yuv444: true, ..Default::default() };
    let mut enc = Encoder::new(&gpu.device, gpu.luid, w, h, 30, 2_000_000, opts)?;
    let (tw, th) = enc.preferred_input_size().unwrap_or(size);
    let input = yuv_texture(gpu, tw, th, true)?;
    let src = crate::capture::bgra_texture(gpu, w, h, 0)?;
    unsafe {
        let mut target = None;
        gpu.device.CreateRenderTargetView(&src, None, Some(&mut target))?;
        gpu.ctx.ClearRenderTargetView(&target.context("probe render target")?, &[0.2, 0.5, 0.8, 1.0]);
    }
    crate::yuv444::ToAyuv::new(gpu, &src, &input, size)?.run(gpu);
    unsafe { gpu.ctx.Flush() };
    enc.encode_test_picture(&input, Duration::from_secs(2))?;
    log!("4:4:4 probe passed on {} with {}: {w}x{h}, input {tw}x{th}, SPS chroma_format_idc=3", gpu.name, enc.name);
    Ok(())
}

/// Number of encoder input textures rotated in a ring so an async encoder
/// (e.g. Intel Quick Sync MFT) never races with a capture shader overwriting the
/// texture it is still encoding.
const PIC_RING: usize = 4;

struct PicRingSlots {
    len: usize,
    write_idx: usize,
    ready_idx: Option<usize>,
    generation: u64,
    slot_gen: Vec<u64>,
}

impl PicRingSlots {
    fn new(len: usize) -> Self {
        let len = len.max(1);
        Self { len, write_idx: 0, ready_idx: None, generation: 0, slot_gen: vec![0; len] }
    }

    fn write_slot(&self) -> usize {
        self.write_idx
    }

    fn mark_written(&mut self) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.slot_gen[self.write_idx] = self.generation;
        self.ready_idx = Some(self.write_idx);
    }

    fn encode_slot(&self) -> usize {
        self.ready_idx.unwrap_or(self.write_idx)
    }

    fn slot_generation(&self, slot: usize) -> u64 {
        self.slot_gen.get(slot).copied().unwrap_or(0)
    }

    fn after_encode(&mut self, encoded_slot: usize) {
        if encoded_slot == self.write_idx {
            self.write_idx = (self.write_idx + 1) % self.len;
        }
    }
}

/// The picture for the encoder, made from the captured image.
enum Convert {
    /// Zero-copy path for `wgc::Agent`: runs `ToNv12` straight from the
    /// acquired shared ring texture into `pics[pic_idx]` during grab (no
    /// intermediate 22 MB BGRA copy into `cap.image`).
    Nv12Agent(crate::nv12::ToNv12, Vec<Vec<crate::nv12::Nv12Views>>),
    Nv12(crate::nv12::ToNv12, Vec<crate::nv12::Nv12Views>),
    Vp(Vp, Vec<vp::VpViews>),
    /// Zero-copy 4:4:4 path for `wgc::Agent`: runs `ToAyuv` straight from the
    /// acquired shared ring texture into `pics[pic_idx]` during grab.
    AyuvAgent(crate::yuv444::ToAyuv, Vec<Vec<crate::yuv444::AyuvViews>>),
    Ayuv(crate::yuv444::ToAyuv, Vec<crate::yuv444::AyuvViews>),
}

/// Whether to use this HEVC encoder when both ends can. Intel's Media
/// Foundation HEVC MFT (Arc, driver 31.0.101.5382) dies within half a second
/// in sessions and poisons later H.264 encoders (P1-2), whereas native Intel
/// oneVPL QSV bypasses that MFT cleanly and encodes ~2x faster than H.264.
fn hevc_trusted(encoder: &str) -> bool {
    !encoder.contains("Intel") || encoder.contains("oneVPL")
}

/// `bitrate` is the starting rate; the rate buffer is sized for it. With
/// `yuv444` only HEVC 4:4:4: the picture is AYUV, which H.264 does not take.
#[allow(clippy::too_many_arguments)]
fn new_hw_encoder(
    gpu: &Gpu,
    w: u32,
    h: u32,
    fps: u32,
    cfg: &PipeConfig,
    quirks: &RateQuirks,
    bitrate: u32,
    yuv444: bool,
) -> Result<Encoder> {
    let make = |codec| {
        let opts = EncOptions { codec, yuv444, ..cfg.enc };
        Encoder::new(&gpu.device, gpu.luid, w, h, fps, bitrate, opts)
    };
    if yuv444 {
        return make(Codec::Hevc);
    }
    let hevc = cfg.hevc && !quirks.no_hevc;
    if hevc && let Some(name) = crate::encode::encoder_name(gpu.luid, Codec::Hevc).filter(|n| hevc_trusted(n)) {
        match make(Codec::Hevc) {
            Ok(e) => return Ok(e),
            Err(e) => log!("{name}: {e:#}; using H.264"),
        }
    }
    make(Codec::H264)
}

/// How captured NV12 frames on `gpu` reach the active encoder.
enum EncodeBridge {
    /// Same adapter as the capture GPU: zero-copy direct encode.
    Direct,
    /// Cross-adapter hardware encode (e.g. display on NVIDIA dGPU in a hybrid
    /// Optimus laptop where NVIDIA MFT fails under SYSTEM, encoded by Intel QSV).
    CrossGpu {
        alt_gpu: Gpu,
        src_staging: ID3D11Texture2D,
        dst_staging: ID3D11Texture2D,
        dst_pics: Vec<ID3D11Texture2D>,
        dst_gen: Vec<u64>,
        width: u32,
        height: u32,
    },
    /// Last-resort CPU software H.264 MFT when no hardware encoder works on any GPU.
    Software {
        src_staging: ID3D11Texture2D,
        cached_slot_gen: Option<(usize, u64)>,
        width: u32,
        height: u32,
    },
}

fn should_readback_nv12(cached: Option<(usize, u64)>, slot: usize, slot_gen: u64) -> bool {
    slot_gen == 0 || cached != Some((slot, slot_gen))
}

#[derive(Debug)]
struct SourceReadback;
impl std::fmt::Display for SourceReadback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Map cross-GPU source NV12") }
}

impl EncodeBridge {
    fn encoder_adapter(&self, gpu: &Gpu) -> Option<LUID> {
        match self {
            Self::Direct => Some(gpu.luid),
            Self::CrossGpu { alt_gpu, .. } => Some(alt_gpu.luid),
            Self::Software { .. } => None,
        }
    }

    fn reject_first(&self, gpu: &Gpu, failed: &mut Vec<LUID>) -> bool {
        let Some(id) = self.encoder_adapter(gpu) else { return false };
        failed.push(id);
        true
    }

    fn tag(&self) -> String {
        match self {
            EncodeBridge::Direct => String::new(),
            EncodeBridge::CrossGpu { alt_gpu, .. } => format!(" [cross-GPU: {}]", alt_gpu.name),
            EncodeBridge::Software { .. } => " [CPU fallback]".into(),
        }
    }

    fn is_direct(&self) -> bool {
        matches!(self, EncodeBridge::Direct)
    }

    fn has_pending_output(&self, enc: &Encoder) -> bool {
        enc.has_pending_output()
    }

    fn poll_output(&mut self, enc: &mut Encoder, timeout: Duration) -> Result<Option<crate::encode::Encoded>> {
        enc.poll_output(timeout)
    }

    #[allow(clippy::too_many_arguments)]
    fn rebuild_encoder(
        &self,
        gpu: &Gpu,
        w: u32,
        h: u32,
        fps: u32,
        cfg: &PipeConfig,
        quirks: &RateQuirks,
        bitrate: u32,
        yuv444: bool,
    ) -> Result<Encoder> {
        match self {
            EncodeBridge::Direct => new_hw_encoder(gpu, w, h, fps, cfg, quirks, bitrate, yuv444),
            EncodeBridge::CrossGpu { alt_gpu, .. } => new_hw_encoder(alt_gpu, w, h, fps, cfg, quirks, bitrate, false),
            EncodeBridge::Software { .. } => Encoder::new_software(w, h, fps, bitrate),
        }
    }

    fn encode(
        &mut self,
        gpu: &Gpu,
        enc: &mut Encoder,
        pic: &ID3D11Texture2D,
        slot: usize,
        slot_gen: u64,
        timeout: Duration,
    ) -> Result<Option<crate::encode::Encoded>> {
        match self {
            EncodeBridge::Direct => enc.encode(pic, timeout),
            EncodeBridge::CrossGpu { alt_gpu, src_staging, dst_staging, dst_pics, dst_gen, width, height } => {
                if slot_gen == 0 || dst_gen.get(slot).copied() != Some(slot_gen) {
                    unsafe {
                        gpu.ctx.CopyResource(&*src_staging, pic);
                        let mut src_map = D3D11_MAPPED_SUBRESOURCE::default();
                        gpu.ctx
                            .Map(&*src_staging, 0, D3D11_MAP_READ, 0, Some(&mut src_map))
                            .context(SourceReadback)?;
                        let mut dst_map = D3D11_MAPPED_SUBRESOURCE::default();
                        let map_dst = alt_gpu.ctx.Map(&*dst_staging, 0, D3D11_MAP_WRITE, 0, Some(&mut dst_map));
                        match map_dst {
                            Ok(()) => {
                                copy_nv12_planes(
                                    src_map.pData as *const u8,
                                    src_map.RowPitch as usize,
                                    dst_map.pData as *mut u8,
                                    dst_map.RowPitch as usize,
                                    *width as usize,
                                    *height as usize,
                                );
                                alt_gpu.ctx.Unmap(&*dst_staging, 0);
                                gpu.ctx.Unmap(&*src_staging, 0);
                            }
                            Err(e) => {
                                gpu.ctx.Unmap(&*src_staging, 0);
                                return Err(e).context("Map cross-GPU dst staging");
                            }
                        }
                        alt_gpu.ctx.CopyResource(&dst_pics[slot], &*dst_staging);
                        alt_gpu.ctx.Flush();
                    }
                    if let Some(g) = dst_gen.get_mut(slot) {
                        *g = slot_gen;
                    }
                }
                enc.encode(&dst_pics[slot], timeout)
            }
            EncodeBridge::Software { src_staging, cached_slot_gen, width, height } => {
                let readback = should_readback_nv12(*cached_slot_gen, slot, slot_gen);
                let mut src_map = D3D11_MAPPED_SUBRESOURCE::default();
                unsafe {
                    if readback {
                        gpu.ctx.CopyResource(&*src_staging, pic);
                    }
                    gpu.ctx
                        .Map(&*src_staging, 0, D3D11_MAP_READ, 0, Some(&mut src_map))
                        .context("Map software encoder src staging")?;
                }
                let mut mapped = true;
                let res = enc.encode_nv12_with(|dst| unsafe {
                    copy_nv12_planes(
                        src_map.pData as *const u8,
                        src_map.RowPitch as usize,
                        dst.as_mut_ptr(),
                        *width as usize,
                        *width as usize,
                        *height as usize,
                    );
                    gpu.ctx.Unmap(&*src_staging, 0);
                    mapped = false;
                });
                if mapped {
                    unsafe { gpu.ctx.Unmap(&*src_staging, 0) };
                }
                if readback && res.is_ok() {
                    *cached_slot_gen = (slot_gen != 0).then_some((slot, slot_gen));
                }
                res
            }
        }
    }
}

/// Opens the best available encoder for frames captured on `gpu`:
/// 1. Same-adapter hardware encoder (zero-copy `EncodeBridge::Direct`).
/// 2. Another hardware GPU adapter on the machine via NV12 staging transfer.
/// 3. Windows built-in synchronous software H.264 MFT.
#[allow(clippy::too_many_arguments)]
fn open_encoder_with_fallback(
    gpu: &Gpu,
    w: u32,
    h: u32,
    fps: u32,
    cfg: &PipeConfig,
    quirks: &RateQuirks,
    bitrate: u32,
    yuv444: bool,
) -> Result<(Encoder, EncodeBridge, (u32, u32))> {
    if yuv444 {
        let enc = new_hw_encoder(gpu, w, h, fps, cfg, quirks, bitrate, true)?;
        let pic_size = enc.preferred_input_size().unwrap_or((w, h));
        return Ok((enc, EncodeBridge::Direct, pic_size));
    }
    if !gpu.is_warp && !quirks.failed_encoders.contains(&gpu.luid) {
        match new_hw_encoder(gpu, w, h, fps, cfg, quirks, bitrate, false) {
            Ok(enc) => {
                let pic_size = enc.preferred_input_size().unwrap_or((w, h));
                return Ok((enc, EncodeBridge::Direct, pic_size));
            }
            Err(e) => log!("hardware encoder on {} failed: {e:#}", gpu.name),
        }
    }
    for adapter in Gpu::fallback_hardware_adapters(gpu.target_luid) {
        if unsafe { adapter.GetDesc1() }.is_ok_and(|d| quirks.failed_encoders.contains(&d.AdapterLuid)) { continue; }
        let alt_gpu = match Gpu::new(adapter) {
            Ok(g) => g,
            Err(e) => {
                log!("fallback adapter D3D11 init failed: {e:#}");
                continue;
            }
        };
        let enc = match new_hw_encoder(&alt_gpu, w, h, fps, cfg, quirks, bitrate, false) {
            Ok(e) => e,
            Err(e) => {
                log!("fallback encoder on {} failed: {e:#}", alt_gpu.name);
                continue;
            }
        };
        let (pic_w, pic_h) = enc.preferred_input_size().unwrap_or((w, h));
        let src_staging = nv12_staging_texture(gpu, pic_w, pic_h, D3D11_CPU_ACCESS_READ)?;
        let bridge_res = (|| -> Result<EncodeBridge> {
            let dst_staging = nv12_staging_texture(&alt_gpu, pic_w, pic_h, D3D11_CPU_ACCESS_WRITE)?;
            let dst_pics = (0..PIC_RING)
                .map(|_| yuv_texture(&alt_gpu, pic_w, pic_h, false))
                .collect::<Result<Vec<_>>>()?;
            Ok(EncodeBridge::CrossGpu {
                alt_gpu,
                src_staging,
                dst_staging,
                dst_pics,
                dst_gen: vec![0; PIC_RING],
                width: pic_w,
                height: pic_h,
            })
        })();
        match bridge_res {
            Ok(bridge) => {
                log!("cross-adapter fallback active: {} on {} for display on {}", enc.name, match &bridge { EncodeBridge::CrossGpu { alt_gpu, .. } => alt_gpu.name.as_str(), _ => "" }, gpu.name);
                return Ok((enc, bridge, (pic_w, pic_h)));
            }
            Err(e) => {
                log!("cross-adapter staging bridge failed: {e:#}");
            }
        }
    }

    match Encoder::new_software(w, h, fps, bitrate) {
        Ok(enc) => {
            let src_staging = nv12_staging_texture(gpu, w, h, D3D11_CPU_ACCESS_READ)?;
            log!("no hardware encoder available; using {}", enc.name);
            Ok((
                enc,
                EncodeBridge::Software { src_staging, cached_slot_gen: None, width: w, height: h },
                (w, h),
            ))
        }
        Err(e) => Err(e.context("no hardware or software encoder available")),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_once(
    cfg: PipeConfig,
    tx: &VideoTx,
    sh: &PipeShared,
    info: &UnboundedSender<Msg>,
    quirks: &mut RateQuirks,
    auto: &mut AutoSize,
    cached_gpu: &mut Option<Gpu>,
    previous_desktop: &mut Option<String>,
    parked: &mut Option<crate::wgc::Agent>,
    generation: &mut u64,
    private_blocked: &mut Option<u64>,
    bound_overlay_lease: &mut Option<u64>,
    recovery: &mut Recovery,
    snapshot: &mut Option<crate::monitors::DisplaySnapshot>,
    startup: &mut StartupTiming,
) -> Result<()> {
    let blocked_for_recheck = *private_blocked == Some(*generation);
    if !blocked_for_recheck && !sh.output.permits(*generation) {
        let (lock, cv) = &sh.pause_wake;
        let _ = cv.wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(1), |_| {
            sh.output.generation() == *generation && !sh.output.permits(*generation) && !sh.stop.load(Ordering::Relaxed)
        });
        return Ok(());
    }
    let now = Instant::now();
    let mut deadline = recovery.begin(now);
    let changed = if blocked_for_recheck {
        sh.output.generation() != *generation || sh.stop.load(Ordering::Relaxed)
    } else {
        capture_changed(sh, *generation)
    };
    // An expired WGC attempt may queue one fresh selection for DXGI. Start
    // its grace only after selection succeeds, not while enumerating.
    if recovery.retry != Some(Backend::Dxgi) || !recovery.can_reserve_dxgi() || changed {
        recovery.check(now)?;
    }
    // A failed desktop query must never be interpreted as the user desktop.
    let desktop = match crate::desktop::follow() {
        Ok(d) => d,
        Err(e) => {
            check_overlay_integrity(sh, info, false, bound_overlay_lease)?;
            recovery.desktop_unavailable(e);
            return Ok(());
        }
    };
    let users_desktop = desktop.as_deref().is_none_or(|d| d.eq_ignore_ascii_case("Default"));
    check_overlay_integrity(sh, info, users_desktop, bound_overlay_lease)?;
    let returned_from_non_default = previous_desktop
        .as_deref()
        .is_some_and(|d| !d.eq_ignore_ascii_case("Default"));
    let desktop_changed = *previous_desktop != desktop;
    if desktop_changed {
        *cached_gpu = None;
        previous_desktop.clone_from(&desktop);
        *parked = None;
        if users_desktop && returned_from_non_default {
            recovery.clear_restricted();
            deadline = recovery.begin(Instant::now());
            if let Some(vd) = sh.privacy.as_ref().and_then(|p| p.vdisplay())
                && let Err(e) = vd.reconcile()
            {
                log!("vdisplay: unlock reconcile failed: {e:#}");
            }
        }
    }
    if recovery.blocked_wait
        && users_desktop
        && crate::desktop::user_desktop_shown()
        && !crate::desktop::active_rdp_session()
    {
        recovery.clear_restricted();
        deadline = recovery.begin(Instant::now());
    }
    if sh.allow_privacy
        && users_desktop
        && crate::desktop::user_desktop_shown()
        && let Some(p) = &sh.privacy
        && p.has_pending_overlay()
        && let Some(res) = p.activate_pending_overlay()
    {
        match res {
            Ok(outcome) => {
                *bound_overlay_lease = Some(outcome.lease_id);
                let _ = info.send(Msg::PrivacyScreenState {
                    on: true,
                    error: outcome.notice,
                    allowed: sh.allow_privacy,
                    physical: false,
                });
            }
            Err(e) => {
                sh.output.block();
                sh.stop.store(true, Ordering::Release);
                sh.notify_wake();
                let _ = info.send(Msg::PrivacyScreenState {
                    on: false,
                    error: format!("{e:#}"),
                    allowed: sh.allow_privacy,
                    physical: false,
                });
                std::thread::sleep(Duration::from_millis(50));
                return Err(OverlayPrivacyBroken("Pending overlay activation failed").into());
            }
        }
    }
    recovery.before_open(sh, desktop_changed);
    let other_retry = recovery.wgc_retry_target.is_none() && recovery.retry.is_some();
    let retry_target = if other_retry { sh.monitors.active_id() } else { None };
    let (output, rect, bind_receipt) = crate::monitors::open_snapshot(&sh.monitors, cached_gpu, snapshot.take())?;
    // A successful selection ends this absence even if capture has to reopen.
    // Keep the actual input guard until the verified capture path below.
    observe_absence(sh, false);
    if let Some(blocked) = private_blocked.take() {
        if !sh.output.resume_verified(blocked, true) {
            return Ok(());
        }
        *generation = blocked.wrapping_add(1);
        sh.wake_win_watch();
    }
    let generation = *generation;
    // A headless session can acquire its first display here rather than at admission.
    if startup.display.is_none() { startup.selected(); }
    let expected_monitor = unsafe { output.GetDesc()? }.Monitor;
    if other_retry && retry_target != sh.monitors.active_id() {
        recovery.retry = None;
    }
    if capture_changed(sh, generation) { return Ok(()); }
    let gpu = cached_gpu.as_ref().expect("gpu initialized by open_with_gpu");
    let display_name = crate::capture::device_name(&output)?;
    let snapshot = crate::monitors::message(&sh.monitors);
    let target_hwnd = sh.target_window.load(Ordering::Acquire);
    let bound = sh.monitors.needs_output_bound_capture();
    let exact = sh.monitors.requires_exact_output() || bound;
    check_overlay_integrity(sh, info, users_desktop, bound_overlay_lease)?;
    let overlay_on = overlay_active(sh);
    let wgc_target = recovery.wgc_target(&sh.monitors, &snapshot, exact, target_hwnd,
        users_desktop && (desktop.is_some() || crate::desktop::user_desktop_shown()));
    recovery.prepare_wgc(wgc_target.as_ref(), &display_name)?;
    *sh.display.lock().unwrap() = rect;
    sh.no_display.store(false, Ordering::Release);
    let _ = info.send(snapshot);
    let mut backend = if !exact && target_hwnd != 0 && users_desktop {
        if !crate::winlist::is_window_capturable(target_hwnd) {
            if recovery.restricted { return Err(CaptureFailed("Window no longer accessible").into()); }
            sh.target_window.store(0, Ordering::Release);
            recovery.retry = None;
            return Ok(());
        }
        Backend::Window
    } else {
        capture_backend(recovery.retry, users_desktop, gpu.is_warp, exact || recovery.restricted || overlay_on)
    };
    let current_target = |r: &Recovery| r.wgc_target(&sh.monitors, &crate::monitors::message(&sh.monitors),
        sh.monitors.requires_exact_output() || sh.monitors.needs_output_bound_capture(),
        sh.target_window.load(Ordering::Acquire),
        users_desktop && (desktop.is_some() || crate::desktop::user_desktop_shown()));
    let mut reverify = false;
    let mut cap = loop {
        // Even the initial enumeration may have exhausted the WGC budget.
        if backend == Backend::Wgc && Instant::now() >= deadline && recovery.can_reserve_dxgi() {
            backend = Backend::Dxgi;
            recovery.retry = Some(backend);
            recovery.wgc_retry_target.clone_from(&wgc_target);
            reverify = true;
        }
        // Keep the same output and GPU, but never trust a stale desktop,
        // selection or privacy witness across a blocking open or retry delay.
        let verified = if reverify {
            if capture_changed(sh, generation) {
                recovery.discard_wgc();
                return Ok(());
            }
            match crate::desktop::follow() {
                Err(e) => {
                    recovery.desktop_unavailable(e);
                    return Ok(());
                }
                Ok(current) if current != desktop => {
                    recovery.discard_wgc();
                    return Ok(());
                }
                Ok(_) => {}
            }
            sh.monitors.reverify_output(&output, &display_name, expected_monitor)
                .map(|valid| valid && current_target(recovery) == wgc_target)
        } else { Ok(true) };
        if !recovery.dispatch(sh, generation, backend, verified)? { return Ok(()); }
        let agent_deadline = || crate::wgc::start_deadline(Instant::now(), deadline, recovery.restricted);
        let open = match backend {
            Backend::Window => {
                if desktop.is_some() { Capture::agent_window(gpu, &output, target_hwnd, parked.take(), agent_deadline()) }
                else { Capture::wgc_window(gpu, target_hwnd) }
            }
            // Bound siblings cannot resolve a GDI name in another process.
            Backend::Wgc => {
                let open = if !bound && desktop.is_some() {
                    Capture::agent(gpu, &output, parked.take(), agent_deadline())
                } else {
                    Capture::wgc(gpu, &output)
                };
                open.context(WgcOpen(wgc_target.clone()))
            }
            Backend::Dxgi => {
                let key = (desktop.clone(), display_name.clone());
                if quirks.dxgi_no_fp16_for.as_ref() != Some(&key) { quirks.dxgi_no_fp16_for = None; }
                Capture::dxgi_with_hdr(gpu, &output, allow_dxgi_fp16(users_desktop, &key, quirks.dxgi_no_fp16_for.as_ref()))
            }
            Backend::Gdi if exact || overlay_on || recovery.restricted || (desktop.is_none() && !crate::desktop::user_desktop_shown()) =>
                return Err(CaptureFailed("Desktop capture not permitted").into()),
            Backend::Gdi => Capture::gdi(&output),
        }.context(backend);
        let e = match open {
            Ok(cap) => break cap,
            Err(e) if backend == Backend::Wgc => e,
            Err(e) => return Err(e),
        };

        reverify = true;
        let current = current_target(recovery);
        match recovery.retry_wgc_open(Instant::now(), &e, current.as_ref(), sh, generation) {
            Some(WgcStep::Retry) => {
                log!("capture: {e:#}; retrying WGC on the same output in 180 ms");
                std::thread::sleep(Duration::from_millis(180));
            }
            Some(WgcStep::Fallback) => {
                log!("capture: {e:#}; falling back to DXGI on the same output");
                backend = Backend::Dxgi;
            }
            Some(WgcStep::Reselect) => return Ok(()),
            None => return Err(e),
        }
    };
    if !startup.reported {
        startup.capture = Some(Instant::now());
        startup.backend = cap.kind();
        if let Some(cost) = crate::wgc::take_start_cost() { startup.agent = Some(cost); }
    }
    if backend == Backend::Window
        && let Some(wr) = crate::winlist::window_rect_matching_size(target_hwnd, cap.width, cap.height) {
        *sh.display.lock().unwrap() = wr;
    }
    // GDI captures a rectangle on the combined desktop, not a display-bound
    // surface. A layout change could put another monitor in that rectangle.
    if cap.is_gdi() && (sh.monitors.requires_exact_output() || sh.monitors.needs_output_bound_capture() || overlay_active(sh)) {
        return Err(anyhow::Error::new(crate::monitors::DisplayUnavailable).context("open:gdi_fallback"));
    }
    // This receipt belongs to the exact DXGI output opened above, not the newest menu click.
    if let Some(bound) = bind_receipt && !sh.monitors.confirm_handoff(&bound, &display_name)? {
        return Ok(());
    }
    quirks.failed_encoders.clear();
    let mut opened = Instant::now();
    while !sh.stop.load(Ordering::Relaxed) && sh.output.permits(generation) {
        recovery.begin(Instant::now());
        recovery.check(Instant::now())?;
        if let Next::Capture = stream(cfg, tx, sh, info, quirks, auto, gpu, &mut cap, desktop.as_deref(),
            &display_name, generation, backend, bound_overlay_lease, recovery, &mut opened, startup)? {
            break;
        }
    }
    recovery.after_capture();
    *parked = if sh.output.permits(generation) { cap.into_agent() } else { None };
    Ok(())
}

/// Per-frame timing and rate metadata retained across async `MfEncoder`
/// `poll_output` drains so `host_us`, `encode_us`, and refine accounting stay
/// tied to the frame that entered the encoder.
#[derive(Clone, Copy)]
struct InFlightFrame {
    shown_at: i64,
    t_enc: Instant,
    enc_start_qpc: i64,
    refining: bool,
}

fn lost_device(err: &anyhow::Error, gpu: &Gpu) -> bool {
    matches!(err.downcast_ref::<windows::core::Error>().map(|e| e.code()),
        Some(DXGI_ERROR_DEVICE_HUNG | DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET))
        || gpu.device_removed_reason().is_some()
}

/// Streams one picture from `cap` until something asks for another one.
#[allow(clippy::too_many_arguments)]
fn stream(
    cfg: PipeConfig,
    tx: &VideoTx,
    sh: &PipeShared,
    info: &UnboundedSender<Msg>,
    quirks: &mut RateQuirks,
    auto: &mut AutoSize,
    gpu: &Gpu,
    cap: &mut Capture,
    desktop: Option<&str>,
    display_name: &str,
    generation: u64,
    backend: Backend,
    bound_overlay_lease: &mut Option<u64>,
    recovery: &mut Recovery,
    opened: &mut Instant,
    startup: &mut StartupTiming,
) -> Result<Next> {
    let (cw, ch) = cap.upright_size();
    let requested_quality = {
        let g = sh.quality.lock().unwrap();
        sh.quality_changed.store(false, Ordering::Release);
        *g
    };
    let pref = *sh.codec.lock().unwrap();
    let (hevc, viewer444) = pref.allowed(cfg.hevc, cfg.viewer444);
    let cfg = PipeConfig { hevc, viewer444, ..cfg };
    let mut quality = normalize_quality_orientation(requested_quality, cw, ch);
    let full = picture_size(cw, ch, &quality, cfg.max_width);
    let refresh = crate::monitors::refresh_hz(&sh.monitors);
    let full_fps = stream_fps(&quality, &cfg, refresh);
    let picture_size = full;
    let mut max_bps = stream_bps(&quality, &cfg, full.0, full.1, full_fps);
    let ((w, h), fps) = auto.pick(quality, full, full_fps);
    tx.configure(fps, max_bps as f64);
    // The shader that makes the 4:4:4 picture does not turn it.
    let mut probe = (!gpu.is_warp && !quirks.failed_encoders.contains(&gpu.luid)
        && cfg.viewer444 && !quirks.no_hevc && !quirks.no_444 && cap.rotation == 0)
        .then(|| Probe444::for_adapter(gpu.luid));
    let known = probe.as_ref().and_then(|p| p.result.get()).copied();
    let mut can444 = known == Some(true);
    if known.is_some() { probe = None; }
    let yuv444 = can444 && quality.yuv444;
    // Mid-session (another picture) at the rate the link carries, not the
    // highest: the encoder's first frame is a key frame.
    let start_bps = (tx.bitrate() as u32).clamp(1_000_000, max_bps);
    // A rejected 444 format restarts only this picture. A lost device needs the outer capture recovery.
    macro_rules! picture_result {
        ($r:expr) => { match $r {
            Err(e) if yuv444 && !lost_device(&e, gpu) => {
                log!("4:4:4: {e:#}; 4:2:0 from now on");
                quirks.no_444 = true;
                return Ok(Next::Picture);
            }
            r => r?,
        }};
    }
    let create_bps = if quirks.dies { start_bps } else { max_bps };
    let (mut enc, mut bridge, (pic_w, pic_h)) = picture_result!(
        open_encoder_with_fallback(gpu, w, h, fps, &cfg, quirks, create_bps, yuv444));
    if !startup.reported { startup.encoder = Some(Instant::now()); }
    let rate_adapter = bridge.encoder_adapter(gpu).unwrap_or(gpu.luid);
    quirks.bind_rate(rate_adapter, &mut enc);
    if !quirks.dies && start_bps < max_bps {
        let _ = enc.set_bitrate(start_bps);
    }
    if !bridge.is_direct() || (!yuv444 && cfg.hevc && enc.format != Codec::Hevc) {
        // HEVC 4:4:4 is only supported on the direct same-adapter hardware path.
        probe = None;
        can444 = false;
    }
    let info_msg = |enc: &Encoder, can444: bool, max_bps: u32| Msg::Info {
        width: w as u16,
        height: h as u16,
        encoder: enc.name.clone(),
        streaming: Streaming { fps: fps.min(255) as u8, max_kbps: max_bps / 1000, can444, yuv444, detached_display_supported: true, private_primary_switch: true, multi_touch_supported: false, host_mac: false },
    };
    let mut announce_444 = yuv444;
    if !yuv444 { let _ = info.send(info_msg(&enc, can444, max_bps)); }
    let setup_t0 = Instant::now();
    let pics = picture_result!((0..PIC_RING).map(|_| yuv_texture(gpu, pic_w, pic_h, yuv444)).collect::<Result<Vec<_>>>());
    let inv_sdr_white = cap.hdr_info.inv_sdr_white();
    let vp_in_cs = if cap.fp16 { vp::RGB_SCRGB } else { vp::RGB_FULL };
    let conv = if yuv444 {
        let ayuv_res = crate::yuv444::ToAyuv::shader_with_hdr(gpu, (w, h), inv_sdr_white).and_then(|shader| {
            if let Some(ring) = cap.agent_ring() {
                let views = ring
                    .iter()
                    .map(|t| pics.iter().map(|p| shader.make_views(gpu, t, p)).collect::<Result<Vec<_>>>())
                    .collect::<Result<Vec<_>>>()?;
                Ok(Convert::AyuvAgent(shader, views))
            } else {
                let img = cap.image(gpu)?;
                let views = pics.iter().map(|p| shader.make_views(gpu, img, p)).collect::<Result<Vec<_>>>()?;
                Ok(Convert::Ayuv(shader, views))
            }
        });
        picture_result!(ayuv_res)
    } else if cap.rotation == 0 {
        let nv12_res = crate::nv12::ToNv12::new_with_hdr(gpu, (w, h), inv_sdr_white).and_then(|shader| {
            if let Some(ring) = cap.agent_ring() {
                let views = ring
                    .iter()
                    .map(|t| pics.iter().map(|p| shader.make_views(gpu, t, p)).collect::<Result<Vec<_>>>())
                    .collect::<Result<Vec<_>>>()?;
                Ok(Convert::Nv12Agent(shader, views))
            } else {
                let img = cap.image(gpu)?;
                let views = pics.iter().map(|p| shader.make_views(gpu, img, p)).collect::<Result<Vec<_>>>()?;
                Ok(Convert::Nv12(shader, views))
            }
        });
        match nv12_res {
            Ok(c) => c,
            Err(e) => {
                log!("nv12 shader: {e:#}; falling back to VideoProcessor");
                let vp = Vp::new(gpu, (cap.width, cap.height), (w, h), vp_in_cs, vp::YUV_709)?;
                let img = cap.image(gpu)?;
                let views = pics.iter().map(|p| vp.make_views(img, 0, p)).collect::<Result<Vec<_>>>()?;
                Convert::Vp(vp, views)
            }
        }
    } else {
        let vp = Vp::new(gpu, (cap.width, cap.height), (w, h), vp_in_cs, vp::YUV_709)?;
        if !vp.rotate(cap.rotation) {
            log!("this video processor cannot rotate: the {}° display is sent sideways", cap.rotation);
        }
        let img = cap.image(gpu)?;
        let views = pics.iter().map(|p| vp.make_views(img, 0, p)).collect::<Result<Vec<_>>>()?;
        Convert::Vp(vp, views)
    };
    log!("picture setup took {} ms", setup_t0.elapsed().as_millis());
    let hdr_tag = if cap.fp16 {
        format!(" [HDR FP16, SDR white {:.2}x]", cap.hdr_info.sdr_white_scale)
    } else {
        String::new()
    };
    log!(
        "capturing {}x{} at {refresh} Hz on {} with {}{hdr_tag}, encoding {w}x{h} {} at up to {fps} fps and {:.1} Mbps with {}{} ({quality:?})",
        cap.width,
        cap.height,
        gpu.name,
        cap.kind(),
        if yuv444 { "4:4:4" } else { "4:2:0" },
        max_bps as f64 / 1e6,
        enc.name,
        bridge.tag(),
    );

    if let Some(name) = desktop {
        log!("capturing desktop {name}");
        let _ = info.send(Msg::Desktop { name: name.to_string() });
    }
    sh.want_key.store(true, Ordering::Relaxed);

    let freq = qpc_freq();
    let mut cur_pace_fps = effective_pace_fps(fps, sh.throttle_fps.load(Ordering::Relaxed));
    cap.set_target_fps(cur_pace_fps, refresh)?;
    let mut pace = Pace::new(cur_pace_fps, refresh);
    let full = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
    let mut pic_slots = PicRingSlots::new(pics.len());
    // A capture that goes on from the last picture brings no new image while
    // the screen is still: start from the last one.
    let again = match &conv {
        Convert::Nv12Agent(shader, views) => cap.again(|slot| shader.run(gpu, &views[slot][pic_slots.write_slot()])),
        Convert::AyuvAgent(shader, views) => cap.again(|slot| shader.run_views(gpu, &views[slot][pic_slots.write_slot()])),
        _ => cap.has_image(),
    };
    if again {
        if matches!(&conv, Convert::Nv12Agent(_, _) | Convert::AyuvAgent(_, _)) {
            pic_slots.mark_written();
        }
        log!("the new picture starts from the last image");
    }
    let mut pending: Option<i64> = again.then(qpc);
    let mut have_image = again;
    let mut pic_dirty = again && !matches!(&conv, Convert::Nv12Agent(_, _) | Convert::AyuvAgent(_, _));
    // Encoding the still picture again until then (see the module notes),
    // and how many nearly empty frames came out of that in a row.
    let mut refine_until: Option<Instant> = None;
    let mut tiny_run = 0u32;
    let mut refining = false;
    // Earliest start of the next still-picture refine (a frame interval apart).
    let mut refine_next: Option<Instant> = None;
    // QSV refine frames in a row that came out large and about the same size.
    let mut flat_run = 0u32;
    let mut last_refine_bytes = 0usize;
    // This round of refining so far: frames, bytes, since when (for the log).
    let mut refined = (0u32, 0usize, Instant::now());
    let mut due: Option<Instant> = None;
    let mut last_new_frame = Instant::now();
    let mut last_change = Instant::now();
    // When the encoder's bitrate was last changed in place.
    let mut changed_at: Option<Instant> = None;
    // Backoff after a failed or clamped set_bitrate so we don't spin Reset every frame.
    let mut rate_cooldown_until: Option<Instant> = None;
    // Since when the encoder has been handing back nothing.
    let mut no_output_since: Option<Instant> = None;
    let mut inflight: Option<InFlightFrame> = None;
    let mut frames = 0u64;
    let mut frames_since_rebuild = 0u64;
    let mut wake_stage = 0u8;
    let mut desktop_checked = Instant::now();
    let mut verify_on_resume = true;
    while !sh.stop.load(Ordering::Relaxed) {
        if !sh.output.permits(generation) { return Ok(Next::Capture); }
        // The viewer picked another display: at once, not at the next 200 ms check.
        if crate::monitors::switch_pending(&sh.monitors) {
            return Ok(Next::Capture);
        }
        if sh.target_window_changed.load(Ordering::Acquire) {
            log!("switching capture target (single-window / full-display)");
            return Ok(Next::Capture);
        }
        if recovery.deadline.is_some() { recovery.check(Instant::now())?; }
        if let Some(ok) = probe.as_ref().and_then(|p| p.result.get()).copied() {
            probe = None;
            if ok && enc.format == Codec::Hevc {
                if quality.yuv444 { return Ok(Next::Picture); }
                can444 = true;
                let _ = info.send(info_msg(&enc, true, max_bps));
            }
        }
        if sh.quality_changed.load(Ordering::Acquire) {
            let q = {
                let g = sh.quality.lock().unwrap();
                sh.quality_changed.store(false, Ordering::Release);
                *g
            };
            let normalized = normalize_quality_orientation(q, cw, ch);
            if sh.codec.lock().unwrap().epoch != pref.epoch
                || (Quality { kbps: normalized.kbps, ..quality }) != normalized {
                return Ok(Next::Picture);
            }
            if normalized == quality {
                continue;
            }
            quality = normalized;
            max_bps = stream_bps(&quality, &cfg, picture_size.0, picture_size.1, full_fps);
            tx.configure(fps, f64::from(max_bps));
            let rate = (tx.bitrate() as u32).min(max_bps);
            if rate != enc.bitrate {
                if quirks.dies || enc.max_bitrate().is_some_and(|cap| rate > cap) {
                    return Ok(Next::Picture);
                }
                let old = enc.bitrate;
                enc.set_bitrate(rate);
                if !enc.is_qsv() && enc.bitrate == old {
                    // This transform rejected dynamic bitrate; reopen with the requested limit.
                    return Ok(Next::Picture);
                }
                last_change = Instant::now();
                if enc.bitrate != old { changed_at = Some(last_change); }
            }
            if !announce_444 { let _ = info.send(info_msg(&enc, can444, max_bps)); }
        }
        let throttle = sh.throttle_fps.load(Ordering::Relaxed);
        let eff_fps = effective_pace_fps(fps, throttle);
        if eff_fps != cur_pace_fps {
            let restoring = eff_fps > cur_pace_fps;
            cap.set_target_fps(eff_fps, refresh)?;
            cur_pace_fps = eff_fps;
            pace = Pace::new(eff_fps, refresh);
            if restoring {
                // Zero-latency restore when unminimizing: do not wait out a
                // leftover 200 ms throttled slot.
                due = None;
            }
        }
        if throttle == 0 && frames > 0 && auto.step(tx.bitrate(), max_bps as f64, Instant::now()) {
            return Ok(Next::Picture);
        }
        // Service mode: do not count on the duplication to report a desktop
        // switch (the Winlogon desktop is often still); look every 200 ms.
        if desktop_checked.elapsed() >= Duration::from_millis(200) {
            desktop_checked = Instant::now();
            check_overlay_integrity(
                sh,
                info,
                desktop.is_none_or(|d| d.eq_ignore_ascii_case("Default")),
                bound_overlay_lease,
            )?;
            if crate::desktop::switched() {
                return Ok(Next::Capture);
            }
            match crate::monitors::should_reopen(&sh.monitors) {
                crate::monitors::ReopenCheck::None => {}
                crate::monitors::ReopenCheck::Changed => return Ok(Next::Capture),
                crate::monitors::ReopenCheck::PrivateSourceLost(reason) => {
                    if crate::monitors::switch_pending(&sh.monitors) { return Ok(Next::Capture); }
                    return Err(anyhow::Error::new(crate::monitors::DisplayUnavailable)
                        .context(reason)
                        .context("should_reopen"));
                }
            }
            let target_hwnd = sh.target_window.load(Ordering::Acquire);
            if target_hwnd != 0 {
                if !crate::winlist::is_window_capturable(target_hwnd) {
                    log!("single-window 0x{target_hwnd:x} closed or minimized; returning to full display");
                    sh.target_window.store(0, Ordering::Release);
                    return Ok(Next::Capture);
                }
                if let Some(wr) = crate::winlist::window_rect_matching_size(target_hwnd, cap.width, cap.height) {
                    *sh.display.lock().unwrap() = wr;
                }
            }
        }
        if tx.is_paused() {
            verify_on_resume = true;
            cap.set_paused(true);
            pending = None;
            refine_until = None;
            no_output_since = None;
            due = None;
            inflight = None;
            // Nothing to capture until the picture goes on (`notify_wake`).
            let (lock, cv) = &sh.pause_wake;
            let g = lock.lock().unwrap();
            let pause_start = Instant::now();
            let _ = cv.wait_timeout_while(g, Duration::from_secs(1), |_| {
                tx.is_paused() && !sh.stop.load(Ordering::Relaxed)
            });
            let paused = pause_start.elapsed();
            *opened += paused;
            if let Some(d) = &mut recovery.deadline { *d += paused; }
            continue;
        }
        if std::mem::take(&mut verify_on_resume) && let Err(reason) = sh.monitors.verify_private_output_reason(display_name) {
            if crate::monitors::switch_pending(&sh.monitors) { return Ok(Next::Capture); }
            return Err(anyhow::Error::new(crate::monitors::DisplayUnavailable)
                .context(reason)
                .context("verify_on_resume"));
        }
        cap.set_paused(false);
        if throttle > 0 {
            refine_until = None;
        }
        if refine_until.is_some_and(|t| Instant::now() >= t) {
            log_refined(&refined, "time up");
            refine_until = None;
        }
        let draining = bridge.has_pending_output(&enc);
        let refine_armed = refine_until.is_some();
        let since_new = last_new_frame.elapsed();
        let next_slot = || due.map_or(Duration::ZERO, |d| d.saturating_duration_since(Instant::now()));
        let refine_slot = || refine_next.map_or(Duration::ZERO, |d| d.saturating_duration_since(Instant::now()));
        let wait = if draining {
            Duration::ZERO
        } else {
            let slot = if pending.is_some() { next_slot() } else { next_slot().max(refine_slot()) };
            let wait = capture_wait(pending.is_some(), refine_armed, since_new, slot);
            // Cap grab wait while throttled so unminimizing wakes and restores full FPS promptly.
            if throttle > 0 { wait.min(Duration::from_millis(50)) } else { wait }
        };
        let wait_ms = wait.as_micros().div_ceil(1000) as u32;
        let mut converted_in_grab = false;
        let grab = match &conv {
            // Convert directly inside `grab_agent_with` when this frame is due
            // for encoding, eliminating a second cross-process keyed-mutex
            // acquire/release roundtrip. When draining or pacing below the
            // display refresh rate (e.g. 144 Hz -> 60 fps), defer conversion
            // until the encode slot arrives via `cap.again` below.
            Convert::Nv12Agent(s, views) => cap
                .grab_agent_with(wait_ms, |slot| {
                    if !draining && due.is_none_or(|d| Instant::now() >= d) {
                        s.run(gpu, &views[slot][pic_slots.write_slot()]);
                        converted_in_grab = true;
                    }
                })
                .expect("agent conversions are only constructed for Agent capture"),
            Convert::AyuvAgent(a, views) => cap
                .grab_agent_with(wait_ms, |slot| {
                    if !draining && due.is_none_or(|d| Instant::now() >= d) {
                        a.run_views(gpu, &views[slot][pic_slots.write_slot()]);
                        converted_in_grab = true;
                    }
                })
                .expect("agent conversions are only constructed for Agent capture"),
            _ => cap.grab(gpu, wait_ms),
        }.context(backend)?;
        match grab {
            Grab::New { present_qpc } => {
                pending = Some(present_qpc);
                have_image = true;
                if converted_in_grab {
                    pic_slots.mark_written();
                    unsafe { gpu.ctx.Flush() };
                    pic_dirty = false;
                } else {
                    pic_dirty = true;
                }
                last_new_frame = Instant::now();
                refining = false;
            }
            Grab::Timeout => {
                if frames == 0 && !have_image {
                    let elapsed = opened.elapsed();
                    if elapsed >= Duration::from_millis(2300) {
                        return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "no initial frame")).context(backend);
                    }
                    let due = if wake_stage == 0 && elapsed >= Duration::from_millis(500) {
                        wake_stage = 1;
                        let diag_note = cap.dxgi_diag().map_or_else(String::new, |d| {
                            format!(
                                " (dxgi timeouts={}, zero_present={}, mouse_only={}, zero_accum={})",
                                d.wait_timeouts, d.zero_present_ok, d.mouse_only_updates, d.zero_accumulated
                            )
                        });
                        log!("no initial frame after 0.5 s{diag_note}; refreshing display power request");
                        crate::power::request_display();
                        true
                    } else if wake_stage == 1 && elapsed >= Duration::from_millis(1500) {
                        wake_stage = 2;
                        true
                    } else {
                        false
                    };
                    if due && first_frame_nudge_allowed(backend, sh.read_only) {
                        match crate::desktop::follow() {
                            Ok(current) if current.as_deref() == desktop => {
                                let (s1, s2, err) = nudge_desktop_composition();
                                if s1 == 0 || s2 == 0 {
                                    log!("nudge SendInput partial/failed: sent=({s1}, {s2}), last_err={err}");
                                }
                            }
                            Ok(_) => return Ok(Next::Capture),
                            Err(e) => log!("skipping first-frame nudge: input desktop unavailable: {e:#}"),
                        }
                    }
                }
            }
            Grab::Lost => return Ok(Next::Capture),
            Grab::FormatMismatch { actual_fp16 } => {
                if !actual_fp16 {
                    quirks.dxgi_no_fp16_for = Some((desktop.map(str::to_owned), display_name.to_owned()));
                    log!("DXGI delivered SDR frames on an HDR output; falling back to SDR");
                } else {
                    quirks.dxgi_no_fp16_for = None;
                }
                return Ok(Next::Capture);
            }
        }
        let (enc_res, frame_meta) = if draining {
            let meta = inflight.unwrap_or_else(|| InFlightFrame {
                shown_at: qpc(),
                t_enc: Instant::now(),
                enc_start_qpc: qpc(),
                refining: false,
            });
            let res = bridge.poll_output(&mut enc, ENCODE_TIMEOUT);
            (res, meta)
        } else {
            if sh.want_key.load(Ordering::Relaxed) && tx.key_frame_queued() {
                sh.want_key.store(false, Ordering::Relaxed);
                log!("a key frame was asked for while the last one is still on its way: not sending another");
            }
            if pending.is_none() && have_image && sh.want_key.load(Ordering::Relaxed) {
                // A key frame was asked for while the screen is still: send the last image again.
                pending = Some(qpc());
                refining = false;
            }
            if pending.is_none()
                && have_image
                && refine_armed
                && last_new_frame.elapsed() >= REFINE_IDLE
                && refine_next.is_none_or(|t| Instant::now() >= t)
            {
                pending = Some(qpc());
                refining = true;
            }
            let Some(shown_at) = pending else { continue };
            if due.is_some_and(|d| Instant::now() < d) {
                continue;
            }
            let expensive = enc.rekeys_on_rate_change || quirks.rekeys || quirks.dies;
            let Plan::Encode { chosen } = tx.plan() else {
                // Pace to the next frame slot so we don't spin-call tx.plan() while
                // the send buffer drains. A real screen update stays pending: it
                // may be the last one before the screen goes still.
                if refining {
                    pending = None;
                    refining = false;
                    no_output_since = None;
                    refine_next = Some(pace.next_refine(Instant::now()));
                }
                due = Some(pace.next(due, Instant::now()));
                continue;
            };
            if enc.rekeys_on_rate_change && !quirks.rekeys {
                quirks.rekeys = true;
                quirks.remember_rate(rate_adapter, &enc);
                last_change = Instant::now();
            } else if rate_cooldown_until.is_none_or(|t| Instant::now() >= t)
                && should_change(enc.bitrate, chosen, last_change.elapsed(), expensive)
            {
                let rate = chosen;
                if quirks.dies {
                    // A new encoder starts with a key frame, like a change on an
                    // encoder that rekeys anyway.
                    enc = picture_result!(bridge.rebuild_encoder(gpu, w, h, fps, &cfg, quirks, rate, yuv444));
                    if enc.preferred_input_size().unwrap_or((w, h)) != (pic_w, pic_h) { return Ok(Next::Picture); }
                    announce_444 = yuv444;
                    no_output_since = None;
                    inflight = None;
                } else if let Some(top) =
                    enc.max_bitrate().filter(|&top| rate > top && should_change(top, rate, last_change.elapsed(), true))
                {
                    // QSV goes no higher than the rate it was made with, and one
                    // made mid-session starts at the link's rate then (see above):
                    // once the link carries more, only a new encoder can follow.
                    // It starts with a key frame, so only for a clearly higher
                    // rate. Room for twice the rate, so a climbing rate needs few of them.
                    let room = (rate as u64 * 2).min(max_bps as u64) as u32;
                    log!("encoder tops out at {:.1} Mbps, the rate is {:.1}: new encoder for up to {:.1}", top as f64 / 1e6, rate as f64 / 1e6, room as f64 / 1e6);
                    enc = picture_result!(bridge.rebuild_encoder(gpu, w, h, fps, &cfg, quirks, room, yuv444));
                    announce_444 = yuv444;
                    if room > rate {
                        enc.set_bitrate(rate);
                    }
                    no_output_since = None;
                    inflight = None;
                    changed_at = None;
                    rate_cooldown_until = None;
                    if enc.preferred_input_size().unwrap_or((w, h)) != (pic_w, pic_h) {
                        return Ok(Next::Picture);
                    }
                } else {
                    let prev = enc.bitrate;
                    enc.set_bitrate(rate);
                    if enc.bitrate != prev {
                        changed_at = Some(Instant::now());
                    }
                    if should_change(enc.bitrate, rate, Duration::MAX, false) {
                        rate_cooldown_until = Some(Instant::now() + Duration::from_secs(3));
                    } else {
                        rate_cooldown_until = None;
                    }
                }
                last_change = Instant::now();
            }
            let t_enc = Instant::now();
            let enc_start_qpc = qpc();
            let mut just_converted = false;
            match &conv {
                // The slot grabbed last. When the agent took it back, a newer
                // frame is on its way: skip this encode without advancing `due`
                // or consuming `want_key`.
                Convert::Nv12Agent(s, views) if pic_dirty => {
                    if cap.again(|slot| s.run(gpu, &views[slot][pic_slots.write_slot()])) {
                        pic_slots.mark_written();
                        just_converted = true;
                        pic_dirty = false;
                    } else {
                        if pic_slots.ready_idx.is_none() {
                            have_image = false;
                        }
                        pic_dirty = false;
                        pending = None;
                        refining = false;
                        continue;
                    }
                }
                Convert::AyuvAgent(a, views) if pic_dirty => {
                    if cap.again(|slot| a.run_views(gpu, &views[slot][pic_slots.write_slot()])) {
                        pic_slots.mark_written();
                        just_converted = true;
                        pic_dirty = false;
                    } else {
                        if pic_slots.ready_idx.is_none() {
                            have_image = false;
                        }
                        pic_dirty = false;
                        pending = None;
                        refining = false;
                        continue;
                    }
                }
                Convert::Nv12(s, views) if pic_dirty => {
                    s.run(gpu, &views[pic_slots.write_slot()]);
                    pic_slots.mark_written();
                    pic_dirty = false;
                    just_converted = true;
                }
                Convert::Vp(v, views) if pic_dirty => {
                    v.blt_views(&views[pic_slots.write_slot()], full)?;
                    pic_slots.mark_written();
                    pic_dirty = false;
                    just_converted = true;
                }
                Convert::Ayuv(a, views) if pic_dirty => {
                    a.run_views(gpu, &views[pic_slots.write_slot()]);
                    pic_slots.mark_written();
                    pic_dirty = false;
                    just_converted = true;
                }
                Convert::Nv12Agent(_, _)
                | Convert::AyuvAgent(_, _)
                | Convert::Nv12(_, _)
                | Convert::Vp(_, _)
                | Convert::Ayuv(_, _) => {}
            }
            if just_converted {
                unsafe { gpu.ctx.Flush() };
            }
            due = Some(pace.next(due, Instant::now()));
            if refining {
                refine_next = Some(pace.next_refine(Instant::now()));
            }
            if sh.want_key.swap(false, Ordering::Relaxed) {
                enc.request_key();
            }
            pending = None;
            let encode_idx = pic_slots.encode_slot();
            let res = bridge.encode(
                gpu,
                &mut enc,
                &pics[encode_idx],
                encode_idx,
                pic_slots.slot_generation(encode_idx),
                ENCODE_TIMEOUT,
            );
            pic_slots.after_encode(encode_idx);
            let meta = InFlightFrame { shown_at, t_enc, enc_start_qpc, refining };
            (res, meta)
        };
        let r = match enc_res {
            Ok(None) if no_output_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(1) => {
                Err(anyhow!("the encoder gave no frame for 1 s"))
            }
            r => r,
        };
        let e = match r {
            Ok(Some(e)) => {
                if !bridge.has_pending_output(&enc) {
                    inflight = None;
                }
                e
            }
            Ok(None) => {
                if bridge.has_pending_output(&enc) {
                    if !draining {
                        inflight = Some(frame_meta);
                    }
                } else {
                    inflight = None;
                    if pending.is_none() {
                        pending = Some(frame_meta.shown_at);
                    }
                }
                continue;
            }
            Err(err) if err.is::<SourceReadback>() || lost_device(&err, gpu) => return Err(err),
            Err(err) if enc.yuv444 => {
                log!("4:4:4 encoder failed ({err:#}); 4:2:0 from now on");
                quirks.no_444 = true;
                return Ok(Next::Picture);
            }
            Err(err) if enc.format == Codec::Hevc => {
                quirks.hevc_failures += 1;
                if frames != 0 && quirks.hevc_failures < HEVC_TRIES {
                    log!("HEVC encoder failed ({err:#}); trying a new HEVC encoder");
                } else {
                    log!("HEVC encoder failed ({err:#}); using H.264 from now on");
                    quirks.no_hevc = true;
                }
                changed_at = None;
                rate_cooldown_until = None;
                no_output_since = None;
                inflight = None;
                let prev_bitrate = enc.bitrate;
                let init_bitrate = if quirks.dies { prev_bitrate } else { max_bps };
                drop(enc);
                enc = match bridge.rebuild_encoder(gpu, w, h, fps, &cfg, quirks, init_bitrate, false) {
                    Err(e) if frames == 0 && bridge.reject_first(gpu, &mut quirks.failed_encoders) => {
                        log!("same-adapter H.264 initialization failed ({e:#}); trying the next encoder");
                        return Ok(Next::Picture);
                    }
                    r => r?,
                };
                quirks.bind_rate(rate_adapter, &mut enc);
                if !quirks.dies && prev_bitrate < max_bps {
                    enc.set_bitrate(prev_bitrate);
                }
                if enc.preferred_input_size().unwrap_or((w, h)) != (pic_w, pic_h) {
                    return Ok(Next::Picture);
                }
                let _ = info.send(info_msg(&enc, false, max_bps));
                if pending.is_none() {
                    pending = Some(frame_meta.shown_at);
                }
                continue;
            }
            Err(err) if frames == 0 && bridge.reject_first(gpu, &mut quirks.failed_encoders) => {
                log!("{}{} failed before first output ({err:#}); trying the next encoder", enc.name, bridge.tag());
                return Ok(Next::Picture);
            }
            // Not QSV: it takes rate changes in place (a failed reset keeps the
            // old rate), so its errors, such as one slow frame's sync timeout,
            // say nothing about rate changes. Marking it would rebuild it, with
            // a key frame, on every later change.
            Err(err) if !enc.is_qsv() && changed_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) => {
                log!("encoder died after a bitrate change ({err:#}); changing the bitrate by rebuilding it from now on");
                quirks.dies = true;
                quirks.remember_rate(rate_adapter, &enc);
                changed_at = None;
                rate_cooldown_until = None;
                no_output_since = None;
                inflight = None;
                let prev_bitrate = enc.bitrate;
                // A failed 444 session already took the 420 retry branch above.
                enc = bridge.rebuild_encoder(gpu, w, h, fps, &cfg, quirks, prev_bitrate, false)?;
                if enc.preferred_input_size().unwrap_or((w, h)) != (pic_w, pic_h) {
                    return Ok(Next::Picture);
                }
                last_change = Instant::now();
                if pending.is_none() {
                    pending = Some(frame_meta.shown_at);
                }
                continue;
            }
            Err(err) if frames > 0 => {
                quirks.encode_failures += 1;
                if quirks.encode_failures <= ENCODE_TRIES {
                    log!(
                        "{}{} transient encode failure ({err:#}); rebuilding encoder ({}/{ENCODE_TRIES})",
                        enc.name, bridge.tag(), quirks.encode_failures
                    );
                    frames_since_rebuild = 0;
                    changed_at = None;
                    rate_cooldown_until = None;
                    no_output_since = None;
                    inflight = None;
                    let prev_bitrate = enc.bitrate;
                    let init_bitrate = if quirks.dies { prev_bitrate } else { max_bps };
                    drop(enc);
                    enc = match bridge.rebuild_encoder(gpu, w, h, fps, &cfg, quirks, init_bitrate, yuv444) {
                        Ok(e) => e,
                        Err(e) => {
                            log!("encoder rebuild failed ({e:#}); reopening picture");
                            let _ = bridge.reject_first(gpu, &mut quirks.failed_encoders);
                            return Ok(Next::Picture);
                        }
                    };
                    quirks.bind_rate(rate_adapter, &mut enc);
                    if !quirks.dies && prev_bitrate < max_bps {
                        enc.set_bitrate(prev_bitrate);
                    }
                    if enc.preferred_input_size().unwrap_or((w, h)) != (pic_w, pic_h) {
                        return Ok(Next::Picture);
                    }
                    let _ = info.send(info_msg(&enc, can444, max_bps));
                    if pending.is_none() {
                        pending = Some(frame_meta.shown_at);
                    }
                    continue;
                }
                if bridge.reject_first(gpu, &mut quirks.failed_encoders) {
                    log!("{}{} failed repeatedly ({err:#}); trying the next encoder", enc.name, bridge.tag());
                    quirks.encode_failures = 0;
                    return Ok(Next::Picture);
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        };
        no_output_since = None;
        let encoded_qpc = qpc();
        frames += 1;
        frames_since_rebuild += 1;
        if quirks.encode_failures > 0 && frames_since_rebuild >= 60 {
            quirks.encode_failures = 0;
        }
        let encode_us = frame_meta.t_enc.elapsed().as_micros() as u32;
        let host_us = ((qpc() - frame_meta.shown_at).max(0) as i128 * 1_000_000 / freq as i128) as u32;
        let budget = (enc.bitrate as usize / 8 / fps as usize).max(1);
        if frame_meta.refining {
            tiny_run = if refine_done(e.data.len(), budget) { tiny_run + 1 } else { 0 };
            refined.0 += 1;
            refined.1 += e.data.len();
            let len = e.data.len();
            flat_run = if enc.is_qsv() && refine_flat(len, last_refine_bytes, budget) { flat_run + 1 } else { 0 };
            last_refine_bytes = len;
            if tiny_run >= refine_tiny_run(fps) {
                log_refined(&refined, "nothing left to add");
                refine_until = None;
            } else if flat_run >= REFINE_FLAT_RUN {
                log_refined(&refined, "the encoder pads instead of adding detail");
                refine_until = None;
            }
        } else if !refine_done(e.data.len(), budget) {
            // Something changed that is worth filling in (a blinking caret is
            // not, and does not stop the filling in of what changed before).
            if refine_until.is_none() {
                refined = (0, 0, Instant::now());
            }
            refine_until = Some(Instant::now() + REFINE);
            tiny_run = 0;
            flat_run = 0;
            last_refine_bytes = 0;
        }
        let hevc = enc.format == Codec::Hevc;
        let hdr = FrameHeader { key: e.key, hevc, yuv444: enc.yuv444, width: w as u16, height: h as u16, host_us };
        if e.data.is_empty() {
            if e.key {
                sh.want_key.store(true, Ordering::Release);
            }
            continue;
        }
        if announce_444 {
            let _ = info.send(info_msg(&enc, can444, max_bps));
            announce_444 = false;
        }
        let outcome = tx.submit(generation, hdr, &e.data, budget, host_us, encode_us);
        let Some(f) = recovery.submitted(outcome) else { continue; };
        if !startup.reported { startup.report(Some(Instant::now())); }
        if let Some(p) = &probe && !p.started.load(Ordering::Acquire) { p.start(gpu)?; }
        if crate::trace::on() {
            // The encoder hands frames out in order, one in flight, so the
            // start time belongs to this frame unless it came late (rare).
            crate::trace::mark(f, "update", Some(frame_meta.shown_at));
            crate::trace::mark(f, "enc_start", Some(frame_meta.enc_start_qpc));
            crate::trace::mark(f, "encoded", Some(encoded_qpc));
            crate::trace::mark(f, "queued", None);
            crate::trace::value(f, "bytes", (e.data.len() + crate::proto::FRAME_HDR) as i64);
        }
    }
    Ok(Next::Capture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a hardware GPU supporting HEVC 4:4:4"]
    fn hevc444_real_adapter_probe() -> Result<()> {
        mf::init_thread()?;
        let gpu = Gpu::default_adapter()?;
        probe_hevc444(&gpu, (640, 360))?;
        probe_hevc444(&gpu, (1920, 1080))
    }

    #[test]
    fn first_frame_nudge_is_only_for_interactive_dxgi() {
        assert!(PipeShared::default().read_only);
        for backend in [Backend::Dxgi, Backend::Wgc, Backend::Window, Backend::Gdi] {
            assert!(!first_frame_nudge_allowed(backend, true));
            assert_eq!(first_frame_nudge_allowed(backend, false), backend == Backend::Dxgi);
        }
    }

    fn assert_four_corners(
        gpu: &Gpu, enc: &mut Encoder, bridge: &mut EncodeBridge, (w, h): (u32, u32), padded: (u32, u32),
    ) -> Result<()> {
        use crate::{capture::bgra_texture, decode::Decoder, nv12::ToNv12, torgb::ToRgb};
        let colors = [[24u8, 32, 218, 255], [28, 208, 32, 255], [216, 32, 25, 255], [35, 201, 215, 255]];
        let pixels: Vec<[u8; 4]> = (0..w*h).map(|i| colors[(i%w >= w/2) as usize + 2*(i/w >= h/2) as usize]).collect();
        let src = bgra_texture(gpu, w, h, 0)?;
        unsafe { gpu.ctx.UpdateSubresource(&src, 0, None, pixels.as_ptr().cast(), w*4, 0) };
        let yuv = nv12_texture(gpu, padded.0, padded.1)?;
        let convert = ToNv12::new_with_hdr(gpu, (w,h), 1.0)?;
        convert.run(gpu, &convert.make_views(gpu, &src, &yuv)?);
        let mut dec = Decoder::new_software(gpu, w, h, Codec::H264)?;
        let start = Instant::now();
        let pic = loop {
            anyhow::ensure!(start.elapsed() < Duration::from_secs(5), "no decoded first picture");
            let output = if bridge.has_pending_output(enc) { bridge.poll_output(enc, ENCODE_TIMEOUT)? }
                else { bridge.encode(gpu, enc, &yuv, 0, 1, ENCODE_TIMEOUT)? };
            if let Some(frame) = output && let Some(pic) = dec.decode(&frame.data)? { break pic; }
        };
        let rgb = bgra_texture(gpu, w, h, 0)?;
        let mut rtv = None;
        unsafe { gpu.device.CreateRenderTargetView(&rgb, None, Some(&mut rtv))?; }
        let rect = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        ToRgb::new(gpu)?.draw(gpu, &pic, (w,h), &rtv.unwrap(), rect)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { rgb.GetDesc(&mut desc); }
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        unsafe {
            let mut read = None;
            gpu.device.CreateTexture2D(&desc, None, Some(&mut read))?;
            let read = read.unwrap();
            gpu.ctx.CopyResource(&read, &rgb);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.ctx.Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let got = std::array::from_fn::<[u8;4],4,_>(|i| {
                let (x, y) = (w/4 + (i as u32 % 2)*w/2, h/4 + (i as u32 / 2)*h/2);
                *map.pData.byte_add((y*map.RowPitch + 4*x) as usize).cast::<[u8;4]>()
            });
            gpu.ctx.Unmap(&read, 0);
            for (got, want) in got.iter().zip(colors) {
                assert!((0..3).all(|c| got[c].abs_diff(want[c]) < 40), "wrong corner at {w}x{h}: {got:?} vs {want:?}");
            }
        }
        Ok(())
    }

    fn h264_test_config() -> PipeConfig {
        PipeConfig { max_fps: 30, max_bps: None, max_width: 0, enc: EncOptions::default(), hevc: false, viewer444: false }
    }

    #[test]
    fn warp_h264_four_corners_survive_size_change() -> Result<()> {
        let gpu = Gpu::warp()?;
        let mut quirks = RateQuirks::default();
        for adapter in Gpu::fallback_hardware_adapters(gpu.target_luid) {
            quirks.failed_encoders.push(unsafe { adapter.GetDesc1()? }.AdapterLuid);
        }
        for size in [(320,192), (192,320)] {
            let (mut enc, mut bridge, padded) =
                open_encoder_with_fallback(&gpu, size.0, size.1, 30, &h264_test_config(), &quirks, 2_000_000, false)?;
            assert!(matches!(bridge, EncodeBridge::Software { .. }));
            assert_four_corners(&gpu, &mut enc, &mut bridge, size, padded)?;
        }
        Ok(())
    }

    #[test]
    fn cross_adapter_first_picture_and_rejected_target_fall_back_to_software() -> Result<()> {
        let gpu = Gpu::warp()?;
        if Gpu::fallback_hardware_adapters(gpu.target_luid).is_empty() {
            eprintln!("SKIP cross-adapter hardware: no independent hardware adapter"); return Ok(());
        }
        let size = (320,192);
        let mut quirks = RateQuirks::default();
        loop {
            let (mut enc, mut bridge, padded) =
                open_encoder_with_fallback(&gpu, size.0, size.1, 30, &h264_test_config(), &quirks, 2_000_000, false)?;
            if matches!(bridge, EncodeBridge::Software { .. }) {
                anyhow::ensure!(!quirks.failed_encoders.is_empty(), "hardware adapters present but no H.264 bridge opened");
                assert_four_corners(&gpu, &mut enc, &mut bridge, size, padded)?;
                break;
            }
            assert!(matches!(bridge, EncodeBridge::CrossGpu { .. }));
            eprintln!("testing {}", bridge.tag());
            assert_four_corners(&gpu, &mut enc, &mut bridge, size, padded)?;
            // This MFT rejects DXGI texture input, so the real bridge returns a target-side error.
            let mut reject = Encoder::new_software(size.0, size.1, 30, 2_000_000)?;
            let nv12 = nv12_texture(&gpu, padded.0, padded.1)?;
            let err = bridge.encode(&gpu, &mut reject, &nv12, 0, 2, ENCODE_TIMEOUT).err().expect("target rejected texture");
            assert!(!err.is::<SourceReadback>(), "target rejection misclassified as source readback: {err:#}");
            assert!(bridge.reject_first(&gpu, &mut quirks.failed_encoders));
        }
        Ok(())
    }

    #[test]
    fn rate_quirks_defers_detection_to_first_real_adjustment_and_caches() {
        let adapter = LUID { LowPart: 0x5650_0006, HighPart: 0x7FFF_0006 };
        let enc_name = "test-vp06-encoder";
        let mut quirks = RateQuirks::default();
        quirks.load_cached(adapter, enc_name, Codec::H264, false);
        assert!(!quirks.rekeys && !quirks.dies);

        // Cold session: no rate change when controller keeps the startup bitrate.
        assert!(!should_change(20_000_000, 20_000_000, Duration::ZERO, quirks.rekeys || quirks.dies));
        // First real adjustment (>3%) passes through while quirks are unknown.
        assert!(should_change(20_000_000, 18_000_000, Duration::ZERO, quirks.rekeys || quirks.dies));

        // Once the first real adjustment reveals rekey-on-rate-change, persist it
        // and switch subsequent adjustments to expensive gating.
        quirks.rekeys = true;
        quirks.save_cached(adapter, enc_name, Codec::H264);

        let mut next = RateQuirks::default();
        next.load_cached(adapter, enc_name, Codec::H264, false);
        assert!(next.rekeys && !next.dies);
        assert!(!should_change(18_000_000, 16_000_000, Duration::from_secs(2), next.rekeys || next.dies));
        assert!(should_change(18_000_000, 14_000_000, Duration::from_secs(1), next.rekeys || next.dies));

        // Recording `dies` is inherited by MFT encoders but never by QSV.
        next.dies = true;
        next.save_cached(adapter, enc_name, Codec::H264);
        let mut mft = RateQuirks::default();
        mft.load_cached(adapter, enc_name, Codec::H264, false);
        assert!(mft.rekeys && mft.dies);
        let mut qsv = RateQuirks::default();
        qsv.load_cached(adapter, enc_name, Codec::H264, true);
        assert!(qsv.rekeys && !qsv.dies);
    }

    #[test]
    fn pic_ring_slots_never_overwrite_in_flight_texture() {
        let mut s = super::PicRingSlots::new(4);
        assert_eq!(s.write_slot(), 0);
        // Frame 1 captured and skipped before encode: stays on write slot 0.
        s.mark_written();
        assert_eq!(s.write_slot(), 0);
        s.mark_written();
        assert_eq!(s.encode_slot(), 0);
        // Submitting slot 0 advances write_slot to 1 while slot 0 stays ready for refines.
        s.after_encode(0);
        assert_eq!(s.write_slot(), 1);
        assert_eq!(s.encode_slot(), 0);
        // Still-screen refine re-encodes slot 0 without moving write_slot off idle slot 1.
        s.after_encode(s.encode_slot());
        assert_eq!(s.write_slot(), 1);
        assert_eq!(s.encode_slot(), 0);
        // Next motion frame writes to slot 1 (distinct from slot 0), encodes it, advances to 2.
        s.mark_written();
        let idx = s.encode_slot();
        assert_eq!(idx, 1);
        s.after_encode(idx);
        assert_eq!(s.write_slot(), 2);
        // Wraps cleanly around the 4-slot ring.
        for expected in [2, 3, 0] {
            assert_eq!(s.write_slot(), expected);
            s.mark_written();
            let e = s.encode_slot();
            assert_eq!(e, expected);
            s.after_encode(e);
        }
        assert_eq!(s.write_slot(), 1);
    }

    #[test]
    fn copy_nv12_planes_handles_matching_and_mismatched_pitches() {
        let (w, h) = (4usize, 4usize);
        let rows = h + h / 2; // 4 Y + 2 UV = 6 rows
        let src_pitch = 8usize;
        let mut src = vec![0xAAu8; rows * src_pitch];
        for r in 0..rows {
            for c in 0..w {
                src[r * src_pitch + c] = (r * 16 + c + 1) as u8;
            }
        }
        // 1. Mismatched pitch -> tightly packed (dst_pitch == w)
        let mut packed = vec![0u8; rows * w];
        unsafe { super::copy_nv12_planes(src.as_ptr(), src_pitch, packed.as_mut_ptr(), w, w, h) };
        for r in 0..rows {
            for c in 0..w {
                assert_eq!(packed[r * w + c], (r * 16 + c + 1) as u8);
            }
        }
        // 2. Matching pitch -> bulk copy preserves active pixels
        let mut same = vec![0u8; rows * src_pitch];
        unsafe { super::copy_nv12_planes(src.as_ptr(), src_pitch, same.as_mut_ptr(), src_pitch, w, h) };
        assert_eq!(same, src);
    }

    #[test]
    fn software_bridge_readback_cache_reuses_unchanged_slot_gen() {
        assert!(super::should_readback_nv12(None, 0, 1));
        assert!(super::should_readback_nv12(Some((0, 0)), 0, 0), "gen 0 never hits cache");
        assert!(!super::should_readback_nv12(Some((0, 1)), 0, 1), "same (slot, gen) skips GPU readback");
        assert!(super::should_readback_nv12(Some((0, 1)), 1, 1), "different slot forces readback");
        assert!(super::should_readback_nv12(Some((0, 1)), 0, 2), "newer generation forces readback");
    }

    #[test]
    fn pic_ring_slots_ready_idx_is_none_until_first_mark_written() {
        let mut s = super::PicRingSlots::new(4);
        assert!(s.ready_idx.is_none());
        assert_eq!(s.slot_generation(s.encode_slot()), 0);
        s.mark_written();
        assert_eq!(s.ready_idx, Some(0));
        assert_eq!(s.slot_generation(0), 1);
    }

    #[test]
    fn allow_dxgi_fp16_suppresses_winlogon_and_mismatched_key_only() {
        let key = |desktop: Option<&str>, display: &str| (desktop.map(str::to_owned), display.to_owned());
        let winlogon_d1 = key(Some("Winlogon"), r"\\.\DISPLAY1");
        let default_d1 = key(Some("Default"), r"\\.\DISPLAY1");
        let default_d2 = key(Some("Default"), r"\\.\DISPLAY2");

        // Winlogon / non-user desktop never requests FP16 even before any mismatch.
        assert!(!super::allow_dxgi_fp16(false, &winlogon_d1, None));
        // Normal user desktop allows FP16 when not suppressed.
        assert!(super::allow_dxgi_fp16(true, &default_d1, None));
        // Suppressed (desktop, display) stays on SDR.
        let mut suppressed = Some(default_d1.clone());
        assert!(!super::allow_dxgi_fp16(true, &default_d1, suppressed.as_ref()));
        // Switching displays or returning from another desktop clears suppression and re-enables HDR.
        if suppressed.as_ref() != Some(&default_d2) {
            suppressed = None;
        }
        assert!(suppressed.is_none());
        assert!(super::allow_dxgi_fp16(true, &default_d2, suppressed.as_ref()));
        let mut winlogon_suppressed = Some(winlogon_d1);
        if winlogon_suppressed.as_ref() != Some(&default_d1) {
            winlogon_suppressed = None;
        }
        assert!(super::allow_dxgi_fp16(true, &default_d1, winlogon_suppressed.as_ref()));
        // Clearing suppression after HDR frames arrive re-enables FP16 on the same display.
        let mut reenabled = Some(default_d1.clone());
        assert!(!super::allow_dxgi_fp16(true, &default_d1, reenabled.as_ref()));
        reenabled = None;
        assert!(super::allow_dxgi_fp16(true, &default_d1, reenabled.as_ref()));
    }

    fn wgc_open_error(hr: windows::core::HRESULT, target: Option<WgcTarget>) -> anyhow::Error {
        anyhow::Error::new(windows::core::Error::from_hresult(hr))
            .context(WgcOpen(target)).context(Backend::Wgc)
    }

    fn selected_monitor(id: &str, name: &str) -> Msg {
        use crate::proto::MonitorDesc;
        Msg::Monitors { current: 1, list: vec![MonitorDesc::default(),
            MonitorDesc { id: id.into(), name: name.into(), ..Default::default() }] }
    }

    #[test]
    fn issue68_wgc_open_rechecks_once_then_uses_only_the_same_exact_dxgi_output() {
        let now = Instant::now();
        for private in [false, true] {
            let sh = PipeShared::default();
            if private { sh.monitors.protect("a".into(), false); }
            let exact = sh.monitors.requires_exact_output();
            let snapshot = selected_monitor("a", "DISPLAY2");
            let selected = |r: &Recovery| r.wgc_target(&sh.monitors, &snapshot, exact, 0, true);
            let target = selected(&Recovery::default()).unwrap();
            assert_eq!(target, if private { WgcTarget::Private("a".into()) }
                else { WgcTarget::Normal { id: "a".into(), name: "DISPLAY2".into() } });
            let error = wgc_open_error(E_INVALIDARG, Some(target.clone()));
            let oom = wgc_open_error(E_OUTOFMEMORY, Some(target.clone()));
            let grab = anyhow::Error::new(windows::core::Error::from_hresult(E_INVALIDARG)).context(Backend::Wgc);
            for streamed in [false, true] {
                let mut r = Recovery { streamed, ..Recovery::default() };
                let deadline = r.begin(now);
                let current = Some(&target);
                assert_eq!(r.retry_wgc_open(now, &grab, current, &sh, 0), None);
                assert_eq!(r.retry_wgc_open(now, &oom, current, &sh, 0), None);
                assert_eq!(r.retry_wgc_open(now, &wgc_open_error(E_INVALIDARG, None), None, &sh, 0), None);
                let changed = if private { WgcTarget::Private("b".into()) }
                    else { WgcTarget::Normal { id: "b".into(), name: "DISPLAY2".into() } };
                assert_eq!(r.retry_wgc_open(now, &error, Some(&changed), &sh, 0), Some(WgcStep::Reselect));
                assert_eq!(r.retry_wgc_open(now, &error, None, &sh, 0), Some(WgcStep::Reselect));
                assert!(r.retry.is_none() && r.wgc_retry_target.is_none());
                assert_eq!(capture_backend(r.retry, true, false, exact), Backend::Wgc);
                for (step, backend) in [(WgcStep::Retry, Backend::Wgc), (WgcStep::Fallback, Backend::Dxgi)] {
                    assert_eq!(r.retry_wgc_open(now, &error, current, &sh, 0), Some(step));
                    assert!(r.check(deadline).is_err());
                    r.before_open(&sh, false);
                    r.prepare_wgc(selected(&r).as_ref(), "DISPLAY2").unwrap();
                    assert_eq!(capture_backend(r.retry, true, false, exact), backend);
                    assert_eq!(r.submitted(SubmitOutcome::Rejected), None);
                    // A new picture (including a quality change) calls begin again.
                    assert_eq!(r.begin(now + Duration::from_secs(7)), deadline);
                    assert_eq!(r.streamed, streamed);
                }
                assert_eq!(r.retry_wgc_open(now, &error, current, &sh, 0), None);
                assert_eq!(r.retry_wgc_open(deadline, &error, current, &sh, 0), None);
                assert_eq!(r.retry, Some(Backend::Dxgi));
                assert_eq!(r.deadline, Some(deadline));
                assert_eq!(r.fallback(Backend::Dxgi, exact, &error), None);
                assert_eq!(r.submitted(SubmitOutcome::Accepted(1)), Some(1));
                assert!(r.wgc_retry_target.is_none() && r.retry.is_none() && r.deadline.is_none());
                r.begin(now);
                assert_eq!(r.retry_wgc_open(now, &error, current, &sh, 0), Some(WgcStep::Retry));
                assert_eq!(r.submitted(SubmitOutcome::Accepted(2)), Some(2));
                assert!(r.wgc_retry_target.is_none() && r.retry.is_none() && r.deadline.is_none());
                r.restrict(now);
                assert_eq!(r.retry_wgc_open(now, &error, current, &sh, 0), None);
            }
        }
    }

    #[test]
    fn issue68_wgc_open_budget_and_startup_timeout_go_straight_to_dxgi() {
        let now = Instant::now();
        let sh = PipeShared::default();
        for target in [WgcTarget::Private("a".into()), WgcTarget::Detached { id: "a".into(), name: "DISPLAY2".into() },
            WgcTarget::Normal { id: "a".into(), name: "DISPLAY2".into() }] {
            let invalid = wgc_open_error(E_INVALIDARG, Some(target.clone()));
            let timeout = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::TimedOut))
                .context("WGC agent startup").context(WgcOpen(Some(target.clone()))).context(Backend::Wgc);
            for (elapsed, expected) in [(3999, WgcStep::Retry), (4000, WgcStep::Retry),
                (4001, WgcStep::Fallback), (8000, WgcStep::Fallback), (9000, WgcStep::Fallback)] {
                let mut r = Recovery::default();
                let deadline = r.begin(now);
                let at = now + Duration::from_millis(elapsed);
                assert_eq!(r.retry_wgc_open(at, &invalid, Some(&target), &sh, 0), Some(expected));
                if elapsed <= 4000 {
                    assert_eq!(r.retry_wgc_open(deadline, &invalid, Some(&target), &sh, 0), Some(WgcStep::Fallback));
                }
                assert_eq!(r.retry, Some(Backend::Dxgi));
                assert_eq!(r.retry_wgc_open(deadline, &invalid, Some(&target), &sh, 0), None);
                assert_eq!(r.deadline, Some(deadline));
            }
            for second in [false, true] {
                let mut r = Recovery::default();
                r.begin(now);
                if second { assert_eq!(r.retry_wgc_open(now, &invalid, Some(&target), &sh, 0), Some(WgcStep::Retry)); }
                assert_eq!(r.retry_wgc_open(now, &timeout, Some(&target), &sh, 0), Some(WgcStep::Fallback));
                assert_eq!(r.retry, Some(Backend::Dxgi));
            }
        }
    }

    #[test]
    fn issue68_expired_capture_restarts_only_for_a_new_unrestricted_target() {
        let now = Instant::now();
        for case in ["refresh", "private", "display", "window"] {
            for restricted in [false, true] {
                let sh = PipeShared::default();
                match case {
                    "refresh" => sh.monitors.request_reopen(),
                    "private" => sh.monitors.protect("a".into(), true),
                    "display" => crate::monitors::set_wanted_id(&sh.monitors, Some("b".into()), true),
                    "window" => sh.target_window_changed.store(true, Ordering::Release),
                    _ => unreachable!(),
                }
                let mut r = Recovery { dxgi_attempted: true, ..Recovery::default() };
                if restricted { r.restrict(now); }
                let end = r.begin(now);
                assert!(r.retry_switch(&sh, true));
                assert_eq!(r.deadline, Some(end));
                let restart = !restricted && matches!(case, "display" | "window");
                assert_eq!(r.retry_switch(&sh, false), restart, "{case}, restricted={restricted}");
                if restart {
                    assert!(r.deadline.is_none() && !r.dxgi_attempted);
                    assert!(capture_changed(&sh, 0), "the new target must still be pending");
                } else {
                    assert_eq!(r.deadline, Some(end));
                    assert!(r.check(end).is_err());
                    if !restricted { assert!(!crate::monitors::switch_pending(&sh.monitors)); }
                }
            }
        }
    }

    #[test]
    fn issue68_stale_detached_error_never_hides_private_loss_or_spends_dxgi() {
        for guarded in [None, Some(false), Some(true)] {
            let sh = PipeShared { monitors: crate::monitors::Selection::detached("a".into()), ..Default::default() };
            if let Some(guarded) = guarded { sh.monitors.protect_sibling("a", "main", "owner", guarded); }
            let mut r = Recovery { retry: Some(Backend::Dxgi),
                wgc_retry_target: Some(WgcTarget::Detached { id: "a".into(), name: "DISPLAY1".into() }),
                ..Recovery::default() };
            let end = r.begin(Instant::now());
            let missing = || Err(crate::monitors::DisplayUnavailable.into());
            assert!(r.dispatch(&sh, 0, Backend::Dxgi, missing()).unwrap_err().is::<crate::monitors::DisplayUnavailable>());
            if guarded.is_none() {
                assert!(!r.dispatch(&sh, 0, Backend::Dxgi, Ok(false)).unwrap());
                assert_eq!(r.retry, Some(Backend::Dxgi), "reselect the same ID with the queued backend");
                crate::monitors::set_wanted_id(&sh.monitors, Some("b".into()), true);
                assert!(!r.dispatch(&sh, 0, Backend::Dxgi, missing()).unwrap());
                assert!(r.retry.is_none() && r.wgc_retry_target.is_none());
            } else {
                sh.monitors.request_reopen();
                assert!(r.dispatch(&sh, 0, Backend::Dxgi, missing()).unwrap_err().is::<crate::monitors::DisplayUnavailable>());
            }
            assert!(!r.dxgi_attempted);
            assert_eq!(r.deadline, Some(end));
        }
    }

    #[test]
    fn issue68_dxgi_grace_begins_only_after_reverify_and_survives_sdr_reopen() {
        let sh = PipeShared::default();
        for streamed in [false, true] {
            let expired = Instant::now();
            let mut r = Recovery { deadline: Some(expired), streamed, ..Recovery::default() };
            assert!(!r.dispatch(&sh, 0, Backend::Dxgi, Ok(false)).unwrap());
            assert!(!r.dxgi_attempted);
            assert_eq!(r.deadline, Some(expired));
            r.retry = Some(Backend::Dxgi);
            assert!(r.dispatch(&sh, 0, Backend::Dxgi, Ok(true)).unwrap());
            assert!(r.dxgi_attempted);
            let end = r.deadline.unwrap();
            assert!(end >= expired + Duration::from_millis(2500));
            r.after_capture();
            assert_eq!(capture_backend(r.retry, true, false, false), Backend::Dxgi);
            assert!(r.dispatch(&sh, 0, Backend::Dxgi, Ok(true)).unwrap());
            assert_eq!(r.deadline, Some(end));
            r.submitted(SubmitOutcome::Accepted(1));
            r.after_capture();
            assert_eq!(capture_backend(r.retry, true, false, false), Backend::Wgc);
        }
    }

    #[test]
    fn issue68_agent_wait_caps_respect_restricted_access_deadline() {
        use crate::wgc::start_deadline;
        let now = Instant::now();
        let end = now + Duration::from_secs(8);
        assert_eq!(start_deadline(now, end, false), now + Duration::from_secs(2));
        assert_eq!(start_deadline(now, end, true), now + Duration::from_secs(5));
        let mut r = Recovery::default();
        r.restrict(now);
        let end = r.begin(now);
        assert_eq!(start_deadline(now, end, r.restricted), now + Duration::from_secs(3));
        for restricted in [false, true] {
            assert_eq!(start_deadline(end - Duration::from_millis(50), end, restricted), end);
            assert_eq!(start_deadline(end, end, restricted), end);
        }
    }

    #[test]
    fn issue68_dxgi_grace_is_one_shot_until_a_picture_is_accepted() {
        let now = Instant::now();
        for elapsed in [0, 6, 8, 10] {
            let mut r = Recovery::default();
            let deadline = r.begin(now);
            let at = now + Duration::from_secs(elapsed);
            assert!(r.reserve_dxgi(at));
            let end = deadline.max(at + Duration::from_millis(2500));
            assert_eq!(r.deadline, Some(end));
            assert!(r.check(end - Duration::from_millis(1)).is_ok());
            r.submitted(SubmitOutcome::Rejected);
            assert!(!r.reserve_dxgi(end));
            assert_eq!(r.deadline, Some(end));
            assert!(r.check(end).is_err());
            r.submitted(SubmitOutcome::Accepted(1));
            assert!(r.reserve_dxgi(end));
        }
    }

    #[test]
    fn issue68_restricted_capture_never_gets_dxgi_grace() {
        let now = Instant::now();
        let mut r = Recovery::default();
        r.restrict(now);
        let deadline = now + Duration::from_secs(3);
        for at in [now, deadline, deadline + Duration::from_secs(1)] {
            assert!(!r.reserve_dxgi(at));
            assert_eq!(r.deadline, Some(deadline));
        }
        assert!(r.check(deadline).is_err());
    }

    #[test]
    fn issue68_normal_target_requires_a_user_full_screen_and_an_identifiable_output() {
        let mut r = Recovery::default();
        let sel = crate::monitors::Selection::default();
        let snapshot = selected_monitor("a", "DISPLAY2");
        for (exact, hwnd, user) in [(true, 0, true), (false, 42, true), (false, 0, false)] {
            assert_eq!(r.wgc_target(&sel, &snapshot, exact, hwnd, user), None);
        }
        for invalid in [selected_monitor("", "DISPLAY2"), selected_monitor("a", ""),
            Msg::Monitors { current: 1, list: vec![] }] {
            assert_eq!(r.wgc_target(&sel, &invalid, false, 0, true), None);
        }
        let detached = crate::monitors::Selection::detached("a".into());
        assert_eq!(r.wgc_target(&detached, &snapshot, detached.requires_exact_output(), 0, true), None);
        detached.protect_sibling("a", "primary", "owner", true);
        assert!(detached.needs_output_bound_capture());
        assert_eq!(r.wgc_target(&detached, &snapshot, detached.needs_output_bound_capture(), 0, true), None);
        r.restrict(Instant::now());
        assert_eq!(r.wgc_target(&sel, &snapshot, false, 0, true), None);
    }

    #[test]
    fn issue68_obsolete_open_error_cannot_retry_or_end_the_new_capture() {
        let now = Instant::now();
        let target = WgcTarget::Normal { id: "a".into(), name: "DISPLAY2".into() };
        let error = wgc_open_error(E_INVALIDARG, Some(target.clone()));
        for case in ["switch", "window", "stop", "blocked", "resumed", "id", "name", "pin"] {
            let sh = PipeShared::default();
            let mut r = Recovery::default();
            let deadline = r.begin(now);
            assert_eq!(r.retry_wgc_open(now, &error, Some(&target), &sh, 0), Some(WgcStep::Retry));
            let mut current = target.clone();
            match case {
                "switch" => sh.monitors.request_reopen(),
                "window" => sh.target_window_changed.store(true, Ordering::Release),
                "stop" => sh.stop.store(true, Ordering::Relaxed),
                "blocked" => assert!(sh.output.block()),
                "resumed" => { assert!(sh.output.block()); sh.output.resume(); }
                "id" => current = WgcTarget::Normal { id: "b".into(), name: "DISPLAY2".into() },
                "name" => current = WgcTarget::Normal { id: "a".into(), name: "DISPLAY3".into() },
                "pin" => current = WgcTarget::Private("a".into()),
                _ => unreachable!(),
            }
            assert_eq!(r.retry_wgc_open(now, &error, Some(&current), &sh, 0), Some(WgcStep::Reselect), "{case}");
            assert!(r.wgc_retry_target.is_none() && r.retry.is_none(), "{case}");
            assert_eq!(r.deadline, Some(deadline));
        }
    }

    #[test]
    fn issue68_reselection_discards_only_the_old_attempt_before_backend_choice() {
        let now = Instant::now();
        let target = WgcTarget::Normal { id: "a".into(), name: "DISPLAY2".into() };
        for backend in [Backend::Wgc, Backend::Dxgi] {
            let fresh = || Recovery { wgc_retry_target: Some(target.clone()), retry: Some(backend),
                deadline: Some(now + Duration::from_secs(8)), ..Recovery::default() };
            let sh = PipeShared::default();
            let mut r = fresh();
            r.before_open(&sh, true);
            assert!(r.wgc_retry_target.is_none() && r.retry.is_none());
            for hwnd in [42, 0] {
                let mut r = fresh();
                sh.target_window.store(hwnd, Ordering::Release);
                sh.target_window_changed.store(true, Ordering::Release);
                r.before_open(&sh, false);
                assert!(r.wgc_retry_target.is_none() && r.retry.is_none());
                assert_eq!(r.deadline, fresh().deadline);
            }
            let mut r = fresh();
            sh.monitors.request_reopen();
            r.before_open(&sh, false);
            assert!(r.wgc_retry_target.is_none() && r.retry.is_none());
            for snapshot in [selected_monitor("b", "DISPLAY2"), selected_monitor("a", "DISPLAY3")] {
                let mut r = fresh();
                let new = r.wgc_target(&sh.monitors, &snapshot, false, 0, true);
                let Some(WgcTarget::Normal { name, .. }) = &new else { panic!("missing normal target"); };
                r.prepare_wgc(new.as_ref(), name).unwrap();
                assert!(r.wgc_retry_target.is_none() && r.retry.is_none());
            }
            let mut r = fresh();
            assert!(r.prepare_wgc(Some(&target), "DISPLAY3").unwrap_err().is::<crate::monitors::DisplayPending>());
            assert!(r.wgc_retry_target.is_none() && r.retry.is_none());
            let mut r = fresh();
            assert!(r.wait_for_output(false, &crate::monitors::NoDisplay.into(), false));
            r.after_output_wait(now);
            assert!(r.wgc_retry_target.is_none() && r.retry.is_none() && r.deadline.is_none());
        }
    }

    #[test]
    fn issue68_same_pin_after_a_b_a_must_not_inherit_dxgi_or_clear_denied_recovery() {
        let sh = PipeShared::default();
        sh.monitors.protect("a".into(), false);
        let target = WgcTarget::Private("a".into());
        let mut r = Recovery { retry: Some(Backend::Dxgi), wgc_retry_target: Some(target.clone()),
            ..Recovery::default() };
        let now = Instant::now();
        let deadline = r.begin(now);
        sh.monitors.protect("b".into(), true);
        sh.monitors.protect("a".into(), true);
        assert_eq!(r.wgc_target(&sh.monitors, &crate::monitors::message(&sh.monitors), true, 0, true), Some(target));
        r.before_open(&sh, false);
        assert!(r.wgc_retry_target.is_none() && r.retry.is_none());
        assert_eq!(r.deadline, Some(deadline));
        let denied = anyhow::Error::new(windows::core::Error::from_hresult(E_ACCESSDENIED)).context(Backend::Dxgi);
        assert!(r.recheck(now, &denied));
        r.before_open(&sh, false);
        r.prepare_wgc(None, "DISPLAY2").unwrap();
        assert!(r.restricted && r.retry == Some(Backend::Dxgi));
        assert_eq!(r.deadline, Some(now + Duration::from_secs(3)));
    }

    #[test]
    fn issue52_only_acquire_invalid_call_reopens_dxgi_within_the_same_deadline() {
        use windows::Win32::Graphics::Dxgi::DXGI_ERROR_INVALID_CALL;
        let invalid = || anyhow::Error::new(windows::core::Error::from_hresult(DXGI_ERROR_INVALID_CALL));
        let open = invalid().context("DuplicateOutput").context(Backend::Dxgi);
        let grab = invalid().context(crate::capture::AcquireFrameInvalidCall).context(Backend::Dxgi);
        assert_eq!(grab.downcast_ref::<windows::core::Error>().unwrap().code(), DXGI_ERROR_INVALID_CALL);
        let now = Instant::now();
        for exact in [false, true] {
            for streamed in [false, true] {
                let mut r = Recovery::default();
                r.begin(now);
                if streamed { assert_eq!(r.submitted(SubmitOutcome::Accepted(0)), Some(0)); }
                assert!(!r.recheck(now, &open));
                assert_eq!(r.fallback(Backend::Dxgi, exact, &open), None);
                let deadline = r.begin(now);
                for elapsed in [0, 2, 7] {
                    let at = now + Duration::from_secs(elapsed);
                    assert!(r.recheck(at, &grab));
                    assert_eq!(r.retry, Some(Backend::Dxgi));
                    assert_eq!(r.fallback(Backend::Dxgi, exact, &grab), None);
                    assert_eq!(r.begin(at), deadline);
                    assert!(r.check(at).is_ok());
                }
                let failure = r.failure(exact, r.check(deadline).unwrap_err());
                if exact {
                    assert!(failure.is::<crate::monitors::DisplayUnavailable>());
                    assert_eq!(failure.downcast_ref::<ExactCaptureUnavailable>().unwrap().interrupted, streamed);
                } else {
                    assert!(failure.is::<CaptureFailed>());
                    assert!(!failure.is::<ExactCaptureUnavailable>());
                }
            }
        }
    }

    #[test]
    fn issue52_only_queued_pictures_end_recovery_and_mark_an_interruption() {
        let mut r = Recovery::default();
        let now = Instant::now();
        r.restrict(now);
        let deadline = r.begin(now);
        assert_eq!(r.submitted(SubmitOutcome::Rejected), None);
        assert!(r.restricted && !r.streamed);
        assert!(r.check(deadline).is_err());
        assert_eq!(r.submitted(SubmitOutcome::Accepted(0)), Some(0));
        assert!(r.streamed && !r.restricted && r.deadline.is_none());
        r.begin(deadline);
        assert_eq!(r.submitted(SubmitOutcome::Rejected), None);
        assert!(r.streamed && r.deadline.is_some());
        let missing = r.failure(true, crate::monitors::DisplayUnavailable.into());
        assert!(!missing.is::<ExactCaptureUnavailable>());
    }

    #[test]
    fn issue11_stalled_capture_advances_only_on_authorized_outputs() {
        use Backend::*;
        let recovery = Recovery::default();
        let timeout = std::io::Error::from(std::io::ErrorKind::TimedOut).into();
        let unsupported = windows::core::Error::from_hresult(DXGI_ERROR_UNSUPPORTED).into();
        for e in [&timeout, &unsupported] {
            assert_eq!(recovery.fallback(Wgc, true, e), Some(Dxgi));
            assert_eq!(recovery.fallback(Dxgi, true, e), None);
            assert_eq!(recovery.fallback(Dxgi, false, e), Some(Gdi));
            assert_eq!(recovery.fallback(Window, false, e), None);
            assert_eq!(recovery.fallback(Gdi, false, e), None);
        }
        assert_eq!(capture_backend(None, true, true, false), Gdi);
        assert_ne!(capture_backend(None, true, true, true), Gdi);
        let broken = std::io::Error::from(std::io::ErrorKind::BrokenPipe).into();
        use windows::Win32::Foundation::{ERROR_NOT_SUPPORTED, ERROR_SERVICE_DOES_NOT_EXIST};
        let no_service = windows::core::Error::from_hresult(ERROR_SERVICE_DOES_NOT_EXIST.to_hresult()).into();
        let not_supported = windows::core::Error::from_hresult(ERROR_NOT_SUPPORTED.to_hresult()).into();
        let no_class = windows::core::Error::from_hresult(CLASS_E_CLASSNOTAVAILABLE).into();
        let unavailable = anyhow::Error::msg(crate::wgc::Unavailable);
        let restricted = Recovery { restricted: true, ..Recovery::default() };
        for e in [&broken, &no_service, &not_supported, &no_class, &unavailable] {
            assert_eq!(recovery.fallback(Wgc, false, e), Some(Dxgi));
            assert_eq!(recovery.fallback(Wgc, true, e), Some(Dxgi));
            assert_eq!(restricted.fallback(Wgc, false, e), None);
            assert_eq!(recovery.fallback(Window, false, e), None);
            assert_eq!(recovery.fallback(Dxgi, false, e), None);
        }
        assert_eq!(recovery.fallback(Wgc, false, &anyhow!("unknown")), None);
        assert_eq!(recovery.fallback(Dxgi, false, &anyhow!("unknown")), None);
    }

    #[test]
    fn issue11_only_confirmed_no_display_and_active_rdp_can_wait() {
        let mut recovery = Recovery::default();
        let absent = crate::monitors::NoDisplay.into();
        let timeout = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::TimedOut)).context(Backend::Dxgi);
        assert!(recovery.wait_for_output(false, &absent, false));
        assert!(!recovery.wait_for_output(true, &absent, false));
        assert!(!recovery.wait_for_output(false, &crate::monitors::DisplayUnavailable.into(), true));
        let pending = anyhow::Error::msg(crate::monitors::DisplayPending);
        assert!(!recovery.wait_for_output(false, &pending, false));
        assert!(!recovery.wait_for_output(true, &pending, true));
        assert!(!recovery.wait_for_output(false, &timeout, false));
        assert!(!recovery.wait_for_output(false, &timeout, true));
        assert!(!recovery.wait_for_output(true, &timeout, true));
        recovery.restrict(Instant::now());
        assert!(!recovery.wait_for_output(false, &absent, false));
        let denied = recovery.check(recovery.deadline.unwrap()).unwrap_err();
        assert!(!recovery.wait_for_output(false, &denied, false));
        assert!(recovery.wait_for_output(false, &denied, true));
    }

    #[test]
    fn issue11_transient_desktop_errors_keep_the_backend_and_deadline() {
        use Backend::*;
        let now = Instant::now();
        for code in [E_ACCESSDENIED, DXGI_ERROR_ACCESS_DENIED, DXGI_ERROR_SESSION_DISCONNECTED] {
            let mut r = Recovery::default();
            r.begin(now);
            let err = anyhow::Error::new(windows::core::Error::from_hresult(code)).context(Dxgi);
            assert_eq!(r.fallback(Wgc, false, &err), None);
            assert_eq!(r.fallback(Dxgi, false, &err), None);
            assert!(r.recheck(now, &err));
            assert!(r.wait_for_output(false, &err, true));
            assert!(!r.wait_for_output(true, &err, true));
            assert!(!r.wait_for_output(false, &err, false));
            assert!(r.recheck(now + Duration::from_secs(1), &err));
            assert_eq!(capture_backend(r.retry, true, true, r.restricted), Dxgi);
            assert_eq!(r.fallback(Dxgi, false, &windows::core::Error::from_hresult(DXGI_ERROR_UNSUPPORTED).into()), None);
            assert!(r.check(now + Duration::from_secs(2)).is_ok());
            assert!(r.check(now + Duration::from_secs(3)).is_err());
        }
        let mut r = Recovery::default();
        let deadline = r.begin(now);
        for code in [DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET] {
            let err = anyhow::Error::new(windows::core::Error::from_hresult(code)).context(Wgc);
            assert!(r.recheck(now, &err));
            assert_eq!(r.begin(now + Duration::from_secs(2)), deadline);
        }
        assert!(r.check(deadline).is_err());
    }

    #[test]
    fn issue90_returning_to_default_clears_restricted_state_after_wait() {
        let now = Instant::now();
        let mut r = Recovery::default();
        let denied = anyhow::Error::new(windows::core::Error::from_hresult(E_ACCESSDENIED)).context(Backend::Dxgi);
        assert!(r.recheck(now, &denied));
        assert!(r.wait_for_output(false, &denied, true));
        assert!(!r.wait_for_output(true, &denied, true));
        r.after_output_wait(now + Duration::from_millis(500));
        assert!(r.restricted);
        assert!(!r.can_reserve_dxgi());
        r.clear_restricted();
        assert!(!r.restricted);
        assert!(r.deadline.is_none());
        assert!(r.can_reserve_dxgi());
        let sel = crate::monitors::Selection::default();
        let snapshot = selected_monitor("a", "DISPLAY2");
        assert!(r.wgc_target(&sel, &snapshot, false, 0, true).is_some());
    }

    #[test]
    fn privacy_physical_active_reconcile_is_bounded_and_throttled() {
        let phys_err = anyhow::Error::new(crate::monitors::DisplayUnavailable)
            .context(crate::monitors::CCD_PHYSICAL_ACTIVE)
            .context("open:confirm_private");
        let reopen_phys_err = anyhow::Error::new(crate::monitors::DisplayUnavailable)
            .context(crate::monitors::CCD_PHYSICAL_ACTIVE)
            .context("should_reopen");
        let empty_err = anyhow::Error::new(crate::monitors::DisplayUnavailable)
            .context(crate::monitors::CCD_EMPTY)
            .context("open:confirm_private");
        let pin_err = anyhow::Error::new(crate::monitors::DisplayUnavailable)
            .context("ccd_pin_missing")
            .context("should_reopen");

        assert!(is_ccd_physical_active(&phys_err));
        assert!(is_ccd_physical_active(&reopen_phys_err));
        assert!(!is_ccd_physical_active(&empty_err));
        assert!(!is_ccd_physical_active(&pin_err));

        let mut r = Recovery::default();
        let t0 = Instant::now();
        let d0 = r.begin(t0);
        // Attempt 1 allowed immediately, then throttled until PRIVACY_RECONCILE_INTERVAL elapses.
        assert_eq!(r.privacy_reconcile_step(t0), PrivacyReconcileStep::Reconcile);
        r.record_privacy_reconcile(t0);
        let shift = Duration::from_secs(2);
        r.extend_deadline(shift);
        assert_eq!(r.deadline, Some(d0 + shift));
        assert_eq!(r.privacy_reconcile_step(t0 + Duration::from_millis(200)), PrivacyReconcileStep::Throttle);

        // Attempt 2 and Attempt 3 succeed after cooldown.
        let t1 = t0 + PRIVACY_RECONCILE_INTERVAL;
        assert_eq!(r.privacy_reconcile_step(t1), PrivacyReconcileStep::Reconcile);
        r.record_privacy_reconcile(t1);
        let t2 = t1 + PRIVACY_RECONCILE_INTERVAL;
        assert_eq!(r.privacy_reconcile_step(t2), PrivacyReconcileStep::Reconcile);
        r.record_privacy_reconcile(t2);

        // After hitting MAX_PRIVACY_RECONCILE_ATTEMPTS, allow one settle window then fail-closed.
        assert_eq!(r.privacy_reconcile_step(t2 + Duration::from_millis(200)), PrivacyReconcileStep::Throttle);
        assert_eq!(r.privacy_reconcile_step(t2 + PRIVACY_RECONCILE_INTERVAL), PrivacyReconcileStep::Exhausted);

        // A successful picture resets the reconcile budget for future incidents.
        assert_eq!(r.submitted(SubmitOutcome::Accepted(1)), Some(1));
        assert_eq!(r.privacy_reconcile_attempts, 0);
        assert_eq!(r.privacy_reconcile_step(t2 + PRIVACY_RECONCILE_INTERVAL), PrivacyReconcileStep::Reconcile);
    }
}
