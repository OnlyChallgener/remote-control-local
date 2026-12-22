package com.rc.android.ui

import androidx.compose.runtime.saveable.SaverScope
import com.rc.android.input.*
import org.junit.Assert.*
import org.junit.Test
import kotlin.math.hypot

class VirtualKbmEditorLogicTest {
    private val key = KbmControl("key1", KbmControlType.KEY, 92f, 75f)

    @Test fun cloneUsesSmartOffsetAndAddRespectsCapacityAndUniqueIds() {
        // Near right edge (x > 85f) offsets -8% left instead of clipping right.
        var editor = KbmEditorState(listOf(key)).select(key.id).cloneSelected()
        assertEquals(key.copy(id = "key2", x = 84f), editor.selected)

        // Away from right edge (x <= 85f) offsets +8% right.
        val leftKey = key.copy(id = "left1", x = 50f)
        val clonedRight = KbmEditorState(listOf(leftKey)).select(leftKey.id).cloneSelected()
        assertEquals(leftKey.copy(id = "key1", x = 58f), clonedRight.selected)

        // Boundary at x == 85f still offsets +8% right (93f).
        val edgeKey = key.copy(id = "edge1", x = 85f)
        val clonedEdge = KbmEditorState(listOf(edgeKey)).select(edgeKey.id).cloneSelected()
        assertEquals(edgeKey.copy(id = "key1", x = 93f), clonedEdge.selected)

        editor = editor.deleteSelected()
        assertNull(editor.selected)
        assertEquals(listOf(key), editor.controls)
        repeat(KBM_MAX_CONTROLS - 1) { editor = editor.addControl(KbmControlType.FIRE_AIM) }
        assertEquals(KBM_MAX_CONTROLS, editor.controls.map { it.id }.distinct().size)
        assertSame(editor, editor.addControl(KbmControlType.KEY))
        assertSame(editor, editor.cloneSelected())
    }

    @Test fun addControlUsesSpiralEmptySlotPlacement() {
        var editor = KbmEditorState(emptyList())
        editor = editor.addControl(KbmControlType.KEY)
        val first = editor.selected!!
        assertEquals(50f, first.x, 1e-3f)
        assertEquals(50f, first.y, 1e-3f)

        // Adding more controls spirals away from occupied slots without overlap.
        repeat(6) {
            val prev = editor.controls
            editor = editor.addControl(KbmControlType.KEY)
            val added = editor.selected!!
            assertTrue(added.x in KBM_MIN_X..KBM_MAX_X)
            assertTrue(added.y in KBM_MIN_Y..KBM_MAX_Y)
            for (existing in prev) {
                val dist = hypot(added.x - existing.x, added.y - existing.y)
                assertTrue("Expected non-overlapping slot, got dist=$dist", dist >= 10.9f)
            }
        }
    }

    @Test fun undoKeepsTenCommittedChangesNotSelectionsOrNoOps() {
        var editor = KbmEditorState(listOf(key)).select(key.id)
        for (i in 1..11) editor = editor.moveControl(key.id, i + 10f, 50f)
        editor = editor.moveControl(key.id, 21f, 50f).select(null)
        repeat(10) { editor = editor.undo() }
        assertEquals(key.copy(x = 11f, y = 50f), editor.selected)
        assertFalse(editor.canUndo)
        assertSame(editor, editor.undo())
    }

    @Test fun snapRespectsSixDpPerAxisClosestCenterAndExcludesSelf() {
        val second = key.copy(id = "b", x = 51f, y = 15f)
        val editor = KbmEditorState(listOf(key, second))
        assertEquals(KbmSnap(51f, 50f, 51f, 50f), editor.snap(key.id, 52f, 52f, 600f, 300f))
        assertEquals(KbmSnap(53f, 53f, null, null), editor.snap(key.id, 53f, 53f, 600f, 300f))
        assertEquals(KbmSnap(92f, 75f, null, null), editor.snap(key.id, 92f, 75f, 600f, 300f))
        assertEquals(KbmSnap(4f, 94f, null, null), editor.snap(key.id, -1f, 110f, 600f, 300f))
    }

