use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::*;
use super::input::{LockProbe, WtsLockSample};
use super::overlay::{OverlaySignal, normalize_monitor_rects, parse_overlay_signal};

fn temp_key_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rc-privacy-min-{tag}-{}",
        iroh::SecretKey::generate().public()
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir.join("device.key")
}

fn fake_overlay() -> (OverlayHandle, Arc<AtomicBool>, Arc<AtomicBool>) {
    let healthy = Arc::new(AtomicBool::new(true));
    let stopped = Arc::new(AtomicBool::new(false));
    let cursor_hidden = Arc::new(AtomicBool::new(false));
    (
        OverlayHandle::Fake {
            healthy: healthy.clone(),
            stopped: stopped.clone(),
            cursor_hidden,
        },
        healthy,
        stopped,
    )
}

fn overlay_deps(handle: OverlayHandle, console_sid: Option<u32>) -> EnableDeps<'static> {
    EnableDeps {
        driver_state: Box::new(|| DriverState::NotInstalled),
        physical_healthy: Box::new(|| true),
        attach_physical: Box::new(|_, _, _| unreachable!("attach_physical must not run")),
        remove_physical: Box::new(|| Ok(())),
        start_overlay: Box::new(move |_| Ok(handle)),
        start_staged_overlay: Box::new(|_| unreachable!("start_staged_overlay must not run")),
        can_stage_overlay: Box::new(|| false),
        desktop_shown: Box::new(|| true),
        start_blocker: Box::new(|| Some(InputBlocker::noop())),
        probe_console: Box::new(move || console_sid),
        lock_fn: Box::new(|_, _| true),
    }
}

#[test]
fn lease_isolation_rejects_non_owner_and_stale_disconnect_lease() {
    let key = temp_key_path("lease-iso");
    let ctrl = PrivacyController::new(key.clone(), false, None);
    let (h1, _, stopped1) = fake_overlay();

    let out1 = ctrl
        .enable_inner_with(None, "owner-a", "A", None, false, PrivacyRequest::Manual, || {}, overlay_deps(h1, Some(1)))
        .unwrap();
    assert_eq!(ctrl.active_lease_id(), Some(out1.lease_id));
    assert!(ctrl.is_overlay_active());
    assert!(ctrl.overlay_healthy());

    let (h_unused, _, _) = fake_overlay();
    assert!(ctrl.enable_inner_with(
        None, "owner-b", "B", None, false, PrivacyRequest::Manual,
        || panic!("must not close detached"), overlay_deps(h_unused, Some(1)),
    ).is_err());
    assert!(ctrl.disable_from_peer("owner-b", false).is_err());
    assert!(ctrl.prepare_primary_with("owner-b", || true, || Ok(()), || Some(InputBlocker::noop()), |_, _| true).is_err());
    assert!(ctrl.admit_detached("owner-b", "disp-1", None, |_| unreachable!()).is_err());
    assert!(!stopped1.load(Ordering::SeqCst));

    ctrl.disable_from_peer("owner-a", false).unwrap();
    assert!(stopped1.load(Ordering::SeqCst));

    let (h2, _, stopped2) = fake_overlay();
    let out2 = ctrl
        .enable_inner_with(None, "owner-a", "A", None, false, PrivacyRequest::Manual, || {}, overlay_deps(h2, Some(1)))
        .unwrap();
    assert_ne!(out1.lease_id, out2.lease_id);
    ctrl.disconnect_lease(out1.lease_id, Some("owner-a")).unwrap();
    assert!(ctrl.is_active());
    assert!(!stopped2.load(Ordering::SeqCst));

    ctrl.shutdown_with(true, false, || Ok(()), |_, _| panic!("os_shutdown must not lock")).unwrap();
    assert!(stopped2.load(Ordering::SeqCst));
    let _ = std::fs::remove_dir_all(key.parent().unwrap());
}

