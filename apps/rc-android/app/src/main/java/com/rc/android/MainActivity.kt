package com.rc.android

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.flow.map
import android.Manifest
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.os.Build
import android.content.res.Configuration
import android.hardware.SensorManager
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.OrientationEventListener
import android.view.WindowManager
import android.widget.EditText
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.ExperimentalAnimationApi
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.core.updateTransition
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.rc.android.input.GameMouseCapture
import com.rc.android.model.AppLayer
import com.rc.android.model.FullscreenOrientation
import com.rc.android.model.SessionPhase
import com.rc.android.model.ThemeMode
import com.rc.android.model.backLeavesAtOnce
import com.rc.android.state.RcViewModel
import com.rc.android.ui.CreateVirtualDisplayOverlay
import com.rc.android.ui.DevicesScreen
import com.rc.android.ui.FileReceiveConsent
import com.rc.android.ui.FileShareTarget
import com.rc.android.ui.FloatingGlass
import com.rc.android.ui.FullscreenScreen
import com.rc.android.ui.HubScreen
import com.rc.android.ui.IncomingTextBanner
import com.rc.android.ui.QrScannerScreen
import com.rc.android.ui.ReleaseNotesOverlay
import com.rc.android.ui.TextPreviewSheet
import com.rc.android.update.ReleaseNotesPayload
import com.rc.android.update.ReleaseNotesStore
import com.rc.android.ui.RcTheme
import com.rc.android.ui.RcThemeColors
import com.rc.android.ui.LocalFeedbackPrefs
import com.rc.android.ui.SettingsScreen
import com.rc.android.ui.liquidPress
import com.rc.android.ui.resolveRcStrings

internal fun shouldHandleMouseBackKey(scanCode: Int, keyboardType: Int): Boolean =
    scanCode != 1 && keyboardType != InputDevice.KEYBOARD_TYPE_ALPHABETIC

class MainActivity : ComponentActivity() {
    private val vm: RcViewModel by viewModels()
    private var invalidateImeInteraction: (() -> Unit)? = null
    private var canForwardHardwareKey: (() -> Boolean)? = null
    private val gameMouse by lazy { GameMouseCapture(vm) }
    private var gameMouseHotkeyDownTime = -1L
    private val escReleaseHandler = Handler(Looper.getMainLooper())
    private val escHoldRelease = Runnable {
        if (gameMouse.armed) gameMouse.releaseByUser()
    }
    private val notificationPermission =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { }

