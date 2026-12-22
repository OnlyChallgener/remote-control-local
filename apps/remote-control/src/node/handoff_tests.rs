use super::*;
use super::hosting::{
    LINGER, can_yield_idle_hosting, lan_consent_expired,
    should_prompt_remember_popup, transport_lost,
};
use super::lifecycle::{
    GOODBYE_BUDGET, HANDOFF_TTL_SECS, handoff_path,
    load_handoff_at, on_addr_change, write_handoff,
};
use super::pairing::{bounded_wan_candidates, fresh_wan_hints, live_wan_candidates, public_wan_socket};
use super::peer::{
    SAVED_PORT_REFRESH_EVERY, is_lan_temp, saved_refresh_addrs,
    saved_refresh_due, should_upgrade_public_relay,
};
use super::relay::{Track, relays_of};
use super::state::clear_lan_discovery_peers;

fn wait(what: &str, ok: &dyn Fn() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn id(n: u8) -> EndpointId {
    SecretKey::from_bytes(&[n; 32]).public()
}

pub(super) fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rc-handoff-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[cfg(feature = "desktop")]
#[test]
fn desktop_manual_allow_preserves_viewer_mode_and_maintenance_grant() {
    for (read_only, auto_accept) in [(false, false), (true, true), (true, false), (false, true)] {
        let hello = host::Hello {
            private_grant: None,
            caps: 0,
            quality: Default::default(),
            vdisplay: proto::VdisplayHello { read_only, ..Default::default() },
            restore_vdisplays: Vec::new(),
        };
        let (hello, allow_privacy) = super::hosting::admitted_desktop(hello, auto_accept);
        assert_eq!(hello.vdisplay.read_only, read_only, "viewer mode for auto_accept={auto_accept}");
        assert_eq!(allow_privacy, auto_accept, "host maintenance grant for read_only={read_only}");
    }
}

#[test]
fn disabling_lan_discovery_preserves_explicit_device_relationships() {
    let [lan, saved, code, forgotten, enrollment] = [31, 32, 33, 34, 35].map(id);
    let dir = temp_dir("lan-discovery-off");
    let mut store = Store::load(&dir.join("devices.txt")).unwrap();
    store.add(saved).auto_accept = true;
    store.add(forgotten).forgotten = true;
    let mut pending = crate::batch::PendingEnrolls::default();
    pending.entries.insert(enrollment, BatchCode {
        controller: enrollment, token: [0; 16], find: rc_ident::conn_code::Find::Nowhere, addrs: Vec::new(),
    });
    let mut peers = BTreeMap::new();
    for peer in [lan, saved, code, forgotten, enrollment] {
        let mut p = Peer::new();
        p.met = Some(if peer == code { Met::Code } else { Met::Lan });
        p.ask = Ask::In;
        p.say_no = true;
        peers.insert(peer, p);
    }

    assert_eq!(clear_lan_discovery_peers(&mut peers, &store, &pending), BTreeSet::from([lan]));
    assert_eq!((peers[&lan].met, peers[&lan].ask, peers[&lan].say_no, peers[&lan].redial), (None, Ask::None, false, 1));
    assert_eq!(peers[&code].met, Some(Met::Code));
    assert_eq!(peers[&code].ask, Ask::In);
    assert_eq!(peers[&saved].met, Some(Met::Lan));
    assert!(store.get(&saved).unwrap().auto_accept);
    assert!(store.is_forgotten(&forgotten));
    assert!(pending.code(&enrollment).is_some());
    assert!(clear_lan_discovery_peers(&mut peers, &store, &pending).is_empty());
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn old_lan_consent_does_not_survive_disabling_and_reenabling_discovery() {
    let (setting, old) = watch::channel(true);
    assert!(!lan_consent_expired(true, Some(&old)));
    setting.send_replace(false);
    assert!(lan_consent_expired(false, Some(&old)));
    assert!(!lan_consent_expired(false, None)); // Explicit code or saved-device consent.
    setting.send_replace(true);
    assert!(lan_consent_expired(true, Some(&old)));
    assert!(!lan_consent_expired(true, Some(&setting.subscribe())));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_rejects_updater_ipc_without_stopping_the_node() {
    let dir = temp_dir("no-self-update");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let node = rt.block_on(Node::start(opts)).unwrap();
    for verb in ["prepare-update", "admin-check-update", "admin-trigger-update"] {
        let reply = node.request(verb);
        assert!(reply.starts_with("err\tself-update"), "{verb}: {reply}");
    }
    assert!(node.request("version").starts_with("ok\n"));
    rt.block_on(node.stop());
    drop(node);
    drop(rt);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn concurrent_renew_cannot_revive_a_handed_off_node() {
    let dir = temp_dir("renew-handoff");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let node = Node::start(opts).await.unwrap();
    let before = node.sh.ep();
    let (renewed, ()) = tokio::join!(biased; super::lifecycle::renew(&node.sh, false), node.stop_for_handoff());
    renewed.unwrap();
    assert!(before.is_closed());
    assert!(node.sh.ep().is_closed());
    super::lifecycle::renew(&node.sh, false).await.unwrap();
    assert!(node.sh.ep().is_closed());
    assert!(node.sh.lock.lock().unwrap().is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_code_requires_open_lobby_but_standalone_host_can_issue() {
    let dir = temp_dir("cli-code-lobby");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    // Do not start a service in this test: service startup updates SCM settings.
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let node = rt.block_on(Node::start(opts)).unwrap();
    assert_eq!(node.request("ipc-version"), format!("ok\t{}", Node::LOCAL_IPC_VERSION));
    let issue = || {
        let reply = node.request("code");
        let code = ConnCode::decode(reply.strip_prefix("ok\t").expect("connection code")).unwrap();
        assert_eq!(code.device, node.sh.me);
    };

    issue(); // Standalone host has no lobby to open.
    let window = format!("{}-1", std::process::id());
    node.request(&format!("snapshot\t{window}"));
    issue(); // A visible lobby remains compatible with the CLI.
    node.request(&format!("lobby-closed\t{window}"));
    let rejected = node.request("code");
    assert!(rejected.starts_with("err\t"));
    assert!(!rejected.contains("rc1"));
    assert!(node.sh.st.lock().unwrap().codes.is_empty());

    rt.block_on(node.stop());
    drop(node);
    drop(rt);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn persisted_platform_survives_restart_for_offline_windows_row() {
    let dir = temp_dir("offline-platform");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    let path = store::devices_path(&dir.join("device.key"));
    let mut saved = Store::empty(&path);
    let peer = id(19);
    saved.add(peer);
    saved.save().unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let start = || {
        let mut opts = test_options();
        opts.key = dir.join("device.key");
        opts.lan = false;
        rt.block_on(Node::start(opts)).unwrap()
    };
    let node = start();
    {
        let mut st = node.sh.st.lock().unwrap();
        node.sh.said_platform(&mut st, &peer, proto::PLATFORM_WINDOWS, proto::FORM_DESKTOP);
        node.sh.said_platform(&mut st, &peer, proto::PLATFORM_PC, proto::FORM_DESKTOP);
    }
    rt.block_on(node.stop());
    drop(node);

    let node = start();
    {
        let mut st = node.sh.st.lock().unwrap();
        let p = st.peers.entry(peer).or_insert_with(Peer::new);
        assert_eq!(p.platform, proto::PLATFORM_PC);
        p.status = Status::Offline;
    }
    let snapshot = node.request("peek");
    let prefix = format!("dev\t{peer}\t");
    let fields: Vec<_> = snapshot.lines().find(|line| line.starts_with(&prefix)).unwrap().split('\t').collect();
    assert_eq!(fields[5], "offline");
    assert_eq!(fields[14].parse::<u8>().unwrap(), proto::PLATFORM_WINDOWS);
    rt.block_on(node.stop());
    drop(node);
    drop(rt);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A remembered host starts a fresh node on a new UDP port. Its controller
/// stays up; no relay, discovery broadcast, second paste or manual retry.
/// This is a two-endpoint meet test, not a WAN/video or OS-reboot test.
#[test]
fn remembered_host_cold_restart_new_port_reconnects_without_new_code() {
    let dir = temp_dir("cold-restart-new-port");
    let opts = |name: &str| {
        let mut o = test_options();
        o.key = dir.join(name).join("device.key");
        o.lan = false;
        o
    };
    for name in ["controller", "host"] {
        let path = dir.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    }
    let runtime = || tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let controller_rt = runtime();
    let host_rt = runtime();
    let c = controller_rt.block_on(Node::start(opts("controller"))).unwrap();
    let h = host_rt.block_on(Node::start(opts("host"))).unwrap();
    let (cid, hid) = (c.sh.me, h.sh.me);
    let ask = |n: &Node, req: &str| {
        let r = n.request(req);
        r.strip_prefix("ok\t").unwrap_or_else(|| panic!("{req}: {r}")).to_owned()
    };
    let wait = |what: &str, ok: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !ok() {
            assert!(start.elapsed() < Duration::from_secs(30), "{what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let direct = |n: &Node, id: EndpointId| -> Option<SocketAddr> {
        let st = n.sh.st.lock().unwrap();
        let p = st.peers.get(&id)?;
        let conn = p.conn.as_ref()?;
        if !matches!(p.status, Status::Online { .. }) || conn.remote_id() != id || conn.close_reason().is_some() {
            return None;
        }
        net::direct_addr(conn)
    };
    wait("host offers initial code", &|| ConnCode::find(&ask(&h, "code")).is_some_and(|(c, _)| !c.addrs.is_empty()));
    ask(&c, &format!("paste\t{}", ask(&h, "code")));
    wait("initial direct authenticated meet", &|| direct(&c, hid).is_some() && direct(&h, cid).is_some());
    ask(&c, &format!("remember\t{hid}"));
    wait("host receives remember request", &|| {
        h.sh.st.lock().unwrap().peers.get(&cid).is_some_and(|p| matches!(p.ask, Ask::In))
    });
    ask(&h, &format!("agree\t{cid}"));
    let saved = |n: &Node, id: EndpointId, addr: SocketAddr| {
        Store::load(&store::devices_path(&n.sh.opts.key)).ok().is_some_and(|s|
            s.get(&id).is_some_and(|d| !d.forgotten && d.addrs.contains(&addr)))
    };
    wait("both stores contain their authenticated direct route", &|| {
        direct(&h, cid).is_some_and(|a| saved(&h, cid, a)) && direct(&c, hid).is_some_and(|a| saved(&c, hid, a))
    });
    let old = direct(&c, hid).unwrap();
    host_rt.block_on(h.stop());
    drop(h);
    drop(host_rt);
    wait("controller loses the old live connection", &|| direct(&c, hid).is_none());
    // Occupy the old UDP address so the OS cannot hand it straight back.
    let old_socket = std::net::UdpSocket::bind(old).unwrap();
    let new_rt = runtime();
    let restarted = new_rt.block_on(Node::start(opts("host"))).unwrap();
    assert_eq!(restarted.sh.me, hid, "same on-disk device identity");
    wait("both saved peers reconnect without any controller action", &|| {
        direct(&restarted, cid).is_some() && direct(&c, hid).is_some_and(|a|
            a.port() != old.port() && saved(&c, hid, a))
    });
    let new = direct(&c, hid).unwrap();
    println!("remembered host reconnected; previous UDP port {}, current {}", old.port(), new.port());
    new_rt.block_on(restarted.stop());
    controller_rt.block_on(c.stop());
    drop(old_socket);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn manual_retry_bumps_redial_and_wakes_in_flight_dial() {
    let dir = temp_dir("manual_retry");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let node = rt.block_on(Node::start(opts)).unwrap();
    let peer = id(71);
    let wake = {
        let mut st = node.sh.st.lock().unwrap();
        st.peers.insert(peer, Peer::new());
        st.store.add(peer);
        let p = st.peers.get_mut(&peer).unwrap();
        // Emulate an in-flight dial; no task/network requests are needed.
        p.running = true;
        p.status = Status::Offline;
        p.wake.clone()
    };
    assert!(node.request(&format!("retry\t{peer}")).starts_with("ok\t"));
    {
        let st = node.sh.st.lock().unwrap();
        let p = &st.peers[&peer];
        assert_eq!(p.redial, 1);
        assert_eq!(p.status, Status::Checking);
    }
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(1), wake.notified()).await.unwrap();
        node.stop().await;
    });
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn saved_refresh_due_respects_other_routes_discovery_policy_and_cooldown() {
    let now = Instant::now();
    let timeout = net::DialOutcome { result: net::DialResult::TimedOut, poisoned_addrs: false, funnel: Default::default() };
    assert!(saved_refresh_due(true, false, &timeout, None, now));
    assert!(!saved_refresh_due(false, false, &timeout, None, now));
    assert!(!saved_refresh_due(true, true, &timeout, None, now));
    assert!(!saved_refresh_due(true, false, &timeout, Some(now), now + Duration::from_secs(29)));
    assert!(saved_refresh_due(true, false, &timeout, Some(now), now + SAVED_PORT_REFRESH_EVERY));
    let purged = net::DialOutcome { poisoned_addrs: true, ..timeout };
    assert!(!saved_refresh_due(true, false, &purged, None, now));
    use iroh::endpoint::ConnectionError;
    let transport = |err: ConnectionError| net::DialOutcome {
        result: net::DialResult::Failed(err.into()), poisoned_addrs: false, funnel: Default::default(),
    };
    assert!(saved_refresh_due(true, false, &transport(ConnectionError::TimedOut), None, now));
    assert!(!saved_refresh_due(true, false, &transport(ConnectionError::LocallyClosed), None, now));
}

#[test]
fn saved_refresh_needs_a_current_listed_idle_peer() {
    let id = id(49);
    let mut store = Store::empty(Path::new("unused-devices.txt"));
    let addr: SocketAddr = "100.80.1.4:61505".parse().unwrap();
    let mut p = Peer::new();
    assert_eq!(saved_refresh_addrs(&store, Some(&p), &id, 0), None);
    store.add(id).addrs.push(addr);
    p.code_addrs.push(addr); // A code used earlier this run is not still pending.
    assert_eq!(saved_refresh_addrs(&store, Some(&p), &id, 0), Some([addr].as_slice()));
    assert_eq!(saved_refresh_addrs(&store, None, &id, 0), None);
    assert_eq!(saved_refresh_addrs(&store, Some(&p), &id, 1), None);
    p.token = Some([3; 8]); // An incoming-only meet needn't consume our pasted token.
    assert_eq!(saved_refresh_addrs(&store, Some(&p), &id, 0), Some([addr].as_slice()));
    assert_eq!(saved_refresh_addrs(&store, Some(&p), &id, 1), None);
    p.lan = Some((addr, Instant::now()));
    assert_eq!(saved_refresh_addrs(&store, Some(&p), &id, 0), None);
    p.lan = None;
    store.forget(&id);
    assert_eq!(saved_refresh_addrs(&store, Some(&p), &id, 0), None);
}

#[test]
fn redial_wait_doubles_up_to_the_cap() {
    let secs: Vec<u64> = (0..=9).map(|n| rc_node::peer_book::redial_wait(n).as_secs()).collect();
    assert_eq!(secs, [4, 4, 8, 16, 32, 64, 120, 120, 120, 120]);
    assert_eq!(rc_node::peer_book::redial_wait(u32::MAX), rc_node::peer_book::REDIAL_CAP);
}

#[test]
fn issue28_wan_filter_bounds_and_order() {
    let sa = |s: &str| s.parse::<SocketAddr>().unwrap();
    for s in ["0.0.0.0:9", "8.8.8.8:0", "10.0.0.1:9", "100.127.0.1:9", "127.0.0.1:9",
        "169.254.1.2:9", "192.0.2.1:9", "198.18.0.2:9", "224.0.0.1:9", "255.255.255.255:9",
        "[::1]:9", "[::ffff:127.0.0.1]:9", "[fd12::1]:9", "[fe80::1]:9", "[2001:db8::1]:9",
        "[2002:7f00:1::1]:9"] {
        assert!(!public_wan_socket(sa(s)), "{s}");
    }
    let live = sa("8.8.8.8:7202");
    let old = sa("8.8.8.8:7200");
    let next = sa("8.8.8.8:7201");
    let backup = sa("[2400:100::1]:1234");
    assert_eq!(bounded_wan_candidates([next, next, old, next, backup, live, sa("9.9.9.9:90")]),
        [next, old, backup, live]);
}

#[test]
fn dial_live_wan_prefers_selected_public_port_on_saved_ip() {
    let [saved, selected, a, b, c, d, private, unknown] = [
        "8.8.8.8:40000", "8.8.8.8:40001", "8.8.8.8:40002", "8.8.8.8:40003",
        "8.8.8.8:40004", "8.8.8.8:40005", "10.0.0.1:40001", "9.9.9.9:40001",
    ].map(|s| s.parse::<SocketAddr>().unwrap());
    assert_eq!(live_wan_candidates(&[saved], Some(selected), &[]), [selected]);
    assert_eq!(live_wan_candidates(&[saved], Some(selected), &[a, selected, b]), [selected, a, b]);
    assert_eq!(live_wan_candidates(&[saved], Some(selected), &[a, b, c, d]), [selected, a, b, c]);
    for rejected in [private, unknown] {
        assert_eq!(live_wan_candidates(&[saved, private], Some(rejected), &[a]), [a]);
    }
}

#[test]
fn view_direct_seen_hint_does_not_override_verified_route() {
    let dir = temp_dir("view_direct_seen");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let node = rt.block_on(Node::start(opts)).unwrap();
    let (peer, unknown) = (id(81), id(82));
    let wan: SocketAddr = "192.0.2.19:52299".parse().unwrap();
    let other: SocketAddr = "192.0.2.19:42911".parse().unwrap();
    let verified: SocketAddr = "198.51.100.19:6001".parse().unwrap();
    let routes = || {
        let raw = node.request(&format!("dial\t{peer}"));
        raw.strip_prefix("ok\t").unwrap().split('\t').next().unwrap().split(',')
            .filter(|s| !s.is_empty()).map(|s| s.parse::<SocketAddr>().unwrap()).collect::<Vec<_>>()
    };
    node.sh.st.lock().unwrap().store.add(peer);
    assert!(routes().is_empty());
    for bad in ["127.0.0.1:52", "0.0.0.0:52", "192.0.2.19:0", "169.254.1.10:52"] {
        assert!(node.request(&format!("direct-seen\t{peer}\t{bad}")).starts_with("err\t"));
    }
    assert_eq!(node.request(&format!("direct-seen\t{unknown}\t{wan}")), "ok\t");
    assert!(node.sh.st.lock().unwrap().store.get(&unknown).is_none());

    assert_eq!(node.request(&format!("direct-seen\t{peer}\t{wan}")), "ok\t");
    assert_eq!(routes(), [wan]);
    assert!(node.sh.st.lock().unwrap().store.get(&peer).unwrap().addrs.is_empty());
    assert_eq!(node.request(&format!("direct-seen\t{peer}\t{other}")), "ok\t");
    assert_eq!(routes(), [other, wan]);
    {
        let mut st = node.sh.st.lock().unwrap();
        st.store.get_mut(&peer).unwrap().addrs = vec![verified];
        st.store.save().unwrap();
    }
    // A later message from an older viewer must not evict or reorder a verified WAN route.
    assert_eq!(node.request(&format!("direct-seen\t{peer}\t{wan}")), "ok\t");
    assert_eq!(routes(), [verified]);
    assert_eq!(store::Store::load(&dir.join("devices.txt")).unwrap().get(&peer).unwrap().addrs, [verified]);

    // A fallback result for an old socket must not clear a fresh route.
    {
        let mut st = node.sh.st.lock().unwrap();
        st.store.get_mut(&peer).unwrap().addrs.push(other);
        let p = st.peers.get_mut(&peer).unwrap();
        p.code_addrs = vec![wan, verified];
        p.reached_at = Some(verified);
        assert!(node.sh.purge_cached_addrs(&mut st, &peer, Some(&[other, wan])));
        assert_eq!(st.store.get(&peer).unwrap().addrs, [verified]);
        assert_eq!(st.peers[&peer].code_addrs, [verified]);
        assert_eq!(st.peers[&peer].reached_at, Some(verified));
        assert!(st.peers[&peer].view_hints.is_empty());
    }
    assert_eq!(routes(), [verified]);
    assert_eq!(store::Store::load(&dir.join("devices.txt")).unwrap().get(&peer).unwrap().addrs, [verified]);
    let _ = node.request(&format!("clear-addrs\t{peer}"));
    assert!(routes().is_empty());
    rt.block_on(node.stop());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn issue28_existing_meet_hands_only_same_saved_wan_ip_to_local_viewer() {
    let dir = temp_dir("issue28-meet");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let node = Node::start(opts).await.unwrap();
        let ep = node.sh.ep();
        let peer = Endpoint::builder(iroh::endpoint::presets::Minimal)
            .alpns(vec![meet::ALPN.to_vec()]).relay_mode(iroh::RelayMode::Disabled)
            .bind_addr("127.0.0.1:0").unwrap().bind().await.unwrap();
        let id = peer.id();
        let addr = peer.bound_sockets().into_iter().find(|sa| sa.is_ipv4() && sa.ip().is_loopback()).unwrap();
        let connect = || async {
            let (client, server) = tokio::time::timeout(Duration::from_secs(8), async {
                tokio::join!(ep.connect(net::dial_addr(id, &[addr], &[]), meet::ALPN),
                    async { peer.accept().await.unwrap().await.unwrap() })
            }).await.expect("local Meet");
            (client.unwrap(), server)
        };
        let (conn, _server) = connect().await;
        // File-only sessions are not reflected in st.hosting. A file admitted
        // during bind must still veto the replacement at publication time.
        node.sh.files.connections.lock().unwrap().insert(conn.stable_id(), (id, conn.clone()));
        super::lifecycle::renew(&node.sh, false).await.unwrap();
        assert!(!ep.is_closed(), "renew closed an active file endpoint");
        assert!(conn.close_reason().is_none());
        node.sh.files.connections.lock().unwrap().remove(&conn.stable_id());
        let old = "8.8.8.8:40001".parse::<SocketAddr>().unwrap();
        let new = "8.8.8.8:40003".parse::<SocketAddr>().unwrap();
        let unrelated = "9.9.9.9:40003".parse::<SocketAddr>().unwrap();
        // The connection is direct on loopback: these are data for the IPC check only.
        // No socket is opened to the synthetic WAN candidates.
        {
            let mut st = node.sh.st.lock().unwrap();
            st.peers.entry(id).or_insert_with(Peer::new).conn = Some(conn.clone());
            node.sh.receive_meet_wan(&mut st, &conn, vec![new]);
            assert!(fresh_wan_hints(&st, &id).is_empty(), "unlisted peer");
            st.store.add(id).addrs = vec![old];
        }
        let ordinary_before = node.request(&format!("dial\t{id}"));
        {
            let mut st = node.sh.st.lock().unwrap();
            node.sh.receive_meet_wan(&mut st, &conn, vec![new, unrelated, new]);
            assert_eq!(fresh_wan_hints(&st, &id), [new]);
            assert_eq!(st.store.get(&id).unwrap().addrs, [old], "never persist a hint");
        }
        assert_eq!(node.request(&format!("dial-live-wan\t{id}")), format!("ok\t{new}"));
        let ordinary = node.request(&format!("dial\t{id}"));
        assert!(!ordinary.contains(&new.to_string()), "unverified ports never enter dial/clear-addrs");
        assert_eq!(ordinary, ordinary_before, "existing dial policy unchanged byte-for-byte");

        let (replacement, _second_server) = connect().await;
        assert_eq!(replacement.remote_id(), id);
        assert_ne!(replacement.stable_id(), conn.stable_id());
        {
            let mut st = node.sh.st.lock().unwrap();
            let v6 = "[2400:100::1]:40003".parse::<SocketAddr>().unwrap();
            st.store.get_mut(&id).unwrap().addrs.push(v6);
            node.sh.receive_meet_wan(&mut st, &conn, vec![v6, new]);
            assert_eq!(fresh_wan_hints(&st, &id), [v6, new]);
            st.peers.get_mut(&id).unwrap().conn = Some(replacement.clone());
            assert!(fresh_wan_hints(&st, &id).is_empty(), "different Meet, same peer");
            st.peers.get_mut(&id).unwrap().conn = Some(conn.clone());
            st.store.get_mut(&id).unwrap().addrs = vec![old, "[2400:100::2]:40003".parse().unwrap()];
            assert_eq!(fresh_wan_hints(&st, &id), [new], "only the IPv6 address changed");
        }
        assert_eq!(node.request(&format!("dial-live-wan\t{id}")), format!("ok\t{new}"));
        replacement.close(0u32.into(), b"test done");
        {
            let mut st = node.sh.st.lock().unwrap();
            st.store.get_mut(&id).unwrap().addrs = vec![unrelated];
            assert!(fresh_wan_hints(&st, &id).is_empty(), "no IP still listed");
            st.store.get_mut(&id).unwrap().addrs = vec![old];
            st.store.get_mut(&id).unwrap().tell = true;
            assert!(fresh_wan_hints(&st, &id).is_empty(), "not mutually remembered");
            st.store.get_mut(&id).unwrap().tell = false;
            assert_eq!(fresh_wan_hints(&st, &id), [new]);
            st.peers.get_mut(&id).unwrap().wan_hints.as_mut().unwrap().received -= MEET_WAN_HINT_TTL;
            assert!(fresh_wan_hints(&st, &id).is_empty(), "expired");
            node.sh.receive_meet_wan(&mut st, &conn, vec![new]);
            st.peers.get_mut(&id).unwrap().view_hints.push((new, Instant::now()));
        }
        on_addr_change(&node.sh, true);
        {
            let mut st = node.sh.st.lock().unwrap();
            assert!(st.peers[&id].wan_hints.is_none());
            assert!(st.peers[&id].view_hints.is_empty());
            node.sh.receive_meet_wan(&mut st, &conn, vec![new]);
            st.store.forget(&id);
            assert!(fresh_wan_hints(&st, &id).is_empty(), "tombstoned");
            st.store.remove(&id);
        }
        conn.close(0u32.into(), b"test done");
        peer.close().await;
        node.stop().await;
    });
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dial_preserves_other_buckets_and_falls_back_to_all_public_relays() {
    let dir = temp_dir("dial_plan_fallback");
    std::fs::write(dir.join("settings.txt"), "public_relays=1\nlan_visible=0\n").unwrap();
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let node = rt.block_on(Node::start(opts)).unwrap();
    let peer = id(73);
    let pub0 = net::public_relays()[0].clone();
    let own_r: RelayUrl = "https://203.0.113.99:7843/?rc-cert=deadbeef".parse().unwrap();
    let overlay: SocketAddr = "100.64.0.12:50001".parse().unwrap();
    let v6: SocketAddr = "[240e:3b4::9]:50001".parse().unwrap();
    let lan: SocketAddr = "192.168.1.9:50001".parse().unwrap();

    {
        let mut st = node.sh.st.lock().unwrap();
        let d = st.store.add(peer);
        d.addrs = vec![overlay, v6];
        d.relays = vec![pub0.clone()];
        let p = st.peers.entry(peer).or_insert_with(Peer::new);
        p.home = vec![pub0.clone()];
        p.lan = Some((lan, Instant::now()));
    }

    // Public-only peer: fresh LAN is first, Overlay & IPv6 are kept, and all
    // public relays are included with peer's home first.
    let reply = node.request(&format!("dial\t{peer}"));
    let body = reply.strip_prefix("ok\t").expect("dial ok");
    let fields: Vec<&str> = body.split('\t').collect();
    let addrs: Vec<&str> = fields[0].split(',').filter(|s| !s.is_empty()).collect();
    let relays: Vec<&str> = fields[1].split(',').filter(|s| !s.is_empty()).collect();
    assert_eq!(addrs[0], lan.to_string());
    assert!(addrs.contains(&overlay.to_string().as_str()));
    assert!(addrs.contains(&v6.to_string().as_str()));
    assert_eq!(relays[0], pub0.to_string());
    assert_eq!(relays.len(), net::public_relays().len());

    // The advertised public home is usable even if dead own relays follow it.
    node.sh.st.lock().unwrap().peers.get_mut(&peer).unwrap().home = vec![pub0.clone(), own_r.clone()];
    let fallback = node.request(&format!("dial\t{peer}"));
    let via = fallback.split('\t').nth(2).unwrap().split(',').collect::<Vec<_>>();
    assert_eq!(via[0], pub0.to_string());
    assert!(via.contains(&own_r.to_string().as_str()));
    {
        let mut st = node.sh.st.lock().unwrap();
        st.settings.public_relays = false;
        assert_eq!(node.sh.session_plan(&st, &peer).1, [own_r.clone()]);
        st.settings.public_relays = true;
    }

    // Self-hosted peer: public relays must still be stripped.
    {
        let mut st = node.sh.st.lock().unwrap();
        st.peers.get_mut(&peer).unwrap().home = vec![own_r.clone()];
    }
    let reply2 = node.request(&format!("dial\t{peer}"));
    let body2 = reply2.strip_prefix("ok\t").expect("dial ok");
    let fields2: Vec<&str> = body2.split('\t').collect();
    let relays2: Vec<&str> = fields2[1].split(',').filter(|s| !s.is_empty()).collect();
    assert_eq!(relays2, vec![own_r.to_string()]);

    rt.block_on(node.stop());
    let _ = std::fs::remove_dir_all(dir);
}

/// A desktop session lost on the way keeps the permission for the
/// viewer's reconnect (45 s); one that either side closed does not.
#[test]
fn only_a_lost_session_keeps_the_permission() {
    use iroh::endpoint::{ApplicationClose, ConnectionError, VarInt};
    assert!(LINGER >= Duration::from_secs(45), "covers the viewer's reconnect window");
    assert!(transport_lost(Some(&ConnectionError::TimedOut)));
    assert!(transport_lost(Some(&ConnectionError::Reset)));
    assert!(!transport_lost(None));
    assert!(!transport_lost(Some(&ConnectionError::LocallyClosed)), "【断开】, stopping, replaced");
    let viewer_left = ConnectionError::ApplicationClosed(ApplicationClose {
        error_code: VarInt::from_u32(net::CLOSE_DISCONNECTED),
        reason: bytes::Bytes::from_static(b"bye"),
    });
    assert!(!transport_lost(Some(&viewer_left)));
}

#[test]
fn round_trip_hosting_peers_and_codes() {
    let dir = temp_dir("rt");
    let path = handoff_path(&dir.join("device.key"));
    let mut store = Store::empty(&store::devices_path(&dir.join("device.key")));
    store.add(id(10)).name = "listed".into();

    let mut peers = BTreeMap::new();
    // Listed device met with code should NOT be serialized as a temp peer
    let mut p_listed = Peer::new();
    p_listed.name = "listed".into();
    p_listed.met = Some(Met::Code);
    peers.insert(id(10), p_listed);

    // LAN-only peer should NOT be serialized
    let mut p_lan = Peer::new();
    p_lan.name = "lan".into();
    p_lan.met = Some(Met::Lan);
    peers.insert(id(11), p_lan);

    // Temporary Met::Code peer SHOULD be serialized
    let mut p_code = Peer::new();
    p_code.name = "书房\t电脑\n".into();
    p_code.met = Some(Met::Code);
    p_code.home = vec!["https://203.0.113.7:7843/?rc-cert=abc".parse().unwrap()];
    p_code.reached_at = Some("192.168.1.10:5000".parse().unwrap());
    p_code.code_addrs = vec!["192.168.1.10:5000".parse().unwrap(), "10.0.0.2:6000".parse().unwrap()];
    p_code.token = Some([0xab; 8]);
    p_code.invite = Some(vec!["https://203.0.113.8:7843/?rc-cert=def".parse().unwrap()]);
    peers.insert(id(12), p_code);

    let mut codes = vec![
        Issued {
            token: [1; 8],
            text: "rc1unused".into(),
            made: Instant::now().checked_sub(Duration::from_secs(120)).unwrap_or_else(Instant::now),
            expires: 2_000_000_000,
            by: None,
        },
        Issued {
            token: [2; 8],
            text: "rc1used".into(),
            made: Instant::now().checked_sub(Duration::from_secs(300)).unwrap_or_else(Instant::now),
            expires: 2_000_000_000,
            by: Some(id(12)),
        },
    ];
    // Expired unused code should NOT be serialized. An `Instant` that far
    // back needs enough uptime; a freshly booted machine skips this one.
    if let Some(made) = Instant::now().checked_sub(CODE_LIFETIME + Duration::from_secs(60)) {
        codes.push(Issued { token: [3; 8], text: "rc1expired".into(), made, expires: 1_000, by: None });
    }

    let now = 1_700_000_000u64;
    write_handoff(&path, Some((id(12), "书房\t控制端")), &peers, &store, &codes, now).unwrap();
    assert!(path.exists());

    let loaded = load_handoff_at(&path, now + 10).expect("valid handoff");
    // Immediately deleted on read
    assert!(!path.exists());

    let (hid, hname, rem) = loaded.hosting.expect("hosting");
    assert_eq!(hid, id(12));
    assert_eq!(hname, "书房 控制端");
    assert_eq!(rem, HANDOFF_TTL_SECS - 10);

    assert_eq!(loaded.peers.len(), 1);
    let (pid, rp) = &loaded.peers[0];
    assert_eq!(*pid, id(12));
    assert_eq!(rp.name, "书房 电脑");
    assert_eq!(rp.met, Some(Met::Code));
    assert_eq!(rp.home, vec!["https://203.0.113.7:7843/?rc-cert=abc".parse::<RelayUrl>().unwrap()]);
    assert_eq!(
        rp.code_addrs,
        vec!["192.168.1.10:5000".parse::<SocketAddr>().unwrap(), "10.0.0.2:6000".parse::<SocketAddr>().unwrap()]
    );
    assert_eq!(rp.token, Some([0xab; 8]));
    assert_eq!(rp.invite, Some(vec!["https://203.0.113.8:7843/?rc-cert=def".parse::<RelayUrl>().unwrap()]));

    assert_eq!(loaded.codes.len(), 2);
    assert_eq!(loaded.codes[0].token, [1; 8]);
    assert_eq!(loaded.codes[0].text, "rc1unused");
    assert_eq!(loaded.codes[0].by, None);
    assert_eq!(loaded.codes[1].token, [2; 8]);
    assert_eq!(loaded.codes[1].by, Some(id(12)));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn expired_missing_and_malformed_handoff_are_ignored() {
    let dir = temp_dir("exp");
    let path = handoff_path(&dir.join("device.key"));
    assert!(load_handoff_at(&path, 1_700_000_000).is_none());

    let store = Store::empty(&store::devices_path(&dir.join("device.key")));
    let peers = BTreeMap::new();
    let now = 1_700_000_000u64;
    write_handoff(&path, Some((id(1), "host")), &peers, &store, &[], now).unwrap();
    // Past expires_unix -> ignored and deleted
    assert!(load_handoff_at(&path, now + HANDOFF_TTL_SECS).is_none());
    assert!(!path.exists());

    // Malformed file -> ignored and deleted
    std::fs::write(&path, "expires\tnot-a-number\n").unwrap();
    assert!(load_handoff_at(&path, now).is_none());
    assert!(!path.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lan_temp_peer_stays_strictly_on_lan_and_never_uses_relays() {
    let dir = temp_dir("lan_only");
    std::fs::write(dir.join("settings.txt"), "public_relays=1\nlan_visible=1\n").unwrap();
    let mut o = test_options();
    o.key = dir.join("device.key");
    o.lan = false;
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let node = rt.block_on(Node::start(o)).unwrap();

    let peer = id(42);
    {
        let mut st = node.sh.st.lock().unwrap();
        let mut p = Peer::new();
        p.met = Some(Met::Lan);
        p.lan = Some(("192.168.1.50:5555".parse().unwrap(), Instant::now()));
        p.reached_at = Some("203.0.113.9:4444".parse().unwrap());
        p.home = vec!["https://203.0.113.7:7843/?rc-cert=abc".parse().unwrap()];
        p.status = Status::Unreachable;
        st.peers.insert(peer, p);

        // While seen on the LAN: wanted, knows, and dials ONLY LAN addresses with no relays.
        assert!(node.sh.wanted(&st, &peer));
        assert!(node.sh.knows(&st, &peer));
        let (addrs, relays) = node.sh.dial_plan(&st, &peer, 1);
        assert_eq!(addrs, vec!["192.168.1.50:5555".parse::<SocketAddr>().unwrap()]);
        assert!(relays.is_empty());

        // Once no longer seen on the LAN (and no live LAN connection): disappears even if
        // status was Unreachable or Online via public relay.
        st.peers.get_mut(&peer).unwrap().lan = None;
        assert!(!node.sh.wanted(&st, &peer));
        assert!(!node.sh.knows(&st, &peer));
        st.peers.get_mut(&peer).unwrap().status = Status::Online { rtt_ms: 500.0, path: PathKind::Public };
        assert!(!node.sh.wanted(&st, &peer));
        assert!(!node.sh.knows(&st, &peer));
    }

    // Only unlisted Met::Lan peers use the faster LAN probe cadence.
    {
        let mut st = node.sh.st.lock().unwrap();
        assert!(is_lan_temp(&st, &peer));

        let code_peer = id(43);
        let mut pc = Peer::new();
        pc.met = Some(Met::Code);
        st.peers.insert(code_peer, pc);
        assert!(!is_lan_temp(&st, &code_peer));

        let listed_lan = id(44);
        st.store.add(listed_lan).name = "listed".into();
        let mut pl = Peer::new();
        pl.met = Some(Met::Lan);
        pl.lan = Some(("192.168.1.51:5555".parse().unwrap(), Instant::now()));
        st.peers.insert(listed_lan, pl);
        assert!(!is_lan_temp(&st, &listed_lan));

        st.peers.get_mut(&peer).unwrap().lan = Some(("192.168.1.50:5555".parse().unwrap(), Instant::now()));
    }

    {
        let mut st = node.sh.st.lock().unwrap();
        st.settings.relays = vec![vec!["https://127.0.0.1:3456/".parse().unwrap()]];
        let (addrs, via) = node.sh.session_plan(&st, &peer);
        assert!(via.is_empty());
        assert_eq!(addrs, ["192.168.1.50:5555".parse::<SocketAddr>().unwrap()]);
    }
    let plan = node.dial(peer);
    let fields: Vec<_> = plan.split('\t').collect();
    assert_eq!(&fields[1..4], &["", "", "0"], "no relay injection by viewer or CLI");
    node.sh.st.lock().unwrap().settings.relays.clear();

    // Relay-only address change keeps `lan`; IP change clears `lan` for all peers.
    on_addr_change(&node.sh, false);
    assert!(node.sh.st.lock().unwrap().peers[&peer].lan.is_some());
    on_addr_change(&node.sh, true);
    {
        let st = node.sh.st.lock().unwrap();
        assert!(st.peers[&peer].lan.is_none());
        assert!(st.peers[&id(44)].lan.is_none());
        assert!(!node.sh.wanted(&st, &peer));
    }

    rt.block_on(node.goodbye(0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_phone_says_so_and_the_relay_guest_list_carries_it() {
    let dir = temp_dir("phone_guest");
    let mut o = test_options();
    o.key = dir.join("device.key");
    o.lan = false;
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let node = rt.block_on(Node::start(o)).unwrap();
    let (phone, pc, new_phone) = (id(50), id(51), id(52));
    {
        let mut st = node.sh.st.lock().unwrap();
        for d in [phone, pc] {
            st.peers.insert(d, Peer::new());
            st.store.add(d).auto_accept = true;
        }
        // Listed devices learn it from every hello or welcome; an older
        // app (no platform) is a computer.
        node.sh.said_platform(&mut st, &phone, proto::PLATFORM_ANDROID, proto::FORM_TABLET);
        node.sh.said_platform(&mut st, &pc, proto::PLATFORM_PC, proto::FORM_LAPTOP);
        assert!(st.peers[&phone].phone && st.store.get(&phone).unwrap().phone);
        assert_eq!(st.store.get(&phone).unwrap().form, proto::FORM_TABLET);
        assert!(!st.store.get(&pc).unwrap().phone && st.store.get(&pc).unwrap().form == proto::FORM_LAPTOP);
        let g = node.sh.guests(&st);
        let of = |id| g.iter().find(|g| g.id == id).unwrap();
        assert!(of(phone).phone && of(phone).form == proto::FORM_TABLET && of(phone).kind == GuestKind::Mine);
        assert!(!of(pc).phone && of(pc).form == proto::FORM_LAPTOP && of(pc).kind == GuestKind::Mine);
        // Saved: back after a restart.
        let saved = Store::load(&store::devices_path(&dir.join("device.key"))).unwrap();
        assert!(saved.get(&phone).unwrap().phone && saved.get(&phone).unwrap().form == proto::FORM_TABLET);
        assert!(!saved.get(&pc).unwrap().phone && saved.get(&pc).unwrap().form == proto::FORM_LAPTOP);
        // A phone heard before it is listed keeps the mark when listed
        // (`running`: no dialing task for this made-up device).
        let mut p = Peer::new();
        p.running = true;
        st.peers.insert(new_phone, p);
        node.sh.said_platform(&mut st, &new_phone, proto::PLATFORM_ANDROID, proto::FORM_PHONE);
        assert!(st.store.get(&new_phone).is_none());
    }
    {
        let mut st = node.sh.st.lock().unwrap();
        node.sh.befriend(&mut st, new_phone, false);
        assert!(st.store.get(&new_phone).unwrap().phone);
        assert_eq!(st.store.get(&new_phone).unwrap().form, proto::FORM_PHONE);
    }
    rt.block_on(node.goodbye(0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Going away with a dial in flight to a device that never answers:
/// done well within the service's 3 s, the dial gone and the endpoint closed.
#[test]
fn goodbye_does_not_wait_for_a_dial_in_flight() {
    let dir = temp_dir("goodbye_dial");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    let mut o = test_options();
    o.key = dir.join("device.key");
    o.lan = false;
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let node = rt.block_on(Node::start(o)).unwrap();
    let away = id(60);
    {
        let _rt = rt.enter();
        let mut st = node.sh.st.lock().unwrap();
        // TEST-NET-1: nothing answers there.
        st.store.add(away).addrs = vec!["192.0.2.1:9".parse().unwrap()];
        node.sh.ensure(&mut st, away);
    }
    rt.block_on(async { tokio::time::sleep(Duration::from_millis(1500)).await });
    let t = Instant::now();
    rt.block_on(node.goodbye(0));
    let took = t.elapsed();
    assert!(took < GOODBYE_BUDGET + Duration::from_millis(300), "goodbye took {took:?}");
    assert!(node.sh.ep().is_closed(), "endpoint closed within the budget");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression test: pasting a fresh connection code while an earlier delete
/// (`forgotten`) is still pending must clear `forgotten`, drop any stale
/// connection, and redeem the new code on the first paste so both sides
/// show each other online without dropping.
#[test]
fn paste_after_pending_forgotten_succeeds_first_try() {
    let dir = temp_dir("paste_after_forget");
    let (a, b) = (dir.join("a"), dir.join("b"));
    for d in [&a, &b] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    }
    let opts = |d: &std::path::Path| {
        let mut o = test_options();
        o.key = d.join("device.key");
        o.lan = false;
        o
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let na = rt.block_on(Node::start(opts(&a))).unwrap();
    let nb = rt.block_on(Node::start(opts(&b))).unwrap();
    let (ida, idb) = (na.sh.me, nb.sh.me);
    let ask = |n: &Node, req: &str| {
        let r = n.request(req);
        r.strip_prefix("ok\t").unwrap_or_else(|| panic!("{req}: {r}")).to_string()
    };
    let row = |n: &Node, id: EndpointId| {
        ask(n, "snapshot").lines().find(|l| l.starts_with(&format!("dev\t{id}\t"))).map(str::to_string)
    };

    // Simulate an undelivered prior delete of A left in B's store (and A
    // does not know B), plus an in-flight dial on B.
    {
        let mut st = nb.sh.st.lock().unwrap();
        st.store.add(ida).name = "A".into();
        st.store.forget(&ida);
        assert!(st.store.is_forgotten(&ida));
    }
    live::NO_DIAL.lock().unwrap().insert(idb);
    {
        let _g = rt.enter();
        let mut st = nb.sh.st.lock().unwrap();
        nb.sh.ensure(&mut st, ida);
    }
    std::thread::sleep(Duration::from_millis(150));

    // Now unblock B and paste A's fresh connection code once.
    live::NO_DIAL.lock().unwrap().remove(&idb);
    wait("A code with addresses", &|| ConnCode::find(&ask(&na, "code")).is_some_and(|(c, _)| !c.addrs.is_empty()));
    let code = ask(&na, "code");
    ask(&nb, &format!("paste\t{code}"));

    // `forgotten` is cleared immediately, wish is not EVENT_FORGET, and
    // both sides come online on the very first paste and stay online.
    {
        let st = nb.sh.st.lock().unwrap();
        assert!(!st.store.is_forgotten(&ida));
        assert_eq!(nb.sh.wish(&st, &ida), meet::EVENT_NONE);
        assert_eq!(st.peers[&ida].redial, 1);
    }
    wait("B sees A online", &|| row(&nb, ida).is_some_and(|r| r.contains("\tonline\t")));
    wait("A sees B online", &|| row(&na, idb).is_some_and(|r| r.contains("\tonline\t")));
    std::thread::sleep(Duration::from_secs(2));
    assert!(row(&nb, ida).is_some_and(|r| r.contains("\tonline\t")), "B dropped A");
    assert!(row(&na, idb).is_some_and(|r| r.contains("\tonline\t")), "A dropped B");

    rt.block_on(async {
        na.goodbye(0).await;
        nb.goodbye(0).await;
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn active_url_honors_failover_override_and_ignores_stale_entries() {
    let v6: RelayUrl = "https://[2001:db8::1]:7843/".parse().unwrap();
    let v4: RelayUrl = "https://203.0.113.1:7843/".parse().unwrap();
    let other: RelayUrl = "https://198.51.100.9:7843/".parse().unwrap();
    let group = vec![v6.clone(), v4.clone()];
    let mut active = BTreeMap::new();
    assert_eq!(rc_node::peer_book::active_url(&group, &active), Some(v6.clone()));
    active.insert(v6.to_string(), v4.clone());
    assert_eq!(rc_node::peer_book::active_url(&group, &active), Some(v4.clone()));
    // Override not in group falls back safely to g[0].
    active.insert(v6.to_string(), other);
    assert_eq!(rc_node::peer_book::active_url(&group, &active), Some(v6.clone()));
    let settings = Settings { relays: vec![group], public_relays: true, ..Default::default() };
    let built = relays_of(&settings, &active);
    assert_eq!(built.own, vec![v6]);
    assert!(built.public);
    assert!(built.keep);
}

#[test]
fn hosting_takeover_requires_different_active_host_manual_controller_and_no_term() {
    let (a, b) = (id(1), id(2));
    for incoming in [a, b] {
        for uses in [0, 1, u32::MAX] {
            for active_terms in [0, 1, usize::MAX] {
                for auto_accept in [false, true] {
                    for allow in [false, true] {
                        let expected = (incoming, active_terms, auto_accept, allow) == (b, 0, true, true) && uses != 0;
                        assert_eq!(super::hosting::can_preempt_active_hosting(a, uses, active_terms, incoming, auto_accept, allow), expected);
                    }
                }
            }
        }
    }
}

#[test]
fn idle_linger_yields_to_auto_accept_device_only() {
    let a = id(1);
    let b = id(2);
    // An active session cannot use the idle-LINGER path.
    assert!(!can_yield_idle_hosting(a, 1, b, true));
    // Idle LINGER (uses == 0) does NOT yield to non-auto-accept devices.
    assert!(!can_yield_idle_hosting(a, 0, b, false));
    // Idle LINGER (uses == 0) yields immediately to another saved auto-accept device.
    assert!(can_yield_idle_hosting(a, 0, b, true));
    // Same device uses the normal re-entry arm rather than yielding.
    assert!(!can_yield_idle_hosting(a, 0, a, true));
}

/// Regression test: once A tells B it was deleted via `REFUSE_FORGOTTEN`
/// (e.g. A deleted B offline and B later dials A), A clears its `forgotten`
/// tombstone so B is no longer permanently blacklisted on the LAN.
#[test]
fn refuse_forgotten_clears_tombstone_for_lan_rediscovery() {
    let dir = temp_dir("refuse_forgotten_clears");
    let (a, b) = (dir.join("a"), dir.join("b"));
    for d in [&a, &b] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("settings.txt"), "public_relays=0\nlan_visible=1\n").unwrap();
    }
    let opts = |d: &std::path::Path| {
        let mut o = test_options();
        o.key = d.join("device.key");
        o.lan = false;
        o
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let na = rt.block_on(Node::start(opts(&a))).unwrap();
    let nb = rt.block_on(Node::start(opts(&b))).unwrap();
    let (ida, idb) = (na.sh.me, nb.sh.me);
    let ask = |n: &Node, req: &str| {
        let r = n.request(req);
        r.strip_prefix("ok\t").unwrap_or_else(|| panic!("{req}: {r}")).to_string()
    };

    // A remembers B, then deletes B while A cannot dial out (NO_DIAL).
    live::NO_DIAL.lock().unwrap().insert(ida);
    {
        let mut st = na.sh.st.lock().unwrap();
        st.store.add(idb).name = "B".into();
        st.store.forget(&idb);
        assert!(st.store.is_forgotten(&idb));
    }

    // B still thinks A is remembered and dials A directly on A's bound IPv4 socket.
    let a_sock = na.sh.ep().bound_sockets().into_iter().find(|s| s.is_ipv4()).unwrap();
    let a_local = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), a_sock.port());
    {
        let _g = rt.enter();
        let mut st = nb.sh.st.lock().unwrap();
        st.store.add(ida).addrs = vec![a_local];
        nb.sh.ensure(&mut st, ida);
    }

    // B receives REFUSE_FORGOTTEN -> drops A; A clears its `forgotten` tombstone right after answering.
    wait("B drops A after REFUSE_FORGOTTEN", &|| nb.sh.st.lock().unwrap().store.get(&ida).is_none());
    wait("A clears forgotten tombstone", &|| !na.sh.st.lock().unwrap().store.is_forgotten(&idb));

    // Now B is seen on A's LAN again (no connection code needed): A accepts B as a fresh untrusted LAN peer.
    {
        let _g = rt.enter();
        let b_sock = nb.sh.ep().bound_sockets().into_iter().find(|s| s.is_ipv4()).unwrap();
        let b_local = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), b_sock.port());
        {
            let mut st = na.sh.st.lock().unwrap();
            let p = st.peers.entry(idb).or_insert_with(Peer::new);
            p.lan = Some((b_local, Instant::now()));
            p.met = Some(Met::Lan);
        }
        {
            let mut st = nb.sh.st.lock().unwrap();
            let p = st.peers.entry(ida).or_insert_with(Peer::new);
            p.lan = Some((a_local, Instant::now()));
            p.met = Some(Met::Lan);
            nb.sh.ensure(&mut st, ida);
        }
    }
    wait("B reconnects on LAN without code", &|| {
        ask(&nb, "snapshot").lines().any(|l| l.starts_with(&format!("dev\t{ida}\t")) && l.contains("\tonline\t"))
    });

    live::NO_DIAL.lock().unwrap().remove(&ida);
    rt.block_on(async {
        na.goodbye(0).await;
        nb.goodbye(0).await;
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn public_relay_upgrade_triggers_after_3s_only_when_peer_has_self_hosted() {
    let s2 = Duration::from_secs(2);
    let s3 = Duration::from_secs(3);

    assert!(!should_upgrade_public_relay(PathKind::Public, false, s2, true, true));
    assert!(should_upgrade_public_relay(PathKind::Public, false, s3, true, true));

    assert!(!should_upgrade_public_relay(PathKind::Public, true, s3, true, true));
    assert!(!should_upgrade_public_relay(PathKind::Relay, false, s3, true, true));
    assert!(!should_upgrade_public_relay(PathKind::Public, false, s3, false, true));
    assert!(!should_upgrade_public_relay(PathKind::Public, false, s3, true, false));
}

#[test]
fn stale_quic_decoy_error_120_recovers_via_clear_ip_addrs_and_fallback() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let bind_local = |alpns: Vec<Vec<u8>>| async move {
            iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
                .alpns(alpns)
                .relay_mode(iroh::RelayMode::Disabled)
                .bind_addr("127.0.0.1:0")
                .unwrap()
                .bind()
                .await
                .unwrap()
        };
        // Simulates a Hysteria2 / HTTP/3 server listening on an expired IP:port.
        let decoy = bind_local(vec![b"h3".to_vec()]).await;
        let decoy_addr = decoy.bound_sockets()[0];
        let decoy_task = tokio::spawn({
            let decoy = decoy.clone();
            async move {
                while let Some(inc) = decoy.accept().await {
                    tokio::spawn(async move {
                        let _ = inc.await;
                    });
                }
            }
        });

        // Real target peer speaking `meet::ALPN`.
        let peer = bind_local(vec![meet::ALPN.to_vec()]).await;
        let peer_addr = peer.bound_sockets()[0];
        let peer_task = tokio::spawn({
            let peer = peer.clone();
            async move {
                if let Some(inc) = peer.accept().await {
                    let _ = inc.await;
                }
            }
        });

        let client = bind_local(vec![meet::ALPN.to_vec()]).await;

        // 1. Reproduce Issue #7 directly: hitting the decoy aborts with CRYPTO_ERROR(120).
        let raw = client
            .connect(net::dial_addr(peer.id(), &[decoy_addr], &[]), meet::ALPN)
            .await
            .unwrap_err();
        assert!(
            net::is_handshake_abort(&raw),
            "expected active handshake abort for error 120, got: {raw:#}"
        );
        assert!(
            format!("{raw:#}").contains("120"),
            "expected TLS alert 120 from h3 decoy, got: {raw:#}"
        );

        // 2. On the SAME client endpoint (which now caches `decoy_addr` inside
        // RemoteStateActor), connect_with_fallback clears inactive IP paths and
        // immediately recovers via the fallback path while flagging `poisoned_addrs`.
        let outcome = net::connect_with_fallback(
            &client,
            peer.id(),
            &[decoy_addr],
            &[],
            &[peer_addr],
            meet::ALPN,
            Duration::from_secs(5),
            || None,
        )
        .await;
        assert!(outcome.poisoned_addrs, "expected poisoned_addrs=true after decoy abort");
        match outcome.result {
            net::DialResult::Connected(conn) => {
                assert_eq!(conn.remote_id(), peer.id());
                conn.close(0u32.into(), b"done");
            }
            net::DialResult::Failed(e) => panic!("fallback dial should succeed, got error: {e:#}"),
            net::DialResult::TimedOut => panic!("fallback dial should succeed, timed out"),
        }

        // 3. When the fallback target itself also rejects ALPN, poisoned_addrs stays false.
        let decoy2 = bind_local(vec![b"h3".to_vec()]).await;
        let decoy2_addr = decoy2.bound_sockets()[0];
        let decoy2_task = tokio::spawn({
            let decoy2 = decoy2.clone();
            async move {
                if let Some(inc) = decoy2.accept().await {
                    let _ = inc.await;
                }
            }
        });
        let both_reject = net::connect_with_fallback(
            &client,
            decoy2.id(),
            &[decoy_addr],
            &[],
            &[decoy2_addr],
            meet::ALPN,
            Duration::from_secs(5),
            || None,
        )
        .await;
        assert!(!both_reject.poisoned_addrs, "must not blame cached addrs when fallback also rejects handshake");
        assert!(matches!(both_reject.result, net::DialResult::Failed(ref e) if net::is_handshake_abort(e)));

        client.close().await;
        peer.close().await;
        decoy.close().await;
        decoy2.close().await;
        peer_task.abort();
        decoy_task.abort();
        decoy2_task.abort();
    });
}

#[test]
fn headless_remember_popup_policy() {
    assert!(should_prompt_remember_popup(false, false, true));
    assert!(!should_prompt_remember_popup(true, false, true));
    assert!(!should_prompt_remember_popup(false, true, true));
    assert!(!should_prompt_remember_popup(false, false, false));
}

// Use the headless hosting slot so no native control bar or real desktop is opened.
#[cfg(target_os = "linux")]
#[test]
fn revoke_between_admission_and_registration_cuts_only_the_current_device() -> Result<()> {
    use super::hosting::can_register;
    let dir = temp_dir("revoke-before-track");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n")?;
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let node = rt.block_on(Node::start(opts))?;
    let peer = id(61);
    let other = id(62);
    {
        let _rt = rt.enter();
        for downgrade in [true, false] {
            let token = Arc::new(std::sync::atomic::AtomicBool::new(false));
            {
                let mut st = node.sh.st.lock().unwrap();
                st.store.add(peer).auto_accept = true;
                st.peers.entry(peer).or_insert_with(Peer::new).running = true;
                st.hosting = Some(Hosting {
                    id: peer, name: String::new(), uses: 1, idle_since: None, cut: token.clone(),
                });
                assert!(can_register(&st, peer, &token));
                assert!(!can_register(&st, other, &token));
            }
            node.sh.drop_guest(other, "unrelated")?;
            assert!(can_register(&node.sh.st.lock().unwrap(), peer, &token));
            if downgrade {
                node.set_auto(peer, false)?;
            } else {
                node.sh.drop_guest(peer, "kicked on relay")?;
            }
            let mut st = node.sh.st.lock().unwrap();
            assert!(!can_register(&st, peer, &token));
            assert_eq!(st.store.get(&peer).is_some(), downgrade);
            st.hosting = None;
        }
    }
    rt.block_on(node.stop());
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn allow_and_revoke_device_requests_mutate_store() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let dir = std::env::temp_dir().join(format!(
        "rc-allow-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("device.key");
    let mut opts = test_options();
    opts.key = key.clone();
    opts.lan = false;
    let node = rt.block_on(Node::start(opts)).unwrap();
    let peer = SecretKey::from_bytes(&[42u8; 32]).public();

    // Allowing self must fail.
    let self_id = node.sh.me;
    assert!(node.request(&format!("allow-device\t{self_id}\t\t")).starts_with("err\t"));

    // Allowing a controller sets auto_accept + tell and stores optional relay/addr hints.
    let ans = node.request(&format!(
        "allow-device\t{peer}\thttps://203.0.113.7:7843/\t192.168.1.99:5555"
    ));
    assert!(ans.starts_with("ok\t"), "unexpected answer: {ans}");
    let saved = Store::load(&store::devices_path(&key)).unwrap();
    let d = saved.get(&peer).expect("peer must be in devices.txt");
    assert!(d.auto_accept);
    assert!(d.tell);
    assert_eq!(d.relays.len(), 1);
    assert_eq!(d.addrs.len(), 1);

    // Revoking removes it (marks forgotten until peer learns).
    let rev = node.request(&format!("revoke-device\t{peer}"));
    assert!(rev.starts_with("ok\t"), "unexpected revoke answer: {rev}");
    let saved2 = Store::load(&store::devices_path(&key)).unwrap();
    assert!(saved2.get(&peer).is_none());
    assert!(saved2.is_forgotten(&peer));

    rt.block_on(node.stop());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn track_retries_after_failure_even_when_list_unchanged_and_watch_active() {
    let relay = vec!["https://203.0.113.7:7843/".parse::<RelayUrl>().unwrap()];
    let list = vec![1u32, 2u32];
    let mut tr = Track::new(None);
    assert!(tr.due(&list, None));
    assert!(tr.note(Ok(()), &relay, "guest list", &list));
    assert!(!tr.due(&list, None));

    // A transient failure while watch is active (refresh = None) must wait
    // during the retry backoff, then force a retry once retry_at elapses
    // even though `list` did not change since the earlier success.
    assert!(!tr.note(Err(anyhow!("temporary network drop")), &relay, "guest list", &list));
    assert!(!tr.due(&list, None));
    tr.retry_at = Some(Instant::now() - Duration::from_millis(1));
    assert!(tr.due(&list, None));

    // Once the retry succeeds, retry_at clears and unchanged list is no longer due.
    assert!(tr.note(Ok(()), &relay, "guest list", &list));
    assert!(!tr.due(&list, None));
}

#[test]
fn event_no_preserves_auto_accept_allow_but_removes_normal_listed_peer() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let dir = std::env::temp_dir().join(format!(
        "rc-event-no-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("device.key");
    let mut opts = test_options();
    opts.key = key.clone();
    opts.lan = false;
    let node = rt.block_on(Node::start(opts)).unwrap();
    let allowed_peer = SecretKey::from_bytes(&[43u8; 32]).public();
    let normal_peer = SecretKey::from_bytes(&[44u8; 32]).public();

    // Pre-authorized controller (`auto_accept = true`, `tell = true`).
    assert!(node.request(&format!("allow-device\t{allowed_peer}\t\t")).starts_with("ok\t"));
    // Normal remembered peer (`auto_accept = false`, `tell = true`).
    {
        let mut st = node.sh.st.lock().unwrap();
        let d = st.store.add(normal_peer);
        d.auto_accept = false;
        d.tell = true;
        node.sh.save(&mut st);
    }

    // Receiving EVENT_NO from both peers:
    // - `allowed_peer` must stay in devices.txt with `auto_accept = true` and `tell = false`.
    // - `normal_peer` must be removed as before.
    {
        let mut st = node.sh.st.lock().unwrap();
        node.sh.heard(&mut st, allowed_peer, meet::EVENT_NO);
        node.sh.heard(&mut st, normal_peer, meet::EVENT_NO);
    }

    let saved = Store::load(&store::devices_path(&key)).unwrap();
    let kept = saved.get(&allowed_peer).expect("auto_accept allow entry must be preserved on EVENT_NO");
    assert!(kept.auto_accept);
    assert!(!kept.tell, "tell should be cleared so host stops pushing EVENT_REMEMBER");
    assert!(saved.get(&normal_peer).is_none(), "normal non-auto_accept peer should still be removed on EVENT_NO");

    rt.block_on(node.stop());
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn agent_cli_v2_pooled_multistream_e2e() {
    use tokio::io::AsyncWriteExt;

    // A running app has its own process-wide session registry. Other Node tests
    // call goodbye(), which deliberately closes every tracked session in their process.
    const CHILD: &str = net::POOLED_CLI_TEST_CHILD;
    const COMPLETED: &str = "isolated pooled CLI assertions complete";
    if std::env::var_os(CHILD).as_deref() != Some(std::ffi::OsStr::new("1")) {
        let thread = std::thread::current();
        let test = thread.name().filter(|n| n.contains("::")).expect("fully qualified test name");
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .expect("start isolated CLI test");
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && stdout.contains(COMPLETED), "{stdout}\n{}", String::from_utf8_lossy(&child.stderr));
        return;
    }

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("rc-v2-e2e-{}-{nanos}", std::process::id()));
    let host_dir = root.join("host");
    let ctrl_dir = root.join("ctrl");
    for dir in [&host_dir, &ctrl_dir] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    }

    let make_opts = |dir: &Path| {
        let mut o = test_options();
        o.key = dir.join("device.key");
        o.lan = false;
        o
    };

    let host_node = rt.block_on(Node::start(make_opts(&host_dir))).unwrap();
    let ctrl_node = rt.block_on(Node::start(make_opts(&ctrl_dir))).unwrap();
    let host_id = host_node.sh.me;
    let ctrl_id = ctrl_node.sh.me;
    let bound = host_node.sh.ep().bound_sockets().into_iter().find(|a| a.is_ipv4()).expect("IPv4 test socket");
    let host_addr = std::net::SocketAddr::from(([127, 0, 0, 1], bound.port()));

    // Host pre-authorizes ctrl as "My PC"; ctrl records host's loopback socket addr.
    assert!(host_node.request(&format!("allow-device\t{ctrl_id}\t\t")).starts_with("ok"));
    assert!(ctrl_node.request(&format!("allow-device\t{host_id}\t\t{host_addr}")).starts_with("ok"));

    // Start local term-proxy on ctrl_node.
    let proxy_reply = ctrl_node.request("term-proxy");
    let rest = proxy_reply.strip_prefix("ok\t").expect("term-proxy ok").trim().to_string();
    let (proxy_addr, tok_hex) = rest.split_once('\t').unwrap();
    let token = term::decode_hex_32(tok_hex).unwrap();

    let run_via_proxy = |open: term::Open, script: Option<Vec<u8>>| {
        let proxy_addr = proxy_addr.to_string();
        rt.block_on(async move {
            let stream = tokio::net::TcpStream::connect(&proxy_addr).await.unwrap();
            let (mut r, mut w) = stream.into_split();
            w.write_all(&token).await.unwrap();
            w.write_all(host_id.as_bytes()).await.unwrap();
            term::write_frame_io(&mut w, term::OPEN, &open.encode()).await.unwrap();
            let (k, ready_payload) = term::read_frame_io(&mut r).await.unwrap().unwrap();
            assert_eq!(k, term::READY);
            assert_eq!(ready_payload, term::READY_V2);
            if let Some(bytes) = script {
                for chunk in bytes.chunks(64 * 1024) {
                    term::write_frame_io(&mut w, term::SCRIPT, chunk).await.unwrap();
                }
                term::write_frame_io(&mut w, term::SCRIPT_END, &[]).await.unwrap();
            }
            term::write_frame_io(&mut w, term::INPUT_END, &[]).await.unwrap();
            let mut out = Vec::new();
            let mut err = Vec::new();
            let mut timed_out = false;
            let exit_code = loop {
                let (k, p) = term::read_frame_io(&mut r).await.expect("read CLI response frame").unwrap_or_else(|| {
                    panic!("CLI stream closed before EXIT: stdout={:?}, stderr={:?}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err))
                });
                match k {
                    term::OUTPUT => out.extend_from_slice(&p),
                    term::STDERR => err.extend_from_slice(&p),
                    term::TIMEOUT => timed_out = true,
                    term::EXIT => break term::Fields::new(&p).u32().unwrap() as i32,
                    term::ERROR => panic!("CLI protocol ERROR: {}", String::from_utf8_lossy(&p)),
                    _ => {}
                }
            };
            (exit_code, timed_out, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
        })
    };

    // Cold dials for one peer coalesce. GC and renewal cannot retire a live stream or outbound file link.
    rt.block_on(async {
        use super::hosting::{dial_fresh, open_pooled_term_stream, term_lease};
        let sh = &ctrl_node.sh;
        let old_ep = sh.ep();
        // A transport-only loopback peer lets us close either stream without issuing any CLI work.
        let sink = Endpoint::builder(iroh::endpoint::presets::Minimal).relay_mode(iroh::RelayMode::Disabled)
            .clear_ip_transports().bind_addr("127.0.0.1:0").unwrap().alpns(vec![term::ALPN.to_vec()]).bind().await.unwrap();
        let id = sink.id();
        sh.st.lock().unwrap().store.add(id).addrs = sink.bound_sockets();
        let a = term_lease(sh, id);
        let b = term_lease(sh, id);
        let (s1, s2, incoming) = tokio::join!(open_pooled_term_stream(sh, id, &a), open_pooled_term_stream(sh, id, &b),
            async { sink.accept().await.unwrap().await.unwrap() });
        let (mut s1, mut s2) = (s1.unwrap(), s2.unwrap());
        assert_eq!(s1.0.stable_id(), s2.0.stable_id());
        s1.1.write_all(b"one").await.unwrap();
        s1.1.finish().unwrap();
        assert_eq!(incoming.accept_bi().await.unwrap().1.read_to_end(3).await.unwrap(), b"one");
        drop((s1, a));
        sh.reap_idle_terms(Instant::now() + Duration::from_secs(181));
        super::lifecycle::renew(sh, false).await.unwrap();
        assert!(!old_ep.is_closed() && s2.0.close_reason().is_none());
        s2.1.write_all(b"live").await.unwrap();
        s2.1.finish().unwrap();
        assert_eq!(incoming.accept_bi().await.unwrap().1.read_to_end(4).await.unwrap(), b"live");
        drop((s2, b));
        sh.reap_idle_terms(Instant::now());
        assert!(sh.term_pool.lock().unwrap().contains_key(&id));
        sh.reap_idle_terms(Instant::now() + Duration::from_secs(181));
        assert!(!sh.term_pool.lock().unwrap().contains_key(&id));
        sink.close().await;
        let file = dial_fresh(sh, host_id, rc_proto::files::FILES_ALPN).await.unwrap();
        super::lifecycle::renew(sh, false).await.unwrap();
        assert!(!old_ep.is_closed() && file.close_reason().is_none());
        file.close(0u32.into(), b"done");
        tokio::time::timeout(Duration::from_secs(3), async {
            while Arc::strong_count(&sh.outbound_files) != 1 { tokio::task::yield_now().await; }
        }).await.expect("outbound file lease released");
    });

    // 1. Fast cmd shell + establishes pooled QUIC connection.
    let mut o1 = term::Open::basic(term::What::Exec, "echo pooled-1-你好".into(), String::new());
    o1.shell = crate::term_proc::ShellKind::Cmd;
    let (ec1, to1, out1, _) = run_via_proxy(o1, None);
    assert_eq!(ec1, 0);
    assert!(!to1);
    assert!(out1.contains("pooled-1-你好"), "out1={out1:?}");

    let pooled_id_1 = rt.block_on(async {
        let entry = ctrl_node.sh.term_pool.lock().unwrap().get(&host_id).cloned()?;
        entry.conn.lock().await.as_ref().map(|c| {
            assert!(c.paths().iter().any(|p| p.is_selected() && matches!(p.remote_addr(), iroh::TransportAddr::Ip(a) if a.ip().is_loopback())),
                "expected loopback CLI path: {}", net::describe_paths(c));
            c.stable_id()
        })
    }).expect("connection must be pooled");

    // 2. --stdin >15KB PowerShell script with quotes, $vars, Chinese, and stderr.
    let mut o2 = term::Open::basic(term::What::Exec, String::new(), String::new());
    o2.flags = term::FLAG_SCRIPT_STDIN;
    let big_script = format!(
        "# {}\n$s = '单引号\"双引号\"$不展开-中文ok'\nWrite-Output $s\nWrite-Error 'err-ch'\nexit 0\n",
        "a".repeat(15_000)
    );
    let (ec2, to2, out2, err2) = run_via_proxy(o2, Some(big_script.into_bytes()));
    assert_eq!(ec2, 0);
    assert!(!to2);
    assert!(out2.contains("单引号\"双引号\"$不展开-中文ok"), "out2={out2:?}");
    assert!(err2.contains("err-ch"), "err2={err2:?}");

    // 3. Server-side timeout kills remote process tree and preserves partial stdout.
    let mut o3 = term::Open::basic(
        term::What::Exec,
        "Write-Output 'before-timeout'; [Console]::Out.Flush(); Start-Sleep -Seconds 15".into(),
        String::new(),
    );
    o3.timeout_ms = 1_500;
    let t3 = Instant::now();
    let (ec3, to3, out3, _) = run_via_proxy(o3, None);
    assert_eq!(ec3, term::EXIT_TIMEOUT);
    assert!(to3);
    assert!(out3.contains("before-timeout"), "out3={out3:?}");
    assert!(t3.elapsed() < Duration::from_secs(6));

    // 4. --detach returns pid + log immediately and survives stream close.
    let mut o4 = term::Open::basic(term::What::Exec, "echo bg-存活-ok".into(), String::new());
    o4.shell = crate::term_proc::ShellKind::Cmd;
    o4.flags = term::FLAG_DETACH;
    let (ec4, _, out4, _) = run_via_proxy(o4, None);
    assert_eq!(ec4, 0);
    let log_path = out4
        .lines()
        .find_map(|l| l.strip_prefix("log="))
        .expect("detached output has log=")
        .trim()
        .to_string();
    let mut bg_body = String::new();
    for _ in 0..30 {
        if let Ok(b) = std::fs::read(&log_path) {
            bg_body = String::from_utf8_lossy(&b).into_owned();
            if bg_body.contains("bg-存活-ok") {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(&log_path);
    assert!(bg_body.contains("bg-存活-ok"), "bg_body={bg_body:?}");

    // 5. GUI primitives over the EXACT SAME pooled QUIC connection (windows + shot PNG).
    let o5 = term::Open::basic(
        term::What::Gui,
        serde_json::to_string(&crate::agent_gui::GuiReq::Windows { filter: String::new(), wait_ms: 0 }).unwrap(),
        String::new(),
    );
    let (ec5, _, out5, _) = run_via_proxy(o5, None);
    assert_eq!(ec5, 0);
    let win_json: serde_json::Value = serde_json::from_str(&out5).expect("valid windows json");
    assert!(win_json.get("env").is_some());
    assert!(win_json.get("windows").is_some());

    // 6. Verify ALL 5 commands (Exec + Gui) reused the EXACT same pooled QUIC connection!
    let pooled_id_2 = rt.block_on(async {
        let entry = ctrl_node.sh.term_pool.lock().unwrap().get(&host_id).cloned()?;
        entry.conn.lock().await.as_ref().map(|c| c.stable_id())
    }).expect("connection must still be pooled");
    assert_eq!(pooled_id_1, pooled_id_2, "all streams must reuse the same QUIC connection");

    // 7. Verify structured agent-audit.jsonl was written on host.
    let audit_path = host_dir.join("agent-audit.jsonl");
    // EXIT can reach the client before the host appends the final audit record.
    wait("fifth host audit record", &|| {
        std::fs::read_to_string(&audit_path).is_ok_and(|s| {
            s.ends_with('\n') && s.lines().filter(|l| !l.trim().is_empty()).count() >= 5
        })
    });
    let audit_text = std::fs::read_to_string(&audit_path).expect("agent-audit.jsonl exists");
    let audit_lines: Vec<&str> = audit_text.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!(audit_lines.len() >= 5, "expected >=5 audit lines, got {}", audit_lines.len());
    let last: serde_json::Value = serde_json::from_str(audit_lines.last().unwrap()).unwrap();
    assert_eq!(last["what"], "Gui");

    rt.block_on(ctrl_node.stop());
    rt.block_on(host_node.stop());
    let _ = std::fs::remove_dir_all(&root);
    println!("{COMPLETED}");
}

#[test]
fn batch_enroll_one_way_cap_and_revoke_e2e() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let root = std::env::temp_dir().join(format!("rc-batch-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let ctrl_dir = root.join("ctrl");
    let host1_dir = root.join("host1");
    let host2_dir = root.join("host2");
    std::fs::create_dir_all(&ctrl_dir).unwrap();
    std::fs::create_dir_all(&host1_dir).unwrap();
    std::fs::create_dir_all(&host2_dir).unwrap();
    for dir in [&ctrl_dir, &host1_dir, &host2_dir] {
        std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    }

    let make_opts = |dir: &Path| {
        let mut o = test_options();
        o.key = dir.join("device.key");
        o.lan = false;
        o
    };

    let start_node = |dir: &Path| rt.block_on(net::ISOLATED_ENROLL_TEST_NODE.scope((), Node::start(make_opts(dir)))).unwrap();
    let bound_addr = |n: &Node| {
        let sockets = n.sh.ep().bound_sockets();
        assert_eq!(sockets.len(), 1, "enroll fixture needs exactly one bound socket: {sockets:?}");
        let a = sockets[0];
        assert_eq!(a.ip(), std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        assert_ne!(a.port(), 0, "fixture must use the OS-assigned port");
        a
    };
    let ctrl_node = start_node(&ctrl_dir);
    let host1_node = start_node(&host1_dir);
    let host2_node = start_node(&host2_dir);
    let ctrl_id = ctrl_node.sh.me;
    let host1_id = host1_node.sh.me;
    let host2_id = host2_node.sh.me;
    let ctrl_addr = bound_addr(&ctrl_node);
    let host1_addr = bound_addr(&host1_node);
    let host2_addr = bound_addr(&host2_node);
    assert!(ctrl_id != host1_id && ctrl_id != host2_id && host1_id != host2_id, "fixture identities must differ");
    assert!(ctrl_addr != host1_addr && ctrl_addr != host2_addr && host1_addr != host2_addr, "fixture listeners must differ");

    // Controller issues a max_devices=1 batch code while lobby_open == false.
    let reply = ctrl_node.request("batch-code\t24\t1");
    let bcode = reply.strip_prefix("ok\t").expect("batch-code ok").trim().to_string();
    let mut parsed = BatchCode::decode(&bcode).expect("valid rcb1 code");
    assert_eq!(parsed.controller, ctrl_id);

    // Pasting rcb1 into the regular paste box returns a guidance error without echoing rcb1.
    let paste_err = host1_node.request(&format!("paste\t{bcode}"));
    assert!(paste_err.starts_with("err\t"));
    assert!(!paste_err.contains("rcb1"));

    // Snapshot shows batch status without leaking the rcb1 code.
    let snap = ctrl_node.request("snapshot\t0");
    assert!(snap.contains("batch\t0\t1\t"), "snap={snap}");
    assert!(!snap.contains("rcb1"));

    // No path to the controller during deployment: never grant access as a side effect of queuing.
    parsed.addrs = vec![ctrl_addr];
    parsed.find = Find::Nowhere;
    let allow = format!("allow-batch\t{}", parsed.encode());
    live::NO_DIAL.lock().unwrap().insert(host1_id);
    assert_eq!(host1_node.request("ipc-version"), format!("ok\t{}", Node::LOCAL_IPC_VERSION));
    let legacy_error = host1_node.request(&format!("allow-device\t{ctrl_id}\t\t{ctrl_addr}\tunused"));
    assert!(legacy_error.starts_with("err"));
    assert!(host1_node.request(&allow).starts_with("ok"));
    {
        let st = host1_node.sh.st.lock().unwrap();
        assert!(st.store.get(&ctrl_id).is_none());
        assert_eq!(st.pending_enrolls.code(&ctrl_id).unwrap().addrs, vec![ctrl_addr]);
        let (actual, relays) = host1_node.sh.dial_plan(&st, &ctrl_id, 0);
        assert_eq!(actual, vec![ctrl_addr], "queued fixture must dial the controller's actual socket");
        assert!(relays.is_empty(), "enroll fixture must not depend on a relay");
    }
    rt.block_on(host1_node.stop());
    drop(host1_node);
    // Check the persisted target before resuming: the restarted peer is allowed
    // to finish enrollment immediately and clear the pending record.
    let persisted = crate::batch::PendingEnrolls::load(&crate::batch::pending_path(&host1_dir.join("device.key")));
    assert_eq!(persisted.code(&ctrl_id).expect("queued controller after stop").addrs, vec![ctrl_addr]);
    live::NO_DIAL.lock().unwrap().remove(&host1_id);
    let host1_node = start_node(&host1_dir);
    assert_eq!(host1_node.sh.me, host1_id, "pending enrollment must resume with the same device identity");
    let resumed_addr = bound_addr(&host1_node);
    assert!(resumed_addr != ctrl_addr && resumed_addr != host2_addr, "restarted listener must not shadow either peer");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let enrolled = {
            let st = ctrl_node.sh.st.lock().unwrap();
            st.store.get(&host1_id).cloned()
        };
        let pending_cleared = {
            let st = host1_node.sh.st.lock().unwrap();
            st.pending_enrolls.entries.is_empty()
        };
        if let Some(d) = enrolled
            && pending_cleared
        {
            assert!(!d.auto_accept, "batch enrollment must be strictly one-way (auto_accept=false)");
            break;
        }
        assert!(Instant::now() < deadline, "host1 did not complete batch enrollment in time");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!crate::batch::pending_path(&host1_dir.join("device.key")).exists());
    assert!(host1_node.sh.st.lock().unwrap().store.get(&ctrl_id).is_some_and(|d| d.auto_accept));
    assert!(ctrl_node.sh.st.lock().unwrap().batch.as_ref().is_some_and(|b| b.enrolled == vec![host1_id]));
    let online = |n: &Node, id| n.sh.st.lock().unwrap().peers.get(&id)
        .and_then(|p| p.conn.as_ref()).is_some_and(|c| c.close_reason().is_none());
    let deadline = Instant::now() + Duration::from_secs(8);
    while !online(&ctrl_node, host1_id) || !online(&host1_node, ctrl_id) {
        assert!(Instant::now() < deadline, "enrolled peers did not come online");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ctrl_node.request(&format!("admin-get-config\t{host1_id}")).starts_with("ok\nversion="));
    let reverse = host1_node.request(&format!("admin-get-config\t{ctrl_id}"));
    assert!(reverse.starts_with("err\t") && (reverse.contains("无权限") || reverse.contains("Unauthorized")));

    // Host 2 tries the same batch code after cap (1) is full -> REFUSE_BATCH_FULL & pending cleared.
    assert!(host2_node.request(&allow).starts_with("ok"));
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let refused_full = {
            let st = host2_node.sh.st.lock().unwrap();
            st.notice.as_ref().is_some_and(|(_, s)| s.contains(meet::refusal_text(meet::REFUSE_BATCH_FULL)))
                && st.pending_enrolls.entries.is_empty() && st.store.get(&ctrl_id).is_none()
        };
        if refused_full {
            break;
        }
        assert!(Instant::now() < deadline, "host2 was not refused with REFUSE_BATCH_FULL in time");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ctrl_node.sh.st.lock().unwrap().store.get(&host2_id).is_none());

    // A later explicit downgrade cancels a queued re-enrollment of an existing controller.
    live::NO_DIAL.lock().unwrap().insert(host1_id);
    assert!(host1_node.request(&allow).starts_with("ok"));
    assert!(host1_node.sh.st.lock().unwrap().pending_enrolls.code(&ctrl_id).is_some());
    assert!(host1_node.request(&format!("auto\t{ctrl_id}\t0")).starts_with("ok"));
    assert!(host1_node.sh.st.lock().unwrap().pending_enrolls.code(&ctrl_id).is_none());
    assert!(Store::load(&store::devices_path(&host1_dir.join("device.key"))).unwrap()
        .get(&ctrl_id).is_some_and(|d| !d.auto_accept));
    live::NO_DIAL.lock().unwrap().remove(&host1_id);

    // Revoking the active batch code keeps Host 1 in the controller's device list.
    assert!(ctrl_node.request("batch-revoke").starts_with("ok"));
    assert!(ctrl_node.sh.st.lock().unwrap().batch.is_none());
    assert!(!crate::batch::batch_path(&ctrl_dir.join("device.key")).exists());
    assert!(ctrl_node.sh.st.lock().unwrap().store.get(&host1_id).is_some_and(|d| !d.auto_accept));

    rt.block_on(host2_node.stop());
    rt.block_on(host1_node.stop());
    rt.block_on(ctrl_node.stop());
    let _ = std::fs::remove_dir_all(&root);
}
#[test]
fn terminal_and_admin_writes_require_current_owner_and_lock_policy() -> Result<()> {
    use super::hosting::{Access, check_access};
    let dir = temp_dir("terminal-permissions");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n")?;
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let node = rt.block_on(Node::start(opts))?;
    {
        let mut st = node.sh.st.lock().unwrap();
        let paired = id(93);
        let allowed = id(94);
        let removed = id(95);
        st.store.add(paired);
        st.store.add(allowed).auto_accept = true;
        st.store.add(removed).auto_accept = true;
        st.store.forget(&removed);
        st.handoff_host = Some((paired, String::new(), Instant::now() + Duration::from_secs(30)));
        for lock_control in [false, true] {
            st.settings.lock_control = lock_control;
            #[cfg(linux_desktop)]
            {
                assert_eq!(check_access(&st, &paired, Access::Desktop, || false), Ok(()));
                assert_eq!(check_access(&st, &allowed, Access::Desktop, || false), Ok(()));
                assert_eq!(check_access(&st, &removed, Access::Desktop, || false), Err(net::CLOSE_NOT_MET));
                assert_eq!(check_access(&st, &id(96), Access::Desktop, || false), Err(net::CLOSE_NOT_MET));
            }
            for access in [Access::Shell, Access::Command, Access::AdminWrite] {
                assert_eq!(check_access(&st, &paired, access, || true), Err(net::CLOSE_LOCKED));
                assert_eq!(check_access(&st, &removed, access, || true), Err(net::CLOSE_NOT_MET));
                assert_eq!(check_access(&st, &id(96), access, || true), Err(net::CLOSE_NOT_MET));
                assert_eq!(check_access(&st, &allowed, access, || false).is_ok(), lock_control);
                assert_eq!(check_access(&st, &allowed, access, || true), Ok(()));
                #[cfg(not(feature = "desktop"))]
                {
                    let headless = rt.block_on(super::hosting::unlock_check(&node.sh, access));
                    assert_eq!(check_access(&st, &allowed, access, headless), Ok(()));
                }
                st.store.get_mut(&allowed).unwrap().auto_accept = false;
                assert_eq!(check_access(&st, &allowed, access, || true), Err(net::CLOSE_LOCKED));
                st.store.get_mut(&allowed).unwrap().auto_accept = true;
            }
        }
    }
    rt.block_on(node.stop());
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn linux_ipc_stops_before_identity_reuse_and_preserves_replacements() -> Result<()> {
    use std::{io::{Read, Write}, net::Shutdown, os::unix::net::UnixStream};
    let dir = temp_dir("linux-ipc");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n")?;
    let path = dir.join("node.sock");
    let key = dir.join("device.key");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    for handoff in [false, true] {
        let mut opts = test_options();
        opts.key = key.clone();
        opts.lan = false;
        let node = rt.block_on(Node::start(opts))?;
        node.serve_local(crate::pipe::Listener::bind(path.clone())?)?;
        let mut client = UnixStream::connect(&path)?;
        client.set_read_timeout(Some(Duration::from_secs(2)))?;
        client.write_all(b"version")?;
        client.shutdown(Shutdown::Write)?;
        let mut reply = String::new();
        client.read_to_string(&mut reply)?;
        assert!(reply.starts_with("ok\n"));
        if handoff {
            rt.block_on(node.stop_for_handoff());
        } else {
            rt.block_on(node.stop());
        }
        assert!(!path.exists());
        let _lock = net::IdLock::acquire(&key, Duration::ZERO)?;
        let original = crate::pipe::Listener::bind(path.clone())?;
        std::fs::remove_file(&path)?;
        let replacement = crate::pipe::Listener::bind(path.clone())?;
        drop(original);
        assert!(UnixStream::connect(&path).is_ok());
        drop(replacement);
        assert!(!path.exists());
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
