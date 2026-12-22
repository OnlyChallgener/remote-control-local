use super::DefaultRouteDetails;
pub(super) use super::netdev_impl::{get_state, home_router};
use windows::Win32::{
    Foundation::NO_ERROR,
    NetworkManagement::IpHelper::{
        FreeMibTable, GetIpForwardTable2, GetIpInterfaceEntry, MIB_IPFORWARD_TABLE2, MIB_IPINTERFACE_ROW,
    },
    Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC},
};

// Passive routing metadata, not a packet to a sample Internet destination. Keep
// the historical IPv4 preference, but support IPv6-only hosts. The system
// combines the route's metric with the interface metric; index breaks ties
// deterministically so equivalent routes do not generate spurious change events.
fn rank(ipv6: bool, route_metric: u32, interface_metric: u32, index: u32) -> (bool, u64, u32) {
    (ipv6, u64::from(route_metric) + u64::from(interface_metric), index)
}

struct RouteTable(*mut MIB_IPFORWARD_TABLE2);
impl Drop for RouteTable {
    fn drop(&mut self) {
        // SAFETY: allocation returned by a successful GetIpForwardTable2.
        unsafe { FreeMibTable(self.0.cast()) }
    }
}

pub(super) fn default_route_name(ifaces: &[netdev::Interface]) -> Option<String> {
    let mut ptr = std::ptr::null_mut();
    // SAFETY: valid output pointer. The system owns the result until FreeMibTable.
    if unsafe { GetIpForwardTable2(AF_UNSPEC, &mut ptr) } != NO_ERROR || ptr.is_null() {
        return None;
    }
    let table = RouteTable(ptr);
    // SAFETY: Table is the trailing variable-length array of NumEntries rows;
    // raw field projection avoids constructing a reference to a padded first row.
    let rows = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*table.0).Table).cast(),
            (*table.0).NumEntries as usize,
        )
    };
    rows.iter()
        .filter_map(|row: &windows::Win32::NetworkManagement::IpHelper::MIB_IPFORWARD_ROW2| {
            if row.DestinationPrefix.PrefixLength != 0 || row.Loopback || row.ValidLifetime == 0 {
                return None;
            }
            // SAFETY: SOCKADDR_INET stores the family in every union variant.
            let family = unsafe { row.DestinationPrefix.Prefix.si_family };
            if family != AF_INET && family != AF_INET6 {
                return None;
            }
            let iface = ifaces.iter().find(|i| i.index == row.InterfaceIndex && i.is_up())?;
            let mut ip_iface = MIB_IPINTERFACE_ROW {
                Family: family,
                InterfaceLuid: row.InterfaceLuid,
                ..Default::default()
            };
            // SAFETY: row is initialized with the family and interface LUID required by IP Helper.
            if unsafe { GetIpInterfaceEntry(&mut ip_iface) } != NO_ERROR
                || ip_iface.DisableDefaultRoutes
            {
                return None;
            }
            Some((rank(family == AF_INET6, row.Metric, ip_iface.Metric, row.InterfaceIndex), &iface.name))
        })
        .min_by_key(|(key, _)| *key)
        .map(|(_, name)| name.clone())
}

pub async fn default_route() -> Option<DefaultRouteDetails> {
    default_route_name(&netdev::address_snapshot())
        .map(|interface_name| DefaultRouteDetails { interface_name })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_route_uses_interface_metric_and_stable_ties() {
        assert!(rank(false, 10, 5, 7) < rank(false, 1, 100, 3));
        assert!(rank(false, 10, 5, 3) < rank(false, 10, 5, 7));
        assert!(rank(false, u32::MAX, u32::MAX, 7) < rank(true, 1, 1, 3));
    }

    #[tokio::test]
    async fn monitor_snapshot_routes_refer_to_real_interfaces() {
        let state = get_state().await;
        if let Some(name) = state.default_route_interface {
            assert!(state.interfaces.contains_key(&name));
        }
    }
}
