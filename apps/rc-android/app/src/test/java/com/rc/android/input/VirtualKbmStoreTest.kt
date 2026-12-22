package com.rc.android.input

import android.content.SharedPreferences
import com.rc.android.input.KbmImportErrorCode.*
import org.junit.Assert.*
import org.junit.Test

class VirtualKbmStoreTest {
    private fun share(controls: String = "", portrait: String = "") = """
        {"v":2,"name":"name","cameraMode":"fps_look","sensitivity":1.0,"opacity":0.75,
         "layouts":{"landscape":[$controls],"portrait":[$portrait]}}
    """.trimIndent()

    private fun key(binding: String = """{"keyIds":["Ctrl","Z"]}""") =
        """{"id":"a","type":"key","x":11,"y":78,"binding":$binding}"""

    private fun decode(raw: String) =
        (VirtualKbmCodec.decodeShareCode(raw) { "fresh" } as KbmImportResult.Success).profile

    private fun reject(code: KbmImportErrorCode, raw: String) {
        assertEquals(KbmImportResult.Error(code), VirtualKbmCodec.decodeShareCode(raw) { error("Unexpected ID") })
    }

    @Test fun templatesRoundTripBothOrientationsWithoutTrustedIdentity() {
        val templates = VirtualKbmTemplates.builtinProfiles()
        assertEquals(KBM_BUILTIN_IDS, templates.map { it.id }.toSet())
        assertEquals(KBM_DEFAULT_PROFILE_ID, VirtualKbmTemplates.defaultProfile().id)
        for (p in templates) {
            assertTrue(p.builtin)
            assertEquals(p, p.clamped())
            val code = VirtualKbmCodec.encodeShareCode(p)
            assertFalse(code.contains("\"builtin\""))
            assertEquals(p.copy(id = "fresh", builtin = false), decode(code))
            assertNotEquals(p.layouts.landscape, p.layouts.portrait)
        }
    }

    @Test fun templatesMatchIntendedKeySetsAndModes() {
        val profiles = VirtualKbmTemplates.builtinProfiles().associateBy { it.id }
        assertEquals(KbmCameraMode.FPS_LOOK, profiles.getValue("fps").cameraMode)
        assertEquals(KbmCameraMode.PASSTHROUGH, profiles.getValue("mmo").cameraMode)
        for (portrait in listOf(false, true)) {
            val fps = profiles.getValue("fps").layouts.forOrientation(portrait)
            val mmo = profiles.getValue("mmo").layouts.forOrientation(portrait)
            fun keys(group: List<KbmControl>, mode: KbmTriggerMode) = group
                .filter { it.type == KbmControlType.KEY && it.triggerMode == mode }
                .map { it.binding!!.displayText() }
            fun wheel(group: List<KbmControl>) = group.single { it.type == KbmControlType.WHEEL }
                .sectors.map { it.binding!!.displayText() }
            assertEquals(KbmStickMode.FIXED, fps.single { it.type == KbmControlType.STICK }.stickMode)
            val fire = fps.single { it.type == KbmControlType.FIRE_AIM }
            assertTrue(fire.scale > 1f)
            assertEquals(KbmMouseAction.LMB, fire.binding!!.mouseAction)
            assertEquals(listOf("RMB", "Space", "Ctrl", "R"), keys(fps, KbmTriggerMode.HOLD))
            assertEquals(emptyList<String>(), keys(fps, KbmTriggerMode.TAP))
            assertEquals(listOf("Shift"), keys(fps, KbmTriggerMode.TOGGLE))
            assertEquals(listOf("1", "2", "3", "4", "5", "6"), wheel(fps))
            assertEquals(KbmStickMode.FREE, mmo.single { it.type == KbmControlType.STICK }.stickMode)
            assertEquals(1, mmo.count { it.type == KbmControlType.LOOK_ORB })
            assertEquals(listOf("1", "2", "3", "4", "F", "Space"), keys(mmo, KbmTriggerMode.HOLD))
            assertEquals(listOf("Z"), keys(mmo, KbmTriggerMode.TOGGLE))
            assertEquals(listOf("5", "6", "7", "8", "Q", "E"), wheel(mmo))
        }
    }

    @Test fun utf8LimitIsInclusiveNotCharacterCount() {
        val code = share()
        assertEquals("fresh", decode(code.padEnd(KBM_MAX_SHARE_BYTES)).id)
        reject(TOO_LARGE, code.padEnd(KBM_MAX_SHARE_BYTES + 1))
        reject(TOO_LARGE, code.replace("\"name\":\"name\"", "\"name\":\"" + "字".repeat(11000) + "\""))
    }

    @Test fun omittedDefaultsCannotExpandBeyondTheUtf8ExportLimit() {
        val raw = share(key())
        val base = VirtualKbmCodec.encodeShareCode(decode(raw))
        val spare = KBM_MAX_SHARE_BYTES - base.toByteArray(Charsets.UTF_8).size
        val id = "a" + "字".repeat(spare / 3) + "x".repeat(spare % 3)
        val exact = decode(raw.replace("\"a\"", "\"$id\""))
        val exported = VirtualKbmCodec.encodeShareCode(exact)
        assertEquals(KBM_MAX_SHARE_BYTES, exported.toByteArray(Charsets.UTF_8).size)
        assertEquals(exact, decode(exported))

        val tooLarge = raw.replace("\"a\"", "\"${id}x\"")
        assertTrue(tooLarge.toByteArray(Charsets.UTF_8).size < KBM_MAX_SHARE_BYTES)
        reject(TOO_LARGE, tooLarge)
        val error = assertThrows(IllegalArgumentException::class.java) {
            VirtualKbmCodec.encodeShareCode(exact.copy(name = exact.name + "x"))
        }
        assertEquals(TOO_LARGE.name, error.message)
    }

