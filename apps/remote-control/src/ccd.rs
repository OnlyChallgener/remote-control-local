//! Windows display configuration: query snapshots and apply only the caller's requested changes.

use std::mem::size_of;
use anyhow::Result;
use windows::Win32::{
    Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
        DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TOPOLOGY_CLONE,
        DISPLAYCONFIG_TOPOLOGY_ID, DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo,
        GetDisplayConfigBufferSizes, QDC_DATABASE_CURRENT, QDC_ONLY_ACTIVE_PATHS, QDC_VIRTUAL_MODE_AWARE,
        QDC_VIRTUAL_REFRESH_RATE_AWARE, QUERY_DISPLAY_CONFIG_FLAGS, QueryDisplayConfig,
        SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VIRTUAL_MODE_AWARE, SDC_VIRTUAL_REFRESH_RATE_AWARE,
        SET_DISPLAY_CONFIG_FLAGS, SetDisplayConfig,
    },
    Foundation::{
        ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
        ERROR_SUCCESS, LUID, WIN32_ERROR,
    },
};
use crate::proto::DPI_SCALE_STEPS;

type Config = (Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>);
type QueryError = (&'static str, WIN32_ERROR);

fn config_buffers(paths: u32, modes: u32) -> Config {
    // On a headless PC inactive paths may report zero modes, but Windows rejects a zero-sized buffer.
    let modes = if paths == 0 { 0 } else { modes.max(1) };
    (vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize],
     vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize])
}

fn query_config(flags: QUERY_DISPLAY_CONFIG_FLAGS, mut topology: Option<&mut DISPLAYCONFIG_TOPOLOGY_ID>) -> Result<Config, QueryError> {
    for _ in 0..4 {
        let (mut np, mut nm) = (0, 0);
        let rc = unsafe { GetDisplayConfigBufferSizes(flags, &mut np, &mut nm) };
        if rc != ERROR_SUCCESS { return Err(("GetDisplayConfigBufferSizes", rc)); }
        let (mut paths, mut modes) = config_buffers(np, nm);
        if paths.is_empty() { return Ok((paths, modes)); }
        nm = modes.len() as u32;
        let rc = unsafe {
            QueryDisplayConfig(flags, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(),
                topology.as_deref_mut().map(std::ptr::from_mut))
        };
        if rc == ERROR_SUCCESS {
            paths.truncate(np as usize);
            modes.truncate(nm as usize);
            return Ok((paths, modes));
        }
        if rc != ERROR_INSUFFICIENT_BUFFER { return Err(("QueryDisplayConfig", rc)); }
    }
    Err(("QueryDisplayConfig", ERROR_INSUFFICIENT_BUFFER))
}

fn query_error((api, rc): QueryError) -> anyhow::Error {
    anyhow::Error::new(windows::core::Error::from_hresult(rc.to_hresult()))
        .context(format!("{api} failed: {rc:?}"))
}

pub(crate) fn query_display_config_raw(flags: QUERY_DISPLAY_CONFIG_FLAGS) -> Result<Config> {
    query_config(flags, None).map_err(query_error)
}

pub(crate) fn query_active_config() -> Result<Config> {
    // Recovery markers store plain mode indices, not virtual-aware packed indices.
    query_display_config_raw(QDC_ONLY_ACTIVE_PATHS)
}

pub(crate) fn current_topology_is_clone() -> bool {
    let mut id = DISPLAYCONFIG_TOPOLOGY_ID::default();
    query_config(QDC_DATABASE_CURRENT, Some(&mut id)).is_ok() && id == DISPLAYCONFIG_TOPOLOGY_CLONE
}

