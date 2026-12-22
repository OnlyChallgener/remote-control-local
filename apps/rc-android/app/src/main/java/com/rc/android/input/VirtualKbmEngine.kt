package com.rc.android.input

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlin.math.roundToLong

private const val KBM_TAP_HOLD_MS = 60L
private const val KBM_BLANK_HOLD_MS = 220L
private const val KBM_BLANK_DRAG_DP = 6f
private const val KBM_TURBO_HOLD_RATIO = 0.42f
private const val KBM_TURBO_MIN_HOLD_MS = 25L
private const val KBM_TURBO_MAX_HOLD_MS = 90L
private const val KBM_TURBO_MIN_GAP_MS = 15L
private const val KBM_TURBO_JITTER_MIN = 0.85f
private const val KBM_TURBO_JITTER_MAX = 1.15f
internal const val KBM_AUTO_UNLOCK_DEBOUNCE_MS = 350L
internal const val KBM_AUTO_RELOCK_DEBOUNCE_MS = 200L
private const val KBM_AUTO_UNLOCK_TIMER = "kbm:auto_unlock"

private class KeymapInputLedger(val sink: KbmInputSink?) {
    private val scans = mutableMapOf<Int, Int>()
    private val buttons = mutableMapOf<Int, Int>()
    val hasHeld get() = scans.isNotEmpty() || buttons.isNotEmpty()
    val toggles = mutableSetOf<String>()
    private val lookPointers = mutableSetOf<Long>()
    val deltas = MouseDeltas { x, y -> sink?.sendMouseDelta(x, y) }

    fun look(id: Long) {
        if (lookPointers.isEmpty()) deltas.reset()
        lookPointers.add(id)
    }

    fun isLooking(id: Long): Boolean = id in lookPointers

    fun stopLook(id: Long) {
        if (lookPointers.remove(id) && lookPointers.isEmpty()) deltas.reset()
    }

    private fun MutableMap<Int, Int>.edge(code: Int, down: Boolean): Boolean {
        val count = getOrDefault(code, 0)
        if (down) {
            this[code] = count + 1
            return count == 0
        }
        check(count > 0)
        if (count == 1) remove(code) else this[code] = count - 1
        return count == 1
    }

    fun key(scan: Int, down: Boolean) {
        if (scans.edge(scan, down)) sink?.sendKey(scan, down)
    }

    fun button(button: Int, down: Boolean) {
        if (buttons.edge(button, down)) sink?.sendMouseButton(button, down)
    }

    private val scanSequences = mutableMapOf<KbmBinding, IntArray>()

    fun scanSequence(binding: KbmBinding): IntArray = scanSequences.getOrPut(binding) {
        val ids = KbmKeyCatalog.normalizeComboKeyIds(binding.keyIds, hasMouseAction = binding.mouseAction != null)
        IntArray(ids.size) { checkNotNull(KbmKeyCatalog.idToScan(ids[it])) }
    }

    fun bind(binding: KbmBinding, down: Boolean, sequence: IntArray = scanSequence(binding)) {
        if (down) {
            for (scan in sequence) key(scan, true)
            binding.mouseAction?.wireButton?.let { button(it, true) }
            binding.mouseAction?.wheelDelta?.let { sink?.sendWheel(it, false) }
        } else {
            binding.mouseAction?.wireButton?.let { button(it, false) }
            for (i in sequence.indices.reversed()) key(sequence[i], false)
        }
    }
}

private class KbmAutoUnlockPolicy {
    var hasSeenRelativeTrue = false
        private set
    private var relative: Boolean? = null
    private var manualUnlocked = false
    var autoUnlocked = false
        private set
    val unlocked get() = manualUnlocked || autoUnlocked

    fun matchesCommitted(next: Boolean): Boolean = next == relative

    fun observe(next: Boolean): Boolean {
        if (next == relative || (!next && !hasSeenRelativeTrue)) return false
        relative = next
        if (next) hasSeenRelativeTrue = true
        manualUnlocked = false
        autoUnlocked = !next
        return true
    }

    fun toggle(latestRelative: Boolean?) {
        val enable = !unlocked
        // A manual choice supersedes any pending edge, until the next real change.
        if (latestRelative != null) observe(latestRelative)
        manualUnlocked = enable
        autoUnlocked = false
    }
}

