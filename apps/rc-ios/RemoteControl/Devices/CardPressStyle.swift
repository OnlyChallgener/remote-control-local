import SwiftUI

/// Plain button style for tappable content cards: no tint, a slight press-down scale.
struct CardPressStyle: ButtonStyle {
    /// Scale of the label while it is pressed.
    private let pressedScale: CGFloat = 0.97

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? pressedScale : 1)
            .animation(Theme.Motion.quick, value: configuration.isPressed)
    }
}
