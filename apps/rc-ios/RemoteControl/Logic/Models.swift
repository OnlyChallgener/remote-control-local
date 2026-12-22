import Foundation

/// Computer entry from the engine's `on_devices_updated` JSON.
struct DeviceItem: Identifiable, Equatable, Decodable {
    var id: String
    var shortId: String
    var name: String
    /// "desktop", "laptop", "phone", "tablet", or "" (unknown/desktop default)
    var form: String
    /// "online", "checking", "offline", "refused", "unreachable"
    var status: String
    var rttMs: Int
    /// "direct", "relay", "public", "none"
    var path: String
    var onLan: Bool
    var remembered: Bool
    var hasSelfHostedRelay: Bool
    /// "none", "in" (the computer asks to remember this device), "out" (we asked)
    var ask: String
    var error: String

    var isOnline: Bool { status == "online" }

    var symbolName: String {
        switch form {
        case "laptop": return "laptopcomputer"
        case "phone": return "iphone"
        case "tablet": return "ipad"
        default: return "desktopcomputer"
        }
    }

    var pathLabel: String {
        switch path {
        case "direct": return onLan ? "局域网直连" : "直连"
        case "relay": return "自建中转"
        case "public": return "正在尝试直连"
        default: return onLan ? "局域网" : ""
        }
    }

    var displayName: String { name.isEmpty ? shortId : name }

    enum CodingKeys: String, CodingKey {
        case id, shortId = "short_id", name, form, status, rttMs = "rtt_ms", path, onLan = "on_lan"
        case remembered, hasSelfHostedRelay = "has_self_hosted_relay", ask, error
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        shortId = try c.decodeIfPresent(String.self, forKey: .shortId) ?? ""
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        form = try c.decodeIfPresent(String.self, forKey: .form) ?? ""
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? "offline"
        rttMs = try c.decodeIfPresent(Int.self, forKey: .rttMs) ?? 0
        path = try c.decodeIfPresent(String.self, forKey: .path) ?? "none"
        onLan = try c.decodeIfPresent(Bool.self, forKey: .onLan) ?? false
        remembered = try c.decodeIfPresent(Bool.self, forKey: .remembered) ?? false
        hasSelfHostedRelay = try c.decodeIfPresent(Bool.self, forKey: .hasSelfHostedRelay) ?? false
        ask = try c.decodeIfPresent(String.self, forKey: .ask) ?? "none"
        error = try c.decodeIfPresent(String.self, forKey: .error) ?? ""
    }
}

/// One self-hosted relay from the devices JSON; `primary` marks the one set as 首选.
struct OwnRelay: Identifiable, Equatable, Decodable {
    /// The relay's first URL, what `rc_set_primary_relay` takes.
    var url: String
    var host: String
    var primary: Bool

    var id: String { url }

    enum CodingKeys: String, CodingKey { case url, host, primary }

    init(url: String, host: String, primary: Bool) {
        self.url = url
        self.host = host
        self.primary = primary
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        url = try c.decodeIfPresent(String.self, forKey: .url) ?? ""
        host = try c.decodeIfPresent(String.self, forKey: .host) ?? ""
        primary = try c.decodeIfPresent(Bool.self, forKey: .primary) ?? false
    }
}

struct DevicesPayload: Decodable {
    var deviceId: String
    var ownRelayCount: Int
    var ownRelays: [OwnRelay]
    var devices: [DeviceItem]

    enum CodingKeys: String, CodingKey {
        case deviceId = "device_id", ownRelayCount = "own_relay_count", ownRelays = "own_relays", devices
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        deviceId = try c.decodeIfPresent(String.self, forKey: .deviceId) ?? ""
        ownRelayCount = try c.decodeIfPresent(Int.self, forKey: .ownRelayCount) ?? 0
        ownRelays = (try? c.decodeIfPresent([OwnRelay].self, forKey: .ownRelays)) ?? []
        devices = try c.decodeIfPresent([DeviceItem].self, forKey: .devices) ?? []
    }
}

