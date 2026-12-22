package com.rc.android.input

import android.content.ContentResolver
import android.content.Context
import android.content.ContextWrapper
import com.rc.android.model.HapticLevel
import org.junit.Assert.*
import org.junit.Test
import kotlin.math.cos
import kotlin.math.sin

class VirtualKbmEngineTest : KbmInputSink, KbmTimerScheduler {
    private val events = mutableListOf<String>()
    private data class Timer(var at: Long, val period: Long, val run: () -> Unit)
    private val timers = mutableMapOf<String, Timer>()
    private var now = 0L
    private val engine = DefaultKbmGestureEngine(this, this)
    private val snapshot get() = engine.snapshot.value
    private val viewport = KbmViewport(1000f, 500f, 1f, false)
    private val w = KbmKeyCatalog.SCAN_W
    private val d = KbmKeyCatalog.SCAN_D

    override fun sendKey(scan: Int, down: Boolean) { events += "k$scan:$down" }
    override fun sendMouseButton(button: Int, down: Boolean) { events += "b$button:$down" }
    override fun sendMouseDelta(dx: Int, dy: Int) { events += "d$dx,$dy" }
    override fun sendWheel(delta: Int, horizontal: Boolean) { events += "w$delta:$horizontal" }
    override fun releaseAll() { assertTrue(timers.isEmpty()); events += "release" }
    override fun scheduleOnce(key: String, delayMs: Long, action: () -> Unit) {
        timers[key] = Timer(now + delayMs, 0, action)
    }
    override fun scheduleRepeat(key: String, initialDelayMs: Long, periodMs: Long, action: () -> Unit) {
        timers[key] = Timer(now + initialDelayMs, periodMs, action)
    }
    override fun cancel(key: String) { timers.remove(key) }
    override fun cancelAll() { timers.clear() }

    private fun advance(ms: Long) {
        val end = now + ms
        while (true) {
            val (key, timer) = timers.minByOrNull { it.value.at } ?: break
            if (timer.at > end) break
            now = timer.at
            if (timer.period > 0) timer.at += timer.period else timers.remove(key)
            timer.run()
        }
        now = end
    }

    private fun expect(vararg expected: String) {
        assertEquals(expected.toList(), events)
        events.clear()
    }

    private fun key(id: String, x: Float, vararg keys: String) =
        KbmControl(id, KbmControlType.KEY, x, 50f, binding = KbmBinding(keys.toList()))

    private fun mouse(action: KbmMouseAction) = KbmBinding(mouseAction = action)
    private val orb = KbmControl("orb", KbmControlType.LOOK_ORB, 20f, 50f)
    private val fire = KbmControl("fire", KbmControlType.FIRE_AIM, 40f, 50f, binding = mouse(KbmMouseAction.LMB))
    private val stick = KbmControl("stick", KbmControlType.STICK, 20f, 50f)
    private val wheel = KbmControl("wheel", KbmControlType.WHEEL, 50f, 50f,
        sectors = (0..5).map { KbmWheelSector(it, KbmBinding(listOf((it + 1).toString()))) })
    private val scroll = key("scroll", 60f).copy(binding = mouse(KbmMouseAction.WHEEL_DOWN))

    private fun setup(
        vararg controls: KbmControl,
        mode: KbmCameraMode = KbmCameraMode.PASSTHROUGH,
        sensitivity: Float = 1f,
        testing: Boolean = false,
        size: KbmViewport = viewport,
        blankTapMode: KbmBlankTapMode = KbmBlankTapMode.OFF,
    ) {
        val profile = KbmProfile("p", "Profile", false, mode, sensitivity,
            layouts = KbmLayouts(controls.toList(), controls.toList()),
            blankTapMode = blankTapMode)
        engine.updateConfig(profile, size, testing)
    }

    private fun down(id: Long, x: Int, y: Int = 250) = engine.onPointerDown(id, x.toFloat(), y.toFloat(), now)
    private fun move(id: Long, x: Int, y: Int = 250) = engine.onPointerMove(id, x.toFloat(), y.toFloat(), now)
    private fun up(id: Long, x: Int, y: Int = 250) = engine.onPointerUp(id, x.toFloat(), y.toFloat(), now)

    @Test fun combosAreModifierFirstAndSharedUntilLastRelease() {
        setup(key("a", 20f, "W", "Ctrl", "Shift"), key("b", 40f, "Ctrl"))
        down(1, 200)
        down(2, 400)
        expect("k29:true", "k42:true", "k$w:true")
        up(1, 200)
        expect("k$w:false", "k42:false")
        up(2, 400)
        expect("k29:false")
    }

    @Test fun reverseHitOrderMinimumDiameterAndToggleTap() {
        val top = key("top", 20f, "W").copy(scale = .65f, triggerMode = KbmTriggerMode.TOGGLE)
        setup(key("back", 20f, "D"), top, key("tap", 40f, "W").copy(triggerMode = KbmTriggerMode.TAP))
        down(1, 221)
        up(1, 221)
        assertEquals(setOf("top"), snapshot.activeToggleIds)
        down(2, 400)
        up(2, 400)
        advance(60)
        expect("k$w:true")
        down(1, 200)
        up(1, 200)
        assertTrue(snapshot.activeToggleIds.isEmpty())
        down(2, 400)
        up(2, 400)
        advance(59)
        expect("k$w:false", "k$w:true")
        advance(1)
        expect("k$w:false")
        assertFalse(down(3, 800))
    }

    @Test fun holdRepeatsUntilLostUpAndNonHoldIsOneShot() {
        setup(scroll, key("up", 80f).copy(binding = mouse(KbmMouseAction.WHEEL_UP), triggerMode = KbmTriggerMode.TAP))
        down(1, 600)
        down(2, 800)
        advance(219)
        expect("w-120:false", "w120:false")
        advance(111)
        expect("w-120:false", "w-120:false")
        engine.onSyncActivePointers(setOf(2L))
        assertEquals(setOf("up"), snapshot.pressedControlIds)
        advance(1000)
        expect()
    }

    @Test fun multiLookPointersAllContributeWithoutBlockingEachOther() {
        setup(fire, orb, mode = KbmCameraMode.FPS_LOOK, sensitivity = .5f)
        down(1, 800)
        move(1, 804) // +4 * 0.5 = +2
        down(2, 400)
        move(2, 401) // below 2dp slop -> not looking yet
        move(1, 806) // +2 * 0.5 = +1
        expect("d2,0", "b0:true", "d1,0")
        move(2, 405) // crosses 2dp slop -> delta 4 * 0.5 = +2
        down(3, 200)
        move(3, 201) // below 2dp slop
        move(1, 810) // blank finger still looks even after fire crossed slop: +4 * 0.5 = +2
        expect("d2,0", "d2,0")
        move(3, 205) // orb crosses 2dp slop -> RMB down, delta 4 * 0.5 = +2
        move(1, 814) // blank finger still looks: +4 * 0.5 = +2
        up(3, 205)
        up(2, 405)
        move(1, 818) // blank finger continues smoothly: +4 * 0.5 = +2
        expect("b1:true", "d2,0", "d2,0", "b1:false", "b0:false", "d2,0")
        up(1, 818)
    }

