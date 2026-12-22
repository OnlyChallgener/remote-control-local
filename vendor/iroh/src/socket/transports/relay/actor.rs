//! The relay actor.
//!
//! The [`RelayActor`] handles all the relay connections.  It is helped by the
//! [`ActiveRelayActor`] which handles a single relay connection.
//!
//! - The [`RelayActor`] manages all connections to relay servers.
//!   - It starts a new [`ActiveRelayActor`] for each relay server needed.
//!   - The [`ActiveRelayActor`] will exit when unused.
//!     - Unless it is for the home relay, this one never exits.
//!   - Each [`ActiveRelayActor`] uses a relay [`Client`].
//!     - The relay [`Client`] is a `Stream` and `Sink` directly connected to the
//!       `TcpStream` connected to the relay server.
//!   - Each [`ActiveRelayActor`] will try and maintain a connection with the relay server.
//!     - If connections fail, exponential backoff is used for reconnections.
//! - When `AsyncUdpSocket` needs to send datagrams:
//!   - It puts them on a queue to the [`RelayActor`].
//!   - The [`RelayActor`] ensures the correct [`ActiveRelayActor`] is running and
//!     forwards datagrams to it.
//!   - The ActiveRelayActor sends datagrams directly to the relay server.
//! - The relay receive path is:
//!   - Whenever [`ActiveRelayActor`] is connected it reads from the underlying `TcpStream`.
//!   - Received datagrams are placed on an mpsc channel that now bypasses the
//!     [`RelayActor`] and goes straight to the `AsyncUpdSocket` interface.
//!
//! [`Client`]: iroh_relay::client::Client

#[cfg(test)]
use std::net::SocketAddr;
use std::{
    collections::BTreeMap,
    future::Future,
    net::IpAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use backon::{Backoff, BackoffBuilder, ExponentialBuilder};
use iroh_base::{EndpointId, RelayUrl, SecretKey};
use iroh_relay::{
    self as relay, PingTracker, RelayConfig, RelayMap,
    client::{Client, ConnectError, RecvError, SendError},
    protos::{
        handshake,
        relay::{ClientToRelayMsg, Datagrams, RelayToClientMsg, Status},
    },
};
use n0_error::{AnyError, e, stack_error};
use n0_future::{
    SinkExt, StreamExt,
    task::{self, AbortOnDropHandle, JoinError, JoinSet},
    time::{self, Duration, Instant, MissedTickBehavior},
};
use n0_watcher::Watchable;
use netwatch::interfaces;
use tokio::sync::mpsc;
#[cfg(test)]
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, Level, debug, error, event, info, info_span, trace, warn};
use url::Url;

#[cfg(not(wasm_browser))]
use crate::dns::DnsResolver;
use crate::socket::transports::RelayCarrier;
use crate::{endpoint::RelayStatus, net_report::Report, socket::Metrics as SocketMetrics};

/// How long a non-home relay connection needs to be idle (last written to) before we close it.
const RELAY_INACTIVE_CLEANUP_TIME: Duration = Duration::from_secs(60);

/// rc patch: how often relays marked `keep` in the relay map are checked for a running actor.
const KEEP_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// Interval in which we ping the relay server to ensure the connection is alive.
///
/// rc patch: 10 s instead of 15 s. The ping is also the only uplink traffic on an idle
/// connection, so this bounds how long a carrier NAT mapping sees no packets from us. The
/// cost is one small WebSocket frame each way per 10 s of idleness.
const PING_INTERVAL: Duration = Duration::from_secs(10);

/// How long one send to the relay server may block before the connection is dropped.
const SEND_TIMEOUT: Duration = Duration::from_secs(15);

/// rc patch: at most one relay dial-failure warning per relay per this interval.
const DIAL_WARN_INTERVAL: Duration = Duration::from_secs(30);

/// rc patch: timeout of the A/AAAA lookup used to find the relay's other IP family for UDP.
#[cfg(not(wasm_browser))]
const UDP_DNS_TIMEOUT: Duration = Duration::from_secs(3);

/// rc patch: gap between A/AAAA lookups while the relay's other IP family is still unknown.
#[cfg(not(wasm_browser))]
const UDP_DNS_RETRY: Duration = Duration::from_secs(60);

/// Number of datagrams which can be sent to the relay server in one batch.
///
/// This means while this batch is sending to the server no other relay protocol frames can
/// be sent to the server, e.g. no Ping frames or so.  While the maximum packet size is
/// rather large, each item can typically be expected to up to 1500 or the max GSO size.
const SEND_DATAGRAM_BATCH_SIZE: usize = 20;

/// rc patch: maximum number of UDP relay packets drained per actor wake-up.
#[cfg(not(wasm_browser))]
const UDP_RECV_BATCH_SIZE: usize = 32;

/// Timeout for establishing the relay connection.
///
/// This includes DNS, dialing the server, upgrading the connection, and completing the
/// handshake.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Time after which the [`ActiveRelayActor`] will drop undeliverable datagrams.
///
/// When the [`ActiveRelayActor`] is not connected it can not deliver datagrams.  However it
/// will still receive datagrams to send from the [`RelayActor`].  If connecting takes
/// longer than this timeout datagrams will be dropped.
///
/// This value is set to 3 times the QUIC initial Probe Timeout (PTO).
const UNDELIVERABLE_DATAGRAM_TIMEOUT: Duration = Duration::from_secs(3);

/// An actor which handles the connection to a single relay server.
///
/// It is responsible for maintaining the connection to the relay server and handling all
/// communication with it.
///
/// The actor shuts down itself on inactivity: inactivity is determined when no more
/// datagrams are being queued to send.
///
/// This actor has 3 main states it can be in, each has it's dedicated run loop:
///
/// - Dialing the relay server.
///
///   This will continuously dial the server until connected, using exponential backoff if
///   it can not connect.  See [`ActiveRelayActor::run_dialing`].
///
/// - Connected to the relay server.
///
///   This state allows receiving from the relay server, though sending is idle in this
///   state.  See [`ActiveRelayActor::run_connected`].
///
/// - Sending to the relay server.
///
///   This is a sub-state of `connected` so the actor can still be receiving from the relay
///   server at this time.  However it is actively sending data to the server so can not
///   consume any further items from inboxes which will result in sending more data to the
///   server until the actor goes back to the `connected` state.
///
/// All these are driven from the top-level [`ActiveRelayActor::run`] loop.
#[derive(Debug)]
struct ActiveRelayActor {
    // The inboxes and channels this actor communicates over.
    /// Inbox for messages which involve sending to the relay server.
    inbox: mpsc::Receiver<ActiveRelayMessage>,
    /// Queue for received relay datagrams.
    relay_datagrams_recv: mpsc::Sender<RelayRecvDatagram>,
    /// Channel on which we queue packets to send to the relay.
    relay_datagrams_send: mpsc::Receiver<RelaySendItem>,

    // Other actor state.
    /// The relay server for this actor.
    url: RelayUrl,
    /// Builder which can repeatedly build a relay client.
    relay_client_builder: relay::client::ClientBuilder,
    /// Whether or not this is the home relay server.
    ///
    /// The home relay server needs to maintain it's connection to the relay server, even if
    /// the relay actor is otherwise idle.
    is_home_relay: bool,
    /// When this expires the actor has been idle and should shut down.
    ///
    /// Unless it is managing the home relay connection.  Inactivity is only tracked on the
    /// last datagram sent to the relay, received datagrams will trigger QUIC ACKs which is
    /// sufficient to keep active connections open.
    inactive_timeout: Pin<Box<time::Sleep>>,
    /// Token indicating the [`ActiveRelayActor`] should stop.
    stop_token: CancellationToken,
    metrics: Arc<SocketMetrics>,
    my_relay: HomeRelayWatch,
    /// rc patch: the endpoint's relay map; a relay marked `keep` there never idles out.
    relay_map: RelayMap,
    /// rc patch: UDP fast path to this relay, kept across TCP reconnects.
    #[cfg(not(wasm_browser))]
    udp: Option<UdpFastPath>,
    /// rc patch: pending A/AAAA lookup that adds the relay's other IP family to `udp`.
    #[cfg(not(wasm_browser))]
    udp_dns: Option<UdpDnsLookup>,
    /// rc patch: earliest time of the next A/AAAA lookup for `udp`.
    #[cfg(not(wasm_browser))]
    udp_dns_next: Option<Instant>,
    #[cfg(not(wasm_browser))]
    dns_resolver: DnsResolver,
    /// rc patch: rate limit for dial-failure warnings.
    dial_warn: LogLimiter,
    /// rc patch: fires when the first session opens or the last one closes, so `udp`
    /// starts or stops its keepalive at once instead of polling for it.
    fast_conns_rx: tokio::sync::watch::Receiver<()>,
}

/// rc patch: boxed relay host A/AAAA lookup.
#[cfg(not(wasm_browser))]
struct UdpDnsLookup(Pin<Box<dyn Future<Output = Vec<IpAddr>> + Send>>);

#[cfg(not(wasm_browser))]
impl std::fmt::Debug for UdpDnsLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UdpDnsLookup")
    }
}

#[derive(Debug)]
enum ActiveRelayMessage {
    /// Triggers a connection check to the relay server.
    ///
    /// Sometimes it is known the local network interfaces have changed in which case it
    /// might be prudent to check if the relay connection is still working.  `Vec<IpAddr>`
    /// should contain the current local IP addresses.  If the connection uses a local
    /// socket with an IP address in this list the relay server will be pinged.  If the
    /// connection uses a local socket with an IP address not in this list the server will
    /// always re-connect.
    CheckConnection { local_ips: Vec<IpAddr>, rebind_udp: bool },
    /// Sets this relay as the home relay, or not.
    SetHomeRelay(bool),
    #[cfg(test)]
    GetLocalAddr(oneshot::Sender<Option<SocketAddr>>),
    #[cfg(test)]
    PingServer(oneshot::Sender<()>),
}

/// Why [`ActiveRelayActor::sleep_backoff`] returned.
#[derive(Debug)]
enum BackoffWake {
    /// The actor should shut down.
    Stop,
    /// The delay ran out.
    Timer,
    /// A connection check arrived: retry now.
    Check,
}

/// Outcome of [`ActiveRelayActor::run_disconnected_until`].
enum DisconnectedWait<T> {
    /// The waited-for future completed.
    Completed(T),
    /// A [`ActiveRelayMessage::CheckConnection`] arrived while waiting
    /// (only returned when `wake_on_check` is `true`).
    Check,
    /// The actor should shut down (cancelled, channel closed, or idle timeout).
    Stop,
}

/// Configuration needed to start an [`ActiveRelayActor`].
#[derive(Debug)]
struct ActiveRelayActorOptions {
    url: RelayUrl,
    inbox: mpsc::Receiver<ActiveRelayMessage>,
    relay_datagrams_send: mpsc::Receiver<RelaySendItem>,
    relay_datagrams_recv: mpsc::Sender<RelayRecvDatagram>,
    connection_opts: RelayConnectionOptions,
    stop_token: CancellationToken,
    metrics: Arc<SocketMetrics>,
    my_relay: HomeRelayWatch,
    relay_map: RelayMap,
}

/// Configuration needed to create a connection to a relay server.
#[derive(Debug, Clone)]
struct RelayConnectionOptions {
    secret_key: SecretKey,
    #[cfg(not(wasm_browser))]
    dns_resolver: DnsResolver,
    proxy_url: Option<Url>,
    prefer_ipv6: Arc<AtomicBool>,
    tls_config: rustls::ClientConfig,
    auth_token: Option<String>,
}

/// Possible reasons for a failed relay connection.
#[allow(missing_docs)]
#[stack_error(derive, add_meta)]
enum RelayConnectionError {
    #[error("Failed to connect to relay server")]
    Dial { source: DialError },
    #[error("Failed to handshake with relay server")]
    Handshake { source: RunError },
    #[error("Lost connection to relay server")]
    Established { source: RunError },
}

#[allow(missing_docs)]
#[stack_error(derive, add_meta)]
enum RunError {
    #[error("Send timeout")]
    SendTimeout,
    #[error("Ping timeout")]
    PingTimeout,
    #[error("Local IP no longer valid")]
    LocalIpInvalid,
    #[error("No local address")]
    LocalAddrMissing,
    #[error("Stream closed by server.")]
    StreamClosedServer,
    #[error("Client stream read failed")]
    ClientStreamRead {
        #[error(std_err)]
        source: RecvError,
    },
    #[error("Client stream write failed")]
    ClientStreamWrite {
        #[error(std_err)]
        source: SendError,
    },
}

#[allow(missing_docs)]
#[stack_error(derive, add_meta)]
enum DialError {
    #[error("timeout (>{timeout:?}) trying to establish a connection")]
    Timeout { timeout: Duration },
    #[error("unable to connect")]
    Connect { source: ConnectError },
}

impl ActiveRelayActor {
    fn new(opts: ActiveRelayActorOptions) -> Self {
        let ActiveRelayActorOptions {
            url,
            inbox,
            relay_datagrams_send,
            relay_datagrams_recv,
            connection_opts,
            stop_token,
            metrics,
            my_relay,
            relay_map,
        } = opts;
        #[cfg(not(wasm_browser))]
        let dns_resolver = connection_opts.dns_resolver.clone();
        let relay_client_builder = Self::create_relay_builder(url.clone(), connection_opts);
        ActiveRelayActor {
            inbox,
            relay_datagrams_recv,
            relay_datagrams_send,
            url,
            relay_client_builder,
            is_home_relay: false,
            inactive_timeout: Box::pin(time::sleep(RELAY_INACTIVE_CLEANUP_TIME)),
            stop_token,
            metrics,
            my_relay,
            relay_map,
            #[cfg(not(wasm_browser))]
            udp: None,
            #[cfg(not(wasm_browser))]
            udp_dns: None,
            #[cfg(not(wasm_browser))]
            udp_dns_next: None,
            #[cfg(not(wasm_browser))]
            dns_resolver,
            dial_warn: LogLimiter::default(),
            fast_conns_rx: crate::socket::subscribe_fast_conns(),
        }
    }

    fn create_relay_builder(
        url: RelayUrl,
        opts: RelayConnectionOptions,
    ) -> relay::client::ClientBuilder {
        let RelayConnectionOptions {
            secret_key,
            #[cfg(not(wasm_browser))]
            dns_resolver,
            proxy_url,
            prefer_ipv6,
            tls_config,
            auth_token,
        } = opts;

        let mut builder = relay::client::ClientBuilder::new(
            url,
            secret_key,
            #[cfg(not(wasm_browser))]
            dns_resolver,
        )
        .tls_client_config(tls_config)
        .address_family_selector(move || prefer_ipv6.load(Ordering::Relaxed));
        if let Some(proxy_url) = proxy_url {
            builder = builder.proxy_url(proxy_url);
        }

        if let Some(token) = auth_token {
            builder = builder.auth_token(token);
        }
        builder
    }

