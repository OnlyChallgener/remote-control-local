//! Minimal, read-only Windows UIA + native caret detection after a confirmed tap.
//! No text is read and no window is activated. Provider failures mean no reply.
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, OnceLock, Weak, atomic::{AtomicBool, AtomicU64, Ordering}},
    thread,
    time::{Duration, Instant},
};

use iroh::endpoint::Connection;
use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, POINT, RECT},
        System::{
            Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, SAFEARRAY, CoCreateInstance, CoInitializeEx, CoUninitialize},
            Ole::{SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetDim, SafeArrayGetElemsize, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayGetVartype, SafeArrayUnaccessData},
            StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_NAME},
            Threading::GetCurrentThreadId,
            Variant::{VARIANT, VT_BOOL, VT_I4},
        },
        UI::{
            Accessibility::*,
            WindowsAndMessaging::{
                ES_READONLY, EnumChildWindows, GA_ROOT, GUITHREADINFO, GW_OWNER, GWL_STYLE,
                GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
                GetPhysicalCursorPos, GetWindow, GetWindowLongW,
                GetWindowThreadProcessId, WindowFromPhysicalPoint,
            },
        },
    },
    core::BOOL,
};

use crate::{desktop, pipeline::PipeShared, privacy::PrivacyController, proto::Msg};

type Sampled = UnboundedSender<(u64, Option<u64>, Msg)>;
const MAX_AGE: Duration = Duration::from_millis(700);
const ATTEMPTS: [u64; 4] = [35, 120, 260, 420];
const IDLE_EXIT: Duration = Duration::from_secs(5);

pub(super) struct Session {
    conn: Connection,
    closed: AtomicBool,
    input_epoch: AtomicU64,
    sh: Arc<PipeShared>,
    privacy: PrivacyController,
    out: Sampled,
}

impl Session {
    pub(super) fn new(conn: Connection, sh: Arc<PipeShared>, privacy: PrivacyController, out: Sampled) -> Self {
        Self { conn, sh, privacy, out, closed: AtomicBool::new(false), input_epoch: AtomicU64::new(0) }
    }

    pub(super) fn invalidate(&self) { self.input_epoch.fetch_add(1, Ordering::AcqRel); }
    pub(super) fn close(&self) { self.closed.store(true, Ordering::Release); }

    pub(super) fn screen(&self, generation: u64, rect: RECT) -> Option<Screen> {
        let s = &self.sh;
        let window = s.target_window.load(Ordering::Acquire);
        if self.closed.load(Ordering::Acquire) || s.read_only || s.stop.load(Ordering::Acquire)
            || !s.output.permits(generation) || s.viewer_away.load(Ordering::Acquire)
            || s.no_display.load(Ordering::Acquire) || *s.display.lock().unwrap() != rect
            || !s.monitors.touch_output_ready(rect, window != 0)
            || s.target_window_changed.load(Ordering::Acquire)
            || self.conn.close_reason().is_some() || self.privacy.is_active()
        {
            return None;
        }
        Some(Screen {
            generation,
            input_epoch: self.input_epoch.load(Ordering::Acquire),
            monitor: s.monitors.active_id()?,
            rect,
            window,
        })
    }

