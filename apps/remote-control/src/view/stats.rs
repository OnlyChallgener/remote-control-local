use super::*;
use super::session::{privacy_rebind, rejoin_for};

/// How long "Ctrl+Alt+Del did not go through" stays up.
const NO_SAS_SHOWN: Duration = Duration::from_secs(6);

/// The badge and the lines under it for a hint from the host.
pub(super) fn hint_text(what: u8) -> Option<(&'static str, Vec<(String, String)>)> {
    use crate::proto::{
        HINT_ELEVATED, HINT_LOCKED, HINT_MAC_PERMISSION, HINT_NO_DISPLAY, HINT_NO_SAS, HINT_RDP, HINT_UAC,
    };
    let row = |k: &str, v: &str| (k.to_string(), v.to_string());
    Some(match what {
        HINT_RDP => (
            tr("对方正被 Windows 远程桌面 (RDP) 占用", "Remote PC is in a Windows Remote Desktop (RDP) session"),
            vec![
                row(
                    tr("原因", "Reason"),
                    tr(
                        "Windows RDP 会将图形桌面从控制台移走，无法直接采集画面",
                        "Windows RDP detaches the console graphics session, preventing screen capture",
                    ),
                ),
                row(
                    tr("恢复", "Resume"),
                    tr(
                        "断开 Windows 远程桌面 (RDP) 后，画面会自动恢复",
                        "Disconnect the Windows RDP session and the display will return automatically",
                    ),
                ),
            ],
        ),
        HINT_MAC_PERMISSION => (
            tr("对方的 Mac 还没允许录制屏幕", "The remote Mac has not allowed screen recording yet"),
            vec![
                row(
                    tr("对方操作", "On the Mac"),
                    tr(
                        "系统设置 › 隐私与安全性 › 录屏与系统录音，打开 Remote Control，再重新打开它",
                        "System Settings › Privacy & Security › Screen & System Audio Recording: turn on Remote Control, then reopen it",
                    ),
                ),
                row(
                    tr("键鼠", "Input"),
                    tr("同一页的「辅助功能」也要打开 Remote Control", "Also turn it on under Accessibility on the same page"),
                ),
            ],
        ),
        HINT_NO_DISPLAY => (
            tr("对方没有可用的屏幕", "No display available on remote PC"),
            vec![
                row(
                    tr("原因", "Reason"),
                    tr("屏幕未开启、显示器未连接或笔记本合上了盖子", "Display is off/disconnected, or laptop lid is closed"),
                ),
                row(
                    tr("画面", "Display"),
                    tr("唤醒屏幕、接上显示器或打开盖子后自动回来", "Will return automatically when a display becomes active"),
                ),
            ],
        ),
        HINT_UAC => (
            tr(
                "对方屏幕上有管理员确认，请对方在自己电脑上核对并操作",
                "UAC prompt on remote PC — ask them to review and respond on their screen",
            ),
            vec![
                row(
                    tr("画面", "Display"),
                    tr("对方处理完后自动回来", "Will return automatically once handled"),
                ),
                row(
                    tr("以后", "Tip"),
                    tr(
                        "对方装上后台服务，就能远程点管理员确认",
                        "Install the background service on remote PC to interact with UAC",
                    ),
                ),
            ],
        ),
        HINT_LOCKED => (
            tr("对方已锁屏，请对方解锁", "Remote PC is locked — ask them to unlock"),
            vec![
                row(
                    tr("画面", "Display"),
                    tr("对方解锁后自动回来", "Will return automatically once unlocked"),
                ),
                row(
                    tr("以后", "Tip"),
                    tr(
                        "Windows 端安装后台服务后，锁屏时也能远程解锁",
                        "On Windows, install the background service to unlock remotely",
                    ),
                ),
            ],
        ),
        HINT_NO_SAS => (
            tr("Ctrl+Alt+Del 没发过去", "Could not send Ctrl+Alt+Del"),
            vec![row(
                tr("原因", "Reason"),
                tr(
                    "对方未安装或未运行 Windows 后台服务，无法远程发送 Ctrl+Alt+Del",
                    "Windows background service is not installed or not running on the remote PC",
                ),
            )],
        ),
        HINT_ELEVATED => (
            tr("当前焦点为管理员窗口，无法远程操作", "Focused window requires administrator privileges"),
            vec![
                row(
                    tr("原因", "Reason"),
                    tr(
                        "被控端未安装后台服务，Windows 拦截了向管理员窗口的键鼠输入",
                        "Remote PC has no background service, so Windows blocks input to elevated windows",
                    ),
                ),
                row(
                    tr("解决", "Fix"),
                    tr(
                        "在被控端安装后台服务，或切换回普通窗口即可恢复控制",
                        "Install the background service on the remote PC, or switch back to a normal window",
                    ),
                ),
            ],
        ),
        _ => return None,
    })
}

