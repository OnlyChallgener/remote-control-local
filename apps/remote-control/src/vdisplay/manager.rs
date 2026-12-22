use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use windows::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, QDC_ALL_PATHS, QDC_ONLY_ACTIVE_PATHS,
            QDC_VIRTUAL_MODE_AWARE, SDC_ALLOW_CHANGES, SDC_APPLY,
            SDC_USE_SUPPLIED_DISPLAY_CONFIG,
        },
        Foundation::{ERROR_SUCCESS, LUID},
        Graphics::Gdi::{DISPLAYCONFIG_PATH_ACTIVE, DISPLAYCONFIG_PATH_MODE_IDX_INVALID},
    },
    core::GUID,
};

use super::{
    config::{
        DesiredSpec, DisplayKind, DisplaySource, DriverState, MAX_VIRTUAL_DISPLAYS, ObservedMode,
        PersistentConfig, RestoreOutcome, SavedPersistentDisplay, TEMP_GRACE_DURATION,
        VdisplayCapabilities, VirtualDisplayInfo, VirtualSpec, derive_persistent_guid,
        derive_privacy_guid, derive_remote_guid, guid_to_string, validate_spec,
    },
    driver::{RealHw, VdisplayHw},
    topology::{
        ActivePath, TargetKey, find_ready_target_path_with, has_physical_active_output_keys,
        is_headless_placeholder_path, is_physical_output_path_keys, list_active_paths,
        managed_sources_distinct, matches_exact_targets, physical_output_ready, refresh_matches,
        same_logical_key, same_logical_target,
    },
};
use crate::{
    ccd::{self, same_luid, snap_dpi},
    log, vdisplay_driver,
};

#[derive(Clone)]
pub(super) struct PhysicalSnapshot {
    pub(super) paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    pub(super) modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}

#[derive(Clone, Default)]
pub(super) struct DesiredTopology {
    pub(super) physical_privacy: bool,
    pub(super) virtuals: Vec<VirtualSpec>,
    pub(super) physical_snapshot: Option<PhysicalSnapshot>,
}

impl DesiredTopology {
    pub(super) fn is_protected(&self, id: &str) -> bool {
        self.physical_privacy
            && self.virtuals.len() == 1
            && self.virtuals[0].id.eq_ignore_ascii_case(id)
    }

    pub(super) fn normal_count(&self) -> usize {
        self.virtuals.iter().filter(|v| v.slot != 0).count()
    }
}

#[derive(Clone, Debug)]
pub(super) struct LiveDisplay {
    pub(super) device_name: String,
    pub(super) adapter_luid: LUID,
    pub(super) target_id: u32,
    pub(super) observed: ObservedMode,
}

pub(super) struct State {
    pub(super) desired: DesiredTopology,
    pub(super) live: HashMap<String, LiveDisplay>,
    pub(super) pending_target: Option<TargetKey>,
    pub(super) config: PersistentConfig,
    pub(super) driver_override: Option<DriverState>,
    pub(super) driver_probe_cache: Option<(Instant, DriverState)>,
    pub(super) drift_recheck_until: Option<Instant>,
    pub(super) persistent_replug_attempted: HashSet<String>,
}

impl State {
    fn has_active_lease(&self) -> bool {
        !self.desired.virtuals.is_empty()
            || !self.live.is_empty()
            || self.pending_target.is_some()
    }

    fn build_info(&self, spec: &VirtualSpec) -> VirtualDisplayInfo {
        let live = self.live.get(&spec.id);
        let (device_name, adapter_luid, target_id, obs) = match live {
            Some(l) => (l.device_name.clone(), l.adapter_luid, l.target_id, l.observed),
            None => (
                String::new(),
                LUID::default(),
                0,
                ObservedMode {
                    width: spec.mode.width,
                    height: spec.mode.height,
                    hz: spec.mode.hz,
                    dpi_percent: spec.mode.dpi_percent,
                },
            ),
        };
        VirtualDisplayInfo {
            slot: spec.slot,
            id: spec.id.clone(),
            guid: spec.guid,
            device_name,
            adapter_luid,
            target_id,
            width: obs.width,
            height: obs.height,
            hz: obs.hz,
            dpi_percent: obs.dpi_percent,
            kind: spec.kind,
            source: spec.source.clone(),
            peer_slot: spec.peer_slot,
            expires_at: spec.expires_at,
            protected: self.desired.is_protected(&spec.id),
        }
    }

    pub(super) fn list_infos(&self) -> Vec<VirtualDisplayInfo> {
        let mut list: Vec<_> = self.desired.virtuals.iter().map(|s| self.build_info(s)).collect();
        list.sort_by_key(|d| d.slot);
        list
    }
}

pub(super) struct ManagerInner {
    pub(super) host_id: String,
    pub(super) config_path: PathBuf,
    pub(super) hw: Arc<dyn VdisplayHw>,
    pub(super) op_lock: Mutex<()>,
    pub(super) state: Mutex<State>,
    pub(super) on_change: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    pub(super) restore_cancelled: AtomicBool,
    pub(super) stop: AtomicBool,
    pub(super) wake: Condvar,
    pub(super) keepalive: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct VirtualDisplayManager {
    pub(super) inner: Arc<ManagerInner>,
}

struct PendingGuard<'a> {
    inner: &'a ManagerInner,
}
impl<'a> PendingGuard<'a> {
    fn set_target(&self, key: TargetKey) {
        self.inner.state.lock().unwrap().pending_target = Some(key);
        self.inner.wake.notify_all();
    }
}
impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.inner.state.lock().unwrap().pending_target = None;
    }
}

fn reset_path_modes(paths: &mut [DISPLAYCONFIG_PATH_INFO]) {
    for p in paths {
        p.flags = DISPLAYCONFIG_PATH_ACTIVE;
        p.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
    }
}

fn source_unused_in(p: &DISPLAYCONFIG_PATH_INFO, used: &[DISPLAYCONFIG_PATH_INFO]) -> bool {
    !used.iter().any(|u| {
        same_luid(u.sourceInfo.adapterId, p.sourceInfo.adapterId)
            && u.sourceInfo.id == p.sourceInfo.id
    })
}

fn snapshot_physicals_restored(
    snap: &PhysicalSnapshot,
    active: &[DISPLAYCONFIG_PATH_INFO],
    all: &[DISPLAYCONFIG_PATH_INFO],
) -> bool {
    if snap.paths.is_empty() {
        return has_physical_active_output_keys(active, &[]);
    }
    let mut restored_any = false;
    for sp in &snap.paths {
        let sk = TargetKey::from_raw(sp);
        if active.iter().any(|p| same_logical_target(p, sk)) {
            restored_any = true;
            continue;
        }
        if all
            .iter()
            .any(|p| same_logical_target(p, sk) && p.targetInfo.targetAvailable.as_bool())
        {
            return false;
        }
    }
    restored_any || has_physical_active_output_keys(active, &[])
}

fn remap_mode_idx(
    src_modes: &[DISPLAYCONFIG_MODE_INFO],
    dst_modes: &mut Vec<DISPLAYCONFIG_MODE_INFO>,
    remap: &mut HashMap<u32, u32>,
    idx: u32,
) -> u32 {
    if idx == DISPLAYCONFIG_PATH_MODE_IDX_INVALID || (idx as usize) >= src_modes.len() {
        return DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
    }
    *remap.entry(idx).or_insert_with(|| {
        let next = dst_modes.len() as u32;
        dst_modes.push(src_modes[idx as usize]);
        next
    })
}

pub(super) fn apply_ccd_plan(
    hw: &dyn VdisplayHw,
    plan: &mut [DISPLAYCONFIG_PATH_INFO],
    modes: &mut [DISPLAYCONFIG_MODE_INFO],
    mut uses_modes: bool,
) -> i32 {
    let flags = SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES;
    if uses_modes && !modes.is_empty() {
        ccd::normalize_topology_positions(plan, modes);
    } else if uses_modes {
        reset_path_modes(plan);
        uses_modes = false;
    }
    let mode_arg = uses_modes.then_some(&*modes);
    let rc = hw.set_display_config(Some(plan), mode_arg, flags);
    if rc != ERROR_SUCCESS.0 as i32 {
        let rc_reset = if uses_modes && matches!(rc, 87 | 1610 | 50) {
            reset_path_modes(plan);
            let r = hw.set_display_config(Some(plan), None, flags);
            if r == ERROR_SUCCESS.0 as i32 {
                return r;
            }
            Some(r)
        } else {
            None
        };
        let summary: Vec<String> = plan
            .iter()
            .map(|p| {
                format!(
                    "{}:{}->{}:0x{:x}(a={})",
                    p.sourceInfo.adapterId.LowPart,
                    p.sourceInfo.id,
                    p.targetInfo.adapterId.LowPart,
                    p.targetInfo.id,
                    p.targetInfo.targetAvailable.as_bool() as u8
                )
            })
            .collect();
        log!(
            "vdisplay: apply_ccd_plan rc={rc} reset_rc={rc_reset:?} paths={} uses_modes={uses_modes} modes={} plan=[{}]",
            plan.len(),
            modes.len(),
            summary.join(",")
        );
    }
    rc
}

