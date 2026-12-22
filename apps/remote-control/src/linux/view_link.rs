//! Linux uses the regular desktop ALPN, device proof and shared FEC/reorder logic.
//! Unlike mobile, do not advertise HEVC or replace encoded reference pictures.
use super::{ViewArgs, gui::Wake};
use crate::{
    codec::Picture,
    i18n::tr,
    net,
    proto::{self, Msg, Quality, read_msg},
};
use anyhow::Result;
use iroh::{
    SecretKey,
    endpoint::{Connection, ConnectionError, RecvStream, SendStream},
};
use rc_viewer::{
    clipboard::ClipSession,
    control::{StampedMsg, encode_stamped_batch},
    video_rx::{self, FramePush},
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        mpsc::sync_channel,
    },
    time::Duration,
};
use tokio::sync::{Notify, mpsc, watch};
use winit::event_loop::EventLoopProxy;

#[path = "view_decode.rs"]
mod decode;

#[derive(Default)]
pub(super) struct State {
    pub status: String,
    pub hint: Option<&'static str>,
    pub notice: Option<String>,
    pub ready: bool,
    pub view_only: bool,
    pub next: Option<Picture>,
    pub displays: Vec<String>,
    pub current: usize,
    pub received: Option<String>,
    pub decoded: u64,
    pub superseded: u64,
}

#[derive(Clone)]
pub(super) struct Shared {
    pub state: Arc<Mutex<State>>,
    pub proxy: EventLoopProxy<Wake>,
    pub sound: Arc<crate::sound::Switch>,
}
impl Shared {
    pub fn update(&self, edit: impl FnOnce(&mut State)) {
        edit(&mut self.state.lock().unwrap());
        let _ = self.proxy.send_event(Wake::Repaint);
    }
    pub fn status(&self, s: impl Into<String>) {
        self.update(|v| v.status = s.into());
    }
}

pub(super) enum Action {
    Control(StampedMsg),
    SendText(String),
    Close,
}

const INPUT_CAPACITY: usize = 256;

// Merge only the tail; a key, release, or clipboard operation is an ordering barrier.
fn coalesce(last: &Action, incoming: &mut Action) -> bool {
    use rc_viewer::control::{InputCoalescer, WheelPolicy};
    let (Action::Control(old), Action::Control(new)) = (last, incoming) else { return false };
    InputCoalescer(WheelPolicy::SameDirectionChecked).merge(old, new)
}

fn motion(action: &Action) -> bool {
    matches!(action, Action::Control(StampedMsg {
        msg: Msg::MouseMove { .. } | Msg::MouseDelta { .. } | Msg::Wheel { .. }, ..
    }))
}

#[derive(Default)]
pub(super) struct Outbox {
    queue: Mutex<VecDeque<Action>>,
    ready: Notify,
}

impl Outbox {
    pub fn send(&self, mut action: Action) -> bool {
        let mut q = self.queue.lock().unwrap();
        // Audio reflects the latest user choice. Do not bury a mute behind
        // input congestion or let an earlier enable turn capture back on.
        if matches!(&action, Action::Control(StampedMsg { msg: Msg::Audio(_), .. })) {
            q.retain(|a| !matches!(a, Action::Control(StampedMsg { msg: Msg::Audio(_), .. })));
            q.push_front(action);
            self.ready.notify_one();
            return true;
        }
        if let Some(last) = q.back_mut() && coalesce(last, &mut action) {
            *last = action;
            return true;
        }
        if q.len() >= INPUT_CAPACITY && !matches!(action, Action::Close) {
            if let Some(i) = q.iter().position(motion) {
                q.remove(i);
            } else if motion(&action) {
                return true; // never displace a key or a button to send motion
            } else {
                // Two emergency slots: preserve the triggering key/button up
                // and end this input epoch. Do not silently disconnect the viewer.
                if q.len() <= INPUT_CAPACITY + 1 {
                    if matches!(action, Action::Control(StampedMsg {
                        msg: Msg::Key { down: false, .. } | Msg::MouseButton { down: false, .. }, ..
                    })) {
                        q.push_back(action);
                    }
                    q.push_back(Action::Control(StampedMsg::plain(Msg::ReleaseAll)));
                }
                return false;
            }
        }
        q.push_back(action);
        self.ready.notify_one();
        true
    }

