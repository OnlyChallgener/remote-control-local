//! The systemd service and a logged-in user must not share IPC endpoints.

use std::{
    env, fs, io,
    mem::size_of,
    os::{fd::AsRawFd, unix::{fs::MetadataExt, net::UnixStream}},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

pub(crate) fn runtime_dir() -> Result<PathBuf> {
    let system = env::var_os("RUNTIME_DIRECTORY").map(PathBuf::from);
    let user = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    private_dir(system.as_deref(), user.as_deref())
}

fn private_dir(system: Option<&Path>, user: Option<&Path>) -> Result<PathBuf> {
    let dir = system.or(user).context("set XDG_RUNTIME_DIR or supply a systemd RuntimeDirectory (0700)")?;
    ensure!(dir.is_absolute() && dir != Path::new("/tmp") && env::split_paths(dir).count() == 1,
            "IPC requires one absolute private runtime directory");
    let meta = fs::symlink_metadata(dir).with_context(|| format!("inspect runtime dir {}", dir.display()))?;
    ensure!(meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o7777 == 0o700,
            "runtime directory {} must be owned by this user and mode 0700", dir.display());
    let dir = dir.canonicalize()?;
    if system.is_some() && let Some(user) = user {
        let user = user.canonicalize().unwrap_or_else(|_| user.to_owned());
        ensure!(dir != user, "RUNTIME_DIRECTORY must be separate from XDG_RUNTIME_DIR");
    }
    Ok(dir)
}

pub(super) fn socket_path(base: &str) -> Result<PathBuf> {
    let path = runtime_dir()?.join(format!("{base}.sock"));
    ensure!(path.as_os_str().len() < 108, "IPC socket path exceeds the Linux limit: {}", path.display());
    Ok(path)
}

/// Check both the server before writing a request and the client before dispatch.
pub(super) fn verify_peer(stream: &UnixStream) -> Result<()> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED,
                         std::ptr::from_mut(&mut cred).cast(), &mut len)
    };
    if rc != 0 {
        return Err(io::Error::last_os_error()).context("IPC peer credentials");
    }
    ensure!(len as usize == size_of::<libc::ucred>() && cred.uid == unsafe { libc::geteuid() },
            "IPC peer belongs to a different user");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe::bind;
    use std::{os::unix::fs::{DirBuilderExt, PermissionsExt, symlink}, time::SystemTime};

    #[test]
    fn private_runtime_and_socket_lifecycle() -> Result<()> {
        let nonce = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_nanos();
        let dir = env::temp_dir().join(format!("rc-{}-{nonce}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let user = dir.join("user");
        let service = dir.join("service");
        for path in [&user, &service] {
            fs::DirBuilder::new().mode(0o700).create(path)?;
        }
        assert_eq!(private_dir(None, Some(&user))?, user.canonicalize()?);
        assert_eq!(private_dir(Some(&service), Some(&user))?, service.canonicalize()?);
        assert!(private_dir(Some(&user), Some(&user)).is_err());
        assert!(private_dir(None, None).is_err());
        fs::set_permissions(&service, fs::Permissions::from_mode(0o755))?;
        assert!(private_dir(Some(&service), Some(&user)).is_err());
        symlink(&user, dir.join("alias"))?;
        assert!(private_dir(None, Some(&dir.join("alias"))).is_err());

        let path = user.join("node.sock");
        fs::write(&path, b"keep")?;
        assert!(bind(&path).is_err());
        assert_eq!(fs::read(&path)?, b"keep");
        fs::remove_file(&path)?;
        let listener = bind(&path)?;
        assert_eq!(fs::metadata(&path)?.mode() & 0o777, 0o600);
        let client = UnixStream::connect(&path)?;
        let (server, _) = listener.accept()?;
        verify_peer(&server)?;
        verify_peer(&client)?;
        assert!(bind(&path).is_err());
        drop(listener);
        let _rebound = bind(&path)?;
        fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
