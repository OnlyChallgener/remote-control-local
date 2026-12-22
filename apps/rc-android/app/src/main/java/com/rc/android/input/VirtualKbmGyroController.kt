package com.rc.android.input

import android.content.Context
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.view.Surface
import kotlin.math.hypot

data class GyroDeltaResult(
    val dx: Int,
    val dy: Int,
    val newRemX: Float,
    val newRemY: Float,
)

object VirtualKbmGyroMath {
    const val DEFAULT_DEADZONE_RAD_PER_SEC = 0.015f
    const val MAX_DT_SEC = 0.05f
    const val BASE_COUNTS_PER_RAD = 420f

    fun mapAngularVelocityToMouseDelta(
        gx: Float,
        gy: Float,
        gz: Float,
        dtSec: Float,
        displayRotation: Int,
        sensitivity: Float,
        deadzoneRadPerSec: Float = DEFAULT_DEADZONE_RAD_PER_SEC,
        remX: Float = 0f,
        remY: Float = 0f,
    ): GyroDeltaResult = mapDelta(gx, gy, gz, dtSec, displayRotation, sensitivity, deadzoneRadPerSec, remX, remY, ::GyroDeltaResult)

    internal inline fun <T> mapDelta(
        gx: Float, gy: Float, gz: Float, dtSec: Float, displayRotation: Int, sensitivity: Float,
        deadzoneRadPerSec: Float = DEFAULT_DEADZONE_RAD_PER_SEC,
        remX: Float, remY: Float, result: (Int, Int, Float, Float) -> T,
    ): T {
        val safeRemX = if (remX.isFinite()) remX else 0f
        val safeRemY = if (remY.isFinite()) remY else 0f
        if (!gx.isFinite() || !gy.isFinite() || !gz.isFinite() ||
            !dtSec.isFinite() || !sensitivity.isFinite() || dtSec <= 0f
        ) {
            return result(0, 0, safeRemX, safeRemY)
        }
        val dt = dtSec.coerceAtMost(MAX_DT_SEC)
        val sens = sensitivity.coerceIn(KBM_MIN_GYRO_SENSITIVITY, KBM_MAX_GYRO_SENSITIVITY)
        val deadzone = if (deadzoneRadPerSec.isFinite()) {
            deadzoneRadPerSec.coerceAtLeast(0f)
        } else {
            DEFAULT_DEADZONE_RAD_PER_SEC
        }

        val yawRate: Float
        val pitchRate: Float
        when (displayRotation) {
            Surface.ROTATION_90 -> {
                yawRate = -gx
                pitchRate = gy
            }
            Surface.ROTATION_180 -> {
                yawRate = gy
                pitchRate = gx
            }
            Surface.ROTATION_270 -> {
                yawRate = gx
                pitchRate = -gy
            }
            else -> {
                yawRate = -gy
                pitchRate = -gx
            }
        }

        if (hypot(yawRate, pitchRate) < deadzone) {
            return result(0, 0, safeRemX, safeRemY)
        }

        val scale = dt * BASE_COUNTS_PER_RAD * sens
        val totalX = safeRemX + yawRate * scale
        val totalY = safeRemY + pitchRate * scale
        val dx = totalX.toInt()
        val dy = totalY.toInt()
        return result(dx, dy, totalX - dx, totalY - dy)
    }
}

class VirtualKbmGyroController(
    context: Context,
    private val onMouseDelta: (Int, Int) -> Unit,
) {
    private val sensorManager = context.applicationContext.getSystemService(Context.SENSOR_SERVICE) as? SensorManager
    private val gyroSensor: Sensor? = sensorManager?.getDefaultSensor(Sensor.TYPE_GYROSCOPE)

    val hasGyroscope: Boolean = gyroSensor != null

    private var started = false
    private var registered = false
    private var active = false
    private var sensitivity = KBM_DEFAULT_GYRO_SENSITIVITY
    private var displayRotation = Surface.ROTATION_0
    private var lastTimestampNs = 0L
    private var remX = 0f
    private var remY = 0f

    private val listener = object : SensorEventListener {
        override fun onSensorChanged(event: SensorEvent) {
            if (!started || !active || event.values.size < 3) return
            val ts = event.timestamp
            val prev = lastTimestampNs
            lastTimestampNs = ts
            if (prev == 0L || ts <= prev) return
            val dtSec = (ts - prev) * 1e-9f
            VirtualKbmGyroMath.mapDelta<Unit>(
                gx = event.values[0],
                gy = event.values[1],
                gz = event.values[2],
                dtSec = dtSec,
                displayRotation = displayRotation,
                sensitivity = sensitivity,
                remX = remX,
                remY = remY,
            ) { dx, dy, nextRemX, nextRemY ->
                remX = nextRemX
                remY = nextRemY
                if (dx != 0 || dy != 0) onMouseDelta(dx, dy)
            }
        }

        override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) = Unit
    }

    fun start() {
        if (started) return
        started = true
        resetAccumulator()
        syncRegistration()
    }

    fun stop() {
        if (!started && !registered) return
        started = false
        resetAccumulator()
        syncRegistration()
    }

    fun updateConfig(active: Boolean, sensitivity: Float, displayRotation: Int) {
        val activeChanged = this.active != active
        val rotationChanged = this.displayRotation != displayRotation
        this.active = active
        this.sensitivity = (if (sensitivity.isFinite()) sensitivity else KBM_DEFAULT_GYRO_SENSITIVITY)
            .coerceIn(KBM_MIN_GYRO_SENSITIVITY, KBM_MAX_GYRO_SENSITIVITY)
        this.displayRotation = displayRotation
        if (activeChanged || rotationChanged) {
            resetAccumulator()
        }
        if (activeChanged) {
            syncRegistration()
        }
    }

    private fun resetAccumulator() {
        lastTimestampNs = 0L
        remX = 0f
        remY = 0f
    }

    private fun syncRegistration() {
        val manager = sensorManager ?: return
        val sensor = gyroSensor ?: return
        val shouldRegister = started && active
        if (shouldRegister == registered) return
        if (shouldRegister) {
            registered = manager.registerListener(listener, sensor, SensorManager.SENSOR_DELAY_GAME)
        } else {
            manager.unregisterListener(listener)
            registered = false
        }
    }
}
