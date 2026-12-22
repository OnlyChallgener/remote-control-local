import CoreGraphics
import Foundation
import XCTest

/// Cross-platform device, update, session geometry, and input behavior.
final class ParityLogicTests: XCTestCase {
    // MARK: Device status and path

    func testDevicePathLabels() throws {
        let cases: [(path: String, lan: Bool, expected: String)] = [
            ("public", false, "正在尝试直连"),
            ("direct", true, "局域网直连"),
            ("direct", false, "直连"),
            ("relay", true, "自建中转"),
            ("relay", false, "自建中转"),
            ("none", true, "局域网"),
            ("none", false, ""),
        ]
        for entry in cases {
            let data = try JSONSerialization.data(withJSONObject: [
                "id": "host", "path": entry.path, "on_lan": entry.lan,
            ])
            let device = try JSONDecoder().decode(DeviceItem.self, from: data)
            XCTAssertEqual(device.pathLabel, entry.expected, "\(entry.path), LAN=\(entry.lan)")
        }
    }

    func testDecodesUnreachableDeviceWithoutTreatingItAsOnline() throws {
        let json = #"{"id":"host","status":"unreachable"}"#
        let device = try JSONDecoder().decode(DeviceItem.self, from: Data(json.utf8))
        XCTAssertEqual(device.status, "unreachable")
        XCTAssertFalse(device.isOnline)
        XCTAssertEqual(device.path, "none")
        XCTAssertEqual(device.pathLabel, "")
    }

    // MARK: Release updates

    func testVersionComparisonUsesNumericComponentsAndZeroPadding() {
        XCTAssertEqual(AppUpdateParser.compareVersions("0.4", "0.4.0"), 0)
        XCTAssertEqual(AppUpdateParser.compareVersions("0.4.0", "0.4.1"), -1)
        XCTAssertEqual(AppUpdateParser.compareVersions("0.4.1", "0.4"), 1)
        XCTAssertEqual(AppUpdateParser.compareVersions("ios-v0.10-beta.2", "v0.10.0"), -1)
        XCTAssertEqual(AppUpdateParser.compareVersions("1.3.7-rc.1", "1.3.7-rc.2"), -1)
        XCTAssertEqual(AppUpdateParser.compareVersions("1.3.7-rc.10", "1.3.7-rc.2"), 1)
        XCTAssertEqual(AppUpdateParser.compareVersions("v0.4.1+build-7", "ios-v0.4.0"), 1)
        XCTAssertEqual(AppUpdateParser.compareVersions("0.10", "0.9.99"), 1)
        XCTAssertEqual(AppUpdateParser.compareVersions("000.004.000", "0.4"), 0)
        XCTAssertEqual(AppUpdateParser.compareVersions("0.999999999999999999999", "0.10"), 1)
    }

    func testSelectsHighestPublishedIOSVersionFromUnsortedReleases() throws {
        let data = try JSONSerialization.data(withJSONObject: [
            release("ios-v2.0", draft: true), release("v3"), release("ios-v0.9"),
            release("ios-v0.10"), release("ios-v0.8"), release("ios-v99..1"),
            release("ios-v4.0", url: "/releases/relative"),
        ])
        let selected = try XCTUnwrap(AppUpdateParser.latestIOSRelease(from: data, currentVersion: "0.8").get())
        XCTAssertEqual(selected.tag, "ios-v0.10")
        XCTAssertEqual(selected.version, "0.10")
        XCTAssertEqual(selected.notes, "Notes")
        XCTAssertEqual(selected.htmlURL.absoluteString, "https://github.com/example/releases/tag/ios-v0.10")
        XCTAssertNil(try AppUpdateParser.latestIOSRelease(from: data, currentVersion: "v0.10.0").get())
        XCTAssertNil(try AppUpdateParser.latestIOSRelease(from: data, currentVersion: "ios-v0.10.0").get())
        XCTAssertNil(try AppUpdateParser.latestIOSRelease(from: data, currentVersion: "0.11").get())
    }

