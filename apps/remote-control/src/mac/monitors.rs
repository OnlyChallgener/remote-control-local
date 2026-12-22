//! macOS: the displays the host can stream, and which one the viewer picked.
//! Same model as `monitors.rs` on Windows: the capture loop opens the wanted
//! display (`open`), the control stream changes the wish (`select`), and the
//! list is checked once a second for displays coming and going.
//!
//! A display's `id` is stable across reconnects (vendor, model and serial
//! number, as the system remembers arrangements by them); `name` is the
//! CoreGraphics display id of this boot. Sizes are in pixels; positions are
//! the display's place on the desktop in points times its own scale.

#![allow(dead_code)]

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

use crate::{
    log,
    macsys::{self, CGDirectDisplayID, Rect},
    proto::{MonitorDesc, Msg},
    vdisplay::VirtualDisplayManager,
};

const CHECK_EVERY: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct Selection(Mutex<State>);

/// The Mac covers physical displays rather than creating a private one.
/// A detached session is never admitted (see `privacy.rs`).
impl Selection {
    pub fn detached(id: String) -> Self {
        Self(Mutex::new(State { wanted_id: Some(id), ..Default::default() }))
    }

    /// No native touch on the Mac.
    pub fn touch_output_ready(&self, _rect: Rect, _windowed: bool) -> bool {
        false
    }

    pub fn is_detached(&self) -> bool {
        false
    }

    pub fn requires_exact_output(&self) -> bool {
        false
    }

    /// Only a Windows host pins a private display; here it is a plain choice.
    pub fn protect(&self, id: String, trigger_switch: bool) {
        set_wanted_id(self, Some(id), trigger_switch);
    }

    /// A manual cover may keep an accepted source or an explicit pin, never a preference.
    pub(crate) fn pin_for_privacy(&self, generation: u64) -> bool {
        let mut s = self.0.lock().unwrap();
        if s.ready == Some((generation, s.revision)) {
            let Some(m) = s.list.get(s.current) else { return false; };
            let (id, name) = (m.id.clone(), m.name.clone());
            s.wanted_id = Some(id);
            s.wanted_name = Some(name);
        } else if s.wanted_id.as_deref().is_none_or(str::is_empty) {
            return false;
        }
        s.preferred_id = None;
        true
    }

    pub fn protect_sibling(&self, _id: &str, _primary: &str, _owner: &str, _physical_at_start: bool) {}

    pub(crate) fn update_private_witness(&self, _owner: &str, _old: &str, _new_id: &str) {}

    pub fn needs_output_bound_capture(&self) -> bool {
        false
    }

    pub(crate) fn switch_private_primary(
        &self,
        _index: u8,
        _authorize: impl FnOnce(&str, &MonitorDesc, &std::sync::Arc<std::sync::atomic::AtomicBool>) -> Result<bool>,
    ) -> Result<bool> {
        Err(DisplayUnavailable.into())
    }

    /// The privacy screen goes; the display the viewer looks at stays.
    pub fn restore_privacy(&self, restore: impl FnOnce() -> Result<()>) -> Result<()> {
        restore()
    }

    pub fn active_id(&self) -> Option<String> {
        let s = self.0.lock().unwrap();
        s.list.get(s.current).map(|m| m.id.clone())
    }
}

/// The selected output disappeared or no longer identifies the same source.
#[derive(Debug)]
pub struct DisplayUnavailable;

impl std::fmt::Display for DisplayUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("pinned display unavailable")
    }
}

impl std::error::Error for DisplayUnavailable {}

/// The display a private session streams. The Mac privacy screen answers an
/// empty id ("any"): the display looked at, or the main one.
pub(crate) fn private_index(list: &[MonitorDesc], id: &str) -> Result<usize, DisplayUnavailable> {
    if id.is_empty() {
        return choose(list, None, None).ok_or(DisplayUnavailable);
    }
    choose(list, Some(id), None).ok_or(DisplayUnavailable)
}

/// On Windows a private roster is virtual displays only; the Mac covers its
/// real ones, so every roster may be shown.
pub(crate) fn roster_allowed(_private: bool, _list: &[MonitorDesc]) -> bool {
    true
}

pub(crate) fn publish_after_privacy(msg: &Msg, private: &mut bool) -> bool {
    if let Msg::PrivacyScreenState { on, .. } = msg {
        *private = *on;
    }
    true
}

pub(crate) fn confirm_private_source(_vd: Option<&VirtualDisplayManager>, _id: &str, _name: &str) -> Result<(), DisplayUnavailable> {
    Ok(())
}

