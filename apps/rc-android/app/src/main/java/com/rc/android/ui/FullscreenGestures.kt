package com.rc.android.ui

import android.os.SystemClock
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.AwaitPointerEventScope
import androidx.compose.ui.input.pointer.PointerEvent
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.changedToDown
import androidx.compose.ui.input.pointer.isAltPressed
import androidx.compose.ui.input.pointer.isCtrlPressed
import androidx.compose.ui.input.pointer.isMetaPressed
import androidx.compose.ui.input.pointer.isShiftPressed
import androidx.compose.ui.input.pointer.isBackPressed
import androidx.compose.ui.input.pointer.isForwardPressed
import androidx.compose.ui.input.pointer.isPrimaryPressed
import androidx.compose.ui.input.pointer.isSecondaryPressed
import androidx.compose.ui.input.pointer.isTertiaryPressed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import com.rc.android.input.ExternalMouseButtons
import com.rc.android.input.ExternalMouseState
import com.rc.android.input.GameMouseCapture
import com.rc.android.model.HostCursor
import com.rc.android.model.MonitorInfo
import com.rc.android.model.RcUiState
import com.rc.android.model.TouchMode
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.roundToInt

internal data class NativeTap(val gesture: Long?, val norm: Offset)

internal class NativeTapTracker(
    private val touchSlopPx: Float,
    private val maxDurationMs: Long = 300L,
) {
    private var armed = false
    private var downX = 0f
    private var downY = 0f
    private var downTimeMs = 0L
    private var downNorm = Offset.Zero
    private var gesture: Long? = null

    fun onDown(
        x: Float,
        y: Float,
        timeMs: Long,
        pointerCount: Int,
        isFinger: Boolean,
        hasModifiers: Boolean,
        norm: Pair<Float, Float>?,
        gesture: Long?,
    ) {
        if (pointerCount != 1 || !isFinger || hasModifiers || norm == null) {
            cancel()
            return
        }
        armed = true
        downX = x
        downY = y
        downTimeMs = timeMs
        downNorm = Offset(norm.first, norm.second)
        this.gesture = gesture
    }

    fun onMove(x: Float, y: Float, pointerCount: Int) {
        if (!armed) return
        if (pointerCount != 1 || hypot(x - downX, y - downY) > touchSlopPx) {
            cancel()
        }
    }

    fun onUp(
        x: Float,
        y: Float,
        timeMs: Long,
        pointerCount: Int,
        norm: Pair<Float, Float>?,
    ): NativeTap? {
        if (!armed) return null
        val capturedGesture = gesture
        val fallbackNorm = downNorm
        val dx = x - downX
        val dy = y - downY
        val dt = timeMs - downTimeMs
        cancel()
        if (pointerCount != 1 || hypot(dx, dy) > touchSlopPx || dt !in 0L until maxDurationMs) {
            return null
        }
        val finalNorm = norm?.let { Offset(it.first, it.second) } ?: fallbackNorm
        return NativeTap(capturedGesture, finalNorm)
    }

    fun cancel() {
        armed = false
        gesture = null
    }
}

internal class FullscreenGestureBridge(
    val scope: CoroutineScope,
    val density: Density,
    val haptic: (heavy: Boolean, isDirect: Boolean) -> Unit,
    val doubleTapMaxDistPx: Float,
    val hostCursor: State<HostCursor>,
    val currentState: () -> RcUiState,
    val imeGesture: () -> Long?,
    val onConfirmedTapUp: (Long?, Offset) -> Unit,
    val currentMenuExpanded: () -> Boolean,
    val onMenuExpandedChange: (Boolean) -> Unit,
    val onExternalMouseActiveChange: (Boolean) -> Unit,
    val onCapsuleDimmed: () -> Unit,
    val onUserAdjustedViewport: () -> Unit,
    val cursorNormX: () -> Float,
    val cursorNormY: () -> Float,
    val setCursorNorm: (Float, Float) -> Unit,
    val setLastTapNorm: (Float, Float) -> Unit,
    val liveStreamToScreen: (Float, Float) -> Offset?,
    val liveMapToStream: (Offset, Boolean) -> Pair<Float, Float>?,
    val applyVentoTrackpadDelta: (Float, Float, Float, (Float, Float) -> Unit) -> Unit,
    val zoomScale: () -> Float,
    val imeLiftY: () -> Float,
    val recoverTrackpadCursor: (Boolean) -> Unit,
    val applyLocalPinchPan: (Offset, Offset, Float, Float, Boolean, Float) -> Unit,
    val applyLocalPan: (Float, Float) -> Unit,
    val computeEdgeAutoPanTarget: (Offset) -> Pair<Float, Float>?,
    val edgeAutoPan: (Offset) -> Boolean,
    val onCancelScrollFling: () -> Boolean,
    val onStartScrollFling: (Float, Boolean, WheelCarry) -> Unit,
    val onPanFling: (Offset) -> Unit,
    val onPinchEnded: () -> Unit,
    val onCancelLongPressRing: () -> Unit,
    val onStartLongPressRing: (Offset, Long) -> Unit,
    val onDirectHoldArmedPos: (Offset?) -> Unit,
    val onDirectDragPos: (Offset?) -> Unit,
    val triggerRipple: (Offset, Boolean) -> Unit,
    val onMouseMove: (Float, Float) -> Unit,
    val onMouseButton: (Int, Boolean) -> Unit,
    val onPen: (Int, Float, Float, Float, Int, Int, Int) -> Unit,
    val onWheel: (Int, Boolean) -> Unit,
    val onReleaseModifiers: () -> Unit,
    val onToggleKeyboard: () -> Unit,
)