const CSV_HEADER: &str = "t_s,fps,mbps,rate_mbps,path,path_rtt_ms,frame_rtt_p50_ms,frame_rtt_p95_ms,host_p50_ms,host_p95_ms,encode_p50_ms,decode_p50_ms,local_p50_ms,local_p95_ms,total_est_ms,input_p50_ms,input_p95_ms,skipped_pct,size_p50_pct,size_max_pct,key_requests,lost,decode_errors,recovered,failed,sim_dropped,fec_pct,max_gap_ms,resend_asked,resend_saved,session_epoch,window_ms,state,host_sample_seq,rx_shard_B,assembled_frames,ready_frames,picture_age_ms";

/// One outstanding local write per viewer. A stalled helper cannot block stats,
/// decoding, or shutdown. Retry failure at most three times per refresh period.
#[derive(Default)]
struct DirectReport {
    observed: Option<SocketAddr>,
    next: Option<Instant>,
    attempts: u8,
    pending: Option<std::thread::JoinHandle<(SocketAddr, bool)>>,
}

impl DirectReport {
    fn observe(&mut self, conn: &Connection) {
        let now = Instant::now();
        let direct = net::direct_addr(conn);
        if self.observed != direct {
            self.observed = direct;
            self.next = None;
            self.attempts = 0;
        }
        if self.pending.as_ref().is_some_and(|h| h.is_finished()) {
            let outcome = self.pending.take().unwrap().join().ok();
            if let Some((addr, accepted)) = outcome
                && Some(addr) == direct
                && accepted
            {
                self.next = Some(now + crate::node::VIEW_HINT_TTL / 2);
                self.attempts = 0;
            }
        }
        let Some(addr) = direct else { return };
        if self.pending.is_some() || self.next.is_some_and(|due| now < due) {
            return;
        }
        self.attempts += 1;
        let delay = if self.attempts >= 3 {
            self.attempts = 0;
            crate::node::VIEW_HINT_TTL / 2
        } else {
            Duration::from_secs(2u64.pow(self.attempts.into()))
        };
        self.next = Some(now + delay);
        let req = format!("direct-seen\t{}\t{addr}", conn.remote_id());
        #[cfg(windows)]
        let source = local().node.get().cloned();
        self.pending = std::thread::Builder::new().name("view-direct-seen".into()).spawn(crate::session_log::worker(move || {
            #[cfg(windows)]
            let reply = if let Some(source) = source {
                source.local_reply(&req)
            } else {
                crate::node::call_here_with_wait(&req, Duration::from_millis(250))
            };
            #[cfg(not(windows))]
            let reply = crate::node::call_here_with_wait(&req, Duration::from_millis(250));
            let accepted = reply.is_ok_and(|reply| reply == "ok\t");
            (addr, accepted)
        })).ok();
    }
}

struct StatsPanel {
    tone: toolbar::Tone,
    badge: String,
    rows: Vec<(String, String)>,
}

fn format_first_frame(english: bool, metrics: Option<FirstFrameMetrics>) -> String {
    let tr = |zh, en| if english { en } else { zh };
    let Some(m) = metrics else {
        return tr("等待首帧", "Waiting for first frame").to_string();
    };
    let dur = if m.viewer_total_ms < 1000 {
        format!("{} ms", m.viewer_total_ms)
    } else {
        format!("{:.1} s", m.viewer_total_ms as f64 / 1000.0)
    };
    let init = match m.init_path {
        net::PathKind::None => return dur,
        net::PathKind::Direct => tr("直连", "Direct"),
        net::PathKind::Relay => tr("中转", "Relay"),
        net::PathKind::Public => tr("公共节点", "Public relay"),
    };
    if english {
        format!("{dur} · initial {init}")
    } else {
        format!("{dur} · 初连{init}")
    }
}