    async fn recv(&self) -> Action {
        loop {
            if let Some(a) = self.queue.lock().unwrap().pop_front() {
                return a;
            }
            self.ready.notified().await;
        }
    }
}

pub(super) async fn connect(
    args: ViewArgs,
    ui: Shared,
    actions: Arc<Outbox>,
) -> Result<()> {
    if let Some(at) = args.seconds.and_then(|s| std::time::Instant::now().checked_add(Duration::from_secs(s))) {
        let _ = ui.proxy.send_event(Wake::Deadline(at));
    }
    let device = net::load_key(&args.key.unwrap_or_else(net::default_key_path))?;
    let session = SecretKey::generate();
    let proof = crate::ident::issue(&device, session.public());
    let mut own = args.relay;
    let mut via = args.via;
    if args.no_public {
        own.retain(|u| net::public_index(u).is_none());
        via.retain(|u| net::public_index(u).is_none());
    }
    if via.is_empty() {
        via = own.clone();
        if !args.no_public && via.is_empty() {
            via = net::public_relays();
        }
    }
    let relays = net::Relays {
        own,
        public: !args.no_public,
        theirs: via.clone(),
        token: Some(proof.clone()),
        keep: false,
    };
    let ep = net::endpoint(session, &relays, true).await?;
    // Nothing except Close is sent from the UI during the handshake.
    let dial = tokio::select! {
        d=net::connect_with_fallback(&ep,args.id,&args.addr,&via,&[],proto::ALPN,Duration::from_secs(15),||None)=>Some(d.result),
        _=actions.recv()=>None,
    };
    let result = match dial {
        Some(net::DialResult::Connected(conn)) => {
            let result = stream(&conn, proof, args.fps, args.view_only, ui, actions).await;
            finish_stream(&conn, result).await
        }
        Some(net::DialResult::Failed(e)) => Err(e.into()),
        Some(net::DialResult::TimedOut) => Err(anyhow::anyhow!("{}", tr("连接超时", "Connection timed out"))),
        None => Ok(()),
    };
    ep.close().await;
    result
}

async fn finish_stream(conn: &Connection, result: Result<()>) -> Result<()> {
    // Stream EOF can beat the host's QUIC close frame. A successful stream
    // return is the local Close action and does not need a grace period.
    let reason = match conn.close_reason() {
        None if result.is_err() => {
            tokio::time::timeout(Duration::from_millis(300), conn.closed()).await.ok()
        }
        reason => reason,
    };
    match reason {
        Some(ConnectionError::ApplicationClosed(close)) => {
            match u32::try_from(close.error_code.into_inner()) {
                Ok(code) => Err(anyhow::anyhow!(net::close_text(code))),
                Err(_) => Err(ConnectionError::ApplicationClosed(close).into()),
            }
        }
        None => {
            conn.close(0u32.into(), b"viewer closed");
            result
        }
        Some(_) => result,
    }
}

