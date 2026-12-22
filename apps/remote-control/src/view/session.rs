use super::*;
use rc_viewer::control::{MousePacer, terminal_close_code};
use rc_viewer::session::{CloseAction, Rejoin as CoreRejoin, RejoinAttempts, REJOIN_FOR, classify_close};
use super::connection::{RELAY_TRY, Route};
use super::control::{
    coalesce_ctrl, drain_stale_inputs_for_reconnect, encode_stamped_batch, spawn_ctrl_read,
    spawn_watchdog,
};
#[cfg(windows)]
use super::decode::render_loop;
use super::stats::{RefereeInbox, referee_loop, script_loop, stats_loop};

fn is_blocking_hint(hint: u8) -> bool {
    !matches!(hint, crate::proto::HINT_NONE | crate::proto::HINT_ELEVATED)
}

fn is_handoff_close(conn: &Connection) -> bool {
    classify_close(conn.close_reason().as_ref()) == CloseAction::Retry(CoreRejoin::Handoff)
}

async fn check_terminal_refusal(conn: &Connection) -> Option<ConnectionError> {
    if conn.close_reason().is_none() {
        let _ = tokio::time::timeout(Duration::from_millis(300), conn.closed()).await;
    }
    conn.close_reason().filter(|reason| matches!(classify_close(Some(reason)),
        CloseAction::LayoutBusy | CloseAction::PrivacyRebind | CloseAction::End(Some(1..))))
}

#[derive(Debug, PartialEq, Eq)]
enum ReconnectRefusal {
    CloseImmediately(String),
    NotifyAndClose(String),
}

fn reconnect_refusal_action(
    detached: bool,
    reason: &ConnectionError,
    privacy_err: Option<&str>,
) -> ReconnectRefusal {
    let why = refusal(reason.clone(), privacy_err)
        .unwrap_or_else(|| tr("对方结束了会话", "Session ended by remote PC").to_owned());
    if detached && (terminal_close_code(reason) == Some(crate::proto::CLOSE_DISPLAY_UNAVAILABLE)
        || private_capture_failure(reason).is_some()) {
        ReconnectRefusal::CloseImmediately(why)
    } else {
        ReconnectRefusal::NotifyAndClose(why)
    }
}

/// Why a running session is dialed again by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Rejoin {
    /// The host is moving the session to its background service (`CLOSE_HANDOFF`).
    Handoff,
    /// Old frames have been revoked; this same window waits for its own parent.
    Privacy,
    /// The host went silent or the connection broke without the host saying why.
    Lost,
}

/// Whether a session that ended with `reason` is dialed again. A host that
/// closed with a reason of its own (refused, busy, locked, 断开, stopped,
/// shutting down...) is not, and neither is a close from this side.
pub(super) fn privacy_rebind(reason: &ConnectionError) -> bool {
    classify_close(Some(reason)) == CloseAction::PrivacyRebind
}

// A temporary CCD/driver refusal can settle without the parent roster changing. Retry
// twice on the identical authorized route; then park until the parent publishes again.
fn park_refused_scope(reason: &ConnectionError, attempt: u64, bound: &mut u64, retries: &mut (u64,u8)) -> bool {
    match classify_close(Some(reason)) {
        CloseAction::LayoutBusy => {
            if retries.0 != attempt { *retries = (attempt, 0); }
            if retries.1 < 2 { retries.1 += 1; } else { *bound = attempt; }
            true
        }
        CloseAction::PrivacyRebind => { *bound = attempt; true }
        CloseAction::End(Some(code)) if code == u64::from(crate::proto::CLOSE_DISPLAY_UNAVAILABLE) => {
            *bound = attempt;
            true
        }
        _ => false,
    }
}

pub(super) fn rejoin_for(reason: &ConnectionError, silent: bool) -> Option<Rejoin> {
    match classify_close(Some(reason)) {
        CloseAction::Retry(CoreRejoin::Lost) => Some(Rejoin::Lost),
        CloseAction::Retry(CoreRejoin::Handoff) => Some(Rejoin::Handoff),
        CloseAction::End(None) if silent && matches!(reason, ConnectionError::LocallyClosed) => Some(Rejoin::Lost),
        _ => None,
    }
}

/// A local close is only a redial when the watchdog saw host silence or the
/// current connection's own path referee exhausted rollback. Peer closes,
/// handoff and ordinary local closes keep their previous classification.
pub(super) fn rejoin_for_close(reason: &ConnectionError, silent: bool, rollback_exhausted: bool) -> Option<Rejoin> {
    if rollback_exhausted && matches!(reason, ConnectionError::LocallyClosed) {
        Some(Rejoin::Lost)
    } else {
        rejoin_for(reason, silent)
    }
}

/// Subclassify only a terminal capture failure, for its local presentation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PrivateCaptureFailure { Unavailable, Interrupted }

impl PrivateCaptureFailure {
    fn text(self) -> &'static str {
        match self {
            Self::Unavailable => capture_unavailable_text(),
            Self::Interrupted => capture_interrupted_text(),
        }
    }
}

fn private_capture_failure(reason: &ConnectionError) -> Option<PrivateCaptureFailure> {
    match (classify_close(Some(reason)), reason) {
        (CloseAction::End(Some(code)), ConnectionError::ApplicationClosed(c))
            if code == u64::from(crate::proto::CLOSE_CAPTURE_FAILED) => match c.reason.as_ref() {
                crate::host::POPOUT_CAPTURE_UNAVAILABLE => Some(PrivateCaptureFailure::Unavailable),
                crate::host::POPOUT_CAPTURE_INTERRUPTED => Some(PrivateCaptureFailure::Interrupted),
                _ => None,
            },
        _ => None,
    }
}

fn make_sim(a: &ViewArgs) -> Option<crate::lossim::LossSim> {
    (a.sim_loss > 0.0).then(|| crate::lossim::LossSim::new(a.sim_loss, a.sim_burst, now_us() ^ 0x9E37_79B9_7F4A_7C15))
}

pub(super) type HelloStreams = Result<(SendStream, RecvStream, Instant), String>;

