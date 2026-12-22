package com.rc.android.ui

import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.PointerIcon as AndroidPointerIcon
import android.view.Surface
import android.view.ViewTreeObserver
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imeAnimationTarget
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.pointerInteropFilter
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.viewmodel.compose.viewModel
import com.rc.android.BuildConfig
import com.rc.android.input.DefaultKbmGestureEngine
import com.rc.android.input.ExternalMouseState
import com.rc.android.input.GameMouseCapture
import com.rc.android.input.GameMouseCursor
import com.rc.android.input.KbmBlankTapMode
import com.rc.android.input.KbmCameraMode
import com.rc.android.input.KbmControl
import com.rc.android.input.KbmGyroMode
import com.rc.android.input.KbmImportErrorCode
import com.rc.android.input.KbmImportResult
import com.rc.android.input.KbmInputSink
import com.rc.android.input.KbmPillPos
import com.rc.android.input.KbmPillPositions
import com.rc.android.input.KbmProfile
import com.rc.android.input.KbmTimerScheduler
import com.rc.android.input.VirtualGamepadLayoutConfig
import com.rc.android.input.VirtualGamepadLayoutStore
import com.rc.android.input.VirtualKbmGyroController
import com.rc.android.input.VirtualKbmHapticsPlayer
import com.rc.android.input.VirtualKbmTemplates
import com.rc.android.input.gameMouseCursor
import com.rc.android.model.AppLayer
import com.rc.android.model.CursorGlyph
import com.rc.android.model.FeedbackPrefs
import com.rc.android.model.GDRIVER_FAILED
import com.rc.android.model.GDRIVER_INSTALLED
import com.rc.android.model.GDRIVER_INSTALLING
import com.rc.android.model.GDRIVER_UNKNOWN
import com.rc.android.model.HINT_ELEVATED
import com.rc.android.model.HINT_MAC_PERMISSION
import com.rc.android.model.HINT_NO_DISPLAY
import com.rc.android.model.HINT_RDP
import com.rc.android.model.HostCursor
import com.rc.android.model.LiveStats
import com.rc.android.model.QualityPrefs
import com.rc.android.model.RcUiState
import com.rc.android.model.SessionPhase
import com.rc.android.model.StreamMeta
import com.rc.android.model.TouchMode
import com.rc.android.state.ImeTargetEvent
import com.rc.android.state.RcViewModel
import com.rc.android.video.GlVideoSurfaceView
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.exp
import kotlin.math.hypot
import kotlin.math.roundToInt

private typealias ModState = KeyBarModState

// Integrate v(t) = v0 * exp(-8t) analytically; each display refresh consumes just its time slice.
private suspend fun decayMotion(speed: Float, stopSpeed: Float, move: (Float) -> Boolean) {
    var previous = withFrameNanos { it }
    var velocity = speed
    while (abs(velocity) >= stopSpeed) {
        val frame = withFrameNanos { it }
        val decay = exp(-8f * ((frame - previous) / 1_000_000_000f))
        previous = frame
        if (!move(velocity * (1f - decay) / 8f)) break
        velocity *= decay
    }
}

// Restrict live zoom reads to the two existing overlays whose size/label depends on it.
// Cursor positions still read the live transform during placement/drawing.
@Composable
private fun ViewportZoom(zoom: State<Float>, content: @Composable (Float) -> Unit) {
    content(zoom.value)
}

internal fun offscreenCursorCenter(
    host: HostCursor,
    localX: Float,
    localY: Float,
    size: IntSize,
    stream: StreamMeta,
    scale: Float,
    panX: Float,
    panY: Float,
    originalPixels: Boolean = false,
): Pair<Float, Float>? {
    val cw = size.width.toFloat()
    val ch = size.height.toFloat()
    val pos = mapStreamToScreen(
        if (host.visible) host.normX else localX,
        if (host.visible) host.normY else localY,
        cw, ch, stream.width, stream.height, scale, panX, panY, originalPixels,
    ) ?: return null
    if (pos.x >= 0f && pos.x < cw && pos.y >= 0f && pos.y < ch) return null
    return mapScreenToStream(Offset(cw / 2, ch / 2), cw, ch, stream.width, stream.height, scale, panX, panY, originalPixels = originalPixels)
}

// MainActivity draws these scrims in the same window, so they don't cause focus loss.
@Composable
private fun transferScrimVisible(vm: RcViewModel): Boolean {
    if (vm.sharedItems.collectAsState().value != null || vm.textPreview.collectAsState().value != null) return true
    val pending by vm.pendingFiles.collectAsState()
    val busy by vm.receivingFiles.collectAsState()
    val peer = pending.entries.firstOrNull { it.value.confirm && it.key !in busy }?.key ?: return false
    return key(vm, peer) {
        remember(vm, peer) {
            vm.devices.map { devices -> devices.any { it.id == peer && it.isOnline } }
        }.collectAsState(initial = vm.devices.value.any { it.id == peer && it.isOnline }).value
    }
}

@Composable
private fun FullscreenPointerHoverBox(
    vm: RcViewModel,
    hostToScreen: Float,
    mouseToRemote: Boolean,
    mouseCursor: GameMouseCursor,
    modifier: Modifier = Modifier,
    content: @Composable BoxScope.() -> Unit,
) {
    val context = LocalContext.current
    val density = LocalDensity.current
    val arrowGlyph by remember(vm) {
        vm.cursorVisual.map { it.arrowGlyph }.distinctUntilChanged()
    }.collectAsState(initial = vm.cursorVisual.value.arrowGlyph)
    val currentCursorGlyph by remember(vm) {
        vm.cursorVisual.map { it.cursorGlyphs[it.currentCursorId] }.distinctUntilChanged()
    }.collectAsState(initial = vm.cursorVisual.value.let { it.cursorGlyphs[it.currentCursorId] })

    val hiddenMousePointerIcon = remember(context) {
        val nativeIcon = runCatching {
            val emptyBmp = Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888)
            AndroidPointerIcon.create(emptyBmp, 0f, 0f)
        }.getOrElse {
            AndroidPointerIcon.getSystemIcon(context, AndroidPointerIcon.TYPE_NULL)
        }
        PointerIcon(nativeIcon)
    }
    val pointerIconCache = remember(hostToScreen, density.density) {
        mutableMapOf<CursorGlyph, PointerIcon>()
    }
    fun buildHostPointerIcon(glyph: CursorGlyph?): PointerIcon {
        if (glyph == null || hostToScreen <= 0f) return PointerIcon.Default
        pointerIconCache[glyph]?.let { return it }
        val minCursorSidePx = with(density) { MIN_CURSOR_BOX_DP.dp.toPx() }
        val rect = computeCursorOverlayRect(
            cursorX = 0f,
            cursorY = 0f,
            rawW = glyph.width,
            rawH = glyph.height,
            dispW = glyph.displayWidth,
            dispH = glyph.displayHeight,
            hotX = glyph.hotX,
            hotY = glyph.hotY,
            hostToScreen = hostToScreen,
            minCursorSidePx = minCursorSidePx,
        )
        val targetW = rect.drawW.coerceIn(1, 256)
        val targetH = rect.drawH.coerceIn(1, 256)
        val icon = runCatching {
            val src = glyph.bitmap.asAndroidBitmap()
            val bmp = if (src.width == targetW && src.height == targetH) {
                src
            } else {
                Bitmap.createScaledBitmap(src, targetW, targetH, true)
            }
            val hotX = (glyph.hotX * (targetW.toFloat() / glyph.width.coerceAtLeast(1)))
                .coerceIn(0f, (targetW - 1).toFloat())
            val hotY = (glyph.hotY * (targetH.toFloat() / glyph.height.coerceAtLeast(1)))
                .coerceIn(0f, (targetH - 1).toFloat())
            PointerIcon(AndroidPointerIcon.create(bmp, hotX, hotY))
        }.getOrDefault(PointerIcon.Default)
        if (pointerIconCache.size >= 64) pointerIconCache.clear()
        pointerIconCache[glyph] = icon
        return icon
    }
    val hostArrowPointerIcon = remember(arrowGlyph, pointerIconCache) {
        buildHostPointerIcon(arrowGlyph)
    }
    val currentHostPointerIcon = remember(currentCursorGlyph, hostArrowPointerIcon, pointerIconCache) {
        if (currentCursorGlyph != null) buildHostPointerIcon(currentCursorGlyph) else hostArrowPointerIcon
    }
    val activePointerIcon = when {
        !mouseToRemote -> hostArrowPointerIcon
        mouseCursor == GameMouseCursor.HIDDEN -> hiddenMousePointerIcon
        mouseCursor == GameMouseCursor.NATIVE -> hostArrowPointerIcon
        else -> currentHostPointerIcon
    }
    Box(
        modifier = modifier.pointerHoverIcon(
            activePointerIcon,
            overrideDescendants = mouseToRemote,
        ),
        content = content,
    )
}

