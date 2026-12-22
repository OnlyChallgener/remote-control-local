import SwiftUI
import UIKit

/// Bottom-right four-way wheel: a tap is one notch, holding scrolls at a steady speed.
///
/// On iOS 26 and later it is an interactive Liquid Glass disc; the active direction is a
/// plain accent fill on top of the glass, and the glyphs use the primary label colour so they
/// read in light and dark appearance. Earlier systems keep the dark translucent disc, which
/// dims while idle.
struct ScrollWheel: View {
    var hapticLevel: HapticLevel = .medium
    let onStart: () -> Void
    let onStep: (_ delta: Int, _ horizontal: Bool) -> Void

    private enum Dir: CaseIterable {
        case up, down, left, right

        var symbol: String {
            switch self {
            case .up: return "chevron.up"
            case .down: return "chevron.down"
            case .left: return "chevron.left"
            case .right: return "chevron.right"
            }
        }

        /// Clockwise angle from the trailing edge, as SwiftUI rotates.
        var degrees: Double {
            switch self {
            case .right: return 0
            case .down: return 90
            case .left: return 180
            case .up: return 270
            }
        }

        /// Where the chevron sits for a wheel of `size`.
        func offset(size: CGFloat) -> CGSize {
            let r = size * ScrollWheel.arrowRatio
            switch self {
            case .up: return CGSize(width: 0, height: -r)
            case .down: return CGSize(width: 0, height: r)
            case .left: return CGSize(width: -r, height: 0)
            case .right: return CGSize(width: r, height: 0)
            }
        }
    }

    @State private var dir: Dir?
    @State private var repeater = WheelRepeater()
    /// Resets when the drag ends or the system cancels it; `onEnded` is skipped on cancel.
    @GestureState private var touching = false
    @Environment(\.accessibilityShowButtonShapes) private var showButtonShapes

    /// Inner ring diameter as a fraction of the wheel.
    private static let hubRatio: CGFloat = 0.45
    /// Chevron distance from the centre as a fraction of the wheel.
    fileprivate static let arrowRatio: CGFloat = 0.36
    /// Share of the circle the active-direction highlight covers (one quadrant minus a gap).
    private static let arcSpan: CGFloat = 0.22
    /// Width of the solid accent arc on the rim of the active direction.
    private static let rimWidth: CGFloat = 3