impl VirtualDisplayManager {
    pub fn new(
        host_id: String,
        config_path: PathBuf,
        on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self> {
        let config = PersistentConfig::load(&config_path);
        let mgr = Self::with_hw(host_id, config_path, config, on_change, Arc::new(RealHw));
        mgr.start_keepalive()?;
        Ok(mgr)
    }

    pub(super) fn with_hw(
        host_id: String,
        config_path: PathBuf,
        config: PersistentConfig,
        on_change: Option<Arc<dyn Fn() + Send + Sync>>,
        hw: Arc<dyn VdisplayHw>,
    ) -> Self {
        Self {
            inner: Arc::new(ManagerInner {
                host_id,
                config_path,
                hw,
                op_lock: Mutex::new(()),
                state: Mutex::new(State {
                    desired: DesiredTopology::default(),
                    live: HashMap::new(),
                    pending_target: None,
                    config,
                    driver_override: None,
                    driver_probe_cache: None,
                    drift_recheck_until: None,
                    persistent_replug_attempted: HashSet::new(),
                }),
                on_change: Mutex::new(on_change),
                restore_cancelled: AtomicBool::new(false),
                stop: AtomicBool::new(false),
                wake: Condvar::new(),
                keepalive: Mutex::new(None),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn empty_for_test() -> Self {
        Self::with_hw(
            "test-host".into(),
            PathBuf::new(),
            PersistentConfig::default(),
            None,
            Arc::new(RealHw),
        )
    }

    pub(super) fn start_keepalive(&self) -> Result<()> {
        let inner = self.inner.clone();
        let handle = thread::Builder::new()
            .name("vdisplay-keepalive".into())
            .spawn(move || {
                let mgr = VirtualDisplayManager { inner: inner.clone() };
                let mut last_maint = Instant::now();
                let mut last_drift_check = Instant::now();
                let mut st = inner.state.lock().unwrap();
                while !inner.stop.load(Ordering::Relaxed) {
                    if !st.has_active_lease() {
                        st = inner.wake.wait(st).unwrap();
                        continue;
                    }
                    let fast_recheck = match st.drift_recheck_until {
                        Some(until) if Instant::now() < until => true,
                        Some(_) => {
                            st.drift_recheck_until = None;
                            false
                        }
                        None => false,
                    };
                    drop(st);
                    if let Err(e) = inner.hw.sudo_ping() {
                        log!("vdisplay: keepalive ping failed: {e:#}");
                    }
                    if !inner.stop.load(Ordering::Relaxed)
                        && last_maint.elapsed() >= Duration::from_secs(5)
                    {
                        last_maint = Instant::now();
                        mgr.try_cleanup_expired();
                        mgr.try_reconcile_missing_persistent();
                    }
                    if !inner.stop.load(Ordering::Relaxed)
                        && (fast_recheck || last_drift_check.elapsed() >= Duration::from_secs(2))
                    {
                        last_drift_check = Instant::now();
                        mgr.try_calibrate_drifted_virtuals();
                    }
                    st = inner.state.lock().unwrap();
                    if !inner.stop.load(Ordering::Relaxed) {
                        let wait_dur = if st.drift_recheck_until.is_some_and(|t| Instant::now() < t)
                        {
                            Duration::from_millis(500)
                        } else {
                            Duration::from_secs(1)
                        };
                        st = inner.wake.wait_timeout(st, wait_dur).unwrap().0;
                    }
                }
            })
            .context("无法启动虚拟屏保活心跳线程")?;
        *self.inner.keepalive.lock().unwrap() = Some(handle);
        Ok(())
    }

    pub fn capabilities(&self) -> VdisplayCapabilities {
        VdisplayCapabilities {
            supported: self.driver_state(false) == DriverState::Installed,
            max_displays: MAX_VIRTUAL_DISPLAYS as u8,
        }
    }

    pub fn set_on_change(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self.inner.on_change.lock().unwrap() = Some(cb);
    }

    fn notify(&self) {
        if let Some(cb) = self.inner.on_change.lock().unwrap().clone() {
            cb();
        }
    }

    pub fn driver_state(&self, fresh: bool) -> DriverState {
        {
            let st = self.inner.state.lock().unwrap();
            if let Some(ov) = st.driver_override.clone() {
                return ov;
            }
            if !fresh
                && let Some((at, ref cached)) = st.driver_probe_cache
                && at.elapsed() < Duration::from_secs(2)
            {
                return cached.clone();
            }
        }
        let probed = self.inner.hw.driver_probe();
        self.inner.state.lock().unwrap().driver_probe_cache = Some((Instant::now(), probed.clone()));
        probed
    }

    pub fn list(&self) -> Vec<VirtualDisplayInfo> {
        self.inner.state.lock().unwrap().list_infos()
    }

    pub fn is_protected(&self, id: &str) -> bool {
        self.inner.state.lock().unwrap().desired.is_protected(id)
    }

    pub fn protected_display_id(&self) -> Option<String> {
        let st = self.inner.state.lock().unwrap();
        (st.desired.physical_privacy && st.desired.virtuals.len() == 1)
            .then(|| st.desired.virtuals[0].id.clone())
    }

    pub fn has_active_physical_output(&self) -> bool {
        let keys: Vec<TargetKey> = {
            let st = self.inner.state.lock().unwrap();
            st.desired
                .virtuals
                .iter()
                .filter_map(|v| st.live.get(&v.id))
                .map(|l| TargetKey::from_parts(l.adapter_luid, l.target_id))
                .collect()
        };
        match self.inner.hw.query_config(QDC_ONLY_ACTIVE_PATHS) {
            Ok((paths, _)) => has_physical_active_output_keys(&paths, &keys),
            Err(_) => true,
        }
    }

    pub(crate) fn privacy_target_display_id(&self) -> Option<String> {
        let st = self.inner.state.lock().unwrap();
        if !st.desired.physical_privacy {
            return None;
        }
        st.desired
            .virtuals
            .iter()
            .find(|v| v.slot == 0)
            .or_else(|| st.desired.virtuals.first())
            .map(|v| v.id.clone())
    }

    pub fn is_physical_privacy_active(&self) -> bool {
        self.inner.state.lock().unwrap().desired.physical_privacy
    }

    pub fn is_physical_privacy_healthy(&self) -> bool {
        let (priv_on, keys) = {
            let st = self.inner.state.lock().unwrap();
            let keys: Vec<TargetKey> = st
                .desired
                .virtuals
                .iter()
                .filter_map(|v| st.live.get(&v.id))
                .map(|l| TargetKey::from_parts(l.adapter_luid, l.target_id))
                .collect();
            (st.desired.physical_privacy, keys)
        };
        if !priv_on || keys.is_empty() {
            log!("vdisplay: is_physical_privacy_healthy=false: priv_on={priv_on} keys={}", keys.len());
            return false;
        }
        let paths = match self.inner.hw.query_config(QDC_ONLY_ACTIVE_PATHS) {
            Ok((paths, _)) => paths,
            Err(e) => {
                log!("vdisplay: is_physical_privacy_healthy=false: query_config failed: {e:#}");
                return false;
            }
        };
        let virtual_active = keys.iter().any(|&k| paths.iter().any(|p| same_logical_target(p, k)));
        let physical_active = has_physical_active_output_keys(&paths, &keys);
        if paths.is_empty() || !virtual_active || physical_active {
            log!(
                "vdisplay: is_physical_privacy_healthy=false: active={} virtual_active={virtual_active} physical_active={physical_active}",
                paths.len(),
            );
            return false;
        }
        true
    }

    pub(crate) fn list_live_with_paths(&self, active_paths: &[ActivePath]) -> Vec<VirtualDisplayInfo> {
        let mut st = self.inner.state.lock().unwrap();
        let specs = st.desired.virtuals.clone();
        let mut live_out = Vec::with_capacity(specs.len());
        for spec in &specs {
            let Some(entry) = st.live.get_mut(&spec.id) else { continue };
            let key = TargetKey::from_parts(entry.adapter_luid, entry.target_id);
            if let Some(p) = active_paths
                .iter()
                .find(|p| same_logical_key(TargetKey::from_path(p), key))
            {
                if !p.device_name.is_empty()
                    && !entry.device_name.eq_ignore_ascii_case(&p.device_name)
                {
                    entry.device_name = p.device_name.clone();
                }
                live_out.push(st.build_info(spec));
            }
        }
        live_out.sort_by_key(|d| d.slot);
        live_out
    }

    pub(crate) fn with_stable_topology<T>(&self, f: impl FnOnce() -> T) -> T {
        let _op = self.inner.op_lock.lock().unwrap();
        f()
    }

    pub(crate) fn is_attaching(&self) -> bool {
        self.inner.state.lock().unwrap().pending_target.is_some()
    }

    pub(crate) fn attaching_device_names(&self) -> Vec<String> {
        let Some(target) = self.inner.state.lock().unwrap().pending_target else {
            return Vec::new();
        };
        list_active_paths()
            .into_iter()
            .filter(|p| same_logical_key(TargetKey::from_path(p), target) && !p.device_name.is_empty())
            .map(|p| p.device_name)
            .collect()
    }

    pub(crate) fn lock_for_dpi(&self) -> std::sync::MutexGuard<'_, ()> {
        self.inner.op_lock.lock().unwrap()
    }

    pub(crate) fn set_virtual_dpi(&self, id: &str, path: &ActivePath, percent: u16) -> Result<()> {
        // Never hold state lock across CCD/DPI I/O.
        let (slot, kind) = {
            let st = self.inner.state.lock().unwrap();
            let spec = st
                .desired
                .virtuals
                .iter()
                .find(|v| v.id == id)
                .context("Virtual display is no longer active")?;
            let live = st
                .live
                .get(id)
                .filter(|l| {
                    same_logical_key(
                        TargetKey::from_parts(l.adapter_luid, l.target_id),
                        TargetKey::from_path(path),
                    )
                })
                .context("Virtual display is no longer active")?;
            let _ = live;
            (spec.slot, spec.kind)
        };
        let current = path.dpi().context("Windows scaling unavailable")?.0;
        if percent != 0 {
            path.apply_dpi(percent, current, None)?;
        }
        let applied = if percent == 0 { current } else { percent };
        let mut st = self.inner.state.lock().unwrap();
        if let Some(spec) = st.desired.virtuals.iter_mut().find(|v| v.id == id) {
            spec.mode.dpi_percent = applied;
        }
        if let Some(live) = st.live.get_mut(id) {
            live.observed.dpi_percent = applied;
        }
        if kind == DisplayKind::Persistent {
            let mut desired = st
                .config
                .displays
                .iter()
                .find(|d| d.slot == slot)
                .context("Persistent display entry missing")?
                .desired_spec();
            desired.dpi_percent = applied;
            st.config.upsert_persistent(slot, desired, &self.inner.config_path)?;
        }
        Ok(())
    }

    pub fn last_local_spec(&self) -> (u16, u16, u16) {
        let st = self.inner.state.lock().unwrap();
        (st.config.last_width, st.config.last_height, st.config.last_hz)
    }

    /// Single convergence engine: drives SudoVDA + CCD + mode/DPI to match `next`.
    /// Must be called while holding `self.inner.op_lock` and WITHOUT holding `self.inner.state`.
    pub(super) fn apply_locked(&self, mut next: DesiredTopology) -> Result<()> {
        next.virtuals.sort_by_key(|v| v.slot);
        let hw = &*self.inner.hw;

        let (prev_desired, mut working_live) = {
            let st = self.inner.state.lock().unwrap();
            (st.desired.clone(), st.live.clone())
        };

        let guard = PendingGuard { inner: &self.inner };
        let mut added_in_call: Vec<GUID> = Vec::new();

        // Step 1 (Reversible): add any new virtual displays via SudoVDA and wait for QDC_ALL_PATHS.
        let initial_all = hw.query_config(QDC_ALL_PATHS)?;
        let prev_managed_keys: Vec<TargetKey> = prev_desired
            .virtuals
            .iter()
            .filter_map(|v| working_live.get(&v.id))
            .map(|l| TargetKey::from_parts(l.adapter_luid, l.target_id))
            .collect();
        let mut preserved_physical_keys: Vec<TargetKey> = Vec::new();
        if !prev_desired.physical_privacy && !next.physical_privacy {
            for p in initial_all.0.iter().filter(|p| {
                (p.flags & DISPLAYCONFIG_PATH_ACTIVE) != 0
                    && p.targetInfo.targetAvailable.as_bool()
            }) {
                if is_physical_output_path_keys(p, &prev_managed_keys) {
                    let key = TargetKey::from_raw(p);
                    if !preserved_physical_keys
                        .iter()
                        .any(|&k| same_logical_key(k, key))
                    {
                        preserved_physical_keys.push(key);
                    }
                }
            }
        }
        for spec in &next.virtuals {
            let already_ready = working_live.get(&spec.id).is_some_and(|l| {
                let key = TargetKey::from_parts(l.adapter_luid, l.target_id);
                find_ready_target_path_with(&initial_all.0, key, &[], |a, t| {
                    hw.target_device_path(a, t)
                })
                .is_some()
            });
            if already_ready {
                continue;
            }
            hw.before_driver_write();
            let _ = hw.sudo_ping();
            let out = match hw.sudo_add(spec.mode, spec.guid) {
                Ok(out) => out,
                Err(e) => {
                    self.cleanup_newly_added(&added_in_call);
                    self.resync_from_hw_locked();
                    return Err(e);
                }
            };
            let key = TargetKey::from_parts(out.adapter_luid, out.target_id);
            guard.set_target(key);
            added_in_call.push(spec.guid);
            working_live.insert(
                spec.id.clone(),
                LiveDisplay {
                    device_name: String::new(),
                    adapter_luid: out.adapter_luid,
                    target_id: out.target_id,
                    observed: ObservedMode {
                        width: spec.mode.width,
                        height: spec.mode.height,
                        hz: spec.mode.hz,
                        dpi_percent: spec.mode.dpi_percent,
                    },
                },
            );
            if let Err(e) = self.wait_target_ready(key, Duration::from_secs(4)) {
                self.cleanup_newly_added(&added_in_call);
                self.resync_from_hw_locked();
                return Err(e.context("未写入拓扑前不可用：虚拟屏目标未就绪"));
            }
        }

        let desired_keys: Vec<TargetKey> = next
            .virtuals
            .iter()
            .filter_map(|v| working_live.get(&v.id))
            .map(|l| TargetKey::from_parts(l.adapter_luid, l.target_id))
            .collect();
        let removed_specs: Vec<VirtualSpec> = prev_desired
            .virtuals
            .iter()
            .filter(|old| !next.virtuals.iter().any(|n| n.id == old.id))
            .cloned()
            .collect();
        let removed_keys: Vec<TargetKey> = removed_specs
            .iter()
            .filter_map(|v| working_live.get(&v.id))
            .map(|l| TargetKey::from_parts(l.adapter_luid, l.target_id))
            .collect();

        // Step 2: Converge CCD topology.
        let mut privacy_ccd_applied = false;
        let ccd_res = if next.physical_privacy {
            let needs_activate = !desired_keys.is_empty()
                && match hw.query_config(QDC_ONLY_ACTIVE_PATHS) {
                    Ok((active, _)) => desired_keys
                        .iter()
                        .any(|&dk| !active.iter().any(|p| same_logical_target(p, dk))),
                    Err(_) => true,
                };
            let activate_res = if needs_activate {
                self.apply_normal_ccd(&desired_keys, &[], &[], Duration::from_millis(2500))
            } else {
                Ok(())
            };
            activate_res.and_then(|()| {
                self.apply_privacy_ccd(
                    &desired_keys,
                    Duration::from_millis(6000),
                    &mut privacy_ccd_applied,
                )
            })
        } else if prev_desired.physical_privacy {
            Ok(())
        } else if !desired_keys.is_empty() || !removed_keys.is_empty() {
            self.apply_normal_ccd(
                &desired_keys,
                &removed_keys,
                &preserved_physical_keys,
                Duration::from_millis(2500),
            )
        } else {
            Ok(())
        };

        if let Err(e) = ccd_res {
            self.cleanup_newly_added(&added_in_call);
            self.resync_from_hw_locked();
            if privacy_ccd_applied || (prev_desired.physical_privacy && next.physical_privacy) {
                let mut st = self.inner.state.lock().unwrap();
                if st.desired.physical_snapshot.is_none() {
                    st.desired.physical_snapshot = next.physical_snapshot;
                }
                st.desired.physical_privacy = true;
            }
            return Err(e);
        }

        // Step 3 (Irreversible last): sudo_remove removed virtual displays.
        // Judge success directly from sudo_remove's return value (not confirm_target_removed on inactive paths).
        let mut remove_err: Option<anyhow::Error> = None;
        for spec in &removed_specs {
            match hw.sudo_remove(spec.guid) {
                Ok(()) => {
                    working_live.remove(&spec.id);
                }
                Err(e) => {
                    log!("vdisplay: sudo_remove({}) failed: {e:#}", spec.id);
                    if remove_err.is_none() {
                        remove_err = Some(e.context("驱动未能关闭虚拟屏"));
                    }
                    // Keep in `next.virtuals` so memory reflects actual driver state.
                    if !next.virtuals.iter().any(|v| v.id == spec.id) {
                        next.virtuals.push(spec.clone());
                    }
                }
            }
        }
        next.virtuals.sort_by_key(|v| v.slot);

        // When exiting physical privacy with 0 remaining virtual displays, Windows usually
        // restores its saved database topology automatically on sudo_remove; if not, restore snapshot.
        let mut exit_restore_err: Option<anyhow::Error> = None;
        if prev_desired.physical_privacy && !next.physical_privacy && remove_err.is_none() {
            if next.virtuals.is_empty() {
                let deadline = Instant::now() + Duration::from_millis(1500);
                let mut physical_back = false;
                let snap_ref = prev_desired.physical_snapshot.as_ref();
                while Instant::now() < deadline {
                    if let Ok((active, _)) = hw.query_config(QDC_ONLY_ACTIVE_PATHS) {
                        let restored = match snap_ref {
                            Some(snap) if !snap.paths.is_empty() => {
                                let all = hw.query_config(QDC_ALL_PATHS).map(|(p, _)| p).unwrap_or_default();
                                snapshot_physicals_restored(snap, &active, &all)
                            }
                            _ => has_physical_active_output_keys(&active, &[]),
                        };
                        if restored {
                            physical_back = true;
                            break;
                        }
                    }
                    hw.sleep(Duration::from_millis(75));
                }
                if !physical_back
                    && let Some(snap) = snap_ref
                    && !snap.paths.is_empty()
                    && let Err(e) =
                        self.restore_non_privacy_ccd(Some(snap), &[], &[], Duration::from_millis(1500))
                {
                    exit_restore_err = Some(e);
                }
            } else {
                if !removed_keys.is_empty() {
                    let deadline = Instant::now() + Duration::from_millis(1500);
                    while Instant::now() < deadline {
                        let Ok((all, _)) = hw.query_config(QDC_ALL_PATHS) else {
                            break;
                        };
                        let still_present = removed_keys.iter().any(|&rk| {
                            all.iter().any(|p| {
                                same_logical_target(p, rk) && p.targetInfo.targetAvailable.as_bool()
                            })
                        });
                        if !still_present {
                            break;
                        }
                        hw.sleep(Duration::from_millis(75));
                    }
                }
                if let Err(e) = self.restore_non_privacy_ccd(
                    prev_desired.physical_snapshot.as_ref(),
                    &desired_keys,
                    &removed_keys,
                    Duration::from_millis(2500),
                ) {
                    exit_restore_err = Some(e);
                }
            }
        }

        if prev_desired.physical_privacy
            && !next.physical_privacy
            && (remove_err.is_some() || exit_restore_err.is_some())
        {
            next.physical_privacy = true;
            next.physical_snapshot = prev_desired.physical_snapshot;
        }

        // Step 4: Full-fleet idempotent mode & DPI calibration for all active managed virtual displays.
        self.calibrate_all_virtuals(&next, &mut working_live);

        // Step 4.5: Under physical privacy, Step 3 (PnP departure) or Step 4 (GDI mode/DPI calibration)
        // can wake physical monitors on some GPUs. Re-isolate them inside op_lock before releasing it
        // (fast no-op when CCD is already clean).
        if next.physical_privacy {
            let final_keys: Vec<TargetKey> = next
                .virtuals
                .iter()
                .filter_map(|v| working_live.get(&v.id))
                .map(|l| TargetKey::from_parts(l.adapter_luid, l.target_id))
                .collect();
            if !final_keys.is_empty()
                && let Err(e) = self.apply_privacy_ccd(
                    &final_keys,
                    Duration::from_millis(3000),
                    &mut privacy_ccd_applied,
                )
            {
                log!("vdisplay: post-calibrate physical privacy re-isolation failed: {e:#}");
            }
        }

        // Step 5: Commit state.
        {
            let mut st = self.inner.state.lock().unwrap();
            st.pending_target = None;
            if !removed_specs.is_empty() && !next.virtuals.is_empty() {
                st.drift_recheck_until = Some(Instant::now() + Duration::from_secs(3));
            }
            st.desired = next;
            st.live = working_live;
            st.persistent_replug_attempted.clear();
        }
        drop(guard);
        self.inner.wake.notify_all();
        self.notify();

        if let Some(e) = remove_err.or(exit_restore_err) {
            return Err(e);
        }
        Ok(())
    }

    fn cleanup_newly_added(&self, guids: &[GUID]) {
        for &guid in guids {
            if let Err(e) = self.inner.hw.sudo_remove(guid) {
                log!("vdisplay: rollback sudo_remove failed: {e:#}");
            }
        }
    }

    fn resync_from_hw_locked(&self) {
        let hw = &*self.inner.hw;
        let Ok((active, _)) = hw.query_config(QDC_ONLY_ACTIVE_PATHS) else {
            return;
        };
        let all = hw.query_config(QDC_ALL_PATHS).map(|(p, _)| p).unwrap_or_default();
        let mut st = self.inner.state.lock().unwrap();
        let keys: Vec<(String, TargetKey)> = st
            .desired
            .virtuals
            .iter()
            .filter_map(|v| {
                st.live
                    .get(&v.id)
                    .map(|l| (v.id.clone(), TargetKey::from_parts(l.adapter_luid, l.target_id)))
            })
            .collect();
        for (id, key) in &keys {
            if let Some(p) = active.iter().find(|p| same_logical_target(p, *key)) {
                if let Some(l) = st.live.get_mut(id) {
                    l.adapter_luid = p.targetInfo.adapterId;
                    if (p.targetInfo.id & 0xFF00_0000) == 0 {
                        l.target_id = p.targetInfo.id;
                    }
                    if let Some(name) = hw.source_device_name(p)
                        && !name.is_empty()
                    {
                        l.device_name = name;
                    }
                }
            }
        }
        let managed_keys: Vec<TargetKey> = keys.iter().map(|(_, k)| *k).collect();
        if st.desired.physical_privacy {
            let physicals_restored = match st.desired.physical_snapshot.as_ref() {
                Some(snap) if !snap.paths.is_empty() => {
                    snapshot_physicals_restored(snap, &active, &all)
                }
                _ => has_physical_active_output_keys(&active, &managed_keys),
            };
            if physicals_restored {
                st.desired.physical_privacy = false;
            }
        }
    }

    fn wait_target_ready(&self, key: TargetKey, timeout: Duration) -> Result<DISPLAYCONFIG_PATH_INFO> {
        let hw = &*self.inner.hw;
        let deadline = Instant::now() + timeout;
        let mut last_ping = Instant::now();
        loop {
            let (all, _) = hw.query_config(QDC_ALL_PATHS)?;
            if let Some(p) =
                find_ready_target_path_with(&all, key, &[], |a, t| hw.target_device_path(a, t))
            {
                return Ok(p);
            }
            if Instant::now() >= deadline {
                bail!("目标 {} 在 {} ms 内未就绪", key.target_id, timeout.as_millis());
            }
            if last_ping.elapsed() >= Duration::from_secs(1) {
                let _ = hw.sudo_ping();
                last_ping = Instant::now();
            }
            hw.sleep(Duration::from_millis(75));
        }
    }

    fn apply_privacy_ccd(
        &self,
        required: &[TargetKey],
        timeout: Duration,
        applied_once: &mut bool,
    ) -> Result<()> {
        if required.is_empty() {
            bail!("未指定隔离目标");
        }
        let hw = &*self.inner.hw;
        let deadline = Instant::now() + timeout;
        let mut last_rc = None;
        loop {
            let (active, _) = hw.query_config(QDC_ONLY_ACTIVE_PATHS)?;
            if matches_exact_targets(&active, required)
                && managed_sources_distinct(&active, required)
                && !has_physical_active_output_keys(&active, required)
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                if *applied_once {
                    bail!(
                        "已写入独占拓扑但状态未证实：当前活动路径数为 {}，期望 {}",
                        active.len(),
                        required.len()
                    );
                }
                match last_rc {
                    Some(rc) => bail!("未写入拓扑前不可用：独占 SetDisplayConfig 返回 {rc}"),
                    None => bail!("未写入拓扑前不可用：未能凑齐隔离虚拟屏路径"),
                }
            }
            let (all, mut modes) = hw.query_config(QDC_ALL_PATHS)?;
            let mut plan: Vec<DISPLAYCONFIG_PATH_INFO> = Vec::with_capacity(required.len());
            let mut pending: Vec<TargetKey> = Vec::new();
            let mut uses_modes = false;
            for &key in required {
                if let Some(mut p) = all.iter().copied().find(|p| {
                    (p.flags & DISPLAYCONFIG_PATH_ACTIVE) != 0
                        && p.targetInfo.targetAvailable.as_bool()
                        && same_luid(p.sourceInfo.adapterId, p.targetInfo.adapterId)
                        && same_logical_target(p, key)
                        && source_unused_in(p, &plan)
                }) {
                    if p.targetInfo.id != key.target_id {
                        p.targetInfo.id = key.target_id;
                        p.flags = DISPLAYCONFIG_PATH_ACTIVE;
                        p.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                        p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    } else {
                        p.flags |= DISPLAYCONFIG_PATH_ACTIVE;
                        uses_modes = true;
                    }
                    plan.push(p);
                } else {
                    pending.push(key);
                }
            }
            for key in pending {
                if let Some(mut p) =
                    find_ready_target_path_with(&all, key, &plan, |a, t| hw.target_device_path(a, t))
                {
                    p.flags = DISPLAYCONFIG_PATH_ACTIVE;
                    p.targetInfo.id = key.target_id;
                    p.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    plan.push(p);
                }
            }
            if plan.len() == required.len() {
                let rc = apply_ccd_plan(hw, &mut plan, &mut modes, uses_modes);
                if rc == ERROR_SUCCESS.0 as i32 {
                    *applied_once = true;
                    let settle_deadline =
                        (Instant::now() + Duration::from_millis(1000)).min(deadline);
                    while Instant::now() < settle_deadline {
                        hw.sleep(Duration::from_millis(100));
                        if let Ok((active, _)) = hw.query_config(QDC_ONLY_ACTIVE_PATHS)
                            && matches_exact_targets(&active, required)
                            && managed_sources_distinct(&active, required)
                            && !has_physical_active_output_keys(&active, required)
                        {
                            return Ok(());
                        }
                    }
                    if Instant::now() < deadline {
                        let _ = hw.sudo_ping();
                    }
                    continue;
                } else {
                    last_rc = Some(rc);
                }
            }
            let _ = hw.sudo_ping();
            hw.sleep(Duration::from_millis(120));
        }
    }

    fn apply_normal_ccd(
        &self,
        desired_keys: &[TargetKey],
        removed_keys: &[TargetKey],
        preserved_physical_keys: &[TargetKey],
        timeout: Duration,
    ) -> Result<()> {
        let hw = &*self.inner.hw;
        let deadline = Instant::now() + timeout;
        let mut last_rc = None;
        let mut force_reset_modes = false;
        loop {
            let (active, _) = hw.query_config(QDC_ONLY_ACTIVE_PATHS)?;
            let removed_still_active = removed_keys
                .iter()
                .any(|&rk| active.iter().any(|p| same_logical_target(p, rk)));
            let all_preserved_active = preserved_physical_keys
                .iter()
                .all(|&pk| active.iter().any(|p| same_logical_target(p, pk)));
            if !removed_still_active
                && all_preserved_active
                && managed_sources_distinct(&active, desired_keys)
            {
                return Ok(());
            }

            let (all, mut modes) = hw.query_config(QDC_ALL_PATHS)?;
            let any_preserved_dropped = preserved_physical_keys.iter().any(|&pk| {
                !active.iter().any(|p| same_logical_target(p, pk))
                    && all
                        .iter()
                        .any(|p| same_logical_target(p, pk) && p.targetInfo.targetAvailable.as_bool())
            });
            if !removed_still_active
                && !any_preserved_dropped
                && managed_sources_distinct(&active, desired_keys)
            {
                return Ok(());
            }

            let mut plan: Vec<DISPLAYCONFIG_PATH_INFO> = Vec::new();
            let mut uses_modes = false;

            // Preserve all unmanaged active paths (including physical Clone groups & primary)
            // without waking user-disabled physical screens.
            for p in all.iter().copied().filter(|p| {
                (p.flags & DISPLAYCONFIG_PATH_ACTIVE) != 0
                    && !is_headless_placeholder_path(p)
            }) {
                if removed_keys.iter().any(|&rk| same_logical_target(&p, rk)) {
                    continue;
                }
                let is_desired = desired_keys.iter().any(|&dk| same_logical_target(&p, dk));
                if is_desired {
                    continue;
                }
                plan.push(p);
                uses_modes = true;
            }

            // Re-include any pre-existing active physical display that Windows PnP dropped
            // when new SudoVDA targets arrived during Step 1.
            for &pk in preserved_physical_keys {
                if plan.iter().any(|p| same_logical_target(p, pk)) {
                    continue;
                }
                if let Some(mut p) =
                    find_ready_target_path_with(&all, pk, &plan, |a, t| hw.target_device_path(a, t))
                {
                    p.flags = DISPLAYCONFIG_PATH_ACTIVE;
                    p.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    plan.push(p);
                }
            }

            // Remove any cross-adapter clone alias of a desired virtual display from `plan`.
            for &dk in desired_keys {
                if let Some(dev_path) = hw.target_device_path(dk.luid(), dk.target_id) {
                    plan.retain(|a| {
                        hw.target_device_path(a.targetInfo.adapterId, a.targetInfo.id).as_deref()
                            != Some(dev_path.as_str())
                    });
                }
            }

            let mut missing = false;
            for &dk in desired_keys {
                if let Some(mut p) = all.iter().copied().find(|p| {
                    (p.flags & DISPLAYCONFIG_PATH_ACTIVE) != 0
                        && p.targetInfo.targetAvailable.as_bool()
                        && same_luid(p.sourceInfo.adapterId, p.targetInfo.adapterId)
                        && same_logical_target(p, dk)
                        && source_unused_in(p, &plan)
                }) {
                    if p.targetInfo.id != dk.target_id {
                        p.targetInfo.id = dk.target_id;
                        p.flags = DISPLAYCONFIG_PATH_ACTIVE;
                        p.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                        p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    } else {
                        p.flags |= DISPLAYCONFIG_PATH_ACTIVE;
                        uses_modes = true;
                    }
                    plan.push(p);
                } else if let Some(mut p) =
                    find_ready_target_path_with(&all, dk, &plan, |a, t| hw.target_device_path(a, t))
                {
                    p.flags = DISPLAYCONFIG_PATH_ACTIVE;
                    p.targetInfo.id = dk.target_id;
                    p.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    plan.push(p);
                } else {
                    missing = true;
                    break;
                }
            }

            if !missing && plan.is_empty() && desired_keys.is_empty() {
                return Ok(());
            }
            if !missing && !plan.is_empty() {
                if force_reset_modes {
                    reset_path_modes(&mut plan);
                    uses_modes = false;
                }
                let attempt_used_modes = uses_modes;
                let rc = apply_ccd_plan(hw, &mut plan, &mut modes, uses_modes);
                if rc == ERROR_SUCCESS.0 as i32 {
                    let settle_deadline =
                        (Instant::now() + Duration::from_millis(500)).min(deadline);
                    let mut last_preserved_ok = false;
                    let mut last_distinct = false;
                    let mut last_active_len = 0usize;
                    let mut last_active_summary = String::new();
                    loop {
                        if let Ok((active, _)) = hw.query_config(QDC_ONLY_ACTIVE_PATHS) {
                            last_preserved_ok = preserved_physical_keys.iter().all(|&pk| {
                                active.iter().any(|p| same_logical_target(p, pk))
                                    || hw.query_config(QDC_ALL_PATHS).is_ok_and(|(all, _)| {
                                        !all.iter().any(|p| {
                                            same_logical_target(p, pk)
                                                && p.targetInfo.targetAvailable.as_bool()
                                        })
                                    })
                            });
                            last_distinct = managed_sources_distinct(&active, desired_keys);
                            last_active_len = active.len();
                            if last_preserved_ok && last_distinct {
                                return Ok(());
                            }
                            last_active_summary = active
                                .iter()
                                .map(|p| {
                                    format!(
                                        "{}:{}->{}:0x{:x}",
                                        p.sourceInfo.adapterId.LowPart,
                                        p.sourceInfo.id,
                                        p.targetInfo.adapterId.LowPart,
                                        p.targetInfo.id
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(",");
                        }
                        if Instant::now() >= settle_deadline {
                            break;
                        }
                        hw.sleep(Duration::from_millis(75));
                    }
                    if Instant::now() >= deadline {
                        log!(
                            "vdisplay: apply_normal_ccd verify failed: preserved_ok={last_preserved_ok} managed_sources_distinct={last_distinct} active={last_active_len} paths=[{last_active_summary}]"
                        );
                        bail!(
                            "SudoVDA 虚拟屏未能保持独立显示源 (preserved_ok={last_preserved_ok}, managed_sources_distinct={last_distinct}, active={last_active_len})"
                        );
                    }
                    if attempt_used_modes {
                        force_reset_modes = true;
                    }
                    continue;
                }
                last_rc = Some(rc);
            }

            if Instant::now() >= deadline {
                match last_rc {
                    Some(rc) => bail!("设置显示拓扑失败：SetDisplayConfig 返回 {rc}"),
                    None => bail!("虚拟屏未能获得独立显示源（当前可能处于复制模式），已保留原有布局"),
                }
            }
            hw.sleep(Duration::from_millis(120));
        }
    }

    fn restore_non_privacy_ccd(
        &self,
        snapshot: Option<&PhysicalSnapshot>,
        desired_keys: &[TargetKey],
        removed_keys: &[TargetKey],
        timeout: Duration,
    ) -> Result<()> {
        let hw = &*self.inner.hw;
        let deadline = Instant::now() + timeout;
        let mut last_rc = None;
        loop {
            let (all, current_modes) = hw.query_config(QDC_ALL_PATHS)?;
            let mut plan: Vec<DISPLAYCONFIG_PATH_INFO> = Vec::new();
            let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = Vec::new();
            let mut snap_remap: HashMap<u32, u32> = HashMap::new();
            let mut cur_remap: HashMap<u32, u32> = HashMap::new();
            let mut uses_modes = false;
            let mut snap_expected = false;

            if let Some(snap) = snapshot {
                for sp in &snap.paths {
                    let sk = TargetKey::from_raw(sp);
                    if desired_keys.iter().any(|&dk| same_logical_key(sk, dk))
                        || removed_keys.iter().any(|&rk| same_logical_key(sk, rk))
                    {
                        continue;
                    }
                    snap_expected = true;
                    // Keep exact source_id and remapped snapshot modes to preserve multi-monitor layout & Clone groups.
                    if let Some(mut p) = all.iter().copied().find(|p| {
                        same_logical_target(p, sk)
                            && p.targetInfo.targetAvailable.as_bool()
                            && same_luid(p.sourceInfo.adapterId, sp.sourceInfo.adapterId)
                            && p.sourceInfo.id == sp.sourceInfo.id
                    }) {
                        p.flags = DISPLAYCONFIG_PATH_ACTIVE;
                        let src_idx = remap_mode_idx(
                            &snap.modes,
                            &mut modes,
                            &mut snap_remap,
                            unsafe { sp.sourceInfo.Anonymous.modeInfoIdx },
                        );
                        let tgt_idx = remap_mode_idx(
                            &snap.modes,
                            &mut modes,
                            &mut snap_remap,
                            unsafe { sp.targetInfo.Anonymous.modeInfoIdx },
                        );
                        p.sourceInfo.Anonymous.modeInfoIdx = src_idx;
                        p.targetInfo.Anonymous.modeInfoIdx = tgt_idx;
                        if src_idx != DISPLAYCONFIG_PATH_MODE_IDX_INVALID
                            || tgt_idx != DISPLAYCONFIG_PATH_MODE_IDX_INVALID
                        {
                            uses_modes = true;
                        }
                        plan.push(p);
                    } else if let Some(mut p) =
                        find_ready_target_path_with(&all, sk, &plan, |a, t| hw.target_device_path(a, t))
                    {
                        p.flags = DISPLAYCONFIG_PATH_ACTIVE;
                        p.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                        p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                        plan.push(p);
                    }
                }
            }

            let mut missing = false;
            for &dk in desired_keys {
                if let Some(mut p) = all.iter().copied().find(|p| {
                    (p.flags & DISPLAYCONFIG_PATH_ACTIVE) != 0
                        && p.targetInfo.targetAvailable.as_bool()
                        && same_luid(p.sourceInfo.adapterId, p.targetInfo.adapterId)
                        && same_logical_target(p, dk)
                        && source_unused_in(p, &plan)
                }) {
                    p.flags |= DISPLAYCONFIG_PATH_ACTIVE;
                    let src_idx = remap_mode_idx(
                        &current_modes,
                        &mut modes,
                        &mut cur_remap,
                        unsafe { p.sourceInfo.Anonymous.modeInfoIdx },
                    );
                    let tgt_idx = remap_mode_idx(
                        &current_modes,
                        &mut modes,
                        &mut cur_remap,
                        unsafe { p.targetInfo.Anonymous.modeInfoIdx },
                    );
                    p.sourceInfo.Anonymous.modeInfoIdx = src_idx;
                    p.targetInfo.Anonymous.modeInfoIdx = tgt_idx;
                    if src_idx != DISPLAYCONFIG_PATH_MODE_IDX_INVALID
                        || tgt_idx != DISPLAYCONFIG_PATH_MODE_IDX_INVALID
                    {
                        uses_modes = true;
                    }
                    plan.push(p);
                } else if let Some(mut p) =
                    find_ready_target_path_with(&all, dk, &plan, |a, t| hw.target_device_path(a, t))
                {
                    p.flags = DISPLAYCONFIG_PATH_ACTIVE;
                    p.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    plan.push(p);
                } else {
                    missing = true;
                    break;
                }
            }

            if !missing && !plan.is_empty() {
                let rc = apply_ccd_plan(hw, &mut plan, &mut modes, uses_modes);
                if rc == ERROR_SUCCESS.0 as i32 {
                    return Ok(());
                }
                last_rc = Some(rc);
            } else if plan.is_empty() && desired_keys.is_empty() && !snap_expected {
                return Ok(());
            }

            if Instant::now() >= deadline {
                match last_rc {
                    Some(rc) => bail!("退出隐私屏恢复显示拓扑失败：SetDisplayConfig 返回 {rc}"),
                    None => bail!("退出隐私屏未能恢复显示拓扑"),
                }
            }
            hw.sleep(Duration::from_millis(120));
        }
    }

    fn calibrate_all_virtuals(
        &self,
        desired: &DesiredTopology,
        live: &mut HashMap<String, LiveDisplay>,
    ) {
        if desired.virtuals.is_empty() {
            return;
        }
        let hw = &*self.inner.hw;
        let Ok((active, _)) = hw
            .query_config(QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE)
            .or_else(|_| hw.query_config(QDC_ONLY_ACTIVE_PATHS))
        else {
            return;
        };
        let persist = !desired.physical_privacy;
        for spec in &desired.virtuals {
            let Some(entry) = live.get_mut(&spec.id) else {
                continue;
            };
            let key = TargetKey::from_parts(entry.adapter_luid, entry.target_id);
            let Some(path) = active.iter().find(|p| same_logical_target(p, key)) else {
                continue;
            };
            entry.adapter_luid = path.targetInfo.adapterId;
            if (path.targetInfo.id & 0xFF00_0000) == 0 {
                entry.target_id = path.targetInfo.id;
            }
            if let Some(name) = hw.source_device_name(path).filter(|n| !n.is_empty()) {
                entry.device_name = name;
                if let Err(e) = hw.apply_mode(
                    &entry.device_name,
                    spec.mode.width as u32,
                    spec.mode.height as u32,
                    spec.mode.hz as u32,
                    persist,
                ) {
                    log!("vdisplay: calibrate mode for {} failed: {e:#}", spec.id);
                }
                if let Some(mode) = hw.query_mode(&entry.device_name) {
                    entry.observed.width = mode.width as u16;
                    entry.observed.height = mode.height as u16;
                    entry.observed.hz = crate::monitors::normalize_refresh_hz(mode.hz);
                }
            }
            if spec.mode.dpi_percent > 0 {
                let want = snap_dpi(spec.mode.dpi_percent);
                if hw.query_dpi(path.sourceInfo.adapterId, path.sourceInfo.id) != Some(want) {
                    let _ = hw.apply_dpi(path.sourceInfo.adapterId, path.sourceInfo.id, want);
                }
            }
            entry.observed.dpi_percent =
                hw.query_dpi(path.sourceInfo.adapterId, path.sourceInfo.id).unwrap_or(0);
        }
    }

    fn capture_physical_snapshot(&self, managed_keys: &[TargetKey]) -> Option<PhysicalSnapshot> {
        let (paths, modes) = self.inner.hw.query_config(QDC_ONLY_ACTIVE_PATHS).ok()?;
        let phys: Vec<_> = paths
            .into_iter()
            .filter(|p| is_physical_output_path_keys(p, managed_keys))
            .collect();
        (!phys.is_empty()).then_some(PhysicalSnapshot { paths: phys, modes })
    }

    pub fn set_physical_privacy(
        &self,
        on: bool,
        peer_id: &str,
        peer_name: &str,
        fallback_spec: DesiredSpec,
    ) -> Result<Option<String>> {
        self.set_physical_privacy_with_restore(on, peer_id, peer_name, fallback_spec, &[])
    }

    pub fn set_physical_privacy_with_restore(
        &self,
        on: bool,
        peer_id: &str,
        peer_name: &str,
        fallback_spec: DesiredSpec,
        restore: &[crate::proto::VdisplaySpec],
    ) -> Result<Option<String>> {
        let _op = self.inner.op_lock.lock().unwrap();
        if on {
            let (width, height, hz) =
                validate_spec(fallback_spec.width, fallback_spec.height, fallback_spec.hz)?;
            let spec = DesiredSpec { width, height, hz, dpi_percent: fallback_spec.dpi_percent };
            if self.inner.hw.driver_probe() != DriverState::Installed {
                bail!("未安装虚拟屏驱动");
            }
            let _ = self.cleanup_expired_locked();
            let (displays, desired_specs, mut next, saved_cfg, managed_keys) = {
                let st = self.inner.state.lock().unwrap();
                let desired_specs: HashMap<String, DesiredSpec> = st
                    .desired
                    .virtuals
                    .iter()
                    .map(|v| (v.id.clone(), v.mode))
                    .collect();
                let keys: Vec<TargetKey> = st
                    .desired
                    .virtuals
                    .iter()
                    .filter_map(|v| st.live.get(&v.id))
                    .map(|l| TargetKey::from_parts(l.adapter_luid, l.target_id))
                    .collect();
                (
                    st.list_infos(),
                    desired_specs,
                    st.desired.clone(),
                    st.config.displays.clone(),
                    keys,
                )
            };
            if next.physical_privacy && self.is_physical_privacy_healthy() {
                return Ok(next.virtuals.first().map(|v| v.id.clone()));
            }
            if next.physical_snapshot.is_none() {
                next.physical_snapshot = self.capture_physical_snapshot(&managed_keys);
            }
            next.physical_privacy = true;
            let req = &restore[..restore.len().min(crate::proto::MAX_REMEMBERED_VDISPLAYS)];
            if !req.is_empty() {
                let plan = plan_remote_restore_with_desired(
                    &displays,
                    &desired_specs,
                    peer_id,
                    req,
                    MAX_VIRTUAL_DISPLAYS,
                );
                for (_, s) in &plan.to_create {
                    let Ok((w, h, r)) = validate_spec(s.width, s.height, s.hz) else {
                        continue;
                    };
                    let Some(slot) = next_free_remote_slot(&next.virtuals, &saved_cfg) else {
                        break;
                    };
                    let peer_slot = next_free_peer_slot(&next.virtuals, peer_id);
                    let guid = derive_remote_guid(peer_id, peer_slot);
                    next.virtuals.push(VirtualSpec {
                        slot,
                        id: guid_to_string(&guid),
                        guid,
                        mode: DesiredSpec { width: w, height: h, hz: r, dpi_percent: s.dpi_percent },
                        kind: DisplayKind::Temporary,
                        source: DisplaySource::Remote {
                            peer_id: peer_id.into(),
                            peer_name: peer_name.into(),
                        },
                        peer_slot,
                        expires_at: None,
                    });
                }
            }
            if next.virtuals.is_empty() {
                let guid = derive_privacy_guid(&self.inner.host_id);
                next.virtuals.push(VirtualSpec {
                    slot: 0,
                    id: guid_to_string(&guid),
                    guid,
                    mode: spec,
                    kind: DisplayKind::Auto,
                    source: DisplaySource::Remote {
                        peer_id: peer_id.into(),
                        peer_name: peer_name.into(),
                    },
                    peer_slot: 0,
                    expires_at: None,
                });
            }
            self.apply_locked(next)?;
            let primary_id = self
                .inner
                .state
                .lock()
                .unwrap()
                .desired
                .virtuals
                .first()
                .map(|v| v.id.clone());
            Ok(primary_id)
        } else {
            let mut next = self.inner.state.lock().unwrap().desired.clone();
            if !next.physical_privacy
                && !next.virtuals.iter().any(|v| v.slot == 0)
                && next.physical_snapshot.is_none()
            {
                return Ok(None);
            }
            next.physical_privacy = false;
            next.physical_snapshot = None;
            next.virtuals.retain(|v| v.slot != 0);
            self.apply_locked(next)?;
            // Re-check any temporary displays whose grace expired while protected under privacy.
            let _ = self.cleanup_expired_locked();
            Ok(None)
        }
    }

    pub fn reconcile(&self) -> Result<()> {
        let _op = self.inner.op_lock.lock().unwrap();
        let next = self.inner.state.lock().unwrap().desired.clone();
        if next.virtuals.is_empty() && !next.physical_privacy {
            return Ok(());
        }
        self.apply_locked(next)
    }

    pub fn add_persistent(&self, width: u16, height: u16, hz: u16) -> Result<VirtualDisplayInfo> {
        let (width, height, hz) = validate_spec(width, height, hz)?;
        let _op = self.inner.op_lock.lock().unwrap();
        self.create_persistent_locked(DesiredSpec { width, height, hz, dpi_percent: 0 })
    }

    fn create_persistent_locked(&self, desired: DesiredSpec) -> Result<VirtualDisplayInfo> {
        if self.inner.hw.driver_probe() != DriverState::Installed {
            bail!("未安装虚拟屏驱动（请先运行 vdisplay install 或在插件页安装）");
        }
        let (slot, mut next) = {
            let st = self.inner.state.lock().unwrap();
            if st.desired.normal_count() >= MAX_VIRTUAL_DISPLAYS {
                bail!("最多 {} 块虚拟屏", MAX_VIRTUAL_DISPLAYS);
            }
            let s = next_free_persistent_slot(&st.desired.virtuals, &st.config.displays)
                .ok_or_else(|| anyhow!("最多 {} 块虚拟屏", MAX_VIRTUAL_DISPLAYS))?;
            (s, st.desired.clone())
        };
        let guid = derive_persistent_guid(&self.inner.host_id, slot);
        let id = guid_to_string(&guid);
        next.virtuals.push(VirtualSpec {
            slot,
            id: id.clone(),
            guid,
            mode: desired,
            kind: DisplayKind::Persistent,
            source: DisplaySource::Local,
            peer_slot: 0,
            expires_at: None,
        });
        self.apply_locked(next)?;
        let (info, save_res) = {
            let mut st = self.inner.state.lock().unwrap();
            let save_res = st.config.upsert_persistent(slot, desired, &self.inner.config_path);
            let info = st
                .desired
                .virtuals
                .iter()
                .find(|v| v.id == id)
                .map(|v| st.build_info(v))
                .context("虚拟屏创建后状态丢失")?;
            (info, save_res)
        };
        save_res.context("虚拟屏已创建，但保存常驻配置失败（重启后不会自动恢复）")?;
        Ok(info)
    }

    pub fn add_remote(
        &self,
        peer_id: &str,
        peer_name: &str,
        kind: DisplayKind,
        width: u16,
        height: u16,
        hz: u16,
        dpi_percent: u16,
    ) -> Result<VirtualDisplayInfo> {
        let (width, height, hz) = validate_spec(width, height, hz)?;
        let _op = self.inner.op_lock.lock().unwrap();
        let _ = self.cleanup_expired_locked();
        if self.inner.hw.driver_probe() != DriverState::Installed {
            bail!("对方未安装虚拟屏驱动");
        }
        let (slot, peer_slot, mut next) = {
            let st = self.inner.state.lock().unwrap();
            if st.desired.normal_count() >= MAX_VIRTUAL_DISPLAYS {
                bail!("最多 {} 块虚拟屏", MAX_VIRTUAL_DISPLAYS);
            }
            let slot = next_free_remote_slot(&st.desired.virtuals, &st.config.displays)
                .ok_or_else(|| anyhow!("最多 {} 块虚拟屏", MAX_VIRTUAL_DISPLAYS))?;
            let peer_slot = next_free_peer_slot(&st.desired.virtuals, peer_id);
            (slot, peer_slot, st.desired.clone())
        };
        let guid = derive_remote_guid(peer_id, peer_slot);
        let id = guid_to_string(&guid);
        next.virtuals.push(VirtualSpec {
            slot,
            id: id.clone(),
            guid,
            mode: DesiredSpec { width, height, hz, dpi_percent },
            kind,
            source: DisplaySource::Remote {
                peer_id: peer_id.into(),
                peer_name: peer_name.into(),
            },
            peer_slot,
            expires_at: None,
        });
        self.apply_locked(next)?;
        let st = self.inner.state.lock().unwrap();
        st.desired
            .virtuals
            .iter()
            .find(|v| v.id == id)
            .map(|v| st.build_info(v))
            .context("虚拟屏创建后状态丢失")
    }

    pub fn close_by_slot(&self, slot: u8) -> Result<VirtualDisplayInfo> {
        let _op = self.inner.op_lock.lock().unwrap();
        let live_id = {
            self.inner
                .state
                .lock()
                .unwrap()
                .desired
                .virtuals
                .iter()
                .find(|d| d.slot == slot)
                .map(|d| d.id.clone())
        };
        if let Some(id) = live_id {
            return self
                .close_by_id_locked(&id)?
                .with_context(|| format!("虚拟屏不存在: {id}"));
        }
        let guid = derive_persistent_guid(&self.inner.host_id, slot);
        let saved = {
            let mut st = self.inner.state.lock().unwrap();
            st.config
                .remove_persistent(slot, &self.inner.config_path)?
                .with_context(|| format!("没有序号为 {slot} 的虚拟屏"))?
        };
        let _ = self.inner.hw.sudo_remove(guid);
        self.notify();
        Ok(VirtualDisplayInfo {
            slot: saved.slot,
            id: guid_to_string(&guid),
            guid,
            device_name: String::new(),
            adapter_luid: LUID::default(),
            target_id: 0,
            width: saved.width,
            height: saved.height,
            hz: saved.hz,
            dpi_percent: saved.dpi_percent,
            kind: DisplayKind::Persistent,
            source: DisplaySource::Local,
            peer_slot: 0,
            expires_at: None,
            protected: false,
        })
    }

    pub fn close_by_id_if_present(&self, id: &str) -> Result<Option<VirtualDisplayInfo>> {
        let _op = self.inner.op_lock.lock().unwrap();
        self.close_by_id_locked(id)
    }

    fn close_by_id_locked(&self, id: &str) -> Result<Option<VirtualDisplayInfo>> {
        let (item_info, mut next) = {
            let st = self.inner.state.lock().unwrap();
            let Some(spec) = st
                .desired
                .virtuals
                .iter()
                .find(|d| d.id.eq_ignore_ascii_case(id))
            else {
                return Ok(None);
            };
            if st.desired.is_protected(&spec.id) {
                bail!("当前隐私保护屏正在使用，请先关闭隐私屏再关闭该虚拟屏");
            }
            let info = st.build_info(spec);
            let mut next = st.desired.clone();
            next.virtuals.retain(|v| !v.id.eq_ignore_ascii_case(id));
            (info, next)
        };
        next.virtuals.sort_by_key(|v| v.slot);
        self.apply_locked(next)?;
        let save_res = if item_info.kind == DisplayKind::Persistent {
            self.inner
                .state
                .lock()
                .unwrap()
                .config
                .remove_persistent(item_info.slot, &self.inner.config_path)
                .map(|_| ())
        } else {
            Ok(())
        };
        save_res.context("虚拟屏已关闭，但保存配置失败（下次启动可能恢复）")?;
        Ok(Some(item_info))
    }

    pub fn owned_temporary_snapshot(&self, peer_id: &str) -> Vec<crate::proto::VdisplayMemoryEntry> {
        let st = self.inner.state.lock().unwrap();
        let mut sorted = st.list_infos();
        sorted.sort_by_key(|d| d.slot);
        sorted
            .iter()
            .filter(|d| {
                d.slot != 0
                    && d.kind == DisplayKind::Temporary
                    && matches!(&d.source, DisplaySource::Remote { peer_id: o, .. } if o == peer_id)
            })
            .take(crate::proto::MAX_REMEMBERED_VDISPLAYS)
            .map(memory_entry_from_info)
            .collect()
    }

    pub fn owned_temporary_snapshot_matched(
        &self,
        peer_id: &str,
        requested: &[crate::proto::VdisplaySpec],
    ) -> Vec<crate::proto::VdisplayMemoryEntry> {
        let st = self.inner.state.lock().unwrap();
        let displays = st.list_infos();
        let desired_specs: HashMap<String, DesiredSpec> = st
            .desired
            .virtuals
            .iter()
            .map(|v| (v.id.clone(), v.mode))
            .collect();
        plan_remote_restore_with_desired(
            &displays,
            &desired_specs,
            peer_id,
            requested,
            st.desired.normal_count(),
        )
        .existing
    }

    pub fn restore_remote_displays(
        &self,
        peer_id: &str,
        peer_name: &str,
        requested: &[crate::proto::VdisplaySpec],
        should_cancel: impl Fn() -> bool,
    ) -> RestoreOutcome {
        let req = &requested[..requested.len().min(crate::proto::MAX_REMEMBERED_VDISPLAYS)];
        if req.is_empty() {
            return RestoreOutcome {
                snapshot: self.owned_temporary_snapshot(peer_id),
                error: None,
            };
        }
        if self.inner.hw.driver_probe() != DriverState::Installed {
            return RestoreOutcome {
                snapshot: self.owned_temporary_snapshot(peer_id),
                error: Some("对方未安装虚拟屏驱动，无法恢复已记住的虚拟屏".into()),
            };
        }
        let _op = self.inner.op_lock.lock().unwrap();
        let _ = self.cleanup_expired_locked();
        let (displays, desired_specs, mut next, saved_cfg) = {
            let st = self.inner.state.lock().unwrap();
            let desired_specs: HashMap<String, DesiredSpec> = st
                .desired
                .virtuals
                .iter()
                .map(|v| (v.id.clone(), v.mode))
                .collect();
            (
                st.list_infos(),
                desired_specs,
                st.desired.clone(),
                st.config.displays.clone(),
            )
        };
        let plan = plan_remote_restore_with_desired(
            &displays,
            &desired_specs,
            peer_id,
            req,
            MAX_VIRTUAL_DISPLAYS,
        );
        let (mut snapshot, mut first_err) = (plan.existing, None::<String>);
        let mut matched = snapshot.iter().filter(|e| e.saved_index.is_some()).count();

        // Batch-create all missing remembered displays in a single apply() when possible;
        // fall back to one-by-one if the batch fails so partial progress is preserved.
        let mut batch_specs: Vec<(u8, VirtualSpec)> = Vec::new();
        for (idx, s) in &plan.to_create {
            if should_cancel() {
                break;
            }
            let (width, height, hz) = match validate_spec(s.width, s.height, s.hz) {
                Ok(v) => v,
                Err(e) => {
                    first_err.get_or_insert_with(|| format!("{e:#}"));
                    continue;
                }
            };
            let Some(slot) = next_free_remote_slot(&next.virtuals, &saved_cfg) else {
                break;
            };
            let peer_slot = next_free_peer_slot(&next.virtuals, peer_id);
            let guid = derive_remote_guid(peer_id, peer_slot);
            let vspec = VirtualSpec {
                slot,
                id: guid_to_string(&guid),
                guid,
                mode: DesiredSpec { width, height, hz, dpi_percent: s.dpi_percent },
                kind: DisplayKind::Temporary,
                source: DisplaySource::Remote {
                    peer_id: peer_id.into(),
                    peer_name: peer_name.into(),
                },
                peer_slot,
                expires_at: None,
            };
            next.virtuals.push(vspec.clone());
            batch_specs.push((*idx, vspec));
        }

        if !batch_specs.is_empty() && !should_cancel() {
            match self.apply_locked(next) {
                Ok(()) => {
                    let st = self.inner.state.lock().unwrap();
                    for (idx, vspec) in batch_specs {
                        if let Some(v) = st.desired.virtuals.iter().find(|d| d.id == vspec.id) {
                            let info = st.build_info(v);
                            let mut e = memory_entry_from_info(&info);
                            e.saved_index = Some(idx);
                            snapshot.push(e);
                            matched += 1;
                        }
                    }
                }
                Err(_) if batch_specs.len() > 1 => {
                    for (idx, vspec) in batch_specs {
                        if should_cancel() {
                            break;
                        }
                        let mut one = self.inner.state.lock().unwrap().desired.clone();
                        one.virtuals.push(vspec.clone());
                        match self.apply_locked(one) {
                            Ok(()) => {
                                let st = self.inner.state.lock().unwrap();
                                if let Some(v) =
                                    st.desired.virtuals.iter().find(|d| d.id == vspec.id)
                                {
                                    let info = st.build_info(v);
                                    let mut e = memory_entry_from_info(&info);
                                    e.saved_index = Some(idx);
                                    snapshot.push(e);
                                    matched += 1;
                                }
                            }
                            Err(e) => {
                                first_err.get_or_insert_with(|| format!("{e:#}"));
                            }
                        }
                    }
                }
                Err(e) => {
                    first_err.get_or_insert_with(|| format!("{e:#}"));
                }
            }
        }

        let error = (matched < req.len()).then(|| {
            if plan.skipped_due_to_limit > 0 && first_err.is_none() {
                format!("虚拟屏名额不足，已恢复 {matched}/{}", req.len())
            } else if let Some(err) = first_err {
                format!("部分虚拟屏未能恢复，已恢复 {matched}/{} ({err})", req.len())
            } else {
                format!("已恢复虚拟屏 {matched}/{}", req.len())
            }
        });
        RestoreOutcome { snapshot, error }
    }

    pub fn on_peer_connected(&self, peer_id: &str) {
        let changed = {
            let _op = self.inner.op_lock.lock().unwrap();
            let mut st = self.inner.state.lock().unwrap();
            st.desired.virtuals.iter_mut().fold(false, |acc, d| {
                if matches!(&d.source, DisplaySource::Remote { peer_id: o, .. } if o == peer_id)
                    && d.expires_at.take().is_some()
                {
                    true
                } else {
                    acc
                }
            })
        };
        if changed {
            self.notify();
        }
    }

    pub fn on_peer_disconnected(&self, peer_id: &str, _protected: &[String]) {
        let changed = {
            let _op = self.inner.op_lock.lock().unwrap();
            if crate::host::peer_has_desktop(peer_id) {
                return;
            }
            let deadline = Instant::now() + TEMP_GRACE_DURATION;
            let mut st = self.inner.state.lock().unwrap();
            // Always stamp `expires_at` on the VirtualSpec even if currently protected;
            // `cleanup_expired_locked` skips protected displays until protection lifts.
            st.desired.virtuals.iter_mut().fold(false, |acc, d| {
                if d.slot != 0
                    && d.kind != DisplayKind::Persistent
                    && d.expires_at.is_none()
                    && matches!(&d.source, DisplaySource::Remote { peer_id: o, .. } if o == peer_id)
                {
                    d.expires_at = Some(deadline);
                    true
                } else {
                    acc
                }
            })
        };
        if changed {
            self.notify();
        }
    }

    pub(crate) fn transfer_owner(&self, from: &str, to: &str) {
        if from == to {
            return;
        }
        let changed = {
            let _op = self.inner.op_lock.lock().unwrap();
            let mut st = self.inner.state.lock().unwrap();
            st.desired.virtuals.iter_mut().fold(false, |acc, d| {
                if let DisplaySource::Remote { peer_id, .. } = &mut d.source
                    && peer_id == from
                {
                    *peer_id = to.to_owned();
                    if d.kind != DisplayKind::Persistent {
                        d.expires_at = None;
                    }
                    true
                } else {
                    acc
                }
            })
        };
        if changed {
            self.notify();
        }
    }

    pub fn cleanup_expired(&self) -> usize {
        let _op = self.inner.op_lock.lock().unwrap();
        self.cleanup_expired_locked()
    }

    pub(super) fn try_cleanup_expired(&self) -> usize {
        let Ok(_op) = self.inner.op_lock.try_lock() else {
            return 0;
        };
        self.cleanup_expired_locked()
    }

    pub(super) fn try_reconcile_missing_persistent(&self) -> bool {
        let (persistent_keys, missing_live, all_missing_attempted) = {
            let st = self.inner.state.lock().unwrap();
            let mut keys = Vec::new();
            let mut missing_live = false;
            let mut all_missing_attempted = true;
            for v in &st.desired.virtuals {
                if v.kind == DisplayKind::Persistent {
                    if let Some(l) = st.live.get(&v.id) {
                        keys.push(TargetKey::from_parts(l.adapter_luid, l.target_id));
                    } else {
                        missing_live = true;
                        if !st.persistent_replug_attempted.contains(&v.id) {
                            all_missing_attempted = false;
                        }
                    }
                }
            }
            (keys, missing_live, all_missing_attempted)
        };
        if missing_live && all_missing_attempted {
            return false;
        }
        if !missing_live {
            if persistent_keys.is_empty() {
                return false;
            }
            let Ok((active, _)) = self.inner.hw.query_config(QDC_ONLY_ACTIVE_PATHS) else {
                return false;
            };
            if persistent_keys
                .iter()
                .all(|&k| active.iter().any(|p| same_logical_target(p, k)))
                && managed_sources_distinct(&active, &persistent_keys)
            {
                let mut st = self.inner.state.lock().unwrap();
                if !st.persistent_replug_attempted.is_empty() {
                    st.persistent_replug_attempted.clear();
                }
                return false;
            }
        }
        let Ok(_op) = self.inner.op_lock.try_lock() else {
            return false;
        };
        let next = self.inner.state.lock().unwrap().desired.clone();
        if next.virtuals.is_empty() && !next.physical_privacy {
            return false;
        }
        if let Err(e) = self.apply_locked(next.clone()) {
            log!("vdisplay: keepalive reconcile persistent failed: {e:#}");
            if next.physical_privacy {
                return false;
            }
            let Ok((active, _)) = self.inner.hw.query_config(QDC_ONLY_ACTIVE_PATHS) else {
                return false;
            };
            let to_replug: Vec<(String, GUID)> = {
                let mut st = self.inner.state.lock().unwrap();
                let mut out = Vec::new();
                for spec in &next.virtuals {
                    if spec.kind != DisplayKind::Persistent
                        || st.persistent_replug_attempted.contains(&spec.id)
                    {
                        continue;
                    }
                    let is_active = st.live.get(&spec.id).is_some_and(|l| {
                        let k = TargetKey::from_parts(l.adapter_luid, l.target_id);
                        active.iter().any(|p| same_logical_target(p, k))
                    });
                    if !is_active {
                        st.persistent_replug_attempted.insert(spec.id.clone());
                        st.live.remove(&spec.id);
                        out.push((spec.id.clone(), spec.guid));
                    }
                }
                out
            };
            if to_replug.is_empty() {
                return false;
            }
            for (_, guid) in to_replug {
                let _ = self.inner.hw.sudo_remove(guid);
            }
            if let Err(e2) = self.apply_locked(next) {
                log!("vdisplay: keepalive replug persistent failed: {e2:#}");
                return false;
            }
        }
        true
    }

    pub(super) fn try_calibrate_drifted_virtuals(&self) -> bool {
        let Ok(_op) = self.inner.op_lock.try_lock() else {
            return false;
        };
        let (desired, mut working_live) = {
            let st = self.inner.state.lock().unwrap();
            if st.desired.virtuals.is_empty() || st.live.is_empty() {
                return false;
            }
            (st.desired.clone(), st.live.clone())
        };
        let hw = &*self.inner.hw;
        let Ok((active, _)) = hw
            .query_config(QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE)
            .or_else(|_| hw.query_config(QDC_ONLY_ACTIVE_PATHS))
        else {
            return false;
        };
        let mut drifted = false;
        for spec in &desired.virtuals {
            let Some(entry) = working_live.get(&spec.id) else {
                continue;
            };
            let key = TargetKey::from_parts(entry.adapter_luid, entry.target_id);
            let Some(path) = active.iter().find(|p| same_logical_target(p, key)) else {
                continue;
            };
            if let Some(name) = hw.source_device_name(path).filter(|n| !n.is_empty())
                && let Some(cur) = hw.query_mode(&name)
                && (cur.width != u32::from(spec.mode.width)
                    || cur.height != u32::from(spec.mode.height)
                    || !refresh_matches(cur.hz, u32::from(spec.mode.hz)))
            {
                drifted = true;
                break;
            }
            if spec.mode.dpi_percent > 0 {
                let want = snap_dpi(spec.mode.dpi_percent);
                if hw.query_dpi(path.sourceInfo.adapterId, path.sourceInfo.id) != Some(want) {
                    drifted = true;
                    break;
                }
            }
        }
        if !drifted {
            return false;
        }
        self.calibrate_all_virtuals(&desired, &mut working_live);
        self.inner.state.lock().unwrap().live = working_live;
        drop(_op);
        self.notify();
        true
    }

    pub(super) fn cleanup_expired_locked(&self) -> usize {
        let now = Instant::now();
        let (expired_ids, next) = {
            let st = self.inner.state.lock().unwrap();
            let mut next = st.desired.clone();
            let mut expired = Vec::new();
            for v in &st.desired.virtuals {
                if v.expires_at.is_some_and(|t| t <= now) {
                    // Never remove the last remaining display while physical privacy is active.
                    let remaining = next.virtuals.len();
                    if next.physical_privacy && remaining <= 1 {
                        continue;
                    }
                    next.virtuals.retain(|x| x.id != v.id);
                    expired.push(v.id.clone());
                }
            }
            (expired, next)
        };
        if expired_ids.is_empty() {
            return 0;
        }
        if self.apply_locked(next).is_ok() {
            expired_ids.len()
        } else {
            0
        }
    }

    pub fn retire_auto_if_physical(&self) -> Result<Vec<String>> {
        let _op = self.inner.op_lock.lock().unwrap();
        if crate::desktop::active_rdp_session() {
            return Ok(Vec::new());
        }
        let (managed, next_opt) = {
            let st = self.inner.state.lock().unwrap();
            if st.desired.physical_privacy
                || !st
                    .desired
                    .virtuals
                    .iter()
                    .any(|d| d.kind == DisplayKind::Auto && d.slot != 0)
            {
                return Ok(Vec::new());
            }
            let mut next = st.desired.clone();
            let retired: Vec<String> = next
                .virtuals
                .iter()
                .filter(|d| d.kind == DisplayKind::Auto && d.slot != 0)
                .map(|d| d.id.clone())
                .collect();
            next.virtuals.retain(|d| !(d.kind == DisplayKind::Auto && d.slot != 0));
            (st.list_infos(), (next, retired))
        };
        let (paths, modes) = self.inner.hw.query_config(QDC_ONLY_ACTIVE_PATHS)?;
        if !physical_output_ready(&paths, &modes, &managed) {
            return Ok(Vec::new());
        }
        let (next, retired) = next_opt;
        self.apply_locked(next)?;
        Ok(retired)
    }

    pub fn restore_persistent(&self) {
        self.inner.restore_cancelled.store(false, Ordering::Release);
        let has_saved = !self.inner.state.lock().unwrap().config.displays.is_empty();
        if !has_saved || self.inner.hw.driver_probe() != DriverState::Installed {
            return;
        }
        let mgr = self.clone();
        if let Err(e) = thread::Builder::new()
            .name("vdisplay-restore-persistent".into())
            .spawn(move || {
                mgr.restore_persistent_sync();
            })
        {
            log!("vdisplay: failed to spawn restore thread: {e:#}");
        }
    }

    pub(super) fn restore_persistent_sync(&self) {
        let _op = self.inner.op_lock.lock().unwrap();
        if self.inner.restore_cancelled.load(Ordering::Acquire) {
            return;
        }
        if self.inner.hw.driver_probe() != DriverState::Installed {
            return;
        }
        // Re-read config.displays inside op_lock so a display deleted before this thread ran is never resurrected.
        let mut next = {
            let st = self.inner.state.lock().unwrap();
            let mut next = st.desired.clone();
            for d in &st.config.displays {
                if next.virtuals.iter().any(|v| v.slot == d.slot) {
                    continue;
                }
                let guid = derive_persistent_guid(&self.inner.host_id, d.slot);
                next.virtuals.push(VirtualSpec {
                    slot: d.slot,
                    id: guid_to_string(&guid),
                    guid,
                    mode: d.desired_spec(),
                    kind: DisplayKind::Persistent,
                    source: DisplaySource::Local,
                    peer_slot: 0,
                    expires_at: None,
                });
            }
            next
        };
        next.virtuals.sort_by_key(|v| v.slot);
        let prev_len = self.inner.state.lock().unwrap().desired.virtuals.len();
        if next.virtuals.len() == prev_len {
            return;
        }
        if let Err(e) = self.apply_locked(next) {
            log!("vdisplay: failed to restore persistent displays: {e:#}");
        }
    }

    pub(crate) fn cancel_persistent_restore(&self) {
        self.inner.restore_cancelled.store(true, Ordering::Release);
    }

    pub fn install_driver(&self) -> Result<()> {
        let _op = self.inner.op_lock.lock().unwrap();
        self.inner.state.lock().unwrap().driver_override = Some(DriverState::Installing);
        self.notify();
        self.inner.hw.before_driver_write();
        let res = vdisplay_driver::install_driver();
        {
            let mut st = self.inner.state.lock().unwrap();
            st.driver_override = res.as_ref().err().map(|e| DriverState::Failed(format!("{e:#}")));
            st.driver_probe_cache = Some((
                Instant::now(),
                if res.is_ok() {
                    DriverState::Installed
                } else {
                    self.inner.hw.driver_probe()
                },
            ));
        }
        self.notify();
        res
    }

    pub fn uninstall_driver(&self) -> Result<()> {
        let _op = self.inner.op_lock.lock().unwrap();
        // Check administrator elevation BEFORE tearing down any virtual displays (R01-07).
        if !self.inner.hw.is_elevated() {
            bail!("卸载虚拟屏驱动需要管理员权限（请用管理员身份运行，或通过后台服务卸载）");
        }
        let live_guids: Vec<GUID> = {
            let mut st = self.inner.state.lock().unwrap();
            st.desired.physical_privacy = false;
            st.desired.physical_snapshot = None;
            st.live.clear();
            std::mem::take(&mut st.desired.virtuals)
                .into_iter()
                .map(|d| d.guid)
                .collect()
        };
        for guid in live_guids {
            let _ = self.inner.hw.sudo_remove(guid);
        }
        self.inner.hw.before_driver_write();
        let uninstall_res = vdisplay_driver::uninstall_driver();
        let save_res = if uninstall_res.is_ok() {
            let mut st = self.inner.state.lock().unwrap();
            st.driver_override = None;
            st.driver_probe_cache = Some((Instant::now(), DriverState::NotInstalled));
            let mut next = st.config.clone();
            next.displays.clear();
            next.save(&self.inner.config_path)
                .map(|()| {
                    st.config = next;
                })
                .context("虚拟屏驱动已卸载，但清理常驻配置失败")
        } else {
            let probed = self.inner.hw.driver_probe();
            let mut st = self.inner.state.lock().unwrap();
            st.driver_override = None;
            st.driver_probe_cache = Some((Instant::now(), probed));
            Ok(())
        };
        self.notify();
        uninstall_res?;
        save_res
    }

    pub fn shutdown(&self, keep_persistent: bool) {
        self.inner.restore_cancelled.store(true, Ordering::Release);
        self.inner.stop.store(true, Ordering::SeqCst);
        drop(self.inner.state.lock().unwrap());
        self.inner.wake.notify_all();
        if let Some(h) = self.inner.keepalive.lock().unwrap().take() {
            let _ = h.join();
        }
        let _op = self.inner.op_lock.lock().unwrap();
        let gone: Vec<GUID> = {
            let mut st = self.inner.state.lock().unwrap();
            st.desired.physical_privacy = false;
            st.desired.physical_snapshot = None;
            if keep_persistent {
                let (rm, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut st.desired.virtuals)
                    .into_iter()
                    .partition(|d| d.kind != DisplayKind::Persistent);
                st.desired.virtuals = kept;
                for d in &rm {
                    st.live.remove(&d.id);
                }
                rm.into_iter().map(|d| d.guid).collect()
            } else {
                st.live.clear();
                std::mem::take(&mut st.desired.virtuals)
                    .into_iter()
                    .map(|d| d.guid)
                    .collect()
            }
        };
        for guid in gone {
            let _ = self.inner.hw.sudo_remove(guid);
        }
    }
}

impl TargetKey {
    fn luid(self) -> LUID {
        LUID { LowPart: self.luid_low, HighPart: self.luid_high }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct RestorePlan {
    pub(super) existing: Vec<crate::proto::VdisplayMemoryEntry>,
    pub(super) to_create: Vec<(u8, crate::proto::VdisplaySpec)>,
    pub(super) skipped_due_to_limit: usize,
}

fn memory_entry_from_info(d: &VirtualDisplayInfo) -> crate::proto::VdisplayMemoryEntry {
    crate::proto::VdisplayMemoryEntry {
        id: d.id.clone(),
        spec: crate::proto::VdisplaySpec {
            width: d.width,
            height: d.height,
            hz: d.hz,
            dpi_percent: d.dpi_percent,
        },
        saved_index: None,
    }
}

#[cfg(test)]
pub(super) fn plan_remote_restore(
    displays: &[VirtualDisplayInfo],
    peer_id: &str,
    requested: &[crate::proto::VdisplaySpec],
    max_total: usize,
) -> RestorePlan {
    plan_remote_restore_with_desired(displays, &HashMap::new(), peer_id, requested, max_total)
}

pub(super) fn plan_remote_restore_with_desired(
    displays: &[VirtualDisplayInfo],
    desired_specs: &HashMap<String, DesiredSpec>,
    peer_id: &str,
    requested: &[crate::proto::VdisplaySpec],
    max_total: usize,
) -> RestorePlan {
    let mut sorted: Vec<&VirtualDisplayInfo> = displays.iter().filter(|d| d.slot != 0).collect();
    sorted.sort_by_key(|d| d.slot);
    let mut existing: Vec<_> = sorted
        .iter()
        .filter(|d| {
            d.kind == DisplayKind::Temporary
                && matches!(&d.source, DisplaySource::Remote { peer_id: o, .. } if o == peer_id)
        })
        .take(crate::proto::MAX_REMEMBERED_VDISPLAYS)
        .map(|d| (memory_entry_from_info(d), desired_specs.get(&d.id).copied()))
        .collect();
    let req = &requested[..requested.len().min(crate::proto::MAX_REMEMBERED_VDISPLAYS)];
    let mut matched = vec![false; req.len()];
    for (i, want) in req.iter().enumerate() {
        if let Some((e, _)) = existing.iter_mut().find(|(e, desired)| {
            e.saved_index.is_none()
                && (e.spec == *want
                    || desired.is_some_and(|ds| {
                        ds.width == want.width
                            && ds.height == want.height
                            && ds.hz == want.hz
                            && ds.dpi_percent == want.dpi_percent
                    }))
        }) {
            e.saved_index = Some(i as u8);
            matched[i] = true;
        }
    }
    for (i, want) in req.iter().enumerate() {
        if !matched[i]
            && let Some((e, _)) = existing.iter_mut().find(|(e, desired)| {
                e.saved_index.is_none()
                    && ((e.spec.width == want.width
                        && e.spec.height == want.height
                        && e.spec.hz == want.hz)
                        || desired.is_some_and(|ds| {
                            ds.width == want.width
                                && ds.height == want.height
                                && ds.hz == want.hz
                        }))
            })
        {
            e.saved_index = Some(i as u8);
            matched[i] = true;
        }
    }
    let free_slots = max_total.saturating_sub(displays.iter().filter(|d| d.slot != 0).count());
    let (mut to_create, mut skipped_due_to_limit) = (Vec::new(), 0);
    for (i, want) in req.iter().enumerate() {
        if !matched[i] {
            if to_create.len() < free_slots {
                to_create.push((i as u8, *want));
            } else {
                skipped_due_to_limit += 1;
            }
        }
    }
    RestorePlan {
        existing: existing.into_iter().map(|(e, _)| e).collect(),
        to_create,
        skipped_due_to_limit,
    }
}

fn next_free_persistent_slot(
    displays: &[VirtualSpec],
    saved: &[SavedPersistentDisplay],
) -> Option<u8> {
    (1..=MAX_VIRTUAL_DISPLAYS as u8)
        .find(|s| !displays.iter().any(|d| d.slot == *s) && !saved.iter().any(|d| d.slot == *s))
}

fn next_free_remote_slot(
    displays: &[VirtualSpec],
    saved: &[SavedPersistentDisplay],
) -> Option<u8> {
    next_free_persistent_slot(displays, saved)
        .or_else(|| (1..=MAX_VIRTUAL_DISPLAYS as u8).find(|s| !displays.iter().any(|d| d.slot == *s)))
}

fn next_free_peer_slot(displays: &[VirtualSpec], peer_id: &str) -> u8 {
    (0..MAX_VIRTUAL_DISPLAYS as u8)
        .find(|&idx| {
            !displays.iter().any(|d| {
                d.slot != 0
                    && d.peer_slot == idx
                    && matches!(&d.source, DisplaySource::Remote { peer_id: o, .. } if o == peer_id)
            })
        })
        .unwrap_or(0)
}
