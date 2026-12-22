//! Mobile UI input contract. Local paths must come from native file pickers or private staging.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    SendFiles,
    SendText,
    PullFiles,
    AcceptFiles,
    DeclineFiles,
}

pub const PENDING_CALLBACK: &str = "onFilePending";
pub const TRANSFERS_CALLBACK: &str = "onFileTransfersUpdated";

use super::{Engine, Inner, PeerState, PeerStatus, own_map_urls};
use crate::net_util;
use anyhow::{Context, Result, anyhow, bail, ensure};
use bytes::{Bytes, BytesMut};
use iroh::{EndpointId, SecretKey, endpoint::{Connection, ConnectionError, RecvStream, SendStream}};
use rc_proto::files::{
    EntryKind, FILES_ALPN, FilePath, Frame, Kind, MAX_CHUNK, Offer, Reply, Request, path_parts, validate_text,
};
use rc_proto::i18n::{is_english, tr, tr_for};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque}, io::ErrorKind, path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex}, time::{Duration, UNIX_EPOCH},
};
use tokio::{
    fs, io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::{Mutex, mpsc, oneshot}, time::timeout,
};

fn new_id() -> u128 {
    u128::from_be_bytes(SecretKey::generate().to_bytes()[..16].try_into().unwrap())
}

fn hex_id(id: &Value) -> Result<u128> {
    let text = id.as_str().context("missing file transfer id")?;
    ensure!(text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit()), "invalid file transfer id");
    Ok(u128::from_str_radix(text, 16)?)
}

enum Transfer {
    Send(Vec<PathBuf>),
    Text(String),
    Pull(Vec<Offer>, Option<PathBuf>),
}

pub(super) enum Command {
    Check(bool),
    Send(u128, Vec<PathBuf>),
    SendText(u128, String),
    Pull(u128, u128, Option<PathBuf>),
    Accept(u128, Vec<PathBuf>, Vec<u128>),
    Decline(u128),
    Progress { id: u128, pending: Arc<StdMutex<Option<TransferProgress>>> },
    Finished { id: u128, result: Option<Result<()>>, output: Output, preview_only: bool, progress: Option<TransferProgress> },
    Refresh,
    Stop,
}

pub(super) type Handle = mpsc::UnboundedSender<Command>;

impl PeerState {
    fn file_queue(&mut self, inner: &Arc<Inner>, peer: EndpointId, rt: &tokio::runtime::Handle) -> &Handle {
        self.files.get_or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded_channel();
            rt.spawn(queue(Arc::new(Client::new(inner, peer)), tx.downgrade(), rx));
            tx
        })
    }

    pub(super) fn file_hint(&mut self, inner: &Arc<Inner>, peer: EndpointId, event: u8) {
        if event == rc_proto::proto::EVENT_FILES_PENDING && matches!(self.status, PeerStatus::Online { .. }) {
            let _ = self.file_queue(inner, peer, &tokio::runtime::Handle::current()).send(Command::Check(true));
        } else {
            self.clear_file_hint();
        }
    }

    pub(super) fn file_peer_offline(&mut self) {
        self.status = PeerStatus::Offline;
        self.clear_file_hint();
    }

    fn clear_file_hint(&self) {
        if let Some(tx) = &self.files {
            let _ = tx.send(Command::Check(false));
        }
    }
}

fn file_unavailable_for(operation: Operation, offline: bool, en: bool) -> &'static str {
    match operation {
        Operation::PullFiles => tr_for(en, "当前连不上来源电脑，请重试", "Can't reach the source computer. Try again."),
        Operation::SendFiles | Operation::SendText if offline => tr_for(
            en, "目标电脑未在线，请开机后再发", "This computer is offline. Turn it on before sending.",
        ),
        Operation::SendFiles | Operation::SendText => tr_for(
            en, "当前未连上目标电脑，请稍后重试", "Not connected to this computer yet. Try again.",
        ),
        _ => unreachable!(),
    }
}

fn file_expired_for(en: bool) -> &'static str {
    tr_for(en, "文件已失效", "The file is no longer available.")
}

impl Engine {
    pub fn file_operation(&self, operation: Operation, json: &str) -> Result<()> {
        let mut value: Value = serde_json::from_str(json)?;
        let peer = value["peer"].as_str().context("missing peer")?.parse::<EndpointId>()?;
        let id = || hex_id(&value["id"]);
        let command = match operation {
            Operation::SendFiles => {
                let id = id()?;
                let inputs: Vec<PathBuf> = serde_json::from_value(value["sources"].take())?;
                ensure!(!inputs.is_empty() && inputs.iter().all(|p| p.is_absolute()), "expected local file paths");
                Command::Send(id, inputs)
            }
            Operation::SendText => {
                let id = id()?;
                let text: String = serde_json::from_value(value["text"].take())?;
                validate_text(&text)?;
                Command::SendText(id, text)
            }
            Operation::PullFiles => {
                let dest = value.get("dest").map(|v| {
                    let path = PathBuf::from(v.as_str().context("expected local directory")?);
                    ensure!(path.is_absolute(), "expected local directory");
                    Ok::<_, anyhow::Error>(path)
                }).transpose()?;
                Command::Pull(id()?, hex_id(&value["batch"])?, dest)
            }
            Operation::DeclineFiles => Command::Decline(hex_id(&value["batch"])?),
            Operation::AcceptFiles => {
                let id = id()?;
                let texts = match value.get("texts") {
                    Some(v) => v.as_array().context("expected text ids")?.iter().map(hex_id).collect::<Result<_>>()?,
                    None => Vec::new(),
                };
                let paths = value.get_mut("paths").map(|v| serde_json::from_value(v.take())).transpose()?.unwrap_or_default();
                Command::Accept(id, paths, texts)
            }
        };
        let mut peers = self.inner.peers.lock().unwrap();
        let p = peers.get_mut(&peer).context("unknown file peer")?;
        if matches!(operation, Operation::SendFiles | Operation::SendText | Operation::PullFiles)
            && (!matches!(p.status, PeerStatus::Online { .. }) || p.conn.as_ref().is_none_or(|c| c.close_reason().is_some()))
        {
            tracing::warn!(?operation, peer = %peer.fmt_short(), status = ?p.status, "file_operation: peer not ready");
            bail!(file_unavailable_for(operation, matches!(p.status, PeerStatus::Offline), is_english()));
        }
        p.file_queue(&self.inner, peer, self.rt.handle()).send(command).map_err(|_| {
            tracing::warn!(?operation, peer = %peer.fmt_short(), "file_operation: queue stopped");
            anyhow!("file queue stopped")
        })
    }
}

struct Client {
    inner: Arc<Inner>,
    peer: EndpointId,
    connection: Mutex<Option<Connection>>,
}

#[derive(Debug)]
struct Transport;

impl std::fmt::Display for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(tr("文件传输已中断", "file stream interrupted"))
    }
}

async fn network<T, E: std::error::Error + Send + Sync + 'static>(
    op: impl Future<Output = Result<T, E>>,
) -> Result<T> {
    timeout(Duration::from_secs(60), op).await.context(Transport)?.context(Transport)
}

impl Client {
    fn new(inner: &Arc<Inner>, peer: EndpointId) -> Self {
        Self { inner: inner.clone(), peer, connection: Mutex::default() }
    }

    async fn open(&self, proof: &str, attempt: u8) -> Result<Connection> {
        use rc_net::net::DialResult;
        let mut cached = self.connection.lock().await;
        if let Some(c) = cached.as_ref().filter(|c| c.close_reason().is_none()) {
            return Ok(c.clone());
        }
        let endpoint = self.inner.endpoint.lock().unwrap().clone().context(tr("网络尚未就绪", "network not ready"))?;
        let mut routes = own_map_urls(&self.inner);
        if attempt > 0 { routes.extend(net_util::public_relays()); }
        let (addrs, relays, lan) = {
            let peers = self.inner.peers.lock().unwrap();
            let p = peers.get(&self.peer).context("unknown file peer")?;
            let live = p.conn.as_ref().filter(|c| c.close_reason().is_none()).and_then(net_util::direct_addr);
            let addrs = net_util::merge_live_addrs(live, p.lan_addr(), &p.candidate_addrs());
            (addrs, p.dial_relays(&routes), p.lan_addr())
        };
        rc_relay::tls::learn_all(&relays);
        let fallback = if relays.is_empty() { lan.as_slice() } else { &[] };
        let outcome = net_util::connect_with_fallback(
            &endpoint, self.peer, &addrs, &relays, fallback, FILES_ALPN, Duration::from_secs(15), || None,
        ).await;
        let conn = match outcome.result {
            DialResult::Connected(c) => c,
            DialResult::Failed(e) => {
                tracing::warn!(peer = %self.peer.fmt_short(), attempt, "file dial failed: {e}");
                return Err(anyhow!(e).context(Transport));
            }
            DialResult::TimedOut => {
                tracing::warn!(peer = %self.peer.fmt_short(), attempt, "file dial timed out");
                return Err(anyhow!(tr("文件传输连接超时", "file connection timed out")).context(Transport));
            }
        };
        ensure!(conn.remote_id() == self.peer, tr("设备身份不符", "file peer mismatch"));
        net_util::send_file_identity(&conn, proof).await.inspect_err(|e| {
            tracing::warn!(peer = %self.peer.fmt_short(), attempt, "file identity send failed: {e}");
        }).context(Transport)?;
        *cached = Some(conn.clone());
        Ok(conn)
    }

