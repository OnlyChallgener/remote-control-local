package com.rc.android.ui

import android.graphics.ColorMatrix
import android.graphics.ColorMatrixColorFilter
import android.graphics.Shader
import android.os.Build
import androidx.annotation.RequiresApi
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.drawscope.ContentDrawScope
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RenderEffect
import androidx.compose.ui.graphics.asComposeRenderEffect
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.node.DrawModifierNode
import androidx.compose.ui.node.GlobalPositionAwareModifierNode
import androidx.compose.ui.node.ModifierNodeElement
import androidx.compose.ui.node.invalidateDraw
import androidx.compose.ui.node.requireGraphicsContext
import androidx.compose.ui.unit.IntSize
import kotlin.math.ceil
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * Real frosted glass. The page records what it draws into [layer]; glass surfaces placed
 * above it draw that recording again, blurred, behind their own content.
 */
@Stable
class GlassBackdrop internal constructor(internal val layer: GraphicsLayer) {
    internal var origin by mutableStateOf(Offset.Zero)
    internal var hasRecording by mutableStateOf(false)
    internal var recordingVersion by mutableLongStateOf(0L)
}

/** Backdrop blur needs RenderEffect (Android 12+); older systems keep the plain tinted glass. */
val supportsBackdropBlur: Boolean = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S

@Composable
fun rememberGlassBackdrop(): GlassBackdrop {
    val layer = rememberGraphicsLayer()
    return remember(layer) { GlassBackdrop(layer) }
}

/**
 * Marks the content that glass surfaces should see through. Must not contain those surfaces.
 * When [active] is false, skips offscreen GraphicsLayer recording entirely for zero-cost scrolling.
 */
fun Modifier.glassBackdropSource(
    backdrop: GlassBackdrop,
    active: Boolean = true,
): Modifier = this
    .onGloballyPositioned { backdrop.origin = it.positionInRoot() }
    .drawWithContent {
        if (!active || !supportsBackdropBlur) {
            backdrop.hasRecording = false
            drawContent()
            return@drawWithContent
        }
        backdrop.layer.record { this@drawWithContent.drawContent() }
        backdrop.recordingVersion++
        backdrop.hasRecording = true
        drawLayer(backdrop.layer)
    }

@RequiresApi(Build.VERSION_CODES.S)
private fun createGlassRenderEffect(radiusPx: Float, saturation: Float): RenderEffect {
    val blur = android.graphics.RenderEffect.createBlurEffect(
        radiusPx,
        radiusPx,
        Shader.TileMode.CLAMP,
    )
    val native = if (saturation != 1f) {
        val cm = ColorMatrix().apply { setSaturation(saturation) }
        android.graphics.RenderEffect.createChainEffect(
            android.graphics.RenderEffect.createColorFilterEffect(ColorMatrixColorFilter(cm)),
            blur,
        )
    } else {
        blur
    }
    return native.asComposeRenderEffect()
}

/**
 * Draws the blurred backdrop under this element. Put it after the element's clip.
 * [saturation] > 1 chains a single GPU color-matrix saturation boost after the Gaussian blur,
 * matching CSS `backdrop-filter: blur(...) saturate(...)` with zero extra offscreen pass.
 */
fun Modifier.glassBackdropBlur(
    backdrop: GlassBackdrop,
    pageColor: Color,
    radius: Dp = 18.dp,
    saturation: Float = 1f,
): Modifier = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
    this.then(GlassBlurElement(backdrop, pageColor, radius, saturation))
} else this

@RequiresApi(Build.VERSION_CODES.S)
private data class GlassBlurElement(
    val backdrop: GlassBackdrop,
    val pageColor: Color,
    val radius: Dp,
    val saturation: Float,
) : ModifierNodeElement<GlassBlurNode>() {
    override fun create() = GlassBlurNode(this)
    override fun update(node: GlassBlurNode) { node.config = this }
}

@RequiresApi(Build.VERSION_CODES.S)
private class GlassBlurNode(var config: GlassBlurElement) :
    Modifier.Node(), DrawModifierNode, GlobalPositionAwareModifierNode {
    private lateinit var blurLayer: GraphicsLayer
    private var origin = Offset.Zero
    private var recordedConfig: GlassBlurElement? = null
    private var recordedVersion = -1L
    private var recordedOffset = Offset.Zero
    private var effectRadius = Float.NaN
    private var effectSaturation = Float.NaN

    override fun onAttach() {
        blurLayer = requireGraphicsContext().createGraphicsLayer()
        recordedVersion = -1L
        effectRadius = Float.NaN
    }

    override fun onDetach() {
        requireGraphicsContext().releaseGraphicsLayer(blurLayer)
    }

    override fun onGloballyPositioned(coordinates: LayoutCoordinates) {
        val position = coordinates.positionInRoot()
        if (origin != position) {
            origin = position
            invalidateDraw()
        }
    }

    override fun ContentDrawScope.draw() {
        val backdrop = config.backdrop
        if (backdrop.hasRecording && size.width > 0f && size.height > 0f) {
            val radius = config.radius.toPx().coerceAtLeast(1f) * 0.5f
            if (radius != effectRadius || config.saturation != effectSaturation) {
                blurLayer.renderEffect = createGlassRenderEffect(radius, config.saturation)
                effectRadius = radius
                effectSaturation = config.saturation
            }
            val halfSize = IntSize(ceil(size.width * 0.5f).toInt(), ceil(size.height * 0.5f).toInt())
            val offset = backdrop.origin - origin
            if (recordedConfig != config || recordedVersion != backdrop.recordingVersion ||
                recordedOffset != offset || blurLayer.size != halfSize
            ) {
                blurLayer.record(size = halfSize) {
                    drawRect(config.pageColor)
                    scale(0.5f, pivot = Offset.Zero) {
                        translate(offset.x, offset.y) { drawLayer(backdrop.layer) }
                    }
                }
                recordedConfig = config
                recordedVersion = backdrop.recordingVersion
                recordedOffset = offset
            }
            scale(2f, pivot = Offset.Zero) { drawLayer(blurLayer) }
        }
        drawContent()
    }
}
