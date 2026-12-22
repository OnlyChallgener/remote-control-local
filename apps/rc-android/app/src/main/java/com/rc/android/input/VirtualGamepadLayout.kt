package com.rc.android.input

import android.content.Context
import android.media.AudioAttributes
import android.os.Build
import android.os.SystemClock
import android.os.VibrationAttributes
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.provider.Settings
import com.rc.android.model.HapticLevel
import java.util.Locale
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.roundToLong

/**
 * Editable control groups in [com.rc.android.ui.VirtualGamepadOverlay].
 * Each group can be dragged, scaled, or toggled visible independently, with
 * separate saved profiles for portrait and landscape orientations.
 */
enum class GamepadControlId(val key: String, val labelZh: String, val labelEn: String) {
    LEFT_STICK("left_stick", "左摇杆", "Left Stick"),
    RIGHT_STICK("right_stick", "右摇杆", "Right Stick"),
    DPAD("dpad", "十字键", "D-Pad"),
    ABXY("abxy", "ABXY", "ABXY"),
    LEFT_SHOULDERS("left_shoulders", "LT / LB", "LT / LB"),
    RIGHT_SHOULDERS("right_shoulders", "RB / RT", "RB / RT"),
    MENU_KEYS("menu_keys", "BACK / START", "BACK / START"),
    L3("l3", "L3", "L3"),
    R3("r3", "R3", "R3"),
    ;

    fun label(isZh: Boolean): String = if (isZh) labelZh else labelEn

    val isStick: Boolean get() = this == LEFT_STICK || this == RIGHT_STICK

    companion object {
        fun fromKey(key: String): GamepadControlId? = entries.firstOrNull { it.key == key }
    }
}

/**
 * Normalized placement and per-control haptic level inside the overlay canvas.
 * [x] and [y] represent the control center in `[0f, 1f]` of available width/height.
 */
data class ControlPlacement(
    val x: Float,
    val y: Float,
    val scale: Float = 1f,
    val visible: Boolean = true,
    val hapticLevel: HapticLevel = HapticLevel.MEDIUM,
) {
    fun clamped(): ControlPlacement = copy(
        x = x.coerceIn(0.04f, 0.96f),
        y = y.coerceIn(0.06f, 0.94f),
        scale = scale.coerceIn(MIN_SCALE, MAX_SCALE),
    )

    companion object {
        const val MIN_SCALE = 0.6f
        const val MAX_SCALE = 1.6f
    }
}

