//! iroh endpoint setup shared by the lobby's core, the host and the viewer.

use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, anyhow};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr,
    endpoint::{Connection, QuicTransportConfig, presets},
};

#[cfg(any(test, feature = "desktop"))]
use iroh::endpoint::PathStats;
use crate::log;
#[cfg(any(test, feature = "desktop"))]
use crate::proto::ALPN;

// The public relays, the transport settings and the path checks Android uses too.
pub use rc_net::net::*;

pub use rc_proto::proto::{
    CLOSE_BUSY, CLOSE_DENIED, CLOSE_DISCONNECTED, CLOSE_HANDOFF, CLOSE_LOCKED,
    CLOSE_NO_ANSWER, CLOSE_NO_DIRECT, CLOSE_NOT_MET, CLOSE_REPLACED,
    CLOSE_SHUTDOWN, CLOSE_STOPPED, CLOSE_TAKEN_OVER,
};
#[cfg(any(test, win_mac_desktop))]
pub use rc_proto::proto::{CLOSE_LAYOUT_BUSY, CLOSE_PRIVACY_REBIND, CLOSE_USER_EXIT};

/// Why the host closed the connection, in words.
pub fn close_text(code: u32) -> &'static str {
    use crate::i18n::tr;
    match code {
        CLOSE_NOT_MET => tr("对方不认识本机，先贴对方的连接码", "Not paired yet — enter their connection code first"),
        crate::proto::CLOSE_DISPLAY_UNAVAILABLE => tr("目标显示器不可用", "Target display unavailable"),
        crate::proto::CLOSE_CAPTURE_FAILED => tr("对方无法采集画面", "Remote capture failed"),
        CLOSE_BUSY => tr("对方正被别的设备控制", "Remote PC is being controlled by another device"),
        CLOSE_SHUTDOWN => tr("对方在重启或关机", "Remote PC is restarting or shutting down"),
        CLOSE_STOPPED => tr("对方关闭了软件", "Remote PC closed the app"),
        CLOSE_DENIED => tr("对方拒绝了", "Connection was denied"),
        CLOSE_NO_ANSWER => tr("对方没有确认", "No response on remote PC"),
        CLOSE_LOCKED => tr("对方锁屏了", "Remote PC is locked"),
        CLOSE_NO_DIRECT => tr(
            "无法直连，且公共节点不中转桌面音视频（可配置自建中转）",
            "No direct path available; public nodes don't relay desktop video or audio (add a private relay)",
        ),
        CLOSE_DISCONNECTED => tr("对方已断开连接", "Disconnected by remote PC"),
        CLOSE_HANDOFF => tr("对方正在切换后台服务", "Remote PC is switching to background service"),
        CLOSE_TAKEN_OVER => tr("已被另一台设备接管", "Taken over by another device"),
        _ => tr("连接已断开", "Session disconnected"),
    }
}

pub fn node_protocols() -> Vec<Vec<u8>> {
    vec![
        #[cfg(feature = "desktop")]
        ALPN.to_vec(),
        crate::meet::ALPN.to_vec(),
        crate::term::ALPN.to_vec(),
        rc_proto::files::FILES_ALPN.to_vec(),
    ]
}

/// Which relays an endpoint keeps a connection to (its home is the fastest).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Relays {
    /// This computer's own relays; when non-empty, home instead of the public ones.
    pub own: Vec<RelayUrl>,
    /// Without an own relay: the public relays (else none at all).
    pub public: bool,
    /// The other side's self-hosted relays (a session window's peer). They
    /// let through only devices on their roster, so the session key must
    /// show its device proof there too.
    pub theirs: Vec<RelayUrl>,
    /// Sent to every self-hosted relay: a device proof, for a session key (see `ident`).
    pub token: Option<String>,
    /// Stay connected to every own relay (the node), not only to the home
    /// one: other devices reach this computer through any of them.
    pub keep: bool,
}

impl Relays {
    pub fn map(&self) -> Option<RelayMap> {
        rc_relay::tls::learn_all(self.own.iter().chain(&self.theirs));
        self.map_no_learn()
    }

    /// The configured entries to which this policy attaches its device proof.
    fn configured(&self) -> impl Iterator<Item = (&RelayUrl, bool)> {
        self.own.iter().filter(|u| self.public || public_index(u).is_none()).map(|u| (u, self.keep))
            .chain(self.theirs.iter().filter(|u| public_index(u).is_none() && !self.own.contains(u)).map(|u| (u, false)))
    }

    #[cfg_attr(not(feature = "desktop"), allow(dead_code))]
    pub fn has_auth_token_relays(&self) -> bool {
        self.token.is_some() && self.configured().next().is_some()
    }

    pub fn map_no_learn(&self) -> Option<RelayMap> {
        let mut v: Vec<RelayConfig> = Vec::new();
        if self.own.is_empty() && self.public {
            v.extend(public_relays().into_iter().map(RelayConfig::from));
        }
        v.extend(self.configured().map(|(u, keep)| relay_config(u.clone(), keep, self.token.as_deref())));
        (!v.is_empty()).then(|| RelayMap::from_iter(v))
    }
}

/// Whether `url` is one of the public relays (for the path selector).
fn is_public(url: &RelayUrl) -> bool {
    public_index(url).is_some()
}

/// The primary relay (its addresses) for the path choice; empty for none
/// (`rc_net::select`). Set from the settings by the node and the viewer.
pub fn set_primary(relay: Vec<RelayUrl>) {
    rc_net::select::set_primary(relay);
}

/// An endpoint for dialing one session or terminal (the viewer, `exec`).
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub async fn endpoint(secret: SecretKey, relays: &Relays, ip: bool) -> Result<Endpoint> {
    let b = builder(secret, transport_config(), rc_relay::tls::ca(), rc_net::select::Prefer::new(is_public)).await;
    bind(b, relays.map(), ip).await
}

/// Dial one viewer session without changing the node's pacing, routing or trust.
pub async fn viewer_endpoint(
    secret: SecretKey, relays: &Relays, ip: bool, primary_relays: Option<Vec<RelayUrl>>,
) -> Result<Endpoint> {
    let ca = rc_relay::tls::ca_with_pins(relays.configured().map(|(url, _)| url));
    let prefer = rc_net::select::Prefer::with_primary_snapshot(is_public, primary_relays.unwrap_or_default());
    let b = builder(secret, transport_config(), ca, prefer)
        .await
        .alpns(Vec::new());
    bind(b, relays.map_no_learn(), ip).await
}