async fn stream(
    conn: &Connection,
    proof: String,
    fps: u8,
    view_only: bool,
    ui: Shared,
    actions: Arc<Outbox>,
) -> Result<()> {
    let (mut tx, rx) = conn.open_bi().await?;
    let quality = Quality {
        fit_w: 1920,
        fit_h: 1080,
        short: 0,
        fps,
        kbps: 0,
        yuv444: false,
        auto_fps: false,
    };
    tx.write_all(
        &Msg::Hello {
            caps: if view_only {
                0
            } else {
                proto::CAN_RELATIVE_MOUSE
            },
            proof,
            quality,
            vdisplay: proto::VdisplayHello {
                read_only: view_only,
                ..Default::default()
            },
        }
        .encode(),
    )
    .await?;
    tx.write_all(
        &Msg::Audio(proto::AudioCfg {
            enabled: false,
            ..Default::default()
        })
        .encode(),
    )
    .await?;
    let (ctrl, control) = mpsc::unbounded_channel();
    let (offer, offers) = watch::channel(None);
    let clip = Arc::new(ClipSession::new(conn.clone(), ctrl.clone()));
    let audio_ui = ui.clone();
    let audio_control = ctrl.clone();
    let sound = crate::sound::playback(ui.sound.clone(), move |message| {
        // Stop host-side capture as well when the local sink is unavailable.
        let _ = audio_control.send(Msg::Audio(proto::AudioCfg { enabled: false, ..Default::default() }));
        audio_ui.update(|s| s.notice = Some(message));
    })?;
    let sound_on = ui.sound.clone();
    // Backpressure on whole encoded frames, never try_send/drop. FFmpeg is
    // confined to one dedicated worker. QUIC/reorder handles actual wire loss.
    let (packets, frames) = sync_channel::<rc_proto::reorder::Delivered>(2);
    let (rx_ev_tx, rx_ev_rx) = mpsc::unbounded_channel();
    let decode_ui = ui.clone();
    let repair = ctrl.clone();
    let decode_ev = rx_ev_tx.clone();
    let _worker = std::thread::Builder::new()
        .name("linux-h264".into())
        .spawn(move || decode::run(frames, decode_ui, repair, decode_ev))?;
    let video = video_rx::run(
        conn.clone(),
        ctrl.clone(),
        Some(rx_ev_rx),
        move |f| {
            let result = match packets.try_send(f) {
                Ok(()) => Ok(()),
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return FramePush::Closed,
                Err(std::sync::mpsc::TrySendError::Full(f)) => {
                    tokio::task::block_in_place(|| packets.send(f))
                }
            };
            if result.is_ok() {
                FramePush::Queued
            } else {
                FramePush::Closed
            }
        },
        move |packet| {
            if let Some(ticket) = sound_on.ticket() {
                let _ = sound.try_send((ticket, packet));
            }
        },
        || false,
        |_| {},
    );
    tokio::select! {
        r=read(rx,ui.clone(),ctrl.clone(),clip.clone(),offer)=>r,
        r=write(tx,control,actions,clip.clone(),ui.clone())=>r,
        r=receive(conn.clone(),ui.clone(),offers,rx_ev_tx)=>r,
        _=video=>Err(anyhow::anyhow!("{}", tr("视频流已结束", "Video stream ended"))),
        reason=conn.closed()=>Err(reason.into()),
    }
}

async fn write(
    mut tx: SendStream,
    mut control: mpsc::UnboundedReceiver<Msg>,
    actions: Arc<Outbox>,
    clip: Arc<ClipSession>,
    ui: Shared,
) -> Result<()> {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut wire = Vec::new();
    loop {
        let msg = tokio::select! {
            Some(m)=control.recv()=>StampedMsg::plain(m),
            a=actions.recv()=>match a{
                Action::Control(m) => m,
                Action::SendText(text) => {
                    if valid_text(&text) && !ui.state.lock().unwrap().view_only {
                        clip.send_local(1, text.into_bytes());
                    }
                    continue;
                }
                Action::Close => {
                    tx.write_all(&Msg::ReleaseAll.encode()).await?;
                    let _ = tx.finish();
                    return Ok(());
                }
            },
            _=tick.tick()=>StampedMsg::plain(Msg::Ping{t_us:crate::stats::now_us()}),
        };
        if matches!(&msg.msg, Msg::Audio(cfg) if cfg.enabled && ui.sound.ticket().is_none()) {
            continue;
        }
        if (rc_viewer::control::is_common_input(&msg.msg) || matches!(msg.msg, Msg::ClipOffer { .. }))
            && ui.state.lock().unwrap().view_only
        {
            continue;
        }
        wire.clear();
        encode_stamped_batch(&mut wire, [msg]);
        tx.write_all(&wire).await?;
    }
}

type Offer = (u32, u32, u8, usize);

