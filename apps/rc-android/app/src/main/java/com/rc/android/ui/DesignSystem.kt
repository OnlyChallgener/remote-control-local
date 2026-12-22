package com.rc.android.ui

import android.graphics.Bitmap
import android.graphics.BlurMaskFilter
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Path as NativePath
import android.graphics.RectF
import android.graphics.SweepGradient
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.drawscope.DrawScope
import kotlin.math.ceil
import kotlinx.coroutines.delay
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.width
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.roundToInt

private val FrostedDarkGlassFill = Brush.verticalGradient(listOf(Color(0x9E383A46), Color(0x8F1A1B22)))
private val FrostedLightGlassFill = Brush.verticalGradient(listOf(Color(0xD6FFFFFF), Color(0xA3FFFFFF)))
private val OverlayDarkGlassFill = Brush.verticalGradient(listOf(Color(0xB82E303A), Color(0xAD16171E)))
private val PlainDarkGlassFill = Brush.verticalGradient(listOf(Color(0xC42E303A), Color(0xB5181921)))
private val PlainLightGlassFill = Brush.verticalGradient(listOf(Color(0xDBFFFFFF), Color(0xC2F4F6FA)))
private val DarkGlassRim = Brush.linearGradient(
    0.0f to Color(0x6BFFFFFF),
    0.32f to Color(0x1AFFFFFF),
    0.60f to Color(0x08FFFFFF),
    1.0f to Color(0x2EFFFFFF),
)
private val LightGlassRim = Brush.linearGradient(
    0.0f to Color(0xFAFFFFFF),
    0.35f to Color(0x59FFFFFF),
    0.65f to Color(0x26FFFFFF),
    1.0f to Color(0xD1FFFFFF),
)
private fun glassSheen(alpha: Float) = Brush.verticalGradient(
    0.0f to Color.White.copy(alpha = alpha), 0.22f to Color.Transparent,
)
private val DarkGlassSheen = glassSheen(0.18f)
private val LightGlassSheen = glassSheen(0.42f)

/**
 * Floating Liquid Glass container — reserved strictly for floating controls
 * (video HUD badges, fullscreen capsule, macOS floating Dock, popovers, bottom sheets).
 * Content lists and cards stay clean flat Apple surfaces without borders or shadows.
 */
@Composable
fun FloatingGlass(
    modifier: Modifier = Modifier,
    cornerRadius: Dp = 20.dp,
    darkOverlay: Boolean = false,
    elevation: Dp = 12.dp,
    backdrop: GlassBackdrop? = null,
    content: @Composable BoxScope.() -> Unit,
) {
    val c = RcThemeColors.current
    val shape = remember(cornerRadius) { RoundedCornerShape(cornerRadius) }
    val isDarkGlass = darkOverlay || c.isDark
    val frosted = backdrop != null && supportsBackdropBlur
    val glassFill = when {
        frosted && isDarkGlass -> FrostedDarkGlassFill
        frosted -> FrostedLightGlassFill
        darkOverlay -> OverlayDarkGlassFill
        c.isDark -> PlainDarkGlassFill
        else -> PlainLightGlassFill
    }
    val borderBrush = if (isDarkGlass) DarkGlassRim else LightGlassRim
    val shadowAmbient = if (isDarkGlass) Color(0x9E000000) else Color(0x3319243E)

    Box(
        modifier = modifier
            .shadow(
                elevation = elevation,
                shape = shape,
                ambientColor = shadowAmbient,
                spotColor = shadowAmbient,
            )
            .clip(shape)
            .then(if (frosted) Modifier.glassBackdropBlur(backdrop!!, pageColor = c.bg) else Modifier)
            .background(glassFill)
            .drawWithContent {
                drawContent()
                val r = cornerRadius.toPx().coerceAtMost(size.minDimension / 2f)
                // Soft top 22% specular sheen matching `.glass::before`
                drawRoundRect(
                    brush = if (isDarkGlass) DarkGlassSheen else LightGlassSheen,
                    cornerRadius = CornerRadius(r, r),
                )
            }
            .border(width = 0.9.dp, brush = borderBrush, shape = shape),
        content = content,
    )
}

private val AmbientSweepColors = intArrayOf(
    0xFF5AC8FA.toInt(),
    0xFF0A84FF.toInt(),
    0xFFBF5AF2.toInt(),
    0xFFFF375F.toInt(),
    0xFFFF9F0A.toInt(),
    0xFF5AC8FA.toInt(),
)

/** One blurred stroke of the halo: stroke width, blur radius (dp) and opacity. */
private class HaloStroke(val strokeDp: Float, val blurDp: Float, val alpha: Float)

// Four blurred strokes on the frame edge, from tight to very wide. Each is a Gaussian that
// peaks at the edge, so together the light fades from the frame outward with no visible line.
private val HaloStrokes = listOf(
    HaloStroke(strokeDp = 4f, blurDp = 8f, alpha = 0.55f),
    HaloStroke(strokeDp = 10f, blurDp = 24f, alpha = 0.36f),
    HaloStroke(strokeDp = 18f, blurDp = 52f, alpha = 0.26f),
    HaloStroke(strokeDp = 28f, blurDp = 90f, alpha = 0.16f),
)

