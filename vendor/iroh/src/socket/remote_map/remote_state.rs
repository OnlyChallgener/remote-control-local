use std::{
    collections::{BTreeSet, VecDeque},
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::Poll,
};

use iroh_base::{EndpointId, TransportAddr};
use n0_error::StackResultExt;
use n0_future::{
    FuturesUnordered, FuturesUnorderedBounded, MaybeFuture, MergeUnbounded, Stream, StreamExt,
    boxed::BoxStream,
    future::{Boxed, now_or_never},
    task::JoinSet,
    time::{self, Duration, Instant, MissedTickBehavior},
};
use n0_watcher::Watcher;
use noq::{Closed, PathStats, PathStatus, WeakConnectionHandle};
use noq_proto::{PathError, PathEvent as NoqPathEvent, PathId, n0_nat_traversal};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::{SmallVec, smallvec};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, Level, Span, debug, error, event, info_span, instrument, trace, warn};

use self::path_state::RemotePathState;
pub(crate) use self::path_watcher::PathStateReceiver;
pub use self::{
    path_watcher::{Path, PathEvent, PathEventStream, PathList, PathListIter, PathListStream},
    remote_info::{RemoteInfo, TransportAddrInfo, TransportAddrUsage},
};
use super::{MappedAddrs, Source};
use crate::{
    address_lookup::{AddressLookupFailed, AddressLookupServices, Item as AddressLookupItem},
    endpoint::DirectAddr,
    socket::{
        Metrics as SocketMetrics, RELAY_PATH_MAX_IDLE_TIMEOUT, is_fast_failover_alpn,
        remote_map::remote_state::path_watcher::PathStateSender,
        transports::{self, OwnedTransmit, TransportsSender},
    },
};

mod path_state;
mod path_watcher;
mod remote_info;

/// How often to attempt holepunching.
///
/// If there have been no changes to the NAT address candidates, holepunching will not be
/// attempted more frequently than at this interval.
const HOLEPUNCH_ATTEMPTS_INTERVAL: Duration = Duration::from_secs(5);

/// remote-control patch (see PATCHES.md): bounded fast holepunch retries for connections
/// without a direct IP path (e.g. lobby connections with `fast_failover == false`), spaced
/// by [`HOLEPUNCH_ATTEMPTS_INTERVAL`] before falling back to [`UPGRADE_INTERVAL`].
const INITIAL_DIRECT_RETRIES: u8 = 3;

/// The latency at or under which we don't try to upgrade to a better path.
const GOOD_ENOUGH_LATENCY: Duration = Duration::from_millis(10);

// TODO: use this
// /// How long since the last activity we try to keep an established endpoint peering alive.
// ///
// /// It's also the idle time at which we stop doing QAD queries to keep NAT mappings alive.
// pub(super) const SESSION_ACTIVE_TIMEOUT: Duration = Duration::from_secs(45);

/// How often we try to upgrade to a better path.
///
/// Even if we have some non-relay route that works.
const UPGRADE_INTERVAL: Duration = Duration::from_secs(60);

/// The time after which an idle [`RemoteStateActor`] stops.
///
/// The actor only enters the idle state if no connections are active and no inbox senders exist
/// apart from the one stored in the endpoint map. Stopping and restarting the actor in this state
/// is not an issue; a timeout here serves the purpose of not stopping-and-recreating actors
/// in a high frequency, and to keep data about previous path around for subsequent connections.
const ACTOR_MAX_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// remote-control patch (see PATCHES.md): idle timeout for direct (IP) paths of
/// connections with fast failover ([`crate::endpoint::set_fast_failover_alpns`]).
///
/// noq only sends data on a backup path while no validated available path exists, so a
/// selected direct path that went dark held all traffic until it idled out (15 s). With
/// this, a direct path that receives nothing for this long is abandoned and the relay
/// path takes over. noq raises it to 3 * PTO on slow links. Other connections (an idle
/// lobby link on a phone) keep the default, which costs far less data and battery.
const DIRECT_PATH_MAX_IDLE_TIMEOUT: Duration = Duration::from_secs(2);

/// remote-control patch (see PATCHES.md): how often each path (direct and relay) of a
/// connection with fast failover is pinged.
///
/// The path idle timer only resets on packets received *on that path*, and noq puts ACKs
/// on the sender's selected path. When the two sides select different paths, the side
/// receiving data never sends anything back on the direct path by itself, so each side
/// pings its paths on a fixed beat to feed the other side's idle timer. Relay paths are
/// pinged too: a backup relay path otherwise only carries the 5 s heartbeat, and the path
/// selector (`rc_proto::select`) tells a dead path from a quiet one by packets received
/// on it within 1.5 s.
const PATH_PING_INTERVAL: Duration = Duration::from_millis(500);

/// remote-control patch (see PATCHES.md): how often the path selector is asked
/// again while a session connection (fast failover ALPN) exists
/// ([`RemoteStateActor::reselect`]). It only re-reads the stats already there
/// (ACK round trips, loss, the 500 ms direct path pings): no probes of its own.
const RESELECT_INTERVAL: Duration = Duration::from_secs(1);

/// remote-control patch: every this many [`RESELECT_INTERVAL`]s, client
/// connections reopen paths to relays of the remote they lost.
const RELAY_REOPEN_TICKS: u32 = 10;

/// remote-control patch: a path of a session (fast failover ALPN) that received
/// nothing for this long, while another of its paths did, is closed by the client
/// ([`RemoteStateActor::close_dead_paths`]). Each path is pinged every
/// [`PATH_PING_INTERVAL`], so it is dead. Closing it is what moves the packets that
/// were in flight on it to the other paths: noq declares them lost only when the path
/// goes (a relay path idles out after 30 s), and until then the streams stall behind
/// them although the data already goes another way. The relay path comes back with
/// the next [`RELAY_REOPEN_TICKS`] once the relay works again.
const DEAD_PATH_AFTER: Duration = Duration::from_secs(2);

// QUIC retransmits dropped Initials; a blocked transport must not retain them indefinitely.
const DATAGRAM_SEND_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_DATAGRAM_SEND_TASKS: usize = 16;

/// A stream of events from all paths for all connections.
///
/// The connection is identified using [`ConnId`].  The event `Err` variant happens when the
/// actor has lagged processing the events, which is rather critical for us.
type PathEvents = MergeUnbounded<
    Pin<Box<dyn Stream<Item = (ConnId, Result<NoqPathEvent, noq::Lagged>)> + Send + Sync>>,
>;

/// A stream of events of announced NAT traversal candidate addresses for all connections.
///
/// The connection is identified using [`ConnId`].
type AddrEvents = MergeUnbounded<
    Pin<
        Box<
            dyn Stream<Item = (ConnId, Result<n0_nat_traversal::Event, noq::Lagged>)> + Send + Sync,
        >,
    >,
>;

/// The state we need to know about a single remote endpoint.
///
/// This actor manages all connections to the remote endpoint.  It will trigger holepunching
/// and select the best path etc.
pub(super) struct RemoteStateActor {
    /// All connections we have to this remote endpoint.
    connections: FxHashMap<ConnId, ConnectionState>,
    /// State of the actor and hooks into the rest of the remote endpoint.
    ///
    /// This is on a separate struct so that we can have parallel mutable borrows to
    /// `connections` and `state`.
    state: State,
}

/// State of the [`RemoteStateActor`] and hooks into the rest of the remote endpoint.
struct State {
    /// The endpoint ID of the remote endpoint.
    endpoint_id: EndpointId,

    // Hooks into the rest of the Socket.
    //
    /// Metrics.
    metrics: Arc<SocketMetrics>,
    /// Our local addresses.
    ///
    /// These are our local addresses and any reflexive transport addresses.
    local_direct_addrs: n0_watcher::Direct<BTreeSet<DirectAddr>>,
    /// The mapped addresses for this endpoint.
    mapped_addrs: MappedAddrs,
    /// Address lookup service, cloned from the socket.
    address_lookup: AddressLookupServices,

    // Internal state - Noq Connections we are managing.
    //
    /// Notifications when connections are closed.
    connections_close: FuturesUnordered<OnClosed>,
    /// Events emitted by Noq about path changes, for all paths, all connections.
    path_events: PathEvents,
    /// A stream of events of announced NAT traversal candidate addresses for all connections.
    addr_events: AddrEvents,

    // Internal state - Holepunching and path state.
    //
    /// All possible paths we are aware of.
    ///
    /// These paths might be entirely impossible to use, since they are added by Address Lookup
    /// mechanisms.  The are only potentially usable.
    paths: RemotePathState,
    /// A successful round covers all connections; a failure only delays its initiator.
    last_holepunch: Option<HolepunchAttempt>,
    holepunch_retries: FxHashMap<ConnId, HolepunchAttempt>,

    /// The path we currently consider the preferred path to the remote endpoint.
    ///
    /// **We expect this path to work.** If we become aware this path is broken then it is
    /// set back to `None`.  Having a selected path does not mean we may not be able to get
    /// a better path: e.g. when the selected path is a relay path we still need to trigger
    /// holepunching regularly.
    ///
    /// We only select a path once the path is functional in Noq.
    selected_path: Option<transports::FourTuple>,
    /// Time at which we should schedule the next holepunch attempt.
    scheduled_holepunch: Option<Instant>,
    /// remote-control patch (see PATCHES.md): remaining bounded initial fast holepunch
    /// retries while a client connection has no direct IP path.
    direct_retries_left: u8,
    /// When to next attempt opening paths in [`Self::pending_open_paths`].
    scheduled_open_path: Option<Instant>,
    /// Paths which we still need to open.
    ///
    /// They failed to open because we did not have enough CIDs issued by the remote.
    pending_open_paths: VecDeque<transports::FourTuple>,
    /// remote-control patch: explicit transport addresses supplied by the most recent
    /// `ResolveRemote` call so QUIC Initial packets for a new connection also fan out
    /// to freshly supplied addresses even while an older connection holds `selected_path`.
    last_resolve_addrs: SmallVec<[transports::Addr; 8]>,

    // Internal state - address lookup
    //
    /// Stream of Address Lookup results, or always pending if Address Lookup is not running.
    address_lookup_stream: Option<BoxStream<Result<AddressLookupItem, AddressLookupFailed>>>,

    /// The path selector used to pick the preferred path among the candidates.
    path_selector: Arc<dyn PathSelector>,
}