/// Read-only probes do not overwrite a confirmed capture or its input map.
/// Keep the old Vec API fail-closed. Preflight callers that need to distinguish
/// a pending display from no display should use observe_preflight directly.
pub(crate) fn observe_now(_sel: &Selection) -> Vec<MonitorDesc> {
    match observe_preflight() {
        Ok(list) => list,
        Err(e) if e.is::<DisplayPending>() => {
            log!("macOS display is asleep or still changing");
            Vec::new()
        }
        Err(e) => {
            log!("cannot confirm macOS display topology: {e:#}");
            Vec::new()
        }
    }
}

/// Ok([]) means no attached display; DisplayPending and query failures remain
/// distinct. No second sample or cached flag is needed for this decision.
pub(crate) fn observe_preflight() -> Result<Vec<MonitorDesc>> {
    enumerate()
}

/// Standalone live probe. Unlike the wake heuristic, an empty desktop is not pending.
pub fn display_is_pending() -> bool {
    observe_preflight().is_err_and(|error| error.is::<DisplayPending>())
}

#[derive(Default)]
struct State {
    // Ordinary initial connection only. No pin until a frame is accepted.
    preferred_id: Option<String>,
    wanted_id: Option<String>,
    // Pair even a unique stable id with the exact CG source within this session.
    wanted_name: Option<String>,
    list: Vec<MonitorDesc>,
    current: usize,
    switch: bool,
    revision: u64,
    ready: Option<(u64, u64)>, // output generation and source revision
}

#[derive(Debug)]
pub(crate) struct NoDisplay;
impl std::fmt::Display for NoDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no display attached to the desktop")
    }
}
impl std::error::Error for NoDisplay {}

#[derive(Debug)]
pub(crate) struct DisplayPending;
impl std::fmt::Display for DisplayPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("display topology not yet stable")
    }
}
impl std::error::Error for DisplayPending {}

// A failed CG query is not evidence of a sleeping (or absent) display.
// Keep the underlying error in the anyhow chain for diagnostics.
#[derive(Debug)]
pub(crate) struct DisplayQueryFailed;
impl std::fmt::Display for DisplayQueryFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cannot query display topology")
    }
}

/// Clamps odd refresh rates (59.94) to the usual ones.
pub(crate) fn normalize_refresh_hz(raw: u32) -> u16 {
    match raw {
        0 | 1 => 60,
        59 => 60,
        119 => 120,
        143 => 144,
        r => r.min(1000) as u16,
    }
}

fn stable_id(d: CGDirectDisplayID) -> String {
    unsafe {
        let (v, m, s) = (macsys::CGDisplayVendorNumber(d), macsys::CGDisplayModelNumber(d), macsys::CGDisplaySerialNumber(d));
        if macsys::CGDisplayIsBuiltin(d) != 0 {
            format!("mac-builtin-{v:x}-{m:x}")
        } else {
            format!("mac-{v:x}-{m:x}-{s:x}")
        }
    }
}

fn describe_from(
    name: String,
    id: String,
    bounds: Rect,
    raw_pixels: (u32, u32),
    primary: bool,
    rotation_deg: f64,
    raw_hz: u32,
) -> MonitorDesc {
    let (pw, ph) = macsys::orient_pixels(raw_pixels.0, raw_pixels.1, bounds.width(), bounds.height(), rotation_deg);
    let scale = if bounds.width() > 0 { pw as f64 / bounds.width() as f64 } else { 1.0 };
    MonitorDesc {
        name,
        id,
        x: (bounds.left as f64 * scale).round() as i32,
        y: (bounds.top as f64 * scale).round() as i32,
        width: pw,
        height: ph,
        primary,
        rotation: macsys::normalize_rotation(rotation_deg),
        hz: normalize_refresh_hz(raw_hz),
        is_virtual: false,
        kind: crate::proto::VDISP_KIND_NONE,
        slot: 0,
        // No remote scaling control on the Mac.
        dpi_percent: 0,
        dpi_min_percent: 0,
        dpi_max_percent: 0,
        protected: false,
        is_privacy_auto: false,
    }
}

fn describe(d: CGDirectDisplayID) -> MonitorDesc {
    describe_from(
        d.to_string(),
        stable_id(d),
        macsys::display_bounds(d),
        macsys::display_pixels(d),
        unsafe { macsys::CGDisplayIsMain(d) } != 0,
        unsafe { macsys::CGDisplayRotation(d) },
        macsys::display_hz(d),
    )
}

