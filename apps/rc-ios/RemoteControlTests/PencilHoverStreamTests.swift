import CoreGraphics
import XCTest

final class PencilHoverStreamTests: XCTestCase {
    private func sample(_ x: CGFloat, distance: CGFloat = 0) -> PencilHoverSample {
        PencilHoverSample(point: CGPoint(x: x, y: 20), frame: CGRect(x: 0, y: 0, width: 100, height: 100),
                          altitude: .pi / 2, azimuth: 0, distance: distance)!
    }

    func testFirstIsImmediateAndLatestMovementWins() {
        var stream = PencilHoverStream()
        XCTAssertEqual(stream.offer(sample(20), erasing: false, now: 0)?.position, sample(20).normalized)
        XCTAssertNil(stream.offer(sample(40), erasing: false, now: 0.01))
        XCTAssertNil(stream.offer(sample(60), erasing: false, now: 0.02))
        XCTAssertNil(stream.flush(now: 0.03))
        XCTAssertEqual(stream.flush(now: 0.04)?.position, sample(60).normalized)
        XCTAssertNil(stream.flush(now: 0.08))
    }

    func testStationaryToolChangeIsSentOnce() {
        var stream = PencilHoverStream()
        _ = stream.offer(sample(20), erasing: false, now: 0)
        XCTAssertNil(stream.offer(sample(20), erasing: true, now: 0.01))
        XCTAssertEqual(stream.flush(now: 0.04)?.erasing, true)
        XCTAssertNil(stream.offer(sample(20), erasing: true, now: 0.08))
    }

    func testReturnToLastPointDropsStaleMoveAndDistanceDoesNotSend() {
        var stream = PencilHoverStream()
        _ = stream.offer(sample(20), erasing: false, now: 0)
        _ = stream.offer(sample(80), erasing: false, now: 0.01)
        XCTAssertNil(stream.offer(sample(20, distance: 1), erasing: false, now: 0.02))
        XCTAssertNil(stream.flush(now: 0.05))
        XCTAssertEqual(stream.latest?.opacity ?? 0, 0.65, accuracy: 0.001)
    }

    func testResetBeforeContactOrDisconnectDropsPendingAndRearmsFirst() {
        var stream = PencilHoverStream()
        _ = stream.offer(sample(20), erasing: false, now: 1)
        _ = stream.offer(sample(40), erasing: false, now: 1.001)
        stream.reset()
        XCTAssertNil(stream.flush(now: 2))
        XCTAssertNil(stream.latest)
        XCTAssertNotNil(stream.offer(sample(20), erasing: false, now: 2))
    }
}
