import SwiftUI
import UIKit

/// The full PC keyboard that unfolds under the key bar (Android's KeyBar.kt PC rows). Keys
/// fire on press like a real keyboard; arrows, Backspace and Delete repeat while held.
struct PcKeyboardView: View {
    @ObservedObject var modifiers: KeyModifiers
    /// The PC rows, or a Mac host's (`MacKeyboardLayout.rows`).
    var rows: [[PcKeyboardLayout.Key]] = PcKeyboardLayout.rows
    var hapticLevel: HapticLevel = .medium
    let onKey: (Int) -> Void

    static let gap: CGFloat = 5

    var body: some View {
        VStack(spacing: Self.gap) {
            ForEach(rows.indices, id: \.self) { index in
                PcKeyRow(keys: rows[index], modifiers: modifiers, hapticLevel: hapticLevel, onKey: onKey)
            }
        }
    }
}

private struct PcKeyRow: View {
    let keys: [PcKeyboardLayout.Key]
    @ObservedObject var modifiers: KeyModifiers
    let hapticLevel: HapticLevel
    let onKey: (Int) -> Void

    @Environment(\.verticalSizeClass) private var verticalSizeClass

    var body: some View {
        GeometryReader { geo in
            HStack(spacing: PcKeyboardView.gap) {
                ForEach(keys) { key in
                    PcKeyCap(
                        key: key,
                        shifted: modifiers.shiftActive,
                        state: key.modifier ? modifiers.state(key.scan) : .off,
                        hapticLevel: hapticLevel,
                        onPress: { press(key) },
                        onLock: { modifiers.lock(key.scan) }
                    )
                    .frame(width: width(of: key, total: geo.size.width))
                }
            }
        }
        .frame(height: rowHeight)
    }

    /// 38 pt rows, 30 pt in a short landscape window.
    private var rowHeight: CGFloat { verticalSizeClass == .compact ? 30 : 38 }

    private func width(of key: PcKeyboardLayout.Key, total: CGFloat) -> CGFloat {
        var sum: Double = 0
        for k in keys { sum += k.width }
        let free = total - PcKeyboardView.gap * CGFloat(keys.count - 1)
        return max(free * CGFloat(key.width / max(sum, 1)), 1)
    }

    private func press(_ key: PcKeyboardLayout.Key) {
        if key.modifier {
            modifiers.toggle(key.scan)
        } else {
            onKey(key.scan)
        }
    }
}

/// A key that fires when the finger goes down and, for `repeats` keys, keeps firing while held.
private struct PcKeyCap: View {
    let key: PcKeyboardLayout.Key
    let shifted: Bool
    let state: ModifierState
    let hapticLevel: HapticLevel
    let onPress: () -> Void
    /// Locks a modifier key at once (accessibility action 锁定).
    let onLock: () -> Void

    @State private var pressed = false
    @State private var repeater: KeyRepeater?
    /// Resets to false when the gesture ends or is cancelled; `onEnded` is skipped on cancel.
    @GestureState private var touching = false

    var body: some View {
        Text(key.label(shifted: shifted))
            .font(.system(size: 13, weight: state != .off ? .semibold : .medium))
            .lineLimit(1)
            .minimumScaleFactor(0.6)
            .foregroundStyle(.primary)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(fill, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
            .overlay(alignment: .bottom) { KeyCap.lockMark(state) }
            .contentShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
            .gesture(
                DragGesture(minimumDistance: 0)
                    .updating($touching) { _, state, _ in state = true }
                    .onChanged { _ in
                        guard !pressed else { return }
                        pressed = true
                        playFeedbackHaptic(level: hapticLevel, style: .selection)
                        onPress()
                        if key.repeats {
                            let r = KeyRepeater(action: onPress)
                            r.start()
                            repeater = r
                        }
                    }
                    .onEnded { _ in release() }
            )
            .onChange(of: touching) { down in
                if !down { release() }
            }
            .onDisappear { release() }
            .accessibilityElement()
            .accessibilityLabel(key.spoken ?? key.label(shifted: shifted))
            .accessibilityValue(key.modifier ? KeyCap.stateName(state) : "")
            .accessibilityHint(key.modifier ? KeyCap.modifierHint : "")
            .accessibilityAddTraits(state != .off ? [.isButton, .isSelected] : .isButton)
            .accessibilityAction { onPress() }
            .modifier(KeyCap.LockAction(enabled: key.modifier && state != .locked, lock: onLock))
    }

    private func release() {
        pressed = false
        repeater?.stop()
        repeater = nil
    }

    private var fill: Color {
        if state != .off { return KeyCap.fill(state) }
        return pressed ? Color.primary.opacity(0.24) : Theme.Colors.onGlassFill
    }
}

/// Repeats a key after `PcKeyboardLayout.repeatDelay`, every `repeatInterval`.
final class KeyRepeater: NSObject {
    private let action: () -> Void
    private var timer: Timer?

    init(action: @escaping () -> Void) {
        self.action = action
    }

    func start() {
        timer = Timer.scheduledTimer(
            timeInterval: PcKeyboardLayout.repeatDelay, target: self, selector: #selector(begin), userInfo: nil, repeats: false
        )
    }

    func stop() {
        timer?.invalidate()
        timer = nil
    }

    @objc private func begin() {
        timer = Timer.scheduledTimer(
            timeInterval: PcKeyboardLayout.repeatInterval, target: self, selector: #selector(tick), userInfo: nil, repeats: true
        )
    }

    @objc private func tick() { action() }
}
