//! Following the input desktop (service mode only). The UAC prompt, the lock
//! screen, the Ctrl+Alt+Del screen and the login screen live on the Winlogon
//! desktop; everything else on Default. A thread can only capture and inject
//! on the desktop it is attached to, and only a SYSTEM process may open
//! Winlogon, so the service's helper re-attaches its capture and input threads
//! whenever the input desktop changes. A plain `host` leaves this off.

use std::{
    cell::RefCell,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use windows::Win32::{
    Foundation::HANDLE,
    System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, GetUserObjectInformationW, HDESK,
        OpenInputDesktop, SetThreadDesktop, UOI_NAME,
    },
};

static FOLLOW: AtomicBool = AtomicBool::new(false);

pub fn enable() {
    FOLLOW.store(true, Ordering::SeqCst);
}

pub fn enabled() -> bool {
    FOLLOW.load(Ordering::Relaxed)
}

thread_local! {
    /// The desktop this thread was last attached to by `follow`, its name, and when it was last verified.
    static CURRENT: RefCell<Option<(isize, String, Instant)>> = const { RefCell::new(None) };
}

/// Opens the input desktop; the caller closes the handle.
fn open_input(require_name: bool) -> windows::core::Result<(HDESK, String)> {
    unsafe {
        // GENERIC_ALL: capture and SendInput both need full access.
        let d = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(0x1000_0000))?;
        let mut buf = [0u16; 64];
        let mut need = 0u32;
        if let Err(e) = GetUserObjectInformationW(
            HANDLE(d.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut _),
            (buf.len() * 2) as u32,
            Some(&mut need),
        ) {
            if require_name {
                let _ = CloseDesktop(d);
                return Err(e);
            }
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok((d, String::from_utf16_lossy(&buf[..len])))
    }
}

/// Attaches the calling thread to the input desktop if it is not there yet.
/// Returns the input desktop's name, or None when following is off.
/// Fails while the thread owns windows or hooks (Windows refuses the switch).
pub fn follow() -> Result<Option<String>> {
    follow_cached(Duration::ZERO)
}

/// Like `follow()`, but skips `OpenInputDesktop` when this thread already
/// attached to a desktop and checked within `max_age`. Callers that see
/// `SendInput` fail should immediately fall back to `follow()`.
pub fn follow_cached(max_age: Duration) -> Result<Option<String>> {
    follow_input(max_age, false)
}

pub(crate) fn follow_touch() -> Result<Option<String>> {
    follow_input(Duration::ZERO, true)
}

fn follow_input(max_age: Duration, touch_only: bool) -> Result<Option<String>> {
    if !enabled() {
        return Ok(None);
    }
    if !max_age.is_zero()
        && let Some(name) = CURRENT.with(|c| {
            c.borrow().as_ref().and_then(|(_, n, checked)| (checked.elapsed() < max_age).then(|| n.clone()))
        })
    {
        return Ok(Some(name));
    }
    let (d, name) = open_input(touch_only).context("probe input desktop")?;
    if touch_only && !name.eq_ignore_ascii_case("Default") {
        unsafe { let _ = CloseDesktop(d); }
        return Ok(Some(name));
    }
    let now = Instant::now();
    let same = CURRENT.with(|c| {
        if let Some((_, n, checked)) = c.borrow_mut().as_mut()
            && *n == name
        {
            *checked = now;
            return true;
        }
        false
    });
    unsafe {
        if same {
            let _ = CloseDesktop(d);
            return Ok(Some(name));
        }
        if let Err(e) = SetThreadDesktop(d) {
            let _ = CloseDesktop(d);
            return Err(e).with_context(|| format!("SetThreadDesktop({name})"));
        }
    }
    if let Some((old, _, _)) = CURRENT.with(|c| c.borrow_mut().replace((d.0 as isize, name.clone(), now))) {
        unsafe {
            let _ = CloseDesktop(HDESK(old as *mut _));
        }
    }
    let t = std::thread::current();
    crate::log!("thread {} now on desktop {name}", t.name().unwrap_or("?"));
    Ok(Some(name))
}

fn is_user_desktop_active(session_locked: Option<bool>, input_desktop: Option<&str>) -> bool {
    session_locked != Some(true)
        && input_desktop.is_some_and(|name| name.eq_ignore_ascii_case("Default"))
}

