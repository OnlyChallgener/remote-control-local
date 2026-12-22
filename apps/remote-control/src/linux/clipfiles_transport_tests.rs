//! Authenticated loopback transport, from the capture queue to the peer and back.
//! The only stand-in for a desktop is the local copy/write channel boundary.
use super::*;
use super::tests::{test_channels, test_pair};
use crate::clipfiles::{self, Entry};
use rc_proto::clipboard::encode_stream_header;
use rc_viewer::clipboard::{FORMAT_FILES, FORMAT_TEXT, MAX_TRANSFER};
use std::{fs, path::PathBuf};

struct Peer {
    conn: Connection,
    send: SendStream,
    recv: RecvStream,
    local: mpsc::Sender<LocalClip>,
    writes: mpsc::Receiver<ClipboardWrite>,
    gate: InputGate,
    fence: Arc<OutputFence>,
}

impl Peer {
    async fn next(&mut self) -> Result<Msg> {
        loop {
            let msg = read_msg(&mut self.recv).await?;
            if !matches!(msg, Msg::Stats(_)) { return Ok(msg); }
        }
    }

    async fn ping(&mut self) -> Result<()> {
        self.send.write_all(&Msg::Ping { t_us: 61 }.encode()).await?;
        assert!(matches!(self.next().await?, Msg::Pong { t_us: 61 }));
        Ok(())
    }

    async fn offer(&mut self, seq: u32, format: u8, bytes: usize) -> Result<()> {
        self.send.write_all(&Msg::ClipOffer { seq, seen: 0, format, bytes: bytes.try_into()? }.encode()).await?;
        Ok(())
    }

    async fn copy(&mut self, seq: u32, format: u8, body: &[u8]) -> Result<()> {
        self.offer(seq, format, body.len()).await?;
        let mut stream = self.conn.open_uni().await?;
        stream.write_all(&encode_stream_header(seq, 0, format, body.len().try_into()?)).await?;
        stream.write_all(body).await?;
        stream.finish()?;
        Ok(())
    }

    async fn applied(&mut self) -> IncomingClip {
        self.writes.recv().await.expect("platform write").confirm(&mut self.local)
    }

    async fn rejection(&mut self, expected: &str) -> Result<()> {
        let Msg::VirtualDisplayError { message } = self.next().await? else { panic!("missing rejection") };
        assert_eq!(message, expected);
        assert!(self.writes.is_empty(), "rejected copy reached the clipboard");
        Ok(())
    }

    async fn file(&self, seq: u32, index: u32, offset: u64) -> Result<Vec<u8>> {
        let (mut send, mut recv) = self.conn.open_bi().await?;
        let mut request = vec![proto::STREAM_FILE];
        request.extend_from_slice(&seq.to_be_bytes());
        request.extend_from_slice(&index.to_be_bytes());
        request.extend_from_slice(&offset.to_be_bytes());
        send.write_all(&request).await?;
        send.finish()?;
        Ok(recv.read_to_end(1024).await?)
    }
}

