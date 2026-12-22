package com.rc.android.input

import android.content.Context
import android.content.SharedPreferences
import com.rc.android.input.KbmImportErrorCode.*
import java.util.UUID

private const val KEY_RISK_NOTICE_ACK = "risk_notice_acknowledged"

private class Invalid(val code: KbmImportErrorCode) : IllegalArgumentException(code.name)
private fun invalid(code: KbmImportErrorCode = INVALID_SCHEMA): Nothing = throw Invalid(code)

private fun String.clean(limit: Int): String {
    val value = filterNot { it.isISOControl() }.trim().take(limit)
    return if (value.lastOrNull()?.isHighSurrogate() == true) value.dropLast(1) else value
}

private fun newId(candidate: String, reserved: Set<String> = KBM_BUILTIN_IDS): String =
    if (candidate.isNotBlank() && candidate !in reserved) candidate else UUID.randomUUID().toString()

// The Android platform JSON parser is lenient and unavailable to local JVM tests.
private class KbmJson(private val text: String) {
    private var pos = 0

    fun parse(): Any? = value(0).also {
        skipSpace()
        if (pos != text.length) invalid(INVALID_JSON)
    }

    private fun skipSpace() {
        while (pos < text.length && text[pos] in " \n\r\t") pos++
    }

    private fun consume(c: Char): Boolean {
        skipSpace()
        if (text.getOrNull(pos) != c) return false
        pos++
        return true
    }

    private fun string(): String {
        if (!consume('"')) invalid(INVALID_JSON)
        val s = StringBuilder()
        while (pos < text.length) {
            when (val c = text[pos++]) {
                '"' -> {
                    val result = s.toString()
                    if (result.any { it.isSurrogate() } && !Charsets.UTF_8.newEncoder().canEncode(result)) {
                        invalid(INVALID_JSON)
                    }
                    return result
                }
                '\\' -> when (val escape = text.getOrNull(pos++) ?: invalid(INVALID_JSON)) {
                    '"', '\\', '/' -> s.append(escape)
                    'n' -> s.append('\n')
                    'r' -> s.append('\r')
                    't' -> s.append('\t')
                    'b' -> s.append('\b')
                    'f' -> s.append('\u000C')
                    'u' -> {
                        var code = 0
                        repeat(4) {
                            val ch = text.getOrNull(pos++) ?: invalid(INVALID_JSON)
                            if (ch !in "0123456789abcdefABCDEF") invalid(INVALID_JSON)
                            code = code * 16 + ch.digitToInt(16)
                        }
                        s.append(code.toChar())
                    }
                    else -> invalid(INVALID_JSON)
                }
                else -> if (c < ' ') invalid(INVALID_JSON) else s.append(c)
            }
        }
        invalid(INVALID_JSON)
    }

    private fun value(depth: Int): Any? {
        if (depth > 16) invalid(INVALID_JSON)
        if (consume('{')) {
            val fields = mutableMapOf<String, Any?>()
            if (!consume('}')) {
                do {
                    val key = string()
                    if (key in fields || !consume(':')) invalid(INVALID_JSON)
                    fields[key] = value(depth + 1)
                } while (consume(','))
                if (!consume('}')) invalid(INVALID_JSON)
            }
            return fields
        }
        if (consume('[')) {
            val items = mutableListOf<Any?>()
            if (!consume(']')) {
                do {
                    items.add(value(depth + 1))
                } while (consume(','))
                if (!consume(']')) invalid(INVALID_JSON)
            }
            return items
        }
        if (text.getOrNull(pos) == '"') return string()
        val token = scalar.matchAt(text, pos)?.value ?: invalid(INVALID_JSON)
        pos += token.length
        return when (token) {
            "true" -> true
            "false" -> false
            "null" -> null
            else -> {
                if (token.toFloatOrNull()?.isFinite() != true) invalid(INVALID_NUMBER)
                token.toBigDecimalOrNull() ?: invalid(INVALID_NUMBER)
            }
        }
    }

    companion object {
        private val scalar = Regex("true|false|null|NaN|-?Infinity|-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?(?:[eE][+-]?[0-9]+)?")
    }
}

