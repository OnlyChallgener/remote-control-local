package com.rc.android.ui

import androidx.compose.ui.geometry.Offset
import kotlin.math.abs

internal const val GESTURE_LONG_PRESS_MS = 380L
internal const val DIRECT_LONG_PRESS_MS = 300L
internal const val DIRECT_HOLD_DRAG_SLOP_DP = 10f
internal const val DIRECT_DOUBLE_TAP_WINDOW_MS = 400L
internal const val DIRECT_DOUBLE_TAP_MAX_DIST_DP = 44f
internal const val GESTURE_LONG_PRESS_RING_DELAY_MS = 100L
internal const val TRACKPAD_DOUBLE_TAP_WINDOW_MS = 180L
internal const val TRACKPAD_DOUBLE_TAP_LIFT_MAX_MS = 260L
internal const val TWO_FINGER_TAP_MAX_MS = 270L
internal const val THREE_FINGER_TAP_MAX_MS = 280L

internal data class TouchPoint(val id: Long, val pos: Offset, val uptimeMs: Long = 0L)

/** Event-local slots. Gesture anchors that outlive an event must snapshot their values. */
internal class TouchPointBuffer {
    class Slot(var id: Long, var pos: Offset, var uptimeMs: Long) {
        fun snapshot() = TouchPoint(id, pos, uptimeMs)
    }

    private val slots = ArrayList<Slot>(4)
    var size = 0
        private set

    operator fun get(index: Int) = slots[index]
    fun clear() { size = 0 }
    fun add(id: Long, pos: Offset, uptimeMs: Long) {
        if (size == slots.size) slots.add(Slot(id, pos, uptimeMs)) else {
            val slot = slots[size]
            slot.id = id
            slot.pos = pos
            slot.uptimeMs = uptimeMs
        }
        size++
    }

    fun indexOfId(id: Long): Int {
        for (i in 0 until size) if (slots[i].id == id) return i
        return -1
    }
}

private fun List<TouchPoint>.toBuffer() = TouchPointBuffer().also { buffer ->
    for (point in this) buffer.add(point.id, point.pos, point.uptimeMs)
}

internal data class TwoFingerPolicy(
    val anchorCursorOnScrollStart: Boolean,
    val recenterCursorOnPinch: Boolean,
    val allowPinchToSinglePanHandoff: Boolean,
    val rightClickAtCentroid: Boolean,
) {
    companion object {
        val Trackpad = TwoFingerPolicy(false, false, false, false)
        val Direct = TwoFingerPolicy(true, false, true, true)
    }
}

internal interface TwoFingerCallbacks {
    fun onCancelScrollFling(): Boolean = false
    fun onLocalPinchPan(centroid: Offset, prevCentroid: Offset, span: Float, prevSpan: Float, recenterCursor: Boolean)
    fun onPinchEnded() {}
    fun sendWheel(delta: Int, horizontal: Boolean)
    fun onTwoFingerScrollFling(velocity: Float, horizontal: Boolean, carry: WheelCarry) {}
    fun onScrollStart(anchor: Offset?)
    fun onTwoFingerTap(anchor: Offset?)
    fun onThreeFingerHaptic()
    fun onToggleKeyboard()
}

// Finger-driven motion and its deceleration share the exact same fractional wheel debt.
internal class WheelCarry {
    private var units = 0f

    fun add(delta: Float): Int {
        units += delta
        if (abs(units) < 12f) return 0
        val step = units.toInt()
        units -= step
        return step
    }
}

/** Velocity over the last 60 ms of hardware time, interpolating the oldest interval. */
private class MotionWindow {
    // Monotonic hardware milliseconds, equal timestamps coalesced: at most 60 distinct
    // in-window positions, one interpolation anchor and one incoming sample.
    private val times = LongArray(64)
    private val xs = FloatArray(times.size)
    private val ys = FloatArray(times.size)
    private var first = 0
    private var last = 0
    private fun next(index: Int) = (index + 1) % times.size

    private fun put(pos: Offset, ms: Long) {
        xs[last] = pos.x
        ys[last] = pos.y
        times[last] = ms
    }

    fun reset(pos: Offset, ms: Long) {
        first = 0
        last = 0
        put(pos, ms)
    }

    fun sample(pos: Offset, ms: Long): Offset {
        if (times[last] != ms) last = next(last)
        put(pos, ms)
        val cutoff = ms - 60L
        while (first != last && times[next(first)] <= cutoff) first = next(first)
        if (first == last) return Offset.Zero
        val firstPos = Offset(xs[first], ys[first])
        if (times[first] >= cutoff) return (pos - firstPos) * (1000f / (ms - times[first]))
        val second = next(first)
        // No intervening events during a dwell: start the window at the last known position.
        if (second == last) return (pos - firstPos) * (1000f / 60f)
        val t = (cutoff - times[first]).toFloat() / (times[second] - times[first])
        val start = firstPos + (Offset(xs[second], ys[second]) - firstPos) * t
        return (pos - start) * (1000f / 60f)
    }
}

