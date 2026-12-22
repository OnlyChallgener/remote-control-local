use super::*;
#[cfg(windows)]
use std::path::Path;
use api::{FileCommand, FileUiEvent, TransferSnapshot, TransferState};
use std::{collections::{HashMap, VecDeque}, pin::Pin, time::Instant};
use tokio::sync::{Notify, mpsc::UnboundedReceiver};

#[derive(Clone)]
pub(crate) struct FileLink {
    conn: Connection,
    // Keeps the dial endpoint alive; a FileLink must never close a shared endpoint.
    _endpoint: Option<iroh::Endpoint>,
    proof: String,
}

impl FileLink {
    pub(crate) fn direct(conn: Connection) -> Self {
        Self { conn, _endpoint: None, proof: String::new() }
    }

    pub(crate) fn delegated(conn: Connection, endpoint: iroh::Endpoint, proof: String) -> Self {
        Self { conn, _endpoint: Some(endpoint), proof }
    }
}

impl std::ops::Deref for FileLink {
    type Target = Connection;

    fn deref(&self) -> &Connection { &self.conn }
}

type Dial = dyn Fn(EndpointId) -> Pin<Box<dyn Future<Output = Result<FileLink>> + Send>> + Send + Sync;

struct Client {
    peer: EndpointId,
    dial: Arc<Dial>,
    emit: Arc<dyn Fn(FileUiEvent) + Send + Sync>,
    jobs: Mutex<Vec<(TransferSnapshot, Arc<Notify>)>>,
    pending: Mutex<Vec<TransferSnapshot>>,
}

#[cfg(win_mac_desktop)]
pub(crate) fn service_policy(cmd: &FileCommand) -> Result<Option<Vec<TransferSnapshot>>> {
    let reply = crate::node::call_here(&format!("file-action\t{}", serde_json::to_string(cmd)?))?;
    if let Some(e) = reply.strip_prefix("err\t") { bail!("{e}"); }
    Ok(serde_json::from_str(reply.strip_prefix("ok\t").context("invalid file policy response")?)?)
}

pub(crate) async fn run<F>(
    mut rx: UnboundedReceiver<FileCommand>,
    on_event: impl Fn(FileUiEvent) + Send + Sync + 'static,
    dial: impl Fn(EndpointId) -> F + Send + Sync + 'static,
    policy: impl Fn(&FileCommand) -> Result<Option<Vec<TransferSnapshot>>> + Send + Sync + 'static,
) where F: Future<Output = Result<FileLink>> + Send + 'static {
    let dial: Arc<Dial> = Arc::new(move |id| Box::pin(dial(id)));
    let emit = Arc::new(on_event);
    let policy = Arc::new(policy);
    let mut peers = HashMap::new();
    while let Some(cmd) = rx.recv().await {
        let peer = cmd.peer();
        let client = peers.entry(peer).or_insert_with(|| Arc::new(Client {
            peer, dial: dial.clone(), emit: emit.clone(), jobs: Mutex::default(), pending: Mutex::default(),
        })).clone();
        if let FileCommand::Cancel { job, .. } = cmd
            && let Some((_, cancel)) = client.jobs.lock().unwrap().iter().find(|(item, _)| item.id == job) {
            cancel.notify_one();
            continue;
        }
        let check = policy.clone();
        let result = tokio::task::spawn_blocking(move || (check(&cmd), cmd)).await;
        match result {
            Ok((Ok(Some(items)), _)) => {
                let empty = items.is_empty();
                let old = std::mem::replace(&mut *client.pending.lock().unwrap(), items);
                if !empty || !old.is_empty() { client.notify(); }
            }
            Ok((Ok(None), cmd)) => {
                if let Err(e) = client.enqueue(cmd) { client.error(e); }
            }
            Ok((Err(e), FileCommand::Refresh { .. })) => crate::log!("file refresh: {e:#}"),
            Ok((Err(e), _)) => client.error(e),
            Err(e) => client.error(e),
        }
    }
    for client in peers.into_values() {
        for (_, cancel) in client.jobs.lock().unwrap().iter() { cancel.notify_one(); }
    }
}

impl Client {
    fn error(&self, message: impl std::fmt::Display) {
        (self.emit)(FileUiEvent::Error { message: message.to_string() });
    }

    fn notify(&self) {
        let mut jobs = self.pending.lock().unwrap().clone();
        jobs.extend(self.jobs.lock().unwrap().iter().map(|(job, _)| job.clone()));
        (self.emit)(FileUiEvent::Jobs { peer: self.peer, jobs });
    }

