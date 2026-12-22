import XCTest

final class LanSubnetTests: XCTestCase {
    func testReachabilityKeepsRealSubnetEvenWhenDiscoveryIsCapped() {
        let ip: UInt32 = 0x0A00_0505
        XCTAssertEqual(LanSubnet.cidr(address: ip, mask: 0xFFFF_0000), "10.0.5.5/16")
        XCTAssertEqual(LanSubnet.cidr(address: ip, mask: 0xFFFF_FE00), "10.0.5.5/23")
        XCTAssertEqual(LanSubnet.cidr(address: ip, mask: .max), "10.0.5.5/32")
        XCTAssertNil(LanSubnet.cidr(address: ip, mask: 0))
        XCTAssertNil(LanSubnet.cidr(address: ip, mask: 0xFF00_FF00))
    }

    func testPermissionProbeSkipsBroadcastAndSelf() {
        let targets = Subnet.targets(address: 0xC0A8_0101, netmask: 0xFFFF_FFFC)
        XCTAssertEqual(LanSubnet.permissionProbe(from: targets), "192.168.1.2")
        XCTAssertNil(LanSubnet.permissionProbe(from: [0xC0A8_0103]))
        XCTAssertNil(LanSubnet.permissionProbe(from: []))
    }
}