private class TwoFingerScrollEmitter(
    private val density: Float,
    private val callbacks: TwoFingerCallbacks,
) {
    private var horizontal = false
    private var crossTravel = 0f
    private var carry = WheelCarry()
    private var velocity = 0f
    private var lastMoveMs: Long? = null
    var emitted = 0
        private set

    fun lock(displacement: Offset) {
        horizontal = abs(displacement.x) > 1.2f * abs(displacement.y)
    }

    fun stop() {
        velocity = 0f
        lastMoveMs = null
        crossTravel = 0f
        carry = WheelCarry()
    }

    fun feed(delta: Offset, speed: Offset, nowMs: Long) {
        val along = if (horizontal) delta.x else delta.y
        val cross = if (horizontal) delta.y else delta.x
        if (abs(cross) > 2f * abs(along)) {
            crossTravel = if (crossTravel * cross < 0f) cross else crossTravel + cross
            if (abs(crossTravel) >= 28f * density) {
                horizontal = !horizontal
                stop()
            }
        } else if (along != 0f) {
            crossTravel = 0f
        }
        val dp = (if (horizontal) -delta.x else delta.y) / density
        if (dp == 0f) return
        val dpPerSec = (if (horizontal) -speed.x else speed.y) / density
        val t = ((abs(dpPerSec) - 120f) / 1080f).coerceIn(0f, 1f)
        val gain = 3f + 6f * t * t * (3f - 2f * t)
        velocity = dpPerSec * gain
        lastMoveMs = nowMs
        val step = carry.add(dp * gain)
        if (step != 0) {
            emitted += abs(step)
            callbacks.sendWheel(step, horizontal)
        }
    }

    fun fling(upMs: Long) {
        val idle = upMs - (lastMoveMs ?: return)
        val factor = ((120L - idle) / 75f).coerceIn(0f, 1f)
        val speed = velocity.coerceIn(-2600f, 2600f) * factor
        if (abs(speed) >= 160f) callbacks.onTwoFingerScrollFling(speed, horizontal, carry)
    }
}

private enum class MultiPhase { Pending, Scroll, Pinch, Three, Suspended, Pan, Ended }