/// A window running on the computer, from `on_windows`. `rx`…`rh` are its bounds on its
/// monitor as fractions (0…1).
struct RunningWindowItem: Identifiable, Equatable, Decodable {
    var hwnd: UInt64
    var appKey: String
    var appName: String
    var title: String
    var monitor: Int
    var minimized: Bool
    var rx: Double
    var ry: Double
    var rw: Double
    var rh: Double

    var id: UInt64 { hwnd }
    var hasBounds: Bool { rw > 0.02 && rh > 0.02 }
    /// The app name, else the title, else 窗口.
    var displayApp: String {
        if !appName.isEmpty { return appName }
        return title.isEmpty ? "窗口" : title
    }

    enum CodingKeys: String, CodingKey {
        case hwnd, appKey = "app_key", appName = "app_name", title, monitor, minimized, rx, ry, rw, rh
    }

    init(hwnd: UInt64, appKey: String, appName: String, title: String, monitor: Int = 0, minimized: Bool = false) {
        self.hwnd = hwnd
        self.appKey = appKey
        self.appName = appName
        self.title = title
        self.monitor = monitor
        self.minimized = minimized
        rx = 0
        ry = 0
        rw = 0
        rh = 0
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        hwnd = try c.decodeIfPresent(UInt64.self, forKey: .hwnd) ?? 0
        appKey = try c.decodeIfPresent(String.self, forKey: .appKey) ?? ""
        appName = try c.decodeIfPresent(String.self, forKey: .appName) ?? ""
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        monitor = try c.decodeIfPresent(Int.self, forKey: .monitor) ?? 0
        minimized = try c.decodeIfPresent(Bool.self, forKey: .minimized) ?? false
        rx = Self.unit(try c.decodeIfPresent(Double.self, forKey: .rx))
        ry = Self.unit(try c.decodeIfPresent(Double.self, forKey: .ry))
        rw = Self.unit(try c.decodeIfPresent(Double.self, forKey: .rw))
        rh = Self.unit(try c.decodeIfPresent(Double.self, forKey: .rh))
    }

    private static func unit(_ v: Double?) -> Double { min(max(v ?? 0, 0), 1) }

    /// Window title without the app name the title usually ends with ("Doc - Word" -> "Doc");
    /// empty when nothing but the app name is left. Same rule as Android's HubScreen.kt.
    static func cleanSubtitle(title rawTitle: String, appName: String) -> String {
        let t = rawTitle.trimmingCharacters(in: .whitespaces)
        let app = appName.trimmingCharacters(in: .whitespaces)
        if t.isEmpty || t.caseInsensitiveCompare(app) == .orderedSame { return "" }
        var suffixes: [String] = []
        suffixes.append(" - " + app)
        suffixes.append(" — " + app)
        suffixes.append(" – " + app)
        suffixes.append(" | " + app)
        suffixes.append(" - Visual Studio Code")
        suffixes.append(" - Google Chrome")
        suffixes.append(" - Microsoft Edge")
        suffixes.append(" — Mozilla Firefox")
        var cleaned = t
        for suffix in suffixes {
            if cleaned.count > suffix.count, cleaned.lowercased().hasSuffix(suffix.lowercased()) {
                cleaned = String(cleaned.dropLast(suffix.count)).trimmingCharacters(in: .whitespaces)
                break
            }
        }
        return cleaned.caseInsensitiveCompare(app) == .orderedSame ? "" : cleaned
    }
}

/// `WatchWindows` controls the host's polling and thumbnail capture work.
enum WindowWatchMode: Int {
    case off = 0
    case list = 1
    case full = 2
}

enum VirtualDisplayDriverStatus: Int {
    case notInstalled = 0
    case installing = 1
    case installed = 2
    case failed = 3
}

enum VirtualDisplayKind: Int {
    case none = 0
    case persistent = 1
    case temporary = 2
    case automatic = 3

    var title: String? {
        switch self {
        case .none: return nil
        case .persistent: return "常驻"
        case .temporary: return "临时"
        case .automatic: return "自动"
        }
    }
}

