//! The host's displays: listing them (physical first left-to-right, then virtual
//! displays by slot), opening the one the viewer picked, and noticing when they
//! change (plugged in or out, virtual displays added/closed, new resolution or rotation).
//! The choice is kept by stable display ID (`MonitorDesc::id`), falling back to the
//! primary physical display (or first virtual display on a headless host) when gone.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Condvar, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Dxgi::{
                Common::{
                    DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE180,
                    DXGI_MODE_ROTATION_ROTATE270,
                },
                CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1,
            },
            Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW},
        },
    },
    core::{HSTRING, Interface},
};

use crate::{
    gpu::Gpu,
    log,
    proto::{MonitorDesc, Msg, VDISP_KIND_NONE},
    vdisplay::{self, ActivePath, VirtualDisplayManager},
};

/// How often the capture loop looks for added, removed or changed displays.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// What the viewer picked and what is streamed now; shared by the capture
/// loop and the control stream. The `bool` marks detached display sessions:
/// they may freely switch displays on user request, and close with
/// `DisplayUnavailable` if the display they are currently viewing disappears.
#[derive(Default)]
pub struct Selection(Mutex<State>, bool);

impl Selection {
    pub fn detached(id: String) -> Self {
        Self(
            Mutex::new(State {
                wanted_id: Some(id),
                ..Default::default()
            }),
            true,
        )
    }

    /// Selection changes before the new capture publishes its rectangle.
    /// No touch may start in this gap using the previous monitor's coordinates.
    pub fn touch_output_ready(&self, rect: RECT, windowed: bool) -> bool {
        let s = self.0.lock().unwrap();
        !s.switch && s.list.get(s.current).is_some_and(|m| windowed ||
            (m.x, m.y, m.width, m.height) ==
            (rect.left, rect.top, rect.right.abs_diff(rect.left), rect.bottom.abs_diff(rect.top)))
    }

    pub fn is_detached(&self) -> bool {
        self.1
    }

    pub(crate) fn request_reopen(&self) {
        self.0.lock().unwrap().switch = true;
    }

    /// Only a new, explicit selection may restart an expired capture. A menu
    /// refresh also sets switch, including on the default display (no wanted_id).
    pub(crate) fn take_expired_switch(&self) -> bool {
        let mut s = self.0.lock().unwrap();
        if !s.switch { return false; }
        if s.private_id.is_none() && let Some(id) = s.wanted_id.as_deref()
            && s.list.get(s.current).is_none_or(|m| m.id != id && m.name != id) {
            return true;
        }
        s.switch = false;
        false
    }

    pub(crate) fn is_plain_detached(&self) -> bool {
        // An unguarded private sibling also has neither a private_primary nor a bound capture.
        if !self.is_detached() { return false; }
        let s = self.0.lock().unwrap();
        s.private_id.is_none() && s.sibling.is_none() && !s.guarded_primary
    }

    /// A private primary window keeps its normal services, but like a detached window
    /// must never use a screen rectangle or an unrelated output as a fallback.
    pub fn requires_exact_output(&self) -> bool {
        self.1 || self.0.lock().unwrap().private_id.is_some()
    }

    pub(crate) fn private_primary(&self) -> Option<String> {
        if self.is_detached() { return None; }
        self.0.lock().unwrap().private_id.clone()
    }

    pub fn protect(&self, id: String, trigger_switch: bool) {
        let mut s = self.0.lock().unwrap();
        // Never carry a pre-privacy menu (or its physical indices) across the pin.
        if let Ok(i) = private_index(&s.list, &id) {
            s.current = i;
        } else {
            s.list = Arc::default();
            s.current = 0;
        }
        s.private_id = Some(id);
        s.switch |= trigger_switch;
    }

    pub fn protect_sibling(&self, id: &str, primary: &str, owner: &str, physical_at_start: bool) {
        // Before registration; no capture thread exists yet.
        self.protect(id.to_owned(), false);
        self.0.lock().unwrap().sibling = Some(SiblingPin {
            primary: primary.to_owned(), owner: owner.to_owned(), guarded: physical_at_start,
        });
    }

    pub(crate) fn update_private_witness(&self, owner: &str, old: &str, new_id: &str) {
        if let Some(pin) = self.0.lock().unwrap().sibling.as_mut()
            && pin.owner == owner && pin.primary == old { new_id.clone_into(&mut pin.primary); }
    }

    pub fn needs_output_bound_capture(&self) -> bool {
        let s = self.0.lock().unwrap();
        s.guarded_primary || s.sibling.as_ref().is_some_and(|pin| pin.guarded)
    }

    /// Both pins move or neither does. Use the same lock order as restore_privacy:
    /// selection first, then the privacy transaction. Never clear the old pin to switch.
    pub(crate) fn switch_private_primary(&self, index: u8,
        authorize: impl FnOnce(&str, &MonitorDesc, &Arc<AtomicBool>) -> Result<bool>) -> Result<bool> {
        let mut s = self.0.lock().unwrap();
        let old = s.private_id.as_deref().ok_or(DisplayUnavailable)?;
        let candidate = s.list.get(usize::from(index)).ok_or(DisplayUnavailable)?;
        if self.is_detached() || !roster_allowed(true, &s.list) || candidate.id.is_empty() {
            return Err(DisplayUnavailable.into());
        }
        if old == candidate.id {
            if s.is_warp { s.switch = true; return Ok(true); }
            return Ok(false);
        }
        let bound = Arc::new(AtomicBool::new(false));
        let guarded = authorize(old, candidate, &bound)?;
        s.private_id = Some(candidate.id.clone());
        s.guarded_primary = guarded;
        s.bind_receipt = Some(bound);
        s.switch = true;
        Ok(true)
    }

    /// Keep the pin through the actual restore. A concurrent capture reopen must not
    /// see the restored physical topology as a failure during an intentional turn-off.
    pub fn restore_privacy(&self, restore: impl FnOnce() -> Result<()>) -> Result<()> {
        let mut s = self.0.lock().unwrap();
        restore()?;
        s.private_id = None;
        s.bind_receipt = None;
        s.guarded_primary = false;
        s.wanted_id = None;
        s.switch = true;
        Ok(())
    }

    /// Check the actual opened capture's source after GPU setup, and again
    /// before processing resumed frames. Ordinary sessions take no driver trip.
    pub fn verify_private_sibling_output(&self, name: &str) -> Result<(), DisplayUnavailable> {
        self.verify_private_output_reason(name).map_err(|_| DisplayUnavailable)
    }

    pub(crate) fn verify_private_output_reason(&self, name: &str) -> Result<(), &'static str> {
        if !self.is_detached() {
            let (vd, id, handoff) = {
                let s = self.0.lock().unwrap();
                let Some(id) = &s.private_id else { return Ok(()) };
                (s.vdisp.clone(), id.clone(), s.bind_receipt.is_some())
            };
            let vd = vd.as_ref().ok_or("no_vdisp")?;
            if handoff {
                return check_private_source(confirmed_source_name(vd, &id), name)
                    .map_err(|_| "handoff_source");
            }
            let (paths, _) = crate::ccd::query_active_config().map_err(|e| {
                log!("privacy: CCD source verification failed: {e:#}");
                "ccd_query"
            })?;
            let (live, fresh) = private_displays(vd, &paths, &id)?;
            if !fresh || !live.iter().any(|v| v.id == id && v.device_name.eq_ignore_ascii_case(name)) {
                log!("privacy: missing, duplicate or changed CCD source name");
                return Err(if !fresh { "ccd_not_fresh" } else { "ccd_source_mismatch" });
            }
            return Ok(());
        }
        let (vd, id) = {
            let s = self.0.lock().unwrap();
            let Some(id) = &s.private_id else { return Ok(()) };
            let _pin = s.sibling.as_ref().ok_or("sibling_pin_missing")?;
            (s.vdisp.clone(), id.clone())
        };
        check_private_source(confirmed_source_name(vd.as_ref().ok_or("no_vdisp")?, &id), name)
            .map_err(|_| "sibling_source")
    }

    /// A detached request alone is not a capture target. Only a committed
    /// selection matching its pin can be retried on the same output.
    pub(crate) fn detached_output(&self) -> Option<(String, String)> {
        if !self.is_detached() { return None; }
        let s = self.0.lock().unwrap();
        let pin = s.private_id.as_ref().or(s.wanted_id.as_ref())?;
        let m = s.list.get(s.current)?;
        (!s.switch && &m.id == pin).then(|| (m.id.clone(), m.name.clone()))
    }

    /// Reuse a capture handle only while both the live privacy witness and
    /// the original DXGI output agree. An ordinary unplug just needs reselection.
    pub(crate) fn reverify_output(&self, output: &IDXGIOutput1, name: &str,
        expected_monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> Result<bool> {
        let (private_id, receipt) = {
            let s = self.0.lock().unwrap();
            (s.private_id.clone(), s.bind_receipt.clone())
        };
        let (valid, reason) = match self.verify_private_output_reason(name) {
            Ok(()) => {
                if output_matches(unsafe { output.GetDesc()? }, name, Some(expected_monitor)) {
                    (true, "")
                } else {
                    (false, "output_mismatch")
                }
            }
            Err(_) if private_id.is_none() => return Err(DisplayUnavailable.into()),
            Err(reason) => (false, reason),
        };
        match self.finish_reverify(private_id.as_deref(), receipt.as_ref(), valid) {
            Ok(v) => Ok(v),
            Err(e) if !reason.is_empty() => Err(e.context(reason).context("reverify")),
            Err(e) => Err(e),
        }
    }

    fn finish_reverify(&self, id: Option<&str>, receipt: Option<&Arc<AtomicBool>>, valid: bool) -> Result<bool> {
        if valid {
            // A GDI name may have moved to a different physical target. A plain
            // detached window must resolve its wanted ID again through open_with_gpu.
            return Ok(!self.is_detached() || id.is_some());
        }
        if id.is_some() {
            let mut s = self.0.lock().unwrap();
            if s.same_pin(id, receipt) { s.private_lost(); }
        }
        if id.is_some() || self.is_detached() { return Err(DisplayUnavailable.into()); }
        Ok(false)
    }

    /// Ignore stale capture work after rapid A/B/A selection. Prove the source again
    /// after capture setup, immediately before releasing protection on the prior output.
    pub(crate) fn confirm_handoff(&self, receipt: &Arc<AtomicBool>, name: &str) -> Result<bool> {
        let s = self.0.lock().unwrap();
        if !s.bind_receipt.as_ref().is_some_and(|r| Arc::ptr_eq(r, receipt)) { return Ok(false); }
        let id = s.private_id.as_deref()
            .ok_or_else(|| anyhow::Error::new(DisplayUnavailable).context("confirm_handoff:no_private_id"))?;
        let vd = s.vdisp.as_ref()
            .ok_or_else(|| anyhow::Error::new(DisplayUnavailable).context("confirm_handoff:no_vdisp"))?;
        check_private_source(confirmed_source_name(vd, id), name)
            .map_err(|e| anyhow::Error::new(e).context("confirm_handoff:source"))?;
        receipt.store(true, std::sync::atomic::Ordering::Release);
        Ok(true)
    }

    pub fn active_id(&self) -> Option<String> {
        let s = self.0.lock().unwrap();
        s.private_id.clone().or_else(|| s.wanted_id.clone())
            .or_else(|| s.list.get(s.current).map(|m| m.id.clone()))
    }
}

