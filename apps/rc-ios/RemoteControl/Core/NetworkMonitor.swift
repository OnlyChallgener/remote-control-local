import CFNetwork
import Darwin
import Foundation
import Network
import UIKit

/// Watches the default network and tells the engine when it really changed (Wi-Fi to cellular,
/// VPN on or off, new addresses). Path updates come in bursts during a switch, so it waits
/// until they settle, as Android does (RcViewModel.watchNetwork).
@MainActor
final class NetworkMonitor {
    /// Main queue, once per settled change.
    var onChange: @MainActor () -> Void = {}
    /// Main queue, every update: the latest path for the network check.
    private(set) var lastPath: NWPath?

    private let monitor = NWPathMonitor()
    private let settleDelay: TimeInterval = 1.0
    private var lastKey: String?
    private var settleWork: DispatchWorkItem?
    private var started = false

    func start() {
        guard !started else { return }
        started = true
        monitor.pathUpdateHandler = { [weak self] path in
            DispatchQueue.main.async { self?.update(path) }
        }
        monitor.start(queue: DispatchQueue(label: "rc.netmon", qos: .utility))
    }

    private func update(_ path: NWPath) {
        lastPath = path
        let key = Self.key(path)
        // The first update describes the network the app started on: nothing changed yet.
        guard let previous = lastKey else {
            lastKey = key
            return
        }
        settleWork?.cancel()
        settleWork = nil
        guard key != previous else { return }
        let work = DispatchWorkItem { [weak self] in
            guard let self, let p = self.lastPath else { return }
            self.settleWork = nil
            let settled = Self.key(p)
            guard settled != self.lastKey else { return }
            self.lastKey = settled
            self.onChange()
        }
        settleWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + settleDelay, execute: work)
    }

    /// What the engine cares about: reachability, the default interface and its addresses.
    /// Only the path in use counts, as on Android (the default network): while on Wi-Fi a
    /// cellular bearer coming and going is not a network change.
    private static func key(_ path: NWPath) -> String {
        let primary = path.availableInterfaces
            .filter { path.usesInterfaceType($0.type) }
            .map { "\($0.type)-\($0.name)" }
            .sorted().joined(separator: ",")
        let active = NetEnvCollector.transportName(for: path)
        let vpn = path.status == .satisfied && NetEnvCollector.vpnActive()
        let prefixes: [String]
        switch active {
        case "cellular": prefixes = ["pdp_ip"]
        case "wifi", "ethernet": prefixes = ["en"]
        default: prefixes = ["en", "pdp_ip"]
        }
        let addrs = LocalAddresses.read(prefixes: prefixes, includePrefix: true)
        return "\(path.status)|\(active)|\(vpn)|\(primary)|\(addrs.v4.sorted().joined(separator: ","))|\(addrs.v6.sorted().joined(separator: ","))"
    }
}