data class VirtualGamepadLayoutConfig(
    val alpha: Float = DEFAULT_ALPHA,
    val rumbleStrength: Float = DEFAULT_RUMBLE_STRENGTH,
    val lockTouch: Boolean = false,
    val pureGamepadMode: Boolean = false,
    val controls: Map<GamepadControlId, ControlPlacement>,
) {
    val effectiveLockTouch: Boolean get() = lockTouch || pureGamepadMode

    fun placement(id: GamepadControlId): ControlPlacement =
        controls[id] ?: defaultLandscape().controls.getValue(id)

    fun withControl(id: GamepadControlId, placement: ControlPlacement): VirtualGamepadLayoutConfig =
        copy(controls = controls + (id to placement.clamped()))

    /** Applies [level] uniformly to all 9 control groups (buttons, sticks, and hidden L3/R3). */
    fun withAllHaptics(level: HapticLevel): VirtualGamepadLayoutConfig =
        copy(controls = controls.mapValues { (_, p) -> p.copy(hapticLevel = level) })

    fun withAlpha(next: Float): VirtualGamepadLayoutConfig =
        copy(alpha = next.coerceIn(MIN_ALPHA, MAX_ALPHA))

    fun withRumbleStrength(next: Float): VirtualGamepadLayoutConfig =
        copy(rumbleStrength = next.coerceIn(0f, 1f))

    fun toJson(): String {
        val sb = StringBuilder()
        sb.append(
            String.format(
                Locale.US,
                "alpha=%.4f;rumble_str=%.4f;lock_touch=%d;pure_gp=%d",
                alpha,
                rumbleStrength,
                if (lockTouch) 1 else 0,
                if (pureGamepadMode) 1 else 0,
            ),
        )
        for ((id, p) in controls) {
            sb.append(';')
            sb.append(
                String.format(
                    Locale.US,
                    "%s=%.4f,%.4f,%.4f,%d,%s",
                    id.key,
                    p.x,
                    p.y,
                    p.scale,
                    if (p.visible) 1 else 0,
                    p.hapticLevel.prefValue,
                ),
            )
        }
        return sb.toString()
    }

    companion object {
        const val MIN_ALPHA = 0.0f
        const val MAX_ALPHA = 1.0f
        const val DEFAULT_ALPHA = 0.85f
        const val DEFAULT_RUMBLE_STRENGTH = 0.80f

        /** Ergonomic thumb-arc layout for landscape / wide screens. */
        fun defaultLandscape(): VirtualGamepadLayoutConfig = VirtualGamepadLayoutConfig(
            alpha = DEFAULT_ALPHA,
            rumbleStrength = DEFAULT_RUMBLE_STRENGTH,
            lockTouch = false,
            pureGamepadMode = false,
            controls = mapOf(
                GamepadControlId.LEFT_SHOULDERS to ControlPlacement(0.11f, 0.24f, 1.0f, true, HapticLevel.STRONG),
                GamepadControlId.RIGHT_SHOULDERS to ControlPlacement(0.89f, 0.24f, 1.0f, true, HapticLevel.STRONG),
                GamepadControlId.LEFT_STICK to ControlPlacement(0.11f, 0.74f, 1.0f, true, HapticLevel.MEDIUM),
                GamepadControlId.DPAD to ControlPlacement(0.27f, 0.78f, 0.95f, true, HapticLevel.MEDIUM),
                GamepadControlId.RIGHT_STICK to ControlPlacement(0.73f, 0.78f, 0.95f, true, HapticLevel.MEDIUM),
                GamepadControlId.ABXY to ControlPlacement(0.89f, 0.74f, 1.0f, true, HapticLevel.MEDIUM),
                GamepadControlId.MENU_KEYS to ControlPlacement(0.50f, 0.90f, 1.0f, true, HapticLevel.LIGHT),
                GamepadControlId.L3 to ControlPlacement(0.08f, 0.48f, 0.95f, false, HapticLevel.STRONG),
                GamepadControlId.R3 to ControlPlacement(0.92f, 0.48f, 0.95f, false, HapticLevel.STRONG),
            ),
        )

        /** Compact non-overlapping layout for portrait / narrow phones. */
        fun defaultPortrait(): VirtualGamepadLayoutConfig = VirtualGamepadLayoutConfig(
            alpha = DEFAULT_ALPHA,
            rumbleStrength = DEFAULT_RUMBLE_STRENGTH,
            lockTouch = false,
            pureGamepadMode = false,
            controls = mapOf(
                GamepadControlId.LEFT_SHOULDERS to ControlPlacement(0.22f, 0.14f, 0.95f, true, HapticLevel.STRONG),
                GamepadControlId.RIGHT_SHOULDERS to ControlPlacement(0.78f, 0.14f, 0.95f, true, HapticLevel.STRONG),
                GamepadControlId.MENU_KEYS to ControlPlacement(0.50f, 0.20f, 0.95f, true, HapticLevel.LIGHT),
                GamepadControlId.DPAD to ControlPlacement(0.20f, 0.71f, 0.92f, true, HapticLevel.MEDIUM),
                GamepadControlId.LEFT_STICK to ControlPlacement(0.20f, 0.88f, 1.0f, true, HapticLevel.MEDIUM),
                GamepadControlId.RIGHT_STICK to ControlPlacement(0.80f, 0.71f, 0.90f, true, HapticLevel.MEDIUM),
                GamepadControlId.ABXY to ControlPlacement(0.80f, 0.88f, 1.0f, true, HapticLevel.MEDIUM),
                GamepadControlId.L3 to ControlPlacement(0.45f, 0.74f, 0.90f, false, HapticLevel.STRONG),
                GamepadControlId.R3 to ControlPlacement(0.55f, 0.74f, 0.90f, false, HapticLevel.STRONG),
            ),
        )

        fun defaultFor(compact: Boolean): VirtualGamepadLayoutConfig =
            if (compact) defaultPortrait() else defaultLandscape()

        private fun parseFiniteFloat(raw: String?): Float? =
            raw?.trim()?.toFloatOrNull()?.takeIf { it.isFinite() }

        private fun parseDirectHapticLevel(token: String): HapticLevel? = when (token.trim().lowercase(Locale.ROOT)) {
            "off" -> HapticLevel.OFF
            "light" -> HapticLevel.LIGHT
            "medium" -> HapticLevel.MEDIUM
            "strong" -> HapticLevel.STRONG
            else -> null
        }

        private fun mapLegacyStyleAndStrength(styleToken: String?, strength: Float?): HapticLevel {
            val normalizedStyle = styleToken?.trim()?.lowercase(Locale.ROOT)
            if (normalizedStyle == "off") return HapticLevel.OFF
            if (strength != null && strength <= 0.01f) return HapticLevel.OFF
            return when (normalizedStyle) {
                "soft" -> HapticLevel.LIGHT
                "heavy" -> HapticLevel.STRONG
                else -> if (strength != null && strength <= 0.35f) HapticLevel.LIGHT else HapticLevel.MEDIUM
            }
        }

        fun fromJson(raw: String?, compact: Boolean): VirtualGamepadLayoutConfig {
            val base = defaultFor(compact)
            if (raw.isNullOrBlank()) return base

            var alpha = base.alpha
            var rumbleStrength = base.rumbleStrength
            var lockTouch = base.lockTouch
            var pureGamepadMode = base.pureGamepadMode

            // Collect legacy global fields first so KV ordering never breaks migration.
            var legacyHaptic: Boolean? = null
            var legacyHapticStrength: Float? = null
            var legacyHapticStyle: String? = null
            var legacyStickEdge: Boolean? = null
            val rawControls = LinkedHashMap<GamepadControlId, List<String>>()

            for (entry in raw.split(';')) {
                val eq = entry.indexOf('=')
                if (eq <= 0) continue
                val key = entry.substring(0, eq).trim()
                val value = entry.substring(eq + 1).trim()
                when (key) {
                    "alpha" -> parseFiniteFloat(value)?.let { alpha = it.coerceIn(MIN_ALPHA, MAX_ALPHA) }
                    "haptic" -> legacyHaptic = (value == "1" || value.equals("true", ignoreCase = true))
                    "haptic_str" -> parseFiniteFloat(value)?.let { legacyHapticStrength = it.coerceIn(0f, 1f) }
                    "rumble_str" -> parseFiniteFloat(value)?.let { rumbleStrength = it.coerceIn(0f, 1f) }
                    "haptic_style" -> legacyHapticStyle = value
                    "stick_edge" -> legacyStickEdge = (value == "1" || value.equals("true", ignoreCase = true))
                    "lock_touch" -> lockTouch = (value == "1" || value.equals("true", ignoreCase = true))
                    "pure_gp" -> pureGamepadMode = (value == "1" || value.equals("true", ignoreCase = true))
                    else -> {
                        val id = GamepadControlId.fromKey(key) ?: continue
                        val parts = value.split(',')
                        if (parts.size >= 4) rawControls[id] = parts
                    }
                }
            }

            val hasLegacyGlobal = legacyHaptic != null ||
                legacyHapticStrength != null ||
                legacyHapticStyle != null ||
                legacyStickEdge != null

            fun resolveLegacyGlobalLevel(id: GamepadControlId, fallback: HapticLevel): HapticLevel {
                if (!hasLegacyGlobal) return fallback
                if (id.isStick && legacyStickEdge == false) return HapticLevel.OFF
                if (legacyHaptic == false) return HapticLevel.OFF
                if (legacyHapticStrength != null && legacyHapticStrength!! <= 0.01f) return HapticLevel.OFF
                if (legacyHapticStyle?.trim()?.equals("off", ignoreCase = true) == true) return HapticLevel.OFF
                return if (legacyHapticStyle != null || legacyHapticStrength != null) {
                    mapLegacyStyleAndStrength(legacyHapticStyle, legacyHapticStrength)
                } else {
                    fallback
                }
            }

            val merged = base.controls.toMutableMap()
            for (id in GamepadControlId.entries) {
                val fallback = merged.getValue(id)
                val parts = rawControls[id]
                if (parts == null) {
                    if (hasLegacyGlobal) {
                        merged[id] = fallback.copy(hapticLevel = resolveLegacyGlobalLevel(id, fallback.hapticLevel))
                    }
                    continue
                }
                val resolvedLevel = when {
                    parts.size >= 5 -> {
                        val direct = parseDirectHapticLevel(parts[4])
                        val strength = if (parts.size >= 6) parseFiniteFloat(parts[5])?.coerceIn(0f, 1f) else null
                        if (direct != null) {
                            if (strength != null && strength <= 0.01f) HapticLevel.OFF else direct
                        } else {
                            mapLegacyStyleAndStrength(parts[4], strength)
                        }
                    }
                    else -> resolveLegacyGlobalLevel(id, fallback.hapticLevel)
                }
                merged[id] = ControlPlacement(
                    x = parseFiniteFloat(parts[0]) ?: fallback.x,
                    y = parseFiniteFloat(parts[1]) ?: fallback.y,
                    scale = parseFiniteFloat(parts[2]) ?: fallback.scale,
                    visible = parts[3] == "1" || parts[3].equals("true", ignoreCase = true),
                    hapticLevel = resolvedLevel,
                ).clamped()
            }

            return VirtualGamepadLayoutConfig(
                alpha = alpha,
                rumbleStrength = rumbleStrength,
                lockTouch = lockTouch,
                pureGamepadMode = pureGamepadMode,
                controls = merged,
            )
        }
    }
}

