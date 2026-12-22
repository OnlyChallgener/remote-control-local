//! All uses of the host's authenticated transports, including pooled file/terminal streams.
use crate::net;
use iroh::endpoint::Connection;
use std::{collections::BTreeSet, sync::Mutex};

pub(crate) static SESSIONS: Mutex<SessionRegistry> = Mutex::new(SessionRegistry::new());
pub(crate) const TAKEN_OVER_REASON: &[u8] = b"taken over by another device";

#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Window { Primary, Detached, Scoped }

pub(crate) struct Entry {
    pub conn: Connection,
    slot: usize,
    // A stopped desktop still owns its disconnect policy until its handler exits.
    tracked: bool,
    pub desktop: Option<(String, Window)>,
    #[cfg(win_mac_desktop)]
    pub lease: Option<crate::host::DetachedEntry>,
}

pub(crate) struct SessionRegistry {
    pub entries: Vec<Entry>,
    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    lock_on_disconnect: BTreeSet<String>,
    pub(crate) taken_over: BTreeSet<usize>,
}

impl SessionRegistry {
    pub(crate) const fn new() -> Self {
        Self { entries: Vec::new(), lock_on_disconnect: BTreeSet::new(), taken_over: BTreeSet::new() }
    }

    pub(crate) fn track(&mut self, conn: &Connection, slot: usize) -> &mut Entry {
        self.entries.push(Entry { conn: conn.clone(), slot, tracked: true, desktop: None,
            #[cfg(win_mac_desktop)] lease: None });
        self.entries.last_mut().unwrap()
    }

    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) fn register(&mut self, conn: &Connection, slot: usize, peer: &str, window: Window) {
        // Detached windows have a per-connection identity, not an endpoint-wide identity.
        if window == Window::Primary && let Some(i) = self.entries.iter().position(|e|
            e.desktop.as_ref().is_some_and(|(p, w)| p == peer && *w == Window::Primary)) {
            let old = self.entries.swap_remove(i);
            old.conn.close(net::CLOSE_REPLACED.into(), b"primary session replaced");
        }
        self.track(conn, slot).desktop = Some((peer.to_owned(), window));
    }

    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) fn contains_window(&self, peer: &str, primary: bool) -> bool {
        self.entries.iter().any(|e| e.desktop.as_ref().is_some_and(|(p, w)|
            p == peer && *w != Window::Scoped && (!primary || *w == Window::Primary)))
    }

    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) fn has_unique_primary(&self, peer: &str, sid: usize) -> bool {
        self.entries.iter().any(|e| e.conn.stable_id() == sid && e.desktop.as_ref()
            .is_some_and(|(p, w)| p == peer && *w == Window::Primary))
    }

    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) fn set_lock_on_disconnect(&mut self, peer: &str, on: bool) {
        if on { self.lock_on_disconnect.insert(peer.to_owned()); } else { self.lock_on_disconnect.remove(peer); }
    }

    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub(crate) fn unregister(&mut self, sid: usize, peer: &str) -> Option<bool> {
        let i = self.entries.iter().position(|e| e.conn.stable_id() == sid);
        if let Some(i) = i {
            let e = self.entries.swap_remove(i);
            if e.desktop.as_ref().is_none_or(|(_, w)| *w == Window::Scoped) { return None; }
        } else {
            // A replaced generation cannot schedule disconnect work for its successor.
            return None;
        }
        (!self.contains_window(peer, false)).then(|| self.lock_on_disconnect.remove(peer))
    }

    pub(crate) fn count(&self) -> usize { self.entries.iter().filter(|e| e.tracked).count() }

    fn close_slot(&mut self, slot: usize, code: u32) {
        if slot == 0 { return; }
        self.entries.retain_mut(|e| {
            if e.slot != slot || !e.tracked { return true; }
            let reason: &[u8] = if code == net::CLOSE_TAKEN_OVER {
                self.taken_over.insert(e.conn.stable_id());
                TAKEN_OVER_REASON
            } else { b"host stopped" };
            e.conn.close(code.into(), reason);
            e.tracked = false;
            e.desktop.is_some()
        });
    }
}

pub fn close_sessions(code: u32) {
    let reason: &[u8] = match code {
        net::CLOSE_SHUTDOWN => b"restarting or shutting down",
        net::CLOSE_DISCONNECTED => b"disconnected on the host",
        _ => b"host stopped",
    };
    SESSIONS.lock().unwrap().entries.retain_mut(|e| {
        e.conn.close(code.into(), reason);
        e.tracked = false;
        e.desktop.is_some()
    });
}

pub fn session_count() -> usize { SESSIONS.lock().unwrap().count() }

pub fn track(conn: &Connection) { track_slot(conn, 0); }
pub(crate) fn track_slot(conn: &Connection, slot: usize) { SESSIONS.lock().unwrap().track(conn, slot); }

