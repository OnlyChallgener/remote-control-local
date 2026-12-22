//! Runs the relay: iroh-relay with [`Policy`] as its access control and the
//! claim / guests / invites / meet / watch routes, and keeps the policy's roster in
//! step with `owners.txt` (which the management screen may change while it
//! runs). It also writes `status.txt` every few seconds: when it started
//! and which devices are connected, for the management screen to show.

use std::{
    collections::{BTreeMap, HashMap},
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use anyhow::{Result, anyhow};
use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, response::Builder};
use http_body_util::{Full, channel::Channel};
use hyper::body::Incoming;
use iroh_base::{EndpointId, RelayUrl};
use iroh_relay::server::{
    self as relay, CertConfig, QuicConfig, RelayConfig, ServerConfig, TlsConfig,
    http_server::{BytesBody, Established, HyperHandler, HyperResult},
};
use rc_ident::{proof::unix_now, relay_code::RelayCode};
use tokio::{runtime::{Handle, RuntimeFlavor}, sync::oneshot};
use tracing::{info, warn};

use crate::{
    api::{self, ClaimRequest, GuestsRequest, InvitesRequest, MeetRequest, Refusal, WatchRequest},
    config::{Config, Resolved},
    policy::Policy,
    state::{ActiveMeet, Code, Status, Store},
};

struct Shared {
    store: Store,
    policy: Arc<Policy>,
    urls: Vec<RelayUrl>,
    /// Signed requests seen (device, nonce) and when they may be forgotten.
    seen: Mutex<HashMap<(EndpointId, [u8; 16]), u64>>,
    /// One change to the state files at a time within this process.
    writing: Mutex<()>,
    /// Bumped on every roster reload: the open watches look again.
    roster: tokio::sync::watch::Sender<()>,
}

impl Shared {
    fn reload(&self) -> Result<()> {
        let owners = self.store.owners()?;
        let guests = guest_ids(self.store.guests()?);
        let kicked = self.store.kicked()?.into_iter().map(|k| (k.owner, k.guest));
        self.policy.set_roster(owners.iter().map(|o| (o.id, o.code)), guests, kicked);
        self.roster.send_replace(());
        Ok(())
    }

    /// An owner's watch (see `api`): `sync` at once and whenever a guest is
    /// newly kicked under it, an empty line every `WATCH_BEAT` otherwise. It
    /// ends when the owner is deleted or goes away.
    fn watch(self: &Arc<Self>, header: &str) -> Result<BytesBody, Refusal> {
        let req = WatchRequest::decode(header).map_err(|_| Refusal::BadRequest)?;
        self.signed_by_owner("watch", &req.device, req.time, req.nonce)?;
        let owner = req.device;
        let (mut tx, body) = Channel::<Bytes, Infallible>::new(4);
        let sh = self.clone();
        tokio::spawn(async move {
            let mut roster = sh.roster.subscribe();
            let mut kicks = sh.policy.kicks_of(&owner);
            let mut line: &'static [u8] = b"sync\n";
            loop {
                if tx.send_data(Bytes::from_static(line)).await.is_err() {
                    return;
                }
                line = b"\n";
                let beat = tokio::time::sleep(Duration::from_secs(api::WATCH_BEAT));
                tokio::pin!(beat);
                loop {
                    tokio::select! {
                        r = roster.changed() => if r.is_err() { return },
                        _ = &mut beat => break,
                    }
                    if !sh.policy.is_owner(&owner) {
                        info!("watch of {}: no longer an owner", owner.fmt_short());
                        return;
                    }
                    let now = sh.policy.kicks_of(&owner);
                    let new = now.difference(&kicks).next().is_some();
                    kicks = now;
                    if new {
                        line = b"sync\n";
                        break;
                    }
                }
            }
        });
        Ok(Box::new(body))
    }

