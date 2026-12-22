package com.rc.android.update

import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import android.util.Log
import androidx.core.content.FileProvider
import com.rc.android.BuildConfig
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.Callable
import java.util.concurrent.ExecutorCompletionService
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/** One published APK, read from `latest-android.json`. */
data class UpdateManifest(
    val version: String,
    val code: Long,
    val sha256: String,
    val size: Long,
    val notes: String,
    val urls: List<String>,
)

sealed interface UpdatePhase {
    data object Idle : UpdatePhase
    data object Checking : UpdatePhase
    data object UpToDate : UpdatePhase
    // No APK/URL is retained in the read-only result, so it cannot be passed to install.
    data class Upstream(val version: String, val newerThanBase: Boolean) : UpdatePhase
    data class Available(val m: UpdateManifest) : UpdatePhase
    data class Downloading(val m: UpdateManifest, val done: Long, val total: Long, val cancelling: Boolean = false) : UpdatePhase
    data class Ready(val m: UpdateManifest, val file: File) : UpdatePhase
    data class Failed(val message: String, val m: UpdateManifest?) : UpdatePhase
}

/**
 * Checks the release manifest, downloads the APK, and hands it to the system installer.
 *
 * Integrity: the manifest is not signed, so the downloaded APK must (1) match the manifest
 * sha256 and (2) be signed with the same certificate as the running app. Android refuses an
 * update signed by anyone else anyway; checking first gives a clear message instead.
 */
class AppUpdater(context: Context) {
    private val ctx = context.applicationContext
    private val io = Executors.newSingleThreadExecutor { r -> Thread(r, "rc-update").apply { isDaemon = true } }
    private val dir = File(ctx.cacheDir, "update")

    private val _phase = MutableStateFlow<UpdatePhase>(UpdatePhase.Idle)
    val phase: StateFlow<UpdatePhase> = _phase.asStateFlow()

    private val installed = installedPackageInfo(ctx)
    val currentVersion: String = installed?.versionName ?: BuildConfig.VERSION_NAME
    val currentCode: Long = installed?.longVersionCode ?: BuildConfig.VERSION_CODE.toLong()

    /** Only ever runs when the user taps 检查更新; the app never checks on its own. */
    fun check() {
        val busy = _phase.value
        if (busy is UpdatePhase.Checking || busy is UpdatePhase.Downloading) return
        _phase.value = UpdatePhase.Checking
        io.execute {
            cleanupOld()
            _phase.value = try {
                val m = fetchManifest()
                when {
                    m == null -> UpdatePhase.Failed("无法获取版本信息，请检查网络", null)
                    else -> releasePhase(m, currentCode, BuildConfig.UPSTREAM_READ_ONLY, BuildConfig.UPSTREAM_BASE_CODE.toLong())
                }
            } catch (e: IllegalStateException) {
                UpdatePhase.Failed(e.message ?: "无法获取版本信息", null)
            }
        }
    }

    @Volatile
    private var cancelRequested = false

    @Volatile
    private var activeConn: HttpURLConnection? = null

    /** 立即更新: download (or reuse an already verified file), then open the system installer. */
    fun update() {
        if (BuildConfig.UPSTREAM_READ_ONLY) return
        val m = (_phase.value as? UpdatePhase.Available)?.m ?: return
        cancelRequested = false
        _phase.value = UpdatePhase.Downloading(m, 0L, m.size)
        io.execute {
            val next = try {
                UpdatePhase.Ready(m, readyFileFor(m) ?: downloadAndVerify(m))
            } catch (e: Exception) {
                if (!cancelRequested) Log.w(TAG, "update download failed", e)
                UpdatePhase.Failed(e.message ?: "下载失败", m)
            }
            // UI cancellation and installer handoff must be ordered on the same thread.
            ctx.mainExecutor.execute {
                if (cancelRequested) {
                    _phase.value = UpdatePhase.Available(m)
                } else {
                    _phase.value = next
                    if (next is UpdatePhase.Ready) install()
                }
            }
        }
    }

    fun cancel() {
        val cur = _phase.value as? UpdatePhase.Downloading ?: return
        if (cancelRequested) return
        cancelRequested = true
        _phase.value = cur.copy(cancelling = true)
        val conn = activeConn
        if (conn != null) {
            Thread({ runCatching { conn.disconnect() } }, "rc-update-cancel").apply { isDaemon = true }.start()
        }
    }

    fun retry() {
        if (BuildConfig.UPSTREAM_READ_ONLY) { check(); return }
        val m = (_phase.value as? UpdatePhase.Failed)?.m
        if (m != null) {
            _phase.value = UpdatePhase.Available(m)
            update()
        } else {
            check()
        }
    }

    @Volatile
    private var awaitingPermission = false

