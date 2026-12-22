package com.rc.android.ui

import com.rc.android.input.ActiveMotorOwner
import com.rc.android.input.UNIFIED_ONE_SHOT_MS
import com.rc.android.input.VirtualGamepadHaptics
import com.rc.android.input.resolveUnifiedHapticSpec
import com.rc.android.input.useAmplitudeControl
import com.rc.android.model.HapticLevel
import com.rc.android.model.TouchMode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TouchHapticsTest {
    @Test
    fun holdRingRadiusMatchesTouchMode() {
        assertEquals(36, holdRingRadiusDp(TouchMode.Direct))
        assertEquals(24, holdRingRadiusDp(TouchMode.Trackpad))
    }

    @Test
    fun unifiedHapticSpecMatchesExactTiersAndUniversal15msDuration() {
        assertNull(resolveUnifiedHapticSpec(HapticLevel.OFF))

        val light = checkNotNull(resolveUnifiedHapticSpec(HapticLevel.LIGHT))
        val med = checkNotNull(resolveUnifiedHapticSpec(HapticLevel.MEDIUM))
        val strong = checkNotNull(resolveUnifiedHapticSpec(HapticLevel.STRONG))

        assertEquals(0.30f, light.primitiveScale, 0.0001f)
        assertEquals(0.62f, med.primitiveScale, 0.0001f)
        assertEquals(1.00f, strong.primitiveScale, 0.0001f)

        assertEquals(85, light.oneShotAmp)
        assertEquals(170, med.oneShotAmp)
        assertEquals(255, strong.oneShotAmp)

        assertEquals(UNIFIED_ONE_SHOT_MS, light.oneShotMs)
        assertEquals(UNIFIED_ONE_SHOT_MS, med.oneShotMs)
        assertEquals(UNIFIED_ONE_SHOT_MS, strong.oneShotMs)
        assertEquals(15L, UNIFIED_ONE_SHOT_MS)

        assertEquals(10L, light.basicFallbackMs)
        assertEquals(20L, med.basicFallbackMs)
        assertEquals(30L, strong.basicFallbackMs)

        // ColorOS amplitude mapping: amp * 2400 / 255 yields exact 800 / 1600 / 2400 (1:2:3).
        assertEquals(800, light.oneShotAmp * 2400 / 255)
        assertEquals(1600, med.oneShotAmp * 2400 / 255)
        assertEquals(2400, strong.oneShotAmp * 2400 / 255)
    }

    @Test
    fun useAmplitudeControlHonorsCapabilityAndOplusOverride() {
        assertTrue(useAmplitudeControl(hasAmplitudeControl = true, manufacturer = "Google", brand = "google"))
        assertTrue(useAmplitudeControl(hasAmplitudeControl = false, manufacturer = "OPPO", brand = "OPPO"))
        assertTrue(useAmplitudeControl(hasAmplitudeControl = false, manufacturer = "OnePlus", brand = "OnePlus"))
        assertTrue(useAmplitudeControl(hasAmplitudeControl = false, manufacturer = "realme", brand = "realme"))
        assertTrue(useAmplitudeControl(hasAmplitudeControl = false, manufacturer = "other", brand = "OPPO"))
        assertFalse(useAmplitudeControl(hasAmplitudeControl = false, manufacturer = "Google", brand = "google"))
        assertFalse(useAmplitudeControl(hasAmplitudeControl = false, manufacturer = "samsung", brand = "samsung"))
        assertFalse(useAmplitudeControl(hasAmplitudeControl = false, manufacturer = "", brand = ""))
    }

    private fun dispatch(
        sdk: Int,
        preview: Boolean = false,
        supportsClick: Boolean = false,
        enabled: Boolean = true,
        level: HapticLevel = HapticLevel.STRONG,
    ): List<String> {
        val events = mutableListOf<String>()
        VirtualGamepadHaptics.play(
            level, preview, sdk,
            enabledMotor = { if (enabled) events else null },
            cancel = { add("cancel") },
            supportsClick = {
                add("probe")
                supportsClick
            },
            click = { scale -> add("click:$scale") },
            oneShot = { spec ->
                assertFalse(VirtualGamepadHaptics.isRumbleActive())
                add("pulse:${spec.oneShotMs}:${spec.oneShotAmp}")
                spec.oneShotMs
            },
        )
        return events
    }

    @Test
    fun touchDispatchHonorsOptOutAndUsesExactlyOneSupportedEffect() {
        val prevClock = VirtualGamepadHaptics.clockMs
        try {
            VirtualGamepadHaptics.clockMs = { 1000L }
            VirtualGamepadHaptics.resetArbitrationForTest()
            assertTrue(dispatch(31, level = HapticLevel.OFF).isEmpty())
            assertTrue(dispatch(31, enabled = false).isEmpty())
            for (sdk in 29..30) {
                assertEquals(listOf("pulse:15:255"), dispatch(sdk, supportsClick = true))
            }
            for (sdk in 31..35) {
                assertEquals(listOf("probe", "click:1.0"), dispatch(sdk, supportsClick = true))
                assertEquals(listOf("probe", "pulse:15:255"), dispatch(sdk))
            }
        } finally {
            VirtualGamepadHaptics.resetArbitrationForTest()
            VirtualGamepadHaptics.clockMs = prevClock
        }
    }

    @Test
    fun onlyEnabledPreviewInterruptsRumbleAndReleasesTouchBeforeOldDeadline() {
        val prevClock = VirtualGamepadHaptics.clockMs
        try {
            var now = 1000L
            VirtualGamepadHaptics.clockMs = { now }
            VirtualGamepadHaptics.resetArbitrationForTest()
            synchronized(VirtualGamepadHaptics) {
                VirtualGamepadHaptics.noteMotorStartLocked(ActiveMotorOwner.RUMBLE, now, 180L)
            }
            now += 10
            assertTrue(dispatch(31, supportsClick = true).isEmpty())
            assertTrue(dispatch(29, preview = true, enabled = false).isEmpty())
            assertTrue(dispatch(29, preview = true, level = HapticLevel.OFF).isEmpty())
            assertTrue(VirtualGamepadHaptics.isRumbleActive())

            assertEquals(listOf("cancel", "pulse:15:255"), dispatch(29, preview = true))
            assertFalse(VirtualGamepadHaptics.isRumbleActive())
            synchronized(VirtualGamepadHaptics) {
                assertFalse(VirtualGamepadHaptics.shouldCancelForRumbleStopLocked(now + 5))
            }
            now += 50
            assertEquals(listOf("pulse:15:255"), dispatch(30))
            assertEquals(listOf("probe", "click:1.0"), dispatch(31, preview = true, supportsClick = true))
        } finally {
            VirtualGamepadHaptics.resetArbitrationForTest()
            VirtualGamepadHaptics.clockMs = prevClock
        }
    }

    @Test
    fun motorArbitrationProtectsPreviewAndCancelsActiveRumbleOnly() {
        val prevClock = VirtualGamepadHaptics.clockMs
        try {
            var now = 1000L
            VirtualGamepadHaptics.clockMs = { now }
            VirtualGamepadHaptics.resetArbitrationForTest()

            synchronized(VirtualGamepadHaptics) {
                assertFalse(VirtualGamepadHaptics.shouldCancelForRumbleStopLocked(now))

                // RUMBLE -> PREVIEW -> 0/0 stop must NOT cancel the preview.
                VirtualGamepadHaptics.noteMotorStartLocked(ActiveMotorOwner.RUMBLE, now, 180L)
                assertTrue(VirtualGamepadHaptics.isRumbleActive())
                var cancellations = 0
                VirtualGamepadHaptics.interruptRumbleForPreviewLocked { cancellations++ }
                assertEquals(1, cancellations)
                assertFalse(VirtualGamepadHaptics.isRumbleActive())
                VirtualGamepadHaptics.noteMotorStartLocked(ActiveMotorOwner.PREVIEW, now + 10L, 85L)
                VirtualGamepadHaptics.interruptRumbleForPreviewLocked { error("must not cancel a preview") }
                assertFalse(VirtualGamepadHaptics.shouldCancelForRumbleStopLocked(now + 20L))
                VirtualGamepadHaptics.clearRumbleStateLocked()
                assertFalse(VirtualGamepadHaptics.isRumbleActive())
                assertFalse(VirtualGamepadHaptics.shouldCancelForRumbleStopLocked(now + 20L))

                // Touch key owns the motor -> rumble 0/0 must NOT cancel it.
                VirtualGamepadHaptics.noteMotorStartLocked(ActiveMotorOwner.TOUCH_KEY, now, 20L)
                assertFalse(VirtualGamepadHaptics.shouldCancelForRumbleStopLocked(now + 5L))

                // RUMBLE -> 0/0 stop MUST cancel active rumble while active, not after expiry.
                VirtualGamepadHaptics.noteMotorStartLocked(ActiveMotorOwner.RUMBLE, now, 180L)
                assertTrue(VirtualGamepadHaptics.isRumbleActive())
                assertTrue(VirtualGamepadHaptics.shouldCancelForRumbleStopLocked(now + 50L))
                assertFalse(VirtualGamepadHaptics.shouldCancelForRumbleStopLocked(now + 180L))

                VirtualGamepadHaptics.clearRumbleStateLocked()
                assertFalse(VirtualGamepadHaptics.isRumbleActive())
                assertFalse(VirtualGamepadHaptics.shouldCancelForRumbleStopLocked(now + 50L))
            }
        } finally {
            VirtualGamepadHaptics.resetArbitrationForTest()
            VirtualGamepadHaptics.clockMs = prevClock
        }
    }
}
