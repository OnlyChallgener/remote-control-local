import Foundation

/// Fires once now, again after 230 ms, then every 75 ms until stopped (as on Android).
final class WheelRepeater: NSObject {
    private var timer: Timer?
    private var step: () -> Void = {}

    func start(_ step: @escaping () -> Void) {
        stop()
        self.step = step
        step()
        timer = Timer.scheduledTimer(timeInterval: 0.23, target: self, selector: #selector(first), userInfo: nil, repeats: false)
    }

    func stop() {
        timer?.invalidate()
        timer = nil
    }

    @objc private func first() {
        step()
        timer = Timer.scheduledTimer(timeInterval: 0.075, target: self, selector: #selector(tick), userInfo: nil, repeats: true)
    }

    @objc private func tick() { step() }
}
