import SwiftUI

/// `navigationSubtitle` on iOS 26 and later (it is macOS-only before); no-op on earlier systems.
struct NavigationSubtitleModifier: ViewModifier {
    let subtitle: String

    @ViewBuilder
    func body(content: Content) -> some View {
        if #available(iOS 26.0, *) {
            content.navigationSubtitle(subtitle)
        } else {
            content
        }
    }
}
