use super::*;
use rc_node::peer_book::{KEEP_OPEN, KeeperState, keep_wanted, keeper_state, relay_switch};

/// No own relay connected for this long: the public relays help (if allowed).
const FALLBACK_AFTER: Duration = Duration::from_secs(10);
/// How often each own relay is asked for its round trip (`fallback_loop`),
/// and how long it has to answer.
const RELAY_PROBE_EVERY: Duration = Duration::from_secs(5);
const HEALTHY_PROBE_EVERY: Duration = Duration::from_secs(30);
const RELAY_PROBE_WAIT: Duration = Duration::from_secs(3);
/// How often `keep_loop` looks at the devices.
const KEEP_EVERY: Duration = Duration::from_secs(5);

/// Every own relay gets the guest list (`guests_loop`), and the endpoint is
/// at all of them.
pub(super) fn relays_of(s: &Settings, active: &BTreeMap<String, RelayUrl>) -> net::Relays {
    net::Relays {
        own: own_map(&s.relays, active).unwrap_or_default(),
        public: s.public_relays,
        keep: true,
        ..Default::default()
    }
}

/// The relays in the endpoint's map for `r` (public fallback aside).
pub(super) fn map_urls(r: &net::Relays) -> Vec<RelayUrl> {
    if !r.own.is_empty() {
        r.own.clone()
    } else if r.public {
        net::public_relays()
    } else {
        Vec::new()
    }
}

impl Shared {
    /// The devices this computer lets use its own relay (`target-plan` 5.2):
    /// the device list (我的电脑 or 信任设备), and the devices met with a
    /// connection code while the lobby is open and the software is not going
    /// away (temporary: forgotten when the window closes).
    pub(super) fn guests(&self, st: &St) -> Vec<Guest> {
        let mut m: BTreeMap<EndpointId, Guest> = st
            .store
            .listed()
            .map(|d| (d.id, Guest::new(d.id, d.name.clone(), if d.auto_accept { GuestKind::Mine } else { GuestKind::Trusted }).with_phone(d.phone).with_form(d.form)))
            .collect();
        if self.lobby_open(st) && !self.is_stopped() && !self.leaving.load(std::sync::atomic::Ordering::SeqCst) {
            for (id, p) in &st.peers {
                if p.met == Some(Met::Code) {
                    m.entry(*id).or_insert_with(|| Guest::new(*id, p.name.clone(), GuestKind::Temp).with_phone(p.phone).with_form(p.form));
                }
            }
        }
        m.into_values().collect()
    }

    /// The connection codes not used yet, for the own relays (none while
    /// the lobby is closed or the software is going away).
    fn invites(&self, st: &St) -> Vec<Invite> {
        if !self.lobby_open(st) || self.is_stopped() || self.leaving.load(std::sync::atomic::Ordering::SeqCst) {
            return Vec::new();
        }
        st.codes.iter().filter(|c| c.by.is_none() && !c.expired()).map(|c| Invite { token: c.token, expires: c.expires }).collect()
    }

    /// Replaces this computer's invites on `relay` (its addresses).
    pub(super) async fn send_invites(&self, relay: &[RelayUrl], invites: &[Invite]) -> Result<()> {
        let _one = self.sending_guests.lock().await;
        rc_relay::client::set_invites(relay, &self.secret, &rc_relay::tls::ca(), invites).await.map_err(relay_error)?;
        log!("connection codes on {}: {} not used yet", relay[0], invites.len());
        Ok(())
    }

    /// Removes `id` from the device list or active temporary peers and tells
    /// it to forget this computer too.
    pub(super) fn drop_guest(self: &Arc<Self>, id: EndpointId, why: &str) -> Result<bool> {
        let mut st = self.st.lock().unwrap();
        let cancelled = self.clear_pending(&mut st, &id)?;
        let deleted = if st.store.forget(&id) {
            log!("{why}: deleted {} from the device list", id.fmt_short());
            true
        } else if let Some(name) = st.peers.get(&id).filter(|p| p.met == Some(Met::Code)).map(|p| p.name.clone()) {
            // Kept as deleted until it knows, like a device of the list.
            st.store.add(id).name = name;
            st.store.forget(&id);
            log!("{why}: deleted {} (met with a code)", id.fmt_short());
            true
        } else {
            false
        };
        if deleted {
            self.save(&mut st);
            if let Some(p) = st.peers.get_mut(&id) {
                p.wan_hints = None;
                p.met = None;
                p.token = None;
                p.invite = None;
                p.ask = Ask::None;
                p.say_no = false;
                // A connection it opened: closed now, so it calls again, is
                // refused and drops its card. Over this computer's own
                // connection the woken task tells it instead.
                if let Some(c) = p.conn.take_if(|c| c.side().is_server()) {
                    c.close(0u32.into(), b"forgotten");
                    p.status = Status::Offline;
                    p.since = None;
                }
            }
            self.ensure(&mut st, id);
        }
        if deleted { self.revoke_file_offers(&mut st, id); }
        // Local removal, explicit revocation and relay removal all come here.
        // Even an unsaved temporary peer may still be in its approved session.
        self.disconnect_hosted_device(st, id);
        Ok(deleted || cancelled)
    }

