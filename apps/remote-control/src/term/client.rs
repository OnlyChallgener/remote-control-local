use std::sync::{OnceLock, atomic::Ordering};

use anyhow::{Result, anyhow, bail};
use iroh::endpoint::{Connection, RecvStream, SendStream};

use super::protocol::{
    ALPN, ERROR, Frame, OPEN, Open, READY, READY_V2, WAITING, decode_hex_32, read_frame,
    read_frame_io, write_frame, write_frame_io,
};
use crate::{
    i18n::{is_en, tr},
    net, node,
};

/// One request to the running node; its answer without the `ok`.
fn ask(req: &str) -> Result<String> {
    #[cfg(not(win_mac_desktop))]
    let a = node::call(req).map_err(|e| anyhow!("cannot contact the local node (start remote-control host): {e:#}"))?;
    #[cfg(windows)]
    let a = node::call(req).map_err(|_| {
        anyhow!(
            "{}",
            tr(
                "remote-control 没在运行：先打开大厅窗口（或装后台服务）",
                "remote-control is not running: open the lobby window first (or install the background service)",
            )
        )
    })?;
    #[cfg(target_os = "macos")]
    let a = node::call(req).map_err(|_| {
        anyhow!(
            "{}",
            tr(
                "remote-control 没在运行：先打开大厅窗口",
                "remote-control is not running: open the lobby window first",
            )
        )
    })?;
    match a.split_once('\t') {
        Some(("ok", rest)) => Ok(rest.to_string()),
        Some((_, e)) => bail!("{e}"),
        None => bail!("unexpected answer {a:?}"),
    }
}

/// A device the lobby shows: (id, name, status).
pub fn devices() -> Result<Vec<(iroh::EndpointId, String, String)>> {
    let snap = ask("peek")?;
    Ok(snap
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.first() == Some(&"dev") && f.len() >= 10).then(|| (f[1].parse().ok(), f[9].to_string(), f[5].to_string()))
        })
        .filter_map(|(id, name, status)| Some((id?, name, status)))
        .collect())
}

/// The device `query` names: its id or the start of it, or its name (whole, else a unique part).
pub fn find(query: &str) -> Result<(iroh::EndpointId, String)> {
    let all = devices()?;
    let q = query.trim().to_lowercase();
    if let Ok(id) = q.parse::<iroh::EndpointId>()
        && !all.iter().any(|d| d.0 == id)
    {
        return Ok((id, id.fmt_short().to_string()));
    }
    let by = |f: &dyn Fn(&(iroh::EndpointId, String, String)) -> bool| -> Vec<(iroh::EndpointId, String)> {
        all.iter().filter(|d| f(d)).map(|d| (d.0, d.1.clone())).collect()
    };
    for hits in [
        by(&|d| d.0.to_string() == q),
        by(&|d| d.1.to_lowercase() == q),
        if q.len() >= 4 { by(&|d| d.0.to_string().starts_with(&q)) } else { Vec::new() },
        by(&|d| d.1.to_lowercase().contains(&q)),
    ] {
        match hits.len() {
            0 => continue,
            1 => return Ok(hits[0].clone()),
            _ => {
                if is_en() {
                    let list = hits.iter().map(|h| h.1.as_str()).collect::<Vec<_>>().join(", ");
                    bail!("\"{query}\" matched multiple devices: {list}; specify the full name or device ID");
                } else {
                    let list = hits.iter().map(|h| h.1.as_str()).collect::<Vec<_>>().join("、");
                    bail!("「{query}」对上了好几台：{list}；写全名或设备码");
                }
            }
        }
    }
    let names: Vec<&str> = all.iter().map(|d| d.1.as_str()).collect();
    if is_en() {
        let list = if names.is_empty() { "(none)".to_string() } else { names.join(", ") };
        bail!("Device \"{query}\" not found. Known devices: {list}");
    } else {
        let list = if names.is_empty() { "（没有设备）".to_string() } else { names.join("、") };
        bail!("找不到「{query}」。已知设备：{list}");
    }
}

