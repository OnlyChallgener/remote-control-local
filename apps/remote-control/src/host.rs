//! The host side of a desktop session: streams one display (the primary,
//! until the viewer picks another) and applies the viewer's input. Who may
//! start a session is decided before, by the node (`node::admit`).

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use clap::Args;
use iroh::{
    EndpointId,
    endpoint::{Connection, RecvStream, SendStream},
};
use tokio::sync::mpsc;

use crate::{
    audio::agent::AudioHost,
    clipsync::ClipSync,
    cursor,
    encode::EncOptions,
    inject::Injector,
    log,
    mf::Codec,
    net,
    pipeline::{self, PipeConfig, PipeShared},
    proto::{
        CAN_HEVC, CAN_HEVC444, HINT_ELEVATED, HINT_NO_DISPLAY, HINT_NONE, HINT_RDP, Msg, Quality,
        VdisplayHello, VdisplaySpec, read_msg,
    },
    vdisplay::{DisplayKind, VirtualDisplayManager},
    video_tx::VideoTx,
};

#[cfg(windows)]
use crate::{
    proto::{VDRIVER_FAILED, VDRIVER_INSTALLED, VDRIVER_INSTALLING, VDRIVER_NOT_INSTALLED},
    vdisplay::DriverState,
};

#[derive(Args)]
pub struct HostArgs {
    /// Device id that may control this computer without asking (repeatable,
    /// for tests): put in the device list as "my computer".
    #[arg(long)]
    pub allow: Vec<EndpointId>,
    /// Highest frame rate to send; the viewer chooses below it (and below the
    /// display's refresh rate).
    #[arg(long, default_value_t = 240)]
    fps: u32,
    /// Highest video bitrate in Mbit/s; default: what the viewer chose.
    #[arg(long)]
    mbps: Option<f64>,
    /// Scale the picture down to this width before encoding (0 = native).
    #[arg(long, default_value_t = 0)]
    max_width: u32,
    /// Encoder quality-versus-speed, 0 (fastest) to 100 (best picture).
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=100))]
    speed: Option<u32>,
    /// Encoder rate buffer, in frames' worth of bits (smaller = steadier frame
    /// sizes); default 0.75 on Intel Quick Sync, 1 elsewhere. Intel's encoders
    /// die in sessions at 0.5 (P1-2).
    #[arg(long)]
    vbv: Option<f64>,
    /// `auto`: HEVC when this computer has a usable hardware HEVC encoder (not
    /// Intel's yet) and the viewer can decode it, else H.264.
    #[arg(long, default_value = "auto", value_parser = ["auto", "h264"])]
    codec: String,
    /// Leave out the desktop-streaming hints to the encoder (for comparison).
    #[arg(long)]
    no_hints: bool,
    /// Device key file (default: device.key in the current user's app data directory).
    #[arg(long)]
    pub key: Option<PathBuf>,
    /// Do not answer LAN discovery (other lobbies on the network will not list this computer).
    #[arg(long)]
    pub no_lan: bool,
}

impl HostArgs {
    /// The defaults of `remote-control host` (for the lobby).
    pub fn defaults() -> HostArgs {
        #[derive(clap::Parser)]
        struct P {
            #[command(flatten)]
            a: HostArgs,
        }
        <P as clap::Parser>::parse_from(["host"]).a
    }

    /// The node's options.
    pub fn node_options(&self, service: bool) -> crate::node::Options {
        crate::node::Options {
            key: self.key.clone().unwrap_or_else(net::default_key_path),
            service,
            allow: self.allow.clone(),
            lan: !self.no_lan,
            pipe: self.pipe_config(),
            manage_vdisplays: !cfg!(test),
        }
    }

    pub fn pipe_config(&self) -> PipeConfig {
        PipeConfig {
            max_fps: self.fps.clamp(1, 240),
            max_bps: self.mbps.map(|m| (m.clamp(1.0, 1000.0) * 1e6) as u32),
            max_width: self.max_width,
            enc: EncOptions {
                codec: Codec::H264,
                speed: self.speed,
                vbv_frames: self.vbv.map(|v| v.clamp(0.25, 120.0)),
                layers_hint: !self.no_hints,
                scenario_hint: !self.no_hints,
                yuv444: false,
                allow_untrusted_hevc: false,
            },
            hevc: self.codec == "auto",
            viewer444: false,
        }
    }
}

use crate::sessions::{SESSIONS, Window};
pub use crate::sessions::{close_sessions, session_count, track};

pub(crate) fn peer_has_desktop(peer: &str) -> bool { SESSIONS.lock().unwrap().contains_window(peer, false) }
pub(crate) fn any_desktop_active() -> bool {
    SESSIONS.lock().unwrap().entries.iter().any(|e| e.desktop.as_ref().is_some_and(|(_, w)| *w != Window::Scoped))
}
pub(crate) fn peer_has_primary(peer: &str) -> bool { SESSIONS.lock().unwrap().contains_window(peer, true) }
pub(crate) fn unique_primary(peer: &str, sid: usize) -> bool { SESSIONS.lock().unwrap().has_unique_primary(peer, sid) }

// Only detached sessions are drained when privacy starts or when the virtual
// display they are currently streaming is closed. The parent connection stays up.
pub(crate) struct DetachedEntry {
    private: bool,
    revoke_before_display_write: bool,
    target: String,
    conn: Connection,
    sh: Arc<PipeShared>,
    wtx: mpsc::UnboundedSender<Msg>,
}

fn close_detached(conn: &Connection) {
    conn.close(crate::proto::CLOSE_DISPLAY_UNAVAILABLE.into(), b"detached display unavailable");
}

struct DetachedLease(usize);

impl DetachedLease {
    fn register(
        conn: &Connection,
        privacy: &crate::privacy::PrivacyController,
        peer: &str, target: &str, grant: Option<&str>,
        sh: Arc<PipeShared>,
        wtx: mpsc::UnboundedSender<Msg>,
    ) -> Result<Self> {
        if conn.close_reason().is_some() { return Err(crate::monitors::DisplayUnavailable.into()); }
        privacy.admit_detached(peer, target, grant, |private| {
            Self::insert(conn, peer, target, private, sh.clone(), wtx.clone());
        })?;
        Ok(Self(conn.stable_id()))
    }

    fn insert(conn: &Connection, owner: &str, target: &str, private: Option<(&str, bool)>,
        sh: Arc<PipeShared>, wtx: mpsc::UnboundedSender<Msg>) {
        if let Some((primary, guarded)) = private {
            sh.monitors.protect_sibling(target, primary, owner, guarded);
        }
        let mut registry = SESSIONS.lock().unwrap();
        // Admission registers this detached generation; only its own handler removes it.
        let e = registry.entries.iter_mut().find(|e| e.conn.stable_id() == conn.stable_id())
            .expect("admitted detached connection");
        e.lease = Some(DetachedEntry {
            private: private.is_some(), revoke_before_display_write: private.is_some_and(|(_, g)| g),
            target: target.to_owned(), conn: conn.clone(), sh, wtx,
        });
    }
}

impl Drop for DetachedLease {
    fn drop(&mut self) {
        if let Some(e) = SESSIONS.lock().unwrap().entries.iter_mut().find(|e| e.conn.stable_id() == self.0) {
            e.lease = None;
        }
    }
}

pub(crate) const POPOUT_REBIND: &[u8] = b"privacy display rebind";
pub(crate) const POPOUT_LAYOUT_BUSY: &[u8] = b"privacy display layout pending";
pub(crate) const POPOUT_CAPTURE_UNAVAILABLE: &[u8] = b"private display capture unavailable";
pub(crate) const POPOUT_CAPTURE_INTERRUPTED: &[u8] = b"private display capture interrupted";

fn close_detached_for_privacy(keep_primary: usize) {
    for e in &SESSIONS.lock().unwrap().entries {
        if e.conn.stable_id() != keep_primary && e.desktop.as_ref().is_some_and(|(_, w)| *w == Window::Primary) {
            e.conn.close(crate::proto::CLOSE_DISPLAY_UNAVAILABLE.into(), b"another primary enabled privacy");
        }
    }
    close_matching_private_popouts(|_| true, net::CLOSE_PRIVACY_REBIND, POPOUT_REBIND);
}

pub(crate) fn rebind_private_popout_for_display(id: &str) {
    close_matching_private_popouts(|entry| entry.private && entry.target.eq_ignore_ascii_case(id), net::CLOSE_PRIVACY_REBIND, POPOUT_REBIND);
}

pub(crate) fn rebind_private_popouts() {
    close_matching_private_popouts(|entry| entry.private, net::CLOSE_PRIVACY_REBIND, POPOUT_REBIND);
}

/// Display recovery can invalidate every desktop capture source, including
/// another primary already starting. Keep unrelated terminal/file services up.
pub(crate) fn stop_desktops_for_recovery() {
    for e in &SESSIONS.lock().unwrap().entries {
        if e.desktop.as_ref().is_some_and(|(_, w)| *w != Window::Scoped) {
            e.conn.close(crate::proto::CLOSE_DISPLAY_UNAVAILABLE.into(), b"privacy display unavailable");
        }
    }
    close_private_popouts();
}

pub(crate) fn update_private_witness(owner: &str, old: &str, new_id: &str) {
    let pipes: Vec<_> = SESSIONS.lock().unwrap().entries.iter().filter_map(|e| e.lease.as_ref())
        .filter(|e| e.private).map(|e| e.sh.clone()).collect();
    for sh in pipes { sh.monitors.update_private_witness(owner, old, new_id); }
}

pub(crate) fn private_popout_uses(id: &str) -> bool {
    SESSIONS.lock().unwrap().entries.iter().filter_map(|e| e.lease.as_ref()).any(|e|
        e.private && e.target.eq_ignore_ascii_case(id) && e.conn.close_reason().is_none())
}

pub(crate) fn close_private_popouts() {
    close_matching_private_popouts(|entry| entry.private, crate::proto::CLOSE_DISPLAY_UNAVAILABLE, b"detached display unavailable");
}

// Called under the virtual display manager's mutation lock, before the first
// driver write. Closing QUIC synchronously also stops already queued sends.
pub(crate) fn before_display_driver_write() {
    close_matching_private_popouts(|entry| entry.revoke_before_display_write, net::CLOSE_PRIVACY_REBIND, POPOUT_REBIND);
}

fn close_matching_private_popouts(matches: impl Fn(&DetachedEntry) -> bool, code: u32, reason: &'static [u8]) {
    let mut r = SESSIONS.lock().unwrap();
    let crate::sessions::SessionRegistry { entries, taken_over, .. } = &mut *r;
    for e in entries {
        if !e.lease.as_ref().is_some_and(&matches) { continue; }
        let entry = e.lease.take().unwrap();
        entry.sh.stop.store(true, Ordering::Release);
        entry.sh.notify_wake();
        if taken_over.contains(&e.conn.stable_id()) {
            e.conn.close(net::CLOSE_TAKEN_OVER.into(), crate::sessions::TAKEN_OVER_REASON);
        } else {
            e.conn.close(code.into(), reason);
        }
    }
}

#[cfg(test)]
pub(crate) mod private_fixture {
    use super::*;
    pub struct Primary(usize, String);
    impl Primary {
        pub fn new(conn: &Connection, peer: &str) -> Self {
            SESSIONS.lock().unwrap().register(conn, 0, peer, Window::Primary);
            Self(conn.stable_id(), peer.to_owned())
        }
    }
    impl Drop for Primary {
        fn drop(&mut self) { SESSIONS.lock().unwrap().unregister(self.0, &self.1); }
    }
    pub fn scoped_child(conn: &Connection, owner: &str, id: &str, private: Option<(&str, bool)>, sh: Arc<PipeShared>) -> Primary {
        SESSIONS.lock().unwrap().register(conn, 0, owner, Window::Scoped);
        DetachedLease::insert(conn, owner, id, private, sh, mpsc::unbounded_channel().0);
        Primary(conn.stable_id(), owner.to_owned())
    }
}

/// Immediately closes any detached session currently viewing `closed_id` so the
/// detached window exits at once instead of waiting for IddCx teardown or polling.
pub(crate) fn close_detached_for_display(closed_id: &str) {
    let entries: Vec<_> = SESSIONS.lock().unwrap().entries.iter().filter_map(|e| e.lease.as_ref())
        .filter(|e| !e.private || e.target.eq_ignore_ascii_case(closed_id))
        .map(|e| (e.conn.clone(), e.sh.clone(), e.private)).collect();
    for (conn, sh, private) in entries {
        if !private && !sh.monitors.active_id().is_some_and(|id| id.eq_ignore_ascii_case(closed_id)) { continue; }
        sh.stop.store(true, Ordering::Relaxed);
        sh.notify_wake();
        close_detached(&conn);
    }
}

fn during_private_display_change<T>(conn: &Connection, sh: &PipeShared, privacy: &crate::privacy::PrivacyController,
    vd: Option<&VirtualDisplayManager>, change: impl FnOnce() -> T) -> T {
    let blocked = (privacy.is_active() && sh.monitors.requires_exact_output() && sh.output.block())
        .then(|| sh.output.generation());
    let result = change();
    if let Some(blocked) = blocked {
        let live = crate::monitors::observe_now(&sh.monitors);
        let verified = sh.monitors.active_id().is_some_and(|id|
            crate::monitors::private_index(&live, &id).is_ok_and(|i|
                crate::monitors::confirm_private_source(vd, &id, &live[i].name).is_ok()));
        if !sh.output.resume_verified(blocked, verified) {
            log!("privacy: exact target not confirmed after display change; stopping the session");
            conn.close(crate::proto::CLOSE_DISPLAY_UNAVAILABLE.into(), b"privacy screen unavailable");
        }
        sh.notify_wake();
        sh.wake_win_watch();
    }
    result
}

fn notify_detached_monitors_changed() {
    let entries: Vec<(Arc<PipeShared>, mpsc::UnboundedSender<Msg>)> = SESSIONS.lock().unwrap().entries.iter().filter_map(|e| e.lease.as_ref())
        .map(|e| (e.sh.clone(), e.wtx.clone()))
        .collect();
    for (sh, wtx) in entries {
        let _ = wtx.send(crate::monitors::refresh_after_change(&sh.monitors));
        sh.notify_wake();
    }
}

pub async fn untrack(conn: &Connection, privacy: &crate::privacy::PrivacyController) {
    if crate::sessions::remove(conn) { restore_idle_dpi(privacy.clone()).await; }
}

async fn restore_idle_dpi(privacy: crate::privacy::PrivacyController) {
    if let Err(e) = tokio::task::spawn_blocking(move || privacy.restore_dpi_if_idle()).await {
        log!("dpi: restore task failed: {e}");
    }
}

// Keep admission, revocation and the last-session restore ordered with the actual OS write.
pub(crate) fn with_dpi_session(sid: Option<usize>, f: impl FnOnce() -> Result<()>) -> Result<()> {
    let sessions = SESSIONS.lock().unwrap();
    let allowed = match sid {
        Some(id) => sessions.entries.iter().any(|e| e.conn.stable_id() == id && e.conn.close_reason().is_none()),
        None => sessions.count() == 0,
    };
    if allowed { f()?; }
    Ok(())
}

/// The viewer's first message, read by the core before admitting it.
pub struct Hello {
    pub private_grant: Option<String>,
    pub caps: u8,
    pub quality: Quality,
    pub vdisplay: VdisplayHello,
    pub restore_vdisplays: Vec<VdisplaySpec>,
}

#[cfg(windows)]
fn driver_status_msg(state: DriverState) -> Msg {
    match state {
        DriverState::NotInstalled => Msg::VirtualDisplayDriverStatus { status: VDRIVER_NOT_INSTALLED, error: String::new() },
        DriverState::Installing => Msg::VirtualDisplayDriverStatus { status: VDRIVER_INSTALLING, error: String::new() },
        DriverState::Installed => Msg::VirtualDisplayDriverStatus { status: VDRIVER_INSTALLED, error: String::new() },
        DriverState::Failed(error) => Msg::VirtualDisplayDriverStatus { status: VDRIVER_FAILED, error },
    }
}

/// Register once under the node's admission lock, before any async setup.
pub(crate) fn register_desktop(conn: &Connection, hello: &Hello, peer_id: &str, slot: usize) {
    let window = if hello.private_grant.is_some() { Window::Scoped }
        else if hello.caps & crate::proto::CAN_DETACHED_DISPLAY != 0 { Window::Detached }
        else { Window::Primary };
    SESSIONS.lock().unwrap().register(conn, slot, peer_id, window);
}

/// Streams to an admitted viewer until either side ends the session.
/// `service`: this is the service's helper (files are read as the console user).
#[allow(clippy::too_many_arguments)]
pub async fn session(
    ep: iroh::Endpoint,
    conn: Connection,
    send: SendStream,
    mut recv: RecvStream,
    hello: Hello,
    cfg: PipeConfig,
    service: bool,
    peer_id: String,
    peer_name: String,
    vdisplay: Option<VirtualDisplayManager>,
    privacy: crate::privacy::PrivacyController,
    allow_privacy: bool,
    #[cfg(windows)] startup: pipeline::StartupTiming,
) -> Result<()> {
    let id = conn.stable_id();
    let private_child = hello.private_grant.is_some();
    let mut disconnect_grace = crate::privacy::RECONNECT_GRACE;
    let mut cancelled_prepare = None;
    let r = stream(
        &ep,
        &conn,
        send,
        &mut recv,
        hello,
        cfg,
        service,
        peer_id.clone(),
        peer_name,
        vdisplay.clone(),
        privacy.clone(),
        allow_privacy,
        &mut disconnect_grace,
        &mut cancelled_prepare,
        #[cfg(windows)] startup,
    )
    .await;
    let (idle, taken_over, disconnect) = {
        let mut r = SESSIONS.lock().unwrap();
        let disconnect = r.unregister(id, &peer_id);
        (r.count() == 0, r.taken_over.remove(&id), disconnect)
    };
    privacy.clear_pending_for_session(&peer_id, id as u64);
    if idle && !taken_over && cancelled_prepare.is_none() {
        restore_idle_dpi(privacy.clone()).await;
    }
    if private_child { return r; }
    let deferred = cancelled_prepare.is_some();
    let cleanup = move || {
        if taken_over { return; }
        if idle && deferred { privacy.restore_dpi_if_idle(); }
        let Some(lock_on_disconnect) = disconnect else { return };
        if peer_has_desktop(&peer_id) { return; }
        if privacy.is_active() {
            privacy.on_peer_disconnected(&peer_id, disconnect_grace);
        } else if allow_privacy && lock_on_disconnect {
            privacy.lock_on_disconnect(&peer_id, disconnect_grace);
        }
        if let Some(vd) = &vdisplay {
            let protected: Vec<String> = privacy.protected_display().into_iter().collect();
            vd.on_peer_disconnected(&peer_id, &protected);
        }
    };
    if let Some(task) = cancelled_prepare {
        // A running prepare can still cancel disconnect grace. Drain it before cleanup,
        // but never hold the hosting slot waiting for it or the same DPI operation lock.
        tokio::spawn(async move {
            match task.await {
                Ok(Err(e)) => log!("privacy: cancelled preparation failed: {e:#}"),
                Err(e) if !e.is_cancelled() => log!("privacy: preparation task failed: {e}"),
                _ => {}
            }
            if let Err(e) = tokio::task::spawn_blocking(cleanup).await {
                log!("privacy: disconnect cleanup failed: {e}");
            }
        });
    } else {
        cleanup();
    }
    r
}

