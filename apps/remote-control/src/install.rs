//! `install-service`, `uninstall-service` and `service-status` (admin).
//! Install and uninstall can be run again after a failure; each step skips
//! what is already done.
//!
//! The service runs the exe it was installed from, where it is, with the
//! user's device key, device list and settings where the lobby keeps them:
//! nothing is copied. Older versions copied the exe to Program Files and the
//! data to ProgramData; install and uninstall move the data back and remove
//! those copies.

use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use iroh::EndpointId;
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_BAD_FILE_TYPE, ERROR_INSUFFICIENT_BUFFER, HANDLE, WAIT_OBJECT_0},
        Security::{GetTokenInformation, IsWellKnownSid, TOKEN_QUERY, TOKEN_USER, TokenUser, WinLocalSystemSid},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
            },
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId, WTSQueryUserToken},
            Services::{
                QueryServiceStatusEx, SC_HANDLE, SC_STATUS_PROCESS_INFO, SERVICE_STATUS_PROCESS,
            },
            Threading::{
                CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, GetCurrentProcess, OpenProcess, OpenProcessToken,
                PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                PROCESS_TERMINATE, QueryFullProcessImageNameW, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
            },
        },
    },
    core::PWSTR,
};
use windows_service::{
    service::{ServiceAccess, ServiceErrorControl, ServiceInfo, ServiceStartType, ServiceState, ServiceType},
    service_manager::{ServiceManager, ServiceManagerAccess},
};
use crate::reg::{Key, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

use crate::{
    net,
    service::{SERVICE_NAME, old_data_dir, old_install_dir},
    store::{self, Store},
};

const POLICY_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
const POLICY_VALUE: &str = "SoftwareSASGeneration";
/// Where install keeps the policy value it replaced, for uninstall.
const BACKUP_KEY: &str = r"SOFTWARE\remote-control";
const FIREWALL_RULE: &str = "remote-control-service";
/// Interactive users may start and stop the service (the lobby starts it,
/// its tray menu stops it), only SYSTEM and administrators change or remove it.
const SERVICE_SDDL: &str =
    "D:(A;;CCDCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWRPWPLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)";
/// The lobby, hidden in the tray, at logon while the service is installed.
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "remote-control";

fn require_admin() -> Result<()> {
    if unsafe { windows::Win32::UI::Shell::IsUserAnAdmin() }.as_bool() {
        Ok(())
    } else {
        bail!("needs an elevated (administrator) shell")
    }
}

fn run(program: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(program).args(args).output().with_context(|| format!("run {program}"))?;
    if !out.status.success() {
        bail!(
            "{program} {} failed: {} {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Stops the service if it exists; returns whether it exists.
fn stop_service(mgr: &ServiceManager) -> Result<bool> {
    let Ok(svc) = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP) else {
        return Ok(false);
    };
    if svc.query_status()?.current_state != ServiceState::Stopped {
        let _ = svc.stop();
        wait_stopped(&svc)?;
        println!("  stopped the service");
    }
    Ok(true)
}

fn wait_stopped(svc: &windows_service::service::Service) -> Result<()> {
    for _ in 0..75 {
        if svc.query_status()?.current_state == ServiceState::Stopped {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let state = svc.query_status()?.current_state;
    if state == ServiceState::Stopped {
        return Ok(());
    }
    bail!("timed out waiting for service {SERVICE_NAME} to stop (state: {state:?})")
}

/// The exe in a service command line (`"C:\…\remote-control.exe" service --key …`).
fn exe_of(command: &str) -> PathBuf {
    let c = command.trim();
    if let Some(rest) = c.strip_prefix('"') {
        return PathBuf::from(rest.split('"').next().unwrap_or(rest));
    }
    let lower = c.to_lowercase();
    match lower.find(".exe") {
        Some(i) => PathBuf::from(&c[..i + 4]),
        None => PathBuf::from(c.split(' ').next().unwrap_or(c)),
    }
}

fn service_key_of(command: &std::ffi::OsStr) -> Result<Option<PathBuf>> {
    use clap::Parser;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::{
        Win32::{Foundation::{HLOCAL, LocalFree}, UI::Shell::CommandLineToArgvW},
        core::PCWSTR,
    };

    let split_argv = |units: &[u16]| -> Result<Vec<std::ffi::OsString>> {
        let wide: Vec<u16> = units.iter().copied().chain([0]).collect();
        let mut count = 0;
        // CommandLineToArgvW decodes SCM's Windows quoting; the vector owns its copies.
        unsafe {
            let argv = CommandLineToArgvW(PCWSTR(wide.as_ptr()), &mut count);
            if argv.is_null() {
                return Err(std::io::Error::last_os_error()).context("parse service command line");
            }
            let args: Vec<_> = std::slice::from_raw_parts(argv, count as usize)
                .iter()
                .map(|arg| std::ffi::OsString::from_wide(arg.as_wide()))
                .collect();
            let _ = LocalFree(Some(HLOCAL(argv.cast())));
            Ok(args)
        }
    };

    let parse_cli = |args: Vec<std::ffi::OsString>| -> Result<Option<PathBuf>> {
        let cli = crate::Cli::try_parse_from(args).context("parse service command line")?;
        match cli.cmd {
            Some(crate::Cmd::Desktop(crate::DesktopCmd::Service { key })) => Ok(key),
            _ => bail!("configured command does not start remote-control service"),
        }
    };

    let raw: Vec<u16> = command.encode_wide().collect();
    let trimmed = raw
        .iter()
        .position(|&c| c != b' ' as u16 && c != b'\t' as u16)
        .map_or(&raw[..0], |i| &raw[i..]);
    let first_err = match split_argv(trimmed).and_then(&parse_cli) {
        Ok(key) => return Ok(key),
        Err(e) => e,
    };
    if trimmed.first() != Some(&(b'"' as u16)) {
        for (i, w) in trimmed.windows(4).enumerate() {
            let is_exe = w[0] == b'.' as u16
                && w[1].to_le_bytes() == [w[1] as u8, 0] && (w[1] as u8).eq_ignore_ascii_case(&b'e')
                && w[2].to_le_bytes() == [w[2] as u8, 0] && (w[2] as u8).eq_ignore_ascii_case(&b'x')
                && w[3].to_le_bytes() == [w[3] as u8, 0] && (w[3] as u8).eq_ignore_ascii_case(&b'e');
            let end = i + 4;
            let boundary = trimmed.get(end).is_none_or(|&c| c == b' ' as u16 || c == b'\t' as u16);
            if !is_exe || !boundary { continue; }
            let mut args = vec![std::ffi::OsString::from_wide(&trimmed[..end])];
            let rest = &trimmed[end..];
            if let Some(j) = rest.iter().position(|&c| c != b' ' as u16 && c != b'\t' as u16) {
                if let Ok(more) = split_argv(&rest[j..]) {
                    args.extend(more);
                } else {
                    continue;
                }
            }
            if let Ok(key) = parse_cli(args) {
                return Ok(key);
            }
        }
    }
    Err(first_err)
}

/// Current executable path as tracked by the Windows kernel. Unlike
/// `std::env::current_exe()` (which reads the PEB snapshot taken at process
/// launch), this reflects renames and same-volume moves while running.
pub fn live_exe() -> std::io::Result<PathBuf> {
    let mut buf = vec![0u16; 1024];
    loop {
        let mut len = buf.len() as u32;
        let r = unsafe {
            QueryFullProcessImageNameW(
                GetCurrentProcess(),
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        };
        match r {
            Ok(()) if len > 0 => return Ok(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]))),
            Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() && buf.len() < 32_768 => {
                buf.resize(buf.len() * 2, 0);
            }
            _ => return std::env::current_exe(),
        }
    }
}

/// The exe the installed service runs (`Ok(None)`: confirmed not installed).
pub fn try_service_exe() -> Result<Option<PathBuf>> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let svc = match mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_CONFIG) {
        Ok(svc) => svc,
        Err(windows_service::Error::Winapi(e))
            if e.raw_os_error() == Some(windows::Win32::Foundation::ERROR_SERVICE_DOES_NOT_EXIST.0 as i32) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    Ok(Some(exe_of(&svc.query_config()?.executable_path.to_string_lossy())))
}

pub fn service_exe() -> Option<PathBuf> {
    try_service_exe().ok().flatten()
}

/// The data directory inferred from the installed service's `--key` argument (`None`: no service or no `--key`).
pub fn service_data_dir() -> Option<PathBuf> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).ok()?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_CONFIG).ok()?;
    let cmd = svc.query_config().ok()?.executable_path;
    let key = service_key_of(cmd.as_os_str()).ok()??;
    key.parent().map(Path::to_path_buf)
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// A retired image may still have a live window while the new service starts.
pub fn retired_image(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else { return false };
    let name = name.to_ascii_lowercase();
    name.ends_with(".exe.update-backup") || name.ends_with(".exe.old")
        || name.rsplit_once(".exe.old.").is_some_and(|(_, n)| matches!(n, "1" | "2" | "3" | "4"))
}

