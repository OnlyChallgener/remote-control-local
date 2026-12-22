import CoreGraphics
import Foundation

let gestureLongPressMs: Int64 = 350
let trackpadDoubleTapWindowMs: Int64 = 190
let trackpadDoubleTapLiftMaxMs: Int64 = 260
let directDoubleTapWindowMs: Int64 = 400
let directDoubleTapMaxDistDp: CGFloat = 44
let twoFingerTapMaxMs: Int64 = 270
let threeFingerTapMaxMs: Int64 = 280
let scrollFlingMaxIdleMs: Int64 = 55
let scrollFlingStaggeredLiftMaxMs: Int64 = 120
let scrollFlingMinVelocityPtPerMs: CGFloat = 0.45

enum PadGesture {
    case pending, trackpadMove, tapDragArmed, dragging, longPressed
    case twoPending, twoPinchLocal, twoScroll, threePending, done
}

enum DirectGesture {
    case pending, drag, hold, twoPending, twoPinch, twoScroll, three, done
}

protocol TrackpadCallbacks: AnyObject {
    func currentCursor() -> CGPoint
    func syncCursorForGestureStart()
    func sendMouseMove(nx: CGFloat, ny: CGFloat)
    func sendMouseButton(button: Int, down: Bool)
    func applyTrackpadDelta(dx: CGFloat, dy: CGFloat, dtMs: CGFloat, forceSend: Bool)
    func onLocalPinchPan(centroid: CGPoint, prevCentroid: CGPoint?, span: CGFloat, prevSpan: CGFloat)
    func sendWheel(delta: Int, horizontal: Bool)
    func onTapDragArmedHaptic()
    func onTapHaptic()
    func onLongPressRightBuzz()
    func onRightClickHaptic()
    func onThreeFingerHaptic()
    func onRippleAtCursor(isRight: Bool)
    func onReleaseModifiers()
    func onToggleKeyboard()
    func schedulePendingTapFlush(token: Int64, delayMs: Int64)
    func cancelPendingTapFlush()
    func onScrollFling(vx: CGFloat, vy: CGFloat)
}

extension TrackpadCallbacks {
    func onTapHaptic() {}
    func onScrollFling(vx: CGFloat, vy: CGFloat) {}
}

/// Pure laptop Precision Touchpad state machine.
/// - A single tap waits for `doubleTapWindowMs` so a quick second tap-and-hold starts a
///   single-button drag without sending WM_LBUTTONDBLCLK (which can maximize a window or open a file).
/// - Lifting the second tap quickly within `dragMicroSlopPx` completes a double-click on lift.
/// - A single-finger long press (`longPressTimeoutMs`) right-clicks on lift and never starts a drag.
/// - A two-finger tap also right-clicks. The cursor stays in place on lift.
/// - A parallel two-finger drag scrolls naturally on both axes, even when zoomed in.
/// - A two-finger pinch zooms and pans the canvas, including on virtual displays.
/// - A three-finger tap toggles the keyboard bar.
final class TrackpadGestureController {
    private let touchSlop: CGFloat
    private let dragMicroSlopPx: CGFloat
    private let doubleTapMaxDistPx: CGFloat
    private unowned let callbacks: TrackpadCallbacks
    private let densityScale: CGFloat
    private let longPressTimeoutMs: Int64
    private let doubleTapWindowMs: Int64
    private let doubleTapLiftMaxMs: Int64
    private let twoFingerTapLimitMs: Int64
    private let threeFingerTapLimitMs: Int64

    private struct PendingTap {
        let token: Int64
        let upMs: Int64
        let upPos: CGPoint
        let cursor: CGPoint
    }

    private var nextTapToken: Int64 = 0
    private var pendingTap: PendingTap?
    private(set) var mode: PadGesture = .done
    private(set) var leftButtonDown = false

    private var startPos = CGPoint.zero
    private var suppressTap = false
    private var downTime: Int64 = 0
    private var prevSinglePos = CGPoint.zero
    private var prevMoveMs: Int64 = 0

    private var multiDownMs: Int64 = 0
    private var multiStartCentroid = CGPoint.zero
    private var multiStartSpan: CGFloat = 0
    private var prevCentroid: CGPoint?
    private var prevPinchSpan: CGFloat = 0
    private var twoFingerTapEligible = false
    private let scrollEmitter: TwoFingerScrollEmitter