    @Test fun radiusAwareClampingKeepsLargeControlsInsideSafeViewport() {
        // 1.5x stick has diameter 177dp (radius 88.5dp). On 800x360dp landscape:
        // minX = 88.5 / 800 * 100 = 11.0625%, maxX = 88.9375%
        // minY = 88.5 / 360 * 100 = 24.5833%, maxY = 75.4167%
        val stick = KbmControl("s1", KbmControlType.STICK, 50f, 50f, scale = 1.5f)
        val radiusDp = stick.baseDiameterDp() * stick.scale / 2f
        val editor = KbmEditorState(listOf(stick))

        val topLeft = editor.snap(stick.id, 0f, 0f, 800f, 360f, radiusDp = radiusDp)
        assertEquals(11.0625f, topLeft.x, 1e-2f)
        assertEquals(24.5833f, topLeft.y, 1e-2f)
        assertNull(topLeft.guideX)
        assertNull(topLeft.guideY)

        val bottomRight = editor.snap(stick.id, 100f, 100f, 800f, 360f, radiusDp = radiusDp)
        assertEquals(88.9375f, bottomRight.x, 1e-2f)
        assertEquals(75.4167f, bottomRight.y, 1e-2f)

        // Direct clampControlPercent centers at 50% when viewport <= 2 * radius.
        val centered = clampControlPercent(0f, 100f, radiusPx = 200f, widthPx = 300f, heightPx = 300f)
        assertEquals(50f, centered.first, 1e-3f)
        assertEquals(50f, centered.second, 1e-3f)
    }

    @Test fun scaleCommitsRadiusClampedCoordinatesInOneUndoStep() {
        val stick = key.copy(type = KbmControlType.STICK, x = 8f, y = 83f)
        val scaled = KbmEditorState(listOf(stick)).select(stick.id).setScale(stick.id, 3f, 800f, 360f)
        val result = scaled.selected!!
        assertEquals(1.5f, result.scale, 0f)
        assertEquals(88.5f / 800f * 100f, result.x, 1e-3f)
        assertEquals(100f - 88.5f / 360f * 100f, result.y, 1e-3f)
        assertEquals(stick, scaled.undo().selected)
        assertFalse(scaled.undo().canUndo)
        val reset = KbmEditorState(listOf(stick.copy(scale = 0.65f, x = 6f, y = 10f)))
            .setScale(stick.id, 1f, 360f, 800f).controls.single()
        assertEquals(59f / 360f * 100f, reset.x, 1e-3f)
        assertEquals(10f, reset.y, 1e-3f)
    }

    @Test fun snapSuppressesOnlyGuidesPushedOutByRadius() {
        val anchor = key.copy(id = "edge", x = 4f, y = 75f)
        val editor = KbmEditorState(listOf(key, anchor))
        val snap = editor.snap(key.id, 4.5f, 74f, 800f, 360f, radiusDp = 60f)
        assertEquals(7.5f, snap.x, 1e-3f)
        assertNull(snap.guideX)
        assertEquals(75f, snap.guideY!!, 1e-3f)
        val bottom = editor.snap(key.id, 4.5f, 74f, 800f, 360f, radiusDp = 108f)
        assertEquals(70f, bottom.y, 1e-3f)
        assertNull(bottom.guideX)
        assertNull(bottom.guideY)
    }

