import CoreGraphics
import XCTest

/// Window framing on entering fullscreen (F094) and the accessibility modifier lock (F038).
final class InputLogicTests: XCTestCase {
    // MARK: ViewMapping.windowAutoFocus (Android computeWindowAutoFocus)

    func testAutoFocusZoomsAndCentersWindowOnPortraitPhone() throws {
        // Same case as Android's CoordinateMappingTest: a 960×720 window centred at (0.65, 0.5)
        // on a 2560×1440 monitor, viewed on a 1080×2412 portrait screen.
        let container = CGSize(width: 1080, height: 2412)
        let stream = CGSize(width: 2560, height: 1440)
        let rw: CGFloat = 960.0 / 2560.0
        let rh: CGFloat = 720.0 / 1440.0
        let window = CGRect(x: 0.65 - rw * 0.5, y: 0.5 - rh * 0.5, width: rw, height: rh)

        let focus = try XCTUnwrap(ViewMapping.windowAutoFocus(window: window, container: container, stream: stream))
        XCTAssertEqual(focus.scale, (1 / rw) * 0.98, accuracy: 0.01)

        let center = try XCTUnwrap(ViewMapping.streamToScreen(
            CGPoint(x: window.midX, y: window.midY),
            container: container,
            stream: stream,
            scale: focus.scale,
            pan: focus.pan
        ))
        XCTAssertEqual(center.x, container.width * 0.5, accuracy: 1.5)
        XCTAssertEqual(center.y, container.height * 0.5, accuracy: 1.5)
    }

    func testAutoFocusFitsTheWholeWindowOnLandscapeTablet() throws {
        let container = CGSize(width: 1194, height: 834)
        let stream = CGSize(width: 3840, height: 2160)
        let window = CGRect(x: 0.1, y: 0.2, width: 0.4, height: 0.5)

        let focus = try XCTUnwrap(ViewMapping.windowAutoFocus(window: window, container: container, stream: stream))
        XCTAssertGreaterThan(focus.scale, 1)
        // Both window corners stay on screen.
        let topLeft = try XCTUnwrap(ViewMapping.streamToScreen(
            CGPoint(x: window.minX, y: window.minY), container: container, stream: stream, scale: focus.scale, pan: focus.pan
        ))
        let bottomRight = try XCTUnwrap(ViewMapping.streamToScreen(
            CGPoint(x: window.maxX, y: window.maxY), container: container, stream: stream, scale: focus.scale, pan: focus.pan
        ))
        XCTAssertGreaterThanOrEqual(topLeft.x, -0.5)
        XCTAssertGreaterThanOrEqual(topLeft.y, -0.5)
        XCTAssertLessThanOrEqual(bottomRight.x, container.width + 0.5)
        XCTAssertLessThanOrEqual(bottomRight.y, container.height + 0.5)
    }

    func testAutoFocusCapsZoomAndKeepsPictureCoveringTheView() throws {
        let container = CGSize(width: 1000, height: 600)
        let stream = CGSize(width: 1920, height: 1080)
        // A tiny window in the top left corner.
        let window = CGRect(x: 0, y: 0, width: 0.03, height: 0.03)

        let focus = try XCTUnwrap(ViewMapping.windowAutoFocus(window: window, container: container, stream: stream))
        XCTAssertEqual(focus.scale, 6, accuracy: 1e-6)
        // The pan is clamped: no empty band at the picture's top left edge.
        let clamped = ViewMapping.clampPan(focus.pan, scale: focus.scale, container: container, stream: stream)
        XCTAssertEqual(clamped, focus.pan)
        let frame = try XCTUnwrap(ViewMapping.videoFrame(container: container, stream: stream, scale: focus.scale, pan: focus.pan))
        XCTAssertLessThanOrEqual(frame.minX, 0.001)
        XCTAssertLessThanOrEqual(frame.minY, 0.001)
        XCTAssertEqual(frame.minX, 0, accuracy: 0.001)
    }

    func testAutoFocusNeverZoomsOutBelowFit() throws {
        let container = CGSize(width: 1000, height: 600)
        let stream = CGSize(width: 1920, height: 1080)
        let window = CGRect(x: 0, y: 0, width: 1, height: 1)

        let focus = try XCTUnwrap(ViewMapping.windowAutoFocus(window: window, container: container, stream: stream))
        XCTAssertEqual(focus.scale, 1, accuracy: 1e-6)
        XCTAssertEqual(focus.pan, .zero)
    }

    func testAutoFocusNeedsBoundsAndAView() {
        let stream = CGSize(width: 1920, height: 1080)
        XCTAssertNil(ViewMapping.windowAutoFocus(
            window: CGRect(x: 0.2, y: 0.2, width: 0.01, height: 0.5), container: CGSize(width: 800, height: 600), stream: stream
        ))
        XCTAssertNil(ViewMapping.windowAutoFocus(
            window: CGRect(x: 0.2, y: 0.2, width: 0.5, height: 0.5), container: .zero, stream: stream
        ))
    }

    // MARK: ModifierLatch.lock (accessibility action 锁定)

    func testLockPressesAnIdleModifierAndKeepsIt() {
        var latch = ModifierLatch()
        XCTAssertEqual(latch.lock(Scan.ctrl), [ModifierLatch.KeyEvent(scan: Scan.ctrl, down: true)])
        XCTAssertEqual(latch.state(Scan.ctrl), .locked)
        // The next key does not lift a locked modifier.
        XCTAssertEqual(latch.releaseArmed(), [])
        XCTAssertEqual(latch.state(Scan.ctrl), .locked)
        // A tap lifts it.
        XCTAssertEqual(latch.toggle(Scan.ctrl, nowMs: 100), [ModifierLatch.KeyEvent(scan: Scan.ctrl, down: false)])
        XCTAssertEqual(latch.state(Scan.ctrl), .off)
    }

    func testLockOnArmedModifierSendsNothingMore() {
        var latch = ModifierLatch()
        XCTAssertEqual(latch.toggle(Scan.shift, nowMs: 1000), [ModifierLatch.KeyEvent(scan: Scan.shift, down: true)])
        XCTAssertEqual(latch.state(Scan.shift), .armed)
        // Already down on the computer: locking only changes the state.
        XCTAssertEqual(latch.lock(Scan.shift), [])
        XCTAssertEqual(latch.state(Scan.shift), .locked)
        XCTAssertEqual(latch.lock(Scan.shift), [], "locking twice is a no-op")
        XCTAssertEqual(latch.releaseAll(), [ModifierLatch.KeyEvent(scan: Scan.shift, down: false)])
        XCTAssertFalse(latch.anyActive)
    }

    func testLockDoesNotTurnTheNextTapIntoALock() {
        var latch = ModifierLatch()
        _ = latch.lock(Scan.alt)
        XCTAssertEqual(latch.toggle(Scan.alt, nowMs: 5000), [ModifierLatch.KeyEvent(scan: Scan.alt, down: false)])
        // A fresh tap soon after arms again, as usual.
        XCTAssertEqual(latch.toggle(Scan.alt, nowMs: 5100), [ModifierLatch.KeyEvent(scan: Scan.alt, down: true)])
        XCTAssertEqual(latch.state(Scan.alt), .armed)
    }
}
