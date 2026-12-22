//! Replays the viewer's mouse, keyboard and stylus pen input on the host.
//!
//! Coordinates arrive as 0..=65535 over the streamed display and are mapped to
//! that display's place on the virtual desktop. Keys use scan codes, so the
//! host's keyboard layout decides what a key types, like a real keyboard.

use std::{
    collections::HashSet,
    sync::OnceLock,
    time::{Duration, Instant},
};

use crate::proto::{MAX_TOUCH_CONTACTS, TouchFrame, TouchPhase};
use windows::core::{BOOL, s, w};
use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    UI::{
        Controls::{
            HSYNTHETICPOINTERDEVICE, POINTER_FEEDBACK_MODE,
            POINTER_FEEDBACK_DEFAULT, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
        },
        Input::{
            KeyboardAndMouse::{
                GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
                KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, MOUSE_EVENT_FLAGS,
                MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
                MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
                MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP,
                MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_NUMLOCK,
            },
            Pointer::{
                POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN, POINTER_FLAG_INCONTACT,
                POINTER_FLAG_INRANGE, POINTER_FLAG_PRIMARY, POINTER_FLAG_UP, POINTER_FLAG_UPDATE, POINTER_INFO,
                POINTER_FLAGS, POINTER_PEN_INFO, POINTER_TOUCH_INFO,
            },
        },
        WindowsAndMessaging::{
            GetClassNameW, GetClientRect, GetClipCursor, GetCursorPos, GetForegroundWindow, GetSystemMetrics, MSG,
            PM_NOREMOVE, PeekMessageW, PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_NONE, PEN_MASK_NONE,
            POINTER_INPUT_TYPE, PEN_MASK_PRESSURE, PEN_MASK_TILT_X, PEN_MASK_TILT_Y, PT_PEN, PT_TOUCH, SM_CXVIRTUALSCREEN,
            SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SetCursorPos, XBUTTON1, XBUTTON2,
        },
    },
};

struct PointerApi {
    create: unsafe extern "system" fn(POINTER_INPUT_TYPE, u32, POINTER_FEEDBACK_MODE) -> HSYNTHETICPOINTERDEVICE,
    inject: unsafe extern "system" fn(HSYNTHETICPOINTERDEVICE, *const POINTER_TYPE_INFO, u32) -> BOOL,
    destroy: unsafe extern "system" fn(HSYNTHETICPOINTERDEVICE),
}

impl PointerApi {
    fn get() -> Option<&'static Self> {
        static API: OnceLock<Option<PointerApi>> = OnceLock::new();
        API.get_or_init(|| {
            let api = unsafe {
                GetModuleHandleW(w!("user32.dll")).ok().and_then(|lib| Some(Self {
                    create: std::mem::transmute(GetProcAddress(lib, s!("CreateSyntheticPointerDevice"))?),
                    inject: std::mem::transmute(GetProcAddress(lib, s!("InjectSyntheticPointerInput"))?),
                    destroy: std::mem::transmute(GetProcAddress(lib, s!("DestroySyntheticPointerDevice"))?),
                }))
            };
            if api.is_none() { crate::log!("input: native touch/pen unavailable; use mouse mode"); }
            api
        }).as_ref()
    }

    fn device(&'static self, kind: POINTER_INPUT_TYPE, count: u32) -> windows::core::Result<PointerDevice> {
        let raw = unsafe { (self.create)(kind, count, POINTER_FEEDBACK_DEFAULT) };
        if raw.is_invalid() { return Err(windows::core::Error::from_thread()); }
        Ok(PointerDevice { raw, api: self })
    }
}

// Copies borrow the device; only the owner taking it out of Injector may destroy it.
#[derive(Clone, Copy)]
struct PointerDevice { raw: HSYNTHETICPOINTERDEVICE, api: &'static PointerApi }

impl PointerDevice {
    fn inject(&self, inputs: &[POINTER_TYPE_INFO]) -> windows::core::Result<()> {
        unsafe { (self.api.inject)(self.raw, inputs.as_ptr(), inputs.len() as u32).ok() }
    }

    unsafe fn destroy(self) { unsafe { (self.api.destroy)(self.raw) } }
}

// A fallback pen may release only a left button it pressed. MOVE may be the
// first contact packet after a stream starts; hover never changes the hold.
fn pen_mouse_action(phase: u8, pen_down: bool, left_down: bool) -> Option<MOUSE_EVENT_FLAGS> {
    if left_down && !pen_down { return None; }
    match phase {
        0 => Some(MOUSEEVENTF_MOVE),
        1 | 2 => Some(if pen_down { MOUSEEVENTF_MOVE } else { MOUSEEVENTF_LEFTDOWN }),
        3 | 4 if pen_down => Some(MOUSEEVENTF_LEFTUP),
        _ => None,
    }
}

fn fresh_touch_down(frame: &TouchFrame, touching: bool) -> bool {
    !touching && !frame.contacts().is_empty() && frame.contacts().iter().all(|c| c.phase == TouchPhase::Down)
}

pub struct Injector {
    /// The streamed display in desktop pixels.
    display: RECT,
    /// Cached virtual desktop bounds (refreshed every 1 s).
    virt: RECT,
    virt_at: Instant,
    keys: HashSet<u16>,
    extra_info: usize,
    buttons: [bool; 5],
    pen_device: Option<Option<PointerDevice>>,
    touch_device: Option<PointerDevice>,
    touch_slots: TouchSlots,
    touch_log_at: [Option<Instant>; 3],
    touch_commit_at: Option<Instant>,
    touch_heartbeat_at: Option<Instant>,
    pen_down: bool,
    pen_last_pos: (i32, i32),
    /// Cached foreground window eligibility and screen client rect for unclipped relative mouse.
    fg_anchor_cache: Option<FgAnchorCache>,
}

#[derive(Clone, Copy)]
struct FgAnchorCache {
    hwnd: isize,
    eligible: bool,
    client_rect: RECT,
    at: Instant,
}

static REFUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn follow_desktop(force: bool) {
    static FAILED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let r = if force {
        crate::desktop::follow()
    } else {
        crate::desktop::follow_cached(Duration::from_millis(100))
    };
    if let Err(e) = r {
        let count = FAILED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            crate::log!("input: cannot follow the input desktop ({count} times): {e:#}");
        }
    }
}

fn send(inputs: &[INPUT]) -> bool {
    follow_desktop(false);
    let mut n = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if n as usize != inputs.len() && crate::desktop::enabled() {
        follow_desktop(true);
        n = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    }
    if n as usize != inputs.len() {
        let err = windows::core::Error::from_thread();
        let count = REFUSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            crate::log!("input refused by Windows ({count} times): {err}");
        }
    }
    n as usize == inputs.len()
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

fn keyboard(scan: u16, vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS, extra_info: usize) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: extra_info } },
    }
}

fn lock_key_input(vk: VIRTUAL_KEY, scan: u16, down: bool, extra_info: usize) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS::default();
    if vk == VK_NUMLOCK {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    keyboard(scan & 0xff, vk, flags, extra_info)
}

fn scan_key_input(scan: u16, down: bool, extra_info: usize) -> INPUT {
    if scan == 0xE045 {
        // Older viewers already send this identifier. Use a virtual Num
        // Lock key instead of asking Windows to replay the extended scan.
        return lock_key_input(VK_NUMLOCK, scan, down, extra_info);
    }
    let mut flags = KEYEVENTF_SCANCODE;
    if scan & 0xFF00 == 0xE000 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    keyboard(scan & 0xFF, VIRTUAL_KEY::default(), flags, extra_info)
}

