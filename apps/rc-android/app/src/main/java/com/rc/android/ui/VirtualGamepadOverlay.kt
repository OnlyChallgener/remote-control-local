package com.rc.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.structuralEqualityPolicy
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.input.ControlPlacement
import com.rc.android.input.GamepadControlId
import com.rc.android.input.GamepadNormalizer
import com.rc.android.input.VirtualGamepadHaptics
import com.rc.android.input.VirtualGamepadLayoutConfig
import com.rc.android.model.GDRIVER_FAILED
import com.rc.android.model.HapticLevel
import com.rc.android.model.GDRIVER_INSTALLED
import com.rc.android.model.GDRIVER_INSTALLING
import com.rc.android.model.GDRIVER_UNKNOWN
import com.rc.android.model.GP_A
import com.rc.android.model.GP_B
import com.rc.android.model.GP_BACK
import com.rc.android.model.GP_DPAD_DOWN
import com.rc.android.model.GP_DPAD_LEFT
import com.rc.android.model.GP_DPAD_RIGHT
import com.rc.android.model.GP_DPAD_UP
import com.rc.android.model.GP_LB
import com.rc.android.model.GP_LTHUMB
import com.rc.android.model.GP_RB
import com.rc.android.model.GP_RTHUMB
import com.rc.android.model.GP_START
import com.rc.android.model.GP_X
import com.rc.android.model.GP_Y
import kotlin.math.hypot
import kotlin.math.roundToInt

private val editorGuideDash = PathEffect.dashPathEffect(floatArrayOf(10f, 10f), 0f)

private class GamepadAxes {
    var lx = 0
    var ly = 0
    var rx = 0
    var ry = 0
}

/**
 * Ergonomic, customizable Jetpack Compose virtual Xbox 360 gamepad overlay.
 *
 * - Supports full dual-stick + D-Pad + ABXY + LT/LB/RB/RT + BACK/START + optional L3/R3.
 * - Independent auto-saved portrait & landscape layouts with drag-to-move, per-control scale,
 *   per-control show/hide, global opacity, and subtle haptic feedback.
 * - Outputs directly into the shared `GamepadState` pipeline (`slot = 0`, `activeMask = 1`).
 */