    @Test fun triggerStickAndScaleEditsDoNotMutateOriginal() {
        val stick = key.copy(id = "s", type = KbmControlType.STICK)
        var editor = KbmEditorState(listOf(key, stick)).cycleMode(key.id).cycleMode(stick.id)
        assertEquals(KbmTriggerMode.TOGGLE, editor.controls.first().triggerMode)
        assertEquals(KbmStickMode.FREE, editor.controls.last().stickMode)
        editor = editor.setScale(key.id, 5f).moveControl(key.id, -4f, 110f)
        assertEquals(1.5f, editor.controls.first().scale)
        assertEquals(4f, editor.controls.first().x)
        assertEquals(94f, editor.controls.first().y)
        assertEquals(KbmTriggerMode.HOLD, key.triggerMode)
        assertEquals(KbmStickMode.FIXED, stick.stickMode)
    }

    @Test fun wheelEditNormalizesSparseSlotsWithoutChangingAdjacentBindings() {
        val jump = KbmBinding(listOf("Space"))
        val fire = KbmBinding(mouseAction = KbmMouseAction.LMB)
        val wheel = key.copy(id = "w", type = KbmControlType.WHEEL, sectors = listOf(KbmWheelSector(4, jump)))
        val editor = KbmEditorState(listOf(key, wheel)).updateBinding(key.id, jump).updateWheelSector("w", 5, fire)
        assertEquals(jump, editor.controls.first().binding)
        val sectors = editor.controls.last().sectors
        assertEquals((0..5).toList(), sectors.map { it.index })
        assertEquals(jump, sectors[4].binding)
        assertEquals(fire, sectors[5].binding)
        assertNull(editor.updateWheelSector("w", 5, null).controls.last().sectors[5].binding)
        assertEquals(wheel, editor.undo().controls.last())
    }

    @Test fun allSixWheelSectorsAreOneUndoableAndRedoableEdit() {
        val old = KbmBinding(listOf("Q"))
        val wheel = key.copy(id = "w", type = KbmControlType.WHEEL, sectors = listOf(KbmWheelSector(2, old)))
        val bindings = listOf(KbmBinding(listOf("1")), null, null, old, null, KbmBinding(mouseAction = KbmMouseAction.LMB))
        val before = KbmEditorState(listOf(key, wheel)).select(wheel.id)
        val after = before.updateWheelSectors(wheel.id, bindings)
        assertEquals(bindings, after.selected!!.sectors.map { it.binding })
        assertEquals(key, after.controls.first())
        val undone = after.undo()
        assertEquals(wheel, undone.selected)
        assertFalse(undone.canUndo)
        assertEquals(after.selected, undone.redo().selected)
        assertFalse(undone.redo().canRedo)
        assertFalse(undone.deleteSelected().canRedo)
    }

    @Test fun savedDraftKeepsSelectionUndoAndRedoWithoutCrossingProfiles() {
        val profile = VirtualKbmTemplates.defaultProfile()
        val initial = KbmEditorState(profile.layouts.landscape).select("wheel")
        val draft = initial.updateWheelSectors("wheel", List(6) { KbmBinding(listOf("F")) })
            .moveControl("wheel", 50f, 50f)
        val saver = KbmEditorState.saver(profile.id)
        val scope = object : SaverScope {
            override fun canBeSaved(value: Any) = value is String || value is Int || value is ByteArray
        }
        val saved = with(saver) { scope.save(draft.undo()) }!!
        val restored = saver.restore(saved)!!
        assertEquals(draft.undo().selected, restored.selected)
        assertEquals(initial.controls, restored.undo().controls)
        assertEquals(draft.controls, restored.redo().controls)
        assertNull(KbmEditorState.saver(KBM_BUILTIN_MMO_ID).restore(saved))
    }

    @Test fun wheelBindingsSkipToggleOnLoadRebindAndCycling() {
        for (action in listOf(KbmMouseAction.WHEEL_UP, KbmMouseAction.WHEEL_DOWN)) {
            val binding = KbmBinding(mouseAction = action)
            val toggle = key.copy(triggerMode = KbmTriggerMode.TOGGLE)
            val loaded = KbmEditorState(listOf(toggle.copy(binding = binding)))
            assertEquals(KbmTriggerMode.TAP, loaded.controls.single().triggerMode)
            var edited = KbmEditorState(listOf(toggle)).select(key.id).updateBinding(key.id, binding)
            assertEquals(KbmTriggerMode.TAP, edited.selected!!.triggerMode)
            for (expected in listOf(KbmTriggerMode.HOLD, KbmTriggerMode.TURBO, KbmTriggerMode.TAP)) {
                edited = edited.cycleMode(key.id)
                assertEquals(expected, edited.selected!!.triggerMode)
            }
            assertNull(edited.updateBinding(key.id, null).selected!!.binding)
        }
    }

