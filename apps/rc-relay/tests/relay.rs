//! End to end: a real rc-relay on 127.0.0.1 and iroh endpoints that can only
//! reach each other through it.

use std::{
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use iroh::{
    Endpoint, EndpointAddr, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr, endpoint::presets,
};
use iroh_relay::tls::CaTlsConfig;
use rc_ident::{
    proof::{DeviceProof, unix_now},
    relay_code::RelayCode,
};
use rc_relay::{
    api::{self, Guest, GuestsRequest, Invite, Refusal},
    client,
    config::{Config, Tls},
    server::Relay,
    state::Store,
};

const ALPN: &[u8] = b"rc-relay/test";

struct Setup {
    relay: Relay,
    url: RelayUrl,
    dir: PathBuf,
}

impl Setup {
    /// A relay as it runs without a config file: its own certificate, pinned in its address.
    async fn new(name: &str) -> Setup {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rc-relay-it-{}-{name}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The port is picked before the relay binds it; another test may take it first.
        // UDP picks it: Windows reserves UDP port ranges (Hyper-V/WinNAT) that often cover
        // the TCP ephemeral ports, while a UDP ephemeral port is always usable for UDP.
        for _ in 0..10 {
            let port = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
            if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err() {
                continue;
            }
            let cfg = Config {
                state_dir: dir.join("state"),
                http_bind_addr: "127.0.0.1:0".parse().unwrap(),
                enable_quic_addr_discovery: false,
                tls: Tls { https_bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)), ..Tls::default() },
                ..Config::default()
            };
            let resolved = cfg.resolve(&["127.0.0.1".to_string()]).await.unwrap();
            let url = resolved.urls[0].clone();
            assert!(rc_relay::tls::pin_of(&url).is_some(), "{url}");
            match Relay::spawn(&cfg, resolved).await {
                Ok(relay) => return Setup { relay, url, dir },
                Err(e) => eprintln!("relay on port {port}: {e:#}"),
            }
        }
        panic!("could not start the relay");
    }

    /// What the app trusts; the relay's pin is learnt from its address.
    fn ca(&self) -> CaTlsConfig {
        rc_relay::tls::learn(&self.url);
        rc_relay::tls::ca()
    }

    fn store(&self) -> Store {
        Store::new(self.dir.join("state"))
    }

    /// The code the relay prints at start.
    fn first_code(&self) -> RelayCode {
        RelayCode::decode(&self.relay.first_code().unwrap().expect("a new relay has a code")).unwrap()
    }

    /// Joins the relay with the code it prints at start.
    async fn claim(&self, device: &SecretKey) {
        assert_eq!(client::claim(&self.first_code(), device, "test", &self.ca()).await.unwrap(), vec![self.url.clone()]);
    }

    /// An endpoint that uses only this relay, optionally with a device proof.
    async fn endpoint(&self, key: SecretKey, token: Option<String>) -> Endpoint {
        self.endpoint_at(&self.url.clone(), key, token).await
    }

    /// Like [`Self::endpoint`], but reaching the relay at `url` (e.g. through a [`Middlebox`]).
    async fn endpoint_at(&self, url: &RelayUrl, key: SecretKey, token: Option<String>) -> Endpoint {
        let mut rc = RelayConfig::new(url.clone(), None);
        if let Some(t) = token {
            rc = rc.with_auth_token(t);
        }
        let ep = Endpoint::builder(presets::Minimal)
            .secret_key(key)
            .alpns(vec![ALPN.to_vec()])
            .relay_mode(RelayMode::Custom(RelayMap::from_iter([rc])))
            .ca_tls_config(self.ca())
            .clear_ip_transports()
            .bind()
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), ep.online()).await.expect("connected to the relay");
        tokio::spawn(serve(ep.clone()));
        ep
    }

    fn addr(&self, ep: &Endpoint) -> EndpointAddr {
        EndpointAddr::from_parts(ep.id(), [TransportAddr::Relay(self.url.clone())])
    }

    /// Whether `from` gets a QUIC connection to `to` and an answer on it.
    async fn reaches(&self, from: &Endpoint, to: &Endpoint) -> bool {
        let addr = self.addr(to);
        let attempt = async {
            let conn = from.connect(addr, ALPN).await.ok()?;
            let (mut s, mut r) = conn.open_bi().await.ok()?;
            s.write_all(b"ping").await.ok()?;
            s.finish().ok()?;
            let back = r.read_to_end(16).await.ok()?;
            conn.close(0u32.into(), b"");
            (back == b"ping").then_some(())
        };
        tokio::time::timeout(Duration::from_secs(5), attempt).await.ok().flatten().is_some()
    }

    async fn set_guests(&self, owner: &SecretKey, guests: &[(&SecretKey, &str)]) -> Vec<iroh::EndpointId> {
        let ids: Vec<_> = guests.iter().map(|(g, n)| Guest::new(g.public(), *n, api::Kind::Trusted)).collect();
        client::set_guests(std::slice::from_ref(&self.url), owner, &self.ca(), &ids).await.unwrap()
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Answers "ping" with "ping" and anything else with its length.
async fn serve(ep: Endpoint) {
    while let Some(inc) = ep.accept().await {
        tokio::spawn(async move {
            let Ok(conn) = inc.await else { return };
            while let Ok((mut s, mut r)) = conn.accept_bi().await {
                let Ok(data) = r.read_to_end(64 << 20).await else {
                    return;
                };
                let answer = if data == b"ping" { data } else { data.len().to_string().into_bytes() };
                let _ = s.write_all(&answer).await;
                let _ = s.finish();
                let _ = s.stopped().await;
            }
        });
    }
}

fn key() -> SecretKey {
    SecretKey::generate()
}

fn proof(device: &SecretKey, ephemeral: &SecretKey, expires: u64) -> String {
    DeviceProof::issue(device, ephemeral.public(), expires).encode()
}

#[tokio::test]
async fn unclaimed_relay_forwards_nothing() {
    let s = Setup::new("unclaimed").await;
    assert_eq!(client::ping(std::slice::from_ref(&s.url), &s.ca()).await.unwrap(), s.url, "answers its probe");
    let (a, b) = (s.endpoint(key(), None).await, s.endpoint(key(), None).await);
    assert!(!s.reaches(&a, &b).await);
    assert!(!s.reaches(&b, &a).await);
}

#[tokio::test]
async fn claim_then_only_the_roster_gets_help() {
    let s = Setup::new("claim").await;
    let code = s.first_code();
    let owner = key();
    assert_eq!(client::claim(&code, &owner, "DESKTOP", &s.ca()).await.unwrap(), vec![s.url.clone()]);
    let o = s.store().owners().unwrap();
    assert_eq!((o.len(), o[0].name.as_str()), (1, "DESKTOP"));

    let (gk, gk2) = (key(), key());
    let o = s.endpoint(owner.clone(), None).await;
    let (g, g2) = (s.endpoint(gk.clone(), None).await, s.endpoint(gk2.clone(), None).await);
    let x = s.endpoint(key(), None).await;
    assert!(!s.reaches(&x, &o).await, "stranger → owner");
    assert!(!s.reaches(&o, &x).await, "owner → stranger");
    assert!(!s.reaches(&g, &o).await, "not listed yet");

    // Listed while connected: no reconnect needed.
    s.set_guests(&owner, &[(&gk, "guest-1"), (&gk2, "guest-2")]).await;
    assert_eq!(
        s.store().guests().unwrap()[&owner.public()],
        [Guest::new(gk.public(), "guest-1", api::Kind::Trusted), Guest::new(gk2.public(), "guest-2", api::Kind::Trusted)]
    );
    assert!(s.reaches(&g, &o).await, "guest → owner");
    assert!(s.reaches(&o, &g).await, "owner → guest");
    assert!(!s.reaches(&g, &g2).await, "guest → guest: no owner at either end");
    assert!(!s.reaches(&g, &x).await, "guest → stranger");
    assert!(!s.reaches(&x, &g).await, "stranger → guest");

    // Kicking a guest stops it at once and tells the owner to drop it;
    // once the owner sends the cleaned list, the pending kick auto-clears.
    assert!(s.store().kick(owner.public(), gk.public()).unwrap());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!s.reaches(&g, &o).await, "kicked guest");
    assert_eq!(
        s.set_guests(&owner, &[(&gk, "guest-1"), (&gk2, "guest-2")]).await,
        vec![gk.public()],
        "relay tells owner to drop kicked guest"
    );
    assert!(!s.reaches(&g, &o).await, "still kicked after stale list");
    assert_eq!(s.store().kicked().unwrap().len(), 1);
    assert!(s.set_guests(&owner, &[(&gk2, "guest-2")]).await.is_empty());
    assert!(s.store().kicked().unwrap().is_empty(), "auto-cleaned once owner stopped sending it");

    // Re-adding the guest works again without any manual unblock step.
    s.set_guests(&owner, &[(&gk, "guest-1"), (&gk2, "guest-2")]).await;
    assert!(s.reaches(&g, &o).await, "guest re-added");

    // The new list replaces the old one, at once.
    s.set_guests(&owner, &[(&gk2, "guest-2")]).await;
    assert!(!s.reaches(&g, &o).await, "taken off the list");
    assert!(s.reaches(&g2, &o).await, "still listed");

    // Only an owner may send a list.
    let e = client::set_guests(std::slice::from_ref(&s.url), &key(), &s.ca(), &[Guest::from(gk.public())]).await.unwrap_err();
    assert_eq!(e.downcast_ref::<Refusal>(), Some(&Refusal::NotOwner));
}