/** One arbiter owns each multi-finger sequence, including staggered lifts and re-contact. */
private class TwoFingerArbitrator(
    private val policy: TwoFingerPolicy,
    private val callbacks: TwoFingerCallbacks,
    private val touchSlop: Float,
    private val density: Float,
    explicitPinchSlopPx: Float,
    private val twoTapMs: Long,
    private val threeTapMs: Long,
    first: TouchPoint,
    firstTravel: Float,
    canTap: Boolean,
    points: TouchPointBuffer,
    private var remoteAllowed: Boolean = true,
) {
    private val downMs = points[0].uptimeMs
    private val slop = if (downMs - first.uptimeMs <= 60L) 8f * density else touchSlop.coerceIn(8f * density, 10f * density)
    private val pinchThreshold = maxOf(1.25f * slop, explicitPinchSlopPx)
    private val motion = MotionWindow()
    private val scroll = TwoFingerScrollEmitter(density, callbacks)
    private val tapOrigins = TouchPointBuffer().apply { add(first.id, first.pos, first.uptimeMs) }
    private var tapEligible = canTap && firstTravel < slop && points.indexOfId(first.id) >= 0
    private var tapDownMs = downMs
    private var previousCount = points.size
    private var a0 = points[0].snapshot()
    private var b0 = points[1].snapshot()
    private var span0 = 0f
    private var startCenter = Offset.Zero
    private var prevCenter = Offset.Zero
    private var prevSpan = 0f
    private var pinchCandidate = false
    private var hadPinch = false
    private var scrollStartMs = 0L
    private var remaining: TouchPoint? = null
    var phase = MultiPhase.Pending
        private set
    val visiblePhase: MultiPhase get() = if (remaining != null) MultiPhase.Suspended else phase

    init {
        for (i in 0 until points.size) {
            val p = points[i]
            if (tapOrigins.indexOfId(p.id) < 0) tapOrigins.add(p.id, p.pos, p.uptimeMs)
            observe(p.id, p.pos)
        }
        when {
            points.size == 2 -> rebase(points)
            points.size in 3..4 && tapEligible -> phase = MultiPhase.Three
            else -> phase = MultiPhase.Ended
        }
    }

    fun observe(id: Long, pos: Offset) {
        if (!tapEligible) return
        val i = tapOrigins.indexOfId(id)
        if (i < 0 || (pos - tapOrigins[i].pos).getDistance() >= slop) tapEligible = false
    }

    private fun rebase(points: TouchPointBuffer) {
        a0 = points[0].snapshot()
        b0 = points[1].snapshot()
        startCenter = (a0.pos + b0.pos) * 0.5f
        span0 = (a0.pos - b0.pos).getDistance()
        prevCenter = startCenter
        prevSpan = span0
        pinchCandidate = false
        motion.reset(startCenter, a0.uptimeMs)
        remaining = null
    }

    fun update(points: TouchPointBuffer, allowRemote: Boolean = true, zoom: Float = 1f) {
        if (phase == MultiPhase.Ended) return
        val now = points[0].uptimeMs
        if (!allowRemote) remoteAllowed = false
        val count = points.size
        if (count > 4 || (count >= 3 && phase != MultiPhase.Three)) {
            if (count !in 3..4 || phase != MultiPhase.Pending || remaining != null ||
                now - downMs > threeTapMs ||
                points.indexOfId(a0.id) < 0 || points.indexOfId(b0.id) < 0
            ) {
                phase = MultiPhase.Ended
                return
            }
            for (i in 0 until count) {
                val p = points[i]
                if (tapOrigins.indexOfId(p.id) < 0) tapOrigins.add(p.id, p.pos, p.uptimeMs)
            }
            phase = MultiPhase.Three
        } else if (phase == MultiPhase.Three && count == 4 && previousCount == 3) {
            var missingOrigin = false
            for (i in 0 until tapOrigins.size) {
                if (points.indexOfId(tapOrigins[i].id) < 0) {
                    missingOrigin = true
                    break
                }
            }
            if (tapOrigins.size != 3 || remaining != null ||
                now - downMs > threeTapMs ||
                missingOrigin
            ) {
                phase = MultiPhase.Ended
                return
            }
            for (i in 0 until count) {
                val p = points[i]
                if (tapOrigins.indexOfId(p.id) < 0) tapOrigins.add(p.id, p.pos, p.uptimeMs)
            }
        } else if (count > previousCount) {
            tapEligible = false
        }
        previousCount = count
        for (i in 0 until count) observe(points[i].id, points[i].pos)
        if (phase == MultiPhase.Three) {
            if (!tapEligible) phase = MultiPhase.Ended
            return
        }
        val survivor = remaining
        if (count == 1) {
            val p = points[0]
            if (survivor == null) {
                remaining = p.snapshot()
            } else if (survivor.id != p.id) {
                phase = MultiPhase.Ended
            } else if (phase == MultiPhase.Pinch && policy.allowPinchToSinglePanHandoff &&
                zoom > 1.02f && (p.pos - survivor.pos).getDistance() > touchSlop
            ) {
                // Consume the dead zone. Future deltas start at the crossing, never at the old centroid.
                phase = MultiPhase.Pan
                remaining = null
            }
            return
        }
        if (phase == MultiPhase.Pan) {
            // Direct retained one finger across a pinch. Adding a finger returns to the same
            // pinch, not a fresh scroll candidate, even after local panning.
            phase = MultiPhase.Pinch
            hadPinch = true
            rebase(points)
            return
        }
        if (survivor != null) {
            if (now - survivor.uptimeMs > 160L || points.indexOfId(survivor.id) < 0) {
                phase = MultiPhase.Ended
                return
            }
            scroll.stop()
            rebase(points)
            return
        }
        val a = if (points[0].id == a0.id) points[0] else points[1]
        val b = if (points[0].id == a0.id) points[1] else points[0]
        if (a.id != a0.id || b.id != b0.id) {
            tapEligible = false
            scroll.stop()
            rebase(points)
            return
        }
        val center = (a.pos + b.pos) * 0.5f
        val span = (a.pos - b.pos).getDistance()
        val velocity = motion.sample(center, now)
        val u = a.pos - a0.pos
        val v = b.pos - b0.pos
        val mid = (u + v) * 0.5f
        val m = mid.getDistance()
        val s = abs(span - span0)
        val dot = u.x * v.x + u.y * v.y
        if (phase == MultiPhase.Pending) {
            val shared = if (m == 0f) 0f else minOf(u.x * mid.x + u.y * mid.y, v.x * mid.x + v.y * mid.y) / m
            val pinch = s >= pinchThreshold && s >= 0.85f * m
            when {
                m >= slop && dot > 0f && shared >= 0.5f * slop && s < 1.25f * m -> {
                    phase = MultiPhase.Scroll
                    scrollStartMs = now
                    scroll.lock(mid)
                    if (remoteAllowed) callbacks.onScrollStart(if (policy.anchorCursorOnScrollStart) startCenter else null)
                }
                pinch && (pinchCandidate || minOf(u.getDistance(), v.getDistance()) >= 0.5f * slop || s >= 2f * slop) -> {
                    phase = MultiPhase.Pinch
                    hadPinch = true
                }
            }
            pinchCandidate = pinch
        } else if (phase == MultiPhase.Scroll && now - scrollStartMs <= 180L && scroll.emitted < 120 &&
            dot < 0f && s >= maxOf(18f * density, pinchThreshold)
        ) {
            // dot < 0 has exactly the sign of cos(theta). Re-anchor without applying the spread twice.
            scroll.stop()
            phase = MultiPhase.Pinch
            hadPinch = true
            prevCenter = center
            prevSpan = span
            return
        }
        when (phase) {
            MultiPhase.Scroll -> if (remoteAllowed) {
                scroll.feed(center - prevCenter, velocity, now)
            } else {
                callbacks.onLocalPinchPan(center, prevCenter, span, span, false)
            }
            MultiPhase.Pinch -> callbacks.onLocalPinchPan(center, prevCenter, span, prevSpan, policy.recenterCursorOnPinch)
            else -> Unit
        }
        prevCenter = center
        prevSpan = span
    }

    fun finish(upMs: Long) {
        when (phase) {
            MultiPhase.Pending -> if (remoteAllowed && tapEligible && upMs - tapDownMs <= twoTapMs) {
                callbacks.onTwoFingerTap(if (policy.rightClickAtCentroid) startCenter else null)
            }
            MultiPhase.Three -> if (remoteAllowed && tapEligible && upMs - tapDownMs <= threeTapMs) {
                callbacks.onThreeFingerHaptic()
                callbacks.onToggleKeyboard()
            }
            MultiPhase.Scroll -> if (remoteAllowed) scroll.fling(upMs)
            MultiPhase.Pinch -> callbacks.onPinchEnded()
            MultiPhase.Ended -> if (hadPinch) callbacks.onPinchEnded()
            else -> Unit
        }
    }
}

