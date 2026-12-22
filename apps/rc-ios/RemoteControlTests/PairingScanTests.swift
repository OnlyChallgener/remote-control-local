import CoreGraphics
import XCTest

final class PairingScanTests: XCTestCase {
    func testAcceptsOnlyOnceWhileCameraIsActive() {
        var gate = PairingScanGate()
        XCTAssertNil(gate.ingest(["rc1ABC"]))
        gate.resume()
        gate.pause()
        XCTAssertNil(gate.ingest(["rc1ABC"]))
        gate.resume()
        XCTAssertEqual(gate.ingest(["https://example.com", "rc1ABC", "rcr1xyz"]), .code("rc1ABC"))
        gate.pause()
        gate.resume()
        XCTAssertNil(gate.ingest(["rcr1xyz"]))
    }

    func testUnrelatedFramesShowOneHintWithoutBlockingNextValidCode() {
        var gate = PairingScanGate()
        gate.resume()
        XCTAssertNil(gate.ingest([]))
        XCTAssertEqual(gate.ingest(["https://example.com"]), .unrelated)
        XCTAssertNil(gate.ingest(["https://example.org"]))
        XCTAssertEqual(gate.ingest(["rcr1xyz"]), .code("rcr1xyz"))
    }

    func testStopBeforeDetectionIsTerminal() {
        var gate = PairingScanGate()
        gate.resume()
        gate.finish()
        gate.resume()
        XCTAssertNil(gate.ingest(["rc1ABC"]))
    }

    func testGuideRemainsSquareAndCenteredWhenResized() {
        for size in [CGSize(width: 1000, height: 700), CGSize(width: 320, height: 800), CGSize(width: 650, height: 125)] {
            let preview = CGRect(origin: .zero, size: size)
            let guide = PairingScanGeometry.guide(in: preview)
            XCTAssertEqual(guide.width, guide.height)
            XCTAssertEqual(guide.midX, preview.midX, accuracy: 0.001)
            XCTAssertEqual(guide.midY, preview.midY, accuracy: 0.001)
            XCTAssertLessThanOrEqual(guide.width, 360)
            XCTAssertTrue(preview.contains(guide))
        }
    }

    func testNormalizedRegionClipsAndRejectsInvalidConversion() {
        XCTAssertEqual(PairingScanGeometry.normalizedRegion(CGRect(x: -0.25, y: 0.5, width: 0.5, height: 0.75)),
                       CGRect(x: 0, y: 0.5, width: 0.25, height: 0.5))
        XCTAssertNil(PairingScanGeometry.normalizedRegion(.zero))
        XCTAssertNil(PairingScanGeometry.normalizedRegion(.null))
        XCTAssertNil(PairingScanGeometry.normalizedRegion(CGRect(x: 2, y: 2, width: 1, height: 1)))
    }
}