private fun json(value: Any?): String = when (value) {
    null -> "null"
    is String -> buildString {
        append('"')
        for (c in value) when {
            c == '"' || c == '\\' -> append('\\').append(c)
            c < ' ' -> append("\\u").append(c.code.toString(16).padStart(4, '0'))
            else -> append(c)
        }
        append('"')
    }
    is Int -> value.toString()
    is Float -> if (value.isFinite()) value.toString() else invalid(INVALID_NUMBER)
    is List<*> -> value.joinToString(",", "[", "]") { json(it) }
    is Map<*, *> -> value.entries.joinToString(",", "{", "}") { json(it.key) + ":" + json(it.value) }
    else -> error("Unsupported KBM JSON value")
}

private typealias Fields = Map<*, *>
private fun Any?.fields(vararg allowed: String): Fields {
    val map = this as? Fields ?: invalid()
    if (allowed.isNotEmpty() && map.keys.any { it !is String || it !in allowed }) invalid()
    return map
}
private fun Any?.array(): List<*> = this as? List<*> ?: invalid()
private fun Any?.string(): String = this as? String ?: invalid()
private fun Any?.number(): Float = (this as? Number)?.toFloat() ?: invalid()
private fun Any?.integer(): Int {
    val number = this as? java.math.BigDecimal ?: invalid()
    return try {
        number.intValueExact()
    } catch (_: ArithmeticException) {
        invalid()
    }
}

object VirtualKbmCodec {
    private val profileFields = arrayOf(
        "v", "id", "builtin", "name", "cameraMode", "sensitivity", "opacity", "layouts", "blankTapMode",
        "gyroMode", "gyroSensitivity", "hapticLevel",
    )

    private fun checkShareSize(code: String) {
        if (code.length > KBM_MAX_SHARE_BYTES || code.toByteArray(Charsets.UTF_8).size > KBM_MAX_SHARE_BYTES) {
            invalid(TOO_LARGE)
        }
    }

    fun encodeShareCode(profile: KbmProfile): String = json(encodeProfile(profile)).also(::checkShareSize)

    fun decodeShareCode(raw: String, idGenerator: () -> String): KbmImportResult = try {
        checkShareSize(raw)
        val fields = KbmJson(raw).parse().fields(*profileFields)
        val profile = decodeProfile(fields, defaultName = "Imported")
        // Materializing omitted defaults can put an otherwise valid import over the export limit.
        encodeShareCode(profile)
        KbmImportResult.Success(profile.copy(id = newId(idGenerator())))
    } catch (e: Invalid) {
        KbmImportResult.Error(e.code)
    }

    fun encodeCustomProfiles(profiles: List<KbmProfile>): String {
        val ids = mutableSetOf<String>()
        return json(profiles.map {
            require(!it.builtin && it.id.isNotBlank() && it.id !in KBM_BUILTIN_IDS && ids.add(it.id))
            encodeProfile(it) + ("id" to it.id)
        })
    }

    fun decodeCustomProfiles(raw: String): List<KbmProfile> =
        decodeCustomProfiles(raw, recoverIdConflicts = false)

    internal fun decodeCustomProfiles(raw: String, recoverIdConflicts: Boolean): List<KbmProfile> {
        val ids = KBM_BUILTIN_IDS.toMutableSet()
        return KbmJson(raw).parse().array().mapNotNull {
            val profile = try {
                val fields = it.fields(*profileFields)
                val id = fields["id"].string()
                if (id.isBlank()) invalid()
                decodeProfile(fields).copy(id = id)
            } catch (_: Invalid) {
                return@mapNotNull null
            }
            // Only a valid record claims an ID. On preferences recovery, keep the first valid owner.
            if (ids.add(profile.id)) profile else if (recoverIdConflicts) null else invalid()
        }
    }