/// Whether the remote viewer intentionally closed the session (closing the
/// viewer window or tapping Disconnect) rather than dropping due to a network
/// outage, route switch, or retry.
fn is_clean_viewer_close(reason: Option<&iroh::endpoint::ConnectionError>) -> bool {
    matches!(
        reason,
        Some(iroh::endpoint::ConnectionError::ApplicationClosed(ac))
            if ac.error_code.into_inner() == u64::from(net::CLOSE_USER_EXIT)
    )
}

/// How long privacy screen should wait before locking & restoring physical
/// displays after a session ends.
fn disconnect_grace_for(reason: Option<&iroh::endpoint::ConnectionError>) -> Duration {
    if is_clean_viewer_close(reason) || matches!(reason, Some(iroh::endpoint::ConnectionError::LocallyClosed)) {
        Duration::ZERO
    } else if matches!(reason, Some(iroh::endpoint::ConnectionError::TimedOut)) {
        crate::privacy::TIMEOUT_RECONNECT_GRACE
    } else {
        crate::privacy::RECONNECT_GRACE
    }
}

// Automatic privacy owns its temporary output. Never pre-create an ordinary Auto
// display for it; a remembered first slot instead belongs to the controller.
fn headless_target(hello: &VdisplayHello, first: Option<VdisplaySpec>) -> Option<(DisplayKind, VdisplaySpec)> {
    if let Some(spec) = first { return Some((DisplayKind::Temporary, spec)); }
    if hello.auto_privacy { return None; }
    match hello.auto_mode {
        1 => Some((DisplayKind::Auto, hello.auto_spec)),
        2 => Some((DisplayKind::Auto, hello.saved_spec)),
        _ => None,
    }
}

/// Do not start any desktop or thumbnail producer until the selected virtual output is
/// visible to the capture backend and no physical output is attached to the desktop.
fn private_target_ready(target: Option<&str>, monitors: &[crate::proto::MonitorDesc]) -> bool {
    target.is_some_and(|id| crate::monitors::private_index(monitors, id).is_ok())
}

async fn refuse_private_start(conn: &Connection, send: &mut SendStream, reason: String, allowed: bool, restricted: bool, physical: bool) -> Result<()> {
    refuse_private_start_with_reason(conn, send, reason, allowed, restricted, physical, crate::proto::CLOSE_DISPLAY_UNAVAILABLE, b"privacy screen unavailable").await
}

async fn refuse_private_start_with_reason(conn: &Connection, send: &mut SendStream, reason: String,
    allowed: bool, restricted: bool, physical: bool, code: u32, close_reason: &'static [u8]) -> Result<()> {
    log!("privacy: refusing session before capture: {reason}");
    let msg = Msg::PrivacyScreenState { on: restricted, error: reason.clone(), allowed, physical };
    // An immediate QUIC close can discard the detailed control message. Finish the
    // stream and give the peer a bounded chance to ACK it before the terminal close.
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        send.write_all(&msg.encode()).await?;
        send.finish()?;
        let _ = send.stopped().await?;
        Ok::<(), anyhow::Error>(())
    }).await;
    conn.close(code.into(), close_reason);
    anyhow::bail!("{reason}")
}

/// Own every OS thread as soon as it starts. A later spawn error (or a
/// cancelled setup future) must not leave the capture and its power lease alive.
struct StreamWorkers {
    shared: Arc<PipeShared>,
    handles: Vec<std::thread::JoinHandle<()>>,
}

impl StreamWorkers {
    fn new(shared: Arc<PipeShared>) -> Self {
        Self { shared, handles: Vec::with_capacity(3) }
    }

    fn spawn(&mut self, name: &str, job: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        self.handles.push(std::thread::Builder::new().name(name.into()).spawn(job)?);
        Ok(())
    }

    fn signal_stop(&self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.wake_win_watch();
        self.shared.notify_wake();
    }