#[allow(clippy::too_many_arguments)]
fn stats_panel(
    english: bool,
    paused: bool,
    stream: Option<(u32, u32)>,
    (fps, mbps, skipped): (u64, f64, f64),
    (path, path_rtt): (net::PathKind, f64),
    [host_ms, net_ms, local_ms]: [f64; 3],
    input_ms: f64,
    first_frame: Option<FirstFrameMetrics>,
    degrade_hint: Option<&str>,
) -> StatsPanel {
    use net::PathKind;
    use toolbar::Tone;

    let tr = |zh, en| if english { en } else { zh };
    let (path_ui, tone) = match path {
        PathKind::None => (tr("无通路", "No path"), Tone::Bad),
        PathKind::Direct => (tr("直连", "Direct"), Tone::Good),
        PathKind::Relay => (tr("中转", "Relay"), Tone::Fair),
        PathKind::Public => (tr("公共节点", "Public relay"), Tone::Bad),
    };
    let rtt = (path != PathKind::None && path_rtt.is_finite()).then(|| {
        if path_rtt > 0.0 && path_rtt < 1.0 {
            "<1 ms".to_string()
        } else {
            format!("{path_rtt:.0} ms")
        }
    });
    let route = match &rtt {
        Some(ms) => format!("{path_ui} · {} {ms}", tr("往返", "RTT")),
        None => path_ui.to_string(),
    };
    let (tone, badge) = match (path, &rtt) {
        _ if paused => (Tone::Bad, tr("正在找直连…", "Finding direct path…").to_string()),
        (PathKind::Direct | PathKind::Relay, Some(ms)) => (tone, format!("{path_ui} · {ms}")),
        _ => (tone, path_ui.to_string()),
    };

    // selected_path reports zero when absent; that is not a measured network delay.
    let net_ms = if rtt.is_some() { net_ms } else { f64::NAN };
    let ms = |v: f64| if v.is_finite() { format!("{v:.0} ms") } else { "—".to_string() };
    let part = |v: f64| if v.is_finite() { format!("{v:.1}") } else { "—".to_string() };
    let resolution = stream.map_or_else(|| "—".to_string(), |(w, h)| format!("{w}×{h}"));
    let mut rows = vec![
        (
            tr("画面", "Display").to_string(),
            format!("{resolution} · {fps} {} · {mbps:.1} Mbps", tr("帧/秒", "fps")),
        ),
        (tr("会话线路", "Session route").to_string(), route),
        (tr("画面延迟约", "Display latency").to_string(), ms(host_ms + net_ms + local_ms)),
        (
            tr("被控端 + 网络 + 本机", "Host + Net + Local").to_string(),
            format!("{} + {} + {} ms", part(host_ms), part(net_ms), part(local_ms)),
        ),
        (tr("键鼠往返", "Input RTT").to_string(), ms(input_ms)),
        (tr("跳帧", "Skipped frames").to_string(), format!("{skipped:.1}%")),
        (tr("打开会话到首帧", "Session to first frame").to_string(), format_first_frame(english, first_frame)),
    ];
    if let Some(tip) = degrade_hint {
        rows.push((tr("网络提示", "Network tip").to_string(), tip.to_string()));
    }
    StatsPanel { tone, badge, rows }
}