    @Test fun passthroughUsesLookSensitivityForEitherLayoutAndShareErrorsAreLocalized() {
        val mmo = VirtualKbmTemplates.builtinProfiles().single { it.id == KBM_BUILTIN_MMO_ID }
        assertEquals(KbmCameraMode.PASSTHROUGH, mmo.cameraMode)
        assertTrue(mmo.copy(layouts = mmo.layouts.copy(landscape = emptyList())).canAdjustLookSensitivity())
        assertTrue(mmo.copy(layouts = mmo.layouts.copy(portrait = emptyList())).canAdjustLookSensitivity())
        assertFalse(mmo.copy(layouts = KbmLayouts()).canAdjustLookSensitivity())
        for (code in KbmImportErrorCode.entries) {
            val zh = ZhKbmStrings.shareError(code)
            val en = EnKbmStrings.shareError(code)
            assertFalse(zh.contains(code.name))
            assertFalse(en.contains(code.name))
            assertNotEquals(zh, en)
        }
    }

    @Test fun initialArmedModifiersPrePopulatesOnlyForComboBindings() {
        assertEquals(emptySet<String>(), initialArmedModifiers(null))
        assertEquals(emptySet<String>(), initialArmedModifiers(KbmBinding(listOf("Space"))))
        assertEquals(emptySet<String>(), initialArmedModifiers(KbmBinding(listOf("Shift"))))
        assertEquals(emptySet<String>(), initialArmedModifiers(KbmBinding(mouseAction = KbmMouseAction.LMB)))
        assertEquals(setOf("Ctrl"), initialArmedModifiers(KbmBinding(listOf("Ctrl", "C"))))
        assertEquals(setOf("Ctrl", "Shift"), initialArmedModifiers(KbmBinding(listOf("Ctrl", "Shift", "X"))))
        assertEquals(setOf("Ctrl"), initialArmedModifiers(KbmBinding(listOf("Ctrl"), mouseAction = KbmMouseAction.LMB)))
    }

    @Test fun toggleArmedModifierEnforcesValidModifiersAndComboCap() {
        var armed = emptySet<String>()
        armed = toggleArmedModifier(armed, "Space")
        assertEquals(emptySet<String>(), armed)

        armed = toggleArmedModifier(armed, "Ctrl")
        armed = toggleArmedModifier(armed, "Shift")
        armed = toggleArmedModifier(armed, "Alt")
        assertEquals(setOf("Ctrl", "Shift", "Alt"), armed)

        // Cap at KBM_MAX_COMBO_KEYS - 1 (3) modifiers so room remains for primary key/mouse action.
        armed = toggleArmedModifier(armed, "Win")
        assertEquals(setOf("Ctrl", "Shift", "Alt"), armed)

        // Toggling an existing modifier removes it.
        armed = toggleArmedModifier(armed, "Shift")
        assertEquals(setOf("Ctrl", "Alt"), armed)
    }

    @Test fun fourthModifierPreservesPrimaryKeyOrMouseAndLabel() {
        val mods = listOf("Ctrl", "Shift", "Alt")
        for (binding in listOf(
            KbmBinding(mods + "C", label = "Copy"),
            KbmBinding(mods, KbmMouseAction.RMB, "Aim"),
        )) {
            val armed = initialArmedModifiers(binding)
            val (preserved, selected) = toggleBindingModifier(binding, armed, "Win")
            assertSame(binding, preserved)
            assertEquals(mods.toSet(), selected)
        }
    }