/// Global unicast addresses of this device, for the network check and change detection.
enum LocalAddresses {
    /// `prefixes`: interface name prefixes to include (en* = Wi-Fi / wired, pdp_ip* = cellular).
    static func read(prefixes: [String] = ["en", "pdp_ip"], includePrefix: Bool = false) -> (v4: [String], v6: [String]) {
        var v4: [String] = []
        var v6: [String] = []
        var ifaddr: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&ifaddr) == 0, let first = ifaddr else { return ([], []) }
        defer { freeifaddrs(ifaddr) }
        var cur: UnsafeMutablePointer<ifaddrs>? = first
        while let ifa = cur {
            defer { cur = ifa.pointee.ifa_next }
            let flags = Int32(ifa.pointee.ifa_flags)
            guard (flags & IFF_UP) != 0, (flags & IFF_LOOPBACK) == 0, let addr = ifa.pointee.ifa_addr else { continue }
            let name = String(cString: ifa.pointee.ifa_name)
            // Wi-Fi / wired (en*) and cellular (pdp_ip*); tunnels and AWDL are not the device's own network.
            guard prefixes.contains(where: { name.hasPrefix($0) }) else { continue }
            let family = Int32(addr.pointee.sa_family)
            if family == AF_INET {
                let ip = addr.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { UInt32(bigEndian: $0.pointee.sin_addr.s_addr) }
                if (ip >> 16) == 0xA9FE { continue } // 169.254/16 link-local
                var s = Subnet.dotted(ip)
                if includePrefix, let mask = ifa.pointee.ifa_netmask {
                    let prefix = mask.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
                        $0.pointee.sin_addr.s_addr.nonzeroBitCount
                    }
                    s += "/\(prefix)"
                }
                if !v4.contains(s) { v4.append(s) }
            } else if family == AF_INET6 {
                var sin6 = addr.withMemoryRebound(to: sockaddr_in6.self, capacity: 1) { $0.pointee }
                let first = withUnsafeBytes(of: &sin6.sin6_addr) { $0.first ?? 0 }
                let second = withUnsafeBytes(of: &sin6.sin6_addr) { $0.count > 1 ? $0[1] : 0 }
                // Skip link-local fe80::/10, unique local fc00::/7 and multicast ff00::/8.
                if first == 0xFE && (second & 0xC0) == 0x80 { continue }
                if (first & 0xFE) == 0xFC || first == 0xFF { continue }
                var buf = [CChar](repeating: 0, count: Int(INET6_ADDRSTRLEN))
                guard inet_ntop(AF_INET6, &sin6.sin6_addr, &buf, socklen_t(buf.count)) != nil else { continue }
                var s = String(cString: buf)
                if includePrefix, let mask = ifa.pointee.ifa_netmask {
                    let prefix = mask.withMemoryRebound(to: sockaddr_in6.self, capacity: 1) {
                        withUnsafeBytes(of: $0.pointee.sin6_addr) { $0.reduce(0) { $0 + $1.nonzeroBitCount } }
                    }
                    s += "/\(prefix)"
                }
                if !v6.contains(s) { v6.append(s) }
            }
        }
        return (v4, v6)
    }
}

/// The device snapshot the engine's network check takes.
@MainActor
enum NetEnvCollector {
    static func transportName(for path: NWPath) -> String {
        let known: [(NWInterface.InterfaceType, String)] = [
            (.wifi, "wifi"), (.cellular, "cellular"), (.wiredEthernet, "ethernet")
        ]
        if let active = known.first(where: { path.usesInterfaceType($0.0) }) { return active.1 }
        if path.status == .satisfied { return "other" }
        // During a switch there can be an interface waiting for a usable route.
        return known.first(where: { entry in
            path.availableInterfaces.contains { $0.type == entry.0 }
        })?.1 ?? "none"
    }

    static func collect(path: NWPath?, appVersion: String, lang: String = "zh") -> NetEnvInfo {
        let hasInternet = path?.status == .satisfied
        let addrs: (v4: [String], v6: [String]) = hasInternet ? LocalAddresses.read() : ([], [])
        return NetEnvInfo(
            transport: path.map { transportName(for: $0) } ?? "none",
            hasVpn: hasInternet && vpnActive(),
            hasInternet: hasInternet,
            localV4: addrs.v4,
            localV6: addrs.v6,
            deviceModel: hardwareModel(),
            osVersion: UIDevice.current.systemVersion,
            appVersion: appVersion,
            lang: lang
        )
    }

    /// A scoped tunnel is a VPN hint. System services can also create utun interfaces.
    static func vpnActive() -> Bool {
        guard let settings = CFNetworkCopySystemProxySettings()?.takeRetainedValue() as? [String: Any],
              let scoped = settings["__SCOPED__"] as? [String: Any] else { return false }
        let prefixes = ["tap", "tun", "ppp", "ipsec", "utun"]
        return scoped.keys.contains { key in prefixes.contains { key.hasPrefix($0) } }
    }

    /// "iPad13,4" style hardware identifier.
    static func hardwareModel() -> String {
        var info = utsname()
        uname(&info)
        let raw = withUnsafeBytes(of: &info.machine) { buf -> String in
            let bytes = buf.prefix { $0 != 0 }
            return String(decoding: bytes, as: UTF8.self)
        }
        return raw.isEmpty ? UIDevice.current.model : raw
    }

    /// "iPadOS" on an iPad, "iOS" otherwise, for the report title.
    static var platformName: String {
        UIDevice.current.userInterfaceIdiom == .pad ? "iPadOS" : "iOS"
    }
}