/** How far the light reaches past the frame (the widest blur fades out by about 1.7x its radius). */
private const val HALO_REACH_DP = 170f

/** The mask is very soft, so half the screen's pixels are plenty. */
private const val HALO_MASK_SCALE = 0.5f

private const val HALO_TURN_MS = 7000L

/** Clean 30 frames a second: the slow turn looks identical at a quarter of a 120 Hz screen's redraws. */
private const val HALO_FRAME_MS = 33L

/**
 * The halo's shape, blurred once for a frame size: an alpha-only bitmap. Each frame draws it
 * once, coloured by the rotating sweep gradient, instead of blurring four strokes again.
 */
internal class HaloCache {
    private var w = 0f
    private var h = 0f
    private var corner = 0f
    private var lastDensity = 0f
    var mask: Bitmap? = null
        private set
    val dst = RectF()
    val frame = NativePath()
    val matrix = Matrix()
    var shader: SweepGradient? = null
        private set
    val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
    val ringPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
    }

    fun release() {
        mask?.recycle()
        mask = null
    }

    fun update(w: Float, h: Float, cornerPx: Float, density: Float) {
        val sameStyle = lastDensity == density && corner == cornerPx
        if (mask != null && sameStyle && w == this.w && h == this.h) return
        val padPx = HALO_REACH_DP * density
        if (mask == null || !sameStyle || (w / 8f).roundToInt() != (this.w / 8f).roundToInt() ||
            (h / 8f).roundToInt() != (this.h / 8f).roundToInt()
        ) {
            val bw = ceil((w + 2 * padPx) * HALO_MASK_SCALE).toInt()
            val bh = ceil((h + 2 * padPx) * HALO_MASK_SCALE).toInt()
            mask?.recycle()
            val bmp = Bitmap.createBitmap(bw, bh, Bitmap.Config.ALPHA_8)
            val cv = android.graphics.Canvas(bmp)
            cv.scale(HALO_MASK_SCALE, HALO_MASK_SCALE)
            cv.translate(padPx, padPx)
            val p = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE }
            for (s in HaloStrokes) {
                p.strokeWidth = s.strokeDp * density
                p.alpha = (s.alpha * 255f).toInt()
                p.maskFilter = BlurMaskFilter(s.blurDp * density, BlurMaskFilter.Blur.NORMAL)
                cv.drawRoundRect(0f, 0f, w, h, cornerPx, cornerPx, p)
            }
            mask = bmp
        }
        this.w = w
        this.h = h
        corner = cornerPx
        lastDensity = density
        dst.set(-padPx, -padPx, w + padPx, h + padPx)
        frame.reset()
        frame.addRoundRect(0f, 0f, w, h, cornerPx, cornerPx, NativePath.Direction.CW)
        shader = SweepGradient(w / 2f, h / 2f, AmbientSweepColors, null)
        paint.shader = shader
        ringPaint.shader = shader
        ringPaint.strokeWidth = 1.5f * density
    }
}

/**
 * Apple Intelligence / visionOS style rotating colour halo: soft light that fades out from a
 * frame's edge with no hard outline. One per screen; draw it with [drawHalo] or [ambientHalo].
 */
@Stable
class HaloState internal constructor() {
    internal val angle = mutableFloatStateOf(0f)
    internal val cache = HaloCache()
}

@Composable
fun rememberHalo(active: Boolean = true): HaloState {
    val halo = remember { HaloState() }
    val lifecycleState by LocalLifecycleOwner.current.lifecycle.currentStateFlow.collectAsState()
    val running = active && lifecycleState.isAtLeast(Lifecycle.State.RESUMED) && LocalWindowInfo.current.isWindowFocused
    LaunchedEffect(halo, running) {
        if (!running) return@LaunchedEffect
        val baseAngle = halo.angle.floatValue
        val start = withFrameNanos { it }
        while (true) {
            withFrameNanos { now ->
                val ms = (now - start) / 1_000_000L
                halo.angle.floatValue = (baseAngle + (ms % HALO_TURN_MS) * 360f / HALO_TURN_MS) % 360f
            }
            delay(HALO_FRAME_MS)
        }
    }
    DisposableEffect(halo) { onDispose { halo.cache.release() } }
    return halo
}

/**
 * Draws [halo] around [frame] (in this scope's coordinates), never inside it, so a live
 * picture there stays untouched. Reads the angle, so the caller redraws as it turns.
 */