private object KbmStickMath {
    const val RADIUS_DP = 59f
    const val TRAVEL_DP = RADIUS_DP - 22f
    const val EDGE_ENTER = 0.92f
    const val EDGE_EXIT = 0.85f
    private val directions = with(KbmKeyCatalog) {
        listOf(setOf(SCAN_W), setOf(SCAN_W, SCAN_D), setOf(SCAN_D), setOf(SCAN_S, SCAN_D),
            setOf(SCAN_S), setOf(SCAN_S, SCAN_A), setOf(SCAN_A), setOf(SCAN_W, SCAN_A))
    }

    fun keys(direction: Int?) = if (direction == null) emptySet() else directions[direction]

    fun direction(dx: Float, dy: Float, distance: Float, previous: Int?): Int? {
        if (distance < (if (previous == null) .28f else .22f)) return null
        val degrees = Math.toDegrees(atan2(dx, -dy).toDouble())
        if (previous != null && abs((degrees - previous * 45 + 540) % 360 - 180) <= 28.5) return previous
        return (degrees / 45).roundToInt().mod(8)
    }
}

private object KbmWheelMath {
    const val RADIUS_DP = 90f
    const val CANCEL_DP = 14f

    fun center(coordinate: Float, size: Float, radius: Float): Float {
        val margin = minOf(radius, size / 2)
        return coordinate.coerceIn(margin, size - margin)
    }

    fun sector(dx: Float, dy: Float, density: Float): Int? {
        if (hypot(dx, dy) < CANCEL_DP * density) return null
        return (Math.toDegrees(atan2(dx, -dy).toDouble()) / 60).roundToInt().mod(6)
    }
}