/// Whether a running service should silently update SCM from `configured` to
/// `live`: only when the exe was renamed or moved to another `.exe` path and
/// the old configured path no longer exists (so we never overwrite an explicit
/// switch to another copy or an in-place self-update that moved the old file
/// to `.old`).
pub fn should_self_heal_service_exe(live: &Path, configured: &Path) -> bool {
    if same_file(live, configured) {
        return false;
    }
    live.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        && live.is_file()
        && !configured.exists()
}

/// Updates the installed service's binary path and firewall rule in place
/// (leaving start type and other settings untouched). Called by the running
/// service when its own executable is renamed or moved.
pub fn update_service_exe(exe: &Path, user_key: &Path) -> Result<()> {
    use windows::Win32::System::Services::{
        ChangeServiceConfigW, ENUM_SERVICE_TYPE, SC_HANDLE, SERVICE_ERROR, SERVICE_NO_CHANGE, SERVICE_START_TYPE,
    };
    use windows::core::{HSTRING, PCWSTR};

    let cmd = HSTRING::from(format!("\"{}\" service --key \"{}\"", exe.display(), user_key.display()));
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::CHANGE_CONFIG)?;
    unsafe {
        ChangeServiceConfigW(
            SC_HANDLE(svc.raw_handle() as *mut _),
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_START_TYPE(SERVICE_NO_CHANGE),
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR(cmd.as_ptr()),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    }
    .context("update service executable path")?;
    if let Err(e) = add_firewall_rule(exe) {
        crate::log!("service path updated, but firewall rule update failed: {e:#}");
    }
    Ok(())
}