    fn join(&mut self) {
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for StreamWorkers {
    fn drop(&mut self) {
        if !self.handles.is_empty() {
            self.signal_stop();
            self.join();
        }
    }
}

// An empty list, a failed enumeration and a pending display are different
// outcomes of ONE probe. Only the last warrants an automatic wake request.
#[cfg(target_os = "macos")]
fn mac_private_preflight(
    mut observe: impl FnMut() -> Result<Vec<crate::proto::MonitorDesc>>,
    enabled: impl Fn() -> bool,
    closed: impl Fn() -> bool,
    wake: impl Fn(Duration),
    now: impl Fn() -> Instant,
    mut wait: impl FnMut(Duration),
) -> Vec<crate::proto::MonitorDesc> {
    let mut deadline = None;
    let cancelled = |end: Option<Instant>| closed() || end.is_some_and(|t| !enabled() || now() >= t);
    while !cancelled(deadline) {
        let snapshot = observe();
        if cancelled(deadline) { break; }
        match snapshot {
            Ok(list) => return list,
            Err(e) if e.is::<crate::monitors::DisplayPending>() => {
                if !enabled() { break; }
                let until = *deadline.get_or_insert_with(|| {
                    let until = now() + Duration::from_secs(4);
                    wake(Duration::from_secs(10));
                    until
                });
                wait(until.saturating_duration_since(now()).min(Duration::from_millis(200)));
            }
            Err(e) => {
                log!("privacy: macOS display preflight failed: {e:#}");
                break;
            }
        }
    }
    Vec::new()
}

#[allow(clippy::too_many_arguments)]
async fn stream(
    ep: &iroh::Endpoint,
    conn: &Connection,
    mut send: SendStream,
    recv: &mut RecvStream,
    hello: Hello,
    cfg: PipeConfig,
    service: bool,
    peer_id: String,
    peer_name: String,
    vdisplay: Option<VirtualDisplayManager>,
    privacy: crate::privacy::PrivacyController,
    allow_privacy: bool,
    disconnect_grace: &mut Duration,
    cancelled_prepare: &mut Option<tokio::task::JoinHandle<Result<bool>>>,
    #[cfg(windows)] mut startup: pipeline::StartupTiming,
) -> Result<()> {
    if conn.close_reason().is_some() { anyhow::bail!("desktop session closed before setup"); }
    // The session is already authenticated. A detached role only removes
    // device-wide services; it never grants admission or elevates permissions.
    let shared_services = hello.caps & crate::proto::CAN_DETACHED_DISPLAY == 0;
    let hevc = cfg.hevc && hello.caps & CAN_HEVC != 0;
    let cfg = PipeConfig { hevc, viewer444: hevc && hello.caps & CAN_HEVC444 != 0, ..cfg };
    let vdisp_hello = hello.vdisplay;
    let private_grant = hello.private_grant.as_deref();
    let read_only = vdisp_hello.read_only;
    let allow_privacy = shared_services && allow_privacy && !read_only;
    let can_unlock = cfg!(windows) && service && allow_privacy;
    let sh = Arc::new(PipeShared {
        #[cfg(windows)]
        read_only,
        #[cfg(windows)]
        privacy: Some(privacy.clone()),
        #[cfg(windows)]
        allow_privacy,
        monitors: if shared_services {
            Default::default()
        } else {
            crate::monitors::Selection::detached(vdisp_hello.last_display_id.clone())
        },
        ..Default::default()
    });
    let (wtx, mut wrx) = mpsc::unbounded_channel::<Msg>();
    let _lease = if !shared_services {
        // CCD can block inside the display driver. Keep it off Tokio's network workers.
        let (child, p, peer, target, grant, sh, wtx) = (conn.clone(), privacy.clone(), peer_id.clone(),
            vdisp_hello.last_display_id.clone(), private_grant.map(str::to_owned), sh.clone(), wtx.clone());
        match tokio::task::spawn_blocking(move ||
            DetachedLease::register(&child, &p, &peer, &target, grant.as_deref(), sh, wtx)).await? {
            Ok(lease) => Some(lease),
            Err(e) => { close_detached(conn); return Err(e); }
        }
    } else { None };
    *sh.quality.lock().unwrap() = hello.quality;
    let active_for_peer = if shared_services && (allow_privacy || privacy.is_active()) {
        let (p, peer) = (privacy.clone(), peer_id.clone());
        let mut task = tokio::task::spawn_blocking(move || p.prepare_primary(&peer, allow_privacy));
        let prepared = tokio::select! {
            biased;
            reason = conn.closed() => {
                task.abort();
                *cancelled_prepare = Some(task);
                *disconnect_grace = disconnect_grace_for(Some(&reason));
                return Ok(());
            }
            result = &mut task => result,
        };
        match prepared {
            Ok(Ok(active)) => active,
            Ok(Err(e)) => return refuse_private_start(conn, &mut send, format!("{e:#}"), allow_privacy, true, privacy.is_physical_active()).await,
            Err(e) => return refuse_private_start(conn, &mut send, format!("internal error: {e}"), allow_privacy, true, privacy.is_physical_active()).await,
        }
    } else {
        if !shared_services && private_grant.is_none() && !privacy.is_active() { privacy.on_peer_connected(&peer_id); }
        false
    };
    crate::monitors::set_vdisplay_manager(&sh.monitors, vdisplay.clone());
    if private_grant.is_none() && let Some(vd) = &vdisplay {
        vd.on_peer_connected(&peer_id);
    }
    // Read-only and detached clients may echo the saved preference; neither can enable it.
    let auto_privacy = shared_services && !read_only && vdisp_hello.auto_privacy;
    if auto_privacy && !allow_privacy {
        let reason = crate::i18n::tr("仅免确认设备可自动开启隐私屏", "Only auto-accept devices can start a private session").into();
        return refuse_private_start(conn, &mut send, reason, allow_privacy, privacy.is_active(), privacy.is_physical_active()).await;
    }
    let mut privacy_notice = String::new();
    let try_auto_privacy = auto_privacy;
    let tentative_private = try_auto_privacy || active_for_peer || private_grant.is_some();
    let preferred_spec = crate::privacy::preferred_spec(&vdisp_hello);

    #[cfg(windows)]
    let pre_normal_primary = shared_services && !tentative_private;
    let (rdp_active, pre_snapshot) = {
        #[cfg(windows)]
        let vd = vdisplay.clone();
        let probe = tokio::task::spawn_blocking(move || {
            let rdp = crate::desktop::active_rdp_session();
            #[cfg(windows)]
            let snap = if pre_normal_primary {
                match crate::monitors::DisplaySnapshot::read(vd.as_ref()) {
                    Ok(s) => Some(s),
                    Err(e) => { log!("initial desktop selection pending: {e:#}"); None }
                }
            } else {
                None
            };
            #[cfg(not(windows))]
            let snap: Option<()> = None;
            (rdp, snap)
        });
        tokio::select! {
            biased;
            reason = conn.closed() => {
                *disconnect_grace = disconnect_grace_for(Some(&reason));
                return Ok(());
            }
            result = probe => result?,
        }
    };
    #[cfg(windows)]
    let mut first_snapshot = pre_snapshot;
    #[cfg(not(windows))]
    let _ = pre_snapshot;
    if rdp_active {
        log!("vdisplay: active Windows RDP session detected; skipping auto virtual display creation");
    }

    #[cfg(windows)]
    let physical = first_snapshot.as_ref().is_some_and(|s| s.selects_physical(&vdisp_hello.last_display_id));
    #[cfg(not(windows))]
    let physical = false;

    let supports_vdisplay_memory = cfg!(windows) && allow_privacy && hello.caps & crate::proto::CAN_VDISPLAY_MEMORY != 0;
    let want_vdisplay_restore = supports_vdisplay_memory
        && !rdp_active
        && !hello.restore_vdisplays.is_empty()
        && vdisplay.is_some();

    let first = want_vdisplay_restore.then(|| hello.restore_vdisplays[0]);
    let headless_restore = (allow_privacy && !rdp_active && !active_for_peer && !physical)
        .then(|| headless_target(&vdisp_hello, first))
        .flatten();
    #[cfg(target_os = "macos")]
    let driver_ready = false;
    #[cfg(windows)]
    let init_driver_state = match &vdisplay {
        Some(_) if headless_restore.is_none() => None,
        Some(vd) => {
            let vd = vd.clone();
            Some(tokio::task::spawn_blocking(move || vd.driver_state(true)).await?)
        }
        None => Some(DriverState::NotInstalled),
    };
    #[cfg(windows)]
    let driver_ready = init_driver_state == Some(DriverState::Installed);
    let first_restored = if driver_ready
        && let Some((kind, spec)) = headless_restore
        && let Some(vd) = vdisplay.clone()
    {
        let (cid, pname, selection, connection) =
            (peer_id.clone(), peer_name.clone(), sh.clone(), conn.clone());
        let prepared = tokio::task::spawn_blocking(move || -> Result<_> {
            if !crate::privacy::confirmed_headless(Some(&vd))? { return Ok(None); }
            if kind == DisplayKind::Temporary {
                let out = vd.restore_remote_displays(&cid, &pname, &[spec], || connection.close_reason().is_some());
                if let Some(err) = out.error { log!("vdisplay: first remembered display: {err}"); }
                return Ok(out.snapshot.into_iter().find(|e| e.saved_index == Some(0)).map(|e| e.id));
            }
            if crate::monitors::observe_now(&selection.monitors).iter().any(|m| m.is_virtual) { return Ok(None); }
            Ok(Some(vd.add_remote(&cid, &pname, kind,
                spec.width, spec.height, spec.hz, spec.dpi_percent)?.id))
        }).await?;
        match prepared {
            Ok(target) => target,
            Err(e) => { log!("vdisplay: could not prepare a headless output: {e:#}"); None }
        }
    } else { None };

    let mut auto_privacy_enabled = false;
    let mut privacy_lease_id = privacy.active_lease_id();
    let privacy_target_id = if try_auto_privacy {
        let p = privacy.clone();
        let cid = peer_id.clone();
        let pname = peer_name.clone();
        let request = crate::privacy::PrivacyRequest::Automatic;
        let spec = first.or(preferred_spec);
        let prefer_physical = vdisp_hello.prefer_physical;
        let restore_specs = if want_vdisplay_restore { hello.restore_vdisplays.clone() } else { Vec::new() };
        let sid = conn.stable_id();
        match tokio::task::spawn_blocking(move || p.enable_for_session(sid, &cid, &pname, spec, prefer_physical, &restore_specs, request, || close_detached_for_privacy(sid))).await {
            Ok(Ok(outcome)) => {
                privacy_notice = outcome.notice;
                if outcome.pending {
                    None
                } else {
                    auto_privacy_enabled = true;
                    privacy_lease_id = Some(outcome.lease_id);
                    outcome.display_id
                }
            }
            Ok(Err(e)) => {
                return refuse_private_start(conn, &mut send, format!("{e:#}"), allow_privacy, privacy.is_active(), privacy.is_physical_active()).await;
            }
            Err(e) => {
                return refuse_private_start(conn, &mut send, format!("internal error: {e}"), allow_privacy, privacy.is_active(), privacy.is_physical_active()).await;
            }
        }
    } else if private_grant.is_some() {
        Some(vdisp_hello.last_display_id.clone())
    } else if active_for_peer {
        if privacy.is_physical_active() {
            vdisplay.as_ref().and_then(|vd| vd.privacy_target_display_id())
        } else {
            privacy.protected_display()
        }
    } else {
        None
    };
    let needs_private_target = auto_privacy_enabled || active_for_peer || private_grant.is_some();
    #[cfg(windows)]
    let normal_primary = shared_services && !needs_private_target;

    #[cfg(windows)]
    let overlay_privacy_active = privacy.is_overlay_active();
    #[cfg(not(windows))]
    let overlay_privacy_active = false;
    #[cfg(windows)]
    if normal_primary && (first_snapshot.is_none() || first_restored.is_some()) {
        let vd = vdisplay.clone();
        first_snapshot = match tokio::task::spawn_blocking(move || crate::monitors::DisplaySnapshot::read(vd.as_ref())).await? {
            Ok(s) => Some(s),
            Err(e) => { log!("desktop selection deferred to capture recovery: {e:#}"); None }
        };
    }
    #[cfg(windows)]
    let normal_roster = normal_primary.then(|| first_snapshot.as_ref().map(|s| s.roster()).unwrap_or_default());
    #[cfg(not(windows))]
    let normal_roster: Option<Vec<crate::proto::MonitorDesc>> = None;
    let initial_mons = if let Some(list) = normal_roster { list } else if cfg!(target_os = "macos") && shared_services && !needs_private_target {
        // A remembered screen is only a preference. Resolve it on the capture thread's live snapshot.
        Vec::new()
    } else {
        let sh = sh.clone();
        let private_id = privacy_target_id.clone();
        let vd = vdisplay.clone();
        #[cfg(target_os = "macos")]
        let preflight_conn = conn.clone();
        tokio::task::spawn_blocking(move || {
            if needs_private_target && !overlay_privacy_active {
                let Some(id) = private_id else { return Vec::new(); };
                #[cfg(windows)]
                let list = crate::monitors::observe_now(&sh.monitors);
                #[cfg(target_os = "macos")]
                let list = mac_private_preflight(
                    crate::monitors::observe_preflight,
                    crate::power::wake_on_connect,
                    || preflight_conn.close_reason().is_some(),
                    crate::power::wake_display_for,
                    Instant::now,
                    std::thread::sleep,
                );
                if let Ok(i) = crate::monitors::private_index(&list, &id)
                    && crate::monitors::confirm_private_source(vd.as_ref(), &id, &list[i].name).is_ok()
                {
                    return list;
                }
                return Vec::new();
            }
            crate::monitors::probe(&sh.monitors)
        }).await.unwrap_or_default()
    };
    let overlay_ready = {
        #[cfg(windows)]
        { overlay_privacy_active && privacy.overlay_healthy() && !initial_mons.is_empty() }
        #[cfg(not(windows))]
        { false }
    };
    if needs_private_target && !overlay_ready && !private_target_ready(privacy_target_id.as_deref(), &initial_mons) {
        if overlay_privacy_active {
            #[cfg(windows)]
            if let Some(lid) = privacy_lease_id.or_else(|| privacy.active_lease_id()) {
                privacy.disable_overlay_on_break(lid, "overlay_not_ready_on_start");
            }
            let reason = crate::i18n::tr(
                "未确认黑屏遮罩兼容模式已就绪或没有可用显示器，已停止连接",
                "Could not confirm black-screen overlay compatibility mode is ready or an active display is available; session stopped",
            );
            return refuse_private_start(conn, &mut send, reason.into(), allow_privacy, false, false).await;
        }
        let reason = crate::i18n::tr(
            "未确认隐私虚拟屏已就绪且物理屏已关闭，已停止连接",
            "Could not confirm the private display and that all physical displays are off; session stopped",
        );
        if !shared_services && private_grant.is_some() {
            return refuse_private_start_with_reason(conn, &mut send, reason.into(), false, true, true, net::CLOSE_LAYOUT_BUSY, POPOUT_LAYOUT_BUSY).await;
        }
        return refuse_private_start(conn, &mut send, reason.into(), allow_privacy, privacy.is_active(), privacy.is_physical_active()).await;
    }
    let last_id = vdisp_hello.last_display_id.as_str();
    if !shared_services {
        if last_id.is_empty() || !initial_mons.iter().any(|m| m.id == last_id) {
            close_detached(conn);
            return Err(crate::monitors::DisplayUnavailable.into());
        }
    } else if let Some(target_id) = privacy_target_id.filter(|t| !t.is_empty()) {
        sh.monitors.protect(target_id, false);
    } else if cfg!(target_os = "macos") {
        // A Mac privacy cover has no fixed target. A missing remembered screen
        // must still go through the capture thread's replacement confirmation.
        #[cfg(target_os = "macos")]
        crate::monitors::set_preferred_id(&sh.monitors, last_id.to_owned());
    } else if !last_id.is_empty()
        && initial_mons.iter().any(|m| m.id == last_id || m.name == last_id)
    {
        // Rule 1: controller's previously viewed display on this host is still present.
        crate::monitors::set_wanted_id(&sh.monitors, Some(last_id.to_string()), false);
    } else if let Some(target) = first_restored {
        crate::monitors::set_wanted_id(&sh.monitors, Some(target), false);
    }

    #[cfg(windows)]
    if !initial_mons.is_empty() { startup.selected(); }

    // The capture loop sets the real rate and highest bitrate before the first frame.
    let tx = VideoTx::start(conn.clone(), 60, 20e6, sh.want_key.clone(), sh.output.clone());
    let (sampled, mut samples) = mpsc::unbounded_channel::<(u64, Option<u64>, Msg)>();
    // Both cursor watchers emit generation-tagged messages without a roster revision.
    let (cursor_tx, mut cursors) = mpsc::unbounded_channel::<(u64, Msg)>();
    let no_display_hints = Arc::new(Mutex::new(NoDisplayHints::default()));
    let _ = send.set_priority(100);
    {
        let no_display_hints = no_display_hints.clone();
        let sh = sh.clone();
        #[cfg(windows)]
        let privacy_fwd = privacy.clone();
        tokio::spawn(async move {
            let mut private = needs_private_target && !overlay_privacy_active;
            #[cfg(target_os = "macos")]
            let mut mac_announced = false;
            loop {
                let mut m = tokio::select! {
                    m = wrx.recv() => match m {
                        // Mac rosters must carry both an output generation and an accepted revision.
                        #[cfg(target_os = "macos")]
                        Some(Msg::Monitors { .. }) => continue,
                        Some(m) => m,
                        None => break,
                    },
                    Some((generation, _rev, m)) = samples.recv() => {
                        if !sh.output.permits(generation) { continue; }
                        #[cfg(target_os = "macos")]
                        if let Some(rev) = _rev
                            && crate::monitors::ready(&sh.monitors, sh.output.generation()) != Some(rev)
                        { continue; }
                        m
                    }
                    Some((generation, m)) = cursors.recv() => {
                        if !sh.output.permits(generation) { continue; }
                        m
                    }
                };
                #[cfg(target_os = "macos")]
                if matches!(m, Msg::Monitors { .. } | Msg::Info { .. })
                    && crate::monitors::ready(&sh.monitors, sh.output.generation()).is_none()
                { continue; }
                if let Msg::Monitors { list, .. } = &m
                    && (!sh.output.permits(sh.output.generation()) || !crate::monitors::roster_allowed(sh.monitors.requires_exact_output() && !sh.monitors.is_detached(), list))
                { continue; }
                if let Msg::Info { streaming, .. } = &mut m {
                    streaming.multi_touch_supported = cfg!(windows) && !read_only;
                }
                if read_only && let Msg::Monitors { list, .. } = &mut m {
                    for screen in list { screen.dpi_min_percent = 0; screen.dpi_max_percent = 0; }
                }
                #[cfg(windows)]
                if privacy_fwd.is_overlay_active() {
                    private = false;
                } else if !crate::monitors::publish_after_privacy(&m, &mut private) {
                    continue;
                }
                #[cfg(not(windows))]
                if !crate::monitors::publish_after_privacy(&m, &mut private) { continue; }
                // The display may have recovered while the hint waited in the queue.
                let no_display_hint = matches!(m, Msg::Hint { what: HINT_NO_DISPLAY });
                #[cfg(windows)]
                if no_display_hint {
                    let mut hints = no_display_hints.lock().unwrap();
                    if !hints.take_current(sh.absence.lock().unwrap().ticket()) { continue; }
                }
                if no_display_hint && no_display_hints.lock().unwrap().discard_if_recovered(&sh.no_display) {
                    continue;
                }
                #[cfg(target_os = "macos")]
                if !mac_announced {
                    // A control-stream refresh must not overtake the capture pair.
                    if matches!(m, Msg::Monitors { .. }) { continue; }
                    if no_display_hint || matches!(m, Msg::Hint { what: crate::proto::HINT_LOCKED }) {
                        if send.write_all(&crate::vdisplay::no_display_info().encode()).await.is_err() { break; }
                        mac_announced = true;
                        // The placeholder was sent, but the hint may have gone stale during that write.
                        if no_display_hint && no_display_hints.lock().unwrap().discard_if_recovered(&sh.no_display) { continue; }
                    } else if matches!(m, Msg::Info { .. }) {
                        mac_announced = true;
                    }
                }
                if send.write_all(&m.encode()).await.is_err() {
                    break;
                }
                if no_display_hint { no_display_hints.lock().unwrap().finish(true); }
            }
        });
    }
    // Send initial virtual display driver status right away so the viewer knows whether
    // rule 5 (create popup) or rule 6 (remote install prompt) applies if no display exists.
    let lock_keys = !read_only && hello.caps & crate::proto::CAN_LOCK_KEYS != 0;
    if lock_keys { let _ = wtx.send(Msg::LockKeysReady); }
    #[cfg(windows)]
    if let Some(state) = init_driver_state { let _ = wtx.send(driver_status_msg(state)); }
    else if let Some(vd) = vdisplay.clone() {
        let wtx = wtx.clone();
        tokio::task::spawn_blocking(move || { let _ = wtx.send(driver_status_msg(vd.driver_state(true))); });
    }
    #[cfg(target_os = "macos")]
    if !hello.restore_vdisplays.is_empty() {
        let _ = wtx.send(crate::vdisplay::unsupported_message());
    }
    let gamepad_install_seen = Arc::new(AtomicBool::new(false));
    let initial_privacy_error = if !privacy_notice.is_empty() {
        privacy_notice
    } else if needs_private_target {
        privacy.lock_error()
    } else {
        String::new()
    };
    let _ = wtx.send(Msg::PrivacyScreenState {
        on: needs_private_target,
        error: initial_privacy_error,
        allowed: allow_privacy,
        physical: needs_private_target && privacy.is_physical_active(),
    });
    #[cfg(windows)]
    let _host_wlan = tokio::task::spawn_blocking(crate::wlan::LowLatency::enter);
    let mut workers = StreamWorkers::new(sh.clone());
    {
        #[cfg(windows)]
        let (tx, sh, info) = (tx.clone(), sh.clone(), wtx.clone());
        #[cfg(target_os = "macos")]
        let (tx, sh, info) = (tx.clone(), sh.clone(), sampled.clone());
        let conn = conn.clone();
        workers.spawn("capture", move || {
            #[cfg(windows)]
            let result = pipeline::run(cfg, tx, sh, info, first_snapshot, startup);
            #[cfg(target_os = "macos")]
            let result = pipeline::run(cfg, tx, sh, info);
            if let Err(e) = result {
                log!("capture ended: {e:#}");
                if let Some(failure) = e.downcast_ref::<pipeline::ExactCaptureUnavailable>() {
                    let reason = if failure.interrupted { POPOUT_CAPTURE_INTERRUPTED } else { POPOUT_CAPTURE_UNAVAILABLE };
                    conn.close(crate::proto::CLOSE_CAPTURE_FAILED.into(), reason);
                    return;
                }
                #[cfg(windows)]
                if let Some(failure) = e.downcast_ref::<pipeline::OverlayPrivacyBroken>() {
                    conn.close(crate::proto::CLOSE_DISPLAY_UNAVAILABLE.into(), failure.0.as_bytes());
                    return;
                }
                if !e.is::<crate::monitors::DisplayUnavailable>() && let Some(failure) = e.downcast_ref::<pipeline::CaptureFailed>() {
                    conn.close(crate::proto::CLOSE_CAPTURE_FAILED.into(), failure.0.as_bytes());
                    return;
                }
                #[cfg(target_os = "macos")]
                if e.is::<crate::monitors::DisplayUnavailable>() {
                    conn.close(crate::proto::CLOSE_DISPLAY_UNAVAILABLE.into(), b"selected display unavailable");
                    return;
                }
                close_detached(&conn);
            }
        })?;
    }
    #[cfg(windows)]
    if supports_vdisplay_memory && !want_vdisplay_restore {
        let initial_snap = if let Some(vd) = vdisplay.clone() {
            let (cid, req) = (peer_id.clone(), hello.restore_vdisplays.clone());
            tokio::task::spawn_blocking(move || vd.owned_temporary_snapshot_matched(&cid, &req)).await?
        } else {
            Vec::new()
        };
        let _ = wtx.send(Msg::VdisplayMemory(crate::proto::VdisplayMemoryEvent::Snapshot(initial_snap)));
    }
    if shared_services {
        let (wtx, conn, sh, install_seen) = (
            wtx.clone(),
            conn.clone(),
            sh.clone(),
            gamepad_install_seen.clone(),
        );
        tokio::spawn(async move {
            let installed = tokio::task::spawn_blocking(crate::gamepad::driver_installed)
                .await
                .unwrap_or(false);
            if conn.close_reason().is_some()
                || sh.stop.load(Ordering::Relaxed)
                || install_seen.load(Ordering::Acquire)
            {
                return;
            }
            let _ = wtx.send(Msg::GamepadDriverStatus {
                status: if installed {
                    crate::proto::GDRIVER_INSTALLED
                } else {
                    crate::proto::GDRIVER_NOT_INSTALLED
                },
                error: String::new(),
            });
        });
    }
    // Deferred post-first-frame housekeeping & remembered virtual display restore.
    let restore_task = if let Some(vd) = vdisplay.clone()
        && (want_vdisplay_restore || (cfg!(windows) && allow_privacy && !rdp_active))
    {
        let p = privacy.clone();
        let (conn, wtx, sh) = (conn.clone(), wtx.clone(), sh.clone());
        let (cid, pname, req) = (peer_id.clone(), peer_name.clone(), hello.restore_vdisplays.clone());
        let mut first_frame_rx = tx.subscribe_first_frame();
        Some(tokio::spawn(async move {
            // Wait until the first video frame has been queued (or channel closes) so
            // startup time-to-first-frame is never blocked by CCD/vdisplay mutations.
            while !*first_frame_rx.borrow() {
                if first_frame_rx.changed().await.is_err() {
                    return;
                }
            }
            if conn.close_reason().is_some() || sh.stop.load(Ordering::Relaxed) {
                return;
            }
            if !want_vdisplay_restore {
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = vd.cleanup_expired();
                    if physical {
                        let _ = vd.retire_auto_if_physical();
                    }
                }).await;
                return;
            }
            let _display_op_guard = sh.display_op_lock.lock().await;
            if conn.close_reason().is_some() || sh.stop.load(Ordering::Relaxed) {
                return;
            }
            let (conn_cancel, sh_cancel) = (conn.clone(), sh.clone());
            match tokio::task::spawn_blocking(move || {
                let _ = vd.cleanup_expired();
                during_private_display_change(&conn_cancel, &sh_cancel, &p, Some(&vd), || vd.restore_remote_displays(&cid, &pname, &req, ||
                    conn_cancel.close_reason().is_some() || sh_cancel.stop.load(Ordering::Relaxed)))
            }).await {
                Ok(out) => {
                    if conn.close_reason().is_some() || sh.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    #[cfg(windows)]
                    let _ = wtx.send(Msg::VdisplayMemory(crate::proto::VdisplayMemoryEvent::Snapshot(out.snapshot)));
                    if let Some(message) = out.error {
                        let _ = wtx.send(Msg::VirtualDisplayError { message });
                    }
                    let _ = wtx.send(crate::monitors::refresh_after_change(&sh.monitors));
                    notify_detached_monitors_changed();
                }
                Err(e) => {
                    log!("vdisplay: restore remembered displays task failed: {e}");
                    let _ = wtx.send(Msg::VirtualDisplayError { message: crate::i18n::tr(
                        "未能确认虚拟屏恢复结果，已保留原配置",
                        "Could not confirm virtual display restoration; saved settings were kept",
                    ).into() });
                }
            }
        }))
    } else {
        None
    };
    {
        let sh = sh.clone();
        let caps = if read_only { 0 } else { hello.caps };
        workers.spawn("cursor", move || cursor::watch(cursor_tx, sh, caps))?;
    }
    let want_windows = shared_services && !read_only && (hello.caps & crate::proto::CAN_NO_WINDOWS) == 0;
    if want_windows {
        // Icons and thumbnails go on their own low-priority stream: a burst of
        // them must not hold up the control stream (pongs, cursor, stats).
        let (aux_out, mut arx) = mpsc::unbounded_channel::<(u64, Msg)>();
        let (aconn, output) = (conn.clone(), sh.output.clone());
        tokio::spawn(async move {
            let Ok(mut s) = aconn.open_uni().await else { return };
            let _ = s.set_priority(-1);
            if s.write_all(&[crate::proto::STREAM_AUX]).await.is_err() {
                return;
            }
            while let Some((generation, m)) = arx.recv().await {
                if !output.permits(generation) { continue; }
                if s.write_all(&m.encode()).await.is_err() {
                    break;
                }
            }
        });
        let (out, sh) = (sampled.clone(), sh.clone());
        workers.spawn("windows", move || watch_windows(out, aux_out, sh))?;
    } else {
        sh.win_watch_mode.store(crate::proto::WIN_WATCH_OFF, Ordering::Relaxed);
    }
    let clip = if shared_services && !read_only {
        ClipSync::start_clip(conn, wtx.clone(), true, service)
            .inspect_err(|e| log!("clipboard sharing off: {e:#}"))
            .ok()
    } else {
        None
    };
    if shared_services {
        tokio::spawn(crate::uni_demux::accept_uni_loop(conn.clone(), clip.as_ref().map(Arc::downgrade), None));
    }
    {
        let (tx, wtx, conn) = (tx.clone(), wtx.clone(), conn.clone());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            tick.tick().await;
            while conn.close_reason().is_none() {
                tick.tick().await;
                if wtx.send(Msg::Stats(tx.take_stats())).is_err() {
                    break;
                }
            }
        });
    }
    let audio_paused = Arc::new(AtomicBool::new(false));
    let audio_host = (shared_services && !read_only).then(|| AudioHost::start(
        conn.clone(),
        tokio::runtime::Handle::current(),
        audio_paused.clone(),
        tx.audio_red_level(),
        wtx.clone(),
    ));
    tokio::spawn(watch_path(conn.clone(), tx.clone(), audio_paused, sh.clone(), wtx.clone()));
    tokio::spawn(watch_hint(conn.clone(), sh.clone(), wtx.clone(), rdp_active, read_only, can_unlock, no_display_hints));
    let result = control_loop(
        ep,
        &tx,
        recv,
        &sh,
        &wtx,
        &sampled,
        clip.as_deref(),
        audio_host.as_ref(),
        shared_services,
        vdisplay.as_ref(),
        &privacy,
        &peer_id,
        &peer_name,
        preferred_spec,
        conn,
        allow_privacy,
        can_unlock,
        read_only,
        lock_keys,
        want_windows,
        supports_vdisplay_memory,
        &gamepad_install_seen,
    )
    .await;
    // Inspect the peer's close reason BEFORE calling `conn.close()` locally,
    // because calling `conn.close()` first would record `LocallyClosed` and hide
    // a clean viewer disconnect (CLOSE_USER_EXIT).
    let mut peer_close = conn.close_reason();
    if peer_close.is_none() {
        let _ = tokio::time::timeout(Duration::from_millis(100), conn.closed()).await;
        peer_close = conn.close_reason();
    }
    *disconnect_grace = disconnect_grace_for(peer_close.as_ref());
    if privacy.is_active() {
        log!(
            "privacy: session stream ended (peer_close={peer_close:?}, grace={}s)",
            disconnect_grace.as_secs()
        );
    }
    // Close first: writes still waiting on the link (lossless audio) end at once.
    if result.as_ref().is_err_and(|e| e.is::<crate::monitors::DisplayUnavailable>()) {
        conn.close(crate::proto::CLOSE_DISPLAY_UNAVAILABLE.into(), b"privacy screen unavailable");
    } else {
        // A finished control stream alone is not proof of a viewer exit or a host UI disconnect.
        conn.close(0u32.into(), b"desktop session ended");
    }
    if let Some(audio_host) = audio_host {
        let _ = tokio::task::spawn_blocking(move || drop(audio_host)).await;
    }
    workers.signal_stop();
    let _ = tokio::task::spawn_blocking(move || workers.join()).await;
    if let Some(task) = restore_task {
        task.abort();
    }
    result
}

