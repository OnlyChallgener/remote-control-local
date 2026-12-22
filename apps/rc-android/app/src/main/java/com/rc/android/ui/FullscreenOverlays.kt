package com.rc.android.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.input.GameMouseCursor
import com.rc.android.model.CursorVisualState
import com.rc.android.model.HostCursor
import com.rc.android.model.LiveStats
import com.rc.android.model.RcUiState
import com.rc.android.model.TouchMode
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.pow
import kotlin.math.roundToInt

private enum class ScrollWheelDir {
    Up,
    Down,
    Left,
    Right,
}

private data class ScrollChevronGeometry(
    val dir: ScrollWheelDir,
    val center: Offset,
    val path: Path,
)

@Composable
internal fun FullscreenCursorOverlay(
    mouseCursor: GameMouseCursor,
    cursorVisualFlow: StateFlow<CursorVisualState>,
    state: RcUiState,
    externalMouseActive: Boolean,
    hostCursor: State<HostCursor>,
    videoContainerSize: IntSize,
    zoomScale: Float,
    cursorNormX: () -> Float,
    cursorNormY: () -> Float,
    liveStreamToScreen: (Float, Float) -> Offset?,
) {
    if (mouseCursor != GameMouseCursor.SESSION) return
    if (externalMouseActive) return
    val hasContainer = videoContainerSize.width > 0 && videoContainerSize.height > 0
    if (!hasContainer) return
    val showLocalCursor = state.touchMode == TouchMode.Trackpad
    if (!showLocalCursor) {
        val showHostCursor by remember(hostCursor) { derivedStateOf { hostCursor.value.visible } }
        if (!showHostCursor) return
    }
    val glyph by remember(cursorVisualFlow) {
        cursorVisualFlow.map { it.cursorGlyphs[it.currentCursorId] }.distinctUntilChanged()
    }.collectAsState(initial = cursorVisualFlow.value.let { it.cursorGlyphs[it.currentCursorId] })
    val density = LocalDensity.current
    // Phone px per host desktop px: the cursor image arrives at the size the host shows it,
    // so drawing it at this scale makes it as large as on the remote screen, zoom included.
    val hostToScreen = hostDesktopToScreenScale(
        cw = videoContainerSize.width.toFloat(),
        ch = videoContainerSize.height.toFloat(),
        sw = state.streamMeta.width,
        sh = state.streamMeta.height,
        monitor = state.monitors.getOrNull(state.currentMonitorIndex),
        zoom = zoomScale,
    )
    val minCursorSidePx = with(density) { MIN_CURSOR_BOX_DP.dp.toPx() }
    val activeGlyph = glyph
    if (activeGlyph != null) {
        // Size depends only on glyph & zoom; read cursor coordinates inside Modifier.graphicsLayer
        // so cursor motion skips Compose recomposition and layout/placement completely.
        val baseRect = computeCursorOverlayRect(
            cursorX = 0f,
            cursorY = 0f,
            rawW = activeGlyph.width,
            rawH = activeGlyph.height,
            dispW = activeGlyph.displayWidth,
            dispH = activeGlyph.displayHeight,
            hotX = activeGlyph.hotX,
            hotY = activeGlyph.hotY,
            hostToScreen = hostToScreen,
            minCursorSidePx = minCursorSidePx,
        )
        val hotShiftX = activeGlyph.hotX * (baseRect.drawW.toFloat() / activeGlyph.width.coerceAtLeast(1))
        val hotShiftY = activeGlyph.hotY * (baseRect.drawH.toFloat() / activeGlyph.height.coerceAtLeast(1))
        Image(
            bitmap = activeGlyph.bitmap,
            contentDescription = null,
            contentScale = ContentScale.FillBounds,
            filterQuality = FilterQuality.Low,
            modifier = Modifier
                .graphicsLayer {
                    val hc = hostCursor.value
                    val curX = if (hc.visible) hc.normX else cursorNormX()
                    val curY = if (hc.visible) hc.normY else cursorNormY()
                    val pos = liveStreamToScreen(curX, curY)
                    if (pos != null) {
                        translationX = pos.x - hotShiftX
                        translationY = pos.y - hotShiftY
                    } else {
                        translationX = 0f
                        translationY = 0f
                    }
                }
                .size(
                    width = with(density) { baseRect.drawW.toDp() },
                    height = with(density) { baseRect.drawH.toDp() },
                ),
        )
    } else {
        // No shape from the host yet: a Windows arrow is ~17 px tall at 100% scale
        // (path height is 1.12 × s). Cache the local geometry and move via graphicsLayer.
        val s = maxOf(17f * hostToScreen, minCursorSidePx * 0.6f) / 1.12f
        val strokePx = with(density) { 2.6.dp.toPx() }
        val strokePad = strokePx * 0.6f
        val boxW = s * 0.76f + strokePad * 2f
        val boxH = s * 1.12f + strokePad * 2f
        Spacer(
            modifier = Modifier
                .graphicsLayer {
                    val hc = hostCursor.value
                    val curX = if (hc.visible) hc.normX else cursorNormX()
                    val curY = if (hc.visible) hc.normY else cursorNormY()
                    val pos = liveStreamToScreen(curX, curY)
                    if (pos != null) {
                        alpha = 1f
                        translationX = pos.x - strokePad
                        translationY = pos.y - strokePad
                    } else {
                        alpha = 0f
                        translationX = 0f
                        translationY = 0f
                    }
                }
                .size(
                    width = with(density) { boxW.toDp() },
                    height = with(density) { boxH.toDp() },
                )
                .drawWithCache {
                    val path = Path().apply {
                        moveTo(strokePad, strokePad)
                        lineTo(strokePad, strokePad + s)
                        lineTo(strokePad + s * 0.28f, strokePad + s * 0.74f)
                        lineTo(strokePad + s * 0.50f, strokePad + s * 1.12f)
                        lineTo(strokePad + s * 0.66f, strokePad + s * 1.04f)
                        lineTo(strokePad + s * 0.44f, strokePad + s * 0.66f)
                        lineTo(strokePad + s * 0.76f, strokePad + s * 0.62f)
                        close()
                    }
                    val stroke = Stroke(width = strokePx, join = StrokeJoin.Round)
                    onDrawBehind {
                        drawPath(path = path, color = Color(0xCC0D0D12), style = stroke)
                        drawPath(path = path, color = Color.White)
                    }
                },
        )
    }
}

