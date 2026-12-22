use super::*;
use std::{
    fs::{File, Metadata},
    io, path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(windows)]
use std::{fs::{self, OpenOptions}, os::windows::{fs::{MetadataExt, OpenOptionsExt}, io::AsRawHandle}};
#[cfg(windows)]
use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};
#[cfg(unix)]
use std::{ffi::{CStr, CString}, os::unix::{ffi::OsStrExt, fs::MetadataExt, io::{AsRawFd, FromRawFd}}};

pub(crate) fn default_dir(home: &Path, configured: Option<&str>, create: bool) -> Result<PathBuf> {
    if let Some(dir) = configured {
        let path = Path::new(dir);
        if Dir::open(path, false).is_ok() {
            return Ok(path.to_owned());
        }
        crate::log!("file save directory unavailable; using default");
    }
    let downloads = if cfg!(all(target_os = "linux", not(feature = "desktop"))) {
        home.to_owned()
    } else {
        home.join("Downloads")
    };
    let dest = downloads.join("RemoteControl");
    if create {
        Dir::open(&downloads, true)?;
        Dir::open(&dest, true)?;
    }
    Ok(dest)
}

#[cfg(windows)]
pub(crate) fn public_download_dir() -> Result<PathBuf> {
    let public = PathBuf::from(std::env::var_os("PUBLIC").context("missing Public folder")?);
    let dest = public.join("Downloads").join("RemoteControl");
    Dir::open(&dest, true)?;
    Ok(dest)
}

pub(super) fn validate(name: &str) -> Result<()> {
    let stem = name.split('.').next().unwrap().trim_end().to_ascii_uppercase();
    ensure!(!name.is_empty() && !name.ends_with([' ', '.']) && !name.to_ascii_lowercase().ends_with(".rcpart")
        && !name.to_ascii_lowercase().starts_with(".rc-offers-")
        && !name.contains(['/', '\\', ':', '"', '<', '>', '|', '?', '*']) && !name.chars().any(char::is_control)
        && !matches!(stem.as_str(), "CON" | "CONIN$" | "CONOUT$" | "AUX" | "NUL" | "PRN")
        && !["COM", "LPT"].iter().any(|p| stem.strip_prefix(p).is_some_and(|n| matches!(n,
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))),
        "invalid or reserved file name");
    Ok(())
}

pub(super) fn resolve(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = root.to_owned();
    for name in path_parts(relative)? {
        validate(name)?;
        path.push(name);
    }
    Ok(path)
}

pub(super) fn modified(meta: &Metadata) -> Result<i64> {
    Ok(meta.modified()?.duration_since(UNIX_EPOCH)?.as_millis().try_into()?)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Identity {
    key: (u64, u64),
    pub len: u64,
    pub time: SystemTime,
}

#[cfg(windows)]
fn handle(file: &File) -> HANDLE { HANDLE(file.as_raw_handle()) }

pub(super) fn identity(file: &File) -> Result<Identity> {
    let m = file.metadata()?;
    ensure!(m.is_file(), "not a regular file");
    #[cfg(windows)]
    let key = {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(handle(file), &mut info) }?;
        ensure!(info.nNumberOfLinks == 1 && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
            "linked files cannot be transferred");
        (info.dwVolumeSerialNumber as u64, (info.nFileIndexHigh as u64) << 32 | info.nFileIndexLow as u64)
    };
    #[cfg(unix)]
    let key = {
        ensure!(m.nlink() == 1, "linked files cannot be transferred");
        (m.dev(), m.ino())
    };
    Ok(Identity { key, len: m.len(), time: m.modified()? })
}

// Pin every Windows ancestor against rename. Unix operations use the resolved parent descriptor.
#[derive(Debug)]
pub(super) struct Dir {
    pub path: PathBuf,
    #[cfg(windows)]
    _guard: Vec<File>,
    #[cfg(unix)]
    fd: File,
}

#[cfg(unix)]
fn checked(n: libc::c_int) -> io::Result<libc::c_int> {
    if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n) }
}

#[cfg(unix)]
fn open_at(fd: &File, name: &CStr, flags: i32) -> io::Result<File> {
    let fd = checked(unsafe { libc::openat(fd.as_raw_fd(), name.as_ptr(),
        flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK, 0o600i32) })?;
    Ok(unsafe { File::from_raw_fd(fd) })
}