    var body: some View {
        GeometryReader { geo in
            let size = min(geo.size.width, geo.size.height)
            face(size: size)
                .frame(width: size, height: size)
                .contentShape(Circle())
                .gesture(drag(size: size))
        }
        // A drag cancelled by the system never calls onEnded: stop the repeat timer here.
        .onChange(of: touching) { down in
            if !down { change(to: nil) }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didEnterBackgroundNotification)) { _ in
            change(to: nil)
        }
        // Removal ends the drag without onEnded as well.
        .onDisappear { repeater.stop() }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("滚轮")
        .accessibilityHint("按住方向键滚动；使用旁白时上下轻扫，或在操作菜单中选择方向")
        .accessibilityAdjustableAction { direction in
            switch direction {
            case .increment: stepOnce(120, horizontal: false)   // swipe up = scroll up
            case .decrement: stepOnce(-120, horizontal: false)  // swipe down = scroll down
            @unknown default: break
            }
        }
        .accessibilityAction(named: "向上滚动") { stepOnce(120, horizontal: false) }
        .accessibilityAction(named: "向下滚动") { stepOnce(-120, horizontal: false) }
        .accessibilityAction(named: "向左滚动") { stepOnce(-120, horizontal: true) }
        .accessibilityAction(named: "向右滚动") { stepOnce(120, horizontal: true) }
    }

    @ViewBuilder
    private func face(size: CGFloat) -> some View {
        if supportsLiquidGlass {
            glassFace(size: size)
        } else {
            classicFace(size: size)
                .opacity(dir == nil ? 0.62 : 0.95)
        }
    }

    /// iOS 26 and later: glass disc, inner ring, accent highlight for the active direction.
    private func glassFace(size: CGFloat) -> some View {
        ZStack {
            ForEach(Dir.allCases, id: \.self) { d in
                highlight(d, size: size)
            }
            Circle()
                .stroke(Color.primary.opacity(0.3), lineWidth: 1)
                .frame(width: size * Self.hubRatio, height: size * Self.hubRatio)
            ForEach(Dir.allCases, id: \.self) { d in
                arrow(d, size: size, idle: Color.primary)
            }
            // Visible rim when Button Shapes / Show Borders is on.
            if showButtonShapes {
                Circle()
                    .strokeBorder(Color.primary.opacity(0.6), lineWidth: 1)
                    .accessibilityHidden(true)
            }
        }
        .frame(width: size, height: size)
        .floatingGlass(in: Circle(), interactive: true)
        .animation(Theme.Motion.fade, value: dir)
    }

    /// Before iOS 26: the original dark translucent disc.
    private func classicFace(size: CGFloat) -> some View {
        ZStack {
            Circle().fill(Color.black.opacity(0.34))
            Circle().stroke(Color.white.opacity(0.24), lineWidth: 1)
            Circle()
                .fill(Color.black.opacity(0.0))
                .frame(width: size * Self.hubRatio, height: size * Self.hubRatio)
                .overlay { Circle().stroke(Color.white.opacity(0.24), lineWidth: 1) }
            ForEach(Dir.allCases, id: \.self) { d in
                arrow(d, size: size, idle: Color.white.opacity(0.85))
            }
        }
    }

    /// Accent wedge between the inner ring and the rim, plus a solid arc on the rim. It is a
    /// fill on top of the glass; only this fill fades, never the glass.
    private func highlight(_ d: Dir, size: CGFloat) -> some View {
        let band = size * (1 - Self.hubRatio) / 2
        let rimDiameter = size - Self.rimWidth * 2
        let rotation = Angle.degrees(d.degrees - Double(Self.arcSpan) * 180)
        return ZStack {
            Circle()
                .trim(from: 0, to: Self.arcSpan)
                .stroke(Color.accentColor.opacity(0.3), lineWidth: band)
                .frame(width: size - band, height: size - band)
            Circle()
                .trim(from: 0, to: Self.arcSpan)
                .stroke(Color.accentColor, style: StrokeStyle(lineWidth: Self.rimWidth, lineCap: .round))
                .frame(width: rimDiameter, height: rimDiameter)
        }
        .rotationEffect(rotation)
        .opacity(dir == d ? 1 : 0)
        .accessibilityHidden(true)
    }

    private func arrow(_ d: Dir, size: CGFloat, idle: Color) -> some View {
        Image(systemName: d.symbol)
            .font(.system(size: 13, weight: .bold))
            .foregroundStyle(dir == d ? Color.accentColor : idle)
            .offset(d.offset(size: size))
    }

    private func drag(size: CGFloat) -> some Gesture {
        DragGesture(minimumDistance: 0)
            .updating($touching) { _, state, _ in state = true }
            .onChanged { v in
                let next = resolve(v.location, size: size)
                if next != dir { change(to: next) }
            }
            .onEnded { _ in change(to: nil) }
    }

    private func resolve(_ p: CGPoint, size: CGFloat) -> Dir? {
        let dx = p.x - size / 2, dy = p.y - size / 2
        let d = hypot(dx, dy)
        let outer = size / 2
        if d < outer * 0.45 * 0.6 || d > outer * 1.18 { return nil }
        if abs(dy) >= abs(dx) { return dy < 0 ? .up : .down }
        return dx < 0 ? .left : .right
    }

    private func change(to next: Dir?) {
        repeater.stop()
        let wasIdle = dir == nil
        dir = next
        guard let next else { return }
        if wasIdle { onStart() }
        playFeedbackHaptic(level: hapticLevel, style: .light)
        let step = onStep
        let (delta, horizontal): (Int, Bool)
        switch next {
        case .up: (delta, horizontal) = (120, false)
        case .down: (delta, horizontal) = (-120, false)
        case .left: (delta, horizontal) = (-120, true)
        case .right: (delta, horizontal) = (120, true)
        }
        repeater.start { step(delta, horizontal) }
    }

    /// One notch for assistive technologies (VoiceOver, Switch Control, Voice Control),
    /// using the same callbacks and deltas as a tap on the wheel.
    private func stepOnce(_ delta: Int, horizontal: Bool) {
        onStart()
        playFeedbackHaptic(level: hapticLevel, style: .light)
        onStep(delta, horizontal)
    }
}