object VirtualGamepadLayoutStore {
    private const val PREFS_NAME = "rc_virtual_gamepad_layout"
    private const val KEY_PORTRAIT = "layout_portrait_v1"
    private const val KEY_LANDSCAPE = "layout_landscape_v1"
    private const val KEY_RUMBLE_STRENGTH = "rumble_strength_v1"

    private fun normalizedRumbleStrength(value: Float): Float =
        if (value.isFinite()) value.coerceIn(0f, 1f) else VirtualGamepadLayoutConfig.DEFAULT_RUMBLE_STRENGTH

    fun load(context: Context, compact: Boolean): VirtualGamepadLayoutConfig {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val key = if (compact) KEY_PORTRAIT else KEY_LANDSCAPE
        val parsed = VirtualGamepadLayoutConfig.fromJson(prefs.getString(key, null), compact)
        val sharedRumble = normalizedRumbleStrength(prefs.getFloat(KEY_RUMBLE_STRENGTH, parsed.rumbleStrength))
        VirtualGamepadHaptics.setRumbleStrength(sharedRumble)
        return parsed.copy(rumbleStrength = sharedRumble)
    }

    fun save(context: Context, compact: Boolean, config: VirtualGamepadLayoutConfig) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val key = if (compact) KEY_PORTRAIT else KEY_LANDSCAPE
        val clamped = normalizedRumbleStrength(config.rumbleStrength)
        VirtualGamepadHaptics.setRumbleStrength(clamped)
        if (clamped <= 0f) VirtualGamepadHaptics.stopGameRumble(context)
        prefs.edit()
            .putString(key, config.copy(rumbleStrength = clamped).toJson())
            .putFloat(KEY_RUMBLE_STRENGTH, clamped)
            .apply()
    }

    fun loadRumbleStrength(context: Context): Float {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizedRumbleStrength(
            prefs.getFloat(KEY_RUMBLE_STRENGTH, VirtualGamepadLayoutConfig.DEFAULT_RUMBLE_STRENGTH),
        )
    }
}

