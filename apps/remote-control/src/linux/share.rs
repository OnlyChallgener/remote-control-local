//! Automatic bidirectional desktop clipboard and system audio sharing for an
//! approved desktop session.
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use iroh::endpoint::{Connection, RecvStream};
use rc_proto::clipboard::{ClipOrder, encode_stream_header};
use tokio::{
    sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore},
    time::timeout,
};

use super::{Channels, ClipboardWrite, CopyStamp, FileAccess, FilePermit, IncomingClip, LocalClip, RemoteFiles};
use crate::clipfiles::{self, LinuxSourceFile};
use rc_viewer::clipboard::{FORMAT_FILES, FORMAT_TEXT, MAX_TRANSFER};
use futures_util::future::BoxFuture;
use crate::proto::{AudioCfg, Msg, STREAM_CLIPBOARD};

pub(super) const CLIP_LIMIT: usize = 1024 * 1024;

#[cfg(test)]
async fn pause(input: &mpsc::Sender<super::Input>) -> Result<()> {
    let (reply, released) = tokio::sync::oneshot::channel();
    input.send(super::Input::Pause(reply)).await?;
    released.await?;
    Ok(())
}

pub(super) type Offer = (u32, u32, u8, usize);

pub(super) fn supported(offer: Offer, files_allowed: bool) -> bool {
    offer.0 != 0 && match offer.2 {
        FORMAT_TEXT => (1..=CLIP_LIMIT).contains(&offer.3),
        FORMAT_FILES => files_allowed && (26..=MAX_TRANSFER).contains(&offer.3),
        _ => false,
    }
}

pub(super) type Recent = std::collections::VecDeque<(u32, Vec<Option<LinuxSourceFile>>)>;

