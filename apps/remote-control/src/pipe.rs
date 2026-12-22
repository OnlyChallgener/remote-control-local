//! Local named-pipe request/response: one request message, one answer
//! message per connection. Used between the helper and the service
//! (Ctrl+Alt+Del) and between the lobby and the node in the helper.

use std::{
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Security::{
            Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
            CheckTokenMembership, CreateWellKnownSid, PSECURITY_DESCRIPTOR, PSID, RevertToSelf, SECURITY_ATTRIBUTES,
            TOKEN_QUERY, WinBuiltinAdministratorsSid,
        },
        Storage::FileSystem::{FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile},
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientSessionId, ImpersonateNamedPipeClient,
                PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES,
                PIPE_WAIT, SetNamedPipeHandleState,
            },
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{CreateEventW, GetCurrentProcessId, GetCurrentThread, OpenThreadToken, WaitForSingleObject},
        },
    },
    core::HSTRING,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// SYSTEM and Administrators.
    Admins,
    /// Also the user signed in on this process's session (the lobby).
    SessionUser,
    /// SYSTEM and the user who runs this process.
    Owner,
}

const BUF: u32 = 256 * 1024;
const MAX_REQ_BYTES: usize = 4 * 1024 * 1024;

struct Handle(HANDLE);

struct LocalAllocation(HLOCAL);
impl Drop for LocalAllocation {
    fn drop(&mut self) { unsafe { let _ = LocalFree(Some(self.0)); } }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

// The handle is only used by the thread that owns it.
unsafe impl Send for Handle {}

const WORKERS: usize = 8;
const PEER_IO: Duration = Duration::from_secs(5);

/// An error after connecting must not cause the caller to replay a mutation on a different node.
#[derive(Debug)]
pub(crate) struct Connected(anyhow::Error);
impl std::fmt::Display for Connected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "connected pipe: {:#}", self.0)
    }
}
impl std::error::Error for Connected {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> { Some(self.0.as_ref()) }
}

// Each pending native operation borrows both OVERLAPPED and its buffer. On timeout
// cancellation must complete before either goes out of scope.
fn transfer(
    h: HANDLE, deadline: Instant,
    start: impl FnOnce(*mut OVERLAPPED, *mut u32) -> windows::core::Result<()>,
) -> Result<(usize, bool)> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() { return Err(io::Error::from(io::ErrorKind::TimedOut).into()); }
    let event = Handle(unsafe { CreateEventW(None, true, false, None)? });
    let mut ov = OVERLAPPED { hEvent: event.0, ..Default::default() };
    let mut n = 0;
    let status = match start(&mut ov, &mut n) {
        Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => unsafe {
            let ms = deadline.saturating_duration_since(Instant::now()).as_millis().min(u32::MAX as u128 - 1) as u32;
            let result = WaitForSingleObject(event.0, ms);
            if result != WAIT_OBJECT_0 {
                let error = if result == WAIT_TIMEOUT { io::Error::from(io::ErrorKind::TimedOut) } else { io::Error::last_os_error() };
                let _ = CancelIoEx(h, Some(&ov));
                let _ = GetOverlappedResult(h, &ov, &mut n, true);
                return Err(error.into());
            }
            GetOverlappedResult(h, &ov, &mut n, false)
        },
        Ok(()) => unsafe { GetOverlappedResult(h, &ov, &mut n, false) },
        status => status,
    };
    match status {
        Ok(()) => Ok((n as usize, false)),
        Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => Ok((n as usize, true)),
        Err(e) => Err(e.into()),
    }
}

fn read_message(h: HANDLE, deadline: Instant, limit: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let (n, more) = transfer(h, deadline, |ov, n| unsafe { ReadFile(h, Some(&mut buf), Some(n), Some(ov)) })?;
        // A message-mode read returns MORE_DATA only after filling the supplied buffer.
        let n = if more { buf.len() } else { n };
        anyhow::ensure!(n <= buf.len() && n <= limit - out.len(), "pipe message too large");
        out.extend_from_slice(&buf[..n]);
        if !more { return Ok(out); }
    }
}

fn write_message(h: HANDLE, msg: &[u8], deadline: Instant) -> Result<()> {
    let (n, more) = transfer(h, deadline, |ov, n| unsafe { WriteFile(h, Some(msg), Some(n), Some(ov)) })?;
    anyhow::ensure!(!more && n == msg.len(), "short pipe write");
    Ok(())
}

/// Checks whether the connected named-pipe client's token has an enabled
/// Builtin Administrators membership.
///
/// Must be called **after** reading at least one byte from `pipe`; Windows
/// rejects `ImpersonateNamedPipeClient` with `ERROR_CANNOT_IMPERSONATE` (1368)
/// before the server has read from the pipe.
fn client_token_is_admin(pipe: HANDLE) -> Result<bool> {
    unsafe {
        ImpersonateNamedPipeClient(pipe).context("ImpersonateNamedPipeClient")?;
        let mut tok = HANDLE::default();
        let open_res = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut tok);
        RevertToSelf().expect("pipe worker must revert impersonation before handling other clients");
        open_res.context("OpenThreadToken")?;
        let _tok_guard = Handle(tok);
        let mut sid_buf = [0u8; 68];
        let mut sid_len = sid_buf.len() as u32;
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            None,
            Some(PSID(sid_buf.as_mut_ptr() as *mut _)),
            &mut sid_len,
        )
        .context("CreateWellKnownSid")?;
        let mut member = windows::core::BOOL(0);
        CheckTokenMembership(Some(tok), PSID(sid_buf.as_mut_ptr() as *mut _), &mut member)
            .context("CheckTokenMembership")?;
        Ok(member.as_bool())
    }
}