impl RemoteStateActor {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        endpoint_id: EndpointId,
        local_direct_addrs: n0_watcher::Direct<BTreeSet<DirectAddr>>,
        mapped_addrs: MappedAddrs,
        metrics: Arc<SocketMetrics>,
        address_lookup: AddressLookupServices,
        path_selector: Arc<dyn PathSelector>,
    ) -> Self {
        Self {
            connections: FxHashMap::default(),
            state: State {
                endpoint_id,
                metrics: metrics.clone(),
                local_direct_addrs,
                mapped_addrs,
                address_lookup,
                connections_close: Default::default(),
                path_events: Default::default(),
                addr_events: Default::default(),
                paths: RemotePathState::new(metrics),
                last_holepunch: None,
                holepunch_retries: Default::default(),
                selected_path: Default::default(),
                scheduled_holepunch: None,
                direct_retries_left: 0,
                scheduled_open_path: None,
                pending_open_paths: VecDeque::new(),
                last_resolve_addrs: SmallVec::new(),
                address_lookup_stream: None,
                path_selector,
            },
        }
    }

    pub(super) fn start(
        self,
        initial_msgs: Vec<RemoteStateMessage>,
        tasks: &mut JoinSet<(EndpointId, Vec<RemoteStateMessage>)>,
        shutdown_token: CancellationToken,
        parent_span: Span,
    ) -> mpsc::Sender<RemoteStateMessage> {
        let (tx, rx) = mpsc::channel(16);
        let endpoint_id = self.state.endpoint_id;

        // Ideally we'd use the endpoint span as parent.  We'd have to plug that span into
        // here somehow.  Instead we have no parent and explicitly set the me attribute.  If
        // we don't explicitly set a span we get the spans from whatever call happens to
        // first create the actor, which is often very confusing as it then keeps those
        // spans for all logging of the actor.
        tasks.spawn(
            self.run(initial_msgs, rx, shutdown_token)
                .instrument(info_span!(
                    parent: parent_span,
                    "RemoteStateActor",
                    remote = %endpoint_id.fmt_short(),
                )),
        );
        tx
    }

    /// Runs the main loop of the actor.
    async fn run(
        mut self,
        initial_msgs: Vec<RemoteStateMessage>,
        mut inbox: mpsc::Receiver<RemoteStateMessage>,
        shutdown_token: CancellationToken,
    ) -> (EndpointId, Vec<RemoteStateMessage>) {
        trace!("actor started");
        let mut send_tasks = FuturesUnorderedBounded::new(MAX_DATAGRAM_SEND_TASKS);
        for msg in initial_msgs {
            self.handle_message(msg, &mut send_tasks);
        }
        let idle_timeout = time::sleep(ACTOR_MAX_IDLE_TIMEOUT);
        n0_future::pin!(idle_timeout);

        let check_connections = time::interval(UPGRADE_INTERVAL);
        n0_future::pin!(check_connections);

        let mut path_ping = time::interval(PATH_PING_INTERVAL);
        // Only ticks while a connection has fast failover: no burst after a quiet spell.
        path_ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        n0_future::pin!(path_ping);

        let mut reselect = time::interval(RESELECT_INTERVAL);
        reselect.set_missed_tick_behavior(MissedTickBehavior::Delay);
        n0_future::pin!(reselect);
        let mut reselect_ticks: u32 = 0;

        loop {
            let scheduled_path_open = match self.state.scheduled_open_path {
                Some(when) => MaybeFuture::Some(time::sleep_until(when)),
                None => MaybeFuture::None,
            };
            n0_future::pin!(scheduled_path_open);
            let scheduled_hp = match self.state.scheduled_holepunch {
                Some(when) => MaybeFuture::Some(time::sleep_until(when)),
                None => MaybeFuture::None,
            };
            n0_future::pin!(scheduled_hp);
            if !self.is_idle(&inbox) {
                idle_timeout
                    .as_mut()
                    .reset(Instant::now() + ACTOR_MAX_IDLE_TIMEOUT);
            }

            tokio::select! {
                biased;

                _ = shutdown_token.cancelled() => {
                    trace!("actor cancelled");
                    break;
                }
                Some(()) = send_tasks.next(), if !send_tasks.is_empty() => {}
                msg = inbox.recv() => {
                    match msg {
                        Some(msg) => self.handle_message(msg, &mut send_tasks),
                        None => break,
                    }
                }
                Some((id, evt)) = self.state.path_events.next() => {
                    self.handle_path_event(id, evt);
                }
                Some((id, evt)) = self.state.addr_events.next() => {
                    trace!(?id, ?evt, "remote addrs updated, triggering holepunching");
                    self.trigger_holepunching();
                }
                Some((conn_id, closed)) = self.state.connections_close.next(), if !self.state.connections_close.is_empty() => {
                    self.handle_connection_close(conn_id, closed);
                }
                res = self.state.local_direct_addrs.updated() => {
                    if let Err(n0_watcher::Disconnected) = res {
                        trace!("direct address watcher disconnected, shutting down");
                        break;
                    }
                    self.update_local_direct_address();
                    trace!("local addrs updated, triggering holepunching");
                    self.trigger_holepunching();
                }
                _ = &mut scheduled_path_open => {
                    trace!("triggering scheduled path_open");
                    self.state.scheduled_open_path = None;
                    let mut addrs = std::mem::take(&mut self.state.pending_open_paths);
                    while let Some(addr) = addrs.pop_front() {
                        self.open_path_on_all_conns(&addr);
                    }
                }
                _ = &mut scheduled_hp => {
                    trace!("triggering scheduled holepunching");
                    self.state.scheduled_holepunch = None;
                    self.trigger_holepunching();
                }
                Some(item) = maybe_next(self.state.address_lookup_stream.as_mut()), if self.state.address_lookup_stream.is_some() => {
                    self.state.handle_address_lookup_item(item);
                }
                _ = check_connections.tick() => {
                    self.check_connections();
                }
                _ = path_ping.tick(), if self.connections.values().any(|c| c.fast_failover) => {
                    self.ping_paths();
                }
                // Sessions only: a lobby-only or server-only remote keeps event-driven selection.
                _ = reselect.tick(), if self.connections.values().any(|c| c.fast_failover && c.is_client) => {
                    reselect_ticks = reselect_ticks.wrapping_add(1);
                    self.reselect(reselect_ticks);
                }
                _ = &mut idle_timeout => {
                    if self.is_idle(&inbox) {
                        trace!("idle timeout expired and still idle: terminate actor");
                        break;
                    } else {
                        // Seems like we weren't really idle, so we reset
                        idle_timeout.as_mut().reset(Instant::now() + ACTOR_MAX_IDLE_TIMEOUT);
                    }
                }
            }
        }

        inbox.close();
        // There might be a race between checking `inbox.is_empty()` and `inbox.close()`,
        // so we pull out all messages that are left over.
        let mut leftover_msgs = Vec::with_capacity(inbox.len());
        inbox.recv_many(&mut leftover_msgs, inbox.len()).await;

        trace!("actor terminating");
        (self.state.endpoint_id, leftover_msgs)
    }

    /// Returns `true` if the actor is fully idle.
    fn is_idle(&self, inbox: &mpsc::Receiver<RemoteStateMessage>) -> bool {
        self.connections.is_empty()
            && inbox.is_empty()
            && self.state.paths.resolve_requests_is_empty()
    }

    /// Handles an actor message.
    #[instrument(skip(self))]
    fn handle_message(
        &mut self,
        msg: RemoteStateMessage,
        send_tasks: &mut FuturesUnorderedBounded<Boxed<()>>,
    ) {
        match msg {
            RemoteStateMessage::SendDatagram(sender, transmit) => {
                self.state
                    .handle_msg_send_datagram(sender, transmit, send_tasks);
            }
            RemoteStateMessage::AddConnection(handle, tx) => {
                self.handle_msg_add_connection(handle, tx);
            }
            RemoteStateMessage::ResolveRemote(addrs, tx) => {
                self.state.handle_msg_resolve_remote(addrs, tx);
            }
            RemoteStateMessage::RemoteInfo(tx) => {
                let addrs = self.state.paths.to_remote_addrs();
                let info = RemoteInfo {
                    endpoint_id: self.state.endpoint_id,
                    addrs,
                };
                tx.send(info).ok();
            }
            RemoteStateMessage::NetworkChange { is_major } => {
                self.handle_msg_network_change(is_major);
            }
            RemoteStateMessage::TryDirectAddr(addr) => {
                self.handle_msg_try_direct_addr(addr);
            }
            RemoteStateMessage::ClearIpAddrs(tx) => {
                self.handle_msg_clear_ip_addrs(tx);
            }
            RemoteStateMessage::NominatePath {
                conn_id,
                active_path_id,
                keep_backup_path_id,
                reply,
            } => {
                let ok = self.handle_msg_nominate_path(
                    ConnId(conn_id),
                    active_path_id,
                    keep_backup_path_id,
                );
                let _ = reply.send(ok);
            }
        }
    }

    /// remote-control patch (see PATCHES.md): returns whether any active client connection
    /// managed by this actor currently lacks a direct IP path.
    fn has_client_without_ip(&self) -> bool {
        self.connections.values().any(|c| {
            c.handle.upgrade().is_some_and(|conn| {
                conn.side().is_client() && conn.close_reason().is_none()
            }) && !c.paths.values().any(|a| a.is_ip())
        })
    }

    /// Handles [`RemoteStateMessage::AddConnection`].
    ///
    /// Error returns are fatal and kill the actor.
    fn handle_msg_add_connection(
        &mut self,
        conn: noq::Connection,
        tx: oneshot::Sender<PathStateReceiver>,
    ) {
        let (path_state_sender, path_state_receiver) = PathStateSender::new();
        self.state.metrics.num_conns_opened.inc();
        // Remove any conflicting stable_ids from the local state.
        let conn_id = ConnId(conn.stable_id());
        self.connections.remove(&conn_id);

        // Hook up paths, NAT addresses and connection closed event streams.
        self.state
            .path_events
            .push(Box::pin(conn.path_events().map(move |evt| (conn_id, evt))));
        self.state.addr_events.push(Box::pin(
            conn.nat_traversal_updates().map(move |evt| (conn_id, evt)),
        ));
        self.state.connections_close.push(OnClosed::new(&conn));

        // Add local addrs to the connection
        let local_addrs = self.state.local_candidates();
        update_qnt_candidates(&conn, &local_addrs);

        // Store the connection
        let fast = is_fast_failover_alpn(alpn_of(&conn).as_deref());
        let is_client = conn.side().is_client();
        let conn_state = self
            .connections
            .entry(conn_id)
            .insert_entry(ConnectionState {
                handle: conn.weak_handle(),
                path_state: path_state_sender,
                paths: Default::default(),
                closing_paths: Default::default(),
                has_been_direct: false,
                heard: Default::default(),
                fast_failover: fast,
                is_client,
                _fast_guard: fast.then(crate::socket::FastConnGuard::new),
                nominated: None,
            })
            .into_mut();

        // Store PathId(0), set path_status and select best path, check if holepunching
        // is needed.
        if let Some(path) = conn.path(PathId::ZERO) {
            let path_remote = self
                .state
                .register_and_configure_path(conn_id, conn_state, &path);

            // remote-control patch (see PATCHES.md): also when the first path is
            // a relay. A remote can be at more than one relay (its public home
            // and a self-hosted one), and the first packets often arrive over
            // the public one; without this the other relay never got a path.
            if path_remote.is_some() && is_client {
                // We may have raced this with a relay address.  Try and add any
                // relay addresses we have back.
                let relays = self.state.relay_candidates(fast);
                for open_addr in relays {
                    self.state
                        .open_path_on_conn(conn_id, conn_state, &conn, &open_addr);
                }
            }
        }
        if is_client && !conn_state.paths.values().any(|a| a.is_ip()) {
            self.state.direct_retries_left = INITIAL_DIRECT_RETRIES;
        }
        self.trigger_holepunching();
        self.select_path();
        tx.send(path_state_receiver).ok();
    }

    /// remote-control patch (see PATCHES.md): asks the path selector again on a
    /// fixed beat, not only when a path opens or closes, so a path whose round
    /// trip or loss changed (a direct path that just opened and has few samples,
    /// a relay that got slow) wins or loses within a second.
    ///
    /// Every [`RELAY_REOPEN_TICKS`] ticks a client connection also reopens paths
    /// to the remote's relays it has none to (a relay that was down and is back),
    /// and a connection with fast failover that has no direct path tries
    /// holepunching again (rate-limited by [`HOLEPUNCH_ATTEMPTS_INTERVAL`]).
    fn reselect(&mut self, tick: u32) {
        self.close_dead_paths();
        let picked = {
            let ctx = PathSelectionContext::new(
                self.state.selected_path.as_ref(),
                &self.connections,
                self.state.endpoint_id,
            );
            self.state.path_selector.select(&ctx).selected().cloned()
        };
        if let Some(addr) = picked
            && self.state.selected_path.as_ref() != Some(&addr)
        {
            let prev_remote = self.state.selected_path.replace(addr.clone());
            event!(
                target: "iroh::_events::path::selected",
                Level::DEBUG,
                remote = %self.state.endpoint_id.fmt_short(),
                network_path = %addr,
                prev_network_path = %prev_remote.map(|p| format!("{p}")).unwrap_or("None".to_string()),
            );
            self.apply_selected_path();
        }
        if tick % RELAY_REOPEN_TICKS == 0 {
            let relays = self.state.relay_candidates(true);
            // Sessions only: an idle lobby link does not keep knocking on a relay.
            for (conn_id, conn_state) in self.connections.iter().filter(|(_, c)| c.fast_failover) {
                let Some(conn) = conn_state.handle.upgrade() else {
                    continue;
                };
                for open_addr in &relays {
                    self.state
                        .open_path_on_conn(*conn_id, conn_state, &conn, open_addr);
                }
            }
        }
        let no_direct = self
            .connections
            .values()
            .any(|c| c.fast_failover && !c.paths.values().any(|a| a.is_ip()));
        if no_direct {
            self.trigger_holepunching();
        }
    }

    /// Only the client closes dead session paths; see [`DEAD_PATH_AFTER`].
    /// Never the last path that heard something: with nothing else alive the
    /// connection waits for its idle timeout as before.
    fn close_dead_paths(&mut self) {
        let now = Instant::now();
        for conn_state in self.connections.values_mut().filter(|c| c.fast_failover && c.is_client) {
            let Some(conn) = conn_state.handle.upgrade() else {
                continue;
            };
            let mut dead = Vec::new();
            let mut alive = 0usize;
            for path_id in conn_state.paths.keys() {
                if conn_state.closing_paths.contains(path_id) {
                    continue;
                }
                let Some(stats) = conn.path_stats(*path_id) else {
                    continue;
                };
                let rx = stats.udp_rx.datagrams;
                let seen = conn_state.heard.entry(*path_id).or_insert((rx, now));
                if seen.0 != rx {
                    *seen = (rx, now);
                }
                if now.duration_since(seen.1) >= DEAD_PATH_AFTER {
                    dead.push(*path_id);
                } else {
                    alive += 1;
                }
            }
            let paths = &conn_state.paths;
            conn_state.heard.retain(|id, _| paths.contains_key(id));
            if alive == 0 {
                continue;
            }
            for path_id in dead {
                if let Some(path) = conn.path(path_id) {
                    debug!(%path_id, network_path = ?conn_state.paths.get(&path_id), "closing a dead path");
                    if matches!(
                        path.close(),
                        Ok(()) | Err(noq_proto::ClosePathError::ClosedPath)
                    ) {
                        conn_state.closing_paths.insert(path_id);
                    }
                }
            }
        }
    }

    /// Pings every open path of the connections with fast failover; see
    /// [`PATH_PING_INTERVAL`].
    fn ping_paths(&self) {
        for conn in self.connections.values().filter(|c| c.fast_failover) {
            let Some(noq_conn) = conn.handle.upgrade() else {
                continue;
            };
            for path_id in conn.paths.keys() {
                if let Some(path) = noq_conn.path(*path_id) {
                    path.ping().ok();
                }
            }
        }
    }

    /// Handles [`RemoteStateMessage::NetworkChange`].
    fn handle_msg_network_change(&mut self, is_major: bool) {
        // Ping all the paths so loss-detection starts ASAP.
        for conn in self.connections.values() {
            if let Some(noq_conn) = conn.handle.upgrade() {
                for (path_id, addr) in &conn.paths {
                    if let Some(path) = noq_conn.path(*path_id) {
                        // Ping the current path
                        if let Err(err) = path.ping() {
                            warn!(%err, %path_id, ?addr, "failed to ping path");
                        }
                    }
                }
            }
        }

        let backing_off = !self.state.holepunch_retries.is_empty();
        if backing_off {
            self.state.holepunch_retries.clear();
            self.state.scheduled_holepunch = None;
        }
        if is_major && self.has_client_without_ip() {
            self.state.direct_retries_left = INITIAL_DIRECT_RETRIES;
        }
        if is_major || backing_off {
            self.trigger_holepunching();
        }
    }

    /// remote-control patch (see PATCHES.md): handles [`RemoteStateMessage::TryDirectAddr`].
    ///
    /// Records a newly discovered direct IP address (e.g. from LAN discovery) and opens a
    /// path to it on all live client connections immediately.
    fn handle_msg_try_direct_addr(&mut self, addr: SocketAddr) {
        let transport_addr = transports::Addr::Ip(addr);
        self.state
            .paths
            .insert_multiple(std::iter::once(transport_addr.clone()), Source::App);
        let open_addr = transports::FourTuple::from_remote(transport_addr);
        self.open_path_on_all_conns(&open_addr);
        if self.has_client_without_ip() && self.state.direct_retries_left == 0 {
            self.state.direct_retries_left = INITIAL_DIRECT_RETRIES;
        }
    }

    /// remote-control patch (see PATCHES.md): handles [`RemoteStateMessage::ClearIpAddrs`].
    ///
    /// Drops all non-open IP paths so stale direct addresses cannot keep receiving QUIC
    /// Initial packets during a relay-only retry on the same endpoint.
    fn handle_msg_clear_ip_addrs(&mut self, tx: oneshot::Sender<()>) {
        self.state.paths.clear_inactive_ip_paths();
        if self
            .state
            .selected_path
            .as_ref()
            .is_some_and(|p| p.is_ip() && !self.state.paths.is_open(&p.remote()))
        {
            self.state.selected_path = None;
        }
        self.state
            .pending_open_paths
            .retain(|p| !p.is_ip() || self.state.paths.is_open(&p.remote()));
        self.state
            .last_resolve_addrs
            .retain(|a| !matches!(a, transports::Addr::Ip(_)) || self.state.paths.is_open(a));
        let _ = tx.send(());
    }

    /// remote-control patch: applies a connection-scoped path nomination on a `fast_failover`
    /// connection, setting `active_path_id` to `Available` and all other open paths to `Backup`
    /// without disturbing sibling connections or closing `keep_backup_path_id`.
    fn handle_msg_nominate_path(
        &mut self,
        conn_id: ConnId,
        active_path_id: PathId,
        keep_backup_path_id: Option<PathId>,
    ) -> bool {
        let Some(conn_state) = self.connections.get_mut(&conn_id) else {
            return false;
        };
        if !conn_state.fast_failover || conn_state.closing_paths.contains(&active_path_id) {
            return false;
        }
        let Some(active_4tuple) = conn_state.paths.get(&active_path_id).cloned() else {
            return false;
        };
        let Some(conn) = conn_state.handle.upgrade() else {
            return false;
        };
        // The actor cache may outlive the QUIC path. Promote the actual target
        // before altering the old route or acknowledging this nomination.
        let promoted = conn.path(active_path_id).map(|p| p.set_status(PathStatus::Available));
        commit_activated_nomination(promoted, || {
            conn_state.nominated = Some((active_path_id, keep_backup_path_id));
            for &path_id in conn_state.paths.keys() {
                if path_id != active_path_id && !conn_state.closing_paths.contains(&path_id)
                    && let Some(path) = conn.path(path_id)
                {
                    // A sibling can concurrently disappear; the target succeeded.
                    let _ = path.set_status(PathStatus::Backup);
                }
            }
            conn_state.path_state.record_selected(&active_4tuple);
        })
    }

    fn handle_connection_close(&mut self, conn_id: ConnId, closed: Closed) {
        event!(
            target: "iroh::_events::conn::closed",
            Level::DEBUG,
            %conn_id,
            remote_id = %self.state.endpoint_id.fmt_short(),
            reason=?closed.reason,
        );

        if let Some(conn_state) = self.connections.remove(&conn_id) {
            self.state.metrics.num_conns_closed.inc();
            conn_state.path_state.close(closed);
            let remaining = self.connections.values().flat_map(|state| state.paths.values());
            abandon_closed_connection_paths(&mut self.state.paths, conn_state.paths.values(), remaining);
        }
        let had_retry = self.state.holepunch_retries.remove(&conn_id).is_some();
        if self.connections.is_empty() {
            trace!("last connection closed - clearing selected_path");
            self.state.selected_path = None;
            self.state.direct_retries_left = 0;
            self.state.last_holepunch = None;
            self.state.scheduled_holepunch = None;
        } else {
            if !self.connections.values().any(|c| c.fast_failover)
                && let Some(transports::FourTuple::Relay {
                    url,
                    endpoint_id,
                    carrier: transports::RelayCarrier::Udp,
                }) = self.state.selected_path.clone()
            {
                self.state.selected_path = Some(transports::FourTuple::Relay {
                    url,
                    endpoint_id,
                    carrier: transports::RelayCarrier::Ws,
                });
                self.apply_selected_path();
            }
            if had_retry {
                self.state.scheduled_holepunch = None;
                self.trigger_holepunching();
            }
        }
    }

    /// Updates the local [`DirectAddr`]s to all connections.
    ///
    /// Each connection needs to have the local direct addresses to use as QNT address
    /// candidates.
    fn update_local_direct_address(&mut self) {
        let local_addrs = self.state.local_candidates();
        for conn in self.connections.values().filter_map(|s| s.handle.upgrade()) {
            update_qnt_candidates(&conn, &local_addrs);
        }
        // todo: trace
    }

    /// Triggers holepunching to the remote endpoint.
    ///
    /// This will manage the entire process of holepunching with the remote endpoint.
    ///
    /// - Prefer the oldest client with usable candidates that is ready to try.
    ///   - Both endpoints may initiate holepunching if both have a client connection.
    ///   - Any opened paths are opened on all other connections without holepunching.
    /// - If there are no changes in local or remote candidate addresses since the
    ///   last attempt **and** there was a recent attempt, a trigger_holepunching call
    ///   will be scheduled instead.
    fn trigger_holepunching(&mut self) {
        if self.connections.is_empty() {
            trace!("not holepunching: no connections");
            return;
        }

        let clients = self
            .connections
            .iter()
            .filter_map(|(id, state)| state.handle.upgrade().map(|conn| (*id, conn)))
            .filter(|(_, conn)| conn.side().is_client() && conn.close_reason().is_none())
            .collect();
        let initiators =
            holepunch_initiators(clients, |conn| match conn.get_remote_nat_traversal_addresses() {
                Ok(addrs) => Some(
                    addrs
                        .into_iter()
                        .map(|addr| SocketAddr::new(addr.ip().to_canonical(), addr.port()))
                        .collect(),
                ),
                Err(err) => {
                    debug!("failed to get nat candidate addresses: {err:#}");
                    None
                }
            });

        let mut earliest = None;
        for (conn_id, conn, remote_candidates) in initiators {
            let local_candidates = self.state.local_candidates();
            let next = |last: &HolepunchAttempt| {
                last.next_attempt(conn_id, &local_candidates, &remote_candidates)
            };
            let retry = self.state.holepunch_retries.get(&conn_id);
            let retry_at = retry.and_then(next);
            let next_hp = self.state.last_holepunch.as_ref().and_then(next).max(retry_at);
            if let Some(at) = next_hp.filter(|at| *at > Instant::now()) {
                earliest = Some(earliest.map_or(at, |t: Instant| t.min(at)));
                continue;
            }

            let retry_delay = retry.filter(|_| retry_at.is_some()).map_or(Duration::ZERO, |r| r.retry_delay);
            self.state.holepunch_retries.remove(&conn_id);
            match self.state.do_holepunching(conn_id, conn, local_candidates, remote_candidates, retry_delay) {
                HolepunchOutcome::Closed => continue,
                HolepunchOutcome::Skipped => {
                    if let Some(r) = self.state.holepunch_retries.get(&conn_id) {
                        let at = r.when + r.retry_delay;
                        earliest = Some(earliest.map_or(at, |t| t.min(at)));
                    }
                }
                HolepunchOutcome::Started(when) => {
                    self.state.scheduled_holepunch = None;
                    let has_client_without_ip = self.has_client_without_ip();
                    schedule_next_direct_retry(
                        &mut self.state.direct_retries_left,
                        &mut self.state.scheduled_holepunch,
                        has_client_without_ip,
                        when,
                    );
                    return;
                }
            }
        }
        self.state.scheduled_holepunch = earliest;
    }

    #[instrument(skip(self))]
    fn handle_path_event(&mut self, conn_id: ConnId, event: Result<NoqPathEvent, noq::Lagged>) {
        let Ok(event) = event else {
            warn!("missed a PathEvent, RemoteStateActor lagging");
            // TODO: Is it possible to recover using the sync APIs to figure out what the
            //    state of the connection and it's paths are?
            return;
        };
        let Some(conn_state) = self.connections.get_mut(&conn_id) else {
            trace!("event for removed connection");
            return;
        };
        let Some(conn) = conn_state.handle.upgrade() else {
            trace!("event for closed connection");
            return;
        };
        trace!("path event");
        match event {
            NoqPathEvent::Established { id: path_id, .. } => {
                let Some(path) = conn.path(path_id) else {
                    trace!("path open event for unknown path");
                    return;
                };

                self.state
                    .register_and_configure_path(conn_id, conn_state, &path);
                self.select_path();
            }
            NoqPathEvent::Abandoned { id, reason, .. } => {
                // Remove abandoned path from the conn state.
                let Some(network_path) = conn_state.remove_path(&id, &conn) else {
                    debug!(%id, "path not in path_id_map");
                    return;
                };

                // We track all known remote addresses for the peer in `State::paths`. The
                // paths are tracked by remote address only (we ignore the local
                // IP). Therefore, we mark a remote addr as abandoned in the remote-global
                // state only once no connections have any path to that remote addr.
                abandon_unused_remote_path(
                    &mut self.state.paths,
                    &network_path.remote(),
                    self.connections.values().flat_map(|state| state.paths.values()),
                );

                event!(
                    target: "iroh::_events::path::abandoned",
                    Level::DEBUG,
                    remote = %self.state.endpoint_id.fmt_short(),
                    %conn_id,
                    path_id = %id,
                    %network_path,
                    ?reason
                );

                // If the remote closed our selected path, select a new one.
                self.select_path();
            }
            NoqPathEvent::Discarded { id, path_stats, .. } => {
                trace!(%id, ?path_stats, "path discarded");
            }
            NoqPathEvent::RemoteStatus { .. } | NoqPathEvent::ObservedAddr { .. } => {
                // Nothing to do for these events.
            }
            _ => {
                // We expect to keep noq and iroh in sync in all test setups, but in production it's totally possible
                // that iroh itself is linked against a newer version of noq with additional events we don't yet
                // know how to handle.
                #[cfg(test)]
                panic!("Unhandled path event: {event:?}");
            }
        }
    }

    /// Selects the preferred path by invoking the configured [`PathSelector`].
    ///
    /// The selected path is added to any connections which do not yet have it.  Any unused
    /// direct paths are closed for all connections.
    #[instrument(skip_all)]
    fn select_path(&mut self) {
        let current_path = self.state.selected_path.as_ref();
        let selected_addr = {
            let ctx = PathSelectionContext::new(current_path, &self.connections, self.state.endpoint_id);
            self.state.path_selector.select(&ctx).selected().cloned()
        };

        if let Some(addr) = selected_addr
            && self.state.selected_path.as_ref() != Some(&addr)
        {
            let prev_remote = self.state.selected_path.replace(addr.clone());
            event!(
                target: "iroh::_events::path::selected",
                Level::DEBUG,
                remote = %self.state.endpoint_id.fmt_short(),
                network_path = %addr,
                prev_network_path = %prev_remote.map(|p| format!("{p}")).unwrap_or("None".to_string()),
            );
        } else {
            trace!(?current_path, "keeping current path");
        }

        self.apply_selected_path();
    }

    /// Propagates a change of [`State::selected_path`] to noq.
    ///
    /// Iterates over all connections and applies the selected path as follows:
    /// - Closes non-selected IP paths (but keeps one IP path open still)
    /// - Sets all non-selected paths to [`PathStatus::Backup`]
    /// - Opens the selected path if it does not exist on the connection
    /// - Sets the selected path to [`PathStatus::Available`]
    fn apply_selected_path(&mut self) {
        let Some(selected) = self.state.selected_path.clone() else {
            // We can't open the selected path on all paths if we don't have one yet.  And
            // we can't close all "unselected" paths either, because we don't know which one
            // is selected.
            return;
        };

        for (conn_id, conn_state) in self.connections.iter_mut() {
            let Some(conn) = conn_state.handle.upgrade() else {
                continue;
            };
            if let Some((active_id, _)) = conn_state.nominated {
                if conn_state.paths.contains_key(&active_id)
                    && !conn_state.closing_paths.contains(&active_id)
                {
                    continue;
                }
                conn_state.nominated = None;
            }
            // When `conn_state.nominated` is `None` (initial startup or after a nominated path
            // died), let the server fall back to `apply_selected_path` so it never gets stuck
            // with every path in Backup; `is_client` below still prevents server-side path closing.
            let effective = self
                .state
                .effective_selected_for_conn(conn_state.fast_failover)
                .unwrap_or_else(|| selected.clone());

            let is_client = conn.side().is_client();
            let effective = if !is_client && !conn_state.paths.values().any(|ft| ft == &effective) {
                // Peer-level `effective` is absent on this server connection (e.g. a sibling
                // connection uses a different path); pick the best non-closing path on this
                // connection so it never stays with every path in Backup and no selected path.
                let Some(fallback) = conn_state
                    .paths
                    .iter()
                    .filter(|(pid, _)| !conn_state.closing_paths.contains(pid))
                    .min_by_key(|(pid, ft)| (ft.is_relay(), conn.path_stats(**pid).map(|s| s.rtt), **pid))
                    .map(|(_, ft)| ft.clone())
                else {
                    continue;
                };
                fallback
            } else {
                effective
            };

            // Open path if it doesn't exist yet.
            self.state
                .open_path_on_conn(*conn_id, conn_state, &conn, &effective);

            // remote-control patch (see PATCHES.md): pick the single live (non-closing)
            // IP path to keep before closing redundant IP paths. Otherwise closing paths
            // in a loop while checking `paths.len() > 1` (which only shrinks on async
            // `NoqPathEvent::Abandoned`) closes every direct IP path when relay is selected.
            let keep_ip_id = if is_client {
                select_ip_path_to_keep(
                    &conn_state.paths,
                    &conn_state.closing_paths,
                    &effective,
                    |path_id| conn.path_stats(path_id).map(|stats| stats.rtt),
                )
            } else {
                None
            };

            let paths = &conn_state.paths;
            let closing_paths = &mut conn_state.closing_paths;
            for (path_id, path_fourtuple) in paths.iter() {
                if closing_paths.contains(path_id) {
                    continue;
                }
                let Some(path) = conn.path(*path_id) else {
                    continue;
                };

                // Closes redundant IP paths so that at most one remains per connection.
                //
                // Relay and custom paths are kept open. Only the client closes paths,
                // to avoid the client and server independently closing different paths
                // and racing to abandon the last one.
                if is_client
                    && should_close_ip_path(*path_id, path_fourtuple, &effective, keep_ip_id)
                {
                    trace!(?path_fourtuple, %conn_id, %path_id, "closing direct path");
                    match path.close() {
                        Err(noq_proto::ClosePathError::MultipathNotNegotiated) => {
                            error!("multipath not negotiated");
                        }
                        Err(noq_proto::ClosePathError::LastOpenPath) => {
                            error!("could not close last open path");
                        }
                        Err(noq_proto::ClosePathError::ClosedPath) => {
                            // We already closed this.
                            closing_paths.insert(*path_id);
                        }
                        Ok(()) => {
                            closing_paths.insert(*path_id);
                        }
                    }
                    continue;
                }

                // Set path status: The selected path for this connection becomes Available,
                // all other paths become Backup.
                let status = if path_fourtuple == &effective {
                    PathStatus::Available
                } else {
                    PathStatus::Backup
                };
                match path.set_status(status) {
                    Err(error) => warn!(?error, network_path = ?path_fourtuple, ?status, "set_status failed"),
                    Ok(prev_status) if prev_status != status => {
                        event!(
                            target: "iroh::_events::path::set_status",
                            Level::DEBUG,
                            remote = %self.state.endpoint_id.fmt_short(),
                            %conn_id,
                            path_id = %path.id(),
                            network_path = %path_fourtuple,
                            ?status,
                            ?prev_status,
                        );
                    }
                    Ok(_) => {}
                }
            }

            // Record the new selected path in the path watcher.
            conn_state.path_state.record_selected(&effective);
        }
    }

    fn open_path_on_all_conns(&mut self, open_addr: &transports::FourTuple) {
        for (conn_id, conn_state) in self.connections.iter() {
            let Some(conn) = conn_state.handle.upgrade() else {
                continue;
            };
            self.state
                .open_path_on_conn(*conn_id, conn_state, &conn, open_addr);
        }
    }

    /// Handles regularly checking if any paths need hole punching currently
    ///
    /// Currently we need to have 1 IP path, with a good enough latency.
    fn check_connections(&mut self) {
        let mut is_goodenough = true;
        for conn_state in self.connections.values() {
            let mut is_conn_goodenough = false;
            if let Some(conn) = conn_state.handle.upgrade() {
                let min_ip_rtt = conn_state
                    .paths
                    .iter()
                    .filter_map(|(path_id, addr)| {
                        if addr.is_ip() {
                            conn.path_stats(*path_id).map(|stats| stats.rtt)
                        } else {
                            None
                        }
                    })
                    .min();

                if let Some(min_ip_rtt) = min_ip_rtt {
                    let is_latency_goodenough = min_ip_rtt <= GOOD_ENOUGH_LATENCY;
                    is_conn_goodenough = is_latency_goodenough;
                } else {
                    // No IP transport found
                    is_conn_goodenough = false;
                }
            }
            is_goodenough &= is_conn_goodenough;
        }

        if !is_goodenough {
            debug!("connections are not good enough, triggering holepunching");
            self.trigger_holepunching();
        }
    }
}