    /// The checks every signed owner request goes through: time, owner, once.
    fn signed_by_owner(&self, what: &str, device: &EndpointId, time: u64, nonce: [u8; 16]) -> Result<(), Refusal> {
        let now = unix_now();
        if time.abs_diff(now) > api::MAX_SKEW {
            info!("{what} by {}: clock off by {} s", device.fmt_short(), time.abs_diff(now));
            return Err(Refusal::Clock);
        }
        if !self.policy.is_owner(device) {
            info!("{what} by {}: not an owner", device.fmt_short());
            return Err(Refusal::NotOwner);
        }
        let mut seen = self.seen.lock().unwrap();
        seen.retain(|_, until| *until > now);
        if seen.insert((*device, nonce), time + 2 * api::MAX_SKEW).is_some() {
            return Err(Refusal::Replay);
        }
        Ok(())
    }

    /// A device joins with one of the relay's codes: it is an owner now,
    /// in that code's group. The code stays valid.
    fn claim(&self, header: &str) -> Result<String, Refusal> {
        let req = ClaimRequest::decode(header).map_err(|_| Refusal::BadRequest)?;
        let _g = self.writing.lock().unwrap();
        let server = |e: anyhow::Error| {
            warn!("claim: {e:#}");
            Refusal::Server
        };
        let Some(code) = self.store.code_with(&req.claim_key).map_err(server)? else {
            info!("claim by {}: no such code", req.device.fmt_short());
            return Err(Refusal::UnknownKey);
        };
        self.store.join(req.device, code.n, &req.name).map_err(server)?;
        self.reload().map_err(server)?;
        info!("{} ({}) joined with {}: it is an owner now", req.device.fmt_short(), req.name, code.shown_name());
        Ok("ok".into())
    }

    fn set_guests(&self, header: &str) -> Result<String, Refusal> {
        let req = GuestsRequest::decode(header).map_err(|_| Refusal::BadRequest)?;
        self.signed_by_owner("guests", &req.device, req.time, req.nonce)?;
        let _g = self.writing.lock().unwrap();
        let (kept, dropped) = self.store.reconcile_kicked(&req.device, &req.guests).map_err(|e| {
            warn!("guests: {e:#}");
            Refusal::Server
        })?;
        self.store.set_guests(&req.device, &kept).map_err(|e| {
            warn!("guests: {e:#}");
            Refusal::Server
        })?;
        info!("{} lists {} guest(s)", req.device.fmt_short(), kept.len());
        self.policy.sync_guests_and_kicks(
            req.device,
            kept.into_iter().map(|g| g.id).collect(),
            &dropped,
        );
        if dropped.is_empty() {
            Ok("ok".into())
        } else {
            let ids: Vec<String> = dropped.into_iter().map(|id| id.to_string()).collect();
            Ok(format!("drop\t{}", ids.join("\t")))
        }
    }

    fn set_invites(&self, header: &str) -> Result<String, Refusal> {
        let req = InvitesRequest::decode(header).map_err(|_| Refusal::BadRequest)?;
        self.signed_by_owner("invites", &req.device, req.time, req.nonce)?;
        let _g = self.writing.lock().unwrap();
        self.store.set_invites(&req.device, &req.invites).map_err(|e| {
            warn!("invites: {e:#}");
            Refusal::Server
        })?;
        info!("{} has {} unused connection code(s)", req.device.fmt_short(), req.invites.len());
        Ok("ok".into())
    }