#[test]
fn stale_break_cannot_disable_newer_overlay_lease() {
    let key = temp_key_path("stale-break");
    let ctrl = PrivacyController::new(key.clone(), false, None);
    let (h1, _, stopped1) = fake_overlay();

    let out1 = ctrl
        .enable_inner_with(None, "owner-a", "A", None, false, PrivacyRequest::Manual, || {}, overlay_deps(h1, Some(2)))
        .unwrap();
    ctrl.disable_from_peer("owner-a", false).unwrap();
    assert!(stopped1.load(Ordering::SeqCst));

    let (h2, _, stopped2) = fake_overlay();
    let out2 = ctrl
        .enable_inner_with(None, "owner-a", "A", None, false, PrivacyRequest::Manual, || {}, overlay_deps(h2, Some(2)))
        .unwrap();

    let acted = {
        let _op = ctrl.inner.op_lock.lock().unwrap();
        ctrl.disable_overlay_on_break_locked(out1.lease_id, "delayed", |_, _| panic!("stale break must not lock"))
    };
    assert!(!acted);
    assert_eq!(ctrl.active_lease_id(), Some(out2.lease_id));
    assert!(!stopped2.load(Ordering::SeqCst));

    let seen_sid = Arc::new(Mutex::new(None));
    let seen_cb = seen_sid.clone();
    let acted = {
        let _op = ctrl.inner.op_lock.lock().unwrap();
        ctrl.disable_overlay_on_break_locked(out2.lease_id, "display_changed", |_, sid| {
            *seen_cb.lock().unwrap() = sid;
            true
        })
    };
    assert!(acted);
    assert_eq!(*seen_sid.lock().unwrap(), Some(2));
    assert!(!ctrl.is_active());
    assert!(stopped2.load(Ordering::SeqCst));
    let _ = std::fs::remove_dir_all(key.parent().unwrap());
}

#[test]
fn session_id_change_or_missing_never_confirms_workstation_lock() {
    use windows::Win32::System::RemoteDesktop::{
        WTSINFOEXW, WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNKNOWN, WTS_SESSIONSTATE_UNLOCK,
    };
    let locked = WtsLockSample {
        error: None,
        len: size_of::<WTSINFOEXW>() as u32,
        level: Some(1),
        flags: Some(WTS_SESSIONSTATE_LOCK as i32),
    };
    assert!(LockProbe::evaluate(Some(1), Some(1), locked));
    assert!(!LockProbe::evaluate(Some(1), Some(2), locked));
    assert!(!LockProbe::evaluate(Some(1), None, locked));
    assert!(!LockProbe::evaluate(None, Some(1), locked));
    assert!(!LockProbe::evaluate(None, None, locked));

    for bad in [
        WtsLockSample { flags: Some(WTS_SESSIONSTATE_UNLOCK as i32), ..locked },
        WtsLockSample { flags: Some(WTS_SESSIONSTATE_UNKNOWN as i32), ..locked },
        WtsLockSample { error: Some(-1), ..locked },
        WtsLockSample { len: locked.len - 1, ..locked },
        WtsLockSample { level: Some(2), ..locked },
        WtsLockSample::default(),
    ] {
        assert!(!LockProbe::evaluate(Some(1), Some(1), bad));
    }
}

#[test]
fn prefer_physical_falls_back_before_topology_write_and_does_not_fallback_after_attach_error() {
    let key = temp_key_path("phys-fallback");
    let ctrl = PrivacyController::new(key.clone(), false, None);
    let (h1, _, _) = fake_overlay();

    // Driver NOT installed before topology write: falls back to overlay with Chinese notice.
    let out = ctrl
        .enable_inner_with(None, "owner-a", "A", None, true, PrivacyRequest::Manual, || {}, overlay_deps(h1, Some(1)))
        .unwrap();
    assert!(out.display_id.is_none());
    assert!(out.notice.contains("未安装虚拟屏驱动") || out.notice.contains("not installed"));
    assert!(ctrl.is_overlay_active());
    ctrl.disable_from_peer("owner-a", false).unwrap();

    // Driver IS installed, attach fails: MUST error directly without fallback.
    let err = ctrl
        .enable_inner_with(
            None, "owner-a", "A", None, true, PrivacyRequest::Manual, || {},
            EnableDeps {
                driver_state: Box::new(|| DriverState::Installed),
                physical_healthy: Box::new(|| true),
                attach_physical: Box::new(|_, _, _| bail!("CCD write state unknown")),
                remove_physical: Box::new(|| Ok(())),
                start_overlay: Box::new(|_| panic!("must not fall back after attach error")),
                start_staged_overlay: Box::new(|_| unreachable!("start_staged_overlay must not run")),
                can_stage_overlay: Box::new(|| false),
                desktop_shown: Box::new(|| true),
                start_blocker: Box::new(|| Some(InputBlocker::noop())),
                probe_console: Box::new(|| Some(1)),
                lock_fn: Box::new(|_, _| true),
            },
        )
        .unwrap_err();
    assert!(format!("{err:#}").contains("CCD write state unknown"));
    assert!(!ctrl.is_active());

    // InputBlocker failure rolls back overlay completely without committing a lease.
    let (h2, _, stopped2) = fake_overlay();
    let mut deps = overlay_deps(h2, Some(1));
    deps.start_blocker = Box::new(|| None);
    assert!(ctrl.enable_inner_with(None, "owner-a", "A", None, false, PrivacyRequest::Manual, || {}, deps).is_err());
    assert!(stopped2.load(Ordering::SeqCst));
    assert!(!ctrl.is_active());
    let _ = std::fs::remove_dir_all(key.parent().unwrap());
}