fn client_is_admin(pipe: HANDLE) -> bool {
    client_token_is_admin(pipe).unwrap_or(false)
}

fn access_sddl(access: Access) -> &'static str {
    match access {
        Access::Admins => "D:P(A;;GA;;;SY)(A;;GA;;;BA)S:(ML;;NWNX;;;HI)",
        // IU (Interactive Users) + S-1-5-14 (Remote Interactive Logon / RDP);
        // the session/user/admin policy below narrows access to this session or active RDP owner.
        Access::SessionUser => "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)(A;;GRGW;;;S-1-5-14)S:(ML;;NWNX;;;ME)",
        Access::Owner => "D:P(A;;GA;;;SY)(A;;GA;;;OW)S:(ML;;NWNX;;;ME)",
    }
}

/// A single acceptor and a fixed pool; the kernel reports busy when all instances are occupied.
pub fn serve(name: &str, access: Access, handler: impl Fn(&str) -> String + Send + Sync + 'static) -> Result<()> {
    let sddl = access_sddl(access);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut sd, None)
            .context("security descriptor")?;
    }
    let _descriptor = LocalAllocation(HLOCAL(sd.0));
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };
    let mut my_session = 0u32;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut my_session)?; }
    let handler = std::sync::Arc::new(handler);
    let (tx, rx) = mpsc::sync_channel::<(Handle, Option<u32>, Instant)>(0);
    let rx = Arc::new(Mutex::new(rx));
    for _ in 0..WORKERS {
        let (rx, handler) = (rx.clone(), handler.clone());
        std::thread::Builder::new().name("pipe-worker".into()).spawn(move || loop {
            let job = rx.lock().unwrap().recv();
            let Ok((h, session, deadline)) = job else { return };
            let Ok(req) = read_message(h.0, deadline, MAX_REQ_BYTES) else { continue };
            if session.is_some_and(|s| s != my_session && s != 0 && !crate::desktop::allow_rdp_pipe_session(
                s, my_session, crate::desktop::session_is_active_rdp(s), client_is_admin(h.0),
                crate::desktop::session_username(my_session).as_deref(), crate::desktop::session_username(s).as_deref(),
            )) { continue; }
            let Ok(request) = std::str::from_utf8(&req) else { continue };
            let response = handler(request.trim());
            if write_message(h.0, response.as_bytes(), Instant::now() + PEER_IO).is_ok() {
                // No unbounded FlushFileBuffers. The client closes after one complete
                // response message; keep the handle alive until then, within a deadline.
                let mut byte = [0u8];
                let _ = transfer(h.0, Instant::now() + PEER_IO, |ov, n| unsafe {
                    ReadFile(h.0, Some(&mut byte), Some(n), Some(ov))
                });
            }
        })?;
    }
    drop(rx);
    let wname = HSTRING::from(name);
    loop {
        let h = unsafe {
            CreateNamedPipeW(
                &wname,
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                BUF,
                BUF,
                0,
                Some(&sa),
            )
        };
        if h.is_invalid() {
            break Err(windows::core::Error::from_thread()).context("CreateNamedPipeW");
        }
        let h = Handle(h);
        let event = Handle(unsafe { CreateEventW(None, true, false, None)? });
        let mut ov = OVERLAPPED { hEvent: event.0, ..Default::default() };
        let connected = match unsafe { ConnectNamedPipe(h.0, Some(&mut ov)) } {
            Ok(()) => true,
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                unsafe { GetOverlappedResult(h.0, &ov, &mut 0, true) }.is_ok()
            }
            Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
        };
        if !connected {
            continue;
        }
        let client_session = if access == Access::SessionUser {
            let mut s = u32::MAX;
            if unsafe { GetNamedPipeClientSessionId(h.0, &mut s) }.is_err() {
                continue;
            }
            Some(s)
        } else {
            None
        };
        if tx.send((h, client_session, Instant::now() + PEER_IO)).is_err() {
            break Err(anyhow!("pipe workers stopped"));
        }
    }
}

