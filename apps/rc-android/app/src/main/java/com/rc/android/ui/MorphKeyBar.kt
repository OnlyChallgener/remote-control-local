package com.rc.android.ui

import android.content.Context
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.KeyboardArrowLeft
import androidx.compose.material.icons.rounded.Bolt
import androidx.compose.material.icons.rounded.Keyboard
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.movableContentOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

private val REPEAT_MORPH_KEY_IDS = setOf("bksp", "del", "left", "up", "down", "right", "space")

private val MorphPillTextStyle = TextStyle(
    platformStyle = PlatformTextStyle(includeFontPadding = false),
    lineHeightStyle = LineHeightStyle(
        alignment = LineHeightStyle.Alignment.Center,
        trim = LineHeightStyle.Trim.Both,
    ),
)

/**
 * WeChat / iOS SF Symbols style hollow outlined Backspace icon:
 * pointed left triangle + rounded right rectangle, with a small airy `×` centered inside.
 */
@Composable
private fun MorphBackspaceIcon(
    tint: Color,
    modifier: Modifier = Modifier,
) {
    Spacer(modifier.drawWithCache {
        val w = size.width
        val h = size.height
        val strokePx = (h * 0.115f).coerceIn(1.2.dp.toPx(), 1.7.dp.toPx())
        val r = h * 0.16f
        val leftTipX = w * 0.08f
        val shoulderX = w * 0.34f
        val rightX = w * 0.92f
        val topY = h * 0.12f
        val botY = h * 0.88f
        val midY = h * 0.50f

        val outline = Path().apply {
            moveTo(leftTipX, midY)
            lineTo(shoulderX, topY)
            lineTo(rightX - r, topY)
            quadraticTo(rightX, topY, rightX, topY + r)
            lineTo(rightX, botY - r)
            quadraticTo(rightX, botY, rightX - r, botY)
            lineTo(shoulderX, botY)
            close()
        }
        val stroke = Stroke(width = strokePx, cap = StrokeCap.Round, join = StrokeJoin.Round)

        // Small airy `×` centered inside the rectangular body (never touching outer stroke)
        val cx = (shoulderX + rightX) * 0.50f
        val arm = h * 0.17f
        onDrawBehind {
            drawPath(path = outline, color = tint, style = stroke)
            drawLine(
                color = tint,
                start = Offset(cx - arm, midY - arm),
                end = Offset(cx + arm, midY + arm),
                strokeWidth = strokePx,
                cap = StrokeCap.Round,
            )
            drawLine(
                color = tint,
                start = Offset(cx + arm, midY - arm),
                end = Offset(cx - arm, midY + arm),
                strokeWidth = strokePx,
                cap = StrokeCap.Round,
            )
        }
    })
}

/**
 * P3 Morphing Capsule Keyboard — strict 1:1 port of the latest `docs/redesign/android-p3-morph.html`:
 *
 * - Main 5-button capsule hides and morphs in-place into [MorphKeyboardBar] (never auto-pops IME).
 * - Dual strictly-isolated IME modes ([MorphImeMode.Direct] via `Aa` button straight to PC,
 *   [MorphImeMode.Draft] via WeChat-style multiline draft box with auto-expanding height & Send).
 * - 43 built-in shortcut keys (default 6: 复制 / 粘贴 / 撤销 / ⌫ 删除 / Delete / ↵ 回车).
 * - Drag-and-drop shortcut customizer lives directly inside the `…` Control Center ([MorphShortcutCustomizerContent]).
 */
internal enum class MorphImeMode { None, Direct, Draft }

internal data class MorphShortcutDef(
    val id: String,
    val labelZh: String,
    val labelEn: String,
    val modifierScan: Int? = null,
    val mods: List<Int> = emptyList(),
    val scan: Int = 0,
    val danger: Boolean = false,
    val isCustom: Boolean = false,
)

internal val ALL_MORPH_KEYS: List<MorphShortcutDef> = listOf(
    // 常用编辑 & 切换
    MorphShortcutDef("copy", "复制", "Copy", mods = listOf(Scan.CTRL), scan = 0x2E),
    MorphShortcutDef("paste", "粘贴", "Paste", mods = listOf(Scan.CTRL), scan = 0x2F),
    MorphShortcutDef("undo", "撤销", "Undo", mods = listOf(Scan.CTRL), scan = 0x2C),
    MorphShortcutDef("all", "全选", "All", mods = listOf(Scan.CTRL), scan = 0x1E),
    MorphShortcutDef("esc", "Esc", "Esc", scan = Scan.ESC),
    MorphShortcutDef("wintab", "Alt+Tab", "Alt+Tab", mods = listOf(Scan.ALT), scan = Scan.TAB),
    MorphShortcutDef("tab", "Tab", "Tab", scan = Scan.TAB),
    MorphShortcutDef("ctrl", "Ctrl", "Ctrl", modifierScan = Scan.CTRL),
    // 编辑 & 删除
    MorphShortcutDef("bksp", "退格", "Bksp", scan = Scan.BACKSPACE),
    MorphShortcutDef("del", "DEL", "DEL", scan = Scan.DELETE),
    MorphShortcutDef("enter", "回车", "Enter", scan = Scan.ENTER),
    MorphShortcutDef("space", "空格", "Space", scan = Scan.SPACE),
    MorphShortcutDef("cut", "剪切", "Cut", mods = listOf(Scan.CTRL), scan = 0x2D),
    MorphShortcutDef("redo", "重做", "Redo", mods = listOf(Scan.CTRL), scan = 0x15),
    MorphShortcutDef("redo_shift", "重做", "Ctrl+⇧+Z", mods = listOf(Scan.CTRL, Scan.SHIFT), scan = 0x2C),
    MorphShortcutDef("save", "保存", "Save", mods = listOf(Scan.CTRL), scan = 0x1F),
    MorphShortcutDef("find", "查找", "Find", mods = listOf(Scan.CTRL), scan = 0x21),
    MorphShortcutDef("replace", "替换", "Replace", mods = listOf(Scan.CTRL), scan = 0x23),
    // 方向 & 翻页导航
    MorphShortcutDef("left", "←", "←", scan = Scan.LEFT),
    MorphShortcutDef("up", "↑", "↑", scan = Scan.UP),
    MorphShortcutDef("down", "↓", "↓", scan = Scan.DOWN),
    MorphShortcutDef("right", "→", "→", scan = Scan.RIGHT),
    MorphShortcutDef("home", "Home", "Home", scan = Scan.HOME),
    MorphShortcutDef("end", "End", "End", scan = Scan.END),
    MorphShortcutDef("pgup", "PgUp", "PgUp", scan = 0xE049),
    MorphShortcutDef("pgdn", "PgDn", "PgDn", scan = 0xE051),
    // 粘滞修饰键
    MorphShortcutDef("shift", "Shift", "Shift", modifierScan = Scan.SHIFT),
    MorphShortcutDef("alt", "Alt", "Alt", modifierScan = Scan.ALT),
    MorphShortcutDef("win", "Win", "Win", modifierScan = Scan.WIN),
    // Windows & 系统快捷键
    MorphShortcutDef("desk", "Win+D", "Win+D", mods = listOf(Scan.WIN), scan = 0x20),
    MorphShortcutDef("win_m", "Win+M", "Win+M", mods = listOf(Scan.WIN), scan = 0x32),
    MorphShortcutDef("explorer", "Win+E", "Win+E", mods = listOf(Scan.WIN), scan = 0x12),
    MorphShortcutDef("win_v", "Win+V", "Win+V", mods = listOf(Scan.WIN), scan = 0x2F),
    MorphShortcutDef("win_r", "Win+R", "Win+R", mods = listOf(Scan.WIN), scan = 0x13),
    MorphShortcutDef("win_i", "Win+I", "Win+I", mods = listOf(Scan.WIN), scan = 0x17),
    MorphShortcutDef("win_x", "Win+X", "Win+X", mods = listOf(Scan.WIN), scan = 0x2D),
    MorphShortcutDef("win_space", "切换输入法", "Win+Space", mods = listOf(Scan.WIN), scan = Scan.SPACE),
    MorphShortcutDef("taskview", "Win+Tab", "Win+Tab", mods = listOf(Scan.WIN), scan = Scan.TAB),
    MorphShortcutDef("win_left", "Win+←", "Win+←", mods = listOf(Scan.WIN), scan = Scan.LEFT),
    MorphShortcutDef("win_right", "Win+→", "Win+→", mods = listOf(Scan.WIN), scan = Scan.RIGHT),
    MorphShortcutDef("win_up", "Win+↑", "Win+↑", mods = listOf(Scan.WIN), scan = Scan.UP),
    MorphShortcutDef("minwin", "Win+↓", "Win+↓", mods = listOf(Scan.WIN), scan = Scan.DOWN),
    MorphShortcutDef("shot", "Win+Shift+S", "Win+Shift+S", mods = listOf(Scan.WIN, Scan.SHIFT), scan = 0x1F),
    MorphShortcutDef("lock", "Win+L", "Win+L", mods = listOf(Scan.WIN), scan = 0x26),
    MorphShortcutDef("prtsc", "PrtSc", "PrtSc", scan = 0xE037),
    // 浏览器 / 功能键 / 系统
    MorphShortcutDef("ctrl_tab", "Ctrl+Tab", "Ctrl+Tab", mods = listOf(Scan.CTRL), scan = Scan.TAB),
    MorphShortcutDef("newtab", "Ctrl+T", "Ctrl+T", mods = listOf(Scan.CTRL), scan = 0x14),
    MorphShortcutDef("clstab", "Ctrl+W", "Ctrl+W", mods = listOf(Scan.CTRL), scan = 0x11),
    MorphShortcutDef("reopen_tab", "Ctrl+Shift+T", "Ctrl+Shift+T", mods = listOf(Scan.CTRL, Scan.SHIFT), scan = 0x14),
    MorphShortcutDef("refresh", "F5", "F5", scan = Scan.f(5)),
    MorphShortcutDef("rename", "F2", "F2", scan = Scan.f(2)),
    MorphShortcutDef("f11", "F11", "F11", scan = Scan.f(11)),
    MorphShortcutDef("f12", "F12", "F12", scan = Scan.f(12)),
    MorphShortcutDef("task", "Ctrl+Shift+Esc", "Ctrl+Shift+Esc", mods = listOf(Scan.CTRL, Scan.SHIFT), scan = Scan.ESC),
    MorphShortcutDef("close", "Alt+F4", "Alt+F4", mods = listOf(Scan.ALT), scan = Scan.f(4), danger = true),
    MorphShortcutDef("cad", "Ctrl+Alt+Del", "Ctrl+Alt+Del", mods = listOf(Scan.CTRL, Scan.ALT), scan = Scan.DELETE, danger = true),
)