fn query_supplied_topology_with<T>(
    base: QUERY_DISPLAY_CONFIG_FLAGS,
    mut query: impl FnMut(QUERY_DISPLAY_CONFIG_FLAGS) -> Result<T, QueryError>,
) -> Result<(T, SET_DISPLAY_CONFIG_FLAGS)> {
    // Win10 can accept a flag at GetDisplayConfigBufferSizes and reject it at QueryDisplayConfig.
    for (qdc, sdc) in [
        (QDC_VIRTUAL_MODE_AWARE | QDC_VIRTUAL_REFRESH_RATE_AWARE, SDC_VIRTUAL_MODE_AWARE | SDC_VIRTUAL_REFRESH_RATE_AWARE),
        (QDC_VIRTUAL_MODE_AWARE, SDC_VIRTUAL_MODE_AWARE),
    ] {
        match query(base | qdc) {
            Ok(data) => return Ok((data, SDC_USE_SUPPLIED_DISPLAY_CONFIG | sdc)),
            Err((_, rc)) if rc == ERROR_INVALID_PARAMETER || rc == ERROR_NOT_SUPPORTED => {}
            Err(err) => return Err(query_error(err)),
        }
    }
    Ok((query(base).map_err(query_error)?, SDC_USE_SUPPLIED_DISPLAY_CONFIG))
}

pub(crate) fn query_supplied_topology(base: QUERY_DISPLAY_CONFIG_FLAGS) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>, SET_DISPLAY_CONFIG_FLAGS)> {
    let ((paths, modes), flags) = query_supplied_topology_with(base, |flags| query_config(flags, None))?;
    Ok((paths, modes, flags))
}

pub(crate) fn set_display_config(paths: Option<&[DISPLAYCONFIG_PATH_INFO]>, modes: Option<&[DISPLAYCONFIG_MODE_INFO]>, flags: SET_DISPLAY_CONFIG_FLAGS) -> i32 {
    unsafe { SetDisplayConfig(paths, modes, flags) }
}


pub(crate) fn same_luid(a: LUID, b: LUID) -> bool {
    a.LowPart == b.LowPart && a.HighPart == b.HighPart
}

pub(crate) fn target_device_path(adapter_luid: LUID, target_id: u32) -> Option<String> {
    let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: adapter_luid,
            id: target_id,
        },
        ..Default::default()
    };
    if unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } != ERROR_SUCCESS.0 as i32 {
        return None;
    }
    let len = name.monitorDevicePath.iter().position(|&c| c == 0)?;
    if len == 0 { return None; }
    Some(String::from_utf16(&name.monitorDevicePath[..len]).ok()?.to_ascii_lowercase())
}

pub(crate) fn source_device_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
    unsafe {
        let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        if DisplayConfigGetDeviceInfo(&mut src_name.header) != ERROR_SUCCESS.0 as i32 {
            return None;
        }
        let len = src_name
            .viewGdiDeviceName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(src_name.viewGdiDeviceName.len());
        Some(String::from_utf16_lossy(&src_name.viewGdiDeviceName[..len]))
    }
}

fn source_mode_index(p: &DISPLAYCONFIG_PATH_INFO) -> usize {
    let raw = unsafe { p.sourceInfo.Anonymous.modeInfoIdx };
    if (p.flags & windows::Win32::Graphics::Gdi::DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE) != 0 {
        (raw >> 16) as usize
    } else {
        raw as usize
    }
}

