import Foundation
import XCTest

final class MediaPipelineFixesTests: XCTestCase {
    func testRedialDefersRequestsUntilNewStreamInfo() {
        var recovery = VideoRecoveryGate(awaitingStreamInfo: true)
        XCTAssertTrue(recovery.waitingForKeyframe)
        XCTAssertTrue(recovery.awaitingStreamInfo)
        XCTAssertFalse(recovery.loseFrame(now: 1))
        XCTAssertNil(recovery.lastRequestAt)
        XCTAssertFalse(recovery.retryIfDue(now: 12, interval: 1.5))
        XCTAssertTrue(recovery.ensureRequested(now: 12))
        XCTAssertFalse(recovery.awaitingStreamInfo)
        XCTAssertEqual(recovery.lastRequestAt, 12)
        XCTAssertFalse(recovery.loseFrame(now: 12.1))
        XCTAssertTrue(recovery.retryIfDue(now: 13.5, interval: 1.5))
    }

    func testRepeatedIncompleteParameterSetsCountTowardsNotice() {
        var recovery = VideoRecoveryGate()
        let incomplete = AnnexB.split(Data([0, 0, 1, 0x67, 0x42]), hevc: false)
        XCTAssertFalse(incomplete.parameterSets.isEmpty)
        XCTAssertNil(AnnexB.orderedParameterSets(incomplete.parameterSets, hevc: false))
        XCTAssertFalse(recovery.noteFormatFailure())
        XCTAssertFalse(recovery.noteFormatFailure())
        XCTAssertTrue(recovery.noteFormatFailure())
        XCTAssertFalse(recovery.noteFormatFailure())
        recovery.formatFailures = 0
        XCTAssertFalse(recovery.noteFormatFailure())
    }

    func testSilentRendererStallEscalatesOnlyBeforeFirstPicture() {
        XCTAssertFalse(VideoRecoveryGate.shouldReplaceLayer(terminal: false, firstFrameReported: false, failures: 1))
        XCTAssertTrue(VideoRecoveryGate.shouldReplaceLayer(terminal: false, firstFrameReported: false, failures: 2))
        XCTAssertFalse(VideoRecoveryGate.shouldReplaceLayer(terminal: false, firstFrameReported: true, failures: 2))
        XCTAssertTrue(VideoRecoveryGate.shouldReplaceLayer(terminal: true, firstFrameReported: true, failures: 0))
    }

    func testStreamInfoStartsKeyframeRetryWithoutAnyFrames() {
        var recovery = VideoRecoveryGate()
        XCTAssertFalse(recovery.retryIfDue(now: 10, interval: 1.5))
        XCTAssertTrue(recovery.ensureRequested(now: 10))
        XCTAssertFalse(recovery.ensureRequested(now: 11))
        XCTAssertEqual(recovery.lastRequestAt, 10)
        XCTAssertFalse(recovery.retryIfDue(now: 11.49, interval: 1.5))
        XCTAssertTrue(recovery.retryIfDue(now: 11.5, interval: 1.5))
        XCTAssertTrue(recovery.retryIfDue(now: 13, interval: 1.5))
    }

    func testStreamInfoDoesNotRestartRetryAfterKeyframe() {
        var recovery = VideoRecoveryGate()
        XCTAssertTrue(recovery.ensureRequested(now: 10))
        recovery.acceptKeyframe()
        XCTAssertFalse(recovery.ensureRequested(now: 11))
        XCTAssertNil(recovery.lastRequestAt)
        XCTAssertFalse(recovery.retryIfDue(now: 20, interval: 1.5))
    }

    func testStreamInfoKeepsAnExistingLossRecoveryRequest() {
        var recovery = VideoRecoveryGate()
        XCTAssertTrue(recovery.loseFrame(now: 10))
        XCTAssertFalse(recovery.ensureRequested(now: 10.5))
        XCTAssertTrue(recovery.retryIfDue(now: 11.5, interval: 1.5))
    }
}
