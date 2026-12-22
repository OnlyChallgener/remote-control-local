package com.rc.android.state

import java.nio.ByteBuffer
import java.security.MessageDigest

internal class ClipboardPayload private constructor(val format: Int, val bytes: ByteArray, val text: String?) {
    val digest: ByteArray = MessageDigest.getInstance("SHA-256").run {
        update(format.toByte())
        digest(bytes)
    }

    companion object {
        const val TEXT = 1
        const val PNG = 2
        const val MAX_TEXT = 256 * 1024 // Allow headroom under Binder's transaction limit.
        const val MAX_PNG = 16 * 1024 * 1024
        const val MAX_PIXELS = 9_000_000L
        private val pngHeader = byteArrayOf(-119, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82)

        fun decode(format: Int, bytes: ByteArray): ClipboardPayload? {
            return when (format) {
                TEXT -> {
                    if (bytes.size !in 1..MAX_TEXT) return null
                    val text = try {
                        Charsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(bytes)).toString()
                    } catch (_: java.nio.charset.CharacterCodingException) { return null }
                    ClipboardPayload(TEXT, bytes, text)
                }
                PNG -> {
                    if (bytes.size !in 33..MAX_PNG || pngHeader.indices.any { bytes[it] != pngHeader[it] }) return null
                    val header = ByteBuffer.wrap(bytes)
                    val w = header.getInt(16)
                    val h = header.getInt(20)
                    if (w <= 0 || h <= 0 || w.toLong() * h > MAX_PIXELS) return null
                    ClipboardPayload(PNG, bytes, null)
                }
                else -> null
            }
        }
    }
}

internal class ClipboardSyncLogic {
    private var lastLocal: ByteArray? = null
    private var lastRemote: ByteArray? = null
    var pendingRemote: ClipboardPayload? = null
        private set
    var enabled: Boolean = true
        set(value) {
            if (field != value) reset()
            field = value
        }

    fun reset() {
        lastLocal = null
        lastRemote = null
        pendingRemote = null
    }

    fun outgoing(payload: ClipboardPayload, manual: Boolean): Boolean {
        if (!manual && (!enabled || payload.digest.contentEquals(lastRemote) || payload.digest.contentEquals(lastLocal))) return false
        lastLocal = payload.digest
        return true
    }

    fun receive(payload: ClipboardPayload) {
        if (enabled) pendingRemote = payload.takeUnless { it.digest.contentEquals(lastRemote) }
    }

    fun applied(payload: ClipboardPayload) {
        lastRemote = payload.digest
        discard(payload)
    }

    fun discard(payload: ClipboardPayload) {
        if (pendingRemote === payload) pendingRemote = null
    }
}
