import Foundation

/// App display language preference (`跟随系统` / `简体中文` / `English`), matching Android's `AppLang`.
enum AppLanguage: String, CaseIterable, Identifiable, Equatable {
    case system = "system"
    case zh = "zh"
    case en = "en"

    var id: String { rawValue }

    static let defaultsKey = "rc.app_language"

    static func from(_ raw: String?) -> AppLanguage {
        switch raw?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "zh", "zh-hans", "zh-cn":
            return .zh
        case "en", "en-us":
            return .en
        default:
            return .system
        }
    }

    /// Resolves whether English copy should be shown given the device's preferred language list.
    func resolvedIsEnglish(preferredLanguages: [String] = Locale.preferredLanguages) -> Bool {
        switch self {
        case .zh:
            return false
        case .en:
            return true
        case .system:
            guard let primary = preferredLanguages.first?.lowercased() else {
                return false
            }
            if primary.hasPrefix("zh") {
                return false
            }
            return primary.hasPrefix("en")
        }
    }

    var locale: Locale {
        Locale(identifier: resolvedIsEnglish() ? "en" : "zh-Hans")
    }

    func label(isEnglish: Bool? = nil) -> String {
        let english = isEnglish ?? resolvedIsEnglish()
        switch self {
        case .system:
            return english ? "System" : "跟随系统"
        case .zh:
            return "简体中文"
        case .en:
            return "English"
        }
    }

    func choose(_ zh: String, _ en: String, preferredLanguages: [String] = Locale.preferredLanguages) -> String {
        resolvedIsEnglish(preferredLanguages: preferredLanguages) ? en : zh
    }
}
