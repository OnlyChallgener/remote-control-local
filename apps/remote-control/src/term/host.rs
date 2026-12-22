use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use anyhow::{Result, anyhow, bail};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use tokio::sync::{mpsc::Sender, oneshot};

#[cfg(win_mac_desktop)]
use super::protocol::DATA;
use super::protocol::{
    CHUNK, DONE, END, ERROR, EXIT, EXIT_TIMEOUT, Fields, Frame, INPUT, INPUT_END,
    MAX_SCRIPT_BYTES, OUTPUT, Open, READY, READY_V2, RESIZE, SCRIPT, SCRIPT_END, STDERR, TIMEOUT,
    What, read_frame, recv_tree_limited, send_tree_filtered, size_text, write_frame,
};
use crate::{
    i18n::tr,
    term_proc::{self, Pty},
};

/// Writes the frames from the returned sender to `send`, in order; finishes the stream when all senders are gone.
fn writer(mut send: SendStream) -> Sender<Frame> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Frame>(64);
    tokio::spawn(async move {
        while let Some((k, p)) = rx.recv().await {
            if write_frame(&mut send, k, &p).await.is_err() {
                return;
            }
        }
        let _ = send.finish();
        let _ = send.stopped().await;
    });
    tx
}

/// Never keep the writer alive across a blocking pipe read. After cancellation
/// keep draining to EOF so `ClosePseudoConsole` cannot deadlock.
fn pump(
    mut from: impl Read + Send + 'static,
    kind: u8,
    out: &Sender<Frame>,
    cancel: Arc<AtomicBool>,
    sent: Arc<AtomicU64>,
) -> oneshot::Receiver<()> {
    let out = out.downgrade();
    let (done, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; CHUNK];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            if cancel.load(Ordering::Relaxed) {
                continue;
            }
            let Some(tx) = out.upgrade() else { continue };
            let mut frame = (kind, buf[..n].to_vec());
            while !cancel.load(Ordering::Relaxed) {
                match tx.try_send(frame) {
                    Ok(()) => {
                        sent.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                    Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                        cancel.store(true, Ordering::Relaxed);
                        break;
                    }
                    Err(tokio::sync::mpsc::error::TrySendError::Full(f)) => {
                        frame = f;
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                }
            }
        }
        let _ = done.send(());
    });
    rx
}

/// A process outside the job can keep the output pipes open forever. Its EOF
/// must never hold the stream, and with it the host's hosting slot. Output
/// still flowing, or waiting for a slow client (`out` full), is not cut.
const PUMP_DRAIN: std::time::Duration = std::time::Duration::from_secs(5);

async fn join_pumps(pumps: [oneshot::Receiver<()>; 2], cancel: &AtomicBool, sent: &AtomicU64, out: Option<&Sender<Frame>>) {
    let join = async move {
        for pump in pumps {
            if pump.await.is_err() {
                crate::log!("exec: output pump panicked");
            }
        }
    };
    tokio::pin!(join);
    let mut last = sent.load(Ordering::Relaxed);
    while tokio::time::timeout(PUMP_DRAIN, &mut join).await.is_err() {
        let now = sent.load(Ordering::Relaxed);
        if now != last || out.is_some_and(|o| o.capacity() == 0) {
            last = now;
            continue;
        }
        cancel.store(true, Ordering::Relaxed);
        crate::log!("exec: output idle but still open {} s after the command ended; returning without waiting", PUMP_DRAIN.as_secs());
        return;
    }
}

#[test]
fn idle_open_pipes_release_writer_and_blocking_pool() {
    use std::time::Duration;
    use tokio::time::timeout;

    let rt = tokio::runtime::Builder::new_current_thread().enable_time().max_blocking_threads(1).build().unwrap();
    rt.block_on(async {
        let (out, mut rx) = tokio::sync::mpsc::channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let sent = Arc::new(AtomicU64::new(0));
        let (stdout, _stdout_open) = std::io::pipe().unwrap();
        let (stderr, _stderr_open) = std::io::pipe().unwrap();
        let pumps = [
            pump(stdout, OUTPUT, &out, cancel.clone(), sent.clone()),
            pump(stderr, STDERR, &out, cancel.clone(), sent.clone()),
        ];
        let grace = Duration::from_secs(2);
        let start = std::time::Instant::now();
        timeout(PUMP_DRAIN + grace, join_pumps(pumps, &cancel, &sent, Some(&out))).await.unwrap();
        assert!(start.elapsed() >= PUMP_DRAIN);
        assert!(cancel.load(Ordering::Relaxed));
        drop(out);
        assert_eq!(timeout(grace, rx.recv()).await.unwrap(), None);
        timeout(grace, tokio::task::spawn_blocking(|| ())).await.unwrap().unwrap();
    });
}