    @Test fun importedNamesAreTrimmedAndBlankNamesGetAPersistedFallback() {
        fun named(name: String) = share().replace("\"name\":\"name\"", "\"name\":\"$name\"")
        assertEquals("My layout", decode(named("  My layout  ")).name)
        val prefs = FakeSharedPreferences()
        val store = VirtualKbmStore.forTest(prefs)
        val result = store.importShareCode(named("  \\t　 ")) as KbmImportResult.Success
        assertEquals("Imported", result.profile.name)
        assertEquals(result.profile, VirtualKbmStore.forTest(prefs).currentProfile)
    }

    @Test fun invalidJsonIsNotCoercedOrPartiallyAccepted() {
        for (raw in listOf("", "{", "[] true", share() + "!", share().replace("\"v\":2", "\"v\":2,\"v\":2"),
            share().replace("1.0", "01"), share().replace("1.0", "1."), share().replace("1.0", "+1"),
            share().replace("1.0", "1e"), share().replace("1.0", ".5"), share().replace("[]", "[1,]"),
            share().replace("fps_look", "\\x00"), share().replace("fps_look", "\\udfff"),
            share().replace("fps_look", "bad\ntext"), "[".repeat(12000) + "]".repeat(12000))) {
            reject(INVALID_JSON, raw)
        }
    }

    @Test fun schemaErrorsAndNonFiniteNumbersAreDistinct() {
        reject(UNSUPPORTED_VERSION, share().replace("\"v\":2", "\"v\":1"))
        reject(INVALID_SCHEMA, share().replace("\"v\":2,", ""))
        reject(INVALID_SCHEMA, share().replace("fps_look", "unknown"))
        reject(INVALID_SCHEMA, share().replace("0.75", "\"0.75\""))
        reject(INVALID_SCHEMA, share().replace("\"portrait\":[]", "\"portrait\":null"))
        reject(INVALID_SCHEMA, share(key().replace("\"key\"", "\"other\"")))
        reject(INVALID_SCHEMA, share(key().replace("\"x\":11", "\"x\":null")))
        reject(INVALID_SCHEMA, share(key().replace("\"x\":11", "\"triggerMode\":\"repeat\",\"x\":11")))
        reject(INVALID_SCHEMA, share(key().replace("\"x\":11", "\"stickMode\":\"bad\",\"x\":11")))
        for (n in listOf("NaN", "Infinity", "-Infinity", "1e999", "-1e99")) {
            reject(INVALID_NUMBER, share().replace("1.0", n))
            reject(INVALID_NUMBER, share(key().replace("78", n)))
        }
    }

    @Test fun bindingsRejectDuplicatesUnknownKeysConflictsAndWrongTypes() {
        for (ids in listOf("[]", "[\"A\",\"A\"]", "[\"Ctrl\",\"Shift\",\"Alt\",\"Win\",\"A\"]",
            "[\"a\"]", "[\"A\",null]", "[\"\"]", "[\"Ctrl\",\"Invalid\"]", "[30]", "42")) {
            reject(INVALID_KEY_BINDING, share(key("""{"keyIds":$ids}""")))
        }
        reject(INVALID_KEY_BINDING, share(key("{}")))
        reject(INVALID_KEY_BINDING, share(key("""{"keyIds":["A"],"mouseAction":"LMB"}""")))
        reject(INVALID_KEY_BINDING, share(key("""{"keyIds":["Ctrl","Shift","Alt","Win"],"mouseAction":"LMB"}""")))
        reject(INVALID_KEY_BINDING, share(key("""{"keyIds":["Ctrl","Ctrl"],"mouseAction":"LMB"}""")))
        reject(INVALID_SCHEMA, share(key("""{"mouseAction":"Nope"}""")))
        assertEquals(listOf("Ctrl", "Alt", "A"),
            decode(share(key("""{"keyIds":["Ctrl","Alt","A"]}"""))).layouts.landscape.single().binding!!.keyIds)
        assertEquals(listOf("Ctrl", "Shift", "Alt", "A"),
            decode(share(key("""{"keyIds":["A","Alt","Shift","Ctrl"]}"""))).layouts.landscape.single().binding!!.keyIds)
    }

    @Test fun controlLimitsAndIdsArePerOrientation() {
        val controls = (0 until 24).joinToString(",") { key().replace("\"a\"", "\"a$it\"") }
        assertEquals(24, decode(share(controls, controls)).layouts.portrait.size)
        reject(TOO_MANY_CONTROLS, share("$controls,${key()}"))
        reject(TOO_MANY_CONTROLS, share("", "$controls,${key()}"))
        reject(INVALID_SCHEMA, share(key().replace("\"a\"", "\" \"")))
        reject(INVALID_SCHEMA, share(key() + "," + key()))
    }

