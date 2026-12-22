import Foundation

/// Wire clipboard formats matching `crates/rc-android/src/clipboard.rs` and Windows `clipboard.rs`.
enum ClipboardFormat: UInt8, Equatable, Sendable {
    case text = 1
    case png = 2
}

enum ClipboardSyncLimits {
    /// Largest UTF-8 text payload (16 MiB).
    static let maxTextBytes = 16 * 1024 * 1024
    /// Largest wire transfer payload (64 MiB).
    static let maxTransferBytes = 64 * 1024 * 1024
    /// Largest image pixel count accepted for encoding (40 MP).
    static let maxImagePixels = 40_000_000
}

enum ClipboardSyncDirection: Equatable, Sendable {
    case fromHost
    case toHost
}

struct ClipboardSyncStatus: Equatable, Sendable {
    let direction: ClipboardSyncDirection
    let summary: String
    let timestamp: Date

    /// `host` names the computer in English: PC, or Mac for a Mac host.
    func label(isEnglish: Bool, host: String = "PC") -> String {
        switch direction {
        case .fromHost:
            return isEnglish ? "From \(host) · \(summary)" : "来自电脑 · \(summary)"
        case .toHost:
            return isEnglish ? "Sent to \(host) · \(summary)" : "已发到电脑 · \(summary)"
        }
    }
}

/// Normalized clipboard payload ready for wire transport or local pasteboard application.
enum ClipboardPayload: Equatable, Sendable {
    case text(String)
    case png(Data)

    private static let pngSignature: [UInt8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]

    var format: ClipboardFormat {
        switch self {
        case .text: return .text
        case .png: return .png
        }
    }

    var wireData: Data {
        switch self {
        case .text(let s): return Data(s.utf8)
        case .png(let data): return data
        }
    }

    var byteCount: Int {
        switch self {
        case .text(let s): return s.utf8.count
        case .png(let data): return data.count
        }
    }

    var isValidForWire: Bool {
        switch self {
        case .text(let s):
            let len = s.utf8.count
            return len > 0 && len <= ClipboardSyncLimits.maxTextBytes
        case .png(let data):
            return Self.isValidPngData(data) && data.count <= ClipboardSyncLimits.maxTransferBytes
        }
    }

    /// Stable FNV-1a 64-bit content fingerprint (includes format discriminator) for loop prevention.
    var digest: UInt64 {
        var hash: UInt64 = 14_695_981_039_346_656_037
        let prime: UInt64 = 1_099_511_628_211
        hash ^= UInt64(format.rawValue)
        hash &*= prime
        switch self {
        case .text(let s):
            for byte in s.utf8 {
                hash ^= UInt64(byte)
                hash &*= prime
            }
        case .png(let data):
            for byte in data {
                hash ^= UInt64(byte)
                hash &*= prime
            }
        }
        return hash
    }

    static func isValidPngData(_ data: Data) -> Bool {
        guard data.count >= pngSignature.count else { return false }
        return data.prefix(pngSignature.count).elementsEqual(pngSignature)
    }

    static func decode(format rawFormat: UInt8, data: Data) -> ClipboardPayload? {
        guard let format = ClipboardFormat(rawValue: rawFormat), !data.isEmpty else { return nil }
        switch format {
        case .text:
            guard data.count <= ClipboardSyncLimits.maxTextBytes else { return nil }
            let text = String(decoding: data, as: UTF8.self)
            guard !text.isEmpty else { return nil }
            return .text(text)
        case .png:
            guard data.count <= ClipboardSyncLimits.maxTransferBytes, isValidPngData(data) else { return nil }
            return .png(data)
        }
    }

    func summary(isEnglish: Bool) -> String {
        switch self {
        case .text(let s):
            let count = s.count
            return isEnglish ? "Text (\(count) chars)" : "文字（\(count) 字）"
        case .png(let data):
            let sizeText = Self.formatByteSize(data.count)
            return isEnglish ? "Image (\(sizeText))" : "图片（\(sizeText)）"
        }
    }

    /// `host` names the computer in English: PC, or Mac for a Mac host.
    func toastText(direction: ClipboardSyncDirection, isEnglish: Bool, host: String = "PC") -> String {
        switch (direction, self) {
        case (.fromHost, .text):
            return isEnglish ? "Synced text from \(host) clipboard" : "已同步电脑剪贴板文字"
        case (.fromHost, .png):
            return isEnglish ? "Synced image from \(host) clipboard" : "已同步电脑剪贴板图片"
        case (.toHost, .text):
            return isEnglish ? "Sent text to \(host) clipboard" : "已发送文字到电脑剪贴板"
        case (.toHost, .png):
            return isEnglish ? "Sent image to \(host) clipboard" : "已发送图片到电脑剪贴板"
        }
    }