    @Test fun threeFingerFpsClawKeepsStickAndFireWhileBlankFingerLooksEvenAfterFireDrift() {
        setup(stick, fire, mode = KbmCameraMode.FPS_LOOK)
        down(1, 200)
        move(1, 200, 215)
        down(2, 400)
        move(2, 405) // thumb on FIRE_AIM drifts > 2dp while holding
        down(3, 800)
        move(3, 830, 240) // index finger drags blank area -> must still turn camera!
        expect("k$w:true", "b0:true", "d5,0", "d30,-10")
        assertEquals(setOf("stick", "fire"), snapshot.pressedControlIds)
        assertTrue(snapshot.isAimingOrFiring)

        // Further blank-area drag continues while FIRE_AIM stays held
        move(3, 860, 240)
        expect("d30,0")
        engine.onSyncActivePointers(setOf(1L, 3L))
        move(3, 865, 240)
        up(3, 865, 240)
        up(1, 200, 215)
        expect("b0:false", "d5,0", "k$w:false")
        assertEquals(KbmOverlaySnapshot(), snapshot)
    }

    @Test fun stationaryFpsOrbTimeoutHoldsRightAndBlankFingerStillLooks() {
        setup(orb, fire, mode = KbmCameraMode.FPS_LOOK)
        down(1, 800)
        down(2, 200)
        down(3, 400)
        advance(80)
        move(2, 201)
        move(1, 805)
        expect("b0:true", "b1:true", "d5,0")
        move(2, 204) // orb drags past 2dp: +3
        move(1, 815) // blank finger continues looking: +10
        up(1, 815)
        move(2, 208) // orb continues looking: +4
        up(2, 208)
        move(3, 405) // fire drags past 2dp: +5
        up(3, 405)
        expect("d3,0", "d10,0", "d4,0", "b1:false", "d5,0", "b0:false")
    }

    @Test fun orbTimeoutAndBlankMmoDragShareRightButton() {
        setup(orb, key("right", 40f).copy(binding = mouse(KbmMouseAction.RMB)), mode = KbmCameraMode.MMO_BLANK_RMB)
        assertFalse(down(1, 800))
        assertFalse(move(1, 805))
        assertFalse(up(1, 805))
        down(2, 200)
        advance(79)
        expect()
        advance(1)
        expect("b1:true")
        down(3, 400)
        down(4, 800)
        assertTrue(move(4, 807))
        move(2, 201)
        up(2, 201)
        up(3, 400)
        move(4, 810)
        expect("d7,0", "d1,0", "d3,0")
        assertTrue(up(4, 810))
        expect("b1:false")
    }

    @Test fun stickHasRadialAndDirectionalHysteresisAndSendsOnlyChanges() {
        setup(stick, key("w", 50f, "W"))
        down(1, 200)
        move(1, 200, 240)
        expect()
        move(1, 200, 239)
        move(1, 200, 241)
        expect("k$w:true")
        move(1, 210, 230)
        expect()
        move(1, 214, 230)
        move(1, 210, 230)
        expect("k$d:true")
        move(1, 205, 230)
        expect("k$d:false")
        move(1, 200, 242)
        expect("k$w:false")
        down(2, 500)
        move(1, 200, 100)
        assertEquals(0f to -37f, snapshot.stickKnobOffsetPx)
        up(1, 200, 100)
        expect("k$w:true")
        up(2, 500)
        expect("k$w:false")
    }

    @Test fun edgeClampedFixedStickAndKeyUseRenderedCentersAtScale() {
        val edgeStick = stick.copy(x = 4f, y = 94f, scale = 1.5f)
        val edgeKey = key("key", 96f, "D").copy(y = 6f, scale = 1.5f)
        setup(edgeStick, edgeKey, size = KbmViewport(1024f, 512f, 2f, false))
        // 118dp × 1.5 × 2px/dp / 2 = 177px; raw center is outside the rendered circle.
        assertTrue(down(1, 177, 335))
        assertEquals(177f to 335f, snapshot.stickCenterPx)
        assertEquals(0f to 0f, snapshot.stickKnobOffsetPx)
        expect()
        move(1, 177, 280)
        up(1, 177, 280)
        expect("k$w:true", "k$w:false")
        assertFalse(down(2, 41, 481))
        assertTrue(down(3, 898, 72))
        up(3, 898, 72)
        expect("k$d:true", "k$d:false")
    }

    @Test fun oversizedFixedStickUsesViewportMidpoint() {
        setup(stick.copy(x = 96f, y = 6f), size = KbmViewport(160f, 200f, 2f, true))
        assertTrue(down(1, 80, 100))
        assertEquals(80f to 100f, snapshot.stickCenterPx)
        up(1, 80, 100)
        expect()
    }

    @Test fun freeStickWakesOnlyInEmptyZoneAndClaimsOnePointer() {
        setup(stick.copy(stickMode = KbmStickMode.FREE), key("key", 30f, "W"))
        assertFalse(down(1, 450, 350))
        assertFalse(down(2, 300, 200))
        down(3, 300)
        assertFalse(snapshot.stickActive)
        up(3, 300)
        expect("k$w:true", "k$w:false")
        down(4, 100, 410)
        assertFalse(down(5, 150, 440))
        assertEquals(100f to 410f, snapshot.stickCenterPx)
        move(4, 80, 430)
        engine.onPointerCancel(4)
        assertFalse(snapshot.stickActive)
        assertNull(snapshot.stickCenterPx)
        expect("k31:true", "k30:true", "k31:false", "k30:false")
    }

    @Test fun shortTapLocksWheelWithPriorityOverControlsAndOutsideDismisses() {
        setup(wheel, key("under", 50f, "D").copy(y = 38f))
        down(1, 500)
        advance(139)
        up(1, 500)
        assertTrue(snapshot.wheelTapLocked)
        assertTrue(down(2, 500, 190))
        assertTrue(up(2, 500, 190))
        expect("k2:true")
        advance(60)
        expect("k2:false")
        assertNull(snapshot.expandedWheelControlId)
        down(3, 500)
        up(3, 500)
        assertTrue(down(4, 700))
        up(4, 700)
        assertFalse(snapshot.wheelTapLocked)
        expect()
    }

    @Test fun wheelTimerCenterCancelAndAllSixDragSectors() {
        setup(wheel)
        down(1, 500)
        advance(140)
        assertEquals("wheel", snapshot.expandedWheelControlId)
        assertFalse(snapshot.wheelTapLocked)
        move(1, 530)
        up(1, 505)
        expect()
        for (n in 0..5) {
            val angle = Math.toRadians(n * 60.0)
            val x = (500 + 60 * sin(angle)).toInt()
            val y = (250 - 60 * cos(angle)).toInt()
            down(2, 500)
            move(2, x, y)
            assertEquals(n, snapshot.wheelHighlightSector)
            up(2, x, y)
            expect("k${n+2}:true")
            advance(60)
            expect("k${n+2}:false")
            assertNull(snapshot.wheelCenterPx)
        }
    }

    @Test fun wheelHoldTracksCurrentFingerAndShortMovesRelativeToWheelCenter() {
        setup(wheel)
        down(1, 500, 240)
        move(1, 500, 234) // 6dp from DOWN, 16dp from the center.
        advance(139)
        assertNull(snapshot.expandedWheelControlId)
        advance(1)
        assertEquals(0, snapshot.wheelHighlightSector)
        move(1, 500, 241)
        assertNull(snapshot.wheelHighlightSector)
        move(1, 500, 235)
        assertEquals(0, snapshot.wheelHighlightSector)
        up(1, 500, 235)
        advance(60)
        expect("k2:true", "k2:false")
        assertNull(snapshot.expandedWheelControlId)
    }