#[tokio::test]
async fn a_code_works_for_every_computer_until_deleted() {
    let s = Setup::new("codes").await;
    let code = s.first_code();
    let (a, b) = (key(), key());
    client::claim(&code, &a, "DESKTOP", &s.ca()).await.unwrap();
    client::claim(&code, &b, "laptop", &s.ca()).await.expect("the same code again, another computer");
    let (ea, eb) = (s.endpoint(a.clone(), None).await, s.endpoint(b.clone(), None).await);
    assert!(s.reaches(&ea, &eb).await, "two owners reach each other");

    // A second code, for another group.
    let other = s.store().new_code("爸妈").unwrap();
    assert_eq!(other.n, 2);
    let (dad, mom) = (key(), key());
    let other_code = RelayCode { urls: code.urls.clone(), claim_key: other.key };
    client::claim(&other_code, &dad, "DAD-PC", &s.ca()).await.unwrap();
    client::claim(&other_code, &mom, "MOM-PC", &s.ca()).await.unwrap();
    let (ed, em) = (s.endpoint(dad.clone(), None).await, s.endpoint(mom.clone(), None).await);
    assert!(s.reaches(&ed, &em).await, "owners of the same code");
    assert!(!s.reaches(&ed, &ea).await, "owners of different codes do not reach each other");

    // The group deleted: its devices are out at once, and the code no longer works.
    let mut gone = s.store().delete_code(other.n).unwrap();
    gone.sort();
    let mut want = vec![dad.public(), mom.public()];
    want.sort();
    assert_eq!(gone, want);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!s.reaches(&ed, &em).await, "its code deleted");
    let e = client::claim(&other_code, &dad, "DAD-PC", &s.ca()).await.unwrap_err();
    assert_eq!(e.downcast_ref::<Refusal>(), Some(&Refusal::UnknownKey));

    // One device removed: out, but its code still works for it.
    assert!(s.store().remove_owner(&b.public()).unwrap());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!s.reaches(&eb, &ea).await, "removed");
    client::claim(&code, &b, "laptop", &s.ca()).await.unwrap();
    assert!(s.reaches(&eb, &ea).await, "joined again with the same code");

    // A signed request seen twice; a request with a far-off clock.
    let http = reqwest::Client::builder()
        .tls_backend_preconfigured(s.ca().client_config(iroh_relay::tls::default_provider()).unwrap())
        .no_proxy()
        .build()
        .unwrap();
    let post = |req: String| {
        let http = http.clone();
        let mut url: url::Url = (*s.url).clone();
        url.set_path(api::GUESTS_PATH);
        async move { http.post(url).header(api::HEADER, req).send().await.unwrap().text().await.unwrap() }
    };
    let req = GuestsRequest::new(&a, unix_now(), &[]).encode();
    assert_eq!(post(req.clone()).await, "ok");
    assert_eq!(post(req).await, "replay");
    assert_eq!(post(GuestsRequest::new(&a, unix_now() - 1000, &[]).encode()).await, "clock");
    assert_eq!(post("rcqg1nonsense".into()).await, "bad-request");
}

