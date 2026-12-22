package com.rc.android.ui

import android.content.Context
import android.content.res.Configuration
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Keyboard
import androidx.compose.material.icons.rounded.MoreHoriz
import androidx.compose.material.icons.rounded.Mouse
import androidx.compose.material.icons.rounded.ScreenRotation
import androidx.compose.material.icons.rounded.SportsEsports
import androidx.compose.material.icons.rounded.TouchApp
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.State
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.model.RcUiState
import com.rc.android.model.TouchMode
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.math.roundToInt

internal enum class CapsuleShape(val key: String) {
    Horizontal("h"),
    Vertical("v"),
    ;

    companion object {
        fun fromKey(key: String?): CapsuleShape =
            entries.firstOrNull { it.key == key } ?: Horizontal
    }
}

private enum class CapsuleSnapEdge { Left, Right, Top, Bottom }

private val capsuleRound = RoundedCornerShape(999.dp)
private val guideGlassH = Brush.horizontalGradient(listOf(Color(0x28FFFFFF), Color(0x70FFFFFF), Color(0x28FFFFFF)))
private val guideGlassV = Brush.verticalGradient(listOf(Color(0x28FFFFFF), Color(0x70FFFFFF), Color(0x28FFFFFF)))
private val dragGlassRim = Brush.verticalGradient(listOf(Color(0xA6FFFFFF), Color(0x40FFFFFF)))
private val tabTop = RoundedCornerShape(bottomStart = 6.dp, bottomEnd = 6.dp)
private val tabBottom = RoundedCornerShape(topStart = 6.dp, topEnd = 6.dp)
private val tabLeft = RoundedCornerShape(topEnd = 6.dp, bottomEnd = 6.dp)
private val tabRight = RoundedCornerShape(topStart = 6.dp, bottomStart = 6.dp)

internal data class CapsuleLayoutState(
    val nx: Float = 0.5f,
    val ny: Float = 0.06f,
    val shape: CapsuleShape = CapsuleShape.Horizontal,
)

internal object CapsuleLayoutStore {
    private const val PREFS = "rc_fullscreen_capsule"
    private const val KEY_EDGE_AUTO_HIDE = "edge_auto_hide_v2"

    fun isEdgeAutoHide(context: Context): Boolean =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getBoolean(KEY_EDGE_AUTO_HIDE, false)

    fun setEdgeAutoHide(context: Context, enabled: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit().putBoolean(KEY_EDGE_AUTO_HIDE, enabled).apply()
    }

    fun load(context: Context, landscape: Boolean): CapsuleLayoutState {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val key = if (landscape) "cap_land_v1" else "cap_port_v1"
        val raw = prefs.getString(key, null) ?: return CapsuleLayoutState(
            nx = 0.5f,
            ny = if (landscape) 0.08f else 0.065f,
            shape = CapsuleShape.Horizontal,
        )
        val parts = raw.split(',')
        if (parts.size < 3) return CapsuleLayoutState()
        return CapsuleLayoutState(
            nx = (parts[0].toFloatOrNull() ?: 0.5f).coerceIn(0f, 1f),
            ny = (parts[1].toFloatOrNull() ?: 0.065f).coerceIn(0f, 1f),
            shape = CapsuleShape.fromKey(parts[2]),
        )
    }

    fun save(context: Context, landscape: Boolean, st: CapsuleLayoutState) {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val key = if (landscape) "cap_land_v1" else "cap_port_v1"
        prefs.edit().putString(
            key,
            String.format(java.util.Locale.US, "%.4f,%.4f,%s", st.nx.coerceIn(0f, 1f), st.ny.coerceIn(0f, 1f), st.shape.key),
        ).apply()
    }

    fun loadPanelPos(context: Context, tag: String, landscape: Boolean): Offset? {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val raw = prefs.getString("${tag}_${if (landscape) "land" else "port"}_v1", null) ?: return null
        val p = raw.split(',')
        if (p.size < 2) return null
        val nx = p[0].toFloatOrNull() ?: return null
        val ny = p[1].toFloatOrNull() ?: return null
        return Offset(nx.coerceIn(0.05f, 0.95f), ny.coerceIn(0.05f, 0.95f))
    }

    fun savePanelPos(context: Context, tag: String, landscape: Boolean, pos: Offset) {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        prefs.edit().putString(
            "${tag}_${if (landscape) "land" else "port"}_v1",
            String.format(java.util.Locale.US, "%.4f,%.4f", pos.x.coerceIn(0.05f, 0.95f), pos.y.coerceIn(0.05f, 0.95f)),
        ).apply()
    }
}

