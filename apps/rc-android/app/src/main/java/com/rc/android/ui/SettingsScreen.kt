package com.rc.android.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.KeyboardArrowRight
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.ExpandMore
import androidx.compose.material.icons.rounded.Visibility
import androidx.compose.material.icons.rounded.VisibilityOff
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.rc.android.model.AppLanguage
import com.rc.android.model.DeviceItem
import com.rc.android.model.EasyTierOp
import com.rc.android.model.EasyTierRoom
import com.rc.android.model.EasyTierState
import com.rc.android.model.NetworkCheckItem
import com.rc.android.model.NetworkCheckLevel
import com.rc.android.model.NetworkCheckPhase
import com.rc.android.model.OwnRelay
import com.rc.android.model.ThemeMode
import com.rc.android.state.EASYTIER_PUBLIC_PEERS
import com.rc.android.state.UnlockVaultMeta
import com.rc.android.update.UpdatePhase
import kotlinx.coroutines.delay

private const val EASYTIER_PLUGIN_REPO_URL = "https://github.com/Peteroooooooo/rc-easytier-plugin"

private fun settingsTextStyle(
    fontSize: TextUnit,
    fontWeight: FontWeight = FontWeight.Normal,
    lineHeight: TextUnit = TextUnit.Unspecified,
    letterSpacing: TextUnit = TextUnit.Unspecified,
    fontFamily: FontFamily? = null,
    textAlign: TextAlign = TextAlign.Unspecified,
) = TextStyle(
    fontSize = fontSize,
    fontWeight = fontWeight,
    lineHeight = lineHeight,
    letterSpacing = letterSpacing,
    fontFamily = fontFamily,
    textAlign = textAlign,
    platformStyle = PlatformTextStyle(includeFontPadding = false),
)

@Composable
fun SettingsScreen(
    localDeviceId: String,
    customName: String,
    modelName: String,
    maxNameLen: Int,
    onSetName: (String) -> Unit,
    themeMode: ThemeMode,
    onSetThemeMode: (ThemeMode) -> Unit,
    appLanguage: AppLanguage,
    onSetAppLanguage: (AppLanguage) -> Unit,
    easyTier: EasyTierState,
    onRoomSave: (EasyTierRoom, Boolean) -> Boolean,
    onRoomInstall: (Boolean) -> Unit,
    onRoomScan: () -> Unit,
    devices: List<DeviceItem>,
    unlockVaultMeta: Map<String, UnlockVaultMeta>,
    onSaveUnlockCredential: (hostId: String, secret: String, isPin: Boolean, auto: Boolean) -> Boolean,
    onSetUnlockAuto: (hostId: String, auto: Boolean) -> Unit,
    onClearUnlockCredential: (hostId: String) -> Unit,
    ownRelays: List<OwnRelay>,
    onSetPrimaryRelay: (String) -> Unit,
    networkCheck: NetworkCheckPhase,
    onRunNetworkCheck: () -> Unit,
    onCopyNetworkReport: () -> Unit,
    version: String,
    update: UpdatePhase,
    onCheckUpdate: () -> Unit,
    onUpdateNow: () -> Unit,
    onCancelUpdate: () -> Unit,
    onRetryUpdate: () -> Unit,
    onInstall: () -> Unit,
    onOpenReleaseNotes: () -> Unit = {},
    onBack: () -> Unit,
) {
    val s = RcL10n.current
    val scrollState = rememberScrollState()
    val topBarStuck by remember { derivedStateOf { scrollState.value > 6 } }
    var editingDeviceName by remember { mutableStateOf(false) }

    Box(modifier = Modifier.fillMaxSize()) {
        AmbientWallpaperBackground()

        Column(
            modifier = Modifier
                .fillMaxSize()
                .navigationBarsPadding()
                .imePadding(),
        ) {
            SettingsTopBar(
                title = s.settings,
                stuck = topBarStuck,
                onBack = onBack,
            )

            BoxWithConstraints(
                modifier = Modifier.fillMaxSize(),
                contentAlignment = Alignment.TopCenter,
            ) {
                val isWide = maxWidth >= 600.dp
                val isCompact = maxWidth < 360.dp
                val maxContentW = if (isWide) 960.dp else 640.dp
                val hPad = if (isWide) 24.dp else 16.dp

                Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .widthIn(max = maxContentW)
                        .verticalScroll(scrollState)
                        .padding(start = hPad, end = hPad, top = 8.dp, bottom = 42.dp),
                    verticalArrangement = Arrangement.spacedBy(18.dp),
                ) {
                    SettingsSection(s.secThisDevice) {
                        DeviceNameRow(
                            displayName = customName.ifBlank { modelName },
                            onClick = { editingDeviceName = true },
                        )
                        if (localDeviceId.isNotBlank()) {
                            HairlineDivider(modifier = Modifier.padding(start = 16.dp))
                            DeviceIdRow(localDeviceId)
                        }
                    }

                    SettingsSection(s.secAppearance) {
                        SegmentedSettingRow(
                            title = s.themeTitle,
                            options = listOf(
                                ThemeMode.System to s.themeSystem,
                                ThemeMode.Light to s.themeLight,
                                ThemeMode.Dark to s.themeDark,
                            ),
                            selected = themeMode,
                            compact = isCompact,
                            onSelect = onSetThemeMode,
                        )
                        HairlineDivider(modifier = Modifier.padding(start = 16.dp))
                        SegmentedSettingRow(
                            title = s.langTitle,
                            options = listOf(
                                AppLanguage.System to s.langSystem,
                                AppLanguage.Zh to s.langZh,
                                AppLanguage.En to s.langEn,
                            ),
                            selected = appLanguage,
                            compact = isCompact,
                            onSelect = onSetAppLanguage,
                        )
                    }

                    if (ownRelays.isNotEmpty()) {
                        SettingsSection(s.secPrimaryRelay) {
                            val none = ownRelays.none { it.primary }
                            ChoiceRow(s.relayAuto, selected = none) { if (!none) onSetPrimaryRelay("") }
                            ownRelays.forEach { r ->
                                HairlineDivider(modifier = Modifier.padding(start = 16.dp))
                                ChoiceRow(r.host, selected = r.primary) { if (!r.primary) onSetPrimaryRelay(r.url) }
                            }
                        }
                    }

                    SettingsSection(s.secNetwork) {
                        NetworkCheckGroup(
                            phase = networkCheck,
                            onRun = onRunNetworkCheck,
                            onCopy = onCopyNetworkReport,
                        )
                    }

                    SettingsSection(if (s.isEn) "Plugins" else "插件") {
                        EasyTierPluginItem(
                            state = easyTier,
                            onSave = onRoomSave,
                            onInstall = onRoomInstall,
                            onScan = onRoomScan,
                        )
                        HairlineDivider(modifier = Modifier.padding(start = 16.dp))
                        AutoUnlockPluginItem(
                            devices = devices,
                            vaultMeta = unlockVaultMeta,
                            onSave = onSaveUnlockCredential,
                            onSetAuto = onSetUnlockAuto,
                            onClear = onClearUnlockCredential,
                        )
                    }

                    SettingsSection(s.secAbout) {
                        AboutRow(
                            version = version,
                            phase = update,
                            onCheck = onCheckUpdate,
                            onUpdateNow = onUpdateNow,
                            onCancel = onCancelUpdate,
                            onRetry = onRetryUpdate,
                            onInstall = onInstall,
                            onOpenReleaseNotes = onOpenReleaseNotes,
                        )
                    }
                }
            }
        }
    }

    if (editingDeviceName) {
        DeviceNameEditDialog(
            initialName = customName,
            modelName = modelName,
            maxLen = maxNameLen,
            onSave = { cleaned ->
                val effective = if (cleaned == modelName) "" else cleaned
                if (effective != customName) {
                    onSetName(cleaned)
                }
                editingDeviceName = false
            },
            onDismiss = { editingDeviceName = false },
        )
    }
}

