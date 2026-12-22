use super::*;

pub(super) const LINGER: Duration = Duration::from_secs(60);

// Each admission retains the exact slot it acquired. A disconnected worker
// may finish after a replacement, even one with the same device ID.
type HostingToken = Arc<std::sync::atomic::AtomicBool>;

impl Shared {
    pub(super) fn disconnect_hosted_device(&self, st: std::sync::MutexGuard<'_, St>, id: EndpointId) {
        if !st.hosting.as_ref().is_some_and(|h| h.id == id) { return; }
        self.disconnect_hosting(st, Some(id));
    }

    // Admission and file registration also hold st. Cut only the current slot
    // and file transfers before reopening admission; never wait for privacy here.
    pub(super) fn disconnect_hosting(&self, mut st: std::sync::MutexGuard<'_, St>, peer: Option<EndpointId>) {
        if let Some(h) = st.hosting.take() {
            h.cut.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        host::close_sessions(net::CLOSE_DISCONNECTED);
        self.files.disconnect(peer);
        #[cfg(all(windows, win_mac_desktop))]
        let lease_id = self.privacy.active_lease_id();
        #[cfg(all(not(windows), win_mac_desktop))]
        let mac_token = if peer.is_none() { self.privacy.prepare_host_disconnect() } else { None };
        drop(st);
        self.changed();
        #[cfg(win_mac_desktop)]
        {
            let privacy = self.privacy.clone();
            let name = if peer.is_some() { "privacy-revoke" } else { "privacy-disconnect" };
            if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(move || {
                #[cfg(windows)]
                if let Some(id) = lease_id
                    && let Err(e) = privacy.disconnect_lease(id, peer.map(|p| p.to_string()).as_deref())
                {
                    log!("privacy: disconnect restore failed: {e:#}");
                }
                #[cfg(not(windows))]
                if let Some(id) = peer {
                    if let Err(e) = privacy.disable_from_peer(&id.to_string(), true) {
                        log!("privacy: revoke failed: {e:#}");
                    }
                } else if let Some(token) = mac_token {
                    privacy.on_host_disconnect_token(token);
                }
            }) {
                log!("privacy: could not start {name}: {e:#}");
            }
        }
    }
}

pub(super) fn can_register(st: &St, device: EndpointId, token: &HostingToken) -> bool {
    st.hosting.as_ref().is_some_and(|h| {
        h.id == device && Arc::ptr_eq(&h.cut, token) && h.uses != 0 && !h.cut.load(std::sync::atomic::Ordering::SeqCst)
    })
}

/// A locally approved desktop keeps the viewer's requested mode. The separate
/// auto-accept grant is still required for host maintenance.
#[cfg(feature = "desktop")]
pub(super) fn admitted_desktop(hello: host::Hello, auto_accept: bool) -> (host::Hello, bool) {
    (hello, auto_accept)
}

#[cfg(feature = "desktop")]
fn manual_primary_request(hello: &host::Hello) -> bool {
    !hello.vdisplay.rejoin && !hello.vdisplay.read_only
        && hello.caps & proto::CAN_DETACHED_DISPLAY == 0 && hello.private_grant.is_none()
}

#[cfg(all(test, feature = "desktop"))]
#[test]
fn only_manual_primary_hello_requests_takeover() {
    let mut hello = host::Hello {
        caps: 0, quality: Default::default(), vdisplay: Default::default(),
        restore_vdisplays: Vec::new(), private_grant: None,
    };
    assert!(manual_primary_request(&hello));
    hello.vdisplay.rejoin = true;
    assert!(!manual_primary_request(&hello));
    hello.vdisplay.rejoin = false;
    hello.vdisplay.read_only = true;
    assert!(!manual_primary_request(&hello));
    hello.vdisplay.read_only = false;
    hello.caps = proto::CAN_DETACHED_DISPLAY;
    assert!(!manual_primary_request(&hello));
    hello.caps = 0;
    hello.private_grant = Some(String::new());
    assert!(!manual_primary_request(&hello));
}

#[cfg(win_mac_desktop)]
fn wake_on_admission(new_slot: bool, read_only: bool, caps: u8) -> bool {
    new_slot && !read_only && caps & proto::CAN_DETACHED_DISPLAY == 0
}

#[cfg(all(test, win_mac_desktop))]
#[test]
fn wake_on_admission_is_only_for_a_new_interactive_primary() {
    assert!(wake_on_admission(true, false, 0));
    assert!(!wake_on_admission(false, false, 0));
    assert!(!wake_on_admission(true, true, 0));
    assert!(!wake_on_admission(true, false, proto::CAN_DETACHED_DISPLAY));
}

#[cfg(feature = "desktop")]
/// A desktop session request: who it is (its proof), whether it may, then the session.
pub(super) async fn serve_desktop(sh: Arc<Shared>, ep: iroh::Endpoint, conn: Connection) {
    let remote = conn.remote_id();
    let streams = tokio::time::timeout(Duration::from_secs(5), conn.accept_bi()).await;
    let Ok(Ok((mut send, mut recv))) = streams else {
        return log!("desktop connection from {}: no control stream", remote.fmt_short());
    };
    let hello = match tokio::time::timeout(Duration::from_secs(5), read_msg(&mut recv)).await {
        Ok(Ok(Msg::Hello { caps, proof, quality, vdisplay })) =>
            (host::Hello { caps, quality, vdisplay, restore_vdisplays: Vec::new(), private_grant: None }, proof),
        Ok(Ok(Msg::HelloWithVdisplayMemory { caps, proof, quality, vdisplay, restore_vdisplays })) =>
            (host::Hello { caps, quality, vdisplay, restore_vdisplays, private_grant: None }, proof),
        Ok(Ok(Msg::PrivateHello { caps, proof, quality, vdisplay, grant })) if caps & proto::CAN_DETACHED_DISPLAY != 0 =>
            (host::Hello { caps, quality, vdisplay, restore_vdisplays: Vec::new(), private_grant: Some(grant) }, proof),
        _ => {
            conn.close(net::CLOSE_NOT_MET.into(), b"expected hello");
            return;
        }
    };
    #[cfg(windows)]
    let hello_at = Instant::now();
    let device = match ident::identify(remote, &hello.1) {
        Ok(d) => d,
        Err(e) => {
            log!("desktop connection from {}: {e:#}", remote.fmt_short());
            conn.close(net::CLOSE_NOT_MET.into(), b"bad proof");
            return;
        }
    };
    let allow_preempt = manual_primary_request(&hello.0);
    let (name, auto_accept, token, new_slot) = match admit_inner(
        &sh, device, &conn, &mut send, &Msg::Waiting.encode(), Access::Desktop, allow_preempt,
    ).await {
        Ok(a) => a,
        Err(code) => {
            log!("refused a session from {} (close code {code})", device.fmt_short());
            conn.close(code.into(), b"refused");
            return;
        }
    };
    let (hello, allow_privacy) = admitted_desktop(hello.0, auto_accept);
    #[cfg(linux_desktop)]
    let _ = (allow_privacy, new_slot);
    #[cfg(linux_desktop)]
    let paired;
    #[cfg(win_mac_desktop)]
    let peer_id = device.to_string();
    {
        // Approval can race a local downgrade or removal. Either revocation
        // already cut this slot, or it must see our registered connection.
        let mut st = sh.st.lock().unwrap();
        if !can_register(&st, device, &token) {
            end_use(&mut st, &token, false);
            drop(st);
            conn.close(net::CLOSE_DISCONNECTED.into(), b"permission revoked");
            #[cfg(all(win_mac_desktop, not(windows)))]
            sh.privacy.restore_dpi_if_idle();
            sh.changed();
            return;
        }
        let slot = Arc::as_ptr(&token) as usize;
        #[cfg(linux_desktop)]
        {
            paired = st.store.get(&device).is_some();
            crate::sessions::track_slot(&conn, slot);
        }
        #[cfg(win_mac_desktop)]
        host::register_desktop(&conn, &hello, &peer_id, slot);
    }
    #[cfg(windows)]
    let startup = crate::pipeline::StartupTiming::new(conn.stable_id(), hello_at, Instant::now());
    // New and reused slots meet here after the final revocation check.
    // The timed wake is desktop-only and runs outside the node lock.
    #[cfg(win_mac_desktop)]
    if crate::power::wake_on_connect() && conn.close_reason().is_none() {
        crate::power::wake_display_for(Duration::from_secs(10));
    }
    // Only an admitted desktop may wake a new slot. Registration (including
    // the revocation recheck) is complete and the node lock is released.
    #[cfg(win_mac_desktop)]
    if wake_on_admission(new_slot, hello.vdisplay.read_only, hello.caps) {
        crate::power::wake_screen();
    }
    log!("desktop request from {name} ({})", device.fmt_short());
    sh.changed();
    if hello.caps & proto::CAN_DETACHED_DISPLAY == 0 {
        sh.files.desktops.lock().unwrap().insert(conn.stable_id(), (device, hello.vdisplay.read_only));
    }
    #[cfg(linux_desktop)]
    let r = host::session(
        ep, conn.clone(), send, recv, hello, format!("{name} ({device})"), device, paired, auto_accept,
    ).await;
    #[cfg(win_mac_desktop)]
    let r = host::session(
        ep,
        conn.clone(),
        send,
        recv,
        hello,
        sh.opts.pipe,
        sh.opts.service,
        peer_id,
        name.clone(),
        sh.vdisplay.clone(),
        sh.privacy.clone(),
        allow_privacy,
        #[cfg(windows)] startup,
    )
    .await;
    #[cfg(linux_desktop)]
    crate::sessions::take_taken_over(&conn);
    sh.files.desktops.lock().unwrap().remove(&conn.stable_id());
    match r {
        Ok(()) => log!("{name} left"),
        Err(e) => log!("session with {name} ended: {e:#}"),
    }
    if end_desktop_use(&mut sh.st.lock().unwrap(), device, &token, conn.close_reason().as_ref()) {
        log!("the connection to {name} was lost: reserving its slot for {} s", LINGER.as_secs());
    }
    sh.changed();
}

#[cfg(feature = "desktop")]
fn end_desktop_use(
    st: &mut St, device: EndpointId, token: &HostingToken, reason: Option<&iroh::endpoint::ConnectionError>,
) -> bool {
    // Linux may have promoted this peer to "My devices" in the session prompt.
    let lost = st.store.get(&device).is_some_and(|d| d.auto_accept) && transport_lost(reason);
    end_use(st, token, lost);
    lost
}

/// Whether a session's connection ended without a close from either side
/// (no packets for the idle timeout, or a stateless reset after the other
/// side's endpoint went away): not the viewer leaving, nor this computer
/// ending it (【断开】, stopping, a refusal).
#[cfg(any(test, feature = "desktop"))]
pub(super) fn transport_lost(reason: Option<&iroh::endpoint::ConnectionError>) -> bool {
    use iroh::endpoint::ConnectionError;
    matches!(reason, Some(ConnectionError::TimedOut | ConnectionError::Reset))
}

/// Local loopback proxy loop for pooled CLI `exec`/`cp` streams.
pub(super) async fn term_proxy_loop(sh: Arc<Shared>, listener: tokio::net::TcpListener, token: [u8; 32]) {
    loop {
        if sh.is_stopped() {
            return;
        }
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let sh = sh.clone();
        tokio::spawn(async move {
            let _ = handle_term_proxy_conn(sh, stream, token).await;
        });
    }
}


impl Node {
    #[cfg(feature = "desktop")]
    pub fn file_worker(
        &self,
        on_event: impl Fn(crate::files::api::FileUiEvent) + Send + Sync + 'static,
    ) -> crate::files::api::FileTransferHandle {
        let (tx, rx) = crate::files::api::FileTransferHandle::channel();
        let node = self.sh.clone();
        let local = self.clone();
        self.sh.rt.spawn(crate::files::client::run(rx, on_event, move |target| {
            let sh = node.clone();
            async move {
                {
                    let st = sh.st.lock().unwrap();
                    anyhow::ensure!(!sh.opts.service && !st.settings.host_only, "file client requires a local user");
                    outbound_file_access(&sh, &st, target).map_err(|code| anyhow!("{}", net::close_text(code)))?;
                }
                let conn = dial_fresh(&sh, target, rc_proto::files::FILES_ALPN).await?;
                Ok(crate::files::client::FileLink::direct(conn))
            }
        }, move |cmd| local.file_action(cmd)));
        tx
    }