/// Whether the user's own desktop is the one on screen (not the lock, login,
/// UAC or Ctrl+Alt+Del screen). A process that is not SYSTEM may not open
/// the Winlogon desktop at all, which reads as no.
pub fn user_desktop_shown() -> bool {
    let locked = session_locked(enabled());
    if locked == Some(true) {
        return false;
    }
    let name = match open_input(false) {
        Ok((d, name)) => {
            unsafe {
                let _ = CloseDesktop(d);
            }
            Some(name)
        }
        Err(_) => None,
    };
    is_user_desktop_active(locked, Option::as_deref(&name))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TouchDesktop {
    Ready,
    NeedsAttach,
    Switched,
    NotDefault,
}

/// A single fresh observation for both the Default check and the thread check.
/// Unlike the bool probes used elsewhere, this propagates a failed observation.
pub(crate) fn touch_desktop() -> windows::core::Result<TouchDesktop> {
    let (d, name) = open_input(true)?;
    unsafe { let _ = CloseDesktop(d); }
    Ok(CURRENT.with(|c| touch_desktop_state(&name, enabled(), c.borrow().as_ref().map(|(_, n, _)| n.as_str()))))
}

fn touch_desktop_state(input: &str, follow: bool, current: Option<&str>) -> TouchDesktop {
    if !input.eq_ignore_ascii_case("Default") {
        return TouchDesktop::NotDefault;
    }
    match (follow, current) {
        (false, _) => TouchDesktop::Ready,
        (true, None) => TouchDesktop::NeedsAttach,
        (true, Some(name)) if input.eq_ignore_ascii_case(name) => TouchDesktop::Ready,
        (true, Some(_)) => TouchDesktop::Switched,
    }
}

/// Whether the lock/login screen is currently active (either via WTS session lock —
/// including Windows 11's LockApp on the Default desktop — or on the Winlogon desktop).
pub fn lock_screen_shown() -> bool {
    if session_locked(enabled()) == Some(true) {
        return true;
    }
    is_winlogon_desktop()
}

/// Whether the current input desktop is strictly `Winlogon`.
pub fn is_winlogon_desktop() -> bool {
    match open_input(true) {
        Ok((d, name)) => {
            unsafe {
                let _ = CloseDesktop(d);
            }
            name.eq_ignore_ascii_case("Winlogon")
        }
        Err(_) => false,
    }
}

pub(crate) fn session_locked(service: bool) -> Option<bool> {
    use windows::Win32::System::RemoteDesktop::{
        WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSINFOEXW, WTSQuerySessionInformationW,
        WTSSessionInfoEx, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNLOCK,
    };
    let mut buf = windows::core::PWSTR::null();
    let mut len = 0;
    unsafe {
        let session_id = if service {
            let console = WTSGetActiveConsoleSessionId();
            if console != u32::MAX { console } else { WTS_CURRENT_SESSION }
        } else {
            WTS_CURRENT_SESSION
        };
        if WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            session_id,
            WTSSessionInfoEx,
            &mut buf,
            &mut len,
        )
        .is_err()
            || buf.is_null()
        {
            return None;
        }
        let flags = (len as usize >= size_of::<WTSINFOEXW>()).then(|| &*buf.0.cast::<WTSINFOEXW>())
            .filter(|info| info.Level == 1)
            .map(|info| info.Data.WTSInfoExLevel1.SessionFlags);
        WTSFreeMemory(buf.0.cast());
        match flags {
            Some(v) if v == WTS_SESSIONSTATE_LOCK as i32 => Some(true),
            Some(v) if v == WTS_SESSIONSTATE_UNLOCK as i32 => Some(false),
            _ => None,
        }
    }
}

/// Whether the input desktop is no longer the one this thread follows.
pub fn switched() -> bool {
    if !enabled() {
        return false;
    }
    let Ok((d, name)) = open_input(false) else { return false };
    unsafe {
        let _ = CloseDesktop(d);
    }
    CURRENT.with(|c| c.borrow().as_ref().is_none_or(|(_, n, _)| *n != name))
}

/// Whether the current process itself is running inside a Windows Remote
/// Desktop (RDP) session.
pub fn in_rdp_session() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

const WTS_PROTOCOL_TYPE_CONSOLE: u16 = 0;
const WTS_PROTOCOL_TYPE_RDP: u16 = 2;

fn session_protocol_type(session_id: u32) -> Option<u16> {
    use windows::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTSClientProtocolType, WTSFreeMemory, WTSQuerySessionInformationW,
    };
    unsafe {
        let mut pbuf = windows::core::PWSTR::null();
        let mut pbytes = 0u32;
        if WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            session_id,
            WTSClientProtocolType,
            &mut pbuf,
            &mut pbytes,
        )
        .is_err()
        {
            return None;
        }
        let proto = (!pbuf.0.is_null() && pbytes as usize >= size_of::<u16>())
            .then(|| std::ptr::read_unaligned(pbuf.0 as *const u16));
        if !pbuf.0.is_null() {
            WTSFreeMemory(pbuf.0 as *mut _);
        }
        proto
    }
}

