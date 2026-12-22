use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use windows::Win32::Foundation::HWND;

use crate::{
    keys, log,
    proto::{MonitorDesc, Msg, VDRIVER_NOT_INSTALLED, WIN_WATCH_LIST, WIN_WATCH_OFF, WindowDesc},
};

use super::{
    cursor_state::invalidate_cursor, detached, game_mouse, input, send_ctrl, set_detached,
    show_title, try_send_ctrl,
};

struct VdisplayMemoryState {
    supported: bool,
    owned: Vec<crate::proto::VdisplayMemoryEntry>,
}

struct DisplayState {
    /// The host's displays: (streamed index, full list), from its latest list.
    monitors: Mutex<(usize, Vec<MonitorDesc>)>,
    /// True when host has no display (`HINT_NO_DISPLAY`).
    no_display: AtomicBool,
    /// Visible top-level windows reported by the host (on-demand when the display menu opens).
    remote_windows: Mutex<Vec<WindowDesc>>,
    /// Host virtual display driver status (`VDRIVER_*`, error message).
    vdriver: Mutex<(u8, String)>,
    /// Last virtual display error sent by host (`Msg::VirtualDisplayError`).
    vdisp_err: Mutex<Option<String>>,
    /// Host-confirmed temporary displays owned by this controller in the active session.
    vdisp_memory: Mutex<VdisplayMemoryState>,
}

impl DisplayState {
    const fn new() -> Self {
        Self {
            monitors: Mutex::new((0, Vec::new())),
            no_display: AtomicBool::new(false),
            remote_windows: Mutex::new(Vec::new()),
            vdriver: Mutex::new((VDRIVER_NOT_INSTALLED, String::new())),
            vdisp_err: Mutex::new(None),
            vdisp_memory: Mutex::new(VdisplayMemoryState { supported: false, owned: Vec::new() }),
        }
    }
}

struct PrivacyState {
    /// True when host privacy screen is active (`Msg::PrivacyScreenState`).
    active: AtomicBool,
    /// True when host privacy screen is using physical display isolation.
    physical: AtomicBool,
    allowed: AtomicBool,
    request: Mutex<Option<(bool, Instant)>>,
    /// Last privacy screen error sent by host (`Msg::PrivacyScreenState`).
    error: Mutex<Option<String>>,
}

impl PrivacyState {
    const fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            physical: AtomicBool::new(false),
            allowed: AtomicBool::new(true),
            request: Mutex::new(None),
            error: Mutex::new(None),
        }
    }
}

struct MonitorDpiState {
    /// Active monitor DPI scaling chosen in the current session (monitor_id -> dpi_percent).
    session: Mutex<HashMap<String, u16>>,
    requested: Mutex<HashMap<String, u16>>,
}

pub fn set_vdriver_status(status: u8, error: String) {
    let win = crate::window::current_instance();
    *win.displays.roster.vdriver.lock().unwrap() = (status, error);
    crate::toolbar::refresh();
}

pub fn vdriver_status() -> (u8, String) {
    let win = crate::window::current_instance();
    win.displays.roster.vdriver.lock().unwrap().clone()
}

pub fn set_vdisplay_error(msg: String) {
    let win = crate::window::current_instance();
    *win.displays.roster.vdisp_err.lock().unwrap() = Some(msg);
    crate::toolbar::refresh();
}

pub fn vdisplay_error() -> Option<String> {
    let win = crate::window::current_instance();
    win.displays.roster.vdisp_err.lock().unwrap().clone()
}

pub fn clear_vdisplay_error() {
    let win = crate::window::current_instance();
    *win.displays.roster.vdisp_err.lock().unwrap() = None;
}

pub fn reset_vdisplay_memory() {
    let win = crate::window::current_instance();
    let mut g = win.displays.roster.vdisp_memory.lock().unwrap();
    g.supported = false;
    g.owned.clear();
}

pub fn vdisplay_memory_supported() -> bool {
    let win = crate::window::current_instance();
    win.displays.roster.vdisp_memory.lock().unwrap().supported
}

