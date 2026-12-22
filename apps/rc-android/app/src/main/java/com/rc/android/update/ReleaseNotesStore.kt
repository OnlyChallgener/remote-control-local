package com.rc.android.update

import android.content.Context
import android.content.pm.PackageInfo
import android.util.Log

private var installedPackage: PackageInfo? = null

// The installed package is unchanged for the lifetime of this app process.
@Synchronized
@Suppress("DEPRECATION")
internal fun installedPackageInfo(context: Context): PackageInfo? {
    installedPackage?.let { return it }
    return runCatching {
        context.packageManager.getPackageInfo(context.packageName, 0)
    }.onFailure {
        Log.w("AppUpdater", "Cannot read installed package info", it)
    }.getOrNull()?.also { installedPackage = it }
}

data class ReleaseNotesPayload(
    val version: String,
    val code: Long,
    val items: List<String>,
    val isPostUpdate: Boolean,
)

/**
 * Tracks post-update "What's New" state quietly in SharedPreferences.
 *
 * Design rules:
 * - Fresh installs never show a popup; they silently record [currentCode].
 * - Upgrades (in-app updater OR manual APK reinstall over an older build) show once on next launch.
 * - Dismissing marks [currentCode] as seen immediately so it never reappears.
 */
object ReleaseNotesStore {
    private const val PREF_NAME = "rc_release_notes_v1"
    private const val KEY_LAST_SEEN_CODE = "last_seen_code"
    private const val KEY_PENDING_CODE = "pending_code"
    private const val KEY_PENDING_VERSION = "pending_version"
    private const val KEY_PENDING_NOTES = "pending_notes"
    private const val KEY_CACHED_CODE = "cached_notes_code"
    private const val KEY_CACHED_NOTES = "cached_notes_text"

    /**
     * Called by [AppUpdater] right before handing a verified APK to the system installer.
     * Preserves the manifest notes across the reinstall and anchors [last_seen_code] if unset.
     */
    fun recordPendingUpdate(
        context: Context,
        targetVersion: String,
        targetCode: Long,
        notes: String,
        currentCode: Long,
    ) {
        val prefs = context.applicationContext.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
        val editor = prefs.edit()
            .putLong(KEY_PENDING_CODE, targetCode)
            .putString(KEY_PENDING_VERSION, targetVersion.trim().removePrefix("v"))
            .putString(KEY_PENDING_NOTES, notes.trim())
        if (prefs.getLong(KEY_LAST_SEEN_CODE, 0L) == 0L && currentCode > 0L) {
            editor.putLong(KEY_LAST_SEEN_CODE, currentCode)
        }
        editor.apply()
    }

    /**
     * Evaluates on app launch whether a post-update release notes card should be shown.
     * Silently baselines fresh installs and returns null when there is nothing new to show.
     */
    fun pendingOnLaunch(
        context: Context,
        currentVersion: String,
        currentCode: Long,
        isEn: Boolean,
    ): ReleaseNotesPayload? {
        val appCtx = context.applicationContext
        val prefs = appCtx.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
        val lastSeen = prefs.getLong(KEY_LAST_SEEN_CODE, 0L)
        val pendingCode = prefs.getLong(KEY_PENDING_CODE, 0L)
        val pendingNotes = prefs.getString(KEY_PENDING_NOTES, "").orEmpty()
        val pkg = installedPackageInfo(appCtx)
        val firstInstall = pkg?.firstInstallTime ?: 0L
        val lastUpdate = pkg?.lastUpdateTime ?: 0L

        val shouldShow = shouldShowAfterUpgrade(
            lastSeenCode = lastSeen,
            currentCode = currentCode,
            pendingCode = pendingCode,
            firstInstallTimeMs = firstInstall,
            lastUpdateTimeMs = lastUpdate,
        )
        if (!shouldShow) {
            if (lastSeen == 0L && currentCode > 0L) {
                prefs.edit().putLong(KEY_LAST_SEEN_CODE, currentCode).apply()
            }
            return null
        }

        val matchingPendingNotes = if (pendingCode == currentCode) pendingNotes else ""
        if (matchingPendingNotes.isNotBlank()) {
            prefs.edit()
                .putLong(KEY_CACHED_CODE, currentCode)
                .putString(KEY_CACHED_NOTES, matchingPendingNotes)
                .apply()
        }
        val items = resolveItems(currentVersion, matchingPendingNotes, isEn)
        if (items.isEmpty()) {
            markSeen(appCtx, currentCode)
            return null
        }
        return ReleaseNotesPayload(
            version = currentVersion.trim().removePrefix("v"),
            code = currentCode,
            items = items,
            isPostUpdate = true,
        )
    }

