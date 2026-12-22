package com.rc.android.input

import android.content.Context
import android.hardware.input.InputManager
import android.os.Build
import android.os.CombinedVibration
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import com.rc.android.model.GP_A
import com.rc.android.model.GP_B
import com.rc.android.model.GP_BACK
import com.rc.android.model.GP_DPAD_DOWN
import com.rc.android.model.GP_DPAD_LEFT
import com.rc.android.model.GP_DPAD_RIGHT
import com.rc.android.model.GP_DPAD_UP
import com.rc.android.model.GP_GUIDE
import com.rc.android.model.GP_LB
import com.rc.android.model.GP_LTHUMB
import com.rc.android.model.GP_RB
import com.rc.android.model.GP_RTHUMB
import com.rc.android.model.GP_START
import com.rc.android.model.GP_X
import com.rc.android.model.GP_Y
import com.rc.android.model.GamepadState
import com.rc.android.model.MAX_GAMEPAD_SLOTS
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * Pure, JVM-unit-testable normalization helpers for Android gamepad events -> XInput wire format.
 */
object GamepadNormalizer {
    const val DEADZONE = 0.05f
    const val HAT_THRESHOLD = 0.5f
    const val COALESCE_INTERVAL_MS = 8L // 125 Hz

    fun isGamepadSource(sources: Int): Boolean {
        val hasGamepad = (sources and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD
        val hasJoystick = (sources and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK
        return hasGamepad || hasJoystick
    }

    /** Maps an Android [KeyEvent] keyCode to an XInput button bitmask (0 if unmapped). */
    fun mapKeyCodeToButtonBit(keyCode: Int): Int = when (keyCode) {
        KeyEvent.KEYCODE_BUTTON_A -> GP_A
        KeyEvent.KEYCODE_BUTTON_B -> GP_B
        KeyEvent.KEYCODE_BUTTON_X -> GP_X
        KeyEvent.KEYCODE_BUTTON_Y -> GP_Y
        KeyEvent.KEYCODE_BUTTON_L1 -> GP_LB
        KeyEvent.KEYCODE_BUTTON_R1 -> GP_RB
        KeyEvent.KEYCODE_BUTTON_THUMBL -> GP_LTHUMB
        KeyEvent.KEYCODE_BUTTON_THUMBR -> GP_RTHUMB
        KeyEvent.KEYCODE_BUTTON_START -> GP_START
        KeyEvent.KEYCODE_BUTTON_SELECT -> GP_BACK
        KeyEvent.KEYCODE_BUTTON_MODE -> GP_GUIDE
        KeyEvent.KEYCODE_DPAD_UP -> GP_DPAD_UP
        KeyEvent.KEYCODE_DPAD_DOWN -> GP_DPAD_DOWN
        KeyEvent.KEYCODE_DPAD_LEFT -> GP_DPAD_LEFT
        KeyEvent.KEYCODE_DPAD_RIGHT -> GP_DPAD_RIGHT
        else -> 0
    }

    /**
     * Dual-axis trigger normalization (`max(AXIS_LTRIGGER, AXIS_BRAKE)` / `max(AXIS_RTRIGGER, AXIS_GAS)`)
     * mapped into `[0, 255]`.
     */
    fun normalizeTrigger(primary: Float, fallback: Float): Int {
        val raw = maxOf(primary, fallback).coerceIn(0f, 1f)
        return (raw * 255f).roundToInt().coerceIn(0, 255)
    }

    /**
     * Normalizes an Android stick axis (`[-1, 1]`) into signed 16-bit XInput range (`[-32767, 32767]`),
     * applying a ±5% axial deadzone (rescaled smoothly outside the deadzone) and optional Y-axis
     * inversion (Android Y-down -> XInput Y-up).
     */
    fun normalizeStickAxis(
        raw: Float,
        invert: Boolean = false,
        deadzone: Float = DEADZONE,
    ): Int {
        val clamped = raw.coerceIn(-1f, 1f)
        val mag = abs(clamped)
        if (mag < deadzone) return 0
        val rescaled = ((mag - deadzone) / (1f - deadzone)).coerceIn(0f, 1f)
        val signed = if (clamped < 0f) -rescaled else rescaled
        val directed = if (invert) -signed else signed
        return (directed * 32767f).roundToInt().coerceIn(-32767, 32767)
    }

    /** Picks the active stick axis value between primary (`AXIS_Z`/`AXIS_RZ`) and fallback (`AXIS_RX`/`AXIS_RY`). */
    fun pickAxis(primary: Float, fallback: Float): Float =
        if (abs(primary) >= abs(fallback)) primary else fallback

    /** Converts Android hat-switch axes (`AXIS_HAT_X`, `AXIS_HAT_Y`) into D-pad bitmask flags. */
    fun hatToDpadMask(hatX: Float, hatY: Float, threshold: Float = HAT_THRESHOLD): Int {
        var mask = 0
        if (hatX <= -threshold) mask = mask or GP_DPAD_LEFT
        if (hatX >= threshold) mask = mask or GP_DPAD_RIGHT
        if (hatY <= -threshold) mask = mask or GP_DPAD_UP
        if (hatY >= threshold) mask = mask or GP_DPAD_DOWN
        return mask
    }
}

/**
 * Pure state tracker, multi-slot device allocator, 125 Hz coalescer, and change detector.
 * Shared by physical Bluetooth/USB-C controllers and the Compose virtual gamepad overlay.
 */
class GamepadPipeline(
    private val clockMs: () -> Long = { SystemClock.uptimeMillis() },
    private val coalesceIntervalMs: Long = GamepadNormalizer.COALESCE_INTERVAL_MS,
    private val onEmit: (GamepadState) -> Unit,
) {
    private class SlotState {
        var deviceId: Int = NO_DEVICE
        var keyButtons: Int = 0
        var hatButtons: Int = 0
        var digitalLt: Boolean = false
        var digitalRt: Boolean = false
        var analogLt: Int = 0
        var analogRt: Int = 0
        var lx: Int = 0
        var ly: Int = 0
        var rx: Int = 0
        var ry: Int = 0
        var lastEmitted: GamepadState? = null
        var lastEmitMs: Long = Long.MIN_VALUE / 4
        var dirtyAnalog: Boolean = false

        fun reset() {
            deviceId = NO_DEVICE
            keyButtons = 0
            hatButtons = 0
            digitalLt = false
            digitalRt = false
            analogLt = 0
            analogRt = 0
            lx = 0
            ly = 0
            rx = 0
            ry = 0
            lastEmitted = null
            lastEmitMs = Long.MIN_VALUE / 4
            dirtyAnalog = false
        }

        val buttons get() = (keyButtons or hatButtons) and 0xFFFF
        val lt get() = if (digitalLt) 255 else analogLt
        val rt get() = if (digitalRt) 255 else analogRt

        fun matches(prev: GamepadState?, mask: Int): Boolean =
            prev != null && prev.activeMask == mask && prev.buttons == buttons &&
                prev.lt == lt && prev.rt == rt && prev.lx == lx && prev.ly == ly && prev.rx == rx && prev.ry == ry

        fun releasedFrom(prev: GamepadState?): Boolean = prev != null && (
            ((prev.lx != 0 || prev.ly != 0) && lx == 0 && ly == 0) ||
                ((prev.rx != 0 || prev.ry != 0) && rx == 0 && ry == 0) ||
                (prev.lt != 0 && lt == 0) || (prev.rt != 0 && rt == 0)
        )

        fun snapshot(slot: Int, activeMask: Int): GamepadState = GamepadState(
            slot = slot,
            activeMask = activeMask,
            buttons = buttons,
            lt = lt,
            rt = rt,
            lx = lx,
            ly = ly,
            rx = rx,
            ry = ry,
        )
    }

    private val slots = Array(MAX_GAMEPAD_SLOTS) { SlotState() }
    private var virtualActive: Boolean = false
    private val virtualState = SlotState()
    private var lastVirtualEmitted: GamepadState? = null
    private var lastVirtualEmitMs: Long = Long.MIN_VALUE / 4
    private var lastReportedActiveMask: Int = 0

    fun physicalActiveMask(): Int {
        var mask = 0
        for (i in 0 until MAX_GAMEPAD_SLOTS) {
            if (slots[i].deviceId != NO_DEVICE) {
                mask = mask or (1 shl i)
            }
        }
        return mask
    }

    fun activeMask(): Int {
        val phys = physicalActiveMask()
        return if (virtualActive) phys or 1 else phys
    }

    fun physicalCount(): Int = Integer.bitCount(physicalActiveMask())

    fun deviceIdForSlot(slot: Int): Int =
        if (slot in 0 until MAX_GAMEPAD_SLOTS) slots[slot].deviceId else NO_DEVICE

    fun isVirtualActive(): Boolean = virtualActive

    /** Registers a physical controller and returns its assigned slot (`0..3`), or `-1` if full. */
    fun registerDevice(deviceId: Int): Int {
        if (deviceId == NO_DEVICE) return -1
        for (i in 0 until MAX_GAMEPAD_SLOTS) {
            if (slots[i].deviceId == deviceId) return i
        }
        for (i in 0 until MAX_GAMEPAD_SLOTS) {
            if (slots[i].deviceId == NO_DEVICE) {
                slots[i].reset()
                slots[i].deviceId = deviceId
                return i
            }
        }
        return -1
    }

    /** Removes a disconnected physical controller and notifies the host of the updated [activeMask]. */
    fun unregisterDevice(deviceId: Int): Boolean {
        for (i in 0 until MAX_GAMEPAD_SLOTS) {
            if (slots[i].deviceId == deviceId) {
                slots[i].reset()
                val mask = activeMask()
                lastReportedActiveMask = mask
                onEmit(GamepadState(slot = i, activeMask = mask))
                return true
            }
        }
        return false
    }

    /** Handles a physical controller key down/up event. Returns true if consumed. */
    fun onKey(deviceId: Int, keyCode: Int, isDown: Boolean): Boolean {
        val bit = GamepadNormalizer.mapKeyCodeToButtonBit(keyCode)
        val isL2 = keyCode == KeyEvent.KEYCODE_BUTTON_L2
        val isR2 = keyCode == KeyEvent.KEYCODE_BUTTON_R2
        if (bit == 0 && !isL2 && !isR2) return false

        val slot = registerDevice(deviceId)
        if (slot < 0) return false
        val st = slots[slot]

        if (bit != 0) {
            st.keyButtons = if (isDown) (st.keyButtons or bit) else (st.keyButtons and bit.inv())
        } else if (isL2) {
            st.digitalLt = isDown
        } else if (isR2) {
            st.digitalRt = isDown
        }

        emitPhysical(slot, immediate = true)
        return true
    }

    /** Handles a physical controller motion event with pre-extracted raw axis values. */
    fun onAxes(
        deviceId: Int,
        axisX: Float,
        axisY: Float,
        axisZ: Float,
        axisRz: Float,
        axisRx: Float = 0f,
        axisRy: Float = 0f,
        axisLTrigger: Float = 0f,
        axisBrake: Float = 0f,
        axisRTrigger: Float = 0f,
        axisGas: Float = 0f,
        axisHatX: Float = 0f,
        axisHatY: Float = 0f,
    ): Boolean {
        val slot = registerDevice(deviceId)
        if (slot < 0) return false
        val st = slots[slot]

        val prevHat = st.hatButtons
        st.hatButtons = GamepadNormalizer.hatToDpadMask(axisHatX, axisHatY)
        st.analogLt = GamepadNormalizer.normalizeTrigger(axisLTrigger, axisBrake)
        st.analogRt = GamepadNormalizer.normalizeTrigger(axisRTrigger, axisGas)
        st.lx = GamepadNormalizer.normalizeStickAxis(axisX, invert = false)
        st.ly = GamepadNormalizer.normalizeStickAxis(axisY, invert = true)
        st.rx = GamepadNormalizer.normalizeStickAxis(
            GamepadNormalizer.pickAxis(axisZ, axisRx),
            invert = false,
        )
        st.ry = GamepadNormalizer.normalizeStickAxis(
            GamepadNormalizer.pickAxis(axisRz, axisRy),
            invert = true,
        )

        val hatChanged = st.hatButtons != prevHat
        emitPhysical(slot, immediate = hatChanged)
        return true
    }

    fun hasPendingAnalog(): Boolean {
        for (i in 0 until MAX_GAMEPAD_SLOTS) {
            if (slots[i].deviceId != NO_DEVICE && slots[i].dirtyAnalog) return true
        }
        return virtualActive && virtualState.dirtyAnalog
    }

    /** Flushes any analog state held back by the 125 Hz coalescer once the interval has elapsed. */
    fun flushPending() {
        val now = clockMs()
        for (i in 0 until MAX_GAMEPAD_SLOTS) {
            val st = slots[i]
            if (st.deviceId != NO_DEVICE && st.dirtyAnalog && now - st.lastEmitMs >= coalesceIntervalMs) {
                emitPhysical(i, immediate = true)
            }
        }
        if (virtualActive && virtualState.dirtyAnalog && now - lastVirtualEmitMs >= coalesceIntervalMs) {
            val mask = activeMask()
            val out = virtualState.snapshot(0, mask)
            virtualState.dirtyAnalog = false
            lastVirtualEmitted = out
            lastVirtualEmitMs = now
            lastReportedActiveMask = mask
            onEmit(out)
        }
    }

    /** Toggles the virtual gamepad overlay on slot 0. Sends `activeMask` update (0 if unplugged). */
    fun setVirtualActive(active: Boolean) {
        if (virtualActive == active) return
        virtualActive = active
        virtualState.reset()
        virtualState.dirtyAnalog = active
        lastVirtualEmitted = null
        val mask = activeMask()
        lastReportedActiveMask = mask
        onEmit(GamepadState(slot = 0, activeMask = mask))
    }

    /** Updates the virtual gamepad overlay state on slot 0 and emits through the shared pipeline. */
    fun updateVirtualState(
        buttons: Int,
        lt: Int,
        rt: Int,
        lx: Int,
        ly: Int,
        rx: Int,
        ry: Int,
    ) {
        if (!virtualActive) return
        val mask = activeMask()
        virtualState.keyButtons = buttons and 0xFFFF
        virtualState.analogLt = lt.coerceIn(0, 255)
        virtualState.analogRt = rt.coerceIn(0, 255)
        virtualState.lx = lx.coerceIn(-32767, 32767)
        virtualState.ly = ly.coerceIn(-32767, 32767)
        virtualState.rx = rx.coerceIn(-32767, 32767)
        virtualState.ry = ry.coerceIn(-32767, 32767)
        val prev = lastVirtualEmitted
        virtualState.dirtyAnalog = !virtualState.matches(prev, mask)
        if (!virtualState.dirtyAnalog) return
        val buttonsChanged = prev == null || prev.buttons != virtualState.buttons || prev.activeMask != mask
        val releasedToZero = virtualState.releasedFrom(prev)
        val now = clockMs()
        if (buttonsChanged || releasedToZero || now - lastVirtualEmitMs >= coalesceIntervalMs) {
            val next = virtualState.snapshot(0, mask)
            virtualState.dirtyAnalog = false
            lastVirtualEmitted = next
            lastVirtualEmitMs = now
            lastReportedActiveMask = mask
            onEmit(next)
        }
    }

    /**
     * Releases all active controllers and emits `activeMask = 0` so the Windows host cleanly
     * unplugs virtual Xbox 360 controllers on disconnect or activity pause.
     */
    fun disconnectAll() {
        val hadAny = activeMask() != 0 || lastReportedActiveMask != 0
        for (i in 0 until MAX_GAMEPAD_SLOTS) {
            slots[i].reset()
        }
        virtualActive = false
        virtualState.reset()
        lastVirtualEmitted = null
        lastReportedActiveMask = 0
        if (hadAny) {
            onEmit(GamepadState(slot = 0, activeMask = 0))
        }
    }

    private fun emitPhysical(slot: Int, immediate: Boolean) {
        val st = slots[slot]
        val mask = activeMask()
        val prev = st.lastEmitted
        if (st.matches(prev, mask)) {
            st.dirtyAnalog = false
            return
        }
        val maskChanged = prev == null || prev.activeMask != mask
        val releasedToZero = st.releasedFrom(prev)
        val now = clockMs()
        if (immediate || maskChanged || releasedToZero || now - st.lastEmitMs >= coalesceIntervalMs) {
            val snap = st.snapshot(slot, mask)
            st.lastEmitted = snap
            st.lastEmitMs = now
            st.dirtyAnalog = false
            lastReportedActiveMask = mask
            onEmit(snap)
        } else {
            st.dirtyAnalog = true
        }
    }

    companion object {
        const val NO_DEVICE = -1
    }
}

/**
 * Android physical controller manager (Bluetooth & USB-C) + rumble dispatcher.
 */
class GamepadController(
    context: Context,
    private val onSendState: (GamepadState) -> Unit,
    private val onPhysicalCountChanged: (Int) -> Unit = {},
) {
    private val appContext = context.applicationContext
    private val inputManager = appContext.getSystemService(Context.INPUT_SERVICE) as? InputManager
    private val mainHandler = Handler(Looper.getMainLooper())
    private val lock = Any()
    private val pipeline = GamepadPipeline(onEmit = onSendState)
    private var listening = false
    private var flushScheduled = false
    private val flushRunnable = Runnable {
        synchronized(lock) {
            flushScheduled = false
            pipeline.flushPending()
            if (pipeline.hasPendingAnalog()) {
                flushScheduled = true
                mainHandler.postDelayed(flushRunnableRef(), 8L)
            }
        }
    }

    private fun flushRunnableRef(): Runnable = flushRunnable

    private fun scheduleFlushLocked() {
        if (!flushScheduled && pipeline.hasPendingAnalog()) {
            flushScheduled = true
            mainHandler.postDelayed(flushRunnable, 8L)
        }
    }

    private fun cancelFlushLocked() {
        if (flushScheduled) {
            flushScheduled = false
            mainHandler.removeCallbacks(flushRunnable)
        }
    }

    // The first key or motion can register a controller before the hotplug notification.
    private inline fun <T> withDeviceRegistration(block: () -> T): T = synchronized(lock) {
        val wasVirtual = pipeline.isVirtualActive() && pipeline.deviceIdForSlot(0) == GamepadPipeline.NO_DEVICE
        val result = block()
        if (wasVirtual && pipeline.deviceIdForSlot(0) != GamepadPipeline.NO_DEVICE) {
            VirtualGamepadHaptics.stopGameRumble(appContext)
        }
        result
    }

    private val deviceListener = object : InputManager.InputDeviceListener {
        override fun onInputDeviceAdded(deviceId: Int) {
            val dev = InputDevice.getDevice(deviceId) ?: return
            if (!GamepadNormalizer.isGamepadSource(dev.sources)) return
            val count = withDeviceRegistration {
                pipeline.registerDevice(deviceId)
                pipeline.physicalCount()
            }
            onPhysicalCountChanged(count)
        }

        override fun onInputDeviceRemoved(deviceId: Int) {
            val count = synchronized(lock) {
                pipeline.unregisterDevice(deviceId)
                pipeline.physicalCount()
            }
            onPhysicalCountChanged(count)
        }

        override fun onInputDeviceChanged(deviceId: Int) {
            // No-op; next motion/key event refreshes state.
        }
    }

    fun start() {
        if (listening) return
        listening = true
        inputManager?.registerInputDeviceListener(deviceListener, mainHandler)
        scanConnectedDevices()
    }

    fun stop() {
        if (!listening) return
        listening = false
        synchronized(lock) { cancelFlushLocked() }
        runCatching { inputManager?.unregisterInputDeviceListener(deviceListener) }
    }

    fun scanConnectedDevices() {
        val ids = runCatching { InputDevice.getDeviceIds() }.getOrNull() ?: return
        val count = withDeviceRegistration {
            for (id in ids) {
                val dev = InputDevice.getDevice(id) ?: continue
                if (GamepadNormalizer.isGamepadSource(dev.sources)) {
                    pipeline.registerDevice(id)
                }
            }
            pipeline.physicalCount()
        }
        onPhysicalCountChanged(count)
    }

    fun onKeyEvent(event: KeyEvent): Boolean {
        if (!GamepadNormalizer.isGamepadSource(event.source)) return false
        val isDown = when (event.action) {
            KeyEvent.ACTION_DOWN -> {
                if (event.repeatCount > 0) return true
                true
            }
            KeyEvent.ACTION_UP -> false
            else -> return false
        }
        val (consumed, count) = withDeviceRegistration {
            val ok = pipeline.onKey(event.deviceId, event.keyCode, isDown)
            ok to pipeline.physicalCount()
        }
        if (consumed) onPhysicalCountChanged(count)
        return consumed
    }

    fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (!GamepadNormalizer.isGamepadSource(event.source)) return false
        if (event.action != MotionEvent.ACTION_MOVE) return false
        val (consumed, count) = withDeviceRegistration {
            val ok = pipeline.onAxes(
                deviceId = event.deviceId,
                axisX = event.getAxisValue(MotionEvent.AXIS_X),
                axisY = event.getAxisValue(MotionEvent.AXIS_Y),
                axisZ = event.getAxisValue(MotionEvent.AXIS_Z),
                axisRz = event.getAxisValue(MotionEvent.AXIS_RZ),
                axisRx = event.getAxisValue(MotionEvent.AXIS_RX),
                axisRy = event.getAxisValue(MotionEvent.AXIS_RY),
                axisLTrigger = event.getAxisValue(MotionEvent.AXIS_LTRIGGER),
                axisBrake = event.getAxisValue(MotionEvent.AXIS_BRAKE),
                axisRTrigger = event.getAxisValue(MotionEvent.AXIS_RTRIGGER),
                axisGas = event.getAxisValue(MotionEvent.AXIS_GAS),
                axisHatX = event.getAxisValue(MotionEvent.AXIS_HAT_X),
                axisHatY = event.getAxisValue(MotionEvent.AXIS_HAT_Y),
            )
            scheduleFlushLocked()
            ok to pipeline.physicalCount()
        }
        if (consumed) onPhysicalCountChanged(count)
        return consumed
    }

    fun setVirtualActive(active: Boolean) {
        synchronized(lock) {
            pipeline.setVirtualActive(active)
            if (!active) VirtualGamepadHaptics.stopGameRumble(appContext)
        }
    }

    fun updateVirtualState(
        buttons: Int,
        lt: Int,
        rt: Int,
        lx: Int,
        ly: Int,
        rx: Int,
        ry: Int,
    ) {
        synchronized(lock) {
            pipeline.updateVirtualState(buttons, lt, rt, lx, ly, rx, ry)
            scheduleFlushLocked()
        }
    }

    fun disconnectAll() {
        val count = synchronized(lock) {
            cancelFlushLocked()
            pipeline.disconnectAll()
            VirtualGamepadHaptics.stopGameRumble(appContext)
            pipeline.physicalCount()
        }
        onPhysicalCountChanged(count)
    }

    /**
     * Dispatches XInput rumble motors (`0..255`) to the bound physical controller's
     * [InputDevice.getVibratorManager] (API 31+, silent fallback on older APIs), or to the
     * phone's vibrator when the virtual gamepad overlay is active on slot 0.
     */
    fun onRumble(slot: Int, largeMotor: Int, smallMotor: Int) {
        val amp = maxOf(largeMotor, smallMotor).coerceIn(0, 255)
        val deviceId = synchronized(lock) {
            val id = pipeline.deviceIdForSlot(slot)
            // Keep the fallback decision and playback atomic with stop and slot-0 takeover.
            if (id == GamepadPipeline.NO_DEVICE && slot == 0 && pipeline.isVirtualActive()) {
                VirtualGamepadHaptics.playGameRumble(appContext, largeMotor, smallMotor)
            }
            id
        }

        if (deviceId != GamepadPipeline.NO_DEVICE) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                runCatching {
                    val dev = InputDevice.getDevice(deviceId) ?: return
                    val vm = dev.vibratorManager
                    if (amp == 0) {
                        vm.cancel()
                    } else {
                        val effect = VibrationEffect.createOneShot(RUMBLE_DURATION_MS, amp)
                        vm.vibrate(CombinedVibration.createParallel(effect))
                    }
                }
            }
        }
    }

    companion object {
        private const val RUMBLE_DURATION_MS = 180L
    }
}