@Composable
fun VirtualGamepadOverlay(
    onStateChange: (buttons: Int, lt: Int, rt: Int, lx: Int, ly: Int, rx: Int, ry: Int) -> Unit,
    editing: Boolean,
    onEditingChange: (Boolean) -> Unit,
    layout: VirtualGamepadLayoutConfig,
    onLayoutChange: (VirtualGamepadLayoutConfig) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val s = RcL10n.current
    val isZh = s.btnInstallGamepadDriver.any { it.code > 127 }

    val compactLayout = LocalConfiguration.current.screenWidthDp < 560
    var draft by remember(compactLayout, layout) { mutableStateOf(layout) }
    var pending by remember(compactLayout, layout) { mutableStateOf(false) }

    fun previewLayout(next: VirtualGamepadLayoutConfig) {
        draft = next
        pending = true
    }

    fun commitLayout() {
        if (pending) {
            pending = false
            onLayoutChange(draft)
        }
    }

    val latestEmit by rememberUpdatedState(onStateChange)
    var buttons by remember { mutableIntStateOf(0) }
    var lt by remember { mutableIntStateOf(0) }
    var rt by remember { mutableIntStateOf(0) }
    val axes = remember { GamepadAxes() }

    var selectedControl by remember { mutableStateOf(GamepadControlId.LEFT_STICK) }
    var testing by remember { mutableStateOf(false) }
    val editDragMode = editing && !testing

    DisposableEffect(compactLayout, editDragMode, layout) {
        onDispose { commitLayout() }
    }

    fun emitNow(
        b: Int = buttons,
        lTrig: Int = lt,
        rTrig: Int = rt,
        stickLX: Int = axes.lx,
        stickLY: Int = axes.ly,
        stickRX: Int = axes.rx,
        stickRY: Int = axes.ry,
    ) {
        if (editing) return // Edit / Test mode stays local-only so testing feel never triggers remote PC inputs
        latestEmit(b, lTrig, rTrig, stickLX, stickLY, stickRX, stickRY)
    }

    fun clearInputs() {
        buttons = 0
        lt = 0
        rt = 0
        axes.lx = 0
        axes.ly = 0
        axes.rx = 0
        axes.ry = 0
        latestEmit(0, 0, 0, 0, 0, 0, 0)
    }

    DisposableEffect(Unit) {
        onDispose {
            latestEmit(0, 0, 0, 0, 0, 0, 0)
        }
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .then(
                if (draft.pureGamepadMode) {
                    Modifier.background(Color.Black)
                } else {
                    Modifier
                },
            )
            .then(
                if ((!editing && draft.effectiveLockTouch) || (editing && testing)) {
                    Modifier.pointerInput("lock_touch_shield") {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            down.consume()
                            while (true) {
                                val ev = awaitPointerEvent()
                                ev.changes.forEach { it.consume() }
                                if (ev.changes.none { it.pressed }) break
                            }
                        }
                    }
                } else {
                    Modifier
                },
            ),
    ) {
    BoxWithConstraints(
        modifier = Modifier
            .fillMaxSize()
            .displayCutoutPadding()
            .navigationBarsPadding(),
    ) {
        val compact = maxWidth < 560.dp
        val density = LocalDensity.current
        val canvasW = with(density) { maxWidth.toPx() }.coerceAtLeast(1f)
        val canvasH = with(density) { maxHeight.toPx() }.coerceAtLeast(1f)

        fun updateLayout(next: VirtualGamepadLayoutConfig) {
            previewLayout(next)
            commitLayout()
        }

        LaunchedEffect(editing) {
            if (!editing) testing = false
            clearInputs()
        }
        LaunchedEffect(testing) {
            clearInputs()
        }

        fun fireControlHaptic(id: GamepadControlId, preview: Boolean = false, cfg: VirtualGamepadLayoutConfig = draft) {
            VirtualGamepadHaptics.play(
                context = context,
                level = cfg.placement(id).hapticLevel,
                preview = preview,
            )
        }

        fun setButton(id: GamepadControlId, bit: Int, down: Boolean) {
            if (editDragMode) return
            val next = if (down) (buttons or bit) else (buttons and bit.inv())
            if (next != buttons) {
                if (down) {
                    fireControlHaptic(id)
                }
                buttons = next
                emitNow(b = next)
            }
        }

        // Subtle alignment guide grid while editing (hidden during live feel Test mode)
        if (editDragMode) {
            Canvas(modifier = Modifier.fillMaxSize()) {
                // Center vertical & horizontal guides
                drawLine(
                    color = Color(0x445AC8FA),
                    start = Offset(size.width / 2f, 0f),
                    end = Offset(size.width / 2f, size.height),
                    strokeWidth = 1.5f,
                    pathEffect = editorGuideDash,
                )
                drawLine(
                    color = Color(0x33FFFFFF),
                    start = Offset(0f, size.height / 2f),
                    end = Offset(size.width, size.height / 2f),
                    strokeWidth = 1f,
                    pathEffect = editorGuideDash,
                )
            }
        }

        // Render all 9 editable control groups
        for (id in GamepadControlId.entries) {
            val placement = draft.placement(id)
            if (!editDragMode && !placement.visible) continue

            EditableGamepadAnchor(
                id = id,
                placement = placement,
                canvasW = canvasW,
                canvasH = canvasH,
                globalAlpha = if (editDragMode) draft.alpha.coerceAtLeast(0.35f) else draft.alpha,
                editing = editDragMode,
                selected = editDragMode && selectedControl == id,
                isZh = isZh,
                onSelect = { selectedControl = id },
                onDragFinished = ::commitLayout,
                onDragDelta = { dxNorm, dyNorm ->
                    selectedControl = id
                    val cur = draft.placement(id)
                    previewLayout(
                        draft.withControl(
                            id,
                            cur.copy(x = cur.x + dxNorm, y = cur.y + dyNorm),
                        ),
                    )
                },
            ) {
                val mask = when (id) {
                    GamepadControlId.LEFT_SHOULDERS -> GP_LB
                    GamepadControlId.RIGHT_SHOULDERS -> GP_RB
                    GamepadControlId.DPAD -> GP_DPAD_UP or GP_DPAD_DOWN or GP_DPAD_LEFT or GP_DPAD_RIGHT
                    GamepadControlId.ABXY -> GP_A or GP_B or GP_X or GP_Y
                    GamepadControlId.MENU_KEYS -> GP_BACK or GP_START
                    GamepadControlId.L3 -> GP_LTHUMB
                    GamepadControlId.R3 -> GP_RTHUMB
                    else -> 0
                }
                val groupButtons by remember(mask) { derivedStateOf(structuralEqualityPolicy()) { buttons and mask } }
                when (id) {
                    GamepadControlId.LEFT_SHOULDERS -> {
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            VirtualShoulderButton(
                                label = "LT",
                                pressed = lt > 0,
                                enabled = !editDragMode,
                                onPressChange = { down ->
                                    val v = if (down) 255 else 0
                                    if (v != lt) {
                                        if (down) fireControlHaptic(GamepadControlId.LEFT_SHOULDERS)
                                        lt = v
                                        emitNow(lTrig = v)
                                    }
                                },
                            )
                            VirtualShoulderButton(
                                label = "LB",
                                pressed = (groupButtons and GP_LB) != 0,
                                enabled = !editDragMode,
                                onPressChange = { setButton(GamepadControlId.LEFT_SHOULDERS, GP_LB, it) },
                            )
                        }
                    }

                    GamepadControlId.RIGHT_SHOULDERS -> {
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            VirtualShoulderButton(
                                label = "RB",
                                pressed = (groupButtons and GP_RB) != 0,
                                enabled = !editDragMode,
                                onPressChange = { setButton(GamepadControlId.RIGHT_SHOULDERS, GP_RB, it) },
                            )
                            VirtualShoulderButton(
                                label = "RT",
                                pressed = rt > 0,
                                enabled = !editDragMode,
                                onPressChange = { down ->
                                    val v = if (down) 255 else 0
                                    if (v != rt) {
                                        if (down) fireControlHaptic(GamepadControlId.RIGHT_SHOULDERS)
                                        rt = v
                                        emitNow(rTrig = v)
                                    }
                                },
                            )
                        }
                    }

                    GamepadControlId.LEFT_STICK -> {
                        VirtualAnalogStick(
                            size = 112.dp,
                            label = "L",
                            enabled = !editDragMode,
                            onEdgeHit = {
                                fireControlHaptic(GamepadControlId.LEFT_STICK)
                            },
                            onAxisChange = { rawX, rawY ->
                                val nx = GamepadNormalizer.normalizeStickAxis(rawX, invert = false)
                                val ny = GamepadNormalizer.normalizeStickAxis(rawY, invert = true)
                                if (nx != axes.lx || ny != axes.ly) {
                                    axes.lx = nx
                                    axes.ly = ny
                                    emitNow(stickLX = nx, stickLY = ny)
                                }
                            },
                        )
                    }

                    GamepadControlId.RIGHT_STICK -> {
                        VirtualAnalogStick(
                            size = 104.dp,
                            label = "R",
                            enabled = !editDragMode,
                            onEdgeHit = {
                                fireControlHaptic(GamepadControlId.RIGHT_STICK)
                            },
                            onAxisChange = { rawX, rawY ->
                                val nx = GamepadNormalizer.normalizeStickAxis(rawX, invert = false)
                                val ny = GamepadNormalizer.normalizeStickAxis(rawY, invert = true)
                                if (nx != axes.rx || ny != axes.ry) {
                                    axes.rx = nx
                                    axes.ry = ny
                                    emitNow(stickRX = nx, stickRY = ny)
                                }
                            },
                        )
                    }

                    GamepadControlId.DPAD -> {
                        VirtualDpadCluster(
                            buttons = groupButtons,
                            enabled = !editDragMode,
                            onButtonChange = { bit, down -> setButton(GamepadControlId.DPAD, bit, down) },
                        )
                    }

                    GamepadControlId.ABXY -> {
                        VirtualAbxyCluster(
                            buttons = groupButtons,
                            enabled = !editDragMode,
                            onButtonChange = { bit, down -> setButton(GamepadControlId.ABXY, bit, down) },
                        )
                    }

                    GamepadControlId.MENU_KEYS -> {
                        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            VirtualPillButton(
                                label = "BACK",
                                pressed = (groupButtons and GP_BACK) != 0,
                                enabled = !editDragMode,
                                onPressChange = { setButton(GamepadControlId.MENU_KEYS, GP_BACK, it) },
                            )
                            VirtualPillButton(
                                label = "START",
                                pressed = (groupButtons and GP_START) != 0,
                                enabled = !editDragMode,
                                onPressChange = { setButton(GamepadControlId.MENU_KEYS, GP_START, it) },
                            )
                        }
                    }

                    GamepadControlId.L3 -> {
                        VirtualThumbButton(
                            label = "L3",
                            pressed = (groupButtons and GP_LTHUMB) != 0,
                            enabled = !editDragMode,
                            onPressChange = { setButton(GamepadControlId.L3, GP_LTHUMB, it) },
                        )
                    }

                    GamepadControlId.R3 -> {
                        VirtualThumbButton(
                            label = "R3",
                            pressed = (groupButtons and GP_RTHUMB) != 0,
                            enabled = !editDragMode,
                            onPressChange = { setButton(GamepadControlId.R3, GP_RTHUMB, it) },
                        )
                    }
                }
            }
        }

        // Edit mode: ergonomic floating inspector panel (entered via More → Virtual Gamepad → Edit Layout)
        AnimatedVisibility(
            visible = editing,
            enter = fadeIn(tween(150)) + slideInVertically(initialOffsetY = { -it / 3 }),
            exit = fadeOut(tween(120)) + slideOutVertically(targetOffsetY = { -it / 3 }),
            modifier = Modifier
                .align(Alignment.TopCenter)
                .padding(top = 56.dp, start = 12.dp, end = 12.dp),
        ) {
            val selPlacement = draft.placement(selectedControl)
            FloatingGlass(
                cornerRadius = 18.dp,
                darkOverlay = true,
                elevation = 14.dp,
                modifier = Modifier.widthIn(max = 460.dp),
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    // Header row: selected control (or Test banner) + Test toggle + visibility + reset + done
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = if (testing) {
                                if (isZh) "试用中 · 仅本地手感" else "Testing · Local feel only"
                            } else {
                                selectedControl.label(isZh)
                            },
                            color = if (testing) Color(0xFFF5F5F7) else Color(0xFF5AC8FA),
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Bold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )

                        if (!testing) {
                            EditorChip(
                                label = if (selPlacement.visible) {
                                    if (isZh) "显示中" else "Shown"
                                } else {
                                    if (isZh) "已隐藏" else "Hidden"
                                },
                                active = selPlacement.visible,
                                onClick = {
                                    updateLayout(
                                        draft.withControl(
                                            selectedControl,
                                            selPlacement.copy(visible = !selPlacement.visible),
                                        ),
                                    )
                                },
                            )

                            EditorChip(
                                label = if (isZh) "重置" else "Reset",
                                active = false,
                                onClick = { updateLayout(VirtualGamepadLayoutConfig.defaultFor(compact)) },
                            )
                        }

                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(if (testing) Color(0xFFF5F5F7) else Color(0x26FFFFFF))
                                .border(
                                    width = 0.75.dp,
                                    color = if (testing) Color(0xFFF5F5F7) else Color(0x40FFFFFF),
                                    shape = RoundedCornerShape(999.dp),
                                )
                                .liquidPress(pressedScale = 0.94f) { testing = !testing }
                                .padding(horizontal = 10.dp, vertical = 5.dp),
                        ) {
                            Text(
                                text = if (testing) {
                                    if (isZh) "返回编辑" else "Edit"
                                } else {
                                    if (isZh) "试用" else "Test"
                                },
                                color = if (testing) Color(0xFF141519) else Color.White,
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }

                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(Color(0xFFF5F5F7))
                                .liquidPress(pressedScale = 0.94f) {
                                    testing = false
                                    onEditingChange(false)
                                }
                                .padding(horizontal = 12.dp, vertical = 5.dp),
                        ) {
                            Text(
                                text = if (isZh) "完成" else "Done",
                                color = Color(0xFF141519),
                                fontSize = 11.5.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                    }

                    if (!testing) {
                    // Row 2: Selected control size slider
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = if (isZh) "大小 ${(selPlacement.scale * 100).roundToInt()}%" else "Size ${(selPlacement.scale * 100).roundToInt()}%",
                            color = Color(0xCCFFFFFF),
                            fontSize = 11.sp,
                            maxLines = 1,
                        )
                        Slider(
                            value = selPlacement.scale,
                            onValueChangeFinished = ::commitLayout,
                            onValueChange = { next ->
                                previewLayout(
                                    draft.withControl(
                                        selectedControl,
                                        draft.placement(selectedControl).copy(scale = next),
                                    ),
                                )
                            },
                            valueRange = ControlPlacement.MIN_SCALE..ControlPlacement.MAX_SCALE,
                            colors = SliderDefaults.colors(
                                thumbColor = Color.White,
                                activeTrackColor = Color(0xFF0A84FF),
                                inactiveTrackColor = Color(0x38FFFFFF),
                            ),
                            modifier = Modifier.weight(1f),
                        )
                    }

                    // Row 3: Unified 4-tier per-control haptic settings for both sticks and buttons
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                    ) {
                        Text(
                            text = if (isZh) "震感" else "Haptic",
                            color = Color(0xBBFFFFFF),
                            fontSize = 11.sp,
                            maxLines = 1,
                        )
                        for (level in HapticLevel.entries) {
                            val tierLabel = when (level) {
                                HapticLevel.OFF -> if (isZh) "无" else "Off"
                                HapticLevel.LIGHT -> if (isZh) "轻" else "Light"
                                HapticLevel.MEDIUM -> if (isZh) "中" else "Med"
                                HapticLevel.STRONG -> if (isZh) "强" else "Strong"
                            }
                            EditorChip(
                                label = tierLabel,
                                active = selPlacement.hapticLevel == level,
                                haptic = false,
                                onClick = {
                                    val updated = draft.withControl(
                                        selectedControl,
                                        selPlacement.copy(hapticLevel = level),
                                    )
                                    updateLayout(updated)
                                    if (level != HapticLevel.OFF) {
                                        VirtualGamepadHaptics.play(context, level, preview = true)
                                    }
                                },
                            )
                        }
                        Spacer(modifier = Modifier.weight(1f))
                        EditorChip(
                            label = if (isZh) "全部应用" else "Apply All",
                            active = false,
                            haptic = false,
                            onClick = {
                                val level = selPlacement.hapticLevel
                                val updated = draft.withAllHaptics(level)
                                updateLayout(updated)
                                if (level != HapticLevel.OFF) {
                                    VirtualGamepadHaptics.play(context, level, preview = true)
                                }
                            },
                        )
                    }

                    Text(
                        text = if (isZh) "点按选中调大小与专属手感 · 长按拖动调位置 · 点「试用」实时测手感" else "Tap to resize & customize feel · Long-press & drag to move · Tap Test to try feel live",
                        color = Color(0x99FFFFFF),
                        fontSize = 10.5.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    }
                }
            }
        }
    }
    }
}

