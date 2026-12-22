//! Service mode. `remote-control service` is started by the SCM as SYSTEM in
//! session 0, which has no screen. It keeps one helper (`remote-control
//! helper`, the real host with desktop following on) alive in the active
//! console session, as SYSTEM so the helper may open the Winlogon desktop, and
//! answers Ctrl+Alt+Del requests on a pipe: SendSAS only works when called by
//! a service. The helper runs the node (`node`) with the user's device key,
//! device list and settings where the lobby keeps them (`--key`, set by
//! install); the service and the helper log next to them.

use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::Write,
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU8, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT},
        Security::{
            DuplicateTokenEx, SecurityIdentification, SetTokenInformation, TOKEN_ALL_ACCESS, TokenPrimary,
            TokenSessionId,
        },
        System::{
            Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle},
            LibraryLoader::{GetProcAddress, LoadLibraryW},
            RemoteDesktop::WTSGetActiveConsoleSessionId,
            Threading::{
                CREATE_NO_WINDOW, CreateEventW, CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess,
                OpenProcessToken, PROCESS_INFORMATION, ResetEvent, STARTUPINFOW, SetEvent, TerminateProcess,
                WaitForSingleObject,
            },
        },
    },
    core::{BOOL, HSTRING, PWSTR, s, w},
};
use windows_service::{
    define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
        SessionChangeReason,
    },
    service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle},
    service_dispatcher,
};

use crate::{goaway, log, pipe};

pub const SERVICE_NAME: &str = "remote-control";
const SVC_PIPE: &str = r"\\.\pipe\remote-control-svc";

fn known_folder(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(fallback))
}

/// Where older versions put a copy of the exe (`C:\Program Files\remote-control`).
pub fn old_install_dir() -> PathBuf {
    known_folder("ProgramFiles", r"C:\Program Files").join("remote-control")
}

/// Where older versions kept the service's copies of the key, device list
/// and settings, and its logs (`C:\ProgramData\remote-control`).
pub fn old_data_dir() -> PathBuf {
    known_folder("ProgramData", r"C:\ProgramData").join("remote-control")
}

/// The device key the service and its helper use (`--key`).
static KEY: OnceLock<PathBuf> = OnceLock::new();

/// The service's or the helper's `--key`; without one (a service installed
/// by an older version), the old data folder's.
pub fn set_key(key: Option<PathBuf>) -> &'static Path {
    KEY.get_or_init(|| key.unwrap_or_else(|| old_data_dir().join("device.key")))
}

pub fn key_path() -> PathBuf {
    set_key(None).to_path_buf()
}

/// The folder of the key: the service's and the helper's logs go there too.
pub fn data_dir() -> PathBuf {
    key_path().parent().map_or_else(old_data_dir, Path::to_path_buf)
}

/// Sends stdout and stderr (`log!`, tracing) to `<data dir>\<name>.log`;
/// the service and the helper have no console. Keeps one older file.
pub fn redirect_output(name: &str) -> Result<()> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{name}.log"));
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 4 << 20) {
        let _ = std::fs::rename(&path, dir.join(format!("{name}.old.log")));
    }
    redirect_to(&path)?;
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    log!(
        "==== {name} started {:04}-{:02}-{:02} {:02}:{:02}:{:02}, pid {}",
        t.wYear,
        t.wMonth,
        t.wDay,
        t.wHour,
        t.wMinute,
        t.wSecond,
        std::process::id()
    );
    Ok(())
}

static LOG_FILE: Mutex<Option<File>> = Mutex::new(None);

/// Writes `line` directly to the active log file (flushing immediately) when
/// [`redirect_to`] has been called, avoiding reliance on `SetStdHandle` alone
/// for GUI (`windows_subsystem = "windows"`) processes. Returns `true` if written.
pub fn write_log_line(line: &str) -> bool {
    let Ok(mut guard) = LOG_FILE.lock() else {
        return false;
    };
    let Some(f) = guard.as_mut() else {
        return false;
    };
    let _ = writeln!(f, "{line}");
    let _ = f.flush();
    true
}