    /** Loads the current version's notes when opened manually from Settings -> About. */
    fun currentNotes(
        context: Context,
        currentVersion: String,
        currentCode: Long,
        isEn: Boolean,
    ): ReleaseNotesPayload? {
        val prefs = context.applicationContext.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
        val cachedNotes = if (prefs.getLong(KEY_CACHED_CODE, 0L) == currentCode) {
            prefs.getString(KEY_CACHED_NOTES, "").orEmpty()
        } else {
            ""
        }
        val items = resolveItems(currentVersion, cachedNotes, isEn)
        if (items.isEmpty()) return null
        return ReleaseNotesPayload(
            version = currentVersion.trim().removePrefix("v"),
            code = currentCode,
            items = items,
            isPostUpdate = false,
        )
    }

    /** Marks the current version as seen and clears one-shot pending updater fields. */
    fun markSeen(context: Context, currentCode: Long) {
        val prefs = context.applicationContext.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
        prefs.edit()
            .putLong(KEY_LAST_SEEN_CODE, currentCode)
            .remove(KEY_PENDING_CODE)
            .remove(KEY_PENDING_VERSION)
            .remove(KEY_PENDING_NOTES)
            .apply()
    }

    internal fun shouldShowAfterUpgrade(
        lastSeenCode: Long,
        currentCode: Long,
        pendingCode: Long,
        firstInstallTimeMs: Long,
        lastUpdateTimeMs: Long,
    ): Boolean {
        if (currentCode <= 0L) return false
        if (lastSeenCode > 0L) return currentCode > lastSeenCode
        // First run with ReleaseNotesStore present: distinguish upgrade from fresh install.
        if (pendingCode == currentCode) return true
        return firstInstallTimeMs > 0L && (lastUpdateTimeMs - firstInstallTimeMs) > 5_000L
    }

    internal fun parseNotesLines(raw: String): List<String> {
        if (raw.isBlank()) return emptyList()
        return raw.lineSequence()
            .map { it.trim() }
            .filter { it.isNotEmpty() }
            .filterNot { it.startsWith("#") || it.startsWith("---") || it.startsWith("```") }
            .map { line ->
                line
                    .replace(Regex("^([-*•]|\\d+[.)])\\s+"), "")
                    .replace("**", "")
                    .trim()
            }
            .filter { it.isNotEmpty() }
            .take(8)
            .toList()
    }

    internal fun resolveItems(version: String, rawManifestNotes: String, isEn: Boolean): List<String> {
        val fromManifest = parseNotesLines(rawManifestNotes)
        if (fromManifest.isNotEmpty()) return fromManifest
        val cleanVer = version.trim().removePrefix("v").substringBefore('-')
        val curated = if (isEn) CURATED_EN[cleanVer] else CURATED_ZH[cleanVer]
        return curated.orEmpty()
    }

    private val CURATED_ZH: Map<String, List<String>> = mapOf(
        "1.2.3" to listOf(
            "新增更新后轻量版本说明卡片，仅升级后出现一次，点 × 即可关闭",
            "全屏远程控制时自动隐藏系统鼠标指针，画面更干净",
            "设置页关于栏点击版本号可随时回顾当前版本更新内容",
        ),
        "1.2.2" to listOf(
            "键盘快捷栏改为右侧 6 点拖拽把手、全英文键帽，并支持自定义快捷键与横屏宽度调节",
            "优化直触模式手势与控制中心弹窗防遮挡，折叠屏和竖屏不再与胶囊重叠",
            "新增操作指南与触控动画教学，随时可在控制中心查看",
        ),
    )

    private val CURATED_EN: Map<String, List<String>> = mapOf(
        "1.2.3" to listOf(
            "Added a quiet post-update release notes card—appears once after upgrading, tap × to dismiss",
            "Hidden the system mouse pointer automatically during fullscreen remote sessions",
            "Tap the version row in Settings → About anytime to revisit current release notes",
        ),
        "1.2.2" to listOf(
            "Refined morph keyboard bar with 6-dot drag grip, custom shortcuts, and landscape width slider",
            "Improved direct-touch gestures and prevented Control Center from overlapping the capsule",
            "Added interactive Touch Guide animations inside Control Center",
        ),
    )
}