internal fun Modifier.externalMousePointerInput(
    externalMouseState: ExternalMouseState,
    gameMouse: GameMouseCapture?,
    bridge: FullscreenGestureBridge,
    enabled: () -> Boolean = { true },
): Modifier = this.pointerInput(externalMouseState) {
    awaitPointerEventScope {
        while (true) {
            val event = awaitPointerEvent(PointerEventPass.Initial)
            val mouseChange = event.changes.firstOrNull { it.type == PointerType.Mouse } ?: continue
            // Ordinary events still belong to this handler until the OS grants capture.
            if (!enabled() || gameMouse?.granted == true) continue
            val now = SystemClock.uptimeMillis()
            val buttons = ExternalMouseButtons.fromFlags(
                primary = event.buttons.isPrimaryPressed,
                secondary = event.buttons.isSecondaryPressed,
                tertiary = event.buttons.isTertiaryPressed,
                back = event.buttons.isBackPressed,
                forward = event.buttons.isForwardPressed,
            )

            fun moveMouseTo(pos: Offset, updateLastTap: Boolean = false) {
                bridge.liveMapToStream(pos, true)?.let { (nx, ny) ->
                    bridge.setCursorNorm(nx, ny)
                    if (updateLastTap) bridge.setLastTapNorm(nx, ny)
                    bridge.onMouseMove(nx, ny)
                }
            }

            when (event.type) {
                PointerEventType.Enter, PointerEventType.Move -> {
                    bridge.onExternalMouseActiveChange(true)
                    moveMouseTo(mouseChange.position)
                    externalMouseState.onMove(
                        pressed = mouseChange.pressed,
                        buttons = buttons,
                        nowMs = now,
                        sendMouseButton = bridge.onMouseButton,
                    )
                    if (mouseChange.pressed) {
                        event.changes.forEach { it.consume() }
                        bridge.edgeAutoPan(mouseChange.position)
                    }
                }
                PointerEventType.Exit -> {
                    bridge.onExternalMouseActiveChange(false)
                }
                PointerEventType.Press -> {
                    bridge.onCancelScrollFling()
                    bridge.onExternalMouseActiveChange(true)
                    event.changes.forEach { it.consume() }
                    bridge.onCapsuleDimmed()
                    bridge.onUserAdjustedViewport()
                    if (bridge.currentMenuExpanded()) {
                        bridge.onMenuExpandedChange(false)
                        continue
                    }
                    moveMouseTo(mouseChange.position, updateLastTap = true)
                    externalMouseState.onPress(
                        buttons = buttons,
                        nowMs = now,
                        sendMouseButton = bridge.onMouseButton,
                    )
                }
                PointerEventType.Release -> {
                    event.changes.forEach { it.consume() }
                    moveMouseTo(mouseChange.position)
                    val stillPressed = event.changes.any { it.type == PointerType.Mouse && it.pressed }
                    externalMouseState.onRelease(
                        stillPressed = stillPressed,
                        buttons = buttons,
                        nowMs = now,
                        sendMouseButton = bridge.onMouseButton,
                    )
                    if (!stillPressed) {
                        bridge.onReleaseModifiers()
                    }
                }
                else -> {}
            }
        }
    }
}