fn apply_vdisplay_memory_event(
    owned: &mut Vec<crate::proto::VdisplayMemoryEntry>,
    remembered: &mut Vec<crate::proto::VdisplaySpec>,
    remember_on: bool,
    event: crate::proto::VdisplayMemoryEvent,
) -> bool {
    match event {
        crate::proto::VdisplayMemoryEvent::Snapshot(entries) => {
            for entry in entries {
                if let Some(existing) = owned.iter_mut().find(|e| e.id.eq_ignore_ascii_case(&entry.id)) {
                    *existing = entry;
                } else {
                    owned.push(entry);
                }
            }
            false
        }
        crate::proto::VdisplayMemoryEvent::Created { id, spec } => {
            if let Some(existing) = owned.iter_mut().find(|e| e.id.eq_ignore_ascii_case(&id)) {
                existing.spec = spec;
                return false;
            }
            // A manual retry may fill a missing remembered slot, even at the four-slot limit.
            let before = remembered.len();
            let mut saved_index = None;
            if remember_on {
                saved_index = remembered
                    .iter()
                    .enumerate()
                    .filter(|(i, s)| {
                        (s.width, s.height, s.hz) == (spec.width, spec.height, spec.hz)
                            && !owned.iter().any(|e| e.saved_index == Some(*i as u8))
                    })
                    .min_by_key(|(_, s)| s.dpi_percent != spec.dpi_percent)
                    .map(|(i, _)| i as u8);
                if saved_index.is_none() && before < crate::proto::MAX_REMEMBERED_VDISPLAYS {
                    saved_index = Some(before as u8);
                    remembered.push(spec);
                }
            }
            owned.push(crate::proto::VdisplayMemoryEntry { id, spec, saved_index });
            remembered.len() != before
        }
        crate::proto::VdisplayMemoryEvent::Closed { id } => {
            let Some(pos) = owned.iter().position(|e| e.id.eq_ignore_ascii_case(&id)) else {
                return false;
            };
            let removed = owned.remove(pos);
            if !remember_on {
                return false;
            }
            let Some(rm_idx) = removed.saved_index.map(usize::from).filter(|&i| i < remembered.len()) else {
                return false;
            };
            remembered.remove(rm_idx);
            for e in owned.iter_mut() {
                if let Some(si) = &mut e.saved_index
                    && usize::from(*si) > rm_idx
                {
                    *si -= 1;
                }
            }
            true
        }
    }
}

fn apply_toggle_remember_vdisplays(
    owned: &mut [crate::proto::VdisplayMemoryEntry],
    remembered: &mut Vec<crate::proto::VdisplaySpec>,
    next_on: bool,
) {
    if next_on {
        *remembered = owned.iter().take(crate::proto::MAX_REMEMBERED_VDISPLAYS).map(|e| e.spec).collect();
        for (i, e) in owned.iter_mut().enumerate() {
            e.saved_index = (i < crate::proto::MAX_REMEMBERED_VDISPLAYS).then_some(i as u8);
        }
    }
}

pub fn on_vdisplay_memory(event: crate::proto::VdisplayMemoryEvent) {
    let win = crate::window::current_instance();
    let mut g = win.displays.roster.vdisp_memory.lock().unwrap();
    if matches!(event, crate::proto::VdisplayMemoryEvent::Snapshot(_)) {
        g.supported = true;
    }
    let remember_on = crate::quality::remember_vdisplays();
    let mut remembered = crate::quality::remembered_vdisplays();
    if apply_vdisplay_memory_event(&mut g.owned, &mut remembered, remember_on, event) {
        crate::quality::set_remembered_vdisplays(remembered);
    }
    drop(g);
    crate::toolbar::refresh();
}

pub fn toggle_remember_vdisplays() -> bool {
    let win = crate::window::current_instance();
    let mut g = win.displays.roster.vdisp_memory.lock().unwrap();
    let next_on = !crate::quality::remember_vdisplays();
    if next_on && !g.supported {
        return false;
    }
    let mut remembered = Vec::new();
    apply_toggle_remember_vdisplays(&mut g.owned, &mut remembered, next_on);
    crate::quality::set_remember_vdisplays(next_on, next_on.then_some(remembered));
    drop(g);
    crate::toolbar::refresh();
    next_on
}

pub fn set_no_display(on: bool) {
    let win = crate::window::current_instance();
    if win.displays.roster.no_display.swap(on, Ordering::SeqCst) != on {
        super::invalidate_absolute_position();
        if on {
            crate::view_scale::unpublish(super::picture());
            game_mouse::request_stop();
        }
        crate::toolbar::on_no_display_changed(on);
    }
}

pub fn no_display() -> bool {
    let win = crate::window::current_instance();
    win.displays.roster.no_display.load(Ordering::SeqCst)
}

