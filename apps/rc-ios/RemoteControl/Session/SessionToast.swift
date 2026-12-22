import SwiftUI
import UIKit

/// Short message at the bottom of the session screen. The glass capsule materializes in and
/// out inside its own glass group; the whole layer ignores touches.
struct SessionToast: View {
    let message: String?
    /// True while the scroll wheel is on screen; lifts the toast above it so the two glass shapes never overlap.
    var clearsWheel = false
    /// Height covered at the bottom (the software keyboard); the toast sits above it.
    var bottomObstruction: CGFloat = 0

    var body: some View {
        GlassGroup {
            if let message {
                Text(message)
                    .font(.subheadline)
                    .foregroundStyle(.primary)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, Theme.Spacing.l)
                    .padding(.vertical, Theme.Spacing.m)
                    .floatingGlass(in: Capsule())
                    .glassMaterializeTransition()
            }
        }
        .animation(Theme.Motion.fade, value: message)
        // One-parameter onChange: the iOS 17 variants are unavailable on the iOS 16 target.
        .onChange(of: message) { newValue in
            guard let newValue else { return }
            UIAccessibility.post(notification: .announcement, argument: newValue)
        }
        .padding(.horizontal, Theme.Spacing.xl)
        .padding(.bottom, (clearsWheel ? Self.wheelClearance : Self.bottomInset) + bottomObstruction)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
        .allowsHitTesting(false)
    }

    /// Distance from the bottom edge, matching the original toast position.
    private static let bottomInset: CGFloat = 40
    /// Wheel bottom padding + wheel height + a small gap.
    private static let wheelClearance: CGFloat = Theme.Spacing.xl + Theme.Size.wheel + Theme.Spacing.m
}