/// Sends and receives one message within the caller's total time budget.
pub fn call(name: &str, msg: &str, wait: Duration) -> Result<String> {
    let until = Instant::now() + wait;
    let f = loop {
        match std::fs::OpenOptions::new().read(true).write(true).custom_flags(FILE_FLAG_OVERLAPPED.0).open(name) {
            Ok(f) => break f,
            // All instances busy (231) or the server between instances.
            Err(e) if e.raw_os_error() == Some(231) && std::time::Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(anyhow!("{name}: {e}")),
        }
    };
    let exchange = || -> Result<String> {
        let h = HANDLE(f.as_raw_handle());
        unsafe { SetNamedPipeHandleState(h, Some(&PIPE_READMODE_MESSAGE), None, None)?; }
        write_message(h, msg.as_bytes(), until)?;
        let out = read_message(h, until, MAX_REQ_BYTES * 8)?;
        anyhow::ensure!(!out.is_empty(), "empty reply (connection closed)");
        Ok(String::from_utf8(out)?)
    };
    exchange().map_err(|e| {
        let closed = e.downcast_ref::<windows::core::Error>().is_some_and(|e| {
            use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED};
            [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED].iter().any(|c| e.code() == c.to_hresult())
        });
        Connected(if closed { e.context("server closed pipe before reply completed") } else { e }).into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Storage::FileSystem::FlushFileBuffers;

    #[test]
    fn real_pool_handles_multichunk_messages_and_reply_deadlines() {
        let name = format!(r"\\.\pipe\rc-test-deadline-{}", std::process::id());
        let server = name.clone();
        std::thread::spawn(move || serve(&server, Access::Owner, |req| {
            if req == "late" { std::thread::sleep(Duration::from_millis(500)); }
            req.to_owned()
        }).unwrap());
        let ready = Instant::now() + Duration::from_secs(3);
        while call(&name, "ready", Duration::from_secs(1)).is_err() {
            assert!(Instant::now() < ready);
            std::thread::sleep(Duration::from_millis(10));
        }
        let large = "0123456789".repeat(60001);
        assert!(call(&name, &large, Duration::from_secs(3)).is_ok_and(|s| s == large));
        let e = call(&name, "late", Duration::from_millis(100)).unwrap_err();
        assert!(e.is::<Connected>());
        assert!(e.chain().any(|e| e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::TimedOut)), "{e:#}");
        assert_eq!(call(&name, "next", Duration::from_secs(1)).unwrap(), "next");
    }

    #[test]
    fn call_errors_when_server_disconnects_without_reply() {
        let name = format!(r"\\.\pipe\rc-test-empty-drop-{}", std::process::id());
        let srv_name = name.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let wname = HSTRING::from(srv_name.as_str());
            let h = unsafe {
                CreateNamedPipeW(
                    &wname,
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    BUF,
                    BUF,
                    0,
                    None,
                )
            };
            assert!(!h.is_invalid());
            let h = Handle(h);
            let _ = tx.send(());
            let _ = unsafe { ConnectNamedPipe(h.0, None) };
            // Drop immediately without reading or replying, mimicking session rejection.
            drop(h);
        });
        rx.recv().unwrap();
        let err = call(&name, "peek", Duration::from_secs(1)).unwrap_err();
        assert!(err.to_string().contains("closed") || err.to_string().contains("empty"), "{err:#}");
        t.join().unwrap();
    }

    #[test]
    fn session_user_sddl_and_post_read_impersonation_succeed() {
        // Verify SDDL including S-1-5-14 (Remote Interactive Logon / RDP) compiles cleanly
        // and that `client_token_is_admin` succeeds AFTER `read_message` (not ERROR_CANNOT_IMPERSONATE).
        let name = format!(r"\\.\pipe\rc-test-impersonate-{}", std::process::id());
        let srv_name = name.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let mut sd = PSECURITY_DESCRIPTOR::default();
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    &HSTRING::from(access_sddl(Access::SessionUser)),
                    SDDL_REVISION_1,
                    &mut sd,
                    None,
                )
                .expect("SessionUser SDDL must parse");
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: false.into(),
            };
            let wname = HSTRING::from(srv_name.as_str());
            let h = unsafe {
                CreateNamedPipeW(
                    &wname,
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    BUF,
                    BUF,
                    0,
                    Some(&sa),
                )
            };
            assert!(!h.is_invalid(), "CreateNamedPipeW with SessionUser SDDL failed");
            let h = Handle(h);
            let _ = tx.send(());
            let _ = unsafe { ConnectNamedPipe(h.0, None) };
            let mut req = [0u8; 4];
            let mut n = 0;
            unsafe { ReadFile(h.0, Some(&mut req), Some(&mut n), None) }.unwrap();
            assert_eq!((n, &req), (4, b"ping"));
            // Must return Ok(bool) rather than Err(ERROR_CANNOT_IMPERSONATE).
            let is_admin = client_token_is_admin(h.0).expect("ImpersonateNamedPipeClient after read must succeed");
            let reply = format!("ok\t{is_admin}");
            let mut written = 0u32;
            unsafe {
                let _ = WriteFile(h.0, Some(reply.as_bytes()), Some(&mut written), None);
                let _ = FlushFileBuffers(h.0);
                let _ = LocalFree(Some(HLOCAL(sd.0)));
            }
        });
        rx.recv().unwrap();
        let reply = call(&name, "ping", Duration::from_secs(1)).expect("pipe::call");
        assert!(reply == "ok\ttrue" || reply == "ok\tfalse", "unexpected reply: {reply}");
        t.join().unwrap();
    }
}