    func testPrefersFinalReleaseOverPrereleaseWithSameNumericBase() throws {
        let prerelease = release("ios-v0.4.1-beta.2")
        let final = release("ios-v0.4.1+build")
        let previewOnly = try JSONSerialization.data(withJSONObject: [prerelease])
        let preview = try AppUpdateParser.latestIOSRelease(from: previewOnly, currentVersion: "0.4").get()
        XCTAssertEqual(preview?.tag, "ios-v0.4.1-beta.2")
        XCTAssertNil(try AppUpdateParser.latestIOSRelease(from: previewOnly, currentVersion: "0.4.1").get())
        for releases in [[prerelease, final], [final, prerelease]] {
            let data = try JSONSerialization.data(withJSONObject: releases)
            let latest = try AppUpdateParser.latestIOSRelease(from: data, currentVersion: "0.4").get()
            XCTAssertEqual(latest?.tag, "ios-v0.4.1+build")
            let fromPreview = try AppUpdateParser.latestIOSRelease(from: data, currentVersion: "0.4.1-beta.2").get()
            XCTAssertEqual(fromPreview?.tag, "ios-v0.4.1+build")
        }
    }

    func testEmptyAndInvalidReleaseResponses() throws {
        XCTAssertNil(try AppUpdateParser.latestIOSRelease(from: Data("[]".utf8), currentVersion: "0.4").get())
        for data in [Data(), Data("{}".utf8), Data("[".utf8)] {
            XCTAssertEqual(AppUpdateParser.latestIOSRelease(from: data, currentVersion: "0.4"), .failure(.invalidJSON))
        }
        XCTAssertEqual(AppUpdateParser.latestIOSRelease(from: Data("[]".utf8), currentVersion: "?"),
                       .failure(.invalidCurrentVersion))
    }

    private func release(_ tag: String, draft: Bool = false, url: String? = nil) -> [String: Any] {
        ["tag_name": tag, "draft": draft, "body": "Notes",
         "html_url": url ?? "https://github.com/example/releases/tag/\(tag)"]
    }

    // MARK: Keyboard occlusion and lift

    func testImeLiftKeepsFocusInSafeBandAndCapsBothDirections() {
        XCTAssertEqual(lift(0.5), 0)
        XCTAssertEqual(lift(0.75), -30)
        XCTAssertEqual(lift(1), -60)
        XCTAssertEqual(lift(0.25), 10)
        XCTAssertEqual(lift(0), 40)
        XCTAssertEqual(lift(1, top: 0, bottom: 0), 0)
        XCTAssertEqual(lift(0, top: 0, bottom: 0), 0)
    }

    func testImeLiftUsesZoomAndPan() {
        let pan = CGPoint(x: 15, y: 10)
        XCTAssertEqual(lift(0.625, scale: 2, pan: pan), -40)
        XCTAssertEqual(lift(0.625, scale: 2, pan: CGPoint(x: 15, y: -30)), 0)
        XCTAssertEqual(lift(0.5, scale: 2, pan: pan), 0)
    }

    func testImeLiftCollapsesNarrowBandToItsTopEdge() {
        // The top safe edge is y=100, and the bottom edge clamps to the same point.
        XCTAssertEqual(lift(0.5, top: 80, bottom: 100), 0)
        XCTAssertEqual(lift(0.25, top: 80, bottom: 100), 50)
        XCTAssertEqual(lift(0.75, top: 80, bottom: 100), -50)
    }

    func testKeyboardOcclusionUsesIntersectionWithDesktopBounds() {
        let bounds = CGRect(x: 0, y: 0, width: 300, height: 200)
        XCTAssertEqual(ImeLift.bottomOcclusion(keyboard: CGRect(x: -20, y: 140, width: 340, height: 100),
                                              bounds: bounds), 60)
        XCTAssertEqual(ImeLift.bottomOcclusion(keyboard: CGRect(x: 50, y: 80, width: 130, height: 90),
                                              bounds: bounds), 0)
        XCTAssertEqual(ImeLift.bottomOcclusion(keyboard: CGRect(x: 50, y: 140, width: 130, height: 60),
                                              bounds: bounds), 0)
        XCTAssertEqual(ImeLift.bottomOcclusion(keyboard: CGRect(x: 0, y: 200, width: 300, height: 90),
                                              bounds: bounds), 0)
    }

    private func lift(_ y: CGFloat, top: CGFloat = 40, bottom: CGFloat = 60,
                      scale: CGFloat = 1, pan: CGPoint = .zero) -> CGFloat {
        let size = CGSize(width: 200, height: 200)
        return ImeLift.compute(focusNorm: CGPoint(x: 0.5, y: y), container: size, stream: size,
                               scale: scale, pan: pan, topCovered: top, bottomCovered: bottom)
    }

    // MARK: Pencil tilt