    private fun encodeProfile(p: KbmProfile) = mapOf(
        "v" to KBM_SCHEMA_VERSION,
        "name" to p.name.clean(KBM_MAX_PROFILE_NAME_LEN),
        "cameraMode" to p.cameraMode.wire,
        "sensitivity" to p.sensitivity,
        "opacity" to p.opacity,
        "blankTapMode" to p.blankTapMode.wire,
        "gyroMode" to p.gyroMode.wire,
        "gyroSensitivity" to p.gyroSensitivity,
        "layouts" to mapOf(
            "landscape" to p.layouts.landscape.map(::encodeControl),
            "portrait" to p.layouts.portrait.map(::encodeControl),
        ),
    )

    private fun encodeControl(c: KbmControl) = buildMap<String, Any?> {
        put("id", c.id)
        put("type", c.type.wire)
        put("x", c.x)
        put("y", c.y)
        put("scale", c.scale)
        put("triggerMode", c.triggerMode.wire)
        put("stickMode", c.stickMode.wire)
        // The picker uses null for a deliberately cleared key, not an empty keyIds array.
        if (c.type == KbmControlType.KEY || c.binding != null) put("binding", c.binding?.let(::encodeBinding))
        if ((c.type == KbmControlType.KEY || c.type == KbmControlType.FIRE_AIM) &&
            (c.triggerMode == KbmTriggerMode.TURBO || c.turboRateHz != KBM_DEFAULT_TURBO_RATE_HZ)
        ) {
            put("turboRateHz", c.turboRateHz.coerceIn(KBM_MIN_TURBO_RATE_HZ, KBM_MAX_TURBO_RATE_HZ))
        }
        if (c.type == KbmControlType.WHEEL) put("sectors", c.normalizedSectors().map {
            mapOf("index" to it.index, "binding" to it.binding?.let(::encodeBinding))
        })
        put("haptic", c.haptic.wire)
    }

    private fun encodeBinding(b: KbmBinding) = buildMap<String, Any> {
        if (b.mouseAction != null) {
            put("mouseAction", b.mouseAction.wire)
            if (b.keyIds.isNotEmpty()) {
                require(b.keyIds.all(KbmKeyCatalog::isModifierId) && b.keyIds.size <= KBM_MAX_COMBO_KEYS - 1)
                put("keyIds", KbmKeyCatalog.normalizeComboKeyIds(b.keyIds, hasMouseAction = true))
            }
        } else {
            put("keyIds", KbmKeyCatalog.normalizeComboKeyIds(b.keyIds, hasMouseAction = false))
        }
        put("label", b.label.clean(KBM_MAX_LABEL_LEN))
    }

    private fun decodeProfile(f: Fields, defaultName: String = ""): KbmProfile {
        if (f["v"].integer() != KBM_SCHEMA_VERSION) invalid(UNSUPPORTED_VERSION)
        val layouts = f["layouts"].fields("landscape", "portrait")
        val blankTapMode = if ("blankTapMode" in f) {
            KbmBlankTapMode.fromWire(f["blankTapMode"].string()) ?: invalid()
        } else KbmBlankTapMode.OFF
        val gyroMode = if ("gyroMode" in f) {
            KbmGyroMode.fromWire(f["gyroMode"].string()) ?: invalid()
        } else KbmGyroMode.OFF
        val gyroSensitivity = if ("gyroSensitivity" in f) {
            f["gyroSensitivity"].number()
        } else KBM_DEFAULT_GYRO_SENSITIVITY
        return KbmProfile(
            id = "",
            name = f["name"].string().clean(KBM_MAX_PROFILE_NAME_LEN).ifBlank { defaultName },
            builtin = false,
            cameraMode = KbmCameraMode.fromWire(f["cameraMode"].string()) ?: invalid(),
            sensitivity = f["sensitivity"].number(),
            opacity = f["opacity"].number(),
            layouts = KbmLayouts(controls(layouts["landscape"]), controls(layouts["portrait"])),
            blankTapMode = blankTapMode,
            gyroMode = gyroMode,
            gyroSensitivity = gyroSensitivity,
        ).clamped()
    }

