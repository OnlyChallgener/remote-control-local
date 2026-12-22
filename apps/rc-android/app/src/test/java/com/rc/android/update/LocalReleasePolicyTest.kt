package com.rc.android.update

import org.junit.Assert.assertEquals
import org.junit.Test

class LocalReleasePolicyTest {
    private fun manifest(name: String, code: Long) = UpdateManifest(name, code, "hash", 800, "", listOf("https://example.invalid/app.apk"))
    private val base = 100300701L

    @Test fun everyUpstreamVersionRemainsInformational() {
        for ((code, version) in listOf(base - 2 to "1.3.6", base to "1.3.7-rc.1", base + 1 to "1.3.7-rc.2", base + 98 to "1.3.7")) {
            assertEquals(UpdatePhase.Upstream(version, code > base), releasePhase(manifest(version, code), 1, true, base))
        }
    }
    @Test fun officialBuildRetainsItsNormalUpdatePath() {
        val next = manifest("1.3.7", base + 98)
        assertEquals(UpdatePhase.Available(next), releasePhase(next, base, false, base))
        assertEquals(UpdatePhase.UpToDate, releasePhase(next, next.code, false, base))
    }
}
