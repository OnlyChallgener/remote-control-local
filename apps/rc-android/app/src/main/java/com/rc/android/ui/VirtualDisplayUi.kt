package com.rc.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.DesktopWindows
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.model.MAX_VIRTUAL_DISPLAYS
import com.rc.android.model.RcUiState
import com.rc.android.model.PhoneDisplaySpec
import com.rc.android.model.VDRIVER_FAILED
import com.rc.android.model.VDRIVER_INSTALLED
import com.rc.android.model.VDRIVER_INSTALLING
import com.rc.android.model.VdisplayPref

private data class P2ResPreset(
    val labelZh: String,
    val labelEn: String,
    val width: Int,
    val height: Int,
)

private val P2ResPresets = listOf(
    P2ResPreset("720p", "720p", 1280, 720),
    P2ResPreset("1080p", "1080p", 1920, 1080),
    P2ResPreset("2K", "2K", 2560, 1440),
    P2ResPreset("4K", "4K", 3840, 2160),
    P2ResPreset("手机竖", "Phone", 1080, 2340),
)

private val P2HzPresets = listOf(60, 90, 120, 144)

private fun isP2VdisplaySpecValid(width: Int, height: Int, hz: Int): Boolean {
    val hi = maxOf(width, height)
    val lo = minOf(width, height)
    return hi in 1280..3840 && lo in 720..2160 && hz in 60..240
}

@Composable
fun NoDisplayHintContent(
    vdriverStatus: Int,
    vdriverError: String,
    compact: Boolean = false,
    onInstallDriver: () -> Unit,
    onOpenCreate: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(if (compact) 8.dp else 12.dp),
        modifier = Modifier.padding(horizontal = 20.dp),
    ) {
        Icon(
            imageVector = Icons.Rounded.DesktopWindows,
            contentDescription = null,
            tint = Color(0xCCFFFFFF),
            modifier = Modifier.size(if (compact) 26.dp else 34.dp),
        )
        when (vdriverStatus) {
            VDRIVER_INSTALLING -> {
                Text(
                    text = s.vdInstallingDriver,
                    color = Color.White,
                    fontSize = if (compact) 13.sp else 14.5.sp,
                    fontWeight = FontWeight.Medium,
                )
                Text(
                    text = if (s.isEn) "You can create a virtual display once installed" else "安装完成后可立即新建虚拟屏",
                    color = Color(0x99FFFFFF),
                    fontSize = 12.sp,
                )
            }
            VDRIVER_FAILED -> {
                Text(
                    text = if (vdriverError.isNotEmpty()) {
                        if (s.isEn) "${s.vdDriverFailed}: $vdriverError" else "${s.vdDriverFailed}：$vdriverError"
                    } else {
                        s.vdDriverFailed
                    },
                    color = c.red,
                    fontSize = if (compact) 12.5.sp else 14.sp,
                    fontWeight = FontWeight.Medium,
                )
                GlassPillActionButton(
                    label = if (s.isEn) "Retry Install" else "重试安装",
                    accent = true,
                    onClick = onInstallDriver,
                )
            }
            VDRIVER_INSTALLED -> {
                Text(
                    text = s.vdNoDisplayTitle,
                    color = Color.White,
                    fontSize = if (compact) 13.sp else 15.sp,
                    fontWeight = FontWeight.Medium,
                )
                GlassPillActionButton(
                    label = s.createVirtualDisplay,
                    accent = true,
                    onClick = onOpenCreate,
                )
            }
            else -> {
                Text(
                    text = s.vdNoDriverTitle,
                    color = Color.White,
                    fontSize = if (compact) 12.5.sp else 14.5.sp,
                    fontWeight = FontWeight.Medium,
                )
                GlassPillActionButton(
                    label = s.vdInstallDriverBtn,
                    accent = true,
                    onClick = onInstallDriver,
                )
            }
        }
    }
}

@Composable
private fun GlassPillActionButton(
    label: String,
    accent: Boolean = false,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    Box(
        modifier = Modifier
            .alpha(if (enabled) 1f else 0.45f)
            .clip(RoundedCornerShape(999.dp))
            .background(if (accent) RcInk.accent else Color(0x30FFFFFF))
            .border(
                width = 0.6.dp,
                color = if (accent) Color(0x55FFFFFF) else Color(0x33FFFFFF),
                shape = RoundedCornerShape(999.dp),
            )
            .liquidPress(enabled = enabled, pressedScale = 0.94f, onClick = onClick)
            .padding(horizontal = 16.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = if (accent) RcInk.onAccent else Color.White,
            fontSize = 13.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
        )
    }
}