/// The desktop control bi was consumed during admission. Only this loop
/// accepts subsequent bis. Individual failures reset their streams, not video.
pub(super) async fn file_streams(conn: &Connection, files: Option<&FileAccess>) -> Result<()> {
    let slots = Arc::new(Semaphore::new(4));
    let mut workers = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            biased;
            Some(done) = workers.join_next() => { done?; }
            next = conn.accept_bi() => {
                let (mut send, mut recv) = next?;
                let grant = files.and_then(|f| Some((f.epoch.clone(), f.permit()?)));
                let (Some((epoch, permit)), Ok(slot)) = (grant, slots.clone().try_acquire_owned()) else {
                    let _ = recv.stop(0u32.into());
                    let _ = send.reset(0u32.into());
                    continue;
                };
                workers.spawn(async move {
                    let _slot = slot;
                    let mut revoked = permit.subscribe_revoked();
                    let mut kind = [0];
                    let started = tokio::time::Instant::now();
                    let valid = tokio::select! {
                        biased;
                        _ = revoked.changed() => false,
                        result = timeout(Duration::from_secs(5), recv.read_exact(&mut kind)) =>
                            matches!(result, Ok(Ok(_))) && kind[0] == crate::proto::STREAM_FILE,
                    };
                    if !valid || !permit.is_valid() {
                        let _ = recv.stop(0u32.into());
                        let _ = send.reset(0u32.into());
                        return;
                    }
                    let (parsed, header) = tokio::sync::oneshot::channel();
                    let (abort, aborted) = watch::channel(false);
                    let serve = clipfiles::serve_linux(send, recv, |seq, index| {
                        let _ = parsed.send(());
                        let epoch = epoch.lock().unwrap();
                        if epoch.generation != permit.file_gen || !permit.is_valid() { return None; }
                        epoch.recent.iter().find(|(id, _)| *id == seq)?.1.get(index as usize)?.clone()
                    }, || permit.is_valid(), aborted);
                    tokio::pin!(serve);
                    // Cover the kind and header with one deadline, then keep
                    // watching the lease. Let the transport reset on abort.
                    let cancel = async {
                        tokio::select! {
                            _ = revoked.changed() => return,
                            result = tokio::time::timeout_at(started + Duration::from_secs(5), header) =>
                                if result.is_err() { return; },
                        }
                        let _ = revoked.changed().await;
                    };
                    let result = tokio::select! {
                        biased;
                        _ = cancel => { abort.send_replace(true); serve.await }
                        result = &mut serve => result,
                    };
                    if let Err(e) = result { crate::log!("clipboard file stream ended: {e:#}"); }
                });
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Decision {
    pub offer: Offer,
    pub allowed: bool,
    pub generation: u64,
    pub file_gen: u64,
}

impl Decision {
    fn current(self, ch: &Channels) -> bool {
        self.allowed && !ch.away.load(Ordering::Acquire)
            && ch.permitted(self.generation) && ch.gate.files.lock().unwrap().generation == self.file_gen
            && *ch.clips.borrow() == Some(self)
    }
}

pub(super) struct Transfer {
    decision: Decision,
    content: IncomingClip,
    // Keep the single large-body slot through queueing and platform delivery.
    _heavy: Option<OwnedSemaphorePermit>,
}

/// QUIC delivers the offer and the uni stream independently. Never pair them
/// by arrival order. A rejected or superseded copy cannot authorize a body.
async fn permission(
    mut decisions: watch::Receiver<Option<Decision>>,
    offer: Offer,
) -> Option<Decision> {
    if !supported(offer, true) {
        return None;
    }
    loop {
        let current = *decisions.borrow_and_update();
        if let Some(d) = current
            && d.offer.0 >= offer.0
        {
            return (d.allowed && d.offer == offer).then_some(d);
        }
        decisions.changed().await.ok()?;
    }
}

async fn read_clip(
    stream: &mut RecvStream,
    mut decisions: watch::Receiver<Option<Decision>>,
    files: Option<&FileAccess>,
    heavy: Arc<Semaphore>,
    conn: &Connection,
    gate: &super::InputGate,
) -> Option<Transfer> {
    let mut kind = [0];
    stream.read_exact(&mut kind).await.ok()?;
    // Audio/video are outbound at this endpoint. Reject an unsupported kind
    // without reading it as either a clipboard header or a clipboard payload.
    if kind[0] != STREAM_CLIPBOARD {
        return None;
    }
    let mut header = [0; 13];
    stream.read_exact(&mut header).await.ok()?;
    let offer = rc_proto::clipboard::decode_stream_header(&header);
    let decision = permission(decisions.clone(), offer).await?;
    if *decisions.borrow_and_update() != Some(decision) {
        return None;
    }
    if offer.2 == FORMAT_TEXT {
        let bytes = tokio::select! {
            biased;
            _ = decisions.changed() => return None,
            result = stream.read_to_end(offer.3) => result.ok()?,
        };
        if bytes.len() != offer.3 || bytes.contains(&0) || *decisions.borrow() != Some(decision) {
            return None;
        }
        return Some(Transfer { decision, content: IncomingClip::Text(String::from_utf8(bytes).ok()?), _heavy: None });
    }

    let permit = files?.permit()?;
    if decision.generation != permit.generation || decision.file_gen != permit.file_gen { return None; }
    let mut revoked = permit.subscribe_revoked();
    // Do not cancel just the JoinHandle and release its permit: the blocking
    // decoder itself owns the slot until it actually exits.
    let decode = async {
        let slot = heavy.acquire_owned().await.ok()?;
        if !permit.is_valid() { return None; }
        let bytes = stream.read_to_end(offer.3).await.ok()?;
        if bytes.len() != offer.3 { return None; }
        tokio::task::spawn_blocking(move || (clipfiles::decode_list_strict(&bytes), slot)).await.ok()
    };
    let (decoded, slot) = tokio::select! {
        biased;
        _ = decisions.changed() => return None,
        _ = revoked.changed() => return None,
        result = decode => result?,
    };
    if !permit.is_valid() || *decisions.borrow() != Some(decision) { return None; }
    let Ok((entries, total_bytes)) = decoded else {
        gate.reject("Invalid clipboard file list.".into());
        return None;
    };
    if total_bytes > clipfiles::LINUX_MAX_STAGING_BYTES {
        gate.reject("Copied files exceed the 1 GiB staging limit; use file transfer instead.".into());
        return None;
    }
    let source = Arc::new(clipfiles::Source { conn: conn.clone(), rt: tokio::runtime::Handle::current(), seq: offer.0 });
    Some(Transfer {
        decision, _heavy: Some(slot),
        content: IncomingClip::Files(RemoteFiles { source, entries: entries.into(), total_bytes, permit }),
    })
}

/// The accept loop remains live during the session, even with clipboard
/// disabled. Bounded readers, per-stream deadlines and a single completed
/// transfer keep the memory budget independent of the number of offers.
pub(super) async fn incoming(
    conn: &Connection,
    decisions: watch::Receiver<Option<Decision>>,
    sink: mpsc::Sender<Transfer>,
    enabled: bool,
    gate: &super::InputGate,
    files: Option<&FileAccess>,
) -> Result<()> {
    let heavy = Arc::new(Semaphore::new(1));
    let mut readers = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            biased;
            Some(done) = readers.join_next(), if !readers.is_empty() => { done?; }
            next = conn.accept_uni(), if readers.len() < 4 => {
                let mut stream = next?;
                if !enabled || !gate.enabled() {
                    let _ = stream.stop(0u32.into());
                    continue;
                }
                let decisions = decisions.clone();
                let tx = sink.clone();
                let (files, heavy, conn, gate) = (files.cloned(), heavy.clone(), conn.clone(), gate.clone());
                readers.spawn(async move {
                    match timeout(Duration::from_secs(5), read_clip(&mut stream, decisions, files.as_ref(), heavy, &conn, &gate)).await {
                        Ok(Some(copy)) => {
                            // A newer decision already invalidated older queued transfers.
                            // Wait for a slot rather than dropping the only current one.
                            let _ = tx.send(copy).await;
                        }
                        _ => { let _ = stream.stop(0u32.into()); }
                    }
                });
            }
        }
    }
}

