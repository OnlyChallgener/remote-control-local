package com.rc.android.ui

import android.content.Context
import androidx.compose.runtime.compositionLocalOf
import com.rc.android.input.VirtualGamepadHaptics
import com.rc.android.model.FeedbackPrefs
import com.rc.android.model.HapticLevel
import com.rc.android.model.TouchMode

val LocalFeedbackPrefs = compositionLocalOf { FeedbackPrefs() }

internal fun holdRingRadiusDp(mode: TouchMode): Int = if (mode == TouchMode.Direct) 36 else 24

internal fun playTouchHaptic(
    context: Context,
    level: HapticLevel = HapticLevel.MEDIUM,
    preview: Boolean = false,
) {
    VirtualGamepadHaptics.play(context, level, preview)
}

internal fun previewTouchHaptic(context: Context, level: HapticLevel) {
    VirtualGamepadHaptics.play(context, level, preview = true)
}
