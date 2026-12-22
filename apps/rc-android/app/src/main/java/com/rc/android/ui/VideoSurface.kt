package com.rc.android.ui

import android.view.Surface
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.rc.android.video.GlVideoSurfaceView
import com.rc.android.video.GlVideoTextureView
import kotlin.math.roundToInt

internal class ViewportTransformState {
    val zoom = mutableFloatStateOf(1f)
    val panX = mutableFloatStateOf(0f)
    val panY = mutableFloatStateOf(0f)
    val isZoomed by derivedStateOf { zoom.floatValue > 1.05f }
    // The capsule shows one decimal and its reset button appears above 1.02x.
    val badgeZoom = derivedStateOf {
        val scale = zoom.floatValue
        if (scale <= 1.02f) 1f else maxOf(1.03f, (scale * 10f).roundToInt() / 10f)
    }
}

/**
 * Tear-free GPU video canvas powered by MediaCodec -> SurfaceTexture -> GLES 2.0 -> SurfaceView.
 * Preserves strict 1:1 aspect ratio, supports smooth matrix zoom/pan, GPU rounded corners,
 * and adaptive zoom sharpening without SurfaceView/Compose punch-through artifacts.
 */
@Composable
fun VideoSurface(
    streamWidth: Int,
    streamHeight: Int,
    onSurfaceReady: (Surface) -> Unit,
    onSurfaceDestroyed: (Surface) -> Unit,
    modifier: Modifier = Modifier,
    zoomScale: Float = 1f,
    panX: Float = 0f,
    panY: Float = 0f,
    cornerRadius: Dp = 0.dp,
    outsideColor: Color = Color.Black,
    sampleColor: Boolean = false,
    onDominantColor: ((Float, Float, Float) -> Unit)? = null,
    windowFocused: Boolean = LocalWindowInfo.current.isWindowFocused,
    occluded: Boolean = false,
) {
    ViewportVideoSurface(
        streamWidth, streamHeight, onSurfaceReady, onSurfaceDestroyed,
        modifier, cornerRadius, outsideColor, sampleColor, onDominantColor,
        windowFocused, occluded,
    ) { AutoFocusViewport(zoomScale, panX, panY) }
}

@Composable
internal fun ViewportVideoSurface(
    streamWidth: Int,
    streamHeight: Int,
    onSurfaceReady: (Surface) -> Unit,
    onSurfaceDestroyed: (Surface) -> Unit,
    modifier: Modifier = Modifier,
    cornerRadius: Dp = 0.dp,
    outsideColor: Color = Color.Black,
    sampleColor: Boolean = false,
    onDominantColor: ((Float, Float, Float) -> Unit)? = null,
    windowFocused: Boolean = LocalWindowInfo.current.isWindowFocused,
    occluded: Boolean = false,
    onVideoViewChanged: ((GlVideoSurfaceView?) -> Unit)? = null,
    originalPixels: Boolean = false,
    readViewport: () -> AutoFocusViewport,
) {
    val density = LocalDensity.current
    val cornerRadiusPx = with(density) { cornerRadius.toPx() }
    var glViewRef by remember { mutableStateOf<GlVideoSurfaceView?>(null) }

    DisposableEffect(Unit) {
        onDispose {
            onVideoViewChanged?.invoke(null)
            glViewRef?.release()
            glViewRef = null
        }
    }

    Box(modifier = if (cornerRadius > 0.dp) modifier.background(outsideColor) else modifier) {
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { ctx ->
                GlVideoSurfaceView(
                    context = ctx,
                    onDecoderSurfaceReady = onSurfaceReady,
                    onDecoderSurfaceDestroyed = onSurfaceDestroyed,
                ).also { view ->
                    glViewRef = view
                    onVideoViewChanged?.invoke(view)
                }
            },
            update = { view ->
                view.setWindowFocused(windowFocused)
                view.setOccluded(occluded)
                // AndroidView observes these snapshot reads independently of the screen composition.
                val (zoomScale, panX, panY) = readViewport()
                view.updateRenderParams(
                    streamW = streamWidth,
                    streamH = streamHeight,
                    zoom = zoomScale,
                    originalPixels = originalPixels,
                    px = panX,
                    py = panY,
                    cornerRadius = cornerRadiusPx,
                    outsideR = outsideColor.red,
                    outsideG = outsideColor.green,
                    outsideB = outsideColor.blue,
                    sampleColor = sampleColor,
                    dominantColorCallback = onDominantColor,
                )
            },
        )
    }
}

/**
 * Transparent RGBA [TextureView] video stage for the Hub preview card.
 * Stays fixed at `fillMaxSize()` of the outer TV box while the GPU shader smoothly morphs
 * the floating rounded video card, drop shadow, glass rim, and cross-dissolves across monitor
 * switches without SurfaceFlinger layer wobble or hiding the Liquid Glass backdrop behind it.
 */
@Composable
fun HubStageVideoSurface(
    streamWidth: Int,
    streamHeight: Int,
    outerCornerRadius: Dp,
    darkTheme: Boolean,
    switchToken: Int,
    onSurfaceReady: (Surface) -> Unit,
    onSurfaceDestroyed: (Surface) -> Unit,
    modifier: Modifier = Modifier,
    sampleColor: Boolean = false,
    onDominantColor: ((Float, Float, Float) -> Unit)? = null,
) = HubStageVideoSurface(
    streamWidth, streamHeight, outerCornerRadius, darkTheme, switchToken,
    onSurfaceReady, onSurfaceDestroyed, modifier, sampleColor, false, onDominantColor,
)

@Composable
fun HubStageVideoSurface(
    streamWidth: Int,
    streamHeight: Int,
    outerCornerRadius: Dp,
    darkTheme: Boolean,
    switchToken: Int,
    onSurfaceReady: (Surface) -> Unit,
    onSurfaceDestroyed: (Surface) -> Unit,
    modifier: Modifier = Modifier,
    sampleColor: Boolean = false,
    occluded: Boolean,
    onDominantColor: ((Float, Float, Float) -> Unit)? = null,
) {
    val windowFocused = LocalWindowInfo.current.isWindowFocused
    val density = LocalDensity.current.density
    var glViewRef by remember { mutableStateOf<GlVideoTextureView?>(null) }

    DisposableEffect(Unit) {
        onDispose {
            glViewRef?.release()
            glViewRef = null
        }
    }

    AndroidView(
        modifier = modifier,
        factory = { ctx ->
            GlVideoTextureView(
                context = ctx,
                onDecoderSurfaceReady = onSurfaceReady,
                onDecoderSurfaceDestroyed = onSurfaceDestroyed,
            ).also { view ->
                glViewRef = view
                view.updateRenderParams(
                    streamW = streamWidth,
                    streamH = streamHeight,
                    outerRadiusDp = outerCornerRadius.value,
                    screenDensity = density,
                    isDarkTheme = darkTheme,
                    switchToken = switchToken,
                    sampleColor = sampleColor,
                    dominantColorCallback = onDominantColor,
                )
            }
        },
        update = { view ->
            view.setWindowFocused(windowFocused)
            view.setOccluded(occluded)
            view.updateRenderParams(
                streamW = streamWidth,
                streamH = streamHeight,
                outerRadiusDp = outerCornerRadius.value,
                screenDensity = density,
                isDarkTheme = darkTheme,
                switchToken = switchToken,
                sampleColor = sampleColor,
                dominantColorCallback = onDominantColor,
            )
        },
    )
}