/// Unlike an ordinary capture error, retrying with the default output is wrong.
#[derive(Debug)]
pub struct DisplayUnavailable;

impl std::fmt::Display for DisplayUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("pinned display unavailable")
    }
}

impl std::error::Error for DisplayUnavailable {}

fn pinned_index(list: &[MonitorDesc], id: &str) -> Result<usize, DisplayUnavailable> {
    list.iter().position(|m| !id.is_empty() && m.id == id).ok_or(DisplayUnavailable)
}

/// The private output must be the exact virtual device, never an alias, desktop
/// position, or another virtual output. A mixed topology is not private.
pub(crate) fn private_index(list: &[MonitorDesc], id: &str) -> Result<usize, DisplayUnavailable> {
    if !roster_allowed(true, list) { return Err(DisplayUnavailable); }
    pinned_index(list, id)
}

/// Reject the whole mixed snapshot: monitor selection on the wire is index-based.
pub(crate) fn roster_allowed(private: bool, list: &[MonitorDesc]) -> bool {
    !private || list.iter().all(|m| m.is_virtual)
}

/// The final control writer owns ordering; a producer may enqueue a stale roster
/// after another producer has announced that privacy is already on.
pub(crate) fn publish_after_privacy(msg: &Msg, private: &mut bool) -> bool {
    match msg {
        Msg::PrivacyScreenState { on, physical, .. } => *private = *on && *physical,
        Msg::Monitors { list, .. } => return roster_allowed(*private, list),
        _ => {}
    }
    true
}

pub(crate) fn confirm_private_source(
    vd: Option<&VirtualDisplayManager>, id: &str, name: &str,
) -> Result<(), DisplayUnavailable> {
    check_private_source(confirmed_source_name(vd.ok_or(DisplayUnavailable)?, id), name)
}

fn confirmed_source_name(vd: &VirtualDisplayManager, id: &str) -> Result<String> {
    let (paths, _) = crate::ccd::query_active_config()?;
    let (live, fresh) = private_displays(vd, &paths, id)
        .map_err(|r| anyhow::anyhow!("private CCD verification failed: {r}"))?;
    if !fresh {
        anyhow::bail!("CCD source mapping stale");
    }
    live.into_iter()
        .find(|v| v.id == id)
        .map(|v| v.device_name)
        .ok_or_else(|| anyhow::anyhow!("private display {id} missing from CCD"))
}

fn check_private_source(source: Result<String>, name: &str) -> Result<(), DisplayUnavailable> {
    let source = source.map_err(|e| {
        log!("privacy: CCD source verification failed: {e:#}");
        DisplayUnavailable
    })?;
    if !source.eq_ignore_ascii_case(name) {
        log!("privacy: CCD source name changed");
        return Err(DisplayUnavailable);
    }
    Ok(())
}

struct SiblingPin {
    primary: String,
    owner: String,
    guarded: bool,
}

#[derive(Default)]
struct State {
    /// Display ID (or GDI name) the viewer asked for; None uses default priority.
    wanted_id: Option<String>,
    /// Set by the privacy controller, independent of ordinary viewer selections.
    private_id: Option<String>,
    /// Original main output, authenticated owner, and whether physical outputs were suspended.
    sibling: Option<SiblingPin>,
    bind_receipt: Option<Arc<AtomicBool>>,
    guarded_primary: bool,
    /// The displays when the capture was last opened, and the streamed one.
    list: Arc<[MonitorDesc]>,
    current: usize,
    /// The capture loop should reopen on the wanted display.
    switch: bool,
    checked: Option<Instant>,
    factory: Option<IDXGIFactory1>,
    is_warp: bool,
    topology_worker: Option<TopologyWorker>,
    vdisp: Option<VirtualDisplayManager>,
}

// The worker owns no Selection lock. Its result belongs to the exact roster that
// was sampled: a late response cannot reopen a newer capture or affect a privacy pin.
#[derive(Default)]
struct TopologyMailbox {
    job: Option<(Arc<[MonitorDesc]>, Option<VirtualDisplayManager>)>,
    changed: Option<Arc<[MonitorDesc]>>,
    stop: bool,
}

