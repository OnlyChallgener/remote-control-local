//! remote-control: a shared node and CLI, plus host/viewer windows in desktop builds.
//! With no arguments the desktop opens the lobby; headless builds show help.

#![cfg_attr(not(test), windows_subsystem = "windows")]
// macOS: Windows-only parts of shared modules (service, drivers, D3D) are left unused.
#![cfg_attr(target_os = "macos", allow(dead_code))]

use anyhow::Result;
use clap::{Parser, Subcommand};

mod batch;
mod discovery;
mod files;
#[cfg(feature = "desktop")]
mod doctor;
#[cfg_attr(unix, path = "unix/goaway.rs")]
mod goaway;
mod i18n;
mod ident;
mod meet;
mod net;
mod node;
#[cfg_attr(unix, path = "unix/pipe.rs")]
mod pipe;
mod proto;
#[cfg(windows)]
mod reg;
#[cfg(windows)]
mod winlogon_ui;
#[cfg(all(windows, feature = "desktop"))]
mod plugin_easytier;
#[cfg(all(windows, feature = "desktop"))]
mod unlock_vault;
mod release;
#[cfg_attr(target_os = "macos", path = "mac/service.rs")]
#[cfg_attr(target_os = "linux", path = "linux/service.rs")]
mod service;
mod sessions;
mod stats;
mod store;
mod term;
#[cfg_attr(unix, path = "unix/term_proc.rs")]
mod term_proc;
#[cfg_attr(not(win_mac_desktop), path = "theme_settings.rs")]
mod theme;

#[cfg(win_mac_desktop)]
include!("desktop_modules.rs");
#[cfg(linux_desktop)]
include!("linux/modules.rs");
#[cfg(linux_desktop)]
mod clipfiles;
#[cfg(linux_desktop)]
mod video_tx;
#[cfg(linux_desktop)]
pub mod audio {
    #[cfg(test)]
    pub mod codec;
    pub mod red;
}
#[cfg(not(win_mac_desktop))]
#[path = "linux/headless.rs"]
mod headless;

pub(crate) mod session_log {
    use std::{cell::RefCell, fs::File, future::Future, io::Write, sync::{Arc, Mutex}};
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    #[derive(Clone)]
    pub(crate) enum Sink { File(Arc<Mutex<File>>), Stderr }

    tokio::task_local! { static TASK: Option<Sink>; }
    thread_local! { static THREAD: RefCell<Option<Sink>> = const { RefCell::new(None) }; }

    impl Sink {
        #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
        pub(crate) fn new(file: File) -> Self { Self::File(Arc::new(Mutex::new(file))) }
    }

    pub(crate) fn current() -> Option<Sink> {
        TASK.try_with(Clone::clone).unwrap_or_else(|_| THREAD.with_borrow(Clone::clone))
    }

