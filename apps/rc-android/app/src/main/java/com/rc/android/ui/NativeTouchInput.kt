package com.rc.android.ui

import android.os.Build
import android.view.InputDevice
import android.view.MotionEvent
import androidx.compose.ui.geometry.Offset
import kotlin.math.abs

/** Original Android pointer IDs can be sparse and their event indices change as fingers lift. */
internal class NativeTouchInput(
    private val schedule: (Runnable) -> Unit,
    private val send: (IntArray) -> Unit,
    private val scheduleDelayed: (Runnable, Long) -> Unit = { _, _ -> },
    private val cancelDelayed: (Runnable) -> Unit = {},
    private val onHoldHaptic: () -> Unit = {},
) {
    private val slots = IntArray(10) { -1 }
    private val lastPosition = IntArray(slots.size)
    private var tracking = false
    private var words = IntArray(slots.size * 4)
    private var pendingWords = IntArray(words.size)
    private var pendingSize = 0
    private var scheduled = false
    private var holdAnchorSlot = -1
    private var holdAnchorX = 0
    private var holdAnchorY = 0
    private val holdHaptic = Runnable {
        if (holdAnchorSlot >= 0) onHoldHaptic()
    }
    private val flush = Runnable {
        scheduled = false
        sendPending()
    }

    private fun sendPending() {
        if (pendingSize == 0) return
        val packet = pendingWords.copyOf(pendingSize)
        pendingSize = 0
        send(packet)
    }

    private fun clearHoldAnchor() {
        if (holdAnchorSlot >= 0) {
            holdAnchorSlot = -1
            cancelDelayed(holdHaptic)
        }
    }

    fun cancel() {
        tracking = false
        pendingSize = 0
        clearHoldAnchor()
        if (slots.any { it >= 0 }) send(IntArray(0))
        slots.fill(-1)
    }

    fun motion(event: MotionEvent, map: (Offset, Boolean) -> Pair<Float, Float>?): Boolean {
        val action = event.actionMasked
        if (action == MotionEvent.ACTION_DOWN) {
            cancel()
            tracking = event.isFromSource(InputDevice.SOURCE_TOUCHSCREEN) &&
                event.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER
        }
        if (!tracking) return false
        if (action == MotionEvent.ACTION_CANCEL) {
            cancel()
            return true
        }
        val phase = when (action) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> DOWN
            MotionEvent.ACTION_POINTER_UP, MotionEvent.ACTION_UP ->
                if (Build.VERSION.SDK_INT >= 33 && event.flags and MotionEvent.FLAG_CANCELED != 0) CANCEL else UP
            MotionEvent.ACTION_MOVE -> MOVE
            else -> return true
        }
        val changed = if (phase == MOVE) -1 else event.actionIndex
        frame(event.pointerCount, changed, phase, event::getPointerId,
            isFinger = { i -> event.getToolType(i) == MotionEvent.TOOL_TYPE_FINGER }) { i, clamp ->
            map(Offset(event.getX(i), event.getY(i)), clamp)
        }
        if (action == MotionEvent.ACTION_UP) tracking = false
        return true
    }

    internal fun frame(count: Int, changed: Int, phase: Int, idAt: (Int) -> Int,
                       isFinger: (Int) -> Boolean = { true },
                       map: (Int, Boolean) -> Pair<Float, Float>?) {
        var n = 0
        var release = -1
        var transition = false
        for (i in 0 until count) {
            val id = idAt(i)
            if (id < 0) continue
            val step = if (i == changed) phase else MOVE
            var slot = slots.indexOf(id)
            // Once tracked, only the pointer ID identifies this contact until it lifts or cancels.
            if (slot < 0 && (step != DOWN || !isFinger(i))) continue
            val xy = map(i, step != DOWN)
            if (xy == null) {
                // A touch that starts on letterboxing is local, not an edge click.
                if (step == DOWN) continue
                if (slot >= 0) { cancel(); return }
                continue
            }
            if (step == DOWN && slot < 0) {
                slot = slots.indexOf(-1)
                if (slot >= 0) slots[slot] = id
            }
            if (slot < 0) continue
            words[n++] = slot
            words[n++] = step
            words[n++] = (xy.first.coerceIn(0f, 1f) * 65535f).toInt()
            words[n++] = (xy.second.coerceIn(0f, 1f) * 65535f).toInt()
            if (step != MOVE) transition = true
            if (step == UP || step == CANCEL) release = slot
        }
        if (n == 0) return
        // Count only contacts sent to the host, after filtering tools and black bars.
        if (n != 4) {
            clearHoldAnchor()
        } else if (words[1] == DOWN) {
            clearHoldAnchor()
            holdAnchorSlot = words[0]
            holdAnchorX = words[2]
            holdAnchorY = words[3]
            scheduleDelayed(holdHaptic, HOLD_HAPTIC_MS)
        } else if (words[0] == holdAnchorSlot && (words[1] == MOVE || words[1] == UP)) {
            if (abs(words[2] - holdAnchorX) <= HOLD_DEADZONE && abs(words[3] - holdAnchorY) <= HOLD_DEADZONE) {
                words[2] = holdAnchorX
                words[3] = holdAnchorY
            } else {
                clearHoldAnchor()
            }
        }
        var finalMove = -1
        for (i in 0 until n step 4) {
            val slot = words[i]
            val position = (words[i + 2] shl 16) or words[i + 3]
            if (words[i + 1] == UP && lastPosition[slot] != position) finalMove = i + 1
            lastPosition[slot] = position
        }
        if (transition) {
            // The host lifts at the last injected point. Android may put the final movement in UP itself.
            val packet = words.copyOf(n)
            sendPending()
            if (finalMove >= 0) send(packet.copyOf().also { it[finalMove] = MOVE })
            send(packet)
        } else {
            val spare = pendingWords
            pendingWords = words
            words = spare
            pendingSize = n
            if (!scheduled) { scheduled = true; schedule(flush) }
        }
        if (release >= 0) {
            if (release == holdAnchorSlot) clearHoldAnchor()
            slots[release] = -1
        }
    }

    private companion object {
        const val DOWN = 1
        const val MOVE = 2
        const val UP = 3
        const val CANCEL = 4
        // ~0.27% of screen (~5–7px on 1440p/2560p): absorbs finger micro-jitter during Windows press-and-hold.
        const val HOLD_DEADZONE = 180
        // Aligns with Windows 10/11 default press-and-hold right-click square completion (~550–600ms).
        const val HOLD_HAPTIC_MS = 580L
    }
}
