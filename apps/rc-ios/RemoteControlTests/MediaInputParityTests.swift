import XCTest

final class MediaInputParityTests: XCTestCase {
    func testAudioQueueStartsWithOnePacketAndDrainsToSixtyMilliseconds() {
        var budget = AudioQueueBudget()
        XCTAssertTrue(budget.admit(10))
        [20.0, 30, 20, 20].forEach { XCTAssertTrue(budget.admit($0)) }
        XCTAssertEqual(budget.queuedMs, 100)
        XCTAssertFalse(budget.admit(10))
        budget.release(20)
        XCTAssertFalse(budget.admit(10), "crossing below 100 ms alone must not rearm admission")
        budget.release(20)
        XCTAssertTrue(budget.admit(20))
        XCTAssertEqual(budget.queuedMs, 80)
    }

    func testAudioBudgetCountsMixedPacketDurationsAndRejectsInvalidPackets() {
        var budget = AudioQueueBudget()
        XCTAssertFalse(budget.admit(0))
        XCTAssertFalse(budget.admit(200))
        XCTAssertTrue(budget.admit(2.5))
        XCTAssertTrue(budget.admit(20))
        XCTAssertEqual(budget.queuedMs, 22.5)
        budget.release(2.5)
        XCTAssertEqual(budget.queuedMs, 20)
    }

    func testVideoRequestsImmediatelyAgainAfterRecoveryKeyframeIsUsedUp() {
        var recovery = VideoRecoveryGate()
        XCTAssertTrue(recovery.loseFrame(now: 1))
        XCTAssertFalse(recovery.loseFrame(now: 1.01))
        XCTAssertFalse(recovery.retryIfDue(now: 2.49, interval: 1.5))
        XCTAssertTrue(recovery.retryIfDue(now: 2.5, interval: 1.5))
        recovery.acceptKeyframe()
        XCTAssertFalse(recovery.waitingForKeyframe)
        XCTAssertTrue(recovery.loseFrame(after: recovery.keyEpoch, now: 2.51))
        XCTAssertTrue(recovery.waitingForKeyframe)
    }

    func testStaleRendererLossDoesNotInvalidateNewerKeyframe() {
        var recovery = VideoRecoveryGate()
        recovery.acceptKeyframe()
        let oldEpoch = recovery.keyEpoch
        recovery.acceptKeyframe()
        XCTAssertFalse(recovery.loseFrame(after: oldEpoch, now: 1))
        XCTAssertFalse(recovery.waitingForKeyframe)
        XCTAssertFalse(recovery.retryIfDue(now: 5, interval: 1.5))
    }

    func testDraftDeletionUsesSelectionAndKeepsUnicodeCharactersTogether() {
        XCTAssertEqual(DraftDeletion.range(in: "12#", start: 3, end: 0, forward: false), NSRange(location: 0, length: 3))
        XCTAssertEqual(DraftDeletion.range(in: "a🙂b", start: 3, end: 3, forward: false), NSRange(location: 1, length: 2))
        XCTAssertEqual(DraftDeletion.range(in: "a🙂b", start: 1, end: 1, forward: true), NSRange(location: 1, length: 2))
        XCTAssertEqual(DraftDeletion.range(in: "e\u{301}", start: 2, end: 2, forward: false), NSRange(location: 0, length: 2))
    }

    func testDraftDeletionAtBoundaryDoesNotFallBackToAnotherCharacter() {
        XCTAssertNil(DraftDeletion.range(in: "abc", start: 0, end: 0, forward: false))
        XCTAssertNil(DraftDeletion.range(in: "abc", start: 3, end: 3, forward: true))
        XCTAssertNil(DraftDeletion.range(in: "", start: 0, end: 0, forward: false))
        XCTAssertEqual(DraftDeletion.range(in: "abc", start: -1, end: -1, forward: false), NSRange(location: 2, length: 1))
    }
}
