import SwiftUI
import UIKit

/// One running window on the hub: a full-bleed thumbnail (or the app's tinted backdrop while
/// minimized or loading) with a pill naming the app and window. Content layer, so no glass.
struct WindowCard: View {
    let window: RunningWindowItem
    let icon: UIImage?
    let thumb: UIImage?
    let selected: Bool
    let action: () -> Void

    @Environment(\.colorScheme) private var colorScheme

    private static let radius: CGFloat = 15

    var body: some View {
        Button(action: action) {
            ZStack(alignment: .bottomLeading) {
                backdrop
                LinearGradient(colors: [.clear, .black.opacity(0.22)], startPoint: .center, endPoint: .bottom)
                    .allowsHitTesting(false)
                namePill
                    .padding(7)
            }
            .aspectRatio(16 / 10.8, contentMode: .fit)
            .overlay(alignment: .topTrailing) {
                if window.minimized {
                    Text("已最小化")
                        .font(.caption2.weight(.medium))
                        .foregroundStyle(.white.opacity(0.85))
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2)
                        .background(Color.black.opacity(0.6), in: Capsule())
                        .padding(6)
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: Self.radius, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: Self.radius, style: .continuous)
                    .strokeBorder(borderColor, lineWidth: selected ? 2 : 0.75)
            }
            .contentShape(RoundedRectangle(cornerRadius: Self.radius, style: .continuous))
        }
        .buttonStyle(PressScaleStyle())
        .accessibilityLabel(accessibilityName)
        .accessibilityValue(window.minimized ? "已最小化" : "")
        .accessibilityHint(selected ? "再轻点一次全屏进入" : "切到前台，在桌面预览里查看")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    @ViewBuilder
    private var backdrop: some View {
        if let thumb {
            Color.clear
                .overlay(alignment: .top) {
                    Image(uiImage: thumb)
                        .resizable()
                        .scaledToFill()
                        .opacity(window.minimized ? 0.62 : 1)
                        .accessibilityIgnoresInvertColors()
                }
                .clipped()
                .accessibilityHidden(true)
        } else {
            let v = AppVisual.of(window.appKey)
            ZStack {
                (colorScheme == .dark ? Color(white: 0.09) : Color(white: 0.93))
                RadialGradient(
                    colors: [v.top.opacity(colorScheme == .dark ? 0.28 : 0.16), .clear],
                    center: UnitPoint(x: 0.5, y: 0.38),
                    startRadius: 0,
                    endRadius: 160
                )
                AppIconTile(appKey: window.appKey, icon: icon, size: 36, radius: 10)
                    .padding(.bottom, 14)
            }
        }
    }

    private var namePill: some View {
        HStack(spacing: 5) {
            AppIconTile(appKey: window.appKey, icon: icon, size: 16, radius: 4)
            pillText
                .font(.caption)
                .lineLimit(1)
        }
        .padding(.leading, 5)
        .padding(.trailing, 8)
        .padding(.vertical, 4)
        .background(Color(red: 0.094, green: 0.102, blue: 0.133).opacity(0.67), in: Capsule())
        .overlay { Capsule().strokeBorder(Color.white.opacity(0.19), lineWidth: 0.6) }
    }

    private var subtitle: String {
        RunningWindowItem.cleanSubtitle(title: window.title, appName: window.appName)
    }

    private var pillText: Text {
        let app = styledText(Text(window.displayApp).fontWeight(.semibold), color: .white)
        guard !subtitle.isEmpty else { return app }
        let dot = styledText(Text(" · "), color: .white.opacity(0.4))
        let rest = styledText(Text(subtitle), color: .white.opacity(0.82))
        return Text("\(app)\(dot)\(rest)")
    }

    private func styledText(_ text: Text, color: Color) -> Text {
        if #available(iOS 17.0, *) {
            return text.foregroundStyle(color)
        }
        return text.foregroundColor(color)
    }

    private var accessibilityName: String {
        subtitle.isEmpty ? window.displayApp : "\(window.displayApp)，\(subtitle)"
    }

    private var borderColor: Color {
        if selected { return Color.accentColor }
        return colorScheme == .dark ? Color.white.opacity(0.14) : Color.black.opacity(0.09)
    }
}

