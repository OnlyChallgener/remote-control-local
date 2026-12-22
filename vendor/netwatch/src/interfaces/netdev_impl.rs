//! Conversion from the `netdev` crate into our platform-agnostic types.
//!
//! This module also holds the interface enumeration and home-router lookup
//! shared by all `netdev`-capable platforms (linux, android, bsd, macos,
//! windows).
//!
//! This is the only module that depends on `netdev`. Everything it produces is
//! expressed in terms of the types defined in [`crate::interfaces`].

use std::net::IpAddr;
#[cfg(target_os = "windows")]
use legacy_netdev as gateway_netdev;
#[cfg(not(target_os = "windows"))]
use netdev as gateway_netdev;

#[cfg(target_os = "windows")]
fn snapshot() -> Vec<netdev::Interface> {
    netdev::address_snapshot()
}

#[cfg(not(target_os = "windows"))]
use netdev::get_interfaces as snapshot;

use super::{Interface, IpNet, Ipv6AddrFlags, State};
use crate::ip::{LocalAddresses, is_link_local, is_private, is_private_v6};

const IFF_UP: u32 = 0x1;
const IFF_LOOPBACK: u32 = 0x8;

/// Converts netdev's IPv6 address flags into our mirrored [`Ipv6AddrFlags`].
///
/// This is a free function rather than a `From` impl on purpose: a public
/// `From<netdev::...>` would re-expose the `netdev` type in our public API,
/// which is exactly what the [`Ipv6AddrFlags`] mirror exists to avoid.
fn to_ipv6_addr_flags(flags: netdev::interface::ipv6_addr_flags::Ipv6AddrFlags) -> Ipv6AddrFlags {
    Ipv6AddrFlags {
        deprecated: flags.deprecated,
        temporary: flags.temporary,
        tentative: flags.tentative,
        duplicated: flags.duplicated,
        permanent: flags.permanent,
    }
}

/// Converts a [`netdev::Interface`] into our platform-agnostic [`Interface`].
///
/// Addresses are sorted (IPv4 first, then IPv6, each by address) so that
/// comparisons between successive snapshots are stable.
fn to_interface(iface: netdev::Interface) -> Interface {
    // netdev keeps these three IPv6 arrays parallel, one entry per address.
    // The zip below relies on that; assert it so a netdev change that breaks
    // the invariant surfaces in tests rather than silently dropping addresses.
    debug_assert_eq!(iface.ipv6.len(), iface.ipv6_scope_ids.len());
    debug_assert_eq!(iface.ipv6.len(), iface.ipv6_addr_flags.len());

    let mut v4: Vec<IpNet> = iface.ipv4.iter().copied().map(IpNet::V4).collect();
    let mut v6: Vec<IpNet> = iface
        .ipv6
        .iter()
        .copied()
        .zip(iface.ipv6_scope_ids.iter().copied())
        .zip(iface.ipv6_addr_flags.iter().copied())
        .map(|((net, scope_id), flags)| IpNet::V6 {
            net,
            scope_id,
            flags: to_ipv6_addr_flags(flags),
        })
        .collect();

    // Sort each family by address so successive snapshots compare equal, then
    // concatenate as IPv4-first.
    v4.sort_by_key(IpNet::addr);
    v6.sort_by_key(IpNet::addr);
    let mut addrs = v4;
    addrs.append(&mut v6);

    Interface {
        name: iface.name,
        index: iface.index,
        flags: iface.flags,
        mac_addr: iface.mac_addr.as_ref().map(|a| a.octets()),
        addrs,
    }
}

/// Enumerates the machine's network interfaces and assembles the [`State`].
pub(super) async fn get_state() -> State {
    let raw = snapshot();
    #[cfg(target_os = "windows")]
    let default_route_interface = super::windows::default_route_name(&raw);
    let local_addresses = local_addresses(&raw);

    let mut interfaces = std::collections::HashMap::new();
    let mut have_v6 = false;
    let mut have_v4 = false;

    for raw in raw {
        let iface = to_interface(raw);
        if iface.is_up() {
            for pfx in iface.addrs() {
                let addr = pfx.addr();
                if addr.is_loopback() {
                    continue;
                }
                have_v6 |= is_usable_v6(&addr);
                have_v4 |= is_usable_v4(&addr);
            }
        }
        interfaces.insert(iface.name().to_string(), iface);
    }

    #[cfg(not(target_os = "windows"))]
    let default_route_interface = super::default_route_interface().await;

    State {
        interfaces,
        local_addresses,
        have_v4,
        have_v6,
        is_expensive: false,
        default_route_interface,
        last_unsuspend: None,
    }
}