    @Test fun comboBindingBuildersNormalizeDeduplicateAndPreserveLabel() {
        val base = KbmBinding(keyIds = listOf("Space"), mouseAction = KbmMouseAction.RMB, label = "Act")
        val keyCombo = buildKeyComboBinding(base, setOf("Alt", "Ctrl"), "C")
        assertEquals(listOf("Ctrl", "Alt", "C"), keyCombo.keyIds)
        assertNull(keyCombo.mouseAction)
        assertEquals("Act", keyCombo.label)

        val mouseCombo = buildMouseComboBinding(base, setOf("Win", "Ctrl"), KbmMouseAction.LMB)
        assertEquals(listOf("Ctrl", "Win"), mouseCombo.keyIds)
        assertEquals(KbmMouseAction.LMB, mouseCombo.mouseAction)
        assertEquals("Act", mouseCombo.label)
    }

    @Test fun compactDisplayTextAndButtonFontSizeFitCombosCleanly() {
        assertEquals("Ctrl+C", KbmBinding(listOf("Ctrl", "C")).compactDisplayText())
        assertEquals("Alt+Tab", KbmBinding(listOf("Alt", "Tab")).compactDisplayText())
        assertEquals("Ctrl+LMB", KbmBinding(listOf("Ctrl"), KbmMouseAction.LMB).compactDisplayText())
        assertEquals("C+S+X", KbmBinding(listOf("Ctrl", "Shift", "X")).compactDisplayText())
        assertEquals("C+S+LMB", KbmBinding(listOf("Ctrl", "Shift"), KbmMouseAction.LMB).compactDisplayText())
        assertEquals("Custom", KbmBinding(listOf("Ctrl", "Shift", "X"), label = "Custom").compactDisplayText())

        val f1 = kbmButtonLabelFontSizeSp("W", 1f)
        val f3 = kbmButtonLabelFontSizeSp("Esc", 1f)
        val f5 = kbmButtonLabelFontSizeSp("Space", 1f)
        val f6 = kbmButtonLabelFontSizeSp("Ctrl+C", 1f)
        val f8 = kbmButtonLabelFontSizeSp("Ctrl+LMB", 1f)
        assertTrue(f1 > f3 && f3 > f5 && f5 > f6 && f6 > f8)
        assertEquals(f6 * 1.25f, kbmButtonLabelFontSizeSp("Ctrl+C", 1.25f), 1e-4f)
    }

    @Test fun turboTriggerModeCyclesClampsRateSupportsUndoAndClones() {
        var editor = KbmEditorState(listOf(key)).select(key.id)
        // HOLD -> TOGGLE -> TURBO -> TAP -> HOLD
        editor = editor.cycleMode(key.id)
        assertEquals(KbmTriggerMode.TOGGLE, editor.selected?.triggerMode)
        editor = editor.cycleMode(key.id)
        assertEquals(KbmTriggerMode.TURBO, editor.selected?.triggerMode)
        assertEquals(KBM_DEFAULT_TURBO_RATE_HZ, editor.selected?.turboRateHz)

        // setTurboRate clamps to [KBM_MIN_TURBO_RATE_HZ, KBM_MAX_TURBO_RATE_HZ] and ignores no-ops.
        val beforeRate = editor
        editor = editor.setTurboRate(key.id, KBM_DEFAULT_TURBO_RATE_HZ)
        assertSame(beforeRate, editor)

        editor = editor.setTurboRate(key.id, 1)
        assertEquals(KBM_MIN_TURBO_RATE_HZ, editor.selected?.turboRateHz)
        editor = editor.setTurboRate(key.id, 99)
        assertEquals(KBM_MAX_TURBO_RATE_HZ, editor.selected?.turboRateHz)
        editor = editor.setTurboRate(key.id, 10)
        assertEquals(10, editor.selected?.turboRateHz)

        // Cloning preserves TURBO mode and rate.
        val cloned = editor.cloneSelected()
        assertEquals(KbmTriggerMode.TURBO, cloned.selected?.triggerMode)
        assertEquals(10, cloned.selected?.turboRateHz)

        // Undo reverts the last rate edit.
        val undone = editor.undo()
        assertEquals(KBM_MAX_TURBO_RATE_HZ, undone.selected?.turboRateHz)

        // Remaining cycle: TURBO -> TAP -> HOLD
        editor = editor.cycleMode(key.id)
        assertEquals(KbmTriggerMode.TAP, editor.selected?.triggerMode)
        editor = editor.cycleMode(key.id)
        assertEquals(KbmTriggerMode.HOLD, editor.selected?.triggerMode)
    }

