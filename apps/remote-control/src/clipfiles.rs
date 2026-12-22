//! Files and folders on the clipboard, copied on one side and pasted on the
//! other. A copy sends only the list (names, sizes, times); a paste reads each
//! file from the other side while Explorer copies it, so nothing moves until
//! something is pasted and Explorer shows its own progress, cancel and
//! name-clash questions.
//!
//! The pasting side puts a data object on its clipboard with "virtual files"
//! (FileGroupDescriptorW, FileContents as an IStream per file). Each stream
//! opens a bidirectional stream on the session connection at its first read:
//! `u8 STREAM_FILE, u32 seq, u32 index, u64 offset`; the answer is `u8 0, u64
//! length` then the bytes, or `u8 1, u32 length` and a message. Only files of
//! the other side's own recent copies are served (`seq`, `index` into its list).

#[cfg_attr(not(windows), allow(unused_imports))]
use std::{
    ffi::OsString,
    io::{Read as _, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, bail};
use iroh::endpoint::{Connection, RecvStream, SendStream};
#[cfg(windows)]
use windows::{
    Win32::{
        Foundation::{
            DV_E_DVASPECT, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED, E_FAIL, E_INVALIDARG, E_NOTIMPL, FILETIME, GlobalFree,
            HGLOBAL, OLE_E_ADVISENOTSUPPORTED, S_OK, STG_E_ACCESSDENIED,
        },
        Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL},
        System::{
            Com::*,
            DataExchange::RegisterClipboardFormatW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::{DROPEFFECT_COPY, ReleaseStgMedium},
        },
        UI::Shell::{
            CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, CFSTR_PREFERREDDROPEFFECT, FD_ATTRIBUTES, FD_FILESIZE,
            FD_PROGRESSUI, FD_WRITESTIME, FILEDESCRIPTORW, SHCreateStdEnumFmtEtc,
        },
    },
    core::{HRESULT, PCWSTR},
};
#[cfg(windows)]
use windows_core::{BOOL, Ref, implement};

#[cfg_attr(not(windows), allow(unused_imports))]
use crate::{log, proto::STREAM_FILE};

/// Most entries (files and folders) in one copy; Explorer's list of them is 592 bytes each.
pub const MAX_ENTRIES: usize = 50_000;
/// Explorer's names of virtual files are at most 259 UTF-16 units, folders included.
const MAX_NAME: usize = 259;
/// A stalled transfer fails instead of hanging Explorer's copy.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const CHUNK: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    /// Path from the copied item's parent, `/` between the parts.
    pub rel: String,
    pub dir: bool,
    pub size: u64,
    /// Last write time, as a FILETIME (100 ns since 1601).
    pub mtime: u64,
}

pub fn describe(entries: &[Entry]) -> String {
    let files = entries.iter().filter(|e| !e.dir).count();
    let bytes: u64 = entries.iter().map(|e| e.size).sum();
    format!("{files} files, {} folders ({:.1} MB)", entries.len() - files, bytes as f64 / 1e6)
}

#[cfg(any(not(linux_desktop), test))]
fn filetime(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| (d.as_nanos() / 100) as u64 + 116_444_736_000_000_000)
}

fn name_ok(rel: &str) -> bool {
    rel.encode_utf16().count() <= MAX_NAME
        && rel.split('/').all(|p| !p.is_empty() && p != "." && p != ".." && !p.contains([':', '\\', '\0']))
}

/// The copied files and folders, with everything in the folders: the list
/// sent, and where each entry is here. Blocking (the host's runs as its user).
#[cfg(any(not(linux_desktop), test))]
pub fn scan(roots: &[PathBuf]) -> Result<(Vec<Entry>, Vec<PathBuf>)> {
    const MAX_DEPTH: usize = 64;
    let (mut entries, mut paths) = (Vec::new(), Vec::new());
    fn walk(path: &Path, rel: String, depth: usize, entries: &mut Vec<Entry>, paths: &mut Vec<PathBuf>) -> Result<()> {
        if depth > MAX_DEPTH {
            bail!("{} has a path nested more than {MAX_DEPTH} folders deep", path.display());
        }
        if entries.len() >= MAX_ENTRIES {
            bail!("more than {MAX_ENTRIES} files and folders");
        }
        if !name_ok(&rel) {
            bail!("{} has a path longer than {MAX_NAME} characters", path.display());
        }
        let meta = if depth == 0 {
            std::fs::metadata(path)
        } else {
            std::fs::symlink_metadata(path)
        }
        .with_context(|| path.display().to_string())?;
        if depth > 0 && meta.file_type().is_symlink() {
            return Ok(());
        }
        let mtime = meta.modified().map_or(0, filetime);
        let dir = meta.is_dir();
        entries.push(Entry { rel: rel.clone(), dir, size: if dir { 0 } else { meta.len() }, mtime });
        paths.push(path.to_path_buf());
        if dir {
            let mut list: Vec<_> = std::fs::read_dir(path)
                .with_context(|| path.display().to_string())?
                .filter_map(|e| e.ok())
                .collect();
            list.sort_by_key(|e| e.file_name());
            for e in list {
                walk(&e.path(), format!("{rel}/{}", e.file_name().to_string_lossy()), depth + 1, entries, paths)?;
            }
        }
        Ok(())
    }
    for r in roots {
        let name = r.file_name().ok_or_else(|| anyhow!("{} is a whole drive", r.display()))?;
        walk(r, name.to_string_lossy().into_owned(), 0, &mut entries, &mut paths)?;
    }
    Ok((entries, paths))
}

