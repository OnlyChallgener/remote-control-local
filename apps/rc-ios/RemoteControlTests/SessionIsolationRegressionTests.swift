import CoreGraphics
import Foundation
import XCTest

final class SessionIsolationRegressionTests: XCTestCase {
    private func monitor(_ id: String, index: Int) throws -> MonitorInfo {
        let data = try JSONSerialization.data(withJSONObject: ["id": id, "index": index])
        return try JSONDecoder().decode(MonitorInfo.self, from: data)
    }

    func testMonitorConfirmationFollowsIdentityNotReusedIndex() throws {
        var gate = MonitorSwitchGate()
        let requested = try monitor("screen-B", index: 1)
        gate.requestFreshConnection(requested)
        XCTAssertFalse(gate.awaitsFreshPicture)
        XCTAssertFalse(gate.confirmFreshDisplay(nil))
        XCTAssertFalse(gate.confirmFreshDisplay(try monitor("", index: 1)))
        XCTAssertFalse(gate.confirmFreshDisplay(try monitor("screen-A", index: 1)))
        XCTAssertTrue(gate.isPending)
        let renumbered = try monitor("screen-B", index: 2)
        XCTAssertTrue(gate.confirmFreshDisplay(renumbered))
        XCTAssertTrue(gate.awaitsFreshPicture)
        XCTAssertTrue(gate.isPending)
        gate.reset()
        XCTAssertFalse(gate.isPending)
        XCTAssertFalse(gate.awaitsFreshPicture)
    }

    func testCrossDisplayFocusRequiresFreshConnection() throws {
        var gate = MonitorSwitchGate()
        let target = try monitor("screen-B", index: 1)
        gate.requestFocus(target)
        XCTAssertEqual(gate.focusReport(try monitor("screen-A", index: 1), captureChanged: false), .wait)
        XCTAssertEqual(gate.focusReport(target, captureChanged: true), .reconnect)
        XCTAssertFalse(gate.confirmFreshDisplay(target))
        XCTAssertFalse(gate.awaitsFreshPicture)
        gate.requestFreshConnection(target)
        XCTAssertEqual(gate.focusReport(target, captureChanged: false), .wait)
        XCTAssertTrue(gate.confirmFreshDisplay(target))
        XCTAssertTrue(gate.awaitsFreshPicture)
    }

    func testLiveFocusKeepsOnlyAnUnchangedCapture() throws {
        var gate = MonitorSwitchGate()
        let a = try monitor("A", index: 0)
        let b = try monitor("B", index: 0) // An index alone does not identify a display.
        gate.requestFocus(a, liveDisplay: a)
        XCTAssertTrue(gate.isPending)
        XCTAssertEqual(gate.focusReport(a, captureChanged: false), .keepStream)
        gate.reset()
        XCTAssertFalse(gate.keepsLivePreview)
        gate.requestFocus(a, liveDisplay: a)
        XCTAssertEqual(gate.focusReport(a, captureChanged: true), .reconnect)
        gate.requestFocus(a, liveDisplay: a)
        XCTAssertEqual(gate.focusReport(b, captureChanged: false), .wait)
        XCTAssertEqual(gate.focusReport(a, captureChanged: false), .reconnect)
        gate.requestFocus(b, liveDisplay: a)
        XCTAssertEqual(gate.focusReport(b, captureChanged: false), .reconnect)
    }

    func testMuteCommandIsZeroAndLateSnapshotDoesNotUnmute() {
        var owner = LocalAudioVolume()
        var snapshot = SessionAudioState()
        snapshot.applyLocalVolume(43)
        let mute = owner.set(0, commit: true, in: snapshot)
        XCTAssertEqual(mute.commandVolume, 0)
        snapshot.hostVolume = 16
        let merged = owner.merge(snapshot, with: mute.state)
        XCTAssertFalse(merged.isAudible)
        XCTAssertEqual(merged.lastNonzeroVol, 43)
        XCTAssertEqual(merged.hostVolume, 16)
        XCTAssertTrue(LocalAudioVolume().merge(snapshot, with: merged).isAudible)
    }

    func testHardwareCtrlStaysDownWhenOneShotCtrlIsConsumed() {
        var keys = ModifierOwnership()
        XCTAssertEqual(keys.setHardwareModifier(Scan.ctrl, down: true), [.init(scan: Scan.ctrl, down: true)])
        XCTAssertTrue(keys.toggle(Scan.ctrl, nowMs: 1).isEmpty)
        XCTAssertTrue(keys.releaseArmed().isEmpty)
        XCTAssertTrue(keys.isHeld(Scan.ctrl))
        XCTAssertEqual(keys.setHardwareModifier(Scan.ctrl, down: false), [.init(scan: Scan.ctrl, down: false)])
    }

    func testDraftChunksPreserveUnicodeAtWireLimit() throws {
        let prefix = String(repeating: "中", count: Int(UInt16.max) / 3)
        XCTAssertEqual(try XCTUnwrap(DraftWireChunks.splitRun(prefix + "🙂")), [prefix, "🙂"])
        XCTAssertEqual(DraftWireChunks.segments("a\r\nb\tc"), [.text("a"), .key(Scan.enter), .text("b"), .key(Scan.tab), .text("c")])
    }

    func testMovingPinchCentroidMaintainsAnchor() {
        let size = CGSize(width: 1000, height: 800)
        let pan = ViewMapping.pinchPan(currentPan: .zero, scale: 2, newScale: 2.5,
                                       centroid: CGPoint(x: 600, y: 400), prevCentroid: CGPoint(x: 500, y: 400),
                                       container: size, stream: size)
        XCTAssertEqual(pan, CGPoint(x: 100, y: 0))
    }
}