/// Polls real visible top-level windows on a dedicated thread (so `SetThreadDesktop`
/// never leaks onto Tokio worker threads), pushes `Msg::Windows` on change,
/// real Windows process icons (`Msg::AppIcon`) once per app_key, and live
/// window thumbnails (`Msg::WindowThumb`) whenever a window's image changes.
fn watch_windows(out: mpsc::UnboundedSender<(u64, Option<u64>, Msg)>, aux_out: mpsc::UnboundedSender<(u64, Msg)>, sh: Arc<PipeShared>) {
    use std::collections::{HashMap, HashSet};

    let mut last: Option<Vec<crate::proto::WindowDesc>> = None;
    let mut sent_icons: HashSet<String> = HashSet::new();
    let mut thumb_hashes: HashMap<u64, u64> = HashMap::new();
    let mut waited_for_monitors = 0u32;
    let mut cycle: u32 = 0;
    let mut prev_mode: u8 = crate::proto::WIN_WATCH_OFF;
    let mut previous = sh.output.generation();

    fn fnv64(data: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in data {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    let wait_or_wake = |sh: &PipeShared, dur: Duration| {
        let (lock, cv) = &sh.win_watch_wake;
        let guard = lock.lock().unwrap();
        let seq = *guard;
        if !sh.stop.load(Ordering::Relaxed) {
            let _ = cv.wait_timeout_while(guard, dur, |s| *s == seq && !sh.stop.load(Ordering::Relaxed));
        }
    };

    while !sh.stop.load(Ordering::Relaxed) {
        let generation = sh.output.generation();
        if generation != previous {
            previous = generation;
            last = None;
            sent_icons.clear();
            thumb_hashes.clear();
        }
        let mode = sh.win_watch_mode.load(Ordering::Relaxed);
        if !sh.output.permits(generation) || mode == crate::proto::WIN_WATCH_OFF || sh.viewer_away.load(Ordering::Relaxed) {
            prev_mode = crate::proto::WIN_WATCH_OFF;
            wait_or_wake(&sh, Duration::from_millis(500));
            continue;
        }
        let resumed_full = mode >= crate::proto::WIN_WATCH_FULL && prev_mode < crate::proto::WIN_WATCH_FULL;
        prev_mode = mode;

        #[cfg(windows)]
        let mons = crate::monitors::snapshot_arc(&sh.monitors);
        #[cfg(not(windows))]
        let mons = crate::monitors::snapshot(&sh.monitors);
        if mons.is_empty() && waited_for_monitors < 10 {
            waited_for_monitors += 1;
            wait_or_wake(&sh, Duration::from_millis(80));
            continue;
        }
        let list = crate::winlist::enumerate(&mons);
        let list_changed = last.as_ref() != Some(&list);
        if list_changed && out.send((generation, None, Msg::Windows { list: list.clone() })).is_err() {
            return;
        }

        // Send real Windows process/window icon PNG once per app_key.
        for win in &list {
            if sh.stop.load(Ordering::Relaxed) {
                return;
            }
            if !sent_icons.contains(&win.app_key) {
                if let Some(png) = crate::winlist::extract_app_icon_png(win.hwnd) {
                    sent_icons.insert(win.app_key.clone());
                    if aux_out.send((generation, Msg::AppIcon { app_key: win.app_key.clone(), png })).is_err() {
                        return;
                    }
                }
            }
        }

        // Capture real live window thumbnails only in WIN_WATCH_FULL mode, on first sight,
        // list change, immediate resume to Hub, or every 2nd cycle (~2.5 s).
        // Skip while in single-window mode or when viewer paused window watching (e.g. Fullscreen).
        let in_focused_stream = sh.target_window.load(Ordering::Relaxed) != 0;
        if mode >= crate::proto::WIN_WATCH_FULL
            && !in_focused_stream
            && (resumed_full || list_changed || cycle % 2 == 0)
        {
            let live_hwnds: HashSet<u64> = list.iter().map(|w| w.hwnd).collect();
            thumb_hashes.retain(|h, _| live_hwnds.contains(h));
            for win in list.iter().take(24) {
                if sh.stop.load(Ordering::Relaxed)
                    || sh.target_window.load(Ordering::Relaxed) != 0
                    || sh.win_watch_mode.load(Ordering::Relaxed) < crate::proto::WIN_WATCH_FULL
                    || sh.viewer_away.load(Ordering::Relaxed)
                {
                    break;
                }
                if win.minimized {
                    continue;
                }
                if let Some(png) = crate::winlist::capture_window_thumb_png(win.hwnd) {
                    let h = fnv64(&png);
                    if thumb_hashes.get(&win.hwnd) != Some(&h) {
                        thumb_hashes.insert(win.hwnd, h);
                        if aux_out.send((generation, Msg::WindowThumb { hwnd: win.hwnd, png })).is_err() {
                            return;
                        }
                    }
                }
            }
        }

        if list_changed {
            last = Some(list);
        }
        cycle = cycle.wrapping_add(1);
        wait_or_wake(&sh, Duration::from_millis(1200));
    }
}

/// How long the picture may stay paused before the session ends.
const PAUSE_LIMIT: Duration = Duration::from_secs(10);

/// Video and input never go through a public relay: while the only way left
/// is one, the picture pauses; if no direct way (or own relay) comes back
/// within `PAUSE_LIMIT` (not counting time the viewer is away), the session
/// ends. The picture also pauses (with no limit and nothing told the viewer)
/// while the viewer is in the background.
async fn watch_path(
    conn: Connection,
    tx: Arc<VideoTx>,
    audio_paused: Arc<AtomicBool>,
    sh: Arc<PipeShared>,
    wtx: mpsc::UnboundedSender<Msg>,
) {
    let mut since: Option<Instant> = None;
    let mut paused = false;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    while conn.close_reason().is_none() {
        tick.tick().await;
        let (kind, _) = net::selected_path_kind_rtt(&conn);
        // Losing path selection while paused is not a recovery or a new grace period.
        let public = kind == net::PathKind::Public || (since.is_some() && kind == net::PathKind::None);
        let away = sh.viewer_away.load(Ordering::Relaxed);
        // Nothing is shown while the viewer is away: the limit runs once it is back.
        if away && since.is_some() {
            since = Some(Instant::now());
        }
        match (public, since) {
            (true, None) => {
                let (_, addr, _) = net::selected_path(&conn);
                log!("only a public relay ({addr}) between us: picture paused");
                since = Some(Instant::now());
                let _ = wtx.send(Msg::Paused { on: true });
            }
            (true, Some(t)) if t.elapsed() > PAUSE_LIMIT => {
                log!("no direct way back within {} s: ending the session", PAUSE_LIMIT.as_secs());
                conn.close(net::CLOSE_NO_DIRECT.into(), b"no direct path");
                return;
            }
            (false, Some(t)) => {
                log!("{} again after {:.1} s: picture goes on", net::path_label(kind), t.elapsed().as_secs_f64());
                since = None;
                let _ = wtx.send(Msg::Paused { on: false });
            }
            _ => {}
        }
        let want = since.is_some() || away;
        if want != paused {
            paused = want;
            #[cfg(target_os = "macos")]
            sh.set_paused(&tx, want);
            #[cfg(windows)]
            tx.paused.store(want, Ordering::Relaxed);
            audio_paused.store(want, Ordering::Relaxed);
            if !want {
                sh.want_key.store(true, Ordering::Relaxed);
            }
            sh.notify_wake();
        }
    }
}

// watch_hint is the only NO_DISPLAY producer. The writer retires those hints in FIFO
// order, so only a drop at the tail can require a retry. Never hold the lock over I/O.
#[derive(Default)]
struct NoDisplayHints {
    #[cfg(windows)]
    tickets: std::collections::VecDeque<Instant>,
    pending: usize,
    retry: bool,
}

impl NoDisplayHints {
    #[cfg(windows)]
    fn take_current(&mut self, current: Option<Instant>) -> bool {
        let ticket = self.tickets.pop_front();
        if ticket.is_some() && ticket == current { return true; }
        self.finish(false);
        false
    }

    fn reserve(&mut self, changed: bool) -> bool {
        if !changed && !self.retry { return false; }
        self.retry = false;
        self.pending += 1;
        true
    }

    fn discard_if_recovered(&mut self, no_display: &AtomicBool) -> bool {
        if no_display.load(Ordering::Acquire) { return false; }
        self.finish(false);
        true
    }

    fn finish(&mut self, written: bool) {
        self.pending -= 1;
        self.retry = !written && self.pending == 0;
    }
}

#[cfg(windows)]
#[derive(Default)]
struct UnlockRateState {
    in_flight: bool,
    auto_attempted_while_locked: bool,
    last_manual_at: Option<Instant>,
}

#[cfg(windows)]
fn unlock_rate() -> &'static Mutex<UnlockRateState> {
    static STATE: std::sync::OnceLock<Mutex<UnlockRateState>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| Mutex::new(UnlockRateState::default()))
}

struct WipeString(String);

impl Drop for WipeString {
    fn drop(&mut self) {
        let bytes = unsafe { self.0.as_bytes_mut() };
        for b in bytes {
            unsafe { std::ptr::write_volatile(b, 0) };
        }
        std::sync::atomic::compiler_fence(Ordering::SeqCst);
        self.0.clear();
    }
}

/// Tells the viewer why no picture comes (`Msg::Hint`), and when it comes
/// again. The session stays: the capture loop keeps trying and the picture
/// comes back by itself.
async fn watch_hint(
    conn: Connection,
    sh: Arc<PipeShared>,
    wtx: mpsc::UnboundedSender<Msg>,
    rdp_active: bool,
    read_only: bool,
    can_unlock: bool,
    no_display_hints: Arc<Mutex<NoDisplayHints>>,
) {
    let mut last = if rdp_active { HINT_RDP } else { HINT_NONE };
    if rdp_active { let _ = wtx.send(Msg::Hint { what: last }); }
    #[cfg(windows)]
    let mut last_locked: Option<bool> = None;
    #[cfg(not(windows))]
    let _ = can_unlock;
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    while conn.close_reason().is_none() {
        #[cfg(windows)]
        tokio::select! {
            _ = tick.tick() => {},
            _ = sh.hint_changed.notified() => {},
        }
        #[cfg(not(windows))]
        tick.tick().await;
        #[cfg(windows)]
        let ticket = sh.absence.lock().unwrap().ticket();
        #[cfg(windows)]
        let no_display = ticket.is_some();
        #[cfg(not(windows))]
        let no_display = sh.no_display.load(Ordering::Relaxed);
        let Ok((hint, locked)) = tokio::task::spawn_blocking(move || {
            let hint = if crate::desktop::active_rdp_session() {
                HINT_RDP
            } else if no_display {
                HINT_NO_DISPLAY
            } else {
                let secure = crate::desktop::secure_screen_hint();
                if secure != HINT_NONE {
                    secure
                } else {
                    #[cfg(windows)]
                    {
                        if !read_only && crate::desktop::foreground_elevated() { HINT_ELEVATED } else { HINT_NONE }
                    }
                    #[cfg(not(windows))]
                    {
                        let _ = read_only;
                        HINT_NONE
                    }
                }
            };
            #[cfg(windows)]
            let locked = crate::desktop::lock_screen_shown();
            #[cfg(not(windows))]
            let locked = false;
            (hint, locked)
        }).await else { continue; };
        #[cfg(windows)]
        if last_locked != Some(locked) {
            if !locked {
                unlock_rate().lock().unwrap().auto_attempted_while_locked = false;
            }
            if wtx.send(Msg::LockState { locked, can_unlock }).is_err() { return; }
            last_locked = Some(locked);
        }
        #[cfg(not(windows))]
        let _ = locked;
        let changed = hint != last;
        if hint == HINT_NO_DISPLAY {
            let mut hints = no_display_hints.lock().unwrap();
            #[cfg(windows)]
            if ticket != sh.absence.lock().unwrap().ticket() { continue; }
            if !sh.no_display.load(Ordering::Acquire) || !hints.reserve(changed) { continue; }
            #[cfg(windows)]
            hints.tickets.push_back(ticket.expect("confirmed absence"));
        } else if !changed {
            continue;
        }
        // A retry is not another local transition (in particular, not another RDP exit).
        if changed {
            log!("hint to the viewer: {hint} (was {last})");
            apply_hint_change(&sh, last, hint);
        }
        if wtx.send(Msg::Hint { what: hint }).is_err() { return; }
        last = hint;
    }
}

fn apply_hint_change(sh: &PipeShared, last: u8, hint: u8) {
    if last == HINT_RDP {
        // An RDP handoff can replace the capture source without changing its DXGI name.
        #[cfg(windows)]
        sh.monitors.request_reopen();
        sh.notify_wake();
    }
    if matches!(hint, HINT_NONE | HINT_ELEVATED) && !matches!(last, HINT_NONE | HINT_ELEVATED) {
        sh.want_key.store(true, Ordering::Relaxed);
    }
}

/// The streamed display (or window) on the desktop, for mapping input.
#[cfg(windows)]
type DisplayRect = windows::Win32::Foundation::RECT;
#[cfg(not(windows))]
type DisplayRect = crate::macsys::Rect;