    /// Replaces this computer's guest list on `relay` (its addresses),
    /// returning any guest IDs the relay kicked and asked this computer to drop.
    /// The error is the relay's own (a `Refusal`, see `relay_error`).
    pub(super) async fn send_guests(&self, relay: &[RelayUrl], guests: &[Guest]) -> Result<Vec<EndpointId>> {
        let _one = self.sending_guests.lock().await;
        let dropped = rc_relay::client::set_guests(relay, &self.secret, &rc_relay::tls::ca(), guests).await?;
        log!("guest list on {}: {} device(s)", relay[0], guests.len());
        Ok(dropped)
    }

    /// Pushes the current connection codes to every own relay in parallel on
    /// the background runtime, without blocking `issue_code` or letting one
    /// unreachable relay stall the others. `guests_loop` still retries if any
    /// push fails.
    pub(super) fn send_invites_now(self: &Arc<Self>) {
        let (groups, list) = {
            let st = self.st.lock().unwrap();
            (st.settings.relays.clone(), self.invites(&st))
        };
        for g in groups {
            let sh = self.clone();
            let list = list.clone();
            self.rt.spawn(async move {
                let r = tokio::time::timeout(Duration::from_secs(3), sh.send_invites(&g, &list)).await;
                if let Err(e) = r.unwrap_or_else(|_| Err(anyhow!("no answer within 3 s"))) {
                    log!("connection codes on {}: {e:#}", g[0]);
                }
            });
        }
    }

    /// Brings the token of `owner`'s connection code to the owner's relay,
    /// so the relay lets the two reach each other (see the module comment).
    /// Done once the relay answers; tried again with the next dial if not.
    pub(super) async fn bring_code(&self, owner: EndpointId, relay: &[RelayUrl], token: [u8; 8], round: u32) {
        let ca = rc_relay::tls::ca();
        let name = self.st.lock().unwrap().settings.shown_name();
        let meet = rc_relay::client::meet(relay, &self.secret, &name, &ca, owner, token);
        let r = tokio::time::timeout(Duration::from_secs(5), meet).await.unwrap_or_else(|_| Err(anyhow!("no answer within 5 s")));
        let done = match r {
            Ok(()) => {
                log!("brought the connection code of {} to its relay {}", owner.fmt_short(), relay[0]);
                true
            }
            // The issuer uploads asynchronously. UnknownInvite can race that
            // upload, unlike a definitive refusal; retry with the next dial.
            Err(e) if matches!(e.downcast_ref::<Refusal>(), Some(r) if !matches!(r, Refusal::UnknownInvite)) => {
                log!("the connection code of {} at its relay {}: {e:#}", owner.fmt_short(), relay[0]);
                true
            }
            Err(e) => {
                if round <= 1 {
                    log!("the connection code of {} at its relay {}: {e:#}", owner.fmt_short(), relay[0]);
                }
                false
            }
        };
        if done && let Some(p) = self.st.lock().unwrap().peers.get_mut(&owner)
            && p.token == Some(token) && p.invite.as_deref() == Some(relay)
        {
            p.invite = None;
        }
    }

    /// Meet and both code formats advertise the current home first. A removed
    /// relay can still be reported by iroh while its removal is in flight.
    pub(super) fn home_list(&self, st: &St) -> Vec<RelayUrl> {
        advertised_relays(&st.settings, &st.relay_active, net::home_relay(&self.ep()))
    }

    pub(super) async fn sync_relays(&self) {
        let mut applied = self.applied_relays.lock().await;
        self.apply_relays(&mut applied).await;
    }

