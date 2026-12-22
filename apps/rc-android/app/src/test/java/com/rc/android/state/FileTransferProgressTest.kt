package com.rc.android.state

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class FileTransferProgressTest {
    private fun measure(done: Long?, total: Long?, phase: FileTransferPhase = FileTransferPhase.Transferring) =
        FileTransferProgress("peer", false, phase, done, total).activePercent

    @Test fun missingAndZeroTotalsNeverShowFakeProgress() {
        assertNull(measure(12, null))
        assertNull(measure(0, 0))
        assertNull(measure(-1, 100))
        assertNull(measure(null, 100))
    }

    @Test fun fullByteCountRemainsSeparateFromTheCompletionReceipt() {
        assertEquals(25, measure(128, 512))
        assertEquals(100, measure(512, 512))
        assertEquals(100, measure(Long.MAX_VALUE, 512))
        val p = FileTransferProgress("peer", false, FileTransferPhase.Transferring, 512, 512, 100, 50)
        assertEquals(true, p.awaitingReceipt)
        assertNull(p.currentSpeed(60))
    }

    @Test fun oldSpeedsExpireWhenNoMoreBytesMove() {
        val p = FileTransferProgress("peer", false, FileTransferPhase.Transferring, 10, 20, 5, 50)
        assertEquals(5L, p.currentSpeed(55))
        assertNull(p.currentSpeed(2_051))
    }

    @Test fun completionNotificationWaitsForConfirmedFileSendOrLocalSave() {
        assertEquals(FileCompletionNotice.Sent, fileCompletionNotice("completed", true, false, false, 0, 0))
        assertEquals(FileCompletionNotice.Received, fileCompletionNotice("completed", true, true, false, 0, 2))
        assertNull(fileCompletionNotice("completed", true, true, false, 0, 0))
        assertNull(fileCompletionNotice("completed", true, true, false, 1, 1))
        assertNull(fileCompletionNotice("completed", true, false, true, 0, 0))
        assertNull(fileCompletionNotice("completed", false, false, false, 0, 0))
        for (status in listOf("running", "queued", "failed", "canceled")) {
            assertNull(fileCompletionNotice(status, true, false, false, 0, 1))
        }
    }

    @Test fun unreadablePickerItemKeepsValidFilesWithoutAnnouncingFullBatchSuccess() {
        val staged = mutableListOf<String>()
        var skips = 0
        val selection = stageFileSelection(listOf("readable", "revoked", "unreadable", "also readable"), { skips++ }) {
            when (it) {
                "revoked" -> throw SecurityException("grant revoked")
                "unreadable" -> throw java.io.IOException("unreadable")
                else -> staged += it
            }
        }
        assertEquals(listOf("readable", "also readable"), staged)
        assertEquals(2, skips)
        val notice = fileCompletionNotice("completed", true, false, false, 0, 0, selection)
        assertEquals(FileCompletionNotice.PartialSend(2, 2), notice)
        assertEquals("Sent: 2 · Skipped: 2", notice?.title(true))
        assertEquals("已发送 2 个文件，跳过 2 个", notice?.title(false))
        for (state in listOf("running", "failed", "canceled")) {
            assertNull(fileCompletionNotice(state, true, false, false, 0, 0, selection))
        }
        assertNull(fileCompletionNotice("completed", true, false, true, 0, 0, selection))
    }

    @Test fun noReadableItemsCannotNotifyEvenIfGivenASpuriousCompletion() {
        val selection = stageFileSelection(listOf("revoked"), {}) { throw SecurityException() }
        assertEquals(SendSelection(0, 1), selection)
        assertNull(fileCompletionNotice("completed", true, false, false, 0, 0, selection))
    }

    @Test fun speedNeverUsesBytesPerSecondAsTheDisplayedUnit() {
        val us = java.util.Locale.US
        assertEquals("0 KB/s", formatFileTransferSpeed(0, us))
        assertEquals("<0.1 KB/s", formatFileTransferSpeed(99, us))
        assertEquals("0.1 KB/s", formatFileTransferSpeed(100, us))
        assertEquals("768.0 KB/s", formatFileTransferSpeed(768_000, us))
        assertEquals("1.2 MB/s", formatFileTransferSpeed(1_200_000, us))
    }

    @Test fun preparationAndSavingShowTheirOwnIndeterminatePhases() {
        assertNull(measure(10, 10, FileTransferPhase.Preparing))
        assertNull(measure(10, 10, FileTransferPhase.Saving))
    }
}
