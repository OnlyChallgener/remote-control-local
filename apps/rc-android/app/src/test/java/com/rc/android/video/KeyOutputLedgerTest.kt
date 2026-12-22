package com.rc.android.video

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class KeyOutputLedgerTest {
    @Test fun onlyExactOutputAcknowledgesOnce() {
        val keys = KeyOutputLedger()
        keys.record(101, 77)
        keys.record(102, 0) // cached replay or P-frame
        assertNull(keys.take(102))
        assertNull(keys.take(100))
        assertEquals(77L, keys.take(101))
        assertNull(keys.take(101))
    }

    @Test fun flushAndCapacityDropWithoutAcknowledging() {
        val keys = KeyOutputLedger()
        for (i in 1L..20L) keys.record(i, i + 99)
        assertNull(keys.take(4))
        assertEquals(104L, keys.take(5))
        keys.clear()
        assertNull(keys.take(20))
    }
}