    pub(super) async fn apply_relays(&self, applied: &mut Vec<RelayUrl>) {
        if self.is_stopped() {
            return;
        }
        let (settings, fallback) = {
            let st = self.st.lock().unwrap();
            (relays_of(&st.settings, &st.relay_active), st.fallback)
        };
        let mut desired = map_urls(&settings);
        if fallback && settings.public && !settings.own.is_empty() {
            desired.extend(net::public_relays());
        }
        if desired == *applied {
            return;
        }
        let ep = self.ep();
        for u in applied.iter().filter(|u| !desired.contains(u)) {
            ep.remove_relay(u).await;
        }
        for u in desired.iter().filter(|u| !applied.contains(u)) {
            let c = RelayConfig::from(u.clone());
            let c = if settings.own.contains(u) { c.keep_connected() } else { c };
            ep.insert_relay(u.clone(), Arc::new(c)).await;
        }
        log!("relays now: {}", url_list(&desired));
        *applied = desired;
        wake_all(self);
    }
}

fn advertised_relays(s: &Settings, active: &BTreeMap<String, RelayUrl>, home: Option<RelayUrl>) -> Vec<RelayUrl> {
    let mut urls: Vec<_> = home.into_iter().filter(|h| {
        if net::public_index(h).is_some() { s.public_relays } else { s.relays.iter().any(|g| g.contains(h)) }
    }).collect();
    // One active candidate per group before secondary URLs: codes only fit eight.
    for u in own_map(&s.relays, active).unwrap_or_default().iter().chain(s.relays.iter().flatten()) {
        if (s.public_relays || net::public_index(u).is_none()) && !urls.contains(u) {
            urls.push(u.clone());
        }
    }
    urls
}

/// Whether `u` is an address of the relay at `urls`: the same certificate pin.
pub(super) fn same_relay(u: &RelayUrl, urls: &[RelayUrl]) -> bool {
    rc_relay::tls::pin_of(u).is_some_and(|p| urls.iter().any(|v| rc_relay::tls::pin_of(v) == Some(p)))
}

/// What a failed call to the own relay means to the user.
pub(super) fn relay_error(e: anyhow::Error) -> anyhow::Error {
    match e.downcast_ref::<Refusal>() {
        Some(Refusal::UnknownKey) => anyhow!("{}", crate::i18n::tr(
            "这个中转码已经在中转上删掉了，请向中转的管理者要一个新的",
            "This relay code was deleted on the relay; ask the relay admin for a new one",
        )),
        Some(Refusal::NotOwner) => anyhow!("{}", crate::i18n::tr(
            "这台电脑已经被移出这台中转，请重新贴一次中转码",
            "This computer was removed from this relay; please paste a relay code again",
        )),
        Some(Refusal::Clock) => anyhow!("{}", crate::i18n::tr(
            "这台电脑的时间和中转相差太多，请先校准时间",
            "This computer's clock differs too much from the relay; please sync your clock",
        )),
        Some(r) => {
            if crate::i18n::is_en() {
                anyhow!("Relay refused ({})", r.word())
            } else {
                anyhow!("中转拒绝了（{}）", r.word())
            }
        }
        None => {
            let prefix = crate::i18n::tr("连不上中转：", "Cannot reach relay: ");
            anyhow!("{prefix}{e:#}")
        }
    }
}

/// One list `guests_loop` keeps on one relay.
pub(super) struct Track<T> {
    sent: Option<T>,
    synced_at: Option<Instant>,
    pub(super) retry_at: Option<Instant>,
    last_error: String,
}

impl<T: Clone + PartialEq> Track<T> {
    pub(super) fn new(sent: Option<T>) -> Self {
        Track { sent, synced_at: None, retry_at: None, last_error: String::new() }
    }

    /// Whether `list` should go out now (`refresh` also re-syncs periodically
    /// when unchanged so relay-side kicks reach this computer).
    pub(super) fn due(&self, list: &T, refresh: Option<Duration>) -> bool {
        if let Some(at) = self.retry_at {
            return Instant::now() >= at;
        }
        self.sent.as_ref() != Some(list)
            || refresh.is_some_and(|every| self.synced_at.is_none_or(|at| at.elapsed() >= every))
    }

    /// Takes the outcome of sending `list`; true if it went through.
    pub(super) fn note(&mut self, r: Result<()>, relay: &[RelayUrl], what: &str, list: &T) -> bool {
        const RETRY: Duration = Duration::from_secs(30);
        match r {
            Ok(()) => {
                self.sent = Some(list.clone());
                self.synced_at = Some(Instant::now());
                self.retry_at = None;
                self.last_error.clear();
                true
            }
            Err(e) => {
                let e = format!("{e:#}");
                if e != self.last_error {
                    log!("{what} on {}: {e}; trying again every {} s", relay[0], RETRY.as_secs());
                    self.last_error = e;
                }
                self.retry_at = Some(Instant::now() + RETRY);
                false
            }
        }
    }
}