    @OptIn(ExperimentalAnimationApi::class)
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.auto(
                android.graphics.Color.TRANSPARENT,
                android.graphics.Color.TRANSPARENT,
            ),
            navigationBarStyle = SystemBarStyle.auto(
                android.graphics.Color.TRANSPARENT,
                android.graphics.Color.TRANSPARENT,
            ),
        )
        vm.ensureInitialized(this)
        if (savedInstanceState == null && intent.flags and android.content.Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY == 0) {
            vm.handleTransferIntent(this, intent)
        }
        // The "正在控制 X" notification (its 断开 button) needs this on Android 13+.
        vm.askNotificationPermission = {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
            ) {
                notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
        }

        window.setBackgroundDrawable(null)
        setContent {
            val state by vm.ui.collectAsState()
            // Passed down as State and read only where shown, so 4 Hz updates skip this tree.
            val liveStats = vm.liveStats.collectAsState()
            val updater = remember { vm.updater(this@MainActivity) }
            val updatePhase by updater.phase.collectAsState()
            var settingsOpen by remember { mutableStateOf(false) }
            var qrScannerOpen by remember { mutableStateOf(false) }
            var pendingRoom by remember { mutableStateOf<com.rc.android.model.EasyTierRoom?>(null) }
            var openAddSheetTrigger by remember { mutableIntStateOf(0) }
            var postUpdateNotes by remember { mutableStateOf<ReleaseNotesPayload?>(null) }
            var manualReleaseNotes by remember { mutableStateOf<ReleaseNotesPayload?>(null) }
            val config = LocalConfiguration.current
            val systemDark = isSystemInDarkTheme()
            val isDark = when (state.themeMode) {
                ThemeMode.Light -> false
                ThemeMode.Dark -> true
                ThemeMode.System -> systemDark
            }
            val strings = remember(state.appLanguage, config) { resolveRcStrings(state.appLanguage) }
            pendingRoom?.let { room ->
                androidx.compose.material3.AlertDialog(
                    onDismissRequest = { pendingRoom = null },
                    title = { Text(if (strings.isEn) "Import EasyTier room?" else "导入 EasyTier 房间？") },
                    text = { Text(room.name + "\n" + room.peers.joinToString("\n")) },
                    confirmButton = { androidx.compose.material3.TextButton(onClick = {
                        if (!vm.saveRoom(room, state.easyTier.enabled)) vm.showToast(if (strings.isEn) "Invalid room" else "房间配置无效")
                        pendingRoom = null
                    }) { Text(if (strings.isEn) "Import" else "导入") } },
                    dismissButton = { androidx.compose.material3.TextButton(onClick = { pendingRoom = null }) { Text(if (strings.isEn) "Cancel" else "取消") } },
                )
            }
            LaunchedEffect(Unit) {
                postUpdateNotes = withContext(Dispatchers.IO) {
                    ReleaseNotesStore.pendingOnLaunch(
                        context = this@MainActivity,
                        currentVersion = updater.currentVersion,
                        currentCode = updater.currentCode,
                        isEn = strings.isEn,
                    )
                }
            }
            var fullscreenMenuOpen by remember { mutableStateOf(false) }
            var lastHubBackMs by remember { mutableLongStateOf(0L) }
            var prevLayer by remember { mutableStateOf(state.layer) }
            var hubInheritedLandscape by remember { mutableStateOf(false) }

            LaunchedEffect(state.layer, state.fullscreenOrientation) {
                val cameFromFullscreen = prevLayer == AppLayer.Fullscreen
                prevLayer = state.layer
                when (state.layer) {
                    AppLayer.Devices -> {
                        hubInheritedLandscape = false
                        requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                    }
                    AppLayer.Hub -> {
                        val curLand = resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE
                        if (cameFromFullscreen &&
                            curLand &&
                            requestedOrientation == ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                        ) {
                            // Keep landscape when stepping out of Fullscreen so quick pit-stops in Hub
                            // stay aligned with how the user is holding the phone; upright listener below
                            // unlocks back to UNSPECIFIED once the phone is held vertically.
                            hubInheritedLandscape = true
                        } else {
                            hubInheritedLandscape = false
                            requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                        }
                    }
                    AppLayer.Fullscreen -> {
                        hubInheritedLandscape = false
                        requestedOrientation = when (state.fullscreenOrientation) {
                            FullscreenOrientation.Landscape -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                            FullscreenOrientation.Portrait -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                            FullscreenOrientation.Auto -> ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                        }
                    }
                }
            }

            // One-way upright auto-recovery: only active while Hub holds an inherited landscape lock.
            // Ignores flat/lying-down (ORIENTATION_UNKNOWN), pauses when backgrounded/locked, and
            // unlocks cleanly once the phone is held upright (±25°) for 350ms.
            DisposableEffect(hubInheritedLandscape, state.layer) {
                if (!hubInheritedLandscape || state.layer != AppLayer.Hub) {
                    onDispose { }
                } else {
                    var uprightSinceMs = 0L
                    val listener = object : OrientationEventListener(
                        this@MainActivity,
                        SensorManager.SENSOR_DELAY_UI,
                    ) {
                        override fun onOrientationChanged(orientation: Int) {
                            if (orientation == ORIENTATION_UNKNOWN) {
                                uprightSinceMs = 0L
                                return
                            }
                            val isUpright = orientation <= 25 || orientation >= 335
                            if (isUpright) {
                                val now = SystemClock.uptimeMillis()
                                if (uprightSinceMs == 0L) {
                                    uprightSinceMs = now
                                } else if (now - uprightSinceMs >= 350L) {
                                    hubInheritedLandscape = false
                                    requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                                }
                            } else {
                                uprightSinceMs = 0L
                            }
                        }
                    }
                    val lifecycleObs = LifecycleEventObserver { _, event ->
                        when (event) {
                            Lifecycle.Event.ON_RESUME -> {
                                uprightSinceMs = 0L
                                if (hubInheritedLandscape && listener.canDetectOrientation()) {
                                    listener.enable()
                                }
                            }
                            Lifecycle.Event.ON_PAUSE -> {
                                uprightSinceMs = 0L
                                listener.disable()
                            }
                            else -> Unit
                        }
                    }
                    lifecycle.addObserver(lifecycleObs)
                    if (lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED) && listener.canDetectOrientation()) {
                        listener.enable()
                    }
                    onDispose {
                        lifecycle.removeObserver(lifecycleObs)
                        listener.disable()
                    }
                }
            }

            LaunchedEffect(state.layer, state.sessionPhase, config.orientation, config.smallestScreenWidthDp, isDark, qrScannerOpen) {
                applySystemBars(state.layer, isDark || qrScannerOpen)
                if (state.layer != AppLayer.Fullscreen) {
                    fullscreenMenuOpen = false
                }
                val liveSession = state.sessionPhase == SessionPhase.Connecting ||
                    state.sessionPhase == SessionPhase.WaitingConsent ||
                    state.sessionPhase == SessionPhase.Connected ||
                    state.sessionPhase == SessionPhase.Paused
                if (state.layer != AppLayer.Devices && liveSession) {
                    window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                } else {
                    window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                }
            }

            BackHandler(enabled = state.layer != AppLayer.Devices) {
                when (state.layer) {
                    AppLayer.Fullscreen -> {
                        if (fullscreenMenuOpen) {
                            fullscreenMenuOpen = false
                        } else {
                            vm.returnToHub()
                        }
                    }
                    AppLayer.Hub -> {
                        val now = System.currentTimeMillis()
                        if (state.sessionPhase.backLeavesAtOnce()) {
                            lastHubBackMs = 0L
                            vm.disconnectAndReturnToDevices()
                        } else if (now - lastHubBackMs <= 2_500L) {
                            lastHubBackMs = 0L
                            vm.disconnectAndReturnToDevices()
                        } else {
                            lastHubBackMs = now
                            vm.showToast(strings.toastBackAgain)
                        }
                    }
                    AppLayer.Devices -> {}
                }
            }

            val activeReleaseNotes = manualReleaseNotes
                ?: postUpdateNotes?.takeIf { state.layer == AppLayer.Devices && !settingsOpen && !qrScannerOpen }

            BackHandler(enabled = activeReleaseNotes != null) {
                if (manualReleaseNotes != null) {
                    manualReleaseNotes = null
                } else {
                    ReleaseNotesStore.markSeen(this@MainActivity, updater.currentCode)
                    postUpdateNotes = null
                }
            }

            BackHandler(enabled = settingsOpen && state.layer == AppLayer.Devices) {
                settingsOpen = false
            }

            BackHandler(enabled = state.createDisplayOpen) {
                vm.dismissCreateVirtualDisplay()
            }

            CompositionLocalProvider(LocalFeedbackPrefs provides state.feedbackPrefs) {
            RcTheme(darkTheme = isDark, strings = strings) {
                val receivedTexts by RcViewModel.receivedTexts.collectAsState()
                val textPreview by vm.textPreview.collectAsState()
                val isFullscreenOverlay = state.layer == AppLayer.Fullscreen
                val c = RcThemeColors.current
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .then(if (isFullscreenOverlay) Modifier else Modifier.background(c.bg)),
                ) {
                    AnimatedContent(
                        targetState = state.layer,
                        transitionSpec = {
                            val forward = targetState.ordinal > initialState.ordinal
                            val enter = fadeIn(tween(190)) + scaleIn(
                                initialScale = if (forward) 0.968f else 1.022f,
                                animationSpec = spring(
                                    dampingRatio = Spring.DampingRatioNoBouncy,
                                    stiffness = Spring.StiffnessMediumLow,
                                ),
                            )
                            val exit = fadeOut(tween(145)) + scaleOut(
                                targetScale = if (forward) 1.022f else 0.972f,
                                animationSpec = tween(145),
                            )
                            enter togetherWith exit
                        },
                        label = "layerTransition",
                    ) { layer ->
                        when (layer) {
                            AppLayer.Devices -> Box(Modifier.fillMaxSize()) {
                                val settingsTransition = updateTransition(settingsOpen, label = "settingsVis")
                                val qrTransition = updateTransition(qrScannerOpen, label = "qrVis")
                                val devicesAnimationsActive =
                                    !(settingsTransition.currentState && settingsTransition.targetState) &&
                                        !(qrTransition.currentState && qrTransition.targetState)
                                DevicesScreen(
                                    state = state,
                                    onOpenSettings = { settingsOpen = true },
                                    onRefreshScan = { vm.triggerScan(this@MainActivity) },
                                    onToggleOrientation = { toggleOrientation() },
                                    onPasteCode = { vm.pasteCode(it) },
                                    onClearPasteFeedback = { vm.clearPasteFeedback() },
                                    onOpenScanner = { qrScannerOpen = true },
                                    openAddSheetTrigger = openAddSheetTrigger,
                                    animationsActive = devicesAnimationsActive,
                                    onSelectDevice = { dev ->
                                        val (w, h) = currentScreenPixels()
                                        vm.connectToDevice(dev, w, h, currentScreenHz())
                                    },
                                    onRememberDevice = { vm.rememberDevice(it.id) },
                                    onAgreeRemember = { vm.agreeRemember(it.id) },
                                    onRefuseRemember = { vm.refuseRemember(it.id) },
                                    onCancelRemember = { vm.cancelRemember(it.id) },
                                    onForgetDevice = { vm.forgetDevice(it.id) },
                                    onRenameDevice = { dev, alias -> vm.renameDevice(dev.id, alias) },
                                    onRetryDevice = {
                                        vm.retryDevice(it.id)
                                        vm.showToast(strings.toastRechecking)
                                    },
                                )
                                settingsTransition.AnimatedVisibility(
                                    visible = { it },
                                    enter = fadeIn(tween(180)) + slideInHorizontally(tween(240)) { it / 3 },
                                    exit = fadeOut(tween(150)) + slideOutHorizontally(tween(200)) { it / 3 },
                                ) {
                                    val settingsDevices by vm.devices.collectAsState()
                                    SettingsScreen(
                                        localDeviceId = state.localDeviceId,
                                        customName = state.customName,
                                        modelName = state.modelName,
                                        maxNameLen = RcViewModel.MAX_NAME_LEN,
                                        onSetName = { vm.setDeviceName(it) },
                                        themeMode = state.themeMode,
                                        onSetThemeMode = { vm.setThemeMode(it) },
                                        appLanguage = state.appLanguage,
                                        onSetAppLanguage = { vm.setAppLanguage(it) },
                                        ownRelays = state.ownRelays,
                                        onSetPrimaryRelay = { vm.setPrimaryRelay(it) },
                                        easyTier = state.easyTier,
                                        onRoomSave = vm::saveRoom,
                                        onRoomInstall = vm::installRoomPlugin,
                                        onRoomScan = { qrScannerOpen = true },
                                        devices = settingsDevices,
                                        unlockVaultMeta = state.unlockVaultMeta,
                                        onSaveUnlockCredential = vm::saveUnlockCredential,
                                        onSetUnlockAuto = vm::setUnlockAuto,
                                        onClearUnlockCredential = vm::clearUnlockCredential,
                                        networkCheck = state.networkCheck,
                                        onRunNetworkCheck = { vm.runNetworkCheck(this@MainActivity, updater.currentVersion) },
                                        onCopyNetworkReport = { vm.copyNetworkReport(this@MainActivity) },
                                        version = updater.currentVersion,
                                        update = updatePhase,
                                        onCheckUpdate = { updater.check() },
                                        onUpdateNow = { updater.update() },
                                        onCancelUpdate = { updater.cancel() },
                                        onRetryUpdate = { updater.retry() },
                                        onInstall = { updater.install() },
                                        onOpenReleaseNotes = {
                                            manualReleaseNotes = ReleaseNotesStore.currentNotes(
                                                context = this@MainActivity,
                                                currentVersion = updater.currentVersion,
                                                currentCode = updater.currentCode,
                                                isEn = strings.isEn,
                                            )
                                        },
                                        onBack = { settingsOpen = false },
                                    )
                                }
                                qrTransition.AnimatedVisibility(
                                    visible = { it },
                                    enter = fadeIn(tween(200)),
                                    exit = fadeOut(tween(160)),
                                ) {
                                    QrScannerScreen(
                                        onDecodedCode = { code ->
                                            qrScannerOpen = false
                                            if (code.startsWith("rcet1:")) {
                                                pendingRoom = vm.decodeRoom(code)
                                                if (pendingRoom == null) vm.showToast(if (strings.isEn) "Invalid room code" else "房间码无效")
                                            } else vm.pasteCode(code, showToastResult = true)
                                        },
                                        onSwitchToPaste = {
                                            qrScannerOpen = false
                                            openAddSheetTrigger += 1
                                        },
                                        onClose = { qrScannerOpen = false },
                                    )
                                }
                            }

                            AppLayer.Hub -> {
                                HubScreen(
                                    state = state,
                                    liveStats = liveStats,
                                    onBackToDevices = { vm.disconnectAndReturnToDevices() },
                                    onEnterFullscreen = { vm.enterFullscreen() },
                                    onFocusWindow = { vm.focusWindow(it) },
                                    onMoveWindowToMonitor = { win, mon -> vm.moveWindowToMonitor(win, mon) },
                                    onSelectMonitor = { vm.selectMonitor(it) },
                                    onOpenCreateVirtualDisplay = { vm.openCreateVirtualDisplay(forNoDisplay = false) },
                                    onCloseVirtualDisplay = { vm.closeVirtualDisplay(it) },
                                    onInstallVirtualDisplayDriver = { vm.installVirtualDisplayDriver() },
                                    onReconnect = {
                                        val (w, h) = currentScreenPixels()
                                        vm.reconnectActive(w, h, currentScreenHz())
                                    },
                                    onToggleOrientation = {
                                        hubInheritedLandscape = false
                                        toggleOrientation()
                                    },
                                    onSurfaceReady = { vm.attachSurface(AppLayer.Hub, it) },
                                    onSurfaceDestroyed = { vm.detachSurface(AppLayer.Hub, it) },
                                )
                            }

                            AppLayer.Fullscreen -> {
                                val hostCursor = vm.hostCursor.collectAsState()
                                val virtualKbmProfiles by vm.virtualKbmProfiles.collectAsState()
                                val virtualKbmPillPositions by vm.virtualKbmPillPositions.collectAsState()
                                val deletedKbmProfileName by vm.deletedKbmProfileName.collectAsState()
                                FullscreenScreen(
                                    state = state,
                                    liveStats = liveStats,
                                    hostCursor = hostCursor,
                                    menuExpanded = fullscreenMenuOpen,
                                    onMenuExpandedChange = { fullscreenMenuOpen = it },
                                    onReturnToHub = { vm.returnToHub() },
                                    onDisconnect = { vm.disconnectAndReturnToDevices() },
                                    onToggleOrientation = { toggleOrientation() },
                                    onSetTouchMode = { vm.setTouchMode(it) },
                                    onNativeMultiTouchChange = vm::setNativeMultiTouch,
                                    onUpdateFeedbackPrefs = vm::updateFeedbackPrefs,
                                    onResetFeedbackPrefs = vm::resetFeedbackPrefs,
                                    onTouchFrame = vm::sendTouchFrame,
                                    onUpdateQuality = { vm.setQuality(it) },
                                    onToggleAudioEnabled = { vm.toggleAudioEnabled() },
                                    onSetAudioVolume = { vol, commit -> vm.setAudioVolume(vol, commit) },
                                    onToggleHostAudioMute = { vm.toggleHostAudioMute() },
                                    onSetHostAudioVolume = { vol, commit -> vm.setHostAudioVolume(vol, commit) },
                                    onSetAudioLossless = { vm.setAudioLossless(it) },
                                    onSetAudioChannels = { vm.setAudioChannels(it) },
                                    onSelectMonitor = { vm.selectMonitor(it) },
                                    onOpenCreateVirtualDisplay = { vm.openCreateVirtualDisplay(forNoDisplay = false) },
                                    onCloseVirtualDisplay = { vm.closeVirtualDisplay(it) },
                                    onSetMonitorDpi = vm::setMonitorDpi,
                                    onToggleRememberMonitorDpi = vm::toggleRememberMonitorDpi,
                                    onInstallVirtualDisplayDriver = { vm.installVirtualDisplayDriver() },
                                    onTogglePrivacyScreen = { vm.togglePrivacyScreen() },
                                    onToggleAutoPrivacy = { vm.toggleAutoPrivacy() },
                                    onSetPrivacyOverlay = { vm.setPrivacyOverlay(it) },
                                    onToggleLockOnDisconnect = { vm.toggleLockOnDisconnect() },
                                    onUnlockNow = { vm.requestManualUnlock() },
                                    onMouseMove = { x, y -> vm.sendMouseMove(x, y) },
                                    onMouseButton = { b, d -> vm.sendMouseButton(b, d) },
                                    onImeTapUp = vm::sendImeTapUp,
                                    onImeProbe = vm::sendImeProbe,
                                    imeTargets = vm.imeTargets,
                                    onRegisterImeInvalidation = { invalidateImeInteraction = it },
                                    onRegisterHardwareKeyGate = { canForwardHardwareKey = it },
                                    onMouseDelta = { dx, dy -> vm.sendMouseDelta(dx, dy) },
                                    onReleaseAllInput = { vm.releaseAllInput() },
                                    externalMouseState = vm.externalMouseState,
                                    gameMouse = gameMouse,
                                    onPen = { phase, x, y, p, tx, ty, fl -> vm.sendPen(phase, x, y, p, tx, ty, fl) },
                                    onWheel = { d, h -> vm.sendWheel(d, h) },
                                    onSendText = { vm.sendText(it) },
                                    onSendKey = { scan, down -> vm.sendKey(scan, down) },
                                    onTapKey = { vm.tapKey(it) },
                                    onTapChord = { m, k -> vm.tapChord(m, k) },
                                    onShowToast = { vm.showToast(it) },
                                    onToggleVirtualGamepad = { vm.setVirtualGamepadOpen(it) },
                                    onVirtualGamepadState = { b, lt, rt, lx, ly, rx, ry ->
                                        vm.updateVirtualGamepad(b, lt, rt, lx, ly, rx, ry)
                                    },
                                    onInstallGamepadDriver = { vm.installGamepadDriver() },
                                    onDismissGamepadDriverBanner = { vm.dismissGamepadDriverBanner() },
                                    virtualKbmProfiles = virtualKbmProfiles,
                                    kbmPillPositions = virtualKbmPillPositions,
                                    deletedKbmProfileName = deletedKbmProfileName,
                                    onToggleVirtualKbm = { vm.setVirtualKbmOpen(it) },
                                    onAcknowledgeKbmRiskNotice = vm::acknowledgeVirtualKbmRiskNotice,
                                    onSelectKbmProfile = { vm.selectKbmProfile(it) },
                                    onSetKbmCameraMode = { vm.setKbmCameraMode(it) },
                                    onSetKbmBlankTapMode = { vm.setVirtualKbmBlankTapMode(it) },
                                    onSetKbmSensitivity = { vm.setKbmSensitivity(it) },
                                    onSetKbmOpacity = { vm.setKbmOpacity(it) },
                                    onSetKbmGyroMode = { vm.setKbmGyroMode(it) },
                                    onSetKbmGyroSensitivity = { vm.setKbmGyroSensitivity(it) },
                                    onSaveKbmPillPos = { portrait, pos -> vm.saveVirtualKbmPillPos(portrait, pos) },
                                    onSaveKbmLayout = { portrait, controls -> vm.saveKbmLayout(portrait, controls) },
                                    onCreateKbmProfile = { vm.createKbmProfile() },
                                    onRenameKbmProfile = { id, name -> vm.renameKbmProfile(id, name) },
                                    onDuplicateKbmProfile = { vm.duplicateKbmProfile(it) },
                                    onDeleteKbmProfile = { vm.deleteKbmProfile(it) },
                                    onUndoDeleteKbmProfile = { vm.undoDeleteKbmProfile() },
                                    onExportKbmShareCode = { vm.exportKbmShareCode(it) },
                                    onImportKbmShareCode = { vm.importKbmShareCode(it) },
                                    onRegisterKbmReleaseHook = { vm.registerKbmReleaseHook(it) },
                                    onSurfaceReady = { vm.attachSurface(AppLayer.Fullscreen, it) },
                                    onSurfaceDestroyed = { vm.detachSurface(AppLayer.Fullscreen, it) },
                                )
                            }
                        }
                    }

                    val incomingAsk = if (state.layer != AppLayer.Devices) {
                        remember(vm) {
                            vm.devices.map { devices -> devices.firstOrNull { it.ask == "in" } }
                        }.collectAsState(initial = vm.devices.value.firstOrNull { it.ask == "in" }).value
                    } else {
                        null
                    }
                    AnimatedVisibility(
                        visible = incomingAsk != null,
                        enter = fadeIn(tween(180)) + slideInVertically(initialOffsetY = { -it / 2 }),
                        exit = fadeOut(tween(150)) + slideOutVertically(targetOffsetY = { -it / 2 }),
                        modifier = Modifier
                            .align(Alignment.TopCenter)
                            .statusBarsPadding()
                            .padding(horizontal = 14.dp, vertical = 10.dp),
                    ) {
                        val req = incomingAsk
                        if (req != null) {
                            val isFull = state.layer == AppLayer.Fullscreen
                            FloatingGlass(
                                cornerRadius = 22.dp,
                                darkOverlay = isFull,
                                elevation = 14.dp,
                                modifier = Modifier.widthIn(max = 420.dp),
                            ) {
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(start = 15.dp, end = 10.dp, top = 10.dp, bottom = 10.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    androidx.compose.foundation.layout.Column(modifier = Modifier.weight(1f)) {
                                        Text(
                                            text = strings.incomingAskTitle(req.name),
                                            color = if (isFull) Color.White else c.label,
                                            fontSize = 13.sp,
                                            fontWeight = FontWeight.SemiBold,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        Text(
                                            text = strings.incomingAskSubtitle,
                                            color = if (isFull) Color(0xA8EBEBF5) else c.label2,
                                            fontSize = 11.5.sp,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    Box(
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(999.dp))
                                            .background(if (isFull) Color(0x24FFFFFF) else c.bgField)
                                            .liquidPress(pressedScale = 0.94f) { vm.refuseRemember(req.id) }
                                            .padding(horizontal = 11.dp, vertical = 6.dp),
                                    ) {
                                        Text(
                                            text = strings.btnRefuse,
                                            color = if (isFull) Color.White else c.label,
                                            fontSize = 12.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        )
                                    }
                                    Box(
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(999.dp))
                                            .background(if (isFull) Color(0xFFF5F5F7) else c.accent)
                                            .liquidPress(pressedScale = 0.94f) { vm.agreeRemember(req.id) }
                                            .padding(horizontal = 11.dp, vertical = 6.dp),
                                    ) {
                                        Text(
                                            text = strings.btnAgree,
                                            color = if (isFull) Color(0xFF141519) else c.onPrimary,
                                            fontSize = 12.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        )
                                    }
                                }
                            }
                        }
                    }

                    CreateVirtualDisplayOverlay(
                        visible = state.createDisplayOpen && state.layer != AppLayer.Devices,
                        forNoDisplay = state.createDisplayForNoDisplay,
                        vdriverStatus = state.vdriverStatus,
                        vdriverError = state.vdriverError,
                        virtualCount = state.monitors.count { it.isVirtual },
                        phoneSpec = state.phoneSpec,
                        pref = state.vdisplayPref,
                        onDismiss = { vm.dismissCreateVirtualDisplay() },
                        onInstallDriver = { vm.installVirtualDisplayDriver() },
                        onCreate = { autoMode, w, h, hz ->
                            vm.createVirtualDisplay(autoMode, w, h, hz)
                        },
                    )

                    ReleaseNotesOverlay(
                        payload = activeReleaseNotes,
                        onDismiss = {
                            if (manualReleaseNotes != null) {
                                manualReleaseNotes = null
                            } else {
                                ReleaseNotesStore.markSeen(this@MainActivity, updater.currentCode)
                                postUpdateNotes = null
                            }
                        },
                    )

                    val bannerText = if (state.layer != AppLayer.Devices && incomingAsk == null) {
                        receivedTexts.firstOrNull()
                    } else {
                        null
                    }
                    IncomingTextBanner(
                        item = bannerText,
                        devices = vm.devices,
                        darkOverlay = isFullscreenOverlay,
                        onPreview = { vm.textPreview.value = it },
                        onAction = { vm.useText(this@MainActivity, it, open = it.isLink) },
                        onDismiss = { vm.dismissText(this@MainActivity, it) },
                        modifier = Modifier
                            .align(Alignment.TopCenter)
                            .displayCutoutPadding()
                            .statusBarsPadding()
                            // Fullscreen capsule: 8 dp inset + 42 dp height.
                            .padding(top = if (isFullscreenOverlay) 50.dp else 0.dp)
                            .padding(horizontal = 14.dp, vertical = 10.dp),
                    )

                    FileShareTarget(
                        vm = vm,
                        darkOverlay = isFullscreenOverlay,
                    )

                    FileReceiveConsent(
                        vm = vm,
                        darkOverlay = isFullscreenOverlay,
                    )

                    TextPreviewSheet(
                        item = textPreview,
                        devices = vm.devices,
                        darkOverlay = isFullscreenOverlay,
                        onCopy = { vm.useText(this@MainActivity, it, open = false) },
                        onOpenLink = { vm.useText(this@MainActivity, it, open = true) },
                        onDismiss = { vm.textPreview.value = null },
                    )

                    // Floating Liquid Glass Toast
                    AnimatedVisibility(
                        visible = state.toastMessage != null,
                        enter = fadeIn(tween(160)) + slideInVertically(
                            initialOffsetY = { it / 2 },
                            animationSpec = spring(
                                dampingRatio = Spring.DampingRatioNoBouncy,
                                stiffness = Spring.StiffnessMedium,
                            ),
                        ),
                        exit = fadeOut(tween(140)) + slideOutVertically(targetOffsetY = { it / 2 }),
                        modifier = Modifier
                            .align(Alignment.BottomCenter)
                            .navigationBarsPadding()
                            .padding(bottom = 26.dp),
                    ) {
                        FloatingGlass(
                            cornerRadius = 999.dp,
                            darkOverlay = isFullscreenOverlay,
                            elevation = 10.dp,
                        ) {
                            Text(
                                text = state.toastMessage.orEmpty(),
                                color = if (isFullscreenOverlay) Color.White else c.label,
                                fontSize = 13.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier.padding(horizontal = 18.dp, vertical = 10.dp),
                            )
                        }
                    }
                }
            }
            }
        }
    }

    private fun isNightMode(): Boolean =
        (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES

    private fun isEffectiveDark(): Boolean = when (vm.ui.value.themeMode) {
        ThemeMode.Light -> false
        ThemeMode.Dark -> true
        ThemeMode.System -> isNightMode()
    }

    override fun onDestroy() {
        escReleaseHandler.removeCallbacks(escHoldRelease)
        vm.askNotificationPermission = null
        super.onDestroy()
    }

    override fun onNewIntent(intent: android.content.Intent) {
        super.onNewIntent(intent)
        vm.handleTransferIntent(this, intent)
    }

    override fun onResume() {
        super.onResume()
        // Also scans the LAN; computers waiting out a redial backoff are tried now.
        vm.onForeground(this)
        vm.clipboardFocus(hasWindowFocus())
        vm.updater(this).onResume()
        applySystemBars(vm.ui.value.layer, isEffectiveDark())
    }

    override fun onPause() {
        escReleaseHandler.removeCallbacks(escHoldRelease)
        vm.clipboardFocus(false)
        gameMouse.releaseTransient()
        super.onPause()
        if (!isChangingConfigurations) {
            vm.onGamepadPause()
            vm.releaseVirtualKbm()
        }
    }

    override fun onPictureInPictureModeChanged(
        isInPictureInPictureMode: Boolean,
        newConfig: Configuration,
    ) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        if (isInPictureInPictureMode) vm.releaseVirtualKbm()
    }

    override fun onStop() {
        super.onStop()
        // Left the screen or the screen went off (not a rotation): the computer
        // pauses the picture, and after 3 minutes the session ends.
        if (!isChangingConfigurations) vm.onBackground()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        vm.clipboardFocus(hasFocus && lifecycle.currentState.isAtLeast(androidx.lifecycle.Lifecycle.State.RESUMED))
        if (hasFocus) {
            applySystemBars(vm.ui.value.layer, isEffectiveDark())
        } else {
            escReleaseHandler.removeCallbacks(escHoldRelease)
            gameMouse.releaseTransient()
            vm.releaseAllInput()
        }
    }

    override fun onPointerCaptureChanged(hasCapture: Boolean) {
        gameMouse.onCaptureChanged(hasCapture, window.decorView)
    }

    // Observe new interactions before any Compose, native-touch or hardware handler consumes them.
    override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
        if (ev.actionMasked == MotionEvent.ACTION_DOWN || ev.actionMasked == MotionEvent.ACTION_POINTER_DOWN) {
            invalidateImeInteraction?.invoke()
        }
        return super.dispatchTouchEvent(ev)
    }

    override fun dispatchGenericMotionEvent(ev: MotionEvent): Boolean {
        if (ev.actionMasked == MotionEvent.ACTION_SCROLL || ev.actionMasked == MotionEvent.ACTION_BUTTON_PRESS ||
            ev.isFromSource(InputDevice.SOURCE_JOYSTICK)
        ) {
            invalidateImeInteraction?.invoke()
        }
        if (vm.handleGamepadMotionEvent(ev)) {
            return true
        }
        if (vm.ui.value.layer == AppLayer.Fullscreen && ev.isFromSource(InputDevice.SOURCE_MOUSE) && !gameMouse.granted) {
            when (ev.actionMasked) {
                MotionEvent.ACTION_SCROLL -> {
                    val v = (ev.getAxisValue(MotionEvent.AXIS_VSCROLL) * 120f).toInt()
                    val h = (ev.getAxisValue(MotionEvent.AXIS_HSCROLL) * 120f).toInt()
                    if (v != 0) vm.sendWheel(v, horizontal = false)
                    if (h != 0) vm.sendWheel(h, horizontal = true)
                    return true
                }
                MotionEvent.ACTION_BUTTON_PRESS, MotionEvent.ACTION_BUTTON_RELEASE -> {
                    val btn = ev.actionButton
                    val now = SystemClock.uptimeMillis()
                    if (btn == MotionEvent.BUTTON_SECONDARY || btn == MotionEvent.BUTTON_BACK) {
                        vm.recordMouseSecondaryOrBackMotion(now)
                    } else if (btn == MotionEvent.BUTTON_FORWARD) {
                        vm.recordMouseForwardMotion(now)
                    }
                    val handled = super.dispatchGenericMotionEvent(ev)
                    // Always consume non-primary mouse buttons in Fullscreen so ViewRootImpl
                    // never falls back to synthesizing KEYCODE_BACK (which would exit Fullscreen).
                    if (
                        btn == MotionEvent.BUTTON_SECONDARY ||
                        btn == MotionEvent.BUTTON_TERTIARY ||
                        btn == MotionEvent.BUTTON_BACK ||
                        btn == MotionEvent.BUTTON_FORWARD
                    ) {
                        return true
                    }
                    return handled
                }
            }
        }
        return super.dispatchGenericMotionEvent(ev)
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.action == KeyEvent.ACTION_DOWN) invalidateImeInteraction?.invoke()
        val isGameMouseHotkey = event.keyCode == KeyEvent.KEYCODE_G &&
            ((event.isCtrlPressed && event.isAltPressed && event.isShiftPressed && event.action == KeyEvent.ACTION_DOWN) ||
                event.downTime == gameMouseHotkeyDownTime)
        if (vm.ui.value.layer == AppLayer.Fullscreen && isGameMouseHotkey) {
            if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                gameMouseHotkeyDownTime = event.downTime
                if (gameMouse.armed) {
                    gameMouse.releaseByUser()
                } else {
                    val strings = resolveRcStrings(vm.ui.value.appLanguage)
                    gameMouse.start {
                        vm.showToast(
                            if (strings.isEn) "Mouse capture unavailable in this window; switch to fullscreen and retry"
                            else "当前窗口未获鼠标捕获，请切回全屏重试",
                        )
                    }
                }
            } else if (event.action == KeyEvent.ACTION_UP) {
                gameMouseHotkeyDownTime = -1L
            }
            return true
        }
        if (vm.handleGamepadKeyEvent(event)) {
            return true
        }
        if (
            vm.ui.value.layer == AppLayer.Fullscreen &&
            (event.isFromSource(InputDevice.SOURCE_MOUSE) || event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)) &&
            (event.action == KeyEvent.ACTION_DOWN || event.action == KeyEvent.ACTION_UP)
        ) {
            val isDown = event.action == KeyEvent.ACTION_DOWN
            val isRepeat = event.repeatCount > 0
            val now = SystemClock.uptimeMillis()
            when (event.keyCode) {
                KeyEvent.KEYCODE_BACK -> if (shouldHandleMouseBackKey(
                        event.scanCode,
                        event.device?.keyboardType ?: InputDevice.KEYBOARD_TYPE_NONE,
                    )
                ) {
                    return vm.handleMouseBackKey(isDown, isRepeat, now)
                }
                KeyEvent.KEYCODE_FORWARD -> return vm.handleMouseForwardKey(isDown, isRepeat, now)
            }
        }
        val device = event.device
        val remoteKeyboardActive = vm.ui.value.layer == AppLayer.Fullscreen && (canForwardHardwareKey?.invoke() ?: true)
        val localEditTextFocused = currentFocus is EditText && currentFocus !is com.rc.android.ui.RemoteDirectImeView
        val isAlphabeticOrExternal = device != null &&
            (device.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC || device.isExternal)
        if (com.rc.android.ui.shouldForwardHardwareKeyToRemote(
                isFullscreen = remoteKeyboardActive,
                editTextFocused = localEditTextFocused,
                deviceId = event.deviceId,
                hasDevice = device != null,
                isVirtualDevice = device?.isVirtual ?: true,
                isKeyboardSource = event.isFromSource(InputDevice.SOURCE_KEYBOARD),
                flags = event.flags,
                keyCode = event.keyCode,
                isAlphabeticOrExternal = isAlphabeticOrExternal,
            )
        ) {
            val scan = androidKeyToWindowsScan(event.keyCode)
            if (scan != 0) {
                when (event.action) {
                    KeyEvent.ACTION_DOWN -> {
                        if (scan == 0x01 && event.repeatCount == 0 && gameMouse.armed) {
                            escReleaseHandler.removeCallbacks(escHoldRelease)
                            escReleaseHandler.postDelayed(escHoldRelease, 1000L)
                        }
                        vm.sendKey(scan, true)
                        return true
                    }
                    KeyEvent.ACTION_UP -> {
                        if (scan == 0x01) {
                            escReleaseHandler.removeCallbacks(escHoldRelease)
                        }
                        vm.sendKey(scan, false)
                        return true
                    }
                }
            }
        }
        return super.dispatchKeyEvent(event)
    }

    private fun androidKeyToWindowsScan(keyCode: Int): Int = when (keyCode) {
        KeyEvent.KEYCODE_ESCAPE, KeyEvent.KEYCODE_BACK -> 0x01
        KeyEvent.KEYCODE_1 -> 0x02
        KeyEvent.KEYCODE_2 -> 0x03
        KeyEvent.KEYCODE_3 -> 0x04
        KeyEvent.KEYCODE_4 -> 0x05
        KeyEvent.KEYCODE_5 -> 0x06
        KeyEvent.KEYCODE_6 -> 0x07
        KeyEvent.KEYCODE_7 -> 0x08
        KeyEvent.KEYCODE_8 -> 0x09
        KeyEvent.KEYCODE_9 -> 0x0A
        KeyEvent.KEYCODE_0 -> 0x0B
        KeyEvent.KEYCODE_MINUS -> 0x0C
        KeyEvent.KEYCODE_EQUALS -> 0x0D
        KeyEvent.KEYCODE_DEL -> 0x0E
        KeyEvent.KEYCODE_TAB -> 0x0F
        KeyEvent.KEYCODE_Q -> 0x10
        KeyEvent.KEYCODE_W -> 0x11
        KeyEvent.KEYCODE_E -> 0x12
        KeyEvent.KEYCODE_R -> 0x13
        KeyEvent.KEYCODE_T -> 0x14
        KeyEvent.KEYCODE_Y -> 0x15
        KeyEvent.KEYCODE_U -> 0x16
        KeyEvent.KEYCODE_I -> 0x17
        KeyEvent.KEYCODE_O -> 0x18
        KeyEvent.KEYCODE_P -> 0x19
        KeyEvent.KEYCODE_LEFT_BRACKET -> 0x1A
        KeyEvent.KEYCODE_RIGHT_BRACKET -> 0x1B
        KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> 0x1C
        KeyEvent.KEYCODE_CTRL_LEFT -> 0x1D
        KeyEvent.KEYCODE_A -> 0x1E
        KeyEvent.KEYCODE_S -> 0x1F
        KeyEvent.KEYCODE_D -> 0x20
        KeyEvent.KEYCODE_F -> 0x21
        KeyEvent.KEYCODE_G -> 0x22
        KeyEvent.KEYCODE_H -> 0x23
        KeyEvent.KEYCODE_J -> 0x24
        KeyEvent.KEYCODE_K -> 0x25
        KeyEvent.KEYCODE_L -> 0x26
        KeyEvent.KEYCODE_SEMICOLON -> 0x27
        KeyEvent.KEYCODE_APOSTROPHE -> 0x28
        KeyEvent.KEYCODE_GRAVE -> 0x29
        KeyEvent.KEYCODE_SHIFT_LEFT -> 0x2A
        KeyEvent.KEYCODE_BACKSLASH -> 0x2B
        KeyEvent.KEYCODE_Z -> 0x2C
        KeyEvent.KEYCODE_X -> 0x2D
        KeyEvent.KEYCODE_C -> 0x2E
        KeyEvent.KEYCODE_V -> 0x2F
        KeyEvent.KEYCODE_B -> 0x30
        KeyEvent.KEYCODE_N -> 0x31
        KeyEvent.KEYCODE_M -> 0x32
        KeyEvent.KEYCODE_COMMA -> 0x33
        KeyEvent.KEYCODE_PERIOD -> 0x34
        KeyEvent.KEYCODE_SLASH -> 0x35
        KeyEvent.KEYCODE_SHIFT_RIGHT -> 0x36
        KeyEvent.KEYCODE_ALT_LEFT -> 0x38
        KeyEvent.KEYCODE_SPACE -> 0x39
        KeyEvent.KEYCODE_CAPS_LOCK -> 0x3A
        KeyEvent.KEYCODE_F1 -> 0x3B
        KeyEvent.KEYCODE_F2 -> 0x3C
        KeyEvent.KEYCODE_F3 -> 0x3D
        KeyEvent.KEYCODE_F4 -> 0x3E
        KeyEvent.KEYCODE_F5 -> 0x3F
        KeyEvent.KEYCODE_F6 -> 0x40
        KeyEvent.KEYCODE_F7 -> 0x41
        KeyEvent.KEYCODE_F8 -> 0x42
        KeyEvent.KEYCODE_F9 -> 0x43
        KeyEvent.KEYCODE_F10 -> 0x44
        KeyEvent.KEYCODE_F11 -> 0x57
        KeyEvent.KEYCODE_F12 -> 0x58
        KeyEvent.KEYCODE_CTRL_RIGHT -> 0xE01D
        KeyEvent.KEYCODE_ALT_RIGHT -> 0xE038
        KeyEvent.KEYCODE_META_LEFT -> 0xE05B
        KeyEvent.KEYCODE_DPAD_UP -> 0xE048
        KeyEvent.KEYCODE_DPAD_DOWN -> 0xE050
        KeyEvent.KEYCODE_DPAD_LEFT -> 0xE04B
        KeyEvent.KEYCODE_DPAD_RIGHT -> 0xE04D
        KeyEvent.KEYCODE_MOVE_HOME -> 0xE047
        KeyEvent.KEYCODE_MOVE_END -> 0xE04F
        KeyEvent.KEYCODE_PAGE_UP -> 0xE049
        KeyEvent.KEYCODE_PAGE_DOWN -> 0xE051
        KeyEvent.KEYCODE_INSERT -> 0xE052
        KeyEvent.KEYCODE_FORWARD_DEL -> 0xE053
        else -> 0
    }

    private fun currentScreenPixels(): Pair<Int, Int> {
        return if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
            val bounds = windowManager.currentWindowMetrics.bounds
            bounds.width() to bounds.height()
        } else {
            val dm = resources.displayMetrics
            dm.widthPixels to dm.heightPixels
        }
    }

    private fun currentScreenHz(): Int {
        val disp = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) display else null
        val hz = disp?.refreshRate ?: @Suppress("DEPRECATION") windowManager.defaultDisplay?.refreshRate ?: 60f
        return kotlin.math.round(hz).toInt().coerceIn(60, 240)
    }

    private fun toggleOrientation() {
        val isLand = resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE
        val nextPref = if (isLand) FullscreenOrientation.Portrait else FullscreenOrientation.Landscape
        if (vm.ui.value.layer == AppLayer.Fullscreen) {
            vm.setFullscreenOrientation(nextPref)
        }
        requestedOrientation = if (isLand) {
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
        } else {
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        }
    }

    private fun applySystemBars(layer: AppLayer, isDark: Boolean) {
        val controller = WindowInsetsControllerCompat(window, window.decorView)
        val lightIcons = when (layer) {
            AppLayer.Fullscreen -> false
            else -> !isDark
        }
        controller.isAppearanceLightStatusBars = lightIcons
        controller.isAppearanceLightNavigationBars = lightIcons

        val isLandscape = resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE

        when {
            // Fullscreen on all devices: hide both status & navigation bars
            layer == AppLayer.Fullscreen -> {
                controller.systemBarsBehavior =
                    WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                controller.hide(WindowInsetsCompat.Type.systemBars())
            }
            // Landscape (phones and tablets): vertical space is scarce, so hide the status bar
            isLandscape -> {
                controller.systemBarsBehavior =
                    WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                controller.hide(WindowInsetsCompat.Type.statusBars())
                controller.show(WindowInsetsCompat.Type.navigationBars())
            }
            // Portrait: show system bars normally
            else -> {
                controller.show(WindowInsetsCompat.Type.systemBars())
            }
        }
    }
}
