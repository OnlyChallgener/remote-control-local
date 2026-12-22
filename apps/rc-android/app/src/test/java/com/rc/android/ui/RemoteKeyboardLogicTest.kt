package com.rc.android.ui

import android.view.InputDevice
import android.view.KeyEvent
import com.rc.android.shouldHandleMouseBackKey
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RemoteKeyboardLogicTest {

    @Test
    fun discardingCompositionRetiresConnectionBeforeItsDelayedWorkCanReachNewField() {
        val connections = DirectImeConnections()
        val old = connections.generation
        val actions = mutableListOf<String>()
        val delayedRestart = { connections.runIfCurrent(old) { actions += "old restart" } }
        connections.replace {
            actions += "retire old"
            delayedRestart() // A synchronous callback during retirement is already stale.
        }
        connections.discard()
        val fresh = connections.generation
        connections.replace { actions += "retire fresh" }
        delayedRestart() // Old runnable dequeued after a fresh field opened.
        connections.runIfCurrent(fresh) { actions += "fresh input" }
        connections.discard()
        connections.discard()
        assertEquals(listOf("retire old", "fresh input", "retire fresh"), actions)
    }

    @Test
    fun replacingKeyboardOnSameRouteRetiresPreviousConnectionWithoutDiscardingRoute() {
        val connections = DirectImeConnections()
        val route = connections.generation
        val retired = mutableListOf<String>()
        connections.replace { retired += "first" }
        connections.replace { retired += "second" }
        assertEquals(listOf("first"), retired)
        assertEquals(route, connections.generation)
        connections.discard()
        assertEquals(listOf("first", "second"), retired)
    }

    @Test
    fun redundantDirectImeShowIsSkippedOnlyWhenImeIsVisibleAndConnectionIsLive() {
        assertTrue(shouldSkipRedundantDirectImeShow(imeVisible = true, hasLiveConnection = true))
        assertFalse(shouldSkipRedundantDirectImeShow(imeVisible = true, hasLiveConnection = false))
        assertFalse(shouldSkipRedundantDirectImeShow(imeVisible = false, hasLiveConnection = true))
        assertFalse(shouldSkipRedundantDirectImeShow(imeVisible = false, hasLiveConnection = false))
    }

    @Test
    fun draftEmptyBackspaceForwardsOnlyWhenBufferEmptyAndNotComposing() {
        assertTrue(shouldForwardDraftEmptyBackspace(textLength = 0, composingStart = -1, composingEnd = -1))
        assertFalse(shouldForwardDraftEmptyBackspace(textLength = 1, composingStart = -1, composingEnd = -1))
        assertFalse(shouldForwardDraftEmptyBackspace(textLength = 0, composingStart = 0, composingEnd = 1))
        assertFalse(shouldForwardDraftEmptyBackspace(textLength = 2, composingStart = 0, composingEnd = 2))
    }

    @Test
    fun hardwareKeyDispatchRejectsSoftKeyboardDeviceZeroAndFocusedEditText() {
        // Real external hardware keyboard in fullscreen with no EditText focused -> forward.
        assertTrue(
            shouldForwardHardwareKeyToRemote(
                isFullscreen = true,
                editTextFocused = false,
                deviceId = 5,
                hasDevice = true,
                isVirtualDevice = false,
                isKeyboardSource = true,
                flags = 0,
                keyCode = KeyEvent.KEYCODE_DEL,
            ),
        )
        // Draft EditText holds focus -> never steal Backspace or typing from local draft.
        assertFalse(
            shouldForwardHardwareKeyToRemote(
                isFullscreen = true,
                editTextFocused = true,
                deviceId = 5,
                hasDevice = true,
                isVirtualDevice = false,
                isKeyboardSource = true,
                flags = 0,
                keyCode = KeyEvent.KEYCODE_DEL,
            ),
        )
        // OEM IME 5/6-arg KeyEvent uses deviceId = 0 -> never hijack even if device 0 is non-virtual.
        assertFalse(
            shouldForwardHardwareKeyToRemote(
                isFullscreen = true,
                editTextFocused = false,
                deviceId = 0,
                hasDevice = true,
                isVirtualDevice = false,
                isKeyboardSource = true,
                flags = 0,
                keyCode = KeyEvent.KEYCODE_DEL,
            ),
        )
        // Soft keyboard flag set -> never hijack.
        assertFalse(
            shouldForwardHardwareKeyToRemote(
                isFullscreen = true,
                editTextFocused = false,
                deviceId = 5,
                hasDevice = true,
                isVirtualDevice = false,
                isKeyboardSource = true,
                flags = KeyEvent.FLAG_SOFT_KEYBOARD,
                keyCode = KeyEvent.KEYCODE_DEL,
            ),
        )
        // Virtual device or non-keyboard source -> never hijack.
        assertFalse(
            shouldForwardHardwareKeyToRemote(
                isFullscreen = true,
                editTextFocused = false,
                deviceId = -1,
                hasDevice = true,
                isVirtualDevice = true,
                isKeyboardSource = true,
                flags = 0,
                keyCode = KeyEvent.KEYCODE_DEL,
            ),
        )
        assertFalse(
            shouldForwardHardwareKeyToRemote(
                isFullscreen = true,
                editTextFocused = false,
                deviceId = 5,
                hasDevice = true,
                isVirtualDevice = false,
                isKeyboardSource = false,
                flags = 0,
                keyCode = KeyEvent.KEYCODE_DEL,
            ),
        )
        // External / alphabetic keyboard KEYCODE_BACK (tablet keyboards mapping Esc -> Back) forwards as ESC.
        assertTrue(
            shouldForwardHardwareKeyToRemote(
                isFullscreen = true,
                editTextFocused = false,
                deviceId = 5,
                hasDevice = true,
                isVirtualDevice = false,
                isKeyboardSource = true,
                flags = 0,
                keyCode = KeyEvent.KEYCODE_BACK,
                isAlphabeticOrExternal = true,
            ),
        )
        // Built-in non-alphabetic tablet Back / Volume keys remain local.
        assertFalse(
            shouldForwardHardwareKeyToRemote(
                isFullscreen = true,
                editTextFocused = false,
                deviceId = 5,
                hasDevice = true,
                isVirtualDevice = false,
                isKeyboardSource = true,
                flags = 0,
                keyCode = KeyEvent.KEYCODE_BACK,
                isAlphabeticOrExternal = false,
            ),
        )
        assertFalse(
            shouldForwardHardwareKeyToRemote(
                isFullscreen = true,
                editTextFocused = false,
                deviceId = 5,
                hasDevice = true,
                isVirtualDevice = false,
                isKeyboardSource = true,
                flags = 0,
                keyCode = KeyEvent.KEYCODE_VOLUME_DOWN,
                isAlphabeticOrExternal = true,
            ),
        )
    }

    @Test
    fun mouseBackSideButtonRejectsComboDongleAndEscScanCode() {
        // Pure mouse side-button (non-alphabetic, scanCode != 1) -> handled as mouse back/right-click.
        assertTrue(shouldHandleMouseBackKey(scanCode = 275, keyboardType = InputDevice.KEYBOARD_TYPE_NONE))
        assertTrue(shouldHandleMouseBackKey(scanCode = 158, keyboardType = InputDevice.KEYBOARD_TYPE_NON_ALPHABETIC))
        // Combo keyboard+mouse dongle (alphabetic) -> must fall through to keyboard Esc forwarding.
        assertFalse(shouldHandleMouseBackKey(scanCode = 158, keyboardType = InputDevice.KEYBOARD_TYPE_ALPHABETIC))
        // Hardware Esc scanCode == 1 -> never treated as mouse right-click.
        assertFalse(shouldHandleMouseBackKey(scanCode = 1, keyboardType = InputDevice.KEYBOARD_TYPE_NONE))
    }

    @Test
    fun computeDraftDeleteRangeHandlesCursorSelectionEmojiAndInvalidSelection() {
        // Cursor at end of "12#" -> deletes '#'.
        assertEquals(DraftDeleteSpan(2, 3), computeDraftDeleteRange("12#", 3, 3, forward = false))
        // Reversed or normal selection covering "12#" -> deletes whole selection.
        assertEquals(DraftDeleteSpan(0, 3), computeDraftDeleteRange("12#", 0, 3, forward = false))
        assertEquals(DraftDeleteSpan(0, 3), computeDraftDeleteRange("12#", 3, 0, forward = false))
        assertEquals(DraftDeleteSpan(0, 3), computeDraftDeleteRange("12#", 0, 3, forward = true))
        // Cursor at index 0 -> Backspace does nothing, Forward-Delete removes '1'.
        assertNull(computeDraftDeleteRange("12#", 0, 0, forward = false))
        assertEquals(DraftDeleteSpan(0, 1), computeDraftDeleteRange("12#", 0, 0, forward = true))
        // Invalid selection (-1, -1) -> safely deletes trailing/leading char instead of sticking.
        assertEquals(DraftDeleteSpan(2, 3), computeDraftDeleteRange("12#", -1, -1, forward = false))
        assertEquals(DraftDeleteSpan(0, 1), computeDraftDeleteRange("12#", -1, -1, forward = true))
        // Surrogate pair emoji (2 UTF-16 code units) deleted as a single code point.
        val emojiText = "a\uD83D\uDE00"
        assertEquals(DraftDeleteSpan(1, 3), computeDraftDeleteRange(emojiText, 3, 3, forward = false))
        assertEquals(DraftDeleteSpan(1, 3), computeDraftDeleteRange(emojiText, 1, 1, forward = true))
        // Empty text -> null.
        assertNull(computeDraftDeleteRange("", 0, 0, forward = false))
    }

    @Test
    fun selectedRangeForDeleteSurroundingRemovesSelectionWhenImeCallsDeleteSurrounding() {
        // "12#" fully selected (0..3) and OEM IME calls deleteSurroundingText(1, 0) -> delete 0..3.
        assertEquals(
            DraftDeleteSpan(0, 3),
            selectedRangeForDeleteSurrounding(textLength = 3, rawSelStart = 0, rawSelEnd = 3, beforeLength = 1, afterLength = 0),
        )
        // Reversed selection (3..1) -> normalized to 1..3.
        assertEquals(
            DraftDeleteSpan(1, 3),
            selectedRangeForDeleteSurrounding(textLength = 3, rawSelStart = 3, rawSelEnd = 1, beforeLength = 1, afterLength = 0),
        )
        // Collapsed cursor -> return null so standard BaseInputConnection handles surrounding deletion.
        assertNull(
            selectedRangeForDeleteSurrounding(textLength = 3, rawSelStart = 3, rawSelEnd = 3, beforeLength = 1, afterLength = 0),
        )
        // Zero lengths -> no-op.
        assertNull(
            selectedRangeForDeleteSurrounding(textLength = 3, rawSelStart = 0, rawSelEnd = 3, beforeLength = 0, afterLength = 0),
        )
    }

    @Test
    fun globalReleaseForgetsLockedArmedAndInFlightFingersWithoutExtraPackets() {
        var nowMs = 1_000L
        val states = mutableMapOf<Int, KeyBarModState>()
        val keys = mutableListOf<Pair<Int, Boolean>>()
        val taps = mutableListOf<Int>()
        val sm = ModifierStateMachine(
            states = states,
            onSendKey = { scan, down -> keys += scan to down },
            onTapKey = { taps += it },
            clockMs = { nowMs },
        )

        // Double-tap Ctrl within 380ms -> Locked (wire-down).
        sm.onModifierDown(Scan.CTRL)
        nowMs += 40L
        sm.onModifierUp(Scan.CTRL)
        nowMs += 120L
        sm.onModifierDown(Scan.CTRL)
        nowMs += 40L
        sm.onModifierUp(Scan.CTRL)
        assertEquals(KeyBarModState.Locked, states[Scan.CTRL])

        sm.onModifierDown(Scan.SHIFT)
        nowMs += 40L
        sm.onModifierUp(Scan.SHIFT) // Armed.
        sm.onModifierDown(Scan.ALT)
        sm.promoteHeldModifiersForChord() // HoldChord on the wire.
        sm.onModifierDown(Scan.WIN) // Held finger.
        assertEquals(listOf(Scan.CTRL to true, Scan.ALT to true), keys)

        sm.resetAfterGlobalRelease()
        sm.resetAfterGlobalRelease() // Repeated focus-loss notification.
        assertFalse(sm.hasActiveModifier())
        assertFalse(sm.onModifierLongPress(Scan.WIN))
        for (scan in listOf(Scan.WIN, Scan.ALT, Scan.CTRL)) sm.onModifierUp(scan)
        sm.fireKey(Scan.TAB)
        sm.releaseAll() // Disposal must not queue stale KeyUps.
        assertEquals(listOf(Scan.TAB), taps)
        assertEquals(listOf(Scan.CTRL to true, Scan.ALT to true), keys)
        assertFalse(sm.hasActiveModifier())

        // A real new double-tap after focus returns must send a fresh wire-down.
        sm.onModifierDown(Scan.CTRL)
        nowMs += 30L
        sm.onModifierUp(Scan.CTRL)
        nowMs += 100L
        sm.onModifierDown(Scan.CTRL)
        nowMs += 30L
        sm.onModifierUp(Scan.CTRL)
        assertEquals(KeyBarModState.Locked, states[Scan.CTRL])
        assertEquals(listOf(Scan.CTRL to true, Scan.ALT to true, Scan.CTRL to true), keys)
    }

    @Test
    fun oldGestureCannotAlterNewPressOfSameModifierAfterGlobalRelease() {
        var nowMs = 1_000L
        val states = mutableMapOf<Int, KeyBarModState>()
        val keys = mutableListOf<Pair<Int, Boolean>>()
        val sm = ModifierStateMachine(
            states = states,
            onSendKey = { scan, down -> keys += scan to down },
            onTapKey = {},
            clockMs = { nowMs },
        )

        val oldGesture = sm.onModifierDown(Scan.CTRL)
        sm.resetAfterGlobalRelease()
        val newGesture = sm.onModifierDown(Scan.CTRL)
        sm.onModifierUp(Scan.CTRL, gesture = oldGesture)
        assertTrue(keys.isEmpty())
        assertEquals(KeyBarModState.Off, states[Scan.CTRL] ?: KeyBarModState.Off)

        nowMs += 40L
        sm.onModifierUp(Scan.CTRL, gesture = newGesture)
        assertEquals(KeyBarModState.Armed, states[Scan.CTRL])
        nowMs += 100L
        val lockGesture = sm.onModifierDown(Scan.CTRL)
        nowMs += 40L
        sm.onModifierUp(Scan.CTRL, gesture = lockGesture)
        assertEquals(KeyBarModState.Locked, states[Scan.CTRL])
        assertEquals(listOf(Scan.CTRL to true), keys)
    }

    @Test
    fun modifierShortTapArmsWithoutPrematureKeyDownAndCancelsAfterWindow() {
        var nowMs = 1_000L
        val states = mutableMapOf<Int, KeyBarModState>()
        val events = mutableListOf<String>()
        val sm = ModifierStateMachine(
            states = states,
            onSendKey = { scan, down -> events += "key($scan,${if (down) "D" else "U"})" },
            onTapKey = { scan -> events += "tap($scan)" },
            clockMs = { nowMs },
        )

        // Tap Alt once -> Armed locally, zero wire packets (no Alt menu focus hijack).
        sm.onModifierDown(Scan.ALT)
        nowMs += 50L
        sm.onModifierUp(Scan.ALT)
        assertEquals(KeyBarModState.Armed, states[Scan.ALT])
        assertTrue(events.isEmpty())

        // Tap Alt again after > 380ms -> cancels cleanly back to Off, still zero wire packets.
        nowMs += MODIFIER_LOCK_WINDOW_MS + 50L
        sm.onModifierDown(Scan.ALT)
        nowMs += 50L
        sm.onModifierUp(Scan.ALT)
        assertEquals(KeyBarModState.Off, states[Scan.ALT])
        assertTrue(events.isEmpty())

        // Tap Ctrl once -> Armed -> tap C -> atomic Ctrl Down, tap C, Ctrl Up -> Off.
        sm.onModifierDown(Scan.CTRL)
        nowMs += 50L
        sm.onModifierUp(Scan.CTRL)
        sm.fireKey(0x2E) // C
        assertEquals(
            listOf("key(${Scan.CTRL},D)", "tap(${0x2E})", "key(${Scan.CTRL},U)"),
            events,
        )
        assertEquals(KeyBarModState.Off, states[Scan.CTRL])
    }

    @Test
    fun modifierDoubleTapLocksWithin380msAndHoldNeverAutoLocks() {
        var nowMs = 1_000L
        val states = mutableMapOf<Int, KeyBarModState>()
        val events = mutableListOf<String>()
        val sm = ModifierStateMachine(
            states = states,
            onSendKey = { scan, down -> events += "key($scan,${if (down) "D" else "U"})" },
            onTapKey = { scan -> events += "tap($scan)" },
            clockMs = { nowMs },
        )

        // Double-tap Ctrl within 380ms -> Locked + immediate KeyDown; stays held across C and V until unlocked.
        sm.onModifierDown(Scan.CTRL)
        nowMs += 40L
        sm.onModifierUp(Scan.CTRL)
        assertEquals(KeyBarModState.Armed, states[Scan.CTRL])
        nowMs += 150L
        sm.onModifierDown(Scan.CTRL)
        nowMs += 40L
        sm.onModifierUp(Scan.CTRL)
        assertEquals(KeyBarModState.Locked, states[Scan.CTRL])
        sm.fireKey(0x2E) // C
        sm.fireKey(0x2F) // V
        assertEquals(KeyBarModState.Locked, states[Scan.CTRL])
        // Unlock with a single tap
        nowMs += 100L
        sm.onModifierDown(Scan.CTRL)
        nowMs += 40L
        sm.onModifierUp(Scan.CTRL)
        assertEquals(KeyBarModState.Off, states[Scan.CTRL])
        assertEquals(
            listOf("key(${Scan.CTRL},D)", "tap(${0x2E})", "tap(${0x2F})", "key(${Scan.CTRL},U)"),
            events,
        )

        // Holding Ctrl alone for 1000ms without companion input does NOT lock or arm.
        events.clear()
        sm.onModifierDown(Scan.CTRL)
        nowMs += 1_000L
        assertFalse(sm.onModifierLongPress(Scan.CTRL))
        sm.onModifierUp(Scan.CTRL)
        assertEquals(KeyBarModState.Off, states[Scan.CTRL])
        assertTrue(events.isEmpty())

        // Two-handed hold Alt for > 500ms + tap Tab x3 + lift Alt -> HoldChord, never locks!
        events.clear()
        sm.onModifierDown(Scan.ALT)
        nowMs += 600L
        sm.fireKey(Scan.TAB)
        sm.fireKey(Scan.TAB)
        sm.fireKey(Scan.TAB)
        sm.onModifierUp(Scan.ALT)
        assertEquals(KeyBarModState.Off, states[Scan.ALT])
        assertEquals(
            listOf(
                "key(${Scan.ALT},D)",
                "tap(${Scan.TAB})",
                "tap(${Scan.TAB})",
                "tap(${Scan.TAB})",
                "key(${Scan.ALT},U)",
            ),
            events,
        )
    }

    @Test
    fun winKeyShortTapOpensStartMenuAndHoldChordsWorkWithoutAutoLock() {
        var nowMs = 1_000L
        val states = mutableMapOf<Int, KeyBarModState>()
        val events = mutableListOf<String>()
        val sm = ModifierStateMachine(
            states = states,
            onSendKey = { scan, down -> events += "key($scan,${if (down) "D" else "U"})" },
            onTapKey = { scan -> events += "tap($scan)" },
            clockMs = { nowMs },
        )

        // Short tap Win -> atomic Start Menu tap, stays Off.
        sm.onModifierDown(Scan.WIN)
        nowMs += 50L
        sm.onModifierUp(Scan.WIN)
        assertEquals(listOf("tap(${Scan.WIN})"), events)
        assertEquals(KeyBarModState.Off, states[Scan.WIN] ?: KeyBarModState.Off)

        // Long hold Win alone (>= 380ms) -> cancels cleanly, no Start Menu, no lock.
        events.clear()
        sm.onModifierDown(Scan.WIN)
        nowMs += 500L
        assertFalse(sm.onModifierLongPress(Scan.WIN))
        sm.onModifierUp(Scan.WIN)
        assertTrue(events.isEmpty())
        assertEquals(KeyBarModState.Off, states[Scan.WIN] ?: KeyBarModState.Off)

        // Two-handed hold Win + tap E -> live chord, no Start Menu on lift.
        events.clear()
        sm.onModifierDown(Scan.WIN)
        nowMs += 400L
        sm.fireKey(0x12) // E
        sm.onModifierUp(Scan.WIN)
        assertEquals(
            listOf("key(${Scan.WIN},D)", "tap(${0x12})", "key(${Scan.WIN},U)"),
            events,
        )
        assertEquals(KeyBarModState.Off, states[Scan.WIN])
    }

    @Test
    fun windowsShortcutPoolAndCustomPunctuationAndRepeatCurveMatchSpec() {
        val byId = ALL_MORPH_KEYS.associateBy { it.id }
        assertEquals(listOf(Scan.CTRL, Scan.SHIFT), byId.getValue("redo_shift").mods)
        assertEquals(0x2C, byId.getValue("redo_shift").scan)
        assertEquals(listOf(Scan.WIN), byId.getValue("win_space").mods)
        assertEquals(Scan.SPACE, byId.getValue("win_space").scan)
        assertEquals(listOf(Scan.WIN), byId.getValue("win_up").mods)
        assertEquals(Scan.UP, byId.getValue("win_up").scan)
        assertEquals(listOf(Scan.CTRL), byId.getValue("ctrl_tab").mods)
        assertEquals(Scan.TAB, byId.getValue("ctrl_tab").scan)

        // Default shortcut bar order remains unchanged (D1 deferred).
        assertEquals(listOf("copy", "paste", "enter", "bksp", "all", "del", "undo"), DEFAULT_MORPH_KEY_IDS)

        // Custom builder includes punctuation keys with valid PC set-1 scan codes.
        val choiceByLabel = CUSTOM_KEY_CHOICES.associateBy { it.label }
        for (ch in ",./;'[]\\`-=") {
            val choice = choiceByLabel[ch.toString()]
            assertTrue("Missing punctuation choice $ch", choice != null && choice.scan != 0)
        }

        // Unified key-repeat curve: 320ms initial, then 110 - step*11 floored at 55ms.
        assertEquals(320L, KEY_REPEAT_INITIAL_DELAY_MS)
        assertEquals(110L, keyRepeatIntervalMs(0))
        assertEquals(99L, keyRepeatIntervalMs(1))
        assertEquals(55L, keyRepeatIntervalMs(5))
        assertEquals(55L, keyRepeatIntervalMs(20))
    }
}