@Composable
private fun EditableGamepadAnchor(
    id: GamepadControlId,
    placement: ControlPlacement,
    canvasW: Float,
    canvasH: Float,
    globalAlpha: Float,
    editing: Boolean,
    selected: Boolean,
    isZh: Boolean,
    onSelect: () -> Unit,
    onDragFinished: () -> Unit,
    onDragDelta: (dxNorm: Float, dyNorm: Float) -> Unit,
    content: @Composable () -> Unit,
) {
    var measured by remember { mutableStateOf(IntSize.Zero) }
    var dragging by remember { mutableStateOf(false) }
    val context = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val latestSelect by rememberUpdatedState(onSelect)
    val latestFinish by rememberUpdatedState(onDragFinished)
    val latestDrag by rememberUpdatedState(onDragDelta)

    val centerX = (placement.x * canvasW).roundToInt()
    val centerY = (placement.y * canvasH).roundToInt()
    val topLeftX = centerX - measured.width / 2
    val topLeftY = centerY - measured.height / 2

    val effectiveAlpha = when {
        !editing -> globalAlpha
        dragging -> 1.0f
        !placement.visible -> 0.28f
        else -> globalAlpha.coerceAtLeast(0.65f)
    }
    val visualScale = if (dragging) placement.scale * 1.06f else placement.scale

    Box(
        modifier = Modifier
            .offset { IntOffset(topLeftX, topLeftY) }
            .onSizeChanged { measured = it }
            .graphicsLayer {
                scaleX = visualScale
                scaleY = visualScale
                alpha = effectiveAlpha
            }
            .then(
                if (editing) {
                    Modifier
                        .clip(RoundedCornerShape(14.dp))
                        .border(
                            width = when {
                                dragging -> 2.5.dp
                                selected -> 2.dp
                                else -> 1.dp
                            },
                            color = when {
                                dragging -> Color(0xFF5AC8FA)
                                selected -> Color(0xFF0A84FF)
                                else -> Color(0x55FFFFFF)
                            },
                            shape = RoundedCornerShape(14.dp),
                        )
                        .background(
                            when {
                                dragging -> Color(0x3C5AC8FA)
                                selected -> Color(0x280A84FF)
                                else -> Color(0x18000000)
                            },
                        )
                        .pointerInput(id, canvasW, canvasH) {
                            detectTapGestures { latestSelect() }
                        }
                        .pointerInput(id, canvasW, canvasH) {
                            detectDragGesturesAfterLongPress(
                                onDragStart = {
                                    dragging = true
                                    latestSelect()
                                    playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
                                },
                                onDragEnd = { dragging = false; latestFinish() },
                                onDragCancel = { dragging = false; latestFinish() },
                                onDrag = { change, dragAmount ->
                                    change.consume()
                                    latestDrag(dragAmount.x / canvasW, dragAmount.y / canvasH)
                                },
                            )
                        }
                        .padding(4.dp)
                } else {
                    Modifier
                },
            ),
        contentAlignment = Alignment.Center,
    ) {
        content()
        if (editing && !placement.visible) {
            Box(
                modifier = Modifier
                    .clip(RoundedCornerShape(6.dp))
                    .background(Color(0xCC141418))
                    .padding(horizontal = 6.dp, vertical = 2.dp),
            ) {
                Text(
                    text = if (isZh) "已隐藏" else "Hidden",
                    color = Color.White,
                    fontSize = 10.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }
    }
}

@Composable
private fun EditorChip(
    label: String,
    active: Boolean,
    haptic: Boolean = true,
    onClick: () -> Unit,
) {
    val bg = if (active) Color(0x4434C759) else Color(0x22FFFFFF)
    val border = if (active) Color(0xAA34C759) else Color(0x38FFFFFF)
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(bg)
            .border(1.dp, border, RoundedCornerShape(999.dp))
            .liquidPress(pressedScale = 0.94f, haptic = haptic) { onClick() }
            .padding(horizontal = 9.dp, vertical = 5.dp),
    ) {
        Text(
            text = label,
            color = Color.White,
            fontSize = 11.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
        )
    }
}

@Composable
private fun VirtualShoulderButton(
    label: String,
    pressed: Boolean,
    enabled: Boolean,
    onPressChange: (Boolean) -> Unit,
) {
    val latestChange by rememberUpdatedState(onPressChange)
    val bg = if (pressed) Color(0xAA0A84FF) else Color(0x66141418)
    val border = if (pressed) Color(0xCC5AC8FA) else Color(0x44FFFFFF)
    Box(
        modifier = Modifier
            .size(width = 62.dp, height = 34.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(bg)
            .border(1.dp, border, RoundedCornerShape(10.dp))
            .then(
                if (enabled) {
                    Modifier.pointerInput(label) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            down.consume()
                            latestChange(true)
                            try {
                                while (true) {
                                    val ev = awaitPointerEvent()
                                    if (ev.changes.none { it.pressed }) break
                                    ev.changes.forEach { it.consume() }
                                }
                            } finally {
                                latestChange(false)
                            }
                        }
                    }
                } else {
                    Modifier
                },
            ),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = Color.White,
            fontSize = 12.sp,
            fontWeight = FontWeight.Bold,
        )
    }
}

