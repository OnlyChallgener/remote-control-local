use super::*;
use super::session::run_connected;

/// The session's own key and its device proof (see `ident`).
fn session_key(a: &ViewArgs) -> Result<(SecretKey, String)> {
    let mut lines = std::io::stdin().lines();
    if a.private_display {
        let grant = lines.next().transpose()?.ok_or_else(|| anyhow!("missing private display grant"))?;
        if grant.parse::<EndpointId>().is_err() { bail!("invalid private display grant"); }
        *local().child_grant.lock().unwrap() = Some(grant);
    }
    if a.proof_stdin {
        let mut next = || lines.next().transpose().ok().flatten().unwrap_or_default();
        let (hex, proof) = (next(), next());
        let bytes: Vec<u8> = (0..hex.trim().len() / 2)
            .filter_map(|i| u8::from_str_radix(hex.trim().get(i * 2..i * 2 + 2)?, 16).ok())
            .collect();
        let arr: [u8; 32] = bytes.try_into().map_err(|_| anyhow!("--proof-stdin: bad session key"))?;
        return Ok((SecretKey::from_bytes(&arr), proof.trim().to_string()));
    }
    let device = net::load_key(&a.key.clone().unwrap_or_else(net::default_key_path))?;
    let session = SecretKey::generate();
    let proof = crate::ident::issue(&device, session.public());
    Ok((session, proof))
}

/// Parsed `"ok\t{addrs}\t{via}\t{own}\t{public}[\t{name}]"` reply from the local node's `dial` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DialPlan {
    pub(crate) addrs: Vec<SocketAddr>,
    pub(crate) via: Vec<RelayUrl>,
    pub(crate) own: Vec<RelayUrl>,
    pub(crate) public: bool,
}

impl DialPlan {
    pub(crate) fn from_node(body: &str) -> Result<Self> {
        let mut fields = body.splitn(5, '\t');
        let addrs = fields.next().ok_or_else(|| anyhow!("missing addresses"))?.split(',').filter(|s| !s.is_empty())
            .map(str::parse).collect::<Result<_, _>>()?;
        let via = fields.next().ok_or_else(|| anyhow!("missing relay routes"))?.split(',').filter(|s| !s.is_empty())
            .map(str::parse).collect::<Result<_, _>>()?;
        let own = fields.next().ok_or_else(|| anyhow!("missing own relays"))?.split(',').filter(|s| !s.is_empty())
            .map(str::parse).collect::<Result<_, _>>()?;
        let public = match fields.next() { Some("1") => true, Some("0") => false, _ => bail!("invalid public relay policy") };
        Ok(Self { addrs, via, own, public })
    }

    pub(crate) fn policy(&self) -> net::Relays {
        net::Relays { own: self.own.clone(), theirs: self.via.iter().filter(|u| net::public_index(u).is_none()).cloned().collect(),
            public: self.public, keep: false, token: None }
    }

    pub(crate) fn cacheable(&self) -> bool {
        if self.via.is_empty() { return !self.public; }
        let offers_public = self.via.iter().any(|u| net::public_index(u).is_some());
        !offers_public || (self.public && net::public_relays().iter().all(|u| self.via.iter().any(|v| rc_net::select::same_relay(v, u))))
    }
}

pub(crate) fn primary_snapshot(key: &std::path::Path) -> Result<Vec<RelayUrl>> {
    let settings = crate::store::Settings::load_read_only(&crate::store::settings_path(key))?;
    Ok(if settings.primary { settings.relays.into_iter().next().unwrap_or_default() } else { Vec::new() })
}

pub(super) fn parse_dial_reply(reply: &str) -> Option<DialPlan> {
    DialPlan::from_node(reply.strip_prefix("ok\t")?).ok()
}

/// How this window reaches the host, on either 线路.
pub(super) struct Link {
    id: EndpointId,
    secret: Option<SecretKey>,
    primary: Vec<RelayUrl>,
    #[cfg(windows)]
    source: Option<crate::lobby::ViewerSource>,
    #[cfg(windows)]
    confirmed: bool,
    relays: net::Relays,
    addrs: Vec<SocketAddr>,
    via: Vec<RelayUrl>,
    /// Initial `--no-public` flag; node refreshes may never re-enable public relays.
    no_public: bool,
    /// True only when lobby-launched (`--proof-stdin`); manual CLI invocations never
    /// query or clobber their explicit `--addr`/`--no-public` from another local node.
    pub(super) from_lobby: bool,
}

impl Link {
    fn new(
        a: &ViewArgs,
        secret: Option<SecretKey>,
        proof: String,
        from_lobby: bool,
        primary: Option<Vec<RelayUrl>>,
    ) -> Result<Link> {
        let mut own = a.relay.clone();
        let mut theirs = a.via.clone();
        if a.no_public {
            own.retain(|u| net::public_index(u).is_none());
            theirs.retain(|u| net::public_index(u).is_none());
        }
        let mut via = theirs.clone();
        // An empty lobby plan is authoritative (e.g. temporary LAN peers).
        if via.is_empty() && !from_lobby {
            via = own.clone();
            if !a.no_public && via.is_empty() {
                via = net::public_relays();
            }
        }
        let relays = net::Relays { own, public: !a.no_public, theirs, token: Some(proof), keep: false };
        let primary = match primary {
            Some(p) => p,
            None => primary_snapshot(&a.key.clone().unwrap_or_else(net::default_key_path))?,
        };
        Ok(Link {
            primary,
            #[cfg(windows)] source: None,
            #[cfg(windows)] confirmed: false,
            id: a.id,
            secret,
            relays,
            addrs: a.addr.clone(),
            via,
            no_public: a.no_public,
            from_lobby,
        })
    }

    fn own_with_primary(&self, primary: &[RelayUrl]) -> Vec<RelayUrl> {
        let own: Vec<RelayUrl> = self.via.iter().filter(|u| net::public_index(u).is_none()).cloned().collect();
        let only: Vec<RelayUrl> = own.iter().filter(|u| primary.iter().any(|p| rc_net::select::same_relay(p, u))).cloned().collect();
        if only.is_empty() { own } else { only }
    }

    /// The self-hosted relays to the host: what 只走中转 goes through (a
    /// public relay carries no session, see `rc_net::select`). With a
    /// primary relay set and offered by the host, only that one.
    pub(super) fn own(&self) -> Vec<RelayUrl> {
        self.own_with_primary(&self.primary)
    }

    pub(super) fn primary(&self) -> &[RelayUrl] {
        &self.primary
    }