    @Test fun wheelUsesSixOrderedSlotsAndValidatesNestedBindings() {
        fun wheel(entries: String) = share("""{"id":"w","type":"wheel","x":90,"y":20,"sectors":[$entries]}""")
        val slot = """{"index":4,"binding":{"mouseAction":"WheelUp"}}"""
        val sectors = decode(wheel(slot)).layouts.landscape.single().sectors
        assertEquals((0..5).toList(), sectors.map { it.index })
        assertEquals(KbmMouseAction.WHEEL_UP, sectors[4].binding!!.mouseAction)
        assertEquals(5, sectors.count { it.binding == null })
        reject(INVALID_SCHEMA, wheel("$slot,$slot"))
        reject(INVALID_SCHEMA, wheel(slot.replace("4", "4.2")))
        reject(INVALID_SCHEMA, wheel(slot.replace("4", "6")))
        reject(INVALID_KEY_BINDING, wheel("""{"index":0,"binding":{"keyIds":["Nope"]}}"""))
    }

    @Test fun importClampsStripsControlsAndPreservesEscapedUnicode() {
        val code = share(key("""{"keyIds":["A"],"label":"\n\u007fabcdefghijklmn"}""")
            .replace("\"x\":11,\"y\":78", "\"x\":-11,\"y\":120,\"scale\":50"))
            .replace("\"name\":\"name\"", "\"name\":\"\\t\\u0000\\ud83d\\ude00" + "a".repeat(40) + "\"")
            .replace("1.0,", "50,").replace("0.75", "-4")
        val p = decode(code)
        assertEquals("😀" + "a".repeat(30), p.name)
        assertEquals(KBM_MAX_SENSITIVITY, p.sensitivity)
        assertEquals(KBM_MIN_OPACITY, p.opacity)
        val c = p.layouts.landscape.single()
        assertEquals(KBM_MIN_X, c.x)
        assertEquals(KBM_MAX_Y, c.y)
        assertEquals(KBM_MAX_SCALE, c.scale)
        assertEquals("abcdefghijkl", c.binding!!.label)
        assertEquals(p, decode(VirtualKbmCodec.encodeShareCode(p)))
    }

    @Test fun shareNeverRestoresClaimedIdentityOrBuiltinStatus() {
        val raw = share().replace("\"v\":2", "\"v\":2,\"id\":\"fps\",\"builtin\":true")
        for (candidate in KBM_BUILTIN_IDS + "") {
            val p = (VirtualKbmCodec.decodeShareCode(raw) { candidate } as KbmImportResult.Success).profile
            assertFalse(p.builtin)
            assertTrue(p.id.isNotBlank() && p.id !in KBM_BUILTIN_IDS)
        }
    }

    @Test fun localStoragePreservesCustomIdentityEscapesAndOrder() {
        val profiles = VirtualKbmTemplates.builtinProfiles().map {
            VirtualKbmTemplates.forkFrom(it, " \"\\自定义") { "custom-" + it.id }
        }
        val raw = VirtualKbmCodec.encodeCustomProfiles(profiles)
        assertEquals(profiles, VirtualKbmCodec.decodeCustomProfiles(raw))
        assertEquals(emptyList<KbmProfile>(), VirtualKbmCodec.decodeCustomProfiles("[]"))
        assertThrows(IllegalArgumentException::class.java) {
            VirtualKbmCodec.decodeCustomProfiles(raw.replace("custom-mmo", "fps"))
        }
        assertThrows(IllegalArgumentException::class.java) {
            VirtualKbmCodec.decodeCustomProfiles(raw.replace("custom-mmo", "custom-fps"))
        }
    }

    @Test fun corruptCustomEntryDoesNotClaimAnIdOrEraseItsNeighboursOnSave() {
        val first = decode(share()).copy(id = "first")
        val last = decode(share(key())).copy(id = "last")
        val valid = listOf(first, last)
        val raw = VirtualKbmCodec.encodeCustomProfiles(valid)
        val bad = share(key("""{"keyIds":["Unknown"]}""")).replaceFirst("{", """{"id":"last",""")
        val mixed = raw.replaceFirst("},{", "},$bad,{")
        assertEquals(valid, VirtualKbmCodec.decodeCustomProfiles(mixed))

        val prefs = FakeSharedPreferences()
        prefs.edit().putString("custom_v2", mixed).putString("selected", last.id).apply()
        val store = VirtualKbmStore.forTest(prefs)
        assertEquals(valid, store.profiles.filterNot { it.builtin })
        assertEquals(last, store.currentProfile)
        val added = store.create("third")
        assertEquals(valid + added, VirtualKbmStore.forTest(prefs).profiles.filterNot { it.builtin })
    }

    @Test fun preferencesRecoverTheFirstValidOwnerOfEachNonBuiltinId() {
        val first = decode(share()).copy(id = "first")
        val last = first.copy(id = "last")
        val raw = VirtualKbmCodec.encodeCustomProfiles(listOf(first, first.copy(id = "bad", name = "duplicate"), last))
        for (conflict in listOf(first.id, KBM_DEFAULT_PROFILE_ID)) {
            val prefs = FakeSharedPreferences()
            prefs.edit().putString("custom_v2", raw.replace("\"bad\"", "\"$conflict\"")).apply()
            val store = VirtualKbmStore.forTest(prefs)
            assertEquals(listOf(first, last), store.profiles.filterNot { it.builtin })
        }
    }

    @Test fun editingTemplateForksOnlyItsLayoutAndKeepsTuningIndependent() {
        val store = VirtualKbmStore()
        val original = store.currentProfile
        val adjusted = store.updateSettings(original.id, KbmCameraMode.MMO_BLANK_RMB, 1.6f, 0.8f)
        assertTrue(adjusted.builtin)
        assertEquals(original.layouts, adjusted.layouts)
        assertEquals(2, store.profiles.size)
        val fork = store.updateLayout(original.id, true, emptyList(), " (copy)")
        assertEquals("FPS (copy)", fork.name)
        assertFalse(fork.builtin)
        assertEquals(fork, store.currentProfile)
        assertEquals(adjusted.cameraMode, fork.cameraMode)
        assertEquals(adjusted.layouts.landscape, fork.layouts.landscape)
        assertTrue(fork.layouts.portrait.isEmpty())
        assertEquals(adjusted, store.select(original.id))
        assertEquals(original, VirtualKbmTemplates.defaultProfile())
        assertFalse(store.delete(original.id))
        assertThrows(IllegalArgumentException::class.java) { store.rename(original.id, "changed") }
    }