    pub(super) fn matches(&self, screen: &Screen) -> bool {
        let current = *self.sh.display.lock().unwrap();
        self.screen(screen.generation, current).is_some_and(|s| s.matches(screen))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Screen {
    generation: u64,
    input_epoch: u64,
    monitor: String,
    rect: RECT,
    window: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Hit {
    point: POINT,
    root: isize,
    root_pid: u32,
}

impl Hit {
    pub(super) fn same_pos(self, other: Self) -> bool {
        self.point == other.point
    }
}

fn norm_to_point(rect: RECT, x: u16, y: u16) -> POINT {
    let w = (rect.right - rect.left - 1).max(0) as i64;
    let h = (rect.bottom - rect.top - 1).max(0) as i64;
    POINT {
        x: rect.left + (x as i64 * w / 65535) as i32,
        y: rect.top + (y as i64 * h / 65535) as i32,
    }
}

impl Screen {
    pub(super) fn point(&self) -> Option<Hit> {
        let mut p = POINT::default();
        unsafe { GetPhysicalCursorPos(&mut p) }.ok()?;
        self.hit_at(p)
    }

    pub(super) fn hit_norm(&self, x: u16, y: u16) -> Option<Hit> {
        self.hit_at(norm_to_point(self.rect, x, y))
    }

    pub(super) fn matches(&self, other: &Screen) -> bool {
        let (a, b) = (self.rect, other.rect);
        self.generation == other.generation
            && self.input_epoch == other.input_epoch
            && self.monitor == other.monitor
            && self.window == other.window
            && (a == b
                || self.window != 0
                    && a.left.abs_diff(b.left) <= 2
                    && a.right.abs_diff(b.right) <= 2
                    && a.top.abs_diff(b.top) <= 2
                    && a.bottom.abs_diff(b.bottom) <= 2)
    }

    fn hit_at(&self, p: POINT) -> Option<Hit> {
        let r = self.rect;
        if !(r.left..r.right).contains(&p.x) || !(r.top..r.bottom).contains(&p.y) { return None; }
        let root = root_at(p)?;
        let mut root_pid = 0u32;
        unsafe { GetWindowThreadProcessId(HWND(root as *mut _), Some(&mut root_pid)); }
        (self.window == 0 || allowed_window(root, self.window)).then_some(Hit { point: p, root, root_pid })
    }
}

fn root_at(point: POINT) -> Option<isize> {
    let w = unsafe { GetAncestor(WindowFromPhysicalPoint(point), GA_ROOT) };
    (!w.is_invalid()).then_some(w.0 as isize)
}

fn allowed_window(root: isize, target: u64) -> bool {
    if root as u64 == target { return true; }
    let (mut hwnd, target) = (HWND(root as *mut _), HWND(target as *mut _));
    if !same_process(hwnd, target) { return false; }
    for _ in 0..4 {
        let Ok(owner) = (unsafe { GetWindow(hwnd, GW_OWNER) }) else { return false };
        if owner == target { return true; }
        hwnd = owner;
    }
    false
}

pub(super) fn paired(down: &mut Option<Screen>, up: Option<Screen>, inserted: bool) -> Option<Screen> {
    let down = down.take()?;
    up.filter(|s| inserted && s.matches(&down))
}

struct Job {
    session: Weak<Session>,
    screen: Screen,
    hit: Hit,
    seq: u32,
    at: Instant,
    attempt: usize,
}

fn same_process(a: HWND, b: HWND) -> bool {
    if a.is_invalid() || b.is_invalid() { return false; }
    if a == b { return true; }
    let (mut pa, mut pb) = (0u32, 0u32);
    unsafe {
        GetWindowThreadProcessId(a, Some(&mut pa));
        GetWindowThreadProcessId(b, Some(&mut pb));
    }
    pa != 0 && pa == pb
}

fn foreground_matches_hit(fg: HWND, hit: Hit) -> bool {
    if fg == HWND(hit.root as *mut _) {
        return true;
    }
    if hit.root_pid != 0 {
        let mut fg_pid = 0u32;
        unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)); }
        return fg_pid == hit.root_pid;
    }
    false
}

impl Job {
    fn current(&self) -> bool {
        self.at.elapsed() < MAX_AGE
            && self.session.upgrade().is_some_and(|s| s.matches(&self.screen))
            && desktop::user_desktop_shown()
            && desktop::session_locked(desktop::enabled()) == Some(false)
    }
}

#[derive(Default)]
struct WorkerState {
    alive: bool,
    worker_gen: u64,
    retry: Option<Instant>,
    pending: HashMap<usize, Job>,
}

#[derive(Default)]
struct WorkerMgr {
    state: Mutex<WorkerState>,
    wake: Condvar,
}

struct WorkerGuard(Arc<WorkerMgr>, u64);

impl WorkerState {
    fn take_next(&mut self, now: Instant) -> Result<(usize, Job), Option<Duration>> {
        let (&key, time) = self.pending.iter()
            .map(|(k, j)| (k, j.at + Duration::from_millis(ATTEMPTS[j.attempt])))
            .min_by_key(|(_, time)| *time)
            .ok_or(None)?;
        if time > now { return Err(Some(time - now)); }
        Ok((key, self.pending.remove(&key).unwrap()))
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.alive && state.worker_gen == self.1 {
            state.alive = false;
            state.retry = Some(Instant::now() + Duration::from_millis(150));
        }
    }
}

pub(super) fn submit(session: Weak<Session>, screen: Screen, hit: Hit, seq: u32) {
    static MANAGER: OnceLock<Arc<WorkerMgr>> = OnceLock::new();
    let mgr = MANAGER.get_or_init(Arc::default);
    let at = Instant::now();
    let mut state = mgr.state.lock().unwrap();
    state.pending.retain(|_, job| job.at.elapsed() < MAX_AGE);
    state.pending.insert(session.as_ptr() as usize, Job { session, screen, hit, seq, at, attempt: 0 });
    if !state.alive && state.retry.is_none_or(|retry| retry <= at) {
        state.worker_gen = state.worker_gen.wrapping_add(1);
        let gen_id = state.worker_gen;
        state.alive = true;
        let worker = mgr.clone();
        if let Err(e) = thread::Builder::new().name("ime-target".into()).spawn(move || {
            let _guard = WorkerGuard(worker.clone(), gen_id);
            run(&worker);
        }) {
            state.alive = false;
            state.retry = Some(at + Duration::from_millis(150));
            crate::log!("ime target worker unavailable: {e}");
        }
    }
    mgr.wake.notify_one();
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) { unsafe { CoUninitialize() } }
}

