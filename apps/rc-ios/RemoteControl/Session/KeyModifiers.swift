import Combine
import QuartzCore

/// Sends modifier transitions shared by the key bar and the hardware keyboard.
final class KeyModifiers: ObservableObject {
    @Published private var ownership = ModifierOwnership()
    weak var model: AppModel?
    /// Sends a held-back trackpad tap before changing a key bar modifier.
    var beforeChange: () -> Void = {}

    func state(_ scan: Int) -> ModifierState { ownership.latch.state(scan) }
    var anyActive: Bool { ownership.latch.anyActive }
    var shiftActive: Bool { ownership.latch.shiftActive }
    func isHeld(_ scan: Int) -> Bool { ownership.isHeld(scan) }

    func toggle(_ scan: Int) {
        guard model?.canSendSessionInput == true else { return }
        beforeChange()
        send(ownership.toggle(scan, nowMs: Int64(CACurrentMediaTime() * 1000)))
    }

    /// Locks a modifier down at once (accessibility action), without the timed double tap.
    func lock(_ scan: Int) {
        guard state(scan) != .locked, model?.canSendSessionInput == true else { return }
        beforeChange()
        send(ownership.lock(scan))
    }

    /// After a key or click went out: armed modifiers come up, locked ones stay.
    func releaseArmed() {
        guard anyActive else { return }
        send(ownership.releaseArmed())
    }

    func releaseAll() {
        guard anyActive else { return }
        send(ownership.releaseAll())
    }

    func setHardwareModifier(_ scan: Int, down: Bool) {
        send(ownership.setHardwareModifier(scan, down: down))
    }

    func releaseHardwareModifiers(_ scans: Set<Int>) {
        send(ownership.releaseHardwareModifiers(scans))
    }

    /// The computer already released everything (`rc_release_all`): just clear the state.
    func forget() {
        ownership.forget()
    }

    private func send(_ events: [ModifierLatch.KeyEvent]) {
        for e in events { model?.sendKey(e.scan, down: e.down) }
    }
}