@Composable
internal fun FullscreenTapRippleOverlay(
    touchMode: TouchMode,
    tapPos: State<Offset?>,
    tapIsRight: Boolean,
    rippleProgress: Animatable<Float, AnimationVector1D>,
    longPressAnchor: State<Offset?>,
    longPressProgress: Animatable<Float, AnimationVector1D>,
    directHoldArmedPos: State<Offset?>,
    directDragPos: State<Offset?>,
) {
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val showCanvas by remember(tapPos, longPressAnchor, directHoldArmedPos, directDragPos, rippleProgress, longPressProgress) {
        derivedStateOf {
            (tapPos.value != null && rippleProgress.value < 1f) ||
                (longPressAnchor.value != null && longPressProgress.value > 0f) ||
                (directHoldArmedPos.value != null && directDragPos.value == null)
        }
    }
    val hasDirectDrag by remember(directDragPos) { derivedStateOf { directDragPos.value != null } }
    if (!showCanvas && !hasDirectDrag) return
    val fb = currentFeedbackPrefs
    val allowRipple = if (touchMode == TouchMode.Direct) fb.directRipple else fb.trackpadRipple
    val allowHoldRing = if (touchMode == TouchMode.Direct) fb.directHoldRing else fb.trackpadHoldRing
    if (showCanvas) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val rPos = tapPos.value
            val rp = rippleProgress.value
            if (allowRipple && rPos != null && rp < 1f) {
                val radius = (6.dp + 16.dp * rp).toPx()
                val alpha = (1f - rp).coerceIn(0f, 1f)
                drawCircle(
                    color = (if (tapIsRight) Color(0xFFFFD60A) else Color.White).copy(alpha = alpha * 0.72f),
                    radius = radius,
                    center = rPos,
                    style = Stroke(width = 1.75.dp.toPx()),
                )
            }
            val lpPos = longPressAnchor.value
            val lp = longPressProgress.value
            if (allowHoldRing && lpPos != null && lp > 0f) {
                val ringR = holdRingRadiusDp(touchMode).dp.toPx()
                val topLeft = Offset(lpPos.x - ringR, lpPos.y - ringR)
                val arcSize = Size(ringR * 2f, ringR * 2f)
                drawCircle(
                    color = Color(0xFFFFD60A).copy(alpha = 0.22f),
                    radius = ringR,
                    center = lpPos,
                    style = Stroke(width = 2.5.dp.toPx()),
                )
                drawArc(
                    color = Color(0xFFFFD60A).copy(alpha = 0.9f),
                    startAngle = -90f,
                    sweepAngle = 360f * lp.coerceIn(0f, 1f),
                    useCenter = false,
                    topLeft = topLeft,
                    size = arcSize,
                    style = Stroke(width = 2.75.dp.toPx(), cap = StrokeCap.Round),
                )
            }
            val armedPos = directHoldArmedPos.value
            if (allowHoldRing && armedPos != null && directDragPos.value == null) {
                val ringR = holdRingRadiusDp(touchMode).dp.toPx()
                drawCircle(
                    color = Color(0xFFFFD60A).copy(alpha = 0.95f),
                    radius = ringR,
                    center = armedPos,
                    style = Stroke(width = 2.5.dp.toPx()),
                )
            }
        }
    }
    if (allowHoldRing && hasDirectDrag) {
        val density = LocalDensity.current
        val boxDp = 32.dp
        val halfPx = with(density) { (boxDp * 0.5f).toPx() }
        Spacer(
            modifier = Modifier
                .graphicsLayer {
                    val dPos = directDragPos.value
                    if (dPos != null) {
                        alpha = 1f
                        translationX = dPos.x - halfPx
                        translationY = dPos.y - halfPx
                    } else {
                        alpha = 0f
                    }
                }
                .size(boxDp)
                .drawWithCache {
                    val ringR = 14.dp.toPx()
                    val stroke = Stroke(width = 2.dp.toPx())
                    onDrawBehind {
                        drawCircle(color = Color(0xFF4DA3FF).copy(alpha = 0.24f), radius = ringR)
                        drawCircle(color = Color(0xFF4DA3FF).copy(alpha = 0.92f), radius = ringR, style = stroke)
                    }
                },
        )
    }
}

