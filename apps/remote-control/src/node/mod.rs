//! The node: this computer on the network. It owns the one endpoint with
//! the device key and keeps everything about other devices: the device list,
//! the devices met this run (on the LAN or with a connection code),
//! connection codes, LAN discovery, and who may control this computer (with
//! the confirmation popup). Without the service the lobby runs it in its own
//! process; with the service the service's helper runs it and the lobby
//! talks to it over a pipe (`ipc`). Either way the lobby only uses
//! `request`: a line of text in, a text answer out.
//!
//! Each device with a card gets a task (`peer_loop`) that keeps a meet
//! connection to it, says hello, and keeps its status: online with the
//! round trip and the kind of way, offline, or "cannot get through" (only a
//! public relay after 10 s, so no video could flow).
//!
//! With an own relay, the node also keeps this computer's part of the
//! relay's roster: who may use the relay to reach it (`guests_loop`), and
//! its connection codes not used yet (invites). A code then points at the
//! own relay; a new device brings the code's token there first (`meet` in
//! `rc_relay::client`), and the relay lets the two reach each other until
//! this computer puts it on the guest list. The new device does not make
//! the relay its home. When no own relay answers for a while, the public
//! relays help instead, if allowed (`fallback_loop`).
//!
//! A computer with no own relay in use stays at the self-hosted relay of
//! each device online there (`keep_loop`), so that device can reach it
//! through its relay when no direct way works; the relay is still not its
//! home and not told to others.
//!
//! A relay is this computer's own once it joined it with one of the relay's
//! codes; nothing hands a relay on to other computers.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use std::collections::HashMap;
use anyhow::{Context, Result, anyhow, bail};
use iroh::{Endpoint, EndpointId, RelayConfig, RelayUrl, SecretKey, Watcher, endpoint::Connection};
use rc_ident::{
    batch_code::BatchCode,
    conn_code::{ConnCode, Find},
    relay_code::RelayCode,
};
use rc_node::peer_book::{Ask, KEEP_WAIT, MeetRtt, Remember, own_map};
use rc_relay::api::{Guest, Invite, Kind as GuestKind, Refusal};
use tokio::sync::{Notify, watch};

#[cfg(win_mac_desktop)]
use crate::{consent::{self, Answer, Kind}, ctlbar, desktop, pipeline::PipeConfig};
#[cfg(not(feature = "desktop"))]
use crate::sessions as host;
#[cfg(feature = "desktop")]
use crate::{host, proto::read_msg};

use crate::{
    discovery, ident, log, meet, net,
    net::PathKind,
    proto::{self, Msg},
    store::{self, Settings, Store, clean, relay_urls, url_list},
    term,
};

mod devices;
mod hosting;
mod lifecycle;
mod pairing;
mod peer;
mod relay;
mod request;
mod state;

pub use lifecycle::run_headless;
#[cfg(linux_desktop)]
pub(crate) use lifecycle::start_local;
pub use request::call;
#[cfg(win_mac_desktop)]
pub(crate) use request::request_timeout;
#[cfg(win_mac_desktop)]
pub use request::{PIPE, call_here, call_here_with_wait, serve_pipe};