    /// A device not on the roster with an owner's connection code: the two
    /// may reach each other for a while (see `policy`).
    fn meet(&self, header: &str) -> Result<String, Refusal> {
        let req = MeetRequest::decode(header).map_err(|_| Refusal::BadRequest)?;
        let (o, d) = (req.owner.fmt_short(), req.device.fmt_short());
        if self.policy.is_kicked(&req.owner, &req.device) {
            info!("{d} brought a connection code of {o}: kicked");
            return Err(Refusal::UnknownInvite);
        }
        if self.policy.admitted(&req.owner, &req.device) {
            return Ok("ok".into());
        }
        if !self.policy.is_owner(&req.owner) {
            info!("{d} brought a connection code of {o}: not an owner");
            return Err(Refusal::UnknownInvite);
        }
        let _g = self.writing.lock().unwrap();
        let taken = self.store.take_invite(&req.owner, &req.token).map_err(|e| {
            warn!("meet: {e:#}");
            Refusal::Server
        })?;
        if !taken {
            info!("{d} brought a connection code of {o}: unknown, used or expired");
            return Err(Refusal::UnknownInvite);
        }
        self.policy.admit(req.owner, req.device, &req.name, unix_now() + api::MEET_KEEP);
        info!("{d} ({}) brought a connection code of {o}: the two may meet here", req.name);
        Ok("ok".into())
    }
}

fn reply(res: Builder, r: Result<String, Refusal>) -> HyperResult<Response<BytesBody>> {
    let (status, body) = match r {
        Ok(b) => (StatusCode::OK, b),
        Err(e) => (e.status(), e.word().to_string()),
    };
    let body: BytesBody = Box::new(Full::new(Bytes::from(body)));
    Ok(res.status(status).header("content-type", "text/plain; charset=utf-8").body(body)?)
}

fn watch_route(sh: &Arc<Shared>) -> HyperHandler {
    let sh = sh.clone();
    Box::new(move |req: Request<Incoming>, res: Builder| {
        let r = match req.headers().get(api::HEADER).and_then(|v| v.to_str().ok()) {
            Some(h) => sh.watch(h),
            None => Err(Refusal::BadRequest),
        };
        match r {
            Ok(body) => {
                // A signed owner's watch stays open past the relay's 30 s limit
                // for connections that never become a relay connection.
                if let Some(e) = req.extensions().get::<Established>() {
                    e.confirm();
                }
                Ok(res
                    .status(StatusCode::OK)
                    .header("content-type", "text/plain; charset=utf-8")
                    .header("cache-control", "no-store")
                    .body(body)?)
            }
            Err(e) => reply(res, Err(e)),
        }
    })
}

fn route(sh: &Arc<Shared>, f: fn(&Shared, &str) -> Result<String, Refusal>) -> HyperHandler {
    let sh = sh.clone();
    Box::new(move |req: Request<Incoming>, res: Builder| {
        let r = match req.headers().get(api::HEADER).and_then(|v| v.to_str().ok()) {
            Some(h) => {
                if Handle::try_current()
                    .is_ok_and(|rt| rt.runtime_flavor() == RuntimeFlavor::MultiThread)
                {
                    tokio::task::block_in_place(|| f(&sh, h))
                } else {
                    f(&sh, h)
                }
            }
            None => Err(Refusal::BadRequest),
        };
        reply(res, r)
    })
}

/// A running relay. Dropping it stops the server.
pub struct Relay {
    server: relay::Server,
    shared: Arc<Shared>,
    stop_watch: oneshot::Sender<()>,
    watch: tokio::task::JoinHandle<()>,
}