fn active(d: CGDirectDisplayID) -> bool {
    unsafe { macsys::CGDisplayIsActive(d) != 0 && macsys::CGDisplayIsAsleep(d) == 0 }
}

/// Only a successful query can authorize a display wake.
pub(crate) fn has_active_display() -> Result<bool> {
    let ids = macsys::try_online_displays().context(DisplayQueryFailed)?;
    if ids.is_empty() {
        // A display can disappear between opening the stream and its first
        // frame. Do not spend a wake on a confirmed headless desktop.
        let active_ids = macsys::try_active_displays().context(DisplayQueryFailed)?;
        if active_ids.is_empty() { return Err(NoDisplay.into()); }
        return Err(anyhow::anyhow!("online and active display lists disagree").context(DisplayQueryFailed));
    }
    Ok(ids.into_iter().any(active))
}

fn asleep(d: CGDirectDisplayID) -> bool {
    unsafe { macsys::CGDisplayIsAsleep(d) != 0 }
}

fn none_awake(ids: Result<Vec<CGDirectDisplayID>>, sleeping: impl FnMut(CGDirectDisplayID) -> bool) -> bool {
    ids.is_ok_and(|ids| ids.into_iter().all(sleeping))
}

/// For preflight, no active displays alone does not mean they are asleep.
/// Only a confirmed, nonempty set of sleeping displays warrants that hint.
pub fn all_displays_asleep() -> bool {
    sleeping_snapshot(macsys::try_active_displays(), online_displays, asleep)
}

fn sleeping_snapshot(active: Result<Vec<CGDirectDisplayID>>, online: impl FnOnce() -> Result<Vec<CGDirectDisplayID>>,
    sleeping: impl FnMut(CGDirectDisplayID) -> bool) -> bool {
    let ids = match active {
        Ok(ids) if ids.is_empty() => online(),
        active => active,
    };
    ids.as_ref().is_ok_and(|ids| !ids.is_empty()) && none_awake(ids, sleeping)
}

// A sleeping output may be online but absent from the active list. Never
// select a capture source from this second list.
fn online_displays() -> Result<Vec<CGDirectDisplayID>> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGGetOnlineDisplayList(max: u32, displays: *mut CGDirectDisplayID, count: *mut u32) -> i32;
    }
    let mut ids = [0; 64];
    let mut count = 0;
    let status = unsafe { CGGetOnlineDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    anyhow::ensure!(status == 0, "CGGetOnlineDisplayList failed ({status})");
    anyhow::ensure!((count as usize) < ids.len(), "incomplete online display list");
    let ids = &ids[..count as usize];
    anyhow::ensure!(ids.iter().enumerate().all(|(i, &id)| id != 0 && !ids[..i].contains(&id)),
        "invalid online display list");
    Ok(ids.to_vec())
}

fn enumerate() -> Result<Vec<MonitorDesc>> {
    enumerate_snapshot(macsys::try_active_displays(), || online_displays().map(|ids| !ids.is_empty()), asleep, describe)
}

fn enumerate_snapshot(ids: Result<Vec<CGDirectDisplayID>>, online: impl FnOnce() -> Result<bool>,
    mut sleeping: impl FnMut(CGDirectDisplayID) -> bool, describe: impl FnMut(CGDirectDisplayID) -> MonitorDesc,
) -> Result<Vec<MonitorDesc>> {
    let ids = ids.context(DisplayQueryFailed)?;
    if ids.is_empty() {
        return if online().context(DisplayQueryFailed)? { Err(DisplayPending.into()) } else { Ok(Vec::new()) };
    }
    // The automatic wake preference affects requests, never detection.
    let mut list: Vec<_> = ids.into_iter().filter(|&d| !sleeping(d)).map(describe).collect();
    if list.is_empty() || list.iter().any(|m| m.width == 0 || m.height == 0) {
        return Err(DisplayPending.into());
    }
    disambiguate(&mut list);
    list.sort_by(|a, b| (a.x, a.y, &a.name).cmp(&(b.x, b.y, &b.name)));
    Ok(list)
}

fn disambiguate(list: &mut [MonitorDesc]) {
    let ids: Vec<_> = list.iter().map(|m| m.id.clone()).collect();
    for m in list {
        if ids.iter().filter(|id| **id == m.id).count() > 1 {
            m.id = format!("{}-cg-{}", m.id, m.name);
        }
    }
}

