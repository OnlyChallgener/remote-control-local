//! LAN discovery. A computer answers queries on UDP port `PORT` with its
//! device id, name and iroh port; nothing secret. The lobby broadcasts a
//! query on every IPv4 network every few seconds and collects the answers.
//! The query comes from the asker (not the host announcing itself) because
//! Windows Firewall lets unicast answers to one's own broadcast back in, so
//! only the answering side needs an inbound rule, which it needs for direct
//! connections anyway. A query carries the asker's device id, so a computer
//! whose window is closed (service mode) can answer only devices it lists.

use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::Result;
use iroh::{Endpoint, EndpointId};
use rc_net::discovery as proto_disc;
use rc_proto::proto;

use crate::log;

pub use rc_net::discovery::{Found, PORT};

/// Detects whether this Windows PC is a laptop or desktop using native Win32
/// power platform role (`PowerDeterminePlatformRoleEx`) with a battery fallback.
/// Cached for the lifetime of the process (zero WMI, zero admin rights).
pub fn local_device_form() -> u8 {
    static FORM: OnceLock<u8> = OnceLock::new();
    #[cfg(windows)]
    return *FORM.get_or_init(detect_windows_form);
    #[cfg(target_os = "linux")]
    return *FORM.get_or_init(|| proto::FORM_UNKNOWN);
    #[cfg(target_os = "macos")]
    *FORM.get_or_init(|| if crate::macsys::has_battery() { proto::FORM_LAPTOP } else { proto::FORM_DESKTOP })
}

#[cfg(windows)]
fn detect_windows_form() -> u8 {
    use windows::Win32::System::Power::{
        GetSystemPowerStatus, POWER_PLATFORM_ROLE_V2, PlatformRoleAppliancePC, PlatformRoleDesktop,
        PlatformRoleEnterpriseServer, PlatformRoleMobile, PlatformRoleSOHOServer, PlatformRoleSlate,
        PlatformRoleWorkstation, PowerDeterminePlatformRoleEx, SYSTEM_POWER_STATUS,
    };
    let role = unsafe { PowerDeterminePlatformRoleEx(POWER_PLATFORM_ROLE_V2) };
    if role == PlatformRoleMobile || role == PlatformRoleSlate {
        return proto::FORM_LAPTOP;
    }
    if role == PlatformRoleDesktop
        || role == PlatformRoleWorkstation
        || role == PlatformRoleEnterpriseServer
        || role == PlatformRoleSOHOServer
        || role == PlatformRoleAppliancePC
    {
        return proto::FORM_DESKTOP;
    }
    let mut ps = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut ps) }.is_ok()
        && ps.BatteryFlag != 128
        && ps.BatteryFlag != 255
    {
        return proto::FORM_LAPTOP;
    }
    proto::FORM_DESKTOP
}

/// Decides per asker whether to answer, and with which name.
pub type Answerer = Arc<dyn Fn(Option<EndpointId>) -> Option<String> + Send + Sync>;

/// Answers queries until the endpoint closes. Logs and gives up if the port
/// is taken (another remote-control on this computer answers already).
pub fn respond(ep: Endpoint, answer: Answerer) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let form = local_device_form();
        log!("answering LAN discovery on UDP port {PORT}");
        if let Err(e) = proto_disc::respond_until_closed(ep, move |asker| {
            answer(asker).map(|name| (name, form))
        })
        .await
        {
            log!("LAN discovery off: UDP port {PORT}: {e}");
        }
    })
}