    #[cfg(all(windows, feature = "desktop"))]
    pub(crate) fn root<R>(sink: Sink, f: impl FnOnce() -> R) -> R {
        TASK.sync_scope(Some(sink.clone()), || thread(Some(sink), f))
    }

    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) fn thread<R>(sink: Option<Sink>, f: impl FnOnce() -> R) -> R {
        struct Restore(Option<Sink>);
        impl Drop for Restore {
            fn drop(&mut self) { THREAD.set(self.0.take()); }
        }
        let _restore = Restore(THREAD.replace(sink));
        f()
    }

    /// File watchers and pipe workers must not keep the window that owns them alive.
    #[cfg(win_mac_desktop)]
    pub(crate) fn log_worker<F: FnOnce() -> R, R>(f: F) -> impl FnOnce() -> R {
        let sink = current();
        move || thread(sink, f)
    }

    #[cfg(win_mac_desktop)]
    pub(crate) fn worker<F: FnOnce() -> R, R>(f: F) -> impl FnOnce() -> R {
        let sink = current();
        #[cfg(all(windows, feature = "desktop"))]
        let window = crate::window::bound_handle();
        move || thread(sink, || {
            #[cfg(all(windows, feature = "desktop"))]
            if let Some(window) = window { return window.with(f); }
            f()
        })
    }

    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) fn task<F: Future>(f: F) -> impl Future<Output = F::Output> {
        #[cfg(all(windows, feature = "desktop"))]
        let f = crate::window::task(f);
        TASK.scope(current(), f)
    }

    pub(crate) fn write(line: &str) -> bool {
        let Some(sink) = current() else { return false };
        let Sink::File(file) = sink else { eprintln!("{line}"); return true; };
        if let Err(e) = writeln!(file.lock().unwrap(), "{line}") {
            eprintln!("session log write failed: {e}");
        }
        true
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn isolated_on_nested_workers() -> anyhow::Result<()> {
            let dir = std::env::temp_dir().join(format!("rc-log-{}", iroh::SecretKey::generate().public().fmt_short()));
            std::fs::create_dir(&dir)?;
            let mut jobs = Vec::new();
            for id in ["A", "B"] {
                let file = Sink::new(File::create(dir.join(id))?);
                jobs.push(thread(Some(file), || tokio::spawn(task(async move {
                    crate::log!("session {id} async");
                    let sink = current();
                    std::thread::spawn(move || thread(sink, || crate::log!("session {id} thread"))).join().unwrap();
                    tokio::spawn(task(async move { crate::log!("session {id} nested"); })).await.unwrap();
                }))));
            }
            for job in jobs { job.await?; }
            assert!(current().is_none());
            for id in ["A", "B"] {
                let contents = std::fs::read_to_string(dir.join(id))?;
                let texts: Vec<_> = contents.lines().map(|l| l.split_once("] ").unwrap().1.to_owned()).collect();
                assert_eq!(texts, ["async", "thread", "nested"].map(|worker| format!("session {id} {worker}")));
                std::fs::remove_file(dir.join(id))?;
            }
            std::fs::remove_dir(dir)?;
            Ok(())
        }
    }
}

/// `log!(...)`: one timestamped line to stderr in audio-agent mode, otherwise to the log file or stdout.
#[macro_export]
macro_rules! log {
    ($($t:tt)*) => {{
        if !$crate::stats::QUIET.load(std::sync::atomic::Ordering::Relaxed) {
            let line = format!("[{:>8.3}] {}", $crate::stats::now_us() as f64 / 1e6, format_args!($($t)*));
            if !$crate::session_log::write(&line) {
                if $crate::stats::LOG_STDERR.load(std::sync::atomic::Ordering::Relaxed) {
                    eprintln!("{line}");
                } else if !$crate::service::write_log_line(&line) {
                    println!("{line}");
                }
            }
        }
    }};
}

