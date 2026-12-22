package com.rc.android.ui

import android.content.Context
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.os.SystemClock
import android.text.Editable
import android.text.InputType
import android.text.Selection
import android.text.TextWatcher
import android.util.TypedValue
import android.view.Gravity
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper
import android.view.inputmethod.InputMethodManager
import android.view.inputmethod.TextAttribute
import android.widget.EditText
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsAnimationCompat
import androidx.core.view.WindowInsetsCompat

/** Windows set-1 scan codes used by the key bar and the keyboard sink. */
internal object Scan {
    const val ESC = 0x01
    const val BACKSPACE = 0x0E
    const val TAB = 0x0F
    const val ENTER = 0x1C
    const val CTRL = 0x1D
    const val SHIFT = 0x2A
    const val ALT = 0x38
    const val SPACE = 0x39
    const val CAPS = 0x3A
    const val WIN = 0xE05B
    const val HOME = 0xE047
    const val UP = 0xE048
    const val PGUP = 0xE049
    const val LEFT = 0xE04B
    const val RIGHT = 0xE04D
    const val END = 0xE04F
    const val DOWN = 0xE050
    const val PGDN = 0xE051
    const val DELETE = 0xE053

    fun f(n: Int): Int = when (n) {
        in 1..10 -> 0x3A + n
        11 -> 0x57
        else -> 0x58
    }
}

private val LetterRows = listOf("qwertyuiop" to 0x10, "asdfghjkl" to 0x1E, "zxcvbnm" to 0x2C)

/**
 * US-layout scan code for a character typed while a sticky modifier is active,
 * so Ctrl + "c" from the phone keyboard becomes the real Ctrl+C key, not the text "c".
 * Returns 0 for characters without a key.
 */
internal fun charToScan(ch: Char): Int {
    val c = ch.lowercaseChar()
    for ((row, base) in LetterRows) {
        val i = row.indexOf(c)
        if (i >= 0) return base + i
    }
    if (c in '1'..'9') return 0x02 + (c - '1')
    return when (c) {
        '0' -> 0x0B
        '-' -> 0x0C
        '=' -> 0x0D
        '[' -> 0x1A
        ']' -> 0x1B
        ';' -> 0x27
        '\'' -> 0x28
        '`' -> 0x29
        '\\' -> 0x2B
        ',' -> 0x33
        '.' -> 0x34
        '/' -> 0x35
        ' ' -> Scan.SPACE
        '\n' -> Scan.ENTER
        '\t' -> Scan.TAB
        else -> 0
    }
}

internal const val MODIFIER_LOCK_WINDOW_MS = 380L
internal const val KEY_REPEAT_INITIAL_DELAY_MS = 320L

internal fun keyRepeatIntervalMs(step: Int): Long = (110L - step * 11L).coerceAtLeast(55L)

/**
 * Unified modifier state machine for Ctrl / Alt / Shift / Win:
 * - Short tap (< 380ms, no companion input):
 *     - Ctrl / Alt / Shift (and Mac ⌃):
 *         - Off -> Armed (zero wire packets; one-shot wraps next key or click).
 *         - Armed -> Locked when tapped again within [MODIFIER_LOCK_WINDOW_MS] (sends KeyDown;
 *           stays held until next tap or [releaseAll]).
 *         - Armed -> Off when tapped again after [MODIFIER_LOCK_WINDOW_MS] (zero wire packets).
 *         - Locked -> Off (sends KeyUp).
 *     - Win on Windows: Off -> atomic Win tap (opens Start Menu); Armed/Locked -> Off cleanly.
 * - Holding a modifier finger down never auto-locks:
 *     - With a companion key or pointer action: [promoteHeldModifiersForChord] sends KeyDown
 *       right before the companion input, stays held for repeated chords (e.g. Alt+Tabx3 or
 *       Ctrl+multi-click), and sends KeyUp + returns to Off on finger lift.
 *     - Held >= [MODIFIER_LOCK_WINDOW_MS] and lifted alone without companion input: cancels cleanly
 *       without locking (or opening Start Menu on Win).
 * - Mac host ([macHost]): Win is ⌃ Control there, so it behaves like Ctrl / Alt / Shift.
 */