/// Whether an adapter label looks like a local host-only / VM virtual switch
/// (WSL, Hyper-V, VMware, VirtualBox, Docker) that should never shadow a
/// physical LAN reply from the same peer.
pub(crate) fn is_virtual_adapter_label(label: &str) -> bool {
    let lower = label.to_lowercase();
    let name = lower.split_whitespace().next().unwrap_or_default();
    ["vethernet", "wsl", "hyper-v", "vmware", "virtualbox", "docker"]
        .iter().any(|k| lower.contains(k))
        || ["veth", "virbr", "vmnet", "vboxnet", "br-", "lxcbr", "podman"]
            .iter().any(|prefix| name.starts_with(prefix))
        || name.strip_prefix("bridge").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Guest Ethernet and externally bridged vEthernet can be the VM's only real
/// uplink. Only Windows VM Ethernet labels with a routed gateway may override
/// the conservative local-bridge filter. A VPN, host-only net, or container
/// bridge must not masquerade as a directly connected physical LAN.
pub(crate) fn is_gateway_vm_ethernet_label(label: &str) -> bool {
    let l = label.to_ascii_lowercase();
    let local_only = ["host-only", "host only", "vmnet", "vboxnet", "wsl", "docker",
        "default switch", "internal switch", "private switch"];
    !local_only.iter().any(|s| l.contains(s))
        && ["hyper-v", "vethernet", "vmware", "virtualbox"].iter().any(|s| l.contains(s))
}

pub(crate) fn local_only_bridge(label: &str, has_gateway: bool) -> bool {
    is_virtual_adapter_label(label)
        && !(cfg!(windows) && has_gateway && is_gateway_vm_ethernet_label(label))
}

/// Keep address families separate: an IPv6 gateway does not imply IPv4 egress.
pub(crate) fn gateway_families(i: &netdev::Interface) -> [bool; 2] {
    i.gateway.as_ref().map_or([false; 2], |g| [
        g.ipv4.iter().any(|a| !a.is_unspecified() && !a.is_loopback()),
        g.ipv6.iter().any(|a| !a.is_unspecified() && !a.is_loopback()),
    ])
}

/// Known virtual LAN / overlay VPN brands (ZeroTier, Tailscale, EasyTier, etc.).
pub(crate) fn virtual_lan_brand(label_lower: &str) -> Option<&'static str> {
    const BRANDS: [(&str, &str); 7] = [
        ("tailscale", "Tailscale"),
        ("easytier", "EasyTier"),
        ("zerotier", "ZeroTier"),
        ("radmin", "Radmin VPN"),
        ("hamachi", "Hamachi"),
        ("nebula", "Nebula"),
        ("headscale", "Headscale"),
    ];
    BRANDS
        .iter()
        .find(|(k, _)| label_lower.contains(k))
        .map(|(_, name)| *name)
}

/// Whether an adapter looks like a TUN/VPN/proxy tunnel interface.
pub(crate) fn is_tun_adapter_with_tunnel(label_lower: &str, is_tunnel_type: bool) -> bool {
    const SUBSTRS: [&str; 36] = [
        "wintun",
        "clash",
        "mihomo",
        "sing-box",
        "singbox",
        "v2ray",
        "xray",
        "nekoray",
        "flclash",
        "clash verge",
        "clash-verge",
        "shadowsocks",
        "wireguard",
        "openvpn",
        "tap-windows",
        "nordlynx",
        "mullvad",
        "cloudflare warp",
        "letsvpn",
        "sangfor",
        "easyconnect",
        "atrust",
        "anyconnect",
        "globalprotect",
        "fortinet",
        "fortissl",
        "softether",
        "hillstone",
        "sslvpn",
        "pulse secure",
        "ivanti",
        "netextender",
        "sonicwall",
        "uu accelerator",
        "netease uu",
        "leigod",
    ];
    if SUBSTRS.iter().any(|k| label_lower.contains(k))
        || label_lower.contains("uu加速器")
        || label_lower.contains("biubiu")
    {
        return true;
    }
    let has_token = label_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| matches!(tok, "tun" | "utun" | "meta" | "warp" | "mihomo" | "clash"));
    has_token || is_tunnel_type
}

#[cfg(feature = "desktop")]
pub(crate) fn is_tun_adapter(label_lower: &str, if_type: netdev::interface::types::InterfaceType) -> bool {
    use netdev::interface::types::InterfaceType;
    is_tun_adapter_with_tunnel(
        label_lower,
        matches!(if_type, InterfaceType::Tunnel | InterfaceType::ProprietaryVirtual),
    )
}