#[test]
fn active_privacy_rejects_live_mode_switch_and_keeps_existing_protection() {
    let key = temp_key_path("no-hot-switch");
    let ctrl = PrivacyController::new(key.clone(), false, None);
    let (h1, _, stopped1) = fake_overlay();

    ctrl.enable_inner_with(None, "owner-a", "A", None, false, PrivacyRequest::Manual, || {}, overlay_deps(h1, Some(1))).unwrap();
    assert!(ctrl.is_overlay_active());

    let (h_unused, _, _) = fake_overlay();
    let err = ctrl
        .enable_inner_with(
            None, "owner-a", "A", None, true, PrivacyRequest::Manual,
            || panic!("must not close detached on rejected switch"), overlay_deps(h_unused, Some(1)),
        )
        .unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("请先关闭隐私屏再切换模式") || msg.contains("turn off privacy screen"));
    assert!(ctrl.is_overlay_active());
    assert!(!stopped1.load(Ordering::SeqCst));

    ctrl.disable_from_peer("owner-a", false).unwrap();
    let phys = ctrl
        .enable_inner_with(
            None, "owner-a", "A", None, true, PrivacyRequest::Manual, || {},
            EnableDeps {
                driver_state: Box::new(|| DriverState::Installed),
                physical_healthy: Box::new(|| true),
                attach_physical: Box::new(|_, _, _| Ok(Some("priv-slot-0".into()))),
                remove_physical: Box::new(|| Ok(())),
                start_overlay: Box::new(|_| unreachable!()),
                start_staged_overlay: Box::new(|_| unreachable!()),
                can_stage_overlay: Box::new(|| false),
                desktop_shown: Box::new(|| true),
                start_blocker: Box::new(|| Some(InputBlocker::noop())),
                probe_console: Box::new(|| Some(1)),
                lock_fn: Box::new(|_, _| true),
            },
        )
        .unwrap();
    assert_eq!(phys.display_id.as_deref(), Some("priv-slot-0"));

    let err2 = ctrl
        .enable_inner_with(
            None, "owner-a", "A", None, false, PrivacyRequest::Manual,
            || panic!("must not close detached"),
            EnableDeps {
                driver_state: Box::new(|| DriverState::Installed),
                physical_healthy: Box::new(|| true),
                attach_physical: Box::new(|_, _, _| unreachable!()),
                remove_physical: Box::new(|| panic!("must not remove physical")),
                start_overlay: Box::new(|_| panic!("must not start overlay")),
                start_staged_overlay: Box::new(|_| panic!("must not stage overlay")),
                can_stage_overlay: Box::new(|| false),
                desktop_shown: Box::new(|| true),
                start_blocker: Box::new(|| Some(InputBlocker::noop())),
                probe_console: Box::new(|| Some(1)),
                lock_fn: Box::new(|_, _| true),
            },
        )
        .unwrap_err();
    let msg2 = format!("{err2:#}");
    assert!(msg2.contains("请先关闭隐私屏再切换模式") || msg2.contains("turn off privacy screen"));
    assert!(ctrl.is_physical_active());

    let locked = Arc::new(AtomicBool::new(false));
    let locked_cb = locked.clone();
    ctrl.shutdown_with(false, false, || Ok(()), move |_, sid| {
        assert_eq!(sid, Some(1));
        locked_cb.store(true, Ordering::SeqCst);
        true
    }).unwrap();
    assert!(locked.load(Ordering::SeqCst));
    let _ = std::fs::remove_dir_all(key.parent().unwrap());
}