internal val DEFAULT_MORPH_KEY_IDS: List<String> = listOf("copy", "paste", "enter", "bksp", "all", "del", "undo")
internal const val MIN_MORPH_WIDTH_PCT = 50
internal const val MAX_MORPH_WIDTH_PCT = 100
internal const val DEFAULT_MORPH_WIDTH_PCT = 80

internal data class CustomKeyChoice(val label: String, val scan: Int)

internal val CUSTOM_KEY_CHOICES: List<CustomKeyChoice> = buildList {
    for (ch in 'A'..'Z') {
        add(CustomKeyChoice(ch.toString(), charToScan(ch)))
    }
    for (ch in '0'..'9') {
        add(CustomKeyChoice(ch.toString(), charToScan(ch)))
    }
    for (n in 1..12) {
        add(CustomKeyChoice("F$n", Scan.f(n)))
    }
    add(CustomKeyChoice("Tab", Scan.TAB))
    add(CustomKeyChoice("Enter", Scan.ENTER))
    add(CustomKeyChoice("Space", Scan.SPACE))
    add(CustomKeyChoice("Esc", Scan.ESC))
    add(CustomKeyChoice("Bksp", Scan.BACKSPACE))
    add(CustomKeyChoice("DEL", Scan.DELETE))
    add(CustomKeyChoice("←", Scan.LEFT))
    add(CustomKeyChoice("↑", Scan.UP))
    add(CustomKeyChoice("↓", Scan.DOWN))
    add(CustomKeyChoice("→", Scan.RIGHT))
    add(CustomKeyChoice("Home", Scan.HOME))
    add(CustomKeyChoice("End", Scan.END))
    add(CustomKeyChoice("PgUp", Scan.PGUP))
    add(CustomKeyChoice("PgDn", Scan.PGDN))
    add(CustomKeyChoice("PrtSc", 0xE037))
    add(CustomKeyChoice("Ins", 0xE052))
    for (ch in ",./;'[]\\`-=") {
        add(CustomKeyChoice(ch.toString(), charToScan(ch)))
    }
}

internal object MorphKeyStore {
    private const val PREFS = "rc_fullscreen_capsule"
    private const val KEY_ORDER = "p3m_sc_order_v4"
    private const val KEY_WIDTH_PCT = "p3m_wide_width_pct_v2"
    private const val KEY_CUSTOM = "p3m_custom_keys_v1"

    fun loadCustomKeys(context: Context): List<MorphShortcutDef> {
        val raw = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY_CUSTOM, null)
            ?: return emptyList()
        return runCatching {
            val arr = org.json.JSONArray(raw)
            buildList {
                for (i in 0 until arr.length()) {
                    val o = arr.optJSONObject(i) ?: continue
                    val id = o.optString("id").takeIf { it.startsWith("custom_") } ?: continue
                    val label = o.optString("label").trim().takeIf { it.isNotEmpty() } ?: continue
                    val scan = o.optInt("scan", 0)
                    if (scan == 0) continue
                    val modsArr = o.optJSONArray("mods")
                    val mods = buildList {
                        if (modsArr != null) {
                            for (j in 0 until modsArr.length()) {
                                val m = modsArr.optInt(j, 0)
                                if (m != 0) add(m)
                            }
                        }
                    }
                    add(
                        MorphShortcutDef(
                            id = id,
                            labelZh = label,
                            labelEn = label,
                            mods = mods,
                            scan = scan,
                            isCustom = true,
                        ),
                    )
                }
            }
        }.getOrDefault(emptyList())
    }

    fun saveCustomKeys(context: Context, keys: List<MorphShortcutDef>) {
        val arr = org.json.JSONArray()
        keys.forEach { k ->
            val obj = org.json.JSONObject()
            obj.put("id", k.id)
            obj.put("label", k.labelEn)
            obj.put("scan", k.scan)
            val modsArr = org.json.JSONArray()
            k.mods.forEach { modsArr.put(it) }
            obj.put("mods", modsArr)
            arr.put(obj)
        }
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_CUSTOM, arr.toString())
            .apply()
    }

    fun loadOrder(context: Context, customKeys: List<MorphShortcutDef> = emptyList()): List<String> {
        val raw = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY_ORDER, null)
            ?: return DEFAULT_MORPH_KEY_IDS
        val valid = (ALL_MORPH_KEYS + customKeys).map { it.id }.toSet()
        val parsed = raw.split(',').map { it.trim() }.filter { it in valid }.distinct()
        return parsed.ifEmpty { DEFAULT_MORPH_KEY_IDS }
    }

    fun saveOrder(context: Context, order: List<String>) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_ORDER, order.joinToString(","))
            .apply()
    }

    fun loadWidthPct(context: Context): Int =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getInt(KEY_WIDTH_PCT, DEFAULT_MORPH_WIDTH_PCT)
            .coerceIn(MIN_MORPH_WIDTH_PCT, MAX_MORPH_WIDTH_PCT)

    fun saveWidthPct(context: Context, pct: Int) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putInt(KEY_WIDTH_PCT, pct.coerceIn(MIN_MORPH_WIDTH_PCT, MAX_MORPH_WIDTH_PCT))
            .apply()
    }

    fun clearWidthPct(context: Context) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .remove(KEY_WIDTH_PCT)
            .apply()
    }

    fun loadPos(context: Context, landscape: Boolean): Offset? =
        CapsuleLayoutStore.loadPanelPos(context, "p3m_bar", landscape)

    fun savePos(context: Context, landscape: Boolean, pos: Offset) =
        CapsuleLayoutStore.savePanelPos(context, "p3m_bar", landscape, pos)

    fun clearPos(context: Context, landscape: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .remove("p3m_bar_${if (landscape) "land" else "port"}_v1")
            .apply()
    }
}

