package com.rc.android.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.input.KbmCameraMode
import com.rc.android.input.KbmControl
import com.rc.android.input.KbmControlType
import com.rc.android.input.KbmGestureEngine
import com.rc.android.input.KbmOverlaySnapshot
import com.rc.android.input.KbmPillPos
import com.rc.android.input.KbmProfile
import com.rc.android.input.KbmStickMode
import com.rc.android.input.KbmStrings
import com.rc.android.input.KbmTriggerMode
import com.rc.android.input.KbmViewport
import com.rc.android.input.baseDiameterDp
import com.rc.android.input.clampControlPercent
import kotlinx.coroutines.delay
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin

private val KbmGlass = Color(0xFF16181E).copy(alpha = .42f)
private val KbmPillGlass = Color(0xB816181E)
private val KbmHighlight = Color.White.copy(alpha = .22f)

private val KbmControl.diameter
    get() = baseDiameterDp().dp * scale

internal fun kbmButtonLabelFontSizeSp(label: String, scale: Float): Float = when {
    label.length <= 1 -> 17f
    label.length <= 3 -> 12f
    label.length <= 5 -> 10f
    label.length <= 7 -> 8.5f
    else -> 7.5f
} * scale

internal fun resolveKbmPillOffsetPx(
    pillPos: KbmPillPos?,
    viewportWidth: Float,
    viewportHeight: Float,
    pillWidth: Float,
    pillHeight: Float,
    density: Float,
    isPortrait: Boolean,
    capsuleAtTopCenter: Boolean,
    capsuleBottomOffsetDp: Float,
): Offset {
    val maxX = (viewportWidth - pillWidth).coerceAtLeast(0f)
    val maxY = (viewportHeight - pillHeight).coerceAtLeast(0f)
    if (pillPos != null) {
        val nx = if (pillPos.x.isFinite()) pillPos.x.coerceIn(0f, 1f) else 0.5f
        val ny = if (pillPos.y.isFinite()) pillPos.y.coerceIn(0f, 1f) else 0f
        return Offset((nx * maxX).coerceIn(0f, maxX), (ny * maxY).coerceIn(0f, maxY))
    }
    return if (!isPortrait) {
        Offset(
            x = (viewportWidth - pillWidth - 12f * density).coerceIn(0f, maxX),
            y = (4f * density).coerceIn(0f, maxY),
        )
    } else {
        val topY = if (capsuleAtTopCenter) (capsuleBottomOffsetDp + 8f) * density else 4f * density
        Offset(
            x = ((viewportWidth - pillWidth) / 2f).coerceIn(0f, maxX),
            y = topY.coerceIn(0f, maxY),
        )
    }
}

internal fun snapAndNormalizeKbmPillPos(
    rawX: Float,
    rawY: Float,
    viewportWidth: Float,
    viewportHeight: Float,
    pillWidth: Float,
    pillHeight: Float,
    density: Float,
): KbmPillPos {
    val maxX = (viewportWidth - pillWidth).coerceAtLeast(0f)
    val maxY = (viewportHeight - pillHeight).coerceAtLeast(0f)
    val snapThreshold = 14f * density
    val clampedX = rawX.coerceIn(0f, maxX)
    val clampedY = rawY.coerceIn(0f, maxY)
    val snappedX = when {
        clampedX <= snapThreshold -> 0f
        maxX - clampedX <= snapThreshold -> maxX
        else -> clampedX
    }
    val snappedY = when {
        clampedY <= snapThreshold -> 0f
        maxY - clampedY <= snapThreshold -> maxY
        else -> clampedY
    }
    val nx = if (maxX > 0f) (snappedX / maxX).coerceIn(0f, 1f) else 0f
    val ny = if (maxY > 0f) (snappedY / maxY).coerceIn(0f, 1f) else 0f
    return KbmPillPos(nx, ny)
}