/// Picture presets chosen in the fullscreen 更多 menu; 0 means 自动 everywhere.
struct QualityPrefs: Equatable {
    /// 0 自动, 1 原生, else the short side (1440 / 1080 / 720).
    var resPreset = 0
    /// 0 自动, else 30 / 60 / 120 / 144.
    var fpsPreset = 0
    /// 0 自动, else the cap in Mbps (10 / 20 / 40 / 80).
    var mbpsPreset = 0

    struct Option: Identifiable {
        let value: Int
        let label: String
        var id: Int { value }
    }

    static let resOptions: [Option] = [
        Option(value: 0, label: "自动"),
        Option(value: 1, label: "原生"),
        Option(value: 1440, label: "1440p"),
        Option(value: 1080, label: "1080p"),
        Option(value: 720, label: "720p"),
    ]
    static let fpsOptions: [Option] = [
        Option(value: 0, label: "自动"),
        Option(value: 30, label: "30 fps"),
        Option(value: 60, label: "60 fps"),
        Option(value: 120, label: "120 fps"),
        Option(value: 144, label: "144 fps"),
    ]
    static let mbpsOptions: [Option] = [
        Option(value: 0, label: "自动"),
        Option(value: 10, label: "10M"),
        Option(value: 20, label: "20M"),
        Option(value: 40, label: "40M"),
        Option(value: 80, label: "80M"),
    ]

    /// Drops values that are not one of the presets (old or edited preferences).
    func sanitized() -> QualityPrefs {
        var q = self
        if !Self.resOptions.contains(where: { $0.value == q.resPreset }) { q.resPreset = 0 }
        if !Self.fpsOptions.contains(where: { $0.value == q.fpsPreset }) { q.fpsPreset = 0 }
        if !Self.mbpsOptions.contains(where: { $0.value == q.mbpsPreset }) { q.mbpsPreset = 0 }
        return q
    }

    /// What `rc_set_quality` gets, as on Android (RcViewModel.sendHostQualityNow).
    struct HostRequest: Equatable {
        var fitW: Int
        var fitH: Int
        var shortSide: Int
        var fps: Int
        var kbps: Int
        var autoFps: Bool
    }

    /// The small live preview on the hub.
    static let hubPreview = HostRequest(fitW: 0, fitH: 0, shortSide: 720, fps: 15, kbps: 1500, autoFps: false)

    var hostRequest: HostRequest {
        var fitW = 0
        var fitH = 0
        var shortSide = 0
        switch resPreset {
        case 0:
            // Native up to 4K; the host steps down on weak links.
            fitW = 3840
            fitH = 2160
        case 1:
            break // native, never stepped down
        default:
            shortSide = min(max(resPreset, 480), 2160)
        }
        let autoFps = fpsPreset == 0
        let fps = autoFps ? 60 : min(max(fpsPreset, 15), 240)
        let kbps = mbpsPreset <= 0 ? 0 : mbpsPreset * 1000
        return HostRequest(fitW: fitW, fitH: fitH, shortSide: shortSide, fps: fps, kbps: kbps, autoFps: autoFps)
    }
}

enum NetworkCheckLevel: String, Decodable {
    case ok, info, warn, error
}

struct NetworkCheckItem: Identifiable, Equatable, Decodable {
    var id: String
    var level: NetworkCheckLevel
    var title: String
    var value: String
    var detail: String

    enum CodingKeys: String, CodingKey { case id, level, title, value, detail }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? UUID().uuidString
        level = (try? c.decodeIfPresent(NetworkCheckLevel.self, forKey: .level)) ?? .info
        title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
        value = try c.decodeIfPresent(String.self, forKey: .value) ?? ""
        detail = try c.decodeIfPresent(String.self, forKey: .detail) ?? ""
    }
}

/// Result of `rc_diagnose_network`.
struct NetworkCheckReport: Equatable, Decodable {
    var ok: Bool
    var level: NetworkCheckLevel
    var summary: String
    var elapsedMs: Int
    var checks: [NetworkCheckItem]
    var plainText: String