@Composable
private fun VirtualThumbButton(
    label: String,
    pressed: Boolean,
    enabled: Boolean,
    onPressChange: (Boolean) -> Unit,
) {
    val latestChange by rememberUpdatedState(onPressChange)
    val bg = if (pressed) Color(0xAA0A84FF) else Color(0x66141418)
    val border = if (pressed) Color(0xCC5AC8FA) else Color(0x44FFFFFF)
    Box(
        modifier = Modifier
            .size(44.dp)
            .clip(CircleShape)
            .background(bg)
            .border(1.dp, border, CircleShape)
            .then(
                if (enabled) {
                    Modifier.pointerInput(label) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            down.consume()
                            latestChange(true)
                            try {
                                while (true) {
                                    val ev = awaitPointerEvent()
                                    if (ev.changes.none { it.pressed }) break
                                    ev.changes.forEach { it.consume() }
                                }
                            } finally {
                                latestChange(false)
                            }
                        }
                    }
                } else {
                    Modifier
                },
            ),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = Color.White,
            fontSize = 12.sp,
            fontWeight = FontWeight.Bold,
        )
    }
}

@Composable
private fun VirtualPillButton(
    label: String,
    pressed: Boolean,
    enabled: Boolean,
    onPressChange: (Boolean) -> Unit,
) {
    val latestChange by rememberUpdatedState(onPressChange)
    val bg = if (pressed) Color(0xAA0A84FF) else Color(0x66141418)
    val border = if (pressed) Color(0xCC5AC8FA) else Color(0x40FFFFFF)
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(bg)
            .border(1.dp, border, RoundedCornerShape(999.dp))
            .then(
                if (enabled) {
                    Modifier.pointerInput(label) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            down.consume()
                            latestChange(true)
                            try {
                                while (true) {
                                    val ev = awaitPointerEvent()
                                    if (ev.changes.none { it.pressed }) break
                                    ev.changes.forEach { it.consume() }
                                }
                            } finally {
                                latestChange(false)
                            }
                        }
                    }
                } else {
                    Modifier
                },
            )
            .padding(horizontal = 12.dp, vertical = 6.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = Color.White,
            fontSize = 10.sp,
            fontWeight = FontWeight.SemiBold,
        )
    }
}