pub fn set_privacy_screen(on: bool, error: String, allowed: bool, physical: bool) {
    let win = crate::window::current_instance();
    *win.displays.privacy.request.lock().unwrap() = None;
    {
        let mut monitors = win.displays.roster.monitors.lock().unwrap();
        if win.displays.privacy.active.swap(on, Ordering::SeqCst) != on {
            super::invalidate_absolute_position();
        }
        win.displays.privacy.physical.store(on && physical, Ordering::SeqCst);
        if !crate::monitors::roster_allowed(on && physical, &monitors.1) {
            *monitors = (0, Vec::new());
        }
    }
    win.displays.privacy.allowed.store(allowed, Ordering::SeqCst);
    *win.displays.privacy.error.lock().unwrap() = (!error.is_empty()).then_some(error);
    crate::toolbar::on_privacy_changed();
}

pub fn privacy_screen() -> bool {
    let win = crate::window::current_instance();
    win.displays.privacy.active.load(Ordering::SeqCst)
}

pub fn privacy_physical() -> bool {
    let win = crate::window::current_instance();
    win.displays.privacy.physical.load(Ordering::SeqCst)
}

pub fn privacy_allowed() -> bool {
    let win = crate::window::current_instance();
    win.displays.privacy.allowed.load(Ordering::SeqCst)
}

pub fn privacy_error() -> Option<String> {
    let win = crate::window::current_instance();
    win.displays.privacy.error.lock().unwrap().clone()
}

pub fn clear_privacy_error() {
    let win = crate::window::current_instance();
    *win.displays.privacy.error.lock().unwrap() = None;
}

pub fn pending_privacy() -> Option<bool> {
    let win = crate::window::current_instance();
    let mut request = win.displays.privacy.request.lock().unwrap();
    if request.is_some_and(|(_, when)| when.elapsed().as_secs() >= 15) {
        *request = None;
        *win.displays.privacy.error.lock().unwrap() =
            Some(crate::i18n::tr("主机尚未确认，请重试", "No confirmation from host. Try again.").into());
    }
    request.map(|(on, _)| on)
}

pub fn request_privacy_screen(on: bool) {
    let win = crate::window::current_instance();
    if pending_privacy().is_some() {
        return;
    }
    clear_privacy_error();
    let mut request = win.displays.privacy.request.lock().unwrap();
    let prefer_physical = !crate::quality::current().privacy_overlay();
    if win.state.get().is_some_and(|s| s.ctrl.send(Msg::SetPrivacyScreen { on, prefer_physical }).is_ok()) {
        super::invalidate_absolute_position();
        *request = Some((on, Instant::now()));
    }
}

pub fn monitors_list() -> (usize, Vec<MonitorDesc>) {
    let win = crate::window::current_instance();
    win.displays.roster.monitors.lock().unwrap().clone()
}

/// The host's displays: (streamed one, how many).
pub fn monitors() -> (usize, usize) {
    let win = crate::window::current_instance();
    let m = win.displays.roster.monitors.lock().unwrap();
    (m.0, m.1.len())
}

pub fn set_remote_windows(list: Vec<WindowDesc>) {
    let win = crate::window::current_instance();
    *win.displays.roster.remote_windows.lock().unwrap() = list;
    crate::toolbar::refresh();
}

pub fn remote_windows() -> Vec<WindowDesc> {
    let win = crate::window::current_instance();
    win.displays.roster.remote_windows.lock().unwrap().clone()
}

pub fn request_remote_windows(on: bool) {
    send_ctrl(Msg::WatchWindows { mode: if on { WIN_WATCH_LIST } else { WIN_WATCH_OFF } });
}

pub fn move_window_to_monitor(hwnd: u64, monitor: usize) {
    send_ctrl(Msg::MoveWindowToMonitor { hwnd, monitor: monitor.min(255) as u8 });
}

pub(crate) fn can_switch_private() -> bool {
    !detached()
        && input()
        && privacy_allowed()
        && pending_privacy().is_none()
        && crate::view::local().private_switch.load(Ordering::Acquire)
}

fn monitor_switch_blocked(
    privacy_physical: bool,
    current_index: usize,
    target_index: usize,
    can_switch_private: bool,
    all_virtual: bool,
) -> bool {
    privacy_physical && target_index != current_index && (!can_switch_private || !all_virtual)
}

fn should_save_selected_display(privacy_physical: bool) -> bool {
    !privacy_physical
}

