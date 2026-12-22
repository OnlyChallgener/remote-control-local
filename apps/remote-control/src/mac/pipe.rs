//! Preserve the per-user macOS temporary socket location.

use std::path::PathBuf;

pub(super) fn socket_path(base: &str) -> anyhow::Result<PathBuf> {
    // `$TMPDIR` is per user (`/var/folders/…/T/`); sun_path holds 104 bytes.
    let dir = std::env::temp_dir();
    let p = dir.join(format!("{base}.sock"));
    Ok(if p.as_os_str().len() < 100 {
        p
    } else {
        PathBuf::from(format!("/tmp/{base}-{}.sock", unsafe { libc::getuid() }))
    })
}
