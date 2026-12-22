//! Lightweight desktop icon layout guard for virtual display attach/detach.
//!
//! Uses official Windows Shell COM (`IShellWindows` -> `IShellBrowser` ->
//! `IFolderView2`) — no memory injection into `explorer.exe`. In service mode
//! (`SYSTEM`), delegates snapshot/restore to a short-lived console-user child
//! process (`remote-control desktop-icons <snapshot|restore>`), matching the
//! existing `clip-files` pattern.

use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use windows::{
    Win32::{
        Foundation::{LPARAM, POINT, RECT, S_FALSE, S_OK},
        Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR},
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IServiceProvider,
            },
            Variant::VARIANT,
        },
        UI::{
            Shell::{
                Common::ITEMIDLIST, FWF_AUTOARRANGE, IFolderView2, IShellBrowser, IShellWindows,
                SHGetNameFromIDList, SID_STopLevelBrowser, SIGDN_DESKTOPABSOLUTEPARSING,
                SVGIO_ALLVIEW, SVSI_POSITIONITEM, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
            },
            WindowsAndMessaging::{GetSystemMetrics, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN},
        },
    },
    core::{BOOL, Interface},
};

use crate::log;

/// Saved `(parsing_name, screen_x, screen_y)` in virtual-desktop screen pixels.
pub type Snapshot = Vec<(String, i32, i32)>;

/// Ignore sub-cell grid spacing jitter (e.g. a few pixels when Windows tweaks
/// row height for a taller virtual display) and only reposition icons that
/// actually jumped out of place.
const DRIFT_THRESHOLD_PX: i32 = 24;

/// How long an in-flight snapshot is reused if a close happens right after an
/// attach (before the delayed restore had a chance to run).
const RECENT_SNAP_TTL: Duration = Duration::from_secs(3);

static RESTORE_GEN: AtomicU64 = AtomicU64::new(0);
static PENDING_RESTORE: Mutex<Option<(u64, Snapshot)>> = Mutex::new(None);
static AUTO_GUARD_PAUSED: AtomicUsize = AtomicUsize::new(0);
static RECENT_SNAP: Mutex<Option<(Instant, Snapshot)>> = Mutex::new(None);

/// RAII guard that pauses automatic icon capture/restore hooks used by
/// `vdisplay` while a higher-level transition (such as privacy screen) owns
/// the full display topology and icon lifecycle.
pub struct AutoGuardPause;