@OptIn(ExperimentalComposeUiApi::class)
internal fun Modifier.trackpadGestureInput(
    allowDirectMultiTouch: Boolean,
    nativeInteractive: Boolean,
    bridge: FullscreenGestureBridge,
    cancelPendingTapAction: MutableState<(() -> Unit)?>,
): Modifier = this.pointerInput(allowDirectMultiTouch, nativeInteractive, bridge.currentState().touchMode) {
        val touchSlop = viewConfiguration.touchSlop
        val dragMicroSlopPx = with(bridge.density) { 6.dp.toPx() }
        var imeGesture: Long? = null
        var pendingImeGesture: Long? = null
        var pendingTapJob: Job? = null
        var directEdgeJob: Job? = null
        var directEdgeDragPos = Offset.Zero
        var lastLocalMoveMs = -1L
        var cursorChecked = false
        var previousLift = 0f
        var currentLift = 0f

        fun ensureCursorVisible(beforeWheel: Boolean = false) {
            if (!cursorChecked) {
                cursorChecked = true
                bridge.recoverTrackpadCursor(beforeWheel)
            }
        }

        fun moveDirectMouseTo(pos: Offset) {
            bridge.liveMapToStream(pos, true)?.let { (x, y) ->
                bridge.setLastTapNorm(x, y)
                bridge.onMouseMove(x, y)
            }
        }

        fun syncDirectEdgeAutoPan() {
            if (bridge.computeEdgeAutoPanTarget(directEdgeDragPos) != null) {
                if (directEdgeJob?.isActive != true) {
                    directEdgeJob = bridge.scope.launch {
                        while (true) {
                            delay(16L)
                            if (bridge.edgeAutoPan(directEdgeDragPos)) moveDirectMouseTo(directEdgeDragPos) else break
                        }
                    }
                }
            } else {
                directEdgeJob?.cancel()
                directEdgeJob = null
            }
        }

        lateinit var trackpadCtrl: TrackpadGestureController
        trackpadCtrl = TrackpadGestureController(
            touchSlop = touchSlop,
            dragMicroSlopPx = dragMicroSlopPx,
            doubleTapMaxDistPx = bridge.doubleTapMaxDistPx,
            densityScale = bridge.density.density,
            callbacks = object : TrackpadCallbacks {
                override fun onCancelScrollFling() = bridge.onCancelScrollFling()
                override fun confirmedTapUp(nx: Float, ny: Float) =
                    bridge.onConfirmedTapUp(pendingImeGesture, Offset(nx, ny))
                override fun currentCursor(): Pair<Float, Float> {
                    ensureCursorVisible()
                    return bridge.cursorNormX() to bridge.cursorNormY()
                }
                override fun sendMouseMove(nx: Float, ny: Float) {
                    lastLocalMoveMs = SystemClock.uptimeMillis()
                    bridge.onMouseMove(nx, ny)
                }
                override fun sendMouseButton(button: Int, down: Boolean) {
                    bridge.onMouseButton(button, down)
                }
                override fun applyTrackpadDelta(dx: Float, dy: Float, dtMs: Float, forceSend: Boolean) {
                    ensureCursorVisible()
                    bridge.applyVentoTrackpadDelta(dx, dy, dtMs) { nx, ny ->
                        lastLocalMoveMs = SystemClock.uptimeMillis()
                        bridge.onMouseMove(nx, ny)
                    }
                }
                override fun onLocalPinchPan(centroid: Offset, prevCentroid: Offset, span: Float, prevSpan: Float, recenterCursor: Boolean) {
                    bridge.applyLocalPinchPan(centroid, prevCentroid, span, prevSpan, recenterCursor, previousLift)
                }
                override fun onPinchEnded() = bridge.onPinchEnded()
                override fun sendWheel(delta: Int, horizontal: Boolean) {
                    ensureCursorVisible(beforeWheel = true)
                    bridge.onWheel(delta, horizontal)
                }
                override fun onTwoFingerScrollFling(velocity: Float, horizontal: Boolean, carry: WheelCarry) {
                    ensureCursorVisible(beforeWheel = true)
                    bridge.onStartScrollFling(velocity, horizontal, carry)
                }
                override fun onTapHaptic() {
                    bridge.haptic(false, false)
                }
                override fun onTapDragArmedHaptic() {
                    bridge.haptic(false, false)
                }
                override fun onLongPressRightBuzz() {
                    bridge.onCancelLongPressRing()
                    bridge.haptic(true, false)
                }
                override fun onLongPressArmed() {
                    bridge.onCancelLongPressRing()
                    if (bridge.currentState().feedbackPrefs.trackpadHoldRing) {
                        bridge.liveStreamToScreen(bridge.cursorNormX(), bridge.cursorNormY())?.let {
                            bridge.onDirectHoldArmedPos(it)
                        }
                    }
                }
                override fun onLongPressCleared() {
                    bridge.onDirectHoldArmedPos(null)
                }
                override fun onRightClickHaptic() {
                    bridge.haptic(true, false)
                }
                override fun onThreeFingerHaptic() {
                    bridge.haptic(false, false)
                }
                override fun onRippleAtCursor(isRight: Boolean) {
                    if (!bridge.currentState().feedbackPrefs.trackpadRipple) return
                    val rPos = bridge.liveStreamToScreen(bridge.cursorNormX(), bridge.cursorNormY()) ?: return
                    bridge.triggerRipple(rPos, isRight)
                }
                override fun onReleaseModifiers() {
                    bridge.onReleaseModifiers()
                }
                override fun onToggleKeyboard() {
                    bridge.onToggleKeyboard()
                }
                override fun schedulePendingTapFlush(token: Long, delayMs: Long) {
                    pendingTapJob?.cancel()
                    pendingImeGesture = imeGesture
                    pendingTapJob = bridge.scope.launch {
                        delay(delayMs)
                        trackpadCtrl.onPendingTapTimeout(token)
                    }
                }
                override fun cancelPendingTapFlush() {
                    pendingTapJob?.cancel()
                    pendingTapJob = null
                }
            },
        )
        cancelPendingTapAction.value = trackpadCtrl::cancelPendingTap

    val directCtrl = DirectGestureController(
        touchSlop = touchSlop,
        densityScale = bridge.density.density,
        doubleTapMaxDistPx = bridge.doubleTapMaxDistPx,
        callbacks = object : DirectCallbacks {
            override fun onCancelScrollFling() = bridge.onCancelScrollFling()
            override fun zoomScale() = bridge.zoomScale()
            override fun onPanFling(velocity: Offset) = bridge.onPanFling(velocity)
            override fun onPinchEnded() = bridge.onPinchEnded()
            override fun confirmedTapUp(pos: Offset) {
                val anchor = bridge.liveMapToStream(pos, false)
                if (anchor == null) bridge.onMouseButton(0, false)
                else bridge.onConfirmedTapUp(imeGesture, Offset(anchor.first, anchor.second))
            }
            override fun onMouseTo(pos: Offset) = moveDirectMouseTo(pos)
            override fun sendMouseButton(button: Int, down: Boolean) {
                bridge.onMouseButton(button, down)
            }
            override fun onLocalPan(dx: Float, dy: Float) {
                bridge.applyLocalPan(dx, dy)
            }
            override fun onLocalPinchPan(
                centroid: Offset,
                prevCentroid: Offset,
                span: Float,
                prevSpan: Float,
                recenterCursor: Boolean,
            ) {
                bridge.applyLocalPinchPan(centroid, prevCentroid, span, prevSpan, recenterCursor, previousLift)
            }
            override fun sendWheel(delta: Int, horizontal: Boolean) {
                bridge.onWheel(delta, horizontal)
            }
            override fun onTwoFingerScrollFling(velocity: Float, horizontal: Boolean, carry: WheelCarry) {
                bridge.onStartScrollFling(velocity, horizontal, carry)
            }
            override fun onHoldArmed(pos: Offset) {
                bridge.onCancelLongPressRing()
                if (bridge.currentState().feedbackPrefs.directHoldRing) {
                    bridge.onDirectHoldArmedPos(pos)
                }
            }
            override fun onHoldCleared() {
                bridge.onDirectHoldArmedPos(null)
            }
            override fun onTapHaptic() {
                bridge.haptic(false, true)
            }
            override fun onDragHaptic() {
                bridge.haptic(false, true)
            }
            override fun onDragStarted(pos: Offset) {
                directEdgeDragPos = pos
                if (bridge.currentState().feedbackPrefs.directHoldRing) {
                    bridge.onDirectDragPos(pos)
                }
                syncDirectEdgeAutoPan()
            }
            override fun onDragMoved(pos: Offset) {
                directEdgeDragPos = pos
                if (bridge.currentState().feedbackPrefs.directHoldRing) {
                    bridge.onDirectDragPos(pos)
                }
                syncDirectEdgeAutoPan()
            }
            override fun onDragEnded() {
                directEdgeJob?.cancel()
                directEdgeJob = null
                bridge.onDirectDragPos(null)
            }
            override fun onHoldBuzz() {
                bridge.onCancelLongPressRing()
                bridge.haptic(true, true)
            }
            override fun onThreeFingerHaptic() {
                bridge.haptic(false, true)
            }
            override fun onRipple(pos: Offset, isRight: Boolean) {
                if (!bridge.currentState().feedbackPrefs.directRipple) return
                bridge.triggerRipple(pos, isRight)
            }
            override fun onReleaseModifiers() = bridge.onReleaseModifiers()
            override fun onToggleKeyboard() = bridge.onToggleKeyboard()
        },
    )

    val pressed = TouchPointBuffer()

    try {
        suspend fun AwaitPointerEventScope.handleGesture(firstDown: PointerInputChange) {
            if (firstDown.type == PointerType.Mouse || (nativeInteractive && firstDown.type == PointerType.Touch)) return
            // Latch before touching the picture dismisses a manually opened Draft.
            val mods = currentEvent.keyboardModifiers
            imeGesture = if (firstDown.type == PointerType.Touch && !mods.isAltPressed && !mods.isCtrlPressed &&
                !mods.isMetaPressed && !mods.isShiftPressed
            ) bridge.imeGesture() else null
            val st = bridge.currentState()
            firstDown.consume()
            bridge.onCancelLongPressRing()
            bridge.onDirectHoldArmedPos(null)
            // Touching the picture puts the capsule away at once (small + faded).
            bridge.onCapsuleDimmed()
            bridge.onUserAdjustedViewport()

            if (bridge.currentMenuExpanded()) {
                bridge.onCancelScrollFling()
                trackpadCtrl.cancelPendingTap()
                bridge.onMenuExpandedChange(false)
                do {
                    val ev = awaitPointerEvent()
                    ev.changes.forEach { it.consume() }
                } while (ev.changes.any { it.pressed })
                return
            }

            // 1. Hardware Stylus / Pen path (PT_PEN with pressure in BOTH modes)
            if (allowDirectMultiTouch && (firstDown.type == PointerType.Stylus || firstDown.type == PointerType.Eraser)) {
                bridge.onCancelScrollFling()
                trackpadCtrl.flushPendingTap()
                val flags = if (firstDown.type == PointerType.Eraser) 2 else 0
                var lastNorm = bridge.liveMapToStream(firstDown.position, true) ?: return
                bridge.onPen(1, lastNorm.first, lastNorm.second, firstDown.pressure, 0, 0, flags)
                try {
                    while (true) {
                        val ev = awaitPointerEvent()
                        val pen = ev.changes.firstOrNull { it.id == firstDown.id } ?: break
                        ev.changes.forEach { it.consume() }
                        for (h in pen.historical) {
                            bridge.liveMapToStream(h.position, true)?.let { (nx, ny) ->
                                lastNorm = nx to ny
                                bridge.onPen(2, nx, ny, pen.pressure, 0, 0, flags)
                            }
                        }
                        lastNorm = bridge.liveMapToStream(pen.position, true) ?: lastNorm
                        if (!pen.pressed) break
                        bridge.onPen(2, lastNorm.first, lastNorm.second, pen.pressure, 0, 0, flags)
                    }
                } finally {
                    bridge.onPen(3, lastNorm.first, lastNorm.second, 0f, 0, 0, flags)
                }
                return
            }

            // Only a fresh, unconsumed DOWN joins this gesture. A stationary KBM stick
            // may not consume every frame; conversely, MMO can claim our drag mid-stream.
            val blankIds = if (st.virtualKbmOpen) mutableSetOf(firstDown.id) else null
            val useDirect = allowDirectMultiTouch && st.touchMode == TouchMode.Direct
            var onVideo = !useDirect || bridge.liveMapToStream(firstDown.position, false) != null
            fun PointerEvent.consumeGesturePositions(): TouchPointBuffer? {
                pressed.clear()
                for (i in changes.indices) {
                    val change = changes[i]
                    if (blankIds != null && change.id !in blankIds) {
                        if (change.type == PointerType.Mouse || !change.changedToDown() || change.isConsumed) continue
                        blankIds.add(change.id)
                    }
                    if (change.isConsumed) return null // Cancel, never turn a claimed drag into a tap.
                    if (useDirect && change.changedToDown() && bridge.liveMapToStream(change.position, false) == null) {
                        onVideo = false
                    }
                    change.consume()
                    if (change.pressed) {
                        pressed.add(change.id.value, change.position, change.uptimeMillis)
                    } else {
                        if (useDirect) directCtrl.onFingerLift(change.id.value, change.position)
                        else trackpadCtrl.onFingerLift(change.id.value, change.position)
                        blankIds?.remove(change.id)
                    }
                }
                previousLift = currentLift
                currentLift = bridge.imeLiftY()
                return pressed
            }

            // 2. Direct Touch Mode (unified across all zoom levels):
            //    1-finger tap = immediate left-click, 1-finger swipe = pan canvas,
            //    1-finger hold (300ms) -> lift (<10dp) = right-click, drag (>=10dp) = left-drag / text select.

            if (useDirect) {
                if (onVideo) trackpadCtrl.flushPendingTap() else trackpadCtrl.cancelPendingTap()
                directCtrl.onFirstDown(firstDown.position, firstDown.uptimeMillis, firstDown.id.value, onVideo)
                if (onVideo && directCtrl.mode == DirectGesture.Pending && st.feedbackPrefs.directHoldRing) {
                    bridge.onStartLongPressRing(firstDown.position, DIRECT_LONG_PRESS_MS)
                }
                try {
                    while (true) {
                        val remaining = directCtrl.longPressRemainingMs(SystemClock.uptimeMillis())
                        if (remaining != null && remaining <= 0L) {
                            directCtrl.onLongPressTimeout()
                            bridge.onCancelLongPressRing()
                            continue
                        }
                        val event = if (remaining != null) {
                            withTimeoutOrNull(remaining) { awaitPointerEvent() }
                        } else {
                            awaitPointerEvent()
                        }
                        if (event == null) {
                            directCtrl.onLongPressTimeout()
                            bridge.onCancelLongPressRing()
                            continue
                        }
                        val pressed = event.consumeGesturePositions() ?: break
                        val done = directCtrl.onTouchPoints(pressed, event.changes.first().uptimeMillis, onVideo)
                        if (directCtrl.mode != DirectGesture.Pending) {
                            bridge.onCancelLongPressRing()
                        }
                        if (done) {
                            break
                        }
                    }
                } finally {
                    bridge.onCancelLongPressRing()
                    directEdgeJob?.cancel()
                    directEdgeJob = null
                    bridge.onDirectHoldArmedPos(null)
                    bridge.onDirectDragPos(null)
                    directCtrl.onGestureFinally()
                }
                return
            }

            // 3. Precision Trackpad Mode (laptop Precision Touchpad: deferred Tap 1 for tap-and-drag,
            //    no cursor fling, long-press / 2-finger tap = right-click, 2-finger pinch/pan canvas)
            // The mouse at the computer may have moved the cursor: start from where it shows,
            // unless we moved it locally within the last 300ms (avoids stale hostCursor snap-back).
            cursorChecked = false
            val trackpadDownMs = firstDown.uptimeMillis
            if (lastLocalMoveMs < 0L || trackpadDownMs - lastLocalMoveMs >= 300L) {
                bridge.hostCursor.value.takeIf { it.visible }?.let {
                    bridge.setCursorNorm(it.normX, it.normY)
                }
            }
            trackpadCtrl.onFirstDown(firstDown.position, trackpadDownMs, firstDown.id.value)
            if (trackpadCtrl.mode == PadGesture.Pending && st.feedbackPrefs.trackpadHoldRing) {
                bridge.liveStreamToScreen(bridge.cursorNormX(), bridge.cursorNormY())?.let {
                    bridge.onStartLongPressRing(it, GESTURE_LONG_PRESS_MS)
                }
            }
            try {
                while (true) {
                    val remaining = trackpadCtrl.longPressRemainingMs(SystemClock.uptimeMillis())
                    if (remaining != null && remaining <= 0L) {
                        trackpadCtrl.onLongPressTimeout()
                        bridge.onCancelLongPressRing()
                        continue
                    }
                    val event = if (remaining != null) {
                        withTimeoutOrNull(remaining) { awaitPointerEvent() }
                    } else {
                        awaitPointerEvent()
                    }
                    if (event == null) {
                        trackpadCtrl.onLongPressTimeout()
                        bridge.onCancelLongPressRing()
                        continue
                    }
                    val pressed = event.consumeGesturePositions() ?: break
                    val done = trackpadCtrl.onTouchPoints(pressed, event.changes.first().uptimeMillis)
                    if (trackpadCtrl.mode != PadGesture.Pending) {
                        bridge.onCancelLongPressRing()
                    }
                    if (done) {
                        break
                    }
                }
            } finally {
                bridge.onCancelLongPressRing()
                trackpadCtrl.onGestureFinally()
            }
        }
        awaitEachGesture {
            val first = awaitFirstDown(requireUnconsumed = false)
            if (!first.isConsumed) handleGesture(first)

            // awaitEachGesture normally waits for *all* fingers up. Allow repeated
            // blank-area gestures while another finger keeps a KBM control held.
            while (bridge.currentState().virtualKbmOpen && currentEvent.changes.any { it.pressed }) {
                val next = awaitPointerEvent().changes.firstOrNull { it.changedToDown() && !it.isConsumed } ?: continue
                handleGesture(next)
            }
        }
    } finally {
        cancelPendingTapAction.value = null
        bridge.onCancelLongPressRing()
        bridge.onCancelScrollFling()
        bridge.onDirectHoldArmedPos(null)
        bridge.onDirectDragPos(null)
        trackpadCtrl.cancelPendingTap()
    }
}

