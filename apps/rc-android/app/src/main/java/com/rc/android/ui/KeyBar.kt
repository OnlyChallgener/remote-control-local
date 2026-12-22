package com.rc.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

internal enum class KeyBarModState { Off, Armed, Locked }

/** One key on the full PC keyboard. `mod` marks Ctrl/Alt/Shift/Win (sticky). */
internal data class K(
    val label: String,
    val scan: Int,
    val w: Float = 1f,
    val repeat: Boolean = false,
    val mod: Boolean = false,
    val caps: Boolean = false,
    val isLetter: Boolean = false,
    val shiftLabel: String? = null,
)

private fun letters(row: String, base: Int) = row.mapIndexed { i, c ->
    K(c.toString(), base + i, isLetter = true, shiftLabel = c.uppercase())
}

private val PcRows: List<List<K>> = listOf(
    listOf(K("Esc", Scan.ESC)) + (1..12).map { K("F$it", Scan.f(it)) } + K("Del", Scan.DELETE, repeat = true),
    listOf(K("`", 0x29, shiftLabel = "~")) +
        "1234567890".mapIndexed { i, c ->
            K(c.toString(), 0x02 + i, shiftLabel = ")!@#$%^&*(".let { s -> s[(i + 1) % 10].toString() })
        } +
        listOf(
            K("-", 0x0C, shiftLabel = "_"),
            K("=", 0x0D, shiftLabel = "+"),
            K("Bksp", Scan.BACKSPACE, w = 1.6f, repeat = true),
        ),
    listOf(K("Tab", Scan.TAB, w = 1.4f)) + letters("qwertyuiop", 0x10) +
        listOf(K("[", 0x1A, shiftLabel = "{"), K("]", 0x1B, shiftLabel = "}"), K("\\", 0x2B, w = 1.2f, shiftLabel = "|")),
    listOf(K("Caps", Scan.CAPS, w = 1.7f, caps = true)) + letters("asdfghjkl", 0x1E) +
        listOf(K(";", 0x27, shiftLabel = ":"), K("'", 0x28, shiftLabel = "\""), K("Enter", Scan.ENTER, w = 1.9f)),
    listOf(K("Shift", Scan.SHIFT, w = 2.4f, mod = true)) + letters("zxcvbnm", 0x2C) +
        listOf(
            K(",", 0x33, shiftLabel = "<"),
            K(".", 0x34, shiftLabel = ">"),
            K("/", 0x35, shiftLabel = "?"),
            K("↑", Scan.UP, w = 1.2f, repeat = true),
            K("Home", Scan.HOME),
        ),
    listOf(
        K("Ctrl", Scan.CTRL, w = 1.4f, mod = true),
        K("Win", Scan.WIN, w = 1.2f, mod = true),
        K("Alt", Scan.ALT, w = 1.2f, mod = true),
        K("Space", Scan.SPACE, w = 6.2f),
        K("←", Scan.LEFT, w = 1.2f, repeat = true),
        K("↓", Scan.DOWN, w = 1.2f, repeat = true),
        K("→", Scan.RIGHT, w = 1.2f, repeat = true),
        K("End", Scan.END),
    ),
)

