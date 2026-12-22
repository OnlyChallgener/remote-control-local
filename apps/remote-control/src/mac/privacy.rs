//! macOS privacy screen: while a controller asks for it, every physical
//! display shows a cover ("this Mac is being controlled") and the Mac's own
//! keyboard and mouse do nothing, while the controller still sees and uses
//! the real desktop.
//!
//! The cover is a process of its own (`remote-control privacy-cover`): AppKit
//! windows need a main thread with an event loop, which a headless host does
//! not have. Its windows sit above everything (menu bar, Dock, full-screen
//! apps), let clicks through to what is under them, and are left out of the
//! capture (`sck` skips the windows of `cover_pid()`). Its event tap drops
//! every input event but those the host injects (`inject` marks them with
//! `INJECTED_MARK`).
//!
//! The rules are those of the Windows privacy screen: turned off by the
//! controller, the cover goes at once; when the controller drops, the host
//! waits `RECONNECT_GRACE` for it to come back, then locks the screen first
//! and only then takes the cover away, so nobody at the Mac sees the
//! unlocked desktop. The cover does the same by itself when the host goes
//! away without a word (a crash: its stdin closes; a hang: no ping for 15 s).

#![allow(dead_code)]

use std::{
    collections::HashMap,
    ffi::c_void,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};

use crate::{
    i18n::tr,
    log,
    proto::{VdisplayHello, VdisplaySpec},
    vdisplay::{self, DisplayKind, VirtualDisplayInfo, VirtualDisplayManager},
};

/// Grace period after an unexpected disconnect before locking and taking the cover away.
pub const RECONNECT_GRACE: Duration = Duration::from_secs(12);
/// Shorter grace period when QUIC already waited `IDLE_TIMEOUT` (10 s) to detect silence.
pub const TIMEOUT_RECONNECT_GRACE: Duration = Duration::from_secs(4);

/// `kCGEventSourceUserData` of every event the host injects: the cover's
/// event tap lets these through and drops the rest.
pub const INJECTED_MARK: i64 = 0x5243_494E_4A; // "RCINJ"

/// How often the host tells the cover it is still there, and how long the
/// cover waits for that before it locks the screen and goes.
const PING_EVERY: Duration = Duration::from_secs(2);
const PING_TIMEOUT: Duration = Duration::from_secs(15);

static COVER_PID: AtomicU32 = AtomicU32::new(0);
static COVER_GEN: AtomicU64 = AtomicU64::new(0);

/// The cover process while it is up (0: none): the capture leaves its windows out.
pub fn cover_pid() -> u32 {
    COVER_PID.load(Ordering::SeqCst)
}

/// Changes whenever the cover comes or goes: the capture loop then starts
/// again with the right windows left out.
pub fn cover_gen() -> u64 {
    COVER_GEN.load(Ordering::SeqCst)
}

pub fn recovery_path(key_path: &Path) -> PathBuf {
    key_path.with_file_name("privacy.recover")
}

pub(crate) fn should_cancel_grace(owner_peer: &str, connected_peer: &str) -> bool {
    !owner_peer.is_empty() && owner_peer == connected_peer
}

#[derive(Clone, Copy)]
pub(crate) enum PrivacyRequest {
    Manual,
    Automatic,
}

pub(crate) fn confirmed_headless(_vd: Option<&VirtualDisplayManager>) -> Result<bool> {
    Err(vdisplay::unsupported())
}

/// A saved custom size without permission to auto-create a headless display
/// (the viewer's `VdisplayHello::auto_mode`; same value as on Windows).
pub(crate) const PRIVACY_CUSTOM_ONLY: u8 = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivacyEnableOutcome {
    pub lease_id: u64,
    pub display_id: Option<String>,
    pub notice: String,
    pub pending: bool,
}

/// The privacy screen needs no virtual display on the Mac.
pub(crate) fn preferred_spec(_hello: &VdisplayHello) -> Option<VdisplaySpec> {
    None
}

/// A Windows pop-out waiting for a display layout; never on the Mac.
#[derive(Debug)]
pub(crate) struct LayoutNotReady;
impl std::fmt::Display for LayoutNotReady {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr("隐私屏副窗尚未就绪", "Private displays are not ready"))
    }
}
impl std::error::Error for LayoutNotReady {}

/// A Windows private pop-out without its grant; never on the Mac.
#[derive(Debug)]
pub(crate) struct PrivatePopoutNeedsGrant;
impl std::fmt::Display for PrivatePopoutNeedsGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr("此副窗未获得隐私屏授权", "This window has no private display authorization"))
    }
}
impl std::error::Error for PrivatePopoutNeedsGrant {}

/// The close reason a Windows host gives when its display layout is not back
/// yet (viewers on a Mac show the text for it too).
pub(crate) const RESTORE_INCOMPLETE: &[u8] = b"privacy display restore incomplete";

pub(crate) fn restore_incomplete() -> &'static str {
    tr("屏幕布局尚未恢复，远程画面已停止；请重新连接以重试",
       "Display restore incomplete. Remote video stopped; reconnect to retry")
}

fn no_virtual_displays() -> anyhow::Error {
    vdisplay::unsupported()
}

/// The helper either never started or was confirmed gone before it became ready.
#[derive(Debug)]
struct CoverNotStarted;
impl std::fmt::Display for CoverNotStarted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr("隐私屏没能打开", "The privacy screen did not start"))
    }
}

// These tests observe or advance the process-wide cover generation.
#[cfg(test)]
static TEST_COVER_TRANSITION: Mutex<()> = Mutex::new(());

#[test]
fn only_a_confirmed_failed_cover_can_reopen_the_same_output_epoch() {
    let _transition = TEST_COVER_TRANSITION.lock().unwrap();
    let privacy = PrivacyController::default();
    let output = crate::video_tx::OutputFence::default();
    let epoch = cover_gen();
    let failure = anyhow!("startup timeout").context(CoverNotStarted);
    assert!(output.block());
    privacy.resume_failed_cover(&anyhow!("unknown child state"), epoch, &output, 1);
    privacy.resume_failed_cover(&failure, epoch.wrapping_add(1), &output, 1);
    privacy.resume_failed_cover(&failure, epoch, &output, 3);
    assert_eq!(output.generation(), 1);
    privacy.resume_failed_cover(&failure, epoch, &output, 1);
    assert!(output.permits(2));
}

struct Active {
    // Immutable for this helper; grace cancellation changes Control::generation.
    epoch: u64,
    owner_peer_id: String,
    child: Child,
    // Only the ping thread writes to the pipe. A blocked write must not
    // monopolize the controller or prevent us from reaping the helper.
    stop: std::sync::mpsc::Sender<Stop>,
}