@Composable
internal fun VirtualKbmOverlay(
    profile: KbmProfile,
    engine: KbmGestureEngine,
    strings: KbmStrings,
    isEditing: Boolean,
    isTesting: Boolean,
    isPortrait: Boolean,
    onReleaseTimers: () -> Unit = {},
    pillPos: KbmPillPos? = null,
    onSavePillPos: (KbmPillPos) -> Unit = {},
    capsuleAtTopCenter: Boolean = true,
    capsuleBottomOffsetDp: Dp = 52.dp,
    modifier: Modifier = Modifier,
) {
    val currentEngine by rememberUpdatedState(engine)
    val releaseTimers by rememberUpdatedState(onReleaseTimers)
    val snapshot = engine.snapshot.collectAsState()
    val unlocked by remember(snapshot) { derivedStateOf { snapshot.value.effectiveCursorUnlocked } }
    val opacity by animateFloatAsState(if (unlocked) 0f else profile.opacity, tween(140), label = "KBM")
    val controls = profile.layouts.forOrientation(isPortrait)
    val density = LocalDensity.current.density
    var viewport by remember { mutableStateOf(IntSize.Zero) }

    LaunchedEffect(engine, profile, viewport, density, isPortrait, isTesting) {
        if (viewport.width > 0 && viewport.height > 0) {
            engine.updateConfig(
                profile,
                KbmViewport(viewport.width.toFloat(), viewport.height.toFloat(), density, isPortrait),
                isTesting,
            )
        }
    }
    DisposableEffect(Unit) {
        onDispose {
            releaseTimers()
            currentEngine.releaseAll(true)
        }
    }
    DisposableEffect(engine) {
        onDispose { if (engine !== currentEngine) engine.releaseAll(true) }
    }

    Box(
        modifier.fillMaxSize().statusBarsPadding().displayCutoutPadding().navigationBarsPadding()
            .onSizeChanged { viewport = it },
    ) {
        // Remove the hit target altogether on unlock. While active, the host's external
        // mouse handler must be on a common ancestor, not behind this surface as a sibling.
        if ((!isEditing || isTesting) && !unlocked && viewport != IntSize.Zero) {
            Box(
                Modifier.fillMaxSize().pointerInput("virtual_kbm_input_surface") {
                    try {
                        awaitPointerEventScope {
                            val pressedIds = mutableSetOf<Long>()
                            while (true) {
                                val event = awaitPointerEvent()
                                if (event.changes.all { it.type == PointerType.Mouse }) continue
                                pressedIds.clear()
                                for (change in event.changes) {
                                    if (change.type == PointerType.Mouse) continue
                                    val id = change.id.value
                                    if (change.pressed) pressedIds.add(id)
                                    if (change.isConsumed) {
                                        currentEngine.onPointerCancel(id)
                                        continue
                                    }
                                    val (x, y) = change.position
                                    val time = change.uptimeMillis
                                    val handled = when {
                                        change.pressed && !change.previousPressed ->
                                            currentEngine.onPointerDown(id, x, y, time)
                                        !change.pressed && change.previousPressed ->
                                            currentEngine.onPointerUp(id, x, y, time)
                                        change.pressed && change.position != change.previousPosition ->
                                            currentEngine.onPointerMove(id, x, y, time)
                                        else -> false
                                    }
                                    if (handled) change.consume()
                                }
                                // Process real UPs before cancelling pointers missing from the frame.
                                currentEngine.onSyncActivePointers(pressedIds)
                            }
                        }
                    } finally {
                        currentEngine.releaseAll(true)
                    }
                },
            )
        }
        if (!isEditing && !unlocked && viewport != IntSize.Zero) {
            val width = viewport.width.toFloat()
            val height = viewport.height.toFloat()
            val strip = minOf(width, 32f * density)
            val budget = 200f * density
            if (controls.any { it.type == KbmControlType.STICK && it.stickMode == KbmStickMode.FREE }) {
                Box(Modifier.fillMaxSize().systemGestureExclusion {
                    Rect(0f, maxOf(height / 2f, height - budget), strip, height)
                })
            }
            val right = controls.filter {
                val r = it.diameter.value * density / 2f
                val (cxPct, _) = clampControlPercent(it.x, it.y, r, width, height)
                (it.type == KbmControlType.FIRE_AIM || it.type == KbmControlType.KEY) &&
                    width * cxPct / 100f + r >= width - strip
            }
            if (right.isNotEmpty()) {
                val top = right.minOf {
                    val r = it.diameter.value * density / 2f
                    val (_, cyPct) = clampControlPercent(it.x, it.y, r, width, height)
                    height * cyPct / 100f - r
                }.coerceAtLeast(0f)
                val bottom = right.maxOf {
                    val r = it.diameter.value * density / 2f
                    val (_, cyPct) = clampControlPercent(it.x, it.y, r, width, height)
                    height * cyPct / 100f + r
                }.coerceAtMost(height)
                // If the cluster exceeds Android's budget, prioritize the fire control.
                val fire = right.firstOrNull { it.type == KbmControlType.FIRE_AIM }
                val focus = fire?.let {
                    val r = it.diameter.value * density / 2f
                    val (_, cyPct) = clampControlPercent(it.x, it.y, r, width, height)
                    height * cyPct / 100f
                } ?: (top + bottom) / 2f
                val start = (focus - budget / 2f).coerceIn(top, maxOf(top, bottom - budget))
                Box(Modifier.fillMaxSize().systemGestureExclusion {
                    Rect(width - strip, start, width, minOf(bottom, start + budget))
                })
            }
        }
        Box(Modifier.fillMaxSize().graphicsLayer { alpha = opacity }) {
            val wheelId by remember(snapshot) { derivedStateOf { snapshot.value.expandedWheelControlId } }
            for (control in controls) {
                if (control.id != wheelId) KbmButton(control, viewport, snapshot)
            }
            controls.firstOrNull { it.id == wheelId }?.let { wheel ->
                KbmWheel(wheel, snapshot)
            }
        }
        if (!isEditing && profile.cameraMode != KbmCameraMode.PASSTHROUGH && viewport != IntSize.Zero) {
            CursorUnlockPill(
                unlocked = unlocked,
                label = if (unlocked) strings.restoreKbm else strings.unlockCursor,
                viewport = viewport,
                density = density,
                isPortrait = isPortrait,
                pillPos = pillPos,
                capsuleAtTopCenter = capsuleAtTopCenter,
                capsuleBottomOffsetDp = capsuleBottomOffsetDp,
                onToggleUnlock = { currentEngine.toggleManualCursorUnlock() },
                onSavePillPos = onSavePillPos,
            )
        }
    }
}