/// Whether an adapter is a virtual LAN overlay (ZeroTier/Tailscale/EasyTier/...)
/// or a TUN/VPN tunnel interface. Unlike local VM bridges, these may still reach
/// remote peers, so they are deprioritized below physical LAN rather than dropped.
pub(crate) fn is_overlay_or_tun_with_tunnel(label: &str, is_tunnel_type: bool) -> bool {
    let lower = label.to_lowercase();
    virtual_lan_brand(&lower).is_some() || is_tun_adapter_with_tunnel(&lower, is_tunnel_type)
}

pub(crate) fn is_overlay_or_tun_adapter(label: &str, if_type: netdev::interface::types::InterfaceType) -> bool {
    use netdev::interface::types::InterfaceType;
    is_overlay_or_tun_with_tunnel(
        label,
        matches!(if_type, InterfaceType::Tunnel | InterfaceType::ProprietaryVirtual),
    )
}

pub(crate) fn format_interface_label(name: &str, friendly: Option<&str>, desc: Option<&str>) -> String {
    format!("{name} {} {}", friendly.unwrap_or(""), desc.unwrap_or(""))
}

pub(crate) fn interface_label(i: &netdev::Interface) -> String {
    format_interface_label(&i.name, i.friendly_name.as_deref(), i.description.as_deref())
}

pub(crate) fn interface_rank(label: &str, if_type: netdev::interface::types::InterfaceType, has_gateway: bool) -> u8 {
    if local_only_bridge(label, has_gateway) || is_overlay_or_tun_adapter(label, if_type) {
        2
    } else if has_gateway {
        0
    } else {
        1
    }
}

pub(crate) fn usable_ipv4(addr: Ipv4Addr) -> bool {
    !addr.is_loopback() && !addr.is_link_local() && !matches!(addr.octets(), [198, 18..=19, ..])
}

    #[cfg(test)]
    #[test]
    fn local_bridges_and_fake_ip_ranges_do_not_fill_connection_codes() {
        for label in ["vethffab", "virbr0", "br-2ed1", "VMnet8", "vboxnet0", "bridge100"] {
            assert!(is_virtual_adapter_label(label), "{label}");
        }
        for label in ["wlan0", "utun2", "tailscale0", "ZeroTier One", "Ethernet Wireless Bridge"] {
            assert!(!is_virtual_adapter_label(label), "{label}");
        }
        for ip in ["198.18.0.1", "198.19.255.254", "169.254.2.4", "127.0.0.1"] {
            assert!(!usable_ipv4(ip.parse().unwrap()), "{ip}");
        }
        assert!(usable_ipv4("198.20.0.1".parse().unwrap()));
        assert!(usable_ipv4("100.64.1.3".parse().unwrap()));
    }

    #[cfg(test)]
    #[test]
    fn physical_adapters_outrank_virtual_lan_and_tun_even_with_gateway() {
        use netdev::interface::types::InterfaceType;
        assert_eq!(interface_rank("eth0 Ethernet", InterfaceType::Ethernet, true), 0);
        assert_eq!(interface_rank("eth1 Direct Link", InterfaceType::Ethernet, false), 1);
        assert_eq!(interface_rank("ZeroTier One [abcd]", InterfaceType::Ethernet, true), 2);
        assert_eq!(interface_rank("Tailscale Tunnel", InterfaceType::Tunnel, true), 2);
        assert_eq!(interface_rank("EasyTier", InterfaceType::Ethernet, false), 2);
        assert_eq!(interface_rank("Mihomo Meta", InterfaceType::Tunnel, true), 2);
    }