/// Slight press-in for cards and dock tiles.
struct PressScaleStyle: ButtonStyle {
    var pressedScale: CGFloat = 0.965
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed && !reduceMotion ? pressedScale : 1)
            .animation(Theme.Motion.quick, value: configuration.isPressed)
    }
}

/// Apps with open windows, counted, in the order their first window appears.
struct DockApp: Identifiable, Equatable {
    let appKey: String
    let appName: String
    let count: Int
    var id: String { appKey }

    static func groups(_ windows: [RunningWindowItem]) -> [DockApp] {
        var order: [String] = []
        var names: [String: String] = [:]
        var counts: [String: Int] = [:]
        for w in windows {
            if counts[w.appKey] == nil {
                order.append(w.appKey)
                names[w.appKey] = w.displayApp
            }
            counts[w.appKey, default: 0] += 1
        }
        return order.map { DockApp(appKey: $0, appName: names[$0] ?? $0, count: counts[$0] ?? 1) }
    }
}

/// Floating dock at the bottom of the hub: 全部 plus one tile per app. Tapping an app floats
/// its windows to the top of the list; tapping it again (or 全部) restores the order.
struct HubDock: View {
    let apps: [DockApp]
    let icons: [String: UIImage]
    let pinned: String?
    let compact: Bool
    let onSelectAll: () -> Void
    let onTap: (String) -> Void

    var body: some View {
        HStack(spacing: 0) {
            tile(label: "全部窗口", selected: pinned == nil, action: onSelectAll) {
                RoundedRectangle(cornerRadius: radius, style: .continuous)
                    .fill(LinearGradient(colors: [Color(white: 0.27), Color(white: 0.17)], startPoint: .top, endPoint: .bottom))
                    .frame(width: tileSize, height: tileSize)
                    .overlay {
                        Image(systemName: "square.grid.2x2")
                            .font(.system(size: compact ? 17 : 19, weight: .semibold))
                            .foregroundStyle(.white)
                    }
            }
            Rectangle()
                .fill(Color.primary.opacity(0.2))
                .frame(width: 1, height: compact ? 22 : 28)
                .padding(.horizontal, 7)
                .accessibilityHidden(true)
            ScrollView(.horizontal) {
                HStack(spacing: 8) {
                    ForEach(apps) { app in
                        tile(label: app.appName, selected: pinned == app.appKey, action: { onTap(app.appKey) }) {
                            AppIconTile(appKey: app.appKey, icon: icons[app.appKey], size: tileSize, radius: radius, unboxed: true)
                        }
                        .accessibilityValue(app.count > 1 ? "\(app.count) 个窗口" : "")
                        .accessibilityHint(pinned == app.appKey ? "再轻点一次恢复原来的顺序" : "把这个应用的窗口排到最前")
                    }
                }
            }
            .scrollIndicators(.hidden)
            .frame(maxWidth: CGFloat(apps.count) * (tileSize + 8) - 8)
        }
        .fixedSize(horizontal: false, vertical: true)
        .padding(.horizontal, compact ? 9 : 10)
        .padding(.top, compact ? 5 : 7)
        .padding(.bottom, compact ? 4 : 6)
        .floatingGlass(in: RoundedRectangle(cornerRadius: compact ? 19 : 24, style: .continuous))
    }

    private var tileSize: CGFloat { compact ? 38 : 48 }
    private var radius: CGFloat { compact ? 10 : 13 }

    private func tile<Face: View>(label: String, selected: Bool, action: @escaping () -> Void, @ViewBuilder face: () -> Face) -> some View {
        Button(action: action) {
            VStack(spacing: 4) {
                face()
                Circle()
                    .fill(Color.primary.opacity(selected ? 0.95 : 0.32))
                    .frame(width: 4, height: 4)
            }
            .padding(.top, 4)
            .offset(y: selected ? -3 : 0)
            .animation(Theme.Motion.quick, value: selected)
        }
        .buttonStyle(PressScaleStyle(pressedScale: 0.9))
        .accessibilityLabel(label)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}