@Composable
private fun VirtualAnalogStick(
    size: Dp,
    label: String,
    enabled: Boolean,
    onEdgeHit: () -> Unit = {},
    onAxisChange: (rawX: Float, rawY: Float) -> Unit,
) {
    val latestAxis by rememberUpdatedState(onAxisChange)
    val latestEdgeHit by rememberUpdatedState(onEdgeHit)
    val density = LocalDensity.current
    val radiusPx = with(density) { (size / 2f).toPx() }
    val knobRadiusPx = radiusPx * 0.38f
    val maxTravelPx = (radiusPx - knobRadiusPx).coerceAtLeast(1f)

    var knobX by remember { mutableFloatStateOf(0f) }
    var knobY by remember { mutableFloatStateOf(0f) }
    var active by remember { mutableStateOf(false) }

    Box(
        modifier = Modifier
            .size(size)
            .then(
                if (enabled) {
                    Modifier.pointerInput(size, label) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            val center = Offset(radiusPx, radiusPx)
                            active = true
                            var hitEdge = false

                            fun update(pos: Offset) {
                                var dx = pos.x - center.x
                                var dy = pos.y - center.y
                                val dist = hypot(dx, dy)
                                val ratio = (dist / maxTravelPx).coerceIn(0f, 1.5f)
                                if (ratio >= 0.95f && !hitEdge) {
                                    hitEdge = true
                                    latestEdgeHit()
                                } else if (ratio < 0.80f && hitEdge) {
                                    hitEdge = false
                                }
                                if (dist > maxTravelPx && dist > 0f) {
                                    val scale = maxTravelPx / dist
                                    dx *= scale
                                    dy *= scale
                                }
                                knobX = dx
                                knobY = dy
                                latestAxis((dx / maxTravelPx).coerceIn(-1f, 1f), (dy / maxTravelPx).coerceIn(-1f, 1f))
                            }

                            down.consume()
                            update(down.position)

                            try {
                                while (true) {
                                    val ev = awaitPointerEvent()
                                    val change = ev.changes.firstOrNull { it.id == down.id }
                                    if (change == null || !change.pressed) break
                                    change.consume()
                                    update(change.position)
                                }
                            } finally {
                                hitEdge = false
                                active = false
                                knobX = 0f
                                knobY = 0f
                                latestAxis(0f, 0f)
                            }
                        }
                    }
                } else {
                    Modifier
                },
            ),
        contentAlignment = Alignment.Center,
    ) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val center = Offset(this.size.width / 2f, this.size.height / 2f)
            drawCircle(
                color = Color(0x55141418),
                radius = radiusPx,
                center = center,
            )
            drawCircle(
                color = if (active) Color(0x995AC8FA) else Color(0x44FFFFFF),
                radius = radiusPx - 1f,
                center = center,
                style = Stroke(width = 2f),
            )
            drawCircle(
                color = if (active) Color(0xCC0A84FF) else Color(0x88FFFFFF),
                radius = knobRadiusPx,
                center = Offset(center.x + knobX, center.y + knobY),
            )
        }
        Text(
            text = label,
            color = if (active) Color.White else Color(0x99141418),
            fontSize = 11.sp,
            fontWeight = FontWeight.Bold,
        )
    }
}

