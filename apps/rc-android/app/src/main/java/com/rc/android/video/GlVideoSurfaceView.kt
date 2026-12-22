package com.rc.android.video

import android.content.Context
import android.graphics.PixelFormat
import android.graphics.SurfaceTexture
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLDisplay
import android.opengl.EGLSurface
import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.opengl.GLES30
import android.os.Build
import android.os.Looper
import android.os.PerformanceHintManager
import android.os.Process
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Log
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.TextureView
import com.rc.android.ui.HubStageFit
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.FloatBuffer
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.roundToInt

internal class DecoderRenderSurface(texture: SurfaceTexture, val renderer: GlVideoRenderer) : Surface(texture)

/**
 * Shared MediaCodec -> SurfaceTexture (OES) -> EGL/GLES 2.0 video renderer used by both:
 * - [GlVideoSurfaceView] (`SurfaceView`, opaque, zero extra latency) for Fullscreen control.
 * - [GlVideoTextureView] (`TextureView`, transparent RGBA, synchronized with Compose) for the
 *   Hub live preview stage, where GPU-driven rounded-rect aspect morphing, soft drop shadow,
 *   and 1-FBO cross-dissolve eliminate SurfaceFlinger layer wobble and switch-veil flashes.
 */
internal class GlVideoRenderer(
    private val context: Context,
    private val transparentMode: Boolean,
    private val onDecoderSurfaceReady: (Surface) -> Unit,
    private val onDecoderSurfaceDestroyed: (Surface) -> Unit,
) {
    @Volatile private var streamWidth: Int = 1920
    @Volatile private var streamHeight: Int = 1080
    @Volatile private var zoomScale: Float = 1f
    @Volatile private var originalPixels: Boolean = false
    val presentedPixels: PresentedPixels? get() = renderThread?.presentedPixels
    @Volatile private var panX: Float = 0f
    @Volatile private var panY: Float = 0f
    @Volatile private var cornerRadiusPx: Float = 0f
    @Volatile private var outerCornerRadiusDp: Float = 14f
    @Volatile private var density: Float = 1f
    @Volatile private var hubStageMode: Boolean = false
    @Volatile private var darkTheme: Boolean = true
    @Volatile private var requestedSwitchToken: Int = 0
    @Volatile private var bgR: Float = 0f
    @Volatile private var bgG: Float = 0f
    @Volatile private var bgB: Float = 0f
    @Volatile private var sampleColorEnabled: Boolean = false
    @Volatile private var colorSampleDirty: Boolean = true
    @Volatile private var colorSampleDirtyMs: Long = 0L
    @Volatile private var onDominantColor: ((Float, Float, Float) -> Unit)? = null

    private val mainHandler = Handler(Looper.getMainLooper())
    @Volatile var displayHz = 60f
        private set
    @Volatile var videoFocused = true
        private set
    @Volatile var videoOccluded = false
        private set

    fun setWindowFocused(focused: Boolean) {
        if (videoFocused == focused) return
        videoFocused = focused
        renderThread?.requestRender()
    }

    fun setOccluded(covered: Boolean) {
        if (videoOccluded == covered) return
        videoOccluded = covered
        renderThread?.requestRender()
    }

    private var renderThread: RenderThread? = null

    fun updateRenderParams(
        streamW: Int,
        streamH: Int,
        zoom: Float,
        px: Float,
        py: Float,
        cornerRadius: Float,
        outsideR: Float = 0f,
        outsideG: Float = 0f,
        outsideB: Float = 0f,
        sampleColor: Boolean = false,
        dominantColorCallback: ((Float, Float, Float) -> Unit)? = null,
        stageMode: Boolean = false,
        outerRadiusDp: Float = 14f,
        screenDensity: Float = 1f,
        isDarkTheme: Boolean = true,
        switchToken: Int = 0,
        originalPixels: Boolean = false,
    ) {
        val newW = streamW.coerceAtLeast(1)
        val newH = streamH.coerceAtLeast(1)
        val newZoom = zoom.takeIf { it.isFinite() && it > 0f } ?: 1f
        val newCornerRadius = cornerRadius.coerceAtLeast(0f)
        val newBgR = outsideR.coerceIn(0f, 1f)
        val newBgG = outsideG.coerceIn(0f, 1f)
        val newBgB = outsideB.coerceIn(0f, 1f)
        val newDensity = screenDensity.coerceAtLeast(0.5f)
        val sizeChanged = streamWidth != newW || streamHeight != newH
        val switchChanged = requestedSwitchToken != switchToken
        val sampleActivated = !sampleColorEnabled && sampleColor
        val sampleChanged = sampleColorEnabled != sampleColor
        val visualChanged = sizeChanged ||
            switchChanged ||
            zoomScale != newZoom ||
            this.originalPixels != originalPixels ||
            panX != px ||
            panY != py ||
            cornerRadiusPx != newCornerRadius ||
            outerCornerRadiusDp != outerRadiusDp ||
            density != newDensity ||
            hubStageMode != stageMode ||
            darkTheme != isDarkTheme ||
            bgR != newBgR ||
            bgG != newBgG ||
            bgB != newBgB
        streamWidth = newW
        streamHeight = newH
        zoomScale = newZoom
        this.originalPixels = originalPixels
        panX = px
        panY = py
        cornerRadiusPx = newCornerRadius
        outerCornerRadiusDp = outerRadiusDp
        density = newDensity
        hubStageMode = stageMode
        darkTheme = isDarkTheme
        requestedSwitchToken = switchToken
        bgR = newBgR
        bgG = newBgG
        bgB = newBgB
        sampleColorEnabled = sampleColor
        onDominantColor = dominantColorCallback
        if (sampleActivated || sizeChanged || switchChanged) {
            colorSampleDirtyMs = SystemClock.uptimeMillis()
            colorSampleDirty = true
        }
        if (visualChanged) {
            renderThread?.requestRender()
        } else if (sampleChanged) {
            renderThread?.wakeForColorSample()
        }
    }

    fun start(surface: Surface, width: Int, height: Int, refreshRate: Float) {
        displayHz = refreshRate
        stop()
        val rt = RenderThread(surface, width.coerceAtLeast(1), height.coerceAtLeast(1))
        renderThread = rt
        rt.start()
    }

    fun onViewportChanged(width: Int, height: Int) {
        renderThread?.onViewportChanged(width.coerceAtLeast(1), height.coerceAtLeast(1))
    }

    fun stop() {
        val rt = renderThread
        renderThread = null
        rt?.stopWindow()
    }

    private inner class RenderThread(
        private val windowSurface: Surface,
        initW: Int,
        initH: Int,
    ) : Thread("rc-gl-video") {
        @Volatile var presentedPixels: PresentedPixels? = null
            private set
        private var drawnPixels: PresentedPixels? = null

        private val lock = Object()
        private val running = AtomicBoolean(true)
        private var pendingFrames = 0
        private var renderRequested = true
        private var viewportW = initW
        private var viewportH = initH

        private var eglDisplay: EGLDisplay = EGL14.EGL_NO_DISPLAY
        private var eglContext: EGLContext = EGL14.EGL_NO_CONTEXT
        private var eglSurface: EGLSurface = EGL14.EGL_NO_SURFACE
        private var eglInitialized = false
        private var program = 0
        private var oesTexId = 0
        private var surfaceTexture: SurfaceTexture? = null
        private var decoderSurface: Surface? = null

        private val stMatrix = FloatArray(16)
        private var uStMatrixLoc = -1
        private var uViewSizeLoc = -1
        private var uVideoRectLoc = -1
        private var uCornerRadiusLoc = -1
        private var uTexSizeLoc = -1
        private var uTexelsPerPxLoc = -1
        private var uBgColorLoc = -1
        private var uPrevTexSizeLoc = -1
        private var uMixLoc = -1
        private var uSimpleStLoc = -1
        private var uScaleOffsetLoc = -1
        private var uSingleTapLoc = -1
        private var es3 = false
        private var colorPbo = 0
        private var colorFence = 0L
        private var sampledToken = 0
        private val windowDetached = CountDownLatch(1)
        private var frameCbThread: HandlerThread? = null
        private var hint: PerformanceHintManager.Session? = null
        private var uTrayAlphaLoc = -1
        private var uDarkThemeLoc = -1
        private var uDensityLoc = -1
        private var aPosLoc = -1
        private var aTexLoc = -1

        // Lazily initialized 4x4 offscreen FBO for Hub tray dominant-color sampling
        private var colorSampleProgram = 0
        private var csAPosLoc = -1
        private var csATexLoc = -1
        private var csUStMatrixLoc = -1
        private var csUTexelSizeLoc = -1
        private var colorSampleFboId = 0
        private var colorSampleTexId = 0
        private var colorSampleFboReady = false
        private var colorSampleInitFailed = false
        private var lastColorSampleMs = 0L
        private val colorSampleBuf: ByteBuffer = ByteBuffer.allocateDirect(COLOR_SAMPLE_SIZE * COLOR_SAMPLE_SIZE * 4).order(ByteOrder.nativeOrder())

        // Lazily initialized 1-frame snapshot FBO for silky Hub monitor cross-dissolve
        private var copyProgram = 0
        private var cpAPosLoc = -1
        private var cpATexLoc = -1
        private var cpUStMatrixLoc = -1
        private var prevFboId = 0
        private var prevTexId = 0
        private var prevFboW = 0
        private var prevFboH = 0
        private var prevCopyInitFailed = false

        // Monitor-switch crossfade & aspect-morph state (only active in Hub transparent stage mode)
        private var lastAppliedSwitchToken = requestedSwitchToken
        private var switchArmed = false
        private var armedAtGen = 0
        private var armedAtW = 0
        private var armedAtH = 0
        private var armedAtMs = 0L
        private var hasPrevTex = false
        private var animating = false
        private var animUseCrossfade = false
        private var animStartMs = 0L
        private val animFromRect = FloatArray(4)
        private var animFromRadius = 0f
        private var animFromTray = 0f
        private var animFromTexW = 1f
        private var animFromTexH = 1f
        private val curDrawnRect = FloatArray(4)
        private var curDrawnRadius = 0f
        private var curDrawnTray = 0f
        private var curDrawnValid = false
        private var lastDrawnVw = 0
        private var lastDrawnVh = 0

        private val quadBuffer: FloatBuffer = ByteBuffer
            .allocateDirect(4 * 4 * 4)
            .order(ByteOrder.nativeOrder())
            .asFloatBuffer()
            .apply {
                // Full-screen triangle strip: x, y, u, v
                put(
                    floatArrayOf(
                        -1f, -1f, 0f, 0f,
                        1f, -1f, 1f, 0f,
                        -1f, 1f, 0f, 1f,
                        1f, 1f, 1f, 1f,
                    ),
                )
                position(0)
            }

        fun requestRender() {
            synchronized(lock) {
                renderRequested = true
                lock.notifyAll()
            }
        }

        fun wakeForColorSample() {
            synchronized(lock) {
                lock.notifyAll()
            }
        }

        fun onViewportChanged(w: Int, h: Int) {
            synchronized(lock) {
                viewportW = w
                viewportH = h
                renderRequested = true
                lock.notifyAll()
            }
        }

        fun stopWindow() {
            running.set(false)
            synchronized(lock) { lock.notifyAll() }
            try {
                if (!windowDetached.await(1500L, TimeUnit.MILLISECONDS)) {
                    Log.w(TAG, "Timed out waiting for GL window detach")
                    interrupt()
                }
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        }

        override fun run() {
            try {
                renderLoop()
            } finally {
                try {
                    detachWindow()
                } finally {
                    windowDetached.countDown()
                }
                try {
                    decoderSurface?.let(onDecoderSurfaceDestroyed)
                } finally {
                    if (Build.VERSION.SDK_INT >= 31) hint?.close()
                    releaseGl()
                }
            }
        }

        private fun renderLoop() {
            if (!initGl()) {
                detachWindow()
                releaseGl()
                Log.e(TAG, "GL init failed; falling back to direct window Surface")
                onDecoderSurfaceReady(windowSurface)
                while (running.get()) {
                    synchronized(lock) {
                        if (running.get()) {
                            try {
                                lock.wait(200)
                            } catch (_: InterruptedException) {
                            }
                        }
                    }
                }
                onDecoderSurfaceDestroyed(windowSurface)
                return
            }

            val callbacks = HandlerThread("rc-gl-frame-cb").apply { start() }
            frameCbThread = callbacks
            val frameCbHandler = Handler(callbacks.looper)
            val st = SurfaceTexture(oesTexId)
            st.setOnFrameAvailableListener({
                synchronized(lock) {
                    pendingFrames += 1
                    lock.notifyAll()
                }
            }, frameCbHandler)
            val decSurf = DecoderRenderSurface(st, this@GlVideoRenderer)
            surfaceTexture = st
            decoderSurface = decSurf
            onDecoderSurfaceReady(decSurf)

            var activePolicy: Boolean? = null
            var hasReceivedFrame = false
            var latchedW = 0
            var latchedH = 0
            var latchedGen = 0
            var lastUnfocusedSwapMs = 0L

            while (running.get()) {
                var drainCount = 0
                var explicitDraw = false
                var needDraw = false
                var sampleTimerReady = false
                var vw = 0
                var vh = 0
                var keepGoing = true
                synchronized(lock) {
                    while (running.get() && !renderRequested && pendingFrames == 0 && (!animating || videoOccluded)) {
                        val colorWait = pendingColorSampleWaitMs(hasReceivedFrame && !switchArmed)
                        val armWait = pendingArmTimeoutWaitMs()
                        val waitMs = combineWaitMs(colorWait, armWait)
                        if (waitMs == 0L) {
                            if (armWait == 0L) {
                                needDraw = true
                            } else {
                                sampleTimerReady = true
                            }
                            break
                        }
                        try {
                            if (waitMs > 0L) {
                                lock.wait(waitMs)
                                if (colorFence != 0L && videoFocused && !videoOccluded && !animating && !switchArmed) {
                                    sampleTimerReady = true
                                    break
                                }
                            } else {
                                lock.wait()
                            }
                        } catch (_: InterruptedException) {
                            keepGoing = false
                            break
                        }
                    }
                    if (!running.get() || !keepGoing) {
                        keepGoing = false
                    } else {
                        explicitDraw = renderRequested
                        drainCount = pendingFrames
                        pendingFrames = 0
                        needDraw = needDraw || renderRequested || drainCount > 0 || animating
                        renderRequested = false
                        vw = viewportW
                        vh = viewportH
                    }
                }
                if (!keepGoing) break

                val active = videoFocused && !videoOccluded
                if (active != activePolicy) {
                    activePolicy = active
                    try {
                        Process.setThreadPriority(if (active) Process.THREAD_PRIORITY_DISPLAY else Process.THREAD_PRIORITY_DEFAULT)
                    } catch (denied: SecurityException) {
                        Log.w(TAG, "GL thread priority was denied", denied)
                    }
                    if (Build.VERSION.SDK_INT >= 31) {
                        hint?.close()
                        hint = if (active) context.getSystemService(PerformanceHintManager::class.java)
                            ?.createHintSession(intArrayOf(Process.myTid()), (1_000_000_000L / displayHz.toDouble()).toLong()) else null
                    }
                }

                if (needDraw) {
                    val nowMs = SystemClock.uptimeMillis()
                    if (lastDrawnVw > 0 && lastDrawnVh > 0 &&
                        (abs(vw - lastDrawnVw) > 2 || abs(vh - lastDrawnVh) > 2)
                    ) {
                        // Phone rotation / Hub resize: snap cleanly without morphing across orientations.
                        animating = false
                        switchArmed = false
                        curDrawnValid = false
                    }

                    // Arm a crossfade + morph snapshot the instant the user switches monitors.
                    // Skip re-arming if a host-initiated frame already started morphing within 250ms.
                    val reqToken = requestedSwitchToken
                    if (reqToken != lastAppliedSwitchToken) {
                        lastAppliedSwitchToken = reqToken
                        val justStartedMorph = animating && nowMs - animStartMs < 250L
                        if (transparentMode && hubStageMode && hasReceivedFrame && curDrawnValid && !justStartedMorph) {
                            val snapW = (if (latchedW > 0) latchedW else streamWidth).coerceAtLeast(1)
                            val snapH = (if (latchedH > 0) latchedH else streamHeight).coerceAtLeast(1)
                            if (capturePrevFramePass(snapW, snapH)) {
                                hasPrevTex = true
                                animFromTexW = snapW.toFloat()
                                animFromTexH = snapH.toFloat()
                            }
                            System.arraycopy(curDrawnRect, 0, animFromRect, 0, 4)
                            animFromRadius = curDrawnRadius
                            animFromTray = curDrawnTray
                            switchArmed = true
                            armedAtGen = latchedGen
                            armedAtW = latchedW
                            armedAtH = latchedH
                            armedAtMs = nowMs
                            animating = false
                        }
                    }

                    if (switchArmed && nowMs - armedAtMs >= SWITCH_ARM_TIMEOUT_MS) {
                        switchArmed = false
                    }

                    if (drainCount > 0) {
                        try {
                            repeat(drainCount) { st.updateTexImage() }
                            st.getTransformMatrix(stMatrix)
                            val ts = st.timestamp
                            val packed = DecodedFrameSizeLedger.lookupPacked(ts)
                            val fg = DecodedFrameSizeLedger.lookupGen(ts)
                            var fw = latchedW
                            var fh = latchedH
                            if (packed != 0L) {
                                val pw = (packed ushr 32).toInt()
                                val ph = (packed and 0xffffffffL).toInt()
                                if (pw > 0 && ph > 0) {
                                    fw = pw
                                    fh = ph
                                }
                            }
                            val sizeChanged = hasReceivedFrame &&
                                fw > 0 && fh > 0 &&
                                latchedW > 0 && latchedH > 0 &&
                                (fw != latchedW || fh != latchedH)
                            val genChanged = hasReceivedFrame && fg > 0 && armedAtGen > 0 && fg != armedAtGen
                            val armedSizeChanged = fw > 0 && fh > 0 &&
                                armedAtW > 0 && armedAtH > 0 &&
                                (fw != armedAtW || fh != armedAtH)

                            if (switchArmed && (genChanged || armedSizeChanged)) {
                                switchArmed = false
                                animating = true
                                animUseCrossfade = hasPrevTex && prevTexId != 0
                                animStartMs = SystemClock.uptimeMillis()
                                colorSampleDirtyMs = animStartMs
                                colorSampleDirty = true
                            } else if (!switchArmed && transparentMode && hubStageMode && curDrawnValid && sizeChanged) {
                                // Spontaneous aspect change (e.g. host monitor rotation or virtual display closed)
                                System.arraycopy(curDrawnRect, 0, animFromRect, 0, 4)
                                animFromRadius = curDrawnRadius
                                animFromTray = curDrawnTray
                                animating = true
                                animUseCrossfade = false
                                animStartMs = SystemClock.uptimeMillis()
                                colorSampleDirtyMs = animStartMs
                                colorSampleDirty = true
                            }

                            if (fw > 0 && fh > 0) {
                                if (latchedW != fw || latchedH != fh) {
                                    latchedW = fw
                                    latchedH = fh
                                    colorSampleDirtyMs = SystemClock.uptimeMillis()
                                    colorSampleDirty = true
                                }
                            }
                            if (fg > 0) {
                                latchedGen = fg
                            }
                            if (!hasReceivedFrame) {
                                hasReceivedFrame = true
                                colorSampleDirtyMs = SystemClock.uptimeMillis()
                                colorSampleDirty = true
                            }
                        } catch (e: Throwable) {
                            Log.w(TAG, "updateTexImage failed: ${e.message}")
                        }
                    }

                    if (videoOccluded) continue
                    // The already displayed snapshot is stable. Layout and focus changes may redraw it.
                    if (switchArmed && hasPrevTex && !explicitDraw) continue
                    // Unfocused overlays (e.g. translucent Control Center) lose window focus without
                    // occluding the view; still drain SurfaceTexture above, but cap swaps to ~20 fps
                    // so SurfaceFlinger backdrop blur isn't re-composited at 60 Hz.
                    if (!videoFocused && !explicitDraw && !animating) {
                        val nowMs = SystemClock.uptimeMillis()
                        if (nowMs - lastUnfocusedSwapMs < 50L) continue
                        lastUnfocusedSwapMs = nowMs
                    }
                    val workStart = System.nanoTime()
                    drawFrame(vw, vh, hasReceivedFrame, latchedW, latchedH)
                    if (Build.VERSION.SDK_INT >= 31) hint?.reportActualWorkDuration((System.nanoTime() - workStart).coerceAtLeast(1L))
                    if (!videoOccluded && EGL14.eglSwapBuffers(eglDisplay, eglSurface)) {
                        presentedPixels = drawnPixels
                    }
                    if (!switchArmed && !animating && prevTexId != 0) releasePrevFrameGl()
                    if (hasReceivedFrame && !switchArmed) {
                        maybeSampleDominantColor()
                    }
                } else if (sampleTimerReady && hasReceivedFrame && !switchArmed) {
                    maybeSampleDominantColor()
                }
            }

        }

        private fun pendingArmTimeoutWaitMs(): Long {
            if (!switchArmed || videoOccluded) return -1L
            val elapsed = SystemClock.uptimeMillis() - armedAtMs
            return if (elapsed >= SWITCH_ARM_TIMEOUT_MS) {
                0L
            } else {
                (SWITCH_ARM_TIMEOUT_MS - elapsed).coerceAtLeast(1L)
            }
        }

        private fun combineWaitMs(a: Long, b: Long): Long {
            if (a == 0L || b == 0L) return 0L
            if (a < 0L) return b
            if (b < 0L) return a
            return minOf(a, b)
        }

        private fun drawFrame(
            vw: Int,
            vh: Int,
            hasFrame: Boolean,
            latchedW: Int,
            latchedH: Int,
        ) {
            lastDrawnVw = vw
            lastDrawnVh = vh

            if (!hasFrame) {
                drawnPixels = null
                GLES20.glViewport(0, 0, vw, vh)
                if (transparentMode) {
                    GLES20.glClearColor(0f, 0f, 0f, 0f)
                } else {
                    GLES20.glClearColor(0f, 0f, 0f, 1f)
                }
                GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
                return
            }

            val cw = vw.toFloat().coerceAtLeast(1f)
            val ch = vh.toFloat().coerceAtLeast(1f)
            val sw = (if (latchedW > 0) latchedW else streamWidth).coerceAtLeast(1).toFloat()
            val sh = (if (latchedH > 0) latchedH else streamHeight).coerceAtLeast(1).toFloat()
            val dens = density.coerceAtLeast(0.5f)

            val left: Float
            val top: Float
            val scaledW: Float
            val scaledH: Float
            val activeRadius: Float
            val activeTray: Float
            val activeMix: Float

            if (transparentMode && hubStageMode) {
                drawnPixels = null
                val stage = HubStageFit.compute(
                    fw = cw / dens,
                    fh = ch / dens,
                    pw = sw,
                    ph = sh,
                    outerR = outerCornerRadiusDp,
                )
                val targetL = stage.x * dens
                val targetT = stage.y * dens
                val targetW = stage.w * dens
                val targetH = stage.h * dens
                val targetR = stage.radius * dens
                val targetTray = if (stage.tray) 1f else 0f

                if (switchArmed && hasPrevTex && prevTexId != 0) {
                    left = animFromRect[0]
                    top = animFromRect[1]
                    scaledW = animFromRect[2].coerceAtLeast(1f)
                    scaledH = animFromRect[3].coerceAtLeast(1f)
                    activeRadius = animFromRadius
                    activeTray = animFromTray
                    activeMix = 0f
                } else if (animating) {
                    val elapsed = (SystemClock.uptimeMillis() - animStartMs).coerceAtLeast(0L)
                    val rawT = (elapsed.toFloat() / SWITCH_ANIM_MS.toFloat()).coerceIn(0f, 1f)
                    val inv = 1f - rawT
                    val ease = 1f - inv * inv * inv
                    left = animFromRect[0] + (targetL - animFromRect[0]) * ease
                    top = animFromRect[1] + (targetT - animFromRect[1]) * ease
                    scaledW = (animFromRect[2] + (targetW - animFromRect[2]) * ease).coerceAtLeast(1f)
                    scaledH = (animFromRect[3] + (targetH - animFromRect[3]) * ease).coerceAtLeast(1f)
                    activeRadius = animFromRadius + (targetR - animFromRadius) * ease
                    activeTray = animFromTray + (targetTray - animFromTray) * ease
                    activeMix = if (animUseCrossfade && prevTexId != 0) ease else 1f
                    if (rawT >= 1f) {
                        animating = false
                    }
                } else {
                    left = targetL
                    top = targetT
                    scaledW = targetW.coerceAtLeast(1f)
                    scaledH = targetH.coerceAtLeast(1f)
                    activeRadius = targetR
                    activeTray = targetTray
                    activeMix = 1f
                }
                curDrawnRect[0] = left
                curDrawnRect[1] = top
                curDrawnRect[2] = scaledW
                curDrawnRect[3] = scaledH
                curDrawnRadius = activeRadius
                curDrawnTray = activeTray
                curDrawnValid = true
            } else {
                val streamAspect = sw / sh
                val viewAspect = cw / ch
                val baseW: Float
                val baseH: Float
                if (viewAspect > streamAspect) {
                    baseH = ch
                    baseW = ch * streamAspect
                } else {
                    baseW = cw
                    baseH = cw / streamAspect
                }
                val z = zoomScale
                val exact = originalPixels
                scaledW = if (exact) sw else baseW * z
                scaledH = if (exact) sh else baseH * z
                left = videoFrameOrigin(cw, scaledW, panX, exact)
                top = videoFrameOrigin(ch, scaledH, panY, exact)
                // The decoded size can lag StreamMeta during a monitor switch. Only expose a
                // rectangle to input after a successful swap, never a future advertised frame.
                drawnPixels = if (exact) {
                    val old = drawnPixels
                    if (old != null && old.matches(vw, vh, sw.toInt(), sh.toInt()) &&
                        old.left == left && old.top == top) old
                    else PresentedPixels(vw, vh, sw.toInt(), sh.toInt(), left, top)
                } else null
                activeRadius = cornerRadiusPx
                activeTray = 0f
                activeMix = 1f
            }

            GLES20.glViewport(0, 0, vw, vh)
            if (transparentMode) {
                GLES20.glClearColor(0f, 0f, 0f, 0f)
            } else {
                GLES20.glClearColor(0f, 0f, 0f, 1f)
            }
            GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)

            GLES20.glUseProgram(program)

            GLES20.glActiveTexture(GLES20.GL_TEXTURE0)
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, oesTexId)

            if (activeMix < 0.998f && prevTexId != 0) {
                GLES20.glActiveTexture(GLES20.GL_TEXTURE1)
                GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, prevTexId)
            }

            val simpleSt = stMatrix[1] == 0f && stMatrix[4] == 0f
            GLES20.glUniform1i(uSimpleStLoc, if (simpleSt) 1 else 0)
            if (simpleSt) GLES20.glUniform4f(uScaleOffsetLoc, stMatrix[0], stMatrix[5], stMatrix[12], stMatrix[13])
            else GLES20.glUniformMatrix4fv(uStMatrixLoc, 1, false, stMatrix, 0)
            GLES20.glUniform1i(uSingleTapLoc, if (videoFocused) 0 else 1)
            GLES20.glUniform2f(uViewSizeLoc, cw, ch)
            GLES20.glUniform4f(uVideoRectLoc, left, top, scaledW, scaledH)
            GLES20.glUniform1f(uCornerRadiusLoc, activeRadius)
            val texelsPerPx = (sw / scaledW.coerceAtLeast(1f)).coerceIn(0.05f, 8f)
            GLES20.glUniform2f(uTexSizeLoc, sw, sh)
            GLES20.glUniform1f(uTexelsPerPxLoc, texelsPerPx)
            GLES20.glUniform3f(uBgColorLoc, bgR, bgG, bgB)
            if (transparentMode) {
                GLES20.glUniform2f(uPrevTexSizeLoc, animFromTexW.coerceAtLeast(1f), animFromTexH.coerceAtLeast(1f))
                GLES20.glUniform1f(uMixLoc, activeMix)
                GLES20.glUniform1f(uTrayAlphaLoc, activeTray)
                GLES20.glUniform1f(uDarkThemeLoc, if (darkTheme) 1f else 0f)
                GLES20.glUniform1f(uDensityLoc, dens)
            }

            val scissor = !transparentMode && activeRadius <= 0.5f
            if (scissor) {
                val x0 = kotlin.math.floor(left).toInt().coerceIn(0, vw)
                val x1 = kotlin.math.ceil(left + scaledW).toInt().coerceIn(0, vw)
                val y0 = kotlin.math.floor(top).toInt().coerceIn(0, vh)
                val y1 = kotlin.math.ceil(top + scaledH).toInt().coerceIn(0, vh)
                GLES20.glEnable(GLES20.GL_SCISSOR_TEST)
                GLES20.glScissor(x0, vh - y1, x1 - x0, y1 - y0)
            }
            drawQuad(aPosLoc, aTexLoc)
            if (scissor) GLES20.glDisable(GLES20.GL_SCISSOR_TEST)
            if (activeMix < 0.998f && prevTexId != 0) {
                GLES20.glActiveTexture(GLES20.GL_TEXTURE1)
                GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, 0)
            }
            GLES20.glActiveTexture(GLES20.GL_TEXTURE0)
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, 0)

        }

        private fun drawQuad(pos: Int, tex: Int) {
            GLES20.glEnableVertexAttribArray(pos)
            GLES20.glVertexAttribPointer(pos, 2, GLES20.GL_FLOAT, false, 16, 0)
            GLES20.glEnableVertexAttribArray(tex)
            GLES20.glVertexAttribPointer(tex, 2, GLES20.GL_FLOAT, false, 16, 8)
            GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
            GLES20.glDisableVertexAttribArray(pos)
            GLES20.glDisableVertexAttribArray(tex)
        }

        private fun ensurePrevFrameGl(srcW: Int, srcH: Int): Boolean {
            if (prevCopyInitFailed) return false
            val scale = minOf(1f, PREV_SNAPSHOT_MAX_SIDE.toFloat() / max(srcW, srcH),
                lastDrawnVw.toFloat() / srcW, lastDrawnVh.toFloat() / srcH)
            val tw = (srcW * scale).roundToInt().coerceAtLeast(1)
            val th = (srcH * scale).roundToInt().coerceAtLeast(1)

            if (copyProgram == 0) {
                val prog = buildProgram(COLOR_SAMPLE_VERTEX_SHADER, COPY_OES_FRAGMENT_SHADER)
                if (prog == 0) {
                    prevCopyInitFailed = true
                    return false
                }
                copyProgram = prog
                cpAPosLoc = GLES20.glGetAttribLocation(prog, "aPos")
                cpATexLoc = GLES20.glGetAttribLocation(prog, "aTex")
                cpUStMatrixLoc = GLES20.glGetUniformLocation(prog, "uStMatrix")
                val uTex = GLES20.glGetUniformLocation(prog, "uTex")
                if (uTex >= 0) {
                    GLES20.glUseProgram(prog)
                    GLES20.glUniform1i(uTex, 0)
                    GLES20.glUseProgram(0)
                }
            }
            if (prevTexId == 0) {
                val tex = IntArray(1)
                GLES20.glGenTextures(1, tex, 0)
                prevTexId = tex[0]
                if (prevTexId == 0) {
                    prevCopyInitFailed = true
                    return false
                }
                GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, prevTexId)
                GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR)
                GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR)
                GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_CLAMP_TO_EDGE)
                GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_WRAP_T, GLES20.GL_CLAMP_TO_EDGE)
                GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, 0)
            }
            if (prevFboId == 0) {
                val fbo = IntArray(1)
                GLES20.glGenFramebuffers(1, fbo, 0)
                prevFboId = fbo[0]
                if (prevFboId == 0) {
                    prevCopyInitFailed = true
                    return false
                }
            }
            if (prevFboW != tw || prevFboH != th) {
                GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, prevTexId)
                GLES20.glTexImage2D(
                    GLES20.GL_TEXTURE_2D,
                    0,
                    GLES20.GL_RGBA,
                    tw,
                    th,
                    0,
                    GLES20.GL_RGBA,
                    GLES20.GL_UNSIGNED_BYTE,
                    null,
                )
                GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, 0)

                GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, prevFboId)
                GLES20.glFramebufferTexture2D(
                    GLES20.GL_FRAMEBUFFER,
                    GLES20.GL_COLOR_ATTACHMENT0,
                    GLES20.GL_TEXTURE_2D,
                    prevTexId,
                    0,
                )
                val status = GLES20.glCheckFramebufferStatus(GLES20.GL_FRAMEBUFFER)
                GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, 0)
                if (status != GLES20.GL_FRAMEBUFFER_COMPLETE) {
                    Log.w(TAG, "Prev-frame FBO incomplete: 0x${status.toString(16)}")
                    prevCopyInitFailed = true
                    return false
                }
                prevFboW = tw
                prevFboH = th
            }
            return true
        }

        private fun capturePrevFramePass(srcW: Int, srcH: Int): Boolean {
            if (!ensurePrevFrameGl(srcW, srcH)) return false

            GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, prevFboId)
            GLES20.glViewport(0, 0, prevFboW, prevFboH)

            GLES20.glUseProgram(copyProgram)
            GLES20.glActiveTexture(GLES20.GL_TEXTURE0)
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, oesTexId)
            GLES20.glUniformMatrix4fv(cpUStMatrixLoc, 1, false, stMatrix, 0)

            drawQuad(cpAPosLoc, cpATexLoc)
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, 0)
            GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, 0)
            return true
        }

        private fun releasePrevFrameGl() {
            if (prevFboId != 0) {
                GLES20.glDeleteFramebuffers(1, intArrayOf(prevFboId), 0)
                prevFboId = 0
            }
            if (prevTexId != 0) {
                GLES20.glDeleteTextures(1, intArrayOf(prevTexId), 0)
                prevTexId = 0
            }
            prevFboW = 0
            prevFboH = 0
            hasPrevTex = false
            prevCopyInitFailed = false
        }

        private fun maybeSampleDominantColor() {
            if (!videoFocused || videoOccluded || animating) return
            if (colorFence != 0L) {
                readPendingColor()
                if (colorFence != 0L) return
            }
            if (sampleColorEnabled && onDominantColor != null) {
                val nowMs = SystemClock.uptimeMillis()
                val dirtyReady = colorSampleDirty && (nowMs - colorSampleDirtyMs >= COLOR_SAMPLE_SETTLE_MS)
                val periodicReady = !colorSampleDirty && (nowMs - lastColorSampleMs >= COLOR_SAMPLE_INTERVAL_MS)
                if (dirtyReady || periodicReady) {
                    colorSampleDirty = false
                    lastColorSampleMs = nowMs
                    sampleDominantRgb()
                }
            }
        }

        private fun pendingColorSampleWaitMs(hasFrame: Boolean): Long {
            if (!hasFrame || !videoFocused || videoOccluded || animating) return -1L
            if (colorFence != 0L) return 16L
            if (!sampleColorEnabled || onDominantColor == null || !colorSampleDirty) return -1L
            val elapsed = SystemClock.uptimeMillis() - colorSampleDirtyMs
            return if (elapsed >= COLOR_SAMPLE_SETTLE_MS) {
                0L
            } else {
                (COLOR_SAMPLE_SETTLE_MS - elapsed).coerceAtLeast(1L)
            }
        }

        private fun sampleDominantRgb() {
            if (!renderColorSamplePass()) return
            val sampleToken = requestedSwitchToken
            GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, colorSampleFboId)
            if (es3) {
                if (colorPbo == 0) {
                    val id = IntArray(1)
                    GLES30.glGenBuffers(1, id, 0)
                    colorPbo = id[0]
                    GLES30.glBindBuffer(GLES30.GL_PIXEL_PACK_BUFFER, colorPbo)
                    GLES30.glBufferData(GLES30.GL_PIXEL_PACK_BUFFER, colorSampleBuf.capacity(), null, GLES30.GL_STREAM_READ)
                } else GLES30.glBindBuffer(GLES30.GL_PIXEL_PACK_BUFFER, colorPbo)
                GLES30.glReadPixels(0, 0, COLOR_SAMPLE_SIZE, COLOR_SAMPLE_SIZE, GLES20.GL_RGBA, GLES20.GL_UNSIGNED_BYTE, 0)
                sampledToken = sampleToken
                colorFence = GLES30.glFenceSync(GLES30.GL_SYNC_GPU_COMMANDS_COMPLETE, 0)
                GLES30.glBindBuffer(GLES30.GL_PIXEL_PACK_BUFFER, 0)
                GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, 0)
                GLES20.glFlush()
                return
            }
            colorSampleBuf.position(0)
            GLES20.glReadPixels(
                0,
                0,
                COLOR_SAMPLE_SIZE,
                COLOR_SAMPLE_SIZE,
                GLES20.GL_RGBA,
                GLES20.GL_UNSIGNED_BYTE,
                colorSampleBuf,
            )
            GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, 0)
            postColor(colorSampleBuf, sampleToken)
        }

        private fun readPendingColor() {
            val result = GLES30.glClientWaitSync(colorFence, 0, 0L)
            if (result == GLES30.GL_TIMEOUT_EXPIRED) return
            GLES30.glDeleteSync(colorFence)
            colorFence = 0L
            if (result == GLES30.GL_WAIT_FAILED) {
                Log.w(TAG, "Color sample fence wait failed")
                return
            }
            val sampleToken = sampledToken
            if (!sampleColorEnabled || onDominantColor == null || sampleToken != requestedSwitchToken || colorSampleDirty) return
            GLES30.glBindBuffer(GLES30.GL_PIXEL_PACK_BUFFER, colorPbo)
            val mapped = GLES30.glMapBufferRange(GLES30.GL_PIXEL_PACK_BUFFER, 0, colorSampleBuf.capacity(), GLES30.GL_MAP_READ_BIT) as? ByteBuffer
            if (mapped != null) {
                colorSampleBuf.clear()
                colorSampleBuf.put(mapped)
                if (GLES30.glUnmapBuffer(GLES30.GL_PIXEL_PACK_BUFFER)) postColor(colorSampleBuf, sampleToken)
            } else Log.w(TAG, "Color sample PBO map failed")
            GLES30.glBindBuffer(GLES30.GL_PIXEL_PACK_BUFFER, 0)
        }

        private fun postColor(pixels: ByteBuffer, sampleToken: Int) {
            val pixelCount = COLOR_SAMPLE_SIZE * COLOR_SAMPLE_SIZE
            var rSum = 0f
            var gSum = 0f
            var bSum = 0f
            for (i in 0 until pixelCount) {
                val base = i * 4
                rSum += (pixels.get(base).toInt() and 0xFF) / 255f
                gSum += (pixels.get(base + 1).toInt() and 0xFF) / 255f
                bSum += (pixels.get(base + 2).toInt() and 0xFF) / 255f
            }
            val invCount = 1f / pixelCount.toFloat()
            mainHandler.post {
                if (running.get() && videoFocused && !videoOccluded && sampleColorEnabled && requestedSwitchToken == sampleToken) {
                    onDominantColor?.invoke(rSum * invCount, gSum * invCount, bSum * invCount)
                }
            }
        }

        private fun ensureColorSampleGl(): Boolean {
            if (colorSampleInitFailed) return false
            if (colorSampleProgram == 0) {
                val prog = buildProgram(COLOR_SAMPLE_VERTEX_SHADER, COLOR_SAMPLE_FRAGMENT_SHADER)
                if (prog == 0) {
                    colorSampleInitFailed = true
                    return false
                }
                colorSampleProgram = prog
                csAPosLoc = GLES20.glGetAttribLocation(prog, "aPos")
                csATexLoc = GLES20.glGetAttribLocation(prog, "aTex")
                csUStMatrixLoc = GLES20.glGetUniformLocation(prog, "uStMatrix")
                csUTexelSizeLoc = GLES20.glGetUniformLocation(prog, "uTexelSize")
                val csUTexLoc = GLES20.glGetUniformLocation(prog, "uTex")
                if (csUTexLoc >= 0) {
                    GLES20.glUseProgram(prog)
                    GLES20.glUniform1i(csUTexLoc, 0)
                    GLES20.glUseProgram(0)
                }
            }
            if (colorSampleTexId == 0) {
                val tex = IntArray(1)
                GLES20.glGenTextures(1, tex, 0)
                colorSampleTexId = tex[0]
                if (colorSampleTexId == 0) {
                    colorSampleInitFailed = true
                    return false
                }
                GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, colorSampleTexId)
                GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR)
                GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR)
                GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_CLAMP_TO_EDGE)
                GLES20.glTexParameteri(GLES20.GL_TEXTURE_2D, GLES20.GL_TEXTURE_WRAP_T, GLES20.GL_CLAMP_TO_EDGE)
                GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, 0)
            }
            if (colorSampleFboId == 0) {
                val fbo = IntArray(1)
                GLES20.glGenFramebuffers(1, fbo, 0)
                colorSampleFboId = fbo[0]
                if (colorSampleFboId == 0) {
                    colorSampleInitFailed = true
                    return false
                }
            }
            if (!colorSampleFboReady) {
                GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, colorSampleTexId)
                GLES20.glTexImage2D(
                    GLES20.GL_TEXTURE_2D,
                    0,
                    GLES20.GL_RGBA,
                    COLOR_SAMPLE_SIZE,
                    COLOR_SAMPLE_SIZE,
                    0,
                    GLES20.GL_RGBA,
                    GLES20.GL_UNSIGNED_BYTE,
                    null,
                )
                GLES20.glBindTexture(GLES20.GL_TEXTURE_2D, 0)

                GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, colorSampleFboId)
                GLES20.glFramebufferTexture2D(
                    GLES20.GL_FRAMEBUFFER,
                    GLES20.GL_COLOR_ATTACHMENT0,
                    GLES20.GL_TEXTURE_2D,
                    colorSampleTexId,
                    0,
                )
                val status = GLES20.glCheckFramebufferStatus(GLES20.GL_FRAMEBUFFER)
                GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, 0)
                if (status != GLES20.GL_FRAMEBUFFER_COMPLETE) {
                    Log.w(TAG, "Color-sample FBO incomplete: 0x${status.toString(16)}")
                    colorSampleInitFailed = true
                    return false
                }
                colorSampleFboReady = true
            }
            return true
        }

        private fun renderColorSamplePass(): Boolean {
            if (!ensureColorSampleGl()) return false

            GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, colorSampleFboId)
            GLES20.glViewport(0, 0, COLOR_SAMPLE_SIZE, COLOR_SAMPLE_SIZE)

            GLES20.glUseProgram(colorSampleProgram)
            GLES20.glActiveTexture(GLES20.GL_TEXTURE0)
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, oesTexId)

            GLES20.glUniformMatrix4fv(csUStMatrixLoc, 1, false, stMatrix, 0)
            val invSize = 1f / COLOR_SAMPLE_SIZE.toFloat()
            GLES20.glUniform2f(csUTexelSizeLoc, invSize, invSize)

            drawQuad(csAPosLoc, csATexLoc)
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, 0)

            GLES20.glBindFramebuffer(GLES20.GL_FRAMEBUFFER, 0)
            return true
        }

        private fun initGl(): Boolean {
            eglDisplay = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
            if (eglDisplay == EGL14.EGL_NO_DISPLAY) return false
            val ver = IntArray(2)
            if (!EGL14.eglInitialize(eglDisplay, ver, 0, ver, 1)) return false
            eglInitialized = true

            val attr = IntArray(1)
            val count = IntArray(1)
            val surfAttrs = intArrayOf(EGL14.EGL_NONE)
            val fragSrc = VIDEO_FRAGMENT_SHADER + if (transparentMode) HUB_FRAGMENT_MAIN else FULLSCREEN_FRAGMENT_MAIN
            var ready = false
            for (version in 3 downTo 2) {
                val attrs = intArrayOf(
                    EGL14.EGL_RED_SIZE, 8,
                    EGL14.EGL_GREEN_SIZE, 8,
                    EGL14.EGL_BLUE_SIZE, 8,
                    EGL14.EGL_ALPHA_SIZE, if (transparentMode) 8 else 0,
                    EGL14.EGL_DEPTH_SIZE, 0,
                    EGL14.EGL_STENCIL_SIZE, 0,
                    EGL14.EGL_RENDERABLE_TYPE, if (version == 3) 0x40 else EGL14.EGL_OPENGL_ES2_BIT,
                    EGL14.EGL_SURFACE_TYPE, EGL14.EGL_WINDOW_BIT,
                    EGL14.EGL_NONE,
                )
                if (!EGL14.eglChooseConfig(eglDisplay, attrs, 0, null, 0, 0, count, 0) || count[0] == 0) continue
                val configs = arrayOfNulls<EGLConfig>(count[0])
                if (!EGL14.eglChooseConfig(eglDisplay, attrs, 0, configs, 0, configs.size, count, 0)) continue
                val validConfigs = configs.filterNotNull()
                val cfg = if (transparentMode) {
                    validConfigs.firstOrNull()
                } else {
                    validConfigs.firstOrNull {
                        EGL14.eglGetConfigAttrib(eglDisplay, it, EGL14.EGL_ALPHA_SIZE, attr, 0) && attr[0] == 0
                    } ?: validConfigs.firstOrNull()
                } ?: continue

                eglContext = EGL14.eglCreateContext(
                    eglDisplay,
                    cfg,
                    EGL14.EGL_NO_CONTEXT,
                    intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, version, EGL14.EGL_NONE),
                    0,
                )
                if (eglContext == EGL14.EGL_NO_CONTEXT) continue

                eglSurface = EGL14.eglCreateWindowSurface(eglDisplay, cfg, windowSurface, surfAttrs, 0)
                if (eglSurface == EGL14.EGL_NO_SURFACE) {
                    cleanupInitAttempt()
                    continue
                }

                if (!EGL14.eglMakeCurrent(eglDisplay, eglSurface, eglSurface, eglContext)) {
                    cleanupInitAttempt()
                    continue
                }
                EGL14.eglSwapInterval(eglDisplay, 1)

                program = buildProgram(VERTEX_SHADER, fragSrc)
                if (program == 0) {
                    cleanupInitAttempt()
                    continue
                }

                es3 = version == 3
                ready = true
                break
            }
            if (!ready) return false

            aPosLoc = GLES20.glGetAttribLocation(program, "aPos")
            aTexLoc = GLES20.glGetAttribLocation(program, "aTex")
            uStMatrixLoc = GLES20.glGetUniformLocation(program, "uStMatrix")
            uViewSizeLoc = GLES20.glGetUniformLocation(program, "uViewSize")
            uVideoRectLoc = GLES20.glGetUniformLocation(program, "uVideoRect")
            uCornerRadiusLoc = GLES20.glGetUniformLocation(program, "uCornerRadius")
            uTexSizeLoc = GLES20.glGetUniformLocation(program, "uTexSize")
            uTexelsPerPxLoc = GLES20.glGetUniformLocation(program, "uTexelsPerPx")
            uBgColorLoc = GLES20.glGetUniformLocation(program, "uBgColor")
            uPrevTexSizeLoc = GLES20.glGetUniformLocation(program, "uPrevTexSize")
            uMixLoc = GLES20.glGetUniformLocation(program, "uMix")
            uSimpleStLoc = GLES20.glGetUniformLocation(program, "uSimpleSt")
            uScaleOffsetLoc = GLES20.glGetUniformLocation(program, "uScaleOffset")
            uSingleTapLoc = GLES20.glGetUniformLocation(program, "uSingleTap")
            uTrayAlphaLoc = GLES20.glGetUniformLocation(program, "uTrayAlpha")
            uDarkThemeLoc = GLES20.glGetUniformLocation(program, "uDarkTheme")
            uDensityLoc = GLES20.glGetUniformLocation(program, "uDensity")

            GLES20.glUseProgram(program)
            val uTexLoc = GLES20.glGetUniformLocation(program, "uTex")
            if (uTexLoc >= 0) GLES20.glUniform1i(uTexLoc, 0)
            val uPrevTexLoc = GLES20.glGetUniformLocation(program, "uPrevTex")
            if (uPrevTexLoc >= 0) GLES20.glUniform1i(uPrevTexLoc, 1)
            GLES20.glUseProgram(0)

            val tex = IntArray(1)
            GLES20.glGenTextures(1, tex, 0)
            oesTexId = tex[0]
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, oesTexId)
            GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR)
            GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR)
            GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_CLAMP_TO_EDGE)
            GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_WRAP_T, GLES20.GL_CLAMP_TO_EDGE)
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, 0)

            val vbo = IntArray(1)
            GLES20.glGenBuffers(1, vbo, 0)
            GLES20.glBindBuffer(GLES20.GL_ARRAY_BUFFER, vbo[0])
            GLES20.glBufferData(GLES20.GL_ARRAY_BUFFER, quadBuffer.capacity() * 4, quadBuffer, GLES20.GL_STATIC_DRAW)
            android.opengl.Matrix.setIdentityM(stMatrix, 0)
            return true
        }

        private fun cleanupInitAttempt() {
            if (program != 0) {
                GLES20.glDeleteProgram(program)
                program = 0
            }
            EGL14.eglMakeCurrent(eglDisplay, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
            if (eglSurface != EGL14.EGL_NO_SURFACE) {
                EGL14.eglDestroySurface(eglDisplay, eglSurface)
                eglSurface = EGL14.EGL_NO_SURFACE
            }
            if (eglContext != EGL14.EGL_NO_CONTEXT) {
                EGL14.eglDestroyContext(eglDisplay, eglContext)
                eglContext = EGL14.EGL_NO_CONTEXT
            }
            es3 = false
        }

        private fun detachWindow() {
            if (eglSurface != EGL14.EGL_NO_SURFACE) {
                EGL14.eglMakeCurrent(eglDisplay, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
                EGL14.eglDestroySurface(eglDisplay, eglSurface)
                eglSurface = EGL14.EGL_NO_SURFACE
            }
        }

        private fun releaseGl() {
            frameCbThread?.quitSafely()
            decoderSurface?.release()
            surfaceTexture?.release()
            if (eglDisplay != EGL14.EGL_NO_DISPLAY) {
                // The context is unshared: destroying it releases its programs, textures, buffers and fences.
                if (eglContext != EGL14.EGL_NO_CONTEXT) EGL14.eglDestroyContext(eglDisplay, eglContext)
                if (eglInitialized) {
                    EGL14.eglTerminate(eglDisplay)
                    eglInitialized = false
                }
                EGL14.eglReleaseThread()
                eglDisplay = EGL14.EGL_NO_DISPLAY
                eglContext = EGL14.EGL_NO_CONTEXT
            }
        }
    }

    companion object {
        private const val TAG = "GlVideoRenderer"
        private const val COLOR_SAMPLE_SIZE = 4
        private const val COLOR_SAMPLE_SETTLE_MS = 120L
        private const val COLOR_SAMPLE_INTERVAL_MS = 3500L
        private const val PREV_SNAPSHOT_MAX_SIDE = 960
        private const val SWITCH_ANIM_MS = 190L
        private const val SWITCH_ARM_TIMEOUT_MS = 900L

        private const val COLOR_SAMPLE_VERTEX_SHADER = """
            precision mediump float;
            attribute vec2 aPos;
            attribute vec2 aTex;
            varying highp vec2 vUv;
            void main() {
                gl_Position = vec4(aPos, 0.0, 1.0);
                vUv = aTex;
            }
        """

        private const val COPY_OES_FRAGMENT_SHADER = """
            #extension GL_OES_EGL_image_external : require
            precision mediump float;

            uniform samplerExternalOES uTex;
            uniform highp mat4 uStMatrix;

            varying highp vec2 vUv;

            void main() {
                highp vec2 uv = (uStMatrix * vec4(clamp(vUv, vec2(0.001), vec2(0.999)), 0.0, 1.0)).xy;
                gl_FragColor = vec4(texture2D(uTex, uv).rgb, 1.0);
            }
        """

        private const val COLOR_SAMPLE_FRAGMENT_SHADER = """
            #extension GL_OES_EGL_image_external : require
            precision mediump float;

            uniform samplerExternalOES uTex;
            uniform highp mat4 uStMatrix;
            uniform vec2 uTexelSize;

            varying highp vec2 vUv;

            vec3 sampleOes(highp vec2 p) {
                highp vec2 c = clamp(p, vec2(0.001), vec2(0.999));
                highp vec2 uv = (uStMatrix * vec4(c, 0.0, 1.0)).xy;
                return texture2D(uTex, uv).rgb;
            }

            void main() {
                vec2 q = uTexelSize * 0.25;
                vec3 col = 0.25 * (
                    sampleOes(vUv + vec2(-q.x, -q.y)) +
                    sampleOes(vUv + vec2( q.x, -q.y)) +
                    sampleOes(vUv + vec2(-q.x,  q.y)) +
                    sampleOes(vUv + vec2( q.x,  q.y))
                );
                gl_FragColor = vec4(col, 1.0);
            }
        """

        private const val VERTEX_SHADER = """
            precision highp float;
            attribute vec2 aPos;
            attribute vec2 aTex;
            varying highp vec2 vScreenUv;
            void main() {
                gl_Position = vec4(aPos, 0.0, 1.0);
                // Top-left origin UV matching Android/Compose coordinates
                vScreenUv = vec2(aTex.x, 1.0 - aTex.y);
            }
        """

        private const val VIDEO_FRAGMENT_SHADER = """
            #extension GL_OES_EGL_image_external : require
            precision mediump float;

            const vec3 LUMA_W = vec3(0.2126, 0.7152, 0.0722);

            uniform samplerExternalOES uTex;
            uniform sampler2D uPrevTex;
            uniform highp mat4 uStMatrix;
            uniform bool uSimpleSt;
            uniform highp vec4 uScaleOffset;
            uniform bool uSingleTap;
            uniform highp vec2 uViewSize;
            uniform highp vec4 uVideoRect; // left, top, width, height in top-left px
            uniform float uCornerRadius;
            uniform highp vec2 uTexSize;
            uniform highp vec2 uPrevTexSize;
            uniform float uTexelsPerPx;
            uniform vec3 uBgColor;
            uniform float uMix;
            uniform float uTrayAlpha;
            uniform float uDarkTheme;
            uniform float uDensity;

            varying highp vec2 vScreenUv;

            highp float sdRoundedBox(highp vec2 p, highp vec2 halfSize, highp float r) {
                highp vec2 q = abs(p) - halfSize + vec2(r);
                return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
            }

            // Center-cover UV mapping so aspect-ratio morphing never stretches either frame.
            highp vec2 coverUv(highp vec2 uv, highp vec2 boxSize, highp vec2 texSize) {
                highp float boxR = boxSize.x / max(boxSize.y, 1.0);
                highp float texR = texSize.x / max(texSize.y, 1.0);
                highp vec2 scale = (boxR > texR) ? vec2(1.0, texR / boxR) : vec2(boxR / texR, 1.0);
                return (uv - vec2(0.5)) * scale + vec2(0.5);
            }

            vec3 sampleVideo(highp vec2 stNorm) {
                highp vec2 halfTexel = 0.5 / uTexSize;
                highp vec2 clamped = clamp(stNorm, halfTexel, vec2(1.0) - halfTexel);
                highp vec2 uv = uSimpleSt ? clamped * uScaleOffset.xy + uScaleOffset.zw
                                         : (uStMatrix * vec4(clamped, 0.0, 1.0)).xy;
                return texture2D(uTex, uv).rgb;
            }

            vec3 sampleCatmullRomLuma(highp vec2 stNorm) {
                highp vec2 p = stNorm * uTexSize;
                highp vec2 t1 = floor(p - 0.5) + 0.5;
                vec2 f = p - t1;
                vec2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
                vec2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
                vec2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
                vec2 w3 = f * f * (-0.5 + 0.5 * f);
                vec2 w12 = w1 + w2;
                highp vec2 t0 = t1 - 1.0;
                highp vec2 t12 = t1 + w2 / w12;
                highp vec2 t3 = t1 + 2.0;

                highp vec2 invSize = 1.0 / uTexSize;
                float yTop = dot(sampleVideo(vec2(t12.x, t0.y) * invSize), LUMA_W);
                float yLeft = dot(sampleVideo(vec2(t0.x, t12.y) * invSize), LUMA_W);
                vec3 base = sampleVideo(t12 * invSize);
                float yMid = dot(base, LUMA_W);
                float yRight = dot(sampleVideo(vec2(t3.x, t12.y) * invSize), LUMA_W);
                float yBot = dot(sampleVideo(vec2(t12.x, t3.y) * invSize), LUMA_W);

                float wt = w12.x * w0.y;
                float wl = w0.x * w12.y;
                float wm = w12.x * w12.y;
                float wr = w3.x * w12.y;
                float wb = w12.x * w3.y;
                float yCr = (yTop * wt + yLeft * wl + yMid * wm + yRight * wr + yBot * wb)
                    / (wt + wl + wm + wr + wb);

                float minY = min(yMid, min(min(yTop, yBot), min(yLeft, yRight)));
                float maxY = max(yMid, max(max(yTop, yBot), max(yLeft, yRight)));
                float dY = clamp(yCr, minY, maxY) - yMid;
                float minC = min(base.r, min(base.g, base.b));
                float maxC = max(base.r, max(base.g, base.b));
                dY = clamp(dY, -minC, 1.0 - maxC);
                return base + vec3(dY);
            }

            vec3 resampleLive(highp vec2 st) {
                if (uSingleTap || abs(uTexelsPerPx - 1.0) <= 0.03) return sampleVideo(st);
                if (uTexelsPerPx < 0.97) return sampleCatmullRomLuma(st);
                if (uTexelsPerPx < 1.5) {
                    // The central bilinear tap anchors chroma. Three symmetric surround taps
                    // estimate local contrast without a fifth sample or out-of-range halos.
                    highp vec2 d = uTexelsPerPx * 0.5 / uTexSize;
                    vec3 center = sampleVideo(st);
                    float yc = dot(center, LUMA_W);
                    float a = dot(sampleVideo(st + vec2(0.0, -d.y)), LUMA_W);
                    float b = dot(sampleVideo(st + vec2(0.866*d.x, 0.5*d.y)), LUMA_W);
                    float c = dot(sampleVideo(st + vec2(-0.866*d.x, 0.5*d.y)), LUMA_W);
                    float y = clamp(yc + 0.35*(yc - (a+b+c)/3.0),
                                    min(yc, min(a,min(b,c))), max(yc, max(a,max(b,c))));
                    float delta = clamp(y-yc, -min(center.r,min(center.g,center.b)),
                                       1.0-max(center.r,max(center.g,center.b)));
                    return center + delta;
                }
                if (uTexelsPerPx <= 4.0) {
                    highp vec2 d = (uTexelsPerPx < 2.75 ? uTexelsPerPx * 0.25 : 1.0) / uTexSize;
                    return 0.25 * (sampleVideo(st + vec2(-d.x,-d.y)) + sampleVideo(st + vec2(d.x,-d.y))
                                 + sampleVideo(st + vec2(-d.x, d.y)) + sampleVideo(st + vec2(d.x, d.y)));
                }
                highp vec2 d = 2.0 / uTexSize;
                vec3 sum = vec3(0.0);
                for (int j = -1; j <= 1; ++j) {
                    for (int i = -1; i <= 1; ++i) sum += sampleVideo(st + vec2(float(i),float(j))*d);
                }
                return sum / 9.0;
            }
        """

        private const val HUB_FRAGMENT_MAIN = """
            void main() {
                highp vec2 px = vScreenUv * uViewSize;
                highp vec2 rectHalf = uVideoRect.zw * 0.5;
                highp vec2 rectCenter = uVideoRect.xy + rectHalf;
                float rad = min(uCornerRadius, min(rectHalf.x, rectHalf.y));
                float d = sdRoundedBox(px - rectCenter, rectHalf, rad);

                vec3 shCol = (uDarkTheme > 0.5) ? vec3(0.0) : vec3(0.07, 0.12, 0.24);
                if (d > 0.75) {
                    if (uTrayAlpha <= 0.005) {
                        gl_FragColor = vec4(0.0);
                        return;
                    }
                    float sd = sdRoundedBox(px - (rectCenter + vec2(0.0, 3.0 * uDensity)), rectHalf, rad);
                    float shStrength = (uDarkTheme > 0.5 ? 0.52 : 0.22) * uTrayAlpha;
                    float shA = clamp(exp(-max(sd, 0.0) / (10.0 * uDensity)) * shStrength, 0.0, 1.0);
                    gl_FragColor = vec4(shCol * shA, shA);
                    return;
                }

                highp vec2 boxUv = (px - uVideoRect.xy) / max(uVideoRect.zw, vec2(1.0));
                vec3 col;
                if (uMix >= 0.998) {
                    highp vec2 liveUv = coverUv(boxUv, uVideoRect.zw, uTexSize);
                    col = resampleLive(vec2(liveUv.x, 1.0 - liveUv.y));
                } else if (uMix <= 0.002) {
                    highp vec2 prevUv = coverUv(boxUv, uVideoRect.zw, uPrevTexSize);
                    col = texture2D(uPrevTex, vec2(prevUv.x, 1.0 - prevUv.y)).rgb;
                } else {
                    highp vec2 liveUv = coverUv(boxUv, uVideoRect.zw, uTexSize);
                    highp vec2 prevUv = coverUv(boxUv, uVideoRect.zw, uPrevTexSize);
                    vec3 colNew = resampleLive(vec2(liveUv.x, 1.0 - liveUv.y));
                    vec3 colOld = texture2D(uPrevTex, vec2(prevUv.x, 1.0 - prevUv.y)).rgb;
                    col = mix(colOld, colNew, uMix);
                }

                // Crisp 0.75dp inner glass rim while floating inside Liquid Glass tray
                if (uTrayAlpha > 0.005) {
                    float rimPx = max(0.75 * uDensity, 1.0);
                    float rimMask = smoothstep(-rimPx - 0.5, -rimPx + 0.5, d) * (1.0 - smoothstep(-0.5, 0.5, d));
                    vec3 rimCol = (uDarkTheme > 0.5) ? vec3(1.0) : vec3(0.06, 0.09, 0.16);
                    float rimA = (uDarkTheme > 0.5 ? 0.18 : 0.13) * uTrayAlpha * rimMask;
                    col = mix(col, rimCol, rimA);
                }

                float mask = 1.0 - smoothstep(-0.75, 0.75, d);
                float shA = 0.0;
                if (uTrayAlpha > 0.005 && mask < 0.999) {
                    float sd = sdRoundedBox(px - (rectCenter + vec2(0.0, 3.0 * uDensity)), rectHalf, rad);
                    float shStrength = (uDarkTheme > 0.5 ? 0.52 : 0.22) * uTrayAlpha;
                    shA = clamp(exp(-max(sd, 0.0) / (10.0 * uDensity)) * shStrength, 0.0, 1.0);
                }
                float outA = mask + shA * (1.0 - mask);
                vec3 outPremul = col * mask + shCol * shA * (1.0 - mask);
                gl_FragColor = vec4(outPremul, outA);

            }
        """

        private const val FULLSCREEN_FRAGMENT_MAIN = """
            void main() {
                highp vec2 px = vScreenUv * uViewSize;
                if (uCornerRadius > 0.5) {
                    highp vec2 halfView = uViewSize * 0.5;
                    float d = sdRoundedBox(px - halfView, halfView, uCornerRadius);
                    if (d > 0.75) {
                        gl_FragColor = vec4(uBgColor, 1.0);
                        return;
                    }
                }

                highp vec2 vidUv = (px - uVideoRect.xy) / uVideoRect.zw;
                if (vidUv.x < 0.0 || vidUv.x > 1.0 || vidUv.y < 0.0 || vidUv.y > 1.0) {
                    vec3 barCol = (uCornerRadius > 0.5) ? uBgColor : vec3(0.0);
                    gl_FragColor = vec4(barCol, 1.0);
                    return;
                }

                vec3 col = resampleLive(vec2(vidUv.x, 1.0 - vidUv.y));

                if (uCornerRadius > 0.5) {
                    highp vec2 halfView = uViewSize * 0.5;
                    float d = sdRoundedBox(px - halfView, halfView, uCornerRadius);
                    float mask = 1.0 - smoothstep(-0.75, 0.75, d);
                    col = mix(uBgColor, col, mask);
                }

                gl_FragColor = vec4(col, 1.0);
            }
        """

        private fun buildProgram(vsSrc: String, fsSrc: String): Int {
            val vs = compileShader(GLES20.GL_VERTEX_SHADER, vsSrc)
            if (vs == 0) return 0
            val fs = compileShader(GLES20.GL_FRAGMENT_SHADER, fsSrc)
            if (fs == 0) {
                GLES20.glDeleteShader(vs)
                return 0
            }
            val prog = GLES20.glCreateProgram()
            GLES20.glAttachShader(prog, vs)
            GLES20.glAttachShader(prog, fs)
            GLES20.glLinkProgram(prog)
            val status = IntArray(1)
            GLES20.glGetProgramiv(prog, GLES20.GL_LINK_STATUS, status, 0)
            GLES20.glDeleteShader(vs)
            GLES20.glDeleteShader(fs)
            if (status[0] == 0) {
                Log.e(TAG, "Shader link failed: ${GLES20.glGetProgramInfoLog(prog)}")
                GLES20.glDeleteProgram(prog)
                return 0
            }
            return prog
        }

        private fun compileShader(type: Int, src: String): Int {
            val shader = GLES20.glCreateShader(type)
            // Trim leading newline/indent so #extension sits strictly at line 1 col 0 on strict
            // mobile GLSL ES 1.00 compilers (e.g. Huawei Maleoon / Mali).
            GLES20.glShaderSource(shader, src.trimIndent().trimStart())
            GLES20.glCompileShader(shader)
            val status = IntArray(1)
            GLES20.glGetShaderiv(shader, GLES20.GL_COMPILE_STATUS, status, 0)
            if (status[0] == 0) {
                Log.e(TAG, "Shader compile failed: ${GLES20.glGetShaderInfoLog(shader)}")
                GLES20.glDeleteShader(shader)
                return 0
            }
            return shader
        }
    }
}