internal class ModifierStateMachine(
    private val states: MutableMap<Int, KeyBarModState>,
    private val onSendKey: (scan: Int, down: Boolean) -> Unit,
    private val onTapKey: (scan: Int) -> Unit,
    private val onSendText: (text: String) -> Unit = {},
    private val macHost: () -> Boolean = { false },
    private val clockMs: () -> Long = { System.nanoTime() / 1_000_000L },
) {
    /** The Windows-only Win rules: a lone short tap opens Start; holding with a key fires a chord. */
    private fun isStartKey(scan: Int): Boolean = scan == Scan.WIN && !macHost()

    private val pressedModifiers = LinkedHashSet<Int>()
    private val chordActiveModifiers = LinkedHashSet<Int>()
    private val wireDownModifiers = LinkedHashSet<Int>()
    private val downAtMs = mutableMapOf<Int, Long>()
    private val armedAtMs = mutableMapOf<Int, Long>()
    private var gestureGeneration = 0L

    private fun ensureWireDown(scan: Int) {
        if (wireDownModifiers.add(scan)) {
            onSendKey(scan, true)
        }
    }

    private fun ensureWireUp(scan: Int) {
        if (wireDownModifiers.remove(scan)) {
            onSendKey(scan, false)
        }
    }

    fun hasActiveModifier(): Boolean =
        pressedModifiers.isNotEmpty() || states.values.any { it != KeyBarModState.Off }

    fun onModifierDown(scan: Int): Long {
        pressedModifiers.add(scan)
        chordActiveModifiers.remove(scan)
        downAtMs[scan] = clockMs()
        return gestureGeneration
    }

    /** Retained for call-site compatibility; holding a modifier no longer auto-locks. */
    fun onModifierLongPress(scan: Int, gesture: Long = gestureGeneration): Boolean = false

    fun onModifierUp(scan: Int, canceled: Boolean = false, gesture: Long = gestureGeneration) {
        if (gesture != gestureGeneration) return
        val wasPressed = pressedModifiers.remove(scan)
        val downAt = downAtMs.remove(scan)
        if (chordActiveModifiers.remove(scan)) {
            ensureWireUp(scan)
            armedAtMs.remove(scan)
            states[scan] = KeyBarModState.Off
            return
        }
        if (!wasPressed || canceled) return

        val now = clockMs()
        val heldMs = if (downAt != null) (now - downAt).coerceAtLeast(0L) else 0L
        val isLongHold = heldMs >= MODIFIER_LOCK_WINDOW_MS

        val prev = states[scan] ?: KeyBarModState.Off
        if (isStartKey(scan)) {
            when (prev) {
                KeyBarModState.Off -> {
                    if (!isLongHold) onTapKey(Scan.WIN)
                }
                KeyBarModState.Armed -> {
                    armedAtMs.remove(scan)
                    states[scan] = KeyBarModState.Off
                }
                KeyBarModState.Locked -> {
                    ensureWireUp(scan)
                    armedAtMs.remove(scan)
                    states[scan] = KeyBarModState.Off
                }
            }
        } else {
            when (prev) {
                KeyBarModState.Off -> {
                    if (!isLongHold) {
                        states[scan] = KeyBarModState.Armed
                        armedAtMs[scan] = now
                    }
                }
                KeyBarModState.Armed -> {
                    val lastArmed = armedAtMs.remove(scan)
                    val withinWindow = !isLongHold && lastArmed != null && (now - lastArmed) <= MODIFIER_LOCK_WINDOW_MS
                    if (withinWindow) {
                        states[scan] = KeyBarModState.Locked
                        ensureWireDown(scan)
                    } else {
                        states[scan] = KeyBarModState.Off
                    }
                }
                KeyBarModState.Locked -> {
                    ensureWireUp(scan)
                    armedAtMs.remove(scan)
                    states[scan] = KeyBarModState.Off
                }
            }
        }
    }

    /**
     * Promotes any currently held modifier fingers into active Hold-Chord state and sends their
     * KeyDown immediately before a companion key or mouse event.
     */
    fun promoteHeldModifiersForChord() {
        for (scan in pressedModifiers.toList()) {
            chordActiveModifiers.add(scan)
            if (states[scan] != KeyBarModState.Locked) {
                states[scan] = KeyBarModState.Armed
            }
            ensureWireDown(scan)
        }
    }

    /** Atomically fires a single key wrapped in any Armed modifiers, preserving Locked/HoldChord mods. */
    fun fireKey(scan: Int) {
        promoteHeldModifiersForChord()
        val armedToWrap = states.entries
            .filter { it.value == KeyBarModState.Armed && it.key !in wireDownModifiers }
            .map { it.key }
        for (m in armedToWrap) onSendKey(m, true)
        onTapKey(scan)
        for (m in armedToWrap.asReversed()) onSendKey(m, false)
        clearUnheldArmed()
    }

    /** Atomically fires a shortcut chord (e.g. Ctrl+C, Ctrl+Shift+Esc) while respecting active mods. */
    fun fireChord(mods: List<Int>, scan: Int) {
        promoteHeldModifiersForChord()
        val armedToWrap = states.entries
            .filter { it.value == KeyBarModState.Armed && it.key !in wireDownModifiers && it.key !in mods }
            .map { it.key }
        val chordModsToWrap = mods.filter { it !in wireDownModifiers }
        val allToWrap = armedToWrap + chordModsToWrap
        for (m in allToWrap) onSendKey(m, true)
        onTapKey(scan)
        for (m in allToWrap.asReversed()) onSendKey(m, false)
        clearUnheldArmed()
    }

    /** Fires ASCII text as chord keys while modifiers are active, then clears Armed modifiers. */
    fun fireModifierChordText(text: String) {
        promoteHeldModifiersForChord()
        val armedToWrap = states.entries
            .filter { it.value == KeyBarModState.Armed && it.key !in wireDownModifiers }
            .map { it.key }
        for (m in armedToWrap) onSendKey(m, true)
        for (ch in text) {
            val scan = charToScan(ch)
            if (scan != 0) onTapKey(scan) else onSendText(ch.toString())
        }
        for (m in armedToWrap.asReversed()) onSendKey(m, false)
        clearUnheldArmed()
    }

    /** Clears one-shot Armed modifiers (zero wire packets since Armed never sent KeyDown). */
    fun releaseArmed() {
        clearUnheldArmed()
    }

    private fun clearUnheldArmed() {
        val toClear = states.entries
            .filter { it.value == KeyBarModState.Armed && it.key !in chordActiveModifiers && it.key !in wireDownModifiers }
            .map { it.key }
        for (m in toClear) {
            armedAtMs.remove(m)
            states[m] = KeyBarModState.Off
        }
    }

    /** Releases every modifier currently held on the wire and resets all UI states to Off. */
    fun releaseAll() {
        for (scan in wireDownModifiers.toList()) {
            onSendKey(scan, false)
        }
        resetAfterGlobalRelease()
    }

    /** The global ReleaseAll handles the wire state. Forget old fingers and locks without sending KeyUp. */
    fun resetAfterGlobalRelease() {
        // A delayed callback from either keyboard bar must not act on a new press of the same key.
        gestureGeneration++
        wireDownModifiers.clear()
        pressedModifiers.clear()
        chordActiveModifiers.clear()
        downAtMs.clear()
        armedAtMs.clear()
        for (scan in states.keys.toList()) {
            states[scan] = KeyBarModState.Off
        }
    }
}