    fn change(&self, id: u128, f: impl FnOnce(&mut TransferSnapshot)) {
        if let Some((item, _)) = self.jobs.lock().unwrap().iter_mut().find(|(item, _)| item.id == id) { f(item); }
        self.notify();
    }

    fn enqueue(self: &Arc<Self>, cmd: FileCommand) -> Result<()> {
        let label = match &cmd {
            FileCommand::Send { sources, .. } => {
                let mut label = sources.first().and_then(|p| p.file_name()?.to_str()).context("no selection")?.to_owned();
                if sources.len() > 1 { label.push_str(&format!(" +{}", sources.len() - 1)); }
                label
            }
            FileCommand::SendText { .. } => crate::i18n::tr("文字", "Text").into(),
            _ => unreachable!(),
        };
        let id = nonce()?;
        let cancel = Arc::new(Notify::new());
        self.jobs.lock().unwrap().push((TransferSnapshot {
            id, label, bytes_done: 0, bytes_total: 0, state: TransferState::Queued,
        }, cancel.clone()));
        self.notify();
        let client = self.clone();
        let rt = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || rt.block_on(async {
            let mut active = None;
            let state = tokio::select! {
                result = client.upload(id, cmd, &mut active) => match result {
                    Ok(terminal) => terminal,
                    Err(e) => {
                        client.error(format!("{e:#}"));
                        TransferState::Failed
                    }
                },
                _ = cancel.notified() => TransferState::Cancelled,
            };
            if let Some((conn, file_id)) = active && conn.close_reason().is_none() {
                let _ = timeout(Duration::from_secs(2), exchange(&conn, Request::Cancel { id: file_id })).await;
            }
            client.change(id, |job| job.state = state);
            client.jobs.lock().unwrap().retain(|(item, _)| item.id != id);
        }));
        Ok(())
    }

    async fn connect(&self, text: bool) -> Result<FileLink> {
        let c = (self.dial)(self.peer).await?;
        ensure!(c.remote_id() == self.peer && c.alpn() == FILES_ALPN, "wrong file peer");
        let proof = if text { format!("text:{}", c.proof) } else { c.proof.clone() };
        crate::net::send_file_identity(&c, &proof).await?;
        Ok(c)
    }
}

async fn start(c: &Connection, request: Request) -> Result<(SendStream, RecvStream, Reply)> {
    let (mut out, mut input) = timeout(IO_WAIT, c.open_bi()).await??;
    send(&mut out, request.encode()?).await?;
    let response = Reply::decode(read(&mut input).await?)?;
    Ok((out, input, response))
}

async fn exchange(c: &Connection, request: Request) -> Result<Reply> {
    let (_, _, answer) = start(c, request).await?;
    if let Reply::Error { code, message } = answer { return Err(remote_error(code, message)); }
    Ok(answer)
}

#[derive(Debug)]
struct RemoteError { code: u16, message: String }

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

impl std::error::Error for RemoteError {}

fn remote_error(code: u16, message: String) -> anyhow::Error {
    RemoteError { code, message }.into()
}