internal data class AutoFocusViewport(
    val zoomScale: Float,
    val panX: Float,
    val panY: Float,
)

internal fun computeWindowAutoFocus(
    rx: Float,
    ry: Float,
    rw: Float,
    rh: Float,
    cw: Float,
    ch: Float,
    sw: Int,
    sh: Int,
    maxZoom: Float = 6.0f,
): AutoFocusViewport? {
    if (cw <= 0f || ch <= 0f || rw <= 0.02f || rh <= 0.02f) return null
    val (baseW, baseH) = computeVideoRect(cw, ch, sw, sh) ?: return null
    val fitZoomX = cw / (rw * baseW)
    val fitZoomY = ch / (rh * baseH)
    val targetZoom = (minOf(fitZoomX, fitZoomY) * 0.98f).coerceIn(1f, maxZoom)
    val scaledW = baseW * targetZoom
    val scaledH = baseH * targetZoom
    val cx = (rx + rw * 0.5f).coerceIn(0f, 1f)
    val cy = (ry + rh * 0.5f).coerceIn(0f, 1f)
    val rawPanX = (0.5f - cx) * scaledW
    val rawPanY = (0.5f - cy) * scaledH
    val (clampedX, clampedY) = clampPanOffset(rawPanX, rawPanY, targetZoom, cw, ch, sw, sh)
    return AutoFocusViewport(targetZoom, clampedX, clampedY)
}