fn choose(list: &[MonitorDesc], wanted: Option<&str>, source: Option<&str>) -> Option<usize> {
    let Some(wanted) = wanted else {
        return list.iter().position(|m| m.primary).or_else(|| (!list.is_empty()).then_some(0));
    };
    // A twin arriving/leaving changes only the suffix. Require BOTH the
    // stable identity and its witnessed CG source, never just the base id.
    let (base, tag) = wanted.rsplit_once("-cg-").map_or((wanted, None), |(id, cg)| (id, Some(cg)));
    let mut matches = list.iter().enumerate().filter(|(_, m)| {
        if source.is_some_and(|cg| m.name != cg) || tag.is_some_and(|cg| m.name != cg) {
            return false;
        }
        let id = m.id.rsplit_once("-cg-").map_or(m.id.as_str(), |(id, _)| id);
        m.id == wanted || m.name == wanted || ((source.is_some() || tag.is_some()) && id == base)
    });
    let (i, _) = matches.next()?;
    matches.next().is_none().then_some(i)
}

pub(crate) fn set_preferred_id(sel: &Selection, last_id: String) {
    let mut s = sel.0.lock().unwrap();
    if s.wanted_id.is_none() { s.preferred_id = Some(last_id); }
}

pub fn set_vdisplay_manager(_sel: &Selection, _mgr: Option<VirtualDisplayManager>) {}

pub fn set_wanted_id(sel: &Selection, id: Option<String>, trigger_switch: bool) {
    let mut s = sel.0.lock().unwrap();
    s.preferred_id = None;
    s.wanted_id = id;
    s.wanted_name = None;
    s.switch |= trigger_switch;
    s.ready = None;
    s.revision = s.revision.wrapping_add(1);
}

pub fn probe(sel: &Selection) -> Vec<MonitorDesc> {
    observe_now(sel)
}

pub fn refresh_after_change(sel: &Selection) -> Msg {
    // Only the capture thread can publish a changed roster.
    message(sel)
}

pub(crate) struct Source {
    pub display: CGDirectDisplayID,
    pub rect: Rect,
    list: Vec<MonitorDesc>,
    current: usize,
    revision: u64,
    checked: Instant,
}

impl State {
    // Return the candidate and whether it replaces a missing historical display.
    fn select_source(&mut self, list: &[MonitorDesc]) -> Result<(usize, bool)> {
        if list.is_empty() { return Err(NoDisplay.into()); }
        if let Some(id) = self.preferred_id.as_deref() {
            if !id.is_empty() && let Some(i) = choose(list, Some(id), None) {
                return Ok((i, false));
            }
            return Ok((choose(list, None, None).ok_or(NoDisplay)?, !id.is_empty()));
        }
        let i = choose(list, self.wanted_id.as_deref(), self.wanted_name.as_deref()).ok_or(DisplayUnavailable)?;
        let m = &list[i];
        self.wanted_id = Some(m.id.clone());
        self.wanted_name = Some(m.name.clone());
        Ok((i, false))
    }

    fn mark_ready(&mut self, source: &Source, epoch: u64) {
        let screen = &source.list[source.current];
        self.preferred_id = None;
        self.wanted_id = Some(screen.id.clone());
        self.wanted_name = Some(screen.name.clone());
        self.list.clone_from(&source.list);
        self.current = source.current;
        self.ready = Some((epoch, source.revision));
    }
}

pub(crate) fn open(sel: &Selection, confirm: impl FnOnce(&MonitorDesc) -> Result<()>) -> Result<Source> {
    let list = enumerate()?;
    let mut s = sel.0.lock().unwrap();
    let (current, replacement) = s.select_source(&list)?;
    if replacement {
        // Never hold the selection lock while asking, or apply an answer to a different source.
        let revision = s.revision;
        drop(s);
        confirm(&list[current])?;
        if enumerate()? != list { return Err(DisplayPending.into()); }
        s = sel.0.lock().unwrap();
        if s.revision != revision { return Err(DisplayPending.into()); }
    }
    let display = list[current].name.parse()?;
    let rect = macsys::display_bounds(display);
    if rect.width() <= 0 || rect.height() <= 0 { return Err(DisplayPending.into()); }
    s.switch = false;
    s.revision = s.revision.wrapping_add(1);
    Ok(Source { display, rect, list, current, revision: s.revision, checked: Instant::now() })
}

impl Source {
    pub fn refresh_hz(&self) -> u32 { self.list[self.current].hz.max(30) as u32 }

