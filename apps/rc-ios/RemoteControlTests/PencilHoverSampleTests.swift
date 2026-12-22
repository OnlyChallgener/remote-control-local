import CoreGraphics
import XCTest

final class PencilHoverSampleTests: XCTestCase {
    func testNormalizesPointAndPreservesTilt() {
        let sample = PencilHoverSample(
            point: CGPoint(x: 250, y: 125),
            frame: CGRect(x: 50, y: 25, width: 400, height: 200),
            altitude: .pi / 4,
            azimuth: 0
        )
        XCTAssertEqual(sample?.normalized.x ?? -1, 0.5, accuracy: 0.001)
        XCTAssertEqual(sample?.normalized.y ?? -1, 0.5, accuracy: 0.001)
        XCTAssertEqual(sample?.tiltX ?? 0, 45, accuracy: 1)
        XCTAssertEqual(sample?.tiltY ?? 0, 0, accuracy: 1)
        XCTAssertLessThan(sample?.aspect ?? 1, 1)
        XCTAssertEqual(sample?.opacity ?? 0, 1, accuracy: 0.001)
    }

    func testDistanceFadesPreviewButDoesNotChangePoint() {
        let near = PencilHoverSample(point: CGPoint(x: 250, y: 125), frame: CGRect(x: 50, y: 25, width: 400, height: 200), altitude: .pi / 2, azimuth: 0, distance: 0)
        let far = PencilHoverSample(point: CGPoint(x: 250, y: 125), frame: CGRect(x: 50, y: 25, width: 400, height: 200), altitude: .pi / 2, azimuth: 0, distance: 1)
        XCTAssertEqual(near?.normalized, far?.normalized)
        XCTAssertLessThan(far?.opacity ?? 1, near?.opacity ?? 0)
    }

    func testRejectsOutsideVideoFrame() {
        XCTAssertNil(PencilHoverSample(
            point: CGPoint(x: 10, y: 10),
            frame: CGRect(x: 50, y: 25, width: 400, height: 200),
            altitude: .pi / 2,
            azimuth: 0
        ))
    }

    func testVerticalPencilHasCircularPreview() {
        let sample = PencilHoverSample(
            point: CGPoint(x: 250, y: 125),
            frame: CGRect(x: 50, y: 25, width: 400, height: 200),
            altitude: .pi / 2,
            azimuth: 0
        )
        XCTAssertEqual(sample?.aspect ?? 0, 1, accuracy: 0.001)
        XCTAssertEqual(sample?.tiltX ?? 1, 0)
        XCTAssertEqual(sample?.tiltY ?? 1, 0)
    }
}