fun DrawScope.drawHalo(
    halo: HaloState,
    frame: Rect,
    cornerRadius: Dp,
    isDark: Boolean = true,
) {
    if (frame.width <= 0f || frame.height <= 0f) return
    val cache = halo.cache
    val cornerPx = cornerRadius.toPx()
    cache.update(frame.width, frame.height, cornerPx, density)
    val mask = cache.mask ?: return
    cache.matrix.setRotate(halo.angle.floatValue, frame.width / 2f, frame.height / 2f)
    cache.shader?.setLocalMatrix(cache.matrix)
    cache.paint.alpha = ((if (isDark) 0.58f else 0.42f) * 255f).roundToInt()
    cache.ringPaint.alpha = ((if (isDark) 0.74f else 0.58f) * 255f).roundToInt()
    val canvas = drawContext.canvas.nativeCanvas
    canvas.save()
    canvas.translate(frame.left, frame.top)
    canvas.clipOutPath(cache.frame)
    // Soft multi-layer outer halo
    canvas.drawBitmap(mask, null, cache.dst, cache.paint)
    // Crisp 1.5dp luminous edge ring right around the frame (`.ring` in android.html)
    val ringOut = 0.8f * density
    canvas.drawRoundRect(
        -ringOut,
        -ringOut,
        frame.width + ringOut,
        frame.height + ringOut,
        cornerPx + ringOut,
        cornerPx + ringOut,
        cache.ringPaint,
    )
    canvas.restore()
}

fun Modifier.ambientHalo(
    halo: HaloState,
    frame: () -> Rect,
    cornerRadius: Dp,
    isDark: Boolean = true,
): Modifier = drawBehind { drawHalo(halo, frame(), cornerRadius, isDark) }

/**
 * Minimalist WeChat / iOS navigation left chevron (`<`).
 * Slim rounded 90° stroke, optically centered, frameless.
 */
@Composable
fun BackArrowIcon(
    tint: Color,
    size: Dp = 20.dp,
    strokeWidth: Dp = 1.85.dp,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier.size(size)) {
        val w = this.size.width
        val h = this.size.height
        val stroke = Stroke(
            width = strokeWidth.toPx(),
            cap = StrokeCap.Round,
            join = StrokeJoin.Round,
        )
        val chevron = Path().apply {
            moveTo(w * 0.64f, h * 0.19f)
            lineTo(w * 0.33f, h * 0.50f)
            lineTo(w * 0.64f, h * 0.81f)
        }
        drawPath(path = chevron, color = tint, style = stroke)
    }
}

/**
 * Thin settings gear in the Windows Fluent style the PC lobby uses (Segoe Fluent U+E713):
 * 6 wide flat-topped teeth, rounded U valleys, an open hub, every corner softened.
 */
@Composable
fun GearIcon(
    tint: Color,
    size: Dp = 21.dp,
    strokeWidth: Dp = 1.5.dp,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier.size(size)) {
        val s = this.size.minDimension
        val cx = this.size.width / 2f
        val cy = this.size.height / 2f
        val teeth = 6
        val outer = s * 0.45f
        val root = s * 0.345f
        val pitch = (2.0 * Math.PI / teeth).toFloat()
        val topHalf = pitch * 0.22f
        val baseHalf = pitch * 0.34f
        fun pt(r: Float, ang: Float) = Offset(cx + r * kotlin.math.cos(ang), cy + r * kotlin.math.sin(ang))
        val gear = Path()
        for (i in 0 until teeth) {
            val a = i * pitch - (Math.PI / 2).toFloat()
            val pts = listOf(
                pt(root, a - baseHalf),
                pt(outer, a - topHalf),
                pt(outer, a + topHalf),
                pt(root, a + baseHalf),
            )
            pts.forEachIndexed { k, p -> if (i == 0 && k == 0) gear.moveTo(p.x, p.y) else gear.lineTo(p.x, p.y) }
        }
        gear.close()
        val stroke = Stroke(
            width = strokeWidth.toPx(),
            cap = StrokeCap.Round,
            join = StrokeJoin.Round,
            pathEffect = PathEffect.cornerPathEffect(s * 0.075f),
        )
        drawPath(path = gear, color = tint, style = stroke)
        drawCircle(
            color = tint,
            radius = s * 0.15f,
            center = Offset(cx, cy),
            style = Stroke(width = strokeWidth.toPx()),
        )
    }
}

/**
 * Frosted Apple Liquid Glass grouped container (`22.dp` radius, diagonal specular rim, soft elevation).
 */
@Composable
fun LiquidGlassGroup(
    modifier: Modifier = Modifier,
    muted: Boolean = false,
    cornerRadius: Dp = 22.dp,
    content: @Composable ColumnScope.() -> Unit,
) {
    val c = RcThemeColors.current
    val shape = RoundedCornerShape(cornerRadius)
    val rimBrush = Brush.linearGradient(
        0.0f to c.rimHi,
        0.32f to c.rimMid,
        0.62f to Color.Transparent,
        1.0f to c.rimLo,
    )
    val shadowElevation = when {
        c.isDark -> 0.dp
        muted -> 2.dp
        else -> 8.dp
    }
    val shadowColor = if (c.isDark) Color(0x7A000000) else Color(0x28192644)
    Column(
        modifier = modifier
            .fillMaxWidth()
            .then(
                if (shadowElevation > 0.dp) {
                    Modifier.shadow(
                        elevation = shadowElevation,
                        shape = shape,
                        ambientColor = shadowColor,
                        spotColor = shadowColor,
                    )
                } else {
                    Modifier
                },
            )
            .clip(shape)
            .background(if (muted) c.bgGroupedMuted else c.bgGrouped)
            .border(width = 1.dp, brush = rimBrush, shape = shape),
        content = content,
    )
}