pub fn select_monitor_index(index: usize) {
    let win = crate::window::current_instance();
    game_mouse::request_stop(); // also invalidate a queued auto-start for the old screen
    let phys_privacy = privacy_physical();
    let id_to_save = {
        let g = win.displays.roster.monitors.lock().unwrap();
        if monitor_switch_blocked(
            phys_privacy,
            g.0,
            index,
            can_switch_private(),
            g.1.iter().all(|m| m.is_virtual),
        ) {
            return;
        }
        g.1.get(index).map(|m| m.id.clone())
    };
    if id_to_save.is_none() || !try_send_ctrl(Msg::SelectMonitor { index: index.min(255) as u8 }) {
        return;
    }
    if detached() {
        if let Some(id) = id_to_save.as_deref() {
            set_detached(id);
        }
    } else if should_save_selected_display(phys_privacy)
        && let (Some(dev), Some(id)) = (crate::quality::current_device_id(), id_to_save)
    {
        crate::quality::save_vdisp_pref(&dev, |p| p.last_display_id = id);
    }
}

/// A physical desktop reported while privacy starts is not a new user choice.
fn remember_reported_monitor(
    pref: &mut crate::quality::VdisplayPref,
    id: &str,
    is_virtual: bool,
    is_privacy_auto: bool,
    host_mac: bool,
) {
    if is_privacy_auto {
        return;
    }
    if !pref.auto_privacy || is_virtual || host_mac || pref.last_display_id.is_empty() {
        id.clone_into(&mut pref.last_display_id);
    }
}

// An initial monitor announcement isn't a switch. It can arrive after the cursor
// reader's first (edge-triggered) hint, which must survive until first present.
fn game_mouse_display_changed(old: Option<&str>, new: Option<&str>) -> bool {
    old.is_some() && old != new
}

/// The host sent its display list (any thread, also before the window exists).
pub fn set_monitors(current: usize, list: &[MonitorDesc]) {
    let win = crate::window::current_instance();
    let changed = {
        let mut previous = win.displays.roster.monitors.lock().unwrap();
        let old = previous.1.get(previous.0);
        let new = list.get(current);
        // The same display ID can move on the host desktop or change size/rotation.
        if previous.0 != current || old != new {
            super::invalidate_absolute_position();
        }
        let changed = game_mouse_display_changed(old.map(|m| m.id.as_str()), new.map(|m| m.id.as_str()));
        *previous = (current, list.to_vec());
        changed
    };
    if changed {
        game_mouse::request_stop();
    }
    let mut pending = win.displays.monitor_dpi.requested.lock().unwrap();
    for m in list {
        if pending.get(&m.id) == Some(&m.dpi_percent) {
            pending.remove(&m.id);
            remember_confirmed_dpi(&m.id, m.dpi_percent);
        }
    }
    drop(pending);
    if !list.is_empty() {
        set_no_display(false);
        if detached() {
            if let Some(m) = list.get(current) {
                set_detached(&m.id);
            }
        } else if let Some(m) = list.get(current) {
            let quality = crate::quality::current();
            let host_mac = quality.host_mac();
            quality.update_display_pref(|p| {
                remember_reported_monitor(p, &m.id, m.is_virtual, m.is_privacy_auto, host_mac)
            });
        }
    }
    let h = win.window.load(Ordering::Relaxed);
    if h != 0 {
        show_title(HWND(h as *mut _));
    }
    invalidate_cursor(&win);
}

pub fn reset_session_monitor_dpi() {
    let win = crate::window::current_instance();
    win.displays.monitor_dpi.requested.lock().unwrap().clear();
    win.displays.monitor_dpi.session.lock().unwrap().clear();
}

pub(crate) fn active_monitor_dpi(monitor_id: &str, pref: &crate::quality::VdisplayPref) -> u16 {
    let win = crate::window::current_instance();
    if let Some(&dpi) = win.displays.monitor_dpi.session.lock().unwrap().get(monitor_id) {
        return dpi;
    }
    if pref.remember_monitor_dpi {
        pref.monitor_dpi.get(monitor_id).copied().unwrap_or(0)
    } else {
        0
    }
}

fn apply_set_monitor_dpi(
    sess: &mut HashMap<String, u16>,
    pref: &mut crate::quality::VdisplayPref,
    monitor_id: &str,
    dpi_percent: u16,
) {
    if dpi_percent == 0 {
        sess.remove(monitor_id);
        pref.monitor_dpi.remove(monitor_id);
    } else {
        sess.insert(monitor_id.to_string(), dpi_percent);
        if pref.remember_monitor_dpi {
            pref.monitor_dpi.insert(monitor_id.to_string(), dpi_percent);
        }
    }
}