@Composable
private fun VirtualDpadCluster(
    buttons: Int,
    enabled: Boolean,
    onButtonChange: (Int, Boolean) -> Unit,
) {
    val btnSize = 36.dp
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        VirtualDpadKey("▲", (buttons and GP_DPAD_UP) != 0, btnSize, enabled) { onButtonChange(GP_DPAD_UP, it) }
        Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
            VirtualDpadKey("◀", (buttons and GP_DPAD_LEFT) != 0, btnSize, enabled) { onButtonChange(GP_DPAD_LEFT, it) }
            Spacer(modifier = Modifier.size(btnSize))
            VirtualDpadKey("▶", (buttons and GP_DPAD_RIGHT) != 0, btnSize, enabled) { onButtonChange(GP_DPAD_RIGHT, it) }
        }
        VirtualDpadKey("▼", (buttons and GP_DPAD_DOWN) != 0, btnSize, enabled) { onButtonChange(GP_DPAD_DOWN, it) }
    }
}

@Composable
private fun VirtualDpadKey(
    symbol: String,
    pressed: Boolean,
    size: Dp,
    enabled: Boolean,
    onPressChange: (Boolean) -> Unit,
) {
    val latestChange by rememberUpdatedState(onPressChange)
    val bg = if (pressed) Color(0xAA0A84FF) else Color(0x66141418)
    val border = if (pressed) Color(0xCC5AC8FA) else Color(0x40FFFFFF)
    Box(
        modifier = Modifier
            .size(size)
            .clip(RoundedCornerShape(8.dp))
            .background(bg)
            .border(1.dp, border, RoundedCornerShape(8.dp))
            .then(
                if (enabled) {
                    Modifier.pointerInput(symbol) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            down.consume()
                            latestChange(true)
                            try {
                                while (true) {
                                    val ev = awaitPointerEvent()
                                    if (ev.changes.none { it.pressed }) break
                                    ev.changes.forEach { it.consume() }
                                }
                            } finally {
                                latestChange(false)
                            }
                        }
                    }
                } else {
                    Modifier
                },
            ),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = symbol,
            color = Color.White,
            fontSize = 12.sp,
            fontWeight = FontWeight.Bold,
        )
    }
}