/** Live FPS + RTT badge (never intercepts touch). Reads [liveStats] here so its 4 Hz updates recompose only the badge. */
@Composable
internal fun StatsHudBadge(
    liveStats: State<LiveStats>,
    modifier: Modifier = Modifier,
    vpnActive: Boolean = false,
) {
    val stats = liveStats.value
    val vpnDegraded = vpnActive && (
        stats.pathKind == "public" ||
            (stats.pathKind == "relay" && stats.rttMs >= 150)
        )
    val hudText = buildString {
        if (stats.fps > 0) append("${stats.fps} fps")
        if (stats.rttMs > 0) {
            if (isNotEmpty()) append(" · ")
            append("${stats.rttMs} ms")
        }
        if (vpnDegraded) {
            if (isNotEmpty()) append(" · ")
            append("VPN")
        }
    }
    if (hudText.isEmpty()) return
    Box(
        modifier = modifier
            .displayCutoutPadding()
            .padding(start = 12.dp, top = 12.dp)
            .clip(RoundedCornerShape(999.dp))
            .background(Color(0x730E1014))
            .border(0.5.dp, Color(0x2BFFFFFF), RoundedCornerShape(999.dp))
            .padding(horizontal = 9.dp, vertical = 4.dp),
    ) {
        Text(
            text = hudText,
            color = if (vpnDegraded) Color(0xFFFFD60A) else Color(0xE6FFFFFF),
            style = TextStyle(
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
                fontFeatureSettings = "tnum",
            ),
            maxLines = 1,
        )
    }
}

// Airy light-gray translucent glass matching idle floating capsule lightness
private val panGlassFill = Brush.verticalGradient(
    listOf(Color(0x5C4C505E), Color(0x4A2B2E38)),
)
private val panGlassRim = Brush.linearGradient(
    0.0f to Color(0x5CFFFFFF),
    0.35f to Color(0x1EFFFFFF),
    0.65f to Color(0x0DFFFFFF),
    1.0f to Color(0x2BFFFFFF),
)
private val panKnobRim = Brush.verticalGradient(
    0.0f to Color(0x8AFFFFFF),
    0.50f to Color(0x28FFFFFF),
    1.0f to Color(0x14FFFFFF),
)
private val panSheen = Brush.verticalGradient(
    0.0f to Color(0x24FFFFFF),
    0.26f to Color.Transparent,
)

