package com.rc.android.ui

import android.graphics.Bitmap
import android.graphics.Canvas as AndroidCanvas
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.SweepGradient
import android.view.Surface
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.Send
import androidx.compose.material.icons.outlined.DesktopMac
import androidx.compose.material.icons.outlined.DesktopWindows
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Code
import androidx.compose.material.icons.rounded.Description
import androidx.compose.material.icons.rounded.EditNote
import androidx.compose.material.icons.rounded.Folder
import androidx.compose.material.icons.rounded.Forum
import androidx.compose.material.icons.rounded.HeadsetMic
import androidx.compose.material.icons.rounded.Language
import androidx.compose.material.icons.rounded.MusicNote
import androidx.compose.material.icons.rounded.OpenInFull
import androidx.compose.material.icons.rounded.Public
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.ScreenRotation
import androidx.compose.material.icons.rounded.Shield
import androidx.compose.material.icons.rounded.Slideshow
import androidx.compose.material.icons.rounded.SportsEsports
import androidx.compose.material.icons.rounded.TableChart
import androidx.compose.material.icons.rounded.Tag
import androidx.compose.material.icons.rounded.Terminal
import androidx.compose.material.icons.rounded.WebAsset
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.lifecycle.viewmodel.compose.viewModel
import com.rc.android.state.RcViewModel
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.BiasAlignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.runtime.derivedStateOf
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.zIndex
import com.rc.android.model.HINT_ELEVATED
import com.rc.android.model.HINT_NO_DISPLAY
import com.rc.android.model.LiveStats
import com.rc.android.model.MAX_VIRTUAL_DISPLAYS
import com.rc.android.model.MonitorInfo
import com.rc.android.model.RcUiState
import com.rc.android.model.RunningWindowItem
import com.rc.android.model.SessionPhase
import com.rc.android.model.keepCardOrder
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.roundToInt
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private data class DockAppGroup(
    val appKey: String,
    val appName: String,
)

private sealed interface HubFlingTarget {
    data class MonitorPill(val monitorIndex: Int) : HubFlingTarget
    data class TvPreview(val monitorIndex: Int) : HubFlingTarget

    val targetMonitorIndex: Int
        get() = when (this) {
            is MonitorPill -> monitorIndex
            is TvPreview -> monitorIndex
        }
}