    pub fn should_reopen(&mut self, first: bool) -> Result<bool> {
        if !first && self.checked.elapsed() < CHECK_EVERY { return Ok(false); }
        self.checked = Instant::now();
        Ok(enumerate()? != self.list || macsys::display_bounds(self.display) != self.rect)
    }

    /// Linearize a selection change against both submission and publication.
    /// No CG calls, encoder work or blocking sends under the selection lock.
    pub fn submit(&self, sh: &crate::pipeline::PipeShared, epoch: u64, rect: Rect,
        submit: impl FnOnce() -> crate::video_tx::SubmitOutcome) -> Option<crate::video_tx::SubmitOutcome> {
        let mut s = sh.monitors.0.lock().unwrap();
        if s.revision != self.revision || !sh.output.permits(epoch) { return None; }
        let outcome = submit();
        if matches!(outcome, crate::video_tx::SubmitOutcome::Accepted(_)) && sh.output.permits(epoch) {
            if s.ready != Some((epoch, self.revision)) {
                s.mark_ready(self, epoch);
                sh.no_display.store(false, std::sync::atomic::Ordering::Release);
            }
            *sh.display.lock().unwrap() = rect;
        }
        Some(outcome)
    }
}

pub fn message(sel: &Selection) -> Msg {
    let s = sel.0.lock().unwrap();
    Msg::Monitors { list: s.list.clone(), current: s.current as u8 }
}

pub fn snapshot(sel: &Selection) -> Vec<MonitorDesc> {
    sel.0.lock().unwrap().list.clone()
}

pub fn invalidate(sel: &Selection) {
    sel.0.lock().unwrap().ready = None;
}

pub fn ready(sel: &Selection, epoch: u64) -> Option<u64> {
    sel.0.lock().unwrap().ready.filter(|(e, _)| *e == epoch).map(|(_, r)| r)
}

/// Take the roster and its accepted revision under the same lock.
pub fn ready_message(sel: &Selection, epoch: u64) -> Option<(u64, Msg)> {
    let s = sel.0.lock().unwrap();
    let (_, rev) = s.ready.filter(|(e, _)| *e == epoch)?;
    Some((rev, Msg::Monitors { list: s.list.clone(), current: s.current as u8 }))
}

pub fn select(sel: &Selection, index: u8, output: &crate::video_tx::OutputFence) -> Result<bool> {
    let mut s = sel.0.lock().unwrap();
    let i = index as usize;
    let target = s.list.get(i).ok_or(DisplayUnavailable)?.clone();
    if i == s.current && s.ready.is_some() && !s.switch {
        return Ok(false);
    }
    if !output.block() { return Err(DisplayUnavailable.into()); }
    let blocked = output.generation();
    s.preferred_id = None;
    s.wanted_id = Some(target.id);
    s.wanted_name = Some(target.name);
    s.ready = None;
    s.switch = true;
    s.revision = s.revision.wrapping_add(1);
    if !output.resume_verified(blocked, true) { return Err(DisplayUnavailable.into()); }
    Ok(true)
}

