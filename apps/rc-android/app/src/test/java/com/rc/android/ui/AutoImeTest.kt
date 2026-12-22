package com.rc.android.ui

import androidx.compose.ui.geometry.Offset
import org.junit.Assert.*
import org.junit.Test

class AutoImeTest {
    private val ime = AutoIme()
    private val anchor = Offset(0.4f, 0.99f)
    private fun send(seq: Long) {
        assertTrue(ime.confirm(ime.interaction, anchor, 100L) { seq })
    }

    @Test fun matchesOnlyLatestUnexpiredTapAndDoesNotReplay() {
        send(1)
        ime.invalidate()
        send(2)
        ime.receive(1, 99, 110, false)
        assertNull(ime.owner)
        ime.receive(2, 7, 1100, false)
        assertEquals(AutoIme.Owner(7, anchor, true), ime.owner)
        ime.receive(2, 0, 1101, true)
        assertEquals(7L, ime.owner?.field)
        send(3)
        ime.receive(3, 0, 1101, true)
        assertEquals(7L, ime.owner?.field)
        send(4)
        ime.receive(4, 0, 150, true)
        assertNull(ime.owner)
    }

    @Test fun dismissalSuppressesThisFieldButNotAnother() {
        send(1)
        ime.receive(1, 7, 110, true)
        assertFalse(ime.owner!!.openedBar)
        ime.manual()
        ime.reset(clearDismissed = false) // Transient menu came and went.
        send(2)
        ime.receive(2, 7, 110, true)
        assertNull(ime.owner)
        send(3)
        ime.receive(3, 8, 110, true)
        assertEquals(AutoIme.Owner(8, anchor, false), ime.owner)
    }

    @Test fun staleGestureCannotSendAndManualTakeoverProtectsKeyboard() {
        val previous = ime.interaction
        ime.invalidate()
        assertFalse(ime.confirm(previous, anchor, 100) { error("obsolete tap sent") })
        send(1)
        ime.manual()
        ime.receive(1, 12, 150, true)
        assertNull(ime.owner)
        send(2)
        ime.receive(2, 12, 150, false)
        send(3)
        ime.manual()
        ime.receive(3, 0, 150, true)
        assertNull(ime.owner)
    }

    @Test fun takeoverResetsPendingOwnershipAndFieldSuppression() {
        send(1)
        ime.receive(1, 7, 101, false)
        ime.manual()
        send(2)
        ime.reset()
        ime.receive(2, 8, 110, false)
        assertNull(ime.owner)
        send(3)
        ime.receive(3, 7, 110, false)
        assertNotNull(ime.owner)
        ime.reset()
        assertNull(ime.owner)
    }
}