    fn dial_parts_with_primary(&self, relay_only: bool, primary: &[RelayUrl]) -> (Vec<SocketAddr>, Vec<RelayUrl>) {
        let own = self.own_with_primary(primary);
        match (relay_only, own.is_empty()) {
            (false, _) => (self.addrs.clone(), self.via.clone()),
            (true, true) if self.from_lobby || !self.relays.public => (Vec::new(), Vec::new()),
            // --relay-only without a self-hosted relay (tests): the relays it has.
            (true, true) => (Vec::new(), self.via.clone()),
            (true, false) => (Vec::new(), own),
        }
    }

    fn dial_parts(&self, relay_only: bool) -> (Vec<SocketAddr>, Vec<RelayUrl>) {
        self.dial_parts_with_primary(relay_only, &self.primary)
    }

    fn dial_target_with_primary(&self, relay_only: bool, primary: &[RelayUrl]) -> EndpointAddr {
        let (ips, via) = self.dial_parts_with_primary(relay_only, primary);
        net::dial_addr(self.id, &ips, &via)
    }

    /// Merges a refreshed local-node dial plan into this `Link` while honoring
    /// `--no-public` and keeping fallback addresses if the node momentarily has
    /// none (e.g. during a host restart). Callers replace the endpoint rather
    /// than editing its live relay map.
    fn merge_dial(&mut self, plan: DialPlan) {
        let allow_public = plan.public && !self.no_public;
        self.relays.public = allow_public;

        // A previous plugin generation's local port is never a fallback.
        #[cfg(windows)]
        self.addrs.retain(|a| !a.ip().to_canonical().is_loopback());
        #[cfg(windows)]
        let (ephemeral, ordinary): (Vec<_>, Vec<_>) = plan.addrs.into_iter()
            .partition(|a| a.ip().to_canonical().is_loopback());
        #[cfg(not(windows))]
        let (ephemeral, ordinary) = (Vec::<SocketAddr>::new(), plan.addrs);
        if !ordinary.is_empty() {
            let max_addrs = 8usize.max(ordinary.len());
            let mut merged = Vec::with_capacity(ordinary.len() + self.addrs.len());
            for a in ordinary {
                if !merged.contains(&a) {
                    merged.push(a);
                }
            }
            for &old in &self.addrs {
                if merged.len() >= max_addrs {
                    break;
                }
                if !merged.contains(&old) {
                    merged.push(old);
                }
            }
            self.addrs = merged;
        }

        for a in ephemeral { if !self.addrs.contains(&a) { self.addrs.push(a); } }

        let mut new_own: Vec<RelayUrl> = Vec::new();
        for u in plan.own {
            if net::public_index(&u).is_none() && !new_own.contains(&u) {
                new_own.push(u);
            }
        }
        self.relays.own = new_own;

        let mut new_via: Vec<RelayUrl> = Vec::new();
        for u in plan.via {
            if (!allow_public && net::public_index(&u).is_some()) || new_via.contains(&u) {
                continue;
            }
            new_via.push(u);
        }
        self.via = new_via.clone();
        self.relays.theirs = new_via;
    }

    fn endpoint_relays(&self, relay_only: bool) -> net::Relays {
        let own = self.own();
        match (relay_only, own.is_empty()) {
            (false, _) => self.relays.clone(),
            (true, true) if self.from_lobby || !self.relays.public => {
                net::Relays { public: false, theirs: Vec::new(), ..self.relays.clone() }
            }
            // --relay-only without a self-hosted relay (tests): the relays it has.
            (true, true) => self.relays.clone(),
            (true, false) => net::Relays { public: false, theirs: own, ..self.relays.clone() },
        }
    }

    /// A new endpoint and the host's address. An endpoint with IP transports
    /// always finds the direct paths and one without never does, so another
    /// 线路 is another endpoint.
    async fn open(&mut self, relay_only: bool) -> Result<crate::lobby::OutboundEndpoint> {
        let mut policy = self.endpoint_relays(relay_only);
        #[cfg(windows)]
        if let Some(source) = &self.source {
            policy.token = None;
            policy.theirs.retain(|url| net::public_index(url).is_none());
            let endpoint = source.open(policy, self.primary.clone(), relay_only, self.confirmed).await?;
            self.relays.token = Some(endpoint.proof.clone());
            return Ok(endpoint);
        }
        let key = self.secret.as_ref().expect("standalone viewer owns its key").clone();
        let endpoint = net::viewer_endpoint(key, &policy, !relay_only, Some(self.primary.clone())).await?;
        Ok(crate::lobby::OutboundEndpoint { endpoint, proof: self.proof(), borrowed: false, reused: false })
    }

    pub(super) fn proof(&self) -> String { self.relays.token.clone().unwrap_or_default() }
    pub(super) fn testing_relay(&self) -> bool { !self.primary.is_empty() }

}

/// How long 只走中转 tries the relay before it goes 自动 again; never with a
/// primary relay set: 只走中转 then tests that relay (see [`testing_relay`]).
pub(super) const RELAY_TRY: Duration = Duration::from_secs(10);

async fn dial_link(ep: &Endpoint, link: &mut Link, relay_only: bool, limit: Duration) -> (net::DialResult, net::DialFunnel) {
    let (addrs, relays) = link.dial_parts(relay_only);
    let outcome = net::connect_with_fallback(ep, link.id, &addrs, &relays, &[], crate::proto::ALPN, limit, || None).await;
    if outcome.poisoned_addrs {
        // This viewer has its own UDP socket. The node's id-only clear would
        // discard addresses learned by a newer Meet while our dial was in flight.
        log!("stale direct address caused handshake abort; cleared this viewer's cached addresses");
        link.addrs.clear();
    }
    (outcome.result, outcome.funnel)
}

/// Named-pipe I/O is blocking; never run it on the control/media reader.
async fn local_node_reply(req: String) -> Option<String> {
    tokio::time::timeout(
        Duration::from_millis(500),
        tokio::task::spawn_blocking(crate::session_log::worker(move || {
            #[cfg(windows)]
            if let Some(source) = local().node.get() { return source.local_reply(&req); }
            crate::node::call_here_with_wait(&req, Duration::from_millis(250))
        })),
    )
    .await
    .ok()?
    .ok()?
    .ok()
}