    /**
     * Opens the system installer. Android first needs "install unknown apps" for this app;
     * then the system settings page opens instead and the install continues on return.
     */
    fun install() {
        if (BuildConfig.UPSTREAM_READ_ONLY) return
        val p = _phase.value as? UpdatePhase.Ready ?: return
        if (!ctx.packageManager.canRequestPackageInstalls()) {
            awaitingPermission = true
            val intent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${ctx.packageName}"))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            runCatching { ctx.startActivity(intent) }
            return
        }
        awaitingPermission = false
        ReleaseNotesStore.recordPendingUpdate(
            context = ctx,
            targetVersion = p.m.version,
            targetCode = p.m.code,
            notes = p.m.notes,
            currentCode = currentCode,
        )
        val uri = FileProvider.getUriForFile(ctx, "${ctx.packageName}.update", p.file)
        val intent = Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, "application/vnd.android.package-archive")
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        runCatching { ctx.startActivity(intent) }.onFailure {
            _phase.value = UpdatePhase.Failed("无法打开系统安装程序", p.m)
        }
    }

    /** Called from onResume: continue an install that waited for the permission page. */
    fun onResume() {
        if (awaitingPermission && ctx.packageManager.canRequestPackageInstalls()) install()
    }

    private fun fetchManifest(): UpdateManifest? {
        val mirrors = BuildConfig.UPDATE_MANIFEST_URLS.split(',').map { it.trim() }.filter { it.isNotEmpty() }.distinct()
        val connections = mirrors.mapNotNull { url ->
            try {
                open(url, 8_000)
            } catch (e: Exception) {
                Log.w(TAG, "manifest $url: ${e.message}")
                null
            }
        }
        return try {
            val comparisonCode = if (BuildConfig.UPSTREAM_READ_ONLY) BuildConfig.UPSTREAM_BASE_CODE.toLong() else currentCode
            queryUpdateMirrors(comparisonCode, connections.map { conn -> Callable { readManifest(conn) } })
        } finally {
            connections.forEach { it.disconnect() }
        }
    }

    private fun readManifest(conn: HttpURLConnection): UpdateManifest? =
        try {
            if (conn.responseCode !in 200..299) throw IllegalStateException("HTTP ${conn.responseCode}")
            val text = conn.inputStream.bufferedReader().use { it.readText() }
            // Shared release manifest (`latest.json`): the PC reads the top level, the
            // phone reads its own `android` section.
            val root = JSONObject(text)
            val j = root.optJSONObject("android") ?: throw IllegalStateException("no android entry")
            val urls = j.getJSONArray("urls").let { a -> List(a.length()) { a.getString(it) } }
                .filter { it.startsWith("https://") || it.startsWith("http://127.0.0.1") }
            require(urls.isNotEmpty()) { "no download url" }
            UpdateManifest(
                version = j.optString("version").ifEmpty { root.getString("version") }.trim().removePrefix("v"),
                code = j.getLong("code"),
                sha256 = j.getString("sha256").lowercase(),
                size = j.optLong("size", -1L),
                notes = j.optString("notes").ifEmpty { root.optString("notes", "") },
                urls = urls,
            )
        } catch (e: Exception) {
            Log.w(TAG, "manifest ${conn.url}: ${e.message}")
            null
        }

    private fun downloadAndVerify(m: UpdateManifest): File {
        dir.mkdirs()
        val part = File(dir, "download.part")
        var lastError: Exception? = null
        for (url in m.urls) {
            try {
                val digest = MessageDigest.getInstance("SHA-256")
                val conn = open(url, 15_000)
                activeConn = conn
                try {
                    if (cancelRequested) throw DownloadCancelledException()
                    if (conn.responseCode !in 200..299) throw IllegalStateException("HTTP ${conn.responseCode}")
                    val total = m.size.takeIf { it > 0 } ?: conn.contentLengthLong
                    var got = 0L
                    var lastEmit = 0L
                    conn.inputStream.use { input ->
                        part.outputStream().use { out ->
                            val buf = ByteArray(64 * 1024)
                            while (true) {
                                if (cancelRequested) throw DownloadCancelledException()
                                val n = input.read(buf)
                                if (n < 0) break
                                out.write(buf, 0, n)
                                digest.update(buf, 0, n)
                                got += n
                                if (got - lastEmit > 256 * 1024) {
                                    lastEmit = got
                                    if (!cancelRequested) {
                                        _phase.value = UpdatePhase.Downloading(m, got, total)
                                    }
                                }
                            }
                        }
                    }
                } finally {
                    activeConn = null
                    conn.disconnect()
                }
                if (cancelRequested) throw DownloadCancelledException()
                val hex = digest.digest().joinToString("") { "%02x".format(it) }
                verifyApk(part, m, precomputedSha256 = hex)
                val apk = apkFile(m)
                apk.delete()
                if (!part.renameTo(apk)) throw IllegalStateException("保存安装包失败")
                return apk
            } catch (e: Exception) {
                part.delete()
                if (cancelRequested) throw DownloadCancelledException()
                lastError = e
                Log.w(TAG, "download $url: ${e.message}")
            }
        }
        throw lastError ?: IllegalStateException("没有可用的下载地址")
    }

    private fun verifyApk(apk: File, m: UpdateManifest, precomputedSha256: String? = null) {
        val hex = precomputedSha256 ?: sha256Of(apk)
        if (hex != m.sha256) throw IllegalStateException("安装包校验失败，请重试")
        val pm = ctx.packageManager
        val theirs = pm.getPackageArchiveInfo(apk.path, PackageManager.GET_SIGNING_CERTIFICATES)
            ?: throw IllegalStateException("安装包已损坏")
        if (theirs.packageName != ctx.packageName) throw IllegalStateException("安装包不是本应用")
        if (theirs.longVersionCode <= currentCode) {
            throw IllegalStateException("安装包版本不高于当前版本，已拒绝安装")
        }
        if (theirs.longVersionCode != m.code) {
            throw IllegalStateException("安装包版本号与清单不一致，已拒绝安装")
        }
        val mine = packageInfo(PackageManager.GET_SIGNING_CERTIFICATES)
            ?: throw IllegalStateException("读取本机签名失败")
        val installedSigners = signers(mine)
        if (installedSigners.isEmpty() || signers(theirs) != installedSigners) {
            throw IllegalStateException("安装包签名不一致，已拒绝安装")
        }
    }

    private fun sha256Of(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buf = ByteArray(64 * 1024)
            while (true) {
                val n = input.read(buf)
                if (n < 0) break
                digest.update(buf, 0, n)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }

    private fun signers(info: PackageInfo): Set<String> {
        val si = info.signingInfo ?: return emptySet()
        val certs = if (si.hasMultipleSigners()) si.apkContentsSigners else si.signingCertificateHistory?.takeLast(1)?.toTypedArray()
        val md = MessageDigest.getInstance("SHA-256")
        return certs.orEmpty().map { s -> md.digest(s.toByteArray()).joinToString("") { "%02x".format(it) } }.toSet()
    }

    private fun apkFile(m: UpdateManifest) = File(dir, "remote-control-${m.code}.apk")

    private fun readyFileFor(m: UpdateManifest): File? {
        val f = apkFile(m)
        if (!f.isFile) return null
        return try {
            verifyApk(f, m)
            f
        } catch (e: Exception) {
            Log.w(TAG, "cached apk rejected: ${e.message}")
            f.delete()
            null
        }
    }

    /** Drop downloaded APKs that are already installed (or older). */
    private fun cleanupOld() {
        dir.listFiles()?.forEach { f ->
            val code = f.name.removePrefix("remote-control-").removeSuffix(".apk").toLongOrNull()
            if (f.name == "download.part" || (code != null && code <= currentCode)) f.delete()
        }
    }

    private fun open(url: String, timeoutMs: Int): HttpURLConnection =
        (URL(url).openConnection() as HttpURLConnection).apply {
            connectTimeout = timeoutMs
            readTimeout = timeoutMs
            instanceFollowRedirects = true
            setRequestProperty("User-Agent", "remote-control-android/$currentVersion")
            setRequestProperty("Cache-Control", "no-cache")
        }

    @Suppress("DEPRECATION")
    private fun packageInfo(flags: Int): PackageInfo? = runCatching {
        ctx.packageManager.getPackageInfo(ctx.packageName, flags)
    }.getOrNull()

    private class DownloadCancelledException : Exception()

    companion object {
        private const val TAG = "AppUpdater"
    }
}