@Composable
internal fun MorphKeyboardBar(
    isWide: Boolean,
    isPhoneLandscape: Boolean,
    isEn: Boolean,
    draftText: String,
    onDraftTextChange: (String) -> Unit,
    imeMode: MorphImeMode,
    pcKeyboardOpen: Boolean,
    dragging: Boolean,
    shortcutOrder: List<String>,
    customKeys: List<MorphShortcutDef> = emptyList(),
    modStates: Map<Int, KeyBarModState>,
    onDraftEditTextReady: (MorphDraftEditText?) -> Unit,
    onBackToCapsule: () -> Unit,
    onBackToShortcuts: () -> Unit,
    onFocusDraftInput: () -> Unit,
    onDraftFocusChanged: (Boolean) -> Unit,
    onToggleDirectIme: () -> Unit,
    onSendDraft: (text: String, withEnter: Boolean) -> Unit,
    onClearDraft: () -> Unit,
    onEmptyBackspace: () -> Unit,
    onHitShortcut: (MorphShortcutDef) -> Unit,
    onTogglePcKeyboard: () -> Unit,
    onModifierDown: ((Int) -> Long)? = null,
    onModifierUp: ((Int, Boolean, Long) -> Unit)? = null,
    onGrabBoundsChanged: (Rect) -> Unit = {},
    onDraftBoxBoundsChanged: (Rect) -> Unit = {},
    onKeysStripBoundsChanged: (Rect) -> Unit = {},
    maxWidthDp: Dp? = null,
    modifier: Modifier = Modifier,
    macHost: Boolean = false,
) {
    val hasDraft = draftText.isNotEmpty()
    // Wide-screen in-place horizontal takeover: when wide & focused on Draft Box, collapse shortcuts
    // into a single [⚡] icon, temporarily hide [全键盘], and let the SAME native EditText span full width.
    val wideTakeover = isWide && imeMode == MorphImeMode.Draft
    val wideIdle = isWide && !wideTakeover
    val barShape = RoundedCornerShape(
        when {
            wideIdle -> 999.dp
            wideTakeover -> if (isPhoneLandscape) 18.dp else 22.dp
            else -> 20.dp
        },
    )
    val keyMap = remember(customKeys, macHost) {
        ((if (macHost) MAC_MORPH_KEYS else ALL_MORPH_KEYS) + customKeys).associateBy { it.id }
    }
    val repeatScope = rememberCoroutineScope()
    val density = androidx.compose.ui.platform.LocalDensity.current
    val repeatCancelPx = with(density) { 8.dp.toPx() }
    val latestOnHitShortcut by rememberUpdatedState(onHitShortcut)
    val latestOnModifierDown by rememberUpdatedState(onModifierDown)
    val latestOnModifierUp by rememberUpdatedState(onModifierUp)
    val latestModStates by rememberUpdatedState(modStates)
    val hapticContext = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val slim = isPhoneLandscape
    val pillH = if (slim) 26.dp else 32.dp
    val touchH = if (slim) 36.dp else pillH

    Box(
        modifier = modifier
            .then(
                if (maxWidthDp != null) {
                    Modifier.widthIn(max = maxWidthDp).fillMaxWidth()
                } else if (slim) {
                    Modifier.widthIn(max = 560.dp).fillMaxWidth()
                } else if (isWide) {
                    Modifier.widthIn(max = 700.dp).fillMaxWidth()
                } else {
                    Modifier.fillMaxWidth()
                },
            )
            .shadow(if (dragging) 16.dp else 10.dp, barShape)
            .clip(barShape)
            .background(Color(0xEB14151A))
            .border(
                width = if (dragging) 1.25.dp else 0.75.dp,
                color = if (dragging) Color(0x75FFFFFF) else Color(0x38FFFFFF),
                shape = barShape,
            ),
    ) {
        val leftBtn: @Composable () -> Unit = {
            Box(
                modifier = Modifier
                    .size(pillH)
                    .clip(CircleShape)
                    .background(Color(0x1FFFFFFF))
                    .semantics {
                        contentDescription = if (wideTakeover) {
                            if (isEn) "Back to shortcuts" else "切回快捷键栏"
                        } else {
                            if (isEn) "Back to capsule" else "变回主胶囊"
                        }
                    }
                    .liquidPress(
                        pressedScale = 0.90f,
                        onClick = if (wideTakeover) onBackToShortcuts else onBackToCapsule,
                    ),
                contentAlignment = Alignment.Center,
            ) {
                if (wideTakeover) {
                    Icon(
                        imageVector = Icons.Rounded.Bolt,
                        contentDescription = null,
                        tint = Color.White,
                        modifier = Modifier.size(if (slim) 14.dp else 16.5.dp),
                    )
                } else {
                    Icon(
                        imageVector = Icons.AutoMirrored.Rounded.KeyboardArrowLeft,
                        contentDescription = null,
                        tint = Color.White,
                        modifier = Modifier.size(if (slim) 17.dp else 20.dp),
                    )
                }
            }
        }

        val shortcutStrip: @Composable (Modifier) -> Unit = { stripMod ->
            Row(
                modifier = stripMod
                    .height(touchH)
                    .alpha(if (hasDraft) 0.62f else 1f)
                    .onGloballyPositioned { coords ->
                        if (coords.isAttached) onKeysStripBoundsChanged(coords.boundsInRoot())
                    }
                    .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
                    .drawWithCache {
                        val fade = Brush.horizontalGradient(
                            0f to Color.Black,
                            0.88f to Color.Black,
                            1f to Color.Transparent,
                        )
                        onDrawWithContent {
                            drawContent()
                            drawRect(brush = fade, blendMode = BlendMode.DstIn)
                        }
                    }
                    .horizontalScroll(rememberScrollState())
                    .padding(end = if (slim) 8.dp else 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(if (slim) 4.dp else 5.dp),
            ) {
                shortcutOrder.forEach { id ->
                    val def = keyMap[id] ?: return@forEach
                    val isRepeatKey = id in REPEAT_MORPH_KEY_IDS || id in MAC_REPEAT_MORPH_KEY_IDS
                    var holding by remember(id) { mutableStateOf(false) }
                    val modSt = def.modifierScan?.let { modStates[it] ?: KeyBarModState.Off } ?: KeyBarModState.Off
                    val bg = when {
                        holding -> Color(0x52FFFFFF)
                        modSt == KeyBarModState.Locked -> Color(0xFFF5F5F7)
                        modSt == KeyBarModState.Armed -> Color(0x47FFFFFF)
                        def.danger -> Color(0x29FF453A)
                        else -> Color(0x1AFFFFFF)
                    }
                    val borderCol = when {
                        modSt == KeyBarModState.Locked -> Color.White
                        modSt == KeyBarModState.Armed -> Color(0x8CFFFFFF)
                        def.danger -> Color(0x57FF453A)
                        else -> Color(0x21FFFFFF)
                    }
                    val fg = when {
                        modSt == KeyBarModState.Locked -> Color(0xFF141519)
                        def.danger -> Color(0xFFFF6961)
                        else -> Color.White
                    }
                    val keyScale by animateFloatAsState(
                        targetValue = if (holding) 0.93f else 1f,
                        animationSpec = spring(dampingRatio = 0.75f, stiffness = 550f),
                        label = "morphKeyScale_$id",
                    )
                    val chipMinW = when (id) {
                        "enter", MAC_RETURN_ID -> if (slim) 44.dp else 54.dp
                        "bksp", "del", MAC_DELETE_ID, MAC_FWD_DELETE_ID -> if (slim) 36.dp else 44.dp
                        else -> if (slim) 30.dp else 36.dp
                    }
                    Box(
                        modifier = Modifier
                            .height(touchH)
                            .widthIn(min = if (slim) 36.dp else chipMinW)
                            .then(
                                when {
                                    def.modifierScan != null &&
                                        onModifierDown != null &&
                                        onModifierUp != null -> {
                                        val modScan = def.modifierScan
                                        Modifier.pointerInput(id) {
                                            awaitEachGesture {
                                                val down = awaitFirstDown(requireUnconsumed = true)
                                                val pid = down.id
                                                val downPos = down.position
                                                var canceled = false
                                                playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                                                val gesture = latestOnModifierDown?.invoke(modScan) ?: return@awaitEachGesture
                                                holding = true
                                                try {
                                                    while (true) {
                                                        val ev = awaitPointerEvent()
                                                        val ch = ev.changes.firstOrNull { it.id == pid }
                                                        if (ch == null) {
                                                            canceled = true
                                                            break
                                                        }
                                                        if ((ch.position - downPos).getDistance() > repeatCancelPx) {
                                                            canceled = true
                                                            break
                                                        }
                                                        if (!ch.pressed) {
                                                            ch.consume()
                                                            break
                                                        }
                                                    }
                                                } finally {
                                                    holding = false
                                                    val wasLocked =
                                                        (latestModStates[modScan] ?: KeyBarModState.Off) == KeyBarModState.Locked
                                                    latestOnModifierUp?.invoke(modScan, canceled, gesture)
                                                    val nowLocked =
                                                        (latestModStates[modScan] ?: KeyBarModState.Off) == KeyBarModState.Locked
                                                    if (!wasLocked && nowLocked) {
                                                        playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    isRepeatKey -> {
                                        Modifier.pointerInput(id) {
                                            awaitEachGesture {
                                                val down = awaitFirstDown(requireUnconsumed = true)
                                                val pid = down.id
                                                val downPos = down.position
                                                var canceled = false
                                                var repeated = false
                                                val job = repeatScope.launch {
                                                    delay(KEY_REPEAT_INITIAL_DELAY_MS)
                                                    if (canceled) return@launch
                                                    repeated = true
                                                    holding = true
                                                    playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                                                    var step = 0
                                                    while (!canceled) {
                                                        latestOnHitShortcut(def)
                                                        delay(keyRepeatIntervalMs(step))
                                                        step++
                                                    }
                                                }
                                                try {
                                                    while (true) {
                                                        val ev = awaitPointerEvent()
                                                        val ch = ev.changes.firstOrNull { it.id == pid } ?: break
                                                        if (!repeated && (ch.position - downPos).getDistance() > repeatCancelPx) {
                                                            canceled = true
                                                            job.cancel()
                                                            break
                                                        }
                                                        if (!ch.pressed) {
                                                            if (!canceled && !repeated) {
                                                                ch.consume()
                                                                playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                                                                latestOnHitShortcut(def)
                                                            }
                                                            break
                                                        }
                                                    }
                                                } finally {
                                                    canceled = true
                                                    job.cancel()
                                                    holding = false
                                                }
                                            }
                                        }
                                    }
                                    else -> {
                                        Modifier.liquidPress(pressedScale = 0.93f, haptic = false) {
                                            playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                                            onHitShortcut(def)
                                        }
                                    }
                                },
                            ),
                        contentAlignment = Alignment.Center,
                    ) {
                        Box(
                            modifier = Modifier
                                .graphicsLayer { scaleX = keyScale; scaleY = keyScale }
                                .height(pillH)
                                .widthIn(min = chipMinW)
                                .clip(RoundedCornerShape(999.dp))
                                .background(bg)
                                .border(0.5.dp, borderCol, RoundedCornerShape(999.dp))
                                .padding(horizontal = if (slim) 7.dp else 9.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            if (def.id == "bksp" || def.id == MAC_DELETE_ID) {
                                MorphBackspaceIcon(
                                    tint = fg,
                                    modifier = Modifier.size(
                                        width = if (slim) 17.dp else 19.dp,
                                        height = if (slim) 12.dp else 13.5.dp,
                                    ),
                                )
                            } else {
                                Text(
                                    text = def.labelEn,
                                    color = fg,
                                    fontSize = if (slim) 11.sp else 12.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    style = MorphPillTextStyle,
                                    maxLines = 1,
                                    softWrap = false,
                                )
                            }
                        }
                    }
                }
            }
        }

        val latestDraftText by rememberUpdatedState(draftText)
        val latestImeMode by rememberUpdatedState(imeMode)
        val latestWideIdle by rememberUpdatedState(wideIdle)
        val latestWideTakeover by rememberUpdatedState(wideTakeover)
        val latestIsPhoneLandscape by rememberUpdatedState(isPhoneLandscape)
        val latestIsEn by rememberUpdatedState(isEn)
        val latestOnDraftTextChange by rememberUpdatedState(onDraftTextChange)
        val latestOnDraftEditTextReady by rememberUpdatedState(onDraftEditTextReady)
        val latestOnBackToCapsule by rememberUpdatedState(onBackToCapsule)
        val latestOnFocusDraftInput by rememberUpdatedState(onFocusDraftInput)
        val latestOnDraftFocusChanged by rememberUpdatedState(onDraftFocusChanged)
        val latestOnSendDraft by rememberUpdatedState(onSendDraft)
        val latestOnClearDraft by rememberUpdatedState(onClearDraft)
        val latestOnEmptyBackspace by rememberUpdatedState(onEmptyBackspace)
        val latestOnDraftBoxBoundsChanged by rememberUpdatedState(onDraftBoxBoundsChanged)

        val draftInputBox: @Composable (Modifier) -> Unit = { boxMod ->
            val curClean = latestDraftText
            val curHasDraft = curClean.isNotEmpty()
            val curWideIdle = latestWideIdle
            val curWideTakeover = latestWideTakeover
            val curPhoneLand = latestIsPhoneLandscape
            val curEn = latestIsEn
            val draftFocused = latestImeMode == MorphImeMode.Draft
            val inputShape = RoundedCornerShape(
                when {
                    curWideIdle -> 999.dp
                    curWideTakeover -> 18.dp
                    else -> 16.dp
                },
            )
            val draftMaxLines = when {
                curWideIdle -> 1
                curPhoneLand -> 3
                else -> 4
            }
            val draftMaxH = when {
                curWideIdle -> if (curPhoneLand) 20.dp else 24.dp
                curPhoneLand -> 54.dp
                else -> 92.dp
            }
            val inputBg = when {
                curWideIdle && curHasDraft -> Color(0x26FFFFFF)
                draftFocused -> Color(0x21FFFFFF)
                else -> Color(0x17FFFFFF)
            }
            val inputBorder = when {
                curWideIdle && curHasDraft -> Color(0x52FFFFFF)
                draftFocused -> Color(0x5CFFFFFF)
                else -> Color(0x24FFFFFF)
            }
            val boxH = 32.dp
            var draftLineCount by remember { mutableStateOf(1) }
            val isMultiLineDraft = !curWideIdle && curClean.isNotEmpty() && draftLineCount > 1
            Row(
                modifier = boxMod
                    .onGloballyPositioned { coords ->
                        if (coords.isAttached) latestOnDraftBoxBoundsChanged(coords.boundsInRoot())
                    }
                    .then(
                        if (curWideIdle) Modifier.height(boxH) else Modifier.heightIn(min = boxH),
                    )
                    .clip(inputShape)
                    .background(inputBg)
                    .border(width = 0.5.dp, color = inputBorder, shape = inputShape)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClick = { latestOnFocusDraftInput() },
                    )
                    .padding(
                        start = if (curPhoneLand) 9.dp else 11.dp,
                        end = if (curPhoneLand) 3.dp else 4.dp,
                        top = if (isMultiLineDraft) (if (curPhoneLand) 2.dp else 3.dp) else 0.dp,
                        bottom = if (isMultiLineDraft) (if (curPhoneLand) 2.dp else 3.dp) else 0.dp,
                    ),
                verticalAlignment = if (isMultiLineDraft) Alignment.Bottom else Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(if (curWideIdle) 5.dp else 8.dp),
            ) {
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .heightIn(min = if (curPhoneLand) 22.dp else 26.dp, max = draftMaxH),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    if (curClean.isEmpty()) {
                        Text(
                            text = when {
                                curWideTakeover -> if (curEn) "Draft text, wraps & scrolls…" else "草稿箱，超长自动换行可上下滑改…"
                                curWideIdle -> if (curEn) "Draft" else "草稿箱"
                                else -> if (curEn) "Draft box (multi-line)…" else "草稿箱（支持多行编辑）…"
                            },
                            color = Color(0x70EBEBF5),
                            fontSize = if (curPhoneLand) 11.sp else 12.5.sp,
                            style = MorphPillTextStyle,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    DisposableEffect(Unit) {
                        onDispose { latestOnDraftEditTextReady(null) }
                    }
                    val draftTextSizeSp = if (curPhoneLand) 11.5f else 13f
                    val draftLineHeightSp = if (curPhoneLand) 16f else 19f
                    AndroidView(
                        factory = { ctx ->
                            MorphDraftEditText(ctx).also { edit ->
                                edit.onTextChangedCallback = { latestOnDraftTextChange(it) }
                                edit.onFocusChangedCallback = { focused -> latestOnDraftFocusChanged(focused) }
                                edit.onEmptyBackspaceCallback = { latestOnEmptyBackspace() }
                                edit.onBackPressedPreImeCallback = { latestOnBackToCapsule() }
                                edit.onLineCountChangedCallback = { count -> draftLineCount = count }
                                edit.setOnClickListener { latestOnFocusDraftInput() }
                                edit.applyTypography(draftTextSizeSp, draftLineHeightSp, draftMaxLines)
                                edit.syncText(curClean)
                                latestOnDraftEditTextReady(edit)
                            }
                        },
                        update = { edit ->
                            edit.onTextChangedCallback = { latestOnDraftTextChange(it) }
                            edit.onFocusChangedCallback = { focused -> latestOnDraftFocusChanged(focused) }
                            edit.onEmptyBackspaceCallback = { latestOnEmptyBackspace() }
                            edit.onBackPressedPreImeCallback = { latestOnBackToCapsule() }
                            edit.onLineCountChangedCallback = { count -> draftLineCount = count }
                            edit.applyTypography(draftTextSizeSp, draftLineHeightSp, draftMaxLines)
                            edit.syncText(curClean)
                        },
                        modifier = Modifier.fillMaxWidth(),
                    )
                }

                // Clear [×] button: ONLY visible when draft is non-empty, spaced >= 8dp from [发送] in multiline.
                if (curHasDraft) {
                    Box(
                        modifier = Modifier
                            .padding(bottom = if (isMultiLineDraft) (if (curPhoneLand) 1.dp else 2.dp) else 0.dp)
                            .size(if (curPhoneLand) 32.dp else 28.dp)
                            .semantics { contentDescription = if (curEn) "Clear draft" else "清空草稿" }
                            .clickable(
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                                onClick = { latestOnClearDraft() },
                            ),
                        contentAlignment = Alignment.Center,
                    ) {
                        Box(
                            modifier = Modifier
                                .size(if (curPhoneLand) 18.dp else 20.dp)
                                .clip(CircleShape)
                                .background(Color(0x24FFFFFF)),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = "×",
                                color = Color(0xC7FFFFFF),
                                fontSize = if (curPhoneLand) 11.sp else 12.5.sp,
                                fontWeight = FontWeight.Medium,
                                style = MorphPillTextStyle,
                            )
                        }
                    }
                }

                Box(
                    modifier = Modifier
                        .padding(bottom = if (isMultiLineDraft) 1.dp else 0.dp)
                        .height(if (curPhoneLand) 32.dp else 28.dp)
                        .widthIn(min = if (curPhoneLand) 42.dp else 44.dp)
                        .semantics { contentDescription = if (curEn) "Send text" else "发送" }
                        .clickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null,
                        ) {
                            val txt = latestDraftText
                            if (txt.isNotEmpty()) {
                                latestOnSendDraft(txt, false)
                                latestOnDraftTextChange("")
                            }
                        },
                    contentAlignment = Alignment.Center,
                ) {
                    Box(
                        modifier = Modifier
                            .height(if (curPhoneLand) 22.dp else 24.dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(if (curHasDraft) Color(0xFFF5F5F7) else Color(0x1FFFFFFF))
                            .padding(horizontal = if (curPhoneLand) 7.dp else 9.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = if (curEn) "Send" else "发送",
                            color = if (curHasDraft) Color(0xFF141519) else Color(0x73FFFFFF),
                            fontSize = if (curPhoneLand) 10.5.sp else 11.5.sp,
                            fontWeight = FontWeight.Bold,
                            style = MorphPillTextStyle,
                            maxLines = 1,
                        )
                    }
                }
            }
        }

        val directImeBtn: @Composable () -> Unit = {
            val isDirectOn = imeMode == MorphImeMode.Direct
            val fg = if (isDirectOn) Color(0xFF141519) else Color(0xE6FFFFFF)
            Row(
                modifier = Modifier
                    .height(pillH)
                    .widthIn(min = if (slim) 28.dp else 34.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(if (isDirectOn) Color(0xFFF5F5F7) else Color(0x1CFFFFFF))
                    .semantics {
                        contentDescription = if (isDirectOn) {
                            if (isEn) "Hide system IME" else "关闭系统输入法"
                        } else {
                            if (isEn) "Direct system IME" else "直输模式"
                        }
                    }
                    .liquidPress(pressedScale = 0.92f, onClick = onToggleDirectIme)
                    .padding(horizontal = if (slim) 7.5.dp else 9.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(if (slim) 3.dp else 3.5.dp),
            ) {
                Text(
                    text = "Aa",
                    color = fg,
                    fontSize = if (slim) 11.sp else 12.sp,
                    fontWeight = FontWeight.Bold,
                    style = MorphPillTextStyle,
                    maxLines = 1,
                )
                if (isWide) {
                    Text(
                        text = if (isEn) "IME" else "输入法",
                        color = fg,
                        fontSize = if (slim) 10.5.sp else 11.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        style = MorphPillTextStyle,
                        maxLines = 1,
                    )
                }
            }
        }

        val pcBtn: @Composable (Boolean) -> Unit = { withLabel ->
            val fg = if (pcKeyboardOpen) Color(0xFF141519) else Color(0xE6FFFFFF)
            Row(
                modifier = Modifier
                    .height(pillH)
                    .widthIn(min = pillH)
                    .clip(RoundedCornerShape(999.dp))
                    .background(if (pcKeyboardOpen) Color(0xFFF5F5F7) else Color(0x1CFFFFFF))
                    .semantics { contentDescription = if (isEn) "Full PC keyboard" else "电脑全键盘" }
                    .liquidPress(pressedScale = 0.92f, onClick = onTogglePcKeyboard)
                    .padding(horizontal = if (withLabel) (if (slim) 7.5.dp else 9.5.dp) else 7.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(if (slim) 3.dp else 3.5.dp),
            ) {
                Icon(
                    imageVector = Icons.Rounded.Keyboard,
                    contentDescription = null,
                    tint = fg,
                    modifier = Modifier.size(if (slim) 13.dp else 15.dp),
                )
                if (withLabel) {
                    Text(
                        text = if (isEn) "PC" else "全键盘",
                        color = fg,
                        fontSize = if (slim) 10.5.sp else 11.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        style = MorphPillTextStyle,
                        maxLines = 1,
                    )
                }
            }
        }

        // Right-side 6-dot (2×3) Apple-style drag grip: 0ms instant drag handle on the far right.
        val rightGrabHandle: @Composable () -> Unit = {
            val dotColor = if (dragging) Color(0xE8F5F5F7) else Color(0x78FFFFFF)
            val dotSize = if (slim) 2.5.dp else 3.dp
            val dotGap = if (slim) 3.dp else 3.5.dp
            Box(
                modifier = Modifier
                    .height(if (slim) 36.dp else 32.dp)
                    .width(if (slim) 32.dp else 26.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(if (dragging) Color(0x28FFFFFF) else Color.Transparent)
                    .semantics { contentDescription = if (isEn) "Drag keyboard bar" else "拖动键盘栏" }
                    .onGloballyPositioned { coords ->
                        if (coords.isAttached) onGrabBoundsChanged(coords.boundsInRoot())
                    },
                contentAlignment = Alignment.Center,
            ) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(dotGap),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    repeat(3) {
                        Row(horizontalArrangement = Arrangement.spacedBy(dotGap)) {
                            Box(modifier = Modifier.size(dotSize).clip(CircleShape).background(dotColor))
                            Box(modifier = Modifier.size(dotSize).clip(CircleShape).background(dotColor))
                        }
                    }
                }
            }
        }

        // Unified single Layout keeps draftInputBox (child 3) in the EXACT same fixed slot across
        // wide-idle / wide-takeover / portrait layouts so MorphDraftEditText NEVER detaches or drops IME!
        Layout(
            content = {
                leftBtn() // 0: [‹] or [⚡] in wideTakeover
                shortcutStrip(Modifier) // 1: collapsed (0x0) in wideTakeover
                Box(
                    modifier = Modifier
                        .width(0.5.dp)
                        .height(if (slim) 16.dp else 20.dp)
                        .background(Color(0x29FFFFFF)),
                ) // 2: divider in wideIdle only
                draftInputBox(Modifier) // 3: SAME MorphDraftEditText always
                directImeBtn() // 4: [Aa] / [Aa 输入法]
                pcBtn(isWide) // 5: hidden (0x0) in wideTakeover
                rightGrabHandle() // 6: far-right 6-dot drag handle
            },
            modifier = Modifier
                .fillMaxWidth()
                .padding(
                    horizontal = if (slim) 5.dp else 6.dp,
                    vertical = when {
                        slim -> 2.dp
                        isWide -> 4.dp
                        else -> 6.dp
                    },
                ),
        ) { measurables, constraints ->
            val gap = (if (slim) 4.dp else if (wideTakeover) 6.dp else 5.dp).roundToPx()
            val maxW = constraints.maxWidth.coerceAtLeast(0)
            val loose = constraints.copy(minWidth = 0, minHeight = 0)
            val leftP = measurables[0].measure(loose)
            val directP = measurables[4].measure(loose)
            val grabP = measurables[6].measure(loose)

            when {
                wideTakeover -> {
                    // Wide focused takeover: [⚡] [Full-width auto-growing Draft Box] [Aa 输入法] [⋮⋮]
                    val stripP = measurables[1].measure(Constraints.fixed(0, 0))
                    val divP = measurables[2].measure(Constraints.fixed(0, 0))
                    val pcP = measurables[5].measure(Constraints.fixed(0, 0))
                    val draftW = (maxW - leftP.width - directP.width - grabP.width - gap * 3).coerceAtLeast(0)
                    val draftP = measurables[3].measure(
                        Constraints(minWidth = draftW, maxWidth = draftW, minHeight = 0, maxHeight = loose.maxHeight),
                    )
                    val baseLineH = maxOf(
                        (if (slim) 26.dp else 32.dp).roundToPx(),
                        leftP.height,
                        directP.height,
                        grabP.height,
                    )
                    val rowH = maxOf(baseLineH, draftP.height)
                    val isMultiline = draftP.height > baseLineH + 6.dp.roundToPx()
                    layout(maxW, rowH) {
                        stripP.placeRelative(0, 0)
                        divP.placeRelative(0, 0)
                        pcP.placeRelative(0, 0)
                        var x = 0
                        val leftY = if (isMultiline) (rowH - baseLineH) + (baseLineH - leftP.height) / 2 else (rowH - leftP.height) / 2
                        val directY = if (isMultiline) (rowH - baseLineH) + (baseLineH - directP.height) / 2 else (rowH - directP.height) / 2
                        val grabY = if (isMultiline) (rowH - baseLineH) + (baseLineH - grabP.height) / 2 else (rowH - grabP.height) / 2
                        leftP.placeRelative(x, leftY); x += leftP.width + gap
                        draftP.placeRelative(x, (rowH - draftP.height) / 2); x += draftP.width + gap
                        directP.placeRelative(x, directY); x += directP.width + gap
                        grabP.placeRelative(x, grabY)
                    }
                }
                wideIdle -> {
                    // Wide idle single row: [‹] [Shortcuts scroll] | [Draft preview] [Aa 输入法] [⌨ 全键盘] [⋮⋮]
                    val divP = measurables[2].measure(loose)
                    val pcP = measurables[5].measure(loose)
                    val draftMinW = (if (slim) 92.dp else 110.dp).roundToPx()
                    val draftMaxW = (if (slim) 172.dp else 230.dp).roundToPx()
                    val fixedW = leftP.width + divP.width + directP.width + pcP.width + grabP.width + gap * 6
                    val avail = (maxW - fixedW).coerceAtLeast(draftMinW)
                    val targetDraftW = draftMaxW.coerceAtMost((avail * 0.42f).toInt().coerceAtLeast(draftMinW)).coerceAtMost(avail)
                    val draftP = measurables[3].measure(
                        Constraints(minWidth = targetDraftW, maxWidth = targetDraftW, minHeight = 0, maxHeight = loose.maxHeight),
                    )
                    val stripW = (maxW - fixedW - draftP.width).coerceAtLeast(0)
                    val stripP = measurables[1].measure(
                        Constraints(minWidth = stripW, maxWidth = stripW, minHeight = 0, maxHeight = loose.maxHeight),
                    )
                    val rowH = maxOf(36.dp.roundToPx(), leftP.height, stripP.height, divP.height, draftP.height, directP.height, pcP.height, grabP.height)
                    layout(maxW, rowH) {
                        var x = 0
                        leftP.placeRelative(x, (rowH - leftP.height) / 2); x += leftP.width + gap
                        stripP.placeRelative(x, (rowH - stripP.height) / 2); x += stripP.width + gap
                        divP.placeRelative(x, (rowH - divP.height) / 2); x += divP.width + gap
                        draftP.placeRelative(x, (rowH - draftP.height) / 2); x += draftP.width + gap
                        directP.placeRelative(x, (rowH - directP.height) / 2); x += directP.width + gap
                        pcP.placeRelative(x, (rowH - pcP.height) / 2); x += pcP.width + gap
                        grabP.placeRelative(x, (rowH - grabP.height) / 2)
                    }
                }
                else -> {
                    // Portrait (narrow): compact 2 rows with [⋮⋮] on Row 1 far-right and full-width Draft Box on Row 2
                    val divP = measurables[2].measure(Constraints.fixed(0, 0))
                    val pcP = measurables[5].measure(loose)
                    val row1Fixed = leftP.width + directP.width + pcP.width + grabP.width + gap * 4
                    val stripW = (maxW - row1Fixed).coerceAtLeast(0)
                    val stripP = measurables[1].measure(
                        Constraints(minWidth = stripW, maxWidth = stripW, minHeight = 0, maxHeight = loose.maxHeight),
                    )
                    val draftP = measurables[3].measure(
                        Constraints(minWidth = maxW, maxWidth = maxW, minHeight = 0, maxHeight = loose.maxHeight),
                    )
                    val row1H = maxOf(leftP.height, stripP.height, directP.height, pcP.height, grabP.height)
                    val totalH = row1H + gap + draftP.height
                    layout(maxW, totalH) {
                        var x = 0
                        leftP.placeRelative(x, (row1H - leftP.height) / 2); x += leftP.width + gap
                        stripP.placeRelative(x, (row1H - stripP.height) / 2); x += stripP.width + gap
                        directP.placeRelative(x, (row1H - directP.height) / 2); x += directP.width + gap
                        pcP.placeRelative(x, (row1H - pcP.height) / 2); x += pcP.width + gap
                        grabP.placeRelative(x, (row1H - grabP.height) / 2)
                        divP.placeRelative(0, 0)
                        draftP.placeRelative(0, row1H + gap)
                    }
                }
            }
        }
    }
}

/**
 * Embedded inside the `…` 3-dot Control Center (`ControlCenterPage.KeyboardShortcuts`),
 * matching `android-p3-morph.html` (`pg === 'kbsc'`) 1:1.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun MorphShortcutCustomizerContent(
    isEn: Boolean,
    order: List<String>,
    customKeys: List<MorphShortcutDef> = emptyList(),
    onAddCustomKey: (MorphShortcutDef) -> Unit = {},
    onDeleteCustomKey: (String) -> Unit = {},
    widthPct: Int,
    onWidthPctChange: (Int) -> Unit,
    onBack: () -> Unit,
    onOrderChange: (List<String>) -> Unit,
    onResetDefault: () -> Unit,
    onShowToast: (String) -> Unit,
    macHost: Boolean = false,
) {
    val hapticContext = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val allKeys = remember(customKeys, macHost) { (if (macHost) MAC_MORPH_KEYS else ALL_MORPH_KEYS) + customKeys }
    val keyMap = remember(allKeys) { allKeys.associateBy { it.id } }
    val chipBounds = remember { mutableStateMapOf<String, Rect>() }
    var draggingId by remember { mutableStateOf<String?>(null) }
    var overId by remember { mutableStateOf<String?>(null) }
    var widthSliderDragging by remember { mutableStateOf(false) }
    var customBuilderOpen by remember { mutableStateOf(false) }
    val keyChoices = if (macHost) MAC_CUSTOM_KEY_CHOICES else CUSTOM_KEY_CHOICES
    var customMods by remember(macHost) { mutableStateOf<List<Int>>(listOf(if (macHost) MacScan.COMMAND else Scan.WIN)) }
    var customKeyChoice by remember(macHost) { mutableStateOf(keyChoices.first { it.label == "M" }) }
    var customNameDraft by remember { mutableStateOf("") }
    val latestOrder by rememberUpdatedState(order)
    val latestOnOrderChange by rememberUpdatedState(onOrderChange)

    LaunchedEffect(order) {
        chipBounds.keys.retainAll(order.toSet())
    }

    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        // Header: ‹ 返回 | 自定义键盘快捷键 | [重置默认]
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(bottom = 4.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(7.dp),
                modifier = Modifier.weight(1f),
            ) {
                Box(
                    modifier = Modifier
                        .height(26.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0x1AFFFFFF))
                        .border(0.5.dp, Color(0x1AFFFFFF), RoundedCornerShape(999.dp))
                        .clickable(onClick = onBack)
                        .padding(start = 7.dp, end = 10.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = if (isEn) "‹ Back" else "‹ 返回",
                        color = Color.White,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
                Text(
                    text = if (isEn) "Keyboard Shortcuts" else "自定义键盘快捷键",
                    color = Color.White,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Box(
                modifier = Modifier
                    .height(26.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(Color(0x1FFFFFFF))
                    .border(0.5.dp, Color(0x24FFFFFF), RoundedCornerShape(999.dp))
                    .clickable(onClick = onResetDefault)
                    .padding(horizontal = 10.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = if (isEn) "Reset" else "重置默认",
                    color = Color.White,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(0.5.dp)
                .background(Color(0x17FFFFFF)),
        )

        Text(
            text = if (isEn) {
                "Live 1:1 preview above · drag slider to resize"
            } else {
                "上方半透明键盘条 1:1 实时预览 · 拖动滑条调横屏宽度"
            },
            color = Color(0x8FEBEBF5),
            fontSize = 10.5.sp,
            style = MorphPillTextStyle,
        )

        // Landscape keyboard bar width slider (50%..100%) + live mini preview with actual shortcuts
        val widthCardShape = RoundedCornerShape(14.dp)
        val clampedWidthPct = widthPct.coerceIn(MIN_MORPH_WIDTH_PCT, MAX_MORPH_WIDTH_PCT)
        val widthFrac = (clampedWidthPct - MIN_MORPH_WIDTH_PCT).toFloat() /
            (MAX_MORPH_WIDTH_PCT - MIN_MORPH_WIDTH_PCT).toFloat()
        fun fracToPct(frac: Float): Int =
            (MIN_MORPH_WIDTH_PCT + frac.coerceIn(0f, 1f) * (MAX_MORPH_WIDTH_PCT - MIN_MORPH_WIDTH_PCT))
                .roundToInt()
                .coerceIn(MIN_MORPH_WIDTH_PCT, MAX_MORPH_WIDTH_PCT)
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .clip(widthCardShape)
                .background(Color(0x0DFFFFFF))
                .border(0.5.dp, Color(0x29FFFFFF), widthCardShape)
                .padding(horizontal = 10.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = if (isEn) "Landscape Bar Width" else "横屏键盘条宽度",
                    color = Color(0xE6FFFFFF),
                    fontSize = 11.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    style = MorphPillTextStyle,
                )
                Text(
                    text = if (clampedWidthPct >= MAX_MORPH_WIDTH_PCT) {
                        if (isEn) "Full · 100%" else "满宽 · 100%"
                    } else {
                        "$clampedWidthPct%"
                    },
                    color = Color(0xFFF5F5F7),
                    fontSize = 11.sp,
                    fontWeight = FontWeight.SemiBold,
                    fontFamily = FontFamily.Monospace,
                    style = MorphPillTextStyle,
                )
            }

            P2Slider(
                fraction = widthFrac,
                dragging = widthSliderDragging,
                accentColor = Color(0xFFF5F5F7),
                onDragStart = { frac ->
                    widthSliderDragging = true
                    onWidthPctChange(fracToPct(frac))
                },
                onDragMove = { frac, changed ->
                    if (changed) onWidthPctChange(fracToPct(frac))
                },
                onDragEnd = { frac ->
                    widthSliderDragging = false
                    onWidthPctChange(fracToPct(frac))
                },
                modifier = Modifier.fillMaxWidth(),
            )
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                val presets = listOf(
                    MIN_MORPH_WIDTH_PCT to (if (isEn) "Compact" else "紧凑"),
                    65 to (if (isEn) "Medium" else "适中"),
                    DEFAULT_MORPH_WIDTH_PCT to (if (isEn) "Standard" else "标准"),
                    MAX_MORPH_WIDTH_PCT to (if (isEn) "Full" else "满宽"),
                )
                presets.forEach { (presetPct, label) ->
                    val selected = kotlin.math.abs(clampedWidthPct - presetPct) <= 2
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(if (selected) Color(0xFFF5F5F7) else Color(0x14FFFFFF))
                            .border(
                                width = 0.5.dp,
                                color = if (selected) Color.White else Color(0x24FFFFFF),
                                shape = RoundedCornerShape(999.dp),
                            )
                            .clickable { onWidthPctChange(presetPct) }
                            .padding(horizontal = 9.dp, vertical = 3.5.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = label,
                            color = if (selected) Color(0xFF141519) else Color(0xB8EBEBF5),
                            fontSize = 10.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                            style = MorphPillTextStyle,
                        )
                    }
                }
            }
        }

        Text(
            text = if (isEn) {
                "Enabled (hold & drag to reorder; saved automatically)"
            } else {
                "已启用（按住左右/上下拖动排顺序，松手即记住）"
            },
            color = Color(0x8FEBEBF5),
            fontSize = 11.sp,
            fontWeight = FontWeight.SemiBold,
        )

        val slotShape = RoundedCornerShape(14.dp)
        FlowRow(
            modifier = Modifier
                .fillMaxWidth()
                .clip(slotShape)
                .background(Color(0x0DFFFFFF))
                .border(0.5.dp, Color(0x29FFFFFF), slotShape)
                .padding(8.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            order.forEachIndexed { idx, id ->
                val def = keyMap[id] ?: return@forEachIndexed
                val isDrag = draggingId == id
                val isOver = overId == id
                var chipCoords by remember(id) { mutableStateOf<LayoutCoordinates?>(null) }
                val sc by animateFloatAsState(
                    targetValue = if (isDrag) 1.08f else 1f,
                    animationSpec = spring(dampingRatio = 0.7f, stiffness = 500f),
                    label = "kbscDragScale_$id",
                )
                Row(
                    modifier = Modifier
                        .onGloballyPositioned { coords ->
                            chipCoords = coords
                            if (coords.isAttached) chipBounds[id] = coords.boundsInRoot()
                        }
                        .graphicsLayer { scaleX = sc; scaleY = sc }
                        .height(30.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(if (isDrag) Color(0xFFF5F5F7) else Color(0x21FFFFFF))
                        .border(
                            width = if (isOver) 1.5.dp else 0.5.dp,
                            color = when {
                                isOver -> Color(0xB3FFFFFF)
                                isDrag -> Color.White
                                else -> Color(0x33FFFFFF)
                            },
                            shape = RoundedCornerShape(999.dp),
                        )
                        .pointerInput(id) {
                            awaitEachGesture {
                                val down = awaitFirstDown(requireUnconsumed = false)
                                val pid = down.id
                                val aborted = withTimeoutOrNull(140L) {
                                    while (true) {
                                        val ev = awaitPointerEvent(PointerEventPass.Initial)
                                        val ch = ev.changes.firstOrNull { it.id == pid } ?: return@withTimeoutOrNull true
                                        if (!ch.pressed) return@withTimeoutOrNull true
                                    }
                                    @Suppress("UNREACHABLE_CODE") true
                                } ?: false
                                if (aborted) return@awaitEachGesture
                                draggingId = id
                                playTouchHaptic(hapticContext, currentFeedbackPrefs.uiHaptic)
                                try {
                                    while (true) {
                                        val ev = awaitPointerEvent(PointerEventPass.Initial)
                                        val ch = ev.changes.firstOrNull { it.id == pid } ?: break
                                        ch.consume()
                                        if (!ch.pressed) break
                                        val c = chipCoords?.takeIf { it.isAttached } ?: continue
                                        val rootPos = c.localToRoot(ch.position)
                                        val cur = latestOrder.toMutableList()
                                        val target = chipBounds.entries.firstOrNull { (k, rect) ->
                                            k != id && k in cur && rect.contains(rootPos)
                                        }?.key
                                        overId = target
                                        if (target != null) {
                                            val from = cur.indexOf(id)
                                            val to = cur.indexOf(target)
                                            if (from >= 0 && to >= 0 && from != to) {
                                                cur.removeAt(from)
                                                cur.add(to, id)
                                                latestOnOrderChange(cur)
                                            }
                                        }
                                    }
                                } finally {
                                    draggingId = null
                                    overId = null
                                }
                            }
                        }
                        .padding(start = 8.dp, end = 5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Text(
                        text = "${idx + 1}",
                        color = if (isDrag) Color(0x99141519) else Color(0x8CFFFFFF),
                        fontSize = 9.5.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                    if (def.id == "bksp" || def.id == MAC_DELETE_ID) {
                        MorphBackspaceIcon(
                            tint = if (isDrag) Color(0xFF141519) else Color.White,
                            modifier = Modifier.size(width = 17.dp, height = 12.dp),
                        )
                    } else {
                        Text(
                            text = def.labelEn,
                            color = if (isDrag) Color(0xFF141519) else Color.White,
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            style = MorphPillTextStyle,
                        )
                    }
                    Box(
                        modifier = Modifier
                            .size(18.dp)
                            .clip(CircleShape)
                            .background(Color(0x24FFFFFF))
                            .clickable {
                                if (order.size <= 1) {
                                    onShowToast(if (isEn) "Keep at least 1 shortcut" else "至少保留 1 个快捷键")
                                } else {
                                    onOrderChange(order.filter { it != id })
                                }
                            },
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = "×",
                            color = Color(0xD9FFFFFF),
                            fontSize = 11.sp,
                            lineHeight = 11.sp,
                        )
                    }
                }
            }
        }

        val pool = allKeys.filter { it.id !in order }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = if (isEn) {
                    "Available keys (tap to add · ${pool.size})"
                } else {
                    "可添加按键（点按加入 · 共 ${pool.size} 个）"
                },
                color = Color(0x8FEBEBF5),
                fontSize = 11.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Box(
                modifier = Modifier
                    .height(24.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(if (customBuilderOpen) Color(0xFFF5F5F7) else Color(0x21FFFFFF))
                    .border(
                        width = 0.5.dp,
                        color = if (customBuilderOpen) Color.White else Color(0x36FFFFFF),
                        shape = RoundedCornerShape(999.dp),
                    )
                    .clickable { customBuilderOpen = !customBuilderOpen }
                    .padding(horizontal = 9.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = if (customBuilderOpen) {
                        if (isEn) "Close" else "收起"
                    } else {
                        if (isEn) "＋ Custom" else "＋ 自定义"
                    },
                    color = if (customBuilderOpen) Color(0xFF141519) else Color.White,
                    fontSize = 10.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    style = MorphPillTextStyle,
                )
            }
        }

        if (customBuilderOpen) {
            val builderShape = RoundedCornerShape(14.dp)
            val modDefs = if (macHost) {
                MAC_CUSTOM_MODIFIERS
            } else {
                listOf(
                    Scan.CTRL to "Ctrl",
                    Scan.SHIFT to "Shift",
                    Scan.ALT to "Alt",
                    Scan.WIN to "Win",
                )
            }
            val orderedModLabels = modDefs.filter { it.first in customMods }.map { it.second }
            val autoLabel = if (macHost) {
                macComboLabel(customMods, customKeyChoice.label)
            } else {
                (orderedModLabels + customKeyChoice.label).joinToString("+")
            }
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(builderShape)
                    .background(Color(0x14FFFFFF))
                    .border(0.6.dp, Color(0x33FFFFFF), builderShape)
                    .padding(10.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                // Step 1: Modifiers (multi-select)
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    modDefs.forEach { (scan, label) ->
                        val active = scan in customMods
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .height(28.dp)
                                .clip(RoundedCornerShape(999.dp))
                                .background(if (active) Color(0xFFF5F5F7) else Color(0x1AFFFFFF))
                                .border(
                                    width = 0.5.dp,
                                    color = if (active) Color.White else Color(0x2BFFFFFF),
                                    shape = RoundedCornerShape(999.dp),
                                )
                                .clickable {
                                    customMods = if (active) customMods - scan else customMods + scan
                                },
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = label,
                                color = if (active) Color(0xFF141519) else Color(0xD9FFFFFF),
                                fontSize = 11.sp,
                                fontWeight = FontWeight.SemiBold,
                                style = MorphPillTextStyle,
                            )
                        }
                    }
                }
                // Step 2: Key picker (compact horizontal strip)
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    keyChoices.forEach { choice ->
                        val selected = choice == customKeyChoice
                        Box(
                            modifier = Modifier
                                .height(27.dp)
                                .clip(RoundedCornerShape(999.dp))
                                .background(if (selected) Color(0xFFF5F5F7) else Color(0x14FFFFFF))
                                .border(
                                    width = 0.5.dp,
                                    color = if (selected) Color.White else Color(0x26FFFFFF),
                                    shape = RoundedCornerShape(999.dp),
                                )
                                .clickable { customKeyChoice = choice }
                                .padding(horizontal = 9.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = choice.label,
                                color = if (selected) Color(0xFF141519) else Color(0xD9FFFFFF),
                                fontSize = 11.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                                style = MorphPillTextStyle,
                            )
                        }
                    }
                }
                // Step 3: Optional rename (defaults to autoLabel like Win+M) + Add button
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .height(30.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .background(Color(0x24000000))
                            .border(0.5.dp, Color(0x33FFFFFF), RoundedCornerShape(10.dp))
                            .padding(horizontal = 9.dp),
                        contentAlignment = Alignment.CenterStart,
                    ) {
                        if (customNameDraft.isEmpty()) {
                            Text(
                                text = if (isEn) "$autoLabel (optional rename)" else "$autoLabel（可留空直接用）",
                                color = Color(0x80EBEBF5),
                                fontSize = 11.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                style = MorphPillTextStyle,
                            )
                        }
                        BasicTextField(
                            value = customNameDraft,
                            onValueChange = { if (it.length <= 16) customNameDraft = it },
                            singleLine = true,
                            cursorBrush = SolidColor(Color.White),
                            textStyle = TextStyle(
                                color = Color.White,
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.Medium,
                            ),
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                    Box(
                        modifier = Modifier
                            .height(30.dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color(0xFFF5F5F7))
                            .clickable {
                                val finalLabel = customNameDraft.trim().ifEmpty { autoLabel }
                                val orderedMods = modDefs.map { it.first }.filter { it in customMods }
                                val id = "custom_${System.currentTimeMillis()}"
                                val created = MorphShortcutDef(
                                    id = id,
                                    labelZh = finalLabel,
                                    labelEn = finalLabel,
                                    mods = orderedMods,
                                    scan = customKeyChoice.scan,
                                    isCustom = true,
                                )
                                onAddCustomKey(created)
                                customNameDraft = ""
                                customBuilderOpen = false
                            }
                            .padding(horizontal = 13.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = if (isEn) "Add" else "添加",
                            color = Color(0xFF141519),
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            style = MorphPillTextStyle,
                        )
                    }
                }
            }
        }

        FlowRow(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 210.dp)
                .verticalScroll(rememberScrollState())
                .padding(bottom = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            pool.forEach { def ->
                Row(
                    modifier = Modifier
                        .height(29.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0x12FFFFFF))
                        .border(0.5.dp, Color(0x29FFFFFF), RoundedCornerShape(999.dp))
                        .clickable {
                            if (def.id !in order) onOrderChange(order + def.id)
                        }
                        .padding(start = 9.dp, end = if (def.isCustom) 5.dp else 9.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    if (def.id == "bksp") {
                        Text(
                            text = "＋",
                            color = Color(0xD6FFFFFF),
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.Medium,
                            style = MorphPillTextStyle,
                        )
                        MorphBackspaceIcon(
                            tint = Color(0xD6FFFFFF),
                            modifier = Modifier.size(width = 16.dp, height = 11.5.dp),
                        )
                    } else {
                        Text(
                            text = if (macHost) "＋ ${macMorphPoolLabel(def, isEn)}" else "＋ ${def.labelEn}",
                            color = Color(0xD6FFFFFF),
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.Medium,
                            style = MorphPillTextStyle,
                        )
                    }
                    if (def.isCustom) {
                        Box(
                            modifier = Modifier
                                .size(17.dp)
                                .clip(CircleShape)
                                .background(Color(0x24FFFFFF))
                                .clickable { onDeleteCustomKey(def.id) },
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = "×",
                                color = Color(0xCCFFFFFF),
                                fontSize = 10.sp,
                                style = MorphPillTextStyle,
                            )
                        }
                    }
                }
            }
        }
    }
}