/**
 * Hardware zero-copy MediaCodec -> SurfaceTexture (OES) -> EGL/GLES 2.0 -> SurfaceView renderer
 * for low-latency Fullscreen streaming.
 */
class GlVideoSurfaceView(
    context: Context,
    onDecoderSurfaceReady: (Surface) -> Unit,
    onDecoderSurfaceDestroyed: (Surface) -> Unit,
) : SurfaceView(context), SurfaceHolder.Callback {

    private val renderer = GlVideoRenderer(
        context = context.applicationContext,
        transparentMode = false,
        onDecoderSurfaceReady = onDecoderSurfaceReady,
        onDecoderSurfaceDestroyed = onDecoderSurfaceDestroyed,
    )

    private var focusAllowed = true
    private var covered = false
    private var visibleInWindow = true

    init {
        holder.setFormat(PixelFormat.OPAQUE)
        holder.addCallback(this)
    }

    internal val presentedPixels: PresentedPixels? get() = renderer.presentedPixels

    fun updateRenderParams(
        streamW: Int,
        streamH: Int,
        zoom: Float,
        px: Float,
        py: Float,
        cornerRadius: Float,
        outsideR: Float = 0f,
        outsideG: Float = 0f,
        outsideB: Float = 0f,
        sampleColor: Boolean = false,
        dominantColorCallback: ((Float, Float, Float) -> Unit)? = null,
        originalPixels: Boolean = false,
    ) {
        renderer.updateRenderParams(
            streamW = streamW,
            streamH = streamH,
            zoom = zoom,
            originalPixels = originalPixels,
            px = px,
            py = py,
            cornerRadius = cornerRadius,
            outsideR = outsideR,
            outsideG = outsideG,
            outsideB = outsideB,
            sampleColor = sampleColor,
            dominantColorCallback = dominantColorCallback,
        )
    }

    private var requestedRate = Float.NaN

    fun setWindowFocused(focused: Boolean) {
        focusAllowed = focused
        renderer.setWindowFocused(focusAllowed && hasWindowFocus())
        applyFrameRate()
    }

    fun setOccluded(occluded: Boolean) {
        covered = occluded
        renderer.setOccluded(covered || !visibleInWindow)
        applyFrameRate()
    }

    private fun applyFrameRate() {
        if (Build.VERSION.SDK_INT < 30) return
        val rate = when {
            !renderer.videoFocused || renderer.videoOccluded -> 0f
            else -> display?.let { d ->
                val cur = d.mode
                d.supportedModes
                    .filter { it.physicalWidth == cur.physicalWidth && it.physicalHeight == cur.physicalHeight }
                    .maxOfOrNull { it.refreshRate }
                    ?: d.refreshRate
            } ?: 0f
        }
        if (rate == requestedRate || !holder.surface.isValid) return
        if (Build.VERSION.SDK_INT >= 31) holder.surface.setFrameRate(rate,
            Surface.FRAME_RATE_COMPATIBILITY_DEFAULT, Surface.CHANGE_FRAME_RATE_ONLY_IF_SEAMLESS)
        else holder.surface.setFrameRate(rate, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)
        requestedRate = rate
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        renderer.setWindowFocused(focusAllowed && hasWindowFocus())
        applyFrameRate()
    }

    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        super.onWindowFocusChanged(hasWindowFocus)
        setWindowFocused(focusAllowed)
    }

    override fun onVisibilityAggregated(isVisible: Boolean) {
        super.onVisibilityAggregated(isVisible)
        visibleInWindow = isVisible
        setOccluded(covered)
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        renderer.setWindowFocused(focusAllowed && hasWindowFocus())
        requestedRate = Float.NaN
        applyFrameRate()
        renderer.start(holder.surface, width, height, display?.refreshRate ?: 60f)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        renderer.onViewportChanged(width, height)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        renderer.stop()
    }

    fun release() {
        renderer.stop()
    }
}

