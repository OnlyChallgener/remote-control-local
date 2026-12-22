//! Minimal native Windows privacy screen controller.
//!
//! Two backends under a single `PrivacyLease` ownership model:
//! - Default black-screen overlay (`WDA_EXCLUDEFROMCAPTURE` child process) + local input block.
//! - Optional physical screen-off (dedicated SudoVDA virtual display via `SetDisplayConfig`
//!   without `SDC_SAVE_TO_DATABASE` + SudoVDA 3 s watchdog) + local input block.
//!
//! No `privacy-restore.json` state machine, no live backend hot-switching, and a single
//! shared `Condvar` scheduler thread for disconnect grace and workstation locking.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

use crate::{
    i18n::tr,
    log,
    proto::{VdisplayHello, VdisplaySpec},
    vdisplay::{self, DriverState, VirtualDisplayManager},
};

mod input;
pub(crate) mod overlay;
#[cfg(test)]
mod tests;

use input::{InputBlocker, current_console_session_id, lock_workstation_and_wait};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrivacyCapabilities {
    pub overlay: bool,
    pub physical: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrivacyRequest {
    Manual,
    Automatic,
}

/// Grace period after an unexpected disconnect before locking and unmasking.
pub const RECONNECT_GRACE: Duration = Duration::from_secs(12);
/// Shorter grace period when QUIC already waited `IDLE_TIMEOUT` (10 s) to detect silence.
pub const TIMEOUT_RECONNECT_GRACE: Duration = Duration::from_secs(4);
/// A saved custom size without permission to auto-create a headless display.
pub(crate) const PRIVACY_CUSTOM_ONLY: u8 = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivacyEnableOutcome {
    pub lease_id: u64,
    pub display_id: Option<String>,
    pub notice: String,
    pub pending: bool,
}

/// Marker context attached when physical privacy topology may already have been
/// written but could not be confirmed or rolled back.
#[derive(Debug)]
pub(crate) struct PhysicalTopologyUncertain;

impl std::fmt::Display for PhysicalTopologyUncertain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr("物理隐私拓扑状态未确认", "Physical privacy display topology state is uncertain"))
    }
}

impl std::error::Error for PhysicalTopologyUncertain {}

/// Legacy recovery marker path kept only for uninstall / startup stale-file cleanup.
pub fn recovery_path(key_path: &Path) -> PathBuf {
    key_path.with_file_name("privacy-restore.json")
}

pub(crate) fn preferred_spec(hello: &VdisplayHello) -> Option<VdisplaySpec> {
    match hello.auto_mode {
        1 => Some(hello.auto_spec),
        2 | PRIVACY_CUSTOM_ONLY => Some(hello.saved_spec),
        _ => None,
    }
}

pub(crate) fn should_cancel_grace(owner_peer: &str, connected_peer: &str) -> bool {
    !owner_peer.is_empty() && owner_peer == connected_peer
}

pub(crate) fn confirmed_headless(vd: Option<&VirtualDisplayManager>) -> Result<bool> {
    crate::desktop::follow()?;
    let (paths, _) = crate::ccd::query_active_config()?;
    let managed = vd.map(VirtualDisplayManager::list).unwrap_or_default();
    Ok(!vdisplay::has_physical_active_output(&paths, &managed))
}

enum OverlayHandle {
    Real(overlay::OverlayGuard),
    #[cfg(test)]
    Fake {
        healthy: Arc<std::sync::atomic::AtomicBool>,
        stopped: Arc<std::sync::atomic::AtomicBool>,
        cursor_hidden: Arc<std::sync::atomic::AtomicBool>,
    },
}

impl OverlayHandle {
    fn is_alive(&self) -> bool {
        match self {
            Self::Real(g) => g.is_alive(),
            #[cfg(test)]
            Self::Fake { healthy, .. } => healthy.load(Ordering::SeqCst),
        }
    }
    fn is_healthy(&self) -> bool {
        match self {
            Self::Real(g) => g.is_healthy(),
            #[cfg(test)]
            Self::Fake { healthy, .. } => healthy.load(Ordering::SeqCst),
        }
    }
    fn hide_cursor(&mut self) {
        match self {
            Self::Real(g) => g.hide_cursor(),
            #[cfg(test)]
            Self::Fake { cursor_hidden, .. } => cursor_hidden.store(true, Ordering::SeqCst),
        }
    }
    fn stop(&mut self) {
        match self {
            Self::Real(g) => g.stop(),
            #[cfg(test)]
            Self::Fake { healthy, stopped, .. } => {
                healthy.store(false, Ordering::SeqCst);
                stopped.store(true, Ordering::SeqCst);
            }
        }
    }
}

impl Drop for OverlayHandle {
    fn drop(&mut self) {
        #[cfg(test)]
        if let Self::Fake { healthy, stopped, .. } = self {
            healthy.store(false, Ordering::SeqCst);
            stopped.store(true, Ordering::SeqCst);
        }
    }
}

enum PrivacyBackend {
    Overlay { guard: OverlayHandle },
    Physical,
}

struct PrivacyLease {
    lease_id: u64,
    owner_peer_id: String,
    #[allow(dead_code)]
    bound_session_id: u64,
    console_session_id: Option<u32>,
    backend: PrivacyBackend,
    input_blocker: Option<InputBlocker>,
    lock_failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ScheduledAction {
    PrivacyDisconnect { lease_id: u64, owner_peer_id: String, retries_left: u8 },
    IdleLock { peer_id: String, console_session_id: Option<u32> },
}

#[derive(Default)]
struct SchedulerState {
    deadline: Option<(Instant, ScheduledAction)>,
    stopped: bool,
    started: bool,
}

struct PendingOverlay {
    owner_peer_id: String,
    bound_session_id: u64,
    fallback_notice: String,
    staged: Option<OverlayHandle>,
    console_session_id: Option<u32>,
}

struct Inner {
    key_path: PathBuf,
    service: bool,
    vdisplay: Option<VirtualDisplayManager>,
    op_lock: Mutex<()>,
    lease: Mutex<Option<PrivacyLease>>,
    pending_overlay: Mutex<Option<PendingOverlay>>,
    next_lease_id: AtomicU64,
    last_broken_overlay_lease: AtomicU64,
    scheduler: Mutex<SchedulerState>,
    scheduler_cv: Condvar,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Ok(mut st) = self.scheduler.lock() {
            st.stopped = true;
            st.deadline = None;
            self.scheduler_cv.notify_all();
        }
    }
}

struct EnableDeps<'a> {
    driver_state: Box<dyn FnOnce() -> DriverState + 'a>,
    physical_healthy: Box<dyn Fn() -> bool + 'a>,
    attach_physical: Box<dyn FnOnce(&str, &str, VdisplaySpec) -> Result<Option<String>> + 'a>,
    remove_physical: Box<dyn Fn() -> Result<()> + 'a>,
    start_overlay: Box<dyn FnOnce(bool) -> Result<OverlayHandle> + 'a>,
    start_staged_overlay: Box<dyn FnOnce(bool) -> Result<OverlayHandle> + 'a>,
    can_stage_overlay: Box<dyn Fn() -> bool + 'a>,
    desktop_shown: Box<dyn Fn() -> bool + 'a>,
    start_blocker: Box<dyn FnOnce() -> Option<InputBlocker> + 'a>,
    probe_console: Box<dyn FnOnce() -> Option<u32> + 'a>,
    lock_fn: Box<dyn FnOnce(bool, Option<u32>) -> bool + 'a>,
}

#[derive(Clone)]
pub struct PrivacyController {
    inner: Arc<Inner>,
}

impl PrivacyController {
    pub fn new(key_path: PathBuf, service: bool, vdisplay: Option<VirtualDisplayManager>) -> Self {
        let legacy = recovery_path(&key_path);
        if legacy.exists() {
            log!("privacy: removing stale legacy recovery file {}", legacy.display());
            let _ = std::fs::remove_file(&legacy);
        }
        Self {
            inner: Arc::new(Inner {
                key_path,
                service,
                vdisplay,
                op_lock: Mutex::new(()),
                lease: Mutex::new(None),
                pending_overlay: Mutex::new(None),
                next_lease_id: AtomicU64::new(1),
                last_broken_overlay_lease: AtomicU64::new(0),
                scheduler: Mutex::new(SchedulerState::default()),
                scheduler_cv: Condvar::new(),
            }),
        }
    }

    pub fn capabilities(&self) -> PrivacyCapabilities {
        PrivacyCapabilities { overlay: true, physical: self.driver_installed() }
    }

