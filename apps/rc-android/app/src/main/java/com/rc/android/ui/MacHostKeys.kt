package com.rc.android.ui

import android.content.Context

/*
 * Keys for a Mac host (`RcUiState.hostMac`). The wire still carries PC set-1 scans; the Mac host maps
 * them by function: Ctrl → ⌘ Command, Win → ⌃ Control, Alt → ⌥ Option, Backspace → delete ⌫,
 * Delete → forward delete ⌦. So ⌘C is sent as Ctrl+C and ⌃↑ as Win+Up.
 * Everything for a Windows host stays in KeyBar.kt / MorphKeyBar.kt.
 */

/** PC scans as the Mac host reads them. */
internal object MacScan {
    const val COMMAND = Scan.CTRL
    const val CONTROL = Scan.WIN
    const val OPTION = Scan.ALT
    const val SHIFT = Scan.SHIFT

    /** PC right Ctrl: the right ⌘ Command. */
    const val RIGHT_COMMAND = 0xE01D

    /** PC right Alt: the right ⌥ Option. */
    const val RIGHT_OPTION = 0xE038
}

/** Apple's modifier order (⌃ ⌥ ⇧ ⌘) and the PC scan each one is sent as. */
internal val MAC_MODIFIER_SYMBOLS: List<Pair<Int, String>> = listOf(
    MacScan.CONTROL to "⌃",
    MacScan.OPTION to "⌥",
    MacScan.SHIFT to "⇧",
    MacScan.COMMAND to "⌘",
)

/** Mac menu notation for a shortcut, e.g. `[SHIFT, CTRL] + "Z"` → `⇧⌘Z`. */
internal fun macComboLabel(mods: List<Int>, key: String): String =
    MAC_MODIFIER_SYMBOLS.filter { it.first in mods }.joinToString("") { it.second } + key

// ---- Full keyboard (the PC tab of RemoteKeyBar) ----

private fun macLetters(row: String, base: Int) = row.mapIndexed { i, c ->
    K(c.toString(), base + i, isLetter = true, shiftLabel = c.uppercase())
}

/** Mac layout of the full keyboard. Each row adds up to the same 14.6 key widths as the PC layout. */
internal val MacPcRows: List<List<K>> = listOf(
    listOf(K("esc", Scan.ESC)) + (1..12).map { K("F$it", Scan.f(it)) } + K("⌦", Scan.DELETE, repeat = true),
    listOf(K("`", 0x29, shiftLabel = "~")) +
        "1234567890".mapIndexed { i, c ->
            K(c.toString(), 0x02 + i, shiftLabel = ")!@#$%^&*(".let { s -> s[(i + 1) % 10].toString() })
        } +
        listOf(
            K("-", 0x0C, shiftLabel = "_"),
            K("=", 0x0D, shiftLabel = "+"),
            K("⌫", Scan.BACKSPACE, w = 1.6f, repeat = true),
        ),
    listOf(K("tab", Scan.TAB, w = 1.4f)) + macLetters("qwertyuiop", 0x10) +
        listOf(K("[", 0x1A, shiftLabel = "{"), K("]", 0x1B, shiftLabel = "}"), K("\\", 0x2B, w = 1.2f, shiftLabel = "|")),
    listOf(K("⇪", Scan.CAPS, w = 1.7f, caps = true)) + macLetters("asdfghjkl", 0x1E) +
        listOf(K(";", 0x27, shiftLabel = ":"), K("'", 0x28, shiftLabel = "\""), K("return", Scan.ENTER, w = 1.9f)),
    listOf(K("⇧ shift", MacScan.SHIFT, w = 2.4f, mod = true)) + macLetters("zxcvbnm", 0x2C) +
        listOf(
            K(",", 0x33, shiftLabel = "<"),
            K(".", 0x34, shiftLabel = ">"),
            K("/", 0x35, shiftLabel = "?"),
            K("⇧ shift", MacScan.SHIFT, w = 2.2f, mod = true),
        ),
    listOf(
        K("⌃", MacScan.CONTROL, w = 1.1f, mod = true),
        K("⌥", MacScan.OPTION, w = 1.1f, mod = true),
        K("⌘", MacScan.COMMAND, w = 1.4f, mod = true),
        K("space", Scan.SPACE, w = 4.6f),
        K("⌘", MacScan.RIGHT_COMMAND, w = 1.4f, mod = true),
        K("⌥", MacScan.RIGHT_OPTION, w = 1.0f, mod = true),
        K("←", Scan.LEFT, repeat = true),
        K("↑", Scan.UP, repeat = true),
        K("↓", Scan.DOWN, repeat = true),
        K("→", Scan.RIGHT, repeat = true),
    ),
)