/// Accepted video frame payload (datagrams + reliable keys), not QUIC wire speed.
#[cfg(any(windows, test))]
fn received_mbps(bytes: u64, interval: Duration) -> f64 {
    if interval.is_zero() { 0.0 } else { bytes as f64 * 8.0 / interval.as_secs_f64() / 1e6 }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn stats_loop(
    sh: Arc<Shared>,
    wstate: Arc<WindowState>,
    counters: Arc<Mutex<RxCounters>>,
    encoder: String,
    csv: Option<PathBuf>,
    seconds: Option<u64>,
    probe: bool,
    from_lobby: bool,
) -> Result<()> {
    use std::io::Write;
    let mut file = match &csv {
        Some(p) => {
            let new = !p.exists();
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p)?;
            if new {
                writeln!(f, "{CSV_HEADER}")?;
            }
            Some(f)
        }
        None => None,
    };
    let mut probe_done = !probe;
    let mut last_path = String::new();
    let mut last_reported_route: Option<(net::PathKind, Option<u64>)> = None;
    let mut direct_report = from_lobby.then(DirectReport::default);
    let mut session_epoch = 1u64;
    let mut last_conn_id = sh.active_conn.lock().unwrap().stable_id();
    let mut host_sample_seq = 0u64;
    let mut last_tick = Instant::now();
    let mut degrade_hint: Option<String> = None;
    let mut degrade_hint_checked: Option<Instant> = None;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.tick().await;
    for t in 1u64.. {
        tick.tick().await;
        let now = Instant::now();
        let interval = now.duration_since(last_tick);
        let window_ms = interval.as_millis() as u64;
        last_tick = now;
        if sh.quit.load(Ordering::Relaxed) || wstate.closed.load(Ordering::Relaxed) {
            return Ok(());
        }
        let picture_age = sh.last_picture.lock().unwrap().map(|p| p.elapsed().as_secs_f64() * 1000.0);
        let age_str = picture_age.map_or_else(String::new, |a| format!("{a:.1}"));
        let conn = sh.active_conn.lock().unwrap().clone();
        let conn_id = conn.stable_id();
        if conn_id != last_conn_id {
            last_conn_id = conn_id;
            session_epoch += 1;
        }
        let reconnecting = sh.reconnecting.load(Ordering::Relaxed) || match conn.close_reason() {
            Some(reason) if privacy_rebind(&reason) || rejoin_for(&reason, sh.silent.load(Ordering::SeqCst)).is_some() => true,
            Some(_) => return Ok(()),
            None => false,
        };
        if reconnecting {
            if let Some(f) = file.as_mut() {
                writeln!(
                    f,
                    "{t},0,0.00,,none,,,,,,,,,,,,,,,,,,,,,,,,,,{session_epoch},{window_ms},reconnecting,,0,0,0,{age_str}",
                )?;
            }
            if seconds.is_some_and(|s| t >= s) {
                window::close();
                return Ok(());
            }
            continue;
        }
        let r = std::mem::take(&mut *sh.render.lock().unwrap());
        let host_opt = sh.host.lock().unwrap().take();
        let host_seq_str = if host_opt.is_some() {
            host_sample_seq += 1;
            host_sample_seq.to_string()
        } else {
            String::new()
        };
        let host = host_opt.unwrap_or_default();
        let has_host = !host_seq_str.is_empty();
        let inp = std::mem::take(&mut *sh.input_rtt.lock().unwrap());
        let (k, sample_interval) = counters.lock().unwrap().sample(Instant::now());
        let (path, path_addr, path_rtt) = net::selected_path(&conn);
        if path_addr != last_path {
            log!("path now {path_addr} ({path_rtt:.0} ms); open: {}", net::describe_paths(&conn));
            last_path = path_addr;
        }
        let rtt_bucket = if path == net::PathKind::None || !path_rtt.is_finite() || path_rtt <= 0.0 {
            None
        } else if path_rtt < 1.0 {
            Some(0)
        } else {
            Some(path_rtt.round() as u64)
        };
        let route_key = (path, rtt_bucket);
        if last_reported_route != Some(route_key) {
            last_reported_route = Some(route_key);
            route_status(path, path_rtt);
        }
        if let Some(report) = &mut direct_report {
            report.observe(&conn);
        }
        let ms = |us: u32| us as f64 / 1000.0;
        let (host_ms, local_ms) = (percentile(&r.host_ms, 50.0), percentile(&r.local_ms, 50.0));
        // One way for a whole frame: its round trip minus the ack's way back.
        let frame_rtt = ms(host.frame_rtt_p50_us);
        let net_ms = (frame_rtt - path_rtt / 2.0).max(path_rtt / 2.0);
        let total = host_ms + net_ms + local_ms;
        let (in50, in95) = (percentile(&inp, 50.0), percentile(&inp, 95.0));
        let skipped = host.skipped_pm as f64 / 10.0;
        #[cfg(windows)]
        let mbps = received_mbps(k.bytes, sample_interval);
        #[cfg(not(windows))]
        let mbps = k.bytes as f64 * 8.0 / 1e6;
        let rate_mbps = host.rate_kbps as f64 / 1000.0;
        let decode_ms = percentile(&r.decode_ms, 50.0);
        #[cfg(windows)]
        let stream = wstate.stream_size();
        #[cfg(not(windows))]
        let stream = Some(*wstate.stream.lock().unwrap()).filter(|&(w, h)| w > 0 && h > 0);
        let paused = sh.paused.load(Ordering::Relaxed);
        let first_frame = *sh.startup.first_frame.lock().unwrap();
        let degraded = paused
            || path == net::PathKind::Public
            || (path == net::PathKind::Relay && path_rtt.is_finite() && path_rtt >= 150.0);
        let active_degrade_hint = if degraded {
            if degrade_hint_checked.is_none_or(|t| t.elapsed() >= Duration::from_secs(15)) {
                let en = is_en();
                degrade_hint = tokio::task::spawn_blocking(move || crate::doctor::session_degrade_hint(en))
                    .await
                    .ok()
                    .flatten();
                degrade_hint_checked = Some(Instant::now());
            }
            degrade_hint.as_deref()
        } else {
            None
        };
        let StatsPanel { tone, badge, rows } = stats_panel(
            is_en(),
            paused,
            stream,
            (r.presented, mbps, skipped),
            (path, path_rtt),
            [host_ms, net_ms, local_ms],
            in50,
            first_frame,
            active_degrade_hint,
        );
        let raw_hint = sh.hint.load(Ordering::Relaxed);
        let hint = hint_text(raw_hint);
        let no_sas = sh.no_sas.lock().unwrap().is_some_and(|t| t.elapsed() < NO_SAS_SHOWN);
        let shown = if no_sas && matches!(raw_hint, crate::proto::HINT_NONE | crate::proto::HINT_ELEVATED) {
            hint_text(crate::proto::HINT_NO_SAS)
        } else {
            hint
        };
        match shown {
            Some((text, lines)) => toolbar::update(toolbar::Tone::Bad, text.to_string(), [lines, rows].concat(), true),
            None => toolbar::update(tone, badge, rows, paused),
        }
        let my_window = net::path_congestion(&conn).map_or(0, |c| c.0 / 1000);
        #[cfg(windows)]
        let bitrate = {
            let target = if has_host { format!("{rate_mbps:.1}") } else { "n/a".to_owned() };
            format!("| video rx {mbps:>5.1} Mbps, encoder target {target} Mbps")
        };
        #[cfg(not(windows))]
        let bitrate = format!("{mbps:>5.1}/{rate_mbps:>4.1} Mbps");
        let stats_line = format!(
            "{t:>4}s {:>3} fps {bitrate} {} {path_rtt:>5.1} ms | host {host_ms:>5.1} (enc {:>4.1}) net {net_ms:>5.1} local {local_ms:>5.1} = {total:>5.1} ms | decode {decode_ms:>4.1} ms | input {in50:>5.1}/{in95:>5.1} ms | skip {skipped:>4.1}% | size {:>3}/{:>4}% | lost {} keyreq {} resent {}/{} | fec {} rec {} fail {} gap {:.0} ms | own window {my_window} KB",
            r.presented,
            net::path_label(path),
            ms(host.encode_p50_us),
            host.size_p50_pct,
            host.size_max_pct,
            k.lost,
            k.key_requests,
            k.resend_saved,
            k.resend_asked,
            k.fec_pct,
            k.recovered,
            k.failed,
            r.max_gap_ms,
        );
        if !crate::session_log::write(&stats_line) {
            if cfg!(target_os = "macos") && from_lobby {
                eprintln!("{stats_line}");
            } else {
                println!("{stats_line}");
            }
        }
        if let Some(f) = file.as_mut() {
            let state = if paused {
                "paused"
            } else if !sh.first_present.is_completed() {
                "waiting_first"
            } else {
                "active"
            };
            let rate_str = if has_host { format!("{rate_mbps:.2}") } else { String::new() };
            let fr50_str = if has_host { format!("{frame_rtt:.2}") } else { String::new() };
            let fr95_str = if has_host { format!("{:.2}", ms(host.frame_rtt_p95_us)) } else { String::new() };
            let enc_str = if has_host { format!("{:.2}", ms(host.encode_p50_us)) } else { String::new() };
            let skip_str = if has_host { format!("{skipped:.1}") } else { String::new() };
            let sz50_str = if has_host { host.size_p50_pct.to_string() } else { String::new() };
            let szmax_str = if has_host { host.size_max_pct.to_string() } else { String::new() };
            writeln!(
                f,
                "{t},{},{mbps:.2},{rate_str},{},{path_rtt:.2},{fr50_str},{fr95_str},{host_ms:.2},{:.2},{enc_str},{decode_ms:.2},{local_ms:.2},{:.2},{total:.2},{in50:.2},{in95:.2},{skip_str},{sz50_str},{szmax_str},{},{},{},{},{},{},{},{:.1},{},{},{session_epoch},{window_ms},{state},{host_seq_str},{},{},{},{age_str}",
                r.presented,
                net::path_label(path),
                percentile(&r.host_ms, 95.0),
                percentile(&r.local_ms, 95.0),
                k.key_requests,
                k.lost,
                r.errors,
                k.recovered,
                k.failed,
                k.sim_dropped,
                k.fec_pct,
                r.max_gap_ms,
                k.resend_asked,
                k.resend_saved,
                k.rx_shard_bytes,
                k.frames,
                k.ready_frames,
            )?;
        }
        if t == 1 {
            log!("encoder on host: {encoder}");
        }
        if !probe_done && sh.first_present.is_completed() {
            probe_done = true;
            run_probe(&sh).await;
        }
        if seconds.is_some_and(|s| t >= s) {
            window::close();
            return Ok(());
        }
    }
    bail!("unreachable")
}

