package com.rc.android.state

import java.nio.ByteBuffer
import org.junit.Assert.*
import org.junit.Test

class ClipboardSyncLogicTest {
    private fun text(value: String) = checkNotNull(ClipboardPayload.decode(1, value.toByteArray()))

    @Test fun suppressesRemoteEchoAndAutomaticDuplicatesButAllowsManualResend() {
        val logic = ClipboardSyncLogic()
        val remote = text("你好")
        logic.receive(remote)
        assertSame(remote, logic.pendingRemote)
        logic.applied(remote)
        assertNull(logic.pendingRemote)
        assertFalse(logic.outgoing(text("你好"), manual = false))
        assertTrue(logic.outgoing(text("你好"), manual = true))
        assertTrue(logic.outgoing(text("different"), manual = false))
        assertFalse(logic.outgoing(text("different"), manual = false))
    }

    @Test fun latestDeferredPayloadWinsAndSessionResetClearsIt() {
        val logic = ClipboardSyncLogic()
        val older = text("A")
        val newer = text("B")
        logic.receive(older)
        logic.receive(newer)
        logic.applied(older)
        assertSame(newer, logic.pendingRemote)
        logic.reset()
        assertNull(logic.pendingRemote)
        assertTrue(logic.outgoing(older, manual = false))
    }

    @Test fun disabledDiscardsPendingAndAcceptsOnlyManualOutbound() {
        val logic = ClipboardSyncLogic()
        val payload = text("manual")
        logic.receive(payload)
        logic.enabled = false
        assertNull(logic.pendingRemote)
        logic.receive(payload)
        assertNull(logic.pendingRemote)
        assertFalse(logic.outgoing(payload, manual = false))
        assertTrue(logic.outgoing(payload, manual = true))
    }

    @Test fun rejectsInvalidFormatsTextAndPngDimensions() {
        assertNull(ClipboardPayload.decode(3, byteArrayOf(1)))
        assertNull(ClipboardPayload.decode(1, byteArrayOf(-1)))
        assertNull(ClipboardPayload.decode(1, ByteArray(ClipboardPayload.MAX_TEXT + 1)))
        val png = ByteBuffer.allocate(33).apply {
            put(byteArrayOf(-119, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82))
            putInt(1920); putInt(1080)
        }
        assertNotNull(ClipboardPayload.decode(2, png.array()))
        png.putInt(16, Int.MAX_VALUE)
        assertNull(ClipboardPayload.decode(2, png.array()))
    }
}