    init(
        touchSlop: CGFloat,
        dragMicroSlopPx: CGFloat,
        doubleTapMaxDistPx: CGFloat,
        pinchSlopPx _: CGFloat,
        callbacks: TrackpadCallbacks,
        densityScale: CGFloat = 1,
        longPressTimeoutMs: Int64 = gestureLongPressMs,
        doubleTapWindowMs: Int64 = trackpadDoubleTapWindowMs,
        doubleTapLiftMaxMs: Int64 = trackpadDoubleTapLiftMaxMs,
        twoFingerTapMaxMs twoFingerTapLimitMs: Int64 = twoFingerTapMaxMs,
        threeFingerTapMaxMs threeFingerTapLimitMs: Int64 = threeFingerTapMaxMs
    ) {
        self.touchSlop = touchSlop
        self.dragMicroSlopPx = dragMicroSlopPx
        self.doubleTapMaxDistPx = doubleTapMaxDistPx
        self.callbacks = callbacks
        self.densityScale = densityScale
        self.longPressTimeoutMs = longPressTimeoutMs
        self.doubleTapWindowMs = doubleTapWindowMs
        self.doubleTapLiftMaxMs = doubleTapLiftMaxMs
        self.twoFingerTapLimitMs = twoFingerTapLimitMs
        self.threeFingerTapLimitMs = threeFingerTapLimitMs
        scrollEmitter = TwoFingerScrollEmitter(densityScale: densityScale)
    }

    func hasPendingTap() -> Bool {
        pendingTap != nil
    }

    /// Remaining milliseconds until the single-finger long press fires, or nil if no timer applies.
    func longPressRemainingMs(nowMs: Int64) -> Int64? {
        guard mode == .pending else { return nil }
        return max(longPressTimeoutMs &- (nowMs &- downTime), 1)
    }

    func flushPendingTap() {
        guard let tap = pendingTap else { return }
        pendingTap = nil
        callbacks.cancelPendingTapFlush()
        callbacks.onTapHaptic()
        callbacks.sendMouseMove(nx: tap.cursor.x, ny: tap.cursor.y)
        callbacks.sendMouseButton(button: 0, down: true)
        callbacks.sendMouseButton(button: 0, down: false)
        callbacks.onReleaseModifiers()
    }

    func cancelPendingTap() {
        if pendingTap != nil {
            pendingTap = nil
            callbacks.cancelPendingTapFlush()
        }
    }

    func onPendingTapTimeout(token: Int64) {
        if pendingTap?.token == token {
            flushPendingTap()
        }
    }

    func onFirstDown(pos: CGPoint, nowMs: Int64, suppressTap: Bool = false) {
        self.suppressTap = suppressTap
        startPos = pos
        downTime = nowMs
        prevSinglePos = pos
        prevMoveMs = nowMs
        leftButtonDown = false
        prevCentroid = nil
        prevPinchSpan = 0
        twoFingerTapEligible = false
        scrollEmitter.reset()

        if suppressTap { cancelPendingTap() }
        if let tap = pendingTap {
            let withinTime = (nowMs &- tap.upMs) <= doubleTapWindowMs
            let withinDist = distance(pos, tap.upPos) <= doubleTapMaxDistPx
            if withinTime && withinDist {
                // Consume the first tap and hold the button until the second tap drags or lifts.
                pendingTap = nil
                callbacks.cancelPendingTapFlush()
                callbacks.syncCursorForGestureStart()
                let cursor = callbacks.currentCursor()
                callbacks.sendMouseMove(nx: cursor.x, ny: cursor.y)
                callbacks.sendMouseButton(button: 0, down: true)
                leftButtonDown = true
                callbacks.onTapDragArmedHaptic()
                mode = .tapDragArmed
                return
            }
            flushPendingTap()
        }
        callbacks.syncCursorForGestureStart()
        mode = .pending
    }

    func onLongPressTimeout() {
        guard mode == .pending else { return }
        mode = .longPressed
        callbacks.onLongPressRightBuzz()
        callbacks.onRippleAtCursor(isRight: true)
    }

