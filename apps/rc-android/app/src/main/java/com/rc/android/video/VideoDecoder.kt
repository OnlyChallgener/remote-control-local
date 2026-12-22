package com.rc.android.video

import android.graphics.SurfaceTexture
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Process
import android.os.SystemClock
import android.util.Log
import android.view.Surface
import java.nio.ByteBuffer
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * Lock-light ring buffer mapping decoded frame timestamps (nanoseconds = MediaCodec ptsUs * 1000)
 * to exact (width, height) pixel dimensions. Allows GlVideoSurfaceView.RenderThread to read
 * `SurfaceTexture.timestamp` right after `updateTexImage()` and draw every GPU frame with its
 * exact aspect ratio atomically — zero Compose recomposition race on monitor switches.
 */
object DecodedFrameSizeLedger {
    private const val CAPACITY = 64
    private val lock = Any()
    private val timestamps = LongArray(CAPACITY)
    private val widths = IntArray(CAPACITY)
    private val heights = IntArray(CAPACITY)
    private val streamGens = IntArray(CAPACITY)
    private var cursor = 0

    fun record(ptsNs: Long, width: Int, height: Int, streamGen: Int = 0) {
        if (ptsNs <= 0L || width <= 0 || height <= 0) return
        synchronized(lock) {
            for (i in 0 until CAPACITY) {
                if (timestamps[i] == ptsNs) {
                    widths[i] = width
                    heights[i] = height
                    streamGens[i] = streamGen
                    return
                }
            }
            timestamps[cursor] = ptsNs
            widths[cursor] = width
            heights[cursor] = height
            streamGens[cursor] = streamGen
            cursor = (cursor + 1) % CAPACITY
        }
    }

    /** Returns packed `(width.toLong() shl 32) or (height.toLong() and 0xffffffffL)`, or 0L if absent. */
    fun lookupPacked(ptsNs: Long): Long {
        if (ptsNs <= 0L) return 0L
        synchronized(lock) {
            var idx = (cursor - 1 + CAPACITY) % CAPACITY
            repeat(CAPACITY) {
                if (timestamps[idx] == ptsNs) {
                    return (widths[idx].toLong() shl 32) or (heights[idx].toLong() and 0xffffffffL)
                }
                idx = if (idx == 0) CAPACITY - 1 else idx - 1
            }
        }
        return 0L
    }

    /** Returns the stream generation stamped on the frame, or 0 if absent. */
    fun lookupGen(ptsNs: Long): Int {
        if (ptsNs <= 0L) return 0
        synchronized(lock) {
            var idx = (cursor - 1 + CAPACITY) % CAPACITY
            repeat(CAPACITY) {
                if (timestamps[idx] == ptsNs) {
                    return streamGens[idx]
                }
                idx = if (idx == 0) CAPACITY - 1 else idx - 1
            }
        }
        return 0
    }

    fun clear() {
        synchronized(lock) {
            timestamps.fill(0L)
            widths.fill(0)
            heights.fill(0)
            streamGens.fill(0)
            cursor = 0
        }
    }
}

/**
 * Low-latency hardware MediaCodec decoder supporting H.264 and HEVC Annex B frames.
 * Renders directly to a SurfaceView with zero CPU pixel copy, seamless Surface switching
 * via `setOutputSurface`, and Android adaptive playback so monitor/quality resolution
 * changes avoid tearing down the hardware decoder.
 */
