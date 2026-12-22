package com.rc.android.ui

import com.rc.android.ui.ThreeFingerKeyboardAction.CloseBar
import com.rc.android.ui.ThreeFingerKeyboardAction.OpenBarAndDirectIme
import com.rc.android.ui.ThreeFingerKeyboardAction.OpenBarOnly
import org.junit.Assert.assertEquals
import org.junit.Test

class ThreeFingerKeyboardTest {
    @Test
    fun collapsedBarOpensWithDirectIme() {
        assertEquals(OpenBarAndDirectIme, resolveThreeFingerKeyboardAction(autoImeEnabled = true, inputBarOpen = false))
    }

    @Test
    fun openBarAlwaysClosesInOneStep() {
        assertEquals(CloseBar, resolveThreeFingerKeyboardAction(autoImeEnabled = true, inputBarOpen = true))
    }

    @Test
    fun preferenceOffOpensToolbarOnlyAndStillClosesWhenOpen() {
        assertEquals(OpenBarOnly, resolveThreeFingerKeyboardAction(autoImeEnabled = false, inputBarOpen = false))
        assertEquals(CloseBar, resolveThreeFingerKeyboardAction(autoImeEnabled = false, inputBarOpen = true))
    }
}