/**
 * Apple Liquid Glass pan joystick (left thumb) ported 1:1 from `android-v2.html` (`.joy.glass.dk` + `.k`).
 * Dark frosted circular glass body with top specular sheen & diagonal rim + translucent glass knob.
 */
@Composable
internal fun VirtualPanJoystick(
    outerSizeDp: Float,
    onPanVelocity: (nx: Float, ny: Float, dtSec: Float) -> Unit,
    onRelease: () -> Unit = {},
    modifier: Modifier = Modifier,
) {
    val currentOnPan by rememberUpdatedState(onPanVelocity)
    val currentOnRelease by rememberUpdatedState(onRelease)
    val hapticContext = LocalContext.current
    val density = LocalDensity.current
    val scope = rememberCoroutineScope()

    val knobSizeDp = outerSizeDp * 0.39f
    val maxTravelPx = with(density) { ((outerSizeDp - knobSizeDp) * 0.48f).dp.toPx() }.coerceAtLeast(1f)
    val currentMaxTravelPx by rememberUpdatedState(maxTravelPx)

    var knobX by remember { mutableFloatStateOf(0f) }
    var knobY by remember { mutableFloatStateOf(0f) }
    var active by remember { mutableStateOf(false) }
    val springHolder = remember { object { var job: Job? = null } }

    val baseAlphaState = animateFloatAsState(
        targetValue = if (active) 0.88f else 0.36f,
        animationSpec = tween(160),
        label = "joyAlpha",
    )
    val knobScaleState = animateFloatAsState(
        targetValue = if (active) 1.07f else 1f,
        animationSpec = spring(
            dampingRatio = Spring.DampingRatioNoBouncy,
            stiffness = Spring.StiffnessMedium,
        ),
        label = "joyKnobScale",
    )

    LaunchedEffect(active) {
        if (!active) return@LaunchedEffect
        var rested = false
        snapshotFlow {
            active && hypot(
                (knobX / currentMaxTravelPx).coerceIn(-1f, 1f).toDouble(),
                (knobY / currentMaxTravelPx).coerceIn(-1f, 1f).toDouble(),
            ).toFloat() > 0.06f
        }.collectLatest { moving ->
            if (!moving) {
                rested = true
                return@collectLatest
            }
            // On re-entry use time since waking, never the whole idle interval. A fresh
            // press outside the dead zone still uses its first frame as the baseline.
            var lastNs = if (rested) System.nanoTime() else 0L
            while (true) {
                withFrameNanos { nowNs ->
                    if (lastNs != 0L) {
                        val dt = ((nowNs - lastNs) / 1_000_000_000f).coerceIn(0f, 0.05f)
                        val travel = currentMaxTravelPx
                        val rawNx = (knobX / travel).coerceIn(-1f, 1f)
                        val rawNy = (knobY / travel).coerceIn(-1f, 1f)
                        val mag = hypot(rawNx.toDouble(), rawNy.toDouble()).toFloat().coerceAtMost(1f)
                        val deadzone = 0.06f
                        if (mag > deadzone) {
                            val remapped = ((mag - deadzone) / (1f - deadzone)).coerceIn(0f, 1f)
                            val curved = remapped.pow(1.4f)
                            val scale = curved / mag
                            currentOnPan(rawNx * scale, rawNy * scale, dt)
                        }
                    }
                    lastNs = nowNs
                }
            }
        }
    }

    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    Box(
        modifier = modifier
            .size(outerSizeDp.dp)
            .graphicsLayer {
                alpha = baseAlphaState.value
                compositingStrategy = CompositingStrategy.ModulateAlpha
            }
            .clip(CircleShape)
            .background(panGlassFill)
            .drawWithContent {
                drawContent()
                drawCircle(brush = panSheen)
            }
            .border(width = 0.85.dp, brush = panGlassRim, shape = CircleShape)
            .pointerInput(Unit) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    down.consume()
                    springHolder.job?.cancel()
                    springHolder.job = null
                    active = true
                    playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)

                    fun updateStick(pos: Offset) {
                        val center = Offset(size.width * 0.5f, size.height * 0.5f)
                        val travel = currentMaxTravelPx
                        var dx = pos.x - center.x
                        var dy = pos.y - center.y
                        val dist = hypot(dx.toDouble(), dy.toDouble()).toFloat()
                        if (dist > travel && dist > 0f) {
                            val k = travel / dist
                            dx *= k
                            dy *= k
                        }
                        knobX = dx
                        knobY = dy
                    }

                    val pointerId = down.id
                    try {
                        updateStick(down.position)
                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull { it.id == pointerId } ?: break
                            change.consume()
                            if (!change.pressed) break
                            updateStick(change.position)
                        }
                    } finally {
                        active = false
                        currentOnRelease()
                        if (scope.isActive) {
                            springHolder.job = scope.launch {
                                animate(
                                    typeConverter = Offset.VectorConverter,
                                    initialValue = Offset(knobX, knobY),
                                    targetValue = Offset.Zero,
                                    animationSpec = spring(
                                        dampingRatio = Spring.DampingRatioMediumBouncy,
                                        stiffness = Spring.StiffnessMedium,
                                    ),
                                ) { value, _ ->
                                    if (!active) {
                                        knobX = value.x
                                        knobY = value.y
                                    }
                                }
                            }
                        } else {
                            knobX = 0f
                            knobY = 0f
                        }
                    }
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        // Frosted glass inner thumb knob (`.joy .k`)
        Box(
            modifier = Modifier
                .offset { IntOffset(knobX.roundToInt(), knobY.roundToInt()) }
                .graphicsLayer {
                    val s = knobScaleState.value
                    scaleX = s
                    scaleY = s
                }
                .size(knobSizeDp.dp)
                .clip(CircleShape)
                .background(if (active) Color(0x78FFFFFF) else Color(0x52FFFFFF))
                .border(width = 0.85.dp, brush = panKnobRim, shape = CircleShape),
        )
    }
}

