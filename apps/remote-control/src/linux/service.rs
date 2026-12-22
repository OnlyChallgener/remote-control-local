//! Linux keeps persistent user data separate from the runtime sockets.
//! A systemd service can supply its own StateDirectory and RuntimeDirectory.

use std::{env, path::{Path, PathBuf}, sync::OnceLock};

use anyhow::{Result, ensure};

/// Run before starting worker threads or creating device state.
pub fn init() -> Result<()> {
    // State and log files may contain private data, including the device key.
    unsafe { libc::umask(0o077) };
    if let Some(dir) = env::var_os("STATE_DIRECTORY") {
        ensure!(env::split_paths(&dir).count() == 1 && Path::new(&dir).is_absolute(),
                "STATE_DIRECTORY must name a single absolute directory");
    }
    ensure!(home_dir().is_absolute(), "a home directory or STATE_DIRECTORY is required");
    Ok(())
}

pub fn home_dir() -> PathBuf {
    env::home_dir().filter(|p| p.is_absolute() && p.is_dir())
        .or_else(|| env::var_os("STATE_DIRECTORY").map(PathBuf::from))
        .unwrap_or_default()
}

pub fn user_data_dir() -> PathBuf {
    if let Some(dir) = env::var_os("STATE_DIRECTORY") {
        return PathBuf::from(dir);
    }
    env::var_os("XDG_DATA_HOME").map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home_dir().join(".local/share"))
        .join("remote-control")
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

/// Write to stdout; the foreground terminal or journald owns the log.
pub fn write_log_line(_line: &str) -> bool {
    false
}