    enum CodingKeys: String, CodingKey {
        case ok, level, summary, elapsedMs = "elapsed_ms", checks, plainText = "plain_text"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        ok = try c.decodeIfPresent(Bool.self, forKey: .ok) ?? false
        level = (try? c.decodeIfPresent(NetworkCheckLevel.self, forKey: .level)) ?? .error
        summary = try c.decodeIfPresent(String.self, forKey: .summary) ?? ""
        elapsedMs = try c.decodeIfPresent(Int.self, forKey: .elapsedMs) ?? 0
        checks = try c.decodeIfPresent([NetworkCheckItem].self, forKey: .checks) ?? []
        plainText = try c.decodeIfPresent(String.self, forKey: .plainText) ?? ""
    }
}

enum NetworkCheckPhase: Equatable {
    case idle
    case running
    case done(NetworkCheckReport)
    case failed(String)
}

/// What the network check needs from the device; field names follow the engine's
/// `AndroidNetInfo` (`android_version` carries the iOS version).
struct NetEnvInfo: Encodable, Equatable {
    var transport: String
    var hasVpn: Bool
    var hasInternet: Bool
    var localV4: [String]
    var localV6: [String]
    var deviceModel: String
    var osVersion: String
    var appVersion: String
    var lang: String = "zh"

    enum CodingKeys: String, CodingKey {
        case transport, hasVpn = "has_vpn", hasInternet = "has_internet", localV4 = "local_v4"
        case localV6 = "local_v6", deviceModel = "device_model", osVersion = "android_version"
        case appVersion = "app_version", lang
    }
}

struct MonitorInfo: Identifiable, Equatable, Decodable {
    var index: Int
    var name: String
    var x: Int
    var y: Int
    var width: Int
    var height: Int
    var primary: Bool
    var rotation: Int
    var displayID: String
    var hz: Int
    var isVirtual: Bool
    var kind: VirtualDisplayKind
    var slot: Int

    var id: String { displayID.isEmpty ? "index:\(index)" : "display:\(displayID)" }

    var title: String {
        if isVirtual { return "虚拟屏 \(slot > 0 ? slot : index + 1)" }
        return primary ? "主屏 \(index + 1)" : "屏幕 \(index + 1)"
    }

    var detail: String {
        var parts = ["\(width)×\(height)", "\(hz) Hz"]
        if let kind = kind.title { parts.append(kind) }
        return parts.joined(separator: " · ")
    }

    var shortRes: String {
        let s = min(width, height)
        if s >= 2160 { return "4K" }
        return s > 0 ? "\(s)p" : ""
    }

    enum CodingKeys: String, CodingKey {
        case index, name, x, y, width, height, primary, rotation, hz, kind, slot
        case displayID = "id", isVirtual = "is_virtual"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        index = try c.decodeIfPresent(Int.self, forKey: .index) ?? 0
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        x = try c.decodeIfPresent(Int.self, forKey: .x) ?? 0
        y = try c.decodeIfPresent(Int.self, forKey: .y) ?? 0
        width = try c.decodeIfPresent(Int.self, forKey: .width) ?? 0
        height = try c.decodeIfPresent(Int.self, forKey: .height) ?? 0
        primary = try c.decodeIfPresent(Bool.self, forKey: .primary) ?? false
        rotation = try c.decodeIfPresent(Int.self, forKey: .rotation) ?? 0
        displayID = try c.decodeIfPresent(String.self, forKey: .displayID) ?? ""
        hz = try c.decodeIfPresent(Int.self, forKey: .hz) ?? 60
        isVirtual = try c.decodeIfPresent(Bool.self, forKey: .isVirtual) ?? false
        kind = VirtualDisplayKind(rawValue: try c.decodeIfPresent(Int.self, forKey: .kind) ?? 0) ?? .none
        slot = try c.decodeIfPresent(Int.self, forKey: .slot) ?? 0
    }
}

struct PasteResponse: Decodable {
    var ok: Bool
    var message: String

    enum CodingKeys: String, CodingKey { case ok, message }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        ok = try c.decodeIfPresent(Bool.self, forKey: .ok) ?? false
        message = try c.decodeIfPresent(String.self, forKey: .message) ?? "解析失败"
    }
}

