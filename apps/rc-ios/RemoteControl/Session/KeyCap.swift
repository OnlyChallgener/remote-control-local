import SwiftUI

/// One key on the key bar. It sits on the glass panel, so it is a solid fill, never glass.
/// An armed modifier gets the accent fill; a locked one a stronger accent and bold text.
struct KeyCap: View {
    let key: KeyBar.Key
    let state: ModifierState
    let action: () -> Void
    /// Locks a modifier key at once; offered as the accessibility action 锁定.
    var onLock: () -> Void = {}

    /// Key cap corner radius; reads concentric inside the panel's inner radius.
    static let radius: CGFloat = 10

    var body: some View {
        Button(action: action) {
            face
                .font(capFont)
                .frame(minWidth: Theme.Size.hit, minHeight: Theme.Size.hit)
                .padding(.horizontal, Theme.Spacing.s)
                .background(KeyCap.fill(state), in: RoundedRectangle(cornerRadius: Self.radius, style: .continuous))
                .overlay(alignment: .bottom) { KeyCap.lockMark(state) }
                .contentShape(RoundedRectangle(cornerRadius: Self.radius, style: .continuous))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(key.spoken ?? key.label)
        .accessibilityHint(key.mod ? KeyCap.modifierHint : "")
        .accessibilityValue(key.mod ? KeyCap.stateName(state) : "")
        .accessibilityAddTraits(state != .off ? AccessibilityTraits.isSelected : AccessibilityTraits())
        .modifier(KeyCap.LockAction(enabled: key.mod && state != .locked, lock: onLock))
    }

    @ViewBuilder
    private var face: some View {
        if let symbol = key.symbol {
            Image(systemName: symbol)
        } else {
            Text(key.label)
        }
    }

    private var capFont: Font {
        state != .off ? Font.subheadline.bold() : Font.subheadline.weight(.medium)
    }

    static func fill(_ state: ModifierState) -> Color {
        switch state {
        case .off: return Theme.Colors.onGlassFill
        case .armed: return Theme.Colors.onGlassActive
        case .locked: return Color.accentColor.opacity(0.9)
        }
    }

    /// A short bar under a locked modifier, so locked and armed differ by more than colour.
    @ViewBuilder
    static func lockMark(_ state: ModifierState) -> some View {
        if state == .locked {
            Capsule()
                .fill(Color.white)
                .frame(width: 14, height: 3)
                .padding(.bottom, 4)
                .accessibilityHidden(true)
        }
    }

    /// Hints are read by VoiceOver, where a timed double tap cannot work: it names the
    /// 锁定 action instead.
    static let modifierHint = "轻点一次只对下一个键或点击生效；在操作菜单中选择“锁定”可一直按住，再点一次松开"

    /// The accessibility action 锁定 on a modifier key that is not locked yet.
    struct LockAction: ViewModifier {
        let enabled: Bool
        let lock: () -> Void

        @ViewBuilder
        func body(content: Content) -> some View {
            if enabled {
                content.accessibilityAction(named: Text("锁定"), lock)
            } else {
                content
            }
        }
    }

    static func stateName(_ state: ModifierState) -> String {
        switch state {
        case .off: return "未按下"
        case .armed: return "已按住（单次）"
        case .locked: return "已锁定按住"
        }
    }
}