#[tokio::test]
async fn a_guest_reaches_only_its_own_owner_not_other_members() {
    let s = Setup::new("isolation").await;
    let code = s.first_code();
    let (a, b, gk) = (key(), key(), key());
    client::claim(&code, &a, "DESKTOP", &s.ca()).await.unwrap();
    client::claim(&code, &b, "laptop", &s.ca()).await.unwrap();
    s.set_guests(&a, &[(&gk, "friend")]).await;
    let (ea, eb, eg) = (s.endpoint(a, None).await, s.endpoint(b, None).await, s.endpoint(gk, None).await);
    assert!(s.reaches(&ea, &eb).await, "owner ↔ owner");
    assert!(s.reaches(&eg, &ea).await, "guest → its owner");
    assert!(!s.reaches(&eg, &eb).await, "guest → other owner");
    assert!(!s.reaches(&eb, &eg).await, "other owner → guest");
}

#[tokio::test]
async fn a_device_with_a_connection_code_meets_its_owner() {
    let s = Setup::new("invites").await;
    let owner = key();
    s.claim(&owner).await;
    let (bk, xk, gk) = (key(), key(), key());
    s.set_guests(&owner, &[(&gk, "guest")]).await;
    let o = s.endpoint(owner.clone(), None).await;
    let (b, x, g) = (s.endpoint(bk.clone(), None).await, s.endpoint(xk.clone(), None).await, s.endpoint(gk, None).await);
    let urls = std::slice::from_ref(&s.url);
    let code = Invite { token: [5; 8], expires: unix_now() + 600 };
    client::set_invites(urls, &owner, &s.ca(), &[code]).await.unwrap();
    assert_eq!(s.store().invites().unwrap()[&owner.public()], [code]);
    assert!(!s.reaches(&b, &o).await, "before bringing the code");

    let refused = |e: anyhow::Error| e.downcast_ref::<Refusal>().copied();
    let e = client::meet(urls, &bk, "friend-pc", &s.ca(), owner.public(), [6; 8]).await.unwrap_err();
    assert_eq!(refused(e), Some(Refusal::UnknownInvite), "another token");
    let e = client::meet(urls, &bk, "friend-pc", &s.ca(), xk.public(), code.token).await.unwrap_err();
    assert_eq!(refused(e), Some(Refusal::UnknownInvite), "not an owner");
    client::meet(urls, &bk, "friend-pc", &s.ca(), owner.public(), code.token).await.unwrap();
    assert!(s.reaches(&b, &o).await, "device with the code → owner");
    assert!(s.reaches(&o, &b).await, "owner → device with the code");
    assert!(!s.reaches(&b, &g).await, "only to the owner, not its guests");
    assert!(!s.reaches(&g, &b).await, "only to the owner, not its guests");
    client::meet(urls, &bk, "friend-pc", &s.ca(), owner.public(), code.token).await.expect("the same device again");

    // Temporary guest appears with its name in status.txt.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let st = s.store().status().unwrap();
    assert!(st.meets.iter().any(|m| m.owner == owner.public() && m.guest == bk.public() && m.name == "friend-pc"));

    // Used up: another device cannot use it.
    let e = client::meet(urls, &xk, "other", &s.ca(), owner.public(), code.token).await.unwrap_err();
    assert_eq!(refused(e), Some(Refusal::UnknownInvite));
    assert!(!s.reaches(&x, &o).await);
    assert!(!s.store().invites().unwrap().contains_key(&owner.public()));

    // A code the owner took back.
    let other = Invite { token: [7; 8], expires: unix_now() + 600 };
    client::set_invites(urls, &owner, &s.ca(), &[other]).await.unwrap();
    client::set_invites(urls, &owner, &s.ca(), &[]).await.unwrap();
    let e = client::meet(urls, &xk, "other", &s.ca(), owner.public(), other.token).await.unwrap_err();
    assert_eq!(refused(e), Some(Refusal::UnknownInvite));

    let e = client::set_invites(urls, &xk, &s.ca(), &[other]).await.unwrap_err();
    assert_eq!(refused(e), Some(Refusal::NotOwner), "only an owner gives out codes");
}

#[tokio::test]
async fn device_proofs() {
    let s = Setup::new("proofs").await;
    let device = key();
    s.claim(&device).await;
    let guest = key();
    s.set_guests(&device, &[(&guest, "guest")]).await;
    let stranger = key();
    let now = unix_now();
    let o = s.endpoint(device.clone(), None).await;
    let g = s.endpoint(guest.clone(), None).await;

    let e = key();
    let ok = s.endpoint(e.clone(), Some(proof(&device, &e, now + 3600))).await;
    assert!(s.reaches(&g, &ok).await, "owner's session key: counts as the owner");
    assert!(s.reaches(&ok, &g).await, "owner's session key: counts as the owner");

    let e = key();
    let gs = s.endpoint(e.clone(), Some(proof(&guest, &e, now + 3600))).await;
    assert!(s.reaches(&gs, &o).await, "guest's session key → owner");
    assert!(s.reaches(&o, &gs).await, "owner → guest's session key");
    assert!(!s.reaches(&gs, &g).await, "guest's session key → guest: no owner");

    let e = key();
    let expired = s.endpoint(e.clone(), Some(proof(&device, &e, now - 1))).await;
    assert!(!s.reaches(&g, &expired).await, "expired proof");

    let e = key();
    let mut forged = DeviceProof::issue(&stranger, e.public(), now + 3600);
    forged.device = device.public();
    let forged = s.endpoint(e, Some(forged.encode())).await;
    assert!(!s.reaches(&g, &forged).await, "bad signature");

    // A real proof, but for another ephemeral key than the one connecting.
    let e = key();
    let borrowed = s.endpoint(e, Some(proof(&device, &key(), now + 3600))).await;
    assert!(!s.reaches(&g, &borrowed).await, "proof for another key");

    let e = key();
    let unlisted = s.endpoint(e.clone(), Some(proof(&stranger, &e, now + 3600))).await;
    assert!(!s.reaches(&unlisted, &o).await, "device not on the roster");
}