/** Half-open UTF-16 deletion span `[start, end)` inside the local composing buffer. */
internal data class DraftDeleteSpan(val start: Int, val end: Int)

/**
 * Whether `Activity.dispatchKeyEvent` should intercept a hardware keyboard event and send it
 * straight to the remote PC. Soft-keyboard / IME synthesized key events (`FLAG_SOFT_KEYBOARD`,
 * `deviceId <= 0`, or non-keyboard sources) and any event while a local `EditText` (such as
 * `RemoteDirectImeView`) has focus must never be hijacked.
 */
internal fun shouldForwardHardwareKeyToRemote(
    isFullscreen: Boolean,
    editTextFocused: Boolean,
    deviceId: Int,
    hasDevice: Boolean,
    isVirtualDevice: Boolean,
    isKeyboardSource: Boolean,
    flags: Int,
    keyCode: Int,
    isAlphabeticOrExternal: Boolean = true,
): Boolean {
    if (!isFullscreen || editTextFocused) return false
    if (deviceId <= 0 || !hasDevice || isVirtualDevice || !isKeyboardSource || !isAlphabeticOrExternal) return false
    if ((flags and KeyEvent.FLAG_SOFT_KEYBOARD) != 0) return false
    return keyCode != KeyEvent.KEYCODE_VOLUME_UP &&
        keyCode != KeyEvent.KEYCODE_VOLUME_DOWN
}

/**
 * Computes the UTF-16 `[start, end)` range to remove inside a non-empty composing buffer on
 * Backspace (`forward = false`) or Forward-Delete (`forward = true`), or `null` if nothing
 * can be deleted.
 *
 * - Deletes the active selection if `rawSelStart != rawSelEnd`.
 * - Falls back to deleting from the end/start if selection indices are invalid (`< 0`).
 * - Steps by full Unicode code points so surrogate pairs (emoji) are deleted cleanly.
 */
internal fun computeDraftDeleteRange(
    text: CharSequence,
    rawSelStart: Int,
    rawSelEnd: Int,
    forward: Boolean,
): DraftDeleteSpan? {
    val len = text.length
    if (len == 0) return null
    val hasValidSel = rawSelStart in 0..len && rawSelEnd in 0..len
    if (hasValidSel) {
        val start = minOf(rawSelStart, rawSelEnd)
        val end = maxOf(rawSelStart, rawSelEnd)
        if (end > start) return DraftDeleteSpan(start, end)
        return if (forward) {
            if (start >= len) null else DraftDeleteSpan(start, Character.offsetByCodePoints(text, start, 1))
        } else {
            if (start <= 0) null else DraftDeleteSpan(Character.offsetByCodePoints(text, start, -1), start)
        }
    }
    return if (forward) {
        DraftDeleteSpan(0, Character.offsetByCodePoints(text, 0, 1))
    } else {
        DraftDeleteSpan(Character.offsetByCodePoints(text, len, -1), len)
    }
}

