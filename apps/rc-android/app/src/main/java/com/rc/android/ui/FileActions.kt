package com.rc.android.ui

import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.res.Configuration
import android.net.Uri
import android.provider.Settings
import android.text.format.Formatter
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.InsertDriveFile
import androidx.compose.material.icons.automirrored.rounded.KeyboardArrowRight
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Download
import androidx.compose.material.icons.rounded.Link
import androidx.compose.material.icons.rounded.TextFields
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import kotlinx.coroutines.flow.StateFlow
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.viewmodel.compose.viewModel
import com.rc.android.model.DeviceItem
import com.rc.android.state.RcViewModel
import com.rc.android.state.ReceivedText
import com.rc.android.state.fileMime
import com.rc.android.state.validTransferText
import kotlinx.coroutines.delay

@Composable
internal fun BoxScope.SendTextDialog(
    targetName: String?,
    backdrop: GlassBackdrop? = null,
    onSend: (String) -> Boolean,
    onDismiss: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val open = targetName != null
    var displayName by remember { mutableStateOf("") }
    if (targetName != null) {
        displayName = targetName
    }
    var draft by remember { mutableStateOf("") }
    var fieldFocused by remember { mutableStateOf(false) }
    val valid = remember(draft) { validTransferText(draft) }
    val invalid = draft.isNotBlank() && !valid
    val focus = remember { FocusRequester() }
    val windowInfo = LocalWindowInfo.current
    val keyboard = LocalSoftwareKeyboardController.current
    var focusRequestedForTarget by remember(targetName) { mutableStateOf(false) }

    LaunchedEffect(targetName) {
        if (targetName != null) {
            draft = ""
            fieldFocused = false
        }
    }

    LaunchedEffect(targetName, windowInfo.isWindowFocused) {
        if (targetName != null && !focusRequestedForTarget && windowInfo.isWindowFocused) {
            focusRequestedForTarget = true
            withFrameNanos { }
            runCatching { focus.requestFocus() }
            keyboard?.show()
        }
    }

    val closeSheet = {
        keyboard?.hide()
        onDismiss()
    }

    AnimatedVisibility(
        visible = open,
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
                    onClick = closeSheet,
                ),
        )
    }

    AnimatedVisibility(
        visible = open,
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
        LiquidGlassSheetContent(
            title = s.textSendTo(displayName),
            onDismiss = closeSheet,
            backdrop = backdrop,
        ) {
            val fieldShape = RoundedCornerShape(14.dp)
            val borderWidth = if (invalid || fieldFocused) 1.5.dp else 0.8.dp
            val borderColor = when {
                invalid -> c.red
                fieldFocused -> c.accent
                else -> c.separator
            }
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(fieldShape)
                    .background(c.bgField)
                    .border(borderWidth, borderColor, fieldShape)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) {
                        runCatching { focus.requestFocus() }
                        keyboard?.show()
                    }
                    .padding(horizontal = 14.dp, vertical = 12.dp),
            ) {
                if (draft.isEmpty()) {
                    Text(
                        text = s.textInputPlaceholder,
                        color = c.label3,
                        fontSize = 15.sp,
                        lineHeight = 21.sp,
                    )
                }
                BasicTextField(
                    value = draft,
                    onValueChange = { draft = it },
                    minLines = 3,
                    maxLines = 6,
                    textStyle = TextStyle(
                        color = c.label,
                        fontSize = 15.sp,
                        lineHeight = 21.sp,
                    ),
                    cursorBrush = SolidColor(c.accent),
                    modifier = Modifier
                        .fillMaxWidth()
                        .focusRequester(focus)
                        .onFocusChanged { fieldFocused = it.isFocused },
                )
            }

            if (invalid) {
                Text(
                    text = s.textInvalid,
                    color = c.redText,
                    fontSize = 12.5.sp,
                    modifier = Modifier.padding(horizontal = 4.dp),
                )
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                LiquidSheetButton(
                    text = s.cancel,
                    onClick = closeSheet,
                    primary = false,
                    modifier = Modifier.weight(1f),
                )
                LiquidSheetButton(
                    text = s.textSend,
                    onClick = {
                        if (onSend(draft)) {
                            keyboard?.hide()
                            onDismiss()
                        }
                    },
                    primary = true,
                    enabled = valid,
                    modifier = Modifier.weight(1f),
                )
            }
        }
    }
}