/// Stable listener for paired LAN/VPN peers. UDP 47821 is reserved for discovery.
const NODE_UDP_PORT: u16 = 47820;

// Scope only the enroll fixture's awaited Node::start call. Tokio task locals
// do not leak into other tests or spawned tasks on this runtime.
#[cfg(test)]
tokio::task_local! {
    pub(crate) static ISOLATED_ENROLL_TEST_NODE: ();
}

/// The node's long-lived endpoint: lobby links, and the host side of sessions.
pub async fn node_endpoint(secret: SecretKey, relays: &Relays) -> Result<Endpoint> {
    let b = builder(secret, meet_transport_config(), rc_relay::tls::ca(), rc_net::select::Prefer::new(is_public)).await;
    #[cfg(test)]
    if ISOLATED_ENROLL_TEST_NODE.try_with(|_| ()).is_ok() {
        // Keep the normal node identity, ALPN, trust and transport config; only
        // its listener changes. Do not apply the stable production port to :0.
        let b = b.clear_ip_transports().bind_addr("127.0.0.1:0")?;
        return bind(b, relays.map(), true).await;
    }
    bind(b.prefer_udp_port(NODE_UDP_PORT), relays.map(), true).await
}

async fn bind(mut b: iroh::endpoint::Builder, map: Option<RelayMap>, ip: bool) -> Result<Endpoint> {
    if !ip {
        b = b.clear_ip_transports();
    }
    // No relay of its own: an empty map, not RelayMode::Disabled, which
    // would also refuse the other side's relay named in a connection code.
    let map = map.unwrap_or_else(RelayMap::empty);
    b.relay_mode(RelayMode::Custom(map)).bind().await.map_err(|e| anyhow!("bind: {e:#}"))
}

#[cfg(all(test, windows))]
pub(crate) const POOLED_CLI_TEST_CHILD: &str = "RC_TEST_ISOLATED_POOLED_CLI";

async fn builder(
    secret: SecretKey, transport: QuicTransportConfig, ca: iroh_relay::tls::CaTlsConfig, prefer: rc_net::select::Prefer,
) -> iroh::endpoint::Builder {
    rc_net::select::set_egress_classifier(egress_kind);
    let b = Endpoint::builder(presets::Minimal)
        .secret_key(secret)
        .alpns(node_protocols())
        .transport_config(transport)
        .ca_tls_config(ca)
        .path_selector(Arc::new(prefer));
    #[cfg(all(test, windows))]
    if std::env::var_os(POOLED_CLI_TEST_CHILD).as_deref() == Some(std::ffi::OsStr::new("1")) {
        return b.clear_ip_transports().bind_addr("127.0.0.1:0").expect("loopback test bind address");
    }
    match ipv6_detour_async().await {
        Some(src) => {
            log!("IPv6 to the internet leaves from {src}, not a public address of this computer (a gateway in between, such as a proxy router): no IPv6 for direct connections");
            b.clear_ip_transports().bind_addr("0.0.0.0:0").expect("valid bind address")
        }
        None => b,
    }
}

/// The relay this endpoint is reachable through now, if any.
pub fn home_relay(ep: &Endpoint) -> Option<RelayUrl> {
    ep.addr().relay_urls().next().cloned()
}

/// `%APPDATA%\remote-control\device.key` unless overridden.
#[cfg(windows)]
pub fn default_key_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("remote-control").join("device.key")
}

/// The platform's per-user data directory unless overridden.
#[cfg(unix)]
pub fn default_key_path() -> PathBuf {
    crate::service::user_data_dir().join("device.key")
}

