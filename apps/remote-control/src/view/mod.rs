//! `remote-control view <id>`: connects to a host and shows its screen in a window.

use std::{
    collections::HashSet,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex, Once,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use clap::Args;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayUrl, SecretKey,
    endpoint::{Connection, ConnectionError, RecvStream, SendStream},
};
pub use rc_viewer::control::StampedMsg;
use tokio::{sync::{mpsc, watch}, task::AbortHandle};
#[cfg(windows)]
use windows::Win32::Foundation::HWND;

#[cfg(windows)]
use crate::{
    decode::{Decoder, Picture},
    gpu::Gpu,
    present::{Presenter, is_minimized},
};
#[cfg_attr(not(windows), allow(unused_imports))]
use crate::{
    i18n::{is_en, tr},
    log,
    mf::{self, Codec},
    net,
    proto::{CAN_HEVC, CAN_HEVC444, HostStats, MonitorDesc, Msg, read_msg},
    stats::{now_us, percentile},
    toolbar,
    video_rx::{self, Delivered, FrameQueue, RxCounters},
    window::{self, WindowState},
};

/// The Mac viewer’s counterpart to `decode::render_loop`.
#[cfg(target_os = "macos")]
#[path = "../mac/render.rs"]
mod render;

mod connection;
mod control;
#[cfg(windows)]
mod decode;
#[cfg(windows)]
pub(crate) use decode::{ViewerGpuCache, warm_gpu_cache};
mod session;
mod stats;

pub(crate) use connection::DialPlan;
use connection::{parse_dial_reply, run_inner};

pub(crate) const DEFAULT_SIM_LOSS: f64 = 0.0;
pub(crate) const DEFAULT_SIM_BURST: f64 = 1.0;

#[derive(Args)]
pub struct ViewArgs {
    /// Host device id.
    id: EndpointId,
    /// Upper bound inherited from the launching process, never proof of local support.
    #[cfg(windows)]
    #[arg(long, hide = true)]
    pub hevc_caps: Option<u8>,
    /// Direct address of the host (repeatable), e.g. a LAN or EasyTier IP:port.
    #[arg(long)]
    addr: Vec<SocketAddr>,
    /// A relay the host can be reached through (repeatable).
    #[arg(long)]
    via: Vec<RelayUrl>,
    /// This computer's own relay (repeatable).
    #[arg(long, value_delimiter = ',')]
    relay: Vec<RelayUrl>,
    /// Use no public relay (to meet or to find a direct way).
    #[arg(long)]
    no_public: bool,
    /// Only relays, no direct addresses (for tests).
    #[arg(long)]
    relay_only: bool,
    /// The host's name, for the window title.
    #[arg(long)]
    name: Option<String>,
    /// Highest bitrate in Mbit/s, instead of this device's choice in the Display
    /// menu (for tests; not saved).
    #[arg(long)]
    mbps: Option<f64>,
    /// Frames per second (0 = this screen's refresh rate), instead of this
    /// device's choice (for tests; not saved).
    #[arg(long)]
    fps: Option<u8>,
    /// Device key file (default: device.key in the current user's app data directory); the
    /// session signs its proof with it, unless --proof-stdin.
    #[arg(long)]
    key: Option<PathBuf>,
    /// Read the session key (hex) and its device proof from stdin, one per
    /// line (the lobby; with the service, only the service can read the device key).
    #[arg(long)]
    proof_stdin: bool,
    /// Show only this display, in a window of its own: the Display menu's
    /// "New window" (the host's display id, see `MonitorDesc::id`).
    #[arg(long)]
    display: Option<String>,
    /// Read the host-issued private parent grant from the anonymous stdin pipe.
    #[arg(long, hide = true, requires = "display")]
    private_display: bool,
    /// Continue the same window across privacy changes via its actual parent's inherited pipe.
    #[arg(long, hide = true, requires = "parent")]
    popout_pipe: bool,
    /// The window that opened this one: a drag past this display's edge is
    /// handed to the window showing the display the mouse is over.
    #[arg(long)]
    parent: Option<isize>,
    /// Close after this many seconds (for tests).
    #[arg(long)]
    seconds: Option<u64>,
    /// Move the host's pointer to a few points and check where it lands (for tests).
    #[arg(long)]
    probe: bool,
    /// Watch only: send no mouse or keyboard input (needed when host and
    /// viewer run on the same computer, or input would loop back).
    #[arg(long)]
    view_only: bool,
    /// Append one line of statistics per second to this CSV file.
    #[arg(long)]
    csv: Option<PathBuf>,
    /// Run lines appended to this file during the session (for tests):
    /// `move X Y` and `click X Y` (fractions of the picture), `keys SCAN...`
    /// (hex scan codes, pressed in order, released in reverse), `sas`,
    /// `monitor next|prev|N` (N from 1, may be out of range), `probe` (as --probe, now),
    /// `shot FILE.bmp` (save the picture shown now, half size), `picture res|fps|mbps|sharp|route V`
    /// (as the Display menu, see `picture_line`), `full` (full screen on or off),
    /// `privacy on|off` (toggle host privacy screen).
    #[arg(long)]
    script: Option<PathBuf>,
    /// The keyboard hook also takes injected keys marked as test keys, and
    /// logs every key it routes (for tests).
    #[arg(long, hide = true)]
    hook_test: bool,
    /// Save a picture of each cursor built from the host's shapes in this folder (for tests).
    #[arg(long, hide = true)]
    cursor_dump: Option<PathBuf>,
    /// Drop this percentage of the received video datagrams (for tests).
    #[arg(long, default_value_t = DEFAULT_SIM_LOSS)]
    sim_loss: f64,
    /// With --sim-loss: mean number of datagrams lost in a row (1 = each on its own).
    #[arg(long, default_value_t = DEFAULT_SIM_BURST)]
    sim_burst: f64,
}

#[cfg(windows)]
impl ViewArgs {
    /// Direct typed constructor for in-process lobby launches without argv serialization.
    pub(crate) fn from_lobby(
        id: EndpointId,
        name: String,
        plan: &DialPlan,
        key: Option<PathBuf>,
    ) -> Self {
        Self {
            id,
            hevc_caps: None,
            addr: plan.addrs.clone(),
            via: plan.via.clone(),
            relay: plan.own.clone(),
            no_public: !plan.public,
            relay_only: false,
            name: Some(name),
            mbps: None,
            fps: None,
            key,
            proof_stdin: false,
            display: None,
            private_display: false,
            popout_pipe: false,
            parent: None,
            seconds: None,
            probe: false,
            view_only: false,
            csv: None,
            script: None,
            hook_test: false,
            cursor_dump: None,
            sim_loss: DEFAULT_SIM_LOSS,
            sim_burst: DEFAULT_SIM_BURST,
        }
    }
}

