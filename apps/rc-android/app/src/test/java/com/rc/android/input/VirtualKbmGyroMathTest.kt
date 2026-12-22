package com.rc.android.input

import android.view.Surface
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class VirtualKbmGyroMathTest {

    @Test
    fun deadzoneSuppressesSmallNoiseAndPreservesRemainders() {
        val r = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            gx = 0.01f,
            gy = -0.01f,
            gz = 5.0f,
            dtSec = 0.016f,
            displayRotation = Surface.ROTATION_0,
            sensitivity = 1.0f,
            deadzoneRadPerSec = 0.015f,
            remX = 0.4f,
            remY = -0.3f,
        )
        assertEquals(0, r.dx)
        assertEquals(0, r.dy)
        assertEquals(0.4f, r.newRemX, 1e-6f)
        assertEquals(-0.3f, r.newRemY, 1e-6f)
    }

    @Test
    fun radialDeadzoneKeepsDiagonalsAndTheThreshold() {
        // Both axes are below 0.015 rad/s individually, but the vector length is above it.
        val diagonal = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            0.012f, -0.012f, 0f, 0.05f, Surface.ROTATION_0, 1f,
        )
        assertEquals(0, diagonal.dx)
        assertEquals(0, diagonal.dy)
        assertEquals(0.252f, diagonal.newRemX, 1e-6f)
        assertEquals(-0.252f, diagonal.newRemY, 1e-6f)

        val boundary = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            0f, -0.015f, 0f, 0.05f, Surface.ROTATION_0, 1f,
        )
        assertEquals(0.315f, boundary.newRemX, 1e-6f)
    }

    @Test
    fun subPixelAccumulationCarriesAcrossFrames() {
        // yawRate = -gy = 0.05 rad/s, dt = 0.01s, sens = 1.0 -> 0.05 * 0.01 * 420 = 0.21 counts/frame
        var remX = 0f
        var remY = 0f
        var totalDx = 0
        var totalDy = 0
        repeat(10) {
            val r = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
                gx = 0.05f, // pitchRate = -0.05 -> negative dy
                gy = -0.05f, // yawRate = +0.05 -> positive dx
                gz = 0f,
                dtSec = 0.01f,
                displayRotation = Surface.ROTATION_0,
                sensitivity = 1.0f,
                remX = remX,
                remY = remY,
            )
            totalDx += r.dx
            totalDy += r.dy
            remX = r.newRemX
            remY = r.newRemY
        }
        // 10 * 0.21 = 2.1 counts -> totalDx == 2, remX ~= 0.1
        assertEquals(2, totalDx)
        assertEquals(-2, totalDy)
        assertEquals(0.1f, remX, 1e-4f)
        assertEquals(-0.1f, remY, 1e-4f)
    }

    @Test
    fun sensitivityScalesLinearlyAndClampsToRange() {
        val base = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            gx = 0f, gy = -1.0f, gz = 0f,
            dtSec = 0.01f, displayRotation = Surface.ROTATION_0, sensitivity = 1.0f,
        )
        val doubled = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            gx = 0f, gy = -1.0f, gz = 0f,
            dtSec = 0.01f, displayRotation = Surface.ROTATION_0, sensitivity = 2.0f,
        )
        val clampedHigh = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            gx = 0f, gy = -1.0f, gz = 0f,
            dtSec = 0.01f, displayRotation = Surface.ROTATION_0, sensitivity = 99.0f,
        )
        val maxSens = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            gx = 0f, gy = -1.0f, gz = 0f,
            dtSec = 0.01f, displayRotation = Surface.ROTATION_0, sensitivity = KBM_MAX_GYRO_SENSITIVITY,
        )
        val clampedLow = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            gx = 0f, gy = -1.0f, gz = 0f,
            dtSec = 0.01f, displayRotation = Surface.ROTATION_0, sensitivity = -5.0f,
        )
        val minSens = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            gx = 0f, gy = -1.0f, gz = 0f,
            dtSec = 0.01f, displayRotation = Surface.ROTATION_0, sensitivity = KBM_MIN_GYRO_SENSITIVITY,
        )

        assertEquals(4, base.dx) // 4.2 -> 4
        assertEquals(8, doubled.dx) // 8.4 -> 8
        assertEquals(maxSens, clampedHigh)
        assertEquals(minSens, clampedLow)
    }

    @Test
    fun dtClampsToMaxDtSecPreventingPostPauseSpikes() {
        val atCap = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            gx = 0f, gy = -1.0f, gz = 0f,
            dtSec = VirtualKbmGyroMath.MAX_DT_SEC,
            displayRotation = Surface.ROTATION_0,
            sensitivity = 1.0f,
        )
        val hugeGap = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            gx = 0f, gy = -1.0f, gz = 0f,
            dtSec = 10.0f,
            displayRotation = Surface.ROTATION_0,
            sensitivity = 1.0f,
        )
        assertEquals(atCap, hugeGap)
        assertEquals(21, hugeGap.dx) // 1.0 * 0.05 * 420 = 21
    }

    @Test
    fun allFourSurfaceRotationsAndUnknownFallbackMapAxesCorrectly() {
        val dt = 0.01f
        val sens = 1.0f

        // ROTATION_0: yaw = -gy, pitch = -gx
        val r0Yaw = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(0f, -1f, 0f, dt, Surface.ROTATION_0, sens)
        val r0Pitch = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(1f, 0f, 0f, dt, Surface.ROTATION_0, sens)
        assertTrue(r0Yaw.dx > 0 && r0Yaw.dy == 0)
        assertTrue(r0Pitch.dx == 0 && r0Pitch.dy < 0)

        // ROTATION_90: yaw = -gx, pitch = +gy
        val r90Yaw = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(-1f, 0f, 0f, dt, Surface.ROTATION_90, sens)
        val r90Pitch = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(0f, -1f, 0f, dt, Surface.ROTATION_90, sens)
        assertTrue(r90Yaw.dx > 0 && r90Yaw.dy == 0)
        assertTrue(r90Pitch.dx == 0 && r90Pitch.dy < 0)

        // ROTATION_180: yaw = +gy, pitch = +gx
        val r180Yaw = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(0f, 1f, 0f, dt, Surface.ROTATION_180, sens)
        val r180Pitch = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(-1f, 0f, 0f, dt, Surface.ROTATION_180, sens)
        assertTrue(r180Yaw.dx > 0 && r180Yaw.dy == 0)
        assertTrue(r180Pitch.dx == 0 && r180Pitch.dy < 0)

        // ROTATION_270: yaw = +gx, pitch = -gy
        val r270Yaw = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(1f, 0f, 0f, dt, Surface.ROTATION_270, sens)
        val r270Pitch = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(0f, 1f, 0f, dt, Surface.ROTATION_270, sens)
        assertTrue(r270Yaw.dx > 0 && r270Yaw.dy == 0)
        assertTrue(r270Pitch.dx == 0 && r270Pitch.dy < 0)

        // Unknown rotation falls back to ROTATION_0
        val unknown = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(0f, -1f, 0f, dt, 99, sens)
        assertEquals(r0Yaw, unknown)

        // Asymmetric axes and a scale of exactly 21 counts per rad/s check swaps,
        // signs, truncation toward zero and the signed fraction carried to the next frame.
        fun rotated(rotation: Int) = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            1.25f, -2.5f, 0f, 0.05f, rotation, 1f,
        )
        assertEquals(GyroDeltaResult(52, -26, 0.5f, -0.25f), rotated(Surface.ROTATION_0))
        assertEquals(GyroDeltaResult(-26, -52, -0.25f, -0.5f), rotated(Surface.ROTATION_90))
        assertEquals(GyroDeltaResult(-52, 26, -0.5f, 0.25f), rotated(Surface.ROTATION_180))
        assertEquals(GyroDeltaResult(26, 52, 0.25f, 0.5f), rotated(Surface.ROTATION_270))
    }

    @Test
    fun nonFiniteAndNonPositiveDtReturnZeroSafely() {
        val nanRes = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            Float.NaN, -1f, 0f, 0.01f, Surface.ROTATION_0, 1.0f, remX = 0.25f, remY = -0.25f,
        )
        assertEquals(GyroDeltaResult(0, 0, 0.25f, -0.25f), nanRes)

        val zeroDt = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            0f, -1f, 0f, 0f, Surface.ROTATION_0, 1.0f, remX = 0.5f, remY = 0.5f,
        )
        assertEquals(GyroDeltaResult(0, 0, 0.5f, 0.5f), zeroDt)

        val negDt = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            0f, -1f, 0f, -0.01f, Surface.ROTATION_0, 1.0f, remX = Float.NaN, remY = Float.POSITIVE_INFINITY,
        )
        assertEquals(GyroDeltaResult(0, 0, 0f, 0f), negDt)
    }

    @Test
    fun nonFiniteInputsCannotPoisonAccumulation() {
        fun sample(
            gx: Float = 1f, gy: Float = -1f, gz: Float = 0f, dt: Float = 0.05f, sensitivity: Float = 1f,
        ) = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
            gx, gy, gz, dt, Surface.ROTATION_0, sensitivity, remX = 0.25f, remY = -0.5f,
        )
        val skipped = GyroDeltaResult(0, 0, 0.25f, -0.5f)
        for (invalid in listOf(Float.NaN, Float.POSITIVE_INFINITY, Float.NEGATIVE_INFINITY)) {
            assertEquals(skipped, sample(gx = invalid))
            assertEquals(skipped, sample(gy = invalid))
            assertEquals(skipped, sample(gz = invalid))
            assertEquals(skipped, sample(dt = invalid))
            assertEquals(skipped, sample(sensitivity = invalid))

            val noise = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
                0.01f, 0.01f, 0f, 0.05f, Surface.ROTATION_0, 1f, deadzoneRadPerSec = invalid,
            )
            assertEquals(GyroDeltaResult(0, 0, 0f, 0f), noise)
            val recovered = VirtualKbmGyroMath.mapAngularVelocityToMouseDelta(
                1f, -1f, 0f, 0.05f, Surface.ROTATION_0, 1f, remX = invalid, remY = invalid,
            )
            assertEquals(GyroDeltaResult(21, -21, 0f, 0f), recovered)
        }
    }
}
