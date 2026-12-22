use super::*;
use super::session::{privacy_rebind, rejoin_for_close};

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
            Some(reason) if privacy_rebind(&reason)
                || rejoin_for_close(&reason, sh.silent.load(Ordering::SeqCst), sh.rollback_exhausted()).is_some() => true,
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

// No last Stats/Info from a retiring reader can raise the replacement's
// demand or extend its control-health window.
struct RefereeHealth { last_heard: Instant, demand_bps: u64 }

pub(super) struct RefereeControl {
    ack: mpsc::UnboundedSender<(u32, bool)>,
    max_bps: u64,
    health: Arc<Mutex<RefereeHealth>>,
}

impl RefereeControl {
    pub(super) fn observe(&mut self, message: &Msg, now: Instant) {
        let mut health = self.health.lock().unwrap();
        health.last_heard = now;
        match message {
            Msg::Info { streaming, .. } => self.max_bps = u64::from(streaming.max_kbps) * 1000,
            Msg::Stats(s) => health.demand_bps = rc_net::referee::effective_demanded_bps(
                s.kbps, s.rate_kbps, s.skipped_pm, self.max_bps,
            ),
            Msg::PathEpochAck { epoch, ok } => { let _ = self.ack.send((*epoch, *ok)); }
            _ => {}
        }
    }
}

/// One channel pair per *connection attempt*, never per window. A late reader
/// cannot reach its replacement, even when both arbiters start at epoch 1.
pub(super) struct RefereeInbox {
    conn_id: usize,
    health: Arc<Mutex<RefereeHealth>>,
    ack: mpsc::UnboundedReceiver<(u32, bool)>,
    delivery: mpsc::UnboundedReceiver<rc_net::referee::DeliverySnapshot>,
    // Bind both sides of the async nomination to the same writer/video reader.
    ctrl: mpsc::UnboundedSender<Msg>,
    media: mpsc::UnboundedSender<rc_viewer::video_rx::RxEvent>,
    /// Set only when this connection's path referee exhausts rollback. The
    /// session loop reads the active connection's own flag, so a late old
    /// referee cannot request a reconnect for its replacement.
    rollback_exhausted: Arc<AtomicBool>,
}

impl RefereeInbox {
    pub(super) fn for_connection(
        conn_id: usize,
        ctrl: mpsc::UnboundedSender<Msg>,
        media: mpsc::UnboundedSender<rc_viewer::video_rx::RxEvent>,
    ) -> (RefereeControl, mpsc::UnboundedSender<rc_net::referee::DeliverySnapshot>, Self) {
        let (ack_tx, ack) = mpsc::unbounded_channel();
        let (delivery_tx, delivery) = mpsc::unbounded_channel();
        let health = Arc::new(Mutex::new(RefereeHealth { last_heard: Instant::now(), demand_bps: 0 }));
        let control = RefereeControl { ack: ack_tx, max_bps: 0, health: health.clone() };
        (control, delivery_tx, Self {
            conn_id,
            health,
            ack,
            delivery,
            ctrl,
            media,
            rollback_exhausted: Arc::new(AtomicBool::new(false)),
        })
    }

    pub(super) fn rollback_flag(&self) -> Arc<AtomicBool> {
        self.rollback_exhausted.clone()
    }

    fn active(&self, active_id: usize, reconnecting: bool) -> bool {
        self.conn_id == active_id && !reconnecting
    }

    fn nominate(&self, epoch: u32, path_id: u32) {
        let _ = self.media.send(rc_viewer::video_rx::RxEvent::ExpectPathEpoch(u64::from(epoch)));
        let _ = self.ctrl.send(Msg::PathEpoch { epoch, path_id });
    }

    fn acknowledge(&self, referee: &mut rc_net::referee::PathReferee, now: Instant, epoch: u32, ok: bool)
        -> rc_net::referee::RefereeDecision {
        let decision = referee.on_nomination_ack(now, epoch, ok);
        if ok && (epoch == referee.active_epoch() || referee.trial_path().is_some_and(|(e, _)| e == epoch)) {
            let _ = self.media.send(rc_viewer::video_rx::RxEvent::PathEpoch(u64::from(epoch)));
        } else if !ok && referee.trial_path().is_none() {
            log!("path_referee: host rejected non-trial nomination epoch={epoch}");
        }
        decision
    }
}