async fn send_text(
    conn: &Connection,
    ch: &Channels,
    text: &str,
    order: &mut ClipOrder,
) -> Result<()> {
    ensure!(
        (1..=CLIP_LIMIT).contains(&text.len()) && !text.contains('\0'),
        "expected 1-{CLIP_LIMIT} bytes of UTF-8 text"
    );
    let (seq, seen) = order.local_copy();
    let bytes = text.len() as u32;
    let format = rc_viewer::clipboard::FORMAT_TEXT;
    let mut offer_sent = false;
    let result = timeout(Duration::from_secs(6), async {
        let mut stream = conn.open_uni().await?;
        ch.response.send(Msg::ClipOffer { seq, seen, format, bytes }).await?;
        offer_sent = true;
        stream.write_all(&encode_stream_header(seq, seen, format, bytes)).await?;
        stream.write_all(text.as_bytes()).await?;
        stream.finish()?;
        Ok::<(), anyhow::Error>(())
    }).await.context("clipboard send timed out").and_then(|sent| sent);
    if result.is_err() && !offer_sent {
        order.unsent();
    }
    result
}

async fn write_clip(
    ch: &Channels,
    output: &mpsc::Sender<ClipboardWrite>,
    copy: Transfer,
    local_clips: &mut mpsc::Receiver<LocalClip>,
) -> Result<()> {
    // Bound queue backpressure and the platform write by one deadline.
    timeout(Duration::from_secs(5), async {
        let slot = output.reserve().await?;
        ensure!(copy.decision.current(ch), "clipboard offer expired before write");
        let (applied, ack) = tokio::sync::oneshot::channel();
        if let IncomingClip::Files(f) = &copy.content { ensure!(f.permit.is_valid(), "file permission expired"); }
        slot.send(ClipboardWrite { content: copy.content, applied });
        // The backend has rotated its queue even if a newer offer arrived.
        // Follow that queue, but never commit the stale ordering decision.
        *local_clips = ack.await?;
        ensure!(copy.decision.current(ch), "clipboard offer expired before confirmation");
        Ok(())
    }).await.context("clipboard write timed out")?
}

// Cancellation of spawn_blocking is cooperative; the semaphore travels with
// the actual worker, not with the async future waiting for its result.
struct CancelScan(Arc<AtomicBool>);
impl Drop for CancelScan {
    fn drop(&mut self) { self.0.store(true, Ordering::Release); }
}

struct Prepared {
    permit: FilePermit,
    observed: CopyStamp,
    body: Vec<u8>,
    files: Vec<Option<LinuxSourceFile>>,
    stream: iroh::endpoint::SendStream,
    offer: mpsc::OwnedPermit<Msg>,
    worker: OwnedSemaphorePermit,
}