internal fun computeVideoRect(cw: Float, ch: Float, sw: Int, sh: Int): Pair<Float, Float>? {
    if (cw <= 0f || ch <= 0f) return null
    val streamAspect = sw.coerceAtLeast(1).toFloat() / sh.coerceAtLeast(1).toFloat()
    val viewAspect = cw / ch
    return if (viewAspect > streamAspect) {
        (ch * streamAspect) to ch
    } else {
        cw to (cw / streamAspect)
    }
}

/** Zoom relative to fit that puts one decoded video pixel on one physical screen pixel. */
internal fun originalPixelZoom(cw: Float, ch: Float, sw: Int, sh: Int): Float? {
    if (!cw.isFinite() || !ch.isFinite() || cw <= 0f || ch <= 0f || sw <= 0 || sh <= 0) return null
    val (fitW, _) = computeVideoRect(cw, ch, sw, sh) ?: return null
    return (sw / fitW).takeIf { it.isFinite() && it > 0f }
}

/**
 * Smallest on-screen side of the cursor image box. A standard 32 px Windows cursor box holds an
 * arrow about 60% of its height, so the arrow itself stays near 10dp when zoomed far out.
 */
internal const val MIN_CURSOR_BOX_DP = 16f

internal data class CursorOverlayRect(
    val offX: Int,
    val offY: Int,
    val drawW: Int,
    val drawH: Int,
)