async fn session_test(display: Display, scenario: impl AsyncFnOnce(&mut Peer) -> Result<()>) -> Result<()> {
    let (_host, _peer, local, remote) = test_pair(Default::default(), Default::default()).await?;
    tokio::time::timeout(Duration::from_secs(20), async {
        let (mut send, recv) = remote.open_bi().await?;
        // QUIC makes a stream visible to its receiver only after the first write.
        send.write_all(&Msg::Ping { t_us: 0 }.encode()).await?;
        let (host_send, host_recv) = local.accept_bi().await?;
        let (mut ch, _input) = test_channels();
        let (response, messages) = mpsc::channel(8);
        ch.response = response.clone();
        ch.gate = InputGate::new(true, response);
        let tx = VideoTx::start(local.clone(), 60, 20e6, ch.key.clone(), ch.output.clone());
        let access = Access { display, control: true, clipboard: true };
        let files = matches!(display, Display::X11).then(|| {
            let (conn, away, ready, gate) = (local.clone(), ch.away.clone(), ch.ready.clone(), ch.gate.clone());
            FileAccess {
                active: Arc::new(move || conn.close_reason().is_none() && !away.load(Ordering::Acquire)
                    && ready.load(Ordering::Acquire) && gate.enabled()),
                output: ch.output.clone(), epoch: ch.gate.files.clone(),
            }
        });
        let (sink, transfers) = mpsc::channel(4);
        let (output, writes) = mpsc::channel(4);
        let (copies, observations) = mpsc::channel(4);
        let local_gen = ch.gate.files.lock().unwrap().local_gen.clone();
        let mut peer = Peer { conn: remote, send, recv, local: copies, writes, gate: ch.gate.clone(), fence: ch.output.clone() };
        tokio::select! {
            r = receive(host_recv, &access, &ch, &tx) => { r?; bail!("control receiver exited") }
            r = transmit(host_send, messages, &tx) => { r?; bail!("control sender exited") }
            r = share::file_streams(&local, files.as_ref()) => { r?; bail!("file service exited") }
            r = share::incoming(&local, ch.clips.subscribe(), sink, true, &ch.gate, files.as_ref()) => { r?; bail!("manifest receiver exited") }
            r = share::clipboard(&local, &ch, transfers, output, observations, local_gen, files.as_ref()) => {
                r?; bail!("clipboard worker exited")
            }
            r = async {
                assert!(matches!(peer.next().await?, Msg::Pong { t_us: 0 }));
                scenario(&mut peer).await
            } => r,
        }
    }).await?
}

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[tokio::test]
async fn copied_files_keep_their_offsets_identity_and_stream_isolation() -> Result<()> {
    session_test(Display::X11, async |peer| {
        let path = std::env::temp_dir().join(format!("rc-clip-loop-{}-{}", std::process::id(), peer.conn.stable_id()));
        fs::create_dir(&path)?; // Do not adopt or remove someone else's pre-existing directory.
        let tmp = Fixture(path);
        let root = tmp.0.join("copy");
        fs::create_dir(&root)?;
        let content = b"\0fixture\xffbytes";
        fs::write(root.join("stable"), content)?;
        let changing = root.join("changing");
        let resized = root.join("resized");
        let retimed = root.join("retimed");
        let stamp = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for path in [&changing, &resized, &retimed] {
            fs::write(path, b"old")?;
            fs::File::open(path)?.set_modified(stamp)?;
        }
        peer.local.send(LocalClip::Files { roots: vec![root], observed: CopyStamp { local_gen: 0 } }).await?;
        let Msg::ClipOffer { seq, seen: 0, format: FORMAT_FILES, bytes } = peer.next().await? else { panic!("missing file offer") };
        assert_eq!(seq, 1);
        let body = peer.conn.accept_uni().await?.read_to_end(4096).await?;
        assert_eq!(&body[..14], &encode_stream_header(seq, 0, FORMAT_FILES, bytes));
        assert_eq!(body.len(), bytes as usize + 14);
        let (list, total) = clipfiles::decode_list_strict(&body[14..])?;
        assert_eq!((list.len(), total), (5, content.len() as u64 + 9));
        let idx = |name: &str| list.iter().position(|e| e.rel == name).unwrap() as u32;
        assert!(list[idx("copy") as usize].dir);
        let stable = idx("copy/stable");
        assert_eq!(list[stable as usize].size, content.len() as u64);
        let check = |wire: &[u8], expected: &[u8]| {
            assert_eq!(wire[0], 0);
            assert_eq!(&wire[1..9], &(expected.len() as u64).to_be_bytes());
            assert_eq!(&wire[9..], expected);
        };
        for offset in [0, 3, content.len()] {
            check(&peer.file(seq, stable, offset as u64).await?, &content[offset..]);
        }
        // Vary inode, size and mtime independently. All stale copies must get
        // the same generic reply, without paths or OS-specific errors.
        let replacement = tmp.0.join("replacement");
        fs::write(&replacement, b"new")?;
        fs::File::open(&replacement)?.set_modified(stamp)?;
        fs::rename(replacement, &changing)?;
        fs::write(&resized, b"larger")?;
        fs::File::open(&resized)?.set_modified(stamp)?;
        fs::File::open(&retimed)?.set_modified(stamp + Duration::from_secs(10))?;
        let mut unavailable = vec![1, 0, 0, 0, 16];
        unavailable.extend_from_slice(b"File unavailable");
        for (s, i) in [
            (seq, idx("copy/changing")), (seq, idx("copy/resized")), (seq, idx("copy/retimed")),
            (seq, idx("copy")), (seq + 1, stable),
        ] {
            assert_eq!(peer.file(s, i, 0).await?, unavailable);
        }
        // A peer closing one request early must not take the desktop down.
        let (mut partial, mut reply) = peer.conn.open_bi().await?;
        partial.write_all(&[proto::STREAM_FILE]).await?;
        partial.finish()?;
        assert!(reply.read_to_end(128).await.is_err());
        check(&peer.file(seq, stable, 0).await?, content);
        peer.ping().await
    }).await
}

fn entry(name: &str, size: u64) -> Entry {
    Entry { rel: name.into(), dir: false, size, mtime: 0 }
}