pub fn encode_list(entries: &[Entry]) -> Vec<u8> {
    let mut v = (entries.len() as u32).to_be_bytes().to_vec();
    for e in entries {
        v.push(e.dir as u8);
        v.extend_from_slice(&e.size.to_be_bytes());
        v.extend_from_slice(&e.mtime.to_be_bytes());
        v.extend_from_slice(&(e.rel.len() as u32).to_be_bytes());
        v.extend_from_slice(e.rel.as_bytes());
    }
    v
}

#[cfg(any(not(linux_desktop), test))]
pub fn decode_list(b: &[u8]) -> Result<Vec<Entry>> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8]> {
        let s = b.get(at..at + n).context("file list too short")?;
        at += n;
        Ok(s)
    };
    let n = u32::from_be_bytes(take(4)?.try_into()?) as usize;
    if n == 0 || n > MAX_ENTRIES {
        bail!("file list of {n} entries");
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let dir = take(1)?[0] != 0;
        let size = u64::from_be_bytes(take(8)?.try_into()?);
        let mtime = u64::from_be_bytes(take(8)?.try_into()?);
        let len = u32::from_be_bytes(take(4)?.try_into()?) as usize;
        let rel = String::from_utf8(take(len)?.to_vec())?;
        if !name_ok(&rel) {
            bail!("bad path {rel:?} in the file list");
        }
        out.push(Entry { rel, dir, size, mtime });
    }
    Ok(out)
}

#[cfg(linux_desktop)]
pub(crate) const LINUX_MAX_STAGING_BYTES: u64 = 1024 * 1024 * 1024;

#[cfg(linux_desktop)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinuxSourceFile {
    pub path: PathBuf,
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime: SystemTime,
}

#[cfg(linux_desktop)]
#[derive(Clone, Debug)]
pub(crate) struct LinuxScanned {
    pub entries: Vec<Entry>,
    pub files: Vec<Option<LinuxSourceFile>>,
}

#[cfg(linux_desktop)]
const UNIX_FILETIME: u64 = 116_444_736_000_000_000;

#[cfg(linux_desktop)]
impl LinuxSourceFile {
    fn stamp(path: PathBuf, meta: &std::fs::Metadata) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        anyhow::ensure!(meta.is_file() && meta.nlink() == 1, "not a single-link regular file");
        Ok(Self { path, dev: meta.dev(), ino: meta.ino(), size: meta.len(), mtime: meta.modified()? })
    }

    fn reopen(self, offset: u64) -> Result<(std::fs::File, u64)> {
        let parent = crate::files::clip_parent(self.path.parent().context("missing parent")?)?;
        let name = self.path.file_name().and_then(|n| n.to_str()).context("invalid name")?;
        let pin = crate::files::clip_child(&parent, name)?;
        anyhow::ensure!(pin.metadata()?.is_file(), "source is no longer a regular file");
        let count = self.size.checked_sub(offset).context("offset exceeds file size")?;
        let mut file = std::fs::File::open(crate::files::clip_fd_path(&pin))?;
        anyhow::ensure!(Self::stamp(self.path.clone(), &file.metadata()?)? == self, "source changed");
        file.seek(SeekFrom::Start(offset))?;
        Ok((file, count))
    }
}

#[cfg(linux_desktop)]
pub(crate) fn scan_linux(
    roots: &[PathBuf],
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<LinuxScanned> {
    use std::{collections::HashSet, fs::File, sync::atomic::{AtomicBool, Ordering}};
    struct Scan<'a> {
        out: LinuxScanned,
        remaining: usize,
        cancel: &'a AtomicBool,
    }
    impl Scan<'_> {
        fn walk(&mut self, parent: &File, name: &str, path: PathBuf, rel: String, depth: usize) -> Result<()> {
            anyhow::ensure!(!self.cancel.load(Ordering::Acquire), "scan cancelled");
            anyhow::ensure!(depth <= 64 && name_ok(&rel), "invalid or excessively nested clipboard path");
            // Count visited children, even skipped links. Never collect a whole directory first.
            self.remaining = self.remaining.checked_sub(1).context("too many clipboard entries")?;
            let pin = crate::files::clip_child(parent, name)?;
            let meta = pin.metadata()?;
            if depth != 0 && meta.file_type().is_symlink() { return Ok(()); }
            let dir = meta.is_dir();
            let stamp = if dir { None } else {
                let stamp = LinuxSourceFile::stamp(path.clone(), &meta)?;
                File::open(crate::files::clip_fd_path(&pin))?; // Prove readable as the copying user.
                Some(stamp)
            };
            let mtime = match meta.modified()?.duration_since(UNIX_EPOCH) {
                Ok(d) => UNIX_FILETIME.checked_add((d.as_nanos() / 100).try_into()?),
                Err(e) => UNIX_FILETIME.checked_sub(e.duration().as_nanos().div_ceil(100).try_into()?),
            }.context("unrepresentable file time")?;
            self.out.entries.push(Entry { rel: rel.clone(), dir, size: if dir { 0 } else { meta.len() }, mtime });
            self.out.files.push(stamp);
            if dir {
                for child in std::fs::read_dir(crate::files::clip_fd_path(&pin))? {
                    let name = child?.file_name().into_string().map_err(|_| anyhow!("non-UTF-8 file name"))?;
                    self.walk(&pin, &name, path.join(&name), format!("{rel}/{name}"), depth + 1)?;
                }
            }
            Ok(())
        }
    }
    anyhow::ensure!(!roots.is_empty() && roots.len() <= MAX_ENTRIES, "invalid clipboard root count");
    let mut scan = Scan { out: LinuxScanned { entries: vec![], files: vec![] }, remaining: MAX_ENTRIES, cancel };
    let mut names = HashSet::new();
    for path in roots {
        anyhow::ensure!(!cancel.load(Ordering::Acquire), "scan cancelled");
        let name = path.file_name().and_then(|n| n.to_str()).context("invalid clipboard root")?;
        anyhow::ensure!(names.insert(name), "duplicate clipboard root");
        let parent = crate::files::clip_parent(path.parent().context("missing parent")?)?;
        scan.walk(&parent, name, path.clone(), name.to_owned(), 0)?;
    }
    Ok(scan.out)
}