/// LAN discovery targets for one IPv4 interface. iOS drops broadcasts unless the app has the
/// multicast entitlement (which needs Apple's approval), so besides the broadcast address the
/// app asks every host of the subnet directly; unicast only needs the local network permission.
enum Subnet {
    /// Largest sweep, in hosts. Bigger subnets fall back to the /24 around this device.
    static let maxHosts = 510

    static func targets(address: UInt32, netmask: UInt32) -> [UInt32] {
        var mask = netmask
        var hostCount = Int(~mask)
        if mask == 0 || hostCount > maxHosts + 1 {
            mask = 0xFFFF_FF00
            hostCount = 255
        }
        guard hostCount >= 2 else { return [] }
        let network = address & mask
        let broadcast = network | ~mask
        var out: [UInt32] = [broadcast]
        out.reserveCapacity(hostCount)
        var h = network &+ 1
        while h < broadcast {
            if h != address { out.append(h) }
            h &+= 1
        }
        return out
    }

    static func dotted(_ a: UInt32) -> String {
        "\((a >> 24) & 0xFF).\((a >> 16) & 0xFF).\((a >> 8) & 0xFF).\(a & 0xFF)"
    }
}

/// Intensity tier for tactile feedback across touch gestures, keys/wheels, and UI controls.
enum HapticLevel: String, CaseIterable, Codable, Equatable {
    case off, light, medium, strong

    func next() -> HapticLevel {
        switch self {
        case .off: return .light
        case .light: return .medium
        case .medium: return .strong
        case .strong: return .off
        }
    }

    func label(isEnglish: Bool) -> String {
        switch self {
        case .off: return isEnglish ? "Off" : "无"
        case .light: return isEnglish ? "Light" : "轻"
        case .medium: return isEnglish ? "Medium" : "中"
        case .strong: return isEnglish ? "Strong" : "强"
        }
    }
}

/// User preferences for touch ripples, haptics, and floating wheel controls.
struct FeedbackPrefs: Equatable, Codable {
    var trackpadRipple: Bool = true
    var trackpadHaptic: HapticLevel = .medium
    var directRipple: Bool = true
    var directHaptic: HapticLevel = .medium
    var keyboardWheelHaptic: HapticLevel = .medium
    var uiHaptic: HapticLevel = .medium
    var showScrollWheel: Bool = true
    var showPanWheel: Bool = true

    static let defaults = FeedbackPrefs()

    var isDefault: Bool { self == Self.defaults }

    init(
        trackpadRipple: Bool = true,
        trackpadHaptic: HapticLevel = .medium,
        directRipple: Bool = true,
        directHaptic: HapticLevel = .medium,
        keyboardWheelHaptic: HapticLevel = .medium,
        uiHaptic: HapticLevel = .medium,
        showScrollWheel: Bool = true,
        showPanWheel: Bool = true
    ) {
        self.trackpadRipple = trackpadRipple
        self.trackpadHaptic = trackpadHaptic
        self.directRipple = directRipple
        self.directHaptic = directHaptic
        self.keyboardWheelHaptic = keyboardWheelHaptic
        self.uiHaptic = uiHaptic
        self.showScrollWheel = showScrollWheel
        self.showPanWheel = showPanWheel
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        trackpadRipple = try c.decodeIfPresent(Bool.self, forKey: .trackpadRipple) ?? true
        trackpadHaptic = try c.decodeIfPresent(HapticLevel.self, forKey: .trackpadHaptic) ?? .medium
        directRipple = try c.decodeIfPresent(Bool.self, forKey: .directRipple) ?? true
        directHaptic = try c.decodeIfPresent(HapticLevel.self, forKey: .directHaptic) ?? .medium
        keyboardWheelHaptic = try c.decodeIfPresent(HapticLevel.self, forKey: .keyboardWheelHaptic) ?? .medium
        uiHaptic = try c.decodeIfPresent(HapticLevel.self, forKey: .uiHaptic) ?? .medium
        showScrollWheel = try c.decodeIfPresent(Bool.self, forKey: .showScrollWheel) ?? true
        showPanWheel = try c.decodeIfPresent(Bool.self, forKey: .showPanWheel) ?? true
    }
}