    private fun controls(raw: Any?): List<KbmControl> {
        val items = raw.array()
        if (items.size > KBM_MAX_CONTROLS) invalid(TOO_MANY_CONTROLS)
        val ids = mutableSetOf<String>()
        return items.map {
            val c = it.fields("id", "type", "x", "y", "scale", "triggerMode", "stickMode", "binding", "sectors", "turboRateHz", "haptic")
            val id = c["id"].string()
            if (id.isBlank() || id.any { ch -> ch.isISOControl() } || !ids.add(id)) invalid()
            val type = KbmControlType.fromWire(c["type"].string()) ?: invalid()
            val binding = c["binding"]?.let(::decodeBinding)
            if (type == KbmControlType.KEY && "binding" !in c) invalid()
            val sectors = if ("sectors" in c) c["sectors"].array() else emptyList<Any>()
            if (type != KbmControlType.WHEEL && sectors.isNotEmpty()) invalid()
            val indices = mutableSetOf<Int>()
            val control = KbmControl(
                id = id, type = type, x = c["x"].number(), y = c["y"].number(),
                scale = if ("scale" in c) c["scale"].number() else 1f,
                binding = binding,
                triggerMode = if ("triggerMode" in c) {
                    KbmTriggerMode.fromWire(c["triggerMode"].string()) ?: invalid()
                } else KbmTriggerMode.HOLD,
                stickMode = if ("stickMode" in c) {
                    KbmStickMode.fromWire(c["stickMode"].string()) ?: invalid()
                } else KbmStickMode.FIXED,
                sectors = sectors.map { slot ->
                    val sector = slot.fields("index", "binding")
                    val index = sector["index"].integer()
                    if (index !in 0..5 || !indices.add(index)) invalid()
                    KbmWheelSector(index, sector["binding"]?.let(::decodeBinding))
                },
                turboRateHz = if ("turboRateHz" in c) c["turboRateHz"].integer() else KBM_DEFAULT_TURBO_RATE_HZ,
                haptic = if ("haptic" in c) {
                    KbmControlHaptic.fromWire(c["haptic"].string()) ?: invalid()
                } else KbmControlHaptic.MEDIUM,
            )
            if (type == KbmControlType.WHEEL) control.copy(sectors = control.normalizedSectors()) else control
        }
    }

    private fun decodeBinding(raw: Any): KbmBinding {
        val b = raw.fields("keyIds", "mouseAction", "label")
        val mouse = b["mouseAction"]?.let { KbmMouseAction.fromWire(it.string()) ?: invalid() }
        val keys = if ("keyIds" in b) {
            val values = b["keyIds"] as? List<*> ?: invalid(INVALID_KEY_BINDING)
            if (mouse != null) {
                if (values.size > KBM_MAX_COMBO_KEYS - 1) invalid(INVALID_KEY_BINDING)
                val parsed = values.map {
                    if (it !is String || !KbmKeyCatalog.isModifierId(it)) invalid(INVALID_KEY_BINDING)
                    it
                }.also { if (it.toSet().size != it.size) invalid(INVALID_KEY_BINDING) }
                KbmKeyCatalog.normalizeComboKeyIds(parsed, hasMouseAction = true)
            } else {
                if (values.size !in 1..KBM_MAX_COMBO_KEYS) invalid(INVALID_KEY_BINDING)
                val parsed = values.map {
                    if (it !is String || !KbmKeyCatalog.isValidKeyId(it)) invalid(INVALID_KEY_BINDING)
                    it
                }.also { if (it.toSet().size != it.size) invalid(INVALID_KEY_BINDING) }
                KbmKeyCatalog.normalizeComboKeyIds(parsed, hasMouseAction = false)
            }
        } else {
            if (mouse == null) invalid(INVALID_KEY_BINDING)
            emptyList()
        }
        val label = if ("label" in b) b["label"].string().clean(KBM_MAX_LABEL_LEN) else ""
        return KbmBinding(keys, mouse, label)
    }
}

object VirtualKbmTemplates {
    fun builtinProfiles(): List<KbmProfile> = listOf(
        defaultProfile(),
        KbmProfile(KBM_BUILTIN_MMO_ID, "MMO", true, KbmCameraMode.PASSTHROUGH,
            layouts = KbmLayouts(mmo(false), mmo(true))),
    )