/// What `guests_loop` told one own relay.
struct RelayTrack {
    guests: Track<Vec<Guest>>,
    invites: Track<Vec<Invite>>,
}

/// Keeps this computer's guest list and connection codes on every own
/// relay: each whole list goes out at start (the codes only once there are
/// any), as soon as it changes, and when the relay's watch (`watch_relay`)
/// asks, which it does at once when a guest is kicked there: the answer
/// names the kicked guests, they are dropped here and the shorter list goes
/// to every relay. A relay too old for a watch gets the list every
/// `GUEST_SYNC_EVERY` instead. Again 30 s after a failure.
pub(super) async fn guests_loop(sh: Arc<Shared>) {
    /// Looked at again this long after the last change at the latest.
    const EVERY: Duration = Duration::from_secs(2);
    let mut tracked: BTreeMap<Vec<RelayUrl>, RelayTrack> = BTreeMap::new();
    let mut watches: BTreeMap<Vec<RelayUrl>, tokio::task::JoinHandle<()>> = BTreeMap::new();
    loop {
        if sh.is_stopped() || sh.leaving.load(std::sync::atomic::Ordering::SeqCst) {
            for (_, w) in watches {
                w.abort();
            }
            return;
        }
        let (relays, mut guests, invites) = {
            let st = sh.st.lock().unwrap();
            if st.settings.relays.is_empty() {
                // No lists to publish. Still reconcile previously tracked relays below.
                (Vec::new(), Vec::new(), Vec::new())
            } else {
                (st.settings.relays.clone(), sh.guests(&st), sh.invites(&st))
            }
        };
        let removed: Vec<Vec<RelayUrl>> = tracked.keys().filter(|r| !relays.contains(r)).cloned().collect();
        for old in removed {
            // The same relay at other addresses (`choose_relay`) gets the
            // lists below: empty ones first would cut its guests off meanwhile.
            let moved = relays.iter().any(|g| old.iter().any(|u| same_relay(u, g)));
            if !moved {
                let _ = tokio::time::timeout(Duration::from_secs(2), sh.send_guests(&old, &[])).await;
                if tracked[&old].invites.sent.as_ref().is_none_or(|i| !i.is_empty()) {
                    let _ = tokio::time::timeout(Duration::from_secs(2), sh.send_invites(&old, &[])).await;
                }
            }
            tracked.remove(&old);
            sh.st.lock().unwrap().relay_ok.remove(&old[0].to_string());
        }
        watches.retain(|r, w| {
            let keep = relays.contains(r);
            if !keep {
                w.abort();
                sh.watching.lock().unwrap().remove(r);
            }
            keep
        });
        for relay in &relays {
            watches.entry(relay.clone()).or_insert_with(|| tokio::spawn(watch_relay(sh.clone(), relay.clone())));
        }
        for relay in &relays {
            let RelayTrack { guests: g, invites: i } = tracked.entry(relay.clone()).or_insert_with(|| RelayTrack { guests: Track::new(None), invites: Track::new(Some(Vec::new())) });
            let asked = sh.resync.lock().unwrap().remove(relay);
            let refresh = (!sh.watching.lock().unwrap().contains(relay)).then_some(GUEST_SYNC_EVERY);
            if asked || g.due(&guests, refresh) {
                let r = sh.send_guests(relay, &guests).await;
                let dropped = r.as_ref().ok().cloned().unwrap_or_default();
                let ok = g.note(r.map(|_| ()).map_err(relay_error), relay, "guest list", &guests);
                if sh.st.lock().unwrap().relay_ok.insert(relay[0].to_string(), ok) != Some(false) && !ok {
                    sh.fallback_wake.notify_one();
                }
                if !dropped.is_empty() {
                    let mut changed = false;
                    for id in dropped {
                        match sh.drop_guest(id, "kicked on relay") {
                            Ok(v) => changed |= v,
                            Err(e) => log!("persist relay removal: {e:#}"),
                        }
                    }
                    // The relays before this one in the list get the shorter list too.
                    sh.guests_wake.notify_one();
                    if changed {
                        guests = {
                            let st = sh.st.lock().unwrap();
                            sh.guests(&st)
                        };
                        let r2 = sh.send_guests(relay, &guests).await;
                        let ok2 = g.note(r2.map(|_| ()).map_err(relay_error), relay, "guest list", &guests);
                        if sh.st.lock().unwrap().relay_ok.insert(relay[0].to_string(), ok2) != Some(false) && !ok2 {
                            sh.fallback_wake.notify_one();
                        }
                    }
                }
                sh.changed();
            }
            if i.due(&invites, None) {
                i.note(sh.send_invites(relay, &invites).await, relay, "connection codes", &invites);
            }
        }
        let _ = tokio::time::timeout(EVERY, sh.guests_wake.notified()).await;
    }
}