    @Test fun wheelClampsAndDoesNotFireOnStationaryLongPressNearEdge() {
        setup(wheel.copy(x = 4f, y = 6f), size = viewport.copy(density = 2f))
        down(1, 40, 30)
        advance(145)
        assertEquals(180f to 180f, snapshot.wheelCenterPx)
        up(1, 40, 30)
        expect()
    }

    @Test fun unlockRequiresAnEdgeAndIgnoresRepeatedValues() {
        setup(scroll, mode = KbmCameraMode.FPS_LOOK)
        engine.onRemoteRelativeMouse(false)
        advance(KBM_AUTO_UNLOCK_DEBOUNCE_MS)
        assertFalse(snapshot.effectiveCursorUnlocked)
        engine.onRemoteRelativeMouse(true)
        advance(KBM_AUTO_RELOCK_DEBOUNCE_MS)
        down(2, 600)
        engine.onRemoteRelativeMouse(false)
        engine.onRemoteRelativeMouse(false)
        advance(KBM_AUTO_UNLOCK_DEBOUNCE_MS)
        expect("w-120:false", "w-120:false", "w-120:false", "release")
        assertTrue(snapshot.autoUnlocked)
        assertFalse(down(3, 600))
        engine.toggleManualCursorUnlock()
        engine.onRemoteRelativeMouse(false)
        advance(KBM_AUTO_UNLOCK_DEBOUNCE_MS)
        assertFalse(snapshot.effectiveCursorUnlocked)
        engine.toggleManualCursorUnlock()
        assertTrue(snapshot.effectiveCursorUnlocked)
        engine.onRemoteRelativeMouse(true)
        advance(KBM_AUTO_RELOCK_DEBOUNCE_MS)
        assertFalse(snapshot.effectiveCursorUnlocked)
        engine.toggleManualCursorUnlock()
        engine.onRemoteRelativeMouse(true)
        advance(KBM_AUTO_RELOCK_DEBOUNCE_MS)
        assertTrue(snapshot.effectiveCursorUnlocked)
        engine.onRemoteRelativeMouse(false)
        advance(KBM_AUTO_UNLOCK_DEBOUNCE_MS)
        engine.onRemoteRelativeMouse(true)
        advance(KBM_AUTO_RELOCK_DEBOUNCE_MS)
        assertFalse(snapshot.effectiveCursorUnlocked)
        assertFalse(snapshot.autoUnlocked)
    }

    @Test fun relativeBeforeConfigAndAcrossModeOrProfileChangeStillArmsUnlock() {
        engine.onRemoteRelativeMouse(true)
        setup(mode = KbmCameraMode.FPS_LOOK)
        advance(200)
        engine.onRemoteRelativeMouse(false)
        advance(350)
        assertTrue(snapshot.autoUnlocked)

        setup(mode = KbmCameraMode.PASSTHROUGH)
        engine.onRemoteRelativeMouse(true)
        advance(200)
        assertTrue(timers.isEmpty())
        setup(mode = KbmCameraMode.MMO_BLANK_RMB)
        advance(200)
        engine.onRemoteRelativeMouse(false)
        advance(350)
        assertTrue(snapshot.autoUnlocked)

        engine.onRemoteRelativeMouse(true)
        advance(200)
        engine.updateConfig(KbmProfile("next", "Next", false, KbmCameraMode.MMO_BLANK_RMB), viewport, false)
        advance(200)
        engine.onRemoteRelativeMouse(false)
        advance(350)
        assertTrue(snapshot.autoUnlocked)
    }

    @Test fun autoUnlockAndRelockUseExactBoundariesWithoutRestartOnRepeatedSamples() {
        setup(mode = KbmCameraMode.FPS_LOOK)
        engine.onRemoteRelativeMouse(true)
        advance(200)
        engine.onRemoteRelativeMouse(false)
        advance(349)
        assertFalse(snapshot.effectiveCursorUnlocked)
        engine.onRemoteRelativeMouse(false)
        advance(1)
        assertTrue(snapshot.autoUnlocked)
        engine.onRemoteRelativeMouse(true)
        advance(199)
        assertTrue(snapshot.autoUnlocked)
        engine.onRemoteRelativeMouse(true)
        advance(1)
        assertFalse(snapshot.effectiveCursorUnlocked)
        assertFalse(snapshot.autoUnlocked)
    }

    @Test fun releaseAndRotationRearmPendingTransitionsWithoutAnotherRemoteSample() {
        setup(fire, mode = KbmCameraMode.FPS_LOOK)
        engine.onRemoteRelativeMouse(true)
        advance(100)
        engine.releaseAll(false)
        advance(200)
        down(1, 400)
        engine.onRemoteRelativeMouse(false)
        advance(150)
        engine.releaseAll()
        expect("b0:true", "release")
        advance(350)
        assertTrue(snapshot.autoUnlocked)
        engine.onRemoteRelativeMouse(true)
        advance(100)
        setup(fire, mode = KbmCameraMode.FPS_LOOK, size = viewport.copy(isPortrait = true))
        advance(200)
        assertFalse(snapshot.effectiveCursorUnlocked)
        assertTrue(timers.isEmpty())
    }

    @Test fun autoUnlockClearsIdleWheelAndRearmedDebounceDoesNotReleaseTwice() {
        setup(wheel, mode = KbmCameraMode.FPS_LOOK)
        engine.onRemoteRelativeMouse(true)
        advance(200)
        down(1, 500)
        up(1, 500)
        assertTrue(snapshot.wheelTapLocked)
        engine.onRemoteRelativeMouse(false)
        advance(350)
        assertTrue(snapshot.autoUnlocked)
        assertFalse(snapshot.wheelTapLocked)
        assertNull(snapshot.expandedWheelControlId)
        engine.onRemoteRelativeMouse(true)
        advance(200)
        engine.onRemoteRelativeMouse(false)
        advance(100)
        engine.releaseAll(false)
        advance(350)
        assertTrue(snapshot.autoUnlocked)
        expect()
    }

    @Test fun manualOverrideDuringDebounceLastsUntilNextRemoteEdge() {
        setup(mode = KbmCameraMode.FPS_LOOK)
        engine.onRemoteRelativeMouse(true)
        advance(200)
        engine.onRemoteRelativeMouse(false)
        advance(349)
        engine.toggleManualCursorUnlock()
        engine.onRemoteRelativeMouse(false)
        engine.releaseAll(false)
        advance(500)
        assertTrue(snapshot.effectiveCursorUnlocked)
        assertFalse(snapshot.autoUnlocked)
        engine.onRemoteRelativeMouse(true)
        advance(200)
        assertFalse(snapshot.effectiveCursorUnlocked)

        engine.onRemoteRelativeMouse(false)
        advance(350)
        assertTrue(snapshot.autoUnlocked)
        engine.onRemoteRelativeMouse(true)
        advance(199)
        engine.toggleManualCursorUnlock()
        engine.onRemoteRelativeMouse(true)
        advance(500)
        assertFalse(snapshot.effectiveCursorUnlocked)
        engine.onRemoteRelativeMouse(false)
        advance(350)
        assertTrue(snapshot.autoUnlocked)
    }