@Composable
private fun CursorUnlockPill(
    unlocked: Boolean,
    label: String,
    viewport: IntSize,
    density: Float,
    isPortrait: Boolean,
    pillPos: KbmPillPos?,
    capsuleAtTopCenter: Boolean,
    capsuleBottomOffsetDp: Dp,
    onToggleUnlock: () -> Unit,
    onSavePillPos: (KbmPillPos) -> Unit,
) {
    val hapticContext = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    var pillSize by remember { mutableStateOf(IntSize.Zero) }
    var dragging by remember { mutableStateOf(false) }
    var dragDelta by remember { mutableStateOf(Offset.Zero) }
    var idleFaded by remember { mutableStateOf(false) }
    var interactionTick by remember { mutableIntStateOf(0) }

    val pillW = pillSize.width.toFloat()
    val pillH = if (pillSize.height > 0) pillSize.height.toFloat() else 30f * density
    val baseOffset = resolveKbmPillOffsetPx(
        pillPos = pillPos,
        viewportWidth = viewport.width.toFloat(),
        viewportHeight = viewport.height.toFloat(),
        pillWidth = pillW,
        pillHeight = pillH,
        density = density,
        isPortrait = isPortrait,
        capsuleAtTopCenter = capsuleAtTopCenter,
        capsuleBottomOffsetDp = capsuleBottomOffsetDp.value,
    )

    val latestBaseOffset by rememberUpdatedState(baseOffset)
    val latestViewport by rememberUpdatedState(viewport)
    val latestPillW by rememberUpdatedState(pillW)
    val latestPillH by rememberUpdatedState(pillH)
    val latestDensity by rememberUpdatedState(density)
    val latestOnToggle by rememberUpdatedState(onToggleUnlock)
    val latestOnSave by rememberUpdatedState(onSavePillPos)

    LaunchedEffect(unlocked, dragging, interactionTick) {
        idleFaded = false
        if (!unlocked && !dragging) {
            delay(3500L)
            idleFaded = true
        }
    }

    val pillAlpha by animateFloatAsState(
        targetValue = if (pillSize == IntSize.Zero) 0f
        else if (unlocked || dragging || !idleFaded) 1f else 0.45f,
        animationSpec = tween(220),
        label = "KbmPillAlpha",
    )
    val pillScale by animateFloatAsState(
        targetValue = if (dragging) 1.06f else 1f,
        animationSpec = tween(140),
        label = "KbmPillScale",
    )

    Box(
        modifier = Modifier
            .absoluteOffset { IntOffset(baseOffset.x.roundToInt(), baseOffset.y.roundToInt()) }
            .onSizeChanged { pillSize = it }
            .pointerInput(Unit) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    if (down.type == PointerType.Mouse || down.isConsumed) return@awaitEachGesture
                    down.consume()
                    interactionTick++
                    val pointerId = down.id
                    val slopPx = 8.dp.toPx()
                    var totalMove = Offset.Zero

                    val phase1 = withTimeoutOrNull(350L) {
                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull { it.id == pointerId } ?: continue
                            if (!change.pressed) {
                                change.consume()
                                return@withTimeoutOrNull true
                            }
                            totalMove += change.position - change.previousPosition
                            if (totalMove.getDistance() >= slopPx) {
                                return@withTimeoutOrNull false
                            }
                        }
                    }

                    if (phase1 == true) {
                        playTouchHaptic(hapticContext, currentFeedbackPrefs.uiHaptic)
                        latestOnToggle()
                        interactionTick++
                    } else if (phase1 == null && currentEvent.changes.any { it.id == pointerId && it.pressed }) {
                        playTouchHaptic(hapticContext, currentFeedbackPrefs.uiHaptic)
                        val startBase = latestBaseOffset
                        val vw = latestViewport.width.toFloat()
                        val vh = latestViewport.height.toFloat()
                        val pw = latestPillW
                        val ph = latestPillH
                        val maxX = (vw - pw).coerceAtLeast(0f)
                        val maxY = (vh - ph).coerceAtLeast(0f)
                        var currentX = startBase.x
                        var currentY = startBase.y
                        dragging = true
                        var finished = false
                        try {
                            while (true) {
                                val event = awaitPointerEvent()
                                val change = event.changes.firstOrNull { it.id == pointerId } ?: break
                                if (!change.pressed) {
                                    change.consume()
                                    finished = true
                                    break
                                }
                                val delta = change.position - change.previousPosition
                                if (delta != Offset.Zero) {
                                    change.consume()
                                    currentX = (currentX + delta.x).coerceIn(0f, maxX)
                                    currentY = (currentY + delta.y).coerceIn(0f, maxY)
                                    dragDelta = Offset(currentX - startBase.x, currentY - startBase.y)
                                }
                            }
                        } finally {
                            dragging = false
                            dragDelta = Offset.Zero
                        }
                        if (finished) {
                            val snapped = snapAndNormalizeKbmPillPos(
                                rawX = currentX,
                                rawY = currentY,
                                viewportWidth = vw,
                                viewportHeight = vh,
                                pillWidth = pw,
                                pillHeight = ph,
                                density = latestDensity,
                            )
                            latestOnSave(snapped)
                        }
                        interactionTick++
                    }
                }
            }
            .graphicsLayer {
                translationX = dragDelta.x
                translationY = dragDelta.y
                scaleX = pillScale
                scaleY = pillScale
                alpha = pillAlpha
            }
            .height(30.dp)
            .clip(CircleShape)
            .background(if (unlocked) Color.White else KbmPillGlass)
            .border(.75.dp, if (unlocked) Color.White else KbmHighlight, CircleShape)
            .padding(horizontal = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = if (unlocked) Color(0xFF16181E) else Color.White,
            fontWeight = FontWeight.SemiBold,
            fontSize = 12.sp,
            maxLines = 1,
        )
    }
}