    /// Handles a pointer update with the positions of the fingers that are currently pressed.
    /// Returns `true` once all fingers have lifted and the gesture has finished.
    @discardableResult
    func onPointerUpdate(pressed: [CGPoint], nowMs: Int64) -> Bool {
        if pressed.isEmpty {
            finishOnAllUp(upMs: nowMs)
            return true
        }

        if pressed.count >= 3 {
            releaseLeftIfHeld()
            let centroid = centroidOf(pressed)
            if mode == .twoPinchLocal || mode == .twoScroll || mode == .longPressed {
                mode = .done
                return false
            }
            if mode != .threePending && mode != .done {
                mode = .threePending
                multiDownMs = nowMs
                multiStartCentroid = centroid
            } else if mode == .threePending &&
                distance(centroid, multiStartCentroid) > CGFloat(Float(touchSlop) * 1.2) {
                mode = .done
            }
            return false
        }

        if pressed.count == 2 {
            releaseLeftIfHeld()
            let centroid = midpoint(pressed[0], pressed[1])
            let span = distance(pressed[0], pressed[1])
            switch mode {
            case .pending, .trackpadMove, .tapDragArmed, .dragging, .longPressed:
                twoFingerTapEligible = !suppressTap && mode == .pending && (nowMs &- downTime) <= twoFingerTapLimitMs
                mode = .twoPending
                multiDownMs = nowMs
                multiStartCentroid = centroid
                multiStartSpan = span
                prevCentroid = centroid
                prevPinchSpan = span
            case .twoPending:
                let spanDiff = abs(Float(span) - Float(multiStartSpan))
                let moveDist = Float(distance(centroid, multiStartCentroid))
                let twoDecisionSlop = max(Float(touchSlop), 12 * Float(densityScale))
                if spanDiff > twoDecisionSlop || moveDist > twoDecisionSlop {
                    let isPinch = spanDiff >= moveDist * 0.65 && spanDiff > Float(touchSlop)
                    if isPinch {
                        mode = .twoPinchLocal
                        callbacks.onLocalPinchPan(
                            centroid: centroid, prevCentroid: prevCentroid, span: span, prevSpan: prevPinchSpan
                        )
                    } else {
                        mode = .twoScroll
                        scrollEmitter.reset(nowMs: multiDownMs)
                        let delta = displacement(from: multiStartCentroid, to: centroid)
                        scrollEmitter.feed(
                            dx: delta.x,
                            dy: delta.y,
                            nowMs: nowMs,
                            sendWheel: { delta, horizontal in self.callbacks.sendWheel(delta: delta, horizontal: horizontal) }
                        )
                    }
                    prevCentroid = centroid
                    prevPinchSpan = span
                }
            case .twoPinchLocal:
                callbacks.onLocalPinchPan(
                    centroid: centroid, prevCentroid: prevCentroid, span: span, prevSpan: prevPinchSpan
                )
                prevCentroid = centroid
                prevPinchSpan = span
            case .twoScroll:
                if let prev = prevCentroid {
                    let delta = displacement(from: prev, to: centroid)
                    scrollEmitter.feed(
                        dx: delta.x,
                        dy: delta.y,
                        nowMs: nowMs,
                        sendWheel: { delta, horizontal in self.callbacks.sendWheel(delta: delta, horizontal: horizontal) }
                    )
                }
                prevCentroid = centroid
                prevPinchSpan = span
            case .threePending, .done:
                break
            }
            return false
        }

        let pos = pressed[0]
        switch mode {
        case .twoPending, .threePending:
            // Wait for the remaining finger to lift so the tap completes.
            break
        case .twoPinchLocal:
            mode = .done
        case .twoScroll:
            scrollEmitter.markTwoFingerScrollEnded(nowMs: nowMs)
            mode = .done
        case .done, .longPressed:
            break
        case .pending, .tapDragArmed:
            let armed = mode == .tapDragArmed
            let slop = armed ? dragMicroSlopPx : touchSlop
            if distance(pos, startPos) > slop {
                mode = armed ? .dragging : .trackpadMove
                prevSinglePos = pos
                prevMoveMs = nowMs
                let delta = displacement(from: startPos, to: pos)
                let dt = CGFloat(Float(max(nowMs &- downTime, 1)))
                callbacks.applyTrackpadDelta(dx: delta.x, dy: delta.y, dtMs: dt, forceSend: armed)
            }
        case .trackpadMove, .dragging:
            let delta = displacement(from: prevSinglePos, to: pos)
            let dt = CGFloat(Float(max(nowMs &- prevMoveMs, 1)))
            prevSinglePos = pos
            prevMoveMs = nowMs
            callbacks.applyTrackpadDelta(dx: delta.x, dy: delta.y, dtMs: dt, forceSend: false)
        }
        return false
    }

