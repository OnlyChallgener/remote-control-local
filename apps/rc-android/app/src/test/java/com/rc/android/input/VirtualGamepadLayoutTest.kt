package com.rc.android.input

import android.content.ContextWrapper
import android.content.SharedPreferences
import com.rc.android.model.HapticLevel
import java.lang.reflect.Proxy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class VirtualGamepadLayoutTest {

    @Test
    fun defaultsCoverAllControlsWithinSafeBoundsAndHapticTiers() {
        for (compact in listOf(true, false)) {
            val cfg = VirtualGamepadLayoutConfig.defaultFor(compact)
            assertTrue(cfg.alpha in VirtualGamepadLayoutConfig.MIN_ALPHA..VirtualGamepadLayoutConfig.MAX_ALPHA)
            assertEquals(GamepadControlId.entries.size, cfg.controls.size)
            for (id in GamepadControlId.entries) {
                val p = cfg.placement(id)
                assertTrue("${id.key} x out of bounds: ${p.x}", p.x in 0.04f..0.96f)
                assertTrue("${id.key} y out of bounds: ${p.y}", p.y in 0.06f..0.94f)
                assertTrue("${id.key} scale out of bounds: ${p.scale}", p.scale in ControlPlacement.MIN_SCALE..ControlPlacement.MAX_SCALE)
            }
            assertEquals(HapticLevel.STRONG, cfg.placement(GamepadControlId.LEFT_SHOULDERS).hapticLevel)
            assertEquals(HapticLevel.STRONG, cfg.placement(GamepadControlId.RIGHT_SHOULDERS).hapticLevel)
            assertEquals(HapticLevel.STRONG, cfg.placement(GamepadControlId.L3).hapticLevel)
            assertEquals(HapticLevel.STRONG, cfg.placement(GamepadControlId.R3).hapticLevel)
            assertEquals(HapticLevel.MEDIUM, cfg.placement(GamepadControlId.LEFT_STICK).hapticLevel)
            assertEquals(HapticLevel.MEDIUM, cfg.placement(GamepadControlId.RIGHT_STICK).hapticLevel)
            assertEquals(HapticLevel.MEDIUM, cfg.placement(GamepadControlId.DPAD).hapticLevel)
            assertEquals(HapticLevel.MEDIUM, cfg.placement(GamepadControlId.ABXY).hapticLevel)
            assertEquals(HapticLevel.LIGHT, cfg.placement(GamepadControlId.MENU_KEYS).hapticLevel)
            assertFalse(cfg.placement(GamepadControlId.L3).visible)
            assertFalse(cfg.placement(GamepadControlId.R3).visible)
        }
    }

    @Test
    fun withAllHapticsUpdatesAllNineControlGroups() {
        val base = VirtualGamepadLayoutConfig.defaultLandscape()
        for (level in HapticLevel.entries) {
            val updated = base.withAllHaptics(level)
            assertEquals(9, updated.controls.size)
            for (id in GamepadControlId.entries) {
                val before = base.placement(id)
                val after = updated.placement(id)
                assertEquals(level, after.hapticLevel)
                assertEquals(before.x, after.x, 0.0001f)
                assertEquals(before.y, after.y, 0.0001f)
                assertEquals(before.scale, after.scale, 0.0001f)
                assertEquals(before.visible, after.visible)
            }
        }
    }

    @Test
    fun fiveColumnJsonRoundTripIsStableAndClampsOutOfRange() {
        val original = VirtualGamepadLayoutConfig.defaultLandscape()
            .withAlpha(0.62f)
            .withRumbleStrength(0.45f)
            .copy(lockTouch = true, pureGamepadMode = true)
            .withControl(GamepadControlId.ABXY, ControlPlacement(0.84f, 0.66f, 1.35f, true, HapticLevel.STRONG))
            .withControl(GamepadControlId.RIGHT_STICK, ControlPlacement(0.70f, 0.75f, 0.80f, false, HapticLevel.OFF))
            .withControl(GamepadControlId.L3, ControlPlacement(0.10f, 0.50f, 1.10f, true, HapticLevel.LIGHT))

        val json1 = original.toJson()
        val parsed = VirtualGamepadLayoutConfig.fromJson(json1, compact = false)
        assertEquals(0.62f, parsed.alpha, 0.001f)
        assertEquals(0.45f, parsed.rumbleStrength, 0.001f)
        assertTrue(parsed.lockTouch)
        assertTrue(parsed.pureGamepadMode)
        assertEquals(0.84f, parsed.placement(GamepadControlId.ABXY).x, 0.001f)
        assertEquals(1.35f, parsed.placement(GamepadControlId.ABXY).scale, 0.001f)
        assertEquals(HapticLevel.STRONG, parsed.placement(GamepadControlId.ABXY).hapticLevel)
        assertFalse(parsed.placement(GamepadControlId.RIGHT_STICK).visible)
        assertEquals(HapticLevel.OFF, parsed.placement(GamepadControlId.RIGHT_STICK).hapticLevel)
        assertTrue(parsed.placement(GamepadControlId.L3).visible)
        assertEquals(HapticLevel.LIGHT, parsed.placement(GamepadControlId.L3).hapticLevel)

        // Second round-trip produces identical serialized form.
        assertEquals(json1, parsed.toJson())

        // Out-of-range numeric values clamp safely.
        val clamped = VirtualGamepadLayoutConfig.fromJson(
            "alpha=-0.5;abxy=-2.0,5.0,9.9,1,strong",
            compact = true,
        )
        assertEquals(VirtualGamepadLayoutConfig.MIN_ALPHA, clamped.alpha, 0.001f)
        assertEquals(0.04f, clamped.placement(GamepadControlId.ABXY).x, 0.001f)
        assertEquals(0.94f, clamped.placement(GamepadControlId.ABXY).y, 0.001f)
        assertEquals(ControlPlacement.MAX_SCALE, clamped.placement(GamepadControlId.ABXY).scale, 0.001f)
        assertEquals(HapticLevel.STRONG, clamped.placement(GamepadControlId.ABXY).hapticLevel)
    }

    @Test
    fun legacyFourColumnMigrationRespectsGlobalHapticStickEdgeAndStyle() {
        val hapticOff = VirtualGamepadLayoutConfig.fromJson(
            "haptic=0;abxy=0.85,0.70,1.0,1;left_stick=0.12,0.74,1.0,1",
            compact = false,
        )
        for (id in GamepadControlId.entries) {
            assertEquals("Expected OFF for ${id.key}", HapticLevel.OFF, hapticOff.placement(id).hapticLevel)
        }

        val stickEdgeOff = VirtualGamepadLayoutConfig.fromJson(
            "stick_edge=0;left_stick=0.12,0.74,1.0,1;abxy=0.85,0.70,1.0,1",
            compact = false,
        )
        assertEquals(HapticLevel.OFF, stickEdgeOff.placement(GamepadControlId.LEFT_STICK).hapticLevel)
        assertEquals(HapticLevel.OFF, stickEdgeOff.placement(GamepadControlId.RIGHT_STICK).hapticLevel)
        assertEquals(HapticLevel.MEDIUM, stickEdgeOff.placement(GamepadControlId.ABXY).hapticLevel)

        val softStyle = VirtualGamepadLayoutConfig.fromJson(
            "haptic_style=soft;abxy=0.85,0.70,1.0,1",
            compact = false,
        )
        assertEquals(HapticLevel.LIGHT, softStyle.placement(GamepadControlId.ABXY).hapticLevel)
        assertEquals(HapticLevel.LIGHT, softStyle.placement(GamepadControlId.DPAD).hapticLevel)

        val heavyStyle = VirtualGamepadLayoutConfig.fromJson(
            "haptic_style=heavy;abxy=0.85,0.70,1.0,1",
            compact = false,
        )
        assertEquals(HapticLevel.STRONG, heavyStyle.placement(GamepadControlId.ABXY).hapticLevel)
        assertEquals(HapticLevel.STRONG, heavyStyle.placement(GamepadControlId.DPAD).hapticLevel)
    }

    @Test
    fun legacySixColumnPerControlOverrideTakesPrecedenceOverLegacyHeader() {
        val parsed = VirtualGamepadLayoutConfig.fromJson(
            "haptic=0;abxy=0.85,0.70,1.0,1,heavy,0.8;dpad=0.27,0.78,0.95,1,soft,0.6;l3=0.08,0.48,0.95,1,heavy,0.0;menu_keys=0.50,0.90,1.0,1,crisp,0.30",
            compact = false,
        )
        assertEquals(HapticLevel.STRONG, parsed.placement(GamepadControlId.ABXY).hapticLevel)
        assertEquals(HapticLevel.LIGHT, parsed.placement(GamepadControlId.DPAD).hapticLevel)
        assertEquals(HapticLevel.OFF, parsed.placement(GamepadControlId.L3).hapticLevel)
        assertEquals(HapticLevel.LIGHT, parsed.placement(GamepadControlId.MENU_KEYS).hapticLevel)
        // Unspecified controls still inherit the legacy haptic=0 header.
        assertEquals(HapticLevel.OFF, parsed.placement(GamepadControlId.LEFT_STICK).hapticLevel)
        assertEquals(HapticLevel.OFF, parsed.placement(GamepadControlId.LEFT_SHOULDERS).hapticLevel)
    }

    @Test
    fun outOfOrderLegacyKvPairsMigrateDeterministically() {
        val parsed = VirtualGamepadLayoutConfig.fromJson(
            "abxy=0.85,0.70,1.0,1;left_stick=0.12,0.74,1.0,1;haptic_style=heavy;stick_edge=0",
            compact = false,
        )
        assertEquals(HapticLevel.STRONG, parsed.placement(GamepadControlId.ABXY).hapticLevel)
        assertEquals(HapticLevel.OFF, parsed.placement(GamepadControlId.LEFT_STICK).hapticLevel)
        assertEquals(HapticLevel.OFF, parsed.placement(GamepadControlId.RIGHT_STICK).hapticLevel)
    }

    @Test
    fun bothRumbleLoadersRejectNonFiniteSharedPreferencesAndPreserveLegacyFallback() {
        var stored: Float? = null
        val prefs = Proxy.newProxyInstance(
            javaClass.classLoader, arrayOf(SharedPreferences::class.java),
        ) { _, method, args ->
            when (method.name) {
                "getString" -> "rumble_str=0.35"
                "getFloat" -> {
                    assertEquals("rumble_strength_v1", args[0])
                    stored ?: args[1]
                }
                else -> error("Unexpected preference call: $method")
            }
        } as SharedPreferences
        val context = object : ContextWrapper(null) {
            override fun getSharedPreferences(name: String?, mode: Int): SharedPreferences = prefs
        }
        val default = VirtualGamepadLayoutConfig.DEFAULT_RUMBLE_STRENGTH
        assertEquals(0.35f, VirtualGamepadLayoutStore.load(context, false).rumbleStrength, 0f)
        assertEquals(default, VirtualGamepadLayoutStore.loadRumbleStrength(context), 0f)
        for ((raw, expected) in listOf(
            -0.5f to 0f, 1.2f to 1f, 0.6f to 0.6f,
            Float.NaN to default, Float.NEGATIVE_INFINITY to default, Float.POSITIVE_INFINITY to default,
        )) {
            stored = raw
            assertEquals(expected, VirtualGamepadLayoutStore.load(context, true).rumbleStrength, 0f)
            assertEquals(expected, VirtualGamepadLayoutStore.loadRumbleStrength(context), 0f)
        }
    }

    @Test
    fun nonFiniteFloatsFallBackSafelyWithoutCorruptingLayout() {
        val defaults = VirtualGamepadLayoutConfig.defaultLandscape()
        val parsed = VirtualGamepadLayoutConfig.fromJson(
            "alpha=NaN;rumble_str=Infinity;haptic_str=-Infinity;abxy=NaN,Infinity,-Infinity,1,medium",
            compact = false,
        )
        assertEquals(defaults.alpha, parsed.alpha, 0.0001f)
        assertEquals(defaults.rumbleStrength, parsed.rumbleStrength, 0.0001f)
        val abxy = parsed.placement(GamepadControlId.ABXY)
        val defaultAbxy = defaults.placement(GamepadControlId.ABXY)
        assertEquals(defaultAbxy.x, abxy.x, 0.0001f)
        assertEquals(defaultAbxy.y, abxy.y, 0.0001f)
        assertEquals(defaultAbxy.scale, abxy.scale, 0.0001f)
        assertEquals(HapticLevel.MEDIUM, abxy.hapticLevel)
    }
}