/**
 * If an IME calls `deleteSurroundingText(before, after)` while text is selected (e.g. OEM IMEs
 * pressing Backspace with `"12#"` highlighted), Android's `BaseInputConnection` only deletes
 * characters outside the selection (doing nothing when `selectionStart == 0`). Returns the
 * selected `[start, end)` span to delete instead, or `null` to let the standard implementation run.
 */
internal fun selectedRangeForDeleteSurrounding(
    textLength: Int,
    rawSelStart: Int,
    rawSelEnd: Int,
    beforeLength: Int,
    afterLength: Int,
): DraftDeleteSpan? {
    if (textLength <= 0 || (beforeLength <= 0 && afterLength <= 0)) return null
    if (rawSelStart !in 0..textLength || rawSelEnd !in 0..textLength) return null
    val start = minOf(rawSelStart, rawSelEnd)
    val end = maxOf(rawSelStart, rawSelEnd)
    return if (end > start) DraftDeleteSpan(start, end) else null
}

/** Only the latest InputConnection may reach the editor. Posted work also belongs to a route. */
internal class DirectImeConnections {
    var generation = 0L
        private set
    private var retire: (() -> Unit)? = null
    val connected get() = retire != null

    fun replace(next: (() -> Unit)?) {
        val old = retire
        retire = next
        old?.invoke()
    }

    fun discard() {
        generation++
        replace(null)
    }

    fun runIfCurrent(captured: Long, action: () -> Unit) {
        if (captured == generation) action()
    }
}

internal fun shouldSkipRedundantDirectImeShow(
    imeVisible: Boolean,
    hasLiveConnection: Boolean,
): Boolean = imeVisible && hasLiveConnection

internal fun shouldForwardDraftEmptyBackspace(
    textLength: Int,
    composingStart: Int,
    composingEnd: Int,
): Boolean = textLength == 0 && composingStart < 0 && composingEnd < 0

/**
 * Zero-draft invisible IME sink (P2.3).
 *
 * Hosts Android's native IME `InputConnection` without showing any intermediate draft box:
 * - While the user is composing (e.g. Chinese pinyin candidates), the IME keeps its composing
 *   span inside the hidden buffer so the native candidate strip works smoothly.
 * - The instant text is committed (`commitText` or `finishComposingText`), it is forwarded
 *   directly to the remote PC and the hidden buffer is cleared.
 * - Backspace, Delete, Enter, Escape, and Tab go straight to the remote PC whenever no active
 *   IME composition is in progress.
 * - When a sticky modifier (Ctrl / Alt / Shift / Win) is armed or locked, single ASCII keys
 *   are routed through `onModifierChordText` so shortcuts like Ctrl+C work from the phone IME.
 */
internal class RemoteDirectImeView(context: Context) : EditText(context) {
    interface Listener {
        /** Sends committed text straight to the remote PC, optionally followed by Enter. */
        fun onCommitText(text: String, withEnter: Boolean = false)

        /** Sends a single hardware key scan code to the remote PC. */
        fun onKey(scan: Int)

        /** Sends typed text as modifier chord keys while Ctrl/Alt/Win/Shift is armed. */
        fun onModifierChordText(text: String)

        /** True while a sticky modifier (Ctrl / Alt / Win / Shift) is active. */
        fun modifierActive(): Boolean

        /** Called on frame 0 when the system IME hide animation starts. */
        fun onImeHideAnimationStart() {}

        /** Called on frame 0 when Back is pressed while the soft IME is active. */
        fun onBackPressedPreIme() {}
    }

    private var rawListener: Listener? = null
    var listener: Listener?
        get() = if (acceptsInput()) rawListener else null
        set(value) {
            rawListener = value
        }
    var acceptsInput: () -> Boolean = { true }
    private val imm = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
    private var lastImeEnterMs = 0L
    private val icGeneration = DirectImeConnections()
    // A retired wrapper, including platform overloads we don't override, has no live editable
    // or key destination. Never retarget it to the next field's connection.
    private val retiredInput = object : BaseInputConnection(View(context), true) {
        override fun getEditable(): Editable? = null
        override fun sendKeyEvent(event: KeyEvent): Boolean = false
    }

