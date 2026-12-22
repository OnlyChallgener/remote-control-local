package com.rc.android.ui

import android.text.format.Formatter
import androidx.activity.compose.BackHandler
import androidx.compose.material3.LinearProgressIndicator
import com.rc.android.state.FileTransferPhase
import com.rc.android.state.FileTransferProgress
import com.rc.android.state.formatFileTransferSpeed
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.KeyboardArrowRight
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.DeleteOutline
import androidx.compose.material.icons.rounded.AttachFile
import androidx.compose.material.icons.rounded.TextFields
import androidx.compose.material.icons.rounded.Edit
import androidx.compose.material.icons.rounded.MoreHoriz
import androidx.compose.material.icons.rounded.QrCodeScanner
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.pulltorefresh.rememberPullToRefreshState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.model.DeviceItem
import com.rc.android.model.RcUiState
import com.rc.android.state.RcViewModel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DevicesScreen(
    state: RcUiState,
    onRefreshScan: () -> Unit,
    @Suppress("UNUSED_PARAMETER") onToggleOrientation: () -> Unit,
    onPasteCode: (String) -> Unit,
    onClearPasteFeedback: () -> Unit,
    onOpenScanner: () -> Unit,
    openAddSheetTrigger: Int = 0,
    animationsActive: Boolean = true,
    onSelectDevice: (DeviceItem) -> Unit,
    onRememberDevice: (DeviceItem) -> Unit,
    onAgreeRemember: (DeviceItem) -> Unit,
    onRefuseRemember: (DeviceItem) -> Unit,
    onCancelRemember: (DeviceItem) -> Unit,
    onForgetDevice: (DeviceItem) -> Unit,
    onRenameDevice: (DeviceItem, String) -> Unit,
    onRetryDevice: (DeviceItem) -> Unit,
    onOpenSettings: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val clipboard = LocalClipboardManager.current
    val fileVm: RcViewModel = androidx.lifecycle.viewmodel.compose.viewModel()
    val pendingSendPeerId = rememberSaveable { mutableStateOf<String?>(null) }
    val filePicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { files ->
        takeFileSendPeer(pendingSendPeerId)?.let { fileVm.sendFiles(it, files) }
    }
    val sendFiles: (DeviceItem) -> Unit = { device ->
        if (!device.isOnline) {
            fileVm.showToast(s.fileTargetUnavailable(device.status))
        } else if (pendingSendPeerId.value == null) {
            pendingSendPeerId.value = device.id
            filePicker.launch(arrayOf("*/*"))
        }
    }
    var textPeer by remember { mutableStateOf<String?>(null) }
    val sendText: (DeviceItem) -> Unit = { device ->
        if (device.isOnline) textPeer = device.id else fileVm.showToast(s.fileTargetUnavailable(device.status))
    }
    val devices by fileVm.devices.collectAsState()
    val incomingTexts by RcViewModel.receivedTexts.collectAsState()
    val pendingFiles by fileVm.pendingFiles.collectAsState()
    val busyFiles by fileVm.receivingFiles.collectAsState()
    val activeTransfers by RcViewModel.fileProgress.collectAsState()
    val recentFile by fileVm.lastReceivedFile.collectAsState()
    val scope = rememberCoroutineScope()
    val listState = rememberLazyListState()
    val pullState = rememberPullToRefreshState()
    val glassBackdrop = rememberGlassBackdrop()

    var addSheetOpen by remember { mutableStateOf(false) }
    var codeText by remember { mutableStateOf("") }
    var isRefreshing by remember { mutableStateOf(false) }
    var renamingDeviceId by remember { mutableStateOf<String?>(null) }
    var renameDraft by remember { mutableStateOf(TextFieldValue("")) }

    LaunchedEffect(openAddSheetTrigger) {
        if (openAddSheetTrigger > 0) {
            onClearPasteFeedback()
            addSheetOpen = true
        }
    }

    val topBarStuck by remember {
        derivedStateOf {
            listState.firstVisibleItemIndex > 0 || listState.firstVisibleItemScrollOffset > 6
        }
    }
    val topBarBg by animateColorAsState(
        targetValue = if (topBarStuck) c.navStuck else Color.Transparent,
        animationSpec = tween(220),
        label = "devTopBarBg",
    )

    LaunchedEffect(state.pasteFeedback) {
        val fb = state.pasteFeedback
        if (fb != null && fb.ok && addSheetOpen) {
            delay(850L)
            addSheetOpen = false
            codeText = ""
            onClearPasteFeedback()
        }
    }

    BackHandler(enabled = addSheetOpen || textPeer != null || renamingDeviceId != null) {
        when {
            textPeer != null -> textPeer = null
            renamingDeviceId != null -> renamingDeviceId = null
            else -> {
                addSheetOpen = false
                onClearPasteFeedback()
            }
        }
    }

    // Match android-v2.html: active/checking/asking/unreach/refused stay in 可用电脑, offline goes to 离线.
    val activeDevices = remember(devices) {
        devices.filter { it.status != "offline" || it.ask == "in" }
    }
    val offlineDevices = remember(devices) {
        devices.filter { it.status == "offline" && it.ask != "in" }
    }

    Box(modifier = Modifier.fillMaxSize()) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .glassBackdropSource(glassBackdrop, active = addSheetOpen || textPeer != null),
        ) {
            AmbientWallpaperBackground()

            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .navigationBarsPadding(),
            ) {
                // Minimalist Apple Liquid Glass top bar: title left, only + (tap: sheet, long-press: scan) and ⚙ right.
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(topBarBg)
                        .statusBarsPadding(),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(56.dp)
                            .padding(start = 20.dp, end = 16.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = "Remote Control",
                            color = c.label,
                            fontSize = 21.sp,
                            fontWeight = FontWeight.Bold,
                            letterSpacing = (-0.5).sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            DevicesAddButton(
                                contentDescription = s.addComputerDesc,
                                onClick = {
                                    onClearPasteFeedback()
                                    addSheetOpen = true
                                },
                                onLongClick = onOpenScanner,
                            )
                            LiquidNavCircleButton(
                                onClick = onOpenSettings,
                                contentDescription = s.settings,
                            ) {
                                GearIcon(tint = c.label, size = 17.5.dp, strokeWidth = 1.65.dp)
                            }
                        }
                    }
                    if (topBarStuck) {
                        HairlineDivider()
                    }
                }

            val context = LocalContext.current
            val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
            val showPullHeader by remember {
                derivedStateOf { pullOffsetDpValue(pullState.distanceFraction.coerceAtLeast(0f)) > 1f }
            }
            val readyToRefresh by remember {
                derivedStateOf { pullState.distanceFraction >= 1f && !isRefreshing }
            }

            LaunchedEffect(readyToRefresh) {
                if (readyToRefresh) {
                    playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
                }
            }

            PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = {
                    if (!isRefreshing) {
                        isRefreshing = true
                        onRefreshScan()
                        scope.launch {
                            delay(920L)
                            isRefreshing = false
                        }
                    }
                },
                state = pullState,
                // No Material floating ball: the whole page translates smoothly with inline Apple header.
                indicator = {},
                modifier = Modifier.fillMaxSize(),
            ) {
                BoxWithConstraints(
                    modifier = Modifier.fillMaxSize(),
                    contentAlignment = Alignment.TopCenter,
                ) {
                    val isWide = maxWidth >= 600.dp
                    val maxContentW = if (isWide) 960.dp else 640.dp
                    val hPad = if (isWide) 24.dp else 16.dp

                    // Inline Apple-style pull header strictly clipped inside the revealed gap above the displaced list
                    if (showPullHeader) {
                        Box(
                            modifier = Modifier
                                .align(Alignment.TopCenter)
                                .fillMaxWidth()
                                .layout { measurable, constraints ->
                                    val hPx = pullOffsetDpValue(pullState.distanceFraction.coerceAtLeast(0f))
                                        .dp.roundToPx().coerceAtLeast(0)
                                    val placeable = measurable.measure(
                                        constraints.copy(minHeight = hPx, maxHeight = hPx),
                                    )
                                    layout(placeable.width, hPx) {
                                        placeable.place(0, 0)
                                    }
                                }
                                .clipToBounds(),
                            contentAlignment = Alignment.Center,
                        ) {
                            Row(
                                modifier = Modifier
                                    .graphicsLayer {
                                        val dpVal = pullOffsetDpValue(pullState.distanceFraction.coerceAtLeast(0f))
                                        val headerProgress = (dpVal / 42f).coerceIn(0f, 1f)
                                        val headerScale = 0.84f + 0.16f * headerProgress
                                        alpha = headerProgress
                                        scaleX = headerScale
                                        scaleY = headerScale
                                    },
                                horizontalArrangement = Arrangement.Center,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                if (isRefreshing) {
                                    CircularProgressIndicator(
                                        color = c.label2,
                                        strokeWidth = 2.dp,
                                        modifier = Modifier.size(15.dp),
                                    )
                                } else {
                                    Canvas(modifier = Modifier.size(15.dp)) {
                                        val pullFraction = pullState.distanceFraction.coerceAtLeast(0f)
                                        val stroke = Stroke(width = 2.dp.toPx(), cap = StrokeCap.Round)
                                        val sweep = (pullFraction.coerceIn(0f, 1f) * 270f).coerceAtLeast(24f)
                                        drawArc(
                                            color = c.label2,
                                            startAngle = -90f + pullFraction * 120f,
                                            sweepAngle = sweep,
                                            useCenter = false,
                                            style = stroke,
                                        )
                                    }
                                }
                                Spacer(Modifier.width(8.dp))
                                Text(
                                    text = when {
                                        isRefreshing -> s.scanningLan
                                        readyToRefresh -> s.releaseToRefresh
                                        else -> s.pullToRefresh
                                    },
                                    color = c.label2,
                                    fontSize = 12.5.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                            }
                        }
                    }

                    val activeRows = remember(activeDevices, isWide) {
                        if (isWide) activeDevices.chunked(2) else emptyList()
                    }
                    val offlineRows = remember(offlineDevices, isWide) {
                        if (isWide) offlineDevices.chunked(2) else emptyList()
                    }

                    LazyColumn(
                        state = listState,
                        modifier = Modifier
                            .fillMaxSize()
                            .widthIn(max = maxContentW)
                            .graphicsLayer {
                                translationY = pullOffsetDpValue(pullState.distanceFraction.coerceAtLeast(0f)) * density
                            },
                        contentPadding = PaddingValues(
                            start = hPad,
                            end = hPad,
                            top = 8.dp,
                            bottom = 42.dp,
                        ),
                    ) {
                        if (activeTransfers.isNotEmpty()) {
                            item(key = "file_transfer_progress") {
                                TransferProgressRows(
                                    transfers = activeTransfers,
                                    deviceNames = devices.associate { it.id to it.name },
                                )
                            }
                        }
                        val hasFileDelivery = incomingTexts.isNotEmpty() || recentFile != null || devices.any { d ->
                            val offer = pendingFiles[d.id]
                            d.isOnline && offer != null && !offer.confirm &&
                                !(offer.count == offer.textCount && d.id in busyFiles)
                        }
                        if (hasFileDelivery) {
                            item(key = "file_delivery") {
                                Box(Modifier.padding(bottom = 22.dp)) {
                                    FilePendingRows(devices)
                                }
                            }
                        }
                        if (state.initError != null) {
                            item(key = "init_error") {
                                LiquidGlassGroup(
                                    cornerRadius = 18.dp,
                                    modifier = Modifier.padding(bottom = 22.dp),
                                ) {
                                    Text(
                                        text = "${s.initFailedPrefix}${state.initError}",
                                        color = c.redText,
                                        fontSize = 13.sp,
                                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                                    )
                                }
                            }
                        }

                        if (activeDevices.isNotEmpty()) {
                            deviceGroupItems(
                                groupKey = "active",
                                title = s.availableComputers,
                                devices = activeDevices,
                                wideRows = activeRows,
                                isWide = isWide,
                                isOfflineSection = false,
                                animationsActive = animationsActive,
                                renamingDeviceId = renamingDeviceId,
                                renameDraft = renameDraft,
                                onRenameDraftChange = { renameDraft = it },
                                onStartRename = {
                                    renamingDeviceId = it.id
                                    renameDraft = TextFieldValue(it.name, selection = TextRange(0, it.name.length))
                                },
                                onCommitRename = { dev, newName ->
                                    renamingDeviceId = null
                                    if (newName.trim() != dev.name) {
                                        onRenameDevice(dev, newName)
                                    }
                                },
                                onCancelRename = { renamingDeviceId = null },
                                onSelectDevice = onSelectDevice,
                                onRememberDevice = onRememberDevice,
                                onAgreeRemember = onAgreeRemember,
                                onRefuseRemember = onRefuseRemember,
                                onCancelRemember = onCancelRemember,
                                onForgetDevice = onForgetDevice,
                                onRetryDevice = onRetryDevice,
                                onSendFiles = sendFiles,
                                onSendText = sendText,
                            )
                        } else if (devices.isEmpty() && state.initError == null) {
                            item(key = "empty_scanning") {
                                Column(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(bottom = 22.dp),
                                    verticalArrangement = Arrangement.spacedBy(7.dp),
                                ) {
                                    DeviceSectionHeader(title = s.availableComputers, count = 0)
                                    LiquidGlassGroup {
                                        Row(
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .padding(horizontal = 18.dp, vertical = 24.dp),
                                            horizontalArrangement = Arrangement.Center,
                                            verticalAlignment = Alignment.CenterVertically,
                                        ) {
                                            StatusDot(color = c.label2, breathing = animationsActive, size = 7.dp)
                                            Spacer(Modifier.width(10.dp))
                                            Text(
                                                text = s.scanningLanEmpty,
                                                color = c.label2,
                                                fontSize = 13.5.sp,
                                            )
                                        }
                                    }
                                }
                            }
                        }

                        if (offlineDevices.isNotEmpty()) {
                            deviceGroupItems(
                                groupKey = "offline",
                                title = s.offlineComputers,
                                devices = offlineDevices,
                                wideRows = offlineRows,
                                isWide = isWide,
                                isOfflineSection = true,
                                animationsActive = animationsActive,
                                renamingDeviceId = renamingDeviceId,
                                renameDraft = renameDraft,
                                onRenameDraftChange = { renameDraft = it },
                                onStartRename = {
                                    renamingDeviceId = it.id
                                    renameDraft = TextFieldValue(it.name, selection = TextRange(0, it.name.length))
                                },
                                onCommitRename = { dev, newName ->
                                    renamingDeviceId = null
                                    if (newName.trim() != dev.name) {
                                        onRenameDevice(dev, newName)
                                    }
                                },
                                onCancelRename = { renamingDeviceId = null },
                                onSelectDevice = onSelectDevice,
                                onRememberDevice = onRememberDevice,
                                onAgreeRemember = onAgreeRemember,
                                onRefuseRemember = onRefuseRemember,
                                onCancelRemember = onCancelRemember,
                                onForgetDevice = onForgetDevice,
                                onRetryDevice = onRetryDevice,
                                onSendFiles = sendFiles,
                                onSendText = sendText,
                            )
                        }

                        item(key = "footnote") {
                            Text(
                                text = s.homeFootnote,
                                color = c.label3,
                                fontSize = 12.sp,
                                lineHeight = 18.sp,
                                textAlign = TextAlign.Center,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 12.dp, vertical = 2.dp),
                            )
                        }
                    }
                }
            }
        }
        }

        // Scrim for floating Add sheet
        AnimatedVisibility(
            visible = addSheetOpen,
            enter = fadeIn(tween(180)),
            exit = fadeOut(tween(160)),
            modifier = Modifier.fillMaxSize(),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(c.sheetBackdrop)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) {
                        addSheetOpen = false
                        onClearPasteFeedback()
                    },
            )
        }

        // Floating Liquid Glass Add Sheet (`30.dp` radius, grab bar, paste-code only)
        AnimatedVisibility(
            visible = addSheetOpen,
            enter = slideInVertically(
                initialOffsetY = { it / 2 },
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ) + fadeIn(tween(180)),
            exit = slideOutVertically(
                targetOffsetY = { it / 2 },
                animationSpec = tween(160),
            ) + fadeOut(tween(140)),
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .navigationBarsPadding()
                .imePadding()
                .padding(horizontal = 12.dp, vertical = 14.dp),
        ) {
            val sheetShape = RoundedCornerShape(30.dp)
            val sheetRim = Brush.linearGradient(
                0.0f to c.rimHi,
                0.35f to c.rimMid,
                0.65f to Color.Transparent,
                1.0f to c.rimLo,
            )
            var fieldFocused by remember { mutableStateOf(false) }

            Box(
                modifier = Modifier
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
                        if (supportsBackdropBlur) {
                            Modifier.glassBackdropBlur(glassBackdrop, pageColor = c.bg, radius = 32.dp)
                        } else {
                            Modifier
                        },
                    )
                    .background(c.sheetBg)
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
                    // Subtle top grabber
                    Box(
                        modifier = Modifier
                            .align(Alignment.CenterHorizontally)
                            .padding(bottom = 2.dp)
                            .width(36.dp)
                            .height(4.5.dp)
                            .clip(RoundedCornerShape(3.dp))
                            .background(c.label3.copy(alpha = 0.55f)),
                    )

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Text(
                            text = s.addSheetTitle,
                            color = c.label,
                            fontSize = 18.sp,
                            fontWeight = FontWeight.Bold,
                            letterSpacing = (-0.2).sp,
                        )
                        Box(
                            modifier = Modifier
                                .size(30.dp)
                                .clip(CircleShape)
                                .background(c.bgField)
                                .liquidPress(pressedScale = 0.9f) {
                                    addSheetOpen = false
                                    onClearPasteFeedback()
                                },
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.Close,
                                contentDescription = s.close,
                                tint = c.label2,
                                modifier = Modifier.size(15.dp),
                            )
                        }
                    }

                    // Hero "扫一扫连接" Liquid Glass card matching android.html `.scan-hero`
                    val heroShape = RoundedCornerShape(18.dp)
                    val heroBg = if (c.isDark) {
                        Brush.linearGradient(listOf(Color(0x380A84FF), Color(0x1C64D2FF)))
                    } else {
                        Brush.linearGradient(listOf(Color(0x21007AFF), Color(0x175AC8FA)))
                    }
                    val heroBorder = if (c.isDark) Color(0x4264B9FF) else Color(0x33007AFF)
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(heroShape)
                            .background(heroBg)
                            .border(1.dp, heroBorder, heroShape)
                            .liquidPress(pressedScale = 0.975f) {
                                addSheetOpen = false
                                onClearPasteFeedback()
                                onOpenScanner()
                            }
                            .padding(horizontal = 14.dp, vertical = 13.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(13.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(44.dp)
                                .shadow(
                                    elevation = 8.dp,
                                    shape = RoundedCornerShape(13.dp),
                                    ambientColor = Color(0x850A84FF),
                                    spotColor = Color(0x850A84FF),
                                )
                                .clip(RoundedCornerShape(13.dp))
                                .background(
                                    Brush.linearGradient(listOf(Color(0xFF0A84FF), Color(0xFF38BDF8))),
                                ),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.QrCodeScanner,
                                contentDescription = null,
                                tint = Color.White,
                                modifier = Modifier.size(22.dp),
                            )
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = s.scanHeroTitle,
                                color = c.label,
                                fontSize = 15.5.sp,
                                fontWeight = FontWeight.Bold,
                                letterSpacing = (-0.15).sp,
                            )
                            Text(
                                text = s.scanHeroSubtitle,
                                color = c.label2,
                                fontSize = 12.sp,
                                lineHeight = 16.sp,
                                modifier = Modifier.padding(top = 2.dp),
                            )
                        }
                        Icon(
                            imageVector = Icons.AutoMirrored.Rounded.KeyboardArrowRight,
                            contentDescription = null,
                            tint = c.label3,
                            modifier = Modifier.size(18.dp),
                        )
                    }

                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 2.dp, vertical = 1.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Box(Modifier.weight(1f).height(0.5.dp).background(c.separator))
                        Text(
                            text = s.addSheetOr,
                            color = c.label3,
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Box(Modifier.weight(1f).height(0.5.dp).background(c.separator))
                    }

                    val fieldShape = RoundedCornerShape(14.dp)
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(48.dp)
                            .clip(fieldShape)
                            .background(c.bgField)
                            .then(
                                if (fieldFocused) {
                                    Modifier.border(1.5.dp, c.accent, fieldShape)
                                } else {
                                    Modifier
                                },
                            )
                            .padding(horizontal = 14.dp),
                        contentAlignment = Alignment.CenterStart,
                    ) {
                        if (codeText.isEmpty()) {
                            Text(
                                text = s.pastePlaceholder,
                                color = c.label3,
                                fontSize = 14.sp,
                            )
                        }
                        BasicTextField(
                            value = codeText,
                            onValueChange = { codeText = it },
                            singleLine = true,
                            textStyle = TextStyle(
                                color = c.label,
                                fontSize = 14.sp,
                                fontFamily = FontFamily.Monospace,
                            ),
                            cursorBrush = SolidColor(c.accent),
                            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                            keyboardActions = KeyboardActions(
                                onDone = {
                                    val target = codeText.trim()
                                    if (target.isNotEmpty() && !state.pasteBusy) {
                                        onPasteCode(target)
                                    }
                                },
                            ),
                            modifier = Modifier
                                .fillMaxWidth()
                                .onFocusChanged { fieldFocused = it.isFocused },
                        )
                    }

                    state.pasteFeedback?.let { fb ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.padding(horizontal = 4.dp),
                        ) {
                            if (fb.ok) {
                                Icon(
                                    imageVector = Icons.Rounded.Check,
                                    contentDescription = null,
                                    tint = c.greenText,
                                    modifier = Modifier.size(15.dp),
                                )
                            }
                            Text(
                                text = s.localizeNativeMessage(fb.message),
                                color = if (fb.ok) c.greenText else c.redText,
                                fontSize = 12.5.sp,
                            )
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .height(46.dp)
                                .clip(RoundedCornerShape(15.dp))
                                .background(c.bgField)
                                .liquidPress(pressedScale = 0.96f) {
                                    val clipText = clipboard.getText()?.text?.trim().orEmpty()
                                    if (clipText.isNotEmpty()) {
                                        codeText = clipText
                                    }
                                },
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = s.pasteFromClipboard,
                                color = c.label,
                                fontSize = 15.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }

                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .height(46.dp)
                                .alpha(if (state.pasteBusy) 0.65f else 1f)
                                .clip(RoundedCornerShape(15.dp))
                                .background(Brush.verticalGradient(listOf(c.primaryTop, c.primaryBottom)))
                                .liquidPress(enabled = !state.pasteBusy, pressedScale = 0.96f) {
                                    val target = codeText.trim().ifEmpty {
                                        clipboard.getText()?.text?.trim().orEmpty().also { codeText = it }
                                    }
                                    onPasteCode(target)
                                },
                            contentAlignment = Alignment.Center,
                        ) {
                            if (state.pasteBusy) {
                                CircularProgressIndicator(
                                    color = c.onPrimary,
                                    strokeWidth = 2.dp,
                                    modifier = Modifier.size(18.dp),
                                )
                            } else {
                                Text(
                                    text = s.btnAdd,
                                    color = c.onPrimary,
                                    fontSize = 15.sp,
                                    fontWeight = FontWeight.SemiBold,
                                )
                            }
                        }
                    }
                }
            }
        }

        val textPeerName = textPeer?.let { peer ->
            devices.firstOrNull { it.id == peer }?.name ?: peer.take(8)
        }
        SendTextDialog(
            targetName = textPeerName,
            backdrop = glassBackdrop,
            onSend = { draft -> textPeer?.let { fileVm.sendText(it, draft) } ?: false },
            onDismiss = { textPeer = null },
        )
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun DevicesAddButton(
    contentDescription: String,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
) {
    val c = RcThemeColors.current
    val context = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val plusScaleState = animateFloatAsState(
        targetValue = if (pressed) 0.90f else 1f,
        animationSpec = if (pressed) tween(70) else spring(0.66f, 460f),
        label = "plusScale",
    )
    val plusRim = Brush.linearGradient(
        0.0f to c.rimHi,
        0.36f to c.rimMid,
        0.66f to Color.Transparent,
        1.0f to c.rimLo,
    )
    val plusShadow = if (c.isDark) Color(0x66000000) else Color(0x2619233A)
    Box(
        modifier = Modifier
            .size(36.dp)
            .graphicsLayer {
                val s = plusScaleState.value
                scaleX = s
                scaleY = s
            }
            .shadow(
                elevation = if (c.isDark) 6.dp else 5.dp,
                shape = CircleShape,
                ambientColor = plusShadow,
                spotColor = plusShadow,
            )
            .clip(CircleShape)
            .background(c.navBtnBg)
            .border(width = 0.85.dp, brush = plusRim, shape = CircleShape)
            .combinedClickable(
                interactionSource = interaction,
                indication = null,
                onClick = {
                    playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
                    onClick()
                },
                onLongClick = {
                    playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
                    onLongClick()
                },
            ),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            imageVector = Icons.Rounded.Add,
            contentDescription = contentDescription,
            tint = c.label,
            modifier = Modifier.size(19.dp),
        )
    }
}