@Composable
internal fun BoxScope.TextPreviewSheet(
    item: ReceivedText?,
    devices: StateFlow<List<DeviceItem>>,
    darkOverlay: Boolean = false,
    onCopy: (ReceivedText) -> Unit,
    onOpenLink: (ReceivedText) -> Unit,
    onDismiss: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val palette = if (darkOverlay) DarkRcPalette else c
    val open = item != null
    var lastItem by remember { mutableStateOf<ReceivedText?>(null) }
    if (item != null) {
        lastItem = item
    }

    BackHandler(enabled = open, onBack = onDismiss)

    AnimatedVisibility(
        visible = open,
        enter = fadeIn(tween(180)),
        exit = fadeOut(tween(150)),
        modifier = Modifier.fillMaxSize(),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(if (darkOverlay) Color(0x8F000000) else c.sheetBackdrop)
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = onDismiss,
                ),
        )
    }

    AnimatedVisibility(
        visible = open,
        enter = fadeIn(tween(180)) + scaleIn(
            initialScale = 0.94f,
            animationSpec = spring(
                dampingRatio = Spring.DampingRatioNoBouncy,
                stiffness = Spring.StiffnessMediumLow,
            ),
        ),
        exit = fadeOut(tween(140)) + scaleOut(targetScale = 0.96f, animationSpec = tween(140)),
        modifier = Modifier
            .align(Alignment.Center)
            .statusBarsPadding()
            .navigationBarsPadding()
            .padding(horizontal = 18.dp, vertical = 16.dp),
    ) {
        val current = lastItem ?: return@AnimatedVisibility
        val name = devices.collectAsState().value.firstOrNull { it.id == current.peer }?.name ?: current.peer.take(8)
        CompositionLocalProvider(LocalRcColors provides palette) {
            GlassModalSurface(
                cornerRadius = 24.dp,
                darkOverlay = darkOverlay,
                elevation = 24.dp,
                modifier = Modifier
                    .widthIn(max = 460.dp)
                    .fillMaxWidth()
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) {},
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 18.dp, vertical = 18.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        LiquidIconTile(
                            icon = if (current.isLink) Icons.Rounded.Link else Icons.Rounded.TextFields,
                            tint = palette.label,
                            size = 38.dp,
                            cornerRadius = 11.dp,
                        )
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = s.textFrom(name),
                                color = palette.label,
                                fontSize = 16.5.sp,
                                fontWeight = FontWeight.Bold,
                                letterSpacing = (-0.2).sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = s.textPreviewTitle,
                                color = palette.label2,
                                fontSize = 12.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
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

                    val wellShape = RoundedCornerShape(14.dp)
                    val wellBg = if (darkOverlay) Color(0x22FFFFFF) else palette.bgField
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 64.dp, max = 220.dp)
                            .clip(wellShape)
                            .background(wellBg)
                            .border(0.6.dp, palette.separator, wellShape)
                            .verticalScroll(rememberScrollState())
                            .padding(14.dp),
                    ) {
                        SelectionContainer {
                            Text(
                                text = current.text,
                                color = palette.label,
                                fontSize = 14.5.sp,
                                lineHeight = 21.sp,
                            )
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        if (current.isLink) {
                            LiquidSheetButton(
                                text = s.copyBtn,
                                onClick = { onCopy(current) },
                                primary = false,
                                darkOverlay = darkOverlay,
                                modifier = Modifier.weight(1f),
                            )
                            LiquidSheetButton(
                                text = s.textOpenLink,
                                onClick = { onOpenLink(current) },
                                primary = true,
                                darkOverlay = darkOverlay,
                                modifier = Modifier.weight(1f),
                            )
                        } else {
                            LiquidSheetButton(
                                text = s.close,
                                onClick = onDismiss,
                                primary = false,
                                darkOverlay = darkOverlay,
                                modifier = Modifier.weight(1f),
                            )
                            LiquidSheetButton(
                                text = s.copyBtn,
                                onClick = { onCopy(current) },
                                primary = true,
                                darkOverlay = darkOverlay,
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun BoxScope.FileReceiveConsent(
    vm: RcViewModel,
    darkOverlay: Boolean = false,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val ctx = LocalContext.current
    val palette = if (darkOverlay) DarkRcPalette else c
    val pending by vm.pendingFiles.collectAsState()
    val busy by vm.receivingFiles.collectAsState()
    val activeEntry = pending.entries.firstOrNull { it.value.confirm && it.key !in busy }
    val activeDevice = activeEntry?.let { (peer, _) ->
        vm.devices.collectAsState().value.firstOrNull { it.id == peer && it.isOnline }
    }
    val open = activeEntry != null && activeDevice != null

    val declineActive: () -> Unit = {
        activeEntry?.let { (peer, offer) -> vm.declineFiles(peer, offer) }
    }

    BackHandler(enabled = open) {
        declineActive()
    }

    LaunchedEffect(activeEntry?.key, activeEntry?.value?.batch, open) {
        if (open) {
            delay(30_000)
            declineActive()
        }
    }

    AnimatedVisibility(
        visible = open,
        enter = fadeIn(tween(180)),
        exit = fadeOut(tween(150)),
        modifier = Modifier.fillMaxSize(),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(if (darkOverlay) Color(0x8F000000) else c.sheetBackdrop)
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = declineActive,
                ),
        )
    }

    AnimatedVisibility(
        visible = open,
        enter = fadeIn(tween(180)) + scaleIn(
            initialScale = 0.94f,
            animationSpec = spring(
                dampingRatio = Spring.DampingRatioNoBouncy,
                stiffness = Spring.StiffnessMediumLow,
            ),
        ),
        exit = fadeOut(tween(140)) + scaleOut(targetScale = 0.96f, animationSpec = tween(140)),
        modifier = Modifier
            .align(Alignment.Center)
            .statusBarsPadding()
            .navigationBarsPadding()
            .padding(horizontal = 18.dp, vertical = 16.dp),
    ) {
        val entry = activeEntry ?: return@AnimatedVisibility
        val device = activeDevice ?: return@AnimatedVisibility
        val (peer, offer) = entry
        val progress = remember(peer, offer.batch) { Animatable(1f) }
        LaunchedEffect(peer, offer.batch) {
            progress.snapTo(1f)
            progress.animateTo(
                targetValue = 0f,
                animationSpec = tween(durationMillis = 30_000, easing = LinearEasing),
            )
        }

        CompositionLocalProvider(LocalRcColors provides palette) {
            GlassModalSurface(
                cornerRadius = 24.dp,
                darkOverlay = darkOverlay,
                elevation = 24.dp,
                modifier = Modifier
                    .widthIn(max = 440.dp)
                    .fillMaxWidth()
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) {},
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 18.dp, vertical = 18.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        if (offer.textCount > 0 && offer.count == offer.textCount) {
                            LiquidIconTile(
                                icon = Icons.Rounded.TextFields,
                                tint = palette.label,
                                size = 40.dp,
                                cornerRadius = 11.dp,
                            )
                        } else {
                            DeviceFormIcon(
                                form = device.form,
                                offline = false,
                                asking = false,
                                remembered = device.remembered,
                            )
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = if (offer.textCount > 0) s.textFrom(device.name) else s.fileReceiveTitle,
                                color = palette.label,
                                fontSize = 17.sp,
                                fontWeight = FontWeight.Bold,
                                letterSpacing = (-0.2).sp,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            if (offer.count > offer.textCount) {
                                Text(
                                    text = s.filePendingSummary(
                                        device.name,
                                        offer.count,
                                        Formatter.formatFileSize(ctx, offer.bytes),
                                    ),
                                    color = palette.label2,
                                    fontSize = 13.sp,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.padding(top = 2.dp),
                                )
                            }
                        }
                    }

                    offer.textPreview?.takeIf { it.isNotBlank() }?.let { previewText ->
                        val wellShape = RoundedCornerShape(14.dp)
                        val wellBg = if (darkOverlay) Color(0x22FFFFFF) else palette.bgField
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(wellShape)
                                .background(wellBg)
                                .border(0.6.dp, palette.separator, wellShape)
                                .padding(horizontal = 14.dp, vertical = 11.dp),
                        ) {
                            Text(
                                text = previewText,
                                color = palette.label,
                                fontSize = 14.sp,
                                lineHeight = 20.sp,
                                maxLines = 4,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }

                    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                        Canvas(Modifier.fillMaxWidth().height(3.dp).clip(CircleShape).background(palette.separator)) {
                            val width = size.width * progress.value
                            val left = if (layoutDirection == LayoutDirection.Rtl) size.width - width else 0f
                            val radius = minOf(width, size.height) / 2f
                            drawRoundRect(
                                color = palette.accent.copy(alpha = 0.72f),
                                topLeft = Offset(left, 0f),
                                size = Size(width, size.height),
                                cornerRadius = CornerRadius(radius),
                            )
                        }
                        Text(
                            text = s.fileConfirmCountdown,
                            color = palette.label3,
                            fontSize = 11.5.sp,
                        )
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        LiquidSheetButton(
                            text = s.cancel,
                            onClick = { vm.declineFiles(peer, offer) },
                            primary = false,
                            darkOverlay = darkOverlay,
                            modifier = Modifier.weight(1f),
                        )
                        LiquidSheetButton(
                            text = s.fileReceive,
                            onClick = { vm.receiveFiles(peer, offer) },
                            primary = true,
                            darkOverlay = darkOverlay,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }
        }
    }
}

@Composable
internal fun BoxScope.FileShareTarget(
    vm: RcViewModel,
    darkOverlay: Boolean = false,
    backdrop: GlassBackdrop? = null,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val ctx = LocalContext.current
    val palette = if (darkOverlay) DarkRcPalette else c
    val shared = vm.sharedItems.collectAsState().value
    var scanning by remember(shared) { mutableStateOf(true) }
    val open = shared != null
    val dismiss = { vm.sharedItems.value = null }

    BackHandler(enabled = open, onBack = dismiss)

    val isLandscape = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
    val centeredModal = isLandscape || darkOverlay

    AnimatedVisibility(
        visible = open,
        enter = fadeIn(tween(180)),
        exit = fadeOut(tween(150)),
        modifier = Modifier.fillMaxSize(),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(if (darkOverlay) Color(0x8F000000) else c.sheetBackdrop)
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = dismiss,
                ),
        )
    }

    val shareBody: @Composable () -> Unit = {
        val current = shared
        if (current != null) {
            val ui by vm.ui.collectAsState()
            val devices by vm.devices.collectAsState()
            val computers = remember(devices) {
                devices.filter { it.isOnline && it.form !in listOf("phone", "tablet") }
            }
            val ready = ui.localDeviceId.isNotEmpty()
            // Startup and foreground already request a scan. Empty scans don't emit a devices callback.
            LaunchedEffect(current, ready, scanning) {
                if (ready && scanning) {
                    delay(1500)
                    scanning = false
                }
            }
            CompositionLocalProvider(LocalRcColors provides palette) {
                Column(
                    modifier = Modifier.fillMaxWidth(),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    current.text?.takeIf { it.isNotBlank() }?.let { sharedText ->
                        val wellShape = RoundedCornerShape(14.dp)
                        val wellBg = if (darkOverlay) Color(0x22FFFFFF) else palette.bgField
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(wellShape)
                                .background(wellBg)
                                .border(0.6.dp, palette.separator, wellShape)
                                .padding(horizontal = 14.dp, vertical = 10.dp),
                        ) {
                            Text(
                                text = sharedText,
                                color = palette.label,
                                fontSize = 13.5.sp,
                                lineHeight = 19.sp,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }

                    if (computers.isNotEmpty()) {
                        Text(
                            text = s.fileChooseDeviceHint,
                            color = palette.label2,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.padding(horizontal = 4.dp),
                        )
                    }

                    LiquidGlassGroup(cornerRadius = 18.dp) {
                        if (computers.isEmpty()) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 16.dp, vertical = 20.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                when {
                                    ui.initError != null -> Text(
                                        text = s.initFailedPrefix + ui.initError,
                                        color = palette.redText,
                                        fontSize = 13.sp,
                                    )
                                    scanning -> Row(
                                        horizontalArrangement = Arrangement.Center,
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        StatusDot(color = palette.label2, breathing = true, size = 7.dp)
                                        Spacer(Modifier.width(10.dp))
                                        Text(
                                            text = s.scanningLanEmpty,
                                            color = palette.label2,
                                            fontSize = 13.5.sp,
                                        )
                                    }
                                    else -> Text(
                                        text = s.fileOffline,
                                        color = palette.label2,
                                        fontSize = 13.5.sp,
                                    )
                                }
                            }
                        } else {
                            Column(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .heightIn(max = if (isLandscape) 180.dp else 280.dp)
                                    .verticalScroll(rememberScrollState()),
                            ) {
                                computers.forEachIndexed { idx, device ->
                                    Row(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .liquidPress(pressedScale = 0.985f) {
                                                if (current.text != null) {
                                                    vm.sendText(device.id, current.text)
                                                } else {
                                                    vm.sendFiles(device.id, current.files)
                                                }
                                                dismiss()
                                            }
                                            .padding(horizontal = 14.dp, vertical = 11.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                                    ) {
                                        DeviceFormIcon(
                                            form = device.form,
                                            offline = false,
                                            asking = false,
                                            remembered = device.remembered,
                                        )
                                        Column(modifier = Modifier.weight(1f)) {
                                            Text(
                                                text = device.name,
                                                color = palette.label,
                                                fontSize = 15.sp,
                                                fontWeight = FontWeight.SemiBold,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                            Text(
                                                text = device.shortId,
                                                color = palette.label2,
                                                fontSize = 12.sp,
                                                fontFamily = FontFamily.Monospace,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                        Icon(
                                            imageVector = Icons.AutoMirrored.Rounded.KeyboardArrowRight,
                                            contentDescription = null,
                                            tint = palette.label3,
                                            modifier = Modifier.size(18.dp),
                                        )
                                    }
                                    if (idx < computers.lastIndex) {
                                        HairlineDivider(modifier = Modifier.padding(start = 66.dp))
                                    }
                                }
                            }
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        LiquidSheetButton(
                            text = s.cancel,
                            onClick = dismiss,
                            primary = false,
                            darkOverlay = darkOverlay,
                            modifier = Modifier.weight(1f),
                        )
                        LiquidSheetButton(
                            text = s.fileRefresh,
                            onClick = {
                                scanning = true
                                vm.triggerScan(ctx)
                            },
                            primary = true,
                            enabled = ready && !scanning,
                            busy = ready && scanning && computers.isEmpty(),
                            darkOverlay = darkOverlay,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }
        }
    }

    if (centeredModal) {
        AnimatedVisibility(
            visible = open,
            enter = fadeIn(tween(180)) + scaleIn(
                initialScale = 0.94f,
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            ),
            exit = fadeOut(tween(140)) + scaleOut(targetScale = 0.96f, animationSpec = tween(140)),
            modifier = Modifier
                .align(Alignment.Center)
                .statusBarsPadding()
                .navigationBarsPadding()
                .padding(horizontal = 18.dp, vertical = 14.dp),
        ) {
            val current = shared ?: return@AnimatedVisibility
            val title = if (current.text != null) s.textChooseTarget else s.fileSendTo(current.files.size)
            GlassModalSurface(
                cornerRadius = 24.dp,
                darkOverlay = darkOverlay,
                elevation = 24.dp,
                modifier = Modifier
                    .widthIn(max = 460.dp)
                    .fillMaxWidth()
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) {},
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 18.dp, vertical = 18.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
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
                                .liquidPress(pressedScale = 0.9f, onClick = dismiss),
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
                    shareBody()
                }
            }
        }
    } else {
        AnimatedVisibility(
            visible = open,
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
            val current = shared ?: return@AnimatedVisibility
            val title = if (current.text != null) s.textChooseTarget else s.fileSendTo(current.files.size)
            LiquidGlassSheetContent(
                title = title,
                onDismiss = dismiss,
                darkOverlay = false,
                backdrop = backdrop,
            ) {
                shareBody()
            }
        }
    }
}

@Composable
internal fun FilePendingRows(devices: List<DeviceItem>) {
    val vm = viewModel<RcViewModel>()
    val pending by vm.pendingFiles.collectAsState()
    val busy by vm.receivingFiles.collectAsState()
    val recent by vm.lastReceivedFile.collectAsState()
    val texts by RcViewModel.receivedTexts.collectAsState()
    val ctx = LocalContext.current
    val c = RcThemeColors.current
    val s = RcL10n.current

    val visiblePending = pending.entries.mapNotNull { (peer, offer) ->
        if (offer.confirm || (offer.count == offer.textCount && peer in busy)) return@mapNotNull null
        val device = devices.firstOrNull { it.id == peer && it.isOnline } ?: return@mapNotNull null
        Triple(peer, offer, device)
    }

    val totalCount = texts.size + visiblePending.size + (if (recent != null) 1 else 0)
    if (totalCount == 0) return

    var rendered = 0
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        Text(
            text = s.fileIncomingSection,
            color = c.label2,
            fontSize = 12.5.sp,
            fontWeight = FontWeight.Medium,
            letterSpacing = 0.1.sp,
            modifier = Modifier.padding(horizontal = 14.dp),
        )
        LiquidGlassGroup(cornerRadius = 22.dp) {
            for (item in texts) {
                if (rendered > 0) {
                    HairlineDivider(modifier = Modifier.padding(start = 66.dp))
                }
                rendered += 1
                val name = devices.firstOrNull { it.id == item.peer }?.name ?: item.peer.take(8)
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 14.dp, end = 12.dp, top = 12.dp, bottom = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.Top,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        LiquidIconTile(
                            icon = if (item.isLink) Icons.Rounded.Link else Icons.Rounded.TextFields,
                            tint = c.label,
                            size = 40.dp,
                            cornerRadius = 11.dp,
                            modifier = Modifier.clickable(
                                interactionSource = remember { MutableInteractionSource() },
                                indication = null,
                            ) { vm.textPreview.value = item },
                        )
                        Column(
                            modifier = Modifier
                                .weight(1f)
                                .clickable(
                                    interactionSource = remember { MutableInteractionSource() },
                                    indication = null,
                                ) { vm.textPreview.value = item },
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            Text(
                                text = s.textFrom(name),
                                color = c.label,
                                fontSize = 14.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = item.text,
                                color = c.label2,
                                fontSize = 13.5.sp,
                                lineHeight = 18.5.sp,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = s.textTapToPreview,
                                color = c.label3,
                                fontSize = 11.5.sp,
                            )
                        }
                        SmallDismissButton(
                            contentDescription = s.close,
                            onClick = { vm.dismissText(ctx, item) },
                        )
                    }
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 52.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        if (item.isLink) {
                            LiquidRowPillButton(
                                text = s.textOpenLink,
                                onClick = { vm.useText(ctx, item, open = true) },
                                primary = true,
                            )
                            LiquidRowPillButton(
                                text = s.copyBtn,
                                onClick = { vm.useText(ctx, item, open = false) },
                                primary = false,
                            )
                        } else {
                            LiquidRowPillButton(
                                text = s.copyBtn,
                                onClick = { vm.useText(ctx, item, open = false) },
                                primary = true,
                            )
                        }
                    }
                }
            }

            for ((peer, offer, device) in visiblePending) {
                if (rendered > 0) {
                    HairlineDivider(modifier = Modifier.padding(start = 66.dp))
                }
                rendered += 1
                val isBusy = peer in busy
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 14.dp, end = 12.dp, top = 12.dp, bottom = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.Top,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        LiquidIconTile(
                            icon = Icons.Rounded.Download,
                            tint = c.label,
                            size = 40.dp,
                            cornerRadius = 11.dp,
                        )
                        Column(
                            modifier = Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            Text(
                                text = device.name,
                                color = c.label,
                                fontSize = 14.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = s.filePendingSummary(
                                    device.name,
                                    offer.count,
                                    Formatter.formatFileSize(ctx, offer.bytes),
                                ),
                                color = c.label2,
                                fontSize = 13.sp,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        SmallDismissButton(
                            contentDescription = s.close,
                            onClick = { vm.declineFiles(peer, offer) },
                        )
                    }
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 52.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        LiquidRowPillButton(
                            text = if (isBusy) s.fileRunning else s.fileReceive,
                            onClick = { vm.receiveFiles(peer, offer) },
                            primary = true,
                            enabled = !isBusy,
                        )
                    }
                }
            }

            recent?.let { file ->
                if (rendered > 0) {
                    HairlineDivider(modifier = Modifier.padding(start = 66.dp))
                }
                val isApk = file.name.endsWith(".apk", ignoreCase = true)
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(start = 14.dp, end = 12.dp, top = 12.dp, bottom = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.Top,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        LiquidIconTile(
                            icon = Icons.AutoMirrored.Rounded.InsertDriveFile,
                            tint = c.label,
                            size = 40.dp,
                            cornerRadius = 11.dp,
                        )
                        Column(
                            modifier = Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            Text(
                                text = s.fileComplete,
                                color = c.label2,
                                fontSize = 12.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = s.fileReceived(file.name),
                                color = c.label,
                                fontSize = 14.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        SmallDismissButton(
                            contentDescription = s.close,
                            onClick = { vm.lastReceivedFile.value = null },
                        )
                    }
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 52.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        LiquidRowPillButton(
                            text = if (isApk) s.fileInstall else s.fileOpen,
                            onClick = {
                                try {
                                    if (isApk && !ctx.packageManager.canRequestPackageInstalls()) {
                                        ctx.startActivity(
                                            Intent(
                                                Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                                                Uri.parse("package:${ctx.packageName}"),
                                            ),
                                        )
                                    } else {
                                        val mime = if (isApk) {
                                            fileMime(file.name)
                                        } else {
                                            ctx.contentResolver.getType(file.uri) ?: fileMime(file.name)
                                        }
                                        ctx.startActivity(
                                            Intent(Intent.ACTION_VIEW)
                                                .setDataAndType(file.uri, mime)
                                                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION),
                                        )
                                    }
                                } catch (_: ActivityNotFoundException) {
                                    vm.showToast(s.fileNoViewer)
                                } catch (e: SecurityException) {
                                    vm.showToast(s.fileOpenFailed(e.message))
                                }
                            },
                            primary = true,
                        )
                    }
                }
            }
        }
    }
}