async fn read(
    mut rx: RecvStream,
    ui: Shared,
    ctrl: mpsc::UnboundedSender<Msg>,
    clip: Arc<ClipSession>,
    offers: watch::Sender<Option<Offer>>,
) -> Result<()> {
    let mut latest = 0;
    loop {
        match read_msg(&mut rx).await? {
            Msg::Info {
                width,
                height,
                encoder,
                ..
            } => ui.update(|s| {
                s.ready = true;
                s.status = format!("{width} × {height}  ·  {encoder}");
            }),
            Msg::Monitors { current, list } => ui.update(|s| {
                s.current = current as usize;
                s.displays = list.into_iter().map(|m| m.name).collect();
            }),
            Msg::Waiting => ui.status(tr("等待对方允许", "Waiting for permission on the host")),
            Msg::Paused { on } => ui.status(if on { tr("已暂停", "Paused") } else { tr("已连接", "Connected") }),
            Msg::VirtualDisplayError { message } => {
                // Older hosts use this notice rather than a separate permissions
                // message. It can only revoke privileges, never restore them.
                if message.starts_with("View only: ") {
                    ui.update(|s| {
                        s.view_only = true;
                        s.received = None;
                    });
                    offers.send_replace(None);
                    clip.abort_pending();
                    let _ = ctrl.send(Msg::ReleaseAll);
                }
                ui.update(|s| s.notice = Some(message));
            }
            Msg::Audio(cfg) if !cfg.enabled => {
                ui.sound.set(false);
                let _ = ui.proxy.send_event(Wake::Repaint);
            }
            Msg::Hint { what } => ui.status(match what {
                proto::HINT_NONE => tr("已连接", "Connected"),
                proto::HINT_LOCKED => tr("对方已锁屏", "Host locked"),
                proto::HINT_NO_DISPLAY => tr("无可用显示器", "No display"),
                proto::HINT_ELEVATED => tr("当前焦点为管理员窗口，请安装后台服务", "Elevated window — install host service"),
                _ => tr("对方画面暂不可用", "Host display unavailable"),
            }),
            Msg::Ping { t_us } => {
                let _ = ctrl.send(Msg::Pong { t_us });
            }
            Msg::ClipOffer { seq, seen, format, bytes } if seq > latest => {
                latest = seq;
                clip.on_offer(seq);
                ui.update(|s| s.received = None);
                let valid = format == rc_viewer::clipboard::FORMAT_TEXT
                    && (1..=65536).contains(&bytes) && !ui.state.lock().unwrap().view_only;
                offers.send_replace(valid.then_some((seq, seen, format, bytes as usize)));
            }
            _ => {}
        }
    }
}

pub(super) fn valid_text(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 * 1024 && !s.contains('\0')
}