    #[cfg(feature = "desktop")]
    pub(super) fn file_action(
        &self, cmd: &crate::files::api::FileCommand,
    ) -> Result<Option<Vec<crate::files::api::TransferSnapshot>>> {
        use crate::files::api::FileCommand;
        let sh = &self.sh;
        let peer = cmd.peer();
        let st = sh.st.lock().unwrap();
        let saved = st.store.get(&peer);
        let live = st.peers.get(&peer);
        let outbound = outbound_file_access(sh, &st, peer);
        if matches!(cmd, FileCommand::Send { .. } | FileCommand::SendText { .. }) {
            anyhow::ensure!(!st.settings.host_only, "file transfer unavailable");
            outbound.map_err(|code| anyhow!("{}", net::close_text(code)))?;
        }
        let own = outbound == Ok(FileAccess::Own);
        let online = outbound.is_ok() && live.is_some_and(|p| matches!(p.status, Status::Online { .. }));
        let phone = saved.is_some_and(|d| d.phone) || live.is_some_and(|p| p.phone);
        let outcome = sh.files.action(sh.me, sh.opts.service, cmd, own, online, phone)?;
        if !matches!(cmd, FileCommand::Refresh { .. }) && outcome.is_some() && let Some(p) = live {
            p.wake.notify_one();
        }
        Ok(outcome)
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn load_file_offers(&self) {
        let weak = Arc::downgrade(&self.sh);
        self.sh.rt.spawn(async move {
            while let Some(sh) = weak.upgrade() {
                if sh.is_stopped() { break; }
                let result = tokio::task::spawn_blocking(move || sh.files.reload(sh.me, sh.opts.service)).await;
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => log!("file offers: {e:#}"),
                    Err(e) => log!("file offer task: {e}"),
                }
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
    }

    #[cfg(linux_desktop)]
    pub(crate) fn take_text(&self) -> Option<crate::files::api::FileUiEvent> {
        let (from, text) = self.sh.files.inbox.lock().unwrap().pop_front()?;
        Some(crate::files::api::FileUiEvent::Text { from, text })
    }

    pub fn file_sessions_active(&self) -> bool {
        !self.sh.files.connections.lock().unwrap().is_empty()
    }

    pub fn disconnect_files(&self) {
        self.sh.files.disconnect(None);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileAccess {
    Own,
    Ask,
}

fn outbound_file_access(sh: &Shared, st: &St, peer: EndpointId) -> Result<FileAccess, u32> {
    outbound_grant(sh.me, sh.is_stopped(), &st.store, peer, sh.knows(st, &peer))
}

fn outbound_grant(
    me: EndpointId, stopped: bool, store: &store::Store, peer: EndpointId, known: bool,
) -> Result<FileAccess, u32> {
    if peer == me || stopped || store.is_forgotten(&peer) {
        return Err(net::CLOSE_NOT_MET);
    }
    match store.get(&peer) {
        Some(d) => Ok(if d.auto_accept { FileAccess::Own } else { FileAccess::Ask }),
        None if known => Ok(FileAccess::Ask),
        None => Err(net::CLOSE_NOT_MET),
    }
}

pub(super) fn has_file_offers(sh: &Shared, st: &St, peer: EndpointId) -> bool {
    outbound_file_access(sh, st, peer).is_ok_and(|grant| sh.files.has_offers(peer, grant == FileAccess::Own))
}

#[cfg(linux_desktop)]
async fn file_desktop_unlocked() -> bool {
    host::file_approval_available() && crate::wayland::unlocked().await.unwrap_or_else(|e| {
        log!("file access: cannot verify desktop lock: {e:#}");
        false
    })
}

// Query login1 outside the state lock. Keep the final grant and the settings
// used to register or start a transfer under the same lock.
async fn file_access(sh: &Shared, peer: EndpointId) -> Result<(FileAccess, std::sync::MutexGuard<'_, St>), u32> {
    #[cfg(linux_desktop)]
    let unlocked = {
        let allow_locked = {
            let st = sh.st.lock().unwrap();
            st.settings.lock_control && st.store.get(&peer).is_some_and(|d| d.auto_accept)
        };
        // Skipping the probe must not count as unlocked if the grant changes.
        !allow_locked && file_desktop_unlocked().await
    };
    let st = sh.st.lock().unwrap();
    let grant = file_grant(sh, &st, peer, #[cfg(linux_desktop)] unlocked)?;
    Ok((grant, st))
}

#[cfg(not(feature = "desktop"))]
fn file_grant(sh: &Shared, st: &St, peer: EndpointId) -> Result<FileAccess, u32> {
    if peer == sh.me || sh.is_stopped() || st.store.is_forgotten(&peer) {
        return Err(net::CLOSE_NOT_MET);
    }
    if st.settings.lock_control && st.store.get(&peer).is_some_and(|d| d.auto_accept) {
        Ok(FileAccess::Own)
    } else {
        Err(net::CLOSE_LOCKED)
    }
}

#[cfg(feature = "desktop")]
fn file_grant(sh: &Shared, st: &St, peer: EndpointId, #[cfg(linux_desktop)] unlocked: bool) -> Result<FileAccess, u32> {
    if peer == sh.me || sh.is_stopped() || st.store.is_forgotten(&peer) {
        return Err(net::CLOSE_NOT_MET);
    }
    let saved = st.store.get(&peer);
    let own = saved.is_some_and(|d| d.auto_accept);
    #[cfg(windows)]
    let unlocked = desktop::session_locked(sh.opts.service) == Some(false) && desktop::user_desktop_shown();
    #[cfg(target_os = "macos")]
    let unlocked = desktop::user_desktop_shown();
    let sessions = sh.files.desktops.lock().unwrap();
    let active = st.hosting.as_ref().filter(|h| h.id == peer);
    if active.is_some_and(|h| h.cut.load(std::sync::atomic::Ordering::SeqCst)) {
        return Err(net::CLOSE_DISCONNECTED);
    }
    let controlled = sessions.iter().find(|(_sid, (id, read_only))| {
        #[cfg(linux_desktop)]
        if !host::file_control_active(**_sid) { return false; }
        *id == peer && !read_only
    });
    let viewing = sessions.values().any(|(id, _)| *id == peer);
    if viewing && controlled.is_none() { return Err(net::CLOSE_DENIED); }
    #[cfg(win_mac_desktop)]
    let private = !own && unlocked && sh.privacy.is_active();
    #[cfg(linux_desktop)]
    let private = false;
    let busy = st.hosting.as_ref().is_some_and(|h| h.id != peer && h.uses > 0);
    let candidate = if own {
        Ok(FileAccess::Own)
    } else if saved.is_some() || sh.wanted(st, &peer) && st.peers.get(&peer).is_some_and(|p| p.met.is_some()) {
        Ok(FileAccess::Ask)
    } else {
        Err(net::CLOSE_NOT_MET)
    };
    inbound_desktop_grant(candidate, unlocked, st.settings.lock_control, private, busy)
}

#[cfg(feature = "desktop")]
fn inbound_desktop_grant(
    candidate: Result<FileAccess, u32>, unlocked: bool, lock_control: bool, private: bool, busy: bool,
) -> Result<FileAccess, u32> {
    if candidate == Ok(FileAccess::Own) && (unlocked || lock_control) { return candidate; }
    if !unlocked || private { return Err(net::CLOSE_LOCKED); }
    if busy { return Err(net::CLOSE_BUSY); }
    candidate
}

#[cfg(all(test, feature = "desktop"))]
#[test]
fn file_outbound_grants_ignore_receive_only_guards() {
    let me = SecretKey::generate().public();
    let peer = SecretKey::generate().public();
    let unknown = SecretKey::generate().public();
    let mut store = Store::empty(Path::new("unused"));
    store.add(peer).auto_accept = true;
    let own = outbound_grant(me, false, &store, peer, false);
    assert_eq!(own, Ok(FileAccess::Own));
    assert_eq!(inbound_desktop_grant(own, false, false, false, false), Err(net::CLOSE_LOCKED));
    assert_eq!(inbound_desktop_grant(own, false, true, false, false), own);
    store.get_mut(&peer).unwrap().auto_accept = false;
    let ask = outbound_grant(me, false, &store, peer, false);
    assert_eq!(ask, Ok(FileAccess::Ask));
    assert_eq!(inbound_desktop_grant(ask, false, true, false, false), Err(net::CLOSE_LOCKED));
    assert_eq!(inbound_desktop_grant(ask, true, false, true, false), Err(net::CLOSE_LOCKED));
    assert_eq!(inbound_desktop_grant(ask, true, false, false, true), Err(net::CLOSE_BUSY));
    assert_eq!(inbound_desktop_grant(ask, true, false, false, false), ask);
    assert_eq!(outbound_grant(me, false, &store, unknown, true), ask);
    assert_eq!(outbound_grant(me, false, &store, unknown, false), Err(net::CLOSE_NOT_MET));
    assert_eq!(outbound_grant(me, true, &store, peer, true), Err(net::CLOSE_NOT_MET));
    assert_eq!(outbound_grant(me, false, &store, me, true), Err(net::CLOSE_NOT_MET));
    assert!(store.forget(&peer));
    assert_eq!(outbound_grant(me, false, &store, peer, true), Err(net::CLOSE_NOT_MET));
}

#[cfg(all(test, linux_desktop))]
#[tokio::test]
async fn always_allow_applies_to_the_current_slot_and_locked_files() -> Result<()> {
    use iroh::endpoint::ConnectionError;
    let dir = super::handoff_tests::temp_dir("always-allow");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n")?;
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let node = Node::start(opts).await?;
    let peer = SecretKey::generate().public();
    let token = {
        let mut st = node.sh.st.lock().unwrap();
        st.store.add(peer).auto_accept = false;
        st.settings.lock_control = true;
        assert_eq!(file_grant(&node.sh, &st, peer, false), Err(net::CLOSE_LOCKED));
        let once = start_hosting(&node.sh, &mut st, peer, "peer", Access::Desktop);
        assert!(!end_desktop_use(&mut st, peer, &once, Some(&ConnectionError::TimedOut)));
        assert!(st.hosting.is_none());
        start_hosting(&node.sh, &mut st, peer, "peer", Access::Desktop)
    };
    assert!(node.request(&format!("auto\t{peer}\t1")).starts_with("ok\t"));
    assert!(matches!(file_access(&node.sh, peer).await, Ok((FileAccess::Own, _))));
    {
        let mut st = node.sh.st.lock().unwrap();
        assert_eq!(file_grant(&node.sh, &st, peer, false), Ok(FileAccess::Own));
        st.settings.lock_control = false;
        assert_eq!(file_grant(&node.sh, &st, peer, false), Err(net::CLOSE_LOCKED));
        assert!(end_desktop_use(&mut st, peer, &token, Some(&ConnectionError::TimedOut)));
        let slot = st.hosting.as_mut().unwrap();
        assert_eq!(slot.uses, 0);
        assert!(slot.idle_since.is_some());
        slot.idle_since = Some(Instant::now() - LINGER);
        assert!(hosting_over(&mut st));
    }
    node.stop().await;
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[cfg(win_mac_desktop)]
async fn ask_files(sh: &Shared, conn: &Connection, peer: EndpointId, name: &str, preview: Option<&str>) -> Result<(), u32> {
    let mut dialog = match preview {
        Some(text) => consent::ask_with_preview(name, Kind::Text, ASK_WAIT, text),
        None => consent::ask(name, Kind::Files, ASK_WAIT),
    };
    let timeout = if preview.is_some() { ASK_WAIT } else { ASK_WAIT + Duration::from_secs(2) };
    let answer = tokio::select! {
        biased;
        _ = conn.closed() => { dialog.cancel(); Answer::Cancelled }
        _ = tokio::time::sleep(timeout) => { dialog.cancel(); Answer::NoAnswer }
        _ = async {
            while text_access(sh).is_ok() && file_grant(sh, &sh.st.lock().unwrap(), peer) == Ok(FileAccess::Ask) {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }, if preview.is_some() => { dialog.cancel(); Answer::Cancelled }
        a = &mut dialog.rx => a.unwrap_or(Answer::Cancelled),
    };
    match answer {
        Answer::Allow => Ok(()),
        Answer::Deny => Err(net::CLOSE_DENIED),
        _ => Err(net::CLOSE_NO_ANSWER),
    }
}

#[cfg(linux_desktop)]
async fn ask_files(_sh: &Shared, conn: &Connection, _peer: EndpointId, name: &str, preview: Option<&str>) -> Result<(), u32> {
    if host::approve_files(conn, name, preview).await {
        Ok(())
    } else if file_desktop_unlocked().await {
        Err(net::CLOSE_DENIED)
    } else {
        Err(net::CLOSE_LOCKED)
    }
}

// A file-only approval must never grant a terminal or desktop via st.hosting.
#[cfg(feature = "desktop")]
async fn admit_files(sh: &Shared, conn: &Connection, peer: EndpointId, preview: Option<&str>) -> Result<(FileAccess, String), u32> {
    let name = {
        let (access, mut st) = file_access(sh, peer).await?;
        let name = sh.shown_name(&st, &peer);
        if access != FileAccess::Ask { return Ok((access, name)); }
        if st.asking.is_some() { return Err(net::CLOSE_BUSY); }
        st.asking = Some(name.clone());
        name
    };
    sh.changed();
    let approved = ask_files(sh, conn, peer, &name, preview).await;
    sh.st.lock().unwrap().asking = None;
    sh.changed();
    approved?;
    Ok((FileAccess::Ask, name))
}

#[cfg(not(feature = "desktop"))]
async fn admit_files(sh: &Shared, _conn: &Connection, peer: EndpointId, _preview: Option<&str>) -> Result<(FileAccess, String), u32> {
    let access = file_grant(sh, &sh.st.lock().unwrap(), peer)?;
    Ok((access, String::new()))
}

#[cfg(feature = "desktop")]
struct PullGuard {
    node: Arc<Shared>,
    peer: EndpointId,
}

#[cfg(feature = "desktop")]
impl Drop for PullGuard {
    fn drop(&mut self) {
        self.node.files.pulling.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.peer);
    }
}

#[cfg(feature = "desktop")]
pub(super) fn receive_offers(sh: &Arc<Shared>, peer: EndpointId) {
    if !sh.files.pulling.lock().unwrap().insert(peer) { return; }
    let guard = PullGuard { node: sh.clone(), peer };
    let node = sh.clone();
    sh.rt.spawn(async move {
        if let Err(e) = receive_pending(&node, peer, guard).await {
            log!("file offers from {}: {e:#}", peer.fmt_short());
        }
    });
}

#[cfg(feature = "desktop")]
async fn receive_pending(sh: &Arc<Shared>, peer: EndpointId, guard: PullGuard) -> Result<()> {
    let (save, allow_public, from) = {
        let Ok((FileAccess::Own, st)) = file_access(sh, peer).await else { return Ok(()); };
        (st.settings.file_save_dir.clone(), sh.opts.service && st.settings.lock_control, sh.shown_name(&st, &peer))
    };
    let conn = dial_fresh(sh, peer, rc_proto::files::FILES_ALPN).await?;
    net::send_file_identity(&conn, "pending:").await?;
    let service = sh.opts.service;
    let node = sh.clone();
    let rt = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let valid = async || matches!(file_access(&node, peer).await, Ok((FileAccess::Own, _)));
        let result = crate::term_proc::as_file_user(service, |home| {
            rt.block_on(crate::files::client::collect(
                &conn, &node.files.unacked, || crate::files::default_download_dir(home, save.as_deref(), true), &valid,
                async || text_available(&node).await.is_ok(), |text| publish_text(&node, from.clone(), text).is_ok(),
                #[cfg(windows)] |path| node.files.record_received(Some(home), path),
                #[cfg(windows)] |len| node.files.pull_sample(Some(home), len, &conn),
            ))
        });
        #[cfg(windows)]
        if allow_public && result.as_ref().is_err_and(|e| e.is::<crate::term_proc::NoFileUser>()) {
            let public_valid = async || {
                let st = node.st.lock().unwrap();
                st.settings.lock_control && file_grant(&node, &st, peer) == Ok(FileAccess::Own)
            };
            return rt.block_on(crate::files::client::collect(&conn, &node.files.unacked, crate::files::public_download_dir, public_valid, async || false, |_| false, |path| node.files.record_received(None, path), |len| node.files.pull_sample(None, len, &conn)));
        }
        #[cfg(not(windows))]
        let _ = allow_public;
        result
    }).await?
}

#[cfg(win_mac_desktop)]
fn check_text_session(lobby: bool, logged_in: bool, unlocked: Option<bool>, private: bool) -> Result<(), u16> {
    if !lobby || !logged_in || unlocked != Some(true) || private { return Err(403); }
    Ok(())
}

#[cfg(win_mac_desktop)]
pub(super) fn text_access(sh: &Shared) -> Result<(), u16> {
    #[cfg(windows)]
    let logged_in = {
        let session = super::request::my_session();
        let console = unsafe { windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId() };
        session != 0 && (session == console || desktop::session_is_active_rdp(session))
            && desktop::session_username(session).is_some()
    };
    #[cfg(windows)]
    let unlocked = desktop::session_locked(false).map(|locked| !locked && desktop::user_desktop_shown());
    #[cfg(target_os = "macos")]
    let (logged_in, unlocked) = match desktop::lock_state() {
        desktop::LockState::Unlocked => (true, Some(true)),
        desktop::LockState::Locked => (true, Some(false)),
        desktop::LockState::Unknown => (false, None),
    };
    check_text_session(super::request::text_lobby_active(sh), logged_in, unlocked, sh.privacy.is_active())
}

#[cfg(all(test, win_mac_desktop))]
#[test]
fn text_refuses_session_zero_lock_and_privacy_even_for_own() {
    assert_eq!(check_text_session(false, true, Some(true), false), Err(403));
    assert_eq!(check_text_session(true, false, Some(true), false), Err(403));
    assert_eq!(check_text_session(true, true, Some(false), false), Err(403));
    assert_eq!(check_text_session(true, true, None, false), Err(403));
    assert_eq!(check_text_session(true, true, Some(true), true), Err(403));
    assert!(check_text_session(true, true, Some(true), false).is_ok());
}

async fn text_available(_sh: &Shared) -> Result<(), u32> {
    #[cfg(not(feature = "desktop"))]
    { Err(net::CLOSE_DENIED) }
    #[cfg(win_mac_desktop)]
    { text_access(_sh).map_err(|_| net::CLOSE_DENIED) }
    #[cfg(linux_desktop)]
    {
        // Text is displayed locally, even when locked file delivery is allowed.
        if !file_desktop_unlocked().await { return Err(net::CLOSE_LOCKED); }
        if host::lobby_active() { Ok(()) } else { Err(net::CLOSE_DENIED) }
    }
}

#[cfg(feature = "desktop")]
fn publish_text(sh: &Shared, from: String, text: String) -> Result<(), u16> {
    {
        let mut inbox = sh.files.inbox.lock().unwrap();
        if inbox.len() >= rc_proto::files::MAX_OFFERS { return Err(429); }
        inbox.push_back((from, text));
    }
    sh.changed();
    Ok(())
}

#[cfg(feature = "desktop")]
async fn accept_text(sh: &Shared, conn: &Connection, peer: EndpointId, text: String) -> Result<(), u16> {
    text_available(sh).await.map_err(|_| 403u16)?;
    let preview: String = text.chars().take(120).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let (grant, from) = admit_files(sh, conn, peer, Some(&preview)).await.map_err(|_| 403u16)?;
    // Consented text must not be cut by this peer's lock-on-disconnect before it is published.
    #[cfg(target_os = "macos")]
    let _file_session = sh.privacy.file_session(&peer.to_string());
    text_available(sh).await.map_err(|_| 403u16)?;
    // text_available just checked the live Linux session, including for Own.
    let st = sh.st.lock().unwrap();
    if conn.close_reason().is_some() || file_grant(sh, &st, peer, #[cfg(linux_desktop)] true) != Ok(grant) {
        return Err(403);
    }
    publish_text(sh, from, text)
}

#[cfg(not(feature = "desktop"))]
async fn accept_text(_: &Shared, _: &Connection, _: EndpointId, _: String) -> Result<(), u16> {
    Err(403)
}

#[derive(Debug, PartialEq)]
enum FileIntent { Upload, Pending, Text }

async fn file_device(conn: &Connection) -> Result<(EndpointId, FileIntent)> {
    let proof = net::read_file_identity(conn).await?;
    let (identity, intent) = if let Some(s) = proof.strip_prefix("pending:") {
        (s, FileIntent::Pending)
    } else if let Some(s) = proof.strip_prefix("text:") {
        (s, FileIntent::Text)
    } else {
        (proof.as_str(), FileIntent::Upload)
    };
    Ok((ident::identify(conn.remote_id(), identity)?, intent))
}

struct FileConnectionGuard<'a> {
    sh: &'a Shared,
    conn_id: usize,
    end_offer: bool,
    notify_change: bool,
}

impl<'a> FileConnectionGuard<'a> {
    fn new(sh: &'a Shared, conn_id: usize, end_offer: bool, notify_change: bool) -> Self {
        Self { sh, conn_id, end_offer, notify_change }
    }
}

impl Drop for FileConnectionGuard<'_> {
    fn drop(&mut self) {
        if self.end_offer {
            self.sh.files.end_offer_session(self.conn_id);
        }
        self.sh.files.connections.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.conn_id);
        if self.notify_change {
            self.sh.changed();
        }
    }
}

pub(super) async fn serve_files(sh: Arc<Shared>, conn: Connection) {
    let reject = |peer: EndpointId, code: u32, reason: &str| {
        log!("file connection from {} closed (code {code}): {reason}", peer.fmt_short());
        conn.close(code.into(), reason.as_bytes());
    };
    let (peer, intent) = match file_device(&conn).await {
        Ok(peer) => peer,
        Err(_) => return reject(conn.remote_id(), net::CLOSE_NOT_MET, "invalid file identity"),
    };
    if intent == FileIntent::Text {
        let _tracked = {
            let _st = match file_access(&sh, peer).await {
                Ok((_, st)) => st,
                Err(code) => return reject(peer, code, "text permission refused"),
            };
            #[cfg(windows)]
            if let Err(code) = check_update_handoff(&sh.pending_update) { return reject(peer, code, "update handoff"); }
            let tracked = FileConnectionGuard::new(&sh, conn.stable_id(), false, true);
            sh.files.connections.lock().unwrap().insert(conn.stable_id(), (peer, conn.clone()));
            tracked
        };
        // Revocation must also reach a connection waiting for its first frame or consent.
        if let Err(code) = text_available(&sh).await {
            return reject(peer, code, "text unavailable");
        }
        sh.changed();
        if let Err(e) = crate::files::receive_text(&conn, async |text| accept_text(&sh, &conn, peer, text).await).await {
            log!("text from {}: {e:#}", peer.fmt_short());
        }
        return;
    }
    if intent == FileIntent::Pending {
        let (grant, _tracked) = {
            let st = sh.st.lock().unwrap();
            let Ok(grant) = outbound_file_access(&sh, &st, peer) else {
                return reject(peer, net::CLOSE_DENIED, "file offer denied");
            };
            #[cfg(windows)]
            if let Err(code) = check_update_handoff(&sh.pending_update) { return reject(peer, code, "update handoff"); }
            let tracked = FileConnectionGuard::new(&sh, conn.stable_id(), true, false);
            sh.files.connections.lock().unwrap().insert(conn.stable_id(), (peer, conn.clone()));
            (grant, tracked)
        };
        let valid = || outbound_file_access(&sh, &sh.st.lock().unwrap(), peer) == Ok(grant);
        if let Err(e) = sh.files.serve_pending(&conn, sh.me, peer, sh.opts.service, grant != FileAccess::Own, valid).await {
            log!("file request from {}: {e:#}", peer.fmt_short());
            reject(peer, net::CLOSE_DISCONNECTED, "file offer ended");
        }
        return;
    }
    let (grant, _name) = match admit_files(&sh, &conn, peer, None).await {
        Ok(permit) => permit,
        Err(code) => return reject(peer, code, "file permission refused"),
    };
    // Only an admitted upload postpones this peer's lock-on-disconnect: locking would cut it.
    #[cfg(target_os = "macos")]
    let _file_session = sh.privacy.file_session(&peer.to_string());
    let node = sh.clone();
    let access = async move || {
        let (access, st) = file_access(&node, peer).await.ok()?;
        (access == grant).then_some(grant == FileAccess::Own && st.settings.lock_control)
    };
    let (configured, _tracked) = {
        let st = sh.st.lock().unwrap();
        #[cfg(windows)]
        if let Err(code) = check_update_handoff(&sh.pending_update) { return reject(peer, code, "update handoff"); }
        let tracked = FileConnectionGuard::new(&sh, conn.stable_id(), false, true);
        sh.files.connections.lock().unwrap().insert(conn.stable_id(), (peer, conn.clone()));
        (st.settings.file_save_dir.clone(), tracked)
    };
    #[cfg(win_mac_desktop)]
    let _bar = if grant != FileAccess::Own && desktop::user_desktop_shown() && !sh.privacy.is_active() && sh.st.lock().unwrap().hosting.is_none() {
        let sh = sh.clone();
        Some(ctlbar::show(&_name, move || sh.files.disconnect(Some(peer))))
    } else { None };
    sh.changed();
    if let Err(e) = sh.files.serve(&conn, peer, sh.opts.service, configured, access).await {
        log!("file transfer from {}: {e:#}", peer.fmt_short());
        reject(peer, net::CLOSE_DENIED, "file scope unavailable");
    }
}

#[cfg(all(test, windows))]
#[tokio::test]
async fn file_identity_keeps_direct_peers_and_checks_service_delegation() -> Result<()> {
    use iroh::{EndpointAddr, RelayMode, endpoint::presets::Minimal};
    use rc_proto::files::FILES_ALPN;
    let bind = || Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled)
        .bind_addr("127.0.0.1:0").unwrap().bind();
    let server = Endpoint::builder(Minimal).relay_mode(RelayMode::Disabled)
        .alpns(vec![FILES_ALPN.to_vec()]).bind_addr("127.0.0.1:0")?.bind().await?;
    let client = bind().await?;
    let device = SecretKey::generate();
    let addr = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
    for (proof, expected) in [
        (String::new(), Some(client.id())),
        (ident::issue(&device, client.id()), Some(device.public())),
        (ident::issue(&device, SecretKey::generate().public()), None),
    ] {
        let (out, incoming) = tokio::join!(client.connect(addr.clone(), FILES_ALPN), async {
            server.accept().await.unwrap().await
        });
        let (out, incoming) = (out?, incoming?);
        net::send_file_identity(&out, &proof).await?;
        assert_eq!(file_device(&incoming).await.ok(), expected.map(|id| (id, FileIntent::Upload)));
        out.close(0u32.into(), b"test complete");
    }
    client.close().await;
    server.close().await;
    Ok(())
}

/// Dial over this node's already-warm, authenticated endpoint.
pub(super) async fn dial_fresh(sh: &Arc<Shared>, target: EndpointId, alpn: &[u8]) -> Result<Connection> {
    let ((addrs, relays), redial, file_lease) = {
        let st = sh.st.lock().unwrap();
        // Same admission fence as the final renewal check, before taking an endpoint handle.
        let lease = (alpn == rc_proto::files::FILES_ALPN).then(|| sh.outbound_files.clone());
        (sh.session_plan(&st, &target), st.peers.get(&target).map(|p| p.redial), lease)
    };
    rc_relay::tls::learn_all(&relays);
    let ep = sh.ep();
    let outcome = net::connect_with_fallback(&ep, target, &addrs, &relays, &[], alpn, Duration::from_secs(15), || None).await;
    if outcome.poisoned_addrs {
        let current = {
            let mut st = sh.st.lock().unwrap();
            st.peers.get(&target).map(|p| p.redial) == redial
                && sh.purge_cached_addrs(&mut st, &target, Some(&addrs))
        };
        // connect_with_fallback clears inactive IPs before its retry. Finish a
        // timed-out clear on that endpoint only, never on a renewed listener.
        if current && outcome.funnel.clear_ip_addrs_timed_out {
            ep.clear_ip_addrs(target).await;
        }
    }
    match outcome.result {
        net::DialResult::Connected(c) => {
            if let Some(lease) = file_lease {
                let closed = c.weak_handle().closed();
                sh.rt.spawn(async move { closed.await; drop(lease); });
            }
            Ok(c)
        }
        net::DialResult::Failed(e) if alpn == rc_proto::files::FILES_ALPN => Err(e.into()),
        net::DialResult::Failed(e) if format!("{e:#}").contains("no application protocol") || format!("{e:#}").contains("ALPN") => {
            bail!(
                "{}",
                crate::i18n::tr(
                    "对方的 remote-control 版本太旧，没有终端功能，请对方更新",
                    "The remote peer's remote-control version is too old and lacks terminal support; ask them to update",
                )
            )
        }
        net::DialResult::Failed(e) if !format!("{e:#}").contains("timed out") => {
            bail!("{}{e:#}", crate::i18n::tr("连不上对方：", "Could not connect to peer: "))
        }
        _ => bail!(
            "{}",
            crate::i18n::tr(
                "连不上对方：没有回应（对方没开机、没联网、睡着了，或者找不到通路）",
                "Could not connect to peer: no response (device may be powered off, offline, asleep, or unreachable)",
            )
        ),
    }
}

impl Shared {
    pub(super) fn reap_idle_terms(&self, now: Instant) {
        self.term_pool.lock().unwrap().retain(|_, entry| {
            let usage = entry.usage.lock().unwrap();
            if usage.active_streams != 0 { return true; }
            let Ok(conn) = entry.conn.try_lock() else { return true };
            if let Some(c) = conn.as_ref() && c.close_reason().is_none() {
                if now.saturating_duration_since(usage.last_idle) < Duration::from_secs(180) { return true; }
                c.close(0u32.into(), b"idle");
            }
            false
        });
    }
}

pub(super) fn term_lease(sh: &Shared, target: EndpointId) -> TermLease {
    let _admission = sh.st.lock().unwrap();
    let mut pool = sh.term_pool.lock().unwrap();
    let entry = pool.entry(target).or_insert_with(|| Arc::new(TermEntry {
        conn: Default::default(),
        usage: Mutex::new(TermUsage { active_streams: 0, last_idle: Instant::now() }),
    }));
    entry.usage.lock().unwrap().active_streams += 1;
    TermLease(entry.clone())
}

async fn evict_term(lease: &TermLease, failed: &Connection) {
    let mut cached = lease.0.conn.lock().await;
    if cached.as_ref().is_some_and(|c| c.stable_id() == failed.stable_id()) {
        *cached = None;
    }
}

pub(super) async fn open_pooled_term_stream(
    sh: &Arc<Shared>, target: EndpointId, lease: &TermLease,
) -> Result<(Connection, iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
    let mut cached = lease.0.conn.lock().await;
    if let Some(conn) = cached.as_ref().filter(|c| c.close_reason().is_none())
        && let Ok((send, recv)) = conn.open_bi().await
    {
        return Ok((conn.clone(), send, recv));
    }
    *cached = None;
    let conn = dial_fresh(sh, target, term::ALPN).await?;
    let (send, recv) = conn.open_bi().await.context("open pooled term stream")?;
    *cached = Some(conn.clone());
    Ok((conn, send, recv))
}

async fn handle_term_proxy_conn(sh: Arc<Shared>, stream: tokio::net::TcpStream, expected_token: [u8; 32]) -> Result<()> {
    use tokio::io::AsyncReadExt;
    let _ = stream.set_nodelay(true);
    let (mut tcp_r, mut tcp_w) = stream.into_split();
    let mut tok = [0u8; 32];
    tcp_r.read_exact(&mut tok).await?;
    if tok != expected_token {
        return Ok(());
    }
    let mut id_bytes = [0u8; 32];
    tcp_r.read_exact(&mut id_bytes).await?;
    let target = EndpointId::from_bytes(&id_bytes)?;
    let Some((term::OPEN, open_payload)) = term::read_frame_io(&mut tcp_r).await? else {
        return Ok(());
    };
    let mut open = match term::Open::decode(&open_payload) {
        Ok(o) => o,
        Err(e) => {
            let _ = term::write_frame_io(&mut tcp_w, term::ERROR, format!("{e:#}").as_bytes()).await;
            return Ok(());
        }
    };
    // Connected from this node's own device key: empty proof authenticates directly as `sh.me`.
    open.proof.clear();

    let lease = term_lease(&sh, target);
    let (conn, mut q_send, mut q_recv) = match open_pooled_term_stream(&sh, target, &lease).await {
        Ok(x) => x,
        Err(e) => {
            let _ = term::write_frame_io(&mut tcp_w, term::ERROR, format!("{e:#}").as_bytes()).await;
            return Ok(());
        }
    };
    if term::write_frame(&mut q_send, term::OPEN, &open.encode()).await.is_err() {
        // Stale pooled connection: evict and retry once on a fresh connection.
        evict_term(&lease, &conn).await;
        match open_pooled_term_stream(&sh, target, &lease).await {
            Ok((c2, mut s2, r2)) => {
                if let Err(e2) = term::write_frame(&mut s2, term::OPEN, &open.encode()).await {
                    evict_term(&lease, &c2).await;
                    let _ = term::write_frame_io(&mut tcp_w, term::ERROR, format!("{e2:#}").as_bytes()).await;
                    return Ok(());
                }
                q_send = s2;
                q_recv = r2;
            }
            Err(e) => {
                let _ = term::write_frame_io(&mut tcp_w, term::ERROR, format!("{e:#}").as_bytes()).await;
                return Ok(());
            }
        }
    }

    // Pump frames bidirectionally between local CLI TCP and remote QUIC bi-stream.
    let up = async move {
        while let Ok(Some((k, p))) = term::read_frame_io(&mut tcp_r).await {
            if term::write_frame(&mut q_send, k, &p).await.is_err() {
                break;
            }
        }
        let _ = q_send.finish();
    };
    let down = async move {
        while let Ok(Some((k, p))) = term::read_frame(&mut q_recv).await {
            if term::write_frame_io(&mut tcp_w, k, &p).await.is_err() {
                break;
            }
        }
    };
    tokio::pin!(down);
    tokio::select! {
        () = up => down.await,
        () = &mut down => {}
    }
    Ok(())
}

/// Appends one compact JSONL audit record to `agent-audit.jsonl` next to `device.key`.
fn append_agent_audit(
    key_path: &Path,
    device: EndpointId,
    name: &str,
    open: &term::Open,
    outcome: &Result<term::ServeOutcome>,
    duration_ms: u64,
) {
    use std::io::Write;
    let path = key_path.with_file_name("agent-audit.jsonl");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let summary: String = open.text.chars().take(160).collect();
    let (exit_code, timed_out, err_str) = match outcome {
        Ok(o) => (o.exit_code, o.timed_out, None),
        Err(e) => (None, false, Some(format!("{e:#}"))),
    };
    let rec = serde_json::json!({
        "ts": ts,
        "peer_id": device.fmt_short().to_string(),
        "peer_name": name,
        "what": format!("{:?}", open.what),
        "shell": open.shell.as_str(),
        "elevated": open.is_elevated(),
        "detach": open.is_detach(),
        "cwd": open.cwd,
        "summary": summary,
        "exit_code": exit_code,
        "timed_out": timed_out,
        "error": err_str,
        "duration_ms": duration_ms,
    });
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{rec}");
    }
}

// Release the hosting slot back to LINGER once each stream finishes so an
// idle pooled CLI connection (up to 180 s) does not lock out other
// auto-accept devices with CLOSE_BUSY.
struct HostingUseGuard {
    sh: Arc<Shared>,
    active: Arc<std::sync::atomic::AtomicUsize>,
    token: HostingToken,
    linger: bool,
}
impl Drop for HostingUseGuard {
    fn drop(&mut self) {
        {
            let mut st = self.sh.st.lock().unwrap();
            st.active_terms -= 1;
            end_use(&mut st, &self.token, self.linger);
        }
        self.active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.sh.changed();
    }
}

/// A shell, command or copy (`term`): supports both single-stream v1 clients and
/// pooled multi-stream v2 clients reusing one QUIC connection.
pub(super) async fn serve_term(sh: Arc<Shared>, conn: Connection) {
    let remote = conn.remote_id();
    let Ok(Ok((mut send, mut recv))) = tokio::time::timeout(Duration::from_secs(5), conn.accept_bi()).await else {
        return log!("terminal connection from {}: no stream", remote.fmt_short());
    };
    let open = match tokio::time::timeout(Duration::from_secs(5), term::read_frame(&mut recv)).await {
        Ok(Ok(Some((term::OPEN, b)))) => term::Open::decode(&b).ok(),
        _ => None,
    };
    let Some(open) = open else {
        return conn.close(net::CLOSE_NOT_MET.into(), b"expected open");
    };
    let device = match ident::identify(remote, &open.proof) {
        Ok(d) => d,
        Err(e) => {
            log!("terminal connection from {}: {e:#}", remote.fmt_short());
            return conn.close(net::CLOSE_NOT_MET.into(), b"bad proof");
        }
    };
    let access = Access::terminal(open.what);
    let (name, _, token, _) =
        match admit_inner(&sh, device, &conn, &mut send, &term::frame(term::WAITING, &[]), access, false).await {
            Ok(a) => a,
            Err(code) => {
                log!("refused a terminal request from {} (close code {code})", device.fmt_short());
                return conn.close(code.into(), b"refused");
            }
        };

    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let spawn_stream = |sh: Arc<Shared>,
                        conn: Connection,
                        open: term::Open,
                        send: iroh::endpoint::SendStream,
                        recv: iroh::endpoint::RecvStream,
                        name: String,
                        token: HostingToken,
                        active: Arc<std::sync::atomic::AtomicUsize>| {
        active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let guard = HostingUseGuard { sh: sh.clone(), active, token, linger: open.what != term::What::Shell };
        tokio::spawn(async move {
            let started = Instant::now();
            let what = open.what;
            let ai_admin = {
                let st = sh.st.lock().unwrap();
                // A local downgrade may have cut this use after admission but
                // before the worker ran. Register under the same lock as revoke.
                if !can_register(&st, device, &guard.token) {
                    conn.close(net::CLOSE_DISCONNECTED.into(), b"permission revoked");
                    return;
                }
                host::track(&conn);
                st.settings.ai_admin
            };
            log!(
                "{name} ({}): {what:?}{}",
                device.fmt_short(),
                if what == term::What::Exec { format!(" {:?}", open.text) } else { String::new() }
            );
            sh.changed();
            let r = term::serve(
                open.clone(), conn.clone(), send, recv, sh.opts.service, ai_admin,
                #[cfg(win_mac_desktop)]
                sh.vdisplay.clone(),
            ).await;
            // The stream is finished. Neither DPI restoration nor audit I/O
            // should keep a hosting use alive or postpone its LINGER timer.
            drop(guard);
            #[cfg(win_mac_desktop)]
            host::untrack(&conn, &sh.privacy).await;
            #[cfg(not(win_mac_desktop))]
            host::remove(&conn);
            if let Err(e) = &r {
                log!("{what:?} for {name}: {e:#}");
            }
            append_agent_audit(&sh.opts.key, device, &name, &open, &r, started.elapsed().as_millis() as u64);
        });
    };

    // `admit_inner` already acquired the first hosting use for `open`.
    spawn_stream(sh.clone(), conn.clone(), open, send, recv, name, token, active.clone());

    // Keep accepting additional bi-streams on this admitted connection (pooled CLI reuse).
    // Old v1 clients close `conn` immediately after 1 stream, which terminates this loop at once.
    loop {
        let wait = if active.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            Duration::from_secs(180)
        } else {
            Duration::from_secs(3600)
        };
        tokio::select! {
            _ = conn.closed() => break,
            res = tokio::time::timeout(wait, conn.accept_bi()) => {
                match res {
                    Ok(Ok((mut s2, mut r2))) => {
                        let open2 = match tokio::time::timeout(Duration::from_secs(5), term::read_frame(&mut r2)).await {
                            Ok(Ok(Some((term::OPEN, b)))) => term::Open::decode(&b).ok(),
                            _ => None,
                        };
                        if let Some(open2) = open2 {
                            // A pooled transport is not a grant. Re-read this host's
                            // saved permissions and lock policy for every new stream.
                            let (name, _, token, _) = match admit_inner(
                                &sh, device, &conn, &mut s2, &term::frame(term::WAITING, &[]),
                                Access::terminal(open2.what), false,
                            ).await {
                                Ok(a) => a,
                                Err(code) => {
                                    conn.close(code.into(), b"terminal access refused");
                                    break;
                                }
                            };
                            spawn_stream(sh.clone(), conn.clone(), open2, s2, r2, name, token, active.clone());
                        }
                    }
                    Ok(Err(_)) => break,
                    Err(_) => {
                        if active.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                            conn.close(0u32.into(), b"idle");
                            break;
                        }
                    }
                }
            }
        }
    }
    sh.changed();
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    #[cfg(feature = "desktop")]
    Desktop,
    Shell,
    Command,
    AdminWrite,
}