internal data class UnifiedHapticSpec(
    val primitiveScale: Float,
    val oneShotMs: Long,
    val oneShotAmp: Int,
    val basicFallbackMs: Long,
)

internal const val UNIFIED_ONE_SHOT_MS = 15L

private val OPLUS_AMPLITUDE_BRANDS = setOf("oppo", "oneplus", "realme")

/**
 * ColorOS / Oplus devices (OPPO / OnePlus / Realme, e.g. Find X9 / PLG110) can report
 * `hasAmplitudeControl() == false` while still scaling OneShot amplitudes linearly via
 * `OplusPrebakedSegment` (`mEffectStrength = amp * 2400 / 255`).
 */
internal fun useAmplitudeControl(
    hasAmplitudeControl: Boolean,
    manufacturer: String = Build.MANUFACTURER.orEmpty(),
    brand: String = Build.BRAND.orEmpty(),
): Boolean {
    if (hasAmplitudeControl) return true
    val m = manufacturer.trim().lowercase(java.util.Locale.ROOT)
    val b = brand.trim().lowercase(java.util.Locale.ROOT)
    return m in OPLUS_AMPLITUDE_BRANDS || b in OPLUS_AMPLITUDE_BRANDS
}

/**
 * Single unified 3-tier haptic specification shared by the entire Android app
 * (Outer UI, Trackpad, Direct Touch, Native Multi-touch, Keys & Wheel, Virtual KBM, Virtual Gamepad).
 *
 * - API 31+ with PRIMITIVE_CLICK: locked single primitive with 0.30 / 0.62 / 1.00 scale.
 * - Amplitude-capable without primitives (including Oplus devices that under-report
 *   `hasAmplitudeControl()`): locked 15ms OneShot with 85 / 170 / 255 amplitude
 *   (exact 800 / 1600 / 2400 = 1:2:3 span on ColorOS waveform #2, 33% / 67% / 100% on standard HALs).
 * - Basic motor without amplitude control: monotonic 10 / 20 / 30 ms with explicit 85 / 170 / 255
 *   amplitude (ignored safely by fixed-amplitude HALs, linear on any OEM that under-reports capability).
 */