    /// The main actor run loop.
    ///
    /// Primarily switches between the dialing and connected states.
    async fn run(mut self) {
        let mut backoff = Self::build_backoff();

        while let Err(err) = self.run_once().await {
            let was_established = matches!(err, RelayConnectionError::Established { .. });
            if !was_established
                && let Some(held_back) = self.dial_warn.allow(Instant::now(), DIAL_WARN_INTERVAL)
            {
                warn!(
                    relay = %redact_relay_url(&self.url),
                    suppressed = held_back,
                    "relay dial failed: {}",
                    redact_relay_error(&self.url, &err),
                );
            } else {
                debug!("{err:#}");
            }
            let last_failure = Some(Arc::new(RelayConnectionFailure::new(err)));
            self.my_relay.set_status(
                &self.url,
                RelayConnectionState::Disconnected { last_failure },
            );
            if !was_established {
                // If dialing failed, or if the relay connection failed before we received a pong,
                // we wait an exponentially increasing time until we attempt to reconnect again.
                let Some(delay) = backoff.next() else {
                    debug!("retries exceeded");
                    break;
                };
                debug!("retry in {delay:?}");
                match self.sleep_backoff(delay).await {
                    BackoffWake::Stop => break,
                    BackoffWake::Timer => {}
                    // remote-control patch: a connection check (network change,
                    // app back in the foreground) retries now with a fresh backoff.
                    BackoffWake::Check => backoff = Self::build_backoff(),
                }
            } else {
                // If the relay connection remained established long enough so that we received a pong
                // from the relay server, we reset the backoff and attempt to reconnect immediately.
                backoff = Self::build_backoff();
            }
        }
        #[cfg(not(wasm_browser))]
        if let Some(u) = self.udp.take() {
            u.send_bye_all();
        }
        self.my_relay.udp_relays.write().expect("poisoned").remove(&self.url);
        debug!("exiting");
    }

    /// Waits out a reconnect backoff delay while keeping the UDP fast path alive
    /// (keepalives and forwarding) and still handling inbox messages.
    ///
    /// Returns [`BackoffWake::Stop`] if the actor should shut down instead of retrying,
    /// and [`BackoffWake::Check`] when a connection check asks to retry right away.
    async fn sleep_backoff(&mut self, delay: Duration) -> BackoffWake {
        match self.run_disconnected_until(time::sleep(delay), true).await {
            DisconnectedWait::Completed(()) => BackoffWake::Timer,
            DisconnectedWait::Check => BackoffWake::Check,
            DisconnectedWait::Stop => BackoffWake::Stop,
        }
    }

    /// Drives UDP fast-path keepalives/forwarding, inbox messages, stale-send flushing,
    /// and inactivity timeout while disconnected from TCP until `fut` resolves.
    ///
    /// When `wake_on_check` is `true`, receiving [`ActiveRelayMessage::CheckConnection`]
    /// returns [`DisconnectedWait::Check`] immediately (used during reconnect backoff).
    async fn run_disconnected_until<F: Future>(
        &mut self,
        fut: F,
        wake_on_check: bool,
    ) -> DisconnectedWait<F::Output> {
        // We regularly flush the relay_datagrams_send queue so it is not full of stale
        // packets while reconnecting.  Those datagrams are dropped and the QUIC congestion
        // controller will have to handle this (DISCO packets do not yet have retry).  This
        // is not an ideal mechanism, an alternative approach would be to use
        // e.g. ConcurrentQueue with force_push, though now you might still send very stale
        // packets when eventually connected.  So perhaps this is a reasonable compromise.
        let mut send_datagram_flush = time::interval(UNDELIVERABLE_DATAGRAM_TIMEOUT);
        send_datagram_flush.set_missed_tick_behavior(MissedTickBehavior::Delay);
        send_datagram_flush.reset(); // Skip the immediate interval

        tokio::pin!(fut);

        // rc patch: while TCP backs off or redials, an already working UDP fast path keeps
        // running READY keepalives and carrying datagrams (the server keeps the old token
        // until it notices the old TCP is gone).
        let mut udp_timer = Box::pin(time::sleep(Duration::ZERO));
        #[cfg(not(wasm_browser))]
        let mut udp_rx_buf = [0u8; 2048];
        let mut udp_send_buf: Vec<RelaySendItem> = Vec::with_capacity(SEND_DATAGRAM_BATCH_SIZE);
        let recv_tx = self.relay_datagrams_recv.clone();

        loop {
            #[cfg(not(wasm_browser))]
            let (udp_some, udp_active, udp_tick) = (
                self.udp.is_some(),
                self.udp.as_ref().is_some_and(|u| u.is_active()),
                self.udp.as_ref().and_then(|u| u.next_tick),
            );
            #[cfg(wasm_browser)]
            let (udp_some, udp_active, udp_tick) = (false, false, None::<Instant>);
            let udp_timer_on = udp_tick.is_some();
            let recv_room = recv_tx.capacity() > 0;
            if let Some(t) = udp_tick
                && udp_timer.deadline() != t
            {
                udp_timer.as_mut().reset(t);
            }
            tokio::select! {
                biased;
                _ = self.stop_token.cancelled() => {
                    debug!("Shutdown.");
                    break DisconnectedWait::Stop;
                }
                msg = self.inbox.recv() => {
                    let Some(msg) = msg else {
                        debug!("Inbox closed, shutdown.");
                        break DisconnectedWait::Stop;
                    };
                    match msg {
                        ActiveRelayMessage::SetHomeRelay(is_home) => {
                            self.set_home_relay(is_home);
                        }
                        ActiveRelayMessage::CheckConnection { rebind_udp, .. } => {
                            #[cfg(not(wasm_browser))]
                            if rebind_udp && let Some(u) = &self.udp {
                                let info = iroh_relay::udp_relay::UdpRelayInfo {
                                    addr: u.cands[0].addr,
                                    token: u.token,
                                };
                                self.setup_udp(Some(info)).await;
                            }
                            if wake_on_check {
                                break DisconnectedWait::Check;
                            }
                        }
                        #[cfg(test)]
                        ActiveRelayMessage::GetLocalAddr(sender) => {
                            sender.send(None).ok();
                        }
                        #[cfg(test)]
                        ActiveRelayMessage::PingServer(sender) => {
                            drop(sender);
                        }
                    }
                }
                res = &mut fut => {
                    break DisconnectedWait::Completed(res);
                }
                _ = &mut udp_timer, if udp_timer_on => {
                    #[cfg(not(wasm_browser))]
                    if let Some(u) = self.udp.as_mut() {
                        u.on_tick(Instant::now(), &self.url);
                    }
                }
                _ = self.fast_conns_rx.changed(), if udp_some => {
                    #[cfg(not(wasm_browser))]
                    if let Some(u) = self.udp.as_mut() {
                        u.on_tick(Instant::now(), &self.url);
                    }
                }
                res = std::future::poll_fn(|cx| {
                    #[cfg(not(wasm_browser))]
                    {
                        poll_udp_recv(self.udp.as_ref(), cx, &mut udp_rx_buf)
                    }
                    #[cfg(wasm_browser)]
                    {
                        let _ = cx;
                        std::task::Poll::<(usize, std::io::Result<usize>)>::Pending
                    }
                }), if udp_some && recv_room => {
                    #[cfg(not(wasm_browser))]
                    {
                        if !self.handle_udp_recv(res.0, res.1, &udp_rx_buf)
                            || !self.drain_udp_recv(&mut udp_rx_buf)
                        {
                            break DisconnectedWait::Stop;
                        }
                    }
                    #[cfg(wasm_browser)]
                    let _ = res;
                }
                res = recv_tx.reserve(), if udp_some && !recv_room => {
                    if res.is_err() {
                        debug!("Relay receive channel closed, shutdown.");
                        break DisconnectedWait::Stop;
                    }
                }
                count = self.relay_datagrams_send.recv_many(
                    &mut udp_send_buf,
                    SEND_DATAGRAM_BATCH_SIZE,
                ), if udp_active => {
                    if count == 0 {
                        debug!("Datagram inbox closed, shutdown.");
                        break DisconnectedWait::Stop;
                    }
                    self.reset_inactive_timeout();
                    #[cfg(not(wasm_browser))]
                    {
                        self.send_udp_batch(&mut udp_send_buf);
                    }
                    udp_send_buf.clear();
                }
                _ = send_datagram_flush.tick() => {
                    let mut drained = false;
                    loop {
                        match self.relay_datagrams_send.try_recv() {
                            Ok(_) => {
                                if !drained {
                                    debug!(?UNDELIVERABLE_DATAGRAM_TIMEOUT, "Dropping datagrams to send.");
                                    drained = true;
                                }
                            }
                            Err(mpsc::error::TryRecvError::Empty) => break,
                            Err(mpsc::error::TryRecvError::Disconnected) => {
                                debug!("Datagram inbox closed, shutdown.");
                                return DisconnectedWait::Stop;
                            }
                        }
                    }
                    if drained {
                        self.reset_inactive_timeout();
                    }
                }
                _ = &mut self.inactive_timeout, if !self.is_home_relay && !self.kept() => {
                    debug!(?RELAY_INACTIVE_CLEANUP_TIME, "Inactive, exiting.");
                    break DisconnectedWait::Stop;
                }
            }
        }
    }

    fn build_backoff() -> impl Backoff {
        ExponentialBuilder::new()
            .with_min_delay(Duration::from_millis(10))
            .with_max_delay(Duration::from_secs(16))
            .with_jitter()
            .without_max_times()
            .build()
    }

    /// Attempt to connect to the relay, and run the connected actor loop.
    ///
    /// Returns `Ok(())` if the actor loop should shut down. Returns an error if dialing failed,
    /// or if the relay connection failed while connected. In both cases, the connection should
    /// be retried with a backoff.
    #[allow(clippy::result_large_err)]
    async fn run_once(&mut self) -> Result<(), RelayConnectionError> {
        self.my_relay
            .set_status(&self.url, RelayConnectionState::Connecting);
        let client = match self.run_dialing().instrument(info_span!("dialing")).await {
            Some(Ok(client)) => client,
            Some(Err(err)) => {
                self.metrics.relay_conns_failed.inc();
                return Err(e!(RelayConnectionError::Dial, err));
            }
            None => return Ok(()),
        };
        self.my_relay
            .set_status(&self.url, RelayConnectionState::Connected);
        self.metrics.relay_conns_success.inc();
        let res = self
            .run_connected(client)
            .instrument(info_span!("connected"))
            .await;
        self.metrics.relay_conns_closed.inc();
        res
    }

    fn reset_inactive_timeout(&mut self) {
        self.inactive_timeout
            .as_mut()
            .reset(Instant::now() + RELAY_INACTIVE_CLEANUP_TIME);
    }

    /// rc patch: whether the relay map asks to stay connected to this relay.
    fn kept(&self) -> bool {
        self.relay_map.get(&self.url).is_some_and(|c| c.keep)
    }

    fn set_home_relay(&mut self, is_home: bool) {
        let prev = std::mem::replace(&mut self.is_home_relay, is_home);
        if self.is_home_relay != prev {
            event!(
                target: "iroh::_events::relay::home_changed",
                Level::DEBUG,
                url = %self.url,
                home_relay = self.is_home_relay,
            );
        }
    }

    /// Actor loop when connecting to the relay server.
    ///
    /// Returns `None` if the actor needs to shut down.  Returns `Some(Ok(client))` when the
    /// connection is established, and `Some(Err(err))` if dialing the relay failed.
    async fn run_dialing(&mut self) -> Option<Result<iroh_relay::client::Client, DialError>> {
        trace!("Actor loop: connecting to relay.");
        let dialing_fut = self.dial_relay();
        match self.run_disconnected_until(dialing_fut, false).await {
            DisconnectedWait::Completed(res) => Some(res),
            DisconnectedWait::Check => unreachable!("wake_on_check is false"),
            DisconnectedWait::Stop => None,
        }
    }

    /// Returns a future which will complete once connected to the relay server.
    ///
    /// The future only completes once the connection is established and retries
    /// connections.  It currently does not ever return `Err` as the retries continue
    /// forever.
    // This is using `impl Future` to return a future without a reference to self.
    fn dial_relay(&self) -> impl Future<Output = Result<Client, DialError>> + use<> {
        let client_builder = self.relay_client_builder.clone();
        async move {
            match time::timeout(CONNECT_TIMEOUT, client_builder.connect()).await {
                Ok(Ok(client)) => Ok(client),
                Ok(Err(err)) => Err(e!(DialError::Connect, err)),
                Err(_) => Err(e!(DialError::Timeout {
                    timeout: CONNECT_TIMEOUT
                })),
            }
        }
    }