impl State {
    /// Expand the advertised URL at the path layer only. Public WS-only relays never get a
    /// synthetic UDP path, and a local UDP registration alone cannot validate a QUIC path.
    fn relay_candidates(&self, session: bool) -> Vec<transports::FourTuple> {
        use transports::{Addr, FourTuple, RelayCarrier};
        let udp = self.mapped_addrs.udp_relays.read().expect("poisoned");
        let mut candidates = Vec::new();
        for addr in self.paths.addrs() {
            if let Addr::Relay(url, peer, RelayCarrier::Ws) = addr {
                candidates.push(FourTuple::from_remote(addr.clone()));
                if session && udp.contains(url) {
                    candidates.push(FourTuple::Relay { url: url.clone(), endpoint_id: *peer, carrier: RelayCarrier::Udp });
                }
            }
        }
        candidates
    }

    /// Handles [`RemoteStateMessage::SendDatagram`].
    fn handle_msg_send_datagram(
        &mut self,
        sender: Box<TransportsSender>,
        transmit: OwnedTransmit,
        send_tasks: &mut FuturesUnorderedBounded<Boxed<()>>,
    ) {
        // Sending datagrams might fail, e.g. because we don't have the right transports set
        // up to handle sending this owned transmit to.
        // After all, we try every single path that we know (relay URL, IP address), even
        // though we might not have a relay transport or ip-capable transport set up.
        // So these errors must not be fatal for this actor (or even this operation).

        let targets = if let Some(addr) = self.selected_path.as_ref() {
            trace!(?addr, "sending datagram to selected path");

            // TODO(Frando): We might want to include a local IP here in the future, if we confidently
            // know that it is the correct one.
            // See https://github.com/n0-computer/iroh/issues/4280.
            let mut targets: SmallVec<[transports::FourTuple; 8]> =
                smallvec![transports::FourTuple::from_remote(addr.remote())];
            // remote-control patch: also fan out Initial packets to any explicit
            // addresses passed to the latest `ResolveRemote` so a stale/half-open
            // `selected_path` on an existing lobby connection cannot blackhole a
            // newly dialed connection.
            for extra in &self.last_resolve_addrs {
                if let transports::Addr::Ip(sockaddr) = extra
                    && self
                        .local_direct_addrs
                        .peek()
                        .iter()
                        .any(|a| a.addr == *sockaddr)
                {
                    continue;
                }
                let tuple = transports::FourTuple::from_remote(extra.clone());
                if !targets.contains(&tuple) {
                    targets.push(tuple);
                }
            }
            targets
        } else {
            trace!(
                paths = ?self.paths.addrs().collect::<Vec<_>>(),
                "sending datagram to all known paths",
            );
            if self.paths.is_empty() {
                warn!("Cannot send datagrams: No paths to remote endpoint known");
            }

            let mut targets = SmallVec::new();
            for addr in self.paths.addrs() {
                // We never want to send to our local addresses.
                // The local address set is updated in the main loop so we can use `peek` here.
                if let transports::Addr::Ip(sockaddr) = addr
                    && self
                        .local_direct_addrs
                        .peek()
                        .iter()
                        .any(|a| a.addr == *sockaddr)
                {
                    trace!(%sockaddr, "not sending datagram to our own address");

                // TODO(Frando): We might want to include a local IP here in the future, if we confidently
                // know that it is the correct one.
                // See https://github.com/n0-computer/iroh/issues/4280.
                } else {
                    targets.push(transports::FourTuple::from_remote(addr.clone()));
                }
            }
            // This message is received *before* a connection is added.  So we do
            // not yet have a connection to holepunch.  Instead we trigger
            // holepunching when AddConnection is received.
            targets
        };

        if targets.is_empty() {
            return;
        }
        let send = Box::pin(
            async move {
                if time::timeout(
                    DATAGRAM_SEND_TIMEOUT,
                    send_datagram_to_targets(sender, transmit, targets),
                )
                .await
                .is_err()
                {
                    debug!("Datagram send timed out");
                }
            }
            .instrument(Span::current()),
        );
        if send_tasks.try_push(send).is_err() {
            debug!("dropping datagram: send task limit reached");
        }
    }