    private func finishOnAllUp(upMs: Int64) {
        switch mode {
        case .pending:
            guard !suppressTap else { break }
            let cursor = callbacks.currentCursor()
            nextTapToken &+= 1
            let token = nextTapToken
            pendingTap = PendingTap(token: token, upMs: upMs, upPos: startPos, cursor: cursor)
            callbacks.onRippleAtCursor(isRight: false)
            callbacks.schedulePendingTapFlush(token: token, delayMs: doubleTapWindowMs)
        case .trackpadMove:
            let cursor = callbacks.currentCursor()
            callbacks.sendMouseMove(nx: cursor.x, ny: cursor.y)
        case .tapDragArmed:
            releaseLeftIfHeld()
            if (upMs &- downTime) <= doubleTapLiftMaxMs {
                let cursor = callbacks.currentCursor()
                callbacks.onRippleAtCursor(isRight: false)
                callbacks.sendMouseMove(nx: cursor.x, ny: cursor.y)
                callbacks.sendMouseButton(button: 0, down: true)
                callbacks.sendMouseButton(button: 0, down: false)
            }
            callbacks.onReleaseModifiers()
        case .dragging:
            if leftButtonDown {
                let cursor = callbacks.currentCursor()
                callbacks.sendMouseMove(nx: cursor.x, ny: cursor.y)
                callbacks.sendMouseButton(button: 0, down: false)
                leftButtonDown = false
                callbacks.onReleaseModifiers()
            }
        case .longPressed:
            let cursor = callbacks.currentCursor()
            callbacks.sendMouseMove(nx: cursor.x, ny: cursor.y)
            callbacks.sendMouseButton(button: 1, down: true)
            callbacks.sendMouseButton(button: 1, down: false)
            callbacks.onReleaseModifiers()
        case .twoPending:
            if twoFingerTapEligible && (upMs &- multiDownMs) <= twoFingerTapLimitMs {
                callbacks.onRightClickHaptic()
                callbacks.onRippleAtCursor(isRight: true)
                let cursor = callbacks.currentCursor()
                callbacks.sendMouseMove(nx: cursor.x, ny: cursor.y)
                callbacks.sendMouseButton(button: 1, down: true)
                callbacks.sendMouseButton(button: 1, down: false)
                callbacks.onReleaseModifiers()
            }
        case .threePending:
            if (upMs &- multiDownMs) <= threeFingerTapLimitMs {
                callbacks.onThreeFingerHaptic()
                callbacks.onToggleKeyboard()
            }
        case .twoScroll:
            if let v = scrollEmitter.flingVelocity(upMs: upMs) {
                callbacks.onScrollFling(vx: v.x, vy: v.y)
            }
        case .twoPinchLocal, .done:
            if let v = scrollEmitter.flingVelocity(upMs: upMs) {
                callbacks.onScrollFling(vx: v.x, vy: v.y)
            }
        }
        mode = .done
    }

    /// Called during cleanup (the Kotlin coroutine's `finally`) if a gesture is cancelled mid-gesture.
    func onGestureFinally() {
        releaseLeftIfHeld()
        scrollEmitter.reset()
        mode = .done
    }

    private func releaseLeftIfHeld() {
        if leftButtonDown {
            callbacks.sendMouseButton(button: 0, down: false)
            leftButtonDown = false
        }
    }
}

protocol DirectCallbacks: AnyObject {
    func onMouseTo(pos: CGPoint)
    func sendMouseButton(button: Int, down: Bool)
    func onLocalPinchPan(centroid: CGPoint, prevCentroid: CGPoint?, span: CGFloat, prevSpan: CGFloat)
    func sendWheel(delta: Int, horizontal: Bool)
    func onDragStarted(pos: CGPoint)
    func onDragMoved(pos: CGPoint)
    func onDragEnded()
    func onHoldBuzz()
    func onTapHaptic()
    func onThreeFingerHaptic()
    func onRipple(pos: CGPoint, isRight: Bool)
    func onReleaseModifiers()
    func onToggleKeyboard()
    func onScrollFling(vx: CGFloat, vy: CGFloat)
}

extension DirectCallbacks {
    func onTapHaptic() {}
    func onScrollFling(vx: CGFloat, vy: CGFloat) {}
}

/// Pure Direct Touch state machine using mouse and wheel on any display.
/// - A single-finger tap (lift before 350 ms) left-clicks at the finger position.
/// - Rapid consecutive taps within `doubleTapWindowMs` and `doubleTapMaxDistPx` anchor to the first
///   tap's coordinate and boost drag slop so touchscreen double/triple-clicks hit the exact target.
/// - Moving past `touchSlop` immediately starts a left-button drag.
/// - Holding still for 350 ms right-clicks on lift and never switches to a drag.
/// - A two-finger tap right-clicks at the midpoint.
/// - A parallel two-finger drag scrolls naturally on both axes with inertial fling on lift, even
///   when zoomed in. On entry the cursor moves once to the initial midpoint so Windows scrolls the
///   pane under the fingers.
/// - A two-finger pinch zooms and pans the canvas.
/// - A three-finger tap toggles the keyboard bar.
final class DirectGestureController {
    private let touchSlop: CGFloat
    private let doubleTapMaxDistPx: CGFloat
    private unowned let callbacks: DirectCallbacks
    private let densityScale: CGFloat
    private let longPressTimeoutMs: Int64
    private let doubleTapWindowMs: Int64
    private let twoFingerTapLimitMs: Int64
    private let threeFingerTapLimitMs: Int64