    @Test fun customLifecycleRestoresIndexAndSelectionWithinThreeSecondsOnly() {
        val store = VirtualKbmStore()
        val a = store.create("one")
        val b = store.duplicate(a.id, " copy")
        assertNotEquals(a.id, b.id)
        assertEquals("two", store.rename(b.id, "two").name)
        store.select(a.id)
        val before = store.profiles
        assertTrue(store.delete(a.id, 1000))
        assertEquals(KBM_DEFAULT_PROFILE_ID, store.currentProfile.id)
        assertTrue(store.undoDelete(3999))
        assertEquals(before, store.profiles)
        assertEquals(a, store.currentProfile)
        assertFalse(store.undoDelete(3999))
        assertTrue(store.delete(b.id, 5000))
        assertEquals(a, store.currentProfile)
        assertFalse(store.undoDelete(8000))
        assertFalse(store.profiles.any { it.id == b.id })
    }

    @Test fun clearedKeySurvivesStorageAndSharingWithoutAcceptingEmptyKeyArrays() {
        val empty = KbmControl("empty", KbmControlType.KEY, 50f, 50f)
        val store = VirtualKbmStore()
        val profile = store.updateLayout("fps", false, listOf(empty), " copy")
        val raw = VirtualKbmCodec.encodeCustomProfiles(listOf(profile))
        assertEquals(listOf(profile), VirtualKbmCodec.decodeCustomProfiles(raw))
        assertEquals(profile.layouts, decode(VirtualKbmCodec.encodeShareCode(profile)).layouts)
        reject(INVALID_SCHEMA, share("""{"id":"a","type":"key","x":50,"y":50}"""))
        reject(INVALID_SCHEMA, share(key().replace("\"x\":11", "\"x\":11,\"scan\":42")))
        reject(INVALID_KEY_BINDING, share(key("""{"keyIds":[]}""")))
    }

    @Test fun failedImportDoesNotChangeStoreAndRepeatedImportsAreIndependent() {
        val store = VirtualKbmStore()
        val initial = store.currentProfile
        assertEquals(KbmImportResult.Error(INVALID_JSON), store.importShareCode("{"))
        assertEquals(initial, store.currentProfile)
        val a = store.importShareCode(share()) as KbmImportResult.Success
        val b = store.importShareCode(share()) as KbmImportResult.Success
        assertNotEquals(a.profile.id, b.profile.id)
        assertEquals(b.profile, store.currentProfile)
        assertEquals(4, store.profiles.size)
    }

    @Test fun malformedNestedImportLeavesSelectionProfilesAndPreferencesUntouched() {
        val prefs = FakeSharedPreferences()
        val store = VirtualKbmStore.forTest(prefs)
        val selected = store.create("keep")
        val before = store.profiles
        val saved = prefs.all
        val malformed = share(key(), key("""{"keyIds":["Ctrl",]}"""))
        assertEquals(KbmImportResult.Error(INVALID_JSON), store.importShareCode(malformed))
        assertEquals(selected, store.currentProfile)
        assertEquals(before, store.profiles)
        assertEquals(saved, prefs.all)
    }

    @Test fun blankTapModeCodecRoundTripDefaultAndValidation() {
        assertEquals(KbmBlankTapMode.OFF, decode(share()).blankTapMode)
        for (mode in KbmBlankTapMode.entries) {
            val profile = VirtualKbmTemplates.defaultProfile().copy(blankTapMode = mode)
            val code = VirtualKbmCodec.encodeShareCode(profile)
            assertTrue(code.contains("\"blankTapMode\":\"${mode.wire}\""))
            assertEquals(mode, decode(code).blankTapMode)
        }
        reject(INVALID_SCHEMA, share().replace("\"v\":2", "\"v\":2,\"blankTapMode\":\"unknown\""))
        reject(INVALID_SCHEMA, share().replace("\"v\":2", "\"v\":2,\"blankTapMode\":null"))
        reject(INVALID_SCHEMA, share().replace("\"v\":2", "\"v\":2,\"blankTapMode\":1"))
    }

