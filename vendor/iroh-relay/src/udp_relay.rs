//! UDP data forwarding channel for self-hosted `rc-relay` servers.
//!
//! Authentication and control use the HTTPS/WebSocket relay connection. Its upgrade response
//! advertises the UDP port and per-connection token. UDP data is forwarded only to a fresh UDP
//! binding; the independent WebSocket path never forwards to or from UDP.

use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroU16,
};

use iroh_base::EndpointId;

use crate::KeyCache;

/// HTTP response header advertising the UDP relay data port and per-connection session token.
pub const UDP_RELAY_HEADER: &str = "x-rc-udp";

/// Length in bytes of the per-connection UDP authentication token.
pub const TOKEN_LEN: usize = 16;

/// Length in bytes of the UDP keepalive ping/pong nonce.
pub const NONCE_LEN: usize = 8;

/// Maximum payload size carried in a single UDP relay datagram.
///
/// Sized so the largest client-to-server frame (`1 + 16 + 32 + 2 + 1380 = 1431` bytes) fits inside
/// standard IPv4 Ethernet (1472B UDP payload) and IPv6 PPPoE (1444B UDP payload) without IP
/// fragmentation.
pub const MAX_UDP_PAYLOAD: usize = 1380;

/// Wire tag for client-to-server probe-only ping (replies with [`MSG_PONG`], does NOT activate
/// server-to-client UDP forwarding until the client proves bidirectional reachability).
pub const MSG_PING: u8 = 0x01;
/// Wire tag for server-to-client keepalive pong.
pub const MSG_PONG: u8 = 0x02;
/// Wire tag for client-to-server datagram forward request.
pub const MSG_SEND: u8 = 0x03;
/// Wire tag for server-to-client datagram delivery.
pub const MSG_RECV: u8 = 0x04;
/// Wire tag for client-to-server confirmed-bidirectional keepalive (activates/refreshes server UDP
/// downlink and replies with [`MSG_PONG`]).
pub const MSG_READY: u8 = 0x05;
/// Wire tag for client-to-server explicit UDP pause (immediately removes server UDP downlink route
/// without waiting for TTL expiry; the WebSocket path is independent).
pub const MSG_BYE: u8 = 0x06;

/// Size of the fixed header on a [`MSG_PING`] or [`MSG_READY`] frame (`tag + token + nonce`).
pub const PING_FRAME_LEN: usize = 1 + TOKEN_LEN + NONCE_LEN;
/// Size of a [`MSG_BYE`] frame (`tag + token`).
pub const BYE_FRAME_LEN: usize = 1 + TOKEN_LEN;
/// Size of the fixed header on a [`MSG_PONG`] frame (`tag + nonce`).
pub const PONG_FRAME_LEN: usize = 1 + NONCE_LEN;
/// Size of the fixed header on a [`MSG_SEND`] frame (`tag + token + dst_id + seg_size`).
pub const SEND_HEADER_LEN: usize = 1 + TOKEN_LEN + 32 + 2;
/// Size of the fixed header on a [`MSG_RECV`] frame (`tag + src_id + seg_size`).
pub const RECV_HEADER_LEN: usize = 1 + 32 + 2;

/// Maximum wire size of a single UDP relay frame (either direction).
pub const MAX_UDP_FRAME_LEN: usize = SEND_HEADER_LEN + MAX_UDP_PAYLOAD;

/// UDP socket buffer size requested for both send and receive buffers.
#[cfg(not(wasm_browser))]
const UDP_SOCKET_BUF_SIZE: usize = 4 * 1024 * 1024;

/// Server-advertised UDP data channel details for an established relay client connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UdpRelayInfo {
    /// Server UDP address matching the IP family of the established TCP relay connection.
    pub addr: SocketAddr,
    /// Per-connection session token bound to the authenticated relay client.
    pub token: [u8; TOKEN_LEN],
}

/// Formats the [`UDP_RELAY_HEADER`] value as `<port>,<32-hex-token>`.
pub fn format_header_value(port: u16, token: &[u8; TOKEN_LEN]) -> String {
    format!("{port},{}", data_encoding::HEXLOWER.encode(token))
}