/// The shared home-router lookup for linux, android and windows.
///
/// BSD platforms do not use this as `netdev` cannot yet determine their default
/// gateway, so they provide their own implementation.
#[cfg(any(target_os = "linux", target_os = "android", target_os = "windows"))]
pub(super) fn home_router() -> Option<super::HomeRouter> {
    let gateway = gateway_netdev::get_default_gateway().ok()?;
    let gateway = gateway
        .ipv4
        .iter()
        .copied()
        .map(IpAddr::V4)
        .chain(gateway.ipv6.iter().copied().map(IpAddr::V6))
        .next()?;

    Some(super::HomeRouter {
        gateway,
        my_ip: local_ip(),
    })
}

/// Reports whether `ip` is a usable IPv4 address which should have Internet connectivity.
///
/// Globally routable and private IPv4 addresses are always usable, and link-local
/// 169.254.x.x addresses are in some environments.
fn is_usable_v4(ip: &IpAddr) -> bool {
    if !ip.is_ipv4() || ip.is_loopback() {
        return false;
    }

    true
}

/// Reports whether `ip` is a usable IPv6 address which should have Internet connectivity.
///
/// Globally routable IPv6 addresses are always usable, and Unique Local Addresses
/// (fc00::/7) are in some environments used with address translation.
///
/// We consider all 2000::/3 addresses to be routable, which is the interpretation of
/// <https://www.iana.org/assignments/ipv6-unicast-address-assignments/ipv6-unicast-address-assignments.xhtml>
/// as well.  However this probably includes some addresses which should not be routed,
/// e.g. documentation addresses.  See also
/// <https://doc.rust-lang.org/std/net/struct.Ipv6Addr.html#method.is_global> for an
/// alternative implementation which is both stricter and laxer in some regards.
fn is_usable_v6(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V6(ip) => {
            // V6 Global1 2000::/3
            let mask: u16 = 0b1110_0000_0000_0000;
            let base: u16 = 0x2000;
            let segment1 = ip.segments()[0];
            if (base & mask) == (segment1 & mask) {
                return true;
            }

            is_private_v6(ip)
        }
        IpAddr::V4(_) => false,
    }
}

/// The local IP address of this machine, as reported by `netdev`.
pub(super) fn local_ip() -> Option<IpAddr> {
    gateway_netdev::net::ip::get_local_ipaddr()
}

const fn is_up(interface: &netdev::Interface) -> bool {
    interface.flags & IFF_UP != 0
}

const fn is_loopback(interface: &netdev::Interface) -> bool {
    interface.flags & IFF_LOOPBACK != 0
}

const fn is_fake_ip_v4(ip: std::net::Ipv4Addr) -> bool {
    matches!(ip.octets(), [198, 18..=19, ..])
}