/// Without a watch, how often the guest list goes to a relay to hear of kicks.
const GUEST_SYNC_EVERY: Duration = Duration::from_secs(15);

/// Keeps this computer's watch open on one own relay (see `rc_relay::api`):
/// each `sync` from it has `guests_loop` send the guest list now. Opened
/// again a second after it ends (the first `sync` of the new one covers what
/// came in between), more slowly while opening keeps failing; on a relay too
/// old for it, tried again every 10 minutes.
async fn watch_relay(sh: Arc<Shared>, relay: Vec<RelayUrl>) {
    const NO_WATCH_RETRY: Duration = Duration::from_secs(600);
    let mut wait = Duration::from_secs(1);
    let mut last_err = String::new();
    loop {
        if sh.is_stopped() {
            return;
        }
        let open = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sync = {
            let (sh, relay, open) = (sh.clone(), relay.clone(), open.clone());
            move || {
                open.store(true, std::sync::atomic::Ordering::SeqCst);
                sh.watching.lock().unwrap().insert(relay.clone());
                sh.resync.lock().unwrap().insert(relay.clone());
                sh.guests_wake.notify_one();
            }
        };
        let r = rc_relay::client::watch(&relay, &sh.secret, &rc_relay::tls::ca(), sync).await;
        sh.watching.lock().unwrap().remove(&relay);
        if open.load(std::sync::atomic::Ordering::SeqCst) {
            wait = Duration::from_secs(1);
        }
        match r {
            Err(e) if e.downcast_ref::<rc_relay::client::NoWatch>().is_some() => {
                if last_err != "no watch" {
                    log!("{}: {e}; sending the guest list every {} s", relay[0], GUEST_SYNC_EVERY.as_secs());
                    last_err = "no watch".into();
                }
                tokio::time::sleep(NO_WATCH_RETRY).await;
                continue;
            }
            Err(e) => {
                let e = format!("{:#}", relay_error(e));
                if e != last_err {
                    log!("watch on {}: {e}; opening it again", relay[0]);
                    last_err = e;
                }
            }
            Ok(()) => {}
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(30));
    }
}

/// Race complete paths, not just /ping: a fast reverse proxy may reject /relay.
/// Keep the relay client's existing IPv6 head start and address ordering.
async fn probe_group(urls: &[RelayUrl], wait: Duration, known: Option<&RelayUrl>) -> Option<(RelayUrl, Duration)> {
    if let Some(known) = known {
        let ca = rc_relay::tls::ca();
        let ping = rc_relay::client::ping_rtt_url(urls, &ca, wait);
        let (winner, rtt) = tokio::time::timeout(wait, ping).await.ok()?.ok()?;
        if &winner == known { return Some((winner, rtt)); }
        // Address changed: race complete paths before publishing the new winner.
    }
    let probe = rc_relay::client::race(urls, |url| async move {
        let urls = std::slice::from_ref(&url);
        let rtt = rc_relay::client::ping_rtt(urls, &rc_relay::tls::ca(), wait).await?;
        #[cfg(feature = "desktop")]
        rc_node::doctor::probe_ws_upgrade(urls, rc_relay::tls::ca()).await
            .map_err(|e| anyhow!("relay upgrade: {e:?}"))?;
        Ok(Ok(rtt))
    });
    let (url, rtt) = tokio::time::timeout(wait, probe).await.ok()?.ok()?;
    Some((url, rtt.ok()?))
}