#[tokio::test]
async fn file_manifest_larger_than_the_text_limit_reaches_the_clipboard() -> Result<()> {
    session_test(Display::X11, async |peer| {
        let prefix = "f".repeat(210);
        let entries: Vec<_> = (0..4600).map(|i| entry(&format!("{prefix}{i}"), 1)).collect();
        let body = clipfiles::encode_list(&entries);
        assert!(body.len() > share::CLIP_LIMIT && body.len() <= MAX_TRANSFER);
        peer.copy(1, FORMAT_FILES, &body).await?;
        let IncomingClip::Files(copy) = peer.applied().await else { panic!("not a file manifest") };
        assert_eq!(copy.entries.as_ref(), entries.as_slice());
        assert_eq!((copy.source.seq, copy.total_bytes), (1, 4600));
        assert!(copy.permit.is_valid());

        // Size-only offers: rejection must arrive before we even open a body stream.
        peer.offer(2, FORMAT_TEXT, share::CLIP_LIMIT + 1).await?;
        peer.rejection("Clipboard text must be between 1 byte and 1 MiB.").await?;
        peer.offer(3, FORMAT_FILES, MAX_TRANSFER + 1).await?;
        peer.rejection("Invalid file list size (expected 26 bytes to 64 MiB).").await
    }).await
}

#[tokio::test]
async fn wayland_rejects_file_offers_but_still_delivers_text() -> Result<()> {
    session_test(Display::Wayland, async |peer| {
        peer.offer(1, FORMAT_FILES, 26).await?;
        peer.rejection("Wayland clipboard sharing supports text only.").await?;
        peer.copy(2, FORMAT_TEXT, b"ordinary text").await?;
        assert!(matches!(peer.applied().await, IncomingClip::Text(s) if s == "ordinary text"));
        Ok(())
    }).await
}

#[tokio::test]
async fn invalid_manifests_never_reach_the_platform_write_queue() -> Result<()> {
    session_test(Display::X11, async |peer| {
        let file = entry("a", 1);
        let mut extra = clipfiles::encode_list(std::slice::from_ref(&file));
        extra.push(0);
        let dir = Entry { dir: true, ..file.clone() };
        let over = clipfiles::encode_list(&[entry("a", clipfiles::LINUX_MAX_STAGING_BYTES), entry("b", 1)]);
        for (i, (body, reason)) in [
            (extra, "Invalid clipboard file list."),
            (clipfiles::encode_list(&[dir]), "Invalid clipboard file list."),
            (clipfiles::encode_list(&[file.clone(), file]), "Invalid clipboard file list."),
            (over, "Copied files exceed the 1 GiB staging limit; use file transfer instead."),
        ].into_iter().enumerate() {
            peer.copy(i as u32 + 1, FORMAT_FILES, &body).await?;
            peer.rejection(reason).await?;
        }
        peer.copy(5, FORMAT_TEXT, b"still connected").await?;
        assert!(matches!(peer.applied().await, IncomingClip::Text(s) if s == "still connected"));
        Ok(())
    }).await
}

#[tokio::test]
async fn issued_file_permits_do_not_revive_after_permission_transitions() -> Result<()> {
    session_test(Display::X11, async |peer| {
        let body = clipfiles::encode_list(&[entry("sample", 1)]);
        peer.copy(1, FORMAT_FILES, &body).await?;
        let IncomingClip::Files(first) = peer.applied().await else { panic!("expected files") };
        assert!(first.permit.is_valid());
        peer.send.write_all(&Msg::Throttle { fps: proto::THROTTLE_AWAY }.encode()).await?;
        peer.ping().await?; // ordered control barrier
        assert!(!first.permit.is_valid());
        peer.send.write_all(&Msg::Throttle { fps: 60 }.encode()).await?;
        peer.ping().await?;
        assert!(!first.permit.is_valid());

        peer.copy(2, FORMAT_FILES, &body).await?;
        let IncomingClip::Files(second) = peer.applied().await else { panic!("expected files after return") };
        assert!(second.permit.is_valid());
        assert!(peer.fence.block());
        assert!(!second.permit.is_valid());
        peer.fence.resume();
        assert!(!second.permit.is_valid());

        peer.copy(3, FORMAT_FILES, &body).await?;
        let IncomingClip::Files(third) = peer.applied().await else { panic!("expected files after fence resume") };
        assert!(third.permit.is_valid());
        peer.gate.view_only();
        assert!(!third.permit.is_valid());
        peer.rejection("View only: the portal did not grant keyboard and pointer control.").await?;
        peer.offer(4, FORMAT_FILES, body.len()).await?;
        peer.rejection("Clipboard is paused or not authorized.").await?;
        assert!(!first.permit.is_valid() && !second.permit.is_valid() && !third.permit.is_valid());
        Ok(())
    }).await
}
