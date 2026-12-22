//! Active desktop control session (`rc/desktop/3`): control stream + video FEC/reorder + input.

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    future::Future,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use iroh::{
    Endpoint, EndpointId, RelayUrl, SecretKey,
    endpoint::{Connection, ConnectionError, RecvStream, SendStream},
};
use rc_ident::proof::{DeviceProof, unix_now};
use rc_net::net::{
    FastRtt, PathId, PathKind, has_self_hosted_relay, is_lan, public_index, public_relays,
    selected_path, self_hosted_relays, transport_config,
};
#[cfg(test)]
use rc_net::read_msg;
use rc_net::frame::read_msg_into;
use rc_net::referee::{
    ActiveDemand, DeliverySnapshot, PathReferee, RefereeDecision, candidates_from_conn,
    initial_path_id,
};
use rc_net::select::same_relay;
use rc_proto::{
    i18n::{is_english, tr, tr_for},
    proto::{
        ALPN, AudioCfg, CAN_HEVC, CLOSE_BUSY, CLOSE_DENIED, CLOSE_DISCONNECTED, CLOSE_HANDOFF,
        CLOSE_CAPTURE_FAILED, CLOSE_DISPLAY_UNAVAILABLE, CLOSE_LOCKED, CLOSE_NO_ANSWER, CLOSE_NO_DIRECT, CLOSE_NOT_MET, CLOSE_SHUTDOWN,
        CLOSE_STOPPED, CLOSE_TAKEN_OVER, CLOSE_USER_EXIT, CLOSE_PRIVACY_REBIND, CLOSE_LAYOUT_BUSY,
        CLOSE_REPLACED, CursorImage, HINT_ELEVATED, HINT_LOCKED, HINT_MAC_PERMISSION,
        HINT_NO_DISPLAY, HINT_NONE, HINT_RDP, HINT_UAC, Msg, Quality, STREAM_AUDIO, STREAM_AUX,
        STREAM_CLIPBOARD, STREAM_KEYFRAME,
        THROTTLE_AWAY, VdisplayHello, WIN_WATCH_FULL,
    },
    reorder::Delivered,
};
use serde::Serialize;
use tokio::sync::{mpsc, watch};

use crate::control::{InputCoalescer, MousePacer, StampedMsg, WheelPolicy, encode_stamped_batch, is_common_input};
use crate::video_rx::{self, FramePush, RxEvent, Sample};

/// A one-shot local capability for precisely one picture from one reader. In particular,
/// a delayed platform output never looks up the currently active connection.
pub struct KeyOutputReceipt {
    reader: mpsc::WeakUnboundedSender<RxEvent>,
    epoch: u32,
    frame: u32,
}

impl KeyOutputReceipt {
    fn new(reader: &mpsc::UnboundedSender<RxEvent>, epoch: u32, frame: u32) -> Self {
        Self { reader: reader.downgrade(), epoch, frame }
    }
    /// Arm the exact async decoder's bounded output deadline, not a network loss.
    pub fn watch_output(&self) {
        if let Some(tx) = self.reader.upgrade() {
            let _ = tx.send(RxEvent::WatchKeyOutput { epoch: self.epoch, frame: self.frame });
        }
    }
    pub fn decoded(self) {
        if let Some(tx) = self.reader.upgrade() {
            let _ = tx.send(RxEvent::KeyDecoded { epoch: self.epoch, frame: self.frame });
        }
    }
}

/// Callbacks from Rust engine/session into platform UI (Kotlin/Swift) or tests.
pub trait Callback: Send + Sync + 'static {
    fn on_devices_updated(&self, devices_json: &str);
    fn on_file_pending(&self, _json: &str) {}
    fn on_file_transfers_updated(&self, _json: &str) {}
    fn on_session_state(&self, session_token: u64, state: &str, message: &str);
    fn on_stream_info(&self, session_token: u64, width: i32, height: i32, encoder: &str, fps: i32, max_kbps: i32);
    fn on_monitors(&self, session_token: u64, monitors_json: &str, current_index: i32);
    fn on_windows(&self, session_token: u64, windows_json: &str);
    fn on_app_icon(&self, session_token: u64, app_key: &str, png: &[u8]);
    fn on_window_thumb(&self, session_token: u64, hwnd: u64, png: &[u8]);
    fn on_stats(&self, session_token: u64, fps: i32, kbps: i32, rtt_ms: i32, path_kind: &str);
    fn on_hint(&self, session_token: u64, code: i32, message: &str);
    fn on_notice(&self, session_token: u64, message: &str);
    fn on_cursor_shape(
        &self,
        session_token: u64,
        id: i32,
        width: i32,
        height: i32,
        disp_w: i32,
        disp_h: i32,
        hot_x: i32,
        hot_y: i32,
        rgba: &[u8],
    );
    fn on_cursor_use(&self, session_token: u64, id: i32);
    fn on_cursor_hidden(&self, session_token: u64);
    fn on_cursor_meta(&self, session_token: u64, kind: i32);
    /// A reply for a tap, or (seq, field) = (0, 0) to clear state on same-token takeover.
    fn on_ime_target(&self, _token: u64, _seq: u32, _field: u32) {}
    fn on_cursor_pos(&self, session_token: u64, visible: bool, x: i32, y: i32);
    // Optional on platforms that do not implement game mouse (e.g. the iOS C callback).
    fn on_relative_mouse(&self, _session_token: u64, _active: bool) {}
    fn on_touch_capability(&self, _token: u64, _supported: bool) {}
    /// The host is a Mac (`Streaming::host_mac`): the viewer shows its Mac controls.
    fn on_host_mac(&self, _token: u64, _mac: bool) {}
    fn on_vdriver_status(&self, session_token: u64, status: i32, error: &str);
    fn on_vdisplay_error(&self, session_token: u64, message: &str);
    fn on_vdisplay_pref(&self, session_token: u64, pref_json: &str);
    fn on_audio_state(&self, session_token: u64, audio_json: &str);
    fn on_audio_pcm(&self, session_token: u64, sample_rate: i32, channels: i32, pcm16: &[u8]);
    fn on_route_changed(&self, session_token: u64, relay_only: bool);
    fn on_privacy_screen_state(&self, _token: u64, _on: bool, _error: &str, _allowed: bool, _physical: bool) {}
    fn on_lock_state(&self, _token: u64, _locked: bool, _can_unlock: bool) {}
    fn on_unlock_result(&self, _token: u64, _ok: bool, _reason: u8) {}
    fn on_gamepad_rumble(&self, _session_token: u64, _slot: i32, _large_motor: i32, _small_motor: i32) {}
    fn on_gamepad_driver_status(&self, _session_token: u64, _status: i32, _error: &str) {}
    /// Remote clipboard payload received from host (`format`: 1 = UTF-8 text, 2 = PNG image).
    fn on_clipboard(&self, _session_token: u64, _format: u8, _data: &[u8]) {}
    /// Optional output-aware bridge. Old/synchronous adapters retain their original callback.
    fn on_key_video_frame(&self, token: u64, codec: i32, w: i32, h: i32, host_us: i64, data: &[u8], receipt: KeyOutputReceipt) {
        self.on_video_frame(token, codec, true, w, h, host_us, data);
        receipt.decoded();
    }
    /// `codec`: 0 = H.264, 1 = HEVC
    fn on_video_frame(
        &self,
        session_token: u64,
        codec: i32,
        key: bool,
        width: i32,
        height: i32,
        host_us: i64,
        data: &[u8],
    );
}

pub struct VdisplayHook {
    pub build_hello: Arc<dyn Fn() -> VdisplayHello + Send + Sync>,
    pub on_active_display_id: Arc<dyn Fn(&str) + Send + Sync>,
    pub on_monitors: Arc<dyn Fn(&[rc_proto::proto::MonitorDesc]) -> BTreeMap<String, u16> + Send + Sync>,
    pub on_vdisplay_error: Arc<dyn Fn() + Send + Sync>,
    pub save_monitor_dpi: Arc<dyn Fn(&str, u16) + Send + Sync>,
}

pub struct AudioHook {
    pub build_cfg: Arc<dyn Fn() -> AudioCfg + Send + Sync>,
    pub runtime: Arc<crate::audio::AudioRuntime>,
    pub on_active_rate: Arc<dyn Fn(u32) + Send + Sync>,
    pub on_host_audio_state: Arc<dyn Fn(u8, bool) + Send + Sync>,
}

pub type SessionEndpointFactory = Arc<
    dyn Fn(
            SecretKey,
            Vec<RelayUrl>,
            Vec<RelayUrl>,
            bool,
            String,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<Endpoint>> + Send>>
        + Send
        + Sync,
>;

pub struct NetHook {
    pub create_session_endpoint: SessionEndpointFactory,
    pub learn_relays: Arc<dyn Fn(&[RelayUrl]) + Send + Sync>,
}

#[derive(Serialize)]
struct MonitorJson<'a> {
    index: usize,
    name: &'a str,
    id: &'a str,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    primary: bool,
    rotation: u16,
    hz: u16,
    is_virtual: bool,
    kind: u8,
    slot: u8,
    dpi_percent: u16,
    dpi_min_percent: u16,
    dpi_max_percent: u16,
    dpi_steps: &'static [u16],
}

fn dpi_steps(m: &rc_proto::proto::MonitorDesc) -> &'static [u16] {
    let steps = rc_proto::proto::DPI_SCALE_STEPS;
    if m.dpi_percent == 0 || m.dpi_min_percent == 0 || m.dpi_max_percent < m.dpi_min_percent {
        return &[];
    }
    &steps[steps.partition_point(|&d| d < m.dpi_min_percent)..steps.partition_point(|&d| d <= m.dpi_max_percent)]
}

#[derive(Serialize)]
struct WindowJson<'a> {
    hwnd: u64,
    app_key: &'a str,
    app_name: &'a str,
    title: &'a str,
    monitor: u8,
    minimized: bool,
    rx: f32,
    ry: f32,
    rw: f32,
    rh: f32,
}

#[derive(Clone)]
struct SessionViewState {
    quality: Quality,
    focus_window: Option<u64>,
    watch_windows: u8,
}

/// The computer's direct addresses, the own relays and the computer's relays,
/// read again at each dial (they change with the network).
pub type PeerCandidates = Arc<dyn Fn() -> (Vec<SocketAddr>, Vec<RelayUrl>, Vec<RelayUrl>) + Send + Sync>;

/// Tracks a requested initial capture before input is permitted on this session.
struct InitialDisplay {
    id: String,
    reported: bool,
    failed: bool,
}

impl InitialDisplay {
    /// A legacy connection that started on the wrong display cannot subsequently
    /// prove that all of its in-flight frames came from the requested display.
    fn observe(&mut self, active: Option<&str>) {
        self.reported = active == Some(self.id.as_str());
        self.failed |= !self.reported;
    }
}

type DisplaySelection = Arc<Mutex<Option<InitialDisplay>>>;

fn fail_pending_display(selection: &DisplaySelection) -> bool {
    let mut pending = selection.lock().unwrap();
    let Some(display) = pending.as_mut() else { return false };
    display.failed = true;
    true
}

pub struct ActiveSession {
    pub token: u64,
    pub target: EndpointId,
    initial_display: DisplaySelection,
    pub generation: u64,
    ctrl_tx: mpsc::UnboundedSender<Msg>,
    input_tx: mpsc::UnboundedSender<StampedMsg>,
    clip_tx: mpsc::UnboundedSender<(u8, Vec<u8>)>,
    route_tx: mpsc::UnboundedSender<bool>,
    can_hevc: watch::Sender<bool>,
    view_state: Arc<Mutex<SessionViewState>>,
    cancel: Arc<AtomicBool>,
    conn: Arc<Mutex<Option<Connection>>>,
    /// The session's own endpoint (只走中转 only; 自动 uses the lobby's).
    ep: Arc<Mutex<Option<Endpoint>>>,
    /// Network changed: a redial waiting out its backoff tries at once.
    net_change: Arc<tokio::sync::Notify>,
    /// Latest requested wire throttle, including the special background pause value.
    throttle: Arc<AtomicU8>,
    /// The app is in the background: the host pauses the picture
    /// (`THROTTLE_AWAY`) and the pings slow down.
    away: Arc<watch::Sender<bool>>,
    // Set once before a preliminary focus. Its delayed reports may arrive even after
    // the UI abandons the operation, so only a new session re-enables automatic saves.
    suppress_display_save: AtomicBool,
    audio_runtime: Arc<crate::audio::AudioRuntime>,
    start_instant: Instant,
    task: tokio::task::JoinHandle<()>,
}