// ---- Shortcut bar (MorphKeyboardBar) catalogue ----

/**
 * One Mac shortcut. [chip] is the text on the bar (the PC bar's `labelEn`); [combo] is the Mac menu
 * notation, shown with the name in the customizer's list of keys to add.
 */
private class MacKeyDef(
    val id: String,
    val zh: String,
    val en: String,
    val mods: List<Int> = emptyList(),
    val scan: Int = 0,
    key: String = "",
    val modifierScan: Int? = null,
    val danger: Boolean = false,
    chip: String? = null,
) {
    val combo: String = if (modifierScan != null) key else macComboLabel(mods, key)
    val chip: String = chip ?: combo

    fun toDef() = MorphShortcutDef(
        id = id,
        labelZh = zh,
        labelEn = chip,
        modifierScan = modifierScan,
        mods = mods,
        scan = scan,
        danger = danger,
    )
}

private val CMD = listOf(MacScan.COMMAND)
private val CTL = listOf(MacScan.CONTROL)
private val OPT = listOf(MacScan.OPTION)
private val SHIFT_CMD = listOf(MacScan.SHIFT, MacScan.COMMAND)
private val CTL_CMD = listOf(MacScan.CONTROL, MacScan.COMMAND)

/** A shortcut on a character key: the label is the upper-case character. */
private fun chr(
    id: String,
    zh: String,
    en: String,
    mods: List<Int>,
    ch: Char,
    chip: String? = null,
    danger: Boolean = false,
) = MacKeyDef(id, zh, en, mods = mods, scan = charToScan(ch), key = ch.uppercase(), chip = chip, danger = danger)

