use anyhow::{Result, anyhow, bail};
use sha2::{Digest, Sha256};
use windows::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL,
            DISPLAYCONFIG_PATH_INFO, QDC_ONLY_ACTIVE_PATHS, QDC_VIRTUAL_MODE_AWARE,
        },
        Foundation::LUID,
        Graphics::Gdi::{
            CDS_TYPE, CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
            DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
            EnumDisplaySettingsW,
        },
    },
    core::HSTRING,
};

use super::config::VirtualDisplayInfo;
use crate::ccd::{
    self, query_display_config_raw, query_monitor_dpi_info, same_luid, set_monitor_dpi, source_rect,
};

const FORCED_AVAILABILITY_MASK: u32 = 0x0000_0004 | 0x0000_0008 | 0x0000_0010;

#[derive(Clone, Debug)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct ActivePath {
    pub(crate) device_name: String,
    pub(crate) placeholder: bool,
    pub(super) source_adapter_luid: LUID,
    pub(super) adapter_luid: LUID,
    pub(super) source_id: u32,
    pub(super) target_id: u32,
}

impl ActivePath {
    pub(crate) fn unique<'a>(paths: &'a [Self], name: &str) -> Option<&'a Self> {
        if name.is_empty() { return None; }
        let mut it = paths.iter().filter(|p| !p.device_name.is_empty() && p.device_name.eq_ignore_ascii_case(name));
        let p = it.next()?;
        it.next().is_none().then_some(p)
    }

    pub(crate) fn physical_id(&self) -> Option<String> {
        let path = ccd::target_device_path(self.adapter_luid, self.target_id)?;
        Some(format!("monitor-{}", crate::term::encode_hex_32(&Sha256::digest(path.as_bytes()).into())))
    }

    pub(crate) fn dpi(&self) -> Option<(u16, u16, u16)> {
        query_monitor_dpi_info(self.source_adapter_luid, self.source_id)
    }

    pub(crate) fn apply_dpi(&self, percent: u16, current: u16, physical_id: Option<&str>) -> Result<()> {
        let same = |p: &Self| {
            p.source_id == self.source_id && same_luid(p.source_adapter_luid, self.source_adapter_luid)
                && TargetKey::from_path(p) == TargetKey::from_path(self)
                && physical_id.is_none_or(|id| p.physical_id().as_deref() == Some(id))
        };
        if !Self::unique(&list_active_paths_result()?, &self.device_name).is_some_and(same)
            || !set_monitor_dpi(self.source_adapter_luid, self.source_id, percent, Some(current))
        { bail!("Cannot set {} to {percent}%", self.device_name); }
        if Self::unique(&list_active_paths_result()?, &self.device_name).filter(|p| same(p)).and_then(Self::dpi).map(|i| i.0) != Some(percent) {
            bail!("Windows did not confirm {percent}% on {}", self.device_name);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TargetKey { pub(crate) luid_low: u32, pub(crate) luid_high: i32, pub(crate) target_id: u32 }

impl TargetKey {
    pub(crate) fn from_parts(luid: LUID, target_id: u32) -> Self { Self { luid_low: luid.LowPart, luid_high: luid.HighPart, target_id } }
    pub(super) fn from_path(p: &ActivePath) -> Self { Self::from_parts(p.adapter_luid, p.target_id) }
    pub(super) fn from_raw(p: &DISPLAYCONFIG_PATH_INFO) -> Self { Self::from_parts(p.targetInfo.adapterId, p.targetInfo.id) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DisplayModeInfo { pub(super) width: u32, pub(super) height: u32, pub(super) hz: u32 }

pub(crate) fn is_headless_placeholder_path(path: &DISPLAYCONFIG_PATH_INFO) -> bool {
    !path.targetInfo.targetAvailable.as_bool() || (path.targetInfo.statusFlags & FORCED_AVAILABILITY_MASK) != 0
}

pub(crate) fn has_physical_active_output(paths: &[DISPLAYCONFIG_PATH_INFO], managed: &[VirtualDisplayInfo]) -> bool {
    paths.iter().any(|p| is_physical_output_path(p, managed))
}

pub(super) fn has_physical_active_output_keys(paths: &[DISPLAYCONFIG_PATH_INFO], managed: &[TargetKey]) -> bool {
    paths.iter().any(|p| is_physical_output_path_keys(p, managed))
}

pub(crate) fn physical_output_ready(paths: &[DISPLAYCONFIG_PATH_INFO], modes: &[DISPLAYCONFIG_MODE_INFO], managed: &[VirtualDisplayInfo]) -> bool {
    paths.iter().any(|p| is_physical_output_path(p, managed) && source_rect(p, modes).is_some_and(|(_, _, w, h)| w > 0 && h > 0))
}

fn is_physical_output_path(p: &DISPLAYCONFIG_PATH_INFO, managed: &[VirtualDisplayInfo]) -> bool {
    if is_headless_placeholder_path(p) || p.targetInfo.outputTechnology == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL { return false; }
    !managed.iter().any(|v| same_logical_target(p, TargetKey::from_parts(v.adapter_luid, v.target_id)))
}

pub(super) fn is_physical_output_path_keys(p: &DISPLAYCONFIG_PATH_INFO, managed: &[TargetKey]) -> bool {
    if is_headless_placeholder_path(p) || p.targetInfo.outputTechnology == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL { return false; }
    !managed.iter().any(|&k| same_logical_target(p, k))
}

/// Verifies that every managed virtual target is active and does not share a source
/// with any other active path. Unmanaged physical Clone groups are intentionally allowed.
pub(super) fn managed_sources_distinct(active: &[DISPLAYCONFIG_PATH_INFO], managed: &[TargetKey]) -> bool {
    for &key in managed {
        let Some((idx, path)) = active.iter().enumerate().find(|(_, p)| same_logical_target(p, key)) else {
            return false;
        };
        let shared = active.iter().enumerate().any(|(j, other)| {
            j != idx
                && same_luid(other.sourceInfo.adapterId, path.sourceInfo.adapterId)
                && other.sourceInfo.id == path.sourceInfo.id
        });
        if shared {
            return false;
        }
    }
    true
}

pub(super) fn matches_exact_targets(active: &[DISPLAYCONFIG_PATH_INFO], required: &[TargetKey]) -> bool {
    if active.len() != required.len() { return false; }
    let mut matched = vec![false; active.len()];
    for &key in required {
        let Some(pos) = active.iter().enumerate().position(|(i, p)| !matched[i] && same_logical_target(p, key)) else {
            return false;
        };
        matched[pos] = true;
    }
    true
}

pub(super) fn active_paths_from_raw(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    mut resolve_name: impl FnMut(&DISPLAYCONFIG_PATH_INFO) -> Option<String>,
) -> Vec<ActivePath> {
    paths.iter().map(|p| ActivePath {
        device_name: resolve_name(p).unwrap_or_default(),
        placeholder: is_headless_placeholder_path(p),
        source_adapter_luid: p.sourceInfo.adapterId, adapter_luid: p.targetInfo.adapterId,
        source_id: p.sourceInfo.id, target_id: p.targetInfo.id,
    }).collect()
}

pub(crate) fn active_path_snapshot() -> Result<(Vec<ActivePath>, bool)> {
    let (paths, _) = query_display_config_raw(QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE)?;
    Ok((active_paths_from_raw(&paths, ccd::source_device_name), paths.iter().any(|p| !is_headless_placeholder_path(p))))
}

pub(crate) fn list_active_paths_result() -> Result<Vec<ActivePath>> { Ok(active_path_snapshot()?.0) }
pub(crate) fn list_active_paths() -> Vec<ActivePath> { list_active_paths_result().unwrap_or_default() }

pub(crate) fn same_logical_key(a: TargetKey, b: TargetKey) -> bool {
    a == b
        || (a.luid_low == b.luid_low
            && a.luid_high == b.luid_high
            && (a.target_id & 0x00FF_FFFF) == (b.target_id & 0x00FF_FFFF))
}

pub(crate) fn same_logical_target(p: &DISPLAYCONFIG_PATH_INFO, key: TargetKey) -> bool {
    same_logical_key(TargetKey::from_raw(p), key)
}

fn source_unused(p: &DISPLAYCONFIG_PATH_INFO, used: &[DISPLAYCONFIG_PATH_INFO]) -> bool {
    !used.iter().any(|u| {
        same_luid(u.sourceInfo.adapterId, p.sourceInfo.adapterId) && u.sourceInfo.id == p.sourceInfo.id
    })
}

pub(super) fn find_ready_target_path_with(
    all: &[DISPLAYCONFIG_PATH_INFO],
    key: TargetKey,
    used: &[DISPLAYCONFIG_PATH_INFO],
    mut target_path: impl FnMut(LUID, u32) -> Option<String>,
) -> Option<DISPLAYCONFIG_PATH_INFO> {
    if let Some(p) = all.iter().copied().find(|p| {
        TargetKey::from_raw(p) == key
            && p.targetInfo.targetAvailable.as_bool()
            && same_luid(p.sourceInfo.adapterId, p.targetInfo.adapterId)
            && source_unused(p, used)
    }) {
        return Some(p);
    }
    if let Some(p) = all.iter().copied().find(|p| {
        TargetKey::from_raw(p) == key && p.targetInfo.targetAvailable.as_bool() && source_unused(p, used)
    }) {
        return Some(p);
    }
    // Windows 11 WDDM 3.x may virtualize a cloned IddCx target on the same adapter
    // with a high-byte prefix (e.g. 0x04000101 for target 257) and omit the raw ID.
    if let Some(p) = all.iter().copied().find(|p| {
        same_logical_target(p, key)
            && p.targetInfo.targetAvailable.as_bool()
            && same_luid(p.sourceInfo.adapterId, p.targetInfo.adapterId)
            && source_unused(p, used)
    }) {
        return Some(p);
    }
    if let Some(p) = all.iter().copied().find(|p| {
        same_logical_target(p, key) && p.targetInfo.targetAvailable.as_bool() && source_unused(p, used)
    }) {
        return Some(p);
    }
    // Cross-adapter clone maps a newly arrived indirect display onto the render GPU
    // (e.g. targetId 0x03000103) and marks the native IddCx path targetAvailable=false,
    // while both targets report the same monitorDevicePath.
    let native = all.iter().copied().find(|p| TargetKey::from_raw(p) == key && source_unused(p, used))?;
    let dev_path = target_path(native.targetInfo.adapterId, native.targetInfo.id)?;
    let cloned_available = all.iter().any(|p| {
        TargetKey::from_raw(p) != key
            && p.targetInfo.targetAvailable.as_bool()
            && target_path(p.targetInfo.adapterId, p.targetInfo.id).as_deref() == Some(dev_path.as_str())
    });
    cloned_available.then_some(native)
}

pub(super) fn query_display_mode(device_name: &str) -> Option<DisplayModeInfo> {
    if device_name.is_empty() { return None; }
    let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    let wide = HSTRING::from(device_name);
    let ok = unsafe { EnumDisplaySettingsW(&wide, ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool();
    (ok && dm.dmPelsWidth > 0 && dm.dmPelsHeight > 0).then_some(DisplayModeInfo { width: dm.dmPelsWidth, height: dm.dmPelsHeight, hz: dm.dmDisplayFrequency })
}

pub(super) fn apply_target_mode(device_name: &str, w: u32, h: u32, hz: u32, persist: bool) -> Result<()> {
    if let Some(cur) = query_display_mode(device_name) && cur.width == w && cur.height == h && refresh_matches(cur.hz, hz) { return Ok(()); }
    let (wide, flags) = (HSTRING::from(device_name), if persist { CDS_UPDATEREGISTRY } else { CDS_TYPE(0) });
    let try_set = |with_hz: bool| {
        let dm = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16, dmPelsWidth: w, dmPelsHeight: h, dmDisplayFrequency: hz,
            dmFields: if with_hz { DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY } else { DM_PELSWIDTH | DM_PELSHEIGHT },
            ..Default::default()
        };
        unsafe { ChangeDisplaySettingsExW(&wide, Some(&dm), None, flags, None) }
    };
    let r = try_set(true);
    if r == DISP_CHANGE_SUCCESSFUL { return Ok(()); }
    let r2 = try_set(false);
    if r2 == DISP_CHANGE_SUCCESSFUL { return Ok(()); }
    Err(anyhow!("设置虚拟屏模式 {w}×{h}@{hz}Hz 失败 (with_hz={r:?}, fallback={r2:?})"))
}

pub(super) fn refresh_matches(observed: u32, wanted: u32) -> bool {
    observed > 1 && (observed == wanted || u32::from(crate::monitors::normalize_refresh_hz(observed)) == wanted)
}

pub(crate) fn active_mode_matches(name: &str, spec: crate::proto::VdisplaySpec) -> bool {
    query_display_mode(name).is_some_and(|m| m.width == u32::from(spec.width) && m.height == u32::from(spec.height) && refresh_matches(m.hz, u32::from(spec.hz)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::BOOL;

    fn path_with(adapter: u32, target: u32, avail: bool) -> DISPLAYCONFIG_PATH_INFO {
        let mut p = DISPLAYCONFIG_PATH_INFO::default();
        p.sourceInfo.adapterId = LUID { LowPart: adapter, HighPart: 0 };
        p.targetInfo.adapterId = LUID { LowPart: adapter, HighPart: 0 };
        p.targetInfo.id = target;
        p.targetInfo.targetAvailable = BOOL::from(avail);
        p
    }

    #[test]
    fn find_ready_target_matches_cross_adapter_clone_by_device_path() {
        let native = path_with(114555, 259, false);
        let cloned = path_with(69863, 0x0300_0103, true);
        let panel = path_with(69863, 0x0080_0050, true);
        let key = TargetKey::from_parts(LUID { LowPart: 114555, HighPart: 0 }, 259);
        let found = find_ready_target_path_with(&[panel, cloned, native], key, &[], |luid, id| match (luid.LowPart, id) {
            (114555, 259) | (69863, 0x0300_0103) => Some("\\\\?\\display#smkd1ce#uid259".into()),
            (69863, 0x0080_0050) => Some("\\\\?\\display#edo1420#uid".into()),
            _ => None,
        });
        assert!(found.is_some());
        assert_eq!(TargetKey::from_raw(&found.unwrap()), key);
    }

    #[test]
    fn find_ready_target_matches_same_adapter_virtualized_clone_id() {
        let virtualized = path_with(114555, 0x0400_0101, true);
        let other = path_with(114555, 262, true);
        let key = TargetKey::from_parts(LUID { LowPart: 114555, HighPart: 0 }, 257);
        let found = find_ready_target_path_with(&[other, virtualized], key, &[], |_, _| None);
        assert!(found.is_some());
        assert_eq!(found.unwrap().targetInfo.id, 0x0400_0101);
        assert!(same_logical_target(&found.unwrap(), key));
    }

    #[test]
    fn find_ready_target_ignores_unattached_target() {
        let native = path_with(114555, 259, false);
        let panel = path_with(69863, 0x0080_0050, true);
        let key = TargetKey::from_parts(LUID { LowPart: 114555, HighPart: 0 }, 259);
        let found = find_ready_target_path_with(&[panel, native], key, &[], |luid, id| match (luid.LowPart, id) {
            (69863, 0x0080_0050) => Some("\\\\?\\display#edo1420#uid".into()),
            _ => None,
        });
        assert!(found.is_none());
    }

    #[test]
    fn find_ready_target_skips_used_source_id() {
        let mut src0 = path_with(114555, 260, true);
        src0.sourceInfo.id = 0;
        let mut src1 = path_with(114555, 260, true);
        src1.sourceInfo.id = 1;
        let mut existing = path_with(114555, 259, true);
        existing.sourceInfo.id = 0;
        let key = TargetKey::from_parts(LUID { LowPart: 114555, HighPart: 0 }, 260);
        let found = find_ready_target_path_with(&[src0, src1], key, &[existing], |_, _| None).unwrap();
        assert_eq!(found.sourceInfo.id, 1);
    }
}