    @Test fun blankTapModeAndPillPositionsPersistAcrossStoreReloads() {
        val prefs = FakeSharedPreferences()
        val store = VirtualKbmStore.forTest(prefs)
        assertEquals(KbmBlankTapMode.OFF, store.currentProfile.blankTapMode)
        assertEquals(KbmPillPositions(), store.pillPositions())

        val builtinUpdated = store.updateBlankTapMode(KbmBlankTapMode.LEFT)
        assertTrue(builtinUpdated.builtin)
        assertEquals(KbmBlankTapMode.LEFT, builtinUpdated.blankTapMode)
        val settingsPreserved = store.updateSettings(builtinUpdated.id, KbmCameraMode.FPS_LOOK, 1.5f, 0.9f)
        assertEquals(KbmBlankTapMode.LEFT, settingsPreserved.blankTapMode)

        val custom = store.create("mine")
        val customUpdated = store.updateBlankTapMode(KbmBlankTapMode.LEFT)
        assertEquals(custom.id, customUpdated.id)
        assertEquals(KbmBlankTapMode.LEFT, customUpdated.blankTapMode)

        val afterLand = store.savePillPos(false, KbmPillPos(1.5f, -0.25f))
        assertEquals(KbmPillPos(1f, 0f), afterLand.landscape)
        assertNull(afterLand.portrait)
        val afterPort = store.savePillPos(true, KbmPillPos(0.3f, 0.7f))
        assertEquals(KbmPillPos(1f, 0f), afterPort.landscape)
        assertEquals(KbmPillPos(0.3f, 0.7f), afterPort.portrait)

        val reloaded = VirtualKbmStore.forTest(prefs)
        assertEquals(custom.id, reloaded.currentProfile.id)
        assertEquals(KbmBlankTapMode.LEFT, reloaded.currentProfile.blankTapMode)
        assertEquals(KbmBlankTapMode.LEFT, reloaded.select(KBM_DEFAULT_PROFILE_ID).blankTapMode)
        assertEquals(KbmPillPositions(KbmPillPos(1f, 0f), KbmPillPos(0.3f, 0.7f)), reloaded.pillPositions())
    }

    @Test fun gyroCodecRoundTripDefaultsClampingAndValidation() {
        val legacy = decode(share())
        assertEquals(KbmGyroMode.OFF, legacy.gyroMode)
        assertEquals(KBM_DEFAULT_GYRO_SENSITIVITY, legacy.gyroSensitivity, 0f)

        for (mode in KbmGyroMode.entries) {
            val profile = VirtualKbmTemplates.defaultProfile().copy(gyroMode = mode, gyroSensitivity = 2.25f)
            val code = VirtualKbmCodec.encodeShareCode(profile)
            assertTrue(code.contains("\"gyroMode\":\"${mode.wire}\""))
            assertTrue(code.contains("\"gyroSensitivity\":2.25"))
            val decoded = decode(code)
            assertEquals(mode, decoded.gyroMode)
            assertEquals(2.25f, decoded.gyroSensitivity, 0f)
        }

        val clampedHigh = decode(share().replace("\"v\":2", "\"v\":2,\"gyroSensitivity\":99.0"))
        assertEquals(KBM_MAX_GYRO_SENSITIVITY, clampedHigh.gyroSensitivity, 0f)
        val clampedLow = decode(share().replace("\"v\":2", "\"v\":2,\"gyroSensitivity\":-5.0"))
        assertEquals(KBM_MIN_GYRO_SENSITIVITY, clampedLow.gyroSensitivity, 0f)

        reject(INVALID_SCHEMA, share().replace("\"v\":2", "\"v\":2,\"gyroMode\":\"invalid\""))
        reject(INVALID_SCHEMA, share().replace("\"v\":2", "\"v\":2,\"gyroMode\":null"))
        reject(INVALID_SCHEMA, share().replace("\"v\":2", "\"v\":2,\"gyroSensitivity\":\"1.0\""))
        reject(INVALID_SCHEMA, share().replace("\"v\":2", "\"v\":2,\"gyroSensitivity\":null"))
        reject(INVALID_NUMBER, share().replace("\"v\":2", "\"v\":2,\"gyroSensitivity\":NaN"))
    }

    @Test fun gyroSettingsPersistAcrossStoreReloadsForBuiltinsAndCustoms() {
        val prefs = FakeSharedPreferences()
        val store = VirtualKbmStore.forTest(prefs)
        assertEquals(KbmGyroMode.OFF, store.currentProfile.gyroMode)
        assertEquals(KBM_DEFAULT_GYRO_SENSITIVITY, store.currentProfile.gyroSensitivity, 0f)

        val builtinUpdated = store.updateGyro(KbmGyroMode.AIM_OR_FIRE, 2.4f)
        assertTrue(builtinUpdated.builtin)
        assertEquals(KbmGyroMode.AIM_OR_FIRE, builtinUpdated.gyroMode)
        assertEquals(2.4f, builtinUpdated.gyroSensitivity, 0f)

        // Calling updateSettings without gyro args preserves existing gyro settings
        val preserved = store.updateSettings(builtinUpdated.id, KbmCameraMode.FPS_LOOK, 1.5f, 0.8f)
        assertEquals(KbmGyroMode.AIM_OR_FIRE, preserved.gyroMode)
        assertEquals(2.4f, preserved.gyroSensitivity, 0f)

        val custom = store.create("gyro-custom")
        val customUpdated = store.updateGyro(KbmGyroMode.ALWAYS, 5.0f)
        assertEquals(custom.id, customUpdated.id)
        assertEquals(KbmGyroMode.ALWAYS, customUpdated.gyroMode)
        assertEquals(KBM_MAX_GYRO_SENSITIVITY, customUpdated.gyroSensitivity, 0f)

        val reloaded = VirtualKbmStore.forTest(prefs)
        assertEquals(custom.id, reloaded.currentProfile.id)
        assertEquals(KbmGyroMode.ALWAYS, reloaded.currentProfile.gyroMode)
        assertEquals(KBM_MAX_GYRO_SENSITIVITY, reloaded.currentProfile.gyroSensitivity, 0f)

        val reloadedBuiltin = reloaded.select(KBM_DEFAULT_PROFILE_ID)
        assertEquals(KbmGyroMode.AIM_OR_FIRE, reloadedBuiltin.gyroMode)
        assertEquals(2.4f, reloadedBuiltin.gyroSensitivity, 0f)
    }