    async fn reset_transport(&self, failed: &Connection) {
        let mut cached = self.connection.lock().await;
        if cached.as_ref().is_some_and(|c| c.stable_id() == failed.stable_id()) {
            *cached = None;
        }
    }

    async fn query(&self, request: Request) -> Result<Reply> {
        let proof = if matches!(request, Request::PutText { .. }) { "text:" } else { "pending:" };
        let conn = self.open(proof, 0).await?;
        let res = async {
            let mut stream = Stream::open(&conn, request).await?;
            stream.send.finish().context(Transport)?;
            stream.reply().await
        }.await;
        if res.as_ref().is_err_and(|e| e.is::<Transport>()) {
            self.reset_transport(&conn).await;
        }
        res
    }
}

struct Stream {
    send: SendStream,
    recv: RecvStream,
}

impl Stream {
    async fn open(conn: &Connection, request: Request) -> Result<Self> {
        let (send, recv) = network(conn.open_bi()).await?;
        let mut stream = Stream { send, recv };
        stream.write(request.encode()?).await?;
        Ok(stream)
    }

    async fn write(&mut self, frame: Frame) -> Result<()> {
        network(self.send.write_all(&frame.encode()?)).await
    }

    async fn read(&mut self) -> Result<Frame> {
        let mut header = [0; 5];
        network(self.recv.read_exact(&mut header)).await?;
        let mut input = BytesMut::from(header.as_slice());
        if let Some(frame) = Frame::decode(&mut input)? { return Ok(frame); }
        let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        input.resize(4 + len, 0);
        network(self.recv.read_exact(&mut input[5..])).await?;
        Frame::decode(&mut input)?.context(tr("文件数据帧不完整", "incomplete file frame"))
    }

