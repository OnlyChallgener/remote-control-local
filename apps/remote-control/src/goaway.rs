//! Telling viewers that the host is going away. A host that is killed sends
//! no close, so its viewers only notice at the idle timeout
//! (`net::IDLE_TIMEOUT`). A host that Windows or the user asks to stop closes
//! its sessions with a reason first (`net::CLOSE_SHUTDOWN`, `CLOSE_STOPPED`).
//!
//! Who asks: Ctrl+C and closing the console window (console handler);
//! restart, shutdown and sign-out (WM_ENDSESSION to a hidden window: once a
//! process has loaded user32, Windows no longer sends it the console's
//! CTRL_SHUTDOWN_EVENT); `taskkill` without /f (WM_CLOSE to that window); and
//! for the service's helper, two events the service sets before it stops it
//! (`HELPER_STOP`, `HELPER_SHUTDOWN`).

use std::{
    sync::{
        Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::sync::watch;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WAIT_OBJECT_0, WPARAM},
        System::{
            Console::{CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, SetConsoleCtrlHandler},
            LibraryLoader::GetModuleHandleW,
            Power::{
                DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
                RegisterSuspendResumeNotification, UnregisterSuspendResumeNotification,
            },
            Threading::{INFINITE, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, WaitForMultipleObjects},
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DEVICE_NOTIFY_CALLBACK, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW,
            GetMessageW, MSG, RegisterClassW, TranslateMessage, WM_CLOSE, WM_ENDSESSION, WM_QUERYENDSESSION,
            WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    },
    core::{BOOL, HSTRING, w},
};

use crate::{log, net};

pub(crate) const WINDOW_CLASS: windows::core::PCWSTR = w!("remote-control-goaway");

/// Set by the service to stop its helper (service stopped).
pub const HELPER_STOP: &str = r"Global\remote-control-helper-stop";
/// Set by the service when Windows is shutting down.
pub const HELPER_SHUTDOWN: &str = r"Global\remote-control-helper-shutdown";
/// Set by the service when the active console session moved (e.g. unlocking
/// from Winlogon or switching user) so the helper hands off seamlessly and
/// viewers automatically reconnect instead of exiting.
pub const HELPER_HANDOFF: &str = r"Global\remote-control-helper-handoff";

/// Windows ends the process soon after the handler returns: this long for
/// the sessions' close frames to go out.
const GRACE: Duration = Duration::from_secs(2);

/// Win32 `WM_ENDSESSION` `lParam` flag indicating user sign-out rather than OS shutdown/restart.
const ENDSESSION_LOGOFF: usize = 0x8000_0000;

/// Exit code returned by the helper when it shuts down cleanly for a Windows
/// logoff handoff so the supervising service can hold respawns until the new
/// console session appears even if `WM_ENDSESSION` arrives before `SessionLogoff`.
pub const LOGOFF_HANDOFF_EXIT: i32 = 42;

/// Whether this process is the background service's per-session helper (`install(true)`).
static HELPER_MODE: AtomicBool = AtomicBool::new(false);
/// True when a Windows logoff event (not a service stop event) triggered handoff.
static LOGOFF_HANDOFF: AtomicBool = AtomicBool::new(false);

/// Windows power management broadcast message and resume events.
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;

fn code() -> &'static watch::Sender<u32> {
    static CODE: OnceLock<watch::Sender<u32>> = OnceLock::new();
    CODE.get_or_init(|| watch::channel(0).0)
}

fn resume_tx() -> &'static watch::Sender<u64> {
    static RESUME: OnceLock<watch::Sender<u64>> = OnceLock::new();
    RESUME.get_or_init(|| watch::channel(0).0)
}

unsafe extern "system" fn on_power_callback(
    _context: *const std::ffi::c_void,
    event_type: u32,
    _setting: *const std::ffi::c_void,
) -> u32 {
    if event_type == PBT_APMRESUMEAUTOMATIC as u32 || event_type == PBT_APMRESUMESUSPEND as u32 {
        log!("Windows resumed from sleep/standby (0x{:x}): refreshing network", event_type);
        notify_resume();
    }
    0
}