fn is_system(process: HANDLE) -> bool {
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(process, TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut buf = [0u8; 256];
        let mut len = 0u32;
        let ok = GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr().cast()), buf.len() as u32, &mut len).is_ok();
        let _ = CloseHandle(tok);
        if !ok {
            return false;
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        IsWellKnownSid(user.User.Sid, WinLocalSystemSid).as_bool()
    }
}

/// Processes running as SYSTEM from one of `exes` (other than this one and
/// `keep`): helpers of a service that did not stop cleanly. The user's own
/// processes from the same exe (the lobby, session windows) stay.
fn leftover_helpers(exes: &[PathBuf], keep: Option<u32>) -> Vec<u32> {
    let exes: Vec<String> = exes.iter().map(|p| p.to_string_lossy().to_lowercase()).collect();
    let me = std::process::id();
    let mut found = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let pid = e.th32ProcessID;
            if pid != me
                && Some(pid) != keep
                && let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            {
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok()
                    && exes.contains(&String::from_utf16_lossy(&buf[..len as usize]).to_lowercase())
                    && is_system(h)
                {
                    found.push(pid);
                }
                let _ = CloseHandle(h);
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    found
}

fn kill_leftover_helpers(exes: &[PathBuf], keep: Option<u32>) {
    for pid in leftover_helpers(exes, keep) {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                if TerminateProcess(h, 1).is_ok() {
                    let _ = WaitForSingleObject(h, 5000);
                    println!("  ended leftover process {pid}");
                }
                let _ = CloseHandle(h);
            }
        }
    }
}

/// Lets services send Ctrl+Alt+Del; remembers the old value once.
fn set_sas_policy() -> Result<()> {
    let policy = Key::create(HKEY_LOCAL_MACHINE, POLICY_KEY)?;
    let backup = Key::create(HKEY_LOCAL_MACHINE, BACKUP_KEY)?;
    if backup.value_exists("PrevSAS").is_err() && backup.value_exists("PrevSASMissing").is_err() {
        match policy.dword(POLICY_VALUE) {
            Ok(v) => backup.set_dword("PrevSAS", v)?,
            Err(_) => backup.set_dword("PrevSASMissing", 1)?,
        }
    }
    // 1 = services may (3 would also allow ease-of-access apps).
    let v = policy.dword(POLICY_VALUE).unwrap_or(0);
    if v & 1 == 0 {
        policy.set_dword(POLICY_VALUE, v | 1)?;
    }
    println!("  {POLICY_VALUE} = {} (services may send Ctrl+Alt+Del)", v | 1);
    Ok(())
}

fn restore_sas_policy() -> Result<()> {
    let Ok(backup) = Key::open(HKEY_LOCAL_MACHINE, BACKUP_KEY) else { return Ok(()) };
    let policy = Key::create(HKEY_LOCAL_MACHINE, POLICY_KEY)?;
    if let Ok(v) = backup.dword("PrevSAS") {
        policy.set_dword(POLICY_VALUE, v)?;
        println!("  restored {POLICY_VALUE} = {v}");
    } else if backup.value_exists("PrevSASMissing").is_ok() {
        let _ = policy.delete_value(POLICY_VALUE);
        println!("  removed {POLICY_VALUE} (it did not exist before)");
    }
    drop(backup);
    crate::reg::delete_tree(HKEY_LOCAL_MACHINE, BACKUP_KEY)?;
    Ok(())
}

fn remove_firewall_rule() {
    let _ = Command::new("netsh")
        .args(["advfirewall", "firewall", "delete", "rule", &format!("name={FIREWALL_RULE}")])
        .output();
}

