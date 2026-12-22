import Foundation
import XCTest

final class PictureInPicturePolicyTests: XCTestCase {
    private func time(_ seconds: TimeInterval) -> Date { Date(timeIntervalSince1970: seconds) }

    func testOnlyActivePictureSkipsOrdinaryBackgroundPause() {
        for phase in [PictureInPicturePhase.idle, .starting, .stopping] {
            var policy = PictureInPictureBackgroundPolicy()
            XCTAssertTrue(policy.background(at: time(0), phase: phase))
            XCTAssertFalse(policy.background(at: time(80), phase: .idle))
            XCTAssertEqual(policy.foreground(at: time(190)), 190)
        }
    }

    func testLongVisiblePiPDoesNotCountAgainstHostTimeout() {
        var policy = PictureInPictureBackgroundPolicy()
        XCTAssertFalse(policy.background(at: time(10), phase: .active))
        XCTAssertNotNil(policy.enteredAt) // foreground-only input/clipboard remain gated
        XCTAssertNil(policy.foreground(at: time(610)))
        XCTAssertNil(policy.enteredAt)
        XCTAssertNil(policy.pausedAt)
        XCTAssertFalse(policy.reconcile(at: time(611), phase: .idle))
    }

    func testClosingPiPStartsANewTimeoutWithoutRestartingItOnDidStop() {
        var policy = PictureInPictureBackgroundPolicy()
        XCTAssertFalse(policy.background(at: time(0), phase: .active))
        XCTAssertTrue(policy.reconcile(at: time(420), phase: .stopping))
        XCTAssertFalse(policy.reconcile(at: time(425), phase: .idle))
        XCTAssertFalse(policy.background(at: time(450), phase: .idle))
        XCTAssertEqual(policy.foreground(at: time(480)), 60)
        XCTAssertTrue(policy.background(at: time(490), phase: .idle))
        XCTAssertEqual(policy.foreground(at: time(700)), 210)
    }

    func testFailureOrInvalidationWithoutWillStopAlsoPauses() {
        var policy = PictureInPictureBackgroundPolicy()
        XCTAssertFalse(policy.background(at: time(1), phase: .active))
        XCTAssertTrue(policy.reconcile(at: time(4), phase: .idle))
        XCTAssertEqual(policy.foreground(at: time(200)), 196)
    }
}
