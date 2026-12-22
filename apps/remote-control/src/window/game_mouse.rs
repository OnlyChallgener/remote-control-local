//! Opt-in foreground mouse capture. All OS ownership lives on the viewer's UI thread.
use super::*;
use crate::{hotkeys::Action, i18n::{is_en, tr}};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIDEV_REMOVE, RIM_TYPEMOUSE, RegisterRawInputDevices,
};

// Windows has one raw mouse registration per process, not per UI thread.
static RAW_MOUSE_OWNER: Mutex<isize> = Mutex::new(0);

pub(super) const TIMER: usize = 0x524d;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AutoAction {
    #[default]
    None,
    StartAuto,
    Stop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AutoState {
    remote_want: bool,
    auto_suppressed: bool,
    manual: bool,
    rearm_on_click: bool,
}

impl AutoState {
    const DEFAULT: Self = Self { remote_want: false, auto_suppressed: false, manual: false, rearm_on_click: false };

    fn on_remote(&mut self, want: bool, is_active: bool) -> AutoAction {
        if want {
            self.remote_want = true;
            if self.should_sync_auto(is_active) {
                AutoAction::StartAuto
            } else {
                AutoAction::None
            }
        } else {
            self.remote_want = false;
            self.auto_suppressed = false;
            if is_active && !self.manual {
                AutoAction::Stop
            } else {
                AutoAction::None
            }
        }
    }

    fn on_manual_start(&mut self, is_active: bool) {
        self.rearm_on_click = false;
        self.auto_suppressed = false;
        if is_active {
            self.manual = true;
        }
    }

    fn on_manual_release(&mut self, release_input: bool, is_active: bool) {
        self.rearm_on_click = release_input && (is_active || self.remote_want || self.rearm_on_click);
        if self.remote_want {
            self.auto_suppressed = true;
        }
    }

    fn take_rearm(&mut self) -> bool {
        if !self.rearm_on_click { return false; }
        self.rearm_on_click = false;
        self.auto_suppressed = false;
        true
    }

    fn on_stop(&mut self) {
        self.manual = false;
    }

    fn on_reset(&mut self) {
        *self = Self::DEFAULT;
    }

    fn should_sync_auto(&self, is_active: bool) -> bool {
        self.remote_want && !self.auto_suppressed && !self.rearm_on_click && !is_active
    }
}

pub(crate) struct GameMouseUi {
    lock: Cell<Option<RECT>>,
    buttons: Cell<u8>,
    // A physical Up can arrive after focus/keyboard capture has been reset.
    released_buttons: Cell<u8>,
    motion: Cell<Motion>,
    auto: Cell<AutoState>,
    esc: Cell<EscHold>,
    /// An automatic start (the host's game hid its cursor) told how to leave once.
    auto_notice_shown: Cell<bool>,
    /// Persistent banner shown while game mouse is manually off but the host game still locks the cursor.
    lock_notice_shown: Cell<bool>,
}

impl GameMouseUi {
    pub(crate) fn new() -> Self {
        Self {
            lock: Cell::new(None),
            buttons: Cell::new(0),
            released_buttons: Cell::new(0),
            motion: Cell::new(Motion::EMPTY),
            auto: Cell::new(AutoState::DEFAULT),
            esc: Cell::new(EscHold { since: None, fired: false }),
            auto_notice_shown: Cell::new(false),
            lock_notice_shown: Cell::new(false),
        }
    }
}

/// From the keyboard hook: an Esc event. True when Esc has been held long
/// enough to leave game mouse.
pub(super) fn esc_held(down: bool, time: u32) -> bool {
    let native_ctx = crate::window::ui_ctx();
    // Only a press while game mouse is on counts (not one held as it started).
    if !active() {
        native_ctx.game.esc.set(EscHold::default());
        return false;
    }
    {
        let mut s = native_ctx.game.esc.get();
        let fired = s.on_esc(down, time);
        native_ctx.game.esc.set(s);
        fired
    }
}

pub(super) fn active() -> bool {
    let win = crate::window::current_instance(); win.game.mode.load(Ordering::Acquire) & 1 != 0 }

/// How long the notice "game mouse is on, here is how to leave" stays up.
const NOTICE_SHOWN: Duration = Duration::from_secs(5);
/// Holding Esc this long (ms) leaves game mouse even with shortcuts disabled.
/// Esc itself still goes to the host as always.
const ESC_HOLD_MS: u32 = 1000;

/// The title and capture notice follow the current profile, including disabled bindings.
pub(super) fn how_to_leave() -> String {
    let keys = viewer_hotkeys();
    let mut steps = Vec::new();
    if let Some(key) = keys.get(Action::GameMouse) {
        steps.push(if is_en() { format!("{key} to toggle") } else { format!("{key} 切换") });
    }
    if let Some(key) = keys.get(Action::Release) {
        steps.push(if is_en() { format!("{key} to release") } else { format!("{key} 释放键鼠") });
    }
    steps.push(tr("长按 Esc 退出", "Hold Esc to leave").to_owned());
    steps.join(" · ")
}

/// Longest wait (ms) for the next auto-repeated Esc while it is held: the
/// first repeat comes after the keyboard delay (up to 1 s in Windows' settings).
/// A longer gap means a key-up was missed and this is a new press.
const ESC_REPEAT_GAP_MS: u32 = 1500;

/// Esc held down: auto-repeated presses come until it is let go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct EscHold {
    /// When it went down and when it last came (the hook's milliseconds).
    since: Option<(u32, u32)>,
    /// This press already ended game mouse.
    fired: bool,
}