#[cfg(linux_desktop)]
pub(crate) fn decode_list_strict(b: &[u8]) -> Result<(Vec<Entry>, u64)> {
    use std::collections::HashMap;
    let mut data = b;
    fn take<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
        // split_at_checked rejects truncated fields without ever adding offsets.
        let (field, rest) = data.split_at_checked(n).context("truncated file list")?;
        *data = rest;
        Ok(field)
    }
    let count = u32::from_be_bytes(take(&mut data, 4)?.try_into()?) as usize;
    anyhow::ensure!((1..=MAX_ENTRIES).contains(&count) && count <= data.len() / 22, "invalid file count");
    let mut entries = Vec::with_capacity(count);
    let mut total = 0u64;
    for _ in 0..count {
        let flag = take(&mut data, 1)?[0];
        let size = u64::from_be_bytes(take(&mut data, 8)?.try_into()?);
        anyhow::ensure!(flag == 0 || (flag == 1 && size == 0), "invalid directory entry");
        let mtime = u64::from_be_bytes(take(&mut data, 8)?.try_into()?);
        let len = u32::from_be_bytes(take(&mut data, 4)?.try_into()?) as usize;
        let rel = std::str::from_utf8(take(&mut data, len)?)?;
        anyhow::ensure!(name_ok(rel) && rel.split('/').all(|s| s.len() <= 255), "invalid clipboard name");
        total = total.checked_add(size).context("file list size overflow")?;
        entries.push(Entry { rel: rel.to_owned(), dir: flag == 1, size, mtime });
    }
    anyhow::ensure!(data.is_empty(), "trailing file list data");
    let mut tree = HashMap::with_capacity(count);
    for e in &entries {
        anyhow::ensure!(tree.insert(e.rel.as_str(), e.dir).is_none(), "duplicate clipboard path");
    }
    for e in &entries {
        if let Some((parent, _)) = e.rel.rsplit_once('/') {
            anyhow::ensure!(tree.get(parent) == Some(&true), "undeclared clipboard directory");
        }
    }
    Ok((entries, total))
}

/// The paths in CF_HDROP data (what Explorer puts on the clipboard): a
/// DROPFILES header (offset of the list, point, two flags), then the paths,
/// each ending with a NUL, and one more NUL.
#[cfg(windows)]
pub fn dropfiles_paths(b: &[u8]) -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let at = |i: usize| b.get(i..i + 4).map(|s| u32::from_le_bytes(s.try_into().expect("4 bytes")));
    let (Some(start), Some(wide)) = (at(0), at(16)) else { return Vec::new() };
    let Some(list) = b.get(start as usize..) else { return Vec::new() };
    let text: Vec<String> = if wide != 0 {
        let units: Vec<u16> = list.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        units.split(|&u| u == 0).take_while(|p| !p.is_empty()).map(|p| OsString::from_wide(p).to_string_lossy().into_owned()).collect()
    } else {
        list.split(|&c| c == 0).take_while(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned()).collect()
    };
    text.into_iter().map(PathBuf::from).collect()
}

// ---- Serving: the side that copied ----

/// Answers one file request whose kind byte was read; `path` finds the file.
/// The number of bytes sent.
#[cfg(not(linux_desktop))]
pub async fn serve(mut send: SendStream, mut recv: RecvStream, path: impl FnOnce(u32, u32) -> Option<PathBuf>, service: bool) -> Result<u64> {
    let mut head = [0u8; 16];
    recv.read_exact(&mut head).await?;
    let seq = u32::from_be_bytes(head[0..4].try_into()?);
    let index = u32::from_be_bytes(head[4..8].try_into()?);
    let offset = u64::from_be_bytes(head[8..16].try_into()?);
    let opened = match path(seq, index) {
        None => Err(anyhow!("{}", crate::i18n::tr(
            "这份复制的文件已经不在了，请重新复制",
            "The copied files are no longer available; please copy them again",
        ))),
        Some(p) => tokio::task::spawn_blocking(move || -> Result<(std::fs::File, u64)> {
            let mut f = crate::term_proc::as_user(service, || std::fs::File::open(&p))?
                .map_err(|e| anyhow!("{}{}{e}", p.display(), crate::i18n::tr("：", ": ")))?;
            let len = f.metadata()?.len();
            f.seek(SeekFrom::Start(offset.min(len)))?;
            Ok((f, len.saturating_sub(offset)))
        })
        .await?,
    };
    let (mut file, mut left) = match opened {
        Ok(o) => o,
        Err(e) => {
            let msg = format!("{e:#}");
            let mut v = vec![1u8];
            v.extend_from_slice(&(msg.len() as u32).to_be_bytes());
            v.extend_from_slice(msg.as_bytes());
            send.write_all(&v).await?;
            send.finish()?;
            return Err(e);
        }
    };
    // Below input and the clipboard's small copies.
    send.set_priority(-2)?;
    let mut v = vec![0u8];
    v.extend_from_slice(&left.to_be_bytes());
    send.write_all(&v).await?;
    let total = left;
    while left > 0 {
        let want = CHUNK.min(left as usize);
        let (f, buf) = tokio::task::spawn_blocking(move || {
            let mut buf = vec![0u8; want];
            let n = file.read(&mut buf);
            (file, n.map(|n| {
                buf.truncate(n);
                buf
            }))
        })
        .await?;
        file = f;
        let buf = buf?;
        if buf.is_empty() {
            let _ = send.reset(1u32.into());
            bail!("file {index} of copy {seq} got shorter while being sent");
        }
        send.write_all(&buf).await?;
        left -= buf.len() as u64;
    }
    send.finish()?;
    Ok(total)
}

