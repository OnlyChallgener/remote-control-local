//! Wire-level X11 selection tests. Each peer below has its own X connection.
use super::{clipboard::Clipboard, local_session};
use crate::{clipfiles, host::{ClipboardWrite, FilePermit, IncomingClip, LocalClip, RemoteFiles, test_pair}, proto::STREAM_FILE};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs, os::unix::fs::{DirBuilderExt, PermissionsExt}, path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool}, thread, time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};
use x11rb::{
    CURRENT_TIME, NONE, connection::Connection, protocol::{Event, xproto::*},
    rust_connection::RustConnection, wrapper::ConnectionExt as _,
};

const WAIT: Duration = Duration::from_secs(3);
const NAME: &str = "中 Q&A 100% $100";
const WIRE_NAME: &str = "%E4%B8%AD%20Q%26A%20100%25%20%24100";
const BODY: &[u8] = b"\x00\xff\nnot text\x00";
const SEQ: u32 = 57;

fn isolated() -> Result<()> {
    local_session()?;
    ensure!(std::env::var("RC_TEST_XVFB")? == std::env::var("DISPLAY")?, "not a disposable display");
    Ok(())
}

struct Temp(PathBuf);
impl Temp {
    fn new() -> Result<Self> {
        let nonce = getrandom::u64().map_err(|e| anyhow::anyhow!("{e}"))?;
        let path = PathBuf::from(format!("/tmp/rc-x11-clipfiles-{nonce:016x}"));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Temp {
    fn drop(&mut self) { fs::remove_dir_all(&self.0).expect("remove private test fixture"); }
}

x11rb::atom_manager! {
    A: Cookies { CLIPBOARD, TARGETS, TIMESTAMP, MULTIPLE, UTF8_STRING,
        uri: b"text/uri-list", gnome: b"x-special/gnome-copied-files", dest: b"RC_TEST_DEST", }
}
struct Client { conn: RustConnection, win: Window, a: A }
impl Client {
    fn new() -> Result<Self> {
        let (conn, screen) = RustConnection::connect(None)?;
        let win = conn.generate_id()?;
        conn.create_window(0, win, conn.setup().roots[screen].root, 0, 0, 1, 1, 0,
            WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new())?.check()?;
        let a = A::new(&conn)?.reply()?;
        Ok(Self { conn, win, a })
    }

    fn request(&self, target: Atom) -> Result<()> {
        self.conn.convert_selection(self.win, self.a.CLIPBOARD, target, self.a.dest, CURRENT_TIME)?.check()?;
        Ok(())
    }

    fn reply(&self, clip: &mut Clipboard, target: Atom, budget: Duration) -> Result<Option<GetPropertyReply>> {
        let deadline = Instant::now() + budget;
        loop {
            clip.poll_local()?;
            ensure!(Instant::now() < deadline, "selection target {target} timed out");
            match self.conn.poll_for_event()? {
                Some(Event::SelectionNotify(e)) => {
                    assert_eq!((e.requestor, e.selection, e.target), (self.win, self.a.CLIPBOARD, target));
                    if e.property == NONE { return Ok(None); }
                    assert_eq!(e.property, self.a.dest);
                    let p = self.conn.get_property(true, self.win, e.property, AtomEnum::ANY, 0, 65536)?.reply()?;
                    assert_eq!(p.bytes_after, 0);
                    return Ok(Some(p));
                }
                Some(Event::Error(e)) => bail!("X server: {e:?}"),
                Some(_) => {}
                None => thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    // Act as an external application / clipboard manager. Supply usable fallback
    // formats so the cut case detects an incorrect fallback, not just a parser error.
    fn offer(&self, clip: &mut Clipboard, gnome: Option<&[u8]>, uris: &[u8]) -> Result<Vec<Atom>> {
        let a = self.a;
        self.conn.set_selection_owner(self.win, a.CLIPBOARD, CURRENT_TIME)?.check()?;
        assert_eq!(self.conn.get_selection_owner(a.CLIPBOARD)?.reply()?.owner, self.win);
        thread::scope(|s| {
            let reader = s.spawn(|| clip.poll_local());
            let mut requests = Vec::new();
            while !reader.is_finished() {
                match self.conn.poll_for_event()? {
                    Some(Event::SelectionRequest(e)) => {
                        assert_eq!((e.owner, e.selection), (self.win, a.CLIPBOARD));
                        requests.push(e.target);
                        if e.target == a.TARGETS {
                            let mut types = vec![a.TARGETS, a.uri, a.UTF8_STRING];
                            if gnome.is_some() { types.push(a.gnome); }
                            self.conn.change_property32(PropMode::REPLACE, e.requestor, e.property, AtomEnum::ATOM, &types)?.check()?;
                        } else {
                            let bytes = if e.target == a.gnome { gnome.context("unadvertised GNOME request")? }
                                else if e.target == a.uri { uris }
                                else { assert_eq!(e.target, a.UTF8_STRING); b"ordinary text" };
                            self.conn.change_property8(PropMode::REPLACE, e.requestor, e.property, e.target, bytes)?.check()?;
                        }
                        self.conn.send_event(false, e.requestor, EventMask::NO_EVENT, SelectionNotifyEvent {
                            response_type: SELECTION_NOTIFY_EVENT, sequence: 0, time: e.time, requestor: e.requestor,
                            selection: e.selection, target: e.target, property: e.property,
                        })?.check()?;
                    }
                    Some(Event::Error(e)) => bail!("X server: {e:?}"),
                    Some(_) => {}
                    None => thread::sleep(Duration::from_millis(1)),
                }
            }
            reader.join().unwrap()?;
            Ok(requests)
        })
    }
}

fn clipboard() -> Result<(Clipboard, mpsc::Sender<ClipboardWrite>, mpsc::Receiver<LocalClip>)> {
    let (write, incoming) = mpsc::channel(4);
    let (local, rx) = mpsc::channel(4);
    Ok((Clipboard::new(incoming, local, Arc::default(), Arc::new(AtomicBool::new(true)))?, write, rx))
}

fn expect_roots(clip: &mut Clipboard, rx: &mut mpsc::Receiver<LocalClip>, expected: &[PathBuf]) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    loop {
        clip.poll_local()?;
        match rx.try_recv() {
            Ok(LocalClip::Files { roots, .. }) => { assert_eq!(roots, expected); return Ok(()); }
            Err(mpsc::error::TryRecvError::Empty) if Instant::now() < deadline => thread::sleep(Duration::from_millis(1)),
            other => bail!("expected file observation: {other:?}"),
        }
    }
}

#[test]
#[ignore = "requires an isolated disposable Xvfb with RC_TEST_XVFB matching DISPLAY"]
fn xvfb_clipfiles_outbound_copy_and_cut() -> Result<()> {
    isolated()?;
    let temp = Temp::new()?;
    let paths = [temp.0.join(NAME), temp.0.join("second")];
    for p in &paths { fs::write(p, BODY)?; }
    let first = format!("file://localhost/{}/中%20Q&A%20100%25%20$100", temp.0.strip_prefix("/")?.display());
    let second = format!("file://{}", paths[1].display());
    let uris = format!("# an ignored comment\r\n{first}\r\n{second}\r\n");
    let copy = format!("copy\n{first}\n{second}\n");
    let (mut clip, _write, mut rx) = clipboard()?;
    let peer = Client::new()?;
    for (g, target) in [(Some(copy.as_bytes()), peer.a.gnome), (None, peer.a.uri)] {
        assert_eq!(peer.offer(&mut clip, g, uris.as_bytes())?, [peer.a.TARGETS, target]);
        expect_roots(&mut clip, &mut rx, &paths)?;
    }
    let cut = format!("cut\n{first}\n");
    assert_eq!(peer.offer(&mut clip, Some(cut.as_bytes()), uris.as_bytes())?, [peer.a.TARGETS, peer.a.gnome]);
    thread::sleep(Duration::from_millis(50));
    clip.poll_local()?;
    assert!(matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    assert!(peer.conn.poll_for_event()?.is_none(), "unexpected retry after cut");
    Ok(())
}

fn install(clip: &mut Clipboard, write: &mpsc::Sender<ClipboardWrite>, conn: &iroh::endpoint::Connection,
    scan: &clipfiles::LinuxScanned) -> Result<(mpsc::Receiver<LocalClip>, watch::Sender<bool>)> {
    let (permit, revoke) = FilePermit::for_test();
    let files = RemoteFiles { permit, entries: scan.entries.clone().into(), total_bytes: scan.entries.iter().map(|e| e.size).sum(),
        source: Arc::new(clipfiles::Source { conn: conn.clone(), rt: tokio::runtime::Handle::current(), seq: SEQ }) };
    let (applied, mut confirmed) = oneshot::channel();
    write.try_send(ClipboardWrite { content: IncomingClip::Files(files), applied }).map_err(|_| anyhow::anyhow!("input queue closed/full"))?;
    clip.apply_incoming()?;
    Ok((confirmed.try_recv()?, revoke))
}

fn children(dir: &Path) -> Result<Vec<PathBuf>> {
    Ok(fs::read_dir(dir)?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>()?)
}

async fn no_stream(conn: &iroh::endpoint::Connection) {
    assert!(tokio::time::timeout(Duration::from_millis(100), conn.accept_bi()).await.is_err(),
        "metadata/cached requests must not open a data stream");
}

fn timestamp(peer: &Client, clip: &mut Clipboard) -> Result<u32> {
    peer.request(peer.a.TIMESTAMP)?;
    let p = peer.reply(clip, peer.a.TIMESTAMP, Duration::from_millis(500))?.context("TIMESTAMP refused")?;
    assert_eq!((p.type_, p.format, p.value_len), (AtomEnum::INTEGER.into(), 32, 1));
    let stamp = p.value32().unwrap().next().unwrap();
    assert_ne!(stamp, CURRENT_TIME);
    Ok(stamp)
}

#[test]
#[ignore = "requires an isolated disposable Xvfb with RC_TEST_XVFB matching DISPLAY"]
fn xvfb_clipfiles_lazy_paste_echo_and_revocation() -> Result<()> {
    isolated()?;
    // Set XDG_RUNTIME_DIR only in a new process: Rust tests and iroh use
    // other threads. Never inspect or clean a user's real clipboard cache.
    const CHILD: &str = "RC_TEST_PRIVATE_CLIPFILES";
    if std::env::var_os(CHILD).is_none() {
        let root = Temp::new()?;
        let name = concat!(module_path!(), "::xvfb_clipfiles_lazy_paste_echo_and_revocation").split_once("::").unwrap().1;
        let out = std::process::Command::new(std::env::current_exe()?)
            .args([name, "--exact", "--ignored", "--nocapture"])
            .env(CHILD, &root.0).env("XDG_RUNTIME_DIR", &root.0).output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        ensure!(out.status.success() && stdout.contains("1 passed;"), "isolated child: {stdout}\n{}", String::from_utf8_lossy(&out.stderr));
        return Ok(());
    }
    let runtime = PathBuf::from(std::env::var_os(CHILD).unwrap());
    assert_eq!(Some(runtime.as_os_str()), std::env::var_os("XDG_RUNTIME_DIR").as_deref());
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?.block_on(inbound(&runtime))
}

async fn inbound(runtime: &Path) -> Result<()> {
    let base = runtime.join("remote-control-clipfiles-v1");
    let temp = Temp::new()?;
    let dir = temp.0.join(NAME);
    fs::create_dir(&dir)?;
    fs::write(dir.join("child.bin"), BODY)?;
    let second = temp.0.join("second");
    fs::write(&second, b"other bytes")?;
    let scan = clipfiles::scan_linux(&[dir.clone(), second.clone()], &AtomicBool::new(false))?;
    let (_host, _peer, server, conn) = test_pair(Default::default(), Default::default()).await?;
    let (mut clip, write, _old) = clipboard()?;
    let (mut rx, revoke) = install(&mut clip, &write, &conn, &scan)?;
    let peer = Client::new()?;
    let other = Client::new()?;
    let a = peer.a;
    peer.request(a.TARGETS)?;
    let targets = peer.reply(&mut clip, a.TARGETS, WAIT)?.context("TARGETS refused")?;
    assert_eq!((targets.type_, targets.format), (AtomEnum::ATOM.into(), 32));
    let mut advertised: Vec<_> = targets.value32().unwrap().collect();
    let mut expected = [a.TARGETS, a.TIMESTAMP, a.MULTIPLE, a.uri, a.gnome];
    advertised.sort_unstable();
    expected.sort_unstable();
    assert_eq!(advertised, expected);
    no_stream(&server).await;
    assert!(!base.try_exists()?, "TARGETS staged files");
    timestamp(&peer, &mut clip)?;
    no_stream(&server).await;
    assert!(!base.try_exists()?, "TIMESTAMP staged files");

    // Both destinations are outstanding before the peer serves any bytes.
    peer.request(a.uri)?;
    other.request(a.gnome)?;
    clip.poll_local()?;
    let mut fetched = Vec::new();
    let (_live, live_rx) = watch::channel(false);
    for _ in 0..2 {
        let (send, mut recv) = tokio::time::timeout(WAIT, server.accept_bi()).await??;
        let mut tag = [0];
        tokio::time::timeout(WAIT, recv.read_exact(&mut tag)).await??;
        assert_eq!(tag, [STREAM_FILE]);
        let n = tokio::time::timeout(WAIT, clipfiles::serve_linux(send, recv, |seq, index| {
            assert_eq!(seq, SEQ);
            fetched.push(index);
            scan.files[index as usize].clone()
        }, || true, live_rx.clone())).await??;
        assert_eq!(n, scan.entries[*fetched.last().unwrap() as usize].size);
    }
    fetched.sort_unstable();
    assert_eq!(fetched, [1, 2]); // Index zero is a directory.
    let uris = peer.reply(&mut clip, a.uri, WAIT)?.context("URI paste refused")?;
    let gnome = other.reply(&mut clip, a.gnome, WAIT)?.context("GNOME paste refused")?;
    assert_eq!((uris.type_, uris.format, gnome.type_, gnome.format), (a.uri, 8, a.gnome, 8));
    no_stream(&server).await;
    let stages = children(&base)?;
    assert_eq!(stages.len(), 1);
    let stage = &stages[0];
    let payload = stage.join("files");
    let first_url = format!("file://{}/{WIRE_NAME}", payload.display());
    let next_url = format!("file://{}/second", payload.display());
    assert_eq!(uris.value, format!("{first_url}\r\n{next_url}\r\n").as_bytes());
    assert_eq!(gnome.value, format!("copy\n{first_url}\n{next_url}\n").as_bytes());
    for path in [&base, stage, &payload, &payload.join(NAME)] {
        assert_eq!(fs::metadata(path)?.permissions().mode() & 0o7777, 0o700);
    }
    for (path, bytes) in [(payload.join(NAME).join("child.bin"), BODY), (payload.join("second"), b"other bytes")] {
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o7777, 0o600);
        assert_eq!(fs::read(path)?, bytes);
    }

    assert_eq!(peer.offer(&mut clip, None, &uris.value)?, [a.TARGETS, a.uri]);
    // Pump through the production async echo-check deadline before replacing the offer.
    let until = Instant::now() + Duration::from_millis(2100);
    while Instant::now() < until {
        clip.poll_local()?;
        assert!(matches!(rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)), "re-exported staged selection");
        thread::sleep(Duration::from_millis(2));
    }
    let ordinary = format!("file://{}\r\n", second.display());
    assert_eq!(peer.offer(&mut clip, None, ordinary.as_bytes())?, [a.TARGETS, a.uri]);
    expect_roots(&mut clip, &mut rx, &[second])?;
    revoke.send_replace(true);
    let deadline = Instant::now() + WAIT;
    while stage.try_exists()? {
        ensure!(Instant::now() < deadline, "published stage survived revocation");
        thread::sleep(Duration::from_millis(2));
    }

    let (_rx, revoke) = install(&mut clip, &write, &conn, &scan)?;
    let current = timestamp(&other, &mut clip)?;
    peer.request(a.gnome)?;
    clip.poll_local()?;
    let (stalled, mut request) = tokio::time::timeout(WAIT, server.accept_bi()).await??;
    let wire = tokio::time::timeout(WAIT, request.read_to_end(17)).await??;
    assert_eq!(wire, [[STREAM_FILE].as_slice(), &SEQ.to_be_bytes(), &1u32.to_be_bytes(), &0u64.to_be_bytes()].concat());
    let stages = children(&base)?;
    assert_eq!(stages.len(), 1);
    assert!(stages[0].join("files").join(NAME).join("child.bin").is_file());
    assert_eq!(timestamp(&other, &mut clip)?, current, "selection pump blocked or lost its owner");
    revoke.send_replace(true); // Do not release the stalled response.
    assert!(peer.reply(&mut clip, a.gnome, WAIT)?.is_none());
    assert!(tokio::time::timeout(WAIT, stalled.stopped()).await??.is_some(), "requestor did not cancel the stream");
    let deadline = Instant::now() + WAIT;
    while !children(&base)?.is_empty() {
        ensure!(Instant::now() < deadline, "stalled stage survived revocation");
        thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}