    @Test fun transientRelativeMouseJitterDoesNotFlashUnlockOrRelock() {
        setup(fire, mode = KbmCameraMode.FPS_LOOK)
        // Brief true pulse before ever entering relative mode does not arm auto-unlock.
        engine.onRemoteRelativeMouse(true)
        advance(100)
        engine.onRemoteRelativeMouse(false)
        advance(500)
        assertFalse(snapshot.effectiveCursorUnlocked)

        // Stable true arms auto-unlock.
        engine.onRemoteRelativeMouse(true)
        advance(KBM_AUTO_RELOCK_DEBOUNCE_MS)
        down(1, 400)
        expect("b0:true")

        // Rapid false <-> true blips (<350ms) must not flash Restore KBM or release held input.
        repeat(5) {
            engine.onRemoteRelativeMouse(false)
            advance(150)
            engine.onRemoteRelativeMouse(true)
            advance(80)
        }
        assertFalse(snapshot.effectiveCursorUnlocked)
        assertFalse(snapshot.autoUnlocked)
        expect()

        // Stable false (>=350ms) cleanly auto-unlocks once.
        engine.onRemoteRelativeMouse(false)
        advance(KBM_AUTO_UNLOCK_DEBOUNCE_MS)
        expect("release")
        assertTrue(snapshot.effectiveCursorUnlocked)
        assertTrue(snapshot.autoUnlocked)

        // Rapid true <-> false blips (<200ms) while unlocked must not flash back to locked.
        repeat(5) {
            engine.onRemoteRelativeMouse(true)
            advance(100)
            engine.onRemoteRelativeMouse(false)
            advance(80)
        }
        assertTrue(snapshot.effectiveCursorUnlocked)
        assertTrue(snapshot.autoUnlocked)
    }

    @Test fun cancelAndReleaseDoNotLeaveTimerOrPhantomKeys() {
        setup(orb, scroll, wheel, key("W", 80f, "W"))
        down(1, 200)
        down(2, 600)
        down(3, 500)
        down(4, 800)
        engine.onPointerCancel(1)
        engine.onPointerCancel(4)
        expect("w-120:false", "k$w:true", "k$w:false")
        engine.releaseAll()
        advance(500)
        assertEquals(KbmOverlaySnapshot(), snapshot)
        expect("release")
        assertFalse(up(3, 500))
    }

    @Test fun configChangeWhileTapPendingSendsWireRelease() {
        setup(key("tap", 40f, "W").copy(triggerMode = KbmTriggerMode.TAP))
        down(1, 400)
        up(1, 400)
        expect("k$w:true")
        setup(key("other", 40f, "D"))
        advance(200)
        expect("release")
    }

    @Test fun unchangedConfigKeepsHoldsAndTestingNeverReachesSink() {
        setup(fire)
        down(1, 400)
        setup(fire)
        expect("b0:true")
        setup(fire, orb, scroll, testing = true)
        expect("release")
        down(1, 400)
        down(2, 200)
        down(3, 600)
        advance(400)
        move(2, 250)
        assertEquals(setOf("fire", "orb", "scroll"), snapshot.pressedControlIds)
        engine.releaseAll()
        expect()
        assertEquals(KbmOverlaySnapshot(), snapshot)
    }

    @Test fun fpsBlankTapModeOffAndLeft() {
        // OFF: tap and hold do nothing
        setup(mode = KbmCameraMode.FPS_LOOK, blankTapMode = KbmBlankTapMode.OFF)
        down(1, 800)
        up(1, 800)
        advance(100)
        down(2, 800)
        advance(300)
        up(2, 800)
        expect()

        // LEFT: tap sends LMB 60ms, hold >=220ms holds LMB until up (allowing aim), drag >=6dp cancels tap/hold
        setup(wheel, mode = KbmCameraMode.FPS_LOOK, blankTapMode = KbmBlankTapMode.LEFT)
        down(1, 800)
        advance(100)
        up(1, 800)
        expect("b0:true")
        advance(59)
        expect()
        advance(1)
        expect("b0:false")

        down(2, 800)
        advance(219)
        expect()
        advance(1)
        expect("b0:true")
        move(2, 815, 240)
        expect("d15,-10")
        up(2, 815, 240)
        expect("b0:false")
        advance(100)
        expect()

        down(3, 800)
        move(3, 806)
        advance(300)
        up(3, 806)
        expect("d6,0")

        // Dismissing a tap-locked wheel does not trigger blank-area tap
        down(3, 500)
        up(3, 500)
        assertTrue(snapshot.wheelTapLocked)
        down(4, 800)
        up(4, 800)
        advance(100)
        expect()
    }

    @Test fun fpsUpOnlySwipeUsesSameRadialSlopAsMove() {
        setup(mode = KbmCameraMode.FPS_LOOK, blankTapMode = KbmBlankTapMode.LEFT,
            size = viewport.copy(density = 2f))
        down(1, 800)
        up(1, 809, 259)
        down(2, 800)
        up(2, 812)
        advance(300)
        expect()
        down(3, 800)
        up(3, 811)
        advance(60)
        expect("b0:true", "b0:false")
    }

    @Test fun fourKeyAndModifierMouseCombosFollowCanonicalOrderAndRefCounting() {
        val ctrl = KbmKeyCatalog.idToScan("Ctrl")!!
        val shift = KbmKeyCatalog.idToScan("Shift")!!
        val alt = KbmKeyCatalog.idToScan("Alt")!!
        val win = KbmKeyCatalog.idToScan("Win")!!
        val cKey = KbmKeyCatalog.idToScan("C")!!

        val fourKey = key("four", 20f, "C", "Win", "Shift", "Ctrl")
        val modMouse = KbmControl("cm", KbmControlType.KEY, 40f, 50f,
            binding = KbmBinding(listOf("Alt", "Ctrl"), KbmMouseAction.LMB))
        setup(fourKey, modMouse)

        down(1, 200)
        expect("k$ctrl:true", "k$shift:true", "k$win:true", "k$cKey:true")

        // Second control shares Ctrl; only Alt and LMB should fire
        down(2, 400)
        expect("k$alt:true", "b0:true")

        // Releasing first control releases C, Win, Shift in reverse order, keeping Ctrl held
        up(1, 200)
        expect("k$cKey:false", "k$win:false", "k$shift:false")

        // Releasing second control releases LMB first, then Alt, then Ctrl
        up(2, 400)
        expect("b0:false", "k$alt:false", "k$ctrl:false")
    }

    @Test fun wheelActionCombosHoldAndTapModifiersCleanly() {
        val ctrl = KbmKeyCatalog.idToScan("Ctrl")!!
        val shift = KbmKeyCatalog.idToScan("Shift")!!
        val holdWheel = KbmControl("hw", KbmControlType.KEY, 20f, 50f,
            binding = KbmBinding(listOf("Ctrl"), KbmMouseAction.WHEEL_DOWN),
            triggerMode = KbmTriggerMode.HOLD)
        val tapWheel = KbmControl("tw", KbmControlType.KEY, 40f, 50f,
            binding = KbmBinding(listOf("Shift", "Ctrl"), KbmMouseAction.WHEEL_UP),
            triggerMode = KbmTriggerMode.TAP)
        setup(holdWheel, tapWheel)

        // HOLD: presses Ctrl, sends initial wheel, repeats wheel while held, releases Ctrl on up
        down(1, 200)
        expect("k$ctrl:true", "w-120:false")
        advance(220)
        expect("w-120:false")
        advance(110)
        expect("w-120:false")
        up(1, 200)
        expect("k$ctrl:false")

        // TAP: presses Ctrl+Shift, sends wheel, releases Shift then Ctrl after 60ms
        down(2, 400)
        up(2, 400)
        expect("k$ctrl:true", "k$shift:true", "w120:false")
        advance(59)
        expect()
        advance(1)
        expect("k$shift:false", "k$ctrl:false")
    }