async fn apply_referee_decision(
    inbox: &RefereeInbox,
    ep: &Endpoint,
    conn: &Connection,
    prev_active: u32,
    mut decision: rc_net::referee::RefereeDecision,
    referee: &mut rc_net::referee::PathReferee,
) {
    use rc_net::referee::RefereeDecision;
    loop {
        match decision {
            RefereeDecision::Reconnect { reason } => {
                // Close alone is not a redial: mark this connection so its own
                // session loop turns the local close into Rejoin::Lost.
                inbox.rollback_exhausted.store(true, Ordering::Release);
                log!("path_referee: reconnect reason={reason}; path rollback exhausted");
                conn.close(0u32.into(), reason.as_bytes());
            }
            RefereeDecision::Keep => {}
            RefereeDecision::Failover { epoch, path_id, reason }
            | RefereeDecision::StartTrial { epoch, path_id, reason }
            | RefereeDecision::RollbackTrial { epoch, path_id, reason } => {
                let keep_backup = matches!(decision, RefereeDecision::StartTrial { .. })
                    .then(|| iroh::endpoint::PathId::from(prev_active));
                if !ep.apply_path_nomination(conn, iroh::endpoint::PathId::from(path_id), keep_backup).await {
                    // This target was not applied locally. Never send a request that can only
                    // switch the peer. Process a possible rollback in this same connection.
                    decision = referee.on_nomination_ack(Instant::now(), epoch, false);
                    continue;
                }
                // A reconnect can win while awaiting the endpoint. Both sends still go
                // only to the retired connection (or fail after its receivers drop).
                inbox.nominate(epoch, path_id);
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
        break;
    }
}

pub(super) async fn referee_loop(
    sh: Arc<Shared>,
    conn: Connection,
    ep: Endpoint,
    mut inbox: RefereeInbox,
    primary_relays: Vec<RelayUrl>,
) {
    enum RefereeInput {
        Delivery(rc_net::referee::DeliverySnapshot),
        Ack(u32, bool),
        Tick,
    }

    if inbox.conn_id != conn.stable_id() { return; }
    let mut referee = rc_net::referee::PathReferee::new(rc_net::referee::initial_path_id(&conn));
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.tick().await;
    loop {
        let input = tokio::select! {
            _ = conn.closed() => return,
            ev = inbox.delivery.recv() => match ev {
                Some(snap) => RefereeInput::Delivery(snap),
                None => return,
            },
            ev = inbox.ack.recv() => match ev {
                Some((epoch, ok)) => RefereeInput::Ack(epoch, ok),
                None => return,
            },
            _ = tick.tick() => RefereeInput::Tick,
        };
        if sh.quit.load(Ordering::Relaxed) { return; }
        let active_id = sh.active_conn.lock().unwrap().stable_id();
        if !inbox.active(active_id, sh.reconnecting.load(Ordering::Acquire)) || conn.close_reason().is_some() {
            return;
        }
        let prev_active = referee.active_path();
        let now = Instant::now();
        let decision = match input {
            RefereeInput::Delivery(mut snap) => {
                snap.control_ok = now.saturating_duration_since(inbox.health.lock().unwrap().last_heard) < Duration::from_secs(2);
                referee.on_delivery(now, snap)
            }
            RefereeInput::Ack(epoch, ok) => inbox.acknowledge(&mut referee, now, epoch, ok),
            RefereeInput::Tick => {
                let candidates = rc_net::referee::candidates_from_conn_with_route(
                    &conn,
                    &primary_relays,
                    |sa| net::egress_kind(sa) == rc_net::select::EgressKind::PhysicalOnLink,
                );
                let demanded_bps = inbox.health.lock().unwrap().demand_bps;
                let active = !sh.paused.load(Ordering::Relaxed)
                    && !sh.waiting.load(Ordering::Relaxed)
                    && demanded_bps > 0;
                let demand = rc_net::referee::ActiveDemand { demanded_bps, active };
                referee.tick(now, &candidates, demand)
            }
        };
        apply_referee_decision(&inbox, &ep, &conn, prev_active, decision, &mut referee).await;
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

    #[test]
    fn reconnect_isolates_delayed_ack_nack_delivery_and_in_flight_nomination() {
        use rc_net::referee::DeliverySnapshot;
        use rc_viewer::video_rx::RxEvent;
        let (old_ctrl, mut old_wire) = mpsc::unbounded_channel();
        let (old_media, mut old_video) = mpsc::unbounded_channel();
        let (mut old_ctl, old_delivery, old) = RefereeInbox::for_connection(11, old_ctrl, old_media);
        let (new_ctrl, mut new_wire) = mpsc::unbounded_channel();
        let (new_media, mut new_video) = mpsc::unbounded_channel();
        let (mut new_ctl, new_delivery, mut new) = RefereeInbox::for_connection(12, new_ctrl, new_media);
        let snap = DeliverySnapshot { path_epoch: 1, offered_bytes: 50, rx_bytes: 40, valid_frames: 4,
            offered_frames: 5, span: Duration::from_millis(500), control_ok: true };
        // The old sender races handoff: data enqueued before abort but read afterward.
        let handoff = new.health.lock().unwrap().last_heard;
        let later = handoff + Duration::from_secs(3);
        old_ctl.observe(&Msg::PathEpochAck { epoch: 1, ok: true }, later);
        old_ctl.observe(&Msg::PathEpochAck { epoch: 1, ok: false }, later);
        old_ctl.observe(&Msg::Stats(HostStats { kbps: 1000, rate_kbps: 1000, ..Default::default() }), later);
        assert_eq!(new.health.lock().unwrap().last_heard, handoff);
        assert_eq!(new.health.lock().unwrap().demand_bps, 0);
        assert!(old.health.lock().unwrap().demand_bps > 0);
        old_delivery.send(snap).unwrap();
        assert!(!old.active(12, false));
        assert!(!new.active(12, true));
        assert!(new.active(12, false));
        // An await that completed *after* the replacement became active can only
        // write the retired transport/video channels. Nothing can reach the new ones.
        old.nominate(1, 77);
        assert!(matches!(old_wire.try_recv(), Ok(Msg::PathEpoch { epoch: 1, path_id: 77 })));
        assert!(matches!(old_video.try_recv(), Ok(RxEvent::ExpectPathEpoch(1))));
        assert!(new.ack.try_recv().is_err() && new.delivery.try_recv().is_err());
        assert!(new_wire.try_recv().is_err() && new_video.try_recv().is_err());
        // A retired connection's rollback flag cannot mark its replacement.
        old.rollback_flag().store(true, Ordering::Release);
        assert!(old.rollback_flag().load(Ordering::Acquire));
        assert!(!new.rollback_flag().load(Ordering::Acquire));
        drop(old);
        assert!(old_ctl.ack.is_closed() && old_delivery.send(snap).is_err());
        // The new attempt can legitimately use the same epoch.
        new_ctl.observe(&Msg::PathEpochAck { epoch: 1, ok: true }, later);
        assert_eq!(new.health.lock().unwrap().last_heard, later);
        new_delivery.send(snap).unwrap();
        assert_eq!(new.ack.try_recv().unwrap(), (1, true));
        assert_eq!(new.delivery.try_recv().unwrap(), snap);
        new.nominate(1, 88);
        assert!(matches!(new_wire.try_recv(), Ok(Msg::PathEpoch { epoch: 1, path_id: 88 })));
        assert!(matches!(new_video.try_recv(), Ok(RxEvent::ExpectPathEpoch(1))));
    }

    #[test]
    fn current_connection_accepts_real_ack_but_not_nack_or_unmatched_epoch() {
        use rc_net::referee::{ActiveDemand, PathCandidate, PathReferee, PathTier, RefereeDecision};
        use rc_viewer::video_rx::RxEvent;
        for ok in [false, true] {
            let (ctrl, _wire) = mpsc::unbounded_channel();
            let (media, mut video) = mpsc::unbounded_channel();
            let (mut control, _delivery, mut inbox) = RefereeInbox::for_connection(22, ctrl, media);
            let mut referee = PathReferee::new(1);
            let now = Instant::now();
            let paths = [PathCandidate { id: 2, tier: PathTier::Direct, alive: true, verified: true,
                rtt: Duration::from_millis(5), route_group: Default::default() }];
            let nomination = referee.tick(now, &paths, ActiveDemand { demanded_bps: 0, active: false });
            assert!(matches!(nomination, RefereeDecision::Failover { epoch: 1, path_id: 2, .. }));
            // An unmatched positive ACK is not allowed to open the media epoch.
            inbox.acknowledge(&mut referee, now, 7, true);
            assert!(video.try_recv().is_err());
            control.observe(&Msg::PathEpochAck { epoch: 1, ok }, now);
            let (epoch, ok) = inbox.ack.try_recv().unwrap();
            inbox.acknowledge(&mut referee, now, epoch, ok);
            if ok {
                assert_eq!((referee.active_path(), referee.active_epoch()), (2, 1));
                assert!(matches!(video.try_recv(), Ok(RxEvent::PathEpoch(1))));
            } else {
                assert_eq!((referee.active_path(), referee.active_epoch()), (1, 0));
                assert!(video.try_recv().is_err());
            }
        }
    }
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