/// Whether Windows session `session_id` is currently active (`WTSActive`) and
/// backed by the RDP protocol (`WTS_PROTOCOL_TYPE_RDP == 2`).
pub fn session_is_active_rdp(session_id: u32) -> bool {
    use windows::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTSActive, WTSConnectState, WTSFreeMemory,
        WTSQuerySessionInformationW, WTS_CONNECTSTATE_CLASS,
    };
    unsafe {
        let mut buf = windows::core::PWSTR::null();
        let mut bytes = 0u32;
        if WTSQuerySessionInformationW(Some(WTS_CURRENT_SERVER_HANDLE), session_id, WTSConnectState, &mut buf, &mut bytes)
            .is_err()
        {
            return false;
        }
        let active = !buf.0.is_null()
            && bytes as usize >= size_of::<WTS_CONNECTSTATE_CLASS>()
            && std::ptr::read_unaligned(buf.0 as *const WTS_CONNECTSTATE_CLASS) == WTSActive;
        if !buf.0.is_null() {
            WTSFreeMemory(buf.0 as *mut _);
        }
        active && session_protocol_type(session_id) == Some(WTS_PROTOCOL_TYPE_RDP)
    }
}

/// Signed-in username of Windows session `session_id`, if any.
pub fn session_username(session_id: u32) -> Option<String> {
    use windows::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName,
    };
    unsafe {
        let mut buf = windows::core::PWSTR::null();
        let mut bytes = 0u32;
        if WTSQuerySessionInformationW(Some(WTS_CURRENT_SERVER_HANDLE), session_id, WTSUserName, &mut buf, &mut bytes)
            .is_err()
            || buf.0.is_null()
        {
            return None;
        }
        let name = buf.to_string().ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        WTSFreeMemory(buf.0 as *mut _);
        name
    }
}

fn rdp_blocks_console(self_in_rdp: bool, any_active_rdp: bool, console_active_user: bool) -> bool {
    any_active_rdp && (self_in_rdp || !console_active_user)
}

/// An active Windows RDP session (`WTSActive` and protocol 2) is blocking the
/// local console desktop captured by this host.
///
/// Returns `false` when the local console session is still `WTSActive` with a
/// signed-in user (e.g. local `mstsc.exe` controlling a sub-account on a
/// multi-session host) and this process is not itself running inside RDP.
/// A disconnected session may still report `SM_REMOTESESSION` in its processes.
pub fn active_rdp_session() -> bool {
    use windows::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTS_SESSION_INFOW, WTSActive, WTSEnumerateSessionsW, WTSFreeMemory,
        WTSGetActiveConsoleSessionId,
    };
    unsafe {
        let mut ptr: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
        let mut count = 0u32;
        if WTSEnumerateSessionsW(Some(WTS_CURRENT_SERVER_HANDLE), 0, 1, &mut ptr, &mut count).is_err()
            || ptr.is_null()
        {
            return false;
        }
        let sessions = std::slice::from_raw_parts(ptr, count as usize);
        let any_active_rdp = sessions
            .iter()
            .any(|s| s.State == WTSActive && session_protocol_type(s.SessionId) == Some(WTS_PROTOCOL_TYPE_RDP));
        let console_active_user = if any_active_rdp {
            let console_id = WTSGetActiveConsoleSessionId();
            console_id != u32::MAX
                && sessions.iter().any(|s| s.SessionId == console_id && s.State == WTSActive)
                && session_protocol_type(console_id) == Some(WTS_PROTOCOL_TYPE_CONSOLE)
                && session_username(console_id).is_some()
        } else {
            false
        };
        WTSFreeMemory(ptr as *mut _);
        rdp_blocks_console(in_rdp_session(), any_active_rdp, console_active_user)
    }
}

/// Pure policy deciding whether a named-pipe client in `client_session` may
/// access a `SessionUser` pipe owned by a helper running in `my_session`.
///
/// - Same session or Session 0 (service) is always allowed.
/// - Administrators are always allowed.
/// - An active RDP session is allowed when the console session has no signed-in
///   user (typical Win10/11 single-user RDP where Console switched to Winlogon)
///   or when both sessions belong to the same user; distinct unprivileged users
///   stay isolated.
pub fn allow_rdp_pipe_session(
    client_session: u32,
    my_session: u32,
    client_is_active_rdp: bool,
    client_is_admin: bool,
    my_user: Option<&str>,
    client_user: Option<&str>,
) -> bool {
    if client_session == my_session || client_session == 0 || client_is_admin {
        return true;
    }
    if !client_is_active_rdp {
        return false;
    }
    match my_user.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(mine) => client_user
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|cli| cli.eq_ignore_ascii_case(mine)),
    }
}