    async fn reply(&mut self) -> Result<Reply> {
        match Reply::decode(self.read().await?)? {
            Reply::Error { code, message } => Err(anyhow!(message).context(RemoteFailure(code))),
            reply => Ok(reply),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TransferProgress {
    done: u64,
    total: u64,
    rate: Option<u64>,
}

// The offset describes the logical file, not the amount written to the transport.
// Seed it from the validated resume offset, and do not count retransmitted payload
// towards speed. A receiver that discards its partial file can rewind the offset.
struct ProgressReporter {
    id: u128,
    sender: mpsc::WeakUnboundedSender<Command>,
    progress: Option<TransferProgress>,
    pending: Arc<StdMutex<Option<TransferProgress>>>,
    committed: u64,
    sent_high_water: u64,
    sample_bytes: u64,
    sampled_at: std::time::Instant,
}

impl ProgressReporter {
    fn new(id: u128, sender: mpsc::WeakUnboundedSender<Command>) -> Self {
        Self {
            id, sender, progress: None, pending: Arc::new(StdMutex::new(None)),
            committed: 0, sent_high_water: 0, sample_bytes: 0, sampled_at: std::time::Instant::now(),
        }
    }

    fn start(&mut self, total: Option<u64>) {
        // Keep the existing callback cadence and payload for iOS.
        if !cfg!(any(target_os = "android", test)) { return; }
        self.progress = total.map(|total| TransferProgress { total, ..Default::default() });
        self.sampled_at = std::time::Instant::now();
        self.emit();
    }

    fn emit(&self) {
        if let (Some(progress), Some(tx)) = (self.progress, self.sender.upgrade()) {
            // A slow inbox request can hold the queue. Coalesce unread samples so it
            // never floods the UI with stale updates when it resumes.
            let enqueue = self.pending.lock().unwrap().replace(progress).is_none();
            if enqueue {
                let _ = tx.send(Command::Progress { id: self.id, pending: self.pending.clone() });
            }
        }
    }

    fn offset(&mut self, offset: u64, data_bytes: u64) {
        self.offset_at(offset, data_bytes, std::time::Instant::now());
    }

    fn offset_at(&mut self, offset: u64, data_bytes: u64, now: std::time::Instant) {
        let Some(progress) = &mut self.progress else { return };
        let was_full = progress.total > 0 && progress.done == progress.total;
        progress.done = self.committed.saturating_add(offset).min(progress.total);
        let is_full = progress.total > 0 && progress.done == progress.total;
        let new_bytes = offset.saturating_sub(self.sent_high_water).min(data_bytes);
        self.sent_high_water = self.sent_high_water.max(offset);
        self.sample_bytes = self.sample_bytes.saturating_add(new_bytes);
        let elapsed = now.saturating_duration_since(self.sampled_at);
        if elapsed >= Duration::from_millis(250) {
            let rate = (u128::from(self.sample_bytes) * 1_000_000_000) / elapsed.as_nanos();
            progress.rate = Some(rate.min(u128::from(u64::MAX)) as u64);
            self.sample_bytes = 0;
            self.sampled_at = now;
            self.emit();
        } else if was_full != is_full {
            // Expose the real byte boundary even for a one-chunk transfer. Stored, not
            // this event, ends the job. A resumed transfer can also leave that boundary.
            progress.rate = None;
            self.emit();
        }
    }

    fn finish_item(&mut self, stored: u64) {
        self.committed = self.committed.saturating_add(stored);
        self.sent_high_water = 0;
        if let Some(progress) = &mut self.progress {
            progress.done = self.committed.min(progress.total);
        }
    }

    fn terminal(&self) -> Option<TransferProgress> {
        self.progress.map(|p| TransferProgress { rate: None, ..p })
    }
}

struct Job {
    id: u128,
    state: &'static str,
    task: Option<Transfer>,
    cancel: Option<oneshot::Sender<()>>,
    output: Output,
    error: Option<String>,
    progress: Option<TransferProgress>,
}

#[derive(Default)]
pub(super) struct Output {
    files: Vec<(PathBuf, u128)>,
    texts: Vec<(u128, String)>,
    skipped: usize,
}

impl Job {
    fn new(id: u128, task: Transfer) -> Self {
        Self { id, task: Some(task), state: "queued", cancel: None, output: Output::default(), error: None, progress: None }
    }

    fn snapshot(&self) -> Value {
        let mut value = json!({
            "id":format!("{:032x}", self.id), "state":self.state,
            "paths":self.output.files.iter().map(|(p, _)| p).collect::<Vec<_>>(),
            "texts":self.output.texts.iter().map(|(id, text)| json!({
                "id":format!("{id:032x}"), "text":text,
            })).collect::<Vec<_>>(),
        });
        if let Some(progress) = self.progress {
            value["bytesDone"] = json!(progress.done);
            value["bytesTotal"] = json!(progress.total);
            if let Some(rate) = progress.rate {
                value["bytesPerSecond"] = json!(rate);
            }
        }
        if let Some(e) = &self.error {
            value["error"] = json!(e);
        } else if self.output.skipped != 0 {
            value["error"] = json!(if is_english() {
                format!("Skipped {} inaccessible items", self.output.skipped)
            } else {
                format!("跳过 {} 个无法访问的项目", self.output.skipped)
            });
        }
        value
    }
}

#[derive(Default)]
struct Inbox {
    batch: u128,
    offers: Vec<Offer>,
    deferred: Vec<Offer>,
    confirm: bool,
    pulling: Option<u128>,
    // The UI owns the body until the user chooses an action. Keep only offer → job for receipts.
    previewing: BTreeMap<u128, u128>,
    published: BTreeSet<u128>,
}

impl Inbox {
    fn show(&self, client: &Client) {
        let bytes = self.offers.iter().fold(0u64, |n, f| n.saturating_add(f.len));
        let mut texts = self.offers.iter().filter(|o| o.kind == EntryKind::Text);
        let mut value = json!({
            "peer":client.peer.to_string(), "batch":format!("{:032x}", self.batch),
            "count":self.offers.len(), "bytes":bytes, "confirm":self.confirm,
            "textCount":texts.clone().count(),
        });
        if let Some(first) = texts.next() {
            value["textPreview"] = json!(first.name);
        }
        client.inner.cb.on_file_pending(&value.to_string());
    }

    fn set(&mut self, client: &Client, offers: Vec<Offer>, confirm: bool) {
        if self.offers == offers && self.confirm == confirm { return; }
        self.batch = new_id();
        self.offers = offers;
        self.confirm = confirm;
        self.show(client);
    }

    // A published item is never offered again if its receipt was lost in transit.
    async fn check(&mut self, client: &Client) -> Result<()> {
        let (mut offers, confirm) = match client.query(Request::Pending).await? {
            Reply::Pending(v) => (v, false),
            Reply::Incoming(v) => (v, true),
            _ => bail!("invalid pending file response"),
        };
        self.published.retain(|id| offers.iter().any(|o| o.id == *id));
        offers.retain(|o| !self.published.contains(&o.id) && !self.previewing.contains_key(&o.id));
        let confirm = confirm || (offers.iter().any(|o| o.kind == EntryKind::Text)
            && !client.inner.peers.lock().unwrap().get(&client.peer).is_some_and(|p| p.remembered));
        self.set(client, offers, confirm);
        self.ack(client).await
    }

    async fn ack(&mut self, client: &Client) -> Result<()> {
        while let Some(&id) = self.published.first() {
            ensure!(client.query(Request::Ack { id }).await? == Reply::Done, "file receipt not confirmed");
            self.published.remove(&id);
        }
        Ok(())
    }
}

async fn queue(
    client: Arc<Client>, sender: mpsc::WeakUnboundedSender<Command>,
    mut rx: mpsc::UnboundedReceiver<Command>,
) {
    let mut jobs: VecDeque<Job> = VecDeque::new();
    let mut inbox = Inbox::default();
    let mut stopped = None;
    while let Some(command) = rx.recv().await {
        let Some(tx) = sender.upgrade().filter(|_| !matches!(command, Command::Stop)) else {
            rx.close();
            stopped = Some(command);
            break;
        };
        let by_id = |id| jobs.iter().position(|j| j.id == id);
        match command {
            Command::Check(available) => {
                if !available {
                    inbox.set(&client, Vec::new(), false);
                } else if inbox.pulling.is_none() && let Err(e) = inbox.check(&client).await {
                    tracing::warn!("pending files: {e:#}");
                }
                continue;
            }
            Command::Decline(batch) => {
                if inbox.batch != batch { continue; }
                let ids: Vec<_> = inbox.offers.iter().map(|o| o.id).collect();
                inbox.set(&client, Vec::new(), false);
                for id in ids {
                    if let Err(e) = client.query(Request::Decline { id }).await {
                        tracing::warn!("decline transfer: {e:#}");
                        break;
                    }
                }
                continue;
            }
            Command::Accept(id, paths, texts) => {
                let mut received = false;
                for offer in &texts {
                    if inbox.previewing.get(offer) == Some(&id) {
                        inbox.previewing.remove(offer);
                        inbox.published.insert(*offer);
                        received = true;
                    }
                }
                if (texts.is_empty() || !paths.is_empty()) && inbox.pulling == Some(id)
                    && let Some(n) = by_id(id)
                    && jobs[n].cancel.is_none() && jobs[n].task.is_none()
                {
                    inbox.pulling = None;
                    for (path, offer) in jobs.remove(n).unwrap().output.files {
                        if paths.contains(&path) { inbox.published.insert(offer); }
                    }
                    received = true;
                }
                if !received { continue; }
                if let Err(e) = inbox.ack(&client).await {
                    tracing::warn!("receipt pending until next contact: {e:#}");
                }
                let _ = tx.send(Command::Check(true));
                continue;
            }
            Command::Send(id, paths) => {
                jobs.push_back(Job::new(id, Transfer::Send(paths)));
            }
            Command::SendText(id, text) => jobs.push_back(Job::new(id, Transfer::Text(text))),
            Command::Pull(id, batch, dest) => {
                if inbox.batch != batch || !inbox.offers.iter().any(|o| dest.is_some() || o.kind == EntryKind::Text) {
                    client.inner.cb.on_file_transfers_updated(&json!({
                        "peer":client.peer.to_string(), "jobs":[{"id":format!("{id:032x}"),"state":"failed","error":file_expired_for(is_english())}],
                    }).to_string());
                    continue;
                }
                // A preview fetch must never accept or stage files from a mixed batch;
                // stash non-text offers so they are restored if the preview pull fails.
                let offers = if dest.is_none() {
                    let (text, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut inbox.offers)
                        .into_iter()
                        .partition(|o| o.kind == EntryKind::Text);
                    inbox.deferred = rest;
                    text
                } else {
                    inbox.deferred.clear();
                    std::mem::take(&mut inbox.offers)
                };
                inbox.pulling = Some(id);
                inbox.show(&client);
                jobs.push_back(Job::new(id, Transfer::Pull(offers, dest)));
            }
            Command::Progress { id, pending } => {
                let Some(progress) = pending.lock().unwrap().take() else { continue };
                let Some(n) = by_id(id) else { continue };
                let job = &mut jobs[n];
                if job.state != "running" { continue; }
                job.progress = Some(progress);
                let snapshots: Vec<_> = jobs.iter().map(Job::snapshot).collect();
                client.inner.cb.on_file_transfers_updated(&json!({
                    "peer":client.peer.to_string(), "jobs":snapshots
                }).to_string());
                continue;
            }
            Command::Finished { id, result, output, preview_only, progress } => {
                let Some(n) = by_id(id) else { continue };
                let j = &mut jobs[n];
                j.cancel = None;
                inbox.previewing.extend(output.texts.iter().map(|(offer, _)| (*offer, id)));
                if inbox.pulling == Some(id) && output.files.is_empty() {
                    inbox.pulling = None;
                    let deferred = std::mem::take(&mut inbox.deferred);
                    // Never turn a bad auto-fetched preview into a tight request loop.
                    if !preview_only || matches!(result, Some(Ok(()))) {
                        let _ = tx.send(Command::Check(true));
                    } else if !deferred.is_empty() {
                        inbox.set(&client, deferred, inbox.confirm);
                    }
                }
                j.output = output;
                j.progress = progress;
                match result {
                    Some(Ok(())) => j.state = "completed",
                    Some(Err(e)) => {
                        tracing::warn!(peer = %client.peer.fmt_short(), "file transfer {id:032x} failed: {e}");
                        j.state = "failed";
                        j.error = Some(format!("{e:#}"));
                    }
                    None => j.state = "canceled",
                }
            }
            Command::Refresh => inbox.show(&client),
            Command::Stop => unreachable!(),
        }
        let running = jobs.iter().filter(|j| j.state == "running").count();
        for j in jobs.iter_mut().filter(|j| j.task.is_some()).take(2 - running) {
            let task = j.task.take().unwrap();
            let (stop, mut cancel) = oneshot::channel();
            j.state = "running";
            j.cancel = Some(stop);
            // Each upload has its own approval; the inbox connection never authorizes a push.
            let target = if matches!(task, Transfer::Send(_) | Transfer::Text(_)) {
                Arc::new(Client::new(&client.inner, client.peer))
            } else { client.clone() };
            // A running job must not keep the queue alive after the peer is forgotten.
            let finished = sender.clone();
            let mut work = Work { id: j.id, client: target, active: None, progress: ProgressReporter::new(j.id, sender.clone()) };
            tokio::spawn(async move {
                let preview_only = matches!(task, Transfer::Pull(_, None));
                let mut output = Output::default();
                let result = tokio::select! {
                    biased;
                    _ = &mut cancel => None,
                    result = work.run(task, &mut output) => Some(result),
                };
                // Cancel only over the authorized connection; never redial or prompt after refusal.
                if let Some(id) = work.active {
                    let connection = work.client.connection.lock().await.clone();
                    if let Some(c) = connection.filter(|c| c.close_reason().is_none()) {
                        let _ = timeout(Duration::from_secs(2), async {
                            let mut stream = Stream::open(&c, Request::Cancel { id }).await?;
                            stream.reply().await
                        }).await;
                    }
                }
                if let Some(tx) = finished.upgrade() {
                    let _ = tx.send(Command::Finished { id: work.id, result, output, preview_only, progress: work.progress.terminal() });
                }
            });
        }
        let snapshots: Vec<_> = jobs.iter().map(Job::snapshot).collect();
        client.inner.cb.on_file_transfers_updated(&json!({
            "peer":client.peer.to_string(), "jobs":snapshots
        }).to_string());
        jobs.retain_mut(|j| {
            j.output.texts.clear();
            j.task.is_some() || j.cancel.is_some() || inbox.pulling == Some(j.id)
        });
    }
    inbox.set(&client, Vec::new(), false);
    let mut canceled = BTreeSet::new();
    for j in jobs {
        if j.cancel.is_some() || j.task.is_some() { canceled.insert(j.id); }
    }
    // The UI owns staging files as soon as enqueue succeeds, before a Job exists.
    while let Some(command) = stopped {
        match command {
            Command::Send(id, _) | Command::SendText(id, _) | Command::Pull(id, _, _) => { canceled.insert(id); }
            _ => {}
        }
        stopped = rx.try_recv().ok();
    }
    if !canceled.is_empty() {
        client.inner.cb.on_file_transfers_updated(&json!({
            "peer": client.peer.to_string(),
            "jobs": canceled.iter().map(|id| json!({"id": format!("{id:032x}"), "state": "canceled"})).collect::<Vec<_>>()
        }).to_string());
    }
}

struct Work {
    id: u128,
    client: Arc<Client>,
    active: Option<u128>,
    progress: ProgressReporter,
}

struct Item {
    local: PathBuf,
    remote: FilePath,
    offer: Option<u128>,
    directory: bool,
    len: u64,
    modified_ms: i64,
}

fn child(dir: &FilePath, name: &str) -> Result<FilePath> {
    ensure!(path_parts(name)?.count() == 1, tr("文件名无效", "invalid file name"));
    let relative = if dir.relative.is_empty() { name.into() } else { format!("{}/{name}", dir.relative) };
    Ok(FilePath { relative })
}

fn identity(meta: &std::fs::Metadata) -> Result<(u64, i64)> {
    let time = meta.modified()?.duration_since(UNIX_EPOCH)?.as_millis() as i64;
    Ok((if meta.is_file() { meta.len() } else { 0 }, time))
}

async fn uploads(inputs: Vec<PathBuf>, dir: FilePath, out: &mut Output) -> Result<Vec<Item>> {
    let mut pending: VecDeque<_> = inputs.into_iter().map(|path| (path, dir.clone())).collect();
    let mut items = Vec::new();
    while let Some((local, parent)) = pending.pop_front() {
        let meta = match fs::symlink_metadata(&local).await {
            Ok(m) if m.is_file() || m.is_dir() => m,
            Ok(_) => { out.skipped += 1; continue; }
            Err(e) if e.kind() == ErrorKind::PermissionDenied => { out.skipped += 1; continue; }
            Err(e) => return Err(e.into()),
        };
        let remote = child(&parent, local.file_name().and_then(|s| s.to_str()).context(tr("源文件名无效", "invalid source name"))?)?;
        let (len, modified_ms) = identity(&meta)?;
        if meta.is_dir() {
            let mut list = match fs::read_dir(&local).await {
                Ok(dir) => dir,
                Err(e) if e.kind() == ErrorKind::PermissionDenied => { out.skipped += 1; continue; }
                Err(e) => return Err(e.into()),
            };
            while let Some(entry) = list.next_entry().await? {
                pending.push_back((entry.path(), remote.clone()));
            }
        }
        items.push(Item { local, remote, offer: None, directory: meta.is_dir(), len, modified_ms });
    }
    Ok(items)
}

#[derive(Debug)]
struct RemoteFailure(u16);

impl std::fmt::Display for RemoteFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", tr("文件请求失败", "file request failed"), self.0)
    }
}

fn denied(err: &anyhow::Error) -> bool {
    err.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == ErrorKind::PermissionDenied)
}