impl EscHold {
    /// An Esc event at `time`; true when it is the one that has held Esc long enough.
    fn on_esc(&mut self, down: bool, time: u32) -> bool {
        if !down {
            *self = Self::default();
            return false;
        }
        let since = match self.since {
            Some((since, last)) if time.wrapping_sub(last) <= ESC_REPEAT_GAP_MS => since,
            _ => {
                self.fired = false;
                time
            }
        };
        self.since = Some((since, time));
        if self.fired || time.wrapping_sub(since) < ESC_HOLD_MS {
            return false;
        }
        self.fired = true;
        true
    }
}

fn set_active(on: bool) {
    let win = crate::window::current_instance();
    if let Some(s) = win.state.get() {
        win.game.mode.store((s.ctrl.elapsed_ms() << 1) | u64::from(on), Ordering::Release);
    }
}

/// Discard queued motion from the previous capture and stale game turns, not buttons/keys.
pub(crate) fn accepts_motion(relative: bool, tick: Option<u32>, now: u64) -> bool {
    let win = crate::window::current_instance();
    (!relative || win.game.connected.load(Ordering::Acquire)) && permits(win.game.mode.load(Ordering::Acquire), relative, tick, now)
}

fn permits(mode: u64, relative: bool, tick: Option<u32>, now: u64) -> bool {
    if relative != (mode & 1 != 0) { return false; }
    let Some(tick) = tick else { return !relative };
    let age = (now as u32).wrapping_sub(tick) as u64;
    age <= now.saturating_sub(mode >> 1) && (!relative || age < 250)
}

pub(crate) fn connected(on: bool) {
    let win = crate::window::current_instance();
    win.game.connected.store(on, Ordering::Release);
    if on { replay_hint(); } else { begin_hint_stream(); }
}

// The control reader can receive the only "on" edge before our window or first frame exists.
// Keep the latest intent for this reader only; reconnects must never replay the old game's hint.
#[derive(Default)]
// Suppression is captured at receipt time: an old queued off/on must not unlock a manual release.
struct Hint { stream: u32, want: bool, suppressed: bool }

