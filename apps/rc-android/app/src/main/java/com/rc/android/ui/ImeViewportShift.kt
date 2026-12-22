package com.rc.android.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect

/** Vertical displacement in video-container coordinates. A floating bar only occludes its own rectangle. */
internal fun imeViewportShift(focus: Offset, height: Float, bar: Rect?, bottom: Int, margin: Float): Float {
    if (height <= 0f) return 0f
    val upperLimit = (height - bottom - margin).coerceAtLeast(0f)
    var target = if (bottom > 0) minOf(focus.y, upperLimit) else focus.y
    if (bar != null && focus.x in bar.left..bar.right && target in (bar.top - margin)..(bar.bottom + margin)) {
        val above = bar.top - margin
        val below = bar.bottom + margin
        target = when {
            below <= upperLimit && (above < margin || below - target <= target - above) -> below
            above >= margin -> above
            below <= upperLimit -> below
            else -> target
        }
    }
    return target - focus.y
}