    func testPencilTiltInViewCoordinates() {
        assertTilt(.pi / 2, dx: 1, dy: 1, x: 0, y: 0)
        assertTilt(.pi / 3, dx: 2, dy: 0, x: 30, y: 0)
        assertTilt(.pi / 4, dx: 0, dy: -1, x: 0, y: -45)
        assertTilt(.pi / 4, dx: 1, dy: -1, x: 35, y: -35)
        assertTilt(0, dx: -1, dy: 1, x: -90, y: 90)
        assertTilt(.pi / 4, dx: 0, dy: 0, x: 0, y: 0)
    }

    func testPencilTiltClampsAltitudeAndRejectsNonFiniteInput() {
        assertTilt(-0.1, dx: 1, dy: -1, x: 90, y: -90)
        assertTilt(.pi / 2 + 0.1, dx: 1, dy: 1, x: 0, y: 0)
        assertTilt(.nan, dx: 1, dy: 0, x: 0, y: 0)
        assertTilt(.infinity, dx: 1, dy: 0, x: 0, y: 0)
        assertTilt(.pi / 4, dx: .nan, dy: 1, x: 0, y: 0)
    }

    private func assertTilt(_ altitude: CGFloat, dx: CGFloat, dy: CGFloat, x: Int, y: Int,
                            file: StaticString = #filePath, line: UInt = #line) {
        let tilt = PencilTilt.tiltDegrees(altitudeAngle: altitude, azimuthUnitVector: CGVector(dx: dx, dy: dy))
        XCTAssertEqual(tilt.x, x, file: file, line: line)
        XCTAssertEqual(tilt.y, y, file: file, line: line)
    }

    // MARK: HubLayout

    func testHubLayoutPicksSideBySideOnWideTablet() {
        // iPad landscape content area, 16:9 desktop.
        let r = HubLayout.compute(w: 1180, h: 760, pcRatio: 16.0 / 9.0)
        XCTAssertTrue(r.sideBySide)
        XCTAssertEqual(r.tv.minX, 0)
        XCTAssertLessThanOrEqual(r.tv.maxX + HubLayout.gap, r.list.minX + 0.001)
        XCTAssertGreaterThanOrEqual(r.list.width, HubLayout.cardMinW)
        XCTAssertGreaterThanOrEqual(r.columns, 1)
    }

    func testHubLayoutStacksOnPortraitPhone() {
        let r = HubLayout.compute(w: 362, h: 700, pcRatio: 16.0 / 9.0)
        XCTAssertFalse(r.sideBySide)
        XCTAssertEqual(r.tv.width, 362)
        XCTAssertEqual(r.list.minY, r.tv.height + HubLayout.gap, accuracy: 0.001)
        XCTAssertGreaterThanOrEqual(r.columns, 2)
    }

    func testHubLayoutDuringResizeHasNonnegativeFrames() {
        for side in [false, true] {
            let layout = HubLayout.compute(w: 0, h: 0, pcRatio: 1.6, forceSide: side)
            for frame in [layout.tv, layout.list] {
                XCTAssertGreaterThanOrEqual(frame.size.width, 0)
                XCTAssertGreaterThanOrEqual(frame.size.height, 0)
            }
        }
    }

    func testHubLayoutForceSideKeepsDecision() {
        let r = HubLayout.compute(w: 362, h: 700, pcRatio: 16.0 / 9.0, forceSide: true)
        XCTAssertTrue(r.sideBySide)
    }

    func testHubColumnsStayWithinCardWidths() {
        XCTAssertEqual(HubLayout.columns(for: 150), 1)
        XCTAssertEqual(HubLayout.columns(for: 314), 2)
        XCTAssertLessThanOrEqual(HubLayout.columns(for: 5000), 5)
    }

    func testHubLayoutSurvivesBadRatio() {
        let r = HubLayout.compute(w: 800, h: 600, pcRatio: .nan)
        XCTAssertTrue(r.tv.width.isFinite)
        XCTAssertTrue(r.tv.height.isFinite)
    }

    // MARK: ModifierLatch

    func testModifierTapArmsAndNextKeyReleases() {
        var latch = ModifierLatch()
        XCTAssertEqual(latch.toggle(Scan.ctrl, nowMs: 1000), [ModifierLatch.KeyEvent(scan: Scan.ctrl, down: true)])
        XCTAssertEqual(latch.state(Scan.ctrl), .armed)
        XCTAssertEqual(latch.releaseArmed(), [ModifierLatch.KeyEvent(scan: Scan.ctrl, down: false)])
        XCTAssertEqual(latch.state(Scan.ctrl), .off)
        XCTAssertTrue(latch.releaseArmed().isEmpty)
    }