@Composable
private fun VirtualAbxyCluster(
    buttons: Int,
    enabled: Boolean,
    onButtonChange: (Int, Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val btnSize = 44.dp
    Box(
        modifier = modifier.size(138.dp),
    ) {
        VirtualFaceButton(
            label = "Y",
            accent = Color(0xFFFFC107),
            pressed = (buttons and GP_Y) != 0,
            size = btnSize,
            enabled = enabled,
            onPressChange = { onButtonChange(GP_Y, it) },
            modifier = Modifier.align(Alignment.TopCenter),
        )
        VirtualFaceButton(
            label = "X",
            accent = Color(0xFF4DA3FF),
            pressed = (buttons and GP_X) != 0,
            size = btnSize,
            enabled = enabled,
            onPressChange = { onButtonChange(GP_X, it) },
            modifier = Modifier.align(Alignment.CenterStart),
        )
        VirtualFaceButton(
            label = "B",
            accent = Color(0xFFFF5252),
            pressed = (buttons and GP_B) != 0,
            size = btnSize,
            enabled = enabled,
            onPressChange = { onButtonChange(GP_B, it) },
            modifier = Modifier.align(Alignment.CenterEnd),
        )
        VirtualFaceButton(
            label = "A",
            accent = Color(0xFF34C759),
            pressed = (buttons and GP_A) != 0,
            size = btnSize,
            enabled = enabled,
            onPressChange = { onButtonChange(GP_A, it) },
            modifier = Modifier.align(Alignment.BottomCenter),
        )
    }
}

@Composable
private fun VirtualFaceButton(
    label: String,
    accent: Color,
    pressed: Boolean,
    size: Dp,
    enabled: Boolean,
    onPressChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val latestChange by rememberUpdatedState(onPressChange)
    val bg = if (pressed) accent.copy(alpha = 0.82f) else Color(0x66141418)
    val border = if (pressed) accent else accent.copy(alpha = 0.65f)
    Box(
        modifier = modifier
            .size(size)
            .clip(CircleShape)
            .background(bg)
            .border(1.5.dp, border, CircleShape)
            .then(
                if (enabled) {
                    Modifier.pointerInput(label) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            down.consume()
                            latestChange(true)
                            try {
                                while (true) {
                                    val ev = awaitPointerEvent()
                                    if (ev.changes.none { it.pressed }) break
                                    ev.changes.forEach { it.consume() }
                                }
                            } finally {
                                latestChange(false)
                            }
                        }
                    }
                } else {
                    Modifier
                },
            ),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = if (pressed) Color.White else accent,
            fontSize = 15.sp,
            fontWeight = FontWeight.Bold,
        )
    }
}