impl Access {
    fn terminal(what: term::What) -> Self {
        if what == term::What::Shell { Self::Shell } else { Self::Command }
    }
}

#[cfg(win_mac_desktop)]
pub(super) fn desktop_unlocked() -> bool {
    #[cfg(windows)]
    { desktop::user_desktop_shown() && !desktop::lock_screen_shown() }
    #[cfg(target_os = "macos")]
    { desktop::unlocked_for_access() }
}

// Query login1 outside the state mutex. Desktop sessions on Linux have
// their own mandatory local check; headless nodes have no screen lock.
pub(super) async fn unlock_check(_sh: &Shared, _access: Access) -> impl Fn() -> bool + Copy {
    #[cfg(win_mac_desktop)]
    { desktop_unlocked }
    #[cfg(linux_desktop)]
    {
        let needed = _access != Access::Desktop && !_sh.st.lock().unwrap().settings.lock_control;
        let unlocked = needed && crate::wayland::unlocked().await.unwrap_or(false);
        move || unlocked
    }
    #[cfg(not(feature = "desktop"))]
    { || true }
}

// Check before consulting any current session, LINGER slot or service handoff.
pub(super) fn check_access(
    st: &St, device: &EndpointId, access: Access, unlocked: impl FnOnce() -> bool,
) -> Result<(), u32> {
    match access {
        Access::Shell | Access::Command | Access::AdminWrite => {
            let saved = st.store.get(device).ok_or(net::CLOSE_NOT_MET)?;
            if !saved.auto_accept { return Err(net::CLOSE_LOCKED); }
        }
        #[cfg(linux_desktop)]
        Access::Desktop => return st.store.get(device).map(|_| ()).ok_or(net::CLOSE_NOT_MET),
        #[cfg(win_mac_desktop)]
        Access::Desktop => {}
    }
    if !st.settings.lock_control && !unlocked() { return Err(net::CLOSE_LOCKED); }
    Ok(())
}