async fn apply_referee_decision(
    sh: &Shared,
    conn: &Connection,
    prev_active: u32,
    decision: rc_net::referee::RefereeDecision,
) {
    use rc_net::referee::RefereeDecision;
    match decision {
        RefereeDecision::Keep => {}
        RefereeDecision::Failover { epoch, path_id, reason }
        | RefereeDecision::StartTrial { epoch, path_id, reason }
        | RefereeDecision::RollbackTrial { epoch, path_id, reason } => {
            let keep_backup = matches!(decision, RefereeDecision::StartTrial { .. })
                .then(|| iroh::endpoint::PathId::from(prev_active));
            let ep = sh.active_ep.lock().unwrap().endpoint.clone();
            let _ = ep.apply_path_nomination(conn, iroh::endpoint::PathId::from(path_id), keep_backup).await;
            send_rx_event(sh, rc_viewer::video_rx::RxEvent::ExpectPathEpoch(u64::from(epoch)));
            let _ = sh.ctrl.send(Msg::PathEpoch { epoch, path_id });
            log!(
                "path_referee: {:?} epoch={} path_id={} reason={} paths={}",
                decision,
                epoch,
                path_id,
                reason,
                net::describe_paths(conn),
            );
        }
        RefereeDecision::CommitTrial { epoch, path_id, reason } => {
            log!(
                "path_referee: CommitTrial epoch={} path_id={} reason={} paths={}",
                epoch,
                path_id,
                reason,
                net::describe_paths(conn),
            );
        }
    }
}