#[derive(Parser)]
#[command(version = release::APP_VERSION)]
#[cfg_attr(feature = "desktop", command(about = "remote control: desktop, terminal and file transfer"))]
#[cfg_attr(not(feature = "desktop"), command(about = "remote control: headless terminal and file transfer", arg_required_else_help = true))]
struct Cli {
    /// Without a command: the lobby on desktop builds, usage on headless builds.
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    #[cfg(feature = "desktop")]
    /// Open the lobby window (what running without a command does).
    Lobby(lobby::LobbyArgs),
    #[cfg(feature = "desktop")]
    /// Diagnose P2P hole-punching, IPv6, proxy/TUN, firewall and relay connectivity.
    Doctor(doctor::DoctorArgs),
    /// Show this device's id.
    Id {
        #[arg(long)]
        key: Option<std::path::PathBuf>,
    },
    #[cfg(win_mac_desktop)]
    /// Print a one-time `rc1…` connection code from the running service, lobby, or host.
    Code(cli::CodeArgs),
    #[cfg(win_mac_desktop)]
    /// Be online without the lobby window: devices in the list may connect
    /// (strangers on the LAN and with codes too, after the confirmation popup).
    Host(host::HostArgs),
    #[cfg(feature = "desktop")]
    /// Connect to a host and show its screen.
    View(view::ViewArgs),
    #[cfg(win_mac_desktop)]
    /// List the device list (and, with --scan, devices on the LAN).
    Devices(cli::DevicesArgs),
    #[cfg(not(win_mac_desktop))]
    /// Run the node for explicitly authorized devices without a lobby.
    Host(headless::HostArgs),
    #[cfg(not(win_mac_desktop))]
    /// List devices known to the running node.
    Devices,
    #[cfg(not(win_mac_desktop))]
    /// Self-update is unavailable on this build.
    Update,
    #[cfg(linux_desktop)]
    #[command(hide = true)]
    SelftestCodec,
    /// Open an interactive shell on a remote device in this terminal.
    Shell {
        /// Device name (exact or partial match from the lobby) or device id.
        device: String,
    },
    /// Run a single command or script on a remote device and return its output and exit code.
    #[command(after_help = term::EXEC_HELP)]
    Exec {
        /// Device name (exact or partial match) or device id.
        device: String,
        /// Working directory on the remote device (default: remote user's home folder).
        #[arg(long)]
        cwd: Option<String>,
        /// Target shell: default, sh or bash on Unix; pwsh, cmd or wsl on Windows.
        #[cfg_attr(unix, arg(long, default_value = "default"))]
        #[cfg_attr(windows, arg(long, default_value = "pwsh"))]
        shell: String,
        /// Read the script body from stdin (zero quoting/escaping; bypasses 12KB command-line limit).
        #[arg(long)]
        stdin: bool,
        /// Read the script body from a local file and stream it to the remote device.
        #[arg(short = 'f', long)]
        file: Option<std::path::PathBuf>,
        /// Timeout in seconds (default: 120; 0 = unlimited). Exits with 124 on timeout.
        #[arg(long, default_value_t = 120)]
        timeout: u64,
        /// Start detached in the background; returns remote PID and log file path immediately.
        #[arg(long)]
        detach: bool,
        /// Request Administrator elevation in service mode (default: standard logged-in user).
        #[arg(long)]
        admin: bool,
        /// Cap output bytes per stream (keeps head + tail with truncation marker; 0 = unlimited).
        #[arg(long, default_value_t = 0)]
        max_output: usize,
        /// Print structured JSON result to stdout.
        #[arg(long)]
        json: bool,
        /// Command to run (omit when using --stdin or --file).
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Copy files or folders between this computer and a remote device (use `device:path` for the remote side).
    #[command(after_help = term::CP_HELP)]
    Cp {
        /// Exclude file/folder names or globs (repeatable, e.g. --exclude .git --exclude target).
        #[arg(long)]
        exclude: Vec<String>,
        /// Abort transfer if total size exceeds this limit in MB (0 = unlimited).
        #[arg(long, default_value_t = 0)]
        max_size: u64,
        /// Request Administrator elevation on the remote host in service mode.
        #[arg(long)]
        admin: bool,
        from: String,
        to: String,
    },
    #[cfg(win_mac_desktop)]
    #[command(flatten)]
    Desktop(DesktopCmd),
}

#[cfg(win_mac_desktop)]
#[derive(Subcommand)]
enum DesktopCmd {
    /// List monitors, desktop environment state, and visible windows on a remote device.
    Windows {
        /// Device name (exact or partial match) or device id.
        device: String,
        /// Optional substring filter on window title or app name.
        #[arg(long)]
        filter: Option<String>,
        /// Wait up to N seconds for a matching window to appear (eliminates blind sleep).
        #[arg(long, default_value_t = 0.0)]
        wait: f64,
        /// Print structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Capture a fast JPEG (default) or PNG screenshot of a remote screen, monitor, region, or window.
    Shot {
        /// Device name (exact or partial match) or device id.
        device: String,
        /// Output image path (default: a unique `.jpg` in %TEMP%).
        out: Option<std::path::PathBuf>,
        /// Capture a specific window by HWND (from `windows`).
        #[arg(long, default_value_t = 0)]
        hwnd: u64,
        /// Capture a specific monitor index (from `windows`).
        #[arg(long)]
        monitor: Option<u8>,
        /// Capture a specific desktop rectangle `x,y,w,h`.
        #[arg(long)]
        region: Option<String>,
        /// Max output width in pixels (default: 1280; 0 = original resolution).
        #[arg(long, default_value_t = 1280)]
        max_width: u32,
        /// Use active SudoVDA virtual display (and move `--hwnd` there if specified).
        #[arg(long)]
        vdisplay: bool,
        /// Image format: `jpg` (default, 4-6x smaller) or `png` (lossless).
        #[arg(long)]
        format: Option<String>,
        /// JPEG quality 10..=100 (default: 82).
        #[arg(long, default_value_t = 82)]
        quality: u8,
        /// Print structured JSON metadata.
        #[arg(long)]
        json: bool,
    },
    /// Inspect UI Automation (UIA) control trees and perform GUI actions on a remote device.
    Ui {
        #[command(subcommand)]
        action: UiCmd,
    },
    /// Change settings as the Settings page does, e.g. `set relay rcr1… public off`.
    #[command(after_help = cli::SET_HELP)]
    Set(cli::SetArgs),
    /// Send one request to the running lobby, host or service (for tests).
    #[command(hide = true)]
    Ctl(cli::CtlArgs),
    /// Check how the encoder follows bitrate changes (no network; for tests).
    EncTest(enctest::EncTestArgs),
    /// Install the service (admin): starts with Windows, works on the UAC
    /// prompt, lock and login screens, Ctrl+Alt+Del. It runs this exe, where
    /// it is, with this user's device key, device list and settings.
    InstallService {
        /// Device id that may control this computer without asking (repeatable).
        #[arg(long)]
        allow: Vec<iroh::EndpointId>,
        /// The user's key file, next to its device list and settings
        /// (default: this user's); the lobby passes it.
        #[arg(long)]
        from_lobby: Option<std::path::PathBuf>,
        /// The lobby that asked (not ended with the service's leftovers).
        #[arg(long)]
        lobby_pid: Option<u32>,
    },
    /// Remove the service, its policy and firewall rule (admin); the exe,
    /// the device list and settings stay where they are.
    UninstallService {
        #[arg(long)]
        from_lobby: Option<std::path::PathBuf>,
        #[arg(long)]
        lobby_pid: Option<u32>,
    },
    /// Show whether the service is installed and running, and its device id.
    ServiceStatus,
    /// Restart the installed background service.
    RestartService,
    /// Manage the SudoVDA virtual display driver and local virtual displays.
    Vdisplay(cli::VdisplayArgs),
    /// Check for a newer release and optionally download and install it.
    Update(update::UpdateArgs),
    /// Provision this computer from a deploy.toml config file (batch deployment).
    Deploy(deploy::DeployArgs),
    /// Elevated network fix helper invoked by the lobby.
    #[command(hide = true)]
    FixNet(doctor::FixNetArgs),
    #[command(hide = true)]
    ApplyUpdate(update::ApplyUpdateArgs),
    /// Started by the service manager.
    #[command(hide = true)]
    Service {
        /// The device key (next to the device list and settings) the helper uses.
        #[arg(long)]
        key: Option<std::path::PathBuf>,
    },
    /// Started by the service in the console session: the node, following
    /// the input desktop.
    #[command(hide = true)]
    Helper(host::HostArgs),
    /// macOS: the privacy screen's cover, started by the host while a
    /// controller has it on (see `privacy.rs`).
    #[cfg(target_os = "macos")]
    #[command(hide = true)]
    PrivacyCover {
        /// The controller's name, shown on the cover.
        #[arg(long, default_value = "")]
        name: String,
    },
    /// Started by the helper as the user: capture this display (`\\.\DISPLAY1`)
    /// with the pointer left out, for the helper.
    #[command(hide = true)]
    CaptureAgent { device: String },
    /// Started by the helper as the user: print the copied files' paths.
    #[command(hide = true)]
    ClipFiles,
    /// Started by the helper as the user: capture system audio for the helper.
    #[command(hide = true)]
    AudioAgent,
    /// Started by the helper as the user: snapshot or restore desktop icon positions.
    #[command(hide = true)]
    DesktopIcons { action: String },
    /// Started by the host as the user: show WDA_EXCLUDEFROMCAPTURE black-screen privacy overlays.
    #[command(hide = true)]
    PrivacyOverlay,
    /// Simulated session window for UI preview builds.
    #[cfg(feature = "preview")]
    #[command(hide = true)]
    PreviewView {
        #[arg(long, default_value = "台式机")]
        name: String,
        #[arg(long)]
        no_display: bool,
        #[arg(long)]
        fullscreen: bool,
    },
    /// Standalone host "being controlled" floating capsule preview.
    #[cfg(feature = "preview")]
    #[command(hide = true)]
    PreviewCtlbar {
        #[arg(long, default_value = "台式机")]
        name: String,
    },
}

#[cfg(win_mac_desktop)]
#[derive(Subcommand)]
enum UiCmd {
    /// Dump the UI Automation control tree for a remote window.
    Tree {
        device: String,
        #[arg(long)]
        hwnd: u64,
        #[arg(long, default_value_t = 6)]
        max_depth: usize,
        #[arg(long, default_value_t = 120)]
        max_nodes: usize,
        #[arg(long)]
        json: bool,
    },
    /// Invoke/toggle/select a UIA control (zero-focus preferred; falls back to center click).
    Invoke {
        device: String,
        #[arg(long)]
        hwnd: u64,
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long, default_value = "")]
        auto_id: String,
        #[arg(long, default_value = "")]
        control_type: String,
        #[arg(long)]
        json: bool,
    },
    /// Set text on a UIA Edit/ComboBox control via ValuePattern (zero-focus).
    SetValue {
        device: String,
        #[arg(long)]
        hwnd: u64,
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long, default_value = "")]
        auto_id: String,
        value: String,
        #[arg(long)]
        json: bool,
    },
    /// Click at (x, y) on the remote screen (or window-relative when `--hwnd` is passed).
    Click {
        device: String,
        x: i32,
        y: i32,
        /// Mouse button: left (default), right, or middle.
        #[arg(long, default_value = "left")]
        button: String,
        #[arg(long)]
        double: bool,
        #[arg(long, default_value_t = 0)]
        hwnd: u64,
        /// Send background zero-focus WM_LBUTTONDOWN/UP (requires `--hwnd`).
        #[arg(long)]
        bg: bool,
        /// Isolate target `--hwnd` onto SudoVDA virtual display first.
        #[arg(long)]
        vdisplay: bool,
        #[arg(long)]
        json: bool,
    },
    /// Type Unicode text into the focused window (or `--hwnd`); uses fast clipboard paste for long text.
    Type {
        device: String,
        text: String,
        #[arg(long, default_value_t = 0)]
        hwnd: u64,
        /// Press Enter after typing.
        #[arg(long)]
        enter: bool,
        #[arg(long)]
        vdisplay: bool,
        /// Force raw keystroke injection instead of clipboard paste.
        #[arg(long)]
        raw_keys: bool,
        #[arg(long)]
        json: bool,
    },
    /// Send a key combination (e.g. `ctrl+s`, `alt+f4`, `enter`).
    Key {
        device: String,
        combo: String,
        #[arg(long, default_value_t = 0)]
        hwnd: u64,
        #[arg(long)]
        vdisplay: bool,
        #[arg(long)]
        json: bool,
    },
    /// Scroll mouse wheel at (x, y) by `delta` (negative = scroll down).
    Scroll {
        device: String,
        x: i32,
        y: i32,
        #[arg(allow_hyphen_values = true)]
        delta: i16,
        #[arg(long)]
        horizontal: bool,
        #[arg(long)]
        json: bool,
    },
    /// Bring a window to the foreground (and optionally move to SudoVDA virtual display).
    Focus {
        device: String,
        #[arg(long)]
        hwnd: u64,
        #[arg(long)]
        vdisplay: bool,
        #[arg(long)]
        json: bool,
    },
}