    @Test fun isAimingOrFiringTracksFireAimBlankHoldAndLmbRmbKeysAndToggles() {
        val rmbHold = KbmControl("rmb", KbmControlType.KEY, 20f, 50f,
            binding = mouse(KbmMouseAction.RMB), triggerMode = KbmTriggerMode.HOLD)
        val rmbToggle = KbmControl("rmbT", KbmControlType.KEY, 60f, 50f,
            binding = mouse(KbmMouseAction.RMB), triggerMode = KbmTriggerMode.TOGGLE)
        val mmbHold = KbmControl("mmb", KbmControlType.KEY, 70f, 50f,
            binding = mouse(KbmMouseAction.MMB), triggerMode = KbmTriggerMode.HOLD)
        val plainKey = key("k", 80f, "W")

        setup(fire, rmbHold, rmbToggle, mmbHold, plainKey,
            mode = KbmCameraMode.FPS_LOOK, blankTapMode = KbmBlankTapMode.LEFT)
        assertFalse(snapshot.isAimingOrFiring)

        // Plain key and MMB do not trigger isAimingOrFiring
        down(1, 800)
        assertFalse(snapshot.isAimingOrFiring)
        up(1, 800)
        down(2, 700)
        assertFalse(snapshot.isAimingOrFiring)
        up(2, 700)

        // 1. FIRE_AIM control held
        down(3, 400)
        assertTrue(snapshot.isAimingOrFiring)
        up(3, 400)
        assertFalse(snapshot.isAimingOrFiring)

        // 2. FPS_LOOK blank-area long-hold updates immediately on timer fire
        down(4, 900)
        assertFalse(snapshot.isAimingOrFiring)
        advance(220)
        assertTrue(snapshot.isAimingOrFiring)
        up(4, 900)
        assertFalse(snapshot.isAimingOrFiring)

        // 3. KEY control with RMB held
        down(5, 200)
        assertTrue(snapshot.isAimingOrFiring)
        up(5, 200)
        assertFalse(snapshot.isAimingOrFiring)

        // 4. Toggled KEY control with RMB
        down(6, 600)
        up(6, 600)
        assertTrue(snapshot.isAimingOrFiring)
        // releaseAll clears isAimingOrFiring
        engine.releaseAll()
        assertFalse(snapshot.isAimingOrFiring)
    }

    @Test fun turboFiresImmediatelyRepeatsDeterministicallyAndStopsOnUpDuringHoldOrGap() {
        val turboEngine = DefaultKbmGestureEngine(this, this, jitterFactor = { 1.0f })
        val turboKey = key("t", 20f, "W").copy(triggerMode = KbmTriggerMode.TURBO, turboRateHz = 8)
        val profile = KbmProfile("p", "Profile", false, KbmCameraMode.PASSTHROUGH,
            layouts = KbmLayouts(listOf(turboKey), listOf(turboKey)))
        turboEngine.updateConfig(profile, viewport, false)

        // 8 Hz -> period=125ms, hold=53ms, gap=73ms
        assertTrue(turboEngine.onPointerDown(1, 200f, 250f, now))
        expect("k$w:true")
        advance(52)
        expect()
        advance(1)
        expect("k$w:false")
        advance(72)
        expect()
        advance(1)
        expect("k$w:true")

        // Pointer up during hold phase immediately releases key and cancels timers
        advance(20)
        expect()
        assertTrue(turboEngine.onPointerUp(1, 200f, 250f, now))
        expect("k$w:false")
        assertTrue(timers.isEmpty())
        advance(500)
        expect()

        // Pointer up during gap phase does not double-release and cancels next pulse
        assertTrue(turboEngine.onPointerDown(2, 200f, 250f, now))
        expect("k$w:true")
        advance(53)
        expect("k$w:false")
        advance(20)
        assertTrue(turboEngine.onPointerUp(2, 200f, 250f, now))
        expect()
        assertTrue(timers.isEmpty())
        advance(500)
        expect()
    }

    @Test fun turboRespectsJitterBoundsAndClampsHold() {
        val jitters = ArrayDeque(listOf(1.15f, 1.15f, 0.85f, 0.85f))
        val turboEngine = DefaultKbmGestureEngine(this, this, jitterFactor = { jitters.removeFirstOrNull() ?: 1.0f })
        // 4 Hz -> period=250ms, baseHold=90ms (clamped from 105ms), baseGap=160ms
        val turboKey = key("t", 20f, "W").copy(triggerMode = KbmTriggerMode.TURBO, turboRateHz = 4)
        val profile = KbmProfile("p", "Profile", false, KbmCameraMode.PASSTHROUGH,
            layouts = KbmLayouts(listOf(turboKey), listOf(turboKey)))
        turboEngine.updateConfig(profile, viewport, false)

        assertTrue(turboEngine.onPointerDown(1, 200f, 250f, now))
        expect("k$w:true")
        // Pulse 1: hold=min(90, round(90*1.15))=90ms, gap=round(160*1.15)=184ms
        advance(89)
        expect()
        advance(1)
        expect("k$w:false")
        advance(183)
        expect()
        advance(1)
        expect("k$w:true")
        // Pulse 2: hold=round(90*0.85)=77ms, gap=round(160*0.85)=136ms
        advance(76)
        expect()
        advance(1)
        expect("k$w:false")
        advance(135)
        expect()
        advance(1)
        expect("k$w:true")

        turboEngine.onPointerCancel(1)
        expect("k$w:false")
        assertTrue(timers.isEmpty())
        advance(500)
        expect()
    }

    @Test fun turboSupportsCombosRefCountingWheelAndIsAimingOrFiring() {
        val ctrl = KbmKeyCatalog.idToScan("Ctrl")!!
        val cKey = KbmKeyCatalog.idToScan("C")!!
        val turboEngine = DefaultKbmGestureEngine(this, this, jitterFactor = { 1.0f })

        val holdCtrl = key("ctrl", 20f, "Ctrl")
        val turboCombo = key("combo", 40f, "C", "Ctrl").copy(triggerMode = KbmTriggerMode.TURBO, turboRateHz = 12)
        val turboLmb = KbmControl("lmb", KbmControlType.KEY, 60f, 50f,
            binding = mouse(KbmMouseAction.LMB), triggerMode = KbmTriggerMode.TURBO, turboRateHz = 8)
        val turboWheel = KbmControl("whl", KbmControlType.KEY, 80f, 50f,
            binding = mouse(KbmMouseAction.WHEEL_UP), triggerMode = KbmTriggerMode.TURBO, turboRateHz = 8)

        val profile = KbmProfile("p", "Profile", false, KbmCameraMode.PASSTHROUGH,
            layouts = KbmLayouts(
                listOf(holdCtrl, turboCombo, turboLmb, turboWheel),
                listOf(holdCtrl, turboCombo, turboLmb, turboWheel),
            ))
        turboEngine.updateConfig(profile, viewport, false)

        // Shared Ctrl stays held across turbo pulses until both controls release
        assertTrue(turboEngine.onPointerDown(1, 200f, 250f, now))
        expect("k$ctrl:true")
        assertTrue(turboEngine.onPointerDown(2, 400f, 250f, now))
        expect("k$cKey:true")
        // 12 Hz -> hold=35ms, gap=48ms
        advance(35)
        expect("k$cKey:false")
        advance(48)
        expect("k$cKey:true")
        // Release dedicated Ctrl key while turbo combo is mid-hold; Ctrl stays down
        assertTrue(turboEngine.onPointerUp(1, 200f, 250f, now))
        expect()
        // Release turbo combo mid-hold; C and Ctrl release in reverse order
        assertTrue(turboEngine.onPointerUp(2, 400f, 250f, now))
        expect("k$cKey:false", "k$ctrl:false")
        assertTrue(timers.isEmpty())

        // Turbo LMB reports isAimingOrFiring during both hold and gap phases
        assertFalse(turboEngine.snapshot.value.isAimingOrFiring)
        assertTrue(turboEngine.onPointerDown(3, 600f, 250f, now))
        expect("b0:true")
        assertTrue(turboEngine.snapshot.value.isAimingOrFiring)
        advance(53)
        expect("b0:false")
        assertTrue(turboEngine.snapshot.value.isAimingOrFiring)
        assertTrue(turboEngine.onPointerUp(3, 600f, 250f, now))
        expect()
        assertFalse(turboEngine.snapshot.value.isAimingOrFiring)

        // Turbo wheel emits pulses on each cycle and stops cleanly on up
        assertTrue(turboEngine.onPointerDown(4, 800f, 250f, now))
        expect("w120:false")
        advance(53 + 73)
        expect("w120:false")
        assertTrue(turboEngine.onPointerUp(4, 800f, 250f, now))
        expect()
        assertTrue(timers.isEmpty())
    }

