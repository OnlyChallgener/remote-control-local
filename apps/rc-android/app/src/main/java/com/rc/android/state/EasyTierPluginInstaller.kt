package com.rc.android.state

import java.io.File
import java.io.IOException
import java.io.InputStream
import java.net.URL
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.MessageDigest
import javax.net.ssl.HttpsURLConnection
import org.json.JSONObject

/** The QR format has no installer URL. Only these fixed release manifests supply the digest. */
internal object EasyTierPluginInstaller {
    private val MANIFESTS = listOf(
        "https://cnb.cool/peteroooooooo/rc-easytier-plugin/-/releases/download/latest/manifest.json",
        "https://github.com/Peteroooooooo/rc-easytier-plugin/releases/latest/download/manifest.json",
    )
    private const val MAX_LIBRARY = 128L * 1024 * 1024
    fun library(files: File) = File(files, "easytier/librc_easytier.so")

    fun installed(files: File) = library(files).isFile

    private fun <T> download(url: URL, read: (InputStream) -> T): T {
        var current = url
        repeat(6) {
            require(current.protocol == "https" && current.userInfo == null)
            val conn = current.openConnection() as HttpsURLConnection
            try {
                conn.instanceFollowRedirects = false
                conn.connectTimeout = 10_000
                conn.readTimeout = 30_000
                when (conn.responseCode) {
                    200 -> return conn.inputStream.use(read)
                    301, 302, 303, 307, 308 -> current = URL(current,
                        conn.getHeaderField("Location") ?: throw IOException("Missing redirect"))
                    else -> throw IOException("HTTP " + conn.responseCode)
                }
            } finally { conn.disconnect() }
        }
        throw IOException("Too many redirects")
    }

    internal fun candidateUrls(urls: List<String>, fallbackUrl: String?): List<String> {
        val out = LinkedHashSet<String>()
        for (u in urls) {
            val trimmed = u.trim()
            if (trimmed.isNotEmpty()) out.add(trimmed)
        }
        val single = fallbackUrl?.trim().orEmpty()
        if (single.isNotEmpty()) out.add(single)
        return out.toList()
    }

    private fun extractCandidateUrls(entry: JSONObject): List<String> {
        val urls = mutableListOf<String>()
        val arr = entry.optJSONArray("urls")
        if (arr != null) {
            for (i in 0 until arr.length()) {
                urls.add(arr.optString(i, ""))
            }
        }
        return candidateUrls(urls, entry.optString("url", ""))
    }

    private fun fetchManifestEntry(): JSONObject {
        var lastError: Exception? = null
        for (manifestUrl in MANIFESTS) {
            try {
                return download(URL(manifestUrl)) { stream ->
                    val out = java.io.ByteArrayOutputStream()
                    val chunk = ByteArray(4096)
                    while (true) {
                        val n = stream.read(chunk)
                        if (n < 0) break
                        require(out.size() + n <= 65536)
                        out.write(chunk, 0, n)
                    }
                    JSONObject(out.toString("UTF-8")).getJSONObject("android_arm64")
                }
            } catch (e: Exception) {
                lastError = e
            }
        }
        throw lastError ?: IOException("No manifest URL configured")
    }

    @Synchronized fun install(files: File) {
        require(!installed(files))
        val entry = fetchManifestEntry()
        val size = entry.getLong("size")
        val digest = entry.getString("sha256")
        val urls = extractCandidateUrls(entry)
        require(urls.isNotEmpty()) { "Missing plugin download URL" }
        var lastError: Exception? = null
        for (u in urls) {
            try {
                download(URL(u)) { publish(files, it, digest, size) }
                return
            } catch (e: Exception) {
                lastError = e
            }
        }
        throw lastError ?: IOException("Plugin download failed")
    }

    internal fun publish(files: File, src: InputStream, digest: String, size: Long) {
        require(size in 1..MAX_LIBRARY && digest.matches(Regex("[0-9a-fA-F]{64}")))
        val dest = library(files).toPath()
        val dir = Files.createDirectories(dest.parent)
        val tmp = Files.createTempFile(dir, "room-", ".tmp")
        try {
            val sha = MessageDigest.getInstance("SHA-256")
            var count = 0L
            tmp.toFile().outputStream().use { out ->
                val buf = ByteArray(32768)
                while (true) {
                    val n = src.read(buf)
                    if (n < 0) break
                    count += n
                    require(count <= size)
                    sha.update(buf, 0, n)
                    out.write(buf, 0, n)
                }
                require(count == size && sha.digest().joinToString("") { "%02x".format(it) }.equals(digest, true))
                out.fd.sync()
            }
            check(tmp.toFile().setReadable(true, false) && tmp.toFile().setReadOnly())
            Files.move(tmp, dest, StandardCopyOption.ATOMIC_MOVE)
        } finally { Files.deleteIfExists(tmp) }
    }

    @Synchronized fun uninstall(files: File) { Files.deleteIfExists(library(files).toPath()) }
}
