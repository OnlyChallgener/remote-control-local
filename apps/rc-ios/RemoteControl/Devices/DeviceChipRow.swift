import SwiftUI

/// Path, latency and "已记住" chips of a device card.
struct DeviceChipRow: View {
    let status: DeviceStatus

    var body: some View {
        HStack(spacing: Theme.Spacing.xs) {
            if let path = status.pathChip {
                DeviceChip(text: path.text, systemImage: path.systemImage)
            }
            if let rtt = status.rttText {
                DeviceChip(
                    text: rtt,
                    systemImage: "circle.fill",
                    iconColor: status.rttColor,
                    accessibilityText: status.rttAccessibilityText
                )
            }
            if status.device.remembered {
                DeviceChip(text: "已记住", systemImage: "star.fill", iconColor: .accentColor)
            }
        }
        // The header button's accessibility label already includes path, latency and 已记住.
        .accessibilityHidden(true)
    }
}