@Composable
internal fun FullscreenCapsuleOverlay(
    state: RcUiState,
    screenW: Float,
    screenH: Float,
    edgePadPx: Float,
    topSafePx: Float,
    bottomSafePx: Float,
    capsuleAlphaState: State<Float>,
    capsuleGrow: Float,
    capsuleDimmed: Boolean,
    edgeAutoHide: Boolean,
    menuExpanded: Boolean,
    menuPage: ControlCenterPage,
    inputBarOpen: Boolean,
    previewMorphBar: Boolean,
    zoomScale: Float,
    hasUnsentDraft: Boolean,
    popoverTopPadDpState: MutableState<Dp>,
    capsuleAtTopCenterState: MutableState<Boolean>? = null,
    onTouchCapsule: () -> Unit,
    onUndimCapsule: () -> Unit,
    onReturnToHub: () -> Unit,
    onSetTouchMode: (TouchMode) -> Unit,
    onShowToast: (String) -> Unit,
    onResetZoom: () -> Unit,
    onToggleKeyboard: () -> Unit,
    onToggleOrientation: () -> Unit,
    onMenuExpandedChange: (Boolean) -> Unit,
    onOpenControlCenter: (ControlCenterPage) -> Unit,
) {
    val s = RcL10n.current
    val context = LocalContext.current
    val density = LocalDensity.current
    val capCfg = LocalConfiguration.current
    val capLandscape = capCfg.orientation == Configuration.ORIENTATION_LANDSCAPE

    var capState by remember(capLandscape) {
        mutableStateOf(CapsuleLayoutStore.load(context, capLandscape))
    }
    fun updateCapState(next: CapsuleLayoutState) {
        val clamped = next.copy(
            nx = next.nx.coerceIn(0f, 1f),
            ny = next.ny.coerceIn(0f, 1f),
        )
        capState = clamped
        CapsuleLayoutStore.save(context, capLandscape, clamped)
    }

    var capMeasured by remember { mutableStateOf(IntSize.Zero) }
    var capCoords by remember { mutableStateOf<LayoutCoordinates?>(null) }
    var capDragging by remember { mutableStateOf(false) }
    var capDragPos by remember { mutableStateOf(Offset.Zero) }
    var capDragFingerRoot by remember { mutableStateOf(Offset.Zero) }
    var capDragStartFingerRoot by remember { mutableStateOf(Offset.Zero) }
    var capDragStartTopLeft by remember { mutableStateOf(Offset.Zero) }
    var capSnapEdge by remember { mutableStateOf<CapsuleSnapEdge?>(null) }

    val topBottomBandPx = with(density) { 22.dp.toPx() }
    val topBottomCapProximityPx = with(density) { 10.dp.toPx() }
    val sideVerticalGuardPx = with(density) { 36.dp.toPx() }
    val sideFingerThresholdPx = with(density) { 48.dp.toPx() }
    val sideCapProximityPx = with(density) { 14.dp.toPx() }
    val capDragSlopPx = with(density) { 8.dp.toPx() }

    val capW = capMeasured.width.toFloat().coerceAtLeast(with(density) { 42.dp.toPx() })
    val isLandCap = capCfg.orientation == Configuration.ORIENTATION_LANDSCAPE
    val capH = capMeasured.height.toFloat().coerceAtLeast(with(density) { (if (isLandCap) 34.dp else 38.dp).toPx() })
    val layoutDirection = LocalLayoutDirection.current
    val leftSafePx = maxOf(
        WindowInsets.displayCutout.getLeft(density, layoutDirection).toFloat(),
        edgePadPx,
    )
    val rightSafePx = maxOf(
        WindowInsets.displayCutout.getRight(density, layoutDirection).toFloat(),
        edgePadPx,
    )
    val maxCapX = (screenW - capW - rightSafePx).coerceAtLeast(leftSafePx)
    val maxCapY = (screenH - capH - bottomSafePx).coerceAtLeast(topSafePx)
    val baseCapX = (capState.nx * screenW - capW / 2f).coerceIn(leftSafePx, maxCapX)
    val baseCapY = (capState.ny * screenH - capH / 2f).coerceIn(topSafePx, maxCapY)

    // Show raw drag coordinates immediately, then start the original springs at release.
    var releaseOrigin by remember { mutableStateOf<Offset?>(null) }
    val capPosition: () -> Offset = if (capDragging) {
        { capDragPos }
    } else {
        val spec = spring<Float>(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = Spring.StiffnessMediumLow)
        val settledCapX by animateFloatAsState(releaseOrigin?.x ?: baseCapX, spec, label = "capSettleX")
        val settledCapY by animateFloatAsState(releaseOrigin?.y ?: baseCapY, spec, label = "capSettleY")
        val position = { Offset(settledCapX, settledCapY) }
        LaunchedEffect(releaseOrigin) {
            if (releaseOrigin != null) releaseOrigin = null
        }
        position
    }

    val latestCapState by rememberUpdatedState(capState)
    val latestScreenW by rememberUpdatedState(screenW)
    val latestScreenH by rememberUpdatedState(screenH)
    val latestCapW by rememberUpdatedState(capW)
    val latestCapH by rememberUpdatedState(capH)
    val latestMaxCapX by rememberUpdatedState(maxCapX)
    val latestMaxCapY by rememberUpdatedState(maxCapY)
    val latestLeftSafePx by rememberUpdatedState(leftSafePx)
    val latestRightSafePx by rememberUpdatedState(rightSafePx)
    val latestTopSafePx by rememberUpdatedState(topSafePx)
    val latestCapPosition by rememberUpdatedState(capPosition)
    val latestCapDragging by rememberUpdatedState(capDragging)
    val latestUpdateCapState by rememberUpdatedState<(CapsuleLayoutState) -> Unit> { updateCapState(it) }

    fun detectSnapEdge(fingerX: Float, fingerY: Float, capX: Float, capY: Float): CapsuleSnapEdge? {
        val sw = latestScreenW
        val sh = latestScreenH
        val cw = latestCapW
        val ch = latestCapH
        val leftSafe = latestLeftSafePx
        val rightSafe = latestRightSafePx
        val topSafe = latestTopSafePx
        // Check Top & Bottom first when clearly at top/bottom bezel.
        if (fingerY <= topSafe + topBottomBandPx || capY <= topSafe + topBottomCapProximityPx) {
            return CapsuleSnapEdge.Top
        }
        if (fingerY >= sh - bottomSafePx - topBottomBandPx || (capY + ch) >= sh - bottomSafePx - topBottomCapProximityPx) {
            return CapsuleSnapEdge.Bottom
        }
        // Snap Left/Right as soon as EITHER the capsule's own edge hits the side bezel OR the finger nears the bezel.
        if (fingerY > topSafe + sideVerticalGuardPx && fingerY < sh - bottomSafePx - sideVerticalGuardPx) {
            if (capX <= leftSafe + sideCapProximityPx || fingerX <= leftSafe + sideFingerThresholdPx) return CapsuleSnapEdge.Left
            if ((capX + cw) >= sw - rightSafe - sideCapProximityPx || fingerX >= sw - rightSafe - sideFingerThresholdPx) return CapsuleSnapEdge.Right
        }
        return null
    }

    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    fun beginCapDrag(fingerRoot: Offset) {
        onTouchCapsule()
        val pos = latestCapPosition()
        val startTopLeft = Offset(
            pos.x.coerceIn(latestLeftSafePx, latestMaxCapX),
            pos.y.coerceIn(latestTopSafePx, latestMaxCapY),
        )
        capDragStartFingerRoot = fingerRoot
        capDragFingerRoot = fingerRoot
        capDragStartTopLeft = startTopLeft
        capDragPos = startTopLeft
        capDragging = true
        capSnapEdge = null
        playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
    }

    fun updateCapDrag(fingerRoot: Offset) {
        capDragFingerRoot = fingerRoot
        val nxPx = (capDragStartTopLeft.x + (fingerRoot.x - capDragStartFingerRoot.x))
            .coerceIn(latestLeftSafePx, latestMaxCapX)
        val nyPx = (capDragStartTopLeft.y + (fingerRoot.y - capDragStartFingerRoot.y))
            .coerceIn(latestTopSafePx, latestMaxCapY)
        capDragPos = Offset(nxPx, nyPx)
        capSnapEdge = detectSnapEdge(fingerRoot.x, fingerRoot.y, nxPx, nyPx)
    }

    fun endCapDrag() {
        if (!capDragging) return
        val finalX = capDragPos.x.coerceIn(latestLeftSafePx, latestMaxCapX)
        val finalY = capDragPos.y.coerceIn(latestTopSafePx, latestMaxCapY)
        val sw = latestScreenW
        val sh = latestScreenH
        val cw = latestCapW
        val ch = latestCapH
        val edge = detectSnapEdge(capDragFingerRoot.x, capDragFingerRoot.y, finalX, finalY)
        val prev = latestCapState
        val nextState = when (edge) {
            CapsuleSnapEdge.Left -> {
                prev.copy(nx = 0f, ny = (finalY + ch / 2f) / sh, shape = CapsuleShape.Vertical)
            }
            CapsuleSnapEdge.Right -> {
                prev.copy(nx = 1f, ny = (finalY + ch / 2f) / sh, shape = CapsuleShape.Vertical)
            }
            CapsuleSnapEdge.Top -> {
                prev.copy(
                    nx = (finalX + cw / 2f) / sw,
                    ny = 0f,
                    shape = CapsuleShape.Horizontal,
                )
            }
            CapsuleSnapEdge.Bottom -> {
                prev.copy(nx = (finalX + cw / 2f) / sw, ny = 1f, shape = CapsuleShape.Horizontal)
            }
            null -> prev.copy(
                nx = (finalX + cw / 2f) / sw,
                ny = (finalY + ch / 2f) / sh,
            )
        }
        releaseOrigin = capDragPos
        capDragging = false
        capSnapEdge = null
        latestUpdateCapState(nextState)
    }

    // Apple Liquid Glass bezel dock preview: sleek translucent frosted-glass hairline that follows
    // the exact release position along the target bezel (128dp × 3.5dp, soft specular glass rim).
    if (capDragging && capSnapEdge != null) {
        val glassRim = Color(0x80FFFFFF)
        val glassBacking = Color(0x3D1C1C1E)
        val guideLenDp = 128.dp
        val guideThickDp = 3.5.dp
        val guideLenPx = with(density) { guideLenDp.toPx() }
        val guidePadPx = with(density) { 3.dp.toPx() }
        fun guideX() = (capDragPos.x + capW / 2f - guideLenPx / 2f)
            .coerceIn(leftSafePx, (screenW - guideLenPx - rightSafePx).coerceAtLeast(leftSafePx))
        fun guideY() = (capDragPos.y + capH / 2f - guideLenPx / 2f)
            .coerceIn(topSafePx, (screenH - guideLenPx - bottomSafePx).coerceAtLeast(topSafePx))
        when (capSnapEdge) {
            CapsuleSnapEdge.Left -> Box(
                modifier = Modifier
                    .offset { IntOffset(guidePadPx.roundToInt(), guideY().roundToInt()) }
                    .width(guideThickDp)
                    .height(guideLenDp)
                    .clip(capsuleRound)
                    .background(glassBacking)
                    .background(guideGlassV)
                    .border(0.5.dp, glassRim, capsuleRound),
            )
            CapsuleSnapEdge.Right -> Box(
                modifier = Modifier
                    .offset {
                        IntOffset(
                            (screenW - with(density) { guideThickDp.toPx() } - guidePadPx).roundToInt(),
                            guideY().roundToInt(),
                        )
                    }
                    .width(guideThickDp)
                    .height(guideLenDp)
                    .clip(capsuleRound)
                    .background(glassBacking)
                    .background(guideGlassV)
                    .border(0.5.dp, glassRim, capsuleRound),
            )
            CapsuleSnapEdge.Top -> Box(
                modifier = Modifier
                    .offset { IntOffset(guideX().roundToInt(), guidePadPx.roundToInt()) }
                    .width(guideLenDp)
                    .height(guideThickDp)
                    .clip(capsuleRound)
                    .background(glassBacking)
                    .background(guideGlassH)
                    .border(0.5.dp, glassRim, capsuleRound),
            )
            CapsuleSnapEdge.Bottom -> Box(
                modifier = Modifier
                    .offset {
                        IntOffset(
                            guideX().roundToInt(),
                            (screenH - with(density) { guideThickDp.toPx() } - guidePadPx).roundToInt(),
                        )
                    }
                    .width(guideLenDp)
                    .height(guideThickDp)
                    .clip(capsuleRound)
                    .background(glassBacking)
                    .background(guideGlassH)
                    .border(0.5.dp, glassRim, capsuleRound),
            )
            null -> Unit
        }
    }

    // Long-press (350ms) anywhere on the capsule body initiates zero-jitter root-coord drag
    // via PointerEventPass.Initial so child liquidPress buttons never block it, and consumes
    // all subsequent events once active so button onClick never fires on release.
    val capsuleLongPressDragModifier = Modifier.pointerInput(Unit) {
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            if (down.type == PointerType.Mouse) return@awaitEachGesture
            val startCoords = capCoords?.takeIf { it.isAttached } ?: return@awaitEachGesture
            val downRoot = startCoords.localToRoot(down.position)
            var lastRoot = downRoot
            val pointerId = down.id

            val abortedEarly = withTimeoutOrNull(350L) {
                while (true) {
                    val ev = awaitPointerEvent(PointerEventPass.Initial)
                    val ch = ev.changes.firstOrNull { it.id == pointerId } ?: return@withTimeoutOrNull true
                    if (!ch.pressed || latestCapDragging) return@withTimeoutOrNull true
                    val curCoords = capCoords?.takeIf { it.isAttached } ?: return@withTimeoutOrNull true
                    lastRoot = curCoords.localToRoot(ch.position)
                    if ((lastRoot - downRoot).getDistance() > capDragSlopPx) {
                        return@withTimeoutOrNull true
                    }
                }
                @Suppress("UNREACHABLE_CODE")
                true
            } ?: false

            if (abortedEarly || latestCapDragging) return@awaitEachGesture

            beginCapDrag(lastRoot)
            try {
                while (true) {
                    val ev = awaitPointerEvent(PointerEventPass.Initial)
                    val ch = ev.changes.firstOrNull { it.id == pointerId } ?: break
                    ch.consume()
                    if (!ch.pressed) break
                    val curCoords = capCoords?.takeIf { it.isAttached } ?: continue
                    updateCapDrag(curCoords.localToRoot(ch.position))
                }
            } finally {
                endCapDrag()
            }
        }
    }

    val isVertCap = capState.shape == CapsuleShape.Vertical
    val dockedEdge = when {
        isVertCap && capState.nx <= 0.12f -> CapsuleSnapEdge.Left
        isVertCap && capState.nx >= 0.88f -> CapsuleSnapEdge.Right
        capState.ny <= 0.12f -> CapsuleSnapEdge.Top
        capState.ny >= 0.88f -> CapsuleSnapEdge.Bottom
        else -> null
    }
    val isCollapsedEdgePill = edgeAutoHide &&
        dockedEdge != null &&
        capsuleDimmed &&
        !capDragging &&
        !menuExpanded &&
        !inputBarOpen

    val topSafeDp = with(density) { topSafePx.toDp() }
    val readTopPad by rememberUpdatedState {
        val defaultPad = (topSafeDp + 12.dp).coerceAtLeast(24.dp)
        when {
            previewMorphBar -> (topSafeDp + 48.dp).coerceAtLeast(52.dp)
            isCollapsedEdgePill || inputBarOpen || capState.shape != CapsuleShape.Horizontal -> defaultPad
            else -> with(density) {
                val y = capPosition().y
                if (y < 120.dp.toPx()) ((y + capH).toDp() + 8.dp).coerceIn(52.dp, 132.dp) else defaultPad
            }
        }
    }
    val readTopCenter by rememberUpdatedState {
        !isCollapsedEdgePill && !inputBarOpen && capState.shape == CapsuleShape.Horizontal &&
            capState.nx in 0.25f..0.75f && capPosition().y < with(density) { 120.dp.toPx() }
    }
    LaunchedEffect(popoverTopPadDpState) {
        snapshotFlow { readTopPad() }.collect { popoverTopPadDpState.value = it }
    }
    LaunchedEffect(capsuleAtTopCenterState) {
        if (capsuleAtTopCenterState != null) {
            snapshotFlow { readTopCenter() }.collect { capsuleAtTopCenterState.value = it }
        }
    }

    var lastDockedEdge by remember { mutableStateOf(CapsuleSnapEdge.Top) }
    if (dockedEdge != null) lastDockedEdge = dockedEdge

    // Apple-grade directional spring transitions anchored to the docked screen bezel:
    // Expanding springs fluidly out of the edge; collapsing tucks smoothly back into the bezel.
    val activeEdge = lastDockedEdge
    val capExpandSpring = spring<IntOffset>(dampingRatio = 0.76f, stiffness = 420f)
    val capCollapseSpring = spring<IntOffset>(dampingRatio = 0.92f, stiffness = 460f)
    val capScaleExpand = spring<Float>(dampingRatio = 0.76f, stiffness = 420f)
    val capScaleCollapse = spring<Float>(dampingRatio = 0.92f, stiffness = 460f)
    val capOrigin = when (activeEdge) {
        CapsuleSnapEdge.Top -> TransformOrigin(0.5f, 0f)
        CapsuleSnapEdge.Bottom -> TransformOrigin(0.5f, 1f)
        CapsuleSnapEdge.Left -> TransformOrigin(0f, 0.5f)
        CapsuleSnapEdge.Right -> TransformOrigin(1f, 0.5f)
    }
    val capEnter = fadeIn(tween(180)) +
        scaleIn(animationSpec = capScaleExpand, initialScale = 0.72f, transformOrigin = capOrigin) +
        when (activeEdge) {
            CapsuleSnapEdge.Top -> slideInVertically(animationSpec = capExpandSpring) { -it }
            CapsuleSnapEdge.Bottom -> slideInVertically(animationSpec = capExpandSpring) { it }
            CapsuleSnapEdge.Left -> slideInHorizontally(animationSpec = capExpandSpring) { -it }
            CapsuleSnapEdge.Right -> slideInHorizontally(animationSpec = capExpandSpring) { it }
        }
    val capExit = fadeOut(tween(180)) +
        scaleOut(animationSpec = capScaleCollapse, targetScale = 0.72f, transformOrigin = capOrigin) +
        when (activeEdge) {
            CapsuleSnapEdge.Top -> slideOutVertically(animationSpec = capCollapseSpring) { -it }
            CapsuleSnapEdge.Bottom -> slideOutVertically(animationSpec = capCollapseSpring) { it }
            CapsuleSnapEdge.Left -> slideOutHorizontally(animationSpec = capCollapseSpring) { -it }
            CapsuleSnapEdge.Right -> slideOutHorizontally(animationSpec = capCollapseSpring) { it }
        }

    val tabSlideSpring = spring<IntOffset>(dampingRatio = 0.84f, stiffness = 480f)
    val tabEnter = fadeIn(tween(220, delayMillis = 90)) +
        scaleIn(animationSpec = spring(dampingRatio = 0.84f, stiffness = 480f), initialScale = 0.65f, transformOrigin = capOrigin) +
        when (activeEdge) {
            CapsuleSnapEdge.Top -> slideInVertically(animationSpec = tabSlideSpring) { -it }
            CapsuleSnapEdge.Bottom -> slideInVertically(animationSpec = tabSlideSpring) { it }
            CapsuleSnapEdge.Left -> slideInHorizontally(animationSpec = tabSlideSpring) { -it }
            CapsuleSnapEdge.Right -> slideInHorizontally(animationSpec = tabSlideSpring) { it }
        }
    val tabExit = fadeOut(tween(100)) +
        scaleOut(animationSpec = tween(120), targetScale = 0.65f, transformOrigin = capOrigin) +
        when (activeEdge) {
            CapsuleSnapEdge.Top -> slideOutVertically(animationSpec = tween(120)) { -it }
            CapsuleSnapEdge.Bottom -> slideOutVertically(animationSpec = tween(120)) { it }
            CapsuleSnapEdge.Left -> slideOutHorizontally(animationSpec = tween(120)) { -it }
            CapsuleSnapEdge.Right -> slideOutHorizontally(animationSpec = tween(120)) { it }
        }

    val isVertPill = activeEdge == CapsuleSnapEdge.Left || activeEdge == CapsuleSnapEdge.Right
    val hitW = if (isVertPill) 36.dp else 104.dp
    val hitH = if (isVertPill) 104.dp else 36.dp
    val hitWPx = with(density) { hitW.toPx() }
    val hitHPx = with(density) { hitH.toPx() }
    val pillX = when (activeEdge) {
        CapsuleSnapEdge.Left -> 0f
        CapsuleSnapEdge.Right -> (screenW - hitWPx).coerceAtLeast(0f)
        CapsuleSnapEdge.Top, CapsuleSnapEdge.Bottom ->
            (capState.nx * screenW - hitWPx / 2f).coerceIn(leftSafePx, (screenW - hitWPx - rightSafePx).coerceAtLeast(leftSafePx))
    }
    val pillY = when (activeEdge) {
        CapsuleSnapEdge.Top -> 0f
        CapsuleSnapEdge.Bottom -> (screenH - hitHPx).coerceAtLeast(0f)
        CapsuleSnapEdge.Left, CapsuleSnapEdge.Right ->
            (capState.ny * screenH - hitHPx / 2f).coerceIn(topSafePx, (screenH - hitHPx - bottomSafePx).coerceAtLeast(topSafePx))
    }
    val pillAlign = when (activeEdge) {
        CapsuleSnapEdge.Left -> Alignment.CenterStart
        CapsuleSnapEdge.Right -> Alignment.CenterEnd
        CapsuleSnapEdge.Top -> Alignment.TopCenter
        CapsuleSnapEdge.Bottom -> Alignment.BottomCenter
    }
    val tabShape = when (activeEdge) {
        CapsuleSnapEdge.Top -> tabTop
        CapsuleSnapEdge.Bottom -> tabBottom
        CapsuleSnapEdge.Left -> tabLeft
        CapsuleSnapEdge.Right -> tabRight
    }

    // Flush Bezel Edge Tab (slides smoothly out of the bezel as the full capsule tucks away)
    AnimatedVisibility(
        visible = isCollapsedEdgePill && !inputBarOpen && !previewMorphBar,
        enter = tabEnter,
        exit = tabExit,
        modifier = Modifier.offset { IntOffset(pillX.roundToInt(), pillY.roundToInt()) },
    ) {
        var tabDimmed by remember { mutableStateOf(false) }
        LaunchedEffect(Unit) {
            delay(1_400L)
            tabDimmed = true
        }
        val tabAlpha by animateFloatAsState(
            targetValue = if (tabDimmed) 0.65f else 0.92f,
            animationSpec = tween(420),
            label = "edgeTabAlpha",
        )
        Box(
            modifier = Modifier
                .size(width = hitW, height = hitH)
                .systemGestureExclusion()
                .semantics { contentDescription = if (s.isEn) "Expand toolbar" else "展开工具栏" }
                .pointerInput(Unit) {
                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false)
                        down.consume()
                        onUndimCapsule()
                        playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
                        while (true) {
                            val ev = awaitPointerEvent()
                            ev.changes.forEach { it.consume() }
                            if (ev.changes.none { it.pressed }) break
                        }
                    }
                },
            contentAlignment = pillAlign,
        ) {
            // Apple iPadOS / Liquid Glass edge grabber: translucent dark-frosted glass housing
            // with delicate specular rim and soft silver-white core hairline.
            Box(
                modifier = Modifier
                    .alpha(tabAlpha)
                    .size(
                        width = if (isVertPill) 6.dp else 64.dp,
                        height = if (isVertPill) 64.dp else 6.dp,
                    )
                    .clip(tabShape)
                    .background(Color(0x6E1C1C1E))
                    .border(0.5.dp, Color(0x52FFFFFF), tabShape),
                contentAlignment = Alignment.Center,
            ) {
                Box(
                    modifier = Modifier
                        .size(
                            width = if (isVertPill) 2.5.dp else 44.dp,
                            height = if (isVertPill) 44.dp else 2.5.dp,
                        )
                        .clip(capsuleRound)
                        .background(Color(0xCCF2F2F7)),
                )
            }
        }
    }

    // Full 5-Button Liquid Glass Capsule (hides cleanly when morphed into P3 Keyboard Bar or live previewing it)
    AnimatedVisibility(
        visible = !isCollapsedEdgePill && !inputBarOpen && !previewMorphBar,
        enter = capEnter,
        exit = capExit,
        modifier = Modifier.offset {
            val pos = capPosition()
            IntOffset(pos.x.roundToInt(), pos.y.roundToInt())
        },
    ) {
        Box(
            modifier = Modifier
                .onSizeChanged { capMeasured = it }
                .onGloballyPositioned { capCoords = it }
                .then(
                    if (dockedEdge == CapsuleSnapEdge.Left || dockedEdge == CapsuleSnapEdge.Right) {
                        Modifier.systemGestureExclusion()
                    } else {
                        Modifier
                    },
                )
                .then(capsuleLongPressDragModifier)
                .graphicsLayer {
                    val sc = if (capDragging) 1.05f else 1f
                    scaleX = sc
                    scaleY = sc
                    alpha = if (capDragging) 1f else capsuleAlphaState.value
                    compositingStrategy = CompositingStrategy.ModulateAlpha
                },
        ) {
            FloatingGlass(
                cornerRadius = 999.dp,
                darkOverlay = true,
                elevation = if (capDragging) 18.dp else 0.dp,
                modifier = Modifier
                    .then(
                        if (capDragging) {
                            Modifier.border(
                                width = 1.dp,
                                brush = dragGlassRim,
                                shape = capsuleRound,
                            )
                        } else {
                            Modifier
                        },
                    ),
            ) {
                val sep: @Composable () -> Unit = {
                    if (isVertCap) {
                        Box(
                            modifier = Modifier
                                .padding(vertical = 2.dp)
                                .width(16.dp)
                                .height(0.75.dp)
                                .background(Color(0x2EFFFFFF)),
                        )
                    } else {
                        CapsuleDivider()
                    }
                }

                val capsuleButtons: @Composable () -> Unit = {
                    CapsuleItem(
                        g = capsuleGrow,
                        compact = isLandCap,
                        vertical = isVertCap,
                        contentDescription = s.back,
                        onClick = {
                            onTouchCapsule()
                            onReturnToHub()
                        },
                    ) {
                        BackArrowIcon(tint = Color.White, size = (if (isLandCap) 16.dp else 18.dp), strokeWidth = 1.85.dp)
                    }

                    sep()

                    val isTrackpad = state.touchMode == TouchMode.Trackpad
                    CapsuleItem(
                        g = capsuleGrow,
                        compact = isLandCap,
                        vertical = isVertCap,
                        contentDescription = if (s.isEn) "Switch touch mode" else "切换触控模式",
                        onClick = {
                            onTouchCapsule()
                            val next = if (isTrackpad) TouchMode.Direct else TouchMode.Trackpad
                            onSetTouchMode(next)
                            onShowToast(
                                if (next == TouchMode.Trackpad) {
                                    if (s.isEn) {
                                        "Trackpad: 1-finger cursor, 2-finger zoom/scroll, or bottom-right wheel"
                                    } else {
                                        "触控板：单指移光标，双指缩放/滚动，也可按右下轮盘滚动"
                                    }
                                } else if (state.nativeMultiTouch && state.hostSupportsMultiTouch) {
                                    if (s.isEn) "Native touch: fingers control Windows directly" else "原生触控：多指直接操作 Windows"
                                } else {
                                    if (s.isEn) {
                                        "Touch: tap directly, 2-finger zoom/scroll, or bottom-right wheel"
                                    } else {
                                        "直触：点哪按哪，双指缩放/滚动，也可按右下轮盘滚动"
                                    }
                                },
                            )
                        },
                    ) {
                        Icon(
                            imageVector = if (isTrackpad) Icons.Rounded.Mouse else Icons.Rounded.TouchApp,
                            contentDescription = null,
                            tint = Color.White,
                            modifier = Modifier.size(if (isLandCap) 17.5.dp else 19.5.dp),
                        )
                    }

                    if (zoomScale > 1.02f) {
                        Box(
                            modifier = Modifier
                                .padding(horizontal = 2.dp, vertical = if (isVertCap) 2.dp else 0.dp)
                                .height(if (isLandCap) 28.dp else 34.dp)
                                .clip(capsuleRound)
                                .background(RcInk.accent)
                                .semantics { contentDescription = if (s.isEn) "Reset zoom" else "恢复全屏" }
                                .liquidPress(pressedScale = 0.9f) {
                                    onTouchCapsule()
                                    onResetZoom()
                                }
                                .padding(horizontal = if (isVertCap) 6.dp else 9.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = String.format(java.util.Locale.US, "%.1f×", zoomScale),
                                color = RcInk.onAccent,
                                fontSize = if (isLandCap) 11.5.sp else 12.sp,
                                fontWeight = FontWeight.Bold,
                                style = TextStyle(
                                    fontFeatureSettings = "tnum",
                                    platformStyle = PlatformTextStyle(includeFontPadding = false),
                                    lineHeightStyle = LineHeightStyle(
                                        alignment = LineHeightStyle.Alignment.Center,
                                        trim = LineHeightStyle.Trim.Both,
                                    ),
                                ),
                                maxLines = 1,
                                softWrap = false,
                            )
                        }
                    }

                    sep()

                    CapsuleItem(
                        g = capsuleGrow,
                        compact = isLandCap,
                        vertical = isVertCap,
                        contentDescription = s.fsKeyboard,
                        active = inputBarOpen,
                        onClick = {
                            onTouchCapsule()
                            onToggleKeyboard()
                        },
                    ) {
                        Box(contentAlignment = Alignment.Center) {
                            Icon(
                                imageVector = Icons.Rounded.Keyboard,
                                contentDescription = null,
                                tint = if (inputBarOpen) RcInk.onAccent else Color.White,
                                modifier = Modifier.size(if (isLandCap) 16.dp else 18.dp),
                            )
                            if (hasUnsentDraft && !inputBarOpen) {
                                Box(
                                    modifier = Modifier
                                        .align(Alignment.TopEnd)
                                        .offset(x = 2.dp, y = (-2).dp)
                                        .size(5.5.dp)
                                        .clip(CircleShape)
                                        .background(Color(0xFFF5F5F7))
                                        .border(0.75.dp, Color(0xCC14151A), CircleShape),
                                )
                            }
                        }
                    }

                    CapsuleItem(
                        g = capsuleGrow,
                        compact = isLandCap,
                        vertical = isVertCap,
                        contentDescription = s.rotateScreen,
                        onClick = {
                            onTouchCapsule()
                            onToggleOrientation()
                        },
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.ScreenRotation,
                            contentDescription = null,
                            tint = Color.White,
                            modifier = Modifier.size(if (isLandCap) 15.dp else 17.dp),
                        )
                    }

                    CapsuleItem(
                        g = capsuleGrow,
                        compact = isLandCap,
                        vertical = isVertCap,
                        contentDescription = s.fsMenu,
                        active = menuExpanded &&
                            menuPage != ControlCenterPage.Gamepad &&
                            menuPage != ControlCenterPage.KeyboardMouse &&
                            menuPage != ControlCenterPage.KeyboardMouseProfiles,
                        neutralActive = true,
                        onClick = {
                            onTouchCapsule()
                            if (menuExpanded) {
                                onMenuExpandedChange(false)
                            } else {
                                onOpenControlCenter(ControlCenterPage.Root)
                            }
                        },
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.MoreHoriz,
                            contentDescription = null,
                            tint = Color.White,
                            modifier = Modifier.size(if (isLandCap) 16.dp else 18.dp),
                        )
                    }
                }

                val gamepadQuickButton: @Composable () -> Unit = {
                    val gpPageActive = menuExpanded && menuPage == ControlCenterPage.Gamepad
                    CapsuleItem(
                        g = capsuleGrow,
                        compact = isLandCap,
                        vertical = isVertCap,
                        contentDescription = if (s.isEn) "Virtual Gamepad" else "虚拟手柄",
                        active = gpPageActive,
                        onClick = {
                            onTouchCapsule()
                            if (gpPageActive) {
                                onMenuExpandedChange(false)
                            } else {
                                onOpenControlCenter(ControlCenterPage.Gamepad)
                            }
                        },
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.SportsEsports,
                            contentDescription = null,
                            tint = if (gpPageActive) RcInk.onAccent else Color.White,
                            modifier = Modifier.size(if (isLandCap) 16.dp else 18.dp),
                        )
                    }
                }

                val kbmQuickButton: @Composable () -> Unit = {
                    val kbmPageActive = menuExpanded &&
                        (menuPage == ControlCenterPage.KeyboardMouse || menuPage == ControlCenterPage.KeyboardMouseProfiles)
                    CapsuleItem(
                        g = capsuleGrow,
                        compact = isLandCap,
                        vertical = isVertCap,
                        contentDescription = s.kbmStrings.capsuleKbmDesc,
                        active = kbmPageActive,
                        onClick = {
                            onTouchCapsule()
                            if (kbmPageActive) {
                                onMenuExpandedChange(false)
                            } else {
                                onOpenControlCenter(ControlCenterPage.KeyboardMouse)
                            }
                        },
                    ) {
                        Icon(
                            imageVector = VirtualKbmIcon,
                            contentDescription = null,
                            tint = if (kbmPageActive) RcInk.onAccent else Color.White,
                            modifier = Modifier.size(if (isLandCap) 16.dp else 18.dp),
                        )
                    }
                }

                if (isVertCap) {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        modifier = Modifier
                            .width(if (isLandCap) 36.dp else 42.dp)
                            .padding(vertical = if (isLandCap) 4.dp else 5.dp),
                    ) {
                        if (state.virtualGamepadOpen && !state.hostMac) {
                            gamepadQuickButton()
                            sep()
                        } else if (state.virtualKbmOpen) {
                            kbmQuickButton()
                            sep()
                        }
                        capsuleButtons()
                    }
                } else {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .height(if (isLandCap) 36.dp else 42.dp)
                            .padding(horizontal = if (isLandCap) 4.dp else 5.dp),
                    ) {
                        capsuleButtons()
                        if (state.virtualGamepadOpen && !state.hostMac) {
                            sep()
                            gamepadQuickButton()
                        } else if (state.virtualKbmOpen) {
                            sep()
                            kbmQuickButton()
                        }
                    }
                }
            }
        }
    }
}