/// Ensure remaining active paths form a contiguous desktop with one source anchored at `(0, 0)`.
/// Dropping a primary or middle monitor (such as a woken physical screen under privacy mode)
/// otherwise leaves non-origin or disconnected `sourceMode.position`s, which `SetDisplayConfig`
/// rejects with `ERROR_INVALID_PARAMETER` (87).
pub(crate) fn normalize_topology_positions(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &mut [DISPLAYCONFIG_MODE_INFO],
) {
    let mut idxs: Vec<usize> = Vec::new();
    for p in paths {
        let idx = source_mode_index(p);
        if idx < modes.len()
            && modes[idx].infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
            && !idxs.contains(&idx)
        {
            idxs.push(idx);
        }
    }
    if idxs.is_empty() {
        return;
    }
    let rect_of = |modes: &[DISPLAYCONFIG_MODE_INFO], idx: usize| -> (i32, i32, u32, u32) {
        let s = unsafe { modes[idx].Anonymous.sourceMode };
        (s.position.x, s.position.y, s.width, s.height)
    };
    let touch = |a: (i32, i32, u32, u32), b: (i32, i32, u32, u32)| -> bool {
        let (ax1, ay1, ax2, ay2) = (a.0 as i64, a.1 as i64, a.0 as i64 + a.2 as i64, a.1 as i64 + a.3 as i64);
        let (bx1, by1, bx2, by2) = (b.0 as i64, b.1 as i64, b.0 as i64 + b.2 as i64, b.1 as i64 + b.3 as i64);
        let x_overlap = ax1.max(bx1) < ax2.min(bx2);
        let y_overlap = ay1.max(by1) < ay2.min(by2);
        let x_touch = ax1.max(bx1) <= ax2.min(bx2);
        let y_touch = ay1.max(by1) <= ay2.min(by2);
        (x_touch && y_overlap) || (y_touch && x_overlap)
    };
    for _ in 1..idxs.len() {
        let component = |seed: usize| {
            let mut included = vec![false; idxs.len()];
            let mut stack = vec![seed];
            included[seed] = true;
            while let Some(u) = stack.pop() {
                let ru = rect_of(modes, idxs[u]);
                for v in 0..idxs.len() {
                    if !included[v] && touch(ru, rect_of(modes, idxs[v])) {
                        included[v] = true;
                        stack.push(v);
                    }
                }
            }
            included
        };
        let comp = component(0);
        if comp.iter().all(|&c| c) { break; }
        let mut best: Option<(i64, usize, i32, i32)> = None;
        for u in 0..idxs.len() {
            if !comp[u] { continue; }
            let a = rect_of(modes, idxs[u]);
            let (ax1, ay1, ax2, ay2) = (a.0 as i64, a.1 as i64, a.0 as i64 + a.2 as i64, a.1 as i64 + a.3 as i64);
            for v in 0..idxs.len() {
                if comp[v] { continue; }
                let b = rect_of(modes, idxs[v]);
                let (bx1, by1, bx2, by2) = (b.0 as i64, b.1 as i64, b.0 as i64 + b.2 as i64, b.1 as i64 + b.3 as i64);
                let mut dx = if bx1 > ax2 { ax2 - bx1 } else if bx2 < ax1 { ax1 - bx2 } else { 0 };
                let mut dy = if by1 > ay2 { ay2 - by1 } else if by2 < ay1 { ay1 - by2 } else { 0 };
                let shifted = ((b.0 as i64 + dx) as i32, (b.1 as i64 + dy) as i32, b.2, b.3);
                if !touch(a, shifted) {
                    if dx != 0 || ax1 == bx2 || ax2 == bx1 {
                        dy = ay1 - by1;
                    } else {
                        dx = ax1 - bx1;
                    }
                }
                let dist = dx.abs() + dy.abs();
                if best.is_none_or(|(d, _, _, _)| dist < d) {
                    best = Some((dist, v, dx as i32, dy as i32));
                }
            }
        }
        let Some((_, seed, dx, dy)) = best else { break; };
        let move_set = component(seed);
        for (&idx, mv) in idxs.iter().zip(move_set) {
            if mv {
                unsafe {
                    modes[idx].Anonymous.sourceMode.position.x += dx;
                    modes[idx].Anonymous.sourceMode.position.y += dy;
                }
            }
        }
    }
    let has_origin = idxs.iter().any(|&idx| {
        let p = unsafe { modes[idx].Anonymous.sourceMode.position };
        p.x == 0 && p.y == 0
    });
    if !has_origin {
        let anchor = unsafe { modes[idxs[0]].Anonymous.sourceMode.position };
        for &idx in &idxs {
            unsafe {
                modes[idx].Anonymous.sourceMode.position.x -= anchor.x;
                modes[idx].Anonymous.sourceMode.position.y -= anchor.y;
            }
        }
    }
}

pub(crate) fn source_rect(p: &DISPLAYCONFIG_PATH_INFO, modes: &[DISPLAYCONFIG_MODE_INFO]) -> Option<(i32, i32, u32, u32)> {
    let idx = source_mode_index(p);
    let m = modes.get(idx)?;
    if m.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE { return None; }
    let src = unsafe { m.Anonymous.sourceMode };
    Some((src.position.x, src.position.y, src.width, src.height))
}

