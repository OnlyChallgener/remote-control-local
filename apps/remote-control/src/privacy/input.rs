//! Low-level local input blocking (`WH_KEYBOARD_LL` + `WH_MOUSE_LL`) and
//! session-bound WTS-verified Windows workstation locking.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, LPARAM, LRESULT, WPARAM},
    Security::{DuplicateTokenEx, SecurityIdentification, TOKEN_ALL_ACCESS, TokenPrimary},
    System::{
        LibraryLoader::GetModuleHandleW,
        RemoteDesktop::{
            ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTS_SESSIONSTATE_LOCK, WTSFreeMemory,
            WTSGetActiveConsoleSessionId, WTSINFOEXW, WTSQuerySessionInformationW,
            WTSQueryUserToken, WTSSessionInfoEx,
        },
        Shutdown::LockWorkStation,
        Threading::{
            CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcessId, GetCurrentThreadId,
            PROCESS_INFORMATION, STARTUPINFOW,
        },
    },
    UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
        LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
        SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
        WM_QUIT, WM_USER,
    },
};
use windows::core::{PCWSTR, PWSTR};

use crate::log;

const HOOK_START_TIMEOUT: Duration = Duration::from_secs(2);
const HOOK_STOP_TIMEOUT: Duration = Duration::from_millis(1500);

static BLOCKING: AtomicBool = AtomicBool::new(false);

/// Returns the Windows console/process session ID bound at the start of an operation.
pub(super) fn current_console_session_id(service: bool) -> Option<u32> {
    unsafe {
        if service {
            let id = WTSGetActiveConsoleSessionId();
            (id != u32::MAX).then_some(id)
        } else {
            let mut sid = 0u32;
            ProcessIdToSessionId(GetCurrentProcessId(), &mut sid).ok().map(|()| sid)
        }
    }
}

/// Raw WTS `WTSSessionInfoEx` level-1 lock sample.
/// A secure desktop can also be a UAC prompt; only WTS confirms a session lock.
#[derive(Default, Clone, Copy, Debug)]
pub(super) struct WtsLockSample {
    pub error: Option<i32>,
    pub len: u32,
    pub level: Option<u32>,
    pub flags: Option<i32>,
}

impl WtsLockSample {
    pub(super) fn is_locked(self) -> bool {
        self.error.is_none()
            && self.len as usize >= size_of::<WTSINFOEXW>()
            && self.level == Some(1)
            && self.flags == Some(WTS_SESSIONSTATE_LOCK as i32)
    }
}

/// Session-bound WTS lock probe. Fixes the initial console `SessionId` and refuses
/// to confirm lock if the session is missing, changes to another user, or fails to query.
pub(super) struct LockProbe {
    expected_session: Option<u32>,
}

impl LockProbe {
    pub(super) fn new(_service: bool, target_session: Option<u32>) -> Self {
        Self { expected_session: target_session }
    }

    pub(super) fn evaluate(
        expected: Option<u32>,
        observed_console: Option<u32>,
        sample: WtsLockSample,
    ) -> bool {
        expected.is_some() && expected == observed_console && sample.is_locked()
    }

    fn active_console() -> Option<u32> {
        let id = unsafe { WTSGetActiveConsoleSessionId() };
        (id != u32::MAX).then_some(id)
    }

    fn sample(&self) -> (Option<u32>, WtsLockSample) {
        let Some(expected) = self.expected_session else {
            return (None, WtsLockSample::default());
        };
        let observed = Self::active_console();
        if observed != Some(expected) {
            return (observed, WtsLockSample::default());
        }
        let mut buf = PWSTR::null();
        let mut s = WtsLockSample::default();
        unsafe {
            if let Err(e) = WTSQuerySessionInformationW(
                Some(WTS_CURRENT_SERVER_HANDLE),
                expected,
                WTSSessionInfoEx,
                &mut buf,
                &mut s.len,
            ) {
                s.error = Some(e.code().0);
                return (observed, s);
            }
            if !buf.is_null() {
                if s.len as usize >= size_of::<WTSINFOEXW>() {
                    let info = &*buf.0.cast::<WTSINFOEXW>();
                    s.level = Some(info.Level);
                    if info.Level == 1 {
                        s.flags = Some(info.Data.WTSInfoExLevel1.SessionFlags);
                    }
                }
                WTSFreeMemory(buf.0.cast());
            }
        }
        (observed, s)
    }

    fn confirm(&self, stage: &str, timeout: Duration) -> bool {
        let start = Instant::now();
        let deadline = start + timeout;
        let (observed, last) = loop {
            let done = Instant::now() >= deadline;
            let (obs, sample) = self.sample();
            if done || Self::evaluate(self.expected_session, obs, sample) {
                break (obs, sample);
            }
            thread::sleep(Duration::from_millis(100));
        };
        let confirmed = Self::evaluate(self.expected_session, observed, last);
        log!(
            "privacy: lock stage={stage} elapsed_ms={} expected={:?} observed={:?} confirmed={} winlogon={} flags={:?} err={:?}",
            start.elapsed().as_millis(), self.expected_session, observed, confirmed, crate::desktop::is_winlogon_desktop(), last.flags, last.error
        );
        confirmed
    }
}