internal fun computeCursorOverlayRect(
    cursorX: Float,
    cursorY: Float,
    rawW: Int,
    rawH: Int,
    dispW: Int,
    dispH: Int,
    hotX: Int,
    hotY: Int,
    hostToScreen: Float,
    minCursorSidePx: Float,
): CursorOverlayRect {
    val safeRawW = rawW.coerceAtLeast(1)
    val safeRawH = rawH.coerceAtLeast(1)
    val safeDispW = (if (dispW > 0) dispW else safeRawW).coerceAtLeast(1)
    val safeDispH = (if (dispH > 0) dispH else safeRawH).coerceAtLeast(1)
    val dispScale = maxOf(
        hostToScreen,
        minCursorSidePx / maxOf(safeDispW, safeDispH),
    )
    val drawW = (safeDispW * dispScale).roundToInt().coerceAtLeast(1)
    val drawH = (safeDispH * dispScale).roundToInt().coerceAtLeast(1)
    val offX = (cursorX - hotX * (drawW.toFloat() / safeRawW)).roundToInt()
    val offY = (cursorY - hotY * (drawH.toFloat() / safeRawH)).roundToInt()
    return CursorOverlayRect(offX = offX, offY = offY, drawW = drawW, drawH = drawH)
}

/**
 * Phone pixels per host desktop pixel for the video as currently shown: displayed video width
 * (fit rect × pinch zoom) over the host monitor's width in physical pixels. Falls back to the
 * stream width when the monitor size is unknown or doesn't match the stream's aspect ratio
 * (then the stream is assumed to be at desktop resolution).
 */