/// Filled by the render thread, emptied once a second.
#[derive(Default)]
struct RenderSecond {
    presented: u64,
    decoded: u64,
    decode_ms: Vec<f64>,
    /// Frame complete (all shards here) to Present returned.
    local_ms: Vec<f64>,
    host_ms: Vec<f64>,
    errors: u64,
    /// Longest time between two shown pictures that ended in this second.
    max_gap_ms: f64,
}

/// Input events gated by the host's `InputGuard` (`host.rs`).
pub fn is_input_msg(m: &Msg) -> bool {
    rc_viewer::control::is_common_input(m) || matches!(m, Msg::LockKeys { .. })
}

/// Cloneable control-stream sender that stamps input events at enqueue time so
/// QUIC write backpressure during stalls cannot disguise stale buffered input.
#[derive(Clone)]
pub struct CtrlTx {
    tx: mpsc::UnboundedSender<StampedMsg>,
    epoch: Instant,
}

impl CtrlTx {
    pub fn new(tx: mpsc::UnboundedSender<StampedMsg>, epoch: Instant) -> Self {
        Self { tx, epoch }
    }

    pub fn elapsed_ms(&self) -> u64 { self.epoch.elapsed().as_millis() as u64 }

    pub fn send(&self, msg: Msg) -> std::result::Result<(), mpsc::error::SendError<StampedMsg>> {
        let tick_ms = is_input_msg(&msg).then(|| self.epoch.elapsed().as_millis() as u32);
        self.tx.send(StampedMsg { msg, tick_ms })
    }
}

/// Keep pause reads lock-free, but serialize changes with the lobby line and
/// reconnect banner. An aborted reader may still be finishing a message.
#[derive(Default)]
struct PauseStatus {
    on: AtomicBool,
    reader: Mutex<u64>,
}

impl PauseStatus {
    fn load(&self, order: Ordering) -> bool {
        self.on.load(order)
    }

    fn begin_reader(&self) -> u64 {
        let mut reader = self.reader.lock().unwrap();
        *reader += 1;
        self.on.store(false, Ordering::SeqCst);
        *reader
    }

