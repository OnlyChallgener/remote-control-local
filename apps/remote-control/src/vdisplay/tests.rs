use std::{
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, atomic::AtomicBool},
};

use windows::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL,
            DISPLAYCONFIG_PATH_INFO, QDC_ALL_PATHS,
        },
        Foundation::LUID,
        Graphics::Gdi::DISPLAYCONFIG_PATH_ACTIVE,
    },
    core::GUID,
};

use super::{config::*, driver::*, manager::*, topology::*};

fn make_info(
    slot: u8,
    id: &str,
    kind: DisplayKind,
    source: DisplaySource,
    luid: LUID,
    target_id: u32,
    w: u16,
    h: u16,
    hz: u16,
    dpi: u16,
) -> VirtualDisplayInfo {
    VirtualDisplayInfo {
        slot,
        id: id.into(),
        guid: GUID::from_u128(slot as u128 + 1),
        device_name: format!(r"\\.\DISPLAY{slot}"),
        adapter_luid: luid,
        target_id,
        width: w,
        height: h,
        hz,
        dpi_percent: dpi,
        kind,
        source,
        peer_slot: slot.saturating_sub(1),
        expires_at: None,
        protected: false,
    }
}

fn test_manager(displays: Vec<VirtualDisplayInfo>) -> VirtualDisplayManager {
    let mut virtuals = Vec::new();
    let mut live = std::collections::HashMap::new();
    for d in displays {
        virtuals.push(VirtualSpec {
            slot: d.slot,
            id: d.id.clone(),
            guid: d.guid,
            mode: DesiredSpec {
                width: d.width,
                height: d.height,
                hz: d.hz,
                dpi_percent: d.dpi_percent,
            },
            kind: d.kind,
            source: d.source,
            peer_slot: d.peer_slot,
            expires_at: d.expires_at,
        });
        live.insert(
            d.id,
            LiveDisplay {
                device_name: d.device_name,
                adapter_luid: d.adapter_luid,
                target_id: d.target_id,
                observed: ObservedMode {
                    width: d.width,
                    height: d.height,
                    hz: d.hz,
                    dpi_percent: d.dpi_percent,
                },
            },
        );
    }
    VirtualDisplayManager {
        inner: Arc::new(ManagerInner {
            host_id: "test-host".into(),
            config_path: PathBuf::new(),
            hw: Arc::new(RealHw),
            op_lock: Mutex::new(()),
            state: Mutex::new(State {
                desired: DesiredTopology {
                    physical_privacy: false,
                    virtuals,
                    physical_snapshot: None,
                },
                live,
                pending_target: None,
                config: PersistentConfig::default(),
                driver_override: None,
                driver_probe_cache: None,
                drift_recheck_until: None,
                persistent_replug_attempted: std::collections::HashSet::new(),
            }),
            on_change: Mutex::new(None),
            restore_cancelled: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            wake: Condvar::new(),
            keepalive: Mutex::new(None),
        }),
    }
}

#[test]
fn equal_spec_remembered_displays_match_in_stable_slot_order() {
    let luid = LUID { LowPart: 1, HighPart: 0 };
    let peer = || DisplaySource::Remote {
        peer_id: "peer-1".into(),
        peer_name: "P1".into(),
    };
    let spec = crate::proto::VdisplaySpec {
        width: 1920,
        height: 1080,
        hz: 60,
        dpi_percent: 100,
    };
    // Intentionally pass displays unsorted to verify slot-order stability.
    let displays = vec![
        make_info(2, "disp-b", DisplayKind::Temporary, peer(), luid, 20, 1920, 1080, 60, 100),
        make_info(1, "disp-a", DisplayKind::Temporary, peer(), luid, 10, 1920, 1080, 60, 100),
    ];
    let plan = plan_remote_restore(&displays, "peer-1", &[spec, spec], MAX_VIRTUAL_DISPLAYS);
    assert_eq!(plan.existing.len(), 2);
    assert_eq!(plan.existing[0].id, "disp-a");
    assert_eq!(plan.existing[0].saved_index, Some(0));
    assert_eq!(plan.existing[1].id, "disp-b");
    assert_eq!(plan.existing[1].saved_index, Some(1));
    assert!(plan.to_create.is_empty());
}

#[test]
fn failed_gdi_name_lookup_never_drops_live_display() {
    let luid = LUID { LowPart: 7, HighPart: 0 };
    let mut raw = DISPLAYCONFIG_PATH_INFO::default();
    raw.flags = DISPLAYCONFIG_PATH_ACTIVE;
    raw.targetInfo.adapterId = luid;
    raw.targetInfo.id = 42;
    raw.targetInfo.targetAvailable = true.into();

    // Simulate source_device_name returning None: path must remain in ActivePath list.
    let active = active_paths_from_raw(&[raw], |_| None);
    assert_eq!(active.len(), 1);
    assert!(active[0].device_name.is_empty());
    assert_eq!(active[0].target_id, 42);

    let info = make_info(1, "v1", DisplayKind::Persistent, DisplaySource::Local, luid, 42, 1920, 1080, 60, 100);
    let mgr = test_manager(vec![info]);
    let live = mgr.list_live_with_paths(&active);
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].id, "v1");
    assert_eq!(live[0].device_name, r"\\.\DISPLAY1");
}

#[test]
fn device_io_control_short_buffer_rejected_and_target_id_zero_accepted() {
    let valid_zero = SudoAddOut {
        adapter_luid: LUID { LowPart: 99, HighPart: 0 },
        target_id: 0,
    };
    let ok = parse_sudo_add_out(size_of::<SudoAddOut>() as u32, valid_zero).unwrap();
    assert_eq!(ok.target_id, 0);
    assert_eq!(ok.adapter_luid.LowPart, 99);

    let err = parse_sudo_add_out((size_of::<SudoAddOut>() - 1) as u32, valid_zero).unwrap_err();
    assert!(err.to_string().contains("返回字节数不足"));
    assert!(parse_sudo_add_out(0, valid_zero).is_err());
}