#[cfg(all(test, feature = "desktop"))]
#[tokio::test]
async fn ping_only_proxy_does_not_count_as_a_working_relay() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url: RelayUrl = format!("http://{}/", listener.local_addr().unwrap()).parse().unwrap();
    let server = tokio::spawn(async move {
        for expected in ["/ping", "/ping", "/relay"] {
            let (socket, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(socket);
            let mut line = String::new();
            io.read_line(&mut line).await.unwrap();
            assert!(line.starts_with(&format!("GET {expected} ")), "{line}");
            loop {
                line.clear();
                assert!(io.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" { break; }
            }
            io.get_mut().write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await.unwrap();
        }
    });
    assert!(probe_group(&[url], RELAY_PROBE_WAIT, None).await.is_none());
    tokio::time::timeout(RELAY_PROBE_WAIT, server).await.unwrap().unwrap();
}

#[cfg(all(test, feature = "desktop"))]
#[tokio::test]
async fn healthy_group_reuses_the_socket_and_skips_repeated_ws_upgrades() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url: RelayUrl = format!("http://{}", listener.local_addr().unwrap()).parse().unwrap();
    let server = tokio::spawn(async move {
        let mut io = BufReader::new(listener.accept().await.unwrap().0);
        for _ in 0..4 {
            let mut line = String::new();
            io.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("GET /ping "), "{line}");
            loop {
                line.clear();
                assert!(io.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" { break; }
            }
            io.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await.unwrap();
        }
    });
    for _ in 0..2 {
        let (winner, _) = probe_group(std::slice::from_ref(&url), RELAY_PROBE_WAIT, Some(&url)).await.unwrap();
        assert_eq!(winner, url);
    }
    tokio::time::timeout(RELAY_PROBE_WAIT, server).await.unwrap().unwrap();
}

#[cfg(test)]
#[test]
fn advertised_home_survives_the_code_limit_and_respects_public_policy() {
    let all: Vec<RelayUrl> = (1..=9).map(|n| format!("https://127.0.0.1:77{n:02}/").parse().unwrap()).collect();
    let mut s = Settings { relays: all.chunks(3).map(|g| g.to_vec()).collect(), public_relays: true, ..Default::default() };
    let active = BTreeMap::from([(all[3].to_string(), all[5].clone())]);
    let urls = advertised_relays(&s, &active, Some(all[8].clone()));
    assert_eq!(urls[0], all[8]);
    assert_eq!(urls[2], all[5]);
    assert_eq!(urls.len(), 9);
    let code = ConnCode { device: SecretKey::generate().public(), token: [0; 8], find: Find::Relay(urls), addrs: vec![] };
    let Find::Relay(decoded) = ConnCode::decode(&code.encode()).unwrap().find else { panic!("relay code expected") };
    assert_eq!(decoded.len(), 8);
    assert_eq!(decoded[0], all[8]);
    let public = net::public_relays()[0].clone();
    assert_eq!(advertised_relays(&s, &active, Some(public.clone()))[0], public);
    s.public_relays = false;
    assert!(!advertised_relays(&s, &active, Some(public.clone())).contains(&public));
    s.relays.clear();
    assert!(advertised_relays(&s, &active, Some(public)).is_empty());
    assert!(advertised_relays(&s, &active, Some(all[8].clone())).is_empty());
}

