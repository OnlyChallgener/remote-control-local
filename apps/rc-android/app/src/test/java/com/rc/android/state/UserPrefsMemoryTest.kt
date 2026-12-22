package com.rc.android.state

import com.rc.android.model.FullscreenOrientation
import com.rc.android.model.QualityPrefs
import com.rc.android.model.RcUiState
import com.rc.android.model.TouchMode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class UserPrefsMemoryTest {

    @Test
    fun touchModePrefRoundTrips() {
        assertEquals(TouchMode.Direct, TouchMode.fromPref(TouchMode.Direct.prefValue))
        assertEquals(TouchMode.Trackpad, TouchMode.fromPref(TouchMode.Trackpad.prefValue))
        assertEquals(TouchMode.Trackpad, TouchMode.fromPref(null))
        assertEquals(TouchMode.Trackpad, TouchMode.fromPref("unknown"))
    }

    @Test
    fun fullscreenOrientationPrefRoundTrips() {
        assertEquals(
            FullscreenOrientation.Landscape,
            FullscreenOrientation.fromPref(FullscreenOrientation.Landscape.prefValue),
        )
        assertEquals(
            FullscreenOrientation.Portrait,
            FullscreenOrientation.fromPref(FullscreenOrientation.Portrait.prefValue),
        )
        assertEquals(
            FullscreenOrientation.Auto,
            FullscreenOrientation.fromPref(FullscreenOrientation.Auto.prefValue),
        )
        assertEquals(FullscreenOrientation.Auto, FullscreenOrientation.fromPref(null))
        assertEquals(FullscreenOrientation.Auto, FullscreenOrientation.fromPref("bogus"))
    }

    @Test
    fun withoutSessionPreservesGlobalUserPreferencesAndClearsPerHostQuality() {
        val state = RcUiState(
            touchMode = TouchMode.Direct,
            fullscreenOrientation = FullscreenOrientation.Landscape,
            quality = QualityPrefs(
                resPreset = 720,
                fpsPreset = 30,
                mbpsPreset = 5,
                yuv444 = true,
                relayOnly = true,
                showStatsHud = true,
            ),
        )

        val cleared = state.withoutSession()

        // Global preferences survive disconnect / reconnect
        assertEquals(TouchMode.Direct, cleared.touchMode)
        assertEquals(FullscreenOrientation.Landscape, cleared.fullscreenOrientation)
        assertTrue(cleared.quality.showStatsHud)

        // Per-host quality overrides clear until next device loads its own
        assertEquals(0, cleared.quality.resPreset)
        assertEquals(0, cleared.quality.fpsPreset)
        assertEquals(0, cleared.quality.mbpsPreset)
        assertFalse(cleared.quality.yuv444)
        assertFalse(cleared.quality.relayOnly)
    }

    @Test
    fun privacyPermissionAndNoticeNeverCarryOverToAnotherHost() {
        assertFalse(RcUiState().privacyAllowed)
        assertTrue(RcUiState().vdisplayPref.privacyOverlay)
        val next = RcUiState(
            privacyAllowed = true,
            privacyScreen = true,
            privacyPhysical = true,
            pendingPrivacy = false,
            privacyNotice = "host notice",
            vdisplayPref = com.rc.android.model.VdisplayPref(privacyOverlay = false),
        ).withoutSession()
        assertFalse(next.privacyAllowed)
        assertFalse(next.privacyScreen)
        assertFalse(next.privacyPhysical)
        assertTrue(next.vdisplayPref.privacyOverlay)
        assertEquals(null, next.pendingPrivacy)
        assertEquals("", next.privacyNotice)
    }

    @Test
    fun deviceQualityPrefixIsStableAndTrimmed() {
        assertEquals("dev_abc123_", deviceQualityPrefix("abc123"))
        assertEquals("dev_abc123_", deviceQualityPrefix("  abc123  "))
    }
}