@Composable
private fun SettingsTopBar(
    title: String,
    stuck: Boolean,
    onBack: () -> Unit,
) {
    val c = RcThemeColors.current
    val topBarBg by animateColorAsState(
        targetValue = if (stuck) c.navStuck else Color.Transparent,
        animationSpec = tween(220),
        label = "settingsTopBarBg",
    )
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
                .padding(horizontal = 16.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(44.dp)
                    .offset(x = (-4).dp)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClick = onBack,
                    ),
                contentAlignment = Alignment.Center,
            ) {
                NavBackButton(onClick = onBack)
            }
            Text(
                text = title,
                color = c.label,
                style = settingsTextStyle(
                    fontSize = 18.sp,
                    fontWeight = FontWeight.SemiBold,
                    letterSpacing = (-0.2).sp,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (stuck) {
            HairlineDivider()
        }
    }
}

@Composable
private fun SettingsSection(
    title: String,
    content: @Composable ColumnScope.() -> Unit,
) {
    val c = RcThemeColors.current
    Column(modifier = Modifier.fillMaxWidth()) {
        Text(
            text = title,
            color = c.label2,
            style = settingsTextStyle(
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
                letterSpacing = 0.1.sp,
            ),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(start = 16.dp, bottom = 8.dp),
        )
        LiquidGlassGroup(cornerRadius = 22.dp, content = content)
    }
}

@Composable
private fun SettingsRow(
    title: String,
    subtitle: String? = null,
    subtitleColor: Color = RcThemeColors.current.label2,
    subtitleMaxLines: Int = 2,
    onClick: (() -> Unit)? = null,
    trailing: @Composable RowScope.() -> Unit = {},
) {
    val c = RcThemeColors.current
    val minHeight = if (subtitle == null) 52.dp else 64.dp
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = minHeight)
            .then(
                if (onClick != null) {
                    Modifier.liquidPress(pressedScale = 0.985f, onClick = onClick)
                } else {
                    Modifier
                },
            )
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(
                text = title,
                color = c.label,
                style = settingsTextStyle(
                    fontSize = 15.sp,
                    fontWeight = FontWeight.Medium,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (subtitle != null) {
                Text(
                    text = subtitle,
                    color = subtitleColor,
                    style = settingsTextStyle(
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Normal,
                        lineHeight = 17.sp,
                    ),
                    maxLines = subtitleMaxLines,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            content = trailing,
        )
    }
}

@Composable
private fun PluginExpandableRow(
    title: String,
    subtitle: String,
    subtitleColor: Color = RcThemeColors.current.label2,
    expanded: Boolean,
    expandable: Boolean = true,
    onToggleExpand: () -> Unit,
    trailingControl: (@Composable RowScope.() -> Unit)? = null,
    expandedContent: @Composable ColumnScope.() -> Unit = {},
) {
    val c = RcThemeColors.current
    val chevronRotation by animateFloatAsState(
        targetValue = if (expanded) 180f else 0f,
        animationSpec = tween(200),
        label = "pluginChevron",
    )

    Column(modifier = Modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 64.dp)
                .then(
                    if (expandable) {
                        Modifier.liquidPress(pressedScale = 0.985f, onClick = onToggleExpand)
                    } else {
                        Modifier
                    },
                )
                .padding(horizontal = 16.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = title,
                    color = c.label,
                    style = settingsTextStyle(
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Medium,
                    ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = subtitle,
                    color = subtitleColor,
                    style = settingsTextStyle(
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Normal,
                        lineHeight = 17.sp,
                    ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                trailingControl?.invoke(this)
                if (expandable) {
                    Icon(
                        imageVector = Icons.Rounded.ExpandMore,
                        contentDescription = null,
                        tint = c.label2,
                        modifier = Modifier
                            .size(20.dp)
                            .graphicsLayer { rotationZ = chevronRotation },
                    )
                }
            }
        }

        AnimatedVisibility(
            visible = expandable && expanded,
            enter = expandVertically(tween(220)) + fadeIn(tween(160)),
            exit = shrinkVertically(tween(180)) + fadeOut(tween(120)),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(c.bgGroupedMuted),
            ) {
                HairlineDivider()
                expandedContent()
            }
        }
    }
}