pub(super) async fn send_hello(conn: &Connection, hello: Msg, primary: bool) -> HelloStreams {
    let (mut send, recv) = conn.open_bi().await.map_err(|e| format!("{}: {e:#}", tr("打开控制通道失败", "Failed to open control channel")))?;
    let send_err = |e| format!("{}: {e:#}", tr("发送连接请求失败", "Failed to send connection request"));
    send.write_all(&hello.encode()).await.map_err(send_err)?;
    let sent = Instant::now();
    if primary { send.write_all(&Msg::Audio(crate::audio::config::choice()).encode()).await.map_err(send_err)?; }
    Ok((send, recv, sent))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_connected(
    rt: &tokio::runtime::Runtime,
    a: &ViewArgs,
    mut route: Route,
    initial_conn: &Connection,
    initial_dial: InitialDial,
    first_stream: HelloStreams,
    caps: u8,
    #[cfg(windows)] early: Option<super::connection::EarlyWindow>,
    #[cfg(windows)] initial_gpu: super::connection::InitialGpu,
    #[cfg(windows)] precompile: Option<std::thread::JoinHandle<()>>,
) -> Result<()> {
    #[cfg(windows)]
    let _wlan_lifetime = {
        let (keep, done) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new().name("viewer-wlan".into()).spawn(crate::session_log::worker(move || {
            if let Some(_mode) = crate::wlan::LowLatency::enter() {
                // Drop disables streaming mode here, never on the render thread.
                let _ = done.recv();
            }
        }))?;
        keep
    };
    let mut conn = initial_conn.clone();
    if let Some(dir) = &a.cursor_dump {
        std::fs::create_dir_all(dir)?;
        window::set_cursor_dump(dir.clone());
    }
    let (k, addr, rtt) = net::selected_path(&conn);
    log!("connected in {} ms via {} {addr} (rtt {rtt:.0} ms)", initial_dial.t_start.elapsed().as_millis(), net::path_label(k));

    #[cfg(windows)]
    let (input_epoch, stamped_tx, mut ctrl_rx, early) = match early {
        Some(e) => (e.epoch, e.tx, e.rx, Some((e.window, e.state, e.render))),
        None => { let (tx, rx) = mpsc::unbounded_channel(); (Instant::now(), tx, rx, None) }
    };
    #[cfg(not(windows))]
    let input_epoch = Instant::now();
    #[cfg(not(windows))]
    let (stamped_tx, mut ctrl_rx) = mpsc::unbounded_channel::<StampedMsg>();
    let ctrl_tx = CtrlTx::new(stamped_tx.clone(), input_epoch);
    let (plain_tx, mut plain_rx) = mpsc::unbounded_channel::<Msg>();
    rt.spawn(crate::session_log::task(async move {
        while let Some(m) = plain_rx.recv().await {
            if stamped_tx.send(StampedMsg::plain(m)).is_err() {
                break;
            }
        }
    }));
    let (writer_tx, mut writer_rx) =
        mpsc::unbounded_channel::<Option<(SendStream, bool, mpsc::UnboundedReceiver<Msg>)>>();
    rt.spawn(crate::session_log::task(async move {
        // Coalesce high-polling-rate mouse moves (e.g. 500–1000 Hz gaming mice)
        // to ~125 Hz during continuous motion while sending the first move
        // after idle immediately (0 ms) and flushing any pending move right
        // before clicks, keys, or wheels. Prevents both half-duplex Wi-Fi
        // uplink floods and Windows 11 Explorer/WebView2 drag stutter.
        let mut pacer = MousePacer::default();
        let mut current: Option<(SendStream, Option<mpsc::UnboundedReceiver<Msg>>)> = None;
        let mut carried: Vec<StampedMsg> = Vec::with_capacity(8);
        let mut batch: Vec<StampedMsg> = Vec::with_capacity(16);
        let mut wire: Vec<u8> = Vec::with_capacity(256);
        loop {
            tokio::select! {
                biased;
                w = writer_rx.recv() => match w {
                    Some(Some((mut stream, lock_keys, mut conn_ctrl_rx))) => {
                        window::enable_lock_keys(false);
                        pacer = MousePacer::default();
                        // Prioritize input/control ahead of audio and clipboard streams.
                        let _ = stream.set_priority(100);
                        // Drop queued pre-connect inputs and stale ephemeral messages from the
                        // shared channel while preserving persistent control messages and this
                        // connection's own NeedKey(epoch=1) from `conn_ctrl_rx`.
                        #[cfg(windows)]
                        window::reset_pointer_and_drain(|| drain_stale_inputs_for_reconnect(&mut ctrl_rx, &mut batch));
                        #[cfg(not(windows))]
                        drain_stale_inputs_for_reconnect(&mut ctrl_rx, &mut batch);
                        while let Ok(m) = conn_ctrl_rx.try_recv() {
                            batch.push(StampedMsg::plain(m));
                        }
                        if !carried.is_empty() || !batch.is_empty() {
                            wire.clear();
                            encode_stamped_batch(&mut wire, carried.drain(..).chain(batch.drain(..)));
                            if stream.write_all(&wire).await.is_err() {
                                current = None;
                                continue;
                            }
                        }
                        current = Some((stream, Some(conn_ctrl_rx)));
                        window::enable_lock_keys(lock_keys);
                    }
                    Some(None) => {
                        window::enable_lock_keys(false);
                        pacer = MousePacer::default();
                        current = None;
                        // Flush old-connection inputs and stale ephemeral messages while keeping
                        // persistent settings; dropping `current` immediately drops the old
                        // connection's `conn_ctrl_rx` so its in-flight NeedKey/KeyReady can never
                        // leak onto a subsequent connection.
                        let mut drained = Vec::new();
                        drain_stale_inputs_for_reconnect(&mut ctrl_rx, &mut drained);
                        carried.extend(drained);
                    }
                    None => break,
                },
                m = async {
                    current.as_mut().expect("guarded").1.as_mut().expect("guarded").recv().await
                }, if current.as_ref().is_some_and(|(_, rx)| rx.is_some()) => {
                    let Some(first) = m else {
                        if let Some((_, rx)) = current.as_mut() {
                            *rx = None;
                        }
                        continue;
                    };
                    batch.clear();
                    batch.push(StampedMsg::plain(first));
                    if let Some((_, Some(rx))) = current.as_mut() {
                        while let Ok(next) = rx.try_recv() {
                            batch.push(StampedMsg::plain(next));
                        }
                    }
                    let (s, _) = current.as_mut().expect("guarded");
                    wire.clear();
                    encode_stamped_batch(&mut wire, batch.drain(..));
                    if s.write_all(&wire).await.is_err() {
                        window::enable_lock_keys(false);
                        current = None;
                        pacer = MousePacer::default();
                    }
                }
                m = ctrl_rx.recv(), if current.is_some() => {
                    let Some(first) = m else { break };
                    batch.clear();
                    batch.push(first);
                    while let Ok(next) = ctrl_rx.try_recv() {
                        batch.push(next);
                    }
                    let now = input_epoch.elapsed().as_millis() as u64;
                    pacer.discard_stale(|t| window::game_mouse::accepts_motion(false, t, now));
                    batch.retain(|p| match p.msg {
                        Msg::LockKeys { .. } => window::lock_keys_enabled(),
                        Msg::MouseMove { .. } => window::game_mouse::accepts_motion(false, p.tick_ms, now),
                        Msg::MouseDelta { .. } => window::game_mouse::accepts_motion(true, p.tick_ms, now),
                        _ => true,
                    });
                    if batch.is_empty() { continue; }
                    coalesce_ctrl(&mut batch);
                    pacer.pace(&mut batch, Instant::now());
                    if batch.is_empty() { continue; }
                    let (s, _) = current.as_mut().expect("guarded by if current.is_some()");
                    wire.clear();
                    encode_stamped_batch(&mut wire, batch.drain(..));
                    if s.write_all(&wire).await.is_err() {
                        window::enable_lock_keys(false);
                        current = None;
                        pacer = MousePacer::default();
                    }
                }
                _ = async {
                    tokio::time::sleep_until(pacer.deadline().expect("pending move").into()).await;
                }, if pacer.deadline().is_some() => {
                    pacer.discard_stale(|t| window::game_mouse::accepts_motion(false, t, input_epoch.elapsed().as_millis() as u64));
                    if let Some(m) = pacer.flush(Instant::now())
                        && let Some((s, _)) = current.as_mut()
                    {
                        wire.clear();
                        encode_stamped_batch(&mut wire, std::iter::once(m));
                        if s.write_all(&wire).await.is_err() {
                            window::enable_lock_keys(false);
                            current = None;
                        }
                    }
                }
            }
        }
    }));

    let (caps, mut hello_caps) = watch::channel(caps);
    #[cfg(windows)]
    if let Some(spec) = local().spec.get() {
        spec.caps.set(hello_caps.clone()).expect("single initial desktop session");
    }
    let sh = Arc::new(Shared {
        ctrl: ctrl_tx.clone(),
        caps,
        active_conn: Mutex::new(conn.clone()),
        active_ep: Mutex::new(route.lease.clone()),
        reconnecting: AtomicBool::new(false),
        quit: AtomicBool::new(false),
        user_exit: AtomicBool::new(false),
        render: Mutex::default(),
        host: Mutex::default(),
        input_rtt: Mutex::default(),
        probe: Mutex::default(),
        first_present: Once::new(),
        startup: StartupTiming::new(initial_dial),
        last_picture: Mutex::default(),
        last_heard: Mutex::new(Instant::now()),
        silent: AtomicBool::new(false),
        rollback_exhausted: Mutex::new(Arc::new(AtomicBool::new(false))),
        shot: Mutex::default(),
        waiting: AtomicBool::new(false),
        paused: PauseStatus::default(),
        hint: Default::default(),
        no_sas: Mutex::default(),
        gamepad: Mutex::default(),
        gamepad_ready: Arc::new(AtomicBool::new(false)),
        rx_events: Mutex::default(),
    });
    let id = a.id.to_string();
    crate::quality::line_used(route.relay_only, !a.relay_only);
    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<bool>();
    if !route.link.own().is_empty() {
        crate::quality::connect_line(line_tx);
    }
    let init_screen = crate::quality::screen();
    crate::quality::connect(plain_tx.clone());
    let primary = a.display.is_none();
    if primary {
        crate::audio::config::connect(plain_tx.clone());
    }
    let (audio_tx, audio_rx) = mpsc::unbounded_channel::<bytes::Bytes>();
    let mut audio_rx = Some(audio_rx);
    struct StopPlayback(Arc<crate::audio::PlayerSignal>);
    impl Drop for StopPlayback { fn drop(&mut self) { self.0.request_stop(); } }
    let mut audio_stop = None;
    let mut audio = None;
    let mut clipboard = None;
    let frames = Arc::new(FrameQueue::default());
    let counters = Arc::new(Mutex::new(RxCounters::default()));
    let sim = make_sim(a);
    if let Some(s) = &sim {
        log!("simulated loss: {} of the video datagrams", s.describe());
    }

    // Without a confirmation the picture information comes within a second;
    // with one, after the host's user answered (30 s at most). A host that
    // says why no picture can come (locked, no display) gets the window at
    // once, at a size of its own until the picture comes.
    let mut first_stream = Some(first_stream);
    let mut handoff_deadline: Option<Instant> = None;
    let mut bound_scope = crate::popout_link::revision();
    let (sw, sh_, encoder, mut read_handle, mut video_handle, mut uni_handle, first_video, mut referee_handle) = loop {
        let first_video = rc_viewer::session::FirstVideo::default();
        let mut open_err: Option<String> = None;
        let mut privacy_error = None;
        #[cfg(windows)]
        window::set_inject_loop_guard(crate::keys::connection_inject_tag(&id, &conn)?);
        if primary {
            window::reset_vdisplay_memory();
            window::reset_session_monitor_dpi();
        }
        let opened = match first_stream.take() {
            Some(first) => first,
            None => {
                let choice = crate::quality::choice();
                let restore = if primary { crate::quality::restore_vdisplays(&id, a.view_only) } else { Vec::new() };
                let hello = desktop_hello(&mut hello_caps, route.link.proof(), choice.quality(init_screen), hello_vdisplay(&id, a.view_only, true), restore);
                rt.block_on(while_open(Some(&conn), send_hello(&conn, hello, primary)))?
            }
        };
        let streams = match opened {
            Ok((send, recv, sent)) => { let _ = sh.startup.hello.set(sent); Some((send, recv)) }
            Err(e) => { open_err = Some(e); None }
        };

        let mut got = None;
        if let Some((send, recv)) = streams {
            // Hello is on the wire. Neither OLE nor the playback worker is on its critical path.
            if primary && let Some(rx) = audio_rx.take() {
                let signal = Arc::new(crate::audio::PlayerSignal::new()?);
                audio_stop = Some(StopPlayback(signal.clone()));
                let playing = signal.clone();
                audio = Some((signal, rt.spawn_blocking(crate::session_log::worker(move ||
                    crate::audio::wasapi::Player::run_with_reset(rx, playing)))));
                clipboard = crate::clipsync::ViewerClipboard::start(rt.handle().clone())
                    .map_err(|e| log!("clipboard sharing off: {e:#}")).ok();
            }
            sh.waiting.store(false, Ordering::SeqCst);
            window::set_privacy_screen(false, String::new(), true, false);
            let (info_tx, mut info_rx) = mpsc::unbounded_channel::<(u32, u32, String)>();
            let (rx_ev_tx, rx_ev_rx) = mpsc::unbounded_channel();
            *sh.rx_events.lock().unwrap() = Some(rx_ev_tx.clone());
            let clip = clipboard.as_ref().map(|_| Arc::new(crate::clipsync::PendingClip::default()));
            let u_handle = rt
                .spawn(crate::session_log::task(crate::uni_demux::dispatch(
                    conn.clone(),
                    crate::uni_demux::ClipTarget::Viewer(clip.as_ref().map(Arc::downgrade)),
                    primary.then(|| audio_tx.clone()),
                    Some(rx_ev_tx.clone()),
                )))
                .abort_handle();
            let (conn_ctrl_tx, conn_ctrl_rx) = mpsc::unbounded_channel::<Msg>();
            let (referee_ctl, delivery_tx, referee_in) = RefereeInbox::for_connection(
                conn.stable_id(), conn_ctrl_tx.clone(), rx_ev_tx.clone(),
            );
            let (r_handle, lock_keys, dpi) = spawn_ctrl_read(rt.handle(), sh.clone(), recv, clip.clone(), info_tx, referee_ctl, route.public_pause_route(&conn), !a.view_only);
            if let Some((lan_ep, lan_conn)) = route.lan_upgrade_route(&conn) {
                rt.spawn(crate::session_log::task(connection::watch_lan_upgrade(lan_ep, lan_conn)));
            }
            let v_handle = rt
                .spawn(crate::session_log::task(video_rx::run(conn.clone(), frames.clone(), first_video.received.clone(), conn_ctrl_tx.clone(), Some((rx_ev_tx, rx_ev_rx)), counters.clone(), make_sim(a), primary.then(|| audio_tx.clone()), Some(delivery_tx.clone()))));
            let asked = Instant::now();
            let res = rt.block_on(while_open(Some(&conn), async {
                loop {
                    if sh.paused.load(Ordering::SeqCst) || is_blocking_hint(sh.hint.load(Ordering::SeqCst)) {
                        break Ok((1280, 720, String::new()));
                    }
                    let limit = if sh.waiting.load(Ordering::SeqCst) { 55 } else { 18 };
                    if conn.close_reason().is_some() || asked.elapsed() > Duration::from_secs(limit) {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        let msg = if is_en() {
                            format!("No video from remote PC within {limit}s")
                        } else {
                            format!("对方 {limit} 秒内没有发来画面")
                        };
                        break Err(msg);
                    }
                    tokio::select! {
                        r = info_rx.recv() => {
                            match r {
                                Some(i) => break Ok(i),
                                None => {
                                    tokio::time::sleep(Duration::from_millis(300)).await;
                                    let msg = if is_en() {
                                        "Control stream closed before video started".to_string()
                                    } else {
                                        "未收到画面前控制流已关闭".to_string()
                                    };
                                    break Err(msg);
                                }
                            }
                        }
                        _ = conn.closed() => {}
                        _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                    }
                }
            }))?;
            match res {
                Ok((w, h, enc)) => {
                    if let (Some(clipboard), Some(clip)) = (&clipboard, clip) { clipboard.bind(&conn, plain_tx.clone(), clip); }
                    *sh.active_conn.lock().unwrap() = conn.clone();
                    sh.set_rollback_flag(referee_in.rollback_flag());
                    *sh.last_heard.lock().unwrap() = Instant::now();
                    let _ = writer_tx.send(Some((send, lock_keys.load(Ordering::Acquire), conn_ctrl_rx)));
                    dpi.lock().unwrap().connected(&sh.ctrl);
                    if window::privacy_allowed() && !window::detached() {
                        let _ = sh.ctrl.send(Msg::SetLockOnDisconnect {
                            on: crate::quality::lock_on_disconnect(),
                        });
                    }
                    window::game_mouse::connected(true);
                    let referee_handle = rt.spawn(crate::session_log::task(referee_loop(
                        sh.clone(), conn.clone(), route.lease.endpoint.clone(), referee_in, route.link.primary().to_vec(),
                    ))).abort_handle();
                    got = Some((w, h, enc, r_handle, v_handle, u_handle, referee_handle));
                }
                Err(fallback_why) => {
                    if let Some(clipboard) = &clipboard { clipboard.disconnect(); }
                    r_handle.abort();
                    v_handle.abort();
                    u_handle.abort();
                    if conn.close_reason().is_none() {
                        conn.close(0u32.into(), b"timeout");
                    }
                    // This control stream cleared the previous attempt's state before reading.
                    privacy_error = window::privacy_error();
                    open_err = Some(fallback_why);
                }
            }
        } else {
            rt.block_on(async {
                if conn.close_reason().is_none() {
                    let _ = tokio::time::timeout(Duration::from_millis(300), conn.closed()).await;
                }
            });
        }

        if let Some((w, h, enc, r_h, v_h, u_h, referee_h)) = got {
            break (w, h, enc, r_h, v_h, u_h, first_video, referee_h);
        }

        if is_handoff_close(&conn) {
            let dl = *handoff_deadline.get_or_insert_with(|| Instant::now() + Duration::from_secs(45));
            log!("host is handing off during initial connect; retrying...");
            conn = rt.block_on(while_open(Some(&conn), async {
                loop {
                    let now = Instant::now();
                    if now >= dl {
                        return Err(anyhow!("{}", close_text(net::CLOSE_HANDOFF)));
                    }
                    tokio::time::sleep(Duration::from_secs(1).min(dl - now)).await;
                    if let Err(e) = route.refresh_from_node().await { log!("refresh route: {e:#}"); continue; }
                    *sh.active_ep.lock().unwrap() = route.lease.clone();
                    match route.dial(Duration::from_secs(5)).await {
                        net::DialResult::Connected(c) => return Ok(c),
                        net::DialResult::Failed(e) => log!("initial handoff reconnect dial failed: {e:#}"),
                        net::DialResult::TimedOut => log!("initial handoff reconnect dial timed out"),
                    }
                }
            }))??;
            continue;
        }
        let closed = conn.close_reason();
        if a.private_display && closed.as_ref().and_then(private_capture_failure) == Some(PrivateCaptureFailure::Unavailable) {
            println!("@popout-capture-failed {}", std::process::id());
        }
        bail!("{}", closed.and_then(|r| refusal(r, privacy_error.as_deref()))
            .or(open_err).unwrap_or_else(|| tr("连接失败", "Connection failed").into()));
    };

    log!("stream {sw}x{sh_}, host encoder {encoder}");
    sh.paused.report_connected(status);
    let title = a.name.clone().unwrap_or_else(|| a.id.fmt_short().to_string());
    #[cfg(windows)]
    let (wstate, hwnd, early_render, viewer) = if let Some((view, state, render)) = early {
        view.ready()?;
        if !encoder.is_empty() { window::set_stream((sw, sh_)); }
        view.reveal();
        (state, view.picture(), Some(render), Some(view))
    } else {
        let stream = if encoder.is_empty() { (0, 0) } else { (sw, sh_) };
        let state = WindowState::new(ctrl_tx.clone(), stream, !a.view_only, a.hook_test);
        let hwnd = window::create(state.clone(), &title, window::initial_client_size((sw, sh_)))?;
        (state, hwnd, None, None)
    };
    #[cfg(not(windows))]
    let wstate = WindowState::new(ctrl_tx.clone(), (sw, sh_), !a.view_only, a.hook_test);
    #[cfg(not(windows))]
    let hwnd = window::create(wstate.clone(), &title, window::initial_client_size((sw, sh_)))?;
    if primary && !a.view_only {
        #[cfg(windows)]
        let gamepad = crate::gamepad::GamepadViewer::start_with_window(ctrl_tx.clone(), wstate.focused.clone(),
            sh.gamepad_ready.clone(), window::bound_handle().expect("viewer window"));
        #[cfg(not(windows))]
        let gamepad = crate::gamepad::GamepadViewer::start(ctrl_tx.clone(), wstate.focused.clone(), sh.gamepad_ready.clone());
        *sh.gamepad.lock().unwrap() = Some(Arc::new(gamepad));
    }
    #[cfg(windows)]
    let hwnd_raw = hwnd.0 as isize;
    #[cfg(windows)]
    {
        let frames_wake = frames.clone();
        window::set_resize_wake(Arc::new(move || frames_wake.wake()));
    }
    {
        let frames_wake = frames.clone();
        window::set_cursor_wake(Arc::new(move || frames_wake.wake()));
    }

    let cold_render = || -> Result<std::thread::JoinHandle<()>> {
        let (sh, frames) = (sh.clone(), frames.clone());
        std::thread::Builder::new().name("render".into()).spawn(crate::session_log::worker(move || {
            #[cfg(windows)]
            let r = render_loop(&sh, frames, HWND(hwnd_raw as *mut _), initial_gpu, precompile.expect("standalone shader worker"));
            #[cfg(not(windows))]
            let r = render::render_loop(&sh, frames, hwnd);
            if let Err(e) = r { render_error(&sh, e); }
        })).map_err(Into::into)
    };
    #[cfg(windows)]
    let render = if let Some(early) = early_render { early.attach(sh.clone(), frames.clone())? } else { cold_render()? };
    #[cfg(not(windows))]
    let render = cold_render()?;
    {
        let sh = sh.clone();
        rt.spawn(crate::session_log::task(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(200));
            while !sh.quit.load(Ordering::Relaxed) {
                tick.tick().await;
                if !sh.reconnecting.load(Ordering::Relaxed) {
                    let _ = sh.ctrl.send(Msg::Ping { t_us: now_us() });
                }
            }
        }));
    }
    {
        let (sh, wstate, counters) = (sh.clone(), wstate.clone(), counters.clone());
        let (csv, seconds, probe, from_lobby) = (a.csv.clone(), a.seconds, a.probe, route.link.from_lobby);
        rt.spawn(crate::session_log::task(async move {
            if let Err(e) = stats_loop(sh, wstate, counters, encoder, csv, seconds, probe, from_lobby).await {
                log!("stats: {e:#}");
            }
        }));
    }
    {
        let (sh, wstate, clipboard, plain_tx, writer_tx, frames, counters, audio_tx, audio_reset) = (
            sh.clone(),
            wstate.clone(),
            clipboard.clone(),
            plain_tx.clone(),
            writer_tx.clone(),
            frames.clone(),
            counters.clone(),
            audio_tx.clone(),
            audio.as_ref().map(|(signal, _)| signal.clone()),
        );
        let sim_loss = a.sim_loss;
        let sim_burst = a.sim_burst;
        let view_only = a.view_only;
        let paired_child = a.popout_pipe && !primary;
        let dev_id = id.clone();
        let rt_handle = rt.handle().clone();
        rt.spawn(crate::session_log::task(async move {
            let mut watchdog_handle = spawn_watchdog(&rt_handle, sh.clone(), conn.clone(), first_video);
            let mut codec_epoch = 0;
            loop {
                let switch_to = tokio::select! {
                    biased;
                    reason = conn.closed() => Err(reason),
                    Ok(()) = hello_caps.changed() => {
                        if let Err(e) = send_codec_change(&sh.ctrl, *hello_caps.borrow_and_update(), &mut codec_epoch) {
                            log!("codec fallback: {e}");
                            return;
                        }
                        continue;
                    }
                    Some(want) = line_rx.recv() => Ok(want),
                };
                let handoff_wait = switch_to.is_err();
                let mut rejoin: Option<Rejoin> = None;
                match switch_to {
                    Ok(want) if want == route.relay_only => continue,
                    Ok(want) => {
                        if let Some(clipboard) = &clipboard { clipboard.disconnect(); }
                        window::game_mouse::connected(false);
                        log!("route: {}; connecting again", if want { "relay only" } else { "auto" });
                        local().popouts.store(false, Ordering::Release);
                        local().private_switch.store(false, Ordering::Release);
                        local().hub.clear();
                        clear_private_popout();
                        sh.reconnecting.store(true, Ordering::SeqCst);
                        sh.paused.begin_reconnect(status);
                        crate::toolbar::update(
                            crate::toolbar::Tone::Fair,
                            tr("正在切换线路…", "Switching route…").into(),
                            vec![],
                            true,
                        );
                        read_handle.abort();
                        video_handle.abort();
                        uni_handle.abort();
                        watchdog_handle.abort();
                        referee_handle.abort();
                        let _ = writer_tx.send(None);
                        conn.close(0u32.into(), b"route");
                        if let Err(e) = route.switch(want).await {
                            log!("route: {e:#}; back to the one before");
                            let back = !want;
                            if let Err(e) = route.switch(back).await {
                                log!("route: {e:#}");
                                sh.quit.store(true, Ordering::Release);
                                closed_status(tr("连接已断开", "Disconnected").to_string());
                                crate::toolbar::closed(tr("连接已断开", "Disconnected"));
                                tokio::time::sleep(CLOSED_NOTICE).await;
                                window::close();
                                return;
                            }
                            crate::quality::line_used(back, true);
                        }
                        *sh.active_ep.lock().unwrap() = route.lease.clone();
                    }
                    Err(reason) => {
                        if let Some(clipboard) = &clipboard { clipboard.disconnect(); }
                        window::game_mouse::connected(false);
                        let silent = sh.silent.load(Ordering::SeqCst);
                        let leaving = sh.quit.load(Ordering::Relaxed) || wstate.closed.load(Ordering::Relaxed);
                        let rollback_exhausted = sh.rollback_exhausted();
                        let why = if leaving { None } else if paired_child && privacy_rebind(&reason) {
                            Some(Rejoin::Privacy)
                        } else { rejoin_for_close(&reason, silent, rollback_exhausted) };
                        let Some(why_rejoin) = why else {
                            if window::detached()
                                && (terminal_close_code(&reason) == Some(crate::proto::CLOSE_DISPLAY_UNAVAILABLE)
                                    || private_capture_failure(&reason).is_some())
                            {
                                log!("detached display closed/unavailable; closing window immediately");
                                sh.quit.store(true, Ordering::Release);
                                closed_status(why_closed(&reason).unwrap_or_else(|| close_text(crate::proto::CLOSE_DISPLAY_UNAVAILABLE).into()));
                                window::close();
                                return;
                            }
                            let why = why_closed(&reason).or_else(|| silent.then(|| silent_text().into()));
                            let Some(why) = why else { return };
                            let since = sh.last_picture.lock().unwrap().map_or(f64::NAN, |t| t.elapsed().as_secs_f64());
                            log!("connection closed: {reason} ({why}); last picture {since:.2} s before");
                            sh.quit.store(true, Ordering::Release);
                            closed_status(why.clone());
                            crate::toolbar::closed(&why);
                            tokio::time::sleep(CLOSED_NOTICE).await;
                            window::close();
                            return;
                        };
                        rejoin = Some(why_rejoin);
                        let text = match why_rejoin {
                            Rejoin::Privacy => {
                                popout_picture_wait(true);
                                frames.wake();
                                tr("窗口已暂停，等待此屏可用", "Window paused until this display is available")
                            }
                            Rejoin::Handoff => {
                                log!("host is handing off (CLOSE_HANDOFF); reconnecting...");
                                tr("对方正在切换后台服务，正在重连…", "Remote PC switching to service, reconnecting…")
                            }
                            Rejoin::Lost => {
                                log!("connection lost ({}); reconnecting...", if silent { "host silent".to_string() } else { reason.to_string() });
                                tr("连接中断，正在重连…", "Connection lost, reconnecting…")
                            }
                        };
                        local().popouts.store(false, Ordering::Release);
                        local().private_switch.store(false, Ordering::Release);
                        local().hub.clear();
                        clear_private_popout();
                        sh.reconnecting.store(true, Ordering::SeqCst);
                        sh.paused.begin_reconnect(status);
                        crate::toolbar::update(crate::toolbar::Tone::Fair, text.into(), vec![], true);
                        read_handle.abort();
                        video_handle.abort();
                        uni_handle.abort();
                        watchdog_handle.abort();
                        referee_handle.abort();
                        let _ = writer_tx.send(None);
                    }
                }

                let rescope = rejoin == Some(Rejoin::Privacy);
                if rescope {
                    // Close the old producer completely before discarding any old queued video.
                    let _ = (&mut video_handle).await;
                    let _ = frames.take_wait(Duration::ZERO);
                }
                let started = Instant::now();
                let deadline = started + REJOIN_FOR;
                let mut attempts = match rejoin {
                    Some(Rejoin::Lost) => Some(RejoinAttempts::new(CoreRejoin::Lost, started, deadline)),
                    Some(Rejoin::Handoff) => Some(RejoinAttempts::new(CoreRejoin::Handoff, started, deadline)),
                    _ => None,
                };
                let mut first_attempt = true;
                let mut terminal_reason: Option<ConnectionError> = None;
                let mut reconnected = None;
                let mut attempt_scope = bound_scope;
                let mut layout_retries = (bound_scope, 0);
                loop {
                    if sh.quit.load(Ordering::Relaxed) || wstate.closed.load(Ordering::Relaxed) {
                        return;
                    }
                    let now = Instant::now();
                    if !rescope && now >= deadline { break; }
                    if rescope {
                        if crate::popout_link::ended() {
                            crate::toolbar::update(crate::toolbar::Tone::Fair, tr("主窗口已断开，此窗口已暂停", "Parent disconnected; this window is paused").into(), vec![], true);
                            return;
                        }
                        let pin = window::pinned_display().unwrap_or_default();
                        let Some((revision, grant)) = crate::popout_link::next(bound_scope, &pin) else {
                            tokio::time::sleep(Duration::from_millis(200)).await;
                            continue;
                        };
                        attempt_scope = revision;
                        *local().child_grant.lock().unwrap() = grant;
                    }
                    if route.relay_only && !route.link.testing_relay() && started.elapsed() >= RELAY_TRY {
                        log!("no connection through the relay in {} s: 自动 instead", RELAY_TRY.as_secs());
                        crate::toolbar::update(
                            crate::toolbar::Tone::Fair,
                            tr("中转连不上，改回自动…", "Relay unreachable, back to Auto…").into(),
                            vec![],
                            true,
                        );
                        if let Err(e) = route.switch(false).await {
                            log!("route: {e:#}");
                            break;
                        }
                        *sh.active_ep.lock().unwrap() = route.lease.clone();
                        crate::quality::line_used(false, true);
                    }
                    // The first try at once after a 线路 change or a lost
                    // connection (then 0.5, 1, 2 s apart); the host handing
                    // off needs a moment first.
                    let wait = match &mut attempts {
                        Some(attempts) => match attempts.next_delay(now) { Some(d) => d, None => break },
                        None if first_attempt => Duration::ZERO,
                        None if rescope => Duration::from_secs(1),
                        None => Duration::from_secs(1).min(deadline.saturating_duration_since(now)),
                    };
                    if !wait.is_zero() { tokio::time::sleep(wait).await; }
                    first_attempt = false;
                    if sh.quit.load(Ordering::Relaxed) || wstate.closed.load(Ordering::Relaxed) {
                        return;
                    }

                    if let Err(e) = route.refresh_from_node().await { log!("refresh route: {e:#}"); continue; }
                    *sh.active_ep.lock().unwrap() = route.lease.clone();
                    if sh.quit.load(Ordering::Relaxed) || wstate.closed.load(Ordering::Relaxed) {
                        return;
                    }

                    let new_conn = match route.dial(Duration::from_secs(5)).await {
                        net::DialResult::Connected(c) => c,
                        net::DialResult::Failed(e) => {
                            log!("reconnect dial failed: {e:#}");
                            continue;
                        }
                        net::DialResult::TimedOut => {
                            log!("reconnect dial timed out");
                            continue;
                        }
                    };
                    if sh.quit.load(Ordering::Acquire) || wstate.closed.load(Ordering::Acquire) {
                        let (code, reason) = viewer_close(sh.leaving_voluntarily(&wstate));
                        new_conn.close(code.into(), reason);
                        return;
                    }
                    #[cfg(windows)]
                    match crate::keys::connection_inject_tag(&dev_id, &new_conn) {
                        Ok(tag) => window::set_inject_loop_guard(tag),
                        Err(e) => {
                            log!("reconnect: {e:#}");
                            new_conn.close(0u32.into(), b"input loop guard unavailable");
                            break;
                        }
                    }
                    let (mut new_send, new_recv) = match tokio::time::timeout(Duration::from_secs(5), new_conn.open_bi()).await {
                        Ok(Ok(s)) => s,
                        Ok(Err(e)) => {
                            log!("reconnect open_bi failed: {e:#}");
                            if let Some(reason) = check_terminal_refusal(&new_conn).await {
                                if rescope && park_refused_scope(&reason, attempt_scope, &mut bound_scope, &mut layout_retries) { continue; }
                                terminal_reason = Some(reason);
                                break;
                            }
                            new_conn.close(0u32.into(), b"retry");
                            continue;
                        }
                        Err(_) => {
                            log!("reconnect open_bi timed out");
                            new_conn.close(0u32.into(), b"retry");
                            continue;
                        }
                    };

                    let choice = crate::quality::choice();
                    let screen = match crate::quality::screen() {
                        s if s.size == (0, 0) => init_screen,
                        s => s,
                    };
                    if primary {
                        window::reset_vdisplay_memory();
                        window::reset_session_monitor_dpi();
                    }
                    let quality = choice.quality(screen);
                    let restore = if primary { crate::quality::restore_vdisplays(&dev_id, view_only) } else { Vec::new() };
                    let hello = desktop_hello(&mut hello_caps, route.link.proof(), quality, hello_vdisplay(&dev_id, view_only, true), restore);
                    if let Err(e) = async {
                        new_send.write_all(&hello.encode()).await?;
                        if primary { new_send.write_all(&Msg::Audio(crate::audio::config::choice()).encode()).await } else { Ok(()) }
                    }
                    .await
                    {
                        log!("reconnect send hello failed: {e:#}");
                        if let Some(reason) = check_terminal_refusal(&new_conn).await {
                            if rescope && park_refused_scope(&reason, attempt_scope, &mut bound_scope, &mut layout_retries) { continue; }
                            terminal_reason = Some(reason);
                            break;
                        }
                        new_conn.close(0u32.into(), b"retry");
                        continue;
                    }

                    sh.waiting.store(false, Ordering::SeqCst);
                    window::set_privacy_screen(false, String::new(), true, false);
                    let (info_tx, mut info_rx) = mpsc::unbounded_channel::<(u32, u32, String)>();
                    let (rx_ev_tx, rx_ev_rx) = mpsc::unbounded_channel();
                    let mut rx_ev_rx = Some(rx_ev_rx);
                    *sh.rx_events.lock().unwrap() = Some(rx_ev_tx.clone());
                    let new_clip = clipboard.as_ref().map(|_| Arc::new(crate::clipsync::PendingClip::default()));
                    let new_uni = tokio::spawn(crate::session_log::task(crate::uni_demux::dispatch(
                        new_conn.clone(),
                        crate::uni_demux::ClipTarget::Viewer(new_clip.as_ref().map(Arc::downgrade)),
                        primary.then(|| audio_tx.clone()),
                        Some(rx_ev_tx.clone()),
                    )))
                    .abort_handle();
                    let (conn_ctrl_tx, conn_ctrl_rx) = mpsc::unbounded_channel::<Msg>();
                    let (referee_ctl, delivery_tx, referee_in) = RefereeInbox::for_connection(
                        new_conn.stable_id(), conn_ctrl_tx.clone(), rx_ev_tx.clone(),
                    );
                    let (new_read, lock_keys, dpi) = spawn_ctrl_read(&rt_handle, sh.clone(), new_recv, new_clip.clone(), info_tx, referee_ctl, route.public_pause_route(&new_conn), !view_only);
                    if let Some((lan_ep, lan_conn)) = route.lan_upgrade_route(&new_conn) {
                        tokio::spawn(crate::session_log::task(connection::watch_lan_upgrade(lan_ep, lan_conn)));
                    }
                    let first_video = rc_viewer::session::FirstVideo::default();
                    let mut start_video = || tokio::spawn(crate::session_log::task(video_rx::run(new_conn.clone(), frames.clone(), first_video.received.clone(), conn_ctrl_tx.clone(),
                        rx_ev_rx.take().map(|rx| (rx_ev_tx.clone(), rx)), counters.clone(), (sim_loss > 0.0).then(|| crate::lossim::LossSim::new(sim_loss, sim_burst, now_us() ^ 0x9E37_79B9_7F4A_7C15)),
                        primary.then(|| audio_tx.clone()), Some(delivery_tx.clone()))));
                    // In a privacy handoff do not let a candidate produce pixels before the host accepts the exact display.
                    let mut new_video = (!rescope).then(&mut start_video);
                    let info_started = Instant::now();
                    let info_deadline = info_started + Duration::from_secs(18);
                    let waiting_deadline = info_started + Duration::from_secs(55);
                    let ready = loop {
                        if sh.quit.load(Ordering::Relaxed) || wstate.closed.load(Ordering::Relaxed) {
                            if let Some(clipboard) = &clipboard { clipboard.disconnect(); }
                            new_read.abort();
                            if let Some(v) = &new_video { v.abort(); }
                            new_uni.abort();
                            let voluntary = sh.leaving_voluntarily(&wstate);
                            let (code, reason) = viewer_close(voluntary);
                            new_conn.close(code.into(), reason);
                            return;
                        }
                        if !rescope && (sh.paused.load(Ordering::SeqCst) || is_blocking_hint(sh.hint.load(Ordering::SeqCst))) {
                            break true;
                        }
                        // While the host asks its user, allow up to 55s (covering 30s
                        // host confirmation + wake/privacy headroom) before timing out.
                        let active_deadline = if sh.waiting.load(Ordering::SeqCst) {
                            waiting_deadline
                        } else {
                            info_deadline
                        };
                        let rem = active_deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break false;
                        }
                        tokio::select! {
                            r = info_rx.recv() => {
                                break r.is_some();
                            }
                            _ = new_conn.closed() => {
                                break false;
                            }
                            _ = tokio::time::sleep(rem.min(Duration::from_millis(100))) => {}
                        }
                    };
                    let scope_current = !rescope || crate::popout_link::next(bound_scope, &window::pinned_display().unwrap_or_default())
                        .is_some_and(|(v, _)| v == attempt_scope);
                    if ready && scope_current && new_conn.close_reason().is_none() {
                        if let (Some(clipboard), Some(clip)) = (&clipboard, new_clip) { clipboard.bind(&new_conn, plain_tx.clone(), clip); }
                        if rescope {
                            bound_scope = attempt_scope;
                            popout_picture_wait(false);
                            frames.wake();
                        }
                        let running = new_video.take().unwrap_or_else(start_video);
                        sh.set_rollback_flag(referee_in.rollback_flag());
                        reconnected = Some((new_conn, new_send, new_read, running, new_uni, lock_keys.load(Ordering::Acquire), dpi, first_video, conn_ctrl_rx, referee_in));
                        break;
                    }
                    if let Some(clipboard) = &clipboard { clipboard.disconnect(); }
                    new_read.abort();
                    if let Some(v) = new_video { v.abort(); let _ = v.await; }
                    new_uni.abort();
                    let _ = writer_tx.send(None);
                    if let Some(reason) = check_terminal_refusal(&new_conn).await {
                        if rescope && park_refused_scope(&reason, attempt_scope, &mut bound_scope, &mut layout_retries) { continue; }
                        terminal_reason = Some(reason);
                        break;
                    }
                    new_conn.close(0u32.into(), b"retry");
                }

                if let Some(reason) = terminal_reason {
                    match reconnect_refusal_action(window::detached(), &reason, window::privacy_error().as_deref()) {
                        ReconnectRefusal::CloseImmediately(why) => {
                            log!("detached display closed/unavailable during reconnect ({reason}); closing window immediately");
                            sh.quit.store(true, Ordering::Release);
                            closed_status(why.clone());
                            window::close();
                        }
                        ReconnectRefusal::NotifyAndClose(why) => {
                            log!("reconnect refused ({reason}): {why}");
                            sh.quit.store(true, Ordering::Release);
                            closed_status(why.clone());
                            crate::toolbar::closed(&why);
                            tokio::time::sleep(CLOSED_NOTICE).await;
                            window::close();
                        }
                    }
                    return;
                }
                let Some((new_conn, new_send, new_read, new_video, new_uni, lock_keys, dpi, first_video, conn_ctrl_rx, referee_in)) = reconnected else {
                    if !sh.quit.load(Ordering::Relaxed) && !wstate.closed.load(Ordering::Relaxed) {
                        log!("reconnect timed out after {} s", REJOIN_FOR.as_secs());
                        sh.quit.store(true, Ordering::Release);
                        closed_status(tr("重连超时", "Reconnect timed out").to_string());
                        crate::toolbar::closed(tr("重连超时，连接已断开", "Reconnect timed out; disconnected"));
                        tokio::time::sleep(CLOSED_NOTICE).await;
                        window::close();
                    }
                    return;
                };

                let (k, addr, rtt) = net::selected_path(&new_conn);
                log!("reconnected via {} {addr} (rtt {rtt:.0} ms)", net::path_label(k));
                if let Some(signal) = &audio_reset { signal.request_reset(); }
                *sh.active_conn.lock().unwrap() = new_conn.clone();
                let _ = writer_tx.send(Some((new_send, lock_keys, conn_ctrl_rx)));
                dpi.lock().unwrap().connected(&sh.ctrl);
                if window::privacy_allowed() && !window::detached() {
                    let _ = sh.ctrl.send(Msg::SetLockOnDisconnect {
                        on: crate::quality::lock_on_disconnect(),
                    });
                }
                window::game_mouse::connected(true);
                *sh.last_heard.lock().unwrap() = Instant::now();
                sh.silent.store(false, Ordering::SeqCst);
                sh.reconnecting.store(false, Ordering::SeqCst);
                referee_handle = tokio::spawn(crate::session_log::task(referee_loop(
                    sh.clone(), new_conn.clone(), route.lease.endpoint.clone(), referee_in, route.link.primary().to_vec(),
                ))).abort_handle();
                sh.paused.report_connected(|line| {
                    status(line);
                    let done = match (handoff_wait, route.relay_only) {
                        (true, _) => tr("已重连", "Reconnected"),
                        (false, true) => tr("已切到只走中转", "Now relay only"),
                        (false, false) => tr("已切到自动线路", "Now on Auto route"),
                    };
                    crate::toolbar::update(crate::toolbar::Tone::Good, done.into(), vec![], false);
                });
                let new_watchdog = spawn_watchdog(&rt_handle, sh.clone(), new_conn.clone(), first_video);

                conn = new_conn;
                read_handle = new_read;
                video_handle = new_video;
                uni_handle = new_uni;
                watchdog_handle = new_watchdog;
            }
        }));
    }
    if let Some(path) = a.script.clone() {
        let sh = sh.clone();
        rt.spawn(crate::session_log::task(async move { script_loop(&sh, &path).await }));
    }
    #[cfg(windows)]
    if let Some(viewer) = viewer { viewer.wait_closed(); } else { window::run_loop(); }
    #[cfg(not(windows))]
    window::run_loop();
    if let Some(c) = &clipboard { c.disconnect(); }
    let voluntary = wstate.closed.load(Ordering::Acquire) && !sh.quit.load(Ordering::Acquire);
    sh.user_exit.store(voluntary, Ordering::Release);
    sh.quit.store(true, Ordering::Release);
    if let Some(gp) = sh.gamepad.lock().unwrap().take() {
        drop(gp);
    }
    frames.close();
    drop(audio_stop);
    let _ = ctrl_tx.send(Msg::ReleaseAll);
    let _ = render.join();
    if let Some((_, player)) = audio { let _ = rt.block_on(player); }
    local().hub.close();
    window::close_all_detached(Duration::from_millis(1500));
    let final_conn = sh.active_conn.lock().unwrap().clone();
    let final_ep = sh.active_ep.lock().unwrap().clone();
    rt.block_on(async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if final_conn.close_reason().is_none() {
            let (code, reason) = viewer_close(voluntary);
            final_conn.close(code.into(), reason);
        }
        final_ep.close_owned().await;
    });
    Ok(())
}

