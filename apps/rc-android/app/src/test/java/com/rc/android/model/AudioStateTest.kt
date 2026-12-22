package com.rc.android.model

import org.junit.Assert.assertEquals
import org.junit.Test

class AudioStateTest {
    @Test fun defaultAudioStateSummaryAndVolume() {
        val state = AudioState()
        assertEquals(100, state.displayVolume)
        assertEquals(100, state.displayHostVolume)
        assertEquals("Opus · 立体声 · 48 kHz", state.statusSummary)
    }

    @Test fun displayHostVolumeHandlesNormalZeroAndClamped() {
        val normal = AudioState(hostVolume = 42)
        assertEquals(42, normal.displayHostVolume)
        assertEquals("Opus · 立体声 · 48 kHz", normal.statusSummary)

        val zeroHostVol = AudioState(hostVolume = 0)
        assertEquals(0, zeroHostVol.displayHostVolume)
        assertEquals("Opus · 立体声 · 48 kHz · 对方已静音", zeroHostVol.statusSummary)

        val disabledWithZeroHost = AudioState(enabled = false, volume = 80, hostVolume = 0)
        assertEquals(0, disabledWithZeroHost.displayHostVolume)

        val clampedHigh = AudioState(hostVolume = 150)
        assertEquals(100, clampedHigh.displayHostVolume)
        assertEquals("Opus · 立体声 · 48 kHz", clampedHigh.statusSummary)

        val clampedLow = AudioState(hostVolume = -10)
        assertEquals(0, clampedLow.displayHostVolume)
        assertEquals("Opus · 立体声 · 48 kHz · 对方已静音", clampedLow.statusSummary)
    }

    @Test fun disabledAudioShowsMutedSummaryAndZeroDisplayVolume() {
        val muted = AudioState(enabled = false, volume = 80)
        assertEquals(0, muted.displayVolume)
        assertEquals("未传回本机", muted.statusSummary)

        val mutedWithHost = AudioState(enabled = false, volume = 80, hostVolume = 0)
        assertEquals(0, mutedWithHost.displayVolume)
        assertEquals("未传回本机 · 对方已静音", mutedWithHost.statusSummary)
    }

    @Test fun zeroVolumeTreatsAudioAsMuted() {
        val zero = AudioState(enabled = true, volume = 0)
        assertEquals(0, zero.displayVolume)
        assertEquals("未传回本机", zero.statusSummary)

        val zeroWithHost = AudioState(enabled = true, volume = 0, hostVolume = 0)
        assertEquals(0, zeroWithHost.displayVolume)
        assertEquals("未传回本机 · 对方已静音", zeroWithHost.statusSummary)
    }

    @Test fun losslessMonoFractionalRateAndHostMuted() {
        val state = AudioState(
            enabled = true,
            volume = 65,
            channels = 1,
            hostVolume = 0,
            lossless = true,
            activeRateHz = 44_100,
        )
        assertEquals(65, state.displayVolume)
        assertEquals("无损 PCM · 单声道 · 44.1 kHz · 对方已静音", state.statusSummary)
    }

    @Test fun highIntegerRateAndZeroRateFormatting() {
        val hiRes = AudioState(
            enabled = true,
            volume = 90,
            channels = 2,
            lossless = true,
            activeRateHz = 192_000,
        )
        assertEquals("无损 PCM · 立体声 · 192 kHz", hiRes.statusSummary)

        val noRate = AudioState(
            enabled = true,
            volume = 50,
            channels = 1,
            lossless = false,
            activeRateHz = 0,
        )
        assertEquals("Opus · 单声道", noRate.statusSummary)
    }
}