internal fun resolveUnifiedHapticSpec(
    level: HapticLevel,
    fixedOneShotMs: Long = UNIFIED_ONE_SHOT_MS,
): UnifiedHapticSpec? = when (level) {
    HapticLevel.OFF -> null
    HapticLevel.LIGHT -> UnifiedHapticSpec(
        primitiveScale = 0.30f,
        oneShotMs = fixedOneShotMs,
        oneShotAmp = 85,
        basicFallbackMs = 10L,
    )
    HapticLevel.MEDIUM -> UnifiedHapticSpec(
        primitiveScale = 0.62f,
        oneShotMs = fixedOneShotMs,
        oneShotAmp = 170,
        basicFallbackMs = 20L,
    )
    HapticLevel.STRONG -> UnifiedHapticSpec(
        primitiveScale = 1.00f,
        oneShotMs = fixedOneShotMs,
        oneShotAmp = 255,
        basicFallbackMs = 30L,
    )
}

internal enum class ActiveMotorOwner {
    NONE,
    RUMBLE,
    TOUCH_KEY,
    PREVIEW,
}

/**
 * Single unified haptic & rumble engine for the phone's default vibrator.
 * All discrete taps (UI, touch, keys/wheel, virtual KBM, virtual gamepad) go through [play],
 * sharing one lock and [ActiveMotorOwner] arbitration with continuous game rumble.
 */