// The worker never changes desktop. Do not initialize UIA on a thread born on a secure desktop.
fn default_thread_desktop() -> bool {
    let Ok(d) = (unsafe { GetThreadDesktop(GetCurrentThreadId()) }) else { return false };
    let mut name = [0u16; 64];
    let mut bytes = 0;
    unsafe {
        GetUserObjectInformationW(HANDLE(d.0), UOI_NAME, Some(name.as_mut_ptr().cast()),
            std::mem::size_of_val(&name) as u32, Some(&mut bytes))
    }.is_ok()
        && String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())])
            .eq_ignore_ascii_case("Default")
}

fn automation() -> windows::core::Result<(Apartment, IUIAutomation2)> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let apartment = Apartment;
        let uia: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        uia.SetConnectionTimeout(100)?;
        uia.SetTransactionTimeout(150)?;
        Ok((apartment, uia))
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Sample {
    Input(Option<Vec<i32>>),
    NonInput,
}

fn run(mgr: &WorkerMgr) {
    if !default_thread_desktop() { return; }
    let (_apartment, uia) = match automation() {
        Ok(setup) => setup,
        Err(e) => { crate::log!("ime target automation unavailable: {e}"); return; }
    };
    let cache = match cache_request(&uia) {
        Ok(cache) => cache,
        Err(e) => { crate::log!("ime target cache unavailable: {e}"); return; }
    };
    let mut fields: HashMap<usize, (Weak<Session>, Option<(Vec<i32>, u32)>)> = HashMap::new();
    loop {
        let (key, mut job) = {
            let mut s = mgr.state.lock().unwrap();
            let mut idle_since = Instant::now();
            loop {
                match s.take_next(Instant::now()) {
                    Ok(job) => break job,
                    Err(Some(wait)) => {
                        s = mgr.wake.wait_timeout(s, wait).unwrap().0;
                        idle_since = Instant::now();
                    }
                    Err(None) => {
                        let Some(rem) = IDLE_EXIT.checked_sub(idle_since.elapsed()) else {
                            s.alive = false;
                            s.retry = None;
                            return;
                        };
                        s = mgr.wake.wait_timeout(s, rem).unwrap().0;
                    }
                }
            }
        };
        if !job.current() { continue; }
        let deadline = job.at + MAX_AGE;
        let result = sample(&uia, &cache, job.hit, job.screen.window, deadline);
        if !job.current() { continue; }
        let mut state = mgr.state.lock().unwrap();
        if state.pending.contains_key(&key) { continue; }
        let next_attempt = (job.attempt + 1..ATTEMPTS.len())
            .find(|&i| job.at + Duration::from_millis(ATTEMPTS[i]) > Instant::now());
        match result {
            Some(Sample::Input(id)) => {
                fields.retain(|_, (session, _)| session.strong_count() != 0);
                let last = &mut fields.entry(key).or_insert_with(|| (job.session.clone(), None)).1;
                let field = identity(last.as_ref(), id.as_deref(), job.seq);
                if let Some(session) = job.session.upgrade()
                    && session.out.send((job.screen.generation, None, Msg::ImeTarget { seq: job.seq, field })).is_ok()
                {
                    *last = id.map(|id| (id, field));
                }
            }
            Some(Sample::NonInput) if next_attempt.is_some() => {
                job.attempt = next_attempt.unwrap();
                state.pending.insert(key, job);
            }
            Some(Sample::NonInput) => {
                fields.retain(|_, (session, _)| session.strong_count() != 0);
                let last = &mut fields.entry(key).or_insert_with(|| (job.session.clone(), None)).1;
                if let Some(session) = job.session.upgrade()
                    && session.out.send((job.screen.generation, None, Msg::ImeTarget { seq: job.seq, field: 0 })).is_ok()
                {
                    *last = None;
                }
            }
            None => {
                if let Some(i) = next_attempt {
                    job.attempt = i;
                    state.pending.insert(key, job);
                }
            }
        }
    }
}

fn identity(last: Option<&(Vec<i32>, u32)>, id: Option<&[i32]>, seq: u32) -> u32 {
    last.filter(|(old, _)| Some(old.as_slice()) == id).map_or(seq, |(_, field)| *field)
}

