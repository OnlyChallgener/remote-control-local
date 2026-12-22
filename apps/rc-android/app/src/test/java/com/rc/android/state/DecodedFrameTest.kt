package com.rc.android.state

import com.rc.android.model.RcUiState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class DecodedFrameTest {
    @Test fun delayedFirstFrameCannotReplaceANewSessionsSize() {
        var token = 1L
        val delayed = { state: RcUiState -> state.withDecodedFrame(token, 1L, 1920, 1080) }
        token = 2L
        val waiting = RcUiState()
        assertSame(waiting, delayed(waiting))
        val live = waiting.withDecodedFrame(token, 2L, 720, 1280)
        assertTrue(live.hasFirstFrame)
        assertEquals(720 to 1280, live.streamMeta.width to live.streamMeta.height)
        assertSame(live, delayed(live))
    }
}