    private(set) var mode: DirectGesture = .done
    private(set) var leftButtonDown = false

    private var startPos = CGPoint.zero
    private var suppressTap = false
    private var tapTargetPos = CGPoint.zero
    private var isMultiTapCandidate = false
    private var lastTapAnchorPos: CGPoint?
    private var lastTapUpMs: Int64 = 0
    private var downMs: Int64 = 0
    private var lastDragPos = CGPoint.zero
    private var multiDownMs: Int64 = 0
    private var multiStartCentroid = CGPoint.zero
    private var multiStartSpan: CGFloat = 0
    private var prevCentroid: CGPoint?
    private var prevSpan: CGFloat = 0
    private var twoFingerTapEligible = false
    private let scrollEmitter: TwoFingerScrollEmitter

    init(
        touchSlop: CGFloat,
        pinchSlopPx _: CGFloat,
        callbacks: DirectCallbacks,
        densityScale: CGFloat = 1,
        longPressTimeoutMs: Int64 = gestureLongPressMs,
        doubleTapWindowMs: Int64 = directDoubleTapWindowMs,
        doubleTapMaxDistPx: CGFloat? = nil,
        twoFingerTapMaxMs twoFingerTapLimitMs: Int64 = twoFingerTapMaxMs,
        threeFingerTapMaxMs threeFingerTapLimitMs: Int64 = threeFingerTapMaxMs
    ) {
        self.touchSlop = touchSlop
        self.doubleTapMaxDistPx = doubleTapMaxDistPx ?? (directDoubleTapMaxDistDp * max(densityScale, 1))
        self.callbacks = callbacks
        self.densityScale = densityScale
        self.longPressTimeoutMs = longPressTimeoutMs
        self.doubleTapWindowMs = doubleTapWindowMs
        self.twoFingerTapLimitMs = twoFingerTapLimitMs
        self.threeFingerTapLimitMs = threeFingerTapLimitMs
        scrollEmitter = TwoFingerScrollEmitter(densityScale: densityScale)
    }

    func longPressRemainingMs(nowMs: Int64) -> Int64? {
        guard mode == .pending else { return nil }
        return max(longPressTimeoutMs &- (nowMs &- downMs), 1)
    }

    func onFirstDown(pos: CGPoint, nowMs: Int64, suppressTap: Bool = false) {
        self.suppressTap = suppressTap
        startPos = pos
        downMs = nowMs
        lastDragPos = pos
        leftButtonDown = false
        prevCentroid = nil
        prevSpan = 0
        twoFingerTapEligible = false
        scrollEmitter.reset()

        if !suppressTap, let anchor = lastTapAnchorPos,
           nowMs >= lastTapUpMs,
           (nowMs &- lastTapUpMs) <= doubleTapWindowMs,
           distance(pos, anchor) <= doubleTapMaxDistPx {
            tapTargetPos = anchor
            isMultiTapCandidate = true
        } else {
            tapTargetPos = pos
            isMultiTapCandidate = false
            lastTapAnchorPos = nil
        }
        mode = .pending
    }

    func onLongPressTimeout() {
        guard mode == .pending else { return }
        mode = .hold
        isMultiTapCandidate = false
        lastTapAnchorPos = nil
        callbacks.onHoldBuzz()
        callbacks.onRipple(pos: startPos, isRight: true)
    }