internal enum class PadGesture {
    Pending,
    TrackpadMove,
    TapDragArmed,
    Dragging,
    LongPressed,
    TwoPending,
    TwoPinchLocal,
    TwoScroll,
    ThreePending,
    Done,
}

internal enum class DirectGesture {
    Pending,
    Pan,
    Drag,
    Hold,
    TwoPending,
    TwoPinch,
    TwoScroll,
    Three,
    Done,
}

internal interface TrackpadCallbacks : TwoFingerCallbacks {
    fun confirmedTapUp(nx: Float, ny: Float)
    fun currentCursor(): Pair<Float, Float>
    fun sendMouseMove(nx: Float, ny: Float)
    fun sendMouseButton(button: Int, down: Boolean)
    fun applyTrackpadDelta(dx: Float, dy: Float, dtMs: Float, forceSend: Boolean)
    override fun onScrollStart(anchor: Offset?) {}
    fun onTapHaptic() {}
    fun onTapDragArmedHaptic()
    fun onLongPressRightBuzz()
    fun onLongPressArmed() {}
    fun onLongPressCleared() {}
    fun onRightClickHaptic()
    fun onRippleAtCursor(isRight: Boolean)
    fun onReleaseModifiers()
    fun schedulePendingTapFlush(token: Long, delayMs: Long)
    fun cancelPendingTapFlush()

    override fun onTwoFingerTap(anchor: Offset?) {
        onRightClickHaptic()
        val (cx, cy) = currentCursor()
        onRippleAtCursor(isRight = true)
        sendMouseMove(cx, cy)
        sendMouseButton(1, true)
        sendMouseButton(1, false)
        onReleaseModifiers()
    }
}

/**
 * Pure laptop Precision Touchpad state machine:
 * - Single tap is held back for [doubleTapWindowMs] so a quick second tap-and-hold starts a clean
 *   single-button drag without sending WM_LBUTTONDBLCLK (no accidental title-bar maximize / file open).
 * - Second tap lifted quickly without moving past [dragMicroSlopPx] completes a clean double-click on lift.
 * - Single-finger long-press ([longPressTimeoutMs]) is strictly right-click on lift (never drag).
 * - Two-finger tap is also right-click. No cursor fling on lift.
 * - Two-finger parallel drag always scrolls naturally (vertical & horizontal) with gentle fling inertia.
 * - Two-finger pinch zooms & pans the canvas.
 * - Three-finger tap toggles the keyboard bar.
 */
