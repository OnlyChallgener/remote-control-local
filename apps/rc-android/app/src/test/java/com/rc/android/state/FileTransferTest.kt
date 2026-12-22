package com.rc.android.state

import android.content.Intent
import androidx.compose.runtime.mutableStateOf
import com.rc.android.model.AppLayer
import com.rc.android.ui.takeFileSendPeer
import java.io.IOException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class FileTransferTest {
    @Test fun startupCleanupLeavesActiveTransfersAndOtherCachesAlone() {
        val cache = java.nio.file.Files.createTempDirectory("file-transfer").toFile()
        try {
            val other = cache.resolve("other").apply { writeText("keep") }
            val root = cache.resolve("transfer")
            val part = root.resolve("job/.partial.rcpart")
            assertTrue(part.parentFile!!.mkdirs())
            part.writeText("partial")
            root.resolve("leftover").writeText("old")
            clearTransferCache(root, idle = false)
            assertTrue(part.exists())
            clearTransferCache(root, idle = true)
            assertTrue(root.list()!!.isEmpty())
            assertEquals("keep", other.readText())
        } finally {
            cache.deleteRecursively()
        }
    }

    @Test fun onlyBackgroundAppPostsIncomingTextNotification() {
        for (layer in AppLayer.values()) {
            assertFalse(shouldNotifyText(true, layer))
            assertTrue(shouldNotifyText(false, layer))
        }
    }

    @Test fun notificationRequiresAnUnlockedDeviceAndALiveTokenWithoutConsumingText() {
        val first = ReceivedText("peer", "job", "1", "hello")
        val link = ReceivedText("peer", "job", "2", "https://example.org")
        val queue = listOf(first, link)
        assertNull(queue.notificationText(link.token, true))
        assertNull(queue.notificationText(link.token, null))
        assertNull(queue.notificationText(null, false))
        assertNull(queue.notificationText(link.notificationTag, false))
        assertEquals(link, queue.notificationText(link.token, false))
        assertEquals(listOf(first, link), queue)
        assertNull((queue - link).notificationText(link.token, false))
    }

    @Test fun transferTextUsesUtf8BytesAndRejectsInvalidInput() {
        assertTrue(validTransferText("🚀".repeat(16_384)))
        assertFalse(validTransferText("🚀".repeat(16_384) + "x"))
        assertFalse(validTransferText("\uD800"))
        assertFalse(validTransferText("a\u0000b"))
        assertFalse(validTransferText("  \n"))
    }

    @Test fun onlyCompleteWebLinksCanBeOpened() {
        for (link in listOf("https://example.com/a:b?q=中文", "HTTP://localhost:8080/", "https://[::1]/")) {
            assertTrue(link, isWebLink(link))
        }
        for (text in listOf("https://", "https:///path", "see https://example.com", "https://a\n",
            "https://a b", "https://a\\b", "https://user@host", "https://a:70000", "file:///tmp", "intent://host")) {
            assertFalse(text, isWebLink(text))
        }
    }

    @Test fun shareIntentPrefersStreamsAndPreservesTextOnce() {
        val clip = listOf("https://example.org")
        assertEquals("https://example.org", sharedText(Intent.ACTION_SEND, false, clip.first(), clip))
        assertEquals("https://example.org", sharedText(Intent.ACTION_SEND, false, null, clip))
        assertEquals("A\nB", sharedText(Intent.ACTION_SEND_MULTIPLE, false, listOf("A", "B"), emptyList()))
        assertNull(sharedText(Intent.ACTION_SEND, true, "photo caption", clip))
        assertNull(sharedText(Intent.ACTION_VIEW, false, "ignore", clip))
    }

    @Test fun sanitizesDisplayNameWithoutLosingTheExtension() {
        assertEquals("shot_23_59_.jpg", transferFileName("album/shot:23:59\u0000.jpg"))
        assertEquals("_notes.txt", transferFileName("folder\\\u007fnotes.txt"))
        for (name in listOf(null, "", ".", "..", "   ")) assertEquals("file", transferFileName(name))
        assertEquals("application/vnd.android.package-archive", fileMime("test.APK"))
    }

    @Test fun takeFileSendPeerConsumesPendingPeerOnce() {
        val pendingPeer = mutableStateOf<String?>("device-A")
        assertEquals("device-A", takeFileSendPeer(pendingPeer))
        assertNull(takeFileSendPeer(pendingPeer))
    }

    @Test fun receiptsExcludeFailedFilesAndRetainPublishedOnesThroughCancellation() = runBlocking {
        val saved = mutableListOf<String>()
        val failures = mutableListOf<String?>()
        try {
            publishReceivedFiles(listOf("saved", "failed", "saved-after-failure", "cancel", "unattempted"), saved,
                publish = { path ->
                    if (path == "failed") throw IOException(path)
                    if (path == "cancel") throw CancellationException()
                },
                onFailure = { failures += it.message })
            fail("Cancellation was swallowed")
        } catch (_: CancellationException) {
            assertEquals(listOf("saved", "saved-after-failure"), saved)
            assertEquals(listOf("failed"), failures)
        }
    }

    @Test fun publishWithRollbackCancelsBeforeCommitAndReportsFailedDelete() = runBlocking {
        var committed = false
        var deleted = false
        var deleteFailed = false
        val job = kotlinx.coroutines.Job()
        try {
            kotlinx.coroutines.withContext(job) {
                publishWithRollback(
                    copy = { job.cancel() },
                    commit = {
                        committed = true
                        true
                    },
                    delete = {
                        deleted = true
                        0
                    },
                    onDeleteFailed = { deleteFailed = true },
                )
            }
            fail("Expected CancellationException")
        } catch (_: CancellationException) {
            assertFalse(committed)
            assertTrue(deleted)
            assertTrue(deleteFailed)
        }
    }

    @Test fun acknowledgeAndCleanupStillRunsCleanupWhenReceiptThrows() {
        var cleaned = false
        var errorMessage: String? = null
        val ok = acknowledgeAndCleanup(
            sendReceipt = { throw IllegalStateException("jni boom") },
            cleanup = { cleaned = true },
            onError = { errorMessage = it.message },
        )
        assertFalse(ok)
        assertTrue(cleaned)
        assertEquals("jni boom", errorMessage)
    }

    @Test fun staleClearedViewModelDoesNotNotifyWhenActiveOwnerIsForeground() {
        assertTrue(isUiForeground(ownerPresent = true, ownerInForeground = true, selfInForeground = false, selfCleared = true))
        assertFalse(isUiForeground(ownerPresent = true, ownerInForeground = false, selfInForeground = true, selfCleared = false))
        assertTrue(isUiForeground(ownerPresent = false, ownerInForeground = false, selfInForeground = true, selfCleared = false))
        assertFalse(isUiForeground(ownerPresent = false, ownerInForeground = false, selfInForeground = true, selfCleared = true))
    }
}