/// Parses an [`UDP_RELAY_HEADER`] value (`<port>,<32-hex-token>`) using the TCP peer's IP.
pub fn parse_header_value(value: &str, peer_ip: IpAddr) -> Option<UdpRelayInfo> {
    let (port_str, token_hex) = value.trim().split_once(',')?;
    let port: u16 = port_str.trim().parse().ok()?;
    if port == 0 {
        return None;
    }
    let token_hex = token_hex.trim();
    if token_hex.len() != TOKEN_LEN * 2 {
        return None;
    }
    let bytes = data_encoding::HEXLOWER_PERMISSIVE
        .decode(token_hex.as_bytes())
        .ok()?;
    let token: [u8; TOKEN_LEN] = bytes.try_into().ok()?;
    Some(UdpRelayInfo {
        addr: SocketAddr::new(peer_ip, port),
        token,
    })
}

/// Encodes a client-to-server [`MSG_PING`] probe frame.
pub fn encode_ping(token: &[u8; TOKEN_LEN], nonce: [u8; NONCE_LEN]) -> [u8; PING_FRAME_LEN] {
    let mut out = [0u8; PING_FRAME_LEN];
    out[0] = MSG_PING;
    out[1..1 + TOKEN_LEN].copy_from_slice(token);
    out[1 + TOKEN_LEN..PING_FRAME_LEN].copy_from_slice(&nonce);
    out
}

/// Encodes a client-to-server [`MSG_READY`] bidirectional-confirmed keepalive frame.
pub fn encode_ready(token: &[u8; TOKEN_LEN], nonce: [u8; NONCE_LEN]) -> [u8; PING_FRAME_LEN] {
    let mut out = [0u8; PING_FRAME_LEN];
    out[0] = MSG_READY;
    out[1..1 + TOKEN_LEN].copy_from_slice(token);
    out[1 + TOKEN_LEN..PING_FRAME_LEN].copy_from_slice(&nonce);
    out
}

/// Encodes a client-to-server [`MSG_BYE`] frame to retire the UDP downlink.
pub fn encode_bye(token: &[u8; TOKEN_LEN]) -> [u8; BYE_FRAME_LEN] {
    let mut out = [0u8; BYE_FRAME_LEN];
    out[0] = MSG_BYE;
    out[1..BYE_FRAME_LEN].copy_from_slice(token);
    out
}

/// Encodes a server-to-client [`MSG_PONG`] frame.
pub fn encode_pong(nonce: [u8; NONCE_LEN]) -> [u8; PONG_FRAME_LEN] {
    let mut out = [0u8; PONG_FRAME_LEN];
    out[0] = MSG_PONG;
    out[1..PONG_FRAME_LEN].copy_from_slice(&nonce);
    out
}

/// Encodes a client-to-server [`MSG_SEND`] frame into `buf`, returning the written length.
///
/// Returns `None` if `payload` exceeds [`MAX_UDP_PAYLOAD`] or `buf` is too small.
pub fn encode_send_into(
    buf: &mut [u8],
    token: &[u8; TOKEN_LEN],
    dst: &EndpointId,
    segment_size: Option<NonZeroU16>,
    payload: &[u8],
) -> Option<usize> {
    if payload.len() > MAX_UDP_PAYLOAD {
        return None;
    }
    let total = SEND_HEADER_LEN + payload.len();
    if buf.len() < total {
        return None;
    }
    buf[0] = MSG_SEND;
    buf[1..1 + TOKEN_LEN].copy_from_slice(token);
    buf[1 + TOKEN_LEN..1 + TOKEN_LEN + 32].copy_from_slice(dst.as_bytes());
    let seg = segment_size.map_or(0u16, NonZeroU16::get);
    buf[1 + TOKEN_LEN + 32..SEND_HEADER_LEN].copy_from_slice(&seg.to_le_bytes());
    buf[SEND_HEADER_LEN..total].copy_from_slice(payload);
    Some(total)
}

/// Encodes a server-to-client [`MSG_RECV`] frame into `buf`, returning the written length.
///
/// Returns `None` if `payload` exceeds [`MAX_UDP_PAYLOAD`] or `buf` is too small.
pub fn encode_recv_into(
    buf: &mut [u8],
    src: &EndpointId,
    segment_size: Option<NonZeroU16>,
    payload: &[u8],
) -> Option<usize> {
    if payload.len() > MAX_UDP_PAYLOAD {
        return None;
    }
    let total = RECV_HEADER_LEN + payload.len();
    if buf.len() < total {
        return None;
    }
    buf[0] = MSG_RECV;
    buf[1..33].copy_from_slice(src.as_bytes());
    let seg = segment_size.map_or(0u16, NonZeroU16::get);
    buf[33..RECV_HEADER_LEN].copy_from_slice(&seg.to_le_bytes());
    buf[RECV_HEADER_LEN..total].copy_from_slice(payload);
    Some(total)
}

