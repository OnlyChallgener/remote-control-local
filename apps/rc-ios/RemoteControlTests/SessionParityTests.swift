import Foundation
import XCTest

final class SessionParityTests: XCTestCase {
    func testOrdinaryFirstFrameTimeoutExcludesSuspendedAndSpecialSessions() {
        func armed(connected: Bool = true, picture: Bool = false, hint: Int = 0,
                   switching: Bool = false, background: Bool = false, noDisplay: Bool = false) -> Bool {
            FirstFrameDeadline.shouldArm(connected: connected, hasFirstFrame: picture, hintCode: hint,
                                         switching: switching, background: background, noDisplay: noDisplay)
        }
        XCTAssertTrue(armed())
        XCTAssertFalse(armed(connected: false))
        XCTAssertFalse(armed(picture: true))
        XCTAssertFalse(armed(hint: 2))
        XCTAssertFalse(armed(switching: true))
        XCTAssertFalse(armed(background: true))
        XCTAssertFalse(armed(noDisplay: true))
    }

    func testFirstFrameDeadlineAllowsOnlyOneAutomaticRetryPerWait() {
        var deadline = FirstFrameDeadline()
        XCTAssertTrue(deadline.takeRetry())
        XCTAssertFalse(deadline.takeRetry())
        XCTAssertFalse(deadline.takeRetry())
        deadline = FirstFrameDeadline()
        XCTAssertTrue(deadline.takeRetry())
    }

    func testWindowCardsStayPutWhenTheHostChangesZOrder() {
        let shown = [window(1), window(2), window(3)]
        let changed = window(3, title: "New title")
        let incoming = [changed, window(2), window(1)]
        XCTAssertEqual(WindowCardOrder.reconcile(shown: shown, incoming: incoming), [window(1), window(2), changed])
        XCTAssertEqual(WindowCardOrder.reconcile(shown: [], incoming: incoming), incoming)
    }

    func testWindowCardsInsertNewWindowsFirstAndRemoveClosedWindows() {
        let shown = [window(1), window(2), window(3)]
        let incoming = [window(3), window(4), window(2), window(5), window(4), window(0)]
        XCTAssertEqual(WindowCardOrder.reconcile(shown: shown, incoming: incoming).map(\.hwnd), [4, 5, 2, 3])
        XCTAssertEqual(WindowWatchMode.off.rawValue, 0)
        XCTAssertEqual(WindowWatchMode.list.rawValue, 1)
        XCTAssertEqual(WindowWatchMode.full.rawValue, 2)
    }

    func testVirtualDisplaySpecUsesHostLimitsInBothOrientations() {
        for spec in [
            VirtualDisplaySpec(width: 720, height: 1280, hz: 60),
            VirtualDisplaySpec(width: 2160, height: 3840, hz: 240),
            VirtualDisplaySpec(width: 3840, height: 2160, hz: 240),
        ] {
            XCTAssertTrue(spec.isValid)
        }
        for spec in [
            VirtualDisplaySpec(width: 719, height: 1280, hz: 60),
            VirtualDisplaySpec(width: 1000, height: 1279, hz: 60),
            VirtualDisplaySpec(width: 2161, height: 3840, hz: 60),
            VirtualDisplaySpec(width: 2160, height: 3841, hz: 60),
            VirtualDisplaySpec(width: 720, height: 1280, hz: 59),
            VirtualDisplaySpec(width: 720, height: 1280, hz: 241),
        ] {
            XCTAssertFalse(spec.isValid)
        }
        XCTAssertEqual(VirtualDisplaySpec(width: 1081, height: 1921, hz: 90).evenDimensions,
                       VirtualDisplaySpec(width: 1080, height: 1920, hz: 90))
    }

    func testFollowControllerNormalizesLandscapeAndFallsBackOnMissingDimensions() {
        XCTAssertEqual(VirtualDisplaySpec.followingController(width: 1537, height: 2049, hz: 120),
                       VirtualDisplaySpec(width: 2048, height: 1536, hz: 120))
        XCTAssertEqual(VirtualDisplaySpec.followingController(width: 600, height: 800, hz: 42),
                       VirtualDisplaySpec(width: 1280, height: 720, hz: 60))
        XCTAssertEqual(VirtualDisplaySpec.followingController(width: 5000, height: 3000, hz: 300),
                       VirtualDisplaySpec(width: 3840, height: 2160, hz: 240))
        XCTAssertEqual(VirtualDisplaySpec.followingController(width: 0, height: 0, hz: 0), VirtualDisplaySpec())
    }

    func testDecodesMonitorIDKindAndSavedPortraitSpec() throws {
        let monitor: MonitorInfo = try decode(#"{"index":1,"id":"virtual-3","width":1080,"height":1920,"hz":90,"is_virtual":true,"kind":3,"slot":3}"#)
        XCTAssertEqual(monitor.displayID, "virtual-3")
        XCTAssertEqual(monitor.title, "虚拟屏 3")
        XCTAssertEqual(monitor.detail, "1080×1920 · 90 Hz · 自动")
        let physical: MonitorInfo = try decode(#"{"index":0,"primary":true}"#)
        XCTAssertFalse(physical.isVirtual)
        XCTAssertEqual(physical.kind, .none)
        XCTAssertEqual(physical.hz, 60)

        let prefs: VirtualDisplayPreferences = try decode(#"{"last_display_id":"virtual-3","has_auto":true,"auto_mode":false,"custom_w":1080,"custom_h":1920,"custom_hz":90}"#)
        XCTAssertEqual(prefs.lastDisplayID, monitor.displayID)
        XCTAssertTrue(prefs.hasAuto)
        XCTAssertFalse(prefs.autoMode)
        XCTAssertEqual(prefs.custom, VirtualDisplaySpec(width: 1080, height: 1920, hz: 90))
    }

    func testDecodesAndSeparatesLocalAndHostAudioVolume() throws {
        var audio: SessionAudioState = try decode(#"{"enabled":false,"volume":36,"lastNonzeroVol":36,"channels":1,"lossless":true,"activeRateHz":44100,"hostVolume":70,"hostLastNonzeroVol":70}"#)
        XCTAssertFalse(audio.isAudible)
        XCTAssertEqual(audio.displayVolume, 0)
        XCTAssertEqual(audio.volume, 36)
        XCTAssertEqual(audio.hostVolume, 70)
        XCTAssertTrue(audio.lossless)
        XCTAssertEqual(audio.channels, 1)
        XCTAssertEqual(audio.activeRateHz, 44_100)
        audio.applyLocalVolume(25)
        XCTAssertTrue(audio.isAudible)
        XCTAssertEqual(audio.lastNonzeroVol, 25)
        XCTAssertEqual(audio.hostVolume, 70)
        audio.applyHostVolume(0)
        XCTAssertEqual(audio.hostLastNonzeroVol, 70)
        XCTAssertEqual(audio.displayVolume, 25)
        audio.applyLocalVolume(-1)
        XCTAssertFalse(audio.isAudible)
        XCTAssertEqual(audio.lastNonzeroVol, 25)
        XCTAssertEqual(audio.statusSummary, "未传回本机 · 对方已静音")
    }

    private func window(_ id: UInt64, title: String = "Window") -> RunningWindowItem {
        RunningWindowItem(hwnd: id, appKey: "app", appName: "App", title: title)
    }

    private func decode<T: Decodable>(_ json: String) throws -> T {
        try JSONDecoder().decode(T.self, from: Data(json.utf8))
    }
}
