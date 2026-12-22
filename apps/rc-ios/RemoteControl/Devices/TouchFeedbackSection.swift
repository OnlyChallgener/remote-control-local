import SwiftUI

/// Compact 4x2 touch & feedback matrix plus floating wheel toggles for the fullscreen More Options sheet.
struct TouchFeedbackSection: View {
    @ObservedObject var model: AppModel

    private static let rippleColWidth: CGFloat = 64
    private static let hapticColWidth: CGFloat = 72

    private var scrollWheelBinding: Binding<Bool> {
        Binding(
            get: { model.feedbackPrefs.showScrollWheel },
            set: { next in
                playFeedbackHaptic(level: model.feedbackPrefs.uiHaptic, style: .light)
                var prefs = model.feedbackPrefs
                prefs.showScrollWheel = next
                model.updateFeedbackPrefs(prefs)
            }
        )
    }

    private var panWheelBinding: Binding<Bool> {
        Binding(
            get: { model.feedbackPrefs.showPanWheel },
            set: { next in
                playFeedbackHaptic(level: model.feedbackPrefs.uiHaptic, style: .light)
                var prefs = model.feedbackPrefs
                prefs.showPanWheel = next
                model.updateFeedbackPrefs(prefs)
            }
        )
    }

    var body: some View {
        Section {
            matrix
                .padding(.vertical, 2)

            Toggle(isOn: scrollWheelBinding) {
                Label(
                    model.tr("悬浮滚轮", "Floating Scroll Wheel"),
                    systemImage: "arrow.up.and.down.circle"
                )
            }

            Toggle(isOn: panWheelBinding) {
                Label(
                    model.tr("缩放平移轮盘", "Zoom Pan Wheel"),
                    systemImage: "arrow.up.and.down.and.arrow.left.and.right"
                )
            }

            if !model.feedbackPrefs.isDefault {
                Button(role: .destructive) {
                    let level = model.feedbackPrefs.uiHaptic
                    model.resetFeedbackPrefs()
                    playFeedbackHaptic(level: level, style: .light)
                } label: {
                    Label(model.tr("恢复默认", "Reset"), systemImage: "arrow.counterclockwise")
                }
            }
        } header: {
            Text(model.tr("触控与反馈", "Touch & Feedback"))
        }
    }

    private var matrix: some View {
        VStack(spacing: 10) {
            HStack(spacing: 8) {
                Text(model.tr("操作方式", "Mode"))
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text(model.tr("波纹", "Ripple"))
                    .frame(width: Self.rippleColWidth)
                Text(model.tr("震动", "Haptic"))
                    .frame(width: Self.hapticColWidth)
            }
            .font(.caption)
            .foregroundStyle(.secondary)

            Divider()

            matrixRow(
                title: model.tr("触控板", "Trackpad"),
                ripple: model.feedbackPrefs.trackpadRipple,
                onToggleRipple: {
                    playFeedbackHaptic(level: model.feedbackPrefs.uiHaptic, style: .light)
                    var prefs = model.feedbackPrefs
                    prefs.trackpadRipple.toggle()
                    model.updateFeedbackPrefs(prefs)
                },
                haptic: model.feedbackPrefs.trackpadHaptic,
                onCycleHaptic: {
                    var prefs = model.feedbackPrefs
                    prefs.trackpadHaptic = prefs.trackpadHaptic.next()
                    model.updateFeedbackPrefs(prefs)
                    previewFeedbackHaptic(level: prefs.trackpadHaptic)
                }
            )

            Divider()

            matrixRow(
                title: model.tr("直触", "Direct"),
                ripple: model.feedbackPrefs.directRipple,
                onToggleRipple: {
                    playFeedbackHaptic(level: model.feedbackPrefs.uiHaptic, style: .light)
                    var prefs = model.feedbackPrefs
                    prefs.directRipple.toggle()
                    model.updateFeedbackPrefs(prefs)
                },
                haptic: model.feedbackPrefs.directHaptic,
                onCycleHaptic: {
                    var prefs = model.feedbackPrefs
                    prefs.directHaptic = prefs.directHaptic.next()
                    model.updateFeedbackPrefs(prefs)
                    previewFeedbackHaptic(level: prefs.directHaptic)
                }
            )

            Divider()

            matrixRow(
                title: model.tr("键盘与滚轮", "Keys & Wheel"),
                ripple: nil,
                onToggleRipple: nil,
                haptic: model.feedbackPrefs.keyboardWheelHaptic,
                onCycleHaptic: {
                    var prefs = model.feedbackPrefs
                    prefs.keyboardWheelHaptic = prefs.keyboardWheelHaptic.next()
                    model.updateFeedbackPrefs(prefs)
                    previewFeedbackHaptic(level: prefs.keyboardWheelHaptic)
                }
            )

            Divider()

            matrixRow(
                title: model.tr("界面按钮", "UI Controls"),
                ripple: nil,
                onToggleRipple: nil,
                haptic: model.feedbackPrefs.uiHaptic,
                onCycleHaptic: {
                    var prefs = model.feedbackPrefs
                    prefs.uiHaptic = prefs.uiHaptic.next()
                    model.updateFeedbackPrefs(prefs)
                    previewFeedbackHaptic(level: prefs.uiHaptic)
                }
            )
        }
    }

    private func matrixRow(
        title: String,
        ripple: Bool?,
        onToggleRipple: (() -> Void)?,
        haptic: HapticLevel,
        onCycleHaptic: @escaping () -> Void
    ) -> some View {
        HStack(spacing: 8) {
            Text(title)
                .font(.subheadline)
                .foregroundStyle(.primary)
                .frame(maxWidth: .infinity, alignment: .leading)

            Group {
                if let ripple, let onToggleRipple {
                    pillButton(
                        title: ripple ? model.tr("开", "On") : model.tr("关", "Off"),
                        active: ripple,
                        action: onToggleRipple
                    )
                    .accessibilityLabel("\(title) \(model.tr("波纹", "Ripple"))")
                } else {
                    Text("—")
                        .font(.subheadline)
                        .foregroundStyle(.tertiary)
                }
            }
            .frame(width: Self.rippleColWidth)

            pillButton(
                title: haptic.label(isEnglish: model.isEnglish),
                active: haptic != .off,
                action: onCycleHaptic
            )
            .accessibilityLabel("\(title) \(model.tr("震动", "Haptic"))")
            .frame(width: Self.hapticColWidth)
        }
    }

    private func pillButton(title: String, active: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .font(.caption.weight(.medium))
                .lineLimit(1)
                .foregroundStyle(active ? Color.accentColor : .secondary)
                .frame(minWidth: 48, minHeight: 28)
                .padding(.horizontal, 8)
                .background(
                    Capsule()
                        .fill(active ? Color.accentColor.opacity(0.14) : Color.secondary.opacity(0.12))
                )
        }
        .buttonStyle(.plain)
        .accessibilityValue(title)
    }
}
