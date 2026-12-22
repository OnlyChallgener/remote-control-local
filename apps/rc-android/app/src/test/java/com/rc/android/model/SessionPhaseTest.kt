package com.rc.android.model

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionPhaseTest {
    @Test fun backCancelsAWaitAtOnce() {
        assertTrue(SessionPhase.Connecting.backLeavesAtOnce())
        assertTrue(SessionPhase.WaitingConsent.backLeavesAtOnce())
        assertTrue(SessionPhase.Error.backLeavesAtOnce())
        assertTrue(SessionPhase.Disconnected.backLeavesAtOnce())
        assertTrue(SessionPhase.Idle.backLeavesAtOnce())
    }

    @Test fun backAsksTwiceBeforeCuttingALiveSession() {
        assertFalse(SessionPhase.Connected.backLeavesAtOnce())
        assertFalse(SessionPhase.Paused.backLeavesAtOnce())
    }
}