    /// Runs the actor loop when connected to a relay server.
    ///
    /// Returns `Ok` if the actor needs to shut down.  `Err` is returned if the connection
    /// to the relay server is lost.
    #[allow(clippy::result_large_err)]
    async fn run_connected(
        &mut self,
        client: iroh_relay::client::Client,
    ) -> Result<(), RelayConnectionError> {
        trace!("Actor loop: connected to relay");
        event!(
            target: "iroh::_events::relay::connected",
            Level::DEBUG,
            url = %self.url,
            home_relay = self.is_home_relay,
        );

        #[cfg(not(wasm_browser))]
        let udp_info = client.udp_relay();
        #[cfg(not(wasm_browser))]
        self.setup_udp(udp_info).await;
        let mut udp_timer = Box::pin(time::sleep(Duration::ZERO));
        #[cfg(not(wasm_browser))]
        let mut udp_rx_buf = [0u8; 2048];

        let (mut client_stream, client_sink) = client.split();
        let mut client_sink = client_sink.sink_map_err(|e| e!(RunError::ClientStreamWrite, e));

        // rc patch: decouple TCP WebSocket writes into a dedicated task so a slow
        // or stalled TCP send/flush (up to SEND_TIMEOUT = 15 s) never freezes the
        // UDP fast path (READY keepalives, incoming UDP packets, or outgoing UDP).
        let (tcp_ctrl_tx, mut tcp_ctrl_rx) = mpsc::channel::<ClientToRelayMsg>(16);
        let (tcp_data_tx, mut tcp_data_rx) = mpsc::channel::<Vec<ClientToRelayMsg>>(2);
        let writer_metrics = self.metrics.clone();
        let mut tcp_writer = AbortOnDropHandle::new(task::spawn(async move {
            loop {
                let first_batch = tokio::select! {
                    biased;
                    msg = tcp_ctrl_rx.recv() => match msg {
                        Some(m) => Some(vec![m]),
                        None => tcp_data_rx.recv().await,
                    },
                    batch = tcp_data_rx.recv() => batch,
                };
                let Some(batch) = first_batch else {
                    match time::timeout(SEND_TIMEOUT, client_sink.close()).await {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => debug!("Failed to close client sink gracefully: {err:#}"),
                        Err(_) => debug!("Timed out closing client sink gracefully"),
                    }
                    return Ok::<(), RunError>(());
                };
                time::timeout(SEND_TIMEOUT, async {
                    let mut data_bytes = 0;
                    for msg in batch {
                        if let ClientToRelayMsg::Datagrams { datagrams, .. } = &msg {
                            data_bytes += datagrams.contents.len() as u64;
                        }
                        client_sink.feed(msg).await?;
                    }
                    while let Ok(ctrl) = tcp_ctrl_rx.try_recv() {
                        client_sink.feed(ctrl).await?;
                    }
                    client_sink.flush().await?;
                    writer_metrics.send_relay.inc_by(data_bytes);
                    writer_metrics.send_relay_ws.inc_by(data_bytes);
                    Ok::<(), RunError>(())
                })
                .await
                .map_err(|_| e!(RunError::SendTimeout))??;
            }
        }));
        let mut pending_tcp: Option<Vec<ClientToRelayMsg>> = None;
        let mut pending_tcp_recv: Option<RelayRecvDatagram> = None;
        let mut writer_done = false;

        let mut state = ConnectedRelayState {
            ping_tracker: PingTracker::default(),
            pong_pending: None,
            established: false,
            rate_limited: false,
            #[cfg(test)]
            test_pong: None,
        };

        // A buffer to pass through multiple datagrams at once as an optimisation.
        let mut send_datagrams_buf = Vec::with_capacity(SEND_DATAGRAM_BATCH_SIZE);

        // Regularly send pings so we know the connection is healthy.
        // The first ping will be sent immediately.
        let mut ping_interval = time::interval(PING_INTERVAL);
        ping_interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // rc patch: waits for room in the full receive channel, see the UDP receive branch.
        let recv_tx = self.relay_datagrams_recv.clone();

        let res = loop {
            if let Some(data) = state.pong_pending.take()
                && let Err(mpsc::error::TrySendError::Full(ClientToRelayMsg::Pong(data))) =
                    tcp_ctrl_tx.try_send(ClientToRelayMsg::Pong(data))
            {
                state.pong_pending = Some(data);
            }
            #[cfg(not(wasm_browser))]
            let (udp_some, udp_active, udp_dns_pending, udp_tick) = (
                self.udp.is_some(),
                self.udp.as_ref().is_some_and(|u| u.is_active()),
                self.udp_dns.is_some(),
                self.udp.as_ref().and_then(|u| u.next_tick),
            );
            #[cfg(wasm_browser)]
            let (udp_some, udp_active, udp_dns_pending, udp_tick) = (false, false, false, None::<Instant>);
            let udp_timer_on = udp_tick.is_some();
            let recv_room = recv_tx.capacity() > 0;
            let has_pending_tcp = pending_tcp.is_some();
            let pending_tcp_room = pending_tcp
                .as_ref()
                .is_none_or(|b| b.len() < SEND_DATAGRAM_BATCH_SIZE * 4);
            if let Some(t) = udp_tick
                && udp_timer.deadline() != t
            {
                udp_timer.as_mut().reset(t);
            }
            // Fair polling: a continuously readable UDP socket must not starve
            // TCP control frames or the outbound queues.
            tokio::select! {
                _ = self.stop_token.cancelled() => {
                    debug!("Shutdown.");
                    break Ok(());
                }
                writer_res = &mut tcp_writer => {
                    writer_done = true;
                    match writer_res {
                        Ok(Ok(())) => break Ok(()),
                        Ok(Err(err)) => break Err(err),
                        Err(_) => break Err(e!(RunError::SendTimeout)),
                    }
                }
                _ = state.ping_tracker.timeout() => {
                    break Err(e!(RunError::PingTimeout));
                }
                _ = ping_interval.tick() => {
                    // rc patch: routine keepalive pings get the full ping timeout. The RTT-based
                    // short timeout (3x RTT, min 500 ms) is meant for health checks after a
                    // network change; on a phone whose TCP also carries video it fires on
                    // ordinary queueing delay and tears down a healthy connection.
                    let timeout = state.ping_tracker.max_timeout();
                    let data = state.ping_tracker.new_ping_with_timeout(timeout);
                    let _ = tcp_ctrl_tx.try_send(ClientToRelayMsg::Ping(data));
                }
                _ = &mut udp_timer, if udp_timer_on => {
                    #[cfg(not(wasm_browser))]
                    {
                        if let Some(u) = self.udp.as_mut() {
                            u.on_tick(Instant::now(), &self.url);
                        }
                        self.start_udp_dns();
                    }
                }
                _ = self.fast_conns_rx.changed(), if udp_some => {
                    #[cfg(not(wasm_browser))]
                    if let Some(u) = self.udp.as_mut() {
                        u.on_tick(Instant::now(), &self.url);
                    }
                }
                ips = std::future::poll_fn(|cx| {
                    #[cfg(not(wasm_browser))]
                    {
                        match self.udp_dns.as_mut() {
                            Some(lookup) => lookup.0.as_mut().poll(cx),
                            None => std::task::Poll::Pending,
                        }
                    }
                    #[cfg(wasm_browser)]
                    {
                        let _ = cx;
                        std::task::Poll::<Vec<IpAddr>>::Pending
                    }
                }), if udp_dns_pending => {
                    #[cfg(not(wasm_browser))]
                    {
                        self.udp_dns = None;
                        if let Some(u) = self.udp.as_mut() {
                            u.add_candidates(ips, Instant::now(), &self.url).await;
                        }
                    }
                    #[cfg(wasm_browser)]
                    let _ = ips;
                }
                msg = self.inbox.recv() => {
                    let Some(msg) = msg else {
                        warn!("Inbox closed, shutdown.");
                        break Ok(());
                    };
                    match msg {
                        ActiveRelayMessage::SetHomeRelay(is_home) => {
                            self.set_home_relay(is_home);
                            // We are in `run_connected`, so if we just became the home
                            // relay, publish `Connected` (the `RelayActor` only sets
                            // `Connecting` on the URL change since it cannot know our
                            // actual state).
                            if is_home {
                                self.my_relay
                                    .set_status(&self.url, RelayConnectionState::Connected);
                            }
                        }
                        ActiveRelayMessage::CheckConnection { local_ips, rebind_udp } => {
                            #[cfg(not(wasm_browser))]
                            if rebind_udp {
                                self.setup_udp(udp_info).await;
                            }
                            match client_stream.local_addr() {
                                Some(addr) if local_ips.contains(&addr.ip()) => {
                                    #[cfg(not(wasm_browser))]
                                    if !rebind_udp && let Some(u) = self.udp.as_mut() {
                                        u.on_network_change(Instant::now());
                                    }
                                    let data = state.ping_tracker.new_ping();
                                    let _ = tcp_ctrl_tx.try_send(ClientToRelayMsg::Ping(data));
                                }
                                Some(_) => break Err(e!(RunError::LocalIpInvalid)),
                                None => break Err(e!(RunError::LocalAddrMissing)),
                            }
                        }
                        #[cfg(test)]
                        ActiveRelayMessage::GetLocalAddr(sender) => {
                            let addr = client_stream.local_addr();
                            sender.send(addr).ok();
                        }
                        #[cfg(test)]
                        ActiveRelayMessage::PingServer(sender) => {
                            let data = rand::random();
                            state.test_pong = Some((data, sender));
                            let _ = tcp_ctrl_tx.try_send(ClientToRelayMsg::Ping(data));
                        }
                    }
                }
                // rc patch: flush a buffered TCP fallback datagram batch ahead of UDP recv
                // as soon as a receive slot opens so UDP bursts cannot starve TCP delivery.
                res = recv_tx.reserve(), if pending_tcp_recv.is_some() => {
                    match res {
                        Ok(permit) => {
                            if let Some(item) = pending_tcp_recv.take() {
                                permit.send(item);
                            }
                        }
                        Err(_) => {
                            debug!("Relay receive channel closed, shutdown.");
                            break Ok(());
                        }
                    }
                }
                // Give the already-buffered TCP batch the next available slot.
                res = std::future::poll_fn(|cx| {
                    #[cfg(not(wasm_browser))]
                    {
                        poll_udp_recv(self.udp.as_ref(), cx, &mut udp_rx_buf)
                    }
                    #[cfg(wasm_browser)]
                    {
                        let _ = cx;
                        std::task::Poll::<(usize, std::io::Result<usize>)>::Pending
                    }
                }), if udp_some && recv_room && pending_tcp_recv.is_none() => {
                    #[cfg(not(wasm_browser))]
                    {
                        if !self.handle_udp_recv(res.0, res.1, &udp_rx_buf)
                            || !self.drain_udp_recv(&mut udp_rx_buf)
                        {
                            break Ok(());
                        }
                    }
                    #[cfg(wasm_browser)]
                    let _ = res;
                }
                // rc patch: while the receive channel is full, UDP packets wait in the
                // socket buffer instead of being read and dropped; this wakes the loop
                // once there is room again.
                res = recv_tx.reserve(), if udp_some && !recv_room && pending_tcp_recv.is_none() => {
                    if res.is_err() {
                        debug!("Relay receive channel closed, shutdown.");
                        break Ok(());
                    }
                }
                // rc patch: gate TCP reads only on `pending_tcp_recv.is_none()` (never on
                // `recv_room`) so TCP Ping, Pong, Status, Restarting, Health, and WebSocket
                // control frames are still processed even when UDP fills the receive channel.
                msg = client_stream.next(), if pending_tcp_recv.is_none() => {
                    let Some(msg) = msg else {
                        break Err(e!(RunError::StreamClosedServer));
                    };
                    match msg {
                        Ok(msg) => {
                            // reset the ping timer, we have just received a message
                            ping_interval.reset();
                            if !self.handle_relay_msg(msg, &mut state, &mut pending_tcp_recv) {
                                break Ok(());
                            }
                        }
                        Err(err) => break Err(e!(RunError::ClientStreamRead, err)),
                    }
                }
                permit = tcp_data_tx.reserve(), if has_pending_tcp => {
                    if let Ok(permit) = permit
                        && let Some(batch) = pending_tcp.take()
                    {
                        permit.send(batch);
                    }
                }
                count = self.relay_datagrams_send.recv_many(
                    &mut send_datagrams_buf,
                    SEND_DATAGRAM_BATCH_SIZE,
                ), if !has_pending_tcp || udp_active => {
                    if count == 0 {
                        warn!("Datagram inbox closed, shutdown");
                        break Ok(());
                    };
                    self.reset_inactive_timeout();
                    #[cfg(not(wasm_browser))]
                    self.send_udp_batch(&mut send_datagrams_buf);
                    if send_datagrams_buf.is_empty() {
                        continue;
                    }
                    // A stalled WebSocket writer must not stop the independent UDP path.
                    // Its queue is bounded; QUIC will recover any dropped WS datagrams.
                    if !pending_tcp_room {
                        send_datagrams_buf.clear();
                        continue;
                    }
                    let batch = send_datagrams_buf
                        .drain(..)
                        .map(|item| ClientToRelayMsg::Datagrams {
                            dst_endpoint_id: item.remote_endpoint,
                            datagrams: item.datagrams,
                        })
                        .collect();
                    if let Err(mpsc::error::TrySendError::Full(batch)) = tcp_data_tx.try_send(batch) {
                        if let Some(existing) = pending_tcp.as_mut() {
                            existing.extend(batch);
                        } else {
                            pending_tcp = Some(batch);
                        }
                    }
                }
                _ = &mut self.inactive_timeout, if !self.is_home_relay && !self.kept() => {
                    debug!("Inactive for {RELAY_INACTIVE_CLEANUP_TIME:?}, exiting (running).");
                    break Ok(());
                }
            }
        };

        drop(tcp_ctrl_tx);
        drop(tcp_data_tx);
        if res.is_ok() && !writer_done {
            let _ = time::timeout(Duration::from_secs(1), tcp_writer).await;
        }

        res.map_err(|err| state.map_err(err))
    }

    fn handle_relay_msg(
        &mut self,
        msg: RelayToClientMsg,
        state: &mut ConnectedRelayState,
        pending_tcp_recv: &mut Option<RelayRecvDatagram>,
    ) -> bool {
        match msg {
            RelayToClientMsg::Datagrams {
                remote_endpoint_id,
                datagrams,
            } => {
                trace!(len = datagrams.contents.len(), "received msg");
                self.metrics.recv_relay_ws.inc_by(datagrams.contents.len() as _);
                match self.relay_datagrams_recv.try_send(RelayRecvDatagram {
                    carrier: RelayCarrier::Ws,
                    url: self.url.clone(),
                    src: remote_endpoint_id,
                    datagrams,
                }) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(item)) => {
                        debug_assert!(
                            pending_tcp_recv.is_none(),
                            "client_stream.next() is gated on pending_tcp_recv.is_none()"
                        );
                        *pending_tcp_recv = Some(item);
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        debug!("Relay receive channel closed, shutdown.");
                        return false;
                    }
                }
            }
            RelayToClientMsg::EndpointGone(_) => {}
            RelayToClientMsg::Ping(data) => state.pong_pending = Some(data),
            RelayToClientMsg::Pong(data) => {
                #[cfg(test)]
                {
                    if let Some((expected_data, sender)) = state.test_pong.take() {
                        if data == expected_data {
                            sender.send(()).ok();
                        } else {
                            state.test_pong = Some((expected_data, sender));
                        }
                    }
                }
                state.ping_tracker.pong_received(data);
                state.established = true;
            }
            RelayToClientMsg::Status(status) => match status {
                Status::Healthy => info!("Relay server reports: {status}"),
                Status::RateLimited => {
                    warn!("{status}");
                    // The relay sends this at most once per connection, but do not rely
                    // on the remote for the metric to count connections.
                    if !state.rate_limited {
                        state.rate_limited = true;
                        self.metrics.relay_conns_ratelimited.inc();
                    }
                }
                _ => warn!("Relay server reports problem: {status}"),
            },
            RelayToClientMsg::Restarting { .. } => {
                trace!("Ignoring {msg:?}")
            }
            // Deprecated variants, kept for backwards compatibility with older relay protocol versions.
            RelayToClientMsg::Health { problem } => {
                warn!("Relay server reports problem: {problem}");
            }
            _ => unreachable!(
                "got unknown RelayToClientMsg but iroh is released in sync with iroh-relay"
            ),
        }
        true
    }
}

/// rc patch: UDP fast path plumbing of the [`ActiveRelayActor`].
#[cfg(not(wasm_browser))]
impl ActiveRelayActor {
    /// A connected UDP socket pins its local address. Rebuild on both rebind
    /// and rekey, even with the same remote, and require a new PONG per family.
    async fn setup_udp(&mut self, info: Option<iroh_relay::udp_relay::UdpRelayInfo>) {
        if let Some(old) = self.udp.take() {
            old.send_bye_all();
        }
        self.udp_dns = None;
        self.udp_dns_next = None;
        if let Some(info) = info {
            self.udp = UdpFastPath::new(info, Instant::now(), &self.url).await;
            self.start_udp_dns();
        }
        let mut urls = self.my_relay.udp_relays.write().expect("poisoned");
        if self.udp.is_some() { urls.insert(self.url.clone()); } else { urls.remove(&self.url); }
    }