#[test]
fn overlay_protocol_and_rect_normalization() {
    use windows::Win32::Foundation::RECT;
    assert_eq!(parse_overlay_signal(" READY\r\n"), OverlaySignal::Ready);
    assert_eq!(parse_overlay_signal("ERR display changed\n"), OverlaySignal::Err("display changed".into()));
    assert_eq!(parse_overlay_signal("ERR"), OverlaySignal::Err("unknown error".into()));
    assert_eq!(parse_overlay_signal("other"), OverlaySignal::Other);

    let r1 = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
    let r2 = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
    assert_eq!(
        normalize_monitor_rects(vec![r2, RECT { left: 0, top: 0, right: 0, bottom: 100 }, r1, r2]),
        vec![r1, r2]
    );
}

fn physical_deps(
    display_id: &'static str,
    healthy: bool,
    removed: Arc<AtomicBool>,
) -> EnableDeps<'static> {
    EnableDeps {
        driver_state: Box::new(|| DriverState::Installed),
        physical_healthy: Box::new(move || healthy),
        attach_physical: Box::new(move |_, _, _| Ok(Some(display_id.into()))),
        remove_physical: Box::new(move || {
            removed.store(true, Ordering::SeqCst);
            Ok(())
        }),
        start_overlay: Box::new(|_| unreachable!("must not start overlay")),
        start_staged_overlay: Box::new(|_| unreachable!("must not stage overlay")),
        can_stage_overlay: Box::new(|| false),
        desktop_shown: Box::new(|| true),
        start_blocker: Box::new(|| Some(InputBlocker::noop())),
        probe_console: Box::new(|| Some(3)),
        lock_fn: Box::new(|_, _| true),
    }
}

#[test]
fn prepare_primary_checks_physical_health_and_recovers_dead_lease() {
    let key = temp_key_path("phys-health-prepare");
    let ctrl = PrivacyController::new(key.clone(), false, None);
    let removed = Arc::new(AtomicBool::new(false));

    let out1 = ctrl
        .enable_inner_with(
            None, "owner-a", "A", None, true, PrivacyRequest::Manual, || {},
            physical_deps("priv-slot-0", true, removed.clone()),
        )
        .unwrap();
    assert!(ctrl.is_physical_active());

    // Healthy physical display: reconnect keeps the existing lease without locking or removing.
    let active = ctrl
        .prepare_primary_with(
            "owner-a",
            || true,
            || panic!("healthy physical display must not be removed"),
            || panic!("healthy physical display with blocker must not reinstall"),
            |_, _| panic!("healthy physical display must not lock"),
        )
        .unwrap();
    assert!(active);
    assert_eq!(ctrl.active_lease_id(), Some(out1.lease_id));

    // Unhealthy/disappeared physical display: locks, cleans up dead lease, and returns Ok(false)
    // so auto-privacy can immediately re-attach instead of refusing in a 12s grace loop.
    let locked = Arc::new(AtomicBool::new(false));
    let locked_cb = locked.clone();
    let rm_cb = removed.clone();
    let active = ctrl
        .prepare_primary_with(
            "owner-a",
            || false,
            move || {
                rm_cb.store(true, Ordering::SeqCst);
                Ok(())
            },
            || Some(InputBlocker::noop()),
            move |_, sid| {
                assert_eq!(sid, Some(3));
                locked_cb.store(true, Ordering::SeqCst);
                true
            },
        )
        .unwrap();
    assert!(!active);
    assert!(locked.load(Ordering::SeqCst));
    assert!(removed.load(Ordering::SeqCst));
    assert!(!ctrl.is_active());
    assert!(!ctrl.is_physical_active());

    // Subsequent enable cleanly re-attaches a fresh physical lease.
    let out2 = ctrl
        .enable_inner_with(
            None, "owner-a", "A", None, true, PrivacyRequest::Automatic, || {},
            physical_deps("priv-slot-1", true, Arc::new(AtomicBool::new(false))),
        )
        .unwrap();
    assert_ne!(out1.lease_id, out2.lease_id);
    assert_eq!(out2.display_id.as_deref(), Some("priv-slot-1"));
    assert!(ctrl.is_physical_active());

    ctrl.shutdown_with(true, false, || Ok(()), |_, _| panic!("os_shutdown must not lock")).unwrap();
    let _ = std::fs::remove_dir_all(key.parent().unwrap());
}