/// Decoded client-to-server UDP relay message.
#[derive(Debug, PartialEq, Eq)]
pub enum ClientUdpMsg<'a> {
    /// Probe-only ping (replies with [`ServerUdpMsg::Pong`]; does NOT activate UDP downlink).
    Ping {
        /// Session token issued in `x-rc-udp`.
        token: [u8; TOKEN_LEN],
        /// Echoed back in [`ServerUdpMsg::Pong`].
        nonce: [u8; NONCE_LEN],
    },
    /// Confirmed-bidirectional keepalive (activates/refreshes UDP downlink and replies with Pong).
    Ready {
        /// Session token issued in `x-rc-udp`.
        token: [u8; TOKEN_LEN],
        /// Echoed back in [`ServerUdpMsg::Pong`].
        nonce: [u8; NONCE_LEN],
    },
    /// Explicit request to deactivate UDP downlink immediately.
    Bye {
        /// Session token issued in `x-rc-udp`.
        token: [u8; TOKEN_LEN],
    },
    /// Datagram forward request.
    Send {
        /// Session token issued in `x-rc-udp`.
        token: [u8; TOKEN_LEN],
        /// Destination peer endpoint id.
        dst: EndpointId,
        /// Optional GSO segment size.
        segment_size: Option<NonZeroU16>,
        /// Datagram payload bytes.
        payload: &'a [u8],
    },
}

/// Decoded server-to-client UDP relay message.
#[derive(Debug, PartialEq, Eq)]
pub enum ServerUdpMsg<'a> {
    /// Response to [`ClientUdpMsg::Ping`].
    Pong {
        /// Nonce echoed from the client ping.
        nonce: [u8; NONCE_LEN],
    },
    /// Forwarded datagram from another peer.
    Recv {
        /// Source peer endpoint id (raw 32 bytes; resolve with cache or `EndpointId::from_bytes`).
        src_bytes: [u8; 32],
        /// Optional GSO segment size.
        segment_size: Option<NonZeroU16>,
        /// Datagram payload bytes.
        payload: &'a [u8],
    },
}

/// Decodes a client-to-server UDP frame, using `key_cache` to avoid repeated curve validation.
pub fn decode_client_msg<'a>(buf: &'a [u8], key_cache: &KeyCache) -> Option<ClientUdpMsg<'a>> {
    let &tag = buf.first()?;
    match tag {
        MSG_PING | MSG_READY => {
            if buf.len() != PING_FRAME_LEN {
                return None;
            }
            let token: [u8; TOKEN_LEN] = buf[1..1 + TOKEN_LEN].try_into().ok()?;
            let nonce: [u8; NONCE_LEN] = buf[1 + TOKEN_LEN..PING_FRAME_LEN].try_into().ok()?;
            if tag == MSG_PING {
                Some(ClientUdpMsg::Ping { token, nonce })
            } else {
                Some(ClientUdpMsg::Ready { token, nonce })
            }
        }
        MSG_BYE => {
            if buf.len() != BYE_FRAME_LEN {
                return None;
            }
            let token: [u8; TOKEN_LEN] = buf[1..BYE_FRAME_LEN].try_into().ok()?;
            Some(ClientUdpMsg::Bye { token })
        }
        MSG_SEND => {
            if buf.len() < SEND_HEADER_LEN {
                return None;
            }
            let token: [u8; TOKEN_LEN] = buf[1..1 + TOKEN_LEN].try_into().ok()?;
            let dst = key_cache
                .key_from_slice(&buf[1 + TOKEN_LEN..1 + TOKEN_LEN + 32])
                .ok()?;
            let seg_raw = u16::from_le_bytes(
                buf[1 + TOKEN_LEN + 32..SEND_HEADER_LEN].try_into().ok()?,
            );
            let segment_size = NonZeroU16::new(seg_raw);
            let payload = &buf[SEND_HEADER_LEN..];
            Some(ClientUdpMsg::Send {
                token,
                dst,
                segment_size,
                payload,
            })
        }
        _ => None,
    }
}