internal fun releasePhase(m: UpdateManifest, installedCode: Long, readOnly: Boolean, upstreamBaseCode: Long): UpdatePhase =
    when {
        readOnly -> UpdatePhase.Upstream(m.version, m.code > upstreamBaseCode)
        m.code > installedCode -> UpdatePhase.Available(m)
        else -> UpdatePhase.UpToDate
    }

/** Wait for both mirrors up to one deadline; a usable update only waits briefly for a newer peer. */
internal fun queryUpdateMirrors(installedCode: Long, mirrors: List<Callable<UpdateManifest?>>): UpdateManifest? {
    val pool = Executors.newFixedThreadPool(2)
    val completed = ExecutorCompletionService<UpdateManifest?>(pool)
    var deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(8)
    val replies = mutableListOf<UpdateManifest>()
    try {
        mirrors.forEach { completed.submit(it) }
        for (i in mirrors.indices) {
            val result = completed.poll(deadline - System.nanoTime(), TimeUnit.NANOSECONDS) ?: break
            val m = result.get() ?: continue
            replies += m
            if (m.code > installedCode) {
                deadline = minOf(deadline, System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(500))
            }
        }
    } finally {
        pool.shutdownNow()
    }
    val latest = replies.maxByOrNull { it.code } ?: return null
    check(replies.none { it.code == latest.code && it.sha256 != latest.sha256 }) { "更新源的同一版本校验值不一致，请稍后重试" }
    return latest
}