    /// Handles [`RemoteStateMessage::ResolveRemote`].
    fn handle_msg_resolve_remote(
        &mut self,
        addrs: BTreeSet<TransportAddr>,
        tx: oneshot::Sender<Result<(), AddressLookupFailed>>,
    ) {
        let addrs: Vec<transports::Addr> = to_transports_addr(self.endpoint_id, addrs).collect();
        self.last_resolve_addrs.clear();
        for addr in addrs.iter().take(8) {
            if !self.last_resolve_addrs.contains(addr) {
                self.last_resolve_addrs.push(addr.clone());
            }
        }
        self.paths.insert_multiple(addrs.into_iter(), Source::App);
        self.paths.resolve_remote(tx);
        // Start Address Lookup if we have no selected path.
        self.trigger_address_lookup();
    }

    /// Triggers Address Lookup for the remote endpoint, if needed.
    ///
    /// Does not start Address Lookup if we have a selected path or if Address Lookup is
    /// currently running.
    fn trigger_address_lookup(&mut self) {
        if self.selected_path.is_some() || self.address_lookup_stream.is_some() {
            return;
        }
        let stream = self.address_lookup.resolve(self.endpoint_id);
        let stream = stream.filter_map(|item| match item {
            // We don't care about errors from individual services, we just continue.
            // Individual errors are buffered into the final error by `AddressLookupServices::resolve`,
            // and if the lookup fails we return them upstream with the final `AddressLookupFailed` error.
            Ok(Err(_err)) => None,
            Ok(Ok(item)) => Some(Ok(item)),
            Err(err) => Some(Err(err)),
        });
        self.address_lookup_stream = Some(Box::pin(stream));
    }

    /// Handles an address lookup result.
    ///
    /// All address lookup results end up being sent here. It takes care of updating the
    /// [`RemotePathState`] with the results.
    fn handle_address_lookup_item(
        &mut self,
        item: Option<Result<AddressLookupItem, AddressLookupFailed>>,
    ) {
        match item {
            None => {
                self.paths.address_lookup_finished(Ok(()));
                self.address_lookup_stream = None;
            }
            Some(Err(err)) => {
                if let AddressLookupFailed::NoServiceConfigured { .. } = err {
                    trace!("Address Lookup not configured");
                } else {
                    debug!("Address Lookup failed: {err:#}");
                }
                self.paths.address_lookup_finished(Err(err));
                self.address_lookup_stream = None;
            }
            Some(Ok(item)) => {
                if item.endpoint_id() != self.endpoint_id {
                    warn!(
                        ?item,
                        "Address Lookup emitted item for wrong remote endpoint"
                    );
                } else {
                    let source = Source::AddressLookup {
                        name: item.provenance().to_string(),
                    };
                    let addrs =
                        to_transports_addr(self.endpoint_id, item.into_endpoint_addr().addrs);
                    self.paths.insert_multiple(addrs, source);
                }
            }
        }
    }

    /// Unconditionally perform holepunching.
    ///
    #[instrument(skip_all)]
    fn do_holepunching(
        &mut self,
        conn_id: ConnId,
        conn: noq::Connection,
        local_candidates: BTreeSet<SocketAddr>,
        observed_remote_candidates: BTreeSet<SocketAddr>,
        retry_delay: Duration,
    ) -> HolepunchOutcome {
        self.metrics.holepunch_attempts.inc();
        match conn.initiate_nat_traversal_round() {
            Ok(remote_candidates) => {
                let remote_candidates = remote_candidates
                    .iter()
                    .map(|addr| SocketAddr::new(addr.ip().to_canonical(), addr.port()))
                    .collect();
                event!(
                    target: "iroh::_events::qnt::init",
                    Level::DEBUG,
                    remote = %self.endpoint_id.fmt_short(),
                    ?local_candidates,
                    ?remote_candidates,
                );
                let when = Instant::now();
                self.last_holepunch = Some(HolepunchAttempt {
                    conn_id,
                    when,
                    local_candidates,
                    remote_candidates,
                    retry_delay: Duration::ZERO,
                });
                HolepunchOutcome::Started(when)
            }
            Err(err) => {
                debug!("failed to initiate NAT traversal: {err:#}");
                use noq_proto::n0_nat_traversal::Error;
                match err {
                    Error::Closed => return HolepunchOutcome::Closed,
                    Error::TooManyAddresses
                    | Error::WrongConnectionSide
                    | Error::ExtensionNotNegotiated => {
                        // Fatal, no need to retry for now
                    }
                    Error::Multipath(_) | Error::NotEnoughAddresses => {
                        let when = Instant::now();
                        let retry_delay = next_holepunch_retry_delay(retry_delay);
                        trace!(scheduled_in = ?retry_delay, "holepunching retry");
                        self.holepunch_retries.insert(conn_id, HolepunchAttempt {
                            conn_id,
                            when,
                            local_candidates,
                            remote_candidates: observed_remote_candidates,
                            retry_delay,
                        });
                    }
                }
                HolepunchOutcome::Skipped
            }
        }
    }