    /// Starts an A/AAAA lookup of the relay host when the UDP path only knows one IP family.
    ///
    /// Runs at most once per [`UDP_DNS_RETRY`], so a failed lookup, or a host whose other
    /// family appears later, is picked up without a reconnect.
    fn start_udp_dns(&mut self) {
        let now = Instant::now();
        if self.udp_dns.is_some()
            || self.udp_dns_next.is_some_and(|t| now < t)
            || !self.udp.as_ref().is_some_and(|u| u.wants_more_families())
        {
            return;
        }
        let Some(url::Host::Domain(host)) = self.url.host() else {
            return;
        };
        self.udp_dns_next = Some(now + UDP_DNS_RETRY);
        let host = host.to_string();
        let dns = self.dns_resolver.clone();
        let url = self.url.clone();
        self.udp_dns = Some(UdpDnsLookup(Box::pin(async move {
            match dns.lookup_ipv4_ipv6(host, UDP_DNS_TIMEOUT).await {
                Ok(ips) => ips.collect(),
                Err(err) => {
                    debug!(%url, "relay UDP: A/AAAA lookup failed: {err:#}");
                    Vec::new()
                }
            }
        })));
    }

    /// Handles one result of [`poll_udp_recv`].
    ///
    /// Returns `false` if the local receive channel is closed and the actor should stop.
    fn handle_udp_recv(&mut self, idx: usize, res: std::io::Result<usize>, buf: &[u8]) -> bool {
        use iroh_relay::udp_relay::{ServerUdpMsg, decode_server_msg};

        let Some(u) = self.udp.as_mut() else {
            return true;
        };
        let len = match res {
            Ok(len) => len,
            // Windows WSAECONNRESET on ICMP port unreachable: ignore.
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset => return true,
            Err(err) => {
                debug!(url = %self.url, "relay UDP recv error: {err}");
                u.on_socket_error(idx, Instant::now(), &self.url, "recv error");
                return true;
            }
        };
        let (src, datagrams) = match decode_server_msg(&buf[..len]) {
            Some(ServerUdpMsg::Pong { nonce }) => {
                u.on_pong(idx, nonce, Instant::now(), &self.url);
                return true;
            }
            Some(ServerUdpMsg::Recv {
                src_bytes,
                segment_size,
                payload,
            }) => {
                u.on_data(idx, Instant::now());
                let Some(src) = u.decode_src(src_bytes) else {
                    return true;
                };
                self.metrics.recv_relay_udp.inc_by(payload.len() as _);
                let datagrams = Datagrams {
                    ecn: None,
                    segment_size,
                    contents: bytes::Bytes::copy_from_slice(payload),
                };
                (src, datagrams)
            }
            None => return true,
        };
        self.reset_inactive_timeout();
        match self.relay_datagrams_recv.try_send(RelayRecvDatagram {
            carrier: RelayCarrier::Udp,
            url: self.url.clone(),
            src,
            datagrams,
        }) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                warn!("Dropping received UDP relay packet: receive channel full");
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                debug!("Relay receive channel closed, shutdown.");
                false
            }
        }
    }

    /// Consume only UDP-addressed items. Loss or an oversized segment is loss on
    /// that QUIC path; neither condition can enqueue the packet on WebSocket.
    fn send_udp_batch(&mut self, items: &mut Vec<RelaySendItem>) {
        items.retain(|item| {
            if item.carrier == RelayCarrier::Ws {
                return true;
            }
            if let Some(u) = self.udp.as_mut() && let Some(idx) = u.cur {
                let (sent, failed) = u.send_datagrams(item.remote_endpoint, &item.datagrams);
                self.metrics.send_relay_udp.inc_by(sent);
                self.metrics.send_relay.inc_by(sent);
                if failed {
                    u.on_socket_error(idx, Instant::now(), &self.url, "send error");
                }
            }
            false
        });
    }

    /// Drains up to [`UDP_RECV_BATCH_SIZE`] - 1 additional immediately available UDP
    /// packets after a wakeup from [`poll_udp_recv`], stopping early if the receive
    /// channel is full so OS socket buffers absorb backpressure instead of dropping.
    ///
    /// Returns `false` if the local receive channel is closed and the actor should stop.
    fn drain_udp_recv(&mut self, buf: &mut [u8]) -> bool {
        for _ in 1..UDP_RECV_BATCH_SIZE {
            if self.relay_datagrams_recv.capacity() == 0 {
                break;
            }
            let Some((idx, res)) = try_udp_recv(self.udp.as_ref(), buf) else {
                break;
            };
            if !self.handle_udp_recv(idx, res, buf) {
                return false;
            }
        }
        true
    }
}

/// Non-blocking sibling of [`poll_udp_recv`] used to batch-drain ready UDP packets.
#[cfg(not(wasm_browser))]
fn try_udp_recv(
    udp: Option<&UdpFastPath>,
    buf: &mut [u8],
) -> Option<(usize, std::io::Result<usize>)> {
    let u = udp?;
    let cur = u.cur;
    let order = (0..u.cands.len())
        .filter(|&i| Some(i) != cur)
        .chain(cur.into_iter().filter(|&i| i < u.cands.len()));
    for i in order {
        match u.cands[i].socket.try_recv(buf) {
            Ok(len) => return Some((i, Ok(len))),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) => return Some((i, Err(err))),
        }
    }
    None
}

/// Polls every UDP fast path socket for one received packet.
///
/// Standby families are polled before the active one so their rare PONGs are not starved
/// by a busy data socket. Returns the candidate index and the receive result.
#[cfg(not(wasm_browser))]
fn poll_udp_recv(
    udp: Option<&UdpFastPath>,
    cx: &mut std::task::Context<'_>,
    buf: &mut [u8],
) -> std::task::Poll<(usize, std::io::Result<usize>)> {
    use std::task::Poll;

    let Some(u) = udp else {
        return Poll::Pending;
    };
    let cur = u.cur;
    let order = (0..u.cands.len())
        .filter(|&i| Some(i) != cur)
        .chain(cur.into_iter().filter(|&i| i < u.cands.len()));
    for i in order {
        let mut rb = tokio::io::ReadBuf::new(buf);
        match u.cands[i].socket.poll_recv(cx, &mut rb) {
            Poll::Ready(Ok(())) => return Poll::Ready((i, Ok(rb.filled().len()))),
            Poll::Ready(Err(err)) => return Poll::Ready((i, Err(err))),
            Poll::Pending => {}
        }
    }
    Poll::Pending
}

/// Logs at most once per period and counts what it held back.
#[derive(Debug, Default)]
struct LogLimiter {
    last: Option<Instant>,
    suppressed: u32,
}

impl LogLimiter {
    /// Returns `Some(n)` if a line may be logged now, `n` being how many were held back
    /// since the previous one; `None` if this one should be held back.
    fn allow(&mut self, now: Instant, period: Duration) -> Option<u32> {
        if self
            .last
            .is_some_and(|t| now.saturating_duration_since(t) < period)
        {
            self.suppressed = self.suppressed.saturating_add(1);
            return None;
        }
        self.last = Some(now);
        Some(std::mem::take(&mut self.suppressed))
    }
}

/// The relay URL for logs, without credentials, query (e.g. `?rc-cert=`) or fragment.
fn redact_relay_url(url: &RelayUrl) -> String {
    let mut u: Url = (**url).clone();
    u.set_query(None);
    u.set_fragment(None);
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.to_string()
}

/// An error's text for logs, with the relay URL's query string (if any) blanked out.
fn redact_relay_error(url: &RelayUrl, err: &dyn std::fmt::Display) -> String {
    let text = format!("{err:#}");
    match url.query() {
        Some(q) if !q.is_empty() => text.replace(q, "<redacted>"),
        _ => text,
    }
}

/// Shared state when the [`ActiveRelayActor`] is connected to a relay server.
#[derive(Debug)]
struct ConnectedRelayState {
    /// Tracks pings we have sent, awaits pong replies.
    ping_tracker: PingTracker,
    /// A pong we need to send ASAP.
    pong_pending: Option<[u8; 8]>,
    /// Whether the connection is to be considered established.
    ///
    /// This is set to `true` once a pong was received from the server.
    established: bool,
    /// Whether the relay reported that it is rate-limiting this connection.
    ///
    /// Used to count each affected connection only once.
    rate_limited: bool,
    #[cfg(test)]
    test_pong: Option<([u8; 8], oneshot::Sender<()>)>,
}

impl ConnectedRelayState {
    fn map_err(&self, error: RunError) -> RelayConnectionError {
        if self.established {
            e!(RelayConnectionError::Established, error)
        } else {
            e!(RelayConnectionError::Handshake, error)
        }
    }
}

pub(super) enum RelayActorMessage {
    MaybeCloseRelaysOnRebind,
    NetworkChange {
        report: Report,
    },
    /// Trigger an immediate health check on all relay connections.
    ///
    /// Sent after a major network change to detect broken connections faster
    /// using RTT-based timeouts instead of the default 5s ping timeout.
    CheckConnectionAfterNetworkChange,
}

#[derive(Debug, Clone)]
pub(crate) struct RelaySendItem {
    /// The destination for the datagrams.
    pub(crate) remote_endpoint: EndpointId,
    /// End-to-end carrier selected by the QUIC path.
    pub(crate) carrier: RelayCarrier,
    /// The home relay of the remote endpoint.
    pub(crate) url: RelayUrl,
    /// One or more datagrams to send.
    pub(crate) datagrams: Datagrams,
}

pub(super) struct RelayActor {
    config: Config,
    /// Queue on which to put received datagrams.
    relay_datagram_recv_queue: mpsc::Sender<RelayRecvDatagram>,
    /// The actors managing each currently used relay server.
    ///
    /// These actors will exit when they have any inactivity.  Otherwise they will keep
    /// trying to maintain a connection to the relay server as needed.
    active_relays: BTreeMap<RelayUrl, ActiveRelayHandle>,
    /// The tasks for the [`ActiveRelayActor`]s in `active_relays` above.
    active_relay_tasks: JoinSet<()>,
    cancel_token: CancellationToken,
}

#[derive(Debug, Clone)]
pub(crate) struct Config {
    pub my_relay: HomeRelayWatch,
    pub secret_key: SecretKey,
    #[cfg(not(wasm_browser))]
    pub dns_resolver: DnsResolver,
    /// Proxy
    pub proxy_url: Option<Url>,
    /// If the last net_report report, reports IPv6 to be available.
    pub ipv6_reported: Arc<AtomicBool>,
    pub tls_config: rustls::ClientConfig,
    pub metrics: Arc<SocketMetrics>,
    /// Per-relay configuration. Consulted when starting a connection to
    /// look up the auth token and any future per-relay options.
    pub relay_map: RelayMap,
}

/// Connection state of the home relay.
///
/// Published via [`HomeRelayWatch`] so that [`Endpoint::online`] and the public
/// [`Endpoint::home_relay_status`] watcher can observe the connection state.
/// This type is `pub(crate)`; the public surface lives on
/// [`crate::endpoint::RelayStatus`], and this enum is intentionally free to
/// evolve without affecting the public API.
///
/// [`Endpoint::online`]: crate::Endpoint::online
/// [`Endpoint::home_relay_status`]: crate::Endpoint::home_relay_status
#[derive(Debug, Clone)]
pub(crate) enum RelayConnectionState {
    /// Dialing or performing the relay handshake.
    Connecting,
    /// Connected and handshaked.
    Connected,
    /// Not connected. Either the connection was lost after having been
    /// established, or an attempt to connect failed.
    ///
    /// `last_failure` carries the most recent connection failure, if any. The
    /// initial transition into this state (before any attempt has produced
    /// an error) carries `None`.
    ///
    /// The `Arc` is compared by pointer identity: each new failure produces
    /// a fresh allocation, so the watcher fires on every new error.
    Disconnected {
        last_failure: Option<Arc<RelayConnectionFailure>>,
    },
}

impl RelayConnectionState {
    pub(crate) fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }

    pub(crate) fn last_failure(&self) -> Option<&RelayConnectionFailure> {
        match self {
            Self::Disconnected { last_failure } => last_failure.as_deref(),
            _ => None,
        }
    }
}