    @Test fun turboMouseAndWheelShareModifiersAndLostUpStopsHoldAndGap() {
        val turbo = DefaultKbmGestureEngine(this, this, jitterFactor = { 1f })
        val controls = listOf(
            fire.copy(binding = KbmBinding(listOf("Shift", "Ctrl"), KbmMouseAction.RMB),
                triggerMode = KbmTriggerMode.TURBO, turboRateHz = 8),
            scroll.copy(binding = KbmBinding(listOf("Ctrl"), KbmMouseAction.WHEEL_DOWN),
                triggerMode = KbmTriggerMode.TURBO, turboRateHz = 8),
        )
        turbo.updateConfig(KbmProfile("p", "Profile", false, KbmCameraMode.FPS_LOOK,
            layouts = KbmLayouts(controls, controls)), viewport, false)
        turbo.onPointerDown(1, 400f, 250f, now)
        turbo.onPointerDown(2, 600f, 250f, now)
        expect("k29:true", "k42:true", "b1:true", "w-120:false")
        advance(53)
        expect("b1:false", "k42:false", "k29:false")
        advance(73)
        expect("k29:true", "k42:true", "b1:true", "w-120:false")
        turbo.onSyncActivePointers(setOf(2L))
        expect("b1:false", "k42:false")
        assertFalse(turbo.snapshot.value.isAimingOrFiring)
        advance(53)
        expect("k29:false")
        turbo.onSyncActivePointers(emptySet())
        assertTrue(timers.isEmpty())
        advance(500)
        expect()
    }

    @Test fun turboHaltsCleanlyOnReleaseAllAndConfigChange() {
        val turboEngine = DefaultKbmGestureEngine(this, this, jitterFactor = { 1.0f })
        val turboKey = key("t", 20f, "W").copy(triggerMode = KbmTriggerMode.TURBO, turboRateHz = 8)
        val profile = KbmProfile("p", "Profile", false, KbmCameraMode.PASSTHROUGH,
            layouts = KbmLayouts(listOf(turboKey), listOf(turboKey)))
        turboEngine.updateConfig(profile, viewport, false)

        // releaseAll mid-hold cancels timers and emits wire releaseAll
        assertTrue(turboEngine.onPointerDown(1, 200f, 250f, now))
        expect("k$w:true")
        turboEngine.releaseAll()
        expect("release")
        assertTrue(timers.isEmpty())
        advance(500)
        expect()

        // updateConfig during gap cancels timers cleanly
        assertTrue(turboEngine.onPointerDown(2, 200f, 250f, now))
        expect("k$w:true")
        advance(53)
        expect("k$w:false")
        val nextProfile = profile.copy(id = "p2")
        turboEngine.updateConfig(nextProfile, viewport, false)
        expect("release")
        assertTrue(timers.isEmpty())
        advance(500)
        expect()
    }

    @Test fun kbmControlHapticMapsDirectlyToUnifiedHapticLevel() {
        assertEquals(HapticLevel.OFF, KbmControlHaptic.OFF.toHapticLevel())
        assertEquals(HapticLevel.LIGHT, KbmControlHaptic.LIGHT.toHapticLevel())
        assertEquals(HapticLevel.MEDIUM, KbmControlHaptic.MEDIUM.toHapticLevel())
        assertEquals(HapticLevel.STRONG, KbmControlHaptic.STRONG.toHapticLevel())
    }

    @Test fun hapticsPlayerIgnoresOffDoesNotThrottleRapidCallsAndPreviewDoesNotBlockNextPlay() {
        VirtualGamepadHaptics.resetArbitrationForTest()
        try {
            // Count dispatches entering VirtualGamepadHaptics.play past the OFF guard.
            var dispatches = 0
            val innerContext = object : ContextWrapper(null) {
                override fun getApplicationContext(): Context = this
                override fun getContentResolver(): ContentResolver? = null
                override fun getSystemService(name: String): Any? = null
            }
            val appContext = object : ContextWrapper(null) {
                override fun getApplicationContext(): Context {
                    dispatches++
                    return innerContext
                }
            }
            val context = object : ContextWrapper(null) {
                override fun getApplicationContext(): Context = appContext
            }
            val player = VirtualKbmHapticsPlayer(context)
            assertEquals(0, dispatches)

            // OFF does nothing across all overloads.
            player.play(KbmControlHaptic.OFF, KbmHapticCue.KEY_CLICK)
            player.play(HapticLevel.OFF)
            player.playPreview(KbmControlHaptic.OFF)
            assertEquals(0, dispatches)

            // Rapid consecutive calls within 17ms are NOT dropped.
            player.play(KbmControlHaptic.LIGHT, KbmHapticCue.KEY_CLICK)
            assertEquals(1, dispatches)
            advance(5)
            player.play(KbmControlHaptic.STRONG, KbmHapticCue.TRIGGER_HEAVY)
            assertEquals(2, dispatches)
            advance(12)
            player.play(HapticLevel.MEDIUM)
            assertEquals(3, dispatches)

            // Preview fires immediately and does NOT block the next play.
            player.playPreview(KbmControlHaptic.STRONG)
            assertEquals(4, dispatches)
            advance(1)
            player.play(KbmControlHaptic.MEDIUM, KbmHapticCue.WHEEL_TICK)
            assertEquals(5, dispatches)
        } finally {
            VirtualGamepadHaptics.resetArbitrationForTest()
        }
    }