    /// Register a path with our state and configure path-specific settings.
    ///
    /// This inserts the path in the [`ConnectionState`] and [`Self::paths`].
    ///
    /// It configures the path with the correct path status (see [`Self::set_path_status`]),
    /// and applies path-type-specific settings:
    /// Relay paths get a longer idle timeout to accommodate transparent reconnection
    /// by the relay actor (see [`RELAY_PATH_MAX_IDLE_TIMEOUT`]).
    fn register_and_configure_path(
        &mut self,
        conn_id: ConnId,
        conn_state: &mut ConnectionState,
        path: &noq::Path,
    ) -> Option<transports::FourTuple> {
        let network_path = self
            .mapped_addrs
            .to_transport_tuple(&path.network_path().ok()?)?;
        event!(
            target: "iroh::_events::path::open",
            Level::DEBUG,
            remote = %self.endpoint_id.fmt_short(),
            %conn_id,
            path_id=%path.id(),
            %network_path,
        );
        conn_state.add_open_path(network_path.clone(), path.id(), &self.metrics);
        if network_path.is_relay()
            && let Err(e) = path.set_max_idle_timeout(Some(RELAY_PATH_MAX_IDLE_TIMEOUT))
        {
            debug!(?e, "failed to set relay path idle timeout");
        }
        if conn_state.fast_failover
            && network_path.is_ip()
            && let Err(e) = path.set_max_idle_timeout(Some(DIRECT_PATH_MAX_IDLE_TIMEOUT))
        {
            debug!(?e, "failed to set direct path idle timeout");
        }
        if network_path.is_ip() && self.direct_retries_left > 0 {
            self.direct_retries_left = 0;
            self.scheduled_holepunch = None;
        }

        if conn_state.nominated.is_some() {
            let _ = path.set_status(PathStatus::Backup);
        } else {
            self.set_path_status(conn_id, conn_state.fast_failover, path, &network_path);
        }
        self.paths
            .insert_open_path(network_path.remote(), Source::Connection);
        Some(network_path)
    }

    fn set_path_status(
        &mut self,
        conn_id: ConnId,
        fast_failover: bool,
        path: &noq::Path,
        network_path: &transports::FourTuple,
    ) {
        let status = self.path_status_for_addr(fast_failover, network_path);
        match path.set_status(status) {
            Err(error) => warn!(?error, ?network_path, ?status, "set_status failed"),
            Ok(prev_status) if prev_status != status => {
                event!(
                    target: "iroh::_events::path::set_status",
                    Level::DEBUG,
                    remote = %self.endpoint_id.fmt_short(),
                    %conn_id,
                    path_id=%path.id(),
                    %network_path,
                    ?status,
                    ?prev_status,
                );
            }
            Ok(_) => {}
        }
    }

    fn open_path_on_conn(
        &mut self,
        conn_id: ConnId,
        conn_state: &ConnectionState,
        conn: &noq::Connection,
        open_4tuple: &transports::FourTuple,
    ) {
        // Only the client opens paths; the server receives them via
        // QUIC frames and reacts to PathOpened events.
        if conn.side().is_server() {
            return;
        }
        // Already open on this connection; nothing to do.
        if conn_state.paths.values().any(|a| a == open_4tuple) {
            return;
        }

        let mapped_4tuple = self.mapped_addrs.to_mapped_tuple(open_4tuple);
        let path_status = self.path_status_for_addr(conn_state.fast_failover, open_4tuple);

        let fut = conn.open_path_ensure(mapped_4tuple, path_status);
        match fut.path_id() {
            Some(path_id) => {
                trace!(%conn_id, %path_id, ?path_status, "opening new path");
            }
            None => {
                let ret = now_or_never(fut);
                match ret {
                    Some(Err(PathError::RemoteCidsExhausted))
                    | Some(Err(PathError::MaxPathIdReached)) => {
                        self.scheduled_open_path =
                            Some(Instant::now() + Duration::from_millis(333));
                        // The number of distinct candidate 4-tuples for a remote is
                        // small (single digits), so `contains` is a short linear scan
                        // and bounds the queue to that set.
                        if !self.pending_open_paths.contains(open_4tuple) {
                            self.pending_open_paths.push_back(open_4tuple.clone());
                        }
                        trace!(?open_4tuple, ?ret, "scheduling open_path");
                    }
                    _ => warn!(?ret, "Opening path failed"),
                }
            }
        }
    }

    fn effective_selected_for_conn(&self, fast_failover: bool) -> Option<transports::FourTuple> {
        self.selected_path.as_ref().map(|p| {
            if !fast_failover
                && let transports::FourTuple::Relay {
                    url,
                    endpoint_id,
                    carrier: transports::RelayCarrier::Udp,
                } = p
            {
                transports::FourTuple::Relay {
                    url: url.clone(),
                    endpoint_id: *endpoint_id,
                    carrier: transports::RelayCarrier::Ws,
                }
            } else {
                p.clone()
            }
        })
    }

    /// Returns the [`PathStatus`] for `addr`.
    ///
    /// Returns [`PathStatus::Available`] if `addr` is the currently-selected path,
    /// or [`PathStatus::Backup`] otherwise.
    fn path_status_for_addr(
        &self,
        fast_failover: bool,
        addr: &transports::FourTuple,
    ) -> PathStatus {
        if self.effective_selected_for_conn(fast_failover).as_ref() == Some(addr) {
            PathStatus::Available
        } else {
            PathStatus::Backup
        }
    }

    /// Returns the prioritized, bounded set of local direct addresses for QNT.
    /// Only the actor's `updated()` branch may consume a change: it updates every connection.
    fn local_candidates(&self) -> BTreeSet<SocketAddr> {
        let addrs = self.local_direct_addrs.peek();
        prioritized_qnt_candidates(addrs, crate::socket::MAX_QNT_ADDRESSES as usize)
            .into_iter()
            .collect()
    }
}

/// remote-control patch: prioritizes local direct addresses for QNT advertisement and
/// caps them to `limit` (`MAX_QNT_ADDRESSES`), dropping unroutable link-local addresses
/// (`169.254.0.0/16` and scope-less `fe80::/10`) so virtual adapters cannot crowd out
/// reflexive QAD, LAN, overlay, or global IPv6 candidates.
fn prioritized_qnt_candidates(addrs: &BTreeSet<DirectAddr>, limit: usize) -> Vec<SocketAddr> {
    use std::net::IpAddr;
    use crate::endpoint::DirectAddrType;

    let mut ranked: Vec<(u8, SocketAddr)> = Vec::with_capacity(addrs.len());
    for da in addrs {
        let ip = da.addr.ip();
        let unroutable = match ip {
            IpAddr::V4(v4) => v4.is_link_local() || v4.is_unspecified(),
            IpAddr::V6(v6) => v6.is_unicast_link_local() || v6.is_unspecified(),
        };
        if unroutable {
            continue;
        }
        let tier = match da.typ {
            DirectAddrType::Qad
            | DirectAddrType::Portmapped
            | DirectAddrType::Qad4LocalPort
            | DirectAddrType::Config => 0,
            DirectAddrType::Local => match ip {
                IpAddr::V6(v6) if (v6.segments()[0] & 0xe000) == 0x2000 => 1,
                IpAddr::V6(v6) if (v6.segments()[0] & 0xfe00) == 0xfc00 => 1,
                IpAddr::V4(v4) if matches!(v4.octets(), [100, 64..=127, _, _]) => 1,
                IpAddr::V4(v4) if !v4.is_private() && !v4.is_loopback() => 1,
                IpAddr::V4(v4) if v4.is_private() => 2,
                _ => 3,
            },
            DirectAddrType::Unknown => 3,
        };
        ranked.push((tier, da.addr));
    }
    ranked.sort_unstable();
    let mut out = Vec::with_capacity(ranked.len().min(limit));
    for (_, addr) in ranked {
        if out.len() >= limit {
            break;
        }
        if !out.contains(&addr) {
            out.push(addr);
        }
    }
    out
}

/// Updates QNT's candidate addresses to be the current set of direct addresses.
///
/// `direct_addrs` must be a set of addresses extracted from the endpoint's current
/// [`DirectAddr`]s.
fn update_qnt_candidates(conn: &noq::Connection, direct_addrs: &BTreeSet<SocketAddr>) {
    let noq_candidates = match conn.get_local_nat_traversal_addresses() {
        Ok(addrs) => BTreeSet::from_iter(addrs),
        Err(err) => {
            warn!("failed to get local nat candidates: {err:#}");
            return;
        }
    };
    // remote-control patch: remove obsolete candidates before adding new ones so
    // replacing addresses when already at `MAX_QNT_ADDRESSES` never fails with
    // `TooManyAddresses`.
    for addr in noq_candidates.difference(direct_addrs) {
        if let Err(err) = conn.remove_nat_traversal_address(*addr) {
            warn!("failed removing local addr: {err:#}");
        }
    }
    for addr in direct_addrs.difference(&noq_candidates) {
        if let Err(err) = conn.add_nat_traversal_address(*addr) {
            warn!("failed adding local addr: {err:#}",);
        }
    }
    trace!(?direct_addrs, "updated local QNT addresses");
}

fn send_datagram<'a>(
    sender: &'a mut TransportsSender,
    addr: transports::FourTuple,
    owned_transmit: OwnedTransmit,
) -> impl Future<Output = n0_error::Result<()>> + 'a {
    std::future::poll_fn(move |cx| {
        let transmit = transports::Transmit {
            ecn: owned_transmit.ecn,
            contents: owned_transmit.contents.as_ref(),
            segment_size: owned_transmit.segment_size,
        };

        Pin::new(&mut *sender)
            .poll_send(cx, &addr, &transmit)
            .map(|res| res.with_context(|_| format!("failed to send datagram to {:?}", addr)))
    })
}

async fn send_datagram_to_targets(
    sender: Box<TransportsSender>,
    transmit: OwnedTransmit,
    targets: SmallVec<[transports::FourTuple; 8]>,
) {
    let mut sends = targets
        .into_iter()
        .map(|target| {
            let mut sender = sender.clone();
            let transmit = transmit.clone();
            async move {
                if let Err(err) = send_datagram(&mut sender, target.clone(), transmit).await {
                    debug!(?target, "failed to send datagram: {err:#}");
                }
            }
        })
        .collect::<FuturesUnordered<_>>();
    while sends.next().await.is_some() {}
}

/// Messages to send to the [`RemoteStateActor`].
#[derive(derive_more::Debug)]
pub(crate) enum RemoteStateMessage {
    /// Sends a datagram to all known paths.
    ///
    /// Used to send QUIC Initial packets.  If there is no working direct path this will
    /// trigger holepunching.
    ///
    /// This is not acceptable to use on the normal send path, as it is an async send
    /// operation with a bunch more copying.  So it should only be used for sending QUIC
    /// Initial packets.
    #[debug("SendDatagram(..)")]
    SendDatagram(Box<TransportsSender>, OwnedTransmit),
    /// Adds an active connection to this remote endpoint.
    ///
    /// The actor will downgrade the connection to a [`noq::WeakConnectionHandle`] as soon
    /// as it processes the message. It will keep hold of the weak handle until it closes,
    /// but only update to a strong [`noq::Connection`] for brief moments.
    ///
    /// The actor will actively manage paths on the connection and start holepunching as needed.
    #[debug("AddConnection({})", _0.stable_id())]
    AddConnection(noq::Connection, oneshot::Sender<PathStateReceiver>),
    /// Asks if there is any possible path that could be used.
    ///
    /// This adds the provided transport addresses to the list of potential paths for this
    /// remote and starts Address Lookup if needed.
    ///
    /// Sends back `Ok` immediately if the provided address list is non-empy or we have are
    /// other known paths.  Otherwise sends back `Ok` once Address Lookup produces a result,
    /// or the Address Lookup error if Address Lookup fails or produces no results,
    #[debug("ResolveRemote(..)")]
    ResolveRemote(
        BTreeSet<TransportAddr>,
        oneshot::Sender<Result<(), AddressLookupFailed>>,
    ),
    /// Returns information about the remote.
    ///
    /// This currently only includes a list of all known transport addresses for the remote.
    RemoteInfo(oneshot::Sender<RemoteInfo>),
    /// The network status has changed in some way
    NetworkChange { is_major: bool },
    /// remote-control patch: feeds a newly discovered direct IP address (e.g. from LAN
    /// discovery) into the actor to probe immediately on live connections.
    TryDirectAddr(SocketAddr),
    /// remote-control patch: drops all non-open cached IP paths (keeping relays and any
    /// currently open IP path) and acknowledges once applied.
    ClearIpAddrs(oneshot::Sender<()>),
    /// remote-control patch: applies a connection-scoped path nomination on a `fast_failover`
    /// connection without affecting sibling connections.
    NominatePath {
        conn_id: usize,
        active_path_id: PathId,
        keep_backup_path_id: Option<PathId>,
        reply: oneshot::Sender<bool>,
    },
}

enum HolepunchOutcome {
    Started(Instant),
    Closed,
    Skipped,
}

/// Information about a holepunch attempt.
///
/// Addresses are always stored in canonical form.
#[derive(Debug)]
struct HolepunchAttempt {
    conn_id: ConnId,
    when: Instant,
    /// Zero for an initiated round, or the backoff after a transient error.
    retry_delay: Duration,
    /// The set of local addresses which could take part in holepunching.
    ///
    /// This does not mean every address here participated in the holepunching.  E.g. we
    /// could have tried only a sub-set of the addresses because a previous attempt already
    /// covered part of the range.
    ///
    /// We do not store this as a [`DirectAddr`] because this is checked for equality and we
    /// do not want to compare the sources of these addresses.
    local_candidates: BTreeSet<SocketAddr>,
    /// The set of remote addresses which could take part in holepunching.
    ///
    /// Like [`Self::local_candidates`] we may not have used them.
    remote_candidates: BTreeSet<SocketAddr>,
}

