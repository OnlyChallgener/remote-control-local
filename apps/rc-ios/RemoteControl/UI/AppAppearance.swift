import SwiftUI
import UIKit

enum AppAppearance: String {
    case system, light, dark

    static let storageKey = "appAppearance"

    var colorScheme: ColorScheme? {
        switch self {
        case .system: return nil
        case .light: return .light
        case .dark: return .dark
        }
    }

    var interfaceStyle: UIUserInterfaceStyle {
        switch self {
        case .system: return .unspecified
        case .light: return .light
        case .dark: return .dark
        }
    }

    /// SwiftUI does not always reset a presented sheet when preferredColorScheme goes back to
    /// nil, so the windows carry the choice too; their presentations follow them.
    @MainActor
    func applyToWindows() {
        for scene in UIApplication.shared.connectedScenes {
            guard let windowScene = scene as? UIWindowScene else { continue }
            for window in windowScene.windows where window.overrideUserInterfaceStyle != interfaceStyle {
                window.overrideUserInterfaceStyle = interfaceStyle
            }
        }
    }
}

/// Apply at a presentation boundary so its native controls and backdrop share the same style.
struct AppAppearanceModifier: ViewModifier {
    @AppStorage(AppAppearance.storageKey) private var appearance = AppAppearance.system

    func body(content: Content) -> some View {
        content
            .preferredColorScheme(appearance.colorScheme)
            .onAppear { appearance.applyToWindows() }
            // One-parameter onChange: the iOS 17 variants are unavailable on the iOS 16 target.
            .onChange(of: appearance) { value in value.applyToWindows() }
    }
}