/// The endpoint stays at every own relay. Every `RELAY_PROBE_EVERY` each one
/// is asked for its round trip (shown in the lobby; the primary one not
/// answering is shown as such, with the relay carrying the data meanwhile).
/// When none answers for `FALLBACK_AFTER`, the public relays help (if
/// allowed), so devices still meet and find a direct way; video stays off
/// them as always. They leave again once an own relay answers.
pub(super) async fn fallback_loop(sh: Arc<Shared>) {
    const FAIL_RESYNC_COOLDOWN: Duration = Duration::from_secs(15);
    let mut down_since: Option<Instant> = None;
    let mut last_groups = Vec::new();
    let mut verified = BTreeMap::<String, RelayUrl>::new();
    let mut pending_switch: BTreeMap<String, RelayUrl> = BTreeMap::new();
    let mut last_fail_resync: BTreeMap<String, Instant> = BTreeMap::new();
    loop {
        if sh.is_stopped() {
            return;
        }
        let (groups, cur_active, prev_up) = {
            let st = sh.st.lock().unwrap();
            (st.settings.relays.clone(), st.relay_active.clone(), st.relay_up.clone())
        };
        if last_groups != groups {
            down_since = None;
            pending_switch.clear();
            verified.clear();
            last_groups.clone_from(&groups);
        }
        if groups.is_empty() {
            tokio::select! {
                _ = tokio::time::sleep(RELAY_PROBE_EVERY) => {}
                _ = sh.fallback_wake.notified() => {}
            }
            continue;
        }
        let mut probes = tokio::task::JoinSet::new();
        for g in groups.iter().cloned() {
            let key = g[0].to_string();
            let cur = rc_node::peer_book::active_url(&g, &cur_active).unwrap_or_else(|| g[0].clone());
            let was_up = prev_up.get(&key).copied().flatten().is_some();
            let known = verified.get(&key).cloned();
            probes.spawn(async move {
                let res = probe_group(&g, RELAY_PROBE_WAIT, known.as_ref()).await;
                let switch = if let Some((winner, _)) = &res && *winner != cur {
                    let cur_dead = !was_up
                        || probe_group(std::slice::from_ref(&cur), Duration::from_secs(2), None).await.is_none();
                    Some((cur, winner.clone(), cur_dead))
                } else {
                    None
                };
                (key, res, switch)
            });
        }
        let mut seen = BTreeMap::new();
        let mut switches = Vec::new();
        while let Some(r) = probes.join_next().await {
            let (k, result, sw) = r.expect("relay group task failed");
            let v = result.map(|(url, d)| {
                verified.insert(k.clone(), url);
                d.as_millis().clamp(1, u32::MAX as u128) as u32
            });
            if v.is_none() { verified.remove(&k); }
            if let Some((cur, winner)) = relay_switch(&mut pending_switch, &k, sw) {
                switches.push((k.clone(), cur, winner));
            }
            seen.insert(k, v);
        }
        pending_switch.retain(|k, _| seen.contains_key(k));
        let any_up = seen.values().any(Option::is_some);
        let mut resync_relays: Vec<Vec<RelayUrl>> = Vec::new();
        let (map_changed, healthy) = {
            let mut st = sh.st.lock().unwrap();
            // An old probe must not publish health, change addresses, or override policy.
            if st.settings.relays != groups || st.relay_active != cur_active {
                pending_switch.clear();
                verified.clear();
                continue;
            }
            let was: Vec<bool> = st.relay_up.values().map(Option::is_some).collect();
            let primary = rc_node::peer_book::primary_of(&st.settings.relays, st.settings.primary).map(|g| g[0].to_string());
            if let Some(p) = &primary
                && st.relay_up.get(p).is_some_and(Option::is_some) != seen.get(p).is_some_and(Option::is_some)
            {
                let up = seen.get(p).is_some_and(Option::is_some);
                log!("the primary relay {p} {}", if up { "answers again" } else { "does not answer: connections take the best other relay" });
            }
            let now = Instant::now();
            for g in &st.settings.relays {
                let key = g[0].to_string();
                let now_up = seen.get(&key).is_some_and(Option::is_some);
                let was_up = st.relay_up.get(&key).is_some_and(Option::is_some);
                let guest_failed = st.relay_ok.get(&key) == Some(&false);
                if !guest_failed {
                    last_fail_resync.remove(&key);
                }
                if now_up && !was_up {
                    last_fail_resync.remove(&key);
                    resync_relays.push(g.clone());
                } else if now_up
                    && guest_failed
                    && last_fail_resync.get(&key).is_none_or(|t| now.saturating_duration_since(*t) >= FAIL_RESYNC_COOLDOWN)
                {
                    last_fail_resync.insert(key, now);
                    resync_relays.push(g.clone());
                }
            }
            last_fail_resync.retain(|k, _| seen.contains_key(k));
            st.relay_up = seen;
            let mut changed = !switches.is_empty();
            for (key, cur, winner) in switches {
                log!("relay {key}: switching endpoint address {cur} -> {winner}");
                st.relay_active.insert(key, winner);
            }
            let fallback = if any_up || !st.settings.public_relays {
                down_since = None;
                false
            } else {
                st.fallback || down_since.get_or_insert(now).elapsed() >= FALLBACK_AFTER
            };
            if st.fallback != fallback {
                log!("public relay fallback: {fallback}");
                st.fallback = fallback;
                changed = true;
            }
            if changed || was != st.relay_up.values().map(Option::is_some).collect::<Vec<_>>() {
                sh.changed();
            }
            let healthy = !changed && pending_switch.is_empty() && st.relay_up.iter().all(|(key, up)|
                up.is_some() && st.relay_ok.get(key) != Some(&false));
            (changed, healthy)
        };
        if !resync_relays.is_empty() {
            let mut resync = sh.resync.lock().unwrap();
            for g in resync_relays {
                resync.insert(g);
            }
            drop(resync);
            sh.guests_wake.notify_one();
        }
        if map_changed {
            sh.sync_relays().await;
        }
        tokio::select! {
            _ = tokio::time::sleep(if healthy { HEALTHY_PROBE_EVERY } else { RELAY_PROBE_EVERY }) => {}
            _ = sh.fallback_wake.notified() => verified.clear(),
        }
    }
}


/// Every device task says hello again (the home relay changed) or, if it is
/// waiting to retry, tries now.
pub(super) fn wake_all(sh: &Shared) {
    for p in sh.st.lock().unwrap().peers.values() {
        p.wake.notify_one();
    }
}