impl Drop for AutoGuardPause {
    fn drop(&mut self) {
        *RECENT_SNAP.lock().unwrap() = None;
        AUTO_GUARD_PAUSED.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Pauses `capture()` / `schedule_restore()` used by `vdisplay`, cancels any
/// in-flight delayed restore, and clears cached snapshots until the returned
/// guard is dropped.
pub fn pause_auto_guard() -> AutoGuardPause {
    AUTO_GUARD_PAUSED.fetch_add(1, Ordering::AcqRel);
    {
        let _pending = PENDING_RESTORE.lock().unwrap();
        RESTORE_GEN.fetch_add(1, Ordering::AcqRel);
    }
    *RECENT_SNAP.lock().unwrap() = None;
    AutoGuardPause
}

fn capture_uncached() -> Option<Snapshot> {
    let snap = if crate::desktop::enabled() {
        capture_via_user_child()
    } else {
        capture_local().ok().flatten()
    };
    snap.filter(|s| !s.is_empty())
}

/// Captures a fresh snapshot of desktop icon positions, bypassing `RECENT_SNAP`
/// and `pause_auto_guard`.
pub fn capture_now() -> Option<Snapshot> {
    capture_uncached()
}

/// Captures the current desktop icon layout before a virtual display change.
/// Returns `None` if auto-guard is paused, Auto-Arrange is enabled, no desktop
/// view is active (e.g. lock screen), or the snapshot fails.
pub fn capture() -> Option<Snapshot> {
    if AUTO_GUARD_PAUSED.load(Ordering::Acquire) > 0 {
        return None;
    }
    if let Some((at, snap)) = RECENT_SNAP.lock().unwrap().as_ref()
        && at.elapsed() < RECENT_SNAP_TTL
    {
        return Some(snap.clone());
    }
    let snap = capture_uncached();
    if let Some(ref s) = snap {
        *RECENT_SNAP.lock().unwrap() = Some((Instant::now(), s.clone()));
    }
    snap
}

/// Asynchronously restores any desktop icons that drifted after Explorer
/// processes `WM_DISPLAYCHANGE`. Non-blocking; a newer call supersedes an older
/// pending restore. Suppressed while `pause_auto_guard()` is held.
pub fn schedule_restore(snap: Option<Snapshot>) {
    if AUTO_GUARD_PAUSED.load(Ordering::Acquire) > 0 {
        return;
    }
    schedule_restore_inner(snap, &[450u64, 750], false, None);
}

/// Authoritative restore used by privacy screen turn-off / crash recovery.
/// Ignores `pause_auto_guard()`, clears any stale `RECENT_SNAP`, and when
/// `wait_for_unlock` is true waits until the user desktop (`Default`) is shown
/// again before running multiple settle passes.
pub fn schedule_restore_when_unlocked(snap: Option<Snapshot>, wait_for_unlock: bool) {
    schedule_restore_when_unlocked_persisted(snap, wait_for_unlock, None);
}

fn read_pending(path: &Path) -> Result<Option<Snapshot>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// Persist the destination journal before retiring a DPI or privacy source journal.
pub(crate) fn persist_pending(path: &Path, snap: &Snapshot) -> Result<()> {
    let mut pending = PENDING_RESTORE.lock().unwrap();
    persist_pending_locked(path, snap)?;
    RESTORE_GEN.fetch_add(1, Ordering::AcqRel);
    *pending = None;
    Ok(())
}

fn persist_pending_locked(path: &Path, snap: &Snapshot) -> Result<()> {
    crate::store::write_atomic(path, &serde_json::to_vec(snap)?)
}

pub(crate) fn take_pending_or_capture(path: Option<&Path>) -> Option<Snapshot> {
    {
        let mut pending = PENDING_RESTORE.lock().unwrap();
        RESTORE_GEN.fetch_add(1, Ordering::AcqRel);
        if let Some((_, snap)) = pending.take() {
            if let Some(path) = path && let Err(e) = persist_pending_locked(path, &snap) {
                log!("desktop-icons: could not preserve pending snapshot: {e:#}");
            }
            return Some(snap);
        }
        if let Some(path) = path {
            match read_pending(path) {
                Ok(Some(snap)) if !snap.is_empty() => return Some(snap),
                Ok(_) => {}
                Err(e) => log!("desktop-icons: could not read pending snapshot: {e:#}"),
            }
        }
    }
    capture_now()
}

// A newly durable DPI journal now owns this same original snapshot.
pub(crate) fn retire_handed_off_snapshot(path: &Path, snap: &Snapshot) {
    let _pending = PENDING_RESTORE.lock().unwrap();
    match read_pending(path) {
        Ok(Some(old)) if old == *snap => {
            if let Err(e) = std::fs::remove_file(path) && e.kind() != std::io::ErrorKind::NotFound {
                log!("desktop-icons: could not retire handed-off snapshot: {e:#}");
            }
        }
        Err(e) => log!("desktop-icons: could not verify handed-off snapshot: {e:#}"),
        _ => {}
    }
}

pub(crate) fn resume_pending_from_disk(path: &Path) {
    let snap = {
        let pending = PENDING_RESTORE.lock().unwrap();
        if pending.as_ref().is_some_and(|(seq, _)| RESTORE_GEN.load(Ordering::Acquire) == *seq) {
            return;
        }
        match read_pending(path) {
            Ok(snap) => snap,
            Err(e) => {
                log!("desktop-icons: could not read pending restore: {e:#}");
                return;
            }
        }
    };
    schedule_restore_when_unlocked_persisted(snap, true, Some(path.to_owned()));
}

pub(crate) fn schedule_restore_when_unlocked_persisted(
    snap: Option<Snapshot>, wait_for_unlock: bool, path: Option<PathBuf>,
) {
    *RECENT_SNAP.lock().unwrap() = None;
    schedule_restore_inner(snap, &[500u64, 900, 1500], wait_for_unlock, path);
}

fn schedule_restore_inner(
    snap: Option<Snapshot>, delays_ms: &'static [u64], wait_for_unlock: bool, path: Option<PathBuf>,
) {
    let Some(snap) = snap.filter(|s| !s.is_empty()) else { return; };
    let seq = {
        let mut pending = PENDING_RESTORE.lock().unwrap();
        if let Some(path) = &path && let Err(e) = persist_pending_locked(path, &snap) {
            log!("desktop-icons: could not persist restore: {e:#}");
            return;
        }
        let seq = RESTORE_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        *pending = Some((seq, snap.clone()));
        seq
    };
    if let Err(e) = thread::Builder::new()
        .name("desktop-icons-restore".into())
        .spawn(move || {
            let mut completed = true;
            if wait_for_unlock {
                while !crate::desktop::user_desktop_shown() {
                    if RESTORE_GEN.load(Ordering::Acquire) != seq {
                        return;
                    }
                    thread::sleep(Duration::from_millis(500));
                }
            }
            for &delay_ms in delays_ms {
                thread::sleep(Duration::from_millis(delay_ms));
                if RESTORE_GEN.load(Ordering::Acquire) != seq {
                    return;
                }
                if wait_for_unlock && !crate::desktop::user_desktop_shown() {
                    while !crate::desktop::user_desktop_shown() {
                        if RESTORE_GEN.load(Ordering::Acquire) != seq {
                            return;
                        }
                        thread::sleep(Duration::from_millis(500));
                    }
                    thread::sleep(Duration::from_millis(500));
                    if RESTORE_GEN.load(Ordering::Acquire) != seq {
                        return;
                    }
                }
                let result = if crate::desktop::enabled() {
                    restore_via_user_child(&snap)
                } else {
                    restore_local(&snap)
                };
                match result {
                    Ok(moved) if moved > 0 => log!("vdisplay: restored {moved} desktop icon position(s)"),
                    Ok(_) => {}
                    Err(e) => {
                        completed = false;
                        log!("desktop-icons: restore pass failed: {e:#}");
                    }
                }
            }
            let mut pending = PENDING_RESTORE.lock().unwrap();
            if RESTORE_GEN.load(Ordering::Acquire) != seq { return; }
            *pending = None;
            if completed && let Some(path) = path
                && let Err(e) = std::fs::remove_file(&path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                log!("desktop-icons: could not clear completed restore: {e:#}");
            }
        })
    {
        let mut pending = PENDING_RESTORE.lock().unwrap();
        if pending.as_ref().is_some_and(|(current, _)| *current == seq) { *pending = None; }
        log!("desktop-icons: could not start restore: {e:#}");
    }
}

/// Hidden CLI entry point (`remote-control desktop-icons <snapshot|restore>`)
/// spawned in the console user's session by the SYSTEM service helper.
pub fn run_cli(action: &str) -> Result<()> {
    crate::stats::QUIET.store(true, Ordering::Relaxed);
    match action {
        "snapshot" => {
            if let Some(snap) = capture_local()? {
                let text = serialize(&snap);
                std::io::stdout().write_all(text.as_bytes())?;
            }
            Ok(())
        }
        "restore" => {
            let mut input = String::new();
            std::io::stdin().read_to_string(&mut input)?;
            let snap = deserialize(&input);
            let moved = if snap.is_empty() { 0 } else { restore_local(&snap)? };
            write!(std::io::stdout(), "{moved}")?;
            Ok(())
        }
        other => Err(anyhow!("unknown desktop-icons action: {other}")),
    }
}

fn serialize(snap: &[(String, i32, i32)]) -> String {
    let mut out = String::new();
    for (name, x, y) in snap {
        if !name.contains(['\n', '\r']) {
            use std::fmt::Write as _;
            let _ = writeln!(out, "{x} {y} {name}");
        }
    }
    out
}

fn deserialize(text: &str) -> Snapshot {
    text.lines()
        .filter_map(|line| {
            let (xs, rest) = line.split_once(' ')?;
            let (ys, name) = rest.split_once(' ')?;
            if name.is_empty() {
                return None;
            }
            Some((name.to_string(), xs.parse().ok()?, ys.parse().ok()?))
        })
        .collect()
}

fn capture_via_user_child() -> Option<Snapshot> {
    match crate::term_proc::self_as_user("desktop-icons snapshot", Duration::from_secs(2)) {
        Ok(bytes) => {
            let snap = deserialize(&String::from_utf8_lossy(&bytes));
            (!snap.is_empty()).then_some(snap)
        }
        Err(e) => {
            log!("desktop-icons: snapshot child failed: {e:#}");
            None
        }
    }
}

fn restore_via_user_child(snap: &[(String, i32, i32)]) -> Result<usize> {
    let crate::term_proc::Exec { proc, mut stdin, mut stdout, stderr, .. } =
        crate::term_proc::self_piped("desktop-icons restore")?;
    drop(stderr);
    let payload = serialize(snap);
    let (tx, rx) = std::sync::mpsc::channel();
    thread::Builder::new().name("desktop-icons-pipe".into()).spawn(move || {
        let result = (|| -> Result<usize> {
            stdin.write_all(payload.as_bytes()).context("write desktop icon restore input")?;
            drop(stdin);
            let mut buf = String::new();
            stdout.read_to_string(&mut buf).context("read desktop icon restore output")?;
            Ok(buf.trim().parse().context("invalid desktop icon restore count")?)
        })();
        let _ = tx.send(result);
    })?;
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(result) => result,
        Err(e) => {
            proc.kill();
            Err(e).context("desktop icon restore child did not finish")
        }
    }
}

struct ComGuard(bool);

impl ComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr == S_OK || hr == S_FALSE)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct Pidl(*mut ITEMIDLIST);

impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as _)) };
        }
    }
}

fn open_desktop_folder_view() -> Result<Option<IFolderView2>> {
    unsafe {
        let sw: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)
            .context("CoCreateInstance(ShellWindows)")?;
        let empty = VARIANT::default();
        let mut hwnd = 0i32;
        let disp = sw
            .FindWindowSW(&empty, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)
            .context("FindWindowSW(SWC_DESKTOP)")?;
        let sp: IServiceProvider = disp.cast()?;
        let sb: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser)?;
        let sv = sb.QueryActiveShellView()?;
        let fv: IFolderView2 = sv.cast()?;
        let flags = fv.GetCurrentFolderFlags()?;
        if (flags & FWF_AUTOARRANGE.0 as u32) != 0 {
            return Ok(None);
        }
        Ok(Some(fv))
    }
}

fn pidl_parsing_name(pidl: *const ITEMIDLIST) -> Option<String> {
    unsafe {
        let pw = SHGetNameFromIDList(pidl, SIGDN_DESKTOPABSOLUTEPARSING).ok()?;
        let s = pw.to_string().ok();
        CoTaskMemFree(Some(pw.0 as _));
        s
    }
}

fn virtual_screen_origin() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) }
}

fn active_monitor_rects() -> Vec<RECT> {
    unsafe extern "system" fn cb(_: HMONITOR, _: HDC, rc: *mut RECT, data: LPARAM) -> BOOL {
        if !rc.is_null() && data.0 != 0 {
            let rects = unsafe { &mut *(data.0 as *mut Vec<RECT>) };
            rects.push(unsafe { *rc });
        }
        BOOL(1)
    }
    let mut rects: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            LPARAM(&mut rects as *mut Vec<RECT> as isize),
        );
    }
    rects
}