struct TopologyWorker {
    mailbox: Arc<(Mutex<TopologyMailbox>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TopologyWorker {
    fn start() -> Self {
        let mailbox = Arc::new((Mutex::new(TopologyMailbox::default()), Condvar::new()));
        let worker = mailbox.clone();
        let thread = std::thread::spawn(move || {
            let (lock, wake) = &*worker;
            loop {
                let mut state = wake.wait_while(lock.lock().unwrap(), |s| !s.stop && s.job.is_none()).unwrap();
                if state.stop { return; }
                let (list, vdisp) = state.job.take().unwrap();
                drop(state);
                if vdisp.as_ref().is_some_and(|m| m.is_attaching()) { continue; }
                match enumerate(vdisp.as_ref()) {
                    Ok((found, _)) if found.iter().map(|f| &f.desc).ne(list.iter()) => {
                        lock.lock().unwrap().changed = Some(list);
                    }
                    Ok(_) => {}
                    Err(e) => log!("display topology check failed: {e:#}"),
                }
            }
        });
        Self { mailbox, thread: Some(thread) }
    }

    fn request(&self, list: Arc<[MonitorDesc]>, vdisp: Option<VirtualDisplayManager>) {
        let (lock, wake) = &*self.mailbox;
        lock.lock().unwrap().job = Some((list, vdisp));
        wake.notify_one();
    }

    fn changed(&self, list: &Arc<[MonitorDesc]>) -> bool {
        self.mailbox.0.lock().unwrap().changed.take().is_some_and(|sample| Arc::ptr_eq(&sample, list))
    }
}

impl Drop for TopologyWorker {
    fn drop(&mut self) {
        self.mailbox.0.lock().unwrap().stop = true;
        self.mailbox.1.notify_one();
        self.thread.take().unwrap().join().expect("display topology worker panicked");
    }
}

impl State {
    fn same_pin(&self, id: Option<&str>, receipt: Option<&Arc<AtomicBool>>) -> bool {
        self.private_id.as_deref() == id && self.bind_receipt.as_ref().map(Arc::as_ptr) == receipt.map(Arc::as_ptr)
    }

    // Consume only this pin's failed switch. Otherwise a concurrent mixed
    // menu refresh can hide the isolation loss from the capture loop.
    fn private_lost(&mut self) {
        self.switch = false;
        self.list = Arc::default();
        self.current = 0;
    }
}

struct Found {
    desc: MonitorDesc,
    // Identity only; never dereference an HMONITOR obtained on the probe thread.
    monitor: usize,
    factory: IDXGIFactory1,
    adapter: IDXGIAdapter1,
    output: IDXGIOutput1,
}

fn output_matches(d: windows::Win32::Graphics::Dxgi::DXGI_OUTPUT_DESC, name: &str,
    monitor: Option<windows::Win32::Graphics::Gdi::HMONITOR>) -> bool {
    d.AttachedToDesktop.as_bool() && !d.Monitor.is_invalid()
        && monitor.is_none_or(|m| m == d.Monitor)
        && d.DeviceName.into_iter().take_while(|&c| c != 0).eq(name.encode_utf16())
}

pub fn rotation_degrees(r: DXGI_MODE_ROTATION) -> u16 {
    match r {
        DXGI_MODE_ROTATION_ROTATE90 => 90,
        DXGI_MODE_ROTATION_ROTATE180 => 180,
        DXGI_MODE_ROTATION_ROTATE270 => 270,
        _ => 0,
    }
}

/// The nominal rate for `dmDisplayFrequency`, which truncates 59.94 Hz to 59
/// (and 119.88 to 119...): paced at 59, the stream dropped a frame every second.
pub(crate) fn normalize_refresh_hz(raw: u32) -> u16 {
    if raw <= 1 {
        return 60;
    }
    match raw {
        29 => 30,
        59 => 60,
        119 => 120,
        143 => 144,
        164 => 165,
        239 => 240,
        _ => raw.min(u16::MAX as u32) as u16,
    }
}

fn query_refresh_hz(name: &str) -> u16 {
    let mut dm = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let ok = unsafe { EnumDisplaySettingsW(&HSTRING::from(name), ENUM_CURRENT_SETTINGS, &mut dm) }
        .as_bool();
    if ok {
        normalize_refresh_hz(dm.dmDisplayFrequency)
    } else {
        60
    }
}

fn is_attaching_unregistered_output(
    has_registered_vdisp: bool,
    name: &str,
    attaching_names: &[String],
) -> bool {
    !has_registered_vdisp
        && attaching_names
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
}

#[cfg(test)]
std::thread_local! { static NORMAL_ENUMERATIONS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }

/// Displays attached to the desktop: physical displays first (left-to-right),
/// followed by our managed virtual displays ordered by slot.
fn enumerate(vdisp: Option<&VirtualDisplayManager>) -> Result<(Vec<Found>, Vec<ActivePath>)> {
    #[cfg(test)]
    NORMAL_ENUMERATIONS.set(NORMAL_ENUMERATIONS.get() + 1);
    let paths = vdisplay::active_path_snapshot();
    let vlist = vdisp.map(|m| match &paths {
        Ok((paths, _)) => m.list_live_with_paths(paths),
        Err(_) => m.list(),
    }).unwrap_or_default();
    let attaching_names = vdisp.map(|m| m.attaching_device_names()).unwrap_or_default();
    let active = paths.as_ref().map_or(&[][..], |(p, _)| p.as_slice());
    let found = enumerate_outputs(&vlist, active, &attaching_names)?;
    let paths = if found.is_empty() {
        empty_dxgi_paths(paths, !attaching_names.is_empty())?
    } else {
        paths.unwrap_or_default().0
    };
    Ok((found, paths))
}

fn enumerate_outputs(vlist: &[crate::vdisplay::VirtualDisplayInfo], paths: &[ActivePath],
    attaching_names: &[String]) -> Result<Vec<Found>> {
    let mut found = Vec::new();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut i = 0;
        loop {
            let adapter = match factory.EnumAdapters1(i) {
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                adapter => adapter?,
            };
            let mut j = 0;
            loop {
                let output = match adapter.EnumOutputs(j) {
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    output => output?,
                };
                let d = output.GetDesc()?;
                let r = d.DesktopCoordinates;
                let len = d
                    .DeviceName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(d.DeviceName.len());
                let name = String::from_utf16_lossy(&d.DeviceName[..len]);
                if d.AttachedToDesktop.as_bool() && !found.iter().any(|f: &Found| f.desc.name == name)
                {
                    let vd = vlist
                        .iter()
                        .find(|v| v.device_name.eq_ignore_ascii_case(&name));
                    if is_attaching_unregistered_output(vd.is_some(), &name, attaching_names) {
                        j += 1;
                        continue;
                    }
                    let path = ActivePath::unique(paths, &name);
                    let physical_id = if vd.is_none() { path.and_then(ActivePath::physical_id) } else { None };
                    let (dpi_percent, dpi_min_percent, dpi_max_percent) = path
                        .filter(|_| vd.is_some() || physical_id.is_some()).and_then(ActivePath::dpi).unwrap_or_default();
                    let (id, hz, is_virtual, kind, slot, protected, is_privacy_auto) = match vd {
                        Some(vd) => (
                            vd.id.clone(),
                            if vd.hz > 0 { vd.hz } else { query_refresh_hz(&name) },
                            true,
                            vd.kind.to_wire(),
                            vd.slot,
                            vd.protected,
                            vd.slot == 0,
                        ),
                        None => (
                            physical_id.unwrap_or_else(|| name.clone()),
                            query_refresh_hz(&name),
                            false,
                            VDISP_KIND_NONE,
                            0,
                            false,
                            false,
                        ),
                    };
                    let desc = MonitorDesc {
                        id,
                        name,
                        x: r.left,
                        y: r.top,
                        width: (r.right - r.left).max(0) as u32,
                        height: (r.bottom - r.top).max(0) as u32,
                        primary: r.left == 0 && r.top == 0,
                        rotation: rotation_degrees(d.Rotation),
                        hz,
                        is_virtual,
                        kind,
                        slot,
                        dpi_percent,
                        dpi_min_percent,
                        dpi_max_percent,
                        protected,
                        is_privacy_auto,
                    };
                    found.push(Found {
                        desc,
                        monitor: d.Monitor.0 as usize,
                        factory: factory.clone(),
                        adapter: adapter.clone(),
                        output: output.cast()?,
                    });
                }
                j += 1;
            }
            i += 1;
        }
    }
    let has_physical = found.iter().any(|f| {
        !f.desc.is_virtual && !ActivePath::unique(paths, &f.desc.name).is_some_and(|p| p.placeholder)
    });
    if !has_physical
        && found.iter().filter(|f| f.desc.is_virtual).count() == 1
        && let Some(sole) = found.iter_mut().find(|f| f.desc.is_virtual)
    {
        sole.desc.protected = true;
    }
    found.sort_by_key(|f| {
        (
            f.desc.is_virtual,
            if f.desc.is_virtual { f.desc.slot as i32 } else { f.desc.x },
            f.desc.y,
        )
    });
    Ok(found)
}

#[derive(Debug)]
pub(crate) struct DisplayPending;

impl std::fmt::Display for DisplayPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("display topology has not settled between CCD and DXGI")
    }
}

// Only a confirmed empty desktop can wait indefinitely for a display.
fn empty_dxgi_paths(paths: Result<(Vec<ActivePath>, bool)>, attaching: bool) -> Result<Vec<ActivePath>> {
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    match paths {
        Ok((active, false)) if !attaching => Ok(active),
        Ok(_) => bail!(DisplayPending),
        Err(e) if e.downcast_ref::<windows::core::Error>().is_some_and(|e| e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult()) =>
            Err(e.context(DisplayPending)),
        Err(e) => Err(e),
    }
}

/// Explicit targets win. The bool marks a missing request, not a change of default.
fn choose(list: &[MonitorDesc], wanted_id: Option<&str>, paths: &[ActivePath]) -> Option<(usize, bool)> {
    if let Some(w) = wanted_id
        && let Some(i) = list.iter().position(|m| m.id == w || m.name == w)
    {
        return Some((i, false));
    }
    // DXGI can keep a forced headless output marked primary alongside a real managed screen.
    let placeholder = |m: &MonitorDesc| ActivePath::unique(paths, &m.name).map(|p| p.placeholder);
    let ready = |m: &MonitorDesc| m.is_virtual && m.width > 0 && m.height > 0 && placeholder(m) == Some(false);
    let has_virtual = list.iter().any(ready);
    let (i, _) = list.iter().enumerate().min_by_key(|(_, m)| {
        let defer = has_virtual && if m.is_virtual { !ready(m) } else { placeholder(m) == Some(true) };
        (defer, m.is_virtual, !m.primary)
    })?;
    Some((i, wanted_id.is_some()))
}

/// The error when the desktop has no display at all (see `PipeShared::no_display`).
pub const NO_DISPLAY: &str = "no display attached to the desktop";

#[derive(Debug)]
pub struct NoDisplay;

impl std::fmt::Display for NoDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(NO_DISPLAY)
    }
}

impl std::error::Error for NoDisplay {}

pub fn set_vdisplay_manager(sel: &Selection, mgr: Option<VirtualDisplayManager>) {
    sel.0.lock().unwrap().vdisp = mgr;
}

pub fn set_wanted_id(sel: &Selection, id: Option<String>, trigger_switch: bool) {
    let mut s = sel.0.lock().unwrap();
    if s.private_id.is_some() { return; }
    s.wanted_id = id;
    if trigger_switch {
        s.switch = true;
    }
}

/// Probes current displays without changing the Windows topology.
pub fn probe(sel: &Selection) -> Vec<MonitorDesc> {
    let vdisp = sel.0.lock().unwrap().vdisp.clone();
    let Ok((found, _)) = enumerate(vdisp.as_ref()) else {
        return Vec::new();
    };
    let list: Vec<MonitorDesc> = found.into_iter().map(|f| f.desc).collect();
    let mut s = sel.0.lock().unwrap();
    if let Some(id) = &s.private_id {
        let Ok(i) = private_index(&list, id) else {
            s.switch = true;
            return Vec::new();
        };
        s.current = i;
    }
    s.list = list.clone().into();
    s.checked = Some(Instant::now());
    list
}

/// Re-enumerates displays immediately (e.g. after creating or closing a virtual
/// display) and triggers a capture reopen whenever the display list or active
/// selection changed.
pub fn refresh_after_change(sel: &Selection) -> Msg {
    let vdisp = sel.0.lock().unwrap().vdisp.clone();
    let (found, paths) = enumerate(vdisp.as_ref()).unwrap_or_default();
    apply_refreshed_list(sel, &paths, found.into_iter().map(|f| f.desc).collect())
}

fn unique_private_source(name: Option<String>, live: &[vdisplay::VirtualDisplayInfo]) -> Option<String> {
    name.filter(|name| !name.is_empty() && !live.iter().any(|d| d.device_name.eq_ignore_ascii_case(name)))
}

pub(crate) const CCD_EMPTY: &str = "ccd_empty";
pub(crate) const CCD_PHYSICAL_ACTIVE: &str = "ccd_physical_active";

/// Resolve the complete raw CCD snapshot, including targets missing a GDI
/// name. A filtered ActivePath list cannot prove that a physical clone is off.
fn private_displays(vd: &VirtualDisplayManager, paths: &[windows::Win32::Devices::Display::DISPLAYCONFIG_PATH_INFO],
    id: &str) -> Result<(Vec<vdisplay::VirtualDisplayInfo>, bool), &'static str> {
    let managed = vd.list();
    if paths.is_empty() {
        return Err(CCD_EMPTY);
    }
    if crate::vdisplay::has_physical_active_output(paths, &managed) {
        return Err(CCD_PHYSICAL_ACTIVE);
    }
    let mut live = Vec::new();
    let mut fresh = true;
    for p in paths {
        let v = managed.iter().find(|v| crate::vdisplay::same_logical_target(
            p, crate::vdisplay::TargetKey::from_parts(v.adapter_luid, v.target_id),
        )).ok_or("ccd_unmatched_target")?;
        if let Some(name) = unique_private_source(crate::ccd::source_device_name(p), &live) {
            live.push(vdisplay::VirtualDisplayInfo { device_name: name, ..v.clone() });
        } else {
            fresh = false;
        }
    }
    if fresh && !live.iter().any(|d| d.id == id) { return Err("ccd_pin_missing"); }
    Ok((live, fresh))
}