    @discardableResult
    func onPointerUpdate(pressed: [CGPoint], nowMs: Int64) -> Bool {
        if pressed.isEmpty {
            finishOnAllUp(upMs: nowMs)
            return true
        }

        if pressed.count >= 3 {
            releaseDragIfHeld()
            isMultiTapCandidate = false
            lastTapAnchorPos = nil
            let centroid = centroidOf(pressed)
            if mode == .twoPinch || mode == .twoScroll || mode == .hold {
                mode = .done
                return false
            }
            if mode != .three && mode != .done {
                mode = .three
                multiDownMs = nowMs
                multiStartCentroid = centroid
            } else if mode == .three &&
                distance(centroid, multiStartCentroid) > CGFloat(Float(touchSlop) * 1.2) {
                mode = .done
            }
            return false
        }

        if pressed.count == 2 {
            releaseDragIfHeld()
            isMultiTapCandidate = false
            lastTapAnchorPos = nil
            let centroid = midpoint(pressed[0], pressed[1])
            let span = distance(pressed[0], pressed[1])
            switch mode {
            case .pending, .drag, .hold:
                twoFingerTapEligible = !suppressTap && mode == .pending && (nowMs &- downMs) <= twoFingerTapLimitMs
                mode = .twoPending
                multiDownMs = nowMs
                multiStartCentroid = centroid
                multiStartSpan = span
                prevCentroid = centroid
                prevSpan = span
            case .twoPending:
                let spanDiff = abs(Float(span) - Float(multiStartSpan))
                let moveDist = Float(distance(centroid, multiStartCentroid))
                let twoDecisionSlop = max(Float(touchSlop), 12 * Float(densityScale))
                if spanDiff > twoDecisionSlop || moveDist > twoDecisionSlop {
                    let isPinch = spanDiff >= moveDist * 0.65 && spanDiff > Float(touchSlop)
                    if isPinch {
                        mode = .twoPinch
                        callbacks.onLocalPinchPan(
                            centroid: centroid, prevCentroid: prevCentroid, span: span, prevSpan: prevSpan
                        )
                    } else {
                        mode = .twoScroll
                        scrollEmitter.reset(nowMs: multiDownMs)
                        callbacks.onMouseTo(pos: multiStartCentroid)
                        let delta = displacement(from: multiStartCentroid, to: centroid)
                        scrollEmitter.feed(
                            dx: delta.x,
                            dy: delta.y,
                            nowMs: nowMs,
                            sendWheel: { delta, horizontal in self.callbacks.sendWheel(delta: delta, horizontal: horizontal) }
                        )
                    }
                    prevCentroid = centroid
                    prevSpan = span
                }
            case .twoPinch:
                callbacks.onLocalPinchPan(
                    centroid: centroid, prevCentroid: prevCentroid, span: span, prevSpan: prevSpan
                )
                prevCentroid = centroid
                prevSpan = span
            case .twoScroll:
                if let prev = prevCentroid {
                    let delta = displacement(from: prev, to: centroid)
                    scrollEmitter.feed(
                        dx: delta.x,
                        dy: delta.y,
                        nowMs: nowMs,
                        sendWheel: { delta, horizontal in self.callbacks.sendWheel(delta: delta, horizontal: horizontal) }
                    )
                }
                prevCentroid = centroid
                prevSpan = span
            case .three, .done:
                break
            }
            return false
        }

        let pos = pressed[0]
        switch mode {
        case .pending:
            let effectiveSlop = isMultiTapCandidate ? CGFloat(Float(touchSlop) * 1.75) : touchSlop
            if distance(pos, startPos) > effectiveSlop {
                let downPos = tapTargetPos
                mode = .drag
                isMultiTapCandidate = false
                lastTapAnchorPos = nil
                callbacks.onMouseTo(pos: downPos)
                callbacks.sendMouseButton(button: 0, down: true)
                leftButtonDown = true
                lastDragPos = pos
                callbacks.onMouseTo(pos: pos)
                callbacks.onDragStarted(pos: pos)
            }
        case .drag:
            if pos != lastDragPos {
                lastDragPos = pos
                callbacks.onMouseTo(pos: pos)
                callbacks.onDragMoved(pos: pos)
            }
        case .hold, .twoPending, .three, .done:
            break
        case .twoPinch:
            mode = .done
        case .twoScroll:
            scrollEmitter.markTwoFingerScrollEnded(nowMs: nowMs)
            mode = .done
        }
        return false
    }

    private func finishOnAllUp(upMs: Int64) {
        switch mode {
        case .pending:
            guard !suppressTap else { break }
            lastTapAnchorPos = tapTargetPos
            lastTapUpMs = upMs
            callbacks.onTapHaptic()
            callbacks.onRipple(pos: tapTargetPos, isRight: false)
            callbacks.onMouseTo(pos: tapTargetPos)
            callbacks.sendMouseButton(button: 0, down: true)
            callbacks.sendMouseButton(button: 0, down: false)
            callbacks.onReleaseModifiers()
        case .drag:
            lastTapAnchorPos = nil
            if leftButtonDown {
                callbacks.onMouseTo(pos: lastDragPos)
                callbacks.sendMouseButton(button: 0, down: false)
                leftButtonDown = false
                callbacks.onDragEnded()
                callbacks.onReleaseModifiers()
            }
        case .hold:
            lastTapAnchorPos = nil
            callbacks.onMouseTo(pos: startPos)
            callbacks.sendMouseButton(button: 1, down: true)
            callbacks.sendMouseButton(button: 1, down: false)
            callbacks.onReleaseModifiers()
        case .twoPending:
            lastTapAnchorPos = nil
            if twoFingerTapEligible && (upMs &- multiDownMs) <= twoFingerTapLimitMs {
                callbacks.onHoldBuzz()
                callbacks.onRipple(pos: multiStartCentroid, isRight: true)
                callbacks.onMouseTo(pos: multiStartCentroid)
                callbacks.sendMouseButton(button: 1, down: true)
                callbacks.sendMouseButton(button: 1, down: false)
                callbacks.onReleaseModifiers()
            }
        case .three:
            lastTapAnchorPos = nil
            if (upMs &- multiDownMs) <= threeFingerTapLimitMs {
                callbacks.onThreeFingerHaptic()
                callbacks.onToggleKeyboard()
            }
        case .twoScroll:
            lastTapAnchorPos = nil
            if let v = scrollEmitter.flingVelocity(upMs: upMs) {
                callbacks.onScrollFling(vx: v.x, vy: v.y)
            }
        case .twoPinch, .done:
            lastTapAnchorPos = nil
            if let v = scrollEmitter.flingVelocity(upMs: upMs) {
                callbacks.onScrollFling(vx: v.x, vy: v.y)
            }
        }
        mode = .done
    }