    init {
        background = null
        setTextColor(Color.TRANSPARENT)
        setHintTextColor(Color.TRANSPARENT)
        highlightColor = Color.TRANSPARENT
        isCursorVisible = false
        setSingleLine(true)
        maxLines = 1
        setPadding(0, 0, 0, 0)
        alpha = 0f
        isFocusable = true
        isFocusableInTouchMode = true
        inputType = InputType.TYPE_CLASS_TEXT
        imeOptions = EditorInfo.IME_ACTION_NONE or
            EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_FLAG_NO_FULLSCREEN

        setOnFocusChangeListener { _, hasFocus ->
            if (!hasFocus) discardComposing(restartIme = false)
        }

        setOnEditorActionListener { _, actionId, event ->
            val isAction = actionId == EditorInfo.IME_ACTION_SEND ||
                actionId == EditorInfo.IME_ACTION_DONE ||
                actionId == EditorInfo.IME_ACTION_GO ||
                actionId == EditorInfo.IME_ACTION_NEXT ||
                actionId == EditorInfo.IME_ACTION_SEARCH ||
                (actionId == EditorInfo.IME_NULL && (event == null || event.action == KeyEvent.ACTION_DOWN))
            if (isAction) {
                flushPendingAndEnter(fromIme = true)
                true
            } else {
                false
            }
        }

        ViewCompat.setWindowInsetsAnimationCallback(
            this,
            object : WindowInsetsAnimationCompat.Callback(DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
                override fun onStart(
                    animation: WindowInsetsAnimationCompat,
                    bounds: WindowInsetsAnimationCompat.BoundsCompat,
                ): WindowInsetsAnimationCompat.BoundsCompat {
                    if ((animation.typeMask and WindowInsetsCompat.Type.ime()) != 0 &&
                        ViewCompat.getRootWindowInsets(this@RemoteDirectImeView)
                            ?.isVisible(WindowInsetsCompat.Type.ime()) == false
                    ) {
                        rawListener?.onImeHideAnimationStart()
                    }
                    return bounds
                }

                override fun onProgress(
                    insets: WindowInsetsCompat,
                    runningAnimations: MutableList<WindowInsetsAnimationCompat>,
                ): WindowInsetsCompat = insets
            },
        )
    }

    private fun deleteComposingLocally(forward: Boolean): Boolean {
        val e = editableText ?: return false
        val span = computeDraftDeleteRange(
            text = e,
            rawSelStart = Selection.getSelectionStart(e),
            rawSelEnd = Selection.getSelectionEnd(e),
            forward = forward,
        ) ?: return false
        e.delete(span.start, span.end)
        return true
    }

    private fun flushPendingAndEnter(fromIme: Boolean) {
        if (!acceptsInput()) return
        if (fromIme) {
            val now = SystemClock.uptimeMillis()
            if (now - lastImeEnterMs < 70L) return
            lastImeEnterMs = now
        }
        val pending = editableText?.toString().orEmpty()
        if (pending.isNotEmpty()) {
            editableText?.clear()
            imm.restartInput(this)
            listener?.onCommitText(pending, withEnter = true)
        } else {
            listener?.onKey(Scan.ENTER)
        }
    }

    private fun clearComposition() {
        val buffer = editableText
        BaseInputConnection.removeComposingSpans(buffer)
        buffer.clear()
        Selection.setSelection(buffer, 0)
    }

    val hasLiveConnection: Boolean
        get() = icGeneration.connected

    fun discardComposing(restartIme: Boolean = true) {
        icGeneration.discard()
        clearComposition()
        lastImeEnterMs = 0L
        if (restartIme && isAttachedToWindow && hasWindowFocus() && hasFocus() && acceptsInput()) {
            imm.restartInput(this)
        }
    }

    fun showKeyboard() {
        if (!isAttachedToWindow || !hasWindowFocus() || !acceptsInput()) return
        isFocusable = true
        isFocusableInTouchMode = true
        if (!requestFocus()) return
        if (!icGeneration.connected) imm.restartInput(this)
        val controller = ViewCompat.getWindowInsetsController(this)
        if (controller != null) {
            controller.show(WindowInsetsCompat.Type.ime())
        } else {
            val generation = icGeneration.generation
            post {
                icGeneration.runIfCurrent(generation) {
                    if (isAttachedToWindow && hasWindowFocus() && hasFocus() && acceptsInput()) {
                        imm.showSoftInput(this, 0)
                    }
                }
            }
        }
    }

    fun releaseFocus() {
        isFocusableInTouchMode = false
        isFocusable = false
        if (hasFocus()) clearFocus()
    }

