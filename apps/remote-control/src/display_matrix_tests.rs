//! Minimal display / privacy / virtual-display / protocol matrix tests.
//!
//! Runs 100% in-process against the minimalist `vdisplay`, `privacy`, and
//! `rc_proto` helpers without mutating any real Win32 display topology.

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
    DISPLAYCONFIG_MODE_INFO_TYPE_TARGET, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_RATIONAL, DISPLAYCONFIG_ROTATION_IDENTITY,
};
use windows::Win32::Foundation::{LUID, POINTL};

use crate::privacy::{
    PRIVACY_CUSTOM_ONLY, PrivacyCapabilities, preferred_spec, should_cancel_grace,
};
use crate::proto::{Msg, VdisplayHello, VdisplaySpec};
use crate::vdisplay::{
    DisplayKind, DisplaySource, MAX_VIRTUAL_DISPLAYS, VdisplayCapabilities, VirtualDisplayInfo,
    active_mode_matches, has_physical_active_output, is_headless_placeholder_path,
    physical_output_ready,
};

fn mk_ccd_path(
    luid_low: u32,
    target_id: u32,
    mode_idx: u32,
    hz: u32,
    target_available: bool,
    status_flags: u32,
) -> DISPLAYCONFIG_PATH_INFO {
    let mut p = DISPLAYCONFIG_PATH_INFO::default();
    p.sourceInfo.adapterId = LUID { LowPart: luid_low, HighPart: 0 };
    p.sourceInfo.Anonymous.modeInfoIdx = mode_idx;
    p.targetInfo.adapterId = LUID { LowPart: luid_low, HighPart: 0 };
    p.targetInfo.id = target_id;
    p.targetInfo.rotation = DISPLAYCONFIG_ROTATION_IDENTITY;
    p.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL { Numerator: hz * 1000, Denominator: 1000 };
    p.targetInfo.targetAvailable = target_available.into();
    p.targetInfo.statusFlags = status_flags;
    p
}

fn mk_ccd_source_mode(luid_low: u32, x: i32, y: i32, w: u32, h: u32) -> DISPLAYCONFIG_MODE_INFO {
    let mut m = DISPLAYCONFIG_MODE_INFO::default();
    m.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
    m.adapterId = LUID { LowPart: luid_low, HighPart: 0 };
    m.Anonymous.sourceMode.position = POINTL { x, y };
    m.Anonymous.sourceMode.width = w;
    m.Anonymous.sourceMode.height = h;
    m
}

fn mk_physical_path(
    modes: &mut Vec<DISPLAYCONFIG_MODE_INFO>,
    luid: u32,
    tid: u32,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    hz: u32,
) -> DISPLAYCONFIG_PATH_INFO {
    let mut path = mk_ccd_path(luid, tid, modes.len() as u32, hz, true, 0);
    modes.push(mk_ccd_source_mode(luid, x, y, w, h));
    path.targetInfo.Anonymous.modeInfoIdx = modes.len() as u32;
    let mut target = DISPLAYCONFIG_MODE_INFO {
        infoType: DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
        adapterId: path.targetInfo.adapterId,
        id: tid,
        ..Default::default()
    };
    target.Anonymous.targetMode.targetVideoSignalInfo.activeSize.cx = w;
    target.Anonymous.targetMode.targetVideoSignalInfo.activeSize.cy = h;
    target.Anonymous.targetMode.targetVideoSignalInfo.vSyncFreq = path.targetInfo.refreshRate;
    modes.push(target);
    path
}

fn mk_managed_vdisp(id: &str, luid_low: u32, target_id: u32) -> VirtualDisplayInfo {
    VirtualDisplayInfo {
        slot: 1,
        id: id.to_string(),
        guid: windows::core::GUID::zeroed(),
        device_name: format!("\\\\.\\DISPLAY_{id}"),
        adapter_luid: LUID { LowPart: luid_low, HighPart: 0 },
        target_id,
        width: 1920,
        height: 1080,
        hz: 60,
        dpi_percent: 100,
        kind: DisplayKind::Temporary,
        source: DisplaySource::Remote { peer_id: "owner".into(), peer_name: "Owner".into() },
        peer_slot: 1,
        expires_at: None,
        protected: false,
    }
}

#[test]
fn headless_placeholder_detection_fails_closed() {
    const FORCED_BOOT: u32 = 0x0000_0004;
    const FORCED_PATH: u32 = 0x0000_0008;
    const FORCED_SYS: u32 = 0x0000_0010;

    let unavailable = mk_ccd_path(1, 100, 0, 60, false, 0);
    assert!(is_headless_placeholder_path(&unavailable));

    for flag in [FORCED_BOOT, FORCED_PATH, FORCED_SYS, FORCED_BOOT | FORCED_SYS] {
        let forced = mk_ccd_path(1, 101, 0, 60, true, flag);
        assert!(
            is_headless_placeholder_path(&forced),
            "flag 0x{flag:x} must be classified as headless placeholder"
        );
    }

    let physical = mk_ccd_path(1, 200, 0, 60, true, 0);
    assert!(!is_headless_placeholder_path(&physical));
}