/// Outcome of `serve()` for audit logging.
#[derive(Clone, Debug, Default)]
pub struct ServeOutcome {
    pub exit_code: Option<u32>,
    pub timed_out: bool,
}

/// Serves an admitted request until it is done or the client goes.
pub async fn serve(
    open: Open,
    conn: Connection,
    send: SendStream,
    recv: RecvStream,
    service: bool,
    ai_admin: bool,
    #[cfg(win_mac_desktop)]
    vdisplay: Option<crate::vdisplay::VirtualDisplayManager>,
) -> Result<ServeOutcome> {
    let out = writer(send);
    out.send((READY, READY_V2.to_vec())).await?;
    match open.what {
        What::Shell => {
            serve_shell(open, conn, out, recv, service).await?;
            Ok(ServeOutcome::default())
        }
        What::Exec => serve_exec(open, conn, out, recv, service, ai_admin).await,
        What::Put => {
            serve_put(open, out, recv, service, ai_admin).await?;
            Ok(ServeOutcome::default())
        }
        What::Get => {
            serve_get(open, out, service, ai_admin).await?;
            Ok(ServeOutcome::default())
        }
        #[cfg(win_mac_desktop)]
        What::Gui => serve_gui(open, out, vdisplay).await,
        #[cfg(not(win_mac_desktop))]
        What::Gui => {
            out.send((STDERR, b"GUI requests are unavailable on this headless host\n".to_vec())).await?;
            out.send(exit_frame(1)).await?;
            Ok(ServeOutcome { exit_code: Some(1), timed_out: false })
        }
    }
}

#[cfg(win_mac_desktop)]
async fn serve_gui(
    open: Open,
    out: Sender<Frame>,
    vdisplay: Option<crate::vdisplay::VirtualDisplayManager>,
) -> Result<ServeOutcome> {
    let req: crate::agent_gui::GuiReq = match serde_json::from_str(&open.text) {
        Ok(r) => r,
        Err(e) => {
            let _ = out.send((STDERR, format!("bad gui request: {e}\n").into_bytes())).await;
            let _ = out.send(exit_frame(1)).await;
            return Ok(ServeOutcome { exit_code: Some(1), timed_out: false });
        }
    };
    let res = tokio::task::spawn_blocking(move || crate::agent_gui::execute(req, vdisplay)).await?;
    match res {
        Ok(resp) => {
            let meta = serde_json::to_vec(&resp.json)?;
            for chunk in meta.chunks(CHUNK) {
                out.send((OUTPUT, chunk.to_vec())).await?;
            }
            if let Some(bin) = resp.binary {
                for chunk in bin.chunks(CHUNK) {
                    out.send((DATA, chunk.to_vec())).await?;
                }
            }
            out.send(exit_frame(0)).await?;
            Ok(ServeOutcome { exit_code: Some(0), timed_out: false })
        }
        Err(e) => {
            let _ = out.send((STDERR, format!("{e:#}\n").into_bytes())).await;
            let _ = out.send(exit_frame(1)).await;
            Ok(ServeOutcome { exit_code: Some(1), timed_out: false })
        }
    }
}

fn exit_frame(code: u32) -> Frame {
    (EXIT, code.to_be_bytes().to_vec())
}