    func testModifierDoubleTapLocksUntilTappedAgain() {
        var latch = ModifierLatch()
        _ = latch.toggle(Scan.shift, nowMs: 1000)
        XCTAssertTrue(latch.toggle(Scan.shift, nowMs: 1200).isEmpty)
        XCTAssertEqual(latch.state(Scan.shift), .locked)
        XCTAssertTrue(latch.releaseArmed().isEmpty, "a locked modifier survives a key")
        XCTAssertTrue(latch.shiftActive)
        XCTAssertEqual(latch.toggle(Scan.shift, nowMs: 5000), [ModifierLatch.KeyEvent(scan: Scan.shift, down: false)])
        XCTAssertEqual(latch.state(Scan.shift), .off)
    }

    func testModifierSlowSecondTapReleases() {
        var latch = ModifierLatch()
        _ = latch.toggle(Scan.alt, nowMs: 1000)
        XCTAssertEqual(latch.toggle(Scan.alt, nowMs: 1500), [ModifierLatch.KeyEvent(scan: Scan.alt, down: false)])
        XCTAssertEqual(latch.state(Scan.alt), .off)
    }

    func testModifierReleaseAllLiftsLockedToo() {
        var latch = ModifierLatch()
        _ = latch.toggle(Scan.ctrl, nowMs: 0)
        _ = latch.toggle(Scan.ctrl, nowMs: 100)
        _ = latch.toggle(Scan.alt, nowMs: 200)
        let up = latch.releaseAll()
        XCTAssertEqual(up.count, 2)
        XCTAssertTrue(up.allSatisfy { !$0.down })
        XCTAssertFalse(latch.anyActive)
    }

    func testShortcutKeepsHeldModifier() {
        var latch = ModifierLatch()
        XCTAssertTrue(latch.shortcutNeedsModifier(Scan.ctrl))
        _ = latch.toggle(Scan.ctrl, nowMs: 0)
        _ = latch.toggle(Scan.ctrl, nowMs: 100)
        XCTAssertEqual(latch.state(Scan.ctrl), .locked)
        XCTAssertFalse(latch.shortcutNeedsModifier(Scan.ctrl), "a locked Ctrl must not be pressed and lifted again")
        XCTAssertTrue(latch.releaseArmed().isEmpty)
        XCTAssertEqual(latch.state(Scan.ctrl), .locked)
    }

    func testOnlyNewlyTypedCharactersBecomeKeys() {
        // "a" sat in the draft, Ctrl was armed, then "x" was typed: only Ctrl+X goes out.
        XCTAssertEqual(ModifierLatch.appended(old: "a", new: "ax"), "x")
        XCTAssertEqual(ModifierLatch.appended(old: "", new: "c"), "c")
        XCTAssertNil(ModifierLatch.appended(old: "ab", new: "a"), "a deletion sends nothing")
        XCTAssertNil(ModifierLatch.appended(old: "ab", new: "xab"), "an edit before the end sends nothing")
        XCTAssertNil(ModifierLatch.appended(old: "ab", new: "ab"))
    }

    // MARK: QualityPrefs

    func testQualityAutoAsksNativeUpTo4K() {
        let r = QualityPrefs().hostRequest
        XCTAssertEqual(r, QualityPrefs.HostRequest(fitW: 3840, fitH: 2160, shortSide: 0, fps: 60, kbps: 0, autoFps: true))
    }

    func testQualityPresetsMapLikeAndroid() {
        var q = QualityPrefs()
        q.resPreset = 1080
        q.fpsPreset = 120
        q.mbpsPreset = 20
        XCTAssertEqual(q.hostRequest, QualityPrefs.HostRequest(fitW: 0, fitH: 0, shortSide: 1080, fps: 120, kbps: 20000, autoFps: false))
        q.resPreset = 1
        XCTAssertEqual(q.hostRequest.fitW, 0)
        XCTAssertEqual(q.hostRequest.shortSide, 0)
    }

    func testQualitySanitizeDropsUnknownValues() {
        let q = QualityPrefs(resPreset: 999, fpsPreset: 75, mbpsPreset: 15).sanitized()
        XCTAssertEqual(q, QualityPrefs())
    }

    func testHubPreviewPreset() {
        XCTAssertEqual(QualityPrefs.hubPreview.shortSide, 720)
        XCTAssertEqual(QualityPrefs.hubPreview.fps, 15)
        XCTAssertEqual(QualityPrefs.hubPreview.kbps, 1500)
    }

    // MARK: JSON