async fn prepare_files(
    conn: &Connection, ch: &Channels, permit: FilePermit, observed: CopyStamp,
    local_gen: &AtomicU64, roots: Vec<std::path::PathBuf>, worker: Arc<Semaphore>,
) -> Result<Prepared> {
    let current = || permit.is_valid() && observed.local_gen == local_gen.load(Ordering::Acquire);
    ensure!(current(), "file selection expired");
    let cancel = CancelScan(Arc::default());
    let signal = cancel.0.clone();
    let mut revoked = permit.subscribe_revoked();
    let prepare = async {
        let worker = worker.acquire_owned().await?;
        ensure!(current(), "file selection expired");
        let (body, files, worker) = tokio::task::spawn_blocking(move || {
            let scan = clipfiles::scan_linux(&roots, &signal)?;
            let body = clipfiles::encode_list(&scan.entries);
            ensure!((26..=MAX_TRANSFER).contains(&body.len()), "invalid clipboard file list size");
            Ok::<_, anyhow::Error>((body, scan.files, worker))
        }).await??;
        let (stream, offer) = timeout(Duration::from_secs(6), async {
            Ok::<_, anyhow::Error>((conn.open_uni().await?, ch.response.clone().reserve_owned().await?))
        }).await??;
        Ok::<_, anyhow::Error>((body, files, worker, stream, offer))
    };
    let (body, files, worker, stream, offer) = tokio::select! {
        result = prepare => result?,
        _ = revoked.changed() => anyhow::bail!("file permission expired"),
        _ = async {
            while current() { tokio::time::sleep(Duration::from_millis(50)).await; }
        } => anyhow::bail!("file selection expired"),
    };
    Ok(Prepared { body, files, worker, stream, offer, observed, permit })
}

fn publish_files(
    copy: Prepared, order: &mut ClipOrder, access: &FileAccess, local_gen: &AtomicU64,
    sends: &mut tokio::task::JoinSet<()>,
) {
    let Prepared { permit, observed, body, files, mut stream, offer, worker } = copy;
    let bytes = body.len() as u32;
    let (seq, seen) = {
        let mut state = access.epoch.lock().unwrap();
        if state.generation != permit.file_gen || !permit.is_valid()
            || observed.local_gen != local_gen.load(Ordering::Acquire) { return; }
        // No await between numbering, publishing the lookup table and the
        // reserved offer. Only announced sequences can subsequently be served.
        let (seq, seen) = order.local_copy();
        let recent = &mut state.recent;
        while recent.len() >= 8 || recent.iter().map(|(_, f)| f.len()).sum::<usize>() + files.len() > clipfiles::MAX_ENTRIES {
            recent.pop_front().expect("scan exceeds entry limit");
        }
        recent.push_back((seq, files));
        offer.send(Msg::ClipOffer { seq, seen, format: FORMAT_FILES, bytes });
        (seq, seen)
    };
    let epoch = access.epoch.clone();
    sends.spawn(async move {
        let _worker = worker;
        let mut revoked = permit.subscribe_revoked();
        let send = async {
            ensure!(permit.is_valid(), "file permission expired");
            stream.write_all(&encode_stream_header(seq, seen, FORMAT_FILES, bytes)).await?;
            for chunk in body.chunks(256 * 1024) {
                ensure!(permit.is_valid(), "file permission expired");
                stream.write_all(chunk).await?;
            }
            ensure!(permit.is_valid(), "file permission expired");
            stream.finish()?;
            Ok::<(), anyhow::Error>(())
        };
        let sent = tokio::select! {
            biased;
            _ = revoked.changed() => false,
            result = timeout(Duration::from_secs(6), send) => matches!(result, Ok(Ok(()))),
        };
        if !sent {
            let _ = stream.reset(0u32.into());
            epoch.lock().unwrap().recent.retain(|(id, _)| *id != seq);
            crate::log!("clipboard file manifest send failed");
        }
    });
}

