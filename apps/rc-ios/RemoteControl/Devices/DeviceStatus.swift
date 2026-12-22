import SwiftUI

/// Presentation derived from one `DeviceItem`: which section it belongs to, what the card
/// says about it, and what tapping the card does. Pure helpers, no side effects.
struct DeviceStatus {
    /// Overall look of the card: drives the icon tile, the status dot and text emphasis.
    enum Tone {
        case online
        case attention
        case offline
    }

    /// What tapping the card header does.
    enum TapAction {
        case agree
        case connect
        case retry
        case nothing
    }

    /// A content chip: text plus an SF Symbol.
    struct Chip {
        let text: String
        let systemImage: String
    }

    let device: DeviceItem

    // MARK: - State

    /// The computer asks to remember this device.
    var askIn: Bool { device.ask == "in" }
    /// We asked the computer to remember us and wait for its answer.
    var askOut: Bool { device.ask == "out" }
    var isChecking: Bool { device.status == "checking" }
    var isUnreachable: Bool { device.status == "unreachable" }
    var isRefused: Bool { device.status == "refused" }
    /// Online via public relay while waiting for a direct path to form.
    var isTryingDirect: Bool { device.isOnline && device.path == "public" }

    /// Listed under "可用电脑" (otherwise under "离线").
    var isAvailable: Bool { device.status != "offline" || askIn }

    /// Online or still being checked: a tap starts a session.
    var isConnectable: Bool { device.isOnline || isChecking }

    /// The status line carries a warning and is drawn in orange.
    var warnText: Bool { askIn || isUnreachable || (isRefused && !device.error.isEmpty) }

    /// Status dot pulses while checking, waiting for approval, or upgrading from public relay.
    var isBreathing: Bool { isChecking || askIn || isTryingDirect }

    var tone: Tone {
        if askIn || isChecking || isUnreachable || isRefused || isTryingDirect { return .attention }
        return device.isOnline ? .online : .offline
    }

    var tapAction: TapAction {
        if askIn { return .agree }
        if isConnectable { return .connect }
        if isRefused || isUnreachable { return .retry }
        return .nothing
    }

    /// The header shows a chevron when a tap opens a session (not when it answers a request).
    var showsChevron: Bool { tapAction == .connect }

    /// The inline "记住" button: online, not remembered and no request pending.
    var showsRememberButton: Bool {
        !askIn && !askOut && !device.remembered && device.isOnline
    }

    /// Action buttons below the header (agree/refuse, cancel, remember).
    var hasActions: Bool { askIn || askOut || showsRememberButton }

    // MARK: - Text

    /// The line under the device name. Path, latency and "已记住" have their own chips.
    var subtitle: String {
        if askIn { return "想记住这台设备 · 同意后可长期保存" }
        if askOut { return "已发送记住请求 · 等待电脑端同意" }
        if isTryingDirect { return "正在尝试直连" }
        if device.isOnline { return "在线" }
        switch device.status {
        case "checking":
            return "检测连接中…"
        case "unreachable":
            return "无法连接（点此重试）"
        case "refused":
            let reason = device.error.isEmpty ? "对方拒绝连接" : device.error
            return "\(reason)（点此重试）"
        default:
            return "离线"
        }
    }

    var accessibilityLabel: String {
        var parts: [String] = [device.displayName, subtitle]
        if let path = pathChip { parts.append(path.text) }
        if rttText != nil { parts.append(rttAccessibilityText) }
        if device.remembered { parts.append("已记住") }
        return parts.joined(separator: "，")
    }

    var accessibilityHint: String {
        switch tapAction {
        case .agree: return "同意对方记住这台设备"
        case .connect: return "连接这台电脑"
        case .retry: return "重新检测连接"
        case .nothing: return ""
        }
    }

    // MARK: - Chips

    /// Connection path chip, shown online when the subtitle does not already describe the path.
    var pathChip: Chip? {
        guard device.isOnline && (!isTryingDirect || askIn || askOut) else { return nil }
        let label = device.pathLabel
        guard !label.isEmpty else { return nil }
        return Chip(text: label, systemImage: pathSymbol)
    }

    private var pathSymbol: String {
        switch device.path {
        case "direct": return device.onLan ? "wifi" : "point.3.connected.trianglepath.dotted"
        case "relay": return "server.rack"
        case "public": return "cloud"
        default: return "wifi"
        }
    }

    /// Round-trip time chip text, shown while the computer is online and measured.
    var rttText: String? {
        guard device.isOnline && device.rttMs > 0 else { return nil }
        return "\(device.rttMs) ms"
    }

    var rttAccessibilityText: String {
        "延迟 \(device.rttMs) 毫秒"
    }

    var rttColor: Color {
        if device.rttMs < 40 { return .green }
        if device.rttMs < 120 { return .yellow }
        return .orange
    }

    var hasChips: Bool { pathChip != nil || rttText != nil || device.remembered }

    /// Something to show below the header.
    var hasFooter: Bool { hasChips || hasActions }

    // MARK: - Colors

    var dotStyle: AnyShapeStyle {
        switch tone {
        case .attention: return AnyShapeStyle(Color.orange)
        case .online: return AnyShapeStyle(Color.green)
        case .offline: return AnyShapeStyle(HierarchicalShapeStyle.tertiary)
        }
    }
}