struct Stop {
    lock_first: bool,
    written: std::sync::mpsc::Sender<std::io::Result<()>>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct HostDisconnectToken {
    pub(crate) epoch: u64,
    pub(crate) generation: u64,
}

enum StopGuard {
    Grace(u64),
    Active(HostDisconnectToken),
}

#[derive(Default)]
enum Cover {
    #[default]
    Idle,
    Starting { owner: String, cancelled: bool, lock_first: bool },
    Active(Active),
    Stopping,
    Unconfirmed { owner: String, child: Child, lock_pending: bool },
}

#[derive(Default)]
struct Control {
    cover: Cover,
    start_finished: Arc<std::sync::Condvar>,
    pending_lock_peer: Option<String>,
    // The pending lock's grace ran out while its owner still had a file session.
    lock_deferred: bool,
    // Authorized inbound file sessions per peer, which a screen lock would cut.
    file_sessions: HashMap<String, usize>,
    generation: u64,
}

impl Control {
    fn invalidate(&mut self) -> u64 {
        self.pending_lock_peer = None;
        self.lock_deferred = false;
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    // Idle means there is no cover, not that another peer owns the grace timer.
    fn can_replace_grace(&self, peer: &str) -> bool {
        self.pending_lock_peer.as_deref().is_none_or(|owner| should_cancel_grace(owner, peer))
    }

    fn reserve_grace(&mut self, peer: &str, cover: bool) -> Option<u64> {
        match &self.cover {
            Cover::Active(a) if cover && a.owner_peer_id == peer => {}
            Cover::Idle if !cover && self.can_replace_grace(peer) => {}
            _ => return None,
        }
        let epoch = self.invalidate();
        if !cover { self.pending_lock_peer = Some(peer.into()); }
        Some(epoch)
    }

    fn take_lost(&mut self, ping: Option<(u64, bool)>) -> Option<Active> {
        let Cover::Active(a) = &mut self.cover else { return None; };
        if ping.is_some_and(|(epoch, _)| epoch != a.epoch) { return None; }
        if matches!(a.child.try_wait(), Ok(None)) && !ping.is_some_and(|(_, broken)| broken) {
            return None;
        }
        self.invalidate();
        let Cover::Active(a) = std::mem::replace(&mut self.cover, Cover::Stopping) else { unreachable!() };
        Some(a)
    }

    fn connected(&mut self, peer: &str) -> bool {
        let active = matches!(&self.cover, Cover::Active(a) if should_cancel_grace(&a.owner_peer_id, peer));
        if active || self.pending_lock_peer.as_deref().is_some_and(|owner| should_cancel_grace(owner, peer)) {
            self.invalidate();
        }
        active
    }

    fn failed_start(&mut self, error: anyhow::Error) -> anyhow::Error {
        let cancelled = matches!(self.cover, Cover::Starting { cancelled: true, .. });
        self.cover = Cover::Idle;
        self.start_finished.notify_all();
        // A stop or revocation during startup must never reopen remote output.
        if cancelled { error } else { error.context(CoverNotStarted) }
    }

    fn host_disconnected(&self, token: HostDisconnectToken) -> bool {
        self.generation == token.generation && matches!(&self.cover, Cover::Active(a)
            if a.epoch == token.epoch && !crate::host::peer_has_desktop(&a.owner_peer_id))
    }

    // A veto consumes this timer too: it must not leave another owner blocked
    // by a stale pending_lock_peer. A superseded timer must change nothing.
    // The owner's own file session only postpones the lock until it ends.
    fn take_idle_grace(&mut self, peer: &str, generation: u64, busy: bool) -> bool {
        if !matches!(self.cover, Cover::Idle) || !self.expired(peer, generation) { return false; }
        if !busy && self.file_sessions.contains_key(peer) {
            self.lock_deferred = true;
            return false;
        }
        self.invalidate();
        !busy
    }

    // The generation of the deferred lock that `peer`'s last file session held back.
    // While the grace timer still runs, that timer locks by itself.
    fn end_file_session(&mut self, peer: &str) -> Option<u64> {
        let open = self.file_sessions.get_mut(peer)?;
        *open -= 1;
        if *open > 0 { return None; }
        self.file_sessions.remove(peer);
        (self.lock_deferred && self.pending_lock_peer.as_deref() == Some(peer)).then_some(self.generation)
    }

    fn expired(&self, peer: &str, generation: u64) -> bool {
        self.generation == generation && match &self.cover {
            Cover::Active(a) => a.owner_peer_id == peer,
            Cover::Idle => self.pending_lock_peer.as_deref() == Some(peer),
            _ => false,
        }
    }
}

#[derive(Clone, Default)]
pub struct PrivacyController {
    op_lock: Arc<Mutex<Control>>,
}

/// An authorized inbound file session (an admitted upload, or text after
/// consent) that locking the screen would cut. While its peer holds one, that
/// peer's lock-on-disconnect waits for it instead of being dropped.
pub(crate) struct FileSessionGuard {
    ctrl: PrivacyController,
    peer: String,
    lock: fn(),
}

impl Drop for FileSessionGuard {
    fn drop(&mut self) {
        let due = self.ctrl.op_lock.lock().unwrap_or_else(|e| e.into_inner()).end_file_session(&self.peer);
        let Some(epoch) = due else { return; };
        // Drop may run on an async worker: lock from a thread, as the grace timer does.
        let (ctrl, peer, lock) = (self.ctrl.clone(), self.peer.clone(), self.lock);
        let job = thread::Builder::new().name("privacy-grace".into())
            .spawn(move || ctrl.finish_idle_grace(&peer, epoch, lock));
        if let Err(e) = job {
            log!("privacy: deferred lock runs inline: {e}");
            self.ctrl.finish_idle_grace(&self.peer, epoch, self.lock);
        }
    }
}

const STOP_BUDGET: Duration = Duration::from_secs(10);
const REAP_RESERVE: Duration = Duration::from_millis(500);
const LOCK_RESERVE: Duration = Duration::from_secs(3);

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn send_stop(stop: &std::sync::mpsc::Sender<Stop>, lock_first: bool, deadline: Instant) -> Result<()> {
    let (written, rx) = std::sync::mpsc::channel();
    stop.send(Stop { lock_first, written }).map_err(|_| anyhow!("cover writer stopped"))?;
    rx.recv_timeout(remaining(deadline).min(REAP_RESERVE))
        .context("cover did not acknowledge pipe write")?.context("writing cover stop")
}

struct CoverExit {
    gone: bool,
    lock_pending: bool,
    result: Result<()>,
}

// try_wait reaps the child on success. Process exit and a locked desktop
// are independent facts; never force an active cover off an unlocked screen.
fn reap(
    child: &mut impl CoverChild,
    deadline: Instant,
    mut result: Result<()>,
    lock_first: bool,
) -> CoverExit {
    let reserve = if lock_first { LOCK_RESERVE + REAP_RESERVE } else { REAP_RESERVE };
    let mut forced = false;
    loop {
        let gone = match child.poll() {
            Ok(Some(success)) => {
                if !success && result.is_ok() {
                    result = Err(anyhow!("privacy cover exited without confirming restoration"));
                }
                true
            }
            Err(e) => {
                result = Err(e).context("checking privacy cover exit");
                false
            }
            Ok(None) => false,
        };
        let finish = result.is_err() || remaining(deadline) <= reserve;
        if lock_first && !forced && (gone || finish)
            && (!gone || result.is_err() || !cover_screen_locked())
        {
            // A broken write, nonzero exit or timeout bypassed the helper's
            // handshake. The host must request and witness the lock itself.
            let wait = remaining(deadline).saturating_sub(REAP_RESERVE).min(LOCK_RESERVE);
            if !lock_and_wait(wait) {
                // The helper may itself have exited while the host waited.
                let gone = gone || match child.poll() {
                    Ok(status) => status.is_some(),
                    Err(e) => {
                        result = Err(e).context("checking privacy cover after lock failure");
                        false
                    }
                };
                let error = result.err().unwrap_or_else(|| anyhow!("screen lock not confirmed"));
                return CoverExit { gone, lock_pending: true, result: Err(error.context(restore_incomplete())) };
            }
        }
        if gone { return CoverExit { gone, lock_pending: false, result }; }
        if !forced && finish {
            forced = true;
            if let Err(e) = child.terminate() {
                result = Err(e).context("terminating privacy cover");
            } else if result.is_ok() {
                result = Err(anyhow!("privacy cover stop timed out; forced exit"));
            }
            continue;
        }
        let left = remaining(deadline);
        if left.is_zero() {
            let error = result.err().unwrap_or_else(|| anyhow!("privacy cover timed out"));
            return CoverExit { gone: false, lock_pending: lock_first, result: Err(error.context("privacy cover exit not confirmed")) };
        }
        thread::sleep(left.min(Duration::from_millis(25)));
    }
}

trait CoverChild {
    fn poll(&mut self) -> std::io::Result<Option<bool>>;
    fn terminate(&mut self) -> std::io::Result<()>;
}

impl CoverChild for Child {
    fn poll(&mut self) -> std::io::Result<Option<bool>> {
        self.try_wait().map(|status| status.map(|s| s.success()))
    }
    fn terminate(&mut self) -> std::io::Result<()> { self.kill() }
}

// Report readiness immediately, but keep the pipe open through the helper's last write.
fn drain_cover_stdout(
    stdout: impl std::io::Read,
    tx: std::sync::mpsc::Sender<std::io::Result<Option<String>>>,
) -> std::io::Result<u64> {
    let mut reader = BufReader::new(stdout);
    let _ = tx.send((&mut reader).lines().next().transpose());
    std::io::copy(&mut reader, &mut std::io::sink())
}

fn ready(child: &mut Child, deadline: Instant, cancelled: impl Fn() -> bool) -> Result<std::process::ChildStdin> {
    let stdout = child.stdout.take().context("no cover stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    thread::Builder::new().name("privacy-cover-out".into()).spawn(move || drain_cover_stdout(stdout, tx))?;
    let until = deadline.min(Instant::now() + Duration::from_secs(8));
    let line = loop {
        if cancelled() { bail!("privacy cover start cancelled"); }
        match rx.recv_timeout(remaining(until).min(Duration::from_millis(100))) {
            Ok(line) => break line?.context("cover exited before ready")?,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if Instant::now() < until => continue,
            Err(e) => return Err(e).context("waiting for privacy cover"),
        }
    };
    let count = line.strip_prefix("ready: ").and_then(|s| s.split_whitespace().next())
        .and_then(|n| n.parse::<usize>().ok()).unwrap_or_default();
    if count == 0 || child.try_wait()?.is_some() {
        bail!("privacy cover not ready: {line}");
    }
    child.stdin.take().context("no cover stdin")
}

fn start_ping(control: &Arc<Mutex<Control>>, epoch: u64, mut stdin: std::process::ChildStdin)
    -> Result<std::sync::mpsc::Sender<Stop>> {
    let control = Arc::downgrade(control);
    let (tx, rx) = std::sync::mpsc::channel::<Stop>();
    thread::Builder::new().name("privacy-ping".into()).spawn(move || loop {
        match rx.recv_timeout(PING_EVERY) {
            Ok(Stop { lock_first, written }) => {
                let _ = written.send(stdin.write_all(if lock_first { b"lock\n" } else { b"off\n" }));
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let broken = stdin.write_all(b"ping\n").is_err();
                let Some(op_lock) = control.upgrade() else { break; };
                drop(PrivacyController { op_lock }.checked(Some((epoch, broken))));
                if broken { break; }
            }
            Err(_) => break,
        }
    })?;
    Ok(tx)
}

impl PrivacyController {
    pub fn new(_key_path: PathBuf, _service: bool, _vdisplay: Option<VirtualDisplayManager>) -> Self {
        PrivacyController::default()
    }

    // The first observer of a dead helper reserves Stopping. Reap outside
    // the lock; neither a delayed ping nor a reconnect may adopt its state.
    fn checked(&self, ping: Option<(u64, bool)>) -> std::sync::MutexGuard<'_, Control> {
        let mut state = self.op_lock.lock().unwrap();
        let Some(mut lost) = state.take_lost(ping) else { return state; };
        drop(state);
        crate::host::stop_desktops_for_recovery();
        log!("privacy: helper lost; remote desktop stopped, cover not confirmed");
        let _ = thread::Builder::new().name("privacy-notice".into()).spawn(|| {
            let script = tr(
                r#"display notification "隐私屏意外中断，远程桌面已停止。请检查这台 Mac。" with title "Remote Control""#,
                r#"display notification "Privacy screen interrupted. Remote desktop stopped. Check this Mac." with title "Remote Control""#,
            );
            if !Command::new("/usr/bin/osascript").args(["-e", script]).status().is_ok_and(|s| s.success()) {
                log!("privacy: local notification unavailable");
            }
        });
        let exit = reap(&mut lost.child, Instant::now() + LOCK_RESERVE + REAP_RESERVE,
            Err(anyhow!("privacy cover lost")), true);
        if let Err(e) = exit.result { log!("privacy: lost cover recovery: {e:#}"); }
        state = self.op_lock.lock().unwrap();
        if exit.gone { COVER_PID.store(0, Ordering::SeqCst); }
        COVER_GEN.fetch_add(1, Ordering::SeqCst);
        state.cover = Cover::Unconfirmed { owner: lost.owner_peer_id, child: lost.child, lock_pending: exit.lock_pending };
        state
    }

    pub fn set_overlay_mode(&self, _on: bool) {}

    pub fn overlay_mode(&self) -> bool { false }

    pub fn is_active(&self) -> bool {
        matches!(self.checked(None).cover, Cover::Active(_))
    }

    pub fn is_physical_active(&self) -> bool {
        false
    }

    pub fn is_active_for(&self, peer_id: &str) -> bool {
        matches!(&self.checked(None).cover, Cover::Active(a) if a.owner_peer_id == peer_id)
    }

    pub fn active_lease_id(&self) -> Option<u64> {
        None
    }

    pub(crate) fn is_recovering(&self) -> bool {
        matches!(self.checked(None).cover,
            Cover::Stopping | Cover::Unconfirmed { .. } | Cover::Starting { cancelled: true, .. })
    }

    /// Transfers active/pending privacy ownership during an authorized desktop takeover.
    pub(crate) fn transfer_owner(&self, from: &str, to: &str) {
        if from == to { return; }
        let mut state = self.checked(None);
        match &mut state.cover {
            Cover::Active(a) if a.owner_peer_id == from => {
                a.owner_peer_id = to.to_owned();
                state.invalidate(); // Keep the helper epoch, supersede disconnect tokens.
            }
            Cover::Starting { owner, cancelled, .. } if owner == from => {
                *cancelled = true;
                let generation = state.generation;
                let done = state.start_finished.clone();
                let _ = done.wait_timeout_while(state, STOP_BUDGET, |s| {
                    s.generation == generation && matches!(s.cover, Cover::Starting { .. })
                }).unwrap();
            }
            Cover::Idle => {
                if state.pending_lock_peer.as_deref() == Some(from) { state.invalidate(); }
            }
            _ => {}
        }
    }

    /// Only a confirmed active cover can be reused by its authorized owner.
    pub(crate) fn prepare_primary(&self, peer: &str, trusted: bool) -> Result<bool> {
        let mut state = self.checked(None);
        // A confirmed exit is not confirmation of privacy. Refuse this
        // handoff; only a fresh connection can start an uncovered session.
        if let Cover::Unconfirmed { child, lock_pending, .. } = &mut state.cover && child.try_wait()?.is_some() {
            if COVER_PID.swap(0, Ordering::SeqCst) != 0 { COVER_GEN.fetch_add(1, Ordering::SeqCst); }
            if !*lock_pending || crate::desktop::screen_locked() { state.cover = Cover::Idle; }
            bail!("{}", restore_incomplete());
        }
        match &state.cover {
            Cover::Idle => {}
            Cover::Active(a) if trusted && a.owner_peer_id == peer => {}
            Cover::Active(_) => bail!("{}", tr("隐私屏已被占用或未获授权", "Privacy screen busy or not authorized")),
            _ => bail!("{}", restore_incomplete()),
        }
        Ok(state.connected(peer))
    }

    /// No remote scaling on the Mac (the host offers no range).
    pub(crate) fn set_display_dpi(&self, _m: &crate::proto::MonitorDesc, _percent: u16, _peer: &str, _session_id: usize) -> Result<()> {
        bail!("{}", tr("这台 Mac 不支持远程调整缩放", "This Mac does not support remote display scaling"))
    }

    pub(crate) fn restore_dpi_if_idle(&self) {}

    pub fn popout_grant(&self, _peer: &str, _conn: &iroh::endpoint::Connection) -> Option<crate::proto::Msg> {
        None
    }

    pub fn end_popout_parent(&self, _sid: usize) {}

    pub fn admit_detached(&self, _peer: &str, _id: &str, _grant: Option<&str>, _register: impl FnOnce(Option<(&str, bool)>)) -> Result<()> {
        Err(crate::monitors::DisplayUnavailable.into())
    }

    /// Virtual displays a disconnect must keep: none on the Mac.
    pub(crate) fn restore_targets(&self, _vd: &VirtualDisplayManager) -> Vec<String> {
        Vec::new()
    }

    pub(crate) fn move_primary(
        &self,
        _peer: &str,
        _sid: usize,
        _old: &str,
        _target: &crate::proto::MonitorDesc,
        _bound: &Arc<AtomicBool>,
        _for_close: bool,
    ) -> Result<bool> {
        Err(crate::monitors::DisplayUnavailable.into())
    }

    pub(crate) fn create_local_display(
        &self,
        _vd: &VirtualDisplayManager,
        _w: u16,
        _h: u16,
        _hz: u16,
    ) -> Result<VirtualDisplayInfo> {
        Err(no_virtual_displays())
    }

    pub(crate) fn close_local_display(
        &self,
        _vd: &VirtualDisplayManager,
        _id: &str,
    ) -> Result<VirtualDisplayInfo> {
        Err(no_virtual_displays())
    }

    pub(crate) fn restore_remembered_displays(
        &self,
        _vd: &VirtualDisplayManager,
        _peer: &str,
        _name: &str,
        _req: &[VdisplaySpec],
        _cancelled: impl Fn() -> bool,
    ) -> vdisplay::RestoreOutcome {
        vdisplay::RestoreOutcome { snapshot: Vec::new(), error: Some(vdisplay::Unsupported.to_string()) }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_display(
        &self,
        _vd: &VirtualDisplayManager,
        _peer_id: &str,
        _peer_name: &str,
        _kind: DisplayKind,
        _width: u16,
        _height: u16,
        _hz: u16,
        _dpi_percent: u16,
    ) -> Result<VirtualDisplayInfo> {
        Err(no_virtual_displays())
    }

    pub fn close_display_if_present(&self, _vd: &VirtualDisplayManager, _id: &str, _before: impl FnOnce()) -> Result<Option<VirtualDisplayInfo>> {
        Err(no_virtual_displays())
    }

    pub fn close_display_by_slot(&self, _vd: &VirtualDisplayManager, _slot: u8) -> Result<VirtualDisplayInfo> {
        Err(no_virtual_displays())
    }

    /// Nothing to put back after a crash: the cover is a process, and it
    /// locks the screen and goes when the host does.
    pub fn recover_if_needed(&self) {}

    /// Turns the privacy screen on for `peer_id`. The answer is the display
    /// the controller should look at: always `Some("")` here, whichever it
    /// looks at now (Windows answers its private virtual display, or `None`
    /// when it did not turn on). There are no pop-out windows to close first.
    pub fn enable(
        &self,
        peer_id: &str,
        peer_name: &str,
        _preferred: Option<VdisplaySpec>,
        _request: PrivacyRequest,
        _close_detached: impl FnOnce(),
    ) -> Result<Option<String>> {
        self.cover(None, peer_id, peer_name).map(Some)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn enable_for_session(
        &self,
        session_id: usize,
        peer_id: &str,
        peer_name: &str,
        _preferred: Option<VdisplaySpec>,
        _prefer_physical: bool,
        _restore_vdisplays: &[VdisplaySpec],
        _request: PrivacyRequest,
        _close_detached: impl FnOnce(),
    ) -> Result<PrivacyEnableOutcome> {
        self.cover(Some(session_id), peer_id, peer_name).map(|id| PrivacyEnableOutcome {
            lease_id: 0,
            display_id: Some(id),
            notice: String::new(),
            pending: false,
        })
    }

    pub fn clear_pending_for_session(&self, _peer_id: &str, _session_id: u64) {}

    pub(crate) fn resume_failed_cover(&self, err: &anyhow::Error, epoch: u64,
        output: &crate::video_tx::OutputFence, blocked: u64) {
        if err.is::<CoverNotStarted>() && let Ok(state) = self.op_lock.try_lock()
            && cover_gen() == epoch && matches!(state.cover, Cover::Idle)
        {
            output.resume_verified(blocked, true);
        }
    }

    fn cover(&self, session_id: Option<usize>, peer_id: &str, peer_name: &str) -> Result<String> {
        {
            let mut state = self.checked(None);
            if let Some(sid) = session_id
                && (crate::sessions::is_taken_over_id(sid) || !crate::host::unique_primary(peer_id, sid))
            {
                return Err(anyhow!("{}", tr("会话已结束，已取消开启隐私屏", "Session ended; cancelled enabling privacy screen")).context(CoverNotStarted));
            }
            match &state.cover {
                Cover::Active(a) if a.owner_peer_id == peer_id => {
                    state.invalidate();
                    return Ok(String::new());
                }
                Cover::Idle if state.can_replace_grace(peer_id) => {}
                Cover::Idle => return Err(anyhow!("another controller has a pending lock").context(CoverNotStarted)),
                _ => bail!("privacy cover busy or recovery not confirmed"),
            }
            state.invalidate();
            state.cover = Cover::Starting { owner: peer_id.into(), cancelled: false, lock_first: false };
        }
        let deadline = Instant::now() + STOP_BUDGET;
        let spawn = std::env::current_exe().and_then(|exe| Command::new(exe)
            .args(["privacy-cover", "--name", peer_name])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn());
        let mut child = match spawn {
            Ok(child) => child,
            Err(e) => {
                let error = anyhow::Error::from(e).context("starting the privacy cover");
                return Err(self.op_lock.lock().unwrap().failed_start(error));
            }
        };
        let started = ready(&mut child, deadline, || {
            matches!(self.op_lock.lock().unwrap().cover, Cover::Starting { cancelled: true, .. })
        });
        let (error, lock_first) = {
            let mut state = self.op_lock.lock().unwrap();
            let error = match started {
                Ok(stdin) if matches!(&state.cover, Cover::Starting { owner, cancelled: false, .. } if owner == peer_id) => {
                    let epoch = state.generation;
                    match start_ping(&self.op_lock, epoch, stdin) {
                        Ok(stop) => {
                            COVER_PID.store(child.id(), Ordering::SeqCst);
                            COVER_GEN.fetch_add(1, Ordering::SeqCst);
                            state.cover = Cover::Active(Active { epoch, owner_peer_id: peer_id.into(), child, stop });
                            return Ok(String::new());
                        }
                        Err(e) => e,
                    }
                }
                Ok(_) => anyhow!("privacy cover start cancelled"),
                Err(e) => e,
            };
            (error, matches!(state.cover, Cover::Starting { lock_first: true, .. }))
        };
        let mut exit = reap(&mut child, deadline, Err(error), lock_first);
        let mut state = self.op_lock.lock().unwrap();
        if !lock_first && !exit.lock_pending && matches!(state.cover, Cover::Starting { lock_first: true, .. }) {
            drop(state);
            if !crate::desktop::screen_locked() {
                let wait = remaining(deadline).min(LOCK_RESERVE);
                if !lock_and_wait(wait) {
                    exit.lock_pending = true;
                }
            }
            state = self.op_lock.lock().unwrap();
        }
        let error = exit.result.expect_err("failed startup cannot become a successful stop");
        if exit.gone && !exit.lock_pending { return Err(state.failed_start(error)); }
        state.cover = Cover::Unconfirmed { owner: peer_id.into(), child, lock_pending: exit.lock_pending };
        state.start_finished.notify_all();
        Err(error)
    }

    pub fn disable_from_peer(&self, peer: &str, lock_first: bool) -> Result<()> {
        self.stop(Some(peer), None, lock_first)
    }

    pub fn disable(&self, lock_first: bool) -> Result<()> {
        self.stop(None, None, lock_first)
    }

    fn stop(&self, peer: Option<&str>, guard: Option<StopGuard>, lock_first: bool) -> Result<()> {
        let deadline = Instant::now() + STOP_BUDGET;
        let (owner, mut child, stop, lock_first) = {
            let mut state = self.op_lock.lock().unwrap();
            let allowed = match guard {
                Some(StopGuard::Grace(generation)) => peer.is_some_and(|p|
                    state.expired(p, generation) && !crate::host::peer_has_desktop(p)),
                Some(StopGuard::Active(token)) => state.host_disconnected(token),
                None => true,
            };
            if !allowed { return Ok(()); }
            let owner = match &state.cover {
                Cover::Idle => {
                    // Peer teardown must not cancel the pending lock it just scheduled.
                    if lock_first && peer.is_some() { return Ok(()); }
                    if peer.is_none_or(|p| state.can_replace_grace(p)) { state.invalidate(); }
                    return Ok(());
                }
                Cover::Stopping => bail!("{}", restore_incomplete()),
                Cover::Starting { owner, .. } | Cover::Unconfirmed { owner, .. } => owner,
                Cover::Active(a) => &a.owner_peer_id,
            };
            if peer.is_some_and(|p| p != owner) {
                bail!("仅原主控可关闭隐私屏 / Only the owning controller may disable privacy screen");
            }
            if let Cover::Starting { cancelled, lock_first: requested, .. } = &mut state.cover {
                *cancelled = true;
                *requested |= lock_first;
                // Only the starter owns the child. Release op_lock until it
                // reports reaping this generation, never stopping a successor.
                let generation = state.generation;
                let done = state.start_finished.clone();
                let (state, _) = done.wait_timeout_while(state, remaining(deadline), |s| {
                    s.generation == generation && matches!(s.cover, Cover::Starting { .. })
                }).unwrap();
                if state.generation == generation && matches!(state.cover, Cover::Idle) { return Ok(()); }
                bail!("{}", restore_incomplete());
            }
            state.invalidate();
            match std::mem::replace(&mut state.cover, Cover::Stopping) {
                Cover::Active(a) => (a.owner_peer_id, a.child, Some(a.stop), lock_first),
                Cover::Unconfirmed { owner, child, lock_pending } => (owner, child, None, lock_first || lock_pending),
                _ => unreachable!(),
            }
        };
        let write = match stop {
            Some(tx) => send_stop(&tx, lock_first, deadline),
            None => Err(anyhow!("retrying an unconfirmed cover exit")),
        };
        let exit = reap(&mut child, deadline, write, lock_first);
        let mut state = self.op_lock.lock().unwrap();
        if exit.gone {
            COVER_PID.store(0, Ordering::SeqCst);
            COVER_GEN.fetch_add(1, Ordering::SeqCst);
        }
        state.cover = if exit.gone && !exit.lock_pending {
            Cover::Idle
        } else {
            Cover::Unconfirmed { owner, child, lock_pending: exit.lock_pending }
        };
        exit.result
    }

    pub fn protected_display(&self) -> Option<String> {
        self.is_active().then(String::new)
    }

    pub fn lock_error(&self) -> String {
        if self.is_recovering() { restore_incomplete().into() } else { String::new() }
    }

    pub fn on_peer_connected(&self, peer_id: &str) -> bool {
        self.checked(None).connected(peer_id)
    }

    pub fn lock_on_disconnect(&self, peer_id: &str, grace: Duration) {
        self.schedule(peer_id, grace, false);
    }

    /// Postpones `peer_id`'s lock-on-disconnect while the guard lives.
    #[must_use]
    pub(crate) fn file_session(&self, peer_id: &str) -> FileSessionGuard {
        self.file_session_with(peer_id, lock_screen)
    }

    fn file_session_with(&self, peer: &str, lock: fn()) -> FileSessionGuard {
        *self.op_lock.lock().unwrap().file_sessions.entry(peer.to_owned()).or_default() += 1;
        FileSessionGuard { ctrl: self.clone(), peer: peer.to_owned(), lock }
    }

    pub fn on_peer_disconnected(&self, peer_id: &str, grace: Duration) {
        self.schedule(peer_id, grace, true);
    }

    fn schedule(&self, peer: &str, grace: Duration, cover: bool) {
        self.schedule_with(peer, grace, cover, lock_screen, |job| {
            thread::Builder::new().name("privacy-grace".into()).spawn(job).map(drop)
        });
    }

    fn schedule_with(&self, peer: &str, grace: Duration, cover: bool, lock: fn(),
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>) {
        let epoch = {
            let mut state = self.op_lock.lock().unwrap();
            if if cover { crate::host::peer_has_desktop(peer) } else { crate::host::any_desktop_active() } { return; }
            let Some(epoch) = state.reserve_grace(peer, cover) else { return; };
            epoch
        };
        let (ctrl, owner) = (self.clone(), peer.to_owned());
        let task = spawn(Box::new(move || {
            thread::sleep(grace);
            if cover {
                ctrl.finish_cover_grace(&owner, epoch);
            } else {
                ctrl.finish_idle_grace(&owner, epoch, lock);
            }
        }));
        if let Err(e) = task {
            if cover {
                // No timer will stop the heartbeat. Claim only this disconnect:
                // a reconnect or a replacement may already own the cover.
                self.finish_cover_grace(peer, epoch);
            } else {
                self.finish_idle_grace(peer, epoch, lock);
            }
            log!("privacy: could not schedule cleanup: {e}");
        }
    }

    fn finish_cover_grace(&self, peer: &str, epoch: u64) {
        if let Err(e) = self.stop(Some(peer), Some(StopGuard::Grace(epoch)), true) {
            log!("privacy: disconnect restore failed: {e:#}");
        }
    }

    fn finish_idle_grace(&self, peer: &str, epoch: u64, action: impl FnOnce()) {
        // Serialize both the decision and the lock with transfer_owner. The host
        // queries release their own locks before the OS action begins.
        let mut state = self.op_lock.lock().unwrap();
        let busy = crate::host::session_count() != 0 || crate::host::any_desktop_active();
        if state.take_idle_grace(peer, epoch, busy) {
            action();
        }
    }

    /// Cancel before the local request returns. Only a live cover needs a stop worker.
    pub(crate) fn prepare_host_disconnect(&self) -> Option<HostDisconnectToken> {
        let mut state = self.checked(None);
        let generation = state.generation;
        match &mut state.cover {
            Cover::Active(a) => Some(HostDisconnectToken { epoch: a.epoch, generation }),
            Cover::Starting { cancelled, .. } => {
                *cancelled = true;
                None
            }
            _ => None,
        }
    }

    pub(crate) fn on_host_disconnect_token(&self, token: HostDisconnectToken) {
        if let Err(e) = self.stop(None, Some(StopGuard::Active(token)), true) {
            log!("privacy: disconnect restore failed: {e:#}");
        }
    }

    /// On logout, restart or shutdown nothing is locked.
    pub fn shutdown(&self, os_shutdown: bool) -> Result<()> {
        self.disable(!os_shutdown)
    }
}

#[cfg(test)]
mod exit_tests {
    use super::*;

    struct Fake {
        exited: bool,
        kill_ok: bool,
    }

    impl CoverChild for Fake {
        fn poll(&mut self) -> std::io::Result<Option<bool>> { Ok(self.exited.then_some(true)) }
        fn terminate(&mut self) -> std::io::Result<()> {
            if !self.kill_ok { return Err(std::io::Error::other("not confirmed")); }
            self.exited = true;
            Ok(())
        }
    }

    #[test]
    fn ready_precedes_eof_and_stdout_stays_open() -> Result<()> {
        let (reader, mut writer) = std::io::pipe()?;
        let (tx, rx) = std::sync::mpsc::channel();
        let drain = thread::spawn(move || drain_cover_stdout(reader, tx));
        writer.write_all(b"ready: 1\n")?;
        assert_eq!(rx.recv_timeout(Duration::from_secs(2))??.as_deref(), Some("ready: 1"));
        writer.write_all(b"exit\n")?;
        drop(writer);
        assert_eq!(drain.join().unwrap()?, 5);
        Ok(())
    }

    #[test]
    fn failed_pipe_kill_and_late_reap_are_distinct() {
        let mut child = Fake { exited: false, kill_ok: false };
        let exit = reap(&mut child, Instant::now(), Ok(()), false);
        assert!(!exit.gone && exit.result.is_err());
        child.kill_ok = true;
        let exit = reap(&mut child, Instant::now(), Err(anyhow!("broken pipe")), false);
        assert!(exit.gone && exit.result.is_err());
        let exit = reap(&mut child, Instant::now(), Ok(()), false);
        assert!(exit.gone && exit.result.is_ok());
    }

    #[test]
    fn cancelled_start_cannot_resume_output() {
        let ctrl = PrivacyController::default();
        ctrl.op_lock.lock().unwrap().cover = Cover::Starting {
            owner: "peer".into(), cancelled: false, lock_first: false,
        };
        assert!(ctrl.shutdown(true).is_err());
        assert!(ctrl.is_recovering());
        let error = ctrl.op_lock.lock().unwrap().failed_start(anyhow!("cancelled"));
        assert!(!error.is::<CoverNotStarted>());
        assert!(!ctrl.is_active());
    }

    #[test]
    fn shutdown_waits_for_cancelled_start_to_finish() {
        let ctrl = PrivacyController::default();
        ctrl.op_lock.lock().unwrap().cover = Cover::Starting {
            owner: "peer".into(), cancelled: false, lock_first: false,
        };
        let stopping = ctrl.clone();
        let waiter = thread::spawn(move || stopping.shutdown(true));
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let mut state = ctrl.op_lock.lock().unwrap();
            if matches!(state.cover, Cover::Starting { cancelled: true, .. }) {
                assert!(!waiter.is_finished());
                let error = state.failed_start(anyhow!("cancelled"));
                assert!(!error.is::<CoverNotStarted>());
                break;
            }
            drop(state);
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(10));
        }
        waiter.join().unwrap().unwrap();
    }

    #[test]
    fn host_disconnect_preserves_idle_grace_but_cancels_start() {
        let ctrl = PrivacyController::default();
        let epoch = ctrl.op_lock.lock().unwrap().reserve_grace("peer", false).unwrap();
        assert!(ctrl.prepare_host_disconnect().is_none());
        let mut state = ctrl.op_lock.lock().unwrap();
        assert!(state.expired("peer", epoch));
        state.invalidate();
        state.cover = Cover::Starting { owner: "peer".into(), cancelled: false, lock_first: false };
        drop(state);
        assert!(ctrl.prepare_host_disconnect().is_none());
        assert!(ctrl.is_recovering());
        let error = ctrl.op_lock.lock().unwrap().failed_start(anyhow!("cancelled"));
        assert!(!error.is::<CoverNotStarted>());
    }

    #[test]
    fn takeover_invalidates_matching_idle_grace_and_cancels_only_the_matching_start() {
        let ctrl = PrivacyController::default();
        let old = ctrl.op_lock.lock().unwrap().reserve_grace("old", false).unwrap();
        ctrl.transfer_owner("other", "new");
        ctrl.transfer_owner("old", "old");
        assert!(ctrl.op_lock.lock().unwrap().expired("old", old));
        ctrl.transfer_owner("old", "new");
        assert!(!ctrl.op_lock.lock().unwrap().expired("old", old));

        ctrl.op_lock.lock().unwrap().cover = Cover::Starting {
            owner: "old".into(), cancelled: false, lock_first: true,
        };
        ctrl.transfer_owner("other", "new");
        assert!(!ctrl.is_recovering());
        ctrl.transfer_owner("old", "new");
        assert!(matches!(&ctrl.op_lock.lock().unwrap().cover,
            Cover::Starting { owner, cancelled: true, lock_first: true } if owner == "old"));
    }

    #[test]
    fn stale_host_disconnect_preserves_new_idle_grace() {
        let ctrl = PrivacyController::default();
        let old_epoch = ctrl.op_lock.lock().unwrap().invalidate();
        let grace = ctrl.op_lock.lock().unwrap().reserve_grace("new", false).unwrap();
        ctrl.on_host_disconnect_token(HostDisconnectToken { epoch: old_epoch, generation: old_epoch });
        let state = ctrl.op_lock.lock().unwrap();
        assert_eq!(state.pending_lock_peer.as_deref(), Some("new"));
        assert!(state.expired("new", grace));
    }

    #[test]
    fn only_the_current_ping_can_retire_an_exited_helper() {
        // No cover windows, screen lock, notification or live session.
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        child.wait().unwrap();
        let (stop, _rx) = std::sync::mpsc::channel();
        let mut state = Control {
            cover: Cover::Active(Active { epoch: 5, owner_peer_id: "peer".into(), child, stop }),
            generation: 5, ..Default::default()
        };
        let token = HostDisconnectToken { epoch: 5, generation: 5 };
        assert!(state.connected("peer"));
        assert!(!state.host_disconnected(token));
        assert!(!state.host_disconnected(HostDisconnectToken { epoch: 4, generation: state.generation }));
        assert!(state.take_lost(Some((4, true))).is_none());
        assert!(state.take_lost(Some((5, false))).is_some());
        assert!(matches!(state.cover, Cover::Stopping));
        assert!(state.take_lost(None).is_none());
    }

    #[test]
    fn foreign_cover_stop_and_schedule_preserve_the_original_grace() {
        let ctrl = PrivacyController::default();
        // Reserve without arming a real screen lock or starting a helper.
        let epoch = ctrl.op_lock.lock().unwrap().reserve_grace("owner", false).unwrap();
        assert!(!ctrl.prepare_primary("other", true).unwrap());
        assert!(ctrl.cover(None, "other", "Other").unwrap_err().is::<CoverNotStarted>());
        assert!(ctrl.op_lock.lock().unwrap().expired("owner", epoch));
        ctrl.stop(Some("other"), None, false).unwrap();
        assert!(ctrl.op_lock.lock().unwrap().expired("owner", epoch));
        let mut state = ctrl.op_lock.lock().unwrap();
        assert_eq!(state.reserve_grace("other", false), None);
        assert_eq!(state.reserve_grace("other", true), None);
        assert!(state.expired("owner", epoch));
        let next = state.reserve_grace("owner", false).unwrap();
        assert!(!state.expired("owner", epoch));
        assert!(state.expired("owner", next));
    }

    #[test]
    fn peer_cleanup_preserves_idle_disconnect_lock() {
        let ctrl = PrivacyController::default();
        let epoch = ctrl.op_lock.lock().unwrap().reserve_grace("owner", false).unwrap();
        ctrl.disable_from_peer("owner", true).unwrap();
        assert!(ctrl.op_lock.lock().unwrap().expired("owner", epoch));
    }

    #[test]
    fn only_the_owner_or_local_stop_cancels_idle_grace() {
        let ctrl = PrivacyController::default();
        for peer in [Some("owner"), None] {
            let epoch = ctrl.op_lock.lock().unwrap().reserve_grace("owner", false).unwrap();
            ctrl.stop(peer, None, false).unwrap();
            let state = ctrl.op_lock.lock().unwrap();
            assert!(!state.expired("owner", epoch));
            assert!(state.pending_lock_peer.is_none());
        }
    }

    #[test]
    fn busy_or_superseded_disconnect_cannot_act_or_strand_idle_grace() {
        let mut state = Control::default();
        let old = state.reserve_grace("first", false).unwrap();
        assert!(!state.take_idle_grace("first", old, true));
        assert!(state.pending_lock_peer.is_none());
        let next = state.reserve_grace("second", false).unwrap();
        assert!(!state.take_idle_grace("first", old, false));
        assert!(state.expired("second", next));
        state.connected("second");
        assert!(!state.take_idle_grace("second", next, false));
        let fresh = state.reserve_grace("second", false).unwrap();
        assert!(state.take_idle_grace("second", fresh, false));
        assert!(!state.take_idle_grace("second", fresh, false));
    }

    #[test]
    fn failed_idle_spawn_locks_once_unless_replaced_or_deferred() {
        static LOCKS: AtomicU32 = AtomicU32::new(0);
        fn lock() { LOCKS.fetch_add(1, Ordering::SeqCst); }
        let _guard = TEST_IDLE_GRACE.lock().unwrap();
        let ctrl = PrivacyController::default();
        let failed = || Err(std::io::Error::other("synthetic spawn failure"));
        ctrl.schedule_with("first", Duration::ZERO, false, lock, |_| failed());
        assert_eq!(LOCKS.load(Ordering::SeqCst), 1);
        assert!(ctrl.op_lock.lock().unwrap().pending_lock_peer.is_none());
        for replacement in ["first", "other"] {
            let mut next = None;
            ctrl.schedule_with("first", Duration::ZERO, false, lock, |_| {
                let mut state = ctrl.op_lock.lock().unwrap();
                state.connected("first");
                next = state.reserve_grace(replacement, false);
                failed()
            });
            let mut state = ctrl.op_lock.lock().unwrap();
            assert!(state.expired(replacement, next.unwrap()));
            assert_eq!(LOCKS.load(Ordering::SeqCst), 1);
            state.invalidate();
        }

        let file = ctrl.file_session_with("first", lock);
        ctrl.schedule_with("first", Duration::ZERO, false, lock, |_| failed());
        assert!(ctrl.op_lock.lock().unwrap().lock_deferred);
        assert_eq!(LOCKS.load(Ordering::SeqCst), 1);
        drop(file);
        let deadline = Instant::now() + Duration::from_secs(5);
        while LOCKS.load(Ordering::SeqCst) == 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(LOCKS.load(Ordering::SeqCst), 2);
        assert!(ctrl.op_lock.lock().unwrap().pending_lock_peer.is_none());
    }

    struct FakeScreenLocked;
    impl FakeScreenLocked {
        fn new() -> Self {
            TEST_SCREEN_LOCKED.store(true, Ordering::SeqCst);
            Self
        }
    }
    impl Drop for FakeScreenLocked {
        fn drop(&mut self) {
            TEST_SCREEN_LOCKED.store(false, Ordering::SeqCst);
        }
    }

    #[test]
    fn failed_cover_grace_spawn_stops_only_the_disconnected_generation() {
        let _transition = TEST_COVER_TRANSITION.lock().unwrap();
        let _locked = FakeScreenLocked::new();
        let ctrl = PrivacyController::default();
        // A harmless pipe reader stands in for the helper. No windows or OS lock.
        let mut child = Command::new("/bin/cat").stdin(Stdio::piped()).spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let (stop, rx) = std::sync::mpsc::channel::<Stop>();
        let owner = "cover-spawn-test";
        ctrl.op_lock.lock().unwrap().cover = Cover::Active(Active {
            epoch: 0, owner_peer_id: owner.into(), child, stop,
        });
        let failure = || Err(std::io::Error::other("synthetic spawn failure"));
        ctrl.schedule_with(owner, RECONNECT_GRACE, true, || panic!("unexpected idle lock"), |_| {
            assert!(ctrl.op_lock.lock().unwrap().connected(owner));
            failure()
        });
        assert!(matches!(ctrl.op_lock.lock().unwrap().cover, Cover::Active(_)));
        assert!(rx.try_recv().is_err());

        let writer = thread::spawn(move || {
            let request = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            drop(input);
            request.written.send(Ok(())).unwrap();
            request.lock_first
        });
        ctrl.schedule_with(owner, RECONNECT_GRACE, true, || panic!("unexpected idle lock"), |_| failure());
        assert!(writer.join().unwrap());
        assert!(matches!(ctrl.op_lock.lock().unwrap().cover, Cover::Idle));
    }

    static TEST_IDLE_GRACE: Mutex<()> = Mutex::new(());

    #[test]
    fn idle_grace_action_runs_once_under_op_lock_without_sessions_lock() {
        let _guard = TEST_IDLE_GRACE.lock().unwrap();
        let ctrl = PrivacyController::default();
        let reserve = || ctrl.op_lock.lock().unwrap().reserve_grace("test-owner", false).unwrap();
        let stale = reserve();
        let current = reserve();
        ctrl.finish_idle_grace("test-owner", stale, || panic!("superseded"));
        ctrl.finish_idle_grace("wrong-owner", current, || panic!("foreign"));
        let mut ran = false;
        ctrl.finish_idle_grace("test-owner", current, || {
            assert!(crate::sessions::SESSIONS.try_lock().is_ok());
            assert!(ctrl.op_lock.try_lock().is_err());
            ran = true;
        });
        assert!(ran);
        ctrl.finish_idle_grace("test-owner", current, || panic!("duplicate"));
    }

    #[test]
    fn takeover_and_idle_action_serialize_in_either_order() {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        let _guard = TEST_IDLE_GRACE.lock().unwrap();
        let ctrl = PrivacyController::default();
        let reserve = || ctrl.op_lock.lock().unwrap().reserve_grace("old", false).unwrap();
        let stale = reserve();
        ctrl.transfer_owner("old", "new");
        ctrl.finish_idle_grace("old", stale, || panic!("takeover already finished"));

        let epoch = reserve();
        let (start, started) = channel();
        let (attempt, attempting) = channel();
        let (done, returned) = channel();
        let timeout = Duration::from_secs(5);
        thread::scope(|scope| {
            let ctrl_ref = &ctrl;
            scope.spawn(move || {
                started.recv_timeout(timeout).unwrap();
                assert!(ctrl_ref.op_lock.try_lock().is_err());
                attempt.send(()).unwrap();
                ctrl_ref.transfer_owner("old", "new");
                done.send(()).unwrap();
            });
            ctrl.finish_idle_grace("old", epoch, || {
                start.send(()).unwrap();
                attempting.recv_timeout(timeout).unwrap();
                assert_eq!(returned.recv_timeout(Duration::from_millis(50)), Err(RecvTimeoutError::Timeout));
            });
            returned.recv_timeout(timeout).unwrap();
        });
    }

    #[test]
    fn owner_file_session_postpones_idle_lock_until_its_last_guard_drops() {
        static LOCKS: AtomicU32 = AtomicU32::new(0);
        fn lock() { LOCKS.fetch_add(1, Ordering::SeqCst); }
        let _guard = TEST_IDLE_GRACE.lock().unwrap();
        let ctrl = PrivacyController::default();
        let reserve = |peer: &str| ctrl.op_lock.lock().unwrap().reserve_grace(peer, false).unwrap();

        // Another peer's transfer cannot hold back this peer's lock.
        let foreign = ctrl.file_session_with("file-other", lock);
        let mut locked = false;
        ctrl.finish_idle_grace("file-owner", reserve("file-owner"), || locked = true);
        assert!(locked);

        // The owner's own transfer postpones the lock instead of cancelling it.
        let epoch = reserve("file-owner");
        let first = ctrl.file_session_with("file-owner", lock);
        let second = ctrl.file_session_with("file-owner", lock);
        ctrl.finish_idle_grace("file-owner", epoch, || panic!("locked during the owner's transfer"));
        assert!(ctrl.op_lock.lock().unwrap().expired("file-owner", epoch));
        drop(foreign);
        drop(first);
        assert!(ctrl.op_lock.lock().unwrap().expired("file-owner", epoch));
        assert_eq!(LOCKS.load(Ordering::SeqCst), 0);

        // Its last session ending runs the deferred lock exactly once.
        drop(second);
        let deadline = Instant::now() + Duration::from_secs(5);
        while LOCKS.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(LOCKS.load(Ordering::SeqCst), 1);
        let state = ctrl.op_lock.lock().unwrap();
        assert!(state.pending_lock_peer.is_none() && state.file_sessions.is_empty());
    }

    #[test]
    fn deferred_lock_waits_for_expiry_and_yields_to_reconnect_or_busy_host() {
        let mut state = Control::default();
        // Ending before expiry leaves the lock to the running grace timer.
        let epoch = state.reserve_grace("owner", false).unwrap();
        state.file_sessions.insert("owner".into(), 1);
        assert_eq!(state.end_file_session("owner"), None);
        assert!(state.take_idle_grace("owner", epoch, false));

        // A reconnect cancels a deferred lock.
        let epoch = state.reserve_grace("owner", false).unwrap();
        state.file_sessions.insert("owner".into(), 1);
        assert!(!state.take_idle_grace("owner", epoch, false));
        assert!(state.expired("owner", epoch));
        state.connected("owner");
        assert_eq!(state.end_file_session("owner"), None);

        // A busy host still vetoes rather than postpones.
        let epoch = state.reserve_grace("owner", false).unwrap();
        state.file_sessions.insert("owner".into(), 1);
        assert!(!state.take_idle_grace("owner", epoch, true));
        assert!(state.pending_lock_peer.is_none());
        assert_eq!(state.end_file_session("owner"), None);

        // Only the owner's last session makes a deferred lock due.
        let epoch = state.reserve_grace("owner", false).unwrap();
        state.file_sessions.extend([("owner".to_owned(), 2), ("other".to_owned(), 1)]);
        assert!(!state.take_idle_grace("owner", epoch, false));
        assert_eq!(state.end_file_session("other"), None);
        assert_eq!(state.end_file_session("owner"), None);
        assert_eq!(state.end_file_session("owner"), Some(epoch));
        assert!(state.take_idle_grace("owner", epoch, false));
    }

    #[test]
    fn expired_timer_needs_the_same_owner_and_epoch() {
        let mut state = Control { pending_lock_peer: Some("old".into()), ..Default::default() };
        assert!(!state.expired("new", 0));
        assert!(state.expired("old", 0));
        assert!(!state.connected("new"));
        assert!(state.expired("old", 0));
        state.connected("old");
        state.pending_lock_peer = Some("old".into());
        assert!(!state.expired("old", 0));
        assert!(state.expired("old", 1));
        state.cover = Cover::Stopping;
        assert!(!state.expired("old", 1));
    }
}

/// Locks the screen (as ⌃⌘Q does): `SACLockScreenImmediate` from the
/// system's private login framework, looked up at run time; else the display
/// sleeps (which locks when a password is required after sleep).
pub fn lock_screen() {
    const LOGIN: &std::ffi::CStr = c"/System/Library/PrivateFrameworks/login.framework/Versions/Current/login";
    type Lock = unsafe extern "C" fn() -> i32;
    static LOCK: OnceLock<Option<Lock>> = OnceLock::new();
    let lock = LOCK.get_or_init(|| unsafe {
        let lib = libc::dlopen(LOGIN.as_ptr(), libc::RTLD_LAZY);
        if lib.is_null() { return None; }
        let f = libc::dlsym(lib, c"SACLockScreenImmediate".as_ptr());
        if f.is_null() {
            libc::dlclose(lib);
            return None;
        }
        // Keep the one successful handle alive for the cached function pointer.
        Some(std::mem::transmute::<*mut c_void, Lock>(f))
    });
    if let Some(lock) = lock {
        unsafe { lock(); }
        return;
    }
    if let Ok(mut child) = Command::new("/usr/bin/pmset").arg("displaysleepnow").spawn() {
        // Include the forced-stop and reap reserve in the same bounded budget.
        let _ = reap(&mut child, Instant::now() + Duration::from_secs(3), Ok(()), false);
    }
}

#[cfg(test)]
static TEST_SCREEN_LOCKED: AtomicBool = AtomicBool::new(false);

fn cover_screen_locked() -> bool {
    #[cfg(test)]
    if TEST_SCREEN_LOCKED.load(Ordering::SeqCst) {
        return true;
    }
    crate::desktop::screen_locked()
}

/// Locks the screen and waits (up to `wait`) until the lock screen is up.
fn lock_and_wait(wait: Duration) -> bool {
    lock_screen();
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if crate::desktop::screen_locked() {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    crate::desktop::screen_locked()
}

// ---- the cover process

type CGEventRef = *mut c_void;
type CFMachPortRef = *mut c_void;
type CFRunLoopSourceRef = *mut c_void;
type CGEventTapCallBack = extern "C" fn(*mut c_void, u32, CGEventRef, *mut c_void) -> CGEventRef;

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_SESSION_EVENT_TAP: u32 = 1;
const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CGEventTapCallBack,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGShieldingWindowLevel() -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFMachPortCreateRunLoopSource(alloc: *const c_void, port: CFMachPortRef, order: isize) -> CFRunLoopSourceRef;
    fn CFRunLoopGetMain() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: CFRunLoopSourceRef, mode: *const c_void);
    static kCFRunLoopCommonModes: *const c_void;
}

/// The event tap, so the callback can turn it back on.
static TAP: AtomicU64 = AtomicU64::new(0);

extern "C" fn tap_cb(_proxy: *mut c_void, ty: u32, ev: CGEventRef, _info: *mut c_void) -> CGEventRef {
    if ty == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT || ty == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT {
        let tap = TAP.load(Ordering::SeqCst) as CFMachPortRef;
        if !tap.is_null() {
            unsafe { CGEventTapEnable(tap, true) };
        }
        return ev;
    }
    if ev.is_null() || unsafe { CGEventGetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA) } == INJECTED_MARK {
        return ev;
    }
    std::ptr::null_mut()
}

