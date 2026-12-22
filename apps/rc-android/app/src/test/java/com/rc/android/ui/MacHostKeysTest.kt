package com.rc.android.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class MacHostKeysTest {
    private fun mac(id: String): MorphShortcutDef = MAC_MORPH_KEYS.single { it.id == id }

    @Test
    fun macShortcutsSendTheMappedPcKeys() {
        // ⌘C is Ctrl+C on the wire.
        assertEquals(listOf(Scan.CTRL), mac("mac_copy").mods)
        assertEquals(0x2E, mac("mac_copy").scan)
        // ⌃↑ (Mission Control) is Win+Up.
        assertEquals(listOf(Scan.WIN), mac("mac_mission").mods)
        assertEquals(Scan.UP, mac("mac_mission").scan)
        // ⌥⌘Esc (Force Quit) is Alt+Ctrl+Esc.
        assertEquals(listOf(Scan.ALT, Scan.CTRL), mac("mac_force_quit").mods)
        assertEquals(Scan.ESC, mac("mac_force_quit").scan)
        assertTrue(mac("mac_force_quit").danger)
        assertTrue(mac("mac_quit").danger)
        // ⇧⌘Z, ⌃⌘Q, ⌘⌫, ⌥←, ⌘`, ⌘, and ⇧⌘4.
        assertEquals(listOf(Scan.SHIFT, Scan.CTRL), mac("mac_redo").mods)
        assertEquals(0x2C, mac("mac_redo").scan)
        assertEquals(listOf(Scan.WIN, Scan.CTRL), mac("mac_lock").mods)
        assertEquals(0x10, mac("mac_lock").scan)
        assertEquals(listOf(Scan.CTRL), mac("mac_del_line").mods)
        assertEquals(Scan.BACKSPACE, mac("mac_del_line").scan)
        assertEquals(listOf(Scan.ALT), mac("mac_word_left").mods)
        assertEquals(Scan.LEFT, mac("mac_word_left").scan)
        assertEquals(0x29, mac("mac_window_cycle").scan)
        assertEquals(0x33, mac("mac_settings").scan)
        assertEquals(0x05, mac("mac_shot_area").scan)
        // Plain keys: delete is Backspace, forward delete is Delete, F11 shows the desktop.
        assertEquals(Scan.BACKSPACE, mac("mac_delete").scan)
        assertEquals(Scan.DELETE, mac("mac_fwd_delete").scan)
        assertEquals(Scan.f(11), mac("mac_show_desktop").scan)
        assertTrue(mac("mac_show_desktop").mods.isEmpty())
    }

    @Test
    fun macStickyModifiersUseTheMappedScans() {
        assertEquals(Scan.CTRL, mac("mac_cmd").modifierScan)
        assertEquals(Scan.WIN, mac("mac_ctrl").modifierScan)
        assertEquals(Scan.ALT, mac("mac_opt").modifierScan)
        assertEquals(Scan.SHIFT, mac("mac_shift").modifierScan)
        for (def in MAC_MORPH_KEYS) {
            if (def.modifierScan == null) assertNotEquals(def.id, 0, def.scan)
        }
    }

    @Test
    fun macCatalogueIsSeparateFromThePcOne() {
        val ids = MAC_MORPH_KEYS.map { it.id }
        assertEquals(ids.size, ids.toSet().size)
        assertTrue(ids.all { it.startsWith("mac_") })
        assertTrue(ids.none { id -> ALL_MORPH_KEYS.any { it.id == id } })
        assertEquals(
            listOf("mac_copy", "mac_paste", "mac_return", "mac_delete", "mac_all", "mac_fwd_delete", "mac_undo"),
            DEFAULT_MAC_MORPH_KEY_IDS,
        )
        assertTrue(DEFAULT_MAC_MORPH_KEY_IDS.all { it in ids })
        // The PC defaults are untouched.
        assertEquals(listOf("copy", "paste", "enter", "bksp", "all", "del", "undo"), DEFAULT_MORPH_KEY_IDS)
    }

    @Test
    fun macLabelsUseMacSymbols() {
        assertEquals("⌘C", macComboLabel(listOf(Scan.CTRL), "C"))
        // Apple order (⌃ ⌥ ⇧ ⌘) whatever order the scans come in.
        assertEquals("⇧⌘Z", macComboLabel(listOf(Scan.CTRL, Scan.SHIFT), "Z"))
        assertEquals("⌃⌥⇧⌘K", macComboLabel(listOf(Scan.CTRL, Scan.SHIFT, Scan.ALT, Scan.WIN), "K"))
        assertEquals("⌃↑", mac("mac_mission").labelEn)
        assertEquals("⌥⌘Esc", mac("mac_force_quit").labelEn)
        assertEquals("⌘Tab", mac("mac_app_switch").labelEn)
        assertEquals("Copy", mac("mac_copy").labelEn)
        assertEquals("⌘", mac("mac_cmd").labelEn)
        assertEquals("调度中心 ⌃↑", macMorphPoolLabel(mac("mac_mission"), isEn = false))
        assertEquals("Redo ⇧⌘Z", macMorphPoolLabel(mac("mac_redo"), isEn = true))
        assertEquals("←", macMorphPoolLabel(mac("mac_left"), isEn = true))
        val custom = MorphShortcutDef("custom_1", "⌘K", "⌘K", mods = listOf(Scan.CTRL), scan = 0x25, isCustom = true)
        assertEquals("⌘K", macMorphPoolLabel(custom, isEn = false))
        assertEquals(listOf("⌘", "⇧", "⌥", "⌃"), MAC_CUSTOM_MODIFIERS.map { it.second })
        assertEquals(listOf(Scan.CTRL, Scan.SHIFT, Scan.ALT, Scan.WIN), MAC_CUSTOM_MODIFIERS.map { it.first })
        assertTrue(MAC_CUSTOM_KEY_CHOICES.any { it.label == "M" })
        assertTrue(MAC_CUSTOM_KEY_CHOICES.all { it.scan != 0 })
    }

    @Test
    fun macRepeatKeysAreTheDeleteArrowAndSpaceKeys() {
        assertEquals(
            setOf("mac_delete", "mac_fwd_delete", "mac_left", "mac_up", "mac_down", "mac_right", "mac_space"),
            MAC_REPEAT_MORPH_KEY_IDS,
        )
        assertTrue(MAC_REPEAT_MORPH_KEY_IDS.all { id -> MAC_MORPH_KEYS.any { it.id == id } })
    }

    @Test
    fun macKeyboardRowsMatchTheMacLayout() {
        assertEquals(6, MacPcRows.size)
        // Same widths as the PC layout: the top row leaves room for the close key.
        assertEquals(14f, MacPcRows[0].sumOf { it.w.toDouble() }.toFloat(), 0.001f)
        for (row in MacPcRows.drop(1)) assertEquals(14.6f, row.sumOf { it.w.toDouble() }.toFloat(), 0.001f)
        assertEquals(Scan.ESC, MacPcRows[0].first().scan)
        assertEquals(Scan.DELETE, MacPcRows[0].last().scan)
        assertEquals(Scan.BACKSPACE, MacPcRows[1].last().scan)
        assertEquals(Scan.TAB, MacPcRows[2].first().scan)
        assertEquals(Scan.CAPS, MacPcRows[3].first().scan)
        assertEquals(Scan.ENTER, MacPcRows[3].last().scan)
        assertEquals(listOf(Scan.SHIFT, Scan.SHIFT), MacPcRows[4].filter { it.mod }.map { it.scan })
        // control ⌃, option ⌥, command ⌘, space, command ⌘, option ⌥, ← ↑ ↓ →
        assertEquals(
            listOf(Scan.WIN, Scan.ALT, Scan.CTRL, Scan.SPACE, 0xE01D, 0xE038, Scan.LEFT, Scan.UP, Scan.DOWN, Scan.RIGHT),
            MacPcRows[5].map { it.scan },
        )
        assertEquals(listOf("⌃", "⌥", "⌘", "space", "⌘", "⌥", "←", "↑", "↓", "→"), MacPcRows[5].map { it.label })
        assertEquals(listOf(true, true, true, false, true, true, false, false, false, false), MacPcRows[5].map { it.mod })
    }

    @Test
    fun macBarIsSavedUnderItsOwnKeys() {
        assertEquals("p3m_sc_order_mac_v1", MacMorphKeySet.KEY_ORDER)
        assertEquals("p3m_custom_keys_mac_v1", MacMorphKeySet.KEY_CUSTOM)
        assertNotEquals("p3m_sc_order_v4", MacMorphKeySet.KEY_ORDER)
        assertNotEquals("p3m_custom_keys_v1", MacMorphKeySet.KEY_CUSTOM)
        assertSame(MacMorphKeySet, morphKeySet(hostMac = true))
        assertSame(WindowsMorphKeySet, morphKeySet(hostMac = false))
        assertSame(ALL_MORPH_KEYS, WindowsMorphKeySet.catalogue)
        assertSame(DEFAULT_MORPH_KEY_IDS, WindowsMorphKeySet.defaultIds)
        assertSame(MAC_MORPH_KEYS, MacMorphKeySet.catalogue)
        assertSame(DEFAULT_MAC_MORPH_KEY_IDS, MacMorphKeySet.defaultIds)
    }

    @Test
    fun macOrderKeepsOnlyMacIds() {
        assertEquals(DEFAULT_MAC_MORPH_KEY_IDS, parseMacMorphOrder(null))
        assertEquals(DEFAULT_MAC_MORPH_KEY_IDS, parseMacMorphOrder("copy,paste,win"))
        assertEquals(listOf("mac_paste", "mac_mission"), parseMacMorphOrder("copy, mac_paste,mac_mission,mac_paste"))
        val custom = MorphShortcutDef("custom_7", "⌘K", "⌘K", mods = listOf(Scan.CTRL), scan = 0x25, isCustom = true)
        assertEquals(listOf("custom_7", "mac_copy"), parseMacMorphOrder("custom_7,mac_copy", listOf(custom)))
    }

    @Test
    fun macControlIsAPlainStickyModifier() {
        var nowMs = 1_000L
        val states = mutableMapOf<Int, KeyBarModState>()
        val events = mutableListOf<String>()
        val sm = ModifierStateMachine(
            states = states,
            onSendKey = { scan, down -> events += "key($scan,${if (down) "D" else "U"})" },
            onTapKey = { scan -> events += "tap($scan)" },
            macHost = { true },
            clockMs = { nowMs },
        )

        // Tap ⌃ (Win scan): armed, no Start-menu tap, then ⌃↑ goes out as one chord.
        sm.onModifierDown(Scan.WIN)
        nowMs += 40L
        sm.onModifierUp(Scan.WIN)
        assertEquals(KeyBarModState.Armed, states[Scan.WIN])
        assertTrue(events.isEmpty())
        sm.fireKey(Scan.UP)
        assertEquals(listOf("key(${Scan.WIN},D)", "tap(${Scan.UP})", "key(${Scan.WIN},U)"), events)
        assertEquals(KeyBarModState.Off, states[Scan.WIN])

        // Tap twice after > 380ms: cancels with zero packets.
        events.clear()
        sm.onModifierDown(Scan.WIN)
        nowMs += 40L
        sm.onModifierUp(Scan.WIN)
        nowMs += MODIFIER_LOCK_WINDOW_MS + 50L
        sm.onModifierDown(Scan.WIN)
        nowMs += 40L
        sm.onModifierUp(Scan.WIN)
        assertEquals(KeyBarModState.Off, states[Scan.WIN])
        assertTrue(events.isEmpty())

        // Double-tap within 380ms locks and holds it down until the next tap.
        sm.onModifierDown(Scan.WIN)
        nowMs += 40L
        sm.onModifierUp(Scan.WIN)
        nowMs += 120L
        sm.onModifierDown(Scan.WIN)
        nowMs += 40L
        sm.onModifierUp(Scan.WIN)
        assertEquals(KeyBarModState.Locked, states[Scan.WIN])
        assertEquals(listOf("key(${Scan.WIN},D)"), events)
        nowMs += 100L
        sm.onModifierDown(Scan.WIN)
        nowMs += 40L
        sm.onModifierUp(Scan.WIN)
        assertEquals(KeyBarModState.Off, states[Scan.WIN])
        assertEquals(listOf("key(${Scan.WIN},D)", "key(${Scan.WIN},U)"), events)

        // Right ⌘ (0xE01D) is its own sticky modifier.
        events.clear()
        sm.onModifierDown(MacScan.RIGHT_COMMAND)
        nowMs += 40L
        sm.onModifierUp(MacScan.RIGHT_COMMAND)
        sm.fireKey(0x2E)
        assertEquals(listOf("key(${0xE01D},D)", "tap(${0x2E})", "key(${0xE01D},U)"), events)
    }

    @Test
    fun pcHostKeepsTheWindowsStartKeyRules() {
        var macHost = false
        val states = mutableMapOf<Int, KeyBarModState>()
        val events = mutableListOf<String>()
        val sm = ModifierStateMachine(
            states = states,
            onSendKey = { scan, down -> events += "key($scan,${if (down) "D" else "U"})" },
            onTapKey = { scan -> events += "tap($scan)" },
            macHost = { macHost },
        )
        sm.onModifierDown(Scan.WIN)
        sm.onModifierUp(Scan.WIN)
        assertEquals(listOf("tap(${Scan.WIN})"), events)
        assertFalse(sm.hasActiveModifier())

        // The flag is read live: the same machine follows the host once it says it is a Mac.
        macHost = true
        events.clear()
        sm.onModifierDown(Scan.WIN)
        sm.onModifierUp(Scan.WIN)
        assertEquals(KeyBarModState.Armed, states[Scan.WIN])
        assertTrue(events.isEmpty())
    }
}