/**
 * Circular Liquid Glass navigation button (`36.dp` circle, specular rim, soft shadow).
 */
@Composable
fun LiquidNavCircleButton(
    onClick: () -> Unit,
    contentDescription: String? = null,
    size: Dp = 36.dp,
    enabled: Boolean = true,
    modifier: Modifier = Modifier,
    content: @Composable BoxScope.() -> Unit,
) {
    val c = RcThemeColors.current
    val rimBrush = Brush.linearGradient(
        0.0f to c.rimHi,
        0.36f to c.rimMid,
        0.66f to Color.Transparent,
        1.0f to c.rimLo,
    )
    val shadowColor = if (c.isDark) Color(0x66000000) else Color(0x2619233A)
    Box(
        modifier = modifier
            .size(size)
            .shadow(
                elevation = if (c.isDark) 6.dp else 5.dp,
                shape = CircleShape,
                ambientColor = shadowColor,
                spotColor = shadowColor,
            )
            .clip(CircleShape)
            .background(c.navBtnBg)
            .border(width = 0.85.dp, brush = rimBrush, shape = CircleShape)
            .then(
                if (contentDescription != null) {
                    Modifier.semantics { this.contentDescription = contentDescription }
                } else {
                    Modifier
                },
            )
            .liquidPress(enabled = enabled, pressedScale = 0.90f, onClick = onClick),
        contentAlignment = Alignment.Center,
        content = content,
    )
}

/**
 * Floating Liquid Glass sheet surface (`30.dp` radius, top grabber, title + circular close button,
 * `1.dp` diagonal specular rim, optional backdrop blur when `!darkOverlay`).
 */
@Composable
fun LiquidGlassSheetContent(
    title: String,
    onDismiss: () -> Unit,
    darkOverlay: Boolean = false,
    backdrop: GlassBackdrop? = null,
    modifier: Modifier = Modifier,
    content: @Composable ColumnScope.() -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val palette = if (darkOverlay) DarkRcPalette else c
    val sheetShape = RoundedCornerShape(30.dp)
    val sheetRim = Brush.linearGradient(
        0.0f to palette.rimHi,
        0.35f to palette.rimMid,
        0.65f to Color.Transparent,
        1.0f to palette.rimLo,
    )
    val frosted = backdrop != null && !darkOverlay && supportsBackdropBlur

    Box(
        modifier = modifier
            .widthIn(max = 500.dp)
            .fillMaxWidth()
            .shadow(
                elevation = 24.dp,
                shape = sheetShape,
                ambientColor = Color(0x5A000000),
                spotColor = Color(0x5A000000),
            )
            .clip(sheetShape)
            .then(
                if (frosted) {
                    Modifier.glassBackdropBlur(backdrop!!, pageColor = c.bg, radius = 32.dp)
                } else {
                    Modifier
                },
            )
            .background(palette.sheetBg)
            .border(width = 1.dp, brush = sheetRim, shape = sheetShape)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) {}
            .padding(horizontal = 18.dp, vertical = 18.dp),
    ) {
        Column(
            modifier = Modifier.fillMaxWidth(),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Box(
                modifier = Modifier
                    .align(Alignment.CenterHorizontally)
                    .padding(bottom = 2.dp)
                    .width(36.dp)
                    .height(4.5.dp)
                    .clip(RoundedCornerShape(3.dp))
                    .background(palette.label3.copy(alpha = 0.55f)),
            )

            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    text = title,
                    color = palette.label,
                    fontSize = 18.sp,
                    fontWeight = FontWeight.Bold,
                    letterSpacing = (-0.2).sp,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Box(
                    modifier = Modifier
                        .size(30.dp)
                        .clip(CircleShape)
                        .background(palette.bgField)
                        .liquidPress(pressedScale = 0.9f, onClick = onDismiss),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = Icons.Rounded.Close,
                        contentDescription = s.close,
                        tint = palette.label2,
                        modifier = Modifier.size(15.dp),
                    )
                }
            }

            content()
        }
    }
}

/**
 * Full-width/flex Liquid Glass sheet action button (`46.dp` height, `15.dp` radius).
 */