pub(super) async fn clipboard(
    conn: &Connection,
    ch: &Channels,
    mut transfers: mpsc::Receiver<Transfer>,
    output: mpsc::Sender<ClipboardWrite>,
    mut local_clips: mpsc::Receiver<LocalClip>,
    local_gen: Arc<AtomicU64>,
    files: Option<&FileAccess>,
) -> Result<()> {
    let mut order = ClipOrder::new(true);
    let worker = Arc::new(Semaphore::new(1));
    let mut scan: Option<BoxFuture<'_, Result<Prepared>>> = None;
    let mut sends = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            Some(done) = sends.join_next() => { done?; }
            result = async { scan.as_mut().unwrap().await }, if scan.is_some() => {
                scan = None;
                match result {
                    Ok(copy) => publish_files(copy, &mut order, files.unwrap(), &local_gen, &mut sends),
                    Err(e) => crate::log!("outbound clipboard file scan ended: {e:#}"),
                }
            }
            Some(clip) = local_clips.recv() => {
                scan = None;
                match clip {
                    LocalClip::Files { roots, observed } => {
                        if let Some(permit) = files.and_then(FileAccess::permit) {
                            scan = Some(Box::pin(prepare_files(conn, ch, permit, observed, &local_gen, roots, worker.clone())));
                        }
                    }
                    LocalClip::Text(text) => {
                        // Retain the established text behavior before frame zero.
                        while ch.gate.enabled() && !local_clips.is_closed()
                            && (!ch.ready.load(Ordering::Acquire) || !ch.output.permits(ch.output.generation()))
                        {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        if ch.gate.enabled() && !ch.away.load(Ordering::Acquire) && !local_clips.is_closed()
                            && let Err(e) = send_text(conn, ch, &text, &mut order).await
                        {
                            crate::log!("outbound clipboard sync failed: {e:#}");
                        }
                    }
                }
            }
            Some(copy) = transfers.recv() => {
                let offer = copy.decision.offer;
                if !copy.decision.current(ch) || output.is_closed() { continue; }
                order.heard(offer.0);
                let mut next = order.clone();
                if next.apply(offer.0, offer.1) {
                    scan = None;
                    match write_clip(ch, &output, copy, &mut local_clips).await {
                        Ok(()) => order = next,
                        Err(e) => crate::log!("clipboard write was not confirmed: {e:#}"),
                    }
                }
            }
        }
    }
}

/// Signal shutdown on every path, including cancellation of the surrounding
/// select. The playback/capture worker never blocks the async session thread.
struct AudioStop {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for AudioStop {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            tokio::task::spawn_blocking(move || {
                let _ = worker.join();
            });
        }
    }
}