    fun defaultProfile() = KbmProfile(KBM_BUILTIN_FPS_ID, "FPS", true, KbmCameraMode.FPS_LOOK,
        layouts = KbmLayouts(fps(false), fps(true)))

    fun forkFrom(source: KbmProfile, customSuffix: String, idGenerator: () -> String): KbmProfile {
        val suffix = customSuffix.filterNot { it.isISOControl() }.take(KBM_MAX_PROFILE_NAME_LEN)
        val name = source.name.clean(KBM_MAX_PROFILE_NAME_LEN - suffix.length) + suffix
        return source.copy(id = newId(idGenerator(), KBM_BUILTIN_IDS + source.id),
            name = name.clean(KBM_MAX_PROFILE_NAME_LEN), builtin = false)
    }

    private fun key(id: String, x: Float, y: Float, mode: KbmTriggerMode = KbmTriggerMode.HOLD) =
        KbmControl(id, KbmControlType.KEY, x, y, binding = KbmBinding(id.split('+')), triggerMode = mode)

    private fun wheel(x: Float, y: Float, vararg keys: String) =
        KbmControl("wheel", KbmControlType.WHEEL, x, y, sectors = keys.mapIndexed { i, combo ->
            KbmWheelSector(i, KbmBinding(combo.split('+')))
        })

    private fun fps(portrait: Boolean) = listOf(
        KbmControl("wasd", KbmControlType.STICK, if (portrait) 23f else 15f, 73f,
            haptic = KbmControlHaptic.LIGHT),
        KbmControl("fire", KbmControlType.FIRE_AIM, if (portrait) 78f else 85f, 67f, 1.35f,
            KbmBinding(mouseAction = KbmMouseAction.LMB), haptic = KbmControlHaptic.STRONG),
        KbmControl("aim", KbmControlType.KEY, if (portrait) 87f else 91f, if (portrait) 50f else 39f,
            binding = KbmBinding(mouseAction = KbmMouseAction.RMB), haptic = KbmControlHaptic.MEDIUM),
        key("Space", if (portrait) 81f else 74f, 86f),
        key("Ctrl", if (portrait) 60f else 65f, 86f),
        key("R", if (portrait) 62f else 74f, if (portrait) 52f else 56f),
        key("Shift", 15f, if (portrait) 52f else 41f, KbmTriggerMode.TOGGLE),
        wheel(if (portrait) 24f else 29f, if (portrait) 36f else 47f, "1", "2", "3", "4", "5", "6"),
    )

    private fun mmo(portrait: Boolean) = listOf(
        KbmControl("wasd", KbmControlType.STICK, if (portrait) 23f else 15f, 75f,
            stickMode = KbmStickMode.FREE, haptic = KbmControlHaptic.LIGHT),
        KbmControl("look", KbmControlType.LOOK_ORB, if (portrait) 80f else 88f, 74f,
            haptic = KbmControlHaptic.LIGHT),
        key("1", if (portrait) 54f else 68f, 81f),
        key("2", if (portrait) 51f else 70f, 68f),
        key("3", if (portrait) 59f else 76f, 56f),
        key("4", if (portrait) 77f else 84f, if (portrait) 51f else 45f),
        key("F", if (portrait) 87f else 93f, if (portrait) 40f else 42f),
        key("Space", if (portrait) 79f else 77f, if (portrait) 89f else 84f),
        key("Z", 14f, if (portrait) 52f else 42f, KbmTriggerMode.TOGGLE),
        wheel(if (portrait) 25f else 29f, if (portrait) 36f else 47f, "5", "6", "7", "8", "Q", "E"),
    )
}

/** One store per owner. Builtins persist only their tuning values, never their layouts. */
class VirtualKbmStore private constructor(private val prefs: SharedPreferences?) {
    constructor(context: Context? = null) : this(
        context?.getSharedPreferences("rc_virtual_kbm_profiles", Context.MODE_PRIVATE),
    )

    companion object {
        internal fun forTest(prefs: SharedPreferences): VirtualKbmStore = VirtualKbmStore(prefs)
    }