#[tokio::test]
async fn owners_file_changes_apply_while_running() {
    let s = Setup::new("owners-file").await;
    let first = key();
    s.claim(&first).await;
    let guest = key();
    s.set_guests(&first, &[(&guest, "guest")]).await;
    let k = key();
    let (a, b) = (s.endpoint(k.clone(), None).await, s.endpoint(first.clone(), None).await);
    let g = s.endpoint(guest, None).await;
    assert!(!s.reaches(&b, &a).await);
    // What the management screen does: change the files the relay reads.
    s.store().join(k.public(), 1, "test").unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(s.reaches(&b, &a).await, "added owner");
    assert!(s.store().remove_owner(&k.public()).unwrap());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!s.reaches(&b, &a).await, "removed owner");
    // An owner removed: its guests go too.
    assert!(s.reaches(&g, &b).await);
    assert!(s.store().remove_owner(&first.public()).unwrap());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!s.reaches(&g, &b).await, "the owner's guest after the owner was removed");
}

#[tokio::test]
async fn the_status_file_shows_who_is_online() {
    let s = Setup::new("status").await;
    let owner = key();
    s.claim(&owner).await;
    let _o = s.endpoint(owner.clone(), None).await;
    let t = std::time::Instant::now();
    while !s.store().status().unwrap().online.contains(&owner.public()) {
        assert!(t.elapsed() < Duration::from_secs(10), "the relay writes who is connected");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let st = s.store().status().unwrap();
    assert!(st.started > 0 && st.written >= st.started);
    assert!(st.seen.contains_key(&owner.public()));
}

#[tokio::test]
async fn a_kick_reaches_the_owners_watch_at_once() {
    let s = Setup::new("watch").await;
    let owner = key();
    s.claim(&owner).await;
    let gk = key();
    s.set_guests(&owner, &[(&gk, "laptop")]).await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (url, ca, o) = (s.url.clone(), s.ca(), owner.clone());
    let watch = tokio::spawn(async move {
        client::watch(&[url], &o, &ca, move || {
            let _ = tx.send(());
        })
        .await
    });
    assert!(got(&mut rx, 5).await, "sync once open");
    assert!(!got(&mut rx, 1).await, "nothing changed for the owner");

    // Kicked on the management screen (another process, the state files).
    let t = std::time::Instant::now();
    assert!(s.store().kick(owner.public(), gk.public()).unwrap());
    assert!(got(&mut rx, 3).await, "sync on a kick");
    assert!(t.elapsed() < Duration::from_secs(1), "took {:?}", t.elapsed());
    assert_eq!(s.set_guests(&owner, &[(&gk, "laptop")]).await, vec![gk.public()]);
    // The owner drops the guest: the kick is done, nothing to tell.
    assert!(s.set_guests(&owner, &[]).await.is_empty());
    assert!(!got(&mut rx, 1).await, "no sync for the owner's own change");

    // Only owners may watch; a deleted owner's watch ends.
    let e = client::watch(std::slice::from_ref(&s.url), &key(), &s.ca(), || {}).await.unwrap_err();
    assert_eq!(e.downcast_ref::<Refusal>(), Some(&Refusal::NotOwner));
    assert!(s.store().remove_owner(&owner.public()).unwrap());
    let ended = tokio::time::timeout(Duration::from_secs(3), watch).await.expect("watch ended").unwrap();
    assert!(ended.is_ok(), "{ended:?}");
}

/// The relay ends connections that are not relay connections after 30 s;
/// an owner's watch is kept open past that.
#[tokio::test]
async fn the_watch_stays_open_past_half_a_minute() {
    let s = Setup::new("watch-long").await;
    let owner = key();
    s.claim(&owner).await;
    let gk = key();
    s.set_guests(&owner, &[(&gk, "laptop")]).await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (url, ca, o) = (s.url.clone(), s.ca(), owner.clone());
    let watch = tokio::spawn(async move {
        client::watch(&[url], &o, &ca, move || {
            let _ = tx.send(());
        })
        .await
    });
    assert!(got(&mut rx, 5).await, "sync once open");
    tokio::time::sleep(Duration::from_secs(35)).await;
    assert!(!watch.is_finished(), "the watch ended: {:?}", watch.await);
    let t = std::time::Instant::now();
    assert!(s.store().kick(owner.public(), gk.public()).unwrap());
    assert!(got(&mut rx, 3).await, "sync on a kick after 35 s");
    assert!(t.elapsed() < Duration::from_secs(1), "took {:?}", t.elapsed());
    watch.abort();
}

/// Whether a sync came within `secs`.
async fn got(rx: &mut tokio::sync::mpsc::UnboundedReceiver<()>, secs: u64) -> bool {
    tokio::time::timeout(Duration::from_secs(secs), rx.recv()).await.ok().flatten().is_some()
}

async fn relay_ws_data(client: &mut iroh_relay::client::Client) -> (iroh::EndpointId, bytes::Bytes) {
    loop {
        if let iroh_relay::protos::relay::RelayToClientMsg::Datagrams { remote_endpoint_id, datagrams } =
            client.recv_msg().await.expect("open relay connection").expect("relay frame")
        {
            return (remote_endpoint_id, datagrams.contents);
        }
    }
}

async fn send_udp_payload(sock: &tokio::net::UdpSocket, token: &[u8; 16], dst: iroh::EndpointId, bytes: &[u8]) {
    use iroh_relay::udp_relay::{MAX_UDP_FRAME_LEN, encode_send_into};
    let mut frame = [0; MAX_UDP_FRAME_LEN];
    let n = encode_send_into(&mut frame, token, &dst, None, bytes).unwrap();
    sock.send(&frame[..n]).await.unwrap();
}

/// Verifies the UDP relay data channel end to end:
/// - `x-rc-udp` header is advertised on `/relay` upgrade
/// - Forged tokens are ignored
/// - UDP -> UDP forwarding works directly
/// - WebSocket stays on WebSocket and does not interrupt another peer's UDP path
/// - `allow_forward` policy is enforced on UDP packets
/// - Disconnecting the TCP control channel immediately revokes the UDP token
#[tokio::test]
async fn udp_data_channel_forwarding_policy_and_cleanup() {
    use iroh_relay::{
        client::ClientBuilder,
        protos::relay::{ClientToRelayMsg, Datagrams},
        udp_relay::{
            MAX_UDP_FRAME_LEN, ServerUdpMsg, bind_client_udp_socket, decode_server_msg,
            encode_ping, encode_ready, encode_send_into,
        },
    };

    let s = Setup::new("udp-data").await;
    let owner_a = key();
    let owner_b = key();
    let owner_c = key();
    let stranger = key();
    s.claim(&owner_a).await;
    s.claim(&owner_b).await;
    s.claim(&owner_c).await;

    let dns = iroh::dns::DnsResolver::new();
    let tls_cfg = s
        .ca()
        .client_config(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
        .expect("tls client config");
    let connect_raw = |k: &SecretKey| {
        let url = s.url.clone();
        let tls_cfg = tls_cfg.clone();
        let dns = dns.clone();
        let k = k.clone();
        async move {
            ClientBuilder::new(url, k, dns)
                .tls_client_config(tls_cfg)
                .connect()
                .await
                .expect("relay websocket connect")
        }
    };

    let ca = connect_raw(&owner_a).await;
    let mut cb = connect_raw(&owner_b).await;
    let mut cc = connect_raw(&owner_c).await; // TCP-only client (never sends UDP READY)
    let cs = connect_raw(&stranger).await;

    let info_a = ca.udp_relay().expect("rc-relay advertises x-rc-udp");
    let info_b = cb.udp_relay().expect("rc-relay advertises x-rc-udp");
    let info_c = cc.udp_relay().expect("rc-relay advertises x-rc-udp");
    let info_s = cs.udp_relay().expect("rc-relay advertises x-rc-udp");
    assert_eq!(info_a.addr, info_b.addr);
    assert_ne!(info_a.token, info_b.token);

    let sock_a = bind_client_udp_socket(info_a.addr).await.unwrap();
    let sock_b = bind_client_udp_socket(info_b.addr).await.unwrap();
    let sock_c = bind_client_udp_socket(info_c.addr).await.unwrap();
    let sock_s = bind_client_udp_socket(info_s.addr).await.unwrap();
    let mut buf = [0u8; 2048];

    // 1. Forged token gets no PONG.
    let bad_ping = encode_ping(&[0xFF; 16], [1, 2, 3, 4, 5, 6, 7, 8]);
    sock_a.send(&bad_ping).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(200), sock_a.recv(&mut buf))
            .await
            .is_err(),
        "forged UDP token must receive no reply"
    );

    // 2. Probe-only PING returns PONG, but must NOT activate UDP downlink (protects asymmetric/one-way UDP).
    async fn send_and_expect_pong(sock: &tokio::net::UdpSocket, frame: [u8; 25], nonce: [u8; 8]) {
        let mut rbuf = [0u8; 256];
        for _ in 0..5 {
            sock.send(&frame).await.unwrap();
            if let Ok(Ok(n)) =
                tokio::time::timeout(Duration::from_millis(200), sock.recv(&mut rbuf)).await
                && decode_server_msg(&rbuf[..n]) == Some(ServerUdpMsg::Pong { nonce })
            {
                return;
            }
        }
        panic!("did not receive matching UDP PONG");
    }
    send_and_expect_pong(&sock_c, encode_ping(&info_c.token, [11; 8]), [11; 8]).await;
    // C is WS-only: a probe does not register its UDP downlink.
    let mut tx = [0u8; MAX_UDP_FRAME_LEN];
    send_and_expect_pong(&sock_a, encode_ready(&info_a.token, [1; 8]), [1; 8]).await;
    send_and_expect_pong(&sock_b, encode_ready(&info_b.token, [2; 8]), [2; 8]).await;
    send_and_expect_pong(&sock_s, encode_ready(&info_s.token, [3; 8]), [3; 8]).await;

    // 3. UDP -> UDP forwarding (A -> B).
    let n = encode_send_into(&mut tx, &info_a.token, &owner_b.public(), None, b"udp-to-udp").unwrap();
    sock_a.send(&tx[..n]).await.unwrap();
    let got_n = tokio::time::timeout(Duration::from_secs(2), sock_b.recv(&mut buf))
        .await
        .expect("UDP->UDP recv timeout")
        .unwrap();
    assert_eq!(
        decode_server_msg(&buf[..got_n]),
        Some(ServerUdpMsg::Recv {
            src_bytes: *owner_a.public().as_bytes(),
            segment_size: None,
            payload: b"udp-to-udp",
        })
    );

    // C selects WS to B while A <-> B is using UDP.
    cc.send_msg(ClientToRelayMsg::Datagrams {
        dst_endpoint_id: owner_b.public(),
        datagrams: Datagrams::from(b"only-ws"),
    }).await.unwrap();
    let (src, data) = tokio::time::timeout(Duration::from_secs(2), relay_ws_data(&mut cb)).await.expect("WS downlink");
    assert_eq!((src, data.as_ref()), (owner_c.public(), b"only-ws".as_slice()));

    // Without a new READY, A's next datagram is still the next thing on B's UDP socket.
    // This also detects an erroneous duplicate of C's WS datagram on UDP.
    send_udp_payload(&sock_a, &info_a.token, owner_b.public(), b"still-udp").await;
    let n = tokio::time::timeout(Duration::from_secs(2), sock_b.recv(&mut buf)).await.expect("UDP path preserved").unwrap();
    assert!(matches!(decode_server_msg(&buf[..n]), Some(ServerUdpMsg::Recv { src_bytes, payload: b"still-udp", .. })
        if src_bytes == *owner_a.public().as_bytes()));
    assert!(tokio::time::timeout(Duration::from_millis(250), relay_ws_data(&mut cb)).await.is_err());

    // A UDP datagram to a peer with no UDP binding cannot appear on either socket.
    send_udp_payload(&sock_a, &info_a.token, owner_c.public(), b"no-spill").await;
    assert!(tokio::time::timeout(Duration::from_millis(250), relay_ws_data(&mut cc)).await.is_err());
    assert!(tokio::time::timeout(Duration::from_millis(250), sock_c.recv(&mut buf)).await.is_err());

    // 6. Access policy enforced on UDP: stranger -> A is dropped.
    let n = encode_send_into(&mut tx, &info_s.token, &owner_a.public(), None, b"unauth").unwrap();
    sock_s.send(&tx[..n]).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(250), sock_a.recv(&mut buf))
            .await
            .is_err(),
        "unauthorized peer must not forward over UDP"
    );

    // 7. Dropping A's WebSocket immediately revokes A's UDP token.
    drop(ca);
    let mut revoked = false;
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let p = encode_ping(&info_a.token, [9; 8]);
        sock_a.send(&p).await.unwrap();
        if tokio::time::timeout(Duration::from_millis(150), sock_a.recv(&mut buf))
            .await
            .is_err()
        {
            revoked = true;
            break;
        }
    }
    assert!(revoked, "UDP session token must be revoked after TCP disconnect");

    drop(cb);
    drop(cc);
    drop(cs);
}