fn check_space(dir: &Path, total: u64) -> Result<()> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
        let path = CString::new(dir.as_os_str().as_bytes())?;
        let mut stats = MaybeUninit::<libc::statvfs>::uninit();
        if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let stats = unsafe { stats.assume_init() };
        let free = (stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64);
        ensure!(free >= total, tr("本机剩余空间不足", "not enough free space locally"));
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let _ = (dir, total);
    Ok(())
}

fn check_parent(path: &Path) -> Result<()> {
    let parent = path.parent().context(tr("缺少上级目录", "missing file parent"))?;
    ensure!(parent.canonicalize()? == parent, tr("目标目录不安全", "unsafe destination directory"));
    Ok(())
}

struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.0)
            && e.kind() != ErrorKind::NotFound
        {
            tracing::warn!("could not remove transfer partial: {e}");
        }
    }
}

impl Part {
    fn publish(&self, path: &Path, id: u128, out: &mut Output) -> Result<()> {
        check_parent(path)?;
        let stem = path.file_stem().and_then(|s| s.to_str()).context(tr("文件名无效", "invalid file name"))?;
        let ext = path.extension().map(|ext| format!(".{}", ext.to_string_lossy())).unwrap_or_default();
        let mut candidate = path.to_owned();
        for n in 1..=10_000 {
            // Android app sandboxes deny hard links; publish without overwriting on every platform.
            #[cfg(target_os = "android")]
            let published = {
                use std::{ffi::CString, os::unix::ffi::OsStrExt};
                let from = CString::new(self.0.as_os_str().as_bytes())?;
                let to = CString::new(candidate.as_os_str().as_bytes())?;
                let result = unsafe {
                    libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, from.as_ptr(),
                        libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE)
                };
                if result == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
            };
            #[cfg(not(target_os = "android"))]
            let published = std::fs::hard_link(&self.0, &candidate);
            match published {
                Ok(()) => {
                    out.files.push((candidate, id));
                    return Ok(());
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    candidate = path.with_file_name(format!("{stem} ({n}){ext}"));
                }
                Err(e) => return Err(e.into()),
            }
        }
        bail!(tr("同名文件过多", "too many file name collisions"))
    }
}

fn terminal_close(err: &ConnectionError) -> bool {
    // TLS alert 120: no_application_protocol.
    let no_alpn = iroh::endpoint::TransportErrorCode::crypto(120);
    match err {
        ConnectionError::ApplicationClosed(c) =>
            c.error_code.into_inner() != u64::from(rc_proto::proto::CLOSE_DISCONNECTED),
        ConnectionError::TransportError(e) => e.code == no_alpn,
        ConnectionError::ConnectionClosed(c) => c.error_code == no_alpn,
        _ => false,
    }
}

impl Work {
    async fn run(&mut self, task: Transfer, out: &mut Output) -> Result<()> {
        let items = match task {
            Transfer::Send(paths) => {
                uploads(paths, FilePath { relative: String::new() }, out).await?
            }
            Transfer::Text(text) => {
                let reply = self.client.query(Request::PutText { id: self.id, text }).await?;
                ensure!(reply == Reply::Done, tr("对方未接受文字", "text not accepted"));
                return Ok(());
            }
            Transfer::Pull(offers, dest) => {
                let (texts, files): (Vec<_>, Vec<_>) = offers.into_iter().partition(|o| o.kind == EntryKind::Text);
                for offer in texts {
                    let Reply::Text(text) = self.client.query(Request::GetInit { id: offer.id, offset: 0 }).await?
                        else { bail!(tr("文字已失效", "text not available")) };
                    ensure!(text.len() as u64 == offer.len && text.starts_with(&offer.name), tr("来源文字已更改", "text source changed"));
                    out.texts.push((offer.id, text));
                }
                if files.is_empty() { return Ok(()); }
                ensure!(files.iter().all(|o| o.kind == EntryKind::File), tr("不支持接收待传目录", "unsupported pending directory"));
                let dest = dest.context(tr("缺少接收目录", "missing destination"))?;
                fs::create_dir_all(&dest).await?;
                let dir = fs::canonicalize(&dest).await?;
                let total = files.iter().try_fold(0u64, |n, o| n.checked_add(o.len)).context(tr("传输内容过大", "transfer too large"))?;
                check_space(&dir, total)?;
                files.into_iter().map(|offer| Item {
                    local: dir.join(&offer.name),
                    remote: FilePath { relative: offer.name },
                    offer: Some(offer.id), directory: false, len: offer.len, modified_ms: offer.modified_ms,
                }).collect()
            }
        };
        let total = items.iter().try_fold(0u64, |sum, item| sum.checked_add(item.len));
        self.progress.start(total);
        let mut completed = 0;
        let mut expired = false;
        for item in items {
            let len = item.len;
            match self.copy(item, out).await {
                Ok(()) => {
                    completed += 1;
                    self.progress.finish_item(len);
                }
                Err(e) if matches!(e.downcast_ref::<RemoteFailure>(), Some(RemoteFailure(410))) => {
                    expired = true;
                    self.progress.finish_item(0);
                }
                Err(e) if denied(&e) => {
                    out.skipped += 1;
                    self.progress.finish_item(0);
                }
                Err(e) => return Err(e),
            }
            self.active = None;
        }
        ensure!(!expired, file_expired_for(is_english()));
        ensure!(completed > 0, tr("没有可访问的文件", "no accessible files"));
        Ok(())
    }