    fn begin_reconnect(&self, emit: impl FnOnce(&'static str)) {
        let mut reader = self.reader.lock().unwrap();
        *reader += 1;
        self.on.store(false, Ordering::SeqCst);
        emit("connecting");
    }

    fn publish_if_current(&self, reader: u64, publish: impl FnOnce()) {
        let current = self.reader.lock().unwrap();
        if *current == reader { publish(); }
    }

    fn set(&self, reader: u64, on: bool, emit: impl FnOnce(&'static str)) {
        let current = self.reader.lock().unwrap();
        if *current != reader { return; }
        self.on.store(on, Ordering::SeqCst);
        emit(if on { "paused" } else { "resumed" });
    }

    fn report_connected(&self, emit: impl FnOnce(&'static str)) {
        let _guard = self.reader.lock().unwrap();
        if !self.load(Ordering::SeqCst) {
            emit("connected");
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct InitialDial {
    pub(super) t_start: Instant,
    pub(super) dial_at: Instant,
    pub(super) capability_wait: Duration,
    pub(super) warm_ep: bool,
    pub(super) dial_ms: u64,
    pub(super) connected_at: Instant,
    pub(super) init_path: net::PathKind,
    pub(super) init_rtt_ms: f64,
    pub(super) funnel: net::DialFunnel,
    pub(super) retried: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct FirstFrameMetrics {
    pub(super) dial_ms: u64,
    pub(super) conn_to_frame_ms: u64,
    pub(super) viewer_total_ms: u64,
    pub(super) init_path: net::PathKind,
    pub(super) init_rtt_ms: f64,
}

pub(super) struct StartupTiming {
    pub(super) initial: InitialDial,
    hello: std::sync::OnceLock<Instant>,
    info: std::sync::OnceLock<Instant>,
    pub(super) first_frame: Mutex<Option<FirstFrameMetrics>>,
    pub(super) saw_waiting: AtomicBool,
    pub(super) saw_paused: AtomicBool,
}

impl StartupTiming {
    pub(super) fn new(initial: InitialDial) -> Self {
        Self {
            initial,
            hello: Default::default(), info: Default::default(),
            first_frame: Mutex::new(None),
            saw_waiting: AtomicBool::new(false),
            saw_paused: AtomicBool::new(false),
        }
    }
}

pub(super) fn path_kind_code(kind: net::PathKind) -> &'static str {
    match kind {
        net::PathKind::None => "none",
        net::PathKind::Direct => "direct",
        net::PathKind::Relay => "relay",
        net::PathKind::Public => "public",
    }
}

pub(super) fn format_rtt_log(kind: net::PathKind, rtt_ms: f64) -> String {
    if kind == net::PathKind::None || !rtt_ms.is_finite() || rtt_ms <= 0.0 {
        "pending".to_string()
    } else if rtt_ms < 1.0 {
        "<1 ms".to_string()
    } else {
        format!("{rtt_ms:.0} ms")
    }
}

pub(super) fn format_rtt_wire(kind: net::PathKind, rtt_ms: f64) -> String {
    if kind == net::PathKind::None || !rtt_ms.is_finite() || rtt_ms <= 0.0 {
        "-".to_string()
    } else {
        format!("{rtt_ms:.1}")
    }
}

pub(super) fn format_dial_funnel(f: &net::DialFunnel, retried: bool) -> String {
    let mut s = format!(
        "lan={} overlay={} wan={} v6={} relays={} warmup={}ms primary={}ms total={}ms",
        f.lan_v4,
        f.overlay_v4,
        f.wan_v4,
        f.ipv6,
        f.relay_count,
        f.warmup_wait_ms,
        f.primary_elapsed_ms,
        f.total_elapsed_ms,
    );
    if let Some(reason) = f.fallback_reason {
        s.push_str(&format!(" fallback={reason:?}"));
    }
    if f.clear_ip_addrs_timed_out {
        s.push_str(" clear_ip_timeout");
    }
    if retried {
        s.push_str(" retried");
    }
    s
}

struct Shared {
    ctrl: CtrlTx,
    caps: watch::Sender<u8>,
    active_conn: Mutex<Connection>,
    /// Its endpoint (another one after a 线路 change).
    active_ep: Mutex<crate::lobby::OutboundEndpoint>,
    reconnecting: AtomicBool,
    quit: AtomicBool,
    user_exit: AtomicBool,
    render: Mutex<RenderSecond>,
    host: Mutex<Option<HostStats>>,
    input_rtt: Mutex<Vec<f64>>,
    probe: Mutex<Vec<(u16, u16)>>,
    first_present: Once,
    startup: StartupTiming,
    last_picture: Mutex<Option<Instant>>,
    /// The last control message from the host (it answers a ping every 200 ms).
    last_heard: Mutex<Instant>,
    /// Closed here because the host went silent, see `HOST_SILENT`.
    silent: AtomicBool,
    /// Per-connection flag set by the active path referee when rollback is
    /// exhausted. Replaced on every accepted connection so a retired referee
    /// cannot mark its replacement.
    rollback_exhausted: Mutex<Arc<AtomicBool>>,
    /// `shot` from `--script`: where to save the next shown picture.
    shot: Mutex<Option<PathBuf>>,
    /// The host asks its user first (`Msg::Waiting`).
    waiting: AtomicBool,
    /// The host paused the picture: only a public relay between us.
    paused: PauseStatus,
    /// Why the host sends no picture now (`proto::HINT_*`).
    hint: std::sync::atomic::AtomicU8,
    /// When the host said Ctrl+Alt+Del did not go through.
    no_sas: Mutex<Option<Instant>>,
    /// Viewer-side physical gamepad poller (active when not view-only).
    gamepad: Mutex<Option<Arc<crate::gamepad::GamepadViewer>>>,
    /// Set once the host sends `Msg::GamepadDriverStatus` (proving it understands gamepad tags 90..93).
    gamepad_ready: Arc<AtomicBool>,
    /// Active `video_rx::run` event channel for `KeyDecoded`, `RestartEpoch`, and `PathEpoch`.
    rx_events: Mutex<Option<mpsc::UnboundedSender<rc_viewer::video_rx::RxEvent>>>,
}

impl Shared {
    fn leaving_voluntarily(&self, state: &WindowState) -> bool {
        state.closed.load(Ordering::Acquire) && (!self.quit.load(Ordering::Acquire) || self.user_exit.load(Ordering::Acquire))
    }

    fn set_rollback_flag(&self, flag: Arc<AtomicBool>) {
        *self.rollback_exhausted.lock().unwrap() = flag;
    }

    fn rollback_exhausted(&self) -> bool {
        self.rollback_exhausted.lock().unwrap().load(Ordering::Acquire)
    }

    pub(super) fn on_first_frame(&self, idr: Option<Instant>) {
        let shown_at = Instant::now();
        let conn = self.active_conn.lock().unwrap().clone();
        let (frame_path, _, frame_rtt_ms) = net::selected_path(&conn);
        let conn_to_frame_ms = shown_at.duration_since(self.startup.initial.connected_at).as_millis() as u64;
        let viewer_total_ms = shown_at.duration_since(self.startup.initial.t_start).as_millis() as u64;
        let metrics = FirstFrameMetrics {
            dial_ms: self.startup.initial.dial_ms,
            conn_to_frame_ms,
            viewer_total_ms,
            init_path: self.startup.initial.init_path,
            init_rtt_ms: self.startup.initial.init_rtt_ms,
        };
        *self.startup.first_frame.lock().unwrap() = Some(metrics);
        let mut flags = Vec::new();
        if self.startup.saw_waiting.load(Ordering::Relaxed) {
            flags.push("waited_approval");
        }
        if self.startup.saw_paused.load(Ordering::Relaxed) {
            flags.push("paused_public");
        }
        let flags_str = flags.join(",");
        let flags_log = if flags_str.is_empty() {
            String::new()
        } else {
            format!(", flags={flags_str}")
        };
        let stamp = |a: Option<Instant>, b: Option<Instant>| match (a, b) {
            (Some(a), Some(b)) if b >= a => b.duration_since(a).as_millis().to_string(),
            (Some(a), Some(b)) => format!("-{}", a.duration_since(b).as_millis()),
            _ => "n/a".into(),
        };
        let start = &self.startup.initial;
        let hello = self.startup.hello.get().copied();
        let info = self.startup.info.get().copied();
        let click_to_dial = start.dial_at.duration_since(start.t_start).as_millis();
        let quic_to_hello = stamp(Some(start.connected_at), hello);
        let capability_wait = start.capability_wait.as_millis();
        let hello_to_info = stamp(hello, info);
        let info_to_idr = stamp(info, idr);
        let idr_to_present = stamp(idr, Some(shown_at));
        let warm_ep = start.warm_ep;
        log!("first picture shown");
        log!(
            "startup summary: click_to_dial={click_to_dial} ms, dial_ms={}, quic_to_hello={quic_to_hello} ms, capability_wait={capability_wait} ms, hello_to_info={hello_to_info} ms, info_to_idr={info_to_idr} ms, idr_to_present={idr_to_present} ms, warm_ep={warm_ep}, conn_to_frame={} ms, viewer_total={} ms, init={} ({}), frame={} ({}), funnel=[{}]{flags_log}",
            metrics.dial_ms,
            metrics.conn_to_frame_ms,
            metrics.viewer_total_ms,
            path_kind_code(metrics.init_path),
            format_rtt_log(metrics.init_path, metrics.init_rtt_ms),
            path_kind_code(frame_path),
            format_rtt_log(frame_path, frame_rtt_ms),
            format_dial_funnel(&self.startup.initial.funnel, self.startup.initial.retried),
        );
        #[cfg(windows)]
        if local().report.get().is_some() { return; }
        println!(
            "@status first_frame\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            metrics.dial_ms,
            metrics.conn_to_frame_ms,
            metrics.viewer_total_ms,
            path_kind_code(metrics.init_path),
            format_rtt_wire(metrics.init_path, metrics.init_rtt_ms),
            path_kind_code(frame_path),
            format_rtt_wire(frame_path, frame_rtt_ms),
            flags_str,
        );
    }
}

pub(super) fn emit_event(event: ViewEvent) {
    #[cfg(windows)]
    if let Some(report) = local().report.get() {
        report(event);
        return;
    }
    match event {
        ViewEvent::Connecting => println!("@status connecting"),
        ViewEvent::Waiting => println!("@status waiting"),
        ViewEvent::Connected => println!("@status connected"),
        ViewEvent::Paused => println!("@status paused"),
        ViewEvent::Closed(why) => println!("@status closed\t{why}"),
        ViewEvent::Route(kind, rtt) => {
            let rtt_f = rtt.map_or(0.0, |t| t as f64 / 10.0);
            println!("@status route\t{}\t{}", path_kind_code(kind), format_rtt_wire(kind, rtt_f));
        }
    }
}

/// One line for the lobby, which reads this window's output: `@status
/// connecting|waiting|connected|paused|resumed`, or `@status failed|closed\t<why>`.
fn status(s: &str) {
    #[cfg(windows)]
    if let Some(report) = local().report.get() {
        report(match s {
            "connecting" => ViewEvent::Connecting,
            "waiting" => ViewEvent::Waiting,
            "connected" | "resumed" => ViewEvent::Connected,
            "paused" => ViewEvent::Paused,
            _ => unreachable!("unexpected lifecycle state"),
        });
        return;
    }
    println!("@status {s}");
}

fn closed_status(why: String) {
    emit_event(ViewEvent::Closed(why));
}

fn route_status(kind: net::PathKind, rtt: f64) {
    let measured = (kind != net::PathKind::None && rtt.is_finite() && rtt > 0.0)
        .then(|| (rtt * 10.0).round().max(1.0) as u32);
    #[cfg(windows)]
    if let Some(report) = local().report.get() {
        report(ViewEvent::Route(kind, measured));
        return;
    }
    println!("@status route\t{}\t{}", path_kind_code(kind), format_rtt_wire(kind, rtt));
}

/// The hello's virtual display part, asking for the display this window was
/// popped out for (if any) instead of the last one this device watched.
fn hello_vdisplay(device: &str, read_only: bool, rejoin: bool) -> crate::proto::VdisplayHello {
    let mut hello = crate::quality::build_vdisp_hello(device, read_only);
    hello.rejoin = rejoin;
    if let Some(display) = window::pinned_display() {
        hello.last_display_id = display;
    }
    hello
}

#[cfg(windows)]
fn normalize_hevc_caps(raw: u8) -> u8 {
    if raw & CAN_HEVC == 0 { 0 } else { raw & (CAN_HEVC | CAN_HEVC444) }
}

fn require_h264(caps: &watch::Sender<u8>) {
    caps.send_if_modified(|bits| {
        let before = *bits;
        *bits &= !(CAN_HEVC | CAN_HEVC444);
        *bits != before
    });
}

fn desktop_hello(
    caps: &mut watch::Receiver<u8>,
    proof: String,
    quality: crate::proto::Quality,
    vdisplay: crate::proto::VdisplayHello,
    restore_vdisplays: Vec<crate::proto::VdisplaySpec>,
) -> Msg {
    let caps = *caps.borrow_and_update();
    match local().child_grant.lock().unwrap().as_ref() {
        Some(grant) => Msg::PrivateHello { caps, proof, quality, vdisplay, grant: grant.clone() },
        None if caps & crate::proto::CAN_VDISPLAY_MEMORY != 0 =>
            Msg::HelloWithVdisplayMemory { caps, proof, quality, vdisplay, restore_vdisplays },
        None => Msg::Hello { caps, proof, quality, vdisplay },
    }
}

/// What a window popped out of this one needs to start a session of its own.
struct DetachSpec {
    device: String,
    key: PathBuf,
    addr: Vec<SocketAddr>,
    via: Vec<RelayUrl>,
    relay: Vec<RelayUrl>,
    no_public: bool,
    relay_only: bool,
    read_only: bool,
    lobby_issuer: Option<EndpointId>,
    #[cfg(windows)]
    caps: std::sync::OnceLock<watch::Receiver<u8>>,
}

#[derive(Default)]
pub(crate) struct ViewLocal {
    #[cfg(windows)]
    node: std::sync::OnceLock<crate::lobby::ViewerSource>,
    spec: std::sync::OnceLock<Arc<DetachSpec>>,
    opening: Mutex<Vec<String>>,
    popouts: AtomicBool,
    pub(crate) private_switch: AtomicBool,
    child_grant: Mutex<Option<String>>,
    private_epoch: AtomicU64,
    picture_epoch: AtomicU64,
    present: Mutex<()>,
    hub: crate::popout_link::ParentHub,
    #[cfg(windows)]
    pub(crate) terminal: std::sync::OnceLock<(EndpointId, String)>,
    #[cfg(windows)]
    pub(crate) report: std::sync::OnceLock<Arc<dyn Fn(ViewEvent) + Send + Sync>>,
}

pub(crate) fn local() -> Arc<ViewLocal> {
    #[cfg(windows)]
    { window::current_instance().local.clone() }
    #[cfg(not(windows))]
    {
        // The macOS viewer remains a standalone process.
        static LOCAL: std::sync::LazyLock<Arc<ViewLocal>> = std::sync::LazyLock::new(Default::default);
        LOCAL.clone()
    }
}

#[cfg(windows)]
pub(crate) struct LobbyLaunch {
    pub source: crate::lobby::ViewerSource,
    pub plan: DialPlan,
    pub click_at: Instant,
    pub gpu_cache: Option<ViewerGpuCache>,
    pub report: Arc<dyn Fn(ViewEvent) + Send + Sync>,
    pub register: Box<dyn FnOnce(window::ViewerWindowHandle) -> bool>,
}

#[cfg(windows)]
pub(crate) fn run_lobby(a: ViewArgs, launch: LobbyLaunch) -> Result<()> {
    anyhow::ensure!(!a.proof_stdin && !a.private_display && !a.popout_pipe, "stdin options require a standalone viewer");
    connection::run_windows(&a, Some(launch))
}

pub(crate) enum ViewEvent {
    Connecting, Waiting, Connected, Paused, Closed(String),
    Route(net::PathKind, Option<u32>),
}

impl ViewEvent {
    /// Decodes a `@status` payload (`word` and optional tab-delimited `text`) into a typed event.
    #[cfg_attr(all(windows, not(test)), allow(dead_code))]
    pub(crate) fn parse_status(word: &str, text: &str) -> Option<Self> {
        match word {
            "connecting" => Some(Self::Connecting),
            "waiting" => Some(Self::Waiting),
            "connected" | "resumed" => Some(Self::Connected),
            "paused" => Some(Self::Paused),
            "closed" => Some(Self::Closed(text.to_string())),
            "route" => {
                let (kind_str, rtt_str) = text.split_once('\t')?;
                let kind = match kind_str {
                    "none" => net::PathKind::None,
                    "direct" => net::PathKind::Direct,
                    "relay" => net::PathKind::Relay,
                    "public" => net::PathKind::Public,
                    _ => return None,
                };
                let rtt = if kind == net::PathKind::None || rtt_str == "-" {
                    None
                } else {
                    rtt_str
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .map(|v| (v * 10.0).round().max(1.0) as u32)
                };
                Some(Self::Route(kind, rtt))
            }
            _ => None,
        }
    }
}


/// One child per display in this parent session, including paused children.
#[derive(Debug, PartialEq, Eq)]
enum PopoutAction { Start, Pending, Existing(u32) }

fn reserve_popout(slots: &mut Vec<String>, display: &str, tracked: impl FnOnce() -> Option<u32>) -> PopoutAction {
    if slots.iter().any(|d| d == display) { return PopoutAction::Pending; }
    if let Some(pid) = tracked() { return PopoutAction::Existing(pid); }
    slots.push(display.to_owned());
    PopoutAction::Start
}

/// Open or bring forward this exact display's window; never switch the main picture.
pub fn detach_display(display: String, label: String, private_intent: bool) {
    if !can_detach_display() || display.is_empty() { return; }
    let epoch = local().private_epoch.load(Ordering::Acquire);
    let (selected, monitors) = window::monitors_list();
    let Some(idx) = monitors.iter().position(|m| m.id == display) else { return };
    if window::pending_privacy() == Some(false) { return; }
    let private = private_intent || window::privacy_physical() || window::pending_privacy() == Some(true);
    if private && !private_target(&monitors[idx], idx == selected) { return; }
    let action = reserve_popout(&mut local().opening.lock().unwrap_or_else(|e| e.into_inner()), &display,
        || window::tracked_child(&display));
    match action {
        PopoutAction::Pending => return,
        PopoutAction::Existing(pid) => { window::focus_tracked_child(pid, &display); return; }
        PopoutAction::Start => {}
    }
    let hold = Opening(display.clone());
    if std::thread::Builder::new()
        .name("pop-out".into())
        .spawn(crate::session_log::worker(move || {
            let hold = hold;
            let result = if private {
                window::preparing_display(&label, |cancelled| open_private_display(&hold.0, &label, epoch, cancelled))
            } else {
                detach_in(&hold.0, &label, None, &|| false).map(|_| ())
            };
            if let Err(e) = result {
                log!("open a display window: {e:#}");
                window::mark_failed(&hold.0);
                drop(hold);
                if private { window::show_popout_error(&label, e.to_string()); }
            }
        }))
        .is_err()
    {
        window::mark_failed(&display);
    }
}


fn publish_popout_scope(confirmed: bool) {
    use crate::popout_link::{Mode, Scope};
    if window::detached() { return; }
    let (selected, monitors) = window::monitors_list();
    let targets = if window::privacy_physical() {
        monitors.into_iter().enumerate()
            .filter(|(idx, m)| private_target(m, *idx == selected))
            .map(|(_, m)| m.id)
            .collect()
    } else {
        monitors.into_iter().map(|m| m.id).collect()
    };
    local().hub.publish(Scope { mode: Mode::Ordinary, targets }, confirmed);
}

fn clear_private_popout() {
    local().private_epoch.fetch_add(1, Ordering::Release);
}

pub(crate) fn private_target(target: &crate::proto::MonitorDesc, current: bool) -> bool {
    target.is_virtual && !target.id.is_empty() && !current
}

fn open_private_display(display: &str, label: &str, epoch: u64, cancelled: &dyn Fn() -> bool) -> Result<()> {
    let expired = || local().private_epoch.load(Ordering::Acquire) != epoch;
    if cancelled() { return Ok(()); }
    if expired() { bail!("{}", tr("隐私会话已结束，请重新打开", "Privacy session changed; open the display again")); }
    let pid = match detach_in(display, label, None, &|| cancelled() || expired()) {
        Err(_) if cancelled() => return Ok(()),
        other => other?,
    };
    let deadline = Instant::now() + window::START_GRACE;
    loop {
        if cancelled() || expired() || Instant::now() >= deadline {
            window::cancel_starting_child(pid);
            if cancelled() { return Ok(()); }
            bail!("{}", tr("隐私副窗未能打开，主窗口不变", "The private window could not open; the main window is unchanged"));
        }
        match window::starting_child_shown(pid) {
            Some(true) => return Ok(()),
            Some(false) => std::thread::sleep(Duration::from_millis(150)),
            None => bail!("{}", private_start_failure(display, pid)),
        }
    }
}

/// Only accept a fixed failure marker from this launch; never show arbitrary log text.
fn private_start_failure(display: &str, pid: u32) -> &'static str {
    use std::io::Read;
    if let Some(spec) = local().spec.get() {
        let path = spec.key.with_file_name(format!("popout-{}.log", file_safe(display)));
        if let Ok(f) = std::fs::File::open(path) {
            let mut buf = Vec::new();
            let _ = f.take(64 * 1024).read_to_end(&mut buf);
            let marker = format!("@popout-capture-failed {pid}");
            if String::from_utf8_lossy(&buf).lines().any(|line| line == marker) {
                return capture_unavailable_text();
            }
        }
    }
    tr("副窗在显示画面前已退出，主窗口不变", "The secondary window exited before showing a picture; the main window is unchanged")
}

#[cfg(test)]
#[test]
fn repeat_popout_click_reuses_a_live_child_even_when_paused() {
    let mut opening = Vec::new();
    assert_eq!(reserve_popout(&mut opening, "v2", || None), PopoutAction::Start);
    assert_eq!(reserve_popout(&mut opening, "v2", || panic!("already opening")), PopoutAction::Pending);
    opening.clear(); // Now tracked, whether it has a picture or is waiting after a privacy switch.
    assert_eq!(reserve_popout(&mut opening, "v2", || Some(23)), PopoutAction::Existing(23));
    assert!(opening.is_empty());
    assert_eq!(reserve_popout(&mut opening, "v4", || None), PopoutAction::Start);
    assert_eq!(reserve_popout(&mut opening, "v2", || None), PopoutAction::Start); // old process actually exited
}

#[cfg(test)]
#[test]
fn private_popout_cancelled_or_closed_epoch_never_starts_a_child() {
    let epoch = local().private_epoch.load(Ordering::Acquire);
    assert!(open_private_display("B", "Display 2", epoch, &|| true).is_ok());
    assert!(open_private_display("B", "Display 2", epoch.wrapping_sub(1), &|| false).is_err());
}

struct Opening(String);
impl Drop for Opening {
    fn drop(&mut self) {
        local().opening.lock().unwrap_or_else(|e| e.into_inner()).retain(|id| id != &self.0);
        crate::toolbar::refresh();
    }
}

pub fn pending_popouts() -> Vec<String> {
    local().opening.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn can_detach_display() -> bool {
    local().spec.get().is_some() && local().popouts.load(Ordering::Acquire)
}

/// A display id as part of a file name: the host's device names carry `\`.
fn file_safe(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).take(64).collect()
}

/// A lobby session must ask its own node for the live route and for a proof of
/// a *new* ephemeral key. Never use the local settings key as a fallback.
fn lobby_popout(spec: Arc<DetachSpec>, issuer: EndpointId) -> Result<(DialPlan, SecretKey, String)> {
    // pipe::call bounds busy-pipe retries, not a stalled reply on an open
    // handle. Keep the user-facing deadline independent and bound stragglers.
    use tokio::sync::Semaphore;
    static IN_FLIGHT: Semaphore = Semaphore::const_new(4);
    let permit = IN_FLIGHT.try_acquire()
        .map_err(|_| anyhow!("local node is busy opening other display windows"))?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new().name("popout-node".into()).spawn(crate::session_log::worker(move || {
        let _permit = permit;
        let result = (|| {
            let wait = Duration::from_millis(500);
            let ask = |request: &str| {
                #[cfg(windows)]
                if let Some(source) = local().node.get() { return source.local_reply(request); }
                crate::node::call_here_with_wait(request, wait)
            };
            let reply = ask(&format!("dial\t{}", spec.device))?;
            let plan = parse_dial_reply(&reply).ok_or_else(|| anyhow!("local node did not return a route"))?;
            let key = SecretKey::generate();
            let reply = ask(&format!("proof\t{}", key.public()))?;
            let proof = reply.strip_prefix("ok\t").map(str::trim).filter(|p| !p.is_empty())
                .ok_or_else(|| anyhow!("local node did not issue a session proof"))?;
            if !same_popout_issuer(key.public(), proof, issuer) {
                bail!("display session proof does not match the parent device");
            }
            Ok((plan, key, proof.to_owned()))
        })();
        let _ = tx.send(result);
    }))?;
    rx.recv_timeout(Duration::from_secs(4)).map_err(|_| anyhow!("local node did not answer in time"))?
}

fn same_popout_issuer(session: EndpointId, proof: &str, issuer: EndpointId) -> bool {
    !proof.is_empty() && crate::ident::identify(session, proof).is_ok_and(|id| id == issuer)
}

fn detach_in(display: &str, label: &str, private_grant: Option<&str>, cancelled: &dyn Fn() -> bool) -> Result<u32> {
    use std::io::Write;
    let Some(spec) = local().spec.get().cloned() else { bail!("no session to open a window from") };
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    #[cfg(windows)]
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Pass the base host name; the detached window dynamically appends its
    // currently selected display label in `window::name()`.
    let title = if window::name().is_empty() {
        label.to_string()
    } else {
        window::name()
    };
    let mut args: Vec<String> = vec![
        "view".into(),
        spec.device.clone(),
        "--display".into(),
        display.into(),
        "--name".into(),
        title.clone(),
        "--key".into(),
        spec.key.display().to_string(),
    ];
    args.extend(["--parent".into(), window::this_window().to_string(), "--popout-pipe".into()]);
    if private_grant.is_some() { args.push("--private-display".into()); }
    if spec.read_only || !window::input() {
        args.push("--view-only".into());
    }
    let signed = spec.lobby_issuer.map(|issuer| lobby_popout(spec.clone(), issuer)).transpose()?;
    let (addr, via, relay, no_public) = match &signed {
        Some((plan, _, _)) => {
            args.push("--proof-stdin".into());
            (&plan.addrs, &plan.via, &plan.own, spec.no_public || !plan.public)
        }
        None => (&spec.addr, &spec.via, &spec.relay, spec.no_public),
    };
    for a in addr {
        args.extend(["--addr".into(), a.to_string()]);
    }
    for v in via.iter().filter(|v| !no_public || net::public_index(v).is_none()) {
        args.extend(["--via".into(), v.to_string()]);
    }
    for r in relay.iter().filter(|r| !no_public || net::public_index(r).is_none()) {
        args.extend(["--relay".into(), r.to_string()]);
    }
    if no_public {
        args.push("--no-public".into());
    }
    if spec.relay_only {
        args.push("--relay-only".into());
    }
    if window::is_closed() || cancelled() {
        bail!("{}", tr("打开副窗已取消", "Opening the display was cancelled"));
    }
    #[cfg(windows)]
    if let Some(caps) = spec.caps.get() {
        args.extend(["--hevc-caps".into(), normalize_hevc_caps(*caps.borrow()).to_string()]);
    }
    log!("a window for {title} ({label}): {}", args.join(" "));
    // The window's own output goes to `popout-<display>.log`, as the lobby's
    // windows have theirs: a window that dies at once leaves the reason there,
    // and a second display's window does not truncate the first one's.
    let name = format!("popout-{}.log", file_safe(display));
    let mut out = std::fs::File::create(spec.key.with_file_name(name))?;
    let mut cmd = std::process::Command::new(crate::install::live_exe()?);
    cmd.args(&args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::from(out.try_clone()?))
        .stderr(std::process::Stdio::from(out.try_clone()?));
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let spawned = cmd.spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => {
            let _ = writeln!(out, "spawn failed: {e:#}");
            return Err(e.into());
        }
    };
    if signed.is_some() || private_grant.is_some() {
        let write_res = (|| -> Result<()> {
            let input = child.stdin.as_mut().ok_or_else(|| anyhow!("missing session pipe"))?;
            if let Some(grant) = private_grant { writeln!(input, "{grant}")?; }
            if let Some((_, key, proof)) = signed {
                let hex: String = key.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
                writeln!(input, "{hex}\n{proof}")?;
            }
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    }
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
        unsafe {
            let _ = AllowSetForegroundWindow(child.id());
        }
    }
    let pid = child.id();
    let pipe = match local().hub.writer(child.stdin.take().ok_or_else(|| anyhow!("missing window state pipe"))?) {
        Ok(pipe) => pipe,
        Err(e) => { let _ = child.kill(); let _ = child.wait(); return Err(e); }
    };
    window::track_detached(display.to_string(), child, pipe);
    Ok(pid)
}

/// Cancel only this viewer's pending setup; standalone sessions have no Lobby cancel handle.
async fn while_open<F: std::future::Future>(conn: Option<&Connection>, f: F) -> Result<F::Output> {
    #[cfg(windows)]
    if let Some(view) = window::bound_handle() {
        return tokio::select! { biased; _ = view.cancelled() => {
            if let Some(conn) = conn { let (code, why) = session::viewer_close(!view.failed()); conn.close(code.into(), why); }
            Err(anyhow!("viewer closed"))
        }, value = f => Ok(value) };
    }
    let _ = conn;
    Ok(f.await)
}

pub fn run(a: ViewArgs) -> Result<()> {
    let key = a.key.clone().unwrap_or_else(net::default_key_path);
    let prefs = crate::store::Settings::load_read_only(&crate::store::settings_path(&key))?;
    crate::i18n::set_pref(prefs.language);
    crate::theme::set_axes(prefs.theme_axes);
    crate::theme::set_pref(prefs.theme);
    #[cfg(target_os = "macos")]
    crate::macviewer::init_keys(&key);
    #[cfg(windows)]
    window::init_hotkeys(&key);
    let r = run_inner(&a);
    if let Err(e) = &r {
        println!("@status failed\t{e:#}");
    }
    r
}

/// Interactive preview of the session control window (no network or keyboard hook).
#[cfg(feature = "preview")]
pub fn run_preview(name: &str, no_display: bool, start_full: bool) -> Result<()> {
    let key = net::default_key_path();
    crate::i18n::init_from_key(&key);
    crate::theme::init_from_key(&key);
    window::set_preview_mode();

    let (stamped_tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<StampedMsg>();
    let ctrl_tx = CtrlTx::new(stamped_tx.clone(), Instant::now());
    let (plain_tx, mut plain_rx) = tokio::sync::mpsc::unbounded_channel::<Msg>();
    std::thread::Builder::new().name("preview-plain-fwd".into()).spawn(crate::session_log::worker(move || {
        while let Some(m) = plain_rx.blocking_recv() {
            if stamped_tx.send(StampedMsg::plain(m)).is_err() {
                break;
            }
        }
    }))?;
    let state = window::WindowState::new(ctrl_tx, (1920, 1080), true, false);
    crate::quality::start("preview-device", None, None);
    crate::quality::connect(plain_tx.clone());
    crate::quality::set_streaming(
        (2560, 1440),
        crate::proto::Streaming { fps: 120, max_kbps: 25_000, can444: true, yuv444: false, detached_display_supported: false, private_primary_switch: false, multi_touch_supported: false, host_mac: false },
    );
    let _ = crate::audio::config::start("preview-device");
    crate::audio::config::connect(plain_tx);
    crate::audio::config::on_host_audio_state(70, false);

    let initial_monitors = if no_display {
        Vec::new()
    } else {
        vec![
            crate::proto::MonitorDesc {
                name: "DISPLAY1".into(),
                id: "phys-1".into(),
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
                primary: true,
                rotation: 0,
                hz: 144,
                is_virtual: false,
                kind: 0,
                slot: 0,
                dpi_percent: 150, dpi_min_percent: 100, dpi_max_percent: 300,
                protected: false,
                is_privacy_auto: false,
            },
            crate::proto::MonitorDesc {
                name: "DISPLAY2".into(),
                id: "virt-1".into(),
                x: 2560,
                y: 0,
                width: 1920,
                height: 1080,
                primary: false,
                rotation: 0,
                hz: 120,
                is_virtual: true,
                kind: crate::proto::VDISP_KIND_TEMP,
                slot: 1,
                dpi_percent: 100, dpi_min_percent: 100, dpi_max_percent: 300,
                protected: false,
                is_privacy_auto: false,
            },
        ]
    };
    window::set_vdriver_status(crate::proto::VDRIVER_INSTALLED, String::new());
    window::set_monitors(0, &initial_monitors);
    window::set_no_display(no_display);
    let initial_windows = if no_display {
        Vec::new()
    } else {
        vec![
            crate::proto::WindowDesc {
                hwnd: 0x1001,
                app_key: "code".into(),
                app_name: "VS Code".into(),
                title: "toolbar.rs — remote-control".into(),
                monitor: 1,
                minimized: false,
                ..Default::default()
            },
            crate::proto::WindowDesc {
                hwnd: 0x1002,
                app_key: "explorer".into(),
                app_name: crate::i18n::tr("文件", "Explorer").into(),
                title: crate::i18n::tr("项目文档 — 文件资源管理器", "Project Docs — File Explorer").into(),
                monitor: 1,
                minimized: false,
                ..Default::default()
            },
            crate::proto::WindowDesc {
                hwnd: 0x1003,
                app_key: "msedge".into(),
                app_name: "Edge".into(),
                title: crate::i18n::tr("设计规范参考 - Microsoft Edge", "Design Spec - Microsoft Edge").into(),
                monitor: 0,
                minimized: false,
                ..Default::default()
            },
            crate::proto::WindowDesc {
                hwnd: 0x1004,
                app_key: "wechat".into(),
                app_name: crate::i18n::tr("微信", "WeChat").into(),
                title: crate::i18n::tr("微信", "WeChat").into(),
                monitor: 0,
                minimized: false,
                ..Default::default()
            },
        ]
    };
    window::set_remote_windows(initial_windows.clone());

    toolbar::update(
        toolbar::Tone::Good,
        crate::i18n::tr("局域网直连 · 3 ms", "LAN direct · 3 ms").into(),
        vec![
            (crate::i18n::tr("线路", "Route").into(), crate::i18n::tr("局域网直连", "LAN direct").into()),
            (crate::i18n::tr("延迟", "Latency").into(), "3 ms".into()),
            (crate::i18n::tr("画面", "Video").into(), "2560×1440 · 120 fps".into()),
            (crate::i18n::tr("码率", "Bitrate").into(), "14.2 Mbps".into()),
            (crate::i18n::tr("编码", "Codec").into(), "HEVC (NVENC)".into()),
            (crate::i18n::tr("丢包", "Loss").into(), "0.0%".into()),
        ],
        false,
    );

    std::thread::Builder::new().name("preview-view-ctl".into()).spawn(crate::session_log::worker(move || {
        let mut mons = initial_monitors;
        let mut wins = initial_windows;
        let mut idx = 0usize;
        let mut next_id = 2u32;
        while let Some(stamped) = rx.blocking_recv() {
            match stamped.msg {
                Msg::SelectMonitor { index } => {
                    if (index as usize) < mons.len() {
                        idx = index as usize;
                        window::set_monitors(idx, &mons);
                    }
                }
                Msg::WatchWindows { mode } => {
                    if mode >= crate::proto::WIN_WATCH_LIST {
                        window::set_remote_windows(wins.clone());
                    }
                }
                Msg::MoveWindowToMonitor { hwnd, monitor } => {
                    if let Some(pos) = wins.iter().position(|w| w.hwnd == hwnd) {
                        let mut w = wins.remove(pos);
                        w.monitor = monitor;
                        w.minimized = false;
                        wins.insert(0, w);
                        window::set_remote_windows(wins.clone());
                    }
                }
                Msg::VirtualDisplayCreate { width, height, hz, auto, .. } => {
                    let id = format!("virt-{next_id}");
                    next_id += 1;
                    mons.push(crate::proto::MonitorDesc {
                        name: format!("DISPLAY{}", mons.len() + 1),
                        id,
                        x: 0,
                        y: 0,
                        width: width.into(),
                        height: height.into(),
                        primary: mons.is_empty(),
                        rotation: 0,
                        hz,
                        is_virtual: true,
                        kind: if auto { crate::proto::VDISP_KIND_AUTO } else { crate::proto::VDISP_KIND_TEMP },
                        slot: mons.len() as u8,
                        dpi_percent: 100, dpi_min_percent: 100, dpi_max_percent: 300,
                        protected: false,
                        is_privacy_auto: false,
                    });
                    idx = mons.len() - 1;
                    window::set_no_display(false);
                    window::set_monitors(idx, &mons);
                    let pic = window::picture();
                    if !pic.is_invalid() {
                        unsafe {
                            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(pic), None, false);
                        }
                    }
                }
                Msg::VirtualDisplayClose { id } => {
                    mons.retain(|m| m.id != id);
                    if idx >= mons.len() {
                        idx = mons.len().saturating_sub(1);
                    }
                    window::set_monitors(idx, &mons);
                    if mons.is_empty() {
                        window::set_no_display(true);
                    }
                }
                Msg::VirtualDisplayDriverInstall => {
                    window::set_vdriver_status(crate::proto::VDRIVER_INSTALLED, String::new());
                }
                Msg::Audio(cfg) => {
                    if cfg.host_volume <= 100 {
                        crate::audio::config::on_host_audio_state(cfg.host_volume, cfg.host_volume == 0);
                    }
                }
                _ => {}
            }
        }
    }))?;

    let _pic = window::create(state, name, (1180, 700))?;
    if start_full {
        window::toggle_fullscreen();
    }
    window::run_loop();
    Ok(())
}

/// How long the window stays open to show why the connection ended.
const CLOSED_NOTICE: Duration = Duration::from_secs(2);

pub use crate::net::close_text;

fn capture_unavailable_text() -> &'static str {
    tr("已找到指定的虚拟屏，但被控端未能开始抓取这块屏的画面", "The requested virtual display was found, but the host could not start capturing it")
}

fn capture_interrupted_text() -> &'static str {
    tr("被控端对这块虚拟屏的画面采集已中断", "The host stopped capturing the requested virtual display")
}

/// A deferred paint can be the first visible picture, even if no more packets arrive.
fn note_first_present(shown: bool, first: &Once, on_first: impl FnOnce()) {
    if shown {
        first.call_once(on_first);
    }
}

fn send_rx_event(sh: &Shared, ev: rc_viewer::video_rx::RxEvent) -> bool {
    sh.rx_events.lock().unwrap().as_ref().is_some_and(|tx| tx.send(ev).is_ok())
}

fn maybe_request_key(sh: &Shared, last_key_req: &mut Option<Instant>, now: Instant) {
    if last_key_req.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(300)) {
        *last_key_req = Some(now);
        if !send_rx_event(sh, rc_viewer::video_rx::RxEvent::RestartEpoch(None)) {
            let _ = sh.ctrl.send(Msg::NeedKey { epoch: 0 });
        }
    }
}

// A detached window survives a privacy transition, but none of its old pixels may.

pub(crate) fn popout_picture_wait(waiting: bool) {
    let state = local();
    let _guard = state.present.lock().unwrap();
    let old = local().picture_epoch.load(Ordering::Relaxed);
    if (old & 1 != 0) != waiting {
        local().picture_epoch.store(old.wrapping_add(1), Ordering::Release);
        #[cfg(windows)]
        crate::view_scale::unpublish(crate::window::picture());
    }
}

// Serialize only the final detached-window pixel consumer against permission changes.
// Checking before decode is not enough: Present can wait and a resize reuses the last image.
fn with_current_picture<T>(detached: bool, epoch: u64, f: impl FnOnce() -> T) -> Option<T> {
    let state = local();
    let _guard = detached.then(|| state.present.lock().unwrap());
    (!detached || (epoch & 1 == 0 && local().picture_epoch.load(Ordering::Acquire) == epoch)).then(f)
}

#[test]
fn popout_picture_rejects_pre_transition_and_paused_frames_after_reopen() {
    let old = local().picture_epoch.load(Ordering::Acquire);
    assert_eq!(with_current_picture(true, old, || 1), Some(1));
    popout_picture_wait(true);
    let waiting = local().picture_epoch.load(Ordering::Acquire);
    popout_picture_wait(true);
    assert_eq!(local().picture_epoch.load(Ordering::Acquire), waiting);
    assert_eq!(with_current_picture(true, waiting, || 2), None);
    popout_picture_wait(false);
    let new = local().picture_epoch.load(Ordering::Acquire);
    assert_ne!(old, new);
    assert_eq!(with_current_picture(true, old, || 3), None);
    assert_eq!(with_current_picture(true, new, || 4), Some(4));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn hevc_hint_keeps_only_supported_codec_combinations() {
        for (raw, expected) in [(0, 0), (1, 1), (2, 0), (3, 3), (255, 3), (0x81, 1), (0x82, 0)] {
            assert_eq!(normalize_hevc_caps(raw), expected);
        }
    }

    #[cfg(windows)]
    #[test]
    fn view_cli_distinguishes_absent_and_explicit_hevc_caps() {
        use clap::Parser;
        let id = SecretKey::from_bytes(&[1; 32]).public().to_string();
        let parse = |extra: &[&str]| {
            let cli = crate::Cli::try_parse_from(["remote-control", "view", id.as_str()].into_iter().chain(extra.iter().copied()))?;
            let Some(crate::Cmd::View(a)) = cli.cmd else { panic!("not a view command") };
            Ok::<_, clap::Error>(a.hevc_caps)
        };
        assert_eq!(parse(&[]).unwrap(), None);
        assert_eq!(parse(&["--hevc-caps", "0"]).unwrap(), Some(0));
        assert_eq!(parse(&["--hevc-caps=1"]).unwrap(), Some(1));
        assert_eq!(parse(&["--hevc-caps", "3"]).unwrap(), Some(3));
        assert!(parse(&["--hevc-caps"]).is_err());
        assert!(parse(&["--hevc-caps=256"]).is_err());
        assert!(parse(&["--hevc-caps=abc"]).is_err());
    }

    #[test]
    fn popout_requires_a_new_session_proof_from_the_parent_device() {
        let owner = SecretKey::from_bytes(&[1; 32]);
        let unrelated = SecretKey::from_bytes(&[2; 32]);
        let parent = SecretKey::from_bytes(&[3; 32]).public();
        let child = SecretKey::from_bytes(&[4; 32]).public();
        let parent_proof = crate::ident::issue(&owner, parent);
        let child_proof = crate::ident::issue(&owner, child);
        assert!(same_popout_issuer(child, &child_proof, owner.public()));
        assert!(!same_popout_issuer(child, &parent_proof, owner.public()));
        assert!(!same_popout_issuer(child, &crate::ident::issue(&unrelated, child), owner.public()));
        assert!(!same_popout_issuer(child, "", owner.public()));
    }

    #[test]
    fn first_actual_present_is_recorded_once_even_after_a_skip() {
        let first = Once::new();
        let mut count = 0;
        note_first_present(false, &first, || count += 1);
        assert!(!first.is_completed());
        assert_eq!(count, 0);
        note_first_present(true, &first, || count += 1);
        assert!(first.is_completed());
        note_first_present(true, &first, || count += 1);
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn software_fallback_renegotiates_h264_once_and_preserves_noncodec_caps() {
        let kept = crate::proto::CAN_LOCK_KEYS | crate::proto::CAN_PRIVATE_POPOUT;
        let hw = kept | CAN_HEVC | CAN_HEVC444;
        let (caps, mut rx) = watch::channel(hw);
        let send_hello = |rx: &mut watch::Receiver<u8>| {
            let wire = desktop_hello(rx, "proof".into(), Default::default(), Default::default(), vec![]).encode();
            match Msg::decode(&wire[4..]).unwrap() {
                Msg::Hello { caps, proof, .. } | Msg::PrivateHello { caps, proof, .. } => {
                    assert_eq!(proof, "proof");
                    caps
                }
                other => panic!("unexpected hello: {other:?}"),
            }
        };
        assert_eq!(send_hello(&mut rx), hw);
        require_h264(&caps);
        assert!(rx.has_changed().unwrap());
        rx.changed().await.unwrap();
        assert_eq!(send_hello(&mut rx), kept);
        require_h264(&caps);
        assert!(!rx.has_changed().unwrap());
        assert_eq!(send_hello(&mut rx), kept); // Later network reconnect.
    }
}