/// A loopback middlebox between one client and the relay, like a phone network.
///
/// It forwards TCP and UDP from 127.0.0.2:<relay port> to the relay on 127.0.0.1, so a
/// client given [`Middlebox::url`] runs its relay UDP fast path through it. UDP can be
/// black-holed and every TCP connection cut on demand.
struct Middlebox {
    url: RelayUrl,
    udp_blocked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    seen: std::sync::Arc<std::sync::Mutex<Seen>>,
    tcp: std::sync::Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
    tasks: std::sync::Arc<std::sync::Mutex<Vec<tokio::task::AbortHandle>>>,
}

/// What the middlebox forwarded from the client over UDP.
#[derive(Default)]
struct Seen {
    /// SEND (data) frames.
    sends: u64,
    /// Session tokens in PING/SEND/READY frames, in order of first use.
    tokens: Vec<[u8; 16]>,
}

impl Middlebox {
    /// Fronts the relay on 127.0.0.2.
    async fn new(relay: &RelayUrl) -> Middlebox {
        Self::at(relay, std::net::IpAddr::from([127, 0, 0, 2]), "127.0.0.2").await
    }

    /// Fronts the relay on `front_ip`; [`Self::url`] names the relay by `host`.
    async fn at(relay: &RelayUrl, front_ip: std::net::IpAddr, host: &str) -> Middlebox {
        use std::sync::{Arc, Mutex, atomic::AtomicBool};
        use tokio::net::UdpSocket;

        let port = relay.port().expect("relay URL has a port");
        let upstream = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let front = SocketAddr::new(front_ip, port);
        let url: RelayUrl = relay.to_string().replace("127.0.0.1", host).parse().unwrap();
        rc_relay::tls::learn(&url);
        let mb = Middlebox {
            url,
            udp_blocked: Arc::new(AtomicBool::new(false)),
            seen: Arc::new(Mutex::new(Seen::default())),
            tcp: Arc::new(Mutex::new(Vec::new())),
            tasks: Arc::new(Mutex::new(Vec::new())),
        };

        let listener = tokio::net::TcpListener::bind(front).await.expect("bind 127.0.0.2 TCP");
        let conns = mb.tcp.clone();
        let tcp_task = tokio::spawn(async move {
            while let Ok((mut down, _)) = listener.accept().await {
                let Ok(mut up) = tokio::net::TcpStream::connect(upstream).await else { continue };
                let h = tokio::spawn(async move {
                    let _ = tokio::io::copy_bidirectional(&mut down, &mut up).await;
                });
                conns.lock().unwrap().push(h.abort_handle());
            }
        });

        let sock = Arc::new(UdpSocket::bind(front).await.expect("bind 127.0.0.2 UDP"));
        let (blocked, seen, tasks) = (mb.udp_blocked.clone(), mb.seen.clone(), mb.tasks.clone());
        let udp_task = tokio::spawn(async move {
            let mut ups: std::collections::HashMap<SocketAddr, Arc<UdpSocket>> = Default::default();
            let mut buf = vec![0u8; 2048];
            loop {
                // Windows reports ICMP port unreachable as a recv error; keep going.
                let Ok((n, from)) = sock.recv_from(&mut buf).await else { continue };
                if n == 0 || blocked.load(Ordering::Relaxed) {
                    continue;
                }
                let frame = &buf[..n];
                {
                    let mut s = seen.lock().unwrap();
                    if frame[0] == 0x03 {
                        s.sends += 1;
                    }
                    if matches!(frame[0], 0x01 | 0x03 | 0x05) && n >= 17 {
                        let t: [u8; 16] = frame[1..17].try_into().unwrap();
                        if !s.tokens.contains(&t) {
                            s.tokens.push(t);
                        }
                    }
                }
                let up = match ups.get(&from) {
                    Some(u) => u.clone(),
                    None => {
                        let u = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
                        u.connect(upstream).await.unwrap();
                        let (u2, down, blocked) = (u.clone(), sock.clone(), blocked.clone());
                        let back = tokio::spawn(async move {
                            let mut b = vec![0u8; 2048];
                            loop {
                                let Ok(n) = u2.recv(&mut b).await else { continue };
                                if !blocked.load(Ordering::Relaxed) {
                                    let _ = down.send_to(&b[..n], from).await;
                                }
                            }
                        });
                        tasks.lock().unwrap().push(back.abort_handle());
                        ups.insert(from, u.clone());
                        u
                    }
                };
                let _ = up.send(frame).await;
            }
        });
        mb.tasks.lock().unwrap().extend([tcp_task.abort_handle(), udp_task.abort_handle()]);
        mb
    }