fn apply_toggle_remember_monitor_dpi(
    sess: &mut HashMap<String, u16>,
    pref: &mut crate::quality::VdisplayPref,
    next_on: bool,
) {
    pref.remember_monitor_dpi = next_on;
    if next_on {
        for (id, &dpi) in sess.iter() {
            if dpi != 0 {
                pref.monitor_dpi.insert(id.clone(), dpi);
            }
        }
    } else {
        for (id, &dpi) in &pref.monitor_dpi {
            if dpi != 0 {
                sess.entry(id.clone()).or_insert(dpi);
            }
        }
        pref.monitor_dpi.clear();
    }
}

pub fn toggle_remember_monitor_dpi() -> bool {
    let win = crate::window::current_instance();
    let Some(dev) = crate::quality::current_device_id() else {
        return false;
    };
    let mut next_on = false;
    let mut sess = win.displays.monitor_dpi.session.lock().unwrap();
    crate::quality::save_vdisp_pref(&dev, |p| {
        next_on = !p.remember_monitor_dpi;
        apply_toggle_remember_monitor_dpi(&mut sess, p, next_on);
    });
    drop(sess);
    crate::toolbar::refresh();
    next_on
}

pub fn set_monitor_dpi(monitor_id: String, dpi_percent: u16) {
    let win = crate::window::current_instance();
    if !input() {
        return;
    }
    let (current, mirrored) = {
        let (idx, list) = &*win.displays.roster.monitors.lock().unwrap();
        let Some(m) = list.get(*idx).filter(|m| m.id == monitor_id) else {
            return;
        };
        if dpi_percent != 0 && !supports_dpi(m, dpi_percent) {
            return;
        }
        (m.dpi_percent, m.dpi_min_percent == 0)
    };
    let mut pending = win.displays.monitor_dpi.requested.lock().unwrap();
    pending.remove(&monitor_id);
    if dpi_percent == 0 || dpi_percent == current {
        remember_confirmed_dpi(&monitor_id, dpi_percent);
    } else {
        pending.insert(monitor_id.clone(), dpi_percent);
    }
    if !mirrored && !try_send_ctrl(Msg::SetMonitorDpi { monitor_id: monitor_id.clone(), dpi_percent }) {
        pending.remove(&monitor_id);
    }
}

fn remember_confirmed_dpi(id: &str, dpi: u16) {
    let win = crate::window::current_instance();
    let Some(dev) = crate::quality::current_device_id() else {
        return;
    };
    let mut sess = win.displays.monitor_dpi.session.lock().unwrap();
    crate::quality::save_vdisp_pref(&dev, |p| apply_set_monitor_dpi(&mut sess, p, id, dpi));
}

pub(crate) fn supports_dpi(m: &MonitorDesc, dpi: u16) -> bool {
    m.dpi_min_percent != 0
        && (m.dpi_min_percent..=m.dpi_max_percent).contains(&dpi)
        && crate::proto::DPI_SCALE_STEPS.contains(&dpi)
}

pub(super) fn current_monitor_wh() -> Option<(u32, u32)> {
    let win = crate::window::current_instance();
    let m = win.displays.roster.monitors.lock().unwrap();
    m.1.get(m.0).map(|d| (d.width, d.height))
}

/// Asks the host for another display (hotkeys and `--script`). Works in
/// watch-only mode too: it is not input for the host's desktop.
pub fn pick_monitor(key: keys::MonitorKey) {
    let win = crate::window::current_instance();
    let (current, count) = {
        let g = win.displays.roster.monitors.lock().unwrap();
        (g.0, g.1.len())
    };
    let index = match key {
        keys::MonitorKey::Pick(i) => i as usize,
        keys::MonitorKey::Prev => crate::monitors::cycle(current, count, -1),
        keys::MonitorKey::Next => crate::monitors::cycle(current, count, 1),
    };
    log!("asking for display {} of {count} ({key:?})", index + 1);
    select_monitor_index(index);
}

/// The stream changed size (another display, or the host's resolution
/// changed): map the pointer for the new size.
pub fn set_stream(size: (u32, u32)) {
    let win = crate::window::current_instance();
    let Some(s) = win.state.get() else {
        return;
    };
    let Some(size) = super::valid_stream_size(size) else { return };
    *s.stream.lock().unwrap() = Some(size);
    s.invalidate_absolute_position();
    invalidate_cursor(&win);
}