    @Test fun setHapticUpdatesPerControlLevelSupportsUndoAndClones() {
        var editor = KbmEditorState(listOf(key)).select(key.id)
        assertEquals(KbmControlHaptic.MEDIUM, editor.selected?.haptic)

        // Setting the same haptic level is a no-op.
        assertSame(editor, editor.setHaptic(key.id, KbmControlHaptic.MEDIUM))

        editor = editor.setHaptic(key.id, KbmControlHaptic.STRONG)
        assertEquals(KbmControlHaptic.STRONG, editor.selected?.haptic)

        // Cloning preserves the per-control haptic level.
        val cloned = editor.cloneSelected()
        assertEquals(KbmControlHaptic.STRONG, cloned.selected?.haptic)

        // Updating again and undoing restores previous level.
        editor = editor.setHaptic(key.id, KbmControlHaptic.OFF)
        assertEquals(KbmControlHaptic.OFF, editor.selected?.haptic)
        assertEquals(KbmControlHaptic.STRONG, editor.undo().selected?.haptic)
        assertEquals(KbmControlHaptic.MEDIUM, editor.undo().undo().selected?.haptic)
    }

    @Test fun addControlAssignsSensibleDefaultHapticsPerType() {
        var editor = KbmEditorState(emptyList())
        editor = editor.addControl(KbmControlType.FIRE_AIM)
        assertEquals(KbmControlHaptic.STRONG, editor.selected?.haptic)

        editor = editor.addControl(KbmControlType.STICK)
        assertEquals(KbmControlHaptic.LIGHT, editor.selected?.haptic)

        editor = editor.addControl(KbmControlType.LOOK_ORB)
        assertEquals(KbmControlHaptic.LIGHT, editor.selected?.haptic)

        editor = editor.addControl(KbmControlType.KEY)
        assertEquals(KbmControlHaptic.MEDIUM, editor.selected?.haptic)

        editor = editor.addControl(KbmControlType.WHEEL)
        assertEquals(KbmControlHaptic.MEDIUM, editor.selected?.haptic)
    }

    @Test fun fireAimSupportsAllFourTriggerModesAndTurboRate() {
        val fire = KbmControl("fire1", KbmControlType.FIRE_AIM, 85f, 70f, binding = KbmBinding(mouseAction = KbmMouseAction.LMB))
        var editor = KbmEditorState(listOf(fire)).select(fire.id)
        assertEquals(KbmTriggerMode.HOLD, editor.selected?.triggerMode)

        editor = editor.cycleMode(fire.id)
        assertEquals(KbmTriggerMode.TOGGLE, editor.selected?.triggerMode)

        editor = editor.cycleMode(fire.id)
        assertEquals(KbmTriggerMode.TURBO, editor.selected?.triggerMode)

        editor = editor.setTurboRate(fire.id, 11)
        assertEquals(11, editor.selected?.turboRateHz)

        editor = editor.cycleMode(fire.id)
        assertEquals(KbmTriggerMode.TAP, editor.selected?.triggerMode)

        editor = editor.cycleMode(fire.id)
        assertEquals(KbmTriggerMode.HOLD, editor.selected?.triggerMode)
    }
}
