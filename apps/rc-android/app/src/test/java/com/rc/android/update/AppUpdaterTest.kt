package com.rc.android.update

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import java.util.concurrent.Callable
import java.util.concurrent.CountDownLatch

class AppUpdaterTest {
    private val old = UpdateManifest("1", 1, "aaa", 0, "", emptyList())
    private val new = old.copy(version = "2", code = 2, sha256 = "bbb")

    @Test(timeout = 4_000)
    fun aNewReleaseDoesNotWaitForAnUnresponsiveMirror() {
        val entered = CountDownLatch(1)
        val stalled = CountDownLatch(1)
        try {
            val release = queryUpdateMirrors(1, listOf(
                Callable { entered.countDown(); stalled.await(); old },
                Callable { entered.await(); new },
            ))
            assertEquals(new, release)
        } finally {
            stalled.countDown()
        }
    }

    @Test
    fun newestReleaseWinsButAConflictingHashIsRejected() {
        assertEquals(new, queryUpdateMirrors(1, listOf(Callable { old }, Callable { new })))
        assertThrows(IllegalStateException::class.java) {
            queryUpdateMirrors(1, listOf(Callable { new }, Callable { new.copy(sha256 = "ccc") }))
        }
    }
}
