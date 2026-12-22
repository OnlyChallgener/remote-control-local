import GameController

/// 仅在系统确认锁定后安装回调；一个捕获周期绑定一只鼠标。
@MainActor
final class RelativeMouseInput {
    private let input: GCMouseInput
    private let bridge = RcBridge.shared
    private var motion = RelativeMouseMotion()
    private var scroll = RelativeMouseMotion()
    private var held = Set<Int>()
    private var running = true
    private let acceptsInput: () -> Bool
    private let onInteraction: () -> Void

    init?(mouse: GCMouse, onInteraction: @escaping () -> Void, acceptsInput: @escaping () -> Bool) {
        guard let input = mouse.mouseInput else { return nil }
        self.input = input
        self.acceptsInput = acceptsInput
        self.onInteraction = onInteraction
        mouse.handlerQueue = .main
        input.mouseMovedHandler = { [weak self] _, dx, dy in
            guard let self, self.running, self.acceptsInput() else { return }
            let step = self.motion.consume(dx: dx, dy: dy)
            if step.x != 0 || step.y != 0 {
                self.onInteraction()
                self.bridge.mouseDelta(step.x, step.y)
            }
        }
        input.scroll.valueChangedHandler = { [weak self] _, vertical, horizontal in
            guard let self, self.running, self.acceptsInput() else { return }
            let delta = self.scroll.wheel(first: vertical, second: horizontal)
            guard delta.vertical != 0 || delta.horizontal != 0 else { return }
            self.onInteraction()
            if delta.vertical != 0 { self.bridge.wheel(delta.vertical, horizontal: false) }
            if delta.horizontal != 0 { self.bridge.wheel(delta.horizontal, horizontal: true) }
        }
        for (index, button) in buttons {
            button.valueChangedHandler = { [weak self] _, _, pressed in
                guard let self, self.running, self.acceptsInput() else { return }
                let changed = pressed ? self.held.insert(index).inserted : self.held.remove(index) != nil
                if changed {
                    if pressed { self.onInteraction() }
                    self.bridge.mouseButton(index, down: pressed)
                }
            }
        }
    }

    private var buttons: [(Int, GCControllerButtonInput)] {
        var result = [(0, input.leftButton)]
        if let right = input.rightButton { result.append((1, right)) }
        if let middle = input.middleButton { result.append((2, middle)) }
        for (index, button) in (input.auxiliaryButtons ?? []).prefix(2).enumerated() {
            result.append((index + 3, button))
        }
        return result
    }

    func stop(releaseButtons: Bool) {
        running = false
        input.mouseMovedHandler = nil
        input.scroll.valueChangedHandler = nil
        for (_, button) in buttons { button.valueChangedHandler = nil }
        if releaseButtons { for index in held.sorted() { bridge.mouseButton(index, down: false) } }
        held.removeAll()
    }
}