pub(super) async fn referee_loop(
    sh: Arc<Shared>,
    mut delivery_rx: mpsc::UnboundedReceiver<rc_net::referee::DeliverySnapshot>,
    mut ack_rx: mpsc::UnboundedReceiver<(u32, bool)>,
    primary_relays: Vec<RelayUrl>,
) {
    enum RefereeInput {
        Delivery(rc_net::referee::DeliverySnapshot),
        Ack(u32, bool),
        Tick,
    }

    let initial_conn = sh.active_conn.lock().unwrap().clone();
    let mut last_conn_id = initial_conn.stable_id();
    let mut referee = rc_net::referee::PathReferee::new(rc_net::referee::initial_path_id(&initial_conn));
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.tick().await;
    loop {
        let input = tokio::select! {
            ev = delivery_rx.recv() => match ev {
                Some(snap) => RefereeInput::Delivery(snap),
                None => return,
            },
            ev = ack_rx.recv() => match ev {
                Some((epoch, ok)) => RefereeInput::Ack(epoch, ok),
                None => return,
            },
            _ = tick.tick() => RefereeInput::Tick,
        };
        if sh.quit.load(Ordering::Relaxed) { return; }
        let conn = sh.active_conn.lock().unwrap().clone();
        let conn_id = conn.stable_id();
        if conn_id != last_conn_id {
            last_conn_id = conn_id;
            referee = rc_net::referee::PathReferee::new(rc_net::referee::initial_path_id(&conn));
        }
        if sh.reconnecting.load(Ordering::Relaxed) || conn.close_reason().is_some() {
            continue;
        }
        let prev_active = referee.active_path();
        let now = Instant::now();
        let decision = match input {
            RefereeInput::Delivery(mut snap) => {
                snap.control_ok = sh.last_heard.lock().unwrap().elapsed() < Duration::from_secs(2);
                referee.on_delivery(now, snap)
            }
            RefereeInput::Ack(epoch, ok) => {
                let decision = referee.on_nomination_ack(now, epoch, ok);
                if ok && (epoch == referee.active_epoch() || referee.trial_path().is_some_and(|(e, _)| e == epoch)) {
                    send_rx_event(&sh, rc_viewer::video_rx::RxEvent::PathEpoch(u64::from(epoch)));
                } else if !ok && referee.trial_path().is_none() {
                    log!("path_referee: host rejected non-trial nomination epoch={epoch}");
                }
                decision
            }
            RefereeInput::Tick => {
                let candidates = rc_net::referee::candidates_from_conn_with_route(
                    &conn,
                    &primary_relays,
                    |sa| net::egress_kind(sa) == rc_net::select::EgressKind::PhysicalOnLink,
                );
                let demanded_bps = sh.demanded_bps.load(Ordering::Relaxed);
                let active = !sh.paused.load(Ordering::Relaxed)
                    && !sh.waiting.load(Ordering::Relaxed)
                    && demanded_bps > 0;
                let demand = rc_net::referee::ActiveDemand { demanded_bps, active };
                referee.tick(now, &candidates, demand)
            }
        };
        apply_referee_decision(&sh, &conn, prev_active, decision).await;
    }
}

/// Moves the host's pointer to a few points and reports where it landed.
async fn run_probe(sh: &Shared) {
    let points = [(0.1, 0.1), (0.5, 0.5), (0.9, 0.2), (0.25, 0.85), (0.999, 0.999)];
    let mut worst: f64 = 0.0;
    for (fx, fy) in points {
        let (x, y) = ((fx * 65535.0) as u16, (fy * 65535.0) as u16);
        sh.probe.lock().unwrap().clear();
        let _ = sh.ctrl.send(Msg::Probe { x, y });
        let mut reply = None;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if let Some(p) = sh.probe.lock().unwrap().first().copied() {
                reply = Some(p);
                break;
            }
        }
        match reply {
            Some((rx, ry)) => {
                let ex = (rx as f64 - x as f64).abs() / 655.35;
                let ey = (ry as f64 - y as f64).abs() / 655.35;
                worst = worst.max(ex).max(ey);
                log!(
                    "probe ({fx:.3}, {fy:.3}) -> ({:.3}, {:.3}), error {ex:.2}% / {ey:.2}%",
                    rx as f64 / 65535.0,
                    ry as f64 / 65535.0
                );
            }
            None => log!("probe ({fx:.3}, {fy:.3}): no reply"),
        }
    }
    log!("probe worst error {worst:.2}% of the picture size");
}

/// Runs the lines of `--script` as they are appended (see `ViewArgs::script`).
pub(super) async fn script_loop(sh: &Shared, path: &std::path::Path) {
    let mut done = 0usize;
    while !sh.quit.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        let lines: Vec<&str> = text.split_inclusive('\n').filter(|l| l.ends_with('\n')).collect();
        for line in lines.iter().skip(done) {
            script_line(sh, line.trim()).await;
        }
        done = done.max(lines.len());
    }
}