@Composable
private fun DeviceSectionHeader(
    title: String,
    count: Int,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 14.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = title,
            color = c.label2,
            fontSize = 12.5.sp,
            fontWeight = FontWeight.Medium,
            letterSpacing = 0.1.sp,
        )
        Text(
            text = s.countDevices(count),
            color = c.label3,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
private fun TransferProgressRows(
    transfers: Map<String, FileTransferProgress>,
    deviceNames: Map<String, String>,
) {
    val s = RcL10n.current
    val context = androidx.compose.ui.platform.LocalContext.current
    val c = RcThemeColors.current
    val tick by androidx.compose.runtime.produceState(android.os.SystemClock.elapsedRealtime()) {
        while (true) {
            kotlinx.coroutines.delay(500)
            value = android.os.SystemClock.elapsedRealtime()
        }
    }
    Box(Modifier.padding(bottom = 16.dp)) {
        LiquidGlassGroup(cornerRadius = 18.dp) {
            Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp)) {
                for (progress in transfers.values) {
                    val peer = deviceNames[progress.peer].orEmpty()
                    val label = when (progress.phase) {
                        FileTransferPhase.Preparing -> if (s.isEn) "Preparing files" else "准备文件"
                        FileTransferPhase.Queued -> if (s.isEn) "Waiting to transfer" else "等待传输"
                        FileTransferPhase.Saving -> if (s.isEn) "Saving files" else "正在保存文件"
                        FileTransferPhase.Transferring -> when {
                            progress.awaitingReceipt && !progress.receiving ->
                                if (s.isEn) "Waiting for confirmation" else "等待对方确认"
                            progress.receiving -> if (s.isEn) "Receiving files" else "正在接收文件"
                            else -> if (s.isEn) "Sending files" else "正在发送文件"
                        }
                    }
                    val percent = progress.activePercent
                    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                        Text(
                            if (peer.isEmpty()) label else "$label · $peer",
                            color = c.label, fontSize = 13.sp, fontWeight = FontWeight.Medium,
                        )
                        if (percent == null) LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                        else LinearProgressIndicator(
                            progress = { percent / 100f }, modifier = Modifier.fillMaxWidth(),
                        )
                        val detail = buildList {
                            if (percent != null) add("$percent%")
                            if (progress.phase == FileTransferPhase.Transferring) {
                                progress.bytesDone?.let { count ->
                                    val done = Formatter.formatShortFileSize(context, count)
                                    add(progress.bytesTotal?.let {
                                        done + " / " + Formatter.formatShortFileSize(context, it)
                                    } ?: done)
                                }
                                progress.currentSpeed(maxOf(tick, android.os.SystemClock.elapsedRealtime()))?.let {
                                    add(formatFileTransferSpeed(it, java.util.Locale.getDefault()))
                                }
                            }
                        }
                        if (detail.isNotEmpty()) Text(detail.joinToString(" · "), color = c.label2, fontSize = 12.sp)
                    }
                }
            }
        }
    }
}