    func onGestureFinally() {
        releaseDragIfHeld()
        isMultiTapCandidate = false
        lastTapAnchorPos = nil
        scrollEmitter.reset()
        mode = .done
    }

    private func releaseDragIfHeld() {
        if leftButtonDown {
            callbacks.sendMouseButton(button: 0, down: false)
            leftButtonDown = false
            callbacks.onDragEnded()
        }
    }
}

// Keep Kotlin's single-precision intermediate results at gesture and integer emission thresholds.
final class TwoFingerScrollEmitter {
    private let densityScale: CGFloat
    private var scrollAccumX: CGFloat = 0
    private var scrollAccumY: CGFloat = 0
    private var lastSampleMs: Int64?
    private var lastMoveMs: Int64?
    private var scrollEndMs: Int64?
    private var velX: Float = 0
    private var velY: Float = 0

    init(densityScale: CGFloat) {
        self.densityScale = densityScale
    }

    func reset(nowMs: Int64? = nil) {
        scrollAccumX = 0
        scrollAccumY = 0
        lastSampleMs = nowMs
        lastMoveMs = nil
        scrollEndMs = nil
        velX = 0
        velY = 0
    }

    /// Snapshots the end of two-finger contact when one finger lifts slightly before the other (`2 -> 1 -> 0`).
    func markTwoFingerScrollEnded(nowMs: Int64) {
        guard let moveMs = lastMoveMs else { return }
        if (nowMs &- moveMs) <= scrollFlingMaxIdleMs {
            scrollEndMs = nowMs
        } else {
            velX = 0
            velY = 0
            lastMoveMs = nil
            scrollEndMs = nil
        }
    }

    func feed(dx: CGFloat, dy: CGFloat, nowMs: Int64? = nil, sendWheel: (Int, Bool) -> Void) {
        var effDx = Float(dx)
        var effDy = Float(dy)
        if abs(effDy) >= abs(effDx) * 1.5 {
            if abs(effDy) >= abs(effDx) * 2.0 {
                scrollAccumX = 0
                velX = 0
            }
            effDx = 0
        } else if abs(effDx) >= abs(effDy) * 1.5 {
            if abs(effDx) >= abs(effDy) * 2.0 {
                scrollAccumY = 0
                velY = 0
            }
            effDy = 0
        }
        if let now = nowMs {
            if let prev = lastSampleMs {
                let dt = Float(max(now &- prev, 1))
                let instVx = effDx / dt
                let instVy = effDy / dt
                if velX * instVx < 0 { velX = 0 }
                if velY * instVy < 0 { velY = 0 }
                let alpha: Float = (velX == 0 && velY == 0) ? 1.0 : 0.45
                velX = velX * (1 - alpha) + instVx * alpha
                velY = velY * (1 - alpha) + instVy * alpha
            }
            lastSampleMs = now
            if effDx != 0 || effDy != 0 {
                lastMoveMs = now
            }
        }
        let scale = max(Float(densityScale), 0.01)
        let unitsPerDp: Float = 4.5
        let unitsY = (effDy / scale) * unitsPerDp
        let unitsX = (-effDx / scale) * unitsPerDp
        // Immediate direction reversal: discard opposing residual so reverse scroll has zero dead-zone lag.
        if unitsY != 0 && unitsY * Float(scrollAccumY) < 0 {
            scrollAccumY = 0
        }
        if unitsX != 0 && unitsX * Float(scrollAccumX) < 0 {
            scrollAccumX = 0
        }
        scrollAccumY = CGFloat(Float(scrollAccumY) + unitsY)
        scrollAccumX = CGFloat(Float(scrollAccumX) + unitsX)
        if abs(scrollAccumY) >= 20 {
            let step = truncatedInt(Float(scrollAccumY))
            scrollAccumY = CGFloat(Float(scrollAccumY) - Float(step))
            sendWheel(step, false)
        }
        if abs(scrollAccumX) >= 20 {
            let step = truncatedInt(Float(scrollAccumX))
            scrollAccumX = CGFloat(Float(scrollAccumX) - Float(step))
            sendWheel(step, true)
        }
    }

