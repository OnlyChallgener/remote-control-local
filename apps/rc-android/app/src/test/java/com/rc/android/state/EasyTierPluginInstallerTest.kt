package com.rc.android.state

import java.nio.file.Files
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class EasyTierPluginInstallerTest {
    @get:Rule val tmp = TemporaryFolder()
    private val digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"

    @Test fun missingPluginAndUntrustedBytesAreNeverPublished() {
        val files = tmp.root
        assertFalse(EasyTierPluginInstaller.installed(files))
        for ((bytes, size) in listOf("bad" to 3L, "abcd" to 3L, "ab" to 3L)) {
            assertThrows(IllegalArgumentException::class.java) {
                EasyTierPluginInstaller.publish(files, bytes.byteInputStream(), digest, size)
            }
            assertFalse(EasyTierPluginInstaller.installed(files))
            assertTrue(EasyTierPluginInstaller.library(files).parentFile!!.list()!!.isEmpty())
        }
    }

    @Test fun verifiedBytesArePublishedAndBadReplacementPreservesThem() {
        val files = tmp.root
        EasyTierPluginInstaller.publish(files, "abc".byteInputStream(), digest, 3)
        val lib = EasyTierPluginInstaller.library(files)
        try {
            assertThrows(IllegalArgumentException::class.java) {
                EasyTierPluginInstaller.publish(files, "bad".byteInputStream(), digest, 3)
            }
            assertArrayEquals("abc".toByteArray(), Files.readAllBytes(lib.toPath()))
        } finally {
            // Windows test host denies unlink of readonly files; Android uses directory permissions.
            assertTrue(lib.setWritable(true))
        }
        EasyTierPluginInstaller.uninstall(files)
        assertFalse(EasyTierPluginInstaller.installed(files))
    }

    @Test fun candidateUrlsPreferMirrorListAndDeduplicateFallback() {
        assertEquals(
            listOf("https://cnb.cool/a/b", "https://github.com/a/b"),
            EasyTierPluginInstaller.candidateUrls(
                listOf("https://cnb.cool/a/b", "https://github.com/a/b"),
                "https://github.com/a/b",
            ),
        )
    }
}