fn unicode_key_inputs(unit: u16, extra_info: usize) -> [INPUT; 2] {
    [
        keyboard(unit, VIRTUAL_KEY::default(), KEYEVENTF_UNICODE, extra_info),
        keyboard(unit, VIRTUAL_KEY::default(), KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, extra_info),
    ]
}

/// SendInput accepts at most 64 records per batch here. Reserve both key
/// events for every UTF-16 unit of the same scalar before appending any of it.
fn ascii_to_us_scan(ch: char) -> Option<(u16, bool)> {
    Some(match ch {
        '1' => (0x02, false), '!' => (0x02, true),
        '2' => (0x03, false), '@' => (0x03, true),
        '3' => (0x04, false), '#' => (0x04, true),
        '4' => (0x05, false), '$' => (0x05, true),
        '5' => (0x06, false), '%' => (0x06, true),
        '6' => (0x07, false), '^' => (0x07, true),
        '7' => (0x08, false), '&' => (0x08, true),
        '8' => (0x09, false), '*' => (0x09, true),
        '9' => (0x0A, false), '(' => (0x0A, true),
        '0' => (0x0B, false), ')' => (0x0B, true),
        '-' => (0x0C, false), '_' => (0x0C, true),
        '=' => (0x0D, false), '+' => (0x0D, true),
        'q' => (0x10, false), 'Q' => (0x10, true),
        'w' => (0x11, false), 'W' => (0x11, true),
        'e' => (0x12, false), 'E' => (0x12, true),
        'r' => (0x13, false), 'R' => (0x13, true),
        't' => (0x14, false), 'T' => (0x14, true),
        'y' => (0x15, false), 'Y' => (0x15, true),
        'u' => (0x16, false), 'U' => (0x16, true),
        'i' => (0x17, false), 'I' => (0x17, true),
        'o' => (0x18, false), 'O' => (0x18, true),
        'p' => (0x19, false), 'P' => (0x19, true),
        '[' => (0x1A, false), '{' => (0x1A, true),
        ']' => (0x1B, false), '}' => (0x1B, true),
        'a' => (0x1E, false), 'A' => (0x1E, true),
        's' => (0x1F, false), 'S' => (0x1F, true),
        'd' => (0x20, false), 'D' => (0x20, true),
        'f' => (0x21, false), 'F' => (0x21, true),
        'g' => (0x22, false), 'G' => (0x22, true),
        'h' => (0x23, false), 'H' => (0x23, true),
        'j' => (0x24, false), 'J' => (0x24, true),
        'k' => (0x25, false), 'K' => (0x25, true),
        'l' => (0x26, false), 'L' => (0x26, true),
        ';' => (0x27, false), ':' => (0x27, true),
        '\'' => (0x28, false), '"' => (0x28, true),
        '`' => (0x29, false), '~' => (0x29, true),
        '\\' => (0x2B, false), '|' => (0x2B, true),
        'z' => (0x2C, false), 'Z' => (0x2C, true),
        'x' => (0x2D, false), 'X' => (0x2D, true),
        'c' => (0x2E, false), 'C' => (0x2E, true),
        'v' => (0x2F, false), 'V' => (0x2F, true),
        'b' => (0x30, false), 'B' => (0x30, true),
        'n' => (0x31, false), 'N' => (0x31, true),
        'm' => (0x32, false), 'M' => (0x32, true),
        ',' => (0x33, false), '<' => (0x33, true),
        '.' => (0x34, false), '>' => (0x34, true),
        '/' => (0x35, false), '?' => (0x35, true),
        ' ' => (0x39, false),
        _ => return None,
    })
}

fn unicode_batches(line: &str, extra_info: usize, mut emit: impl FnMut(&[INPUT])) {
    if line.is_empty() { return; }
    let mut batch = Vec::with_capacity(64);
    for ch in line.chars().filter(|&ch| ch != '\r') {
        if batch.len() + 2 * ch.len_utf16() > 64 {
            emit(&batch);
            batch.clear();
        }
        for &unit in ch.encode_utf16(&mut [0; 2]).iter() {
            batch.extend(unicode_key_inputs(unit, extra_info));
        }
    }
    if !batch.is_empty() { emit(&batch); }
}

/// Moves the mouse one pixel and back: input, without a visible change.
pub fn nudge() {
    send(&[mouse(1, 0, 0, MOUSEEVENTF_MOVE), mouse(-1, 0, 0, MOUSEEVENTF_MOVE)]);
}