    private static func formatByteSize(_ bytes: Int) -> String {
        if bytes >= 1024 * 1024 {
            let mb = Double(bytes) / (1024.0 * 1024.0)
            return String(format: "%.1f MB", mb)
        }
        let kb = max(1, (bytes + 1023) / 1024)
        return "\(kb) KB"
    }
}

enum ClipboardRemoteAction: Equatable, Sendable {
    case ignore
    case deferUntilForeground
    case applyNow(ClipboardPayload)
}

/// Pure state machine for iOS bidirectional clipboard sync.
///
/// Key guarantees:
/// 1. Never triggers a read of `UIPasteboard` unless `changeCount` actually changed (zero
///    spurious iOS 16+ paste permission prompts).
/// 2. Tracks both `changeCount` and content digest so applying a remote payload never loops
///    back to the host.
/// 3. Defers remote payloads that arrive while backgrounded (when iOS restricts pasteboard
///    writes) and flushes the newest one immediately upon returning to the foreground.
struct ClipboardSyncEngine: Equatable, Sendable {
    var enabled: Bool
    var autoPushOnForeground: Bool

    private(set) var lastObservedChangeCount: Int?
    private(set) var lastRemoteDigest: UInt64?
    private(set) var lastPushedDigest: UInt64?
    private(set) var pendingRemote: ClipboardPayload?

    init(enabled: Bool = true, autoPushOnForeground: Bool = true) {
        self.enabled = enabled
        self.autoPushOnForeground = autoPushOnForeground
    }

    /// Records the current pasteboard changeCount without reading its content.
    mutating func syncBaseline(changeCount: Int) {
        lastObservedChangeCount = changeCount
    }

    /// Resets per-session dedup and deferred state when a session starts or ends.
    mutating func resetSession(currentChangeCount: Int?) {
        pendingRemote = nil
        lastRemoteDigest = nil
        lastPushedDigest = nil
        if let currentChangeCount {
            lastObservedChangeCount = currentChangeCount
        }
    }

    /// Whether the app should inspect `UIPasteboard` automatically right now.
    /// Checking `changeCount`, `hasStrings`, and `hasImages` never shows an iOS paste prompt.
    func shouldAutoReadLocal(
        changeCount: Int,
        hasStrings: Bool,
        hasImages: Bool,
        isConnected: Bool,
        isForeground: Bool
    ) -> Bool {
        guard enabled, autoPushOnForeground, isConnected, isForeground else { return false }
        guard hasStrings || hasImages else { return false }
        if let last = lastObservedChangeCount, last == changeCount {
            return false
        }
        return true
    }

    /// Validates and deduplicates a local payload before sending it to the host.
    /// When `manual` is true (e.g. explicit PasteButton / Send Now), dedup against previous
    /// sends is bypassed so the user can always re-send on demand.
    mutating func prepareOutgoing(_ payload: ClipboardPayload, changeCount: Int, manual: Bool) -> ClipboardPayload? {
        lastObservedChangeCount = changeCount
        guard payload.isValidForWire else { return nil }
        let digest = payload.digest
        if !manual {
            guard enabled else { return nil }
            if digest == lastRemoteDigest || digest == lastPushedDigest {
                return nil
            }
        }
        lastPushedDigest = digest
        return payload
    }

    /// Handles a clipboard payload received from the connected Windows host.
    mutating func receiveRemote(format: UInt8, data: Data, isForeground: Bool) -> ClipboardRemoteAction {
        guard enabled else { return .ignore }
        guard let payload = ClipboardPayload.decode(format: format, data: data) else { return .ignore }
        let digest = payload.digest
        if digest == lastRemoteDigest {
            return .ignore
        }
        if !isForeground {
            pendingRemote = payload
            return .deferUntilForeground
        }
        pendingRemote = nil
        return .applyNow(payload)
    }

    /// Must be called immediately after writing a remote payload into `UIPasteboard.general`.
    mutating func recordRemoteApplied(_ payload: ClipboardPayload, newChangeCount: Int) {
        lastObservedChangeCount = newChangeCount
        lastRemoteDigest = payload.digest
        pendingRemote = nil
    }

    /// Returns any remote payload that arrived while the app was in the background.
    mutating func takePendingRemoteForForeground() -> ClipboardPayload? {
        guard enabled, let pending = pendingRemote else {
            pendingRemote = nil
            return nil
        }
        pendingRemote = nil
        if pending.digest == lastRemoteDigest {
            return nil
        }
        return pending
    }
}