/// Sends stdout and stderr to the end of `path`, and registers an explicit
/// file sink for `log!(...)` so output is flushed reliably even in GUI processes.
pub fn redirect_to(path: &std::path::Path) -> Result<()> {
    let f = OpenOptions::new().create(true).append(true).open(path)?;
    if let Ok(cloned) = f.try_clone()
        && let Ok(mut guard) = LOG_FILE.lock()
    {
        *guard = Some(cloned);
    }
    unsafe {
        let h = HANDLE(f.as_raw_handle());
        SetStdHandle(STD_OUTPUT_HANDLE, h)?;
        SetStdHandle(STD_ERROR_HANDLE, h)?;
    }
    // The handle now belongs to the process's standard output.
    std::mem::forget(f);
    Ok(())
}

/// Asks the service to press Ctrl+Alt+Del (from the helper or any admin process).
pub fn request_sas() -> Result<()> {
    let r = pipe::call(SVC_PIPE, "sas", Duration::from_secs(2)).context("Ctrl+Alt+Del needs the service (install-service)")?;
    if r != "ok" {
        bail!("service: {r}");
    }
    Ok(())
}

define_windows_service!(ffi_service_main, service_main);

/// The SCM entry point; fails when started from a console.
pub fn run(key: Option<PathBuf>) -> Result<()> {
    set_key(key);
    service_dispatcher::start(SERVICE_NAME, ffi_service_main).context("only the service manager can start this")
}

fn service_main(_args: Vec<OsString>) {
    let _ = redirect_output("service");
    if let Err(e) = run_service() {
        log!("service error: {e:#}");
    }
}

/// `supervise` runs until this is not `RUN`.
const RUN: u8 = 0;
const STOP: u8 = 1;
const SHUTDOWN: u8 = 2;

static STATUS: OnceLock<ServiceStatusHandle> = OnceLock::new();

fn status(state: ServiceState, accept: ServiceControlAccept) -> ServiceStatus {
    let pending = state == ServiceState::StopPending;
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accept,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: u32::from(pending),
        // Stopping takes up to ~8.5 s (500 ms poll, 3 s for the helper, 5 s after a kill).
        wait_hint: Duration::from_secs(if pending { 10 } else { 5 }),
        process_id: None,
    }
}

/// Said at once on a stop request: a caller like `Restart-Service` that sees
/// the service still running after 2 s reports a failure and never starts it again.
fn stop_pending() {
    if let Some(h) = STATUS.get() {
        let _ = h.set_service_status(status(ServiceState::StopPending, ServiceControlAccept::empty()));
    }
}