/// Drops the Mac's own keyboard and mouse (all but the injected events):
/// at the HID level where allowed (the pointer stays put), else at the
/// session level. Needs Accessibility.
fn block_local_input() -> Result<&'static str> {
    for (tap, name) in [(K_CG_HID_EVENT_TAP, "HID"), (K_CG_SESSION_EVENT_TAP, "session")] {
        let port = unsafe {
            CGEventTapCreate(tap, K_CG_HEAD_INSERT_EVENT_TAP, K_CG_EVENT_TAP_OPTION_DEFAULT, !0u64, tap_cb, std::ptr::null_mut())
        };
        if port.is_null() {
            continue;
        }
        unsafe {
            let src = CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
            if src.is_null() { bail!("privacy cover: event tap has no run loop source"); }
            CFRunLoopAddSource(CFRunLoopGetMain(), src, kCFRunLoopCommonModes);
            CGEventTapEnable(port, true);
        }
        TAP.store(port as u64, Ordering::SeqCst);
        return Ok(name);
    }
    bail!("no event tap (Accessibility permission missing?)")
}

/// What the host told the cover (stdin), as the main loop reads it.
static LAST_PING: Mutex<Option<Instant>> = Mutex::new(None);
/// 1: take the cover away; 2: lock first, then take it away.
static EXIT: AtomicU32 = AtomicU32::new(0);