    @Test fun modifierMouseCombosAndCompactLabels() {
        val plainMouse = KbmControl("m", KbmControlType.KEY, 50f, 50f,
            binding = KbmBinding(mouseAction = KbmMouseAction.LMB))
        val plainProfile = VirtualKbmTemplates.defaultProfile().copy(
            layouts = KbmLayouts(listOf(plainMouse), emptyList()),
        )
        val plainJson = VirtualKbmCodec.encodeShareCode(plainProfile)
        assertFalse(plainJson.contains("\"keyIds\""))
        assertEquals(plainMouse.binding, decode(plainJson).layouts.landscape.single().binding)

        val comboMouse = KbmControl("cm", KbmControlType.KEY, 50f, 50f,
            binding = KbmBinding(listOf("Alt", "Ctrl"), KbmMouseAction.WHEEL_UP))
        val comboProfile = VirtualKbmTemplates.defaultProfile().copy(
            layouts = KbmLayouts(listOf(comboMouse), emptyList()),
        )
        val comboJson = VirtualKbmCodec.encodeShareCode(comboProfile)
        val decodedCombo = decode(comboJson).layouts.landscape.single().binding!!
        assertEquals(listOf("Ctrl", "Alt"), decodedCombo.keyIds)
        assertEquals(KbmMouseAction.WHEEL_UP, decodedCombo.mouseAction)

        // Empty keyIds with mouseAction is accepted on decode
        val emptyModsMouse = decode(share(key("""{"keyIds":[],"mouseAction":"RMB"}"""))).layouts.landscape.single().binding!!
        assertEquals(emptyList<String>(), emptyModsMouse.keyIds)
        assertEquals(KbmMouseAction.RMB, emptyModsMouse.mouseAction)

        // Display text and compactDisplayText formatting
        assertEquals("Ctrl+C", KbmBinding(listOf("C", "Ctrl")).displayText())
        assertEquals("Ctrl+C", KbmBinding(listOf("C", "Ctrl")).compactDisplayText())
        assertEquals("Alt+Tab", KbmBinding(listOf("Alt", "Tab")).compactDisplayText())
        assertEquals("Ctrl+LMB", KbmBinding(listOf("Ctrl"), KbmMouseAction.LMB).compactDisplayText())
        assertEquals("Ctrl+Shift+X", KbmBinding(listOf("Shift", "X", "Ctrl")).displayText())
        assertEquals("C+S+X", KbmBinding(listOf("Shift", "X", "Ctrl")).compactDisplayText())
        assertEquals("S+Space", KbmBinding(listOf("Shift", "Space")).compactDisplayText())
        assertEquals("C+S+LMB", KbmBinding(listOf("Shift", "Ctrl"), KbmMouseAction.LMB).compactDisplayText())
        assertEquals("Custom", KbmBinding(listOf("Ctrl", "Shift", "X"), label = " Custom ").compactDisplayText())
        assertEquals(
            listOf("Ctrl", "Shift", "Alt"),
            KbmKeyCatalog.normalizeComboKeyIds(listOf("Win", "Alt", "Shift", "Ctrl", "A"), hasMouseAction = true),
        )
    }

    @Test fun turboModeAndRateCodecRoundTripDefaultsClampingAndValidation() {
        // Legacy v2 control without turboRateHz defaults to KBM_DEFAULT_TURBO_RATE_HZ
        val legacyControl = decode(share(key())).layouts.landscape.single()
        assertEquals(KbmTriggerMode.HOLD, legacyControl.triggerMode)
        assertEquals(KBM_DEFAULT_TURBO_RATE_HZ, legacyControl.turboRateHz)

        // Default-rate HOLD key omits turboRateHz in JSON
        val defaultHoldProfile = VirtualKbmTemplates.defaultProfile().copy(
            layouts = KbmLayouts(
                listOf(KbmControl("h", KbmControlType.KEY, 50f, 50f, binding = KbmBinding(listOf("E")))),
                emptyList(),
            ),
        )
        assertFalse(VirtualKbmCodec.encodeShareCode(defaultHoldProfile).contains("\"turboRateHz\""))

        // TURBO key emits both triggerMode=turbo and turboRateHz (even at default rate) and round-trips
        val turboControl = KbmControl(
            id = "t",
            type = KbmControlType.KEY,
            x = 50f,
            y = 50f,
            binding = KbmBinding(listOf("F")),
            triggerMode = KbmTriggerMode.TURBO,
            turboRateHz = KBM_DEFAULT_TURBO_RATE_HZ,
        )
        val turboProfile = VirtualKbmTemplates.defaultProfile().copy(
            layouts = KbmLayouts(listOf(turboControl), emptyList()),
        )
        val turboJson = VirtualKbmCodec.encodeShareCode(turboProfile)
        assertTrue(turboJson.contains("\"triggerMode\":\"turbo\""))
        assertTrue(turboJson.contains("\"turboRateHz\":$KBM_DEFAULT_TURBO_RATE_HZ"))
        val decodedTurbo = decode(turboJson).layouts.landscape.single()
        assertEquals(KbmTriggerMode.TURBO, decodedTurbo.triggerMode)
        assertEquals(KBM_DEFAULT_TURBO_RATE_HZ, decodedTurbo.turboRateHz)

        // Non-default turboRateHz is preserved even when triggerMode is HOLD
        val customRateHold = turboControl.copy(triggerMode = KbmTriggerMode.HOLD, turboRateHz = 11)
        val customRateJson = VirtualKbmCodec.encodeShareCode(
            VirtualKbmTemplates.defaultProfile().copy(layouts = KbmLayouts(listOf(customRateHold), emptyList())),
        )
        assertTrue(customRateJson.contains("\"turboRateHz\":11"))
        assertEquals(11, decode(customRateJson).layouts.landscape.single().turboRateHz)

        // Clamping out-of-range integer values on decode
        val clampedHigh = decode(share(key().replace("\"x\":11", "\"triggerMode\":\"turbo\",\"turboRateHz\":99,\"x\":11")))
            .layouts.landscape.single()
        assertEquals(KBM_MAX_TURBO_RATE_HZ, clampedHigh.turboRateHz)
        val clampedLow = decode(share(key().replace("\"x\":11", "\"triggerMode\":\"turbo\",\"turboRateHz\":1,\"x\":11")))
            .layouts.landscape.single()
        assertEquals(KBM_MIN_TURBO_RATE_HZ, clampedLow.turboRateHz)

        // Invalid types rejected
        reject(INVALID_SCHEMA, share(key().replace("\"x\":11", "\"turboRateHz\":8.5,\"x\":11")))
        reject(INVALID_SCHEMA, share(key().replace("\"x\":11", "\"turboRateHz\":\"8\",\"x\":11")))
        reject(INVALID_SCHEMA, share(key().replace("\"x\":11", "\"turboRateHz\":null,\"x\":11")))
        reject(INVALID_NUMBER, share(key().replace("\"x\":11", "\"turboRateHz\":NaN,\"x\":11")))
    }