object VirtualGamepadHaptics {
    private const val RUMBLE_DURATION_MS = 180L
    private val TOUCH_AUDIO_ATTRIBUTES: AudioAttributes by lazy {
        AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_ASSISTANCE_SONIFICATION)
            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
            .build()
    }

    @Volatile
    private var rumbleStrength: Float = VirtualGamepadLayoutConfig.DEFAULT_RUMBLE_STRENGTH
    @Volatile
    private var rumbleInitialized = false
    @Volatile
    private var rumbleActiveUntilMs: Long = 0L
    private var activeOwner: ActiveMotorOwner = ActiveMotorOwner.NONE
    private var activeUntilMs: Long = 0L

    // Accessed under the motor ownership lock. A replacement motor gets fresh capabilities.
    private class MotorCapabilities(val motor: Vibrator) {
        val supportsClick by lazy(LazyThreadSafetyMode.NONE) {
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
                motor.areAllPrimitivesSupported(VibrationEffect.Composition.PRIMITIVE_CLICK)
        }
        val amplitude by lazy(LazyThreadSafetyMode.NONE) { useAmplitudeControl(motor.hasAmplitudeControl()) }
    }

    private var cachedCapabilities: MotorCapabilities? = null
    private fun capabilities(motor: Vibrator): MotorCapabilities {
        val cached = cachedCapabilities
        if (cached != null && cached.motor === motor) return cached
        return MotorCapabilities(motor).also { cachedCapabilities = it }
    }

    internal var clockMs: () -> Long = SystemClock::elapsedRealtime

    fun setRumbleStrength(strength: Float) {
        synchronized(this) {
            rumbleStrength = strength.coerceIn(0f, 1f)
            rumbleInitialized = true
        }
    }

    fun isRumbleActive(): Boolean {
        val until = rumbleActiveUntilMs
        return until > 0L && clockMs() < until
    }

    internal fun resetArbitrationForTest() {
        synchronized(this) {
            rumbleActiveUntilMs = 0L
            activeOwner = ActiveMotorOwner.NONE
            activeUntilMs = 0L
        }
    }

    internal fun shouldCancelForRumbleStopLocked(nowMs: Long): Boolean =
        activeOwner == ActiveMotorOwner.RUMBLE && nowMs < activeUntilMs

    internal fun noteMotorStartLocked(owner: ActiveMotorOwner, nowMs: Long, durationMs: Long) {
        activeOwner = owner
        activeUntilMs = nowMs + durationMs.coerceAtLeast(1L)
        if (owner == ActiveMotorOwner.RUMBLE) {
            rumbleActiveUntilMs = activeUntilMs
        }
    }

    internal fun clearRumbleStateLocked() {
        rumbleActiveUntilMs = 0L
        if (activeOwner == ActiveMotorOwner.RUMBLE) {
            activeOwner = ActiveMotorOwner.NONE
            activeUntilMs = 0L
        }
    }

    internal fun getVibrator(context: Context): Vibrator? {
        val appCtx = context.applicationContext
        val vib = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val vm = appCtx.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager
            vm?.defaultVibrator
        } else {
            @Suppress("DEPRECATION")
            appCtx.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
        }
        return if (vib != null && vib.hasVibrator()) vib else null
    }

    private fun isPreApi33TouchHapticsEnabled(context: Context): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) return true
        val resolver = context.contentResolver ?: return true
        @Suppress("DEPRECATION")
        return Settings.System.getInt(
            resolver,
            Settings.System.HAPTIC_FEEDBACK_ENABLED,
            1,
        ) != 0
    }

    private fun Vibrator.vibrateTouchEffect(effect: VibrationEffect) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            vibrate(effect, VibrationAttributes.createForUsage(VibrationAttributes.USAGE_TOUCH))
        } else {
            @Suppress("DEPRECATION")
            vibrate(effect, TOUCH_AUDIO_ATTRIBUTES)
        }
    }

    // API 29/30 may ignore a shorter OneShot at the same amplitude. Cancel before handing
    // the motor to either preview, and only clear ownership if cancellation succeeded.
    internal inline fun interruptRumbleForPreviewLocked(cancel: () -> Unit) {
        if (activeOwner == ActiveMotorOwner.RUMBLE) {
            cancel()
            clearRumbleStateLocked()
        }
    }

    /** Single unified discrete haptic entrypoint for the entire app. */
    fun play(
        context: Context,
        level: HapticLevel,
        preview: Boolean = false,
    ) {
        try {
            play(
                level, preview, Build.VERSION.SDK_INT,
                enabledMotor = {
                    val appContext = context.applicationContext
                    if (isPreApi33TouchHapticsEnabled(appContext)) getVibrator(appContext) else null
                },
                cancel = { cancel() },
                supportsClick = { capabilities(this).supportsClick },
                click = { scale ->
                    val effect = VibrationEffect.startComposition()
                        .addPrimitive(VibrationEffect.Composition.PRIMITIVE_CLICK, scale)
                        .compose()
                    vibrateTouchEffect(effect)
                },
                oneShot = { spec ->
                    val ms = if (capabilities(this).amplitude) spec.oneShotMs else spec.basicFallbackMs
                    vibrateTouchEffect(VibrationEffect.createOneShot(ms, spec.oneShotAmp))
                    ms
                },
            )
        } catch (e: SecurityException) {
            android.util.Log.w("VirtualGamepadHaptics", "Touch feedback rejected", e)
        }
    }

    // Only SDK calls are supplied by the caller; arbitration and effect selection stay together.
    internal inline fun <V : Any> play(
        level: HapticLevel,
        preview: Boolean,
        sdk: Int,
        enabledMotor: () -> V?,
        cancel: V.() -> Unit,
        supportsClick: V.() -> Boolean,
        click: V.(Float) -> Unit,
        oneShot: V.(UnifiedHapticSpec) -> Long,
    ) {
        val spec = resolveUnifiedHapticSpec(level) ?: return
        synchronized(this) {
            if (!preview && isRumbleActive()) return
            val vib = enabledMotor() ?: return
            if (preview) interruptRumbleForPreviewLocked { vib.cancel() }
            val duration = if (sdk >= Build.VERSION_CODES.S && vib.supportsClick()) {
                vib.click(spec.primitiveScale)
                20L
            } else {
                vib.oneShot(spec)
            }
            val owner = if (preview) ActiveMotorOwner.PREVIEW else ActiveMotorOwner.TOUCH_KEY
            noteMotorStartLocked(owner, clockMs(), duration)
        }
    }

    fun playRumblePreview(context: Context, strength: Float) {
        if (strength <= 0.01f) return
        val appContext = context.applicationContext
        synchronized(this) {
            try {
                val vib = getVibrator(appContext) ?: return
                val amp = (strength.pow(0.85f) * 235f).roundToInt().coerceIn(1, 255)
                interruptRumbleForPreviewLocked { vib.cancel() }
                val durationMs = if (capabilities(vib).amplitude) {
                    vib.vibrate(VibrationEffect.createOneShot(85L, amp))
                    85L
                } else {
                    val ms = (45L + (strength * 75f).roundToLong()).coerceIn(40L, 120L)
                    vib.vibrate(VibrationEffect.createOneShot(ms, VibrationEffect.DEFAULT_AMPLITUDE))
                    ms
                }
                noteMotorStartLocked(ActiveMotorOwner.PREVIEW, clockMs(), durationMs)
            } catch (e: SecurityException) {
                android.util.Log.w("VirtualGamepadHaptics", "Rumble preview rejected", e)
            }
        }
    }

    fun stopGameRumble(context: Context) {
        val appContext = context.applicationContext
        synchronized(this) {
            val now = clockMs()
            val shouldCancel = shouldCancelForRumbleStopLocked(now)
            clearRumbleStateLocked()
            if (shouldCancel) {
                try {
                    getVibrator(appContext)?.cancel()
                } catch (e: SecurityException) {
                    android.util.Log.w("VirtualGamepadHaptics", "Rumble cancel rejected", e)
                }
            }
        }
    }

    @Synchronized
    fun playGameRumble(context: Context, largeMotor: Int, smallMotor: Int) {
        val appContext = context.applicationContext
        if (!rumbleInitialized) {
            rumbleStrength = VirtualGamepadLayoutStore.loadRumbleStrength(appContext)
            rumbleInitialized = true
        }
        val scale = rumbleStrength
        val large = largeMotor.coerceIn(0, 255)
        val small = smallMotor.coerceIn(0, 255)
        try {
            val vib = getVibrator(appContext) ?: return
            val now = clockMs()
            if (scale <= 0.01f || (large == 0 && small == 0)) {
                val shouldCancel = shouldCancelForRumbleStopLocked(now)
                clearRumbleStateLocked()
                if (shouldCancel) vib.cancel()
                return
            }
            val peak = maxOf(large, small).toFloat()
            val weighted = large * 0.70f + small * 0.30f
            val norm = ((peak * 0.65f + weighted * 0.35f) / 255f).coerceIn(0f, 1f)
            val shaped = (norm.pow(0.85f) * scale).coerceIn(0.04f, 1f)
            val durationMs = if (capabilities(vib).amplitude) {
                val amp = (shaped * 255f).roundToInt().coerceIn(1, 255)
                vib.vibrate(VibrationEffect.createOneShot(RUMBLE_DURATION_MS, amp))
                RUMBLE_DURATION_MS
            } else {
                val ms = (40L + (shaped * 140f).roundToLong()).coerceIn(35L, RUMBLE_DURATION_MS)
                vib.vibrate(VibrationEffect.createOneShot(ms, VibrationEffect.DEFAULT_AMPLITUDE))
                ms
            }
            noteMotorStartLocked(ActiveMotorOwner.RUMBLE, now, durationMs)
        } catch (e: SecurityException) {
            android.util.Log.w("VirtualGamepadHaptics", "Game rumble rejected", e)
        }
    }
}