    private val templates = VirtualKbmTemplates.builtinProfiles().map { p ->
        val mode = prefs?.getString(p.id + ".cameraMode", null)
        val blankTap = prefs?.getString(p.id + ".blankTapMode", null)
        val gyro = prefs?.getString(p.id + ".gyroMode", null)
        p.copy(
            cameraMode = mode?.let(KbmCameraMode::fromWire) ?: p.cameraMode,
            sensitivity = prefs?.getFloat(p.id + ".sensitivity", p.sensitivity) ?: p.sensitivity,
            opacity = prefs?.getFloat(p.id + ".opacity", p.opacity) ?: p.opacity,
            blankTapMode = blankTap?.let(KbmBlankTapMode::fromWire) ?: p.blankTapMode,
            gyroMode = gyro?.let(KbmGyroMode::fromWire) ?: p.gyroMode,
            gyroSensitivity = prefs?.getFloat(p.id + ".gyroSensitivity", p.gyroSensitivity) ?: p.gyroSensitivity,
        ).clamped()
    }.associateBy { it.id }.toMutableMap()
    private val customs = prefs?.getString("custom_v2", null)?.let {
        try {
            VirtualKbmCodec.decodeCustomProfiles(it, recoverIdConflicts = true)
        } catch (_: Invalid) {
            null // Not a parseable array.
        }
    }.orEmpty().toMutableList()
    private var selectedId = prefs?.getString("selected", null)?.takeIf { id ->
        id in templates || customs.any { it.id == id }
    } ?: KBM_DEFAULT_PROFILE_ID
    private var pills = KbmPillPositions(
        landscape = readPillPos("pill.land"),
        portrait = readPillPos("pill.port"),
    )
    var riskNoticeAcknowledged: Boolean = prefs?.getBoolean(KEY_RISK_NOTICE_ACK, false) ?: false
        private set

    fun acknowledgeRiskNotice() {
        riskNoticeAcknowledged = true
        prefs?.edit()?.putBoolean(KEY_RISK_NOTICE_ACK, true)?.apply()
    }

    private data class Deleted(val profile: KbmProfile, val index: Int, val selected: Boolean, val atMs: Long)
    private var deleted: Deleted? = null

    val profiles: List<KbmProfile> get() = templates.values + customs
    val currentProfile: KbmProfile get() = profile(selectedId)

    private fun readPillPos(prefix: String): KbmPillPos? {
        val p = prefs ?: return null
        val xKey = "$prefix.x"
        val yKey = "$prefix.y"
        if (!p.contains(xKey) || !p.contains(yKey)) return null
        val x = p.getFloat(xKey, Float.NaN)
        val y = p.getFloat(yKey, Float.NaN)
        if (!x.isFinite() || !y.isFinite()) return null
        return KbmPillPos(x.coerceIn(0f, 1f), y.coerceIn(0f, 1f))
    }

    fun pillPositions(): KbmPillPositions = pills

    fun savePillPos(isPortrait: Boolean, pos: KbmPillPos): KbmPillPositions {
        val clamped = KbmPillPos(
            x = (if (pos.x.isFinite()) pos.x else 0.5f).coerceIn(0f, 1f),
            y = (if (pos.y.isFinite()) pos.y else 0.5f).coerceIn(0f, 1f),
        )
        pills = pills.withOrientation(isPortrait, clamped)
        val prefix = if (isPortrait) "pill.port" else "pill.land"
        prefs?.edit()?.putFloat("$prefix.x", clamped.x)?.putFloat("$prefix.y", clamped.y)?.apply()
        return pills
    }

    private fun profile(id: String) = templates[id] ?: customs.first { it.id == id }

    private fun save() {
        prefs?.edit()?.putString("custom_v2", VirtualKbmCodec.encodeCustomProfiles(customs))
            ?.putString("selected", selectedId)?.apply()
    }

    fun select(id: String): KbmProfile {
        val p = profile(id)
        selectedId = id
        prefs?.edit()?.putString("selected", id)?.apply()
        return p
    }

    private fun put(p: KbmProfile, select: Boolean): KbmProfile {
        val index = customs.indexOfFirst { it.id == p.id }
        if (index < 0) customs.add(p) else customs[index] = p
        if (select) selectedId = p.id
        save()
        return p
    }