impl ActiveSession {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        device_secret: SecretKey,
        target: EndpointId,
        candidates: PeerCandidates,
        on_poisoned_addrs: Arc<dyn Fn() + Send + Sync>,
        fit_w: u16,
        fit_h: u16,
        fps: u8,
        relay_only: bool,
        can_hevc: bool,
        lobby: LobbyEndpoint,
        vdisplay: VdisplayHook,
        audio: AudioHook,
        net: NetHook,
        cb: Arc<dyn Callback>,
        watch_windows: u8,
        token: u64,
        generation: u64,
        display_override: Option<String>,
        on_finished: impl FnOnce() + Send + 'static,
        ready: tokio::sync::oneshot::Receiver<()>,
    ) -> Self {
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<Msg>();
        let (input_tx, input_rx) = mpsc::unbounded_channel::<StampedMsg>();
        let (clip_tx, clip_rx) = mpsc::unbounded_channel::<(u8, Vec<u8>)>();
        let (route_tx, route_rx) = mpsc::unbounded_channel::<bool>();
        let (can_hevc, hevc_rx) = watch::channel(can_hevc);
        let target_fps = if fps == 0 { 60 } else { fps };
        let view_state = Arc::new(Mutex::new(SessionViewState {
            quality: Quality {
                fit_w,
                fit_h,
                short: 0,
                fps: target_fps,
                kbps: 0,
                yuv444: false,
                auto_fps: true,
            },
            focus_window: None,
            watch_windows: watch_windows.min(WIN_WATCH_FULL),
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let conn_slot: Arc<Mutex<Option<Connection>>> = Arc::new(Mutex::new(None));
        let ep_slot: Arc<Mutex<Option<Endpoint>>> = Arc::new(Mutex::new(None));
        let net_change = Arc::new(tokio::sync::Notify::new());
        let is_away = audio.runtime.is_away();
        let throttle = Arc::new(AtomicU8::new(if is_away { THROTTLE_AWAY } else { 0 }));
        let away = Arc::new(watch::channel(is_away).0);
        let audio_runtime = audio.runtime.clone();
        let start_instant = Instant::now();
        let initial_display = Arc::new(Mutex::new(display_override.map(|id| InitialDisplay {
            id,
            reported: false,
            failed: false,
        })));

        let run = run_session(
            Peer {
                device_secret,
                session_key: SecretKey::generate(),
                can_hevc: hevc_rx,
                target,
                candidates,
                on_poisoned_addrs,
                view_state: view_state.clone(),
                lobby,
                vdisplay,
                audio,
                net,
                throttle: throttle.clone(),
                away: away.clone(),
            },
            initial_display.clone(),
            relay_only,
            ctrl_tx.clone(),
            ctrl_rx,
            input_rx,
            clip_rx,
            route_rx,
            cancel.clone(),
            conn_slot.clone(),
            ep_slot.clone(),
            net_change.clone(),
            cb,
            token,
        );
        let task = tokio::spawn(async move {
            if ready.await.is_ok() {
                run.await;
                on_finished();
            }
        });

        Self {
            token,
            target,
            initial_display,
            generation,
            ctrl_tx,
            input_tx,
            clip_tx,
            route_tx,
            can_hevc,
            view_state,
            cancel,
            conn: conn_slot,
            ep: ep_slot,
            net_change,
            throttle,
            away,
            suppress_display_save: AtomicBool::new(false),
            audio_runtime,
            start_instant,
            task,
        }
    }

    /// The phone's network changed: a 只走中转 line's own endpoint re-checks
    /// its paths at once (the engine does the lobby's), and a redial waiting
    /// out its backoff tries now.
    pub fn network_change(&self) {
        if let Some(ep) = self.ep.lock().unwrap().clone() {
            tokio::spawn(async move { ep.network_change().await });
        }
        self.net_change.notify_one();
    }

    pub fn check_relays(&self) {
        if let Some(ep) = self.ep.lock().unwrap().clone() {
            tokio::spawn(async move {
                ep.check_relays().await;
            });
        }
        self.net_change.notify_one();
    }

    pub fn send(&self, msg: Msg) {
        if let Msg::Throttle { fps } = &msg {
            self.throttle.store(*fps, Ordering::Relaxed);
            let away = *fps == THROTTLE_AWAY;
            self.away.send_if_modified(|cur| {
                if *cur != away {
                    *cur = away;
                    true
                } else {
                    false
                }
            });
            self.audio_runtime.set_away(away);
        }
        {
            let mut st = self.view_state.lock().unwrap();
            match &msg {
                Msg::Quality(q) => st.quality = q.clone(),
                Msg::SelectMonitor { .. } => st.focus_window = None,
                Msg::FocusWindow { hwnd } => {
                    st.focus_window = Some(*hwnd).filter(|&h| h != 0);
                }
                Msg::WatchWindows { mode } => {
                    st.watch_windows = *mode;
                }
                _ => {}
            }
        }
        let _ = self.ctrl_tx.send(msg);
    }

    /// Re-negotiate once for this session, including any future redials.
    pub fn fallback_to_h264(&self) -> bool {
        self.can_hevc.send_if_modified(|supported| std::mem::replace(supported, false))
    }

    pub fn set_relay_only(&self, relay_only: bool) {
        let _ = self.route_tx.send(relay_only);
    }

    pub fn send_clipboard(&self, format: u8, data: Vec<u8>) {
        let _ = self.clip_tx.send((format, data));
    }

    /// Monitor reports caused by a preliminary focus command are not preferences.
    pub fn focus_window_for_preview(&self, hwnd: u64) {
        self.suppress_display_save.store(true, Ordering::Release);
        // This is a one-shot raise, not a focus command to replay on future dials.
        let _ = self.ctrl_tx.send(Msg::FocusWindow { hwnd });
    }

    pub fn finish_live_preview_focus(&self) {
        self.suppress_display_save.store(false, Ordering::Release);
    }

    pub fn can_commit_display(&self) -> bool {
        !self.suppress_display_save.load(Ordering::Acquire)
    }

    /// Release the input gate only after a matching report on a still-open transport.
    pub fn confirm_initial_display(&self) -> Option<String> {
        let mut initial = self.initial_display.lock().unwrap();
        initial.as_ref().filter(|d| d.reported && !d.failed)?;
        let conn = self.conn.lock().unwrap();
        if conn.as_ref()?.close_reason().is_some() {
            return None;
        }
        initial.take().map(|display| display.id)
    }

    pub fn send_input(&self, msg: Msg) {
        if self.initial_display.lock().unwrap().is_some() {
            return;
        }
        let ms = self.start_instant.elapsed().as_millis() as u32;
        let _ = self.input_tx.send(StampedMsg { msg, tick_ms: Some(ms) });
    }

    pub fn close(self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.ctrl_tx.send(Msg::ReleaseAll);
        if let Some(c) = self.conn.lock().unwrap().take() {
            c.close(CLOSE_USER_EXIT.into(), b"");
        }
        // The task's Line owns shutdown, including an endpoint still dialing
        // and not yet published to the network-change slot.
        self.task.abort();
    }
}

// A peer-supplied reason must not be able to inject a second desktop @status line.
pub fn capture_failure_text(label: &str, reason: &[u8]) -> String {
    match std::str::from_utf8(reason).map(str::trim) {
        Ok(s) if !s.is_empty() && !s.contains(char::is_control) => format!("{label}: {s}"),
        _ => label.to_owned(),
    }
}

fn close_reason_text(err: &ConnectionError) -> String {
    close_reason_text_for(err, is_english())
}

fn close_reason_text_for(err: &ConnectionError, en: bool) -> String {
    let ConnectionError::ApplicationClosed(ac) = err else {
        return format!("{}: {err}", tr_for(en, "连接已中断", "Connection interrupted"));
    };
    let raw = ac.error_code.into_inner();
    let Ok(code) = u32::try_from(raw) else {
        return format!("{} (code {raw})", tr_for(en, "连接已关闭", "Connection closed"));
    };
    match code {
        0 | CLOSE_USER_EXIT => tr_for(en, "已断开连接", "Disconnected"),
        CLOSE_PRIVACY_REBIND => tr_for(en, "隐私显示器正在重新绑定", "The privacy display is being rebound."),
        CLOSE_LAYOUT_BUSY => tr_for(en, "显示布局正在切换", "The display layout is changing."),
        CLOSE_REPLACED => tr_for(en, "连接已被新会话替换", "A newer session replaced this connection."),
        CLOSE_NOT_MET => tr_for(
            en, "对方还不认识这台手机，请先保持同一局域网或粘贴连接码",
            "The computer doesn't recognize this device. Join the same local network or paste a connection code.",
        ),
        CLOSE_BUSY => tr_for(
            en, "对方电脑正被其他设备控制，或正在等待确认",
            "The computer is already being controlled or waiting for approval.",
        ),
        CLOSE_SHUTDOWN => tr_for(en, "对方电脑正在关机或重启", "The computer is shutting down or restarting."),
        CLOSE_STOPPED => tr_for(en, "对方电脑的远控程序已关闭", "Remote Control is closed on the computer."),
        CLOSE_TAKEN_OVER => tr_for(en, "已被另一台设备接管", "Taken over by another device."),
        CLOSE_DENIED => tr_for(en, "电脑端未允许此连接", "The computer denied this connection."),
        CLOSE_NO_ANSWER => tr_for(en, "电脑端未确认连接请求", "The computer did not confirm the connection request."),
        CLOSE_LOCKED => tr_for(
            en,
            "对方电脑已锁屏。如需锁屏连接，请在电脑端开启「允许锁屏控制」并将本设备设为「我的设备」",
            "The computer is locked. To connect, enable control while locked on the computer and add this device to My Devices.",
        ),
        CLOSE_NO_DIRECT => tr_for(en, "未能建立直连或自建中转通道", "Couldn't connect directly or through a self-hosted relay."),
        CLOSE_DISCONNECTED => tr_for(en, "对方已主动断开连接", "The computer ended the connection."),
        CLOSE_DISPLAY_UNAVAILABLE => tr_for(en, "目标显示器不可用", "The requested display is unavailable."),
        CLOSE_CAPTURE_FAILED => return capture_failure_text(
            tr_for(en, "对方无法采集画面", "The computer couldn't capture the screen"), &ac.reason,
        ),
        CLOSE_HANDOFF => tr_for(en, "对方服务正在切换，请重试", "The computer is switching services. Try again."),
        other => return format!("{} (code {other})", tr_for(en, "连接已关闭", "Connection closed")),
    }.into()
}

fn hint_text(what: u8) -> &'static str {
    hint_text_for(what, is_english())
}

fn hint_text_for(what: u8, en: bool) -> &'static str {
    match what {
        HINT_NONE => "",
        HINT_NO_DISPLAY => tr_for(en, "对方电脑当前没有可用显示器", "The computer has no available display."),
        HINT_RDP => tr_for(
            en, "对方正处于 Windows 远程桌面 (RDP) 会话中，断开 RDP 后画面会自动恢复",
            "The computer is in a Windows Remote Desktop (RDP) session. Video will resume when RDP disconnects.",
        ),
        HINT_UAC => tr_for(
            en, "对方处于 UAC 权限弹窗界面（需在电脑上操作）",
            "Respond to the User Account Control (UAC) prompt on the computer.",
        ),
        HINT_LOCKED => tr_for(en, "对方电脑已锁屏", "The computer is locked."),
        HINT_MAC_PERMISSION => tr_for(
            en,
            "对方的 Mac 还没允许录制屏幕：请对方在 系统设置 › 隐私与安全性 › 录屏与系统录音（及辅助功能）里打开 Remote Control，再重新打开它",
            "On the Mac, open System Settings › Privacy & Security. Allow Remote Control under Screen & System Audio Recording and Accessibility, then reopen the app.",
        ),
        HINT_ELEVATED => tr_for(
            en,
            "当前焦点为管理员窗口，无法远程操作；请在被控端安装后台服务或切换回普通窗口",
            "An administrator window is focused and can't be controlled remotely. Install the background service on the computer or switch to a regular window.",
        ),
        _ => tr_for(en, "对方暂时无法发送画面", "The computer can't send video right now."),
    }
}

/// Whom this session dials and with what; the same for every 线路 and redial.
struct Peer {
    device_secret: SecretKey,
    /// 只走中转's key, one for the whole session (as the device key is on
    /// 自动), so the host can tell a redial from another device's session and
    /// end the stale one.
    session_key: SecretKey,
    can_hevc: watch::Receiver<bool>,
    target: EndpointId,
    candidates: PeerCandidates,
    on_poisoned_addrs: Arc<dyn Fn() + Send + Sync>,
    view_state: Arc<Mutex<SessionViewState>>,
    lobby: LobbyEndpoint,
    vdisplay: VdisplayHook,
    audio: AudioHook,
    net: NetHook,
    throttle: Arc<AtomicU8>,
    away: Arc<watch::Sender<bool>>,
}

/// The lobby's endpoint as it is now (it is rebuilt now and then).
pub type LobbyEndpoint = Arc<dyn Fn() -> Option<Endpoint> + Send + Sync>;

/// The endpoint for one 线路. 自动 runs on the lobby's endpoint (`shared`, the
/// device key, no proof): its relays are up and its paths to the computer
/// already punched, so a session starts and redials without a relay login or
/// hole punching of its own. 只走中转 needs an endpoint without IP transports,
/// so it gets its own, with the session key and a `proof` for the relays and
/// the host (the lobby's key cannot be online twice).
struct Line {
    ep: Endpoint,
    shared: bool,
    proof: String,
    proof_expires: u64,
    relay_only: bool,
}

impl Line {
    /// The endpoint this session owns (closes, re-checks on a network change).
    fn own_ep(&self) -> Option<Endpoint> {
        (!self.shared).then(|| self.ep.clone())
    }

    /// Let shutdown finish even if the session is aborted mid-drain.
    fn start_close(&self) -> Option<tokio::task::JoinHandle<()>> {
        self.own_ep().filter(|ep| !ep.is_closed()).map(|ep| tokio::spawn(async move { ep.close().await }))
    }

    async fn close(&self) {
        if let Some(task) = self.start_close() {
            task.await.expect("session endpoint shutdown failed");
        }
    }

    async fn prepare_redial(&mut self, peer: &Peer, relay_only: bool, slot: &Mutex<Option<Endpoint>>) -> Result<(), String> {
        // The same proof is installed in the endpoint's relay map and sent in
        // Hello. Replace both before it can expire during this rejoin.
        if relay_only != self.relay_only
            || (!self.shared && (self.ep.is_closed() || self.proof_expires <= unix_now() + REJOIN_FOR.as_secs()))
        {
            self.close().await;
            *self = peer.open(relay_only).await?;
            *slot.lock().unwrap() = self.own_ep();
        } else {
            self.refresh(peer);
        }
        Ok(())
    }

    /// Before a redial: the lobby may have rebuilt its endpoint meanwhile.
    fn refresh(&mut self, peer: &Peer) {
        if self.shared
            && let Some(ep) = (peer.lobby)()
        {
            self.ep = ep;
        }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        // Cancellation can drop Peer::connect before it returns a Line.
        drop(self.start_close());
    }
}

#[derive(Debug)]
enum DialErr {
    Retry(String),
    EndpointClosed,
    Fatal(String),
}

impl DialErr {
    fn stream_failure(reason: Option<&ConnectionError>, message: String) -> Self {
        match reason {
            Some(ConnectionError::LocallyClosed) => Self::EndpointClosed,
            Some(r) if rejoin_for(Some(r)).is_none() => Self::Fatal(close_reason_text(r)),
            _ => Self::Retry(message),
        }
    }

    fn into_message(self) -> String {
        match self {
            DialErr::EndpointClosed => tr("连接端点已关闭", "Connection endpoint closed.").into(),
            DialErr::Retry(m) | DialErr::Fatal(m) => m,
        }
    }
}

impl Peer {
    fn can_relay_only(&self) -> bool {
        let (_, own, extra) = (self.candidates)();
        has_self_hosted_relay(&own, &extra)
    }

    fn should_switch(&self, current: bool, want: bool, cb: &dyn Callback, token: u64) -> bool {
        if want == current {
            return false;
        }
        if want && !self.can_relay_only() {
            cb.on_route_changed(token, false);
            cb.on_notice(token, tr("当前没有可用的自建中转服务器", "No self-hosted relay is available."));
            return false;
        }
        true
    }

    async fn open(&self, relay_only: bool) -> Result<Line, String> {
        if !relay_only && let Some(ep) = (self.lobby)() {
            return Ok(Line { ep, shared: true, proof: String::new(), proof_expires: 0, relay_only });
        }
        let (_, own_relays, extra_relays) = (self.candidates)();
        let proof_expires = unix_now() + 86_400;
        let proof = DeviceProof::issue(&self.device_secret, self.session_key.public(), proof_expires).encode();
        let ep = (self.net.create_session_endpoint)(
            self.session_key.clone(),
            own_relays,
            extra_relays,
            relay_only,
            proof.clone(),
        )
        .await
        .map_err(|e| format!("{}: {e:#}", tr("初始化线路失败", "Could not initialize the route")))?;
        Ok(Line { ep, shared: false, proof, proof_expires, relay_only })
    }

    /// A new 线路 and the host dialed over it. The endpoint is closed (not
    /// just dropped) on failure: the next one has the same key.
    async fn connect(&mut self, relay_only: bool, display_override: Option<&str>, rejoin: bool) -> Result<(Line, Connection, SendStream, RecvStream), DialErr> {
        let mut line = self.open(relay_only).await.map_err(DialErr::Retry)?;
        let limit = if relay_only {
            Duration::from_secs(10)
        } else {
            Duration::from_secs(12)
        };
        let deadline = tokio::time::Instant::now() + limit;
        let mut result = self.dial(&line, limit, display_override, rejoin).await;
        // The lobby can be rebuilt even during the first Hello. Retry only
        // this interruption, retaining the requested display and dial budget.
        while line.shared && matches!(result, Err(DialErr::EndpointClosed)) {
            result = tokio::time::timeout_at(deadline, async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let Some(ep) = (self.lobby)() else { return Err(DialErr::EndpointClosed) };
                line.ep = ep;
                self.dial(&line, deadline.saturating_duration_since(tokio::time::Instant::now()), display_override, rejoin).await
            }).await.map_err(|_| DialErr::Retry(tr("线路重建超时", "Route rebuild timed out.").into()))?;
        }
        match result {
            Ok((conn, send, recv)) => Ok((line, conn, send, recv)),
            Err(e) => {
                line.close().await;
                Err(e)
            }
        }
    }

    /// Dials the host over `line` and sends the hello; `line` stays open on failure.
    async fn dial(&mut self, line: &Line, limit: Duration, display_override: Option<&str>, rejoin: bool) -> Result<(Connection, SendStream, RecvStream), DialErr> {
        let (addrs, own_relays, extra_relays) = (self.candidates)();
        let (own_relays, extra_relays) = (&own_relays, &extra_relays);
        let (dial_addrs, dial_relays): (Vec<SocketAddr>, Vec<RelayUrl>) = if line.relay_only {
            (
                Vec::new(),
                self_hosted_relays(own_relays, extra_relays),
            )
        } else {
            // Match Windows `node::dial` + `view::connect`: peer's home relays first,
            // then own relays; drop public relays when any self-hosted relay exists,
            // and fall back to public relays if both are empty.
            let has_own_or_peer_self = has_self_hosted_relay(own_relays, extra_relays);
            let mut r = Vec::new();
            for u in extra_relays.iter().chain(own_relays.iter()) {
                if has_own_or_peer_self && public_index(u).is_some() {
                    continue;
                }
                if !r.iter().any(|x| same_relay(x, u)) {
                    r.push(u.clone());
                }
            }
            if !has_own_or_peer_self {
                // Peer has no self-hosted relay: keep its reported public home first
                // and include remaining public relays so a session dial does not fail
                // if the peer recently switched public home relays.
                for u in public_relays() {
                    if !r.iter().any(|x| same_relay(x, &u)) {
                        r.push(u);
                    }
                }
            } else if r.is_empty() {
                r = public_relays();
            }
            (addrs, r)
        };

        let ep = &line.ep;
        (self.net.learn_relays)(&dial_relays);
        // The lobby endpoint defaults to the relaxed lobby keepalive; a
        // session always uses the session transport settings.
        let outcome = rc_net::net::connect_with_fallback(
            ep,
            self.target,
            &dial_addrs,
            &dial_relays,
            &[],
            ALPN,
            limit,
            || Some(iroh::endpoint::ConnectOptions::new().with_transport_config(transport_config())),
        )
        .await;
        if outcome.poisoned_addrs {
            tracing::info!(
                "{}: stale cached direct address caused handshake abort; switched to relay and purged cached addresses",
                self.target.fmt_short()
            );
            (self.on_poisoned_addrs)();
        }
        use iroh::endpoint::{ConnectError, ConnectWithOptsError, ConnectingError};
        let conn = match outcome.result {
            rc_net::net::DialResult::Connected(c) => c,
            rc_net::net::DialResult::Failed(
                ConnectError::Connect { source: ConnectWithOptsError::EndpointClosed { .. }, .. }
            ) => return Err(DialErr::EndpointClosed),
            rc_net::net::DialResult::Failed(e) => {
                let reason = match &e {
                    ConnectError::Connection { source, .. }
                    | ConnectError::Connecting { source: ConnectingError::ConnectionError { source, .. }, .. } => Some(source),
                    _ => None,
                };
                return Err(DialErr::stream_failure(reason, format!("{}: {e:#}", tr("连接失败", "Connection failed"))));
            }
            rc_net::net::DialResult::TimedOut => {
                return Err(DialErr::Retry(if line.relay_only {
                    tr(
                        "自建中转连接超时，请确认电脑在线、双方可访问该中转且已获授权",
                        "Relay connection timed out. Check that the computer is online and both devices can access and use this relay.",
                    ).into()
                } else {
                    tr(
                        "连接超时，请确认电脑在线或双方有可用的直连/自建中转线路",
                        "Connection timed out. Check that the computer is online and reachable directly or through a self-hosted relay.",
                    ).into()
                }));
            }
        };

        let (mut send, recv) = match tokio::time::timeout(Duration::from_secs(5), conn.open_bi()).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                conn.close(0u32.into(), b"");
                return Err(DialErr::stream_failure(Some(&e), format!("{}: {e:#}", tr("打开控制通道失败", "Could not open the control channel"))));
            }
            Err(_) => {
                conn.close(0u32.into(), b"");
                return Err(DialErr::Retry(tr("打开控制通道超时", "Timed out opening the control channel.").into()));
            }
        };

        let vs = self.view_state.lock().unwrap().clone();
        let mut vdisplay = (self.vdisplay.build_hello)();
        vdisplay.rejoin = rejoin;
        if let Some(id) = display_override {
            vdisplay.last_display_id = id.to_owned();
            // An explicit selection is not a request to create a replacement if it disappears.
            vdisplay.auto_mode = 0;
        }
        // Mark exactly what this Hello advertises. A fallback racing another dial
        // only restarts it if that dial still advertised HEVC.
        let hevc = if *self.can_hevc.borrow_and_update() { CAN_HEVC } else { 0 };
        let hello = Msg::Hello {
            caps: hevc | if cfg!(target_os = "android") { rc_proto::proto::CAN_RELATIVE_MOUSE } else { 0 },
            proof: line.proof.clone(),
            quality: vs.quality,
            vdisplay,
        };
        if let Err(e) = send.write_all(&hello.encode()).await {
            let reason = conn.close_reason();
            conn.close(0u32.into(), b"");
            return Err(DialErr::stream_failure(reason.as_ref(), format!("{}: {e:#}", tr("发送握手失败", "Could not send the handshake"))));
        }
        if vs.watch_windows != WIN_WATCH_FULL {
            let _ = send
                .write_all(&Msg::WatchWindows { mode: vs.watch_windows }.encode())
                .await;
        }
        let _ = send.write_all(&Msg::Audio((self.audio.build_cfg)()).encode()).await;
        if let Some(hwnd) = vs.focus_window {
            let _ = send
                .write_all(&Msg::FocusWindow { hwnd }.encode())
                .await;
        }
        let fps = self.throttle.load(Ordering::Relaxed);
        if fps != 0 {
            let _ = send.write_all(&Msg::Throttle { fps }.encode()).await;
        }

        Ok((conn, send, recv))
    }
}

