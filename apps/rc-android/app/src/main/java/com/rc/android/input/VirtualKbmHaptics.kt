package com.rc.android.input

import android.content.Context
import com.rc.android.model.HapticLevel

enum class KbmHapticCue {
    KEY_CLICK,
    TRIGGER_HEAVY,
    WHEEL_OPEN,
    WHEEL_TICK,
    STICK_EDGE,
    TURBO_PULSE,
    LOOK_TOUCH,
}

fun KbmControlHaptic.toHapticLevel(): HapticLevel = when (this) {
    KbmControlHaptic.OFF -> HapticLevel.OFF
    KbmControlHaptic.LIGHT -> HapticLevel.LIGHT
    KbmControlHaptic.MEDIUM -> HapticLevel.MEDIUM
    KbmControlHaptic.STRONG -> HapticLevel.STRONG
}

class VirtualKbmHapticsPlayer(
    context: Context,
) {
    private val appContext = context.applicationContext

    fun play(level: KbmControlHaptic, @Suppress("UNUSED_PARAMETER") cue: KbmHapticCue) {
        VirtualGamepadHaptics.play(appContext, level.toHapticLevel(), preview = false)
    }

    fun play(level: HapticLevel) {
        VirtualGamepadHaptics.play(appContext, level, preview = false)
    }

    fun playPreview(
        level: KbmControlHaptic,
        @Suppress("UNUSED_PARAMETER") cue: KbmHapticCue = KbmHapticCue.KEY_CLICK,
    ) {
        VirtualGamepadHaptics.play(appContext, level.toHapticLevel(), preview = true)
    }
}