/// Read fresh candidates without changing the current endpoint's relay or pin map.
async fn refresh_link_from_node(link: &mut Link) -> Result<bool> {
    if !link.from_lobby { return Ok(false); }
    #[cfg(windows)]
    let plan = if let Some(source) = &link.source { Some(source.plan(link.id).await?) } else { None };
    #[cfg(not(windows))]
    let plan: Option<DialPlan> = None;
    let plan = match plan {
        Some(plan) => plan,
        None => {
            let Some(raw) = local_node_reply(format!("dial\t{}", link.id)).await else { return Ok(false) };
            parse_dial_reply(&raw).ok_or_else(|| anyhow!("invalid refreshed dial plan"))?
        }
    };
    let before = link.relays.clone();
    #[cfg(windows)]
    { link.confirmed &= link.source.as_ref().is_some_and(|source| source.confirms(&plan)); }
    link.merge_dial(plan);
    Ok(before != link.relays)
}

// merge_dial keeps fallbacks. Only a new port on the same WAN IP supersedes
// a failed candidate; a reordering of previously tried ports does not.
fn prune_replaced_wan(addrs: &mut Vec<SocketAddr>, tried: &[SocketAddr]) {
    let fresh: Vec<_> = addrs.iter().copied().filter(|a| a.port() != 0 && !tried.contains(a)).collect();
    addrs.retain(|a| {
        net::is_lan(a.ip()) || !tried.contains(a)
            || !fresh.iter().any(|b| b.ip() == a.ip() && b.port() != a.port())
    });
}

#[cfg(windows)]
pub(super) enum InitialGpu {
    Ready(Option<super::decode::SelectedGpu>),
    H264(std::thread::JoinHandle<Result<super::decode::SelectedGpu>>),
}

#[cfg(windows)]
impl InitialGpu {
    pub(super) fn take(self) -> Option<super::decode::SelectedGpu> {
        match self {
            Self::Ready(selected) => selected,
            Self::H264(worker) => worker.join().ok().and_then(Result::ok),
        }
    }
}

#[cfg(windows)]
pub(super) struct EarlyWindow {
    pub window: window::ViewerWindowHandle,
    pub state: Arc<WindowState>,
    pub epoch: Instant,
    pub tx: mpsc::UnboundedSender<StampedMsg>,
    pub rx: mpsc::UnboundedReceiver<StampedMsg>,
    pub render: super::decode::EarlyRender,
}

#[cfg(windows)]
struct EarlyDialDone {
    link: Link,
    lease: crate::lobby::OutboundEndpoint,
    relay_only: bool,
    init_addrs: Vec<SocketAddr>,
    dial_start: Instant,
    first: net::DialResult,
    funnel: net::DialFunnel,
}

#[cfg(windows)]
struct EarlyDial {
    task: tokio::task::JoinHandle<Result<EarlyDialDone>>,
}

#[cfg(windows)]
impl Drop for EarlyDial {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(windows)]
pub(super) fn run_windows(a: &ViewArgs, launch: Option<LobbyLaunch>) -> Result<()> {
    let Some(launch) = launch else { return run_core(a, None); };
    let LobbyLaunch { source, plan, click_at, report, register, gpu_cache } = launch;
    let id = a.id.to_string();
    // Start endpoint bind + initial QUIC dial concurrently with Win32 window creation.
    let mut early_link = Link::new(a, None, String::new(), true, Some(source.primary_relays()))?;
    early_link.confirmed = source.confirms(&plan)
        && plan.own == early_link.relays.own
        && plan.via == early_link.via
        && plan.public == early_link.relays.public;
    early_link.source = Some(source.clone());
    let early_relay_only = a.relay_only || (!early_link.own().is_empty() && crate::quality::saved(&id).relay_only);
    let early_limit = if early_relay_only && !a.relay_only && !early_link.testing_relay() {
        RELAY_TRY
    } else {
        Duration::from_secs(15)
    };
    let early_dial = EarlyDial {
        task: source.runtime().spawn(crate::session_log::task(async move {
            let bind_start = Instant::now();
            let lease = early_link.open(early_relay_only).await?;
            let ep = lease.endpoint.clone();
            log!("viewer startup: endpoint creation {} ms", bind_start.elapsed().as_millis());
            let init_parts = early_link.dial_parts(early_relay_only);
            log!(
                "initial dial ({}): {} direct addr(s), {} relay(s)",
                if early_relay_only { "relay-only" } else { "auto" },
                init_parts.0.len(),
                init_parts.1.len()
            );
            let dial_start = Instant::now();
            let (first, funnel) = dial_link(&ep, &mut early_link, early_relay_only, early_limit).await;
            Ok(EarlyDialDone {
                link: early_link,
                lease,
                relay_only: early_relay_only,
                init_addrs: init_parts.0,
                dial_start,
                first,
                funnel,
            })
        })),
    };
    let epoch = Instant::now();
    let (tx, rx) = mpsc::unbounded_channel();
    let state = WindowState::new(CtrlTx::new(tx.clone(), epoch), (0, 0), !a.view_only, a.hook_test);
    let title = a.name.clone().unwrap_or_else(|| a.id.fmt_short().to_string());
    let key = a.key.clone().unwrap_or_else(net::default_key_path);
    let window = window::create_instance(state.clone(), crate::quality::QualitySession::new(&id, a.fps, a.mbps),
        crate::audio::config::AudioSession::new(&id), &title, (960, 540), false, || {
            window::init_hotkeys(&key);
            window::set_parent(a.parent.unwrap_or_default());
            if let Some(display) = &a.display { window::set_detached(display); }
            let local = local();
            let _ = local.node.set(source.clone());
            let _ = local.report.set(report);
        })?;
    struct OnExit(window::ViewerWindowHandle);
    impl Drop for OnExit { fn drop(&mut self) { self.0.close(); } }
    let _guard = OnExit(window.clone());
    if !register(window.clone()) { return Ok(()); }
    window.with(|| {
        let render = super::decode::EarlyRender::start(window.clone(), a.hevc_caps, gpu_cache)?;
        run_core(a, Some((source, click_at, EarlyWindow { window: window.clone(), state, epoch, tx, rx, render }, early_dial)))
    })
}

pub(super) fn run_inner(a: &ViewArgs) -> Result<()> {
    #[cfg(windows)]
    { run_windows(a, None) }
    #[cfg(not(windows))]
    { run_core(a) }
}