impl Hint {
    fn next(&mut self) -> u32 {
        self.stream = self.stream.wrapping_add(1);
        self.want = false;
        self.suppressed = false;
        self.stream
    }
    fn update(&mut self, stream: u32, want: bool) -> bool {
        if self.stream != stream { return false; }
        self.want = want;
        if !want { self.suppressed = false; }
        true
    }
    fn current(&self, stream: u32, want: bool) -> Option<bool> {
        (self.stream == stream && self.want == want).then_some(self.suppressed)
    }
}
fn post(action: usize, stream: u32) {
    let owner = hwnd();
    if !owner.is_invalid() {
        unsafe { let _ = PostMessageW(Some(owner), WM_APP_GAME_MOUSE, WPARAM(action), LPARAM(stream as isize)); }
    }
}
pub(crate) fn begin_hint_stream() -> u32 {
    let win = crate::window::current_instance();
    let mut hint = win.game.hint.lock().unwrap();
    let stream = hint.next();
    post(0, stream);
    stream
}
pub(crate) fn remote_hint(stream: u32, want: bool) {
    let win = crate::window::current_instance();
    let mut hint = win.game.hint.lock().unwrap();
    if hint.update(stream, want) { post(if want { 2 } else { 3 }, stream); }
}
pub(super) fn replay_hint() {
    let win = crate::window::current_instance();
    let hint = win.game.hint.lock().unwrap();
    if hint.want { post(2, hint.stream); }
}
pub(super) fn apply_hint(stream: u32, want: bool) {
    let win = crate::window::current_instance();
    let suppressed = win.game.hint.lock().unwrap().current(stream, want);
    if let Some(suppressed) = suppressed { set_remote(want, suppressed); }
}
pub(super) fn request_stop() {
    let win = crate::window::current_instance();
    let owner = hwnd();
    let on_ui = !owner.is_invalid() && unsafe {
        GetWindowThreadProcessId(owner, None) == windows::Win32::System::Threading::GetCurrentThreadId()
    };
    let mut hint = win.game.hint.lock().unwrap();
    hint.want = false;
    hint.suppressed = false;
    if on_ui {
        drop(hint); // Releasing capture can reenter the window procedure.
        reset("session/display reset");
    } else {
        post(0, hint.stream);
    }
}

fn register(target: Option<HWND>) -> windows::core::Result<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: 1, usUsage: 2, // generic desktop / mouse; foreground only, keep legacy buttons and wheel
        dwFlags: if target.is_some() { Default::default() } else { RIDEV_REMOVE },
        hwndTarget: target.unwrap_or_default(),
    };
    unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }
}

pub(super) fn start_manual(from_menu: bool) {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    // The no-activate popup has closed by the time this message reaches the viewer.
    if from_menu {
        unsafe { let _ = SetForegroundWindow(hwnd()); }
    }
    if unsafe { GetForegroundWindow() } != hwnd() || !super::input() {
        start_failed();
        return;
    }
    if !captured() { super::capture(); }
    win.game.hint.lock().unwrap().suppressed = false;
    let mut s = native_ctx.game.auto.get();
    s.on_manual_start(active());
    native_ctx.game.auto.set(s);
    if !start_with(true) {
        start_failed();
        return;
    }
    let title = if from_menu && viewer_hotkeys().get(Action::GameMouse).is_some() {
        tr("游戏鼠标已开启，窗口化 3D 游戏推荐用快捷键原地切换", "Game mouse on. Use the shortcut in windowed 3D games.")
    } else {
        tr("游戏鼠标已开启", "Game mouse is on")
    };
    super::notice::show(title, &how_to_leave(), NOTICE_SHOWN);
}

fn start_failed() {
    super::notice::show(
        tr("游戏鼠标未开启", "Game mouse could not start"),
        tr("请确认可控制远端，点击画面聚焦后重试", "Check control access, click the picture and retry."),
        NOTICE_SHOWN,
    );
}

fn start_auto() {
    let win = crate::window::current_instance();
    let allowed = { let h = win.game.hint.lock().unwrap(); h.want && !h.suppressed };
    if allowed { start_with(false); }
}

fn set_remote(want: bool, suppressed: bool) {
    let native_ctx = crate::window::ui_ctx();
    let action = {
        let mut s = native_ctx.game.auto.get();
        s.auto_suppressed = suppressed;
        let act = s.on_remote(want, active());
        native_ctx.game.auto.set(s);
        act
    };
    if !want {
        hide_lock_notice();
    }
    match action {
        AutoAction::None => {}
        AutoAction::StartAuto => start_auto(),
        AutoAction::Stop => end_capture(false, "host hint off"),
    }
}

