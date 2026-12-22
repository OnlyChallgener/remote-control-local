package com.rc.android.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.ChevronRight
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Visibility
import androidx.compose.material.icons.rounded.VisibilityOff
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.model.DeviceItem
import com.rc.android.state.UnlockVaultMeta

private val NoFontPadding = PlatformTextStyle(includeFontPadding = false)

@Composable
fun AutoUnlockExpandedContent(
    devices: List<DeviceItem>,
    vaultMeta: Map<String, UnlockVaultMeta>,
    en: Boolean,
    onSave: (hostId: String, secret: String, isPin: Boolean, auto: Boolean) -> Boolean,
    onSetAuto: (hostId: String, auto: Boolean) -> Unit,
    onClear: (hostId: String) -> Unit,
) {
    val c = RcThemeColors.current
    val targetDevices = remember(devices) {
        devices.filter { it.remembered && it.form != "phone" && it.form != "tablet" }
    }
    var sheetDeviceId by remember { mutableStateOf<String?>(null) }
    val activeDevice = remember(targetDevices, sheetDeviceId) {
        targetDevices.firstOrNull { it.id == sheetDeviceId }
    }

    Column(modifier = Modifier.fillMaxWidth()) {
        if (targetDevices.isEmpty()) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 18.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = if (en) "No paired computers" else "暂无已配对电脑",
                    color = c.label2,
                    style = TextStyle(
                        fontSize = 12.5.sp,
                        textAlign = TextAlign.Center,
                        platformStyle = NoFontPadding,
                    ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        } else {
            targetDevices.forEachIndexed { index, dev ->
                if (index > 0) {
                    HairlineDivider(Modifier.padding(start = 16.dp))
                }
                val meta = vaultMeta[dev.id]
                AutoUnlockDeviceRow(
                    device = dev,
                    meta = meta,
                    en = en,
                    onClick = { sheetDeviceId = dev.id },
                    onSetAuto = { auto -> onSetAuto(dev.id, auto) },
                )
            }
        }
    }

    if (activeDevice != null) {
        AutoUnlockCredentialSheet(
            device = activeDevice,
            existingMeta = vaultMeta[activeDevice.id],
            en = en,
            onDismiss = { sheetDeviceId = null },
            onSave = { secret, isPin, auto -> onSave(activeDevice.id, secret, isPin, auto) },
            onClear = { onClear(activeDevice.id) },
        )
    }
}