fn run_core(a: &ViewArgs, #[cfg(windows)] input: Option<(crate::lobby::ViewerSource, Instant, EarlyWindow, EarlyDial)>) -> Result<()> {
    #[cfg(windows)]
    let (rt_source, owned_rt, source, t_start, mut early, early_dial) = match input {
        Some((source, click, early, dial)) => (Some(source.clone()), None, Some(source), click, Some(early), Some(dial)),
        None => (
            None,
            Some(tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?),
            None,
            Instant::now(),
            None,
            None,
        ),
    };
    #[cfg(windows)]
    let rt: &tokio::runtime::Runtime = rt_source.as_ref().map_or_else(|| owned_rt.as_ref().unwrap(), |s| s.runtime());
    #[cfg(not(windows))]
    let owned_rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    #[cfg(not(windows))]
    let rt: &tokio::runtime::Runtime = &owned_rt;
    #[cfg(not(windows))]
    let t_start = Instant::now();
    crate::term::set_session(a.id, &a.name.clone().unwrap_or_else(|| a.id.fmt_short().to_string()));
    emit_event(ViewEvent::Connecting);
    #[cfg(windows)]
    let from_lobby = source.is_some() || a.proof_stdin;
    #[cfg(not(windows))]
    let from_lobby = a.proof_stdin;
    #[cfg(windows)]
    let in_process = source.is_some();
    #[cfg(not(windows))]
    let in_process = false;
    let (secret, proof) = if in_process { (None, String::new()) } else {
        let (key, proof) = session_key(a)?; (Some(key), proof)
    };
    #[cfg(windows)]
    let issuer = source.as_ref().map(|s| s.device());
    #[cfg(not(windows))]
    let issuer = None;
    let auth_ready = Instant::now();
    log!("viewer startup: session credentials ready at {} ms", t_start.elapsed().as_millis());
    if a.popout_pipe { crate::popout_link::start_reader()?; }
    window::set_parent(a.parent.unwrap_or(0));
    if let Some(display) = a.display.clone() {
        window::set_detached(&display);
    } else {
        let _ = local().spec.set(Arc::new(DetachSpec {
            #[cfg(windows)]
            caps: Default::default(),
            device: a.id.to_string(),
            key: a.key.clone().unwrap_or_else(net::default_key_path),
            addr: a.addr.clone(),
            via: a.via.clone(),
            relay: a.relay.clone(),
            no_public: a.no_public,
            relay_only: a.relay_only,
            read_only: a.view_only,
            lobby_issuer: if issuer.is_some() { issuer } else if a.proof_stdin {
                if proof.is_empty() { bail!("missing lobby session proof") }
                Some(crate::ident::identify(secret.as_ref().unwrap().public(), &proof)?)
            } else { None },
        }));
    }
    // Every window of this device takes the picture the others chose: that
    // choice is the device's line, so each window only watches that file.
    let id = a.id.to_string();
    if !in_process {
        crate::quality::start(&id, a.fps, a.mbps);
        if a.display.is_none() { crate::audio::config::start(&id); }
    }
    crate::quality::follow_shared(id.clone());
    let primary = a.display.is_none();
    let hello_quality = crate::quality::choice().quality(crate::quality::screen());
    let hello_display = hello_vdisplay(&id, a.view_only, false);
    let restore = if primary { crate::quality::restore_vdisplays(&id, a.view_only) } else { Vec::new() };
    // Whether HEVC (and its 4:4:4) decodes here, found out while connecting.
    #[cfg(windows)]
    enum HevcStartup {
        Probing(std::thread::JoinHandle<Result<super::decode::SelectedGpu>>, bool),
        Early,
    }
    #[cfg(windows)]
    let hevc = if early.is_some() { HevcStartup::Early } else {
        let limit = a.hevc_caps;
        HevcStartup::Probing(std::thread::spawn(crate::session_log::worker(move || {
            mf::init_thread()?;
            super::decode::select_gpu(limit, None, &[])
        })), limit.is_some_and(|c| normalize_hevc_caps(c) == 0))
    };
    #[cfg(windows)]
    let precompile = early.is_none().then(|| std::thread::spawn(crate::session_log::worker(crate::torgb::precompile)));
    #[cfg(not(windows))]
    let hevc = std::thread::spawn(crate::session_log::worker(|| -> Result<u8> {
        let _ = CAN_HEVC444;
        render::hevc_caps()
    }));
    #[cfg(windows)]
    let (mut link, mut lease, mut relay_only, init_addrs, dial_start, mut first, mut funnel) = if let Some(mut ed) = early_dial {
        drop(source);
        let done = rt
            .block_on(while_open(None, &mut ed.task))?
            .map_err(|e| anyhow!("initial dial task failed: {e}"))??;
        (done.link, done.lease, done.relay_only, done.init_addrs, done.dial_start, done.first, done.funnel)
    } else {
        let mut link = Link::new(a, secret, proof, from_lobby, source.as_ref().map(|s| s.primary_relays()))?;
        let relay_only = a.relay_only || (!link.own().is_empty() && crate::quality::saved(&a.id.to_string()).relay_only);
        let bind_start = Instant::now();
        let lease = rt.block_on(while_open(None, crate::session_log::task(link.open(relay_only))))??;
        let ep = lease.endpoint.clone();
        log!("viewer startup: setup {} ms, endpoint creation {} ms",
            bind_start.duration_since(auth_ready).as_millis(), bind_start.elapsed().as_millis());
        let first_limit = if relay_only && !a.relay_only && !link.testing_relay() { RELAY_TRY } else { Duration::from_secs(15) };
        let init_parts = link.dial_parts(relay_only);
        log!(
            "initial dial ({}): {} direct addr(s), {} relay(s)",
            if relay_only { "relay-only" } else { "auto" },
            init_parts.0.len(),
            init_parts.1.len()
        );
        let dial_start = Instant::now();
        let (first, funnel) = rt.block_on(while_open(None, dial_link(&ep, &mut link, relay_only, first_limit)))?;
        (link, lease, relay_only, init_parts.0, dial_start, first, funnel)
    };
    #[cfg(not(windows))]
    let (mut link, mut lease, mut relay_only, init_addrs, dial_start, mut first, mut funnel) = {
        let mut link = Link::new(a, secret, proof, from_lobby, None)?;
        let relay_only = a.relay_only || (!link.own().is_empty() && crate::quality::saved(&a.id.to_string()).relay_only);
        let bind_start = Instant::now();
        let lease = rt.block_on(while_open(None, crate::session_log::task(link.open(relay_only))))??;
        let ep = lease.endpoint.clone();
        log!("viewer startup: setup {} ms, endpoint creation {} ms",
            bind_start.duration_since(auth_ready).as_millis(), bind_start.elapsed().as_millis());
        let first_limit = if relay_only && !a.relay_only && !link.testing_relay() { RELAY_TRY } else { Duration::from_secs(15) };
        let init_parts = link.dial_parts(relay_only);
        log!(
            "initial dial ({}): {} direct addr(s), {} relay(s)",
            if relay_only { "relay-only" } else { "auto" },
            init_parts.0.len(),
            init_parts.1.len()
        );
        let dial_start = Instant::now();
        let (first, funnel) = rt.block_on(while_open(None, dial_link(&ep, &mut link, relay_only, first_limit)))?;
        (link, lease, relay_only, init_parts.0, dial_start, first, funnel)
    };
    let r = (|| -> Result<()> {
    let mut ep = lease.endpoint.clone();
    let mut retried = false;

    if relay_only && !a.relay_only && !link.testing_relay() && !matches!(first, net::DialResult::Connected(_)) {
        log!("no connection through the relay in {} s: 自动 instead", RELAY_TRY.as_secs());
        rt.block_on(lease.close_owned());
        relay_only = false;
        retried = true;
        lease = rt.block_on(while_open(None, link.open(false)))??;
        ep = lease.endpoint.clone();
        (first, funnel) = rt.block_on(while_open(None, dial_link(&ep, &mut link, false, Duration::from_secs(15))))?;
    } else if !relay_only && link.from_lobby && !matches!(first, net::DialResult::Connected(_)) {
        // Cold-start recovery: if the first attempt raced relay/QAD startup or
        // hit a stale direct address, refresh candidates from the local node,
        // clear inactive IP paths in memory, and perform one fast retry.
        let tried_addrs = init_addrs;
        retried = true;
        log!("initial dial did not connect; refreshing candidates from local node and retrying once");
        (first, funnel) = rt.block_on(while_open(None, async {
            ep.clear_ip_addrs(link.id).await;
            if refresh_link_from_node(&mut link).await? {
                lease.close_owned().await;
                lease = link.open(false).await?;
                ep = lease.endpoint.clone();
            }
            let (_, relays) = link.dial_parts(false);
            // Prune stale WAN addresses first so we know what fresh candidates remain.
            // If the node returned the exact same non-LAN addresses that just failed
            // and relays exist, drop those stale WAN addresses on the recovery retry
            // so the handshake succeeds via relay and upgrades via QNT.
            if link.addrs == tried_addrs && !relays.is_empty() {
                link.addrs.retain(|a| net::is_lan(a.ip()));
            } else {
                prune_replaced_wan(&mut link.addrs, &tried_addrs);
            }
            let has_fresh_physical_lan = link.addrs.iter().any(|a| {
                a.port() != 0
                    && !tried_addrs.contains(a)
                    && rc_net::select::is_physical_on_link(*a)
            });
            if !relays.is_empty() && !has_fresh_physical_lan {
                let _ = tokio::time::timeout(Duration::from_millis(1200), ep.online()).await;
            }
            Ok::<_, anyhow::Error>(dial_link(&ep, &mut link, false, Duration::from_secs(10)).await)
        }))??;
    }
    let no_answer = tr(
        "连不上对方：没有回应（对方没开机、没联网、睡着了，或者找不到通路）",
        "Cannot connect: no response (remote PC is off, offline, asleep, or unreachable)",
    );
    let connected = match first {
        net::DialResult::Connected(conn) => Ok(conn),
        // The handshake gave up: quinn's idle timeout.
        net::DialResult::Failed(e) if format!("{e:#}").contains("timed out") => Err(anyhow!(no_answer)),
        net::DialResult::Failed(e) => Err(anyhow!("{}{e:#}", tr("连不上对方：", "Cannot connect: "))),
        net::DialResult::TimedOut => Err(anyhow!(no_answer)),
    };
    connected.and_then(|conn| {
        let connected_at = Instant::now();
        let dial_ms = connected_at.duration_since(dial_start).as_millis() as u64;
        let (init_path, _, init_rtt_ms) = net::selected_path(&conn);
        let mut initial_dial = InitialDial {
            dial_at: dial_start, capability_wait: Duration::ZERO, warm_ep: lease.reused,
            t_start,
            dial_ms,
            connected_at,
            init_path,
            init_rtt_ms,
            funnel,
            retried,
        };
        #[cfg(windows)]
        let (hevc_res, initial_gpu) = match hevc {
            HevcStartup::Early => {
                let (caps, waited) = early.as_mut().unwrap().render.caps();
                initial_dial.capability_wait = waited;
                (caps, InitialGpu::Ready(None))
            }
            // Zero is safe on every adapter, even before the render worker opens it.
            HevcStartup::Probing(worker, true) => (Ok(0), InitialGpu::H264(worker)),
            HevcStartup::Probing(worker, false) => {
                let wait_at = Instant::now();
                let waiting = !worker.is_finished();
                let selection = worker.join().unwrap_or_else(|_| Err(anyhow!("HEVC probe panicked")));
                if waiting { initial_dial.capability_wait = wait_at.elapsed(); }
                match selection {
                    Ok(selected) => (Ok(selected.caps), InitialGpu::Ready(Some(selected))),
                    Err(e) => (Err(e), InitialGpu::Ready(None)),
                }
            }
        };
        #[cfg(not(windows))]
        let hevc_res = match hevc.join() {
            Ok(res) => res,
            Err(_) => Ok(0),
        };
        let caps = match hevc_res {
            Ok(caps) => caps,
            Err(e) => {
                log!("no HEVC decoding here ({e:#}); asking for H.264");
                0
            }
        } | crate::proto::CAN_NO_WINDOWS
            | if a.view_only { 0 } else { crate::proto::CAN_RELATIVE_MOUSE | crate::proto::CAN_LOCK_KEYS }
            | if a.display.is_some() {
                crate::proto::CAN_DETACHED_DISPLAY
            } else {
                crate::proto::CAN_PRIVATE_POPOUT | if a.view_only { 0 } else { crate::proto::CAN_VDISPLAY_MEMORY }
            };
        // The Mac viewer has no game mouse, lock-key sync, pop-out windows or
        // virtual display menu: it never asks for them.
        #[cfg(not(windows))]
        let caps = caps & !(crate::proto::CAN_RELATIVE_MOUSE | crate::proto::CAN_LOCK_KEYS
            | crate::proto::CAN_DETACHED_DISPLAY | crate::proto::CAN_PRIVATE_POPOUT | crate::proto::CAN_VDISPLAY_MEMORY);
        let (_, mut initial_caps) = watch::channel(caps);
        let hello = desktop_hello(&mut initial_caps, link.proof(), hello_quality, hello_display, restore);
        let first_stream = rt.block_on(while_open(Some(&conn), super::session::send_hello(&conn, hello, primary)))?;
        log!("viewer startup: QUIC connected in {dial_ms} ms via {} (rtt {}), funnel: [{}]",
            net::path_label(init_path), format_rtt_log(init_path, init_rtt_ms), format_dial_funnel(&initial_dial.funnel, retried));
        run_connected(
            rt,
            a,
            Route { link, ep: ep.clone(), lease: lease.clone(), relay_only },
            &conn,
            initial_dial,
            first_stream,
            caps,
            #[cfg(windows)]
            early,
            #[cfg(windows)]
            initial_gpu,
            #[cfg(windows)]
            precompile,
        )
    })
    })();
    rt.block_on(lease.close_owned());
    r
}