    @Test fun riskNoticeAcknowledgedPersistsAcrossReloadsAndNeverLeaksIntoShareCodes() {
        val memoryOnly = VirtualKbmStore()
        assertFalse(memoryOnly.riskNoticeAcknowledged)
        memoryOnly.acknowledgeRiskNotice()
        assertTrue(memoryOnly.riskNoticeAcknowledged)

        val prefs = FakeSharedPreferences()
        val store = VirtualKbmStore.forTest(prefs)
        assertFalse(store.riskNoticeAcknowledged)
        store.acknowledgeRiskNotice()
        assertTrue(store.riskNoticeAcknowledged)

        val reloaded = VirtualKbmStore.forTest(prefs)
        assertTrue(reloaded.riskNoticeAcknowledged)

        val custom = reloaded.create("shared")
        val shareCode = VirtualKbmCodec.encodeShareCode(custom)
        val storedCustoms = VirtualKbmCodec.encodeCustomProfiles(listOf(custom))
        assertFalse(shareCode.contains("risk_notice"))
        assertFalse(shareCode.contains("riskNotice"))
        assertFalse(storedCustoms.contains("risk_notice"))
        assertFalse(storedCustoms.contains("riskNotice"))

        reject(INVALID_SCHEMA, share().replace("\"v\":2", "\"v\":2,\"riskNoticeAcknowledged\":true"))
    }

    @Test fun hapticTemplatesCodecRoundTripDefaultsAndLegacyCompat() {
        val builtins = VirtualKbmTemplates.builtinProfiles().associateBy { it.id }
        for (portrait in listOf(false, true)) {
            val fpsControls = builtins.getValue("fps").layouts.forOrientation(portrait).associateBy { it.id }
            assertEquals(KbmControlHaptic.STRONG, fpsControls.getValue("fire").haptic)
            assertEquals(KbmControlHaptic.LIGHT, fpsControls.getValue("wasd").haptic)
            for (id in listOf("aim", "Space", "Ctrl", "R", "Shift", "wheel")) {
                assertEquals(KbmControlHaptic.MEDIUM, fpsControls.getValue(id).haptic)
            }

            val mmoControls = builtins.getValue("mmo").layouts.forOrientation(portrait).associateBy { it.id }
            assertEquals(KbmControlHaptic.LIGHT, mmoControls.getValue("wasd").haptic)
            assertEquals(KbmControlHaptic.LIGHT, mmoControls.getValue("look").haptic)
            for (id in listOf("1", "2", "3", "4", "F", "Space", "Z", "wheel")) {
                assertEquals(KbmControlHaptic.MEDIUM, mmoControls.getValue(id).haptic)
            }
        }

        // Encoded share codes omit removed global hapticLevel and encode per-control haptic cleanly
        val fpsShare = VirtualKbmCodec.encodeShareCode(builtins.getValue("fps"))
        assertFalse(fpsShare.contains("\"hapticLevel\""))

        // Legacy share code without haptic defaults to MEDIUM
        val legacy = decode(share(key()))
        assertEquals(KbmControlHaptic.MEDIUM, legacy.layouts.landscape.single().haptic)

        // Legacy share code with global hapticLevel is silently ignored, and control haptic="follow" maps to MEDIUM
        val legacyWithFollow = share(key().replace("\"x\":11", "\"haptic\":\"follow\",\"x\":11"))
            .replace("\"v\":2", "\"v\":2,\"hapticLevel\":\"strong\"")
        assertEquals(KbmControlHaptic.MEDIUM, decode(legacyWithFollow).layouts.landscape.single().haptic)

        // All 4 control haptic levels encode and round-trip
        val baseControl = KbmControl("f", KbmControlType.KEY, 50f, 50f, binding = KbmBinding(listOf("E")))
        for (level in KbmControlHaptic.entries) {
            val c = baseControl.copy(haptic = level)
            val code = VirtualKbmCodec.encodeShareCode(
                VirtualKbmTemplates.defaultProfile().copy(layouts = KbmLayouts(listOf(c), emptyList())),
            )
            assertTrue(code.contains("\"haptic\":\"${level.wire}\""))
            assertEquals(level, decode(code).layouts.landscape.single().haptic)
        }

        // FIRE_AIM in TURBO mode encodes and round-trips turboRateHz
        val turboFire = KbmControl(
            id = "fire",
            type = KbmControlType.FIRE_AIM,
            x = 80f,
            y = 65f,
            binding = KbmBinding(mouseAction = KbmMouseAction.LMB),
            triggerMode = KbmTriggerMode.TURBO,
            turboRateHz = 10,
            haptic = KbmControlHaptic.STRONG,
        )
        val turboFireCode = VirtualKbmCodec.encodeShareCode(
            VirtualKbmTemplates.defaultProfile().copy(layouts = KbmLayouts(listOf(turboFire), emptyList())),
        )
        assertTrue(turboFireCode.contains("\"turboRateHz\":10"))
        val decodedFire = decode(turboFireCode).layouts.landscape.single()
        assertEquals(KbmTriggerMode.TURBO, decodedFire.triggerMode)
        assertEquals(10, decodedFire.turboRateHz)
        assertEquals(KbmControlHaptic.STRONG, decodedFire.haptic)

        // Invalid control haptic wire values rejected
        reject(INVALID_SCHEMA, share(key().replace("\"x\":11", "\"haptic\":\"ultra\",\"x\":11")))
        reject(INVALID_SCHEMA, share(key().replace("\"x\":11", "\"haptic\":null,\"x\":11")))
        reject(INVALID_SCHEMA, share(key().replace("\"x\":11", "\"haptic\":1,\"x\":11")))
    }