#[cfg(windows)]
fn check_update_handoff(update: &tokio::sync::Semaphore) -> Result<(), u32> {
    if update.is_closed() { Err(net::CLOSE_HANDOFF) } else { Ok(()) }
}

#[cfg(all(test, windows))]
#[test]
fn only_committed_update_hands_off_new_sessions() {
    let update = tokio::sync::Semaphore::new(1);
    let permit = update.try_acquire().unwrap();
    assert_eq!(check_update_handoff(&update), Ok(())); // Download in progress.
    update.close();
    assert_eq!(check_update_handoff(&update), Err(net::CLOSE_HANDOFF));
    drop(permit);
    assert_eq!(check_update_handoff(&update), Err(net::CLOSE_HANDOFF));
}

async fn admit_inner(
    sh: &Arc<Shared>,
    device: EndpointId,
    conn: &Connection,
    send: &mut iroh::endpoint::SendStream,
    waiting: &[u8],
    access: Access,
    allow_preempt: bool,
) -> Result<(String, bool, HostingToken, bool), u32> {
    #[cfg(win_mac_desktop)]
    let prompt;
    let desktop_shown;
    {
        // Order A→B and B→C transfers, without holding the node lock during OS work.
        static ADMISSION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _admission = ADMISSION.lock().await;
        desktop_shown = unlock_check(sh, access).await;
        let mut st = sh.st.lock().unwrap();
        if device == sh.me {
            return Err(net::CLOSE_NOT_MET);
        }
        if conn.close_reason().is_some() { return Err(net::CLOSE_DISCONNECTED); }
        check_access(&st, &device, access, desktop_shown)?;
        #[cfg(windows)]
        check_update_handoff(&sh.pending_update)?;
        let name = sh.shown_name(&st, &device);
        let listed = st.store.get(&device).cloned();
        let auto_accept = listed.as_ref().is_some_and(|d| d.auto_accept);
        hosting_over(&mut st);
        let mut evicted = None;
        let mut yielded_from = None;
        match &st.hosting {
            Some(h) if h.id != device => {
                if can_yield_idle_hosting(h.id, h.uses, device, auto_accept) {
                    log!("yielding idle LINGER for {} to auto-accept device {name} ({})", h.name, device.fmt_short());
                    yielded_from = Some(h.id);
                    st.hosting = None;
                } else if can_preempt_active_hosting(h.id, h.uses, st.active_terms, device, auto_accept, allow_preempt) {
                    let old = st.hosting.take().unwrap();
                    old.cut.store(true, std::sync::atomic::Ordering::SeqCst);
                    #[cfg(win_mac_desktop)]
                    crate::sessions::mark_taken_over_slot(Arc::as_ptr(&old.cut) as usize);
                    evicted = Some((old.id, old.cut));
                } else {
                    return Err(net::CLOSE_BUSY);
                }
            }
            Some(h) if h.cut.load(std::sync::atomic::Ordering::SeqCst) => return Err(net::CLOSE_BUSY),
            _ => {}
        }
        let new_slot = st.hosting.is_none();
        if auto_accept {
            let mut shown = name;
            if st.handoff_host.as_ref().is_some_and(|(hid, _, deadline)| *hid == device && Instant::now() < *deadline) {
                let (_, hname, _) = st.handoff_host.take().unwrap();
                if !hname.is_empty() { shown = hname; }
                log!("resumed hosting {shown} ({}) after service handoff", device.fmt_short());
            }
            let token = start_hosting(sh, &mut st, device, &shown, access);
            drop(st);
            if let Some(old_id) = yielded_from {
                #[cfg(win_mac_desktop)]
                if access == Access::Desktop {
                    sh.privacy.transfer_owner(&old_id.to_string(), &device.to_string());
                }
                #[cfg(not(win_mac_desktop))]
                let _ = old_id;
            }
            if let Some((old_id, old_cut)) = evicted {
                #[cfg(win_mac_desktop)]
                sh.privacy.transfer_owner(&old_id.to_string(), &device.to_string());
                crate::sessions::close_slot(Arc::as_ptr(&old_cut) as usize, net::CLOSE_TAKEN_OVER);
                log!("desktop takeover: {} → {}", old_id.fmt_short(), device.fmt_short());
                sh.changed();
                // A local revoke can cut the successor while transfer_owner waits
                // for the old privacy operation, before its disconnect snapshot
                // sees the new owner. Honor that revoke against the transferred owner.
                if token.load(std::sync::atomic::Ordering::SeqCst) {
                    #[cfg(all(win_mac_desktop, windows))]
                    if let Some(id) = sh.privacy.active_lease_id()
                        && let Err(e) = sh.privacy.disconnect_lease(id, Some(&device.to_string()))
                    {
                        log!("privacy: revoked takeover cleanup failed: {e:#}");
                    }
                    #[cfg(all(win_mac_desktop, not(windows)))]
                    if let Err(e) = sh.privacy.disable_from_peer(&device.to_string(), true) {
                        log!("privacy: revoked takeover cleanup failed: {e:#}");
                    }
                    #[cfg(all(win_mac_desktop, not(windows)))]
                    sh.privacy.restore_dpi_if_idle();
                    return Err(net::CLOSE_DISCONNECTED);
                }
            }
            return Ok((shown, true, token, new_slot));
        }
        // Linux paired devices reach the local approval UI, not an implicit
        // grant. This branch is unreachable for a non-auto terminal.
        #[cfg(not(win_mac_desktop))]
        {
            let _ = (conn, send, waiting);
            #[cfg(linux_desktop)]
            if access == Access::Desktop && listed.is_some() {
                let token = start_hosting(sh, &mut st, device, &name, access);
                return Ok((name, auto_accept, token, new_slot));
            }
            return Err(net::CLOSE_LOCKED);
        }
        #[cfg(win_mac_desktop)]
        {
            if !desktop_shown() {
                return Err(net::CLOSE_LOCKED);
            }
            let met = st.peers.get(&device).and_then(|p| p.met).filter(|m| match m {
                Met::Lan => sh.lan_open(&st),
                Met::Code => sh.lobby_open(&st),
                Met::Room => sh.easytier_has_peer(device),
            });
            // A device asking from the EasyTier room or LAN is met there, as its hello
            // would be (`on_hi`), even if its lobby connection just went away.
            let met = met.or_else(|| {
                if sh.easytier_has_peer(device) && !st.store.is_forgotten(&device) {
                    st.peers.entry(device).or_insert_with(Peer::new).met = Some(Met::Room);
                    return Some(Met::Room);
                }
                let on_lan = st.peers.get(&device).is_some_and(|p| p.on_lan()) || net::lan_addr(conn).is_some();
                (on_lan && st.settings.lan_visible && !st.store.is_forgotten(&device)).then(|| {
                    st.peers.entry(device).or_insert_with(Peer::new).met = Some(Met::Lan);
                    Met::Lan
                })
            });
            let kind = match (&listed, met) {
                (Some(_), _) => Kind::Trusted,
                (None, Some(m)) => Kind::New { via_code: m == Met::Code },
                (None, None) => return Err(net::CLOSE_NOT_MET),
            };
            if st.asking.is_some() {
                return Err(net::CLOSE_BUSY);
            }
            st.asking = Some(name.clone());
            let visibility = (kind == Kind::New { via_code: false }).then(|| sh.lan_visibility.subscribe());
            prompt = (kind, name, visibility);
        }
    }
    #[cfg(win_mac_desktop)]
    {
        let (kind, name, mut visibility) = prompt;
        sh.changed();
        let _ = send.write_all(waiting).await;
        log!("asking whether {name} ({}) may control this computer", device.fmt_short());
        let mut asking = consent::ask(&name, kind, ASK_WAIT);
        let answer = tokio::select! {
            a = &mut asking.rx => a.unwrap_or(Answer::Cancelled),
            _ = lan_visibility_changed(&mut visibility) => {
                asking.cancel();
                Answer::Cancelled
            }
            _ = conn.closed() => {
                asking.cancel();
                Answer::Cancelled
            }
            _ = tokio::time::sleep(ASK_WAIT + Duration::from_secs(2)) => {
                asking.cancel();
                Answer::NoAnswer
            }
        };
        log!("answer for {name}: {answer:?}");
        let mut st = sh.st.lock().unwrap();
        st.asking = None;
        #[cfg(windows)]
        check_update_handoff(&sh.pending_update)?;
        if !desktop_shown() { return Err(net::CLOSE_LOCKED); }
        match answer {
            Answer::Deny => return Err(net::CLOSE_DENIED),
            Answer::NoAnswer | Answer::Cancelled => return Err(net::CLOSE_NO_ANSWER),
            Answer::Allow => {}
            Answer::AllowAlways => {
                // As if the user had made it "my device" in the lobby.
                if let Some(d) = st.store.get_mut(&device).filter(|d| !d.auto_accept) {
                    d.auto_accept = true;
                    sh.save(&mut st);
                    log!("{name} ({}) is now allowed without asking", device.fmt_short());
                    sh.ensure(&mut st, device);
                }
            }
        }
        if conn.close_reason().is_some() || lan_consent_expired(st.settings.lan_visible, visibility.as_ref()) {
            return Err(net::CLOSE_NO_ANSWER);
        }
        if st.hosting.as_ref().is_some_and(|h| h.id != device) {
            return Err(net::CLOSE_BUSY);
        }
        let auto_accept = st.store.get(&device).is_some_and(|d| d.auto_accept);
        let new_slot = st.hosting.is_none();
        let token = start_hosting(sh, &mut st, device, &name, access);
        Ok((name, auto_accept, token, new_slot))
    }
}