#[test]
fn enable_reattaches_when_existing_physical_lease_is_unhealthy() {
    let key = temp_key_path("phys-health-enable");
    let ctrl = PrivacyController::new(key.clone(), false, None);

    let out1 = ctrl
        .enable_inner_with(
            None, "owner-a", "A", None, true, PrivacyRequest::Manual, || {},
            physical_deps("priv-slot-0", true, Arc::new(AtomicBool::new(false))),
        )
        .unwrap();

    let removed = Arc::new(AtomicBool::new(false));
    let out2 = ctrl
        .enable_inner_with(
            None, "owner-a", "A", None, true, PrivacyRequest::Automatic, || {},
            physical_deps("priv-slot-1", false, removed.clone()),
        )
        .unwrap();
    assert!(removed.load(Ordering::SeqCst));
    assert_ne!(out1.lease_id, out2.lease_id);
    assert_eq!(out2.display_id.as_deref(), Some("priv-slot-1"));
    assert!(ctrl.is_physical_active());

    ctrl.shutdown_with(true, false, || Ok(()), |_, _| panic!("os_shutdown must not lock")).unwrap();
    let _ = std::fs::remove_dir_all(key.parent().unwrap());
}

#[test]
fn lock_first_disable_releases_input_blocker_even_when_topology_restore_fails() {
    let key = temp_key_path("lock-first-blocker-drop");
    let ctrl = PrivacyController::new(key.clone(), false, None);

    ctrl.enable_inner_with(
        None, "owner-a", "A", None, true, PrivacyRequest::Manual, || {},
        physical_deps("priv-slot-0", true, Arc::new(AtomicBool::new(false))),
    )
    .unwrap();

    // Unconfirmed lock keeps both lease and input blocker active.
    {
        let _op = ctrl.inner.op_lock.lock().unwrap();
        assert!(ctrl.disable_locked_with(true, || Ok(()), |_, _| false).is_err());
    }
    assert!(ctrl.is_physical_active());
    assert!(ctrl.inner.lease.lock().unwrap().as_ref().unwrap().input_blocker.is_some());

    // Confirmed lock + failed physical restore MUST release input_blocker while keeping retryable lease.
    {
        let _op = ctrl.inner.op_lock.lock().unwrap();
        assert!(ctrl.disable_locked_with(true, || bail!("CCD restore failed"), |_, _| true).is_err());
    }
    assert!(ctrl.is_physical_active());
    assert!(ctrl.inner.lease.lock().unwrap().as_ref().unwrap().input_blocker.is_none());

    // Retry succeeds and clears the lease.
    {
        let _op = ctrl.inner.op_lock.lock().unwrap();
        ctrl.disable_locked_with(false, || Ok(()), |_, _| true).unwrap();
    }
    assert!(!ctrl.is_active());
    let _ = std::fs::remove_dir_all(key.parent().unwrap());
}

#[test]
fn prepare_primary_reinstalls_missing_input_blocker_and_fails_closed_if_install_fails() {
    let key = temp_key_path("reinstall-blocker");
    let ctrl = PrivacyController::new(key.clone(), false, None);

    ctrl.enable_inner_with(
        None, "owner-a", "A", None, true, PrivacyRequest::Manual, || {},
        physical_deps("priv-slot-0", true, Arc::new(AtomicBool::new(false))),
    )
    .unwrap();

    // Confirmed lock + failed topology restore drops input_blocker while retaining lease.
    {
        let _op = ctrl.inner.op_lock.lock().unwrap();
        assert!(ctrl.disable_locked_with(true, || bail!("CCD restore failed"), |_, _| true).is_err());
    }
    assert!(ctrl.is_physical_active());
    assert!(ctrl.inner.lease.lock().unwrap().as_ref().unwrap().input_blocker.is_none());

    // Reconnect fails closed if InputBlocker cannot be reinstalled.
    let err = ctrl
        .prepare_primary_with(
            "owner-a",
            || true,
            || panic!("healthy physical display must not be removed"),
            || None,
            |_, _| panic!("healthy physical display must not lock"),
        )
        .unwrap_err();
    assert!(format!("{err:#}").contains("输入锁定") || format!("{err:#}").contains("input blocker"));
    assert!(ctrl.is_physical_active());
    assert!(ctrl.inner.lease.lock().unwrap().as_ref().unwrap().input_blocker.is_none());

    // Reconnect succeeds once InputBlocker is reinstalled.
    let active = ctrl
        .prepare_primary_with(
            "owner-a",
            || true,
            || panic!("healthy physical display must not be removed"),
            || Some(InputBlocker::noop()),
            |_, _| panic!("healthy physical display must not lock"),
        )
        .unwrap();
    assert!(active);
    assert!(ctrl.inner.lease.lock().unwrap().as_ref().unwrap().input_blocker.is_some());

    ctrl.shutdown_with(true, false, || Ok(()), |_, _| panic!("os_shutdown must not lock")).unwrap();
    let _ = std::fs::remove_dir_all(key.parent().unwrap());
}