/// The connection's endpoint and 线路, replaced when 线路 changes.
pub(super) struct Route {
    pub(super) link: Link,
    pub(super) ep: Endpoint,
    pub(super) lease: crate::lobby::OutboundEndpoint,
    pub(super) relay_only: bool,
}

impl Route {
    /// Manual CLI and an explicitly relay-only route must not initiate direct probes.
    pub(super) fn public_pause_route(&self, conn: &Connection) -> Option<(Endpoint, Connection)> {
        (self.link.from_lobby && !self.relay_only && self.link.relays.public)
            .then(|| (self.ep.clone(), conn.clone()))
    }

    /// Eligible for seamless physical-LAN hot migration (lobby sessions that allow direct IP).
    pub(super) fn lan_upgrade_route(&self, conn: &Connection) -> Option<(Endpoint, Connection)> {
        (self.link.from_lobby && !self.relay_only)
            .then(|| (self.ep.clone(), conn.clone()))
    }

    /// Over to `relay_only`: the old endpoint goes first, so the relays never
    /// see this session key twice.
    pub(super) async fn switch(&mut self, relay_only: bool) -> Result<()> {
        self.lease.close_owned().await;
        self.lease = self.link.open(relay_only).await?;
        self.ep = self.lease.endpoint.clone();
        self.relay_only = relay_only;
        Ok(())
    }