private val MAC_KEY_DEFS: List<MacKeyDef> = listOf(
    // 常用
    chr("mac_copy", "复制", "Copy", CMD, 'c', chip = "Copy"),
    chr("mac_paste", "粘贴", "Paste", CMD, 'v', chip = "Paste"),
    chr("mac_undo", "撤销", "Undo", CMD, 'z', chip = "Undo"),
    chr("mac_all", "全选", "Select All", CMD, 'a', chip = "All"),
    MacKeyDef("mac_esc", "esc", "esc", scan = Scan.ESC, key = "esc"),
    MacKeyDef("mac_app_switch", "切换应用", "App Switcher", CMD, Scan.TAB, "Tab"),
    MacKeyDef("mac_tab", "tab", "tab", scan = Scan.TAB, key = "tab"),
    MacKeyDef("mac_cmd", "Command", "Command", key = "⌘", modifierScan = MacScan.COMMAND),
    // 编辑与删除
    MacKeyDef("mac_delete", "删除", "Delete", scan = Scan.BACKSPACE, key = "⌫"),
    MacKeyDef("mac_fwd_delete", "向前删除", "Fwd Delete", scan = Scan.DELETE, key = "⌦"),
    MacKeyDef("mac_return", "换行", "Return", scan = Scan.ENTER, key = "↩", chip = "return"),
    MacKeyDef("mac_space", "空格", "Space", scan = Scan.SPACE, key = "Space", chip = "space"),
    chr("mac_cut", "剪切", "Cut", CMD, 'x', chip = "Cut"),
    chr("mac_redo", "重做", "Redo", SHIFT_CMD, 'z', chip = "Redo"),
    chr("mac_save", "保存", "Save", CMD, 's', chip = "Save"),
    chr("mac_find", "查找", "Find", CMD, 'f', chip = "Find"),
    MacKeyDef("mac_del_line", "删除整行前", "Delete to Line Start", CMD, Scan.BACKSPACE, "⌫"),
    MacKeyDef("mac_del_word", "删除单词", "Delete Word", OPT, Scan.BACKSPACE, "⌫"),
    // 方向与导航
    MacKeyDef("mac_left", "←", "←", scan = Scan.LEFT, key = "←"),
    MacKeyDef("mac_up", "↑", "↑", scan = Scan.UP, key = "↑"),
    MacKeyDef("mac_down", "↓", "↓", scan = Scan.DOWN, key = "↓"),
    MacKeyDef("mac_right", "→", "→", scan = Scan.RIGHT, key = "→"),
    MacKeyDef("mac_line_start", "行首", "Line Start", CMD, Scan.LEFT, "←"),
    MacKeyDef("mac_line_end", "行尾", "Line End", CMD, Scan.RIGHT, "→"),
    MacKeyDef("mac_doc_top", "文首", "Top", CMD, Scan.UP, "↑"),
    MacKeyDef("mac_doc_end", "文尾", "Bottom", CMD, Scan.DOWN, "↓"),
    MacKeyDef("mac_word_left", "上一词", "Word Left", OPT, Scan.LEFT, "←"),
    MacKeyDef("mac_word_right", "下一词", "Word Right", OPT, Scan.RIGHT, "→"),
    MacKeyDef("mac_pgup", "上翻页", "Page Up", scan = Scan.PGUP, key = "PgUp"),
    MacKeyDef("mac_pgdn", "下翻页", "Page Down", scan = Scan.PGDN, key = "PgDn"),
    // 粘滞修饰键
    MacKeyDef("mac_shift", "Shift", "Shift", key = "⇧", modifierScan = MacScan.SHIFT),
    MacKeyDef("mac_opt", "Option", "Option", key = "⌥", modifierScan = MacScan.OPTION),
    MacKeyDef("mac_ctrl", "Control", "Control", key = "⌃", modifierScan = MacScan.CONTROL),
    // macOS
    MacKeyDef("mac_spotlight", "聚焦搜索", "Spotlight", CMD, Scan.SPACE, "Space"),
    MacKeyDef("mac_input_src", "切换输入法", "Input Source", CTL, Scan.SPACE, "Space"),
    MacKeyDef("mac_mission", "调度中心", "Mission Control", CTL, Scan.UP, "↑"),
    MacKeyDef("mac_app_windows", "应用窗口", "App Windows", CTL, Scan.DOWN, "↓"),
    MacKeyDef("mac_space_left", "左边的桌面", "Space Left", CTL, Scan.LEFT, "←"),
    MacKeyDef("mac_space_right", "右边的桌面", "Space Right", CTL, Scan.RIGHT, "→"),
    MacKeyDef("mac_show_desktop", "显示桌面", "Show Desktop", scan = Scan.f(11), key = "F11"),
    chr("mac_window_cycle", "同应用切窗", "Cycle Windows", CMD, '`'),
    chr("mac_hide", "隐藏", "Hide", CMD, 'h'),
    chr("mac_minimize", "最小化", "Minimize", CMD, 'm'),
    chr("mac_fullscreen", "全屏", "Full Screen", CTL_CMD, 'f'),
    chr("mac_close_win", "关闭窗口", "Close Window", CMD, 'w'),
    chr("mac_quit", "退出应用", "Quit App", CMD, 'q', danger = true),
    MacKeyDef("mac_force_quit", "强制退出", "Force Quit", listOf(MacScan.OPTION, MacScan.COMMAND), Scan.ESC, "Esc", danger = true),
    chr("mac_lock", "锁定屏幕", "Lock Screen", CTL_CMD, 'q'),
    chr("mac_shot_full", "截屏", "Screenshot", SHIFT_CMD, '3'),
    chr("mac_shot_area", "截取区域", "Capture Area", SHIFT_CMD, '4'),
    chr("mac_shot_tool", "截屏与录屏", "Screenshot Tool", SHIFT_CMD, '5'),
    MacKeyDef("mac_emoji", "表情与符号", "Emoji", CTL_CMD, Scan.SPACE, "Space"),
    chr("mac_settings", "设置", "Settings", CMD, ','),
    // 浏览器
    chr("mac_new_tab", "新标签", "New Tab", CMD, 't'),
    chr("mac_reopen_tab", "重开标签", "Reopen Tab", SHIFT_CMD, 't'),
    chr("mac_reload", "刷新", "Reload", CMD, 'r'),
    chr("mac_new", "新建", "New", CMD, 'n'),
)

