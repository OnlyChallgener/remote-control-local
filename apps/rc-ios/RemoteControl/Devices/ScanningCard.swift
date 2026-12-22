import SwiftUI

/// Empty state of the "可用电脑" section. Shows a spinner only while a LAN scan can actually
/// find something. Content layer: a solid surface card.
struct ScanningCard: View {
    enum Kind {
        /// Nothing known yet; the engine scans the LAN.
        case scanning
        /// The remembered computers are all offline; the scan goes on.
        case nothingOnline
        /// No Wi-Fi or Ethernet address: there is no LAN to scan.
        case noLan
        /// Local Network access is denied.
        case lanDenied
        /// The engine did not start.
        case engineDown
    }

    var state: Kind = .scanning
    let hint: String
    let onAdd: () -> Void

    private var title: String {
        switch state {
        case .scanning: return "正在扫描局域网内的电脑…"
        case .nothingOnline: return "暂无在线电脑"
        case .noLan: return "当前无可用局域网，无法扫描本地电脑"
        case .lanDenied: return "没有本地网络权限，无法发现局域网电脑"
        case .engineDown: return "连接服务未能启动"
        }
    }

    var body: some View {
        VStack(spacing: Theme.Spacing.m) {
            if state == .scanning {
                ProgressView()
                    .controlSize(.large)
            } else {
                Image(systemName: state == .engineDown ? "exclamationmark.triangle" : "desktopcomputer")
                    .font(.largeTitle)
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
            }
            Text(title)
                .font(.headline)
            Text(hint)
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Button(action: onAdd) {
                Label("添加电脑或中转", systemImage: "plus")
            }
            .buttonStyle(.bordered)
            .padding(.top, Theme.Spacing.xxs)
        }
        .multilineTextAlignment(.center)
        .padding(.vertical, Theme.Spacing.xxl)
        .padding(.horizontal, Theme.Spacing.xl)
        .frame(maxWidth: .infinity)
        .background(
            Theme.Colors.surface,
            in: RoundedRectangle(cornerRadius: Theme.Radius.card, style: .continuous)
        )
    }
}