internal fun hostDesktopToScreenScale(
    cw: Float,
    ch: Float,
    sw: Int,
    sh: Int,
    monitor: MonitorInfo?,
    zoom: Float,
): Float {
    val (baseW, _) = computeVideoRect(cw, ch, sw, sh) ?: return 1f
    val streamW = sw.coerceAtLeast(1).toFloat()
    val streamAspect = streamW / sh.coerceAtLeast(1).toFloat()
    val desktopW = monitor
        ?.takeIf { it.width > 0 && it.height > 0 }
        ?.takeIf { abs(it.width.toFloat() / it.height - streamAspect) <= streamAspect * 0.03f }
        ?.width?.toFloat()
        ?: streamW
    return (baseW * zoom / desktopW).coerceAtLeast(0.01f)
}

/** Preserve the same stream point under a moving centroid, including both IME lift samples. */
internal fun computePinchPanStep(
    scale: Float,
    panX: Float,
    panY: Float,
    prevCentroid: Offset,
    centroid: Offset,
    prevSpan: Float,
    span: Float,
    cw: Float,
    ch: Float,
    sw: Int,
    sh: Int,
    densityScale: Float = 1f,
    prevImeLiftY: Float = 0f,
    imeLiftY: Float = prevImeLiftY,
    // Preserve stock manual limits unless this gesture began from a physical-pixel zoom outside them.
    pixelZoomAnchor: Float = 1f,
): AutoFocusViewport {
    val newScale = if (minOf(span, prevSpan) < 24f * densityScale) scale else
        (scale * (span / prevSpan)).coerceIn(minOf(1f, scale, pixelZoomAnchor), maxOf(6f, scale, pixelZoomAnchor))
    val k = newScale / scale
    val x = centroid.x - cw * 0.5f - k * (prevCentroid.x - cw * 0.5f - panX)
    val y = centroid.y - ch * 0.5f - imeLiftY - k * (prevCentroid.y - ch * 0.5f - panY - prevImeLiftY)
    val (px, py) = clampPanOffset(x, y, newScale, cw, ch, sw, sh)
    return AutoFocusViewport(newScale, px, py)
}

