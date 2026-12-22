package com.rc.android.input

/**
 * Pure state machine for external Bluetooth / USB mouse input on Android.
 *
 * Host mouse button indices match `apps/remote-control/src/inject.rs` and `apps/rc-ios`:
 * - 0: Left (primary)
 * - 1: Right (secondary)
 * - 2: Middle (tertiary)
 * - 3: X1 (back)
 * - 4: X2 (forward)
 *
 * Handles:
 * 1. Exact button-set diffing for single clicks, drags, and chorded multi-button presses.
 * 2. Fallback to left click when a mouse reports an empty button mask on ACTION_DOWN.
 * 3. Deduplicating / translating Android OEM `KEYCODE_BACK` (and `KEYCODE_FORWARD`) events
 *    emitted from `InputDevice.SOURCE_MOUSE` so right-clicking never exits Fullscreen to Hub
 *    and ROMs that only emit `KEYCODE_BACK` for mouse right-click still trigger Windows right-click.
 */
object ExternalMouseButtons {
    const val HOST_LEFT = 0
    const val HOST_RIGHT = 1
    const val HOST_MIDDLE = 2
    const val HOST_X1 = 3
    const val HOST_X2 = 4

    private val byMask = Array(1 shl (HOST_X2 + 1)) { mask ->
        if (mask == 0) emptySet() else buildSet {
            for (b in HOST_LEFT..HOST_X2) if (mask and (1 shl b) != 0) add(b)
        }
    }

    internal fun forMask(mask: Int): Set<Int> = byMask[mask]

    fun fromFlags(
        primary: Boolean,
        secondary: Boolean,
        tertiary: Boolean,
        back: Boolean,
        forward: Boolean,
    ): Set<Int> {
        val mask = (if (primary) 1 shl HOST_LEFT else 0) or
            (if (secondary) 1 shl HOST_RIGHT else 0) or
            (if (tertiary) 1 shl HOST_MIDDLE else 0) or
            (if (back) 1 shl HOST_X1 else 0) or (if (forward) 1 shl HOST_X2 else 0)
        return forMask(mask)
    }
}