@Composable
fun LiquidSheetButton(
    text: String,
    onClick: () -> Unit,
    primary: Boolean,
    enabled: Boolean = true,
    busy: Boolean = false,
    darkOverlay: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val palette = if (darkOverlay) DarkRcPalette else RcThemeColors.current
    val interactive = enabled && !busy
    val shape = RoundedCornerShape(15.dp)
    val contentColor = if (primary) palette.onPrimary else palette.label
    val alphaValue = when {
        busy -> 0.65f
        !enabled -> 0.45f
        else -> 1f
    }

    Box(
        modifier = modifier
            .height(46.dp)
            .alpha(alphaValue)
            .clip(shape)
            .then(
                if (primary) {
                    Modifier.background(
                        Brush.verticalGradient(listOf(palette.primaryTop, palette.primaryBottom)),
                    )
                } else {
                    Modifier.background(palette.bgField)
                },
            )
            .liquidPress(enabled = interactive, pressedScale = 0.96f, onClick = onClick)
            .padding(horizontal = 14.dp),
        contentAlignment = Alignment.Center,
    ) {
        if (busy) {
            CircularProgressIndicator(
                color = contentColor,
                strokeWidth = 2.dp,
                modifier = Modifier.size(18.dp),
            )
        } else {
            Text(
                text = text,
                color = contentColor,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

enum class PillButtonStyle {
    Primary,
    Secondary,
    Danger,
}

/**
 * Expands the interactive hit area vertically to at least [minTouchHeight] while keeping
 * the reported layout height at [visualHeight], so compact row controls stay aligned.
 */
private fun Modifier.compactTouchTarget(
    visualHeight: Dp,
    minTouchHeight: Dp = 44.dp,
): Modifier = layout { measurable, constraints ->
    val touchH = minTouchHeight.roundToPx()
    val childConstraints = constraints.copy(
        minHeight = maxOf(constraints.minHeight, touchH),
        maxHeight = if (constraints.maxHeight == Constraints.Infinity) {
            Constraints.Infinity
        } else {
            maxOf(constraints.maxHeight, touchH)
        },
    )
    val placeable = measurable.measure(childConstraints)
    val reportedH = visualHeight.roundToPx().coerceIn(constraints.minHeight, constraints.maxHeight)
    layout(placeable.width, reportedH) {
        placeable.place(0, (reportedH - placeable.height) / 2)
    }
}

/**
 * Compact capsule pill action button for inline rows (`32.dp` visual height, `14.dp` horizontal padding,
 * `>= 44.dp` vertical touch target without inflating row heights).
 */
@Composable
fun LiquidRowPillButton(
    text: String,
    onClick: () -> Unit,
    primary: Boolean = false,
    enabled: Boolean = true,
    darkOverlay: Boolean = false,
    style: PillButtonStyle = if (primary) PillButtonStyle.Primary else PillButtonStyle.Secondary,
    modifier: Modifier = Modifier,
) {
    val palette = if (darkOverlay) DarkRcPalette else RcThemeColors.current
    val contentColor = when (style) {
        PillButtonStyle.Primary -> palette.onPrimary
        PillButtonStyle.Secondary -> palette.label
        PillButtonStyle.Danger -> palette.redText
    }
    val backgroundModifier = when (style) {
        PillButtonStyle.Primary -> Modifier.background(
            Brush.verticalGradient(listOf(palette.primaryTop, palette.primaryBottom)),
        )
        PillButtonStyle.Secondary -> Modifier.background(palette.bgField)
        PillButtonStyle.Danger -> Modifier.background(palette.redTint)
    }

    Box(
        modifier = modifier
            .compactTouchTarget(visualHeight = 32.dp)
            .liquidPress(enabled = enabled, pressedScale = 0.94f, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Box(
            modifier = Modifier
                .height(32.dp)
                .alpha(if (enabled) 1f else 0.45f)
                .clip(CircleShape)
                .then(backgroundModifier)
                .padding(horizontal = 14.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = text,
                color = contentColor,
                fontSize = 12.sp,
                fontWeight = FontWeight.SemiBold,
                style = TextStyle(platformStyle = PlatformTextStyle(includeFontPadding = false)),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/**
 * Monochrome Apple Liquid Glass icon tile matching [DeviceFormIcon]'s tile surface
 * (`iconTileTop`/`iconTileBottom` gradient + `iconTileRim`/`iconTileRing` specular border).
 */
@Composable
fun LiquidIconTile(
    icon: ImageVector,
    tint: Color,
    containerTint: Color? = null,
    size: Dp = 40.dp,
    cornerRadius: Dp = 11.dp,
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val tileShape = RoundedCornerShape(cornerRadius)

    Box(
        modifier = modifier
            .size(size)
            .clip(tileShape)
            .then(
                if (containerTint != null) {
                    Modifier.background(containerTint)
                } else {
                    Modifier.background(Brush.verticalGradient(listOf(c.iconTileTop, c.iconTileBottom)))
                },
            )
            .border(
                width = 0.6.dp,
                brush = Brush.verticalGradient(
                    0.0f to c.iconTileRim,
                    0.45f to c.iconTileRing,
                    1.0f to c.iconTileRing,
                ),
                shape = tileShape,
            ),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = tint,
            modifier = Modifier.size(size * 0.52f),
        )
    }
}

/**
 * Monochrome Apple Liquid Glass device hardware tile (`40.dp`, `11.dp` radius) supporting
 * all 4 protocol forms (`desktop`, `laptop`, `phone`, `tablet`), plus optional corner checkmark badge (`已记住`).
 */
@Composable
fun DeviceFormIcon(
    form: String,
    offline: Boolean,
    asking: Boolean,
    remembered: Boolean,
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val tileShape = RoundedCornerShape(11.dp)
    val iconTint = when {
        asking -> Color.White
        offline -> c.label2
        else -> c.label
    }
    val showTrust = remembered && !offline && !asking

    Box(modifier = modifier.size(40.dp)) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .clip(tileShape)
                .then(
                    when {
                        asking -> Modifier.background(
                            Brush.linearGradient(listOf(Color(0xFFFFD166), Color(0xFFFF9F0A))),
                        )
                        offline -> Modifier.background(c.iconTileOff)
                        else -> Modifier
                            .background(Brush.verticalGradient(listOf(c.iconTileTop, c.iconTileBottom)))
                            .border(
                                width = 0.6.dp,
                                brush = Brush.verticalGradient(
                                    0.0f to c.iconTileRim,
                                    0.45f to c.iconTileRing,
                                    1.0f to c.iconTileRing,
                                ),
                                shape = tileShape,
                            )
                    },
                ),
            contentAlignment = Alignment.Center,
        ) {
            Canvas(modifier = Modifier.size(22.dp)) {
                val u = size.minDimension / 24f
                val stroke = Stroke(
                    width = 1.65f * u,
                    cap = StrokeCap.Round,
                    join = StrokeJoin.Round,
                )
                val fill = iconTint.copy(alpha = if (asking) 0.16f else 0.10f)
                when (form.lowercase()) {
                    "laptop" -> {
                        // Screen lid: x=4.5 y=5 w=15 h=10.5 rx=1.8
                        val cr = CornerRadius(1.8f * u, 1.8f * u)
                        drawRoundRect(
                            color = fill,
                            topLeft = Offset(4.5f * u, 5f * u),
                            size = Size(15f * u, 10.5f * u),
                            cornerRadius = cr,
                        )
                        drawRoundRect(
                            color = iconTint,
                            topLeft = Offset(4.5f * u, 5f * u),
                            size = Size(15f * u, 10.5f * u),
                            cornerRadius = cr,
                            style = stroke,
                        )
                        // Base deck: M2.5 18.2 H21.5
                        drawLine(
                            color = iconTint,
                            start = Offset(2.5f * u, 18.2f * u),
                            end = Offset(21.5f * u, 18.2f * u),
                            strokeWidth = 2.05f * u,
                            cap = StrokeCap.Round,
                        )
                    }
                    "phone" -> {
                        // Tall handset: x=7 y=2.5 w=10 h=19 rx=2.4
                        val cr = CornerRadius(2.4f * u, 2.4f * u)
                        drawRoundRect(
                            color = fill,
                            topLeft = Offset(7f * u, 2.5f * u),
                            size = Size(10f * u, 19f * u),
                            cornerRadius = cr,
                        )
                        drawRoundRect(
                            color = iconTint,
                            topLeft = Offset(7f * u, 2.5f * u),
                            size = Size(10f * u, 19f * u),
                            cornerRadius = cr,
                            style = stroke,
                        )
                        drawLine(
                            color = iconTint,
                            start = Offset(10.2f * u, 18.4f * u),
                            end = Offset(13.8f * u, 18.4f * u),
                            strokeWidth = 1.6f * u,
                            cap = StrokeCap.Round,
                        )
                    }
                    "tablet" -> {
                        // Wide slab: x=3.5 y=5 w=17 h=14 rx=2.4
                        val cr = CornerRadius(2.4f * u, 2.4f * u)
                        drawRoundRect(
                            color = fill,
                            topLeft = Offset(3.5f * u, 5f * u),
                            size = Size(17f * u, 14f * u),
                            cornerRadius = cr,
                        )
                        drawRoundRect(
                            color = iconTint,
                            topLeft = Offset(3.5f * u, 5f * u),
                            size = Size(17f * u, 14f * u),
                            cornerRadius = cr,
                            style = stroke,
                        )
                        drawLine(
                            color = iconTint,
                            start = Offset(10f * u, 16.4f * u),
                            end = Offset(14f * u, 16.4f * u),
                            strokeWidth = 1.6f * u,
                            cap = StrokeCap.Round,
                        )
                    }
                    else -> {
                        // Desktop monitor: x=3 y=4 w=18 h=12.5 rx=2.4 + stem + stand
                        val cr = CornerRadius(2.4f * u, 2.4f * u)
                        drawRoundRect(
                            color = fill,
                            topLeft = Offset(3f * u, 4f * u),
                            size = Size(18f * u, 12.5f * u),
                            cornerRadius = cr,
                        )
                        drawRoundRect(
                            color = iconTint,
                            topLeft = Offset(3f * u, 4f * u),
                            size = Size(18f * u, 12.5f * u),
                            cornerRadius = cr,
                            style = stroke,
                        )
                        drawLine(
                            color = iconTint,
                            start = Offset(12f * u, 16.5f * u),
                            end = Offset(12f * u, 20f * u),
                            strokeWidth = 1.65f * u,
                            cap = StrokeCap.Round,
                        )
                        drawLine(
                            color = iconTint,
                            start = Offset(9f * u, 20f * u),
                            end = Offset(15f * u, 20f * u),
                            strokeWidth = 1.65f * u,
                            cap = StrokeCap.Round,
                        )
                    }
                }
            }
        }

        if (showTrust) {
            Box(
                modifier = Modifier
                    .align(Alignment.BottomEnd)
                    .offset(x = 3.5.dp, y = 3.5.dp)
                    .size(16.dp)
                    .clip(CircleShape)
                    .background(c.trustCut)
                    .padding(1.6.dp)
                    .clip(CircleShape)
                    .background(c.trustBg),
                contentAlignment = Alignment.Center,
            ) {
                Canvas(modifier = Modifier.size(8.5.dp)) {
                    val u = size.minDimension / 12f
                    val p = Path().apply {
                        moveTo(2.4f * u, 6.3f * u)
                        lineTo(4.8f * u, 8.7f * u)
                        lineTo(9.6f * u, 3.6f * u)
                    }
                    drawPath(
                        path = p,
                        color = c.trustFg,
                        style = Stroke(
                            width = 2.4f * u,
                            cap = StrokeCap.Round,
                            join = StrokeJoin.Round,
                        ),
                    )
                }
            }
        }
    }
}

/**
 * Circular Liquid Glass top-bar back button (`<` inside frosted circle).
 */
@Composable
fun NavBackButton(
    onClick: () -> Unit,
    compact: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    LiquidNavCircleButton(
        onClick = onClick,
        contentDescription = s.back,
        size = if (compact) 34.dp else 36.dp,
        modifier = modifier,
    ) {
        BackArrowIcon(
            tint = c.label,
            size = if (compact) 17.dp else 18.dp,
            strokeWidth = 1.9.dp,
        )
    }
}

/**
 * Hairline separator inside Apple Inset Grouped Lists.
 */
@Composable
fun HairlineDivider(
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    Box(
        modifier = modifier
            .fillMaxWidth()
            .height(0.5.dp)
            .background(c.separator),
    )
}

/**
 * Fluid spring press scale + subtle tactile feedback.
 */
fun Modifier.liquidPress(
    enabled: Boolean = true,
    pressedScale: Float = 0.962f,
    haptic: Boolean = true,
    onClick: () -> Unit,
): Modifier = composed {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    // Matches android.html `.lp` tactile curve: quick compress, bouncy Apple spring release
    val scaleState = animateFloatAsState(
        targetValue = if (pressed && enabled) pressedScale else 1f,
        animationSpec = if (pressed) {
            tween(durationMillis = 70)
        } else {
            spring(
                dampingRatio = 0.66f,
                stiffness = 460f,
            )
        },
        label = "liquidScale",
    )
    val context = LocalContext.current
    val feedbackPrefs = LocalFeedbackPrefs.current
    this
        .graphicsLayer {
            val s = scaleState.value
            scaleX = s
            scaleY = s
        }
        .clickable(
            interactionSource = interaction,
            indication = null,
            enabled = enabled,
            onClick = {
                if (haptic) {
                    playTouchHaptic(context, feedbackPrefs.uiHaptic)
                }
                onClick()
            },
        )
}

/**
 * Quiet Apple status indicator dot.
 */
@Composable
fun StatusDot(
    color: Color,
    breathing: Boolean = false,
    size: Dp = 6.5.dp,
    modifier: Modifier = Modifier,
) {
    val alphaState: State<Float>? = if (breathing) {
        val inf = rememberInfiniteTransition(label = "dotBreath")
        inf.animateFloat(
            initialValue = 0.45f,
            targetValue = 1.0f,
            animationSpec = infiniteRepeatable(
                animation = tween(1500, easing = FastOutSlowInEasing),
                repeatMode = RepeatMode.Reverse,
            ),
            label = "dotAlpha",
        )
    } else {
        null
    }

    Box(
        modifier = modifier
            .size(size)
            .drawBehind {
                drawCircle(color = color.copy(alpha = alphaState?.value ?: 1f))
            },
    )
}

/**
 * Subtle neutral ripple for connecting / loading states.
 */
@Composable
fun SubtleGlassRing(
    size: Dp = 58.dp,
    lightSurface: Boolean = false,
    modifier: Modifier = Modifier,
    center: @Composable BoxScope.() -> Unit,
) {
    val inf = rememberInfiniteTransition(label = "glassRing")
    val p by inf.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(1900, easing = FastOutSlowInEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "ringP",
    )
    val ringBg = if (lightSurface) Color(0xC2FFFFFF) else Color(0x12FFFFFF)
    val ringLine = if (lightSurface) Color(0x140F172A) else Color(0x29FFFFFF)
    val ringPulse = if (lightSurface) Color(0x290F172A) else Color(0x47FFFFFF)

    Box(modifier = modifier.size(size), contentAlignment = Alignment.Center) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val baseR = this.size.minDimension * 0.42f
            val r = baseR * (1f + 0.48f * p)
            drawCircle(color = ringBg, radius = baseR)
            drawCircle(color = ringLine, radius = baseR, style = Stroke(width = 1.dp.toPx()))
            drawCircle(
                color = ringPulse.copy(alpha = ringPulse.alpha * (1f - p)),
                radius = r,
                style = Stroke(width = 1.dp.toPx()),
            )
        }
        center()
    }
}

val QualityResPresets = listOf(
    0 to "自动",
    1 to "原生",
    1440 to "1440p",
    1080 to "1080p",
    720 to "720p",
)

val QualityFpsPresets = listOf(
    0 to "自动",
    30 to "30",
    60 to "60",
    120 to "120",
    144 to "144",
)

val QualityMbpsPresets = listOf(
    0 to "自动",
    10 to "10M",
    20 to "20M",
    40 to "40M",
    80 to "80M",
)

/** Text colors used on dark floating surfaces (popovers, capsule, key bar). */
object RcInk {
    val primary = Color(0xFFF5F5F7)
    val secondary = Color(0x9EEBEBF5)
    val tertiary = Color(0x5CEBEBF5)
    val hairline = Color(0x29FFFFFF)
    val fill = Color(0x1EFFFFFF)
    val thumb = Color(0x38FFFFFF)
    val accent = Color(0xFFF5F5F7)
    val onAccent = Color(0xFF141519)
    val accentTint = Color(0x2EFFFFFF)
}

/**
 * Apple Liquid Glass switch:
 * - `darkOverlay = true` (default): translucent monochrome overlay switch (`46.dp x 26.dp`) for dark HUDs.
 * - `darkOverlay = false`: Apple iOS switch (`44.dp x 26.dp`) with `c.green` / `c.segTrack` track,
 *   crisp white thumb with subtle shadow, and a `>= 44.dp` touch target wrapper without bloating the `44x26` visual footprint.
 */
@Composable
fun RcSwitch(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
    darkOverlay: Boolean = true,
) {
    val c = RcThemeColors.current
    val context = LocalContext.current
    val feedbackPrefs = LocalFeedbackPrefs.current
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val trackW = if (darkOverlay) 46.dp else 44.dp
    val trackH = 26.dp
    val pad = 2.dp
    val baseKnob = 22.dp
    val knobW by animateDpAsState(
        targetValue = if (pressed) {
            if (darkOverlay) 27.dp else 26.dp
        } else {
            baseKnob
        },
        animationSpec = spring(dampingRatio = 0.68f, stiffness = 520f),
        label = "switchKnobW",
    )
    val track by animateColorAsState(
        targetValue = if (darkOverlay) {
            if (checked) Color(0x66FFFFFF) else Color(0x24FFFFFF)
        } else {
            if (checked) c.green else c.segTrack
        },
        animationSpec = tween(if (darkOverlay) 220 else 200),
        label = "switchTrack",
    )
    val knobX by animateDpAsState(
        targetValue = if (checked) (trackW - pad * 2 - knobW).coerceAtLeast(0.dp) else 0.dp,
        animationSpec = spring(dampingRatio = 0.68f, stiffness = 440f),
        label = "switchKnobX",
    )
    val thumbShadow = if (darkOverlay) Color(0x47000000) else c.segThumbShadow

    Box(
        modifier = modifier
            .compactTouchTarget(visualHeight = trackH)
            .clickable(
                interactionSource = interaction,
                indication = null,
                role = Role.Switch,
            ) {
                playTouchHaptic(context, feedbackPrefs.uiHaptic)
                onCheckedChange(!checked)
            },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            modifier = Modifier
                .size(width = trackW, height = trackH)
                .clip(CircleShape)
                .background(track)
                .then(
                    if (darkOverlay) {
                        Modifier.border(
                            0.65.dp,
                            if (checked) Color(0x5EFFFFFF) else Color(0x1CFFFFFF),
                            CircleShape,
                        )
                    } else {
                        Modifier
                    },
                )
                .padding(pad),
        ) {
            Box(
                modifier = Modifier
                    .offset(x = knobX)
                    .size(width = knobW, height = baseKnob)
                    .shadow(
                        elevation = if (darkOverlay) 3.dp else 2.dp,
                        shape = CircleShape,
                        ambientColor = thumbShadow,
                        spotColor = thumbShadow,
                    )
                    .clip(CircleShape)
                    .background(Color.White),
            )
        }
    }
}