// Pin the final component without opening a device/FIFO or following a link.
#[cfg(linux_desktop)]
pub(crate) fn clip_child(parent: &File, name: &str) -> Result<File> {
    validate(name)?;
    Ok(open_at(parent, &CString::new(name)?, libc::O_PATH)?)
}

#[cfg(linux_desktop)]
pub(crate) fn clip_parent(path: &Path) -> Result<File> {
    Ok(Dir::open(path, false)?.fd)
}

// Only for a live, pinned fd: procfs reopens that inode, never the source pathname.
#[cfg(linux_desktop)]
pub(crate) fn clip_fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

impl Dir {
    pub fn open(path: &Path, create: bool) -> Result<Self> {
        ensure!(path.is_absolute(), "directory must be absolute");
        let mut parts = path.components().peekable();
        #[cfg(windows)]
        let mut out = {
            use std::path::Prefix;
            let Some(Component::Prefix(prefix)) = parts.next() else { bail!("expected local drive") };
            ensure!(matches!(prefix.kind(), Prefix::Disk(_)), "only local drives are supported");
            Self { path: PathBuf::from(prefix.as_os_str()), _guard: vec![] }
        };
        #[cfg(unix)]
        let mut out = Self { path: PathBuf::new(), fd: File::open("/")? };
        ensure!(parts.next() == Some(Component::RootDir), "absolute directory required");
        out.path.push(std::path::MAIN_SEPARATOR_STR);
        while let Some(part) = parts.next() {
            let Component::Normal(name) = part else { bail!("non-canonical directory") };
            out.path.push(name);
            #[cfg(windows)]
            {
                let open = || OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES.0)
                    .share_mode(FILE_SHARE_READ.0)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
                    .open(&out.path);
                let f = match open() {
                    Err(e) if create && parts.peek().is_none() && e.kind() == io::ErrorKind::NotFound => {
                        if let Err(e) = fs::create_dir(&out.path) && e.kind() != io::ErrorKind::AlreadyExists { return Err(e.into()); }
                        open()?
                    }
                    other => other?,
                };
                let meta = f.metadata()?;
                ensure!(meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0, "unsafe directory");
                out._guard.push(f);
            }
            #[cfg(unix)]
            {
                let name = CString::new(name.as_bytes())?;
                out.fd = match open_at(&out.fd, &name, libc::O_DIRECTORY) {
                    Err(e) if create && parts.peek().is_none() && e.kind() == io::ErrorKind::NotFound => {
                        if let Err(e) = checked(unsafe { libc::mkdirat(out.fd.as_raw_fd(), name.as_ptr(), 0o700) })
                            && e.kind() != io::ErrorKind::AlreadyExists { return Err(e.into()); }
                        open_at(&out.fd, &name, libc::O_DIRECTORY)?
                    }
                    other => other?,
                };
            }
        }
        Ok(out)
    }

    pub fn parent(path: &Path) -> Result<(Self, &str)> {
        let name = path.file_name().and_then(|n| n.to_str()).context("invalid file name")?;
        validate(name)?;
        Ok((Self::open(path.parent().context("no parent")?, false)?, name))
    }

    pub fn free(&self) -> Result<u64> {
        #[cfg(windows)]
        {
            let mut free = 0;
            unsafe { GetDiskFreeSpaceExW(&windows::core::HSTRING::from(self.path.as_os_str()), Some(&mut free), None, None) }?;
            Ok(free)
        }
        #[cfg(unix)]
        {
            let mut stats = std::mem::MaybeUninit::uninit();
            checked(unsafe { libc::fstatvfs(self.fd.as_raw_fd(), stats.as_mut_ptr()) })?;
            let stats = unsafe { stats.assume_init() };
            Ok((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
        }
    }

    fn open_file(&self, name: &str, create: bool, rename: bool) -> io::Result<File> {
        #[cfg(windows)]
        {
            let access = 0x8000_0000 | if create { 0x4000_0000 } else { 0 }
                | if rename { DELETE.0 } else { 0 };
            OpenOptions::new().access_mode(access).write(create).create_new(create)
                .share_mode(FILE_SHARE_READ.0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(self.path.join(name))
        }
        #[cfg(unix)]
        {
            let _ = rename;
            open_at(&self.fd, &CString::new(name)?, if create { libc::O_CREAT | libc::O_EXCL | libc::O_RDWR } else { libc::O_RDONLY })
        }
    }

    pub fn source(path: &Path) -> Result<(File, Identity)> {
        let (dir, name) = Self::parent(path)?;
        let file = dir.open_file(name, false, false)?;
        let stamp = identity(&file)?;
        Ok((file, stamp))
    }

    #[cfg(any(feature = "desktop", test))]
    pub fn entries(&self) -> Result<(Vec<(String, bool, u64)>, usize)> {
        let mut entries = vec![];
        let mut seen = 0;
        let mut add = |name: String, meta: Metadata| {
            if validate(&name).is_err() || !(meta.is_file() || meta.is_dir()) { return; }
            #[cfg(windows)]
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 { return; }
            entries.push((name, meta.is_dir(), if meta.is_dir() { 0 } else { meta.len() }));
        };
        #[cfg(windows)]
        for item in fs::read_dir(&self.path)? {
            seen += 1;
            let Ok(item) = item else { continue };
            if let (Ok(name), Ok(meta)) = (item.file_name().into_string(), item.metadata()) { add(name, meta); }
        }
        #[cfg(unix)]
        {
            let dup = checked(unsafe { libc::dup(self.fd.as_raw_fd()) })?;
            let cursor = unsafe { libc::fdopendir(dup) };
            if cursor.is_null() {
                let err = io::Error::last_os_error();
                unsafe { libc::close(dup) };
                return Err(err.into());
            }
            while let Some(item) = unsafe { libc::readdir(cursor).as_ref() } {
                let name = unsafe { CStr::from_ptr(item.d_name.as_ptr()) };
                if matches!(name.to_bytes(), b"." | b"..") { continue; }
                seen += 1;
                if let Ok(n) = name.to_str()
                    && let Ok(file) = open_at(&self.fd, name, libc::O_RDONLY)
                    && let Ok(meta) = file.metadata() { add(n.to_owned(), meta); }
            }
            unsafe { libc::closedir(cursor) };
        }
        let skipped = seen - entries.len();
        Ok((entries, skipped))
    }

    fn publish(&self, from: &str, file: &File, to: &str) -> io::Result<()> {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let _ = from;
            let wide: Vec<u16> = self.path.join(to).as_os_str().encode_wide().collect();
            let size = size_of::<FILE_RENAME_INFO>() + wide.len() * 2;
            let mut buf = vec![0u64; size.div_ceil(8)];
            unsafe {
                let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
                (*info).FileNameLength = (wide.len() * 2) as u32;
                std::ptr::copy_nonoverlapping(wide.as_ptr(), (*info).FileName.as_mut_ptr(), wide.len());
                SetFileInformationByHandle(handle(file), FileRenameInfo, info.cast(), size as u32)
                    .map_err(|err| io::Error::from_raw_os_error(err.code().0 & 0xffff))?;
            }
        }
        #[cfg(unix)]
        {
            let fd = self.fd.as_raw_fd();
            let (a, b) = (CString::new(from)?, CString::new(to)?);
            let now = open_at(&self.fd, &a, libc::O_RDONLY)?.metadata()?;
            let expected = file.metadata()?;
            if (now.dev(), now.ino()) != (expected.dev(), expected.ino()) {
                return Err(io::Error::other("source changed"));
            }
            let move_exclusive = |from: &CStr, to: &CStr| {
                #[cfg(target_os = "linux")]
                let rc = unsafe { libc::renameat2(fd, from.as_ptr(), fd, to.as_ptr(), libc::RENAME_NOREPLACE) };
                #[cfg(target_os = "macos")]
                let rc = unsafe { libc::renameatx_np(fd, from.as_ptr(), fd, to.as_ptr(), libc::RENAME_EXCL) };
                checked(rc)
            };
            move_exclusive(&a, &b)?;
            let moved = open_at(&self.fd, &b, libc::O_RDONLY)?.metadata()?;
            if (moved.dev(), moved.ino()) != (expected.dev(), expected.ino()) {
                move_exclusive(&b, &a).map_err(|e| io::Error::other(format!("source changed, unable to restore {to}: {e}")))?;
                return Err(io::Error::other("source changed during publish"));
            }
        }
        Ok(())
    }

    fn discard_temp(&self, _name: &str, file: &File) -> Result<()> {
        #[cfg(windows)]
        unsafe {
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            SetFileInformationByHandle(handle(file), FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(), size_of::<FILE_DISPOSITION_INFO>() as u32)?;
        }
        #[cfg(unix)]
        {
            let temp = CString::new(_name)?;
            let now = open_at(&self.fd, &temp, libc::O_RDONLY)?;
            ensure!(identity(&now)?.key == identity(file)?.key, "temporary file was replaced");
            checked(unsafe { libc::unlinkat(self.fd.as_raw_fd(), temp.as_ptr(), 0) })?;
        }
        Ok(())
    }
}

pub(super) struct Part {
    dir: Dir,
    target: String,
    temp: String,
    pub file: File,
}

impl Part {
    pub fn create(path: &Path, len: u64) -> Result<Self> {
        let (dir, name) = Dir::parent(path)?;
        ensure!(dir.free()? >= len, "not enough disk space");
        let temp = format!(".{:032x}.rcpart", nonce()?);
        let file = dir.open_file(&temp, true, true)?;
        Ok(Self { dir, target: name.into(), temp, file })
    }

    pub fn sync(&self, len: u64) -> Result<()> {
        ensure!(identity(&self.file)?.len == len, "incomplete file");
        self.file.sync_all()?;
        Ok(())
    }

    pub fn publish(&mut self) -> Result<PathBuf> {
        let path = Path::new(&self.target);
        let stem = path.file_stem().unwrap().to_str().unwrap();
        let ext = &self.target[stem.len()..];
        for n in 0..10000 {
            let name = if n == 0 { self.target.clone() } else { format!("{stem} ({n}){ext}") };
            match self.dir.publish(&self.temp, &self.file, &name) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                res => res?,
            }
            self.temp.clear();
            return Ok(self.dir.path.join(name));
        }
        bail!("too many file name collisions")
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if self.temp.is_empty() { return; }
        if let Err(e) = self.dir.discard_temp(&self.temp, &self.file) {
            crate::log!("file transfer: partial cleanup failed: {e}");
        }
    }
}

