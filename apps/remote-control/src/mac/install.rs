//! macOS: the program's own path and start at login. There is no system
//! service: the lobby is the host, and "start with the computer" (the
//! settings' 开机自启) is a per-user LaunchAgent that starts it hidden in the
//! menu bar at login and starts it again if it ever crashes (not after 退出).
//! It keeps running while the screen is locked, so the Mac stays reachable;
//! before the first login (FileVault) nothing of the user's runs at all.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use iroh::EndpointId;

pub fn live_exe() -> std::io::Result<PathBuf> {
    std::env::current_exe()
}

pub fn service_exe() -> Option<PathBuf> {
    None
}

pub fn service_data_dir() -> Option<PathBuf> {
    None
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// No service on the Mac.
pub fn service_running() -> Option<bool> {
    None
}

const AGENT_LABEL: &str = "com.remote-control.lobby";

fn agent_plist() -> PathBuf {
    crate::macsys::home_dir().join("Library/LaunchAgents").join(format!("{AGENT_LABEL}.plist"))
}

/// Start the lobby (hidden, in the menu bar) at login, or not.
pub fn set_auto_start(auto: bool) -> Result<()> {
    set_autostart(&live_exe()?, auto)
}

pub fn can_control_service() -> bool {
    false
}

pub fn start_service() -> Result<()> {
    bail!("the background service is Windows only")
}

pub fn stop_service_now() -> Result<()> {
    Ok(())
}

pub fn restart_service() -> Result<()> {
    bail!("the background service is Windows only")
}

pub fn set_autostart(exe: &Path, on: bool) -> Result<()> {
    set_autostart_at(&agent_plist(), exe, on)
}

fn set_autostart_at(plist: &Path, exe: &Path, on: bool) -> Result<()> {
    use std::io::ErrorKind;

    if !on {
        return match std::fs::remove_file(plist) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("remove {}", plist.display())),
        };
    }
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>lobby</string>
        <string>--hidden</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ThrottleInterval</key>
    <integer>10</integer>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#,
        esc(&exe.to_string_lossy())
    );
    match std::fs::read(plist) {
        Ok(existing) if existing == body.as_bytes() => return Ok(()),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("read {}", plist.display())),
    }
    if let Some(dir) = plist.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    std::fs::write(plist, body).with_context(|| format!("write {}", plist.display()))
}

/// Whether the lobby starts at login.
#[allow(dead_code)]
pub fn auto_start_enabled() -> bool {
    agent_plist().exists()
}

pub fn report_to_lobby(_user_key: Option<&Path>) -> Result<()> {
    Ok(())
}

pub fn install(_allow: &[EndpointId], _user_key: Option<&Path>, _lobby: Option<u32>) -> Result<()> {
    bail!(
        "the background service is Windows only; on a Mac, `remote-control set boot on` (or the lobby's settings) starts the lobby at login"
    )
}

pub fn uninstall(_user_key: Option<&Path>, _lobby: Option<u32>) -> Result<()> {
    Ok(())
}

pub fn status() -> Result<()> {
    println!("service: not available on macOS (the lobby hosts; start at login: {})", if auto_start_enabled() { "on" } else { "off" });
    Ok(())
}

pub fn current_process_is_system() -> bool {
    false
}

pub fn process_image_path(_pid: u32) -> Option<PathBuf> {
    None
}

pub fn service_pid() -> Option<u32> {
    None
}

pub fn spawn_in_active_console_user(_exe: &Path) -> Result<u32> {
    bail!("the background service is Windows only")
}

pub fn stop_service_and_wait_exit() -> Result<Option<u32>> {
    Ok(None)
}

pub fn start_service_fresh() -> Result<u32> {
    bail!("the background service is Windows only")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    #[test]
    fn launch_agent_tracks_exe_without_rewriting_unchanged_plist() -> Result<()> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!("rc-autostart-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir)?;
        let plist = dir.join("LaunchAgents").join("lobby.plist");
        let exe = Path::new("/Apps/A&B");
        set_autostart_at(&plist, exe, true)?;
        let original = fs::read_to_string(&plist)?;
        assert!(original.contains("<string>com.remote-control.lobby</string>"));
        assert!(original.contains("<string>/Apps/A&amp;B</string>"));
        assert!(original.contains("<string>lobby</string>"));
        assert!(original.contains("<string>--hidden</string>"));

        // An old timestamp makes a rewrite detectable even on a coarse filesystem clock.
        fs::File::options()
            .write(true)
            .open(&plist)?
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000))?;
        let before = fs::metadata(&plist)?.modified()?;
        set_autostart_at(&plist, exe, true)?;
        assert_eq!(fs::metadata(&plist)?.modified()?, before);

        set_autostart_at(&plist, Path::new("/Apps/Moved"), true)?;
        assert_eq!(
            fs::read_to_string(&plist)?,
            original.replace("/Apps/A&amp;B", "/Apps/Moved")
        );
        set_autostart_at(&plist, exe, false)?;
        assert!(!plist.try_exists()?);
        set_autostart_at(&plist, exe, false)?;

        // Binary or corrupted plists are overwritten; OS read/remove errors still propagate.
        fs::write(&plist, [0xff])?;
        set_autostart_at(&plist, exe, true)?;
        assert_eq!(fs::read_to_string(&plist)?, original);
        assert!(set_autostart_at(&dir, exe, true).is_err());
        assert!(set_autostart_at(&dir, exe, false).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