    fn driver_state(&self) -> DriverState {
        self.inner.vdisplay.as_ref().map_or(DriverState::NotInstalled, |vd| vd.driver_state(false))
    }

    fn driver_installed(&self) -> bool {
        self.driver_state() == DriverState::Installed
    }

    pub fn active_lease_id(&self) -> Option<u64> {
        self.inner.lease.lock().unwrap().as_ref().map(|l| l.lease_id)
    }

    pub(crate) fn was_overlay_lease_broken(&self, lease_id: u64) -> bool {
        lease_id != 0 && self.inner.last_broken_overlay_lease.load(Ordering::Acquire) == lease_id
    }

    pub fn is_active(&self) -> bool {
        self.inner.lease.lock().unwrap().is_some()
    }

    pub fn is_active_for(&self, peer_id: &str) -> bool {
        self.inner.lease.lock().unwrap().as_ref().is_some_and(|l| l.owner_peer_id == peer_id)
    }

    pub(crate) fn vdisplay(&self) -> Option<&VirtualDisplayManager> {
        self.inner.vdisplay.as_ref()
    }

    pub fn is_overlay_active(&self) -> bool {
        self.inner.lease.lock().unwrap().as_ref().is_some_and(|l| matches!(l.backend, PrivacyBackend::Overlay { .. }))
    }

    pub fn is_physical_active(&self) -> bool {
        self.inner.lease.lock().unwrap().as_ref().is_some_and(|l| matches!(l.backend, PrivacyBackend::Physical))
    }

    pub fn overlay_healthy(&self) -> bool {
        self.inner.lease.lock().unwrap().as_ref().is_some_and(|l| {
            matches!(&l.backend, PrivacyBackend::Overlay { guard } if guard.is_healthy())
        })
    }

    pub fn is_overlay_broken(&self) -> bool {
        self.inner.lease.lock().unwrap().as_ref().is_some_and(|l| {
            matches!(&l.backend, PrivacyBackend::Overlay { guard } if !guard.is_healthy())
        })
    }

    pub fn protected_display(&self) -> Option<String> {
        if !self.is_physical_active() {
            return None;
        }
        self.inner.vdisplay.as_ref().and_then(|vd| vd.protected_display_id())
    }

    pub fn lock_error(&self) -> String {
        if self.inner.lease.lock().unwrap().as_ref().is_some_and(|l| l.lock_failed) {
            tr("未能确认锁屏，隐私屏保持开启", "Windows lock was not confirmed. Privacy screen remains active.").into()
        } else {
            String::new()
        }
    }

    pub(crate) fn blocks_remote_update(&self, controller: Option<&str>) -> bool {
        self.inner.lease.lock().unwrap().as_ref().is_some_and(|l| Some(l.owner_peer_id.as_str()) != controller)
    }

    pub(crate) fn transfer_owner(&self, from: &str, to: &str) {
        if from == to {
            return;
        }
        let _op = self.inner.op_lock.lock().unwrap();
        let mut transferred = None;
        if let Some(l) = self.inner.lease.lock().unwrap().as_mut() && l.owner_peer_id == from {
            l.owner_peer_id = to.to_owned();
            l.lock_failed = false;
            transferred = Some(l.lease_id);
        }
        self.cancel_deadline(|a| match a {
            ScheduledAction::PrivacyDisconnect { lease_id, .. } => transferred == Some(*lease_id),
            ScheduledAction::IdleLock { peer_id, .. } => peer_id == from,
        });
        if let Some(vd) = &self.inner.vdisplay {
            vd.transfer_owner(from, to);
        }
    }

    fn physical_display_healthy(&self) -> bool {
        self.inner.vdisplay.as_ref().is_some_and(|vd| vd.is_physical_privacy_healthy())
    }

    fn disable_physical_topology(&self) -> Result<()> {
        if let Some(vd) = &self.inner.vdisplay {
            vd.set_physical_privacy(false, "", "", vdisplay::DesiredSpec::default())?;
        }
        Ok(())
    }

    pub(crate) fn prepare_primary(&self, peer: &str, _trusted: bool) -> Result<bool> {
        self.prepare_primary_with(
            peer,
            || self.physical_display_healthy(),
            || self.disable_physical_topology(),
            InputBlocker::start,
            lock_workstation_and_wait,
        )
    }

    fn prepare_primary_with(
        &self,
        peer: &str,
        physical_healthy: impl FnOnce() -> bool,
        remove_physical: impl FnOnce() -> Result<()>,
        start_blocker: impl FnOnce() -> Option<InputBlocker>,
        lock_fn: impl FnOnce(bool, Option<u32>) -> bool,
    ) -> Result<bool> {
        let _op = self.inner.op_lock.lock().unwrap();
        if self.inner.lease.lock().unwrap().as_ref().is_some_and(|l| l.owner_peer_id != peer) {
            bail!("{}", tr("另一台设备正在使用隐私屏", "Privacy screen belongs to a different controller"));
        }
        if !self.on_peer_connected(peer) {
            return Ok(false);
        }
        enum LeaseProbe {
            OverlayBroken(u64),
            Physical(u64),
            Healthy,
        }
        let probe = match self.inner.lease.lock().unwrap().as_ref() {
            Some(l) => match &l.backend {
                PrivacyBackend::Overlay { guard } if !guard.is_healthy() => LeaseProbe::OverlayBroken(l.lease_id),
                PrivacyBackend::Physical => LeaseProbe::Physical(l.lease_id),
                _ => LeaseProbe::Healthy,
            },
            None => return Ok(false),
        };
        match probe {
            LeaseProbe::OverlayBroken(lease_id) => {
                log!("privacy: overlay unhealthy on reconnect (lease={lease_id}); locking before teardown");
                self.disable_overlay_on_break_locked(lease_id, "prepare_primary", lock_fn);
                return Ok(false);
            }
            LeaseProbe::Physical(lease_id) => {
                if !physical_healthy() {
                    self.disable_physical_on_break_locked(lease_id, "prepare_primary", remove_physical, Some(lock_fn))?;
                    return Ok(false);
                }
                let needs_blocker = self.inner.lease.lock().unwrap().as_ref()
                    .is_some_and(|a| a.lease_id == lease_id && a.input_blocker.is_none());
                if needs_blocker {
                    let Some(blocker) = start_blocker() else {
                        bail!("{}", tr("无法恢复本地输入锁定，隐私屏不可用", "Failed to restore local input blocker; privacy screen unavailable"));
                    };
                    if let Some(a) = self.inner.lease.lock().unwrap().as_mut() && a.lease_id == lease_id {
                        a.input_blocker = Some(blocker);
                    }
                }
            }
            LeaseProbe::Healthy => {}
        }
        Ok(true)
    }