fn query_virtual_desktop() -> RECT {
    unsafe {
        let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        RECT {
            left: vx,
            top: vy,
            right: vx + GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2),
            bottom: vy + GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum TouchLog {
    Gate,
    Create,
    Inject,
}

fn touch_log_due(last: &mut Option<Instant>, now: Instant) -> bool {
    if last.is_some_and(|at| now.duration_since(at) < Duration::from_secs(1)) {
        return false;
    }
    *last = Some(now);
    true
}

/// Minimum interval after the first contact's `DOWN` before a standalone `UPDATE`
/// makes Windows `win32k` commit the gesture to the app (~8–10 ms threshold under
/// 1 ms timer resolution). Sending the first `UPDATE` earlier leaves the contact
/// buffered until drag/lift, and adding 2+ fingers before commit triggers OS
/// multi-finger gesture interception.
const TOUCH_COMMIT_DELAY: Duration = Duration::from_millis(12);
const TOUCH_POST_COMMIT_GAP: Duration = Duration::from_millis(1);
const TOUCH_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(50);

type TouchSlots = [Option<POINT>; MAX_TOUCH_CONTACTS];

fn touch_input(id: usize, flags: POINTER_FLAGS, point: POINT) -> POINTER_TYPE_INFO {
    POINTER_TYPE_INFO {
        r#type: PT_TOUCH,
        Anonymous: POINTER_TYPE_INFO_0 { touchInfo: POINTER_TOUCH_INFO {
            pointerInfo: POINTER_INFO {
                pointerType: PT_TOUCH, pointerId: id as u32 + 1,
                pointerFlags: flags, ptPixelLocation: point, ..Default::default()
            },
            ..Default::default()
        } },
    }
}

/// Prepare atomically: every old finger must be present, including when it lifts.
/// Keep the last successfully injected position for Windows' UP/CANCEL transition.
fn prepare_touch(
    active: &TouchSlots, frame: &TouchFrame, display: &RECT, virt: &RECT,
    out: &mut [POINTER_TYPE_INFO; MAX_TOUCH_CONTACTS],
) -> Result<TouchSlots, (&'static str, usize)> {
    let mut next = [None; MAX_TOUCH_CONTACTS];
    let mut remaining = *active;
    for (i, c) in frame.contacts().iter().enumerate() {
        let id = usize::from(c.id);
        let last = remaining[id].take();
        let (flags, point) = match (c.phase, last) {
            (TouchPhase::Down, None) | (TouchPhase::Move, Some(_)) => {
                let (x, y) = stream_to_desktop(display, c.x, c.y);
                let (x, y) = desktop_to_synthetic_pointer(virt, x, y);
                let point = POINT { x, y };
                next[id] = Some(point);
                let change = if last.is_none() { POINTER_FLAG_DOWN } else { POINTER_FLAG_UPDATE };
                (change | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT, point)
            }
            (TouchPhase::Up, Some(p)) => (POINTER_FLAG_UP, p),
            (TouchPhase::Cancel, Some(p)) => (POINTER_FLAG_CANCELED | POINTER_FLAG_UP, p),
            (TouchPhase::Down, Some(_)) => return Err(("down_on_active", id)),
            (TouchPhase::Move, None) => return Err(("move_on_empty", id)),
            (TouchPhase::Up, None) => return Err(("up_on_empty", id)),
            (TouchPhase::Cancel, None) => return Err(("cancel_on_empty", id)),
        };
        out[i] = touch_input(id, flags, point);
    }
    if let Some(id) = remaining.iter().position(Option::is_some) {
        return Err(("missing_active_slot", id));
    }
    Ok(next)
}

impl Injector {
    pub fn new(display: RECT) -> Injector {
        Injector {
            display,
            virt: query_virtual_desktop(),
            virt_at: Instant::now(),
            keys: HashSet::new(),
            extra_info: 0,
            buttons: [false; 5],
            pen_device: None,
            touch_device: None,
            touch_slots: [None; MAX_TOUCH_CONTACTS],
            touch_log_at: [None; 3],
            touch_commit_at: None,
            touch_heartbeat_at: None,
            pen_down: false,
            pen_last_pos: (0, 0),
            fg_anchor_cache: None,
        }
    }

    pub fn with_extra_info(mut self, extra_info: usize) -> Self {
        self.extra_info = extra_info;
        self
    }

    pub fn touching(&self) -> bool {
        self.touch_slots.iter().any(Option::is_some)
    }

    pub fn touch_flush_deadline(&self) -> Option<Instant> {
        self.touch_commit_at.or(self.touch_heartbeat_at)
    }

    fn touch_frame_submitted(&mut self, now: Instant, first_down: bool) {
        if !self.touching() {
            self.touch_commit_at = None;
            self.touch_heartbeat_at = None;
        } else if first_down {
            self.touch_commit_at = Some(now + TOUCH_COMMIT_DELAY);
            self.touch_heartbeat_at = None;
        } else if !self.touch_commit_at.is_some_and(|at| now < at) {
            self.touch_commit_at = None;
            self.touch_heartbeat_at = Some(now + TOUCH_HEARTBEAT_INTERVAL);
        }
    }

    fn touch_log(&mut self, stage: TouchLog, reason: &str, error: Option<&windows::core::Error>) {
        if touch_log_due(&mut self.touch_log_at[stage as usize], Instant::now()) {
            let hresult = error.map(|e| e.code().0 as u32);
            let win32 = hresult.filter(|code| code >> 16 == 0x8007).map(|code| code & 0xffff);
            crate::log!("input: native touch stage={stage:?} reason={reason} hresult={hresult:#x?} win32={win32:?}");
        }
    }

    fn accept_touch_desktop(&mut self, state: windows::core::Result<crate::desktop::TouchDesktop>) -> bool {
        use crate::desktop::TouchDesktop::*;
        let (reason, error) = match state {
            Ok(Ready) => return true,
            Ok(NotDefault) => ("desktop_not_shown", None),
            Ok(Switched | NeedsAttach) => ("desktop_switched", None),
            Err(ref e) => ("desktop_probe_failed", Some(e)),
        };
        self.touch_log(TouchLog::Gate, reason, error);
        // A failed probe is not permission to send even a cancellation frame.
        self.clear_touch(false);
        false
    }

    fn touch_target_valid(&mut self, not_ready: &impl Fn(RECT) -> Option<&'static str>) -> bool {
        if let Some(reason) = not_ready(self.display) {
            self.cancel_touch(reason);
            return false;
        }
        self.accept_touch_desktop(crate::desktop::touch_desktop())
    }

    /// Windows `win32k` holds a newly-injected `POINTER_FLAG_DOWN` until either a
    /// subsequent `UPDATE` frame or `UP` arrives. Sending a 0-delta `UPDATE`
    /// shortly after `DOWN` flushes `WM_POINTERDOWN` immediately for stationary taps/holds.
    pub fn flush_touch_update(&mut self, not_ready: &impl Fn(RECT) -> Option<&'static str>) {
        if !self.touch_flush_deadline().is_some_and(|at| Instant::now() >= at)
            || !self.touch_target_valid(not_ready)
        {
            return;
        }
        let committing = self.touch_commit_at.is_some();
        self.refresh_virtual_desktop(true);
        let Some(dev) = self.touch_device else {
            self.cancel_touch("flush_no_device");
            return;
        };
        let mut inputs = [POINTER_TYPE_INFO::default(); MAX_TOUCH_CONTACTS];
        let mut count = 0;
        for (id, slot) in self.touch_slots.iter().enumerate() {
            if let Some(p) = *slot {
                inputs[count] = touch_input(id, POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT, p);
                count += 1;
            }
        }
        if count == 0 {
            self.cancel_touch("flush_no_active_slots");
            return;
        }
        let result = dev.inject(&inputs[..count]);
        let site = if committing { "commit_update" } else { "heartbeat_update" };
        if self.touch_update_submitted(result, site) && committing {
            std::thread::sleep(TOUCH_POST_COMMIT_GAP);
        }
    }

    fn touch_update_submitted(&mut self, result: windows::core::Result<()>, site: &str) -> bool {
        match result {
            Ok(()) => {
                self.touch_frame_submitted(Instant::now(), false);
                true
            }
            Err(e) => {
                self.touch_log(TouchLog::Inject, site, Some(&e));
                self.cancel_touch_if_safe();
                false
            }
        }
    }

    pub fn cancel_touch(&mut self, reason: &str) {
        self.touch_log(TouchLog::Gate, reason, None);
        self.cancel_touch_if_safe();
    }

    fn cancel_touch_if_safe(&mut self) {
        let may_submit = self.touch_device.is_some() && self.touching()
            && matches!(crate::desktop::touch_desktop(), Ok(crate::desktop::TouchDesktop::Ready));
        self.clear_touch(may_submit);
    }

    fn clear_touch(&mut self, may_submit: bool) {
        if let Some(dev) = self.touch_device.take() {
            if may_submit {
                let contacts: Vec<_> = self.touch_slots.iter().enumerate().filter_map(|(id, p)| {
                    p.map(|p| touch_input(id, POINTER_FLAG_CANCELED | POINTER_FLAG_UP, p))
                }).collect();
                if let Err(e) = dev.inject(&contacts) {
                    self.touch_log(TouchLog::Inject, "cancel", Some(&e));
                }
            }
            unsafe { dev.destroy() };
        }
        self.touch_slots.fill(None);
        self.touch_commit_at = None;
        self.touch_heartbeat_at = None;
    }

    pub fn touch(&mut self, frame: &TouchFrame, not_ready: &impl Fn(RECT) -> Option<&'static str>) {
        let Some(api) = PointerApi::get() else { return; };
        let invalid = if frame.contacts().is_empty() {
            Some("empty_frame")
        } else if self.display.right <= self.display.left || self.display.bottom <= self.display.top {
            Some("invalid_display")
        } else {
            None
        };
        if let Some(reason) = invalid {
            self.cancel_touch(reason);
            return;
        }
        use crate::desktop::TouchDesktop::*;
        let state = crate::desktop::touch_desktop();
        let clean_down = fresh_touch_down(frame, self.touching());
        let first_attach = matches!(state, Ok(NeedsAttach)) && clean_down;
        let switched = matches!(state, Ok(Switched));
        if first_attach || switched {
            if switched {
                self.accept_touch_desktop(state);
            }
            // Never carry an old gesture across desktops. An idle, clean DOWN
            // can start immediately after Default is attached and revalidated.
            match crate::desktop::follow_touch() {
                Ok(Some(name)) if name.eq_ignore_ascii_case("Default") => {}
                Ok(_) => {
                    self.accept_touch_desktop(Ok(NotDefault));
                    return;
                }
                Err(e) => {
                    self.touch_log(TouchLog::Gate, "desktop_follow_failed", e.downcast_ref());
                    self.clear_touch(false);
                    return;
                }
            }
            if !clean_down || !self.touch_target_valid(not_ready) {
                return;
            }
        } else if !self.accept_touch_desktop(state) {
            return;
        }
        self.refresh_virtual_desktop(!self.touching());
        let was_touching = self.touching();
        let mut inputs = [POINTER_TYPE_INFO::default(); MAX_TOUCH_CONTACTS];
        let next = match prepare_touch(&self.touch_slots, frame, &self.display, &self.virt, &mut inputs) {
            Ok(next) => next,
            Err((reason, _)) => {
                // A MOVE arriving after a display change must not become a DOWN.
                self.cancel_touch(reason);
                return;
            }
        };
        let has_down = frame.contacts().iter().any(|c| c.phase == TouchPhase::Down);
        if self.touch_device.is_none() {
            match api.device(PT_TOUCH, MAX_TOUCH_CONTACTS as u32) {
                Ok(dev) => self.touch_device = Some(dev),
                Err(e) => {
                    self.touch_log(TouchLog::Create, "create_device", Some(&e));
                    return;
                }
            }
        }
        let Some(dev) = self.touch_device else {
            return;
        };

        // For a simultaneous first frame, commit finger 1 before submitting the rest.
        let simultaneous = !was_touching && frame.contacts().len() > 1;
        if simultaneous {
            let id = usize::from(frame.contacts()[0].id);
            if let Err(e) = dev.inject(&inputs[..1]) {
                self.touch_log(TouchLog::Inject, "first_down", Some(&e));
                self.cancel_touch_if_safe();
                return;
            }
            self.touch_slots[id] = next[id];
            self.touch_frame_submitted(Instant::now(), true);
            if let Some(p) = next[id] {
                inputs[0] = touch_input(id, POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT, p);
            }
        }

        if has_down && let Some(at) = self.touch_commit_at {
            let wait = at.saturating_duration_since(Instant::now());
            std::thread::sleep(wait);
            self.flush_touch_update(not_ready);
            if self.touch_device.is_none() || !self.touch_target_valid(not_ready) {
                return;
            }
        }

        let result = dev.inject(&inputs[..frame.contacts().len()]);
        match result {
            Ok(()) => {
                self.touch_slots = next;
                self.touch_frame_submitted(Instant::now(), !was_touching && !simultaneous && has_down);
            }
            Err(e) => {
                self.touch_log(TouchLog::Inject, if !was_touching && !simultaneous && has_down { "first_down" } else { "frame" }, Some(&e));
                self.cancel_touch_if_safe();
            }
        }
    }

    fn ensure_pen_device(&mut self) -> Option<PointerDevice> {
        if let Some(dev) = self.pen_device {
            return dev;
        }
        follow_desktop(true);
        let dev = PointerApi::get().and_then(|api| api.device(PT_PEN, 1).ok());
        if dev.is_some() {
            crate::log!("input: initialized CreateSyntheticPointerDevice(PT_PEN)");
        }
        self.pen_device = Some(dev);
        dev
    }

    /// Refreshes cached virtual desktop bounds and drops the pen device (made again on next use)
    /// if the monitor topology changed (e.g. virtual display added/removed) while idle.
    pub(crate) fn refresh_virtual_desktop(&mut self, force: bool) {
        if !force && self.virt_at.elapsed() < Duration::from_secs(1) {
            return;
        }
        let virt_now = query_virtual_desktop();
        let changed = virt_now != self.virt;
        if changed {
            // The old virtual-screen coordinates no longer identify the same points.
            self.touch_slots.fill(None);
            self.cancel_touch("virtual_desktop_changed");
        }
        self.virt = virt_now;
        self.virt_at = Instant::now();
        if changed
            && !self.pen_down
            && let Some(Some(dev)) = self.pen_device.take()
        {
            unsafe { dev.destroy() };
        }
    }

    /// Injects native Windows stylus/pen input (`phase`: 0 hover, 1 down, 2 move, 3 up, 4 cancel;
    /// `flags`: bit 0 barrel button, bit 1 eraser).
    pub fn pen(&mut self, phase: u8, x: u16, y: u16, pressure: u16, tilt_x: i8, tilt_y: i8, flags: u8) {
        self.refresh_virtual_desktop(false);
        let Some(dev) = self.ensure_pen_device() else {
            let Some(action) = pen_mouse_action(phase, self.pen_down, self.buttons[0]) else { return; };
            // Always attempt an owned UP, even if positioning it failed.
            let moved = self.try_move_to(x, y);
            if action == MOUSEEVENTF_LEFTDOWN {
                if !moved || !self.button(0, true) { return; }
                self.pen_down = true;
            } else if action == MOUSEEVENTF_LEFTUP {
                self.button(0, false);
            }
            return;
        };

        let (px, py) = self.to_desktop(x, y);
        let (tx, ty) = desktop_to_synthetic_pointer(&self.virt, px, py);
        let pflags = match phase {
            0 => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_PRIMARY,
            1 | 2 => {
                let change = if phase == 1 || !self.pen_down { POINTER_FLAG_DOWN } else { POINTER_FLAG_UPDATE };
                change | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_PRIMARY
            }
            3 if self.pen_down => POINTER_FLAG_UP | POINTER_FLAG_INRANGE | POINTER_FLAG_PRIMARY,
            4 if self.pen_down => POINTER_FLAG_UP | POINTER_FLAG_CANCELED | POINTER_FLAG_PRIMARY,
            _ => return,
        };

        let mut pen_flags = PEN_FLAG_NONE;
        if flags & 1 != 0 {
            pen_flags |= PEN_FLAG_BARREL;
        }
        if flags & 2 != 0 {
            pen_flags |= PEN_FLAG_ERASER;
        }
        let releasing = phase == 3 || phase == 4;
        let info = POINTER_TYPE_INFO {
            r#type: PT_PEN,
            Anonymous: POINTER_TYPE_INFO_0 {
                penInfo: POINTER_PEN_INFO {
                    pointerInfo: POINTER_INFO {
                        pointerType: PT_PEN,
                        pointerId: 0,
                        pointerFlags: pflags,
                        ptPixelLocation: POINT { x: tx, y: ty },
                        ..Default::default()
                    },
                    penFlags: pen_flags,
                    penMask: if releasing {
                        PEN_MASK_NONE
                    } else {
                        PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y
                    },
                    pressure: if releasing { 0 } else { (pressure as u32).min(1024) },
                    rotation: 0,
                    tiltX: (tilt_x as i32).clamp(-90, 90),
                    tiltY: (tilt_y as i32).clamp(-90, 90),
                },
            },
        };
        follow_desktop(false);
        if dev.inject(&[info]).is_err() {
            follow_desktop(true);
            if let Err(error) = dev.inject(&[info]) {
                let count = REFUSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if count.is_power_of_two() { crate::log!("pen input refused by Windows ({count} times): {error}"); }
                return;
            }
        }
        if phase != 0 { self.pen_down = !releasing; }
        self.pen_last_pos = (tx, ty);
    }

    pub fn set_display(&mut self, display: RECT) {
        if self.display != display {
            self.cancel_touch("display_changed");
            self.display = display;
            self.refresh_virtual_desktop(true);
        }
    }

    /// Stream position (0..=65535) to desktop pixels.
    fn to_desktop(&self, x: u16, y: u16) -> (i32, i32) {
        stream_to_desktop(&self.display, x, y)
    }

    pub fn move_to(&mut self, x: u16, y: u16) {
        self.try_move_to(x, y);
    }

    fn try_move_to(&mut self, x: u16, y: u16) -> bool {
        let (px, py) = self.to_desktop(x, y);
        self.refresh_virtual_desktop(false);
        let (ax, ay) = desktop_to_absolute(&self.virt, px, py);
        send(&[mouse(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)])
    }

    fn query_unclipped_foreground_anchor(&mut self) -> Option<(RECT, i32, i32)> {
        const FG_ANCHOR_TTL: Duration = Duration::from_millis(50);
        follow_desktop(false);
        unsafe {
            let mut clip = RECT::default();
            if GetClipCursor(&mut clip).is_ok() && is_cursor_clipped(clip, self.virt) {
                return None;
            }
            let fg = GetForegroundWindow();
            if fg.is_invalid() {
                self.fg_anchor_cache = None;
                return None;
            }
            let hwnd = fg.0 as isize;
            let now = Instant::now();
            let (eligible, fg_client) = match self.fg_anchor_cache {
                Some(c) if c.hwnd == hwnd && now.duration_since(c.at) < FG_ANCHOR_TTL => {
                    (c.eligible, c.client_rect)
                }
                _ => {
                    let mut class_buf = [0u16; 64];
                    let len = GetClassNameW(fg, &mut class_buf) as usize;
                    let eligible = is_anchor_eligible_class_u16(&class_buf[..len.min(class_buf.len())]);
                    let fg_client = if eligible {
                        let mut client = RECT::default();
                        if GetClientRect(fg, &mut client).is_err() {
                            self.fg_anchor_cache = None;
                            return None;
                        }
                        let mut tl = POINT { x: client.left, y: client.top };
                        let mut br = POINT { x: client.right, y: client.bottom };
                        if !ClientToScreen(fg, &mut tl).as_bool() || !ClientToScreen(fg, &mut br).as_bool() {
                            self.fg_anchor_cache = None;
                            return None;
                        }
                        RECT { left: tl.x, top: tl.y, right: br.x, bottom: br.y }
                    } else {
                        RECT::default()
                    };
                    self.fg_anchor_cache = Some(FgAnchorCache {
                        hwnd,
                        eligible,
                        client_rect: fg_client,
                        at: now,
                    });
                    (eligible, fg_client)
                }
            };
            if !eligible {
                return None;
            }
            anchor_bounds(self.display, fg_client)
        }
    }

    /// Relative physical mouse movement (for game mouse and Android `requestPointerCapture`).
    pub fn move_delta(&mut self, dx: i16, dy: i16) {
        if dx == 0 && dy == 0 {
            return;
        }
        self.refresh_virtual_desktop(false);
        let anchor = self.query_unclipped_foreground_anchor();
        if let Some((bounds, cx, cy)) = anchor {
            let mut p = POINT::default();
            if unsafe { GetCursorPos(&mut p) }.is_err()
                || p.x < bounds.left || p.x >= bounds.right
                || p.y < bounds.top || p.y >= bounds.bottom
            {
                unsafe { let _ = SetCursorPos(cx, cy); }
            }
        }
        send(&[mouse(dx as i32, dy as i32, 0, MOUSEEVENTF_MOVE)]);
        // Windowed 3D games that read Raw Input without ClipCursor let SendInput drift
        // the OS cursor outside the window; SetCursorPos recenter does not emit WM_INPUT.
        if let Some((_, cx, cy)) = anchor {
            unsafe { let _ = SetCursorPos(cx, cy); }
        }
    }

    pub fn button(&mut self, button: u8, down: bool) -> bool {
        // An ordinary left-button transition supersedes fallback pen ownership,
        // even on failure. The held-button ledger still retries cleanup.
        if button == 0 && matches!(self.pen_device, Some(None)) { self.pen_down = false; }
        let (flags, data) = match (button, down) {
            (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (0, false) => (MOUSEEVENTF_LEFTUP, 0),
            (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (1, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (3, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, XBUTTON1 as i32),
            (4, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, XBUTTON2 as i32),
            _ => return false,
        };
        let inserted = send(&[mouse(0, 0, data, flags)]);
        if inserted { self.buttons[button as usize] = down; }
        inserted
    }

    pub fn wheel(&self, delta: i16, horizontal: bool) {
        let flags = if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL };
        send(&[mouse(0, 0, delta as i32, flags)]);
    }

    pub fn key(&mut self, scan: u16, down: bool) {
        if down {
            self.keys.insert(scan);
        } else {
            self.keys.remove(&scan);
        }
        send(&[scan_key_input(scan, down, self.extra_info)]);
    }

    pub fn sync_lock_keys(&mut self, target: u8) {
        if crate::desktop::enabled() && crate::desktop::follow_cached(Duration::from_millis(100)).is_err() {
            return;
        }
        // The injection worker normally has no Windows message loop.
        // Create its input queue before asking Windows for toggle state.
        let mut msg = MSG::default();
        unsafe { let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE); }
        let changed = crate::keys::lock_keys() ^ target;
        let mut inputs = Vec::with_capacity(6);
        for &(bit, vk, scan) in &crate::keys::LOCK_KEYS {
            if changed & bit == 0 || self.keys.contains(&scan) || unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0 {
                continue;
            }
            inputs.extend([
                lock_key_input(vk, scan, true, self.extra_info),
                lock_key_input(vk, scan, false, self.extra_info),
            ]);
        }
        if !inputs.is_empty() {
            send(&inputs);
        }
    }

    /// Injects arbitrary UTF-8 text directly via `KEYEVENTF_UNICODE`.
    pub fn text(&mut self, text: &str) {
        for (i, line) in text.split('\n').enumerate() {
            if i != 0 {
                self.key(0x1C, true);
                self.key(0x1C, false);
            }
            unicode_batches(line, self.extra_info, |batch| { send(batch); });
        }
    }

    /// Types a lock-screen PIN or password using hardware scan codes with gentle pacing.
    /// Windows 10/11 LogonUI often ignores or drops batched `KEYEVENTF_UNICODE` input on
    /// the Winlogon desktop, whereas physical scan codes behave identically to a keyboard.
    pub fn type_unlock_secret(&mut self, text: &str) {
        let caps_on = (crate::keys::lock_keys() & 1) != 0;
        for ch in text.chars() {
            if let Some((scan, mut shift)) = ascii_to_us_scan(ch) {
                if ch.is_ascii_alphabetic() && caps_on {
                    shift = !shift;
                }
                if shift {
                    send(&[scan_key_input(0x2A, true, self.extra_info)]);
                }
                send(&[scan_key_input(scan, true, self.extra_info)]);
                std::thread::sleep(Duration::from_millis(8));
                send(&[scan_key_input(scan, false, self.extra_info)]);
                if shift {
                    send(&[scan_key_input(0x2A, false, self.extra_info)]);
                }
            } else {
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                unicode_batches(s, self.extra_info, |batch| { send(batch); });
            }
            std::thread::sleep(Duration::from_millis(18));
        }
    }

    /// Lets go of everything the viewer pressed (focus lost or disconnected).
    pub fn release_all(&mut self, reason: &str) {
        if self.touching() {
            self.cancel_touch(reason);
        } else {
            self.clear_touch(false);
        }
        if self.pen_down
            && let Some(Some(dev)) = self.pen_device
        {
            let (px, py) = self.pen_last_pos;
            let info = POINTER_TYPE_INFO {
                r#type: PT_PEN,
                Anonymous: POINTER_TYPE_INFO_0 {
                    penInfo: POINTER_PEN_INFO {
                        pointerInfo: POINTER_INFO {
                            pointerType: PT_PEN,
                            pointerId: 0,
                            pointerFlags: POINTER_FLAG_UP | POINTER_FLAG_CANCELED | POINTER_FLAG_PRIMARY,
                            ptPixelLocation: POINT { x: px, y: py },
                            ..Default::default()
                        },
                        penFlags: PEN_FLAG_NONE,
                        penMask: PEN_MASK_NONE,
                        ..Default::default()
                    },
                },
            };
            let _ = dev.inject(&[info]);
            self.pen_down = false;
        }
        for scan in std::mem::take(&mut self.keys) {
            self.key(scan, false);
            self.keys.remove(&scan);
        }
        self.pen_down = false;
        for b in 0..5u8 {
            if self.buttons[b as usize] {
                self.button(b, false);
            }
        }
    }

    /// Where the pointer is, as a stream position.
    pub fn cursor(&self) -> (u16, u16) {
        follow_desktop(false);
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_err() {
            follow_desktop(true);
            let _ = unsafe { GetCursorPos(&mut p) };
        }
        desktop_to_stream(&self.display, p.x, p.y)
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        self.release_all("drop");
        if let Some(Some(dev)) = self.pen_device.take() {
            unsafe { dev.destroy() };
        }
    }
}

/// Stream position (0..=65535 over `display`) to a desktop pixel.
pub(crate) fn stream_to_desktop(d: &RECT, x: u16, y: u16) -> (i32, i32) {
    let w = (d.right - d.left - 1).max(0) as i64;
    let h = (d.bottom - d.top - 1).max(0) as i64;
    (d.left + (x as i64 * w / 65535) as i32, d.top + (y as i64 * h / 65535) as i32)
}

/// Desktop pixel to stream position, clamped to `display`.
pub fn desktop_to_stream(d: &RECT, px: i32, py: i32) -> (u16, u16) {
    let w = (d.right - d.left - 1).max(1) as i64;
    let h = (d.bottom - d.top - 1).max(1) as i64;
    let x = ((px - d.left).clamp(0, w as i32) as i64 * 65535 / w) as u16;
    let y = ((py - d.top).clamp(0, h as i32) as i64 * 65535 / h) as u16;
    (x, y)
}

/// Desktop pixel to SendInput's absolute 0..=65535 over the virtual desktop `virt`.
fn desktop_to_absolute(virt: &RECT, px: i32, py: i32) -> (i32, i32) {
    let (vw, vh) = ((virt.right - virt.left).max(2) as i64, (virt.bottom - virt.top).max(2) as i64);
    let ax = (((px - virt.left) as i64 * 65536 + vw - 1) / vw).clamp(0, 65535) as i32;
    let ay = (((py - virt.top) as i64 * 65536 + vh - 1) / vh).clamp(0, 65535) as i32;
    (ax, ay)
}

/// Desktop pixel to `InjectSyntheticPointerInput` (`PT_PEN`) coordinates,
/// which Windows measures relative to the virtual screen top-left (`SM_XVIRTUALSCREEN`, `SM_YVIRTUALSCREEN`).
fn desktop_to_synthetic_pointer(virt: &RECT, px: i32, py: i32) -> (i32, i32) {
    let max_x = (virt.right - virt.left - 1).max(0);
    let max_y = (virt.bottom - virt.top - 1).max(0);
    ((px - virt.left).clamp(0, max_x), (py - virt.top).clamp(0, max_y))
}

fn is_cursor_clipped(c: RECT, virt: RECT) -> bool {
    c.left > virt.left || c.top > virt.top || c.right < virt.right || c.bottom < virt.bottom
}

fn is_anchor_eligible_class_u16(class_u16: &[u16]) -> bool {
    const EXCLUDED: [&[u8]; 4] = [
        b"Progman",
        b"WorkerW",
        b"Shell_TrayWnd",
        b"Shell_SecondaryTrayWnd",
    ];
    !EXCLUDED.iter().any(|name| {
        class_u16.len() == name.len()
            && class_u16.iter().zip(name.iter()).all(|(&w, &b)| w == u16::from(b))
    })
}

fn anchor_bounds(disp: RECT, fg_client: RECT) -> Option<(RECT, i32, i32)> {
    let left = fg_client.left.max(disp.left);
    let top = fg_client.top.max(disp.top);
    let right = fg_client.right.min(disp.right);
    let bottom = fg_client.bottom.min(disp.bottom);
    if right - left < 16 || bottom - top < 16 {
        return None;
    }
    let bounds = RECT { left, top, right, bottom };
    Some((bounds, left + (right - left) / 2, top + (bottom - top) / 2))
}

/// Returns the visible screen bounds and center of an unclipped foreground app window
/// on `disp`, so relative mouse injection cannot drift the host pointer outside it.
#[cfg(test)]
fn unclipped_foreground_anchor(
    disp: RECT,
    virt: RECT,
    clip: Option<RECT>,
    fg_client: RECT,
    class_name: &str,
) -> Option<(RECT, i32, i32)> {
    if matches!(
        class_name,
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    ) {
        return None;
    }
    if clip.is_some_and(|c| is_cursor_clipped(c, virt)) {
        return None;
    }
    anchor_bounds(disp, fg_client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unclipped_foreground_anchor_pins_only_unclipped_app_windows() {
        let disp = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let virt = disp;
        let win = RECT { left: 200, top: 100, right: 1200, bottom: 700 };
        assert_eq!(
            unclipped_foreground_anchor(disp, virt, Some(virt), win, "WindowedGame"),
            Some((win, 700, 400))
        );
        // Locked game already holds ClipCursor: leave it untouched.
        let lock = RECT { left: 699, top: 399, right: 700, bottom: 400 };
        assert_eq!(unclipped_foreground_anchor(disp, virt, Some(lock), win, "LockedGame"), None);
        // Desktop and taskbar must not be pinned.
        for cls in ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
            assert_eq!(unclipped_foreground_anchor(disp, virt, Some(virt), disp, cls), None);
        }
        // Partially off-screen window is clamped to the streamed display.
        let off = RECT { left: 1520, top: 100, right: 2320, bottom: 700 };
        assert_eq!(
            unclipped_foreground_anchor(disp, virt, None, off, "WindowedGame"),
            Some((RECT { left: 1520, top: 100, right: 1920, bottom: 700 }, 1720, 400))
        );
    }

    #[test]
    fn unsafe_touch_desktop_discards_contacts_until_a_fresh_down() {
        use crate::desktop::TouchDesktop::*;
        use crate::proto::TouchContact;
        for state in [
            Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_ACCESSDENIED)),
            Ok(Switched),
            Ok(NotDefault),
        ] {
            let mut inj = Injector::new(RECT { left: 0, top: 0, right: 100, bottom: 100 });
            inj.touch_slots[3] = Some(POINT { x: 20, y: 20 });
            inj.touch_commit_at = Some(Instant::now());
            inj.touch_heartbeat_at = Some(Instant::now());
            assert!(!inj.accept_touch_desktop(state));
            assert!(!inj.touching());
            assert!(inj.touch_flush_deadline().is_none());
            assert!(inj.accept_touch_desktop(Ok(Ready)));
            let frame = |phase| TouchFrame::new(vec![TouchContact { id: 3, phase, x: 10, y: 10 }]).unwrap();
            let mut out = [POINTER_TYPE_INFO::default(); MAX_TOUCH_CONTACTS];
            assert_eq!(prepare_touch(&inj.touch_slots, &frame(TouchPhase::Move), &inj.display, &inj.virt, &mut out),
                Err(("move_on_empty", 3)));
            assert_eq!(prepare_touch(&inj.touch_slots, &frame(TouchPhase::Up), &inj.display, &inj.virt, &mut out),
                Err(("up_on_empty", 3)));
            let next = prepare_touch(&inj.touch_slots, &frame(TouchPhase::Down), &inj.display, &inj.virt, &mut out).unwrap();
            assert!(next[3].is_some());
            assert!(unsafe { out[0].Anonymous.touchInfo.pointerInfo.pointerFlags }.contains(POINTER_FLAG_DOWN));
        }
    }

    #[test]
    fn high_rate_touch_logs_are_bounded_independently_by_stage() {
        let mut slots = [None; 3];
        let now = Instant::now();
        for stage in [TouchLog::Gate, TouchLog::Create, TouchLog::Inject] {
            assert!(touch_log_due(&mut slots[stage as usize], now));
        }
        for ms in 1..1000 {
            assert!(!touch_log_due(&mut slots[TouchLog::Gate as usize], now + Duration::from_millis(ms)));
            assert!(!touch_log_due(&mut slots[TouchLog::Inject as usize], now + Duration::from_millis(ms)));
        }
        assert!(touch_log_due(&mut slots[TouchLog::Gate as usize], now + Duration::from_secs(1)));
    }

    #[test]
    fn expired_touch_flush_drops_contacts_on_a_retired_target() {
        let mut inj = Injector::new(RECT { left: 0, top: 0, right: 100, bottom: 100 });
        inj.touch_slots[0] = Some(POINT { x: 20, y: 20 });
        inj.touch_commit_at = Some(Instant::now());
        inj.flush_touch_update(&|_| Some("touch_not_ready"));
        assert!(!inj.touching());
        assert!(inj.touch_flush_deadline().is_none());
    }

    #[test]
    fn touch_heartbeat_is_anchored_to_successful_frames_without_rearming_commit() {
        let mut inj = Injector::new(RECT::default());
        let start = Instant::now();
        let point = Some(POINT { x: 20, y: 20 });
        inj.touch_slots[0] = point;
        inj.touch_frame_submitted(start, true);
        let commit = start + TOUCH_COMMIT_DELAY;
        inj.touch_frame_submitted(start + Duration::from_millis(5), false);
        assert_eq!(inj.touch_flush_deadline(), Some(commit));
        inj.touch_frame_submitted(commit, false);
        assert_eq!(inj.touch_flush_deadline(), Some(commit + TOUCH_HEARTBEAT_INTERVAL));
        assert!(inj.touch_commit_at.is_none());

        let second_down = commit + Duration::from_millis(13);
        inj.touch_slots[1] = point;
        inj.touch_frame_submitted(second_down, false);
        assert!(inj.touch_commit_at.is_none());
        assert_eq!(inj.touch_flush_deadline(), Some(second_down + TOUCH_HEARTBEAT_INTERVAL));

        inj.touch_slots[0] = None;
        let partial_up = second_down + Duration::from_millis(13);
        inj.touch_frame_submitted(partial_up, false);
        assert_eq!(inj.touch_flush_deadline(), Some(partial_up + TOUCH_HEARTBEAT_INTERVAL));
        inj.touch_slots[1] = None;
        inj.touch_frame_submitted(partial_up + Duration::from_millis(13), false);
        assert!(inj.touch_flush_deadline().is_none());
    }

    #[test]
    fn pending_heartbeat_is_not_sent_early_and_due_heartbeat_drops_retired_target() {
        let mut inj = Injector::new(RECT::default());
        inj.touch_slots[0] = Some(POINT { x: 20, y: 20 });
        let future = Instant::now() + Duration::from_secs(60);
        inj.touch_heartbeat_at = Some(future);
        inj.flush_touch_update(&|_| panic!("checked target before deadline"));
        assert!(inj.touching());
        assert_eq!(inj.touch_flush_deadline(), Some(future));

        inj.touch_heartbeat_at = Some(Instant::now());
        inj.flush_touch_update(&|_| Some("touch_not_ready"));
        assert!(!inj.touching());
        assert!(inj.touch_commit_at.is_none());
        assert!(inj.touch_heartbeat_at.is_none());
    }

    #[test]
    fn failed_touch_update_clears_both_phases_and_rejects_followup_move() {
        for committing in [false, true] {
            let mut inj = Injector::new(RECT::default());
            inj.touch_slots[0] = Some(POINT { x: 20, y: 20 });
            inj.touch_frame_submitted(Instant::now(), committing);
            let err = windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL);
            assert!(!inj.touch_update_submitted(Err(err), "test_update"));
            assert!(!inj.touching());
            assert!(inj.touch_flush_deadline().is_none());
            let frame = TouchFrame::new(vec![crate::proto::TouchContact {
                id: 0, phase: TouchPhase::Move, x: 10, y: 10,
            }]).unwrap();
            let mut out = [POINTER_TYPE_INFO::default(); MAX_TOUCH_CONTACTS];
            assert_eq!(prepare_touch(&inj.touch_slots, &frame, &inj.display, &inj.virt, &mut out), Err(("move_on_empty", 0)));
        }
    }

    #[test]
    fn touch_keeps_ids_through_partial_lift_and_rejects_stale_streams() {
        use crate::proto::TouchContact;
        let c = |id, phase, x| TouchContact { id, phase, x, y: 0 };
        let make = |contacts| TouchFrame::new(contacts).unwrap();
        let empty = [None; MAX_TOUCH_CONTACTS];
        let display = RECT { left: -1920, top: 120, right: 0, bottom: 1200 };
        let virt = RECT { left: -1920, top: 0, right: 2560, bottom: 1440 };
        let mut out = [POINTER_TYPE_INFO::default(); MAX_TOUCH_CONTACTS];
        let down = make(vec![c(8, TouchPhase::Down, 0), c(2, TouchPhase::Down, u16::MAX)]);
        let held = prepare_touch(&empty, &down, &display, &virt, &mut out).unwrap();
        assert_eq!(held[8], Some(POINT { x: 0, y: 120 }));
        assert_eq!(held[2], Some(POINT { x: 1919, y: 120 }));
        let lift = make(vec![c(2, TouchPhase::Move, 300), c(8, TouchPhase::Up, u16::MAX)]);
        let one = prepare_touch(&held, &lift, &display, &virt, &mut out).unwrap();
        assert!(one[2].is_some() && one[8].is_none());
        let up = unsafe { out[1].Anonymous.touchInfo.pointerInfo };
        assert_eq!((up.pointerId, up.ptPixelLocation), (9, held[8].unwrap()));
        assert_eq!(up.pointerFlags, POINTER_FLAG_UP);
        let cancel = make(vec![c(2, TouchPhase::Cancel, 300)]);
        assert_eq!(prepare_touch(&one, &cancel, &display, &virt, &mut out), Ok(empty));
        assert!(unsafe { out[0].Anonymous.touchInfo.pointerInfo.pointerFlags }.contains(POINTER_FLAG_CANCELED | POINTER_FLAG_UP));
        assert_eq!(prepare_touch(&empty, &lift, &display, &virt, &mut out), Err(("move_on_empty", 2)));
        assert_eq!(prepare_touch(&held, &cancel, &display, &virt, &mut out), Err(("missing_active_slot", 8)));
        assert_eq!(prepare_touch(&held, &down, &display, &virt, &mut out), Err(("down_on_active", 8)));
        assert_eq!(prepare_touch(&empty, &cancel, &display, &virt, &mut out), Err(("cancel_on_empty", 2)));
        assert_eq!(prepare_touch(&empty, &make(vec![c(8, TouchPhase::Up, 0)]), &display, &virt, &mut out), Err(("up_on_empty", 8)));
    }

    #[test]
    fn pen_fallback_moves_synthesizes_down_and_releases_only_its_own_hold() {
        assert_eq!(pen_mouse_action(2, false, false), Some(MOUSEEVENTF_LEFTDOWN));
        assert_eq!(pen_mouse_action(1, false, false), Some(MOUSEEVENTF_LEFTDOWN));
        assert_eq!(pen_mouse_action(0, true, true), Some(MOUSEEVENTF_MOVE));
        assert_eq!(pen_mouse_action(2, true, true), Some(MOUSEEVENTF_MOVE));
        assert_eq!(pen_mouse_action(3, true, true), Some(MOUSEEVENTF_LEFTUP));
        assert_eq!(pen_mouse_action(4, true, true), Some(MOUSEEVENTF_LEFTUP));
        for phase in [1, 2, 3, 4] {
            // Ordinary mouse DOWN, including an ambiguous transition or refused
            // UP that left the button held, does not belong to the pen.
            assert_eq!(pen_mouse_action(phase, false, true), None);
        }
        // Failed DOWN, successful release and replay all leave no pen contact.
        assert_eq!(pen_mouse_action(3, false, false), None);
    }

    #[test]
    fn desktop_switch_allows_only_an_idle_clean_down_to_start_after_attach() {
        use crate::proto::TouchContact;
        let frame = |phases: &[TouchPhase]| TouchFrame::new(phases.iter().enumerate()
            .map(|(id, &phase)| TouchContact { id: id as u8, x: 17, y: 36, phase }).collect()).unwrap();
        let down = frame(&[TouchPhase::Down]);
        assert!(fresh_touch_down(&down, false));
        assert!(!fresh_touch_down(&down, true));
        assert!(fresh_touch_down(&frame(&[TouchPhase::Down, TouchPhase::Down]), false));
        for phases in [vec![], vec![TouchPhase::Move], vec![TouchPhase::Up], vec![TouchPhase::Cancel],
            vec![TouchPhase::Down, TouchPhase::Move]] {
            assert!(!fresh_touch_down(&frame(&phases), false));
        }
    }

    #[test]
    fn unicode_batches_keep_both_surrogates_after_31_ascii() {
        let mut batches = Vec::new();
        unicode_batches(&("a".repeat(31) + "😀"), 0, |batch| {
            batches.push(batch.iter().map(|i| unsafe { i.Anonymous.ki.wScan }).collect::<Vec<_>>());
        });
        assert_eq!(batches, [vec![b'a' as u16; 62], vec![0xd83d, 0xd83d, 0xde00, 0xde00]]);
    }

    #[test]
    fn keyboard_inputs_carry_configured_extra_info() {
        let tag = crate::keys::inject_tag("A", &[1; 32]);
        for (inj, expected) in [
            (Injector::new(RECT::default()), 0),
            (Injector::new(RECT::default()).with_extra_info(tag), tag),
        ] {
            for down in [true, false] {
                for input in [
                    scan_key_input(0x1E, down, inj.extra_info),
                    scan_key_input(0xE045, down, inj.extra_info),
                    lock_key_input(VK_NUMLOCK, 0xE045, down, inj.extra_info),
                ] {
                    assert_eq!(unsafe { input.Anonymous.ki.dwExtraInfo }, expected);
                }
            }
            for (i, input) in unicode_key_inputs(0x4E2D, inj.extra_info).into_iter().enumerate() {
                let key = unsafe { input.Anonymous.ki };
                assert_eq!(key.wScan, 0x4E2D);
                assert!(key.dwFlags.contains(KEYEVENTF_UNICODE));
                assert_eq!(key.dwFlags.contains(KEYEVENTF_KEYUP), i == 1);
                assert_eq!(key.dwExtraInfo, expected);
            }
        }
    }

    #[test]
    fn num_lock_injection_uses_virtual_key_without_rewriting_other_scans() {
        for down in [true, false] {
            let num = unsafe { scan_key_input(0xE045, down, 0).Anonymous.ki };
            assert_eq!(num.wVk, VK_NUMLOCK);
            assert_eq!(num.wScan, 0x45);
            assert!(!num.dwFlags.contains(KEYEVENTF_SCANCODE));
            assert!(num.dwFlags.contains(KEYEVENTF_EXTENDEDKEY));
            assert_eq!(num.dwFlags.contains(KEYEVENTF_KEYUP), !down);
            let pause = unsafe { scan_key_input(0x0045, down, 0).Anonymous.ki };
            assert!(pause.dwFlags.contains(KEYEVENTF_SCANCODE));
            assert!(!pause.dwFlags.contains(KEYEVENTF_EXTENDEDKEY));
            let arrow = unsafe { scan_key_input(0xE04B, down, 0).Anonymous.ki };
            assert!(arrow.dwFlags.contains(KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY));
        }
    }

    fn windows_pixel(virt: &RECT, ax: i32, ay: i32) -> (i32, i32) {
        let (vw, vh) = ((virt.right - virt.left) as i64, (virt.bottom - virt.top) as i64);
        (virt.left + (ax as i64 * vw / 65536) as i32, virt.top + (ay as i64 * vh / 65536) as i32)
    }

    #[test]
    fn maps_onto_a_display_left_of_and_above_the_primary() {
        let left = RECT { left: -1080, top: -300, right: 0, bottom: 1620 };
        let primary = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let virt = RECT { left: -1080, top: -300, right: 2560, bottom: 1620 };
        for (d, corners) in [
            (&left, [(-1080, -300), (-1, 1619)]),
            (&primary, [(0, 0), (2559, 1439)]),
        ] {
            assert_eq!(stream_to_desktop(d, 0, 0), corners[0]);
            assert_eq!(stream_to_desktop(d, 65535, 65535), corners[1]);
            for (x, y) in [(0u16, 0u16), (32768, 100), (65535, 65535), (12345, 54321)] {
                let (px, py) = stream_to_desktop(d, x, y);
                assert!(px >= d.left && px < d.right && py >= d.top && py < d.bottom);
                let (ax, ay) = desktop_to_absolute(&virt, px, py);
                assert_eq!(windows_pixel(&virt, ax, ay), (px, py), "stream ({x}, {y}) on {d:?}");
                let (sx, sy) = desktop_to_stream(d, px, py);
                assert!((sx as i32 - x as i32).abs() <= 65535 / (d.right - d.left - 1) + 1);
                assert!((sy as i32 - y as i32).abs() <= 65535 / (d.bottom - d.top - 1) + 1);
            }
        }
        assert_eq!(desktop_to_stream(&primary, -500, 700).0, 0);
        assert_eq!(desktop_to_stream(&left, 100, 2000), (65535, 65535));
    }

    #[test]
    fn every_pixel_of_a_wide_virtual_desktop_is_reachable() {
        let virt = RECT { left: -1920, top: 0, right: 3840, bottom: 1080 };
        for px in (-1920..3840).step_by(7).chain([3839]) {
            let (ax, _) = desktop_to_absolute(&virt, px, 0);
            assert_eq!(windows_pixel(&virt, ax, 0).0, px);
        }
    }

    #[test]
    fn synthetic_pointer_subtracts_negative_virtual_screen_origin() {
        // Exact layout of multi-monitor desktop with rotated DISPLAY2 above primary + ZakoVDD DISPLAY5
        let virt = RECT { left: 0, top: -666, right: 6412, bottom: 1894 };
        // DISPLAY1 (0, 0) 2560x1440
        assert_eq!(desktop_to_synthetic_pointer(&virt, 700, 900), (700, 1566));
        assert_eq!(desktop_to_synthetic_pointer(&virt, 0, 0), (0, 666));
        // DISPLAY2 (2560, -666) 1440x2560
        assert_eq!(desktop_to_synthetic_pointer(&virt, 3200, -200), (3200, 466));
        assert_eq!(desktop_to_synthetic_pointer(&virt, 2560, -666), (2560, 0));
        // DISPLAY5 ZakoVDD (4000, 0) 2412x1080
        assert_eq!(desktop_to_synthetic_pointer(&virt, 5206, 540), (5206, 1206));
        // Negative X monitor layout
        let virt_neg_x = RECT { left: -1920, top: -200, right: 2560, bottom: 1440 };
        assert_eq!(desktop_to_synthetic_pointer(&virt_neg_x, -1500, 300), (420, 500));
    }
}