/// Without a rule the firewall drops direct connections to the service: it
/// never shows the "allow access" prompt for a program without a desktop.
fn add_firewall_rule(exe: &Path) -> Result<()> {
    // An explicit Windows Firewall Block rule (e.g. from dismissing the initial
    // non-admin prompt) overrides Allow rules, so clear stale Block rules for
    // this exact executable first.
    if let Ok(removed) = crate::doctor::remove_blocking_firewall_rules_for(exe)
        && removed > 0
    {
        println!("  firewall: removed {removed} blocking rule(s) for {}", exe.display());
    }
    remove_firewall_rule();
    run(
        "netsh",
        &[
            "advfirewall",
            "firewall",
            "add",
            "rule",
            &format!("name={FIREWALL_RULE}"),
            "dir=in",
            "action=allow",
            &format!("program={}", exe.display()),
            "enable=yes",
            "profile=any",
        ],
    )?;
    println!("  firewall: allowed incoming connections to {}", exe.display());
    Ok(())
}

/// Whether the service is installed (Some) and running. Needs no admin.
pub fn service_running() -> Option<bool> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).ok()?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS).ok()?;
    Some(svc.query_status().ok()?.current_state == ServiceState::Running)
}

/// Changes the service's start type to automatic (AutoStart) or demand-start (Manual).
pub fn set_auto_start(auto: bool) -> Result<()> {
    use windows::Win32::System::Services::{
        ChangeServiceConfigW, ENUM_SERVICE_TYPE, SC_HANDLE, SERVICE_AUTO_START, SERVICE_DEMAND_START,
        SERVICE_ERROR, SERVICE_NO_CHANGE,
    };
    use windows::core::PCWSTR;

    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::CHANGE_CONFIG)?;
    let start_type = if auto { SERVICE_AUTO_START } else { SERVICE_DEMAND_START };
    unsafe {
        ChangeServiceConfigW(
            SC_HANDLE(svc.raw_handle() as *mut _),
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            start_type,
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    }
    .context("change service start type")?;
    Ok(())
}

/// Whether the current user can stop and start the installed service without UAC.
pub fn can_control_service() -> bool {
    let Ok(mgr) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT) else {
        return false;
    };
    mgr.open_service(SERVICE_NAME, ServiceAccess::STOP | ServiceAccess::START | ServiceAccess::QUERY_STATUS).is_ok()
}

pub fn current_process_is_system() -> bool {
    unsafe { is_system(GetCurrentProcess()) }
}

pub fn process_image_path(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let path = loop {
            let mut len = buf.len() as u32;
            match QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) {
                Ok(()) if len > 0 => break Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]))),
                Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() && buf.len() < 32_768 => {
                    buf.resize(buf.len() * 2, 0);
                }
                _ => break None,
            }
        };
        let _ = CloseHandle(h);
        path
    }
}

/// Returns the PID of the running service process (`None` if not installed or stopped).
pub fn service_pid() -> Option<u32> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).ok()?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS).ok()?;
    let mut ssp = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0u32;
    let buf = unsafe {
        std::slice::from_raw_parts_mut(
            (&mut ssp as *mut SERVICE_STATUS_PROCESS).cast::<u8>(),
            size_of::<SERVICE_STATUS_PROCESS>(),
        )
    };
    unsafe {
        QueryServiceStatusEx(
            SC_HANDLE(svc.raw_handle() as *mut _),
            SC_STATUS_PROCESS_INFO,
            Some(buf),
            &mut needed,
        )
        .ok()?;
    }
    (ssp.dwProcessId != 0).then_some(ssp.dwProcessId)
}