fn remote_lock_notice_line() -> String {
    match viewer_hotkeys().get(Action::GameMouse) {
        Some(key) => {
            if is_en() {
                format!("Remote game still locks the mouse: press Esc / Alt+Tab to unlock, or {key} to return.")
            } else {
                format!("远端游戏仍锁定鼠标：按游戏 Esc / Alt+Tab 解锁，或按 {key} 回到游戏")
            }
        }
        None => tr(
            "远端游戏仍锁定鼠标：按游戏 Esc / Alt+Tab 解锁，或从菜单开启游戏鼠标",
            "Remote game still locks the mouse: press Esc / Alt+Tab to unlock, or re-enable Game mouse from the menu.",
        )
        .to_owned(),
    }
}

fn show_lock_notice() {
    let native_ctx = crate::window::ui_ctx();
    native_ctx.game.lock_notice_shown.set(true);
    super::notice::show_persistent(tr("游戏鼠标已关闭", "Game mouse is off"), &remote_lock_notice_line());
}

pub(super) fn hide_lock_notice() {
    let native_ctx = crate::window::ui_ctx();
    if native_ctx.game.lock_notice_shown.replace(false) {
        super::notice::hide();
    }
}

pub(super) fn sync_lock_notice() {
    let win = crate::window::current_instance();
    let visible = !active()
        && captured()
        && win.game.connected.load(Ordering::Acquire)
        && !no_display()
        && !super::boss_hidden()
        && show_arrow_after_manual_off()
        && unsafe {
            let h = hwnd();
            !h.is_invalid()
                && GetForegroundWindow() == h
                && !IsIconic(h).as_bool()
                && IsWindowVisible(h).as_bool()
        };
    if visible {
        show_lock_notice();
    } else {
        hide_lock_notice();
    }
}

/// Only Release hands control to the local PC until the next picture click.
/// A toggle-off, long Esc or hidden session must not arm a future capture.
pub(super) fn manual_release(release_input: bool) {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    let was_active = active();
    let remote_locked = {
        let mut s = native_ctx.game.auto.get();
        let mut hint = win.game.hint.lock().unwrap();
        hint.suppressed = hint.want;
        s.remote_want |= hint.want;
        s.on_manual_release(release_input, was_active);
        native_ctx.game.auto.set(s);
        hint.want
    };
    stop("manual release");
    if show_remote_lock_notice(was_active, remote_locked, release_input, super::boss_hidden()) {
        show_lock_notice();
    } else {
        hide_lock_notice();
    }
}

fn show_remote_lock_notice(was_active: bool, remote_locked: bool, release_input: bool, boss_hidden: bool) -> bool {
    was_active && remote_locked && !release_input && !boss_hidden
}

pub(super) fn show_arrow_after_manual_off() -> bool {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    let state = native_ctx.game.auto.get();
    state.auto_suppressed && !state.rearm_on_click && win.game.hint.lock().unwrap().want
}

pub(super) fn rearm_on_click() -> bool {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    let mut state = native_ctx.game.auto.get();
    if !state.take_rearm() { return false; }
    native_ctx.game.auto.set(state);
    let want = {
        let mut hint = win.game.hint.lock().unwrap();
        hint.suppressed = false;
        hint.want
    };
    let pic = picture();
    if !pic.is_invalid() && unsafe { GetFocus() } != pic {
        unsafe { let _ = SetFocus(Some(pic)); }
    }
    // With a live host hint, keep following it (Esc opening a game menu should release).
    // Windowed games without a hint need an explicit start instead.
    if !start_with(!want) {
        start_failed();
        return false;
    }
    if !want {
        super::notice::show(tr("游戏鼠标已开启", "Game mouse is on"), &how_to_leave(), NOTICE_SHOWN);
    }
    true
}

pub(super) fn reset(reason: &'static str) {
    let native_ctx = crate::window::ui_ctx();
    let mut s = native_ctx.game.auto.get();
    s.on_reset();
    native_ctx.game.auto.set(s);
    stop(reason);
    hide_lock_notice();
}

pub(super) fn sync_auto() {
    let native_ctx = crate::window::ui_ctx();
    if native_ctx.game.auto.get().should_sync_auto(active()) {
        start_auto();
    }
}