impl PartialEq for RelayConnectionState {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Connecting, Self::Connecting) | (Self::Connected, Self::Connected) => true,
            (Self::Disconnected { last_failure: a }, Self::Disconnected { last_failure: b }) => {
                match (a, b) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

impl Eq for RelayConnectionState {}

/// A failed attempt to connect to a relay server, or a lost connection.
///
/// Contains the type-erased error, together with whatever we could classify from it
/// while the concrete error type was still at hand.
#[derive(Debug)]
pub(crate) struct RelayConnectionFailure {
    error: AnyError,
    auth_denied_reason: Option<String>,
}

impl RelayConnectionFailure {
    fn new(error: RelayConnectionError) -> Self {
        Self {
            auth_denied_reason: auth_denied_reason(&error).map(ToOwned::to_owned),
            error: AnyError::from(error),
        }
    }

    /// Returns the type-erased error.
    pub(crate) fn error(&self) -> &AnyError {
        &self.error
    }

    /// Returns the reason if the relay server denied our authentication.
    pub(crate) fn auth_denied_reason(&self) -> Option<&str> {
        self.auth_denied_reason.as_deref()
    }
}

/// Returns the reason if `error` was caused by the relay server denying our authentication.
fn auth_denied_reason(error: &RelayConnectionError) -> Option<&str> {
    match error {
        RelayConnectionError::Dial {
            source:
                DialError::Connect {
                    source:
                        ConnectError::Handshake {
                            source: handshake::Error::ServerDeniedAuth { reason, .. },
                            ..
                        },
                    ..
                },
            ..
        } => Some(reason),
        _ => None,
    }
}

/// Shared watchable for the home relay URL and connection status.
///
/// Owned by [`RelayActor`] and cloned into each [`ActiveRelayActor`].
///
/// # Write discipline
///
/// The [`RelayActor`] writes the URL (via [`Self::set`] and [`Self::clear`]).
/// Each [`ActiveRelayActor`] updates only the status (via [`Self::set_status`]),
/// which guards against stale writes: if another relay has become home since this actor
/// was designated, the write is silently dropped.
#[derive(Debug, Clone)]
pub(crate) struct HomeRelayWatch {
    inner: Watchable<Option<RelayStatus>>,
    pub(crate) udp_relays: crate::socket::transports::UdpRelayUrls,
}

impl Default for HomeRelayWatch {
    fn default() -> Self {
        Self {
            inner: Watchable::new(None),
            udp_relays: Default::default(),
        }
    }
}

impl HomeRelayWatch {
    /// Set the home relay URL and status. Used by [`RelayActor`] on relay changes.
    fn set(&self, url: RelayUrl, state: RelayConnectionState) {
        let _ = self.inner.set(Some(RelayStatus::new(url, state)));
    }

    /// Clear the home relay (no preferred relay). Used by [`RelayActor`].
    fn clear(&self) {
        let _ = self.inner.set(None);
    }

    /// Update the status, but only if `url` is still the current home relay.
    ///
    /// This is the only write method [`ActiveRelayActor`] should use. It prevents a
    /// demoted actor from overwriting a newer home relay's status: the [`RelayActor`]
    /// updates the URL in the watchable *before* sending `SetHomeRelay(false)`, so by
    /// the time the old actor tries to write, the URL no longer matches.
    fn set_status(&self, url: &RelayUrl, state: RelayConnectionState) {
        if self.inner.get().as_ref().map(RelayStatus::url) == Some(url) {
            let _ = self.inner.set(Some(RelayStatus::new(url.clone(), state)));
        }
    }

    fn get(&self) -> Option<RelayStatus> {
        self.inner.get()
    }

    pub(crate) fn watch(&self) -> n0_watcher::Direct<Option<RelayStatus>> {
        self.inner.watch()
    }
}

impl RelayActor {
    pub(super) fn new(
        config: Config,
        relay_datagram_recv_queue: mpsc::Sender<RelayRecvDatagram>,
        cancel_token: CancellationToken,
    ) -> Self {
        Self {
            config,
            relay_datagram_recv_queue,
            active_relays: Default::default(),
            active_relay_tasks: JoinSet::new(),
            cancel_token,
        }
    }

    pub(super) async fn run(
        mut self,
        mut receiver: mpsc::Receiver<RelayActorMessage>,
        mut datagram_send_channel: mpsc::Receiver<RelaySendItem>,
    ) {
        // rc patch: relays marked `keep` in the relay map always have an actor.
        let mut keep_tick = time::interval(KEEP_CHECK_INTERVAL);
        keep_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                biased;
                _ = self.cancel_token.cancelled() => {
                    debug!("shutting down");
                    break;
                }
                _ = keep_tick.tick() => {
                    self.ensure_kept_relays();
                }
                Some(res) = self.active_relay_tasks.join_next() => {
                    log_active_relay_task_result(res);
                    self.reap_active_relays();
                }
                msg = receiver.recv() => {
                    let Some(msg) = msg else {
                        debug!("Inbox dropped, shutting down.");
                        break;
                    };
                    let cancel_token = self.cancel_token.child_token();
                    cancel_token.run_until_cancelled(self.handle_msg(msg)).await;
                }
                item = datagram_send_channel.recv() => {
                    let Some(item) = item else {
                        debug!("Datagram send channel dropped, shutting down.");
                        break;
                    };
                    self.try_send_datagram(item);
                }
            }
        }

        // try shutdown
        if time::timeout(Duration::from_secs(3), self.close_all_active_relays())
            .await
            .is_err()
        {
            warn!("Failed to shut down all ActiveRelayActors");
        }
    }

    async fn handle_msg(&mut self, msg: RelayActorMessage) {
        match msg {
            RelayActorMessage::NetworkChange { report } => {
                self.on_network_change(report).await;
            }
            RelayActorMessage::MaybeCloseRelaysOnRebind => {
                self.maybe_close_relays_on_rebind().await;
            }
            RelayActorMessage::CheckConnectionAfterNetworkChange => {
                self.check_connection_after_network_change().await;
            }
        }
    }

    /// Sends datagrams to the correct [`ActiveRelayActor`].
    ///
    /// If that actor's queue is full the datagrams are dropped and noq treats them as
    /// lost, like the UDP transport does when its socket is not ready.
    fn try_send_datagram(&mut self, item: RelaySendItem) {
        let url = item.url.clone();
        // remote-control patch (see PATCHES.md): always send over the requested
        // relay URL instead of redirecting through another relay's route cache.
        // When an endpoint already heard from a peer on one relay (e.g. a public
        // home relay) and later opens a path or keeper on another relay (e.g. the
        // peer's self-hosted relay), redirecting silently sends the packets over
        // the old relay and never connects to the requested relay.
        let handle = self.active_relay_handle(url.clone());
        match handle.datagrams_send_queue.try_send(item) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => {
                warn!(?url, "Dropped datagram(s): ActiveRelayActor closed.");
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                // remote-control patch (see PATCHES.md): waiting here would stop this
                // loop, so one relay that is down (its queue only drains every few
                // seconds) would hold back datagrams to every other relay.
                trace!(?url, "Dropped datagram(s): ActiveRelayActor queue full.");
            }
        }
    }

    async fn on_network_change(&mut self, report: Report) {
        let prev = self.config.my_relay.get();
        let prev_url = prev.as_ref().map(RelayStatus::url);
        // A report started before removal may arrive after the map changed.
        let home = report.preferred_relay.filter(|url| self.config.relay_map.contains(url));
        if home.as_ref() == prev_url {
            // No change.
            return;
        }

        if let Some(relay_url) = &home {
            self.config.metrics.relay_home_change.inc();

            // On change, notify all currently connected relay servers and
            // start connecting to our home relay if we are not already.
            info!("home is now relay {}, was {:?}", relay_url, prev_url);
            // Publish `Connecting` initially. If an `ActiveRelayActor` already
            // exists for this URL it will republish its actual status (e.g.
            // `Connected`) when it receives the `SetHomeRelay(true)` message
            // sent below.
            self.config
                .my_relay
                .set(relay_url.clone(), RelayConnectionState::Connecting);
        } else {
            self.config.my_relay.clear();
        }
        self.set_home_relay(home).await;
    }

    async fn set_home_relay(&mut self, home_url: Option<RelayUrl>) {
        let home_url_ref = home_url.as_ref();
        n0_future::join_all(self.active_relays.iter().map(|(url, handle)| async move {
            let is_preferred = Some(url) == home_url_ref;
            handle
                .inbox_addr
                .send(ActiveRelayMessage::SetHomeRelay(is_preferred))
                .await
                .ok()
        }))
        .await;
        if let Some(home_url) = home_url {
            self.active_relay_handle(home_url);
        }
    }

    /// rc patch: starts an actor for every relay marked `keep` that has none
    /// (never started, or it gave up and exited).
    fn ensure_kept_relays(&mut self) {
        let kept: Vec<RelayUrl> = self
            .config
            .relay_map
            .relays::<Vec<Arc<RelayConfig>>>()
            .into_iter()
            .filter(|c| c.keep)
            .map(|c| c.url.clone())
            .collect();
        for url in kept {
            if !self.active_relays.contains_key(&url) {
                debug!(%url, "starting kept relay");
                self.active_relay_handle(url);
            }
        }
    }

    /// Returns the handle of the [`ActiveRelayActor`].
    fn active_relay_handle(&mut self, url: RelayUrl) -> ActiveRelayHandle {
        match self.active_relays.get(&url) {
            Some(e) => e.clone(),
            None => {
                let handle = self.start_active_relay(url.clone());
                if Some(&url) == self.config.my_relay.get().as_ref().map(RelayStatus::url)
                    && let Err(err) = handle
                        .inbox_addr
                        .try_send(ActiveRelayMessage::SetHomeRelay(true))
                {
                    error!("Home relay not set, send to new actor failed: {err:#}.");
                }
                self.active_relays.insert(url, handle.clone());
                self.log_active_relay();
                handle
            }
        }
    }

    fn start_active_relay(&mut self, url: RelayUrl) -> ActiveRelayHandle {
        debug!(?url, "Adding relay connection");

        let auth_token = self
            .config
            .relay_map
            .get(&url)
            .and_then(|cfg| cfg.auth_token.clone());
        let connection_opts = RelayConnectionOptions {
            secret_key: self.config.secret_key.clone(),
            #[cfg(not(wasm_browser))]
            dns_resolver: self.config.dns_resolver.clone(),
            proxy_url: self.config.proxy_url.clone(),
            prefer_ipv6: self.config.ipv6_reported.clone(),
            tls_config: self.config.tls_config.clone(),
            auth_token,
        };

        // TODO: Replace 64 with PER_CLIENT_SEND_QUEUE_DEPTH once that's unused
        let (send_datagram_tx, send_datagram_rx) = mpsc::channel(64);
        let (inbox_tx, inbox_rx) = mpsc::channel(64);
        let span = info_span!("active-relay", %url);
        let opts = ActiveRelayActorOptions {
            url,
            inbox: inbox_rx,
            relay_datagrams_send: send_datagram_rx,
            relay_datagrams_recv: self.relay_datagram_recv_queue.clone(),
            connection_opts,
            stop_token: self.cancel_token.child_token(),
            metrics: self.config.metrics.clone(),
            my_relay: self.config.my_relay.clone(),
            relay_map: self.config.relay_map.clone(),
        };
        let actor = ActiveRelayActor::new(opts);
        self.active_relay_tasks.spawn(
            async move {
                actor.run().await;
            }
            .instrument(span),
        );
        let handle = ActiveRelayHandle {
            inbox_addr: inbox_tx,
            datagrams_send_queue: send_datagram_tx,
        };
        self.log_active_relay();
        handle
    }

    /// Triggers an immediate health check on all relay connections after a network change.
    async fn check_connection_after_network_change(&mut self) {
        self.send_check_connection(false).await;
    }

    /// Closes the relay connections not originating from a local IP address.
    ///
    /// Called in response to a rebind, any relay connection originating from an address
    /// that's not known to be currently a local IP address should be closed.  All the other
    /// relay connections are pinged.
    async fn maybe_close_relays_on_rebind(&mut self) {
        self.send_check_connection(true).await;
        self.log_active_relay();
    }

    /// Sends a [`ActiveRelayMessage::CheckConnection`] to all active relays with current
    /// local IPs.
    async fn send_check_connection(&self, rebind_udp: bool) {
        #[cfg(not(wasm_browser))]
        let ifs = interfaces::State::new().await;
        #[cfg(not(wasm_browser))]
        let local_ips: Vec<_> = ifs
            .interfaces
            .values()
            .flat_map(|netif| netif.addrs())
            .map(|ipnet| ipnet.addr())
            .collect();
        // In browsers, we don't have this information. This will do the right thing
        // in the ActiveRelayActor, though.
        #[cfg(wasm_browser)]
        let local_ips = Vec::new();
        let send_futs = self.active_relays.values().map(|handle| {
            let local_ips = local_ips.clone();
            async move {
                handle
                    .inbox_addr
                    .send(ActiveRelayMessage::CheckConnection { local_ips, rebind_udp })
                    .await
                    .ok();
            }
        });
        n0_future::join_all(send_futs).await;
    }

    /// Cleans up [`ActiveRelayActor`]s which have stopped running.
    fn reap_active_relays(&mut self) {
        self.active_relays
            .retain(|_url, handle| !handle.inbox_addr.is_closed());

        // Make sure home relay exists
        if let Some(status) = self.config.my_relay.get() {
            self.active_relay_handle(status.url().clone());
        }
        self.log_active_relay();
    }

    /// Stops all [`ActiveRelayActor`]s and awaits for them to finish.
    async fn close_all_active_relays(&mut self) {
        self.cancel_token.cancel();
        let mut tasks = std::mem::take(&mut self.active_relay_tasks);
        // Drain instead of `join_all`, which panics on any `JoinError`.
        while let Some(res) = tasks.join_next().await {
            log_active_relay_task_result(res);
        }

        self.log_active_relay();
    }

    fn log_active_relay(&self) {
        debug!("{} active relay conns{}", self.active_relays.len(), {
            let mut s = String::new();
            if !self.active_relays.is_empty() {
                s += ":";
                for endpoint in self.active_relay_sorted() {
                    s += &format!(" relay-{endpoint}");
                }
            }
            s
        });
    }

    fn active_relay_sorted(&self) -> impl Iterator<Item = RelayUrl> + use<> {
        let mut ids: Vec<_> = self.active_relays.keys().cloned().collect();
        ids.sort();

        ids.into_iter()
    }
}

/// Reports how one [`ActiveRelayActor`] task ended, in the run loop and on shutdown.
fn log_active_relay_task_result(res: Result<(), JoinError>) {
    match res {
        Ok(()) => (),
        Err(err) if err.is_panic() => error!("ActiveRelayActor task panicked: {err:#?}"),
        Err(err) if err.is_cancelled() => error!("ActiveRelayActor cancelled: {err:#?}"),
        Err(err) => error!("ActiveRelayActor failed: {err:#?}"),
    }
}

/// Handle to one [`ActiveRelayActor`].
#[derive(Debug, Clone)]
struct ActiveRelayHandle {
    inbox_addr: mpsc::Sender<ActiveRelayMessage>,
    datagrams_send_queue: mpsc::Sender<RelaySendItem>,
}

/// A single datagram received from a relay server.
///
/// This could be either a QUIC or DISCO packet.
#[derive(Debug)]
pub(crate) struct RelayRecvDatagram {
    pub(crate) carrier: RelayCarrier,
    pub(crate) url: RelayUrl,
    pub(crate) src: EndpointId,
    pub(crate) datagrams: Datagrams,
}

/// rc patch: one relay IP family's connected socket towards the relay's UDP port.
#[cfg(not(wasm_browser))]
#[derive(Debug)]
struct UdpCandidate {
    socket: tokio::net::UdpSocket,
    addr: std::net::SocketAddr,
    /// Last time a valid PONG or data packet arrived on this socket.
    ///
    /// Cleared when the candidate fails, so only a fresh reply makes it a standby again.
    last_rx: Option<Instant>,
    /// Smoothed PING/READY round-trip time.
    rtt: Option<Duration>,
}

/// rc patch: UDP data channel to the relay (see `iroh_relay::udp_relay`).
///
/// Holds one connected socket per relay IP family: the TCP connection's family, plus the
/// other family when DNS returns it. Data uses at most one of them (`cur`); the others are
/// standbys that are probed every [`Self::STANDBY_PROBE_INTERVAL`]. Sockets survive
/// TCP backoff but never a session token change or network rebind.
#[cfg(not(wasm_browser))]
struct UdpFastPath {
    cands: Vec<UdpCandidate>,
    token: [u8; iroh_relay::udp_relay::TOKEN_LEN],
    port: u16,
    /// Candidate carrying data; `None` while datagrams go over TCP.
    cur: Option<usize>,
    /// When `cur` was picked; the dead timer runs from the later of this and its last reply.
    cur_since: Instant,
    /// Outstanding PING/READY nonces: (nonce, candidate index, sent at).
    sent: [UdpSentSlot; 8],
    sent_idx: usize,
    /// Gap before the next probe round while on TCP; doubles up to [`Self::PROBE_MAX`].
    probe_delay: Duration,
    /// When standby families are next probed while one is active.
    next_standby_probe: Instant,
    /// When [`Self::on_tick`] should run next (`None` while idle with no open session).
    next_tick: Option<Instant>,
    tx_buf: [u8; iroh_relay::udp_relay::MAX_UDP_FRAME_LEN],
    last_src_cache: Option<([u8; 32], EndpointId)>,
    warn_limit: LogLimiter,
    /// No session in this process ([`crate::socket::fast_conns_open`]): no READY keepalive
    /// and no probes; data goes over TCP and the server's downlink route lapses.
    idle: bool,
}

#[cfg(not(wasm_browser))]
type UdpSentSlot = ([u8; iroh_relay::udp_relay::NONCE_LEN], usize, Option<Instant>);

#[cfg(not(wasm_browser))]
impl std::fmt::Debug for UdpFastPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpFastPath")
            .field(
                "cands",
                &self.cands.iter().map(|c| c.addr).collect::<Vec<_>>(),
            )
            .field("cur", &self.cur)
            .finish_non_exhaustive()
    }
}