    @Test fun blankAreaHapticsFireOnFpsDownHoldAndMmoDragThreshold() {
        val blankCues = mutableListOf<KbmHapticCue>()
        val blankEngine = DefaultKbmGestureEngine(
            sink = this,
            scheduler = this,
            onBlankHaptic = { cue -> blankCues += cue },
        )

        // FPS_LOOK: down fires LOOK_TOUCH once; short tap UP does not fire again; 220ms hold fires KEY_CLICK once.
        val fpsProfile = KbmProfile(
            "fps", "FPS", false, KbmCameraMode.FPS_LOOK,
            blankTapMode = KbmBlankTapMode.LEFT,
        )
        blankEngine.updateConfig(fpsProfile, viewport, false)

        assertTrue(blankEngine.onPointerDown(1, 800f, 250f, now))
        assertEquals(listOf(KbmHapticCue.LOOK_TOUCH), blankCues)
        advance(100)
        assertTrue(blankEngine.onPointerUp(1, 800f, 250f, now))
        assertEquals(listOf(KbmHapticCue.LOOK_TOUCH), blankCues)
        blankCues.clear()

        assertTrue(blankEngine.onPointerDown(2, 800f, 250f, now))
        assertEquals(listOf(KbmHapticCue.LOOK_TOUCH), blankCues)
        advance(219)
        assertEquals(listOf(KbmHapticCue.LOOK_TOUCH), blankCues)
        advance(1)
        assertEquals(listOf(KbmHapticCue.LOOK_TOUCH, KbmHapticCue.KEY_CLICK), blankCues)
        blankEngine.onPointerMove(2, 820f, 240f, now)
        blankEngine.onPointerUp(2, 820f, 240f, now)
        assertEquals(listOf(KbmHapticCue.LOOK_TOUCH, KbmHapticCue.KEY_CLICK), blankCues)
        blankCues.clear()

        // MMO_BLANK_RMB: passive down and 5dp move emit nothing; 6dp drag emits LOOK_TOUCH once.
        val mmoProfile = KbmProfile("mmo", "MMO", false, KbmCameraMode.MMO_BLANK_RMB)
        blankEngine.updateConfig(mmoProfile, viewport, false)

        assertFalse(blankEngine.onPointerDown(3, 800f, 250f, now))
        assertFalse(blankEngine.onPointerMove(3, 805f, 250f, now))
        assertTrue(blankCues.isEmpty())
        assertTrue(blankEngine.onPointerMove(3, 806f, 250f, now))
        assertEquals(listOf(KbmHapticCue.LOOK_TOUCH), blankCues)
        assertTrue(blankEngine.onPointerMove(3, 820f, 250f, now))
        assertTrue(blankEngine.onPointerUp(3, 820f, 250f, now))
        assertEquals(listOf(KbmHapticCue.LOOK_TOUCH), blankCues)
    }

    @Test fun wheelSameStepExpandDedupesOpenTickAndLockedTapChecksBinding() {
        val cues = mutableListOf<Pair<KbmHapticCue, KbmControlHaptic>>()
        val wheelEngine = DefaultKbmGestureEngine(
            sink = this,
            scheduler = this,
            onHaptic = { cue, level -> cues += cue to level },
        )
        val partialWheel = KbmControl(
            id = "wheel",
            type = KbmControlType.WHEEL,
            x = 50f,
            y = 50f,
            haptic = KbmControlHaptic.MEDIUM,
            sectors = listOf(
                KbmWheelSector(0, KbmBinding(listOf("1"))),
                KbmWheelSector(1, null),
            ),
        )
        val profile = KbmProfile(
            "p", "Profile", false, KbmCameraMode.PASSTHROUGH,
            layouts = KbmLayouts(listOf(partialWheel), listOf(partialWheel)),
        )
        wheelEngine.updateConfig(profile, viewport, false)

        // Move-triggered expand into sector 0 emits WHEEL_OPEN only (no same-step WHEEL_TICK).
        wheelEngine.onPointerDown(1, 500f, 250f, now)
        wheelEngine.onPointerMove(1, 500f, 190f, now)
        assertEquals(0, wheelEngine.snapshot.value.wheelHighlightSector)
        assertEquals(listOf(KbmHapticCue.WHEEL_OPEN to KbmControlHaptic.MEDIUM), cues)
        cues.clear()
        // Subsequent real sector change to sector 1 emits WHEEL_TICK.
        wheelEngine.onPointerMove(1, 550f, 220f, now)
        assertEquals(1, wheelEngine.snapshot.value.wheelHighlightSector)
        assertEquals(listOf(KbmHapticCue.WHEEL_TICK to KbmControlHaptic.MEDIUM), cues)
        wheelEngine.onPointerUp(1, 550f, 220f, now)
        cues.clear()

        // 140ms timer expand with pre-positioned finger in sector 0 emits WHEEL_OPEN only.
        wheelEngine.onPointerDown(2, 500f, 240f, now)
        wheelEngine.onPointerMove(2, 500f, 234f, now)
        advance(140)
        assertEquals(0, wheelEngine.snapshot.value.wheelHighlightSector)
        assertEquals(listOf(KbmHapticCue.WHEEL_OPEN to KbmControlHaptic.MEDIUM), cues)
        cues.clear()
        wheelEngine.onPointerMove(2, 550f, 220f, now)
        assertEquals(listOf(KbmHapticCue.WHEEL_TICK to KbmControlHaptic.MEDIUM), cues)
        wheelEngine.onPointerUp(2, 550f, 220f, now)
        cues.clear()

        // Tap-locked wheel: empty sector (sector 1) emits no KEY_CLICK; bound sector (sector 0) emits KEY_CLICK.
        wheelEngine.onPointerDown(3, 500f, 250f, now)
        wheelEngine.onPointerUp(3, 500f, 250f, now)
        cues.clear()
        wheelEngine.onPointerDown(4, 550f, 220f, now)
        wheelEngine.onPointerUp(4, 550f, 220f, now)
        assertTrue(cues.isEmpty())

        wheelEngine.onPointerDown(5, 500f, 250f, now)
        wheelEngine.onPointerUp(5, 500f, 250f, now)
        cues.clear()
        wheelEngine.onPointerDown(6, 500f, 190f, now)
        wheelEngine.onPointerUp(6, 500f, 190f, now)
        assertEquals(listOf(KbmHapticCue.KEY_CLICK to KbmControlHaptic.MEDIUM), cues)
    }

