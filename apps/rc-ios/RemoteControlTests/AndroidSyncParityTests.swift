import CoreGraphics
import Foundation
import XCTest

final class AndroidSyncParityTests: XCTestCase {
    func testDeviceItemDecodesFormAndMapsSymbolName() throws {
        let json = """
        {
          "device_id": "self",
          "own_relay_count": 0,
          "own_relays": [],
          "devices": [
            {"id": "d1", "short_id": "d1", "name": "MacBook", "form": "laptop", "status": "online"},
            {"id": "d2", "short_id": "d2", "name": "iPhone", "form": "phone", "status": "online"},
            {"id": "d3", "short_id": "d3", "name": "iPad", "form": "tablet", "status": "online"},
            {"id": "d4", "short_id": "d4", "name": "PC", "status": "online"}
          ]
        }
        """
        let payload = try JSONDecoder().decode(DevicesPayload.self, from: Data(json.utf8))
        XCTAssertEqual(payload.devices.map(\.form), ["laptop", "phone", "tablet", ""])
        XCTAssertEqual(payload.devices.map(\.symbolName), ["laptopcomputer", "iphone", "ipad", "desktopcomputer"])
    }

    func testVirtualDisplayPreferencesDecodesAutoPrivacy() throws {
        let json = """
        {"last_display_id": "v1", "has_auto": true, "auto_mode": false, "custom_w": 2560, "custom_h": 1440, "custom_hz": 120, "auto_privacy": true}
        """
        let pref = try JSONDecoder().decode(VirtualDisplayPreferences.self, from: Data(json.utf8))
        XCTAssertTrue(pref.autoPrivacy)
        XCTAssertTrue(pref.privacyOverlay)
        XCTAssertEqual(pref.lastDisplayID, "v1")
        XCTAssertEqual(pref.custom, VirtualDisplaySpec(width: 2560, height: 1440, hz: 120))

        let physicalJson = """
        {"last_display_id": "v1", "auto_privacy": false, "privacy_overlay": false}
        """
        let physicalPref = try JSONDecoder().decode(VirtualDisplayPreferences.self, from: Data(physicalJson.utf8))
        XCTAssertFalse(physicalPref.autoPrivacy)
        XCTAssertFalse(physicalPref.privacyOverlay)
    }

    func testHubStageFitMatchesWhenAspectMatchesAndInsetsWhenMismatched() {
        let matched = HubStageFit.compute(fw: 320, fh: 180, pw: 1920, ph: 1080, outerR: 12)
        XCTAssertFalse(matched.hasStage)
        XCTAssertEqual(matched.rect, CGRect(x: 0, y: 0, width: 320, height: 180))
        XCTAssertEqual(matched.innerR, 12)

        let ultrawide = HubStageFit.compute(fw: 320, fh: 180, pw: 2560, ph: 1080, outerR: 12)
        XCTAssertTrue(ultrawide.hasStage)
        XCTAssertGreaterThan(ultrawide.rect.minY, 7)
        XCTAssertGreaterThanOrEqual(ultrawide.innerR, 5)
        XCTAssertLessThanOrEqual(ultrawide.innerR, 10)
    }

    func testDockIconNormalizerBalancesFullBleedAndSparseIcons() {
        let w = 64
        let h = 64
        var fullBleed = [UInt8](repeating: 255, count: w * h * 4)
        let fullMetrics = fullBleed.withUnsafeBufferPointer { buf in
            DockIconNormalizer.analyzeRGBA(width: w, height: h, rgba: buf)
        }
        XCTAssertNotNil(fullMetrics)
        XCTAssertEqual(fullMetrics?.fillRatio ?? 0, 1.0, accuracy: 0.001)
        XCTAssertEqual(fullMetrics?.targetFraction ?? 0, 0.84, accuracy: 0.001)

        var sparse = [UInt8](repeating: 0, count: w * h * 4)
        for i in 0..<w {
            let diag1 = (i * w + i) * 4
            let diag2 = (i * w + (w - 1 - i)) * 4
            sparse[diag1 + 3] = 255
            sparse[diag2 + 3] = 255
        }
        let sparseMetrics = sparse.withUnsafeBufferPointer { buf in
            DockIconNormalizer.analyzeRGBA(width: w, height: h, rgba: buf)
        }
        XCTAssertNotNil(sparseMetrics)
        XCTAssertGreaterThan(sparseMetrics?.targetFraction ?? 0, fullMetrics?.targetFraction ?? 1)
    }

    func testAppLanguageResolution() {
        XCTAssertEqual(AppLanguage.from("zh"), .zh)
        XCTAssertEqual(AppLanguage.from("en"), .en)
        XCTAssertEqual(AppLanguage.from(nil), .system)
        XCTAssertFalse(AppLanguage.zh.resolvedIsEnglish(preferredLanguages: ["en-US"]))
        XCTAssertTrue(AppLanguage.en.resolvedIsEnglish(preferredLanguages: ["zh-Hans-CN"]))
        XCTAssertTrue(AppLanguage.system.resolvedIsEnglish(preferredLanguages: ["en-SG", "zh-Hans"]))
        XCTAssertFalse(AppLanguage.system.resolvedIsEnglish(preferredLanguages: ["zh-Hans-SG", "en-SG"]))
    }
}
