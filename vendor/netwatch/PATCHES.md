# Windows interface snapshots (#32)

Source: netwatch 0.19.3 (net-tools 0030e57fc70981895bb86212ff0f059cc41c8a4e).
The Windows monitor needs interface addresses, not gateway MAC addresses. Use the
already vendored netdev 0.46.3 address-only enumerator. Do not take the full
0.46 gateway path; explicit port mapping retains its original Windows netdev 0.45
implementation. Neither setting a Windows route nor sending ARP packets is
necessary to read the Windows routing table. Look up default-route indices in
the same adapter snapshot; ignore interfaces with `DisableDefaultRoutes` set.
Return None when there is no usable default route. Routing-change notifications
and the iroh dial policy remain unchanged.

The Windows viewer's IPv6 on-link check also uses the address-only snapshot.
Discovery, connection codes and Doctor still need gateway metadata and do not use it.

## Local addresses and socket lifetime

Keep IPv6 ULAs alongside regular IPv4/IPv6 addresses for LAN and VPN peers.
Omit IPv6 addresses that failed duplicate address detection from LocalAddresses.
This also makes a DAD-only state change visible to the network monitor even
when the interface and prefix stay in place.
On explicit rebind failure, publish the broken state and wake I/O for retry.
Explicit close cancels retries; `UdpSocket::close_now` releases the preferred
port from iroh's synchronous abort path without requiring a Tokio runtime.