    @Test fun engineEmitsExactHapticCuesWithoutHoldOrDragSpam() {
        val cues = mutableListOf<Pair<KbmHapticCue, KbmControlHaptic>>()
        val hapticEngine = DefaultKbmGestureEngine(
            sink = this,
            scheduler = this,
            jitterFactor = { 1.0f },
            onHaptic = { cue, level -> cues += cue to level },
        )
        val holdKey = key("kHold", 10f, "W").copy(haptic = KbmControlHaptic.LIGHT)
        val emptyKey = KbmControl("kEmpty", KbmControlType.KEY, 15f, 50f)
        val turboKey = key("kTurbo", 20f, "E").copy(
            triggerMode = KbmTriggerMode.TURBO,
            turboRateHz = 8,
            haptic = KbmControlHaptic.LIGHT,
        )
        val fireCtrl = fire.copy(x = 30f, haptic = KbmControlHaptic.STRONG)
        val orbCtrl = orb.copy(x = 40f, haptic = KbmControlHaptic.OFF)
        val wheelCtrl = wheel.copy(x = 60f, haptic = KbmControlHaptic.MEDIUM)
        val stickCtrl = stick.copy(x = 80f, haptic = KbmControlHaptic.MEDIUM)
        val profile = KbmProfile(
            "p", "Profile", false, KbmCameraMode.PASSTHROUGH,
            layouts = KbmLayouts(
                listOf(holdKey, emptyKey, turboKey, fireCtrl, orbCtrl, wheelCtrl, stickCtrl),
                listOf(holdKey, emptyKey, turboKey, fireCtrl, orbCtrl, wheelCtrl, stickCtrl),
            ),
        )
        hapticEngine.updateConfig(profile, viewport, false)

        // KEY with binding emits KEY_CLICK once; dragging while held does not spam
        hapticEngine.onPointerDown(1, 100f, 250f, now)
        hapticEngine.onPointerMove(1, 105f, 255f, now)
        hapticEngine.onPointerUp(1, 105f, 255f, now)
        assertEquals(listOf(KbmHapticCue.KEY_CLICK to KbmControlHaptic.LIGHT), cues)
        cues.clear()

        // KEY without binding emits nothing
        hapticEngine.onPointerDown(2, 150f, 250f, now)
        hapticEngine.onPointerUp(2, 150f, 250f, now)
        assertTrue(cues.isEmpty())

        // FIRE_AIM emits TRIGGER_HEAVY once on down; dragging aim does not spam
        hapticEngine.onPointerDown(3, 300f, 250f, now)
        hapticEngine.onPointerMove(3, 320f, 240f, now)
        hapticEngine.onPointerMove(3, 350f, 230f, now)
        hapticEngine.onPointerUp(3, 350f, 230f, now)
        assertEquals(listOf(KbmHapticCue.TRIGGER_HEAVY to KbmControlHaptic.STRONG), cues)
        cues.clear()

        // LOOK_ORB emits LOOK_TOUCH once on down; dragging does not spam
        hapticEngine.onPointerDown(4, 400f, 250f, now)
        hapticEngine.onPointerMove(4, 430f, 250f, now)
        hapticEngine.onPointerUp(4, 430f, 250f, now)
        assertEquals(listOf(KbmHapticCue.LOOK_TOUCH to KbmControlHaptic.OFF), cues)
        cues.clear()

        // WHEEL drag: WHEEL_OPEN once on expand, WHEEL_TICK only on sector change
        hapticEngine.onPointerDown(5, 600f, 250f, now)
        advance(140)
        assertEquals(listOf(KbmHapticCue.WHEEL_OPEN to KbmControlHaptic.MEDIUM), cues)
        cues.clear()
        // Drag into sector 0 (up), stay in sector 0, then move to sector 1 (up-right), then back to center
        hapticEngine.onPointerMove(5, 600f, 200f, now)
        hapticEngine.onPointerMove(5, 602f, 195f, now)
        hapticEngine.onPointerMove(5, 650f, 220f, now)
        hapticEngine.onPointerMove(5, 600f, 250f, now)
        hapticEngine.onPointerUp(5, 600f, 250f, now)
        assertEquals(
            listOf(
                KbmHapticCue.WHEEL_TICK to KbmControlHaptic.MEDIUM,
                KbmHapticCue.WHEEL_TICK to KbmControlHaptic.MEDIUM,
            ),
            cues,
        )
        cues.clear()

        // WHEEL tap-lock: short tap emits WHEEL_OPEN, tapping a sector emits KEY_CLICK
        hapticEngine.onPointerDown(6, 600f, 250f, now)
        hapticEngine.onPointerUp(6, 600f, 250f, now)
        assertEquals(listOf(KbmHapticCue.WHEEL_OPEN to KbmControlHaptic.MEDIUM), cues)
        cues.clear()
        hapticEngine.onPointerDown(7, 600f, 200f, now)
        hapticEngine.onPointerUp(7, 600f, 200f, now)
        assertEquals(listOf(KbmHapticCue.KEY_CLICK to KbmControlHaptic.MEDIUM), cues)
        cues.clear()

        // STICK outer-edge hysteresis (TRAVEL_DP=37, EDGE_ENTER=0.92 -> 34.04px, EDGE_EXIT=0.85 -> 31.45px)
        hapticEngine.onPointerDown(8, 800f, 250f, now)
        hapticEngine.onPointerMove(8, 800f, 216f, now) // dy=-34 -> 0.919 < 0.92
        assertTrue(cues.isEmpty())
        hapticEngine.onPointerMove(8, 800f, 215f, now) // dy=-35 -> 0.946 >= 0.92 -> fires once
        hapticEngine.onPointerMove(8, 800f, 190f, now) // dy=-60 -> still at edge, no spam
        hapticEngine.onPointerMove(8, 800f, 218f, now) // dy=-32 -> 0.865 >= 0.85 -> no reset
        hapticEngine.onPointerMove(8, 800f, 214f, now) // dy=-36 -> still latched, no re-fire
        assertEquals(listOf(KbmHapticCue.STICK_EDGE to KbmControlHaptic.MEDIUM), cues)
        cues.clear()
        hapticEngine.onPointerMove(8, 800f, 219f, now) // dy=-31 -> 0.838 < 0.85 -> resets hysteresis
        hapticEngine.onPointerMove(8, 800f, 215f, now) // dy=-35 -> fires once more
        hapticEngine.onPointerUp(8, 800f, 215f, now)
        assertEquals(listOf(KbmHapticCue.STICK_EDGE to KbmControlHaptic.MEDIUM), cues)
        cues.clear()

        // TURBO emits TURBO_PULSE (not KEY_CLICK) on down and on each subsequent pulse
        hapticEngine.onPointerDown(9, 200f, 250f, now)
        assertEquals(listOf(KbmHapticCue.TURBO_PULSE to KbmControlHaptic.LIGHT), cues)
        advance(53 + 73)
        assertEquals(
            listOf(
                KbmHapticCue.TURBO_PULSE to KbmControlHaptic.LIGHT,
                KbmHapticCue.TURBO_PULSE to KbmControlHaptic.LIGHT,
            ),
            cues,
        )
        hapticEngine.onPointerUp(9, 200f, 250f, now)
        cues.clear()
        advance(500)
        assertTrue(cues.isEmpty())
    }

    @Test fun fireAimSupportsTurboModeWithLookAndSingleTurboHaptic() {
        val cues = mutableListOf<Pair<KbmHapticCue, KbmControlHaptic>>()
        val turboEngine = DefaultKbmGestureEngine(
            sink = this,
            scheduler = this,
            jitterFactor = { 1.0f },
            onHaptic = { cue, level -> cues += cue to level },
        )
        val turboFire = fire.copy(
            triggerMode = KbmTriggerMode.TURBO,
            turboRateHz = 8,
            haptic = KbmControlHaptic.STRONG,
        )
        val profile = KbmProfile(
            "p", "Profile", false, KbmCameraMode.FPS_LOOK,
            layouts = KbmLayouts(listOf(turboFire), listOf(turboFire)),
        )
        turboEngine.updateConfig(profile, viewport, false)

        // Down starts turbo immediately with TURBO_PULSE only (no double TRIGGER_HEAVY)
        assertTrue(turboEngine.onPointerDown(1, 400f, 250f, now))
        expect("b0:true")
        assertEquals(listOf(KbmHapticCue.TURBO_PULSE to KbmControlHaptic.STRONG), cues)
        assertTrue(turboEngine.snapshot.value.isAimingOrFiring)

        // Dragging while turbo-firing sends mouse look deltas
        assertTrue(turboEngine.onPointerMove(1, 412f, 244f, now))
        expect("d12,-6")

        // 8 Hz -> hold=53ms, gap=73ms
        advance(53)
        expect("b0:false")
        assertTrue(turboEngine.snapshot.value.isAimingOrFiring)
        advance(73)
        expect("b0:true")
        assertEquals(
            listOf(
                KbmHapticCue.TURBO_PULSE to KbmControlHaptic.STRONG,
                KbmHapticCue.TURBO_PULSE to KbmControlHaptic.STRONG,
            ),
            cues,
        )

        // Pointer up releases active press, stops look, and cancels timers
        assertTrue(turboEngine.onPointerUp(1, 412f, 244f, now))
        expect("b0:false")
        assertFalse(turboEngine.snapshot.value.isAimingOrFiring)
        assertTrue(timers.isEmpty())
        advance(500)
        expect()
    }
}