internal class DefaultKbmGestureEngine(
    private val sink: KbmInputSink,
    private val scheduler: KbmTimerScheduler,
    private val jitterFactor: () -> Float = {
        kotlin.random.Random.nextDouble(
            KBM_TURBO_JITTER_MIN.toDouble(),
            KBM_TURBO_JITTER_MAX.toDouble(),
        ).toFloat()
    },
    private val onHaptic: (KbmHapticCue, KbmControlHaptic) -> Unit = { _, _ -> },
    private val onBlankHaptic: (KbmHapticCue) -> Unit = {},
) : KbmGestureEngine {
    private class Pointer(
        val id: Long, val control: KbmControl?, val startX: Float, val startY: Float, val startMs: Long,
    ) {
        val timer = "kbm:$id"
        var x = startX
        var y = startY
        var dragging = false
        var direction: Int? = null
        var held: KbmBinding? = null
        var right = false
        var dismissWheel = false
        var blankLongHeld = false
        var turboBinding: KbmBinding? = null
        var turboPressedDown: Boolean = false
        var stickAtEdge: Boolean = false
    }

    private var profile: KbmProfile? = null
    private lateinit var viewport: KbmViewport
    private var controls = emptyList<KbmControl>()
    private var ledger = KeymapInputLedger(sink)
    private val pointers = mutableMapOf<Long, Pointer>()
    private var unlock = KbmAutoUnlockPolicy()
    private var latestRelative: Boolean? = null
    private var pendingRelative: Boolean? = null
    private var tapSeq = 0L
    private val state = MutableStateFlow(KbmOverlaySnapshot())
    override val snapshot: StateFlow<KbmOverlaySnapshot> get() = state
    private val density get() = viewport.density
    private val hasActiveInput get() = pointers.isNotEmpty() || ledger.toggles.isNotEmpty() || ledger.hasHeld

    override fun updateConfig(profile: KbmProfile, viewport: KbmViewport, isTesting: Boolean) {
        val output = if (isTesting) null else sink
        if (profile == this.profile && viewport == this.viewport && output === ledger.sink) return
        if (this.profile != null) {
            clearInput(hasActiveInput)
            if (profile.id != this.profile?.id || profile.cameraMode != this.profile?.cameraMode || output !== ledger.sink) {
                unlock = KbmAutoUnlockPolicy()
            }
        }
        this.profile = profile
        this.viewport = viewport
        controls = profile.layouts.forOrientation(viewport.isPortrait).map { control ->
            val (x, y) = clampControlPercent(control.x, control.y, control.radiusPx, viewport.widthPx, viewport.heightPx)
            control.copy(x = x, y = y)
        }
        ledger = KeymapInputLedger(output)
        publish()
        syncRelativeMouse()
    }

    private fun isAimingOrFiring(): Boolean {
        if (pointers.values.any { p ->
                p.control?.type == KbmControlType.FIRE_AIM ||
                    p.blankLongHeld ||
                    (p.control?.type == KbmControlType.KEY &&
                        (p.held?.mouseAction == KbmMouseAction.LMB ||
                            p.held?.mouseAction == KbmMouseAction.RMB ||
                            p.turboBinding?.mouseAction == KbmMouseAction.LMB ||
                            p.turboBinding?.mouseAction == KbmMouseAction.RMB))
            }
        ) return true
        if (ledger.toggles.isEmpty()) return false
        return controls.any { c ->
            c.id in ledger.toggles &&
                (c.type == KbmControlType.KEY || c.type == KbmControlType.FIRE_AIM) &&
                (c.binding?.mouseAction == KbmMouseAction.LMB || c.binding?.mouseAction == KbmMouseAction.RMB)
        }
    }

    private fun publish() {
        state.value = state.value.copy(
            pressedControlIds = pointers.values.mapNotNullTo(mutableSetOf()) { it.control?.id },
            activeToggleIds = ledger.toggles.toSet(),
            effectiveCursorUnlocked = unlock.unlocked,
            autoUnlocked = unlock.autoUnlocked,
            isAimingOrFiring = isAimingOrFiring(),
        )
    }

    override fun onRemoteRelativeMouse(relative: Boolean) {
        latestRelative = relative
        syncRelativeMouse()
    }

    private fun syncRelativeMouse() {
        val relative = latestRelative ?: return
        if (profile == null || profile?.cameraMode == KbmCameraMode.PASSTHROUGH) return
        if (unlock.matchesCommitted(relative) || (!relative && !unlock.hasSeenRelativeTrue)) {
            pendingRelative = null
            scheduler.cancel(KBM_AUTO_UNLOCK_TIMER)
            return
        }
        if (pendingRelative == relative) return
        pendingRelative = relative
        val delayMs = if (relative) KBM_AUTO_RELOCK_DEBOUNCE_MS else KBM_AUTO_UNLOCK_DEBOUNCE_MS
        val targetUnlock = unlock
        scheduler.scheduleOnce(KBM_AUTO_UNLOCK_TIMER, delayMs) {
            if (unlock !== targetUnlock || pendingRelative != relative) return@scheduleOnce
            pendingRelative = null
            if (!unlock.observe(relative)) return@scheduleOnce
            if (unlock.autoUnlocked) clearInput(hasActiveInput) else publish()
        }
    }

    override fun toggleManualCursorUnlock() {
        pendingRelative = null
        scheduler.cancel(KBM_AUTO_UNLOCK_TIMER)
        unlock.toggle(latestRelative)
        if (unlock.unlocked) releaseAll(true) else publish()
    }

    private val KbmControl.cx get() = x * viewport.widthPx / 100f
    private val KbmControl.cy get() = y * viewport.heightPx / 100f

    private val KbmControl.radiusPx get() = baseDiameterDp() * scale * density / 2f

    private fun KbmControl.hit(x: Float, y: Float): Boolean =
        hypot(x - cx, y - cy) <= maxOf(radiusPx, 22f * density)

    override fun onPointerDown(pointerId: Long, xPx: Float, yPx: Float, nowMs: Long): Boolean {
        val mode = profile?.cameraMode ?: return false
        if (unlock.unlocked || viewport.widthPx <= 0 || viewport.heightPx <= 0) return false
        if (pointerId in pointers) onPointerCancel(pointerId)
        if (state.value.wheelTapLocked) {
            val wheel = controls.first { it.id == state.value.expandedWheelControlId }
            val (x, y) = checkNotNull(state.value.wheelCenterPx)
            if (hypot(xPx - x, yPx - y) <= wheel.scale * density * KbmWheelMath.RADIUS_DP) {
                val sector = KbmWheelMath.sector(xPx - x, yPx - y, density)
                val binding = if (sector != null) {
                    wheel.sectors.firstOrNull { it.index == sector }?.binding
                } else {
                    null
                }
                if (binding != null) {
                    onHaptic(KbmHapticCue.KEY_CLICK, wheel.haptic)
                    tap(binding)
                }
            }
            closeWheel()
            pointers[pointerId] = Pointer(pointerId, null, xPx, yPx, nowMs).apply { dismissWheel = true }
            return true
        }
        val control = controls.lastOrNull { it.hit(xPx, yPx) }
            ?: if (xPx < viewport.widthPx * .45f && yPx > viewport.heightPx * .40f && !state.value.stickActive) {
                controls.lastOrNull { it.type == KbmControlType.STICK && it.stickMode == KbmStickMode.FREE }
            } else null
        val p = Pointer(pointerId, control, xPx, yPx, nowMs)
        when (control?.type) {
            KbmControlType.STICK -> {
                if (state.value.stickActive) return false
                val free = control.stickMode == KbmStickMode.FREE
                state.value = state.value.copy(stickActive = true,
                    stickCenterPx = if (free) xPx to yPx else control.cx to control.cy)
                updateStick(p, xPx, yPx)
            }
            KbmControlType.WHEEL -> {
                if (pointers.values.any { it.control?.type == KbmControlType.WHEEL }) return false
                scheduler.scheduleOnce(p.timer, 140L) {
                    expand(p, false)
                    trackWheel(p, suppressHaptic = true)
                }
            }
            KbmControlType.LOOK_ORB -> {
                onHaptic(KbmHapticCue.LOOK_TOUCH, control.haptic)
                scheduler.scheduleOnce(p.timer, 80L) {
                    holdRight(p)
                    // MMO keeps its long-press RMB capture. In FPS only a drag takes look.
                    if (mode != KbmCameraMode.FPS_LOOK) {
                        p.dragging = true
                        ledger.look(pointerId)
                    }
                }
            }
            KbmControlType.FIRE_AIM -> {
                if (control.triggerMode != KbmTriggerMode.TURBO || control.binding == null) {
                    onHaptic(KbmHapticCue.TRIGGER_HEAVY, control.haptic)
                }
                control.binding?.let { press(p, it, control.triggerMode) }
            }
            KbmControlType.KEY -> control.binding?.let {
                if (control.triggerMode != KbmTriggerMode.TURBO) {
                    onHaptic(KbmHapticCue.KEY_CLICK, control.haptic)
                }
                press(p, it, control.triggerMode)
            }
            null -> when (mode) {
                KbmCameraMode.PASSTHROUGH -> return false
                KbmCameraMode.FPS_LOOK -> {
                    onBlankHaptic(KbmHapticCue.LOOK_TOUCH)
                    ledger.look(pointerId)
                    if (profile?.blankTapMode != KbmBlankTapMode.OFF) {
                        val targetLedger = ledger
                        scheduler.scheduleOnce(p.timer, KBM_BLANK_HOLD_MS) {
                            if (ledger === targetLedger && pointers[pointerId] === p && !p.dragging && !p.blankLongHeld) {
                                p.blankLongHeld = true
                                onBlankHaptic(KbmHapticCue.KEY_CLICK)
                                val b = KbmBinding(mouseAction = KbmMouseAction.LMB)
                                p.held = b
                                ledger.bind(b, true)
                                publish()
                            }
                        }
                    }
                }
                KbmCameraMode.MMO_BLANK_RMB -> {
                    // Observe without consuming the tap; claim only once it becomes a drag.
                    pointers[pointerId] = p
                    return false
                }
            }
        }
        pointers[pointerId] = p
        publish()
        return true
    }

    private fun press(p: Pointer, binding: KbmBinding, mode: KbmTriggerMode) {
        if (mode == KbmTriggerMode.TURBO) {
            startTurbo(p, binding)
            return
        }
        val wheel = binding.mouseAction?.wheelDelta
        if (wheel != null) {
            if (mode == KbmTriggerMode.HOLD) {
                val modIds = KbmKeyCatalog.normalizeComboKeyIds(binding.keyIds, hasMouseAction = true)
                if (modIds.isNotEmpty()) {
                    val modBinding = binding.copy(keyIds = modIds, mouseAction = null)
                    p.held = modBinding
                    ledger.bind(modBinding, true)
                }
                ledger.sink?.sendWheel(wheel, false)
                scheduler.scheduleRepeat(p.timer, 220L, 110L) { ledger.sink?.sendWheel(wheel, false) }
            } else {
                tap(binding)
            }
        } else when (mode) {
            KbmTriggerMode.TAP -> tap(binding)
            KbmTriggerMode.HOLD -> {
                p.held = binding
                ledger.bind(binding, true)
            }
            KbmTriggerMode.TOGGLE -> {
                val id = checkNotNull(p.control).id
                val on = ledger.toggles.add(id)
                if (!on) ledger.toggles.remove(id)
                ledger.bind(binding, on)
            }
            KbmTriggerMode.TURBO -> Unit
        }
    }

    private fun startTurbo(p: Pointer, binding: KbmBinding) {
        val rateHz = (p.control?.turboRateHz ?: KBM_DEFAULT_TURBO_RATE_HZ)
            .coerceIn(KBM_MIN_TURBO_RATE_HZ, KBM_MAX_TURBO_RATE_HZ)
        val periodMs = 1000f / rateHz
        val baseHoldMs = (periodMs * KBM_TURBO_HOLD_RATIO)
            .coerceIn(KBM_TURBO_MIN_HOLD_MS.toFloat(), KBM_TURBO_MAX_HOLD_MS.toFloat())
        val baseGapMs = (periodMs - baseHoldMs).coerceAtLeast(KBM_TURBO_MIN_GAP_MS.toFloat())
        val targetLedger = ledger
        val sequence = targetLedger.scanSequence(binding)
        p.turboBinding = binding

        fun pulse() {
            val holdMs = (baseHoldMs * jitterFactor()).roundToLong()
                .coerceIn(KBM_TURBO_MIN_HOLD_MS, KBM_TURBO_MAX_HOLD_MS)
            val gapMs = (baseGapMs * jitterFactor()).roundToLong()
                .coerceAtLeast(KBM_TURBO_MIN_GAP_MS)
            p.turboPressedDown = true
            p.control?.let { onHaptic(KbmHapticCue.TURBO_PULSE, it.haptic) }
            targetLedger.bind(binding, true, sequence)
            scheduler.scheduleOnce(p.timer, holdMs) {
                if (ledger === targetLedger && pointers[p.id] === p && p.turboPressedDown) {
                    targetLedger.bind(binding, false, sequence)
                    p.turboPressedDown = false
                    scheduler.scheduleOnce(p.timer, gapMs) {
                        if (ledger === targetLedger && pointers[p.id] === p && p.turboBinding === binding) {
                            pulse()
                        }
                    }
                }
            }
        }

        pulse()
    }

    private fun tap(binding: KbmBinding) {
        val wheelDelta = binding.mouseAction?.wheelDelta
        if (wheelDelta != null) {
            val modIds = KbmKeyCatalog.normalizeComboKeyIds(binding.keyIds, hasMouseAction = true)
            if (modIds.isEmpty()) {
                ledger.sink?.sendWheel(wheelDelta, false)
                return
            }
            val modBinding = binding.copy(keyIds = modIds, mouseAction = null)
            val targetLedger = ledger
            targetLedger.bind(modBinding, true)
            targetLedger.sink?.sendWheel(wheelDelta, false)
            scheduler.scheduleOnce("kbm:tap:${++tapSeq}", KBM_TAP_HOLD_MS) {
                if (ledger === targetLedger) targetLedger.bind(modBinding, false)
            }
            return
        }
        val targetLedger = ledger
        targetLedger.bind(binding, true)
        scheduler.scheduleOnce("kbm:tap:${++tapSeq}", KBM_TAP_HOLD_MS) {
            if (ledger === targetLedger) targetLedger.bind(binding, false)
        }
    }

    private fun holdRight(p: Pointer) {
        p.right = true
        ledger.button(ExternalMouseButtons.HOST_RIGHT, true)
    }

    private fun updateStick(p: Pointer, x: Float, y: Float) {
        val (cx, cy) = checkNotNull(state.value.stickCenterPx)
        val dx = x - cx
        val dy = y - cy
        val control = checkNotNull(p.control)
        val length = hypot(dx, dy) / (KbmStickMath.TRAVEL_DP * density * control.scale)
        if (!p.stickAtEdge && length >= KbmStickMath.EDGE_ENTER) {
            p.stickAtEdge = true
            onHaptic(KbmHapticCue.STICK_EDGE, control.haptic)
        } else if (p.stickAtEdge && length < KbmStickMath.EDGE_EXIT) {
            p.stickAtEdge = false
        }
        val scale = maxOf(1f, length)
        state.value = state.value.copy(stickKnobOffsetPx = dx / scale to dy / scale)
        setDirection(p, KbmStickMath.direction(dx, dy, length, p.direction))
    }

    private fun setDirection(p: Pointer, direction: Int?) {
        if (direction == p.direction) return
        val old = KbmStickMath.keys(p.direction)
        val next = KbmStickMath.keys(direction)
        for (scan in old) if (scan !in next) ledger.key(scan, false)
        for (scan in next) if (scan !in old) ledger.key(scan, true)
        p.direction = direction
    }

    private fun expand(p: Pointer, tap: Boolean) {
        val wheel = checkNotNull(p.control)
        if (state.value.expandedWheelControlId != wheel.id) {
            onHaptic(KbmHapticCue.WHEEL_OPEN, wheel.haptic)
        }
        val radius = KbmWheelMath.RADIUS_DP * density * wheel.scale
        val cx = KbmWheelMath.center(wheel.cx, viewport.widthPx, radius)
        val cy = KbmWheelMath.center(wheel.cy, viewport.heightPx, radius)
        state.value = state.value.copy(expandedWheelControlId = wheel.id, wheelCenterPx = cx to cy, wheelTapLocked = tap)
    }

    private fun trackWheel(p: Pointer, suppressHaptic: Boolean = false) {
        // Clamping the expanded wheel can move its center away from a stationary finger.
        if (!p.dragging && p.x == p.startX && p.y == p.startY) return
        p.dragging = true
        val (cx, cy) = checkNotNull(state.value.wheelCenterPx)
        val nextSector = KbmWheelMath.sector(p.x - cx, p.y - cy, density)
        if (!suppressHaptic && nextSector != null && nextSector != state.value.wheelHighlightSector) {
            onHaptic(KbmHapticCue.WHEEL_TICK, checkNotNull(p.control).haptic)
        }
        state.value = state.value.copy(wheelHighlightSector = nextSector)
    }

    private fun closeWheel() {
        state.value = state.value.copy(expandedWheelControlId = null, wheelCenterPx = null,
            wheelHighlightSector = null, wheelTapLocked = false)
    }

    private fun select(wheel: KbmControl, index: Int?) {
        if (index != null) wheel.sectors.firstOrNull { it.index == index }?.binding?.let(::tap)
    }

    override fun onPointerMove(pointerId: Long, xPx: Float, yPx: Float, nowMs: Long): Boolean {
        val p = pointers[pointerId] ?: return false
        if (p.dismissWheel) return true
        val dx = xPx - p.x
        val dy = yPx - p.y
        p.x = xPx
        p.y = yPx
        val distance = hypot(xPx - p.startX, yPx - p.startY) / density
        when (p.control?.type) {
            KbmControlType.KEY -> return true
            KbmControlType.STICK -> {
                updateStick(p, xPx, yPx)
                return true
            }
            KbmControlType.WHEEL -> {
                var justExpanded = false
                if (state.value.expandedWheelControlId == null) {
                    if (distance < KbmWheelMath.CANCEL_DP) return true
                    scheduler.cancel(p.timer)
                    expand(p, false)
                    justExpanded = true
                }
                trackWheel(p, suppressHaptic = justExpanded)
                return true
            }
            KbmControlType.LOOK_ORB, KbmControlType.FIRE_AIM -> if (!p.dragging) {
                val orb = p.control.type == KbmControlType.LOOK_ORB
                val slop = if (orb && profile?.cameraMode != KbmCameraMode.FPS_LOOK) 4f else 2f
                if (distance < slop) return true
                if (orb && !p.right) {
                    scheduler.cancel(p.timer)
                    holdRight(p)
                }
                p.dragging = true
                ledger.look(pointerId)
            }
            null -> when (profile?.cameraMode) {
                KbmCameraMode.MMO_BLANK_RMB -> if (!p.dragging) {
                    if (distance < KBM_BLANK_DRAG_DP) return false
                    p.dragging = true
                    onBlankHaptic(KbmHapticCue.LOOK_TOUCH)
                    ledger.look(pointerId)
                    holdRight(p)
                }
                KbmCameraMode.FPS_LOOK -> if (!p.dragging && !p.blankLongHeld && distance >= KBM_BLANK_DRAG_DP) {
                    p.dragging = true
                    scheduler.cancel(p.timer)
                }
                else -> Unit
            }
        }
        if (ledger.isLooking(pointerId)) {
            val gain = checkNotNull(profile).sensitivity
            ledger.deltas.add(dx * gain, dy * gain)
        }
        return true
    }

    override fun onPointerUp(pointerId: Long, xPx: Float, yPx: Float, nowMs: Long): Boolean {
        val p = pointers[pointerId] ?: return false
        scheduler.cancel(p.timer)
        if (p.control?.type == KbmControlType.WHEEL) {
            onPointerMove(pointerId, xPx, yPx, nowMs)
            if (state.value.expandedWheelControlId == null && nowMs - p.startMs < 140L) {
                expand(p, true)
            } else {
                select(p.control, state.value.wheelHighlightSector)
                closeWheel()
            }
        } else if (p.control == null && !p.dismissWheel && profile?.cameraMode == KbmCameraMode.FPS_LOOK &&
            !p.dragging && !p.blankLongHeld && profile?.blankTapMode == KbmBlankTapMode.LEFT &&
            hypot(xPx - p.startX, yPx - p.startY) / density < KBM_BLANK_DRAG_DP
        ) {
            tap(KbmBinding(mouseAction = KbmMouseAction.LMB))
        }
        finish(p)
        return p.dismissWheel || p.control != null || p.dragging || profile?.cameraMode == KbmCameraMode.FPS_LOOK
    }

    private fun finish(p: Pointer) {
        pointers.remove(p.id)
        ledger.stopLook(p.id)
        if (p.right) ledger.button(ExternalMouseButtons.HOST_RIGHT, false)
        p.held?.let { ledger.bind(it, false) }
        if (p.turboPressedDown) {
            p.turboBinding?.let { ledger.bind(it, false) }
        }
        p.turboPressedDown = false
        p.turboBinding = null
        if (p.control?.type == KbmControlType.STICK) {
            setDirection(p, null)
            state.value = state.value.copy(stickActive = false, stickCenterPx = null, stickKnobOffsetPx = 0f to 0f)
        }
        publish()
    }

    override fun onPointerCancel(pointerId: Long) {
        val p = pointers[pointerId] ?: return
        scheduler.cancel(p.timer)
        if (p.control?.type == KbmControlType.WHEEL) closeWheel()
        finish(p)
    }

    override fun onSyncActivePointers(pressedPointerIds: Set<Long>) {
        var missing: MutableList<Long>? = null
        for (id in pointers.keys) {
            if (id !in pressedPointerIds) {
                if (missing == null) missing = mutableListOf()
                missing.add(id)
            }
        }
        missing?.forEach(::onPointerCancel)
    }

    override fun releaseAll(sendWireReleaseAll: Boolean) {
        clearInput(sendWireReleaseAll)
        syncRelativeMouse()
    }

    private fun clearInput(sendWireReleaseAll: Boolean) {
        pendingRelative = null
        scheduler.cancelAll()
        pointers.clear()
        if (sendWireReleaseAll) ledger.sink?.releaseAll()
        ledger = KeymapInputLedger(ledger.sink)
        state.value = KbmOverlaySnapshot(effectiveCursorUnlocked = unlock.unlocked, autoUnlocked = unlock.autoUnlocked)
    }
}