async fn receive(
    conn: Connection,
    ui: Shared,
    mut offers: watch::Receiver<Option<Offer>>,
    rx_events: mpsc::UnboundedSender<rc_viewer::video_rx::RxEvent>,
) -> Result<()> {
    const MAX_KEYFRAME_BYTES: u32 = 16 * 1024 * 1024;
    let mut applied = 0;
    loop {
        let mut stream = conn.accept_uni().await?;
        let mut tag = [0u8; 1];
        if stream.read_exact(&mut tag).await.is_err() {
            continue;
        }
        match tag[0] {
            proto::STREAM_KEYFRAME => {
                let tx = rx_events.clone();
                tokio::spawn(async move {
                    let mut hdr = [0u8; proto::KeyframeStreamHeader::SIZE];
                    if stream.read_exact(&mut hdr).await.is_err() { return; }
                    let Some(header) = proto::KeyframeStreamHeader::parse(&hdr, MAX_KEYFRAME_BYTES) else {
                        let _ = stream.stop(0u32.into());
                        return;
                    };
                    let mut payload = vec![0u8; header.len as usize];
                    if stream.read_exact(&mut payload).await.is_err() { return; }
                    let _ = tx.send(rc_viewer::video_rx::RxEvent::Keyframe {
                        header,
                        payload: bytes::Bytes::from(payload),
                    });
                });
            }
            proto::STREAM_CLIPBOARD => {
                if ui.state.lock().unwrap().view_only {
                    let _ = stream.stop(0u32.into());
                    continue;
                }
                // Do not buffer images, files or unbounded payloads. Even valid UTF-8
                // is held as a pending offer until the user explicitly clicks Copy.
                let read_one = async {
                    let mut header = [0u8; 13];
                    stream.read_exact(&mut header).await.ok()?;
                    let header @ (seq, _, format, len) =
                        rc_viewer::clipboard::decode_stream_header(header);
                    if seq <= applied || format != 1 || !(1..=65536).contains(&len) {
                        return None;
                    }
                    // The uni stream may arrive before the control message. Match
                    // the exact offer and reject stale, truncated or overlong data.
                    offers.wait_for(|o| *o == Some(header)).await.ok()?;
                    let data = stream.read_to_end(len).await.ok()?;
                    if data.len() != len || *offers.borrow() != Some(header) {
                        return None;
                    }
                    let text = String::from_utf8(data).ok().filter(|s| valid_text(s))?;
                    applied = seq;
                    Some(text)
                };
                if let Ok(Some(text)) = tokio::time::timeout(Duration::from_secs(3), read_one).await {
                    ui.update(|s| {
                        if !s.view_only && s.ready {
                            s.received = Some(text);
                        }
                    });
                }
            }
            _ => {
                let _ = stream.stop(0u32.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(msg: Msg) -> Action {
        Action::Control(StampedMsg::plain(msg))
    }

    #[tokio::test]
    async fn motion_bursts_preserve_key_order_and_release() {
        let q = Outbox::default();
        for x in 0..2048 {
            assert!(q.send(control(Msg::MouseMove { x, y: 1 })));
        }
        assert!(q.send(control(Msg::Key { scan: 30, down: true })));
        for _ in 0..1024 {
            assert!(q.send(control(Msg::MouseDelta { dx: 2, dy: -1 })));
        }
        assert!(q.send(control(Msg::Key { scan: 30, down: false })));
        assert!(q.send(control(Msg::ReleaseAll)));
        assert_eq!(q.queue.lock().unwrap().len(), 5);
        assert!(matches!(q.recv().await, Action::Control(StampedMsg { msg: Msg::MouseMove { x: 2047, .. }, .. })));
        assert!(matches!(q.recv().await, Action::Control(StampedMsg { msg: Msg::Key { down: true, .. }, .. })));
        assert!(matches!(q.recv().await, Action::Control(StampedMsg { msg: Msg::MouseDelta { dx: 2048, dy: -1024 }, .. })));
        assert!(matches!(q.recv().await, Action::Control(StampedMsg { msg: Msg::Key { down: false, .. }, .. })));
        assert!(matches!(q.recv().await, Action::Control(StampedMsg { msg: Msg::ReleaseAll, .. })));
    }

    #[test]
    fn saturated_non_motion_queue_reserves_release_without_closing() {
        let q = Outbox::default();
        for _ in 0..INPUT_CAPACITY {
            assert!(q.send(control(Msg::Key { scan: 30, down: true })));
        }
        assert!(!q.send(control(Msg::Key { scan: 30, down: false })));
        assert!(!q.send(control(Msg::Key { scan: 31, down: true })));
        let mut items = q.queue.lock().unwrap();
        assert_eq!(items.len(), INPUT_CAPACITY + 2);
        assert!(matches!(items.pop_back(), Some(Action::Control(StampedMsg { msg: Msg::ReleaseAll, .. }))));
        assert!(matches!(items.pop_back(), Some(Action::Control(StampedMsg { msg: Msg::Key { down: false, .. }, .. }))));
    }

    #[tokio::test]
    async fn stream_eof_does_not_hide_host_takeover() -> Result<()> {
        use iroh::{Endpoint, EndpointAddr, RelayMode, endpoint::presets::Minimal};

        let bind = || Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled)
            .bind_addr("127.0.0.1:0").unwrap();
        let alpn = b"test/takeover";
        let host = bind().alpns(vec![alpn.to_vec()]).bind().await?;
        let viewer = bind().bind().await?;
        let addr = EndpointAddr::new(host.id()).with_ip_addr(host.bound_sockets()[0]);
        let (viewer_conn, host_conn) = tokio::join!(viewer.connect(addr, alpn), async {
            host.accept().await.unwrap().await
        });
        let (viewer_conn, host_conn) = (viewer_conn?, host_conn?);
        let mut tx = host_conn.open_uni().await?;
        tx.write_all(b"x").await?;
        tx.finish()?;
        let mut rx = viewer_conn.accept_uni().await?;
        let mut byte = [0; 1];
        rx.read_exact(&mut byte).await?;
        let eof = rx.read_exact(&mut byte).await.unwrap_err();
        assert!(viewer_conn.close_reason().is_none());

        let (result, ()) = tokio::join!(
            biased;
            finish_stream(&viewer_conn, Err(eof.into())),
            async { host_conn.close(net::CLOSE_TAKEN_OVER.into(), b"takeover"); }
        );
        assert_eq!(result.unwrap_err().to_string(), net::close_text(net::CLOSE_TAKEN_OVER));
        Ok(())
    }

    #[test]
    fn utf8_clip_limit_is_in_bytes() {
        assert!(valid_text(&"🌍".repeat(16384)));
        assert!(!valid_text(&"🌍".repeat(16385)));
        assert!(!valid_text("a\0b"));
        assert!(!valid_text(""));
    }
}