/// Whether an interface is a proxy/VPN TUN adapter (excluding virtual LAN overlays
/// such as Tailscale / EasyTier / ZeroTier that can reach peers directly).
fn is_proxy_tun_interface(iface: &netdev::Interface) -> bool {
    let label_lower = format!(
        "{} {} {}",
        iface.name,
        iface.friendly_name.as_deref().unwrap_or(""),
        iface.description.as_deref().unwrap_or("")
    )
    .to_ascii_lowercase();

    const VIRTUAL_LANS: [&str; 7] = [
        "tailscale",
        "easytier",
        "zerotier",
        "radmin",
        "hamachi",
        "nebula",
        "headscale",
    ];
    // A branded overlay may use an OS tunnel type. A bare "et_" prefix on
    // an otherwise unknown tunnel is not enough to identify a virtual LAN.
    let is_easytier_if = label_lower.contains("wintun")
        && [Some(iface.name.as_str()), iface.friendly_name.as_deref()].into_iter().flatten()
            .any(|s| s.to_ascii_lowercase().strip_prefix("et_").is_some_and(|id| {
                (6..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
            }));
    if is_easytier_if || VIRTUAL_LANS.iter().any(|k| label_lower.contains(k)) {
        return false;
    }

    if iface.ipv4.iter().any(|n| is_fake_ip_v4(n.addr())) {
        return true;
    }

    const TUN_SUBSTRS: [&str; 38] = [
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
        "uu加速器",
        "biubiu",
    ];
    if TUN_SUBSTRS.iter().any(|k| label_lower.contains(k)) {
        return true;
    }
    // Preserve the OS classification even if a driver has a localized or
    // generic label. VM guest Ethernet (e.g. Hyper-V, VMware, VirtIO) is
    // Ethernet and is not excluded just because it is virtual hardware.
    if matches!(iface.if_type, netdev::interface::types::InterfaceType::Tunnel
        | netdev::interface::types::InterfaceType::ProprietaryVirtual) {
        return true;
    }
    label_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| {
            matches!(tok, "tun" | "utun" | "meta" | "warp" | "mihomo" | "clash")
                || tok
                    .strip_prefix("utun")
                    .or_else(|| tok.strip_prefix("tun"))
                    .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// Builds the machine's [`LocalAddresses`] from a raw `netdev` interface list.
///
/// Retain IPv6 ULAs alongside other addresses for LAN/VPN peers.
/// IPv4 link-local is a fallback for environments using it with NAT.
fn local_addresses(ifaces: &[netdev::Interface]) -> LocalAddresses {
    let mut loopback = Vec::new();
    let mut regular4 = Vec::new();
    let mut regular6 = Vec::new();
    let mut linklocal4 = Vec::new();
    let mut ula6 = Vec::new();

    for iface in ifaces {
        if !is_up(iface) || is_proxy_tun_interface(iface) {
            // Skip down interfaces and proxy/VPN TUN adapters
            continue;
        }
        let ifc_is_loopback = is_loopback(iface);
        let addrs = iface
            .ipv4
            .iter()
            .map(|a| IpAddr::V4(a.addr()))
            // A DAD-only change must also change LocalAddresses: Interface equality
            // ignores prefixes and would otherwise suppress the monitor update.
            .chain(
                iface.ipv6.iter().zip(&iface.ipv6_addr_flags)
                    .filter(|(_, flags)| !flags.duplicated)
                    .map(|(a, _)| IpAddr::V6(a.addr())),
            );

        for ip in addrs {
            let ip = ip.to_canonical();

            if matches!(ip, IpAddr::V4(v4) if is_fake_ip_v4(v4)) {
                continue;
            }

            if ip.is_loopback() || ifc_is_loopback {
                loopback.push(ip);
            } else if is_link_local(ip) {
                if ip.is_ipv4() {
                    linklocal4.push(ip);
                }

                // We know of no cases where the IPv6 fe80:: addresses
                // are used to provide WAN connectivity. It is also very
                // common for users to have no IPv6 WAN connectivity,
                // but their OS supports IPv6 so they have an fe80::
                // address. We don't want to report all of those
                // IPv6 LL to Control.
            } else if ip.is_ipv6() && is_private(&ip) {
                // Google Cloud Run uses NAT with IPv6 Unique
                // Local Addresses to provide IPv6 connectivity.
                ula6.push(ip);
            } else if ip.is_ipv4() {
                regular4.push(ip);
            } else {
                regular6.push(ip);
            }
        }
    }

    if regular4.is_empty() && regular6.is_empty() {
        // if we have no usable IP addresses then be willing to accept
        // addresses we otherwise wouldn't, like:
        //   + 169.254.x.x (AWS Lambda uses NAT with these)
        regular4 = linklocal4;
    }
    regular6.extend(ula6);
    let mut regular = regular4;
    regular.extend(regular6);

    regular.sort();
    loopback.sort();

    LocalAddresses { loopback, regular }
}

impl LocalAddresses {
    /// Returns the machine's IP addresses.
    ///
    /// Includes IPv6 unique-local addresses even on dual-stack networks.
    /// IPv4 link-local addresses are only a fallback.
    pub fn new() -> Self {
        local_addresses(&snapshot())
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv6Addr;

    use super::*;

    #[test]
    fn test_local_addresses() {
        let addrs = LocalAddresses::new();
        dbg!(&addrs);
        assert!(!addrs.loopback.is_empty());
        assert!(!addrs.regular.is_empty());
    }

    #[test]
    fn dual_stack_retains_ula() {
        let mut iface = netdev::Interface::dummy();
        iface.flags = IFF_UP;
        iface.ipv4 = vec!["192.168.1.2/24".parse().unwrap()];
        iface.ipv6 = vec!["fd00::2/64".parse().unwrap(), "fe80::2/64".parse().unwrap()];
        iface.ipv6_addr_flags = vec![Default::default(); iface.ipv6.len()];
        let ips = local_addresses(&[iface]).regular;
        assert_eq!(ips, ["192.168.1.2", "fd00::2"].map(|ip| ip.parse::<IpAddr>().unwrap()));
    }

    #[test]
    fn dad_failure_changes_local_addresses_without_removing_the_prefix() {
        let mut iface = netdev::Interface::dummy();
        iface.flags = IFF_UP;
        iface.ipv6 = vec!["2001:db8::1/64".parse().unwrap(), "fd00::2/64".parse().unwrap()];
        iface.ipv6_addr_flags = vec![Default::default(); 2];
        iface.ipv6_addr_flags[1].temporary = true;
        let before = local_addresses(std::slice::from_ref(&iface));
        assert_eq!(before.regular.len(), 2);
        iface.ipv6_addr_flags[0].duplicated = true;
        let after = local_addresses(std::slice::from_ref(&iface));
        assert_eq!(after.regular, ["fd00::2".parse::<IpAddr>().unwrap()]);
        iface.ipv6_addr_flags[0].duplicated = false;
        assert_eq!(local_addresses(&[iface]), before);
    }

    #[test]
    fn test_is_usable_v6() {
        let loopback = Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 0x1);
        assert!(!is_usable_v6(&loopback.into()));

        let link_local = Ipv6Addr::new(0xfe80, 0, 0, 0, 0xcbc9, 0x6aff, 0x5b07, 0x4a9e);
        assert!(!is_usable_v6(&link_local.into()));

        let relay_use1 = Ipv6Addr::new(0x2a01, 0x4ff, 0xf0, 0xc4a1, 0, 0, 0, 0x1);
        assert!(is_usable_v6(&relay_use1.into()));

        let random_2603 = Ipv6Addr::new(0x2603, 0x3ff, 0xf1, 0xc3aa, 0x1, 0x2, 0x3, 0x1);
        assert!(is_usable_v6(&random_2603.into()));
    }

    #[test]
    fn unrecognized_tunnel_types_stay_out_but_guest_ethernet_is_allowed() {
        use netdev::interface::types::InterfaceType::{Ethernet, ProprietaryVirtual, Tunnel};
        let mut i = netdev::Interface::dummy();
        i.name = "{12345678-1234-1234-1234-1234567890AB}".into();
        i.flags = IFF_UP;
        i.ipv4 = vec!["192.168.42.2/24".parse().unwrap()];
        for kind in [Tunnel, ProprietaryVirtual] {
            i.if_type = kind;
            i.friendly_name = Some("Unrecognized".into());
            assert!(local_addresses(std::slice::from_ref(&i)).regular.is_empty());
            i.friendly_name = Some("et_office".into());
            assert!(local_addresses(std::slice::from_ref(&i)).regular.is_empty());
        }
        i.if_type = Ethernet;
        i.description = Some("Microsoft Hyper-V Network Adapter".into());
        assert_eq!(local_addresses(&[i]).regular, ["192.168.42.2".parse::<IpAddr>().unwrap()]);
    }

    #[test]
    fn filters_proxy_tun_and_fake_ip_but_keeps_virtual_lan() {
        let mut phys = netdev::Interface::dummy();
        phys.name = "eth0".into();
        phys.flags = IFF_UP;
        phys.ipv4 = vec!["192.168.1.10/24".parse().unwrap()];

        let mut clash = netdev::Interface::dummy();
        clash.name = "Meta".into();
        clash.description = Some("Wintun Userspace Tunnel".into());
        clash.if_type = netdev::interface::types::InterfaceType::ProprietaryVirtual;
        clash.flags = IFF_UP;
        clash.ipv4 = vec!["198.18.0.1/16".parse().unwrap()];

        let mut utun = netdev::Interface::dummy();
        utun.name = "utun4".into();
        utun.if_type = netdev::interface::types::InterfaceType::Tunnel;
        utun.flags = IFF_UP;
        utun.ipv4 = vec!["10.255.0.1/24".parse().unwrap()];

        let mut easytier = netdev::Interface::dummy();
        easytier.name = "et0".into();
        easytier.friendly_name = Some("EasyTier".into());
        easytier.if_type = netdev::interface::types::InterfaceType::Tunnel;
        easytier.flags = IFF_UP;
        easytier.ipv4 = vec!["10.126.126.2/24".parse().unwrap()];

        // Windows EasyTier Wintun adapter: name is a GUID, description is Wintun,
        // friendly_name starts with `et_` (no "easytier" substring).
        let mut win_easytier = netdev::Interface::dummy();
        win_easytier.name = "{12345678-1234-1234-1234-1234567890AB}".into();
        win_easytier.friendly_name = Some("et_1a2b3c4d".into());
        win_easytier.description = Some("Wintun Userspace Tunnel".into());
        win_easytier.if_type = netdev::interface::types::InterfaceType::ProprietaryVirtual;
        win_easytier.flags = IFF_UP;
        win_easytier.ipv4 = vec!["10.126.126.3/24".parse().unwrap()];

        let ips = local_addresses(&[phys, clash, utun, easytier, win_easytier]).regular;
        assert_eq!(
            ips,
            ["10.126.126.2", "10.126.126.3", "192.168.1.10"]
                .map(|ip| ip.parse::<IpAddr>().unwrap())
        );
    }
}