pub(crate) async fn collect(
    c: &Connection, unacked: &Mutex<HashMap<EndpointId, u128>>,
    dest: impl Fn() -> Result<PathBuf>, valid: impl AsyncFn() -> bool,
    allow_text: impl AsyncFn() -> bool, receive_text: impl Fn(String) -> bool,
    #[cfg(windows)] receive_file_notice: impl Fn(&Path),
    #[cfg(windows)] start_sample: impl Fn(u64) -> super::progress::ReceiveSample,
) -> Result<()> {
    ensure!(valid().await, "file permission changed");
    let Reply::Pending(mut offers) = exchange(c, Request::Pending).await? else { bail!("unexpected file offer type") };
    // Only one pull runs per peer, and a failed receipt stops the batch.
    let peer = c.remote_id();
    let ack = async |id| -> Result<()> {
        ensure!(exchange(c, Request::Ack { id }).await? == Reply::Done, "receipt not confirmed");
        unacked.lock().unwrap().remove(&peer);
        Ok(())
    };
    let previous = unacked.lock().unwrap().get(&peer).copied();
    if let Some(id) = previous {
        if let Some(index) = offers.iter().position(|o| o.id == id) {
            ensure!(valid().await, "file permission changed");
            ack(id).await?;
            offers.remove(index);
        } else {
            unacked.lock().unwrap().remove(&peer);
        }
    }
    let mut root = None;
    for Offer { id, name, len, modified_ms, kind } in offers {
        ensure!(valid().await, "file permission changed");
        if kind == EntryKind::Text {
            if !allow_text().await { continue; }
        } else {
            ensure!(kind == EntryKind::File, "expected an individual file");
            platform::validate(&name)?;
            if root.is_none() { root = Some(dest()?); }
        }
        let (_, mut input, response) = start(c, Request::GetInit { id, offset: 0 }).await?;
        match response {
            Reply::Error { code: 410, .. } => { crate::log!("文件已失效"); continue; }
            Reply::Error { code, message } => return Err(remote_error(code, message)),
            Reply::Text(text) if kind == EntryKind::Text => {
                ensure!(text.len() as u64 == len && text.starts_with(&name), "text preview mismatch");
                if !valid().await || !allow_text().await || !receive_text(text) { continue; }
            }
            _ => {
                ensure!(kind == EntryKind::File && response == Reply::Ready { len, modified_ms, resume_offset: 0 }, "file fingerprint mismatch");
                let mut part = Part::create(&root.as_ref().unwrap().join(&name), len)?;
                #[cfg(windows)]
                let mut sample = start_sample(len);
                receive_file(&mut input, Some(&mut part), len, 0, |_done| {
                    #[cfg(windows)] sample.update(_done);
                }).await?;
                part.sync(len)?;
                ensure!(valid().await, "file permission changed");
                let _saved = part.publish()?;
                #[cfg(windows)]
                { sample.commit(); receive_file_notice(&_saved); }
            }
        }
        unacked.lock().unwrap().insert(peer, id);
        ack(id).await?;
    }
    Ok(())
}

