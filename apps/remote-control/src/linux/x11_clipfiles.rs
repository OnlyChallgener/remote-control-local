//! File selections contain URI lists, not the contents of the files.
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashSet,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, ErrorKind},
    os::{fd::AsRawFd, unix::{ffi::OsStrExt, fs::{DirBuilderExt, MetadataExt, OpenOptionsExt}}},
    path::{Path, PathBuf},
    sync::{Arc, atomic::{AtomicU64, AtomicUsize, Ordering}},
    time::Duration,
};
use tokio::{sync::{oneshot, watch}, time::Instant};

use crate::{clipfiles::{self, LINUX_MAX_STAGING_BYTES}, host::RemoteFiles};

const PREFIX: &str = "remote-control-clipfiles-v1";
const GRACE: Duration = Duration::from_secs(59);
static RESERVED: AtomicU64 = AtomicU64::new(0);
static WORKERS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn parse(bytes: &[u8], gnome: bool) -> Result<Vec<PathBuf>> {
    ensure!(bytes.len() <= super::LIMIT, "URI list too large");
    let mut lines = bytes.split(|b| *b == b'\n').map(|s| s.strip_suffix(b"\r").unwrap_or(s));
    if gnome { ensure!(lines.next() == Some(b"copy".as_slice()), "not a GNOME copy"); }
    let mut roots = Vec::new();
    let mut names = HashSet::new();
    for line in lines {
        if line.is_empty() || (!gnome && line[0] == b'#') { continue; }
        ensure!(line.iter().all(|c| *c > 32 && *c != 127 && !matches!(c, b'?' | b'#')), "invalid file URI");
        ensure!(line.get(..7).is_some_and(|s| s.eq_ignore_ascii_case(b"file://")), "not a file URI");
        let uri = &line[7..];
        let slash = uri.iter().position(|c| *c == b'/').context("not absolute")?;
        ensure!(slash == 0 || uri[..slash].eq_ignore_ascii_case(b"localhost"), "nonlocal authority");
        let mut path = PathBuf::from("/");
        for part in uri[slash+1..].split(|c| *c == b'/') {
            ensure!(!part.is_empty(), "empty URI path component");
            let mut decoded = Vec::with_capacity(part.len());
            let mut i = 0;
            while i < part.len() {
                let c = if part[i] == b'%' {
                    let hex = part.get(i+1..i+3).context("incomplete escape")?;
                    let digit = |b: u8| (b as char).to_digit(16).context("invalid escape");
                    i += 3;
                    (digit(hex[0])? * 16 + digit(hex[1])?) as u8
                } else {
                    let raw = part[i];
                    ensure!(!raw.is_ascii() || raw.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@".contains(&raw), "invalid raw URI character");
                    i += 1;
                    raw
                };
                ensure!(c != 0 && c != b'/', "invalid encoded component");
                decoded.push(c);
            }
            let part = std::str::from_utf8(&decoded)?;
            ensure!(part != "." && part != "..", "relative URI component");
            path.push(part);
        }
        ensure!(roots.len() < clipfiles::MAX_ENTRIES, "too many clipboard roots");
        ensure!(names.insert(path.file_name().context("empty root")?.to_owned()), "duplicate root name");
        roots.push(path);
    }
    ensure!(!roots.is_empty(), "empty file selection");
    Ok(roots)
}

fn format(roots: &[PathBuf], gnome: bool) -> Result<Arc<[u8]>> {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut out = if gnome { b"copy\n".to_vec() } else { Vec::new() };
    for path in roots {
        out.extend_from_slice(b"file://");
        for &c in path.as_os_str().as_bytes() {
            if c.is_ascii_alphanumeric() || b"-._~/+".contains(&c) { out.push(c); }
            else { out.extend_from_slice(&[b'%', HEX[(c >> 4) as usize], HEX[(c & 15) as usize]]); }
        }
        out.extend_from_slice(if gnome { b"\n" } else { b"\r\n" });
        ensure!(out.len() <= super::LIMIT, "formatted URI selection exceeds 1 MiB");
    }
    Ok(out.into())
}

fn private(path: &Path) -> Result<fs::Metadata> {
    let uid = unsafe { libc::geteuid() };
    let m = fs::symlink_metadata(path)?;
    ensure!(uid != 0 && m.is_dir() && m.uid() == uid && m.mode() & 0o7777 == 0o700, "not a private user directory");
    Ok(m)
}

fn configured_parent() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|v| PathBuf::from(v).join(".cache")))
}

