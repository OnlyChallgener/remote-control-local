import SwiftUI

/// Shared design tokens, so every screen uses the same spacing, corner radii, colors and timings.
enum Theme {
    enum Spacing {
        static let xxs: CGFloat = 4
        static let xs: CGFloat = 6
        static let s: CGFloat = 8
        static let m: CGFloat = 12
        static let l: CGFloat = 16
        static let xl: CGFloat = 20
        static let xxl: CGFloat = 28
    }

    enum Radius {
        /// Device cards in the content layer.
        static let card: CGFloat = 22
        /// Icon tiles and small content surfaces inside a card.
        static let tile: CGFloat = 13
        /// Floating panels over the remote screen (key bar, status card).
        static let panel: CGFloat = 26
        /// Keys and the draft field inside a panel: panel radius minus the panel padding.
        static let inner: CGFloat = 16
    }

    enum Size {
        /// Apple's minimum tap target.
        static let hit: CGFloat = 44
        static let deviceIcon: CGFloat = 48
        static let wheel: CGFloat = 112
        /// Widest the key bar and status card get on a large iPad.
        static let panelMaxWidth: CGFloat = 760
        /// Minimum width of one device card column.
        static let cardMinWidth: CGFloat = 320
    }

    enum Colors {
        /// Grouped background behind the device cards.
        static let canvas = Color("Canvas")
        /// Solid surface of a device card.
        static let surface = Color("Surface")
        /// Fill for keys and fields placed on a glass or material panel.
        static let onGlassFill = Color.primary.opacity(0.14)
        /// Fill for an armed modifier key or the active scroll-wheel direction.
        static let onGlassActive = Color.accentColor.opacity(0.55)
    }

    enum Motion {
        static let quick = Animation.spring(response: 0.28, dampingFraction: 0.86)
        static let gentle = Animation.spring(response: 0.42, dampingFraction: 0.9)
        static let fade = Animation.easeInOut(duration: 0.22)
    }
}
