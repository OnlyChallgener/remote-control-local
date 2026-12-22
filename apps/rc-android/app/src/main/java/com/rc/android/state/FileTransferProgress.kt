package com.rc.android.state

internal enum class FileTransferPhase { Preparing, Queued, Transferring, Saving }

internal data class FileTransferProgress(
    val peer: String,
    val receiving: Boolean,
    val phase: FileTransferPhase,
    val bytesDone: Long? = null,
    val bytesTotal: Long? = null,
    val bytesPerSecond: Long? = null,
    val lastByteChangeMs: Long? = null,
) {
    val awaitingReceipt: Boolean
        get() = phase == FileTransferPhase.Transferring && bytesTotal != null &&
            bytesTotal > 0 && bytesDone == bytesTotal

    fun currentSpeed(nowMs: Long): Long? {
        if (phase != FileTransferPhase.Transferring || awaitingReceipt) return null
        val sampled = lastByteChangeMs ?: return null
        if (nowMs - sampled !in 0..2_000) return null
        return bytesPerSecond?.takeIf { it >= 0 }
    }

    val activePercent: Int?
        get() {
            if (phase != FileTransferPhase.Transferring) return null
            val done = bytesDone?.takeIf { it >= 0 } ?: return null
            val total = bytesTotal?.takeIf { it > 0 } ?: return null
            return ((done.toDouble() / total) * 100.0).toInt().coerceIn(0, 100)
        }
}

internal data class SendSelection(val staged: Int, val skipped: Int)

/** Preserve the outcome of the original picker selection independently of the native subset. */
internal inline fun <T> stageFileSelection(
    items: List<T>, onSkip: (Exception) -> Unit, stage: (T) -> Unit,
): SendSelection {
    var staged = 0
    for (item in items) {
        try {
            stage(item)
            staged++
        } catch (e: Exception) {
            if (e !is SecurityException && e !is java.io.IOException && e !is IllegalArgumentException) throw e
            onSkip(e)
        }
    }
    return SendSelection(staged, items.size - staged)
}

internal sealed interface FileCompletionNotice {
    object Sent : FileCompletionNotice
    object Received : FileCompletionNotice
    data class PartialSend(val sent: Int, val skipped: Int) : FileCompletionNotice

    fun title(en: Boolean): String = when (this) {
        Sent -> if (en) "Files sent" else "文件发送完成"
        Received -> if (en) "Files received" else "文件接收完成"
        is PartialSend -> if (en) "Sent: $sent · Skipped: $skipped" else "已发送 ${sent} 个文件，跳过 ${skipped} 个"
    }
}

/** Only a confirmed store may produce a full or partial completion notification. */
internal fun fileCompletionNotice(
    state: String,
    fileJob: Boolean,
    receiving: Boolean,
    transferError: Boolean,
    saveFailures: Int,
    savedFiles: Int,
    selection: SendSelection? = null,
): FileCompletionNotice? = when {
    state != "completed" || !fileJob || transferError || saveFailures != 0 -> null
    receiving -> FileCompletionNotice.Received.takeIf { savedFiles > 0 }
    selection?.staged == 0 -> null
    selection != null && selection.skipped > 0 -> FileCompletionNotice.PartialSend(selection.staged, selection.skipped)
    else -> FileCompletionNotice.Sent
}

internal fun formatFileTransferSpeed(bytesPerSecond: Long, locale: java.util.Locale): String {
    val bps = bytesPerSecond.coerceAtLeast(0)
    if (bps == 0L) return "0 KB/s"
    if (bps < 100L) return "<0.1 KB/s"
    val units = listOf("KB/s", "MB/s", "GB/s", "TB/s", "PB/s")
    var value = bps / 1_000.0
    var unit = 0
    while (value >= 999.95 && unit < units.lastIndex) {
        value /= 1_000
        unit++
    }
    return String.format(locale, "%.1f %s", value, units[unit])
}