pub fn switch_pending(sel: &Selection) -> bool {
    sel.0.lock().unwrap().switch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video_tx::SubmitOutcome;

    #[test]
    fn wake_probe_distinguishes_empty_mixed_and_failed_snapshots() {
        assert!(none_awake(Ok(vec![]), |_| unreachable!()));
        assert!(none_awake(Ok(vec![1]), |_| true));
        assert!(none_awake(Ok(vec![1, 2]), |_| true));
        assert!(!none_awake(Ok(vec![1, 2]), |d| d == 1));
        assert!(!none_awake(Err(anyhow::anyhow!("unknown")), |_| unreachable!()));
    }

    fn monitor(id: &str, name: &str) -> MonitorDesc {
        MonitorDesc { id: id.into(), name: name.into(), width: 800, height: 600, ..Default::default() }
    }

    #[test]
    fn preflight_wake_requires_positive_sleep_evidence() {
        assert!(!sleeping_snapshot(Ok(vec![]), || Ok(vec![]), |_| unreachable!()));
        assert!(!sleeping_snapshot(Ok(vec![]), || Err(anyhow::anyhow!("unknown")), |_| unreachable!()));
        assert!(!sleeping_snapshot(Err(anyhow::anyhow!("unknown")), || unreachable!(), |_| unreachable!()));
        assert!(sleeping_snapshot(Ok(vec![]), || Ok(vec![1]), |_| true));
        assert!(!sleeping_snapshot(Ok(vec![]), || Ok(vec![1, 2]), |d| d == 1));
        assert!(sleeping_snapshot(Ok(vec![1]), || unreachable!(), |_| true));
    }

    #[test]
    fn preflight_needs_confirmed_empty_active_and_online_lists() {
        let empty = |online| enumerate_snapshot(Ok(vec![]), || online, |_| unreachable!(), |_| unreachable!());
        assert!(empty(Ok(false)).unwrap().is_empty());
        assert!(empty(Ok(true)).unwrap_err().is::<DisplayPending>());
        let online = empty(Err(anyhow::anyhow!("online query failed"))).unwrap_err();
        assert!(!online.is::<DisplayPending>());
        assert!(online.is::<DisplayQueryFailed>());
        assert_eq!(online.root_cause().to_string(), "online query failed");
        let failed = enumerate_snapshot(Err(anyhow::anyhow!("active query failed")), || unreachable!(),
            |_| unreachable!(), |_| unreachable!());
        let active = failed.unwrap_err();
        assert!(!active.is::<DisplayPending>());
        assert!(active.is::<DisplayQueryFailed>());
        assert_eq!(active.root_cause().to_string(), "active query failed");
    }

    #[test]
    fn a_failed_query_does_not_select_or_pin_a_stale_source() {
        let mut state = State::default();
        let mut open = |ids| {
            let list = enumerate_snapshot(ids, || unreachable!(), |_| false, |d| monitor("screen", &d.to_string()))?;
            state.select_source(&list)
        };
        let failed = open(Err(anyhow::anyhow!("transient CG error"))).unwrap_err();
        assert!(failed.is::<DisplayQueryFailed>());
        assert!(!failed.is::<DisplayPending>());
        assert_eq!(open(Ok(vec![3])).unwrap(), (0, false));
        assert_eq!(state.wanted_name.as_deref(), Some("3"));
    }

    #[test]
    fn preflight_sleep_and_invalid_sizes_are_pending_not_headless() {
        let snapshot = |ids| enumerate_snapshot(Ok(ids), || unreachable!(), |d| d < 3, |d| {
            let mut m = monitor("awake", &d.to_string());
            if d == 4 { m.width = 0; }
            if d == 5 { m.height = 0; }
            m
        });
        for ids in [vec![1], vec![1, 2], vec![4], vec![5], vec![3, 4]] {
            assert!(snapshot(ids).unwrap_err().is::<DisplayPending>());
        }
        assert_eq!(snapshot(vec![1, 3]).unwrap(), [monitor("awake", "3")]);
    }

    #[test]
    fn a_stale_preference_offers_the_primary_but_a_pin_never_falls_back() {
        let mut list = vec![monitor("aux", "1"), monitor("builtin", "2")];
        list[1].primary = true;
        let sel = Selection::default();
        set_preferred_id(&sel, String::new());
        assert_eq!(sel.0.lock().unwrap().select_source(&list).unwrap(), (1, false));
        set_preferred_id(&sel, "gone".into());
        assert_eq!(sel.0.lock().unwrap().select_source(&list[..1]).unwrap(), (0, true));
        sel.protect("gone".into(), false);
        assert!(sel.0.lock().unwrap().select_source(&list).unwrap_err().is::<DisplayUnavailable>());
        assert!(private_index(&list, "gone").is_err());
    }

    #[test]
    fn empty_initial_probe_then_primary_recovers() {
        let sel = Selection::default();
        set_preferred_id(&sel, "gone".into());
        let mut s = sel.0.lock().unwrap();
        assert!(s.select_source(&[]).unwrap_err().is::<NoDisplay>());
        let mut list = vec![monitor("aux", "1"), monitor("builtin", "2")];
        list[1].primary = true;
        assert_eq!(s.select_source(&list).unwrap(), (1, true));
        assert!(s.wanted_id.is_none() && s.wanted_name.is_none());
        list.push(monitor("gone", "3"));
        assert_eq!(s.select_source(&list).unwrap(), (2, false));
    }

    #[test]
    fn preferred_display_unplugged_before_open_pins_only_on_acceptance() {
        let sh = crate::pipeline::PipeShared::default();
        set_preferred_id(&sh.monitors, "dock".into());
        let mut list = vec![monitor("dock", "1"), monitor("builtin", "2")];
        list[1].primary = true;
        let mut s = sh.monitors.0.lock().unwrap();
        assert_eq!(s.select_source(&list).unwrap(), (0, false));
        let dock = list.remove(0);
        assert_eq!(s.select_source(&list).unwrap(), (0, true));
        drop(s);
        let rect = Rect { right: 800, bottom: 600, ..Default::default() };
        let source = Source { display: 2, rect, list, current: 0, revision: 0, checked: Instant::now() };
        sh.no_display.store(true, std::sync::atomic::Ordering::Release);
        source.submit(&sh, 0, rect, || SubmitOutcome::Rejected);
        assert!(sh.no_display.load(std::sync::atomic::Ordering::Acquire));
        assert!(!sh.monitors.pin_for_privacy(0));
        assert_eq!(sh.monitors.0.lock().unwrap().preferred_id.as_deref(), Some("dock"));
        source.submit(&sh, 0, rect, || SubmitOutcome::Accepted(1));
        assert!(!sh.no_display.load(std::sync::atomic::Ordering::Acquire));
        assert!(sh.monitors.pin_for_privacy(0));
        invalidate(&sh.monitors);
        assert!(sh.monitors.pin_for_privacy(2)); // The explicit pin survives a reopen.
        let mut s = sh.monitors.0.lock().unwrap();
        assert!(s.preferred_id.is_none());
        assert_eq!(s.wanted_id.as_deref(), Some("builtin"));
        assert_eq!(s.wanted_name.as_deref(), Some("2"));
        assert!(s.select_source(&[dock]).unwrap_err().is::<DisplayUnavailable>());
        assert!(s.select_source(&[monitor("builtin", "9")]).unwrap_err().is::<DisplayUnavailable>());
    }

    #[test]
    fn same_source_survives_a_twin_arriving_and_leaving() {
        let a = monitor("same", "5");
        let b = monitor("same", "7");
        let mut both = vec![a.clone(), b.clone()];
        disambiguate(&mut both);
        let mut s = State::default();
        assert_eq!(s.select_source(std::slice::from_ref(&b)).unwrap(), (0, false));
        assert_eq!(s.select_source(&both).unwrap(), (1, false));
        assert_eq!(s.wanted_id.as_deref(), Some("same-cg-7"));
        assert!(s.select_source(&[a]).unwrap_err().is::<DisplayUnavailable>());
        assert_eq!(s.select_source(&[b]).unwrap(), (0, false));
        assert_eq!(s.wanted_id.as_deref(), Some("same"));
    }

    #[test]
    fn duplicate_serial_numbers_and_replacements_do_not_redirect_capture() {
        let mut list = vec![monitor("same", "5"), monitor("same", "7")];
        assert_eq!(choose(&list, Some("same"), None), None);
        disambiguate(&mut list);
        assert_ne!(list[0].id, list[1].id);
        let mut s = State { wanted_id: Some(list[1].id.clone()), ..Default::default() };
        assert_eq!(s.select_source(&list).unwrap(), (1, false));
        list.reverse();
        assert_eq!(s.select_source(&list).unwrap(), (0, false));
        assert!(s.select_source(&list[1..]).unwrap_err().is::<DisplayUnavailable>());
        list[0].name = "19".into();
        assert!(s.select_source(&list).unwrap_err().is::<DisplayUnavailable>());
        assert!(s.select_source(&[]).unwrap_err().is::<NoDisplay>());
    }

    #[test]
    fn only_a_current_accepted_frame_changes_the_input_rectangle() {
        let sh = crate::pipeline::PipeShared::default();
        let list = vec![monitor("a", "5"), monitor("b", "7")];
        let a = Rect { right: 800, bottom: 600, ..Default::default() };
        let b = Rect { left: 800, right: 1600, bottom: 600, top: 0 };
        let mut source = Source { display: 5, rect: a, list, current: 0, revision: 0, checked: Instant::now() };
        source.submit(&sh, 0, a, || SubmitOutcome::Accepted(1));
        assert!(select(&sh.monitors, 1, &sh.output).unwrap());
        assert_eq!(ready(&sh.monitors, 2), None);
        assert!(source.submit(&sh, 0, a, || panic!("old generation")).is_none());
        assert!(source.submit(&sh, 2, a, || panic!("old source")).is_none());
        source.current = 1;
        source.revision = 1;
        source.rect = b;
        source.display = 7;
        source.submit(&sh, 2, b, || SubmitOutcome::Rejected);
        assert_eq!(*sh.display.lock().unwrap(), a);
        assert_eq!(sh.monitors.active_id().as_deref(), Some("a"));
        assert!(ready_message(&sh.monitors, 2).is_none());
        source.submit(&sh, 2, b, || SubmitOutcome::Accepted(2));
        assert_eq!(*sh.display.lock().unwrap(), b);
        assert_eq!(sh.monitors.active_id().as_deref(), Some("b"));
        assert_eq!(ready(&sh.monitors, 2), Some(1));
        assert!(matches!(ready_message(&sh.monitors, 2), Some((1, Msg::Monitors { current: 1, .. }))));
    }

    #[test]
    fn describe_from_handles_landscape_retina_and_rotated_displays() {
        let landscape = describe_from(
            "1".into(),
            "mac-ext-1".into(),
            Rect { left: 1512, top: 0, right: 3432, bottom: 1080 },
            (1920, 1080),
            false,
            0.0,
            60,
        );
        assert_eq!((landscape.x, landscape.y, landscape.width, landscape.height), (1512, 0, 1920, 1080));
        assert_eq!(landscape.rotation, 0);
        assert_eq!(landscape.hz, 60);
        assert!(!landscape.primary);

        let retina = describe_from(
            "2".into(),
            "mac-builtin-1".into(),
            Rect { left: 0, top: 0, right: 1512, bottom: 982 },
            (3024, 1964),
            true,
            0.0,
            120,
        );
        assert_eq!((retina.x, retina.y, retina.width, retina.height), (0, 0, 3024, 1964));
        assert_eq!(retina.rotation, 0);
        assert_eq!(retina.hz, 120);
        assert!(retina.primary);

        let rot90 = describe_from(
            "3".into(),
            "mac-rot-90".into(),
            Rect { left: -1080, top: 0, right: 0, bottom: 1920 },
            (3840, 2160),
            false,
            90.0,
            59,
        );
        assert_eq!((rot90.x, rot90.y, rot90.width, rot90.height), (-2160, 0, 2160, 3840));
        assert_eq!(rot90.rotation, 90);
        assert_eq!(rot90.hz, 60);

        let rot270 = describe_from(
            "4".into(),
            "mac-rot-270".into(),
            Rect { left: 1512, top: -200, right: 2592, bottom: 1720 },
            (3840, 2160),
            false,
            270.0,
            143,
        );
        assert_eq!((rot270.x, rot270.y, rot270.width, rot270.height), (3024, -400, 2160, 3840));
        assert_eq!(rot270.rotation, 270);
        assert_eq!(rot270.hz, 144);
    }

    #[test]
    fn secondary_display_to_the_left_of_primary_can_be_selected() {
        let primary_rect = Rect { left: 0, top: 0, right: 1512, bottom: 982 };
        let left_rect = Rect { left: -1920, top: 0, right: 0, bottom: 1080 };
        let list = enumerate_snapshot(
            Ok(vec![10, 20]),
            || unreachable!(),
            |_| false,
            |d| match d {
                10 => describe_from("10".into(), "mac-primary".into(), primary_rect, (3024, 1964), true, 0.0, 120),
                20 => describe_from("20".into(), "mac-left".into(), left_rect, (1920, 1080), false, 0.0, 60),
                _ => unreachable!(),
            },
        )
        .unwrap();

        // Sorted by x: left secondary (-1920) is index 0, primary (0) is index 1.
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "mac-left");
        assert!(list[0].x < 0);
        assert_eq!(list[1].id, "mac-primary");
        assert!(list[1].primary);

        // Default selection still chooses the primary display (index 1).
        assert_eq!(choose(&list, None, None), Some(1));
        assert_eq!(choose(&list, Some("mac-left"), Some("20")), Some(0));

        let sh = crate::pipeline::PipeShared::default();
        let source = Source { display: 10, rect: primary_rect, list: list.clone(), current: 1, revision: 0, checked: Instant::now() };
        source.submit(&sh, 0, primary_rect, || SubmitOutcome::Accepted(1));
        assert_eq!(sh.monitors.active_id().as_deref(), Some("mac-primary"));

        // Selecting index 0 switches to the left secondary display.
        assert!(select(&sh.monitors, 0, &sh.output).unwrap());
        assert!(switch_pending(&sh.monitors));
        let mut s = sh.monitors.0.lock().unwrap();
        assert_eq!(s.select_source(&list).unwrap(), (0, false));
        assert_eq!(s.wanted_id.as_deref(), Some("mac-left"));
        assert_eq!(s.wanted_name.as_deref(), Some("20"));
    }
}

pub fn cycle(current: usize, count: usize, step: i32) -> usize {
    if count == 0 {
        return 0;
    }
    (current as i64 + step as i64).rem_euclid(count as i64) as usize
}