fn display_label(list: &[MonitorDesc], index: usize) -> Option<String> {
    let cur = list.get(index)?;
    if cur.is_virtual {
        let n = list[..=index].iter().filter(|d| d.is_virtual).count();
        Some(if crate::i18n::is_en() { format!("Virtual {n}") } else { format!("虚拟屏 {n}") })
    } else {
        let n = list[..=index].iter().filter(|d| !d.is_virtual).count();
        Some(if cur.primary {
            if crate::i18n::is_en() { format!("Primary {n}") } else { format!("主屏 {n}") }
        } else if crate::i18n::is_en() {
            format!("Display {n}")
        } else {
            format!("屏幕 {n}")
        })
    }
}

pub(super) fn active_display_label() -> Option<String> {
    let win = crate::window::current_instance();
    let m = win.displays.roster.monitors.lock().unwrap();
    display_label(&m.1, m.0)
}

#[cfg(test)]
mod tests {
    use super::{
        MonitorDesc, apply_set_monitor_dpi, apply_toggle_remember_monitor_dpi,
        apply_vdisplay_memory_event, display_label, game_mouse_display_changed,
        monitor_switch_blocked, remember_reported_monitor, should_save_selected_display,
    };

    #[test]
    fn remember_monitor_dpi_session_and_persistence_rules() {
        let mut sess = std::collections::HashMap::new();
        let mut pref = crate::quality::VdisplayPref::default();
        assert!(!pref.remember_monitor_dpi);

        // OFF: updates session only, does not persist.
        apply_set_monitor_dpi(&mut sess, &mut pref, "m1", 150);
        assert_eq!(sess.get("m1"), Some(&150));
        assert!(pref.monitor_dpi.is_empty());

        // Turn ON: immediately saves non-zero session DPIs.
        apply_toggle_remember_monitor_dpi(&mut sess, &mut pref, true);
        assert!(pref.remember_monitor_dpi);
        assert_eq!(pref.monitor_dpi.get("m1"), Some(&150));

        // Future DPI selection while ON persists too.
        apply_set_monitor_dpi(&mut sess, &mut pref, "m2", 125);
        assert_eq!(pref.monitor_dpi.get("m2"), Some(&125));

        // Turn OFF: clears persisted DPIs while keeping active session DPIs.
        apply_toggle_remember_monitor_dpi(&mut sess, &mut pref, false);
        assert!(!pref.remember_monitor_dpi);
        assert!(pref.monitor_dpi.is_empty());
        assert_eq!(sess.get("m1"), Some(&150));
        assert_eq!(sess.get("m2"), Some(&125));

        // Restore (0) clears both session and persisted DPI.
        apply_toggle_remember_monitor_dpi(&mut sess, &mut pref, true);
        apply_set_monitor_dpi(&mut sess, &mut pref, "m1", 0);
        assert_eq!(sess.get("m1"), None);
        assert_eq!(pref.monitor_dpi.get("m1"), None);
    }

    #[test]
    fn passive_physical_fallback_preserves_remembered_privacy_display() {
        let mut p = crate::quality::VdisplayPref { auto_privacy: true, ..Default::default() };
        remember_reported_monitor(&mut p, "first-physical", false, false, false);
        assert_eq!(p.last_display_id, "first-physical");
        remember_reported_monitor(&mut p, "remembered-virtual", true, false, false);
        remember_reported_monitor(&mut p, "temporary-physical", false, false, false);
        assert_eq!(p.last_display_id, "remembered-virtual");
        remember_reported_monitor(&mut p, "privacy-slot-0", true, true, false);
        assert_eq!(p.last_display_id, "remembered-virtual");
        p.auto_privacy = false;
        remember_reported_monitor(&mut p, "privacy-slot-0", true, true, false);
        assert_eq!(p.last_display_id, "remembered-virtual");
        remember_reported_monitor(&mut p, "normal-physical", false, false, false);
        assert_eq!(p.last_display_id, "normal-physical");
    }

    #[test]
    fn mac_host_physical_display_updates_remembered_choice_under_auto_privacy() {
        let mut mac_pref = crate::quality::VdisplayPref {
            auto_privacy: true,
            last_display_id: "mac-primary".into(),
            ..Default::default()
        };
        remember_reported_monitor(&mut mac_pref, "mac-secondary", false, false, true);
        assert_eq!(mac_pref.last_display_id, "mac-secondary");

        let mut win_pref = crate::quality::VdisplayPref {
            auto_privacy: true,
            last_display_id: "win-virtual".into(),
            ..Default::default()
        };
        remember_reported_monitor(&mut win_pref, "win-transient-physical", false, false, false);
        assert_eq!(win_pref.last_display_id, "win-virtual");
    }