/// `remote-control privacy-cover --name <controller>`: the cover itself,
/// until the host says "off" or "lock" (or goes away).
pub fn run_cover(name: &str) -> Result<()> {
    use objc2::{MainThreadMarker, rc::autoreleasepool};
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEventMask};
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode};

    // Only the ready handshake belongs on stdout.
    crate::stats::LOG_STDERR.store(true, Ordering::Relaxed);
    let mtm = MainThreadMarker::new().ok_or_else(|| anyhow!("the cover must run on the main thread"))?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();

    *LAST_PING.lock().unwrap() = Some(Instant::now());
    thread::Builder::new().name("cover-stdin".into()).spawn(|| {
        for line in std::io::stdin().lock().lines() {
            match line.as_deref().map(str::trim) {
                Ok("ping") => *LAST_PING.lock().unwrap() = Some(Instant::now()),
                Ok("off") => return EXIT.store(1, Ordering::SeqCst),
                Ok("lock") => return EXIT.store(2, Ordering::SeqCst),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        // The host is gone without a word.
        EXIT.store(2, Ordering::SeqCst);
    })?;

    let mut windows = cover_windows(mtm, name);
    let level = block_local_input().context("privacy cover cannot block local input")?;
    println!("ready: {} display(s), local input blocked ({level} tap)", windows.len());
    std::io::stdout().flush()?;

    let mut screens = screen_frames(mtm);
    let mut checked = Instant::now();
    loop {
        autoreleasepool(|_| {
            let until = NSDate::dateWithTimeIntervalSinceNow(0.2);
            let mode = unsafe { NSDefaultRunLoopMode };
            if let Some(ev) = app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&until), mode, true) {
                app.sendEvent(&ev);
            }
        });
        let pinged = LAST_PING.lock().unwrap().is_some_and(|t| t.elapsed() < PING_TIMEOUT);
        if !pinged {
            log!("privacy cover: no word from the host for {} s", PING_TIMEOUT.as_secs());
            EXIT.store(2, Ordering::SeqCst);
        }
        match EXIT.load(Ordering::SeqCst) {
            1 => return Ok(()),
            2 => {
                // The windows stay up until the lock screen is.
                let locked = lock_and_wait(Duration::from_secs(5));
                log!("privacy cover: screen {}", if locked { "locked" } else { "NOT confirmed locked" });
                if !locked { bail!("screen lock not confirmed"); }
                return Ok(());
            }
            _ => {}
        }
        // Displays come and go: cover what there is now.
        if checked.elapsed() >= Duration::from_secs(1) {
            checked = Instant::now();
            let now = screen_frames(mtm);
            if now != screens {
                screens = now;
                for w in &windows {
                    w.orderOut(None);
                }
                windows = cover_windows(mtm, name);
            }
        }
    }
}