    async fn copy(&mut self, item: Item, out: &mut Output) -> Result<()> {
        let mut id = item.offer.unwrap_or_else(new_id);
        let mut partial = None;
        if item.offer.is_some() {
            check_parent(&item.local)?;
            ensure!(!item.remote.relative.to_ascii_lowercase().ends_with(".rcpart"), tr("文件名为系统保留名称", "reserved file name"));
            let path = item.local.with_file_name(format!(".{:032x}.rcpart", new_id()));
            let file = std::fs::File::create_new(&path)?;
            partial = Some((Part(path), fs::File::from_std(file)));
        }
        let proof = if item.offer.is_some() { "pending:" } else { "" };
        let mut attempt = 0;
        loop {
            self.active = item.offer.is_none().then_some(id);
            let mut connection = None;
            let result = async {
                let conn = connection.insert(self.client.open(proof, attempt).await?);
                if let Some((part, file)) = &mut partial {
                    Self::download(conn, id, &item, part, file, out, &mut self.progress).await
                } else {
                    Self::upload(conn, id, &item, &mut self.progress).await
                }
            }.await;
            match result {
                Ok(()) => return Ok(()),
                Err(e) if e.is::<Transport>() => {
                    if let Some(conn) = &connection {
                        self.client.reset_transport(conn).await;
                    }
                    let closed = connection.as_ref().and_then(Connection::close_reason);
                    let retry = attempt < 3 && !closed.as_ref().is_some_and(terminal_close)
                        && !e.chain().filter_map(|cause| cause.downcast_ref::<ConnectionError>()).any(terminal_close);
                    tracing::warn!(peer = %self.client.peer.fmt_short(), attempt, retry, "file copy: {}", e.root_cause());
                    if !retry { return Err(e); }
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                }
                Err(e) if matches!(e.downcast_ref::<RemoteFailure>(), Some(RemoteFailure(412))) && attempt == 0 => {
                    if item.offer.is_some() { return Err(e); }
                    id = new_id();
                }
                Err(e) => return Err(e),
            }
            attempt += 1;
        }
    }

    async fn upload(conn: &Connection, id: u128, item: &Item, progress: &mut ProgressReporter) -> Result<()> {
        let mut stream = Stream::open(conn, Request::PutInit {
            id, file: item.remote.clone(), len: item.len,
            modified_ms: item.modified_ms,
            kind: if item.directory { EntryKind::Directory } else { EntryKind::File },
        }).await?;
        let Reply::Ready { len, resume_offset, .. } = stream.reply().await?
            else { bail!(tr("对方未接受上传", "upload not accepted")) };
        ensure!(len == item.len, tr("上传长度不符", "upload length mismatch"));
        ensure!(resume_offset <= len, tr("上传续传偏移无效", "invalid upload resume offset"));
        if !item.directory {
            ensure!(fs::symlink_metadata(&item.local).await?.is_file(), tr("源文件已不是普通文件", "source is no longer a regular file"));
            let mut file = fs::File::open(&item.local).await?;
            let expected = (item.len, item.modified_ms);
            ensure!(identity(&file.metadata().await?)? == expected, tr("源文件已更改", "source changed"));
            file.seek(std::io::SeekFrom::Start(resume_offset)).await?;
            let mut offset = resume_offset;
            progress.offset(offset, 0);
            let mut buf = vec![0u8; 5 + MAX_CHUNK];
            buf[4] = Kind::Data as u8;
            while offset < len {
                let chunk = (len - offset).min(MAX_CHUNK as u64) as usize;
                let n = file.read(&mut buf[5..5 + chunk]).await?;
                ensure!(n > 0, tr("源文件已截短", "source truncated"));
                buf[..4].copy_from_slice(&(1 + n as u32).to_be_bytes());
                network(stream.send.write_all(&buf[..5 + n])).await?;
                offset += n as u64;
                progress.offset(offset, n as u64);
            }
            ensure!(identity(&file.metadata().await?)? == expected, tr("上传时源文件已更改", "source changed during upload"));
        }
        stream.write(Frame { kind: Kind::Finish, payload: Bytes::new() }).await?;
        stream.send.finish().context(Transport)?;
        let Reply::Stored { .. } = stream.reply().await? else { bail!(tr("对方未确认上传", "upload not confirmed")) };
        Ok(())
    }

    async fn download(
        conn: &Connection, id: u128, item: &Item, part: &Part, file: &mut fs::File, out: &mut Output,
        progress: &mut ProgressReporter,
    ) -> Result<()> {
        let offset = file.stream_position().await?;
        let mut stream = Stream::open(conn, Request::GetInit { id, offset }).await?;
        let Reply::Ready { len, modified_ms, resume_offset } = stream.reply().await?
            else { bail!(tr("对方未接受下载", "download not accepted")) };
        ensure!((len, modified_ms, resume_offset) == (item.len, item.modified_ms, offset), tr("下载源文件已更改", "download source changed"));
        let mut pos = offset;
        progress.offset(pos, 0);
        loop {
            let frame = stream.read().await?;
            match frame.kind {
                Kind::Data => {
                    let n = frame.payload.len() as u64;
                    ensure!(n > 0 && n <= len - pos, tr("文件分块无效", "invalid file chunk"));
                    file.write_all(&frame.payload).await?;
                    pos += n;
                    progress.offset(pos, n);
                }
                Kind::Finish if frame.payload.is_empty() && pos == len => break,
                Kind::Error => {
                    if let Reply::Error { code, message } = Reply::decode(frame)? {
                        return Err(anyhow!(message).context(RemoteFailure(code)));
                    }
                    bail!(tr("错误数据帧无效", "invalid error frame"));
                }
                _ => bail!(tr("下载未完成", "incomplete download")),
            }
        }
        file.flush().await?;
        file.sync_data().await?;
        part.publish(&item.local, id, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::{Endpoint, EndpointAddr, RelayMode, endpoint::presets::Minimal};

    #[test]
    fn progress_uses_verified_resume_offsets_and_counts_unique_payload() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut meter = ProgressReporter::new(42, tx.downgrade());
        meter.start(Some(1000));
        let Command::Progress { id, pending } = rx.try_recv().unwrap() else { panic!("no initial progress") };
        let progress = pending.lock().unwrap().take().unwrap();
        assert_eq!((id, progress.done, progress.total, progress.rate), (42, 0, 1000, None));
        let t = meter.sampled_at + Duration::from_millis(50);
        meter.offset_at(300, 0, t);
        meter.offset_at(400, 100, t);
        meter.offset_at(350, 0, t);
        meter.offset_at(450, 100, t);
        assert_eq!(meter.sample_bytes, 150);
        assert_eq!(meter.terminal().unwrap().done, 450);
        meter.finish_item(450);
        meter.offset_at(50, 50, t);
        assert_eq!(meter.sample_bytes, 200);
        assert_eq!(meter.terminal().unwrap().done, 500);
        assert!(rx.try_recv().is_err(), "chunks must not publish faster than the sampling interval");
    }

    #[test]
    fn byte_boundary_bypasses_throttle_without_faking_completion_or_speed() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut meter = ProgressReporter::new(7, tx.downgrade());
        let event = |rx: &mut mpsc::UnboundedReceiver<Command>| {
            let Command::Progress { pending, .. } = rx.try_recv().expect("expected byte sample")
                else { panic!("byte boundary must not finish the job") };
            let result = pending.lock().unwrap().take().unwrap();
            (result.done, result.total, result.rate)
        };
        meter.start(Some(5));
        assert_eq!(event(&mut rx), (0, 5, None));
        let now = meter.sampled_at;
        meter.offset_at(2, 2, now);
        assert!(rx.try_recv().is_err());
        meter.offset_at(5, 3, now);
        assert_eq!(event(&mut rx), (5, 5, None));
        meter.offset_at(5, 0, now);
        assert!(rx.try_recv().is_err());
        meter.offset_at(3, 0, now);
        assert_eq!(event(&mut rx), (3, 5, None));
        meter.offset_at(5, 2, now);
        assert_eq!(event(&mut rx), (5, 5, None));
        assert_eq!(meter.sample_bytes, 5, "retry must not double-count throughput");
    }