fn start_with(manual: bool) -> bool {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    if active() { return true; }
    let pic = picture();
    if !win.game.connected.load(Ordering::Acquire) || !captured() || no_display()
        || !win.has_frame.load(Ordering::Acquire) || crate::toolbar::has_popup()
        || crate::toolbar::has_modal_popup()
        || unsafe { GetForegroundWindow() } != hwnd() || pic.is_invalid()
    { return false; }
    unsafe {
        // Only explicit user actions can move keyboard focus into the picture.
        if manual && GetFocus() != pic { let _ = SetFocus(Some(pic)); }
        if GetFocus() != pic { return false; }
        if !manual {
            // Foreground keyboard focus is not pointer consent: it may be on a
            // toolbar, another monitor, or another app that the user hasn't clicked.
            let mut p = POINT::default();
            if GetCursorPos(&mut p).is_err() || WindowFromPoint(p) != pic
                || !super::input::screen_point_in_picture(pic, p)
            { return false; }
        }
        // SetFocus can synchronously trigger WM_SETFOCUS -> sync_auto.
        if active() {
            if manual {
                let mut s = native_ctx.game.auto.get();
                s.on_manual_start(true);
                native_ctx.game.auto.set(s);
            }
            return true;
        }
        let mut r = RECT::default();
        if GetWindowRect(pic, &mut r).is_err() || r.right - r.left < 8 || r.bottom - r.top < 8 { return false; }
        let x = r.left + (r.right - r.left) / 2;
        let y = r.top + (r.bottom - r.top) / 2;
        let anchor = RECT { left: x, top: y, right: x + 1, bottom: y + 1 };
        // Never trap the pointer if registration fails; never recenter it per event.
        let mut owner = RAW_MOUSE_OWNER.lock().unwrap();
        if GetForegroundWindow() != hwnd() || GetFocus() != pic { return false; }
        if let Err(e) = register(Some(pic)) { log!("game mouse: raw input unavailable: {e}"); return false; }
        if let Err(e) = ClipCursor(Some(&anchor)) {
            if let Err(err) = register(None) { log!("game mouse: raw input rollback: {err}"); }
            *owner = 0;
            log!("game mouse: cursor confinement unavailable: {e}"); return false;
        }
        *owner = pic.0 as isize;
        drop(owner);
        let mut applied = anchor;
        let _ = GetClipCursor(&mut applied);
        native_ctx.game.lock.set(Some(applied));
        {
            let mut s = native_ctx.game.auto.get();
            s.manual = manual;
            if manual {
                s.auto_suppressed = false;
            }
            native_ctx.game.auto.set(s);
        }
        set_active(true);
        SetCursor(None);
    }
    hide_lock_notice();
    set_host_cursor(None);
    log!("game mouse: started ({})", if manual { "manual" } else { "auto" });
    show_title(hwnd());
    // The pointer is gone now; say how to get it back (an automatic start, once a session).
    if !manual && !native_ctx.game.auto_notice_shown.replace(true) {
        super::notice::show(tr("游戏鼠标已开启", "Game mouse is on"), &how_to_leave(), NOTICE_SHOWN);
    }
    true
}