/// Stops the service and waits until both SCM reports `Stopped` and the old
/// service OS process has actually exited. Returns the old service PID if it
/// was running.
pub fn stop_service_and_wait_exit() -> Result<Option<u32>> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP)?;
    let status = svc.query_status()?;
    if status.current_state == ServiceState::Stopped { return Ok(None); }
    let pid = service_pid().context("cannot verify old service PID")?;
    let privileged = current_process_is_system() || unsafe { windows::Win32::UI::Shell::IsUserAnAdmin() }.as_bool();
    let old = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(h) => Some(unsafe { OwnedHandle::from_raw_handle(h.0) }),
        Err(_) if !privileged => None,
        Err(e) => return Err(e.into()),
    };
    // Only retain verified child handles of this still-live service, never kill by filename alone.
    let mut children = vec![];
    if privileged {
        let target = service_exe().context("read service image")?;
        let mut images = vec![target.clone(), crate::update::with_suffix(&target, ".old")];
        for i in 1..5 { images.push(crate::update::with_suffix(&target, &format!(".old.{i}"))); }
        unsafe {
            let snapshot_owner = OwnedHandle::from_raw_handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?.0);
            let snapshot = HANDLE(snapshot_owner.as_raw_handle());
            let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut ok = Process32FirstW(snapshot, &mut entry).is_ok();
            while ok {
                let child = entry.th32ProcessID;
                if entry.th32ParentProcessID == pid && child != std::process::id()
                    && let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, child)
                {
                    let owner = OwnedHandle::from_raw_handle(h.0);
                    if is_system(h) && process_image_path(child).is_some_and(|p| images.iter().any(|i| same_file(i, &p))) {
                        children.push((child, owner));
                    }
                }
                ok = Process32NextW(snapshot, &mut entry).is_ok();
            }
        }
    }
    if status.current_state != ServiceState::StopPending { svc.stop()?; }
    wait_stopped(&svc)?;
    if let Some(old) = old {
        unsafe {
            if WaitForSingleObject(HANDLE(old.as_raw_handle()), 10_000) != WAIT_OBJECT_0 {
                bail!("old service process {pid} did not exit");
            }
        }
    } else {
        for _ in 0..25 {
            if service_pid().is_none() { break; }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    unsafe {
        for (child, h) in children {
            let h = HANDLE(h.as_raw_handle());
            if WaitForSingleObject(h, 500) == WAIT_OBJECT_0 { continue; }
            let stop = OwnedHandle::from_raw_handle(OpenProcess(PROCESS_TERMINATE, false, child)?.0);
            TerminateProcess(HANDLE(stop.as_raw_handle()), 1)?;
            if WaitForSingleObject(h, 5_000) != WAIT_OBJECT_0 { bail!("old helper {child} did not exit"); }
        }
    }
    Ok(Some(pid))
}

/// Starts the service strictly from a stopped state (does NOT ignore
/// `ERROR_SERVICE_ALREADY_RUNNING`) and waits until it reaches `Running`,
/// returning the new service PID.
pub fn start_service_fresh() -> Result<u32> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::START | ServiceAccess::QUERY_STATUS)?;
    svc.start::<&str>(&[]).context("start service")?;
    for _ in 0..50 {
        if svc.query_status()?.current_state == ServiceState::Running
            && let Some(pid) = service_pid()
        {
            return Ok(pid);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let state = svc.query_status()?.current_state;
    bail!("service did not reach Running with a valid PID (state: {state:?})")
}

/// The updater inherits the helper's interactive session. Never reopen a lobby
/// in another user's desktop if the console changed hands during the update.
pub fn active_console_session() -> Result<u32> {
    let mut session = 0;
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }.context("updater session")?;
    if session == 0 || session != unsafe { WTSGetActiveConsoleSessionId() } {
        bail!("no matching interactive console session");
    }
    Ok(session)
}

pub fn spawn_in_active_console_user(exe: &Path, hidden: bool) -> Result<u32> {
    let session = active_console_session()?;
    let mut tok = HANDLE::default();
    unsafe { WTSQueryUserToken(session, &mut tok) }.context("console user unavailable")?;
    let mut env = std::ptr::null_mut();
    let has_env = unsafe { CreateEnvironmentBlock(&mut env, Some(tok), false) }.is_ok();
    let mode = if hidden { "lobby --hidden" } else { "lobby" };
    let cmd_str = format!("\"{}\" {mode}", exe.display());
    let mut cmd: Vec<u16> = cmd_str.encode_utf16().chain([0]).collect();
    let mut desktop: Vec<u16> = "winsta0\\default".encode_utf16().chain([0]).collect();
    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop.as_mut_ptr()),
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    let flags = if has_env { CREATE_UNICODE_ENVIRONMENT } else { Default::default() };
    let res = unsafe {
        CreateProcessAsUserW(
            Some(tok),
            None,
            Some(PWSTR(cmd.as_mut_ptr())),
            None,
            None,
            false,
            flags,
            has_env.then_some(env as *const _),
            None,
            &si,
            &mut pi,
        )
    };
    if has_env {
        unsafe {
            let _ = DestroyEnvironmentBlock(env);
        }
    }
    unsafe {
        let _ = CloseHandle(tok);
    }
    res.context("CreateProcessAsUserW for active console user")?;
    unsafe {
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(pi.dwProcessId)
}

/// Starts the service. Works for an interactive non-admin user once SDDL is set.
pub fn start_service() -> Result<()> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::START)?;
    match svc.start::<&str>(&[]) {
        Ok(()) => Ok(()),
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1056) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Stops the service until the lobby starts it again (its tray menu's 退出).
/// Works for an interactive non-admin user once SDDL is set.
pub fn stop_service_now() -> Result<()> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::STOP | ServiceAccess::QUERY_STATUS)?;
    if svc.query_status()?.current_state != ServiceState::Stopped {
        svc.stop()?;
        wait_stopped(&svc)?;
    }
    Ok(())
}

/// Restarts the installed Windows service from CLI.
pub fn restart_service() -> Result<()> {
    stop_service_and_wait_exit().context("stop service")?;
    let pid = start_service_fresh().context("start service")?;
    println!("Service restarted (pid {pid}).");
    Ok(())
}

