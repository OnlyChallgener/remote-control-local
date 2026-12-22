package com.rc.android.input

import android.view.InputDevice
import android.view.KeyEvent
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
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class GamepadControllerTest {

    @Test
    fun buttonBitmaskMappingCoversAllXInputButtons() {
        val expected = mapOf(
            KeyEvent.KEYCODE_DPAD_UP to GP_DPAD_UP,
            KeyEvent.KEYCODE_DPAD_DOWN to GP_DPAD_DOWN,
            KeyEvent.KEYCODE_DPAD_LEFT to GP_DPAD_LEFT,
            KeyEvent.KEYCODE_DPAD_RIGHT to GP_DPAD_RIGHT,
            KeyEvent.KEYCODE_BUTTON_START to GP_START,
            KeyEvent.KEYCODE_BUTTON_SELECT to GP_BACK,
            KeyEvent.KEYCODE_BUTTON_THUMBL to GP_LTHUMB,
            KeyEvent.KEYCODE_BUTTON_THUMBR to GP_RTHUMB,
            KeyEvent.KEYCODE_BUTTON_L1 to GP_LB,
            KeyEvent.KEYCODE_BUTTON_R1 to GP_RB,
            KeyEvent.KEYCODE_BUTTON_MODE to GP_GUIDE,
            KeyEvent.KEYCODE_BUTTON_A to GP_A,
            KeyEvent.KEYCODE_BUTTON_B to GP_B,
            KeyEvent.KEYCODE_BUTTON_X to GP_X,
            KeyEvent.KEYCODE_BUTTON_Y to GP_Y,
        )
        for ((keyCode, bit) in expected) {
            assertEquals("keyCode=$keyCode", bit, GamepadNormalizer.mapKeyCodeToButtonBit(keyCode))
        }
        assertEquals(0, GamepadNormalizer.mapKeyCodeToButtonBit(KeyEvent.KEYCODE_SPACE))
    }

    @Test
    fun triggerDualAxisFallbackTakesMaxAndClamps() {
        assertEquals(0, GamepadNormalizer.normalizeTrigger(0f, 0f))
        assertEquals(255, GamepadNormalizer.normalizeTrigger(1f, 0f))
        assertEquals(255, GamepadNormalizer.normalizeTrigger(0f, 1f))
        assertEquals(128, GamepadNormalizer.normalizeTrigger(0.2f, 0.5f))
        assertEquals(204, GamepadNormalizer.normalizeTrigger(0.8f, 0.3f))
        assertEquals(0, GamepadNormalizer.normalizeTrigger(-0.5f, -0.1f))
        assertEquals(255, GamepadNormalizer.normalizeTrigger(1.4f, 0.9f))
    }

    @Test
    fun stickDeadzoneAndYAxisInversion() {
        // Inside ±5% deadzone -> 0
        assertEquals(0, GamepadNormalizer.normalizeStickAxis(0f, invert = false))
        assertEquals(0, GamepadNormalizer.normalizeStickAxis(0.049f, invert = false))
        assertEquals(0, GamepadNormalizer.normalizeStickAxis(-0.049f, invert = true))

        // Full deflection X (no inversion)
        assertEquals(32767, GamepadNormalizer.normalizeStickAxis(1f, invert = false))
        assertEquals(-32767, GamepadNormalizer.normalizeStickAxis(-1f, invert = false))

        // Full deflection Y (Android Y-down -> XInput Y-up)
        assertEquals(32767, GamepadNormalizer.normalizeStickAxis(-1f, invert = true))
        assertEquals(-32767, GamepadNormalizer.normalizeStickAxis(1f, invert = true))

        // Mid-range value preserves direction after inversion
        val upMid = GamepadNormalizer.normalizeStickAxis(-0.525f, invert = true)
        assertTrue("Expected positive Y-up, got $upMid", upMid in 16000..16800)
        val downMid = GamepadNormalizer.normalizeStickAxis(0.525f, invert = true)
        assertTrue("Expected negative Y-down, got $downMid", downMid in -16800..-16000)
    }

    @Test
    fun hatSwitchMapsToDpadBits() {
        assertEquals(0, GamepadNormalizer.hatToDpadMask(0f, 0f))
        assertEquals(GP_DPAD_LEFT or GP_DPAD_UP, GamepadNormalizer.hatToDpadMask(-1f, -1f))
        assertEquals(GP_DPAD_RIGHT or GP_DPAD_DOWN, GamepadNormalizer.hatToDpadMask(1f, 1f))
        assertEquals(0, GamepadNormalizer.hatToDpadMask(0.25f, -0.25f))
    }

    @Test
    fun sourceDetectionMatchesGamepadAndJoystick() {
        assertTrue(GamepadNormalizer.isGamepadSource(InputDevice.SOURCE_GAMEPAD))
        assertTrue(GamepadNormalizer.isGamepadSource(InputDevice.SOURCE_JOYSTICK))
        assertTrue(GamepadNormalizer.isGamepadSource(InputDevice.SOURCE_GAMEPAD or InputDevice.SOURCE_KEYBOARD))
        assertFalse(GamepadNormalizer.isGamepadSource(InputDevice.SOURCE_KEYBOARD))
        assertFalse(GamepadNormalizer.isGamepadSource(InputDevice.SOURCE_MOUSE))
    }

    @Test
    fun pipelineCoalesces125HzAnalogAndEmitsButtonsImmediately() {
        var nowMs = 100L
        val emitted = mutableListOf<GamepadState>()
        val pipeline = GamepadPipeline(
            clockMs = { nowMs },
            coalesceIntervalMs = 8L,
            onEmit = { emitted.add(it) },
        )

        // First analog move emits immediately
        assertTrue(pipeline.onAxes(deviceId = 7, axisX = 0.5f, axisY = -1f, axisZ = 0f, axisRz = 0f, axisBrake = 0.5f, axisGas = 1f))
        assertEquals(1, emitted.size)
        assertEquals(0, emitted[0].slot)
        assertEquals(1, emitted[0].activeMask)
        assertEquals(32767, emitted[0].ly)
        assertEquals(128, emitted[0].lt)
        assertEquals(255, emitted[0].rt)

        // Duplicate state is suppressed
        nowMs += 10L
        pipeline.onAxes(deviceId = 7, axisX = 0.5f, axisY = -1f, axisZ = 0f, axisRz = 0f, axisBrake = 0.5f, axisGas = 1f)
        assertEquals(1, emitted.size)

        // Rapid analog change within 8ms is coalesced until interval elapses
        nowMs = 103L
        pipeline.onAxes(deviceId = 7, axisX = 1f, axisY = -0.8f, axisZ = 0f, axisRz = 0f, axisBrake = 0.5f, axisGas = 1f)
        assertEquals(1, emitted.size)

        // Button press bypasses analog coalescing and emits immediately with latest axes
        assertTrue(pipeline.onKey(deviceId = 7, keyCode = KeyEvent.KEYCODE_BUTTON_A, isDown = true))
        assertEquals(2, emitted.size)
        assertEquals(GP_A, emitted[1].buttons)
        assertEquals(32767, emitted[1].lx)

        // Another rapid analog move within 8ms, then flush after 8ms
        nowMs = 106L
        pipeline.onAxes(deviceId = 7, axisX = -1f, axisY = -0.8f, axisZ = 0f, axisRz = 0f, axisBrake = 0.5f, axisGas = 1f)
        assertEquals(2, emitted.size)
        nowMs = 112L
        pipeline.flushPending()
        assertEquals(3, emitted.size)
        assertEquals(-32767, emitted[2].lx)
    }

    @Test
    fun virtualGamepadAndDisconnectEmitActiveMaskZero() {
        var nowMs = 50L
        val emitted = mutableListOf<GamepadState>()
        val pipeline = GamepadPipeline(
            clockMs = { nowMs },
            onEmit = { emitted.add(it) },
        )

        pipeline.setVirtualActive(true)
        assertEquals(1, emitted.size)
        assertEquals(0, emitted[0].slot)
        assertEquals(1, emitted[0].activeMask)

        nowMs += 10L
        pipeline.updateVirtualState(buttons = GP_X or GP_LB, lt = 255, rt = 0, lx = 16000, ly = 32767, rx = 0, ry = 0)
        assertEquals(2, emitted.size)
        assertEquals(GP_X or GP_LB, emitted[1].buttons)
        assertEquals(255, emitted[1].lt)
        assertEquals(1, emitted[1].activeMask)

        // Toggling virtual gamepad off sends activeMask = 0
        pipeline.setVirtualActive(false)
        assertEquals(3, emitted.size)
        assertEquals(0, emitted[2].activeMask)

        // Physical controller disconnectAll sends activeMask = 0
        pipeline.onKey(deviceId = 42, keyCode = KeyEvent.KEYCODE_BUTTON_B, isDown = true)
        assertEquals(1, emitted.last().activeMask)
        pipeline.disconnectAll()
        assertEquals(0, emitted.last().activeMask)
    }

    @Test
    fun virtualStickReturningToSentValueDiscardsPendingMove() {
        var now = 100L
        val sent = mutableListOf<GamepadState>()
        val p = GamepadPipeline(clockMs = { now }, onEmit = { sent.add(it) })
        p.setVirtualActive(true)
        fun move(x: Int) = p.updateVirtualState(0, 0, 0, x, 0, 0, 0)
        move(1000)
        val count = sent.size
        now++
        move(2000)
        assertTrue(p.hasPendingAnalog())
        now++
        move(1000)
        assertFalse(p.hasPendingAnalog())
        now += 8L
        p.flushPending()
        assertEquals(count, sent.size)
        assertEquals(1000, sent.last().lx)
    }

    @Test
    fun pendingVirtualMoveUsesNewPhysicalMaskAndStopsRearming() {
        var now = 100L
        val sent = mutableListOf<GamepadState>()
        val p = GamepadPipeline(clockMs = { now }, onEmit = { sent.add(it) })
        p.setVirtualActive(true)
        p.registerDevice(10) // Shares bit 0 with the virtual controller.
        fun move(x: Int) = p.updateVirtualState(0, 0, 0, x, 0, 0, 0)
        move(1000)
        for (mask in listOf(3, 1)) {
            val x = if (mask == 3) 2000 else 3000
            now++
            move(x)
            assertTrue(p.hasPendingAnalog())
            if (mask == 3) assertEquals(1, p.registerDevice(11)) else assertTrue(p.unregisterDevice(11))
            val count = sent.size
            now += 6L
            p.flushPending()
            assertEquals(count, sent.size) // Still inside the original eight-millisecond interval.
            now++
            p.flushPending()
            assertEquals(count + 1, sent.size)
            assertEquals(0, sent.last().slot)
            assertEquals(mask, sent.last().activeMask)
            assertEquals(x, sent.last().lx)
            assertFalse(p.hasPendingAnalog())
            now += 8L
            p.flushPending()
            assertEquals(count + 1, sent.size)
            // Establish a new last-send timestamp for the next coalesced move.
            move(x + 1)
        }
    }

    @Test
    fun stickReleaseWithinCoalesceWindowEmitsZeroImmediately() {
        var nowMs = 100L
        val emitted = mutableListOf<GamepadState>()
        val pipeline = GamepadPipeline(
            clockMs = { nowMs },
            coalesceIntervalMs = 8L,
            onEmit = { emitted.add(it) },
        )

        pipeline.setVirtualActive(true)
        emitted.clear()

        // Flick left stick, then release 1ms later (well inside 8ms coalesce window)
        nowMs = 110L
        pipeline.updateVirtualState(0, 0, 0, -28000, 14000, 0, 0)
        assertEquals(1, emitted.size)
        assertEquals(-28000, emitted.last().lx)

        nowMs = 111L
        pipeline.updateVirtualState(0, 0, 0, 0, 0, 0, 0)
        assertEquals(2, emitted.size)
        assertEquals(0, emitted.last().lx)
        assertEquals(0, emitted.last().ly)

        // Same for right stick
        nowMs = 120L
        pipeline.updateVirtualState(0, 0, 0, 0, 0, 25000, -18000)
        assertEquals(3, emitted.size)
        nowMs = 121L
        pipeline.updateVirtualState(0, 0, 0, 0, 0, 0, 0)
        assertEquals(4, emitted.size)
        assertEquals(0, emitted.last().rx)
        assertEquals(0, emitted.last().ry)
    }
}