    pub(super) async fn dial(&mut self, limit: Duration) -> net::DialResult {
        let (res, _) = dial_link(&self.ep, &mut self.link, self.relay_only, limit).await;
        res
    }

    /// Queries the local node for fresh candidate addresses and relays before
    /// reconnecting. No-op for manual CLI invocations (`!from_lobby`) and
    /// bounded so a stalled/absent pipe never blocks reconnect.
    pub(super) async fn refresh_from_node(&mut self) -> Result<()> {
        let changed = refresh_link_from_node(&mut self.link).await?;
        if changed || self.lease.borrowed { self.switch(self.relay_only).await?; }
        Ok(())
    }
}

const MAX_LIVE_WAN_PROBES: usize = 6;

// Only the dedicated local IPC reply is eligible, never the old dial plan or device name.
fn new_live_wan<'a>(reply: &str, seen: &'a mut Vec<SocketAddr>) -> &'a [SocketAddr] {
    let first = seen.len();
    if let Some(csv) = reply.strip_prefix("ok\t").filter(|s| !s.contains('\t')) {
        for addr in csv.trim().split(',').take(MAX_LIVE_WAN_PROBES).filter_map(|s| s.parse::<SocketAddr>().ok()) {
            if seen.len() == MAX_LIVE_WAN_PROBES {
                break;
            }
            if addr.port() != 0 && !seen.contains(&addr) {
                seen.push(addr);
            }
        }
    }
    &seen[first..]
}

/// Per control stream: idle until the host reports public-only, then at most
/// four local lookups and six distinct probes, all on this viewer's own endpoint.
pub(super) async fn watch_public_pause(ep: Endpoint, conn: Connection, mut paused: tokio::sync::watch::Receiver<(bool, u64)>) {
    let id = conn.remote_id();
    let mut next_lookup = tokio::time::Instant::now();
    let mut episode = 0;
    // A rapid resume -> pause can coalesce in a watch channel. Keep an episode ID
    // so the second pause still gets a fresh budget even when we never saw false.
    loop {
        episode = tokio::select! {
            _ = conn.closed() => return,
            state = paused.wait_for(|&(on, n)| on && n != episode) => match state {
                Ok(state) => state.1,
                Err(_) => return,
            },
        };
        let probe = async {
            use futures_util::StreamExt;
            let mut paths = conn.paths_stream();
            let mut seen = Vec::new();
            let started = tokio::time::Instant::now();
            for delay in [0, 2, 5, 8] {
                tokio::time::sleep_until(next_lookup.max(started + Duration::from_secs(delay))).await;
                // The host can notice the pause before our selected path catches up.
                // Wait within the episode deadline without spending a lookup slot.
                while net::selected_path_kind_rtt(&conn).0 != net::PathKind::Public {
                    if paths.next().await.is_none() { return; }
                }
                if conn.close_reason().is_some() {
                    return;
                }
                next_lookup = tokio::time::Instant::now() + Duration::from_secs(1);
                let Some(reply) = local_node_reply(format!("dial-live-wan\t{id}")).await else { continue };
                if conn.close_reason().is_some() || net::selected_path_kind_rtt(&conn).0 != net::PathKind::Public {
                    continue;
                }
                for &addr in new_live_wan(&reply, &mut seen) {
                    ep.try_direct_addr(id, addr);
                }
                if seen.len() >= MAX_LIVE_WAN_PROBES {
                    break;
                }
            }
        };
        // A resume, stream abort (sender dropped), or closed connection cancels
        // outstanding work. The control reader never waits for a local IPC reply.
        tokio::select! {
            biased;
            _ = conn.closed() => return,
            changed = paused.wait_for(|&(on, n)| !on || n != episode) => if changed.is_err() { return },
            _ = tokio::time::sleep(Duration::from_secs(10)) => {}
            _ = probe => {}
        }
    }
}

fn parse_live_lan(reply: &str) -> Option<SocketAddr> {
    let raw = reply.strip_prefix("ok\t")?.trim();
    if raw.is_empty() || raw.contains('\t') {
        return None;
    }
    let addr: SocketAddr = raw.parse().ok()?;
    (addr.port() != 0).then_some(addr)
}

async fn local_node_reply_or_closed(conn: &Connection, cmd: String) -> Option<String> {
    tokio::select! {
        biased;
        _ = conn.closed() => None,
        r = local_node_reply(cmd) => r,
    }
}

