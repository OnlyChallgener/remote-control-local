package com.rc.android.ui

import com.rc.android.model.AppLanguage
import com.rc.android.model.ThemeMode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AppPrefsL10nTest {
    @Test
    fun themeModeRoundTripsPrefs() {
        assertEquals(ThemeMode.System, ThemeMode.fromPref(null))
        assertEquals(ThemeMode.System, ThemeMode.fromPref("unknown"))
        assertEquals(ThemeMode.Light, ThemeMode.fromPref(ThemeMode.Light.prefValue))
        assertEquals(ThemeMode.Dark, ThemeMode.fromPref(ThemeMode.Dark.prefValue))
    }

    @Test
    fun appLanguageRoundTripsPrefsAndResolves() {
        assertEquals(AppLanguage.System, AppLanguage.fromPref(null))
        assertEquals(AppLanguage.Zh, AppLanguage.fromPref(AppLanguage.Zh.prefValue))
        assertEquals(AppLanguage.En, AppLanguage.fromPref(AppLanguage.En.prefValue))

        assertFalse(resolveRcStrings(AppLanguage.Zh).isEn)
        assertTrue(resolveRcStrings(AppLanguage.En).isEn)
    }

    @Test
    fun localizedFormatHelpersProduceExpectedCopy() {
        assertEquals("主屏 1", ZhRcStrings.monitorTitle(0, primary = true, isVirtual = false, slot = 0))
        assertEquals("屏幕 2", ZhRcStrings.monitorTitle(1, primary = false, isVirtual = false, slot = 0))
        assertEquals("虚拟屏 1", ZhRcStrings.monitorTitle(2, primary = false, isVirtual = true, slot = 1))
        assertEquals("Main 1", EnRcStrings.monitorTitle(0, primary = true, isVirtual = false, slot = 0))
        assertEquals("Display 2", EnRcStrings.monitorTitle(1, primary = false, isVirtual = false, slot = 0))
        assertEquals("Virtual 1", EnRcStrings.monitorTitle(2, primary = false, isVirtual = true, slot = 1))

        assertEquals("2 台", ZhRcStrings.countDevices(2))
        assertEquals("2", EnRcStrings.countDevices(2))
    }
}