@Composable
private fun KbmButton(control: KbmControl, viewport: IntSize, snapshot: State<KbmOverlaySnapshot>) {
    val pressed by remember(snapshot, control.id) {
        derivedStateOf { control.id in snapshot.value.pressedControlIds }
    }
    val toggled by remember(snapshot, control.id) {
        derivedStateOf { control.id in snapshot.value.activeToggleIds }
    }
    val diameter = control.diameter
    val type = control.type
    val scale = control.scale
    val isTurbo = (type == KbmControlType.KEY || type == KbmControlType.FIRE_AIM) && control.triggerMode == KbmTriggerMode.TURBO
    val borderColor = when {
        toggled -> Color.White
        isTurbo -> Color(0xFFFFB340).copy(alpha = if (pressed) 0.9f else 0.5f)
        else -> KbmHighlight
    }
    Box(
        Modifier.absoluteOffset {
            val r = diameter.toPx() / 2f
            val stick = if (type == KbmControlType.STICK && pressed) snapshot.value.stickCenterPx else null
            val (x, y) = if (stick != null) {
                stick.first to stick.second
            } else {
                val w = viewport.width.toFloat()
                val h = viewport.height.toFloat()
                val (cxPct, cyPct) = clampControlPercent(control.x, control.y, r, w, h)
                (cxPct * w / 100f) to (cyPct * h / 100f)
            }
            IntOffset((x - r).roundToInt(), (y - r).roundToInt())
        }.size(diameter).graphicsLayer {
            scaleX = if (pressed) .94f else 1f
            scaleY = scaleX
        }.background(if (pressed) Color(0xAA606675) else KbmGlass, CircleShape)
            .border(if (toggled) 1.5.dp else .75.dp, borderColor, CircleShape),
        contentAlignment = Alignment.Center,
    ) {
        when (type) {
            KbmControlType.KEY -> {
                val label = control.binding?.compactDisplayText().orEmpty()
                Text(
                    text = label,
                    color = Color.White,
                    fontWeight = FontWeight.SemiBold,
                    fontSize = kbmButtonLabelFontSizeSp(label, scale).sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                    modifier = Modifier.padding(horizontal = 3.dp),
                )
            }
            KbmControlType.FIRE_AIM -> Canvas(Modifier.matchParentSize()) {
                val radius = size.minDimension / 2f
                val line = 1.5.dp.toPx()
                drawCircle(Color.White, radius - line / 2f, style = Stroke(line))
                drawCircle(Color.White, radius * .37f, style = Stroke(line))
                drawCircle(Color.White, line)
                repeat(4) { index ->
                    rotate(index * 90f) {
                        drawLine(Color.White, center - Offset(0f, radius * .65f),
                            center - Offset(0f, radius * .23f), line, StrokeCap.Round)
                    }
                }
            }
            KbmControlType.LOOK_ORB -> Canvas(Modifier.matchParentSize()) {
                val r = size.minDimension * .24f
                val line = 2.dp.toPx()
                repeat(2) { index ->
                    rotate(index * 180f) {
                        drawArc(Color.White, -135f, 135f, false, center - Offset(r, r),
                            Size(2f * r, 2f * r), style = Stroke(line, cap = StrokeCap.Round))
                        val tip = center + Offset(r, 0f)
                        drawLine(Color.White, tip, tip - Offset(r * .36f, r * .32f), line, StrokeCap.Round)
                        drawLine(Color.White, tip, tip - Offset(-r * .32f, r * .36f), line, StrokeCap.Round)
                    }
                }
            }
            KbmControlType.STICK -> {
                for ((index, key) in "WDSA".withIndex()) {
                    val angle = index * Math.PI / 2.0
                    Text(
                        text = key.toString(),
                        fontSize = (11f * scale).sp,
                        fontWeight = FontWeight.Bold,
                        color = Color.White,
                        modifier = Modifier.absoluteOffset(
                            x = (sin(angle).toFloat() * 44f * scale).dp,
                            y = (-cos(angle).toFloat() * 44f * scale).dp,
                        ),
                    )
                }
                Canvas(Modifier.matchParentSize()) {
                    val (dx, dy) = snapshot.value.stickKnobOffsetPx
                    val thumb = if (pressed) center + Offset(dx, dy) else center
                    drawCircle(KbmHighlight, 37.dp.toPx() * scale, style = Stroke(.75.dp.toPx()))
                    drawCircle(Color.White.copy(alpha = if (pressed) .87f else .58f), 22.dp.toPx() * scale, thumb)
                    drawCircle(Color.White, 22.dp.toPx() * scale, thumb, style = Stroke(.75.dp.toPx()))
                }
            }
            KbmControlType.WHEEL -> Text("★", color = Color.White, fontSize = (23f * scale).sp)
        }
        if (toggled) {
            Box(Modifier.align(Alignment.TopCenter).padding(top = 3.dp)
                .size(6.dp).background(Color(0xFF30D158), CircleShape))
        } else if (isTurbo) {
            Box(Modifier.align(Alignment.TopCenter).padding(top = 3.dp)
                .size(5.dp).background(Color(0xFFFFB340), CircleShape))
        }
    }
}