@Composable
fun CreateVirtualDisplayOverlay(
    visible: Boolean,
    forNoDisplay: Boolean,
    vdriverStatus: Int,
    vdriverError: String,
    virtualCount: Int,
    phoneSpec: PhoneDisplaySpec,
    pref: VdisplayPref,
    onDismiss: () -> Unit,
    onInstallDriver: () -> Unit,
    onCreate: (autoMode: Boolean, width: Int, height: Int, hz: Int) -> Unit,
) {
    AnimatedVisibility(
        visible = visible,
        enter = fadeIn(tween(150)) + scaleIn(initialScale = 0.94f),
        exit = fadeOut(tween(120)) + scaleOut(targetScale = 0.95f),
    ) {
        val c = RcThemeColors.current
        val s = RcL10n.current
        var autoMode by remember(visible, pref.autoMode) { mutableStateOf(pref.autoMode) }
        var widthText by remember(visible, pref.customW) {
            mutableStateOf(pref.customW.coerceIn(720, 3840).toString())
        }
        var heightText by remember(visible, pref.customH) {
            mutableStateOf(pref.customH.coerceIn(720, 3840).toString())
        }
        var hzText by remember(visible, pref.customHz) {
            mutableStateOf(pref.customHz.coerceIn(60, 240).toString())
        }
        var hzCustomMode by remember(visible, pref.customHz) {
            mutableStateOf(pref.customHz !in P2HzPresets)
        }
        var validationError by remember(visible) { mutableStateOf<String?>(null) }

        LaunchedEffect(visible, pref.autoMode, pref.customW, pref.customH, pref.customHz) {
            if (visible) {
                autoMode = pref.autoMode
                widthText = pref.customW.coerceIn(720, 3840).toString()
                heightText = pref.customH.coerceIn(720, 3840).toString()
                hzText = pref.customHz.coerceIn(60, 240).toString()
                hzCustomMode = pref.customHz !in P2HzPresets
                validationError = null
            }
        }

        val parsedW = widthText.toIntOrNull()
        val parsedH = heightText.toIntOrNull()
        val parsedHz = hzText.toIntOrNull()
        val customValid = parsedW != null && parsedH != null && parsedHz != null &&
            isP2VdisplaySpecValid(parsedW, parsedH, parsedHz)
        val atLimit = virtualCount >= MAX_VIRTUAL_DISPLAYS

        val resSelectedIndex = P2ResPresets.indexOfFirst { it.width == parsedW && it.height == parsedH }
        val isHzPreset = !hzCustomMode && parsedHz != null && parsedHz in P2HzPresets
        val hzSelectedIndex = if (isHzPreset) P2HzPresets.indexOf(parsedHz) else P2HzPresets.size

        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color(0x88000000))
                .imePadding()
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = onDismiss,
                )
                .padding(horizontal = 14.dp, vertical = 20.dp),
            contentAlignment = Alignment.Center,
        ) {
            FloatingGlass(
                cornerRadius = 28.dp,
                darkOverlay = true,
                elevation = 24.dp,
                modifier = Modifier
                    .widthIn(max = 356.dp)
                    .fillMaxWidth()
                    .heightIn(max = 580.dp)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClick = {},
                    ),
            ) {
                Column(
                    modifier = Modifier
                        .background(Color(0xE618191D))
                        .border(
                            width = 0.85.dp,
                            color = Color(0x24FFFFFF),
                            shape = RoundedCornerShape(28.dp),
                        )
                        .verticalScroll(rememberScrollState())
                        .padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    // Header: ‹ 返回 pill + title
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Box(
                                modifier = Modifier
                                    .height(26.dp)
                                    .clip(CircleShape)
                                    .background(Color(0x1AFFFFFF))
                                    .border(0.75.dp, Color(0x1AFFFFFF), CircleShape)
                                    .liquidPress(pressedScale = 0.94f, onClick = onDismiss)
                                    .padding(start = 8.dp, end = 10.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text = if (s.isEn) "‹ Back" else "‹ 返回",
                                    color = Color.White,
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                )
                            }
                            Text(
                                text = if (forNoDisplay) {
                                    s.vdNoDisplayTitle
                                } else if (s.isEn) {
                                    "New Virtual Display"
                                } else {
                                    "新建虚拟屏"
                                },
                                color = Color.White,
                                fontSize = 14.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f),
                            )
                        }
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .height(1.dp)
                                .background(Color(0x17FFFFFF)),
                        )
                    }

                    if (vdriverStatus != VDRIVER_INSTALLED) {
                        // Driver status block (not installed / installing / failed)
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(16.dp))
                                .background(Color(0x14FFFFFF))
                                .border(0.75.dp, Color(0x1AFFFFFF), RoundedCornerShape(16.dp))
                                .padding(14.dp),
                            verticalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            when (vdriverStatus) {
                                VDRIVER_INSTALLING -> {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                                    ) {
                                        CircularProgressIndicator(
                                            color = Color.White,
                                            strokeWidth = 2.dp,
                                            modifier = Modifier.size(16.dp),
                                        )
                                        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                            Text(
                                                text = s.vdInstallingDriver,
                                                color = Color(0xFFF5F5F7),
                                                fontSize = 13.5.sp,
                                                fontWeight = FontWeight.Medium,
                                            )
                                            Text(
                                                text = if (s.isEn) {
                                                    "Administrator permission is required, please wait"
                                                } else {
                                                    "安装需要管理员权限，请稍候"
                                                },
                                                color = Color(0x99EBEBF5),
                                                fontSize = 11.5.sp,
                                            )
                                        }
                                    }
                                }
                                VDRIVER_FAILED -> {
                                    Text(
                                        text = if (vdriverError.isNotEmpty()) {
                                            if (s.isEn) "${s.vdDriverFailed}: $vdriverError" else "${s.vdDriverFailed}：$vdriverError"
                                        } else {
                                            s.vdDriverFailed
                                        },
                                        color = Color(0xFFFF6961),
                                        fontSize = 12.5.sp,
                                        lineHeight = 18.sp,
                                    )
                                    P2ModalPillButton(
                                        label = if (s.isEn) "Retry Install" else "重试安装",
                                        primary = true,
                                        onClick = onInstallDriver,
                                    )
                                }
                                else -> {
                                    Text(
                                        text = if (s.isEn) {
                                            "Virtual display driver is not installed on host. Install remotely?"
                                        } else {
                                            "对方尚未安装虚拟屏驱动，是否远程安装？"
                                        },
                                        color = Color(0xFFF5F5F7),
                                        fontSize = 13.sp,
                                        lineHeight = 19.sp,
                                    )
                                    P2ModalPillButton(
                                        label = s.vdInstallDriverBtn,
                                        primary = true,
                                        onClick = onInstallDriver,
                                    )
                                }
                            }
                        }
                    } else {
                        // Spec segmented bar: 自动（按本机） | 自定义
                        P2ModalSectionLabel(if (s.isEn) "Specification" else "规格")
                        P2LiquidSegmentedBar(
                            labels = if (s.isEn) {
                                listOf("Auto (Match Device)", "Custom")
                            } else {
                                listOf("自动（按本机）", "自定义")
                            },
                            selectedIndex = if (autoMode) 0 else 1,
                            onSelect = { idx ->
                                autoMode = idx == 0
                                validationError = null
                            },
                        )

                        if (autoMode) {
                            Text(
                                text = if (s.isEn) {
                                    "Automatically creates a virtual display matching this device's aspect ratio and refresh rate (${phoneSpec.width}×${phoneSpec.height} · ${phoneSpec.hz} Hz)."
                                } else {
                                    "自动按当前设备屏幕比例与刷新率创建虚拟显示器（${phoneSpec.width}×${phoneSpec.height} · ${phoneSpec.hz} Hz）。"
                                },
                                color = Color(0xA8EBEBF5),
                                fontSize = 12.sp,
                                lineHeight = 18.sp,
                                style = TextStyle(fontFeatureSettings = "tnum"),
                                modifier = Modifier.padding(horizontal = 4.dp, vertical = 2.dp),
                            )
                        } else {
                            // 5 Resolution presets segmented bar
                            P2ModalSectionLabel(if (s.isEn) "Resolution" else "分辨率")
                            P2LiquidSegmentedBar(
                                labels = P2ResPresets.map { if (s.isEn) it.labelEn else it.labelZh },
                                selectedIndex = resSelectedIndex,
                                onSelect = { idx ->
                                    val preset = P2ResPresets[idx]
                                    widthText = preset.width.toString()
                                    heightText = preset.height.toString()
                                    validationError = null
                                },
                            )

                            // Dark pill numeric inputs for 宽 × 高
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                P2PillNumericField(
                                    label = if (s.isEn) "W" else "宽",
                                    value = widthText,
                                    onValueChange = {
                                        widthText = it.filter(Char::isDigit).take(4)
                                        validationError = null
                                    },
                                    modifier = Modifier.weight(1f),
                                )
                                Text(
                                    text = "×",
                                    color = Color(0x73FFFFFF),
                                    fontSize = 12.sp,
                                )
                                P2PillNumericField(
                                    label = if (s.isEn) "H" else "高",
                                    value = heightText,
                                    onValueChange = {
                                        heightText = it.filter(Char::isDigit).take(4)
                                        validationError = null
                                    },
                                    modifier = Modifier.weight(1f),
                                )
                            }

                            // Refresh rate segmented bar: 60 | 90 | 120 | 144 | 自定义
                            P2ModalSectionLabel(if (s.isEn) "Refresh Rate (Hz)" else "刷新率 (Hz)")
                            P2LiquidSegmentedBar(
                                labels = P2HzPresets.map { it.toString() } + (if (s.isEn) "Custom" else "自定义"),
                                selectedIndex = hzSelectedIndex,
                                onSelect = { idx ->
                                    if (idx < P2HzPresets.size) {
                                        hzText = P2HzPresets[idx].toString()
                                        hzCustomMode = false
                                    } else {
                                        hzCustomMode = true
                                    }
                                    validationError = null
                                },
                            )

                            if (!isHzPreset) {
                                P2PillNumericField(
                                    label = if (s.isEn) "Custom Hz (60–240)" else "自定义刷新率 (60–240)",
                                    value = hzText,
                                    trailingUnit = "Hz",
                                    onValueChange = {
                                        hzText = it.filter(Char::isDigit).take(3)
                                        validationError = null
                                    },
                                    modifier = Modifier.fillMaxWidth(),
                                )
                            }

                            Text(
                                text = if (s.isEn) {
                                    "Long side 1280–3840 · Short side 720–2160 (landscape or portrait) · 60–240 Hz"
                                } else {
                                    "长边 1280–3840 · 短边 720–2160（横竖皆可）· 60–240 Hz"
                                },
                                color = Color(0x7AEBEBF5),
                                fontSize = 11.sp,
                                lineHeight = 16.sp,
                                modifier = Modifier.padding(horizontal = 2.dp),
                            )
                        }

                        val errText = validationError ?: if (!autoMode && !customValid) {
                            if (s.isEn) {
                                "Long side must be 1280–3840, short side 720–2160, refresh rate 60–240 Hz"
                            } else {
                                "长边需 1280–3840，短边需 720–2160，刷新率需 60–240 Hz"
                            }
                        } else {
                            null
                        }
                        if (errText != null) {
                            Text(
                                text = errText,
                                color = Color(0xFFFF6961),
                                fontSize = 11.5.sp,
                                lineHeight = 16.sp,
                                modifier = Modifier.padding(horizontal = 2.dp),
                            )
                        }

                        if (atLimit) {
                            Text(
                                text = if (s.isEn) {
                                    "Virtual display limit reached (max $MAX_VIRTUAL_DISPLAYS)"
                                } else {
                                    "虚拟屏已达上限（最多 $MAX_VIRTUAL_DISPLAYS 块）"
                                },
                                color = c.warn,
                                fontSize = 11.5.sp,
                                modifier = Modifier.padding(horizontal = 2.dp),
                            )
                        }

                        // Full-width primary CTA button: 创建虚拟屏
                        val canCreate = !atLimit && (autoMode || customValid)
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(top = 2.dp)
                                .height(42.dp)
                                .alpha(if (canCreate) 1f else 0.45f)
                                .clip(CircleShape)
                                .background(Color(0xFFF5F5F7))
                                .liquidPress(enabled = !atLimit, pressedScale = 0.97f) {
                                    if (autoMode) {
                                        onCreate(true, phoneSpec.width, phoneSpec.height, phoneSpec.hz)
                                    } else if (customValid && parsedW != null && parsedH != null && parsedHz != null) {
                                        val w = (parsedW.coerceIn(720, 3840)) and 1.inv()
                                        val h = (parsedH.coerceIn(720, 3840)) and 1.inv()
                                        val hz = parsedHz.coerceIn(60, 240)
                                        onCreate(false, w, h, hz)
                                    } else {
                                        validationError = if (s.isEn) {
                                            "Long side must be 1280–3840, short side 720–2160, refresh rate 60–240 Hz"
                                        } else {
                                            "长边需 1280–3840，短边需 720–2160，刷新率需 60–240 Hz"
                                        }
                                    }
                                },
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = if (s.isEn) s.vdCreateBtn else "创建虚拟屏",
                                color = Color(0xFF111111),
                                fontSize = 13.5.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }

                        // Bottom driver status card
                        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(top = 2.dp)
                                    .height(1.dp)
                                    .background(Color(0x17FFFFFF)),
                            )
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Column(
                                    modifier = Modifier.weight(1f),
                                    verticalArrangement = Arrangement.spacedBy(2.dp),
                                ) {
                                    Text(
                                        text = if (s.isEn) "Virtual Display Driver" else "虚拟屏驱动",
                                        color = Color(0xFFF5F5F7),
                                        fontSize = 12.5.sp,
                                        fontWeight = FontWeight.Medium,
                                    )
                                    Text(
                                        text = if (s.isEn) {
                                            "Ready to create anytime (max $MAX_VIRTUAL_DISPLAYS)"
                                        } else {
                                            "已就绪，可随时新建（最多 $MAX_VIRTUAL_DISPLAYS 块）"
                                        },
                                        color = Color(0x80EBEBF5),
                                        fontSize = 11.sp,
                                    )
                                }
                                Box(
                                    modifier = Modifier
                                        .height(26.dp)
                                        .clip(CircleShape)
                                        .background(Color(0x2230D158))
                                        .border(0.75.dp, Color(0x5230D158), CircleShape)
                                        .padding(horizontal = 11.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(
                                        text = if (s.isEn) "Ready" else "已就绪",
                                        color = Color(0xFF30D158),
                                        fontSize = 11.5.sp,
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
}

@Composable
private fun P2ModalSectionLabel(text: String) {
    Text(
        text = text,
        color = Color(0x8FEBEBF5),
        fontSize = 11.5.sp,
        fontWeight = FontWeight.Medium,
        modifier = Modifier.padding(horizontal = 2.dp),
    )
}

@Composable
private fun P2ModalPillButton(
    label: String,
    primary: Boolean,
    onClick: () -> Unit,
) {
    Box(
        modifier = Modifier
            .height(28.dp)
            .clip(CircleShape)
            .background(if (primary) Color.White else Color(0x1FFFFFFF))
            .border(
                width = 0.75.dp,
                color = if (primary) Color.White else Color(0x24FFFFFF),
                shape = CircleShape,
            )
            .liquidPress(pressedScale = 0.94f, onClick = onClick)
            .padding(horizontal = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = if (primary) Color(0xFF111111) else Color.White,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
        )
    }
}

@Composable
private fun P2LiquidSegmentedBar(
    labels: List<String>,
    selectedIndex: Int,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier = modifier
            .fillMaxWidth()
            .clip(CircleShape)
            .background(Color(0x13FFFFFF))
            .border(0.75.dp, Color(0x17FFFFFF), CircleShape)
            .padding(3.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        labels.forEachIndexed { idx, label ->
            val selected = idx == selectedIndex
            Box(
                modifier = Modifier
                    .weight(1f)
                    .height(28.dp)
                    .clip(CircleShape)
                    .then(
                        if (selected) {
                            Modifier
                                .background(
                                    Brush.verticalGradient(
                                        listOf(Color(0x42FFFFFF), Color(0x24FFFFFF)),
                                    ),
                                )
                                .border(0.75.dp, Color(0x38FFFFFF), CircleShape)
                        } else {
                            Modifier
                        },
                    )
                    .liquidPress(pressedScale = 0.95f) { onSelect(idx) }
                    .padding(horizontal = 3.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = label,
                    color = if (selected) Color.White else Color(0xADFFFFFF),
                    fontSize = 11.5.sp,
                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    style = TextStyle(fontFeatureSettings = "tnum"),
                )
            }
            if (idx < labels.lastIndex) {
                val showDivider = !selected && (idx + 1 != selectedIndex)
                Box(
                    modifier = Modifier
                        .width(1.dp)
                        .height(14.dp)
                        .background(if (showDivider) Color(0x1FFFFFFF) else Color.Transparent),
                )
            }
        }
    }
}

@Composable
private fun P2PillNumericField(
    label: String,
    value: String,
    onValueChange: (String) -> Unit,
    modifier: Modifier = Modifier,
    trailingUnit: String? = null,
) {
    Row(
        modifier = modifier
            .height(36.dp)
            .clip(CircleShape)
            .background(Color(0x13FFFFFF))
            .border(0.75.dp, Color(0x1CFFFFFF), CircleShape)
            .padding(horizontal = 13.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text(
            text = label,
            color = Color(0x8CEBEBF5),
            fontSize = 11.5.sp,
            maxLines = 1,
        )
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
            textStyle = TextStyle(
                color = Color.White,
                fontSize = 13.sp,
                fontWeight = FontWeight.SemiBold,
                textAlign = TextAlign.End,
                fontFeatureSettings = "tnum",
            ),
            cursorBrush = SolidColor(Color.White),
            modifier = Modifier.weight(1f),
        )
        if (trailingUnit != null) {
            Text(
                text = trailingUnit,
                color = Color(0x8CEBEBF5),
                fontSize = 11.5.sp,
                maxLines = 1,
            )
        }
    }
}

@Composable
internal fun MonitorDpiRow(
    state: RcUiState,
    onSet: (String, Int) -> Unit,
    onToggleRememberMonitorDpi: () -> Unit = {},
    modifier: Modifier = Modifier,
    darkSurface: Boolean = false,
) {
    val monitor = state.dpiMonitor ?: return
    val activeDpi = state.sessionMonitorDpi[monitor.id]
        ?: if (state.vdisplayPref.rememberMonitorDpi) (state.vdisplayPref.monitorDpi[monitor.id] ?: 0) else 0
    val rememberOn = state.vdisplayPref.rememberMonitorDpi
    val c = RcThemeColors.current
    val s = RcL10n.current
    val titleColor = if (darkSurface) Color(0x80EBEBF5) else c.label2
    val chipBg = if (darkSurface) Color(0x1FFFFFFF) else c.segTrack
    val chipText = if (darkSurface) Color.White else c.label
    val activeBg = if (darkSurface) Color.White else c.accent
    val activeText = if (darkSurface) Color(0xFF141519) else c.onPrimary
    val switchTrack = if (rememberOn) {
        if (darkSurface) Color(0xE8FFFFFF) else c.accent
    } else {
        if (darkSurface) Color(0x22FFFFFF) else c.segTrack
    }
    val switchRim = if (rememberOn) Color.Transparent else if (darkSurface) Color(0x2AFFFFFF) else c.label2.copy(alpha = 0.25f)
    val switchKnob = if (rememberOn) {
        if (darkSurface) Color(0xFF18191D) else c.onPrimary
    } else {
        if (darkSurface) Color(0xB8FFFFFF) else c.label2
    }
    Column(modifier = modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = if (s.isEn) "Display scale" else "当前屏缩放",
                color = titleColor,
                fontSize = 11.sp,
            )
            Row(
                modifier = Modifier
                    .clip(RoundedCornerShape(999.dp))
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClick = onToggleRememberMonitorDpi,
                    ),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = if (s.isEn) "Remember" else "记住缩放",
                    color = titleColor,
                    fontSize = 11.sp,
                )
                Box(
                    modifier = Modifier
                        .size(width = 32.dp, height = 18.dp)
                        .clip(CircleShape)
                        .background(switchTrack)
                        .border(0.75.dp, switchRim, CircleShape)
                        .padding(2.dp),
                    contentAlignment = if (rememberOn) Alignment.CenterEnd else Alignment.CenterStart,
                ) {
                    Box(
                        modifier = Modifier
                            .size(14.dp)
                            .clip(CircleShape)
                            .background(switchKnob),
                    )
                }
            }
        }
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(top = 4.dp, bottom = 2.dp),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            for (dpi in listOf(0) + monitor.dpiSteps) {
                val label = if (dpi != 0) "$dpi%" else if (s.isEn) "Restore" else "还原"
                Text(
                    label,
                    fontSize = 12.sp,
                    color = if (dpi == activeDpi) activeText else chipText,
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(if (dpi == activeDpi) activeBg else chipBg)
                        .clickable { onSet(monitor.id, dpi) }
                        .padding(horizontal = 10.dp, vertical = 5.dp),
                )
            }
        }
    }
}
