import SwiftUI

/// The square icon at the leading edge of a device card.
struct DeviceIconTile: View {
    let tone: DeviceStatus.Tone
    var symbolName: String = "desktopcomputer"

    /// Glyph size inside the fixed 48 pt tile.
    private let glyphSize: CGFloat = 22

    private var tileShape: RoundedRectangle {
        RoundedRectangle(cornerRadius: Theme.Radius.tile, style: .continuous)
    }

    private var symbolColor: Color {
        switch tone {
        case .online: return .white
        case .attention: return .orange
        case .offline: return .secondary
        }
    }

    private var onlineGradient: LinearGradient {
        LinearGradient(
            colors: [Color.accentColor.opacity(0.78), Color.accentColor],
            startPoint: .topLeading,
            endPoint: .bottomTrailing
        )
    }

    var body: some View {
        Image(systemName: symbolName)
            .font(.system(size: glyphSize, weight: .semibold))
            .foregroundStyle(symbolColor)
            .frame(width: Theme.Size.deviceIcon, height: Theme.Size.deviceIcon)
            .background {
                tileFill
            }
            .accessibilityHidden(true)
    }

    @ViewBuilder
    private var tileFill: some View {
        switch tone {
        case .online:
            tileShape.fill(onlineGradient)
        case .attention:
            tileShape.fill(Color.orange.opacity(0.16))
        case .offline:
            tileShape.fill(Color.primary.opacity(0.07))
        }
    }
}
