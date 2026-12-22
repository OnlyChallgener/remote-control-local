package com.rc.android.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class NativeTouchInputTest {
    @Test fun finalMotionPrecedesLiftButNotCancelOrStationaryTap() {
        val sent = mutableListOf<IntArray>()
        val input = NativeTouchInput({}, { sent.add(it) })
        fun frame(phase: Int, x: Float) = input.frame(1, 0, phase, { 7 }) { _, _ -> x to .5f }
        frame(1, .1f)
        frame(3, .9f) // A device can report the final position only in ACTION_UP.
        assertEquals(listOf(1, 2, 3), sent.map { it[1] })
        assertEquals(sent.last()[2], sent[1][2])
        sent.clear()
        frame(1, .2f); frame(3, .2f)
        frame(1, .2f); frame(4, .7f)
        assertEquals(listOf(1, 3, 1, 4), sent.map { it[1] })
    }

    @Test fun singleFingerJitterStaysOnDownPointUntilItReallyMoves() {
        var next: Runnable? = null
        val sent = mutableListOf<IntArray>()
        val input = NativeTouchInput({ next = it }, { sent.add(it) })
        fun frame(phase: Int, x: Float) = input.frame(1, if (phase == 2) -1 else 0, phase, { 5 }) { _, _ -> x to .5f }
        frame(1, .5f)
        val anchor = sent.last()[2]
        frame(2, .501f); next?.run()
        assertEquals(anchor, sent.last()[2]) // jitter is absorbed for press-and-hold
        frame(2, .6f); next?.run()
        assertEquals((.6f * 65535f).toInt(), sent.last()[2]) // a real move passes through
        frame(2, .601f); next?.run()
        assertEquals((.601f * 65535f).toInt(), sent.last()[2]) // and is not re-anchored
        frame(3, .601f)
        assertEquals(3, sent.last()[1])
    }

    @Test fun letterboxFingerDoesNotDisableHoldOrAddMoveBeforeLift() {
        var next: Runnable? = null
        val sent = mutableListOf<IntArray>()
        val input = NativeTouchInput({ next = it }, { sent.add(it) })
        input.frame(1, 0, 1, { 8 }) { _, _ -> null } // first finger lands on a black bar
        assertTrue(sent.isEmpty())
        fun frame(phase: Int, x: Float) =
            input.frame(2, if (phase == 2) -1 else 1, phase, { if (it == 0) 8 else 12 }) { i, _ ->
                if (i == 0) 0f to .5f else x to .5f
            }
        frame(1, .5f)
        frame(2, .501f); checkNotNull(next).run()
        frame(3, .502f)
        assertEquals(listOf(1, 2, 3), sent.map { it[1] })
        assertTrue(sent.all { it.size == 4 && it[0] == 0 && it[2] == (.5f * 65535f).toInt() })
    }

    @Test fun ignoredToolAndLateLetterboxFingerKeepExistingAnchor() {
        var next: Runnable? = null
        val sent = mutableListOf<IntArray>()
        val input = NativeTouchInput({ next = it }, { sent.add(it) })
        input.frame(1, 0, 1, { 5 }) { _, _ -> .5f to .5f }
        val anchor = sent.single()[2]
        input.frame(2, 1, 1, { if (it == 0) 5 else 7 }) { i, _ ->
            if (i == 0) .501f to .5f else null
        }
        checkNotNull(next).run()
        assertEquals(anchor, sent.last()[2])
        input.frame(3, 2, 1, { listOf(5, 7, -1)[it] }) { i, _ ->
            if (i == 0) .502f to .5f else 0f to .5f
        }
        checkNotNull(next).run()
        assertEquals(listOf(1, 2, 2), sent.map { it[1] })
        assertTrue(sent.all { it.size == 4 && it[2] == anchor })
    }

    @Test fun enteringRealMultitouchImmediatelyReleasesAnchorForBothFingers() {
        var next: Runnable? = null
        val sent = mutableListOf<IntArray>()
        val input = NativeTouchInput({ next = it }, { sent.add(it) })
        input.frame(1, 0, 1, { 4 }) { _, _ -> .5f to .5f }
        input.frame(2, 1, 1, { it + 4 }) { _, _ -> .501f to .5f }
        assertEquals(8, sent.last().size)
        assertEquals((.501f * 65535f).toInt(), sent.last()[2])
        input.frame(2, 1, 3, { it + 4 }) { _, _ -> .501f to .5f }
        input.frame(1, -1, 2, { 4 }) { _, _ -> .502f to .5f }
        checkNotNull(next).run()
        assertEquals((.502f * 65535f).toInt(), sent.last()[2])
    }

    @Test fun slotsSurviveIndexChangesAndOnlyMovesCoalesce() {
        var next: Runnable? = null
        val sent = mutableListOf<IntArray>()
        val input = NativeTouchInput({ next = it }, { sent.add(it) })
        fun frame(ids: List<Int>, changed: Int, phase: Int, x: Float = .5f) =
            input.frame(ids.size, changed, phase, ids::get) { _, _ -> x to .5f }
        frame(listOf(17), 0, 1)
        frame(listOf(17, 3), 1, 1)
        frame(listOf(17, 3), -1, 2, .2f)
        frame(listOf(17, 3), -1, 2, .8f)
        frame(listOf(17, 3), 0, 3, .8f)
        assertEquals(4, sent.size)
        assertEquals((.8f * 65535f).toInt(), sent[2][2])
        assertEquals(listOf(0, 3, 1, 2), sent.last().filterIndexed { i, _ -> i % 4 < 2 })
        frame(listOf(3, 22), 1, 1)
        assertEquals(listOf(1, 2, 0, 1), sent.last().filterIndexed { i, _ -> i % 4 < 2 })
        frame(listOf(3, 22), 1, 4)
        frame(listOf(3), 0, 3)
        assertEquals(listOf(1, 3), sent.last().take(2)) // last up is not cancel-all
        val n = sent.size
        next?.run()
        assertEquals(n, sent.size)

        frame(listOf(3), 0, 1)
        frame(listOf(3), -1, 2)
        input.cancel()
        next?.run()
        assertTrue(sent.last().isEmpty()) // never replay a buffered move after cancel
    }

    @Test fun trackedNonFingerToolStillMovesAndReleasesButCannotAllocate() {
        var next: Runnable? = null
        val sent = mutableListOf<IntArray>()
        val input = NativeTouchInput({ next = it }, { sent.add(it) })
        input.frame(1, 0, 1, { 40 }, isFinger = { false }) { _, _ -> .1f to .5f }
        assertTrue(sent.isEmpty())
        input.frame(1, 0, 1, { 17 }) { _, _ -> .1f to .5f }
        input.frame(1, -1, 2, { 17 }, isFinger = { false }) { _, _ -> .3f to .5f }
        checkNotNull(next).run()
        assertEquals(listOf(0, 2, (.3f * 65535f).toInt()), sent.last().take(3))
        input.frame(1, 0, 3, { 17 }, isFinger = { false }) { _, _ -> .3f to .5f }
        assertEquals(listOf(0, 3), sent.last().take(2))
        input.frame(1, 0, 1, { 11 }) { _, _ -> .2f to .5f }
        input.frame(1, 0, 4, { 11 }, isFinger = { false }) { _, _ -> .2f to .5f }
        assertEquals(listOf(0, 4), sent.last().take(2))
    }

    @Test fun staggeredFingersKeepAllPreviousSlotsEvenAfterToolAndIndexChanges() {
        var next: Runnable? = null
        val sent = mutableListOf<IntArray>()
        val input = NativeTouchInput({ next = it }, { sent.add(it) })
        fun frame(ids: List<Int>, change: Int, phase: Int) =
            input.frame(ids.size, change, phase, ids::get, isFinger = { ids[it] != 17 }) { i, _ ->
                (ids[i] / 100f) to .5f
            }
        for (ids in listOf(listOf(1), listOf(1, 2), listOf(1, 2, 3))) {
            frame(ids, ids.lastIndex, 1)
        }
        frame(listOf(1, 2, 3), -1, 2)
        checkNotNull(next).run()
        frame(listOf(3, 1, 2, 17), 3, 1) // nonfinger cannot add a contact
        frame(listOf(3, 1, 2, 19), 3, 1)
        frame(listOf(19, 2, 1, 3, 22), 4, 1)
        assertEquals(listOf(3, 2, 1, 2, 0, 2, 2, 2, 4, 1),
            sent.last().filterIndexed { i, _ -> i % 4 < 2 })
        assertTrue(sent.none { it.isEmpty() })
    }

    @Test fun singleFingerHoldFiresHapticAfterThresholdAndCancelsOnMoveMultiTouchOrLift() {
        var delayed: Runnable? = null
        var delayedMs = 0L
        var haptics = 0
        val input = NativeTouchInput(
            schedule = {},
            send = {},
            scheduleDelayed = { r, ms -> delayed = r; delayedMs = ms },
            cancelDelayed = { r -> if (delayed === r) delayed = null },
            onHoldHaptic = { haptics++ },
        )
        // Stationary single-finger hold with jitter inside deadzone fires haptic once.
        input.frame(1, 0, 1, { 1 }) { _, _ -> .5f to .5f }
        assertEquals(580L, delayedMs)
        input.frame(1, -1, 2, { 1 }) { _, _ -> .501f to .5f }
        checkNotNull(delayed).run()
        assertEquals(1, haptics)
        input.frame(1, 0, 3, { 1 }) { _, _ -> .501f to .5f }
        assertEquals(null, delayed)

        // Moving outside deadzone cancels pending haptic.
        input.frame(1, 0, 1, { 2 }) { _, _ -> .5f to .5f }
        val moveRunnable = checkNotNull(delayed)
        input.frame(1, -1, 2, { 2 }) { _, _ -> .6f to .5f }
        assertEquals(null, delayed)
        moveRunnable.run() // stale callback is a no-op
        assertEquals(1, haptics)
        input.frame(1, 0, 3, { 2 }) { _, _ -> .6f to .5f }

        // Entering 2-finger multitouch cancels pending haptic.
        input.frame(1, 0, 1, { 3 }) { _, _ -> .3f to .5f }
        val multiRunnable = checkNotNull(delayed)
        input.frame(2, 1, 1, { it + 3 }) { _, _ -> .3f to .5f }
        assertEquals(null, delayed)
        multiRunnable.run()
        assertEquals(1, haptics)
        input.cancel()

        // Quick tap (lift before timeout) cancels pending haptic.
        input.frame(1, 0, 1, { 5 }) { _, _ -> .4f to .5f }
        val tapRunnable = checkNotNull(delayed)
        input.frame(1, 0, 3, { 5 }) { _, _ -> .4f to .5f }
        assertEquals(null, delayed)
        tapRunnable.run()
        assertEquals(1, haptics)
    }
}