/// A request the host has admitted over a direct QUIC connection.
pub struct Session {
    pub ep: iroh::Endpoint,
    pub conn: Connection,
    pub send: SendStream,
    pub recv: RecvStream,
    pub is_v2: bool,
}

/// A request routed through the local running node's pooled QUIC connection.
pub struct PooledSession {
    pub send: tokio::net::tcp::OwnedWriteHalf,
    pub recv: tokio::net::tcp::OwnedReadHalf,
    pub is_v2: bool,
}

/// Unified client transport: pooled via local node (zero cold-start handshake) or direct fallback.
pub enum Transport {
    Direct(Session),
    Pooled(PooledSession),
}

impl Transport {
    pub fn is_v2(&self) -> bool {
        match self {
            Transport::Direct(s) => s.is_v2,
            Transport::Pooled(s) => s.is_v2,
        }
    }

    pub async fn read_frame(&mut self) -> Result<Option<Frame>> {
        match self {
            Transport::Direct(s) => read_frame(&mut s.recv).await,
            Transport::Pooled(s) => read_frame_io(&mut s.recv).await,
        }
    }

    pub async fn write_frame(&mut self, kind: u8, payload: &[u8]) -> Result<()> {
        match self {
            Transport::Direct(s) => write_frame(&mut s.send, kind, payload).await,
            Transport::Pooled(s) => write_frame_io(&mut s.send, kind, payload).await,
        }
    }

    pub async fn finish_send(&mut self) {
        match self {
            Transport::Direct(s) => {
                let _ = s.send.finish();
            }
            Transport::Pooled(s) => {
                use tokio::io::AsyncWriteExt;
                let _ = s.send.shutdown().await;
            }
        }
    }

    pub async fn close(self) {
        match self {
            Transport::Direct(s) => bye(&s.conn, &s.ep).await,
            // Dropping the local TCP stream closes only this bi-stream; the node keeps the QUIC connection pooled.
            Transport::Pooled(_) => {}
        }
    }
}

/// Attempts to open a pooled stream through the local running node's loopback proxy.
/// Returns `Ok(None)` when the local node is an older version without proxy support
/// or pooling is disabled via `RC_NO_POOL=1`.
async fn try_connect_pooled(id: iroh::EndpointId, open: &Open) -> Result<Option<Transport>> {
    use tokio::io::AsyncWriteExt;
    if std::env::var("RC_NO_POOL").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        || std::env::var_os("RC_TEST_ADDR").is_some()
    {
        return Ok(None);
    }
    let Ok(info) = ask("term-proxy") else {
        return Ok(None);
    };
    let Some((addr_str, token_hex)) = info.trim().split_once('\t') else {
        return Ok(None);
    };
    let Some(token) = decode_hex_32(token_hex) else {
        return Ok(None);
    };
    let stream = match tokio::net::TcpStream::connect(addr_str).await {
        Ok(s) => s,
        Err(_) => return Ok(None),
    };
    let _ = stream.set_nodelay(true);
    let (mut recv, mut send) = stream.into_split();
    send.write_all(&token).await?;
    send.write_all(id.as_bytes()).await?;
    write_frame_io(&mut send, OPEN, &open.encode()).await?;
    loop {
        match read_frame_io(&mut recv).await {
            Ok(Some((READY, payload))) => {
                let is_v2 = payload.starts_with(READY_V2);
                return Ok(Some(Transport::Pooled(PooledSession { send, recv, is_v2 })));
            }
            // `\r`: the shell's console is raw (no carriage return at a line end).
            Ok(Some((WAITING, _))) => eprintln!(
                "{}\r",
                tr(
                    "等对方在弹窗里点【允许控制】……",
                    "Waiting for the remote user to click \"Allow Control\" in the popup...",
                )
            ),
            Ok(Some((ERROR, b))) => bail!("{}", String::from_utf8_lossy(&b)),
            Ok(Some(_)) => {}
            Ok(None) => bail!("{}", tr("对方结束了连接", "remote peer closed the connection")),
            Err(e) => return Err(e),
        }
    }
}

