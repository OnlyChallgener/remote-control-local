//! Virtual XInput gamepad host (ViGEmBus) and physical gamepad viewer (`gilrs`).
//!
//! Host side (`GamepadHost`): lazily connects to ViGEmBus on first active
//! `GamepadState`, reconciles up to 4 virtual `Xbox360Wired` controllers against
//! `active_mask`, forwards rumble notifications back over the control channel
//! (throttled to ~30 Hz, with `(0, 0)` sent immediately), and unplugs all
//! controllers on `release_all()` / `Drop`.
//!
//! Viewer side (`GamepadViewer`): polls local physical gamepads via `gilrs` at
//! ~125 Hz only while the viewer window is focused, normalizes axes/triggers
//! with a ±5% stick deadzone, sends change-triggered `Msg::GamepadState`
//! snapshots (0 traffic when idle), and plays incoming `Msg::GamepadRumble`
//! feedback via force-feedback effects.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use gilrs::ff::{BaseEffect, BaseEffectType, Effect, EffectBuilder, Replay, Repeat, Ticks};
use gilrs::{Axis, Button, GamepadId, Gilrs};
use tokio::sync::mpsc;
use vigem_client::{Client, TargetId, XButtons, XGamepad, Xbox360Wired};

use crate::log;
use crate::proto::{
    GDRIVER_NOT_INSTALLED, GP_A, GP_B, GP_BACK, GP_DPAD_DOWN, GP_DPAD_LEFT, GP_DPAD_RIGHT,
    GP_DPAD_UP, GP_GUIDE, GP_LB, GP_LTHUMB, GP_RB, GP_RTHUMB, GP_START, GP_X, GP_Y, GamepadState,
    MAX_GAMEPAD_SLOTS, Msg,
};
use crate::view::CtrlTx;

/// Official ViGEmBus GitHub repository.
pub const VIGEMBUS_REPO_URL: &str = "https://github.com/nefarius/ViGEmBus";

/// Official ViGEmBus v1.22.0 installer from Nefarius GitHub releases.
pub const VIGEMBUS_INSTALLER_URL: &str =
    "https://github.com/nefarius/ViGEmBus/releases/download/v1.22.0/ViGEmBus_1.22.0_x64_x86_arm64.exe";

/// Symmetric stick deadzone (±5%).
pub const STICK_DEADZONE: f32 = 0.05;

/// Minimum interval for strength changes while the motors are running (~30 Hz).
const RUMBLE_THROTTLE: Duration = Duration::from_millis(33);

/// Viewer gamepad polling interval (~125 Hz) while focused with a connected gamepad.
const POLL_INTERVAL: Duration = Duration::from_millis(8);

/// Slow backoff interval when unfocused or no physical gamepad is connected.
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(500);

enum ViewerCmd {
    Rumble(u8, u8, u8),
    Stop,
}

/// Brief grace before unplugging virtual controllers on focus loss while sibling
/// display windows exist, absorbing cross-process focus transitions.
const SIBLING_UNFOCUS_GRACE: Duration = Duration::from_millis(80);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusDecision {
    Forward { force_resync: bool },
    Hold,
    Release,
    Idle,
}

#[derive(Default)]
struct FocusGate {
    active: bool,
    lost_since: Option<Instant>,
    last_epoch: u64,
}

impl FocusGate {
    fn step(
        &mut self,
        focused: bool,
        host_ready: bool,
        has_siblings: bool,
        resync_epoch: u64,
        now: Instant,
    ) -> FocusDecision {
        if focused && host_ready {
            self.lost_since = None;
            let force_resync = self.active && resync_epoch != self.last_epoch;
            self.last_epoch = resync_epoch;
            self.active = true;
            return FocusDecision::Forward { force_resync };
        }
        if !self.active {
            self.lost_since = None;
            self.last_epoch = resync_epoch;
            return FocusDecision::Idle;
        }
        if !host_ready || !has_siblings {
            self.active = false;
            self.lost_since = None;
            self.last_epoch = resync_epoch;
            return FocusDecision::Release;
        }
        let since = *self.lost_since.get_or_insert(now);
        if now.duration_since(since) >= SIBLING_UNFOCUS_GRACE {
            self.active = false;
            self.lost_since = None;
            self.last_epoch = resync_epoch;
            FocusDecision::Release
        } else {
            FocusDecision::Hold
        }
    }
}

/// Windows `CREATE_NO_WINDOW` process creation flag.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Guards against concurrent ViGEmBus driver install/uninstall operations.
static DRIVER_INSTALLING: AtomicBool = AtomicBool::new(false);

/// Last error reported by `install_driver()` or `uninstall_driver()`.
static LAST_DRIVER_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Returns `true` if a ViGEmBus installation or uninstallation is currently running.
pub fn is_driver_installing() -> bool {
    DRIVER_INSTALLING.load(Ordering::Acquire)
}

/// Returns the last driver install/uninstall error, if any.
pub fn last_driver_error() -> Option<String> {
    LAST_DRIVER_ERROR.lock().ok().and_then(|g| g.clone())
}

fn set_last_driver_error(err: Option<String>) {
    if let Ok(mut g) = LAST_DRIVER_ERROR.lock() {
        *g = err;
    }
}

/// Probes whether the ViGEmBus kernel driver is installed and reachable.
pub fn driver_installed() -> bool {
    Client::connect().is_ok()
}

struct InstallGuard;

impl Drop for InstallGuard {
    fn drop(&mut self) {
        DRIVER_INSTALLING.store(false, Ordering::Release);
    }
}

/// Downloads and silently installs the official ViGEmBus driver.
///
/// Idempotent: returns `Ok(())` immediately if ViGEmBus is already installed.
/// When running elevated (e.g. as a Windows service or Administrator), runs the
/// installer silently with `/qn /norestart`. Otherwise invokes `ShellExecuteW`
/// with the `runas` verb to prompt UAC and waits for the driver to appear.
pub async fn install_driver() -> Result<()> {
    if driver_installed() {
        set_last_driver_error(None);
        log!("gamepad: ViGEmBus driver is already installed");
        return Ok(());
    }
    if DRIVER_INSTALLING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        bail!("ViGEmBus driver operation is already in progress");
    }
    let _guard = InstallGuard;
    set_last_driver_error(None);
    let res = install_driver_inner().await;
    if let Err(ref e) = res {
        set_last_driver_error(Some(format!("{e:#}")));
    }
    res
}

fn build_installer_http_client(no_proxy: bool) -> Result<reqwest::Client> {
    let tls = rc_relay::tls::ca()
        .client_config(iroh_relay::tls::default_provider())
        .context("TLS setup for ViGEmBus download")?;
    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .user_agent(format!("remote-control/{}", crate::update::APP_VERSION))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120));
    if no_proxy {
        builder = builder.no_proxy();
    }
    builder.build().context("build HTTP client")
}

async fn download_installer(client: &reqwest::Client) -> Result<bytes::Bytes> {
    let resp = client
        .get(VIGEMBUS_INSTALLER_URL)
        .send()
        .await
        .context("download ViGEmBus installer")?
        .error_for_status()
        .context("ViGEmBus download HTTP error")?;
    let bytes = resp.bytes().await.context("read ViGEmBus installer body")?;
    if bytes.is_empty() {
        bail!("downloaded ViGEmBus installer is empty");
    }
    Ok(bytes)
}