#[cfg(windows)]
fn needs_parent_console() -> bool {
    let mut args = std::env::args_os().skip(1);
    let Some(first) = args.next() else {
        return false;
    };
    let is_gui_or_bg = matches!(
        first.to_str(),
        Some(
            "lobby"
                | "service"
                | "helper"
                | "capture-agent"
                | "clip-files"
                | "audio-agent"
                | "desktop-icons"
                | "privacy-overlay"
                | "apply-update"
                | "fix-net"
                | "preview-view"
                | "preview-ctlbar"
        )
    );
    if !is_gui_or_bg {
        return true;
    }
    args.any(|a| a == "-h" || a == "--help" || a == "-V" || a == "--version")
}

/// Attaches to the caller's console (if any) for CLI invocations so interactive
/// commands print to PowerShell/CMD while preserving any redirected/piped stdio.
#[cfg(windows)]
fn attach_parent_console() {
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType},
        System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
            STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
        },
    };
    const HANDLES: [STD_HANDLE; 3] = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    unsafe {
        let saved: [Option<HANDLE>; 3] = HANDLES.map(|kind| {
            let h = GetStdHandle(kind).ok()?;
            (!h.is_invalid() && !h.0.is_null() && GetFileType(h) != FILE_TYPE_UNKNOWN).then_some(h)
        });
        if saved.iter().all(Option::is_some) {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_ok() {
            for (kind, h) in HANDLES.into_iter().zip(saved) {
                if let Some(h) = h {
                    let _ = SetStdHandle(kind, h);
                }
            }
        }
    }
}