fn base() -> Result<PathBuf> {
    let path = configured_parent().context("no user runtime or cache directory")?;
    ensure!(path.is_absolute() && fs::canonicalize(&path)? == path, "noncanonical staging parent");
    private(&path)?;
    Ok(path.join(PREFIX))
}

// Reserve the staging namespace even during the brief interval between a canceled
// fetch and its worker removing the directory. Resolve aliases off the X11 thread.
pub(super) fn from_staging(roots: &[PathBuf]) -> Result<bool> {
    let Some(parent) = configured_parent() else { return Ok(false) };
    let base = parent.join(PREFIX);
    if roots.iter().any(|p| p.starts_with(&base)) { return Ok(true); }
    let actual = match fs::canonicalize(base) {
        Ok(path) => path,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    for root in roots {
        let p = fs::canonicalize(root)?;
        if p.starts_with(&actual) || actual.starts_with(p) { return Ok(true); }
    }
    Ok(false)
}

fn open_dir(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path)
}

fn lock(file: &File, nonblocking: bool) -> io::Result<()> {
    let how = libc::LOCK_EX | if nonblocking { libc::LOCK_NB } else { 0 };
    if unsafe { libc::flock(file.as_raw_fd(), how) } != 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn same_dir(path: &Path, fd: &File) -> Result<bool> {
    let a = private(path)?;
    let b = fd.metadata()?;
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}

// A random-looking name alone is not proof that a directory was made by us.
fn marker(path: &Path, fd: &File) -> Result<PathBuf> {
    let m = fd.metadata()?;
    Ok(path.join(format!(".rc-owner-v1-{:x}-{:x}", m.dev(), m.ino())))
}

fn root_locked(create: bool) -> Result<Option<(PathBuf, File)>> {
    let base = base()?;
    if create {
        match DirBuilder::new().mode(0o700).create(&base) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    let fd = match open_dir(&base) {
        Ok(f) => f,
        Err(e) if !create && e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    lock(&fd, false)?;
    ensure!(same_dir(&base, &fd)?, "staging root replaced");
    Ok(Some((base, fd)))
}

// Holding the root lock excludes an in-progress mkdir + acquisition of the per-offer lock.
// Live workers in other processes keep their own directory locked until cleanup.
pub(super) fn cleanup_orphans() -> Result<()> {
    let mut to_remove = Vec::new();
    {
        let Some((root, _lock)) = root_locked(false)? else { return Ok(()) };
        for e in fs::read_dir(root)? {
            let e = e?;
            let n = e.file_name();
            let Some(id) = n.as_bytes().strip_prefix(b"offer-") else { continue };
            if id.len() != 32 || !id.iter().all(u8::is_ascii_hexdigit) || !e.file_type()?.is_dir() { continue; }
            let p = e.path();
            let fd = match open_dir(&p) {
                Ok(fd) => fd,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            match lock(&fd, true) {
                Ok(()) if same_dir(&p, &fd)? => {
                    match fs::symlink_metadata(marker(&p, &fd)?) {
                        Ok(m) if m.is_file() && m.nlink() == 1 && m.len() == 0 && m.uid() == unsafe { libc::geteuid() }
                            && m.mode() & 0o7777 == 0o600 => to_remove.push((p, fd)),
                        Ok(_) => {}
                        Err(e) if e.kind() == ErrorKind::NotFound => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                Ok(()) => bail!("orphan identity changed"),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    for (p, _fd) in to_remove {
        let _ = fs::remove_dir_all(p);
    }
    Ok(())
}

struct Stage { path: PathBuf, fd: File }
impl Stage {
    fn create(total: u64) -> Result<Self> {
        let (root, parent) = root_locked(true)?.context("missing staging root")?;
        let mut stat = std::mem::MaybeUninit::uninit();
        if unsafe { libc::fstatvfs(parent.as_raw_fd(), stat.as_mut_ptr()) } != 0 { return Err(io::Error::last_os_error().into()); }
        let stat = unsafe { stat.assume_init() };
        ensure!(u128::from(stat.f_bavail) * u128::from(stat.f_frsize) >= u128::from(total), "insufficient staging space");
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|e| anyhow::anyhow!("staging nonce: {e}"))?;
        let path = root.join(format!("offer-{:032x}", u128::from_be_bytes(random)));
        DirBuilder::new().mode(0o700).create(&path)?;
        let fd = open_dir(&path)?;
        let stage = Self { path, fd };
        ensure!(same_dir(&stage.path, &stage.fd)?, "staging identity changed");
        lock(&stage.fd, true)?;
        OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW)
            .open(marker(&stage.path, &stage.fd)?)?;
        Ok(stage)
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        let result = same_dir(&self.path, &self.fd).and_then(|same| {
            ensure!(same, "refusing to delete replaced staging directory");
            Ok(fs::remove_dir_all(&self.path)?)
        });
        if let Err(e) = result { crate::log!("File clipboard cleanup: {e:#}"); }
    }
}

#[derive(Clone)]
pub(super) struct Data {
    pub uri: Arc<[u8]>,
    pub gnome: Arc<[u8]>,
    pub path: PathBuf,
    pub ids: Arc<HashSet<(u64, u64)>>,
}

impl Data {
    // Run off the X event thread. Covers alternate names (including bind mounts), and
    // selections of an enclosing directory that would recursively re-export our stage.
    pub fn overlaps(&self, paths: &[PathBuf]) -> Result<bool> {
        for p in paths {
            if p.starts_with(&self.path) || self.path.starts_with(p) { return Ok(true); }
            for ancestor in p.ancestors() {
                let m = fs::metadata(ancestor)?;
                if self.ids.contains(&(m.dev(), m.ino())) { return Ok(true); }
            }
        }
        Ok(false)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Life { Active, Grace(Instant) }
pub(super) fn grace() -> Life { Life::Grace(Instant::now() + GRACE) }

struct Reservation(u64);
impl Drop for Reservation {
    fn drop(&mut self) { RESERVED.fetch_sub(self.0, Ordering::AcqRel); }
}
struct Worker;
impl Drop for Worker {
    fn drop(&mut self) { WORKERS.fetch_sub(1, Ordering::AcqRel); }
}

// Each live job has one thread, one bounded result, and a revocable lifetime.
// The hard slot/byte reservations include retired directories during grace.
pub(super) fn start(files: Arc<RemoteFiles>, mut life: watch::Receiver<Life>) -> Result<oneshot::Receiver<Result<Data>>> {
    let deadline = Instant::now() + Duration::from_secs(300);
    WORKERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < 8).then_some(n + 1))
        .map_err(|_| anyhow::anyhow!("too many active clipboard staging jobs"))?;
    let worker = Worker;
    RESERVED.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(files.total_bytes).filter(|n| *n <= LINUX_MAX_STAGING_BYTES))
        .map_err(|_| anyhow::anyhow!("clipboard staging exceeds 1 GiB"))?;
    let reservation = Reservation(files.total_bytes);
    let (tx, rx) = oneshot::channel();
    std::thread::Builder::new().name("x11-clipfiles".into()).spawn(move || {
        let (_worker, _reservation) = (worker, reservation);
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => { let _ = tx.send(Err(e.into())); return; }
        };
        rt.block_on(async move {
            let mut revoked = files.permit.subscribe_revoked();
            let snapshot = life.clone();
            let allowed = || files.permit.is_valid() && snapshot.has_changed().is_ok() && *snapshot.borrow() == Life::Active;
            let result = tokio::select! {
                biased;
                _ = life.changed() => return,
                r = tokio::time::timeout_at(deadline, materialize(&files, deadline, allowed, &mut revoked)) =>
                    r.context("clipboard fetch deadline").and_then(|r| r),
            };
            match result {
                Ok((stage, data)) if allowed() && Instant::now() < deadline => {
                    if tx.send(Ok(data)).is_err() { return; }
                    // Keep the private directory locked until receipt, retirement, or revocation.
                    loop {
                        if !files.permit.is_valid() || *revoked.borrow() { break; }
                        let grace_end = match *life.borrow() { Life::Active => None, Life::Grace(t) => Some(t) };
                        tokio::select! {
                            _ = revoked.changed() => break,
                            r = life.changed() => if r.is_err() { break; },
                            _ = async { match grace_end {
                                Some(t) => tokio::time::sleep_until(t).await,
                                None => std::future::pending::<()>().await,
                            }} => break,
                        }
                    }
                    drop(stage);
                }
                Ok(_) => { let _ = tx.send(Err(anyhow::anyhow!("clipboard offer retired"))); }
                Err(e) => { let _ = tx.send(Err(e)); }
            }
        });
    })?;
    Ok(rx)
}

async fn materialize(files: &RemoteFiles, deadline: Instant, allowed: impl Fn() -> bool,
    revoked: &mut watch::Receiver<bool>) -> Result<(Stage, Data)> {
    let check = || { ensure!(allowed() && Instant::now() < deadline, "clipboard offer retired"); Ok::<_, anyhow::Error>(()) };
    check()?;
    let total = files.total_bytes;
    let stage = tokio::task::spawn_blocking(move || Stage::create(total)).await??;
    let payload = stage.path.join("files");
    DirBuilder::new().mode(0o700).create(&payload)?;
    let mut dirs: Vec<_> = files.entries.iter().filter(|e| e.dir).collect();
    dirs.sort_by_key(|e| e.rel.bytes().filter(|b| *b == b'/').count());
    let mut ids = HashSet::new();
    let mut record = |m: fs::Metadata| { ids.insert((m.dev(), m.ino())); };
    record(stage.fd.metadata()?);
    record(fs::symlink_metadata(&payload)?);
    for e in dirs {
        check()?;
        let path = payload.join(&e.rel);
        DirBuilder::new().mode(0o700).create(&path)?;
        record(fs::symlink_metadata(path)?);
    }
    let mut remaining = files.total_bytes;
    let mut roots = Vec::new();
    for (i, e) in files.entries.iter().enumerate() {
        check()?;
        let path = payload.join(&e.rel);
        if !e.dir {
            let fd = OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&path)?;
            record(fd.metadata()?);
            clipfiles::fetch_file_linux(&files.source, i as u32, e, fd, &mut remaining, deadline, &allowed, revoked).await?;
        }
        if !e.rel.contains('/') { roots.push(path); }
    }
    check()?;
    ensure!(remaining == 0, "incomplete clipboard transfer");
    let data = Data { uri: format(&roots, false)?, gnome: format(&roots, true)?, path: stage.path.clone(), ids: Arc::new(ids) };
    Ok((stage, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_uris_roundtrip() {
        let roots = [PathBuf::from("/a+b/ 中#% "), PathBuf::from("/%2F")];
        let uri = "file:///a+b/%20%E4%B8%AD%23%25%20\r\nfile:///%252F\r\n";
        assert_eq!(&*format(&roots, false).unwrap(), uri.as_bytes());
        assert_eq!(parse(format!("# comment\r\n\r\n{uri}").as_bytes(), false).unwrap(), roots);
        let gnome = format(&roots, true).unwrap();
        assert_eq!(&*gnome, "copy\nfile:///a+b/%20%E4%B8%AD%23%25%20\nfile:///%252F\n".as_bytes());
        assert_eq!(parse(&gnome, true).unwrap(), roots);
        assert_eq!(parse(b"FILE://LoCaLhOsT/a", false).unwrap(), [PathBuf::from("/a")]);
        assert_eq!(
            parse(b"file:///home/user/Q&A/$100.txt", false).unwrap(),
            [PathBuf::from("/home/user/Q&A/$100.txt")]
        );
    }
    #[test]
    fn reject_unsafe_file_uris_and_cut() {
        for bad in ["file://user@localhost/x", "file://localhost:22/x", "smb://localhost/x", "file://host/x",
            "file:a", "file:///a?b", "file:///a#b", "file:///a b", "file:///a|b", "file:///a\tb", "file:///x%",
            "file:///a/{bad}", "file:///a/[bad]",
            "file:///%zz", "file:///%00", "file:///a%2Fb", "file:///./x", "file:///%2e%2e/a",
            "file:///", "file:///%FF", "file:///a\nfile:///b/a", "# none\n"] {
            assert!(parse(bad.as_bytes(), false).is_err(), "{bad}");
        }
        assert!(parse(b"cut\nfile:///a", true).is_err());
        assert!(parse(b"copy\n#comment\nfile:///a", true).is_err());
    }
}