/**
 * One tappable slot on the fullscreen capsule. `g` (0 idle → 1 touched) grows it slightly.
 * `active` gives it a soft accent tint (or a neutral one for the `⋯` menu).
 */
@Composable
private fun CapsuleItem(
    g: Float,
    contentDescription: String,
    compact: Boolean = false,
    vertical: Boolean = false,
    active: Boolean = false,
    neutralActive: Boolean = false,
    horizontalPadding: Dp = 0.dp,
    onClick: () -> Unit,
    content: @Composable () -> Unit,
) {
    val bg by animateColorAsState(
        targetValue = when {
            !active -> Color.Transparent
            neutralActive -> Color(0x29FFFFFF)
            else -> RcInk.accent
        },
        animationSpec = tween(160),
        label = "capsuleItemBg",
    )
    val itemCross = if (compact) (26f + 2f * g).dp else (32f + 2f * g).dp
    val itemMain = if (compact) (34f + 2f * g).dp else (40f + 2f * g).dp
    Box(
        modifier = Modifier
            .then(
                if (vertical) {
                    Modifier
                        .width(itemCross)
                        .heightIn(min = itemMain)
                } else {
                    Modifier
                        .height(itemCross)
                        .widthIn(min = itemMain)
                },
            )
            .clip(capsuleRound)
            .background(bg)
            .semantics { this.contentDescription = contentDescription }
            .liquidPress(pressedScale = 0.9f, onClick = onClick)
            .padding(horizontal = horizontalPadding),
        contentAlignment = Alignment.Center,
    ) {
        content()
    }
}