class VideoDecoder(
    private val sessionGen: AtomicLong,
    private val onRequestKeyframe: () -> Unit,
    private val onOutputSizeChanged: (Long, Int, Int) -> Unit,
    private val onDecodeError: (Long, String) -> Unit,
    private val onHevcInitFailed: (Long) -> Unit = {},
    private val onKeyOutput: (Long, Long) -> Unit = { _, _ -> },
) {
    private val executor = Executors.newSingleThreadScheduledExecutor { r ->
        Thread(r, "rc-video-decoder")
    }
    private val freeFrames = ArrayDeque<ByteArray>(3)
    private fun takeFrame(size: Int): ByteArray {
        if (size > MAX_POOLED_BYTES) return ByteArray(size)
        val slot = freeFrames.removeFirstOrNull()
        return if (slot != null && slot.size >= size) slot else ByteArray(size)
    }

    private fun recycleFrame(frame: ByteArray) {
        if (frame.size <= MAX_POOLED_BYTES && freeFrames.size < 3) freeFrames.addLast(frame)
    }

    private val inputQueueLock = Any()
    private var queuedFrames = 0
    private var queueTail: InputFrame? = null

    private val outputLock = ReentrantLock()
    private val outputCond = outputLock.newCondition()
    private var outputCodec: MediaCodec? = null
    private var outputInCall: Boolean = false
    private var outputDestroyed: Boolean = false
    private var inFlightFrames: Int = 0
    private var lastInputAtMs: Long = 0L
    private val outBufferInfo = MediaCodec.BufferInfo()
    private val outputThread = Thread({ runOutputLoop() }, "rc-video-out").apply {
        isDaemon = true
    }

    private var codec: MediaCodec? = null
    @Volatile private var activeSurface: Surface? = null
    private var placeholderTexture: SurfaceTexture? = null
    private var placeholder: Surface? = null
    private var warmExpiry: ScheduledFuture<*>? = null
    private var inputVideoPriority = false
    private var outputVideoPriority = false
    private var activeLayer: Int = -1
    private val layerSurfaces = HashMap<Int, Surface>(2)
    private var configuredCodec: Int = -1 // 0 = H.264, 1 = HEVC
    @Volatile private var configuredWidth: Int = 0
    @Volatile private var configuredHeight: Int = 0
    private var adaptiveEnabled: Boolean = false
    private var maxConfiguredWidth: Int = 0
    private var maxConfiguredHeight: Int = 0
    private var waitingForKeyframe: Boolean = true
    // Reset only after the previous codec's last output pass has finished.
    private var decoderToken = 0L
    private var hevcFallbackRequested = false
    private var awaitingH264 = false
    private var outputFormatWidth: Int = 0
    private var outputFormatHeight: Int = 0
    private var lastReportedWidth: Int = 0
    private var lastReportedHeight: Int = 0
    private var ptsUs: Long = 0L
    private var previousHostUs = 0L
    private var previousArrivalUs = 0L
    private var minInputSizeBytes: Int = 1_572_864
    private var lastErrorReportedMs: Long = 0L
    private var minDecoderTier: Int = 0 // 0=full HW, 1=bare HW, 2=fallback/SW
    private var activeDecoderTier: Int = 0
    @Volatile private var inputStartedMs: Long = 0L
    private val inputsWithoutOutput = AtomicInteger(0)

    // Recovery timer lives strictly on `executor`; `recoveryPtsUs` and `recoveryGen`
    // let `rc-video-out` cancel the exact matching generation once the recovery IDR renders.
    private var retry: ScheduledFuture<*>? = null
    private val recoveryPtsUs = AtomicLong(Long.MAX_VALUE)
    private val keyOutputs = KeyOutputLedger()
    private val localRequestsLeft = AtomicInteger(3)
    private val recoveryGen = AtomicLong(0L)
    private var clearedRecoveryGen: Long = 0L

    private var activeStreamGen: Int = 1
    private var pendingStreamSwitch: Boolean = false
    private var lastKeySubmittedMs: Long = 0L
    private var lastKeyCodec: Int = -1
    private var lastKeyW: Int = 0
    private var lastKeyH: Int = 0
    private var lastKeyData: ByteArray? = null
    private var lastKeyframeRequestMs: Long = 0L

    init {
        outputThread.start()
    }

    private fun requestKeyframe() {
        if (decoderToken == sessionGen.get()) {
            lastKeyframeRequestMs = SystemClock.uptimeMillis()
            onRequestKeyframe()
        }
    }

    private fun waitForKeyframe() {
        // Stream-info, a surface rebind or a queue gap can also start the retry timer.
        if (awaitingH264) return
        // The recovery key frame went in but its chain broke before it showed: it is used
        // up, so ask for a new one now instead of on the next retry tick.
        if (recoveryPtsUs.getAndSet(Long.MAX_VALUE) != Long.MAX_VALUE) {
            stopRecovery()
        }
        waitingForKeyframe = true
        if (retry == null) {
            recoveryGen.incrementAndGet()
        }
        if (retry != null || activeSurface?.isValid != true || executor.isShutdown) return
        val remainingMs = if (lastKeyframeRequestMs == 0L) 0L
        else (MIN_KEYFRAME_REQUEST_INTERVAL_MS - (SystemClock.uptimeMillis() - lastKeyframeRequestMs)).coerceAtLeast(0L)
        if (localRequestsLeft.get() <= 0) return
        if (remainingMs == 0L) {
            localRequestsLeft.decrementAndGet()
            requestKeyframe()
        }
        val initialDelayMs = if (remainingMs == 0L) RECOVERY_RETRY_MS else remainingMs
        retry = executor.scheduleWithFixedDelay({
            if (activeSurface?.isValid != true) {
                stopRecovery()
            } else if (localRequestsLeft.get() <= 0) {
                stopRecovery()
            } else if (retry != null) {
                localRequestsLeft.decrementAndGet()
                requestKeyframe()
            }
        }, initialDelayMs, RECOVERY_RETRY_MS, TimeUnit.MILLISECONDS)
    }

    private fun stopRecovery() {
        retry?.cancel(false)
        retry = null
        recoveryPtsUs.set(Long.MAX_VALUE)
    }

    /** Marks that a monitor switch was requested so the next keyframe gets a new stream generation. */
    fun markStreamSwitch(token: Long) {
        runCatching {
            executor.execute {
                if (token != sessionGen.get()) return@execute
                pendingStreamSwitch = true
                lastKeyData = null
                lastKeyframeRequestMs = 0L
            }
        }
    }

    fun onStreamInfo(token: Long) {
        runCatching {
            executor.execute {
                if (token != sessionGen.get()) return@execute
                // If the host's new-monitor keyframe beat Msg::Info over QUIC datagrams within
                // the last 120ms, advance immediately so the very next frame triggers the crossfade.
                val now = SystemClock.uptimeMillis()
                if (!pendingStreamSwitch && lastKeySubmittedMs > 0L && now - lastKeySubmittedMs <= 120L) {
                    activeStreamGen += 1
                    lastKeySubmittedMs = 0L
                } else {
                    pendingStreamSwitch = true
                }
                if (waitingForKeyframe) waitForKeyframe()
            }
        }
    }

    private fun prepareFrameQueuedLocked(key: Boolean, framePtsUs: Long) {
        if (key && waitingForKeyframe && retry != null) {
            recoveryPtsUs.set(framePtsUs)
        }
        waitingForKeyframe = false
    }

    private fun finishFrameQueuedLocked() {
        if (inputsWithoutOutput.getAndIncrement() == 0) {
            inputStartedMs = SystemClock.uptimeMillis()
        }
        notifyFrameQueuedLocked()
    }

    private fun advancePts(hostUs: Long) {
        val arrivalUs = SystemClock.elapsedRealtimeNanos() / 1000L
        val delta = when {
            hostUs > 0L && previousHostUs > 0L && hostUs > previousHostUs -> hostUs - previousHostUs
            previousArrivalUs > 0L -> arrivalUs - previousArrivalUs
            else -> 16_666L
        }
        previousHostUs = hostUs
        previousArrivalUs = arrivalUs
        ptsUs += delta.coerceIn(1L, 250_000L)
    }

    private fun bindSurfaceLocked(surface: Surface) {
        if (!surface.isValid) return
        if (activeSurface === surface) return
        val wasParked = warmExpiry != null
        warmExpiry?.cancel(false)
        warmExpiry = null
        keyOutputs.clear()
        localRequestsLeft.set(3)
        activeSurface = surface
        val c = codec
        if (c != null) {
            try {
                pauseOutputLocked()
                c.setOutputSurface(surface)
                resumeOutputLocked(c)
                if (wasParked) {
                    val cachedKey = lastKeyData
                    if (cachedKey != null && lastKeyCodec >= 0 && lastKeyW > 0 && lastKeyH > 0) {
                        val sizeChanged = configuredWidth != lastKeyW || configuredHeight != lastKeyH
                        val canAdapt = configuredCodec == lastKeyCodec &&
                            (!sizeChanged || (adaptiveEnabled && lastKeyW <= maxConfiguredWidth && lastKeyH <= maxConfiguredHeight))
                        val primed = if (canAdapt) {
                            if (sizeChanged) {
                                configuredWidth = lastKeyW
                                configuredHeight = lastKeyH
                            }
                            queueCachedKeyframeLocked(c, lastKeyW, lastKeyH, cachedKey)
                        } else {
                            false
                        }
                        if (!primed) {
                            primeSurfaceWithCachedKeyLocked(surface, lastKeyCodec, lastKeyW, lastKeyH, cachedKey)
                        }
                        waitForKeyframe()
                        return
                    }
                }
                // Keep decoding P-frames seamlessly onto the new Surface without stalling for 1.5s;
                // only nudge the host for a fresh frame in case the remote desktop is static.
                if (waitingForKeyframe) {
                    waitForKeyframe()
                } else {
                    requestKeyframe()
                }
                return
            } catch (e: Throwable) {
                Log.w(TAG, "setOutputSurface failed, will recreate decoder: ${e.message}")
                releaseCodecLocked()
            }
        }
        // Codec was torn down (e.g. during Hub rotation): immediately prime the new Surface
        // with the most recent cached keyframe so the preview never flashes black while waiting
        // for the host's next live IDR.
        val cachedKey = lastKeyData
        if (cachedKey != null && lastKeyCodec >= 0 && lastKeyW > 0 && lastKeyH > 0) {
            primeSurfaceWithCachedKeyLocked(surface, lastKeyCodec, lastKeyW, lastKeyH, cachedKey)
        }
        waitForKeyframe()
    }

    private fun primeSurfaceWithCachedKeyLocked(
        surface: Surface,
        codecType: Int,
        width: Int,
        height: Int,
        data: ByteArray,
    ) {
        if (!createCodecLocked(codecType, width, height, surface, maxOf(minInputSizeBytes, data.size))) {
            return
        }
        val c = codec ?: return
        queueCachedKeyframeLocked(c, width, height, data)
    }

    private fun queueCachedKeyframeLocked(
        c: MediaCodec,
        width: Int,
        height: Int,
        data: ByteArray,
    ): Boolean {
        return try {
            val inIdx = c.dequeueInputBuffer(8_000L)
            if (inIdx < 0) return false
            val inBuf = c.getInputBuffer(inIdx)
            if (inBuf == null || inBuf.capacity() < data.size) {
                c.queueInputBuffer(inIdx, 0, 0, 0L, 0)
                return false
            }
            inBuf.clear()
            inBuf.put(data)
            advancePts(0L)
            DecodedFrameSizeLedger.record(ptsUs * 1000L, width, height, activeStreamGen)
            c.queueInputBuffer(inIdx, 0, data.size, ptsUs, MediaCodec.BUFFER_FLAG_KEY_FRAME)
            finishFrameQueuedLocked()
            true
        } catch (e: Throwable) {
            Log.w(TAG, "Cached keyframe prime failed: ${e.message}")
            releaseCodecLocked()
            false
        }
    }

    fun setActiveLayer(layerId: Int) {
        executor.execute {
            activeLayer = layerId
            val target = layerSurfaces[layerId]
            if (target != null && target.isValid) {
                bindSurfaceLocked(target)
            }
        }
    }

    fun attachSurface(layerId: Int, surface: Surface) {
        executor.execute {
            if (!surface.isValid) return@execute
            layerSurfaces[layerId] = surface
            if (activeLayer == -1 || activeLayer == layerId) {
                bindSurfaceLocked(surface)
            }
        }
    }

    fun detachSurface(layerId: Int, surface: Surface) {
        // Waits (bounded) for the release: the caller destroys the Surface right after.
        runCatching {
            executor.submit(Runnable {
                if (layerSurfaces[layerId] === surface) {
                    layerSurfaces.remove(layerId)
                }
                if (activeSurface === surface) {
                    val fallback = layerSurfaces[activeLayer]?.takeIf { it !== surface && it.isValid }
                    if (fallback != null) {
                        bindSurfaceLocked(fallback)
                    } else {
                        keyOutputs.clear()
                        activeSurface = null
                        stopRecovery()
                        parkCodecLocked()
                    }
                }
            }).get(150L, TimeUnit.MILLISECONDS)
        }
    }

    // The codec stays configured, but neither its input nor its output feeds a consumerless queue.
    private fun parkCodecLocked() {
        val c = codec ?: return
        pauseOutputLocked()
        var freshTexture: SurfaceTexture? = null
        try {
            val target = placeholder ?: SurfaceTexture(false).let { texture ->
                freshTexture = texture
                texture.setDefaultBufferSize(1, 1)
                val surface = Surface(texture)
                placeholderTexture = texture
                freshTexture = null
                placeholder = surface
                surface
            }
            c.setOutputSurface(target)
            warmExpiry = executor.schedule({ releaseCodecLocked() }, 500L, TimeUnit.MILLISECONDS)
        } catch (error: RuntimeException) {
            freshTexture?.release()
            Log.w(TAG, "Cannot park decoder; releasing it", error)
            releaseCodecLocked()
        }
    }

    fun resetSession(token: Long) {
        executor.execute {
            stopRecovery()
            releaseCodecLocked()
            DecodedFrameSizeLedger.clear()
            decoderToken = token
            localRequestsLeft.set(3)
            hevcFallbackRequested = false
            awaitingH264 = false
            outputFormatWidth = 0
            outputFormatHeight = 0
            lastReportedWidth = 0
            lastReportedHeight = 0
            waitingForKeyframe = true
            ptsUs = 0L
            previousHostUs = 0L
            previousArrivalUs = 0L
            minInputSizeBytes = 1_572_864
            minDecoderTier = 0
            activeDecoderTier = 0
            inputStartedMs = 0L
            inputsWithoutOutput.set(0)
            activeStreamGen = 1
            pendingStreamSwitch = false
            lastKeySubmittedMs = 0L
            lastKeyframeRequestMs = 0L
            lastKeyCodec = -1
            lastKeyW = 0
            lastKeyH = 0
            lastKeyData = null
        }
    }

    fun submitFrame(token: Long, codecType: Int, key: Boolean, width: Int, height: Int, data: ByteBuffer, hostUs: Long, ticket: Long = 0L) {
        val size = data.remaining()
        synchronized(inputQueueLock) {
            if (token != sessionGen.get() || executor.isShutdown) return
            if (!key && queuedFrames >= MAX_QUEUED_FRAMES) {
                // Recover at the exact gap, after the previous admission and before the next.
                // Repeated drops need neither a payload copy nor another executor task.
                checkNotNull(queueTail).recoverAfter = token
                return
            }
            val bytes = takeFrame(size).also { data.get(it, 0, size) }
            val frame = InputFrame(token, codecType, key, width, height, bytes, size, hostUs, ticket)
            try {
                executor.execute(frame)
                queuedFrames++
                queueTail = frame
            } catch (e: RejectedExecutionException) {
                recycleFrame(bytes)
                if (!executor.isShutdown) throw e
            }
        }
    }

    private inner class InputFrame(
        val token: Long, val codecType: Int, val key: Boolean, val width: Int, val height: Int,
        val data: ByteArray, val size: Int, val hostUs: Long, val ticket: Long,
    ) : Runnable {
        var recoverAfter = Long.MIN_VALUE

        override fun run() {
            try {
                if (token == sessionGen.get() && token == decoderToken) submitFrameLocked(codecType, key, width, height, data, size, hostUs, ticket)
            } finally {
                val recovery = synchronized(inputQueueLock) {
                    recycleFrame(data)
                    queuedFrames--
                    if (queueTail === this) queueTail = null
                    recoverAfter
                }
                if (recovery == sessionGen.get()) waitForKeyframe()
            }
        }
    }

    private fun submitFrameLocked(codecType: Int, key: Boolean, width: Int, height: Int, data: ByteArray, size: Int, hostUs: Long, ticket: Long) {
        if (ticket != 0L) stopRecovery() // Exact reader now owns the bounded no-output deadline.
        fun recoverGap() {
            if (ticket == 0L) waitForKeyframe() else waitingForKeyframe = true
        }
        if (size == 0) return
        if (codecType == 1 && hevcFallbackRequested) return
        if (codecType == 0) awaitingH264 = false
        if (key && size > 0) {
            lastKeyCodec = codecType
            lastKeyW = width
            lastKeyH = height
            // Surface recreation can replay this key long after the input slot is reused.
            lastKeyData = if (data.size <= MAX_POOLED_BYTES) data.copyOf(size) else data
        }
        val surface = activeSurface
        if (surface == null || !surface.isValid) {
            if (codec != null) waitingForKeyframe = true
            return
        }
        inputVideoPriority = applyVideoPriority(surface, inputVideoPriority)

        val sizeChanged = configuredWidth != width || configuredHeight != height
        val canAdaptInPlace = codec != null &&
            configuredCodec == codecType &&
            adaptiveEnabled &&
            width <= maxConfiguredWidth &&
            height <= maxConfiguredHeight
        val needReconfig = codec == null ||
            configuredCodec != codecType ||
            (sizeChanged && !canAdaptInPlace)

        if (needReconfig) {
            if (!key) {
                recoverGap()
                return
            }
            if (!createCodecLocked(codecType, width, height, surface)) {
                recoverGap()
                return
            }
        } else if (sizeChanged && key) {
            configuredWidth = width
            configuredHeight = height
        } else if (sizeChanged && !key) {
            recoverGap()
            return
        }

        if (waitingForKeyframe && !key) {
            recoverGap()
            return
        }

        val c = codec ?: return
        try {
            val inIdx = c.dequeueInputBuffer(8_000L)
            if (inIdx < 0) {
                // Input buffers saturated: dropping a P-frame breaks reference chain,
                // so enter periodic keyframe recovery instead of corrupting up to a 60 s GOP.
                recoverGap()
                return
            }
            val inBuf = checkNotNull(c.getInputBuffer(inIdx))
            inBuf.clear()
            if (inBuf.capacity() < size) {
                Log.w(TAG, "Input buffer (${inBuf.capacity()}) smaller than frame ($size); recreating decoder")
                c.queueInputBuffer(inIdx, 0, 0, 0L, 0)
                minInputSizeBytes = maxOf(minInputSizeBytes, size * 2)
                if (key && createCodecLocked(codecType, width, height, surface, minInputSizeBytes)) {
                    val c2 = codec ?: return
                    val inIdx2 = c2.dequeueInputBuffer(8_000L)
                    if (inIdx2 >= 0) {
                        val inBuf2 = c2.getInputBuffer(inIdx2)
                        if (inBuf2 != null && inBuf2.capacity() >= size) {
                            inBuf2.clear()
                            inBuf2.put(data, 0, size)
                            advancePts(hostUs)
                            if (pendingStreamSwitch) {
                                activeStreamGen += 1
                                pendingStreamSwitch = false
                            }
                            lastKeySubmittedMs = SystemClock.uptimeMillis()
                            DecodedFrameSizeLedger.record(ptsUs * 1000L, width, height, activeStreamGen)
                            prepareFrameQueuedLocked(true, ptsUs)
                            keyOutputs.record(ptsUs, ticket)
                            c2.queueInputBuffer(inIdx2, 0, size, ptsUs, MediaCodec.BUFFER_FLAG_KEY_FRAME)
                            finishFrameQueuedLocked()
                            return
                        }
                        c2.queueInputBuffer(inIdx2, 0, 0, 0L, 0)
                    }
                }
                recoverGap()
                return
            }
            inBuf.put(data, 0, size)
            advancePts(hostUs)
            if (key) {
                if (pendingStreamSwitch) {
                    activeStreamGen += 1
                    pendingStreamSwitch = false
                }
                lastKeySubmittedMs = SystemClock.uptimeMillis()
            }
            DecodedFrameSizeLedger.record(ptsUs * 1000L, width, height, activeStreamGen)
            val flags = if (key) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
            prepareFrameQueuedLocked(key, ptsUs)
            if (ticket != 0L) keyOutputs.record(ptsUs, ticket)
            c.queueInputBuffer(inIdx, 0, size, ptsUs, flags)
            finishFrameQueuedLocked()

            // Count only inputs since the last output so a decoder that stalls after
            // a resolution change gets the same fallback as one that stalls at startup.
            val stalledInputs = inputsWithoutOutput.get()
            if (activeDecoderTier < 2 &&
                stalledInputs >= 15 &&
                SystemClock.uptimeMillis() - inputStartedMs >= 1_500L
            ) {
                minDecoderTier = activeDecoderTier + 1
                Log.w(TAG, "No output after $stalledInputs frames on tier $activeDecoderTier; escalating to tier $minDecoderTier")
                releaseCodecLocked()
                recoverGap()
            }
        } catch (e: Throwable) {
            Log.w(TAG, "Decode error, resetting codec: ${e.message}")
            releaseCodecLocked()
            recoverGap()
        }
    }

    private fun createCodecLocked(
        codecType: Int,
        width: Int,
        height: Int,
        surface: Surface,
        requiredInputBytes: Int = minInputSizeBytes,
    ): Boolean {
        releaseCodecLocked()
        val mime = if (codecType == 1) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
        val w = width.coerceAtLeast(64)
        val h = height.coerceAtLeast(64)
        val targetInputBytes = maxOf(requiredInputBytes, (w * h) / 2, 1_572_864)
        var lastError: String? = null

        // Tier 1: Default hardware decoder with feature-checked low-latency + size-checked adaptive playback
        if (minDecoderTier <= 0) {
            try {
                val mc = MediaCodec.createDecoderByType(mime)
                val caps = runCatching { mc.codecInfo.getCapabilitiesForType(mime) }.getOrNull()
                val format = MediaFormat.createVideoFormat(mime, w, h).apply {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
                        caps?.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency) == true
                    ) {
                        setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                    }
                    val displayHz = (surface as? DecoderRenderSurface)?.renderer?.displayHz ?: 60f
                    setFloat(MediaFormat.KEY_OPERATING_RATE, maxOf(displayHz, 120f))
                    setInteger(MediaFormat.KEY_PRIORITY, 0)
                    setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, targetInputBytes)
                    setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
                    setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
                    setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
                }
                val adaptive = caps?.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_AdaptivePlayback) == true
                var maxW = w
                var maxH = h
                var usedAdaptive = false
                if (adaptive) {
                    val vc = caps?.videoCapabilities
                    // Only advertise square 2560x2560 adaptive bounds if the decoder explicitly supports it;
                    // Huawei Kirin / MediaTek decoders often reject height > 2160 at width 2560.
                    val candSquareW = maxOf(w, 2560)
                    val candSquareH = maxOf(h, 2560)
                    val candMax = maxOf(w, h)
                    val candMin = minOf(w, h)
                    val candOrientW = if (h > w) candMin else candMax
                    val candOrientH = if (h > w) candMax else candMin
                    when {
                        vc?.isSizeSupported(candSquareW, candSquareH) == true -> {
                            maxW = candSquareW
                            maxH = candSquareH
                            usedAdaptive = true
                        }
                        vc?.isSizeSupported(candOrientW, candOrientH) == true -> {
                            maxW = candOrientW
                            maxH = candOrientH
                            usedAdaptive = true
                        }
                        vc?.isSizeSupported(w, h) == true -> {
                            maxW = w
                            maxH = h
                            usedAdaptive = true
                        }
                    }
                    if (usedAdaptive) {
                        format.setInteger(MediaFormat.KEY_MAX_WIDTH, maxW)
                        format.setInteger(MediaFormat.KEY_MAX_HEIGHT, maxH)
                    }
                }
                if (tryConfigureAndStart(mc, format, surface, codecType, w, h, usedAdaptive, maxW, maxH, tier = 0)) {
                    Log.i(TAG, "Configured $mime (${mc.name}) ${w}x${h} (adaptive=$usedAdaptive max=${maxW}x${maxH})")
                    return true
                }
            } catch (e: Throwable) {
                lastError = e.message ?: e.javaClass.simpleName
                Log.w(TAG, "Tier-1 configure failed for $mime ${w}x${h}: $lastError")
            }
        }

        // Tier 2: Minimal bare MediaFormat on default decoder (maximum Huawei Kirin / OEM compatibility)
        if (minDecoderTier <= 1) {
            try {
                val mc = MediaCodec.createDecoderByType(mime)
                val bare = MediaFormat.createVideoFormat(mime, w, h)
                if (tryConfigureAndStart(mc, bare, surface, codecType, w, h, false, w, h, tier = 1)) {
                    Log.i(TAG, "Configured $mime (${mc.name}) ${w}x${h} in bare compatibility mode")
                    return true
                }
            } catch (e: Throwable) {
                lastError = e.message ?: e.javaClass.simpleName
                Log.w(TAG, "Tier-2 bare configure failed for $mime ${w}x${h}: $lastError")
            }
        }

        // Tier 3: Try any other available decoder for this MIME (prefer software if escalating from HW stall)
        val defaultName = runCatching {
            val tmp = MediaCodec.createDecoderByType(mime)
            val n = tmp.name
            tmp.release()
            n
        }.getOrNull()
        val candidates = runCatching {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
                .filter { !it.isEncoder && it.supportedTypes.any { t -> t.equals(mime, ignoreCase = true) } }
                .sortedBy { info ->
                    val isSw = info.name.startsWith("c2.android.", true) || info.name.startsWith("OMX.google.", true)
                    when {
                        minDecoderTier >= 2 && isSw -> 0
                        info.name == defaultName -> 2
                        else -> 1
                    }
                }
        }.getOrDefault(emptyList())
        for (info in candidates) {
            try {
                val mc = MediaCodec.createByCodecName(info.name)
                val bare = MediaFormat.createVideoFormat(mime, w, h)
                if (tryConfigureAndStart(mc, bare, surface, codecType, w, h, false, w, h, tier = 2)) {
                    Log.i(TAG, "Configured fallback decoder ${info.name} for $mime ${w}x${h}")
                    return true
                }
            } catch (e: Throwable) {
                lastError = "${info.name}: ${e.message ?: e.javaClass.simpleName}"
                Log.w(TAG, "Fallback decoder ${info.name} failed for $mime ${w}x${h}: ${e.message}")
            }
        }

        Log.e(TAG, "All decoders failed for $mime ${w}x${h}: $lastError")
        if (codecType == 1) {
            if (!hevcFallbackRequested) {
                hevcFallbackRequested = true
                awaitingH264 = true
                lastKeyData = null // A surface rebind must not replay the failed HEVC keyframe.
                minDecoderTier = 0 // Start H.264 with its own hardware decoder.
                stopRecovery()
                releaseCodecLocked()
                onHevcInitFailed(decoderToken)
            }
            return false
        }
        val now = SystemClock.uptimeMillis()
        if (now - lastErrorReportedMs > 4_000L) {
            lastErrorReportedMs = now
            onDecodeError(decoderToken, "视频解码器初始化失败（H.264 ${w}x${h}）：${lastError ?: "不支持"}")
        }
        releaseCodecLocked()
        return false
    }

    private fun tryConfigureAndStart(
        mc: MediaCodec,
        format: MediaFormat,
        surface: Surface,
        codecType: Int,
        w: Int,
        h: Int,
        adaptive: Boolean,
        maxW: Int,
        maxH: Int,
        tier: Int,
    ): Boolean {
        return try {
            mc.configure(format, surface, null, 0)
            runCatching { mc.setVideoScalingMode(MediaCodec.VIDEO_SCALING_MODE_SCALE_TO_FIT) }
            mc.start()
            codec = mc
            configuredCodec = codecType
            configuredWidth = w
            configuredHeight = h
            adaptiveEnabled = adaptive
            maxConfiguredWidth = maxW
            maxConfiguredHeight = maxH
            activeDecoderTier = tier
            inputStartedMs = SystemClock.uptimeMillis()
            inputsWithoutOutput.set(0)
            waitingForKeyframe = true
            resumeOutputLocked(mc)
            true
        } catch (e: Throwable) {
            runCatching { mc.release() }
            throw e
        }
    }

    private fun pauseOutputLocked() {
        outputLock.withLock {
            outputCodec = null
            inFlightFrames = 0
            outputCond.signalAll()
            while (outputInCall) {
                try {
                    outputCond.await(20L, TimeUnit.MILLISECONDS)
                } catch (_: InterruptedException) {
                    break
                }
            }
        }
    }

    private fun resumeOutputLocked(c: MediaCodec) {
        outputLock.withLock {
            outputCodec = c
            inFlightFrames = 0
            outputCond.signalAll()
        }
    }

    private fun notifyFrameQueuedLocked() {
        outputLock.withLock {
            inFlightFrames += 1
            lastInputAtMs = SystemClock.uptimeMillis()
            outputCond.signalAll()
        }
    }

    private fun applyVideoPriority(surface: Surface?, previous: Boolean): Boolean {
        val renderer = (surface as? DecoderRenderSurface)?.renderer
        val focused = surface != null && (renderer == null || renderer.videoFocused && !renderer.videoOccluded)
        if (focused != previous) {
            try {
                Process.setThreadPriority(if (focused) Process.THREAD_PRIORITY_VIDEO else Process.THREAD_PRIORITY_DEFAULT)
            } catch (denied: SecurityException) {
                Log.w(TAG, "Decoder thread priority was denied", denied)
            }
        }
        return focused
    }

    private fun runOutputLoop() {
        while (true) {
            val c: MediaCodec? = outputLock.withLock {
                while (!outputDestroyed) {
                    val active = outputCodec
                    val idleElapsed = SystemClock.uptimeMillis() - lastInputAtMs
                    if (active != null && inFlightFrames > 0 && idleElapsed < OUTPUT_IDLE_TIMEOUT_MS) {
                        break
                    }
                    try {
                        outputCond.await()
                    } catch (_: InterruptedException) {
                        return
                    }
                }
                if (outputDestroyed) {
                    null
                } else {
                    val active = outputCodec
                    if (active != null) {
                        outputInCall = true
                    }
                    active
                }
            }
            if (c == null) {
                if (outputLock.withLock { outputDestroyed }) return
                continue
            }
            try {
                outputVideoPriority = applyVideoPriority(activeSurface, outputVideoPriority)
                drainOutputPass(c, decoderToken)
            } catch (e: Throwable) {
                Log.w(TAG, "Output drain error, resetting codec: ${e.message}")
                runCatching {
                    executor.execute {
                        if (codec === c) {
                            releaseCodecLocked()
                            waitForKeyframe()
                        }
                    }
                }
            } finally {
                outputLock.withLock {
                    outputInCall = false
                    outputCond.signalAll()
                }
            }
        }
    }

    private fun drainOutputPass(c: MediaCodec, token: Long) {
        // Block natively inside MediaCodec for up to 8 ms so each decoded frame is
        // rendered the instant the hardware finishes (eliminating the +1 frame delay
        // and frozen final frame before still screens) while keeping lifecycle pauses
        // responsive within <= 8 ms.
        var timeoutUs = OUTPUT_POLL_TIMEOUT_US
        while (true) {
            val outIdx = c.dequeueOutputBuffer(outBufferInfo, timeoutUs)
            when {
                outIdx >= 0 -> {
                    timeoutUs = 0L
                    outputLock.withLock {
                        if (inFlightFrames > 0) {
                            inFlightFrames -= 1
                        }
                        if (inFlightFrames > 0) {
                            lastInputAtMs = SystemClock.uptimeMillis()
                        }
                    }
                    val ptsNs = outBufferInfo.presentationTimeUs * 1000L
                    val packed = DecodedFrameSizeLedger.lookupPacked(ptsNs)
                    val stampedW = (packed ushr 32).toInt()
                    val stampedH = (packed and 0xffffffffL).toInt()
                    val frameW = when {
                        stampedW > 0 -> stampedW
                        outputFormatWidth > 0 -> outputFormatWidth
                        else -> configuredWidth
                    }
                    val frameH = when {
                        stampedH > 0 -> stampedH
                        outputFormatHeight > 0 -> outputFormatHeight
                        else -> configuredHeight
                    }

                    // Ensure ledger has exact (frameW, frameH) BEFORE releasing to SurfaceTexture
                    // so GlVideoSurfaceView.RenderThread renders this GPU texture with the exact
                    // aspect ratio on Frame 0 (zero Compose recomposition lag).
                    if ((stampedW != frameW || stampedH != frameH) &&
                        ptsNs > 0L && frameW > 0 && frameH > 0
                    ) {
                        DecodedFrameSizeLedger.record(ptsNs, frameW, frameH)
                    }
                    if (token != sessionGen.get()) {
                        c.releaseOutputBuffer(outIdx, false)
                        return
                    }
                    val image = outBufferInfo.size > 0 &&
                        (outBufferInfo.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0 &&
                        activeSurface?.isValid == true
                    c.releaseOutputBuffer(outIdx, true)
                    val ticket = if (image) keyOutputs.take(outBufferInfo.presentationTimeUs) else null
                    if (ticket != null && token == sessionGen.get()) onKeyOutput(token, ticket)
                    if (image && localRequestsLeft.get() != 3) localRequestsLeft.set(3)
                    inputsWithoutOutput.set(0)
                    val gen = recoveryGen.get()
                    val targetPts = recoveryPtsUs.get()
                    if (image && gen != clearedRecoveryGen &&
                        targetPts != Long.MAX_VALUE &&
                        outBufferInfo.presentationTimeUs == targetPts
                    ) {
                        clearedRecoveryGen = gen
                        runCatching {
                            executor.execute {
                                if (recoveryGen.get() == gen) {
                                    stopRecovery()
                                }
                            }
                        }
                    }

                    if (frameW > 0 && frameH > 0 &&
                        (frameW != lastReportedWidth || frameH != lastReportedHeight)
                    ) {
                        lastReportedWidth = frameW
                        lastReportedHeight = frameH
                        onOutputSizeChanged(token, frameW, frameH)
                    }
                }
                outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                    val fmt = c.outputFormat
                    Log.d(TAG, "Output format changed: $fmt")
                    val cropLeft = if (fmt.containsKey("crop-left")) fmt.getInteger("crop-left") else 0
                    val cropRight = if (fmt.containsKey("crop-right")) fmt.getInteger("crop-right") else -1
                    val cropTop = if (fmt.containsKey("crop-top")) fmt.getInteger("crop-top") else 0
                    val cropBottom = if (fmt.containsKey("crop-bottom")) fmt.getInteger("crop-bottom") else -1
                    val outW = if (cropRight >= cropLeft) {
                        cropRight - cropLeft + 1
                    } else if (fmt.containsKey(MediaFormat.KEY_WIDTH)) {
                        fmt.getInteger(MediaFormat.KEY_WIDTH)
                    } else {
                        0
                    }
                    val outH = if (cropBottom >= cropTop) {
                        cropBottom - cropTop + 1
                    } else if (fmt.containsKey(MediaFormat.KEY_HEIGHT)) {
                        fmt.getInteger(MediaFormat.KEY_HEIGHT)
                    } else {
                        0
                    }
                    if (outW > 0 && outH > 0) {
                        outputFormatWidth = outW
                        outputFormatHeight = outH
                    }
                }
                else -> break
            }
        }
    }

    private fun releaseCodecLocked() {
        warmExpiry?.cancel(false)
        warmExpiry = null
        pauseOutputLocked()
        keyOutputs.clear()
        val c = codec
        codec = null
        configuredCodec = -1
        configuredWidth = 0
        configuredHeight = 0
        adaptiveEnabled = false
        maxConfiguredWidth = 0
        maxConfiguredHeight = 0
        outputFormatWidth = 0
        outputFormatHeight = 0
        if (c != null) {
            try {
                c.stop()
            } catch (_: Throwable) {
            }
            try {
                c.release()
            } catch (_: Throwable) {
            }
        }
    }

    fun destroy() {
        executor.execute {
            activeSurface = null
            stopRecovery()
            releaseCodecLocked()
            placeholder?.release()
            placeholderTexture?.release()
            outputLock.withLock {
                outputDestroyed = true
                outputCond.signalAll()
            }
        }
        executor.shutdown()
    }

    companion object {
        private val hevcSupported by lazy {
            runCatching {
                MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any {
                    isHevcDecoder(it.name, it.isEncoder, it.supportedTypes)
                }
            }.getOrDefault(false)
        }

        fun supportsHevcDecoding(): Boolean = hevcSupported

        internal fun isHevcDecoder(name: String, isEncoder: Boolean, supportedTypes: Array<String>): Boolean =
            !isEncoder && !name.endsWith(".secure", ignoreCase = true) &&
                supportedTypes.any { it.equals(MediaFormat.MIMETYPE_VIDEO_HEVC, ignoreCase = true) }

        private const val TAG = "RcVideoDecoder"
        private const val MAX_POOLED_BYTES = 2 * 1024 * 1024
        private const val MAX_QUEUED_FRAMES = 4
        private const val OUTPUT_POLL_TIMEOUT_US = 8_000L
        private const val OUTPUT_IDLE_TIMEOUT_MS = 250L
        private const val MIN_KEYFRAME_REQUEST_INTERVAL_MS = 500L
        private const val RECOVERY_RETRY_MS = 500L
    }
}