    fn block_udp(&self, on: bool) {
        self.udp_blocked.store(on, Ordering::Relaxed);
    }

    fn sends(&self) -> u64 {
        self.seen.lock().unwrap().sends
    }

    fn tokens(&self) -> usize {
        self.seen.lock().unwrap().tokens.len()
    }

    /// Closes every TCP connection through the middlebox, as a carrier NAT reset would.
    fn cut_tcp(&self) {
        for h in self.tcp.lock().unwrap().drain(..) {
            h.abort();
        }
    }
}

impl Drop for Middlebox {
    fn drop(&mut self) {
        self.cut_tcp();
        for h in self.tasks.lock().unwrap().drain(..) {
            h.abort();
        }
    }
}

/// One "ping" round trip on `conn`, given up after `wait`.
async fn echo(conn: &iroh::endpoint::Connection, wait: Duration) -> bool {
    let attempt = async {
        let (mut s, mut r) = conn.open_bi().await.ok()?;
        s.write_all(b"ping").await.ok()?;
        s.finish().ok()?;
        let back = r.read_to_end(16).await.ok()?;
        (back == b"ping").then_some(())
    };
    tokio::time::timeout(wait, attempt).await.ok().flatten().is_some()
}

/// Keeps traffic flowing on `conn` until `done` holds; returns how long that took.
async fn traffic_until(
    conn: &iroh::endpoint::Connection,
    limit: Duration,
    what: &str,
    mut done: impl FnMut() -> bool,
) -> Duration {
    let start = std::time::Instant::now();
    loop {
        let _ = echo(conn, Duration::from_millis(500)).await;
        if done() {
            return start.elapsed();
        }
        assert!(start.elapsed() < limit, "{what}: not within {limit:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The client side of the relay UDP fast path, end to end through a lossy middlebox:
/// - both end-to-end relay carriers open distinct validated QUIC paths; UDP carries data
/// - when the UDP leg goes dark, the independent WebSocket path still carries traffic
/// - when UDP comes back, data returns to it
/// - when TCP is reset, the new connection's token is on UDP right after the reconnect
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn udp_fast_path_fails_over_quickly_and_survives_tcp_resets() {
    // The UDP path runs only while a session (a fast-failover connection) is open, as
    // `rc/desktop/3` is in the apps.
    iroh::endpoint::set_fast_failover_alpns([ALPN.to_vec()]);
    let s = Setup::new("udp-failover").await;
    let (ka, kb) = (key(), key());
    s.claim(&ka).await;
    s.claim(&kb).await;
    let mb = Middlebox::new(&s.url).await;
    let b = s.endpoint(kb, None).await;
    let a = s.endpoint_at(&mb.url, ka, None).await;
    let conn = tokio::time::timeout(
        Duration::from_secs(10),
        a.connect(EndpointAddr::from_parts(b.id(), [TransportAddr::Relay(mb.url.clone())]), ALPN),
    )
    .await
    .expect("connect in time")
    .expect("connect");
    assert!(echo(&conn, Duration::from_secs(5)).await, "first round trip");

    // 1. The UDP fast path comes up and carries data, including full-size QUIC datagrams.
    let sends = mb.sends();
    traffic_until(&conn, Duration::from_secs(5), "UDP fast path up", || mb.sends() > sends + 2).await;
    traffic_until(&conn, Duration::from_secs(8), "both relay carriers validated", || {
        use iroh::endpoint::RelayCarrier;
        let paths = conn.paths();
        let id = |carrier| paths.iter().find_map(|p| {
            let stats = p.stats();
            (p.local_addr().relay_carrier() == Some(carrier) && stats.udp_rx.bytes > 0 && stats.udp_tx.bytes > 0)
                .then(|| p.id())
        });
        matches!((id(RelayCarrier::Ws), id(RelayCarrier::Udp)), (Some(ws), Some(udp)) if ws != udp)
    }).await;
    for ep in [&a, &b] {
        let m = &ep.metrics().socket;
        assert!(m.send_relay_ws.get() > 0 && m.recv_relay_ws.get() > 0);
        assert!(m.send_relay_udp.get() > 0 && m.recv_relay_udp.get() > 0);
    }
    // PLPMTUD climbs above the 1200-byte initial floor, but stays capped at MAX_UDP_PAYLOAD
    // (1380 B) so max-size datagrams (video shards / probes) stay on UDP instead of silently
    // spilling onto TCP WebSocket.
    let max_udp = iroh_relay::udp_relay::MAX_UDP_PAYLOAD;
    traffic_until(&conn, Duration::from_secs(10), "path MTU climbed on UDP", || {
        conn.max_datagram_size().is_some_and(|n| n > 1250)
    })
    .await;
    let max_dg = conn.max_datagram_size().expect("datagrams enabled");
    assert!(
        max_dg <= max_udp,
        "max_datagram_size ({max_dg}) must stay <= MAX_UDP_PAYLOAD ({max_udp}) to stay on UDP"
    );
    let sends_before_dg = mb.sends();
    let payload = bytes::Bytes::from(vec![0x5au8; max_dg]);
    for _ in 0..10 {
        conn.send_datagram(payload.clone()).expect("send max-size datagram");
    }
    traffic_until(&conn, Duration::from_secs(5), "max-size datagrams on UDP", || {
        mb.sends() >= sends_before_dg + 10
    })
    .await;

    // 2. UDP goes dark: round trips work again within seconds, over TCP.
    mb.block_udp(true);
    let dark = std::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut recovered = None;
    while dark.elapsed() < Duration::from_secs(20) {
        if echo(&conn, Duration::from_secs(1)).await {
            recovered = Some(dark.elapsed());
            break;
        }
    }
    let recovered = recovered.expect("traffic moved to TCP");
    eprintln!("UDP black hole: traffic back after {recovered:?}");
    assert!(recovered < Duration::from_secs(8), "fallback to TCP took {recovered:?}");

    // 3. UDP comes back: data returns to it.
    mb.block_udp(false);
    let sends = mb.sends();
    let back = traffic_until(&conn, Duration::from_secs(10), "UDP fast path back", || mb.sends() > sends).await;
    eprintln!("UDP restored: data on UDP again after {back:?}");

    // 4. TCP reset: the reconnect brings a new token, which is in use on UDP quickly.
    let tokens = mb.tokens();
    mb.cut_tcp();
    let rekeyed = traffic_until(&conn, Duration::from_secs(8), "new token on UDP", || mb.tokens() > tokens).await;
    eprintln!("TCP reset: new UDP token after {rekeyed:?}");
    let sends = mb.sends();
    traffic_until(&conn, Duration::from_secs(5), "UDP data after the reconnect", || mb.sends() > sends + 2).await;
    assert!(echo(&conn, Duration::from_secs(5)).await, "round trip after the reconnect");
}

/// With a relay host name that resolves to both IP families, the client probes the relay's
/// UDP port on the family its TCP connection did not use, too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn udp_fast_path_probes_the_other_ip_family() {
    let s = Setup::new("udp-dual").await;
    let ka = key();
    s.claim(&ka).await;
    // "localhost" resolves to 127.0.0.1 and ::1. The relay listens on 127.0.0.1 only; the
    // middlebox fronts it on [::1], so whichever family TCP uses, the other one is the box.
    let mb = Middlebox::at(&s.url, std::net::IpAddr::from(std::net::Ipv6Addr::LOCALHOST), "localhost").await;
    let a = s.endpoint_at(&mb.url, ka, None).await;
    let start = std::time::Instant::now();
    while mb.tokens() == 0 {
        assert!(start.elapsed() < Duration::from_secs(10), "no UDP probe reached the [::1] side");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(a.metrics().socket.send_relay_udp.get(), 0);
    assert_eq!(a.metrics().socket.recv_relay_udp.get(), 0);
    eprintln!("[::1] UDP probe after {:?}", start.elapsed());
}

/// The server stops pushing a client's downlink over UDP 3 s after its last READY/SEND,
/// so a dead UDP path (whose BYE got lost) costs at most that long.
#[tokio::test]
async fn udp_downlink_route_expires_without_ready() {
    use iroh_relay::{
        client::ClientBuilder,
        protos::relay::{ClientToRelayMsg, Datagrams, RelayToClientMsg},
        udp_relay::{ServerUdpMsg, bind_client_udp_socket, decode_server_msg, encode_ready},
    };

    let s = Setup::new("udp-ttl").await;
    let (ka, kb) = (key(), key());
    s.claim(&ka).await;
    s.claim(&kb).await;
    let tls_cfg = s
        .ca()
        .client_config(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
        .expect("tls client config");
    let dns = iroh::dns::DnsResolver::new();
    let connect = |k: &SecretKey| {
        ClientBuilder::new(s.url.clone(), k.clone(), dns.clone()).tls_client_config(tls_cfg.clone())
    };
    let mut ca = connect(&ka).connect().await.unwrap();
    let mut cb = connect(&kb).connect().await.unwrap();
    let info_a = ca.udp_relay().expect("x-rc-udp");
    let sock_a = bind_client_udp_socket(info_a.addr).await.unwrap();
    let info_b = cb.udp_relay().expect("x-rc-udp");
    let sock_b = bind_client_udp_socket(info_b.addr).await.unwrap();
    let mut buf = [0u8; 2048];

    let mut ready = false;
    for i in 0..5u8 {
        sock_b.send(&encode_ready(&info_b.token, [i; 8])).await.unwrap();
        if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(200), sock_b.recv(&mut buf)).await
            && decode_server_msg(&buf[..n]) == Some(ServerUdpMsg::Pong { nonce: [i; 8] })
        {
            ready = true;
            break;
        }
    }
    assert!(ready, "READY answered");

    let to_b = |what: &'static [u8]| ClientToRelayMsg::Datagrams {
        dst_endpoint_id: kb.public(),
        datagrams: Datagrams::from(what),
    };
    send_udp_payload(&sock_a, &info_a.token, kb.public(), b"fresh").await;
    let n = tokio::time::timeout(Duration::from_secs(2), sock_b.recv(&mut buf)).await.expect("UDP downlink").unwrap();
    assert!(matches!(decode_server_msg(&buf[..n]), Some(ServerUdpMsg::Recv { payload: b"fresh", .. })));

    tokio::time::sleep(Duration::from_millis(3500)).await;
    send_udp_payload(&sock_a, &info_a.token, kb.public(), b"expired").await;
    assert!(tokio::time::timeout(Duration::from_millis(250), sock_b.recv(&mut buf)).await.is_err());
    assert!(tokio::time::timeout(Duration::from_millis(250), relay_ws_data(&mut cb)).await.is_err());
    ca.send_msg(to_b(b"stale")).await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let RelayToClientMsg::Datagrams { datagrams, .. } = cb.recv_msg().await.expect("open").expect("frame") {
                return datagrams.contents;
            }
        }
    })
    .await
    .expect("TCP downlink after the UDP route expired");
    assert_eq!(&got[..], b"stale");
}