async fn install_driver_inner() -> Result<()> {
    let http = build_installer_http_client(false)?;
    log!("gamepad: downloading ViGEmBus installer from {VIGEMBUS_INSTALLER_URL}");
    let bytes = match download_installer(&http).await {
        Ok(b) => b,
        Err(err) => {
            log!("gamepad: ViGEmBus download via system proxy failed ({err:#}), retrying direct");
            let direct = build_installer_http_client(true)?;
            download_installer(&direct).await?
        }
    };

    let exe_path: PathBuf = std::env::temp_dir().join(format!(
        "ViGEmBus_1.22.0_x64_x86_arm64_{}.exe",
        std::process::id()
    ));
    tokio::task::spawn_blocking({
        let exe_path = exe_path.clone();
        move || std::fs::write(&exe_path, &bytes).context("write ViGEmBus installer to temp dir")
    })
    .await
    .context("write installer task panicked")??;

    let elevated = crate::vdisplay_driver::is_elevated();
    let run_res = tokio::task::spawn_blocking({
        let exe_path = exe_path.clone();
        move || -> Result<()> {
            if elevated {
                log!("gamepad: running ViGEmBus installer silently (/qn /norestart)");
                let status = std::process::Command::new(&exe_path)
                    .args(["/qn", "/norestart"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .status()
                    .context("launch ViGEmBus installer")?;
                let code = status.code().unwrap_or(-1);
                // 0 = success, 3010 = success (reboot recommended)
                if code != 0 && code != 3010 {
                    bail!("ViGEmBus installer exited with code {code}");
                }
            } else {
                log!("gamepad: launching ViGEmBus installer via ShellExecuteW (runas)");
                launch_elevated_cmd(&exe_path.to_string_lossy(), "/qn /norestart")?;
            }

            let wait_secs = if elevated { 10 } else { 30 };
            let deadline = Instant::now() + Duration::from_secs(wait_secs);
            while Instant::now() < deadline {
                if driver_installed() {
                    log!("gamepad: ViGEmBus driver installed and ready");
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            bail!("ViGEmBus installer finished but driver is not responding yet")
        }
    })
    .await
    .context("ViGEmBus install task panicked")?;

    let _ = std::fs::remove_file(&exe_path);
    run_res
}

/// Uninstalls the ViGEmBus driver using its registered Windows Uninstall entry.
///
/// Idempotent: returns `Ok(())` immediately if ViGEmBus is not installed.
pub async fn uninstall_driver() -> Result<()> {
    if !driver_installed() {
        set_last_driver_error(None);
        log!("gamepad: ViGEmBus driver is not installed");
        return Ok(());
    }
    if DRIVER_INSTALLING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        bail!("ViGEmBus driver operation is already in progress");
    }
    let _guard = InstallGuard;
    set_last_driver_error(None);

    let elevated = crate::vdisplay_driver::is_elevated();
    let res = tokio::task::spawn_blocking(move || -> Result<()> {
        let (raw, quiet) = find_vigembus_uninstall_string().ok_or_else(|| {
            anyhow!(
                "{}",
                crate::i18n::tr(
                    "未在系统卸载列表中找到 ViGEmBus，请通过「系统设置 → 应用」手动卸载",
                    "ViGEmBus uninstall entry was not found; please uninstall it from Windows Settings → Apps",
                )
            )
        })?;
        let (exe, args) = parse_uninstall_command(&raw, quiet)
            .ok_or_else(|| anyhow!("unrecognized ViGEmBus uninstall command: {raw}"))?;

        if elevated {
            log!("gamepad: uninstalling ViGEmBus silently ({exe} {args})");
            let status = std::process::Command::new(&exe)
                .raw_arg(&args)
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .context("launch ViGEmBus uninstaller")?;
            let code = status.code().unwrap_or(-1);
            if code != 0 && code != 3010 {
                bail!("ViGEmBus uninstaller exited with code {code}");
            }
        } else {
            log!("gamepad: launching ViGEmBus uninstaller via ShellExecuteW (runas)");
            launch_elevated_cmd(&exe, &args)?;
        }

        let wait_secs = if elevated { 15 } else { 30 };
        let deadline = Instant::now() + Duration::from_secs(wait_secs);
        while Instant::now() < deadline {
            if !driver_installed() {
                log!("gamepad: ViGEmBus driver uninstalled");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        bail!(
            "{}",
            crate::i18n::tr(
                "ViGEmBus 卸载程序已结束，但驱动仍在运行（可能需要重启电脑）",
                "ViGEmBus uninstaller finished, but the driver is still active (a reboot may be required)",
            )
        )
    })
    .await
    .context("ViGEmBus uninstall task panicked")?;

    if let Err(ref e) = res {
        set_last_driver_error(Some(format!("{e:#}")));
    }
    res
}

fn find_vigembus_uninstall_string() -> Option<(String, bool)> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::PCWSTR;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn read_reg_string(hkey: HKEY, name: &str) -> Option<String> {
        let wname = wide(name);
        let mut kind = REG_VALUE_TYPE::default();
        let mut len: u32 = 0;
        let status = unsafe {
            RegQueryValueExW(hkey, PCWSTR(wname.as_ptr()), None, Some(&mut kind), None, Some(&mut len))
        };
        if status.is_err() || len == 0 || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
            return None;
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        let mut out_len = (buf.len() * 2) as u32;
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(wname.as_ptr()),
                None,
                Some(&mut kind),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut out_len),
            )
        };
        if status.is_err() {
            return None;
        }
        let n = (out_len as usize) / 2;
        let slice = &buf[..n.min(buf.len())];
        let trimmed = slice.iter().position(|&c| c == 0).map_or(slice, |i| &slice[..i]);
        let s = String::from_utf16_lossy(trimmed).trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    const ROOTS: [&str; 2] = [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ];
    for root_path in ROOTS {
        let wroot = wide(root_path);
        let mut root_key = HKEY::default();
        if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(wroot.as_ptr()), Some(0), KEY_READ, &mut root_key) }.is_err() {
            continue;
        }
        let mut idx = 0u32;
        let mut name_buf = [0u16; 256];
        loop {
            let mut name_len = name_buf.len() as u32;
            let enum_res = unsafe {
                RegEnumKeyExW(
                    root_key,
                    idx,
                    Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if enum_res.is_err() {
                break;
            }
            idx += 1;
            let mut sub_key = HKEY::default();
            let sub_open = unsafe {
                RegOpenKeyExW(root_key, PCWSTR(name_buf.as_ptr()), Some(0), KEY_READ, &mut sub_key)
            };
            if sub_open.is_err() {
                continue;
            }
            let matched = read_reg_string(sub_key, "DisplayName")
                .is_some_and(|dn| dn.to_ascii_lowercase().contains("vigembus"));
            let found = if matched {
                read_reg_string(sub_key, "QuietUninstallString")
                    .map(|s| (s, true))
                    .or_else(|| read_reg_string(sub_key, "UninstallString").map(|s| (s, false)))
            } else {
                None
            };
            unsafe {
                let _ = RegCloseKey(sub_key);
            }
            if found.is_some() {
                unsafe {
                    let _ = RegCloseKey(root_key);
                }
                return found;
            }
        }
        unsafe {
            let _ = RegCloseKey(root_key);
        }
    }
    None
}

/// Parses a Windows registry `UninstallString` / `QuietUninstallString` into `(exe, args)`
/// suitable for silent unattended uninstallation.
fn parse_uninstall_command(raw: &str, quiet: bool) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("msiexec") {
        let start = trimmed.find('{')?;
        let end = trimmed[start..].find('}')? + start + 1;
        let guid = &trimmed[start..end];
        return Some(("msiexec.exe".into(), format!("/x {guid} /qn /norestart")));
    }

    let (exe, rest) = if let Some(after_quote) = trimmed.strip_prefix('"') {
        let end_quote = after_quote.find('"')?;
        (&after_quote[..end_quote], after_quote[end_quote + 1..].trim())
    } else if let Some(pos) = lower.find(".exe") {
        let end = pos + 4;
        (&trimmed[..end], trimmed[end..].trim())
    } else {
        match trimmed.split_once(char::is_whitespace) {
            Some((e, r)) => (e, r.trim()),
            None => (trimmed, ""),
        }
    };
    if exe.is_empty() {
        return None;
    }

    let rest_lower = rest.to_ascii_lowercase();
    let already_quiet = quiet
        || rest_lower.contains("/qn")
        || rest_lower.contains("/quiet")
        || rest_lower.contains("/silent")
        || rest_lower.split_whitespace().any(|t| t == "/s");
    let args = if already_quiet {
        rest.to_string()
    } else if rest.is_empty() {
        "/uninstall /qn /norestart".to_string()
    } else {
        format!("{rest} /qn /norestart")
    };
    Some((exe.to_string(), args))
}

fn launch_elevated_cmd(exe: &str, params: &str) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_HIDE};
    use windows::core::PCWSTR;

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    let verb = wide(OsStr::new("runas"));
    let file = wide(OsStr::new(exe));
    let wparams = wide(OsStr::new(params));
    let r = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(wparams.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    if (r.0 as isize) <= 32 {
        return Err(anyhow!(
            "ShellExecuteW(runas) failed ({})",
            r.0 as isize
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Axis / trigger / button normalization helpers
// ---------------------------------------------------------------------------

/// Normalizes a stick axis in `[-1.0, 1.0]` to XInput `i16` (`-32768..=32767`)
/// with a symmetric ±5% deadzone and smooth rescaling outside the deadzone.
pub fn normalize_axis(raw: f32) -> i16 {
    if !raw.is_finite() {
        return 0;
    }
    let clamped = raw.clamp(-1.0, 1.0);
    let abs = clamped.abs();
    if abs < STICK_DEADZONE {
        return 0;
    }
    let scaled = ((abs - STICK_DEADZONE) / (1.0 - STICK_DEADZONE)).clamp(0.0, 1.0);
    let signed = scaled.copysign(clamped);
    if signed >= 0.0 {
        (signed * 32767.0).round().clamp(0.0, 32767.0) as i16
    } else {
        (signed * 32768.0).round().clamp(-32768.0, 0.0) as i16
    }
}

/// Normalizes a trigger value in `[0.0, 1.0]` to XInput `u8` (`0..=255`).
pub fn normalize_trigger(raw: f32) -> u8 {
    if !raw.is_finite() {
        return 0;
    }
    (raw.clamp(0.0, 1.0) * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Maps a single `gilrs::Button` to its XInput `GP_*` bitmask bit (or `0` if unmapped).
pub fn map_button_bit(btn: Button) -> u16 {
    match btn {
        Button::DPadUp => GP_DPAD_UP,
        Button::DPadDown => GP_DPAD_DOWN,
        Button::DPadLeft => GP_DPAD_LEFT,
        Button::DPadRight => GP_DPAD_RIGHT,
        Button::Start => GP_START,
        Button::Select => GP_BACK,
        Button::LeftThumb => GP_LTHUMB,
        Button::RightThumb => GP_RTHUMB,
        Button::LeftTrigger => GP_LB,
        Button::RightTrigger => GP_RB,
        Button::Mode => GP_GUIDE,
        Button::South => GP_A,
        Button::East => GP_B,
        Button::West => GP_X,
        Button::North => GP_Y,
        _ => 0,
    }
}

/// Builds an XInput `GP_*` button bitmask from an iterator of pressed `gilrs::Button`s.
pub fn buttons_from_iter(buttons: impl IntoIterator<Item = Button>) -> u16 {
    buttons.into_iter().fold(0u16, |mask, b| mask | map_button_bit(b))
}

const MAPPED_BUTTONS: [Button; 15] = [
    Button::DPadUp,
    Button::DPadDown,
    Button::DPadLeft,
    Button::DPadRight,
    Button::Start,
    Button::Select,
    Button::LeftThumb,
    Button::RightThumb,
    Button::LeftTrigger,
    Button::RightTrigger,
    Button::Mode,
    Button::South,
    Button::East,
    Button::West,
    Button::North,
];

// ---------------------------------------------------------------------------
// Host-side virtual gamepad manager (ViGEmBus)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RumbleGate {
    last_sent: Option<((u8, u8), Instant)>,
}

impl RumbleGate {
    fn should_send(&mut self, motors: (u8, u8), now: Instant) -> bool {
        if let Some((last, sent_at)) = self.last_sent {
            if last == motors {
                return false;
            }
            // Preserve both edges of a pulse. XInput may send the start only once.
            if last != (0, 0) && motors != (0, 0) && now.duration_since(sent_at) < RUMBLE_THROTTLE {
                return false;
            }
        }
        self.last_sent = Some((motors, now));
        true
    }
}

struct VirtualSlot {
    target: Xbox360Wired<Arc<Client>>,
    notif_thread: Option<std::thread::JoinHandle<()>>,
}

impl VirtualSlot {
    fn unplug_and_join(mut self) {
        let _ = self.target.update(&XGamepad::default());
        let _ = self.target.unplug();
        drop(self.target);
        if let Some(handle) = self.notif_thread.take() {
            let _ = handle.join();
        }
    }
}

/// Manages up to 4 virtual Xbox 360 controllers via ViGEmBus on the host.
pub struct GamepadHost {
    client: Option<Arc<Client>>,
    slots: [Option<VirtualSlot>; MAX_GAMEPAD_SLOTS],
    rumble_tx: mpsc::UnboundedSender<Msg>,
    driver_missing_notified: bool,
}

impl GamepadHost {
    /// Creates a new idle `GamepadHost`. Does NOT connect to ViGEmBus until the
    /// first active `GamepadState` arrives.
    pub fn new(rumble_tx: mpsc::UnboundedSender<Msg>) -> Self {
        Self {
            client: None,
            slots: [None, None, None, None],
            rumble_tx,
            driver_missing_notified: false,
        }
    }

    /// Resets the one-shot missing-driver notification flag (e.g. after a
    /// driver installation completes).
    pub fn reset_driver_notice(&mut self) {
        self.driver_missing_notified = false;
    }

    /// Returns how many virtual controller slots are currently plugged in.
    #[cfg(test)]
    pub fn active_slot_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// Reconciles active slots and applies a `GamepadState` snapshot.
    pub fn apply(&mut self, state: GamepadState) {
        let active_mask = state.active_mask & 0x0F;

        // If no slots are active, never lazily connect to ViGEmBus; just unplug
        // any previously active slots.
        if active_mask == 0 {
            self.reconcile_unplug_only(0);
            return;
        }

        if self.client.is_none() {
            match Client::connect() {
                Ok(c) => {
                    log!("gamepad: connected to ViGEmBus driver");
                    self.client = Some(Arc::new(c));
                    self.driver_missing_notified = false;
                }
                Err(e) => {
                    if !self.driver_missing_notified {
                        self.driver_missing_notified = true;
                        log!("gamepad: ViGEmBus driver unavailable: {e:?}");
                        let _ = self.rumble_tx.send(Msg::GamepadDriverStatus {
                            status: GDRIVER_NOT_INSTALLED,
                            error: format!("ViGEmBus driver not installed ({e:?})"),
                        });
                    }
                    return;
                }
            }
        }

        // First unplug any slots cleared in `active_mask`.
        self.reconcile_unplug_only(active_mask);

        // Plug in any newly active slots.
        let Some(client) = self.client.clone() else {
            return;
        };
        for slot_idx in 0..MAX_GAMEPAD_SLOTS {
            let want = (active_mask & (1u8 << slot_idx)) != 0;
            if want && self.slots[slot_idx].is_none() {
                match Self::plug_slot(&client, slot_idx as u8, self.rumble_tx.clone()) {
                    Ok(vslot) => {
                        log!("gamepad: plugged in virtual Xbox 360 controller slot {slot_idx}");
                        self.slots[slot_idx] = Some(vslot);
                    }
                    Err(e) => {
                        log!("gamepad: failed to plug in slot {slot_idx}: {e:#}");
                    }
                }
            }
        }

        // Update the target slot state.
        let idx = state.slot as usize;
        if idx < MAX_GAMEPAD_SLOTS
            && let Some(vslot) = self.slots[idx].as_mut()
        {
            let report = XGamepad {
                buttons: XButtons(state.buttons),
                left_trigger: state.lt,
                right_trigger: state.rt,
                thumb_lx: state.lx,
                thumb_ly: state.ly,
                thumb_rx: state.rx,
                thumb_ry: state.ry,
            };
            if let Err(e) = vslot.target.update(&report) {
                log!("gamepad: slot {idx} update failed: {e:?}");
            }
        }
    }

    fn reconcile_unplug_only(&mut self, active_mask: u8) {
        for slot_idx in 0..MAX_GAMEPAD_SLOTS {
            let want = (active_mask & (1u8 << slot_idx)) != 0;
            if !want && let Some(vslot) = self.slots[slot_idx].take() {
                log!("gamepad: unplugging virtual Xbox 360 controller slot {slot_idx}");
                vslot.unplug_and_join();
            }
        }
    }

    fn plug_slot(
        client: &Arc<Client>,
        slot: u8,
        rumble_tx: mpsc::UnboundedSender<Msg>,
    ) -> Result<VirtualSlot> {
        let mut target = Xbox360Wired::new(client.clone(), TargetId::XBOX360_WIRED);
        target
            .plugin()
            .map_err(|e| anyhow!("ViGEm plugin failed: {e:?}"))?;
        target
            .wait_ready()
            .map_err(|e| anyhow!("ViGEm wait_ready failed: {e:?}"))?;

        let notif_thread = match target.request_notification() {
            Ok(req) => {
                let mut gate = RumbleGate::default();
                Some(req.spawn_thread(move |_reqn, notif| {
                    let motors = (notif.large_motor, notif.small_motor);
                    if !gate.should_send(motors, Instant::now()) {
                        return;
                    }
                    let _ = rumble_tx.send(Msg::GamepadRumble {
                        slot,
                        large_motor: notif.large_motor,
                        small_motor: notif.small_motor,
                    });
                }))
            }
            Err(e) => {
                log!("gamepad: slot {slot} rumble notification unavailable: {e:?}");
                None
            }
        };

        Ok(VirtualSlot {
            target,
            notif_thread,
        })
    }

    /// Zeroes out and unplugs all virtual controllers.
    pub fn release_all(&mut self) {
        for slot_idx in 0..MAX_GAMEPAD_SLOTS {
            if let Some(vslot) = self.slots[slot_idx].take() {
                log!("gamepad: releasing virtual Xbox 360 controller slot {slot_idx}");
                vslot.unplug_and_join();
            }
        }
    }
}

impl Drop for GamepadHost {
    fn drop(&mut self) {
        self.release_all();
    }
}

// ---------------------------------------------------------------------------
// Viewer-side physical gamepad poller (`gilrs`)
// ---------------------------------------------------------------------------

/// Polls physical gamepads on the viewer and forwards changes as `Msg::GamepadState`.
pub struct GamepadViewer {
    stop: Arc<AtomicBool>,
    rumble_tx: std::sync::mpsc::Sender<ViewerCmd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl GamepadViewer {
    /// Starts the background gamepad polling thread (~125 Hz, active only while `focused` and `host_ready` are true).
    #[cfg(not(windows))]
    pub fn start(ctrl_tx: CtrlTx, focused: Arc<AtomicBool>, host_ready: Arc<AtomicBool>) -> Self {
        Self::start_with_focus(ctrl_tx, host_ready, move || crate::window::gamepad_focus_state(&focused))
    }

    /// The polling thread must not resolve its own unbound thread-local primary.
    pub fn start_with_window(
        ctrl_tx: CtrlTx, focused: Arc<AtomicBool>, host_ready: Arc<AtomicBool>,
        window: crate::window::ViewerWindowHandle,
    ) -> Self {
        Self::start_with_focus(ctrl_tx, host_ready, Self::window_focus(window, focused))
    }

    fn window_focus(
        window: crate::window::ViewerWindowHandle, focused: Arc<AtomicBool>,
    ) -> impl Fn() -> (bool, bool, u64) {
        move || window.with(|| crate::window::gamepad_focus_state(&focused))
    }

    fn start_with_focus(
        ctrl_tx: CtrlTx,
        host_ready: Arc<AtomicBool>,
        focus: impl Fn() -> (bool, bool, u64) + Send + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (rumble_tx, rumble_rx) = std::sync::mpsc::channel::<ViewerCmd>();
        let stop_bg = stop.clone();

        let thread = std::thread::Builder::new()
            .name("gamepad-poll".into())
            .spawn(crate::session_log::worker(move || {
                Self::poll_loop(ctrl_tx, focus, host_ready, stop_bg, rumble_rx);
            }))
            .inspect_err(|e| log!("gamepad-viewer: cannot start poll thread ({e}); forwarding disabled"))
            .ok();

        Self {
            stop,
            rumble_tx,
            thread,
        }
    }

    /// Forwards an incoming `Msg::GamepadRumble` from the host to the local physical gamepad.
    pub fn rumble(&self, slot: u8, large_motor: u8, small_motor: u8) {
        let _ = self.rumble_tx.send(ViewerCmd::Rumble(slot, large_motor, small_motor));
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.rumble_tx.send(ViewerCmd::Stop);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }

    fn poll_loop(
        ctrl_tx: CtrlTx,
        focus: impl Fn() -> (bool, bool, u64),
        host_ready: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        rumble_rx: std::sync::mpsc::Receiver<ViewerCmd>,
    ) {
        let mut gilrs = match Gilrs::new() {
            Ok(g) => g,
            Err(e) => {
                log!("gamepad-viewer: gilrs init failed ({e}); physical gamepad forwarding disabled");
                return;
            }
        };

        let mut slots: [Option<GamepadId>; MAX_GAMEPAD_SLOTS] = [None; MAX_GAMEPAD_SLOTS];
        let mut last_sent: [Option<GamepadState>; MAX_GAMEPAD_SLOTS] = [None; MAX_GAMEPAD_SLOTS];
        let mut active_effects: [Option<Effect>; MAX_GAMEPAD_SLOTS] = [None, None, None, None];
        let mut connected_ids: Vec<GamepadId> = Vec::with_capacity(MAX_GAMEPAD_SLOTS);
        let mut pending_rumble: Option<(u8, u8, u8)> = None;
        let mut sent_any_active = false;
        let mut focus_gate = FocusGate::default();

        let wait_next = |dur: Duration, pending: &mut Option<(u8, u8, u8)>| {
            if let Ok(ViewerCmd::Rumble(slot, large, small)) = rumble_rx.recv_timeout(dur) {
                *pending = Some((slot, large, small));
            }
        };

        while !stop.load(Ordering::Acquire) {
            // Drain all pending gilrs events to keep internal state fresh.
            while gilrs.next_event().is_some() {}

            // 1. Remove disconnected gamepads from slots.
            for slot_idx in 0..MAX_GAMEPAD_SLOTS {
                if let Some(gid) = slots[slot_idx]
                    && !gilrs.gamepad(gid).is_connected()
                {
                    log!("gamepad-viewer: slot {slot_idx} disconnected");
                    slots[slot_idx] = None;
                    last_sent[slot_idx] = None;
                    active_effects[slot_idx] = None;
                }
            }

            // 2. Assign newly connected gamepads to free slots (reusing buffer).
            connected_ids.clear();
            connected_ids.extend(
                gilrs
                    .gamepads()
                    .filter(|(_, gp)| gp.is_connected())
                    .map(|(id, _)| id),
            );
            for &gid in &connected_ids {
                if slots.contains(&Some(gid)) {
                    continue;
                }
                if let Some(free_idx) = slots.iter().position(|s| s.is_none()) {
                    let name = gilrs.gamepad(gid).name().to_string();
                    log!("gamepad-viewer: assigned '{name}' to slot {free_idx}");
                    slots[free_idx] = Some(gid);
                }
            }

            let mut active_mask = 0u8;
            for (i, s) in slots.iter().enumerate() {
                if s.is_some() {
                    active_mask |= 1u8 << i;
                }
            }

            // Back off cleanly when no gamepad is connected (skip focus/detached queries).
            if active_mask == 0 && !sent_any_active {
                pending_rumble = None;
                while let Ok(cmd) = rumble_rx.try_recv() {
                    if matches!(cmd, ViewerCmd::Stop) {
                        break;
                    }
                }
                wait_next(IDLE_POLL_INTERVAL, &mut pending_rumble);
                continue;
            }

            let (is_focused, has_siblings, resync_epoch) = focus();
            let decision = focus_gate.step(
                is_focused,
                host_ready.load(Ordering::Acquire),
                has_siblings,
                resync_epoch,
                Instant::now(),
            );
            let allow_rumble = matches!(decision, FocusDecision::Forward { .. });

            // 3. Process incoming rumble commands.
            let mut apply_rumble = |slot: u8, large_motor: u8, small_motor: u8| {
                let idx = slot as usize;
                if idx >= MAX_GAMEPAD_SLOTS {
                    return;
                }
                // Stop previous effect on this slot.
                active_effects[idx] = None;
                if !allow_rumble || (large_motor == 0 && small_motor == 0) {
                    return;
                }
                if let Some(gid) = slots[idx]
                    && gilrs.gamepad(gid).is_ff_supported()
                {
                    active_effects[idx] = start_rumble_effect(&mut gilrs, gid, large_motor, small_motor);
                }
            };
            if let Some((slot, large_motor, small_motor)) = pending_rumble.take() {
                apply_rumble(slot, large_motor, small_motor);
            }
            while let Ok(cmd) = rumble_rx.try_recv() {
                match cmd {
                    ViewerCmd::Rumble(slot, large_motor, small_motor) => {
                        apply_rumble(slot, large_motor, small_motor);
                    }
                    ViewerCmd::Stop => break,
                }
            }

            // 4. Gate forwarding on window-group focus and host gamepad capability.
            match decision {
                FocusDecision::Release => {
                    for eff in &mut active_effects {
                        *eff = None;
                    }
                    if sent_any_active {
                        let _ = ctrl_tx.send(Msg::GamepadState(GamepadState::default()));
                        last_sent = [None; MAX_GAMEPAD_SLOTS];
                        sent_any_active = false;
                    }
                    wait_next(IDLE_POLL_INTERVAL, &mut pending_rumble);
                    continue;
                }
                FocusDecision::Idle => {
                    wait_next(IDLE_POLL_INTERVAL, &mut pending_rumble);
                    continue;
                }
                FocusDecision::Hold => {
                    wait_next(POLL_INTERVAL, &mut pending_rumble);
                    continue;
                }
                FocusDecision::Forward { force_resync } => {
                    if force_resync {
                        last_sent = [None; MAX_GAMEPAD_SLOTS];
                    }
                }
            }

            // 5. Emit change-triggered state snapshots.
            if active_mask == 0 {
                if sent_any_active {
                    let _ = ctrl_tx.send(Msg::GamepadState(GamepadState::default()));
                    last_sent = [None; MAX_GAMEPAD_SLOTS];
                    sent_any_active = false;
                }
                wait_next(IDLE_POLL_INTERVAL, &mut pending_rumble);
            } else {
                for slot_idx in 0..MAX_GAMEPAD_SLOTS {
                    let Some(gid) = slots[slot_idx] else {
                        continue;
                    };
                    let state = read_gamepad_state(&gilrs.gamepad(gid), slot_idx as u8, active_mask);
                    if last_sent[slot_idx] != Some(state) {
                        let _ = ctrl_tx.send(Msg::GamepadState(state));
                        last_sent[slot_idx] = Some(state);
                        sent_any_active = true;
                    }
                }
                wait_next(POLL_INTERVAL, &mut pending_rumble);
            }
        }

        // Clean shutdown: stop rumble and clear any active virtual controllers on host.
        drop(active_effects);
        if sent_any_active {
            let _ = ctrl_tx.send(Msg::GamepadState(GamepadState::default()));
        }
    }
}

impl Drop for GamepadViewer {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn read_gamepad_state(gp: &gilrs::Gamepad<'_>, slot: u8, active_mask: u8) -> GamepadState {
    let buttons = buttons_from_iter(
        MAPPED_BUTTONS
            .iter()
            .copied()
            .filter(|&b| gp.is_pressed(b)),
    );

    let lt_raw = gp
        .button_data(Button::LeftTrigger2)
        .map(|d| d.value())
        .filter(|&v| v > 0.0)
        .unwrap_or_else(|| {
            let z = gp.value(Axis::LeftZ);
            if z > 0.0 { z } else { 0.0 }
        });
    let rt_raw = gp
        .button_data(Button::RightTrigger2)
        .map(|d| d.value())
        .filter(|&v| v > 0.0)
        .unwrap_or_else(|| {
            let z = gp.value(Axis::RightZ);
            if z > 0.0 { z } else { 0.0 }
        });

    GamepadState {
        slot,
        active_mask,
        buttons,
        lt: normalize_trigger(lt_raw),
        rt: normalize_trigger(rt_raw),
        lx: normalize_axis(gp.value(Axis::LeftStickX)),
        ly: normalize_axis(gp.value(Axis::LeftStickY)),
        rx: normalize_axis(gp.value(Axis::RightStickX)),
        ry: normalize_axis(gp.value(Axis::RightStickY)),
    }
}

fn start_rumble_effect(
    gilrs: &mut Gilrs,
    gid: GamepadId,
    large_motor: u8,
    small_motor: u8,
) -> Option<Effect> {
    let duration = Ticks::from_ms(1000);
    let mut builder = EffectBuilder::new();
    if large_motor > 0 {
        builder.add_effect(BaseEffect {
            kind: BaseEffectType::Strong {
                magnitude: u16::from(large_motor) * 257,
            },
            scheduling: Replay {
                play_for: duration,
                ..Default::default()
            },
            envelope: Default::default(),
        });
    }
    if small_motor > 0 {
        builder.add_effect(BaseEffect {
            kind: BaseEffectType::Weak {
                magnitude: u16::from(small_motor) * 257,
            },
            scheduling: Replay {
                play_for: duration,
                ..Default::default()
            },
            envelope: Default::default(),
        });
    }
    let effect = builder
        .repeat(Repeat::For(duration))
        .gamepads(&[gid])
        .finish(gilrs)
        .ok()?;
    let _ = effect.play();
    Some(effect)
}

// ---------------------------------------------------------------------------
// Unit & live host smoke tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_deadzone_and_normalization() {
        // Inside ±5% deadzone -> 0
        assert_eq!(normalize_axis(0.0), 0);
        assert_eq!(normalize_axis(0.049), 0);
        assert_eq!(normalize_axis(-0.049), 0);
        assert_eq!(normalize_axis(f32::NAN), 0);
        assert_eq!(normalize_axis(f32::INFINITY), 0);

        // Full deflection -> XInput extremes
        assert_eq!(normalize_axis(1.0), 32767);
        assert_eq!(normalize_axis(1.5), 32767);
        assert_eq!(normalize_axis(-1.0), -32768);
        assert_eq!(normalize_axis(-1.5), -32768);

        // Midpoint outside deadzone (~0.525 -> ~0.5 scaled -> ~16384)
        let mid_pos = normalize_axis(0.525);
        assert!((16000..=16800).contains(&mid_pos), "mid_pos={mid_pos}");
        let mid_neg = normalize_axis(-0.525);
        assert!((-16800..=-16000).contains(&mid_neg), "mid_neg={mid_neg}");
    }

    #[test]
    fn trigger_normalization() {
        assert_eq!(normalize_trigger(0.0), 0);
        assert_eq!(normalize_trigger(-0.5), 0);
        assert_eq!(normalize_trigger(f32::NAN), 0);
        assert_eq!(normalize_trigger(0.5), 128);
        assert_eq!(normalize_trigger(1.0), 255);
        assert_eq!(normalize_trigger(1.5), 255);
    }

    #[test]
    fn button_bitmask_mapping() {
        assert_eq!(map_button_bit(Button::DPadUp), GP_DPAD_UP);
        assert_eq!(map_button_bit(Button::DPadDown), GP_DPAD_DOWN);
        assert_eq!(map_button_bit(Button::DPadLeft), GP_DPAD_LEFT);
        assert_eq!(map_button_bit(Button::DPadRight), GP_DPAD_RIGHT);
        assert_eq!(map_button_bit(Button::Start), GP_START);
        assert_eq!(map_button_bit(Button::Select), GP_BACK);
        assert_eq!(map_button_bit(Button::LeftThumb), GP_LTHUMB);
        assert_eq!(map_button_bit(Button::RightThumb), GP_RTHUMB);
        assert_eq!(map_button_bit(Button::LeftTrigger), GP_LB);
        assert_eq!(map_button_bit(Button::RightTrigger), GP_RB);
        assert_eq!(map_button_bit(Button::Mode), GP_GUIDE);
        assert_eq!(map_button_bit(Button::South), GP_A);
        assert_eq!(map_button_bit(Button::East), GP_B);
        assert_eq!(map_button_bit(Button::West), GP_X);
        assert_eq!(map_button_bit(Button::North), GP_Y);
        assert_eq!(map_button_bit(Button::Unknown), 0);

        let combo = buttons_from_iter([
            Button::South,
            Button::RightTrigger,
            Button::DPadUp,
            Button::Start,
        ]);
        assert_eq!(combo, GP_A | GP_RB | GP_DPAD_UP | GP_START);
    }

    #[test]
    fn rumble_gate_preserves_start_and_stop_but_throttles_strength_changes() {
        let mut gate = RumbleGate::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(gate.should_send((0, 0), at(0))); // Initial ViGEm notification.
        assert!(gate.should_send((195, 97), at(1)));
        assert!(!gate.should_send((195, 97), at(2)));
        assert!(!gate.should_send((110, 45), at(3)));
        assert!(gate.should_send((0, 0), at(4)));
        assert!(!gate.should_send((0, 0), at(5)));
        assert!(gate.should_send((195, 97), at(6)));
        assert!(!gate.should_send((110, 45), at(38)));
        assert!(gate.should_send((110, 45), at(39)));
    }

    #[test]
    fn parse_uninstall_command_handles_msi_and_exe_variants() {
        assert_eq!(
            parse_uninstall_command("MsiExec.exe /I{12345678-1234-1234-1234-123456789ABC}", false),
            Some((
                "msiexec.exe".into(),
                "/x {12345678-1234-1234-1234-123456789ABC} /qn /norestart".into()
            ))
        );
        assert_eq!(
            parse_uninstall_command("MsiExec.exe /X{ABCD-1234}", true),
            Some(("msiexec.exe".into(), "/x {ABCD-1234} /qn /norestart".into()))
        );
        assert_eq!(
            parse_uninstall_command(r#""C:\ProgramData\Package Cache\ViGEmBus.exe" /uninstall"#, false),
            Some((
                r"C:\ProgramData\Package Cache\ViGEmBus.exe".into(),
                "/uninstall /qn /norestart".into()
            ))
        );
        assert_eq!(
            parse_uninstall_command(r#""C:\ProgramData\Package Cache\ViGEmBus.exe" /uninstall /quiet"#, true),
            Some((
                r"C:\ProgramData\Package Cache\ViGEmBus.exe".into(),
                "/uninstall /quiet".into()
            ))
        );
        assert_eq!(
            parse_uninstall_command(r"C:\Tools\ViGEmBus.exe", false),
            Some((r"C:\Tools\ViGEmBus.exe".into(), "/uninstall /qn /norestart".into()))
        );
        assert_eq!(parse_uninstall_command("   ", false), None);
    }

    #[test]
    fn gamepad_host_live_vigem_smoke() {
        if !driver_installed() {
            eprintln!("ViGEmBus driver not installed on this machine; skipping live plug-in smoke test");
            return;
        }
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut host = GamepadHost::new(tx);
        assert_eq!(host.active_slot_count(), 0);

        // Sending active_mask == 0 must stay lazy and plug in nothing.
        host.apply(GamepadState::default());
        assert_eq!(host.active_slot_count(), 0);

        // Plug in slot 0 and push button + stick state.
        host.apply(GamepadState {
            slot: 0,
            active_mask: 0b0001,
            buttons: GP_A | GP_RB,
            lt: 128,
            rt: 255,
            lx: 16384,
            ly: -16384,
            rx: 0,
            ry: 32767,
        });
        assert_eq!(host.active_slot_count(), 1);

        // Unplug via active_mask == 0.
        host.apply(GamepadState {
            slot: 0,
            active_mask: 0,
            ..Default::default()
        });
        assert_eq!(host.active_slot_count(), 0);

        // Plug in again and verify release_all() cleans up cleanly.
        host.apply(GamepadState {
            slot: 0,
            active_mask: 0b0001,
            buttons: GP_X,
            ..Default::default()
        });
        assert_eq!(host.active_slot_count(), 1);
        host.release_all();
        assert_eq!(host.active_slot_count(), 0);
    }

    #[test]
    fn gamepad_host_xinput_readback_and_rumble_e2e() {
        if !driver_installed() {
            eprintln!("ViGEmBus driver not installed; skipping XInput E2E readback test");
            return;
        }
        #[repr(C)]
        #[derive(Default, Copy, Clone)]
        struct XInputGamepad {
            buttons: u16,
            left_trigger: u8,
            right_trigger: u8,
            thumb_lx: i16,
            thumb_ly: i16,
            thumb_rx: i16,
            thumb_ry: i16,
        }
        #[repr(C)]
        #[derive(Default, Copy, Clone)]
        struct XInputState {
            packet_number: u32,
            gamepad: XInputGamepad,
        }
        #[repr(C)]
        #[derive(Default, Copy, Clone)]
        struct XInputVibration {
            left_motor_speed: u16,
            right_motor_speed: u16,
        }
        type GetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
        type SetStateFn = unsafe extern "system" fn(u32, *mut XInputVibration) -> u32;

        let lib = unsafe {
            windows::Win32::System::LibraryLoader::LoadLibraryW(windows::core::w!("xinput1_4.dll"))
        }
        .expect("load xinput1_4.dll");
        let get_state: GetStateFn = unsafe {
            let p = windows::Win32::System::LibraryLoader::GetProcAddress(
                lib,
                windows::core::s!("XInputGetState"),
            )
            .expect("XInputGetState");
            std::mem::transmute(p)
        };
        let set_state: SetStateFn = unsafe {
            let p = windows::Win32::System::LibraryLoader::GetProcAddress(
                lib,
                windows::core::s!("XInputSetState"),
            )
            .expect("XInputSetState");
            std::mem::transmute(p)
        };

        // Record which XInput user indices are already occupied before we plug in.
        let mut before = [false; 4];
        for i in 0..4u32 {
            let mut st = XInputState::default();
            before[i as usize] = unsafe { get_state(i, &mut st) } == 0;
        }

        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut host = GamepadHost::new(tx);
        let expected = GamepadState {
            slot: 0,
            active_mask: 0b0001,
            buttons: GP_A | GP_RB | GP_DPAD_UP,
            lt: 200,
            rt: 100,
            lx: 16000,
            ly: -12000,
            rx: -8000,
            ry: 24000,
        };
        host.apply(expected);

        // Wait up to 1.5s for Windows PnP / XInput to enumerate our virtual controller and reflect state.
        let deadline = Instant::now() + Duration::from_millis(1500);
        let mut matched_idx = None;
        while Instant::now() < deadline {
            host.apply(expected);
            for i in 0..4u32 {
                if before[i as usize] {
                    continue;
                }
                let mut st = XInputState::default();
                if unsafe { get_state(i, &mut st) } == 0
                    && st.gamepad.buttons == expected.buttons
                    && st.gamepad.left_trigger == expected.lt
                    && st.gamepad.right_trigger == expected.rt
                    && st.gamepad.thumb_lx == expected.lx
                    && st.gamepad.thumb_ly == expected.ly
                    && st.gamepad.thumb_rx == expected.rx
                    && st.gamepad.thumb_ry == expected.ry
                {
                    matched_idx = Some(i);
                    break;
                }
            }
            if matched_idx.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let user_idx = matched_idx.expect("Windows XInputGetState did not observe injected virtual controller state");
        eprintln!("[E2E] Windows XInput user_index={user_idx} read back exact buttons/triggers/sticks!");

        // Trigger real XInputSetState vibration and verify ViGEmBus notification round-trips as Msg::GamepadRumble.
        let mut vib = XInputVibration {
            left_motor_speed: 50000,  // ~195/255
            right_motor_speed: 25000, // ~97/255
        };
        assert_eq!(unsafe { set_state(user_idx, &mut vib) }, 0);
        let rumble_deadline = Instant::now() + Duration::from_millis(1000);
        let mut got_rumble = None;
        while Instant::now() < rumble_deadline {
            if let Ok(Msg::GamepadRumble { slot, large_motor, small_motor }) = rx.try_recv() {
                if slot == 0 && large_motor > 150 && small_motor > 70 {
                    got_rumble = Some((large_motor, small_motor));
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let (lm, sm) = got_rumble.expect("Did not receive Msg::GamepadRumble from XInputSetState");
        eprintln!("[E2E] Received Msg::GamepadRumble slot=0 large={lm} small={sm}!");

        // Stop vibration & unplug; verify XInput reports device disconnected (no ghost controller).
        let mut zero_vib = XInputVibration::default();
        let _ = unsafe { set_state(user_idx, &mut zero_vib) };
        host.release_all();

        let unplug_deadline = Instant::now() + Duration::from_millis(1000);
        let mut disconnected = false;
        while Instant::now() < unplug_deadline {
            let mut st = XInputState::default();
            if unsafe { get_state(user_idx, &mut st) } != 0 {
                disconnected = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(disconnected, "Virtual XInput controller remained connected after release_all()");
        eprintln!("[E2E] Confirmed XInput user_index={user_idx} cleanly unplugged!");
    }

    // Exercise the same query moved into poll_loop without needing a physical controller.
    #[test]
    fn two_window_poll_queries_isolate_detached_focus_release_and_close() {
        use crate::{audio::config::AudioSession, quality::QualitySession, window};
        use std::process::{Command, Stdio};
        use windows::Win32::{Foundation::{HWND, LPARAM, WPARAM},
            UI::WindowsAndMessaging::{SendMessageW, SetForegroundWindow, WM_CAPTURECHANGED}};
        const NAME: &str = "gamepad::tests::two_window_poll_queries_isolate_detached_focus_release_and_close";
        const CHILD: &str = "RC_TEST_GAMEPAD_PARENT_HWND";
        let state = |input| {
            let (tx, rx) = mpsc::unbounded_channel();
            (window::WindowState::new(CtrlTx::new(tx, Instant::now()), (160, 100), input, false), rx)
        };
        if let Ok(root) = std::env::var(CHILD) {
            window::set_parent(root.parse().unwrap());
            window::set_detached("secondary");
            window::create(state(false).0, "Gamepad test child", (160, 100)).unwrap();
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(12));
                window::close();
            });
            window::run_loop();
            return;
        }
        struct Owned(window::ViewerWindowHandle, GamepadViewer);
        impl Drop for Owned {
            fn drop(&mut self) {
                self.1.stop_inner();
                self.0.with(|| window::close_all_detached(Duration::from_millis(500)));
                self.0.close();
            }
        }
        let open = |name| {
            let (s, rx) = state(true);
            let dir = std::env::temp_dir().join(format!("rc-gamepad-test-{}", std::process::id()));
            let w = window::create_instance(s.clone(),
                QualitySession::at(dir.join("q"), name, None, None),
                AudioSession::at(dir.join("a"), name), name, (160, 100), true, || {}).unwrap();
            w.ready().unwrap();
            let poll = GamepadViewer::start_with_window(s.ctrl.clone(), s.focused.clone(),
                Arc::new(AtomicBool::new(true)), w.clone());
            (Owned(w, poll), s, rx)
        };
        let (b, bs, mut br) = open("Gamepad test B");
        let (a, a_state, mut ar) = open("Gamepad test A");
        let fh_a = a.0.with(window::this_window);
        let fh_b = b.0.with(window::this_window);
        let mut child = Command::new(std::env::current_exe().unwrap()).args(["--exact", NAME])
            .env(CHILD, fh_a.to_string()).stdin(Stdio::piped()).spawn().unwrap();
        let pid = child.id();
        let hub = crate::popout_link::ParentHub::default();
        let pipe = hub.writer(child.stdin.take().unwrap()).unwrap();
        a.0.with(|| window::track_detached("secondary".into(), child, pipe));

        let qa = GamepadViewer::window_focus(a.0.clone(), a_state.focused.clone());
        let qb = GamepadViewer::window_focus(b.0.clone(), bs.focused.clone());
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                a.0.with(|| window::focus_tracked_child(pid, "secondary"));
                if !a_state.focused.load(Ordering::Acquire) && qa().0 && !qb().0 { break; }
                assert!(Instant::now() < deadline, "A's detached child did not obtain group focus");
                std::thread::sleep(Duration::from_millis(10));
            }
            let ((_, siblings, epoch), before_b) = (qa(), qb());
            assert!(siblings && !before_b.1);
            while ar.try_recv().is_ok() {}
            // Dispatch the real capture-loss handler on A's UI thread.
            unsafe { SendMessageW(a.0.picture(), WM_CAPTURECHANGED, Some(WPARAM(0)), Some(LPARAM(0))); }
            assert!(std::iter::from_fn(|| ar.try_recv().ok()).any(|m| matches!(m.msg, Msg::ReleaseAll)));
            assert_eq!(qa(), (true, true, epoch + 1));
            assert_eq!(qb(), before_b);

            let deadline = Instant::now() + Duration::from_secs(3);
            while !qb().0 {
                let _ = unsafe { SetForegroundWindow(HWND(fh_b as _)) };
                assert!(Instant::now() < deadline, "B did not obtain focus");
                std::thread::sleep(Duration::from_millis(10));
            }
            let active_b = qb();
            while br.try_recv().is_ok() {}
            drop(a);
            let deadline = Instant::now() + Duration::from_secs(3);
            while !a_state.closed.load(Ordering::Acquire) {
                assert!(Instant::now() < deadline, "A did not close");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!bs.closed.load(Ordering::Acquire));
            assert_eq!(qb(), active_b);
            assert!(!std::iter::from_fn(|| br.try_recv().ok()).any(|m| matches!(m.msg, Msg::ReleaseAll)));
            assert!(b.0.with(|| window::try_send_ctrl(Msg::Key { scan: 0x1d, down: false })));
            assert!(std::iter::from_fn(|| br.try_recv().ok())
                .any(|m| matches!(m.msg, Msg::Key { scan: 0x1d, down: false })));
            drop(b);
        }).join().unwrap();
    }

    #[test]
    fn focus_gate_absorbs_sibling_switch_resyncs_on_epoch_and_releases_after_grace() {
        let t0 = Instant::now();
        let mut gate = FocusGate::default();

        // Starts idle while unfocused.
        assert_eq!(gate.step(false, true, true, 0, t0), FocusDecision::Idle);
        // Focused + host ready -> forward without forced resync.
        assert_eq!(gate.step(true, true, true, 0, t0), FocusDecision::Forward { force_resync: false });

        // Brief focus gap with sibling windows open -> holds without unplugging.
        let t1 = t0 + Duration::from_millis(10);
        assert_eq!(gate.step(false, true, true, 0, t1), FocusDecision::Hold);
        let t2 = t0 + Duration::from_millis(30);
        assert_eq!(gate.step(true, true, true, 0, t2), FocusDecision::Forward { force_resync: false });

        // If a ReleaseAll bumped the resync epoch before sibling focus landed,
        // returning to focus forces a full snapshot resend instead of leaving
        // the host controller ghost-unplugged.
        let t3 = t2 + Duration::from_millis(10);
        assert_eq!(gate.step(false, true, true, 1, t3), FocusDecision::Hold);
        let t4 = t3 + Duration::from_millis(10);
        assert_eq!(gate.step(true, true, true, 1, t4), FocusDecision::Forward { force_resync: true });
        assert_eq!(gate.step(true, true, true, 1, t4), FocusDecision::Forward { force_resync: false });

        // Real unfocus (e.g. switched to local app or sibling crashed) releases after grace.
        let t5 = t4 + Duration::from_millis(10);
        assert_eq!(gate.step(false, true, true, 1, t5), FocusDecision::Hold);
        let t6 = t5 + SIBLING_UNFOCUS_GRACE;
        assert_eq!(gate.step(false, true, true, 1, t6), FocusDecision::Release);
        assert_eq!(gate.step(false, true, true, 1, t6 + Duration::from_millis(8)), FocusDecision::Idle);

        // Single-window mode (no siblings) releases immediately with zero grace.
        assert_eq!(gate.step(true, true, false, 1, t6), FocusDecision::Forward { force_resync: false });
        assert_eq!(gate.step(false, true, false, 1, t6), FocusDecision::Release);
    }
}