impl Relay {
    pub async fn spawn(cfg: &Config, resolved: Resolved) -> Result<Relay> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let store = Store::new(&cfg.state_dir);
        store.upgrade()?;
        // Sample before loading: a change during startup must be seen by the poller.
        let stamps = roster_stamps(&store)?;
        let owners: Vec<(EndpointId, u32)> = store.owners()?.iter().map(|o| (o.id, o.code)).collect();
        let guests = guest_ids(store.guests()?);
        let kicked = store.kicked()?.into_iter().map(|k| (k.owner, k.guest));
        let policy = Arc::new(Policy::new(owners, guests, kicked));
        let shared = Arc::new(Shared {
            store,
            policy: policy.clone(),
            urls: resolved.urls,
            seen: Mutex::default(),
            writing: Mutex::default(),
            roster: tokio::sync::watch::Sender::new(()),
        });
        let tls = resolved.server_tls;
        let mut rc = RelayConfig::new(cfg.http_bind_addr);
        rc.tls = Some(TlsConfig::new(cfg.tls.https_bind_addr, CertConfig::Manual { server_config: tls }));
        rc.access = policy;
        rc.enable_udp_relay = true;
        rc.handlers = vec![
            (Method::POST, api::CLAIM_PATH, route(&shared, Shared::claim)),
            (Method::POST, api::GUESTS_PATH, route(&shared, Shared::set_guests)),
            (Method::POST, api::INVITES_PATH, route(&shared, Shared::set_invites)),
            (Method::POST, api::MEET_PATH, route(&shared, Shared::meet)),
            (Method::POST, api::WATCH_PATH, watch_route(&shared)),
        ];
        #[allow(clippy::field_reassign_with_default)]
        let mut sc = ServerConfig::default();
        sc.relay = Some(rc);
        sc.quic = cfg.enable_quic_addr_discovery.then(|| QuicConfig::new(cfg.quic_bind_addr()));
        let server = relay::Server::spawn(sc).await.map_err(|e| anyhow!("start the relay: {e:#}"))?;
        if let Err(err) = cfg.save_urls(&shared.urls) {
            if let Err(stop) = server.shutdown().await {
                warn!("shutdown after failing to save relay URLs: {stop:#}");
            }
            return Err(err);
        }
        let (stop_watch, stop) = oneshot::channel();
        let watch = tokio::spawn(watch_owners(shared.clone(), unix_now(), stamps, stop));
        Ok(Relay { server, shared, stop_watch, watch })
    }

    pub fn https_addr(&self) -> Option<std::net::SocketAddr> {
        self.server.https_addr()
    }

    pub fn quic_addr(&self) -> Option<std::net::SocketAddr> {
        self.server.quic_addr()
    }

    /// The code to print at start: the first one (made on a new relay).
    pub fn first_code(&self) -> Result<Option<String>> {
        Ok(self.shared.store.first_code()?.map(|c| self.code_text(&c)))
    }

    /// What a device pastes to join with `code`.
    pub fn code_text(&self, code: &Code) -> String {
        RelayCode { urls: self.shared.urls.clone(), claim_key: code.key }.encode()
    }

    pub fn online(&self) -> std::collections::HashSet<EndpointId> {
        self.shared.policy.online()
    }

    pub async fn shutdown(self) -> Result<()> {
        // Let any in-flight blocking status write finish before another relay starts.
        drop(self.stop_watch);
        self.watch.await?;
        self.server.shutdown().await.map_err(|e| anyhow!("{e:#}"))
    }

    pub async fn join(&mut self) -> Result<()> {
        self.server.join().await.map_err(|e| anyhow!("{e:#}"))?.map_err(|e| anyhow!("{e:#}"))
    }
}

fn guest_ids(m: BTreeMap<EndpointId, Vec<crate::api::Guest>>) -> BTreeMap<EndpointId, Vec<EndpointId>> {
    m.into_iter().map(|(o, gs)| (o, gs.into_iter().map(|g| g.id).collect())).collect()
}

fn write_status(store: &Store, started: u64, now: u64, online: Vec<EndpointId>, meets: Vec<ActiveMeet>) -> Result<()> {
    // Only a missing file means no history. An unreadable snapshot must survive for the next tick.
    let mut seen = store.status()?.seen;
    for id in &online {
        seen.insert(*id, now);
    }
    store.set_status(&Status { started, written: now, online, seen, meets })
}

type RosterStamps = [Option<SystemTime>; 3];