/**
 * Apple Liquid Glass circular scroll wheel (bottom-right) ported 1:1 from `android-v2.html`
 * (`.wheel.glass.dk` + `.wheel::before` + `.wheel .a`), tuned to airy light-gray idle
 * translucency matching the unactivated fullscreen capsule.
 */
@Composable
internal fun VirtualScrollWheel(
    outerSizeDp: Float,
    onScrollStart: () -> Unit,
    onWheelStep: (delta: Int, horizontal: Boolean) -> Unit,
    modifier: Modifier = Modifier,
    dragging: Boolean = false,
    onCenterDragStart: (Offset) -> Unit = {},
    onCenterDrag: (Offset) -> Unit = {},
    onCenterDragEnd: () -> Unit = {},
) {
    val currentOnScrollStart by rememberUpdatedState(onScrollStart)
    val currentOnWheelStep by rememberUpdatedState(onWheelStep)
    val currentOnCenterDragStart by rememberUpdatedState(onCenterDragStart)
    val currentOnCenterDrag by rememberUpdatedState(onCenterDrag)
    val currentOnCenterDragEnd by rememberUpdatedState(onCenterDragEnd)
    val hapticContext = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val density = LocalDensity.current
    val hubDragSlopPx = with(density) { 10.dp.toPx() }

    var activeDir by remember { mutableStateOf<ScrollWheelDir?>(null) }
    var dirEpoch by remember { mutableIntStateOf(0) }
    var wheelCoords by remember { mutableStateOf<LayoutCoordinates?>(null) }

    val wheelAlphaState = animateFloatAsState(
        targetValue = if (dragging) 0.95f else if (activeDir != null) 0.90f else 0.36f,
        animationSpec = tween(160),
        label = "scrollWheelAlpha",
    )

    fun emitStep(dir: ScrollWheelDir) {
        when (dir) {
            ScrollWheelDir.Up -> currentOnWheelStep(120, false)
            ScrollWheelDir.Down -> currentOnWheelStep(-120, false)
            ScrollWheelDir.Left -> currentOnWheelStep(-120, true)
            ScrollWheelDir.Right -> currentOnWheelStep(120, true)
        }
    }

    LaunchedEffect(activeDir, dirEpoch) {
        val dir = activeDir ?: return@LaunchedEffect
        val epoch = dirEpoch
        delay(260L)
        while (activeDir == dir && dirEpoch == epoch) {
            emitStep(dir)
            delay(75L)
        }
    }

    Box(
        modifier = modifier
            .size(outerSizeDp.dp)
            .onGloballyPositioned { wheelCoords = it }
            .pointerInput(Unit) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    val cx = size.width * 0.5f
                    val cy = size.height * 0.5f
                    val outerR = minOf(cx, cy)
                    val innerR = outerR * 0.42f

                    fun resolveDir(pos: Offset): ScrollWheelDir? {
                        val dx = pos.x - cx
                        val dy = pos.y - cy
                        val dist = hypot(dx.toDouble(), dy.toDouble()).toFloat()
                        if (dist < innerR * 0.62f || dist > outerR * 1.18f) return null
                        return if (abs(dy) >= abs(dx)) {
                            if (dy < 0f) ScrollWheelDir.Up else ScrollWheelDir.Down
                        } else {
                            if (dx < 0f) ScrollWheelDir.Left else ScrollWheelDir.Right
                        }
                    }

                    val initialDir = resolveDir(down.position)
                    if (initialDir == null) {
                        down.consume()
                        val downDist = hypot(
                            (down.position.x - cx).toDouble(),
                            (down.position.y - cy).toDouble(),
                        ).toFloat()
                        val startCoords = wheelCoords?.takeIf { it.isAttached }
                        if (downDist <= innerR * 0.92f && startCoords != null) {
                            val pointerId = down.id
                            val downRoot = startCoords.localToRoot(down.position)
                            var lastRoot = downRoot
                            val abortedEarly = withTimeoutOrNull(260L) {
                                while (true) {
                                    val ev = awaitPointerEvent()
                                    val ch = ev.changes.firstOrNull { it.id == pointerId } ?: return@withTimeoutOrNull true
                                    ch.consume()
                                    if (!ch.pressed) return@withTimeoutOrNull true
                                    val curCoords = wheelCoords?.takeIf { it.isAttached } ?: return@withTimeoutOrNull true
                                    lastRoot = curCoords.localToRoot(ch.position)
                                    if ((lastRoot - downRoot).getDistance() > hubDragSlopPx) {
                                        return@withTimeoutOrNull true
                                    }
                                }
                                @Suppress("UNREACHABLE_CODE")
                                true
                            } ?: false

                            if (!abortedEarly) {
                                playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                                currentOnCenterDragStart(lastRoot)
                                try {
                                    while (true) {
                                        val ev = awaitPointerEvent()
                                        val ch = ev.changes.firstOrNull { it.id == pointerId } ?: break
                                        ch.consume()
                                        if (!ch.pressed) break
                                        val curCoords = wheelCoords?.takeIf { it.isAttached } ?: continue
                                        currentOnCenterDrag(curCoords.localToRoot(ch.position))
                                    }
                                } finally {
                                    currentOnCenterDragEnd()
                                }
                            }
                            return@awaitEachGesture
                        }
                        do {
                            val ev = awaitPointerEvent()
                            ev.changes.forEach { it.consume() }
                        } while (ev.changes.any { it.pressed })
                        return@awaitEachGesture
                    }

                    down.consume()
                    currentOnScrollStart()
                    playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                    activeDir = initialDir
                    dirEpoch++
                    emitStep(initialDir)

                    val pointerId = down.id
                    try {
                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull { it.id == pointerId } ?: break
                            change.consume()
                            if (!change.pressed) break
                            val nextDir = resolveDir(change.position)
                            if (nextDir != activeDir) {
                                activeDir = nextDir
                                if (nextDir != null) {
                                    dirEpoch++
                                    playTouchHaptic(hapticContext, currentFeedbackPrefs.keyboardWheelHaptic)
                                    emitStep(nextDir)
                                }
                            }
                        }
                    } finally {
                        activeDir = null
                    }
                }
            }
            .graphicsLayer {
                alpha = wheelAlphaState.value
                val sc = if (dragging) 1.06f else 1f
                scaleX = sc
                scaleY = sc
                compositingStrategy = CompositingStrategy.ModulateAlpha
            }
            .clip(CircleShape)
            .background(panGlassFill)
            .then(
                if (dragging) {
                    Modifier.border(
                        width = 1.dp,
                        brush = Brush.verticalGradient(
                            listOf(Color(0xA6FFFFFF), Color(0x40FFFFFF)),
                        ),
                        shape = CircleShape,
                    )
                } else {
                    Modifier.border(width = 0.85.dp, brush = panGlassRim, shape = CircleShape)
                },
            )
            .semantics { contentDescription = "Scroll wheel" },
    ) {
        Spacer(
            modifier = Modifier
                .fillMaxSize()
                .drawWithCache {
                    val cx = size.width * 0.5f
                    val cy = size.height * 0.5f
                    val centerOffset = Offset(cx, cy)
                    val outerR = minOf(cx, cy)
                    val innerR = outerR * 0.42f
                    val midR = (outerR + innerR) * 0.5f
                    val ringW = outerR - innerR
                    val spotR = ringW * 0.44f
                    val sheenBrush = Brush.verticalGradient(
                        0.0f to Color(0x22FFFFFF),
                        0.26f to Color.Transparent,
                    )
                    val innerStroke = Stroke(width = 0.9.dp.toPx())
                    val arm = 3.8.dp.toPx()
                    val depth = 2.6.dp.toPx()
                    val chevStroke = Stroke(
                        width = 2.1.dp.toPx(),
                        cap = StrokeCap.Round,
                        join = StrokeJoin.Round,
                    )
                    val chevrons = listOf(
                        ScrollWheelDir.Up,
                        ScrollWheelDir.Down,
                        ScrollWheelDir.Left,
                        ScrollWheelDir.Right,
                    ).map { dir ->
                        val center = when (dir) {
                            ScrollWheelDir.Up -> Offset(cx, cy - midR)
                            ScrollWheelDir.Down -> Offset(cx, cy + midR)
                            ScrollWheelDir.Left -> Offset(cx - midR, cy)
                            ScrollWheelDir.Right -> Offset(cx + midR, cy)
                        }
                        val path = Path().apply {
                            when (dir) {
                                ScrollWheelDir.Up -> {
                                    moveTo(center.x - arm, center.y + depth * 0.55f)
                                    lineTo(center.x, center.y - depth * 0.95f)
                                    lineTo(center.x + arm, center.y + depth * 0.55f)
                                }
                                ScrollWheelDir.Down -> {
                                    moveTo(center.x - arm, center.y - depth * 0.55f)
                                    lineTo(center.x, center.y + depth * 0.95f)
                                    lineTo(center.x + arm, center.y - depth * 0.55f)
                                }
                                ScrollWheelDir.Left -> {
                                    moveTo(center.x + depth * 0.55f, center.y - arm)
                                    lineTo(center.x - depth * 0.95f, center.y)
                                    lineTo(center.x + depth * 0.55f, center.y + arm)
                                }
                                ScrollWheelDir.Right -> {
                                    moveTo(center.x - depth * 0.55f, center.y - arm)
                                    lineTo(center.x + depth * 0.95f, center.y)
                                    lineTo(center.x - depth * 0.55f, center.y + arm)
                                }
                            }
                        }
                        ScrollChevronGeometry(dir = dir, center = center, path = path)
                    }

                    onDrawBehind {
                        val pressedDir = activeDir

                        // Top specular sheen matching `.glass::before`
                        drawCircle(brush = sheenBrush)

                        // Recessed center circle: soft airy mist so it stays light over white pages
                        drawCircle(
                            color = Color(0x24000000),
                            radius = innerR,
                            center = centerOffset,
                        )
                        drawCircle(
                            color = Color(0x29FFFFFF),
                            radius = innerR,
                            center = centerOffset,
                            style = innerStroke,
                        )

                        // 4 sleek SF-style chevrons (`.wheel .a`) with soft frosted press pill
                        for (chev in chevrons) {
                            val pressed = pressedDir == chev.dir
                            if (pressed) {
                                drawCircle(
                                    color = Color(0x38FFFFFF),
                                    radius = spotR,
                                    center = chev.center,
                                )
                            }
                            drawPath(
                                path = chev.path,
                                color = if (pressed) Color.White else Color(0xE8FFFFFF),
                                style = chevStroke,
                            )
                        }
                    }
                },
        )
    }
}