    fun create(name: String): KbmProfile = put(KbmProfile(UUID.randomUUID().toString(),
        name.clean(KBM_MAX_PROFILE_NAME_LEN), false, KbmCameraMode.PASSTHROUGH), select = true)

    fun duplicate(id: String, customSuffix: String): KbmProfile = put(
        VirtualKbmTemplates.forkFrom(profile(id), customSuffix) { UUID.randomUUID().toString() },
        select = true,
    )

    fun importShareCode(raw: String): KbmImportResult {
        val result = VirtualKbmCodec.decodeShareCode(raw) { UUID.randomUUID().toString() }
        if (result is KbmImportResult.Success) put(result.profile, select = true)
        return result
    }

    fun rename(id: String, name: String): KbmProfile {
        require(id !in templates)
        return put(profile(id).copy(name = name.clean(KBM_MAX_PROFILE_NAME_LEN)), select = false)
    }

    fun updateLayout(
        id: String, isPortrait: Boolean, controls: List<KbmControl>, customSuffix: String,
    ): KbmProfile {
        require(controls.size <= KBM_MAX_CONTROLS)
        val source = profile(id)
        val target = if (source.builtin) {
            VirtualKbmTemplates.forkFrom(source, customSuffix) { UUID.randomUUID().toString() }
        } else source
        return put(target.copy(layouts = target.layouts.withOrientation(isPortrait, controls)).clamped(),
            select = true)
    }

    fun updateSettings(
        id: String,
        cameraMode: KbmCameraMode,
        sensitivity: Float,
        opacity: Float,
        blankTapMode: KbmBlankTapMode? = null,
        gyroMode: KbmGyroMode? = null,
        gyroSensitivity: Float? = null,
    ): KbmProfile {
        val current = profile(id)
        val p = current.copy(
            cameraMode = cameraMode,
            sensitivity = sensitivity,
            opacity = opacity,
            blankTapMode = blankTapMode ?: current.blankTapMode,
            gyroMode = gyroMode ?: current.gyroMode,
            gyroSensitivity = gyroSensitivity ?: current.gyroSensitivity,
        ).clamped()
        if (!p.builtin) return put(p, select = false)
        templates[id] = p
        prefs?.edit()?.putString("$id.cameraMode", p.cameraMode.wire)
            ?.putFloat("$id.sensitivity", p.sensitivity)
            ?.putFloat("$id.opacity", p.opacity)
            ?.putString("$id.blankTapMode", p.blankTapMode.wire)
            ?.putString("$id.gyroMode", p.gyroMode.wire)
            ?.putFloat("$id.gyroSensitivity", p.gyroSensitivity)
            ?.apply()
        return p
    }

    fun updateBlankTapMode(mode: KbmBlankTapMode): KbmProfile {
        val cur = currentProfile
        return updateSettings(cur.id, cur.cameraMode, cur.sensitivity, cur.opacity, mode)
    }

    fun updateGyro(mode: KbmGyroMode, sensitivity: Float): KbmProfile {
        val cur = currentProfile
        return updateSettings(cur.id, cur.cameraMode, cur.sensitivity, cur.opacity, cur.blankTapMode, mode, sensitivity)
    }

    fun delete(id: String, nowMs: Long = System.nanoTime() / 1_000_000): Boolean {
        val index = customs.indexOfFirst { it.id == id }
        if (index < 0) return false
        deleted = Deleted(customs.removeAt(index), index, selectedId == id, nowMs)
        if (selectedId == id) selectedId = KBM_DEFAULT_PROFILE_ID
        save()
        return true
    }

    fun undoDelete(nowMs: Long = System.nanoTime() / 1_000_000): Boolean {
        val last = deleted ?: return false
        deleted = null
        if (nowMs - last.atMs !in 0L until 3000L) return false
        customs.add(last.index.coerceIn(0, customs.size), last.profile)
        if (last.selected && selectedId == KBM_DEFAULT_PROFILE_ID) selectedId = last.profile.id
        save()
        return true
    }
}