async fn serve_shell(open: Open, conn: Connection, out: Sender<Frame>, mut recv: RecvStream, service: bool) -> Result<()> {
    let (pty, io) = match tokio::task::spawn_blocking(move || Pty::spawn(service, open.cols, open.rows)).await? {
        Ok(pair) => pair,
        Err(e) => {
            out.send((OUTPUT, format!("Cannot start interactive shell: {e:#}\r\n").into_bytes())).await?;
            out.send(exit_frame(1)).await?;
            return Ok(());
        }
    };
    let pty = Arc::new(pty);
    let cancel = Arc::new(AtomicBool::new(false));
    let reader = pump(io.output, OUTPUT, &out, cancel.clone(), Arc::default());
    let (keys, keys_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let mut input = io.input;
    std::thread::spawn(move || {
        for k in keys_rx {
            if input.write_all(&k).is_err() {
                break;
            }
        }
    });
    let mut waiter = {
        let pty = pty.clone();
        tokio::task::spawn_blocking(move || pty.wait())
    };
    loop {
        tokio::select! {
            code = &mut waiter => {
                reader.await?;
                out.send(exit_frame(code.unwrap_or(1))).await?;
                return Ok(());
            }
            _ = conn.closed() => {
                cancel.store(true, Ordering::Relaxed);
                drop(out);
                pty.kill();
                let _ = waiter.await;
                reader.await?;
                return Ok(());
            }
            f = read_frame(&mut recv) => match f {
                Ok(Some((INPUT, b))) => {
                    let _ = keys.send(b);
                }
                Ok(Some((RESIZE, b))) => {
                    let mut f = Fields::new(&b);
                    if let (Ok(c), Ok(r)) = (f.u16(), f.u16()) {
                        let _ = pty.resize(c, r);
                    }
                }
                Ok(Some(_)) => {}
                _ => {
                    cancel.store(true, Ordering::Relaxed);
                    drop(out);
                    pty.kill();
                    let _ = waiter.await;
                    reader.await?;
                    return Ok(());
                }
            }
        }
    }
}

async fn serve_exec(
    open: Open,
    conn: Connection,
    out: Sender<Frame>,
    mut recv: RecvStream,
    service: bool,
    ai_admin: bool,
) -> Result<ServeOutcome> {
    let elevated = open.is_elevated();
    if elevated && service && !ai_admin {
        let msg = tr(
            "目标设备未允许 AI 管理员提权（可在被控端执行 remote-control set ai-admin on 开启）",
            "Remote host has AI admin elevation disabled (enable via `remote-control set ai-admin on`)",
        );
        let _ = out.send((STDERR, format!("{msg}\n").into_bytes())).await;
        let _ = out.send(exit_frame(1)).await;
        return Ok(ServeOutcome { exit_code: Some(1), timed_out: false });
    }

    let mut text = open.text.clone();
    if open.is_script_stdin() {
        let mut buf = Vec::new();
        loop {
            match read_frame(&mut recv).await? {
                Some((SCRIPT, chunk)) => {
                    if buf.len() + chunk.len() > MAX_SCRIPT_BYTES {
                        let msg = format!("script exceeds {} limit", size_text(MAX_SCRIPT_BYTES as u64));
                        let _ = out.send((STDERR, format!("{msg}\n").into_bytes())).await;
                        let _ = out.send(exit_frame(1)).await;
                        return Ok(ServeOutcome { exit_code: Some(1), timed_out: false });
                    }
                    buf.extend_from_slice(&chunk);
                }
                Some((SCRIPT_END, _)) => break,
                Some(_) => {}
                None => bail!("connection closed before script finished"),
            }
        }
        text = String::from_utf8(buf).map_err(|_| anyhow!("script is not valid UTF-8"))?;
    }

    let cwd = (!open.cwd.is_empty()).then(|| PathBuf::from(&open.cwd));
    let opts = term_proc::ExecOptions { cwd, shell: open.shell, elevated };

    if open.is_detach() {
        let d = tokio::task::spawn_blocking(move || term_proc::exec_detached(service, &text, &opts)).await??;
        let info = format!("pid={}\nlog={}\n", d.pid, d.log_path.display());
        let _ = out.send((OUTPUT, info.into_bytes())).await;
        let _ = out.send(exit_frame(0)).await;
        return Ok(ServeOutcome { exit_code: Some(0), timed_out: false });
    }

    let e = tokio::task::spawn_blocking(move || term_proc::exec_with(service, &text, &opts)).await??;
    let proc = Arc::new(e.proc);
    let cancel = Arc::new(AtomicBool::new(false));
    let sent = Arc::new(AtomicU64::new(0));
    let pumps = [
        pump(e.stdout, OUTPUT, &out, cancel.clone(), sent.clone()),
        pump(e.stderr, STDERR, &out, cancel.clone(), sent.clone()),
    ];
    let (keys, keys_rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let mut stdin = e.stdin;
    std::thread::spawn(move || {
        for k in keys_rx {
            if stdin.write_all(&k).is_err() {
                break;
            }
        }
    });
    let mut keys = Some(keys);
    let mut waiter = {
        let proc = proc.clone();
        tokio::task::spawn_blocking(move || proc.wait())
    };
    let mut client_done = false;
    let timeout_sleep = tokio::time::sleep(std::time::Duration::from_millis(
        if open.timeout_ms > 0 { u64::from(open.timeout_ms) } else { 86_400_000 },
    ));
    tokio::pin!(timeout_sleep);
    let has_timeout = open.timeout_ms > 0;

    loop {
        tokio::select! {
            code = &mut waiter => {
                let code = code.unwrap_or(1);
                // An attached descendant can inherit the output pipes. Close
                // the kill-on-close job before waiting for their EOF.
                #[cfg(windows)]
                drop(proc);
                join_pumps(pumps, &cancel, &sent, Some(&out)).await;
                out.send(exit_frame(code)).await?;
                return Ok(ServeOutcome { exit_code: Some(code), timed_out: false });
            }
            _ = &mut timeout_sleep, if has_timeout => {
                proc.kill();
                let _ = waiter.await;
                join_pumps(pumps, &cancel, &sent, Some(&out)).await;
                let _ = out.send((TIMEOUT, Vec::new())).await;
                let _ = out.send(exit_frame(EXIT_TIMEOUT as u32)).await;
                return Ok(ServeOutcome { exit_code: Some(EXIT_TIMEOUT as u32), timed_out: true });
            }
            _ = conn.closed() => {
                cancel.store(true, Ordering::Relaxed);
                drop(out);
                proc.kill();
                let _ = waiter.await;
                join_pumps(pumps, &cancel, &sent, None).await;
                return Ok(ServeOutcome::default());
            }
            f = read_frame(&mut recv), if !client_done => match f {
                Ok(Some((INPUT, b))) => {
                    if let Some(k) = &keys {
                        let _ = k.send(b);
                    }
                }
                Ok(Some((INPUT_END, _))) => keys = None,
                Ok(Some(_)) => {}
                Ok(None) => {
                    keys = None;
                    client_done = true;
                }
                Err(_) => {
                    cancel.store(true, Ordering::Relaxed);
                    drop(out);
                    proc.kill();
                    let _ = waiter.await;
                    join_pumps(pumps, &cancel, &sent, None).await;
                    return Ok(ServeOutcome::default());
                }
            }
        }
    }
}

/// A path on the host: absolute as given, else from the user's profile folder (`~` is that folder).
fn resolve(text: &str, service: bool) -> Result<PathBuf> {
    let p = Path::new(text);
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    let rest = text.strip_prefix('~').unwrap_or(text).trim_start_matches(['/', '\\']);
    Ok(term_proc::home(service)?.join(rest))
}

async fn serve_put(open: Open, out: Sender<Frame>, mut recv: RecvStream, service: bool, ai_admin: bool) -> Result<()> {
    let elevated = open.is_elevated() && ai_admin;
    let max_bytes = open.max_bytes;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Frame>(64);
    let job = tokio::task::spawn_blocking(move || {
        // Resolved before impersonating: as the user, the console user's token cannot be read.
        let path = resolve(&open.text, service)?;
        term_proc::as_user_with(service, elevated, || recv_tree_limited(&path, &mut rx, max_bytes)).and_then(|r| r)
    });
    while let Ok(Some(f)) = read_frame(&mut recv).await {
        let end = f.0 == END;
        if tx.send(f).await.is_err() || end {
            break;
        }
    }
    drop(tx);
    match job.await? {
        Ok((files, bytes)) => out.send((DONE, [files.to_be_bytes(), bytes.to_be_bytes()].concat())).await?,
        Err(e) => out.send((ERROR, format!("{e:#}").into_bytes())).await?,
    }
    Ok(())
}

async fn serve_get(open: Open, out: Sender<Frame>, service: bool, ai_admin: bool) -> Result<()> {
    let elevated = open.is_elevated() && ai_admin;
    let excludes = open.excludes.clone();
    let max_bytes = open.max_bytes;
    let tx = out.clone();
    let r = tokio::task::spawn_blocking(move || {
        let path = resolve(&open.text, service)?;
        term_proc::as_user_with(service, elevated, || send_tree_filtered(&path, &tx, &excludes, max_bytes)).and_then(|r| r)
    })
    .await?;
    if let Err(e) = r {
        out.send((ERROR, format!("{e:#}").into_bytes())).await?;
    }
    Ok(())
}