/**
 * Floating banner surfacing `GamepadDriverStatus` with a one-tap "安装手柄驱动" action.
 */
@Composable
fun GamepadDriverBanner(
    visible: Boolean,
    status: Int,
    error: String,
    onInstall: () -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val s = RcL10n.current
    AnimatedVisibility(
        visible = visible && status != GDRIVER_UNKNOWN && status != GDRIVER_INSTALLED,
        enter = fadeIn(tween(160)) + slideInVertically(initialOffsetY = { -it / 2 }),
        exit = fadeOut(tween(130)) + slideOutVertically(targetOffsetY = { -it / 2 }),
        modifier = modifier,
    ) {
        val message = when (status) {
            GDRIVER_INSTALLING -> s.gamepadDriverInstalling
            GDRIVER_FAILED -> if (error.isNotBlank()) "${s.gamepadDriverFailed}：$error" else s.gamepadDriverFailed
            else -> s.gamepadDriverMissing
        }
        FloatingGlass(
            cornerRadius = 18.dp,
            darkOverlay = true,
            elevation = 12.dp,
            modifier = Modifier.widthIn(max = 420.dp),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 14.dp, vertical = 9.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    text = message,
                    color = Color.White,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                if (status != GDRIVER_INSTALLING) {
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color(0xFFF5F5F7))
                            .liquidPress(pressedScale = 0.94f) { onInstall() }
                            .padding(horizontal = 11.dp, vertical = 6.dp),
                    ) {
                        Text(
                            text = s.btnInstallGamepadDriver,
                            color = Color(0xFF141519),
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                        )
                    }
                    Spacer(modifier = Modifier.width(2.dp))
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color(0x24FFFFFF))
                            .liquidPress(pressedScale = 0.94f) { onDismiss() }
                            .padding(horizontal = 8.dp, vertical = 6.dp),
                    ) {
                        Text(
                            text = "✕",
                            color = Color(0xCCFFFFFF),
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Bold,
                        )
                    }
                }
            }
        }
    }
}