/// Held by the one process whose endpoint is online with a device key. The
/// relay keeps one connection per device id: when a second endpoint with the
/// id connects, it tells the first "Another endpoint connected with the same
/// endpoint id" and sends it nothing more. Session windows use keys of their
/// own (see `ident`), so only a second lobby or host would clash. An
/// exclusively opened file next to the key; Windows lets go of it when the
/// process ends, however it ends.
pub struct IdLock(#[allow(dead_code)] std::fs::File);

impl IdLock {
    /// Waits up to `wait` for another process to let go.
    #[cfg(windows)]
    pub fn acquire(key: &Path, wait: Duration) -> Result<IdLock> {
        use std::os::windows::fs::OpenOptionsExt;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let mut name = key.file_name().unwrap_or_default().to_os_string();
        name.push(".online");
        let path = key.with_file_name(name);
        let until = std::time::Instant::now() + wait;
        loop {
            match std::fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(0).open(&path) {
                Ok(f) => return Ok(IdLock(f)),
                Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
                    if std::time::Instant::now() >= until {
                        return Err(anyhow!(
                            "another remote-control process is online with this device key ({})",
                            key.display()
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(anyhow!("{}: {e}", path.display())),
            }
        }
    }

    /// Unix: an exclusive `flock` on the file, which the system
    /// lets go of when the process ends, however it ends.
    #[cfg(unix)]
    pub fn acquire(key: &Path, wait: Duration) -> Result<IdLock> {
        use std::os::fd::AsRawFd;
        let mut name = key.file_name().unwrap_or_default().to_os_string();
        name.push(".online");
        let path = key.with_file_name(name);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| anyhow!("{}: {e}", path.display()))?;
        let until = std::time::Instant::now() + wait;
        loop {
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(IdLock(f));
            }
            if std::time::Instant::now() >= until {
                return Err(anyhow!(
                    "another remote-control process is online with this device key ({})",
                    key.display()
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The device identity. Created on first use and kept, so the id stays the same.
pub fn load_key(p: &Path) -> Result<SecretKey> {
    if let Ok(b) = std::fs::read(p) {
        let arr: [u8; 32] = b.as_slice().try_into().context("key file must be 32 bytes")?;
        return Ok(SecretKey::from_bytes(&arr));
    }
    let k = SecretKey::generate();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    std::fs::write(p, k.to_bytes()).with_context(|| format!("write {}", p.display()))?;
    Ok(k)
}

pub fn path_label(kind: PathKind) -> &'static str {
    match kind {
        PathKind::None => crate::i18n::tr("无通路", "No path"),
        PathKind::Direct => crate::i18n::tr("直连", "Direct"),
        PathKind::Relay => crate::i18n::tr("中转", "Private Relay"),
        PathKind::Public => crate::i18n::tr("公共节点", "Public Relay"),
    }
}

/// Kind, address and round trip in ms of the path used for sending.
pub fn selected_path(conn: &Connection) -> (PathKind, String, f64) {
    for p in conn.paths().iter() {
        if p.is_selected() {
            let rtt = p.rtt().as_secs_f64() * 1000.0;
            return match p.remote_addr() {
                TransportAddr::Relay(u) if public_index(u).is_some() => (PathKind::Public, u.to_string(), rtt),
                TransportAddr::Relay(u) => (PathKind::Relay, u.to_string(), rtt),
                TransportAddr::Ip(sa) => (PathKind::Direct, describe_ip(sa), rtt),
                other => (PathKind::Direct, format!("{other:?}"), rtt),
            };
        }
    }
    (PathKind::None, String::new(), 0.0)
}

pub use rc_net::net::selected_path as selected_path_kind_rtt;

/// A LAN address the connection reaches the other side on: the selected path
/// if it is one, else any other live direct path to a LAN address. A device
/// on the LAN stays "on the LAN" while the selector briefly prefers another
/// path (a relay at the start, or a public relay path opened alongside).
pub fn lan_addr(conn: &Connection) -> Option<SocketAddr> {
    rc_net::net::lan_addr_with(conn, |ip| is_lan(ip) || on_own_link(ip))
}

/// The connection's paths for a log line: address, `*` for the selected one,
/// and the congestion window (0 once closed).
pub fn describe_paths(conn: &Connection) -> String {
    let paths = conn.paths();
    let v: Vec<String> = paths
        .iter()
        .map(|p| {
            let a = match p.remote_addr() {
                TransportAddr::Ip(sa) => sa.to_string(),
                TransportAddr::Relay(u) => format!("relay {u}"),
                other => format!("{other:?}"),
            };
            format!("{}{a} cwnd {}", if p.is_selected() { "*" } else { "" }, p.stats().cwnd)
        })
        .collect();
    if v.is_empty() { "no paths".into() } else { v.join(", ") }
}

/// Waits up to `limit` for the connection to have a LAN path (`lan_addr`):
/// a device dialing over its relay and the LAN at once may finish the
/// handshake on the relay, and the LAN path opens a moment later.
pub async fn wait_lan_addr(conn: &Connection, limit: Duration) -> Option<SocketAddr> {
    rc_net::net::wait_lan_addr_with(conn, limit, |ip| is_lan(ip) || on_own_link(ip)).await
}

#[cfg(feature = "desktop")]
/// Congestion state of the path carrying the data: (window bytes, bandwidth
/// estimate bits/s, packets lost so far, congestion events so far). The
/// selected path, unless noq already dropped it (all zero): then the live path
/// that sent the most.
pub fn path_congestion(conn: &Connection) -> Option<(u64, Option<u64>, u64, u64)> {
    let paths = conn.paths();
    select_path_congestion(paths.iter().map(|p| (p.is_selected(), p.stats())))
}

#[cfg(any(test, feature = "desktop"))]
fn select_path_congestion(paths: impl IntoIterator<Item = (bool, PathStats)>) -> Option<(u64, Option<u64>, u64, u64)> {
    let mut best: Option<PathStats> = None;
    for (is_selected, s) in paths {
        if s.cwnd == 0 {
            continue;
        }
        if is_selected {
            return Some((s.cwnd, s.bandwidth_estimate, s.lost_packets, s.congestion_events));
        }
        if best.as_ref().is_none_or(|b| s.sent_bytes >= b.sent_bytes) {
            best = Some(s);
        }
    }
    let s = best?;
    Some((s.cwnd, s.bandwidth_estimate, s.lost_packets, s.congestion_events))
}

#[cfg(feature = "desktop")]
/// Single-snapshot path stats for video pacing: `(bandwidth_estimate_bps, selected_kind, selected_rtt_ms)`.
///
/// Reads `conn.paths()` once and `p.stats()` at most once per path, returning
/// immediately when the selected path is live (`cwnd > 0`). Otherwise preserves
/// the fallback bandwidth from the live path with the most sent bytes alongside
/// the selected path's kind and RTT (or `(PathKind::None, 0.0)` if none is selected).
pub fn pacing_path(conn: &Connection) -> (Option<u64>, PathKind, f64) {
    let paths = conn.paths();
    select_pacing_path(paths.iter(), |p| p.is_selected(), |p| path_kind(p.remote_addr()), |p| p.stats())
}

#[cfg(any(test, feature = "desktop"))]
fn select_pacing_path<P>(
    paths: impl IntoIterator<Item = P>,
    mut is_selected: impl FnMut(&P) -> bool,
    mut kind_of: impl FnMut(&P) -> PathKind,
    mut stats_of: impl FnMut(&P) -> PathStats,
) -> (Option<u64>, PathKind, f64) {
    let mut selected: Option<(PathKind, f64)> = None;
    let mut fallback: Option<(u64, Option<u64>)> = None;
    for p in paths {
        let s = stats_of(&p);
        if is_selected(&p) {
            if s.cwnd > 0 {
                let (kind, rtt) = selected.unwrap_or_else(|| (kind_of(&p), s.rtt.as_secs_f64() * 1000.0));
                return (s.bandwidth_estimate, kind, rtt);
            }
            if selected.is_none() {
                selected = Some((kind_of(&p), s.rtt.as_secs_f64() * 1000.0));
            }
            continue;
        }
        if s.cwnd > 0 && fallback.is_none_or(|(best_sent, _)| s.sent_bytes >= best_sent) {
            fallback = Some((s.sent_bytes, s.bandwidth_estimate));
        }
    }
    let (kind, rtt) = selected.unwrap_or((PathKind::None, 0.0));
    (fallback.and_then(|(_, bw)| bw), kind, rtt)
}

/// Whether a global IPv6 address is on one of this computer's own on-link
/// prefixes: a device on the same home network reached over IPv6 (often the
/// path QUIC picks there) is on the LAN, though its address is public. The
/// interface list is read at most every 5 s (shared with [`egress_kind`]).
pub fn on_own_link(ip: IpAddr) -> bool {
    let IpAddr::V6(v6) = ip else { return false };
    if !is_public_v6(&v6) {
        return false;
    }
    iface_snapshot()
        .own_v6_prefixes
        .iter()
        .any(|(a, len)| same_prefix(*a, v6, *len))
}

fn same_prefix(a: std::net::Ipv6Addr, b: std::net::Ipv6Addr, len: u8) -> bool {
    let mask = u128::MAX.checked_shl(128 - u32::from(len)).unwrap_or(0);
    u128::from(a) & mask == u128::from(b) & mask
}

#[derive(Clone, Debug)]
struct EgressIface {
    index: u32,
    is_virtual: [bool; 2], // IPv4 and IPv6 eligibility can differ for a VM uplink.
    #[cfg(any(test, not(windows)))]
    ipv4: Vec<(std::net::Ipv4Addr, u8)>,
    #[cfg(any(test, not(windows)))]
    ipv6: Vec<(std::net::Ipv6Addr, u8)>,
}

struct IfaceSnapshot {
    at: std::time::Instant,
    ifaces: Vec<EgressIface>,
    own_v6_prefixes: Vec<(std::net::Ipv6Addr, u8)>,
}

static IFACE_CACHE: std::sync::Mutex<Option<Arc<IfaceSnapshot>>> = std::sync::Mutex::new(None);
static EGRESS_RESULT_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(IpAddr, u32), (std::time::Instant, rc_net::select::EgressKind)>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

const EGRESS_TTL: Duration = Duration::from_secs(5);
const EGRESS_RESULT_CAP: usize = 128;

/// Invalidates the cached interface snapshot (shared by [`egress_kind`] and
/// [`on_own_link`]) and per-destination route results (called on OS
/// address/interface changes).
pub fn invalidate_egress_cache() {
    *IFACE_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    EGRESS_RESULT_CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Read the local OS route table, not the network. Address-only snapshots
/// intentionally skip gateway-neighbor resolution; query once per snapshot and
/// only if a Windows VM NIC needs to be distinguished from a host-only bridge.
#[cfg(windows)]
fn windows_gateway_ifindices() -> std::collections::HashSet<(u32, bool)> {
    use windows::Win32::{
        Foundation::NO_ERROR,
        NetworkManagement::IpHelper::{FreeMibTable, GetIpForwardTable2, MIB_IPFORWARD_TABLE2},
        Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC},
    };
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    // SAFETY: IP Helper owns the variable-length array until FreeMibTable.
    unsafe {
        if GetIpForwardTable2(AF_UNSPEC, &mut table) != NO_ERROR || table.is_null() {
            return Default::default();
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let indices = rows.iter().filter(|r| {
            r.DestinationPrefix.PrefixLength == 0 && !r.Loopback && r.InterfaceIndex != 0
                && match r.NextHop.si_family {
                    AF_INET => r.NextHop.Ipv4.sin_addr.S_un.S_addr != 0,
                    AF_INET6 => r.NextHop.Ipv6.sin6_addr.u.Byte != [0; 16],
                    _ => false,
                }
        }).map(|r| (r.InterfaceIndex, r.NextHop.si_family == AF_INET6)).collect();
        FreeMibTable(table.cast());
        indices
    }
}

fn iface_snapshot() -> Arc<IfaceSnapshot> {
    let mut guard = IFACE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref snap) = *guard
        && snap.at.elapsed() <= EGRESS_TTL
    {
        return Arc::clone(snap);
    }
    #[cfg(windows)]
    let interfaces = netdev_snapshot::address_snapshot();
    #[cfg(windows)]
    let vm_gateways = std::cell::OnceCell::new();
    #[cfg(unix)]
    let interfaces = netdev::get_interfaces();
    let mut ifaces = Vec::new();
    let mut own_v6_prefixes = Vec::new();
    for i in interfaces.into_iter().filter(|i| i.is_up() && !i.is_loopback()) {
        let label = crate::discovery::format_interface_label(
            &i.name,
            i.friendly_name.as_deref(),
            i.description.as_deref(),
        );
        #[cfg(windows)]
        let is_tunnel_type = matches!(
            i.if_type,
            netdev_snapshot::interface::types::InterfaceType::Tunnel
                | netdev_snapshot::interface::types::InterfaceType::ProprietaryVirtual
        );
        #[cfg(unix)]
        let is_tunnel_type = matches!(
            i.if_type,
            netdev::interface::types::InterfaceType::Tunnel
                | netdev::interface::types::InterfaceType::ProprietaryVirtual
        );
        #[cfg(windows)]
        let gateways = [false, true].map(|ipv6| crate::discovery::is_gateway_vm_ethernet_label(&label)
            && vm_gateways.get_or_init(windows_gateway_ifindices).contains(&(i.index, ipv6)));
        #[cfg(unix)]
        let gateways = [false; 2];
        let overlay = crate::discovery::is_overlay_or_tun_with_tunnel(&label, is_tunnel_type);
        let is_virtual = gateways.map(|gw| overlay || crate::discovery::local_only_bridge(&label, gw));
        if !is_virtual[1] {
            for n in &i.ipv6 {
                let addr = n.addr();
                let len = n.prefix_len();
                if is_public_v6(&addr) && (48..=64).contains(&len) {
                    own_v6_prefixes.push((addr, len));
                }
            }
        }
        #[cfg(any(test, not(windows)))]
        let ipv4 = i.ipv4.into_iter().map(|n| (n.addr(), n.prefix_len())).collect();
        #[cfg(any(test, not(windows)))]
        let ipv6 = i.ipv6.into_iter().map(|n| (n.addr(), n.prefix_len())).collect();
        ifaces.push(EgressIface {
            index: i.index,
            is_virtual,
            #[cfg(any(test, not(windows)))]
            ipv4,
            #[cfg(any(test, not(windows)))]
            ipv6,
        });
    }
    let snap = Arc::new(IfaceSnapshot {
        at: std::time::Instant::now(),
        ifaces,
        own_v6_prefixes,
    });
    *guard = Some(Arc::clone(&snap));
    snap
}

/// Pure route-table verdict given the OS kernel's chosen egress interface index
/// and whether the route's next hop is unspecified (i.e. directly on-link with
/// no gateway hop). Fails closed to `Other` when the interface is unknown.
#[cfg(any(test, windows))]
fn classify_route_by_index(
    if_index: u32,
    ipv6: bool,
    next_hop_on_link: bool,
    ifaces: &[EgressIface],
) -> rc_net::select::EgressKind {
    use rc_net::select::EgressKind;
    let Some(iface) = ifaces.iter().find(|i| i.index == if_index) else {
        return EgressKind::Other;
    };
    if iface.is_virtual[usize::from(ipv6)] {
        EgressKind::VirtualOverlay
    } else if next_hop_on_link {
        EgressKind::PhysicalOnLink
    } else {
        EgressKind::Other
    }
}

#[cfg(windows)]
fn windows_best_route(addr: SocketAddr) -> Option<(u32, bool)> {
    use windows::Win32::{
        Foundation::NO_ERROR,
        NetworkManagement::IpHelper::{GetBestRoute2, MIB_IPFORWARD_ROW2},
        Networking::WinSock::{
            AF_INET, AF_INET6, IN_ADDR, IN_ADDR_0, IN6_ADDR, IN6_ADDR_0, SOCKADDR_IN, SOCKADDR_IN6,
            SOCKADDR_IN6_0, SOCKADDR_INET,
        },
    };
    let mut dest: SOCKADDR_INET = unsafe { std::mem::zeroed() };
    match addr {
        SocketAddr::V4(v4) => {
            dest.si_family = AF_INET;
            dest.Ipv4 = SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: v4.port().to_be(),
                sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: u32::from_ne_bytes(v4.ip().octets()) } },
                sin_zero: [0; 8],
            };
        }
        SocketAddr::V6(v6) => {
            dest.si_family = AF_INET6;
            dest.Ipv6 = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: v6.port().to_be(),
                sin6_flowinfo: 0,
                sin6_addr: IN6_ADDR { u: IN6_ADDR_0 { Byte: v6.ip().octets() } },
                Anonymous: SOCKADDR_IN6_0 { sin6_scope_id: v6.scope_id() },
            };
        }
    }
    let mut route: MIB_IPFORWARD_ROW2 = unsafe { std::mem::zeroed() };
    let mut best_src: SOCKADDR_INET = unsafe { std::mem::zeroed() };
    let err = unsafe { GetBestRoute2(None, 0, None, &dest, 0, &mut route, &mut best_src) };
    if err != NO_ERROR || route.InterfaceIndex == 0 {
        return None;
    }
    let next_hop_on_link = unsafe {
        if route.NextHop.si_family == AF_INET {
            route.NextHop.Ipv4.sin_addr.S_un.S_addr == 0
        } else if route.NextHop.si_family == AF_INET6 {
            route.NextHop.Ipv6.sin6_addr.u.Byte == [0u8; 16]
        } else {
            false
        }
    };
    Some((route.InterfaceIndex, next_hop_on_link))
}

#[cfg(not(windows))]
fn os_egress_local_ip(addr: SocketAddr) -> Option<IpAddr> {
    let bind: SocketAddr = match addr {
        SocketAddr::V4(_) => SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::V6(_) => SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, 0)),
    };
    let sock = std::net::UdpSocket::bind(bind).ok()?;
    sock.connect(addr).ok()?;
    Some(sock.local_addr().ok()?.ip())
}

#[cfg(any(test, not(windows)))]
fn same_v4_prefix(a: std::net::Ipv4Addr, b: std::net::Ipv4Addr, len: u8) -> bool {
    let mask = u32::MAX.checked_shl(32 - u32::from(len)).unwrap_or(0);
    u32::from(a) & mask == u32::from(b) & mask
}

#[cfg(any(test, not(windows)))]
fn classify_egress(
    local_ip: IpAddr,
    remote_ip: IpAddr,
    scope_id: u32,
    ifaces: &[EgressIface],
) -> rc_net::select::EgressKind {
    use rc_net::select::EgressKind;
    // When IPv6 carries an explicit scope_id (e.g. fe80::%idx), resolve the
    // interface directly by index so duplicate link-local addresses on virtual
    // adapters cannot shadow a physical NIC.
    if scope_id != 0
        && let Some(iface) = ifaces.iter().find(|i| i.index == scope_id)
    {
        if iface.is_virtual[usize::from(remote_ip.is_ipv6())] {
            return EgressKind::VirtualOverlay;
        }
        let on_link = match remote_ip {
            IpAddr::V6(r6) => {
                r6.is_unicast_link_local()
                    || iface.ipv6.iter().any(|&(a, len)| len > 0 && len < 128 && same_prefix(a, r6, len))
            }
            IpAddr::V4(_) => false,
        };
        return if on_link { EgressKind::PhysicalOnLink } else { EgressKind::Other };
    }
    let mut matched_physical: Option<&EgressIface> = None;
    for iface in ifaces {
        let owns_local = match local_ip {
            IpAddr::V4(v4) => iface.ipv4.iter().any(|(a, _)| *a == v4),
            IpAddr::V6(v6) => iface.ipv6.iter().any(|(a, _)| *a == v6),
        };
        if !owns_local {
            continue;
        }
        if iface.is_virtual[usize::from(remote_ip.is_ipv6())] {
            return EgressKind::VirtualOverlay;
        }
        matched_physical = Some(iface);
    }
    let Some(iface) = matched_physical else {
        return EgressKind::Other;
    };
    let on_link = match remote_ip {
        IpAddr::V4(r4) => iface.ipv4.iter().any(|&(a, len)| len > 0 && len < 32 && same_v4_prefix(a, r4, len)),
        IpAddr::V6(r6) => {
            r6.is_unicast_link_local()
                || iface.ipv6.iter().any(|&(a, len)| len > 0 && len < 128 && same_prefix(a, r6, len))
        }
    };
    if on_link { EgressKind::PhysicalOnLink } else { EgressKind::Other }
}

/// Classifies `addr` by querying the OS routing table (Windows `GetBestRoute2`
/// verifying exact egress interface index + zero next-hop; Unix socket egress +
/// interface/scope verification) with a 5 s per-destination cache so hot-path
/// path selection performs zero syscalls on cache hit.
pub fn egress_kind(addr: SocketAddr) -> rc_net::select::EgressKind {
    if addr.ip().to_canonical().is_loopback() { return rc_net::select::EgressKind::VirtualOverlay; }
    let scope_id = match addr {
        SocketAddr::V4(_) => 0,
        SocketAddr::V6(v6) => v6.scope_id(),
    };
    let key = (addr.ip(), scope_id);
    {
        let cache = EGRESS_RESULT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(at, kind)) = cache.get(&key)
            && at.elapsed() <= EGRESS_TTL
        {
            return kind;
        }
    }
    let snap = iface_snapshot();
    #[cfg(windows)]
    let kind = match windows_best_route(addr) {
        Some((if_index, next_hop_on_link)) => classify_route_by_index(if_index, addr.is_ipv6(), next_hop_on_link, &snap.ifaces),
        None => rc_net::select::EgressKind::Other,
    };
    #[cfg(not(windows))]
    let kind = match os_egress_local_ip(addr) {
        Some(local_ip) => classify_egress(local_ip, addr.ip(), scope_id, &snap.ifaces),
        None => rc_net::select::EgressKind::Other,
    };
    let mut cache = EGRESS_RESULT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= EGRESS_RESULT_CAP {
        cache.retain(|_, (at, _)| at.elapsed() <= EGRESS_TTL);
        if cache.len() >= EGRESS_RESULT_CAP {
            cache.clear();
        }
    }
    cache.insert(key, (std::time::Instant::now(), kind));
    kind
}