class ExternalMouseState(
    private val backKeyDedupWindowMs: Long = 300L,
) {
    private var heldMask = 0
    private val heldButtons get() = ExternalMouseButtons.forMask(heldMask)
    private var lastSecondaryOrBackMotionMs: Long = Long.MIN_VALUE / 4
    private var lastForwardMotionMs: Long = Long.MIN_VALUE / 4
    private var syntheticRightKeyDown: Boolean = false
    private var syntheticForwardKeyDown: Boolean = false

    fun currentHeldButtons(): Set<Int> = heldButtons

    fun recordSecondaryOrBackMotion(nowMs: Long) {
        lastSecondaryOrBackMotionMs = nowMs
    }

    fun recordForwardMotion(nowMs: Long) {
        lastForwardMotionMs = nowMs
    }

    private fun syncButtons(
        target: Set<Int>,
        sendMouseButton: (Int, Boolean) -> Unit,
    ) {
        var next = 0
        for (b in ExternalMouseButtons.HOST_LEFT..ExternalMouseButtons.HOST_X2) {
            if (b in target) next = next or (1 shl b)
        }
        require(target.size == Integer.bitCount(next)) { "Unknown host mouse button: $target" }
        val released = heldMask and next.inv()
        val pressed = next and heldMask.inv()
        for (b in ExternalMouseButtons.HOST_LEFT..ExternalMouseButtons.HOST_X2) {
            if (released and (1 shl b) != 0) sendMouseButton(b, false)
        }
        for (b in ExternalMouseButtons.HOST_LEFT..ExternalMouseButtons.HOST_X2) {
            if (pressed and (1 shl b) != 0) sendMouseButton(b, true)
        }
        heldMask = next
    }

    fun onPress(
        buttons: Set<Int>,
        nowMs: Long,
        sendMouseButton: (Int, Boolean) -> Unit,
    ) {
        if (ExternalMouseButtons.HOST_RIGHT in buttons || ExternalMouseButtons.HOST_X1 in buttons) {
            lastSecondaryOrBackMotionMs = nowMs
        }
        if (ExternalMouseButtons.HOST_X2 in buttons) {
            lastForwardMotionMs = nowMs
        }
        val effective = if (buttons.isEmpty()) ExternalMouseButtons.forMask(1 shl ExternalMouseButtons.HOST_LEFT) else buttons
        syncButtons(effective, sendMouseButton)
    }

    fun onMove(
        pressed: Boolean,
        buttons: Set<Int>,
        nowMs: Long,
        sendMouseButton: (Int, Boolean) -> Unit,
    ) {
        if (ExternalMouseButtons.HOST_RIGHT in buttons || ExternalMouseButtons.HOST_X1 in buttons) {
            lastSecondaryOrBackMotionMs = nowMs
        }
        if (ExternalMouseButtons.HOST_X2 in buttons) {
            lastForwardMotionMs = nowMs
        }
        if (pressed) {
            if (buttons.isNotEmpty() && buttons != heldButtons) {
                syncButtons(buttons, sendMouseButton)
            }
        } else if (heldButtons.isNotEmpty()) {
            syncButtons(emptySet(), sendMouseButton)
        }
    }

    fun onRelease(
        stillPressed: Boolean,
        buttons: Set<Int>,
        nowMs: Long,
        sendMouseButton: (Int, Boolean) -> Unit,
    ) {
        if (
            ExternalMouseButtons.HOST_RIGHT in heldButtons ||
            ExternalMouseButtons.HOST_X1 in heldButtons ||
            ExternalMouseButtons.HOST_RIGHT in buttons ||
            ExternalMouseButtons.HOST_X1 in buttons
        ) {
            lastSecondaryOrBackMotionMs = nowMs
        }
        if (ExternalMouseButtons.HOST_X2 in heldButtons || ExternalMouseButtons.HOST_X2 in buttons) {
            lastForwardMotionMs = nowMs
        }
        val target = if (!stillPressed) emptySet() else buttons
        syncButtons(target, sendMouseButton)
    }

    /**
     * Handles `KeyEvent.KEYCODE_BACK` originating from `InputDevice.SOURCE_MOUSE` while in
     * Fullscreen. Always returns `true` so a mouse button never kicks the user back to Hub.
     *
     * - If a real `BUTTON_SECONDARY` / `BUTTON_BACK` MotionEvent was recently handled, this
     *   system-synthesized Back key is swallowed to avoid double-clicking.
     * - Otherwise (ROMs/mice that map right-click exclusively to `KEYCODE_BACK`), translates
     *   the key press/release into Windows right-click (`button = 1`).
     */
    fun handleMouseBackKey(
        isDown: Boolean,
        isRepeat: Boolean,
        nowMs: Long,
        sendMouseButton: (Int, Boolean) -> Unit,
    ): Boolean {
        if (isDown) {
            if (isRepeat) return true
            val recentMotion = (nowMs - lastSecondaryOrBackMotionMs) in 0L..backKeyDedupWindowMs
            val alreadyHeld =
                ExternalMouseButtons.HOST_RIGHT in heldButtons ||
                    ExternalMouseButtons.HOST_X1 in heldButtons
            if (recentMotion || alreadyHeld) {
                return true
            }
            if (!syntheticRightKeyDown) {
                syntheticRightKeyDown = true
                sendMouseButton(ExternalMouseButtons.HOST_RIGHT, true)
            }
            return true
        } else {
            if (syntheticRightKeyDown) {
                syntheticRightKeyDown = false
                sendMouseButton(ExternalMouseButtons.HOST_RIGHT, false)
            }
            return true
        }
    }

    fun handleMouseForwardKey(
        isDown: Boolean,
        isRepeat: Boolean,
        nowMs: Long,
        sendMouseButton: (Int, Boolean) -> Unit,
    ): Boolean {
        if (isDown) {
            if (isRepeat) return true
            val recentMotion = (nowMs - lastForwardMotionMs) in 0L..backKeyDedupWindowMs
            val alreadyHeld = ExternalMouseButtons.HOST_X2 in heldButtons
            if (recentMotion || alreadyHeld) {
                return true
            }
            if (!syntheticForwardKeyDown) {
                syntheticForwardKeyDown = true
                sendMouseButton(ExternalMouseButtons.HOST_X2, true)
            }
            return true
        } else {
            if (syntheticForwardKeyDown) {
                syntheticForwardKeyDown = false
                sendMouseButton(ExternalMouseButtons.HOST_X2, false)
            }
            return true
        }
    }

    fun releaseAll(sendMouseButton: (Int, Boolean) -> Unit) {
        if (heldButtons.isNotEmpty()) {
            syncButtons(emptySet(), sendMouseButton)
        }
        if (syntheticRightKeyDown) {
            syntheticRightKeyDown = false
            sendMouseButton(ExternalMouseButtons.HOST_RIGHT, false)
        }
        if (syntheticForwardKeyDown) {
            syntheticForwardKeyDown = false
            sendMouseButton(ExternalMouseButtons.HOST_X2, false)
        }
    }
}