internal fun displayScaleSelection(originalPixels: Boolean, zoom: Float, panX: Float, panY: Float): Int =
    if (originalPixels) 1 else if (zoom == 1f && panX == 0f && panY == 0f) 0 else -1

internal fun clampOriginalPan(x: Float, y: Float, cw: Float, ch: Float, sw: Int, sh: Int): Pair<Float, Float> {
    val mx = (sw - cw).coerceAtLeast(0f) * 0.5f
    val my = (sh - ch).coerceAtLeast(0f) * 0.5f
    return x.coerceIn(-mx, mx) to y.coerceIn(-my, my)
}

internal data class PixelGestureStep(val viewport: AutoFocusViewport, val originalPixels: Boolean)

/** Resolve exact size from the CURRENT frame even when the display just changed. */
internal fun originalGestureStep(
    panX: Float, panY: Float, prevCentroid: Offset, centroid: Offset,
    prevSpan: Float, span: Float, cw: Float, ch: Float, sw: Int, sh: Int,
    density: Float, previousLift: Float, lift: Float,
): PixelGestureStep? {
    val scale = originalPixelZoom(cw, ch, sw, sh) ?: return null
    val (x, y) = clampOriginalPan(panX, panY, cw, ch, sw, sh)
    // A pure translation (including the local gesture in the letterbox), tiny rounding
    // noise, or fingers too close together must not silently unlock exact pixels.
    if (minOf(span, prevSpan) < 24f * density || abs(span - prevSpan) < 0.01f) {
        val (px, py) = clampOriginalPan(x + centroid.x - prevCentroid.x,
            y + centroid.y - prevCentroid.y + previousLift - lift, cw, ch, sw, sh)
        return PixelGestureStep(AutoFocusViewport(scale, px, py), true)
    }
    val step = computePinchPanStep(scale, x, y, prevCentroid, centroid,
        prevSpan, span, cw, ch, sw, sh, density, previousLift, lift, pixelZoomAnchor = scale)
    // A gesture stopped at the zoom limit did not change the scale.
    return PixelGestureStep(step, step.zoomScale == scale)
}

internal fun clampPanOffset(
    px: Float,
    py: Float,
    scale: Float,
    cw: Float,
    ch: Float,
    sw: Int,
    sh: Int,
): Pair<Float, Float> {
    val vr = computeVideoRect(cw, ch, sw, sh) ?: return 0f to 0f
    val maxX = minOf((scale - 1f).coerceAtLeast(0f) * vr.first, abs(vr.first * scale - cw)) * 0.5f
    val maxY = minOf((scale - 1f).coerceAtLeast(0f) * vr.second, abs(vr.second * scale - ch)) * 0.5f
    return px.coerceIn(-maxX, maxX) to py.coerceIn(-maxY, maxY)
}

internal fun mapScreenToStream(
    offset: Offset,
    cw: Float,
    ch: Float,
    sw: Int,
    sh: Int,
    scale: Float,
    px: Float,
    py: Float,
    clamp: Boolean = true,
    originalPixels: Boolean = false,
): Pair<Float, Float>? {
    val (baseW, baseH) = computeVideoRect(cw, ch, sw, sh) ?: return null
    // Exact mirror of GlVideoSurfaceView.drawFrame() & fragment shader uVideoRect math
    if (originalPixels && (sw <= 0 || sh <= 0)) return null
    val scaledW = if (originalPixels) sw.toFloat() else baseW * scale
    val scaledH = if (originalPixels) sh.toFloat() else baseH * scale
    val left = com.rc.android.video.videoFrameOrigin(cw, scaledW, px, originalPixels)
    val top = com.rc.android.video.videoFrameOrigin(ch, scaledH, py, originalPixels)
    if (!clamp && (offset.x !in left..(left + scaledW) || offset.y !in top..(top + scaledH))) return null
    val nx = ((offset.x - left) / scaledW).coerceIn(0f, 1f)
    val ny = ((offset.y - top) / scaledH).coerceIn(0f, 1f)
    return nx to ny
}

internal fun mapStreamToScreen(
    nx: Float,
    ny: Float,
    cw: Float,
    ch: Float,
    sw: Int,
    sh: Int,
    scale: Float,
    px: Float,
    py: Float,
    originalPixels: Boolean = false,
): Offset? {
    val (baseW, baseH) = computeVideoRect(cw, ch, sw, sh) ?: return null
    if (originalPixels && (sw <= 0 || sh <= 0)) return null
    val scaledW = if (originalPixels) sw.toFloat() else baseW * scale
    val scaledH = if (originalPixels) sh.toFloat() else baseH * scale
    val left = com.rc.android.video.videoFrameOrigin(cw, scaledW, px, originalPixels)
    val top = com.rc.android.video.videoFrameOrigin(ch, scaledH, py, originalPixels)
    return Offset(
        left + nx.coerceIn(0f, 1f) * scaledW,
        top + ny.coerceIn(0f, 1f) * scaledH,
    )
}