@Composable
private fun DeviceNameRow(
    displayName: String,
    onClick: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    SettingsRow(
        title = s.deviceNameLabel,
        onClick = onClick,
    ) {
        Text(
            text = displayName,
            color = c.label2,
            style = settingsTextStyle(fontSize = 14.5.sp),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.widthIn(max = 180.dp),
        )
        Icon(
            imageVector = Icons.AutoMirrored.Rounded.KeyboardArrowRight,
            contentDescription = null,
            tint = c.label3,
            modifier = Modifier.size(18.dp),
        )
    }
}

@Composable
private fun DeviceNameEditDialog(
    initialName: String,
    modelName: String,
    maxLen: Int,
    onSave: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    var draft by remember(initialName) { mutableStateOf(initialName) }
    var focused by remember { mutableStateOf(false) }
    val requester = remember { FocusRequester() }

    LaunchedEffect(Unit) {
        runCatching { requester.requestFocus() }
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        val shape = RoundedCornerShape(24.dp)
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .imePadding()
                .padding(horizontal = 24.dp),
            contentAlignment = Alignment.Center,
        ) {
            Column(
                modifier = Modifier
                    .widthIn(max = 420.dp)
                    .fillMaxWidth()
                    .clip(shape)
                    .background(c.popBg)
                    .border(1.dp, c.popBorder, shape)
                    .padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                Text(
                    text = s.deviceNameLabel,
                    color = c.label,
                    style = settingsTextStyle(
                        fontSize = 17.sp,
                        fontWeight = FontWeight.SemiBold,
                        letterSpacing = (-0.2).sp,
                    ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )

                val fieldShape = RoundedCornerShape(14.dp)
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(46.dp)
                        .clip(fieldShape)
                        .background(c.bgField)
                        .then(
                            if (focused) {
                                Modifier.border(1.25.dp, c.accent, fieldShape)
                            } else {
                                Modifier
                            },
                        )
                        .padding(horizontal = 14.dp),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    if (draft.isEmpty()) {
                        Text(
                            text = modelName,
                            color = c.label3,
                            style = settingsTextStyle(fontSize = 15.sp),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    BasicTextField(
                        value = draft,
                        onValueChange = { v -> draft = v.replace("\n", "").take(maxLen) },
                        singleLine = true,
                        textStyle = settingsTextStyle(fontSize = 15.sp).copy(color = c.label),
                        cursorBrush = SolidColor(c.accent),
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                        keyboardActions = KeyboardActions(onDone = { onSave(draft.trim()) }),
                        modifier = Modifier
                            .fillMaxWidth()
                            .focusRequester(requester)
                            .onFocusChanged { focused = it.isFocused },
                    )
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    LiquidSheetButton(
                        text = s.cancel,
                        onClick = onDismiss,
                        primary = false,
                        modifier = Modifier.weight(1f),
                    )
                    LiquidSheetButton(
                        text = if (s.isEn) "Save" else "保存",
                        onClick = { onSave(draft.trim()) },
                        primary = true,
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }
    }
}

@Composable
private fun DeviceIdRow(localDeviceId: String) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val ctx = LocalContext.current
    var copiedTick by remember { mutableIntStateOf(0) }
    var showCopied by remember { mutableStateOf(false) }

    LaunchedEffect(copiedTick) {
        if (copiedTick == 0) return@LaunchedEffect
        showCopied = true
        delay(1_500L)
        showCopied = false
    }

    val shortId = remember(localDeviceId) {
        if (localDeviceId.length > 16) {
            "${localDeviceId.take(8)}…${localDeviceId.takeLast(8)}"
        } else {
            localDeviceId
        }
    }

    SettingsRow(
        title = s.deviceIdLabel,
        onClick = {
            val cm = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
            cm?.setPrimaryClip(ClipData.newPlainText("device_id", localDeviceId))
            copiedTick++
        },
    ) {
        AnimatedContent(
            targetState = showCopied,
            transitionSpec = { fadeIn(tween(150)) togetherWith fadeOut(tween(180)) },
            label = "deviceIdCopied",
        ) { copied ->
            if (copied) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Icon(
                        imageVector = Icons.Rounded.Check,
                        contentDescription = null,
                        tint = c.greenText,
                        modifier = Modifier.size(15.dp),
                    )
                    Text(
                        text = if (s.isEn) "Copied" else "已复制",
                        color = c.greenText,
                        style = settingsTextStyle(
                            fontSize = 13.5.sp,
                            fontWeight = FontWeight.SemiBold,
                        ),
                        maxLines = 1,
                    )
                }
            } else {
                Text(
                    text = shortId,
                    color = c.label2,
                    style = settingsTextStyle(
                        fontSize = 14.sp,
                        fontFamily = FontFamily.Monospace,
                    ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
private fun <T> SegmentedSettingRow(
    title: String,
    options: List<Pair<T, String>>,
    selected: T,
    compact: Boolean,
    onSelect: (T) -> Unit,
) {
    val c = RcThemeColors.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(
            text = title,
            color = c.label,
            style = settingsTextStyle(
                fontSize = 15.sp,
                fontWeight = FontWeight.Medium,
            ),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        SettingsSegmentedControl(
            options = options,
            selected = selected,
            onSelect = onSelect,
            modifier = Modifier.width(if (compact) 188.dp else 204.dp),
        )
    }
}

@Composable
private fun <T> SettingsSegmentedControl(
    options: List<Pair<T, String>>,
    selected: T,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val pillShape = CircleShape
    val count = options.size.coerceAtLeast(1)
    val selectedIndex = options.indexOfFirst { it.first == selected }.coerceAtLeast(0)

    BoxWithConstraints(
        modifier = modifier
            .height(36.dp)
            .clip(pillShape)
            .background(c.segTrack)
            .padding(3.dp),
    ) {
        val segWidth = maxWidth / count
        val thumbOffset by animateDpAsState(
            targetValue = segWidth * selectedIndex,
            animationSpec = spring(dampingRatio = 0.72f, stiffness = 460f),
            label = "segThumbOffset",
        )

        Box(
            modifier = Modifier
                .offset(x = thumbOffset)
                .width(segWidth)
                .height(30.dp)
                .then(
                    if (!c.isDark) {
                        Modifier.shadow(
                            elevation = 3.dp,
                            shape = pillShape,
                            ambientColor = c.segThumbShadow,
                            spotColor = c.segThumbShadow,
                        )
                    } else {
                        Modifier
                    },
                )
                .clip(pillShape)
                .background(c.segThumb)
                .border(width = 0.5.dp, color = c.segThumbBorder, shape = pillShape),
        )

        Row(
            modifier = Modifier.fillMaxSize(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            options.forEachIndexed { index, (value, label) ->
                val isSelected = index == selectedIndex
                val textColor by animateColorAsState(
                    targetValue = if (isSelected) c.label else c.label2,
                    animationSpec = tween(180),
                    label = "segTextCol",
                )
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .height(30.dp)
                        .clip(pillShape)
                        .liquidPress(
                            pressedScale = 0.94f,
                            haptic = !isSelected,
                        ) {
                            if (!isSelected) onSelect(value)
                        }
                        .padding(horizontal = 4.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = label,
                        color = textColor,
                        style = settingsTextStyle(
                            fontSize = 12.sp,
                            lineHeight = 14.sp,
                            fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium,
                        ),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

@Composable
private fun ChoiceRow(
    text: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val c = RcThemeColors.current
    SettingsRow(
        title = text,
        onClick = onClick,
    ) {
        if (selected) {
            Icon(
                imageVector = Icons.Rounded.Check,
                contentDescription = null,
                tint = c.accent,
                modifier = Modifier.size(18.dp),
            )
        }
    }
}

@Composable
private fun NetworkCheckGroup(
    phase: NetworkCheckPhase,
    onRun: () -> Unit,
    onCopy: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    var collapsed by remember { mutableStateOf(false) }

    LaunchedEffect(phase) {
        if (phase is NetworkCheckPhase.Running) {
            collapsed = false
        }
    }

    val hasItems = phase is NetworkCheckPhase.Done && phase.report.checks.isNotEmpty()
    val subtitle: String? = when (phase) {
        NetworkCheckPhase.Idle -> null
        NetworkCheckPhase.Running -> s.netCheckRunning
        is NetworkCheckPhase.Done -> {
            val sec = "%.1f".format(phase.report.elapsedMs / 1000.0)
            "${phase.report.summary} · ${sec}s"
        }
        is NetworkCheckPhase.Failed -> "${s.netCheckFailedPrefix}${phase.message}"
    }
    val subtitleColor = when (phase) {
        is NetworkCheckPhase.Failed -> c.redText
        is NetworkCheckPhase.Done -> levelColor(phase.report.level, c, neutral = c.label2)
        else -> c.label2
    }
    val chevronRotation by animateFloatAsState(
        targetValue = if (hasItems && !collapsed) 180f else 0f,
        animationSpec = tween(200),
        label = "netCheckChevron",
    )

    SettingsRow(
        title = s.netCheckTitle,
        subtitle = subtitle,
        subtitleColor = subtitleColor,
        subtitleMaxLines = 1,
        onClick = if (hasItems) ({ collapsed = !collapsed }) else null,
    ) {
        when (phase) {
            NetworkCheckPhase.Idle -> LiquidRowPillButton(
                text = s.netCheckStart,
                onClick = onRun,
            )
            NetworkCheckPhase.Running -> LiquidRowPillButton(
                text = s.netCheckBusy,
                enabled = false,
                onClick = {},
            )
            is NetworkCheckPhase.Done -> {
                LiquidRowPillButton(
                    text = s.netCheckRetest,
                    onClick = onRun,
                )
                if (hasItems) {
                    Icon(
                        imageVector = Icons.Rounded.ExpandMore,
                        contentDescription = null,
                        tint = c.label2,
                        modifier = Modifier
                            .size(20.dp)
                            .graphicsLayer { rotationZ = chevronRotation },
                    )
                }
            }
            is NetworkCheckPhase.Failed -> LiquidRowPillButton(
                text = s.retry,
                onClick = onRun,
            )
        }
    }

    AnimatedVisibility(
        visible = hasItems && !collapsed,
        enter = expandVertically(tween(200)) + fadeIn(tween(160)),
        exit = shrinkVertically(tween(180)) + fadeOut(tween(120)),
    ) {
        val checks = (phase as? NetworkCheckPhase.Done)?.report?.checks.orEmpty()
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(c.bgGroupedMuted),
        ) {
            HairlineDivider()
            checks.forEachIndexed { idx, item ->
                if (idx > 0) {
                    HairlineDivider(modifier = Modifier.padding(start = 16.dp))
                }
                NetworkCheckItemRow(item)
            }
            HairlineDivider(modifier = Modifier.padding(start = 16.dp))
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 10.dp),
                horizontalArrangement = Arrangement.End,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                LiquidRowPillButton(
                    text = s.netCheckCopyReport,
                    onClick = onCopy,
                )
            }
        }
    }
}

@Composable
private fun NetworkCheckItemRow(item: NetworkCheckItem) {
    val c = RcThemeColors.current
    val levelTint = levelColor(item.level, c, neutral = c.label2)
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 11.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            StatusDot(color = levelTint, size = 7.dp)
            Spacer(Modifier.width(9.dp))
            Text(
                text = item.title,
                color = c.label,
                style = settingsTextStyle(
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Medium,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Spacer(Modifier.width(8.dp))
            Text(
                text = item.value,
                color = levelTint,
                style = settingsTextStyle(
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Medium,
                ),
                maxLines = 1,
            )
        }
        if (item.detail.isNotEmpty()) {
            Text(
                text = item.detail,
                color = c.label2,
                style = settingsTextStyle(
                    fontSize = 12.sp,
                    lineHeight = 17.sp,
                ),
                modifier = Modifier.padding(start = 16.dp, top = 3.dp),
            )
        }
    }
}

private fun levelColor(level: NetworkCheckLevel, c: RcColorPalette, neutral: Color): Color =
    when (level) {
        NetworkCheckLevel.Ok -> c.greenText
        NetworkCheckLevel.Info -> neutral
        NetworkCheckLevel.Warn -> c.warnText
        NetworkCheckLevel.Error -> c.redText
    }

@Composable
private fun EasyTierPluginItem(
    state: EasyTierState,
    onSave: (EasyTierRoom, Boolean) -> Boolean,
    onInstall: (Boolean) -> Unit,
    onScan: () -> Unit,
) {
    val c = RcThemeColors.current
    val en = RcL10n.current.isEn
    val ctx = LocalContext.current
    val focus = LocalFocusManager.current

    var expanded by remember { mutableStateOf(false) }
    var advancedSheetOpen by remember { mutableStateOf(false) }
    var showPassword by remember { mutableStateOf(false) }
    var wasInstalling by remember { mutableStateOf(false) }

    var name by remember(state.room) { mutableStateOf(state.room?.name.orEmpty()) }
    var secret by remember(state.room) { mutableStateOf(state.room?.password.orEmpty()) }
    var selectedPublic by remember(state.room) {
        val saved = state.room?.peers
        mutableStateOf(
            if (saved == null) {
                EASYTIER_PUBLIC_PEERS.map { it.url }.toSet()
            } else {
                EASYTIER_PUBLIC_PEERS.map { it.url }.filter { it in saved }.toSet()
            },
        )
    }
    var customPeers by remember(state.room) {
        val presetUrls = EASYTIER_PUBLIC_PEERS.map { it.url }.toSet()
        mutableStateOf(
            state.room?.peers.orEmpty().filterNot { it in presetUrls }.joinToString("\n"),
        )
    }
    var formError by remember(state.room) { mutableStateOf<String?>(null) }
    var savedTick by remember { mutableIntStateOf(0) }
    var showSaved by remember { mutableStateOf(false) }

    LaunchedEffect(savedTick) {
        if (savedTick == 0) return@LaunchedEffect
        showSaved = true
        delay(1_500L)
        showSaved = false
    }

    LaunchedEffect(state.op, state.installed) {
        if (state.op == EasyTierOp.Installing) {
            wasInstalling = true
        } else if (wasInstalling && state.installed) {
            wasInstalling = false
            expanded = true
        } else if (!state.installed) {
            wasInstalling = false
            expanded = false
            advancedSheetOpen = false
        }
    }

    fun buildRoom(): EasyTierRoom {
        val pub = EASYTIER_PUBLIC_PEERS.map { it.url }.filter { it in selectedPublic }
        val custom = customPeers.split(Regex("\\s+")).map(String::trim).filter(String::isNotEmpty)
        return EasyTierRoom(
            name = name,
            password = secret,
            peers = (pub + custom).distinct(),
        )
    }

    val isInstalling = state.op == EasyTierOp.Installing
    val isUninstalling = state.op == EasyTierOp.Uninstalling
    val isInstalledReady = state.installed && !isUninstalling

    val subtitle = when {
        isInstalling -> if (en) "Installing…" else "安装中…"
        isUninstalling -> if (en) "Removing…" else "卸载中…"
        !state.installed && state.error != null -> state.error
        !state.installed -> if (en) "Mesh relay" else "跨网直连"
        state.enabled && !state.room?.name.isNullOrBlank() -> state.room?.name.orEmpty()
        state.enabled -> if (en) "On" else "已开启"
        else -> if (en) "Off" else "未启用"
    }
    val subtitleColor = when {
        !state.installed && state.error != null -> c.redText
        state.installed && state.enabled && !isUninstalling -> c.greenText
        else -> c.label2
    }

    PluginExpandableRow(
        title = "EasyTier",
        subtitle = subtitle,
        subtitleColor = subtitleColor,
        expanded = expanded && isInstalledReady,
        expandable = isInstalledReady,
        onToggleExpand = { expanded = !expanded },
        trailingControl = {
            when {
                isInstalling -> LiquidRowPillButton(
                    text = if (en) "Installing…" else "安装中…",
                    enabled = false,
                    onClick = {},
                )
                isUninstalling -> LiquidRowPillButton(
                    text = if (en) "Removing…" else "卸载中…",
                    enabled = false,
                    onClick = {},
                )
                !state.installed -> LiquidRowPillButton(
                    text = if (state.error != null) (if (en) "Retry" else "重试") else (if (en) "Install" else "安装"),
                    style = PillButtonStyle.Primary,
                    onClick = { onInstall(true) },
                )
                else -> RcSwitch(
                    checked = state.enabled,
                    darkOverlay = false,
                    onCheckedChange = { enable ->
                        if (enable && (name.trim().isEmpty() || secret.isEmpty())) {
                            expanded = true
                            formError = if (en) {
                                "Enter room name and password, then tap Save."
                            } else {
                                "请先填写房间名和密码，再点击保存"
                            }
                        } else {
                            val ok = onSave(buildRoom(), enable)
                            formError = if (ok) null else if (en) {
                                "Invalid room name, password, or peer address."
                            } else {
                                "房间名、密码或节点地址无效"
                            }
                        }
                    },
                )
            }
        },
    ) {
        PluginInputRow(
            label = if (en) "Room name" else "房间名",
            value = name,
            placeholder = if (en) "Enter room name" else "输入房间名",
            onValueChange = { name = it; formError = null },
        )
        HairlineDivider(modifier = Modifier.padding(start = 16.dp))
        PluginInputRow(
            label = if (en) "Password" else "房间密码",
            value = secret,
            placeholder = if (en) "Enter password" else "输入房间密码",
            onValueChange = { secret = it; formError = null },
            isPassword = !showPassword,
            passwordVisible = showPassword,
            onTogglePassword = { showPassword = !showPassword },
        )

        if (formError != null) {
            Text(
                text = formError!!,
                color = c.redText,
                style = settingsTextStyle(
                    fontSize = 12.sp,
                    lineHeight = 16.sp,
                ),
                modifier = Modifier.padding(start = 16.dp, end = 16.dp, bottom = 8.dp),
            )
        }

        HairlineDivider(modifier = Modifier.padding(start = 16.dp))

        val totalPeers = selectedPublic.size + customPeers
            .split(Regex("\\s+"))
            .count { it.isNotBlank() }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .liquidPress(pressedScale = 0.985f) {
                    focus.clearFocus()
                    advancedSheetOpen = true
                }
                .padding(horizontal = 16.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = if (en) "Advanced Nodes" else "高级节点",
                color = c.label,
                style = settingsTextStyle(
                    fontSize = 14.5.sp,
                    fontWeight = FontWeight.Medium,
                ),
                modifier = Modifier.weight(1f),
            )
            Text(
                text = if (en) "$totalPeers selected" else "已选 $totalPeers 个",
                color = c.label2,
                style = settingsTextStyle(fontSize = 13.sp),
                maxLines = 1,
            )
            Icon(
                imageVector = Icons.AutoMirrored.Rounded.KeyboardArrowRight,
                contentDescription = null,
                tint = c.label3,
                modifier = Modifier.size(18.dp),
            )
        }

        HairlineDivider(modifier = Modifier.padding(start = 16.dp))

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                LiquidRowPillButton(
                    text = if (en) "Scan QR" else "扫码同步",
                    enabled = !state.busy,
                    onClick = onScan,
                )
                LiquidRowPillButton(
                    text = if (en) "Uninstall" else "卸载",
                    style = PillButtonStyle.Danger,
                    enabled = !state.busy,
                    onClick = {
                        focus.clearFocus()
                        onInstall(false)
                    },
                )
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                AnimatedVisibility(
                    visible = showSaved,
                    enter = fadeIn(tween(120)),
                    exit = fadeOut(tween(300)),
                ) {
                    Text(
                        text = if (en) "Saved" else "已保存",
                        color = c.greenText,
                        style = settingsTextStyle(
                            fontSize = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                        ),
                    )
                }
                LiquidRowPillButton(
                    text = if (en) "Save" else "保存",
                    style = PillButtonStyle.Primary,
                    enabled = !state.busy,
                    onClick = {
                        focus.clearFocus()
                        val ok = onSave(buildRoom(), state.enabled)
                        if (ok) {
                            formError = null
                            savedTick++
                        } else {
                            formError = if (en) {
                                "Enter room name, password, and valid peer addresses."
                            } else {
                                "请填写房间名和密码（节点地址需有效）"
                            }
                        }
                    },
                )
            }
        }
    }

    if (advancedSheetOpen) {
        EasyTierAdvancedNodesSheet(
            en = en,
            selectedPublic = selectedPublic,
            customPeers = customPeers,
            onTogglePublic = { url ->
                selectedPublic = if (url in selectedPublic) selectedPublic - url else selectedPublic + url
                formError = null
            },
            onCustomPeersChange = {
                customPeers = it
                formError = null
            },
            onReset = {
                selectedPublic = EASYTIER_PUBLIC_PEERS.map { it.url }.toSet()
                customPeers = ""
                formError = null
            },
            onOpenRepo = {
                runCatching {
                    ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(EASYTIER_PLUGIN_REPO_URL)))
                }
            },
            onDismiss = { advancedSheetOpen = false },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun EasyTierAdvancedNodesSheet(
    en: Boolean,
    selectedPublic: Set<String>,
    customPeers: String,
    onTogglePublic: (String) -> Unit,
    onCustomPeersChange: (String) -> Unit,
    onReset: () -> Unit,
    onOpenRepo: () -> Unit,
    onDismiss: () -> Unit,
) {
    val c = RcThemeColors.current
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = c.sheetBg,
        scrimColor = c.sheetBackdrop,
        shape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp),
        dragHandle = {
            Box(
                modifier = Modifier
                    .padding(top = 10.dp, bottom = 4.dp)
                    .width(36.dp)
                    .height(4.5.dp)
                    .clip(CircleShape)
                    .background(c.label3.copy(alpha = 0.55f)),
            )
        },
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .imePadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(top = 6.dp, bottom = 20.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text(
                    text = if (en) "Advanced Nodes" else "高级节点",
                    color = c.label,
                    style = settingsTextStyle(
                        fontSize = 18.sp,
                        fontWeight = FontWeight.Bold,
                        letterSpacing = (-0.2).sp,
                    ),
                )
                Row(
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = if (en) "Reset" else "恢复默认",
                        color = c.accent,
                        style = settingsTextStyle(
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                        ),
                        modifier = Modifier.liquidPress(pressedScale = 0.94f, onClick = onReset),
                    )
                    Box(
                        modifier = Modifier
                            .size(30.dp)
                            .clip(CircleShape)
                            .background(c.bgField)
                            .liquidPress(pressedScale = 0.9f, onClick = onDismiss),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.Close,
                            contentDescription = if (en) "Close" else "关闭",
                            tint = c.label2,
                            modifier = Modifier.size(15.dp),
                        )
                    }
                }
            }

            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    text = if (en) "Public peers" else "公共节点（多选）",
                    color = c.label2,
                    style = settingsTextStyle(fontSize = 12.5.sp, fontWeight = FontWeight.Medium),
                )
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    EASYTIER_PUBLIC_PEERS.forEach { preset ->
                        val on = preset.url in selectedPublic
                        val bg = if (on) c.accent.copy(alpha = 0.16f) else c.bgField
                        val stroke = if (on) c.accent.copy(alpha = 0.55f) else c.chipBorder
                        val fg = if (on) c.accent else c.label2
                        Box(
                            modifier = Modifier
                                .clip(CircleShape)
                                .background(bg)
                                .border(0.75.dp, stroke, CircleShape)
                                .liquidPress(pressedScale = 0.95f) { onTogglePublic(preset.url) }
                                .padding(horizontal = 12.dp, vertical = 7.dp),
                        ) {
                            Text(
                                text = if (en) preset.labelEn else preset.labelZh,
                                color = fg,
                                style = settingsTextStyle(
                                    fontSize = 12.5.sp,
                                    fontWeight = if (on) FontWeight.SemiBold else FontWeight.Medium,
                                ),
                                maxLines = 1,
                            )
                        }
                    }
                }
            }

            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    text = if (en) {
                        "Custom peers (optional, one per line or space-separated)"
                    } else {
                        "自定义节点（可选，每行或空格分隔）"
                    },
                    color = c.label2,
                    style = settingsTextStyle(fontSize = 12.5.sp, fontWeight = FontWeight.Medium),
                )
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(c.bgField)
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                ) {
                    if (customPeers.isEmpty()) {
                        Text(
                            text = "tcp://your-node.example:11010",
                            color = c.label3,
                            style = settingsTextStyle(
                                fontSize = 12.5.sp,
                                fontFamily = FontFamily.Monospace,
                            ),
                        )
                    }
                    BasicTextField(
                        value = customPeers,
                        onValueChange = onCustomPeersChange,
                        textStyle = settingsTextStyle(
                            fontSize = 12.5.sp,
                            lineHeight = 18.sp,
                            fontFamily = FontFamily.Monospace,
                        ).copy(color = c.label),
                        cursorBrush = SolidColor(c.accent),
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 64.dp),
                    )
                }
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text(
                    text = if (en) {
                        "Bypass loopback traffic in your proxy. Restart app after reinstall."
                    } else {
                        "请让回环流量绕过代理。重装插件后需重启应用生效。"
                    },
                    color = c.label3,
                    style = settingsTextStyle(fontSize = 11.5.sp, lineHeight = 16.sp),
                    modifier = Modifier.weight(1f),
                )
                Spacer(Modifier.width(12.dp))
                Text(
                    text = "GitHub ↗",
                    color = c.accent,
                    style = settingsTextStyle(
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.Medium,
                    ),
                    modifier = Modifier.liquidPress(pressedScale = 0.94f, onClick = onOpenRepo),
                )
            }

            LiquidSheetButton(
                text = if (en) "Done" else "完成",
                onClick = onDismiss,
                primary = true,
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

@Composable
private fun AutoUnlockPluginItem(
    devices: List<DeviceItem>,
    vaultMeta: Map<String, UnlockVaultMeta>,
    onSave: (hostId: String, secret: String, isPin: Boolean, auto: Boolean) -> Boolean,
    onSetAuto: (hostId: String, auto: Boolean) -> Unit,
    onClear: (hostId: String) -> Unit,
) {
    val c = RcThemeColors.current
    val en = RcL10n.current.isEn
    var expanded by remember { mutableStateOf(false) }

    val savedCount = vaultMeta.size
    val subtitle = if (savedCount > 0) {
        if (en) "$savedCount saved" else "已配置 $savedCount 台"
    } else {
        if (en) "Not configured" else "未配置"
    }

    PluginExpandableRow(
        title = if (en) "Auto-Unlock" else "自动解锁",
        subtitle = subtitle,
        subtitleColor = if (savedCount > 0) c.greenText else c.label2,
        expanded = expanded,
        expandable = true,
        onToggleExpand = { expanded = !expanded },
    ) {
        AutoUnlockExpandedContent(
            devices = devices,
            vaultMeta = vaultMeta,
            en = en,
            onSave = onSave,
            onSetAuto = onSetAuto,
            onClear = onClear,
        )
    }
}

@Composable
private fun PluginInputRow(
    label: String,
    value: String,
    placeholder: String,
    onValueChange: (String) -> Unit,
    isPassword: Boolean = false,
    passwordVisible: Boolean = false,
    onTogglePassword: (() -> Unit)? = null,
) {
    val c = RcThemeColors.current
    val focus = LocalFocusManager.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 50.dp)
            .padding(horizontal = 16.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = label,
            color = c.label,
            style = settingsTextStyle(
                fontSize = 14.5.sp,
                fontWeight = FontWeight.Medium,
            ),
            modifier = Modifier.widthIn(min = 76.dp),
        )
        Spacer(Modifier.width(10.dp))
        Box(modifier = Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) {
            if (value.isEmpty()) {
                Text(
                    text = placeholder,
                    color = c.label3,
                    style = settingsTextStyle(
                        fontSize = 14.5.sp,
                        textAlign = TextAlign.End,
                    ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
            BasicTextField(
                value = value,
                onValueChange = { onValueChange(it.replace("\n", "")) },
                singleLine = true,
                textStyle = settingsTextStyle(
                    fontSize = 14.5.sp,
                    textAlign = TextAlign.End,
                ).copy(color = c.label),
                cursorBrush = SolidColor(c.accent),
                visualTransformation = if (isPassword) PasswordVisualTransformation() else VisualTransformation.None,
                keyboardOptions = KeyboardOptions(
                    keyboardType = if (isPassword) KeyboardType.Password else KeyboardType.Text,
                    imeAction = ImeAction.Done,
                ),
                keyboardActions = KeyboardActions(onDone = { focus.clearFocus() }),
                modifier = Modifier.fillMaxWidth(),
            )
        }
        if (onTogglePassword != null) {
            Spacer(Modifier.width(6.dp))
            Box(
                modifier = Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .liquidPress(pressedScale = 0.9f, onClick = onTogglePassword),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = if (passwordVisible) Icons.Rounded.VisibilityOff else Icons.Rounded.Visibility,
                    contentDescription = null,
                    tint = c.label2,
                    modifier = Modifier.size(18.dp),
                )
            }
        }
    }
}

@Composable
private fun AboutRow(
    version: String,
    phase: UpdatePhase,
    onCheck: () -> Unit,
    onUpdateNow: () -> Unit,
    onCancel: () -> Unit,
    onRetry: () -> Unit,
    onInstall: () -> Unit,
    onOpenReleaseNotes: () -> Unit = {},
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    val subtitle = when (phase) {
        UpdatePhase.Idle -> "v$version"
        UpdatePhase.Checking -> s.updChecking
        is UpdatePhase.Upstream -> if (s.isEn) {
            "Upstream v${phase.version}" + if (phase.newerThanBase) " · newer than base" else " · read-only"
        } else {
            "官方 v${phase.version}" + if (phase.newerThanBase) " · 高于基线（仅查看）" else " · 仅查看"
        }
        UpdatePhase.UpToDate -> s.updUpToDate
        is UpdatePhase.Available -> {
            val note = phase.m.notes.lineSequence().firstOrNull()?.trim().orEmpty()
            if (note.isEmpty()) "${s.updFoundPrefix}${phase.m.version}" else "${s.updFoundPrefix}${phase.m.version} · $note"
        }
        is UpdatePhase.Downloading -> {
            val mb = { b: Long -> "%.1f".format(b / 1e6) }
            if (phase.total > 0) {
                val pct = (phase.done * 100 / phase.total).coerceIn(0, 100)
                if (s.isEn) {
                    "${s.updDownloadingPrefix}${phase.m.version} · $pct% (${mb(phase.done)} / ${mb(phase.total)} MB)"
                } else {
                    "${s.updDownloadingPrefix}${phase.m.version} · $pct%（${mb(phase.done)} / ${mb(phase.total)} MB）"
                }
            } else {
                if (s.isEn) {
                    "${s.updDownloadingPrefix}${phase.m.version} (${mb(phase.done)} MB)…"
                } else {
                    "${s.updDownloadingPrefix}${phase.m.version}（${mb(phase.done)} MB）…"
                }
            }
        }
        is UpdatePhase.Ready -> "v${phase.m.version}${s.updReadySuffix}"
        is UpdatePhase.Failed -> "${s.updFailedPrefix}${phase.message}"
    }

    SettingsRow(
        title = "Remote Control",
        subtitle = subtitle,
        subtitleColor = if (phase is UpdatePhase.Failed) c.redText else c.label2,
        onClick = onOpenReleaseNotes,
    ) {
        when (phase) {
            UpdatePhase.Idle -> LiquidRowPillButton(
                text = s.updCheckBtn,
                onClick = onCheck,
            )
            UpdatePhase.Checking -> LiquidRowPillButton(
                text = s.updCheckingBtn,
                enabled = false,
                onClick = {},
            )
            UpdatePhase.UpToDate, is UpdatePhase.Upstream -> LiquidRowPillButton(
                text = s.updRecheckBtn,
                onClick = onCheck,
            )
            is UpdatePhase.Available -> LiquidRowPillButton(
                text = s.updNowBtn,
                style = PillButtonStyle.Primary,
                onClick = onUpdateNow,
            )
            is UpdatePhase.Downloading -> if (phase.cancelling) {
                LiquidRowPillButton(
                    text = if (s.isEn) "Cancelling…" else "取消中…",
                    enabled = false,
                    onClick = {},
                )
            } else {
                LiquidRowPillButton(
                    text = s.cancel,
                    onClick = onCancel,
                )
            }
            is UpdatePhase.Ready -> LiquidRowPillButton(
                text = s.updInstallBtn,
                style = PillButtonStyle.Primary,
                onClick = onInstall,
            )
            is UpdatePhase.Failed -> LiquidRowPillButton(
                text = s.retry,
                onClick = onRetry,
            )
        }
    }
}