/**
 * Compose-synchronized transparent RGBA [TextureView] renderer for the Hub live preview stage.
 * Keeps its buffer fixed to the outer TV frame so monitor switches never trigger SurfaceFlinger
 * resize wobble or EGL buffer reallocations, while letting Compose's Liquid Glass backdrop blur,
 * prism refraction, and ambient glow shine cleanly around the smoothly morphing video card.
 */
class GlVideoTextureView(
    context: Context,
    onDecoderSurfaceReady: (Surface) -> Unit,
    onDecoderSurfaceDestroyed: (Surface) -> Unit,
) : TextureView(context), TextureView.SurfaceTextureListener {

    private val renderer = GlVideoRenderer(
        context = context.applicationContext,
        transparentMode = true,
        onDecoderSurfaceReady = onDecoderSurfaceReady,
        onDecoderSurfaceDestroyed = onDecoderSurfaceDestroyed,
    )
    private var windowSurface: Surface? = null

    private var focusAllowed = true
    private var covered = false
    private var visibleInWindow = true

    init {
        isOpaque = false
        surfaceTextureListener = this
    }

    fun updateRenderParams(
        streamW: Int,
        streamH: Int,
        outerRadiusDp: Float,
        screenDensity: Float,
        isDarkTheme: Boolean,
        switchToken: Int,
        sampleColor: Boolean,
        dominantColorCallback: ((Float, Float, Float) -> Unit)?,
    ) {
        renderer.updateRenderParams(
            streamW = streamW,
            streamH = streamH,
            zoom = 1f,
            px = 0f,
            py = 0f,
            cornerRadius = outerRadiusDp * screenDensity,
            sampleColor = sampleColor,
            dominantColorCallback = dominantColorCallback,
            stageMode = true,
            outerRadiusDp = outerRadiusDp,
            screenDensity = screenDensity,
            isDarkTheme = isDarkTheme,
            switchToken = switchToken,
        )
    }

    fun setWindowFocused(focused: Boolean) {
        focusAllowed = focused
        renderer.setWindowFocused(focusAllowed && hasWindowFocus())
    }

    fun setOccluded(occluded: Boolean) {
        covered = occluded
        renderer.setOccluded(covered || !visibleInWindow)
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        renderer.setWindowFocused(focusAllowed && hasWindowFocus())
    }

    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        super.onWindowFocusChanged(hasWindowFocus)
        setWindowFocused(focusAllowed)
    }

    override fun onVisibilityAggregated(isVisible: Boolean) {
        super.onVisibilityAggregated(isVisible)
        visibleInWindow = isVisible
        setOccluded(covered)
    }

    override fun onSurfaceTextureAvailable(surface: SurfaceTexture, width: Int, height: Int) {
        stopAndReleaseSurface()
        renderer.setWindowFocused(focusAllowed && hasWindowFocus())
        val s = Surface(surface)
        windowSurface = s
        renderer.start(s, width, height, display?.refreshRate ?: 60f)
    }

    override fun onSurfaceTextureSizeChanged(surface: SurfaceTexture, width: Int, height: Int) {
        renderer.onViewportChanged(width, height)
    }

    override fun onSurfaceTextureDestroyed(surface: SurfaceTexture): Boolean {
        stopAndReleaseSurface()
        return true
    }

    override fun onSurfaceTextureUpdated(surface: SurfaceTexture) = Unit

    fun release() {
        stopAndReleaseSurface()
    }

    private fun stopAndReleaseSurface() {
        renderer.stop()
        windowSurface?.release()
        windowSurface = null
    }
}


/** Rendering and hit testing must round to the *same* physical pixel at 1:1. */
internal fun videoFrameOrigin(viewSize: Float, frameSize: Float, pan: Float, exact: Boolean): Float {
    val origin = (viewSize - frameSize) * 0.5f + pan
    return if (exact) kotlin.math.floor(origin + 0.5f) else origin
}

internal data class PresentedPixels(
    val vw: Int, val vh: Int, val sw: Int, val sh: Int, val left: Float, val top: Float,
) {
    fun matches(viewW: Int, viewH: Int, streamW: Int, streamH: Int): Boolean =
        vw == viewW && vh == viewH && sw == streamW && sh == streamH

    fun toStream(x: Float, y: Float, clamp: Boolean): Pair<Float, Float>? {
        if (!clamp && (x !in left..(left + sw) || y !in top..(top + sh))) return null
        return ((x - left) / sw).coerceIn(0f, 1f) to ((y - top) / sh).coerceIn(0f, 1f)
    }
}