/// Decodes a server-to-client UDP frame.
pub fn decode_server_msg(buf: &[u8]) -> Option<ServerUdpMsg<'_>> {
    let &tag = buf.first()?;
    match tag {
        MSG_PONG => {
            if buf.len() != PONG_FRAME_LEN {
                return None;
            }
            let nonce: [u8; NONCE_LEN] = buf[1..PONG_FRAME_LEN].try_into().ok()?;
            Some(ServerUdpMsg::Pong { nonce })
        }
        MSG_RECV => {
            if buf.len() < RECV_HEADER_LEN {
                return None;
            }
            let src_bytes: [u8; 32] = buf[1..33].try_into().ok()?;
            let seg_raw = u16::from_le_bytes(buf[33..RECV_HEADER_LEN].try_into().ok()?);
            let segment_size = NonZeroU16::new(seg_raw);
            let payload = &buf[RECV_HEADER_LEN..];
            Some(ServerUdpMsg::Recv {
                src_bytes,
                segment_size,
                payload,
            })
        }
        _ => None,
    }
}

/// Binds an ephemeral client UDP socket matching `peer_addr`'s address family and connects it.
#[cfg(not(wasm_browser))]
pub async fn bind_client_udp_socket(
    peer_addr: SocketAddr,
) -> std::io::Result<tokio::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};

    let (domain, bind_addr): (Domain, SocketAddr) = if peer_addr.is_ipv6() {
        (Domain::IPV6, ([0u16; 8], 0).into())
    } else {
        (Domain::IPV4, ([0u8; 4], 0).into())
    };
    let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    let _ = sock.set_recv_buffer_size(UDP_SOCKET_BUF_SIZE);
    let _ = sock.set_send_buffer_size(UDP_SOCKET_BUF_SIZE);
    sock.set_nonblocking(true)?;
    sock.bind(&bind_addr.into())?;
    let std_sock: std::net::UdpSocket = sock.into();
    let tokio_sock = tokio::net::UdpSocket::from_std(std_sock)?;
    tokio_sock.connect(peer_addr).await?;
    Ok(tokio_sock)
}

#[cfg(feature = "server")]
pub(crate) mod hub {
    use std::{
        io::ErrorKind,
        net::SocketAddr,
        num::NonZeroU16,
        sync::Arc,
        time::{Duration, Instant},
    };

    use dashmap::DashMap;
    use iroh_base::EndpointId;
    use rand::RngExt;
    use socket2::{Domain, Protocol, Socket, Type};
    use tokio::net::UdpSocket;
    use tokio_util::sync::CancellationToken;
    use tracing::{Instrument, debug, info, info_span, warn};

    use super::{
        ClientUdpMsg, MAX_UDP_FRAME_LEN, MAX_UDP_PAYLOAD, TOKEN_LEN, UDP_SOCKET_BUF_SIZE,
        decode_client_msg, encode_pong, encode_recv_into, format_header_value,
    };
    use crate::{
        KeyCache,
        server::{ConnectionId, DynAccessControl, Metrics, clients::Clients},
    };

    /// How long a client's confirmed UDP peer address stays active without receiving READY/SEND.
    ///
    /// Bounds how long the server keeps pushing downlink packets into a UDP path that died
    /// (the client's BYE may be lost with it); expired routes drop UDP datagrams.
    /// Clients send READY every second while active, so a live route never lapses.
    const UDP_PEER_TTL: Duration = Duration::from_secs(3);
    /// Minimum interval between refreshing `last_seen` when the peer address hasn't changed.
    ///
    /// Must be well below the clients' 1 s READY cadence so every READY refreshes the route.
    const TOUCH_REFRESH_INTERVAL: Duration = Duration::from_millis(500);

    #[derive(Debug, Clone, Copy)]
    struct TokenSession {
        endpoint_id: EndpointId,
        connection_id: ConnectionId,
        peer_addr: Option<SocketAddr>,
        last_seen: Option<Instant>,
    }

    #[derive(Debug, Clone, Copy)]
    struct ActiveUdp {
        connection_id: ConnectionId,
        peer_addr: SocketAddr,
        last_seen: Instant,
    }

    /// Server-side registry and UDP socket for forwarding relay datagrams over UDP.
    #[derive(Debug, Clone)]
    pub(crate) struct UdpRelayHub(Arc<HubInner>);

    #[derive(Debug)]
    struct HubInner {
        socket: Arc<UdpSocket>,
        local_addr: SocketAddr,
        tokens: DashMap<[u8; TOKEN_LEN], TokenSession>,
        by_endpoint: DashMap<EndpointId, ActiveUdp>,
        by_conn: DashMap<ConnectionId, [u8; TOKEN_LEN]>,
    }