fn screen_frames(mtm: objc2::MainThreadMarker) -> Vec<(i64, i64, i64, i64)> {
    objc2_app_kit::NSScreen::screens(mtm)
        .iter()
        .map(|s| {
            let f = s.frame();
            (f.origin.x as i64, f.origin.y as i64, f.size.width as i64, f.size.height as i64)
        })
        .collect()
}

/// One cover window per screen: above everything, on every Space, clicks
/// pass through, never key or main (the controller's typing goes to the app
/// under it).
fn cover_windows(mtm: objc2::MainThreadMarker, name: &str) -> Vec<objc2::rc::Retained<objc2_app_kit::NSWindow>> {
    use objc2::{MainThreadOnly, rc::Retained};
    use objc2_app_kit::{
        NSBackingStoreType, NSColor, NSFont, NSScreen, NSTextAlignment, NSTextField, NSWindow, NSWindowCollectionBehavior,
        NSWindowSharingType, NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    let title = tr("这台 Mac 正在被远程控制", "This Mac is being controlled remotely");
    let sub = if crate::i18n::is_en() {
        format!("Privacy screen is on for \"{name}\". The keyboard and mouse here are paused.")
    } else {
        format!("「{name}」开启了隐私屏，本机键盘鼠标暂时不可用")
    };
    let mut out = Vec::new();
    for screen in NSScreen::screens(mtm).iter() {
        let frame = screen.frame();
        let win: Retained<NSWindow> = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { win.setReleasedWhenClosed(false) };
        win.setLevel(unsafe { CGShieldingWindowLevel() } as isize);
        win.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(0.06, 0.07, 0.09, 1.0)));
        win.setOpaque(true);
        win.setHasShadow(false);
        win.setIgnoresMouseEvents(true);
        win.setSharingType(NSWindowSharingType::None);
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        win.setFrame_display(frame, false);
        if let Some(view) = win.contentView() {
            let (w, h) = (frame.size.width, frame.size.height);
            let label = |text: &str, font: Retained<NSFont>, alpha: f64, y: f64, height: f64| {
                let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
                l.setFont(Some(&font));
                l.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, alpha)));
                l.setAlignment(NSTextAlignment::Center);
                l.setFrame(NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, height)));
                view.addSubview(&l);
            };
            label(title, NSFont::boldSystemFontOfSize(34.0), 0.92, h / 2.0 + 4.0, 46.0);
            label(&sub, NSFont::systemFontOfSize(17.0), 0.6, h / 2.0 - 34.0, 26.0);
        }
        win.orderFrontRegardless();
        out.push(win);
    }
    out
}
