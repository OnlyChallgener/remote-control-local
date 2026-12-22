package com.rc.android.ui

import androidx.compose.ui.geometry.Offset
import com.rc.android.video.PresentedPixels
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class OriginalPixelZoomTest {
    @Test fun zoomUsesPhysicalViewportAndDecodedFrameSize() {
        for ((cw, ch) in listOf(1080f to 2400f, 2400f to 1080f, 1080f to 1920f, 499f to 351f)) {
            for ((sw, sh) in listOf(1920 to 1080, 720 to 1280, 321 to 185, 7680 to 4320, 5120 to 1080, 1080 to 5120)) {
                val (w, h) = computeVideoRect(cw, ch, sw, sh)!!
                val z = originalPixelZoom(cw, ch, sw, sh)!!
                assertEquals(sw.toFloat(), w * z, 0.001f)
                assertEquals(sh.toFloat(), h * z, 0.001f)
            }
        }
    }

    @Test fun missingOrInvalidGeometryCannotEnablePixelMode() {
        assertNull(originalPixelZoom(0f, 800f, 1920, 1080))
        assertNull(originalPixelZoom(800f, Float.NaN, 1920, 1080))
        assertNull(originalPixelZoom(800f, 800f, 0, 1080))
        assertNull(originalPixelZoom(Float.POSITIVE_INFINITY, 800f, 100, 1080))
    }

    @Test fun aFrameSmallerThanTheViewportRemainsCentered() {
        val z = originalPixelZoom(2400f, 1080f, 320, 240)!!
        val (x, y) = clampPanOffset(50f, -50f, z, 2400f, 1080f, 320, 240)
        assertEquals(0f, x, 0f)
        assertEquals(0f, y, 0f)
    }

    @Test fun exactInputUsesNewFrameEvenWithStaleFitScaleAfterDisplaySwitch() {
        val oldScale = originalPixelZoom(1001f, 801f, 1920, 1080)!!
        for ((w, h) in listOf(5120 to 1080, 1080 to 5120, 321 to 185)) {
            for ((cw, ch) in listOf(1001f to 801f, 801f to 1001f)) {
                val left = kotlin.math.floor((cw - w) / 2f + 17.3f + .5f)
                val top = kotlin.math.floor((ch - h) / 2f - 6.8f + .5f)
                val pos = mapStreamToScreen(.5f, .75f, cw, ch, w, h, oldScale, 17.3f, -6.8f, true)!!
                assertEquals(left + w / 2f, pos.x, 0f)
                assertEquals(top + .75f * h, pos.y, 0f)
                val n = mapScreenToStream(pos,cw,ch,w,h,oldScale,17.3f,-6.8f,false,true)!!
                assertEquals(.5f, n.first, 0f); assertEquals(.75f, n.second, 0f)
                assertNull(mapScreenToStream(Offset(left-1f,top),cw,ch,w,h,oldScale,17.3f,-6.8f,false,true))
            }
        }
    }

    @Test fun smallFramePinchTransitionsSmoothlyAndKeepsItsAnchor() {
        val c = Offset(620f, 440f)
        val a = originalGestureStep(0f,0f,c,c,100f,105f,1920f,1080f,1280,720,1f,0f,0f)!!
        assertFalse(a.originalPixels); assertEquals(.7f, a.viewport.zoomScale, .00001f)
        val b = computePinchPanStep(a.viewport.zoomScale,0f,0f,c,c,105f,102f,
            1920f,1080f,1280,720, pixelZoomAnchor = 2f/3f)
        assertEquals(.68f,b.zoomScale,.00001f)
    }

    @Test fun oversizedFramePinchDownDoesNotJumpToSix() {
        val c = Offset(300f,300f)
        val a = originalGestureStep(0f,0f,c,c,100f,98f,640f,360f,5120,1080,1f,0f,0f)!!
        assertFalse(a.originalPixels); assertEquals(7.84f, a.viewport.zoomScale, .0001f)
    }

    @Test fun sameDirectionPanInLetterboxRetainsExactPixelModeAndBounds() {
        val prev = Offset(300f,50f); val next = Offset(325f,75f)
        val a = originalGestureStep(0f,0f,prev,next,100f,100f,800f,800f,5120,300,1f,0f,0f)!!
        assertTrue(a.originalPixels)
        assertEquals(25f,a.viewport.panX,0f); assertEquals(0f,a.viewport.panY,0f)
        val b = originalGestureStep(2f,2f,prev,next,100f,100f,1920f,1080f,1280,720,1f,0f,0f)!!
        assertTrue(b.originalPixels); assertEquals(0f,b.viewport.panX,0f)
    }

    @Test fun menuHighlightsOnlyActualFitOrExplicitOriginal() {
        assertEquals(1,displayScaleSelection(true,1f,0f,0f))
        assertEquals(0,displayScaleSelection(false,1f,0f,0f))
        assertEquals(-1,displayScaleSelection(false,2f,0f,0f))
        assertEquals(-1,displayScaleSelection(false,.7f,0f,0f))
        assertEquals(-1,displayScaleSelection(false,1f,1f,0f))
    }

    @Test fun inputWaitsForPresentedFrameOnResizeOrMonitorSwitch() {
        val old = PresentedPixels(1001,801,1920,1080,-459f,-139f)
        assertFalse(old.matches(1001,801,5120,1080))
        assertFalse(old.matches(801,1001,1920,1080))
        val frame = PresentedPixels(1001,801,5120,1080,-2060f,-139f)
        assertTrue(frame.matches(1001,801,5120,1080))
        assertEquals(.5f, frame.toStream(500f,401f,false)!!.first, 0f)
        assertEquals(.5f, frame.toStream(500f,401f,false)!!.second, 0f)
        val small = PresentedPixels(1920,1080,1280,720,320f,180f)
        assertNull(small.toStream(319f,180f,false))
        assertEquals(0f,small.toStream(319f,180f,true)!!.first,0f)
    }
}