impl Client {
    async fn upload(&self, id: u128, cmd: FileCommand, active: &mut Option<(FileLink, u128)>) -> Result<TransferState> {
        let sources = match cmd {
            FileCommand::SendText { text, .. } => {
                let conn = self.connect(true).await?;
                self.change(id, |job| job.state = TransferState::Running);
                ensure!(exchange(&conn, Request::PutText { id, text }).await? == Reply::Done, "text receipt not confirmed");
                return Ok(TransferState::Complete);
            }
            FileCommand::Send { sources, .. } => sources,
            _ => unreachable!(),
        };
        let dest = FilePath { relative: String::new() };
        let mut pending = VecDeque::new();
        for local in sources {
            let name = local.file_name().and_then(|s| s.to_str()).context("invalid source")?;
            let remote = child(&dest, name)?;
            pending.push_back((local, remote, None));
        }
        let mut plan = Vec::new();
        let (mut total, mut skipped) = (0u64, 0usize);
        while let Some((local, remote, meta)) = pending.pop_front() {
            ensure!(plan.len() + pending.len() + skipped < 100_000 && remote.relative.matches('/').count() <= 64,
                "folder too large or deeply nested");
            let scan = (|| -> Result<_> {
                let (folder, len) = match meta {
                    Some(stamp) => stamp,
                    None if Dir::open(&local, false).is_ok() => (true, 0),
                    None => (false, Dir::source(&local)?.1.len),
                };
                if folder {
                    let (entries, omitted) = Dir::open(&local, false)?.entries()?;
                    skipped += omitted;
                    for (name, directory, size) in entries {
                        pending.push_back((local.join(&name), child(&remote, &name)?, Some((directory, size))));
                    }
                }
                Ok((folder, len))
            })();
            match scan {
                Ok((folder, len)) => {
                    total = total.checked_add(len).context("transfer size overflow")?;
                    plan.push((local, remote, folder, len));
                }
                Err(e) if skipped_io(&e) => skipped += 1,
                Err(e) => return Err(e),
            }
        }
        ensure!(!plan.is_empty(), "没有可发送的文件");
        let count = plan.len() + skipped;
        let mut done = 0;
        self.change(id, |item| item.bytes_total = total);
        // A new connection per batch: trusting a previous send must not silently approve this one.
        let mut conn = self.connect(false).await?;
        #[cfg(windows)]
        let mut sample = super::progress::ReceiveSample::new(super::progress::local_sends(), None, 0, total)
            .sending(Some((self.peer, id)));
        for (local, remote, directory, len) in plan {
            let file_id = nonce()?;
            let mut original = None;
            let mut interrupted = None;
            let mut last = Instant::now();
            loop {
                *active = Some((conn.clone(), file_id));
                let result = async {
                    let mut source = if directory { None } else { Some(Dir::source(&local)?) };
                    let modified_ms = if let Some((file, stamp)) = &source {
                        ensure!(stamp.len == len && original.get_or_insert_with(|| stamp.clone()) == stamp, "upload source changed");
                        platform::modified(&file.metadata()?)?
                    } else { 0 };
                    let (mut out, mut input, answer) = start(&conn, Request::PutInit {
                        id: file_id, file: remote.clone(), len, modified_ms,
                        kind: if directory { EntryKind::Directory } else { EntryKind::File },
                    }).await?;
                    if let Reply::Error { code, message } = answer { return Err(remote_error(code, message)); }
                    let Reply::Ready { len: size, modified_ms: time, resume_offset } = answer else { bail!("expected Ready") };
                    ensure!(size == len && modified_ms == time && resume_offset <= len, "upload identity mismatch");
                    #[cfg(windows)]
                    sample.resume(done + resume_offset);
                    self.change(id, |job| { job.state = TransferState::Running; job.bytes_done = done + resume_offset; });
                    if let Some((file, stamp)) = &mut source {
                        send_file(&mut out, file, stamp, resume_offset, |offset| {
                            #[cfg(windows)]
                            sample.update(done + offset);
                            if offset == len || last.elapsed() >= Duration::from_millis(125) {
                                last = Instant::now();
                                self.change(id, |job| job.bytes_done = done + offset);
                            }
                        }).await?;
                    } else {
                        send(&mut out, Frame { kind: Kind::Finish, payload: Bytes::new() }).await?;
                    }
                    let stored = Reply::decode(read(&mut input).await?)?;
                    if let Reply::Error { code, message } = stored { return Err(remote_error(code, message)); }
                    let Reply::Stored { file } = stored else { bail!("missing upload confirmation") };
                    done += len;
                    self.change(id, |item| {
                        item.bytes_done = done;
                        if count == 1 { item.label = file.relative; }
                    });
                    Ok::<_, anyhow::Error>(())
                }.await;
                match result {
                    Ok(()) => break,
                    Err(e) if skipped_io(&e) => { skipped += 1; break; }
                    Err(e) => {
                        use iroh::endpoint::ConnectionError;
                        match conn.close_reason() {
                            Some(ConnectionError::TimedOut | ConnectionError::Reset)
                                if interrupted.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(90) => {
                                self.change(id, |job| job.state = TransferState::Interrupted);
                                tokio::time::sleep(Duration::from_secs(1)).await;
                                conn = self.connect(false).await?;
                            }
                            Some(ConnectionError::ApplicationClosed(reason)) =>
                                bail!("{}", crate::net::close_text(reason.error_code.into_inner() as u32)),
                            _ => return Err(e),
                        }
                    }
                }
            }
            *active = None;
        }
        #[cfg(windows)]
        if skipped == 0 { sample.commit(); }
        if skipped > 0 {
            let msg = format!("{}: {skipped}", crate::i18n::tr("已跳过无法访问的文件或目录", "Skipped inaccessible files or folders"));
            ensure!(skipped < count, "{msg}");
            self.error(msg);
            #[cfg(windows)]
            return Ok(TransferState::Partial);
        }
        Ok(TransferState::Complete)
    }
}