/// Unfiltered live observation for the initial private capture eligibility check.
/// A retained menu is informational only; it must never authorize capture.
pub(crate) fn observe_now(sel: &Selection) -> Vec<MonitorDesc> {
    let vdisp = sel.0.lock().unwrap().vdisp.clone();
    enumerate(vdisp.as_ref())
        .map(|(found, _)| found.into_iter().map(|f| f.desc).collect())
        .unwrap_or_default()
}

fn apply_refreshed_list(sel: &Selection, paths: &[ActivePath], list: Vec<MonitorDesc>) -> Msg {
    let mut s = sel.0.lock().unwrap();
    if !roster_allowed(s.private_id.is_some(), &list) {
        // Enumeration and driver naming may settle at different times. Keep the
        // last all-virtual roster and its indices, but require a fresh capture check.
        s.switch = true;
        return Msg::Monitors { list: s.list.to_vec(), current: s.current as u8 };
    }
    let prev_id = s.list.get(s.current).map(|m| m.id.clone());
    let list_changed = s.list.as_ref() != list.as_slice();
    s.list = list.clone().into();
    s.checked = Some(Instant::now());
    let selected = match s.private_id.as_deref() {
        Some(id) => private_index(&s.list, id).ok().map(|i| (i, false)),
        None => choose(&s.list, s.wanted_id.as_deref(), paths),
    };
    if let Some((idx, gone)) = selected {
        if gone && !sel.1 {
            s.wanted_id = None;
        }
        // Any topology/mode change (even when staying on the primary display while
        // closing a secondary virtual display) must reopen capture so WGC/DWM and
        // `sh.display` stay valid, matching physical monitor hot-plug behavior.
        if list_changed || gone || prev_id.as_deref() != Some(s.list[idx].id.as_str()) {
            s.switch = true;
        }
        s.current = idx;
    } else {
        if !sel.1 {
            s.wanted_id = None;
        }
        s.current = 0;
        s.switch = true;
    }
    Msg::Monitors {
        list,
        current: s.current as u8,
    }
}

// Use one unfiltered CCD query for both isolation and live ID/name mapping.
// Handoff and resume still obtain their own, later witnesses.
fn enumerate_private(vd: Option<&VirtualDisplayManager>, id: &str) -> Result<Vec<Found>> {
    let vd = vd.ok_or_else(|| anyhow::Error::new(DisplayUnavailable).context("open:no_vdisp"))?;
    vd.with_stable_topology(|| {
        let (paths, _modes) = crate::ccd::query_active_config()
            .context(DisplayUnavailable)
            .context("open:ccd_query")?;
        let (live, fresh) = private_displays(vd, &paths, id)
            .map_err(|reason| anyhow::Error::new(DisplayUnavailable).context(reason).context("open:confirm_private"))?;
        if !fresh {
            return Err(anyhow::Error::new(DisplayUnavailable).context("open:ccd_not_fresh"));
        }
        let mut found = enumerate_outputs(&live, &[], &[])?;
        // A fresh mapping has exactly one named entry per path, in CCD order.
        for (display, path) in live.iter().zip(&paths) {
            if let Some(f) = found.iter_mut().find(|f| f.desc.id == display.id) {
                let src = path.sourceInfo;
                (f.desc.dpi_percent, f.desc.dpi_min_percent, f.desc.dpi_max_percent) =
                    crate::ccd::query_monitor_dpi_info(src.adapterId, src.id).unwrap_or_default();
            }
        }
        Ok(found)
    })
}

/// One normal-primary selection pass. Never used as a private capture witness.
pub(crate) struct DisplaySnapshot { found: Vec<Found>, paths: Vec<ActivePath> }

impl DisplaySnapshot {
    pub(crate) fn read(vd: Option<&VirtualDisplayManager>) -> Result<Self> {
        let read = || enumerate(vd).map(|(found, paths)| Self { found, paths });
        // A driver attach otherwise asks for a second set of CCD paths to hide its
        // not-yet-registered outputs. Take the snapshot only on stable topology.
        match vd { Some(mgr) => mgr.with_stable_topology(read), None => read() }
    }

    pub(crate) fn len(&self) -> usize {
        self.found.len()
    }

    pub(crate) fn roster(&self) -> Vec<MonitorDesc> {
        self.found.iter().map(|f| f.desc.clone()).collect()
    }

    pub(crate) fn selects_physical(&self, wanted: &str) -> bool {
        let roster = self.roster();
        choose(&roster, (!wanted.is_empty()).then_some(wanted), &self.paths)
            .is_some_and(|(i, gone)| !gone && !roster[i].is_virtual
                && ActivePath::unique(&self.paths, &roster[i].name).is_some_and(|p| !p.placeholder))
    }
}

/// Opens the display to stream, reusing `cached_gpu` when the target display is
/// driven by the same graphics adapter (saves ~120-200 ms of D3D11 device creation
/// when switching between monitors on the same GPU).
pub fn open_with_gpu(sel: &Selection, cached_gpu: &mut Option<Gpu>) -> Result<(IDXGIOutput1, RECT, Option<Arc<AtomicBool>>)> {
    open_snapshot(sel, cached_gpu, None)
}