@Composable
private fun KbmWheel(control: KbmControl, snapshot: State<KbmOverlaySnapshot>) {
    val wheelCenter by remember(snapshot) { derivedStateOf { snapshot.value.wheelCenterPx } }
    val (cx, cy) = wheelCenter ?: return
    val radius = 90.dp * control.scale
    val sectors = remember(control.sectors) { control.normalizedSectors() }
    Box(
        Modifier.absoluteOffset {
            IntOffset((cx - radius.toPx()).roundToInt(), (cy - radius.toPx()).roundToInt())
        }.size(radius * 2f),
        contentAlignment = Alignment.Center,
    ) {
        Canvas(Modifier.matchParentSize()) {
            val r = radius.toPx()
            val cancel = 14.dp.toPx()
            val ring = Stroke(r - cancel)
            val inset = (r - cancel) / 2f
            val highlighted = snapshot.value.wheelHighlightSector
            // Same polar convention as the engine: sector zero at twelve o'clock, clockwise.
            repeat(6) { index ->
                drawArc(
                    if (highlighted == index) Color(0xEE0A84FF) else Color(0xDB16181E),
                    -119f + index * 60f, 58f, false,
                    Offset(inset, inset), Size(r + cancel, r + cancel), style = ring,
                )
            }
            drawCircle(KbmHighlight, r, style = Stroke(.75.dp.toPx()))
            drawCircle(KbmGlass, cancel)
            drawCircle(Color.White.copy(alpha = .6f), cancel, style = Stroke(.75.dp.toPx()))
            val d = 4.dp.toPx()
            drawLine(Color.White, center - Offset(d, d), center + Offset(d, d), 1.5.dp.toPx())
            drawLine(Color.White, center - Offset(d, -d), center + Offset(d, -d), 1.5.dp.toPx())
        }
        for (sector in sectors) {
            val angle = Math.PI * sector.index / 3.0
            val distance = (radius + 14.dp) / 2f
            val label = sector.binding?.compactDisplayText().orEmpty().ifBlank { "·" }
            val sectorFontSize = (when {
                label.length <= 3 -> 11f
                label.length <= 6 -> 9.5f
                else -> 8f
            } * control.scale).sp
            Text(
                text = label,
                color = Color.White,
                fontSize = sectorFontSize,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.absoluteOffset(
                    x = distance * sin(angle).toFloat(),
                    y = distance * -cos(angle).toFloat(),
                ).size(width = radius * .53f, height = radius * .32f),
                textAlign = androidx.compose.ui.text.style.TextAlign.Center,
            )
        }
    }
}