// ---- Pasting: the other side's files on this clipboard ----

/// Where the files of one copy on the other side come from.
pub struct Source {
    pub conn: Connection,
    pub rt: tokio::runtime::Handle,
    pub seq: u32,
}

#[cfg(any(windows, target_os = "macos", linux_desktop))]
async fn open(conn: &Connection, seq: u32, index: u32, offset: u64) -> Result<(RecvStream, u64)> {
    let (mut send, mut recv) = conn.open_bi().await?;
    let mut req = vec![STREAM_FILE];
    req.extend_from_slice(&seq.to_be_bytes());
    req.extend_from_slice(&index.to_be_bytes());
    req.extend_from_slice(&offset.to_be_bytes());
    send.write_all(&req).await?;
    send.finish()?;
    let mut status = [0u8; 1];
    recv.read_exact(&mut status).await?;
    if status[0] == 0 {
        let mut len = [0u8; 8];
        recv.read_exact(&mut len).await?;
        return Ok((recv, u64::from_be_bytes(len)));
    }
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await?;
    let mut msg = vec![0u8; (u32::from_be_bytes(len) as usize).min(4096)];
    recv.read_exact(&mut msg).await?;
    bail!("{}", String::from_utf8_lossy(&msg))
}

// A timed-out filesystem call may still be in the kernel. Keep its slot until
// the blocking closure exits (not merely until its async waiter disappears).
#[cfg(linux_desktop)]
async fn linux_disk<T: Send + 'static>(op: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let slot = SLOTS.acquire().await?;
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        op()
    }).await?
}

#[cfg(linux_desktop)]
async fn linux_step<T, E: Into<anyhow::Error>>(
    deadline: tokio::time::Instant,
    permit_ok: &impl Fn() -> bool,
    revoked: &mut tokio::sync::watch::Receiver<bool>,
    op: impl std::future::Future<Output = std::result::Result<T, E>>,
) -> Result<T> {
    use tokio::time::{Instant, sleep_until};
    anyhow::ensure!(permit_ok() && !*revoked.borrow(), "clipboard permission revoked");
    let end = deadline.min(Instant::now() + READ_TIMEOUT);
    let result = tokio::select! {
        biased;
        _ = revoked.wait_for(|lost| *lost) => bail!("clipboard permission revoked"),
        _ = sleep_until(end) => bail!("clipboard transfer timed out"),
        result = op => result.map_err(Into::into)?,
    };
    anyhow::ensure!(Instant::now() < end, "clipboard transfer timed out");
    anyhow::ensure!(permit_ok() && !*revoked.borrow(), "clipboard permission revoked");
    Ok(result)
}

#[cfg(linux_desktop)]
pub(crate) async fn serve_linux<F, C>(
    send: SendStream,
    recv: RecvStream,
    lookup: F,
    permit_ok: C,
    revoked: tokio::sync::watch::Receiver<bool>,
) -> Result<u64>
where
    F: FnOnce(u32, u32) -> Option<LinuxSourceFile>,
    C: Fn() -> bool + Send + Sync,
{
    let (mut send, mut recv, mut revoked) = (send, recv, revoked);
    let start = tokio::time::Instant::now();
    let deadline = start + Duration::from_secs(300);
    let mut finished = false;
    let result = async {
        send.set_priority(-2)?;
        let mut head = [0u8; 16];
        linux_step(start + Duration::from_secs(5), &permit_ok, &mut revoked, recv.read_exact(&mut head)).await?;
        let seq = u32::from_be_bytes(head[..4].try_into()?);
        let index = u32::from_be_bytes(head[4..8].try_into()?);
        let offset = u64::from_be_bytes(head[8..].try_into()?);
        let opened = match lookup(seq, index) {
            Some(source) => linux_step(deadline, &permit_ok, &mut revoked,
                linux_disk(move || Ok(source.reopen(offset)))).await?,
            None => Err(anyhow!("copy unavailable")),
        };
        let (mut file, size) = match opened {
            Ok(opened) => opened,
            Err(err) => {
                let msg = b"File unavailable";
                let mut reply = vec![1];
                reply.extend_from_slice(&(msg.len() as u32).to_be_bytes());
                reply.extend_from_slice(msg);
                linux_step(deadline, &permit_ok, &mut revoked, send.write_all(&reply)).await?;
                send.finish()?;
                finished = true;
                return Err(err);
            }
        };
        let mut reply = [0u8; 9];
        reply[1..].copy_from_slice(&size.to_be_bytes());
        linux_step(deadline, &permit_ok, &mut revoked, send.write_all(&reply)).await?;
        let mut left = size;
        let mut buf = vec![0u8; CHUNK];
        while left != 0 {
            let want = left.min(CHUNK as u64) as usize;
            let (f, b, n) = linux_step(deadline, &permit_ok, &mut revoked, linux_disk(move || {
                let n = file.read(&mut buf[..want])?;
                anyhow::ensure!(n != 0, "clipboard source shortened");
                Ok((file, buf, n))
            })).await?;
            (file, buf) = (f, b);
            linux_step(deadline, &permit_ok, &mut revoked, send.write_all(&buf[..n])).await?;
            left -= n as u64;
        }
        anyhow::ensure!(permit_ok() && !*revoked.borrow(), "clipboard permission revoked");
        send.finish()?;
        finished = true;
        Ok(size)
    }.await;
    if result.is_err() {
        if !finished { let _ = send.reset(1u32.into()); }
        let _ = recv.stop(1u32.into());
    }
    result
}