internal class TrackpadGestureController(
    private val touchSlop: Float,
    private val dragMicroSlopPx: Float,
    private val doubleTapMaxDistPx: Float,
    private val pinchSlopPx: Float = 0f,
    private val callbacks: TrackpadCallbacks,
    private val densityScale: Float = 1f,
    private val longPressTimeoutMs: Long = GESTURE_LONG_PRESS_MS,
    private val doubleTapWindowMs: Long = TRACKPAD_DOUBLE_TAP_WINDOW_MS,
    private val doubleTapLiftMaxMs: Long = TRACKPAD_DOUBLE_TAP_LIFT_MAX_MS,
    private val twoFingerTapMaxMs: Long = TWO_FINGER_TAP_MAX_MS,
    private val threeFingerTapMaxMs: Long = THREE_FINGER_TAP_MAX_MS,
) {
    private data class PendingTap(
        val token: Long,
        val upMs: Long,
        val upPos: Offset,
        val cursorX: Float,
        val cursorY: Float,
    )

    private var nextTapToken = 0L
    private var pendingTap: PendingTap? = null

    var mode: PadGesture = PadGesture.Done
        private set
    var leftButtonDown: Boolean = false
        private set

    private var startPos = Offset.Zero
    private var downTime = 0L
    private var lastEventMs = 0L
    private var prevSinglePos = Offset.Zero
    private var prevMoveMs = 0L

    private var firstId = 0L
    private var firstTravel = 0f
    private var suppressTap = false
    private var multi: TwoFingerArbitrator? = null

    fun hasPendingTap(): Boolean = pendingTap != null

    /** Remaining ms until single-finger long-press fires, or null if no timer applies. */
    fun longPressRemainingMs(nowMs: Long): Long? {
        if (mode != PadGesture.Pending) return null
        return (longPressTimeoutMs - (nowMs - downTime)).coerceAtLeast(0L)
    }

    fun flushPendingTap() {
        val tap = pendingTap ?: return
        pendingTap = null
        callbacks.cancelPendingTapFlush()
        callbacks.onTapHaptic()
        callbacks.onRippleAtCursor(isRight = false)
        callbacks.sendMouseMove(tap.cursorX, tap.cursorY)
        callbacks.sendMouseButton(0, true)
        callbacks.confirmedTapUp(tap.cursorX, tap.cursorY)
        callbacks.onReleaseModifiers()
    }

    fun cancelPendingTap() {
        if (pendingTap != null) {
            pendingTap = null
            callbacks.cancelPendingTapFlush()
        }
    }

    fun onPendingTapTimeout(token: Long) {
        if (pendingTap?.token == token) {
            flushPendingTap()
        }
    }

    fun onFirstDown(pos: Offset, nowMs: Long, id: Long = 0L) {
        startPos = pos
        downTime = nowMs
        lastEventMs = nowMs
        prevSinglePos = pos
        prevMoveMs = nowMs
        leftButtonDown = false
        firstId = id
        firstTravel = 0f
        multi = null
        suppressTap = callbacks.onCancelScrollFling()
        if (suppressTap) cancelPendingTap()

        val tap = pendingTap
        if (tap != null) {
            val withinTime = (nowMs - tap.upMs) <= doubleTapWindowMs
            val withinDist = (pos - tap.upPos).getDistance() <= doubleTapMaxDistPx
            if (withinTime && withinDist) {
                // Consume Tap 1 without ever sending Click 1: immediately engage LeftDown so
                // dragging starts cleanly from a single button press, and lifting quickly finishes
                // a double-click on lift.
                pendingTap = null
                callbacks.cancelPendingTapFlush()
                val (cx, cy) = callbacks.currentCursor()
                callbacks.sendMouseMove(cx, cy)
                callbacks.sendMouseButton(0, true)
                leftButtonDown = true
                callbacks.onTapDragArmedHaptic()
                mode = PadGesture.TapDragArmed
                return
            } else {
                flushPendingTap()
            }
        }
        mode = PadGesture.Pending
    }

    fun onLongPressTimeout() {
        if (mode != PadGesture.Pending) return
        mode = PadGesture.LongPressed
        callbacks.onLongPressRightBuzz()
        callbacks.onLongPressArmed()
    }

    fun onFingerLift(point: TouchPoint) = onFingerLift(point.id, point.pos)

    fun onFingerLift(id: Long, pos: Offset) {
        if (id == firstId) firstTravel = maxOf(firstTravel, (pos - startPos).getDistance())
        multi?.observe(id, pos)
    }

    fun onTouchPoints(pressed: List<TouchPoint>, nowMs: Long): Boolean =
        onTouchPoints(pressed.toBuffer(), nowMs)

    fun onTouchPoints(pressed: TouchPointBuffer, nowMs: Long): Boolean {
        val eventDtMs = (nowMs - lastEventMs).coerceIn(4L, 32L)
        lastEventMs = nowMs
        if (pressed.size == 0) {
            finishOnAllUp(nowMs)
            return true
        }
        if (pressed.size > 1 || multi != null) {
            clearLongPressIfArmed()
            releaseLeftIfHeld()
            val active = multi
            val gesture = if (active == null) {
                TwoFingerArbitrator(
                    TwoFingerPolicy.Trackpad, callbacks, touchSlop, densityScale, pinchSlopPx,
                    twoFingerTapMaxMs, threeFingerTapMaxMs, TouchPoint(firstId, startPos, downTime), firstTravel,
                    !suppressTap && mode == PadGesture.Pending && nowMs - downTime <= twoFingerTapMaxMs, pressed,
                ).also { multi = it }
            } else {
                active.update(pressed)
                active
            }
            mode = when (gesture.visiblePhase) {
                MultiPhase.Pending -> PadGesture.TwoPending
                MultiPhase.Scroll -> PadGesture.TwoScroll
                MultiPhase.Pinch -> PadGesture.TwoPinchLocal
                MultiPhase.Three -> PadGesture.ThreePending
                else -> PadGesture.Done
            }
            return false
        }

        val pos = pressed[0].pos
        firstTravel = maxOf(firstTravel, (pos - startPos).getDistance())
        when (mode) {
            PadGesture.Pending -> {
                if ((pos - startPos).getDistance() > touchSlop) {
                    mode = PadGesture.TrackpadMove
                    prevSinglePos = pos
                    prevMoveMs = nowMs
                    callbacks.applyTrackpadDelta(
                        dx = pos.x - startPos.x,
                        dy = pos.y - startPos.y,
                        dtMs = eventDtMs.toFloat(),
                        forceSend = false,
                    )
                }
            }
            PadGesture.TrackpadMove -> {
                val dx = pos.x - prevSinglePos.x
                val dy = pos.y - prevSinglePos.y
                val dt = (nowMs - prevMoveMs).coerceAtLeast(1L).toFloat()
                prevSinglePos = pos
                prevMoveMs = nowMs
                callbacks.applyTrackpadDelta(dx, dy, dt, forceSend = false)
            }
            PadGesture.TapDragArmed -> {
                if ((pos - startPos).getDistance() > dragMicroSlopPx) {
                    mode = PadGesture.Dragging
                    prevSinglePos = pos
                    prevMoveMs = nowMs
                    callbacks.applyTrackpadDelta(
                        dx = pos.x - startPos.x,
                        dy = pos.y - startPos.y,
                        dtMs = eventDtMs.toFloat(),
                        forceSend = true,
                    )
                }
            }
            PadGesture.Dragging -> {
                val dx = pos.x - prevSinglePos.x
                val dy = pos.y - prevSinglePos.y
                val dt = (nowMs - prevMoveMs).coerceAtLeast(1L).toFloat()
                prevSinglePos = pos
                prevMoveMs = nowMs
                callbacks.applyTrackpadDelta(dx, dy, dt, forceSend = false)
            }
            PadGesture.LongPressed -> {
                if ((pos - startPos).getDistance() > touchSlop) {
                    callbacks.onLongPressCleared()
                    mode = PadGesture.TrackpadMove
                    prevSinglePos = pos
                    prevMoveMs = nowMs
                    callbacks.applyTrackpadDelta(
                        dx = pos.x - startPos.x,
                        dy = pos.y - startPos.y,
                        dtMs = eventDtMs.toFloat(),
                        forceSend = false,
                    )
                }
            }
            else -> Unit
        }
        return false
    }

    private fun finishOnAllUp(upMs: Long) {
        multi?.finish(upMs)
        multi = null
        when (mode) {
            PadGesture.Pending -> if (!suppressTap && firstTravel <= touchSlop) {
                val (cx, cy) = callbacks.currentCursor()
                val token = ++nextTapToken
                pendingTap = PendingTap(token, upMs, startPos, cx, cy)
                callbacks.schedulePendingTapFlush(token, doubleTapWindowMs)
            }
            PadGesture.TrackpadMove -> {
                val (cx, cy) = callbacks.currentCursor()
                callbacks.sendMouseMove(cx, cy)
            }
            PadGesture.TapDragArmed -> {
                if (leftButtonDown) {
                    callbacks.sendMouseButton(0, false)
                    leftButtonDown = false
                }
                if (upMs - downTime in 0L..doubleTapLiftMaxMs && firstTravel <= dragMicroSlopPx) {
                    val (cx, cy) = callbacks.currentCursor()
                    callbacks.onRippleAtCursor(isRight = false)
                    callbacks.sendMouseMove(cx, cy)
                    callbacks.sendMouseButton(0, true)
                    callbacks.sendMouseButton(0, false)
                }
                callbacks.onReleaseModifiers()
            }
            PadGesture.Dragging -> {
                if (leftButtonDown) {
                    val (cx, cy) = callbacks.currentCursor()
                    callbacks.sendMouseMove(cx, cy)
                    callbacks.sendMouseButton(0, false)
                    leftButtonDown = false
                    callbacks.onReleaseModifiers()
                }
            }
            PadGesture.LongPressed -> {
                callbacks.onLongPressCleared()
                val (cx, cy) = callbacks.currentCursor()
                callbacks.onRippleAtCursor(isRight = true)
                callbacks.sendMouseMove(cx, cy)
                callbacks.sendMouseButton(1, true)
                callbacks.sendMouseButton(1, false)
                callbacks.onReleaseModifiers()
            }
            else -> Unit
        }
        mode = PadGesture.Done
    }

    /** Called from `finally` if the gesture coroutine is cancelled mid-gesture. */
    fun onGestureFinally() {
        clearLongPressIfArmed()
        releaseLeftIfHeld()
        multi = null
        mode = PadGesture.Done
    }

    private fun clearLongPressIfArmed() {
        if (mode == PadGesture.LongPressed) {
            callbacks.onLongPressCleared()
        }
    }

    private fun releaseLeftIfHeld() {
        if (leftButtonDown) {
            callbacks.sendMouseButton(0, false)
            leftButtonDown = false
            callbacks.onReleaseModifiers()
        }
    }
}

