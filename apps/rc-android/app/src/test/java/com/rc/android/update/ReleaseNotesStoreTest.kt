package com.rc.android.update

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ReleaseNotesStoreTest {

    @Test
    fun freshInstallNeverShowsPopup() {
        val now = 1_700_000_000_000L
        assertFalse(
            ReleaseNotesStore.shouldShowAfterUpgrade(
                lastSeenCode = 0L,
                currentCode = 1_002_003L,
                pendingCode = 0L,
                firstInstallTimeMs = now,
                lastUpdateTimeMs = now + 500L,
            ),
        )
    }

    @Test
    fun upgradeFromEarlierVersionWithoutPrefsShowsOnce() {
        val firstInstall = 1_700_000_000_000L
        assertTrue(
            ReleaseNotesStore.shouldShowAfterUpgrade(
                lastSeenCode = 0L,
                currentCode = 1_002_003L,
                pendingCode = 0L,
                firstInstallTimeMs = firstInstall,
                lastUpdateTimeMs = firstInstall + 120_000L,
            ),
        )
    }

    @Test
    fun inAppUpgradeWithPendingCodeShowsImmediately() {
        val now = 1_700_000_000_000L
        assertTrue(
            ReleaseNotesStore.shouldShowAfterUpgrade(
                lastSeenCode = 0L,
                currentCode = 1_002_003L,
                pendingCode = 1_002_003L,
                firstInstallTimeMs = now,
                lastUpdateTimeMs = now,
            ),
        )
    }

    @Test
    fun subsequentNormalUpgradeShowsOnlyWhenVersionIncreases() {
        assertTrue(
            ReleaseNotesStore.shouldShowAfterUpgrade(
                lastSeenCode = 1_002_002L,
                currentCode = 1_002_003L,
                pendingCode = 0L,
                firstInstallTimeMs = 1L,
                lastUpdateTimeMs = 1L,
            ),
        )
        assertFalse(
            ReleaseNotesStore.shouldShowAfterUpgrade(
                lastSeenCode = 1_002_003L,
                currentCode = 1_002_003L,
                pendingCode = 0L,
                firstInstallTimeMs = 1L,
                lastUpdateTimeMs = 999_999L,
            ),
        )
    }

    @Test
    fun parseNotesLinesStripsMarkdownAndCapsCount() {
        val raw = """
            ## v1.2.3
            - **新功能**：轻量更新卡片
            * 修复键盘高度
            1. 隐藏系统光标
            ---
            • 性能优化
        """.trimIndent()
        assertEquals(
            listOf("新功能：轻量更新卡片", "修复键盘高度", "隐藏系统光标", "性能优化"),
            ReleaseNotesStore.parseNotesLines(raw),
        )
    }

    @Test
    fun resolveItemsPrefersManifestNotesAndFallsBackToCurated() {
        val fromManifest = ReleaseNotesStore.resolveItems("1.2.3", "- 来自 manifest 的更新", isEn = false)
        assertEquals(listOf("来自 manifest 的更新"), fromManifest)

        val fallbackZh = ReleaseNotesStore.resolveItems("1.2.3", "", isEn = false)
        assertTrue(fallbackZh.isNotEmpty())

        val fallbackEn = ReleaseNotesStore.resolveItems("1.2.3", "", isEn = true)
        assertTrue(fallbackEn.isNotEmpty())
    }
}