#[cfg(linux_desktop)]
pub(crate) async fn fetch_file_linux<C>(
    src: &Source,
    index: u32,
    entry: &Entry,
    dest: std::fs::File,
    budget_remaining: &mut u64,
    deadline: tokio::time::Instant,
    permit_ok: C,
    revoked: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<u64>
where
    C: Fn() -> bool,
{
    use std::io::Write;
    let after = budget_remaining.checked_sub(entry.size).context("clipboard staging budget exceeded")?;
    let (mut recv, size) = linux_step(deadline, &permit_ok, revoked, open(&src.conn, src.seq, index, 0)).await?;
    let result = async {
        anyhow::ensure!(!entry.dir && size == entry.size, "clipboard file size mismatch");
        let mut left = size;
        let mut file = dest;
        let mut buf = vec![0u8; CHUNK];
        while left != 0 {
            let want = left.min(CHUNK as u64) as usize;
            let n = linux_step(deadline, &permit_ok, revoked, recv.read(&mut buf[..want])).await?
                .filter(|&n| n != 0).context("clipboard file ended early")?;
            (file, buf) = linux_step(deadline, &permit_ok, revoked, linux_disk(move || {
                file.write_all(&buf[..n])?;
                Ok((file, buf))
            })).await?;
            left -= n as u64;
        }
        anyhow::ensure!(linux_step(deadline, &permit_ok, revoked, recv.read(&mut buf[..1])).await?.is_none(),
            "trailing clipboard file data");
        if entry.mtime != 0 {
            let ticks = entry.mtime.abs_diff(UNIX_FILETIME);
            let delta = Duration::new(ticks / 10_000_000, ((ticks % 10_000_000) * 100) as u32);
            let time = if entry.mtime < UNIX_FILETIME { UNIX_EPOCH.checked_sub(delta) } else { UNIX_EPOCH.checked_add(delta) }
                .context("unrepresentable clipboard mtime")?;
            linux_step(deadline, &permit_ok, revoked, linux_disk(move || Ok(file.set_modified(time)?))).await?;
        }
        anyhow::ensure!(permit_ok() && !*revoked.borrow(), "clipboard permission revoked");
        *budget_remaining = after;
        Ok(size)
    }.await;
    if result.is_err() { let _ = recv.stop(1u32.into()); }
    result
}

/// macOS paste: the whole file `index` of the other side's copy into `dest`
/// (made anew), with its last write time. Blocks until it is all there.
#[cfg(target_os = "macos")]
pub fn fetch_file(src: &Source, index: u32, entry: &Entry, dest: &Path) -> Result<()> {
    use std::io::Write as _;
    let mut f = std::fs::File::create(dest).with_context(|| dest.display().to_string())?;
    src.rt.block_on(async {
        let (mut recv, mut left) = tokio::time::timeout(READ_TIMEOUT, open(&src.conn, src.seq, index, 0)).await??;
        let mut buf = vec![0u8; CHUNK];
        while left > 0 {
            let want = buf.len().min(left as usize);
            match tokio::time::timeout(READ_TIMEOUT, recv.read(&mut buf[..want])).await? {
                Ok(Some(k)) => {
                    f.write_all(&buf[..k])?;
                    left -= k as u64;
                }
                Ok(None) => bail!("the transfer ended {left} bytes early"),
                Err(e) => return Err(anyhow!(e)),
            }
        }
        anyhow::Ok(())
    })?;
    // FILETIME (100 ns since 1601) to Unix time.
    const UNIX_1601: u64 = 116_444_736_000_000_000;
    if entry.mtime > UNIX_1601 {
        let t = UNIX_EPOCH + Duration::from_nanos((entry.mtime - UNIX_1601) * 100);
        let _ = f.set_modified(t);
    }
    Ok(())
}

#[cfg(windows)]
struct StreamState {
    pos: u64,
    /// The open transfer and how much of it is still to come.
    open: Option<(RecvStream, u64)>,
}

#[cfg(windows)]
#[implement(IStream)]
struct FileStream {
    src: Arc<Source>,
    index: u32,
    entry: Entry,
    st: Mutex<StreamState>,
}

#[cfg(windows)]
impl FileStream {
    /// Fills `buf` from the current position; fewer bytes only at the end.
    fn read_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut st = self.st.lock().unwrap();
        if st.pos >= self.entry.size || buf.is_empty() {
            return Ok(0);
        }
        let src = &self.src;
        let pos = st.pos;
        let n = src.rt.block_on(async {
            if st.open.is_none() {
                st.open = Some(tokio::time::timeout(READ_TIMEOUT, open(&src.conn, src.seq, self.index, pos)).await??);
            }
            let (recv, left) = st.open.as_mut().expect("opened");
            let want = buf.len().min(*left as usize);
            let mut got = 0;
            while got < want {
                match tokio::time::timeout(READ_TIMEOUT, recv.read(&mut buf[got..want])).await? {
                    Ok(Some(k)) => got += k,
                    Ok(None) => break,
                    Err(e) => return Err(anyhow!(e)),
                }
            }
            *left -= got as u64;
            if got < want {
                bail!("the transfer ended {} bytes early", *left);
            }
            anyhow::Ok(got)
        });
        match n {
            Ok(n) => {
                st.pos += n as u64;
                Ok(n)
            }
            Err(e) => {
                st.open = None;
                Err(e)
            }
        }
    }
}