    impl UdpRelayHub {
        /// Binds a dual-stack (when unspecified IPv6) UDP socket on `bind_addr`.
        pub(crate) fn bind(bind_addr: SocketAddr) -> std::io::Result<Self> {
            let domain = if bind_addr.is_ipv6() {
                Domain::IPV6
            } else {
                Domain::IPV4
            };
            let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
            // On Unix, allow IP_TRANSPARENT / TPROXY side-router sockets on the same host
            // to bind specific remote IP:port pairs alongside our wildcard listener.
            #[cfg(unix)]
            let _ = sock.set_reuse_address(true);
            if bind_addr.is_ipv6() && bind_addr.ip().is_unspecified() {
                let _ = sock.set_only_v6(false);
            }
            let _ = sock.set_recv_buffer_size(UDP_SOCKET_BUF_SIZE);
            let _ = sock.set_send_buffer_size(UDP_SOCKET_BUF_SIZE);
            sock.set_nonblocking(true)?;
            sock.bind(&bind_addr.into())?;
            let std_sock: std::net::UdpSocket = sock.into();
            let tokio_sock = UdpSocket::from_std(std_sock)?;
            let local_addr = tokio_sock.local_addr()?;
            Ok(Self(Arc::new(HubInner {
                socket: Arc::new(tokio_sock),
                local_addr,
                tokens: DashMap::new(),
                by_endpoint: DashMap::new(),
                by_conn: DashMap::new(),
            })))
        }

        /// Returns the bound local UDP address.
        pub(crate) fn local_addr(&self) -> SocketAddr {
            self.0.local_addr
        }

        /// Generates a fresh random token and its formatted `x-rc-udp` header value.
        ///
        /// The token is NOT activated until [`Self::register_session`] is called after
        /// WebSocket handshake and access-control authorization succeed.
        pub(crate) fn issue_token(&self) -> ([u8; TOKEN_LEN], String) {
            let token: [u8; TOKEN_LEN] = rand::rng().random();
            let header = format_header_value(self.0.local_addr.port(), &token);
            (token, header)
        }

        /// Activates a previously issued token for an authenticated client connection.
        pub(crate) fn register_session(
            &self,
            token: [u8; TOKEN_LEN],
            endpoint_id: EndpointId,
            connection_id: ConnectionId,
        ) {
            self.0.tokens.insert(
                token,
                TokenSession {
                    endpoint_id,
                    connection_id,
                    peer_addr: None,
                    last_seen: None,
                },
            );
            self.0.by_conn.insert(connection_id, token);
        }

        /// Removes a connection's UDP token and active endpoint route on disconnect.
        pub(crate) fn unregister_session(
            &self,
            endpoint_id: EndpointId,
            connection_id: ConnectionId,
        ) {
            if let Some((_, token)) = self.0.by_conn.remove(&connection_id) {
                self.0.tokens.remove(&token);
            }
            self.0
                .by_endpoint
                .remove_if(&endpoint_id, |_, active| active.connection_id == connection_id);
        }

        /// Drops `endpoint_id`'s UDP downlink route if it belongs to `connection_id`
        /// (that connection was replaced; its token stays valid).
        pub(crate) fn deactivate_endpoint(&self, endpoint_id: EndpointId, connection_id: ConnectionId) {
            self.0
                .by_endpoint
                .remove_if(&endpoint_id, |_, active| active.connection_id == connection_id);
        }

        /// Immediately drops the active UDP downlink route for `token` without revoking the token.
        fn pause_by_token(&self, token: &[u8; TOKEN_LEN]) {
            let Some(entry) = self.0.tokens.get(token) else {
                return;
            };
            let endpoint_id = entry.endpoint_id;
            let connection_id = entry.connection_id;
            drop(entry);
            self.0
                .by_endpoint
                .remove_if(&endpoint_id, |_, active| active.connection_id == connection_id);
        }