@Composable
fun HubScreen(
    state: RcUiState,
    liveStats: State<LiveStats>,
    onBackToDevices: () -> Unit,
    onEnterFullscreen: () -> Unit,
    onFocusWindow: (RunningWindowItem) -> Unit,
    onMoveWindowToMonitor: (RunningWindowItem, Int) -> Unit = { _, _ -> },
    onSelectMonitor: (Int) -> Unit,
    onOpenCreateVirtualDisplay: () -> Unit,
    onCloseVirtualDisplay: (String) -> Unit,
    onInstallVirtualDisplayDriver: () -> Unit,
    onReconnect: () -> Unit,
    onToggleOrientation: () -> Unit,
    onSurfaceReady: (Surface) -> Unit,
    onSurfaceDestroyed: (Surface) -> Unit,
) {
    val c = RcThemeColors.current

    // Tapping a Dock app floats that app's windows smoothly to the top (zero extra header row / layout jump)
    var dockPinnedApp by remember { mutableStateOf<String?>(null) }
    var dockPulseToken by remember { mutableIntStateOf(0) }

    // The windows in the order their cards stand on this visit to the hub.
    val cardOrder = remember { ArrayList<Long>() }
    val windows = remember(state.windows) {
        keepCardOrder(cardOrder, state.windows).also { list ->
            cardOrder.clear()
            list.mapTo(cardOrder) { it.hwnd }
        }
    }

    val appGroups = remember(windows) {
        val order = LinkedHashMap<String, DockAppGroup>()
        for (w in windows) {
            if (w.appKey !in order) {
                order[w.appKey] = DockAppGroup(w.appKey, w.appName)
            }
        }
        order.values.toList()
    }

    val orderedWindows = remember(windows, dockPinnedApp) {
        val pinned = dockPinnedApp
        if (pinned == null) {
            windows
        } else {
            val (top, rest) = windows.partition { it.appKey == pinned }
            if (top.isEmpty()) windows else top + rest
        }
    }

    val showFloatingDock = appGroups.size >= 2

    // The layout follows the PC's main monitor only, so switching monitors never moves anything.
    val mainRatio = remember(state.monitors, state.streamMeta.width, state.streamMeta.height) {
        val m = state.monitors.firstOrNull { it.primary } ?: state.monitors.firstOrNull()
        if (m != null && m.width > 0 && m.height > 0) {
            m.width.toFloat() / m.height
        } else if (state.streamMeta.width > 0 && state.streamMeta.height > 0) {
            state.streamMeta.width.toFloat() / state.streamMeta.height
        } else {
            16f / 9f
        }
    }
    val glassBackdrop = rememberGlassBackdrop()
    val showHalo = state.sessionPhase == SessionPhase.Connected && state.monitors.isNotEmpty()
    val assets by viewModel<RcViewModel>().hubAssets.collectAsState()
    val halo = rememberHalo(active = showHalo)
    var tvBounds by remember { mutableStateOf(Rect.Zero) }
    var haloOrigin by remember { mutableStateOf(Offset.Zero) }

    // P2 Hub Mission Control Card Fling state (long-press-drag window card -> monitor pill or TV preview)
    val s = RcL10n.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val density = LocalDensity.current
    val flingEnabled = state.sessionPhase == SessionPhase.Connected && state.monitors.size >= 2
    var hubRootOrigin by remember { mutableStateOf(Offset.Zero) }
    val monitorPillBounds = remember { mutableStateMapOf<Int, Rect>() }
    var flingWindow by remember { mutableStateOf<RunningWindowItem?>(null) }
    var flingFingerRoot by remember { mutableStateOf(Offset.Zero) }
    var flingTarget by remember { mutableStateOf<HubFlingTarget?>(null) }
    var flingToastText by remember { mutableStateOf<String?>(null) }
    var flingToastToken by remember { mutableIntStateOf(0) }

    val latestState by rememberUpdatedState(state)
    val latestOnSelectMonitor by rememberUpdatedState(onSelectMonitor)
    val latestOnFocusWindow by rememberUpdatedState(onFocusWindow)
    val latestOnMoveWindowToMonitor by rememberUpdatedState(onMoveWindowToMonitor)

    val hubCtx = LocalContext.current
    var showHubFlingTutorial by remember { mutableStateOf(false) }

    LaunchedEffect(flingEnabled, state.windows.isNotEmpty()) {
        if (flingEnabled && state.windows.isNotEmpty() && !showHubFlingTutorial) {
            if (OnboardingStore.shouldShow(hubCtx, OnboardingModule.HubFling)) {
                delay(420L)
                if (OnboardingStore.shouldShow(hubCtx, OnboardingModule.HubFling)) {
                    showHubFlingTutorial = true
                }
            }
        }
    }

    LaunchedEffect(flingToastToken) {
        if (flingToastToken > 0 && flingToastText != null) {
            delay(2600L)
            flingToastText = null
        }
    }

    LaunchedEffect(flingEnabled) {
        if (!flingEnabled) {
            flingWindow = null
            flingTarget = null
        }
    }

    LaunchedEffect(state.monitors) {
        val validIndices = state.monitors.mapTo(HashSet()) { it.index }
        val stale = monitorPillBounds.keys.filter { it !in validIndices }
        stale.forEach { monitorPillBounds.remove(it) }
    }

    fun resolveFlingTarget(posInRoot: Offset): HubFlingTarget? {
        val slopPx = with(density) { 10.dp.toPx() }
        for ((monIdx, rect) in monitorPillBounds) {
            if (!rect.isEmpty && rect.inflate(slopPx).contains(posInRoot)) {
                return HubFlingTarget.MonitorPill(monIdx)
            }
        }
        if (!tvBounds.isEmpty && tvBounds.contains(posInRoot)) {
            val cur = latestState.currentMonitorIndex
            if (latestState.monitors.any { it.index == cur }) {
                return HubFlingTarget.TvPreview(cur)
            }
        }
        return null
    }

    val handleFlingStart: (RunningWindowItem, Offset) -> Unit = { win, rootPos ->
        playTouchHaptic(hubCtx, currentFeedbackPrefs.uiHaptic)
        flingWindow = win
        flingFingerRoot = rootPos
        flingTarget = resolveFlingTarget(rootPos)
    }

    val handleFlingMove: (Offset) -> Unit = { rootPos ->
        flingFingerRoot = rootPos
        val nextTarget = resolveFlingTarget(rootPos)
        if (nextTarget != flingTarget) {
            if (nextTarget != null) {
                playTouchHaptic(hubCtx, currentFeedbackPrefs.uiHaptic)
            }
            flingTarget = nextTarget
        }
    }

    val handleFlingCancel: () -> Unit = {
        flingWindow = null
        flingTarget = null
    }

    val handleFlingEnd: () -> Unit = {
        val droppedWin = flingWindow
        val droppedTarget = flingTarget
        flingWindow = null
        flingTarget = null
        if (droppedWin != null && droppedTarget != null) {
            val st = latestState
            val targetMonIdx = droppedTarget.targetMonitorIndex
            val targetMon = st.monitors.firstOrNull { it.index == targetMonIdx }
            if (targetMon != null) {
                playTouchHaptic(hubCtx, currentFeedbackPrefs.uiHaptic)
                val monTitle = s.monitorTitle(targetMon.index, targetMon.primary, targetMon.isVirtual, targetMon.slot)
                val winLabel = droppedWin.title.ifBlank { droppedWin.appName }
                if (droppedWin.monitor == targetMonIdx) {
                    if (st.currentMonitorIndex != targetMonIdx) {
                        latestOnSelectMonitor(targetMonIdx)
                    }
                    if (st.activeWindow?.hwnd != droppedWin.hwnd) {
                        latestOnFocusWindow(droppedWin)
                    }
                    flingToastText = if (s.isEn) {
                        "Focused \"$winLabel\" on $monTitle (tap preview for fullscreen)"
                    } else {
                        "已在 $monTitle 置顶「$winLabel」（点击预览进入全屏）"
                    }
                } else {
                    latestOnMoveWindowToMonitor(droppedWin, targetMonIdx)
                    flingToastText = if (s.isEn) {
                        "Moved \"$winLabel\" to $monTitle (tap preview for fullscreen)"
                    } else {
                        "已将「$winLabel」移至 $monTitle（点击预览进入全屏）"
                    }
                }
                flingToastToken += 1
            }
        }
    }

    val hotMonitorPillIndex = (flingTarget as? HubFlingTarget.MonitorPill)?.monitorIndex
    val isTvDropHot = flingTarget is HubFlingTarget.TvPreview

    Box(
        modifier = Modifier
            .fillMaxSize()
            .onGloballyPositioned { hubRootOrigin = it.positionInRoot() },
    ) {
        AmbientWallpaperBackground()

        BoxWithConstraints(
            modifier = Modifier
                .fillMaxSize()
                .statusBarsPadding()
                .navigationBarsPadding()
                .displayCutoutPadding(),
        ) {
            val compactDock = maxWidth < 480.dp || maxHeight < 520.dp
            val dockH = if (compactDock) 58f else 72f
            val dockRoom = if (showFloatingDock) dockH + 14f else 0f
            val stackedBottomClearance = if (showFloatingDock) (dockRoom + 24f).dp else 20.dp

            // First pass on the whole area decides the arrangement, which picks the top bar;
            // the second pass below sizes everything in the space that is really left.
            val sideBySide = HubLayout.compute(
                w = maxWidth.value - HUB_PAD_H * 2,
                h = maxHeight.value - 58f,
                pcRatio = mainRatio,
                dockRoom = dockRoom,
            ).sideBySide
            val compactBar = sideBySide && maxHeight < 520.dp
            val showSpacesPill = state.sessionPhase == SessionPhase.Connected || state.monitors.isNotEmpty()
            val canCreateVirtual = state.sessionPhase == SessionPhase.Connected &&
                state.monitors.count { it.isVirtual } < MAX_VIRTUAL_DISPLAYS

            var sideDockX by remember { mutableStateOf(0f) }
            var sideDockW by remember { mutableStateOf(0f) }

            if (sideBySide) {
                val availH = maxHeight
                val topBarH = if (compactBar) 44.dp else 48.dp
                val contentTopOffset = topBarH + 4.dp
                val layout = HubLayout.compute(
                    w = (maxWidth.value - HUB_PAD_H * 2).coerceAtLeast(1f),
                    h = (availH.value - contentTopOffset.value).coerceAtLeast(1f),
                    pcRatio = mainRatio,
                    dockRoom = dockRoom,
                    forceSide = true,
                )
                sideDockX = HUB_PAD_H + layout.tv.x
                sideDockW = layout.tv.w

                // In landscape side-by-side mode, the Dock sits over AmbientWallpaperBackground
                // beneath the left TV (no cards scroll behind it), so glassBackdrop is never recorded.
                Box(modifier = Modifier.fillMaxSize()) {
                    // Right window card grid spans full screen height and scrolls smoothly under the
                    // floating top bar with a soft top-edge feather fade (no mid-air hard clip).
                    // Dock sits strictly under the left TV, so right cards only need 24dp bottom breathing room.
                    MissionControlWindowsSection(
                        windows = orderedWindows,
                        appIcons = assets.appIcons,
                        windowThumbs = assets.windowThumbs,
                        selectedWindowHwnd = state.activeWindow?.hwnd,
                        pinnedAppKey = dockPinnedApp,
                        pulseToken = dockPulseToken,
                        columns = layout.columns,
                        topClearance = contentTopOffset,
                        bottomClearance = 24.dp,
                        topFeather = true,
                        onTapWindow = onFocusWindow,
                        flingEnabled = flingEnabled,
                        draggingWindowHwnd = flingWindow?.hwnd,
                        onFlingStart = handleFlingStart,
                        onFlingMove = handleFlingMove,
                        onFlingEnd = handleFlingEnd,
                        onFlingCancel = handleFlingCancel,
                        modifier = Modifier
                            .offset(x = (HUB_PAD_H + layout.list.x).dp, y = 0.dp)
                            .size(width = layout.list.w.dp, height = availH),
                    )
                    HubLiveDesktop(
                        state = state,
                        tvWidthDp = layout.tv.w,
                        tvHeightDp = layout.tv.h,
                        cornerRadius = HUB_TV_RADIUS,
                        halo = halo,
                        isDropHot = isTvDropHot,
                        onEnterFullscreen = onEnterFullscreen,
                        onOpenCreateVirtualDisplay = onOpenCreateVirtualDisplay,
                        onInstallVirtualDisplayDriver = onInstallVirtualDisplayDriver,
                        onReconnect = onReconnect,
                        onSurfaceReady = onSurfaceReady,
                        onSurfaceDestroyed = onSurfaceDestroyed,
                        modifier = Modifier
                            .offset(
                                x = (HUB_PAD_H + layout.tv.x).dp,
                                y = contentTopOffset + layout.tv.y.dp,
                            )
                            .size(layout.tv.w.dp, layout.tv.h.dp)
                            .onGloballyPositioned { tvBounds = it.boundsInRoot() },
                    )
                    WideHubTopBar(
                        state = state,
                        liveStats = liveStats,
                        compact = compactBar,
                        showSpacesPill = showSpacesPill,
                        canCreateVirtual = canCreateVirtual,
                        hotMonitorIndex = hotMonitorPillIndex,
                        onMonitorPillBounds = { idx, rect -> monitorPillBounds[idx] = rect },
                        onBackToDevices = onBackToDevices,
                        onSelectMonitor = onSelectMonitor,
                        onOpenCreateVirtualDisplay = onOpenCreateVirtualDisplay,
                        onCloseVirtualDisplay = onCloseVirtualDisplay,
                        onToggleOrientation = onToggleOrientation,
                        modifier = Modifier.align(Alignment.TopStart),
                    )
                }
            } else {
                Column(modifier = Modifier.fillMaxSize()) {
                    PortraitHubTopBar(
                        state = state,
                        liveStats = liveStats,
                        onBackToDevices = onBackToDevices,
                        onToggleOrientation = onToggleOrientation,
                    )
                    if (showSpacesPill) {
                        Box(Modifier.fillMaxWidth().padding(top = 2.dp, bottom = 6.dp), contentAlignment = Alignment.Center) {
                            MonitorSpacesPill(
                                monitors = state.monitors,
                                currentIndex = state.currentMonitorIndex,
                                canCreate = canCreateVirtual,
                                hotMonitorIndex = hotMonitorPillIndex,
                                onMonitorPillBounds = { idx, rect -> monitorPillBounds[idx] = rect },
                                onSelect = onSelectMonitor,
                                onOpenCreate = if (state.hostMac) null else onOpenCreateVirtualDisplay,
                                onCloseVirtual = if (state.hostMac) null else onCloseVirtualDisplay,
                            )
                        }
                    }

                    BoxWithConstraints(
                        modifier = Modifier
                            .fillMaxWidth()
                            .weight(1f)
                            .padding(start = HUB_PAD_H.dp, end = HUB_PAD_H.dp, top = 4.dp),
                    ) {
                        val layout = HubLayout.compute(
                            w = maxWidth.value,
                            h = maxHeight.value,
                            pcRatio = mainRatio,
                            dockRoom = dockRoom,
                            forceSide = false,
                        )
                        val listBox = DpBox(0f, 0f, layout.list.w, layout.list.y + layout.list.h)
                        val stackedTrayActive = remember(
                            state.monitors,
                            state.currentMonitorIndex,
                            state.sessionPhase,
                            state.hintCode,
                            state.hasFirstFrame,
                            state.streamMeta.width,
                            state.streamMeta.height,
                            layout.tv.w,
                            layout.tv.h,
                        ) {
                            computeHubStage(state, layout.tv.w, layout.tv.h, HUB_TV_RADIUS.value).second
                        }
                        // Keep the frosted backdrop snapshot alive through the 200ms tray fade-out
                        // so switching from portrait/ultrawide back to full-bleed never pops blank.
                        var stackedTrayBackdropAlive by remember { mutableStateOf(stackedTrayActive) }
                        LaunchedEffect(stackedTrayActive) {
                            if (stackedTrayActive) {
                                stackedTrayBackdropAlive = true
                            } else {
                                delay(240L)
                                stackedTrayBackdropAlive = false
                            }
                        }
                        // Isolate glassBackdropSource strictly to the window grid that scrolls
                        // behind the floating TV tray and Dock — never wrap animated HubLiveDesktop inside it.
                        MissionControlWindowsSection(
                            windows = orderedWindows,
                            appIcons = assets.appIcons,
                            windowThumbs = assets.windowThumbs,
                            selectedWindowHwnd = state.activeWindow?.hwnd,
                            pinnedAppKey = dockPinnedApp,
                            pulseToken = dockPulseToken,
                            columns = layout.columns,
                            topClearance = (layout.list.y + 6f).dp,
                            bottomClearance = stackedBottomClearance,
                            topFeather = false,
                            onTapWindow = onFocusWindow,
                            flingEnabled = flingEnabled,
                            draggingWindowHwnd = flingWindow?.hwnd,
                            onFlingStart = handleFlingStart,
                            onFlingMove = handleFlingMove,
                            onFlingEnd = handleFlingEnd,
                            onFlingCancel = handleFlingCancel,
                            modifier = Modifier
                                .offset(listBox.x.dp, listBox.y.dp)
                                .size(listBox.w.dp, listBox.h.dp)
                                .glassBackdropSource(glassBackdrop, active = showFloatingDock || stackedTrayBackdropAlive),
                        )
                        HubLiveDesktop(
                            state = state,
                            tvWidthDp = layout.tv.w,
                            tvHeightDp = layout.tv.h,
                            cornerRadius = HUB_TV_RADIUS,
                            halo = halo,
                            backdrop = glassBackdrop,
                            isDropHot = isTvDropHot,
                            onEnterFullscreen = onEnterFullscreen,
                            onOpenCreateVirtualDisplay = onOpenCreateVirtualDisplay,
                            onInstallVirtualDisplayDriver = onInstallVirtualDisplayDriver,
                            onReconnect = onReconnect,
                            onSurfaceReady = onSurfaceReady,
                            onSurfaceDestroyed = onSurfaceDestroyed,
                            modifier = Modifier
                                .offset(layout.tv.x.dp, layout.tv.y.dp)
                                .size(layout.tv.w.dp, layout.tv.h.dp)
                                .onGloballyPositioned { tvBounds = it.boundsInRoot() },
                        )
                    }
                }
            }

            // Outer rotating halo + crisp 1.5dp luminous edge ring (drawn only when connected,
            // outside the glassBackdropSource so the halo's turning never re-blurs the Dock).
            if (showHalo) {
                Box(
                    Modifier
                        .matchParentSize()
                        .onGloballyPositioned { haloOrigin = it.positionInRoot() }
                        .ambientHalo(halo, { tvBounds.translate(-haloOrigin) }, HUB_TV_RADIUS, isDark = c.isDark),
                )
            }

            // Floating Liquid Glass Dock with spring `dock-in` entrance:
            // - Side-by-side: strictly centered directly beneath the left TV (never covers right cards!)
            // - Stacked: centered at the bottom with 14dp breathing margin
            val dockContainerMod = if (sideBySide && sideDockW > 0f) {
                Modifier
                    .align(Alignment.BottomStart)
                    .offset(x = sideDockX.dp)
                    .width(sideDockW.dp)
                    .padding(bottom = 10.dp)
            } else {
                Modifier
                    .align(Alignment.BottomCenter)
                    .padding(horizontal = 12.dp)
                    .padding(bottom = 14.dp)
            }
            Box(
                modifier = dockContainerMod,
                contentAlignment = Alignment.BottomCenter,
            ) {
                AnimatedVisibility(
                    visible = showFloatingDock,
                    enter = fadeIn(tween(240)) +
                        slideInVertically(
                            initialOffsetY = { (it * 0.7f).toInt().coerceAtLeast(36) },
                            animationSpec = spring(dampingRatio = 0.76f, stiffness = 360f),
                        ) +
                        scaleIn(
                            initialScale = 0.92f,
                            animationSpec = spring(dampingRatio = 0.76f, stiffness = 360f),
                        ),
                    exit = fadeOut(tween(150)) + slideOutVertically(tween(150)) { it / 2 },
                ) {
                    MacOsFloatingDock(
                        appGroups = appGroups,
                        appIcons = assets.appIcons,
                        dockIcons = assets.dockIcons,
                        selectedAppKey = dockPinnedApp,
                        backdrop = if (sideBySide) null else glassBackdrop,
                        compact = compactDock,
                        onSelectAll = { dockPinnedApp = null },
                        onTapApp = { key ->
                            if (dockPinnedApp == key) {
                                dockPinnedApp = null
                            } else {
                                dockPinnedApp = key
                                dockPulseToken += 1
                            }
                        },
                    )
                }
            }
        }

        // P2 Hub Mission Control Fling floating glass drag ghost pill
        val activeFlingWin = flingWindow
        if (activeFlingWin != null) {
            var ghostWidthPx by remember { mutableIntStateOf(0) }
            var ghostHeightPx by remember { mutableIntStateOf(0) }
            val liftPx = with(density) { 34.dp.toPx() }
            val ghostLabel = activeFlingWin.title.ifBlank { activeFlingWin.appName }
            Box(
                modifier = Modifier
                    .zIndex(50f)
                    .onGloballyPositioned {
                        ghostWidthPx = it.size.width
                        ghostHeightPx = it.size.height
                    }
                    .offset {
                        val localPos = flingFingerRoot - hubRootOrigin
                        IntOffset(
                            x = (localPos.x - ghostWidthPx * 0.5f).roundToInt(),
                            y = (localPos.y - ghostHeightPx * 0.5f - liftPx).roundToInt(),
                        )
                    }
                    .widthIn(max = 260.dp)
                    .shadow(
                        elevation = 16.dp,
                        shape = CircleShape,
                        ambientColor = Color(0x73000000),
                        spotColor = Color(0x73000000),
                    )
                    .clip(CircleShape)
                    .background(Color(0xE01C1E24))
                    .border(
                        width = 1.dp,
                        color = if (flingTarget != null) Color(0xEBFFFFFF) else Color(0x42FFFFFF),
                        shape = CircleShape,
                    )
                    .padding(horizontal = 14.dp, vertical = 8.dp),
            ) {
                Text(
                    text = if (s.isEn) "Fling to Display · $ghostLabel" else "甩至屏幕 · $ghostLabel",
                    color = Color.White,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        // P2 Hub Fling feedback toast pill
        AnimatedVisibility(
            visible = flingToastText != null,
            enter = fadeIn(tween(180)) + slideInVertically(tween(220)) { it / 2 },
            exit = fadeOut(tween(180)) + slideOutVertically(tween(180)) { it / 2 },
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .navigationBarsPadding()
                .padding(
                    start = 18.dp,
                    end = 18.dp,
                    bottom = if (showFloatingDock) 92.dp else 24.dp,
                )
                .zIndex(45f),
        ) {
            val msg = flingToastText.orEmpty()
            Box(
                modifier = Modifier
                    .shadow(
                        elevation = 12.dp,
                        shape = CircleShape,
                        ambientColor = Color(0x66000000),
                        spotColor = Color(0x66000000),
                    )
                    .clip(CircleShape)
                    .background(Color(0xE618191D))
                    .border(0.85.dp, Color(0x2EFFFFFF), CircleShape)
                    .padding(horizontal = 14.dp, vertical = 8.dp),
            ) {
                Text(
                    text = msg,
                    color = Color.White,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        // Module 1: Hub Card-Fling-to-Display animated tutorial (shown once per user)
        AnimatedVisibility(
            visible = showHubFlingTutorial,
            enter = fadeIn(tween(200)),
            exit = fadeOut(tween(150)),
            modifier = Modifier
                .fillMaxSize()
                .zIndex(60f),
        ) {
            HubFlingTutorialOverlay(
                isEn = s.isEn,
                onDismiss = {
                    showHubFlingTutorial = false
                    OnboardingStore.markSeen(hubCtx, OnboardingModule.HubFling)
                },
            )
        }
    }
}

private const val HUB_PAD_H = 14f
private val HUB_TV_RADIUS = 14.dp

@Composable
private fun PortraitHubTopBar(
    state: RcUiState,
    liveStats: State<LiveStats>,
    onBackToDevices: () -> Unit,
    onToggleOrientation: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val devName = state.activeDevice?.name ?: if (state.hostMac) "Mac" else "Windows"
    val connStatus = formatConnectionStatus(state, liveStats.value, s)
    val isLive = state.sessionPhase == SessionPhase.Connected

    Box(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .padding(horizontal = 10.dp, vertical = 4.dp),
    ) {
        NavBackButton(
            onClick = onBackToDevices,
            modifier = Modifier.align(Alignment.CenterStart),
        )

        Row(
            modifier = Modifier
                .align(Alignment.Center)
                .padding(horizontal = 52.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (isLive) {
                StatusDot(color = c.green, size = 6.dp)
            }
            Text(
                text = devName,
                color = c.label,
                style = TextStyle(
                    fontSize = 16.sp,
                    lineHeight = 19.sp,
                    fontWeight = FontWeight.SemiBold,
                    platformStyle = PlatformTextStyle(includeFontPadding = false),
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            if (connStatus.isNotEmpty()) {
                Text(
                    text = connStatus,
                    color = c.label2,
                    style = TextStyle(
                        fontSize = 12.5.sp,
                        lineHeight = 15.sp,
                        fontWeight = FontWeight.Medium,
                        fontFeatureSettings = "tnum",
                        platformStyle = PlatformTextStyle(includeFontPadding = false),
                    ),
                    maxLines = 1,
                )
            }
        }

        LiquidNavCircleButton(
            onClick = onToggleOrientation,
            contentDescription = s.rotateScreen,
            modifier = Modifier.align(Alignment.CenterEnd),
        ) {
            Icon(
                imageVector = Icons.Rounded.ScreenRotation,
                contentDescription = null,
                tint = c.label,
                modifier = Modifier.size(18.dp),
            )
        }
    }
}

@Composable
private fun WideHubTopBar(
    state: RcUiState,
    liveStats: State<LiveStats>,
    compact: Boolean,
    showSpacesPill: Boolean,
    canCreateVirtual: Boolean,
    hotMonitorIndex: Int? = null,
    onMonitorPillBounds: ((Int, Rect) -> Unit)? = null,
    onBackToDevices: () -> Unit,
    onSelectMonitor: (Int) -> Unit,
    onOpenCreateVirtualDisplay: () -> Unit,
    onCloseVirtualDisplay: (String) -> Unit,
    onToggleOrientation: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val devName = state.activeDevice?.name ?: if (state.hostMac) "Mac" else "Windows"
    val connStatus = formatConnectionStatus(state, liveStats.value, s)
    val isLive = state.sessionPhase == SessionPhase.Connected

    Row(
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = if (compact) 44.dp else 48.dp)
            .padding(
                start = if (compact) 14.dp else 16.dp,
                end = if (compact) 14.dp else 16.dp,
                top = 4.dp,
                bottom = 2.dp,
            ),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(7.dp),
        ) {
            NavBackButton(
                onClick = onBackToDevices,
                compact = compact,
            )

            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (isLive) {
                    StatusDot(color = c.green, size = 6.dp)
                }
                Text(
                    text = devName,
                    color = c.label,
                    style = TextStyle(
                        fontSize = 15.sp,
                        lineHeight = 18.sp,
                        fontWeight = FontWeight.SemiBold,
                        platformStyle = PlatformTextStyle(includeFontPadding = false),
                    ),
                    maxLines = 1,
                )
                if (connStatus.isNotEmpty()) {
                    Text(
                        text = connStatus,
                        color = c.label2,
                        style = TextStyle(
                            fontSize = 12.5.sp,
                            lineHeight = 15.sp,
                            fontWeight = FontWeight.Medium,
                            fontFeatureSettings = "tnum",
                            platformStyle = PlatformTextStyle(includeFontPadding = false),
                        ),
                        maxLines = 1,
                    )
                }
            }
        }

        // Inline compact full-pill monitor switcher aligned over the left desktop video
        Box(
            modifier = Modifier.weight(1f),
            contentAlignment = Alignment.CenterStart,
        ) {
            if (showSpacesPill) {
                MonitorSpacesPill(
                    monitors = state.monitors,
                    currentIndex = state.currentMonitorIndex,
                    canCreate = canCreateVirtual,
                    hotMonitorIndex = hotMonitorIndex,
                    onMonitorPillBounds = onMonitorPillBounds,
                    onSelect = onSelectMonitor,
                    onOpenCreate = if (state.hostMac) null else onOpenCreateVirtualDisplay,
                    onCloseVirtual = if (state.hostMac) null else onCloseVirtualDisplay,
                )
            }
        }

        LiquidNavCircleButton(
            onClick = onToggleOrientation,
            contentDescription = s.rotateScreen,
            size = if (compact) 34.dp else 36.dp,
        ) {
            Icon(
                imageVector = Icons.Rounded.ScreenRotation,
                contentDescription = null,
                tint = c.label,
                modifier = Modifier.size(17.dp),
            )
        }
    }
}

/**
 * Compact centered full-rounded pill capsule (`999dp`) for monitors + `＋` create virtual display button.
 * Features a true gliding elastic selection thumb matching `android.html` `.mons` + `glideAll()`.
 */
@Composable
private fun MonitorSpacesPill(
    monitors: List<MonitorInfo>,
    currentIndex: Int,
    canCreate: Boolean,
    hotMonitorIndex: Int? = null,
    onMonitorPillBounds: ((Int, Rect) -> Unit)? = null,
    onSelect: (Int) -> Unit,
    onOpenCreate: (() -> Unit)?,
    onCloseVirtual: ((String) -> Unit)?,
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val density = LocalDensity.current
    val pillShape = RoundedCornerShape(999.dp)
    val tabBounds = remember { mutableStateMapOf<Int, Pair<Float, Float>>() }
    val activeBounds = tabBounds[currentIndex]

    val thumbLeftPx by animateFloatAsState(
        targetValue = activeBounds?.first ?: 0f,
        animationSpec = spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = 520f),
        label = "monThumbX",
    )
    val thumbWidthPx by animateFloatAsState(
        targetValue = activeBounds?.second ?: 0f,
        animationSpec = spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = 520f),
        label = "monThumbW",
    )

    Box(
        modifier = modifier
            .clip(pillShape)
            .background(c.segTrack)
            .padding(3.dp)
            .horizontalScroll(rememberScrollState()),
    ) {
        if (activeBounds != null && thumbWidthPx > 1f) {
            val leftDp = with(density) { thumbLeftPx.toDp() }
            val widthDp = with(density) { thumbWidthPx.toDp() }
            Box(
                modifier = Modifier
                    .offset(x = leftDp)
                    .width(widthDp)
                    .height(30.dp)
                    .then(
                        if (!c.isDark) {
                            Modifier.shadow(
                                elevation = 3.dp,
                                shape = pillShape,
                                ambientColor = Color(0x28000000),
                                spotColor = Color(0x28000000),
                            )
                        } else {
                            Modifier
                        },
                    )
                    .clip(pillShape)
                    .background(c.segThumb)
                    .border(
                        width = 0.5.dp,
                        color = if (c.isDark) Color(0x2EFFFFFF) else Color(0x59FFFFFF),
                        shape = pillShape,
                    ),
            )
        }

        Row(
            horizontalArrangement = Arrangement.spacedBy(2.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            monitors.forEach { m ->
                val active = m.index == currentIndex
                val isDropHot = hotMonitorIndex == m.index
                val kindLabel = s.monitorKind(m.kind)
                val textColor by animateColorAsState(
                    targetValue = if (active || isDropHot) c.label else c.label2,
                    animationSpec = tween(180),
                    label = "monTabCol",
                )
                val hotScale by animateFloatAsState(
                    targetValue = if (isDropHot) 1.05f else 1f,
                    animationSpec = spring(dampingRatio = 0.72f, stiffness = 500f),
                    label = "monHotScale",
                )

                Row(
                    modifier = Modifier
                        .onGloballyPositioned { coords ->
                            tabBounds[m.index] = coords.positionInParent().x to coords.size.width.toFloat()
                            onMonitorPillBounds?.invoke(m.index, coords.boundsInRoot())
                        }
                        .graphicsLayer {
                            scaleX = hotScale
                            scaleY = hotScale
                        }
                        .drawBehind {
                            if (isDropHot) {
                                val spread = 3.dp.toPx()
                                val r = size.height * 0.5f + spread
                                drawRoundRect(
                                    color = if (c.isDark) Color(0x2EFFFFFF) else Color(0x330A84FF),
                                    topLeft = Offset(-spread, -spread),
                                    size = Size(size.width + spread * 2f, size.height + spread * 2f),
                                    cornerRadius = CornerRadius(r, r),
                                )
                            }
                        }
                        .clip(pillShape)
                        .then(
                            if (isDropHot) {
                                Modifier
                                    .background(if (c.isDark) Color(0x24FFFFFF) else Color(0x1F0A84FF))
                                    .border(
                                        width = 2.dp,
                                        color = if (c.isDark) Color(0xEBFFFFFF) else c.accent,
                                        shape = pillShape,
                                    )
                            } else {
                                Modifier
                            },
                        )
                        .height(30.dp)
                        .liquidPress(pressedScale = 0.94f) { onSelect(m.index) }
                        .padding(start = 12.dp, end = if (m.isVirtual && m.id.isNotEmpty() && onCloseVirtual != null) 8.dp else 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Text(
                        text = s.monitorTitle(m.index, m.primary, m.isVirtual, m.slot),
                        color = textColor,
                        style = TextStyle(
                            fontSize = 12.5.sp,
                            lineHeight = 15.sp,
                            fontWeight = FontWeight.SemiBold,
                            platformStyle = PlatformTextStyle(includeFontPadding = false),
                        ),
                        maxLines = 1,
                    )
                    if (m.isVirtual && kindLabel.isNotEmpty()) {
                        Box(
                            modifier = Modifier
                                .clip(pillShape)
                                .background(c.bgField)
                                .padding(horizontal = 6.dp, vertical = 1.dp),
                        ) {
                            Text(
                                text = kindLabel,
                                color = c.label2,
                                style = TextStyle(
                                    fontSize = 10.sp,
                                    lineHeight = 12.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    platformStyle = PlatformTextStyle(includeFontPadding = false),
                                ),
                                maxLines = 1,
                            )
                        }
                    }
                    if (m.shortRes.isNotEmpty()) {
                        Text(
                            text = m.shortRes,
                            color = textColor.copy(alpha = 0.58f),
                            style = TextStyle(
                                fontSize = 11.sp,
                                lineHeight = 13.sp,
                                fontWeight = FontWeight.Medium,
                                platformStyle = PlatformTextStyle(includeFontPadding = false),
                            ),
                            maxLines = 1,
                        )
                    }
                    if (m.isVirtual && m.id.isNotEmpty() && onCloseVirtual != null) {
                        Box(
                            modifier = Modifier
                                .size(17.dp)
                                .clip(CircleShape)
                                .background(if (c.isDark) Color(0x1CFFFFFF) else Color(0x14000000))
                                .liquidPress(pressedScale = 0.86f) { onCloseVirtual(m.id) },
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.Close,
                                contentDescription = s.closeVirtualDisplay,
                                tint = textColor.copy(alpha = 0.82f),
                                modifier = Modifier.size(10.dp),
                            )
                        }
                    }
                }
            }

            if (onOpenCreate != null) Box(
                modifier = Modifier
                    .alpha(if (canCreate) 1f else 0.35f)
                    .size(30.dp)
                    .clip(pillShape)
                    .liquidPress(enabled = canCreate, pressedScale = 0.9f, onClick = onOpenCreate),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = Icons.Rounded.Add,
                    contentDescription = s.createVirtualDisplay,
                    tint = c.label2,
                    modifier = Modifier.size(15.dp),
                )
            }
        }
    }
}

private fun smoothstep(e0: Float, e1: Float, x: Float): Float {
    val t = ((x - e0) / (e1 - e0)).coerceIn(0f, 1f)
    return t * t * (3f - 2f * t)
}

/**
 * Exact Kotlin port of `ambientGlowCss(rgb, isDark)` in `android.html`:
 * - Chroma-gated (`smoothstep(0.08, 0.34, chroma)`): pure white docs & monochrome dark terminals
 *   yield `Color.Transparent` so the frosted stage stays crystal clean with zero muddy gray wash.
 * - Colorful scenes produce a theme-safe luminance-clamped radial wash fading gently to 0.
 */
private fun computeChromaGatedAmbient(
    r: Float,
    g: Float,
    b: Float,
    isDark: Boolean,
): Pair<Color, Color> {
    val mx = maxOf(r, g, b)
    val mn = minOf(r, g, b)
    val chroma = mx - mn
    val w = smoothstep(0.08f, 0.34f, chroma)
    if (w <= 0.01f) return Color.Transparent to Color.Transparent
    val l = (mx + mn) * 0.5f
    val sRaw = if (chroma > 1e-4f) {
        if (l > 0.5f) chroma / (2f - mx - mn) else chroma / (mx + mn)
    } else {
        0f
    }
    val hDeg = when {
        chroma <= 1e-4f -> 0f
        mx == r -> (((g - b) / chroma) + if (g < b) 6f else 0f) * 60f
        mx == g -> (((b - r) / chroma) + 2f) * 60f
        else -> (((r - g) / chroma) + 4f) * 60f
    }
    val s = if (isDark) (sRaw * 0.85f).coerceIn(0.48f, 0.78f) else (sRaw * 0.75f).coerceIn(0.38f, 0.68f)
    val lum = if (isDark) 0.52f else 0.62f
    // HSL -> RGB
    val cVal = (1f - kotlin.math.abs(2f * lum - 1f)) * s
    val xVal = cVal * (1f - kotlin.math.abs((hDeg / 60f) % 2f - 1f))
    val mVal = lum - cVal * 0.5f
    val (rr, gg, bb) = when {
        hDeg < 60f -> Triple(cVal, xVal, 0f)
        hDeg < 120f -> Triple(xVal, cVal, 0f)
        hDeg < 180f -> Triple(0f, cVal, xVal)
        hDeg < 240f -> Triple(0f, xVal, cVal)
        hDeg < 300f -> Triple(xVal, 0f, cVal)
        else -> Triple(cVal, 0f, xVal)
    }
    val base = Color(
        red = (rr + mVal).coerceIn(0f, 1f),
        green = (gg + mVal).coerceIn(0f, 1f),
        blue = (bb + mVal).coerceIn(0f, 1f),
    )
    val a0 = (if (isDark) 0.36f else 0.25f) * w
    val a1 = (if (isDark) 0.14f else 0.09f) * w
    return base.copy(alpha = a0) to base.copy(alpha = a1)
}

private val PrismSweepColors = intArrayOf(
    0xFF5AC8FA.toInt(),
    0xFF0A84FF.toInt(),
    0xFFBF5AF2.toInt(),
    0xFFFF375F.toInt(),
    0xFFFF9F0A.toInt(),
    0xFF5AC8FA.toInt(),
)

private const val PRISM_MASK_SCALE = 0.5f

/**
 * Pre-baked half-res ALPHA_8 elliptical edge mask for `.tv-prism` inside [HubLiveDesktop].
 * Only the [SweepGradient] local matrix rotates each frame — zero rotated geometry, zero
 * offscreen compositing layer, zero BlendMode.DstOut, silky edge-only prismatic refraction.
 */
private class PrismEdgeCache {
    private var w = 0f
    private var h = 0f
    private var cornerPx = 0f
    var mask: Bitmap? = null
        private set
    val dst = RectF()
    val matrix = Matrix()
    var shader: SweepGradient? = null
        private set
    val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)

    fun release() {
        mask?.recycle()
        mask = null
    }

    fun update(w: Float, h: Float, cornerPx: Float) {
        if (mask != null && w == this.w && h == this.h && cornerPx == this.cornerPx) return
        this.w = w
        this.h = h
        this.cornerPx = cornerPx
        val bw = ceil(w * PRISM_MASK_SCALE).toInt().coerceAtLeast(1)
        val bh = ceil(h * PRISM_MASK_SCALE).toInt().coerceAtLeast(1)
        mask?.recycle()
        val bmp = Bitmap.createBitmap(bw, bh, Bitmap.Config.ALPHA_8)
        val cv = AndroidCanvas(bmp)
        cv.scale(PRISM_MASK_SCALE, PRISM_MASK_SCALE)
        // Smooth elliptical radial fade matching CSS `.tv-prism`:
        // alpha = 0 across the center (0..42%), soft rise through 72%, full alpha along outer perimeter (78..100%).
        val radial = RadialGradient(
            0f,
            0f,
            1f,
            intArrayOf(
                0x00000000,
                0x00000000,
                0x59000000,
                0xE6000000.toInt(),
                0xFF000000.toInt(),
            ),
            floatArrayOf(0f, 0.42f, 0.72f, 0.90f, 1f),
            Shader.TileMode.CLAMP,
        )
        val radMatrix = Matrix().apply {
            setScale(w * 0.56f, h * 0.56f)
            postTranslate(w * 0.5f, h * 0.5f)
        }
        radial.setLocalMatrix(radMatrix)
        val maskPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            shader = radial
        }
        cv.drawRoundRect(0f, 0f, w, h, cornerPx, cornerPx, maskPaint)
        mask = bmp
        dst.set(0f, 0f, w, h)
        shader = SweepGradient(w * 0.5f, h * 0.5f, PrismSweepColors, null)
        paint.shader = shader
    }
}

private fun computeHubStage(
    state: RcUiState,
    tvWidthDp: Float,
    tvHeightDp: Float,
    cornerRadiusDp: Float,
): Pair<HubStageFitResult, Boolean> {
    val noDisplay = state.hintCode == HINT_NO_DISPLAY
    val showPc = state.monitors.isNotEmpty() &&
        state.sessionPhase != SessionPhase.Connecting &&
        state.sessionPhase != SessionPhase.WaitingConsent
    val activeMon = state.monitors.getOrNull(state.currentMonitorIndex)
    val picSrcW = when {
        state.hasFirstFrame && state.streamMeta.width > 0 && state.streamMeta.height > 0 ->
            state.streamMeta.width.toFloat()
        activeMon != null && activeMon.width > 0 && activeMon.height > 0 ->
            activeMon.width.toFloat()
        else -> tvWidthDp
    }
    val picSrcH = when {
        state.hasFirstFrame && state.streamMeta.width > 0 && state.streamMeta.height > 0 ->
            state.streamMeta.height.toFloat()
        activeMon != null && activeMon.width > 0 && activeMon.height > 0 ->
            activeMon.height.toFloat()
        else -> tvHeightDp
    }
    val stage = HubStageFit.compute(tvWidthDp, tvHeightDp, picSrcW, picSrcH, cornerRadiusDp)
    return stage to (showPc && stage.tray && !noDisplay)
}

internal fun showHubNoDisplay(phase: SessionPhase, hintCode: Int): Boolean =
    hintCode == HINT_NO_DISPLAY && (phase == SessionPhase.Connecting ||
        phase == SessionPhase.WaitingConsent || phase == SessionPhase.Connected)

@Composable
private fun HubLiveDesktop(
    state: RcUiState,
    tvWidthDp: Float,
    tvHeightDp: Float,
    cornerRadius: Dp,
    halo: HaloState,
    onEnterFullscreen: () -> Unit,
    onOpenCreateVirtualDisplay: () -> Unit,
    onInstallVirtualDisplayDriver: () -> Unit,
    onReconnect: () -> Unit,
    onSurfaceReady: (Surface) -> Unit,
    onSurfaceDestroyed: (Surface) -> Unit,
    modifier: Modifier = Modifier,
    backdrop: GlassBackdrop? = null,
    isDropHot: Boolean = false,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val isLive = state.sessionPhase == SessionPhase.Connected
    val noDisplay = state.hintCode == HINT_NO_DISPLAY
    val showPc = state.monitors.isNotEmpty() &&
        state.sessionPhase != SessionPhase.Connecting &&
        state.sessionPhase != SessionPhase.WaitingConsent
    val outerShape = RoundedCornerShape(cornerRadius)
    val prismCache = remember { PrismEdgeCache() }
    DisposableEffect(prismCache) {
        onDispose { prismCache.release() }
    }

    // Always prefer live decoded stream dimensions so tapping a window on a portrait/ultrawide
    // monitor smoothly transitions into the Scheme 2 Liquid Glass tray even before monitor-tab sync.
    val (_, isTray) = remember(
        state.monitors,
        state.currentMonitorIndex,
        state.sessionPhase,
        state.hintCode,
        state.hasFirstFrame,
        state.streamMeta.width,
        state.streamMeta.height,
        tvWidthDp,
        tvHeightDp,
        cornerRadius,
    ) {
        computeHubStage(state, tvWidthDp, tvHeightDp, cornerRadius.value)
    }

    // Increment synchronously on monitor change so the GL renderer snapshots the previous
    // monitor's frame immediately (before the new monitor's keyframe arrives) for a seamless
    // cross-dissolve + aspect morph with zero veil flash.
    val activeMonKey = state.monitors.getOrNull(state.currentMonitorIndex)?.id
        ?.ifEmpty { state.currentMonitorIndex.toString() }
        ?: state.currentMonitorIndex.toString()
    var lastMonKey by remember { mutableStateOf<String?>(null) }
    var switchToken by remember { mutableIntStateOf(0) }
    if (lastMonKey != activeMonKey) {
        if (lastMonKey != null && isLive && state.hasFirstFrame && showPc) {
            switchToken += 1
        }
        lastMonKey = activeMonKey
    }

    // Smoothly fade the Liquid Glass tray backdrop in/out in lockstep with the GPU video morph
    // instead of abruptly toggling between a plain dark box and full glass+prism.
    val trayAlpha by animateFloatAsState(
        targetValue = if (isTray) 1f else 0f,
        animationSpec = tween(200, easing = FastOutSlowInEasing),
        label = "hubTrayAlpha",
    )

    // Event-driven chroma-gated ambient color sampled on GPU thread ONLY while in tray mode
    var sampledRgb by remember { mutableStateOf<Triple<Float, Float, Float>?>(null) }
    LaunchedEffect(isTray, state.currentMonitorIndex) {
        if (!isTray) sampledRgb = null
    }
    val (targetAmbCenter, targetAmbMid) = remember(sampledRgb, isTray, c.isDark) {
        val rgb = sampledRgb
        if (isTray && rgb != null) {
            computeChromaGatedAmbient(rgb.first, rgb.second, rgb.third, c.isDark)
        } else {
            Color.Transparent to Color.Transparent
        }
    }
    val ambCenterState = animateColorAsState(targetAmbCenter, tween(360), label = "ambC")
    val ambMidState = animateColorAsState(targetAmbMid, tween(360), label = "ambM")

    val trayVisible by remember { derivedStateOf { trayAlpha > 0.005f } }
    val frostedTray = backdrop != null && supportsBackdropBlur
    val opaqueFallbackTray = backdrop != null && !supportsBackdropBlur
    val trayFill = when {
        opaqueFallbackTray && c.isDark ->
            Brush.verticalGradient(listOf(Color(0xDE1A1C28), Color(0xEB0C0D14)))
        opaqueFallbackTray ->
            Brush.verticalGradient(listOf(Color(0xE3E2E9F5), Color(0xD9EBF0F8)))
        frostedTray && c.isDark ->
            Brush.verticalGradient(listOf(Color(0xA61C1E2A), Color(0xC70C0D14)))
        frostedTray ->
            Brush.verticalGradient(listOf(Color(0xA6E2E9F5), Color(0x8AEBF0F8)))
        c.isDark ->
            Brush.verticalGradient(listOf(Color(0x991C1E2A), Color(0xBD0C0D14)))
        else ->
            Brush.verticalGradient(listOf(Color(0x94E0E7F3), Color(0x70ECF0F8)))
    }
    val trayRim = if (c.isDark) {
        Brush.linearGradient(
            0.0f to Color(0x6BFFFFFF),
            0.32f to Color(0x1AFFFFFF),
            0.62f to Color(0x08FFFFFF),
            1.0f to Color(0x2EFFFFFF),
        )
    } else {
        Brush.linearGradient(
            0.0f to Color(0xFAFFFFFF),
            0.35f to Color(0x59FFFFFF),
            0.65f to Color(0x26FFFFFF),
            1.0f to Color(0xD1FFFFFF),
        )
    }
    val stageShadow = if (c.isDark) Color(0x94000000) else Color(0x3D14203C)
    val tvPlainBg = if (c.isDark) Color(0xFF101116) else Color(0xFFDFE4EE)
    val tvPlainRim = if (c.isDark) Color(0x1FFFFFFF) else Color(0x1A0F172A)
    val tvHotScale by animateFloatAsState(
        targetValue = if (isDropHot) 1.02f else 1f,
        animationSpec = spring(dampingRatio = 0.74f, stiffness = 460f),
        label = "tvHotScale",
    )

    Box(
        modifier = modifier
            .graphicsLayer {
                scaleX = tvHotScale
                scaleY = tvHotScale
            }
            .drawBehind {
                if (isDropHot) {
                    val spread = 6.dp.toPx()
                    val r = (cornerRadius + 6.dp).toPx()
                    drawRoundRect(
                        color = if (c.isDark) Color(0x29FFFFFF) else Color(0x2E0A84FF),
                        topLeft = Offset(-spread, -spread),
                        size = Size(size.width + spread * 2f, size.height + spread * 2f),
                        cornerRadius = CornerRadius(r, r),
                    )
                }
            }
            .shadow(
                elevation = if (c.isDark) 16.dp else 14.dp,
                shape = outerShape,
                ambientColor = stageShadow,
                spotColor = stageShadow,
            )
            .liquidPress(
                enabled = isLive && !noDisplay,
                pressedScale = 0.99f,
                onClick = onEnterFullscreen,
            ),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .clip(outerShape)
                .background(tvPlainBg)
                .border(
                    width = if (isDropHot) 2.dp else if (c.isDark) 0.75.dp else 0.5.dp,
                    color = if (isDropHot) {
                        if (c.isDark) Color(0xEBFFFFFF) else c.accent
                    } else {
                        tvPlainRim
                    },
                    shape = outerShape,
                ),
        ) {
            // Smoothly faded Liquid Glass tray layer beneath the transparent video TextureView:
            // frosted backdrop blur, translucent specular fill, prism edge refraction, ambient wash.
            if (trayVisible) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .graphicsLayer { alpha = trayAlpha }
                        .then(
                            if (frostedTray) {
                                Modifier.glassBackdropBlur(
                                    backdrop = backdrop!!,
                                    pageColor = c.bg,
                                    radius = 32.dp,
                                    saturation = 1.65f,
                                )
                            } else {
                                Modifier
                            },
                        )
                        .background(trayFill)
                        .drawBehind {
                            // Subtle Apple Liquid Glass top specular sheen matching `--stage-depth`
                            val r = cornerRadius.toPx().coerceAtMost(size.minDimension / 2f)
                            drawRoundRect(
                                brush = Brush.verticalGradient(
                                    0.0f to Color.White.copy(alpha = if (c.isDark) 0.11f else 0.34f),
                                    0.16f to Color.Transparent,
                                ),
                                cornerRadius = CornerRadius(r, r),
                            )
                        }
                        .border(0.95.dp, trayRim, outerShape),
                ) {
                    if (isLive) {
                        val prismAlpha = if (c.isDark) 0.17f else 0.13f
                        Canvas(modifier = Modifier.fillMaxSize()) {
                            val w = size.width
                            val h = size.height
                            if (w <= 0f || h <= 0f) return@Canvas
                            prismCache.update(w, h, cornerRadius.toPx())
                            val mask = prismCache.mask ?: return@Canvas
                            prismCache.matrix.setRotate(halo.angle.floatValue, w * 0.5f, h * 0.5f)
                            prismCache.shader?.setLocalMatrix(prismCache.matrix)
                            prismCache.paint.alpha = (prismAlpha * 255f).roundToInt()
                            drawContext.canvas.nativeCanvas.drawBitmap(mask, null, prismCache.dst, prismCache.paint)
                        }
                    }

                    Canvas(modifier = Modifier.fillMaxSize()) {
                        val ambCenter = ambCenterState.value
                        if (ambCenter.alpha <= 0.005f) return@Canvas
                        val ambMid = ambMidState.value
                        drawRect(
                            brush = Brush.radialGradient(
                                0.0f to ambCenter,
                                0.52f to ambMid,
                                0.86f to Color.Transparent,
                                center = center,
                                radius = maxOf(size.width, size.height) * 0.55f,
                            ),
                        )
                    }
                }
            }

            // Fixed-size transparent RGBA TextureView filling the outer TV box: GPU shader draws
            // the rounded floating video card, soft shadow, glass rim, smooth aspect morph, and
            // 1-FBO cross-dissolve — zero SurfaceView resize wobble and full Liquid Glass visibility.
            HubStageVideoSurface(
                streamWidth = state.streamMeta.width,
                streamHeight = state.streamMeta.height,
                outerCornerRadius = cornerRadius,
                darkTheme = c.isDark,
                switchToken = switchToken,
                onSurfaceReady = onSurfaceReady,
                onSurfaceDestroyed = onSurfaceDestroyed,
                sampleColor = isTray && isLive && state.hasFirstFrame,
                onDominantColor = { r, g, b ->
                    val prev = sampledRgb
                    if (prev == null ||
                        abs(prev.first - r) > 0.025f ||
                        abs(prev.second - g) > 0.025f ||
                        abs(prev.third - b) > 0.025f
                    ) {
                        sampledRgb = Triple(r, g, b)
                    }
                },
                modifier = Modifier.fillMaxSize(),
            )

            // Bottom-right translucent glass "进入全屏" pill matching android.html `.tv-full`
            if (isLive && state.hasFirstFrame && !noDisplay) {
                Row(
                    modifier = Modifier
                        .align(Alignment.BottomEnd)
                        .padding(10.dp)
                        .shadow(
                            elevation = 8.dp,
                            shape = RoundedCornerShape(999.dp),
                            ambientColor = Color(0x4D000000),
                            spotColor = Color(0x4D000000),
                        )
                        .height(28.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0xA314161C))
                        .border(0.75.dp, Color(0x3DFFFFFF), RoundedCornerShape(999.dp))
                        .liquidPress(pressedScale = 0.92f, onClick = onEnterFullscreen)
                        .padding(start = 10.dp, end = 11.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Icon(
                        imageVector = Icons.Rounded.OpenInFull,
                        contentDescription = null,
                        tint = Color.White,
                        modifier = Modifier.size(13.dp),
                    )
                    Text(
                        text = s.hubEnterFullscreen,
                        color = Color.White,
                        style = TextStyle(
                            fontSize = 12.sp,
                            lineHeight = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                            platformStyle = PlatformTextStyle(includeFontPadding = false),
                        ),
                        maxLines = 1,
                    )
                }
            }

            if (state.hintCode == HINT_ELEVATED && isLive && state.hasFirstFrame && state.hintMessage.isNotBlank()) {
                Box(
                    modifier = Modifier
                        .align(Alignment.TopCenter)
                        .padding(horizontal = 10.dp, vertical = 8.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0xD91A1610))
                        .border(0.75.dp, Color(0x80FFC865), RoundedCornerShape(999.dp))
                        .padding(horizontal = 10.dp, vertical = 5.dp),
                ) {
                    Text(
                        text = state.hintMessage,
                        color = Color(0xFFFFD480),
                        fontSize = 11.sp,
                        lineHeight = 14.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            // Theme-aware frosted overlay (`.tv-over` in android.html: light bright frost / dark obsidian frost)
            val showBlockingHint = state.hintCode != 0 && state.hintCode != HINT_ELEVATED
            val showOverlay = !isLive || !state.hasFirstFrame || showBlockingHint
            val showNoDisplay = showHubNoDisplay(state.sessionPhase, state.hintCode)
            val darkOverlay = c.isDark || showNoDisplay // Both no-display panels draw white text.
            val overBg = if (darkOverlay) Color(0xD10C0D12) else Color(0xDBF4F6FB)
            val overInk = if (darkOverlay) Color.White else Color(0xFF1D1D1F)
            val overPillBg = if (darkOverlay) Color(0x24FFFFFF) else Color(0xE0FFFFFF)
            val overPillBorder = if (darkOverlay) Color(0x3DFFFFFF) else Color(0x10000000)

            AnimatedVisibility(
                visible = showOverlay,
                enter = fadeIn(tween(240)),
                exit = fadeOut(tween(200)),
                modifier = Modifier.fillMaxSize(),
            ) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .background(overBg),
                    contentAlignment = Alignment.Center,
                ) {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                        modifier = Modifier.padding(horizontal = 24.dp)
                            .then(if (showNoDisplay) Modifier.verticalScroll(rememberScrollState()) else Modifier),
                    ) {
                        if (showNoDisplay) {
                            if (state.hostMac) {
                                MacNoDisplayHintContent(compact = true)
                            } else {
                                NoDisplayHintContent(
                                    vdriverStatus = state.vdriverStatus,
                                    vdriverError = state.vdriverError,
                                    compact = true,
                                    onInstallDriver = onInstallVirtualDisplayDriver,
                                    onOpenCreate = onOpenCreateVirtualDisplay,
                                )
                            }
                        } else when (state.sessionPhase) {
                            SessionPhase.Connecting, SessionPhase.WaitingConsent -> {
                                SubtleGlassRing(size = 58.dp, lightSurface = !c.isDark) {
                                    Icon(
                                        imageVector = if (state.hostMac) Icons.Outlined.DesktopMac else Icons.Outlined.DesktopWindows,
                                        contentDescription = null,
                                        tint = overInk.copy(alpha = 0.85f),
                                        modifier = Modifier.size(22.dp),
                                    )
                                }
                                Text(
                                    text = state.sessionMessage.ifEmpty {
                                        if (state.sessionPhase == SessionPhase.WaitingConsent) {
                                            s.hubWaitingConsent
                                        } else {
                                            s.hubConnecting
                                        }
                                    },
                                    color = overInk,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }

                            SessionPhase.Connected -> {
                                if (showBlockingHint) {
                                    Text(
                                        text = state.hintMessage,
                                        color = c.warnText,
                                        fontSize = 13.5.sp,
                                    )
                                } else {
                                    SubtleGlassRing(size = 58.dp, lightSurface = !c.isDark) {
                                        StatusDot(color = c.green, breathing = true, size = 11.dp)
                                    }
                                    Text(
                                        text = s.hubLoadingFrame,
                                        color = overInk.copy(alpha = 0.78f),
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.Medium,
                                    )
                                }
                            }

                            SessionPhase.Paused -> {
                                Text(
                                    text = state.sessionMessage,
                                    color = c.warnText,
                                    fontSize = 13.5.sp,
                                )
                            }

                            SessionPhase.Disconnected, SessionPhase.Error -> {
                                Text(
                                    text = state.sessionMessage.ifEmpty { s.hubDisconnected },
                                    color = c.redText,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                )
                            }

                            SessionPhase.Idle -> {}
                        }
                        if (showNoDisplay || state.sessionPhase == SessionPhase.Disconnected || state.sessionPhase == SessionPhase.Error) {
                            Row(
                                modifier = Modifier
                                    .shadow(
                                        elevation = 6.dp,
                                        shape = RoundedCornerShape(999.dp),
                                        ambientColor = Color(0x2E141E3C),
                                        spotColor = Color(0x2E141E3C),
                                    )
                                    .height(32.dp)
                                    .clip(RoundedCornerShape(999.dp))
                                    .background(overPillBg)
                                    .border(0.75.dp, overPillBorder, RoundedCornerShape(999.dp))
                                    .liquidPress(pressedScale = 0.93f, onClick = onReconnect)
                                    .padding(horizontal = 14.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(5.dp),
                            ) {
                                Icon(
                                    imageVector = Icons.Rounded.Refresh,
                                    contentDescription = null,
                                    tint = overInk,
                                    modifier = Modifier.size(14.dp),
                                )
                                Text(
                                    text = s.hubReconnect,
                                    color = overInk,
                                    fontSize = 12.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

/**
 * A2+ Mission Control window grid — zero redundant section header, zero filter chip row.
 * Tapping an app in the floating Dock floats its windows to index 0 and scrolls smoothly to top.
 */
@Composable
private fun MissionControlWindowsSection(
    windows: List<RunningWindowItem>,
    appIcons: Map<String, ImageBitmap>,
    windowThumbs: Map<Long, ImageBitmap>,
    selectedWindowHwnd: Long?,
    pinnedAppKey: String?,
    pulseToken: Int,
    columns: Int,
    topClearance: Dp,
    bottomClearance: Dp,
    topFeather: Boolean = false,
    onTapWindow: (RunningWindowItem) -> Unit,
    flingEnabled: Boolean = false,
    draggingWindowHwnd: Long? = null,
    onFlingStart: (RunningWindowItem, Offset) -> Unit = { _, _ -> },
    onFlingMove: (Offset) -> Unit = {},
    onFlingEnd: () -> Unit = {},
    onFlingCancel: () -> Unit = {},
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val gridState = rememberLazyGridState()
    val compact = false

    LaunchedEffect(pinnedAppKey, pulseToken) {
        if (windows.isNotEmpty()) {
            gridState.animateScrollToItem(0)
        }
    }

    val featherModifier = if (topFeather) {
        Modifier
            .graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen)
            .drawWithCache {
                val fadePx = 28.dp.toPx().coerceAtMost(size.height * 0.2f)
                val fade = Brush.verticalGradient(
                    0f to Color.Transparent, 0.5f to Color(0x99000000), 1f to Color.Black,
                    startY = 0f, endY = fadePx,
                )
                onDrawWithContent {
                    drawContent()
                    if (fadePx > 1f) drawRect(fade, size = Size(size.width, fadePx), blendMode = BlendMode.DstIn)
                }
            }
    } else {
        Modifier
    }

    Box(modifier = modifier.then(featherModifier)) {
        if (windows.isEmpty()) {
            Box(
                modifier = Modifier
                    .padding(top = topClearance)
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(15.dp))
                    .background(c.bgCard)
                    .padding(horizontal = 16.dp, vertical = 22.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = s.hubWaitingWindows,
                    color = c.label3,
                    fontSize = 12.sp,
                    lineHeight = 18.sp,
                )
            }
        } else {
            LazyVerticalGrid(
                state = gridState,
                columns = GridCells.Fixed(columns),
                modifier = Modifier
                    .fillMaxSize(),
                contentPadding = PaddingValues(top = topClearance, bottom = bottomClearance),
                horizontalArrangement = Arrangement.spacedBy(HubLayout.CARD_GAP.dp),
                verticalArrangement = Arrangement.spacedBy(HubLayout.CARD_GAP.dp),
            ) {
                items(windows, key = { it.id }) { win ->
                    val isPinned = pinnedAppKey != null && win.appKey == pinnedAppKey
                    val isSelected = selectedWindowHwnd != null && win.hwnd == selectedWindowHwnd
                    val isDragging = draggingWindowHwnd != null && win.hwnd == draggingWindowHwnd
                    WindowThumbCard(
                        window = win,
                        realIcon = appIcons[win.appKey],
                        thumb = windowThumbs[win.hwnd],
                        selected = isSelected,
                        pinned = isPinned,
                        pulseToken = if (isPinned) pulseToken else 0,
                        compact = compact,
                        onClick = { onTapWindow(win) },
                        flingEnabled = flingEnabled,
                        isDragging = isDragging,
                        onFlingStart = onFlingStart,
                        onFlingMove = onFlingMove,
                        onFlingEnd = onFlingEnd,
                        onFlingCancel = onFlingCancel,
                        modifier = Modifier.animateItem(
                            placementSpec = spring(
                                dampingRatio = 0.82f,
                                stiffness = Spring.StiffnessMediumLow,
                            ),
                        ),
                    )
                }
            }
        }
    }
}

private fun cleanWindowSubtitle(rawTitle: String, appName: String): String {
    val t = rawTitle.trim()
    val app = appName.trim()
    if (t.isEmpty() || t.equals(app, ignoreCase = true)) return ""
    val suffixes = listOf(
        " - $app",
        " — $app",
        " – $app",
        " | $app",
        " - Visual Studio Code",
        " - Google Chrome",
        " - Microsoft Edge",
        " — Mozilla Firefox",
    )
    var cleaned = t
    for (suffix in suffixes) {
        if (cleaned.endsWith(suffix, ignoreCase = true) && cleaned.length > suffix.length) {
            cleaned = cleaned.dropLast(suffix.length).trim()
            break
        }
    }
    return if (cleaned.equals(app, ignoreCase = true)) "" else cleaned
}

/**
 * A2+ Pure Apple Thumbnail Card:
 * - Zero solid black footer; full-bleed 16:10.5 rounded window thumbnail
 * - Soft app-tinted radial glow backdrop when minimized / no thumbnail yet
 * - Bottom progressive scrim + floating frosted glass pill `[icon] AppName · shortTitle`
 */
@Composable
private fun WindowThumbCard(
    window: RunningWindowItem,
    realIcon: ImageBitmap?,
    thumb: ImageBitmap?,
    selected: Boolean,
    pinned: Boolean,
    pulseToken: Int,
    compact: Boolean,
    onClick: () -> Unit,
    flingEnabled: Boolean = false,
    isDragging: Boolean = false,
    onFlingStart: (RunningWindowItem, Offset) -> Unit = { _, _ -> },
    onFlingMove: (Offset) -> Unit = {},
    onFlingEnd: () -> Unit = {},
    onFlingCancel: () -> Unit = {},
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val style = remember(window.appKey) { appVisualFor(window.appKey) }
    val cardRadius = 16.dp
    val cardShape = RoundedCornerShape(cardRadius)
    val subtitle = remember(window.title, window.appName) {
        cleanWindowSubtitle(window.title, window.appName)
    }
    val displayApp = window.appName.ifEmpty { window.title.ifEmpty { if (s.isEn) "Window" else "窗口" } }

    var cardTopLeftInRoot by remember { mutableStateOf(Offset.Zero) }
    val latestWindow by rememberUpdatedState(window)
    val latestFlingStart by rememberUpdatedState(onFlingStart)
    val latestFlingMove by rememberUpdatedState(onFlingMove)
    val latestFlingEnd by rememberUpdatedState(onFlingEnd)
    val latestFlingCancel by rememberUpdatedState(onFlingCancel)

    // Pure HTML `.card.pop` spring bounce when floated via Dock (`0.96 -> 1.035 -> 1.0`) — zero extraneous blue wash
    val popScale = remember { Animatable(1f) }
    LaunchedEffect(pinned, pulseToken) {
        if (pinned && pulseToken > 0) {
            popScale.snapTo(0.96f)
            popScale.animateTo(
                targetValue = 1.035f,
                animationSpec = spring(dampingRatio = 0.52f, stiffness = Spring.StiffnessMedium),
            )
            popScale.animateTo(
                targetValue = 1f,
                animationSpec = spring(dampingRatio = 0.72f, stiffness = Spring.StiffnessMediumLow),
            )
        } else if (popScale.value != 1f) {
            popScale.animateTo(
                targetValue = 1f,
                animationSpec = spring(dampingRatio = 0.72f, stiffness = Spring.StiffnessMediumLow),
            )
        }
    }

    val borderWidth by animateDpAsState(
        targetValue = if (selected) 2.dp else 0.75.dp,
        animationSpec = tween(200),
        label = "cardRimW",
    )
    val borderColor by animateColorAsState(
        targetValue = when {
            selected -> c.accent
            c.isDark -> Color(0x1FFFFFFF)
            else -> Color(0x14000000)
        },
        animationSpec = tween(200),
        label = "cardRimC",
    )
    // Outer 3dp soft selection halo (`0 0 0 3px var(--accent-tint)` in android.html `.card.sel`)
    // drawn outside the card bounds so selecting never shrinks or shifts the card geometry.
    Box(
        modifier = modifier
            .fillMaxWidth()
            .onGloballyPositioned { cardTopLeftInRoot = it.positionInRoot() }
            .graphicsLayer {
                val scale = popScale.value * if (isDragging) 0.96f else 1f
                scaleX = scale
                scaleY = scale
                alpha = if (isDragging) 0.55f else 1f
            }
            .then(
                if (flingEnabled) {
                    Modifier.pointerInput(window.hwnd) {
                        detectDragGesturesAfterLongPress(
                            onDragStart = { startOffset ->
                                latestFlingStart(latestWindow, cardTopLeftInRoot + startOffset)
                            },
                            onDrag = { change, _ ->
                                change.consume()
                                latestFlingMove(cardTopLeftInRoot + change.position)
                            },
                            onDragEnd = { latestFlingEnd() },
                            onDragCancel = { latestFlingCancel() },
                        )
                    }
                } else {
                    Modifier
                },
            )
            .liquidPress(pressedScale = 0.96f, onClick = onClick)
            .drawBehind {
                if (selected) {
                    val spread = 3.dp.toPx()
                    val r = (cardRadius + 3.dp).toPx()
                    drawRoundRect(
                        color = c.accentTint,
                        topLeft = Offset(-spread, -spread),
                        size = Size(size.width + spread * 2f, size.height + spread * 2f),
                        cornerRadius = CornerRadius(r, r),
                    )
                }
            },
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .aspectRatio(16f / 10.8f)
                .shadow(
                    elevation = if (selected) 11.dp else 7.dp,
                    shape = cardShape,
                    ambientColor = if (selected) Color(0x73000000) else Color(0x5E000000),
                    spotColor = if (selected) Color(0x73000000) else Color(0x5E000000),
                )
                .clip(cardShape)
                .background(if (c.isDark) Color(0xFF15161B) else Color(0xFFE9EBEF))
                .border(
                    width = borderWidth,
                    color = borderColor,
                    shape = cardShape,
                ),
        ) {
            if (thumb != null) {
                Image(
                    bitmap = thumb,
                    contentDescription = window.title,
                    contentScale = ContentScale.Crop,
                    alignment = Alignment.TopCenter,
                    modifier = Modifier
                        .fillMaxSize()
                        .alpha(if (window.minimized) 0.6f else 1f),
                )
            } else {
                val baseBg = if (c.isDark) Color(0xFF15161B) else Color(0xFFECEEF3)
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .background(baseBg)
                        .background(
                            Brush.radialGradient(
                                colors = listOf(
                                    style.topColor.copy(alpha = if (c.isDark) 0.28f else 0.16f),
                                    Color.Transparent,
                                ),
                                center = Offset(0.5f, 0.38f),
                                radius = 420f,
                            ),
                        ),
                    contentAlignment = Alignment.Center,
                ) {
                    val iconSize = if (compact) 30.dp else 36.dp
                    if (realIcon != null) {
                        Image(
                            bitmap = realIcon,
                            contentDescription = displayApp,
                            contentScale = ContentScale.Fit,
                            modifier = Modifier
                                .padding(bottom = 14.dp)
                                .size(iconSize)
                                .alpha(0.9f),
                        )
                    } else {
                        Box(
                            modifier = Modifier
                                .padding(bottom = 14.dp)
                                .size(iconSize)
                                .clip(RoundedCornerShape(10.dp))
                                .background(
                                    Brush.verticalGradient(listOf(style.topColor, style.bottomColor)),
                                ),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = style.icon,
                                contentDescription = null,
                                tint = Color.White,
                                modifier = Modifier.size(iconSize * 0.56f),
                            )
                        }
                    }
                }
            }

            // Minimal top-right badge when minimized (`.card .minb`)
            if (window.minimized) {
                Box(
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .padding(7.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0x85000000))
                        .padding(horizontal = 7.dp, vertical = 2.dp),
                ) {
                    Text(
                        text = s.hubMinimized,
                        color = Color.White,
                        style = TextStyle(
                            fontSize = 10.sp,
                            lineHeight = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                            platformStyle = PlatformTextStyle(includeFontPadding = false),
                        ),
                    )
                }
            }

            // Bottom progressive scrim matching `.card .scrimb` (`height: 42%`, `rgba(0,0,0,.58)`)
            Box(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .fillMaxHeight(0.42f)
                    .background(
                        Brush.verticalGradient(
                            0.0f to Color.Transparent,
                            1.0f to Color(0x94000000),
                        ),
                    ),
            )

            // Centered glass cue pill on selected non-minimized card (`.card .go-cue`, top 44%, spring `cue-in`)
            AnimatedVisibility(
                visible = selected && !window.minimized,
                enter = fadeIn(tween(150)) + scaleIn(
                    initialScale = 0.82f,
                    animationSpec = spring(dampingRatio = 0.62f, stiffness = 460f),
                ),
                exit = fadeOut(tween(110)) + scaleOut(targetScale = 0.88f, animationSpec = tween(110)),
                modifier = Modifier.align(BiasAlignment(0f, -0.12f)),
            ) {
                Row(
                    modifier = Modifier
                        .shadow(
                            elevation = 8.dp,
                            shape = RoundedCornerShape(999.dp),
                            ambientColor = Color(0x6B000000),
                            spotColor = Color(0x6B000000),
                        )
                        .height(28.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0xB814161C))
                        .border(0.75.dp, Color(0x47FFFFFF), RoundedCornerShape(999.dp))
                        .padding(horizontal = 11.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Icon(
                        imageVector = Icons.Rounded.OpenInFull,
                        contentDescription = null,
                        tint = Color.White,
                        modifier = Modifier.size(12.5.dp),
                    )
                    Text(
                        text = s.hubTapFullscreen,
                        color = Color.White,
                        style = TextStyle(
                            fontSize = 11.5.sp,
                            lineHeight = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                            platformStyle = PlatformTextStyle(includeFontPadding = false),
                        ),
                        maxLines = 1,
                    )
                }
            }

            // Crisp balanced bottom pill matching `.card .lab span` (exact 22dp height, 13dp icon, zero font padding drift)
            Row(
                modifier = Modifier
                    .align(Alignment.BottomStart)
                    .padding(6.dp)
                    .height(22.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(Color(0xA816181E))
                    .border(0.75.dp, Color(0x2EFFFFFF), RoundedCornerShape(999.dp))
                    .padding(start = 5.dp, end = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                if (realIcon != null) {
                    Image(
                        bitmap = realIcon,
                        contentDescription = displayApp,
                        contentScale = ContentScale.Fit,
                        modifier = Modifier
                            .size(13.dp)
                            .clip(RoundedCornerShape(3.5.dp)),
                    )
                } else {
                    Box(
                        modifier = Modifier
                            .size(13.dp)
                            .clip(RoundedCornerShape(3.5.dp))
                            .background(Brush.verticalGradient(listOf(style.topColor, style.bottomColor))),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            imageVector = style.icon,
                            contentDescription = null,
                            tint = Color.White,
                            modifier = Modifier.size(8.5.dp),
                        )
                    }
                }

                val pillText = remember(displayApp, subtitle) {
                    buildAnnotatedString {
                        withStyle(SpanStyle(color = Color.White, fontWeight = FontWeight.SemiBold)) {
                            append(displayApp)
                        }
                        if (subtitle.isNotEmpty()) {
                            withStyle(SpanStyle(color = Color(0xB8FFFFFF), fontWeight = FontWeight.Normal)) {
                                append(" · ")
                                append(subtitle)
                            }
                        }
                    }
                }

                Text(
                    text = pillText,
                    style = TextStyle(
                        fontSize = 10.5.sp,
                        lineHeight = 13.sp,
                        platformStyle = PlatformTextStyle(includeFontPadding = false),
                    ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

private val DOCK_HEADROOM = 16.dp

internal data class DockMetrics(
    val tileDp: Float,
    val gapDp: Float,
    val needsScroll: Boolean,
)

internal fun computeDockMetrics(
    availW: Float,
    totalIcons: Int,
    compact: Boolean,
): DockMetrics {
    val baseTile = if (compact) 42f else 48f
    val minTile = if (compact) 34f else 38f
    val baseGap = if (compact) 6f else 8f
    val minGap = 4f
    val padH = if (compact) 8f else 10f
    // Rendered width is 2*padH + divider (1dp + gap + (gap-2)) + inner row padding (4dp)
    // = 2*padH + 3 + totalIcons*(tile + gap), plus 2dp rounding cushion.
    val fixed = padH * 2f + 5f
    val fullNeed = fixed + totalIcons * (baseTile + baseGap)
    val minNeed = fixed + totalIcons * (minTile + minGap)
    return when {
        availW <= 0f || fullNeed <= availW -> DockMetrics(baseTile, baseGap, needsScroll = false)
        minNeed <= availW -> {
            val frac = ((availW - minNeed) / (fullNeed - minNeed).coerceAtLeast(1f)).coerceIn(0f, 1f)
            val t = (minTile + frac * (baseTile - minTile)).coerceIn(minTile, baseTile)
            val g = (minGap + frac * (baseGap - minGap)).coerceIn(minGap, baseGap)
            DockMetrics(t, g, needsScroll = false)
        }
        else -> DockMetrics(minTile, minGap, needsScroll = true)
    }
}

/**
 * True Apple macOS / Liquid Glass floating Dock:
 * - FloatingGlass sits strictly as the bottom background tray while icons enjoy 16dp of unclipped
 *   top headroom (including inside the horizontal scroll viewport) so spring-bouncing icons pop
 *   proudly above the Dock rim.
 * - Elastic rubbery press-down squish ("pinch") + 3-phase spring launch + immediate neighbor wave.
 * - Theme-distinct Launchpad "All Apps" icon and optically normalized full-bleed / squircle app tiles.
 */
@Composable
private fun MacOsFloatingDock(
    appGroups: List<DockAppGroup>,
    appIcons: Map<String, ImageBitmap>,
    dockIcons: Map<String, DockIconAsset>,
    selectedAppKey: String?,
    backdrop: GlassBackdrop?,
    compact: Boolean,
    onSelectAll: () -> Unit,
    onTapApp: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val dockRadius = if (compact) 22.dp else 26.dp
    val padH = if (compact) 8.dp else 10.dp
    val padTop = if (compact) 6.dp else 7.dp
    val padBottom = if (compact) 5.dp else 6.dp
    val headroomTop = DOCK_HEADROOM + padTop

    // Dock-wide tap wave: index 0 = "All", indices 1..n = apps
    var waveIndex by remember { mutableIntStateOf(-1) }
    var waveToken by remember { mutableIntStateOf(0) }

    BoxWithConstraints(
        modifier = modifier,
        contentAlignment = Alignment.BottomCenter,
    ) {
        val availW = maxWidth.value
        val totalIcons = 1 + appGroups.size
        // True macOS Dock auto-fit: smoothly scales icon size & gap so 8–10 icons all fit
        // completely intact without ever slicing the rightmost app icon (e.g. OneNote) in half.
        val metrics = remember(availW, totalIcons, compact) {
            computeDockMetrics(availW = availW, totalIcons = totalIcons, compact = compact)
        }
        val tileSizeDp = metrics.tileDp.dp
        val gapDp = metrics.gapDp.dp
        val needsScroll = metrics.needsScroll
        // Launchpad "All" squircle occupies 85% of the icon slot, matching Apple HIG squircles (WeChat, etc.)
        val launchpadSize = tileSizeDp * 0.85f
        val launchpadRadius = (launchpadSize.value * 0.245f).dp
        val iconGlyphSize = (launchpadSize.value * 0.50f).dp

        Box(contentAlignment = Alignment.BottomCenter) {
            // Bottom Liquid Glass tray (leaves DOCK_HEADROOM unclipped above for bouncing icons)
            FloatingGlass(
                cornerRadius = dockRadius,
                darkOverlay = false,
                elevation = 14.dp,
                backdrop = backdrop,
                modifier = Modifier
                    .matchParentSize()
                    .padding(top = DOCK_HEADROOM),
            ) {}

            Row(
                modifier = Modifier.padding(
                    start = padH,
                    end = padH,
                    bottom = padBottom,
                ),
                verticalAlignment = Alignment.Bottom,
            ) {
                DockItemTile(
                    slotSize = tileSizeDp,
                    launchpadSize = launchpadSize,
                    launchpadRadius = launchpadRadius,
                    headroomTop = headroomTop,
                    label = s.hubAllApps,
                    dockAsset = null,
                    realIcon = null,
                    fallbackStyle = null,
                    isAllButton = true,
                    iconGlyphSize = iconGlyphSize,
                    selected = selectedAppKey == null,
                    itemIndex = 0,
                    waveIndex = waveIndex,
                    waveToken = waveToken,
                    onClick = {
                        waveIndex = 0
                        waveToken += 1
                        onSelectAll()
                    },
                )

                if (appGroups.isNotEmpty()) {
                    // Vertical separator aligned cleanly with the bottom Dock glass tray
                    Box(
                        modifier = Modifier
                            .padding(
                                start = gapDp,
                                end = (gapDp - 2.dp).coerceAtLeast(1.dp),
                                bottom = if (compact) 11.dp else 12.dp,
                            )
                            .width(1.dp)
                            .height(launchpadSize * 0.72f)
                            .background(c.label.copy(alpha = 0.16f)),
                    )

                    val dockScroll = rememberScrollState()
                    val fadeRight = needsScroll && dockScroll.canScrollForward
                    val fadeLeft = needsScroll && dockScroll.canScrollBackward
                    val needsFade = fadeLeft || fadeRight
                    Row(
                        modifier = Modifier
                            .weight(1f, fill = false)
                            .then(
                                if (needsFade) {
                                    Modifier
                                        .graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen)
                                        .drawWithCache {
                                            val edgePx = 22.dp.toPx().coerceAtMost(size.width * 0.18f)
                                            val edgeSize = Size(edgePx, size.height)
                                            val rightOrigin = Offset(size.width - edgePx, 0f)
                                            val right = if (fadeRight && edgePx > 1f) Brush.horizontalGradient(
                                                0f to Color.Black, 1f to Color.Transparent,
                                                startX = rightOrigin.x, endX = size.width,
                                            ) else null
                                            val left = if (fadeLeft && edgePx > 1f) Brush.horizontalGradient(
                                                0f to Color.Transparent, 1f to Color.Black,
                                                startX = 0f, endX = edgePx,
                                            ) else null
                                            onDrawWithContent {
                                                drawContent()
                                                if (right != null) drawRect(right, rightOrigin, edgeSize, blendMode = BlendMode.DstIn)
                                                if (left != null) drawRect(left, size = edgeSize, blendMode = BlendMode.DstIn)
                                            }
                                        }
                                } else {
                                    Modifier
                                },
                            )
                            .then(if (needsScroll) Modifier.horizontalScroll(dockScroll) else Modifier)
                            .padding(start = 2.dp, end = 2.dp),
                        horizontalArrangement = Arrangement.spacedBy(gapDp),
                        verticalAlignment = Alignment.Bottom,
                    ) {
                        appGroups.forEachIndexed { idx, g ->
                            key(g.appKey) {
                                val style = remember(g.appKey) { appVisualFor(g.appKey) }
                                val itemIdx = idx + 1
                                DockItemTile(
                                    slotSize = tileSizeDp,
                                    launchpadSize = launchpadSize,
                                    launchpadRadius = launchpadRadius,
                                    headroomTop = headroomTop,
                                    label = g.appName,
                                    dockAsset = dockIcons[g.appKey],
                                    realIcon = appIcons[g.appKey],
                                    fallbackStyle = style,
                                    isAllButton = false,
                                    iconGlyphSize = iconGlyphSize,
                                    selected = selectedAppKey == g.appKey,
                                    itemIndex = itemIdx,
                                    waveIndex = waveIndex,
                                    waveToken = waveToken,
                                    onClick = {
                                        waveIndex = itemIdx
                                        waveToken += 1
                                        onTapApp(g.appKey)
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun LaunchpadGridIcon(
    isDark: Boolean,
    size: Dp,
    modifier: Modifier = Modifier,
) {
    val brush = if (isDark) {
        Brush.verticalGradient(listOf(Color(0xFFFFFFFF), Color(0xFFDDE1EB)))
    } else {
        Brush.verticalGradient(listOf(Color(0xFF2D2E33), Color(0xFF141518)))
    }
    Canvas(modifier = modifier.size(size)) {
        val u = this.size.minDimension / 24f
        val sq = Size(6.5f * u, 6.5f * u)
        val cr = CornerRadius(1.7f * u, 1.7f * u)
        drawRoundRect(brush = brush, topLeft = Offset(4f * u, 4f * u), size = sq, cornerRadius = cr)
        drawRoundRect(brush = brush, topLeft = Offset(13.5f * u, 4f * u), size = sq, cornerRadius = cr)
        drawRoundRect(brush = brush, topLeft = Offset(4f * u, 13.5f * u), size = sq, cornerRadius = cr)
        drawRoundRect(brush = brush, topLeft = Offset(13.5f * u, 13.5f * u), size = sq, cornerRadius = cr)
    }
}

@Composable
private fun DockItemTile(
    slotSize: Dp,
    launchpadSize: Dp,
    launchpadRadius: Dp,
    headroomTop: Dp,
    label: String,
    dockAsset: DockIconAsset?,
    realIcon: ImageBitmap?,
    fallbackStyle: AppVisualStyle?,
    isAllButton: Boolean,
    iconGlyphSize: Dp,
    selected: Boolean,
    itemIndex: Int,
    waveIndex: Int,
    waveToken: Int,
    onClick: () -> Unit,
) {
    val c = RcThemeColors.current
    val context = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()

    // Subtle tactile haptic right when the finger pinches down
    LaunchedEffect(pressed) {
        if (pressed) {
            playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
        }
    }

    // Finger press-down rubbery pinch/squish (applied ONLY to the icon tile)
    val pressSX by animateFloatAsState(
        targetValue = if (pressed) 1.07f else 1f,
        animationSpec = if (pressed) {
            tween(65, easing = FastOutSlowInEasing)
        } else {
            spring(dampingRatio = 0.78f, stiffness = 580f)
        },
        label = "dockPressSX",
    )
    val pressSY by animateFloatAsState(
        targetValue = if (pressed) 0.82f else 1f,
        animationSpec = if (pressed) {
            tween(65, easing = FastOutSlowInEasing)
        } else {
            spring(dampingRatio = 0.78f, stiffness = 580f)
        },
        label = "dockPressSY",
    )
    val pressYDp by animateFloatAsState(
        targetValue = if (pressed) 2.5f else 0f,
        animationSpec = if (pressed) {
            tween(65, easing = FastOutSlowInEasing)
        } else {
            spring(dampingRatio = 0.78f, stiffness = 580f)
        },
        label = "dockPressY",
    )

    // Tap release 3-phase macOS bounce + companion neighbor wave
    var bounceToken by remember { mutableIntStateOf(0) }
    val waveLatch = remember { IntArray(2) } // [0] = lastSeenWaveToken, [1] = activeNeighborTrigger
    if (waveToken != waveLatch[0]) {
        waveLatch[0] = waveToken
        if (waveToken > 0 && waveIndex >= 0 && abs(itemIndex - waveIndex) == 1) {
            waveLatch[1] = waveToken
        }
    }
    val neighborTrigger = waveLatch[1]
    val lastBounceRun = remember { IntArray(1) }

    val jumpYDp = remember { Animatable(0f) }
    val bounceSX = remember { Animatable(1f) }
    val bounceSY = remember { Animatable(1f) }

    LaunchedEffect(bounceToken, neighborTrigger) {
        val runSelf = bounceToken > 0 && bounceToken != lastBounceRun[0]
        if (runSelf) {
            lastBounceRun[0] = bounceToken
            // Phase 1: Spring UP & magnify
            coroutineScope {
                launch { jumpYDp.animateTo(-10f, tween(115, easing = FastOutSlowInEasing)) }
                launch { bounceSX.animateTo(1.10f, tween(115, easing = FastOutSlowInEasing)) }
                launch { bounceSY.animateTo(1.18f, tween(115, easing = FastOutSlowInEasing)) }
            }
            // Phase 2: Elastic soft landing squish
            coroutineScope {
                launch { jumpYDp.animateTo(1.5f, tween(95, easing = FastOutSlowInEasing)) }
                launch { bounceSX.animateTo(1.06f, tween(95, easing = FastOutSlowInEasing)) }
                launch { bounceSY.animateTo(0.92f, tween(95, easing = FastOutSlowInEasing)) }
            }
            // Phase 3: Spring settle back to rest
            val settle = spring<Float>(dampingRatio = 0.50f, stiffness = 420f)
            coroutineScope {
                launch { jumpYDp.animateTo(0f, settle) }
                launch { bounceSX.animateTo(1f, settle) }
                launch { bounceSY.animateTo(1f, settle) }
            }
        } else if (neighborTrigger > 0) {
            // Companion macOS Dock wave for immediate left/right neighbors
            coroutineScope {
                launch { jumpYDp.animateTo(-3.5f, tween(110, easing = FastOutSlowInEasing)) }
                launch { bounceSX.animateTo(1.07f, tween(110, easing = FastOutSlowInEasing)) }
                launch { bounceSY.animateTo(1.07f, tween(110, easing = FastOutSlowInEasing)) }
            }
            val waveSettle = spring<Float>(dampingRatio = 0.54f, stiffness = 400f)
            coroutineScope {
                launch { jumpYDp.animateTo(0f, waveSettle) }
                launch { bounceSX.animateTo(1f, waveSettle) }
                launch { bounceSY.animateTo(1f, waveSettle) }
            }
        }
    }

    val dotAlphaState = animateFloatAsState(
        targetValue = if (selected) 0.95f else 0.28f,
        animationSpec = tween(220),
        label = "dockDotA",
    )

    val launchpadShape = RoundedCornerShape(launchpadRadius)
    val shadowColor = if (c.isDark) Color(0x7A000000) else Color(0x3819243E)
    val hasRealAppIcon = !isAllButton && (dockAsset != null || realIcon != null)

    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(3.dp),
        modifier = Modifier
            // Headroom padding sits OUTSIDE clickable so transparent air above the Dock
            // stays pass-through while expanding any scroll viewport upwards.
            .padding(top = headroomTop)
            .semantics { contentDescription = label }
            .clickable(
                interactionSource = interaction,
                indication = null,
            ) {
                bounceToken += 1
                onClick()
            },
    ) {
        Box(
            modifier = Modifier
                .size(slotSize)
                .graphicsLayer {
                    transformOrigin = TransformOrigin(0.5f, 0.90f)
                    scaleX = pressSX * bounceSX.value
                    scaleY = pressSY * bounceSY.value
                    translationY = (pressYDp + jumpYDp.value).dp.toPx()
                },
            contentAlignment = Alignment.Center,
        ) {
            when {
                // Real Windows app icons float PURE and UNBOXED directly on the frosted glass Dock
                // (just like macOS Dock: Folder, VS Code, Chrome, OneNote, WeChat keep their authentic shape!)
                hasRealAppIcon -> {
                    Image(
                        bitmap = dockAsset?.bitmap ?: realIcon!!,
                        contentDescription = null,
                        contentScale = ContentScale.Fit,
                        modifier = Modifier.fillMaxSize(),
                    )
                }
                // System Launchpad ("All Apps") & vector fallback icons use an Apple squircle matched
                // to the exact 85% HIG footprint of WeChat / Antigravity squircle icons.
                else -> {
                    val squircleBg = when {
                        isAllButton && c.isDark ->
                            Brush.verticalGradient(listOf(Color(0xFF424652), Color(0xFF20222B)))
                        isAllButton ->
                            Brush.verticalGradient(listOf(Color(0xFFFFFFFF), Color(0xFFE4EAF4)))
                        fallbackStyle != null ->
                            Brush.verticalGradient(listOf(fallbackStyle.topColor, fallbackStyle.bottomColor))
                        else ->
                            Brush.verticalGradient(listOf(Color(0xFF434752), Color(0xFF2A2D35)))
                    }
                    val squircleRim = when {
                        isAllButton && c.isDark -> Color(0x30FFFFFF)
                        isAllButton -> Color(0x1C0F172A)
                        else -> if (c.isDark) Color(0x2EFFFFFF) else Color(0x1F0F172A)
                    }
                    Box(
                        modifier = Modifier
                            .size(launchpadSize)
                            .shadow(
                                elevation = if (c.isDark) 5.dp else 4.dp,
                                shape = launchpadShape,
                                ambientColor = shadowColor,
                                spotColor = shadowColor,
                            )
                            .clip(launchpadShape)
                            .background(squircleBg)
                            .then(
                                if (isAllButton) {
                                    Modifier.drawWithContent {
                                        drawContent()
                                        val r = launchpadRadius.toPx().coerceAtMost(this.size.minDimension / 2f)
                                        drawRoundRect(
                                            brush = Brush.verticalGradient(
                                                0.0f to Color.White.copy(alpha = if (c.isDark) 0.16f else 0.72f),
                                                0.38f to Color.Transparent,
                                            ),
                                            cornerRadius = CornerRadius(r, r),
                                        )
                                    }
                                } else {
                                    Modifier
                                },
                            )
                            .border(width = 0.55.dp, color = squircleRim, shape = launchpadShape),
                        contentAlignment = Alignment.Center,
                    ) {
                        if (isAllButton) {
                            LaunchpadGridIcon(
                                isDark = c.isDark,
                                size = iconGlyphSize,
                            )
                        } else if (fallbackStyle != null) {
                            Icon(
                                imageVector = fallbackStyle.icon,
                                contentDescription = null,
                                tint = Color.White,
                                modifier = Modifier.size(iconGlyphSize),
                            )
                        }
                    }
                }
            }
        }

        // Rock-steady 4dp baseline indicator dot (never scales or shifts vertically)
        Spacer(
            modifier = Modifier
                .size(4.dp)
                .drawBehind {
                    drawCircle(color = c.label.copy(alpha = dotAlphaState.value))
                },
        )
    }
}

private data class AppVisualStyle(
    val topColor: Color,
    val bottomColor: Color,
    val icon: ImageVector,
)

private fun appVisualFor(appKey: String): AppVisualStyle = when (appKey.lowercase()) {
    "vscode", "code" -> AppVisualStyle(Color(0xFF2574B8), Color(0xFF195690), Icons.Rounded.Code)
    "cursor" -> AppVisualStyle(Color(0xFF2E3440), Color(0xFF191D24), Icons.Rounded.Code)
    "chrome" -> AppVisualStyle(Color(0xFF3F4654), Color(0xFF272C36), Icons.Rounded.Language)
    "edge", "msedge" -> AppVisualStyle(Color(0xFF1D6B8A), Color(0xFF154E6B), Icons.Rounded.Language)
    "firefox" -> AppVisualStyle(Color(0xFFC2592B), Color(0xFF8F3816), Icons.Rounded.Language)
    "brave" -> AppVisualStyle(Color(0xFFB94D2B), Color(0xFF873018), Icons.Rounded.Shield)
    "wechat", "weixin" -> AppVisualStyle(Color(0xFF2AA259), Color(0xFF1F7F44), Icons.Rounded.Forum)
    "qq" -> AppVisualStyle(Color(0xFF374151), Color(0xFF1F2937), Icons.Rounded.Forum)
    "telegram" -> AppVisualStyle(Color(0xFF2A87B8), Color(0xFF1B6189), Icons.AutoMirrored.Rounded.Send)
    "discord" -> AppVisualStyle(Color(0xFF535BB8), Color(0xFF3B418B), Icons.Rounded.HeadsetMic)
    "slack" -> AppVisualStyle(Color(0xFF5A3762), Color(0xFF3D2343), Icons.Rounded.Tag)
    "feishu", "lark" -> AppVisualStyle(Color(0xFF2475B8), Color(0xFF185489), Icons.Rounded.Forum)
    "dingtalk" -> AppVisualStyle(Color(0xFF2276BA), Color(0xFF16558A), Icons.Rounded.Forum)
    "onenote" -> AppVisualStyle(Color(0xFF6D3B8E), Color(0xFF4F286A), Icons.Rounded.Description)
    "notion" -> AppVisualStyle(Color(0xFF383A40), Color(0xFF202226), Icons.Rounded.Description)
    "obsidian" -> AppVisualStyle(Color(0xFF60439B), Color(0xFF412B70), Icons.Rounded.Description)
    "term", "terminal", "windowsterminal", "wt", "pwsh", "powershell", "cmd" ->
        AppVisualStyle(Color(0xFF2C2D31), Color(0xFF191A1D), Icons.Rounded.Terminal)
    "folder", "explorer" -> AppVisualStyle(Color(0xFF4B89D8), Color(0xFF3068B5), Icons.Rounded.Folder)
    "music", "cloudmusic" -> AppVisualStyle(Color(0xFFB83B3B), Color(0xFF8B2828), Icons.Rounded.MusicNote)
    "spotify" -> AppVisualStyle(Color(0xFF26934B), Color(0xFF196834), Icons.Rounded.MusicNote)
    "qqmusic" -> AppVisualStyle(Color(0xFF2B8C59), Color(0xFF1C663F), Icons.Rounded.MusicNote)
    "winword" -> AppVisualStyle(Color(0xFF285EA8), Color(0xFF1B427A), Icons.Rounded.Description)
    "excel" -> AppVisualStyle(Color(0xFF277B4A), Color(0xFF1A5733), Icons.Rounded.TableChart)
    "powerpnt" -> AppVisualStyle(Color(0xFFB84E32), Color(0xFF87331D), Icons.Rounded.Slideshow)
    "notepad", "notepad++" -> AppVisualStyle(Color(0xFF3B6682), Color(0xFF26475D), Icons.Rounded.EditNote)
    "steam" -> AppVisualStyle(Color(0xFF2A3E59), Color(0xFF192638), Icons.Rounded.SportsEsports)
    "v2rayn", "clash" -> AppVisualStyle(Color(0xFF34567A), Color(0xFF213A55), Icons.Rounded.Public)
    "remote-control" -> AppVisualStyle(Color(0xFF2F5E9E), Color(0xFF1E4172), Icons.Outlined.DesktopWindows)
    else -> AppVisualStyle(Color(0xFF434752), Color(0xFF2A2D35), Icons.Rounded.WebAsset)
}

private fun formatConnectionStatus(state: RcUiState, stats: LiveStats, s: RcStrings): String {
    return when (state.sessionPhase) {
        SessionPhase.Connected -> buildString {
            val route = when (stats.pathKind) {
                "direct" -> s.statusDirect
                "relay" -> s.statusRelay
                "public" -> s.statusTryingDirect
                else -> ""
            }
            if (route.isNotEmpty()) append(route)
            if (stats.rttMs > 0) {
                if (isNotEmpty()) append(" · ")
                append("${stats.rttMs} ms")
            }
            if (isEmpty()) append(s.hubConnected)
        }
        SessionPhase.WaitingConsent -> s.hubWaitingConsent
        SessionPhase.Connecting -> s.hubConnecting
        SessionPhase.Paused -> s.hubWaitingDirect
        SessionPhase.Disconnected -> s.hubDisconnected
        SessionPhase.Error -> s.hubConnFailed
        SessionPhase.Idle -> ""
    }
}