    fun hideKeyboard() {
        val wasFocused = hasFocus()
        isFocusableInTouchMode = false
        isFocusable = false
        if (!wasFocused) return
        ViewCompat.getWindowInsetsController(this)?.hide(WindowInsetsCompat.Type.ime())
            ?: imm.hideSoftInputFromWindow(windowToken, 0)
        clearFocus()
    }

    override fun onKeyPreIme(keyCode: Int, event: KeyEvent?): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK && acceptsInput() && event != null && !event.isCanceled) {
            when (event.action) {
                KeyEvent.ACTION_DOWN -> return true
                KeyEvent.ACTION_UP -> {
                    listener?.onBackPressedPreIme()
                    return true
                }
            }
        }
        return super.onKeyPreIme(keyCode, event)
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        if (!acceptsInput()) return false
        when (keyCode) {
            KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> {
                flushPendingAndEnter(fromIme = true)
                return true
            }
            KeyEvent.KEYCODE_DEL -> {
                if (editableText.isNullOrEmpty()) {
                    listener?.onKey(Scan.BACKSPACE)
                } else {
                    deleteComposingLocally(forward = false)
                }
                return true
            }
            KeyEvent.KEYCODE_FORWARD_DEL -> {
                if (editableText.isNullOrEmpty()) {
                    listener?.onKey(Scan.DELETE)
                } else {
                    deleteComposingLocally(forward = true)
                }
                return true
            }
            KeyEvent.KEYCODE_ESCAPE -> {
                listener?.onKey(Scan.ESC)
                return true
            }
            KeyEvent.KEYCODE_TAB -> {
                listener?.onKey(Scan.TAB)
                return true
            }
        }
        return super.onKeyDown(keyCode, event)
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        icGeneration.replace(null)
        if (!acceptsInput()) return null
        val base = super.onCreateInputConnection(outAttrs) ?: return null
        var active = true
        val restartIfActive = Runnable { if (active) imm.restartInput(this) }
        outAttrs.imeOptions = (outAttrs.imeOptions and EditorInfo.IME_MASK_ACTION.inv()) or
            EditorInfo.IME_ACTION_NONE or
            EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_FLAG_NO_FULLSCREEN
        val sink = object : InputConnectionWrapper(base, false) {
            private var consumedLocalDeleteDown = false

            private fun handleDeleteSurrounding(
                beforeLength: Int,
                afterLength: Int,
                fallback: () -> Boolean,
            ): Boolean {
                if (editableText.isNullOrEmpty()) {
                    repeat(beforeLength.coerceIn(0, 64)) { listener?.onKey(Scan.BACKSPACE) }
                    repeat(afterLength.coerceIn(0, 64)) { listener?.onKey(Scan.DELETE) }
                    return true
                }
                val e = editableText
                if (e != null) {
                    val selStart = Selection.getSelectionStart(e)
                    val selEnd = Selection.getSelectionEnd(e)
                    val selSpan = selectedRangeForDeleteSurrounding(
                        textLength = e.length,
                        rawSelStart = selStart,
                        rawSelEnd = selEnd,
                        beforeLength = beforeLength,
                        afterLength = afterLength,
                    )
                    if (selSpan != null) {
                        beginBatchEdit()
                        try {
                            e.delete(selSpan.start, selSpan.end)
                        } finally {
                            endBatchEdit()
                        }
                        return true
                    }
                    if (selStart !in 0..e.length || selEnd !in 0..e.length) {
                        Selection.setSelection(e, e.length)
                    }
                }
                return fallback()
            }

            private fun deleteInBufferBatched(forward: Boolean) {
                beginBatchEdit()
                try {
                    deleteComposingLocally(forward)
                } finally {
                    endBatchEdit()
                }
            }

            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean =
                handleDeleteSurrounding(beforeLength, afterLength) {
                    super.deleteSurroundingText(beforeLength, afterLength)
                }

            override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean =
                handleDeleteSurrounding(beforeLength, afterLength) {
                    super.deleteSurroundingTextInCodePoints(beforeLength, afterLength)
                }

            override fun commitText(txt: CharSequence, newCursorPosition: Int, attr: TextAttribute?): Boolean =
                commitText(txt, newCursorPosition)

            override fun setComposingText(txt: CharSequence, newCursorPosition: Int, attr: TextAttribute?): Boolean =
                setComposingText(txt, newCursorPosition)

            override fun commitText(txt: CharSequence?, newCursorPosition: Int): Boolean {
                val l = listener ?: return super.commitText(txt, newCursorPosition)
                val committed = txt?.toString().orEmpty()
                // Clear any active composing span so text never accumulates in the hidden buffer.
                beginBatchEdit()
                try {
                    clearComposition()
                } finally {
                    endBatchEdit()
                }
                imm.updateSelection(this@RemoteDirectImeView, 0, 0, -1, -1)
                if (committed.isNotEmpty()) {
                    if (l.modifierActive()) {
                        l.onModifierChordText(committed)
                        post(restartIfActive)
                    } else {
                        l.onCommitText(committed, withEnter = false)
                    }
                }
                return true
            }

            override fun finishComposingText(): Boolean {
                val res = super.finishComposingText()
                val l = listener
                val pending = editableText?.toString().orEmpty()
                if (l != null && pending.isNotEmpty()) {
                    beginBatchEdit()
                    try {
                        clearComposition()
                    } finally {
                        endBatchEdit()
                    }
                    imm.updateSelection(this@RemoteDirectImeView, 0, 0, -1, -1)
                    if (l.modifierActive()) {
                        l.onModifierChordText(pending)
                    } else {
                        l.onCommitText(pending, withEnter = false)
                    }
                }
                return res
            }

            override fun setComposingText(txt: CharSequence?, newCursorPosition: Int): Boolean {
                val l = listener
                if (l != null && l.modifierActive() && editableText.isNullOrEmpty() && txt != null && txt.length == 1 && txt[0].code < 128) {
                    l.onModifierChordText(txt.toString())
                    post(restartIfActive)
                    return true
                }
                return super.setComposingText(txt, newCursorPosition)
            }

            override fun sendKeyEvent(event: KeyEvent): Boolean {
                when (event.keyCode) {
                    KeyEvent.KEYCODE_DEL -> {
                        if (event.action == KeyEvent.ACTION_DOWN) {
                            if (!editableText.isNullOrEmpty()) {
                                consumedLocalDeleteDown = true
                                deleteInBufferBatched(forward = false)
                            } else if (!consumedLocalDeleteDown || event.repeatCount == 0) {
                                consumedLocalDeleteDown = false
                                listener?.onKey(Scan.BACKSPACE)
                            }
                        } else if (event.action == KeyEvent.ACTION_UP) {
                            consumedLocalDeleteDown = false
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_FORWARD_DEL -> {
                        if (event.action == KeyEvent.ACTION_DOWN) {
                            if (!editableText.isNullOrEmpty()) {
                                consumedLocalDeleteDown = true
                                deleteInBufferBatched(forward = true)
                            } else if (!consumedLocalDeleteDown || event.repeatCount == 0) {
                                consumedLocalDeleteDown = false
                                listener?.onKey(Scan.DELETE)
                            }
                        } else if (event.action == KeyEvent.ACTION_UP) {
                            consumedLocalDeleteDown = false
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> {
                        if (event.action == KeyEvent.ACTION_DOWN) {
                            flushPendingAndEnter(fromIme = true)
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_ESCAPE -> {
                        if (event.action == KeyEvent.ACTION_DOWN) {
                            listener?.onKey(Scan.ESC)
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_TAB -> {
                        if (event.action == KeyEvent.ACTION_DOWN) {
                            listener?.onKey(Scan.TAB)
                        }
                        return true
                    }
                }
                return super.sendKeyEvent(event)
            }
        }
        return InputConnectionWrapper(sink, true).also { wrapper ->
            icGeneration.replace {
                active = false
                wrapper.setTarget(retiredInput)
                base.closeConnection()
            }
        }
    }
}

/**
 * Native multiline draft EditText sharing the same Android View focus hierarchy as
 * [RemoteDirectImeView]. Keeping both Draft and Direct editors on Android's native View/IMM stack
 * lets focus transfer atomically in `InputMethodManager.startInputInner()` without Compose's
 * deferred `TextInputServiceAndroid.stopInput()` closing the window IME.
 */
internal class MorphDraftEditText(context: Context) : EditText(context) {
    var onTextChangedCallback: (String) -> Unit = {}
    var onFocusChangedCallback: (Boolean) -> Unit = {}
    var onEmptyBackspaceCallback: () -> Unit = {}
    var onBackPressedPreImeCallback: () -> Unit = {}
    var onLineCountChangedCallback: (Int) -> Unit = {}

    private val imm = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
    private var suppressTextWatcher = false
    private var lastReportedLineCount = 1

    init {
        background = null
        setPadding(0, 0, 0, 0)
        setTextColor(Color.WHITE)
        includeFontPadding = false
        gravity = Gravity.CENTER_VERTICAL or Gravity.START
        isVerticalScrollBarEnabled = false
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE
        imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN
        val cursorWidthPx = (1.5f * resources.displayMetrics.density).toInt().coerceAtLeast(2)
        textCursorDrawable = GradientDrawable().apply {
            setColor(0xFFF5F5F7.toInt())
            setSize(cursorWidthPx, 0)
        }

        setOnFocusChangeListener { _, hasFocus ->
            onFocusChangedCallback(hasFocus)
        }

        addTextChangedListener(
            object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
                override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit
                override fun afterTextChanged(s: Editable?) {
                    if (!suppressTextWatcher) {
                        onTextChangedCallback(s?.toString().orEmpty())
                    }
                    post { reportLineCount() }
                }
            },
        )

        addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ ->
            reportLineCount()
        }
    }

    private fun reportLineCount() {
        val count = lineCount.coerceAtLeast(1)
        if (count != lastReportedLineCount) {
            lastReportedLineCount = count
            onLineCountChangedCallback(count)
        }
    }

    private fun isBufferEmptyWithoutComposing(): Boolean {
        val e = editableText ?: return true
        return shouldForwardDraftEmptyBackspace(
            textLength = e.length,
            composingStart = BaseInputConnection.getComposingSpanStart(e),
            composingEnd = BaseInputConnection.getComposingSpanEnd(e),
        )
    }

    fun applyTypography(textSizeSp: Float, lineHeightSp: Float, maxLinesCount: Int) {
        val targetTextPx = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, textSizeSp, resources.displayMetrics)
        if (kotlin.math.abs(textSize - targetTextPx) > 0.5f) {
            setTextSize(TypedValue.COMPLEX_UNIT_SP, textSizeSp)
        }
        val targetLinePx = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, lineHeightSp, resources.displayMetrics).toInt()
        if (lineHeight != targetLinePx && targetLinePx > 0) {
            lineHeight = targetLinePx
        }
        if (maxLines != maxLinesCount) {
            maxLines = maxLinesCount
            post { reportLineCount() }
        }
    }

    fun syncText(text: String) {
        if (editableText?.toString() == text) return
        suppressTextWatcher = true
        try {
            setText(text)
            setSelection(text.length)
        } finally {
            suppressTextWatcher = false
        }
        post { reportLineCount() }
    }

    fun showKeyboard() {
        if (!isAttachedToWindow || !hasWindowFocus()) return
        isFocusable = true
        isFocusableInTouchMode = true
        if (!requestFocus()) return
        ViewCompat.getWindowInsetsController(this)?.show(WindowInsetsCompat.Type.ime())
            ?: imm.showSoftInput(this, 0)
    }

    fun hideKeyboard() {
        if (!hasFocus()) return
        ViewCompat.getWindowInsetsController(this)?.hide(WindowInsetsCompat.Type.ime())
            ?: imm.hideSoftInputFromWindow(windowToken, 0)
        clearFocus()
    }

    override fun onKeyPreIme(keyCode: Int, event: KeyEvent?): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK && event != null && !event.isCanceled) {
            when (event.action) {
                KeyEvent.ACTION_DOWN -> return true
                KeyEvent.ACTION_UP -> {
                    onBackPressedPreImeCallback()
                    return true
                }
            }
        }
        return super.onKeyPreIme(keyCode, event)
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        if (keyCode == KeyEvent.KEYCODE_DEL && isBufferEmptyWithoutComposing()) {
            onEmptyBackspaceCallback()
            return true
        }
        return super.onKeyDown(keyCode, event)
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        val base = super.onCreateInputConnection(outAttrs) ?: return null
        outAttrs.imeOptions = outAttrs.imeOptions or
            EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_FLAG_NO_FULLSCREEN
        return object : InputConnectionWrapper(base, false) {
            private var consumedEmptyDeleteDown = false

            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                if (beforeLength > 0 && isBufferEmptyWithoutComposing()) {
                    repeat(beforeLength.coerceIn(0, 64)) { onEmptyBackspaceCallback() }
                    return true
                }
                return super.deleteSurroundingText(beforeLength, afterLength)
            }

            override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean {
                if (beforeLength > 0 && isBufferEmptyWithoutComposing()) {
                    repeat(beforeLength.coerceIn(0, 64)) { onEmptyBackspaceCallback() }
                    return true
                }
                return super.deleteSurroundingTextInCodePoints(beforeLength, afterLength)
            }

            override fun sendKeyEvent(event: KeyEvent): Boolean {
                if (event.keyCode == KeyEvent.KEYCODE_DEL) {
                    when (event.action) {
                        KeyEvent.ACTION_DOWN -> {
                            if (isBufferEmptyWithoutComposing()) {
                                consumedEmptyDeleteDown = true
                                onEmptyBackspaceCallback()
                                return true
                            }
                            consumedEmptyDeleteDown = false
                        }
                        KeyEvent.ACTION_UP -> {
                            if (consumedEmptyDeleteDown) {
                                consumedEmptyDeleteDown = false
                                return true
                            }
                        }
                    }
                }
                return super.sendKeyEvent(event)
            }
        }
    }
}