    /// Returns initial fling velocity (in points/ms) if the fingers lifted while actively scrolling fast enough.
    func flingVelocity(upMs: Int64) -> CGPoint? {
        defer {
            velX = 0
            velY = 0
            lastMoveMs = nil
            scrollEndMs = nil
        }
        guard let moveMs = lastMoveMs else { return nil }
        if let endMs = scrollEndMs {
            guard (upMs &- endMs) <= scrollFlingStaggeredLiftMaxMs else { return nil }
        } else {
            guard (upMs &- moveMs) <= scrollFlingMaxIdleMs else { return nil }
        }
        let scale = max(Float(densityScale), 0.01)
        let normSpeed = hypot(velX, velY) / scale
        guard normSpeed >= Float(scrollFlingMinVelocityPtPerMs) else { return nil }
        // Cap maximum initial fling speed to prevent runaway scrolling.
        let maxNormSpeed: Float = 4.8
        let clampRatio = normSpeed > maxNormSpeed ? (maxNormSpeed / normSpeed) : 1.0
        return CGPoint(x: CGFloat(velX * clampRatio), y: CGFloat(velY * clampRatio))
    }
}

/// Pure-logic inertial scroll momentum engine driven frame-by-frame after a two-finger scroll fling.
final class ScrollMomentumEngine {
    private let emitter: TwoFingerScrollEmitter
    private let densityScale: CGFloat
    private(set) var vx: CGFloat = 0
    private(set) var vy: CGFloat = 0
    private(set) var isActive = false

    init(densityScale: CGFloat = 1) {
        self.densityScale = densityScale
        self.emitter = TwoFingerScrollEmitter(densityScale: densityScale)
    }

    func start(vx: CGFloat, vy: CGFloat) {
        let scale = max(densityScale, 0.01)
        let speed = hypot(vx, vy) / scale
        guard speed >= scrollFlingMinVelocityPtPerMs else {
            stop()
            return
        }
        self.vx = vx
        self.vy = vy
        self.isActive = true
        self.emitter.reset()
    }

    func stop() {
        vx = 0
        vy = 0
        isActive = false
        emitter.reset()
    }

    /// Advances inertial scrolling by `dtMs` milliseconds. Returns `true` while momentum continues.
    @discardableResult
    func step(dtMs: CGFloat, sendWheel: (Int, Bool) -> Void) -> Bool {
        guard isActive else { return false }
        let clampedDt = min(max(dtMs, 1), 50)
        // Exponential friction decay (~0.92 per 16ms frame).
        let decay = CGFloat(pow(0.92, Double(clampedDt) / 16.0))
        vx *= decay
        vy *= decay
        let scale = max(densityScale, 0.01)
        let normSpeed = hypot(vx, vy) / scale
        if normSpeed < 0.05 {
            stop()
            return false
        }
        emitter.feed(dx: vx * clampedDt, dy: vy * clampedDt, sendWheel: sendWheel)
        return true
    }
}

// Float.toInt() truncates toward zero and saturates at Kotlin's 32-bit Int limits.
private func truncatedInt(_ value: Float) -> Int {
    if value.isNaN { return 0 }
    let bounded = min(max(Double(value), Double(Int32.min)), Double(Int32.max))
    return Int(bounded)
}

private func displacement(from start: CGPoint, to end: CGPoint) -> CGPoint {
    let dx = Float(end.x) - Float(start.x)
    let dy = Float(end.y) - Float(start.y)
    return CGPoint(x: CGFloat(dx), y: CGFloat(dy))
}

private func distance(_ a: CGPoint, _ b: CGPoint) -> CGFloat {
    let delta = displacement(from: b, to: a)
    return CGFloat(Float(hypot(delta.x, delta.y)))
}

private func midpoint(_ a: CGPoint, _ b: CGPoint) -> CGPoint {
    let x = (Float(a.x) + Float(b.x)) * 0.5
    let y = (Float(a.y) + Float(b.y)) * 0.5
    return CGPoint(x: CGFloat(x), y: CGFloat(y))
}

private func centroidOf(_ points: [CGPoint]) -> CGPoint {
    var x: Float = 0
    var y: Float = 0
    for point in points {
        x += Float(point.x)
        y += Float(point.y)
    }
    let count = Float(points.count)
    return CGPoint(x: CGFloat(x / count), y: CGFloat(y / count))
}