@Composable
private fun CapsuleDivider() {
    Box(
        modifier = Modifier
            .padding(horizontal = 2.dp)
            .width(0.75.dp)
            .height(16.dp)
            .background(Color(0x2EFFFFFF)),
    )
}

private var _virtualKbmIcon: ImageVector? = null

val VirtualKbmIcon: ImageVector
    get() {
        _virtualKbmIcon?.let { return it }
        return ImageVector.Builder(
            name = "VirtualKbmIcon",
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = 24f,
            viewportHeight = 24f,
        ).apply {
            val ink = SolidColor(Color.Black)
            // Back-left keyboard outline with open bottom-right cutout for the overlapping mouse.
            path(
                fill = null,
                stroke = ink,
                strokeLineWidth = 1.85f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(11.4f, 15.5f)
                horizontalLineTo(4.5f)
                quadTo(2.25f, 15.5f, 2.25f, 13.25f)
                verticalLineTo(6.5f)
                quadTo(2.25f, 4.25f, 4.5f, 4.25f)
                horizontalLineTo(15.25f)
                quadTo(17.5f, 4.25f, 17.5f, 6.5f)
                verticalLineTo(7.6f)
            }
            // Top key ticks and bottom spacebar inside keyboard.
            path(
                fill = null,
                stroke = ink,
                strokeLineWidth = 1.85f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(5.5f, 7.75f)
                horizontalLineTo(5.51f)
                moveTo(9.0f, 7.75f)
                horizontalLineTo(9.01f)
                moveTo(12.5f, 7.75f)
                horizontalLineTo(12.51f)
                moveTo(5.5f, 11.75f)
                horizontalLineTo(10.5f)
            }
            // Front-right overlapping mouse capsule + centered scroll-wheel tick.
            path(
                fill = null,
                stroke = ink,
                strokeLineWidth = 1.85f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(13.75f, 13.75f)
                arcTo(
                    horizontalEllipseRadius = 4.0f,
                    verticalEllipseRadius = 4.0f,
                    theta = 0f,
                    isMoreThanHalf = false,
                    isPositiveArc = true,
                    x1 = 21.75f,
                    y1 = 13.75f,
                )
                verticalLineTo(16.25f)
                arcTo(
                    horizontalEllipseRadius = 4.0f,
                    verticalEllipseRadius = 4.0f,
                    theta = 0f,
                    isMoreThanHalf = false,
                    isPositiveArc = true,
                    x1 = 13.75f,
                    y1 = 16.25f,
                )
                close()
                moveTo(17.75f, 12.25f)
                verticalLineTo(14.5f)
            }
        }.build().also { _virtualKbmIcon = it }
    }