pub(super) async fn audio(
    conn: &Connection,
    ch: &Channels,
    mut enabled: watch::Receiver<bool>,
    red: Arc<AtomicU8>,
) -> Result<()> {
    'listen: loop {
        enabled.wait_for(|on| *on).await?;
        while (!ch.ready.load(Ordering::Acquire) || !ch.output.permits(ch.output.generation()))
            && *enabled.borrow()
        {
            if !ch.gate.enabled() {
                ch.audio.send_replace(false);
                continue 'listen;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if *enabled.borrow_and_update() && ch.gate.enabled() {
            let mut audio = AudioStop {
                stop: Arc::default(),
                worker: None,
            };
            match crate::sound::capture(conn.clone(), audio.stop.clone(), red.clone()) {
                Ok(worker) => {
                    audio.worker = Some(worker);
                    loop {
                        tokio::select! {
                            result = enabled.wait_for(|on| !*on) => { result?; break; }
                            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                                if !ch.gate.enabled() {
                                    ch.audio.send_replace(false);
                                    continue 'listen;
                                }
                                if !ch.output.permits(ch.output.generation()) { continue 'listen; }
                                if audio.worker.as_ref().is_none_or(|w| w.is_finished()) { break; }
                            }
                        }
                    }
                }
                Err(e) => crate::log!("system audio unavailable: {e:#}"),
            }
        }
        if *enabled.borrow_and_update() {
            ch.audio_wanted.store(false, Ordering::Release);
            ch.audio.send_replace(false);
            ch.response
                .send(Msg::Audio(AudioCfg {
                    enabled: false,
                    ..Default::default()
                }))
                .await?;
            ch.gate
                .reject("Audio sharing is unavailable on this computer.".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::{test_channels, test_pair};

    #[test]
    fn file_and_text_budgets_are_independent() {
        for (size, expected) in [(25, false), (26, true), (CLIP_LIMIT + 1, true), (MAX_TRANSFER, true), (MAX_TRANSFER + 1, false)] {
            assert_eq!(supported((1, 0, FORMAT_FILES, size), true), expected);
            assert!(!supported((1, 0, FORMAT_FILES, size), false));
        }
        assert!(supported((1, 0, FORMAT_TEXT, CLIP_LIMIT), false));
        assert!(!supported((1, 0, FORMAT_TEXT, CLIP_LIMIT + 1), true));
        assert!(!supported((0, 0, FORMAT_FILES, 26), true));
    }

    #[tokio::test]
    async fn binary_manifest_is_decoded_only_with_a_live_file_grant() -> Result<()> {
        let (_host, _peer, local, remote) = test_pair(Default::default(), Default::default()).await?;
        let (ch, _) = test_channels();
        let files = FileAccess {
            active: Arc::new(|| true), output: ch.output.clone(), epoch: ch.gate.files.clone(),
        };
        let entries = vec![clipfiles::Entry { rel: "中".into(), dir: false, size: 7, mtime: 0 }];
        let body = clipfiles::encode_list(&entries);
        let offer = (1, 0, FORMAT_FILES, body.len());
        let d = Decision { offer, allowed: true, generation: 0, file_gen: 0 };
        ch.clips.send_replace(Some(d));
        let mut wire = remote.open_uni().await?;
        wire.write_all(&encode_stream_header(1, 0, FORMAT_FILES, body.len() as u32)).await?;
        wire.write_all(&body).await?;
        wire.finish()?;
        let mut stream = timeout(Duration::from_secs(3), local.accept_uni()).await??;
        let slots = Arc::new(Semaphore::new(1));
        let transfer = timeout(Duration::from_secs(3), read_clip(&mut stream, ch.clips.subscribe(), Some(&files),
            slots.clone(), &local, &ch.gate)).await?.expect("file manifest");
        assert_eq!(slots.available_permits(), 0);
        let IncomingClip::Files(f) = &transfer.content else { panic!("not files") };
        assert_eq!(&*f.entries, entries.as_slice());
        assert_eq!((f.total_bytes, f.source.seq), (7, 1));
        let mut revoked = f.permit.subscribe_revoked();
        ch.gate.files.lock().unwrap().revoke();
        assert!(*revoked.borrow_and_update());
        assert!(!f.permit.is_valid() && !transfer.decision.current(&ch));
        assert!(files.permit().unwrap().is_valid());
        drop(transfer);
        assert_eq!(slots.available_permits(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn announced_local_file_is_served_only_until_revocation() -> Result<()> {
        use std::{fs, io::Write};
        let (_host, _peer, local, remote) = test_pair(Default::default(), Default::default()).await?;
        // Never touch an existing file, including on a name collision.
        let path = std::env::temp_dir().join(format!("rc-clip-{}-{}", std::process::id(), local.stable_id()));
        let mut fixture = fs::File::create_new(&path)?;
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
        }
        let _cleanup = Cleanup(path.clone());
        fixture.write_all(b"file body")?;
        drop(fixture);
        let (mut ch, _) = test_channels();
        let (tx, mut offers) = mpsc::channel(1);
        ch.response = tx;
        let files = FileAccess { active: Arc::new(|| true), output: ch.output.clone(), epoch: ch.gate.files.clone() };
        let local_gen = files.epoch.lock().unwrap().local_gen.clone();
        let copy = prepare_files(&local, &ch, files.permit().unwrap(), CopyStamp { local_gen: 0 },
            &local_gen, vec![path], Arc::new(Semaphore::new(1))).await?;
        let mut sends = tokio::task::JoinSet::new();
        publish_files(copy, &mut ClipOrder::new(true), &files, &local_gen, &mut sends);
        let Msg::ClipOffer { seq, seen: 0, format: FORMAT_FILES, bytes } = offers.try_recv()? else { panic!("file offer") };
        assert_eq!(seq, 1);
        let mut uni = timeout(Duration::from_secs(3), remote.accept_uni()).await??;
        let body = uni.read_to_end(14 + bytes as usize).await?;
        assert_eq!(&body[..14], &encode_stream_header(1, 0, FORMAT_FILES, bytes));
        assert_eq!(clipfiles::decode_list_strict(&body[14..])?.1, 9);
        sends.join_next().await.unwrap()?;
        let remote = &remote;
        let request = |seq: u32| async move {
            let (mut req, mut res) = remote.open_bi().await?;
            req.write_all(&[crate::proto::STREAM_FILE]).await?;
            req.write_all(&seq.to_be_bytes()).await?;
            req.write_all(&[0; 12]).await?;
            req.finish()?;
            Ok::<_, anyhow::Error>(res.read_to_end(128).await?)
        };
        let scenario = async {
            assert_ne!(request(2).await?[0], 0, "unknown copy");
            let data = request(1).await?;
            assert_eq!(&data[..9], &[0, 0, 0, 0, 0, 0, 0, 0, 9]);
            assert_eq!(&data[9..], b"file body");
            files.epoch.lock().unwrap().revoke();
            assert_ne!(request(1).await?[0], 0, "retired copy");
            Ok::<_, anyhow::Error>(())
        };
        tokio::select! {
            result = file_streams(&local, Some(&files)) => { result?; panic!("accept loop exited") }
            result = timeout(Duration::from_secs(5), scenario) => result?,
        }
    }

    #[test]
    fn confirmed_write_discards_only_pre_write_observations() {
        let (mut tx, mut stale) = mpsc::channel(2);
        tx.try_send(LocalClip::Text("old".into())).unwrap();
        let (applied, mut ack) = tokio::sync::oneshot::channel();
        let copy = ClipboardWrite { content: IncomingClip::Text("remote".into()), applied };
        assert!(matches!(copy.confirm(&mut tx), IncomingClip::Text(s) if s == "remote"));
        tx.try_send(LocalClip::Text("new".into())).unwrap();
        let mut local = ack.try_recv().unwrap();
        assert!(matches!(local.try_recv().unwrap(), LocalClip::Text(s) if s == "new"));
        assert!(local.is_empty());
        assert!(matches!(stale.try_recv().unwrap(), LocalClip::Text(s) if s == "old"));
        assert!(stale.is_closed());
    }

    #[tokio::test]
    async fn outbound_failure_rolls_back_before_the_next_inbound_copy() -> Result<()> {
        let (_host, _peer, local, _remote) = test_pair(Default::default(), Default::default()).await?;
        let (mut ch, _input) = test_channels();
        // The control receiver was dropped: open_uni succeeds but no offer can be sent.
        let mut order = ClipOrder::new(true);
        assert!(send_text(&local, &ch, "fixture", &mut order).await.is_err());
        assert!(order.apply(1, 0));
        let (full, _rx) = mpsc::channel(1);
        full.try_send(Msg::Waiting)?;
        ch.response = full;
        let err = send_text(&local, &ch, "fixture", &mut order).await.unwrap_err();
        assert_eq!(err.to_string(), "clipboard send timed out");
        assert!(order.apply(2, 0));
        local.close(0u32.into(), b"test");
        assert!(send_text(&local, &ch, "fixture", &mut order).await.is_err());
        assert!(order.apply(3, 0));
        Ok(())
    }

    #[tokio::test]
    async fn failed_body_does_not_reuse_an_announced_sequence() -> Result<()> {
        // The first body cannot finish before the peer stops its stream.
        let config = iroh::endpoint::QuicTransportConfig::builder().stream_receive_window(64u32.into()).build();
        let (_host, _peer, local, remote) = test_pair(Default::default(), config).await?;
        let (mut ch, _input) = test_channels();
        let (tx, mut offers) = mpsc::channel(2);
        ch.response = tx;
        let mut order = ClipOrder::new(true);
        let body = "a".repeat(1024);
        let (sent, stopped) = tokio::join!(send_text(&local, &ch, &body, &mut order), async {
            timeout(Duration::from_secs(5), remote.accept_uni()).await??.stop(0u32.into())?;
            Ok::<(), anyhow::Error>(())
        });
        stopped?;
        assert!(sent.is_err());
        assert!(matches!(offers.try_recv()?, Msg::ClipOffer { seq: 1, .. }));
        send_text(&local, &ch, "next", &mut order).await?;
        assert!(matches!(offers.try_recv()?, Msg::ClipOffer { seq: 2, .. }));
        Ok(())
    }

    #[tokio::test]
    async fn clipboard_rechecks_the_offer_after_waiting_for_space_and_ack() -> Result<()> {
        let (ch, _input) = test_channels();
        let decision = Decision { offer: (1, 0, 1, 4), allowed: true, generation: 0, file_gen: 0 };
        let copy = || Transfer { decision, content: IncomingClip::Text("text".into()), _heavy: None };
        let (output, mut writes) = mpsc::channel(1);
        let (mut tx, mut local) = mpsc::channel(1);
        ch.clips.send_replace(Some(decision));
        let slot = output.reserve().await?;
        let (written, ()) = tokio::join!(write_clip(&ch, &output, copy(), &mut local), async {
            tokio::task::yield_now().await;
            ch.clips.send_replace(None);
            drop(slot);
        });
        assert!(written.is_err());
        assert!(writes.is_empty());

        ch.clips.send_replace(Some(decision));
        let (written, ()) = tokio::join!(write_clip(&ch, &output, copy(), &mut local), async {
            let write = writes.recv().await.unwrap();
            ch.output.block();
            write.confirm(&mut tx);
        });
        assert!(written.is_err());
        tx.try_send(LocalClip::Text("new".into()))?;
        assert!(matches!(local.try_recv()?, LocalClip::Text(s) if s == "new"));
        Ok(())
    }

    #[tokio::test]
    async fn late_confirmation_keeps_the_live_queue() -> Result<()> {
        let (ch, _input) = test_channels();
        let decision = Decision { offer: (1, 0, 1, 4), allowed: true, generation: 0, file_gen: 0 };
        ch.clips.send_replace(Some(decision));
        let copy = Transfer { decision, content: IncomingClip::Text("late".into()), _heavy: None };
        let (output, mut writes) = mpsc::channel(1);
        let (mut tx, mut rx) = mpsc::channel(1);
        let err = timeout(Duration::from_secs(7), write_clip(&ch, &output, copy, &mut rx)).await?.unwrap_err();
        assert_eq!(err.to_string(), "clipboard write timed out");
        let pending = writes.try_recv()?;
        assert!(pending.applied.is_closed());
        pending.confirm(&mut tx);
        tx.try_send(LocalClip::Text("local".into()))?;
        assert!(matches!(rx.try_recv()?, LocalClip::Text(s) if s == "local"));
        Ok(())
    }

    #[tokio::test]
    async fn rejection_does_not_shift_the_next_transfer() {
        let (tx, rx) = watch::channel(None);
        let rejected = Decision {
            offer: (1, 0, 1, 64),
            allowed: false,
            generation: 0, file_gen: 0,
        };
        let accepted = Decision {
            offer: (2, 0, 1, 32),
            allowed: true,
            generation: 2, file_gen: 0,
        };
        tx.send_replace(Some(rejected));
        assert_eq!(permission(rx.clone(), rejected.offer).await, None);
        // The next data stream can arrive before its own control stream.
        let waiting = permission(rx.clone(), accepted.offer);
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("authorized too early"),
            _ = tokio::task::yield_now() => {}
        }
        tx.send_replace(Some(accepted));
        assert_eq!(waiting.await, Some(accepted));
        for other in [
            rejected.offer,
            (2, 1, 1, 32),
            (2, 0, 1, 33),
            (2, 0, 2, 32),
            (2, 0, 1, 0),
            (2, 0, 1, CLIP_LIMIT + 1),
        ] {
            assert_eq!(permission(rx.clone(), other).await, None);
        }
        assert_eq!(permission(rx, accepted.offer).await, Some(accepted));
    }

    #[tokio::test]
    async fn pause_waits_for_both_queue_space_and_backend_release() {
        let (tx, mut rx) = mpsc::channel(1);
        assert!(tx.try_send(super::super::Input::Event(Msg::ReleaseAll)).is_ok());
        let barrier = pause(&tx);
        tokio::pin!(barrier);
        tokio::select! {
            biased;
            _ = &mut barrier => panic!("a full queue must not cancel a grant"),
            _ = tokio::task::yield_now() => {}
        }
        let _ = rx.recv().await;
        let ack = tokio::select! {
            _ = &mut barrier => panic!("must wait for release"),
            event = rx.recv() => match event {
                Some(super::super::Input::Pause(ack)) => ack,
                _ => panic!("missing barrier"),
            }
        };
        ack.send(()).unwrap();
        barrier.await.unwrap();
        drop(rx);
        assert!(pause(&tx).await.is_err());
    }
}