fn roster_stamps(store: &Store) -> std::io::Result<RosterStamps> {
    let stamp = |path| match std::fs::metadata(path) {
        Ok(m) => m.modified().map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    Ok([stamp(store.owners_path())?, stamp(store.kicked_path())?, stamp(store.guests_path())?])
}

/// Picks up changes other processes make to `owners.txt`, `kicked.txt` and
/// `guests.txt` within a quarter second (a kick on the management screen reaches
/// the owner's watch at once), and writes `status.txt` (connected devices and
/// temporary guests) when they change, looked at every 2 s.
/// All filesystem metadata polls, reloads, and `sync_all()` writes run on
/// Tokio's blocking pool so async relay packet forwarding never stalls.
async fn watch_owners(sh: Arc<Shared>, started: u64, mut last: RosterStamps, mut stop: oneshot::Receiver<()>) {
    let mut shown: Option<(Vec<EndpointId>, Vec<ActiveMeet>)> = None;
    let mut written = 0;
    let mut tick = 0u32;
    loop {
        tokio::select! {
            _ = &mut stop => return,
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
        tick = tick.wrapping_add(1);
        let sh_bg = sh.clone();
        match tokio::task::spawn_blocking(move || -> Result<_> {
            let now = roster_stamps(&sh_bg.store)?;
            if now != last {
                let _guard = sh_bg.writing.lock().unwrap();
                sh_bg.reload()?;
            }
            Ok(now)
        })
        .await
        {
            Ok(Ok(now)) if now != last => {
                last = now;
                info!("roster changed: {} owner(s)", sh.policy.owner_count());
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => warn!("roster reload: {e:#}; keeping the previous list"),
            Err(e) => warn!("roster poll task failed: {e}"),
        }
        if !tick.is_multiple_of(8) {
            continue;
        }
        let mut online: Vec<EndpointId> = sh.policy.online().into_iter().collect();
        online.sort();
        let meets: Vec<ActiveMeet> = sh
            .policy
            .admitted_list()
            .into_iter()
            .map(|(owner, guest, name)| ActiveMeet { owner, guest, name })
            .collect();
        let snap = (online, meets);
        // Again every minute even unchanged: the management screen reads its age.
        if shown.as_ref() != Some(&snap) || unix_now() >= written + 60 {
            let sh_bg = sh.clone();
            let snap_bg = snap.clone();
            let now = unix_now();
            match tokio::task::spawn_blocking(move || {
                write_status(&sh_bg.store, started, now, snap_bg.0, snap_bg.1)
            })
            .await
            {
                Ok(Ok(())) => {
                    shown = Some(snap);
                    written = now;
                }
                Ok(Err(e)) => warn!("status.txt: {e:#}"),
                Err(e) => warn!("status.txt task: {e:#}"),
            }
        }
    }
}

/// `rc-relay serve`: runs until Ctrl+C or SIGTERM.
pub async fn run(cfg: Config, public: &[String]) -> Result<()> {
    let resolved = cfg.resolve(public).await?;
    let hosts: Vec<String> = resolved
        .urls
        .iter()
        .map(|u| format!("{}{}", u.host_str().unwrap_or("?"), u.port().map(|p| format!(":{p}")).unwrap_or_default()))
        .collect();
    let mut relay = Relay::spawn(&cfg, resolved).await?;
    println!("rc-relay started  {}", hosts.join(" · "));
    match relay.first_code()? {
        Some(code) => println!("Relay code (paste this on each of your computers under Settings -> Private Relays):\n{code}"),
        None => println!("No relay codes available: run `rc-relay` in the container console and press n to create one"),
    }
    println!("Manage devices, groups, and kicks: run `rc-relay` in the container console");
    tokio::select! {
        r = relay.join() => r?,
        _ = stop_signal() => info!("stopping"),
    }
    relay.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_roster_read_retries_the_same_timestamp() {
        let dir = std::env::temp_dir().join(format!("rc-relay-reload-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let sh = Arc::new(Shared {
            store: Store::new(&dir),
            policy: Arc::new(Policy::new([], BTreeMap::new(), [])),
            urls: Vec::new(),
            seen: Mutex::default(),
            writing: Mutex::default(),
            roster: tokio::sync::watch::Sender::new(()),
        });
        let initial = roster_stamps(&sh.store).unwrap();
        let id = iroh_base::SecretKey::from_bytes(&[42; 32]).public();
        sh.store.join(id, 1, "laptop").unwrap();
        // Status writes read owners and guests, but not the kick list.
        let path = sh.store.kicked_path();
        std::fs::write(&path, [0xff]).unwrap();
        let failed = roster_stamps(&sh.store).unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let mut updates = sh.roster.subscribe();
        let (stop_watch, stop) = oneshot::channel();
        let task = tokio::spawn(watch_owners(sh.clone(), unix_now(), initial, stop));
        // The first status write is a barrier after eight real polling ticks.
        tokio::time::timeout(Duration::from_secs(6), async {
            while !dir.join("status.txt").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        assert!(!updates.has_changed().unwrap());
        assert!(!sh.policy.is_owner(&id));
        std::fs::write(&path, "").unwrap();
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        assert_eq!(roster_stamps(&sh.store).unwrap(), failed);
        tokio::time::timeout(Duration::from_secs(3), updates.changed()).await.unwrap().unwrap();
        assert!(sh.policy.is_owner(&id));
        drop(stop_watch);
        task.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn shutdown_joins_roster_watcher() {
        let dir = std::env::temp_dir().join(format!("rc-relay-stop-{}", std::process::id()));
        let mut cfg = Config {
            state_dir: dir.clone(),
            http_bind_addr: "127.0.0.1:0".parse().unwrap(),
            enable_quic_addr_discovery: false,
            ..Config::default()
        };
        cfg.tls.https_bind_addr = "127.0.0.1:0".parse().unwrap();
        let resolved = cfg.resolve(&["127.0.0.1".into()]).await.unwrap();
        let relay = Relay::spawn(&cfg, resolved).await.unwrap();
        let watcher = relay.watch.abort_handle();
        assert!(!watcher.is_finished());
        tokio::time::timeout(Duration::from_secs(5), relay.shutdown()).await.unwrap().unwrap();
        assert!(watcher.is_finished());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn failed_bind_preserves_saved_urls() {
        let dir = std::env::temp_dir().join(format!("rc-relay-bind-{}", std::process::id()));
        let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut cfg = Config {
            state_dir: dir.clone(),
            http_bind_addr: "127.0.0.1:0".parse().unwrap(),
            enable_quic_addr_discovery: false,
            ..Config::default()
        };
        cfg.tls.https_bind_addr = busy.local_addr().unwrap();
        let old = cfg.resolve(&["127.0.0.1".into()]).await.unwrap();
        cfg.save_urls(&old.urls).unwrap();
        let new = cfg.resolve(&["127.0.0.2".into()]).await.unwrap();
        assert_ne!(new.urls, old.urls);
        assert!(Relay::spawn(&cfg, new).await.is_err());
        assert_eq!(cfg.saved_urls().unwrap(), old.urls);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unreadable_status_is_not_replaced_and_recovery_keeps_history() {
        let dir = std::env::temp_dir().join(format!(
            "rc-relay-status-update-{}-{}", std::process::id(),
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let store = Store::new(dir.clone());
        let path = dir.join("status.txt");
        let id = iroh_base::SecretKey::from_bytes(&[19; 32]).public();
        store.join(id, 1, "laptop").unwrap();

        // NotFound is a normal first write.
        write_status(&store, 10, 12, vec![id], vec![]).unwrap();
        let first = std::fs::read(&path).unwrap();
        // Invalid UTF-8 makes the read fail even as admin, while leaving replacement possible.
        let mut unreadable = first.clone();
        unreadable.push(0xff);
        std::fs::write(&path, &unreadable).unwrap();
        assert!(write_status(&store, 10, 14, vec![], vec![]).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), unreadable);

        std::fs::write(&path, first).unwrap();
        write_status(&store, 10, 16, vec![], vec![]).unwrap();
        let status = store.status().unwrap();
        assert_eq!(status.written, 16);
        assert_eq!(status.seen.get(&id), Some(&12));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

async fn stop_signal() {
    #[cfg(unix)]
    {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