// Undocumented DisplayConfig DPI packets used by Windows Settings.
const DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE: i32 = -3;
const DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE: i32 = -4;

#[repr(C)]
struct DisplayConfigDpiGet {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    min_scale_rel: i32,
    cur_scale_rel: i32,
    max_scale_rel: i32,
}

#[repr(C)]
struct DisplayConfigDpiSet {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    scale_rel: i32,
}

pub(crate) fn snap_dpi(target: u16) -> u16 {
    DPI_SCALE_STEPS
        .iter()
        .copied()
        .min_by_key(|&v| v.abs_diff(target))
        .unwrap_or(100)
}

fn read_dpi(adapter_luid: LUID, source_id: u32) -> Option<DisplayConfigDpiGet> {
    let mut get_pkt = DisplayConfigDpiGet {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE),
            size: size_of::<DisplayConfigDpiGet>() as u32,
            adapterId: adapter_luid,
            id: source_id,
        },
        min_scale_rel: 0,
        cur_scale_rel: 0,
        max_scale_rel: 0,
    };
    (unsafe { DisplayConfigGetDeviceInfo(&mut get_pkt.header) } == ERROR_SUCCESS.0 as i32).then_some(get_pkt)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DpiApply {
    Unchanged,
    Applied,
    Failed,
}

fn dpi_percent_from_rel(min_scale_rel: i32, cur_scale_rel: i32) -> Option<u16> {
    let recommended_idx = min_scale_rel.checked_neg()?;
    let cur_idx = recommended_idx.checked_add(cur_scale_rel)?;
    usize::try_from(cur_idx).ok().and_then(|i| DPI_SCALE_STEPS.get(i).copied())
}

/// Queries the current per-monitor DPI scaling percentage (e.g. `100`, `125`, `150`, `175`)
/// for a display source via `DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE`.
pub(crate) fn query_monitor_dpi(adapter_luid: LUID, source_id: u32) -> Option<u16> {
    query_monitor_dpi_info(adapter_luid, source_id).map(|info| info.0)
}

pub(crate) fn query_monitor_dpi_info(adapter_luid: LUID, source_id: u32) -> Option<(u16, u16, u16)> {
    let get_pkt = read_dpi(adapter_luid, source_id)?;
    let (min, cur, max) = (get_pkt.min_scale_rel, get_pkt.cur_scale_rel, get_pkt.max_scale_rel);
    if min > 0 || !(min..=max).contains(&cur) { return None; }
    let max_idx = max.checked_sub(min)? as usize;
    Some((dpi_percent_from_rel(min, cur)?, DPI_SCALE_STEPS[0], DPI_SCALE_STEPS[max_idx.min(DPI_SCALE_STEPS.len() - 1)]))
}

/// With an observed scale, restore exactly, without clamping or changing a source
/// that no longer reports that scale. New-display preferences may snap to a valid step.
pub(crate) fn set_monitor_dpi(adapter_luid: LUID, source_id: u32, target_percent: u16, exact_from: Option<u16>) -> bool {
    let target = if exact_from.is_some() { target_percent } else { snap_dpi(target_percent) };
    target_percent != 0 && apply_monitor_dpi(adapter_luid, source_id, target, exact_from) != DpiApply::Failed
}

fn compute_dpi_scale_rel(
    min_scale_rel: i32,
    cur_scale_rel: i32,
    max_scale_rel: i32,
    target_percent: u16,
    exact_from: Option<u16>,
) -> Option<(i32, bool)> {
    if min_scale_rel > max_scale_rel { return None; }
    let recommended_idx = min_scale_rel.checked_neg()?;
    let target_idx = DPI_SCALE_STEPS
        .iter()
        .position(|&v| v == target_percent)
        .map(|i| i as i32)?;
    let requested = target_idx.checked_sub(recommended_idx)?;
    // Restoring a user's existing scale must not clamp it to a *different* value,
    // or overwrite a change that happened since we measured it.
    if let Some(observed) = exact_from
        && (dpi_percent_from_rel(min_scale_rel, cur_scale_rel) != Some(observed)
            || !(min_scale_rel..=max_scale_rel).contains(&requested))
    { return None; }
    let rel = requested.clamp(min_scale_rel, max_scale_rel);
    Some((rel, rel != cur_scale_rel))
}