#[cfg(unix)]
fn setup_process() {}

#[cfg(windows)]
mod dpi_init;
#[cfg(windows)]
use dpi_init::setup_process;

fn main() -> Result<()> {
    #[cfg(windows)]
    if needs_parent_console() {
        attach_parent_console();
    }
    let parsed = Cli::parse();
    #[cfg(target_os = "linux")]
    service::init()?;
    // The remote shell owns the console: a library's warning (a relay out of
    // reach) would land in the middle of the remote prompt.
    let console_is_remote = matches!(parsed.cmd, Some(Cmd::Shell { .. }));
    let level = std::env::var("RUST_LOG")
        .ok()
        .and_then(|s| s.parse::<tracing_subscriber::filter::LevelFilter>().ok())
        .unwrap_or(if console_is_remote {
            tracing_subscriber::filter::LevelFilter::OFF
        } else {
            tracing_subscriber::filter::LevelFilter::WARN
        });
    #[cfg(win_mac_desktop)]
    let audio_agent = matches!(
        parsed.cmd,
        Some(Cmd::Desktop(DesktopCmd::AudioAgent | DesktopCmd::PrivacyOverlay))
    );
    #[cfg(not(win_mac_desktop))]
    let audio_agent = false;
    let tracing = tracing_subscriber::fmt().with_max_level(level);
    if audio_agent {
        tracing.with_writer(std::io::stderr).init();
    } else {
        tracing.init();
    }
    stats::now_us();
    setup_process();
    #[cfg(feature = "desktop")]
    let cmd = parsed.cmd.unwrap_or(Cmd::Lobby(Default::default()));
    #[cfg(not(feature = "desktop"))]
    let Some(cmd) = parsed.cmd else {
        return Ok(());
    };
    match cmd {
        #[cfg(feature = "desktop")]
        Cmd::Lobby(a) => {
            #[cfg(win_mac_desktop)]
            update::schedule_stale_cleanup();
            lobby::run(a)
        }
        #[cfg(feature = "desktop")]
        Cmd::Doctor(a) => doctor::run_cli(a),
        Cmd::Id { key } => {
            let k = net::load_key(&key.unwrap_or_else(net::default_key_path))?;
            println!("{}", k.public());
            Ok(())
        }
        #[cfg(win_mac_desktop)]
        Cmd::Code(a) => cli::code(a),
        #[cfg(win_mac_desktop)]
        Cmd::Host(a) => {
            update::schedule_stale_cleanup();
            trace::init("host");
            goaway::install(false);
            #[cfg(target_os = "macos")]
            {
                macsys::ask_host_permissions();
                power::stay_awake_on_mains();
            }
            let opts = a.node_options(false);
            // macOS: the main thread serves AppKit's requests (the other
            // side's files when Finder pastes them) while the node runs.
            let run = move || {
                let rt = runtime()?;
                let r = rt.block_on(node::run_headless(opts));
                let r = leave_after_goodbye(r);
                drop(rt);
                r
            };
            #[cfg(target_os = "macos")]
            let r = macsys::with_main_run_loop(run);
            #[cfg(not(target_os = "macos"))]
            let r = run();
            r
        }
        #[cfg(feature = "desktop")]
        Cmd::View(a) => {
            #[cfg(win_mac_desktop)]
            trace::init("view");
            view::run(a)
        }
        #[cfg(linux_desktop)]
        Cmd::SelftestCodec => codec::selftest(),
        #[cfg(win_mac_desktop)]
        Cmd::Devices(a) => cli::devices(a),
        Cmd::Shell { device } => exit_with(term::shell(&device)),
        Cmd::Exec {
            device,
            cwd,
            shell,
            stdin,
            file,
            timeout,
            detach,
            admin,
            max_output,
            json,
            command,
        } => {
            let shell = match term_proc::ShellKind::parse(&shell) {
                Ok(s) => s,
                Err(e) => return exit_with(Err(e)),
            };
            let opts = term::ExecCliOpts {
                cwd,
                shell,
                stdin_script: stdin,
                script_file: file,
                timeout_secs: timeout,
                detach,
                admin,
                max_output,
                json,
            };
            exit_with(term::exec_with_opts(&device, &command.join(" "), opts))
        }
        Cmd::Cp { exclude, max_size, admin, from, to } => term::cp_with_opts(
            &from,
            &to,
            term::CpCliOpts {
                excludes: exclude,
                max_bytes: max_size.saturating_mul(1024 * 1024),
                admin,
            },
        ),
        #[cfg(not(win_mac_desktop))]
        Cmd::Host(a) => headless::run(a),
        #[cfg(not(win_mac_desktop))]
        Cmd::Devices => headless::devices(),
        #[cfg(not(win_mac_desktop))]
        Cmd::Update => anyhow::bail!("self-update is not supported on Linux ({})", release::MANIFEST),
        #[cfg(win_mac_desktop)]
        Cmd::Desktop(a) => run_desktop(a),
    }
}

