import Foundation
import XCTest

final class ClipboardSyncTests: XCTestCase {
    private let samplePng = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D])

    func testDecodeValidTextAndPngAndRejectInvalid() {
        let text = ClipboardPayload.decode(format: ClipboardFormat.text.rawValue, data: Data("你好 world".utf8))
        XCTAssertEqual(text, .text("你好 world"))

        let png = ClipboardPayload.decode(format: ClipboardFormat.png.rawValue, data: samplePng)
        XCTAssertEqual(png, .png(samplePng))

        // Empty, unknown format (e.g. desktop file list = 3), or corrupt PNG header must be rejected.
        XCTAssertNil(ClipboardPayload.decode(format: ClipboardFormat.text.rawValue, data: Data()))
        XCTAssertNil(ClipboardPayload.decode(format: 3, data: Data("file-list".utf8)))
        XCTAssertNil(ClipboardPayload.decode(format: ClipboardFormat.png.rawValue, data: Data("not-a-png".utf8)))
    }

    func testAutoReadAvoidsSpuriousPastePromptsWhenChangeCountUnchanged() {
        var engine = ClipboardSyncEngine(enabled: true, autoPushOnForeground: true)
        engine.syncBaseline(changeCount: 10)

        // Same changeCount -> never read UIPasteboard.
        XCTAssertFalse(engine.shouldAutoReadLocal(
            changeCount: 10, hasStrings: true, hasImages: false, isConnected: true, isForeground: true
        ))

        // New changeCount while connected & foreground with text -> allowed.
        XCTAssertTrue(engine.shouldAutoReadLocal(
            changeCount: 11, hasStrings: true, hasImages: false, isConnected: true, isForeground: true
        ))

        // New changeCount but no text or image -> skip reading.
        XCTAssertFalse(engine.shouldAutoReadLocal(
            changeCount: 11, hasStrings: false, hasImages: false, isConnected: true, isForeground: true
        ))

        // Disconnected or backgrounded -> skip reading.
        XCTAssertFalse(engine.shouldAutoReadLocal(
            changeCount: 11, hasStrings: true, hasImages: false, isConnected: false, isForeground: true
        ))
        XCTAssertFalse(engine.shouldAutoReadLocal(
            changeCount: 11, hasStrings: true, hasImages: false, isConnected: true, isForeground: false
        ))

        // Auto-push disabled -> skip automatic reading.
        engine.autoPushOnForeground = false
        XCTAssertFalse(engine.shouldAutoReadLocal(
            changeCount: 11, hasStrings: true, hasImages: false, isConnected: true, isForeground: true
        ))
    }

    func testApplyingRemotePreventsEchoLoopBackToHost() {
        var engine = ClipboardSyncEngine(enabled: true, autoPushOnForeground: true)
        engine.syncBaseline(changeCount: 5)

        let action = engine.receiveRemote(
            format: ClipboardFormat.text.rawValue,
            data: Data("from-windows".utf8),
            isForeground: true
        )
        guard case .applyNow(let payload) = action else {
            return XCTFail("Expected .applyNow, got \(action)")
        }
        XCTAssertEqual(payload, .text("from-windows"))

        // Writing to UIPasteboard bumps changeCount to 6.
        engine.recordRemoteApplied(payload, newChangeCount: 6)

        // UIPasteboard.changedNotification fires with changeCount 6 -> must NOT auto-read.
        XCTAssertFalse(engine.shouldAutoReadLocal(
            changeCount: 6, hasStrings: true, hasImages: false, isConnected: true, isForeground: true
        ))

        // Even if another observer bumps changeCount to 7 with identical content, digest blocks echo.
        XCTAssertNil(engine.prepareOutgoing(.text("from-windows"), changeCount: 7, manual: false))

        // Manual send always succeeds even for previously seen content.
        XCTAssertEqual(
            engine.prepareOutgoing(.text("from-windows"), changeCount: 7, manual: true),
            .text("from-windows")
        )
    }

    func testBackgroundRemoteIsDeferredAndFlushedOnForeground() {
        var engine = ClipboardSyncEngine(enabled: true, autoPushOnForeground: true)

        // Two remote updates arrive while backgrounded; only the newest should be kept.
        XCTAssertEqual(
            engine.receiveRemote(format: ClipboardFormat.text.rawValue, data: Data("first".utf8), isForeground: false),
            .deferUntilForeground
        )
        XCTAssertEqual(
            engine.receiveRemote(format: ClipboardFormat.png.rawValue, data: samplePng, isForeground: false),
            .deferUntilForeground
        )
        XCTAssertEqual(engine.pendingRemote, .png(samplePng))

        let flushed = engine.takePendingRemoteForForeground()
        XCTAssertEqual(flushed, .png(samplePng))
        XCTAssertNil(engine.pendingRemote)
        XCTAssertNil(engine.takePendingRemoteForForeground())
    }

    func testDisabledEngineIgnoresRemoteAndResetClearsPending() {
        var engine = ClipboardSyncEngine(enabled: false, autoPushOnForeground: true)
        XCTAssertEqual(
            engine.receiveRemote(format: ClipboardFormat.text.rawValue, data: Data("ignored".utf8), isForeground: true),
            .ignore
        )

        engine.enabled = true
        XCTAssertEqual(
            engine.receiveRemote(format: ClipboardFormat.text.rawValue, data: Data("queued".utf8), isForeground: false),
            .deferUntilForeground
        )
        engine.resetSession(currentChangeCount: 20)
        XCTAssertNil(engine.pendingRemote)
        XCTAssertEqual(engine.lastObservedChangeCount, 20)
    }

    func testSummariesAndToastsAreLocalized() {
        let text = ClipboardPayload.text("hello")
        XCTAssertEqual(text.summary(isEnglish: false), "文字（5 字）")
        XCTAssertEqual(text.summary(isEnglish: true), "Text (5 chars)")
        XCTAssertEqual(text.toastText(direction: .fromHost, isEnglish: false), "已同步电脑剪贴板文字")
        XCTAssertEqual(text.toastText(direction: .toHost, isEnglish: true), "Sent text to PC clipboard")

        let png = ClipboardPayload.png(samplePng)
        XCTAssertEqual(png.summary(isEnglish: false), "图片（1 KB）")
        XCTAssertEqual(png.summary(isEnglish: true), "Image (1 KB)")
    }
}