/// Immediately sets per-monitor DPI scaling (`target_percent` in `DPI_SCALE_STEPS`)
/// using Windows' `DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE` packet. Skips the
/// write when the monitor is already at the requested scale.
pub(crate) fn apply_monitor_dpi(adapter_luid: LUID, source_id: u32, target_percent: u16, exact_from: Option<u16>) -> DpiApply {
    let Some(get_pkt) = read_dpi(adapter_luid, source_id) else { return DpiApply::Failed; };
    let Some((rel, needs_change)) = compute_dpi_scale_rel(
        get_pkt.min_scale_rel,
        get_pkt.cur_scale_rel,
        get_pkt.max_scale_rel,
        target_percent,
        exact_from,
    ) else {
        return DpiApply::Failed;
    };
    if !needs_change {
        return DpiApply::Unchanged;
    }

    let mut set_pkt = DisplayConfigDpiSet {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE),
            size: size_of::<DisplayConfigDpiSet>() as u32,
            adapterId: adapter_luid,
            id: source_id,
        },
        scale_rel: rel,
    };
    if unsafe { DisplayConfigSetDeviceInfo(&mut set_pkt.header) } == ERROR_SUCCESS.0 as i32 {
        DpiApply::Applied
    } else {
        DpiApply::Failed
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Devices::Display::QDC_ALL_PATHS;

    #[test]
    fn headless_query_buffers_distinguish_empty_and_inactive_paths() {
        let (paths, modes) = config_buffers(0, 0);
        assert!(paths.is_empty() && modes.is_empty());
        let (paths, modes) = config_buffers(2, 0);
        assert_eq!((paths.len(), modes.len()), (2, 1));
    }


    #[test]
    fn dpi_scale_rel_skips_redundant_writes() {
        // Recommended 100% (min=0), currently 100% (cur=0): asking for 100% is a no-op.
        assert_eq!(compute_dpi_scale_rel(0, 0, 4, 100, None), Some((0, false)));
        // Asking for 150% (index 2) needs change to rel=2.
        assert_eq!(compute_dpi_scale_rel(0, 0, 4, 150, None), Some((2, true)));
        // Recommended 150% (min=-2), currently 100% (cur=-2): asking for 100% is a no-op.
        assert_eq!(compute_dpi_scale_rel(-2, -2, 2, 100, None), Some((-2, false)));
        // Recommended 150% (min=-2), currently 150% (cur=0): asking for 100% changes to -2.
        assert_eq!(compute_dpi_scale_rel(-2, 0, 2, 100, None), Some((-2, true)));
        // Clamped to max_scale_rel and compared against cur_scale_rel.
        assert_eq!(compute_dpi_scale_rel(0, 2, 2, 300, None), Some((2, false)));
        // Invalid step returns None.
        assert_eq!(compute_dpi_scale_rel(0, 0, 4, 110, None), None);
        assert_eq!(snap_dpi(500), 500);
    }

    #[test]
    fn restore_reused_virtual_dpi_is_exact_and_preserves_later_edits() {
        // Before the switch this screen was at 125%; Windows then reported 225%.
        assert_eq!(compute_dpi_scale_rel(-3, 2, 3, 125, Some(225)), Some((-2, true)));
        assert_eq!(compute_dpi_scale_rel(-3, -2, 3, 125, Some(225)), None);
        // A different device limit must never turn a request to restore 350% into 150%.
        assert_eq!(compute_dpi_scale_rel(0, 0, 2, 350, Some(100)), None);
        assert_eq!(compute_dpi_scale_rel(0, 0, 8, 350, Some(100)), Some((8, true)));
    }

    #[test]
    fn dpi_percent_from_rel_decodes_steps() {
        // Recommended 100% (min=0), current 100% (cur=0) -> 100.
        assert_eq!(dpi_percent_from_rel(0, 0), Some(100));
        // Recommended 175% (min=-3), current 175% (cur=0) -> 175.
        assert_eq!(dpi_percent_from_rel(-3, 0), Some(175));
        // Recommended 175% (min=-3), current 150% (cur=-1) -> 150.
        assert_eq!(dpi_percent_from_rel(-3, -1), Some(150));
        // Recommended 175% (min=-3), current 200% (cur=1) -> 200.
        assert_eq!(dpi_percent_from_rel(-3, 1), Some(200));
        // Out of bounds returns None.
        assert_eq!(dpi_percent_from_rel(0, -1), None);
        assert_eq!(dpi_percent_from_rel(0, 99), None);
    }

    #[test]
    fn query_supplied_topology_degrades_cleanly_on_win10_flag_rejection() {
        use windows::Win32::{
            Devices::Display::{
                QDC_VIRTUAL_REFRESH_RATE_AWARE, SDC_VIRTUAL_MODE_AWARE,
                SDC_VIRTUAL_REFRESH_RATE_AWARE,
            },
            Foundation::{ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED},
        };

        // Win10: QDC_VIRTUAL_REFRESH_RATE_AWARE is rejected by QueryDisplayConfig with 87.
        let mut seen = Vec::new();
        let (tag, flags) = query_supplied_topology_with(QDC_ALL_PATHS, |qdc| {
            seen.push(qdc);
            if (qdc.0 & QDC_VIRTUAL_REFRESH_RATE_AWARE.0) != 0 {
                Err(("QueryDisplayConfig", ERROR_INVALID_PARAMETER))
            } else {
                Ok("win10-vma")
            }
        })
        .unwrap();
        assert_eq!(tag, "win10-vma");
        assert_eq!(flags, SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_VIRTUAL_MODE_AWARE);
        assert_eq!(
            seen,
            vec![
                QDC_ALL_PATHS | QDC_VIRTUAL_MODE_AWARE | QDC_VIRTUAL_REFRESH_RATE_AWARE,
                QDC_ALL_PATHS | QDC_VIRTUAL_MODE_AWARE,
            ]
        );

        // Deeper fallback: both modifier flags rejected -> falls back to plain base_qdc.
        let mut seen_plain = Vec::new();
        let (tag, flags) = query_supplied_topology_with(QDC_ONLY_ACTIVE_PATHS, |qdc| {
            seen_plain.push(qdc);
            if qdc != QDC_ONLY_ACTIVE_PATHS {
                Err(("QueryDisplayConfig", ERROR_NOT_SUPPORTED))
            } else {
                Ok("plain")
            }
        })
        .unwrap();
        assert_eq!(tag, "plain");
        assert_eq!(flags, SDC_USE_SUPPLIED_DISPLAY_CONFIG);
        assert_eq!(seen_plain.len(), 3);

        // Win11: succeeds on the first attempt with full VRR flags.
        let mut win11_calls = 0;
        let (tag, flags) = query_supplied_topology_with(QDC_ALL_PATHS, |_| {
            win11_calls += 1;
            Ok("win11-vrr")
        })
        .unwrap();
        assert_eq!(tag, "win11-vrr");
        assert_eq!(
            flags,
            SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_VIRTUAL_MODE_AWARE | SDC_VIRTUAL_REFRESH_RATE_AWARE
        );
        assert_eq!(win11_calls, 1);

        // Non-flag error (e.g. ERROR_ACCESS_DENIED) must fail immediately without downgrading.
        let mut err_calls = 0;
        let err = query_supplied_topology_with::<()>(QDC_ALL_PATHS, |_| {
            err_calls += 1;
            Err(("QueryDisplayConfig", ERROR_ACCESS_DENIED))
        })
        .unwrap_err();
        assert_eq!(err_calls, 1);
        assert!(format!("{err:#}").contains("QueryDisplayConfig failed"));
        assert_eq!(err.downcast_ref::<windows::core::Error>().unwrap().code(), ERROR_ACCESS_DENIED.to_hresult());
    }

}