// Takes ownership of the UIA result. The data guard drops before the array on all paths.
fn copy_id(array: *mut SAFEARRAY) -> Option<Vec<i32>> {
    struct Owned(*mut SAFEARRAY);
    impl Drop for Owned {
        fn drop(&mut self) { if let Err(e) = unsafe { SafeArrayDestroy(self.0) } { crate::log!("ime runtime ID destroy: {e}"); } }
    }
    struct Access(*mut SAFEARRAY);
    impl Drop for Access {
        fn drop(&mut self) { if let Err(e) = unsafe { SafeArrayUnaccessData(self.0) } { crate::log!("ime runtime ID unlock: {e}"); } }
    }
    if array.is_null() { return None; }
    let _owned = Owned(array);
    unsafe {
        if SafeArrayGetDim(array) != 1 || SafeArrayGetElemsize(array) != 4 || SafeArrayGetVartype(array).ok()? != VT_I4 { return None; }
        let n = i64::from(SafeArrayGetUBound(array, 1).ok()?) - i64::from(SafeArrayGetLBound(array, 1).ok()?) + 1;
        if !(1..=4096).contains(&n) { return None; }
        let mut ptr = std::ptr::null_mut();
        SafeArrayAccessData(array, &mut ptr).ok()?;
        let _access = Access(array);
        (!ptr.is_null()).then(|| std::slice::from_raw_parts(ptr.cast::<i32>(), n as usize).to_vec())
    }
}

fn strict_bool(v: VARIANT) -> Option<bool> {
    if v.vt() != VT_BOOL { return None; }
    match unsafe { v.Anonymous.Anonymous.Anonymous.boolVal.0 } {
        0 => Some(false), -1 => Some(true), _ => None,
    }
}

macro_rules! query {
    ($end:expr, $e:expr) => {{
        if Instant::now() >= $end { return None; }
        unsafe { $e }.ok()?
    }};
}

const PROPERTIES: &[UIA_PROPERTY_ID] = &[
    UIA_ControlTypePropertyId,
    UIA_NativeWindowHandlePropertyId,
    UIA_ProcessIdPropertyId,
    UIA_IsEnabledPropertyId,
    UIA_IsTextEditPatternAvailablePropertyId,
    UIA_IsTextPatternAvailablePropertyId,
    UIA_IsTextPattern2AvailablePropertyId,
    UIA_ValueIsReadOnlyPropertyId,
];

fn cache_request(uia: &IUIAutomation) -> windows::core::Result<IUIAutomationCacheRequest> {
    unsafe {
        let cache = uia.CreateCacheRequest()?;
        cache.SetTreeScope(TreeScope_Element)?;
        for &id in PROPERTIES { cache.AddProperty(id)?; }
        Ok(cache)
    }
}

fn property(el: &IUIAutomationElement, id: UIA_PROPERTY_ID, end: Instant) -> Option<bool> {
    strict_bool(query!(end, el.GetCachedPropertyValue(id)))
}

// Ignore UIA default values (notably ValueIsReadOnly defaults to true on controls without ValuePattern).
fn explicit_property(el: &IUIAutomationElement, id: UIA_PROPERTY_ID, end: Instant) -> Option<bool> {
    strict_bool(query!(end, el.GetCachedPropertyValueEx(id, true)))
}

fn available(uia: &IUIAutomation, el: &IUIAutomationElement, id: UIA_PROPERTY_ID, end: Instant) -> Option<bool> {
    let v = query!(end, el.GetCachedPropertyValueEx(id, true));
    if v.vt() == VT_BOOL { strict_bool(v) }
    else { query!(end, uia.CheckNotSupported(&v)).as_bool().then_some(false) }
}

fn foreground_has_pid(fg: HWND, pid: u32) -> bool {
    if pid == 0 { return false; }
    let mut own = 0;
    unsafe { GetWindowThreadProcessId(fg, Some(&mut own)); }
    if pid == own { return true; }
    struct Visit { wanted: u32, remaining: usize, found: bool }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
        let s = unsafe { &mut *(param.0 as *mut Visit) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)); }
        s.found = pid == s.wanted;
        s.remaining -= 1;
        (!s.found && s.remaining > 0).into()
    }
    let mut state = Visit { wanted: pid, remaining: 128, found: false };
    unsafe { let _ = EnumChildWindows(Some(fg), Some(visit), LPARAM((&mut state as *mut Visit) as isize)); }
    state.found
}

fn belongs_fast(el: &IUIAutomationElement, fg: HWND, end: Instant) -> Option<bool> {
    let hwnd = query!(end, el.CachedNativeWindowHandle());
    if !hwnd.is_invalid() {
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        return Some(root == fg || same_process(root, fg));
    }
    let pid = u32::try_from(query!(end, el.CachedProcessId())).ok()?;
    Some(foreground_has_pid(fg, pid))
}