#[cfg(all(test, windows))]
#[test]
fn windows_vm_gateway_is_a_lan_uplink_but_host_only_and_tunnels_are_not() {
    use netdev::interface::types::InterfaceType::{Ethernet, Tunnel};
    for label in ["Ethernet Microsoft Hyper-V Network Adapter", "Ethernet VMware VMXNET3 Ethernet Adapter",
                  "vEthernet (External)", "Ethernet VirtualBox Ethernet Adapter"] {
        assert!(!local_only_bridge(label, true), "{label}");
        assert!(local_only_bridge(label, false), "{label}");
        assert_eq!(interface_rank(label, Ethernet, true), 0, "{label}");
    }
    for label in ["VMware Network Adapter VMnet8", "VirtualBox Host-Only Ethernet Adapter",
                  "vEthernet (WSL)", "vEthernet (Default Switch)", "docker0", "virbr0"] {
        assert!(local_only_bridge(label, true), "{label}");
        assert_eq!(interface_rank(label, Ethernet, true), 2, "{label}");
    }
    assert_eq!(interface_rank("Tailscale Tunnel", Tunnel, true), 2);
    assert_eq!(interface_rank("Ethernet Red Hat VirtIO Ethernet Adapter", Ethernet, true), 0);
}

/// This computer's IPv4 networks: `(own address, broadcast address, priority rank)`.
/// Lower rank wins when the same peer answers on multiple interfaces:
/// `0` = physical with default gateway, `1` = other non-virtual, `2` = virtual/VM.
fn networks() -> Vec<(Ipv4Addr, Ipv4Addr, u8)> {
    let mut v = Vec::new();
    for i in netdev::get_interfaces() {
        if !i.is_up() || i.is_loopback() {
            continue;
        }
        let label = interface_label(&i);
        let rank = interface_rank(&label, i.if_type, gateway_families(&i)[0]);
        for n in &i.ipv4 {
            if n.prefix_len() < 32 && usable_ipv4(n.addr()) {
                v.push((n.addr(), n.broadcast(), rank));
            }
        }
    }
    v.sort_by_key(|&(_, _, rank)| rank);
    v
}

/// Broadcasts one query on every network and collects answers for `wait`.
/// Answers from this computer are left out.
pub async fn scan(wait: Duration, me: &EndpointId) -> Result<Vec<Found>> {
    let nets = networks();
    proto_disc::scan_ranked_ifaces(wait, me, &nets, &[]).await
}

/// Query only distinct, already saved private IPv4 addresses (including routed
/// CGNAT overlays such as Tailscale); never expand an address into a subnet.
pub(crate) fn saved_query_ips(saved: &[SocketAddr]) -> Vec<Ipv4Addr> {
    let mut ips = Vec::new();
    for addr in saved {
        let SocketAddr::V4(addr) = addr else { continue };
        let ip = *addr.ip();
        if addr.port() != 0 && (ip.is_private() || matches!(ip.octets(), [100, 64..=127, _, _]))
            && !ips.contains(&ip)
        {
            ips.push(ip);
            if ips.len() == 4 { break; }
        }
    }
    ips
}

fn changed_port_answer(
    packet: &[u8], from: SocketAddr, asked: &[Ipv4Addr], peer: &EndpointId, tried: &[SocketAddr],
) -> Option<SocketAddr> {
    let SocketAddr::V4(src) = from else { return None };
    if src.port() != PORT || !asked.contains(src.ip()) { return None; }
    let found = proto_disc::parse_answer(packet, from)?;
    (found.id == *peer && found.addr.port() != 0 && !tried.contains(&found.addr)).then_some(found.addr)
}