        /// Looks up a valid token and refreshes the peer's UDP address if needed.
        fn authenticate_and_touch(
            &self,
            token: &[u8; TOKEN_LEN],
            src_addr: SocketAddr,
            clients: &Clients,
            now: Instant,
        ) -> Option<(EndpointId, ConnectionId)> {
            let (endpoint_id, connection_id, needs_token_update) = {
                let entry = self.0.tokens.get(token)?;
                let changed = entry.peer_addr != Some(src_addr)
                    || entry
                        .last_seen
                        .is_none_or(|t| now.saturating_duration_since(t) >= TOUCH_REFRESH_INTERVAL);
                (entry.endpoint_id, entry.connection_id, changed)
            };

            if needs_token_update && let Some(mut entry) = self.0.tokens.get_mut(token) {
                entry.peer_addr = Some(src_addr);
                entry.last_seen = Some(now);
            }

            let needs_ep_update = match self.0.by_endpoint.get(&endpoint_id) {
                Some(active) => {
                    active.connection_id != connection_id
                        || active.peer_addr != src_addr
                        || now.saturating_duration_since(active.last_seen) >= TOUCH_REFRESH_INTERVAL
                }
                None => true,
            };

            if needs_ep_update && !clients.with_active_connection(endpoint_id, connection_id, || {
                    self.0.by_endpoint.insert(
                        endpoint_id,
                        ActiveUdp {
                            connection_id,
                            peer_addr: src_addr,
                            last_seen: now,
                        },
                    );
                }) {
                return None;
            }

            Some((endpoint_id, connection_id))
        }

        /// Looks up a fresh UDP destination address for `dst`.
        fn active_peer_addr(&self, dst: EndpointId, now: Instant) -> Option<SocketAddr> {
            let entry = self.0.by_endpoint.get(&dst)?;
            if now.saturating_duration_since(entry.last_seen) > UDP_PEER_TTL {
                return None;
            }
            Some(entry.peer_addr)
        }

        /// Attempts to send a single raw payload over UDP to `dst` without heap allocation.
        ///
        /// Returns `true` if `dst` has an active UDP channel and the payload fits in UDP.
        pub(crate) fn try_send_raw(
            &self,
            dst: EndpointId,
            src: EndpointId,
            segment_size: Option<NonZeroU16>,
            payload: &[u8],
            now: Instant,
        ) -> bool {
            if payload.len() > MAX_UDP_PAYLOAD {
                return false;
            }
            let Some(peer_addr) = self.active_peer_addr(dst, now) else {
                return false;
            };
            let mut frame = [0u8; MAX_UDP_FRAME_LEN];
            let Some(n) = encode_recv_into(&mut frame, &src, segment_size, payload) else {
                return false;
            };
            match self.0.socket.try_send_to(&frame[..n], peer_addr) {
                Ok(_) => true,
                Err(err) if err.kind() == ErrorKind::WouldBlock => false,
                Err(err) => {
                    debug!(dst = %dst.fmt_short(), %peer_addr, "UDP send_to failed: {err}");
                    false
                }
            }
        }