impl HolepunchAttempt {
    /// Losing candidates does not accelerate retries; gaining one does.
    fn next_attempt(
        &self,
        conn_id: ConnId,
        local: &BTreeSet<SocketAddr>,
        remote: &BTreeSet<SocketAddr>,
    ) -> Option<Instant> {
        if !self.retry_delay.is_zero() && self.conn_id != conn_id {
            return None;
        }
        (local.is_subset(&self.local_candidates) && remote.is_subset(&self.remote_candidates))
            .then(|| {
                self.when + if self.retry_delay.is_zero() {
                    HOLEPUNCH_ATTEMPTS_INTERVAL
                } else {
                    self.retry_delay
                }
            })
    }
}

/// Newtype to track Connections.
///
/// The wrapped value is the [`noq::Connection::stable_id`] value, and is thus only valid
/// for active connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, derive_more::Display)]
#[display("{_0}")]
struct ConnId(usize);

/// A connection managed by the [`RemoteStateActor`].
///
/// - A handle to the connection.
/// - The paths we know about.
/// - Some stuff to make observers happy.
#[derive(Debug)]
struct ConnectionState {
    /// Weak handle to the connection.
    handle: WeakConnectionHandle,
    /// Writer-side handle for the connection's path observation state.
    ///
    /// The matching [`PathStateReceiver`] is held by the [`Connection`].
    ///
    /// [`Connection`]: crate::endpoint::Connection
    path_state: PathStateSender,
    /// The open paths that exist on this connection.
    ///
    /// This might be lagging from the connection state inside noq itself as this can only
    /// be updated once we received the event from noq.
    ///
    /// IP paths *should* have the local IP address filled in by the time we receive the
    /// event. The noq established event is only emitted once at least one datagram is
    /// received from the peer on the path.
    paths: FxHashMap<PathId, transports::FourTuple>,
    /// remote-control patch: paths for which `path.close()` has already been requested
    /// (or returned `ClosedPath`), awaiting async [`NoqPathEvent::Abandoned`].
    closing_paths: FxHashSet<PathId>,
    /// Whether this connection has ever had a direct path.
    ///
    /// Used for recording metrics.
    has_been_direct: bool,
    /// remote-control patch: its ALPN asks for fast direct-path failover
    /// ([`DIRECT_PATH_MAX_IDLE_TIMEOUT`], [`PATH_PING_INTERVAL`]).
    fast_failover: bool,
    /// Fixed at registration: only clients track dead paths for closure.
    is_client: bool,
    /// Keeps the relay UDP keepalive on while this session lives
    /// ([`crate::socket::fast_conns_open`]).
    _fast_guard: Option<crate::socket::FastConnGuard>,
    /// remote-control patch: per open path, its received datagram count and when it
    /// last changed ([`DEAD_PATH_AFTER`]).
    heard: FxHashMap<PathId, (u64, Instant)>,
    /// remote-control patch: active path nomination `(active, keep_backup)` owned by the
    /// session's path referee; isolates this connection from remote-wide `selected_path`.
    nominated: Option<(PathId, Option<PathId>)>,
}

/// The ALPN `conn` negotiated.
fn alpn_of(conn: &noq::Connection) -> Option<Vec<u8>> {
    conn.handshake_data()?
        .downcast::<noq::crypto::rustls::HandshakeData>()
        .ok()?
        .protocol
}

impl ConnectionState {
    /// Tracks an open path for the connection.
    fn add_open_path(
        &mut self,
        network_path: transports::FourTuple,
        path_id: PathId,
        metrics: &Arc<SocketMetrics>,
    ) {
        match network_path {
            transports::FourTuple::Ip { .. } => metrics.paths_direct.inc(),
            transports::FourTuple::Relay { .. } => metrics.paths_relay.inc(),
            transports::FourTuple::Custom { .. } => metrics.paths_custom.inc(),
        };
        if !self.has_been_direct && network_path.is_ip() {
            self.has_been_direct = true;
            metrics.num_conns_direct.inc();
        }

        self.closing_paths.remove(&path_id);
        self.paths.insert(path_id, network_path.clone());
        if let Some(conn) = self.handle.upgrade()
            && let Some(path) = conn.path(path_id)
        {
            let handle = path.weak_handle();
            self.path_state.record_opened(handle, network_path);
        }
    }

    /// Removes a path from this connection.
    fn remove_path(
        &mut self,
        path_id: &PathId,
        conn: &noq::Connection,
    ) -> Option<transports::FourTuple> {
        self.closing_paths.remove(path_id);
        let addr = self.paths.remove(path_id)?;
        self.path_state.record_abandoned(*path_id, conn);
        Some(addr)
    }
}

/// remote-control patch: picks the single live (non-closing) IP path to keep open on a
/// client connection.
///
/// When `selected` is an IP path and exists among live paths, that path is kept
/// (preferring lowest RTT, tie-broken by lowest [`PathId`]). Otherwise — including when
/// a relay or custom path is selected, or when a newly selected IP path has not finished
/// opening yet — the best live IP path (lowest RTT, treating `None` as [`Duration::MAX`],
/// tie-broken by lowest [`PathId`]) is kept as a hot standby.
fn select_ip_path_to_keep(
    paths: &FxHashMap<PathId, transports::FourTuple>,
    closing_paths: &FxHashSet<PathId>,
    selected: &transports::FourTuple,
    mut rtt_of: impl FnMut(PathId) -> Option<Duration>,
) -> Option<PathId> {
    let mut best_selected: Option<(Duration, PathId)> = None;
    let mut best_any: Option<(Duration, PathId)> = None;

    for (&path_id, addr) in paths {
        if !addr.is_ip() || closing_paths.contains(&path_id) {
            continue;
        }
        let key = (rtt_of(path_id).unwrap_or(Duration::MAX), path_id);
        if selected.is_ip()
            && addr == selected
            && best_selected.is_none_or(|best| key < best)
        {
            best_selected = Some(key);
        }
        if best_any.is_none_or(|best| key < best) {
            best_any = Some(key);
        }
    }

    best_selected.or(best_any).map(|(_, id)| id)
}

/// Returns whether a live path on a client connection is a redundant IP path that
/// [`RemoteStateActor::apply_selected_path`] should close.
fn should_close_ip_path(
    path_id: PathId,
    path_fourtuple: &transports::FourTuple,
    selected: &transports::FourTuple,
    keep_ip_id: Option<PathId>,
) -> bool {
    path_fourtuple.is_ip() && Some(path_id) != keep_ip_id && path_fourtuple != selected
}

/// Prefer the oldest live client with usable candidates. Keep one empty client
/// as a fallback so the existing transient retry still covers candidate races.
fn holepunch_initiators<C>(
    mut clients: SmallVec<[(ConnId, C); 4]>,
    mut candidates: impl FnMut(&C) -> Option<BTreeSet<SocketAddr>>,
) -> impl Iterator<Item = (ConnId, C, BTreeSet<SocketAddr>)> {
    clients.sort_unstable_by_key(|(id, _)| *id);
    let mut clients = clients.into_iter();
    let mut empty = None;
    std::iter::from_fn(move || {
        for (id, conn) in clients.by_ref() {
            if let Some(addrs) = candidates(&conn) {
                if !addrs.is_empty() {
                    return Some((id, conn, addrs));
                }
                if empty.is_none() {
                    empty = Some((id, conn, addrs));
                }
            }
        }
        empty.take()
    })
}

fn next_holepunch_retry_delay(previous: Duration) -> Duration {
    (previous * 2).clamp(Duration::from_millis(100), UPGRADE_INTERVAL)
}

fn abandon_unused_remote_path<'a>(
    paths: &mut RemotePathState,
    remote: &transports::Addr,
    mut open: impl Iterator<Item = &'a transports::FourTuple>,
) {
    if !open.any(|tuple| &tuple.remote() == remote) {
        paths.abandoned_path(remote);
    }
}

fn abandon_closed_connection_paths<'a>(
    paths: &mut RemotePathState,
    closed: impl Iterator<Item = &'a transports::FourTuple>,
    remaining: impl Iterator<Item = &'a transports::FourTuple> + Clone,
) {
    for remote in closed.map(|tuple| tuple.remote()).collect::<FxHashSet<_>>() {
        abandon_unused_remote_path(paths, &remote, remaining.clone());
    }
}

/// remote-control patch: consumes one bounded initial direct-upgrade retry and schedules
/// the next holepunch attempt after [`HOLEPUNCH_ATTEMPTS_INTERVAL`].
fn schedule_next_direct_retry(
    direct_retries_left: &mut u8,
    scheduled_holepunch: &mut Option<Instant>,
    has_client_without_ip: bool,
    when: Instant,
) {
    if *direct_retries_left > 0 && has_client_without_ip {
        *direct_retries_left -= 1;
        *scheduled_holepunch = Some(when + HOLEPUNCH_ATTEMPTS_INTERVAL);
    }
}

/// State of the endpoint relevant for path selection.
///
/// Constructed by the endpoint and passed to [`PathSelector::select`].  Borrows from
/// the endpoint's internal data.
#[derive(Debug)]
#[cfg_attr(not(feature = "unstable-custom-transports"), allow(unreachable_pub))]
pub struct PathSelectionContext<'a> {
    current: Option<&'a transports::FourTuple>,
    source: PathsSource<'a>,
    remote_id: Option<EndpointId>,
}

/// Either a reference to live connection state, or a synthesized list of paths
/// (for unit-testing selectors).
#[derive(Debug)]
enum PathsSource<'a> {
    Live(&'a FxHashMap<ConnId, ConnectionState>),
    #[cfg(test)]
    Test(Vec<PathSelectionData<'a>>),
}

#[cfg_attr(not(feature = "unstable-custom-transports"), allow(unreachable_pub))]
impl<'a> PathSelectionContext<'a> {
    fn new(
        current: Option<&'a transports::FourTuple>,
        connections: &'a FxHashMap<ConnId, ConnectionState>,
        remote_id: EndpointId,
    ) -> Self {
        Self {
            current,
            source: PathsSource::Live(connections),
            remote_id: Some(remote_id),
        }
    }

    /// Constructs a context with synthetic path data for testing.
    #[cfg(test)]
    pub(crate) fn for_test(
        current: Option<&'a transports::FourTuple>,
        paths: Vec<PathSelectionData<'a>>,
    ) -> Self {
        Self {
            current,
            source: PathsSource::Test(paths),
            remote_id: None,
        }
    }

    /// The remote peer's `EndpointId` when constructed for a live remote state.
    pub fn remote_endpoint_id(&self) -> Option<EndpointId> {
        self.remote_id
    }

    /// The path currently considered the preferred path to the remote endpoint, if any.
    pub fn current(&self) -> Option<&transports::FourTuple> {
        self.current
    }

    /// Iterator over candidate paths.
    ///
    /// The same address may appear more than once when it is a path on multiple
    /// connections to the remote.  Selectors that care should aggregate as appropriate.
    pub fn paths(&self) -> Box<dyn Iterator<Item = PathSelectionData<'a>> + '_> {
        match &self.source {
            PathsSource::Live(connections) => Box::new(
                connections
                    .values()
                    .filter_map(|state| state.handle.upgrade().map(|conn| (state, conn)))
                    .flat_map(|(state, conn)| {
                        state.paths.iter().filter_map(move |(path_id, addr)| {
                            (!state.closing_paths.contains(path_id))
                                .then(|| PathSelectionData::live(addr, *path_id, conn.clone()))
                        })
                    }),
            ),
            #[cfg(test)]
            PathsSource::Test(paths) => Box::new(paths.iter().cloned()),
        }
    }
}

/// Data the selector sees about one candidate path.
//
// In production this borrows from a live connection and looks up stats from noq on
// demand.  In `#[cfg(test)]` builds it can also wrap synthesized stats so selectors
// can be unit-tested without standing up real connections.
#[cfg_attr(not(feature = "unstable-custom-transports"), allow(unreachable_pub))]
#[derive(derive_more::Debug, Clone)]
pub struct PathSelectionData<'a> {
    network_path: &'a transports::FourTuple,
    #[debug(skip)]
    source: StatsSource,
}

#[derive(Clone)]
enum StatsSource {
    Live {
        path_id: PathId,
        conn: noq::Connection,
    },
    /// Boxed so `PathStats` (100+ bytes, 14 fields) doesn't inflate the enum's
    /// size in production where only the `Live` variant is ever constructed.
    #[cfg(test)]
    Test(Option<Box<PathStats>>),
}

#[cfg_attr(not(feature = "unstable-custom-transports"), allow(unreachable_pub))]
impl<'a> PathSelectionData<'a> {
    fn live(
        network_path: &'a transports::FourTuple,
        path_id: PathId,
        conn: noq::Connection,
    ) -> Self {
        Self {
            network_path,
            source: StatsSource::Live { path_id, conn },
        }
    }

    /// Constructs a [`PathSelectionData`] with synthetic stats for testing.
    ///
    /// `PathStats` is `#[non_exhaustive]` so callers build it via
    /// `let mut s = PathStats::default(); s.rtt = ...;`.
    #[cfg(test)]
    pub(crate) fn for_test(
        network_path: &'a transports::FourTuple,
        stats: Option<PathStats>,
    ) -> Self {
        Self {
            network_path,
            source: StatsSource::Test(stats.map(Box::new)),
        }
    }

    /// The network path of the candidate path.
    pub fn network_path(&self) -> &transports::FourTuple {
        self.network_path
    }