#[cfg(not(wasm_browser))]
impl UdpFastPath {
    /// READY cadence on the active candidate.
    const KEEPALIVE: Duration = Duration::from_secs(1);
    /// No reply on the active candidate for this long (2-3 missed READY replies) means the
    /// path is dead: datagrams move to a standby family or to TCP right away.
    const DEAD_AFTER: Duration = Duration::from_millis(2500);
    /// First gap between probe rounds while on TCP.
    const PROBE_MIN: Duration = Duration::from_millis(100);
    /// Longest gap between probe rounds while on TCP.
    const PROBE_MAX: Duration = Duration::from_secs(5);
    /// How often standby families are probed while one family is active.
    const STANDBY_PROBE_INTERVAL: Duration = Duration::from_secs(10);
    /// A standby that answered within this window may take over without a new probe
    /// (allows one missed 10 s standby probe before expiring the standby family).
    const STANDBY_FRESH: Duration = Duration::from_secs(25);
    /// At most one fallback warning per this interval.
    const WARN_INTERVAL: Duration = Duration::from_secs(30);
    const EMPTY_SLOT: UdpSentSlot = ([0u8; iroh_relay::udp_relay::NONCE_LEN], 0, None);

    async fn new(
        info: iroh_relay::udp_relay::UdpRelayInfo,
        now: Instant,
        url: &RelayUrl,
    ) -> Option<Self> {
        let cand = Self::bind(info.addr, url).await?;
        let mut this = Self {
            cands: vec![cand],
            token: info.token,
            port: info.addr.port(),
            cur: None,
            cur_since: now,
            sent: [Self::EMPTY_SLOT; 8],
            sent_idx: 0,
            probe_delay: Self::PROBE_MIN,
            next_standby_probe: now + Self::STANDBY_PROBE_INTERVAL,
            next_tick: Some(now),
            tx_buf: [0u8; iroh_relay::udp_relay::MAX_UDP_FRAME_LEN],
            last_src_cache: None,
            warn_limit: LogLimiter::default(),
            idle: false,
        };
        this.start_probing(now);
        Some(this)
    }

    async fn bind(addr: std::net::SocketAddr, url: &RelayUrl) -> Option<UdpCandidate> {
        match iroh_relay::udp_relay::bind_client_udp_socket(addr).await {
            Ok(socket) => {
                // Ensure the Tokio I/O driver observes initial WRITABLE readiness
                // (especially on Windows IOCP/AFD) so the first `try_send` probe
                // does not immediately return `WouldBlock`.
                let _ = n0_future::time::timeout(Duration::from_millis(50), socket.writable()).await;
                Some(UdpCandidate {
                    socket,
                    addr,
                    last_rx: None,
                    rtt: None,
                })
            }
            Err(err) => {
                debug!(%url, peer = %addr, "failed to bind relay UDP socket: {err}");
                None
            }
        }
    }

    fn is_active(&self) -> bool {
        self.cur.is_some()
    }

    fn has_family(&self, v4: bool) -> bool {
        self.cands
            .iter()
            .any(|c| c.addr.ip().to_canonical().is_ipv4() == v4)
    }

    /// Whether DNS could still add an IP family.
    fn wants_more_families(&self) -> bool {
        !(self.has_family(true) && self.has_family(false))
    }

    /// Adds a socket for each IP family in `ips` that has none yet, and probes it.
    async fn add_candidates(&mut self, ips: Vec<IpAddr>, now: Instant, url: &RelayUrl) {
        for ip in ips {
            let ip = ip.to_canonical();
            if self.has_family(ip.is_ipv4()) {
                continue;
            }
            let addr = std::net::SocketAddr::new(ip, self.port);
            let Some(cand) = Self::bind(addr, url).await else {
                continue;
            };
            debug!(%url, peer = %addr, "relay UDP: probing other IP family");
            self.cands.push(cand);
            self.send_ping(self.cands.len() - 1, now);
        }
    }

    fn track(&mut self, idx: usize, now: Instant) -> [u8; iroh_relay::udp_relay::NONCE_LEN] {
        let nonce: [u8; iroh_relay::udp_relay::NONCE_LEN] = rand::random();
        self.sent[self.sent_idx] = (nonce, idx, Some(now));
        self.sent_idx = (self.sent_idx + 1) % self.sent.len();
        nonce
    }

    /// Sends a probe-only PING (does not activate server-to-client UDP forwarding).
    fn send_ping(&mut self, idx: usize, now: Instant) {
        let nonce = self.track(idx, now);
        let frame = iroh_relay::udp_relay::encode_ping(&self.token, nonce);
        let _ = self.cands[idx].socket.try_send(&frame);
    }

    /// Sends READY, which activates/refreshes the server's UDP downlink to this socket.
    fn send_ready(&mut self, idx: usize, now: Instant) {
        let nonce = self.track(idx, now);
        let frame = iroh_relay::udp_relay::encode_ready(&self.token, nonce);
        let _ = self.cands[idx].socket.try_send(&frame);
    }

    /// Asks the server to stop UDP downlink now, on every family in case one is dead.
    fn send_bye_all(&self) {
        let frame = iroh_relay::udp_relay::encode_bye(&self.token);
        for c in &self.cands {
            let _ = c.socket.try_send(&frame);
        }
    }

    fn start_probing(&mut self, now: Instant) {
        if !crate::socket::fast_conns_open() {
            self.idle = true;
            self.next_tick = None;
            return;
        }
        self.idle = false;
        self.probe_delay = Self::PROBE_MIN;
        self.probe_round(now);
    }

    fn probe_round(&mut self, now: Instant) {
        for i in 0..self.cands.len() {
            self.send_ping(i, now);
        }
        self.next_tick = Some(now + self.probe_delay);
        self.probe_delay = (self.probe_delay * 2).min(Self::PROBE_MAX);
    }

    fn on_tick(&mut self, now: Instant, url: &RelayUrl) {
        // rc patch: the 1 s READY keepalive costs a phone its radio sleep; it is only
        // worth it while a session needs the fast path. Without one, data rides TCP.
        let wanted = crate::socket::fast_conns_open();
        if !wanted {
            if !self.idle {
                self.idle = true;
                if self.cur.take().is_some() {
                    self.send_bye_all();
                    debug!(%url, "relay UDP data channel idle: no session");
                }
            }
            self.next_tick = None;
            return;
        }
        if self.idle {
            debug!(%url, "relay UDP data channel: session open, probing");
            self.start_probing(now);
            return;
        }
        let Some(i) = self.cur else {
            self.probe_round(now);
            return;
        };
        let heard = self.cands[i]
            .last_rx
            .map_or(self.cur_since, |t| t.max(self.cur_since));
        if now.saturating_duration_since(heard) >= Self::DEAD_AFTER {
            self.fail(i, now, url, "timed out");
            return;
        }
        self.send_ready(i, now);
        if now >= self.next_standby_probe {
            for j in (0..self.cands.len()).filter(|&j| j != i) {
                self.send_ping(j, now);
            }
            self.next_standby_probe = now + Self::STANDBY_PROBE_INTERVAL;
        }
        // Wake exactly at the dead deadline so death is declared without extra delay.
        self.next_tick = Some((now + Self::KEEPALIVE).min(heard + Self::DEAD_AFTER));
    }

    fn on_pong(
        &mut self,
        idx: usize,
        nonce: [u8; iroh_relay::udp_relay::NONCE_LEN],
        now: Instant,
        url: &RelayUrl,
    ) {
        let Some(slot) = self
            .sent
            .iter_mut()
            .find(|s| s.2.is_some() && s.0 == nonce)
        else {
            return;
        };
        let (_, sent_on, sent_at) = std::mem::replace(slot, Self::EMPTY_SLOT);
        // A PONG must come back on the socket that sent the PING.
        let Some(sent_at) = sent_at.filter(|_| sent_on == idx && idx < self.cands.len()) else {
            return;
        };
        let sample = now.saturating_duration_since(sent_at);
        let c = &mut self.cands[idx];
        c.rtt = Some(c.rtt.map_or(sample, |r| (r * 3 + sample) / 4));
        c.last_rx = Some(now);
        if self.cur.is_none() {
            self.activate(idx, now, url);
        }
    }

    fn activate(&mut self, idx: usize, now: Instant, url: &RelayUrl) {
        if self.idle {
            // A late PONG to a probe from before it went idle.
            return;
        }
        self.cur = Some(idx);
        self.cur_since = now;
        self.send_ready(idx, now);
        self.next_tick = Some(now + Self::KEEPALIVE);
        self.next_standby_probe = now + Self::STANDBY_PROBE_INTERVAL;
        info!(%url, peer = %self.cands[idx].addr, "relay UDP data channel active");
    }

    /// Notes a data packet. Only PONGs activate the path: data may still arrive on a route
    /// the server set up for the previous token.
    fn on_data(&mut self, idx: usize, now: Instant) {
        if let Some(c) = self.cands.get_mut(idx) {
            c.last_rx = Some(now);
        }
    }

    fn on_socket_error(&mut self, idx: usize, now: Instant, url: &RelayUrl, reason: &str) {
        if idx < self.cands.len() {
            self.fail(idx, now, url, reason);
        }
    }

    /// Takes candidate `i` out of service. If it carried data, moves data to a standby
    /// family that answered recently, or resumes probing without forwarding data.
    fn fail(&mut self, i: usize, now: Instant, url: &RelayUrl, reason: &str) {
        self.cands[i].last_rx = None;
        self.cands[i].rtt = None;
        if self.cur != Some(i) {
            return;
        }
        let standby = (0..self.cands.len())
            .filter(|&j| j != i)
            .filter(|&j| {
                self.cands[j]
                    .last_rx
                    .is_some_and(|t| now.saturating_duration_since(t) < Self::STANDBY_FRESH)
            })
            .min_by_key(|&j| self.cands[j].rtt.unwrap_or(Duration::MAX));
        let loud = self.warn_limit.allow(now, Self::WARN_INTERVAL);
        let from = self.cands[i].addr;
        if let Some(j) = standby {
            self.cur = Some(j);
            self.cur_since = now;
            self.send_ready(j, now);
            self.next_tick = Some(now + Self::KEEPALIVE);
            let to = self.cands[j].addr;
            match loud {
                Some(held_back) => warn!(%url, %from, %to, suppressed = held_back,
                    "relay UDP data channel {reason}, switched IP family"),
                None => debug!(%url, %from, %to, "relay UDP data channel {reason}, switched IP family"),
            }
            return;
        }
        self.cur = None;
        self.start_probing(now);
        match loud {
            Some(held_back) => warn!(%url, peer = %from, suppressed = held_back,
                "relay UDP data channel {reason}, probing"),
            None => debug!(%url, peer = %from, "relay UDP data channel {reason}, probing"),
        }
    }

    /// Re-checks every family right away after a local network change.
    fn on_network_change(&mut self, now: Instant) {
        let Some(cur) = self.cur else {
            self.start_probing(now);
            return;
        };
        for i in 0..self.cands.len() {
            if i == cur {
                // READY also moves the server's downlink if our NAT mapping changed.
                self.send_ready(i, now);
            } else {
                self.send_ping(i, now);
            }
        }
    }

    fn decode_src(&mut self, src_bytes: [u8; 32]) -> Option<EndpointId> {
        if let Some((cached_bytes, cached_id)) = self.last_src_cache
            && cached_bytes == src_bytes
        {
            return Some(cached_id);
        }
        let id = EndpointId::from_bytes(&src_bytes).ok()?;
        self.last_src_cache = Some((src_bytes, id));
        Some(id)
    }

