import SwiftUI

/// Name, status line and chevron of a device card. Drawn inside the card's header button.
struct DeviceCardHeader: View {
    let status: DeviceStatus

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var pulse = false

    private var shouldPulse: Bool { status.isBreathing && !reduceMotion }

    /// Diameter of the status dot.
    private let dotSize: CGFloat = 6

    private var nameColor: Color {
        status.isAvailable ? .primary : .secondary
    }

    private var subtitleColor: Color {
        status.warnText ? .orange : .secondary
    }

    /// Name lines: one line normally, wrap at accessibility text sizes so the name stays readable.
    private var nameLineLimit: Int {
        dynamicTypeSize.isAccessibilitySize ? 3 : 1
    }

    /// Tile beside the text normally; tile above the text at accessibility sizes, for width.
    private var tileTextLayout: AnyLayout {
        dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: Theme.Spacing.s))
            : AnyLayout(HStackLayout(spacing: Theme.Spacing.m))
    }

    var body: some View {
        HStack(spacing: Theme.Spacing.m) {
            tileTextLayout {
                DeviceIconTile(tone: status.tone, symbolName: status.device.symbolName)
                nameAndStatus
            }
            Spacer(minLength: Theme.Spacing.s)
        }
        .frame(minHeight: Theme.Size.hit)
        .contentShape(Rectangle())
    }

    private var nameAndStatus: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.xxs) {
            Text(status.device.displayName)
                .font(.headline)
                .foregroundStyle(nameColor)
                .lineLimit(nameLineLimit)
                .multilineTextAlignment(.leading)
            HStack(spacing: Theme.Spacing.xs) {
                Circle()
                    .fill(status.dotStyle)
                    .frame(width: dotSize, height: dotSize)
                    .opacity(shouldPulse && pulse ? 0.32 : 1)
                    .animation(
                        shouldPulse
                            ? .easeInOut(duration: 0.95).repeatForever(autoreverses: true)
                            : nil,
                        value: pulse
                    )
                    .onAppear { pulse = shouldPulse }
                    .onChange(of: shouldPulse) { pulse = $0 }
                    .accessibilityHidden(true)
                Text(status.subtitle)
                    .font(.subheadline)
                    .foregroundStyle(subtitleColor)
                    .lineLimit(2)
                    .multilineTextAlignment(.leading)
            }
        }
    }
}
