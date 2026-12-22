use super::*;
use super::lifecycle::renew;
use super::state::lobby_closed;

/// Devices whose own calls never get through (`peer_loop`).
pub static NO_DIAL: std::sync::Mutex<BTreeSet<EndpointId>> = std::sync::Mutex::new(BTreeSet::new());

/// Only B can reach A (A's calls never get through, as from behind a
/// proxy): A still shows B online, over B's connection, until B goes.
#[test]
fn one_way_reach_shows_on_both_sides() {
    let dir = std::env::temp_dir().join(format!("rc-oneway-{}", std::process::id()));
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
    NO_DIAL.lock().unwrap().insert(na.sh.me);
    let ask = |n: &Node, req: &str| {
        let r = n.request(req);
        r.strip_prefix("ok\t").unwrap_or_else(|| panic!("{req}: {r}")).to_string()
    };
    let online = |n: &Node, id: EndpointId| {
        ask(n, "snapshot").lines().any(|l| l.starts_with(&format!("dev\t{id}\t")) && l.contains("\tonline\t"))
    };
    let wait = |what: &str, ok: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    wait("a code with addresses", &|| ConnCode::find(&ask(&na, "code")).is_some_and(|(c, _)| !c.addrs.is_empty()));
    let code = ask(&na, "code");
    ask(&nb, &format!("paste\t{code}"));
    let (ida, idb) = (na.sh.me, nb.sh.me);
    wait("B sees A online", &|| online(&nb, ida));
    wait("A sees B online over B's connection", &|| online(&na, idb));
    // Past A's failed calls (CONNECT_WAIT): they leave the card alone.
    std::thread::sleep(CONNECT_WAIT + Duration::from_secs(1));
    assert!(online(&na, idb), "A's failed call took B's card offline");
    rt.block_on(nb.goodbye(0));
    wait("A sees B gone", &|| !online(&na, idb));
    NO_DIAL.lock().unwrap().remove(&ida);
    rt.block_on(na.goodbye(0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Over the internet: a stranger with a connection code meets the code's
/// owner through the owner's relay (the code without addresses, so only
/// that relay can carry the first packets), and does not make that relay
/// its home. `own`: the stranger's own relay, if it has one (an address
/// nothing answers at does). RC_TEST_RELAY is a relay (its address) that
/// the key in RC_TEST_OWNER_KEY owns. Run with `--ignored`.
fn stranger_meets_through_the_owners_relay(name: &str, own: Option<&str>) {
    let relay = std::env::var("RC_TEST_RELAY").expect("RC_TEST_RELAY");
    let owner = std::env::var("RC_TEST_OWNER_KEY").expect("RC_TEST_OWNER_KEY");
    let dir = std::env::temp_dir().join(format!("rc-{name}-{}", std::process::id()));
    let (a, b) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::copy(&owner, a.join("device.key")).unwrap();
    std::fs::write(a.join("settings.txt"), format!("relay={relay}\npublic_relays=1\n")).unwrap();
    let b_own = own.map(|u| format!("relay={u}\n")).unwrap_or_default();
    std::fs::write(b.join("settings.txt"), format!("{b_own}public_relays=1\n")).unwrap();
    let opts = |d: &std::path::Path| {
        let mut o = test_options();
        o.key = d.join("device.key");
        o.lan = false;
        o
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let na = rt.block_on(Node::start(opts(&a))).unwrap();
    let nb = rt.block_on(Node::start(opts(&b))).unwrap();
    let ask = |n: &Node, req: &str| {
        let r = n.request(req);
        r.strip_prefix("ok\t").unwrap_or_else(|| panic!("{req}: {r}")).to_string()
    };
    let t = Instant::now();
    while !ask(&na, "snapshot").contains("\thome\n") {
        assert!(t.elapsed() < Duration::from_secs(20), "own relay not reached");
        std::thread::sleep(Duration::from_millis(200));
    }
    let (c, _) = ConnCode::find(&ask(&na, "code")).unwrap();
    assert_eq!(c.device, na.sh.me, "the code names its owner");
    let Find::Relay(at) = &c.find else { panic!("{:?}", c.find) };
    let theirs = at.clone();
    let code = ConnCode { addrs: Vec::new(), ..c }.encode();
    ask(&nb, &format!("paste\t{code}"));
    let online = |n: &Node, id: EndpointId, what: &str| {
        let t = Instant::now();
        loop {
            let s = ask(n, "snapshot");
            let row = s.lines().find(|l| l.starts_with(&format!("dev\t{id}\t")));
            if let Some(r) = row.filter(|r| r.contains("\tonline\t")) {
                println!("{what}: {r}");
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(30), "{what}: not reached:\n{s}");
            std::thread::sleep(Duration::from_millis(300));
        }
    };
    online(&nb, na.sh.me, "the stranger sees the owner");
    online(&na, nb.sh.me, "the owner sees the stranger");
    let home = net::home_relay(&nb.sh.ep());
    println!("the stranger's home relay: {home:?}");
    assert!(home.is_none_or(|h| !theirs.contains(&h)), "the owner's relay became the stranger's home");
    let told = na.sh.st.lock().unwrap().peers[&nb.sh.me].home.clone();
    assert!(!told.iter().any(|h| theirs.contains(h)), "the stranger says it is at the owner's relay: {told:?}");
    rt.block_on(async {
        na.goodbye(0).await;
        nb.goodbye(0).await;
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore]
fn a_stranger_meets_through_the_owners_relay() {
    stranger_meets_through_the_owners_relay("invite", None);
}

#[test]
#[ignore]
fn a_stranger_with_an_own_relay_meets_through_the_owners_relay() {
    stranger_meets_through_the_owners_relay("invite-own", Some("https://127.0.0.1:9/"));
}

/// Over the internet: the owner's relay forwards for a stranger met with
/// a code, and stops once the owner forgets it (its lobby closed). The
/// owner: RC_TEST_OWNER_KEY at the relay RC_TEST_RELAY, or a new key that
/// claims RC_TEST_RELAY_CODE (`ctl relay-add <relay>` on an owner). Run
/// with `--ignored`.
#[test]
#[ignore]
fn the_relay_stops_forwarding_for_a_forgotten_stranger() {
    let dir = std::env::temp_dir().join(format!("rc-guests-{}", std::process::id()));
    let (a, b, probe) = (dir.join("a"), dir.join("b"), dir.join("probe"));
    for d in [&a, &b, &probe] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    }
    let owner = std::env::var("RC_TEST_OWNER_KEY").ok();
    if let Some(k) = &owner {
        std::fs::copy(k, a.join("device.key")).unwrap();
        let relay = std::env::var("RC_TEST_RELAY").expect("RC_TEST_RELAY");
        std::fs::write(a.join("settings.txt"), format!("relay={relay}\npublic_relays=0\nlan_visible=0\n")).unwrap();
    }
    let opts = |d: &std::path::Path| {
        let mut o = test_options();
        o.key = d.join("device.key");
        o.lan = false;
        o
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let ask = |n: &Node, req: &str| {
        let r = n.request(req);
        r.strip_prefix("ok\t").unwrap_or_else(|| panic!("{req}: {r}")).to_string()
    };
    let wait = |what: &str, ok: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(30), "not in 30 s: {what}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    let na = rt.block_on(Node::start(opts(&a))).unwrap();
    if owner.is_none() {
        let code = std::env::var("RC_TEST_RELAY_CODE").expect("RC_TEST_RELAY_CODE or RC_TEST_OWNER_KEY");
        ask(&na, &format!("relay-claim\t{code}"));
    }
    wait("the owner at its relay", &|| {
        let s = ask(&na, "snapshot");
        println!("{}", s.lines().filter(|l| l.starts_with("relay")).collect::<Vec<_>>().join(" | "));
        s.contains("\thome\n")
    });
    let (c, _) = ConnCode::find(&ask(&na, "code")).unwrap();
    let Find::Relay(relay) = c.find.clone() else { panic!("{:?}", c.find) };
    let ida = na.sh.me;
    let nb = rt.block_on(Node::start(opts(&b))).unwrap();
    ask(&nb, &format!("paste\t{}", ConnCode { addrs: Vec::new(), ..c }.encode()));
    let online = |n: &Node, id: EndpointId| {
        ask(n, "snapshot").lines().any(|l| l.starts_with(&format!("dev\t{id}\t")) && l.contains("\tonline\t"))
    };
    wait("the stranger meets the owner", &|| online(&nb, ida));
    rt.block_on(nb.goodbye(0));
    // A fresh endpoint with the stranger's key (and like it, no relay of
    // its own) knows no address of the owner: only the relay can carry
    // the handshake. A folder of its own each time: the key stays marked
    // online until its node is dropped.
    let forwards = |name: &str| {
        let d = probe.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::copy(b.join("device.key"), d.join("device.key")).unwrap();
        std::fs::copy(probe.join("settings.txt"), d.join("settings.txt")).unwrap();
        let n = rt.block_on(Node::start(opts(&d))).unwrap();
        let target = net::dial_addr(ida, &[], &relay);
        let ep = n.sh.ep();
        let r = rt.block_on(async move { tokio::time::timeout(CONNECT_WAIT, ep.connect(target, meet::ALPN)).await });
        let ok = matches!(r, Ok(Ok(_)));
        println!("relay-only dial: {}", match r {
            Ok(Ok(c)) => format!("connected via {:?}", net::selected_path_kind_rtt(&c).0),
            Ok(Err(e)) => format!("{e:#}"),
            Err(_) => "timed out".into(),
        });
        rt.block_on(n.goodbye(0));
        ok
    };
    assert!(forwards("before"), "the relay should forward for a guest");
    lobby_closed(&mut na.sh.st.lock().unwrap());
    na.sh.changed();
    std::thread::sleep(Duration::from_secs(5));
    assert!(!forwards("after"), "the relay still forwards for a forgotten stranger");
    println!("owner key (remove from the relay's owners.txt): {ida}");
    rt.block_on(na.goodbye(0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// On this computer, no relay: B meets A with A's code, then A forgets
/// B in `forget`. Both drop the other's card for good: B must not keep
/// showing A online over the meet connection it opened itself.
/// `one_way`: A's own calls never get through. Returns how long B took
/// to drop A.
fn meet_then_forget(name: &str, one_way: bool, forget: impl Fn(&Node, EndpointId)) -> Duration {
    let dir = std::env::temp_dir().join(format!("rc-{name}-{}", std::process::id()));
    let (a, b) = (dir.join("a"), dir.join("b"));
    for d in [&a, &b] {
        std::fs::create_dir_all(d).unwrap();
        // Not visible on the LAN: on one computer the LAN rule would let B back in.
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
    if one_way {
        NO_DIAL.lock().unwrap().insert(na.sh.me);
    }
    let ask = |n: &Node, req: &str| {
        let r = n.request(req);
        r.strip_prefix("ok\t").unwrap_or_else(|| panic!("{req}: {r}")).to_string()
    };
    let row = |n: &Node, id: EndpointId| {
        ask(n, "snapshot").lines().find(|l| l.starts_with(&format!("dev\t{id}\t"))).map(str::to_string)
    };
    let wait = |what: &str, ok: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    wait("a code with addresses", &|| ConnCode::find(&ask(&na, "code")).is_some_and(|(c, _)| !c.addrs.is_empty()));
    let code = ask(&na, "code");
    ask(&nb, &format!("paste\t{code}"));
    let (ida, idb) = (na.sh.me, nb.sh.me);
    wait("B sees A online", &|| row(&nb, ida).is_some_and(|r| r.contains("\tonline\t")));
    wait("A sees B online", &|| row(&na, idb).is_some_and(|r| r.contains("\tonline\t")));
    forget(&na, idb);
    let t = Instant::now();
    let gone = na.sh.is_stopped();
    wait("A drops B", &|| gone || row(&na, idb).is_none());
    wait("B drops A", &|| row(&nb, ida).is_none());
    let took = t.elapsed();
    std::thread::sleep(Duration::from_secs(3));
    assert!((gone || row(&na, idb).is_none()) && row(&nb, ida).is_none(), "a card came back");
    NO_DIAL.lock().unwrap().remove(&ida);
    rt.block_on(async {
        na.goodbye(0).await;
        nb.goodbye(0).await;
    });
    let _ = std::fs::remove_dir_all(&dir);
    took
}

/// As when A's lobby closes in service mode.
#[test]
fn a_forgotten_stranger_drops_the_card() {
    meet_then_forget("forget", false, |n, _| lobby_closed(&mut n.sh.st.lock().unwrap()));
}

/// A closes its lobby (no service): B drops the card at once, not when
/// its calls stop getting through.
#[test]
fn a_stranger_that_goes_away_drops_the_card() {
    let took = meet_then_forget("leave", false, |n, _| n.sh.rt.block_on(n.stop()));
    assert!(took < Duration::from_secs(2), "the other side took {took:?}");
}

/// IPv6 came or went on A (`v6_loop`): with a new endpoint, both sides
/// show each other again, and B did not take it for A going away.
#[test]
fn a_new_endpoint_keeps_the_cards() {
    let dir = std::env::temp_dir().join(format!("rc-renew-{}", std::process::id()));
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
    let ask = |n: &Node, req: &str| {
        let r = n.request(req);
        r.strip_prefix("ok\t").unwrap_or_else(|| panic!("{req}: {r}")).to_string()
    };
    let online = |n: &Node, id: EndpointId| {
        ask(n, "snapshot").lines().any(|l| l.starts_with(&format!("dev\t{id}\t")) && l.contains("\tonline\t"))
    };
    let wait = |what: &str, ok: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(200));
        }
        t.elapsed()
    };
    wait("a code with addresses", &|| ConnCode::find(&ask(&na, "code")).is_some_and(|(c, _)| !c.addrs.is_empty()));
    ask(&nb, &format!("paste\t{}", ask(&na, "code")));
    let (ida, idb) = (na.sh.me, nb.sh.me);
    wait("B sees A", &|| online(&nb, ida));
    wait("A sees B", &|| online(&na, idb));
    let before = na.sh.ep();
    let detoured = na.sh.detoured.load(std::sync::atomic::Ordering::SeqCst);
    rt.block_on(renew(&na.sh, detoured)).unwrap();
    // A fresh endpoint may bind exactly the same UDP port.
    assert!(before.is_closed() && !na.sh.ep().is_closed(), "endpoint was not replaced");
    let took = wait("A sees B again", &|| online(&na, idb));
    wait("B sees A again", &|| online(&nb, ida));
    println!("back after {took:?}");
    rt.block_on(async {
        na.goodbye(0).await;
        nb.goodbye(0).await;
    });
    let _ = std::fs::remove_dir_all(&dir);
}

fn delete(n: &Node, id: EndpointId) {
    let r = n.request(&format!("remove\t{id}"));
    assert!(r.starts_with("ok"), "{r}");
}

/// The delete button: it takes effect at once, so the other side
/// drops the card within a moment.
#[test]
fn deleting_a_stranger_deletes_on_both_sides() {
    let took = meet_then_forget("delete", false, delete);
    assert!(took < Duration::from_secs(2), "the other side took {took:?}");
}

/// The same when only the other side's connection holds (A's calls
/// don't get through): A closes it, B calls again and is refused.
#[test]
fn deleting_over_the_other_sides_connection() {
    let took = meet_then_forget("delete1", true, delete);
    assert!(took < Duration::from_secs(4), "the other side took {took:?}");
}

/// On this computer, no relay: B meets A with A's code and asks to
/// remember each other. A refuses, B asks again, A agrees: both list the
/// other. Then B asks a new stranger C, which goes away without an
/// answer. `one_way`: A's own calls never get through, so A's answers
/// reach B only in welcomes.
fn remembering_takes_both_sides(name: &str, one_way: bool) {
    let dir = std::env::temp_dir().join(format!("rc-{name}-{}", std::process::id()));
    let (a, b, c) = (dir.join("a"), dir.join("b"), dir.join("c"));
    for d in [&a, &b, &c] {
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
    let nc = rt.block_on(Node::start(opts(&c))).unwrap();
    let (ida, idb, idc) = (na.sh.me, nb.sh.me, nc.sh.me);
    if one_way {
        NO_DIAL.lock().unwrap().insert(ida);
    }
    let ask = |n: &Node, req: &str| {
        let r = n.request(req);
        r.strip_prefix("ok\t").unwrap_or_else(|| panic!("{req}: {r}")).to_string()
    };
    // (listed, ask) of `id`'s row on `n`.
    let row = |n: &Node, id: EndpointId| {
        let s = ask(n, "snapshot");
        let l = s.lines().find(|l| l.starts_with(&format!("dev\t{id}\t")))?.to_string();
        let f: Vec<&str> = l.split('\t').collect();
        Some((f[2] == "1", f[10].to_string()))
    };
    let notice = |n: &Node| ask(n, "snapshot").lines().find_map(|l| l.strip_prefix("notice\t").map(str::to_string)).unwrap_or_default();
    let wait = |what: &str, ok: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(30), "{what}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    let is = |n: &Node, id: EndpointId, listed: bool, a: &str| row(n, id) == Some((listed, a.to_string()));
    wait("a code with addresses", &|| ConnCode::find(&ask(&na, "code")).is_some_and(|(c, _)| !c.addrs.is_empty()));
    ask(&nb, &format!("paste\t{}", ask(&na, "code")));
    wait("B meets A", &|| is(&nb, ida, false, "-"));
    wait("A meets B", &|| is(&na, idb, false, "-"));

    assert_eq!(ask(&nb, &format!("remember\t{ida}")), "");
    assert!(is(&nb, ida, false, "out"));
    wait("A is asked", &|| is(&na, idb, false, "in"));
    ask(&na, &format!("refuse\t{idb}"));
    wait("B hears no", &|| is(&nb, ida, false, "-") && (notice(&nb).contains("没有同意") || notice(&nb).contains("declined")));
    assert!(is(&na, idb, false, "-"));

    ask(&nb, &format!("remember\t{ida}"));
    wait("A is asked again", &|| is(&na, idb, false, "in"));
    ask(&na, &format!("agree\t{idb}"));
    assert!(is(&na, idb, true, "-"), "A lists B at once");
    wait("B lists A", &|| is(&nb, ida, true, "-") && (notice(&nb).contains("同意了") || notice(&nb).contains("agreed")));
    std::thread::sleep(Duration::from_secs(3));
    assert!(is(&na, idb, true, "-") && is(&nb, ida, true, "-"), "a side changed its mind");
    assert!(!na.sh.st.lock().unwrap().store.get(&idb).unwrap().auto_accept, "trusted, not 我的电脑");

    wait("a code from C", &|| ConnCode::find(&ask(&nc, "code")).is_some_and(|(c, _)| !c.addrs.is_empty()));
    ask(&nb, &format!("paste\t{}", ask(&nc, "code")));
    wait("B meets C", &|| is(&nb, idc, false, "-"));
    ask(&nb, &format!("remember\t{idc}"));
    wait("C is asked", &|| is(&nc, idb, false, "in"));
    rt.block_on(nc.stop());
    wait("B hears nothing back", &|| notice(&nb).contains("没有回应") || notice(&nb).contains("did not respond"));
    assert!(row(&nb, idc).is_none_or(|(l, a)| !l && a == "-"));

    NO_DIAL.lock().unwrap().remove(&ida);
    rt.block_on(async {
        na.goodbye(0).await;
        nb.goodbye(0).await;
        nc.goodbye(0).await;
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn remembering_asks_the_other_side() {
    remembering_takes_both_sides("remember", false);
}

#[test]
fn remembering_over_the_other_sides_connection() {
    remembering_takes_both_sides("remember1", true);
}

/// Both click 记住 at the same moment: they remember each other.
#[test]
fn both_asking_remember_each_other() {
    let dir = std::env::temp_dir().join(format!("rc-both-{}", std::process::id()));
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
    let listed = |n: &Node, id: EndpointId| n.sh.st.lock().unwrap().store.get(&id).is_some();
    let online = |n: &Node, id: EndpointId| {
        ask(n, "snapshot").lines().any(|l| l.starts_with(&format!("dev\t{id}\t")) && l.contains("\tonline\t"))
    };
    let wait = |what: &str, ok: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    wait("a code with addresses", &|| ConnCode::find(&ask(&na, "code")).is_some_and(|(c, _)| !c.addrs.is_empty()));
    ask(&nb, &format!("paste\t{}", ask(&na, "code")));
    wait("B sees A", &|| online(&nb, ida));
    wait("A sees B", &|| online(&na, idb));
    ask(&na, &format!("remember\t{idb}"));
    ask(&nb, &format!("remember\t{ida}"));
    wait("both remember", &|| listed(&na, idb) && listed(&nb, ida));
    std::thread::sleep(Duration::from_secs(3));
    assert!(listed(&na, idb) && listed(&nb, ida));
    rt.block_on(async {
        na.goodbye(0).await;
        nb.goodbye(0).await;
    });
    let _ = std::fs::remove_dir_all(&dir);
}