/// The lobby starts hidden in the tray at logon (`on`), or not. The lobby
/// sets this itself: the elevated install may run as another user.
pub fn set_autostart(exe: &Path, on: bool) -> Result<()> {
    let want = on.then(|| format!("\"{}\" lobby --hidden", exe.display()));
    sync_run_entry(
        want.as_deref(),
        || Key::open(HKEY_CURRENT_USER, RUN_KEY)?.text(RUN_VALUE),
        || Key::open(HKEY_CURRENT_USER, RUN_KEY)?.value_exists(RUN_VALUE),
        |value| Key::create(HKEY_CURRENT_USER, RUN_KEY)?.set_text(RUN_VALUE, value),
        || Key::open_write(HKEY_CURRENT_USER, RUN_KEY)?.delete_value(RUN_VALUE),
    )?;
    Ok(())
}

fn sync_run_entry(
    want: Option<&str>,
    read_text: impl FnOnce() -> io::Result<String>,
    exists: impl FnOnce() -> io::Result<()>,
    set: impl FnOnce(&str) -> io::Result<()>,
    delete: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if let Some(want) = want {
        match read_text() {
            Ok(current) if current == want => return Ok(()),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(ERROR_BAD_FILE_TYPE.0 as i32) => {}
            Err(e) => return Err(e),
        }
        set(want)
    } else {
        match exists() {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.raw_os_error() == Some(ERROR_BAD_FILE_TYPE.0 as i32) => {}
            Err(e) => return Err(e),
        }
        match delete() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

/// Run elevated by the lobby: the output goes to a file next to the user's
/// key that the lobby reads, since it cannot see this process's console.
pub fn report_to_lobby(user_key: Option<&Path>) -> Result<()> {
    match user_key {
        Some(k) => crate::service::redirect_to(&k.with_file_name("service-setup.log")),
        None => Ok(()),
    }
}

/// An older version's service kept copies of the device list and settings
/// (changed while it ran) in ProgramData: they go back next to the user's
/// key, then its copies of the exe and the data are removed.
fn move_old_copies_back(user_key: &Path) -> Result<()> {
    let old_key = old_data_dir().join("device.key");
    if old_key.exists() {
        if let Some(dir) = user_key.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if !user_key.exists() {
            std::fs::copy(&old_key, user_key).context("copy the device key back")?;
        }
        for (to, from) in [
            (store::devices_path(user_key), store::devices_path(&old_key)),
            (store::settings_path(user_key), store::settings_path(&old_key)),
        ] {
            if from.exists() {
                std::fs::copy(&from, &to).with_context(|| format!("copy {} back", from.display()))?;
            }
        }
        println!("  device list and settings back in {}", user_key.parent().unwrap_or(user_key).display());
    }
    let me = live_exe()?;
    for dir in [old_install_dir(), old_data_dir()] {
        if !dir.exists() || me.starts_with(&dir) {
            continue;
        }
        // A process that just ended may hold its exe or log for a moment.
        let mut r = std::fs::remove_dir_all(&dir);
        for _ in 0..10 {
            if r.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
            r = std::fs::remove_dir_all(&dir);
        }
        r.with_context(|| format!("remove {}", dir.display()))?;
        println!("  removed {} (an older version's copy)", dir.display());
    }
    Ok(())
}

/// The exes a service's helpers may run from: the service's own, this exe (in
/// case it was renamed while running) and an older version's copy.
fn helper_exes() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = service_exe().into_iter().collect();
    if let Ok(me) = live_exe() {
        v.push(me);
    }
    v.push(old_install_dir().join("remote-control.exe"));
    v
}

pub fn install(allow: &[EndpointId], user_key: Option<&Path>, lobby: Option<u32>) -> Result<()> {
    require_admin()?;
    if retired_image(&live_exe()?) {
        bail!("cannot install a retired update backup; reopen the installed application");
    }
    let user_key = user_key.map(Path::to_path_buf).unwrap_or_else(net::default_key_path);
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let exes = helper_exes();
    let exists = stop_service(&mgr)?;
    kill_leftover_helpers(&exes, lobby);
    move_old_copies_back(&user_key)?;
    let id = net::load_key(&user_key)?.public();
    if !allow.is_empty() {
        let mut s = Store::load(&store::devices_path(&user_key))?;
        for a in allow {
            s.add(*a).auto_accept = true;
        }
        s.save()?;
    }
    set_sas_policy()?;
    let exe = live_exe()?;
    add_firewall_rule(&exe)?;

    let info = ServiceInfo {
        name: SERVICE_NAME.into(),
        display_name: "remote-control host".into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe.clone(),
        launch_arguments: vec!["service".into(), "--key".into(), user_key.clone().into_os_string()],
        dependencies: vec![],
        account_name: None,
        account_password: None,
    };
    let access = ServiceAccess::START | ServiceAccess::QUERY_STATUS | ServiceAccess::QUERY_CONFIG | ServiceAccess::CHANGE_CONFIG;
    let svc = if exists {
        let s = mgr.open_service(SERVICE_NAME, access)?;
        // The start type stays as the user set it (开机自动在线).
        let start_type = s.query_config()?.start_type;
        s.change_config(&ServiceInfo { start_type, ..info })?;
        println!("  service {SERVICE_NAME} now runs {}", exe.display());
        s
    } else {
        let s = mgr.create_service(&info, access)?;
        println!("  created service {SERVICE_NAME} (LocalSystem, starts with Windows), running {}", exe.display());
        s
    };
    run("sc.exe", &["sdset", SERVICE_NAME, SERVICE_SDDL])?;
    svc.start::<&str>(&[]).context("start the service")?;
    for _ in 0..25 {
        if svc.query_status()?.current_state == ServiceState::Running {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("  service state: {:?}", svc.query_status()?.current_state);
    println!("  the service uses this computer's device key, device list and settings ({})", user_key.display());
    println!("device id {id}");
    println!("logs: {}", user_key.parent().unwrap_or(&user_key).display());
    Ok(())
}

/// The exe, the device list and settings stay where they are.
pub fn uninstall(user_key: Option<&Path>, lobby: Option<u32>) -> Result<()> {
    require_admin()?;
    let user_key = user_key.map(Path::to_path_buf).unwrap_or_else(net::default_key_path);
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let exes = helper_exes();
    if stop_service(&mgr)? {
        mgr.open_service(SERVICE_NAME, ServiceAccess::DELETE)?.delete()?;
        println!("  deleted service {SERVICE_NAME}");
    } else {
        println!("  service not installed");
    }
    kill_leftover_helpers(&exes, lobby);
    move_old_copies_back(&user_key)?;
    restore_sas_policy()?;
    remove_firewall_rule();
    println!("  removed the firewall rule");
    println!("done.");
    Ok(())
}

pub fn status() -> Result<()> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let key = match mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::QUERY_CONFIG) {
        Ok(s) => {
            println!("service: {:?}", s.query_status()?.current_state);
            let command = s.query_config()?.executable_path;
            println!("command: {}", command.display());
            service_key_of(command.as_os_str())?
                .unwrap_or_else(|| crate::service::old_data_dir().join("device.key"))
        }
        Err(windows_service::Error::Winapi(e))
            if e.raw_os_error() == Some(windows::Win32::Foundation::ERROR_SERVICE_DOES_NOT_EXIST.0 as i32) =>
        {
            println!("service: not installed");
            net::default_key_path()
        }
        Err(e) => return Err(e).context("open service for status"),
    };
    println!("leftover helpers: {:?}", leftover_helpers(&helper_exes(), None));
    println!("key: {}", key.display());
    // Status is observational; net::load_key would create a missing identity.
    let identity = std::fs::read(&key).context("read existing key").and_then(|bytes| {
        let key = bytes.as_slice().try_into().context("key file must be 32 bytes")?;
        Ok(iroh::SecretKey::from_bytes(key))
    });
    match identity {
        Ok(k) => println!("device id {}", k.public()),
        Err(e) => println!("device id: cannot read {} ({e:#})", key.display()),
    }
    if let Ok(s) = Store::load(&store::devices_path(&key)) {
        for d in s.listed() {
            println!("  {} {:<16} {}", d.id, d.name, if d.auto_accept { "my computer" } else { "trusted" });
        }
    }
    let policy = Key::open(HKEY_LOCAL_MACHINE, POLICY_KEY)
        .ok()
        .and_then(|k| k.dword(POLICY_VALUE).ok());
    println!("{POLICY_VALUE}: {policy:?}");
    let recovery = crate::privacy::recovery_path(&key);
    println!("privacy-restore.json: {}", if recovery.try_exists()? { "present" } else { "absent" });
    println!("logs: {}", key.parent().unwrap_or(&key).display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ERROR_BAD_FILE_TYPE, exe_of, live_exe, retired_image, service_key_of, should_self_heal_service_exe, sync_run_entry};
    use std::{io, path::PathBuf};

    #[test]
    fn autostart_enable_only_writes_when_required() {
        let wrong_type = io::Error::from_raw_os_error(ERROR_BAD_FILE_TYPE.0 as i32);
        for (read, writes) in [
            (Ok("wanted".to_owned()), 0),
            (Ok("old".to_owned()), 1),
            (Err(io::ErrorKind::NotFound.into()), 1),
            (Err(wrong_type), 1),
        ] {
            let mut calls = 0;
            sync_run_entry(Some("wanted"), || read, || panic!("unexpected existence check"), |value| {
                assert_eq!(value, "wanted");
                calls += 1;
                Ok(())
            }, || panic!("unexpected delete")).unwrap();
            assert_eq!(calls, writes);
        }
    }

    #[test]
    fn autostart_disable_only_deletes_existing_entries() {
        let wrong_type = io::Error::from_raw_os_error(ERROR_BAD_FILE_TYPE.0 as i32);
        for (exists, deletes) in [
            (Err(io::ErrorKind::NotFound.into()), 0),
            (Ok(()), 1),
            (Err(wrong_type), 1),
        ] {
            let mut calls = 0;
            sync_run_entry(None, || panic!("unexpected text read"), || exists, |_| panic!("unexpected set"), || {
                calls += 1;
                Ok(())
            }).unwrap();
            assert_eq!(calls, deletes);
        }
    }

    #[test]
    fn autostart_propagates_read_denial_without_mutation() {
        for want in [Some("wanted"), None] {
            let e = sync_run_entry(want, || Err(io::ErrorKind::PermissionDenied.into()),
                || Err(io::ErrorKind::PermissionDenied.into()), |_| panic!("unexpected set"),
                || panic!("unexpected delete")).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn autostart_delete_ignores_only_concurrent_removal() {
        for kind in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
            let mut calls = 0;
            let result = sync_run_entry(None, || panic!("unexpected text read"), || Ok(()), |_| panic!("unexpected set"), || {
                calls += 1;
                Err(kind.into())
            });
            assert_eq!(calls, 1);
            assert_eq!(result.err().map(|e| e.kind()), (kind != io::ErrorKind::NotFound).then_some(kind));
        }
    }

    #[test]
    fn exe_of_a_service_command_line() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(
            exe_of(r#""D:\a b\remote-control.exe" service --key "C:\Users\x\device.key""#),
            p(r"D:\a b\remote-control.exe")
        );
        assert_eq!(
            exe_of(r#""C:\Users\x\Downloads\remote-control (1).exe" service --key "C:\Users\x\device.key""#),
            p(r"C:\Users\x\Downloads\remote-control (1).exe")
        );
        assert_eq!(exe_of(r"C:\Program Files\remote-control\remote-control.exe service"), p(r"C:\Program Files\remote-control\remote-control.exe"));
        assert_eq!(exe_of(r"C:\x\rc.EXE"), p(r"C:\x\rc.EXE"));
    }

    #[test]
    fn service_key_from_scm_command() {
        let key = |s: &str| service_key_of(std::ffi::OsStr::new(s)).unwrap();
        assert_eq!(
            key(r#""D:\a b\remote-control.exe" service --key "C:\Users\测试 Account\device.key""#),
            Some(PathBuf::from(r"C:\Users\测试 Account\device.key"))
        );
        assert_eq!(
            key(r"C:\RC\remote-control.exe service --key C:\Data\device.key"),
            Some(PathBuf::from(r"C:\Data\device.key"))
        );
        assert_eq!(
            key(r"C:\Program Files\remote-control\remote-control.exe service --key C:\Data\device.key"),
            Some(PathBuf::from(r"C:\Data\device.key"))
        );
        assert_eq!(
            key(r"C:\foo.exe bar\remote-control.exe service --key C:\Data\device.key"),
            Some(PathBuf::from(r"C:\Data\device.key"))
        );
        assert_eq!(
            key(r"C:\RC\remote-control service --key C:\Data\device.exe"),
            Some(PathBuf::from(r"C:\Data\device.exe"))
        );
        assert_eq!(key(r#""D:\a b\remote-control.exe" service"#), None);
        assert_eq!(
            key(r#"rc.exe service --key="C:\Data Folder\device.key""#),
            Some(PathBuf::from(r"C:\Data Folder\device.key"))
        );
        assert!(service_key_of(std::ffi::OsStr::new("rc.exe service --key")).is_err());
    }

    #[test]
    fn live_exe_matches_running_file() {
        let live = live_exe().expect("live_exe");
        assert!(live.is_file());
        assert_eq!(
            live.canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
    }

    #[test]
    fn self_heal_guards() {
        let root = std::env::temp_dir().join(format!("rc-self-heal-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let renamed = root.join("remote-control.exe");
        let missing_old = root.join("remote-control (1).exe");
        let existing_other = root.join("remote-control-v2.exe");
        let update_backup = root.join("remote-control.exe.old");
        let update_backup_n = root.join("remote-control.exe.old.1");
        assert!(retired_image(&update_backup));
        assert!(retired_image(&update_backup_n));
        assert!(retired_image(&root.join("RC.EXE.update-backup")));
        assert!(!retired_image(&root.join("rc.old.exe")));
        std::fs::write(&renamed, b"exe").unwrap();
        std::fs::write(&existing_other, b"exe").unwrap();
        std::fs::write(&update_backup, b"exe").unwrap();
        std::fs::write(&update_backup_n, b"exe").unwrap();

        // Renamed/moved while old configured path is gone -> should self-heal.
        assert!(should_self_heal_service_exe(&renamed, &missing_old));
        // Already pointing to the same file -> no-op.
        assert!(!should_self_heal_service_exe(&renamed, &renamed));
        // Another copy still exists at the configured path -> do not overwrite.
        assert!(!should_self_heal_service_exe(&renamed, &existing_other));
        // Self-update moved old exe aside to `.old` / `.old.1` -> never self-heal.
        assert!(!should_self_heal_service_exe(&update_backup, &missing_old));
        assert!(!should_self_heal_service_exe(&update_backup_n, &missing_old));

        let _ = std::fs::remove_dir_all(&root);
    }
}