#[cfg(windows)]
impl ISequentialStream_Impl for FileStream_Impl {
    fn Read(&self, pv: *mut core::ffi::c_void, cb: u32, pcbread: *mut u32) -> HRESULT {
        if pv.is_null() {
            return E_INVALIDARG;
        }
        let buf = unsafe { std::slice::from_raw_parts_mut(pv as *mut u8, cb as usize) };
        let r = self.read_into(buf);
        let n = *r.as_ref().unwrap_or(&0);
        if !pcbread.is_null() {
            unsafe { *pcbread = n as u32 };
        }
        match r {
            Ok(_) => S_OK,
            Err(e) => {
                log!("clipboard: pasting {} failed: {e:#}", self.entry.rel);
                E_FAIL
            }
        }
    }

    fn Write(&self, _: *const core::ffi::c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

#[cfg(windows)]
impl IStream_Impl for FileStream_Impl {
    fn Seek(&self, dlibmove: i64, dworigin: STREAM_SEEK, plibnewposition: *mut u64) -> windows_core::Result<()> {
        let mut st = self.st.lock().unwrap();
        let base = match dworigin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => st.pos as i64,
            STREAM_SEEK_END => self.entry.size as i64,
            _ => return Err(E_INVALIDARG.into()),
        };
        let to = base.checked_add(dlibmove).filter(|&p| p >= 0).ok_or(windows_core::Error::from(E_INVALIDARG))? as u64;
        if to != st.pos {
            st.open = None;
            st.pos = to;
        }
        if !plibnewposition.is_null() {
            unsafe { *plibnewposition = to };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> windows_core::Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(&self, pstm: Ref<IStream>, cb: u64, pcbread: *mut u64, pcbwritten: *mut u64) -> windows_core::Result<()> {
        let to = pstm.ok()?;
        let (mut read, mut written) = (0u64, 0u64);
        let mut buf = vec![0u8; CHUNK];
        while read < cb {
            let want = CHUNK.min((cb - read) as usize);
            let n = self.read_into(&mut buf[..want]).map_err(|e| {
                log!("clipboard: pasting {} failed: {e:#}", self.entry.rel);
                windows_core::Error::from(E_FAIL)
            })?;
            if n == 0 {
                break;
            }
            read += n as u64;
            let mut w = 0u32;
            unsafe { to.Write(buf.as_ptr() as _, n as u32, Some(&mut w)) }.ok()?;
            written += w as u64;
        }
        unsafe {
            if !pcbread.is_null() {
                *pcbread = read;
            }
            if !pcbwritten.is_null() {
                *pcbwritten = written;
            }
        }
        Ok(())
    }

    fn Commit(&self, _: &STGC) -> windows_core::Result<()> {
        Ok(())
    }

    fn Revert(&self) -> windows_core::Result<()> {
        Ok(())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> windows_core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> windows_core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Stat(&self, pstatstg: *mut STATSTG, grfstatflag: &STATFLAG) -> windows_core::Result<()> {
        if pstatstg.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let mut name = windows_core::PWSTR::null();
        if *grfstatflag != STATFLAG_NONAME {
            let leaf = self.entry.rel.rsplit('/').next().unwrap_or_default();
            let w: Vec<u16> = leaf.encode_utf16().chain([0]).collect();
            unsafe {
                let p = CoTaskMemAlloc(w.len() * 2) as *mut u16;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                    name = windows_core::PWSTR(p);
                }
            }
        }
        let t = ft(self.entry.mtime);
        unsafe {
            *pstatstg = STATSTG {
                pwcsName: name,
                r#type: STGTY_STREAM.0 as u32,
                cbSize: self.entry.size,
                mtime: t,
                ctime: t,
                atime: t,
                grfMode: STGM_READ,
                ..Default::default()
            };
        }
        Ok(())
    }

    fn Clone(&self) -> windows_core::Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(windows)]
fn ft(v: u64) -> FILETIME {
    FILETIME { dwLowDateTime: v as u32, dwHighDateTime: (v >> 32) as u32 }
}

#[cfg(windows)]
fn global(bytes: &[u8]) -> windows_core::Result<HGLOBAL> {
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let p = GlobalLock(g) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(g));
            return Err(E_FAIL.into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(g);
        Ok(g)
    }
}

#[cfg(windows)]
fn format(name: PCWSTR) -> u16 {
    unsafe { RegisterClipboardFormatW(name) as u16 }
}

#[cfg(windows)]
fn formatetc(cf: u16, lindex: i32, tymed: TYMED) -> FORMATETC {
    FORMATETC { cfFormat: cf, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex, tymed: tymed.0 as u32 }
}

/// The other side's copied files, as this clipboard's data object.
#[cfg(windows)]
#[implement(IDataObject)]
pub struct FilesData {
    src: Arc<Source>,
    entries: Arc<Vec<Entry>>,
    cf_desc: u16,
    cf_contents: u16,
    cf_effect: u16,
}

#[cfg(windows)]
pub fn data_object(src: Arc<Source>, entries: Arc<Vec<Entry>>) -> IDataObject {
    FilesData {
        src,
        entries,
        cf_desc: format(CFSTR_FILEDESCRIPTORW),
        cf_contents: format(CFSTR_FILECONTENTS),
        cf_effect: format(CFSTR_PREFERREDDROPEFFECT),
    }
    .into()
}

#[cfg(windows)]
impl FilesData {
    fn descriptors(&self) -> Vec<u8> {
        let size = size_of::<FILEDESCRIPTORW>();
        let mut out = Vec::with_capacity(4 + self.entries.len() * size);
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for e in self.entries.iter() {
            let mut d = FILEDESCRIPTORW {
                dwFlags: (FD_ATTRIBUTES.0 | FD_FILESIZE.0 | FD_WRITESTIME.0 | FD_PROGRESSUI.0) as u32,
                dwFileAttributes: if e.dir { FILE_ATTRIBUTE_DIRECTORY.0 } else { FILE_ATTRIBUTE_NORMAL.0 },
                ftLastWriteTime: ft(e.mtime),
                nFileSizeHigh: (e.size >> 32) as u32,
                nFileSizeLow: e.size as u32,
                ..Default::default()
            };
            for (i, u) in e.rel.replace('/', "\\").encode_utf16().take(MAX_NAME).enumerate() {
                d.cFileName[i] = u;
            }
            let raw = unsafe { std::slice::from_raw_parts(&d as *const FILEDESCRIPTORW as *const u8, size) };
            out.extend_from_slice(raw);
        }
        out
    }

    fn check(&self, f: &FORMATETC) -> Result<(), HRESULT> {
        if f.dwAspect != DVASPECT_CONTENT.0 {
            return Err(DV_E_DVASPECT);
        }
        let (tymed, ok_index) = if f.cfFormat == self.cf_contents {
            (TYMED_ISTREAM, usize::try_from(f.lindex).is_ok_and(|i| self.entries.get(i).is_some_and(|e| !e.dir)))
        } else if f.cfFormat == self.cf_desc || f.cfFormat == self.cf_effect {
            (TYMED_HGLOBAL, true)
        } else {
            return Err(DV_E_FORMATETC);
        };
        if f.tymed & tymed.0 as u32 == 0 {
            return Err(DV_E_TYMED);
        }
        if !ok_index {
            return Err(DV_E_LINDEX);
        }
        Ok(())
    }
}

#[cfg(windows)]
impl IDataObject_Impl for FilesData_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows_core::Result<STGMEDIUM> {
        let f = unsafe { pformatetcin.as_ref() }.ok_or(windows_core::Error::from(E_INVALIDARG))?;
        self.check(f)?;
        if f.cfFormat == self.cf_contents {
            let entry = self.entries[f.lindex as usize].clone();
            let stream: IStream = FileStream {
                src: self.src.clone(),
                index: f.lindex as u32,
                entry,
                st: Mutex::new(StreamState { pos: 0, open: None }),
            }
            .into();
            return Ok(STGMEDIUM {
                tymed: TYMED_ISTREAM.0 as u32,
                u: STGMEDIUM_0 { pstm: std::mem::ManuallyDrop::new(Some(stream)) },
                pUnkForRelease: std::mem::ManuallyDrop::new(None),
            });
        }
        let bytes = if f.cfFormat == self.cf_desc { self.descriptors() } else { DROPEFFECT_COPY.0.to_le_bytes().to_vec() };
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: global(&bytes)? },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows_core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        match unsafe { pformatetc.as_ref() } {
            None => E_INVALIDARG,
            Some(f) => self.check(f).err().unwrap_or(S_OK),
        }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, pformatetcout: *mut FORMATETC) -> HRESULT {
        if !pformatetcout.is_null() {
            unsafe { (*pformatetcout).ptd = std::ptr::null_mut() };
        }
        E_NOTIMPL
    }