pub(super) fn render_error(sh: &Shared, e: anyhow::Error) {
    let why = format!("{}: {e:#}", tr("本机无法显示远程画面", "This PC cannot display the remote picture"));
    log!("render: {e:#}");
    sh.quit.store(true, Ordering::Release);
    closed_status(why.clone());
    crate::toolbar::closed(&why);
    std::thread::sleep(CLOSED_NOTICE);
    window::close();
}

pub(super) fn viewer_close(voluntary: bool) -> (u32, &'static [u8]) {
    if voluntary { (net::CLOSE_USER_EXIT, b"window closed") } else { (0, b"viewer stopped") }
}

#[test]
fn only_voluntary_window_close_signals_user_exit() {
    assert_eq!(viewer_close(true).0, net::CLOSE_USER_EXIT);
    assert_ne!(viewer_close(false).0, net::CLOSE_USER_EXIT);
}

fn send_codec_change(ctrl: &CtrlTx, caps: u8, epoch: &mut u32) -> Result<()> {
    // At most two downgrades per session: HEVC 4:4:4 -> HEVC 4:2:0 -> H.264.
    *epoch += 1;
    let hevc = caps & CAN_HEVC != 0;
    ctrl.send(Msg::SetCodec { hevc, yuv444: hevc && caps & CAN_HEVC444 != 0, epoch: *epoch })
        .map_err(|_| anyhow!("control writer stopped"))
}