/// Connects via the local node's connection pool if available, else falls back to a direct connection.
pub async fn connect_session(id: iroh::EndpointId, open: Open) -> Result<Transport> {
    if let Some(t) = try_connect_pooled(id, &open).await? {
        return Ok(t);
    }
    Ok(Transport::Direct(connect(id, open).await?))
}

/// Ends the connection so the host learns at once, not at the idle timeout.
pub(super) async fn bye(conn: &Connection, ep: &iroh::Endpoint) {
    conn.close(0u32.into(), b"bye");
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), ep.close()).await;
}

/// The connection the console handler ends.
static ON_EXIT: OnceLock<(Connection, iroh::Endpoint, tokio::runtime::Handle)> = OnceLock::new();

/// Closing the terminal window (or Ctrl+C on a command, signing out) ends the
/// process without unwinding, so `bye` never runs and the host keeps the
/// session, and its bar, until the idle timeout. The handler says goodbye
/// first, then lets Windows end the process as before.
#[cfg(windows)]
fn bye_on_console_exit(conn: &Connection, ep: &iroh::Endpoint) {
    unsafe extern "system" fn on_console(_ctrl: u32) -> windows::core::BOOL {
        if let Some((conn, ep, rt)) = ON_EXIT.get() {
            rt.block_on(bye(conn, ep));
        }
        false.into()
    }
    if ON_EXIT.set((conn.clone(), ep.clone(), tokio::runtime::Handle::current())).is_ok() {
        unsafe {
            let _ = windows::Win32::System::Console::SetConsoleCtrlHandler(Some(on_console), true);
        }
    }
}