    #[test]
    fn vdisplay_memory_tracks_ownership_and_preserves_unrestored_slots() {
        use crate::proto::{VdisplayMemoryEntry, VdisplayMemoryEvent, VdisplaySpec};
        let s1 = VdisplaySpec { width: 2560, height: 1440, hz: 120, dpi_percent: 125 };
        let s2 = VdisplaySpec { width: 1920, height: 1080, hz: 60, dpi_percent: 100 };
        let s3 = VdisplaySpec { width: 1280, height: 720, hz: 60, dpi_percent: 100 };

        // Partial restore (slots 0 and 2 alive, slot 1 missing) must not shrink remembered list.
        let mut owned = Vec::new();
        let mut remembered = vec![s1, s2, s3];
        let changed = apply_vdisplay_memory_event(
            &mut owned,
            &mut remembered,
            true,
            VdisplayMemoryEvent::Snapshot(vec![
                VdisplayMemoryEntry { id: "id-1".into(), spec: s1, saved_index: Some(0) },
                VdisplayMemoryEntry { id: "id-3".into(), spec: s3, saved_index: Some(2) },
            ]),
        );
        assert!(!changed);
        assert_eq!(remembered, vec![s1, s2, s3]);

        // Three desired, two restored; an extra live output is not a third restored slot.
        owned.push(VdisplayMemoryEntry { id: "extra".into(), spec: s2, saved_index: None });
        assert_eq!(
            (remembered.len(), owned.iter().filter(|e| e.saved_index.is_some()).count(), owned.len()),
            (3, 2, 3)
        );
        assert!(!apply_vdisplay_memory_event(
            &mut owned,
            &mut remembered,
            true,
            VdisplayMemoryEvent::Closed { id: "extra".into() },
        ));
        assert_eq!(remembered, vec![s1, s2, s3]);

        // Manual close of slot 0 removes only slot 0 and shifts slot 2 -> 1, keeping unrestored s2.
        let changed = apply_vdisplay_memory_event(
            &mut owned,
            &mut remembered,
            true,
            VdisplayMemoryEvent::Closed { id: "id-1".into() },
        );
        assert!(changed);
        assert_eq!(remembered, vec![s2, s3]);
        assert_eq!(owned.len(), 1);
        assert_eq!(owned[0].saved_index, Some(1));

        // Created appends when remember is ON.
        let changed = apply_vdisplay_memory_event(
            &mut owned,
            &mut remembered,
            true,
            VdisplayMemoryEvent::Created { id: "id-4".into(), spec: s1 },
        );
        assert!(changed);
        assert_eq!(remembered, vec![s2, s3, s1]);
        assert_eq!(owned[1].saved_index, Some(2));

        // Manually recreating missing slot 0 binds the new ID without counting another display.
        assert!(!apply_vdisplay_memory_event(
            &mut owned,
            &mut remembered,
            true,
            VdisplayMemoryEvent::Created { id: "recreated".into(), spec: VdisplaySpec { dpi_percent: 125, ..s2 } },
        ));
        assert_eq!(owned.last().unwrap().saved_index, Some(0));
        assert_eq!(remembered, vec![s2, s3, s1]);
        assert!(apply_vdisplay_memory_event(
            &mut owned,
            &mut remembered,
            true,
            VdisplayMemoryEvent::Closed { id: "recreated".into() },
        ));
        assert_eq!(remembered, vec![s3, s1]);

        // Turning remember ON mid-session snapshots currently owned displays.
        let mut remembered2 = Vec::new();
        super::apply_toggle_remember_vdisplays(&mut owned, &mut remembered2, true);
        assert_eq!(remembered2, vec![s3, s1]);
        assert_eq!(owned[0].saved_index, Some(0));
        assert_eq!(owned[1].saved_index, Some(1));
    }

    #[test]
    fn game_mouse_initial_monitor_does_not_cancel_early_hint() {
        assert!(!game_mouse_display_changed(None, Some("A")));
        assert!(!game_mouse_display_changed(Some("A"), Some("A")));
        assert!(game_mouse_display_changed(Some("A"), Some("B")));
        assert!(game_mouse_display_changed(Some("A"), None));
    }