fn point_in_any_rect(x: i32, y: i32, rects: &[RECT]) -> bool {
    rects
        .iter()
        .any(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

fn should_reposition(cur: POINT, want: POINT) -> bool {
    (cur.x - want.x).abs() > DRIFT_THRESHOLD_PX || (cur.y - want.y).abs() > DRIFT_THRESHOLD_PX
}

fn capture_local() -> Result<Option<Snapshot>> {
    let _com = ComGuard::init();
    let Some(fv) = open_desktop_folder_view()? else {
        return Ok(None);
    };
    let (sm_x, sm_y) = virtual_screen_origin();
    let count = unsafe { fv.ItemCount(SVGIO_ALLVIEW)? };
    let mut out = Vec::with_capacity(count.max(0) as usize);
    for i in 0..count {
        let Ok(raw_pidl) = (unsafe { fv.Item(i) }) else {
            continue;
        };
        let pidl = Pidl(raw_pidl);
        let Ok(pt) = (unsafe { fv.GetItemPosition(pidl.0) }) else {
            continue;
        };
        if let Some(name) = pidl_parsing_name(pidl.0) {
            out.push((name, pt.x + sm_x, pt.y + sm_y));
        }
    }
    Ok(Some(out))
}

fn restore_local(saved: &[(String, i32, i32)]) -> Result<usize> {
    let _com = ComGuard::init();
    let Some(fv) = open_desktop_folder_view()? else {
        return Ok(0);
    };
    let rects = active_monitor_rects();
    if rects.is_empty() {
        return Ok(0);
    }
    let (sm_x, sm_y) = virtual_screen_origin();
    let map: HashMap<&str, (i32, i32)> = saved.iter().map(|(n, x, y)| (n.as_str(), (*x, *y))).collect();
    let mut total_moved = 0usize;

    // Run up to 3 quick convergence passes so grid-snap (FWF_SNAPTOGRID) icon
    // swap collisions settle onto their exact target cells.
    for _pass in 0..3 {
        let count = unsafe { fv.ItemCount(SVGIO_ALLVIEW)? };
        let mut owned_pidls: Vec<Pidl> = Vec::new();
        let mut pts: Vec<POINT> = Vec::new();

        for i in 0..count {
            let Ok(raw_pidl) = (unsafe { fv.Item(i) }) else {
                continue;
            };
            let pidl = Pidl(raw_pidl);
            let Some(name) = pidl_parsing_name(pidl.0) else {
                continue;
            };
            let Some(&(sx, sy)) = map.get(name.as_str()) else {
                continue;
            };
            if !point_in_any_rect(sx, sy, &rects) {
                continue;
            }
            let want = POINT { x: sx - sm_x, y: sy - sm_y };
            let Ok(cur) = (unsafe { fv.GetItemPosition(pidl.0) }) else {
                continue;
            };
            if should_reposition(cur, want) {
                owned_pidls.push(pidl);
                pts.push(want);
            }
        }

        if owned_pidls.is_empty() {
            break;
        }
        let raw_ptrs: Vec<*const ITEMIDLIST> = owned_pidls.iter().map(|p| p.0 as *const ITEMIDLIST).collect();
        unsafe {
            fv.SelectAndPositionItems(
                raw_ptrs.len() as u32,
                raw_ptrs.as_ptr(),
                Some(pts.as_ptr()),
                SVSI_POSITIONITEM.0 as u32,
            )?;
        }
        total_moved = total_moved.max(owned_pidls.len());
    }
    Ok(total_moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_snapshot_hands_off_and_survives_disk_reopen() {
        let dir = std::env::temp_dir().join(iroh::SecretKey::generate().public().to_string());
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("pending-icons.json");
        let original = vec![("original".to_owned(), -50, 80)];
        {
            let mut pending = PENDING_RESTORE.lock().unwrap();
            let seq = RESTORE_GEN.fetch_add(1, Ordering::AcqRel) + 1;
            *pending = Some((seq, original.clone()));
        }
        assert_eq!(take_pending_or_capture(Some(&path)), Some(original.clone()));
        assert_eq!(read_pending(&path).unwrap(), Some(original.clone()));
        assert_eq!(take_pending_or_capture(Some(&path)), Some(original.clone()));
        retire_handed_off_snapshot(&path, &original);
        assert!(read_pending(&path).unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn snapshot_round_trips_names_with_spaces_and_unicode() {
        let snap = vec![
            ("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".into(), 26, 2),
            ("Google Chrome.lnk".into(), -1894, 358),
            ("旁路由直连切换.exe".into(), 162, 536),
        ];
        assert_eq!(deserialize(&serialize(&snap)), snap);
    }

    #[test]
    fn drift_threshold_and_bounds_filtering() {
        let rects = [RECT { left: 0, top: 0, right: 2880, bottom: 1920 }];
        assert!(point_in_any_rect(26, 180, &rects));
        assert!(!point_in_any_rect(3000, 100, &rects));
        // Small grid-height jitter (7 px) does not trigger move; real jump does.
        assert!(!should_reposition(POINT { x: 26, y: 173 }, POINT { x: 26, y: 180 }));
        assert!(should_reposition(POINT { x: 162, y: 180 }, POINT { x: 2338, y: 180 }));
    }

    #[test]
    fn pause_auto_guard_suppresses_capture_and_resets_on_drop() {
        assert_eq!(AUTO_GUARD_PAUSED.load(Ordering::Acquire), 0);
        {
            let _g1 = pause_auto_guard();
            assert_eq!(AUTO_GUARD_PAUSED.load(Ordering::Acquire), 1);
            assert!(capture().is_none());
            {
                let _g2 = pause_auto_guard();
                assert_eq!(AUTO_GUARD_PAUSED.load(Ordering::Acquire), 2);
                assert!(capture().is_none());
            }
            assert_eq!(AUTO_GUARD_PAUSED.load(Ordering::Acquire), 1);
        }
        assert_eq!(AUTO_GUARD_PAUSED.load(Ordering::Acquire), 0);
    }
}