/// `p`'s self-hosted relay (its home as last heard), if it is at one.
pub(super) fn their_relay(p: &Peer, d: Option<&store::Device>) -> Option<Vec<RelayUrl>> {
    let home = if p.home.is_empty() { d.map(|d| d.relays.clone()).unwrap_or_default() } else { p.home.clone() };
    let own: Vec<RelayUrl> = home.into_iter().filter(|u| net::public_index(u).is_none()).collect();
    (!own.is_empty()).then_some(own)
}

/// Without an own relay in use (none, or none answers), this computer is
/// reachable only at public relays, which carry no video. So while a device
/// at a self-hosted relay is online, this computer stays at that relay too
/// (`target-plan` 5.2), without making it its home or telling others of it:
/// the relay only forwards between the two.
///
/// iroh keeps a relay that is not its home only while it sends through it,
/// so a meet connection with a path through the relay holds it there (each
/// path is pinged every few seconds). The device's own connection usually
/// has one; when it has none (the relay restarted, or the device moved to
/// another relay), a keeper opens one: a second meet connection that says no
/// hello. Tried again later and later while it does not get through.
pub(super) async fn keep_loop(sh: Arc<Shared>) {
    loop {
        tokio::time::sleep(KEEP_EVERY).await;
        if sh.is_stopped() {
            return;
        }
        let ep = sh.ep();
        let mut dial = Vec::new();
        {
            let mut guard = sh.st.lock().unwrap();
            let St { settings, store, peers, .. } = &mut *guard;
            let at_own = net::home_relay(&ep).is_some_and(|h| rc_node::peer_book::group_of(&settings.relays, &h).is_some());
            for (id, p) in peers.iter_mut() {
                let main = p.conn.as_ref().filter(|c| c.close_reason().is_none());
                let want = main.filter(|_| !at_own).and_then(|c| {
                    let saved = store.get(id);
                    if saved.is_none() && p.met != Some(Met::Code) {
                        return None;
                    }
                    their_relay(p, saved).filter(|r| {
                        keep_wanted(net::through_relay(c, r), p.since.map(|t| t.elapsed()))
                    })
                });
                if let (Some(r), Some(k)) = (&want, &mut p.keeper)
                    && k.relay == *r
                {
                    match keeper_state(k.conn.close_reason().is_none(), net::through_relay(&k.conn, r), k.since.elapsed()) {
                        KeeperState::Holds => {
                            if !k.held {
                                k.held = true;
                                p.keep_wait = KEEP_WAIT;
                                log!("staying at the relay of {} ({}) over a second connection", id.fmt_short(), r[0]);
                            }
                            continue;
                        }
                        KeeperState::Opening => continue,
                        KeeperState::Failed => {}
                    }
                }
                if let Some(k) = p.keeper.take() {
                    k.conn.close(0u32.into(), b"bye");
                    match &want {
                        Some(_) if k.held => log!("the second connection to {} lost its path through {}", id.fmt_short(), k.relay[0]),
                        Some(_) => log!("the second connection to {} got no path through {} within {} s", id.fmt_short(), k.relay[0], KEEP_OPEN.as_secs()),
                        None => {}
                    }
                }
                if let Some(r) = want
                    && p.keep_after.is_none_or(|t| Instant::now() >= t)
                {
                    p.keep_after = Some(Instant::now() + p.keep_wait);
                    p.keep_wait = rc_node::peer_book::keep_wait(p.keep_wait);
                    dial.push((*id, r));
                }
            }
        }
        for (id, relay) in dial {
            tokio::spawn(keep_dial(sh.clone(), ep.clone(), id, relay));
        }
    }
}

/// Opens a keeper to `id` over `relay` (see `keep_loop`).
async fn keep_dial(sh: Arc<Shared>, ep: Endpoint, id: EndpointId, relay: Vec<RelayUrl>) {
    let target = net::dial_addr(id, &[], &relay);
    let r = tokio::time::timeout(CONNECT_WAIT, ep.connect(target, meet::ALPN)).await;
    let mut st = sh.st.lock().unwrap();
    match r {
        Ok(Ok(conn)) => match st.peers.get_mut(&id) {
            Some(p) if p.keeper.is_none() => p.keeper = Some(Keeper { conn, relay, since: Instant::now(), held: false }),
            _ => conn.close(0u32.into(), b"bye"),
        },
        Ok(Err(e)) => log!("second connection to {} over {}: {e:#}", id.fmt_short(), relay[0]),
        Err(_) => log!("second connection to {} over {}: no answer within {} s", id.fmt_short(), relay[0], CONNECT_WAIT.as_secs()),
    }
}