fn skipped_io(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>().is_some_and(|e|
        matches!(e.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound)
        || cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_remote_refusals_are_not_local_io_skips() {
        for code in [403, 404] {
            let error = remote_error(code, "remote refused".into());
            assert!(!skipped_io(&error));
            assert_eq!(error.downcast_ref::<RemoteError>().unwrap().code, code);
        }
        assert!(skipped_io(&std::io::Error::from(std::io::ErrorKind::NotFound).into()));
    }
    use api::{FileCommand, FileTransferHandle, FileUiEvent, TransferState};
    use std::fs;

    fn test_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rc-files-{:032x}", nonce().unwrap()));
        fs::create_dir(&dir).unwrap();
        #[cfg(unix)]
        let dir = dir.canonicalize().unwrap();
        dir
    }

    #[test]
    fn upload_names_are_confined_and_existing_files_are_never_overwritten() -> Result<()> {
        let dir = test_dir();
        for name in ["../escape", "D:drive", "a/../b", "a/COM1.log", "a/NUL", "f:stream", "a/.x.rcpart", "a. "] {
            assert!(platform::resolve(&dir, name).is_err(), "{name}");
        }
        let path = dir.join("sample.txt");
        fs::write(&path, b"first")?;
        let mut part = Part::create(&path, 3)?;
        part.file.write_all(b"two")?;
        part.sync(3)?;
        let new = part.publish()?;
        drop(part);
        assert_eq!(fs::read(&path)?, b"first");
        assert_eq!(fs::read(&new)?, b"two");
        drop(Part::create(&path, 19)?);
        assert_eq!(fs::read_dir(&dir)?.count(), 2);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn windows_direct_sender_counts_bytes_but_waits_for_actual_stored() -> Result<()> {
        verify_direct_confirmation(false).await
    }
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn windows_direct_partial_selection_never_reports_all_delivered() -> Result<()> {
        verify_direct_confirmation(true).await
    }
    #[cfg(windows)]
    async fn verify_direct_confirmation(partial: bool) -> Result<()> {
        use iroh::{Endpoint, RelayMode, endpoint::presets::Minimal};
        let bind = || Endpoint::builder(Minimal).alpns(vec![FILES_ALPN.to_vec()])
            .relay_mode(RelayMode::Disabled).bind_addr("127.0.0.1:0").unwrap().bind();
        let (a, b) = tokio::try_join!(bind(), bind())?;
        let addr = b.bound_sockets().into_iter().find(|a| a.is_ipv4() && a.ip().is_loopback()).unwrap();
        let (c, server) = tokio::join!(a.connect(crate::net::dial_addr(b.id(), &[addr], &[]), FILES_ALPN),
            async { b.accept().await.unwrap().await.unwrap() });
        let c = c?;
        let peer = b.id();
        let root = test_dir();
        let source = root.join("test.bin");
        let data = vec![0x29; MAX_CHUNK + 37];
        fs::write(&source, &data)?;
        let (handle, commands) = FileTransferHandle::channel();
        let (events, mut channel) = tokio::sync::mpsc::unbounded_channel();
        let worker = tokio::spawn(run(commands, move |e| { let _ = events.send(e); },
            move |_| { let c = c.clone(); async move { Ok(FileLink::direct(c)) } }, |_| Ok(None)));
        let mut sources = vec![source];
        if partial { sources.push(root.join("not-present.txt")); }
        handle.request(FileCommand::Send { peer, sources })?;
        let (sender_ack, has_full_progress) = tokio::sync::oneshot::channel();
        let verify_peer = async {
            let (mut out, mut input) = server.accept_bi().await?;
            let Request::PutInit { file, len, modified_ms, .. } = Request::decode(read(&mut input).await?)? else { bail!("expected PutInit") };
            reply(&mut out, Reply::Ready { len, modified_ms, resume_offset: 0 }).await?;
            let mut content = Vec::new();
            loop {
                let f = read(&mut input).await?;
                if f.kind == Kind::Finish { break; }
                assert_eq!(f.kind, Kind::Data);
                content.extend_from_slice(&f.payload);
            }
            assert_eq!(content, data);
            has_full_progress.await?;
            reply(&mut out, Reply::Stored { file }).await?;
            out.finish()?;
            Ok::<(), anyhow::Error>(())
        };
        let verify_ui = async {
            let mut signal = Some(sender_ack);
            let mut warning = false;
            while let Some(event) = channel.recv().await {
                match event {
                    FileUiEvent::Error {message} if partial && message.ends_with(": 1") => warning = true,
                    FileUiEvent::Error {message} => bail!("{message}"),
                    FileUiEvent::Jobs {jobs, ..} => for job in jobs {
                        if matches!(job.state, TransferState::Running) && job.bytes_total > 0 && job.bytes_done == job.bytes_total {
                            if let Some(signal) = signal.take() {
                                assert!(super::super::progress::local_sends().lock().unwrap().local_jobs().contains(&(peer, job.id)));
                                let _ = signal.send(());
                            }
                        }
                        if matches!(job.state, TransferState::Complete | TransferState::Partial) {
                            ensure!(signal.is_none(), "completed before receipt");
                            assert_eq!(warning, partial);
                            assert_eq!(matches!(job.state, TransferState::Partial), partial);
                            return Ok(())
                        }
                    },
                    _ => {}
                }
            }
            bail!("worker ended before Stored");
        };
        let (r, u) = timeout(Duration::from_secs(10), async {tokio::join!(verify_peer, verify_ui)}).await?;
        r?; u?; drop(handle); worker.await?;
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loopback_push_empty_folder_and_resume() -> Result<()> {
        use iroh::{Endpoint, RelayMode, endpoint::presets::Minimal};
        let root = test_dir();
        let dest = root.join("dest");
        let source = root.join("source");
        for path in [&dest, &source] { fs::create_dir(path)?; }
        fs::create_dir(source.join("empty"))?;
        let data = vec![0x67; MAX_CHUNK + 31];
        fs::write(source.join("sample.bin"), &data)?;
        fs::write(source.join("b.txt"), b"new")?;
        let bind = || Endpoint::builder(Minimal).alpns(vec![FILES_ALPN.to_vec()])
            .relay_mode(RelayMode::Disabled).bind_addr("127.0.0.1:0").unwrap().bind();
        let (a, b) = tokio::try_join!(bind(), bind())?;
        let peer = b.id();
        let addr = b.bound_sockets().into_iter().find(|a| a.is_ipv4() && a.ip().is_loopback()).unwrap();
        let (client, server) = tokio::join!(
            a.connect(crate::net::dial_addr(peer, &[addr], &[]), FILES_ALPN),
            async { b.accept().await.unwrap().await.unwrap() },
        );
        let conn = client?;
        assert_eq!(server.remote_id(), a.id());
        drop(FileLink::delegated(conn.clone(), a.clone(), String::new()));
        assert!(!a.is_closed(), "dropping a file link closed its shared endpoint");
        let host = Arc::new(Host::default());
        let serving = host.clone();
        let target = dest.to_str().unwrap().to_owned();
        let allowed = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let grant = allowed.clone();
        let task = tokio::spawn(async move {
            serving.serve(&server, server.remote_id(), false, Some(target), async move || {
                grant.load(std::sync::atomic::Ordering::SeqCst).then_some(true)
            }).await
        });
        let (handle, rx) = FileTransferHandle::channel();
        let (events, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let c = conn.clone();
        let worker = tokio::spawn(run(rx, move |ev| { let _ = events.send(ev); }, move |_| {
            let c = c.clone();
            async move { Ok(FileLink::direct(c)) }
        }, |_| Ok(None)));
        handle.request(FileCommand::Send { peer, sources: vec![source] })?;
        let total = data.len() as u64 + 3;
        timeout(Duration::from_secs(12), async {
            loop {
                match inbox.recv().await.expect("file client stopped") {
                    FileUiEvent::Text { .. } => panic!("unexpected text"),
                    FileUiEvent::Error { message, .. } => bail!("file client: {message}"),
                    FileUiEvent::Jobs { jobs, .. } => for job in jobs {
                        if job.bytes_total != 0 { assert_eq!(job.bytes_total, total); }
                        assert!(job.bytes_done <= job.bytes_total);
                        if matches!(job.state, TransferState::Complete) {
                            assert_eq!(job.bytes_done, total);
                            return Ok::<_, anyhow::Error>(());
                        }
                    }
                }
            }
        }).await??;
        assert!(dest.join("source/empty").is_dir());
        assert_eq!(fs::read(dest.join("source/sample.bin"))?, data);
        #[cfg(all(windows, feature = "desktop"))]
        let receipts = || crate::term_proc::as_file_user(false, |home| Ok(host.take_received(home))).unwrap();
        #[cfg(all(windows, feature = "desktop"))]
        assert_eq!(receipts().folders, vec![dest.join("source"), dest.join("source")]);
        let put = Request::PutInit { id: 7, file: FilePath { relative: "resume".into() },
            len: 6, modified_ms: 31, kind: EntryKind::File };
        let (mut tx, mut rx, response) = start(&conn, put.clone()).await?;
        assert!(matches!(response, Reply::Ready { resume_offset: 0, .. }));
        #[cfg(all(windows, feature = "desktop"))]
        tokio::time::sleep(Duration::from_millis(280)).await;
        send(&mut tx, Frame { kind: Kind::Data, payload: Bytes::from_static(b"abc") }).await?;
        #[cfg(all(windows, feature = "desktop"))]
        timeout(Duration::from_secs(3), async {
            loop {
                if receipts().progress.is_some_and(|p| p.done == 3 && p.total == 6 && p.bytes_per_second > 0 && p.senders == 0) { break; }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await?;
        tx.finish()?;
        assert!(matches!(Reply::decode(read(&mut rx).await?)?, Reply::Error { .. }));
        #[cfg(all(windows, feature = "desktop"))]
        assert!(receipts().folders.is_empty(), "interrupted upload reported as saved");
        let (mut tx, mut rx, response) = start(&conn, put.clone()).await?;
        assert!(matches!(response, Reply::Ready { resume_offset: 3, .. }));
        send(&mut tx, Frame { kind: Kind::Data, payload: Bytes::from_static(b"def") }).await?;
        send(&mut tx, Frame { kind: Kind::Finish, payload: Bytes::new() }).await?;
        assert!(matches!(Reply::decode(read(&mut rx).await?)?, Reply::Stored { .. }));
        assert_eq!(fs::read(dest.join("resume"))?, b"abcdef");
        #[cfg(all(windows, feature = "desktop"))]
        assert_eq!(receipts().folders, vec![dest.clone()]);
        let (mut tx, mut rx, response) = start(&conn, put).await?;
        assert!(matches!(response, Reply::Ready { resume_offset: 6, .. }));
        send(&mut tx, Frame { kind: Kind::Finish, payload: Bytes::new() }).await?;
        assert!(matches!(Reply::decode(read(&mut rx).await?)?, Reply::Stored { .. }));
        #[cfg(all(windows, feature = "desktop"))]
        assert!(receipts().folders.is_empty(), "replayed stored receipt notified twice");
        let empty = Request::PutInit { id: 10, file: FilePath { relative: "empty.txt".into() },
            len: 0, modified_ms: 0, kind: EntryKind::File };
        let (mut tx, mut rx, response) = start(&conn, empty).await?;
        assert!(matches!(response, Reply::Ready { len: 0, .. }));
        #[cfg(all(windows, feature = "desktop"))]
        {
            let state = receipts();
            assert!(state.folders.is_empty(), "zero-byte file notified before publish");
            assert!(state.progress.is_some_and(|p| p.done == 0 && p.total == 0));
        }
        send(&mut tx, Frame { kind: Kind::Finish, payload: Bytes::new() }).await?;
        assert!(matches!(Reply::decode(read(&mut rx).await?)?, Reply::Stored { .. }));
        assert_eq!(fs::metadata(dest.join("empty.txt"))?.len(), 0);
        #[cfg(all(windows, feature = "desktop"))]
        assert_eq!(receipts().folders, vec![dest.clone()]);
        let cancel = Request::PutInit { id: 8, file: FilePath { relative: "cancel".into() },
            len: 2000, modified_ms: 33, kind: EntryKind::File };
        let (_tx, mut rx, response) = start(&conn, cancel).await?;
        assert!(matches!(response, Reply::Ready { .. }));
        assert_eq!(exchange(&conn, Request::Cancel { id: 8 }).await?, Reply::Done);
        assert!(matches!(Reply::decode(read(&mut rx).await?)?, Reply::Error { code: 499, .. }));
        let wait_for_cleanup = async || {
            while fs::read_dir(&dest).unwrap().flatten().any(|e| e.path().extension().is_some_and(|s| s == "rcpart")) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(Duration::from_secs(2), wait_for_cleanup()).await?;
        assert!(!dest.join("cancel").exists());
        #[cfg(all(windows, feature = "desktop"))]
        {
            let state = receipts();
            assert!(state.folders.is_empty() && state.progress.is_none());
        }
        drop(handle);
        worker.await?;
        let revoked = Request::PutInit { id: 9, file: FilePath { relative: "revoked".into() },
            len: 0, modified_ms: 0, kind: EntryKind::File };
        let (mut tx, _rx, response) = start(&conn, revoked).await?;
        assert!(matches!(response, Reply::Ready { .. }));
        allowed.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = send(&mut tx, Frame { kind: Kind::Finish, payload: Bytes::new() }).await;
        assert!(matches!(timeout(Duration::from_secs(5), conn.closed()).await?,
            iroh::endpoint::ConnectionError::ApplicationClosed(c)
                if c.error_code.into_inner() == u64::from(crate::net::CLOSE_DENIED)));
        timeout(Duration::from_secs(5), task).await???;
        timeout(Duration::from_secs(2), wait_for_cleanup()).await?;
        assert!(!dest.join("revoked").exists());
        #[cfg(all(windows, feature = "desktop"))]
        assert!(receipts().folders.is_empty(), "revoked upload notified as saved");
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