internal fun takeFileSendPeer(pending: MutableState<String?>): String? =
    pending.value.also { pending.value = null }

private fun pullOffsetDpValue(pullFraction: Float): Float = if (pullFraction <= 1f) {
    pullFraction * 58f
} else {
    val extra = pullFraction - 1f
    58f + (extra / (1f + extra * 0.85f)) * 50f
}

private fun LazyListScope.deviceGroupItems(
    groupKey: String,
    title: String,
    devices: List<DeviceItem>,
    wideRows: List<List<DeviceItem>>,
    isWide: Boolean,
    isOfflineSection: Boolean,
    animationsActive: Boolean,
    renamingDeviceId: String?,
    renameDraft: TextFieldValue,
    onRenameDraftChange: (TextFieldValue) -> Unit,
    onStartRename: (DeviceItem) -> Unit,
    onCommitRename: (DeviceItem, String) -> Unit,
    onCancelRename: () -> Unit,
    onSelectDevice: (DeviceItem) -> Unit,
    onRememberDevice: (DeviceItem) -> Unit,
    onAgreeRemember: (DeviceItem) -> Unit,
    onRefuseRemember: (DeviceItem) -> Unit,
    onCancelRemember: (DeviceItem) -> Unit,
    onForgetDevice: (DeviceItem) -> Unit,
    onRetryDevice: (DeviceItem) -> Unit,
    onSendFiles: (DeviceItem) -> Unit,
    onSendText: (DeviceItem) -> Unit,
) {
    if (isWide) {
        item(key = "${groupKey}_header") {
            Box(Modifier.padding(bottom = 7.dp)) {
                DeviceSectionHeader(title = title, count = devices.size)
            }
        }
        itemsIndexed(
            items = wideRows,
            key = { _, pair -> "${groupKey}_row_${pair[0].id}" },
        ) { rowIndex, pair ->
            val bottomPad = if (rowIndex < wideRows.lastIndex) 11.dp else 22.dp
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(bottom = bottomPad),
                horizontalArrangement = Arrangement.spacedBy(11.dp),
            ) {
                pair.forEach { device ->
                    key(device.id) {
                        LiquidGlassGroup(
                            muted = isOfflineSection,
                            cornerRadius = 20.dp,
                            modifier = Modifier.weight(1f),
                        ) {
                            DeviceRow(
                                device = device,
                                isRenaming = renamingDeviceId == device.id,
                                renameDraft = renameDraft,
                                onRenameDraftChange = onRenameDraftChange,
                                animationsActive = animationsActive,
                                onStartRename = { onStartRename(device) },
                                onCommitRename = { onCommitRename(device, it) },
                                onCancelRename = onCancelRename,
                                onSelect = { onSelectDevice(device) },
                                onRemember = { onRememberDevice(device) },
                                onAgree = { onAgreeRemember(device) },
                                onRefuse = { onRefuseRemember(device) },
                                onCancelAsk = { onCancelRemember(device) },
                                onForget = { onForgetDevice(device) },
                                onRetry = { onRetryDevice(device) },
                                onSendFiles = { onSendFiles(device) },
                                onSendText = { onSendText(device) },
                            )
                        }
                    }
                }
                if (pair.size == 1) {
                    Spacer(modifier = Modifier.weight(1f))
                }
            }
        }
    } else {
        item(key = "${groupKey}_group") {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(bottom = 22.dp),
                verticalArrangement = Arrangement.spacedBy(7.dp),
            ) {
                DeviceSectionHeader(title = title, count = devices.size)
                // Narrow screen: iOS Inset Grouped frosted glass card (single shared gradient border)
                LiquidGlassGroup(muted = isOfflineSection, cornerRadius = 22.dp) {
                    devices.forEachIndexed { idx, device ->
                        key(device.id) {
                            DeviceRow(
                                device = device,
                                isRenaming = renamingDeviceId == device.id,
                                renameDraft = renameDraft,
                                onRenameDraftChange = onRenameDraftChange,
                                animationsActive = animationsActive,
                                onStartRename = { onStartRename(device) },
                                onCommitRename = { onCommitRename(device, it) },
                                onCancelRename = onCancelRename,
                                onSelect = { onSelectDevice(device) },
                                onRemember = { onRememberDevice(device) },
                                onAgree = { onAgreeRemember(device) },
                                onRefuse = { onRefuseRemember(device) },
                                onCancelAsk = { onCancelRemember(device) },
                                onForget = { onForgetDevice(device) },
                                onRetry = { onRetryDevice(device) },
                                onSendFiles = { onSendFiles(device) },
                                onSendText = { onSendText(device) },
                            )
                        }
                        if (idx < devices.lastIndex) {
                            HairlineDivider(modifier = Modifier.padding(start = 68.dp))
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun DeviceRow(
    device: DeviceItem,
    isRenaming: Boolean,
    renameDraft: TextFieldValue,
    onRenameDraftChange: (TextFieldValue) -> Unit,
    animationsActive: Boolean,
    onStartRename: () -> Unit,
    onCommitRename: (String) -> Unit,
    onCancelRename: () -> Unit,
    onSelect: () -> Unit,
    onRemember: () -> Unit,
    onAgree: () -> Unit,
    onRefuse: () -> Unit,
    onCancelAsk: () -> Unit,
    onForget: () -> Unit,
    onRetry: () -> Unit,
    onSendFiles: () -> Unit,
    onSendText: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val askIn = device.ask == "in"
    val askOut = device.ask == "out"
    val isOffline = device.status == "offline" && !askIn
    val isUnreachOrRefused = !askIn && (device.status == "unreachable" || device.status == "refused")
    val canTapRow = !isRenaming && (device.isOnline || device.status == "checking" || isUnreachOrRefused || askIn)
    var menuExpanded by remember { mutableStateOf(false) }

    val askPulseState: State<Float>? = if (askIn && animationsActive) {
        val inf = rememberInfiniteTransition(label = "askPulse")
        inf.animateFloat(
            initialValue = 0.72f,
            targetValue = 1.22f,
            animationSpec = infiniteRepeatable(
                animation = tween(1450, easing = FastOutSlowInEasing),
                repeatMode = RepeatMode.Reverse,
            ),
            label = "askAlpha",
        )
    } else {
        null
    }

    val rowBgModifier = if (askIn) {
        Modifier.drawWithCache {
            val peakBrush = Brush.linearGradient(
                listOf(
                    c.askGradA.copy(alpha = (c.askGradA.alpha * 1.22f).coerceIn(0f, 0.42f)),
                    c.askGradB.copy(alpha = (c.askGradB.alpha * 1.22f).coerceIn(0f, 0.24f)),
                    c.askGradC,
                ),
            )
            onDrawBehind {
                val p = askPulseState?.value ?: 1f
                drawRect(brush = peakBrush, alpha = (p / 1.22f).coerceIn(0f, 1f))
            }
        }
    } else {
        Modifier
    }

    Box(
        modifier = Modifier
            .fillMaxWidth()
            .height(IntrinsicSize.Min)
            .then(rowBgModifier)
            .alpha(if (isOffline) 0.66f else 1f)
            .liquidPress(
                enabled = canTapRow,
                pressedScale = 0.988f,
                onClick = {
                    when {
                        askIn -> onAgree()
                        device.isOnline || device.status == "checking" -> onSelect()
                        isUnreachOrRefused -> onRetry()
                    }
                },
            ),
    ) {
        if (askIn) {
            Box(
                modifier = Modifier
                    .align(Alignment.CenterStart)
                    .padding(vertical = 10.dp)
                    .width(3.dp)
                    .fillMaxHeight()
                    .clip(RoundedCornerShape(topEnd = 3.dp, bottomEnd = 3.dp))
                    .drawBehind {
                        val p = askPulseState?.value ?: 1f
                        drawRect(color = c.warn.copy(alpha = (0.70f * p).coerceIn(0.45f, 1f)))
                    },
            )
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 64.dp)
                .padding(start = 15.dp, end = 12.dp, top = 10.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(13.dp),
        ) {
        DeviceFormIcon(
            form = device.form,
            offline = isOffline,
            asking = askIn,
            remembered = device.remembered,
        )

        Column(modifier = Modifier.weight(1f)) {
            if (isRenaming) {
                InlineRenameField(
                    value = renameDraft,
                    onValueChange = onRenameDraftChange,
                    onCommit = onCommitRename,
                    onCancel = onCancelRename,
                )
            } else {
                Text(
                    text = device.name,
                    color = c.label,
                    fontSize = 15.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    letterSpacing = (-0.15).sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            Spacer(Modifier.height(2.dp))

            // Subtitle strictly following android-v2.html: no "需电脑确认", no "· 已记住"
            val dotColor: Color? = when {
                askIn || askOut -> c.warn
                device.status == "checking" -> c.warn
                device.isOnline && device.path == "public" -> c.warn
                device.isOnline -> c.green
                isUnreachOrRefused -> c.red
                else -> null
            }
            val dotBreathing = askIn || askOut || device.status == "checking" || (device.isOnline && device.path == "public")
            val subText = when {
                askIn -> s.statusAsking
                askOut -> s.statusSentRemember
                device.status == "checking" -> s.statusChecking
                device.status == "unreachable" -> s.statusUnreachable
                device.status == "refused" -> if (device.error.isEmpty()) s.statusRefused else s.localizeNativeMessage(device.error)
                isOffline -> s.statusOffline
                device.isOnline && device.path == "public" -> s.statusTryingDirect
                device.isOnline -> buildString {
                    val kind = when (device.path) {
                        "direct" -> s.statusDirect
                        "relay" -> s.statusRelay
                        else -> if (s.isEn) "Online" else "在线"
                    }
                    append(kind)
                    if (device.rttMs > 0) {
                        append(" · ${device.rttMs} ms")
                    }
                }
                else -> s.statusOffline
            }
            val subColor = when {
                askIn -> c.warnText
                isUnreachOrRefused -> c.redText
                else -> c.label2
            }

            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (dotColor != null) {
                    StatusDot(color = dotColor, breathing = dotBreathing && animationsActive, size = 7.dp)
                }
                Text(
                    text = subText,
                    color = subColor,
                    fontSize = 12.5.sp,
                    style = TextStyle(fontFeatureSettings = "tnum"),
                    maxLines = if (device.status == "refused" && device.error.isNotEmpty()) 2 else 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        // Right controls
        when {
            askIn -> {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    RowPillButton(
                        label = s.btnRefuse,
                        fg = c.label,
                        bg = c.bgField,
                        onClick = onRefuse,
                    )
                    RowPillButton(
                        label = s.btnAgree,
                        fg = c.onPrimary,
                        bgBrush = Brush.verticalGradient(listOf(c.primaryTop, c.primaryBottom)),
                        onClick = onAgree,
                    )
                }
            }
            askOut -> {
                RowPillButton(
                    label = s.cancel,
                    fg = c.label,
                    bg = c.bgField,
                    onClick = onCancelAsk,
                )
            }
            isUnreachOrRefused -> {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    RowPillButton(
                        label = s.retry,
                        icon = Icons.Rounded.Refresh,
                        fg = c.label,
                        bg = c.bgField,
                        onClick = onRetry,
                    )
                    DeviceMenuAnchor(
                        device = device,
                        expanded = menuExpanded,
                        onExpandedChange = { menuExpanded = it },
                        onRename = onStartRename,
                        onRemember = onRemember,
                        onCancelAsk = onCancelAsk,
                        onRetry = onRetry,
                        onForget = onForget,
                        onSendFiles = onSendFiles,
                        onSendText = onSendText,
                    )
                }
            }
            else -> {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    if (!device.remembered && device.isOnline) {
                        RowPillButton(
                            label = s.btnRemember,
                            fg = c.label,
                            bg = c.bgField,
                            onClick = onRemember,
                        )
                    }
                    DeviceMenuAnchor(
                        device = device,
                        expanded = menuExpanded,
                        onExpandedChange = { menuExpanded = it },
                        onRename = onStartRename,
                        onRemember = onRemember,
                        onCancelAsk = onCancelAsk,
                        onRetry = onRetry,
                        onForget = onForget,
                        onSendFiles = onSendFiles,
                        onSendText = onSendText,
                    )
                }
            }
        }
        }
    }
}

@Composable
private fun InlineRenameField(
    value: TextFieldValue,
    onValueChange: (TextFieldValue) -> Unit,
    onCommit: (String) -> Unit,
    onCancel: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val focusManager = LocalFocusManager.current
    val windowInfo = LocalWindowInfo.current
    val keyboard = LocalSoftwareKeyboardController.current
    val requester = remember { FocusRequester() }
    var hadFocus by remember { mutableStateOf(false) }
    var committed by remember { mutableStateOf(false) }
    var focusRequested by remember { mutableStateOf(false) }

    LaunchedEffect(windowInfo.isWindowFocused) {
        if (!focusRequested && windowInfo.isWindowFocused) {
            focusRequested = true
            withFrameNanos { }
            runCatching { requester.requestFocus() }
            keyboard?.show()
        }
    }

    fun finishCommit() {
        if (committed) return
        committed = true
        onCommit(value.text)
    }

    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        val shape = RoundedCornerShape(8.dp)
        Box(
            modifier = Modifier
                .weight(1f)
                .height(28.dp)
                .clip(shape)
                .background(c.bgField)
                .border(1.2.dp, c.label3, shape)
                .padding(horizontal = 7.dp),
            contentAlignment = Alignment.CenterStart,
        ) {
            BasicTextField(
                value = value,
                onValueChange = { next ->
                    val cleaned = next.text.replace("\n", "").take(64)
                    onValueChange(next.copy(text = cleaned))
                },
                singleLine = true,
                textStyle = TextStyle(
                    color = c.label,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                ),
                cursorBrush = SolidColor(c.accent),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(
                    onDone = {
                        finishCommit()
                        focusManager.clearFocus()
                    },
                ),
                modifier = Modifier
                    .fillMaxWidth()
                    .focusRequester(requester)
                    .onFocusChanged { st ->
                        if (hadFocus && !st.isFocused) {
                            finishCommit()
                        }
                        if (st.isFocused) hadFocus = true
                    },
            )
        }
        Box(
            modifier = Modifier
                .size(26.dp)
                .clip(CircleShape)
                .background(c.bgField)
                .liquidPress(pressedScale = 0.88f) {
                    committed = true
                    focusManager.clearFocus()
                    onCancel()
                },
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                imageVector = Icons.Rounded.Close,
                contentDescription = if (s.isEn) "Cancel rename" else "取消重命名",
                tint = c.label2,
                modifier = Modifier.size(14.dp),
            )
        }
    }
}

@Composable
private fun DeviceMenuAnchor(
    device: DeviceItem,
    expanded: Boolean,
    onExpandedChange: (Boolean) -> Unit,
    onRename: () -> Unit,
    onRemember: () -> Unit,
    onCancelAsk: () -> Unit,
    onRetry: () -> Unit,
    onForget: () -> Unit,
    onSendFiles: () -> Unit,
    onSendText: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val canRecheck = device.status == "offline" || device.status == "unreachable" || device.status == "refused"
    val canRemove = device.remembered || canRecheck
    val canRemember = !device.remembered && device.isOnline && device.ask == "none"
    Box {
        Box(
            modifier = Modifier
                .size(32.dp)
                .clip(CircleShape)
                .liquidPress(pressedScale = 0.88f) { onExpandedChange(true) },
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                imageVector = Icons.Rounded.MoreHoriz,
                contentDescription = if (s.isEn) "Device actions" else "设备操作",
                tint = c.label2,
                modifier = Modifier.size(18.dp),
            )
        }

        DropdownMenu(
            expanded = expanded,
            onDismissRequest = { onExpandedChange(false) },
            offset = DpOffset(x = 0.dp, y = 4.dp),
            containerColor = Color.Transparent,
            shadowElevation = 0.dp,
            tonalElevation = 0.dp,
        ) {
            val popShape = RoundedCornerShape(18.dp)
            val popFill = if (c.isDark) {
                Brush.verticalGradient(listOf(Color(0xF5252730), Color(0xF01B1C23)))
            } else {
                Brush.verticalGradient(listOf(Color(0xFCFFFFFF), Color(0xF7F7F8FC)))
            }
            val popRim = Brush.linearGradient(
                0.0f to c.rimHi,
                0.35f to c.rimMid,
                0.65f to Color.Transparent,
                1.0f to c.rimLo,
            )
            Box(
                modifier = Modifier
                    .widthIn(min = 216.dp, max = 252.dp)
                    .shadow(
                        elevation = 16.dp,
                        shape = popShape,
                        ambientColor = if (c.isDark) Color(0x99000000) else Color(0x2E19243E),
                        spotColor = if (c.isDark) Color(0x99000000) else Color(0x2E19243E),
                    )
                    .clip(popShape)
                    .background(popFill)
                    .border(width = 0.9.dp, brush = popRim, shape = popShape),
            ) {
                Column(modifier = Modifier.padding(6.dp)) {
                    if (device.form != "phone" && device.form != "tablet") {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            SendTile(s.fileSend, Icons.Rounded.AttachFile) {
                                onExpandedChange(false)
                                onSendFiles()
                            }
                            SendTile(s.textTile, Icons.Rounded.TextFields) {
                                onExpandedChange(false)
                                onSendText()
                            }
                        }
                        HairlineDivider(modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp))
                    }
                    PopoverMenuItem(
                        label = s.menuRename,
                        icon = Icons.Rounded.Edit,
                        onClick = {
                            onExpandedChange(false)
                            onRename()
                        },
                    )
                    if (canRemember) {
                        PopoverMenuItem(
                            label = if (s.isEn) "Remember Computer" else "记住这台电脑",
                            icon = Icons.Rounded.Check,
                            onClick = {
                                onExpandedChange(false)
                                onRemember()
                            },
                        )
                    }
                    if (device.ask == "out") {
                        PopoverMenuItem(
                            label = if (s.isEn) "Cancel Request" else "取消记住请求",
                            icon = Icons.Rounded.Close,
                            onClick = {
                                onExpandedChange(false)
                                onCancelAsk()
                            },
                        )
                    }
                    if (canRecheck) {
                        PopoverMenuItem(
                            label = s.menuRecheck,
                            icon = Icons.Rounded.Refresh,
                            onClick = {
                                onExpandedChange(false)
                                onRetry()
                            },
                        )
                    }
                    if (canRemove) {
                        HairlineDivider(modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp))
                        PopoverMenuItem(
                            label = if (device.remembered) s.menuForget else s.menuRemove,
                            icon = Icons.Rounded.DeleteOutline,
                            destructive = true,
                            onClick = {
                                onExpandedChange(false)
                                onForget()
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun androidx.compose.foundation.layout.RowScope.SendTile(label: String, icon: ImageVector, onClick: () -> Unit) {
    val c = RcThemeColors.current
    Column(
        Modifier
            .weight(1f)
            .clip(RoundedCornerShape(12.dp))
            .background(c.bgField)
            .liquidPress(pressedScale = 0.97f, onClick = onClick)
            .padding(vertical = 9.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Icon(icon, contentDescription = null, tint = c.label, modifier = Modifier.size(21.dp))
        Text(label, color = c.label, fontSize = 13.sp, fontWeight = FontWeight.Medium)
    }
}

@Composable
private fun PopoverMenuItem(
    label: String,
    icon: ImageVector,
    destructive: Boolean = false,
    onClick: () -> Unit,
) {
    val c = RcThemeColors.current
    val fg = if (destructive) c.redText else c.label
    val iconTint = if (destructive) c.redText else c.label2
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .height(42.dp)
            .clip(RoundedCornerShape(12.dp))
            .liquidPress(pressedScale = 0.97f, onClick = onClick)
            .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(11.dp),
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = iconTint,
            modifier = Modifier.size(18.dp),
        )
        Text(
            text = label,
            color = fg,
            fontSize = 14.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun RowPillButton(
    label: String,
    fg: Color,
    bg: Color = Color.Transparent,
    bgBrush: Brush? = null,
    icon: ImageVector? = null,
    onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(999.dp)
    Row(
        modifier = Modifier
            .height(26.dp)
            .clip(shape)
            .then(
                if (bgBrush != null) Modifier.background(bgBrush) else Modifier.background(bg),
            )
            .liquidPress(pressedScale = 0.92f, onClick = onClick)
            .padding(horizontal = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        if (icon != null) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = fg,
                modifier = Modifier.size(13.5.dp),
            )
        }
        Text(
            text = label,
            color = fg,
            fontSize = 12.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
        )
    }
}