/// Why a running session is dialed again by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejoin {
    /// The host is moving the session to its background service (`CLOSE_HANDOFF`).
    Handoff,
    /// The platform decoder rejected HEVC; retry on the same route with H.264.
    CodecFallback,
    /// The host went silent or the connection broke without the host saying why.
    Lost,
}

/// Only transport loss and service handoff can redial without a platform decision.
/// Privacy rebind/layout busy require the desktop's current, authorized display
/// scope; neither grants an ordinary viewer permission to reconnect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    Retry(Rejoin),
    PrivacyRebind,
    LayoutBusy,
    End(Option<u64>),
}

pub fn classify_close(reason: Option<&ConnectionError>) -> CloseAction {
    match reason {
        None | Some(ConnectionError::TimedOut | ConnectionError::Reset
            | ConnectionError::ConnectionClosed(_) | ConnectionError::TransportError(_)) => CloseAction::Retry(Rejoin::Lost),
        Some(ConnectionError::ApplicationClosed(c)) => {
            let raw = c.error_code.into_inner();
            match u32::try_from(raw).ok() {
                Some(CLOSE_HANDOFF) => CloseAction::Retry(Rejoin::Handoff),
                Some(CLOSE_PRIVACY_REBIND) => CloseAction::PrivacyRebind,
                Some(CLOSE_LAYOUT_BUSY) => CloseAction::LayoutBusy,
                _ => CloseAction::End(Some(raw)),
            }
        }
        Some(_) => CloseAction::End(None),
    }
}

fn rejoin_for(reason: Option<&ConnectionError>) -> Option<Rejoin> {
    match classify_close(reason) {
        CloseAction::Retry(why) => Some(why),
        _ => None,
    }
}

// Endpoint shutdown closes its connections before is_closed() becomes true.
// User cancellation, unlike a lobby rebuild, explicitly sets the cancel flag.
fn active_rejoin(reason: Option<&ConnectionError>, cancelled: bool) -> Option<Rejoin> {
    if cancelled {
        None
    } else if matches!(reason, Some(ConnectionError::LocallyClosed)) {
        Some(Rejoin::Lost)
    } else {
        rejoin_for(reason)
    }
}

/// The host answers pings every 250 ms; this long without a word once the
/// picture runs, it is gone (as `HOST_SILENT` on Windows).
const HOST_SILENT: Duration = Duration::from_secs(6);
/// How long a host has to send its first `Info` / first video frame, unless it asks its user.
/// 18 s covers the macOS host's 15 s wake-recovery budget plus connection margin.
const REJOIN_INFO_WAIT: Duration = Duration::from_secs(18);
/// How long to wait once the host sent `Waiting` (asking its user to accept).
const WAITING_INFO_WAIT: Duration = Duration::from_secs(55);

/// Per transport, not per window: old queued pixels and control traffic cannot prove video.
#[derive(Default)]
pub struct FirstVideo {
    pub received: Arc<AtomicBool>,
    due: Option<tokio::time::Instant>,
}

impl FirstVideo {
    pub fn deadline(&mut self, paused: bool, hint: u8, now: tokio::time::Instant) -> Option<tokio::time::Instant> {
        if self.received.load(Ordering::Relaxed) { return None; }
        if paused || matches!(hint, HINT_NO_DISPLAY | HINT_LOCKED | HINT_UAC | HINT_RDP | HINT_MAC_PERMISSION) {
            self.due = None;
            return None;
        }
        Some(*self.due.get_or_insert_with(|| now + REJOIN_INFO_WAIT))
    }
}

fn silence_limit(live: bool, consent: bool) -> Duration {
    if live {
        HOST_SILENT
    } else if consent {
        WAITING_INFO_WAIT
    } else {
        REJOIN_INFO_WAIT
    }
}

fn host_silent(last_heard: tokio::time::Instant, now: tokio::time::Instant, live: bool, consent: bool) -> bool {
    now.duration_since(last_heard) >= silence_limit(live, consent)
}

/// How long a session is dialed again before it gives up.
pub const REJOIN_FOR: Duration = Duration::from_secs(45);

fn rejoin_timeout() -> &'static str {
    tr("重连超时，连接已断开", "Reconnection timed out. Disconnected.")
}
/// How long a redial on 只走中转 tries the relay before it goes 自动; never
/// with a primary relay set: 只走中转 then tests that relay ([`testing_relay`]).
const RELAY_TRY: Duration = Duration::from_secs(10);

/// 只走中转 with a primary relay: a test of that relay, which stays on it.
fn testing_relay() -> bool {
    !rc_net::select::primary().is_empty()
}
const REDIAL_LIMIT: Duration = Duration::from_secs(5);

/// One outage has a fixed deadline even if intermediate dials briefly connect.
/// Start a new budget only after the platform confirms a usable connection.
pub struct RejoinAttempts {
    why: Rejoin,
    started: Instant,
    deadline: Instant,
    attempts: u32,
}

impl RejoinAttempts {
    pub fn new(why: Rejoin, started: Instant, deadline: Instant) -> Self {
        Self { why, started, deadline, attempts: 0 }
    }

    /// First loss redial is immediate. Handoff allows the new service 250 ms
    /// before its first attempt, then backs off up to two seconds.
    pub fn next_delay(&mut self, now: Instant) -> Option<Duration> {
        if now >= self.deadline { return None; }
        let n = self.attempts;
        self.attempts = n.saturating_add(1);
        let ms = match self.why {
            Rejoin::Lost | Rejoin::CodecFallback if n == 0 => 0,
            Rejoin::Lost | Rejoin::CodecFallback => 500u64 << (n - 1).min(2),
            Rejoin::Handoff => 250u64 << n.min(3),
        };
        Some(Duration::from_millis(ms).min(self.deadline - now))
    }

    /// A requested route wins. A pinned relay stays relay-only; only the
    /// existing unpinned fallback may switch the entire endpoint to auto.
    pub fn relay_only(&self, current: bool, requested: Option<bool>, pinned: bool, now: Instant) -> bool {
        requested.unwrap_or(current && (pinned || now.saturating_duration_since(self.started) < RELAY_TRY))
    }
}

/// Dials the host again until `deadline`: over the same 线路 first, then
/// 自动 once 只走中转 has failed for `RELAY_TRY`. A network change (`wake`)
/// ends a backoff early. An empty error: cancelled.
#[allow(clippy::too_many_arguments)]
async fn rejoin(
    peer: &mut Peer,
    line: &mut Line,
    why: Rejoin,
    mut switch_route: Option<bool>,
    deadline: Instant,
    cancel: &AtomicBool,
    ep_slot: &Mutex<Option<Endpoint>>,
    wake: &tokio::sync::Notify,
    cb: &Arc<dyn Callback>,
    token: u64,
) -> Result<(Connection, SendStream, RecvStream), String> {
    let mut attempts = RejoinAttempts::new(why, Instant::now(), deadline);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(String::new());
        }
        let Some(wait) = attempts.next_delay(Instant::now()) else {
            return Err(rejoin_timeout().into());
        };
        if !wait.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = wake.notified() => tracing::info!("rejoin: network changed, trying now"),
            }
        }
        let tries = attempts.attempts;
        if cancel.load(Ordering::Relaxed) {
            return Err(String::new());
        }
        if Instant::now() >= deadline {
            return Err(tr("重连超时，连接已断开", "Reconnection timed out. Disconnected.").into());
        }
        let requested = switch_route.take();
        let route = attempts.relay_only(line.relay_only, requested, testing_relay(), Instant::now());
        let fallback = requested.is_none() && line.relay_only && !route;
        let changed = route != line.relay_only;
        line.prepare_redial(peer, route, ep_slot).await?;
        if changed {
            cb.on_route_changed(token, route);
            if fallback {
                cb.on_notice(token, tr("中转连不上，已改回自动线路", "Relay unreachable. Switched back to automatic routing."));
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(tr("重连超时，连接已断开", "Reconnection timed out. Disconnected.").into());
        }
        match peer.dial(line, REDIAL_LIMIT.min(remaining), None, true).await {
            Ok(parts) => return Ok(parts),
            Err(DialErr::Fatal(e)) => return Err(e),
            Err(DialErr::EndpointClosed) => tracing::info!("rejoin try {tries}: endpoint closed"),
            Err(DialErr::Retry(e)) => tracing::info!("rejoin try {tries}: {e}"),
        }
    }
}

type WriterSwap = Option<(SendStream, mpsc::UnboundedReceiver<Msg>)>;

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct ConnTasks {
    first_video: FirstVideo,
    decode_fault_rx: mpsc::UnboundedReceiver<(u32, u32)>,
    // Consent and a paused host are not decoder failures; background state comes
    // directly from the latest app lifecycle watch.
    decode_inhibited: Arc<AtomicBool>,
    out_tx: mpsc::UnboundedSender<Msg>,
    rx_ev_tx: mpsc::UnboundedSender<RxEvent>,
    delivery_rx: mpsc::UnboundedReceiver<DeliverySnapshot>,
    inbound_rx: mpsc::UnboundedReceiver<Msg>,
    aux_rx: mpsc::UnboundedReceiver<Msg>,
    clip: Arc<crate::clipboard::ClipSession>,
    ping_epoch: Instant,
    reader: tokio::task::JoinHandle<()>,
    pinger: tokio::task::JoinHandle<()>,
    video: tokio::task::JoinHandle<()>,
    uni_tasks: tokio::task::JoinHandle<()>,
}

impl ConnTasks {
    fn abort_all(&self) {
        self.clip.abort_pending();
        self.reader.abort();
        self.pinger.abort();
        self.video.abort();
        self.uni_tasks.abort();
    }
}

impl Drop for ConnTasks {
    fn drop(&mut self) {
        self.abort_all();
    }
}

const FRAME_QUEUE_CAP: usize = 8;

struct FrameQueueState {
    frames: VecDeque<Delivered>,
    reader: Option<mpsc::UnboundedSender<RxEvent>>,
    closed: bool,
}

/// Bounded non-blocking video frame queue between the Tokio datagram loop and
/// the callback thread. Keyframes clear stale backlog instead of blocking
/// the async network task; dropped P-frames signal immediate keyframe recovery.
struct FrameQueue {
    inner: Mutex<FrameQueueState>,
    cvar: std::sync::Condvar,
}

impl FrameQueue {
    fn new() -> Self {
        Self {
            inner: Mutex::new(FrameQueueState {
                frames: VecDeque::with_capacity(FRAME_QUEUE_CAP),
                reader: None,
                closed: false,
            }),
            cvar: std::sync::Condvar::new(),
        }
    }

    fn bind(&self, tx: mpsc::UnboundedSender<RxEvent>) {
        let mut g = self.inner.lock().unwrap();
        g.frames.clear();
        g.reader = Some(tx);
    }

    fn push(&self, tx: &mpsc::UnboundedSender<RxEvent>, f: Delivered) -> FramePush {
        let mut g = self.inner.lock().unwrap();
        if g.closed || !g.reader.as_ref().is_some_and(|r| r.same_channel(tx)) {
            return FramePush::Closed;
        }
        if f.header.key {
            g.frames.clear();
            g.frames.push_back(f);
            self.cvar.notify_one();
            return FramePush::Queued;
        }
        if g.frames.len() >= FRAME_QUEUE_CAP {
            return FramePush::DroppedPFrame;
        }
        g.frames.push_back(f);
        self.cvar.notify_one();
        FramePush::Queued
    }

    fn pop(&self) -> Option<(Delivered, mpsc::UnboundedSender<RxEvent>)> {
        let mut g = self.inner.lock().unwrap();
        loop {
            if let Some(f) = g.frames.pop_front() {
                // Capture the feedback route before the platform callback can block.
                return Some((f, g.reader.as_ref()?.clone()));
            }
            if g.closed {
                return None;
            }
            g = self.cvar.wait(g).unwrap();
        }
    }

    fn clear(&self) {
        let mut g = self.inner.lock().unwrap();
        g.frames.clear();
        g.reader = None;
    }

    fn close(&self) {
        let mut g = self.inner.lock().unwrap();
        g.closed = true;
        g.frames.clear();
        self.cvar.notify_all();
    }
}

struct FrameQueueCloseGuard(Arc<FrameQueue>);

impl Drop for FrameQueueCloseGuard {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// The host's one-way streams, each opened with its kind: clipboard transfers
/// (`STREAM_CLIPBOARD`), lossless audio (`STREAM_AUDIO`), recovery keyframes
/// (`STREAM_KEYFRAME`), or messages kept off the control stream (`STREAM_AUX`).
/// Only the control reader signals liveness.
#[allow(clippy::too_many_arguments)]
async fn accept_uni_loop(
    conn: Connection,
    audio_tx: std::sync::mpsc::SyncSender<crate::audio::AudioPacket>,
    audio_runtime: Arc<crate::audio::AudioRuntime>,
    audio_gen: u64,
    aux_in_tx: mpsc::UnboundedSender<Msg>,
    rx_ev_tx: mpsc::UnboundedSender<RxEvent>,
    clip: Arc<crate::clipboard::ClipSession>,
    cb: Arc<dyn Callback>,
    token: u64,
) {
    let mut children = tokio::task::JoinSet::new();
    while let Ok(mut recv) = conn.accept_uni().await {
        while children.try_join_next().is_some() {}
        let conn_c = conn.clone();
        let audio_tx = audio_tx.clone();
        let audio_runtime = audio_runtime.clone();
        let aux_in_tx = aux_in_tx.clone();
        let rx_ev_tx = rx_ev_tx.clone();
        let clip = clip.clone();
        let cb = cb.clone();
        children.spawn(async move {
            let mut kind = [0u8; 1];
            if recv.read_exact(&mut kind).await.is_err() {
                return;
            }
            match kind[0] {
                STREAM_CLIPBOARD => clip.receive_stream(recv, cb, token).await,
                STREAM_AUDIO => {
                    crate::audio::recv_bounded_lossless(recv, audio_tx, audio_runtime, audio_gen).await
                }
                STREAM_KEYFRAME => {
                    match video_rx::read_keyframe_stream(&mut recv).await {
                        Ok((header, payload)) => {
                            let _ = rx_ev_tx.send(RxEvent::Keyframe { header, payload });
                        }
                        Err(Some(epoch)) if conn_c.close_reason().is_none() => {
                            let _ = rx_ev_tx.send(RxEvent::RestartEpoch(Some(epoch)));
                        }
                        Err(_) => {}
                    }
                }
                STREAM_AUX => {
                    let mut scratch = Vec::new();
                    while let Ok(msg) = read_msg_into(&mut recv, &mut scratch).await {
                        if !matches!(msg, Msg::AppIcon { .. } | Msg::WindowThumb { .. }) {
                            tracing::warn!("unexpected message on auxiliary stream");
                            break;
                        }
                        if aux_in_tx.send(msg).is_err() {
                            break;
                        }
                    }
                }
                _ => {
                    let _ = recv.stop(0u32.into());
                }
            }
        });
    }
}

fn spawn_control_writer(
    mut input_rx: mpsc::UnboundedReceiver<StampedMsg>,
    touch_supported: Arc<AtomicBool>,
) -> (mpsc::UnboundedSender<WriterSwap>, AbortOnDrop) {
    let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<WriterSwap>();
    let task = tokio::spawn(async move {
        let coalescer = InputCoalescer(WheelPolicy::SameDirectionChecked);
        let mut pacer = MousePacer::default();
        let mut current: WriterSwap = None;
        let mut batch: Vec<StampedMsg> = Vec::with_capacity(16);
        let mut ctrl_batch: Vec<Msg> = Vec::with_capacity(16);
        let mut wire: Vec<u8> = Vec::with_capacity(256);
        loop {
            tokio::select! {
                biased;
                w = writer_rx.recv() => match w {
                    Some(Some((stream, out_rx))) => {
                        pacer = MousePacer::default();
                        // Prioritize input/control ahead of audio and clipboard streams.
                        let _ = stream.set_priority(100);
                        // Drop pre-reconnect inputs so stale clicks/keys never land on a fresh host InputGuard.
                        while input_rx.try_recv().is_ok() {}
                        current = Some((stream, out_rx));
                    }
                    Some(None) => {
                        pacer = MousePacer::default();
                        current = None;
                    }
                    None => break,
                },
                m = input_rx.recv() => {
                    let Some(first) = m else { break };
                    batch.clear();
                    batch.push(first);
                    while let Ok(next) = input_rx.try_recv() {
                        batch.push(next);
                    }
                    if current.is_none() {
                        batch.clear();
                        pacer = MousePacer::default();
                        continue;
                    }
                    if !touch_supported.load(Ordering::Relaxed) {
                        batch.retain(|p| !matches!(p.msg, Msg::TouchFrame(_)));
                        if batch.is_empty() { continue; }
                    }
                    coalescer.compact(&mut batch);
                    pacer.pace(&mut batch, Instant::now());
                    if batch.is_empty() { continue; }
                    if let Some((s, _)) = current.as_mut() {
                        wire.clear();
                        encode_stamped_batch(&mut wire, batch.drain(..));
                        if s.write_all(&wire).await.is_err() {
                            current = None;
                            pacer = MousePacer::default();
                        }
                    }
                }
                m = async { current.as_mut().expect("active writer").1.recv().await }, if current.is_some() => {
                    let Some(first) = m else {
                        pacer = MousePacer::default();
                        current = None;
                        continue;
                    };
                    ctrl_batch.clear();
                    ctrl_batch.push(first);
                    if let Some((_, rx)) = current.as_mut() {
                        while let Ok(next) = rx.try_recv() {
                            ctrl_batch.push(next);
                        }
                    }
                    if let Some((s, _)) = current.as_mut() {
                        wire.clear();
                        encode_stamped_batch(&mut wire, ctrl_batch.drain(..).map(StampedMsg::plain));
                        if s.write_all(&wire).await.is_err() {
                            current = None;
                            pacer = MousePacer::default();
                        }
                    }
                }
                _ = async {
                    tokio::time::sleep_until(pacer.deadline().expect("pending move").into()).await;
                }, if pacer.deadline().is_some() => {
                    if let Some(m) = pacer.flush(Instant::now())
                        && let Some((s, _)) = current.as_mut()
                    {
                        wire.clear();
                        encode_stamped_batch(&mut wire, std::iter::once(m));
                        if s.write_all(&wire).await.is_err() {
                            current = None;
                        }
                    }
                }
            }
        }
    });
    (writer_tx, AbortOnDrop(task))
}

#[allow(clippy::too_many_arguments)]
fn spawn_conn_tasks(
    conn: &Connection,
    send: SendStream,
    mut recv: RecvStream,
    writer_tx: &mpsc::UnboundedSender<WriterSwap>,
    frame_q: &Arc<FrameQueue>,
    audio_tx: &std::sync::mpsc::SyncSender<crate::audio::AudioPacket>,
    audio_runtime: &Arc<crate::audio::AudioRuntime>,
    away: &Arc<watch::Sender<bool>>,
    cb: &Arc<dyn Callback>,
    token: u64,
) -> ConnTasks {
    let (out_tx, out_rx) = mpsc::unbounded_channel::<Msg>();
    let (rx_ev_tx, rx_ev_rx) = mpsc::unbounded_channel::<RxEvent>();
    let (delivery_tx, delivery_rx) = mpsc::unbounded_channel::<DeliverySnapshot>();
    let (inbound_tx, inbound_rx) = mpsc::unbounded_channel::<Msg>();
    let (aux_in_tx, aux_rx) = mpsc::unbounded_channel::<Msg>();
    let clip = Arc::new(crate::clipboard::ClipSession::new(conn.clone(), out_tx.clone()));
    let _ = writer_tx.send(Some((send, out_rx)));

    let reader = tokio::spawn(async move {
        let mut scratch = Vec::new();
        while let Ok(msg) = read_msg_into(&mut recv, &mut scratch).await {
            if inbound_tx.send(msg).is_err() {
                break;
            }
        }
    });

    let ping_tx = out_tx.clone();
    let ping_conn = conn.clone();
    let ping_epoch = Instant::now();
    let mut away_rx = away.subscribe();
    let pinger = tokio::spawn(async move {
        let _ = ping_tx.send(Msg::Ping { t_us: 0 });
        for _ in 0..8u8 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if ping_conn.close_reason().is_some() {
                return;
            }
            let t_us = ping_epoch.elapsed().as_micros() as u64;
            if ping_tx.send(Msg::Ping { t_us }).is_err() {
                return;
            }
        }
        loop {
            // In the background one ping a second keeps the silence check
            // (`HOST_SILENT`) happy; the picture is paused anyway.
            let is_away = *away_rx.borrow_and_update();
            let wait = if is_away {
                Duration::from_secs(1)
            } else {
                Duration::from_millis(250)
            };
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                res = away_rx.wait_for(|&a| !a), if is_away => {
                    if res.is_err() {
                        break;
                    }
                }
                _ = ping_conn.closed() => break,
            }
            if ping_conn.close_reason().is_some() {
                break;
            }
            let t_us = ping_epoch.elapsed().as_micros() as u64;
            if ping_tx.send(Msg::Ping { t_us }).is_err() {
                break;
            }
        }
    });

    let frames = frame_q.clone();
    let feedback = rx_ev_tx.clone();
    frames.bind(feedback.clone());
    let audio = audio_tx.clone();
    let first_video = FirstVideo::default();
    let mut first = Some(first_video.received.clone());
    let (decode_fault_tx, decode_fault_rx) = mpsc::unbounded_channel();
    let decode_inhibited = Arc::new(AtomicBool::new(false));
    let hold = decode_inhibited.clone();
    let visibility = away.clone();
    let receive_video = video_rx::run_with_decode_outcome(
        conn.clone(),
        out_tx.clone(),
        Some(rx_ev_rx),
        move |f| {
            let result = frames.push(&feedback, f);
            if matches!(result, FramePush::Queued) && let Some(flag) = first.take() {
                flag.store(true, Ordering::Relaxed);
            }
            result
        },
        move |d| {
            if let Some(frames) = rc_audio::audio_frames(&d) {
                let mut ordered = [None, None, None];
                let mut len = 0;
                for f in frames {
                    if len < ordered.len() {
                        ordered[len] = Some(f);
                        len += 1;
                    }
                }
                // Enqueue newest/primary first so a tight queue never drops it for older RED copies.
                for f in ordered[..len].iter_mut().rev().filter_map(Option::take) {
                    // A late datagram is disposable; never stall video ACKs for audio.
                    let _ = audio.try_send(crate::audio::AudioPacket::Opus {
                        seq: f.seq,
                        ch: f.ch,
                        payload: f.payload,
                        is_redundant: f.is_redundant,
                    });
                }
            }
        },
        || false,
        move |sample| {
            if let Sample::Report { path_epoch, rx_bytes_delta, span, .. } = sample {
                let _ = delivery_tx.send(DeliverySnapshot {
                    path_epoch: path_epoch as u32,
                    offered_bytes: rx_bytes_delta,
                    rx_bytes: rx_bytes_delta,
                    valid_frames: 0,
                    offered_frames: 0,
                    span,
                    control_ok: true,
                });
            }
        },
        move || hold.load(Ordering::Acquire) || *visibility.borrow(),
    );
    // The result belongs to this reader only. A new connection replaces this receiver,
    // so an old reader cannot close a successfully reconnected session.
    let video = tokio::spawn(async move {
        if let Some(fault) = receive_video.await { let _ = decode_fault_tx.send(fault); }
    });

    let audio_gen = audio_runtime.generation();
    let uni_tasks = tokio::spawn(accept_uni_loop(
        conn.clone(),
        audio_tx.clone(),
        audio_runtime.clone(),
        audio_gen,
        aux_in_tx,
        rx_ev_tx.clone(),
        clip.clone(),
        cb.clone(),
        token,
    ));

    ConnTasks {
        first_video,
        decode_fault_rx,
        decode_inhibited,
        out_tx,
        rx_ev_tx,
        delivery_rx,
        inbound_rx,
        aux_rx,
        clip,
        ping_epoch,
        reader,
        pinger,
        video,
        uni_tasks,
    }
}