internal interface DirectCallbacks : TwoFingerCallbacks {
    fun confirmedTapUp(pos: Offset)
    fun onMouseTo(pos: Offset)
    fun sendMouseButton(button: Int, down: Boolean)
    fun onLocalPan(dx: Float, dy: Float) {}
    fun zoomScale(): Float = 1f
    fun onPanFling(velocity: Offset) {}
    fun onHoldArmed(pos: Offset) {}
    fun onHoldCleared() {}
    fun onTapHaptic() {}
    fun onDragHaptic() {}
    fun onDragStarted(pos: Offset)
    fun onDragMoved(pos: Offset)
    fun onDragEnded()
    fun onHoldBuzz()
    fun onRipple(pos: Offset, isRight: Boolean)
    fun onReleaseModifiers()

    override fun onScrollStart(anchor: Offset?) {
        onMouseTo(requireNotNull(anchor))
    }

    override fun onTwoFingerTap(anchor: Offset?) {
        requireNotNull(anchor)
        onHoldBuzz()
        onRipple(anchor, isRight = true)
        onMouseTo(anchor)
        sendMouseButton(1, true)
        sendMouseButton(1, false)
        onReleaseModifiers()
    }
}

/**
 * Unified Direct Touch state machine (consistent across all zoom levels):
 * - 1-finger tap: immediate left-click at finger position (0ms delay; rapid taps = native double-click).
 * - 1-finger direct swipe (move > touchSlop before hold): pans the local canvas (no accidental drags;
 *   at 1.0x zoom it is a no-op so it never mutates remote desktop items).
 * - 1-finger hold ([longPressTimeoutMs], 300ms) -> Armed (`Hold`):
 *   - Lift within [holdDragSlopPx] (10dp deadzone): right-click at press point.
 *   - Drag past [holdDragSlopPx] (10dp): left-button drag / text selection anchored at the original
 *     press point, with edge auto-pan and lift releasing left button.
 * - 2-finger tap: right-click at midpoint.
 * - 2-finger parallel drag: natural scroll (vertical & horizontal) with gentle fling inertia.
 * - 2-finger pinch: zoom & pan canvas.
 * - 3-finger tap: toggle keyboard bar.
 */
