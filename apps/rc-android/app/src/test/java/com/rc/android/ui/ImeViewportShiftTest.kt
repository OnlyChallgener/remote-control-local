package com.rc.android.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import org.junit.Assert.assertEquals
import org.junit.Test

class ImeViewportShiftTest {
    @Test fun fullBottomOcclusionAndMarginThenHide() {
        val topBar = Rect(0f, 0f, 200f, 70f)
        fun shift(y: Float, bottom: Int, bar: Rect? = topBar, x: Float = 100f) =
            imeViewportShift(Offset(x, y), 1000f, bar, bottom, 20f)
        assertEquals(480f, 990f + shift(990f, 500), 0f)
        assertEquals(0f, shift(350f, 500), 0f)
        assertEquals(0f, shift(990f, 0), 0f)
        assertEquals(0f, shift(990f, 0, null), 0f)
        assertEquals(90f, 10f + shift(10f, 500), 0f)
        val movedBar = Rect(40f, 65f, 180f, 110f)
        assertEquals(130f, 100f + shift(100f, 0, movedBar), 0f)
        assertEquals(0f, shift(100f, 0, movedBar, 200f), 0f)
        assertEquals(0f, shift(12f, 0, movedBar), 0f)
    }
}