@OptIn(ExperimentalLayoutApi::class, ExperimentalComposeUiApi::class)
@Composable
fun FullscreenScreen(
    state: RcUiState,
    liveStats: State<LiveStats>,
    hostCursor: State<HostCursor>,
    menuExpanded: Boolean,
    onMenuExpandedChange: (Boolean) -> Unit,
    onReturnToHub: () -> Unit,
    onDisconnect: () -> Unit,
    onToggleOrientation: () -> Unit,
    onSetTouchMode: (TouchMode) -> Unit,
    onNativeMultiTouchChange: (Boolean) -> Unit,
    onUpdateFeedbackPrefs: ((FeedbackPrefs) -> FeedbackPrefs) -> Unit = {},
    onResetFeedbackPrefs: () -> Unit = {},
    onTouchFrame: (IntArray) -> Unit,
    onUpdateQuality: ((QualityPrefs) -> QualityPrefs) -> Unit,
    onToggleAudioEnabled: () -> Unit,
    onSetAudioVolume: (Int, Boolean) -> Unit,
    onToggleHostAudioMute: () -> Unit,
    onSetHostAudioVolume: (Int, Boolean) -> Unit,
    onSetAudioLossless: (Boolean) -> Unit,
    onSetAudioChannels: (Int) -> Unit,
    onSelectMonitor: (Int) -> Unit,
    onOpenCreateVirtualDisplay: () -> Unit,
    onCloseVirtualDisplay: (String) -> Unit,
    onSetMonitorDpi: (String, Int) -> Unit,
    onToggleRememberMonitorDpi: () -> Unit = {},
    onInstallVirtualDisplayDriver: () -> Unit,
    onTogglePrivacyScreen: () -> Unit = {},
    onToggleAutoPrivacy: () -> Unit = {},
    onSetPrivacyOverlay: (Boolean) -> Unit = {},
    onToggleLockOnDisconnect: () -> Unit = {},
    onUnlockNow: () -> Unit = {},
    onMouseMove: (Float, Float) -> Unit,
    onMouseButton: (Int, Boolean) -> Unit,
    onImeTapUp: () -> Long? = { null },
    onImeProbe: (Float, Float) -> Long? = { _, _ -> null },
    imeTargets: SharedFlow<ImeTargetEvent>? = null,
    onRegisterImeInvalidation: ((() -> Unit)?) -> Unit = {},
    onRegisterHardwareKeyGate: ((() -> Boolean)?) -> Unit = {},
    onMouseDelta: (Int, Int) -> Unit = { _, _ -> },
    onReleaseAllInput: () -> Unit = {},
    externalMouseState: ExternalMouseState = remember { ExternalMouseState() },
    gameMouse: GameMouseCapture? = null,
    onPen: (Int, Float, Float, Float, Int, Int, Int) -> Unit,
    onWheel: (Int, Boolean) -> Unit,
    onSendText: (String) -> Unit,
    onSendKey: (Int, Boolean) -> Unit,
    onTapKey: (Int) -> Unit,
    onTapChord: (Int, Int) -> Unit,
    onShowToast: (String) -> Unit,
    onToggleVirtualGamepad: (Boolean) -> Unit = {},
    onVirtualGamepadState: (Int, Int, Int, Int, Int, Int, Int) -> Unit = { _, _, _, _, _, _, _ -> },
    onInstallGamepadDriver: () -> Unit = {},
    onDismissGamepadDriverBanner: () -> Unit = {},
    virtualKbmProfiles: List<KbmProfile> = emptyList(),
    kbmPillPositions: KbmPillPositions = KbmPillPositions(),
    deletedKbmProfileName: String? = null,
    onToggleVirtualKbm: (Boolean) -> Unit = {},
    onAcknowledgeKbmRiskNotice: () -> Unit = {},
    onSelectKbmProfile: (String) -> Unit = {},
    onSetKbmCameraMode: (KbmCameraMode) -> Unit = {},
    onSetKbmBlankTapMode: (KbmBlankTapMode) -> Unit = {},
    onSetKbmSensitivity: (Float) -> Unit = {},
    onSetKbmOpacity: (Float) -> Unit = {},
    onSetKbmGyroMode: (KbmGyroMode) -> Unit = {},
    onSetKbmGyroSensitivity: (Float) -> Unit = {},
    onSaveKbmPillPos: (Boolean, KbmPillPos) -> Unit = { _, _ -> },
    onSaveKbmLayout: (Boolean, List<KbmControl>) -> Unit = { _, _ -> },
    onCreateKbmProfile: () -> Unit = {},
    onRenameKbmProfile: (String, String) -> Unit = { _, _ -> },
    onDuplicateKbmProfile: (String) -> Unit = {},
    onDeleteKbmProfile: (String) -> Unit = {},
    onUndoDeleteKbmProfile: () -> Unit = {},
    onExportKbmShareCode: (KbmProfile) -> String = { "" },
    onImportKbmShareCode: (String) -> KbmImportResult = { KbmImportResult.Error(KbmImportErrorCode.INVALID_SCHEMA) },
    onRegisterKbmReleaseHook: (((Boolean) -> Unit)?) -> Unit = {},
    onSurfaceReady: (Surface) -> Unit,
    onSurfaceDestroyed: (Surface) -> Unit,
    initialInputBarOpen: Boolean = false,
) {
    val s = RcL10n.current
    val config = LocalConfiguration.current
    val density = LocalDensity.current
    val vm = viewModel<RcViewModel>()
    val cursorVisibility by remember(vm) {
        vm.cursorVisual.map { it.cursorVisible to it.cursorHiddenSeq }.distinctUntilChanged()
    }.collectAsState(initial = vm.cursorVisual.value.let { it.cursorVisible to it.cursorHiddenSeq })
    val cursorVisible = cursorVisibility.first
    val cursorHiddenSeq = cursorVisibility.second
    val imeInsets = WindowInsets.ime
    val imeTargetInsets = WindowInsets.imeAnimationTarget
    // Floating keyboards take no bottom inset, so their visibility has to come from the
    // insets' visible state rather than their height. Track whether the current IME session
    // ever had a docked bottom inset so the 1-frame tail of a docked hide animation (where
    // imeBottom reaches 0 before isImeVisible flips false) does not bounce imeTargetVisible.
    val imeShown = WindowInsets.isImeVisible
    val imeHasBottom by remember(imeInsets, density) {
        derivedStateOf { imeInsets.getBottom(density) > 0 }
    }
    var hadDockedImeHeight by remember { mutableStateOf(false) }
    if (imeHasBottom) {
        hadDockedImeHeight = true
    } else if (!imeShown) {
        hadDockedImeHeight = false
    }
    val imeTargetVisible by remember(imeInsets, imeTargetInsets, density, imeShown) {
        derivedStateOf {
            imeTargetInsets.getBottom(density) > 0 ||
                (imeShown && !imeHasBottom && !hadDockedImeHeight)
        }
    }

    val hasHardwareKeyboard = config.keyboard == Configuration.KEYBOARD_QWERTY &&
        config.hardKeyboardHidden == Configuration.HARDKEYBOARDHIDDEN_NO

    var lastCapsuleTouchMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    var capsuleDimmed by remember { mutableStateOf(false) }
    val cancelPendingTapAction = remember { mutableStateOf<(() -> Unit)?>(null) }
    var cancelTapSignal by remember { mutableIntStateOf(0) }
    var motionJob by remember { mutableStateOf<Job?>(null) }
    var snapJob by remember { mutableStateOf<Job?>(null) }
    var snapFinalize by remember { mutableStateOf<(() -> Unit)?>(null) }
    fun cancelScrollFling(): Boolean {
        val braking = motionJob?.isActive == true
        motionJob?.cancel()
        motionJob = null
        val snapping = snapJob?.isActive == true
        snapJob?.cancel()
        snapJob = null
        if (snapping) snapFinalize?.invoke()
        snapFinalize = null
        return braking
    }
    var inputBarOpen by remember { mutableStateOf(initialInputBarOpen) }
    var morphImeMode by remember { mutableStateOf(MorphImeMode.None) }
    var pcKeyboardOpen by remember { mutableStateOf(false) }
    var directImeView by remember { mutableStateOf<RemoteDirectImeView?>(null) }
    var draftEditText by remember { mutableStateOf<MorphDraftEditText?>(null) }
    var directImeShowToken by remember { mutableIntStateOf(0) }
    val autoIme = remember { AutoIme() }
    fun discardBeforeRemoteClick() {
        if (morphImeMode == MorphImeMode.Direct) {
            directImeView?.discardComposing(restartIme = true)
        }
    }
    var morphPosResetTick by remember { mutableIntStateOf(0) }
    var imeEverShownForBar by remember { mutableStateOf(false) }
    var kbDraftText by remember { mutableStateOf("") }
    val morphCtx = LocalContext.current
    val hostComposeView = LocalView.current
    val tapTextAutoImeEnabled = state.feedbackPrefs.tapTextAutoIme
    DisposableEffect(autoIme, tapTextAutoImeEnabled) {
        onRegisterImeInvalidation(if (tapTextAutoImeEnabled) autoIme::invalidate else null)
        onDispose { onRegisterImeInvalidation(null) }
    }
    var barOpenedManually by remember { mutableStateOf(initialInputBarOpen) }

    fun hideAllIme() {
        directImeView?.discardComposing(restartIme = false)
        directImeView?.hideKeyboard()
        draftEditText?.hideKeyboard()
    }

    fun closeAutoIme(previous: AutoIme.Owner?) {
        if (previous == null) return
        morphImeMode = MorphImeMode.None
        if (previous.openedBar) inputBarOpen = false
        hideAllIme()
    }

    fun resetAutoIme(clearDismissed: Boolean = true) {
        val previous = autoIme.owner
        autoIme.reset(clearDismissed)
        closeAutoIme(previous)
    }

    val sendNativeFrame by rememberUpdatedState(onTouchFrame)
    val currentFeedbackPrefs by rememberUpdatedState(state.feedbackPrefs)
    val viewConfiguration = LocalViewConfiguration.current
    val nativeTapTracker = remember(viewConfiguration.touchSlop) {
        NativeTapTracker(touchSlopPx = viewConfiguration.touchSlop)
    }
    val nativeInput = remember(hostComposeView) {
        NativeTouchInput(
            schedule = { hostComposeView.postOnAnimation(it) },
            send = { frame ->
                if ((1 until frame.size step 4).any { frame[it] == 1 }) discardBeforeRemoteClick()
                sendNativeFrame(frame)
            },
            scheduleDelayed = { r, ms -> hostComposeView.postDelayed(r, ms) },
            cancelDelayed = { r -> hostComposeView.removeCallbacks(r) },
            onHoldHaptic = { playTouchHaptic(morphCtx, currentFeedbackPrefs.nativeTouchHaptic) },
        )
    }
    // A Mac host has its own shortcut catalogue, order and custom keys; a Windows host keeps MorphKeyStore's.
    val morphKeys = morphKeySet(state.hostMac)
    var customMorphKeys by remember(morphKeys) { mutableStateOf(morphKeys.loadCustomKeys(morphCtx)) }
    var morphOrder by remember(morphKeys) { mutableStateOf(morphKeys.loadOrder(morphCtx, customMorphKeys)) }
    var morphWidthPct by remember { mutableIntStateOf(MorphKeyStore.loadWidthPct(morphCtx)) }
    var onboardingResetTick by remember { mutableIntStateOf(0) }
    var touchTutorialVisible by remember { mutableStateOf(false) }
    var kbTutorialVisible by remember { mutableStateOf(false) }
    var gamepadTutorialVisible by remember { mutableStateOf(false) }
    val isPortrait = config.orientation == Configuration.ORIENTATION_PORTRAIT
    val kbmProfiles = remember(virtualKbmProfiles) {
        virtualKbmProfiles.ifEmpty { VirtualKbmTemplates.builtinProfiles() }
    }
    val activeKbmProfile = remember(kbmProfiles, state.virtualKbmActiveProfileId) {
        kbmProfiles.find { it.id == state.virtualKbmActiveProfileId } ?: kbmProfiles.first()
    }
    var kbmOpacityPreview by remember(activeKbmProfile.id, menuExpanded) { mutableStateOf<Float?>(null) }
    val previewKbmProfile = remember(activeKbmProfile, kbmOpacityPreview) {
        val opacity = kbmOpacityPreview
        if (opacity != null) activeKbmProfile.copy(opacity = opacity) else activeKbmProfile
    }
    var kbmEditing by remember { mutableStateOf(false) }
    var kbmTesting by remember { mutableStateOf(false) }
    var pendingKbmEnableAction by remember { mutableStateOf<(() -> Unit)?>(null) }
    fun requestEnableVirtualKbm(action: () -> Unit) {
        if (state.virtualKbmRiskNoticeAcknowledged) {
            action()
        } else {
            pendingKbmEnableAction = action
        }
    }
    val capsuleAtTopCenterState = remember { mutableStateOf(true) }
    val kbmSendKey by rememberUpdatedState(onSendKey)
    val kbmMouseButton by rememberUpdatedState(onMouseButton)
    val kbmMouseDelta by rememberUpdatedState(onMouseDelta)
    val kbmWheel by rememberUpdatedState(onWheel)
    val kbmReleaseAll by rememberUpdatedState(onReleaseAllInput)
    val kbmOpen by rememberUpdatedState(state.virtualKbmOpen && state.layer == AppLayer.Fullscreen)
    // Closing KBM must retire the engine and its debounce jobs, even if releaseAll
    // re-arms a pending relative-mouse transition during disposal.
    val kbmScope = key(kbmOpen) { rememberCoroutineScope() }
    val kbmTimers = remember(kbmScope) {
        object : KbmTimerScheduler {
            private val jobs = mutableMapOf<String, Job>()
            override fun scheduleOnce(key: String, delayMs: Long, action: () -> Unit) {
                cancel(key)
                jobs[key] = kbmScope.launch {
                    delay(delayMs)
                    jobs.remove(key)
                    action()
                }
            }
            override fun scheduleRepeat(key: String, initialDelayMs: Long, periodMs: Long, action: () -> Unit) {
                cancel(key)
                jobs[key] = kbmScope.launch {
                    delay(initialDelayMs)
                    while (true) {
                        action()
                        delay(periodMs)
                    }
                }
            }
            override fun cancel(key: String) { jobs.remove(key)?.cancel() }
            override fun cancelAll() { jobs.values.forEach { it.cancel() }; jobs.clear() }
        }
    }
    val kbmHapticsPlayer = remember(morphCtx) { VirtualKbmHapticsPlayer(morphCtx) }
    val kbmEngine = remember(kbmTimers, kbmHapticsPlayer) {
        DefaultKbmGestureEngine(
            sink = object : KbmInputSink {
                override fun sendKey(scan: Int, down: Boolean) = kbmSendKey(scan, down)
                override fun sendMouseButton(button: Int, down: Boolean) = kbmMouseButton(button, down)
                override fun sendMouseDelta(dx: Int, dy: Int) = kbmMouseDelta(dx, dy)
                override fun sendWheel(delta: Int, horizontal: Boolean) = kbmWheel(delta, horizontal)
                override fun releaseAll() {
                    if (kbmOpen) kbmReleaseAll()
                }
            },
            scheduler = kbmTimers,
            onHaptic = { cue, level -> kbmHapticsPlayer.play(level, cue) },
            onBlankHaptic = { kbmHapticsPlayer.play(currentFeedbackPrefs.keyboardWheelHaptic) },
        )
    }
    if (kbmOpen) {
        DisposableEffect(kbmEngine, onRegisterKbmReleaseHook) {
            onRegisterKbmReleaseHook(kbmEngine::releaseAll)
            onDispose {
                onRegisterKbmReleaseHook(null)
                kbmEngine.releaseAll(kbmOpen)
            }
        }
        LaunchedEffect(kbmEngine, activeKbmProfile, state.remoteRelativeMouse) {
            kbmEngine.onRemoteRelativeMouse(state.remoteRelativeMouse)
        }
    } else {
        LaunchedEffect(Unit) {
            kbmEditing = false
            kbmTesting = false
        }
    }
    LaunchedEffect(isPortrait) {
        if (kbmOpen) kbmEngine.releaseAll(true)
    }
    val gyroController = remember(morphCtx) {
        VirtualKbmGyroController(morphCtx) { dx, dy -> kbmMouseDelta(dx, dy) }
    }
    var displayRotation by remember(hostComposeView) {
        mutableIntStateOf(hostComposeView.display?.rotation ?: Surface.ROTATION_0)
    }
    LaunchedEffect(config.orientation, hostComposeView) {
        displayRotation = hostComposeView.display?.rotation ?: Surface.ROTATION_0
    }
    DisposableEffect(morphCtx, hostComposeView) {
        val dm = morphCtx.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
        val refreshRotation = {
            displayRotation = hostComposeView.display?.rotation ?: Surface.ROTATION_0
        }
        refreshRotation()
        val listener = object : DisplayManager.DisplayListener {
            override fun onDisplayAdded(displayId: Int) = Unit
            override fun onDisplayRemoved(displayId: Int) = Unit
            override fun onDisplayChanged(displayId: Int) {
                val currentDisplayId = hostComposeView.display?.displayId
                if (currentDisplayId == null || displayId == currentDisplayId) {
                    refreshRotation()
                }
            }
        }
        dm?.registerDisplayListener(listener, null)
        onDispose {
            dm?.unregisterDisplayListener(listener)
        }
    }
    val lifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(gyroController, kbmEngine, lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_RESUME -> gyroController.start()
                Lifecycle.Event.ON_PAUSE -> {
                    resetAutoIme()
                    cancelScrollFling()
                    gyroController.stop()
                    if (kbmOpen) kbmEngine.releaseAll(true)
                }
                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        if (lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)) {
            gyroController.start()
        }
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            gyroController.stop()
        }
    }
    val gyroAllowed = kbmOpen && state.sessionPhase == SessionPhase.Connected && state.hasFirstFrame &&
        LocalWindowInfo.current.isWindowFocused && !state.createDisplayOpen &&
        !kbmEditing && !menuExpanded && pendingKbmEnableAction == null &&
        !touchTutorialVisible && !kbTutorialVisible && !gamepadTutorialVisible &&
        state.hintCode != HINT_NO_DISPLAY && state.hintCode != HINT_RDP && state.hintCode != HINT_MAC_PERMISSION &&
        activeKbmProfile.gyroMode != KbmGyroMode.OFF && !transferScrimVisible(vm)
    val gyroMode = activeKbmProfile.gyroMode
    val sensitivity = activeKbmProfile.gyroSensitivity
    LaunchedEffect(kbmEngine, gyroController, gyroAllowed, gyroMode, sensitivity, displayRotation) {
        if (!gyroAllowed) {
            gyroController.updateConfig(false, sensitivity, displayRotation)
            return@LaunchedEffect
        }
        kbmEngine.snapshot.map { snapshot ->
            !snapshot.effectiveCursorUnlocked && (gyroMode == KbmGyroMode.ALWAYS || snapshot.isAimingOrFiring)
        }.distinctUntilChanged().collect { active ->
            gyroController.updateConfig(active, sensitivity, displayRotation)
        }
    }
    var externalMouseActive by remember { mutableStateOf(false) }
    var gameMouseHost by remember { mutableStateOf<GlVideoSurfaceView?>(null) }
    val gameMouseHostAttached = gameMouseHost != null
    var pendingManualMouseCapture by remember(gameMouse, state.activeDevice?.id, state.currentMonitorIndex) {
        mutableStateOf(false)
    }
    val menuTransitionState = remember { MutableTransitionState(menuExpanded) }
    menuTransitionState.targetState = menuExpanded
    // If enter is reversed before it settles, both states may already be false during exit.
    val menuHiddenIdle = !menuExpanded && !menuTransitionState.currentState &&
        !menuTransitionState.targetState && menuTransitionState.isIdle
    val gameMouseAvailable = gameMouse != null && state.layer == AppLayer.Fullscreen &&
        state.sessionPhase == SessionPhase.Connected && LocalWindowInfo.current.isWindowFocused &&
        state.hasFirstFrame && !inputBarOpen && !imeShown && !state.createDisplayOpen &&
        !state.virtualGamepadOpen && !state.virtualKbmOpen && !kbmEditing &&
        !touchTutorialVisible && !kbTutorialVisible && !gamepadTutorialVisible && !transferScrimVisible(vm)
    LaunchedEffect(
        gameMouse, gameMouseAvailable, menuExpanded, menuHiddenIdle, gameMouseHostAttached,
        state.remoteRelativeMouse, externalMouseActive, gameMouse?.armed, cursorVisible,
    ) {
        if (!gameMouseAvailable || menuExpanded) {
            pendingManualMouseCapture = false
            gameMouse?.releaseTransient()
        } else if (menuHiddenIdle && gameMouseHostAttached) {
            if (pendingManualMouseCapture) {
                pendingManualMouseCapture = false
                gameMouse?.start {
                    onShowToast(
                        if (s.isEn) "Mouse capture unavailable in this window; switch to fullscreen and retry"
                        else "当前窗口未获鼠标捕获，请切回全屏重试"
                    )
                }
            } else {
                val hasMouse = externalMouseActive || com.rc.android.input.hasPhysicalExternalMouse()
                gameMouse?.syncRemote(state.remoteRelativeMouse, hasMouse, available = true, cursorVisible = cursorVisible)
            }
        }
    }
    var gameMouseNoticeShown by remember(state.activeDevice?.id) { mutableStateOf(false) }
    LaunchedEffect(gameMouse?.granted) {
        if (gameMouse?.granted == true && !gameMouseNoticeShown) {
            gameMouseNoticeShown = true
            onShowToast(
                if (s.isEn) "Game mouse active · Hold Esc 1s to release"
                else "游戏视角已开启 · 长按 Esc 1 秒释放鼠标",
            )
        }
    }
    LaunchedEffect(state.sessionPhase) {
        if (state.sessionPhase != SessionPhase.Connected) {
            externalMouseActive = false
            gameMouseNoticeShown = false
            gameMouse?.resetSession()
        }
    }
    DisposableEffect(gameMouse, state.activeDevice?.id) { onDispose { gameMouse?.resetSession() } }
    DisposableEffect(gameMouse, state.activeDevice?.id, state.currentMonitorIndex) {
        onDispose {
            externalMouseActive = false
            gameMouse?.releaseTransient()
        }
    }
    BackHandler(enabled = pendingManualMouseCapture || gameMouse?.armed == true) {
        pendingManualMouseCapture = false
        gameMouse?.releaseByUser()
    }

    var everConnected by remember { mutableStateOf(false) }
    var wasReconnect by remember { mutableStateOf(false) }
    LaunchedEffect(state.sessionPhase) {
        if (state.sessionPhase == SessionPhase.Connected) {
            everConnected = true
        } else if (everConnected) {
            wasReconnect = true
        }
    }
    LaunchedEffect(
        state.sessionPhase,
        state.hasFirstFrame,
        wasReconnect,
        menuExpanded,
        inputBarOpen,
        state.virtualGamepadOpen,
        state.virtualKbmOpen,
        state.createDisplayOpen,
        onboardingResetTick,
    ) {
        if (state.sessionPhase == SessionPhase.Connected &&
            state.hasFirstFrame &&
            !wasReconnect &&
            !menuExpanded &&
            !inputBarOpen &&
            !state.virtualGamepadOpen &&
            !state.virtualKbmOpen &&
            !state.createDisplayOpen &&
            !touchTutorialVisible &&
            OnboardingStore.shouldShow(morphCtx, OnboardingModule.FullscreenTouch, vm.devices.value.size)
        ) {
            delay(420L)
            if (OnboardingStore.shouldShow(morphCtx, OnboardingModule.FullscreenTouch, vm.devices.value.size)) {
                touchTutorialVisible = true
            }
        }
    }
    fun closeInputBar() {
        autoIme.manual()
        onMenuExpandedChange(false)
        inputBarOpen = false
        morphImeMode = MorphImeMode.None
        pcKeyboardOpen = false
        hideAllIme()
    }

    fun openInputBar(withDirectIme: Boolean) {
        autoIme.manual()
        onMenuExpandedChange(false)
        if (state.virtualGamepadOpen) onToggleVirtualGamepad(false)
        if (state.virtualKbmOpen) {
            kbmTimers.cancelAll()
            kbmEngine.releaseAll(true)
            onToggleVirtualKbm(false)
        }
        barOpenedManually = true
        inputBarOpen = true
        pcKeyboardOpen = false
        if (withDirectIme) {
            morphImeMode = MorphImeMode.Direct
            imeEverShownForBar = false
            directImeShowToken++
        } else {
            morphImeMode = MorphImeMode.None
        }
    }

    /** Tapping ⌨ opens Level-2 bar + Direct system IME in one step, or closes both back to Level-1. */
    fun toggleKeyboard() {
        if (inputBarOpen) closeInputBar() else openInputBar(withDirectIme = true)
    }

    fun handleThreeFingerKeyboard() {
        when (resolveThreeFingerKeyboardAction(state.feedbackPrefs.threeFingerAutoIme, inputBarOpen)) {
            ThreeFingerKeyboardAction.CloseBar -> closeInputBar()
            ThreeFingerKeyboardAction.OpenBarAndDirectIme -> openInputBar(withDirectIme = true)
            ThreeFingerKeyboardAction.OpenBarOnly -> openInputBar(withDirectIme = false)
        }
    }

    // Where the user last tapped in direct-touch mode (stream coords), so the picture can be
    // pushed up to keep that spot above the keyboard.
    var lastTapNormX by remember { mutableFloatStateOf(0.5f) }
    var lastTapNormY by remember { mutableFloatStateOf(0.5f) }

    // Unified modifier state machine (Ctrl/Alt/Shift/Win):
    // - Short tap (<350ms): one-shot Armed toggle (zero premature KeyDown) or Win Start Menu tap
    // - Long press (350ms): haptic buzz + Locked sticky (or Win Armed wait)
    // - Hold + companion key/mouse/wheel: live two-handed HoldChord, released on lift
    val modStates = remember { mutableStateMapOf<Int, ModState>() }
    val currentOnSendKey by rememberUpdatedState(onSendKey)
    val currentOnSendText by rememberUpdatedState(onSendText)
    val currentOnTapKey by rememberUpdatedState(onTapKey)
    val currentHostMac by rememberUpdatedState(state.hostMac)

    val modMachine = remember {
        ModifierStateMachine(
            states = modStates,
            onSendKey = { scan, down -> currentOnSendKey(scan, down) },
            onTapKey = { scan -> currentOnTapKey(scan) },
            onSendText = { text -> currentOnSendText(text) },
            macHost = { currentHostMac },
        )
    }

    fun releaseArmedModifiers() = modMachine.releaseArmed()

    fun releaseAllModifiers() = modMachine.releaseAll()

    fun pressModifier(scan: Int): Long {
        cancelScrollFling()
        return modMachine.onModifierDown(scan)
    }

    fun releaseModifier(scan: Int, canceled: Boolean, gesture: Long) {
        cancelScrollFling()
        modMachine.onModifierUp(scan, canceled, gesture)
    }

    fun toggleStickyModifier(scan: Int) {
        pressModifier(scan)
        modMachine.onModifierUp(scan)
    }

    DisposableEffect(hostComposeView, modMachine) {
        // MainActivity sends ReleaseAll on this same window-focus loss. Reset on the UI thread
        // in the focus event itself, not on a later composition after new input could arrive.
        val listener = ViewTreeObserver.OnWindowFocusChangeListener { focused ->
            if (!focused) {
                externalMouseActive = false
                autoIme.invalidate()
                cancelPendingTapAction.value?.invoke()
                cancelScrollFling()
                nativeTapTracker.cancel()
                nativeInput.cancel()
                modMachine.resetAfterGlobalRelease()
            }
        }
        val observer = hostComposeView.viewTreeObserver
        observer.addOnWindowFocusChangeListener(listener)
        if (!hostComposeView.hasWindowFocus()) modMachine.resetAfterGlobalRelease()
        onDispose {
            // A floating observer may be merged into the window observer during attach.
            val current = if (observer.isAlive) observer else hostComposeView.viewTreeObserver
            current.removeOnWindowFocusChangeListener(listener)
            releaseAllModifiers()
        }
    }

    fun sendDraftToRemote(text: String, withEnter: Boolean) {
        // When sending a draft without explicit Enter (withEnter = false), strip trailing newlines
        // and send internal newlines as Shift+Enter so we ONLY type text into the remote PC input
        // box without accidentally triggering Enter / auto-submitting in chat apps.
        val body = if (withEnter) text else text.trimEnd('\r', '\n')
        val run = StringBuilder()
        for (ch in body) {
            when (ch) {
                '\r' -> Unit
                '\n' -> {
                    if (run.isNotEmpty()) currentOnSendText(run.toString())
                    run.clear()
                    if (withEnter) {
                        currentOnTapKey(Scan.ENTER)
                    } else {
                        onTapChord(Scan.SHIFT, Scan.ENTER)
                    }
                }
                '\t' -> {
                    if (run.isNotEmpty()) currentOnSendText(run.toString())
                    run.clear()
                    currentOnTapKey(Scan.TAB)
                }
                else -> run.append(ch)
            }
        }
        if (run.isNotEmpty()) currentOnSendText(run.toString())
        if (withEnter) currentOnTapKey(Scan.ENTER)
        releaseArmedModifiers()
    }

    fun sendModifierChordText(text: String) {
        modMachine.fireModifierChordText(text)
    }

    var videoContainerSize by remember { mutableStateOf(IntSize.Zero) }
    val viewport = remember { ViewportTransformState() }
    var zoomScale by viewport.zoom
    var originalPixels by remember { mutableStateOf(false) }
    var pixelGestureZoomRange by remember { mutableStateOf(false) }
    var panX by viewport.panX
    var panY by viewport.panY

    var cursorNormX by remember { mutableFloatStateOf(0.5f) }
    var cursorNormY by remember { mutableFloatStateOf(0.5f) }

    val scope = rememberCoroutineScope()

    val tapPos = remember { mutableStateOf<Offset?>(null) }
    var tapIsRight by remember { mutableStateOf(false) }
    val rippleProgress = remember { Animatable(1f) }

    fun triggerRipple(pos: Offset, isRight: Boolean = false) {
        tapPos.value = pos
        tapIsRight = isRight
        scope.launch {
            rippleProgress.snapTo(0f)
            rippleProgress.animateTo(1f, tween(210, easing = FastOutSlowInEasing))
        }
    }

    val longPressAnchor = remember { mutableStateOf<Offset?>(null) }
    val longPressProgress = remember { Animatable(0f) }
    var longPressRingJob by remember { mutableStateOf<Job?>(null) }
    fun cancelLongPressRing() {
        longPressRingJob?.cancel()
        longPressRingJob = null
        longPressAnchor.value = null
    }
    fun startLongPressRing(pos: Offset, totalMs: Long = GESTURE_LONG_PRESS_MS) {
        longPressRingJob?.cancel()
        longPressAnchor.value = pos
        longPressRingJob = scope.launch {
            longPressProgress.snapTo(0f)
            delay(GESTURE_LONG_PRESS_RING_DELAY_MS)
            longPressProgress.animateTo(
                targetValue = 1f,
                animationSpec = tween(
                    durationMillis = (totalMs - GESTURE_LONG_PRESS_RING_DELAY_MS).toInt().coerceAtLeast(1),
                    easing = LinearEasing,
                ),
            )
        }
    }

    val directHoldArmedPos = remember { mutableStateOf<Offset?>(null) }
    val directDragPos = remember { mutableStateOf<Offset?>(null) }
    val flingOnWheel by rememberUpdatedState(onWheel)
    fun startScrollFling(velocity: Float, horizontal: Boolean, carry: WheelCarry) {
        cancelScrollFling()
        if (!hostComposeView.hasWindowFocus() || modMachine.hasActiveModifier()) return
        motionJob = scope.launch {
            decayMotion(velocity, 40f) { delta ->
                val wheel = carry.add(delta)
                if (wheel != 0) flingOnWheel(wheel, horizontal)
                true
            }
        }
    }

    fun onPinchEnded() {
        if (originalPixels || zoomScale <= 1f || zoomScale > 1.04f) return
        val start = AutoFocusViewport(zoomScale, panX, panY)
        snapJob?.cancel()
        snapFinalize = {
            zoomScale = 1f
            panX = 0f
            panY = 0f
        }
        snapJob = scope.launch {
            val startNanos = withFrameNanos { it }
            do {
                val t = withFrameNanos { ((it - startNanos) / 160_000_000f).coerceAtMost(1f) }
                val remaining = (1f - t) * (1f - t) * (1f + 2f * t)
                zoomScale = 1f + (start.zoomScale - 1f) * remaining
                panX = start.panX * remaining
                panY = start.panY * remaining
            } while (t < 1f)
            snapFinalize = null
        }
    }

    // The "hold reached" buzz: a heavy click the hand clearly feels, unlike the light
    // long-press haptic some phones barely play.
    val context = LocalContext.current
    val isGamepadCompact = config.screenWidthDp < 560
    var gamepadEditing by remember { mutableStateOf(false) }
    var gamepadLayout by remember(isGamepadCompact) {
        mutableStateOf(VirtualGamepadLayoutStore.load(context, isGamepadCompact))
    }
    fun updateGamepadLayout(next: VirtualGamepadLayoutConfig) {
        gamepadLayout = next
        VirtualGamepadLayoutStore.save(context, isGamepadCompact, next)
    }

    var menuPage by remember { mutableStateOf(ControlCenterPage.Root) }
    var pendingMenuPage by remember { mutableStateOf<ControlCenterPage?>(null) }
    fun openControlCenter(page: ControlCenterPage = ControlCenterPage.Root) {
        pendingMenuPage = page
        menuPage = page
        gamepadEditing = false
        kbmEditing = false
        kbmTesting = false
        if (kbmOpen) kbmEngine.releaseAll(true)
        onMenuExpandedChange(true)
    }
    LaunchedEffect(menuExpanded) {
        if (menuExpanded) {
            menuPage = pendingMenuPage ?: ControlCenterPage.Root
            pendingMenuPage = null
            gamepadEditing = false
            kbmEditing = false
            kbmTesting = false
            if (kbmOpen) kbmEngine.releaseAll(true)
        }
    }
    LaunchedEffect(state.virtualGamepadOpen) {
        if (!state.virtualGamepadOpen) {
            gamepadEditing = false
        }
    }
    // No gamepad driver on a Mac host: never leave the virtual gamepad up there.
    LaunchedEffect(state.hostMac, state.virtualGamepadOpen) {
        if (state.hostMac && state.virtualGamepadOpen) onToggleVirtualGamepad(false)
    }
    BackHandler(enabled = menuExpanded) {
        when (menuPage) {
            ControlCenterPage.KeyboardMouseProfiles -> menuPage = ControlCenterPage.KeyboardMouse
            ControlCenterPage.Root -> onMenuExpandedChange(false)
            else -> menuPage = ControlCenterPage.Root
        }
    }
    BackHandler(enabled = gamepadEditing && !menuExpanded) {
        gamepadEditing = false
    }
    BackHandler(enabled = state.virtualGamepadOpen && gamepadLayout.pureGamepadMode && !gamepadEditing && !menuExpanded) {
        updateGamepadLayout(gamepadLayout.copy(pureGamepadMode = false))
    }


    // Set once the user touches the screen: from then on window updates from the PC no longer
    // re-frame the view or move the cursor back to the window's centre. Reset per window/monitor.
    // (A plain state, not keyed, so gesture handlers that outlive a window switch still see it.)
    val nativeMode = state.nativeMultiTouch && state.hostSupportsMultiTouch && state.touchMode == TouchMode.Direct &&
        state.sessionPhase == SessionPhase.Connected
    LaunchedEffect(
        menuExpanded, state.touchMode, nativeMode, state.currentMonitorIndex, state.virtualGamepadOpen,
        state.virtualKbmOpen, state.createDisplayOpen, state.sessionPhase,
        state.activeWindow?.hwnd, videoContainerSize,
    ) {
        cancelScrollFling()
    }
    // Removing a surface, opening the controls or changing display must end the gesture on its old target.
    val nativeInteractive = nativeMode && !menuExpanded && !state.createDisplayOpen &&
        !state.virtualKbmOpen && !kbmEditing &&
        !touchTutorialVisible && !kbTutorialVisible && !gamepadTutorialVisible
    val probeContext = state.feedbackPrefs.tapTextAutoIme && !state.hostMac &&
        state.layer == AppLayer.Fullscreen && state.sessionPhase == SessionPhase.Connected &&
        state.hasFirstFrame && !hasHardwareKeyboard && !externalMouseActive &&
        !state.remoteRelativeMouse && gameMouse?.armed != true && !state.virtualGamepadOpen &&
        !state.virtualKbmOpen && !menuExpanded && !state.createDisplayOpen && pendingKbmEnableAction == null &&
        !touchTutorialVisible && !kbTutorialVisible && !gamepadTutorialVisible && !transferScrimVisible(vm) &&
        state.hintCode != HINT_NO_DISPLAY && state.hintCode != HINT_RDP && state.hintCode != HINT_MAC_PERMISSION
    val canProbe by rememberUpdatedState {
        probeContext && hostComposeView.hasWindowFocus() &&
            lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED) &&
            !modMachine.hasActiveModifier() && !pcKeyboardOpen &&
            (morphImeMode == MorphImeMode.None || autoIme.owner != null)
    }
    DisposableEffect(
        state.activeDevice?.id,
        state.currentMonitorIndex,
        state.monitors.getOrNull(state.currentMonitorIndex)?.id,
        state.activeWindow?.hwnd,
        state.touchMode,
        nativeMode,
        state.sessionPhase,
        state.layer,
        state.virtualGamepadOpen,
        state.virtualKbmOpen,
        state.remoteRelativeMouse,
        hasHardwareKeyboard,
    ) {
        onDispose { resetAutoIme() }
    }
    LaunchedEffect(state.feedbackPrefs.tapTextAutoIme) {
        if (!state.feedbackPrefs.tapTextAutoIme) resetAutoIme(clearDismissed = true)
    }
    LaunchedEffect(probeContext) {
        // A transient menu or tutorial is not evidence that the user left a dismissed field.
        if (!probeContext) resetAutoIme(clearDismissed = false)
    }
    val currentImeTargetVisible by rememberUpdatedState(imeTargetVisible)
    LaunchedEffect(imeTargets) {
        imeTargets?.collect { event ->
            if (event.seq == 0L) {
                resetAutoIme()
            } else if (canProbe()) {
                val previous = autoIme.owner
                val acceptedInput = autoIme.receive(event.seq, event.field, SystemClock.uptimeMillis(), inputBarOpen)
                val owner = autoIme.owner
                if (owner != null && previous == null) {
                    if (owner.openedBar) barOpenedManually = false
                    inputBarOpen = true
                    pcKeyboardOpen = false
                    morphImeMode = MorphImeMode.Direct
                    imeEverShownForBar = false
                    directImeShowToken++
                } else if (acceptedInput && owner != null) {
                    if (!shouldSkipRedundantDirectImeShow(
                            imeVisible = currentImeTargetVisible,
                            hasLiveConnection = directImeView?.hasLiveConnection == true,
                        )
                    ) {
                        directImeShowToken++
                    }
                } else if (owner == null) {
                    closeAutoIme(previous)
                }
            }
        }
    }

    val touchStreamAspect = if (state.streamMeta.width > 0 && state.streamMeta.height > 0) {
        state.streamMeta.width.toDouble() / state.streamMeta.height
    } else null
    DisposableEffect(nativeInput, nativeTapTracker, nativeInteractive, state.currentMonitorIndex, touchStreamAspect, videoContainerSize) {
        onDispose {
            nativeTapTracker.cancel()
            nativeInput.cancel()
        }
    }
    var userAdjustedViewport by remember { mutableStateOf(false) }
    LaunchedEffect(nativeMode, state.activeWindow?.hwnd, state.currentMonitorIndex) {
        userAdjustedViewport = nativeMode
        if (nativeMode) {
            pixelGestureZoomRange = false
            originalPixels = false
            zoomScale = 1f
            panX = 0f
            panY = 0f
        }
    }

    fun applyInitialWindowFocus(size: IntSize) {
        if (nativeMode || size.width <= 0 || size.height <= 0) return
        if (originalPixels) {
            val sw = state.streamMeta.width
            val sh = state.streamMeta.height
            val cw = size.width.toFloat()
            val ch = size.height.toFloat()
            val scale = originalPixelZoom(cw, ch, sw, sh) ?: run {
                originalPixels = false
                pixelGestureZoomRange = false
                zoomScale = 1f
                panX = 0f
                panY = 0f
                return
            }
            zoomScale = scale
            val (x, y) = clampOriginalPan(panX, panY, cw, ch, sw, sh)
            panX = x
            panY = y
            return
        }
        if (userAdjustedViewport) {
            val (x, y) = clampPanOffset(
                panX, panY, zoomScale, size.width.toFloat(), size.height.toFloat(),
                state.streamMeta.width, state.streamMeta.height,
            )
            panX = x
            panY = y
            return
        }
        val win = state.activeWindow
        if (win == null || !win.hasBounds || win.monitor != state.currentMonitorIndex) {
            zoomScale = 1f
            panX = 0f
            panY = 0f
            return
        }
        // Use the target monitor's known pixel dimensions immediately so switching from a
        // portrait monitor to a landscape monitor (or vice versa) pre-frames the tapped window
        // BEFORE its first keyframe arrives — zero unzoomed full-desktop flash.
        val mon = state.monitors.getOrNull(win.monitor)
        val focusSw = if (mon != null && mon.width > 0 && mon.height > 0) mon.width else state.streamMeta.width
        val focusSh = if (mon != null && mon.width > 0 && mon.height > 0) mon.height else state.streamMeta.height
        val focus = computeWindowAutoFocus(
            rx = win.rx,
            ry = win.ry,
            rw = win.rw,
            rh = win.rh,
            cw = size.width.toFloat(),
            ch = size.height.toFloat(),
            sw = focusSw,
            sh = focusSh,
        )
        if (focus != null) {
            zoomScale = focus.zoomScale
            panX = focus.panX
            panY = focus.panY
            cursorNormX = (win.rx + win.rw * 0.5f).coerceIn(0f, 1f)
            cursorNormY = (win.ry + win.rh * 0.5f).coerceIn(0f, 1f)
        }
    }

    LaunchedEffect(
        state.activeWindow?.hwnd,
        state.activeWindow?.rx,
        state.activeWindow?.ry,
        state.activeWindow?.rw,
        state.activeWindow?.rh,
        state.currentMonitorIndex,
        state.monitors,
        state.streamMeta.width,
        state.streamMeta.height,
        videoContainerSize,
    ) {
        applyInitialWindowFocus(videoContainerSize)
    }

    LaunchedEffect(state.activeWindow?.hwnd) {
        val win = state.activeWindow
        if (win != null && win.hasBounds) {
            cursorNormX = (win.rx + win.rw * 0.5f).coerceIn(0f, 1f)
            cursorNormY = (win.ry + win.rh * 0.5f).coerceIn(0f, 1f)
        } else {
            cursorNormX = 0.5f
            cursorNormY = 0.5f
        }
    }

    // Dual isolated IME modes (Direct vs Draft) + independent PC Full Keyboard.
    LaunchedEffect(inputBarOpen, morphImeMode, pcKeyboardOpen) {
        if (inputBarOpen && morphImeMode != MorphImeMode.None && !pcKeyboardOpen) {
            imeEverShownForBar = false
        }
        if (!inputBarOpen) {
            val hadIme = morphImeMode != MorphImeMode.None ||
                directImeView?.hasFocus() == true ||
                draftEditText?.hasFocus() == true
            pcKeyboardOpen = false
            morphImeMode = MorphImeMode.None
            if (hadIme) {
                hideAllIme()
            }
            releaseAllModifiers()
        }
    }

    // Synchronized 1-step dismiss: when the user hides the Android System IME (Back key or IME hide button)
    // while in Direct or Draft mode, collapse both the IME and Level-2/3 capsule immediately on frame 0.
    LaunchedEffect(imeTargetVisible, inputBarOpen, morphImeMode, hasHardwareKeyboard) {
        if (!inputBarOpen || morphImeMode == MorphImeMode.None || hasHardwareKeyboard) return@LaunchedEffect
        if (imeTargetVisible) {
            imeEverShownForBar = true
        } else if (imeEverShownForBar) {
            if (inputBarOpen && morphImeMode != MorphImeMode.None && !currentImeTargetVisible) {
                closeInputBar()
            }
        }
    }

    // Back dismisses the input bar and system IME / PC keyboard in one step back to Level-1 capsule.
    BackHandler(enabled = inputBarOpen && !menuExpanded) {
        closeInputBar()
    }

    LaunchedEffect(lastCapsuleTouchMs, menuExpanded, inputBarOpen) {
        if (menuExpanded || inputBarOpen) {
            capsuleDimmed = false
        } else {
            // Wake only for a fresh capsule tap; touching the remote screen immediately dims/tucks it away.
            if (System.currentTimeMillis() - lastCapsuleTouchMs < 400L) capsuleDimmed = false
            delay(3_500L)
            capsuleDimmed = true
        }
    }

    val capsuleAlphaState = animateFloatAsState(
        targetValue = if (capsuleDimmed && !menuExpanded && !inputBarOpen) 0.62f else 1f,
        animationSpec = tween(220),
        label = "capsuleAlpha",
    )
    // Keep capsule size steady between active & dimmed states to avoid jarring layout jitter.
    val capsuleGrow = 1f
    fun grow(small: Float, big: Float) = small + (big - small) * capsuleGrow

    var pcKbHeightPx by remember { mutableIntStateOf(0) }
    var videoCoords by remember { mutableStateOf<LayoutCoordinates?>(null) }
    var barInVideo by remember { mutableStateOf<Rect?>(null) }

    // Unified viewport lift for both System IME (Direct mode) and built-in PC Full Keyboard:
    // - Draft box typing does not violently jump the remote desktop.
    // - Only lifts when the focused cursor is actually covered by the bottom keyboard.
    // - Move only as far as needed, accounting for the top MorphKeyBar.
    val liftMarginPx = with(density) { 20.dp.toPx() }
    var lastDirectLiftAnchor by remember { mutableStateOf<Offset?>(null) }
    LaunchedEffect(morphImeMode, imeHasBottom) {
        if (morphImeMode == MorphImeMode.Direct) {
            snapshotFlow {
                autoIme.owner?.anchor ?: Offset(
                    if (state.touchMode == TouchMode.Direct) lastTapNormX else cursorNormX,
                    if (state.touchMode == TouchMode.Direct) lastTapNormY else cursorNormY,
                )
            }.collect { lastDirectLiftAnchor = it }
        } else if (!imeHasBottom) {
            lastDirectLiftAnchor = null
        }
    }
    val rawImeLiftY = remember(
        imeInsets, density,
        liftMarginPx,
        state.touchMode,
        state.streamMeta.width,
        state.streamMeta.height,
    ) {
        derivedStateOf {
            val imeCovered = if (morphImeMode == MorphImeMode.Direct ||
                (morphImeMode == MorphImeMode.None && lastDirectLiftAnchor != null)
            ) imeInsets.getBottom(density) else 0
            val coveredPx = maxOf(
                imeCovered,
                if (pcKeyboardOpen) pcKbHeightPx else 0,
            )
            val bar = barInVideo.takeIf { inputBarOpen }
            if ((coveredPx <= 0 && bar == null) || videoContainerSize.height <= 0) {
                0f
            } else {
                val anchor = lastDirectLiftAnchor
                val focusNormX = anchor?.x ?: if (state.touchMode == TouchMode.Direct) lastTapNormX else cursorNormX
                val focusNormY = anchor?.y ?: if (state.touchMode == TouchMode.Direct) lastTapNormY else cursorNormY
                val ch = videoContainerSize.height.toFloat()
                val curScreen = mapStreamToScreen(
                    nx = focusNormX,
                    ny = focusNormY,
                    cw = videoContainerSize.width.toFloat(),
                    ch = ch,
                    sw = state.streamMeta.width,
                    sh = state.streamMeta.height,
                    scale = zoomScale,
                    px = panX,
                    py = panY,
                    originalPixels = originalPixels,
                )
                curScreen?.let { imeViewportShift(it, ch, bar, coveredPx, liftMarginPx) } ?: 0f
            }
        }
    }
    // Insets already animate. Sample their current position during placement and input mapping.
    val imeLift by rememberUpdatedState(rawImeLiftY)

    val currentState by rememberUpdatedState(state)
    val currentMenuExpanded by rememberUpdatedState(menuExpanded)
    val currentOnMenuExpandedChange by rememberUpdatedState(onMenuExpandedChange)
    val touchTrackpad = state.touchMode == TouchMode.Trackpad && !externalMouseActive
    // Absolute moves also come from hardware mice, so only override Hidden on genuine touch trackpad motion.
    var trackpadMoved by remember { mutableStateOf(false) }
    LaunchedEffect(cursorVisible, cursorHiddenSeq, touchTrackpad, gameMouse?.armed) {
        trackpadMoved = false
    }
    var heldMouseButtons by remember { mutableStateOf(0) }
    val currentOnMouseMove by rememberUpdatedState(onMouseMove)
    val currentOnMouseButton by rememberUpdatedState { btn: Int, down: Boolean ->
        val bit = 1 shl (btn.coerceIn(0, 4))
        heldMouseButtons = if (down) heldMouseButtons or bit else heldMouseButtons and bit.inv()
        if (down) {
            discardBeforeRemoteClick()
            modMachine.promoteHeldModifiersForChord()
        }
        onMouseButton(btn, down)
    }
    val sendImeUp by rememberUpdatedState(onImeTapUp)
    val sendImeProbe by rememberUpdatedState(onImeProbe)
    val currentOnPen by rememberUpdatedState(onPen)
    val currentOnWheel by rememberUpdatedState { delta: Int, horizontal: Boolean ->
        modMachine.promoteHeldModifiersForChord()
        onWheel(delta, horizontal)
    }

    // IMPORTANT: Always compute panY + imeLiftY inside a function reading Compose MutableState/State
    // directly rather than capturing a stale local `val` into `pointerInput` closures!
    fun liveEffectivePanY(): Float = panY + imeLift.value

    val doubleTapMaxDistPx = with(density) { 44.dp.toPx() }
    val autoPanMarginPx = with(density) { 28.dp.toPx() }
    val edgeMarginPx = with(density) { 48.dp.toPx() }
    val edgeMaxStepPx = with(density) { 14.dp.toPx() }

    fun liveStreamToScreen(nx: Float, ny: Float): Offset? = mapStreamToScreen(
        nx = nx,
        ny = ny,
        cw = videoContainerSize.width.toFloat(),
        ch = videoContainerSize.height.toFloat(),
        sw = currentState.streamMeta.width,
        sh = currentState.streamMeta.height,
        scale = zoomScale,
        px = panX,
        py = liveEffectivePanY(),
        originalPixels = originalPixels,
    )

    fun liveMapToStream(offset: Offset, clamp: Boolean = true): Pair<Float, Float>? {
        val size = videoContainerSize
        val meta = currentState.streamMeta
        if (originalPixels) {
            // Do not send input against new metadata while the old monitor is still being shown.
            val frame = gameMouseHost?.presentedPixels ?: return null
            if (!frame.matches(size.width, size.height, meta.width, meta.height)) return null
            return frame.toStream(offset.x, offset.y, clamp)
        }
        return mapScreenToStream(offset, size.width.toFloat(), size.height.toFloat(),
            meta.width, meta.height, zoomScale, panX, liveEffectivePanY(), clamp)
    }

    fun liveClampPan(px: Float, py: Float, scale: Float): Pair<Float, Float> {
        val cw = videoContainerSize.width.toFloat()
        val ch = videoContainerSize.height.toFloat()
        val sw = currentState.streamMeta.width
        val sh = currentState.streamMeta.height
        if (originalPixels) {
            return clampOriginalPan(px, py, cw, ch, sw, sh)
        }
        return clampPanOffset(px, py, scale, cw, ch, sw, sh)
    }

    fun liveAutoPanForCursor(nx: Float, ny: Float) {
        if (zoomScale <= 1.02f) return
        val pos = liveStreamToScreen(nx, ny) ?: return
        val cw = videoContainerSize.width.toFloat()
        val ch = videoContainerSize.height.toFloat()
        var nextPanX = panX
        var nextPanY = panY
        if (pos.x < autoPanMarginPx) nextPanX += (autoPanMarginPx - pos.x)
        else if (pos.x > cw - autoPanMarginPx) nextPanX -= (pos.x - (cw - autoPanMarginPx))
        if (pos.y < autoPanMarginPx) nextPanY += (autoPanMarginPx - pos.y)
        else if (pos.y > ch - autoPanMarginPx) nextPanY -= (pos.y - (ch - autoPanMarginPx))
        if (nextPanX != panX || nextPanY != panY) {
            val (cx, cy) = liveClampPan(nextPanX, nextPanY, zoomScale)
            panX = cx
            panY = cy
        }
    }

    fun applyVentoTrackpadDelta(dx: Float, dy: Float, dtMs: Float, sendNow: (Float, Float) -> Unit) {
        val st = currentState
        val sw = st.streamMeta.width.coerceAtLeast(1).toFloat()
        val sh = st.streamMeta.height.coerceAtLeast(1).toFloat()
        val cw = videoContainerSize.width.toFloat().coerceAtLeast(1f)
        val ch = videoContainerSize.height.toFloat().coerceAtLeast(1f)
        val (vidW, vidH) = computeVideoRect(cw, ch, sw.toInt(), sh.toInt()) ?: (cw to ch)
        val effW = (vidW * zoomScale).coerceAtLeast(1f)
        val effH = (vidH * zoomScale).coerceAtLeast(1f)

        val distPx = hypot(dx, dy)
        val speedDpPerMs = (distPx / density.density) / dtMs.coerceAtLeast(1f)
        // Vento-inspired nonlinear micro-precision curve:
        // slow precision (0.45x) -> comfortable mid (1.15x) -> fast flick (2.45x)
        var curveGain = when {
            speedDpPerMs < 0.16f -> 0.45f + (speedDpPerMs / 0.16f) * 0.35f
            speedDpPerMs < 0.55f -> 0.80f + ((speedDpPerMs - 0.16f) / 0.39f) * 0.65f
            else -> (1.45f + (speedDpPerMs - 0.55f) * 1.15f).coerceAtMost(2.45f)
        }
        // Hover Assist: gentle magnetic damping over interactive links, resize handles & text fields
        val curVisual = vm.cursorVisual.value
        if ((curVisual.cursorMetaKind == 1 || curVisual.cursorMetaKind == 2) && speedDpPerMs < 0.28f) {
            curveGain *= 0.78f
        }

        // Isotropic physical scaling: identical thumb travel moves identical Windows pixels on X & Y
        val winPxPerScreenPx = minOf(sw / effW, sh / effH)
        val step = 1.15f * curveGain * winPxPerScreenPx
        val nextX = (cursorNormX + dx * step / sw).coerceIn(0f, 1f)
        val nextY = (cursorNormY + dy * step / sh).coerceIn(0f, 1f)
        cursorNormX = nextX
        cursorNormY = nextY
        if (st.touchMode == TouchMode.Trackpad && !externalMouseActive && !curVisual.cursorVisible && gameMouse?.armed != true) {
            vm.trackpadRevealedCursor()
            trackpadMoved = true
        }
        liveAutoPanForCursor(nextX, nextY)
        sendNow(nextX, nextY)
    }

    fun recoverTrackpadCursor(beforeWheel: Boolean) {
        val st = currentState
        if (st.touchMode != TouchMode.Trackpad || externalMouseActive || gameMouse?.armed == true || heldMouseButtons != 0) return
        val (x, y) = offscreenCursorCenter(
            hostCursor.value, cursorNormX, cursorNormY, videoContainerSize, st.streamMeta,
            zoomScale, panX, liveEffectivePanY(), originalPixels,
        ) ?: return
        cursorNormX = x
        cursorNormY = y
        // Moves and clicks send their own position. Never send a move while a deferred tap can still be cancelled.
        if (beforeWheel) currentOnMouseMove(x, y)
    }

    fun applyLocalPinchPan(
        centroid: Offset,
        prevCentroid: Offset,
        span: Float,
        prevSpan: Float,
        recenterCursor: Boolean,
        previousLift: Float,
    ) {
        val cw = videoContainerSize.width.toFloat()
        val ch = videoContainerSize.height.toFloat()
        val sw = currentState.streamMeta.width
        val sh = currentState.streamMeta.height
        val step = if (originalPixels) {
            val result = originalGestureStep(panX, panY, prevCentroid, centroid, prevSpan, span,
                cw, ch, sw, sh, density.density, previousLift, imeLift.value) ?: return
            originalPixels = result.originalPixels
            pixelGestureZoomRange = true
            result.viewport
        } else {
            computePinchPanStep(zoomScale, panX, panY, prevCentroid, centroid, prevSpan, span,
                cw, ch, sw, sh, density.density, previousLift, imeLift.value,
                pixelZoomAnchor = if (pixelGestureZoomRange) originalPixelZoom(cw, ch, sw, sh) ?: 1f else 1f)
        }
        userAdjustedViewport = true
        zoomScale = step.zoomScale
        panX = step.panX
        panY = step.panY
        if (recenterCursor) recoverTrackpadCursor(beforeWheel = true)
    }

    fun applyLocalPan(dx: Float, dy: Float) {
        if (zoomScale <= 1f) return
        userAdjustedViewport = true
        val (cxPan, cyPan) = liveClampPan(panX + dx, panY + dy, zoomScale)
        panX = cxPan
        panY = cyPan
    }

    fun startPanFling(velocity: Offset) {
        cancelScrollFling()
        val speed = velocity.getDistance()
        val direction = velocity / speed
        motionJob = scope.launch {
            decayMotion(speed, 20f * density.density) { distance ->
                val x = panX
                val y = panY
                applyLocalPan(direction.x * distance, direction.y * distance)
                x != panX || y != panY
            }
        }
    }

    fun computeEdgeAutoPanTarget(pos: Offset): Pair<Float, Float>? {
        if (zoomScale <= 1.02f) return null
        val cw = videoContainerSize.width.toFloat()
        val ch = videoContainerSize.height.toFloat()
        if (cw <= 0f || ch <= 0f) return null
        fun step(v: Float, size: Float): Float = when {
            v < edgeMarginPx -> edgeMaxStepPx * (1f - v.coerceAtLeast(0f) / edgeMarginPx)
            v > size - edgeMarginPx -> -edgeMaxStepPx * (1f - (size - v).coerceAtLeast(0f) / edgeMarginPx)
            else -> 0f
        }
        val dx = step(pos.x, cw)
        val dy = step(pos.y, ch)
        if (dx == 0f && dy == 0f) return null
        val (nx, ny) = liveClampPan(panX + dx, panY + dy, zoomScale)
        if (nx == panX && ny == panY) return null
        return nx to ny
    }

    /**
     * While selecting with a finger near the screen edge, slides the zoomed picture that way so
     * the selection can go past what is visible. True when the picture moved.
     */
    fun edgeAutoPan(pos: Offset): Boolean {
        val (nx, ny) = computeEdgeAutoPanTarget(pos) ?: return false
        userAdjustedViewport = true
        panX = nx
        panY = ny
        return true
    }

    val currentHandleThreeFingerKeyboard by rememberUpdatedState { handleThreeFingerKeyboard() }
    val gestureBridge = remember(scope, density, context, doubleTapMaxDistPx, hostCursor) {
        FullscreenGestureBridge(
            scope = scope,
            density = density,
            haptic = { _, isDirect ->
                val level = if (isDirect) currentState.feedbackPrefs.directHaptic
                else currentState.feedbackPrefs.trackpadHaptic
                playTouchHaptic(context, level)
            },
            doubleTapMaxDistPx = doubleTapMaxDistPx,
            zoomScale = { zoomScale },
            imeLiftY = { imeLift.value },
            recoverTrackpadCursor = ::recoverTrackpadCursor,
            onPinchEnded = ::onPinchEnded,
            onPanFling = ::startPanFling,
            hostCursor = hostCursor,
            currentState = { currentState },
            imeGesture = { autoIme.interaction.takeIf { canProbe() } },
            onConfirmedTapUp = { gesture, anchor ->
                if (canProbe() && autoIme.confirm(gesture, anchor, SystemClock.uptimeMillis(), sendImeUp)) {
                    heldMouseButtons = heldMouseButtons and 1.inv()
                } else currentOnMouseButton(0, false)
            },
            currentMenuExpanded = { currentMenuExpanded },
            onMenuExpandedChange = { currentOnMenuExpandedChange(it) },
            onExternalMouseActiveChange = { externalMouseActive = it },
            onCapsuleDimmed = { capsuleDimmed = true },
            onUserAdjustedViewport = { userAdjustedViewport = true },
            cursorNormX = { cursorNormX },
            cursorNormY = { cursorNormY },
            setCursorNorm = { x, y ->
                cursorNormX = x
                cursorNormY = y
            },
            setLastTapNorm = { x, y ->
                lastTapNormX = x
                lastTapNormY = y
            },
            liveStreamToScreen = ::liveStreamToScreen,
            liveMapToStream = ::liveMapToStream,
            applyVentoTrackpadDelta = ::applyVentoTrackpadDelta,
            applyLocalPinchPan = ::applyLocalPinchPan,
            applyLocalPan = ::applyLocalPan,
            computeEdgeAutoPanTarget = ::computeEdgeAutoPanTarget,
            edgeAutoPan = ::edgeAutoPan,
            onCancelScrollFling = ::cancelScrollFling,
            onStartScrollFling = ::startScrollFling,
            onCancelLongPressRing = ::cancelLongPressRing,
            onStartLongPressRing = ::startLongPressRing,
            onDirectHoldArmedPos = { directHoldArmedPos.value = it },
            onDirectDragPos = { directDragPos.value = it },
            triggerRipple = ::triggerRipple,
            onMouseMove = { nx, ny -> currentOnMouseMove(nx, ny) },
            onMouseButton = { btn, down -> currentOnMouseButton(btn, down) },
            onPen = { kind, nx, ny, pressure, tiltX, tiltY, flags ->
                if (kind == 1) discardBeforeRemoteClick()
                currentOnPen(kind, nx, ny, pressure, tiltX, tiltY, flags)
            },
            onWheel = { delta, horiz -> currentOnWheel(delta, horiz) },
            onReleaseModifiers = ::releaseArmedModifiers,
            onToggleKeyboard = { currentHandleThreeFingerKeyboard() },
        )
    }

    val mouseCursor = gameMouseCursor(
        gameMouse?.armed == true,
        state.remoteRelativeMouse,
        gameMouse?.absoluteFallback == true,
        cursorVisible,
        touchTrackpad,
        trackpadMoved,
    )
    val hostToScreen = if (videoContainerSize.width > 0 && videoContainerSize.height > 0) {
        hostDesktopToScreenScale(
            cw = videoContainerSize.width.toFloat(),
            ch = videoContainerSize.height.toFloat(),
            sw = state.streamMeta.width,
            sh = state.streamMeta.height,
            monitor = state.monitors.getOrNull(state.currentMonitorIndex),
            zoom = 1f,
        )
    } else {
        0f
    }

    val mouseToRemote = state.hintCode != HINT_NO_DISPLAY &&
        state.hintCode != HINT_RDP &&
        state.hintCode != HINT_MAC_PERMISSION &&
        !menuExpanded && !kbmEditing && !gamepadEditing && !inputBarOpen &&
        !state.createDisplayOpen && !touchTutorialVisible && !kbTutorialVisible &&
        !gamepadTutorialVisible && gameMouse?.armed != true
    val currentMouseToRemote by rememberUpdatedState(mouseToRemote)
    val hardwareKeyToRemote = !menuExpanded && !state.createDisplayOpen && !kbmEditing && !gamepadEditing &&
        !touchTutorialVisible && !kbTutorialVisible && !gamepadTutorialVisible &&
        !transferScrimVisible(vm) && pendingKbmEnableAction == null &&
        morphImeMode != MorphImeMode.Draft
    val currentHardwareKeyToRemote by rememberUpdatedState(hardwareKeyToRemote)
    DisposableEffect(onRegisterHardwareKeyGate) {
        onRegisterHardwareKeyGate { currentHardwareKeyToRemote }
        onDispose { onRegisterHardwareKeyGate(null) }
    }
    LaunchedEffect(mouseToRemote) {
        if (!mouseToRemote && gameMouse?.armed != true) {
            externalMouseState.releaseAll(currentOnMouseButton)
        }
    }

    DisposableEffect(externalMouseState) {
        onDispose {
            externalMouseState.releaseAll(currentOnMouseButton)
        }
    }

    var lastCancelTapSignal by remember { mutableIntStateOf(cancelTapSignal) }
    LaunchedEffect(cancelTapSignal) {
        if (cancelTapSignal != lastCancelTapSignal) {
            lastCancelTapSignal = cancelTapSignal
            cancelPendingTapAction.value?.invoke()
        }
    }

    var rootSizePx by remember { mutableStateOf(IntSize.Zero) }
    FullscreenPointerHoverBox(
        vm = vm,
        hostToScreen = hostToScreen,
        mouseToRemote = mouseToRemote,
        mouseCursor = mouseCursor,
        modifier = Modifier
            .fillMaxSize()
            .externalMousePointerInput(externalMouseState, gameMouse, gestureBridge) { currentMouseToRemote }
            .onSizeChanged { rootSizePx = it },
    ) {
        // Fullscreen Edge-to-Edge Canvas (unified across portrait, landscape, and tablet)
        Box(
            modifier = Modifier
                .fillMaxSize()
                .onGloballyPositioned { videoCoords = it }
                .onSizeChanged { newSize ->
                    videoContainerSize = newSize
                    applyInitialWindowFocus(newSize)
                },
        ) {
            ViewportVideoSurface(
                streamWidth = state.streamMeta.width,
                streamHeight = state.streamMeta.height,
                onSurfaceReady = onSurfaceReady,
                onSurfaceDestroyed = onSurfaceDestroyed,
                onVideoViewChanged = { view ->
                    if (view == null) gameMouseHost?.let { gameMouse?.detachHost(it) }
                    else gameMouse?.attachHost(view)
                    gameMouseHost = view
                },
                readViewport = { AutoFocusViewport(zoomScale, panX, liveEffectivePanY()) },
                originalPixels = originalPixels,
                cornerRadius = 0.dp,
                modifier = Modifier.fillMaxSize(),
            )
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .then(
                        if (nativeInteractive) {
                            Modifier.pointerInteropFilter { ev ->
                                val action = ev.actionMasked
                                val downNorm = if (action == MotionEvent.ACTION_DOWN) {
                                    liveMapToStream(Offset(ev.x, ev.y), false)
                                } else {
                                    null
                                }
                                when (action) {
                                    MotionEvent.ACTION_DOWN -> {
                                        val modMask = KeyEvent.META_ALT_MASK or KeyEvent.META_CTRL_MASK or
                                            KeyEvent.META_META_MASK or KeyEvent.META_SHIFT_MASK
                                        nativeTapTracker.onDown(
                                            x = ev.x,
                                            y = ev.y,
                                            timeMs = ev.eventTime,
                                            pointerCount = ev.pointerCount,
                                            isFinger = ev.isFromSource(InputDevice.SOURCE_TOUCHSCREEN) &&
                                                ev.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER,
                                            hasModifiers = (ev.metaState and modMask) != 0,
                                            norm = downNorm,
                                            gesture = gestureBridge.imeGesture(),
                                        )
                                    }
                                    MotionEvent.ACTION_MOVE -> nativeTapTracker.onMove(ev.x, ev.y, ev.pointerCount)
                                    MotionEvent.ACTION_UP -> Unit
                                    else -> nativeTapTracker.cancel()
                                }
                                val handled = nativeInput.motion(ev, ::liveMapToStream)
                                if (handled) {
                                    if (action == MotionEvent.ACTION_DOWN && downNorm != null) {
                                        gestureBridge.onCapsuleDimmed()
                                    } else if (action == MotionEvent.ACTION_UP) {
                                        val canceled = Build.VERSION.SDK_INT >= 33 &&
                                            (ev.flags and MotionEvent.FLAG_CANCELED) != 0
                                        if (canceled) {
                                            nativeTapTracker.cancel()
                                        } else {
                                            val tap = nativeTapTracker.onUp(
                                                x = ev.x,
                                                y = ev.y,
                                                timeMs = ev.eventTime,
                                                pointerCount = ev.pointerCount,
                                                norm = liveMapToStream(Offset(ev.x, ev.y), true),
                                            )
                                            if (tap != null) {
                                                lastTapNormX = tap.norm.x
                                                lastTapNormY = tap.norm.y
                                                if (canProbe()) {
                                                    autoIme.confirm(tap.gesture, tap.norm, SystemClock.uptimeMillis()) {
                                                        sendImeProbe(tap.norm.x, tap.norm.y)
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    nativeTapTracker.cancel()
                                }
                                handled
                            }
                        } else {
                            Modifier
                        },
                    )
                    .trackpadGestureInput(
                        allowDirectMultiTouch = true,
                        nativeInteractive = nativeInteractive,
                        bridge = gestureBridge,
                        cancelPendingTapAction = cancelPendingTapAction,
                    ),
            ) {
                // Virtual KBM overlay lives inside the gesture Box so externalMousePointerInput
                // (Initial pass) handles physical mice on the ancestor, while unconsumed touches
                // (PASSTHROUGH / MMO tap / unlocked cursor) propagate cleanly to trackpadGestureInput.
                if (kbmOpen && !kbmEditing && (!menuExpanded || kbmOpacityPreview != null)) {
                    VirtualKbmOverlay(
                        profile = previewKbmProfile,
                        engine = kbmEngine,
                        strings = s.kbmStrings,
                        isEditing = false,
                        isTesting = false,
                        isPortrait = isPortrait,
                        pillPos = kbmPillPositions.forOrientation(isPortrait),
                        onSavePillPos = { onSaveKbmPillPos(isPortrait, it) },
                        capsuleAtTopCenter = capsuleAtTopCenterState.value,
                        onReleaseTimers = { kbmTimers.cancelAll() },
                        modifier = Modifier.fillMaxSize(),
                    )
                }
            }
            ViewportZoom(viewport.zoom) { scale ->
                FullscreenCursorOverlay(
                    mouseCursor = mouseCursor,
                    state = state,
                    cursorVisualFlow = vm.cursorVisual,
                    externalMouseActive = externalMouseActive,
                    hostCursor = hostCursor,
                    videoContainerSize = videoContainerSize,
                    zoomScale = scale,
                    cursorNormX = { cursorNormX },
                    cursorNormY = { cursorNormY },
                    liveStreamToScreen = ::liveStreamToScreen,
                )
            }
            FullscreenTapRippleOverlay(
                touchMode = state.touchMode,
                tapPos = tapPos,
                tapIsRight = tapIsRight,
                rippleProgress = rippleProgress,
                longPressAnchor = longPressAnchor,
                longPressProgress = longPressProgress,
                directHoldArmedPos = directHoldArmedPos,
                directDragPos = directDragPos,
            )

            if (state.hintCode == HINT_NO_DISPLAY) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .background(Color(0xCC0B0C10)),
                    contentAlignment = Alignment.Center,
                ) {
                    if (state.hostMac) {
                        MacNoDisplayHintContent(compact = false)
                    } else {
                        NoDisplayHintContent(
                            vdriverStatus = state.vdriverStatus,
                            vdriverError = state.vdriverError,
                            compact = false,
                            onInstallDriver = onInstallVirtualDisplayDriver,
                            onOpenCreate = onOpenCreateVirtualDisplay,
                        )
                    }
                }
            } else if (state.hintCode == HINT_RDP || state.hintCode == HINT_MAC_PERMISSION) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .background(Color(0xCC0B0C10)),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = state.hintMessage.ifBlank { "对方正处于 Windows 远程桌面 (RDP) 会话中，断开 RDP 后画面会自动恢复" },
                        color = Color(0xFFFFC865),
                        fontSize = 14.sp,
                        fontWeight = FontWeight.Medium,
                        textAlign = TextAlign.Center,
                        modifier = Modifier
                            .widthIn(max = 420.dp)
                            .padding(horizontal = 24.dp),
                    )
                }
            }
        }

        // Optional lightweight live FPS + RTT HUD badge in Fullscreen (never intercepts touch)
        if (state.quality.showStatsHud && !kbmEditing) {
            StatsHudBadge(liveStats, Modifier.align(Alignment.TopStart), vpnActive = state.proxyVpnActive)
        }

        // Virtual Gamepad overlay: sits ABOVE the remote video canvas so lockTouch / pureGamepadMode
        // shields & black OLED backdrop cover only the video canvas, and BELOW the floating capsule /
        // Control Center so controls are never blocked or hidden.
        AnimatedVisibility(
            visible = state.virtualGamepadOpen && !menuExpanded && !state.hostMac,
            enter = fadeIn(tween(160)),
            exit = fadeOut(tween(130)),
            modifier = Modifier.fillMaxSize(),
        ) {
            VirtualGamepadOverlay(
                onStateChange = onVirtualGamepadState,
                editing = gamepadEditing,
                onEditingChange = { gamepadEditing = it },
                layout = gamepadLayout,
                onLayoutChange = { updateGamepadLayout(it) },
            )
        }

        AnimatedVisibility(
            visible = state.virtualKbmOpen && kbmEditing && !menuExpanded,
            enter = fadeIn(tween(160)),
            exit = fadeOut(tween(130)),
            modifier = Modifier.fillMaxSize(),
        ) {
            VirtualKbmEditor(
                profile = activeKbmProfile,
                isPortrait = isPortrait,
                isTesting = kbmTesting,
                strings = s.kbmStrings,
                pillPos = kbmPillPositions.forOrientation(isPortrait),
                onSavePillPos = { onSaveKbmPillPos(isPortrait, it) },
                capsuleAtTopCenter = capsuleAtTopCenterState.value,
                onToggleTest = { kbmTesting = !kbmTesting },
                onDone = { controls ->
                    onSaveKbmLayout(isPortrait, controls)
                    kbmTesting = false
                    kbmEditing = false
                },
                onCancel = {
                    kbmTesting = false
                    kbmEditing = false
                },
                modifier = Modifier.fillMaxSize(),
            )
        }

        // Tap-outside scrim for floating menu
        if (menuExpanded) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) {
                        capsuleDimmed = true
                        onMenuExpandedChange(false)
                    },
            )
        }

        val capCfg = LocalConfiguration.current
        val capLandscape = capCfg.orientation == Configuration.ORIENTATION_LANDSCAPE
        val fallbackScreenW = with(density) { capCfg.screenWidthDp.dp.toPx() }
        val fallbackScreenH = with(density) { capCfg.screenHeightDp.dp.toPx() }
        val screenW = (if (rootSizePx.width > 0) rootSizePx.width.toFloat() else fallbackScreenW).coerceAtLeast(1f)
        val screenH = (if (rootSizePx.height > 0) rootSizePx.height.toFloat() else fallbackScreenH).coerceAtLeast(1f)
        val edgePadPx = with(density) { 2.dp.toPx() }
        val topSafePx = maxOf(
            WindowInsets.statusBars.getTop(density).toFloat(),
            WindowInsets.displayCutout.getTop(density).toFloat(),
            with(density) { 3.dp.toPx() },
        )
        val bottomSafePx = maxOf(
            WindowInsets.navigationBars.getBottom(density).toFloat(),
            WindowInsets.displayCutout.getBottom(density).toFloat(),
            with(density) { 4.dp.toPx() },
        )
        var edgeAutoHide by remember(context) {
            mutableStateOf(CapsuleLayoutStore.isEdgeAutoHide(context))
        }
        val previewMorphBar = menuExpanded && menuPage == ControlCenterPage.KeyboardShortcuts
        val popoverTopPadDpState = remember { mutableStateOf(52.dp) }
        val popoverTopPadding = remember {
            object : PaddingValues by PaddingValues(0.dp) {
                override fun calculateTopPadding(): Dp = popoverTopPadDpState.value
            }
        }

        if (!kbmEditing) {
            ViewportZoom(viewport.badgeZoom) { scale ->
                FullscreenCapsuleOverlay(
                    state = state,
                    screenW = screenW,
                    screenH = screenH,
                    edgePadPx = edgePadPx,
                    topSafePx = topSafePx,
                    bottomSafePx = bottomSafePx,
                    capsuleAlphaState = capsuleAlphaState,
                    capsuleGrow = capsuleGrow,
                    capsuleDimmed = capsuleDimmed,
                    edgeAutoHide = edgeAutoHide,
                    menuExpanded = menuExpanded,
                    menuPage = menuPage,
                    inputBarOpen = inputBarOpen,
                    previewMorphBar = previewMorphBar,
                    zoomScale = scale,
                    hasUnsentDraft = kbDraftText.isNotEmpty(),
                    popoverTopPadDpState = popoverTopPadDpState,
                    capsuleAtTopCenterState = capsuleAtTopCenterState,
                    onTouchCapsule = {
                        cancelScrollFling()
                        cancelTapSignal++
                        lastCapsuleTouchMs = System.currentTimeMillis()
                    },
                    onUndimCapsule = {
                        cancelScrollFling()
                        cancelTapSignal++
                        lastCapsuleTouchMs = System.currentTimeMillis()
                        capsuleDimmed = false
                    },
                    onReturnToHub = onReturnToHub,
                    onSetTouchMode = { mode ->
                        cancelScrollFling()
                        cancelTapSignal++
                        onSetTouchMode(mode)
                    },
                    onShowToast = onShowToast,
                    onResetZoom = {
                        originalPixels = false
                        pixelGestureZoomRange = false
                        userAdjustedViewport = true
                        zoomScale = 1f
                        panX = 0f
                        panY = 0f
                    },
                    onToggleKeyboard = ::toggleKeyboard,
                    onToggleOrientation = onToggleOrientation,
                    onMenuExpandedChange = onMenuExpandedChange,
                    onOpenControlCenter = ::openControlCenter,
                )
            }
        }

        // Non-blocking elevated-window warning pill (pointer-passthrough; video & input stay active)
        AnimatedVisibility(
            visible = state.hintCode == HINT_ELEVATED && state.hintMessage.isNotBlank() && !kbmEditing && !gamepadEditing && !menuExpanded && !inputBarOpen,
            enter = fadeIn(tween(160)),
            exit = fadeOut(tween(130)),
            modifier = Modifier
                .align(Alignment.TopCenter)
                .padding(popoverTopPadding)
                .padding(horizontal = 16.dp),
        ) {
            Box(
                modifier = Modifier
                    .widthIn(max = 460.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(Color(0xD91A1610))
                    .border(0.75.dp, Color(0x80FFC865), RoundedCornerShape(999.dp))
                    .padding(horizontal = 14.dp, vertical = 7.dp),
            ) {
                Text(
                    text = state.hintMessage,
                    color = Color(0xFFFFD480),
                    fontSize = 12.sp,
                    lineHeight = 16.sp,
                    fontWeight = FontWeight.Medium,
                    textAlign = TextAlign.Center,
                )
            }
        }

        // Apple Control Center 1+4 Unified Popover Menu (dynamically clears the top capsule or live keyboard preview)
        AnimatedVisibility(
            visibleState = menuTransitionState,
            enter = fadeIn(tween(150)) + scaleIn(
                initialScale = 0.92f,
                transformOrigin = TransformOrigin(0.5f, 0f),
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMedium,
                ),
            ),
            exit = fadeOut(tween(120)) + scaleOut(
                targetScale = 0.94f,
                transformOrigin = TransformOrigin(0.5f, 0f),
            ),
            modifier = Modifier
                .align(Alignment.TopCenter)
                .navigationBarsPadding()
                .padding(popoverTopPadding)
                .padding(start = 12.dp, end = 12.dp, bottom = 12.dp),
        ) {
            FullscreenControlCenterPopover(
                state = state,
                liveStats = liveStats,
                menuPage = menuPage,
                onCaptureMouse = if (!gameMouseAvailable) null else ({
                    gameMouseNoticeShown = false
                    pendingManualMouseCapture = true
                    onMenuExpandedChange(false)
                }),
                onNavigate = { menuPage = it },
                gamepadLayout = gamepadLayout,
                onGamepadLayoutChange = { updateGamepadLayout(it) },
                onSelectMonitor = { idx ->
                    onSelectMonitor(idx)
                },
                onOpenCreateVirtualDisplay = {
                    onMenuExpandedChange(false)
                    onOpenCreateVirtualDisplay()
                },
                onCloseVirtualDisplay = onCloseVirtualDisplay,
                onSetMonitorDpi = onSetMonitorDpi,
                onToggleRememberMonitorDpi = onToggleRememberMonitorDpi,
                onUpdateQuality = onUpdateQuality,
                displayScaleSelection = displayScaleSelection(originalPixels, zoomScale, panX, panY),
                onSetOriginalPixels = if (nativeMode || originalPixelZoom(
                        videoContainerSize.width.toFloat(), videoContainerSize.height.toFloat(),
                        state.streamMeta.width, state.streamMeta.height,
                    ) == null) null else { enabled ->
                    cancelScrollFling()
                    cancelTapSignal++
                    userAdjustedViewport = true
                    pixelGestureZoomRange = enabled
                    originalPixels = enabled
                    panX = 0f
                    panY = 0f
                    if (enabled) applyInitialWindowFocus(videoContainerSize) else zoomScale = 1f
                },
                onToggleAudioEnabled = onToggleAudioEnabled,
                onSetAudioVolume = onSetAudioVolume,
                onToggleHostAudioMute = onToggleHostAudioMute,
                onSetHostAudioVolume = onSetHostAudioVolume,
                onSetAudioLossless = onSetAudioLossless,
                onSetAudioChannels = onSetAudioChannels,
                onToggleVirtualGamepad = { next ->
                    if (next && inputBarOpen) {
                        inputBarOpen = false
                        morphImeMode = MorphImeMode.None
                        directImeView?.hideKeyboard()
                    }
                    onToggleVirtualGamepad(next)
                },
                onStartEditGamepadLayout = {
                    if (state.gamepadDriverStatus == GDRIVER_UNKNOWN) {
                        onToggleVirtualGamepad(true)
                    } else {
                        if (inputBarOpen) {
                            inputBarOpen = false
                            morphImeMode = MorphImeMode.None
                            directImeView?.hideKeyboard()
                        }
                        onMenuExpandedChange(false)
                        onToggleVirtualGamepad(true)
                        gamepadEditing = true
                    }
                },
                onInstallGamepadDriver = onInstallGamepadDriver,
                activeKbmProfile = activeKbmProfile,
                kbmProfiles = kbmProfiles,
                deletedKbmProfileName = deletedKbmProfileName,
                onToggleVirtualKbm = { next ->
                    if (next) {
                        requestEnableVirtualKbm {
                            if (inputBarOpen) {
                                inputBarOpen = false
                                morphImeMode = MorphImeMode.None
                                directImeView?.hideKeyboard()
                            }
                            onToggleVirtualKbm(true)
                        }
                    } else {
                        onToggleVirtualKbm(false)
                    }
                },
                onSelectKbmProfile = onSelectKbmProfile,
                onSetKbmCameraMode = onSetKbmCameraMode,
                onSetKbmBlankTapMode = onSetKbmBlankTapMode,
                onSetKbmSensitivity = onSetKbmSensitivity,
                onSetKbmOpacity = onSetKbmOpacity,
                onPreviewKbmOpacity = { kbmOpacityPreview = it },
                hasGyroscope = gyroController.hasGyroscope,
                onSetKbmGyroMode = onSetKbmGyroMode,
                onSetKbmGyroSensitivity = onSetKbmGyroSensitivity,
                onStartEditKbmLayout = {
                    requestEnableVirtualKbm {
                        if (inputBarOpen) {
                            inputBarOpen = false
                            morphImeMode = MorphImeMode.None
                            directImeView?.hideKeyboard()
                        }
                        onMenuExpandedChange(false)
                        onToggleVirtualKbm(true)
                        kbmTesting = false
                        kbmEditing = true
                    }
                },
                onCreateKbmProfile = onCreateKbmProfile,
                onRenameKbmProfile = onRenameKbmProfile,
                onDuplicateKbmProfile = onDuplicateKbmProfile,
                onDeleteKbmProfile = onDeleteKbmProfile,
                onUndoDeleteKbmProfile = onUndoDeleteKbmProfile,
                onExportKbmShareCode = onExportKbmShareCode,
                onImportKbmShareCode = onImportKbmShareCode,
                onTogglePrivacyScreen = onTogglePrivacyScreen,
                onToggleAutoPrivacy = onToggleAutoPrivacy,
                onSetPrivacyOverlay = onSetPrivacyOverlay,
                onToggleLockOnDisconnect = onToggleLockOnDisconnect,
                onUnlockNow = onUnlockNow,
                onSendCtrlAltDel = if (state.hostMac) {
                    {
                        // A Mac has no Ctrl+Alt+Del: its counterpart is Force Quit, ⌥⌘Esc (Alt+Ctrl+Esc).
                        onSendKey(MacScan.OPTION, true)
                        onSendKey(MacScan.COMMAND, true)
                        onSendKey(Scan.ESC, true)
                        onSendKey(Scan.ESC, false)
                        onSendKey(MacScan.COMMAND, false)
                        onSendKey(MacScan.OPTION, false)
                        onShowToast(s.fsSentForceQuitMac)
                    }
                } else {
                    {
                        onSendKey(Scan.CTRL, true)
                        onSendKey(Scan.ALT, true)
                        onSendKey(Scan.DELETE, true)
                        onSendKey(Scan.DELETE, false)
                        onSendKey(Scan.ALT, false)
                        onSendKey(Scan.CTRL, false)
                        onShowToast(s.fsSentCtrlAltDel)
                    }
                },
                onDisconnect = {
                    onMenuExpandedChange(false)
                    onDisconnect()
                },
                edgeAutoHide = edgeAutoHide,
                onNativeMultiTouchChange = onNativeMultiTouchChange,
                onUpdateFeedbackPrefs = onUpdateFeedbackPrefs,
                onResetFeedbackPrefs = onResetFeedbackPrefs,
                onToggleEdgeAutoHide = { next ->
                    edgeAutoHide = next
                    CapsuleLayoutStore.setEdgeAutoHide(context, next)
                },
                morphOrder = morphOrder,
                onMorphOrderChange = { next ->
                    morphOrder = next
                    morphKeys.saveOrder(context, next)
                },
                customMorphKeys = customMorphKeys,
                onAddCustomMorphKey = { created ->
                    val nextCustom = customMorphKeys + created
                    customMorphKeys = nextCustom
                    morphKeys.saveCustomKeys(context, nextCustom)
                    val nextOrder = morphOrder + created.id
                    morphOrder = nextOrder
                    morphKeys.saveOrder(context, nextOrder)
                    onShowToast(if (s.isEn) "Added ${created.labelEn}" else "已添加 ${created.labelEn}")
                },
                onDeleteCustomMorphKey = { id ->
                    val nextCustom = customMorphKeys.filter { it.id != id }
                    customMorphKeys = nextCustom
                    morphKeys.saveCustomKeys(context, nextCustom)
                    if (id in morphOrder) {
                        val nextOrder = morphOrder.filter { it != id }.ifEmpty { morphKeys.defaultIds }
                        morphOrder = nextOrder
                        morphKeys.saveOrder(context, nextOrder)
                    }
                },
                morphWidthPct = morphWidthPct,
                onMorphWidthPctChange = { next ->
                    morphWidthPct = next
                    MorphKeyStore.saveWidthPct(context, next)
                },
                onResetMorphShortcuts = {
                    morphOrder = morphKeys.defaultIds
                    morphKeys.saveOrder(context, morphKeys.defaultIds)
                    morphWidthPct = DEFAULT_MORPH_WIDTH_PCT
                    MorphKeyStore.clearWidthPct(context)
                    MorphKeyStore.clearPos(context, capLandscape)
                    morphPosResetTick++
                    onShowToast(if (s.isEn) "Shortcuts, width & position reset" else "已恢复默认快捷键、宽度与位置")
                },
                onReplayTouchDemo = {
                    onMenuExpandedChange(false)
                    touchTutorialVisible = true
                },
                onResetOnboarding = {
                    OnboardingStore.resetAll(context)
                    wasReconnect = false
                    onboardingResetTick++
                    onShowToast(if (s.isEn) "All tutorials reset" else "已重置全部教学提示")
                },
                onShowToast = onShowToast,
            )
        }

        // Left-Thumb Pan Joystick (Trackpad mode only when zoomed in; Direct mode pans directly with 1 finger)
        val isLandscape = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
        val joySizeDp = if (isLandscape) 100f else 98f
        val wheelSizeDp = if (isLandscape) 102f else 100f
        val wheelSidePad = if (isLandscape) 22.dp else 18.dp
        val wheelBottomPad = if (isLandscape) 26.dp else 32.dp
        AnimatedVisibility(
            visible = state.feedbackPrefs.showPanWheel && viewport.isZoomed && state.touchMode == TouchMode.Trackpad && !menuExpanded && !state.virtualGamepadOpen && !state.virtualKbmOpen,
            enter = fadeIn(tween(150)) + scaleIn(
                initialScale = 0.82f,
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMedium,
                ),
            ),
            exit = fadeOut(tween(120)) + scaleOut(targetScale = 0.84f),
            modifier = Modifier
                .align(Alignment.BottomStart)
                .displayCutoutPadding()
                .navigationBarsPadding()
                .padding(start = wheelSidePad, bottom = wheelBottomPad),
        ) {
            var lastJoyMouseSyncMs by remember { mutableLongStateOf(0L) }
            VirtualPanJoystick(
                modifier = Modifier.systemGestureExclusion(),
                outerSizeDp = joySizeDp,
                onPanVelocity = { nx, ny, dtSec ->
                    cancelScrollFling()
                    val cw = videoContainerSize.width.toFloat().coerceAtLeast(1f)
                    val ch = videoContainerSize.height.toFloat().coerceAtLeast(1f)
                    val maxSpeed = maxOf(cw, ch) * 0.92f
                    val dx = -nx * maxSpeed * dtSec
                    val dy = -ny * maxSpeed * dtSec
                    if (dx != 0f || dy != 0f) {
                        userAdjustedViewport = true
                        val prevPanX = panX
                        val prevPanY = panY
                        val (cx, cy) = liveClampPan(prevPanX + dx, prevPanY + dy, zoomScale)
                        panX = cx
                        panY = cy

                        val st = currentState
                        if (st.touchMode == TouchMode.Trackpad) {
                            // The cursor keeps its spot on the phone screen: the PC desktop slides
                            // under it, so it moves across the desktop by the same amount as the view.
                            val nowMs = SystemClock.uptimeMillis()
                            val actualDx = cx - prevPanX
                            val actualDy = cy - prevPanY
                            val (vidW, vidH) = computeVideoRect(cw, ch, st.streamMeta.width, st.streamMeta.height)
                                ?: (cw to ch)
                            val effW = (vidW * zoomScale).coerceAtLeast(1f)
                            val effH = (vidH * zoomScale).coerceAtLeast(1f)
                            val shiftedX = (cursorNormX - actualDx / effW).coerceIn(0f, 1f)
                            val shiftedY = (cursorNormY - actualDy / effH).coerceIn(0f, 1f)
                            cursorNormX = shiftedX
                            cursorNormY = shiftedY
                            if (nowMs - lastJoyMouseSyncMs >= 16L) {
                                currentOnMouseMove(shiftedX, shiftedY)
                                lastJoyMouseSyncMs = nowMs
                            }
                        }
                    }
                },
                onRelease = {
                    if (currentState.touchMode == TouchMode.Trackpad) {
                        // Send the final position that throttling may have skipped.
                        currentOnMouseMove(cursorNormX, cursorNormY)
                    }
                },
            )
        }

        // Hollow Concentric Scroll Wheel (Click-Wheel style) anchored at Bottom-Right in both modes:
        // Tap = 1 scroll step, hold = steady constant-speed continuous scroll (up/down/left/right);
        // long-press the center hub to drag the wheel smoothly anywhere on screen (root coordinates).
        var wheelOffsetPx by remember(isLandscape) { mutableStateOf(Offset.Zero) }
        var wheelDragging by remember { mutableStateOf(false) }
        var wheelDragStartFingerRoot by remember { mutableStateOf(Offset.Zero) }
        var wheelDragStartOffset by remember { mutableStateOf(Offset.Zero) }
        val wheelSizePx = with(density) { wheelSizeDp.dp.toPx() }
        val wheelBaseX = (screenW - wheelSizePx - with(density) { wheelSidePad.toPx() }).coerceAtLeast(edgePadPx)
        val wheelBaseY = (screenH - wheelSizePx - with(density) { wheelBottomPad.toPx() }).coerceAtLeast(topSafePx)
        val wheelMinOffX = (edgePadPx - wheelBaseX).coerceAtMost(0f)
        val wheelMaxOffX = (screenW - wheelSizePx - edgePadPx - wheelBaseX).coerceAtLeast(0f)
        val wheelMinOffY = (topSafePx - wheelBaseY).coerceAtMost(0f)
        val wheelMaxOffY = (screenH - wheelSizePx - bottomSafePx - wheelBaseY).coerceAtLeast(0f)
        AnimatedVisibility(
            visible = state.feedbackPrefs.showScrollWheel && !menuExpanded && !state.virtualGamepadOpen && !state.virtualKbmOpen && !nativeMode,
            enter = fadeIn(tween(150)) + scaleIn(
                initialScale = 0.84f,
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMedium,
                ),
            ),
            exit = fadeOut(tween(120)) + scaleOut(targetScale = 0.86f),
            modifier = Modifier
                .align(Alignment.BottomEnd)
                .offset { IntOffset(wheelOffsetPx.x.roundToInt(), wheelOffsetPx.y.roundToInt()) }
                .displayCutoutPadding()
                .navigationBarsPadding()
                .padding(end = wheelSidePad, bottom = wheelBottomPad),
        ) {
            VirtualScrollWheel(
                // Even if dragged to the joystick's edge, the two exclusions total at most 200dp.
                modifier = Modifier.systemGestureExclusion { coordinates ->
                    val size = coordinates.size
                    Rect(0f, 0f, size.width.toFloat(), minOf(size.height.toFloat(), 100f * density.density))
                },
                outerSizeDp = wheelSizeDp,
                dragging = wheelDragging,
                onScrollStart = {
                    cancelScrollFling()
                    cancelTapSignal++
                    // In direct touch mode, align the remote cursor with the last tapped pane
                    // so Windows routes wheel events to that exact scrollable region.
                    if (currentState.touchMode == TouchMode.Direct) {
                        currentOnMouseMove(lastTapNormX, lastTapNormY)
                    } else {
                        recoverTrackpadCursor(beforeWheel = true)
                    }
                },
                onWheelStep = { delta, horizontal ->
                    currentOnWheel(delta, horizontal)
                },
                onCenterDragStart = { fingerRoot ->
                    cancelScrollFling()
                    cancelTapSignal++
                    wheelDragStartFingerRoot = fingerRoot
                    wheelDragStartOffset = wheelOffsetPx
                    wheelDragging = true
                },
                onCenterDrag = { fingerRoot ->
                    val nextX = (wheelDragStartOffset.x + (fingerRoot.x - wheelDragStartFingerRoot.x))
                        .coerceIn(wheelMinOffX, wheelMaxOffX)
                    val nextY = (wheelDragStartOffset.y + (fingerRoot.y - wheelDragStartFingerRoot.y))
                        .coerceIn(wheelMinOffY, wheelMaxOffY)
                    wheelOffsetPx = Offset(nextX, nextY)
                },
                onCenterDragEnd = {
                    wheelDragging = false
                },
            )
        }

        val showGamepadDriverBanner = !menuExpanded &&
            !state.gamepadDriverBannerDismissed &&
            state.gamepadDriverStatus != GDRIVER_UNKNOWN &&
            state.gamepadDriverStatus != GDRIVER_INSTALLED &&
            (state.virtualGamepadOpen ||
                state.physicalGamepadCount > 0 ||
                state.gamepadDriverStatus == GDRIVER_INSTALLING ||
                state.gamepadDriverStatus == GDRIVER_FAILED)
        GamepadDriverBanner(
            visible = showGamepadDriverBanner && !state.hostMac,
            status = state.gamepadDriverStatus,
            error = state.gamepadDriverError,
            onInstall = onInstallGamepadDriver,
            onDismiss = onDismissGamepadDriverBanner,
            modifier = Modifier
                .align(Alignment.TopCenter)
                .displayCutoutPadding()
                .padding(top = (8f + grow(38f, 42f) + 10f).dp, start = 14.dp, end = 14.dp),
        )

        // P3 Morphing Capsule Keyboard (in-place morph from main capsule + independent bottom PC keyboard + customizer)
        val screenHDp = config.screenHeightDp.toFloat()
        val compactKeys = screenHDp < 480f
        val isWideMorph = capLandscape || config.screenWidthDp >= 560
        var morphSavedPos by remember(capLandscape, morphPosResetTick) {
            mutableStateOf(MorphKeyStore.loadPos(context, capLandscape))
        }
        var morphMeasured by remember { mutableStateOf(IntSize.Zero) }
        var morphCoords by remember { mutableStateOf<LayoutCoordinates?>(null) }
        var morphGrabRect by remember { mutableStateOf<Rect?>(null) }
        var morphDraftRect by remember { mutableStateOf<Rect?>(null) }
        var morphKeysRect by remember { mutableStateOf<Rect?>(null) }
        var morphDragging by remember { mutableStateOf(false) }
        var morphDragPos by remember { mutableStateOf(Offset.Zero) }

        val morphPadPx = with(density) { 8.dp.toPx() }
        val morphW = morphMeasured.width.toFloat().coerceAtLeast(1f)
        val morphH = morphMeasured.height.toFloat().coerceAtLeast(with(density) { 44.dp.toPx() })
        val maxMorphX = (screenW - morphW - morphPadPx).coerceAtLeast(morphPadPx)
        fun maxMorphY(): Float {
            val reserved = maxOf(imeInsets.getBottom(density), if (pcKeyboardOpen) pcKbHeightPx else 0)
            return (screenH - reserved - morphH - morphPadPx).coerceAtLeast(topSafePx)
        }
        val defaultMorphX = ((screenW - morphW) / 2f).coerceIn(morphPadPx, maxMorphX)
        fun curMorphX() = if (morphDragging) morphDragPos.x else morphSavedPos?.let {
            (it.x * screenW - morphW / 2f).coerceIn(morphPadPx, maxMorphX)
        } ?: defaultMorphX
        fun curMorphY() = if (morphDragging) morphDragPos.y else morphSavedPos?.let {
            (it.y * screenH - morphH / 2f).coerceIn(topSafePx, maxMorphY())
        } ?: topSafePx
        val latestCurMorphPos by rememberUpdatedState { Offset(curMorphX(), curMorphY()) }
        val latestMaxMorphX by rememberUpdatedState(maxMorphX)
        val latestMaxMorphY by rememberUpdatedState { maxMorphY() }
        val latestMorphW by rememberUpdatedState(morphW)
        val latestMorphH by rememberUpdatedState(morphH)
        val latestScreenW by rememberUpdatedState(screenW)
        val latestScreenH by rememberUpdatedState(screenH)
        val latestTopSafePx by rememberUpdatedState(topSafePx)
        val latestIsLandscape by rememberUpdatedState(capLandscape)
        val capDragSlopPx = with(density) { 8.dp.toPx() }

        // Fire any of the 43 P3 shortcuts (sticky modifiers, single keys, 2-key or 3-key chords).
        fun hitMorphShortcut(def: MorphShortcutDef) {
            if (def.modifierScan != null) {
                toggleStickyModifier(def.modifierScan)
                return
            }
            if (def.mods.isEmpty()) {
                modMachine.fireKey(def.scan)
            } else {
                modMachine.fireChord(def.mods, def.scan)
            }
        }

        val availableMorphWidthDp = (config.screenWidthDp - 16).coerceAtLeast(240)
        val morphMaxWidthDp = if (isWideMorph) {
            (availableMorphWidthDp * (morphWidthPct / 100f))
                .roundToInt()
                .coerceIn(minOf(360, availableMorphWidthDp), availableMorphWidthDp)
                .dp
        } else {
            availableMorphWidthDp.dp
        }
        AnimatedVisibility(
            visible = (inputBarOpen && !menuExpanded) || previewMorphBar,
            enter = fadeIn(tween(180, easing = FastOutSlowInEasing)) +
                scaleIn(initialScale = 0.92f, animationSpec = tween(180, easing = FastOutSlowInEasing)),
            exit = fadeOut(tween(140, easing = FastOutSlowInEasing)) +
                scaleOut(targetScale = 0.92f, animationSpec = tween(140, easing = FastOutSlowInEasing)),
            modifier = Modifier
                .offset {
                    IntOffset(
                        (if (previewMorphBar) defaultMorphX else curMorphX()).roundToInt(),
                        (if (previewMorphBar) topSafePx else curMorphY()).roundToInt(),
                    )
                }
                .alpha(if (previewMorphBar) 0.72f else 1f)
                .widthIn(max = morphMaxWidthDp)
                .onSizeChanged { morphMeasured = it }
                .onGloballyPositioned {
                    morphCoords = it
                    barInVideo = videoCoords?.takeIf { coords -> coords.isAttached }?.localBoundingBoxOf(it)
                }
                .pointerInput(previewMorphBar) {
                    if (previewMorphBar) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                            down.consume()
                            while (true) {
                                val ev = awaitPointerEvent(PointerEventPass.Initial)
                                ev.changes.forEach { it.consume() }
                                if (ev.changes.none { it.pressed }) break
                            }
                        }
                        return@pointerInput
                    }
                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                        autoIme.manual()
                        val sc = morphCoords?.takeIf { it.isAttached } ?: return@awaitEachGesture
                        val downRoot = sc.localToRoot(down.position)
                        val isGrab = morphGrabRect?.contains(downRoot) == true
                        if (!isGrab) {
                            // Never hijack Draft Box (scroll/paste/select) or shortcut keys (300ms repeat/scroll).
                            if (morphDraftRect?.contains(downRoot) == true) return@awaitEachGesture
                            if (morphKeysRect?.contains(downRoot) == true) return@awaitEachGesture
                        }
                        val pid = down.id
                        var lastRoot = downRoot
                        if (isGrab) {
                            // 0ms instant drag on top grab bar, armed as soon as finger slides > 6dp
                            // (never steals a stationary tap or accidentally hides the IME).
                            val grabSlopPx = with(density) { 6.dp.toPx() }
                            var started = false
                            while (true) {
                                val ev = awaitPointerEvent(PointerEventPass.Initial)
                                val ch = ev.changes.firstOrNull { it.id == pid } ?: break
                                if (!ch.pressed) break
                                val cc = morphCoords?.takeIf { it.isAttached } ?: break
                                lastRoot = cc.localToRoot(ch.position)
                                if ((lastRoot - downRoot).getDistance() >= grabSlopPx) {
                                    ch.consume()
                                    started = true
                                    break
                                }
                            }
                            if (!started) return@awaitEachGesture
                        } else {
                            val aborted = withTimeoutOrNull(200L) {
                                while (true) {
                                    val ev = awaitPointerEvent(PointerEventPass.Initial)
                                    val ch = ev.changes.firstOrNull { it.id == pid } ?: return@withTimeoutOrNull true
                                    if (!ch.pressed) return@withTimeoutOrNull true
                                    val cc = morphCoords?.takeIf { it.isAttached } ?: return@withTimeoutOrNull true
                                    lastRoot = cc.localToRoot(ch.position)
                                    if ((lastRoot - downRoot).getDistance() > capDragSlopPx) return@withTimeoutOrNull true
                                }
                                @Suppress("UNREACHABLE_CODE") true
                            } ?: false
                            if (aborted) return@awaitEachGesture
                        }
                        val start = latestCurMorphPos()
                        morphDragging = true
                        morphImeMode = MorphImeMode.None
                        hideAllIme()
                        val startFinger = lastRoot
                        morphDragPos = start
                        playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
                        try {
                            while (true) {
                                val ev = awaitPointerEvent(PointerEventPass.Initial)
                                val ch = ev.changes.firstOrNull { it.id == pid } ?: break
                                ch.consume()
                                if (!ch.pressed) break
                                val cc = morphCoords?.takeIf { it.isAttached } ?: continue
                                val cur = cc.localToRoot(ch.position)
                                val nx = (start.x + (cur.x - startFinger.x)).coerceIn(morphPadPx, latestMaxMorphX)
                                val ny = (start.y + (cur.y - startFinger.y)).coerceIn(latestTopSafePx, latestMaxMorphY())
                                morphDragPos = Offset(nx, ny)
                            }
                        } finally {
                            val saved = Offset(
                                ((morphDragPos.x + latestMorphW / 2f) / latestScreenW).coerceIn(0.05f, 0.95f),
                                ((morphDragPos.y + latestMorphH / 2f) / latestScreenH).coerceIn(0.05f, 0.95f),
                            )
                            morphSavedPos = saved
                            MorphKeyStore.savePos(context, latestIsLandscape, saved)
                            morphDragging = false
                        }
                    }
                },
        ) {
            MorphKeyboardBar(
                isWide = isWideMorph,
                isPhoneLandscape = capLandscape && screenHDp < 500f,
                isEn = s.isEn,
                draftText = kbDraftText,
                onDraftTextChange = { kbDraftText = it },
                imeMode = if (previewMorphBar) MorphImeMode.None else morphImeMode,
                pcKeyboardOpen = if (previewMorphBar) false else pcKeyboardOpen,
                dragging = if (previewMorphBar) false else morphDragging,
                shortcutOrder = morphOrder,
                customKeys = customMorphKeys,
                modStates = if (previewMorphBar) emptyMap() else modStates,
                onDraftEditTextReady = { draftEditText = it },
                onBackToCapsule = {
                    if (previewMorphBar) return@MorphKeyboardBar
                    closeInputBar()
                },
                onBackToShortcuts = {
                    autoIme.manual()
                    // Wide takeover [⚡]: collapse back to shortcut single-row, hide IME, keep draft!
                    morphImeMode = MorphImeMode.None
                    hideAllIme()
                },
                onFocusDraftInput = {
                    autoIme.manual()
                    pcKeyboardOpen = false
                    morphImeMode = MorphImeMode.Draft
                    draftEditText?.showKeyboard()
                    directImeView?.releaseFocus()
                },
                onDraftFocusChanged = { focused ->
                    if (focused) {
                        autoIme.manual()
                        pcKeyboardOpen = false
                        morphImeMode = MorphImeMode.Draft
                        directImeView?.releaseFocus()
                    }
                },
                onToggleDirectIme = {
                    autoIme.manual()
                    if (morphImeMode == MorphImeMode.Direct) {
                        morphImeMode = MorphImeMode.None
                        hideAllIme()
                    } else {
                        pcKeyboardOpen = false
                        morphImeMode = MorphImeMode.Direct
                        imeEverShownForBar = false
                        directImeShowToken++
                    }
                },
                onSendDraft = { text, withEnter ->
                    sendDraftToRemote(text, withEnter)
                },
                onClearDraft = {
                    kbDraftText = ""
                    if (morphImeMode == MorphImeMode.Draft) {
                        draftEditText?.showKeyboard()
                    }
                },
                onEmptyBackspace = {
                    onTapKey(Scan.BACKSPACE)
                },
                onHitShortcut = { def -> autoIme.manual(); hitMorphShortcut(def) },
                onModifierDown = ::pressModifier,
                onModifierUp = ::releaseModifier,
                onTogglePcKeyboard = {
                    autoIme.manual()
                    pcKeyboardOpen = !pcKeyboardOpen
                    if (pcKeyboardOpen) {
                        morphImeMode = MorphImeMode.None
                        hideAllIme()
                    }
                },
                onGrabBoundsChanged = { rect -> morphGrabRect = rect },
                onDraftBoxBoundsChanged = { rect -> morphDraftRect = rect },
                onKeysStripBoundsChanged = { rect -> morphKeysRect = rect },
                maxWidthDp = morphMaxWidthDp,
                macHost = state.hostMac,
            )
        }

        // Module 3: First-open MorphKeyboardBar spotlight tutorial
        LaunchedEffect(inputBarOpen, barOpenedManually, menuExpanded, morphImeMode, imeShown, touchTutorialVisible, onboardingResetTick) {
            if (barOpenedManually && inputBarOpen && !menuExpanded && morphImeMode == MorphImeMode.None && !imeShown && !touchTutorialVisible && !kbTutorialVisible) {
                if (OnboardingStore.shouldShow(context, OnboardingModule.MorphKeyboard)) {
                    delay(260L)
                    if (barOpenedManually && inputBarOpen && !menuExpanded && morphImeMode == MorphImeMode.None && !imeShown && OnboardingStore.shouldShow(context, OnboardingModule.MorphKeyboard)) {
                        kbTutorialVisible = true
                    }
                }
            }
        }
        // Module 4: First-open Virtual Gamepad teaching overlay
        LaunchedEffect(state.virtualGamepadOpen, menuExpanded, gamepadEditing, touchTutorialVisible, onboardingResetTick) {
            if (state.virtualGamepadOpen && !menuExpanded && !gamepadEditing && !touchTutorialVisible && !gamepadTutorialVisible) {
                if (OnboardingStore.shouldShow(context, OnboardingModule.VirtualGamepad)) {
                    delay(280L)
                    if (state.virtualGamepadOpen && !menuExpanded && !gamepadEditing && OnboardingStore.shouldShow(context, OnboardingModule.VirtualGamepad)) {
                        gamepadTutorialVisible = true
                    }
                }
            }
        }

        AnimatedVisibility(
            visible = kbTutorialVisible && inputBarOpen && !menuExpanded && !imeShown,
            enter = fadeIn(tween(180)),
            exit = fadeOut(tween(140)),
            modifier = Modifier.fillMaxSize(),
        ) {
            MorphKeyboardTutorialOverlay(
                isEn = s.isEn,
                barBottomDp = with(density) { (curMorphY() + morphH).toDp() } + 10.dp,
                onDismiss = {
                    kbTutorialVisible = false
                    OnboardingStore.markSeen(context, OnboardingModule.MorphKeyboard)
                },
            )
        }

        AnimatedVisibility(
            visible = gamepadTutorialVisible && state.virtualGamepadOpen && !menuExpanded && !gamepadEditing,
            enter = fadeIn(tween(180)),
            exit = fadeOut(tween(140)),
            modifier = Modifier.fillMaxSize(),
        ) {
            VirtualGamepadTutorialOverlay(
                isEn = s.isEn,
                onDismiss = {
                    gamepadTutorialVisible = false
                    OnboardingStore.markSeen(context, OnboardingModule.VirtualGamepad)
                },
            )
        }

        // Module 2: Vivid animated full-screen touch gesture tutorial
        AnimatedVisibility(
            visible = touchTutorialVisible && !menuExpanded,
            enter = fadeIn(tween(200)),
            exit = fadeOut(tween(150)),
            modifier = Modifier.fillMaxSize(),
        ) {
            FullscreenGestureTutorialOverlay(
                initialMode = state.touchMode,
                isEn = s.isEn,
                isLandscape = isLandscape,
                onDismiss = {
                    touchTutorialVisible = false
                    OnboardingStore.markSeen(context, OnboardingModule.FullscreenTouch)
                },
            )
        }

        // Keep the editor attached; only an explicitly opened direct keyboard may accept input.
        val directOpen = inputBarOpen && morphImeMode == MorphImeMode.Direct && !menuExpanded
        val directAllowed by rememberUpdatedState {
            inputBarOpen && morphImeMode == MorphImeMode.Direct && !currentMenuExpanded
        }
        val currentHasHardwareKeyboard by rememberUpdatedState(hasHardwareKeyboard)
        val currentCloseInputBar by rememberUpdatedState(::closeInputBar)
        val directImeListener = remember {
            object : RemoteDirectImeView.Listener {
                override fun onCommitText(text: String, withEnter: Boolean) {
                    autoIme.invalidate()
                    sendDraftToRemote(text, withEnter)
                }

                override fun onKey(scan: Int) {
                    autoIme.invalidate()
                    modMachine.fireKey(scan)
                }

                override fun onModifierChordText(text: String) {
                    autoIme.invalidate()
                    sendModifierChordText(text)
                }

                override fun modifierActive(): Boolean = modMachine.hasActiveModifier()

                override fun onImeHideAnimationStart() {
                    if (inputBarOpen &&
                        morphImeMode != MorphImeMode.None &&
                        !currentHasHardwareKeyboard
                    ) {
                        currentCloseInputBar()
                    }
                }

                override fun onBackPressedPreIme() {
                    currentCloseInputBar()
                }
            }
        }
        AndroidView(
            factory = { ctx ->
                RemoteDirectImeView(ctx).also {
                    it.isFocusable = false
                    it.listener = directImeListener
                    it.acceptsInput = { directAllowed() }
                    directImeView = it
                }
            },
            modifier = Modifier.size(1.dp),
        )
        val directWindowFocused = LocalWindowInfo.current.isWindowFocused
        LaunchedEffect(directImeView, directOpen, directImeShowToken, directWindowFocused) {
            val view = directImeView ?: return@LaunchedEffect
            if (directOpen) {
                if (!view.isAttachedToWindow) withFrameNanos { }
                if (directWindowFocused) {
                    view.showKeyboard()
                }
            } else if (view.hasFocus()) {
                view.hideKeyboard()
            }
        }
        DisposableEffect(Unit) {
            onDispose { directImeView?.discardComposing(restartIme = false) }
        }

        // Independent Bottom-Docked PC Full Keyboard (ONLY when user taps 全键盘 inside Morph Bar)
        AnimatedVisibility(
            visible = inputBarOpen && pcKeyboardOpen && !menuExpanded,
            enter = fadeIn(tween(140)) + slideInVertically(tween(160), initialOffsetY = { it / 2 }),
            exit = fadeOut(tween(90)) + slideOutVertically(tween(110), targetOffsetY = { it / 2 }),
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .navigationBarsPadding()
                .padding(horizontal = 6.dp, vertical = 4.dp)
                .onSizeChanged { pcKbHeightPx = it.height },
        ) {
            RemoteKeyBar(
                compact = compactKeys,
                modStates = modStates,
                onToggleModifier = { toggleStickyModifier(it) },
                onModifierDown = ::pressModifier,
                onModifierUp = ::releaseModifier,
                onKey = { scan ->
                    modMachine.fireKey(scan)
                },
                onCollapse = { pcKeyboardOpen = false },
                macHost = state.hostMac,
            )
        }

        val riskAction = pendingKbmEnableAction
        if (riskAction != null) {
            AlertDialog(
                onDismissRequest = { pendingKbmEnableAction = null },
                title = { Text(s.kbmStrings.riskNoticeTitle) },
                text = { Text(s.kbmStrings.riskNoticeBody) },
                confirmButton = {
                    TextButton(
                        onClick = {
                            pendingKbmEnableAction = null
                            onAcknowledgeKbmRiskNotice()
                            riskAction()
                        },
                    ) {
                        Text(s.kbmStrings.riskNoticeConfirm)
                    }
                },
                dismissButton = {
                    TextButton(onClick = { pendingKbmEnableAction = null }) {
                        Text(s.kbmStrings.riskNoticeCancel)
                    }
                },
            )
        }
    }
}