#[cfg(win_mac_desktop)]
pub(super) async fn lan_visibility_changed(visibility: &mut Option<watch::Receiver<bool>>) {
    if let Some(visibility) = visibility {
        let _ = visibility.changed().await;
    } else {
        std::future::pending::<()>().await;
    }
}

#[cfg(any(test, win_mac_desktop))]
pub(super) fn lan_consent_expired(visible: bool, visibility: Option<&watch::Receiver<bool>>) -> bool {
    visibility.is_some_and(|v| !visible || v.has_changed().unwrap_or(true))
}

/// Whether an incoming `remember` request (`meet::EVENT_ASK`) should pop up a
/// native desktop consent dialog instead of waiting silently for a closed lobby.
#[cfg(any(test, win_mac_desktop))]
pub(super) fn should_prompt_remember_popup(lobby_ui_visible: bool, asking_busy: bool, user_desktop: bool) -> bool {
    !lobby_ui_visible && !asking_busy && user_desktop
}

/// An idle hosting slot (`uses == 0`, only keeping `LINGER` alive after an
/// `exec`/copy or dropped session) yields immediately when another saved
/// "my computer" (`auto_accept`) connects instead of returning `CLOSE_BUSY`.
pub(super) fn can_yield_idle_hosting(host_id: EndpointId, uses: u32, incoming: EndpointId, auto_accept: bool) -> bool {
    host_id != incoming && uses == 0 && auto_accept
}