fn is_hit_hard_veto_control(k: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_ButtonControlTypeId, UIA_SplitButtonControlTypeId,
        UIA_MenuItemControlTypeId, UIA_MenuControlTypeId, UIA_MenuBarControlTypeId,
        UIA_TabItemControlTypeId, UIA_TabControlTypeId, UIA_CheckBoxControlTypeId,
        UIA_RadioButtonControlTypeId, UIA_SliderControlTypeId, UIA_ScrollBarControlTypeId,
        UIA_ThumbControlTypeId, UIA_ToolBarControlTypeId, UIA_TitleBarControlTypeId,
        UIA_StatusBarControlTypeId, UIA_HeaderItemControlTypeId, UIA_TreeItemControlTypeId,
        UIA_ImageControlTypeId,
    ].contains(&k)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusVerdict {
    Input,
    NonInput,
    Opaque,
}

fn classify_focus(
    kind: UIA_CONTROLTYPE_ID,
    is_enabled: Option<bool>,
    value_ro: Option<bool>,
    native_ro: bool,
    text_edit: bool,
    text: bool,
    caret: impl FnOnce() -> Option<(bool, Option<bool>)>,
) -> FocusVerdict {
    if is_enabled == Some(false) || value_ro == Some(true) || native_ro {
        return FocusVerdict::NonInput;
    }
    if kind == UIA_EditControlTypeId {
        return if value_ro.is_none() && matches!(caret(), Some((true, Some(true)))) {
            FocusVerdict::NonInput
        } else {
            FocusVerdict::Input
        };
    }
    if kind == UIA_ComboBoxControlTypeId || kind == UIA_SpinnerControlTypeId {
        if text_edit || text {
            return if value_ro.is_none() && matches!(caret(), Some((true, Some(true)))) {
                FocusVerdict::NonInput
            } else {
                FocusVerdict::Input
            };
        }
        return if kind == UIA_SpinnerControlTypeId && value_ro == Some(false) {
            FocusVerdict::Input
        } else {
            FocusVerdict::NonInput
        };
    }
    if [
        UIA_DocumentControlTypeId, UIA_GroupControlTypeId, UIA_CustomControlTypeId,
        UIA_PaneControlTypeId, UIA_TextControlTypeId,
    ].contains(&kind) {
        if text_edit || value_ro == Some(false) {
            return if matches!(caret(), Some((true, Some(true)))) {
                FocusVerdict::NonInput
            } else {
                FocusVerdict::Input
            };
        }
        if text {
            return match caret() {
                Some((true, Some(false))) => FocusVerdict::Input,
                Some((true, Some(true))) => FocusVerdict::NonInput,
                _ => FocusVerdict::Opaque,
            };
        }
        return FocusVerdict::Opaque;
    }
    FocusVerdict::NonInput
}

fn query_caret_ro(el: &IUIAutomationElement, text2: bool, end: Instant) -> Option<(bool, Option<bool>)> {
    if !text2 { return None; }
    let pat = query!(end, el.GetCurrentPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id));
    let mut active = BOOL::default();
    let range = query!(end, pat.GetCaretRange(&mut active));
    let ro = strict_bool(query!(end, range.GetAttributeValue(UIA_IsReadOnlyAttributeId)));
    Some((active.as_bool(), ro))
}

fn is_verifiable_native_edit_class(class_name: &str) -> bool {
    class_name.eq_ignore_ascii_case("Edit")
        || class_name.eq_ignore_ascii_case("RICHEDIT")
        || class_name.eq_ignore_ascii_case("RichEdit20W")
        || class_name.eq_ignore_ascii_case("RichEdit20A")
        || class_name.eq_ignore_ascii_case("RICHEDIT50W")
        || class_name.eq_ignore_ascii_case("RichEditD2DPT")
}

fn is_native_edit_hwnd(hwnd: HWND) -> bool {
    if hwnd.is_invalid() { return false; }
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    n > 0 && is_verifiable_native_edit_class(&String::from_utf16_lossy(&buf[..n as usize]))
}

fn native_edit_style_allows(style: u32) -> bool {
    style != 0 && (style & ES_READONLY as u32) == 0
}

fn native_caret_fallback(fg: HWND) -> Option<Vec<i32>> {
    let fg_tid = unsafe { GetWindowThreadProcessId(fg, None) };
    if fg_tid == 0 { return None; }
    let mut gti = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    unsafe { GetGUIThreadInfo(fg_tid, &mut gti) }.ok()?;
    if gti.hwndCaret.is_invalid() { return None; }
    let rc = gti.rcCaret;
    if rc.right <= rc.left && rc.bottom <= rc.top { return None; }
    let hwnd = if !gti.hwndFocus.is_invalid() { gti.hwndFocus } else { gti.hwndCaret };
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    if !same_process(root, fg) { return None; }
    if !is_native_edit_hwnd(hwnd) { return None; }
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    if !native_edit_style_allows(style) { return None; }
    let raw = hwnd.0 as usize;
    Some(vec![-1, raw as i32, (raw >> 32) as i32])
}