/// Without the service, why the screen cannot be captured now: a UAC
/// prompt (consent.exe is running) or the lock screen (or another secure
/// screen), both on the Winlogon desktop, which only SYSTEM may capture.
/// `HINT_NONE` when the user's desktop is shown or the service follows it.
pub fn secure_screen_hint() -> u8 {
    use crate::proto::{HINT_LOCKED, HINT_NONE, HINT_UAC};
    if enabled() || user_desktop_shown() {
        return HINT_NONE;
    }
    if process_running("consent.exe") { HINT_UAC } else { HINT_LOCKED }
}

/// Whether a process with this exe name (any case) runs.
fn process_running(exe: &str) -> bool {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
    };
    let mut found = false;
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok && !found {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            found = String::from_utf16_lossy(&e.szExeFile[..len]).eq_ignore_ascii_case(exe);
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    found
}

/// Whether a Windows Mandatory Integrity Control RID is High IL (`0x3000`) or above.
pub(crate) fn is_elevated_integrity_rid(rid: u32) -> bool {
    rid >= 0x3000
}

/// Whether the foreground window belongs to a High-IL (or higher) process while
/// this host runs unprivileged (non-service, Medium IL), meaning Windows UIPI
/// will silently drop injected keyboard and mouse input to that window.
pub fn foreground_elevated() -> bool {
    use windows::Win32::{
        Foundation::{CloseHandle, E_ACCESSDENIED, ERROR_INSUFFICIENT_BUFFER, HANDLE},
        Security::{
            GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
            TOKEN_QUERY, TokenIntegrityLevel,
        },
        System::Threading::{
            GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    };

    static SELF_ELEVATED: OnceLock<bool> = OnceLock::new();
    if enabled() || *SELF_ELEVATED.get_or_init(crate::vdisplay_driver::is_elevated) {
        return false;
    }

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return false;
        }

        let proc = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => HandleGuard(h),
            Err(e) if e.code() == E_ACCESSDENIED => return true,
            Err(_) => return false,
        };

        let mut tok = HANDLE::default();
        match OpenProcessToken(proc.0, TOKEN_QUERY, &mut tok) {
            Ok(()) => {}
            Err(e) if e.code() == E_ACCESSDENIED => return true,
            Err(_) => return false,
        }
        let tok = HandleGuard(tok);

        let mut stack_buf = [0u64; 32];
        let mut needed = 0u32;
        let mut heap_buf: Vec<u64> = Vec::new();
        let buf_ptr: *const u8 = match GetTokenInformation(
            tok.0,
            TokenIntegrityLevel,
            Some(stack_buf.as_mut_ptr().cast()),
            size_of_val(&stack_buf) as u32,
            &mut needed,
        ) {
            Ok(()) => stack_buf.as_ptr().cast(),
            Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() && needed > 0 => {
                let words = (needed as usize).div_ceil(size_of::<u64>());
                heap_buf.resize(words, 0);
                if GetTokenInformation(
                    tok.0,
                    TokenIntegrityLevel,
                    Some(heap_buf.as_mut_ptr().cast()),
                    (heap_buf.len() * size_of::<u64>()) as u32,
                    &mut needed,
                )
                .is_err()
                {
                    return false;
                }
                heap_buf.as_ptr().cast()
            }
            Err(_) => return false,
        };

        if (needed as usize) < size_of::<TOKEN_MANDATORY_LABEL>() {
            return false;
        }
        let label = &*buf_ptr.cast::<TOKEN_MANDATORY_LABEL>();
        let sid = label.Label.Sid;
        if sid.0.is_null() {
            return false;
        }
        let count_ptr = GetSidSubAuthorityCount(sid);
        if count_ptr.is_null() {
            return false;
        }
        let count = *count_ptr;
        if count == 0 {
            return false;
        }
        let rid_ptr = GetSidSubAuthority(sid, (count - 1) as u32);
        if rid_ptr.is_null() {
            return false;
        }
        is_elevated_integrity_rid(*rid_ptr)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn user_desktop_active_rejects_wts_locked_default_desktop() {
        use super::is_user_desktop_active;
        assert!(is_user_desktop_active(Some(false), Some("Default")));
        assert!(is_user_desktop_active(None, Some("DEFAULT")));
        assert!(!is_user_desktop_active(Some(true), Some("Default")));
        assert!(!is_user_desktop_active(Some(false), Some("Winlogon")));
        assert!(!is_user_desktop_active(Some(false), None));
    }

    #[test]
    fn touch_desktop_never_accepts_non_default_or_a_different_followed_desktop() {
        use super::{TouchDesktop::*, touch_desktop_state};
        assert_eq!(touch_desktop_state("Default", false, None), Ready);
        assert_eq!(touch_desktop_state("DEFAULT", true, Some("Default")), Ready);
        assert_eq!(touch_desktop_state("Default", true, None), NeedsAttach);
        assert_eq!(touch_desktop_state("Default", true, Some("Winlogon")), Switched);
        assert_eq!(touch_desktop_state("Winlogon", true, Some("Winlogon")), NotDefault);
        assert_eq!(touch_desktop_state("Winlogon", false, None), NotDefault);
    }

    #[test]
    fn finds_running_processes() {
        let me = std::env::current_exe().unwrap();
        assert!(super::process_running(&me.file_name().unwrap().to_string_lossy().to_uppercase()));
        assert!(!super::process_running("no-such-process-here.exe"));
    }

    #[test]
    fn wts_queries_match_live_windows_session() {
        let mut sid = 0u32;
        unsafe {
            windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(
                windows::Win32::System::Threading::GetCurrentProcessId(),
                &mut sid,
            )
            .expect("ProcessIdToSessionId");
        }
        let user = super::session_username(sid);
        if let Ok(env_user) = std::env::var("USERNAME")
            && !env_user.is_empty()
        {
            assert!(
                user.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(&env_user)),
                "expected WTSUserName to match USERNAME={env_user}, got {user:?}"
            );
        }
        assert_eq!(super::session_is_active_rdp(sid), super::in_rdp_session());
        if super::in_rdp_session() {
            assert!(super::active_rdp_session());
        }
    }

    #[test]
    fn rdp_blocks_console_allows_concurrent_local_rdp_and_blocks_takeover() {
        use super::rdp_blocks_console;
        // No active RDP session (even if stale SM_REMOTESESSION or login screen).
        assert!(!rdp_blocks_console(false, false, true));
        assert!(!rdp_blocks_console(false, false, false));
        assert!(!rdp_blocks_console(true, false, false));
        // Concurrent local RDP (e.g. mstsc to sub-account while console user is active).
        assert!(!rdp_blocks_console(false, true, true));
        // Standard single-session RDP takeover (console has no active signed-in user).
        assert!(rdp_blocks_console(false, true, false));
        // Host itself running inside an active RDP session.
        assert!(rdp_blocks_console(true, true, true));
        assert!(rdp_blocks_console(true, true, false));
    }

    #[test]
    fn rdp_pipe_session_policy_allows_rdp_owner_and_isolates_other_users() {
        use super::allow_rdp_pipe_session;
        // Same session or Session 0.
        assert!(allow_rdp_pipe_session(1, 1, false, false, Some("alice"), Some("alice")));
        assert!(allow_rdp_pipe_session(0, 4, false, false, None, None));
        // Active RDP when console has no user (Win10/11 RDP switched console to Winlogon).
        assert!(allow_rdp_pipe_session(1, 4, true, false, None, Some("alice")));
        // Active RDP with same user as console.
        assert!(allow_rdp_pipe_session(1, 4, true, false, Some("Alice"), Some("alice")));
        // Active RDP with different unprivileged user -> rejected.
        assert!(!allow_rdp_pipe_session(2, 4, true, false, Some("alice"), Some("bob")));
        // Admin always allowed even across sessions.
        assert!(allow_rdp_pipe_session(2, 4, true, true, Some("alice"), Some("admin")));
        // Non-RDP disconnected/other session -> rejected for non-admin.
        assert!(!allow_rdp_pipe_session(2, 4, false, false, None, Some("alice")));
    }

    #[test]
    fn elevated_integrity_rid_threshold_matches_high_il() {
        use super::is_elevated_integrity_rid;
        assert!(!is_elevated_integrity_rid(0x1000)); // Low
        assert!(!is_elevated_integrity_rid(0x2000)); // Medium
        assert!(!is_elevated_integrity_rid(0x2100)); // Medium Plus
        assert!(is_elevated_integrity_rid(0x3000)); // High
        assert!(is_elevated_integrity_rid(0x4000)); // System
        assert!(is_elevated_integrity_rid(0x5000)); // Protected Process
    }

    #[test]
    fn foreground_elevated_smoke_does_not_panic() {
        let _ = super::foreground_elevated();
    }
}