pub(super) fn can_preempt_active_hosting(
    host_id: EndpointId, uses: u32, active_terms: usize, incoming: EndpointId, auto_accept: bool, allow_preempt: bool,
) -> bool {
    host_id != incoming && uses > 0 && active_terms == 0 && auto_accept && allow_preempt
}

fn start_hosting(_sh: &Arc<Shared>, st: &mut St, id: EndpointId, name: &str, access: Access) -> HostingToken {
    if matches!(access, Access::Command | Access::Shell) { st.active_terms += 1; }
    if let Some(h) = st.hosting.as_mut().filter(|h| h.id == id) {
        h.uses += 1;
        h.idle_since = None;
        return h.cut.clone();
    }
    let cut = Arc::new(std::sync::atomic::AtomicBool::new(false));
    #[cfg(win_mac_desktop)]
    let bar = {
        let cut = cut.clone();
        let node = Arc::downgrade(_sh);
        let disconnect = move || {
            let Some(node) = node.upgrade() else { return };
            let st = node.st.lock().unwrap();
            // A stale bar must not end a replacement session, even for the same device.
            if st.hosting.as_ref().is_some_and(|h| Arc::ptr_eq(&h.cut, &cut)) {
                node.disconnect_hosted_device(st, id);
            }
        };
        #[cfg(windows)]
        let bar = {
            let node = Arc::downgrade(_sh);
            ctlbar::show_with_receiving(name, disconnect, move || node.upgrade().is_some_and(|sh| sh.files.receiving()))
        };
        #[cfg(not(windows))]
        let bar = ctlbar::show(name, disconnect);
        bar
    };
    st.hosting = Some(Hosting {
        id, name: name.to_string(), uses: 1, idle_since: None, cut: cut.clone(),
        #[cfg(win_mac_desktop)]
        _bar: bar,
    });
    cut
}