/// `picture res auto|native|1440|1080|720`, `picture fps auto|N`, `picture mbps N`
/// (0 = 自动), `picture sharp on|off`: as a click in the 画面 menu.
fn picture_line(f: &[&str]) -> bool {
    use crate::quality::{self, Res};
    let res = match f.get(1).copied() {
        Some("auto") => Some(Res::Auto),
        Some("native") => Some(Res::Native),
        Some(v) => v.parse().ok().filter(|&v| v >= 240).map(Res::Short),
        None => None,
    };
    let num = f.get(1).and_then(|v| v.parse::<u16>().ok());
    match (f.first().copied(), res, num) {
        (Some("res"), Some(r), _) => quality::choose(|c| c.res = r),
        (Some("fps"), Some(Res::Auto), _) => quality::choose(|c| c.fps = 0),
        (Some("fps"), _, Some(n)) if n <= 255 => quality::choose(|c| c.fps = n as u8),
        (Some("mbps"), _, Some(n)) => quality::choose(|c| c.mbps = n),
        (Some("sharp"), _, _) if matches!(f.get(1).copied(), Some("on" | "off")) => {
            quality::choose(|c| c.sharp = f[1] == "on")
        }
        (Some("route"), _, _) if matches!(f.get(1).copied(), Some("auto" | "relay")) => {
            quality::choose(|c| c.relay_only = f[1] == "relay")
        }
        _ => return false,
    }
    true
}

async fn script_line(sh: &Shared, line: &str) {
    let f: Vec<&str> = line.split_whitespace().collect();
    let pos = |i: usize| f.get(i)?.parse::<f64>().ok().map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16);
    let pause = || tokio::time::sleep(Duration::from_millis(40));
    let ok = match f.first().copied() {
        Some(cmd @ ("move" | "click")) => match (pos(1), pos(2)) {
            (Some(x), Some(y)) => {
                let _ = sh.ctrl.send(Msg::MouseMove { x, y });
                if cmd == "click" {
                    pause().await;
                    let _ = sh.ctrl.send(Msg::MouseButton { button: 0, down: true });
                    pause().await;
                    let _ = sh.ctrl.send(Msg::MouseButton { button: 0, down: false });
                }
                true
            }
            _ => false,
        },
        Some("keys") => {
            let scans: Vec<u16> =
                f[1..].iter().filter_map(|s| u16::from_str_radix(s.trim_start_matches("0x"), 16).ok()).collect();
            for &scan in &scans {
                let _ = sh.ctrl.send(Msg::Key { scan, down: true });
                pause().await;
            }
            for &scan in scans.iter().rev() {
                let _ = sh.ctrl.send(Msg::Key { scan, down: false });
                pause().await;
            }
            !scans.is_empty()
        }
        Some("shot") if f.len() >= 2 => {
            // The rest of the line, so the path may contain spaces.
            *sh.shot.lock().unwrap() = Some(PathBuf::from(line["shot".len()..].trim()));
            true
        }
        Some("sas") => {
            let _ = sh.ctrl.send(Msg::ReleaseAll);
            let _ = sh.ctrl.send(Msg::SendSas);
            true
        }
        Some("monitor") => {
            use crate::keys::MonitorKey;
            let key = match f.get(1).copied() {
                Some("next") => Some(MonitorKey::Next),
                Some("prev") => Some(MonitorKey::Prev),
                Some(n) => n.parse::<u16>().ok().filter(|n| (1..=256).contains(n)).map(|n| MonitorKey::Pick((n - 1) as u8)),
                None => None,
            };
            if let Some(k) = key {
                window::pick_monitor(k);
            }
            key.is_some()
        }
        Some("probe") => {
            run_probe(sh).await;
            true
        }
        Some("picture") => picture_line(&f[1..]),
        Some("full") => {
            window::toggle_fullscreen();
            true
        }
        Some("privacy") => match f.get(1).copied() {
            Some("on") => {
                window::request_privacy_screen(true);
                true
            }
            Some("off") => {
                window::request_privacy_screen(false);
                true
            }
            Some("overlay") => {
                crate::quality::current().set_privacy_overlay(true);
                true
            }
            Some("physical") => {
                crate::quality::current().set_privacy_overlay(false);
                true
            }
            _ => false,
        },
        _ => false,
    };
    log!("script: {line}{}", if ok { "" } else { " (not understood)" });
}

#[cfg(test)]
mod tests {
    use super::*;
    use net::PathKind;

    #[test]
    fn delivered_rate_uses_actual_sample_duration() {
        assert_eq!(received_mbps(125_000, Duration::from_millis(500)), 2.0);
        assert_eq!(received_mbps(125_000, Duration::from_secs(2)), 0.5);
        assert_eq!(received_mbps(0, Duration::ZERO), 0.0);
    }