fn run_service() -> Result<()> {
    let stop = Arc::new(AtomicU8::new(RUN));
    let stop2 = stop.clone();
    let logoff_session = Arc::new(AtomicU32::new(u32::MAX));
    let logoff2 = logoff_session.clone();
    let handle = service_control_handler::register(SERVICE_NAME, move |ev| match ev {
        ServiceControl::Stop => {
            let _ = stop2.compare_exchange(RUN, STOP, Ordering::SeqCst, Ordering::SeqCst);
            stop_pending();
            ServiceControlHandlerResult::NoError
        }
        // Preshutdown comes first, while the network still works.
        ServiceControl::Preshutdown | ServiceControl::Shutdown => {
            stop2.store(SHUTDOWN, Ordering::SeqCst);
            stop_pending();
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::SessionChange(param) => {
            match param.reason {
                SessionChangeReason::SessionLogoff | SessionChangeReason::SessionTerminate => {
                    logoff2.store(param.notification.session_id, Ordering::SeqCst);
                }
                SessionChangeReason::ConsoleConnect => {
                    logoff2.store(u32::MAX, Ordering::SeqCst);
                }
                _ => {}
            }
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    let _ = STATUS.set(handle);
    let accept = ServiceControlAccept::STOP
        | ServiceControlAccept::SHUTDOWN
        | ServiceControlAccept::PRESHUTDOWN
        | ServiceControlAccept::SESSION_CHANGE;
    handle.set_service_status(status(ServiceState::Running, accept))?;

    std::thread::spawn(|| {
        let r = pipe::serve(SVC_PIPE, pipe::Access::Admins, |req| {
            let r = match req {
                "sas" => send_sas(),
                _ => return "error: unknown request".into(),
            };
            log!("request '{req}': {r:?}");
            match r {
                Ok(()) => "ok".into(),
                Err(e) => format!("error: {e:#}"),
            }
        });
        log!("pipe ended: {r:?}");
    });

    supervise(&stop, &logoff_session);
    log!("service stopping");
    handle.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty()))?;
    Ok(())
}

/// The events `goaway` in the helper waits on.
struct StopEvents {
    stop: HANDLE,
    shutdown: HANDLE,
    handoff: HANDLE,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopReason {
    Stop,
    Shutdown,
    Handoff,
}

impl StopEvents {
    fn create() -> Result<StopEvents> {
        let ev = |name: &str| unsafe { CreateEventW(None, true, false, &HSTRING::from(name)) }.with_context(|| format!("create {name}"));
        Ok(StopEvents {
            stop: ev(goaway::HELPER_STOP)?,
            shutdown: ev(goaway::HELPER_SHUTDOWN)?,
            handoff: ev(goaway::HELPER_HANDOFF)?,
        })
    }

    fn reset(&self) {
        unsafe {
            let _ = ResetEvent(self.stop);
            let _ = ResetEvent(self.shutdown);
            let _ = ResetEvent(self.handoff);
        }
    }
}

/// Decides whether the helper should hand off when the active console session
/// changes. Ignores brief `u32::MAX` (`0xFFFFFFFF`) glitches during lock/unlock
/// session transitions (requiring 4 consecutive 500 ms ticks = 2 s before
/// treating console as genuinely absent), while immediately handing off once a
/// distinct valid console session appears.
fn should_handoff_console(helper_session: u32, console: u32, no_console_ticks: &mut u8) -> bool {
    if console == helper_session {
        *no_console_ticks = 0;
        return false;
    }
    if console == u32::MAX {
        *no_console_ticks = no_console_ticks.saturating_add(1);
        return *no_console_ticks >= 4;
    }
    *no_console_ticks = 0;
    true
}

/// Keeps SCM's service binary path and firewall rule in sync if the user
/// renames or moves the running executable on the same volume.
fn sync_service_exe(last_exe: &mut Option<PathBuf>, next_try: &mut Instant) {
    let Ok(live) = crate::install::live_exe() else { return };
    if last_exe.as_ref() == Some(&live) || Instant::now() < *next_try {
        return;
    }
    let Some(configured) = crate::install::service_exe() else {
        *last_exe = Some(live);
        return;
    };
    if !crate::install::should_self_heal_service_exe(&live, &configured) {
        if crate::install::same_file(&live, &configured) {
            *last_exe = Some(live);
        } else {
            *next_try = Instant::now() + Duration::from_secs(5);
        }
        return;
    }
    match crate::install::update_service_exe(&live, &key_path()) {
        Ok(()) => {
            log!("service executable moved/renamed: updated service path to {}", live.display());
            *last_exe = Some(live);
        }
        Err(e) => {
            log!("updating service executable path to {} failed: {e:#}", live.display());
            *next_try = Instant::now() + Duration::from_secs(10);
        }
    }
}

/// Safety cap for suppressing respawns into a session reported as logging off.
const LOGOFF_WAIT_CAP: Duration = Duration::from_secs(15);

/// Returns true while `console` still points to a session that is signing out,
/// preventing `supervise` from respawning the helper into a dying session and
/// triggering `quick_deaths` backoff.
fn should_wait_logoff_console(console: u32, logoff_wait: Option<(u32, Duration)>) -> bool {
    logoff_wait.is_some_and(|(sid, elapsed)| sid == console && elapsed < LOGOFF_WAIT_CAP)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HelperExitAction {
    /// Session is logging off while console still points to it: hold respawn
    /// until the console switches away (or `LOGOFF_WAIT_CAP`), keeping `handoff.txt`.
    WaitLogoff,
    /// Console already moved to a new session: respawn into the new session at once.
    ImmediateHandoff,
    /// Unexpected exit in the active session: apply `quick_deaths` backoff.
    Backoff,
}

fn classify_helper_exit(
    helper_session: u32,
    exit_code: u32,
    console: u32,
    logoff_wait_session: Option<u32>,
    logging_off: u32,
) -> HelperExitAction {
    let is_logoff_exit = exit_code == goaway::LOGOFF_HANDOFF_EXIT as u32
        || logoff_wait_session == Some(helper_session)
        || logging_off == helper_session;
    if console != helper_session && console != u32::MAX {
        HelperExitAction::ImmediateHandoff
    } else if is_logoff_exit {
        HelperExitAction::WaitLogoff
    } else {
        HelperExitAction::Backoff
    }
}

/// Keeps a helper running in the active console session until `stop`. A user
/// switch or a remote desktop session takes the console to another session;
/// the helper follows it. A helper that keeps dying is restarted more slowly.
fn supervise(stop: &AtomicU8, logoff_session: &AtomicU32) {
    let events = match StopEvents::create() {
        Ok(e) => Some(e),
        Err(e) => {
            log!("{e:#}: the helper will be killed without telling its viewers");
            None
        }
    };
    let mut helper: Option<Helper> = None;
    let mut quick_deaths = 0u32;
    let mut next_try = Instant::now();
    let mut last_err = String::new();
    let mut last_exe: Option<PathBuf> = None;
    let mut next_path_heal = Instant::now();
    let mut no_console_ticks = 0u8;
    let mut logoff_wait: Option<(u32, Instant)> = None;
    while stop.load(Ordering::SeqCst) == RUN {
        sync_service_exe(&mut last_exe, &mut next_path_heal);
        let console = unsafe { WTSGetActiveConsoleSessionId() };
        let logging_off = logoff_session.load(Ordering::SeqCst);
        if logging_off != u32::MAX && logoff_wait.is_none_or(|(s, _)| s != logging_off) {
            logoff_wait = Some((logging_off, Instant::now()));
        }
        if let Some((sid, since)) = logoff_wait
            && (sid != console || since.elapsed() >= LOGOFF_WAIT_CAP)
        {
            logoff_wait = None;
            let _ = logoff_session.compare_exchange(sid, u32::MAX, Ordering::SeqCst, Ordering::SeqCst);
        }
        if let Some(h) = helper.take() {
            if let Some(code) = h.exit_code() {
                let lived = h.started.elapsed();
                no_console_ticks = 0;
                match classify_helper_exit(h.session, code, console, logoff_wait.map(|(s, _)| s), logging_off) {
                    HelperExitAction::WaitLogoff => {
                        log!(
                            "helper in session {} exited for logoff handoff (code {code}) after {:.0} s",
                            h.session,
                            lived.as_secs_f64()
                        );
                        if logoff_wait.is_none_or(|(s, _)| s != h.session) {
                            logoff_wait = Some((h.session, Instant::now()));
                        }
                        quick_deaths = 0;
                        next_try = Instant::now();
                    }
                    HelperExitAction::ImmediateHandoff => {
                        log!(
                            "helper in session {} exited as console moved to {console} (code {code}) after {:.0} s",
                            h.session,
                            lived.as_secs_f64()
                        );
                        quick_deaths = 0;
                        next_try = Instant::now();
                    }
                    HelperExitAction::Backoff => {
                        log!("helper in session {} exited with code {code} after {:.0} s", h.session, lived.as_secs_f64());
                        quick_deaths = if lived < Duration::from_secs(10) { quick_deaths + 1 } else { 0 };
                        next_try = Instant::now() + Duration::from_secs(1 << quick_deaths.min(5));
                    }
                }
            } else if should_handoff_console(h.session, console, &mut no_console_ticks) {
                log!("console moved from session {} to {console}: handing off the helper", h.session);
                no_console_ticks = 0;
                h.stop(events.as_ref(), StopReason::Handoff);
            } else {
                helper = Some(h);
            }
        }
        let waiting_logoff = should_wait_logoff_console(console, logoff_wait.map(|(s, t)| (s, t.elapsed())));
        if helper.is_none() && console != u32::MAX && !waiting_logoff && Instant::now() >= next_try {
            if let Some(e) = &events {
                e.reset();
            }
            match Helper::spawn(console) {
                Ok(h) => {
                    log!("helper started in session {console}, pid {}", h.pid);
                    last_err.clear();
                    no_console_ticks = 0;
                    helper = Some(h);
                }
                Err(e) => {
                    let s = format!("{e:#}");
                    if s != last_err {
                        log!("starting the helper in session {console} failed: {s} (retrying)");
                        last_err = s;
                    }
                    next_try = Instant::now() + Duration::from_secs(5);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if let Some(h) = helper {
        let reason = if stop.load(Ordering::SeqCst) == SHUTDOWN { StopReason::Shutdown } else { StopReason::Stop };
        h.stop(events.as_ref(), reason);
    }
}

struct Helper {
    session: u32,
    pid: u32,
    process: HANDLE,
    started: Instant,
}

impl Helper {
    /// Starts `remote-control helper` in `session` with a copy of the
    /// service's SYSTEM token, on the interactive window station.
    fn spawn(session: u32) -> Result<Helper> {
        let exe = crate::install::live_exe()?;
        let cmd = format!("\"{}\" helper --key \"{}\"", exe.display(), key_path().display());
        let mut cmd: Vec<u16> = cmd.encode_utf16().chain([0]).collect();
        let mut desktop: Vec<u16> = "winsta0\\default".encode_utf16().chain([0]).collect();
        unsafe {
            let mut tok = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut tok).context("OpenProcessToken")?;
            let mut dup = HANDLE::default();
            let r = DuplicateTokenEx(tok, TOKEN_ALL_ACCESS, None, SecurityIdentification, TokenPrimary, &mut dup);
            let _ = CloseHandle(tok);
            r.context("DuplicateTokenEx")?;
            let r = SetTokenInformation(dup, TokenSessionId, &session as *const u32 as *const _, 4)
                .context("SetTokenInformation(TokenSessionId)");
            if let Err(e) = r {
                let _ = CloseHandle(dup);
                return Err(e);
            }
            let si = STARTUPINFOW {
                cb: size_of::<STARTUPINFOW>() as u32,
                lpDesktop: PWSTR(desktop.as_mut_ptr()),
                ..Default::default()
            };
            let mut pi = PROCESS_INFORMATION::default();
            let r = CreateProcessAsUserW(
                Some(dup),
                None,
                Some(PWSTR(cmd.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW,
                None,
                None,
                &si,
                &mut pi,
            );
            let _ = CloseHandle(dup);
            r.context("CreateProcessAsUserW")?;
            let _ = CloseHandle(pi.hThread);
            Ok(Helper { session, pid: pi.dwProcessId, process: pi.hProcess, started: Instant::now() })
        }
    }

    fn exit_code(&self) -> Option<u32> {
        unsafe {
            if WaitForSingleObject(self.process, 0) == WAIT_TIMEOUT {
                return None;
            }
            let mut code = 0u32;
            let _ = GetExitCodeProcess(self.process, &mut code);
            Some(code)
        }
    }

    fn kill(self) {
        unsafe {
            let _ = TerminateProcess(self.process, 0);
            let _ = WaitForSingleObject(self.process, 5000);
        }
    }

    /// Asks the helper to close its sessions with a reason and exit; kills
    /// it if it has not within `STOP_WAIT`.
    fn stop(self, events: Option<&StopEvents>, reason: StopReason) {
        const STOP_WAIT: u32 = 3000;
        if let Some(e) = events {
            let t = Instant::now();
            let ev = match reason {
                StopReason::Stop => e.stop,
                StopReason::Shutdown => e.shutdown,
                StopReason::Handoff => e.handoff,
            };
            unsafe {
                let _ = SetEvent(ev);
                if WaitForSingleObject(self.process, STOP_WAIT) != WAIT_TIMEOUT {
                    return log!("helper exited {} ms after the {reason:?} request", t.elapsed().as_millis());
                }
            }
            log!("helper still running {STOP_WAIT} ms after the {reason:?} request: killing it");
        }
        self.kill();
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.process);
        }
    }
}

/// Ctrl+Alt+Del through sas.dll. Windows ignores it unless the
/// SoftwareSASGeneration policy (set by install) allows services to send it.
fn send_sas() -> Result<()> {
    unsafe {
        let lib = LoadLibraryW(w!("sas.dll")).context("load sas.dll")?;
        let f = GetProcAddress(lib, s!("SendSAS")).context("SendSAS not found")?;
        let f: extern "system" fn(BOOL) = std::mem::transmute(f);
        f(false.into());
    }
    Ok(())
}

/// Lets the console user's programs call into this process's COM objects:
/// Explorer, pasting files the other side copied, reads them from the data
/// object the helper (SYSTEM) put on the clipboard. COM's default lets only
/// SYSTEM and administrators in. Local calls only, from SYSTEM,
/// administrators and interactive users at medium integrity or above.
/// Before any other COM use in the process.
pub fn allow_com_from_user() -> Result<()> {
    use windows::Win32::{
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityDescriptorDacl,
            GetSecurityDescriptorGroup, GetSecurityDescriptorOwner, GetSecurityDescriptorSacl, InitializeSecurityDescriptor,
            PSECURITY_DESCRIPTOR, PSID, SECURITY_DESCRIPTOR, SetSecurityDescriptorDacl, SetSecurityDescriptorGroup,
            SetSecurityDescriptorOwner, SetSecurityDescriptorSacl, ACL,
        },
        System::Com::{
            COINIT_MULTITHREADED, CoInitializeEx, CoInitializeSecurity, EOAC_NONE, RPC_C_AUTHN_LEVEL_DEFAULT,
            RPC_C_IMP_LEVEL_IDENTIFY,
        },
    };
    // COM_RIGHTS_EXECUTE | COM_RIGHTS_EXECUTE_LOCAL; NX: no calls from below medium.
    let sddl = w!("O:SYG:SYD:(A;;0x3;;;SY)(A;;0x3;;;BA)(A;;0x3;;;IU)S:(ML;;NX;;;ME)");
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().context("CoInitializeEx")?;
        let mut rel = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, &mut rel, None).context("security descriptor")?;
        // COM wants it in absolute form; both are kept for the life of the process.
        let abs: &'static mut SECURITY_DESCRIPTOR = Box::leak(Box::default());
        let sd = PSECURITY_DESCRIPTOR(abs as *mut SECURITY_DESCRIPTOR as *mut _);
        InitializeSecurityDescriptor(sd, 1)?;
        let (mut present, mut defaulted) = (BOOL(0), BOOL(0));
        let mut acl: *mut ACL = std::ptr::null_mut();
        GetSecurityDescriptorDacl(rel, &mut present, &mut acl, &mut defaulted)?;
        SetSecurityDescriptorDacl(sd, true, Some(acl), false)?;
        let mut sacl: *mut ACL = std::ptr::null_mut();
        GetSecurityDescriptorSacl(rel, &mut present, &mut sacl, &mut defaulted)?;
        SetSecurityDescriptorSacl(sd, present.as_bool(), Some(sacl), false)?;
        let mut sid = PSID::default();
        GetSecurityDescriptorOwner(rel, &mut sid, &mut defaulted)?;
        SetSecurityDescriptorOwner(sd, Some(sid), false)?;
        GetSecurityDescriptorGroup(rel, &mut sid, &mut defaulted)?;
        SetSecurityDescriptorGroup(sd, Some(sid), false)?;
        CoInitializeSecurity(
            Some(sd),
            -1,
            None,
            None,
            RPC_C_AUTHN_LEVEL_DEFAULT,
            RPC_C_IMP_LEVEL_IDENTIFY,
            None,
            EOAC_NONE,
            None,
        )
        .context("CoInitializeSecurity")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        HelperExitAction, LOGOFF_WAIT_CAP, classify_helper_exit, should_handoff_console, should_wait_logoff_console,
    };
    use crate::goaway;

    #[test]
    fn console_handoff_debounces_transient_no_console_and_switches_immediately_on_new_session() {
        let mut ticks = 0u8;
        assert!(!should_handoff_console(1, 1, &mut ticks));
        // Transient u32::MAX glitches during lock/unlock transitions do not kill the helper.
        assert!(!should_handoff_console(1, u32::MAX, &mut ticks));
        assert!(!should_handoff_console(1, u32::MAX, &mut ticks));
        assert!(!should_handoff_console(1, u32::MAX, &mut ticks));
        // Returning to same session resets counter.
        assert!(!should_handoff_console(1, 1, &mut ticks));
        assert_eq!(ticks, 0);
        // Persistent u32::MAX (4 ticks = 2 s) triggers handoff.
        for _ in 0..3 {
            assert!(!should_handoff_console(1, u32::MAX, &mut ticks));
        }
        assert!(should_handoff_console(1, u32::MAX, &mut ticks));
        // Moving to a distinct valid session hands off immediately.
        ticks = 0;
        assert!(should_handoff_console(1, 2, &mut ticks));
    }

    #[test]
    fn logoff_wait_blocks_only_dying_session_until_console_moves_or_cap() {
        assert!(should_wait_logoff_console(1, Some((1, Duration::from_secs(1)))));
        assert!(!should_wait_logoff_console(2, Some((1, Duration::from_secs(1)))));
        assert!(!should_wait_logoff_console(1, Some((1, LOGOFF_WAIT_CAP))));
        assert!(!should_wait_logoff_console(1, None));
    }

    #[test]
    fn classify_helper_exit_handles_logoff_before_scm_and_fast_console_switch() {
        let handoff = goaway::LOGOFF_HANDOFF_EXIT as u32;
        // WM_ENDSESSION exited before SCM delivered SessionLogoff while console is still session 1:
        // must hold respawn so the dying session never steals handoff.txt.
        assert_eq!(classify_helper_exit(1, handoff, 1, None, u32::MAX), HelperExitAction::WaitLogoff);
        // Transient u32::MAX console during logoff also waits without crash backoff.
        assert_eq!(classify_helper_exit(1, handoff, u32::MAX, None, u32::MAX), HelperExitAction::WaitLogoff);
        // SessionLogoff + ConsoleConnect already moved console to session 2 before the 500ms tick:
        // respawn into session 2 immediately with zero backoff.
        assert_eq!(classify_helper_exit(1, 0, 2, None, u32::MAX), HelperExitAction::ImmediateHandoff);
        assert_eq!(classify_helper_exit(1, handoff, 2, Some(1), u32::MAX), HelperExitAction::ImmediateHandoff);
        // SCM SessionLogoff already armed logoff_wait even if Windows killed the helper with another code.
        assert_eq!(classify_helper_exit(1, 1, 1, Some(1), u32::MAX), HelperExitAction::WaitLogoff);
        // Genuine unexpected exit in the still-active session uses backoff.
        assert_eq!(classify_helper_exit(1, 1, 1, None, u32::MAX), HelperExitAction::Backoff);
    }
}