fn sample(uia: &IUIAutomation, cache: &IUIAutomationCacheRequest, hit: Hit, window: u64, end: Instant) -> Option<Sample> {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() {
        return None;
    }
    if window != 0 && !allowed_window(fg.0 as isize, window) {
        return None;
    }
    if !foreground_matches_hit(fg, hit) {
        return None;
    }

    // Hit hard-veto: reject clear non-text chrome, disabled controls, or explicit non-document read-only.
    // Skip when the originally tapped window (e.g. a context menu popup) has already closed.
    if Instant::now() < end
        && root_at(hit.point) == Some(hit.root)
        && let Ok(hit_el) = (unsafe { uia.ElementFromPointBuildCache(hit.point, cache) })
        && belongs_fast(&hit_el, fg, end) == Some(true)
    {
        let hk = unsafe { hit_el.CachedControlType() }.ok();
        let hit_text_edit = available(uia, &hit_el, UIA_IsTextEditPatternAvailablePropertyId, end) == Some(true);
        let hit_ro = explicit_property(&hit_el, UIA_ValueIsReadOnlyPropertyId, end) == Some(true)
            && hk != Some(UIA_DocumentControlTypeId)
            && !hit_text_edit;
        if property(&hit_el, UIA_IsEnabledPropertyId, end) == Some(false)
            || hit_ro
            || (hk.is_some_and(is_hit_hard_veto_control) && !hit_text_edit)
        {
            return Some(Sample::NonInput);
        }
    }

    // Focus-first single cached query.
    if Instant::now() >= end { return None; }
    let focus = match unsafe { uia.GetFocusedElementBuildCache(cache) } {
        Ok(el) => el,
        Err(_) => return native_caret_fallback(fg).map(|id| Sample::Input(Some(id))),
    };
    if !belongs_fast(&focus, fg, end)? { return None; }

    let fk = query!(end, focus.CachedControlType());
    let is_enabled = property(&focus, UIA_IsEnabledPropertyId, end);
    let value_ro = explicit_property(&focus, UIA_ValueIsReadOnlyPropertyId, end);
    let focus_hwnd = query!(end, focus.CachedNativeWindowHandle());
    let native_ro = is_native_edit_hwnd(focus_hwnd)
        && (unsafe { GetWindowLongW(focus_hwnd, GWL_STYLE) } as u32 & ES_READONLY as u32) != 0;
    let text_edit = available(uia, &focus, UIA_IsTextEditPatternAvailablePropertyId, end) == Some(true);
    let text = available(uia, &focus, UIA_IsTextPatternAvailablePropertyId, end) == Some(true);
    let text2 = available(uia, &focus, UIA_IsTextPattern2AvailablePropertyId, end) == Some(true);

    let verdict = classify_focus(fk, is_enabled, value_ro, native_ro, text_edit, text, || {
        query_caret_ro(&focus, text2, end)
    });

    let result = match verdict {
        FocusVerdict::Input => {
            let id = (Instant::now() < end)
                .then(|| unsafe { focus.GetRuntimeId().ok().and_then(copy_id) })
                .flatten();
            Sample::Input(id)
        }
        FocusVerdict::NonInput => Sample::NonInput,
        FocusVerdict::Opaque => match native_caret_fallback(fg) {
            Some(id) => Sample::Input(Some(id)),
            None => Sample::NonInput,
        },
    };

    // Guard against foreground switch during sampling.
    if unsafe { GetForegroundWindow() } != fg {
        return None;
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::ES_PASSWORD;

    #[test]
    fn ime_target_up_requires_successful_down_on_same_generation_and_screen() {
        let screen = |generation, id: &str, window, n| Screen {
            generation,
            input_epoch: 0,
            monitor: id.into(),
            rect: RECT { left: n, top: n, right: n + 50, bottom: n + 50 },
            window,
        };
        assert!(paired(&mut None, Some(screen(2, "a", 0, 0)), true).is_none());
        for (gen_id, id, inserted) in [(4, "a", true), (2, "b", true), (2, "a", false)] {
            let mut held = Some(screen(2, "a", 0, 0));
            assert!(paired(&mut held, Some(screen(gen_id, id, 0, 0)), inserted).is_none());
            assert!(held.is_none());
        }
        let mut held = Some(screen(2, "a", 0, 0));
        let mut resumed = screen(2, "a", 0, 0);
        resumed.input_epoch += 1;
        assert!(paired(&mut held, Some(resumed), true).is_none());
        let mut held = Some(screen(2, "a", 1, 0));
        assert_eq!(paired(&mut held, Some(screen(2, "a", 1, 2)), true), Some(screen(2, "a", 1, 2)));
        assert!(held.is_none());
        let mut held = Some(screen(2, "a", 1, 0));
        assert!(paired(&mut held, Some(screen(2, "a", 1, 3)), true).is_none());
    }

    #[test]
    fn ime_target_norm_to_point_maps_edges_and_offset_monitors() {
        let r = RECT { left: -1920, top: 100, right: 0, bottom: 1180 };
        assert_eq!(norm_to_point(r, 0, 0), POINT { x: -1920, y: 100 });
        assert_eq!(norm_to_point(r, 65535, 65535), POINT { x: -1, y: 1179 });
        let mid = norm_to_point(r, 32768, 32768);
        assert!((r.left..r.right).contains(&mid.x));
        assert!((r.top..r.bottom).contains(&mid.y));
    }

    #[test]
    fn ime_target_native_uia8_installs_both_timeouts() {
        let (_apartment, uia) = automation().unwrap();
        unsafe {
            assert_eq!(uia.ConnectionTimeout().unwrap(), 100);
            assert_eq!(uia.TransactionTimeout().unwrap(), 150);
            let cache = cache_request(&uia).unwrap();
            assert_eq!(cache.TreeScope().unwrap(), TreeScope_Element);
            let root = uia.GetRootElementBuildCache(&cache).unwrap();
            let end = Instant::now() + Duration::from_secs(2);
            assert_eq!(explicit_property(&root, UIA_ValueIsReadOnlyPropertyId, end), None);
        }
    }

    #[test]
    fn ime_target_field_identity_reuse_clear_and_unknown() {
        let last = Some(&(vec![42, 8], 5));
        assert_eq!(identity(None, Some(&[42, 8]), 5), 5);
        assert_eq!(identity(last, Some(&[42, 8]), 6), 5);
        assert_eq!(identity(last, Some(&[42, 9]), 6), 6);
        assert_eq!(identity(last, None, 6), 6);
        assert_eq!(strict_bool(VARIANT::default()), None);
        assert_eq!(strict_bool(VARIANT::from(0i32)), None);
        assert_eq!(strict_bool(VARIANT::from(false)), Some(false));
        assert_eq!(strict_bool(VARIANT::from(true)), Some(true));
    }

    #[test]
    fn ime_target_runtime_id_copies_native_i4_vector_with_nonzero_lower_bound() {
        use windows::Win32::System::{Ole::{SafeArrayCreateVector, SafeArrayPutElement}, Variant::VT_R4};
        unsafe {
            let a = SafeArrayCreateVector(VT_I4, -1, 2);
            assert!(!a.is_null());
            for (i, value) in [(-1i32, 42i32), (0, 8)] {
                SafeArrayPutElement(a, &i, (&value as *const i32).cast()).unwrap();
            }
            assert_eq!(copy_id(a), Some(vec![42, 8]));
            assert_eq!(copy_id(SafeArrayCreateVector(VT_R4, 0, 2)), None);
            assert_eq!(copy_id(SafeArrayCreateVector(VT_I4, 0, 0)), None);
            assert_eq!(copy_id(std::ptr::null_mut()), None);
        }
    }

    #[test]
    fn ime_target_classify_focus_decision_table() {
        // Hard redlines: disabled, read-only, native ES_READONLY, non-text controls.
        assert_eq!(classify_focus(UIA_EditControlTypeId, Some(false), Some(false), false, true, true, || None), FocusVerdict::NonInput);
        assert_eq!(classify_focus(UIA_EditControlTypeId, Some(true), Some(true), false, true, true, || None), FocusVerdict::NonInput);
        assert_eq!(classify_focus(UIA_EditControlTypeId, Some(true), None, true, true, true, || None), FocusVerdict::NonInput);
        for k in [
            UIA_ButtonControlTypeId, UIA_HyperlinkControlTypeId, UIA_MenuItemControlTypeId,
            UIA_CheckBoxControlTypeId, UIA_ListItemControlTypeId, UIA_ImageControlTypeId, UIA_WindowControlTypeId,
        ] {
            assert_eq!(classify_focus(k, Some(true), None, false, true, true, || None), FocusVerdict::NonInput);
        }

        // Hit hard-veto excludes ListItem/Hyperlink/DataItem (allowed inside contenteditable) and includes Image/Button.
        assert!(is_hit_hard_veto_control(UIA_ButtonControlTypeId));
        assert!(is_hit_hard_veto_control(UIA_ImageControlTypeId));
        assert!(!is_hit_hard_veto_control(UIA_ListItemControlTypeId));
        assert!(!is_hit_hard_veto_control(UIA_HyperlinkControlTypeId));
        assert!(!is_hit_hard_veto_control(UIA_DataItemControlTypeId));

        // Edit (including password fields, hidden <textarea> proxies, and read-only RichEdit without ValuePattern).
        assert_eq!(classify_focus(UIA_EditControlTypeId, Some(true), Some(false), false, false, false, || None), FocusVerdict::Input);
        assert_eq!(classify_focus(UIA_EditControlTypeId, Some(true), None, false, false, false, || None), FocusVerdict::Input);
        assert_eq!(classify_focus(UIA_EditControlTypeId, Some(true), None, false, true, true, || Some((true, Some(true)))), FocusVerdict::NonInput);

        // ComboBox & Spinner.
        assert_eq!(classify_focus(UIA_ComboBoxControlTypeId, Some(true), Some(false), false, false, false, || None), FocusVerdict::NonInput);
        assert_eq!(classify_focus(UIA_ComboBoxControlTypeId, Some(true), None, false, true, false, || None), FocusVerdict::Input);
        assert_eq!(classify_focus(UIA_ComboBoxControlTypeId, Some(true), None, false, false, true, || None), FocusVerdict::Input);
        assert_eq!(classify_focus(UIA_ComboBoxControlTypeId, Some(true), Some(true), false, true, true, || None), FocusVerdict::NonInput);
        assert_eq!(classify_focus(UIA_SpinnerControlTypeId, Some(true), Some(false), false, false, false, || None), FocusVerdict::Input);

        // Document / Group / Custom / Pane / Text with TextEditPattern.
        assert_eq!(classify_focus(UIA_DocumentControlTypeId, Some(true), None, false, true, true, || None), FocusVerdict::Input);
        assert_eq!(classify_focus(UIA_DocumentControlTypeId, Some(true), Some(false), false, true, true, || None), FocusVerdict::Input);
        assert_eq!(classify_focus(UIA_DocumentControlTypeId, Some(true), Some(true), false, true, true, || None), FocusVerdict::NonInput);
        assert_eq!(classify_focus(UIA_GroupControlTypeId, Some(true), None, false, true, true, || Some((true, None))), FocusVerdict::Input);
        assert_eq!(classify_focus(UIA_CustomControlTypeId, Some(true), None, false, true, true, || Some((true, Some(true)))), FocusVerdict::NonInput);

        // TextPattern only (active writable caret -> Input; explicit read-only -> NonInput; otherwise Opaque for native_caret_fallback).
        assert_eq!(classify_focus(UIA_DocumentControlTypeId, Some(true), None, false, false, true, || None), FocusVerdict::Opaque);
        assert_eq!(classify_focus(UIA_DocumentControlTypeId, Some(true), None, false, false, true, || Some((true, None))), FocusVerdict::Opaque);
        assert_eq!(classify_focus(UIA_DocumentControlTypeId, Some(true), None, false, false, true, || Some((false, Some(false)))), FocusVerdict::Opaque);
        assert_eq!(classify_focus(UIA_DocumentControlTypeId, Some(true), None, false, false, true, || Some((true, Some(true)))), FocusVerdict::NonInput);
        assert_eq!(classify_focus(UIA_DocumentControlTypeId, Some(true), None, false, false, true, || Some((true, Some(false)))), FocusVerdict::Input);
        // Win32 multiline Edit (e.g. desktop rename) exposes Document + TextPattern + ValueIsReadOnly=false.
        assert_eq!(classify_focus(UIA_DocumentControlTypeId, Some(true), Some(false), false, false, true, || Some((true, None))), FocusVerdict::Input);

        // Opaque custom/legacy control -> native_caret_fallback.
        assert_eq!(classify_focus(UIA_PaneControlTypeId, Some(true), None, false, false, false, || None), FocusVerdict::Opaque);
    }

    #[test]
    fn ime_target_native_caret_fallback_allows_password_rejects_readonly() {
        for c in ["Edit", "edit", "RICHEDIT", "RichEdit20W", "RichEdit20A", "RICHEDIT50W", "RichEditD2DPT"] {
            assert!(is_verifiable_native_edit_class(c));
        }
        for c in ["Chrome_RenderWidgetHostHWND", "DirectUIHWND", "Qt5QWindowIcon", "CustomInput", ""] {
            assert!(!is_verifiable_native_edit_class(c));
        }
        // Password style is allowed; read-only and zero style are rejected.
        assert!(native_edit_style_allows(ES_PASSWORD as u32));
        assert!(native_edit_style_allows(0x5000_0000 | ES_PASSWORD as u32));
        assert!(!native_edit_style_allows(0));
        assert!(!native_edit_style_allows(ES_READONLY as u32));
        assert!(!native_edit_style_allows(ES_PASSWORD as u32 | ES_READONLY as u32));
        // Invalid HWND safely returns None without panicking.
        assert_eq!(native_caret_fallback(HWND::default()), None);
    }
}