    /// Explorer reports how the paste went ("Performed DropEffect" and the like); nothing to keep.
    fn SetData(&self, _: *const FORMATETC, pmedium: *const STGMEDIUM, frelease: BOOL) -> windows_core::Result<()> {
        if frelease.as_bool() && !pmedium.is_null() {
            unsafe { ReleaseStgMedium(pmedium as *mut STGMEDIUM) };
        }
        Ok(())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> windows_core::Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let list = [
            formatetc(self.cf_desc, -1, TYMED_HGLOBAL),
            formatetc(self.cf_contents, -1, TYMED_ISTREAM),
            formatetc(self.cf_effect, -1, TYMED_HGLOBAL),
        ];
        unsafe { SHCreateStdEnumFmtEtc(&list) }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> windows_core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> windows_core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows_core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_round_trip_and_refusals() {
        let list = vec![
            Entry { rel: "资料".into(), dir: true, size: 0, mtime: 1 },
            Entry { rel: "资料/a b.txt".into(), dir: false, size: 5 << 32, mtime: 2 },
        ];
        assert_eq!(decode_list(&encode_list(&list)).unwrap(), list);
        for bad in ["../x", "a//b", "C:/x", "a/./b", "a\\b", ""] {
            let l = vec![Entry { rel: bad.into(), dir: false, size: 0, mtime: 0 }];
            assert!(decode_list(&encode_list(&l)).is_err(), "{bad:?}");
        }
        let long = vec![Entry { rel: "x".repeat(MAX_NAME + 1), dir: false, size: 0, mtime: 0 }];
        assert!(decode_list(&encode_list(&long)).is_err());
        assert!(decode_list(&encode_list(&[])).is_err());
        assert!(decode_list(&encode_list(&list)[..20]).is_err());
    }

    #[test]
    fn scan_lists_folders_before_their_files() {
        let root = std::env::temp_dir().join(format!("rc-clipfiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("top/sub")).unwrap();
        std::fs::write(root.join("top/b.txt"), b"hello").unwrap();
        std::fs::write(root.join("top/sub/c.bin"), [0u8; 3]).unwrap();
        std::fs::write(root.join("one.txt"), b"1").unwrap();
        let (entries, paths) = scan(&[root.join("top"), root.join("one.txt")]).unwrap();
        let rels: Vec<_> = entries.iter().map(|e| (e.rel.as_str(), e.dir, e.size)).collect();
        assert_eq!(rels, vec![("top", true, 0), ("top/b.txt", false, 5), ("top/sub", true, 0), ("top/sub/c.bin", false, 3), ("one.txt", false, 1)]);
        assert_eq!(paths[3], root.join("top").join("sub").join("c.bin"));
        assert!(entries.iter().all(|e| e.mtime > 116_444_736_000_000_000));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(linux_desktop)]
    #[test]
    fn strict_manifest_preserves_indices_and_checks_the_tree() {
        let file = |rel: &str, size| Entry { rel: rel.into(), dir: false, size, mtime: 0 };
        let folder = |rel: &str| Entry { rel: rel.into(), dir: true, size: 0, mtime: 0 };
        let valid = vec![file("树/a", 9), folder("树"), file("b", 3)];
        assert_eq!(decode_list_strict(&encode_list(&valid)).unwrap(), (valid, 12));
        let mut flag = encode_list(&[folder("a")]);
        flag[4] = 2;
        let mut trailing = encode_list(&[file("a", 0)]);
        trailing.push(0);
        for invalid in [
            flag, trailing,
            encode_list(&[Entry { size: 1, ..folder("a") }]),
            encode_list(&[file("a", 0), file("a", 1)]),
            encode_list(&[file("a/b/c", 0), folder("a/b")]),
            encode_list(&[file("a/b", 0), file("a", 0)]),
            encode_list(&[file("a", u64::MAX), file("b", 1)]),
            encode_list(&[file("../a", 1)]),
            u32::MAX.to_be_bytes().to_vec(), encode_list(&[]),
        ] {
            assert!(decode_list_strict(&invalid).is_err());
        }
    }

    #[cfg(linux_desktop)]
    #[test]
    fn linux_scan_uses_pinned_single_link_files() -> Result<()> {
        use std::{fs, os::unix::fs::symlink, sync::atomic::{AtomicBool, Ordering}};
        let root = std::env::temp_dir().join(format!("rc-clip-scan-{:x}", getrandom::u64().unwrap()));
        fs::create_dir(&root)?;
        let top = root.join("top");
        fs::create_dir(&top)?;
        fs::write(top.join("note"), b"1234")?;
        symlink(&root, top.join("skip"))?;
        let cancel = AtomicBool::new(false);
        let scan = scan_linux(std::slice::from_ref(&top), &cancel)?;
        assert_eq!(scan.entries.iter().map(|e| e.rel.as_str()).collect::<Vec<_>>(), ["top", "top/note"]);
        assert!(scan.files[0].is_none());
        let stamp = scan.files[1].clone().unwrap();
        assert_eq!(stamp.clone().reopen(4)?.1, 0);
        assert!(stamp.clone().reopen(5).is_err());
        assert!(scan_linux(&[top.join("skip")], &cancel).is_err());
        assert!(scan_linux(&[top.clone(), top.clone()], &cancel).is_err());
        fs::hard_link(top.join("note"), root.join("linked"))?;
        assert!(scan_linux(std::slice::from_ref(&top), &cancel).is_err());
        assert!(stamp.reopen(0).is_err());
        fs::remove_file(root.join("linked"))?;
        cancel.store(true, Ordering::Release);
        assert!(scan_linux(&[top], &cancel).is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn dropfiles_wide_and_narrow() {
        let mut b = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
        for p in [r"C:\资料\a.txt", r"D:\x"] {
            b.extend(p.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
        b.extend([0, 0]);
        assert_eq!(dropfiles_paths(&b), vec![PathBuf::from(r"C:\资料\a.txt"), PathBuf::from(r"D:\x")]);
        let mut narrow = b[..20].to_vec();
        narrow[16] = 0;
        narrow.extend(b"C:\\a\0\0");
        assert_eq!(dropfiles_paths(&narrow), vec![PathBuf::from(r"C:\a")]);
        assert!(dropfiles_paths(&b[..10]).is_empty());
    }
}