async fn apply_referee_decision(
    line: &Line,
    conn: &Connection,
    tasks: &ConnTasks,
    prev_active: u32,
    mut decision: RefereeDecision,
    referee: &mut PathReferee,
) {
    loop {
        match decision {
            RefereeDecision::Reconnect { reason } => conn.close(0u32.into(), reason.as_bytes()),
            RefereeDecision::Keep => {}
            RefereeDecision::Failover { epoch, path_id, reason }
            | RefereeDecision::StartTrial { epoch, path_id, reason }
            | RefereeDecision::RollbackTrial { epoch, path_id, reason } => {
                let keep_backup = matches!(decision, RefereeDecision::StartTrial { .. })
                    .then(|| PathId::from(prev_active));
                if !line.ep.apply_path_nomination(conn, PathId::from(path_id), keep_backup).await {
                    decision = referee.on_nomination_ack(Instant::now(), epoch, false);
                    continue;
                }
                let _ = tasks.rx_ev_tx.send(RxEvent::ExpectPathEpoch(u64::from(epoch)));
                let _ = tasks.out_tx.send(Msg::PathEpoch { epoch, path_id });
                let open_paths: Vec<_> = conn
                    .paths()
                    .iter()
                    .map(|p| (p.id(), p.is_selected(), p.remote_addr().clone()))
                    .collect();
                tracing::info!(
                    target: "path_referee",
                    ?decision,
                    epoch,
                    path_id,
                    reason,
                    ?open_paths,
                    "path_referee transition"
                );
            }
            RefereeDecision::CommitTrial { epoch, path_id, reason } => {
                let open_paths: Vec<_> = conn
                    .paths()
                    .iter()
                    .map(|p| (p.id(), p.is_selected(), p.remote_addr().clone()))
                    .collect();
                tracing::info!(
                    target: "path_referee",
                    decision = "CommitTrial",
                    epoch,
                    path_id,
                    reason,
                    ?open_paths,
                    "path_referee commit"
                );
            }
        }
        break;
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_session(
    mut peer: Peer,
    initial_display: DisplaySelection,
    initial_relay_only: bool,
    _ctrl_tx: mpsc::UnboundedSender<Msg>,
    mut ctrl_rx: mpsc::UnboundedReceiver<Msg>,
    input_rx: mpsc::UnboundedReceiver<StampedMsg>,
    mut clip_rx: mpsc::UnboundedReceiver<(u8, Vec<u8>)>,
    mut route_rx: mpsc::UnboundedReceiver<bool>,
    cancel: Arc<AtomicBool>,
    conn_slot: Arc<Mutex<Option<Connection>>>,
    ep_slot: Arc<Mutex<Option<Endpoint>>>,
    net_change: Arc<tokio::sync::Notify>,
    cb: Arc<dyn Callback>,
    token: u64,
) {
    cb.on_session_state(token, "connecting", tr("正在连接电脑…", "Connecting to the computer…"));

    let cur_relay_only = initial_relay_only && peer.can_relay_only();
    if initial_relay_only && !cur_relay_only {
        cb.on_route_changed(token, false);
    }

    // The explicit target applies to this first connection (including its dial fallback),
    // not to normal route changes or redials after the picture is confirmed.
    let display_override = initial_display.lock().unwrap().as_ref().map(|d| d.id.clone());
    let first = peer.connect(cur_relay_only, display_override.as_deref(), false).await;

    let (mut line, mut conn, send, recv) = match first {
        Ok(parts) => parts,
        Err(DialErr::Retry(_)) if cur_relay_only && !testing_relay() => {
            // Just like Windows viewer (`RELAY_TRY`): if saved relay-only fails at initial connect,
            // fall back automatically to Auto route so the user is never locked out.
            cb.on_route_changed(token, false);
            cb.on_notice(token, tr("中转连接失败，已自动切回自动线路", "Relay connection failed. Switched back to automatic routing."));
            match peer.connect(false, display_override.as_deref(), false).await {
                Ok(parts) => parts,
                Err(err2) => {
                    if !cancel.load(Ordering::Relaxed) {
                        cb.on_session_state(token, "error", &err2.into_message());
                    }
                    return;
                }
            }
        }
        Err(err) => {
            if !cancel.load(Ordering::Relaxed) {
                cb.on_session_state(token, "error", &err.into_message());
            }
            return;
        }
    };

    if cancel.load(Ordering::Relaxed) {
        conn.close(CLOSE_USER_EXIT.into(), b"");
        line.close().await;
        return;
    }
    *conn_slot.lock().unwrap() = Some(conn.clone());
    *ep_slot.lock().unwrap() = line.own_ep();

    // Dedicated non-blocking frame queue so platform decoder callbacks never stall QUIC acks.
    let frame_q = Arc::new(FrameQueue::new());
    let _frame_q_guard = FrameQueueCloseGuard(frame_q.clone());
    let frame_q_rx = frame_q.clone();
    let cb_frame = cb.clone();
    let cancel_frame = cancel.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("rc-frame-cb".into())
        .spawn(move || {
            #[cfg(target_os = "android")]
            crate::audio::set_thread_nice(-4);
            while let Some((d, tx)) = frame_q_rx.pop() {
                if cancel_frame.load(Ordering::Relaxed) {
                    break;
                }
                let codec = if d.header.hevc { 1 } else { 0 };
                let (w, h, us) = (d.header.width as i32, d.header.height as i32, d.header.host_us as i64);
                if d.recovery_key {
                    cb_frame.on_key_video_frame(token, codec, w, h, us, &d.data,
                        KeyOutputReceipt::new(&tx, d.epoch, d.frame));
                } else {
                    cb_frame.on_video_frame(token, codec, d.header.key, w, h, us, &d.data);
                }
            }
        })
    {
        tracing::error!("failed to spawn rc-frame-cb thread: {err}");
        conn.close(0u32.into(), b"");
        line.close().await;
        cb.on_session_state(
            token,
            "error",
            &format!("{}: {err}", tr("无法启动视频帧处理线程", "Could not start video frame worker")),
        );
        return;
    }

    // Dedicated OS audio decode/jitter/output worker so platform audio output never stalls QUIC.
    let (audio_tx, audio_rx) = std::sync::mpsc::sync_channel::<crate::audio::AudioPacket>(32);
    crate::audio::spawn_audio_worker(
        audio_rx,
        peer.audio.runtime.clone(),
        cancel.clone(),
        cb.clone(),
        peer.audio.on_active_rate.clone(),
        token,
    );

    let touch_supported = Arc::new(AtomicBool::new(false));
    let (writer_tx, _writer_guard) = spawn_control_writer(input_rx, touch_supported.clone());

    let mut tasks = spawn_conn_tasks(
        &conn,
        send,
        recv,
        &writer_tx,
        &frame_q,
        &audio_tx,
        &peer.audio.runtime,
        &peer.away,
        &cb,
        token,
    );
    sync_viewer_lifecycle(&peer.throttle, &tasks.out_tx);
    let mut connected_notified = false;
    let mut seen_dpi = HashSet::new();
    let mut dpi_ranges: BTreeMap<String, &'static [u16]> = BTreeMap::new();
    let mut fast_rtt = FastRtt::default();
    let mut last_fps: i32 = 0;
    let mut last_kbps: i32 = 0;
    let mut max_bps: u64 = 0;
    let mut demanded_bps: u64 = 0;
    let mut last_path_kind: String = selected_path(&conn).0.as_str().to_string();
    let mut last_emitted_rtt: i32 = 0;
    // The silence check (as on Windows): when the host last sent anything,
    // whether this connection got its picture going (`Info`), whether the
    // host is asking its user, and since when the session has been redialing.
    let mut last_heard = tokio::time::Instant::now();
    let mut live = false;
    let mut consent = false;
    let mut paused = false;
    let mut hint = HINT_NONE;
    let mut rejoin_since: Option<Instant> = None;
    let mut referee = PathReferee::new(initial_path_id(&conn));
    let mut ref_tick = tokio::time::interval(Duration::from_millis(250));
    ref_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ref_tick.tick().await;
    let silence = tokio::time::sleep_until(last_heard + silence_limit(live, consent));
    tokio::pin!(silence);

    loop {
        let picture_due = tasks.first_video.deadline(
            consent || paused || peer.throttle.load(Ordering::Relaxed) == THROTTLE_AWAY,
            hint, tokio::time::Instant::now(),
        );
        if let Some(due) = picture_due && due < silence.deadline() {
            silence.as_mut().reset(due);
        }
        let ev = tokio::select! {
            m = tasks.inbound_rx.recv() => LoopEvent::Inbound(m),
            Some(m) = tasks.aux_rx.recv() => LoopEvent::Aux(m),
            Some(snap) = tasks.delivery_rx.recv() => LoopEvent::Delivery(snap),
            Some((epoch, frame)) = tasks.decode_fault_rx.recv() => LoopEvent::DecoderStalled(epoch, frame),
            m = ctrl_rx.recv() => LoopEvent::Outbound(m),
            c = clip_rx.recv() => LoopEvent::Clipboard(c),
            r = route_rx.recv() => LoopEvent::SwitchRoute(r),
            _ = ref_tick.tick() => LoopEvent::RefereeTick,
            Ok(()) = peer.can_hevc.changed() => LoopEvent::CodecFallback,
            _ = &mut silence => LoopEvent::Watch,
        };
        let (ev, mut pending_route) = arbitrate_session_event(ev, || conn.close_reason().is_some());
        let was_inhibited = consent || paused;
        let was_inbound = matches!(&ev, LoopEvent::Inbound(Some(_)));
        if was_inbound {
            last_heard = tokio::time::Instant::now();
        }

        let mut lost: Option<Rejoin> = None;
        let mut fresh = None;
        match ev {
            LoopEvent::Outbound(Some(Msg::TouchFrame(_))) if !touch_supported.load(Ordering::Relaxed) => {}
            LoopEvent::Outbound(Some(Msg::Throttle { .. })) => {
                sync_viewer_lifecycle(&peer.throttle, &tasks.out_tx);
                let _ = tasks.rx_ev_tx.send(RxEvent::OutputDemandChanged);
            }
            LoopEvent::DecoderStalled(epoch, frame) => {
                tracing::warn!(epoch, frame, "hardware decoder produced no recovery picture");
                tasks.abort_all();
                frame_q.close();
                let _ = writer_tx.send(None);
                finish_decode_stall(
                    cancel.load(Ordering::Acquire),
                    || conn.close(0u32.into(), b"viewer-decode-no-output"),
                    |reason| cb.on_session_state(token, "error", reason),
                );
                line.close().await;
                return; // terminal for this attempt: no redial loop or generic status overwrite
            }
            LoopEvent::Outbound(Some(Msg::NeedKey { epoch: 0 })) => {
                let _ = tasks.rx_ev_tx.send(RxEvent::RestartEpoch(None));
            }
            LoopEvent::Outbound(Some(msg)) => {
                if let Msg::SetMonitorDpi { monitor_id, dpi_percent } = &msg {
                    let Some(steps) = dpi_ranges.get(monitor_id).copied() else { continue };
                    if *dpi_percent != 0 && !steps.contains(dpi_percent) { continue; }
                    (peer.vdisplay.save_monitor_dpi)(monitor_id, *dpi_percent);
                }
                let _ = tasks.out_tx.send(msg);
            }
            LoopEvent::Outbound(None) => break,
            LoopEvent::Clipboard(Some((format, data))) => {
                if live {
                    tasks.clip.send_local(format, data);
                }
            }
            LoopEvent::Clipboard(None) => break,
            LoopEvent::SwitchRoute(None) => break,
            LoopEvent::Delivery(mut snap) => {
                if conn.close_reason().is_none() {
                    let prev_active = referee.active_path();
                    snap.control_ok =
                        tokio::time::Instant::now().saturating_duration_since(last_heard)
                            < Duration::from_secs(2);
                    let decision = referee.on_delivery(Instant::now(), snap);
                    apply_referee_decision(&line, &conn, &tasks, prev_active, decision, &mut referee).await;
                }
            }
            LoopEvent::RefereeTick => {
                if conn.close_reason().is_none() {
                    let primary_relays = rc_net::select::primary();
                    let candidates = candidates_from_conn(&conn, &primary_relays, is_lan);
                    let away = peer.throttle.load(Ordering::Relaxed) == THROTTLE_AWAY;
                    let active = live && !paused && !away && demanded_bps > 0;
                    let demand = ActiveDemand { demanded_bps, active };
                    let prev_active = referee.active_path();
                    let decision = referee.tick(Instant::now(), &candidates, demand);
                    apply_referee_decision(&line, &conn, &tasks, prev_active, decision, &mut referee).await;
                }
            }
            LoopEvent::CodecFallback => {
                conn.close(0u32.into(), b"retry");
                lost = Some(Rejoin::CodecFallback);
            }
            LoopEvent::Watch => {
                let now = tokio::time::Instant::now();
                if host_silent(last_heard, now, live, consent) {
                    tracing::info!(
                        "nothing from the host for {:.1} s: redialing",
                        now.saturating_duration_since(last_heard).as_secs_f64()
                    );
                    conn.close(0u32.into(), b"");
                    lost = Some(Rejoin::Lost);
                } else if picture_due.is_some_and(|due| now >= due) && !tasks.first_video.received.load(Ordering::Relaxed) {
                    tasks.abort_all();
                    conn.close(0u32.into(), b"");
                    cb.on_session_state(token, "disconnected", tr("已连接，但 18 秒内未收到完整视频帧", "Connected, but no complete video frame arrived within 18 seconds."));
                    line.close().await;
                    return;
                } else {
                    silence.as_mut().reset(last_heard + silence_limit(live, consent));
                }
            }
            LoopEvent::SwitchRoute(Some(mut want)) => {
                while let Ok(v) = route_rx.try_recv() {
                    want = v;
                }
                if !peer.should_switch(line.relay_only, want, cb.as_ref(), token) {
                    continue;
                }
                if fail_pending_display(&initial_display) {
                    tasks.abort_all();
                    conn.close(CLOSE_DISPLAY_UNAVAILABLE.into(), b"");
                    cb.on_session_state(token, "disconnected", tr("所选显示器就绪前线路已切换", "The route changed before the selected display was ready."));
                    line.close().await;
                    return;
                }
                cb.on_notice(token, if want {
                    tr("正在切换到只走中转…", "Switching to relay only…")
                } else {
                    tr("正在切换到自动线路…", "Switching to automatic routing…")
                });

                // Manual route switches don't emit "connecting". Don't keep the previous
                // host hint during the switch or on a fresh link that never sends one.
                cb.on_relative_mouse(token, false);
                touch_supported.store(false, Ordering::Relaxed);
                cb.on_touch_capability(token, false);
                let _ = writer_tx.send(None);
                tasks.abort_all();
                reset_takeover_ui(cb.as_ref(), token, &mut hint);
                conn.close(0u32.into(), b"");
                // Closed first: a 只走中转 line's next endpoint has the same key.
                line.close().await;

                let parts = match peer.connect(want, None, true).await {
                    Ok(parts) => {
                        cb.on_route_changed(token, want);
                        cb.on_notice(token, if want {
                            tr("已切到只走中转", "Switched to relay only.")
                        } else {
                            tr("已切到自动线路", "Switched to automatic routing.")
                        });
                        Ok(parts)
                    }
                    Err(err @ DialErr::Fatal(_)) => Err(err),
                    Err(err1) if want && testing_relay() => {
                        // Primary relay + 只走中转 is an explicit test of that relay:
                        // never fall back to direct/auto (matching Windows `view.rs`).
                        cb.on_route_changed(token, true);
                        cb.on_notice(token, tr("首选自建中转连接失败，未回退直连", "The preferred relay failed. No direct connection was attempted."));
                        Err(err1)
                    }
                    Err(_) => {
                        let fallback = !want;
                        cb.on_route_changed(token, fallback);
                        cb.on_notice(token, tr("切换线路失败，正在恢复原线路…", "Route switch failed. Restoring the previous route…"));
                        peer.connect(fallback, None, true).await
                    }
                };
                match parts {
                    Ok((new_line, new_conn, new_send, new_recv)) => {
                        if cancel.load(Ordering::Relaxed) {
                            new_conn.close(CLOSE_USER_EXIT.into(), b"");
                            new_line.close().await;
                            return;
                        }
                        line = new_line;
                        fresh = Some((new_conn, new_send, new_recv));
                    }
                    Err(err2) => {
                        if !cancel.load(Ordering::Relaxed) {
                            cb.on_session_state(token, "disconnected", &err2.into_message());
                        }
                        return;
                    }
                }
            }
            LoopEvent::Inbound(None) => {
                if fail_pending_display(&initial_display) {
                    tasks.abort_all();
                    let reason = conn.close_reason().as_ref().map(close_reason_text)
                        .unwrap_or_else(|| tr("所选显示器就绪前连接已中断", "The connection ended before the selected display was ready.").into());
                    conn.close(CLOSE_DISPLAY_UNAVAILABLE.into(), b"");
                    if !cancel.load(Ordering::Relaxed) {
                        cb.on_session_state(token, "disconnected", &reason);
                    }
                    line.close().await;
                    return;
                }
                if conn.close_reason().is_none() {
                    let _ = tokio::time::timeout(Duration::from_secs(1), conn.closed()).await;
                }
                let reason = conn.close_reason();
                lost = active_rejoin(reason.as_ref(), cancel.load(Ordering::Acquire));
                if lost.is_none() {
                    tasks.abort_all();
                    break;
                }
                if reason.is_none() {
                    conn.close(0u32.into(), b"");
                }
            }
            LoopEvent::Inbound(Some(msg)) | LoopEvent::Aux(msg) => match msg {
                Msg::Hint { what: HINT_NO_DISPLAY } if fail_pending_display(&initial_display) => {
                    tasks.abort_all();
                    conn.close(CLOSE_DISPLAY_UNAVAILABLE.into(), b"");
                    cb.on_session_state(token, "disconnected", tr("所选显示器已不可用", "The selected display is no longer available."));
                    line.close().await;
                    return;
                }
                Msg::Waiting => {
                    consent = true;
                    cb.on_session_state(token, "waiting_consent", tr("等待对方在电脑上点击「允许」…", "Waiting for someone to click Allow on the computer…"));
                }
                Msg::Paused { on } => {
                    paused = on;
                    if on {
                        cb.on_session_state(token, "paused", tr("正在尝试建立直连，画面已暂停…", "Video paused while trying a direct connection…"));
                    } else if connected_notified {
                        cb.on_session_state(token, "connected", "");
                    }
                }
                Msg::Info { width, height, encoder, streaming: s } => {
                    touch_supported.store(s.multi_touch_supported, Ordering::Relaxed);
                    cb.on_touch_capability(token, s.multi_touch_supported);
                    cb.on_host_mac(token, s.host_mac);
                    max_bps = u64::from(s.max_kbps).saturating_mul(1000);
                    cb.on_stream_info(token, width as i32, height as i32, &encoder, s.fps as i32, s.max_kbps as i32);
                    live = true;
                    consent = false;
                    if rejoin_since.take().is_some() {
                        cb.on_notice(token, tr("已重连", "Reconnected."));
                    }
                    if !connected_notified {
                        connected_notified = true;
                        cb.on_session_state(token, "connected", "");
                    }
                }
                Msg::Monitors { list, current } => {
                    let active = list.get(current as usize).map(|m| m.id.as_str()).filter(|id| !id.is_empty());
                    let (awaiting_display, display_failed) = {
                        let mut pending = initial_display.lock().unwrap();
                        if let Some(initial) = pending.as_mut() {
                            initial.observe(active);
                            (true, initial.failed)
                        } else {
                            (false, false)
                        }
                    };
                    if display_failed {
                        tasks.abort_all();
                        conn.close(CLOSE_DISPLAY_UNAVAILABLE.into(), b"");
                        cb.on_session_state(token, "disconnected", tr("所选显示器已不可用", "The selected display is no longer available."));
                        line.close().await;
                        return;
                    }
                    let remembered_dpi = (peer.vdisplay.on_monitors)(&list);
                    dpi_ranges.clear();
                    for m in &list {
                        let steps = dpi_steps(m);
                        if m.id.is_empty() || steps.is_empty() { continue; }
                        dpi_ranges.insert(m.id.clone(), steps);
                        if seen_dpi.insert(m.id.clone())
                            && let Some(&dpi) = remembered_dpi.get(&m.id)
                            && dpi != m.dpi_percent && steps.contains(&dpi)
                        {
                            let _ = tasks.out_tx.send(Msg::SetMonitorDpi { monitor_id: m.id.clone(), dpi_percent: dpi });
                        }
                    }
                    if !awaiting_display && let Some(id) = active {
                        (peer.vdisplay.on_active_display_id)(id);
                    }
                    let items: Vec<MonitorJson<'_>> = list
                        .iter()
                        .enumerate()
                        .map(|(i, m)| MonitorJson {
                            index: i,
                            name: &m.name,
                            id: &m.id,
                            x: m.x,
                            y: m.y,
                            width: m.width,
                            height: m.height,
                            primary: m.primary,
                            rotation: m.rotation,
                            hz: m.hz,
                            is_virtual: m.is_virtual,
                            kind: m.kind,
                            slot: m.slot,
                            dpi_percent: m.dpi_percent,
                            dpi_min_percent: m.dpi_min_percent,
                            dpi_max_percent: m.dpi_max_percent,
                            dpi_steps: dpi_steps(m),
                        })
                        .collect();
                    if let Ok(json) = serde_json::to_string(&items) {
                        cb.on_monitors(token, &json, current as i32);
                    }
                }
                Msg::Windows { list } => {
                    let items: Vec<WindowJson<'_>> = list
                        .iter()
                        .map(|w| WindowJson {
                            hwnd: w.hwnd,
                            app_key: &w.app_key,
                            app_name: &w.app_name,
                            title: &w.title,
                            monitor: w.monitor,
                            minimized: w.minimized,
                            rx: w.rx as f32 / 65535.0,
                            ry: w.ry as f32 / 65535.0,
                            rw: w.rw as f32 / 65535.0,
                            rh: w.rh as f32 / 65535.0,
                        })
                        .collect();
                    if let Ok(json) = serde_json::to_string(&items) {
                        cb.on_windows(token, &json);
                    }
                }
                Msg::AppIcon { app_key, png } => {
                    if !png.is_empty() {
                        cb.on_app_icon(token, &app_key, &png);
                    }
                }
                Msg::WindowThumb { hwnd, png } => {
                    if !png.is_empty() {
                        cb.on_window_thumb(token, hwnd, &png);
                    }
                }
                Msg::Stats(s) => {
                    let (kind, rtt_ms) = selected_path(&conn);
                    let host_rtt = if s.path_rtt_us > 0 {
                        (s.path_rtt_us / 1000) as i32
                    } else {
                        rtt_ms.round() as i32
                    };
                    let rtt = fast_rtt.get_i32().unwrap_or(host_rtt);
                    last_fps = s.fps as i32;
                    last_kbps = s.kbps as i32;
                    demanded_bps = rc_net::referee::effective_demanded_bps(
                        s.kbps,
                        s.rate_kbps,
                        s.skipped_pm,
                        max_bps,
                    );
                    last_path_kind = kind.as_str().to_string();
                    last_emitted_rtt = rtt;
                    cb.on_stats(token, last_fps, last_kbps, rtt, &last_path_kind);
                }
                Msg::Hint { what } => {
                    if what != rc_proto::proto::HINT_NO_SAS {
                        hint = what;
                        consent = false;
                    }
                    cb.on_hint(token, what as i32, hint_text(what));
                }
                Msg::CursorShape { id, image } => {
                    if let Some(rgba) = cursor_to_rgba(&image) {
                        let (dw, dh) = image.display_size();
                        cb.on_cursor_shape(
                            token,
                            id as i32,
                            image.width as i32,
                            image.height as i32,
                            dw as i32,
                            dh as i32,
                            image.hot_x as i32,
                            image.hot_y as i32,
                            &rgba,
                        );
                    }
                }
                Msg::CursorUse { id } => {
                    cb.on_cursor_use(token, id as i32);
                }
                Msg::CursorHidden => {
                    cb.on_cursor_hidden(token);
                }
                Msg::ImeTarget { seq, field } => cb.on_ime_target(token, seq, field),
                Msg::CursorMeta { kind } => {
                    cb.on_cursor_meta(token, kind as i32);
                }
                Msg::CursorPos { visible, x, y } => {
                    cb.on_cursor_pos(token, visible, x as i32, y as i32);
                }
                Msg::RelativeMouse { active } if !cancel.load(Ordering::Acquire) => {
                    cb.on_relative_mouse(token, active);
                }
                Msg::VirtualDisplayDriverStatus { status, error } => {
                    cb.on_vdriver_status(token, status as i32, &error);
                }
                Msg::GamepadRumble { slot, large_motor, small_motor } => {
                    cb.on_gamepad_rumble(token, slot as i32, large_motor as i32, small_motor as i32);
                }
                Msg::GamepadDriverStatus { status, error } => {
                    cb.on_gamepad_driver_status(token, status as i32, &error);
                }
                Msg::VirtualDisplayError { message } => {
                    (peer.vdisplay.on_vdisplay_error)();
                    cb.on_vdisplay_error(token, &message);
                }
                Msg::PrivacyScreenState { on, error, allowed, physical } => {
                    cb.on_privacy_screen_state(token, on, &error, allowed, physical);
                }
                Msg::LockState { locked, can_unlock } => {
                    cb.on_lock_state(token, locked, can_unlock);
                }
                Msg::UnlockResult { ok, reason } => {
                    cb.on_unlock_result(token, ok, reason);
                }
                Msg::HostAudioState { volume, muted } => {
                    (peer.audio.on_host_audio_state)(volume, muted);
                }
                Msg::Ping { t_us } => {
                    let _ = tasks.out_tx.send(Msg::Pong { t_us });
                }
                Msg::Pong { t_us } => {
                    let now_us = tasks.ping_epoch.elapsed().as_micros() as u64;
                    let sample_ms = now_us.saturating_sub(t_us) as f64 / 1000.0;
                    let rtt = fast_rtt.push(sample_ms).round() as i32;
                    if last_emitted_rtt == 0 || (rtt - last_emitted_rtt).abs() >= 3 {
                        let (kind, _) = selected_path(&conn);
                        if kind != PathKind::None {
                            last_path_kind = kind.as_str().to_string();
                        }
                        last_emitted_rtt = rtt;
                        cb.on_stats(token, last_fps, last_kbps, rtt, &last_path_kind);
                    }
                }
                Msg::ClipOffer { seq, .. } => {
                    tasks.clip.on_offer(seq);
                }
                Msg::PathEpochAck { epoch, ok } => {
                    let prev_active = referee.active_path();
                    let decision = referee.on_nomination_ack(Instant::now(), epoch, ok);
                    if ok
                        && (epoch == referee.active_epoch()
                            || referee.trial_path().is_some_and(|(e, _)| e == epoch))
                    {
                        let _ = tasks.rx_ev_tx.send(RxEvent::PathEpoch(u64::from(epoch)));
                    }
                    apply_referee_decision(&line, &conn, &tasks, prev_active, decision, &mut referee).await;
                }
                _ => {}
            },
        }

        if was_inhibited != (consent || paused) {
            tasks.decode_inhibited.store(consent || paused, Ordering::Release);
            let _ = tasks.rx_ev_tx.send(RxEvent::OutputDemandChanged);
        }
        if was_inbound {
            let want = last_heard + silence_limit(live, consent);
            if want < silence.deadline() || silence.deadline() <= last_heard {
                silence.as_mut().reset(want);
            }
        }

        if let Some(why) = lost {
            let _ = writer_tx.send(None);
            tasks.abort_all();
            // Do not reuse a token and frame queue while that token is still proving
            // the initial display on the original connection.
            if fail_pending_display(&initial_display) {
                conn.close(CLOSE_DISPLAY_UNAVAILABLE.into(), b"");
                if !cancel.load(Ordering::Relaxed) {
                    cb.on_session_state(token, "disconnected", tr("所选显示器就绪前连接已中断", "The connection ended before the selected display was ready."));
                }
                line.close().await;
                return;
            }
            let since = *rejoin_since.get_or_insert_with(Instant::now);
            cb.on_session_state(
                token,
                "connecting",
                match why {
                    Rejoin::Handoff => tr("对方正在切换后台服务，重连中…", "The computer is switching background services. Reconnecting…"),
                    Rejoin::Lost => tr("连接中断，重连中…", "Connection interrupted. Reconnecting…"),
                    Rejoin::CodecFallback => tr("正在切换至 H.264…", "Switching to H.264…"),
                },
            );
            // Clear stale hints/host cursor after emitting "connecting" so iOS redial detection
            // still sees the previous state while Android doesn't mask the redial progress.
            reset_takeover_ui(cb.as_ref(), token, &mut hint);
            // Either select branch can win when the route request and close
            // are both ready. Only a recoverable close reaches this point.
            while let Ok(want) = route_rx.try_recv() {
                pending_route = Some(want);
            }
            let switch_route = pending_route.filter(|&want| peer.should_switch(line.relay_only, want, cb.as_ref(), token));
            let deadline = since + REJOIN_FOR;
            let rejoined = tokio::time::timeout_at(deadline.into(), rejoin(
                &mut peer, &mut line, why, switch_route, deadline, &cancel, &ep_slot, &net_change, &cb, token,
            )).await.unwrap_or_else(|_| Err(rejoin_timeout().into()));
            match rejoined {
                Ok(parts) => {
                    if cancel.load(Ordering::Relaxed) {
                        parts.0.close(CLOSE_USER_EXIT.into(), b"");
                        line.close().await;
                        return;
                    }
                    fresh = Some(parts);
                }
                Err(e) => {
                    if !cancel.load(Ordering::Relaxed) {
                        cb.on_session_state(token, "disconnected", &e);
                    }
                    line.close().await;
                    return;
                }
            }
        }

        // A new connection (redialed or another line).
        let Some((new_conn, new_send, new_recv)) = fresh else { continue };
        // Abort is asynchronous: wait for the old producers before clearing their queues.
        if let Err(err) = (&mut tasks.video).await && !err.is_cancelled() {
            tracing::error!(%err, "old video receiver failed during takeover");
        }
        if let Err(err) = (&mut tasks.uni_tasks).await && !err.is_cancelled() {
            tracing::error!(%err, "old uni-stream receiver failed during takeover");
        }
        frame_q.clear();
        reset_takeover_ui(cb.as_ref(), token, &mut hint);
        conn = new_conn;
        *conn_slot.lock().unwrap() = Some(conn.clone());
        *ep_slot.lock().unwrap() = line.own_ep();
        seen_dpi.clear();
        dpi_ranges.clear();
        fast_rtt.reset();
        last_emitted_rtt = 0;
        last_fps = 0;
        last_kbps = 0;
        max_bps = 0;
        demanded_bps = 0;
        last_path_kind = selected_path(&conn).0.as_str().to_string();
        peer.audio.runtime.request_reset();
        while clip_rx.try_recv().is_ok() {}
        touch_supported.store(false, Ordering::Relaxed);
        tasks = spawn_conn_tasks(&conn, new_send, new_recv, &writer_tx, &frame_q, &audio_tx, &peer.audio.runtime, &peer.away, &cb, token);
        referee = PathReferee::new(initial_path_id(&conn));
        flush_takeover_ctrl(&mut ctrl_rx, &peer, &tasks.out_tx, &cb, token);
        last_heard = tokio::time::Instant::now();
        live = false;
        consent = false;
        paused = false;
        silence.as_mut().reset(last_heard + silence_limit(live, consent));
        // `Info` on the new connection says "connected" again (the host may
        // ask its user first).
        connected_notified = false;
    }

    if !cancel.load(Ordering::Relaxed) {
        let reason = match conn.close_reason() {
            Some(err) => close_reason_text(&err),
            None => tr("连接已断开", "Disconnected.").into(),
        };
        cb.on_session_state(token, "disconnected", &reason);
    }
    line.close().await;
}

enum LoopEvent {
    Inbound(Option<Msg>),
    Aux(Msg),
    Outbound(Option<Msg>),
    Clipboard(Option<(u8, Vec<u8>)>),
    SwitchRoute(Option<bool>),
    Delivery(DeliverySnapshot),
    DecoderStalled(u32, u32),
    RefereeTick,
    CodecFallback,
    Watch,
}

// An event queued on an already-closed connection must not overwrite its close
// reason. In particular a path-rollback redial can coincide with a decoder deadline.
fn arbitrate_session_event(event: LoopEvent, is_closed: impl FnOnce() -> bool) -> (LoopEvent, Option<bool>) {
    if matches!(event, LoopEvent::Watch | LoopEvent::CodecFallback | LoopEvent::DecoderStalled(..) | LoopEvent::SwitchRoute(Some(_)))
        && is_closed()
    {
        let route = if let LoopEvent::SwitchRoute(want) = event { want } else { None };
        (LoopEvent::Inbound(None), route)
    } else {
        (event, None)
    }
}

/// Close the exact failed transport first: this releases the host's gated sender even
/// for a static desktop. The UI already exits fullscreen on Error and offers reconnect.
fn finish_decode_stall(cancelled: bool, close: impl FnOnce(), notify: impl FnOnce(&str)) {
    close();
    if !cancelled {
        notify(tr("视频解码未输出画面，请重新连接。", "Video decoding produced no picture. Please reconnect."));
    }
}

// The UI keeps the same session token. A healthy new host may never send a clear hint
// or another cursor position, so discard the previous link's state before accepting frames.
fn reset_takeover_ui(cb: &dyn Callback, token: u64, hint: &mut u8) {
    if *hint != HINT_NONE {
        *hint = HINT_NONE;
        cb.on_hint(token, HINT_NONE as i32, "");
    }
    cb.on_cursor_pos(token, false, 0, 0);
    cb.on_ime_target(token, 0, 0);
}

/// Throttle messages in the mobile command queue wake the writer; their
/// payload may predate a newer lifecycle transition or the last dial snapshot.
fn sync_viewer_lifecycle(throttle: &AtomicU8, out_tx: &mpsc::UnboundedSender<Msg>) -> bool {
    let fps = throttle.load(Ordering::Relaxed);
    let _ = out_tx.send(Msg::Throttle { fps });
    fps == THROTTLE_AWAY
}

/// Filters queued messages across a route switch or redial takeover: drops stale pointer/key
/// input, rejects buffered one-shot virtual-display actions with an explicit error, and
/// re-synchronizes the latest desired audio/view state onto the fresh connection.
fn flush_takeover_ctrl(
    ctrl_rx: &mut mpsc::UnboundedReceiver<Msg>,
    peer: &Peer,
    out_tx: &mpsc::UnboundedSender<Msg>,
    cb: &Arc<dyn Callback>,
    token: u64,
) {
    let mut dropped_vdisplay_op = false;
    let mut dropped_driver_install = false;
    let mut dropped_gamepad_driver_install = false;
    let mut resync_audio = false;
    let mut resync_quality = false;
    let mut resync_watch = false;
    let mut resync_focus = false;
    let mut pending_select_monitor: Option<u8> = None;
    let mut resync_keyframe = false;

    while let Ok(msg) = ctrl_rx.try_recv() {
        match msg {
            ref input if is_common_input(input) => {}
            Msg::InputTick { .. } | Msg::TouchFrame(_) | Msg::ReleaseAll | Msg::SetMonitorDpi { .. } => {}
            Msg::VirtualDisplayCreate { .. } | Msg::VirtualDisplayClose { .. } => {
                dropped_vdisplay_op = true;
            }
            Msg::VirtualDisplayDriverInstall => {
                dropped_driver_install = true;
            }
            Msg::GamepadDriverInstall => {
                dropped_gamepad_driver_install = true;
            }
            Msg::Audio(_) => resync_audio = true,
            Msg::Quality(_) => resync_quality = true,
            Msg::WatchWindows { .. } => resync_watch = true,
            Msg::FocusWindow { .. } => {
                pending_select_monitor = None;
                resync_focus = true;
            }
            Msg::SelectMonitor { index } => {
                resync_focus = false;
                pending_select_monitor = Some(index);
            }
            Msg::NeedKey { .. } => resync_keyframe = true,
            Msg::Throttle { .. } => {}
            other => {
                let _ = out_tx.send(other);
            }
        }
    }

    if dropped_driver_install {
        let message = tr("线路切换中，请重试安装驱动", "The route is changing. Retry the driver installation.");
        cb.on_vdriver_status(token, 3, message);
        cb.on_vdisplay_error(token, message);
    }
    if dropped_gamepad_driver_install {
        cb.on_gamepad_driver_status(token, 3, tr("线路切换中，请重试安装手柄驱动", "The route is changing. Retry the gamepad driver installation."));
    }
    if dropped_vdisplay_op {
        cb.on_vdisplay_error(token, tr("线路切换中，请重试显示操作", "The route is changing. Retry the display operation."));
    }
    if resync_audio {
        let _ = out_tx.send(Msg::Audio((peer.audio.build_cfg)()));
    }
    let vs = peer.view_state.lock().unwrap().clone();
    if resync_quality {
        let _ = out_tx.send(Msg::Quality(vs.quality));
    }
    if resync_watch {
        let _ = out_tx.send(Msg::WatchWindows { mode: vs.watch_windows });
    }
    if let Some(index) = pending_select_monitor {
        let _ = out_tx.send(Msg::SelectMonitor { index });
    } else if resync_focus {
        let _ = out_tx.send(Msg::FocusWindow {
            hwnd: vs.focus_window.unwrap_or(0),
        });
    }
    // Reconcile with the new stream even if no lifecycle message was queued.
    let away = sync_viewer_lifecycle(&peer.throttle, out_tx);
    if resync_keyframe && !away {
        let _ = out_tx.send(Msg::NeedKey { epoch: 1 });
    }
}

fn cursor_to_rgba(img: &CursorImage) -> Option<Vec<u8>> {
    if !img.valid() {
        return None;
    }
    let w = img.width as usize;
    let h = img.height as usize;
    let stride = CursorImage::stride(img.width);
    let mut out = vec![0u8; w * h * 4];

    let mask_bit = |row: usize, x: usize| -> bool {
        let byte = img.mask.get(row * stride + (x >> 3)).copied().unwrap_or(0);
        (byte & (0x80 >> (x & 7))) != 0
    };

    // Pixels Windows draws by inverting the screen (AND bit 1, XOR value non-zero). Mobile cannot
    // invert what is under an overlay, so they are drawn light with a dark halo instead.
    let mut invert_pts = vec![false; w * h];
    // Premultiplied RGBA8888.
    const INVERT_PX: [u8; 4] = [245, 245, 248, 245];

    if img.is_color() {
        let has_alpha = img.color.chunks_exact(4).any(|p| p[3] != 0);
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let (b, g, r, a) = (
                    img.color[i],
                    img.color[i + 1],
                    img.color[i + 2],
                    img.color[i + 3],
                );
                if has_alpha {
                    out[i] = r.min(a);
                    out[i + 1] = g.min(a);
                    out[i + 2] = b.min(a);
                    out[i + 3] = a;
                } else if !mask_bit(y, x) {
                    out[i..i + 4].copy_from_slice(&[r, g, b, 255]);
                } else if (r, g, b) != (0, 0, 0) {
                    // No alpha channel: the colour bitmap is the XOR mask, so AND 1 with a
                    // non-zero colour inverts (e.g. a monochrome I-beam Windows scaled to 32 bpp).
                    invert_pts[y * w + x] = true;
                    out[i..i + 4].copy_from_slice(&INVERT_PX);
                }
            }
        }
    } else {
        for y in 0..h {
            for x in 0..w {
                let and_b = mask_bit(y, x);
                let xor_b = mask_bit(h + y, x);
                let i = (y * w + x) * 4;
                match (and_b, xor_b) {
                    (false, false) => out[i..i + 4].copy_from_slice(&[0, 0, 0, 255]),
                    (false, true) => out[i..i + 4].copy_from_slice(&[255, 255, 255, 255]),
                    (true, false) => out[i..i + 4].copy_from_slice(&[0, 0, 0, 0]),
                    (true, true) => {
                        invert_pts[y * w + x] = true;
                        out[i..i + 4].copy_from_slice(&INVERT_PX);
                    }
                }
            }
        }
    }
    if invert_pts.iter().any(|&v| v) {
        // Add a subtle 1px dark halo around invert pixels (e.g. IDC_IBEAM)
        // so the cursor stays crisp over both bright white and dark backgrounds.
        for y in 0..h {
            for x in 0..w {
                let idx = y * w + x;
                if out[idx * 4 + 3] != 0 {
                    continue;
                }
                let touches_invert = (x > 0 && invert_pts[idx - 1])
                    || (x + 1 < w && invert_pts[idx + 1])
                    || (y > 0 && invert_pts[idx - w])
                    || (y + 1 < h && invert_pts[idx + w]);
                if touches_invert {
                    // Premultiplied dark outline (alpha 185).
                    out[idx * 4..idx * 4 + 4].copy_from_slice(&[14, 14, 18, 185]);
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_net_hook() -> NetHook {
        NetHook {
            create_session_endpoint: Arc::new(|secret, _own, _extra, relay_only, _proof| {
                Box::pin(async move {
                    let mut b = Endpoint::builder(iroh::endpoint::presets::Minimal)
                        .secret_key(secret)
                        .alpns(vec![ALPN.to_vec()])
                        .transport_config(transport_config());
                    if relay_only {
                        b = b
                            .clear_ip_transports()
                            .relay_mode(iroh::RelayMode::Default);
                    }
                    Ok(b.bind().await?)
                })
            }),
            learn_relays: Arc::new(|_| {}),
        }
    }

    #[test]
    fn mobile_queue_reports_overflow_and_keeps_the_new_keyframe() {
        let q = FrameQueue::new();
        let (tx, _) = mpsc::unbounded_channel();
        q.bind(tx.clone());
        let picture = |frame, key| Delivered {
            recovery_key: false,
            epoch: 0,
            header: rc_proto::proto::FrameHeader { key, hevc: false, yuv444: false, width: 64, height: 48, host_us: 0 },
            data: bytes::Bytes::new(),
            complete_at: Instant::now(),
            frame,
        };
        for i in 0..8 {
            assert!(matches!(q.push(&tx, picture(i, i == 0)), FramePush::Queued));
        }
        assert!(matches!(q.push(&tx, picture(8, false)), FramePush::DroppedPFrame));
        assert!(matches!(q.push(&tx, picture(9, true)), FramePush::Queued));
        assert_eq!(q.pop().unwrap().0.frame, 9);
        assert!(matches!(q.push(&tx, picture(10, false)), FramePush::Queued));
        q.close();
        assert!(q.pop().is_none());
        assert!(matches!(q.push(&tx, picture(10, true)), FramePush::Closed));
    }

    #[test]
    fn display_scale_menu_respects_reported_range_and_read_only() {
        let mut m = rc_proto::proto::MonitorDesc {
            dpi_percent: 225, dpi_min_percent: 175, dpi_max_percent: 300, ..Default::default()
        };
        assert_eq!(dpi_steps(&m), &[175, 200, 225, 250, 300]);
        m.dpi_min_percent = 0;
        m.dpi_max_percent = 0;
        assert!(dpi_steps(&m).is_empty());
    }

    fn app_close(code: u32) -> ConnectionError {
        ConnectionError::ApplicationClosed(iroh::endpoint::ApplicationClose {
            error_code: code.into(),
            reason: Default::default(),
        })
    }

    async fn local_ep() -> Endpoint {
        Endpoint::builder(iroh::endpoint::presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .bind()
            .await
            .unwrap()
    }

    fn test_peer(lobby: LobbyEndpoint) -> Peer {
        let quality = Quality { fit_w: 0, fit_h: 0, short: 0, fps: 60, kbps: 0, yuv444: false, auto_fps: true };
        Peer {
            device_secret: SecretKey::generate(),
            session_key: SecretKey::generate(),
            can_hevc: watch::channel(true).1,
            target: SecretKey::generate().public(),
            candidates: Arc::new(|| (Vec::new(), Vec::new(), Vec::new())),
            on_poisoned_addrs: Arc::new(|| {}),
            view_state: Arc::new(Mutex::new(SessionViewState {
                quality,
                focus_window: None,
                watch_windows: WIN_WATCH_FULL,
            })),
            lobby,
            vdisplay: VdisplayHook {
                build_hello: Arc::new(VdisplayHello::default),
                on_active_display_id: Arc::new(|_| {}),
                on_monitors: Arc::new(|_| BTreeMap::new()),
                save_monitor_dpi: Arc::new(|_, _| {}),
                on_vdisplay_error: Arc::new(|| {}),
            },
            audio: AudioHook {
                build_cfg: Arc::new(AudioCfg::default),
                runtime: Arc::new(crate::audio::AudioRuntime::new(true, 100)),
                on_active_rate: Arc::new(|_| {}),
                on_host_audio_state: Arc::new(|_, _| {}),
            },
            net: test_net_hook(),
            throttle: Arc::new(AtomicU8::new(0)),
            away: Arc::new(watch::channel(false).0),
        }
    }

    /// 自动 runs on the lobby's endpoint (never closed by the session, swapped
    /// for the lobby's new one before a redial); 只走中转 gets one of its own.
    #[tokio::test]
    async fn auto_lines_share_the_lobby_endpoint() {
        let lobby_slot = Arc::new(Mutex::new(Some(local_ep().await)));
        let slot = lobby_slot.clone();
        let lobby: LobbyEndpoint = Arc::new(move || slot.lock().unwrap().clone());
        let peer = test_peer(lobby);
        let first = lobby_slot.lock().unwrap().clone().unwrap();

        let mut line = peer.open(false).await.unwrap();
        assert!(line.shared && line.proof.is_empty() && line.own_ep().is_none());
        assert_eq!(line.ep.id(), first.id());
        line.close().await;
        assert!(!first.is_closed());

        let rebuilt = local_ep().await;
        *lobby_slot.lock().unwrap() = Some(rebuilt.clone());
        first.close().await;
        line.refresh(&peer);
        assert_eq!(line.ep.id(), rebuilt.id());

        let own = peer.open(true).await.unwrap();
        assert!(!own.shared && !own.proof.is_empty() && own.own_ep().is_some());
        assert_eq!(own.ep.id(), peer.session_key.public());
        own.close().await;
        assert!(own.ep.is_closed() && !rebuilt.is_closed());

        // The iOS connect option changes the first subscription message on the shared line.
        let host = Endpoint::builder(iroh::endpoint::presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        let port = host.bound_sockets().into_iter().find(|addr| addr.is_ipv4()).unwrap().port();
        let host_addr = SocketAddr::from(([127, 0, 0, 1], port));
        let vdisplay_hello = VdisplayHello { auto_mode: 1, prefer_physical: true, ..VdisplayHello::default() };
        let mut peer = Peer {
            target: host.id(),
            candidates: Arc::new(move || (vec![host_addr], Vec::new(), Vec::new())),
            vdisplay: VdisplayHook {
                build_hello: Arc::new(move || vdisplay_hello.clone()),
                on_active_display_id: Arc::new(|_| {}),
                on_monitors: Arc::new(|_| BTreeMap::new()),
                save_monitor_dpi: Arc::new(|_, _| {}),
                on_vdisplay_error: Arc::new(|| {}),
            },
            ..peer
        };
        peer.view_state.lock().unwrap().watch_windows = 0;
        let read_initial = async {
            let conn = host.accept().await.unwrap().await.unwrap();
            let (_, mut recv) = conn.accept_bi().await.unwrap();
            assert!(matches!(read_msg(&mut recv).await.unwrap(), Msg::Hello { vdisplay, .. }
                if !vdisplay.rejoin && vdisplay.prefer_physical && vdisplay.auto_mode == 0 && vdisplay.last_display_id == "screen-B"));
            assert!(matches!(read_msg(&mut recv).await.unwrap(), Msg::WatchWindows { mode: 0 }));
            assert!(matches!(read_msg(&mut recv).await.unwrap(), Msg::Audio(_)));
            assert!(matches!(read_msg(&mut recv).await.unwrap(), Msg::Throttle { fps: THROTTLE_AWAY }));
            // Resume after the actual dial wrote AWAY, but before handing the writer to the session.
            (conn, recv)
        };
        peer.throttle.store(THROTTLE_AWAY, Ordering::Relaxed);
        let (dial, (_host_conn, mut recv)) = tokio::time::timeout(Duration::from_secs(12), async {
            tokio::join!(peer.connect(false, Some("screen-B"), false), read_initial)
        }).await.unwrap();
        let (_line, _conn, mut send, _recv) = dial.unwrap();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        peer.throttle.store(0, Ordering::Relaxed);
        assert!(!sync_viewer_lifecycle(&peer.throttle, &out_tx));
        send.write_all(&out_rx.try_recv().unwrap().encode()).await.unwrap();
        assert!(matches!(tokio::time::timeout(Duration::from_secs(5), read_msg(&mut recv)).await.unwrap().unwrap(),
            Msg::Throttle { fps: 0 }));
        host.close().await;
        rebuilt.close().await;
    }

    #[test]
    fn initial_display_rejects_an_observed_fallback_or_transport_loss() {
        for active in [Some("screen-A"), None] {
            let mut display = InitialDisplay { id: "screen-B".into(), reported: false, failed: false };
            display.observe(Some("screen-B"));
            assert!(display.reported && !display.failed);
            display.observe(active);
            display.observe(Some("screen-B"));
            assert!(display.failed, "a later matching report must not undo an observed fallback");
        }
        let pending = Arc::new(Mutex::new(Some(InitialDisplay { id: "screen-B".into(), reported: true, failed: false })));
        assert!(fail_pending_display(&pending));
        assert!(pending.lock().unwrap().as_ref().unwrap().failed);
        assert!(!fail_pending_display(&Arc::new(Mutex::new(None))));
    }

    #[test]
    fn rejoins_on_loss_and_handoff_but_not_on_the_hosts_reasons() {
        assert_eq!(rejoin_for(Some(&ConnectionError::TimedOut)), Some(Rejoin::Lost));
        assert_eq!(rejoin_for(Some(&ConnectionError::Reset)), Some(Rejoin::Lost));
        assert_eq!(rejoin_for(None), Some(Rejoin::Lost));
        assert_eq!(rejoin_for(Some(&ConnectionError::LocallyClosed)), None);
        let local = ConnectionError::LocallyClosed;
        assert_eq!(active_rejoin(Some(&local), true), None);
        assert_eq!(active_rejoin(Some(&local), false), Some(Rejoin::Lost));
        assert_eq!(active_rejoin(Some(&app_close(CLOSE_DENIED)), false), None);
        assert!(matches!(DialErr::stream_failure(Some(&local), String::new()), DialErr::EndpointClosed));
        assert!(matches!(DialErr::stream_failure(Some(&app_close(CLOSE_DENIED)), String::new()), DialErr::Fatal(_)));
        assert_eq!(rejoin_for(Some(&app_close(CLOSE_HANDOFF))), Some(Rejoin::Handoff));
        for code in [
            CLOSE_DENIED,
            CLOSE_NOT_MET,
            CLOSE_BUSY,
            CLOSE_LOCKED,
            CLOSE_DISCONNECTED,
            CLOSE_TAKEN_OVER,
            CLOSE_STOPPED,
            CLOSE_SHUTDOWN,
            CLOSE_NO_ANSWER,
            CLOSE_NO_DIRECT,
            0,
        ] {
            assert_eq!(rejoin_for(Some(&app_close(code))), None, "code {code}");
        }
    }

    #[test]
    fn rejoin_backoff_is_short_and_bounded() {
        let now = Instant::now();
        let deadline = now + REJOIN_FOR;
        assert_eq!(REJOIN_FOR, Duration::from_secs(45));
        assert!(HOST_SILENT < REJOIN_FOR && RELAY_TRY < REJOIN_FOR);
        for (why, expected) in [
            (Rejoin::Lost, [0, 500, 1000, 2000, 2000, 2000, 2000]),
            (Rejoin::Handoff, [250, 500, 1000, 2000, 2000, 2000, 2000]),
        ] {
            let mut state = RejoinAttempts::new(why, now, deadline);
            for ms in expected {
                assert_eq!(state.next_delay(now), Some(Duration::from_millis(ms)));
            }
            state.attempts = u32::MAX;
            assert_eq!(state.next_delay(now), Some(Duration::from_secs(2)));
            let last = Duration::from_millis(7);
            assert_eq!(state.next_delay(deadline - last), Some(last));
            assert_eq!(state.next_delay(deadline), None);
        }
    }

    #[test]
    fn relay_rejoin_does_not_override_a_pinned_or_explicit_route() {
        let t = Instant::now();
        let r = RejoinAttempts::new(Rejoin::Lost, t, t + REJOIN_FOR);
        assert!(r.relay_only(true, None, false, t));
        assert!(!r.relay_only(true, None, false, t + RELAY_TRY));
        assert!(r.relay_only(true, None, true, t + RELAY_TRY));
        assert!(r.relay_only(false, Some(true), false, t + RELAY_TRY));
        assert!(!r.relay_only(true, Some(false), true, t));
    }

    #[test]
    fn numeric_close_actions_ignore_reason_bytes_and_do_not_retry_terminal_codes() {
        use CloseAction::*;
        for (code, expected) in [
            (CLOSE_HANDOFF, Retry(Rejoin::Handoff)),
            (CLOSE_PRIVACY_REBIND, PrivacyRebind),
            (CLOSE_LAYOUT_BUSY, LayoutBusy),
            (CLOSE_USER_EXIT, End(Some(CLOSE_USER_EXIT.into()))),
            (CLOSE_REPLACED, End(Some(CLOSE_REPLACED.into()))),
            (CLOSE_DENIED, End(Some(CLOSE_DENIED.into()))),
            (CLOSE_NOT_MET, End(Some(CLOSE_NOT_MET.into()))),
            (CLOSE_DISCONNECTED, End(Some(CLOSE_DISCONNECTED.into()))),
            (CLOSE_CAPTURE_FAILED, End(Some(CLOSE_CAPTURE_FAILED.into()))),
        ] {
            let err = ConnectionError::ApplicationClosed(iroh::endpoint::ApplicationClose {
                error_code: code.into(), reason: bytes::Bytes::from_static(b"privacy display rebind"),
            });
            assert_eq!(classify_close(Some(&err)), expected);
            assert_eq!(crate::control::terminal_close_code(&err), match expected {
                End(Some(_)) => Some(code), _ => None,
            });
            assert_eq!(rejoin_for(Some(&err)), match expected {
                Retry(why) => Some(why), _ => None,
            });
        }
        let raw = (1u64 << 32) | u64::from(CLOSE_HANDOFF);
        let unknown = ConnectionError::ApplicationClosed(iroh::endpoint::ApplicationClose {
            error_code: raw.try_into().unwrap(), reason: bytes::Bytes::new(),
        });
        assert_eq!(classify_close(Some(&unknown)), End(Some(raw)));
        assert!(close_reason_text_for(&unknown, true).contains(&raw.to_string()));
    }

    /// 16 px wide image (one 2-byte mask row each) with the AND bits of `and_row` on every row.
    fn color_img(and_row: u16, pixels: &[[u8; 4]]) -> CursorImage {
        let h = 1u16;
        let mut color = Vec::new();
        for x in 0..16 {
            color.extend_from_slice(pixels.get(x).unwrap_or(&[0, 0, 0, 0]));
        }
        CursorImage { width: 16, height: h, hot_x: 0, hot_y: 0, disp_w: 16, disp_h: h, color, mask: and_row.to_be_bytes().to_vec() }
    }

    fn px(out: &[u8], x: usize) -> [u8; 4] {
        out[x * 4..x * 4 + 4].try_into().unwrap()
    }

    #[test]
    fn color_without_alpha_uses_and_mask() {
        // x0: AND 0, red -> opaque red. x1: AND 1, black -> transparent.
        // x2: AND 1, white (XOR invert) -> visible invert pixel, not transparent.
        let img = color_img(0b0111_1111_1111_1111, &[[0, 0, 255, 0], [0, 0, 0, 0], [255, 255, 255, 0]]);
        let out = cursor_to_rgba(&img).unwrap();
        assert_eq!(px(&out, 0), [255, 0, 0, 255]);
        assert_eq!(px(&out, 2), [245, 245, 248, 245]);
        // x1 sits next to the invert pixel, so it gets the dark halo; x4 stays clear.
        assert_eq!(px(&out, 1)[3], 185);
        assert_eq!(px(&out, 4), [0, 0, 0, 0]);
    }

    #[test]
    fn color_with_alpha_is_premultiplied() {
        let img = color_img(0xFFFF, &[[200, 100, 50, 128]]);
        let out = cursor_to_rgba(&img).unwrap();
        assert_eq!(px(&out, 0), [50, 100, 128, 128]);
        assert_eq!(px(&out, 1), [0, 0, 0, 0]);
    }

    #[test]
    fn monochrome_xor_pixels_stay_visible() {
        // Rows: AND then XOR. x0 black, x1 white, x2 screen (AND 1, XOR 0), x3 invert.
        let and_row: u16 = 0b0011_1111_1111_1111;
        let xor_row: u16 = 0b0101_0000_0000_0000;
        let mut mask = and_row.to_be_bytes().to_vec();
        mask.extend_from_slice(&xor_row.to_be_bytes());
        let img = CursorImage { width: 16, height: 1, hot_x: 0, hot_y: 0, disp_w: 16, disp_h: 1, color: vec![], mask };
        let out = cursor_to_rgba(&img).unwrap();
        assert_eq!(px(&out, 0), [0, 0, 0, 255]);
        assert_eq!(px(&out, 1), [255, 255, 255, 255]);
        assert_eq!(px(&out, 3), [245, 245, 248, 245]);
        // x2 and x4 border the invert pixel and get the halo; x6 stays transparent.
        assert_eq!(px(&out, 2)[3], 185);
        assert_eq!(px(&out, 4)[3], 185);
        assert_eq!(px(&out, 6), [0, 0, 0, 0]);
    }

    #[test]
    fn queued_decode_timeout_defers_to_transport_close_but_live_timeout_stays_terminal() {
        let ev = || LoopEvent::DecoderStalled(4, 7);
        assert!(matches!(arbitrate_session_event(ev(), || false), (LoopEvent::DecoderStalled(4, 7), None)));
        for (reason, cancelled, expected) in [
            (ConnectionError::LocallyClosed, false, Some(Rejoin::Lost)), // path rollback exhausted
            (ConnectionError::LocallyClosed, true, None), // explicit cancel never redials
            (app_close(CLOSE_HANDOFF), false, Some(Rejoin::Handoff)),
            (app_close(CLOSE_DENIED), false, None), // must not mask a terminal peer close
        ] {
            let (event, route) = arbitrate_session_event(ev(), || true);
            assert!(matches!(event, LoopEvent::Inbound(None)));
            assert_eq!(route, None);
            assert_eq!(active_rejoin(Some(&reason), cancelled), expected);
        }
        assert!(matches!(arbitrate_session_event(LoopEvent::SwitchRoute(Some(true)), || true),
            (LoopEvent::Inbound(None), Some(true))));
        assert!(matches!(arbitrate_session_event(LoopEvent::Inbound(Some(Msg::Waiting)), || panic!("not a timer")),
            (LoopEvent::Inbound(Some(Msg::Waiting)), None)));
    }

    #[test]
    fn decoder_stall_closes_failed_link_before_visible_error_and_respects_cancel() {
        use std::cell::RefCell;
        let effects = RefCell::new(Vec::new());
        finish_decode_stall(false, || effects.borrow_mut().push("close"), |message| {
            assert!(!message.is_empty());
            effects.borrow_mut().push("error");
        });
        assert_eq!(*effects.borrow(), ["close", "error"]);
        effects.borrow_mut().clear();
        finish_decode_stall(true, || effects.borrow_mut().push("close"), |_| panic!("cancelled session surfaced stale error"));
        assert_eq!(*effects.borrow(), ["close"]);
    }

    #[test]
    fn takeover_clears_old_frames_without_closing_the_queue() {
        let queue = FrameQueue::new();
        let (old, mut old_rx) = mpsc::unbounded_channel();
        queue.bind(old.clone());
        let frame = |frame, key| Delivered {
            recovery_key: false,
            epoch: 0,
            header: rc_proto::proto::FrameHeader {
                key, hevc: false, yuv444: false, width: 1920, height: 1080, host_us: 0,
            },
            data: bytes::Bytes::from_static(b"picture"),
            complete_at: Instant::now(),
            frame,
        };
        assert!(matches!(queue.push(&old, frame(9, true)), FramePush::Queued));
        let (_, delayed) = queue.pop().unwrap();
        assert!(matches!(queue.push(&old, frame(10, false)), FramePush::Queued));
        queue.clear();
        assert!(queue.inner.lock().unwrap().frames.is_empty());
        let (new, mut new_rx) = mpsc::unbounded_channel();
        queue.bind(new.clone());
        assert!(matches!(queue.push(&new, frame(0, true)), FramePush::Queued));
        assert!(matches!(queue.push(&old, frame(0, true)), FramePush::Closed));
        let receipt = KeyOutputReceipt::new(&delayed, 1, 0);
        receipt.watch_output();
        receipt.decoded();
        assert!(matches!(old_rx.try_recv(), Ok(RxEvent::WatchKeyOutput { epoch: 1, frame: 0 })));
        assert!(matches!(old_rx.try_recv(), Ok(RxEvent::KeyDecoded { epoch: 1, frame: 0 })));
        assert!(new_rx.try_recv().is_err());
        let (picture, owner) = queue.pop().unwrap();
        assert_eq!(picture.frame, 0);
        assert!(owner.same_channel(&new));
    }

    #[test]
    fn close_reasons_and_hints_follow_the_selected_language() {
        let failed = ConnectionError::ApplicationClosed(iroh::endpoint::ApplicationClose {
            error_code: CLOSE_CAPTURE_FAILED.into(),
            reason: b"detail".as_slice().into(),
        });
        let takeover = app_close(CLOSE_TAKEN_OVER);
        assert_eq!(close_reason_text_for(&takeover, false), "已被另一台设备接管");
        assert_eq!(close_reason_text_for(&takeover, true), "Taken over by another device.");
        for (en, locked, capture, unknown) in [
            (false, "已锁屏", "无法采集画面", "暂时无法发送画面"),
            (true, "is locked", "capture the screen", "can't send video"),
        ] {
            assert!(close_reason_text_for(&app_close(CLOSE_LOCKED), en).contains(locked));
            assert!(close_reason_text_for(&failed, en).contains(capture));
            assert!(close_reason_text_for(&failed, en).ends_with(": detail"));
            assert!(close_reason_text_for(&app_close(9999), en).contains("code 9999"));
            assert_eq!(hint_text_for(HINT_NONE, en), "");
            assert!(hint_text_for(HINT_LOCKED, en).contains(locked));
            assert!(hint_text_for(HINT_RDP, en).contains("RDP"));
            assert!(hint_text_for(255, en).contains(unknown));
        }
    }

    #[test]
    fn issue11_first_video_is_per_connection_not_control_activity() {
        let t = tokio::time::Instant::now();
        let mut video = FirstVideo::default();
        assert_eq!(video.deadline(true, HINT_NONE, t), None);
        let due = t + REJOIN_INFO_WAIT;
        assert_eq!(video.deadline(false, HINT_NONE, t), Some(due));
        assert_eq!(video.deadline(false, HINT_NONE, due), Some(due));
        assert_eq!(video.deadline(false, HINT_RDP, due), None);
        let resume = due + REJOIN_INFO_WAIT;
        assert_eq!(video.deadline(false, HINT_RDP, resume), None);
        let next = resume + REJOIN_INFO_WAIT;
        assert_eq!(video.deadline(false, HINT_NONE, resume), Some(next));
        assert_eq!(video.deadline(false, HINT_NONE, next), Some(next));
        video.received.store(true, Ordering::Relaxed);
        assert_eq!(video.deadline(false, HINT_NONE, next), None);
        assert!(FirstVideo::default().deadline(false, HINT_NONE, next).is_some());
        for code in [CLOSE_DISPLAY_UNAVAILABLE, CLOSE_CAPTURE_FAILED] {
            let reason = app_close(code);
            assert_eq!(rejoin_for(Some(&reason)), None);
            assert!(!close_reason_text(&reason).contains("code"));
        }
        assert_eq!(capture_failure_text("capture", b"invalid\n@status connected"), "capture");
    }

    #[test]
    fn elevated_hint_has_text_and_keeps_first_video_deadline() {
        let text = hint_text(HINT_ELEVATED);
        assert!(!text.is_empty());
        assert_ne!(text, hint_text(255));
        let t = tokio::time::Instant::now();
        let mut video = FirstVideo::default();
        assert_eq!(video.deadline(false, HINT_ELEVATED, t), Some(t + REJOIN_INFO_WAIT));
    }

    #[test]
    fn silence_limit_matches_session_phase() {
        assert_eq!(silence_limit(false, false), REJOIN_INFO_WAIT);
        assert_eq!(silence_limit(false, true), WAITING_INFO_WAIT);
        assert_eq!(silence_limit(true, false), HOST_SILENT);
        assert_eq!(silence_limit(true, true), HOST_SILENT);
    }

    #[test]
    fn waiting_silence_expires_55_seconds_after_the_last_control_message() {
        let waiting = tokio::time::Instant::now();
        let at = |seconds| waiting + Duration::from_secs(seconds);
        let silent = |last_control, now| host_silent(last_control, now, false, true);
        assert!(!silent(waiting, at(40)));
        assert!(silent(waiting, at(55)));

        let control = at(40);
        assert!(!silent(control, at(55)));
        assert!(!silent(control, at(95) - Duration::from_nanos(1)));
        assert!(silent(control, at(95)));
    }

    #[derive(Default)]
    struct RecordingCb {
        hints: Mutex<Vec<(u64, i32, String)>>,
        positions: Mutex<Vec<(u64, bool, i32, i32)>>,
        ime_targets: Mutex<Vec<(u64, u32, u32)>>,
        errors: Mutex<Vec<(u64, String)>>,
        driver_statuses: Mutex<Vec<(u64, i32, String)>>,
    }
    impl Callback for RecordingCb {
        fn on_devices_updated(&self, _: &str) {}
        fn on_session_state(&self, _: u64, _: &str, _: &str) {}
        fn on_stream_info(&self, _: u64, _: i32, _: i32, _: &str, _: i32, _: i32) {}
        fn on_monitors(&self, _: u64, _: &str, _: i32) {}
        fn on_windows(&self, _: u64, _: &str) {}
        fn on_app_icon(&self, _: u64, _: &str, _: &[u8]) {}
        fn on_window_thumb(&self, _: u64, _: u64, _: &[u8]) {}
        fn on_stats(&self, _: u64, _: i32, _: i32, _: i32, _: &str) {}
        fn on_hint(&self, token: u64, code: i32, message: &str) {
            self.hints.lock().unwrap().push((token, code, message.to_string()));
        }
        fn on_notice(&self, _: u64, _: &str) {}
        fn on_cursor_shape(&self, _: u64, _: i32, _: i32, _: i32, _: i32, _: i32, _: i32, _: i32, _: &[u8]) {}
        fn on_cursor_use(&self, _: u64, _: i32) {}
        fn on_cursor_hidden(&self, _: u64) {}
        fn on_cursor_meta(&self, _: u64, _: i32) {}
        fn on_ime_target(&self, token: u64, seq: u32, field: u32) {
            self.ime_targets.lock().unwrap().push((token, seq, field));
        }
        fn on_cursor_pos(&self, token: u64, visible: bool, x: i32, y: i32) {
            self.positions.lock().unwrap().push((token, visible, x, y));
        }
        fn on_vdriver_status(&self, t: u64, s: i32, e: &str) {
            self.driver_statuses.lock().unwrap().push((t, s, e.to_string()));
        }
        fn on_vdisplay_error(&self, t: u64, m: &str) {
            self.errors.lock().unwrap().push((t, m.to_string()));
        }
        fn on_vdisplay_pref(&self, _: u64, _: &str) {}
        fn on_audio_state(&self, _: u64, _: &str) {}
        fn on_audio_pcm(&self, _: u64, _: i32, _: i32, _: &[u8]) {}
        fn on_route_changed(&self, _: u64, _: bool) {}
        fn on_video_frame(&self, _: u64, _: i32, _: bool, _: i32, _: i32, _: i64, _: &[u8]) {}
    }

    #[tokio::test]
    async fn live_relay_candidates_and_proof_refresh_follow_the_current_line() {
        let available = Arc::new(AtomicBool::new(false));
        let mut peer = test_peer(Arc::new(|| None));
        let flag = available.clone();
        peer.candidates = Arc::new(move || {
            let extra = if flag.load(Ordering::Relaxed) { vec!["https://own.example/".parse().unwrap()] } else { vec![] };
            (vec![], vec![], extra)
        });
        let cb = RecordingCb::default();
        assert!(!peer.should_switch(false, true, &cb, 1));
        available.store(true, Ordering::Relaxed);
        assert!(peer.should_switch(false, true, &cb, 1));
        let mut line = peer.open(true).await.unwrap();
        let old = line.ep.clone();
        let slot = Mutex::new(line.own_ep());
        line.proof_expires = unix_now() - 1;
        line.proof = DeviceProof::issue(&peer.device_secret, old.id(), line.proof_expires).encode();
        line.prepare_redial(&peer, true, &slot).await.unwrap();
        assert!(old.is_closed());
        assert!(!slot.lock().unwrap().as_ref().unwrap().is_closed());
        let proof = DeviceProof::check(&line.proof, &line.ep.id(), unix_now()).unwrap();
        assert_eq!(proof.device, peer.device_secret.public());
        assert_eq!(proof.expires, line.proof_expires);
        assert_eq!(line.ep.id(), old.id());
        line.close().await;
        available.store(false, Ordering::Relaxed);
        assert!(!peer.should_switch(false, true, &cb, 1));
    }

    #[tokio::test]
    async fn cancelling_an_unpublished_dial_closes_its_endpoint() {
        let mut peer = test_peer(Arc::new(|| None));
        let (tx, mut rx) = mpsc::unbounded_channel();
        peer.net.create_session_endpoint = Arc::new(move |secret, _, _, _, _| {
            let tx = tx.clone();
            Box::pin(async move {
                let ep = Endpoint::builder(iroh::endpoint::presets::Minimal)
                    .secret_key(secret).relay_mode(iroh::RelayMode::Disabled).bind().await?;
                tx.send(ep.clone()).unwrap();
                Ok(ep)
            })
        });
        let task = tokio::spawn(async move { peer.connect(false, None, false).await });
        let ep = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
        task.abort();
        assert!(task.await.err().unwrap().is_cancelled());
        tokio::time::timeout(Duration::from_secs(3), ep.closed()).await.unwrap();
    }

    #[tokio::test]
    async fn rejoin_deadline_prevents_dial_after_handoff_wait() {
        let lobby = local_ep().await;
        let mut peer = test_peer(Arc::new(move || Some(lobby.clone())));
        peer.candidates = Arc::new(|| panic!("must not dial after the deadline"));
        let mut line = peer.open(false).await.unwrap();
        let cb: Arc<dyn Callback> = Arc::new(RecordingCb::default());
        let result = rejoin(&mut peer, &mut line, Rejoin::Handoff, None, Instant::now() + Duration::from_millis(20),
            &AtomicBool::new(false), &Mutex::new(None), &tokio::sync::Notify::new(), &cb, 1).await;
        assert_eq!(result.err().as_deref(), Some(rejoin_timeout()));
        line.ep.close().await;
    }

    #[tokio::test]
    async fn rejoin_applies_pending_route_and_aux_cannot_hold_control_open() {
        let lobby = local_ep().await;
        let mut peer = test_peer(Arc::new(move || Some(lobby.clone())));
        let host = Endpoint::builder(iroh::endpoint::presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .clear_ip_transports().bind_addr("127.0.0.1:0").unwrap()
            .alpns(vec![ALPN.to_vec()]).bind().await.unwrap();
        let addr = host.bound_sockets()[0];
        peer.target = host.id();
        peer.candidates = Arc::new(move || (vec![addr], vec![], vec![]));
        let cb: Arc<dyn Callback> = Arc::new(RecordingCb::default());
        let mut line = peer.open(true).await.unwrap();
        let slot = Mutex::new(line.own_ep());
        tokio::time::timeout(Duration::from_secs(8), async {
            let accept = async {
                let conn = host.accept().await.unwrap().await.unwrap();
                let (send, recv) = conn.accept_bi().await.unwrap();
                (conn, send, recv)
            };
            let cancel = AtomicBool::new(false);
            let wake = tokio::sync::Notify::new();
            let redial = rejoin(&mut peer, &mut line, Rejoin::Lost, Some(false),
                Instant::now() + REJOIN_FOR, &cancel, &slot, &wake, &cb, 1);
            let (dial, (remote, mut control, mut host_recv)) = tokio::join!(redial, accept);
            assert!(matches!(read_msg(&mut host_recv).await.unwrap(), Msg::Hello { vdisplay, .. } if vdisplay.rejoin));
            let (conn, send, recv) = dial.unwrap();
            assert!(line.shared && !line.relay_only && slot.lock().unwrap().is_none());
            let (writer_tx, _writer_rx) = mpsc::unbounded_channel();
            let (audio, _audio_rx) = std::sync::mpsc::sync_channel(32);
            let mut tasks = spawn_conn_tasks(&conn, send, recv, &writer_tx, &Arc::new(FrameQueue::new()), &audio, &peer.audio.runtime, &peer.away, &cb, 1);
            let mut aux = remote.open_uni().await.unwrap();
            aux.write_all(&[STREAM_AUX]).await.unwrap();
            let icon = Msg::AppIcon { app_key: "app".into(), png: vec![1] }.encode();
            aux.write_all(&icon).await.unwrap();
            assert!(matches!(tasks.aux_rx.recv().await, Some(Msg::AppIcon { .. })));
            control.write_all(&Msg::Ping { t_us: 42 }.encode()).await.unwrap();
            control.finish().unwrap();
            assert!(matches!(tasks.inbound_rx.recv().await, Some(Msg::Ping { t_us: 42 })));
            assert!(tasks.inbound_rx.recv().await.is_none());
            assert!(conn.close_reason().is_none());
            aux.write_all(&icon).await.unwrap();
            assert!(matches!(tasks.aux_rx.recv().await, Some(Msg::AppIcon { .. })));
            drop(tasks);
            let closing = tokio::spawn({ let ep = line.ep.clone(); async move { ep.close().await } });
            let reason = conn.closed().await;
            assert!(matches!(reason, ConnectionError::LocallyClosed));
            assert_eq!(active_rejoin(Some(&reason), false), Some(Rejoin::Lost));
            closing.await.unwrap();
        }).await.unwrap();
        host.close().await;
    }

    #[tokio::test]
    async fn hevc_caps_follow_probe_and_fallback_only_restarts_once() {
        let host = Endpoint::builder(iroh::endpoint::presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .clear_ip_transports().bind_addr("127.0.0.1:0").unwrap()
            .alpns(vec![ALPN.to_vec()]).bind().await.unwrap();
        let addr = host.bound_sockets()[0];
        for supported in [false, true] {
            let lobby = local_ep().await;
            let peer = test_peer(Arc::new(move || Some(lobby.clone())));
            let (ready, ready_rx) = tokio::sync::oneshot::channel();
            let session = ActiveSession::start(
                peer.device_secret, host.id(), Arc::new(move || (vec![addr], vec![], vec![])),
                peer.on_poisoned_addrs, 0, 0, 60, false, supported, peer.lobby, peer.vdisplay,
                peer.audio, peer.net, Arc::new(RecordingCb::default()), WIN_WATCH_FULL,
                99, 1, None, || {}, ready_rx,
            );
            ready.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(8), async {
                for attempt in 0..if supported { 3 } else { 1 } {
                    let conn = host.accept().await.unwrap().await.unwrap();
                    let (_send, mut recv) = conn.accept_bi().await.unwrap();
                    let Msg::Hello { caps, vdisplay, .. } = read_msg(&mut recv).await.unwrap() else {
                        panic!("expected Hello");
                    };
                    let offered = supported && attempt == 0;
                    assert_eq!(caps & CAN_HEVC != 0, offered);
                    assert_eq!(vdisplay.rejoin, attempt != 0);
                    assert_eq!(session.fallback_to_h264(), offered);
                    assert!(!session.fallback_to_h264());
                    if offered {
                        assert!(matches!(conn.closed().await, ConnectionError::ApplicationClosed(c)
                            if c.error_code.into_inner() == 0 && c.reason.as_ref() == b"retry"));
                    } else if attempt == 1 {
                        // An ordinary later redial must retain the fallback.
                        conn.close(CLOSE_HANDOFF.into(), b"handoff");
                    } else {
                        conn.close(CLOSE_NOT_MET.into(), b"test finished");
                    }
                }
            }).await.unwrap();
            session.close();
        }
        host.close().await;
    }

    #[tokio::test]
    async fn ime_target_reaches_the_active_session_callback() {
        let lobby = local_ep().await;
        let mut peer = test_peer(Arc::new(move || Some(lobby.clone())));
        let host = Endpoint::builder(iroh::endpoint::presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .clear_ip_transports().bind_addr("127.0.0.1:0").unwrap()
            .alpns(vec![ALPN.to_vec()]).bind().await.unwrap();
        let addr = host.bound_sockets()[0];
        peer.target = host.id();
        peer.candidates = Arc::new(move || (vec![addr], vec![], vec![]));
        let cb = Arc::new(RecordingCb::default());
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let (_input_tx, input_rx) = mpsc::unbounded_channel();
        let (_clip_tx, clip_rx) = mpsc::unbounded_channel();
        let (_route_tx, route_rx) = mpsc::unbounded_channel();
        let session = run_session(peer, Default::default(), false, ctrl_tx, ctrl_rx, input_rx, clip_rx,
            route_rx, Default::default(), Default::default(), Default::default(), Default::default(), cb.clone(), 99);
        tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(session, async {
                let conn = host.accept().await.unwrap().await.unwrap();
                let (mut send, mut recv) = conn.accept_bi().await.unwrap();
                assert!(matches!(read_msg(&mut recv).await.unwrap(), Msg::Hello { .. }));
                for msg in [Msg::ImeTarget { seq: 12, field: 48 }, Msg::ImeTarget { seq: 13, field: 0 }, Msg::Ping { t_us: 42 }] {
                    send.write_all(&msg.encode()).await.unwrap();
                }
                // Pong is ordered after both callbacks; no timing sleeps.
                while read_msg(&mut recv).await.unwrap() != (Msg::Pong { t_us: 42 }) {}
                assert_eq!(*cb.ime_targets.lock().unwrap(), [(99, 12, 48), (99, 13, 0)]);
                conn.close(CLOSE_NOT_MET.into(), b"test finished");
            });
        }).await.unwrap();
        host.close().await;
    }

    #[tokio::test]
    async fn takeover_filters_stale_input_and_resyncs_config() {

        let lobby: LobbyEndpoint = Arc::new(|| None);
        let quality = Quality { fit_w: 0, fit_h: 0, short: 1080, fps: 60, kbps: 0, yuv444: false, auto_fps: false };
        let peer = Peer {
            device_secret: SecretKey::generate(),
            session_key: SecretKey::generate(),
            can_hevc: watch::channel(true).1,
            target: SecretKey::generate().public(),
            candidates: Arc::new(|| (Vec::new(), Vec::new(), Vec::new())),
            on_poisoned_addrs: Arc::new(|| {}),
            view_state: Arc::new(Mutex::new(SessionViewState {
                quality: quality.clone(),
                focus_window: Some(42),
                watch_windows: 1,
            })),
            lobby,
            vdisplay: VdisplayHook {
                build_hello: Arc::new(VdisplayHello::default),
                on_active_display_id: Arc::new(|_| {}),
                on_monitors: Arc::new(|_| BTreeMap::new()),
                save_monitor_dpi: Arc::new(|_, _| {}),
                on_vdisplay_error: Arc::new(|| {}),
            },
            audio: AudioHook {
                build_cfg: Arc::new(|| AudioCfg { enabled: true, channels: 1, lossless: true, max_rate_hz: 48000, host_volume: 55 }),
                runtime: Arc::new(crate::audio::AudioRuntime::new(true, 100)),
                on_active_rate: Arc::new(|_| {}),
                on_host_audio_state: Arc::new(|_, _| {}),
            },
            net: test_net_hook(),
            throttle: Arc::new(AtomicU8::new(0)),
            away: Arc::new(watch::channel(false).0),
        };

        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        ctrl_tx.send(Msg::InputTick { ms: 100 }).unwrap();
        ctrl_tx.send(Msg::MouseDelta { dx: -4, dy: 9 }).unwrap();
        ctrl_tx.send(Msg::ReleaseAll).unwrap();
        ctrl_tx.send(Msg::MouseButton { button: 0, down: true }).unwrap();
        ctrl_tx.send(Msg::Key { scan: 0x1E, down: true }).unwrap();
        ctrl_tx.send(Msg::TextInput { text: "stale".into() }).unwrap();
        ctrl_tx.send(Msg::ImeTapUp { seq: 7 }).unwrap();
        ctrl_tx.send(Msg::VirtualDisplayCreate { width: 1920, height: 1080, hz: 60, dpi_percent: 100, auto: false }).unwrap();
        ctrl_tx.send(Msg::VirtualDisplayDriverInstall).unwrap();
        ctrl_tx.send(Msg::SetMonitorDpi { monitor_id: "screen".into(), dpi_percent: 150 }).unwrap();
        ctrl_tx.send(Msg::Audio(AudioCfg::default())).unwrap();
        ctrl_tx.send(Msg::Quality(quality.clone())).unwrap();
        ctrl_tx.send(Msg::WatchWindows { mode: 1 }).unwrap();

        let rec = Arc::new(RecordingCb::default());
        let cb: Arc<dyn Callback> = rec.clone();
        let mut hint = HINT_NO_DISPLAY;
        reset_takeover_ui(cb.as_ref(), 99, &mut hint);
        assert_eq!(hint, HINT_NONE);
        assert_eq!(rec.hints.lock().unwrap().as_slice(), &[(99, HINT_NONE as i32, String::new())]);
        assert_eq!(rec.positions.lock().unwrap().as_slice(), &[(99, false, 0, 0)]);
        // A second takeover has no stale hint but must still clear the host cursor.
        reset_takeover_ui(cb.as_ref(), 99, &mut hint);
        assert_eq!(rec.hints.lock().unwrap().len(), 1);
        assert_eq!(rec.positions.lock().unwrap().as_slice(), &[(99, false, 0, 0); 2]);
        assert_eq!(*rec.ime_targets.lock().unwrap(), [(99, 0, 0); 2]);

        flush_takeover_ctrl(&mut ctrl_rx, &peer, &out_tx, &cb, 99);

        let mut sent = Vec::new();
        while let Ok(m) = out_rx.try_recv() {
            sent.push(m);
        }
        assert!(!sent.iter().any(|m| matches!(m, Msg::MouseDelta { .. } | Msg::MouseButton { .. } | Msg::Key { .. } | Msg::TextInput { .. } | Msg::InputTick { .. } | Msg::VirtualDisplayCreate { .. } | Msg::VirtualDisplayDriverInstall | Msg::SetMonitorDpi { .. })));
        assert!(!sent.iter().any(|m| matches!(m, Msg::ReleaseAll | Msg::ImeTapUp { .. })));
        assert!(sent.iter().any(|m| matches!(m, Msg::Audio(a) if a.channels == 1 && a.host_volume == 55)));
        assert!(sent.iter().any(|m| matches!(m, Msg::Quality(q) if q.short == 1080)));
        assert!(sent.iter().any(|m| matches!(m, Msg::WatchWindows { mode: 1 })));
        assert_eq!(rec.driver_statuses.lock().unwrap().as_slice(), &[(99, 3, "线路切换中，请重试安装驱动".to_string())]);
        assert_eq!(rec.errors.lock().unwrap().len(), 2);

        for expected in [THROTTLE_AWAY, 0, 5] {
            let away = expected == THROTTLE_AWAY;
            // Commands in the queue may describe an earlier lifecycle or FPS state.
            peer.throttle.store(expected, Ordering::Relaxed);
            ctrl_tx.send(Msg::Throttle { fps: if away { 0 } else { THROTTLE_AWAY } }).unwrap();
            ctrl_tx.send(Msg::NeedKey { epoch: 0 }).unwrap();
            flush_takeover_ctrl(&mut ctrl_rx, &peer, &out_tx, &cb, 99);
            assert!(matches!(out_rx.try_recv(), Ok(Msg::Throttle { fps }) if fps == expected));
            if !away {
                assert!(matches!(out_rx.try_recv(), Ok(Msg::NeedKey { epoch: 1 })));
            }
            assert!(out_rx.try_recv().is_err());
        }
        flush_takeover_ctrl(&mut ctrl_rx, &peer, &out_tx, &cb, 99);
        assert!(matches!(out_rx.try_recv(), Ok(Msg::Throttle { fps: 5 })));
        assert!(out_rx.try_recv().is_err());
    }
}