    #[test]
    fn non_physical_privacy_allows_monitor_switch() {
        assert!(!monitor_switch_blocked(false, 0, 1, false, false));
        assert!(!monitor_switch_blocked(false, 0, 1, true, false));
        assert!(should_save_selected_display(false));
    }

    #[test]
    fn physical_privacy_screen_blocks_physical_monitor_switch() {
        assert!(monitor_switch_blocked(true, 0, 1, false, false));
        assert!(monitor_switch_blocked(true, 0, 1, true, false));
        assert!(monitor_switch_blocked(true, 0, 1, false, true));
        assert!(!monitor_switch_blocked(true, 0, 1, true, true));
        assert!(!monitor_switch_blocked(true, 0, 0, false, false));
        assert!(!should_save_selected_display(true));
    }

    #[test]
    fn display_label_uses_primary_flag_when_secondary_is_first() {
        let list = vec![
            MonitorDesc {
                name: "DISPLAY1".into(),
                id: "mac-2".into(),
                x: -1920,
                y: 0,
                width: 1920,
                height: 1080,
                primary: false,
                rotation: 0,
                hz: 60,
                is_virtual: false,
                kind: 0,
                slot: 0,
                dpi_percent: 0,
                dpi_min_percent: 0,
                dpi_max_percent: 0,
                protected: false,
                is_privacy_auto: false,
            },
            MonitorDesc {
                name: "DISPLAY2".into(),
                id: "mac-1".into(),
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
                primary: true,
                rotation: 0,
                hz: 60,
                is_virtual: false,
                kind: 0,
                slot: 0,
                dpi_percent: 0,
                dpi_min_percent: 0,
                dpi_max_percent: 0,
                protected: false,
                is_privacy_auto: false,
            },
        ];
        assert_eq!(display_label(&list, 0).as_deref(), Some(crate::i18n::tr("屏幕 1", "Display 1")));
        assert_eq!(display_label(&list, 1).as_deref(), Some(crate::i18n::tr("主屏 2", "Primary 2")));
    }

    fn test_monitor(id: &str, primary: bool, is_virtual: bool) -> MonitorDesc {
        MonitorDesc {
            name: id.into(),
            id: id.into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            primary,
            rotation: 0,
            hz: 60,
            is_virtual,
            kind: 0,
            slot: 0,
            dpi_percent: 0,
            dpi_min_percent: 0,
            dpi_max_percent: 0,
            protected: false,
            is_privacy_auto: false,
        }
    }

    #[test]
    fn display_label_edge_cases() {
        // No monitor marked primary: physical monitors use Display N / 屏幕 N.
        let no_primary = vec![
            test_monitor("phys-1", false, false),
            test_monitor("phys-2", false, false),
        ];
        assert_eq!(display_label(&no_primary, 0).as_deref(), Some(crate::i18n::tr("屏幕 1", "Display 1")));
        assert_eq!(display_label(&no_primary, 1).as_deref(), Some(crate::i18n::tr("屏幕 2", "Display 2")));
        assert_eq!(display_label(&no_primary, 2), None);

        // Mixed virtual + physical: virtual and physical indices count independently.
        let mixed = vec![
            test_monitor("virt-1", false, true),
            test_monitor("phys-1", false, false),
            test_monitor("virt-2", false, true),
            test_monitor("phys-2", true, false),
        ];
        assert_eq!(display_label(&mixed, 0).as_deref(), Some(crate::i18n::tr("虚拟屏 1", "Virtual 1")));
        assert_eq!(display_label(&mixed, 1).as_deref(), Some(crate::i18n::tr("屏幕 1", "Display 1")));
        assert_eq!(display_label(&mixed, 2).as_deref(), Some(crate::i18n::tr("虚拟屏 2", "Virtual 2")));
        assert_eq!(display_label(&mixed, 3).as_deref(), Some(crate::i18n::tr("主屏 2", "Primary 2")));
        assert_eq!(display_label(&mixed, 4), None);

        // Empty roster out-of-bounds returns None.
        assert_eq!(display_label(&[], 0), None);
    }
}

pub(crate) struct DisplaysState {
    roster: DisplayState,
    privacy: PrivacyState,
    monitor_dpi: MonitorDpiState,
}

impl DisplaysState {
    pub(crate) fn new() -> Self {
        Self {
            roster: DisplayState::new(),
            privacy: PrivacyState::new(),
            monitor_dpi: MonitorDpiState { session: Mutex::default(), requested: Mutex::default() },
        }
    }
}