    #[test]
    fn progress_rate_sample_is_throttled_and_terminal_does_not_reuse_it() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut meter = ProgressReporter::new(3, tx.downgrade());
        meter.start(Some(900));
        // Leave the initial notification queued; the first sampled rate replaces
        // that pending snapshot without enqueueing a second callback.
        meter.offset_at(100, 100, meter.sampled_at + Duration::from_millis(500));
        let Command::Progress { pending, .. } = rx.try_recv().unwrap() else { panic!("no rate sample") };
        let progress = pending.lock().unwrap().take().unwrap();
        assert_eq!(progress.rate, Some(200));
        assert_eq!(progress.done, 100);
        assert!(rx.try_recv().is_err());
        assert_eq!(meter.terminal().unwrap().rate, None);
    }

    #[test]
    fn transfer_retries_disconnect_but_not_a_refusal_or_unsupported_alpn() {
        use rc_proto::proto::{CLOSE_DENIED, CLOSE_DISCONNECTED, CLOSE_LOCKED, CLOSE_NOT_MET, CLOSE_STOPPED};
        for code in [CLOSE_DENIED, CLOSE_LOCKED, CLOSE_NOT_MET, CLOSE_STOPPED, CLOSE_DISCONNECTED] {
            let close = iroh::endpoint::ApplicationClose { error_code: code.into(), reason: Default::default() };
            assert_eq!(terminal_close(&ConnectionError::ApplicationClosed(close)), code != CLOSE_DISCONNECTED);
        }
        let alpn = iroh::endpoint::TransportError::new(
            iroh::endpoint::TransportErrorCode::crypto(120), "no_application_protocol".into(),
        );
        assert!(terminal_close(&ConnectionError::TransportError(alpn)));
    }

    #[test]
    fn file_errors_follow_the_selected_language() {
        for (en, offline, pending, pull, expired) in [
            (false, "目标电脑未在线", "当前未连上", "来源电脑", "文件已失效"),
            (true, "offline", "Not connected", "source computer", "no longer available"),
        ] {
            for op in [Operation::SendFiles, Operation::SendText] {
                assert!(file_unavailable_for(op, true, en).contains(offline));
                assert!(file_unavailable_for(op, false, en).contains(pending));
            }
            assert!(file_unavailable_for(Operation::PullFiles, true, en).contains(pull));
            assert!(file_expired_for(en).contains(expired));
        }
    }

    #[test]
    fn offline_send_does_not_start_or_queue_transfer() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("rc-file-offline-{:032x}", new_id()));
        let inner = super::super::keep_tests::offline_inner(&dir);
        let id = SecretKey::generate().public();
        let mut p = PeerState::new();
        p.file_peer_offline();
        inner.peers.lock().unwrap().insert(id, p);
        let eng = Engine { rt: tokio::runtime::Builder::new_current_thread().enable_all().build()?, inner };
        let payload = json!({"peer":id.to_string(), "id":format!("{:032x}", new_id()),
            "sources":[dir.join("example.txt")]}).to_string();
        assert!(eng.file_operation(Operation::SendFiles, &payload).unwrap_err().to_string().contains("目标电脑未在线"));
        let message = |text: &str| json!({"peer":id.to_string(), "id":format!("{:032x}", new_id()), "text":text}).to_string();
        assert!(eng.file_operation(Operation::SendText, &message("你好")).unwrap_err().to_string().contains("目标电脑未在线"));
        let too_long = "字".repeat(rc_proto::files::MAX_TEXT / 3 + 1);
        assert!(eng.file_operation(Operation::SendText, &message(&too_long)).unwrap_err().to_string().contains("64 KiB"));
        assert!(eng.inner.peers.lock().unwrap()[&id].files.is_none());
        drop(eng);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    async fn until(
        events: &mut mpsc::UnboundedReceiver<(&'static str, String)>,
        kind: &str,
        matches: impl Fn(&Value) -> bool,
    ) -> Value {
        while let Some((tag, json)) = events.recv().await {
            let value = serde_json::from_str(&json).unwrap();
            if tag == kind && matches(&value) { return value; }
        }
        panic!("missing {kind} callback")
    }

    #[tokio::test]
    async fn stopping_queue_cancels_running_and_unregistered_ids_once() -> Result<()> {
        for explicit_stop in [false, true] {
            let dir = std::env::temp_dir().join(format!("rc-file-stop-{:032x}", new_id()));
            let (events, mut observed) = mpsc::unbounded_channel();
            let inner = super::super::keep_tests::offline_inner_with_file_events(&dir, Some(events));
            let client = Arc::new(Client::new(&inner, SecretKey::generate().public()));
            let (tx, rx) = mpsc::unbounded_channel();
            let mut worker = std::pin::pin!(queue(client, tx.downgrade(), rx));
            tx.send(Command::SendText(1, "in flight".into())).unwrap();
            tokio::select! {
                biased;
                _ = &mut worker => panic!("queue stopped early"),
                _ = until(&mut observed, "jobs", |v| v["jobs"][0]["state"] == "running") => {}
            }
            if explicit_stop { tx.send(Command::Stop).unwrap(); }
            tx.send(Command::Send(2, vec![dir.join("queued")])).unwrap();
            tx.send(Command::Pull(3, 0, None)).unwrap();
            tx.send(Command::SendText(4, "queued".into())).unwrap();
            if !explicit_stop { drop(tx); }
            worker.await;
            let (tag, payload) = observed.try_recv()?;
            assert_eq!(tag, "jobs");
            let value: Value = serde_json::from_str(&payload)?;
            let jobs = value["jobs"].as_array().unwrap();
            assert!(jobs.iter().all(|job| job["state"] == "canceled"));
            assert!(jobs.iter().all(|job| job.get("bytesPerSecond").is_none()));
            assert_eq!(jobs.iter().map(|j| hex_id(&j["id"])).collect::<Result<Vec<_>>>()?, [1, 2, 3, 4]);
            assert!(observed.try_recv().is_err());
            fs::remove_dir_all(dir).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn tiny_push_reports_full_bytes_while_receipt_is_withheld() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("rc-mobile-delayed-receipt-{:032x}", new_id()));
        let (events, mut observed) = mpsc::unbounded_channel();
        let inner = super::super::keep_tests::offline_inner_with_file_events(&dir, Some(events));
        let server = Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled)
            .alpns(vec![FILES_ALPN.to_vec()]).bind().await?;
        let mobile = Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled).bind().await?;
        let port = server.bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap().port();
        let mut state = PeerState::new();
        state.lan = Some((([127, 0, 0, 1], port).into(), std::time::Instant::now()));
        inner.peers.lock().unwrap().insert(server.id(), state);
        *inner.endpoint.lock().unwrap() = Some(mobile.clone());
        let client = Arc::new(Client::new(&inner, server.id()));
        let (tx, rx) = mpsc::unbounded_channel();
        let worker = tokio::spawn(queue(client, tx.downgrade(), rx));
        let path = dir.join("tiny.bin");
        fs::write(&path, b"x").await?;
        let (release, wait) = oneshot::channel();
        let peer = async {
            let conn = server.accept().await.unwrap().await?;
            let _proof = rc_net::net::read_file_identity(&conn).await?;
            let (send, recv) = conn.accept_bi().await?;
            let mut s = Stream { send, recv };
            let Request::PutInit { file, len: 1, modified_ms, .. } = Request::decode(s.read().await?)?
                else { bail!("expected one-byte upload") };
            s.write(Reply::Ready { len: 1, modified_ms, resume_offset: 0 }.encode()?).await?;
            let bytes = s.read().await?;
            assert_eq!(bytes.kind, Kind::Data);
            assert_eq!(bytes.payload.as_ref(), b"x");
            assert_eq!(s.read().await?.kind, Kind::Finish);
            wait.await?;
            s.write(Reply::Stored { file }.encode()?).await?;
            s.send.finish()?;
            // The peer connection remains alive until the client actually consumes Stored.
            let _ = s.send.stopped().await;
            Ok::<_, anyhow::Error>(())
        };
        let check = async {
            tx.send(Command::Send(7, vec![path])).unwrap();
            let _ = until(&mut observed, "jobs", |v| {
                let job = &v["jobs"][0];
                assert_ne!(job["state"], "completed", "no receipt has been sent");
                job["state"] == "running" && job["bytesDone"] == 1 && job["bytesTotal"] == 1
            }).await;
            release.send(()).unwrap();
            until(&mut observed, "jobs", |v| v["jobs"][0]["state"] == "completed").await;
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(10), async { tokio::try_join!(peer, check) }).await??;
        tx.send(Command::Stop).unwrap();
        worker.await?;
        server.close().await;
        mobile.close().await;
        fs::remove_dir_all(dir).await?;
        Ok(())
    }

    #[tokio::test]
    async fn mobile_text_is_memory_only_and_receipts_follow_each_action() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("rc-text-{:032x}", new_id()));
        let (events, mut observed) = mpsc::unbounded_channel();
        let inner = super::super::keep_tests::offline_inner_with_file_events(&dir, Some(events));
        let server = Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled)
            .alpns(vec![FILES_ALPN.to_vec()]).bind().await?;
        let mobile = Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled).bind().await?;
        let port = server.bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap().port();
        let mut state = PeerState::new();
        state.lan = Some((([127, 0, 0, 1], port).into(), std::time::Instant::now()));
        inner.peers.lock().unwrap().insert(server.id(), state);
        *inner.endpoint.lock().unwrap() = Some(mobile.clone());
        let client = Arc::new(Client::new(&inner, server.id()));
        let (tx, rx) = mpsc::unbounded_channel();
        let work = tokio::spawn(queue(client, tx.downgrade(), rx));
        let link = "https://example.org/你好";
        let body = "普通文字\n第二行";
        let peer = async {
            let push = server.accept().await.unwrap().await?;
            assert_eq!(rc_net::net::read_file_identity(&push).await?, "text:");
            let (send, recv) = push.accept_bi().await?;
            let mut s = Stream { send, recv };
            assert_eq!(Request::decode(s.read().await?)?, Request::PutText { id: 73, text: body.into() });
            s.write(Reply::Done.encode()?).await?;
            s.send.finish()?;
            let pull = server.accept().await.unwrap().await?;
            assert_eq!(rc_net::net::read_file_identity(&pull).await?, "pending:");
            let mut offers = vec![
                Offer { id: 8, name: "untouched.bin".into(), kind: EntryKind::File, len: 7, modified_ms: 0 },
                Offer { id: 9, name: link.into(), kind: EntryKind::Text, len: link.len() as u64, modified_ms: 0 },
                Offer { id: 10, name: "普通".into(), kind: EntryKind::Text, len: body.len() as u64, modified_ms: 0 },
            ];
            let mut acks = Vec::new();
            let mut receipts_checked = 0;
            loop {
                let (send, recv) = pull.accept_bi().await?;
                let mut s = Stream { send, recv };
                let reply = match Request::decode(s.read().await?)? {
                    Request::Pending => Reply::Pending(offers.clone()),
                    Request::GetInit { id: 9, offset: 0 } => Reply::Text(link.into()),
                    Request::GetInit { id: 10, offset: 0 } => Reply::Text(body.into()),
                    Request::Ack { id } => {
                        acks.push(id);
                        offers.retain(|o| o.id != id);
                        Reply::Done
                    }
                    other => panic!("unexpected request {other:?}"),
                };
                s.write(reply.encode()?).await?;
                s.send.finish()?;
                if !acks.is_empty() && matches!(reply, Reply::Pending(_)) {
                    receipts_checked += 1;
                    if receipts_checked == 2 { break; }
                }
            }
            assert_eq!(acks, [10, 9]);
            assert_eq!(offers[0].id, 8);
            Ok::<_, anyhow::Error>(())
        };
        let run = async {
            tx.send(Command::SendText(73, body.into())).unwrap();
            until(&mut observed, "jobs", |v| v["jobs"][0]["state"] == "completed").await;
            tx.send(Command::Check(true)).unwrap();
            until(&mut observed, "pending", |v| v["count"] == 3 && v["confirm"] == true).await;
            inner.peers.lock().unwrap().get_mut(&server.id()).unwrap().remembered = true;
            tx.send(Command::Check(true)).unwrap();
            let p = until(&mut observed, "pending", |v| v["count"] == 3 && v["confirm"] == false).await;
            assert_eq!(p["textCount"], 2);
            assert_eq!(p["textPreview"], link);
            tx.send(Command::Pull(74, hex_id(&p["batch"])?, None)).unwrap();
            let v = until(&mut observed, "jobs", |v| v["jobs"][0]["state"] == "completed").await;
            let job = &v["jobs"][0];
            assert_eq!(job["paths"], json!([]));
            assert_eq!(job["texts"][0]["text"], link);
            assert_eq!(job["texts"][1]["text"], body);
            assert_eq!(hex_id(&job["texts"][1]["id"])?, 10);
            until(&mut observed, "pending", |v| v["count"] == 1 && v["textCount"] == 0).await;
            tx.send(Command::Accept(73, vec![], vec![9])).unwrap();
            tx.send(Command::Accept(74, vec![], vec![8, 10])).unwrap();
            tx.send(Command::Accept(74, vec![], vec![10, 9])).unwrap();
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(10), async { tokio::try_join!(peer, run) }).await??;
        tx.send(Command::Stop).unwrap();
        work.await?;
        server.close().await;
        mobile.close().await;
        fs::remove_dir_all(dir).await?;
        Ok(())
    }

    #[tokio::test]
    async fn file_queue_clears_declines_and_acks_only_the_published_part_of_an_expired_batch() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("rc-file-outcomes-{:032x}", new_id()));
        let (events, mut observed) = mpsc::unbounded_channel();
        let inner = super::super::keep_tests::offline_inner_with_file_events(&dir, Some(events));
        let server = Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled)
            .alpns(vec![FILES_ALPN.to_vec()]).bind().await?;
        let mobile = Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled).bind().await?;
        let addr = server.bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap();
        let target = EndpointAddr::new(server.id()).with_ip_addr(([127, 0, 0, 1], addr.port()).into());
        let (host, conn) = tokio::join!(
            async { server.accept().await.unwrap().await.unwrap() }, mobile.connect(target, FILES_ALPN),
        );
        let client = Arc::new(Client { inner: inner.clone(), peer: server.id(), connection: Mutex::new(Some(conn?)) });
        let (tx, rx) = mpsc::unbounded_channel();
        let work = tokio::spawn(queue(client, tx.downgrade(), rx));
        let offer = |id, name: &str| Offer { id, kind: EntryKind::File, name: name.into(), len: 3, modified_ms: 42 };
        let peer = async {
            for step in 0..11 {
                let (send, recv) = host.accept_bi().await?;
                let mut stream = Stream { send, recv };
                let request = Request::decode(stream.read().await?)?;
                let reply = match (step, request) {
                    (0 | 1, Request::Pending) => Reply::Incoming(vec![offer(21, "declined.txt")]),
                    (2, Request::Decline { id: 21 }) => Reply::Done,
                    (3, Request::Pending) => Reply::Pending(vec![offer(22, "own.txt")]),
                    (4, Request::Decline { id: 22 }) => Reply::Done,
                    (5, Request::Pending) => Reply::Pending(vec![offer(44, "saved.txt"), offer(45, "expired.txt")]),
                    (6, Request::GetInit { id: 44, offset: 0 }) => {
                        stream.write(Reply::Ready { len: 3, modified_ms: 42, resume_offset: 0 }.encode()?).await?;
                        stream.write(Frame { kind: Kind::Data, payload: Bytes::from_static(b"abc") }).await?;
                        stream.write(Frame { kind: Kind::Finish, payload: Bytes::new() }).await?;
                        stream.send.finish()?;
                        continue;
                    }
                    (7, Request::GetInit { id: 45, offset: 0 }) => Reply::Error { code: 410, message: "文件已失效".into() },
                    (8, Request::Ack { id: 44 }) => Reply::Error { code: 503, message: "receipt unavailable".into() },
                    (9, Request::Pending) => Reply::Pending(vec![offer(44, "saved.txt")]),
                    (10, Request::Ack { id: 44 }) => Reply::Done,
                    other => panic!("unexpected request {other:?}"),
                };
                stream.write(reply.encode()?).await?;
                stream.send.finish()?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let run = async {
            let mut state = PeerState::new();
            state.status = PeerStatus::Online { rtt_ms: 0, path: super::super::PathKind::Direct };
            state.files = Some(tx.clone());
            state.file_hint(&inner, server.id(), rc_proto::proto::EVENT_FILES_PENDING);
            until(&mut observed, "pending", |v| v["count"] == 1 && v["confirm"] == true).await;
            state.file_peer_offline();
            until(&mut observed, "pending", |v| v["count"] == 0).await;
            for confirm in [true, false] {
                tx.send(Command::Check(true)).unwrap();
                let prompt = until(&mut observed, "pending", |v| v["count"] == 1 && v["confirm"] == confirm).await;
                tx.send(Command::Decline(hex_id(&prompt["batch"])?)).unwrap();
                until(&mut observed, "pending", |v| v["count"] == 0).await;
            }

            tx.send(Command::Check(true)).unwrap();
            let waiting = until(&mut observed, "pending", |v| v["count"] == 2).await;
            tx.send(Command::Pull(81, hex_id(&waiting["batch"])?, Some(dir.clone()))).unwrap();
            let jobs = until(&mut observed, "jobs", |v| v["jobs"][0]["state"] == "failed").await;
            assert_eq!(jobs["jobs"][0]["error"], "文件已失效");
            assert_eq!(jobs["jobs"][0]["paths"].as_array().unwrap().len(), 1);
            let saved = dir.canonicalize()?.join("saved.txt");
            assert_eq!(fs::read(&saved).await?, b"abc");
            assert!(!dir.join("expired.txt").exists());
            tx.send(Command::Accept(81, vec![saved], vec![])).unwrap();
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(10), async { tokio::try_join!(peer, run) }).await??;
        tx.send(Command::Refresh).unwrap();
        // Check/ack runs before this refresh. The previously published item must not return.
        assert!(timeout(Duration::from_secs(3), async {
            loop {
                let (tag, json) = observed.recv().await.unwrap();
                if tag == "pending" {
                    let v: Value = serde_json::from_str(&json).unwrap();
                    return v["count"] == 0;
                }
            }
        }).await?);
        tx.send(Command::Stop).unwrap();
        work.await?;
        server.close().await;
        mobile.close().await;
        fs::remove_dir_all(dir).await?;
        Ok(())
    }

    #[tokio::test]
    async fn mobile_transfer_resumes_both_directions_without_overwriting() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("rc-files-{:032x}", new_id()));
        let inner = super::super::keep_tests::offline_inner(&dir);
        let server = Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled)
            .alpns(vec![FILES_ALPN.to_vec()]).bind().await?;
        let mobile = Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled).bind().await?;
        let addr = server.bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap();
        let target = EndpointAddr::new(server.id()).with_ip_addr(([127, 0, 0, 1], addr.port()).into());
        let (mut host, conn) = tokio::join!(
            async { server.accept().await.unwrap().await.unwrap() }, mobile.connect(target, FILES_ALPN),
        );
        let mut state = PeerState::new();
        state.met_lan = true;
        state.lan = Some((([127, 0, 0, 1], addr.port()).into(), std::time::Instant::now()));
        inner.peers.lock().unwrap().insert(server.id(), state);
        *inner.endpoint.lock().unwrap() = Some(mobile.clone());
        let client = Arc::new(Client { inner, peer: server.id(), connection: Mutex::new(Some(conn?)) });
        let (progress_tx, _progress_rx) = mpsc::unbounded_channel();
        let work = || {
            let id = new_id();
            Work { id, client: client.clone(), active: None, progress: ProgressReporter::new(id, progress_tx.downgrade()) }
        };
        let file = dir.join("example.txt");
        fs::write(&file, b"abcde").await?;
        let large = dir.join("chunks.bin");
        let contents: Vec<u8> = (0..2 * MAX_CHUNK + 31).map(|i| (i % 251) as u8).collect();
        fs::write(&large, &contents).await?;
        let remote = FilePath { relative: "example.txt".into() };
        let offer = Offer { id: 44, kind: EntryKind::File, name: remote.relative.clone(), len: 5, modified_ms: 42 };
        let stale = dir.join(format!(".{:032x}.rcpart", offer.id));
        fs::write(&stale, b"stale").await?;
        let peer = async {
            for step in 0..8 {
                if step == 3 {
                    host = server.accept().await.unwrap().await?;
                    assert_eq!(net_util::read_file_identity(&host).await?, "pending:");
                }
                let (send, recv) = host.accept_bi().await?;
                let mut s = Stream { send, recv };
                match (step, Request::decode(s.read().await?)?) {
                    (0, Request::PutInit { file, len: 5, modified_ms, .. }) => {
                        assert_eq!(file, remote);
                        s.write(Reply::Ready { len: 5, modified_ms, resume_offset: 2 }.encode()?).await?;
                        assert_eq!(s.read().await?.payload, b"cde".as_slice());
                        assert_eq!(s.read().await?.kind, Kind::Finish);
                        s.write(Reply::Stored { file }.encode()?).await?;
                    }
                    (1, Request::Pending) => {
                        s.write(Reply::Pending(vec![offer.clone()]).encode()?).await?;
                    }
                    (2 | 3, Request::GetInit { id: 44, offset }) => {
                        assert_eq!(offset, if step == 2 { 0 } else { 2 });
                        s.write(Reply::Ready { len: 5, modified_ms: 42, resume_offset: offset }.encode()?).await?;
                        let data = if step == 2 { &b"12"[..] } else { &b"345"[..] };
                        s.write(Frame { kind: Kind::Data, payload: Bytes::copy_from_slice(data) }).await?;
                        if step == 3 {
                            s.write(Frame { kind: Kind::Finish, payload: Bytes::new() }).await?;
                        }
                    }
                    (4, Request::Ack { id: 44 }) => s.write(Reply::Done.encode()?).await?,
                    (5, Request::PutInit { .. }) =>
                        s.write(Reply::Error { code: 403, message: "destination denied".into() }.encode()?).await?,
                    (6, Request::PutInit { file, len, modified_ms, .. }) => {
                        assert_eq!(len, contents.len() as u64);
                        s.write(Reply::Ready { len, modified_ms, resume_offset: 7 }.encode()?).await?;
                        let mut offset = 7;
                        while offset < contents.len() {
                            let frame = s.read().await?;
                            assert_eq!(frame.kind, Kind::Data);
                            assert!(!frame.payload.is_empty() && frame.payload.len() <= MAX_CHUNK);
                            let end = offset + frame.payload.len();
                            assert_eq!(&frame.payload[..], &contents[offset..end]);
                            offset = end;
                        }
                        assert_eq!(s.read().await?.kind, Kind::Finish);
                        s.write(Reply::Stored { file }.encode()?).await?;
                    }
                    (7, Request::PutInit { len: 5, modified_ms, .. }) => {
                        s.write(Reply::Ready { len: 5, modified_ms, resume_offset: 0 }.encode()?).await?;
                        assert_eq!(s.read().await?.payload, b"abcde".as_slice());
                        assert_eq!(s.read().await?.kind, Kind::Finish);
                        s.write(Reply::Error { code: 500, message: "receipt not committed".into() }.encode()?).await?;
                    }
                    other => panic!("unexpected request {other:?}"),
                }
                s.send.finish()?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let run = async {
            let mut push = work();
            push.run(Transfer::Send(vec![file.clone()]), &mut Output::default()).await?;
            let transferred = push.progress.terminal().unwrap();
            assert_eq!((transferred.done, transferred.total), (5, 5));
            let mut inbox = Inbox::default();
            inbox.check(&client).await?;
            let mut output = Output::default();
            let mut pull = work();
            pull.run(Transfer::Pull(inbox.offers.clone(), Some(dir.clone())), &mut output).await?;
            let transferred = pull.progress.terminal().unwrap();
            assert_eq!((transferred.done, transferred.total), (5, 5));
            assert_eq!(fs::read(&file).await?, b"abcde");
            assert_eq!(fs::read(&output.files[0].0).await?, b"12345");
            assert!(inbox.published.is_empty());
            inbox.published.insert(output.files[0].1);
            inbox.ack(&client).await?;
            assert!(inbox.published.is_empty());
            assert_eq!(fs::read(&stale).await?, b"stale");
            fs::remove_file(&stale).await?;
            let mut refused = work();
            let err = refused.run(Transfer::Send(vec![file.clone()]), &mut Output::default()).await.unwrap_err();
            let measured = refused.progress.terminal().unwrap();
            assert_eq!((measured.done, measured.total, measured.rate), (0, 5, None));
            assert!(matches!(err.downcast_ref::<RemoteFailure>(), Some(RemoteFailure(403))));
            assert_eq!(err.root_cause().to_string(), "destination denied");
            work().run(Transfer::Send(vec![large]), &mut Output::default()).await?;
            let mut uncommitted = work();
            let err = uncommitted.run(Transfer::Send(vec![file]), &mut Output::default()).await.unwrap_err();
            assert!(matches!(err.downcast_ref::<RemoteFailure>(), Some(RemoteFailure(500))));
            let measured = uncommitted.progress.terminal().unwrap();
            assert_eq!((measured.done, measured.total, measured.rate), (5, 5, None));
            assert!(denied(&std::io::Error::from(ErrorKind::PermissionDenied).into()));
            assert!(!dir.read_dir()?.any(|e| e.unwrap().path().extension().is_some_and(|ext| ext == "rcpart")));
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(10), async { tokio::try_join!(peer, run) }).await??;
        server.close().await;
        mobile.close().await;
        fs::remove_dir_all(dir).await?;
        Ok(())
    }
}