#[cfg(unix)]
static EXIT_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// Unix: closing the terminal window sends SIGHUP (and `kill` SIGTERM); the
/// raw terminal passes Ctrl+C to the remote shell as a key. Says goodbye, then
/// ends the process as the signal would have.
#[cfg(unix)]
fn bye_on_console_exit(conn: &Connection, ep: &iroh::Endpoint) {
    extern "C" fn on_signal(sig: libc::c_int) {
        let fd = EXIT_PIPE.load(Ordering::Relaxed);
        if fd >= 0 {
            let b = sig as u8;
            unsafe { libc::write(fd, &b as *const u8 as *const libc::c_void, 1) };
        }
    }
    if ON_EXIT.set((conn.clone(), ep.clone(), tokio::runtime::Handle::current())).is_err() {
        return;
    }
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    EXIT_PIPE.store(fds[1], Ordering::Relaxed);
    for sig in [libc::SIGHUP, libc::SIGTERM, libc::SIGINT] {
        unsafe { libc::signal(sig, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
    let read_fd = fds[0];
    std::thread::spawn(move || {
        let mut b = 0u8;
        loop {
            let n = unsafe { libc::read(read_fd, &mut b as *mut u8 as *mut libc::c_void, 1) };
            if n == 1 {
                break;
            }
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        if let Some((conn, ep, rt)) = ON_EXIT.get() {
            rt.block_on(bye(conn, ep));
        }
        unsafe {
            libc::signal(b as i32, libc::SIG_DFL);
            libc::raise(b as i32);
        }
    });
}

/// Connects to `id` with a session key of its own (and the node's proof for it), as a session window does, and opens `open`.
pub async fn connect(id: iroh::EndpointId, mut open: Open) -> Result<Session> {
    use std::time::Duration;
    let dial = ask(&format!("dial\t{id}"))?;
    let f: Vec<&str> = dial.split('\t').collect();
    let list = |i: usize| -> Vec<&str> { f.get(i).map_or(Vec::new(), |s| s.split(',').filter(|x| !x.is_empty()).collect()) };
    let mut addrs: Vec<std::net::SocketAddr> = list(0).iter().filter_map(|a| a.parse().ok()).collect();
    // For tests: a direct address the node does not know.
    if let Ok(a) = std::env::var("RC_TEST_ADDR")
        && let Ok(a) = a.parse()
    {
        addrs.insert(0, a);
    }
    let via: Vec<iroh::RelayUrl> = list(1).iter().filter_map(|a| a.parse().ok()).collect();
    let own: Vec<iroh::RelayUrl> = list(2).iter().filter_map(|a| a.parse().ok()).collect();
    let public = f.get(3) != Some(&"0");
    let key = iroh::SecretKey::generate();
    let proof = ask(&format!("proof\t{}", key.public()))?;
    let relays = net::Relays { own: own.clone(), public, theirs: via.clone(), token: Some(proof.clone()), keep: false };
    let ep = net::viewer_endpoint(key, &relays, true, None).await?;
    let mut via = via;
    if via.is_empty() {
        via = own;
        if public && via.is_empty() {
            via.extend(net::public_relays());
        }
    }
    let outcome = net::connect_with_fallback(&ep, id, &addrs, &via, &[], ALPN, Duration::from_secs(15), || None).await;
    // This is a separate endpoint. An id-only clear could erase newer node
    // routes. connect_with_fallback already invalidated this socket's stale IPs.
    let conn = match outcome.result {
        net::DialResult::Connected(c) => c,
        net::DialResult::Failed(e) if format!("{e:#}").contains("no application protocol") || format!("{e:#}").contains("ALPN") => {
            bail!(
                "{}",
                tr(
                    "对方的 remote-control 版本太旧，没有终端功能，请对方更新",
                    "The remote peer's remote-control version is too old and lacks terminal support; ask them to update",
                )
            )
        }
        net::DialResult::Failed(e) if !format!("{e:#}").contains("timed out") => {
            bail!("{}{e:#}", tr("连不上对方：", "Could not connect to peer: "))
        }
        _ => bail!(
            "{}",
            tr(
                "连不上对方：没有回应（对方没开机、没联网、睡着了，或者找不到通路）",
                "Could not connect to peer: no response (device may be powered off, offline, asleep, or unreachable)",
            )
        ),
    };
    bye_on_console_exit(&conn, &ep);
    let refused = |conn: &Connection, e: &dyn std::fmt::Display| match conn.close_reason() {
        Some(iroh::endpoint::ConnectionError::ApplicationClosed(c)) => anyhow!("{}", crate::net::close_text(c.error_code.into_inner() as u32)),
        _ => anyhow!("{}{e}", tr("连接断开：", "Connection lost: ")),
    };
    let (mut send, mut recv) = conn.open_bi().await.map_err(|e| refused(&conn, &e))?;
    open.proof = proof;
    write_frame(&mut send, OPEN, &open.encode()).await.map_err(|e| refused(&conn, &e))?;
    loop {
        match read_frame(&mut recv).await {
            Ok(Some((READY, payload))) => {
                let is_v2 = payload.starts_with(READY_V2);
                return Ok(Session { ep, conn, send, recv, is_v2 });
            }
            // `\r`: the shell's console is raw (no carriage return at a line end).
            Ok(Some((WAITING, _))) => eprintln!(
                "{}\r",
                tr(
                    "等对方在弹窗里点【允许控制】……",
                    "Waiting for the remote user to click \"Allow Control\" in the popup...",
                )
            ),
            Ok(Some(_)) => {}
            Ok(None) => return Err(refused(&conn, &tr("对方结束了连接", "remote peer closed the connection"))),
            Err(e) => return Err(refused(&conn, &e)),
        }
    }
}

pub(super) fn runtime() -> Result<tokio::runtime::Runtime> {
    crate::stats::QUIET.store(true, Ordering::Relaxed);
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}