#[cfg(win_mac_desktop)]
fn run_desktop(cmd: DesktopCmd) -> Result<()> {
    match cmd {
        DesktopCmd::Windows { device, filter, wait, json } => term::windows(&device, filter.as_deref(), wait, json),
        DesktopCmd::Shot { device, out, hwnd, monitor, region, max_width, vdisplay, format, quality, json } => {
            term::shot(&device, out, hwnd, monitor, region.as_deref(), max_width, vdisplay, format.as_deref(), quality, json)
        }
        DesktopCmd::Ui { action } => match action {
            UiCmd::Tree { device, hwnd, max_depth, max_nodes, json } => {
                term::ui(&device, agent_gui::GuiReq::UiTree { hwnd, max_depth, max_nodes }, json)
            }
            UiCmd::Invoke { device, hwnd, name, auto_id, control_type, json } => {
                term::ui(&device, agent_gui::GuiReq::UiInvoke { hwnd, name, auto_id, control_type }, json)
            }
            UiCmd::SetValue { device, hwnd, name, auto_id, value, json } => {
                term::ui(&device, agent_gui::GuiReq::UiSetValue { hwnd, name, auto_id, value }, json)
            }
            UiCmd::Click { device, x, y, button, double, hwnd, bg, vdisplay, json } => {
                let btn = match button.to_ascii_lowercase().as_str() {
                    "left" | "l" => 0,
                    "right" | "r" => 1,
                    "middle" | "m" => 2,
                    other => anyhow::bail!("unknown button `{other}` (expected left, right, or middle)"),
                };
                term::ui(&device, agent_gui::GuiReq::UiClick { x, y, button: btn, double, hwnd, bg, vdisplay }, json)
            }
            UiCmd::Type { device, text, hwnd, enter, vdisplay, raw_keys, json } => {
                term::ui(&device, agent_gui::GuiReq::UiType { text, hwnd, enter, vdisplay, raw_keys }, json)
            }
            UiCmd::Key { device, combo, hwnd, vdisplay, json } => {
                term::ui(&device, agent_gui::GuiReq::UiKey { combo, hwnd, vdisplay }, json)
            }
            UiCmd::Scroll { device, x, y, delta, horizontal, json } => {
                term::ui(&device, agent_gui::GuiReq::UiScroll { x, y, delta, horizontal }, json)
            }
            UiCmd::Focus { device, hwnd, vdisplay, json } => {
                term::ui(&device, agent_gui::GuiReq::UiFocus { hwnd, vdisplay }, json)
            }
        },
        DesktopCmd::Set(a) => cli::set(a),
        DesktopCmd::Ctl(a) => cli::ctl(a),
        DesktopCmd::EncTest(a) => enctest::run(a),
        DesktopCmd::InstallService { allow, from_lobby, lobby_pid } => {
            if from_lobby.is_some() {
                install::report_to_lobby(from_lobby.as_deref())?;
            }
            install::install(&allow, from_lobby.as_deref(), lobby_pid)
        }
        DesktopCmd::UninstallService { from_lobby, lobby_pid } => {
            if from_lobby.is_some() {
                install::report_to_lobby(from_lobby.as_deref())?;
            }
            install::uninstall(from_lobby.as_deref(), lobby_pid)
        }
        DesktopCmd::ServiceStatus => install::status(),
        DesktopCmd::RestartService => install::restart_service(),
        DesktopCmd::Vdisplay(a) => cli::vdisplay(a),
        DesktopCmd::Update(a) => update::run_cli(a),
        DesktopCmd::Deploy(a) => deploy::run_cli(a),
        DesktopCmd::FixNet(a) => doctor::run_fix_net(a),
        DesktopCmd::ApplyUpdate(a) => update::apply_update(a),
        DesktopCmd::Service { key } => {
            update::schedule_stale_cleanup();
            service::run(key)
        }
        #[cfg(target_os = "macos")]
        DesktopCmd::PrivacyCover { name } => privacy::run_cover(&name),
        DesktopCmd::Helper(mut a) => {
            service::set_key(a.key.clone());
            service::redirect_output("helper")?;
            if let Err(e) = service::allow_com_from_user() {
                log!("helper: files copied on the other side cannot be pasted here: {e:#}");
            }
            desktop::enable();
            goaway::install(true);
            power::stay_awake_on_mains();
            a.key = Some(a.key.unwrap_or_else(service::key_path));
            let rt = runtime()?;
            let r = rt.block_on(node::run_headless(a.node_options(true)));
            if let Err(e) = &r {
                log!("helper: {e:#}");
            }
            let r = leave_after_goodbye(r);
            drop(rt);
            r
        }
        #[cfg(windows)]
        DesktopCmd::CaptureAgent { device } => wgc::serve(&device),
        #[cfg(target_os = "macos")]
        DesktopCmd::CaptureAgent { .. } => anyhow::bail!("capture-agent is only used by the Windows service"),
        DesktopCmd::ClipFiles => clipboard::print_copied_files(),
        DesktopCmd::AudioAgent => audio::agent::serve(),
        #[cfg(windows)]
        DesktopCmd::DesktopIcons { action } => desktop_icons::run_cli(&action),
        #[cfg(target_os = "macos")]
        DesktopCmd::DesktopIcons { .. } => anyhow::bail!("desktop-icons is only used on Windows"),
        #[cfg(windows)]
        DesktopCmd::PrivacyOverlay => privacy::overlay::serve(),
        #[cfg(target_os = "macos")]
        DesktopCmd::PrivacyOverlay => anyhow::bail!("privacy-overlay is only used on Windows"),
        #[cfg(feature = "preview")]
        DesktopCmd::PreviewView { name, no_display, fullscreen } => view::run_preview(&name, no_display, fullscreen),
        #[cfg(feature = "preview")]
        DesktopCmd::PreviewCtlbar { name } => {
            let key = net::default_key_path();
            crate::i18n::init_from_key(&key);
            crate::theme::init_from_key(&key);
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let _bar = ctlbar::show(&name, move || {
                let _ = tx.send(());
            });
            let _ = rx.recv();
            Ok(())
        }
    }
}

/// Exits with the remote command's code; our own failures are 255 with the reason on stderr.
fn exit_with(r: Result<i32>) -> Result<()> {
    match r {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("remote-control: {e:#}");
            std::process::exit(255)
        }
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}

/// After the goodbye the session threads may still be capturing or waiting
/// on the clipboard; dropping the runtime would wait for them.
fn leave_after_goodbye(r: Result<()>) -> Result<()> {
    if r.is_ok() && goaway::requested() {
        let code = goaway::exit_code();
        log!("closed the sessions; exiting (code {code})");
        std::process::exit(code);
    }
    r
}