#[test]
fn desired_spec_preserved_independently_of_observed_downclocked_mode() {
    let dir = std::env::temp_dir().join(format!("rc-vdisp-desired-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("vdisplays.txt");

    let desired = DesiredSpec {
        width: 2560,
        height: 1440,
        hz: 120,
        dpi_percent: 125,
    };
    let observed = ObservedMode {
        width: 2560,
        height: 1440,
        hz: 60,
        dpi_percent: 100,
    };
    let mut cfg = PersistentConfig::default();
    cfg.upsert_persistent(1, desired, &path).unwrap();

    let reloaded = PersistentConfig::load(&path);
    assert_eq!(reloaded.displays.len(), 1);
    assert_eq!(reloaded.displays[0].desired_spec(), desired);
    assert_ne!(reloaded.displays[0].hz, observed.hz);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_write_failure_returns_explicit_error_and_leaves_memory_unchanged() {
    let dir = std::env::temp_dir().join(format!("rc-vdisp-writefail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let blocker = dir.join("file-blocker");
    std::fs::write(&blocker, b"x").unwrap();
    let bad_path = blocker.join("vdisplays.txt");

    let mut cfg = PersistentConfig::default();
    let desired = DesiredSpec {
        width: 1920,
        height: 1080,
        hz: 60,
        dpi_percent: 0,
    };
    assert!(cfg.upsert_persistent(1, desired, &bad_path).is_err());
    assert!(cfg.displays.is_empty());

    let good_path = dir.join("vdisplays.txt");
    cfg.upsert_persistent(1, desired, &good_path).unwrap();
    assert_eq!(cfg.displays.len(), 1);
    assert!(cfg.remove_persistent(1, &bad_path).is_err());
    assert_eq!(cfg.displays.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn validate_spec_and_physical_output_detection() {
    assert_eq!(validate_spec(1921, 1081, 120).unwrap(), (1920, 1080, 120));
    assert!(validate_spec(1024, 768, 60).is_err());
    assert!(validate_spec(1920, 1080, 59).is_err());

    let luid = LUID { LowPart: 5, HighPart: 0 };
    let mut phys = DISPLAYCONFIG_PATH_INFO::default();
    phys.flags = DISPLAYCONFIG_PATH_ACTIVE;
    phys.targetInfo.adapterId = luid;
    phys.targetInfo.id = 1;
    phys.targetInfo.targetAvailable = true.into();
    phys.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;

    let mut virt = phys;
    virt.targetInfo.id = 2;
    virt.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL;

    let mut placeholder = phys;
    placeholder.targetInfo.id = 3;
    placeholder.targetInfo.targetAvailable = false.into();

    assert!(is_headless_placeholder_path(&placeholder));
    assert!(!is_headless_placeholder_path(&phys));
    assert!(has_physical_active_output(&[phys, virt], &[]));
    assert!(!has_physical_active_output(&[virt, placeholder], &[]));
}

#[test]
fn desired_spec_matches_when_windows_downgrades_hz() {
    let luid = LUID { LowPart: 3, HighPart: 0 };
    let peer = DisplaySource::Remote {
        peer_id: "peer-1".into(),
        peer_name: "P1".into(),
    };
    let requested = crate::proto::VdisplaySpec {
        width: 2560,
        height: 1440,
        hz: 120,
        dpi_percent: 125,
    };
    // Observed display was downgraded by Windows from 120 Hz to 60 Hz.
    let info = make_info(1, "disp-120", DisplayKind::Temporary, peer, luid, 10, 2560, 1440, 60, 125);
    let mut desired_specs = std::collections::HashMap::new();
    desired_specs.insert(
        info.id.clone(),
        DesiredSpec { width: 2560, height: 1440, hz: 120, dpi_percent: 125 },
    );

    let plan = plan_remote_restore_with_desired(&[info], &desired_specs, "peer-1", &[requested], MAX_VIRTUAL_DISPLAYS);
    assert_eq!(plan.existing.len(), 1);
    assert_eq!(plan.existing[0].id, "disp-120");
    assert_eq!(plan.existing[0].saved_index, Some(0));
    assert!(plan.to_create.is_empty());

    // Also verify owned_temporary_snapshot_matched uses desired_specs from Manager state.
    let mgr = test_manager(vec![make_info(
        1,
        "disp-120",
        DisplayKind::Temporary,
        DisplaySource::Remote { peer_id: "peer-1".into(), peer_name: "P1".into() },
        luid,
        10,
        2560,
        1440,
        60,
        125,
    )]);
    mgr.inner.state.lock().unwrap().desired.virtuals[0].mode =
        DesiredSpec { width: 2560, height: 1440, hz: 120, dpi_percent: 125 };
    let snap = mgr.owned_temporary_snapshot_matched("peer-1", &[requested]);
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0].saved_index, Some(0));
}

#[test]
fn close_by_slot_does_not_deadlock_before_reentering_close_by_id() {
    let luid = LUID { LowPart: 4, HighPart: 0 };
    let info = make_info(1, "slot-1", DisplayKind::Temporary, DisplaySource::Local, luid, 11, 1920, 1080, 60, 100);
    let mgr = test_manager(vec![info]);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // Without dropping the state lock before close_by_id_if_present, this hangs forever.
        let res = mgr.close_by_slot(1);
        let _ = tx.send(res.is_ok() || res.is_err());
    });
    assert!(rx.recv_timeout(std::time::Duration::from_secs(2)).is_ok(), "close_by_slot deadlocked");
}

mod property_tests {
    use std::{
        collections::{HashMap, HashSet},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicU32, Ordering},
        },
        time::{Duration, Instant},
    };

    use anyhow::{Result, bail};
    use windows::{
        Win32::{
            Devices::Display::{
                DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL,
                DISPLAYCONFIG_PATH_INFO, QDC_ONLY_ACTIVE_PATHS, QUERY_DISPLAY_CONFIG_FLAGS,
                SDC_SAVE_TO_DATABASE, SET_DISPLAY_CONFIG_FLAGS,
            },
            Foundation::LUID,
            Graphics::Gdi::{DISPLAYCONFIG_PATH_ACTIVE, DISPLAYCONFIG_PATH_MODE_IDX_INVALID},
        },
        core::GUID,
    };

    use super::*;
    use crate::ccd::DpiApply;

    const PHYS_LUID: LUID = LUID { LowPart: 1, HighPart: 0 };
    const VIRT_LUID: LUID = LUID { LowPart: 99, HighPart: 0 };
    const WDDM3_HIGH_BIT: u32 = 0x0400_0000;

    #[derive(Clone)]
    struct FakeTarget {
        luid: LUID,
        base_target_id: u32,
        wddm3_alias: bool,
        is_virtual: bool,
        guid: Option<GUID>,
        active: bool,
        source_id: u32,
        device_name: String,
        mode: DisplayModeInfo,
        dpi: u16,
    }

    impl FakeTarget {
        fn reported_target_id(&self) -> u32 {
            if self.wddm3_alias {
                self.base_target_id | WDDM3_HIGH_BIT
            } else {
                self.base_target_id
            }
        }
    }

    struct FakeHwState {
        targets: Vec<FakeTarget>,
        next_virt_target: u32,
        next_source_id: u32,
        /// Inject ERROR_INVALID_PARAMETER (87) once when SetDisplayConfig is called with modes.
        fail_rc87_once: bool,
        /// Simulate locked / secure desktop where SetDisplayConfig fails with ACCESS_DENIED (5).
        desktop_locked: bool,
        /// Simulate Windows dropping newly attached / switched virtual displays to 1280x720@60.
        drop_to_720p_on_topology_change: bool,
        /// Verify SDC_SAVE_TO_DATABASE is never passed when privacy isolation is applied.
        saw_save_to_db_during_privacy: bool,
        /// Track whether privacy isolation is expected (set by test harness).
        expect_no_save_to_db: bool,
        /// Inject sudo_remove failure to test rollback/state preservation.
        fail_sudo_remove: bool,
        /// Keep primary physical active after privacy SetDisplayConfig returns 0 (applied_once=true, verify fails).
        fail_verify_privacy_after_apply: bool,
        /// Return None from source_device_name for matching base_target_id.
        suppress_device_name_for: Option<u32>,
        /// Record device names passed to apply_mode.
        apply_mode_calls: Vec<String>,
        /// Simulate Windows PnP dropping a specific physical target ID on sudo_remove.
        clobber_physical_on_sudo_remove: Option<u32>,
        /// Record mode table length passed to the last successful SetDisplayConfig.
        last_applied_modes_len: usize,
        /// Simulate Windows PnP dropping physical displays and activating the new virtual on sudo_add (B2).
        drop_physicals_on_sudo_add: bool,
        /// Simulate Windows 11 rejecting WDDM 3.x virtualized target IDs (high byte != 0) with rc=87 (B4).
        reject_virtualized_target_id: bool,
        /// Simulate Windows PnP waking physical displays on sudo_add and failing SetDisplayConfig with rc=87.
        wake_physical_and_fail_sdc: bool,
        /// Mark matching base_target_id values as targetAvailable=false in build_ccd.
        unavailable_targets: Vec<u32>,
        /// Record whether any SetDisplayConfig plan included a path with targetAvailable==false.
        saw_unavailable_in_plan: bool,
        /// Inject a specific SetDisplayConfig return code when set.
        force_sdc_rc: Option<i32>,
        /// Record whether SetDisplayConfig was called with modes=None while force_sdc_rc was active.
        saw_modes_none_with_forced_rc: bool,
        /// Record GUIDs passed to sudo_remove.
        sudo_remove_calls: Vec<GUID>,
        /// Record base target IDs in each SetDisplayConfig plan.
        sdc_target_plans: Vec<Vec<u32>>,
    }

    struct FakeHw {
        st: Mutex<FakeHwState>,
        elevated: AtomicBool,
        wddm3_next: AtomicBool,
        set_calls: AtomicU32,
        ping_calls: AtomicU32,
    }

    impl FakeHw {
        fn new_with_physicals(clone_group: bool) -> Arc<Self> {
            let mut targets = vec![FakeTarget {
                luid: PHYS_LUID,
                base_target_id: 100,
                wddm3_alias: false,
                is_virtual: false,
                guid: None,
                active: true,
                source_id: 0,
                device_name: r"\\.\DISPLAY1".into(),
                mode: DisplayModeInfo { width: 2560, height: 1440, hz: 60 },
                dpi: 125,
            }];
            if clone_group {
                // Physical clone sharing source_id 0 on PHYS_LUID + a disabled physical output.
                targets.push(FakeTarget {
                    luid: PHYS_LUID,
                    base_target_id: 101,
                    wddm3_alias: false,
                    is_virtual: false,
                    guid: None,
                    active: true,
                    source_id: 0,
                    device_name: r"\\.\DISPLAY1".into(),
                    mode: DisplayModeInfo { width: 2560, height: 1440, hz: 60 },
                    dpi: 125,
                });
                targets.push(FakeTarget {
                    luid: PHYS_LUID,
                    base_target_id: 102,
                    wddm3_alias: false,
                    is_virtual: false,
                    guid: None,
                    active: false,
                    source_id: 1,
                    device_name: r"\\.\DISPLAY2".into(),
                    mode: DisplayModeInfo { width: 1920, height: 1080, hz: 60 },
                    dpi: 100,
                });
            }
            Arc::new(Self {
                st: Mutex::new(FakeHwState {
                    targets,
                    next_virt_target: 10,
                    next_source_id: 10,
                    fail_rc87_once: false,
                    desktop_locked: false,
                    drop_to_720p_on_topology_change: true,
                    saw_save_to_db_during_privacy: false,
                    expect_no_save_to_db: false,
                    fail_sudo_remove: false,
                    fail_verify_privacy_after_apply: false,
                    suppress_device_name_for: None,
                    apply_mode_calls: Vec::new(),
                    clobber_physical_on_sudo_remove: None,
                    last_applied_modes_len: 0,
                    drop_physicals_on_sudo_add: false,
                    reject_virtualized_target_id: false,
                    wake_physical_and_fail_sdc: false,
                    unavailable_targets: Vec::new(),
                    saw_unavailable_in_plan: false,
                    force_sdc_rc: None,
                    saw_modes_none_with_forced_rc: false,
                    sudo_remove_calls: Vec::new(),
                    sdc_target_plans: Vec::new(),
                }),
                elevated: AtomicBool::new(true),
                wddm3_next: AtomicBool::new(false),
                set_calls: AtomicU32::new(0),
                ping_calls: AtomicU32::new(0),
            })
        }

        fn build_ccd(st: &FakeHwState, active_only: bool) -> (Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>) {
            let mut paths = Vec::new();
            let mut modes = Vec::new();
            let mut source_mode_idx: HashMap<(u32, i32, u32), u32> = HashMap::new();
            let mut x_cursor = 0i32;

            for t in &st.targets {
                if active_only && !t.active {
                    continue;
                }
                let mut p = DISPLAYCONFIG_PATH_INFO::default();
                p.flags = if t.active { DISPLAYCONFIG_PATH_ACTIVE } else { 0 };
                p.sourceInfo.adapterId = t.luid;
                p.sourceInfo.id = t.source_id;
                p.targetInfo.adapterId = t.luid;
                p.targetInfo.id = t.reported_target_id();
                p.targetInfo.targetAvailable = (!st.unavailable_targets.contains(&t.base_target_id)).into();
                p.targetInfo.outputTechnology = if t.is_virtual {
                    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL
                } else {
                    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI
                };
                if t.active {
                    let key = (t.luid.LowPart, t.luid.HighPart, t.source_id);
                    let s_idx = *source_mode_idx.entry(key).or_insert_with(|| {
                        let idx = modes.len() as u32;
                        let mut m = DISPLAYCONFIG_MODE_INFO::default();
                        m.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
                        m.adapterId = t.luid;
                        m.id = t.source_id;
                        m.Anonymous.sourceMode.width = t.mode.width;
                        m.Anonymous.sourceMode.height = t.mode.height;
                        m.Anonymous.sourceMode.position.x = x_cursor;
                        m.Anonymous.sourceMode.position.y = 0;
                        x_cursor += t.mode.width as i32;
                        modes.push(m);
                        idx
                    });
                    p.sourceInfo.Anonymous.modeInfoIdx = s_idx;
                    p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                } else {
                    p.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                    p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                }
                paths.push(p);
            }
            (paths, modes)
        }
    }

    impl VdisplayHw for FakeHw {
        fn driver_probe(&self) -> DriverState {
            DriverState::Installed
        }
        fn is_elevated(&self) -> bool {
            self.elevated.load(Ordering::Relaxed)
        }
        fn before_driver_write(&self) {}
        fn sudo_ping(&self) -> Result<()> {
            self.ping_calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        fn sudo_add(&self, spec: DesiredSpec, guid: GUID) -> Result<SudoAddOut> {
            let mut st = self.st.lock().unwrap();
            if let Some(existing) = st.targets.iter().find(|t| t.guid == Some(guid)) {
                return Ok(SudoAddOut {
                    adapter_luid: existing.luid,
                    target_id: existing.base_target_id,
                });
            }
            let tid = st.next_virt_target;
            st.next_virt_target += 1;
            let sid = st.next_source_id;
            st.next_source_id += 1;
            let wddm3 = self.wddm3_next.load(Ordering::Relaxed);
            // Simulate Windows initially enumerating a newly created SudoVDA target at 1280x720@60 (Bug-1).
            let init_mode = if st.drop_to_720p_on_topology_change {
                DisplayModeInfo { width: 1280, height: 720, hz: 60 }
            } else {
                DisplayModeInfo { width: spec.width as u32, height: spec.height as u32, hz: spec.hz as u32 }
            };
            let auto_active = st.drop_physicals_on_sudo_add;
            if st.drop_physicals_on_sudo_add {
                for t in &mut st.targets {
                    if !t.is_virtual {
                        t.active = false;
                    }
                }
            }
            if st.wake_physical_and_fail_sdc {
                for t in &mut st.targets {
                    if !t.is_virtual {
                        t.active = true;
                    }
                }
            }
            st.targets.push(FakeTarget {
                luid: VIRT_LUID,
                base_target_id: tid,
                wddm3_alias: wddm3,
                is_virtual: true,
                guid: Some(guid),
                active: auto_active,
                source_id: sid,
                device_name: format!(r"\\.\DISPLAY_V{tid}"),
                mode: init_mode,
                dpi: 100,
            });
            Ok(SudoAddOut {
                adapter_luid: VIRT_LUID,
                target_id: tid,
            })
        }
        fn sudo_remove(&self, guid: GUID) -> Result<()> {
            let mut st = self.st.lock().unwrap();
            if st.fail_sudo_remove {
                bail!("injected sudo_remove failure");
            }
            st.sudo_remove_calls.push(guid);
            st.targets.retain(|t| t.guid != Some(guid));
            if let Some(tid) = st.clobber_physical_on_sudo_remove {
                for t in &mut st.targets {
                    if !t.is_virtual && t.base_target_id == tid {
                        t.active = false;
                    }
                }
            }
            Ok(())
        }
        fn query_config(
            &self,
            flags: QUERY_DISPLAY_CONFIG_FLAGS,
        ) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
            let st = self.st.lock().unwrap();
            let active_only = flags == QDC_ONLY_ACTIVE_PATHS;
            Ok(Self::build_ccd(&st, active_only))
        }
        fn set_display_config(
            &self,
            paths: Option<&[DISPLAYCONFIG_PATH_INFO]>,
            modes: Option<&[DISPLAYCONFIG_MODE_INFO]>,
            flags: SET_DISPLAY_CONFIG_FLAGS,
        ) -> i32 {
            self.set_calls.fetch_add(1, Ordering::Relaxed);
            let mut st = self.st.lock().unwrap();
            if st.desktop_locked {
                return 5; // ERROR_ACCESS_DENIED
            }
            if st.expect_no_save_to_db && (flags.0 & SDC_SAVE_TO_DATABASE.0) != 0 {
                st.saw_save_to_db_during_privacy = true;
            }
            if paths.is_some_and(|ps| ps.iter().any(|p| !p.targetInfo.targetAvailable.as_bool())) {
                st.saw_unavailable_in_plan = true;
            }
            if let Some(rc) = st.force_sdc_rc {
                if modes.is_none() {
                    st.saw_modes_none_with_forced_rc = true;
                }
                return rc;
            }
            if st.wake_physical_and_fail_sdc {
                return 87;
            }
            if st.reject_virtualized_target_id
                && paths.is_some_and(|ps| ps.iter().any(|p| (p.targetInfo.id & 0xFF00_0000) != 0))
            {
                return 87;
            }
            if st.fail_rc87_once && modes.is_some() {
                st.fail_rc87_once = false;
                return 87; // ERROR_INVALID_PARAMETER
            }
            let drop_720p = st.drop_to_720p_on_topology_change;
            let leak_primary = st.fail_verify_privacy_after_apply;
            st.last_applied_modes_len = modes.map_or(0, |m| m.len());
            if let Some(paths) = paths {
                st.sdc_target_plans
                    .push(paths.iter().map(|p| p.targetInfo.id & 0xFFFF).collect());
                for t in &mut st.targets {
                    let matched = paths.iter().find(|p| {
                        (p.flags & DISPLAYCONFIG_PATH_ACTIVE) != 0
                            && crate::ccd::same_luid(p.targetInfo.adapterId, t.luid)
                            && (p.targetInfo.id == t.reported_target_id()
                                || (p.targetInfo.id & 0xFFFF) == (t.base_target_id & 0xFFFF))
                    });
                    if let Some(p) = matched {
                        let was_active = t.active;
                        t.active = true;
                        t.source_id = p.sourceInfo.id;
                        // Simulate Windows dropping virtual display resolution to 1280x720 on topology change (Bug-1/Bug-2).
                        if t.is_virtual && drop_720p && (!was_active || modes.is_none()) {
                            t.mode = DisplayModeInfo { width: 1280, height: 720, hz: 60 };
                        }
                    } else if leak_primary && !t.is_virtual && t.base_target_id == 100 {
                        t.active = true;
                    } else {
                        t.active = false;
                    }
                }
            } else {
                // Topology fallback (SDC_TOPOLOGY_INTERNAL / EXTEND): re-enable primary physical.
                for t in &mut st.targets {
                    if !t.is_virtual && t.base_target_id == 100 {
                        t.active = true;
                    }
                }
            }
            0
        }
        fn source_device_name(&self, path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
            let st = self.st.lock().unwrap();
            let t = st.targets.iter().find(|t| {
                crate::ccd::same_luid(t.luid, path.sourceInfo.adapterId)
                    && t.source_id == path.sourceInfo.id
            })?;
            if st.suppress_device_name_for == Some(t.base_target_id) {
                return None;
            }
            Some(t.device_name.clone())
        }
        fn target_device_path(&self, adapter: LUID, target: u32) -> Option<String> {
            let st = self.st.lock().unwrap();
            st.targets
                .iter()
                .find(|t| {
                    crate::ccd::same_luid(t.luid, adapter)
                        && (t.reported_target_id() == target || t.base_target_id == target)
                })
                .map(|t| format!(r"\\?\DISPLAY#MOCK#{}#{}", t.luid.LowPart, t.base_target_id))
        }
        fn query_mode(&self, device_name: &str) -> Option<DisplayModeInfo> {
            let st = self.st.lock().unwrap();
            st.targets
                .iter()
                .find(|t| t.active && t.device_name.eq_ignore_ascii_case(device_name))
                .map(|t| t.mode)
        }
        fn apply_mode(&self, device_name: &str, w: u32, h: u32, hz: u32, _persist: bool) -> Result<()> {
            let mut st = self.st.lock().unwrap();
            st.apply_mode_calls.push(device_name.to_string());
            let Some(t) = st
                .targets
                .iter_mut()
                .find(|t| t.active && t.device_name.eq_ignore_ascii_case(device_name))
            else {
                bail!("device {device_name} not active");
            };
            t.mode = DisplayModeInfo { width: w, height: h, hz };
            Ok(())
        }
        fn query_dpi(&self, adapter: LUID, source_id: u32) -> Option<u16> {
            let st = self.st.lock().unwrap();
            st.targets
                .iter()
                .find(|t| {
                    t.active
                        && crate::ccd::same_luid(t.luid, adapter)
                        && t.source_id == source_id
                })
                .map(|t| t.dpi)
        }
        fn apply_dpi(&self, adapter: LUID, source_id: u32, percent: u16) -> DpiApply {
            let mut st = self.st.lock().unwrap();
            if let Some(t) = st.targets.iter_mut().find(|t| {
                t.active && crate::ccd::same_luid(t.luid, adapter) && t.source_id == source_id
            }) {
                t.dpi = percent;
                DpiApply::Applied
            } else {
                DpiApply::Failed
            }
        }
        fn sleep(&self, _d: Duration) {}
    }

    fn make_fake_manager(hw: Arc<FakeHw>, name: &str) -> (VirtualDisplayManager, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rc-vdisp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("vdisplays.txt");
        let mgr = VirtualDisplayManager::with_hw(
            "test-host".into(),
            cfg_path,
            PersistentConfig::default(),
            None,
            hw,
        );
        (mgr, dir)
    }

    fn assert_invariants(
        step: usize,
        mgr: &VirtualDisplayManager,
        hw: &FakeHw,
        converged: bool,
    ) {
        let (desired, live_map, list) = {
            let s = mgr.inner.state.lock().unwrap();
            (s.desired.clone(), s.live.clone(), s.list_infos())
        };
        let hw_st = hw.st.lock().unwrap();

        // Invariant 1: Slot & limit rules.
        let normal_count = desired.virtuals.iter().filter(|v| v.slot != 0).count();
        assert!(
            normal_count <= MAX_VIRTUAL_DISPLAYS,
            "step {step}: normal_count {normal_count} > {MAX_VIRTUAL_DISPLAYS}"
        );
        let mut seen_slots = HashSet::new();
        for v in &desired.virtuals {
            assert!(seen_slots.insert(v.slot), "step {step}: duplicate slot {}", v.slot);
            if v.slot == 0 {
                assert!(
                    desired.physical_privacy,
                    "step {step}: slot 0 present while physical_privacy=false"
                );
            }
        }

        // Invariant 2: Derived protection matches exactly (physical_privacy && len == 1).
        for info in &list {
            let expect_prot = desired.physical_privacy && desired.virtuals.len() == 1;
            assert_eq!(
                info.protected, expect_prot,
                "step {step}: protected mismatch for {}",
                info.id
            );
        }

        // Invariant 3: Never pass SDC_SAVE_TO_DATABASE during privacy; when converged in privacy, zero physical active outputs & distinct virtual sources.
        assert!(
            !hw_st.saw_save_to_db_during_privacy,
            "step {step}: SDC_SAVE_TO_DATABASE used during physical privacy"
        );
        if converged && desired.physical_privacy {
            let active_phys: Vec<_> = hw_st
                .targets
                .iter()
                .filter(|t| t.active && !t.is_virtual)
                .collect();
            assert!(
                active_phys.is_empty(),
                "step {step}: physical output leaked during privacy"
            );
            let active_virts: Vec<_> = hw_st
                .targets
                .iter()
                .filter(|t| t.active && t.is_virtual)
                .collect();
            let distinct_sources: HashSet<_> = active_virts.iter().map(|t| t.source_id).collect();
            assert_eq!(
                distinct_sources.len(),
                active_virts.len(),
                "step {step}: cloned virtual sources during privacy"
            );
        }

        // Invariant 4: Memory <-> Hardware consistency.
        let hw_guids: HashSet<GUID> = hw_st
            .targets
            .iter()
            .filter_map(|t| if t.is_virtual { t.guid } else { None })
            .collect();
        for v in &desired.virtuals {
            if live_map.contains_key(&v.id) {
                assert!(
                    hw_guids.contains(&v.guid),
                    "step {step}: live display {} missing from FakeHw",
                    v.id
                );
            }
        }
        if converged && desired.virtuals.is_empty() {
            assert!(
                hw_guids.is_empty(),
                "step {step}: orphan SudoVDA virtual displays left in FakeHw"
            );
        }

        // Invariant 5: Full mode calibration (no 1280x720 drop or cross-display mix-up).
        if converged {
            for v in &desired.virtuals {
                let hw_t = hw_st
                    .targets
                    .iter()
                    .find(|t| t.guid == Some(v.guid))
                    .unwrap_or_else(|| panic!("step {step}: desired virtual {} missing in hw", v.id));
                assert!(hw_t.active, "step {step}: desired virtual {} inactive in hw", v.id);
                assert_eq!(
                    (hw_t.mode.width as u16, hw_t.mode.height as u16, hw_t.mode.hz as u16),
                    (v.mode.width, v.mode.height, v.mode.hz),
                    "step {step}: mode drift on {} (got {:?}, want {:?})",
                    v.id,
                    hw_t.mode,
                    v.mode
                );
            }
        }
    }

    #[test]
    fn property_test_1000_steps_desired_topology_invariants() {
        let hw = FakeHw::new_with_physicals(true);
        let (mgr, dir) = make_fake_manager(hw.clone(), "prop1000");

        let mut seed: u64 = 0xDEAD_BEEF_CAFE_1234;
        let mut next_u64 = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let specs = [
            DesiredSpec { width: 1920, height: 1080, hz: 60, dpi_percent: 100 },
            DesiredSpec { width: 2560, height: 1440, hz: 120, dpi_percent: 125 },
            DesiredSpec { width: 2560, height: 1600, hz: 60, dpi_percent: 150 },
            DesiredSpec { width: 3840, height: 2160, hz: 60, dpi_percent: 175 },
        ];
        let peers = ["peer-A", "peer-B"];

        for step in 0..1000 {
            let r = next_u64();
            // Fault injection knobs.
            hw.wddm3_next.store((r & 1) == 0, Ordering::Relaxed);
            if r % 19 == 0 {
                hw.st.lock().unwrap().fail_rc87_once = true;
            }
            let locked = r % 29 == 0;
            hw.st.lock().unwrap().desktop_locked = locked;

            let op = (r >> 8) % 10;
            let peer = peers[((r >> 16) as usize) % peers.len()];
            let spec = specs[((r >> 20) as usize) % specs.len()];

            match op {
                0 => {
                    // Add remote temporary virtual display.
                    let _ = mgr.add_remote(peer, peer, DisplayKind::Temporary, spec.width, spec.height, spec.hz, spec.dpi_percent);
                }
                1 => {
                    // Add local persistent virtual display.
                    let _ = mgr.add_persistent(spec.width, spec.height, spec.hz);
                }
                2 => {
                    // Close an existing virtual display (including testing protected rejection).
                    let list = mgr.list();
                    if !list.is_empty() {
                        let victim = &list[((r >> 24) as usize) % list.len()];
                        let res = mgr.close_by_id_if_present(&victim.id);
                        if victim.protected {
                            assert!(res.is_err(), "step {step}: closing protected display {} must fail", victim.id);
                        }
                    }
                }
                3 => {
                    // Enable physical privacy.
                    hw.st.lock().unwrap().expect_no_save_to_db = true;
                    let _ = mgr.set_physical_privacy(true, peer, peer, spec);
                }
                4 => {
                    // Disable physical privacy.
                    let _ = mgr.set_physical_privacy(false, peer, peer, spec);
                    hw.st.lock().unwrap().expect_no_save_to_db = mgr.is_physical_privacy_active();
                }
                5 => {
                    // Disconnect peer -> starts grace timer; sometimes immediately expire to test cleanup.
                    mgr.on_peer_disconnected(peer, &[]);
                    if (r >> 28) % 2 == 0 {
                        let past = Instant::now() - Duration::from_secs(1);
                        let mut s = mgr.inner.state.lock().unwrap();
                        for v in &mut s.desired.virtuals {
                            if v.expires_at.is_some() {
                                v.expires_at = Some(past);
                            }
                        }
                        drop(s);
                        let _ = mgr.cleanup_expired();
                    }
                }
                6 => {
                    // Reconnect peer (cancels grace timer).
                    mgr.on_peer_connected(peer);
                }
                7 => {
                    // Remembered display restore (batch apply).
                    let proto_specs = vec![
                        crate::proto::VdisplaySpec { width: spec.width, height: spec.height, hz: spec.hz, dpi_percent: spec.dpi_percent },
                    ];
                    let _ = mgr.restore_remote_displays(peer, peer, &proto_specs, || false);
                }
                8 => {
                    // Physical display wakeup bounce during privacy -> reconcile should re-isolate.
                    if mgr.is_physical_privacy_active() {
                        hw.st.lock().unwrap().targets[0].active = true;
                    }
                    let _ = mgr.reconcile();
                }
                _ => {
                    // Close by slot.
                    let slot = (((r >> 24) % 4) + 1) as u8;
                    let _ = mgr.close_by_slot(slot);
                }
            }

            // If desktop was locked during this step, unlock and reconcile to verify recovery.
            let converged = if locked {
                hw.st.lock().unwrap().desktop_locked = false;
                mgr.reconcile().is_ok()
            } else {
                // If an injected bounce wasn't cleared or op failed harmlessly, check convergence.
                !hw.st.lock().unwrap().targets.iter().any(|t| t.active && !t.is_virtual && mgr.is_physical_privacy_active())
            };

            assert_invariants(step, &mgr, &hw, converged);
        }

        // Final cleanup: exit privacy and close all virtual displays -> zero leftovers, physical clone restored.
        hw.st.lock().unwrap().desktop_locked = false;
        hw.st.lock().unwrap().expect_no_save_to_db = false;
        let _ = mgr.set_physical_privacy(false, "peer-A", "peer-A", specs[0]);
        for d in mgr.list() {
            let _ = mgr.close_by_id_if_present(&d.id);
        }
        assert_invariants(1000, &mgr, &hw, true);
        let st = hw.st.lock().unwrap();
        assert!(st.targets.iter().filter(|t| !t.is_virtual && t.active).count() >= 1, "physical display must be active after cleanup");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bug1_bug2_bug3_regression_virtual_displays_preserve_modes_across_privacy_and_middle_delete() {
        let hw = FakeHw::new_with_physicals(true);
        let (mgr, dir) = make_fake_manager(hw.clone(), "bugs123");

        // Bug-1 & Bug-3: Create 2 virtual displays with distinct modes, then toggle physical privacy twice.
        let v1 = mgr.add_remote("p1", "P1", DisplayKind::Temporary, 1920, 1080, 60, 100).unwrap();
        let v2 = mgr.add_remote("p1", "P1", DisplayKind::Temporary, 2560, 1440, 120, 125).unwrap();
        assert_invariants(1, &mgr, &hw, true);

        // Enable physical privacy: must reuse both v1 and v2 (no slot 0 added, neither kicked out).
        mgr.set_physical_privacy(true, "p1", "P1", DesiredSpec::default()).unwrap();
        let live = mgr.list();
        assert_eq!(live.len(), 2);
        assert!(live.iter().all(|d| d.slot != 0 && !d.protected));
        assert_invariants(2, &mgr, &hw, true);

        // Add v3 under privacy, then delete middle display v2 (Bug-2): v1 and v3 keep their exact resolutions.
        let v3 = mgr.add_remote("p1", "P1", DisplayKind::Temporary, 2560, 1600, 60, 150).unwrap();
        mgr.close_by_id_if_present(&v2.id).unwrap();
        assert_invariants(3, &mgr, &hw, true);
        let after_del = mgr.list();
        assert_eq!(after_del.len(), 2);
        let d1 = after_del.iter().find(|d| d.id == v1.id).unwrap();
        let d3 = after_del.iter().find(|d| d.id == v3.id).unwrap();
        assert_eq!((d1.width, d1.height, d1.hz), (1920, 1080, 60));
        assert_eq!((d3.width, d3.height, d3.hz), (2560, 1600, 60));

        // Disable physical privacy: v1 & v3 remain intact, physical clone group restored, disabled physical stays off.
        mgr.set_physical_privacy(false, "p1", "P1", DesiredSpec::default()).unwrap();
        assert_eq!(mgr.list().len(), 2);
        assert_invariants(4, &mgr, &hw, true);
        {
            let st = hw.st.lock().unwrap();
            assert!(st.targets[0].active && st.targets[1].active, "physical clone group must be restored");
            assert!(!st.targets[2].active, "disabled physical monitor must remain disabled");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r01_01_and_04_exit_privacy_failures_keep_snapshot_and_restore_uses_modes() {
        let hw = FakeHw::new_with_physicals(true);
        let (mgr, dir) = make_fake_manager(hw.clone(), "r01_01_04");

        mgr.set_physical_privacy(true, "p1", "P1", DesiredSpec::default()).unwrap();
        assert!(mgr.is_physical_privacy_active());
        assert!(mgr.inner.state.lock().unwrap().desired.physical_snapshot.is_some());

        // sudo_remove failure must NOT commit physical_privacy=false or drop physical_snapshot.
        hw.st.lock().unwrap().fail_sudo_remove = true;
        assert!(mgr.set_physical_privacy(false, "p1", "P1", DesiredSpec::default()).is_err());
        assert!(mgr.is_physical_privacy_active());
        assert!(mgr.inner.state.lock().unwrap().desired.physical_snapshot.is_some());

        // CCD restore failure (locked desktop) after sudo_remove must also retain privacy+snapshot.
        {
            let mut st = hw.st.lock().unwrap();
            st.fail_sudo_remove = false;
            st.desktop_locked = true;
        }
        assert!(mgr.set_physical_privacy(false, "p1", "P1", DesiredSpec::default()).is_err());
        assert!(mgr.is_physical_privacy_active());
        assert!(mgr.inner.state.lock().unwrap().desired.physical_snapshot.is_some());

        // Even if one physical monitor wakes up, the second snapped physical must still be restored using snapshot modes.
        {
            let mut st = hw.st.lock().unwrap();
            st.desktop_locked = false;
            st.targets[0].active = true;
            st.targets[1].active = false;
            st.last_applied_modes_len = 0;
        }
        mgr.set_physical_privacy(false, "p1", "P1", DesiredSpec::default()).unwrap();
        assert!(!mgr.is_physical_privacy_active());
        assert!(mgr.inner.state.lock().unwrap().desired.physical_snapshot.is_none());
        {
            let st = hw.st.lock().unwrap();
            assert!(st.targets[0].active && st.targets[1].active);
            assert!(st.last_applied_modes_len > 0, "snapshot modes must be passed to SetDisplayConfig");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r01_02_privacy_ccd_verify_failure_retains_snapshot_for_recovery() {
        let hw = FakeHw::new_with_physicals(true);
        let (mgr, dir) = make_fake_manager(hw.clone(), "r01_02");

        hw.st.lock().unwrap().fail_verify_privacy_after_apply = true;
        assert!(mgr.set_physical_privacy(true, "p1", "P1", DesiredSpec::default()).is_err());
        assert!(mgr.is_physical_privacy_active());
        assert!(mgr.inner.state.lock().unwrap().desired.physical_snapshot.is_some());
        assert!(!hw.st.lock().unwrap().targets[1].active);

        hw.st.lock().unwrap().fail_verify_privacy_after_apply = false;
        mgr.set_physical_privacy(false, "p1", "P1", DesiredSpec::default()).unwrap();
        assert!(!mgr.is_physical_privacy_active());
        assert!(mgr.inner.state.lock().unwrap().desired.physical_snapshot.is_none());
        {
            let st = hw.st.lock().unwrap();
            assert!(st.targets[0].active && st.targets[1].active);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r01_05_and_06_keepalive_nonblocking_ping_and_persistent_reconcile() {
        let hw = FakeHw::new_with_physicals(false);
        let (mgr, dir) = make_fake_manager(hw.clone(), "r01_05_06");

        let v = mgr.add_persistent(1920, 1080, 60).unwrap();
        hw.ping_calls.store(0, Ordering::Relaxed);

        // Hold op_lock while keepalive runs: sudo_ping must still fire and try_cleanup_expired must not block.
        let op = mgr.inner.op_lock.lock().unwrap();
        mgr.start_keepalive().unwrap();
        assert_eq!(mgr.try_cleanup_expired(), 0);
        let deadline = Instant::now() + Duration::from_secs(2);
        while hw.ping_calls.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(hw.ping_calls.load(Ordering::Relaxed) >= 1, "keepalive must ping while op_lock is held");
        drop(op);

        // Simulate driver dropping the persistent display: keepalive helper must reconcile and recreate it.
        hw.st.lock().unwrap().targets.retain(|t| !t.is_virtual);
        assert!(mgr.try_reconcile_missing_persistent());
        assert!(hw.st.lock().unwrap().targets.iter().any(|t| t.guid == Some(v.guid) && t.active));

        mgr.shutdown(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r01_07_calibrate_skips_mode_write_when_device_name_unresolved() {
        let hw = FakeHw::new_with_physicals(false);
        let (mgr, dir) = make_fake_manager(hw.clone(), "r01_07");

        let v = mgr.add_remote("p1", "P1", DisplayKind::Temporary, 1920, 1080, 60, 100).unwrap();
        {
            let mut st = hw.st.lock().unwrap();
            st.suppress_device_name_for = Some(v.target_id & 0xFFFF);
            st.apply_mode_calls.clear();
        }
        mgr.reconcile().unwrap();
        assert!(
            hw.st.lock().unwrap().apply_mode_calls.is_empty(),
            "calibrate_all_virtuals must not write mode to stale device_name"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r02_f08_privacy_target_display_id_vs_protected_display_id() {
        let hw = FakeHw::new_with_physicals(false);
        let (mgr, dir) = make_fake_manager(hw.clone(), "r02_f08");

        assert_eq!(mgr.protected_display_id(), None);
        assert_eq!(mgr.privacy_target_display_id(), None);

        // Privacy with auto slot 0 + second virtual display: protected becomes None, privacy_target prefers slot 0.
        let slot0_id = mgr.set_physical_privacy(true, "p1", "P1", DesiredSpec::default()).unwrap().unwrap();
        assert_eq!(mgr.protected_display_id().as_deref(), Some(slot0_id.as_str()));
        assert_eq!(mgr.privacy_target_display_id().as_deref(), Some(slot0_id.as_str()));

        let _v1 = mgr.add_remote("p1", "P1", DisplayKind::Temporary, 1920, 1080, 60, 100).unwrap();
        assert_eq!(mgr.protected_display_id(), None);
        assert_eq!(mgr.privacy_target_display_id().as_deref(), Some(slot0_id.as_str()));

        // Exit privacy, create 2 normal virtuals, re-enter privacy (no slot 0): privacy_target returns first virtual.
        mgr.set_physical_privacy(false, "p1", "P1", DesiredSpec::default()).unwrap();
        let v2 = mgr.add_remote("p1", "P1", DisplayKind::Temporary, 2560, 1440, 60, 100).unwrap();
        let expected_first = mgr.list()[0].id.clone();
        mgr.set_physical_privacy(true, "p1", "P1", DesiredSpec::default()).unwrap();
        assert_eq!(mgr.protected_display_id(), None);
        assert_eq!(mgr.privacy_target_display_id().as_deref(), Some(expected_first.as_str()));
        let _ = v2;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn b2_normal_restore_recovers_physical_dropped_during_sudo_add() {
        let hw = FakeHw::new_with_physicals(false);
        hw.st.lock().unwrap().drop_physicals_on_sudo_add = true;
        let (mgr, dir) = make_fake_manager(hw.clone(), "b2_restore_phys");

        let specs = [
            crate::proto::VdisplaySpec { width: 1920, height: 1080, hz: 60, dpi_percent: 100 },
            crate::proto::VdisplaySpec { width: 1600, height: 900, hz: 60, dpi_percent: 100 },
        ];
        let out = mgr.restore_remote_displays("p1", "P1", &specs, || false);
        assert!(out.error.is_none(), "unexpected error: {:?}", out.error);
        assert_eq!(out.snapshot.len(), 2);

        let st = hw.st.lock().unwrap();
        assert!(
            st.targets.iter().any(|t| !t.is_virtual && t.active),
            "physical display dropped during sudo_add must be restored"
        );
        assert_eq!(
            st.targets.iter().filter(|t| t.is_virtual && t.active).count(),
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn b4a_privacy_with_restore_reuses_remembered_without_slot0() {
        let hw = FakeHw::new_with_physicals(false);
        let (mgr, dir) = make_fake_manager(hw.clone(), "b4a_privacy_restore");

        let specs = [
            crate::proto::VdisplaySpec { width: 1920, height: 1080, hz: 60, dpi_percent: 100 },
            crate::proto::VdisplaySpec { width: 1600, height: 900, hz: 60, dpi_percent: 100 },
        ];
        let primary_id = mgr
            .set_physical_privacy_with_restore(true, "p1", "P1", DesiredSpec::default(), &specs)
            .unwrap()
            .unwrap();
        let list = mgr.list();
        assert_eq!(list.len(), 2, "must create only the 2 remembered displays, no slot 0");
        assert!(list.iter().all(|d| d.slot != 0 && d.kind == DisplayKind::Temporary));
        assert_eq!(primary_id, list[0].id);

        // Physical display is off; both remembered virtuals are active.
        {
            let st = hw.st.lock().unwrap();
            assert!(st.targets.iter().all(|t| t.is_virtual || !t.active));
            assert_eq!(st.targets.iter().filter(|t| t.is_virtual && t.active).count(), 2);
        }

        // Subsequent restore_remote_displays must reuse both displays without any SetDisplayConfig.
        let calls_before = hw.set_calls.load(Ordering::Relaxed);
        let out = mgr.restore_remote_displays("p1", "P1", &specs, || false);
        assert!(out.error.is_none());
        assert_eq!(out.snapshot.len(), 2);
        assert_eq!(out.snapshot[0].saved_index, Some(0));
        assert_eq!(out.snapshot[1].saved_index, Some(1));
        assert_eq!(hw.set_calls.load(Ordering::Relaxed), calls_before);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn b4b_privacy_ccd_normalizes_wddm3_target_id_and_preserves_privacy_on_failure() {
        let hw = FakeHw::new_with_physicals(false);
        hw.wddm3_next.store(true, Ordering::Relaxed);
        hw.st.lock().unwrap().reject_virtualized_target_id = true;
        let (mgr, dir) = make_fake_manager(hw.clone(), "b4b_wddm3_privacy");

        let specs = [
            crate::proto::VdisplaySpec { width: 1920, height: 1080, hz: 60, dpi_percent: 100 },
            crate::proto::VdisplaySpec { width: 1600, height: 900, hz: 60, dpi_percent: 100 },
        ];
        mgr.set_physical_privacy_with_restore(true, "p1", "P1", DesiredSpec::default(), &specs)
            .unwrap();
        assert!(mgr.is_physical_privacy_active());

        // If a subsequent add fails during privacy and Windows PnP woke the physical display,
        // rollback must keep physical_privacy=true instead of silently dropping it.
        hw.st.lock().unwrap().wake_physical_and_fail_sdc = true;
        assert!(mgr.add_remote("p1", "P1", DisplayKind::Temporary, 1280, 720, 60, 100).is_err());
        assert!(mgr.is_physical_privacy_active());
        assert_eq!(mgr.list().len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keepalive_calibrates_drifted_virtuals_without_ccd_or_touching_physical_clone() {
        let hw = FakeHw::new_with_physicals(true);
        let (mgr, dir) = make_fake_manager(hw.clone(), "keepalive_drift");

        let pers = mgr.add_persistent(2560, 1440, 60).unwrap();
        let temp_keep = mgr
            .add_remote("p1", "P1", DisplayKind::Temporary, 1920, 1080, 120, 125)
            .unwrap();
        let temp_drop = mgr
            .add_remote("p1", "P1", DisplayKind::Temporary, 1600, 900, 60, 100)
            .unwrap();

        // Removing a virtual display schedules the short fast-recheck window.
        mgr.close_by_id_if_present(&temp_drop.id).unwrap();
        assert!(mgr.inner.state.lock().unwrap().drift_recheck_until.is_some());

        // Simulate Windows PnP asynchronously knocking both remaining virtuals (Persistent + Temporary)
        // down to 1280x720@60 and resetting DPI to 100.
        {
            let mut st = hw.st.lock().unwrap();
            for t in &mut st.targets {
                if t.is_virtual && t.active {
                    t.mode = DisplayModeInfo { width: 1280, height: 720, hz: 60 };
                    t.dpi = 100;
                }
            }
        }

        let ccd_calls_before = hw.set_calls.load(Ordering::Relaxed);
        let apply_calls_before = hw.st.lock().unwrap().apply_mode_calls.len();

        // Must skip non-blockingly while op_lock is held.
        let op = mgr.inner.op_lock.lock().unwrap();
        assert!(!mgr.try_calibrate_drifted_virtuals());
        drop(op);

        // Start keepalive: fast-recheck pulls both displays back automatically with zero CCD writes.
        mgr.start_keepalive().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let st = hw.st.lock().unwrap();
            let pers_ok = st.targets.iter().any(|t| {
                t.guid == Some(pers.guid)
                    && t.mode == DisplayModeInfo { width: 2560, height: 1440, hz: 60 }
            });
            let temp_ok = st.targets.iter().any(|t| {
                t.guid == Some(temp_keep.guid)
                    && t.mode == DisplayModeInfo { width: 1920, height: 1080, hz: 120 }
                    && t.dpi == 125
            });
            if pers_ok && temp_ok {
                break;
            }
            drop(st);
            std::thread::sleep(Duration::from_millis(20));
        }

        assert_eq!(
            hw.set_calls.load(Ordering::Relaxed),
            ccd_calls_before,
            "mode/DPI drift calibration must never issue SetDisplayConfig"
        );
        {
            let st = hw.st.lock().unwrap();
            assert!(
                st.apply_mode_calls.len() > apply_calls_before,
                "drift calibration must call apply_mode()"
            );
            let pers_t = st.targets.iter().find(|t| t.guid == Some(pers.guid)).unwrap();
            let temp_t = st.targets.iter().find(|t| t.guid == Some(temp_keep.guid)).unwrap();
            assert_eq!(pers_t.mode, DisplayModeInfo { width: 2560, height: 1440, hz: 60 });
            assert_eq!(temp_t.mode, DisplayModeInfo { width: 1920, height: 1080, hz: 120 });
            assert_eq!(temp_t.dpi, 125);
            // Physical clone group (targets 100 & 101 sharing source_id 0) and disabled target 102 remain untouched.
            assert!(st.targets[0].active && st.targets[1].active);
            assert_eq!(st.targets[0].source_id, st.targets[1].source_id);
            assert!(!st.targets[2].active);
        }
        // Once calibrated, a subsequent check is a no-op.
        assert!(!mgr.try_calibrate_drifted_virtuals());

        mgr.shutdown(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_privacy_with_remaining_virtual_restores_all_physicals_after_pnp_clobber_and_lock_retry() {
        // Scenario 1: 3 active physicals -> enter privacy (slot 0) -> add slot 1 -> exit privacy
        // while sudo_remove(slot 0) drops one physical display via PnP clobber.
        let hw = FakeHw::new_with_physicals(true);
        {
            let mut st = hw.st.lock().unwrap();
            st.targets[1].source_id = 1;
            st.targets[1].device_name = r"\\.\DISPLAY2".into();
            st.targets[2].active = true;
            st.targets[2].source_id = 2;
            st.targets[2].device_name = r"\\.\DISPLAY3".into();
        }
        let (mgr, dir) = make_fake_manager(hw.clone(), "exit_privacy_remaining_virtual");

        mgr.set_physical_privacy(true, "p1", "P1", DesiredSpec::default()).unwrap();
        let slot1 = mgr
            .add_remote("p2", "P2", DisplayKind::Temporary, 1920, 1080, 60, 100)
            .unwrap();
        assert!(mgr.is_physical_privacy_active());

        hw.st.lock().unwrap().clobber_physical_on_sudo_remove = Some(102);
        mgr.set_physical_privacy(false, "p1", "P1", DesiredSpec::default()).unwrap();
        assert!(!mgr.is_physical_privacy_active());
        assert!(mgr.inner.state.lock().unwrap().desired.physical_snapshot.is_none());
        {
            let st = hw.st.lock().unwrap();
            for tid in [100u32, 101, 102] {
                assert!(
                    st.targets.iter().any(|t| !t.is_virtual && t.base_target_id == tid && t.active),
                    "physical target {tid} must be restored active after post-sudo_remove CCD restore"
                );
            }
            assert!(
                st.targets.iter().any(|t| t.guid == Some(slot1.guid) && t.active),
                "remaining virtual slot 1 must stay active"
            );
        }

        // Scenario 2: locked-desktop retry with remaining slot 1.
        // Re-enter privacy (creates a new slot 0), lock desktop, exit privacy:
        // sudo_remove(slot 0) succeeds, then restore_non_privacy_ccd fails while locked,
        // retaining physical_privacy = true and physical_snapshot.
        hw.st.lock().unwrap().clobber_physical_on_sudo_remove = None;
        mgr.set_physical_privacy(true, "p1", "P1", DesiredSpec::default()).unwrap();
        assert!(mgr.is_physical_privacy_active());
        assert!(mgr.inner.state.lock().unwrap().desired.physical_snapshot.is_some());

        hw.st.lock().unwrap().desktop_locked = true;
        assert!(mgr.set_physical_privacy(false, "p1", "P1", DesiredSpec::default()).is_err());
        assert!(mgr.is_physical_privacy_active());
        assert!(mgr.inner.state.lock().unwrap().desired.physical_snapshot.is_some());

        // Unlocked retry with removed_specs now empty must restore all 3 physicals + slot 1.
        hw.st.lock().unwrap().desktop_locked = false;
        mgr.set_physical_privacy(false, "p1", "P1", DesiredSpec::default()).unwrap();
        assert!(!mgr.is_physical_privacy_active());
        assert!(mgr.inner.state.lock().unwrap().desired.physical_snapshot.is_none());
        {
            let st = hw.st.lock().unwrap();
            for tid in [100u32, 101, 102] {
                assert!(
                    st.targets.iter().any(|t| !t.is_virtual && t.base_target_id == tid && t.active),
                    "physical target {tid} must be restored active on unlocked retry"
                );
            }
            assert!(
                st.targets.iter().any(|t| t.guid == Some(slot1.guid) && t.active),
                "remaining virtual slot 1 must stay active on unlocked retry"
            );
        }

        mgr.shutdown(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn privacy_skips_unavailable_active_virtual_and_rc31_skips_reset_modes() {
        let hw = FakeHw::new_with_physicals(false);
        let (mgr, dir) = make_fake_manager(hw.clone(), "privacy_unavail_rc31");

        // Create an active virtual display, then mark it transiently targetAvailable=false.
        let v = mgr.add_remote("p1", "P1", DisplayKind::Temporary, 1920, 1080, 60, 100).unwrap();
        let base_tid = v.target_id & 0xFFFF;
        hw.st.lock().unwrap().unavailable_targets.push(base_tid);

        // apply_privacy_ccd must skip the unavailable active virtual path rather than submitting a=0.
        assert!(mgr.set_physical_privacy(true, "p1", "P1", DesiredSpec::default()).is_err());
        assert!(
            !hw.st.lock().unwrap().saw_unavailable_in_plan,
            "apply_privacy_ccd must not submit targetAvailable=false path to SetDisplayConfig"
        );

        // Restore availability and inject ERROR_GEN_FAILURE (31): apply_ccd_plan must not retry with modes=None.
        {
            let mut st = hw.st.lock().unwrap();
            st.unavailable_targets.clear();
            st.force_sdc_rc = Some(31);
            st.saw_modes_none_with_forced_rc = false;
        }
        let (mut plan, mut modes) = hw.query_config(QDC_ALL_PATHS).unwrap();
        plan.retain(|p| (p.flags & DISPLAYCONFIG_PATH_ACTIVE) != 0);
        hw.set_calls.store(0, Ordering::Relaxed);
        let rc = apply_ccd_plan(&*hw, &mut plan, &mut modes, true);
        assert_eq!(rc, 31);
        assert_eq!(
            hw.set_calls.load(Ordering::Relaxed),
            1,
            "apply_ccd_plan must not issue a second SetDisplayConfig call on rc=31"
        );
        assert!(
            !hw.st.lock().unwrap().saw_modes_none_with_forced_rc,
            "apply_ccd_plan must not run reset_path_modes fallback on rc=31"
        );

        mgr.shutdown(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_missing_persistent_replugs_at_most_once_on_failure() {
        let hw = FakeHw::new_with_physicals(false);
        let (mgr, dir) = make_fake_manager(hw.clone(), "reconcile_replug_once");

        let pers = mgr.add_persistent(1920, 1080, 60).unwrap();
        {
            let mut st = hw.st.lock().unwrap();
            for t in &mut st.targets {
                if t.guid == Some(pers.guid) {
                    t.active = false;
                }
            }
            st.sudo_remove_calls.clear();
            st.force_sdc_rc = Some(87);
        }

        assert!(!mgr.try_reconcile_missing_persistent());
        // 1st call: replug sudo_remove in try_reconcile_missing_persistent.
        // 2nd call: apply_locked rollback cleanup_newly_added when the re-added display fails CCD.
        assert_eq!(
            hw.st.lock().unwrap().sudo_remove_calls,
            vec![pers.guid, pers.guid],
            "first failed reconcile must perform a single replug (plus rollback on CCD failure)"
        );

        // Repeated failure must not loop into another sudo_remove.
        assert!(!mgr.try_reconcile_missing_persistent());
        assert_eq!(
            hw.st.lock().unwrap().sudo_remove_calls,
            vec![pers.guid, pers.guid],
            "subsequent failed reconcile must not re-plug again while the incident persists"
        );

        mgr.shutdown(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn privacy_activates_inactive_virtual_before_isolating() {
        let hw = FakeHw::new_with_physicals(false);
        let (mgr, dir) = make_fake_manager(hw.clone(), "privacy_preactivate_before_isolate");

        mgr.set_physical_privacy(true, "p1", "P1", DesiredSpec::default()).unwrap();
        let slot0 = mgr.list().into_iter().find(|d| d.slot == 0).unwrap();
        let virt_tid = slot0.target_id & 0xFFFF;

        let plans = hw.st.lock().unwrap().sdc_target_plans.clone();
        assert!(
            plans.len() >= 2,
            "expected normal activation before privacy isolation, got plans: {plans:?}"
        );
        assert!(
            plans[0].contains(&100) && plans[0].contains(&virt_tid),
            "first SetDisplayConfig must activate the new virtual alongside physical 100, got {:?}",
            plans[0]
        );
        assert_eq!(
            plans.last().unwrap(),
            &vec![virt_tid],
            "final SetDisplayConfig must isolate only the virtual display"
        );
        assert!(mgr.is_physical_privacy_active());

        mgr.shutdown(false);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