/// One use of the hosting ended. `linger`: it was a command or a copy, or a
/// desktop whose connection was lost. The slot is only for scheduling;
/// every new use still has to pass the host's current admission policy.
fn end_use(st: &mut St, token: &HostingToken, linger: bool) {
    let Some(h) = st.hosting.as_mut().filter(|h| Arc::ptr_eq(&h.cut, token)) else { return };
    h.uses = h.uses.saturating_sub(1);
    if h.uses > 0 {
        return;
    }
    if linger && !h.cut.load(std::sync::atomic::Ordering::SeqCst) {
        h.idle_since = Some(Instant::now());
    } else {
        st.hosting = None;
    }
}

/// Clears a hosting nothing uses any more (`LINGER` over, or 【断开】).
pub(super) fn hosting_over(st: &mut St) -> bool {
    let over = st.hosting.as_ref().is_some_and(|h| {
        h.uses == 0 && (h.cut.load(std::sync::atomic::Ordering::SeqCst) || h.idle_since.is_none_or(|t| t.elapsed() >= LINGER))
    });
    if over {
        st.hosting = None;
    }
    over
}

#[cfg(all(test, windows, feature = "desktop"))]
#[tokio::test]
async fn stuck_disconnect_is_generation_safe_and_pooled_streams_expire_after_linger() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = super::handoff_tests::temp_dir("disconnect-stuck-uses");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n")?;
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let node = Node::start(opts).await?;
    let peer = SecretKey::generate().public();
    // Inert native handle: no control bar windows are created by this test.
    let slot = || Hosting {
        id: peer, name: String::new(), uses: 1, idle_since: None, cut: Default::default(),
        _bar: Default::default(),
    };
    let active = Arc::new(AtomicUsize::new(0));
    let stream = || {
        let mut st = node.sh.st.lock().unwrap();
        let token = start_hosting(&node.sh, &mut st, peer, "peer", Access::Command);
        active.fetch_add(1, Ordering::SeqCst);
        HostingUseGuard { sh: node.sh.clone(), active: active.clone(), token, linger: true }
    };
    for lobby in [false, true] {
        node.sh.st.lock().unwrap().hosting = Some(slot());
        let old = stream();
        let token = old.token.clone();
        if lobby {
            assert!(node.request("disconnect").starts_with("ok\t"));
        } else {
            node.sh.disconnect_hosted_device(node.sh.st.lock().unwrap(), peer);
        }
        {
            let mut st = node.sh.st.lock().unwrap();
            assert!(token.load(Ordering::SeqCst));
            assert!(st.hosting.is_none());
            assert_eq!(st.active_terms, 1); // update gate still sees the old work
            st.hosting = Some(slot());
            assert!(!can_register(&st, peer, &token));
        }
        drop(old);
        let mut st = node.sh.st.lock().unwrap();
        assert_eq!(st.active_terms, 0);
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert_eq!(st.hosting.as_ref().unwrap().uses, 1);
        end_use(&mut st, &token, false);
        assert_eq!(st.hosting.as_ref().unwrap().uses, 1);
    }
    // Finish the replacement desktop with eight concurrent commands pending.
    let mut guards: Vec<_> = (0..8).map(|_| stream()).collect();
    {
        let mut st = node.sh.st.lock().unwrap();
        end_use(&mut st, &guards[0].token, false);
    }
    while let Some(guard) = guards.pop() {
        drop(guard);
        let mut st = node.sh.st.lock().unwrap();
        let h = st.hosting.as_ref().unwrap();
        assert_eq!(h.uses as usize, guards.len());
        assert_eq!(st.active_terms, guards.len());
        assert_eq!(active.load(Ordering::SeqCst), guards.len());
        assert_eq!(h.idle_since.is_some(), guards.is_empty());
        assert!(!hosting_over(&mut st));
    }
    let next = stream();
    assert!(node.sh.st.lock().unwrap().hosting.as_ref().unwrap().idle_since.is_none());
    drop(next);
    {
        let mut st = node.sh.st.lock().unwrap();
        st.hosting.as_mut().unwrap().idle_since = Some(Instant::now() - LINGER);
        assert!(hosting_over(&mut st));
        assert!(st.hosting.is_none());
    }
    node.stop().await;
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