private val MAC_KEY_BY_ID: Map<String, MacKeyDef> = MAC_KEY_DEFS.associateBy { it.id }

/** The Mac shortcut bar catalogue (ids all start with `mac_`, so they never meet the PC ones). */
internal val MAC_MORPH_KEYS: List<MorphShortcutDef> = MAC_KEY_DEFS.map { it.toDef() }

/** Mirrors the PC default 7: copy, paste, enter, backspace, select all, delete, undo. */
internal val DEFAULT_MAC_MORPH_KEY_IDS: List<String> =
    listOf("mac_copy", "mac_paste", "mac_return", "mac_delete", "mac_all", "mac_fwd_delete", "mac_undo")

internal const val MAC_DELETE_ID = "mac_delete"
internal const val MAC_FWD_DELETE_ID = "mac_fwd_delete"
internal const val MAC_RETURN_ID = "mac_return"

/** Mac bar keys that repeat while held (like the PC bar's backspace, delete, arrows and space). */
internal val MAC_REPEAT_MORPH_KEY_IDS: Set<String> =
    setOf(MAC_DELETE_ID, MAC_FWD_DELETE_ID, "mac_left", "mac_up", "mac_down", "mac_right", "mac_space")

/** Name plus Mac notation for the customizer's "add" list, e.g. `调度中心 ⌃↑`; custom keys keep their label. */
internal fun macMorphPoolLabel(def: MorphShortcutDef, isEn: Boolean): String {
    val mac = MAC_KEY_BY_ID[def.id] ?: return def.labelEn
    val name = if (isEn) mac.en else mac.zh
    return if (name == mac.combo) name else "$name ${mac.combo}"
}

/** Modifier chips of the custom-shortcut builder, in the order shown: ⌘ ⇧ ⌥ ⌃. */
internal val MAC_CUSTOM_MODIFIERS: List<Pair<Int, String>> = listOf(
    MacScan.COMMAND to "⌘",
    MacScan.SHIFT to "⇧",
    MacScan.OPTION to "⌥",
    MacScan.CONTROL to "⌃",
)

/** Keys the custom-shortcut builder offers for a Mac, with Mac key names. */
internal val MAC_CUSTOM_KEY_CHOICES: List<CustomKeyChoice> = buildList {
    for (ch in 'A'..'Z') add(CustomKeyChoice(ch.toString(), charToScan(ch)))
    for (ch in '0'..'9') add(CustomKeyChoice(ch.toString(), charToScan(ch)))
    for (n in 1..12) add(CustomKeyChoice("F$n", Scan.f(n)))
    add(CustomKeyChoice("Space", Scan.SPACE))
    add(CustomKeyChoice("Tab", Scan.TAB))
    add(CustomKeyChoice("↩", Scan.ENTER))
    add(CustomKeyChoice("Esc", Scan.ESC))
    add(CustomKeyChoice("⌫", Scan.BACKSPACE))
    add(CustomKeyChoice("⌦", Scan.DELETE))
    add(CustomKeyChoice("←", Scan.LEFT))
    add(CustomKeyChoice("↑", Scan.UP))
    add(CustomKeyChoice("↓", Scan.DOWN))
    add(CustomKeyChoice("→", Scan.RIGHT))
    add(CustomKeyChoice("PgUp", Scan.PGUP))
    add(CustomKeyChoice("PgDn", Scan.PGDN))
    add(CustomKeyChoice("Home", Scan.HOME))
    add(CustomKeyChoice("End", Scan.END))
    for (ch in ",./;'[]\\`-=") add(CustomKeyChoice(ch.toString(), charToScan(ch)))
}

