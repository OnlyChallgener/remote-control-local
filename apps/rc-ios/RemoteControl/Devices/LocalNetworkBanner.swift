import SwiftUI

/// Local Network access is denied: LAN computers cannot be found and same-network direct
/// paths fail. iOS asks only once, so point to Settings. Content layer: a solid surface card.
struct LocalNetworkBanner: View {
    let onOpenSettings: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.m) {
            Label {
                Text("没有本地网络权限：局域网里的电脑不会出现，同一网络下也无法直连。请在「设置 › 隐私与安全性 › 本地网络」中打开 Remote Control。")
                    .font(.subheadline)
                    .foregroundStyle(.primary)
                    .fixedSize(horizontal: false, vertical: true)
            } icon: {
                Image(systemName: "wifi.exclamationmark")
                    .foregroundStyle(.orange)
            }
            Button(action: onOpenSettings) {
                Text("前往设置")
            }
            .buttonStyle(.bordered)
        }
        .padding(Theme.Spacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            Theme.Colors.surface,
            in: RoundedRectangle(cornerRadius: Theme.Radius.card, style: .continuous)
        )
    }
}