#[cfg(win_mac_desktop)]
pub(crate) fn mark_taken_over_slot(slot: usize) {
    assert_ne!(slot, 0);
    let mut registry = SESSIONS.lock().unwrap();
    let SessionRegistry { entries, taken_over, .. } = &mut *registry;
    taken_over.extend(entries.iter().filter(|e| e.slot == slot && e.tracked).map(|e| e.conn.stable_id()));
}

#[cfg(win_mac_desktop)]
pub(crate) fn is_taken_over_id(id: usize) -> bool { SESSIONS.lock().unwrap().taken_over.contains(&id) }

pub(crate) fn close_slot(slot: usize, code: u32) { SESSIONS.lock().unwrap().close_slot(slot, code); }
#[cfg(linux_desktop)]
pub(crate) fn take_taken_over(conn: &Connection) -> bool {
    SESSIONS.lock().unwrap().taken_over.remove(&conn.stable_id())
}

pub fn remove(conn: &Connection) -> bool {
    let mut registry = SESSIONS.lock().unwrap();
    // A pooled connection may serve multiple streams. Only this use ended.
    if let Some(i) = registry.entries.iter().position(|e| e.conn.stable_id() == conn.stable_id() && e.desktop.is_none()) {
        registry.entries.swap_remove(i);
    }
    registry.count() == 0
}

#[cfg(all(test, win_mac_desktop))]
pub(crate) async fn window_links(n: usize) -> (iroh::Endpoint, iroh::Endpoint, Vec<(Connection, Connection)>) {
    use iroh::{Endpoint, EndpointAddr, RelayMode, endpoint::presets::Minimal};
    let alpn = b"test/windows";
    let bind = || Endpoint::builder(Minimal).clear_ip_transports().bind_addr("127.0.0.1:0").unwrap()
        .alpns(vec![alpn.to_vec()]).relay_mode(RelayMode::Disabled).bind();
    let (host, viewer) = tokio::join!(bind(), bind());
    let (host, viewer) = (host.unwrap(), viewer.unwrap());
    let addr = EndpointAddr::new(host.id()).with_ip_addr(host.bound_sockets()[0]);
    let mut links = Vec::new();
    for _ in 0..n {
        let (client, server) = tokio::join!(viewer.connect(addr.clone(), alpn), async { host.accept().await.unwrap().await });
        links.push((client.unwrap(), server.unwrap()));
    }
    (host, viewer, links)
}

#[cfg(test)]
#[tokio::test]
async fn close_slot_isolates_windows_terminal_and_successor_and_consumes_marks() -> anyhow::Result<()> {
    use iroh::{Endpoint, EndpointAddr, RelayMode, endpoint::{presets::Minimal, ConnectionError}};

    let alpn = b"test/takeover";
    let bind = || Endpoint::builder(Minimal).clear_ip_transports().bind_addr("127.0.0.1:0").unwrap()
        .alpns(vec![alpn.to_vec()]).relay_mode(RelayMode::Disabled).bind();
    let server = bind().await?;
    let addr = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
    let mut clients = Vec::new();
    let mut peers = Vec::new();
    let mut registry = SessionRegistry::new();
    // Different ephemeral window identities share one authenticated device slot.
    for slot in [71, 71, 72, 0] {
        let client = bind().await?;
        let (remote, host) = tokio::join!(client.connect(addr.clone(), alpn), async {
            server.accept().await.unwrap().await
        });
        let host = host?;
        registry.track(&host, slot);
        peers.push((remote?, host));
        clients.push(client);
    }
    registry.close_slot(0, net::CLOSE_TAKEN_OVER);
    assert_eq!(registry.count(), 4);
    registry.close_slot(71, net::CLOSE_TAKEN_OVER);
    assert_eq!(registry.entries.iter().filter(|e| e.tracked).map(|e| e.slot).collect::<Vec<_>>(), [72, 0]);
    for (remote, host) in &peers[..2] {
        let reason = tokio::time::timeout(std::time::Duration::from_secs(3), remote.closed()).await?;
        assert!(matches!(reason, ConnectionError::ApplicationClosed(c)
            if c.error_code.into_inner() == u64::from(net::CLOSE_TAKEN_OVER) && c.reason.as_ref() == TAKEN_OVER_REASON));
        assert!(registry.taken_over.remove(&host.stable_id()));
        assert!(!registry.taken_over.remove(&host.stable_id()));
    }
    for (remote, host) in &peers[2..] {
        assert!(remote.close_reason().is_none() && host.close_reason().is_none());
        assert!(!registry.taken_over.remove(&host.stable_id()));
    }
    registry.close_slot(72, net::CLOSE_DISCONNECTED);
    assert!(!registry.taken_over.remove(&peers[2].1.stable_id()));
    for client in clients { client.close().await; }
    server.close().await;
    Ok(())
}