/// Registers a windowless Win32 suspend/resume callback once per process so
/// `Cmd::Lobby` (`Mode::Local`), `Cmd::Host`, and `Cmd::Helper` all receive
/// S3 sleep/hibernate and Modern Standby (S0ix) resume notifications even when
/// `goaway::install` is not called or no interactive HWND exists.
fn ensure_power_callback() -> u32 {
    static POWER_REG_ERR: OnceLock<u32> = OnceLock::new();
    *POWER_REG_ERR.get_or_init(|| {
        let params: &'static mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS =
            Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(on_power_callback),
                Context: std::ptr::null_mut(),
            }));
        let mut reg: *mut std::ffi::c_void = std::ptr::null_mut();
        let err = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                HANDLE((params as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast()),
                &mut reg,
            )
        };
        if err.0 != 0 {
            log!("PowerRegisterSuspendResumeNotification failed: {}", err.0);
        }
        err.0
    })
}

/// Subscribes to debounced Windows sleep/hibernate/modern-standby resume
/// notifications (`PowerRegisterSuspendResumeNotification` + `WM_POWERBROADCAST`).
/// Each wake increments the counter.
pub fn subscribe_resume() -> watch::Receiver<u64> {
    let _ = ensure_power_callback();
    resume_tx().subscribe()
}

fn notify_resume() {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    resume_tx().send_modify(|n| *n = n.wrapping_add(1));
}

static DONE: Mutex<bool> = Mutex::new(false);
static DONE_CV: Condvar = Condvar::new();

/// Asks the host to close its sessions with `close_code` and stop. The first request counts.
pub fn request(close_code: u32) {
    code().send_if_modified(|c| {
        let first = *c == 0;
        if first {
            *c = close_code;
        }
        first
    });
}

pub fn requested() -> bool {
    *code().borrow() != 0
}

/// Process exit code after `goaway` completes: `LOGOFF_HANDOFF_EXIT` for a
/// Windows user sign-out handoff, `0` otherwise.
pub fn exit_code() -> i32 {
    if LOGOFF_HANDOFF.load(Ordering::Acquire) {
        LOGOFF_HANDOFF_EXIT
    } else {
        0
    }
}

/// Resolves with the close code once someone asks the host to go away.
pub async fn wait() -> u32 {
    let mut rx = code().subscribe();
    *rx.wait_for(|c| *c != 0).await.expect("the sender is static")
}

/// The sessions are closed: an asker waiting in `request_and_wait` may return.
pub fn done() {
    *DONE.lock().unwrap() = true;
    DONE_CV.notify_all();
}

fn request_and_wait(close_code: u32) {
    request(close_code);
    let g = DONE.lock().unwrap();
    let _ = DONE_CV.wait_timeout_while(g, GRACE, |d| !*d);
}

/// Installs the console handler and the hidden window; `helper` also
/// listens for the service's events.
pub fn install(helper: bool) {
    HELPER_MODE.store(helper, Ordering::SeqCst);
    unsafe {
        if let Err(e) = SetConsoleCtrlHandler(Some(on_console), true) {
            log!("console handler: {e}");
        }
    }
    let _ = std::thread::Builder::new().name("goaway-window".into()).spawn(|| {
        if let Err(e) = window_thread() {
            log!("end-session window: {e}");
        }
    });
    if helper {
        let _ = std::thread::Builder::new().name("goaway-service".into()).spawn(service_events);
    }
}

fn console_close_code(ctrl: u32, helper: bool) -> u32 {
    if ctrl == CTRL_LOGOFF_EVENT && helper {
        net::CLOSE_HANDOFF
    } else if ctrl == CTRL_LOGOFF_EVENT || ctrl == CTRL_SHUTDOWN_EVENT {
        net::CLOSE_SHUTDOWN
    } else {
        net::CLOSE_STOPPED
    }
}

fn end_session_close_code(lparam: usize, helper: bool) -> u32 {
    if helper && (lparam & ENDSESSION_LOGOFF) != 0 {
        net::CLOSE_HANDOFF
    } else {
        net::CLOSE_SHUTDOWN
    }
}

unsafe extern "system" fn on_console(ctrl: u32) -> BOOL {
    let c = console_close_code(ctrl, HELPER_MODE.load(Ordering::Acquire));
    if c == net::CLOSE_HANDOFF {
        LOGOFF_HANDOFF.store(true, Ordering::Release);
    }
    log!("console event {ctrl}: closing the sessions (code {c})");
    request_and_wait(c);
    true.into()
}