pub(crate) fn open_snapshot(sel: &Selection, cached_gpu: &mut Option<Gpu>, snapshot: Option<DisplaySnapshot>)
    -> Result<(IDXGIOutput1, RECT, Option<Arc<AtomicBool>>)> {
    let (vdisp, private_id, bind_receipt) = {
        let s = sel.0.lock().unwrap();
        (s.vdisp.clone(), s.private_id.clone(), s.bind_receipt.clone())
    };
    let displays = match &private_id {
        Some(id) => enumerate_private(vdisp.as_ref(), id).map(|found| (found, Vec::new())),
        None => match snapshot {
            Some(s) if !sel.is_detached() && !switch_pending(sel)
                && s.found.first().is_none_or(|f| unsafe { f.factory.IsCurrent().as_bool() }) => Ok((s.found, s.paths)),
            _ => enumerate(vdisp.as_ref()),
        },
    };
    let mut s = sel.0.lock().unwrap();
    if !s.same_pin(private_id.as_deref(), bind_receipt.as_ref()) {
        return Err(anyhow::Error::msg(DisplayPending));
    }
    let (mut found, paths) = displays.inspect_err(|e| {
        if e.is::<DisplayUnavailable>() { s.private_lost(); }
    })?;
    let list: Vec<MonitorDesc> = found.iter().map(|f| f.desc.clone()).collect();
    let selected = if let Some(id) = &private_id {
        let index = private_index(&list, id).map_err(|e| {
            s.private_lost();
            let reason = if list.iter().any(|m| !m.is_virtual) {
                log!("privacy: unmanaged display in active DXGI outputs");
                "open:dxgi_unmanaged"
            } else {
                log!("privacy: pinned virtual display missing from DXGI outputs");
                "open:dxgi_pin_missing"
            };
            anyhow::Error::new(e).context(reason)
        })?;
        Some((index, false))
    } else if sel.1 {
        Some((pinned_index(&list, s.wanted_id.as_deref().unwrap_or(""))?, false))
    } else {
        choose(&list, s.wanted_id.as_deref(), &paths)
    };
    let Some((i, gone)) = selected else {
        s.list = Arc::default();
        s.current = 0;
        s.switch = false;
        s.checked = Some(Instant::now());
        return Err(NoDisplay.into());
    };
    if gone {
        log!(
            "display {} is gone; streaming {} instead",
            s.wanted_id.take().unwrap_or_default(),
            list[i].name
        );
    }
    if s.list.as_ref() != list.as_slice() {
        for (n, m) in list.iter().enumerate() {
            log!(
                "display {}/{}: {} ({}) {}x{}@{} at ({}, {}){}{}{}",
                n + 1,
                list.len(),
                m.name,
                m.id,
                m.width,
                m.height,
                m.hz,
                m.x,
                m.y,
                if m.primary { ", primary" } else { "" },
                if m.is_virtual { format!(", virtual slot {}", m.slot) } else { String::new() },
                if m.rotation != 0 { format!(", rotated {}°", m.rotation) } else { String::new() },
            );
        }
    }
    let m = &list[i];
    let rect = RECT {
        left: m.x,
        top: m.y,
        right: m.x + m.width as i32,
        bottom: m.y + m.height as i32,
    };
    log!("streaming display {}/{} ({})", i + 1, list.len(), m.name);
    let reprobe = s.switch || s.list.as_ref() != list.as_slice();
    let previous_factory = s.factory.clone();
    s.list = list.into();
    s.current = i;
    s.switch = false;
    s.checked = Some(Instant::now());
    drop(s);

    let f = found.swap_remove(i);
    let live_desc = unsafe { f.output.GetDesc()? };
    if !output_matches(live_desc, &f.desc.name, Some(windows::Win32::Graphics::Gdi::HMONITOR(f.monitor as _)))
        || live_desc.DesktopCoordinates != rect || rotation_degrees(live_desc.Rotation) != f.desc.rotation
    {
        log!("capture: output detached or its name/monitor handle changed");
        if sel.is_detached() || private_id.is_some() {
            return Err(anyhow::Error::new(DisplayUnavailable).context("open:output_mismatch"));
        }
        return Err(anyhow::Error::msg(DisplayPending));
    }
    unsafe {
        let reprobe = reprobe || previous_factory.is_some_and(|factory| !factory.IsCurrent().as_bool());
        let target_luid = f.adapter.GetDesc1()?.AdapterLuid;
        let can_reuse = cached_gpu.as_ref().is_some_and(|g| {
            g.target_luid == target_luid && !(g.is_warp && reprobe)
                && g.device.GetDeviceRemovedReason().is_ok()
        });
        if !can_reuse {
            let gpu = Gpu::new_or_warp(f.adapter)?;
            *cached_gpu = Some(gpu);
        }
        let mut s = sel.0.lock().unwrap();
        s.is_warp = cached_gpu.as_ref().unwrap().is_warp;
        s.factory = Some(f.factory);
        Ok((f.output, rect, bind_receipt))
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct DpiRestoreState {
    originals: BTreeMap<String, u16>,
    #[serde(default)]
    icon_snap: Option<crate::desktop_icons::Snapshot>,
}

fn read_dpi_restore(file: &Path) -> Result<DpiRestoreState> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum RestoreRecord {
        Current(DpiRestoreState),
        Legacy(BTreeMap<String, u16>),
    }
    match std::fs::read(file) {
        Ok(bytes) => Ok(match serde_json::from_slice(&bytes)? {
            RestoreRecord::Current(state) => state,
            RestoreRecord::Legacy(originals) => DpiRestoreState { originals, icon_snap: None },
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DpiRestoreState::default()),
        Err(e) => Err(e.into()),
    }
}

fn save_dpi_restore(file: &Path, state: &DpiRestoreState) -> Result<()> {
    if state.originals.is_empty() {
        match std::fs::remove_file(file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    } else {
        crate::store::write_atomic(file, &serde_json::to_vec(state)?)
    }
}

// Called under the privacy and virtual-display operation locks.
pub(crate) fn needs_dpi_icon_snapshot(file: &Path) -> Result<bool> {
    Ok(read_dpi_restore(file)?.originals.is_empty())
}

pub(crate) fn change_dpi(m: &MonitorDesc, percent: u16, file: &Path, vd: &VirtualDisplayManager,
    pre_icons: Option<crate::desktop_icons::Snapshot>,
) -> Result<Option<crate::desktop_icons::Snapshot>> {
    let paths = vdisplay::list_active_paths();
    let path = ActivePath::unique(&paths, &m.name).context("Display is absent or cloned")?;
    if m.is_virtual { return vd.set_virtual_dpi(&m.id, path, percent).map(|_| None); }
    if path.physical_id().as_deref() != Some(m.id.as_str()) { bail!("Physical display changed"); }
    let (current, min, max) = path.dpi().context("Windows scaling unavailable")?;
    if percent != 0 && (!(min..=max).contains(&percent) || !crate::proto::DPI_SCALE_STEPS.contains(&percent)) {
        bail!("Unsupported Windows scaling: {percent}%");
    }
    change_physical_dpi(
        file,
        &m.id,
        current,
        percent,
        || pre_icons,
        |target| path.apply_dpi(target, current, Some(&m.id)),
        Some(&file.with_file_name("pending-icons.json")),
    )
}

fn change_physical_dpi(
    file: &Path,
    id: &str,
    current: u16,
    percent: u16,
    capture_icons: impl FnOnce() -> Option<crate::desktop_icons::Snapshot>,
    apply: impl FnOnce(u16) -> Result<()>,
    pending_file: Option<&Path>,
) -> Result<Option<crate::desktop_icons::Snapshot>> {
    let mut state = read_dpi_restore(file)?;
    let original = state.originals.get(id).copied();
    if percent == 0 || original == Some(percent) {
        if let Some(target) = original {
            if current != target { apply(target)?; }
            state.originals.remove(id);
            return save_dpi_progress(file, state, pending_file);
        }
    } else if percent != current {
        let first = state.originals.is_empty();
        if first && state.icon_snap.is_none() {
            state.icon_snap = capture_icons();
        }
        if let std::collections::btree_map::Entry::Vacant(e) = state.originals.entry(id.to_owned()) {
            e.insert(current);
            save_dpi_restore(file, &state)?;
            if first && let (Some(path), Some(snap)) = (pending_file, &state.icon_snap) {
                crate::desktop_icons::retire_handed_off_snapshot(path, snap);
            }
        }
        apply(percent)?;
    }
    Ok(None)
}

fn save_dpi_progress(file: &Path, mut state: DpiRestoreState, pending_file: Option<&Path>)
    -> Result<Option<crate::desktop_icons::Snapshot>>
{
    let snap = state.originals.is_empty().then(|| state.icon_snap.take()).flatten();
    if let (Some(path), Some(snap)) = (pending_file, &snap) {
        crate::desktop_icons::persist_pending(path, snap)?;
    }
    save_dpi_restore(file, &state)?;
    Ok(snap)
}

pub(crate) fn restore_all_physical_dpi(file: &Path) -> Result<Option<crate::desktop_icons::Snapshot>> {
    let mut state = read_dpi_restore(file)?;
    if state.originals.is_empty() { return Ok(None); }
    let paths = vdisplay::list_active_paths();
    let before = state.originals.len();
    for path in &paths {
        if ActivePath::unique(&paths, &path.device_name).is_none() { continue; }
        if let Some(id) = path.physical_id() && let Some(original) = state.originals.get(&id)
            && let Some((current, _, _)) = path.dpi() {
            match path.apply_dpi(*original, current, Some(&id)) {
                Ok(()) => { state.originals.remove(&id); }
                Err(e) => log!("dpi: retaining original scale for {}: {e:#}", path.device_name),
            }
        }
    }
    if state.originals.len() != before {
        return save_dpi_progress(file, state, Some(&file.with_file_name("pending-icons.json")));
    }
    Ok(None)
}

/// The list for the viewer, with the streamed display index.
pub fn message(sel: &Selection) -> Msg {
    let s = sel.0.lock().unwrap();
    Msg::Monitors {
        list: s.list.to_vec(),
        current: s.current as u8,
    }
}

/// Snapshot of the current displays list.
pub fn snapshot(sel: &Selection) -> Vec<MonitorDesc> {
    sel.0.lock().unwrap().list.to_vec()
}

/// Shared snapshot of the current displays list without cloning `MonitorDesc` entries.
pub fn snapshot_arc(sel: &Selection) -> Arc<[MonitorDesc]> {
    sel.0.lock().unwrap().list.clone()
}

/// The streamed display's refresh rate in Hz: the most frames it can show
/// (60 when Windows does not say).
pub fn refresh_hz(sel: &Selection) -> u32 {
    let name = {
        let s = sel.0.lock().unwrap();
        s.list.get(s.current).map(|m| m.name.clone())
    };
    let Some(name) = name else { return 60 };
    query_refresh_hz(&name) as u32
}

/// The viewer asked for display `index` (0-based) of the list it was sent.
/// True when the capture has to move to another display.
pub fn select(sel: &Selection, index: u8) -> Result<bool> {
    let mut s = sel.0.lock().unwrap();
    let i = index as usize;
    if i >= s.list.len() {
        bail!(
            "the viewer asked for display {}, but there are {}",
            i + 1,
            s.list.len()
        );
    }
    let target = s.list[i].clone();
    if let Some(cur_id) = s.private_id.as_deref() {
        if !roster_allowed(true, &s.list) || !target.is_virtual || target.id.is_empty()
            || (sel.is_detached() && cur_id != target.id)
        {
            return Err(DisplayUnavailable.into());
        }
        if cur_id == target.id {
            if s.is_warp { s.switch = true; return Ok(true); }
            return Ok(false);
        }
        s.private_id = Some(target.id);
        s.switch = true;
        return Ok(true);
    }
    let already_streaming = s
        .list
        .get(s.current)
        .is_some_and(|m| m.id == target.id && m.name == target.name);
    if already_streaming {
        s.wanted_id = Some(target.id);
        if s.is_warp { s.switch = true; return Ok(true); }
        return Ok(false);
    }
    s.wanted_id = Some(target.id);
    s.switch = true;
    Ok(true)
}

/// The viewer asked for another display (cheap: called on every frame).
pub fn switch_pending(sel: &Selection) -> bool {
    sel.0.lock().unwrap().switch
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReopenCheck {
    None,
    Changed,
    PrivateSourceLost(&'static str),
}

/// Called often by the capture loop: reports whether it should reopen because
/// the viewer picked another display, displays changed, or private CCD
/// isolation failed.
pub fn should_reopen(sel: &Selection) -> ReopenCheck {
    let (vdisp, verify_source) = {
        let mut s = sel.0.lock().unwrap();
        if s.switch || s.factory.as_ref().is_some_and(|f| !unsafe { f.IsCurrent() }.as_bool()) {
            return ReopenCheck::Changed;
        }
        if s.private_id.is_none() && s.topology_worker.as_ref().is_some_and(|w| w.changed(&s.list)) {
            return ReopenCheck::Changed;
        }
        if s.checked.is_some_and(|t| t.elapsed() < CHECK_EVERY) { return ReopenCheck::None; }
        s.checked = Some(Instant::now());
        if s.private_id.is_none() {
            let (list, vdisp) = (s.list.clone(), s.vdisp.clone());
            s.topology_worker.get_or_insert_with(TopologyWorker::start).request(list, vdisp);
            return ReopenCheck::None;
        }
        (s.vdisp.clone(), s.list.get(s.current).map(|m| m.name.clone()).unwrap_or_default())
    };
    // A clone can change CCD topology while leaving DXGI's display list unchanged.
    if let Err(reason) = sel.verify_private_output_reason(&verify_source) {
        return ReopenCheck::PrivateSourceLost(reason);
    }
    if vdisp.as_ref().is_some_and(|m| m.is_attaching()) {
        return ReopenCheck::None;
    }
    let Ok((found, _)) = enumerate(vdisp.as_ref()) else {
        return ReopenCheck::Changed;
    };
    let s = sel.0.lock().unwrap();
    let changed = found.len() != s.list.len() || found.iter().zip(s.list.iter()).any(|(f, m)| f.desc != *m);
    if changed {
        log!("displays changed ({} now)", found.len());
        ReopenCheck::Changed
    } else {
        ReopenCheck::None
    }
}

/// Index of the display to ask for: `step` -1 / +1 cycles from `current`
/// through `count` displays, wrapping around.
pub fn cycle(current: usize, count: usize, step: i32) -> usize {
    if count == 0 {
        return 0;
    }
    (current as i64 + step as i64).rem_euclid(count as i64) as usize
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires an active Windows monitor and D3D device"]
    fn live_primary_snapshot_opens_once_and_cannot_authorize_private_capture() -> Result<()> {
        let initial = NORMAL_ENUMERATIONS.get();
        let snapshot = DisplaySnapshot::read(None)?;
        anyhow::ensure!(!snapshot.found.is_empty(), "no active Windows display");
        let sel = Selection::default();
        let mut gpu = None;
        let (output, rect, _) = open_snapshot(&sel, &mut gpu, Some(snapshot))?;
        assert_eq!(rect, unsafe { output.GetDesc()? }.DesktopCoordinates);
        assert_eq!(NORMAL_ENUMERATIONS.get() - initial, 1);
        let snapshot = DisplaySnapshot::read(None)?;
        sel.protect("missing-private-display".into(), false);
        let error = open_snapshot(&sel, &mut gpu, Some(snapshot)).unwrap_err();
        assert!(error.is::<DisplayUnavailable>());
        Ok(())
    }

    use super::*;
    use crate::proto::VDISP_KIND_TEMP;

    #[test]
    fn legacy_dpi_marker_preserves_original_values() {
        let file = std::env::temp_dir().join(format!("rc-legacy-dpi-{}.json", iroh::SecretKey::generate().public()));
        std::fs::write(&file, br#"{"monitor-a":125,"monitor-b":150}"#).unwrap();
        let state = read_dpi_restore(&file).unwrap();
        assert_eq!(state.originals, BTreeMap::from([("monitor-a".into(), 125), ("monitor-b".into(), 150)]));
        assert!(state.icon_snap.is_none());
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn physical_dpi_keeps_first_scale_and_icons_until_restoration_is_confirmed() {
        let file = std::env::temp_dir().join(format!("rc-dpi-{}-{}.json", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let orig_icons = vec![("desktop-item".to_string(), 100, 200)];
        let mut captures = 0usize;
        for (current, selected) in [(125, 150), (150, 200)] {
            change_physical_dpi(
                &file,
                "screen",
                current,
                selected,
                || {
                    captures += 1;
                    Some(orig_icons.clone())
                },
                |target| {
                    assert_eq!(target, selected);
                    let saved = read_dpi_restore(&file)?;
                    assert_eq!(saved.originals["screen"], 125);
                    assert_eq!(saved.icon_snap.as_ref(), Some(&orig_icons));
                    Ok(())
                },
                None,
            ).unwrap();
        }
        assert_eq!(captures, 1);
        assert!(change_physical_dpi(&file, "screen", 200, 0, || None, |_| bail!("disconnected"), None).is_err());
        let restored = change_physical_dpi(
            &file, "screen", 200, 0, || None,
            |target| { assert_eq!(target, 125); Ok(()) }, None,
        ).unwrap();
        assert_eq!(restored, Some(orig_icons.clone()));
        assert!(!file.exists());

        // Selecting the original DPI explicitly also restores icons and clears the file.
        change_physical_dpi(&file, "screen", 125, 150, || Some(orig_icons.clone()), |_| Ok(()), None).unwrap();
        let restored = change_physical_dpi(&file, "screen", 150, 125, || None,
            |target| { assert_eq!(target, 125); Ok(()) }, None).unwrap();
        assert_eq!(restored, Some(orig_icons.clone()));
        assert!(!file.exists());

        change_physical_dpi(&file, "screen", 125, 150, || Some(orig_icons.clone()), |_| Ok(()), None).unwrap();
        let restored = change_physical_dpi(
            &file, "screen", 125, 125, || None, |_| panic!("already at original DPI"), None,
        ).unwrap();
        assert_eq!(restored, Some(orig_icons));
        assert!(!file.exists());
    }

    fn mon(name: &str, x: i32, primary: bool) -> MonitorDesc {
        MonitorDesc {
            name: name.into(),
            id: name.into(),
            dpi_percent: 0, dpi_min_percent: 0, dpi_max_percent: 0,
            x,
            y: 0,
            width: 1920,
            height: 1080,
            primary,
            rotation: 0,
            hz: 60,
            is_virtual: false,
            kind: VDISP_KIND_NONE,
            slot: 0,
            protected: false,
            is_privacy_auto: false,
        }
    }

    fn vmon(name: &str, id: &str, slot: u8) -> MonitorDesc {
        MonitorDesc {
            name: name.into(),
            id: id.into(),
            dpi_percent: 0, dpi_min_percent: 0, dpi_max_percent: 0,
            x: 1920,
            y: 0,
            width: 2400,
            height: 1080,
            primary: false,
            rotation: 0,
            hz: 120,
            is_virtual: true,
            kind: VDISP_KIND_TEMP,
            slot,
            protected: false,
            is_privacy_auto: slot == 0,
        }
    }

    #[test]
    fn issue68_detached_retry_requires_the_committed_pin_not_a_pending_request() {
        let sel = Selection::detached("a".into());
        assert_eq!(sel.detached_output(), None);
        sel.0.lock().unwrap().list = vec![vmon("DISPLAY1", "a", 1)].into();
        assert_eq!(sel.detached_output(), Some(("a".into(), "DISPLAY1".into())));
        sel.protect_sibling("a", "main", "owner", true);
        assert_eq!(sel.detached_output(), Some(("a".into(), "DISPLAY1".into())));
        sel.request_reopen();
        assert_eq!(sel.detached_output(), None);
    }

    #[test]
    fn issue68_reverify_revokes_only_the_failed_pin_even_after_a_mixed_refresh() {
        let sel = Selection::default();
        let a = vmon("DISPLAY1", "a", 1);
        let b = vmon("DISPLAY2", "b", 2);
        apply_refreshed_list(&sel, &[], vec![a.clone(), b.clone()]);
        sel.protect("a".into(), false);
        sel.switch_private_primary(1, |_, _, _| Ok(true)).unwrap();
        let receipt = sel.0.lock().unwrap().bind_receipt.clone().unwrap();
        sel.switch_private_primary(0, |_, _, _| Ok(true)).unwrap();
        sel.switch_private_primary(1, |_, _, _| Ok(true)).unwrap();
        assert!(sel.finish_reverify(Some("b"), Some(&receipt), false).unwrap_err().is::<DisplayUnavailable>());
        assert!(switch_pending(&sel));
        assert_eq!(sel.0.lock().unwrap().list.len(), 2);
        let current = {
            let mut s = sel.0.lock().unwrap();
            s.switch = false;
            s.bind_receipt.clone()
        };
        apply_refreshed_list(&sel, &[], vec![a, b]);
        apply_refreshed_list(&sel, &[], vec![mon("physical", 0, true)]);
        assert!(switch_pending(&sel));
        let witness = sel.verify_private_sibling_output("DISPLAY2");
        assert!(witness.is_err(), "no display manager, so no valid witness");
        assert!(sel.finish_reverify(Some("b"), current.as_ref(), witness.is_ok()).unwrap_err().is::<DisplayUnavailable>());
        let s = sel.0.lock().unwrap();
        assert!(!s.switch && s.list.is_empty() && s.current == 0);
        assert!(s.same_pin(Some("b"), current.as_ref()));
    }

    #[test]
    fn issue68_private_mapping_rejects_unnamed_and_cloned_sources() {
        let live = [vdisplay::VirtualDisplayInfo {
            slot: 1, id: "a".into(), guid: Default::default(), device_name: "DISPLAY1".into(),
            adapter_luid: Default::default(), target_id: 1, width: 1920, height: 1080, hz: 60,
            dpi_percent: 100, kind: vdisplay::DisplayKind::Temporary, source: vdisplay::DisplaySource::Local,
            peer_slot: 0, expires_at: None, protected: false,
        }];
        for name in [None, Some(""), Some("DISPLAY1"), Some("display1")] {
            assert!(unique_private_source(name.map(str::to_owned), &live).is_none());
        }
        assert_eq!(unique_private_source(Some("DISPLAY2".into()), &live).as_deref(), Some("DISPLAY2"));
    }

    #[test]
    fn issue68_same_gdi_name_cannot_replace_the_opened_monitor_handle() {
        use windows::Win32::Graphics::{Dxgi::DXGI_OUTPUT_DESC, Gdi::HMONITOR};
        let original = HMONITOR(1usize as *mut _);
        let mut d = DXGI_OUTPUT_DESC { AttachedToDesktop: true.into(), Monitor: original, ..Default::default() };
        for (c, value) in d.DeviceName.iter_mut().zip("DISPLAY1".encode_utf16()) { *c = value; }
        assert!(output_matches(d, "DISPLAY1", Some(original)));
        d.Monitor = HMONITOR(2usize as *mut _);
        assert!(!output_matches(d, "DISPLAY1", Some(original)));
    }

    #[test]
    fn issue68_plain_detached_needs_fresh_id_selection_even_when_dxgi_matches() {
        let sel = Selection::detached("a".into());
        assert!(!sel.finish_reverify(None, None, true).unwrap());
        assert!(sel.finish_reverify(None, None, false).unwrap_err().is::<DisplayUnavailable>());
        sel.protect_sibling("a", "main", "owner", false);
        assert!(!sel.is_plain_detached());
        assert!(sel.finish_reverify(Some("a"), None, true).unwrap());
        assert!(sel.finish_reverify(Some("a"), None, false).unwrap_err().is::<DisplayUnavailable>());
    }

    #[test]
    fn issue68_expired_switch_requires_a_different_explicit_selection() {
        let sel = Selection::default();
        apply_refreshed_list(&sel, &[], vec![mon("a", 0, true), mon("b", 1920, false)]);
        assert!(!sel.take_expired_switch());
        assert!(!switch_pending(&sel));
        assert!(select(&sel, 1).unwrap());
        assert!(sel.take_expired_switch());
        assert!(switch_pending(&sel));
        assert!(!select(&sel, 0).unwrap());
        assert!(!sel.take_expired_switch());
        assert!(!switch_pending(&sel));
        sel.protect("private".into(), true);
        assert!(!sel.take_expired_switch());
        assert!(!switch_pending(&sel));
    }

    #[test]
    fn issue68_missing_private_witness_consumes_only_the_failed_switch() {
        let sel = Selection::default();
        sel.protect("a".into(), true);
        let mut gpu = None;
        let error = open_with_gpu(&sel, &mut gpu).unwrap_err();
        assert!(error.is::<DisplayUnavailable>());
        assert_eq!(sel.private_primary().as_deref(), Some("a"));
        assert!(!switch_pending(&sel));
        assert!(!sel.touch_output_ready(RECT::default(), true));
    }

    #[test]
    fn touch_waits_for_selected_monitor_and_capture_rect_to_agree() {
        let sel = Selection::default();
        let left = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
        let primary = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        sel.0.lock().unwrap().list = vec![mon("A", 0, true), mon("B", -1920, false)].into();
        assert!(sel.touch_output_ready(primary, false));
        assert!(select(&sel, 1).unwrap());
        assert!(!sel.touch_output_ready(primary, false)); // Before capture starts opening.
        { let mut s = sel.0.lock().unwrap(); s.current = 1; s.switch = false; }
        assert!(!sel.touch_output_ready(primary, false)); // Opened, rectangle not published yet.
        assert!(sel.touch_output_ready(left, false));
    }

    #[test]
    fn detached_selection_can_switch_displays_and_tracks_active_id() {
        let a = mon("A", 0, true);
        let b = vmon("DISPLAY2", "uuid-B", 1);
        let sel = Selection::detached("uuid-B".into());
        assert!(sel.is_detached());
        assert_eq!(sel.active_id().as_deref(), Some("uuid-B"));
        {
            let mut s = sel.0.lock().unwrap();
            s.list = vec![a.clone(), b.clone()].into();
            s.current = 1;
        }
        // Detached window freely switches to display A.
        assert!(select(&sel, 0).unwrap());
        assert!(switch_pending(&sel));
        assert_eq!(sel.active_id().as_deref(), Some("A"));
        // Removing virtual display B keeps wanted_id = A intact.
        let _ = apply_refreshed_list(&sel, &[], vec![a.clone()]);
        assert_eq!(sel.active_id().as_deref(), Some("A"));
        assert_eq!(pinned_index(&[a.clone()], sel.active_id().as_deref().unwrap()).unwrap(), 0);
        // If the active display vanishes, wanted_id stays set so open_with_gpu fails with DisplayUnavailable.
        let _ = apply_refreshed_list(&sel, &[], vec![b.clone()]);
        assert_eq!(sel.active_id().as_deref(), Some("A"));
        assert!(pinned_index(&[b], sel.active_id().as_deref().unwrap()).is_err());
    }

    #[test]
    fn private_primary_switch_commits_only_verified_choice_and_preserves_old_on_busy() {
        let sel = Selection::default();
        let a = vmon("DISPLAY2", "A", 1);
        let b = vmon("DISPLAY3", "B", 2);
        apply_refreshed_list(&sel, &[], vec![a, b]);
        sel.protect("A".into(), false);
        assert!(sel.switch_private_primary(1, |_, _, _| anyhow::bail!("topology busy")).is_err());
        assert_eq!(sel.active_id().as_deref(), Some("A"));
        let mut receipt = None;
        assert!(sel.switch_private_primary(1, |old, new, bound| {
            assert_eq!((old, new.id.as_str()), ("A", "B"));
            receipt = Some(Arc::clone(bound));
            Ok(true)
        }).unwrap());
        assert!(sel.requires_exact_output() && switch_pending(&sel) && sel.needs_output_bound_capture());
        assert_eq!(sel.active_id().as_deref(), Some("B"));
        assert!(!sel.switch_private_primary(1, |_, _, _| unreachable!()).unwrap());
        assert!(sel.switch_private_primary(7, |_, _, _| unreachable!()).is_err());
        // Returning to A invalidates B's in-flight open even if its GPU setup finishes later.
        assert!(sel.switch_private_primary(0, |_, _, _| Ok(true)).unwrap());
        let stale = receipt.unwrap();
        assert!(!sel.confirm_handoff(&stale, "DISPLAY3").unwrap());
        assert!(!stale.load(std::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn privacy_pin_survives_refresh_and_can_only_be_cleared_after_restore() {
        let sel = Selection::default();
        let target = vmon("DISPLAY2", "uuid-B", 1);
        let other = vmon("DISPLAY3", "uuid-C", 2);
        let physical = mon("DISPLAY2", 0, true);
        assert!(!sel.requires_exact_output());
        sel.protect(target.id.clone(), false);
        assert!(sel.requires_exact_output());
        assert!(!sel.is_detached());
        assert_eq!(private_index(&[other.clone(), target.clone()], "uuid-B").unwrap(), 1);
        assert!(private_index(&[target.clone(), physical.clone()], "uuid-B").is_err());
        apply_refreshed_list(&sel, &[], vec![other.clone(), physical]);
        assert!(select(&sel, 0).is_err());
        set_wanted_id(&sel, Some(other.id.clone()), true);
        assert_eq!(sel.active_id().as_deref(), Some("uuid-B"));
        assert!(private_index(&snapshot(&sel), "uuid-B").is_err());
        assert!(sel.restore_privacy(|| anyhow::bail!("restore failed")).is_err());
        assert!(sel.requires_exact_output());
        sel.restore_privacy(|| Ok(())).unwrap();
        assert!(!sel.requires_exact_output());
        apply_refreshed_list(&sel, &[], vec![other, mon("P", 0, true)]);
        assert!(select(&sel, 1).is_ok());
    }

    #[test]
    fn privacy_on_fences_queued_older_monitor_messages_until_off() {
        let mut private = false;
        let ordinary = Msg::Monitors { list: vec![mon("P", 0, true)], current: 0 };
        let safe = Msg::Monitors { list: vec![vmon("V", "target", 1)], current: 0 };
        let state = |on, physical| Msg::PrivacyScreenState { on, error: String::new(), allowed: true, physical };
        assert!(publish_after_privacy(&ordinary, &mut private));
        assert!(publish_after_privacy(&state(true, false), &mut private));
        assert!(publish_after_privacy(&ordinary, &mut private), "overlay privacy must not fence physical monitors");
        assert!(publish_after_privacy(&state(true, true), &mut private));
        assert!(publish_after_privacy(&safe, &mut private));
        assert!(!publish_after_privacy(&ordinary, &mut private));
        assert!(publish_after_privacy(&state(false, false), &mut private));
        assert!(publish_after_privacy(&ordinary, &mut private));
    }

    #[test]
    fn private_monitor_menu_retains_indices_until_the_topology_settles() {
        let sel = Selection::default();
        let p = mon("P", 0, true);
        let first = vmon("V1", "target", 1);
        let second = vmon("V2", "sibling", 2);
        let mixed = vec![p.clone(), first.clone(), second.clone()];
        apply_refreshed_list(&sel, &[], mixed.clone());
        sel.protect(first.id.clone(), false);
        assert!(snapshot(&sel).is_empty(), "ordinary menu must not cross the privacy boundary");

        let safe = vec![second.clone(), first.clone()];
        apply_refreshed_list(&sel, &[], safe.clone());
        let transient = apply_refreshed_list(&sel, &[], mixed.clone());
        for m in [transient, message(&sel)] {
            assert!(matches!(m, Msg::Monitors { list, current: 1 } if list == safe));
        }
        assert_eq!(snapshot(&sel), safe);
        assert!(switch_pending(&sel), "the retained menu is not a capture authorization");
        assert!(select(&sel, 0).unwrap(), "physical privacy allows switching between active virtual displays");
        assert_eq!(sel.active_id().as_deref(), Some(second.id.as_str()));
        assert!(select(&sel, 1).unwrap());
        assert_eq!(sel.active_id().as_deref(), Some(first.id.as_str()));
        assert!(!select(&sel, 1).unwrap());
        assert!(!roster_allowed(true, &mixed));

        let settled = vec![first, second, vmon("V3", "new", 3)];
        assert!(matches!(apply_refreshed_list(&sel, &[], settled.clone()),
            Msg::Monitors { list, current: 0 } if list == settled));
        sel.restore_privacy(|| Ok(())).unwrap();
        assert!(matches!(apply_refreshed_list(&sel, &[], mixed.clone()),
            Msg::Monitors { list, .. } if list == mixed));
    }

    #[test]
    fn detached_pin_never_uses_alias_primary_or_previous_index() {
        let a = mon("A", 0, true);
        let b = vmon("DISPLAY2", "uuid-B", 1);
        assert_eq!(pinned_index(&[a.clone(), b.clone()], "uuid-B").unwrap(), 1);
        assert_eq!(pinned_index(&[b.clone(), a.clone()], "uuid-B").unwrap(), 0);
        assert!(pinned_index(&[a.clone(), b], "DISPLAY2").is_err());
        assert!(pinned_index(&[a.clone()], "uuid-B").is_err());
        assert!(pinned_index(&[a], "").is_err());
        assert!(pinned_index(&[], "uuid-B").is_err());
    }

    #[test]
    fn choose_wanted_then_primary() {
        let list = [mon("B", -1920, false), mon("A", 0, true), mon("C", 1920, false)];
        assert_eq!(choose(&list, None, &[]), Some((1, false)));
        assert_eq!(choose(&list, Some("C"), &[]), Some((2, false)));
        assert_eq!(choose(&list, Some("gone"), &[]), Some((1, true)), "falls back to the primary");
        let no_primary = [mon("B", -1920, false), mon("C", 1920, false)];
        assert_eq!(choose(&no_primary, None, &[]), Some((0, false)));
        assert_eq!(choose(&[], Some("A"), &[]), None);

        // Prefers physical primary over virtual, and first virtual when no physical exist.
        let mixed = [vmon("V1", "uuid-1", 1), mon("P1", 0, false)];
        assert_eq!(choose(&mixed, None, &[]), Some((1, false)));
        assert_eq!(choose(&mixed, Some("uuid-1"), &[]), Some((0, false)));
        let virt_only = [vmon("V1", "uuid-1", 1), vmon("V2", "uuid-2", 2)];
        assert_eq!(choose(&virt_only, None, &[]), Some((0, false)));
    }

    #[test]
    fn issue11_empty_dxgi_distinguishes_headless_from_display_handoff() {
        use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER};
        let ccd = |rc: windows::Win32::Foundation::WIN32_ERROR| Err(windows::core::Error::from_hresult(rc.to_hresult()).into());
        assert!(empty_dxgi_paths(Ok((vec![], false)), false).is_ok());
        for pending in [empty_dxgi_paths(Ok((vec![], false)), true),
                        empty_dxgi_paths(Ok((vec![], true)), false),
                        empty_dxgi_paths(ccd(ERROR_INSUFFICIENT_BUFFER), false)] {
            assert!(pending.is_err_and(|e| e.is::<DisplayPending>() && !e.is::<DisplayUnavailable>()));
        }
        assert!(empty_dxgi_paths(ccd(ERROR_ACCESS_DENIED), true).is_err_and(|e| !e.is::<DisplayPending>()));
    }

    #[test]
    fn issue11_headless_default_needs_a_live_managed_alternative() {
        let mut list = [mon("P", 0, true), vmon("V", "uuid", 1)];
        let mut paths = [ActivePath::default(), ActivePath::default()];
        paths[0].device_name = "P".into();
        paths[0].placeholder = true;
        paths[1].device_name = "V".into();
        assert_eq!(choose(&list, None, &paths), Some((1, false)));
        assert_eq!(choose(&list, Some("P"), &paths), Some((0, false)));
        assert_eq!(choose(&list, None, &paths[..1]), Some((0, false)));
        list[1].width = 0;
        assert_eq!(choose(&list, None, &paths), Some((0, false)));
    }

    #[test]
    fn select_checks_the_index() {
        let sel = Selection::default();
        sel.0.lock().unwrap().list = vec![mon("A", 0, true), mon("B", 1920, false)].into();
        assert!(!select(&sel, 0).unwrap(), "already streamed");
        assert!(select(&sel, 2).is_err());
        assert!(!sel.0.lock().unwrap().switch);
        assert!(select(&sel, 1).unwrap());
        assert_eq!(should_reopen(&sel), ReopenCheck::Changed);
        assert_eq!(sel.0.lock().unwrap().wanted_id.as_deref(), Some("B"));
    }

    #[test]
    fn refresh_after_change_reopens_capture_when_secondary_virtual_display_closes() {
        let sel = Selection::default();
        {
            let mut s = sel.0.lock().unwrap();
            s.list = vec![mon("A", 0, true), vmon("V1", "uuid-1", 1)].into();
            s.current = 0;
            s.wanted_id = Some("A".into());
            s.switch = false;
        }
        // Closing V1 while staying on primary A must still request a capture reopen.
        let msg = apply_refreshed_list(&sel, &[], vec![mon("A", 0, true)]);
        assert!(matches!(msg, Msg::Monitors { ref list, current: 0 } if list.len() == 1));
        assert!(switch_pending(&sel));
        assert_eq!(should_reopen(&sel), ReopenCheck::Changed);
        assert_eq!(sel.0.lock().unwrap().wanted_id.as_deref(), Some("A"));

        // Identical list with no selection change should not trigger a spurious reopen.
        sel.0.lock().unwrap().switch = false;
        let _ = apply_refreshed_list(&sel, &[], vec![mon("A", 0, true)]);
        assert!(!switch_pending(&sel));

        // Closing the currently streamed virtual display falls back to primary and reopens.
        {
            let mut s = sel.0.lock().unwrap();
            s.list = vec![mon("A", 0, true), vmon("V1", "uuid-1", 1)].into();
            s.current = 1;
            s.wanted_id = Some("uuid-1".into());
            s.switch = false;
        }
        let msg = apply_refreshed_list(&sel, &[], vec![mon("A", 0, true)]);
        assert!(matches!(msg, Msg::Monitors { ref list, current: 0 } if list.len() == 1));
        assert!(switch_pending(&sel));
        assert_eq!(sel.0.lock().unwrap().wanted_id, None);
    }

    #[test]
    fn late_worker_result_is_tied_to_the_open_roster() {
        let worker = TopologyWorker::start();
        let opened: Arc<[MonitorDesc]> = vec![mon("A", 0, true)].into();
        let reopened: Arc<[MonitorDesc]> = opened.to_vec().into();
        worker.mailbox.0.lock().unwrap().changed = Some(opened.clone());
        assert!(!worker.changed(&reopened));
        worker.mailbox.0.lock().unwrap().changed = Some(opened.clone());
        assert!(worker.changed(&opened));
        assert!(!worker.changed(&opened));
    }

    #[test]
    fn cycle_wraps() {
        assert_eq!(cycle(0, 3, 1), 1);
        assert_eq!(cycle(2, 3, 1), 0);
        assert_eq!(cycle(0, 3, -1), 2);
        assert_eq!(cycle(0, 1, 1), 0);
        assert_eq!(cycle(0, 0, -1), 0);
    }

    #[test]
    fn rotation_in_degrees() {
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
        };
        assert_eq!(rotation_degrees(DXGI_MODE_ROTATION_IDENTITY), 0);
        assert_eq!(rotation_degrees(DXGI_MODE_ROTATION_UNSPECIFIED), 0);
        assert_eq!(rotation_degrees(DXGI_MODE_ROTATION_ROTATE90), 90);
        assert_eq!(rotation_degrees(DXGI_MODE_ROTATION_ROTATE270), 270);
    }

    #[test]
    fn normalizes_ntsc_truncated_refresh_rates() {
        assert_eq!(normalize_refresh_hz(0), 60);
        assert_eq!(normalize_refresh_hz(1), 60);
        assert_eq!(normalize_refresh_hz(29), 30);
        assert_eq!(normalize_refresh_hz(59), 60);
        assert_eq!(normalize_refresh_hz(119), 120);
        assert_eq!(normalize_refresh_hz(143), 144);
        assert_eq!(normalize_refresh_hz(164), 165);
        assert_eq!(normalize_refresh_hz(239), 240);
        assert_eq!(normalize_refresh_hz(60), 60);
        assert_eq!(normalize_refresh_hz(144), 144);
    }

    #[test]
    fn attaching_unregistered_output_is_filtered_case_insensitively() {
        let attaching = vec![r"\\.\DISPLAY2".to_string()];
        assert!(is_attaching_unregistered_output(false, r"\\.\display2", &attaching));
        assert!(!is_attaching_unregistered_output(false, r"\\.\DISPLAY1", &attaching));
        assert!(!is_attaching_unregistered_output(true, r"\\.\DISPLAY2", &attaching));
    }

    #[test]
    fn issue68_private_error_context_preserves_display_unavailable_and_reason() {
        let err = anyhow::Error::new(DisplayUnavailable)
            .context("ccd_pin_missing")
            .context("should_reopen");
        assert!(err.is::<DisplayUnavailable>());
        let formatted = format!("{err:#}");
        assert!(formatted.contains("should_reopen") && formatted.contains("ccd_pin_missing"),
            "missing diagnostic context: {formatted}");

        let sel = Selection::default();
        sel.0.lock().unwrap().private_id = Some("uuid-priv".into());
        assert_eq!(sel.verify_private_output_reason(r"\\.\DISPLAY1"), Err("no_vdisp"));
        assert!(matches!(sel.verify_private_sibling_output(r"\\.\DISPLAY1"), Err(DisplayUnavailable)));
    }

    #[test]
    fn private_displays_distinguishes_ccd_empty_and_ccd_physical_active() {
        use windows::Win32::{
            Devices::Display::{DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI, DISPLAYCONFIG_PATH_INFO},
            Foundation::LUID,
            Graphics::Gdi::DISPLAYCONFIG_PATH_ACTIVE,
        };

        let vd = VirtualDisplayManager::empty_for_test();
        assert_eq!(private_displays(&vd, &[], "priv-1").unwrap_err(), CCD_EMPTY);

        let mut phys = DISPLAYCONFIG_PATH_INFO::default();
        phys.flags = DISPLAYCONFIG_PATH_ACTIVE;
        phys.targetInfo.adapterId = LUID { LowPart: 1, HighPart: 0 };
        phys.targetInfo.id = 100;
        phys.targetInfo.targetAvailable = true.into();
        phys.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
        assert_eq!(private_displays(&vd, &[phys], "priv-1").unwrap_err(), CCD_PHYSICAL_ACTIVE);
    }
}