@Composable
internal fun IncomingTextBanner(
    item: ReceivedText?,
    devices: StateFlow<List<DeviceItem>>,
    darkOverlay: Boolean,
    onPreview: (ReceivedText) -> Unit,
    onAction: (ReceivedText) -> Unit,
    onDismiss: (ReceivedText) -> Unit,
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val palette = if (darkOverlay) DarkRcPalette else c
    var lastItem by remember { mutableStateOf<ReceivedText?>(null) }
    if (item != null) {
        lastItem = item
    }

    AnimatedVisibility(
        visible = item != null,
        enter = fadeIn(tween(180)) + slideInVertically(initialOffsetY = { -it / 2 }),
        exit = fadeOut(tween(150)) + slideOutVertically(targetOffsetY = { -it / 2 }),
        modifier = modifier,
    ) {
        val current = lastItem ?: return@AnimatedVisibility
        val name = devices.collectAsState().value.firstOrNull { it.id == current.peer }?.name ?: current.peer.take(8)
        CompositionLocalProvider(LocalRcColors provides palette) {
            GlassModalSurface(
                cornerRadius = 22.dp,
                darkOverlay = darkOverlay,
                elevation = 14.dp,
                modifier = Modifier.widthIn(max = 440.dp),
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null,
                        ) { onPreview(current) }
                        .padding(start = 12.dp, end = 10.dp, top = 10.dp, bottom = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    LiquidIconTile(
                        icon = if (current.isLink) Icons.Rounded.Link else Icons.Rounded.TextFields,
                        tint = palette.label,
                        size = 34.dp,
                        cornerRadius = 10.dp,
                    )
                    Column(
                        modifier = Modifier.weight(1f),
                        verticalArrangement = Arrangement.spacedBy(1.dp),
                    ) {
                        Text(
                            text = s.textFrom(name),
                            color = palette.label,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            text = current.text,
                            color = palette.label2,
                            fontSize = 12.sp,
                            lineHeight = 16.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    LiquidRowPillButton(
                        text = if (current.isLink) s.textOpenLink else s.copyBtn,
                        onClick = { onAction(current) },
                        primary = true,
                        darkOverlay = darkOverlay,
                    )
                    SmallDismissButton(
                        contentDescription = s.close,
                        onClick = { onDismiss(current) },
                    )
                }
            }
        }
    }
}

@Composable
private fun GlassModalSurface(
    cornerRadius: Dp,
    darkOverlay: Boolean,
    elevation: Dp,
    modifier: Modifier = Modifier,
    content: @Composable BoxScope.() -> Unit,
) {
    val palette = if (darkOverlay) DarkRcPalette else RcThemeColors.current
    val shape = RoundedCornerShape(cornerRadius)
    val rim = Brush.linearGradient(
        0.0f to palette.rimHi,
        0.35f to palette.rimMid,
        0.65f to Color.Transparent,
        1.0f to palette.rimLo,
    )
    val shadowColor = if (palette.isDark) Color(0x9E000000) else Color(0x3D19243E)
    val modalBg = if (palette.isDark) Color(0xF51C1D24) else Color(0xFAFFFFFF)
    Box(
        modifier = modifier
            .shadow(
                elevation = elevation,
                shape = shape,
                ambientColor = shadowColor,
                spotColor = shadowColor,
            )
            .clip(shape)
            .background(modalBg)
            .border(width = 1.dp, brush = rim, shape = shape),
        content = content,
    )
}

@Composable
private fun SmallDismissButton(
    contentDescription: String,
    onClick: () -> Unit,
) {
    val c = RcThemeColors.current
    Box(
        modifier = Modifier
            .size(26.dp)
            .clip(CircleShape)
            .background(c.bgField)
            .liquidPress(pressedScale = 0.88f, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            imageVector = Icons.Rounded.Close,
            contentDescription = contentDescription,
            tint = c.label2,
            modifier = Modifier.size(13.dp),
        )
    }
}