    /// remote-control patch (see PATCHES.md): a key for this path on its
    /// connection, the same across selector calls while the path lives, so a
    /// selector can keep a history per path (loss over the last seconds).
    pub fn path_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        match &self.source {
            StatsSource::Live { path_id, conn } => (conn.stable_id(), *path_id).hash(&mut h),
            #[cfg(test)]
            StatsSource::Test(_) => self.network_path.hash(&mut h),
        }
        h.finish()
    }

    /// remote-control patch: whether the connection of this path is one with
    /// fast failover (a session), see [`crate::endpoint::set_fast_failover_alpns`].
    pub fn fast_failover(&self) -> bool {
        match &self.source {
            StatsSource::Live { conn, .. } => {
                crate::socket::is_fast_failover_alpn(alpn_of(conn).as_deref())
            }
            #[cfg(test)]
            StatsSource::Test(_) => false,
        }
    }

    /// Returns path statistics if available.
    pub fn stats(&self) -> Option<PathStats> {
        match &self.source {
            StatsSource::Live { path_id, conn } => conn.path_stats(*path_id),
            #[cfg(test)]
            StatsSource::Test(stats) => stats.as_deref().copied(),
        }
    }
}

/// Trait to configure path selection.
///
/// Most users do not need to provide their own selector.
#[cfg_attr(not(feature = "unstable-custom-transports"), allow(unreachable_pub))]
pub trait PathSelector: Send + Sync + std::fmt::Debug + 'static {
    /// Pick the selected path to carry application data among the currently
    /// open network paths to the remote endpoint.
    ///
    /// Build the result by starting from [`PathSelection::none`] and calling
    /// [`PathSelection::set`] for the path the selector wants active.
    ///
    /// Returning an empty [`PathSelection`] keeps the current selection unchanged.
    fn select(&self, ctx: &PathSelectionContext<'_>) -> PathSelection;
}

/// The set of paths a [`PathSelector`] has chosen.
///
/// Today this holds at most one path.  Build via [`PathSelection::none`] +
/// [`PathSelection::set`].
#[derive(Debug, Clone)]
#[cfg_attr(not(feature = "unstable-custom-transports"), allow(unreachable_pub))]
pub struct PathSelection {
    selection: Option<transports::FourTuple>,
}

#[cfg_attr(not(feature = "unstable-custom-transports"), allow(unreachable_pub))]
impl PathSelection {
    /// An empty selection.
    pub fn none() -> Self {
        Self { selection: None }
    }

    /// Sets the path as the selected path.
    ///
    /// This discards any previously selected path and sets this one as a single selected
    /// path.
    pub fn set(&mut self, path: &PathSelectionData<'_>) {
        if self.selection.is_some() {
            tracing::warn!(
                path = %path.network_path(),
                "PathSelection already contains a path; ignoring additional path"
            );
            return;
        }
        self.selection = Some(path.network_path.clone());
    }

    /// The selected path: the one data should be sent on. This is not public so
    /// we can later allow for selecting multiple paths without changing the
    /// public API of `PathSelection`.
    ///
    /// Returns `None` when nothing has been selected.
    pub(crate) fn selected(&self) -> Option<&transports::FourTuple> {
        self.selection.as_ref()
    }
}

/// Future that resolves to the `conn_id` once a connection is closed.
///
/// This uses [`noq::Connection::on_closed`], which does not keep the connection alive
/// while awaiting the future.
struct OnClosed {
    conn_id: ConnId,
    inner: noq::OnClosed,
}

impl OnClosed {
    fn new(conn: &noq::Connection) -> Self {
        Self {
            conn_id: ConnId(conn.stable_id()),
            inner: conn.on_closed(),
        }
    }
}

impl Future for OnClosed {
    type Output = (ConnId, Closed);

    fn poll(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<Self::Output> {
        let closed = std::task::ready!(Pin::new(&mut self.inner).poll(cx));
        Poll::Ready((self.conn_id, closed))
    }
}

/// Converts an iterator of [`TransportAddr'] into an iterator of [`transports::Addr`].
fn to_transports_addr(
    endpoint_id: EndpointId,
    addrs: impl IntoIterator<Item = TransportAddr>,
) -> impl Iterator<Item = transports::Addr> {
    addrs.into_iter().filter_map(move |addr| match addr {
        TransportAddr::Relay(relay_url) => Some(transports::Addr::Relay(relay_url, endpoint_id, transports::RelayCarrier::Ws)),
        TransportAddr::Ip(sockaddr) => Some(transports::Addr::from(sockaddr)),
        TransportAddr::Custom(custom_addr) => Some(transports::Addr::from(custom_addr)),
        _ => {
            warn!(?addr, "Unsupported TransportAddr");
            None
        }
    })
}

/// Returns the next item if `maybe_stream` is `Some`, or `None` otherwise.
async fn maybe_next<S: Stream + Unpin>(maybe_stream: Option<&mut S>) -> Option<Option<S::Item>> {
    match maybe_stream {
        None => None,
        Some(s) => Some(s.next().await),
    }
}

// Ok(previous_status), including already Available, is an idempotent
// success. A missing/closed/error target must leave the previous route alone.
fn commit_activated_nomination<T, E>(promoted: Option<Result<T, E>>, commit: impl FnOnce()) -> bool {
    if !matches!(promoted, Some(Ok(_))) {
        return false;
    }
    commit();
    true
}

#[cfg(all(test, not(wasm_browser)))]
mod tests {
    use super::*;

    #[test]
    fn cached_target_must_promote_before_previous_route_is_demoted() {
        let mut changes = 0;
        for (promoted, accepted) in [
            (None, false), (Some(Err(())), false),
            (Some(Ok(PathStatus::Backup)), true), (Some(Ok(PathStatus::Available)), true),
        ] {
            let before = changes;
            assert_eq!(commit_activated_nomination(promoted, || changes += 1), accepted);
            assert_eq!(changes, before + i32::from(accepted));
        }
    }

    #[tokio::test]
    async fn blocked_relay_does_not_delay_direct_initial() {
        let receiver = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (mut sender, _relay_receiver) = TransportsSender::with_bounded_relay(
            1,
            [transports::IpConfig::V4 {
                ip_net: "127.0.0.1/8".parse().unwrap(),
                port: 0,
                is_required: true,
                is_default: true,
            }]
            .into_iter(),
        );
        let relay = transports::FourTuple::Relay {
            carrier: transports::RelayCarrier::Ws,
            url: "https://relay.example.invalid".parse().unwrap(),
            endpoint_id: iroh_base::SecretKey::from_bytes(&[1; 32]).public(),
        };
        let transmit = OwnedTransmit {
            ecn: None,
            contents: bytes::Bytes::from_static(b"initial"),
            segment_size: None,
        };
        send_datagram(&mut sender, relay.clone(), transmit.clone())
            .await
            .unwrap();
        let sends = send_datagram_to_targets(
            Box::new(sender),
            transmit,
            smallvec![
                relay,
                transports::FourTuple::from_remote(transports::Addr::Ip(
                    receiver.local_addr().unwrap(),
                )),
            ],
        );
        let mut buf = [0; 64];
        // The Relay queue stays full while the later Direct target receives its Initial.
        tokio::select! {
            _ = sends => panic!("blocked Relay send unexpectedly completed"),
            received = time::timeout(Duration::from_secs(1), receiver.recv(&mut buf)) => {
                let len = received.expect("Direct send blocked behind Relay").unwrap();
                assert_eq!(&buf[..len], b"initial");
            }
        }
    }

    fn simulate_apply_client_ip_pruning(
        paths: &FxHashMap<PathId, transports::FourTuple>,
        closing_paths: &mut FxHashSet<PathId>,
        selected: &transports::FourTuple,
        rtts: &FxHashMap<PathId, Duration>,
    ) -> Vec<PathId> {
        let keep_ip_id =
            select_ip_path_to_keep(paths, closing_paths, selected, |id| rtts.get(&id).copied());
        let mut closed_now = Vec::new();
        for (&path_id, path_fourtuple) in paths {
            if closing_paths.contains(&path_id) {
                continue;
            }
            if should_close_ip_path(path_id, path_fourtuple, selected, keep_ip_id) {
                closing_paths.insert(path_id);
                closed_now.push(path_id);
            }
        }
        closed_now
    }

    #[test]
    fn relay_selected_keeps_best_ip_hot_standby_across_repeated_apply() {
        let relay = transports::FourTuple::Relay {
            carrier: transports::RelayCarrier::Ws,
            url: "https://relay.example.invalid".parse().unwrap(),
            endpoint_id: iroh_base::SecretKey::from_bytes(&[1; 32]).public(),
        };
        let ip_slow = transports::FourTuple::from_remote(transports::Addr::Ip(
            "198.51.100.1:4000".parse().unwrap(),
        ));
        let ip_fast = transports::FourTuple::from_remote(transports::Addr::Ip(
            "198.51.100.2:4000".parse().unwrap(),
        ));

        let p_relay = PathId::from(0u32);
        let p_slow = PathId::from(1u32);
        let p_fast = PathId::from(2u32);

        let mut paths = FxHashMap::default();
        paths.insert(p_relay, relay.clone());
        paths.insert(p_slow, ip_slow);
        paths.insert(p_fast, ip_fast);

        let mut rtts = FxHashMap::default();
        rtts.insert(p_slow, Duration::from_millis(60));
        rtts.insert(p_fast, Duration::from_millis(15));

        let mut closing_paths = FxHashSet::default();

        // First apply: relay is selected, so the slower IP path is closed and the
        // lower-RTT IP path stays open as a hot standby.
        let closed_first =
            simulate_apply_client_ip_pruning(&paths, &mut closing_paths, &relay, &rtts);
        assert_eq!(closed_first, vec![p_slow]);
        assert!(closing_paths.contains(&p_slow));
        assert!(!closing_paths.contains(&p_fast));
        assert!(!closing_paths.contains(&p_relay));

        // Second back-to-back apply BEFORE async `NoqPathEvent::Abandoned` removes
        // `p_slow` from `paths`: must NOT close `p_fast`.
        let closed_second =
            simulate_apply_client_ip_pruning(&paths, &mut closing_paths, &relay, &rtts);
        assert!(
            closed_second.is_empty(),
            "back-to-back apply must keep the standby IP path open before Abandoned arrives"
        );
        assert!(!closing_paths.contains(&p_fast));

        // Once Abandoned arrives, `p_slow` is removed from both maps.
        paths.remove(&p_slow);
        closing_paths.remove(&p_slow);
        assert!(
            simulate_apply_client_ip_pruning(&paths, &mut closing_paths, &relay, &rtts).is_empty()
        );
        assert!(closing_paths.is_empty());
    }

    #[test]
    fn closing_dead_ip_path_preserves_remaining_live_ip_and_tie_breaks() {
        let relay = transports::FourTuple::Relay {
            carrier: transports::RelayCarrier::Ws,
            url: "https://relay.example.invalid".parse().unwrap(),
            endpoint_id: iroh_base::SecretKey::from_bytes(&[1; 32]).public(),
        };
        let ip_a = transports::FourTuple::from_remote(transports::Addr::Ip(
            "198.51.100.1:4000".parse().unwrap(),
        ));
        let ip_b = transports::FourTuple::from_remote(transports::Addr::Ip(
            "198.51.100.2:4000".parse().unwrap(),
        ));
        let ip_unopened = transports::FourTuple::from_remote(transports::Addr::Ip(
            "198.51.100.3:4000".parse().unwrap(),
        ));

        let p_relay = PathId::from(0u32);
        let p_a = PathId::from(1u32);
        let p_b = PathId::from(5u32);

        let mut paths = FxHashMap::default();
        paths.insert(p_relay, relay.clone());
        paths.insert(p_a, ip_a.clone());
        paths.insert(p_b, ip_b.clone());

        let mut rtts = FxHashMap::default();
        rtts.insert(p_a, Duration::from_millis(60));
        rtts.insert(p_b, Duration::from_millis(15));

        // If `close_dead_paths()` already closed `p_b` before `apply_selected_path()`
        // runs in `reselect()`, the remaining live IP path `p_a` must be preserved.
        let mut closing_paths = FxHashSet::default();
        closing_paths.insert(p_b);
        let closed = simulate_apply_client_ip_pruning(&paths, &mut closing_paths, &relay, &rtts);
        assert!(closed.is_empty());
        assert!(!closing_paths.contains(&p_a));

        // With no RTT stats on either IP path, lowest PathId wins deterministically.
        let empty_closing = FxHashSet::default();
        assert_eq!(
            select_ip_path_to_keep(&paths, &empty_closing, &relay, |_| None),
            Some(p_a)
        );

        // When an open IP path is selected, it is kept even if another IP has lower RTT.
        assert_eq!(
            select_ip_path_to_keep(&paths, &empty_closing, &ip_a, |id| rtts.get(&id).copied()),
            Some(p_a)
        );

        // When a newly selected IP path is not yet open, fall back to the best live IP.
        assert_eq!(
            select_ip_path_to_keep(&paths, &empty_closing, &ip_unopened, |id| {
                rtts.get(&id).copied()
            }),
            Some(p_b)
        );
    }