#[cfg(test)]
#[test]
fn failed_finish_keeps_partial_for_retry() -> Result<()> {
    let base = std::env::temp_dir();
    #[cfg(unix)]
    let base = base.canonicalize()?;
    let path = base.join(format!("rc-retry-{:032x}", nonce()?));
    let mut part = Part::create(&path, 3)?;
    part.file.write_all(b"ab")?;
    assert!(part.sync(3).is_err());
    assert_eq!(part.file.metadata()?.len(), 2);
    part.file.write_all(b"c")?;
    part.sync(3)?;
    assert_eq!(part.publish()?, path);
    drop(part);
    assert_eq!(std::fs::read(&path)?, b"abc");
    std::fs::remove_file(path)?;
    Ok(())
}

#[cfg(test)]
#[test]
fn entries_count_rejected_names_without_listing_them() -> Result<()> {
    use std::fs;
    let root = std::env::temp_dir().join(format!("rc-scan-{:032x}", nonce()?));
    fs::create_dir(&root)?;
    #[cfg(unix)]
    let root = root.canonicalize()?;
    fs::write(root.join("ok.txt"), b"ok")?;
    fs::write(root.join("unfinished.rcpart"), b"x")?;
    let (entries, skipped) = Dir::open(&root, false)?.entries()?;
    assert_eq!(entries, [("ok.txt".to_owned(), false, 2)]);
    assert_eq!(skipped, 1);
    fs::remove_dir_all(root)?;
    Ok(())
}

