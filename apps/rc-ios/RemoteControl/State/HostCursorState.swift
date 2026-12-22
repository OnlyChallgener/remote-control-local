import Combine
import CoreGraphics

/// Cursor position is isolated from AppModel so frequent mouse updates don't redraw the app.
final class HostCursorState: ObservableObject {
    @Published private(set) var position: CGPoint?

    func update(_ position: CGPoint?) {
        if self.position != position { self.position = position }
    }
}