/** Remote PC full keyboard panel. */
@Composable
internal fun RemoteKeyBar(
    compact: Boolean,
    modStates: Map<Int, KeyBarModState>,
    onToggleModifier: (Int) -> Unit,
    onKey: (Int) -> Unit,
    modifier: Modifier = Modifier,
    onCollapse: (() -> Unit)? = null,
    onModifierDown: ((Int) -> Long)? = null,
    onModifierUp: ((Int, Boolean, Long) -> Unit)? = null,
    macHost: Boolean = false,
) {
    val pcH = if (compact) 25.dp else 34.dp
    val gap = if (compact) 4.dp else 5.dp
    val shift = (modStates[Scan.SHIFT] ?: KeyBarModState.Off) != KeyBarModState.Off
    var capsOn by remember { mutableStateOf(false) }
    val currentOnKey by rememberUpdatedState(onKey)

    Box(modifier = modifier) {
        val shape = RoundedCornerShape(20.dp)
        Column(
                modifier = Modifier
                    .widthIn(max = 740.dp)
                    .fillMaxWidth()
                    .clip(shape)
                    .background(Color(0xEB16171C))
                    .border(0.75.dp, Color(0x29FFFFFF), shape)
                    .pointerInput(Unit) {
                        awaitEachGesture { awaitFirstDown(requireUnconsumed = false).consume() }
                    }
                    .padding(
                        start = if (compact) 8.dp else 6.dp,
                        end = if (compact) 8.dp else 6.dp,
                        top = if (compact) 5.dp else 7.dp,
                        bottom = if (compact) 5.dp else 7.dp,
                    ),
            ) {
                Column(
                    modifier = Modifier.fillMaxWidth(),
                    verticalArrangement = Arrangement.spacedBy(gap),
                ) {
                    (if (macHost) MacPcRows else PcRows).forEachIndexed { ri, row ->
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(if (ri == 0) 2.5.dp else 3.5.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            row.forEach { k ->
                                PcKey(
                                    k = k,
                                    height = pcH,
                                    shift = shift,
                                    capsOn = capsOn,
                                    modStates = modStates,
                                    onToggleModifier = onToggleModifier,
                                    onModifierDown = onModifierDown,
                                    onModifierUp = onModifierUp,
                                    onToggleCaps = {
                                        capsOn = !capsOn
                                        currentOnKey(Scan.CAPS)
                                    },
                                    onKey = currentOnKey,
                                )
                            }
                            if (ri == 0) {
                                Box(
                                    modifier = Modifier
                                        .padding(start = 4.dp, end = 2.dp)
                                        .width(1.dp)
                                        .height(pcH * 0.62f)
                                        .background(Color(0x33FFFFFF)),
                                )
                                Box(
                                    modifier = Modifier
                                        .width(24.dp)
                                        .height(pcH)
                                        .clip(RoundedCornerShape(7.dp))
                                        .background(Color(0x2EFF453A))
                                        .border(0.5.dp, Color(0x4DFF453A), RoundedCornerShape(7.dp))
                                        .clickable { onCollapse?.invoke() },
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(
                                        text = "×",
                                        color = Color(0xFFFF857D),
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.Bold,
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }

@Composable
private fun RowScope.PcKey(
    k: K,
    height: Dp,
    shift: Boolean,
    capsOn: Boolean,
    modStates: Map<Int, KeyBarModState>,
    onToggleModifier: (Int) -> Unit,
    onModifierDown: ((Int) -> Long)?,
    onModifierUp: ((Int, Boolean, Long) -> Unit)?,
    onToggleCaps: () -> Unit,
    onKey: (Int) -> Unit,
) {
    val st = when {
        k.mod -> modStates[k.scan] ?: KeyBarModState.Off
        k.caps && capsOn -> KeyBarModState.Armed
        else -> KeyBarModState.Off
    }
    val useShiftLabel = if (k.isLetter) (shift xor capsOn) else shift
    val label = if (useShiftLabel && k.shiftLabel != null) k.shiftLabel else k.label
    if (k.mod && onModifierDown != null && onModifierUp != null) {
        ModifierKeyCap(
            label = label,
            height = height,
            highlight = st,
            modifier = Modifier.weight(k.w),
            isLocked = { (modStates[k.scan] ?: KeyBarModState.Off) == KeyBarModState.Locked },
            onDown = { onModifierDown(k.scan) },
            onUp = { canceled, gesture -> onModifierUp(k.scan, canceled, gesture) },
        )
    } else {
        KeyCap(label, height, st, k.repeat, Modifier.weight(k.w)) {
            when {
                k.mod -> onToggleModifier(k.scan)
                k.caps -> onToggleCaps()
                else -> onKey(k.scan)
            }
        }
    }
}

/**
 * Modifier key cap (Shift / Ctrl / Alt / Win) supporting:
 * - Short tap: one-shot Armed (or Win Start Menu tap on Windows)
 * - Double tap within 380ms: haptic buzz + sticky Locked until next tap
 * - Hold + companion key/click: live two-handed chord, released on lift
 */
@Composable
private fun ModifierKeyCap(
    label: String,
    height: Dp,
    highlight: KeyBarModState,
    modifier: Modifier,
    isLocked: () -> Boolean,
    onDown: () -> Long,
    onUp: (canceled: Boolean, gesture: Long) -> Unit,
) {
    val hapticContext = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val currentIsLocked by rememberUpdatedState(isLocked)
    val currentOnDown by rememberUpdatedState(onDown)
    val currentOnUp by rememberUpdatedState(onUp)
    var pressed by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(7.dp)
    val bg = when {
        highlight == KeyBarModState.Locked -> Color.White
        highlight == KeyBarModState.Armed -> Color(0x47FFFFFF)
        pressed -> Color(0x3DFFFFFF)
        else -> Color(0x1AFFFFFF)
    }
    val borderColor = when {
        highlight == KeyBarModState.Locked -> Color.White
        highlight == KeyBarModState.Armed || pressed -> Color(0x66FFFFFF)
        else -> Color(0x1AFFFFFF)
    }
    val keyFontSp = when {
        height < 30.dp -> if (label.length >= 3) 8.5.sp else 10.sp
        label.length >= 3 -> 9.5.sp
        label.length == 2 -> 10.5.sp
        else -> 12.sp
    }
    Box(
        modifier = modifier
            .height(height)
            .clip(shape)
            .background(bg)
            .border(0.5.dp, borderColor, shape)
            .pointerInput(Unit) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false).consume()
                    pressed = true
                    playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                    val gesture = currentOnDown()
                    val up = try {
                        waitForUpOrCancellation()
                    } finally {
                        pressed = false
                    }
                    val wasLocked = currentIsLocked()
                    currentOnUp(up == null, gesture)
                    if (!wasLocked && currentIsLocked()) {
                        playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                    }
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = if (highlight == KeyBarModState.Locked) Color(0xFF111111) else Color.White,
            fontSize = keyFontSp,
            fontWeight = if (highlight != KeyBarModState.Off) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
            softWrap = false,
        )
    }
}

/**
 * A key that fires on press like a real keyboard and repeats while held when `repeat` is set.
 * It never takes input focus, so it does not disturb the phone keyboard.
 */
@Composable
private fun KeyCap(
    label: String,
    height: Dp,
    highlight: KeyBarModState,
    repeat: Boolean,
    modifier: Modifier,
    onPress: () -> Unit,
) {
    val hapticContext = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val scope = rememberCoroutineScope()
    val currentOnPress by rememberUpdatedState(onPress)
    var pressed by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(7.dp)
    val bg = when {
        highlight == KeyBarModState.Locked -> Color.White
        highlight == KeyBarModState.Armed -> Color(0x47FFFFFF)
        pressed -> Color(0x3DFFFFFF)
        else -> Color(0x1AFFFFFF)
    }
    val borderColor = when (highlight) {
        KeyBarModState.Locked -> Color.White
        KeyBarModState.Armed -> Color(0x66FFFFFF)
        KeyBarModState.Off -> Color(0x1AFFFFFF)
    }
    val keyFontSp = when {
        height < 30.dp -> if (label.length >= 3) 8.5.sp else 10.sp
        label.length >= 3 -> 9.5.sp
        label.length == 2 -> 10.5.sp
        else -> 12.sp
    }
    Box(
        modifier = modifier
            .height(height)
            .clip(shape)
            .background(bg)
            .border(0.5.dp, borderColor, shape)
            .pointerInput(repeat) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false).consume()
                    pressed = true
                    playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                    currentOnPress()
                    var job: Job? = null
                    if (repeat) {
                        job = scope.launch {
                            delay(KEY_REPEAT_INITIAL_DELAY_MS)
                            var step = 0
                            while (true) {
                                currentOnPress()
                                delay(keyRepeatIntervalMs(step))
                                step++
                            }
                        }
                    }
                    waitForUpOrCancellation()
                    job?.cancel()
                    pressed = false
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = if (highlight == KeyBarModState.Locked) Color(0xFF111111) else Color.White,
            fontSize = keyFontSp,
            fontWeight = if (highlight != KeyBarModState.Off) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
            softWrap = false,
        )
    }
}
