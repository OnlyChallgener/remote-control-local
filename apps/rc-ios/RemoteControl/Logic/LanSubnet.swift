import Foundation

enum LanSubnet {
    /// Preserve the interface's actual prefix; the discovery scan limit must not restrict direct address matching.
    static func cidr(address: UInt32, mask: UInt32) -> String? {
        let suffix = ~mask
        guard mask != 0, suffix & (suffix &+ 1) == 0 else { return nil }
        return "\(Subnet.dotted(address))/\(mask.nonzeroBitCount)"
    }

    /// Subnet.targets starts with a broadcast address; the permission probe needs another host's unicast address.
    static func permissionProbe(from targets: [UInt32]) -> String? {
        targets.dropFirst().first.map(Subnet.dotted)
    }
}