#[test]
fn physical_active_output_and_ready_invariants() {
    let mut modes = Vec::new();
    let mut real = mk_physical_path(&mut modes, 1, 10, 0, 0, 1920, 1080, 60);
    let managed = mk_managed_vdisp("auto", 1, 10);

    // Real physical monitor with valid non-zero source rect.
    assert!(has_physical_active_output(&[real], &[]));
    assert!(physical_output_ready(&[real], &modes, &[]));

    // Managed virtual display matching the same (LUID, target_id) is excluded.
    assert!(!has_physical_active_output(&[real], &[managed.clone()]));
    assert!(!physical_output_ready(&[real], &modes, &[managed]));

    // Missing source mode is still active but not ready.
    assert!(has_physical_active_output(&[real], &[]));
    assert!(!physical_output_ready(&[real], &[], &[]));

    // Zero-sized source mode is not ready.
    let mut zero_modes = modes.clone();
    zero_modes[0].Anonymous.sourceMode.width = 0;
    assert!(!physical_output_ready(&[real], &zero_modes, &[]));

    // Forced-availability placeholder is neither active nor ready.
    real.targetInfo.statusFlags = 0x0000_0004;
    assert!(!has_physical_active_output(&[real], &[]));
    assert!(!physical_output_ready(&[real], &modes, &[]));

    // Indirect virtual technology is never counted as physical.
    real.targetInfo.statusFlags = 0;
    real.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL;
    assert!(!has_physical_active_output(&[real], &[]));
    assert!(!physical_output_ready(&[real], &modes, &[]));

    // Separate physical output alongside managed virtual display still qualifies.
    let vdisp_path = mk_ccd_path(99, 1, 0, 60, true, 0);
    let mut mixed_modes = Vec::new();
    let phys_path = mk_physical_path(&mut mixed_modes, 10, 300, 0, 0, 2560, 1600, 240);
    let managed_v = mk_managed_vdisp("v1", 99, 1);
    assert!(has_physical_active_output(&[vdisp_path, phys_path], &[managed_v.clone()]));
    assert!(physical_output_ready(&[vdisp_path, phys_path], &mixed_modes, &[managed_v]));
}

#[test]
fn active_mode_matches_returns_false_for_missing_device() {
    let spec = VdisplaySpec { width: 1920, height: 1080, hz: 60, dpi_percent: 100 };
    assert!(!active_mode_matches("", spec));
    assert!(!active_mode_matches(r"\\.\DISPLAY_MATRIX_NONEXISTENT", spec));
}

#[test]
fn capabilities_structs_preserve_fields() {
    let vcaps = VdisplayCapabilities { supported: true, max_displays: MAX_VIRTUAL_DISPLAYS as u8 };
    assert!(vcaps.supported);
    assert_eq!(vcaps.max_displays, MAX_VIRTUAL_DISPLAYS as u8);

    let vcaps_off = VdisplayCapabilities { supported: false, max_displays: 0 };
    assert!(!vcaps_off.supported);
    assert_eq!(vcaps_off.max_displays, 0);

    let pcaps_default = PrivacyCapabilities::default();
    assert!(!pcaps_default.overlay);
    assert!(!pcaps_default.physical);

    let pcaps = PrivacyCapabilities { overlay: true, physical: false };
    assert!(pcaps.overlay);
    assert!(!pcaps.physical);
}

#[test]
fn privacy_preferred_spec_and_grace_cancel_invariants() {
    let auto_spec = VdisplaySpec { width: 1920, height: 1080, hz: 60, dpi_percent: 100 };
    let saved_spec = VdisplaySpec { width: 2560, height: 1440, hz: 120, dpi_percent: 125 };

    let mk_hello = |auto_mode: u8| VdisplayHello {
        auto_spec,
        auto_mode,
        saved_spec,
        last_display_id: String::new(),
        read_only: false,
        auto_privacy: false,
        rejoin: false,
        prefer_physical: false,
    };

    assert_eq!(preferred_spec(&mk_hello(0)), None);
    assert_eq!(preferred_spec(&mk_hello(1)), Some(auto_spec));
    assert_eq!(preferred_spec(&mk_hello(2)), Some(saved_spec));
    assert_eq!(preferred_spec(&mk_hello(PRIVACY_CUSTOM_ONLY)), Some(saved_spec));
    assert_eq!(preferred_spec(&mk_hello(99)), None);

    assert!(should_cancel_grace("peer-a", "peer-a"));
    assert!(!should_cancel_grace("peer-a", "peer-b"));
    assert!(!should_cancel_grace("", ""));
    assert!(!should_cancel_grace("", "peer-a"));
    assert!(!should_cancel_grace("peer-a", ""));
}

#[test]
fn protocol_prefer_physical_and_set_privacy_screen_invariants() {
    let hello = VdisplayHello::default();
    assert!(!hello.prefer_physical);

    let hello_phys = VdisplayHello { prefer_physical: true, ..Default::default() };
    assert!(hello_phys.prefer_physical);

    for (on, prefer_physical) in [(false, false), (false, true), (true, false), (true, true)] {
        let msg = Msg::SetPrivacyScreen { on, prefer_physical };
        let encoded = msg.encode();
        assert_eq!(encoded, vec![0, 0, 0, 3, 85, u8::from(on), u8::from(prefer_physical)]);
        assert_eq!(Msg::decode(&encoded[4..]).unwrap(), msg);
    }

    for invalid in [&[85u8][..], &[85, 1], &[85, 2, 0], &[85, 1, 2], &[85, 1, 0, 0]] {
        assert!(Msg::decode(invalid).is_err(), "payload {invalid:?} must be rejected");
    }
}
