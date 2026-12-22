import QuartzCore
import SwiftUI

/// Bottom-left stick shown while the picture is zoomed in: push it to slide the picture
/// (Android's VirtualPanJoystick). In trackpad mode the cursor keeps its place on this screen
/// while the desktop slides under it; in direct mode only the view moves.
struct PanWheel: View {
    var hapticLevel: HapticLevel = .medium
    let onPan: (_ nx: CGFloat, _ ny: CGFloat, _ dt: CGFloat) -> Void
    let onEnd: () -> Void

    @State private var knob = CGSize.zero
    @State private var driver = PanDriver()
    /// Resets when the drag ends or the system cancels it.
    @GestureState private var dragging = false
    @Environment(\.accessibilityShowButtonShapes) private var showButtonShapes

    /// Knob diameter as a fraction of the wheel.
    private static let knobRatio: CGFloat = 0.42

    var body: some View {
        GeometryReader { geo in
            let size = min(geo.size.width, geo.size.height)
            let travel = (size - size * Self.knobRatio) / 2
            ZStack {
                // Primary label colour, so ring and knob read on light and dark glass.
                Circle()
                    .stroke(Color.primary.opacity(0.3), lineWidth: 1)
                Circle()
                    .fill(Color.primary.opacity(0.85))
                    .frame(width: size * Self.knobRatio, height: size * Self.knobRatio)
                    .offset(knob)
                if showButtonShapes {
                    Circle()
                        .strokeBorder(Color.primary.opacity(0.6), lineWidth: 1)
                        .accessibilityHidden(true)
                }
            }
            .frame(width: size, height: size)
            .floatingGlass(in: Circle(), interactive: true)
            .contentShape(Circle())
            .gesture(
                DragGesture(minimumDistance: 0)
                    .updating($dragging) { _, state, _ in state = true }
                    .onChanged { v in
                        if !driver.isRunning {
                            playFeedbackHaptic(level: hapticLevel, style: .light)
                        }
                        let dx = v.location.x - size / 2
                        let dy = v.location.y - size / 2
                        let len = hypot(dx, dy)
                        let k = len > travel ? travel / max(len, 0.01) : 1
                        knob = CGSize(width: dx * k, height: dy * k)
                        let nx = travel > 0 ? knob.width / travel : 0
                        let ny = travel > 0 ? knob.height / travel : 0
                        driver.update(nx: nx, ny: ny, step: onPan)
                    }
                    .onEnded { _ in
                        release()
                    }
            )
        }
        .onChange(of: dragging) { active in
            if !active { release() }
        }
        .onDisappear { driver.stop() }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("移动轮盘")
        .accessibilityHint("拖动平移放大后的画面；使用旁白时可在操作菜单中选择方向")
        .accessibilityAction(named: "视野上移") { nudge(0, -1) }
        .accessibilityAction(named: "视野下移") { nudge(0, 1) }
        .accessibilityAction(named: "视野左移") { nudge(-1, 0) }
        .accessibilityAction(named: "视野右移") { nudge(1, 0) }
    }

    private func release() {
        guard driver.isRunning else { return }
        driver.stop()
        withAnimation(Theme.Motion.quick) { knob = .zero }
        onEnd()
    }

    /// A quarter-second push, for assistive technologies.
    private func nudge(_ nx: CGFloat, _ ny: CGFloat) {
        playFeedbackHaptic(level: hapticLevel, style: .light)
        onPan(nx, ny, 0.25)
        onEnd()
    }
}

/// Calls the pan step every frame while the stick is pushed. Same response as Android: a 6 %
/// dead zone, then speed grows with the push to the power 1.4 for fine positioning.
final class PanDriver: NSObject {
    private var link: CADisplayLink?
    private var nx: CGFloat = 0
    private var ny: CGFloat = 0
    private var last: CFTimeInterval = 0
    private var step: (CGFloat, CGFloat, CGFloat) -> Void = { _, _, _ in }

    private static let deadzone: CGFloat = 0.06

    func update(nx: CGFloat, ny: CGFloat, step: @escaping (CGFloat, CGFloat, CGFloat) -> Void) {
        let mag = hypot(nx, ny)
        var k: CGFloat = 0
        if mag > Self.deadzone {
            let remapped = min(max((mag - Self.deadzone) / (1 - Self.deadzone), 0), 1)
            k = pow(remapped, 1.4) / mag
        }
        self.nx = nx * k
        self.ny = ny * k
        self.step = step
        if link == nil {
            last = CACurrentMediaTime()
            let l = CADisplayLink(target: self, selector: #selector(tick))
            l.add(to: .main, forMode: .common)
            link = l
        }
    }

    var isRunning: Bool { link != nil }

    func stop() {
        link?.invalidate()
        link = nil
        nx = 0
        ny = 0
    }

    @objc private func tick() {
        let now = CACurrentMediaTime()
        let dt = CGFloat(min(max(now - last, 0), 0.05))
        last = now
        if nx != 0 || ny != 0 { step(nx, ny, dt) }
    }
}
