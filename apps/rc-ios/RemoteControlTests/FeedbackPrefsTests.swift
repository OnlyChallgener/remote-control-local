import Foundation
import XCTest

final class FeedbackPrefsTests: XCTestCase {
    func testDefaultsMatchExpectedValues() {
        let prefs = FeedbackPrefs()
        XCTAssertTrue(prefs.isDefault)
        XCTAssertTrue(prefs.trackpadRipple)
        XCTAssertEqual(prefs.trackpadHaptic, .medium)
        XCTAssertTrue(prefs.directRipple)
        XCTAssertEqual(prefs.directHaptic, .medium)
        XCTAssertEqual(prefs.keyboardWheelHaptic, .medium)
        XCTAssertEqual(prefs.uiHaptic, .medium)
        XCTAssertTrue(prefs.showScrollWheel)
        XCTAssertTrue(prefs.showPanWheel)
    }

    func testHapticLevelCyclesLinearly() {
        XCTAssertEqual(HapticLevel.off.next(), .light)
        XCTAssertEqual(HapticLevel.light.next(), .medium)
        XCTAssertEqual(HapticLevel.medium.next(), .strong)
        XCTAssertEqual(HapticLevel.strong.next(), .off)
    }

    func testCodableRoundTripAndIsDefault() throws {
        var prefs = FeedbackPrefs()
        prefs.trackpadRipple = false
        prefs.trackpadHaptic = .strong
        prefs.directHaptic = .off
        prefs.keyboardWheelHaptic = .light
        prefs.uiHaptic = .strong
        prefs.showScrollWheel = false
        prefs.showPanWheel = false
        XCTAssertFalse(prefs.isDefault)

        let data = try JSONEncoder().encode(prefs)
        let decoded = try JSONDecoder().decode(FeedbackPrefs.self, from: data)
        XCTAssertEqual(decoded, prefs)
        XCTAssertFalse(decoded.isDefault)
    }

    func testDecodeEmptyJsonFallsBackToDefaults() throws {
        let decoded = try JSONDecoder().decode(FeedbackPrefs.self, from: Data("{}".utf8))
        XCTAssertEqual(decoded, .defaults)
        XCTAssertTrue(decoded.isDefault)
    }
}
