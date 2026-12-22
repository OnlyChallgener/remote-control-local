import UIKit

enum FeedbackHapticStyle {
    case light
    case medium
    case selection
    case notificationSuccess
}

@MainActor
private enum FeedbackHapticEngine {
    private static let impact = UIImpactFeedbackGenerator(style: .medium)

    static func trigger(intensity: CGFloat) {
        impact.prepare()
        impact.impactOccurred(intensity: intensity)
    }
}

/// Fires a tactile feedback event respecting the user's configured `HapticLevel`.
/// Uses a single `UIImpactFeedbackGenerator(.medium)` family with a linear 1:2:3
/// intensity curve across light / medium / strong so preview and live feedback match.
func playFeedbackHaptic(level: HapticLevel, style _: FeedbackHapticStyle = .medium) {
    let intensity: CGFloat
    switch level {
    case .off:
        return
    case .light:
        intensity = 0.34
    case .medium:
        intensity = 0.67
    case .strong:
        intensity = 1.00
    }

    if Thread.isMainThread {
        MainActor.assumeIsolated { FeedbackHapticEngine.trigger(intensity: intensity) }
    } else {
        DispatchQueue.main.async { FeedbackHapticEngine.trigger(intensity: intensity) }
    }
}

/// Plays an immediate single-pulse sample haptic when cycling a haptic level pill to a non-off tier.
func previewFeedbackHaptic(level: HapticLevel) {
    guard level != .off else { return }
    playFeedbackHaptic(level: level, style: .medium)
}