pub(super) fn lock_workstation_and_wait(service: bool, target_session: Option<u32>) -> bool {
    let probe = LockProbe::new(service, target_session);
    let Some(expected) = probe.expected_session else {
        log!("privacy: lock aborted (no bound console session)");
        return false;
    };
    if probe.confirm("initial_wts", Duration::ZERO) {
        return true;
    }
    if service {
        if LockProbe::active_console() != Some(expected) {
            return false;
        }
        let spawned = spawn_lock_as_user(expected);
        log!("privacy: lock stage=spawn session={expected} ok={} err={:?}", spawned.is_ok(), spawned.as_ref().err());
        if spawned.is_ok() && probe.confirm("spawn_wts", Duration::from_millis(2500)) {
            return true;
        }
        if spawned.is_ok()
            && crate::desktop::is_winlogon_desktop()
            && probe.confirm("spawn_wts_winlogon", Duration::from_millis(4000))
        {
            return true;
        }
        if LockProbe::active_console() != Some(expected) {
            return false;
        }
        let _ = crate::term_proc::as_user(true, || unsafe { LockWorkStation() });
        return probe.confirm("impersonated_wts", Duration::from_millis(1500));
    }
    if LockProbe::active_console() != Some(expected) {
        return false;
    }
    let issued = unsafe { LockWorkStation() };
    log!("privacy: lock stage=local_api session={expected} ok={} err={:?}", issued.is_ok(), issued.err());
    probe.confirm("local_wts", Duration::from_millis(4000))
}

fn spawn_lock_as_user(session: u32) -> Result<()> {
    unsafe {
        if session == u32::MAX {
            bail!("no active console session");
        }
        let mut user_tok = HANDLE::default();
        WTSQueryUserToken(session, &mut user_tok).map_err(|e| anyhow!("WTSQueryUserToken: {}", e.code().0))?;
        let mut primary = HANDLE::default();
        let dup = DuplicateTokenEx(user_tok, TOKEN_ALL_ACCESS, None, SecurityIdentification, TokenPrimary, &mut primary);
        let _ = CloseHandle(user_tok);
        dup.map_err(|e| anyhow!("DuplicateTokenEx: {}", e.code().0))?;

        let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let mut cmd: Vec<u16> = format!("\"{sysroot}\\System32\\rundll32.exe\" user32.dll,LockWorkStation\0")
            .encode_utf16()
            .collect();
        let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
        let si = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        let res = CreateProcessAsUserW(
            Some(primary), PCWSTR::null(), Some(PWSTR(cmd.as_mut_ptr())), None, None,
            false, CREATE_NO_WINDOW, None, PCWSTR::null(), &si, &mut pi,
        );
        let _ = CloseHandle(primary);
        res.map_err(|e| anyhow!("CreateProcessAsUserW: {}", e.code().0))?;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        Ok(())
    }
}

struct InputBlockerThread {
    tid: u32,
    done_rx: mpsc::Receiver<()>,
    join: Option<JoinHandle<()>>,
}

/// Blocks physical local keyboard and mouse input while allowing `SendInput`-injected
/// remote events through. Requires BOTH `WH_KEYBOARD_LL` and `WH_MOUSE_LL` to succeed.
pub(super) struct InputBlocker {
    inner: Option<InputBlockerThread>,
}

impl InputBlocker {
    pub(super) fn start() -> Option<Self> {
        let (tx, rx) = mpsc::channel::<Option<u32>>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let handle = thread::Builder::new()
            .name("privacy-input-block".into())
            .spawn(move || unsafe {
                let _ = crate::desktop::follow();
                let tid = GetCurrentThreadId();
                let inst = GetModuleHandleW(None).ok();
                BLOCKING.store(true, Ordering::Release);
                let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_block_proc), inst.map(Into::into), 0).ok();
                let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_block_proc), inst.map(Into::into), 0).ok();
                let (Some(kb), Some(ms)) = (kb, ms) else {
                    if let Some(h) = kb { let _ = UnhookWindowsHookEx(h); }
                    if let Some(h) = ms { let _ = UnhookWindowsHookEx(h); }
                    let _ = tx.send(None);
                    let _ = done_tx.send(());
                    return;
                };
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
                if tx.send(Some(tid)).is_ok() {
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                let _ = UnhookWindowsHookEx(kb);
                let _ = UnhookWindowsHookEx(ms);
                let _ = done_tx.send(());
            })
            .ok()?;

        match rx.recv_timeout(HOOK_START_TIMEOUT) {
            Ok(Some(tid)) => Some(Self { inner: Some(InputBlockerThread { tid, done_rx, join: Some(handle) }) }),
            Ok(None) => {
                if done_rx.recv_timeout(HOOK_STOP_TIMEOUT).is_ok() {
                    let _ = handle.join();
                }
                None
            }
            Err(_) => {
                log!("privacy: input blocker hook startup timed out");
                None
            }
        }
    }

    #[cfg(test)]
    pub(super) fn noop() -> Self {
        Self { inner: None }
    }
}

impl Drop for InputBlocker {
    fn drop(&mut self) {
        BLOCKING.store(false, Ordering::Release);
        let Some(mut inner) = self.inner.take() else { return };
        let posted = unsafe { PostThreadMessageW(inner.tid, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok();
        match inner.done_rx.recv_timeout(HOOK_STOP_TIMEOUT) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(h) = inner.join.take() {
                    let _ = h.join();
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                log!("privacy: input blocker thread (tid={}) timed out on stop (posted={posted}); detaching", inner.tid);
                let _ = inner.join.take();
            }
        }
    }
}

unsafe extern "system" fn kb_block_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if !BLOCKING.load(Ordering::Acquire) {
            return CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam);
        }
        if code >= 0 && ((*(lparam.0 as *const KBDLLHOOKSTRUCT)).flags.0 & LLKHF_INJECTED.0) == 0 {
            return LRESULT(1);
        }
        CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam)
    }
}

unsafe extern "system" fn mouse_block_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if !BLOCKING.load(Ordering::Acquire) {
            return CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam);
        }
        if code >= 0 && ((*(lparam.0 as *const MSLLHOOKSTRUCT)).flags & LLMHF_INJECTED) == 0 {
            return LRESULT(1);
        }
        CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam)
    }
}