enum InjectCmd {
    Move { display: DisplayRect, x: u16, y: u16 },
    MouseDelta { display: DisplayRect, dx: i16, dy: i16 },
    Button { display: DisplayRect, button: u8, down: bool,
        #[cfg(windows)] seq: Option<u32>, #[cfg(windows)] screen: Option<crate::ime_target::Screen> },
    #[cfg(windows)]
    ImeProbe { seq: u32, x: u16, y: u16, screen: crate::ime_target::Screen },
    Touch { display: DisplayRect, frame: crate::proto::TouchFrame, rejection: Option<&'static str> },
    CancelTouch(&'static str),
    Pen { display: DisplayRect, phase: u8, x: u16, y: u16, pressure: u16, tilt_x: i8, tilt_y: i8, flags: u8 },
    Wheel { display: DisplayRect, delta: i16, horizontal: bool },
    Key { display: DisplayRect, scan: u16, down: bool },
    LockKeys(u8),
    Text { display: DisplayRect, text: String },
    FocusWindow {
        hwnd: u64,
        monitors: Vec<crate::proto::MonitorDesc>,
        reply: tokio::sync::oneshot::Sender<Option<(u8, Vec<crate::proto::WindowDesc>)>>,
    },
    ListWindows {
        monitors: Vec<crate::proto::MonitorDesc>,
        reply: tokio::sync::oneshot::Sender<Vec<crate::proto::WindowDesc>>,
    },
    MoveWindowToMonitor {
        hwnd: u64,
        monitor: u8,
        monitors: Vec<crate::proto::MonitorDesc>,
        reply: tokio::sync::oneshot::Sender<Vec<crate::proto::WindowDesc>>,
    },
    ReleaseAll { display: DisplayRect, reason: &'static str },
    Gamepad(crate::proto::GamepadState),
    GamepadResetNotice,
    Cursor { display: DisplayRect, reply: tokio::sync::oneshot::Sender<(u16, u16)> },
    #[cfg(windows)]
    Unlock {
        secret: WipeString,
        is_pin: bool,
        reply: tokio::sync::oneshot::Sender<std::result::Result<(), u8>>,
    },
}

#[cfg(windows)]
impl InjectCmd {
    // The presentation hint is debounced. Input must never depend on when
    // the viewer receives it. Release held controls even if the up was queued.
    fn guard_display(self, absent: bool, display: DisplayRect) -> Self {
        if absent && matches!(self,
            Self::Move { .. } | Self::MouseDelta { .. } | Self::Button { .. }
            | Self::ImeProbe { .. } | Self::Touch { .. } | Self::Pen { .. }
            | Self::Wheel { .. } | Self::Key { .. } | Self::LockKeys(_)
            | Self::Text { .. } | Self::Gamepad(_))
        {
            Self::ReleaseAll { display, reason: "no_display" }
        } else {
            self
        }
    }
}

#[cfg(all(test, windows))]
#[test]
fn absence_blocks_input_before_hint_and_preserves_release() {
    let display = DisplayRect::default();
    let key = |down| InjectCmd::Key { display, scan: 0x1d, down };
    for cmd in [key(true), key(false), InjectCmd::Move { display, x: 1, y: 2 },
        InjectCmd::MouseDelta { display, dx: 1, dy: 2 }, InjectCmd::LockKeys(2)]
    {
        // Input received while absent cannot be replayed on recovery.
        let queued = cmd.guard_display(true, display);
        assert!(matches!(queued.guard_display(false, display), InjectCmd::ReleaseAll { .. }));
    }
    assert!(matches!(key(true).guard_display(false, display), InjectCmd::Key { .. }));
    assert!(matches!(key(true).guard_display(false, display).guard_display(true, display),
        InjectCmd::ReleaseAll { .. }));
    assert!(matches!(InjectCmd::CancelTouch("away").guard_display(true, display), InjectCmd::CancelTouch(_)));
}

fn select_monitor(sh: &PipeShared, index: u8) -> Result<bool> {
    #[cfg(windows)]
    { crate::monitors::select(&sh.monitors, index) }
    #[cfg(target_os = "macos")]
    {
        let changed = crate::monitors::select(&sh.monitors, index, &sh.output)?;
        if changed { sh.notify_wake(); }
        Ok(changed)
    }
}

// Input can wait in a queue past a monitor change, even between two screens
// with identical rectangles. Stamp it when received and recheck on dispatch.
#[cfg(target_os = "macos")]
fn mac_input_ready(sh: &PipeShared, generation: u64, revision: Option<u64>) -> bool {
    revision.is_some() && !sh.stop.load(Ordering::Relaxed) && sh.output.permits(generation)
        && crate::monitors::ready(&sh.monitors, generation) == revision
}

// Non-Windows hosts discard the ticket but still authorize and inject the real up.
fn normalize_ime_up(msg: Msg) -> (Msg, Option<u32>) {
    match msg {
        Msg::ImeTapUp { seq } => (Msg::MouseButton { button: 0, down: false }, Some(seq)),
        other => (other, None),
    }
}

// Default-deny new control messages for a view-only session. Host maintenance
// additionally requires this host's "My devices" grant, never a client claim.
fn host_message_allowed(msg: &Msg, read_only: bool, allow_privacy: bool) -> bool {
    match msg {
        Msg::VirtualDisplayCreate { .. } | Msg::VirtualDisplayClose { .. } | Msg::VirtualDisplayDriverInstall
        | Msg::SetMonitorDpi { .. } | Msg::GamepadDriverInstall | Msg::SetPrivacyScreen { .. }
        | Msg::Unlock { .. } => !read_only && allow_privacy,
        Msg::Ping { .. } | Msg::NeedKey { .. } | Msg::KeyReady { .. } | Msg::PathEpoch { .. } | Msg::SetCodec { .. } | Msg::Quality(_) | Msg::Throttle { .. } | Msg::SelectMonitor { .. } => true,
        _ => !read_only,
    }
}

const TOUCH_PEER_TIMEOUT: Duration = Duration::from_secs(1);

fn touch_wait(now: Instant, poll_at: Instant, flush_at: Option<Instant>, peer_deadline: Instant) -> Duration {
    flush_at.unwrap_or(poll_at).min(poll_at).min(peer_deadline).saturating_duration_since(now)
}

type DisplayOp = (Msg, Option<crate::video_tx::PrivacyHold>);

fn enqueue_display(tx: &mpsc::Sender<DisplayOp>, output: &Arc<crate::video_tx::OutputFence>, msg: Msg) -> Result<()> {
    let hold = matches!(msg, Msg::SetPrivacyScreen { on: true, .. }).then(|| output.hold());
    if let Err(_unsent) = tx.try_send((msg, hold)) {
        output.close(); // before a rejected enable drops its hold
        anyhow::bail!("display operation queue unavailable");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn display_op_worker(
    mut queue: mpsc::Receiver<DisplayOp>,
    sh: Arc<PipeShared>, conn: Connection, privacy: crate::privacy::PrivacyController,
    wtx: mpsc::UnboundedSender<Msg>,
    #[cfg(target_os = "macos")] sampled: mpsc::UnboundedSender<(u64, Option<u64>, Msg)>,
    vdisplay: Option<VirtualDisplayManager>,
    peer_id: String, peer_name: String, read_only: bool, shared_services: bool, allow_privacy: bool,
    preferred_spec: Option<VdisplaySpec>, supports_vdisplay_memory: bool,
    inj_tx: Arc<std::sync::mpsc::Sender<(u64, Option<u64>, InjectCmd)>>,
) -> Result<()> {
    let session_id = conn.stable_id();
    let vdisplay = vdisplay.as_ref();
    let (peer_id, peer_name) = (peer_id.as_str(), peer_name.as_str());
    while let Some((msg, privacy_hold)) = queue.recv().await {
        let _display_op_guard = sh.display_op_lock.lock().await;
        if queue.is_closed() || conn.close_reason().is_some() { break; }
        let generation = sh.output.generation();
        #[cfg(windows)]
        if generation & 1 != 0 { return Err(crate::monitors::DisplayUnavailable.into()); }
        #[cfg(windows)]
        let revision = None;
        #[cfg(target_os = "macos")]
        let revision = crate::monitors::ready(&sh.monitors, generation);
        match msg {
            Msg::SetMonitorDpi { monitor_id, dpi_percent } if !read_only => {
                let Some(m) = crate::monitors::snapshot(&sh.monitors).into_iter().find(|m| m.id == monitor_id)
                    else { continue; };
                if !shared_services && sh.monitors.active_id().as_deref() != Some(monitor_id.as_str()) { continue; }
                let (conn, p, peer, state, vd) = (conn.clone(), privacy.clone(), peer_id.to_owned(), sh.clone(), vdisplay.cloned());
                let result = tokio::task::spawn_blocking(move || {
                    let result = during_private_display_change(&conn, &state, &p, vd.as_ref(), || p.set_display_dpi(&m, dpi_percent, &peer, session_id));
                    #[cfg(windows)]
                    let result = (result, crate::monitors::refresh_after_change(&state.monitors));
                    result
                }).await?;
                #[cfg(windows)]
                let (result, roster) = result;
                if let Err(e) = result { let _ = wtx.send(Msg::VirtualDisplayError { message: format!("{e:#}") }); }
                #[cfg(target_os = "macos")]
                {
                    let generation = sh.output.generation();
                    if let Some((rev, msg)) = crate::monitors::ready_message(&sh.monitors, generation) {
                        let _ = sampled.send((generation, Some(rev), msg));
                    }
                }
                #[cfg(windows)]
                let _ = wtx.send(roster);
            }
            Msg::VirtualDisplayCreate { width, height, hz, dpi_percent, auto } if shared_services => {
                let d_kind = if auto { DisplayKind::Auto } else { DisplayKind::Temporary };
                let Some(vd) = vdisplay.cloned() else {
                    let _ = wtx.send(Msg::VirtualDisplayError {
                        message: crate::i18n::tr("当前主机未启用虚拟屏管理", "Virtual display manager is unavailable on this host").into(),
                    });
                    continue;
                };
                let cid = peer_id.to_string();
                let pname = peer_name.to_string();
                let (conn, p, state) = (conn.clone(), privacy.clone(), sh.clone());
                let res = tokio::task::spawn_blocking(move || during_private_display_change(&conn, &state, &p, Some(&vd), ||
                    vd.add_remote(&cid, &pname, d_kind, width, height, hz, dpi_percent)))
                .await;
                match res {
                    Ok(Ok(info)) => {
                        sh.target_window.store(0, Ordering::Release);
                        #[cfg(windows)]
                        if sh.monitors.private_primary().is_some() {
                            sh.monitors.protect(info.id.clone(), true);
                        } else {
                            crate::monitors::set_wanted_id(&sh.monitors, Some(info.id.clone()), true);
                        }
                        #[cfg(not(windows))]
                        crate::monitors::set_wanted_id(&sh.monitors, Some(info.id.clone()), true);
                        if supports_vdisplay_memory && info.kind == DisplayKind::Temporary {
                            let _ = wtx.send(Msg::VdisplayMemory(crate::proto::VdisplayMemoryEvent::Created {
                                id: info.id.clone(),
                                spec: VdisplaySpec {
                                    width: info.width,
                                    height: info.height,
                                    hz: info.hz,
                                    dpi_percent: info.dpi_percent,
                                },
                            }));
                        }
                        let _ = wtx.send(crate::monitors::refresh_after_change(&sh.monitors));
                        notify_detached_monitors_changed();
                    }
                    Ok(Err(e)) => {
                        let _ = wtx.send(Msg::VirtualDisplayError { message: format!("{e:#}") });
                    }
                    Err(e) => {
                        let _ = wtx.send(Msg::VirtualDisplayError { message: format!("internal error: {e}") });
                    }
                }
            }
            Msg::VirtualDisplayClose { id } if shared_services => {
                let Some(vd) = vdisplay.cloned() else {
                    let _ = wtx.send(Msg::VirtualDisplayError {
                        message: crate::i18n::tr("当前主机未启用虚拟屏管理", "Virtual display manager is unavailable on this host").into(),
                    });
                    continue;
                };
                let live = vd.list();
                if live.iter().any(|d| d.id.eq_ignore_ascii_case(&id) && d.kind == DisplayKind::Persistent) {
                    let _ = wtx.send(Msg::VirtualDisplayError {
                        message: crate::i18n::tr(
                            "常驻虚拟屏只能由被控端在设置中关闭",
                            "Persistent virtual displays can only be closed in host settings",
                        ).into(),
                    });
                    continue;
                }
                #[cfg(windows)]
                {
                    if live.iter().any(|d| d.id.eq_ignore_ascii_case(&id) && d.protected) {
                        let _ = wtx.send(Msg::VirtualDisplayError {
                            message: crate::i18n::tr(
                                "当前隐私保护屏正在使用，请先关闭隐私屏再关闭该虚拟屏",
                                "Protected privacy display is in use; turn off privacy screen before closing it",
                            ).into(),
                        });
                        continue;
                    }
                    if live.len() == 1
                        && live[0].id.eq_ignore_ascii_case(&id)
                        && !vd.has_active_physical_output()
                    {
                        let _ = wtx.send(Msg::VirtualDisplayError {
                            message: crate::i18n::tr(
                                "当前无可用物理显示器，不能关闭最后一个虚拟屏",
                                "Cannot close the last virtual display when no physical display is active",
                            ).into(),
                        });
                        continue;
                    }
                    if sh.monitors.private_primary().as_deref().is_some_and(|cur| cur.eq_ignore_ascii_case(&id))
                        && let Some(fallback) = live.iter().find(|d| !d.id.eq_ignore_ascii_case(&id))
                    {
                        sh.monitors.protect(fallback.id.clone(), true);
                    }
                }
                let closed_id = id.clone();
                let (conn, p, state) = (conn.clone(), privacy.clone(), sh.clone());
                let res = tokio::task::spawn_blocking(move || {
                    during_private_display_change(&conn, &state, &p, Some(&vd), || {
                        if vd.list().iter().any(|d| d.id.eq_ignore_ascii_case(&id)) {
                            close_detached_for_display(&id);
                        }
                        vd.close_by_id_if_present(&id)
                    })
                }).await;
                match res {
                    Ok(Ok(closed)) => {
                        if supports_vdisplay_memory
                            && let Some(info) = closed
                            && info.kind == DisplayKind::Temporary
                            && matches!(&info.source, crate::vdisplay::DisplaySource::Remote { peer_id: owner, .. } if owner == peer_id)
                        {
                            let _ = wtx.send(Msg::VdisplayMemory(crate::proto::VdisplayMemoryEvent::Closed {
                                id: info.id,
                            }));
                        }
                        let _ = wtx.send(crate::monitors::refresh_after_change(&sh.monitors));
                        close_detached_for_display(&closed_id);
                        notify_detached_monitors_changed();
                    }
                    Ok(Err(e)) => {
                        let _ = wtx.send(Msg::VirtualDisplayError { message: format!("{e:#}") });
                    }
                    Err(e) => {
                        let _ = wtx.send(Msg::VirtualDisplayError { message: format!("internal error: {e}") });
                    }
                }
            }
            #[cfg(target_os = "macos")]
            Msg::VirtualDisplayDriverInstall if shared_services => {
                let _ = wtx.send(crate::vdisplay::unsupported_message());
            }
            #[cfg(windows)]
            Msg::VirtualDisplayDriverInstall if shared_services => {
                let Some(vd) = vdisplay.cloned() else {
                    let _ = wtx.send(Msg::VirtualDisplayDriverStatus {
                        status: VDRIVER_FAILED,
                        error: crate::i18n::tr("当前主机未启用虚拟屏管理", "Virtual display manager is unavailable on this host").into(),
                    });
                    continue;
                };
                let status = vd.clone();
                let cur_state = tokio::task::spawn_blocking(move || status.driver_state(true)).await?;
                match cur_state {
                    DriverState::Installed => {
                        let _ = wtx.send(driver_status_msg(DriverState::Installed));
                    }
                    DriverState::Installing => {
                        let _ = wtx.send(driver_status_msg(DriverState::Installing));
                    }
                    DriverState::NotInstalled | DriverState::Failed(_) => {
                        let _ = wtx.send(driver_status_msg(DriverState::Installing));
                        let wtx_clone = wtx.clone();
                        {
                            let res = tokio::task::spawn_blocking(move || {
                                let r = vd.install_driver();
                                (r, vd.driver_state(true))
                            })
                            .await;
                            match res {
                                Ok((Ok(()), st)) => {
                                    let _ = wtx_clone.send(driver_status_msg(st));
                                }
                                Ok((Err(e), _)) => {
                                    let _ = wtx_clone.send(Msg::VirtualDisplayDriverStatus {
                                        status: VDRIVER_FAILED,
                                        error: format!("{e:#}"),
                                    });
                                }
                                Err(e) => {
                                    let _ = wtx_clone.send(Msg::VirtualDisplayDriverStatus {
                                        status: VDRIVER_FAILED,
                                        error: format!("install task failed: {e}"),
                                    });
                                }
                            }
                        }
                    }
                }
            }
            Msg::SetPrivacyScreen { on, prefer_physical } if shared_services => {
                #[cfg(target_os = "macos")]
                if on && !sh.monitors.pin_for_privacy(generation) {
                    let error = crate::i18n::tr("显示来源尚未确认，请等画面出现后再开启隐私屏。",
                        "Display not confirmed. Wait for the first frame before enabling privacy mode.");
                    let _ = wtx.send(Msg::PrivacyScreenState { on: privacy.is_active(), error: error.into(), allowed: allow_privacy, physical: false });
                    continue;
                }
                #[cfg(target_os = "macos")]
                let previous = if on && generation & 1 == 0 && !privacy.is_active() {
                    sh.uncovered_output().map(|screen| (crate::privacy::cover_gen(), screen))
                } else { None };
                let acquired = sh.output.block();
                if !acquired { return Err(crate::monitors::DisplayUnavailable.into()); }
                // The generation fence now owns this operation. Later enables keep their own holds.
                drop(privacy_hold);
                sh.notify_wake();
                sh.wake_win_watch();
                let p = privacy.clone();
                let cid = peer_id.to_string();
                let pname = peer_name.to_string();
                if on {
                    let res = tokio::task::spawn_blocking(move || {
                        p.enable_for_session(
                            session_id,
                            &cid,
                            &pname,
                            preferred_spec,
                            prefer_physical,
                            &[],
                            crate::privacy::PrivacyRequest::Manual,
                            || close_detached_for_privacy(session_id),
                        )
                    }).await;
                    match res {
                        Ok(Ok(outcome)) => {
                            if outcome.pending {
                                sh.output.resume();
                                let _ = wtx.send(Msg::PrivacyScreenState {
                                    on: false,
                                    error: outcome.notice,
                                    allowed: allow_privacy,
                                    physical: false,
                                });
                            } else {
                                let target_id = outcome.display_id.unwrap_or_default();
                                // The Mac and Windows black-screen overlay mode return an empty id.
                                let has_target = !target_id.is_empty();
                                #[cfg(windows)]
                                let overlay_broken = !has_target
                                    && (sh.stop.load(Ordering::Acquire)
                                        || !privacy.is_overlay_active()
                                        || !privacy.overlay_healthy()
                                        || !crate::desktop::user_desktop_shown());
                                #[cfg(not(windows))]
                                let overlay_broken = false;
                                if overlay_broken {
                                    sh.output.block();
                                    #[cfg(windows)]
                                    privacy.disable_overlay_on_break(outcome.lease_id, "enable_post_check");
                                    let _ = wtx.send(Msg::PrivacyScreenState {
                                        on: false,
                                        error: crate::i18n::tr(
                                            "黑屏遮罩窗口已失效或切换到安全桌面，隐私屏已自动关闭",
                                            "Black-screen overlay exited or switched to a secure desktop; privacy screen was turned off",
                                        )
                                        .into(),
                                        allowed: allow_privacy,
                                        physical: false,
                                    });
                                } else {
                                    if has_target {
                                        sh.target_window.store(0, Ordering::Release);
                                        sh.monitors.protect(target_id, true);
                                    }
                                    sh.output.resume();
                                    let _ = wtx.send(Msg::PrivacyScreenState { on: true, error: outcome.notice, allowed: allow_privacy, physical: has_target });
                                    tokio::time::sleep(Duration::from_millis(150)).await;
                                    let _ = wtx.send(crate::monitors::refresh_after_change(&sh.monitors));
                                }
                            }
                        }
                        Ok(Err(e)) => {
                            #[cfg(windows)]
                            {
                                let topology_uncertain = e.is::<crate::privacy::PhysicalTopologyUncertain>()
                                    || vdisplay.as_ref().is_some_and(|vd| vd.is_physical_privacy_active());
                                let keep_running = !topology_uncertain
                                    && (!privacy.is_active()
                                        || (privacy.is_active_for(peer_id)
                                            && (!privacy.is_overlay_active() || privacy.overlay_healthy())));
                                if keep_running {
                                    sh.output.resume();
                                }
                            }
                            let _ = wtx.send(Msg::PrivacyScreenState {
                                on: privacy.is_active(),
                                error: format!("{e:#}"),
                                allowed: allow_privacy,
                                physical: privacy.is_physical_active(),
                            });
                            #[cfg(target_os = "macos")]
                            if let Some((epoch, screen)) = previous && sh.uncovered_output() == Some(screen) {
                                privacy.resume_failed_cover(&e, epoch, &sh.output, generation | 1);
                            }
                        }
                        Err(e) => {
                            #[cfg(windows)]
                            if !privacy.is_active() {
                                sh.output.resume();
                            }
                            let _ = wtx.send(Msg::PrivacyScreenState {
                                on: privacy.is_active(),
                                error: format!("internal error: {e}"),
                                allowed: allow_privacy,
                                physical: privacy.is_physical_active(),
                            });
                        }
                    }
                } else {
                    let state = sh.clone();
                    let res = tokio::task::spawn_blocking(move || {
                        state.monitors.restore_privacy(|| p.disable_from_peer(&cid, false))
                    }).await;
                    match res {
                        Ok(Ok(())) => {
                            sh.target_window.store(0, Ordering::Release);
                            sh.output.resume();
                            let _ = wtx.send(Msg::PrivacyScreenState { on: false, error: String::new(), allowed: allow_privacy, physical: false });
                            let _ = wtx.send(crate::monitors::refresh_after_change(&sh.monitors));
                        }
                        Ok(Err(e)) => {
                            let _ = wtx.send(Msg::PrivacyScreenState {
                                on: privacy.is_active(),
                                error: format!("{e:#}"),
                                allowed: allow_privacy,
                                physical: privacy.is_physical_active(),
                            });
                        }
                        Err(e) => {
                            let _ = wtx.send(Msg::PrivacyScreenState {
                                on: privacy.is_active(),
                                error: format!("internal error: {e}"),
                                allowed: allow_privacy,
                                physical: privacy.is_physical_active(),
                            });
                        }
                    }
                }
                if sh.output.generation() & 1 != 0 {
                    return Err(crate::monitors::DisplayUnavailable.into());
                }
                sh.notify_wake();
                sh.wake_win_watch();
            }
            Msg::SelectMonitor { index } => {
                #[cfg(windows)]
                {
                    let _ = inj_tx.send((generation, revision, InjectCmd::CancelTouch("monitor_selected")));
                }
                #[cfg(target_os = "macos")]
                {
                    let display = *sh.display.lock().unwrap();
                    let _ = inj_tx.send((generation, revision, InjectCmd::ReleaseAll { display, reason: "monitor_selected" }));
                }
                if sh.target_window.swap(0, Ordering::AcqRel) != 0 {
                    sh.target_window_changed.store(true, Ordering::Release);
                }
                let changed = select_monitor(&sh, index);
                match changed {
                    // The capture loop reopens and sends the new list itself.
                    Ok(true) => {
                        #[cfg(target_os = "macos")]
                        sh.wake_win_watch();
                        log!("viewer picked display {}", index as u32 + 1);
                    }
                    r => {
                        if let Err(e) = r {
                            log!("{e:#}");
                        }
                        #[cfg(windows)]
                        let _ = wtx.send(crate::monitors::message(&sh.monitors));
                        #[cfg(target_os = "macos")]
                        if let Some((rev, msg)) = crate::monitors::ready_message(&sh.monitors, generation) {
                            let _ = sampled.send((generation, Some(rev), msg));
                        }
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            Msg::SendSas => {
                let r = tokio::task::spawn_blocking(crate::service::request_sas).await;
                let sent = matches!(r, Ok(Ok(())));
                log!("Ctrl+Alt+Del: {}", match r {
                    Ok(Ok(())) => "sent".to_string(),
                    Ok(Err(e)) => format!("{e:#}"),
                    Err(e) => format!("{e}"),
                });
                if !sent {
                    let _ = wtx.send(Msg::Hint { what: crate::proto::HINT_NO_SAS });
                }
            }
            _ => unreachable!("only authorized display operations are enqueued"),
        }
    }
    Ok(())
}

/// Applies the viewer's input until the control stream ends.
/// All `SetThreadDesktop` / `SendInput` / `GetCursorPos` calls are isolated to
/// a dedicated OS thread so Tokio worker threads never have their desktop
/// binding mutated or blocked.
#[allow(clippy::too_many_arguments)]
async fn control_loop(
    ep: &iroh::Endpoint,
    tx: &VideoTx,
    recv: &mut RecvStream,
    sh: &Arc<PipeShared>,
    wtx: &mpsc::UnboundedSender<Msg>,
    sampled: &mpsc::UnboundedSender<(u64, Option<u64>, Msg)>,
    clip: Option<&ClipSync>,
    audio_host: Option<&AudioHost>,
    shared_services: bool,
    vdisplay: Option<&VirtualDisplayManager>,
    privacy: &crate::privacy::PrivacyController,
    peer_id: &str,
    peer_name: &str,
    preferred_spec: Option<VdisplaySpec>,
    conn: &Connection,
    allow_privacy: bool,
    can_unlock: bool,
    read_only: bool,
    lock_keys: bool,
    want_windows: bool,
    supports_vdisplay_memory: bool,
    gamepad_install_seen: &Arc<AtomicBool>,
) -> Result<()> {
    let _session_id = conn.stable_id();
    let init_display = *sh.display.lock().unwrap();
    let (inj_tx, inj_rx) = std::sync::mpsc::channel::<(u64, Option<u64>, InjectCmd)>();
    let inj_tx = Arc::new(inj_tx);
    let touch_peer_deadline = Arc::new(Mutex::new(Instant::now() + TOUCH_PEER_TIMEOUT));
    let peer_deadline = touch_peer_deadline.clone();
    let wtx_gamepad = wtx.clone();
    let touch_output = sh.clone();
    #[cfg(windows)]
    let inject_tag = crate::keys::connection_inject_tag(peer_id, conn)?;
    #[cfg(windows)]
    let ime_session = Arc::new(crate::ime_target::Session::new(conn.clone(), sh.clone(), privacy.clone(), sampled.clone()));
    #[cfg(windows)]
    let ime = Arc::downgrade(&ime_session);
    let inj_thread = std::thread::Builder::new().name("inject".into()).spawn(move || {
        #[cfg(windows)]
        let mut inj = Injector::new(init_display).with_extra_info(inject_tag);
        #[cfg(not(windows))]
        let mut inj = Injector::new(init_display);
        let mut gamepad_host = (shared_services && !read_only).then(|| crate::gamepad::GamepadHost::new(wtx_gamepad));
        let mut last_move_pos: Option<(u16, u16)> = None;
        let mut last_move_at = Instant::now() - Duration::from_secs(1);
        let touch_not_ready = |display| {
            if touch_output.stop.load(Ordering::Relaxed) { Some("shutdown") }
            else if cfg!(windows) && !touch_output.output.permits(touch_output.output.generation()) { Some("display_blocked") }
            else if touch_output.viewer_away.load(Ordering::Relaxed) { Some("viewer_away") }
            else if touch_output.no_display.load(Ordering::Relaxed) { Some("no_display") }
            else if display != *touch_output.display.lock().unwrap() { Some("display_changed") }
            else if !touch_output.monitors.touch_output_ready(display, touch_output.target_window.load(Ordering::Acquire) != 0) { Some("touch_not_ready") }
            else if Instant::now() >= *peer_deadline.lock().unwrap() { Some("peer_timeout") }
            else { None }
        };
        let mut last_touch_check = Instant::now();
        #[cfg(windows)]
        let mut input_generation = touch_output.output.generation();
        #[cfg(windows)]
        let mut left_down = None;
        loop {
            // While fingers are held Windows may switch desktops with no more packets from the tablet.
            // Outside an active gesture the input thread remains fully asleep.
            if inj.touching() && *peer_deadline.lock().unwrap() <= Instant::now() {
                inj.cancel_touch("peer_timeout");
            }
            let (generation, revision, cmd) = if inj.touching() {
                let poll = Duration::from_millis(100);
                if last_touch_check.elapsed() >= poll {
                    let display = *touch_output.display.lock().unwrap();
                    inj.set_display(display);
                    if let Some(reason) = touch_not_ready(display)
                        .or_else(|| (!crate::desktop::user_desktop_shown()).then_some("desktop_not_shown"))
                    {
                        inj.cancel_touch(reason);
                    }
                    last_touch_check = Instant::now();
                }
                if inj.touch_flush_deadline().is_some_and(|at| Instant::now() >= at) {
                    inj.flush_touch_update(&touch_not_ready);
                }
                if inj.touching() {
                    let deadline = *peer_deadline.lock().unwrap();
                    let wait = touch_wait(Instant::now(), last_touch_check + poll, inj.touch_flush_deadline(), deadline);
                    match inj_rx.recv_timeout(wait) {
                        Ok(cmd) => cmd,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    }
                } else if let Ok(cmd) = inj_rx.recv() { cmd } else { break }
            } else if let Ok(cmd) = inj_rx.recv() { cmd } else { break };
            #[cfg(windows)]
            {
                let _ = revision;
                let current = touch_output.output.generation();
                if input_generation != current {
                    left_down = None;
                    inj.release_all("display_changed");
                    inj.refresh_virtual_desktop(true);
                    if let Some(gp) = &mut gamepad_host { gp.release_all(); }
                    input_generation = current;
                }
                if !matches!(cmd, InjectCmd::Unlock { .. }) && !touch_output.output.permits(generation) {
                    continue;
                }
            }
            #[cfg(target_os = "macos")]
            if !matches!(cmd, InjectCmd::ReleaseAll { .. } | InjectCmd::CancelTouch(_) | InjectCmd::GamepadResetNotice)
                && !mac_input_ready(&touch_output, generation, revision)
            {
                inj.release_all("display_changed");
                if let Some(gp) = &mut gamepad_host { gp.release_all(); }
                continue;
            }
            #[cfg(windows)]
            let cmd = if touch_output.no_display.load(Ordering::Acquire) {
                cmd.guard_display(true, *touch_output.display.lock().unwrap())
            } else { cmd };
            match cmd {
                InjectCmd::CancelTouch(reason) => inj.cancel_touch(reason),
                InjectCmd::Touch { display, frame, rejection } => {
                    if let Some(reason) = rejection.or_else(|| touch_not_ready(display)) {
                        inj.cancel_touch(reason);
                        continue;
                    }
                    inj.set_display(display);
                    inj.touch(&frame, &touch_not_ready);
                }
                InjectCmd::Move { display, x, y } => {
                    inj.set_display(display);
                    let moved = last_move_pos.is_none_or(|(px, py)| px.abs_diff(x) > 8 || py.abs_diff(y) > 8);
                    inj.move_to(x, y);
                    last_move_pos = Some((x, y));
                    if moved {
                        last_move_at = Instant::now();
                    }
                }
                InjectCmd::MouseDelta { display, dx, dy } => {
                    inj.set_display(display);
                    inj.move_delta(dx, dy);
                }
                InjectCmd::Button { display, button, down, #[cfg(windows)] seq, #[cfg(windows)] screen } => {
                    inj.set_display(display);
                    // A tap from a touch viewer (one that watches windows) moves the
                    // pointer and clicks at once: let the app see the hover first.
                    // A PC viewer's mouse is already there, so it clicks at once.
                    if want_windows && button == 0 && down && last_move_at.elapsed() < Duration::from_millis(8) {
                        std::thread::sleep(Duration::from_millis(6));
                    }
                    #[cfg(windows)]
                    {
                        // The real up is unconditional; probe failures can only suppress the IME hint.
                        let before = seq.and(left_down.as_ref())
                            .filter(|held| screen.as_ref().is_some_and(|s| s.matches(held)))
                            .and_then(|held| held.point());
                        let inserted = inj.button(button, down);
                        if button == 0 {
                            let current = screen.filter(|s| ime.upgrade().is_some_and(|ctx| ctx.matches(s)));
                            if down {
                                left_down = current.filter(|_| inserted);
                            } else if let Some(s) = crate::ime_target::paired(&mut left_down, current, inserted)
                                && let (Some(seq), Some(point)) = (seq, before)
                                && s.point().is_some_and(|after| after.same_pos(point))
                            {
                                crate::ime_target::submit(ime.clone(), s, point, seq);
                            }
                        }
                    }
                    #[cfg(not(windows))]
                    inj.button(button, down);
                }
                #[cfg(windows)]
                InjectCmd::ImeProbe { seq, x, y, screen } => {
                    if ime.upgrade().is_some_and(|ctx| ctx.matches(&screen))
                        && let Some(hit) = screen.hit_norm(x, y)
                    {
                        crate::ime_target::submit(ime.clone(), screen, hit, seq);
                    }
                }
                InjectCmd::Pen { display, phase, x, y, pressure, tilt_x, tilt_y, flags } => {
                    inj.set_display(display);
                    inj.pen(phase, x, y, pressure, tilt_x, tilt_y, flags);
                }
                InjectCmd::Wheel { display, delta, horizontal } => {
                    inj.set_display(display);
                    inj.wheel(delta, horizontal);
                }
                InjectCmd::LockKeys(mask) => inj.sync_lock_keys(mask),
                InjectCmd::Key { display, scan, down } => {
                    inj.set_display(display);
                    inj.key(scan, down);
                }
                InjectCmd::Text { display, text } => {
                    inj.set_display(display);
                    inj.text(&text);
                }
                InjectCmd::FocusWindow { hwnd, monitors, reply } => {
                    let res = crate::winlist::focus_window_only(hwnd, &monitors)
                        .map(|mon_idx| (mon_idx, crate::winlist::enumerate(&monitors)));
                    let _ = reply.send(res);
                }
                InjectCmd::ListWindows { monitors, reply } => {
                    let _ = reply.send(crate::winlist::enumerate(&monitors));
                }
                InjectCmd::MoveWindowToMonitor { hwnd, monitor, monitors, reply } => {
                    let _ = crate::winlist::move_window_to_monitor(hwnd, monitor, &monitors);
                    let _ = reply.send(crate::winlist::enumerate(&monitors));
                }
                InjectCmd::ReleaseAll { display, reason } => {
                    #[cfg(windows)]
                    { left_down = None; }
                    inj.set_display(display);
                    inj.release_all(reason);
                    if let Some(gp) = &mut gamepad_host { gp.release_all(); }
                }
                InjectCmd::Gamepad(g) => {
                    if let Some(gp) = &mut gamepad_host { gp.apply(g); }
                }
                InjectCmd::GamepadResetNotice => {
                    if let Some(gp) = &mut gamepad_host { gp.reset_driver_notice(); }
                }
                InjectCmd::Cursor { display, reply } => {
                    inj.set_display(display);
                    let _ = reply.send(inj.cursor());
                }
                #[cfg(windows)]
                InjectCmd::Unlock { secret, is_pin, reply } => {
                    let _ = crate::desktop::follow();
                    if !crate::desktop::is_winlogon_desktop() {
                        let code = if crate::desktop::lock_screen_shown() {
                            crate::proto::UNLOCK_CURTAIN_TIMEOUT
                        } else {
                            crate::proto::UNLOCK_NOT_LOCKED
                        };
                        drop(secret);
                        let _ = reply.send(Err(code));
                        continue;
                    }
                    inj.release_all("unlock");
                    // Clear any leftover characters in the credential box (Ctrl+A, Backspace).
                    inj.key(0x1D, true);
                    inj.key(0x1E, true);
                    inj.key(0x1E, false);
                    inj.key(0x1D, false);
                    inj.key(0x0E, true);
                    inj.key(0x0E, false);
                    std::thread::sleep(Duration::from_millis(40));
                    let char_count = secret.0.chars().count();
                    inj.type_unlock_secret(&secret.0);
                    drop(secret);
                    log!("remote unlock: injected {char_count} chars on Winlogon (is_pin={is_pin})");
                    if !is_pin {
                        inj.key(0x1C, true);
                        inj.key(0x1C, false);
                    } else {
                        std::thread::sleep(Duration::from_millis(450));
                        let _ = crate::desktop::follow();
                        if crate::desktop::is_winlogon_desktop() {
                            inj.key(0x1C, true);
                            inj.key(0x1C, false);
                        }
                    }
                    let _ = reply.send(Ok(()));
                }
            }
        }
        inj.release_all("shutdown");
        if let Some(gp) = &mut gamepad_host { gp.release_all(); }
    })?;
    // Display work is ordered, but never awaited by the message reader. A full
    // queue fails closed instead of blocking input or dropping a topology edit.
    let (display_tx, display_rx) = mpsc::channel(32);
    let mut worker = tokio::spawn(display_op_worker(
        display_rx, sh.clone(), conn.clone(), privacy.clone(), wtx.clone(),
        #[cfg(target_os = "macos")] sampled.clone(),
        vdisplay.cloned(), peer_id.to_owned(), peer_name.to_owned(),
        read_only, shared_services, allow_privacy, preferred_spec, supports_vdisplay_memory, inj_tx.clone(),
    ));
    let reader = async {
    let mut probes = tokio::task::JoinSet::new();
    let guard_epoch = Instant::now();
    let mut input_guard = crate::input_guard::InputGuard::new();
    let mut batch_verdict = crate::input_guard::InputVerdict::Accept;
    let mut last_client_key_req: Option<Instant> = None;
    const MIN_CLIENT_KEYFRAME_GAP: Duration = Duration::from_millis(450);
    let result = loop {
        let msg = match read_msg(recv).await {
            Ok(m) => m,
            Err(e) => break Err(e),
        };
        let (msg, _ime_seq) = normalize_ime_up(msg);
        // Only a received peer message renews touch liveness, not a local UPDATE.
        *touch_peer_deadline.lock().unwrap() = Instant::now() + TOUCH_PEER_TIMEOUT;
        if !host_message_allowed(&msg, read_only, allow_privacy) {
            let error = crate::i18n::tr(
                "仅「我的设备」的非只读连接可以更改系统设置",
                "Only a writable connection from My Devices can change system settings",
            );
            let reply = match msg {
                Msg::GamepadDriverInstall => Msg::GamepadDriverStatus {
                    status: crate::proto::GDRIVER_FAILED, error: error.into(),
                },
                #[cfg(target_os = "macos")]
                Msg::VirtualDisplayDriverInstall => Msg::VirtualDisplayError { message: error.into() },
                #[cfg(windows)]
                Msg::VirtualDisplayDriverInstall => Msg::VirtualDisplayDriverStatus {
                    status: VDRIVER_FAILED, error: error.into(),
                },
                Msg::VirtualDisplayCreate { .. } | Msg::VirtualDisplayClose { .. } | Msg::SetMonitorDpi { .. } =>
                    Msg::VirtualDisplayError { message: error.into() },
                Msg::SetPrivacyScreen { .. } => Msg::PrivacyScreenState {
                    on: privacy.is_active(), error: error.into(), allowed: false, physical: privacy.is_physical_active(),
                },
                Msg::Unlock { secret, .. } => {
                    drop(WipeString(secret));
                    Msg::UnlockResult { ok: false, reason: crate::proto::UNLOCK_DISABLED }
                }
                _ => continue,
            };
            let _ = wtx.send(reply);
            continue;
        }
        if matches!(msg, Msg::VirtualDisplayCreate { .. } | Msg::VirtualDisplayClose { .. }
            | Msg::VirtualDisplayDriverInstall | Msg::SetPrivacyScreen { .. } | Msg::SetMonitorDpi { .. }
            | Msg::SelectMonitor { .. })
            || (!cfg!(target_os = "macos") && matches!(msg, Msg::SendSas))
        {
            if matches!(msg, Msg::SelectMonitor { .. }) {
                last_client_key_req = None;
            }
            // Pin the already-confirmed Mac source before the queued hold makes
            // the capture pipeline invalidate its current ready revision.
            #[cfg(target_os = "macos")]
            if matches!(msg, Msg::SetPrivacyScreen { on: true, .. }) && !sh.monitors.pin_for_privacy(sh.output.generation()) {
                let error = crate::i18n::tr("显示来源尚未确认，请等画面出现后再开启隐私屏。",
                    "Display not confirmed. Wait for the first frame before enabling privacy mode.");
                let _ = wtx.send(Msg::PrivacyScreenState { on: privacy.is_active(), error: error.into(), allowed: allow_privacy, physical: false });
                continue;
            }
            enqueue_display(&display_tx, &sh.output, msg)?;
            continue;
        }
        let generation = sh.output.generation();
        #[cfg(windows)]
        let revision = None;
        #[cfg(target_os = "macos")]
        let revision = crate::monitors::ready(&sh.monitors, generation);
        let display = *sh.display.lock().unwrap();
        // A queued input command cannot cross a privacy fence, even if the
        // injector wakes only after the display is visible again.
        let send_input = |cmd: InjectCmd| {
            #[cfg(windows)]
            let cmd = cmd.guard_display(sh.no_display.load(Ordering::Acquire), display);
            #[cfg(windows)]
            if matches!(cmd, InjectCmd::CancelTouch(_) | InjectCmd::ReleaseAll { .. }) {
                ime_session.invalidate();
            }
            inj_tx.send((generation, revision, cmd))
        };
        match msg {
            Msg::InputTick { ms } => {
                let recv_ms = guard_epoch.elapsed().as_millis() as u64;
                batch_verdict = input_guard.check(ms, recv_ms);
                if matches!(batch_verdict, crate::input_guard::InputVerdict::Drop { release_all: true }) {
                    log!("stale input (>2 s late): dropping buffered events and releasing held keys");
                    let _ = send_input(InjectCmd::ReleaseAll { display, reason: "stale_input" });
                }
            }
            Msg::TouchFrame(frame) if !read_only => {
                let reason = if !matches!(batch_verdict, crate::input_guard::InputVerdict::Accept) { Some("stale_input") }
                    else if sh.viewer_away.load(Ordering::Relaxed) { Some("viewer_away") }
                    else if frame.contacts().is_empty() { Some("empty_frame") }
                    else { None };
                if reason.is_none() {
                    sh.mark_pointer_inject();
                }
                let _ = send_input(InjectCmd::Touch { display, frame, rejection: reason });
            }
            Msg::MouseMove { x, y } => {
                if matches!(batch_verdict, crate::input_guard::InputVerdict::Accept) {
                    sh.mark_pointer_inject();
                    let _ = send_input(InjectCmd::Move { display, x, y });
                }
            }
            Msg::MouseDelta { dx, dy } => {
                if matches!(batch_verdict, crate::input_guard::InputVerdict::Accept) {
                    sh.mark_pointer_inject();
                    let _ = send_input(InjectCmd::MouseDelta { display, dx, dy });
                }
            }
            Msg::MouseButton { button, down } => {
                if matches!(batch_verdict, crate::input_guard::InputVerdict::Accept) {
                    sh.mark_pointer_inject();
                    let _ = send_input(InjectCmd::Button { display, button, down,
                        #[cfg(windows)] seq: _ime_seq,
                        #[cfg(windows)] screen: (button == 0 && (down || _ime_seq.is_some()))
                            .then(|| ime_session.screen(generation, display)).flatten(),
                    });
                }
            }
            #[cfg(windows)]
            Msg::ImeProbe { seq, x, y } => {
                if matches!(batch_verdict, crate::input_guard::InputVerdict::Accept)
                    && let Some(screen) = ime_session.screen(generation, display)
                {
                    let _ = send_input(InjectCmd::ImeProbe { seq, x, y, screen });
                }
            }
            Msg::Pen { phase, x, y, pressure, tilt_x, tilt_y, flags } => {
                if matches!(batch_verdict, crate::input_guard::InputVerdict::Accept) {
                    sh.mark_pointer_inject();
                    let _ = send_input(InjectCmd::Pen { display, phase, x, y, pressure, tilt_x, tilt_y, flags });
                }
            }
            Msg::Wheel { delta, horizontal } => {
                if matches!(batch_verdict, crate::input_guard::InputVerdict::Accept) {
                    sh.mark_pointer_inject();
                    let _ = send_input(InjectCmd::Wheel { display, delta, horizontal });
                }
            }
            Msg::LockKeys { mask } if lock_keys && mask & !7 == 0 => {
                if matches!(batch_verdict, crate::input_guard::InputVerdict::Accept) {
                    let _ = send_input(InjectCmd::LockKeys(mask));
                }
            }
            Msg::Key { scan, down } => {
                if matches!(batch_verdict, crate::input_guard::InputVerdict::Accept) {
                    let _ = send_input(InjectCmd::Key { display, scan, down });
                }
            }
            Msg::TextInput { text } => {
                if matches!(batch_verdict, crate::input_guard::InputVerdict::Accept) && !text.is_empty() {
                    let _ = send_input(InjectCmd::Text { display, text });
                }
            }
            Msg::GamepadState(g) => {
                if shared_services && !read_only && matches!(batch_verdict, crate::input_guard::InputVerdict::Accept) {
                    let _ = send_input(InjectCmd::Gamepad(g));
                }
            }
            Msg::GamepadDriverInstall if shared_services => {
                gamepad_install_seen.store(true, Ordering::Release);
                if crate::gamepad::driver_installed() {
                    let _ = send_input(InjectCmd::GamepadResetNotice);
                    let _ = wtx.send(Msg::GamepadDriverStatus {
                        status: crate::proto::GDRIVER_INSTALLED,
                        error: String::new(),
                    });
                } else if crate::gamepad::is_driver_installing() {
                    let _ = wtx.send(Msg::GamepadDriverStatus {
                        status: crate::proto::GDRIVER_INSTALLING,
                        error: String::new(),
                    });
                } else {
                    let _ = wtx.send(Msg::GamepadDriverStatus {
                        status: crate::proto::GDRIVER_INSTALLING,
                        error: String::new(),
                    });
                    let wtx_clone = wtx.clone();
                    // Installation may outlive this session; it must not keep the injector alive.
                    let inj_tx_weak = Arc::downgrade(&inj_tx);
                    tokio::spawn(async move {
                        match crate::gamepad::install_driver().await {
                            Ok(()) => {
                                if let Some(inj_tx) = inj_tx_weak.upgrade() {
                                    let _ = inj_tx.send((generation, revision, InjectCmd::GamepadResetNotice));
                                }
                                let _ = wtx_clone.send(Msg::GamepadDriverStatus {
                                    status: crate::proto::GDRIVER_INSTALLED,
                                    error: String::new(),
                                });
                            }
                            Err(e) => {
                                let _ = wtx_clone.send(Msg::GamepadDriverStatus {
                                    status: crate::proto::GDRIVER_FAILED,
                                    error: format!("{e:#}"),
                                });
                            }
                        }
                    });
                }
            }
            Msg::FocusWindow { hwnd } if shared_services => {
                let _ = send_input(InjectCmd::CancelTouch("focus_changed"));
                if hwnd == 0 {
                    if sh.target_window.swap(0, Ordering::AcqRel) != 0 {
                        log!("viewer exited single-window mode: returning to full display");
                        sh.target_window_changed.store(true, Ordering::Release);
                    }
                } else {
                    let monitors = crate::monitors::snapshot(&sh.monitors);
                    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                    if send_input(InjectCmd::FocusWindow { hwnd, monitors, reply: reply_tx })
                        .is_ok()
                        && let Ok(Some((mon_idx, list))) = reply_rx.await
                    {
                        // The focus query used the old roster. Never use its index after a topology change.
                        #[cfg(target_os = "macos")]
                        if !mac_input_ready(sh, generation, revision) { continue; }
                        if sh.target_window.swap(0, Ordering::AcqRel) != 0 {
                            sh.target_window_changed.store(true, Ordering::Release);
                        }
                        match select_monitor(sh, mon_idx) {
                            Ok(true) => {
                                log!(
                                    "viewer focused window 0x{hwnd:x} on display {} (switching monitor)",
                                    mon_idx as u32 + 1
                                );
                                // Re-enumerate instead of forwarding the pre-switch list.
                                sh.wake_win_watch();
                                continue;
                            }
                            Ok(false) => {
                                #[cfg(windows)]
                                let _ = wtx.send(crate::monitors::message(&sh.monitors));
                                #[cfg(target_os = "macos")]
                                if let Some((rev, msg)) = crate::monitors::ready_message(&sh.monitors, generation) {
                                    let _ = sampled.send((generation, Some(rev), msg));
                                }
                                log!(
                                    "viewer focused window 0x{hwnd:x} on display {}",
                                    mon_idx as u32 + 1
                                );
                            }
                            Err(e) => {
                                log!(
                                    "focus window 0x{hwnd:x}: failed to select display {}: {e:#}",
                                    mon_idx as u32 + 1
                                );
                            }
                        }
                        let _ = sampled.send((generation, revision, Msg::Windows { list }));
                    }
                }
            }

            Msg::SetLockOnDisconnect { on } => {
                if allow_privacy {
                    let mut r = SESSIONS.lock().unwrap();
                    if r.entries.iter().any(|e| e.conn.stable_id() == conn.stable_id() && e.conn.close_reason().is_none()
                        && e.desktop.as_ref().is_some_and(|(p, w)| p == peer_id && *w != Window::Scoped)) {
                        r.set_lock_on_disconnect(peer_id, on);
                    }
                    log!("privacy: lock-on-disconnect set to {on}");
                }
            }
            Msg::ReleaseAll => {
                let _ = send_input(InjectCmd::ReleaseAll { display, reason: "viewer_release_all" });
            }
            Msg::Throttle { fps } if fps == crate::proto::THROTTLE_AWAY => {
                let _ = send_input(InjectCmd::CancelTouch("viewer_away"));
                if !sh.viewer_away.swap(true, Ordering::Relaxed) {
                    log!("viewer went to the background: picture paused");
                }
            }
            Msg::Throttle { fps } => {
                if sh.viewer_away.swap(false, Ordering::Relaxed) {
                    // Its clock may not have run while it slept: the next tick starts anew.
                    input_guard = crate::input_guard::InputGuard::new();
                    batch_verdict = crate::input_guard::InputVerdict::Accept;
                    sh.wake_win_watch();
                    log!("viewer is back: picture goes on");
                }
                let prev = sh.throttle_fps.swap(fps, Ordering::Relaxed);
                if prev != fps {
                    if fps > 0 {
                        log!("viewer minimized: throttling capture to {fps} fps (keeping encoder)");
                    } else {
                        log!("viewer restored: resuming full frame rate");
                    }
                }
            }
            Msg::WatchWindows { mode } => {
                sh.set_win_watch_mode(mode);
                if !want_windows && mode >= crate::proto::WIN_WATCH_LIST {
                    let monitors = crate::monitors::snapshot(&sh.monitors);
                    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                    if send_input(InjectCmd::ListWindows { monitors, reply: reply_tx }).is_ok()
                        && let Ok(list) = reply_rx.await
                    {
                        let _ = sampled.send((generation, revision, Msg::Windows { list }));
                    }
                }
            }
            Msg::MoveWindowToMonitor { hwnd, monitor } if shared_services => {
                if !read_only && hwnd != 0 {
                    let monitors = crate::monitors::snapshot(&sh.monitors);
                    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                    if send_input(InjectCmd::MoveWindowToMonitor { hwnd, monitor, monitors, reply: reply_tx })
                        .is_ok()
                        && let Ok(list) = reply_rx.await
                    {
                        log!("moved window 0x{hwnd:x} onto display {}", monitor as u32 + 1);
                        let _ = sampled.send((generation, revision, Msg::Windows { list }));
                    }
                }
            }
            Msg::NeedKey { epoch } => {
                if epoch == 0 {
                    let now = Instant::now();
                    if last_client_key_req.is_none_or(|prev| now.duration_since(prev) >= MIN_CLIENT_KEYFRAME_GAP) {
                        last_client_key_req = Some(now);
                        tx.on_need_key(0);
                    }
                } else {
                    tx.on_need_key(epoch);
                }
            }
            Msg::KeyReady { epoch, frame } => {
                tx.on_key_ready(epoch, frame);
            }
            Msg::PathEpoch { epoch, path_id } => {
                let ok = ep.apply_path_nomination(conn, iroh::endpoint::PathId::from(path_id), None).await;
                if ok {
                    tx.set_path_epoch(u64::from(epoch));
                }
                let _ = wtx.send(Msg::PathEpochAck { epoch, ok });
            }
            Msg::SetCodec { hevc, yuv444, epoch } => sh.set_codec(hevc, yuv444, epoch),
            Msg::Quality(q) => {
                let mut cur = sh.quality.lock().unwrap();
                if *cur != q {
                    log!("viewer wants the picture {q:?}");
                    *cur = q;
                    sh.quality_changed.store(true, Ordering::Release);
                }
            }
            // A Mac has no Ctrl+Alt+Del; its counterpart is Force Quit, ⌥⌘Esc
            // (Alt+Ctrl+Esc to the injector, which maps Ctrl to ⌘).
            #[cfg(target_os = "macos")]
            Msg::SendSas => {
                if !read_only {
                    for (scan, down) in [(0x38, true), (0x1D, true), (0x01, true), (0x01, false), (0x1D, false), (0x38, false)] {
                        let _ = send_input(InjectCmd::Key { display, scan, down });
                    }
                }
            }
            #[cfg(windows)]
            Msg::Unlock { secret, is_pin, auto } => {
                let secret = WipeString(secret);
                if !can_unlock {
                    let _ = wtx.send(Msg::UnlockResult { ok: false, reason: crate::proto::UNLOCK_DISABLED });
                    continue;
                }
                if secret.0.is_empty() || secret.0.len() > 256 {
                    let _ = wtx.send(Msg::UnlockResult { ok: false, reason: crate::proto::UNLOCK_INVALID });
                    continue;
                }
                {
                    let mut rate = unlock_rate().lock().unwrap();
                    let blocked = rate.in_flight
                        || (auto && rate.auto_attempted_while_locked)
                        || (!auto && rate.last_manual_at.is_some_and(|t| t.elapsed() < Duration::from_secs(3)));
                    if blocked {
                        let _ = wtx.send(Msg::UnlockResult { ok: false, reason: crate::proto::UNLOCK_RATE_LIMITED });
                        continue;
                    }
                    rate.in_flight = true;
                    if !auto {
                        rate.last_manual_at = Some(Instant::now());
                    }
                }
                let inj_tx = inj_tx.clone();
                let wtx = wtx.clone();
                let sh = sh.clone();
                tokio::spawn(async move {
                    struct InFlightGuard;
                    impl Drop for InFlightGuard {
                        fn drop(&mut self) {
                            unlock_rate().lock().unwrap().in_flight = false;
                        }
                    }
                    let _guard = InFlightGuard;
                    let locked = tokio::task::spawn_blocking(crate::desktop::lock_screen_shown)
                        .await
                        .unwrap_or(false);
                    if !locked {
                        unlock_rate().lock().unwrap().auto_attempted_while_locked = false;
                        let _ = wtx.send(Msg::UnlockResult { ok: true, reason: crate::proto::UNLOCK_NOT_LOCKED });
                        return;
                    }
                    let _ = tokio::task::spawn_blocking(crate::power::wake_screen).await;
                    // Always send SAS to dismiss the Windows 10/11 lock screen curtain and focus
                    // the PIN/password box even if the active desktop is already Winlogon.
                    let _ = tokio::task::spawn_blocking(crate::service::request_sas).await;
                    let deadline = Instant::now() + Duration::from_millis(2500);
                    let mut ready = false;
                    while Instant::now() < deadline {
                        let (still_locked, winlogon) = tokio::task::spawn_blocking(|| {
                            (crate::desktop::lock_screen_shown(), crate::desktop::is_winlogon_desktop())
                        })
                        .await
                        .unwrap_or((true, false));
                        if !still_locked {
                            unlock_rate().lock().unwrap().auto_attempted_while_locked = false;
                            let _ = wtx.send(Msg::UnlockResult { ok: true, reason: crate::proto::UNLOCK_NOT_LOCKED });
                            return;
                        }
                        if winlogon {
                            ready = true;
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    if !ready {
                        log!("remote unlock: Winlogon desktop did not appear within 2.5 s");
                        let _ = wtx.send(Msg::UnlockResult { ok: false, reason: crate::proto::UNLOCK_CURTAIN_TIMEOUT });
                        return;
                    }
                    // Allow the lock screen curtain animation to finish, then ensure the
                    // requested PIN/password box is shown and focused (switching away from
                    // Fingerprint / Face / mismatched tiles via Winlogon UIA if needed).
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    let prep = tokio::task::spawn_blocking(move || {
                        crate::winlogon_ui::prepare_credential_input(is_pin)
                    })
                    .await
                    .unwrap_or(crate::winlogon_ui::PrepareOutcome::Fallback);
                    if prep == crate::winlogon_ui::PrepareOutcome::NotWinlogon {
                        if !tokio::task::spawn_blocking(crate::desktop::lock_screen_shown)
                            .await
                            .unwrap_or(true)
                        {
                            unlock_rate().lock().unwrap().auto_attempted_while_locked = false;
                            let _ = wtx.send(Msg::UnlockResult { ok: true, reason: crate::proto::UNLOCK_NOT_LOCKED });
                            return;
                        }
                    }
                    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                    let cur_gen = sh.output.generation();
                    if inj_tx.send((cur_gen, None, InjectCmd::Unlock { secret, is_pin, reply: reply_tx })).is_err() {
                        let _ = wtx.send(Msg::UnlockResult { ok: false, reason: crate::proto::UNLOCK_DISABLED });
                        return;
                    }
                    match reply_rx.await {
                        Ok(Ok(())) => {}
                        Ok(Err(code)) => {
                            let ok = code == crate::proto::UNLOCK_NOT_LOCKED;
                            if ok {
                                unlock_rate().lock().unwrap().auto_attempted_while_locked = false;
                            }
                            let _ = wtx.send(Msg::UnlockResult { ok, reason: code });
                            return;
                        }
                        Err(_) => {
                            if auto {
                                unlock_rate().lock().unwrap().auto_attempted_while_locked = true;
                            }
                            let _ = wtx.send(Msg::UnlockResult { ok: false, reason: crate::proto::UNLOCK_DISABLED });
                            return;
                        }
                    }
                    let verify_deadline = Instant::now() + Duration::from_millis(3500);
                    let mut unlocked = false;
                    while Instant::now() < verify_deadline {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        if !tokio::task::spawn_blocking(crate::desktop::lock_screen_shown)
                            .await
                            .unwrap_or(true)
                        {
                            unlocked = true;
                            break;
                        }
                    }
                    if unlocked {
                        unlock_rate().lock().unwrap().auto_attempted_while_locked = false;
                        log!("remote unlock succeeded (auto={auto})");
                        let _ = wtx.send(Msg::UnlockResult { ok: true, reason: crate::proto::UNLOCK_OK });
                        let _ = wtx.send(Msg::LockState { locked: false, can_unlock });
                    } else {
                        if auto {
                            unlock_rate().lock().unwrap().auto_attempted_while_locked = true;
                        }
                        log!("remote unlock: session still locked after attempt (auto={auto})");
                        let _ = wtx.send(Msg::UnlockResult { ok: false, reason: crate::proto::UNLOCK_STILL_LOCKED });
                    }
                });
            }
            #[cfg(not(windows))]
            Msg::Unlock { secret, .. } => {
                let _ = can_unlock;
                drop(WipeString(secret));
                let _ = wtx.send(Msg::UnlockResult { ok: false, reason: crate::proto::UNLOCK_DISABLED });
            }
            Msg::Ping { t_us } => {
                let _ = wtx.send(Msg::Pong { t_us });
            }
            Msg::Probe { x, y } => {
                let _ = send_input(InjectCmd::Move { display, x, y });
                while let Some(result) = probes.try_join_next() { result?; }
                if probes.len() >= 32 { anyhow::bail!("too many outstanding cursor probes"); }
                let (inj, sampled) = (inj_tx.clone(), sampled.clone());
                probes.spawn(async move {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let (reply, rx) = tokio::sync::oneshot::channel();
                    if inj.send((generation, revision, InjectCmd::Cursor { display, reply })).is_ok()
                        && let Ok((x, y)) = rx.await {
                        let _ = sampled.send((generation, revision, Msg::ProbeReply { x, y }));
                    }
                });
            }
            Msg::ClipOffer { seq, .. } => {
                if let Some(c) = clip {
                    c.on_offer(seq);
                }
            }
            Msg::Audio(cfg) => {
                if let Some(host) = audio_host { host.configure(cfg); }
            }
            _ => {}
        }
    };
    result
    };
    let result = tokio::select! {
        read = reader => {
            sh.output.close();
            drop(display_tx);
            worker.await.map_err(anyhow::Error::from).and_then(|r| r).and(read)
        }
        display = &mut worker => {
            sh.output.close();
            display.map_err(anyhow::Error::from).and_then(|r| r)
        }
    };
    #[cfg(windows)]
    ime_session.close();
    drop(inj_tx);
    let _ = tokio::task::spawn_blocking(move || inj_thread.join()).await;
    // The viewer closing its window ends the stream; that is a normal exit.
    match result {
        Err(e) if format!("{e:#}").contains("closed") => Ok(()),
        r => r,
    }
}

#[cfg(test)]
mod tests {
    use super::{Msg, NoDisplayHints, host_message_allowed};

    #[test]
    fn queued_privacy_on_is_held_before_the_worker_polls() {
        let out = std::sync::Arc::new(crate::video_tx::OutputFence::default());
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        super::enqueue_display(&tx, &out, Msg::SetPrivacyScreen { on: false, prefer_physical: false }).unwrap();
        super::enqueue_display(&tx, &out, Msg::SetPrivacyScreen { on: true, prefer_physical: false }).unwrap();
        assert!(!out.permits(out.generation()));
        assert!(matches!(rx.try_recv().unwrap(), (Msg::SetPrivacyScreen { on: false, .. }, None)));
        assert!(out.block());
        out.resume();
        assert!(!out.permits(out.generation()));
        let (msg, hold) = rx.try_recv().unwrap();
        assert!(matches!(msg, Msg::SetPrivacyScreen { on: true, .. }));
        assert!(out.block());
        drop(hold);
        assert!(!out.permits(out.generation()));
        assert!(out.resume_verified(out.generation(), true));
        assert!(out.permits(out.generation()));
        drop(rx);
        assert!(super::enqueue_display(&tx, &out, Msg::SetPrivacyScreen { on: true, prefer_physical: false }).is_err());
        assert!(!out.permits(out.generation()));
    }

    #[test]
    fn stream_workers_stop_wake_and_join_after_partial_start_or_normal_shutdown() {
        use super::{Arc, Ordering, PipeShared, StreamWorkers};
        use std::{sync::atomic::AtomicUsize, time::Duration};
        for count in 1..=3 {
            let sh = Arc::new(PipeShared::default());
            let done = Arc::new(AtomicUsize::new(0));
            let start = || -> std::io::Result<()> {
                let mut workers = StreamWorkers::new(sh.clone());
                for name in ["capture", "cursor", "windows"].into_iter().take(count) {
                    let (sh, done) = (sh.clone(), done.clone());
                    workers.spawn(name, move || {
                        let (lock, cv) = &sh.win_watch_wake;
                        let _ = cv.wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(2),
                            |_| !sh.stop.load(Ordering::Acquire));
                        if sh.stop.load(Ordering::Acquire) { done.fetch_add(1, Ordering::Release); }
                    })?;
                }
                if count < 3 { return Err(std::io::Error::other("synthetic next spawn failure")); }
                workers.signal_stop();
                workers.join();
                Ok(())
            };
            assert_eq!(start().is_err(), count < 3);
            assert!(sh.stop.load(Ordering::Acquire));
            assert_eq!(*sh.win_watch_wake.0.lock().unwrap(), 1);
            assert_eq!(done.load(Ordering::Acquire), count);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_private_preflight_only_wakes_for_pending_then_rechecks() {
        use std::time::{Duration, Instant};
        let ready = || vec![crate::proto::MonitorDesc { id: "main".into(), ..Default::default() }];
        for (sample, enabled, expected) in [
            (Ok(ready()), false, 1), (Ok(Vec::new()), true, 0),
            (Err(anyhow::anyhow!("query failed")), true, 0),
            (Err(crate::monitors::DisplayPending.into()), false, 0),
        ] {
            let mut first = Some(sample);
            let list = super::mac_private_preflight(
                || first.take().expect("unexpected extra probe"), || enabled, || false,
                |_| panic!("unexpected wake"), Instant::now, |_| panic!("unexpected poll"));
            assert_eq!(list.len(), expected);
        }
        let wakes = std::cell::Cell::new(0);
        let mut probes = 0;
        let list = super::mac_private_preflight(|| {
            probes += 1;
            if probes < 3 { Err(crate::monitors::DisplayPending.into()) } else { Ok(ready()) }
        }, || true, || false, |hold| {
            assert_eq!(hold, Duration::from_secs(10));
            wakes.set(wakes.get() + 1);
        }, Instant::now, |_| {});
        assert_eq!((wakes.get(), probes), (1, 3));
        assert!(super::private_target_ready(Some("main"), &list));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_private_preflight_stops_on_toggle_disconnect_or_deadline() {
        use std::{cell::Cell, time::{Duration, Instant}};
        for reason in ["off", "closed", "timeout"] {
            let start = Instant::now();
            let now = Cell::new(start);
            let mut probes = 0;
            let wakes = Cell::new(0);
            let list = super::mac_private_preflight(
                || { probes += 1; Err(crate::monitors::DisplayPending.into()) },
                || reason != "off" || now.get() == start,
                || reason == "closed" && now.get() != start,
                |_| wakes.set(wakes.get() + 1),
                || now.get(), |d| now.set(now.get() + d),
            );
            assert!(list.is_empty());
            assert_eq!(wakes.get(), 1);
            if reason == "timeout" {
                assert_eq!(now.get() - start, Duration::from_secs(4));
                assert_eq!(probes, 20);
            } else {
                assert_eq!(probes, 1);
            }
        }
    }

    #[test]
    fn ime_target_normalized_up_still_requires_write_access() {
        let (up, ticket) = super::normalize_ime_up(Msg::ImeTapUp { seq: 17 });
        assert!(matches!(up, Msg::MouseButton { button: 0, down: false }));
        assert_eq!(ticket, Some(17));
        assert!(!host_message_allowed(&up, true, true));
        assert!(host_message_allowed(&up, false, false));
        assert!(super::normalize_ime_up(up).1.is_none());
    }

    #[test]
    #[cfg(windows)]
    fn no_display_queue_rejects_older_confirmed_absence() {
        let mut hints = NoDisplayHints::default();
        let first = std::time::Instant::now();
        let second = first + std::time::Duration::from_secs(3);
        for ticket in [first, second] {
            assert!(hints.reserve(true));
            hints.tickets.push_back(ticket);
        }
        assert!(!hints.take_current(Some(second)));
        assert!(!hints.reserve(false));
        assert!(hints.take_current(Some(second)));
        hints.finish(true);
        assert!(!hints.reserve(false));
    }

    #[test]
    fn no_display_retries_once_after_either_recovery_check() {
        use super::{AtomicBool, Ordering};
        for during_placeholder in [false, true] {
            let no_display = AtomicBool::new(during_placeholder);
            let mut hints = NoDisplayHints::default();
            assert!(hints.reserve(true));
            assert!(!hints.reserve(false));
            if during_placeholder {
                assert!(!hints.discard_if_recovered(&no_display));
                no_display.store(false, Ordering::Release);
            }
            assert!(hints.discard_if_recovered(&no_display));
            no_display.store(true, Ordering::Release);
            assert!(hints.reserve(false));
            assert!(!hints.reserve(false));
            assert!(!hints.discard_if_recovered(&no_display));
            hints.finish(true);
            assert!(!hints.reserve(false));
        }
    }

    #[test]
    fn no_display_retry_depends_only_on_the_latest_queued_hint() {
        for older_written in [false, true] {
            for newer_written in [false, true] {
                let mut hints = NoDisplayHints::default();
                assert!(hints.reserve(true));
                assert!(hints.reserve(true)); // NO_DISPLAY -> NONE or RDP -> NO_DISPLAY
                hints.finish(older_written);
                assert!(!hints.reserve(false));
                hints.finish(newer_written);
                assert_eq!(hints.reserve(false), !newer_written);
                assert!(!hints.reserve(false));
            }
        }
    }

    #[test]
    fn touch_wait_does_not_schedule_a_heartbeat_past_peer_expiry() {
        use super::{Duration, Instant, TOUCH_PEER_TIMEOUT, touch_wait};

        let start = Instant::now();
        let now = start + Duration::from_millis(980);
        let heartbeat = now + Duration::from_millis(50);
        let poll = now + Duration::from_millis(100);
        let deadline = start + TOUCH_PEER_TIMEOUT;
        assert_eq!(touch_wait(now, poll, Some(heartbeat), deadline), Duration::from_millis(20));
        assert_eq!(touch_wait(deadline, poll, Some(heartbeat), deadline), Duration::ZERO);
        // A current ping permits the next stationary heartbeat without a touch packet.
        assert_eq!(touch_wait(now, poll, Some(heartbeat), now + TOUCH_PEER_TIMEOUT), Duration::from_millis(50));
    }

    #[test]
    fn view_only_blocks_input_and_maintenance_requires_host_grant() {
        for msg in [
            Msg::VirtualDisplayCreate { width: 1920, height: 1080, hz: 60, dpi_percent: 100, auto: false },
            Msg::VirtualDisplayClose { id: "a".into() },
            Msg::VirtualDisplayDriverInstall,
            Msg::SetMonitorDpi { monitor_id: "a".into(), dpi_percent: 125 },
            Msg::GamepadDriverInstall,
            Msg::SetPrivacyScreen { on: false, prefer_physical: false },
            Msg::Unlock { secret: String::new(), is_pin: true, auto: true },
        ] {
            for (ro, grant) in [(false, false), (true, false), (true, true), (false, true)] {
                assert_eq!(host_message_allowed(&msg, ro, grant), !ro && grant);
            }
        }
        assert!(host_message_allowed(&Msg::NeedKey { epoch: 1 }, true, false));
        assert!(host_message_allowed(&Msg::KeyReady { epoch: 1, frame: 7 }, true, false));
        assert!(host_message_allowed(&Msg::PathEpoch { epoch: 1, path_id: 2 }, true, false));
        assert!(host_message_allowed(&Msg::SetCodec { hevc: false, yuv444: false, epoch: 2 }, true, false));
        assert!(!host_message_allowed(&Msg::SendSas, true, false));
        assert!(!host_message_allowed(&Msg::Key { scan: 1, down: true }, true, false));
        assert!(!host_message_allowed(&Msg::Probe { x: 1, y: 1 }, true, false));
    }

    #[cfg(windows)]
    #[test]
    fn issue11_headless_auto_privacy_never_precreates_an_auto_display() {
        use super::{DisplayKind, VdisplayHello, VdisplaySpec, headless_target};
        let mut hello = VdisplayHello {
            auto_spec: VdisplaySpec { width: 1920, ..Default::default() },
            saved_spec: VdisplaySpec { width: 2560, ..Default::default() },
            ..Default::default()
        };
        for (mode, expected) in [(0, None), (1, Some(hello.auto_spec)), (2, Some(hello.saved_spec)), (3, None)] {
            hello.auto_mode = mode;
            hello.auto_privacy = false;
            assert_eq!(headless_target(&hello, None), expected.map(|s| (DisplayKind::Auto, s)));
            hello.auto_privacy = true;
            assert_eq!(headless_target(&hello, None), None);
            assert_eq!(headless_target(&hello, Some(hello.saved_spec)), Some((DisplayKind::Temporary, hello.saved_spec)));
        }
    }

    #[cfg(windows)]
    #[test]
    fn issue11_rdp_exit_reopens_without_unpinning_the_private_target() {
        use super::{HINT_NO_DISPLAY, HINT_NONE, HINT_RDP, PipeShared, apply_hint_change};
        let sh = PipeShared::default();
        sh.monitors.protect("private".into(), false);
        apply_hint_change(&sh, HINT_NONE, HINT_RDP);
        assert!(!crate::monitors::switch_pending(&sh.monitors));
        apply_hint_change(&sh, HINT_RDP, HINT_NO_DISPLAY);
        assert!(crate::monitors::switch_pending(&sh.monitors));
        assert!(sh.monitors.requires_exact_output());
    }

    #[test]
    fn clearing_elevated_hint_does_not_force_keyframe() {
        use super::{HINT_ELEVATED, HINT_NO_DISPLAY, HINT_NONE, Ordering, PipeShared, apply_hint_change};
        let sh = PipeShared::default();
        sh.want_key.store(false, Ordering::Relaxed);
        apply_hint_change(&sh, HINT_NONE, HINT_ELEVATED);
        assert!(!sh.want_key.load(Ordering::Relaxed));

        apply_hint_change(&sh, HINT_ELEVATED, HINT_NONE);
        assert!(!sh.want_key.load(Ordering::Relaxed));

        apply_hint_change(&sh, crate::proto::HINT_UAC, HINT_ELEVATED);
        assert!(sh.want_key.load(Ordering::Relaxed));

        sh.want_key.store(false, Ordering::Relaxed);
        apply_hint_change(&sh, HINT_NO_DISPLAY, HINT_NONE);
        assert!(sh.want_key.load(Ordering::Relaxed));
    }

    #[cfg(windows)]
    #[test]
    fn private_start_requires_exact_target_and_no_physical_output() {
        let monitor = |id: &str, is_virtual| crate::proto::MonitorDesc {
            id: id.into(), is_virtual, ..Default::default()
        };
        assert!(super::private_target_ready(Some("target"), &[monitor("other", true), monitor("target", true)]));
        assert!(!super::private_target_ready(Some("target"), &[]));
        assert!(!super::private_target_ready(None, &[monitor("other", true)]));
        assert!(!super::private_target_ready(Some("target"), &[monitor("other", true)]));
        assert!(!super::private_target_ready(Some("target"), &[monitor("target", true), monitor("physical", false)]));
    }

    /// A Mac's privacy screen covers its real displays and answers no target ("").
    #[cfg(not(windows))]
    #[test]
    fn mac_private_start_takes_any_real_display() {
        let monitor = |id: &str| crate::proto::MonitorDesc { id: id.into(), ..Default::default() };
        assert!(super::private_target_ready(Some(""), &[monitor("built-in"), monitor("external")]));
        assert!(super::private_target_ready(Some("external"), &[monitor("built-in"), monitor("external")]));
        assert!(!super::private_target_ready(Some(""), &[]));
        assert!(!super::private_target_ready(None, &[monitor("built-in")]));
    }

    #[tokio::test]
    async fn reconnect_from_same_session_key_replaces_old_session() {
        use crate::sessions::{SessionRegistry, Window::*};
        let (_host, _viewer, pairs) = crate::sessions::window_links(6).await;
        let mut r = SessionRegistry::new();
        for (i, role) in [Primary, Detached, Detached].into_iter().enumerate() {
            r.register(&pairs[i].1, 7, "device", role);
        }
        r.register(&pairs[3].1, 8, "other", Primary);
        r.track(&pairs[4].1, 0); // independent file/term use of the same endpoint
        r.register(&pairs[5].1, 7, "device", Primary);
        let reason = tokio::time::timeout(std::time::Duration::from_secs(3), pairs[0].0.closed()).await.unwrap();
        assert!(matches!(reason, iroh::endpoint::ConnectionError::ApplicationClosed(a)
            if a.error_code.into_inner() == u64::from(crate::net::CLOSE_REPLACED)));
        assert_eq!(r.count(), 5);
        for (client, host) in &pairs[1..] { assert!(client.close_reason().is_none() && host.close_reason().is_none()); }
    }

    #[test]
    fn clean_viewer_close_distinguishes_intentional_disconnect_from_drops() {
        use iroh::endpoint::{ApplicationClose, ConnectionError, VarInt};

        let app_close = |code: u32, reason: &'static [u8]| {
            ConnectionError::ApplicationClosed(ApplicationClose {
                error_code: VarInt::from_u32(code),
                reason: reason.into(),
            })
        };

        assert!(super::is_clean_viewer_close(Some(&app_close(crate::net::CLOSE_USER_EXIT, b""))));
        assert!(super::is_clean_viewer_close(Some(&app_close(crate::net::CLOSE_USER_EXIT, b"unrelated diagnostic"))));
        assert!(super::is_clean_viewer_close(Some(&app_close(crate::net::CLOSE_USER_EXIT, b"retry"))));
        assert!(!super::is_clean_viewer_close(Some(&app_close(0, b"route"))));
        assert!(!super::is_clean_viewer_close(Some(&app_close(0, b"retry"))));
        assert!(!super::is_clean_viewer_close(Some(&app_close(0, b"host silent"))));
        assert!(!super::is_clean_viewer_close(Some(&app_close(1, b"bye"))));
        assert!(!super::is_clean_viewer_close(Some(&ConnectionError::TimedOut)));
        assert!(!super::is_clean_viewer_close(Some(&ConnectionError::LocallyClosed)));
        assert!(!super::is_clean_viewer_close(None));

        assert_eq!(super::disconnect_grace_for(Some(&app_close(crate::net::CLOSE_USER_EXIT, b"unrelated diagnostic"))), std::time::Duration::ZERO);
        assert_eq!(super::disconnect_grace_for(Some(&ConnectionError::LocallyClosed)), std::time::Duration::ZERO);
        assert_eq!(super::disconnect_grace_for(Some(&ConnectionError::TimedOut)), crate::privacy::TIMEOUT_RECONNECT_GRACE);
        assert_eq!(super::disconnect_grace_for(Some(&app_close(0, b"route"))), crate::privacy::RECONNECT_GRACE);
        assert_eq!(super::disconnect_grace_for(None), crate::privacy::RECONNECT_GRACE);
    }

    #[tokio::test]
    async fn peer_lock_on_disconnect_survives_primary_closing_before_detached() {
        use crate::sessions::{SessionRegistry, Window::*};
        let (_host, _viewer, pairs) = crate::sessions::window_links(5).await;
        let mut peers = SessionRegistry::new();
        peers.register(&pairs[0].1, 1, "peer-a", Primary);
        peers.register(&pairs[1].1, 1, "peer-a", Detached);
        peers.register(&pairs[2].1, 1, "peer-b", Primary);
        peers.set_lock_on_disconnect("peer-a", true);

        // Primary session closes first while detached display session is still active.
        assert_eq!(peers.unregister(pairs[0].1.stable_id(), "peer-a"), None);
        // Detached session closes last and still triggers peer-a's lock-on-disconnect.
        assert_eq!(peers.unregister(pairs[1].1.stable_id(), "peer-a"), Some(true));
        // Unrelated peer-b was unaffected.
        assert_eq!(peers.unregister(pairs[2].1.stable_id(), "peer-b"), Some(false));

        // Subsequent session for peer-a starts clean without stale policy.
        peers.register(&pairs[3].1, 1, "peer-a", Primary);
        assert_eq!(peers.unregister(pairs[3].1.stable_id(), "peer-a"), Some(false));

        // Explicitly disabling clears the pending lock.
        peers.register(&pairs[4].1, 1, "peer-a", Primary);
        peers.set_lock_on_disconnect("peer-a", true);
        peers.set_lock_on_disconnect("peer-a", false);
        assert_eq!(peers.unregister(pairs[4].1.stable_id(), "peer-a"), Some(false));
    }
}
