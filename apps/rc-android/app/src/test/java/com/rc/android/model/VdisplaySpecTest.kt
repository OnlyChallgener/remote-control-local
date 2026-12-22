package com.rc.android.model

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class VdisplaySpecTest {
    @Test fun sizesTheHostRejectsAreRejectedHere() {
        assertFalse(vdisplaySpecValid(680, 1080, 60))
        assertFalse(vdisplaySpecValid(720, 1080, 60))
        assertFalse(vdisplaySpecValid(1280, 600, 60))
        assertFalse(vdisplaySpecValid(4096, 2160, 60))
        assertFalse(vdisplaySpecValid(1920, 1080, 59))
    }

    @Test fun eitherOrientationWorks() {
        assertTrue(vdisplaySpecValid(1080, 1280, 60))
        assertTrue(vdisplaySpecValid(1280, 720, 60))
        assertTrue(vdisplaySpecValid(720, 1280, 60))
        assertTrue(vdisplaySpecValid(1080, 2400, 120))
        assertTrue(vdisplaySpecValid(3840, 2160, 240))
    }
}
