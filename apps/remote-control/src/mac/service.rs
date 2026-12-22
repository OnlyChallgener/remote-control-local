//! macOS: where the device key, device list, settings and logs live
//! (`~/Library/Application Support/remote-control`), and log redirection.
//! There is no system service on the Mac yet: the lobby (or `remote-control
//! host` started by a LaunchAgent) is the host. Ctrl+Alt+Del has no meaning here.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use anyhow::{Result, bail};

use crate::log;

pub const SERVICE_NAME: &str = "remote-control";

/// `~/Library/Application Support/remote-control`: the device key and
/// everything next to it.
pub fn user_data_dir() -> PathBuf {
    crate::macsys::home_dir().join("Library").join("Application Support").join("remote-control")
}

pub fn old_install_dir() -> PathBuf {
    user_data_dir()
}

pub fn old_data_dir() -> PathBuf {
    user_data_dir()
}

static KEY: OnceLock<PathBuf> = OnceLock::new();

pub fn set_key(key: Option<PathBuf>) -> &'static Path {
    KEY.get_or_init(|| key.unwrap_or_else(|| user_data_dir().join("device.key")))
}

pub fn key_path() -> PathBuf {
    set_key(None).to_path_buf()
}

pub fn data_dir() -> PathBuf {
    key_path().parent().map_or_else(user_data_dir, Path::to_path_buf)
}

/// Sends stdout and stderr to `<data dir>/<name>.log`; keeps one older file.
pub fn redirect_output(name: &str) -> Result<()> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{name}.log"));
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 4 << 20) {
        let _ = std::fs::rename(&path, dir.join(format!("{name}.old.log")));
    }
    redirect_to(&path)?;
    log!("==== {name} started, pid {}", std::process::id());
    Ok(())
}

static LOG_FILE: Mutex<Option<File>> = Mutex::new(None);

pub fn write_log_line(line: &str) -> bool {
    let Ok(mut guard) = LOG_FILE.lock() else {
        return false;
    };
    let Some(f) = guard.as_mut() else {
        return false;
    };
    let _ = writeln!(f, "{line}");
    let _ = f.flush();
    true
}

/// Sends stdout and stderr to the end of `path` and logs there.
pub fn redirect_to(path: &Path) -> Result<()> {
    let f = OpenOptions::new().create(true).append(true).open(path)?;
    if let Ok(cloned) = f.try_clone()
        && let Ok(mut guard) = LOG_FILE.lock()
    {
        *guard = Some(cloned);
    }
    unsafe {
        libc::dup2(f.as_raw_fd(), 1);
        libc::dup2(f.as_raw_fd(), 2);
    }
    Ok(())
}

pub fn request_sas() -> Result<()> {
    bail!("Ctrl+Alt+Del has no meaning on a Mac")
}

pub fn run(_key: Option<PathBuf>) -> Result<()> {
    bail!("the background service is Windows only; on a Mac use the lobby's start-at-login option")
}

pub fn allow_com_from_user() -> Result<()> {
    Ok(())
}