fn window_thread() -> windows::core::Result<()> {
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let class = WINDOW_CLASS;
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        // Top-level and never shown: message-only windows get no WM_ENDSESSION.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            &HSTRING::from("remote-control"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(inst.into()),
            None,
        )?;
        // Also subscribe explicitly so Modern Standby (S0ix) laptops deliver
        // WM_POWERBROADCAST (PBT_APMRESUMEAUTOMATIC / PBT_APMRESUMESUSPEND).
        let power_reg = RegisterSuspendResumeNotification(HANDLE(hwnd.0), DEVICE_NOTIFY_WINDOW_HANDLE).ok();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Some(reg) = power_reg {
            let _ = UnregisterSuspendResumeNotification(reg);
        }
        Ok(())
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wp.0 != 0 {
                let c = end_session_close_code(lp.0 as usize, HELPER_MODE.load(Ordering::Acquire));
                if c == net::CLOSE_HANDOFF {
                    LOGOFF_HANDOFF.store(true, Ordering::Release);
                    log!("Windows is signing out the console session: handing off the sessions");
                } else {
                    log!("Windows is ending the session: closing the sessions");
                }
                request_and_wait(c);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            log!("asked to close: closing the sessions");
            request(net::CLOSE_STOPPED);
            LRESULT(0)
        }
        WM_POWERBROADCAST if wp.0 == PBT_APMRESUMEAUTOMATIC || wp.0 == PBT_APMRESUMESUSPEND => {
            log!("Windows resumed from sleep/standby (0x{:x}): refreshing network", wp.0);
            notify_resume();
            LRESULT(1)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn service_events() {
    let open = |name: &str| unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(name)) };
    let (stop, shutdown) = match (open(HELPER_STOP), open(HELPER_SHUTDOWN)) {
        (Ok(a), Ok(b)) => (a, b),
        (a, b) => {
            log!("the service's stop events are missing (older service?): {:?} {:?}", a.err(), b.err());
            return;
        }
    };
    let handoff = open(HELPER_HANDOFF).ok();
    let mut handles = vec![stop, shutdown];
    if let Some(h) = handoff {
        handles.push(h);
    }
    let r = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
    let c = match r.0.wrapping_sub(WAIT_OBJECT_0.0) {
        0 => net::CLOSE_STOPPED,
        1 => net::CLOSE_SHUTDOWN,
        2 => net::CLOSE_HANDOFF,
        _ => return log!("waiting for the service's stop events failed: {r:?}"),
    };
    let why = match c {
        net::CLOSE_STOPPED => "stop",
        net::CLOSE_HANDOFF => "hand off to new console session",
        _ => "go: Windows is shutting down",
    };
    log!("the service asks the helper to {why}");
    request(c);
    unsafe {
        let _ = CloseHandle(stop);
        let _ = CloseHandle(shutdown);
        if let Some(h) = handoff {
            let _ = CloseHandle(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_resume_callback_registers_and_delivers_debounced_events() {
        assert_eq!(ensure_power_callback(), 0, "Win32 PowerRegisterSuspendResumeNotification must succeed");
        let rx = subscribe_resume();
        let before = *rx.borrow();
        // Unrelated event (e.g. PBT_APMSUSPEND = 0x0004) must not trigger resume.
        unsafe {
            on_power_callback(std::ptr::null(), 0x0004, std::ptr::null());
        }
        assert_eq!(*rx.borrow(), before);
        // PBT_APMRESUMEAUTOMATIC (0x0012) triggers exactly one increment.
        unsafe {
            on_power_callback(std::ptr::null(), PBT_APMRESUMEAUTOMATIC as u32, std::ptr::null());
        }
        assert_eq!(*rx.borrow(), before.wrapping_add(1));
        // Immediate PBT_APMRESUMESUSPEND (0x0007) within 2s is debounced.
        unsafe {
            on_power_callback(std::ptr::null(), PBT_APMRESUMESUSPEND as u32, std::ptr::null());
        }
        assert_eq!(*rx.borrow(), before.wrapping_add(1));
    }

    #[test]
    fn logoff_uses_handoff_only_in_helper_mode() {
        assert_eq!(end_session_close_code(ENDSESSION_LOGOFF, true), net::CLOSE_HANDOFF);
        assert_eq!(end_session_close_code(ENDSESSION_LOGOFF | 0x1, true), net::CLOSE_HANDOFF);
        assert_eq!(end_session_close_code(0, true), net::CLOSE_SHUTDOWN);
        assert_eq!(end_session_close_code(ENDSESSION_LOGOFF, false), net::CLOSE_SHUTDOWN);

        assert_eq!(console_close_code(CTRL_LOGOFF_EVENT, true), net::CLOSE_HANDOFF);
        assert_eq!(console_close_code(CTRL_SHUTDOWN_EVENT, true), net::CLOSE_SHUTDOWN);
        assert_eq!(console_close_code(CTRL_LOGOFF_EVENT, false), net::CLOSE_SHUTDOWN);
    }
}