fn describe_ip(sa: &SocketAddr) -> String {
    let is_cgnat = matches!(sa.ip(), IpAddr::V4(v4) if matches!(v4.octets(), [100, 64..=127, _, _]));
    let prefix = if is_lan(sa.ip()) || is_cgnat || sa.ip().to_canonical().is_loopback() {
        match egress_kind(*sa) {
            rc_net::select::EgressKind::VirtualOverlay => crate::i18n::tr("虚拟局域网 ", "Virtual LAN "),
            rc_net::select::EgressKind::PhysicalOnLink | rc_net::select::EgressKind::Other => {
                if is_lan(sa.ip()) {
                    crate::i18n::tr("局域网 ", "LAN ")
                } else {
                    crate::i18n::tr("虚拟局域网 ", "Virtual LAN ")
                }
            }
        }
    } else {
        ""
    };
    format!("{prefix}{sa}")
}

pub fn dial_addr(id: EndpointId, ips: &[SocketAddr], relays: &[RelayUrl]) -> EndpointAddr {
    rc_relay::tls::learn_all(relays);
    endpoint_addr_parts(id, ips, relays)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routed_vm_eligibility_is_per_address_family() {
        use rc_net::select::EgressKind;
        let i = EgressIface { index: 7, is_virtual: [true, false], ipv4: Vec::new(), ipv6: Vec::new() };
        let ifaces = [i];
        assert_eq!(classify_route_by_index(7, false, true, &ifaces), EgressKind::VirtualOverlay);
        assert_eq!(classify_route_by_index(7, true, true, &ifaces), EgressKind::PhysicalOnLink);
        assert_eq!(classify_route_by_index(7, true, false, &ifaces), EgressKind::Other);
    }

    #[test]
    fn egress_classifier_distinguishes_physical_on_link_overlay_and_hijacked_routes() {
        use rc_net::select::EgressKind;
        use std::net::{Ipv4Addr, Ipv6Addr};

        let ifaces = vec![
            EgressIface {
                index: 6,
                is_virtual: [false; 2],
                ipv4: vec![(Ipv4Addr::new(192, 168, 1, 10), 24)],
                ipv6: vec![
                    ("240e:3b4:1::10".parse::<Ipv6Addr>().unwrap(), 64),
                    ("fe80::10".parse::<Ipv6Addr>().unwrap(), 64),
                ],
            },
            EgressIface {
                index: 66,
                is_virtual: [true; 2],
                // ZeroTier configured with an overlapping 192.168.1.0/24 subnet, 10.147.20.0/24,
                // and a duplicate link-local IPv6 address.
                ipv4: vec![
                    (Ipv4Addr::new(192, 168, 1, 200), 24),
                    (Ipv4Addr::new(10, 147, 20, 10), 24),
                ],
                ipv6: vec![("fe80::10".parse::<Ipv6Addr>().unwrap(), 64)],
            },
            EgressIface {
                index: 77,
                is_virtual: [true; 2],
                // Clash TUN adapter.
                ipv4: vec![(Ipv4Addr::new(198, 18, 0, 1), 16)],
                ipv6: vec![],
            },
        ];

        // Kernel route-table classification (Windows GetBestRoute2 path):
        // Physical NIC + zero next-hop (direct on-link) -> PhysicalOnLink.
        assert_eq!(classify_route_by_index(6, false, true, &ifaces), EgressKind::PhysicalOnLink);
        // Same physical NIC + gateway next-hop (e.g. more-specific route via gateway on same subnet) -> Other.
        assert_eq!(classify_route_by_index(6, false, false, &ifaces), EgressKind::Other);
        // Virtual/overlay/TUN NIC -> VirtualOverlay regardless of next-hop.
        assert_eq!(classify_route_by_index(66, false, true, &ifaces), EgressKind::VirtualOverlay);
        assert_eq!(classify_route_by_index(77, false, false, &ifaces), EgressKind::VirtualOverlay);
        // Unknown interface index fails closed to Other.
        assert_eq!(classify_route_by_index(999, false, true, &ifaces), EgressKind::Other);

        // Unix fallback classification (local IP + scope_id + prefix):
        // True physical on-link IPv4.
        assert_eq!(
            classify_egress(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)), IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)), 0, &ifaces),
            EgressKind::PhysicalOnLink
        );
        // Overlapping subnet hijacked by ZeroTier (OS chooses ZeroTier's local IP) -> VirtualOverlay, NOT PhysicalOnLink.
        assert_eq!(
            classify_egress(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 200)), IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)), 0, &ifaces),
            EgressKind::VirtualOverlay
        );
        // Clash TUN hijacking route -> VirtualOverlay, NOT PhysicalOnLink.
        assert_eq!(
            classify_egress(IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)), IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)), 0, &ifaces),
            EgressKind::VirtualOverlay
        );
        // Cross-VLAN via physical NIC -> Other (still normal Way::Direct, not promoted to PhysicalOnLink).
        assert_eq!(
            classify_egress(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)), IpAddr::V4(Ipv4Addr::new(192, 168, 2, 50)), 0, &ifaces),
            EgressKind::Other
        );
        // Physical on-link IPv6 (global on-link & scoped link-local disambiguating duplicate fe80::10).
        assert_eq!(
            classify_egress("240e:3b4:1::10".parse().unwrap(), "240e:3b4:1::50".parse().unwrap(), 0, &ifaces),
            EgressKind::PhysicalOnLink
        );
        assert_eq!(
            classify_egress("fe80::10".parse().unwrap(), "fe80::50".parse().unwrap(), 6, &ifaces),
            EgressKind::PhysicalOnLink
        );
        assert_eq!(
            classify_egress("fe80::10".parse().unwrap(), "fe80::50".parse().unwrap(), 66, &ifaces),
            EgressKind::VirtualOverlay
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_live_route_table_smoke_never_misclassifies_wan_as_on_link() {
        use rc_net::select::EgressKind;
        invalidate_egress_cache();
        let wan: SocketAddr = "8.8.8.8:47820".parse().unwrap();
        assert_ne!(egress_kind(wan), EgressKind::PhysicalOnLink);
        // Second call hits EGRESS_RESULT_CACHE cleanly.
        assert_ne!(egress_kind(wan), EgressKind::PhysicalOnLink);
    }

    #[test]
    fn auth_token_matches_effective_map_not_just_token_presence() {
        let public = public_relays()[0].clone();
        let private: RelayUrl = "https://policy.test/".parse().unwrap();
        for (own, theirs, allow_public, expected) in [
            (vec![], vec![], true, false),
            (vec![public.clone()], vec![public.clone()], false, false),
            (vec![public.clone()], vec![], true, true),
            (vec![], vec![public], true, false),
            (vec![], vec![private.clone()], false, true),
            (vec![private.clone()], vec![private], false, true),
        ] {
            let mut policy = Relays { own, theirs, public: allow_public, ..Default::default() };
            for token in [None, Some("device-proof".to_owned())] {
                policy.token = token;
                let map = policy.map_no_learn();
                let actual = map.is_some_and(|m| m.relays::<Vec<_>>().iter().any(|c| c.auth_token.is_some()));
                assert_eq!(actual, expected && policy.token.is_some());
                assert_eq!(policy.has_auth_token_relays(), actual);
            }
        }
    }

    #[test]
    fn relay_map_filters_public_own_relays_when_disabled() {
        let mut relays = Relays { own: public_relays(), public: false, keep: true, ..Default::default() };
        assert!(relays.map().is_none());

        let private: RelayUrl = "https://own.example/".parse().unwrap();
        relays.own.push(private.clone());
        let map = relays.map().unwrap();
        assert_eq!(map.urls::<Vec<_>>(), [private.clone()]);
        assert!(map.get(&private).unwrap().keep);

        relays.public = true;
        let map = relays.map().unwrap();
        assert!(relays.own.iter().all(|u| map.contains(u)));
    }

    /// A collision affects only its address family. Closing the old endpoint must
    /// release the socket even while another part of the app still holds a clone.
    #[tokio::test]
    async fn preferred_udp_port_conflict_and_renewal() {
        use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};

        let occupied = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = occupied.local_addr().unwrap().port();
        let mut b = Endpoint::builder(presets::Minimal)
            .clear_ip_transports().bind_addr((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let v6 = UdpSocket::bind((Ipv6Addr::LOCALHOST, port)).is_ok();
        if v6 {
            b = b.bind_addr((Ipv6Addr::LOCALHOST, 0)).unwrap();
        }
        let ep = b.prefer_udp_port(port).bind().await.unwrap();
        let sockets = ep.bound_sockets();
        let fallback = sockets.iter().find(|a| a.is_ipv4()).unwrap();
        assert_ne!(fallback.port(), 0);
        assert_ne!(fallback.port(), port);
        if v6 {
            assert!(sockets.iter().any(|a| a.is_ipv6() && a.port() == port));
        }
        ep.close().await;
        assert!(UdpSocket::bind(fallback).is_ok(), "closed endpoint kept its fallback port");
        if v6 {
            assert!(UdpSocket::bind((Ipv6Addr::LOCALHOST, port)).is_ok(), "closed endpoint kept its preferred port");
        }
        // An explicit nonzero bind retains its existing strict semantics.
        assert!(Endpoint::builder(presets::Minimal).clear_ip_transports()
            .bind_addr((Ipv4Addr::LOCALHOST, port)).unwrap()
            .prefer_udp_port(port).bind().await.is_err());
    }

    #[tokio::test]
    async fn isolated_viewer_authenticates_on_loopback_without_relay() {
        let viewer = viewer_endpoint(SecretKey::generate(), &Relays::default(), true, None).await.unwrap();
        check_viewer_loopback(viewer).await;
    }

    #[tokio::test]
    async fn issue32_fresh_viewer_authenticates_on_loopback_without_relay() {
        let start = std::time::Instant::now();
        let viewer = endpoint(SecretKey::generate(), &Relays::default(), true).await.unwrap();
        eprintln!("issue32: viewer endpoint={:?}", start.elapsed());
        check_viewer_loopback(viewer).await;
    }

    async fn check_viewer_loopback(viewer: Endpoint) {
        // The peer listens only on loopback and is not a running user's node.
        let peer = Endpoint::builder(presets::Minimal).clear_ip_transports()
            .bind_addr("127.0.0.1:0").unwrap().alpns(vec![ALPN.to_vec()])
            .relay_mode(RelayMode::Disabled).bind().await.unwrap();
        let target = dial_addr(peer.id(), &peer.bound_sockets(), &[]);
        let start = std::time::Instant::now();
        let (outgoing, incoming) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(viewer.connect(target, ALPN), async { peer.accept().await.unwrap().await })
        }).await.unwrap();
        let outgoing = outgoing.unwrap();
        let incoming = incoming.unwrap();
        assert_eq!(outgoing.remote_id(), peer.id());
        assert_eq!(incoming.remote_id(), viewer.id());
        assert_eq!(selected_path(&outgoing).0, PathKind::Direct);
        eprintln!("authenticated viewer loopback={:?}", start.elapsed());
        outgoing.close(0u32.into(), b"done");
        drop(incoming);
        tokio::join!(viewer.close(), peer.close());
    }

    #[test]
    fn same_prefix_matches_the_home_64() {
        let a: std::net::Ipv6Addr = "240e:3bd:32a0:1340:1::5".parse().unwrap();
        let b: std::net::Ipv6Addr = "240e:3bd:32a0:1340:6ea9:960c:2d52:d17b".parse().unwrap();
        let c: std::net::Ipv6Addr = "240e:3bd:32a0:1341::1".parse().unwrap();
        assert!(same_prefix(a, b, 64));
        assert!(!same_prefix(a, c, 64));
        assert!(same_prefix(a, c, 56));
        assert!(!on_own_link("192.168.1.5".parse().unwrap()));
    }

    fn make_stats(cwnd: u64, bw: Option<u64>, lost: u64, events: u64, sent_bytes: u64, rtt_ms: u64) -> PathStats {
        let mut s = PathStats::default();
        s.cwnd = cwnd;
        s.bandwidth_estimate = bw;
        s.lost_packets = lost;
        s.congestion_events = events;
        s.sent_bytes = sent_bytes;
        s.rtt = Duration::from_millis(rtt_ms);
        s
    }

    #[test]
    fn path_kind_maps_direct_private_and_public_relays() {
        let ip = TransportAddr::Ip("192.168.1.5:1234".parse().unwrap());
        let pub_relay = TransportAddr::Relay(public_relays()[0].clone());
        let own_relay = TransportAddr::Relay("https://relay.example.com/".parse().unwrap());
        assert_eq!(path_kind(&ip), PathKind::Direct);
        assert_eq!(path_kind(&pub_relay), PathKind::Public);
        assert_eq!(path_kind(&own_relay), PathKind::Relay);
    }

    #[test]
    fn select_path_congestion_prefers_live_selected_and_breaks_ties_last_wins() {
        assert_eq!(select_path_congestion(std::iter::empty()), None);
        assert_eq!(
            select_path_congestion([
                (true, make_stats(0, Some(10_000_000), 1, 2, 500, 10)),
                (false, make_stats(0, Some(20_000_000), 3, 4, 900, 20)),
            ]),
            None
        );

        // Live selected path returns immediately without visiting later entries.
        let visited = std::cell::Cell::new(0usize);
        let items = [
            (false, make_stats(32_000, Some(50_000_000), 1, 2, 9_000, 5)),
            (true, make_stats(16_000, Some(12_000_000), 3, 4, 1_000, 8)),
            (false, make_stats(64_000, Some(99_000_000), 5, 6, 99_000, 2)),
        ];
        let res = select_path_congestion(items.into_iter().inspect(|_| visited.set(visited.get() + 1)));
        assert_eq!(res, Some((16_000, Some(12_000_000), 3, 4)));
        assert_eq!(visited.get(), 2, "must short-circuit once live selected path is found");

        // Dead selected path falls back to max `sent_bytes`; equal `sent_bytes` picks last.
        let res = select_path_congestion([
            (true, make_stats(0, Some(1_000_000), 0, 0, 99_999, 5)),
            (false, make_stats(10_000, Some(8_000_000), 1, 1, 5_000, 20)),
            (false, make_stats(20_000, Some(15_000_000), 2, 3, 5_000, 25)),
            (false, make_stats(30_000, Some(30_000_000), 4, 5, 4_999, 30)),
        ]);
        assert_eq!(res, Some((20_000, Some(15_000_000), 2, 3)));
    }

    #[test]
    fn select_pacing_path_early_returns_and_preserves_fallback_semantics() {
        // Empty path list.
        let empty: [(bool, PathKind, u64); 0] = [];
        assert_eq!(
            select_pacing_path(empty, |p| p.0, |p| p.1, |_| PathStats::default()),
            (None, PathKind::None, 0.0)
        );

        // Live selected path: short-circuits before trailing paths, and never queries kind on non-selected paths.
        let stats_calls = std::cell::Cell::new(0usize);
        let kind_calls = std::cell::Cell::new(0usize);
        let live_sel = [
            (false, PathKind::Relay, make_stats(20_000, Some(5_000_000), 0, 0, 50_000, 40)),
            (true, PathKind::Direct, make_stats(40_000, Some(80_000_000), 0, 0, 1_000, 4)),
            (false, PathKind::Public, make_stats(60_000, Some(90_000_000), 0, 0, 90_000, 100)),
        ];
        let (bw, kind, rtt) = select_pacing_path(
            live_sel,
            |p| p.0,
            |p| {
                kind_calls.set(kind_calls.get() + 1);
                p.1
            },
            |p| {
                stats_calls.set(stats_calls.get() + 1);
                make_stats(p.2.cwnd, p.2.bandwidth_estimate, p.2.lost_packets, p.2.congestion_events, p.2.sent_bytes, p.2.rtt.as_millis() as u64)
            },
        );
        assert_eq!((bw, kind), (Some(80_000_000), PathKind::Direct));
        assert!((rtt - 4.0).abs() < 1e-6);
        assert_eq!(stats_calls.get(), 2, "must not inspect paths after live selected");
        assert_eq!(kind_calls.get(), 1, "must only resolve path_kind for the selected path");

        // Dead selected path (cwnd == 0): keeps selected kind & rtt, takes fallback bw with last-wins tie-break.
        let dead_sel = [
            (true, PathKind::Direct, make_stats(0, Some(1_000_000), 0, 0, 99_999, 7)),
            (false, PathKind::Relay, make_stats(10_000, Some(12_000_000), 0, 0, 4_000, 35)),
            (false, PathKind::Relay, make_stats(12_000, Some(18_000_000), 0, 0, 4_000, 45)),
        ];
        let (bw, kind, rtt) = select_pacing_path(
            dead_sel,
            |p| p.0,
            |p| p.1,
            |p| make_stats(p.2.cwnd, p.2.bandwidth_estimate, p.2.lost_packets, p.2.congestion_events, p.2.sent_bytes, p.2.rtt.as_millis() as u64),
        );
        assert_eq!((bw, kind), (Some(18_000_000), PathKind::Direct));
        assert!((rtt - 7.0).abs() < 1e-6);

        // No selected path: keeps fallback bw, returns (PathKind::None, 0.0).
        let no_sel = [
            (false, PathKind::Relay, make_stats(10_000, Some(9_000_000), 0, 0, 1_000, 50)),
            (false, PathKind::Direct, make_stats(10_000, None, 0, 0, 2_000, 10)),
        ];
        let (bw, kind, rtt) = select_pacing_path(
            no_sel,
            |p| p.0,
            |p| p.1,
            |p| make_stats(p.2.cwnd, p.2.bandwidth_estimate, p.2.lost_packets, p.2.congestion_events, p.2.sent_bytes, p.2.rtt.as_millis() as u64),
        );
        assert_eq!((bw, kind), (None, PathKind::None));
        assert_eq!(rtt, 0.0);
    }
}