pub struct Options {
    pub key: PathBuf,
    /// In the service's helper: the lobby window is another process that
    /// may be closed (see `lobby_open`).
    pub service: bool,
    /// Put in the device list as "my computer" (tests).
    pub allow: Vec<EndpointId>,
    /// Answer LAN discovery and look for devices on the LAN.
    pub lan: bool,
    #[cfg(win_mac_desktop)]
    pub pipe: PipeConfig,
    #[cfg(win_mac_desktop)]
    /// Own the SudoVDA virtual display manager (true for helper/lobby/host; false for short-lived CLI/tests).
    pub manage_vdisplays: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Met {
    Lan,
    Code,
    Room,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Checking,
    Online { rtt_ms: f64, path: PathKind },
    Offline,
    /// Only a public relay between the two: they meet, but no video can flow.
    Unreachable,
    Refused(u8),
}

struct Peer {
    /// What it calls itself.
    name: String,
    /// Met this run, so known while the lobby is open even if not listed.
    met: Option<Met>,
    lan: Option<(SocketAddr, Instant)>,
    code_addrs: Vec<SocketAddr>,
    /// The token of its connection code, which this computer redeems.
    token: Option<[u8; 8]>,
    /// The other side's own relay its connection code points at, where the
    /// token is still to be brought (see the module comment).
    invite: Option<Vec<RelayUrl>>,
    /// Where it said it is reachable: its home relay's addresses.
    home: Vec<RelayUrl>,
    /// The direct address it was last connected at, either way: tried too,
    /// e.g. after this computer's endpoint changed ports (`renew`).
    reached_at: Option<SocketAddr>,
    /// Remote hints from a saved peer's current authenticated Meet, never written to Store.
    wan_hints: Option<MeetWanHints>,
    // Observed on independent viewer sockets, not validated by this node.
    view_hints: Vec<(SocketAddr, Instant)>,
    status: Status,
    rtt_filter: MeetRtt,
    /// When the current meet connection came up.
    since: Option<Instant>,
    /// The current uninterrupted public-only stretch, not the connection's age.
    public_since: Option<Instant>,
    conn: Option<Connection>,
    wake: Arc<Notify>,
    running: bool,
    ask: Ask,
    /// Its request was refused here; the next hello or welcome says so.
    say_no: bool,
    /// A second meet connection to it, over its self-hosted relay (`keep_loop`).
    keeper: Option<Keeper>,
    /// No new keeper before this: one is on its way, or the last one failed.
    keep_after: Option<Instant>,
    keep_wait: Duration,
    /// Bumped when a freshly pasted code supplies new addresses/relay/token so
    /// an in-flight dial or stale connection is dropped and redialed at once.
    redial: u64,
    /// It said it is a mobile device (phone or tablet) in its last hello or welcome.
    phone: bool,
    platform: u8,
    /// Hardware form factor (`proto::FORM_*`), from hello/welcome or LAN discovery.
    form: u8,
    /// App version reported in the peer's last hello or welcome (empty for older peers).
    version: String,
    /// When its newest own meet connection to this computer was welcomed:
    /// one later than the last answer on this computer's connection means it
    /// may have given that one up (`talk`).
    called: Option<Instant>,
    /// Last time we redialed a public-only lobby connection to move onto the
    /// peer's self-hosted relay.
    last_relay_upgrade: Option<Instant>,
    /// Last time LAN discovery kicked `peer_loop` to upgrade a relay-only
    /// (e.g. incoming server-side) lobby connection onto LAN direct.
    last_lan_upgrade: Option<Instant>,
}

/// A meet connection that only holds a path through a device's self-hosted
/// relay (it says no hello), so this computer stays at that relay.
struct Keeper {
    conn: Connection,
    /// The relay's addresses it was opened for.
    relay: Vec<RelayUrl>,
    since: Instant,
    /// Its path through the relay came up.
    held: bool,
}

// Refreshed by the normal ten-second hello. A stale or replaced Meet is never a source.
const MEET_WAN_HINT_TTL: Duration = Duration::from_secs(30);
pub(crate) const VIEW_HINT_TTL: Duration = Duration::from_secs(120);

struct MeetWanHints {
    source: iroh::endpoint::WeakConnectionHandle,
    received: Instant,
    last_probe: Option<(Instant, Vec<SocketAddr>)>,
    addrs: Vec<SocketAddr>,
}

struct Issued {
    token: [u8; 8],
    text: String,
    made: Instant,
    /// Unix seconds; told to the own relays.
    expires: u64,
    /// The device that used it; only that one may use it again.
    by: Option<EndpointId>,
}

/// A device controlling this computer: desktop sessions, shells, commands,
/// file copies, all under one permission and one bar. It ends when the last
/// one does; after a command or copy only once nothing more came for
/// `LINGER`, so an agent's commands one after another ask once.
struct Hosting {
    id: EndpointId,
    name: String,
    #[cfg(win_mac_desktop)]
    _bar: ctlbar::Bar,
    uses: u32,
    idle_since: Option<Instant>,
    /// 【断开】 was clicked: it ends as soon as nothing is running.
    cut: Arc<std::sync::atomic::AtomicBool>,
}

struct St {
    settings: Settings,
    store: Store,
    peers: BTreeMap<EndpointId, Peer>,
    codes: Vec<Issued>,
    batch: Option<crate::batch::ActiveBatch>,
    pending_enrolls: crate::batch::PendingEnrolls,
    /// The confirmation popup is up, for this device.
    asking: Option<String>,
    hosting: Option<Hosting>,
    /// Admitted terminal streams, excluding pooled connections and idle LINGER.
    active_terms: usize,
    /// Service mode: when the lobby last asked for a snapshot.
    lobby_seen: Option<Instant>,
    lobby_window: Option<String>,
    /// A lobby window that said it closes: its last snapshots do not count.
    closed_window: Option<String>,
    /// `lobby_open` as last acted on (`lobby_check`).
    lobby_was_open: bool,
    notice: Option<(u64, String)>,
    notice_seq: u64,
    /// Made "my computer" while no service is installed: suggest installing it.
    suggest: Option<String>,
    /// Per-relay outcome of the last guest-list send: true = ok, false = fail
    /// (by the relay's first address).
    relay_ok: BTreeMap<String, bool>,
    /// Per own relay (by its first address): whether it answered its last probe
    /// (`relay_watch_loop`): its round trip in ms, None when it did not answer.
    /// Missing: not probed yet.
    relay_up: BTreeMap<String, Option<u32>>,
    fallback: bool,
    /// Active reachable address for each multi-address own relay group (keyed
    /// by `g[0].to_string()`), so when `g[0]` (e.g. IPv6) fails we fail over to
    /// a working alternate address (e.g. `g[1]` IPv4) while keeping one
    /// endpoint connection per relay.
    relay_active: BTreeMap<String, RelayUrl>,
    /// Active hosting authorization carried across service handoff.
    handoff_host: Option<(EndpointId, String, Instant)>,
}

struct TermEntry {
    conn: tokio::sync::Mutex<Option<Connection>>,
    usage: Mutex<TermUsage>,
}

struct TermUsage {
    active_streams: usize,
    last_idle: Instant,
}

struct TermLease(Arc<TermEntry>);

impl Drop for TermLease {
    fn drop(&mut self) {
        let mut usage = self.0.usage.lock().unwrap();
        usage.active_streams -= 1;
        if usage.active_streams == 0 { usage.last_idle = Instant::now(); }
    }
}

struct Shared {
    opts: Options,
    #[cfg(all(windows, feature = "desktop"))]
    easytier: Arc<crate::plugin_easytier::Plugin>,
    files: crate::files::Host,
    #[cfg(windows)]
    pending_update: tokio::sync::Semaphore,
    secret: SecretKey,
    me: EndpointId,
    /// Replaced when IPv6 comes or goes (`renew`); see `ep()`.
    ep: std::sync::RwLock<Endpoint>,
    /// What `net::ipv6_detour` said when the endpoint was made.
    detoured: std::sync::atomic::AtomicBool,
    /// Meet connections open in either direction, to say goodbye on.
    meets: Mutex<Vec<Connection>>,
    generation: watch::Sender<u64>,
    lan_visibility: watch::Sender<bool>,
    st: Mutex<St>,
    repaint: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    rt: tokio::runtime::Handle,
    // Declared before the identity lock for the implicit drop path, too.
    #[cfg(target_os = "linux")]
    listener: Mutex<Option<crate::pipe::Listener>>,
    lock: Mutex<Option<net::IdLock>>,
    /// `Node::stop` was called: every loop ends.
    stopped: std::sync::atomic::AtomicBool,
    /// Going away: temporary devices are off the relay's guest list.
    leaving: std::sync::atomic::AtomicBool,
    /// One guest list on its way to the relay at a time, in order.
    sending_guests: tokio::sync::Mutex<()>,
    /// Something changed: `guests_loop` looks at once.
    guests_wake: Notify,
    /// The own relays whose watch asked for the guest list (`guests_loop`
    /// sends it even when unchanged).
    resync: Mutex<BTreeSet<Vec<RelayUrl>>>,
    /// The own relays with a watch open: they say when to send the guest
    /// list; the others get it every `GUEST_SYNC_EVERY` to hear of kicks.
    watching: Mutex<BTreeSet<Vec<RelayUrl>>>,
    /// Serializes bind/swap/close and relay edits. The value tracks the installed map,
    /// including public fallback, not the last settings request.
    applied_relays: tokio::sync::Mutex<Vec<RelayUrl>>,
    /// Wakes `fallback_loop` to probe the relays now (re-test, relay list changed).
    fallback_wake: Notify,
    #[cfg(win_mac_desktop)]
    /// Host virtual display manager (present when `opts.manage_vdisplays` is true).
    vdisplay: Option<crate::vdisplay::VirtualDisplayManager>,
    #[cfg(win_mac_desktop)]
    /// Host privacy screen controller (exclusive virtual display + physical displays off).
    privacy: crate::privacy::PrivacyController,
    /// Local loopback proxy for pooled `rc/term/1` CLI connections (`(addr, token)`).
    term_proxy: Mutex<Option<(SocketAddr, [u8; 32])>>,
    /// Only membership is globally locked; cold dials serialize per target.
    term_pool: Mutex<HashMap<EndpointId, Arc<TermEntry>>>,
    /// One additional reference per outbound file dial, held until its connection closes.
    outbound_files: Arc<()>,
}

#[derive(Clone)]
pub struct Node {
    sh: Arc<Shared>,
}

const CONNECT_WAIT: Duration = Duration::from_secs(10);
const CODE_LIFETIME: Duration = Duration::from_secs(3600);
#[cfg(win_mac_desktop)]
const ASK_WAIT: Duration = Duration::from_secs(30);

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex8(s: &str) -> Option<[u8; 8]> {
    let s = s.trim();
    if s.len() != 16 {
        return None;
    }
    let mut out = [0u8; 8];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
fn test_options() -> Options {
    #[cfg(win_mac_desktop)]
    return host::HostArgs::defaults().node_options(false);
    #[cfg(not(win_mac_desktop))]
    Options { key: PathBuf::new(), service: false, allow: Vec::new(), lan: true }
}

#[cfg(test)]
mod handoff_tests;
#[cfg(test)]
mod live;
#[cfg(test)]
mod meet_rtt_tests;