    #[test]
    fn paused_public_relay_without_frames_keeps_the_network_estimate() {
        let empty = percentile(&[], 50.0);
        let panel = stats_panel(
            false,
            true,
            Some((1920, 1080)),
            (0, 0.0, 0.0),
            (PathKind::Public, 375.2),
            [empty, 187.6, empty],
            empty,
            None,
            Some("检测到代理 TUN（Meta），可在代理软件设为直连或关闭 TUN"),
        );
        assert_eq!(panel.badge, "正在找直连…");
        assert!(panel.rows.iter().all(|(_, value)| !value.contains("NaN")));
        assert_eq!(panel.rows[0].1, "1920×1080 · 0 帧/秒 · 0.0 Mbps");
        assert_eq!(panel.rows[1].0, "会话线路");
        assert_eq!(panel.rows[1].1, "公共节点 · 往返 375 ms");
        assert_eq!(panel.rows[2].1, "—");
        assert_eq!(panel.rows[3].1, "— + 187.6 + — ms");
        assert_eq!(panel.rows[4].1, "—");
        assert_eq!(panel.rows[6], ("打开会话到首帧".to_string(), "等待首帧".to_string()));
        assert_eq!(
            panel.rows[7],
            ("网络提示".to_string(), "检测到代理 TUN（Meta），可在代理软件设为直连或关闭 TUN".to_string())
        );
    }

    #[test]
    fn no_pong_does_not_hide_valid_frame_latency() {
        let panel = stats_panel(
            true,
            false,
            Some((1280, 720)),
            (60, 8.1, 2.3),
            (PathKind::Relay, 20.0),
            [3.2, 10.0, 2.6],
            percentile(&[], 50.0),
            Some(FirstFrameMetrics {
                dial_ms: 820,
                conn_to_frame_ms: 980,
                viewer_total_ms: 1800,
                init_path: PathKind::Relay,
                init_rtt_ms: 120.0,
            }),
            None,
        );
        assert_eq!(panel.badge, "Relay · 20 ms");
        assert_eq!(panel.rows[0].1, "1280×720 · 60 fps · 8.1 Mbps");
        assert_eq!(panel.rows[1].0, "Session route");
        assert_eq!(panel.rows[2].1, "16 ms");
        assert_eq!(panel.rows[3].1, "3.2 + 10.0 + 2.6 ms");
        assert_eq!(panel.rows[4].1, "—");
        assert_eq!(panel.rows[5].1, "2.3%");
        assert_eq!(panel.rows[6], ("Session to first frame".to_string(), "1.8 s · initial Relay".to_string()));
    }

    #[test]
    fn missing_path_or_invalid_rtt_has_no_route_timing() {
        for (path, rtt, label) in [
            (PathKind::None, 0.0, "无通路"),
            (PathKind::None, 8.0, "无通路"),
            (PathKind::Direct, f64::NAN, "直连"),
            (PathKind::Relay, f64::INFINITY, "中转"),
        ] {
            let panel = stats_panel(
                false, false, None, (0, 0.0, 0.0), (path, rtt), [f64::NAN, 0.0, f64::NAN], 3.0, None, None,
            );
            assert_eq!(panel.rows[0].1, "— · 0 帧/秒 · 0.0 Mbps");
            assert_eq!(panel.badge, label);
            assert_eq!(panel.rows[1].1, label);
            assert_eq!(panel.rows[2].1, "—");
            assert_eq!(panel.rows[3].1, "— + — + — ms");
        }
    }

    #[test]
    fn missing_components_only_hide_their_own_value_and_total() {
        for (parts, expected) in [
            ([f64::INFINITY, 2.0, 3.0], "— + 2.0 + 3.0 ms"),
            ([1.0, f64::NAN, 3.0], "1.0 + — + 3.0 ms"),
            ([1.0, 2.0, f64::NEG_INFINITY], "1.0 + 2.0 + — ms"),
        ] {
            let panel = stats_panel(
                true, false, Some((800, 600)), (1, 1.0, 0.0), (PathKind::Direct, 4.0), parts, f64::INFINITY, None, None,
            );
            assert_eq!(panel.rows[2].1, "—");
            assert_eq!(panel.rows[3].1, expected);
            assert_eq!(panel.rows[4].1, "—");
        }
    }

    #[test]
    fn direct_frame_and_input_samples_with_short_rtt() {
        for (rtt, expected) in [(0.1, "<1 ms"), (0.9, "<1 ms"), (1.0, "1 ms"), (2.7, "3 ms")] {
            let panel = stats_panel(
                true, false, Some((800, 600)), (30, 2.0, 0.0), (PathKind::Direct, rtt), [1.0, 2.0, 3.0], 4.8, None, None,
            );
            assert_eq!(panel.badge, format!("Direct · {expected}"));
            assert_eq!(panel.rows[1].1, format!("Direct · RTT {expected}"));
            assert_eq!(panel.rows[2].1, "6 ms");
            assert_eq!(panel.rows[3].1, "1.0 + 2.0 + 3.0 ms");
            assert_eq!(panel.rows[4].1, "5 ms");
        }
    }

    #[test]
    fn first_frame_formats_subsecond_and_initial_path() {
        let sub = FirstFrameMetrics {
            dial_ms: 120,
            conn_to_frame_ms: 410,
            viewer_total_ms: 530,
            init_path: PathKind::Direct,
            init_rtt_ms: 2.0,
        };
        assert_eq!(format_first_frame(false, Some(sub)), "530 ms · 初连直连");
        assert_eq!(format_first_frame(true, Some(sub)), "530 ms · initial Direct");
    }
}