    /// Payload bytes accepted by the socket and whether a non-transient socket error occurred.
    fn send_datagrams(&mut self, dst: EndpointId, datagrams: &Datagrams) -> (u64, bool) {
        use std::io::ErrorKind;

        use iroh_relay::udp_relay::{MAX_UDP_PAYLOAD, encode_send_into};

        let i = self.cur.expect("active UDP carrier");
        let seg = match datagrams.segment_size {
            Some(ss) => ss.get() as usize,
            None => datagrams.contents.len().max(1),
        };
        if seg > MAX_UDP_PAYLOAD {
            return (0, false);
        }
        let Self {
            cands,
            tx_buf,
            token,
            ..
        } = self;
        let socket = &cands[i].socket;
        let mut sent = 0;
        for chunk in datagrams.contents.chunks(seg) {
            let Some(n) = encode_send_into(tx_buf, token, &dst, None, chunk) else {
                return (sent, false);
            };
            match socket.try_send(&tx_buf[..n]) {
                Ok(_) => sent += chunk.len() as u64,
                Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => {
                    debug!("relay UDP send error: {err}");
                    return (sent, true);
                }
            }
        }
        (sent, false)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, atomic::AtomicBool},
        time::Duration,
    };

    use iroh_base::{EndpointId, RelayUrl, SecretKey};
    use iroh_relay::{
        PingTracker,
        protos::relay::Datagrams,
        tls::{CaTlsConfig, default_provider},
    };
    use n0_error::{AnyError as Error, Result, StackResultExt, StdResultExt};
    use n0_tracing_test::traced_test;
    use tokio::sync::{mpsc, oneshot};
    use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};
    use tracing::{Instrument, info, info_span};

    use super::{
        ActiveRelayActor, ActiveRelayActorOptions, ActiveRelayMessage, BackoffWake, Config,
        RELAY_INACTIVE_CLEANUP_TIME, RelayActor, RelayConnectionOptions, RelayMap,
        RelayRecvDatagram, RelaySendItem, UNDELIVERABLE_DATAGRAM_TIMEOUT,
    };
    use crate::socket::transports::RelayCarrier;
    use crate::{dns::DnsResolver, metrics::SocketMetrics, test_utils};

    /// Abort stands in for the runtime drop that triggers this in the wild:
    /// `join_next` yields a cancelled `JoinError` either way.
    #[tokio::test]
    #[traced_test]
    async fn close_all_active_relays_survives_a_cancelled_task() {
        let (relay_datagram_recv_queue, _recv_rx) = mpsc::channel(1);
        let config = Config {
            my_relay: Default::default(),
            secret_key: SecretKey::from_bytes(&[0u8; 32]),
            dns_resolver: DnsResolver::new(),
            proxy_url: None,
            ipv6_reported: Arc::new(AtomicBool::new(false)),
            tls_config: CaTlsConfig::insecure_skip_verify()
                .client_config(default_provider())
                .expect("infallible"),
            metrics: Default::default(),
            relay_map: RelayMap::empty(),
        };
        let mut actor =
            RelayActor::new(config, relay_datagram_recv_queue, CancellationToken::new());

        let handle = actor.active_relay_tasks.spawn(std::future::pending::<()>());
        handle.abort();

        // Panicked with `join_all`.
        actor.close_all_active_relays().await;

        assert!(actor.active_relay_tasks.is_empty());
        assert!(logs_contain("ActiveRelayActor cancelled"));
    }

    /// Starts a new [`ActiveRelayActor`].
    #[allow(clippy::too_many_arguments)]
    fn start_active_relay_actor(
        secret_key: SecretKey,
        stop_token: CancellationToken,
        url: RelayUrl,
        inbox_rx: mpsc::Receiver<ActiveRelayMessage>,
        relay_datagrams_send: mpsc::Receiver<RelaySendItem>,
        relay_datagrams_recv: mpsc::Sender<RelayRecvDatagram>,
        metrics: Arc<SocketMetrics>,
        span: tracing::Span,
    ) -> AbortOnDropHandle<()> {
        let opts = ActiveRelayActorOptions {
            url,
            inbox: inbox_rx,
            relay_datagrams_send,
            relay_datagrams_recv,
            connection_opts: RelayConnectionOptions {
                secret_key,
                dns_resolver: DnsResolver::new(),
                proxy_url: None,
                prefer_ipv6: Arc::new(AtomicBool::new(true)),
                tls_config: CaTlsConfig::insecure_skip_verify()
                    .client_config(default_provider())
                    .expect("infallible"),
                auth_token: None,
            },
            stop_token,
            metrics,
            my_relay: Default::default(),
            relay_map: RelayMap::empty(),
        };
        let task = tokio::spawn(ActiveRelayActor::new(opts).run().instrument(span));
        AbortOnDropHandle::new(task)
    }

    /// Starts an [`ActiveRelayActor`] as an "iroh echo endpoint".
    ///
    /// This actor will connect to the relay server, pretending to be an iroh endpoint, and echo
    /// back any datagram it receives from the relay.  This is used by the
    /// [`ActiveRelayActor`] under test to check connectivity works.
    fn start_echo_endpoint(relay_url: RelayUrl) -> (EndpointId, AbortOnDropHandle<()>) {
        let secret_key = SecretKey::from_bytes(&[8u8; 32]);
        let (recv_datagram_tx, mut recv_datagram_rx) = mpsc::channel(16);
        let (send_datagram_tx, send_datagram_rx) = mpsc::channel(16);
        let (inbox_tx, inbox_rx) = mpsc::channel(16);
        let cancel_token = CancellationToken::new();
        let actor_task = start_active_relay_actor(
            secret_key.clone(),
            cancel_token.clone(),
            relay_url.clone(),
            inbox_rx,
            send_datagram_rx,
            recv_datagram_tx,
            Default::default(),
            info_span!("echo-endpoint"),
        );
        let echo_task = tokio::spawn({
            let relay_url = relay_url.clone();
            async move {
                loop {
                    let datagram = recv_datagram_rx.recv().await;
                    if let Some(recv) = datagram {
                        let RelayRecvDatagram {
                            carrier: _,
                            url: _,
                            src,
                            datagrams,
                        } = recv;
                        info!(from = %src.fmt_short(), "Received datagram");
                        let send = RelaySendItem {
                            carrier: RelayCarrier::Ws,
                            remote_endpoint: src,
                            url: relay_url.clone(),
                            datagrams,
                        };
                        send_datagram_tx.send(send).await.ok();
                    }
                }
            }
            .instrument(info_span!("echo-task"))
        });
        let echo_task = AbortOnDropHandle::new(echo_task);
        let supervisor_task = tokio::spawn(async move {
            let _guard = cancel_token.drop_guard();
            // move the inbox here so it is not dropped, as this stops the actor.
            let _inbox_tx = inbox_tx;
            tokio::select! {
                biased;
                _ = actor_task => (),
                _ = echo_task => (),
            };
        });
        let supervisor_task = AbortOnDropHandle::new(supervisor_task);
        (secret_key.public(), supervisor_task)
    }

    /// Sends a message to the echo endpoint, receives the response.
    ///
    /// This takes care of retry and timeout.  Because we don't know when both the
    /// endpoint-under-test and the echo endpoint will be ready and datagrams aren't queued to send
    /// forever, we have to retry a few times.
    async fn send_recv_echo(
        item: RelaySendItem,
        tx: &mpsc::Sender<RelaySendItem>,
        rx: &mut mpsc::Receiver<RelayRecvDatagram>,
    ) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(10), async move {
            loop {
                let res = tokio::time::timeout(UNDELIVERABLE_DATAGRAM_TIMEOUT, async {
                    tx.send(item.clone()).await.std_context("send item")?;
                    let RelayRecvDatagram {
                        carrier: _,
                        url: _,
                        src: _,
                        datagrams,
                    } = rx.recv().await.unwrap();

                    assert_eq!(datagrams, item.datagrams);

                    Ok::<_, Error>(())
                })
                .await;
                if res.is_ok() {
                    break;
                }
            }
        })
        .await
        .expect("overall timeout exceeded");
        Ok(())
    }

    #[tokio::test]
    #[traced_test]
    async fn test_active_relay_reconnect() -> Result {
        let (_relay_map, relay_url, _server) = test_utils::run_relay_server().await?;
        let (peer_endpoint, _echo_endpoint_task) = start_echo_endpoint(relay_url.clone());

        let secret_key = SecretKey::from_bytes(&[1u8; 32]);
        let (datagram_recv_tx, mut datagram_recv_rx) = mpsc::channel(16);
        let (send_datagram_tx, send_datagram_rx) = mpsc::channel(16);
        let (inbox_tx, inbox_rx) = mpsc::channel(16);
        let cancel_token = CancellationToken::new();
        let metrics = Arc::new(SocketMetrics::default());
        let task = start_active_relay_actor(
            secret_key,
            cancel_token.clone(),
            relay_url.clone(),
            inbox_rx,
            send_datagram_rx,
            datagram_recv_tx.clone(),
            metrics.clone(),
            info_span!("actor-under-test"),
        );

        // Send a datagram to our echo endpoint.
        info!("first echo");
        let hello_send_item = RelaySendItem {
            carrier: RelayCarrier::Ws,
            remote_endpoint: peer_endpoint,
            url: relay_url.clone(),
            datagrams: Datagrams::from(b"hello"),
        };
        send_recv_echo(
            hello_send_item.clone(),
            &send_datagram_tx,
            &mut datagram_recv_rx,
        )
        .await?;

        // Now ask to check the connection, triggering a ping but no reconnect.
        let (tx, rx) = oneshot::channel();
        inbox_tx
            .send(ActiveRelayMessage::GetLocalAddr(tx))
            .await
            .std_context("send get local addr msg")?;

        let local_addr = rx
            .await
            .std_context("wait for local addr msg")?
            .context("no local addr")?;
        info!(?local_addr, "check connection with addr");
        inbox_tx
            .send(ActiveRelayMessage::CheckConnection {
                local_ips: vec![local_addr.ip()],
                rebind_udp: true,
            })
            .await
            .std_context("send check connection message")?;

        // Sync the ActiveRelayActor. Ping blocks it and we want to be sure it has handled
        // another inbox message before continuing.
        let (tx, rx) = oneshot::channel();
        inbox_tx
            .send(ActiveRelayMessage::GetLocalAddr(tx))
            .await
            .std_context("send get local addr msg")?;
        rx.await.std_context("recv send local addr msg")?;

        // Echo should still work.
        info!("second echo");
        send_recv_echo(
            hello_send_item.clone(),
            &send_datagram_tx,
            &mut datagram_recv_rx,
        )
        .await?;

        // Now ask to check the connection, this will reconnect without pinging because we
        // do not supply any "valid" local IP addresses.
        info!("check connection");
        inbox_tx
            .send(ActiveRelayMessage::CheckConnection {
                local_ips: Vec::new(),
                rebind_udp: true,
            })
            .await
            .std_context("send check connection msg")?;

        // Give some time to reconnect, mostly to sort logs rather than functional.
        tokio::time::sleep(Duration::from_millis(10)).await;

        // Echo should still work.
        info!("third echo");
        send_recv_echo(
            hello_send_item.clone(),
            &send_datagram_tx,
            &mut datagram_recv_rx,
        )
        .await?;

        // Shut down the actor.
        cancel_token.cancel();
        task.await.std_context("wait for task to finish")?;

        // The actor connected once at startup and once more after the connection check
        // failed.
        assert_eq!(metrics.relay_conns_success.get(), 2);
        assert_eq!(
            metrics.relay_conns_closed.get(),
            2,
            "the connections are counted as closed once the actor stops"
        );

        Ok(())
    }

    #[tokio::test]
    #[traced_test]
    async fn test_active_relay_inactive() -> Result {
        let (_relay_map, relay_url, _server) = test_utils::run_relay_server().await?;

        let secret_key = SecretKey::from_bytes(&[1u8; 32]);
        let (datagram_recv_tx, _datagram_recv_rx) = mpsc::channel(16);
        let (_send_datagram_tx, send_datagram_rx) = mpsc::channel(16);
        let (inbox_tx, inbox_rx) = mpsc::channel(16);
        let cancel_token = CancellationToken::new();
        let metrics = Arc::new(SocketMetrics::default());
        let mut task = start_active_relay_actor(
            secret_key,
            cancel_token.clone(),
            relay_url,
            inbox_rx,
            send_datagram_rx,
            datagram_recv_tx,
            metrics.clone(),
            info_span!("actor-under-test"),
        );

        // Wait until the actor is connected to the relay server.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (tx, rx) = oneshot::channel();
                inbox_tx.send(ActiveRelayMessage::PingServer(tx)).await.ok();
                if tokio::time::timeout(Duration::from_millis(200), rx)
                    .await
                    .map(|resp| resp.is_ok())
                    .unwrap_or_default()
                {
                    break;
                }
            }
        })
        .await
        .std_context("timeout")?;

        assert_eq!(metrics.relay_conns_success.get(), 1);
        assert_eq!(
            metrics.relay_conns_closed.get(),
            0,
            "the connection is only counted as closed once it is gone"
        );

        // We now have an idling ActiveRelayActor.  If we advance time just a little it
        // should stay alive.
        info!("Stepping time forwards by RELAY_INACTIVE_CLEANUP_TIME / 2");
        tokio::time::pause();
        tokio::time::advance(RELAY_INACTIVE_CLEANUP_TIME / 2).await;
        tokio::time::resume();

        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut task)
                .await
                .is_err(),
            "actor task terminated"
        );

        // If we advance time a lot it should finish.
        info!("Stepping time forwards by RELAY_INACTIVE_CLEANUP_TIME");
        tokio::time::pause();
        tokio::time::advance(RELAY_INACTIVE_CLEANUP_TIME).await;
        tokio::time::resume();

        // We resume time for these timeouts, as there's actual I/O happening,
        // for example closing the TCP stream, so we actually need the tokio
        // runtime to idle a bit while the kernel is doing its thing.
        assert!(
            tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .is_ok(),
            "actor task still running"
        );

        // The actor may have reconnected while we advanced time, because a ping to the relay
        // server can time out while time is frozen, so we do not assert an exact count here.
        assert_eq!(
            metrics.relay_conns_closed.get(),
            metrics.relay_conns_success.get(),
            "all connections are counted as closed once the actor stops"
        );

        cancel_token.cancel();
        Ok(())
    }

    #[tokio::test]
    async fn test_ping_tracker() {
        tokio::time::pause();
        let mut tracker = PingTracker::default();

        let ping0 = tracker.new_ping();

        let res = tokio::time::timeout(Duration::from_secs(1), tracker.timeout()).await;
        assert!(res.is_err(), "no ping timeout has elapsed yet");

        tracker.pong_received(ping0);
        let res = tokio::time::timeout(Duration::from_secs(10), tracker.timeout()).await;
        assert!(res.is_err(), "ping completed before timeout");

        let _ping1 = tracker.new_ping();

        let res = tokio::time::timeout(Duration::from_secs(10), tracker.timeout()).await;
        assert!(res.is_ok(), "ping timeout should have happened");

        let _ping2 = tracker.new_ping();

        tokio::time::sleep(Duration::from_secs(10)).await;
        let res = tokio::time::timeout(Duration::from_millis(1), tracker.timeout()).await;
        assert!(res.is_ok(), "ping timeout happened in the past");

        let res = tokio::time::timeout(Duration::from_secs(10), tracker.timeout()).await;
        assert!(res.is_err(), "ping timeout should only happen once");
    }

    #[cfg(not(wasm_browser))]
    #[tokio::test]
    #[traced_test]
    async fn test_backoff_services_udp_and_wakes_on_check() {
        use iroh_relay::{
            KeyCache,
            udp_relay::{
                ClientUdpMsg, MAX_UDP_FRAME_LEN, TOKEN_LEN, UdpRelayInfo, decode_client_msg,
                encode_pong, encode_recv_into,
            },
        };

        let _fast_guard = crate::socket::FastConnGuard::new();
        let udp_server = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind mock udp relay");
        let udp_server_addr = udp_server.local_addr().expect("local addr");

        let secret_key = SecretKey::from_bytes(&[1u8; 32]);
        let peer = SecretKey::from_bytes(&[2u8; 32]).public();
        let url: RelayUrl = "https://relay.invalid".parse().unwrap();
        let token = [0x42u8; TOKEN_LEN];

        let mut udp = super::UdpFastPath::new(
            UdpRelayInfo {
                addr: udp_server_addr,
                token,
            },
            super::Instant::now(),
            &url,
        )
        .await
        .expect("create udp fast path");

        // Complete the initial probe so the UDP fast path is active before entering backoff.
        let key_cache = KeyCache::new(16);
        let mut srv_buf = [0u8; MAX_UDP_FRAME_LEN];
        let (n, client_addr) =
            tokio::time::timeout(Duration::from_secs(1), udp_server.recv_from(&mut srv_buf))
                .await
                .expect("initial probe timeout")
                .expect("recv probe");
        let nonce = match decode_client_msg(&srv_buf[..n], &key_cache) {
            Some(ClientUdpMsg::Ping { token: t, nonce }) => {
                assert_eq!(t, token);
                nonce
            }
            other => panic!("expected initial PING, got {other:?}"),
        };
        udp.on_pong(0, nonce, super::Instant::now(), &url);
        assert!(udp.is_active());
        // Drain the initial READY sent by `activate`.
        let (n, _) =
            tokio::time::timeout(Duration::from_secs(1), udp_server.recv_from(&mut srv_buf))
                .await
                .expect("initial READY timeout")
                .expect("recv initial READY");
        assert!(matches!(
            decode_client_msg(&srv_buf[..n], &key_cache),
            Some(ClientUdpMsg::Ready { token: t, .. }) if t == token
        ));

        let (inbox_tx, inbox_rx) = mpsc::channel(16);
        let (send_datagram_tx, send_datagram_rx) = mpsc::channel(16);
        let (recv_datagram_tx, mut recv_datagram_rx) = mpsc::channel(16);
        let opts = ActiveRelayActorOptions {
            url: url.clone(),
            inbox: inbox_rx,
            relay_datagrams_send: send_datagram_rx,
            relay_datagrams_recv: recv_datagram_tx,
            connection_opts: RelayConnectionOptions {
                secret_key,
                dns_resolver: DnsResolver::new(),
                proxy_url: None,
                prefer_ipv6: Arc::new(AtomicBool::new(true)),
                tls_config: CaTlsConfig::insecure_skip_verify()
                    .client_config(default_provider())
                    .expect("infallible"),
                auth_token: None,
            },
            stop_token: CancellationToken::new(),
            metrics: Default::default(),
            my_relay: Default::default(),
            relay_map: RelayMap::empty(),
        };
        let mut actor = ActiveRelayActor::new(opts);
        actor.udp = Some(udp);
        let metrics = actor.metrics.clone();
        let item = |carrier, datagrams| RelaySendItem { carrier, remote_endpoint: peer, url: url.clone(), datagrams };
        let mut mixed = vec![
            item(RelayCarrier::Udp, Datagrams::from(bytes::Bytes::from(vec![0; iroh_relay::udp_relay::MAX_UDP_PAYLOAD + 1]))),
            item(RelayCarrier::Ws, Datagrams::from(b"ws-only")),
        ];
        actor.send_udp_batch(&mut mixed);
        assert_eq!(mixed.len(), 1, "oversized UDP must not spill into WS");
        assert_eq!(mixed[0].carrier, RelayCarrier::Ws);
        send_datagram_tx.send(mixed.pop().unwrap()).await.unwrap();

        let backoff = tokio::spawn(async move {
            let wake = actor.sleep_backoff(Duration::from_secs(10)).await;
            (actor, wake)
        });

        // 1. Incoming UDP datagram is delivered during backoff.
        let mut frame = [0u8; MAX_UDP_FRAME_LEN];
        let frame_len =
            encode_recv_into(&mut frame, &peer, None, b"udp-downlink").expect("encode recv");
        udp_server
            .send_to(&frame[..frame_len], client_addr)
            .await
            .expect("send udp recv");
        let received = tokio::time::timeout(Duration::from_secs(1), recv_datagram_rx.recv())
            .await
            .expect("UDP recv stalled during backoff")
            .expect("channel open");
        assert_eq!(received.src, peer);
        assert_eq!(received.carrier, RelayCarrier::Udp);
        assert_eq!(received.datagrams.contents.as_ref(), b"udp-downlink");

        // 2. Outgoing datagram is forwarded over UDP and periodic READY keepalive fires
        // during backoff.
        send_datagram_tx
            .send(RelaySendItem {
                carrier: RelayCarrier::Udp,
                remote_endpoint: peer,
                url: url.clone(),
                datagrams: Datagrams::from(b"udp-uplink"),
            })
            .await
            .expect("send item");
        let mut got_send = false;
        let mut got_ready = false;
        tokio::time::timeout(Duration::from_secs(3), async {
            while !(got_send && got_ready) {
                let (n, from) = udp_server.recv_from(&mut srv_buf).await.expect("recv udp");
                match decode_client_msg(&srv_buf[..n], &key_cache) {
                    Some(ClientUdpMsg::Send {
                        token: t,
                        dst,
                        payload,
                        ..
                    }) if t == token && dst == peer && payload == b"udp-uplink" => {
                        got_send = true;
                    }
                    Some(ClientUdpMsg::Ready { token: t, nonce }) if t == token => {
                        got_ready = true;
                        let pong = encode_pong(nonce);
                        udp_server.send_to(&pong, from).await.expect("send pong");
                    }
                    other => panic!("unexpected UDP message during backoff: {other:?}"),
                }
            }
        })
        .await
        .expect("timed out waiting for UDP send + READY keepalive during backoff");
        assert_eq!(metrics.send_relay_udp.get(), b"udp-uplink".len() as u64);
        assert_eq!(metrics.recv_relay_udp.get(), b"udp-downlink".len() as u64);
        assert_eq!(metrics.send_relay_ws.get(), 0);

        // 3. CheckConnection still immediately wakes backoff well before the 10s delay.
        inbox_tx
            .send(ActiveRelayMessage::CheckConnection {
                local_ips: Vec::new(),
                rebind_udp: false,
            })
            .await
            .expect("actor alive");
        let (mut actor, wake) = tokio::time::timeout(Duration::from_secs(1), backoff)
            .await
            .expect("CheckConnection did not immediately wake backoff")
            .expect("backoff task panicked");
        assert!(
            matches!(wake, BackoffWake::Check),
            "expected BackoffWake::Check, got {wake:?}"
        );
        assert!(
            actor.udp.as_ref().is_some_and(|u| u.is_active()),
            "UDP fast path should remain active across backoff"
        );

        // A new session on the same server must earn its own liveness and RTT.
        let next = UdpRelayInfo { addr: udp_server_addr, token: [0x24; TOKEN_LEN] };
        actor.setup_udp(Some(next)).await;
        let fresh = actor.udp.as_mut().unwrap();
        assert!(!fresh.is_active());
        assert_eq!(fresh.token, next.token);
        assert!(fresh.cands.iter().all(|c| c.last_rx.is_none() && c.rtt.is_none()));
        fresh.idle = true;
        fresh.start_probing(super::Instant::now());
        assert!(!fresh.idle);
    }

    /// Regression test: when `relay_datagrams_recv` is full, a TCP `Datagrams` frame is
    /// buffered in `pending_tcp_recv` and delivered intact once a slot opens (zero drops),
    /// while control frames (`Ping`/`Pong`) continue to be processed when
    /// `pending_tcp_recv` is `None`.
    #[tokio::test]
    #[traced_test]
    async fn test_tcp_recv_buffers_when_full_without_stalling_control_frames() -> Result {
        let (_relay_map, relay_url, _server) = test_utils::run_relay_server().await?;

        let receiver_key = SecretKey::from_bytes(&[1u8; 32]);
        let receiver_id = receiver_key.public();
        let (datagram_recv_tx, mut datagram_recv_rx) = mpsc::channel(1);
        let (_send_datagram_tx, send_datagram_rx) = mpsc::channel(16);
        let (inbox_tx, inbox_rx) = mpsc::channel(16);
        let cancel_token = CancellationToken::new();
        let _actor_task = start_active_relay_actor(
            receiver_key,
            cancel_token.clone(),
            relay_url.clone(),
            inbox_rx,
            send_datagram_rx,
            datagram_recv_tx.clone(),
            Default::default(),
            info_span!("receiver-actor"),
        );

        // Wait until the receiver actor is connected.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (tx, rx) = oneshot::channel();
                inbox_tx.send(ActiveRelayMessage::PingServer(tx)).await.ok();
                if tokio::time::timeout(Duration::from_millis(200), rx)
                    .await
                    .is_ok_and(|resp| resp.is_ok())
                {
                    break;
                }
            }
        })
        .await
        .std_context("receiver connect timeout")?;

        // Fill the 1-slot receive channel completely while `pending_tcp_recv` is `None`.
        let filler_src = SecretKey::from_bytes(&[7u8; 32]).public();
        datagram_recv_tx
            .try_send(RelayRecvDatagram {
                carrier: RelayCarrier::Ws,
                url: relay_url.clone(),
                src: filler_src,
                datagrams: Datagrams::from(b"filler"),
            })
            .expect("channel has capacity 1");
        assert_eq!(datagram_recv_tx.capacity(), 0);

        // 1. Control frames (Ping -> Pong) must still be processed while the channel is full.
        let (ping_tx, ping_rx) = oneshot::channel();
        inbox_tx
            .send(ActiveRelayMessage::PingServer(ping_tx))
            .await
            .std_context("send ping while channel full")?;
        tokio::time::timeout(Duration::from_secs(2), ping_rx)
            .await
            .std_context("TCP Pong stalled while receive channel full")?
            .std_context("ping oneshot dropped")?;

        // 2. Start a second actor on the same relay to send TCP datagrams while the
        // receiver's `relay_datagrams_recv` is still full.
        let sender_key = SecretKey::from_bytes(&[2u8; 32]);
        let sender_id = sender_key.public();
        let (sender_recv_tx, _sender_recv_rx) = mpsc::channel(16);
        let (sender_send_tx, sender_send_rx) = mpsc::channel(16);
        let (sender_inbox_tx, sender_inbox_rx) = mpsc::channel(16);
        let sender_cancel = CancellationToken::new();
        let _sender_task = start_active_relay_actor(
            sender_key,
            sender_cancel.clone(),
            relay_url.clone(),
            sender_inbox_rx,
            sender_send_rx,
            sender_recv_tx,
            Default::default(),
            info_span!("sender-actor"),
        );

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (tx, rx) = oneshot::channel();
                sender_inbox_tx
                    .send(ActiveRelayMessage::PingServer(tx))
                    .await
                    .ok();
                if tokio::time::timeout(Duration::from_millis(200), rx)
                    .await
                    .is_ok_and(|resp| resp.is_ok())
                {
                    break;
                }
            }
        })
        .await
        .std_context("sender connect timeout")?;

        for payload in [b"tcp-msg-1".as_slice(), b"tcp-msg-2".as_slice()] {
            sender_send_tx
                .send(RelaySendItem {
                    carrier: RelayCarrier::Ws,
                    remote_endpoint: receiver_id,
                    url: relay_url.clone(),
                    datagrams: Datagrams::from(payload),
                })
                .await
                .std_context("send tcp datagram")?;
        }

        // Give the receiver time to read the first datagram into `pending_tcp_recv` while
        // the receive channel is still completely full.
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Drain the filler and verify both TCP datagrams arrive intact with zero drops.
        let filler = datagram_recv_rx.recv().await.expect("filler present");
        assert_eq!(filler.datagrams.contents.as_ref(), b"filler");

        let first = tokio::time::timeout(Duration::from_secs(2), datagram_recv_rx.recv())
            .await
            .std_context("timed out waiting for buffered tcp-msg-1")?
            .expect("channel open");
        assert_eq!(first.src, sender_id);
        assert_eq!(first.datagrams.contents.as_ref(), b"tcp-msg-1");

        let second = tokio::time::timeout(Duration::from_secs(2), datagram_recv_rx.recv())
            .await
            .std_context("timed out waiting for tcp-msg-2")?
            .expect("channel open");
        assert_eq!(second.src, sender_id);
        assert_eq!(second.datagrams.contents.as_ref(), b"tcp-msg-2");

        sender_cancel.cancel();
        cancel_token.cancel();
        Ok(())
    }

    #[test]
    fn test_home_relay_watch_url_guard() {
        use super::{HomeRelayWatch, RelayConnectionState};
        use crate::endpoint::RelayStatus;

        let watch = HomeRelayWatch::default();
        let a: RelayUrl = "https://a.example.com".parse().unwrap();
        let b: RelayUrl = "https://b.example.com".parse().unwrap();

        // Actor A becomes home and connects
        watch.set(a.clone(), RelayConnectionState::Connecting);
        watch.set_status(&a, RelayConnectionState::Connected);
        assert_eq!(
            watch.get(),
            Some(RelayStatus::new(a.clone(), RelayConnectionState::Connected)),
        );

        // RelayActor migrates home to B
        watch.set(b.clone(), RelayConnectionState::Connecting);

        // Old actor A tries to write -- rejected because URL changed
        watch.set_status(
            &a,
            RelayConnectionState::Disconnected { last_failure: None },
        );
        assert_eq!(
            watch.get(),
            Some(RelayStatus::new(
                b.clone(),
                RelayConnectionState::Connecting
            )),
        );

        // Actor B writes normally
        watch.set_status(&b, RelayConnectionState::Connected);
        assert_eq!(
            watch.get(),
            Some(RelayStatus::new(b, RelayConnectionState::Connected)),
        );
    }

    /// Regression test for remote-control patch: sending to a second relay URL
    /// for a peer already seen on an existing active relay must actually open
    /// and use the second relay instead of redirecting back to the first one.
    #[tokio::test]
    #[traced_test]
    async fn test_send_to_second_relay_does_not_redirect() -> Result {
        let (_map_a, url_a, _server_a) = test_utils::run_relay_server().await?;
        let (_map_b, url_b, _server_b) = test_utils::run_relay_server().await?;

        let peer_key = SecretKey::from_bytes(&[9u8; 32]);
        let peer_id = peer_key.public();
        let spawn_echo = |key: SecretKey, url: RelayUrl| {
            let (recv_tx, mut recv_rx) = mpsc::channel(16);
            let (send_tx, send_rx) = mpsc::channel(16);
            let (inbox_tx, inbox_rx) = mpsc::channel(16);
            let cancel = CancellationToken::new();
            let actor = start_active_relay_actor(
                key,
                cancel.clone(),
                url.clone(),
                inbox_rx,
                send_rx,
                recv_tx,
                Arc::new(SocketMetrics::default()),
                info_span!("echo-peer", %url),
            );
            AbortOnDropHandle::new(tokio::spawn(async move {
                let _actor = actor;
                let _cancel = cancel;
                let _inbox_tx = inbox_tx;
                while let Some(msg) = recv_rx.recv().await {
                    let _ = send_tx
                        .send(RelaySendItem {
                            carrier: msg.carrier,
                            remote_endpoint: msg.src,
                            url: msg.url,
                            datagrams: msg.datagrams,
                        })
                        .await;
                }
            }))
        };
        let _echo_a = spawn_echo(peer_key.clone(), url_a.clone());
        let _echo_b = spawn_echo(peer_key, url_b.clone());

        let (datagram_recv_tx, mut datagram_recv_rx) = mpsc::channel(16);
        let (datagram_send_tx, datagram_send_rx) = mpsc::channel(16);
        let (_actor_tx, actor_rx) = mpsc::channel(16);
        let cancel_token = CancellationToken::new();
        let config = Config {
            my_relay: super::HomeRelayWatch::default(),
            secret_key: SecretKey::from_bytes(&[1u8; 32]),
            dns_resolver: DnsResolver::new(),
            proxy_url: None,
            ipv6_reported: Arc::new(AtomicBool::new(false)),
            tls_config: CaTlsConfig::insecure_skip_verify()
                .client_config(default_provider())
                .expect("infallible"),
            metrics: Arc::new(SocketMetrics::default()),
            relay_map: RelayMap::empty(),
        };
        let relay_actor = RelayActor::new(config, datagram_recv_tx, cancel_token.clone());
        let actor_task = tokio::spawn(async move {
            relay_actor.run(actor_rx, datagram_send_rx).await;
        });

        // 1. Exchange via relay A first.
        send_recv_echo(
            RelaySendItem {
                carrier: RelayCarrier::Ws,
                remote_endpoint: peer_id,
                url: url_a.clone(),
                datagrams: Datagrams::from(b"via-a"),
            },
            &datagram_send_tx,
            &mut datagram_recv_rx,
        )
        .await?;

        // 2. Now send explicitly to relay B for the same peer. Must arrive via relay B, not A.
        let recv_b = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                datagram_send_tx
                    .send(RelaySendItem {
                        carrier: RelayCarrier::Ws,
                        remote_endpoint: peer_id,
                        url: url_b.clone(),
                        datagrams: Datagrams::from(b"via-b"),
                    })
                    .await
                    .expect("actor alive");
                if let Ok(Some(msg)) =
                    tokio::time::timeout(Duration::from_millis(200), datagram_recv_rx.recv()).await
                {
                    return msg;
                }
            }
        })
        .await
        .expect("timed out waiting for echo via relay B");

        assert_eq!(
            recv_b.url, url_b,
            "datagram targeting relay B was redirected to another relay"
        );
        assert_eq!(recv_b.datagrams.contents.as_ref(), b"via-b");

        cancel_token.cancel();
        actor_task.await.std_context("relay actor shutdown")?;
        Ok(())
    }
}