    @Test fun controlHapticPersistsAcrossStoreReloads() {
        val prefs = FakeSharedPreferences()
        val store = VirtualKbmStore.forTest(prefs)
        val custom = store.create("haptic-custom")
        val controls = listOf(
            KbmControl(
                "k1", KbmControlType.KEY, 50f, 50f,
                binding = KbmBinding(listOf("Space")),
                haptic = KbmControlHaptic.OFF,
            ),
            KbmControl(
                "k2", KbmControlType.FIRE_AIM, 70f, 60f,
                binding = KbmBinding(mouseAction = KbmMouseAction.LMB),
                triggerMode = KbmTriggerMode.TURBO,
                turboRateHz = 9,
                haptic = KbmControlHaptic.STRONG,
            ),
        )
        store.updateLayout(custom.id, false, controls, " copy")

        val reloaded = VirtualKbmStore.forTest(prefs)
        assertEquals(custom.id, reloaded.currentProfile.id)
        val reloadedControls = reloaded.currentProfile.layouts.landscape.associateBy { it.id }
        assertEquals(KbmControlHaptic.OFF, reloadedControls.getValue("k1").haptic)
        assertEquals(KbmControlHaptic.STRONG, reloadedControls.getValue("k2").haptic)
        assertEquals(KbmTriggerMode.TURBO, reloadedControls.getValue("k2").triggerMode)
        assertEquals(9, reloadedControls.getValue("k2").turboRateHz)
    }

    private class FakeSharedPreferences : SharedPreferences {
        private val data = mutableMapOf<String, Any?>()

        override fun getAll(): MutableMap<String, *> = data.toMutableMap()
        override fun getString(key: String?, defValue: String?): String? =
            if (key != null && key in data) data[key] as? String else defValue
        @Suppress("UNCHECKED_CAST")
        override fun getStringSet(key: String?, defValues: MutableSet<String>?): MutableSet<String>? =
            if (key != null && key in data) data[key] as? MutableSet<String> else defValues
        override fun getInt(key: String?, defValue: Int): Int = (data[key] as? Int) ?: defValue
        override fun getLong(key: String?, defValue: Long): Long = (data[key] as? Long) ?: defValue
        override fun getFloat(key: String?, defValue: Float): Float = (data[key] as? Float) ?: defValue
        override fun getBoolean(key: String?, defValue: Boolean): Boolean = (data[key] as? Boolean) ?: defValue
        override fun contains(key: String?): Boolean = key != null && key in data
        override fun registerOnSharedPreferenceChangeListener(listener: SharedPreferences.OnSharedPreferenceChangeListener?) = Unit
        override fun unregisterOnSharedPreferenceChangeListener(listener: SharedPreferences.OnSharedPreferenceChangeListener?) = Unit

        override fun edit(): SharedPreferences.Editor = object : SharedPreferences.Editor {
            private val pending = mutableMapOf<String, Any?>()
            private var clearAll = false

            override fun putString(key: String?, value: String?) = apply { if (key != null) pending[key] = value }
            override fun putStringSet(key: String?, values: MutableSet<String>?) = apply { if (key != null) pending[key] = values }
            override fun putInt(key: String?, value: Int) = apply { if (key != null) pending[key] = value }
            override fun putLong(key: String?, value: Long) = apply { if (key != null) pending[key] = value }
            override fun putFloat(key: String?, value: Float) = apply { if (key != null) pending[key] = value }
            override fun putBoolean(key: String?, value: Boolean) = apply { if (key != null) pending[key] = value }
            override fun remove(key: String?) = apply { if (key != null) pending[key] = null }
            override fun clear() = apply { clearAll = true }
            override fun commit(): Boolean {
                apply()
                return true
            }
            override fun apply() {
                if (clearAll) data.clear()
                for ((k, v) in pending) {
                    if (v == null) data.remove(k) else data[k] = v
                }
            }
        }
    }
}
