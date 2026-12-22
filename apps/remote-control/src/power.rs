//! With the service, a computer on mains power does not go to sleep (the
//! screen still goes dark), and a viewer that connects lights the screen up
//! (`target-plan` 6.4). No power setting changes: the helper asks Windows
//! while it runs, and the request ends with it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, GetSystemPowerStatus, PowerClearRequest,
    PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired, PowerSetRequest,
    SYSTEM_POWER_STATUS, SetThreadExecutionState,
};
use windows::Win32::System::Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0};
use windows::core::PWSTR;

use crate::log;

pub static STAY_AWAKE: AtomicBool = AtomicBool::new(true);

fn on_mains() -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.is_ok() && s.ACLineStatus == 1
}

/// Keeps the computer awake while it is plugged in, from a thread of its own
/// (the request belongs to the thread that made it).
pub fn stay_awake_on_mains() {
    let r = std::thread::Builder::new().name("stay-awake".into()).spawn(|| {
        let mut was = None;
        loop {
            let enabled = STAY_AWAKE.load(Ordering::SeqCst);
            let state = if enabled { Some(on_mains()) } else { None };
            if was != state {
                let flags = match state {
                    Some(true) => ES_CONTINUOUS | ES_SYSTEM_REQUIRED,
                    _ => ES_CONTINUOUS,
                };
                unsafe {
                    SetThreadExecutionState(flags);
                }
                match state {
                    Some(true) => log!("on mains power: no sleep while the service runs"),
                    Some(false) => log!("on battery: sleeps as usual"),
                    None => log!("stay awake disabled: sleeps as usual"),
                }
                was = state;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    if let Err(e) = r {
        log!("stay-awake thread: {e}");
    }
}

// The configurable, timed wake is macOS-only. Keep Windows' existing
// one-shot wake and streaming power requests independent of this setting.
pub fn set_wake_on_connect(_on: bool) {}
pub fn wake_on_connect() -> bool { false }
pub fn wake_display_for(_duration: Duration) {}

// desktop_modules.rs maps crate::power directly to mac/power.rs on macOS.
// This Windows backend intentionally has no timed, explicit wake behavior.
#[allow(dead_code)]
pub fn wake_display_now(duration: std::time::Duration) { let _ = duration; }

/// Refresh the display power request without generating input.
pub(crate) fn request_display() {
    unsafe {
        SetThreadExecutionState(ES_DISPLAY_REQUIRED);
    }
}

/// Only for an interactive desktop; viewers without control use power requests alone.
pub fn wake_screen() {
    request_display();
    crate::inject::nudge();
}

/// Holds a kernel `PowerCreateRequest` (`DisplayRequired` + `SystemRequired`)
/// for the lifetime of an active remote session so Windows wakes and keeps the
/// display active even on the Win10/11 lock screen (where one-shot
/// `SetThreadExecutionState` alone may not wake a DPMS-off monitor).
pub struct DisplayAwakeGuard {
    handle: Option<HANDLE>,
}

impl DisplayAwakeGuard {
    pub fn enter() -> Self {
        let mut reason: Vec<u16> = "Remote Control session active\0".encode_utf16().collect();
        // WinNT.h: `#define POWER_REQUEST_CONTEXT_VERSION 0`
        const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;
        let ctx = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(reason.as_mut_ptr()),
            },
        };
        let handle = unsafe { PowerCreateRequest(&ctx) };
        match handle {
            Ok(h) if !h.is_invalid() => {
                unsafe {
                    if let Err(e) = PowerSetRequest(h, PowerRequestSystemRequired) {
                        log!("power: PowerSetRequest(SystemRequired) failed: {e}");
                    }
                    if let Err(e) = PowerSetRequest(h, PowerRequestDisplayRequired) {
                        log!("power: PowerSetRequest(DisplayRequired) failed: {e}");
                    }
                }
                Self { handle: Some(h) }
            }
            Ok(_) => Self { handle: None },
            Err(e) => {
                log!("power: PowerCreateRequest failed: {e}");
                Self { handle: None }
            }
        }
    }
}

impl Drop for DisplayAwakeGuard {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe {
                let _ = PowerClearRequest(h, PowerRequestDisplayRequired);
                let _ = PowerClearRequest(h, PowerRequestSystemRequired);
                let _ = CloseHandle(h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DisplayAwakeGuard, wake_display_now};

    #[test]
    fn timed_wake_is_a_noop_on_windows() {
        let wake: fn(std::time::Duration) = wake_display_now;
        wake(std::time::Duration::ZERO);
        wake(std::time::Duration::MAX);
    }

    #[test]
    fn display_awake_guard_acquires_and_releases_power_request() {
        let guard = DisplayAwakeGuard::enter();
        assert!(guard.handle.is_some(), "PowerCreateRequest should succeed on Windows");
        drop(guard);
    }
}