/// Pure candidate discovery for an active lobby Viewer session:
/// asks the local node for a fresh verified physical LAN address and probes it
/// via QUIC multipath (`try_direct_addr`) while keeping egress classification
/// fresh on local address changes. Quality arbitration lives in `PathReferee`.
pub(super) async fn watch_lan_upgrade(ep: Endpoint, conn: Connection) {
    use iroh::Watcher;
    const POLL_INTERVAL: Duration = Duration::from_secs(10);
    const PROBE_COOLDOWN: Duration = Duration::from_secs(60);

    let id = conn.remote_id();
    let mut addr_watch = ep.watch_addr();
    let mut net_gen: u64 = 0;
    let mut last_lan_probe: Option<(SocketAddr, u64, std::time::Instant)> = None;

    loop {
        if conn.close_reason().is_some() {
            return;
        }
        if let Some(reply) = local_node_reply_or_closed(&conn, format!("dial-live-lan\t{id}")).await
            && let Some(lan) = parse_live_lan(&reply)
            && rc_net::select::is_physical_on_link(lan)
            && net::direct_addr(&conn) != Some(lan)
        {
            let cooled_down = last_lan_probe.is_none_or(|(prev_addr, prev_gen, at)| {
                prev_addr != lan || prev_gen != net_gen || at.elapsed() >= PROBE_COOLDOWN
            });
            if cooled_down && conn.close_reason().is_none() {
                last_lan_probe = Some((lan, net_gen, std::time::Instant::now()));
                ep.try_direct_addr(id, lan);
            }
        }
        tokio::select! {
            _ = conn.closed() => return,
            r = addr_watch.updated() => {
                if r.is_err() { return; }
                net::invalidate_egress_cache();
                net_gen = net_gen.wrapping_add(1);
            }
            _ = tokio::time::sleep(POLL_INTERVAL) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_pause_only_probes_new_live_wan_candidates_within_budget() {
        let mut seen = Vec::new();
        for raw in ["err\tunknown command", "ok\t", "ok\tbad", "ok\t8.8.8.8:0", "ok\t8.8.8.8:1,8.8.8.8:2\tvia\town\t1\tname"] {
            assert!(new_live_wan(raw, &mut seen).is_empty());
        }
        let a: SocketAddr = "8.8.8.8:1".parse().unwrap();
        let b: SocketAddr = "9.9.9.9:2".parse().unwrap();
        assert_eq!(new_live_wan("ok\t8.8.8.8:1,8.8.8.8:1", &mut seen), &[a]);
        assert_eq!(new_live_wan("ok\t8.8.8.8:1,9.9.9.9:2", &mut seen), &[b]);
        assert!(new_live_wan("ok\t8.8.8.8:1", &mut seen).is_empty());
        assert_eq!(new_live_wan("ok\t8.8.8.8:3,8.8.8.8:4,8.8.8.8:5,8.8.8.8:6,8.8.8.8:7", &mut seen).len(), 4);
        assert!(new_live_wan("ok\t8.8.8.8:8", &mut seen).is_empty());
    }

    fn cli_link(flags: &[&str]) -> Link {
        use clap::Parser;
        let id = SecretKey::from_bytes(&[9; 32]).public().to_string();
        let cmd = ["remote-control", "view", &id, "--key", "test-no-public/device.key", "--addr", "192.168.1.5:1111"];
        let cli = crate::Cli::try_parse_from(cmd.into_iter().chain(flags.iter().copied())).unwrap();
        let Some(crate::Cmd::View(args)) = cli.cmd else { unreachable!() };
        Link::new(&args, Some(SecretKey::from_bytes(&[7; 32])), "proof".into(), args.proof_stdin, None).unwrap()
    }

    #[test]
    fn cold_retry_prunes_only_replaced_wan_ports_after_merge() {
        let mut link = cli_link(&["--proof-stdin", "--addr", "8.8.8.8:1111", "--addr", "9.9.9.9:1111"]);
        let tried = link.addrs.clone();
        let [lan, old, other] = tried[..] else { unreachable!() };
        let new = SocketAddr::new(old.ip(), 2222);
        let second = SocketAddr::new(old.ip(), 3333);
        let new_lan = SocketAddr::new(lan.ip(), 2222);
        link.merge_dial(parse_dial_reply(&format!("ok\t{new},{second},{new_lan}\t\t\t0")).unwrap());
        assert_eq!(link.addrs, [new, second, new_lan, lan, old, other]);
        prune_replaced_wan(&mut link.addrs, &tried);
        assert_eq!(link.addrs, [new, second, new_lan, lan, other]);
    }

    #[test]
    fn cold_retry_keeps_reordered_ports_without_a_new_mapping() {
        let first: SocketAddr = "[2001:db8::1]:1234".parse().unwrap();
        let second = SocketAddr::new(first.ip(), 5678);
        let mut merged = vec![second, first];
        prune_replaced_wan(&mut merged, &[first, second]);
        assert_eq!(merged, [second, first]);
    }

    #[test]
    fn no_public_filters_explicit_relays_before_dial_and_bind() {
        let public = net::PUBLIC_RELAYS[0];
        let own = "https://own.example/";
        let peer = "https://peer.example/";
        let own_url: RelayUrl = own.parse().unwrap();
        let peer_url: RelayUrl = peer.parse().unwrap();
        let mixed = cli_link(&["--no-public", "--via", public, "--via", peer, "--relay", public, "--relay", own]);
        assert_eq!(mixed.relays.own, [own_url.clone()]);
        assert_eq!(mixed.relays.theirs, [peer_url.clone()]);

        let fallback = cli_link(&["--no-public", "--via", public, "--relay", own]);
        assert!(fallback.relays.theirs.is_empty());
        assert_eq!(fallback.relays.own, [own_url.clone()]);

        let blocked = cli_link(&["--no-public", "--relay-only", "--via", public, "--relay", public]);
        assert!(blocked.relays.own.is_empty() && blocked.relays.theirs.is_empty());
        assert!(blocked.relays.map().is_none());

        for (link, expected) in [(mixed, vec![peer_url]), (fallback, vec![own_url]), (blocked, vec![])] {
            assert!(!link.relays.public);
            assert_eq!(link.via, expected);
            for relay_only in [false, true] {
                let (ips, via) = link.dial_parts_with_primary(relay_only, &[]);
                assert_eq!(ips.is_empty(), relay_only);
                assert_eq!(via, expected);
                let target = link.dial_target_with_primary(relay_only, &[]);
                assert_eq!(target.relay_urls().cloned().collect::<Vec<_>>(), expected);
            }
        }
    }

    #[test]
    fn explicit_public_relays_are_kept_without_no_public() {
        let public = net::PUBLIC_RELAYS[0];
        let link = cli_link(&["--via", public, "--relay", public]);
        assert!(link.relays.public);
        assert_eq!(link.via, [net::public_relays()[0].clone()]);
        assert_eq!(link.relays.own, link.via);
        assert_eq!(link.relays.theirs, link.via);
    }

    #[cfg(windows)]
    #[test]
    fn easytier_fresh_and_stale_local_ports_never_evict_an_existing_vpn() {
        let mut link = cli_link(&["--proof-stdin"]);
        let ordinary: Vec<SocketAddr> = (1..=8).map(|i| format!("100.64.0.{i}:4000").parse().unwrap()).collect();
        link.addrs=ordinary.clone();
        let old: SocketAddr="127.0.0.1:4004".parse().unwrap();
        let new: SocketAddr="127.0.0.1:4005".parse().unwrap();
        link.addrs.push(old);
        let plan = parse_dial_reply(&format!("ok\t{},{new}\t\t\t0",ordinary[0])).unwrap();
        link.merge_dial(plan);
        let mut want=ordinary.clone();
        want.push(new);
        assert_eq!(link.addrs,want);
        link.merge_dial(parse_dial_reply("ok\t\t\t\t0").unwrap());
        assert_eq!(link.addrs,ordinary);
    }

    #[test]
    fn parse_and_merge_dial_reply_respects_policy_and_fallback() {
        let pub_relay = net::public_relays()[0].clone();
        let r1: RelayUrl = "https://203.0.113.10:7843/?rc-cert=aaa".parse().unwrap();
        let r2: RelayUrl = "https://203.0.113.20:7843/?rc-cert=bbb".parse().unwrap();
        let own2: RelayUrl = "https://203.0.113.30:7843/?rc-cert=ccc".parse().unwrap();
        let a_old: SocketAddr = "192.168.1.5:1111".parse().unwrap();
        let a_new: SocketAddr = "192.168.1.5:2222".parse().unwrap();
        let a_vpn: SocketAddr = "10.0.0.5:3333".parse().unwrap();

        // Reject error / malformed replies.
        assert!(parse_dial_reply("err\tbad id").is_none());
        assert!(parse_dial_reply("ok\t192.168.1.5:1111").is_none());

        // Parse 5-field reply (including trailing display name).
        let reply = format!("ok\t{a_new},{a_vpn}\t{pub_relay},{r1},{r2}\t{own2}\t1\tHostPC");
        let plan = parse_dial_reply(&reply).unwrap();
        assert_eq!(plan.addrs, vec![a_new, a_vpn]);
        assert_eq!(plan.via, vec![pub_relay.clone(), r1.clone(), r2.clone()]);
        assert_eq!(plan.own, vec![own2.clone()]);
        assert!(plan.public);

        // 1) no_public=true must NEVER re-enable public relays even when node says public=1.
        let secret = SecretKey::from_bytes(&[7; 32]);
        let peer_id = SecretKey::from_bytes(&[9; 32]).public();
        let mut link = Link {
            id: peer_id,
            secret: Some(secret.clone()), primary: Vec::new(),
            #[cfg(windows)] source: None, #[cfg(windows)] confirmed: false,
            relays: net::Relays { own: vec![], public: false, theirs: vec![r1.clone()], token: Some("proof".into()), keep: false },
            addrs: vec![a_old],
            via: vec![r1.clone()],
            no_public: true,
            from_lobby: true,
        };
        link.merge_dial(plan.clone());
        assert!(!link.relays.public, "--no-public must never be re-enabled");
        assert!(link.via.iter().all(|u| net::public_index(u).is_none()));
        assert_eq!(link.addrs, vec![a_new, a_vpn, a_old], "fresh addrs come first");
        assert_eq!(link.relays.own, vec![own2.clone()]);
        assert_eq!(link.via, vec![r1.clone(), r2.clone()]);
        assert_eq!(link.relays.theirs, vec![r1.clone(), r2.clone()]);
        // Repeating the same plan is idempotent across addrs and relays.
        let snapshot_relays = link.relays.clone();
        let snapshot_addrs = link.addrs.clone();
        let snapshot_via = link.via.clone();
        link.merge_dial(plan.clone());
        assert_eq!(link.relays, snapshot_relays);
        assert_eq!(link.addrs, snapshot_addrs);
        assert_eq!(link.via, snapshot_via);

        // 2) relay_only=true excludes direct IPs & public relays and honors primary().
        let mut link_ro = Link {
            id: peer_id, secret: Some(secret), primary: Vec::new(),
            #[cfg(windows)] source: None, #[cfg(windows)] confirmed: false,
            relays: net::Relays { own: vec![], public: true, theirs: vec![r1.clone()], token: Some("proof".into()), keep: false },
            addrs: vec![a_old],
            via: vec![r1.clone()],
            no_public: false,
            from_lobby: true,
        };
        link_ro.merge_dial(plan);
        let t_primary = link_ro.dial_target_with_primary(true, &[r2.clone()]);
        assert_eq!(t_primary.ip_addrs().count(), 0, "relay_only excludes direct IPs");
        let relays_primary: Vec<RelayUrl> = t_primary.relay_urls().cloned().collect();
        assert_eq!(relays_primary, vec![r2.clone()], "primary relay must be honored");

        let t_any = link_ro.dial_target_with_primary(true, &[]);
        assert_eq!(t_any.ip_addrs().count(), 0);
        assert!(t_any.relay_urls().all(|u| net::public_index(u).is_none()));

        // 3) Empty refreshed addrs during host restart keeps existing addrs as fallback.
        let before_addrs = link_ro.addrs.clone();
        let empty_addrs = parse_dial_reply(&format!("ok\t\t{r1}\t\t0")).unwrap();
        link_ro.merge_dial(empty_addrs);
        assert_eq!(link_ro.addrs, before_addrs);
        assert!(!link_ro.relays.public);
        assert!(link_ro.relays.own.is_empty(), "deleted own relay must not survive");
        assert_eq!(link_ro.via, vec![r1.clone()]);

        let public_only = parse_dial_reply(&format!("ok\t\t{pub_relay}\t\t1")).unwrap();
        link_ro.merge_dial(public_only);
        assert_eq!(link_ro.via, [pub_relay]);
        assert_eq!(link_ro.endpoint_relays(false).map().unwrap().len(), net::public_relays().len());
        assert!(link_ro.endpoint_relays(true).map().is_none());

        let lan_only = parse_dial_reply("ok\t192.168.1.5:2222\t\t\t0").unwrap();
        link_ro.merge_dial(lan_only);
        assert!(link_ro.via.is_empty() && link_ro.relays.theirs.is_empty());
        assert!(link_ro.endpoint_relays(false).map().is_none());
    }
}