#[test]
fn physical_break_and_handoff_shutdown_require_confirmed_lock_and_restore_topology() {
    let key = temp_key_path("phys-break-lock-guard");
    let ctrl = PrivacyController::new(key.clone(), false, None);

    ctrl.enable_inner_with(
        None, "owner-a", "A", None, true, PrivacyRequest::Manual, || {},
        physical_deps("priv-slot-0", true, Arc::new(AtomicBool::new(false))),
    )
    .unwrap();

    // Unconfirmed lock on physical break must NOT restore topology, drop blocker, or return Ok(false).
    assert!(
        ctrl.prepare_primary_with(
            "owner-a",
            || false,
            || panic!("must not remove physical topology without confirmed lock"),
            || Some(InputBlocker::noop()),
            |_, _| false,
        )
        .is_err()
    );
    assert!(ctrl.is_physical_active());
    assert!(ctrl.inner.lease.lock().unwrap().as_ref().unwrap().input_blocker.is_some());
    assert!(ctrl.inner.lease.lock().unwrap().as_ref().unwrap().lock_failed);

    // Non-OS-shutdown handoff with unconfirmed lock keeps lease + input blocker and returns Err.
    assert!(
        ctrl.shutdown_with(
            false,
            true,
            || panic!("must not remove physical topology without confirmed lock"),
            |_, _| false,
        )
        .is_err()
    );
    assert!(ctrl.is_physical_active());
    assert!(ctrl.inner.lease.lock().unwrap().as_ref().unwrap().input_blocker.is_some());

    // Non-OS-shutdown handoff (keep_persistent=true) with confirmed lock MUST restore physical topology.
    let removed = Arc::new(AtomicBool::new(false));
    let rm_cb = removed.clone();
    ctrl.shutdown_with(
        false,
        true,
        move || {
            rm_cb.store(true, Ordering::SeqCst);
            Ok(())
        },
        |_, _| true,
    )
    .unwrap();
    assert!(removed.load(Ordering::SeqCst));
    assert!(!ctrl.is_active());
    let _ = std::fs::remove_dir_all(key.parent().unwrap());
}

#[test]
fn overlay_break_records_broken_lease_distinguished_from_manual_disable() {
    let key = temp_key_path("overlay-break-track");
    let ctrl = PrivacyController::new(key.clone(), false, None);

    let (h1, _, _) = fake_overlay();
    let out1 = ctrl
        .enable_inner_with(None, "owner-a", "A", None, false, PrivacyRequest::Manual, || {}, overlay_deps(h1, Some(1)))
        .unwrap();
    ctrl.disable_from_peer("owner-a", false).unwrap();
    assert!(!ctrl.was_overlay_lease_broken(out1.lease_id));

    let (h2, _, stopped2) = fake_overlay();
    let out2 = ctrl
        .enable_inner_with(None, "owner-a", "A", None, false, PrivacyRequest::Manual, || {}, overlay_deps(h2, Some(1)))
        .unwrap();
    let acted = {
        let _op = ctrl.inner.op_lock.lock().unwrap();
        ctrl.disable_overlay_on_break_locked(out2.lease_id, "secure_desktop", |_, _| true)
    };
    assert!(acted);
    assert!(stopped2.load(Ordering::SeqCst));
    assert!(ctrl.active_lease_id().is_none());
    assert!(ctrl.was_overlay_lease_broken(out2.lease_id));
    assert!(!ctrl.was_overlay_lease_broken(out1.lease_id));
    let _ = std::fs::remove_dir_all(key.parent().unwrap());
}