        /// Spawns the background UDP receive & forward loop.
        pub(crate) fn spawn_recv_loop(
            &self,
            clients: Clients,
            access: Arc<dyn DynAccessControl>,
            key_cache: KeyCache,
            metrics: Arc<Metrics>,
            cancel: CancellationToken,
        ) -> tokio::task::JoinHandle<()> {
            let hub = self.clone();
            let local_addr = self.local_addr();
            info!("[UDP] relay: serving on {local_addr}");
            tokio::task::spawn(
                async move {
                    let mut buf = vec![0u8; 2048];
                    loop {
                        let (len, src_addr) = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => break,
                            res = hub.0.socket.recv_from(&mut buf) => match res {
                                Ok(v) => v,
                                Err(err) if err.kind() == ErrorKind::ConnectionReset => {
                                    // Windows raises WSAECONNRESET on ICMP port unreachable.
                                    continue;
                                }
                                Err(err) => {
                                    warn!("UDP relay recv_from error: {err}");
                                    continue;
                                }
                            }
                        };

                        let now = Instant::now();
                        let Some(msg) = decode_client_msg(&buf[..len], &key_cache) else {
                            continue;
                        };
                        match msg {
                            ClientUdpMsg::Ping { token, nonce } => {
                                // Probe-only: verify token and echo PONG, but do NOT activate
                                // UDP downlink yet. Prevents asymmetric/one-way UDP proxies from
                                // blackholing server-to-client traffic.
                                if hub.0.tokens.contains_key(&token) {
                                    let pong = encode_pong(nonce);
                                    let _ = hub.0.socket.try_send_to(&pong, src_addr);
                                }
                            }
                            ClientUdpMsg::Ready { token, nonce } => {
                                // Client proved it can receive UDP from us: activate/refresh route.
                                if hub
                                    .authenticate_and_touch(&token, src_addr, &clients, now)
                                    .is_some()
                                {
                                    let pong = encode_pong(nonce);
                                    let _ = hub.0.socket.try_send_to(&pong, src_addr);
                                }
                            }
                            ClientUdpMsg::Bye { token } => {
                                hub.pause_by_token(&token);
                            }
                            ClientUdpMsg::Send {
                                token,
                                dst,
                                segment_size,
                                payload,
                            } => {
                                let Some((src, _conn_id)) =
                                    hub.authenticate_and_touch(&token, src_addr, &clients, now)
                                else {
                                    continue;
                                };
                                metrics.send_packets_recv.inc();
                                metrics.bytes_recv.inc_by(payload.len() as u64);

                                if !access.allow_forward(src, dst, payload.len()) {
                                    metrics.send_packets_dropped.inc();
                                    continue;
                                }

                                // An unavailable UDP destination is loss on this path, not a WebSocket write.
                                if clients.is_connected(&dst)
                                    && hub.try_send_raw(dst, src, segment_size, payload, now)
                                {
                                    clients.record_sent_to(src, dst);
                                    metrics.send_packets_sent.inc();
                                    metrics.bytes_sent.inc_by(payload.len() as u64);
                                } else {
                                    metrics.send_packets_dropped.inc();
                                }
                            }
                        }
                    }
                    debug!("UDP relay loop stopped");
                }
                .instrument(info_span!("relay-udp-serve", addr = %local_addr)),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use iroh_base::SecretKey;

    use super::*;

    #[test]
    fn header_roundtrip_v4_and_v6() {
        let token = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let header = format_header_value(7843, &token);
        assert_eq!(header, "7843,0123456789abcdeffedcba9876543210");

        let v4 = parse_header_value(&header, IpAddr::V4(Ipv4Addr::new(18, 139, 43, 122))).unwrap();
        assert_eq!(v4.addr, SocketAddr::new(IpAddr::V4(Ipv4Addr::new(18, 139, 43, 122)), 7843));
        assert_eq!(v4.token, token);

        let v6_ip = IpAddr::V6(Ipv6Addr::LOCALHOST);
        let v6 = parse_header_value(&header, v6_ip).unwrap();
        assert_eq!(v6.addr, SocketAddr::new(v6_ip, 7843));
        assert_eq!(v6.token, token);

        assert!(parse_header_value("0,0123456789abcdeffedcba9876543210", v6_ip).is_none());
        assert!(parse_header_value("7843,deadbeef", v6_ip).is_none());
        assert!(parse_header_value("bad", v6_ip).is_none());
    }

    #[test]
    fn wire_codec_roundtrip() {
        let cache = KeyCache::new(16);
        let token = [0xAA; TOKEN_LEN];
        let nonce = [1, 2, 3, 4, 5, 6, 7, 8];
        let peer = SecretKey::from_bytes(&[7u8; 32]).public();

        let ping = encode_ping(&token, nonce);
        assert_eq!(
            decode_client_msg(&ping, &cache),
            Some(ClientUdpMsg::Ping { token, nonce })
        );

        let pong = encode_pong(nonce);
        assert_eq!(decode_server_msg(&pong), Some(ServerUdpMsg::Pong { nonce }));

        let mut buf = [0u8; MAX_UDP_FRAME_LEN];
        let payload = b"hello udp relay";
        let n = encode_send_into(&mut buf, &token, &peer, NonZeroU16::new(1200), payload).unwrap();
        assert_eq!(
            decode_client_msg(&buf[..n], &cache),
            Some(ClientUdpMsg::Send {
                token,
                dst: peer,
                segment_size: NonZeroU16::new(1200),
                payload,
            })
        );

        let n = encode_recv_into(&mut buf, &peer, None, payload).unwrap();
        assert_eq!(
            decode_server_msg(&buf[..n]),
            Some(ServerUdpMsg::Recv {
                src_bytes: *peer.as_bytes(),
                segment_size: None,
                payload,
            })
        );

        // Oversized payload is rejected.
        let big = vec![0u8; MAX_UDP_PAYLOAD + 1];
        assert!(encode_send_into(&mut buf, &token, &peer, None, &big).is_none());
        assert!(encode_recv_into(&mut buf, &peer, None, &big).is_none());
    }
}