internal class DirectGestureController(
    private val touchSlop: Float,
    private val pinchSlopPx: Float = 0f,
    private val callbacks: DirectCallbacks,
    private val densityScale: Float = 1f,
    private val holdDragSlopPx: Float = DIRECT_HOLD_DRAG_SLOP_DP * densityScale,
    private val longPressTimeoutMs: Long = DIRECT_LONG_PRESS_MS,
    private val doubleTapWindowMs: Long = DIRECT_DOUBLE_TAP_WINDOW_MS,
    private val doubleTapMaxDistPx: Float = DIRECT_DOUBLE_TAP_MAX_DIST_DP * maxOf(densityScale, 1f),
    private val twoFingerTapMaxMs: Long = TWO_FINGER_TAP_MAX_MS,
    private val threeFingerTapMaxMs: Long = THREE_FINGER_TAP_MAX_MS,
) {
    var mode: DirectGesture = DirectGesture.Done
        private set
    var leftButtonDown: Boolean = false
        private set

    private var startPos = Offset.Zero
    private var tapTargetPos = Offset.Zero
    private var prevSinglePos = Offset.Zero
    private var downMs = 0L
    private var lastDragPos = Offset.Zero
    private var lastTapAnchorPos: Offset? = null
    private var lastTapUpMs = 0L
    private var isMultiTapCandidate = false
    private var firstId = 0L
    private var firstTravel = 0f
    private var multi: TwoFingerArbitrator? = null
    private var remoteAllowed = true
    private var suppressTap = false
    private val panMotion = MotionWindow()
    private var panVelocity = Offset.Zero
    private var lastPanMs = 0L

    fun longPressRemainingMs(nowMs: Long): Long? {
        if (!remoteAllowed || mode != DirectGesture.Pending) return null
        return (longPressTimeoutMs - (nowMs - downMs)).coerceAtLeast(0L)
    }

    fun onFirstDown(pos: Offset, nowMs: Long, id: Long = 0L, onVideo: Boolean = true) {
        startPos = pos
        prevSinglePos = pos
        downMs = nowMs
        lastDragPos = pos
        leftButtonDown = false
        firstId = id
        firstTravel = 0f
        multi = null
        panMotion.reset(pos, nowMs)
        panVelocity = Offset.Zero
        remoteAllowed = onVideo
        suppressTap = callbacks.onCancelScrollFling() || !onVideo
        if (suppressTap) lastTapAnchorPos = null

        val anchor = lastTapAnchorPos
        if (anchor != null &&
            nowMs >= lastTapUpMs &&
            (nowMs - lastTapUpMs) <= doubleTapWindowMs &&
            (pos - anchor).getDistance() <= doubleTapMaxDistPx
        ) {
            tapTargetPos = anchor
            isMultiTapCandidate = true
        } else {
            tapTargetPos = pos
            isMultiTapCandidate = false
            lastTapAnchorPos = null
        }
        mode = DirectGesture.Pending
    }

    fun onLongPressTimeout() {
        if (!remoteAllowed || mode != DirectGesture.Pending) return
        mode = DirectGesture.Hold
        isMultiTapCandidate = false
        lastTapAnchorPos = null
        callbacks.onHoldBuzz()
        callbacks.onHoldArmed(startPos)
    }

    fun onFingerLift(point: TouchPoint) = onFingerLift(point.id, point.pos)

    fun onFingerLift(id: Long, pos: Offset) {
        multi?.observe(id, pos)
    }

    fun onTouchPoints(pressed: List<TouchPoint>, nowMs: Long, onVideo: Boolean = true): Boolean =
        onTouchPoints(pressed.toBuffer(), nowMs, onVideo)

    fun onTouchPoints(pressed: TouchPointBuffer, nowMs: Long, onVideo: Boolean = true): Boolean {
        if (pressed.size == 0) {
            finishOnAllUp(nowMs)
            return true
        }

        if (!onVideo) remoteAllowed = false
        if (pressed.size > 1 || (multi != null && mode != DirectGesture.Pan)) {
            clearHoldIfArmed()
            releaseDragIfHeld()
            isMultiTapCandidate = false
            lastTapAnchorPos = null
            val active = multi
            val gesture = if (active == null) {
                TwoFingerArbitrator(
                    TwoFingerPolicy.Direct, callbacks, touchSlop, densityScale, pinchSlopPx,
                    twoFingerTapMaxMs, threeFingerTapMaxMs, TouchPoint(firstId, startPos, downMs), firstTravel,
                    !suppressTap && mode == DirectGesture.Pending && nowMs - downMs <= twoFingerTapMaxMs, pressed, remoteAllowed,
                ).also { multi = it }
            } else {
                active.update(pressed, remoteAllowed, callbacks.zoomScale())
                active
            }
            mode = when (gesture.visiblePhase) {
                MultiPhase.Pending -> DirectGesture.TwoPending
                MultiPhase.Scroll -> DirectGesture.TwoScroll
                MultiPhase.Pinch -> DirectGesture.TwoPinch
                MultiPhase.Three -> DirectGesture.Three
                MultiPhase.Pan -> {
                    prevSinglePos = pressed[0].pos
                    panMotion.reset(prevSinglePos, nowMs)
                    panVelocity = Offset.Zero
                    DirectGesture.Pan
                }
                else -> DirectGesture.Done
            }
            return false
        }

        val pos = pressed[0].pos
        firstTravel = maxOf(firstTravel, (pos - startPos).getDistance())
        if (mode == DirectGesture.Pending || mode == DirectGesture.Pan) {
            panVelocity = panMotion.sample(pos, nowMs)
            lastPanMs = nowMs
        }
        when (mode) {
            DirectGesture.Pending -> {
                val effectiveSlop = if (isMultiTapCandidate) touchSlop * 1.75f else touchSlop
                if ((pos - startPos).getDistance() > effectiveSlop) {
                    mode = DirectGesture.Pan
                    isMultiTapCandidate = false
                    lastTapAnchorPos = null
                    prevSinglePos = pos
                    callbacks.onLocalPan(pos.x - startPos.x, pos.y - startPos.y)
                }
            }
            DirectGesture.Pan -> {
                val dx = pos.x - prevSinglePos.x
                val dy = pos.y - prevSinglePos.y
                prevSinglePos = pos
                if (dx != 0f || dy != 0f) {
                    callbacks.onLocalPan(dx, dy)
                }
            }
            DirectGesture.Hold -> {
                if ((pos - startPos).getDistance() >= holdDragSlopPx) {
                    mode = DirectGesture.Drag
                    callbacks.onHoldCleared()
                    callbacks.onMouseTo(startPos)
                    callbacks.sendMouseButton(0, true)
                    leftButtonDown = true
                    callbacks.onDragHaptic()
                    lastDragPos = pos
                    callbacks.onMouseTo(pos)
                    callbacks.onDragStarted(pos)
                }
            }
            DirectGesture.Drag -> {
                if (pos != lastDragPos) {
                    lastDragPos = pos
                    callbacks.onMouseTo(pos)
                    callbacks.onDragMoved(pos)
                }
            }
            else -> Unit
        }
        return false
    }

    private fun finishOnAllUp(upMs: Long) {
        val fromPinch = multi?.phase == MultiPhase.Pan
        multi?.finish(upMs)
        multi = null
        when (mode) {
            DirectGesture.Pending -> if (!suppressTap) {
                lastTapAnchorPos = tapTargetPos
                lastTapUpMs = upMs
                callbacks.onTapHaptic()
                callbacks.onRipple(tapTargetPos, isRight = false)
                callbacks.onMouseTo(tapTargetPos)
                callbacks.sendMouseButton(0, true)
                callbacks.confirmedTapUp(tapTargetPos)
                callbacks.onReleaseModifiers()
            }
            DirectGesture.Pan -> {
                lastTapAnchorPos = null
                if (fromPinch && callbacks.zoomScale() <= 1.04f) {
                    callbacks.onPinchEnded()
                } else if (callbacks.zoomScale() > 1.02f && upMs - lastPanMs <= 60L &&
                    panVelocity.getDistance() >= 100f * densityScale
                ) {
                    callbacks.onPanFling(panVelocity)
                }
            }
            DirectGesture.Drag -> {
                lastTapAnchorPos = null
                if (leftButtonDown) {
                    callbacks.onMouseTo(lastDragPos)
                    callbacks.sendMouseButton(0, false)
                    leftButtonDown = false
                    callbacks.onDragEnded()
                    callbacks.onReleaseModifiers()
                }
            }
            DirectGesture.Hold -> {
                lastTapAnchorPos = null
                callbacks.onHoldCleared()
                callbacks.onRipple(startPos, isRight = true)
                callbacks.onMouseTo(startPos)
                callbacks.sendMouseButton(1, true)
                callbacks.sendMouseButton(1, false)
                callbacks.onReleaseModifiers()
            }
            else -> Unit
        }
        isMultiTapCandidate = false
        mode = DirectGesture.Done
    }

    fun onGestureFinally() {
        val aborted = mode != DirectGesture.Done
        clearHoldIfArmed()
        releaseDragIfHeld()
        multi = null
        isMultiTapCandidate = false
        if (aborted) {
            lastTapAnchorPos = null
        }
        mode = DirectGesture.Done
    }

    private fun clearHoldIfArmed() {
        if (mode == DirectGesture.Hold) {
            callbacks.onHoldCleared()
        }
    }

    private fun releaseDragIfHeld() {
        if (leftButtonDown) {
            callbacks.sendMouseButton(0, false)
            leftButtonDown = false
            callbacks.onDragEnded()
            callbacks.onReleaseModifiers()
        }
    }
}
