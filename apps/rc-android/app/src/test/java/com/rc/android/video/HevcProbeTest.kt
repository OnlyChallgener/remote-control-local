package com.rc.android.video

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HevcProbeTest {
    @Test fun regularDecoderWithHevcAmongItsTypes() {
        assertTrue(VideoDecoder.isHevcDecoder("arc.decoder", false, arrayOf("video/avc", "VIDEO/HEVC")))
    }

    @Test fun h264OnlyIsNotHevc() {
        assertFalse(VideoDecoder.isHevcDecoder("arc.hevc", false, arrayOf("video/avc")))
    }

    @Test fun noSupportedTypesIsNotHevc() {
        assertFalse(VideoDecoder.isHevcDecoder("arc.decoder", false, emptyArray()))
    }

    @Test fun hevcEncoderCannotDecode() {
        assertFalse(VideoDecoder.isHevcDecoder("arc.encoder", true, arrayOf("video/hevc")))
    }

    @Test fun secureOnlyHevcCannotDecodeClearVideo() {
        assertFalse(VideoDecoder.isHevcDecoder("vendor.hevc.SECURE", false, arrayOf("video/hevc")))
    }
}