/// A device that reconnects over TCP with the same key (e.g. after a silent network
/// switch) gets its downlink on the new connection at once, not sent to the old UDP
/// address until that route expires.
#[tokio::test]
async fn udp_downlink_moves_to_a_replacing_connection_at_once() {
    use iroh_relay::{
        client::ClientBuilder,
        protos::relay::{ClientToRelayMsg, Datagrams, RelayToClientMsg},
        udp_relay::{ServerUdpMsg, bind_client_udp_socket, decode_server_msg, encode_ready},
    };

    let s = Setup::new("udp-reconn").await;
    let (ka, kb) = (key(), key());
    s.claim(&ka).await;
    s.claim(&kb).await;
    let tls_cfg = s
        .ca()
        .client_config(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
        .expect("tls client config");
    let dns = iroh::dns::DnsResolver::new();
    let connect = |k: &SecretKey| {
        ClientBuilder::new(s.url.clone(), k.clone(), dns.clone()).tls_client_config(tls_cfg.clone())
    };
    let mut ca = connect(&ka).connect().await.unwrap();
    let cb_old = connect(&kb).connect().await.unwrap();
    let info_a = ca.udp_relay().expect("x-rc-udp");
    let sock_a = bind_client_udp_socket(info_a.addr).await.unwrap();
    let info_b = cb_old.udp_relay().expect("x-rc-udp");
    let sock_b = bind_client_udp_socket(info_b.addr).await.unwrap();
    let mut buf = [0u8; 2048];

    let mut ready = false;
    for i in 0..5u8 {
        sock_b.send(&encode_ready(&info_b.token, [i; 8])).await.unwrap();
        if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(200), sock_b.recv(&mut buf)).await
            && decode_server_msg(&buf[..n]) == Some(ServerUdpMsg::Pong { nonce: [i; 8] })
        {
            ready = true;
            break;
        }
    }
    assert!(ready, "READY answered");

    let datagram = |to: &SecretKey, what: &'static [u8]| ClientToRelayMsg::Datagrams {
        dst_endpoint_id: to.public(),
        datagrams: Datagrams::from(what),
    };
    send_udp_payload(&sock_a, &info_a.token, kb.public(), b"old").await;
    let n = tokio::time::timeout(Duration::from_secs(2), sock_b.recv(&mut buf)).await.expect("UDP downlink").unwrap();
    assert!(matches!(decode_server_msg(&buf[..n]), Some(ServerUdpMsg::Recv { payload: b"old", .. })));

    // `cb_old` stays open, so the relay replaces it instead of unregistering it.
    // Once `ca` hears from `cb_new`, the relay has registered it.
    let mut cb_new = connect(&kb).connect().await.unwrap();
    cb_new.send_msg(datagram(&ka, b"hi")).await.unwrap();
    let recv_datagram = async |c: &mut iroh_relay::client::Client| loop {
        if let RelayToClientMsg::Datagrams { datagrams, .. } = c.recv_msg().await.expect("open").expect("frame") {
            return datagrams.contents;
        }
    };
    tokio::time::timeout(Duration::from_secs(2), recv_datagram(&mut ca)).await.expect("cb_new registered");

    // Well within the 3 s UDP route lifetime and with no READY from `cb_new`.
    send_udp_payload(&sock_a, &info_a.token, kb.public(), b"replaced").await;
    assert!(tokio::time::timeout(Duration::from_millis(200), sock_b.recv(&mut buf)).await.is_err());
    ca.send_msg(datagram(&kb, b"new")).await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(1), recv_datagram(&mut cb_new))
        .await
        .expect("TCP downlink on the new connection");
    assert_eq!(&got[..], b"new");
    drop(cb_old);
}