    #[test]
    fn transient_holepunch_backoff_caps_and_new_candidates_bypass_it() {
        let t0 = Instant::now();
        let known = BTreeSet::from(["192.0.2.1:1234".parse().unwrap()]);
        let fresh = BTreeSet::from(["192.0.2.2:1234".parse().unwrap()]);
        let conn_id = ConnId(1);
        let mut attempt = HolepunchAttempt {
            conn_id,
            when: t0,
            retry_delay: Duration::ZERO,
            local_candidates: known.clone(),
            remote_candidates: BTreeSet::new(),
        };
        assert_eq!(attempt.next_attempt(conn_id, &known, &BTreeSet::new()), Some(t0 + HOLEPUNCH_ATTEMPTS_INTERVAL));
        for millis in [100, 200, 400, 800, 1_600, 3_200, 6_400, 12_800, 25_600, 51_200, 60_000, 60_000] {
            attempt.retry_delay = next_holepunch_retry_delay(attempt.retry_delay);
            assert_eq!(attempt.next_attempt(conn_id, &known, &BTreeSet::new()), Some(t0 + Duration::from_millis(millis)));
        }
        assert_eq!(attempt.next_attempt(conn_id, &BTreeSet::new(), &BTreeSet::new()), Some(t0 + UPGRADE_INTERVAL));
        assert_eq!(attempt.next_attempt(conn_id, &fresh, &BTreeSet::new()), None);
        assert_eq!(attempt.next_attempt(conn_id, &known, &fresh), None);
    }

    #[test]
    fn holepunch_uses_first_usable_client_and_stops_searching() {
        let addr = "192.0.2.1:1234".parse().unwrap();
        let mut checked = Vec::new();
        let chosen = holepunch_initiators(
            [4, 3, 1, 2].into_iter().map(|id| (ConnId(id), id)).collect(),
            |id| {
                checked.push(*id);
                match *id {
                    1 => None,
                    2 => Some(BTreeSet::new()),
                    _ => Some(BTreeSet::from([addr])),
                }
            },
        ).next();
        assert_eq!(checked, [1, 2, 3]);
        assert_eq!(chosen, Some((ConnId(3), 3, BTreeSet::from([addr]))));
        assert_eq!(
            holepunch_initiators(smallvec![(ConnId(2), 2), (ConnId(1), 1)], |_| Some(BTreeSet::new())).next(),
            Some((ConnId(1), 1, BTreeSet::new()))
        );
    }

    #[test]
    fn remote_path_is_abandoned_only_after_last_connection_loses_it() {
        let remote = transports::Addr::Ip("192.0.2.1:1234".parse().unwrap());
        let other = transports::FourTuple::from_remote(transports::Addr::Ip("192.0.2.2:1234".parse().unwrap()));
        let same_remote = transports::FourTuple::from_remote(remote.clone());
        let mut paths = RemotePathState::new(Arc::new(SocketMetrics::default()));
        paths.insert_open_path(remote.clone(), Source::App);

        abandon_unused_remote_path(&mut paths, &remote, [&other, &same_remote].into_iter());
        assert!(paths.is_open(&remote));
        abandon_unused_remote_path(&mut paths, &remote, [&other].into_iter());
        assert!(!paths.is_open(&remote));
    }

    #[test]
    fn successor_skips_another_connection_transient_backoff_but_not_success_cadence() {
        let t0 = Instant::now();
        let addrs = BTreeSet::from(["192.0.2.1:1234".parse().unwrap()]);
        let mut failed = HolepunchAttempt {
            conn_id: ConnId(1),
            when: t0,
            retry_delay: UPGRADE_INTERVAL,
            local_candidates: addrs.clone(),
            remote_candidates: addrs.clone(),
        };
        assert_eq!(failed.next_attempt(ConnId(1), &addrs, &addrs), Some(t0 + UPGRADE_INTERVAL));
        assert_eq!(failed.next_attempt(ConnId(2), &addrs, &addrs), None);
        failed.retry_delay = Duration::ZERO;
        assert_eq!(failed.next_attempt(ConnId(2), &addrs, &addrs), Some(t0 + HOLEPUNCH_ATTEMPTS_INTERVAL));
    }

    #[test]
    fn initiator_sequence_has_a_successor_after_a_close_race() {
        let addr = "192.0.2.1:1234".parse().unwrap();
        let mut initiators = holepunch_initiators(
            smallvec![(ConnId(3), 3), (ConnId(2), 2), (ConnId(1), 1)],
            |conn| Some(if *conn == 2 { BTreeSet::new() } else { BTreeSet::from([addr]) }),
        );
        assert_eq!(initiators.next().unwrap().0, ConnId(1));
        assert_eq!(initiators.next().unwrap().0, ConnId(3));
        assert_eq!(initiators.next().unwrap().0, ConnId(2));
        assert!(initiators.next().is_none());
    }

    #[test]
    fn closing_a_connection_abandons_only_its_last_remote_paths() {
        let shared = transports::Addr::Ip("192.0.2.1:1234".parse().unwrap());
        let unique = transports::Addr::Ip("192.0.2.2:1234".parse().unwrap());
        let shared_path = transports::FourTuple::from_remote(shared.clone());
        let unique_path = transports::FourTuple::from_remote(unique.clone());
        let mut paths = RemotePathState::new(Arc::new(SocketMetrics::default()));
        paths.insert_open_path(shared.clone(), Source::App);
        paths.insert_open_path(unique.clone(), Source::App);

        abandon_closed_connection_paths(
            &mut paths,
            [&shared_path, &unique_path].into_iter(),
            [&shared_path].into_iter(),
        );
        assert!(paths.is_open(&shared));
        assert!(!paths.is_open(&unique));

        abandon_closed_connection_paths(&mut paths, [&shared_path].into_iter(), std::iter::empty());
        assert!(!paths.is_open(&shared));
    }

    #[test]
    fn initial_direct_retries_bound_and_cancel() {
        let mut retries_left = INITIAL_DIRECT_RETRIES;
        let t0 = Instant::now();

        // Three bounded retries spaced by HOLEPUNCH_ATTEMPTS_INTERVAL.
        for i in 0..INITIAL_DIRECT_RETRIES {
            let now = t0 + HOLEPUNCH_ATTEMPTS_INTERVAL * u32::from(i);
            let mut scheduled = None;
            schedule_next_direct_retry(&mut retries_left, &mut scheduled, true, now);
            assert_eq!(retries_left, INITIAL_DIRECT_RETRIES - 1 - i);
            assert_eq!(scheduled, Some(now + HOLEPUNCH_ATTEMPTS_INTERVAL));
        }

        // Once exhausted, no further fast retries are scheduled.
        let mut scheduled = None;
        let t_final = t0 + HOLEPUNCH_ATTEMPTS_INTERVAL * u32::from(INITIAL_DIRECT_RETRIES);
        schedule_next_direct_retry(&mut retries_left, &mut scheduled, true, t_final);
        assert_eq!(retries_left, 0);
        assert_eq!(scheduled, None);

        // If every client connection already has an IP path, retries are not consumed or scheduled.
        retries_left = INITIAL_DIRECT_RETRIES;
        schedule_next_direct_retry(&mut retries_left, &mut scheduled, false, t0);
        assert_eq!(retries_left, INITIAL_DIRECT_RETRIES);
        assert_eq!(scheduled, None);
    }

    #[cfg(with_crypto_provider)]
    #[tokio::test]
    async fn holepunch_and_new_connection_preserve_pending_qad_update() {
        use crate::{
            endpoint::{DirectAddrType, QuicTransportConfig},
            socket::biased_rtt_path_selector::BiasedRttPathSelector,
            tls::{self, DEFAULT_MAX_TLS_TICKETS, TlsConfig, misc::RustlsTokenKey},
        };

        // Use real loopback QUIC connections, with only this actor managing their QNT state.
        let provider = tls::default_provider();
        let server_key = crate::SecretKey::from_bytes(&[1; 32]);
        let remote_id = server_key.public();
        let make_tls = |key| TlsConfig::new(key, DEFAULT_MAX_TLS_TICKETS, provider.clone());
        let alpns = vec![b"test/qnt".to_vec()];
        let transport = QuicTransportConfig::default().to_inner_arc();
        let mut server_tls = make_tls(server_key).make_server_config(false).unwrap();
        server_tls.set_alpn_protocols(alpns.clone());
        let token_key = RustlsTokenKey::new(&mut rand::rng(), &provider).unwrap();
        let mut server_config = noq::ServerConfig::new(Arc::new(server_tls), Arc::new(token_key));
        server_config.transport_config(transport.clone());
        let loopback = "127.0.0.1:0".parse().unwrap();
        let server = noq::Endpoint::server(server_config, loopback).unwrap();
        let mut client_tls = make_tls(crate::SecretKey::from_bytes(&[2; 32]))
            .make_client_config(false)
            .unwrap();
        client_tls.set_alpn_protocols(alpns);
        let mut client_config = noq::ClientConfig::new(Arc::new(client_tls));
        client_config.transport_config(transport);
        let client = noq::Endpoint::client(loopback).unwrap();
        let server_addr = server.local_addr().unwrap();
        let connect = || async {
            let dial = client
                .connect_with(
                    client_config.clone(),
                    server_addr,
                    &tls::name::encode(remote_id),
                )
                .unwrap();
            tokio::try_join!(dial, async { server.accept().await.unwrap().await }).unwrap()
        };
        let (existing, peer) = connect().await;
        let (new, _new_peer) = connect().await;
        let mapping = tokio::net::UdpSocket::bind(loopback).await.unwrap();
        let previous = client.local_addr().unwrap();
        let qad = mapping.local_addr().unwrap();
        let published = |addr| {
            BTreeSet::from([DirectAddr {
                addr,
                typ: DirectAddrType::Qad,
            }])
        };
        let local = n0_watcher::Watchable::new(published(previous));
        let mut actor = RemoteStateActor::new(
            remote_id,
            local.watch(),
            MappedAddrs::default(),
            Arc::new(SocketMetrics::default()),
            AddressLookupServices::default(),
            Arc::new(BiasedRttPathSelector::default()),
        );
        actor.handle_msg_add_connection(existing.clone(), oneshot::channel().0);

        // Reproduce the biased select order: handle the remote event before the local update.
        peer.add_nat_traversal_address(server_addr).unwrap();
        local.set(published(qad)).unwrap();
        let (id, event) = time::timeout(Duration::from_secs(2), actor.state.addr_events.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(id, ConnId(existing.stable_id()));
        event.unwrap();
        actor.trigger_holepunching();
        actor.handle_msg_add_connection(new.clone(), oneshot::channel().0);
        let candidates = |conn: &noq::Connection| {
            BTreeSet::from_iter(conn.get_local_nat_traversal_addresses().unwrap())
        };
        // peek() is the actor's last observed snapshot until updated() advances it.
        for conn in [&existing, &new] {
            assert_eq!(candidates(conn), BTreeSet::from([previous]));
        }

        now_or_never(actor.state.local_direct_addrs.updated())
            .expect("a snapshot consumed the pending local update")
            .unwrap();
        actor.update_local_direct_address();
        for conn in [&existing, &new] {
            assert_eq!(candidates(conn), BTreeSet::from([qad]));
        }
        assert!(now_or_never(actor.state.local_direct_addrs.updated()).is_none());
    }

    #[test]
    fn prioritized_qnt_candidates_preserves_qad_v6_overlay_within_limit() {
        use std::net::{Ipv4Addr, Ipv6Addr};
        use crate::endpoint::DirectAddrType;

        let mut addrs = BTreeSet::new();
        // Simulate 40 virtual/private IPv4 addresses + link-local addresses that would
        // normally fill all 32 lexicographical slots before high IPv4 QAD or IPv6.
        for i in 1..=40u8 {
            addrs.insert(DirectAddr {
                addr: SocketAddr::from((Ipv4Addr::new(10, 0, 0, i), 50000)),
                typ: DirectAddrType::Local,
            });
        }
        let link_local_v4 = SocketAddr::from((Ipv4Addr::new(169, 254, 10, 1), 50000));
        let link_local_v6 = SocketAddr::from((Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1), 50000));
        let qad_v4: SocketAddr = "222.100.50.10:41234".parse().unwrap();
        let global_v6: SocketAddr = "[240e:3b4:1234::1]:50000".parse().unwrap();
        let overlay_v4: SocketAddr = "100.64.0.9:50000".parse().unwrap();
        let ula_v6: SocketAddr = "[fd7a:115c:a1e0::1]:50000".parse().unwrap();

        addrs.insert(DirectAddr { addr: link_local_v4, typ: DirectAddrType::Local });
        addrs.insert(DirectAddr { addr: link_local_v6, typ: DirectAddrType::Local });
        addrs.insert(DirectAddr { addr: qad_v4, typ: DirectAddrType::Qad });
        addrs.insert(DirectAddr { addr: global_v6, typ: DirectAddrType::Local });
        addrs.insert(DirectAddr { addr: overlay_v4, typ: DirectAddrType::Local });
        addrs.insert(DirectAddr { addr: ula_v6, typ: DirectAddrType::Local });

        let picked = prioritized_qnt_candidates(&addrs, crate::socket::MAX_QNT_ADDRESSES as usize);
        assert_eq!(picked.len(), crate::socket::MAX_QNT_ADDRESSES as usize);
        assert_eq!(picked[0], qad_v4, "QAD reflexive addr must come first");
        assert!(picked.contains(&global_v6), "global IPv6 must not be truncated");
        assert!(picked.contains(&overlay_v4), "overlay IPv4 must not be truncated");
        assert!(picked.contains(&ula_v6), "ULA IPv6 must not be truncated");
        assert!(!picked.contains(&link_local_v4), "link-local IPv4 must be excluded");
        assert!(!picked.contains(&link_local_v6), "scope-less link-local IPv6 must be excluded");

        // Loopback-only test setups must still keep loopback candidates.
        let mut loopback_only = BTreeSet::new();
        let lo = SocketAddr::from((Ipv4Addr::LOCALHOST, 50001));
        loopback_only.insert(DirectAddr { addr: lo, typ: DirectAddrType::Local });
        assert_eq!(prioritized_qnt_candidates(&loopback_only, 32), vec![lo]);
    }
}
