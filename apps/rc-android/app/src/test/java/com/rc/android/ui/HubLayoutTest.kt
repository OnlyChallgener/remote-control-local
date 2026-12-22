package com.rc.android.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HubLayoutTest {
    private val r169 = 16f / 9f

    @Test fun phonePortraitStacksWithTwoColumns() {
        val l = HubLayout.compute(384f, 790f, r169)
        assertFalse(l.sideBySide)
        assertEquals(2, l.columns)
        assertEquals("TV hugs a 16:9 picture", 384f / r169, l.tv.h, 0.5f)
    }

    @Test fun phoneLandscapeGoesSideBySideWithTwoCardColumnsAndDockClearance() {
        val l = HubLayout.compute(887f, 344f, r169)
        assertTrue(l.sideBySide)
        assertEquals(2, l.columns)
        assertTrue(l.tv.y >= 0f)
        assertTrue(
            "TV leaves room below for the centered floating dock",
            l.tv.y + l.tv.h <= 344f - HubLayout.DOCK_ROOM + 0.5f,
        )
    }

    @Test fun unfoldedFoldableStacksEvenWhenHeldSideways() {
        assertFalse(HubLayout.compute(813f, 560f, r169).sideBySide)
        assertFalse(HubLayout.compute(645f, 740f, r169).sideBySide)
    }

    @Test fun tabletLandscapeDependsOnPcShape() {
        val wide = HubLayout.compute(1252f, 690f, r169)
        assertTrue(wide.sideBySide)
        assertTrue("tablet side-by-side TV centers vertically above dock", wide.tv.y > 20f)
        assertTrue("tablet TV stays above the floating dock", wide.tv.y + wide.tv.h <= 690f - HubLayout.DOCK_ROOM + 0.5f)
        val ultrawide = HubLayout.compute(1252f, 690f, 21f / 9f)
        assertFalse(ultrawide.sideBySide)
        assertTrue("ultrawide TV takes most of the height", ultrawide.tv.h > 690f * 0.55f)
    }

    @Test fun tabletPortraitUsesFourColumns() {
        val l = HubLayout.compute(772f, 1170f, r169)
        assertFalse(l.sideBySide)
        assertEquals(4, l.columns)
    }

    @Test fun portraitMonitorOnLandscapePhoneLeavesWideCardArea() {
        val l = HubLayout.compute(887f, 344f, 9f / 16f)
        assertTrue(l.sideBySide)
        assertTrue(l.columns >= 3)
    }

    @Test fun stackedAlwaysShowsOneFullCardRowAboveTheDock() {
        for ((w, h) in listOf(384f to 790f, 813f to 560f, 996f to 640f, 384f to 360f, 772f to 1170f)) {
            for (ratio in listOf(r169, 1.6f, 21f / 9f, 32f / 9f, 4f / 3f, 1f, 9f / 16f)) {
                val l = HubLayout.compute(w, h, ratio)
                if (l.sideBySide) continue
                val cw = (l.list.w - (l.columns - 1) * HubLayout.CARD_GAP) / l.columns
                val need = HubLayout.cardHeight(cw) + HubLayout.DOCK_ROOM
                assertTrue("w=$w h=$h r=$ratio list=${l.list.h} need=$need", l.list.h + 0.5f >= need || l.tv.h <= 60.5f)
            }
        }
    }

    @Test fun frameNeverLeavesStripsAroundAWidePicture() {
        for ((w, h) in listOf(887f to 344f, 887f to 360f, 1252f to 690f, 384f to 790f, 813f to 560f)) {
            for (ratio in listOf(r169, 1.6f, 21f / 9f, 32f / 9f)) {
                val l = HubLayout.compute(w, h, ratio)
                assertTrue("w=$w h=$h r=$ratio tv=${l.tv}", l.tv.h <= l.tv.w / ratio + 0.5f)
            }
        }
    }

    @Test fun forcedDecisionIsKept() {
        assertTrue(HubLayout.compute(384f, 790f, r169, forceSide = true).sideBySide)
        assertFalse(HubLayout.compute(887f, 344f, r169, forceSide = false).sideBySide)
    }

    @Test fun stageFitMatchesHtmlRules() {
        val exact = HubStageFit.compute(364f, 205f, 2560f, 1440f)
        assertFalse("16:9 inside 16:9 fills edge-to-edge", exact.tray)
        assertEquals(364f, exact.w, 0.01f)
        assertEquals(205f, exact.h, 0.01f)
        assertEquals(14f, exact.radius, 0.01f)

        val portrait = HubStageFit.compute(364f, 205f, 1080f, 1920f)
        assertTrue("9:16 inside 16:9 enters Liquid Glass tray", portrait.tray)
        assertTrue(portrait.pad in 6f..14f)
        assertTrue(portrait.radius in 5f..10f)
        assertEquals(portrait.w / portrait.h, 1080f / 1920f, 0.01f)

        val ultrawide = HubStageFit.compute(364f, 205f, 3440f, 1440f)
        assertTrue("21:9 inside 16:9 enters Liquid Glass tray", ultrawide.tray)
        assertEquals(ultrawide.w / ultrawide.h, 3440f / 1440f, 0.01f)
    }

    @Test fun dockMetricsNeverOverflowWidthAndScrollWhenBelowMin() {
        for (compact in listOf(true, false)) {
            val baseTile = if (compact) 42f else 48f
            val minTile = if (compact) 34f else 38f
            val baseGap = if (compact) 6f else 8f
            val minGap = 4f
            val padH = if (compact) 8f else 10f
            val fixed = padH * 2f + 5f

            for (appCount in 2..12) {
                val totalIcons = 1 + appCount
                val fullNeed = fixed + totalIcons * (baseTile + baseGap)
                val minNeed = fixed + totalIcons * (minTile + minGap)

                var prevTile = 0f
                var prevGap = 0f
                for (wInt in 300..600) {
                    val availW = wInt.toFloat()
                    val m = computeDockMetrics(availW = availW, totalIcons = totalIcons, compact = compact)
                    assertTrue(
                        "tileDp out of range: compact=$compact apps=$appCount w=$availW tile=${m.tileDp}",
                        m.tileDp in minTile..baseTile,
                    )
                    assertTrue(
                        "gapDp out of range: compact=$compact apps=$appCount w=$availW gap=${m.gapDp}",
                        m.gapDp in minGap..baseGap,
                    )
                    assertTrue(
                        "tileDp should be monotonic with width: compact=$compact apps=$appCount w=$availW",
                        m.tileDp + 1e-4f >= prevTile,
                    )
                    assertTrue(
                        "gapDp should be monotonic with width: compact=$compact apps=$appCount w=$availW",
                        m.gapDp + 1e-4f >= prevGap,
                    )
                    prevTile = m.tileDp
                    prevGap = m.gapDp

                    if (minNeed > availW) {
                        assertTrue("expected needsScroll=true: compact=$compact apps=$appCount w=$availW", m.needsScroll)
                        assertEquals(minTile, m.tileDp, 0.001f)
                        assertEquals(minGap, m.gapDp, 0.001f)
                    } else {
                        assertFalse("expected needsScroll=false: compact=$compact apps=$appCount w=$availW", m.needsScroll)
                        val renderedW = 2f * padH + 3f + totalIcons * (m.tileDp + m.gapDp)
                        assertTrue(
                            "rendered width $renderedW exceeds availW $availW (compact=$compact apps=$appCount)",
                            renderedW <= availW,
                        )
                        if (fullNeed <= availW) {
                            assertEquals(baseTile, m.tileDp, 0.001f)
                            assertEquals(baseGap, m.gapDp, 0.001f)
                        }
                    }
                }
            }
        }
    }

    @Test fun dockMetricsBoundaryAndNonPositiveWidth() {
        for (compact in listOf(true, false)) {
            val baseTile = if (compact) 42f else 48f
            val minTile = if (compact) 34f else 38f
            val baseGap = if (compact) 6f else 8f
            val minGap = 4f
            val padH = if (compact) 8f else 10f
            val fixed = padH * 2f + 5f

            val zero = computeDockMetrics(0f, totalIcons = 8, compact = compact)
            assertFalse(zero.needsScroll)
            assertEquals(baseTile, zero.tileDp, 0.001f)
            assertEquals(baseGap, zero.gapDp, 0.001f)

            val totalIcons = 8
            val minNeed = fixed + totalIcons * (minTile + minGap)
            val fullNeed = fixed + totalIcons * (baseTile + baseGap)

            val atMin = computeDockMetrics(minNeed, totalIcons, compact)
            assertFalse(atMin.needsScroll)
            assertEquals(minTile, atMin.tileDp, 0.001f)
            assertEquals(minGap, atMin.gapDp, 0.001f)

            val belowMin = computeDockMetrics(minNeed - 0.1f, totalIcons, compact)
            assertTrue(belowMin.needsScroll)
            assertEquals(minTile, belowMin.tileDp, 0.001f)
            assertEquals(minGap, belowMin.gapDp, 0.001f)

            val atFull = computeDockMetrics(fullNeed, totalIcons, compact)
            assertFalse(atFull.needsScroll)
            assertEquals(baseTile, atFull.tileDp, 0.001f)
            assertEquals(baseGap, atFull.gapDp, 0.001f)
        }
    }
}