    func testDecodesWindowsAndClampsBounds() throws {
        let json = #"[{"hwnd":131234,"app_key":"code","app_name":"Code","title":"main.rs - Visual Studio Code","monitor":1,"minimized":true,"rx":-0.2,"ry":0.1,"rw":1.5,"rh":0.5}]"#
        let list = try JSONDecoder().decode([RunningWindowItem].self, from: Data(json.utf8))
        XCTAssertEqual(list.count, 1)
        let w = list[0]
        XCTAssertEqual(w.hwnd, 131234)
        XCTAssertEqual(w.monitor, 1)
        XCTAssertTrue(w.minimized)
        XCTAssertEqual(w.rx, 0)
        XCTAssertEqual(w.rw, 1)
        XCTAssertTrue(w.hasBounds)
    }

    func testCleanSubtitleDropsAppSuffix() {
        XCTAssertEqual(RunningWindowItem.cleanSubtitle(title: "main.rs - Visual Studio Code", appName: "Code"), "main.rs")
        XCTAssertEqual(RunningWindowItem.cleanSubtitle(title: "Report.docx - Word", appName: "Word"), "Report.docx")
        XCTAssertEqual(RunningWindowItem.cleanSubtitle(title: "Word", appName: "word"), "")
        XCTAssertEqual(RunningWindowItem.cleanSubtitle(title: "", appName: "Word"), "")
    }

    func testDevicesPayloadReadsOwnRelays() throws {
        let json = #"{"device_id":"ab","own_relay_count":2,"own_relays":[{"url":"https://a.example:7843","host":"a.example","primary":true},{"url":"https://b.example:7843","host":"b.example","primary":false}],"devices":[]}"#
        let p = try JSONDecoder().decode(DevicesPayload.self, from: Data(json.utf8))
        XCTAssertEqual(p.ownRelays.count, 2)
        XCTAssertTrue(p.ownRelays[0].primary)
        XCTAssertEqual(p.ownRelays[1].host, "b.example")
    }

    func testDevicesPayloadWithoutOwnRelays() throws {
        let p = try JSONDecoder().decode(DevicesPayload.self, from: Data(#"{"device_id":"ab","devices":[]}"#.utf8))
        XCTAssertTrue(p.ownRelays.isEmpty)
    }

    func testNetEnvUsesEngineFieldNames() throws {
        let env = NetEnvInfo(
            transport: "wifi",
            hasVpn: false,
            hasInternet: true,
            localV4: ["192.168.1.5"],
            localV6: [],
            deviceModel: "iPad13,4",
            osVersion: "26.1",
            appVersion: "0.3.0"
        )
        let data = try JSONEncoder().encode(env)
        let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(obj["transport"] as? String, "wifi")
        XCTAssertEqual(obj["has_internet"] as? Bool, true)
        XCTAssertEqual(obj["local_v4"] as? [String], ["192.168.1.5"])
        XCTAssertEqual(obj["android_version"] as? String, "26.1")
        XCTAssertEqual(obj["device_model"] as? String, "iPad13,4")
    }

    func testDecodesNetworkReport() throws {
        let json = #"{"ok":true,"level":"warn","summary":"可用，但有注意项","elapsed_ms":3120,"checks":[{"id":"ipv6","level":"warn","title":"IPv6","value":"无","detail":""}],"plain_text":"report"}"#
        let r = try JSONDecoder().decode(NetworkCheckReport.self, from: Data(json.utf8))
        XCTAssertEqual(r.level, .warn)
        XCTAssertEqual(r.elapsedMs, 3120)
        XCTAssertEqual(r.checks.first?.id, "ipv6")
        XCTAssertEqual(r.plainText, "report")
    }

    // MARK: PC keyboard

    func testPcKeyboardRowsMatchAndroid() {
        let rows = PcKeyboardLayout.rows
        XCTAssertEqual(rows.count, 6)
        XCTAssertEqual(rows[0].count, 14) // Esc, F1…F12, Del
        XCTAssertEqual(rows[1].first?.label(shifted: true), "~")
        XCTAssertEqual(rows[1][1].label(shifted: true), "!")
        XCTAssertEqual(rows[1][10].label(shifted: true), ")")
        XCTAssertEqual(rows[1][10].scan, 0x0B) // "0"
        let modifiers = rows.joined().filter(\.modifier).map(\.scan)
        XCTAssertEqual(Set(modifiers), Set([Scan.shift, Scan.ctrl, Scan.win, Scan.alt]))
        XCTAssertTrue(rows[5].contains { $0.scan == Scan.space })
    }
}