fn silent_text() -> &'static str {
    tr("对方没有回应，连接已断开", "Remote PC stopped responding; disconnected")
}

fn peer_close_text(code: u64, reason: &[u8]) -> String {
    if code == u64::from(crate::proto::CLOSE_CAPTURE_FAILED) {
        return rc_viewer::session::capture_failure_text(close_text(code as u32), reason);
    }
    close_text(code as u32).into()
}

/// Why the connection ended, for the window title; None when this side closed it.
fn why_closed(e: &iroh::endpoint::ConnectionError) -> Option<String> {
    use iroh::endpoint::ConnectionError;
    if let Some(failure) = private_capture_failure(e) { return Some(failure.text().into()); }
    Some(match e {
        ConnectionError::LocallyClosed => return None,
        ConnectionError::ApplicationClosed(c) => peer_close_text(c.error_code.into_inner(), c.reason.as_ref()),
        ConnectionError::TimedOut => silent_text().into(),
        _ => tr("连接已断开", "Disconnected").into(),
    })
}

/// Why the host closed the connection, in words, if it did.
fn refusal(reason: ConnectionError, privacy_error: Option<&str>) -> Option<String> {
    if let Some(failure) = private_capture_failure(&reason) { return Some(failure.text().into()); }
    Some(match reason {
        ConnectionError::LocallyClosed => return None,
        ConnectionError::ApplicationClosed(c) => {
            let code = c.error_code.into_inner();
            let why = peer_close_text(code, c.reason.as_ref());
            if code == u64::from(crate::proto::CLOSE_DISPLAY_UNAVAILABLE)
                && let Some(detail) = privacy_error.map(str::trim).filter(|s| !s.is_empty())
            {
                // The lobby reads one @status line; preserve that boundary.
                format!("{why}: {}", detail.replace(['\r', '\n', '\t'], " "))
            } else {
                why
            }
        }
        ConnectionError::TimedOut => silent_text().to_string(),
        e => format!("{}{e}", tr("连接断开：", "Disconnected: ")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_rejects_late_hint_publication() {
        let paused = PauseStatus::default();
        let old = paused.begin_reader();
        let new = paused.begin_reader();
        let mut hint = 0;
        paused.publish_if_current(new, || hint = 1);
        paused.publish_if_current(old, || hint = 2);
        assert_eq!(hint, 1);
    }

    #[test]
    fn codec_changes_use_one_control_stream_and_increasing_epochs() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let ctrl = CtrlTx::new(tx, Instant::now());
        let keep = crate::proto::CAN_LOCK_KEYS;
        let mut epoch = 0;
        send_codec_change(&ctrl, keep | CAN_HEVC, &mut epoch).unwrap();
        send_codec_change(&ctrl, keep, &mut epoch).unwrap();
        assert!(matches!(rx.try_recv().unwrap().msg, Msg::SetCodec { hevc: true, yuv444: false, epoch: 1 }));
        assert!(matches!(rx.try_recv().unwrap().msg, Msg::SetCodec { hevc: false, yuv444: false, epoch: 2 }));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn initial_connect_keeps_an_early_pause_until_resume() {
        let paused = PauseStatus::default();
        let reader = paused.begin_reader();
        let mut lines = Vec::new();
        paused.set(reader, true, |line| {
            assert!(paused.load(Ordering::SeqCst));
            assert!(paused.reader.try_lock().is_err());
            lines.push(line);
        });
        paused.report_connected(|line| lines.push(line));
        paused.set(reader, false, |line| {
            assert!(!paused.load(Ordering::SeqCst));
            assert!(paused.reader.try_lock().is_err());
            lines.push(line);
        });
        assert_eq!(lines, ["paused", "resumed"]);
    }

    #[test]
    fn initial_connect_before_pause_reports_both_in_order() {
        let paused = PauseStatus::default();
        let reader = paused.begin_reader();
        let mut lines = Vec::new();
        paused.report_connected(|line| {
            assert!(paused.reader.try_lock().is_err());
            lines.push(line);
        });
        paused.set(reader, true, |line| lines.push(line));
        assert_eq!(lines, ["connected", "paused"]);
    }

    #[test]
    fn reconnect_only_reports_success_and_shows_banner_when_unpaused() {
        for on in [true, false] {
            let paused = PauseStatus::default();
            let old = paused.begin_reader();
            paused.set(old, true, |_| {});
            let reader = paused.begin_reader();
            let mut lines = Vec::new();
            if on {
                paused.set(reader, true, |line| lines.push(line));
            }
            // An aborted reader must not undo the new reader's pause or reset.
            paused.set(old, !on, |line| lines.push(line));
            let mut banner = false;
            paused.report_connected(|line| {
                lines.push(line);
                banner = true;
            });
            assert_eq!(lines, [if on { "paused" } else { "connected" }]);
            assert_eq!(banner, !on);
        }
    }

    fn app_close(code: u32) -> ConnectionError {
        ConnectionError::ApplicationClosed(iroh::endpoint::ApplicationClose {
            error_code: code.into(),
            reason: Default::default(),
        })
    }

    #[test]
    fn popout_privacy_transition_is_not_a_user_close_or_a_missing_display() {
        let reason = |code: u32, detail: &'static [u8]| ConnectionError::ApplicationClosed(iroh::endpoint::ApplicationClose {
            error_code: code.into(), reason: bytes::Bytes::from_static(detail)
        });
        assert!(privacy_rebind(&reason(net::CLOSE_PRIVACY_REBIND, b"")));
        assert!(!privacy_rebind(&reason(crate::proto::CLOSE_DISPLAY_UNAVAILABLE, crate::host::POPOUT_REBIND)));
        assert!(!privacy_rebind(&reason(crate::proto::CLOSE_DISPLAY_UNAVAILABLE, b"detached display unavailable")));
        assert!(!privacy_rebind(&reason(net::CLOSE_DENIED, crate::host::POPOUT_REBIND)));
        let (mut bound, mut retry) = (4, (4, 0));
        let busy = reason(net::CLOSE_LAYOUT_BUSY, b"");
        for expected in [4, 4, 5] {
            assert!(park_refused_scope(&busy, 5, &mut bound, &mut retry));
            assert_eq!(bound, expected);
        }
        assert!(!park_refused_scope(&reason(net::CLOSE_DENIED, b""), 6, &mut bound, &mut retry));
    }

    #[test]
    fn local_close_preserves_startup_error_and_peer_close_reports_its_reason() {
        let detail = Some("driver\nnot ready");
        let display = crate::proto::CLOSE_DISPLAY_UNAVAILABLE;
        assert_eq!(refusal(ConnectionError::LocallyClosed, detail), None);
        assert_eq!(refusal(app_close(net::CLOSE_DENIED), detail).as_deref(), Some(close_text(net::CLOSE_DENIED)));
        assert_eq!(refusal(ConnectionError::TimedOut, detail).as_deref(), Some(silent_text()));
        assert_eq!(refusal(app_close(display), None).as_deref(), Some(close_text(display)));
        assert_eq!(refusal(app_close(display), detail), Some(format!("{}: driver not ready", close_text(display))));
    }

    #[test]
    fn private_capture_failures_are_distinct_and_terminal_even_during_rebind() {
        let display = crate::proto::CLOSE_CAPTURE_FAILED;
        assert_ne!(capture_unavailable_text(), capture_interrupted_text());
        for (reason, text) in [
            (crate::host::POPOUT_CAPTURE_UNAVAILABLE, capture_unavailable_text()),
            (crate::host::POPOUT_CAPTURE_INTERRUPTED, capture_interrupted_text()),
        ] {
            let err = ConnectionError::ApplicationClosed(iroh::endpoint::ApplicationClose {
                error_code: display.into(), reason: reason.into(),
            });
            assert_eq!(why_closed(&err).as_deref(), Some(text));
            assert_eq!(refusal(err.clone(), None).as_deref(), Some(text));
            assert_ne!(peer_close_text(net::CLOSE_DENIED.into(), reason), text);
            assert_eq!(rejoin_for(&err, true), None);
            assert!(!privacy_rebind(&err));
            assert!(!park_refused_scope(&err, 5, &mut 4, &mut (4, 0)));
            assert_eq!(reconnect_refusal_action(true, &err, None), ReconnectRefusal::CloseImmediately(text.into()));
        }
    }

    #[test]
    fn takeover_ends_startup_live_and_reconnect_even_when_silent() {
        let code = net::CLOSE_TAKEN_OVER;
        let err = app_close(code);
        assert_eq!(terminal_close_code(&err), Some(code));
        assert_eq!(rejoin_for(&err, false), None);
        assert_eq!(rejoin_for(&err, true), None);
        assert_eq!(why_closed(&err).as_deref(), Some(close_text(code)));
        assert_eq!(refusal(err, None).as_deref(), Some(close_text(code)));
    }

    #[test]
    fn issue11_capture_failure_ends_startup_live_and_reconnect() {
        let code = crate::proto::CLOSE_CAPTURE_FAILED;
        let err = ConnectionError::ApplicationClosed(iroh::endpoint::ApplicationClose {
            error_code: code.into(), reason: bytes::Bytes::from_static(b"first frame unavailable"),
        });
        let text = format!("{}: first frame unavailable", close_text(code));
        assert_eq!(rejoin_for(&err, true), None);
        assert_eq!(terminal_close_code(&err), Some(code));
        assert_eq!(why_closed(&err).as_ref(), Some(&text));
        assert_eq!(refusal(err.clone(), None).as_ref(), Some(&text));
        assert_eq!(reconnect_refusal_action(true, &err, None), ReconnectRefusal::NotifyAndClose(text));
    }

    #[test]
    fn rejoins_on_loss_and_handoff_but_not_on_the_hosts_reasons() {
        assert_eq!(rejoin_for(&ConnectionError::TimedOut, false), Some(Rejoin::Lost));
        assert_eq!(rejoin_for(&ConnectionError::Reset, false), Some(Rejoin::Lost));
        // The watchdog closes a silent connection itself.
        assert_eq!(rejoin_for(&ConnectionError::LocallyClosed, true), Some(Rejoin::Lost));
        assert_eq!(rejoin_for(&ConnectionError::LocallyClosed, false), None);
        assert_eq!(rejoin_for(&app_close(net::CLOSE_HANDOFF), false), Some(Rejoin::Handoff));
        for code in [
            net::CLOSE_DENIED,
            net::CLOSE_NOT_MET,
            net::CLOSE_BUSY,
            net::CLOSE_LOCKED,
            net::CLOSE_DISCONNECTED,
            net::CLOSE_STOPPED,
            net::CLOSE_SHUTDOWN,
            net::CLOSE_NO_ANSWER,
            0,
        ] {
            assert_eq!(rejoin_for(&app_close(code), false), None, "code {code}");
        }
        for code in [net::CLOSE_DENIED, net::CLOSE_BUSY, net::CLOSE_LOCKED, net::CLOSE_NO_ANSWER] {
            assert_eq!(terminal_close_code(&app_close(code)), Some(code));
        }
        assert_eq!(terminal_close_code(&app_close(net::CLOSE_HANDOFF)), None);
    }

    #[test]
    fn rollback_exhaustion_rejoins_only_for_this_connections_local_close() {
        assert_eq!(rejoin_for_close(&ConnectionError::LocallyClosed, false, true), Some(Rejoin::Lost));
        assert_eq!(rejoin_for_close(&ConnectionError::LocallyClosed, false, false), None);
        assert_eq!(rejoin_for_close(&ConnectionError::LocallyClosed, true, false), Some(Rejoin::Lost));
        assert_eq!(rejoin_for_close(&ConnectionError::TimedOut, false, true), Some(Rejoin::Lost));
        // A peer's own reason still wins over a concurrent local rollback flag,
        // and service handoff remains a handoff.
        assert_eq!(rejoin_for_close(&app_close(net::CLOSE_TAKEN_OVER), false, true), None);
        assert_eq!(rejoin_for_close(&app_close(net::CLOSE_DENIED), false, true), None);
        assert_eq!(rejoin_for_close(&app_close(net::CLOSE_HANDOFF), false, true), Some(Rejoin::Handoff));
    }

    #[test]
    fn rejoin_backoff_is_short_and_bounded() {
        let t = Instant::now();
        let mut budget = RejoinAttempts::new(CoreRejoin::Lost, t, t + REJOIN_FOR);
        assert_eq!(budget.next_delay(t), Some(Duration::ZERO));
        let ms: Vec<u128> = (1..=6).map(|_| budget.next_delay(t).unwrap().as_millis()).collect();
        assert_eq!(ms, [500, 1000, 2000, 2000, 2000, 2000]);
        assert_eq!(budget.next_delay(t), Some(Duration::from_secs(2)));
        assert_eq!(budget.next_delay(t + REJOIN_FOR), None);
        assert!(REJOIN_FOR >= Duration::from_secs(30) && REJOIN_FOR <= Duration::from_secs(60));
    }

    #[test]
    fn reconnect_refusal_preserves_privacy_error_and_detached_fast_exit() {
        let display = crate::proto::CLOSE_DISPLAY_UNAVAILABLE;
        assert_eq!(
            reconnect_refusal_action(false, &app_close(display), Some("driver\nnot ready")),
            ReconnectRefusal::NotifyAndClose(format!("{}: driver not ready", close_text(display)))
        );
        assert_eq!(
            reconnect_refusal_action(true, &app_close(display), None),
            ReconnectRefusal::CloseImmediately(close_text(display).to_owned())
        );
        assert_eq!(
            reconnect_refusal_action(true, &app_close(net::CLOSE_DENIED), None),
            ReconnectRefusal::NotifyAndClose(close_text(net::CLOSE_DENIED).to_owned())
        );
    }
}