// ---- Which bar the session uses, and where it is saved ----

/** One shortcut-bar keyset: its catalogue, defaults and saved order / custom keys. */
internal interface MorphKeySet {
    val catalogue: List<MorphShortcutDef>
    val defaultIds: List<String>
    fun loadCustomKeys(context: Context): List<MorphShortcutDef>
    fun saveCustomKeys(context: Context, keys: List<MorphShortcutDef>)
    fun loadOrder(context: Context, customKeys: List<MorphShortcutDef>): List<String>
    fun saveOrder(context: Context, order: List<String>)
}

/** A Windows host: exactly the existing [MorphKeyStore], keys and defaults. */
internal object WindowsMorphKeySet : MorphKeySet {
    override val catalogue: List<MorphShortcutDef> get() = ALL_MORPH_KEYS
    override val defaultIds: List<String> get() = DEFAULT_MORPH_KEY_IDS
    override fun loadCustomKeys(context: Context) = MorphKeyStore.loadCustomKeys(context)
    override fun saveCustomKeys(context: Context, keys: List<MorphShortcutDef>) = MorphKeyStore.saveCustomKeys(context, keys)
    override fun loadOrder(context: Context, customKeys: List<MorphShortcutDef>) = MorphKeyStore.loadOrder(context, customKeys)
    override fun saveOrder(context: Context, order: List<String>) = MorphKeyStore.saveOrder(context, order)
}

/** A Mac host: its own catalogue and its own saved order and custom keys (the PC ones are left alone). */
internal object MacMorphKeySet : MorphKeySet {
    private const val PREFS = "rc_fullscreen_capsule"
    const val KEY_ORDER = "p3m_sc_order_mac_v1"
    const val KEY_CUSTOM = "p3m_custom_keys_mac_v1"

    override val catalogue: List<MorphShortcutDef> get() = MAC_MORPH_KEYS
    override val defaultIds: List<String> get() = DEFAULT_MAC_MORPH_KEY_IDS

    override fun loadCustomKeys(context: Context): List<MorphShortcutDef> {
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
                    add(MorphShortcutDef(id = id, labelZh = label, labelEn = label, mods = mods, scan = scan, isCustom = true))
                }
            }
        }.getOrDefault(emptyList())
    }

    override fun saveCustomKeys(context: Context, keys: List<MorphShortcutDef>) {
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
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(KEY_CUSTOM, arr.toString()).apply()
    }

    override fun loadOrder(context: Context, customKeys: List<MorphShortcutDef>): List<String> {
        val raw = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(KEY_ORDER, null)
        return parseMacMorphOrder(raw, customKeys)
    }

    override fun saveOrder(context: Context, order: List<String>) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(KEY_ORDER, order.joinToString(",")).apply()
    }
}

/** Saved Mac bar order: known ids only, no duplicates, defaults when nothing is left. */
internal fun parseMacMorphOrder(raw: String?, customKeys: List<MorphShortcutDef> = emptyList()): List<String> {
    if (raw == null) return DEFAULT_MAC_MORPH_KEY_IDS
    val valid = (MAC_MORPH_KEYS + customKeys).map { it.id }.toSet()
    val parsed = raw.split(',').map { it.trim() }.filter { it in valid }.distinct()
    return parsed.ifEmpty { DEFAULT_MAC_MORPH_KEY_IDS }
}

internal fun morphKeySet(hostMac: Boolean): MorphKeySet = if (hostMac) MacMorphKeySet else WindowsMorphKeySet