pub(super) fn stop(reason: &'static str) { end_capture(true, reason); }

fn end_capture(release_buttons: bool, reason: &'static str) {
    let native_ctx = crate::window::ui_ctx();
    let mut s = native_ctx.game.auto.get();
    s.on_stop();
    native_ctx.game.auto.set(s);
    // Focus, capture, popup and session resets also end ordinary absolute ownership.
    invalidate_absolute_position();
    let Some(ours) = native_ctx.game.lock.take() else { return };
    set_active(false);
    native_ctx.game.lock_notice_shown.set(false);
    super::notice::hide();
    // A press that was going on belongs to this capture, not the next one.
    native_ctx.game.esc.set(EscHold::default());
    unsafe {
        // Don't undo a *different* app's clip after it has taken foreground.
        let mut owner = RAW_MOUSE_OWNER.lock().unwrap();
        if *owner == picture().0 as isize {
            let mut current = RECT::default();
            let release = match GetClipCursor(&mut current) {
                Ok(()) => current == ours,
                Err(_) => GetForegroundWindow() == hwnd(),
            };
            if release { let _ = ClipCursor(None); }
            if let Err(e) = register(None) { log!("game mouse: raw input unregister: {e}"); }
            *owner = 0;
        }
        drop(owner);
    }
    native_ctx.game.motion.set(Motion::EMPTY);
    if release_buttons {
        let held = native_ctx.game.buttons.replace(0);
        native_ctx.game.released_buttons.set(native_ctx.game.released_buttons.get() | held);
        for button in 0..5 {
            if held & (1 << button) != 0 { send(Msg::MouseButton { button, down: false }); }
        }
    } else if native_ctx.game.buttons.get() != 0 && super::active() {
        // Switching to desktop mode mid-drag is not a physical button release.
        unsafe { SetCapture(picture()); }
    }
    show_title(hwnd());
    refresh_cursor(picture());
    log!("game mouse: stopped ({reason})");
}

pub(super) fn stale_button_up(bit: u8, down: bool) -> bool {
    let native_ctx = crate::window::ui_ctx();
    skip_button_up(&native_ctx.game.released_buttons, bit, down)
}

// One pressed set across both modes: a desktop RMB-down may itself cause a game
// to hide the cursor. The matching Up then arrives as relative input.
pub(super) fn record_sent(msg: &Msg) {
    let native_ctx = crate::window::ui_ctx();
    match *msg {
        Msg::MouseButton { button, down } if button < 5 => {
            let bit = 1u8 << button;
            native_ctx.game.buttons.set(if down { native_ctx.game.buttons.get() | bit } else { native_ctx.game.buttons.get() & !bit });
        }
        Msg::ReleaseAll => native_ctx.game.buttons.set(0),
        _ => {}
    }
}
fn button_changed(button: u8, down: bool) -> bool {
    let native_ctx = crate::window::ui_ctx();
    (native_ctx.game.buttons.get() & (1 << button) != 0) != down
}
pub(super) fn button(button: u8, down: bool) {
    if button_changed(button, down) { send(Msg::MouseButton { button, down }); }
}

#[derive(Clone, Copy)]
struct Motion {
    dx: i16, dy: i16,
}
impl Motion {
    const EMPTY: Self = Self { dx: 0, dy: 0 };
    #[allow(dead_code)]
    fn add(&mut self, x: i16, y: i16) -> bool {
        let (Some(dx), Some(dy)) = (self.dx.checked_add(x), self.dy.checked_add(y)) else { return false };
        (self.dx, self.dy) = (dx, dy);
        true
    }
}

/// Flushes any buffered relative motion before clicks, wheels, or keys.
/// Raw mouse deltas are now sent directly on `WM_INPUT` without `SetTimer`.
pub(super) fn flush() {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    let m = native_ctx.game.motion.get();
    if (m.dx, m.dy) != (0, 0) {
        native_ctx.game.motion.set(Motion::EMPTY);
        if win.game.connected.load(Ordering::Acquire) && super::active() && let Some(s) = win.state.get() {
            let _ = s.ctrl.send(Msg::MouseDelta { dx: m.dx, dy: m.dy });
        }
    }
}

pub(super) fn raw(lp: LPARAM) {
    let win = crate::window::current_instance();
    if !active() || !win.game.connected.load(Ordering::Acquire) || !super::active() { return; }
    let mut r = RAWINPUT::default();
    let mut n = size_of::<RAWINPUT>() as u32;
    let m = unsafe {
        if GetRawInputData(HRAWINPUT(lp.0 as _), RID_INPUT, Some((&raw mut r).cast()), &mut n,
            size_of::<RAWINPUTHEADER>() as u32) != size_of::<RAWINPUT>() as u32 || r.header.dwType != RIM_TYPEMOUSE.0
        { return; }
        r.data.mouse
    };
    if m.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0 != 0 { return; } // digitizer, not a relative mouse
    let cap = |x: i32| x.clamp(i16::MIN as _, i16::MAX as _) as i16;
    let (x, y) = (cap(m.lLastX), cap(m.lLastY));
    if (x, y) == (0, 0) { return; }
    if let Some(s) = win.state.get() {
        let _ = s.ctrl.send(Msg::MouseDelta { dx: x, dy: y });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holding_esc_leaves_game_mouse_once_per_press() {
        let mut e = EscHold::default();
        assert!(!e.on_esc(true, 5000));
        // Auto-repeat while held; a quick tap never gets there.
        assert!(!e.on_esc(true, 5500));
        assert!(e.on_esc(true, 6000));
        assert!(!e.on_esc(true, 6100));
        assert!(!e.on_esc(false, 6200));
        assert!(!e.on_esc(true, 9000));
        assert!(!e.on_esc(false, 9100));
        assert!(!e.on_esc(true, 9200));
        // Its key-up was missed (focus went elsewhere): a later tap is a new press.
        let mut e = EscHold::default();
        assert!(!e.on_esc(true, 20_000));
        assert!(!e.on_esc(true, 30_000));
        assert!(!e.on_esc(true, 30_400));
        assert!(e.on_esc(true, 31_000));
        // The slowest keyboard delay: the first repeat a second after the press.
        let mut e = EscHold::default();
        assert!(!e.on_esc(true, 40_000));
        assert!(e.on_esc(true, 41_000));
        // The hook's clock wraps.
        let mut e = EscHold::default();
        assert!(!e.on_esc(true, u32::MAX - 100));
        assert!(e.on_esc(true, 900));
    }

    #[test]
    fn game_mouse_absolute_press_has_relative_release() {
        let native_ctx = crate::window::ui_ctx();
        record_sent(&Msg::ReleaseAll);
        native_ctx.input.skip_up.set(2); // recapture click lost its Up outside the picture
        assert!(!skip_button_up(&native_ctx.input.skip_up, 2, true)); // this Down starts a new gesture
        assert!(!skip_button_up(&native_ctx.input.skip_up, 2, false));
        record_sent(&Msg::MouseButton { button: 1, down: true }); // absolute: hold to look
        assert!(button_changed(1, false)); // release after auto-capture
        record_sent(&Msg::MouseButton { button: 1, down: false });
        assert!(!button_changed(1, false));
    }

    #[test]
    fn game_mouse_stale_off_does_not_stop_capture_or_rearm_manual_release() {
        let mut h = Hint::default();
        let stream = h.next();
        h.update(stream, true);
        h.update(stream, false);
        h.update(stream, true); // all three edges queued before UI dispatch
        assert_eq!(h.current(stream, false), None);
        assert_eq!(h.current(stream, true), Some(false));
        h.suppressed = h.want; // user releases before those queued events are handled
        assert_eq!(h.current(stream, false), None);
        assert_eq!(h.current(stream, true), Some(true));
        h.update(stream, false);
        h.update(stream, true);
        assert_eq!(h.current(stream, true), Some(false)); // a genuinely new capture is allowed
    }

    #[test]
    fn game_mouse_early_hint_belongs_to_its_reader() {
        let mut h = Hint::default();
        let first = h.next();
        assert!(h.update(first, true)); // before HWND/first present
        assert!(h.want);
        let next = h.next();
        assert!(!h.want);
        assert!(!h.update(first, true));
        assert!(h.update(next, true));
        assert!(h.update(next, false));
        assert!(!h.want); // release before first frame must not capture
    }

    #[test]
    fn game_mouse_accumulates_both_axes_without_partial_overflow() {
        let mut p = Motion::EMPTY;
        assert!(p.add(-1200, 32000));
        assert!(p.add(2200, -100));
        assert!(!p.add(7, 1000));
        assert_eq!((p.dx, p.dy), (1000, 31900));
        assert!(p.add(-1000, -31900));
        assert_eq!((p.dx, p.dy), (0, 0));
    }

    #[test]
    fn only_active_manual_off_with_a_live_hint_shows_remote_lock_notice() {
        assert!(show_remote_lock_notice(true, true, false, false));
        assert!(!show_remote_lock_notice(false, true, false, false));
        assert!(!show_remote_lock_notice(true, false, false, false));
        assert!(!show_remote_lock_notice(true, true, true, false));
        assert!(!show_remote_lock_notice(true, true, false, true));
    }

    #[test]
    fn game_mouse_drops_old_motion_after_capture_release_and_reentry() {
        let mode = |ms: u64, on: bool| (ms << 1) | u64::from(on);
        assert!(permits(0, false, Some(10), 12));
        assert!(!permits(mode(20, true), false, Some(19), 26)); // paced desktop move
        assert!(permits(mode(20, true), true, Some(25), 26));
        assert!(!permits(mode(20, true), true, Some(25), 300)); // blocked network write
        assert!(!permits(mode(300, false), true, Some(299), 300));
        assert!(permits(mode(300, false), false, Some(300), 301));
        assert!(!permits(mode(315, true), true, Some(299), 317)); // previous game capture
        let wrap = 1u64 << 32;
        assert!(permits(mode(wrap - 10, true), true, Some(u32::MAX), wrap + 1));
    }

    #[test]
    fn auto_state_remote_true_starts_and_false_stops() {
        let mut s = AutoState::DEFAULT;
        assert_eq!(s.on_remote(true, false), AutoAction::StartAuto);
        assert!(s.remote_want);
        assert!(!s.auto_suppressed);
        assert_eq!(s.on_remote(false, true), AutoAction::Stop);
        assert!(!s.remote_want);
        assert!(!s.auto_suppressed);
    }

    #[test]
    fn auto_state_manual_release_suppresses_until_remote_false() {
        let mut s = AutoState::DEFAULT;
        assert_eq!(s.on_remote(true, false), AutoAction::StartAuto);
        s.on_manual_release(false, true);
        s.on_stop();
        assert!(s.remote_want);
        assert!(s.auto_suppressed);
        assert!(!s.should_sync_auto(false));
        // Repeated remote true does NOT re-grab while suppressed.
        assert_eq!(s.on_remote(true, false), AutoAction::None);
        // Remote false clears suppression without stopping an already-inactive session.
        assert_eq!(s.on_remote(false, false), AutoAction::None);
        assert!(!s.remote_want);
        assert!(!s.auto_suppressed);
        // Next remote true auto-starts again.
        assert_eq!(s.on_remote(true, false), AutoAction::StartAuto);
    }

    #[test]
    fn release_waits_for_one_picture_click_even_across_focus_and_hint_changes() {
        let mut s = AutoState::DEFAULT;
        s.on_manual_release(true, false);
        assert!(!s.take_rearm()); // ordinary desktop
        s.on_manual_release(true, true); // manual game capture with no host hint
        s.on_stop();
        assert!(s.take_rearm());
        assert!(!s.take_rearm());
        s.on_remote(true, false);
        s.on_manual_release(true, false); // host wants capture, but the viewer lost focus
        s.on_stop();
        assert!(s.auto_suppressed);
        assert!(!s.should_sync_auto(false));
        s.on_remote(false, false);
        assert_eq!(s.on_remote(true, false), AutoAction::None);
        assert!(s.take_rearm());
        assert!(s.should_sync_auto(false));
        assert!(!s.take_rearm());
        s.on_manual_release(true, true);
        s.on_manual_release(false, true); // explicit off / held Esc overrides a pending click
        assert!(!s.take_rearm());
        assert!(s.auto_suppressed);
    }

    #[test]
    fn auto_state_manual_start_ignores_remote_false() {
        let mut s = AutoState::DEFAULT;
        s.on_manual_start(true);
        assert!(s.manual);
        assert!(!s.auto_suppressed);
        assert_eq!(s.on_remote(false, true), AutoAction::None);
        assert!(s.manual);
    }

    #[test]
    fn auto_state_reset_clears_remote_want_and_suppression() {
        let mut s = AutoState::DEFAULT;
        assert_eq!(s.on_remote(true, false), AutoAction::StartAuto);
        s.on_manual_release(true, true);
        assert!(s.rearm_on_click);
        assert!(s.remote_want);
        assert!(s.auto_suppressed);
        s.on_reset();
        assert_eq!(s, AutoState::DEFAULT);
    }
}

pub(crate) struct GameMouseState {
    connected: AtomicBool,
    // Upper bits: last capture transition in local InputTick milliseconds. Low bit: relative mode.
    mode: AtomicU64,
    hint: Mutex<Hint>,
}

impl GameMouseState {
    pub(crate) fn new() -> Self {
        Self {
            connected: AtomicBool::new(false),
            mode: AtomicU64::new(0),
            hint: Mutex::new(Hint { stream: 0, want: false, suppressed: false }),
        }
    }
}