#[cfg(test)]
#[test]
fn competing_name_cannot_be_overwritten_by_publish_or_rollback() -> Result<()> {
    use std::fs;
    let base = std::env::temp_dir().join(format!("rc-rename-{:032x}", nonce()?));
    fs::create_dir(&base)?;
    #[cfg(unix)]
    let base = base.canonicalize()?;
    let dir = Dir::open(&base, false)?;
    fs::write(base.join("original"), b"old")?;
    fs::write(base.join("copy"), b"new")?;
    let old = dir.open_file("original", false, true)?;
    let new = dir.open_file("copy", false, true)?;
    #[cfg(windows)]
    assert!(fs::rename(base.join("original"), base.join("racer")).is_err());
    dir.publish("original", &old, ".backup.rcpart")?;
    fs::write(base.join("original"), b"third")?;
    assert!(dir.publish("copy", &new, "original").is_err());
    assert!(dir.publish(".backup.rcpart", &old, "original").is_err());
    drop((old, new, dir));
    assert_eq!(fs::read(base.join("original"))?, b"third");
    assert_eq!(fs::read(base.join(".backup.rcpart"))?, b"old");
    assert_eq!(fs::read(base.join("copy"))?, b"new");
    fs::remove_dir_all(base)?;
    Ok(())
}