@Composable
private fun AutoUnlockDeviceRow(
    device: DeviceItem,
    meta: UnlockVaultMeta?,
    en: Boolean,
    onClick: () -> Unit,
    onSetAuto: (Boolean) -> Unit,
) {
    val c = RcThemeColors.current
    val subtitle = if (meta != null) {
        val kind = if (meta.isPin) "PIN" else if (en) "Password" else "密码"
        val mode = if (meta.auto) {
            if (en) "Auto on connect" else "自动解锁"
        } else {
            if (en) "Manual only" else "仅手动"
        }
        "$kind · $mode"
    } else {
        if (en) "Not configured" else "未配置"
    }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .liquidPress(pressedScale = 0.985f, onClick = onClick)
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(3.dp),
        ) {
            Text(
                text = device.name,
                color = c.label,
                style = TextStyle(
                    fontSize = 14.5.sp,
                    fontWeight = FontWeight.Medium,
                    platformStyle = NoFontPadding,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = subtitle,
                color = c.label2,
                style = TextStyle(
                    fontSize = 12.5.sp,
                    platformStyle = NoFontPadding,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }

        Spacer(Modifier.width(12.dp))

        if (meta != null) {
            RcSwitch(
                checked = meta.auto,
                onCheckedChange = onSetAuto,
                darkOverlay = false,
            )
        } else {
            Icon(
                imageVector = Icons.Rounded.ChevronRight,
                contentDescription = null,
                tint = c.label3,
                modifier = Modifier.size(18.dp),
            )
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AutoUnlockCredentialSheet(
    device: DeviceItem,
    existingMeta: UnlockVaultMeta?,
    en: Boolean,
    onDismiss: () -> Unit,
    onSave: (secret: String, isPin: Boolean, auto: Boolean) -> Boolean,
    onClear: () -> Unit,
) {
    val c = RcThemeColors.current
    val focusManager = LocalFocusManager.current
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)

    var secretInput by remember(device.id) { mutableStateOf("") }
    var showSecret by remember(device.id) { mutableStateOf(false) }
    var isPinInput by remember(device.id) { mutableStateOf(existingMeta?.isPin ?: true) }
    var autoInput by remember(device.id) { mutableStateOf(existingMeta?.auto ?: true) }
    var inputFocused by remember(device.id) { mutableStateOf(false) }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        shape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp),
        containerColor = c.sheetBg,
        contentColor = c.label,
        scrimColor = c.sheetBackdrop,
        dragHandle = {
            Box(
                modifier = Modifier
                    .padding(top = 10.dp, bottom = 6.dp)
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
                .imePadding()
                .navigationBarsPadding()
                .padding(horizontal = 20.dp)
                .padding(top = 4.dp, bottom = 20.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    text = device.name,
                    color = c.label,
                    style = TextStyle(
                        fontSize = 17.sp,
                        fontWeight = FontWeight.SemiBold,
                        letterSpacing = (-0.2).sp,
                        platformStyle = NoFontPadding,
                    ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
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

            CredentialKindSegmentedToggle(
                isPin = isPinInput,
                en = en,
                onSelect = { isPinInput = it },
            )

            val fieldShape = RoundedCornerShape(12.dp)
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 46.dp)
                    .clip(fieldShape)
                    .background(c.bgField)
                    .border(
                        width = if (inputFocused) 1.dp else 0.75.dp,
                        color = if (inputFocused) c.accent.copy(alpha = 0.55f) else c.chipBorder,
                        shape = fieldShape,
                    )
                    .padding(start = 14.dp, end = 8.dp, top = 8.dp, bottom = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    modifier = Modifier.weight(1f),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    if (secretInput.isEmpty()) {
                        Text(
                            text = if (isPinInput) {
                                if (en) "Enter Windows Hello PIN" else "输入 Windows Hello PIN"
                            } else {
                                if (en) "Enter Windows password" else "输入 Windows 登录密码"
                            },
                            color = c.label3,
                            style = TextStyle(
                                fontSize = 14.5.sp,
                                platformStyle = NoFontPadding,
                            ),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    BasicTextField(
                        value = secretInput,
                        onValueChange = { secretInput = it.replace("\n", "") },
                        singleLine = true,
                        visualTransformation = if (showSecret) {
                            VisualTransformation.None
                        } else {
                            PasswordVisualTransformation()
                        },
                        keyboardOptions = KeyboardOptions(
                            keyboardType = if (isPinInput) KeyboardType.NumberPassword else KeyboardType.Password,
                            imeAction = ImeAction.Done,
                        ),
                        keyboardActions = KeyboardActions(onDone = { focusManager.clearFocus() }),
                        textStyle = TextStyle(
                            color = c.label,
                            fontSize = 14.5.sp,
                            platformStyle = NoFontPadding,
                        ),
                        cursorBrush = SolidColor(c.accent),
                        modifier = Modifier
                            .fillMaxWidth()
                            .onFocusChanged { inputFocused = it.isFocused },
                    )
                }

                Box(
                    modifier = Modifier
                        .size(32.dp)
                        .clip(CircleShape)
                        .liquidPress(pressedScale = 0.9f) { showSecret = !showSecret },
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = if (showSecret) Icons.Rounded.VisibilityOff else Icons.Rounded.Visibility,
                        contentDescription = if (showSecret) {
                            if (en) "Hide" else "隐藏"
                        } else {
                            if (en) "Show" else "显示"
                        },
                        tint = c.label2,
                        modifier = Modifier.size(18.dp),
                    )
                }
            }

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 40.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text(
                    text = if (en) "Auto-unlock on connect" else "连入时自动解锁",
                    color = c.label,
                    style = TextStyle(
                        fontSize = 14.5.sp,
                        fontWeight = FontWeight.Medium,
                        platformStyle = NoFontPadding,
                    ),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                RcSwitch(
                    checked = autoInput,
                    onCheckedChange = { autoInput = it },
                    darkOverlay = false,
                )
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                if (existingMeta != null) {
                    LiquidRowPillButton(
                        text = if (en) "Clear" else "清除",
                        style = PillButtonStyle.Danger,
                        onClick = {
                            focusManager.clearFocus()
                            onClear()
                            onDismiss()
                        },
                    )
                }
                Spacer(Modifier.weight(1f))
                LiquidRowPillButton(
                    text = if (en) "Save" else "保存",
                    style = PillButtonStyle.Primary,
                    enabled = secretInput.isNotEmpty(),
                    onClick = {
                        focusManager.clearFocus()
                        val ok = onSave(secretInput, isPinInput, autoInput)
                        if (ok) {
                            onDismiss()
                        }
                    },
                )
            }

            Text(
                text = if (en) {
                    "Encrypted locally in Android Keystore. Never uploaded."
                } else {
                    "仅经 Android Keystore 本地加密存储，绝不上传。"
                },
                color = c.label3,
                style = TextStyle(
                    fontSize = 11.5.sp,
                    platformStyle = NoFontPadding,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun CredentialKindSegmentedToggle(
    isPin: Boolean,
    en: Boolean,
    onSelect: (Boolean) -> Unit,
) {
    val c = RcThemeColors.current
    val pillShape = CircleShape

    BoxWithConstraints(
        modifier = Modifier
            .fillMaxWidth()
            .height(36.dp)
            .clip(pillShape)
            .background(c.segTrack)
            .padding(3.dp),
    ) {
        val halfWidth = maxWidth / 2
        val thumbOffset by animateDpAsState(
            targetValue = if (isPin) 0.dp else halfWidth,
            animationSpec = spring(dampingRatio = 0.72f, stiffness = 460f),
            label = "credSegThumb",
        )

        Box(
            modifier = Modifier
                .offset(x = thumbOffset)
                .width(halfWidth)
                .fillMaxHeight()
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
                .border(0.5.dp, c.segThumbBorder, pillShape),
        )

        Row(
            modifier = Modifier.fillMaxSize(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            listOf(true to "PIN", false to (if (en) "Password" else "密码")).forEach { (pinFlag, label) ->
                val selected = isPin == pinFlag
                val textColor by animateColorAsState(
                    targetValue = if (selected) c.label else c.label2,
                    animationSpec = tween(180),
                    label = "credSegText",
                )
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxHeight()
                        .clip(pillShape)
                        .liquidPress(
                            pressedScale = 0.96f,
                            haptic = !selected,
                        ) {
                            if (!selected) onSelect(pinFlag)
                        },
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = label,
                        color = textColor,
                        style = TextStyle(
                            fontSize = 13.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                            platformStyle = NoFontPadding,
                        ),
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}