/// Do not use the lobby scan: it always broadcasts. The reply is a candidate
/// port for the expected peer's authenticated meet dial, never a presence event.
pub(crate) async fn saved_port_hint(
    me: &EndpointId, peer: &EndpointId, ips: &[Ipv4Addr], tried: &[SocketAddr],
) -> Option<SocketAddr> {
    tokio::time::timeout(Duration::from_millis(500), async {
        let socket = tokio::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok()?;
        let query = proto_disc::query_packet(me);
        let mut asked = Vec::new();
        for &ip in ips.iter().take(4) {
            if socket.send_to(&query, (ip, PORT)).await.is_ok() { asked.push(ip); }
        }
        if asked.is_empty() { return None; }
        let mut buf = [0; 512];
        for _ in 0..16 {
            match socket.recv_from(&mut buf).await {
                Ok((n, from)) => {
                    if let Some(addr) = changed_port_answer(&buf[..n], from, &asked, peer, tried) {
                        return Some(addr);
                    }
                }
                // One unreachable target must not hide another target's answer on Windows.
                Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionRefused) => {}
                Err(_) => break,
            }
        }
        None
    }).await.ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_refresh_queries_only_distinct_saved_private_v4() {
        let addrs: Vec<SocketAddr> = ["100.63.255.255:1", "100.64.0.1:0", "100.64.0.2:1",
            "100.64.0.2:2", "100.127.255.254:3", "100.128.0.1:3", "127.0.0.1:4",
            "169.254.0.1:1", "8.8.8.8:5", "[fd00::1]:6", "192.168.1.2:7",
            "172.16.2.1:8", "10.0.0.1:9"].map(|s| s.parse().unwrap()).into();
        assert_eq!(saved_query_ips(&addrs), ["100.64.0.2", "100.127.255.254", "192.168.1.2",
            "172.16.2.1"].map(|s| s.parse::<Ipv4Addr>().unwrap()));
    }

    #[test]
    fn saved_refresh_accepts_only_a_changed_port_for_the_queried_peer() {
        let peer = iroh::SecretKey::from_bytes(&[21; 32]).public();
        let other = iroh::SecretKey::from_bytes(&[22; 32]).public();
        let ip = Ipv4Addr::new(100, 80, 1, 4);
        let from = SocketAddr::from((ip, PORT));
        let old = SocketAddr::from((ip, 61505));
        let answer = |id, port| proto_disc::answer_packet(id, port, "", proto::FORM_UNKNOWN);
        let parse = |p: &[u8], src| changed_port_answer(p, src, &[ip], &peer, &[old]);
        let fresh = answer(&peer, 57872);
        assert_eq!(parse(&fresh, from), Some(SocketAddr::from((ip, 57872))));
        assert_eq!(parse(&answer(&peer, old.port()), from), None);
        assert_eq!(parse(&answer(&peer, 0), from), None);
        assert_eq!(parse(&answer(&other, 57872), from), None);
        assert_eq!(parse(&fresh, SocketAddr::from((ip, PORT - 1))), None);
        assert_eq!(parse(&fresh, SocketAddr::from((Ipv4Addr::new(100, 80, 1, 5), PORT))), None);
    }

    #[test]
    fn packets_round_trip() {
        let id = iroh::SecretKey::from_bytes(&[3; 32]).public();
        let from: SocketAddr = "192.168.0.5:47821".parse().unwrap();
        let p = proto_disc::answer_packet(&id, 50123, "笔记本", proto::FORM_LAPTOP);
        let f = proto_disc::parse_answer(&p, from).unwrap();
        assert_eq!(f, Found { id, name: "笔记本".into(), addr: "192.168.0.5:50123".parse().unwrap(), form: proto::FORM_LAPTOP });
        let legacy = proto_disc::answer_packet(&id, 50123, "笔记本", proto::FORM_UNKNOWN);
        assert_eq!(proto_disc::parse_answer(&legacy, from).unwrap().form, proto::FORM_UNKNOWN);
        assert!(proto_disc::parse_answer(&p[..20], from).is_none());
        let q = proto_disc::query_packet(&id);
        assert!(proto_disc::parse_answer(&q, from).is_none());
        assert_eq!(proto_disc::parse_query(&q), Some(Some(id)));
        // A query from phase 1, without the asker.
        assert_eq!(proto_disc::parse_query(&q[..5]), Some(None));
        assert_eq!(proto_disc::parse_query(&p), None);
    }
}