    #[allow(dead_code)]
    pub fn enable(
        &self, peer_id: &str, peer_name: &str, preferred: Option<VdisplaySpec>,
        prefer_physical: bool, request: PrivacyRequest, close_detached: impl FnOnce(),
    ) -> Result<PrivacyEnableOutcome> {
        self.enable_inner(None, peer_id, peer_name, preferred, prefer_physical, &[], request, close_detached)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn enable_for_session(
        &self, session_id: usize, peer_id: &str, peer_name: &str, preferred: Option<VdisplaySpec>,
        prefer_physical: bool, restore_vdisplays: &[VdisplaySpec], request: PrivacyRequest,
        close_detached: impl FnOnce(),
    ) -> Result<PrivacyEnableOutcome> {
        self.enable_inner(Some(session_id), peer_id, peer_name, preferred, prefer_physical, restore_vdisplays, request, close_detached)
    }

    #[allow(clippy::too_many_arguments)]
    fn enable_inner(
        &self, session_id: Option<usize>, peer_id: &str, peer_name: &str, preferred: Option<VdisplaySpec>,
        prefer_physical: bool, restore_vdisplays: &[VdisplaySpec], request: PrivacyRequest,
        close_detached: impl FnOnce(),
    ) -> Result<PrivacyEnableOutcome> {
        let deps = EnableDeps {
            driver_state: Box::new(|| self.driver_state()),
            physical_healthy: Box::new(|| self.physical_display_healthy()),
            attach_physical: Box::new(|pid, pname, s| {
                let Some(vd) = &self.inner.vdisplay else {
                    bail!("{}", tr("虚拟屏管理器不可用", "Virtual display manager unavailable"));
                };
                vd.set_physical_privacy_with_restore(
                    true,
                    pid,
                    pname,
                    vdisplay::DesiredSpec {
                        width: s.width,
                        height: s.height,
                        hz: s.hz,
                        dpi_percent: s.dpi_percent,
                    },
                    restore_vdisplays,
                )
            }),
            remove_physical: Box::new(|| self.disable_physical_topology()),
            start_overlay: Box::new(|svc| overlay::OverlayGuard::start(svc).map(OverlayHandle::Real)),
            start_staged_overlay: Box::new(|svc| overlay::OverlayGuard::start_staged(svc).map(OverlayHandle::Real)),
            can_stage_overlay: Box::new(|| !self.inner.service || crate::term_proc::env_state() == "locked"),
            desktop_shown: Box::new(crate::desktop::user_desktop_shown),
            start_blocker: Box::new(InputBlocker::start),
            probe_console: Box::new(|| current_console_session_id(self.inner.service)),
            lock_fn: Box::new(lock_workstation_and_wait),
        };
        self.enable_inner_with(session_id, peer_id, peer_name, preferred, prefer_physical, request, close_detached, deps)
    }

    #[allow(clippy::too_many_arguments)]
    fn enable_inner_with(
        &self, session_id: Option<usize>, peer_id: &str, peer_name: &str, preferred: Option<VdisplaySpec>,
        prefer_physical: bool, request: PrivacyRequest, close_detached: impl FnOnce(), deps: EnableDeps<'_>,
    ) -> Result<PrivacyEnableOutcome> {
        let _op = self.inner.op_lock.lock().unwrap();
        if let Some(sid) = session_id
            && (crate::sessions::is_taken_over_id(sid) || !crate::host::unique_primary(peer_id, sid))
        {
            bail!("{}", tr("会话已结束，已取消开启隐私屏", "Session ended; cancelled enabling privacy screen"));
        }

        // Forbid live manual hot-switching between overlay and physical modes.
        // Auto-reconnect may reuse an active overlay lease that previously fell back.
        enum ExistingLease {
            Physical(u64),
            Overlay { lease_id: u64, healthy: bool },
        }
        let existing = {
            let mut st = self.inner.lease.lock().unwrap();
            match st.as_mut() {
                Some(a) if a.owner_peer_id != peer_id => {
                    bail!("{}", tr("另一台设备正在使用隐私屏", "Privacy screen is already active for another controller"));
                }
                Some(a) => match &a.backend {
                    PrivacyBackend::Physical => Some(ExistingLease::Physical(a.lease_id)),
                    PrivacyBackend::Overlay { guard } => {
                        if prefer_physical && request != PrivacyRequest::Automatic {
                            bail!("{}", tr("请先关闭隐私屏再切换模式", "Please turn off privacy screen before switching mode"));
                        }
                        let healthy = guard.is_healthy();
                        if healthy { a.lock_failed = false; }
                        Some(ExistingLease::Overlay { lease_id: a.lease_id, healthy })
                    }
                },
                None => None,
            }
        };
        match existing {
            Some(ExistingLease::Physical(lease_id)) => {
                if (deps.physical_healthy)() {
                    if !prefer_physical {
                        bail!("{}", tr("请先关闭隐私屏再切换模式", "Please turn off privacy screen before switching mode"));
                    }
                    let needs_blocker = self.inner.lease.lock().unwrap().as_ref()
                        .is_some_and(|a| a.lease_id == lease_id && a.input_blocker.is_none());
                    if needs_blocker {
                        let Some(blocker) = (deps.start_blocker)() else {
                            bail!("{}", tr("无法恢复本地输入锁定，隐私屏不可用", "Failed to restore local input blocker; privacy screen unavailable"));
                        };
                        if let Some(a) = self.inner.lease.lock().unwrap().as_mut() && a.lease_id == lease_id {
                            a.input_blocker = Some(blocker);
                        }
                    }
                    if let Some(a) = self.inner.lease.lock().unwrap().as_mut() && a.lease_id == lease_id {
                        a.lock_failed = false;
                    }
                    self.cancel_deadline(|a| matches!(a, ScheduledAction::PrivacyDisconnect { lease_id: id, .. } if *id == lease_id));
                    return Ok(PrivacyEnableOutcome {
                        lease_id,
                        display_id: self.inner.vdisplay.as_ref().and_then(|vd| vd.privacy_target_display_id()),
                        notice: String::new(),
                        pending: false,
                    });
                }
                self.disable_physical_on_break_locked(
                    lease_id,
                    "enable",
                    || (deps.remove_physical)(),
                    None::<fn(bool, Option<u32>) -> bool>,
                )?;
            }
            Some(ExistingLease::Overlay { lease_id, healthy }) => {
                self.cancel_deadline(|a| matches!(a, ScheduledAction::PrivacyDisconnect { lease_id: id, .. } if *id == lease_id));
                if healthy {
                    return Ok(PrivacyEnableOutcome { lease_id, display_id: None, notice: String::new(), pending: false });
                }
                self.disable_overlay_on_break_locked(lease_id, "enable", deps.lock_fn);
                bail!("{}", tr(
                    "黑屏隐私遮罩窗口已失效，已关闭隐私屏，请重试",
                    "Black-screen privacy overlay is no longer active; privacy screen was turned off. Please retry."
                ));
            }
            None => {}
        }

        let spec = preferred.unwrap_or(VdisplaySpec {
            width: vdisplay::DEFAULT_WIDTH, height: vdisplay::DEFAULT_HEIGHT, hz: vdisplay::DEFAULT_HZ, dpi_percent: 0,
        });
        let bound_session_id = session_id.unwrap_or(0) as u64;
        let mut fallback_notice = String::new();

        if prefer_physical {
            match (deps.driver_state)() {
                DriverState::Installed => {
                    close_detached();
                    let console_session_id = (deps.probe_console)();
                    // Once topology mutation starts, never silently fall back to overlay on error.
                    let display_id = (deps.attach_physical)(peer_id, peer_name, spec)
                        .context(PhysicalTopologyUncertain)?;
                    let Some(input_blocker) = (deps.start_blocker)() else {
                        if let Err(e) = (deps.remove_physical)() {
                            log!("privacy: rollback set_physical_privacy(false) failed: {e:#}");
                            return Err(e.context(tr("无法启用本地输入锁定，且恢复物理显示失败", "Failed to enable local input blocker and failed to restore physical displays")).context(PhysicalTopologyUncertain));
                        }
                        bail!("{}", tr("无法启用本地输入锁定，已取消开启隐私屏", "Failed to enable local input blocker; cancelled enabling privacy screen"));
                    };
                    let lease_id = self.commit_lease(
                        peer_id, bound_session_id, console_session_id,
                        PrivacyBackend::Physical, input_blocker,
                    );
                    log!("privacy: enabled physical screen-off (lease={lease_id}, display={display_id:?})");
                    return Ok(PrivacyEnableOutcome { lease_id, display_id, notice: String::new(), pending: false });
                }
                DriverState::NotInstalled => {
                    fallback_notice = tr("未安装虚拟屏驱动，已自动使用黑屏遮罩", "Virtual display driver not installed; fell back to black-screen overlay").into();
                    log!("privacy: SudoVDA driver not installed before topology write; falling back to overlay");
                }
                DriverState::Installing => {
                    bail!("{}", tr("虚拟屏驱动正在安装中，请稍后再试", "Virtual display driver is currently installing; please try again shortly"));
                }
                DriverState::Failed(err) => {
                    bail!("{}{err}", tr("虚拟屏驱动状态异常：", "Virtual display driver error: "));
                }
            }
        }

        if !(deps.desktop_shown)() {
            let (existing_staged, existing_console) = {
                let mut pending = self.inner.pending_overlay.lock().unwrap();
                if pending.as_ref().is_some_and(|p| p.owner_peer_id != peer_id) {
                    bail!("{}", tr("另一台设备正在使用隐私屏", "Privacy screen is already active for another controller"));
                }
                pending.as_mut().map_or((None, None), |p| (p.staged.take(), p.console_session_id))
            };
            let console_session_id = (deps.probe_console)();
            let staged = match existing_staged {
                Some(g) if g.is_alive() && existing_console == console_session_id => Some(g),
                stale => {
                    drop(stale);
                    if (deps.can_stage_overlay)() {
                        match (deps.start_staged_overlay)(self.inner.service) {
                            Ok(g) => Some(g),
                            Err(e) => {
                                log!("privacy: pre-staging black-screen overlay on lock screen failed: {e:#}");
                                None
                            }
                        }
                    } else {
                        None
                    }
                }
            };
            let notice = if !fallback_notice.is_empty() {
                fallback_notice.clone()
            } else {
                tr(
                    "已连接锁屏，解锁后将自动开启黑屏隐私遮罩",
                    "Connected on lock screen; black-screen privacy overlay will start automatically after unlock",
                )
                .into()
            };
            let old = self.inner.pending_overlay.lock().unwrap().replace(PendingOverlay {
                owner_peer_id: peer_id.to_owned(),
                bound_session_id,
                fallback_notice,
                staged,
                console_session_id,
            });
            drop(old);
            log!("privacy: deferred black-screen overlay until desktop unlock");
            return Ok(PrivacyEnableOutcome { lease_id: 0, display_id: None, notice, pending: true });
        }
        close_detached();
        let stale_pending = self.inner.pending_overlay.lock().unwrap().take();
        let console_session_id = (deps.probe_console)();
        let mut guard = match stale_pending {
            Some(PendingOverlay { owner_peer_id, staged: Some(mut g), console_session_id: staged_cs, .. })
                if owner_peer_id == peer_id && g.is_alive() && staged_cs == console_session_id =>
            {
                g.hide_cursor();
                g
            }
            other => {
                drop(other);
                (deps.start_overlay)(self.inner.service)
                    .with_context(|| tr("无法启动黑屏隐私遮罩", "Failed to start black-screen privacy overlay"))?
            }
        };
        let Some(input_blocker) = (deps.start_blocker)() else {
            guard.stop();
            bail!("{}", tr("无法启用本地输入锁定，已取消开启隐私屏", "Failed to enable local input blocker; cancelled enabling privacy screen"));
        };
        let lease_id = self.commit_lease(
            peer_id, bound_session_id, console_session_id,
            PrivacyBackend::Overlay { guard }, input_blocker,
        );
        log!("privacy: enabled black-screen overlay (lease={lease_id})");
        Ok(PrivacyEnableOutcome { lease_id, display_id: None, notice: fallback_notice, pending: false })
    }

    pub fn clear_pending_for_session(&self, peer_id: &str, session_id: u64) {
        let taken = {
            let mut pending = self.inner.pending_overlay.lock().unwrap();
            if pending.as_ref().is_some_and(|p| p.owner_peer_id == peer_id && p.bound_session_id == session_id) {
                pending.take()
            } else {
                None
            }
        };
        drop(taken);
    }

    pub fn has_pending_overlay(&self) -> bool {
        self.inner.pending_overlay.lock().unwrap().is_some()
    }

    pub fn activate_pending_overlay(&self) -> Option<Result<PrivacyEnableOutcome>> {
        self.activate_pending_overlay_with(
            crate::desktop::user_desktop_shown,
            |svc| overlay::OverlayGuard::start(svc).map(OverlayHandle::Real),
            InputBlocker::start,
            || current_console_session_id(self.inner.service),
        )
    }

    fn activate_pending_overlay_with(
        &self,
        desktop_shown: impl FnOnce() -> bool,
        start_overlay: impl FnOnce(bool) -> Result<OverlayHandle>,
        start_blocker: impl FnOnce() -> Option<InputBlocker>,
        probe_console: impl FnOnce() -> Option<u32>,
    ) -> Option<Result<PrivacyEnableOutcome>> {
        let _op = self.inner.op_lock.lock().unwrap();
        let pending = self.inner.pending_overlay.lock().unwrap().take()?;
        if !desktop_shown() {
            *self.inner.pending_overlay.lock().unwrap() = Some(pending);
            return None;
        }
        if self.inner.lease.lock().unwrap().is_some() {
            drop(pending);
            return None;
        }
        let PendingOverlay {
            owner_peer_id,
            bound_session_id,
            fallback_notice,
            staged,
            console_session_id: staged_console,
        } = pending;
        let result = (|| -> Result<PrivacyEnableOutcome> {
            let console_session_id = probe_console();
            let mut guard = match staged {
                Some(mut g) if g.is_alive() && staged_console == console_session_id => {
                    g.hide_cursor();
                    g
                }
                stale => {
                    drop(stale);
                    start_overlay(self.inner.service)
                        .with_context(|| tr("无法启动黑屏隐私遮罩", "Failed to start black-screen privacy overlay"))?
                }
            };
            let Some(input_blocker) = start_blocker() else {
                guard.stop();
                bail!("{}", tr("无法启用本地输入锁定，已取消开启隐私屏", "Failed to enable local input blocker; cancelled enabling privacy screen"));
            };
            let lease_id = self.commit_lease(
                &owner_peer_id,
                bound_session_id,
                console_session_id,
                PrivacyBackend::Overlay { guard },
                input_blocker,
            );
            log!("privacy: activated deferred black-screen overlay after unlock (lease={lease_id})");
            Ok(PrivacyEnableOutcome { lease_id, display_id: None, notice: fallback_notice, pending: false })
        })();
        Some(result)
    }

    fn commit_lease(
        &self, owner_peer_id: &str, bound_session_id: u64, console_session_id: Option<u32>,
        backend: PrivacyBackend, input_blocker: InputBlocker,
    ) -> u64 {
        let lease_id = self.inner.next_lease_id.fetch_add(1, Ordering::SeqCst);
        self.cancel_deadline(|_| true);
        let taken = self.inner.pending_overlay.lock().unwrap().take();
        drop(taken);
        *self.inner.lease.lock().unwrap() = Some(PrivacyLease {
            lease_id,
            owner_peer_id: owner_peer_id.to_owned(),
            bound_session_id,
            console_session_id,
            backend,
            input_blocker: Some(input_blocker),
            lock_failed: false,
        });
        lease_id
    }

    pub fn disable(&self, lock_first: bool) -> Result<()> {
        let _op = self.inner.op_lock.lock().unwrap();
        self.disable_locked_with(lock_first, || self.disable_physical_topology(), lock_workstation_and_wait)
    }

    pub fn disable_from_peer(&self, peer: &str, lock_first: bool) -> Result<()> {
        let _op = self.inner.op_lock.lock().unwrap();
        self.disable_from_peer_locked(peer, lock_first)
    }

    fn disable_from_peer_locked(&self, peer: &str, lock_first: bool) -> Result<()> {
        if self.inner.lease.lock().unwrap().as_ref().is_some_and(|l| l.owner_peer_id != peer) {
            bail!("仅原主控可关闭隐私屏 / Only the owning controller may disable privacy screen");
        }
        let taken = {
            let mut pending = self.inner.pending_overlay.lock().unwrap();
            if pending.as_ref().is_some_and(|p| p.owner_peer_id != peer) {
                bail!("仅原主控可关闭隐私屏 / Only the owning controller may disable privacy screen");
            }
            pending.take()
        };
        drop(taken);
        if lock_first && !self.is_active() {
            return Ok(());
        }
        self.disable_locked_with(lock_first, || self.disable_physical_topology(), lock_workstation_and_wait)
    }

    fn disable_locked_with(
        &self,
        lock_first: bool,
        remove_physical: impl FnOnce() -> Result<()>,
        lock_fn: impl FnOnce(bool, Option<u32>) -> bool,
    ) -> Result<()> {
        let taken = self.inner.pending_overlay.lock().unwrap().take();
        drop(taken);
        self.cancel_deadline(|_| true);
        let (lease_id, is_physical, console_session_id) = {
            let st = self.inner.lease.lock().unwrap();
            let Some(a) = st.as_ref() else { return Ok(()) };
            (a.lease_id, matches!(a.backend, PrivacyBackend::Physical), a.console_session_id)
        };
        log!("privacy: disabling {} (lease={lease_id}, lock_first={lock_first})", if is_physical { "physical" } else { "overlay" });
        if lock_first && !lock_fn(self.inner.service, console_session_id) {
            log!("privacy: workstation lock not confirmed (lease={lease_id}); keeping protection active");
            if let Some(a) = self.inner.lease.lock().unwrap().as_mut() && a.lease_id == lease_id {
                a.lock_failed = true;
            }
            bail!("{}", tr("未能确认 Windows 已锁定，隐私屏保持开启", "Could not confirm Windows lock; keeping privacy screen active"));
        }
        if is_physical && let Err(e) = remove_physical() {
            // Once workstation lock is confirmed, always release local input blocking so
            // the local user is never deadlocked at the lock screen while topology retries.
            if lock_first
                && let Some(a) = self.inner.lease.lock().unwrap().as_mut()
                && a.lease_id == lease_id
            {
                a.input_blocker.take();
            }
            return Err(e);
        }
        let Some(active) = self.inner.lease.lock().unwrap().take() else { return Ok(()) };
        drop(active.input_blocker);
        if let PrivacyBackend::Overlay { mut guard } = active.backend {
            guard.stop();
        }
        if !crate::host::any_desktop_active() {
            self.restore_dpi_if_idle_locked();
        }
        Ok(())
    }

    /// Tears down an active overlay lease ONLY if `lease_id` matches the current lease.
    pub fn disable_overlay_on_break(&self, lease_id: u64, reason: &str) -> bool {
        let _op = self.inner.op_lock.lock().unwrap();
        self.disable_overlay_on_break_locked(lease_id, reason, lock_workstation_and_wait)
    }

    fn disable_overlay_on_break_locked(
        &self, lease_id: u64, reason: &str, lock_fn: impl FnOnce(bool, Option<u32>) -> bool,
    ) -> bool {
        let console_session_id = match self.inner.lease.lock().unwrap().as_ref() {
            Some(l) if l.lease_id == lease_id && matches!(l.backend, PrivacyBackend::Overlay { .. }) => l.console_session_id,
            _ => return false,
        };
        log!("privacy: overlay broken (lease={lease_id}, reason={reason}); locking before teardown");
        if !lock_fn(self.inner.service, console_session_id) {
            log!("privacy: workstation lock not confirmed on overlay break (lease={lease_id}, reason={reason})");
        }
        self.cancel_deadline(|a| matches!(a, ScheduledAction::PrivacyDisconnect { lease_id: id, .. } if *id == lease_id));
        let taken = {
            let mut st = self.inner.lease.lock().unwrap();
            if st.as_ref().is_some_and(|l| l.lease_id == lease_id) { st.take() } else { None }
        };
        if let Some(active) = taken {
            self.inner.last_broken_overlay_lease.store(lease_id, Ordering::Release);
            drop(active.input_blocker);
            if let PrivacyBackend::Overlay { mut guard } = active.backend { guard.stop(); }
            if !crate::host::any_desktop_active() {
                self.restore_dpi_if_idle_locked();
            }
            return true;
        }
        false
    }

    fn disable_physical_on_break_locked(
        &self,
        lease_id: u64,
        reason: &str,
        remove_physical: impl FnOnce() -> Result<()>,
        lock_fn: Option<impl FnOnce(bool, Option<u32>) -> bool>,
    ) -> Result<bool> {
        let console_session_id = match self.inner.lease.lock().unwrap().as_ref() {
            Some(l) if l.lease_id == lease_id && matches!(l.backend, PrivacyBackend::Physical) => {
                l.console_session_id
            }
            _ => return Ok(false),
        };
        log!("privacy: physical display unhealthy (lease={lease_id}, reason={reason}); tearing down dead lease");
        if let Some(lock_fn) = lock_fn && !lock_fn(self.inner.service, console_session_id) {
            log!("privacy: workstation lock not confirmed on physical break (lease={lease_id}, reason={reason}); keeping protection active");
            if let Some(a) = self.inner.lease.lock().unwrap().as_mut() && a.lease_id == lease_id {
                a.lock_failed = true;
            }
            bail!("{}", tr("未能确认 Windows 已锁定，隐私屏保持开启", "Could not confirm Windows lock; keeping privacy screen active"));
        }
        if let Err(e) = remove_physical() {
            log!("privacy: cleanup remove_privacy_display failed on break (lease={lease_id}): {e:#}");
        }
        self.cancel_deadline(|a| matches!(a, ScheduledAction::PrivacyDisconnect { lease_id: id, .. } if *id == lease_id));
        let taken = {
            let mut st = self.inner.lease.lock().unwrap();
            if st.as_ref().is_some_and(|l| l.lease_id == lease_id) { st.take() } else { None }
        };
        if let Some(active) = taken {
            drop(active.input_blocker);
            if !crate::host::any_desktop_active() {
                self.restore_dpi_if_idle_locked();
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub fn on_peer_connected(&self, peer_id: &str) -> bool {
        self.cancel_deadline(|a| match a {
            ScheduledAction::IdleLock { peer_id: p, .. } => should_cancel_grace(p, peer_id),
            ScheduledAction::PrivacyDisconnect { owner_peer_id, .. } => should_cancel_grace(owner_peer_id, peer_id),
        });
        let mut st = self.inner.lease.lock().unwrap();
        if let Some(a) = st.as_mut() && should_cancel_grace(&a.owner_peer_id, peer_id) {
            a.lock_failed = false;
            log!("privacy: owner peer reconnected; keeping lease {} active", a.lease_id);
            return true;
        }
        false
    }

    pub fn on_peer_disconnected(&self, peer_id: &str, grace: Duration) {
        let action = {
            let _op = self.inner.op_lock.lock().unwrap();
            if !crate::host::peer_has_primary(peer_id) {
                let taken = {
                    let mut pending = self.inner.pending_overlay.lock().unwrap();
                    if pending.as_ref().is_some_and(|p| p.owner_peer_id == peer_id) {
                        pending.take()
                    } else {
                        None
                    }
                };
                drop(taken);
            }
            let st = self.inner.lease.lock().unwrap();
            let Some(a) = st.as_ref() else { return };
            if a.owner_peer_id != peer_id || crate::host::peer_has_primary(peer_id) { return; }
            ScheduledAction::PrivacyDisconnect { lease_id: a.lease_id, owner_peer_id: peer_id.to_owned(), retries_left: 6 }
        };
        self.schedule_action(grace, action);
    }

    pub fn lock_on_disconnect(&self, peer_id: &str, grace: Duration) {
        let console_session_id = {
            let _op = self.inner.op_lock.lock().unwrap();
            if self.is_active() || crate::host::any_desktop_active() { return; }
            current_console_session_id(self.inner.service)
        };
        log!("privacy: lock-on-disconnect scheduled in {} s", grace.as_secs());
        self.schedule_action(grace, ScheduledAction::IdleLock { peer_id: peer_id.to_owned(), console_session_id });
    }

    pub(crate) fn disconnect_lease(&self, lease_id: u64, peer: Option<&str>) -> Result<()> {
        let _op = self.inner.op_lock.lock().unwrap();
        if self.active_lease_id() != Some(lease_id) { return Ok(()); }
        match peer {
            Some(id) => self.disable_from_peer_locked(id, true),
            None => self.disable_locked_with(true, || self.disable_physical_topology(), lock_workstation_and_wait),
        }
    }

    pub fn on_host_disconnect(&self) {
        let taken = self.inner.pending_overlay.lock().unwrap().take();
        drop(taken);
        if self.is_active() && let Err(e) = self.disable(true) {
            log!("privacy: host disconnect lock/unmask failed: {e:#}");
        }
    }

    /// Releases local overlay/input blocker on shutdown; locks first on normal exit or handoff
    /// when a privacy lease or pending idle-lock is active.
    pub fn shutdown(&self, os_shutdown: bool, keep_persistent: bool) -> Result<()> {
        self.shutdown_with(os_shutdown, keep_persistent, || self.disable_physical_topology(), lock_workstation_and_wait)
    }

    fn shutdown_with(
        &self, os_shutdown: bool, _keep_persistent: bool,
        remove_physical: impl FnOnce() -> Result<()>,
        lock_fn: impl FnOnce(bool, Option<u32>) -> bool,
    ) -> Result<()> {
        let pending = {
            let mut st = self.inner.scheduler.lock().unwrap();
            st.stopped = true;
            st.deadline.take().map(|(_, action)| action)
        };
        self.inner.scheduler_cv.notify_all();
        let _op = self.inner.op_lock.lock().unwrap();
        let taken = self.inner.pending_overlay.lock().unwrap().take();
        drop(taken);
        if let Some(vd) = &self.inner.vdisplay { vd.cancel_persistent_restore(); }
        let active_meta = self.inner.lease.lock().unwrap().as_ref().map(|a| (a.lease_id, a.console_session_id));
        if !os_shutdown {
            if let Some((lease_id, console_session_id)) = active_meta {
                log!("privacy: shutdown locking workstation before releasing active lease {lease_id}");
                if !lock_fn(self.inner.service, console_session_id) {
                    log!("privacy: shutdown workstation lock not confirmed (lease={lease_id}); keeping protection active");
                    if let Some(a) = self.inner.lease.lock().unwrap().as_mut() && a.lease_id == lease_id {
                        a.lock_failed = true;
                    }
                    bail!("{}", tr("未能确认 Windows 已锁定，隐私屏保持开启", "Could not confirm Windows lock; keeping privacy screen active"));
                }
            } else if let Some(ScheduledAction::IdleLock { console_session_id, .. }) = pending
                && !crate::host::any_desktop_active()
            {
                log!("privacy: shutdown executing pending idle lock");
                if !lock_fn(self.inner.service, console_session_id) {
                    log!("privacy: shutdown pending idle lock not confirmed");
                }
            }
        }
        let Some(active) = self.inner.lease.lock().unwrap().take() else { return Ok(()) };
        drop(active.input_blocker);
        match active.backend {
            PrivacyBackend::Overlay { mut guard } => guard.stop(),
            PrivacyBackend::Physical => {
                // Always exit physical privacy before process exit or service handoff;
                // otherwise the replacement helper starts without the in-memory snapshot.
                if let Err(e) = remove_physical() {
                    log!("privacy: shutdown cleanup for physical privacy failed: {e:#}");
                }
            }
        }
        if !os_shutdown && !crate::host::any_desktop_active() {
            self.restore_dpi_if_idle_locked();
        }
        Ok(())
    }

    pub fn admit_detached(
        &self, peer: &str, _id: &str, _grant: Option<&str>, register: impl FnOnce(Option<(&str, bool)>),
    ) -> Result<()> {
        let _op = self.inner.op_lock.lock().unwrap();
        let st = self.inner.lease.lock().unwrap();
        if let Some(a) = st.as_ref() && (peer.is_empty() || a.owner_peer_id != peer || a.lock_failed) {
            return Err(crate::monitors::DisplayUnavailable.into());
        }
        register(None);
        Ok(())
    }

    pub(crate) fn set_display_dpi(
        &self, m: &crate::proto::MonitorDesc, percent: u16, peer: &str, session_id: usize,
    ) -> Result<()> {
        let _op = self.inner.op_lock.lock().unwrap();
        let vd = self.inner.vdisplay.as_ref().context("Display manager unavailable")?;
        let _topology = vd.lock_for_dpi();
        if let Some(l) = self.inner.lease.lock().unwrap().as_ref() {
            if l.owner_peer_id != peer || l.lock_failed {
                return Err(crate::monitors::DisplayUnavailable.into());
            }
            if matches!(l.backend, PrivacyBackend::Physical) && !m.is_virtual {
                return Err(crate::monitors::DisplayUnavailable.into());
            }
        }
        let _ = crate::desktop::follow();
        let dpi_file = self.inner.key_path.with_file_name("dpi-restore.json");
        let pending_file = self.inner.key_path.with_file_name("pending-icons.json");
        let capture = !m.is_virtual && percent != 0 && crate::monitors::needs_dpi_icon_snapshot(&dpi_file)?;
        let pre_icons = if capture { crate::desktop_icons::take_pending_or_capture(Some(&pending_file)) } else { None };
        let mut restored = None;
        let result = crate::host::with_dpi_session(Some(session_id), || {
            restored = crate::monitors::change_dpi(m, percent, &dpi_file, vd, pre_icons)?;
            Ok(())
        });
        if restored.is_some() {
            crate::desktop_icons::schedule_restore_when_unlocked_persisted(restored, true, Some(pending_file));
        } else if capture && !dpi_file.exists() {
            crate::desktop_icons::resume_pending_from_disk(&pending_file);
        }
        result
    }

    pub(crate) fn restore_dpi_if_idle(&self) {
        let _op = self.inner.op_lock.lock().unwrap();
        self.restore_dpi_if_idle_locked();
    }

    fn restore_dpi_if_idle_locked(&self) {
        if self.is_active() { return; }
        let dpi_file = self.inner.key_path.with_file_name("dpi-restore.json");
        let pending_file = self.inner.key_path.with_file_name("pending-icons.json");
        let _topology = self.inner.vdisplay.as_ref().map(|vd| vd.lock_for_dpi());
        let mut icons = None;
        if let Err(e) = crate::host::with_dpi_session(None, || {
            if dpi_file.try_exists()? {
                let _ = crate::desktop::follow();
                icons = crate::monitors::restore_all_physical_dpi(&dpi_file)?;
            }
            Ok(())
        }) {
            log!("dpi: restore pending: {e:#}");
        }
        crate::desktop_icons::schedule_restore_when_unlocked_persisted(icons, true, Some(pending_file));
    }

    fn cancel_deadline(&self, pred: impl FnOnce(&ScheduledAction) -> bool) {
        let mut st = self.inner.scheduler.lock().unwrap();
        if st.deadline.as_ref().is_some_and(|(_, a)| pred(a)) {
            st.deadline = None;
            self.inner.scheduler_cv.notify_all();
        }
    }

    fn schedule_action(&self, delay: Duration, action: ScheduledAction) {
        let mut st = self.inner.scheduler.lock().unwrap();
        if st.stopped { return; }
        st.deadline = Some((Instant::now() + delay, action.clone()));
        if !st.started {
            let weak: Weak<Inner> = Arc::downgrade(&self.inner);
            match thread::Builder::new().name("privacy-scheduler".into()).spawn(move || Self::scheduler_loop(weak)) {
                Ok(_) => st.started = true,
                Err(e) => {
                    st.deadline = None;
                    drop(st);
                    log!("privacy: scheduler thread spawn failed ({e}); settling immediately");
                    self.execute_scheduled(action);
                    return;
                }
            }
        }
        self.inner.scheduler_cv.notify_all();
    }

    fn scheduler_loop(weak: Weak<Inner>) {
        loop {
            let Some(inner) = weak.upgrade() else { return };
            let due = {
                let mut st = inner.scheduler.lock().unwrap();
                loop {
                    if st.stopped { return; }
                    match st.deadline.clone() {
                        None => st = inner.scheduler_cv.wait(st).unwrap(),
                        Some((at, action)) => {
                            let now = Instant::now();
                            if now >= at {
                                st.deadline = None;
                                break action;
                            }
                            let (next, _) = inner.scheduler_cv.wait_timeout(st, at - now).unwrap();
                            st = next;
                        }
                    }
                }
            };
            PrivacyController { inner }.execute_scheduled(due);
        }
    }

    fn execute_scheduled(&self, action: ScheduledAction) {
        match action {
            ScheduledAction::PrivacyDisconnect { lease_id, owner_peer_id, retries_left } => {
                let retry = {
                    let _op = self.inner.op_lock.lock().unwrap();
                    let still_matches = self.inner.lease.lock().unwrap().as_ref()
                        .is_some_and(|l| l.lease_id == lease_id && l.owner_peer_id == owner_peer_id)
                        && !crate::host::peer_has_primary(&owner_peer_id);
                    if still_matches && let Err(e) = self.disable_locked_with(true, || self.disable_physical_topology(), lock_workstation_and_wait) {
                        log!("privacy: disconnect lock/unmask failed (lease={lease_id}, retries_left={retries_left}): {e:#}");
                        retries_left > 0
                    } else {
                        false
                    }
                };
                if retry {
                    self.schedule_action(
                        Duration::from_secs(5),
                        ScheduledAction::PrivacyDisconnect {
                            lease_id,
                            owner_peer_id,
                            retries_left: retries_left - 1,
                        },
                    );
                }
            }
            ScheduledAction::IdleLock { console_session_id, .. } => {
                let _op = self.inner.op_lock.lock().unwrap();
                if self.is_active() || crate::host::any_desktop_active() { return; }
                if !lock_workstation_and_wait(self.inner.service, console_session_id) {
                    log!("privacy: disconnect lock not confirmed");
                }
            }
        }
    }
}

#[cfg(test)]
mod pending_overlay_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn temp_key(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rc-privacy-pending-{tag}-{}",
            iroh::SecretKey::generate().public()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir.join("device.key")
    }

    fn fake_overlay() -> (OverlayHandle, Arc<AtomicBool>, Arc<AtomicBool>, Arc<AtomicBool>) {
        let healthy = Arc::new(AtomicBool::new(true));
        let stopped = Arc::new(AtomicBool::new(false));
        let cursor_hidden = Arc::new(AtomicBool::new(false));
        (
            OverlayHandle::Fake {
                healthy: healthy.clone(),
                stopped: stopped.clone(),
                cursor_hidden: cursor_hidden.clone(),
            },
            healthy,
            stopped,
            cursor_hidden,
        )
    }

    fn locked_overlay_deps(start_should_not_run: bool) -> EnableDeps<'static> {
        EnableDeps {
            driver_state: Box::new(|| DriverState::NotInstalled),
            physical_healthy: Box::new(|| true),
            attach_physical: Box::new(|_, _, _| unreachable!("attach_physical must not run")),
            remove_physical: Box::new(|| Ok(())),
            start_overlay: Box::new(move |_| {
                if start_should_not_run {
                    panic!("start_overlay must not run while locked");
                }
                Ok(fake_overlay().0)
            }),
            start_staged_overlay: Box::new(|_| panic!("start_staged_overlay must not run when can_stage is false")),
            can_stage_overlay: Box::new(|| false),
            desktop_shown: Box::new(|| false),
            start_blocker: Box::new(|| panic!("start_blocker must not run while locked")),
            probe_console: Box::new(|| Some(1)),
            lock_fn: Box::new(|_, _| true),
        }
    }

    fn locked_stage_deps(staged: OverlayHandle, console_sid: Option<u32>) -> EnableDeps<'static> {
        EnableDeps {
            driver_state: Box::new(|| DriverState::NotInstalled),
            physical_healthy: Box::new(|| true),
            attach_physical: Box::new(|_, _, _| unreachable!("attach_physical must not run")),
            remove_physical: Box::new(|| Ok(())),
            start_overlay: Box::new(|_| panic!("start_overlay must not run while locked")),
            start_staged_overlay: Box::new(move |_| Ok(staged)),
            can_stage_overlay: Box::new(|| true),
            desktop_shown: Box::new(|| false),
            start_blocker: Box::new(|| panic!("start_blocker must not run while locked")),
            probe_console: Box::new(move || console_sid),
            lock_fn: Box::new(|_, _| true),
        }
    }

    #[test]
    fn overlay_defers_on_lock_screen_and_activates_on_unlock() {
        let key = temp_key("defer-activate");
        let ctrl = PrivacyController::new(key.clone(), false, None);

        // (a) Overlay enable while !desktop_shown() returns pending: true with no active lease.
        let out = ctrl
            .enable_inner_with(
                None, "owner-a", "A", None, false, PrivacyRequest::Automatic,
                || panic!("must not close detached while pending"),
                locked_overlay_deps(true),
            )
            .unwrap();
        assert!(out.pending);
        assert_eq!(out.lease_id, 0);
        assert!(out.display_id.is_none());
        assert!(!out.notice.is_empty());
        assert!(ctrl.has_pending_overlay());
        assert!(!ctrl.is_active());
        assert!(!ctrl.is_overlay_active());

        // Different peer conflicts with existing pending_overlay.
        assert!(
            ctrl.enable_inner_with(
                None, "owner-b", "B", None, false, PrivacyRequest::Manual,
                || {}, locked_overlay_deps(true),
            )
            .is_err()
        );

        // Still locked on race: keeps pending and returns None.
        assert!(
            ctrl.activate_pending_overlay_with(
                || false,
                |_| panic!("must not start overlay while still locked"),
                || Some(InputBlocker::noop()),
                || Some(1),
            )
            .is_none()
        );
        assert!(ctrl.has_pending_overlay());

        // (b) Once desktop_shown() becomes true, activate starts overlay and commits lease.
        let (handle, _, stopped, _) = fake_overlay();
        let active = ctrl
            .activate_pending_overlay_with(
                || true,
                move |_| Ok(handle),
                || Some(InputBlocker::noop()),
                || Some(1),
            )
            .expect("expected activation result")
            .unwrap();
        assert!(!active.pending);
        assert_ne!(active.lease_id, 0);
        assert!(active.notice.is_empty());
        assert!(ctrl.is_overlay_active());
        assert!(!ctrl.has_pending_overlay());

        ctrl.shutdown_with(true, false, || Ok(()), |_, _| true).unwrap();
        assert!(stopped.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(key.parent().unwrap());
    }

    #[test]
    fn disable_and_disconnect_clear_pending_overlay_before_unlock() {
        let key = temp_key("clear-pending");
        let ctrl = PrivacyController::new(key.clone(), false, None);

        let out = ctrl
            .enable_inner_with(
                None, "owner-a", "A", None, false, PrivacyRequest::Manual,
                || {}, locked_overlay_deps(true),
            )
            .unwrap();
        assert!(out.pending);
        assert!(ctrl.has_pending_overlay());

        // Non-owner disable is rejected and does not clear owner's pending overlay.
        assert!(ctrl.disable_from_peer("owner-b", false).is_err());
        assert!(ctrl.has_pending_overlay());

        // Owner disable clears pending overlay so unlock afterward does NOT activate.
        ctrl.disable_from_peer("owner-a", false).unwrap();
        assert!(!ctrl.has_pending_overlay());
        assert!(
            ctrl.activate_pending_overlay_with(
                || true,
                |_| panic!("must not activate after disable"),
                || Some(InputBlocker::noop()),
                || Some(1),
            )
            .is_none()
        );

        // Disconnect clears pending overlay too.
        let out2 = ctrl
            .enable_inner_with(
                None, "owner-a", "A", None, false, PrivacyRequest::Automatic,
                || {}, locked_overlay_deps(true),
            )
            .unwrap();
        assert!(out2.pending);
        assert!(ctrl.has_pending_overlay());
        ctrl.on_peer_disconnected("owner-a", Duration::from_secs(10));
        assert!(!ctrl.has_pending_overlay());
        assert!(
            ctrl.activate_pending_overlay_with(
                || true,
                |_| panic!("must not activate after disconnect"),
                || Some(InputBlocker::noop()),
                || Some(1),
            )
            .is_none()
        );

        let _ = std::fs::remove_dir_all(key.parent().unwrap());
    }

    #[test]
    fn physical_privacy_on_lock_screen_stays_unaffected() {
        let key = temp_key("phys-locked");
        let ctrl = PrivacyController::new(key.clone(), false, None);

        let out = ctrl
            .enable_inner_with(
                None, "owner-a", "A", None, true, PrivacyRequest::Automatic, || {},
                EnableDeps {
                    driver_state: Box::new(|| DriverState::Installed),
                    physical_healthy: Box::new(|| true),
                    attach_physical: Box::new(|_, _, _| Ok(Some("priv-slot-0".into()))),
                    remove_physical: Box::new(|| Ok(())),
                    start_overlay: Box::new(|_| panic!("must not use overlay for physical mode")),
                    start_staged_overlay: Box::new(|_| panic!("must not stage overlay for physical mode")),
                    can_stage_overlay: Box::new(|| true),
                    desktop_shown: Box::new(|| false),
                    start_blocker: Box::new(|| Some(InputBlocker::noop())),
                    probe_console: Box::new(|| Some(1)),
                    lock_fn: Box::new(|_, _| true),
                },
            )
            .unwrap();
        assert!(!out.pending);
        assert_eq!(out.display_id.as_deref(), Some("priv-slot-0"));
        assert!(ctrl.is_physical_active());
        assert!(!ctrl.has_pending_overlay());

        ctrl.shutdown_with(true, false, || Ok(()), |_, _| true).unwrap();
        let _ = std::fs::remove_dir_all(key.parent().unwrap());
    }

    #[test]
    fn locked_prestage_reuses_handle_and_hides_cursor_on_unlock() {
        let key = temp_key("prestage-reuse");
        let ctrl = PrivacyController::new(key.clone(), false, None);
        let (handle, _, stopped, cursor_hidden) = fake_overlay();

        // Pre-stages once while locked without hiding cursor or starting InputBlocker.
        let out = ctrl
            .enable_inner_with(
                None, "owner-a", "A", None, false, PrivacyRequest::Automatic,
                || panic!("must not close detached while pending"),
                locked_stage_deps(handle, Some(1)),
            )
            .unwrap();
        assert!(out.pending);
        assert!(!cursor_hidden.load(Ordering::SeqCst));
        assert!(!stopped.load(Ordering::SeqCst));

        // Second enable from same owner reuses the live staged handle instead of spawning again.
        let out2 = ctrl
            .enable_inner_with(
                None, "owner-a", "A", None, false, PrivacyRequest::Automatic,
                || panic!("must not close detached while pending"),
                EnableDeps {
                    driver_state: Box::new(|| DriverState::NotInstalled),
                    physical_healthy: Box::new(|| true),
                    attach_physical: Box::new(|_, _, _| unreachable!()),
                    remove_physical: Box::new(|| Ok(())),
                    start_overlay: Box::new(|_| panic!("must not cold-start while locked")),
                    start_staged_overlay: Box::new(|_| panic!("must reuse existing live staged handle")),
                    can_stage_overlay: Box::new(|| true),
                    desktop_shown: Box::new(|| false),
                    start_blocker: Box::new(|| panic!("must not start blocker while locked")),
                    probe_console: Box::new(|| Some(1)),
                    lock_fn: Box::new(|_, _| true),
                },
            )
            .unwrap();
        assert!(out2.pending);
        assert!(!cursor_hidden.load(Ordering::SeqCst));

        // Unlock reuses staged handle without cold-starting, hides cursor, commits lease.
        let active = ctrl
            .activate_pending_overlay_with(
                || true,
                |_| panic!("must reuse staged handle instead of cold-starting"),
                || Some(InputBlocker::noop()),
                || Some(1),
            )
            .expect("expected activation result")
            .unwrap();
        assert!(!active.pending);
        assert!(cursor_hidden.load(Ordering::SeqCst));
        assert!(ctrl.is_overlay_active());
        assert!(!ctrl.has_pending_overlay());

        ctrl.shutdown_with(true, false, || Ok(()), |_, _| true).unwrap();
        assert!(stopped.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(key.parent().unwrap());
    }

    #[test]
    fn prestage_error_defers_without_blocking_lock_screen() {
        let key = temp_key("prestage-err");
        let ctrl = PrivacyController::new(key.clone(), false, None);

        let out = ctrl
            .enable_inner_with(
                None, "owner-a", "A", None, false, PrivacyRequest::Automatic,
                || {},
                EnableDeps {
                    driver_state: Box::new(|| DriverState::NotInstalled),
                    physical_healthy: Box::new(|| true),
                    attach_physical: Box::new(|_, _, _| unreachable!()),
                    remove_physical: Box::new(|| Ok(())),
                    start_overlay: Box::new(|_| panic!("must not cold-start while locked")),
                    start_staged_overlay: Box::new(|_| bail!("stage boom")),
                    can_stage_overlay: Box::new(|| true),
                    desktop_shown: Box::new(|| false),
                    start_blocker: Box::new(|| panic!("must not start blocker while locked")),
                    probe_console: Box::new(|| Some(1)),
                    lock_fn: Box::new(|_, _| true),
                },
            )
            .unwrap();
        assert!(out.pending);
        assert!(ctrl.has_pending_overlay());

        let (cold, _, stopped, _) = fake_overlay();
        let active = ctrl
            .activate_pending_overlay_with(
                || true,
                move |_| Ok(cold),
                || Some(InputBlocker::noop()),
                || Some(1),
            )
            .expect("expected activation result")
            .unwrap();
        assert!(!active.pending);
        assert!(ctrl.is_overlay_active());
        ctrl.shutdown_with(true, false, || Ok(()), |_, _| true).unwrap();
        assert!(stopped.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(key.parent().unwrap());
    }

    #[test]
    fn dead_or_session_changed_staged_handle_falls_back_to_cold_start() {
        let key = temp_key("prestage-stale");
        let ctrl = PrivacyController::new(key.clone(), false, None);

        // Case 1: staged handle dies before unlock.
        let (dead_h, dead_healthy, dead_stopped, dead_cursor) = fake_overlay();
        ctrl.enable_inner_with(
            None, "owner-a", "A", None, false, PrivacyRequest::Automatic,
            || {}, locked_stage_deps(dead_h, Some(1)),
        )
        .unwrap();
        dead_healthy.store(false, Ordering::SeqCst);

        let (cold1, _, cold1_stopped, _) = fake_overlay();
        let active = ctrl
            .activate_pending_overlay_with(
                || true,
                move |_| Ok(cold1),
                || Some(InputBlocker::noop()),
                || Some(1),
            )
            .expect("expected activation result")
            .unwrap();
        assert!(!active.pending);
        assert!(dead_stopped.load(Ordering::SeqCst));
        assert!(!dead_cursor.load(Ordering::SeqCst));
        ctrl.shutdown_with(true, false, || Ok(()), |_, _| true).unwrap();
        assert!(cold1_stopped.load(Ordering::SeqCst));

        // Case 2: console session id changes before unlock.
        let (mismatch_h, _, mismatch_stopped, mismatch_cursor) = fake_overlay();
        ctrl.enable_inner_with(
            None, "owner-a", "A", None, false, PrivacyRequest::Automatic,
            || {}, locked_stage_deps(mismatch_h, Some(1)),
        )
        .unwrap();

        let (cold2, _, cold2_stopped, _) = fake_overlay();
        let active2 = ctrl
            .activate_pending_overlay_with(
                || true,
                move |_| Ok(cold2),
                || Some(InputBlocker::noop()),
                || Some(2),
            )
            .expect("expected activation result")
            .unwrap();
        assert!(!active2.pending);
        assert!(mismatch_stopped.load(Ordering::SeqCst));
        assert!(!mismatch_cursor.load(Ordering::SeqCst));
        ctrl.shutdown_with(true, false, || Ok(()), |_, _| true).unwrap();
        assert!(cold2_stopped.load(Ordering::SeqCst));

        let _ = std::fs::remove_dir_all(key.parent().unwrap());
    }

    #[test]
    fn clear_pending_for_session_only_stops_matching_peer_and_session() {
        let key = temp_key("clear-session");
        let ctrl = PrivacyController::new(key.clone(), false, None);
        let (handle, _, stopped, _) = fake_overlay();
        *ctrl.inner.pending_overlay.lock().unwrap() = Some(PendingOverlay {
            owner_peer_id: "owner-a".into(),
            bound_session_id: 20,
            fallback_notice: String::new(),
            staged: Some(handle),
            console_session_id: Some(1),
        });

        ctrl.clear_pending_for_session("owner-a", 10);
        assert!(ctrl.has_pending_overlay());
        assert!(!stopped.load(Ordering::SeqCst));

        ctrl.clear_pending_for_session("owner-b", 20);
        assert!(ctrl.has_pending_overlay());
        assert!(!stopped.load(Ordering::SeqCst));

        ctrl.clear_pending_for_session("owner-a", 20);
        assert!(!ctrl.has_pending_overlay());
        assert!(stopped.load(Ordering::SeqCst));

        let _ = std::fs::remove_dir_all(key.parent().unwrap());
    }

    #[test]
    fn staged_handle_stops_on_disable_disconnect_shutdown_and_blocker_failure() {
        let key = temp_key("staged-teardown");
        let ctrl = PrivacyController::new(key.clone(), false, None);

        // disable_from_peer stops staged handle.
        let (h1, _, s1, _) = fake_overlay();
        ctrl.enable_inner_with(
            None, "owner-a", "A", None, false, PrivacyRequest::Manual,
            || {}, locked_stage_deps(h1, Some(1)),
        )
        .unwrap();
        ctrl.disable_from_peer("owner-a", false).unwrap();
        assert!(s1.load(Ordering::SeqCst));

        // on_peer_disconnected stops staged handle.
        let (h2, _, s2, _) = fake_overlay();
        ctrl.enable_inner_with(
            None, "owner-a", "A", None, false, PrivacyRequest::Automatic,
            || {}, locked_stage_deps(h2, Some(1)),
        )
        .unwrap();
        ctrl.on_peer_disconnected("owner-a", Duration::from_secs(10));
        assert!(s2.load(Ordering::SeqCst));

        // shutdown_with stops staged handle.
        let (h3, _, s3, _) = fake_overlay();
        ctrl.enable_inner_with(
            None, "owner-a", "A", None, false, PrivacyRequest::Automatic,
            || {}, locked_stage_deps(h3, Some(1)),
        )
        .unwrap();
        ctrl.shutdown_with(true, false, || Ok(()), |_, _| true).unwrap();
        assert!(s3.load(Ordering::SeqCst));

        // InputBlocker failure on unlock stops staged handle and commits no lease.
        let (h4, _, s4, _) = fake_overlay();
        ctrl.enable_inner_with(
            None, "owner-a", "A", None, false, PrivacyRequest::Automatic,
            || {}, locked_stage_deps(h4, Some(1)),
        )
        .unwrap();
        let err = ctrl
            .activate_pending_overlay_with(
                || true,
                |_| panic!("must reuse staged handle"),
                || None,
                || Some(1),
            )
            .expect("expected activation result")
            .unwrap_err();
        assert!(format!("{err:#}").contains("输入锁定") || format!("{err:#}").contains("input blocker"));
        assert!(s4.load(Ordering::SeqCst));
        assert!(!ctrl.is_active());
        assert!(!ctrl.has_pending_overlay());

        let _ = std::fs::remove_dir_all(key.parent().unwrap());
    }
}
