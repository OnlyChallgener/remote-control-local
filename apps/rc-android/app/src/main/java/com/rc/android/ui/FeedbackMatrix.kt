package com.rc.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.model.FeedbackPrefs
import com.rc.android.model.HapticLevel

private val COL_RIPPLE_W = 48.dp
private val COL_HOLD_W = 58.dp
private val COL_HAPTIC_W = 54.dp

@Composable
internal fun FeedbackMatrix(
    prefs: FeedbackPrefs,
    onUpdate: ((FeedbackPrefs) -> FeedbackPrefs) -> Unit,
    onReset: () -> Unit,
    darkOverlay: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val c = RcThemeColors.current
    val sepColor = if (darkOverlay) Color(0x1CFFFFFF) else c.separator
    val hPad = if (darkOverlay) 2.dp else 14.dp
    Column(modifier = modifier.fillMaxWidth()) {
        FeedbackMatrixTable(
            prefs = prefs,
            onUpdate = onUpdate,
            darkOverlay = darkOverlay,
        )
        MatrixDivider(sepColor, hPad)
        FeedbackWheelToggles(
            prefs = prefs,
            onUpdate = onUpdate,
            darkOverlay = darkOverlay,
        )
        Spacer(Modifier.height(8.dp))
        FeedbackMatrixFooter(
            prefs = prefs,
            onReset = onReset,
            darkOverlay = darkOverlay,
        )
    }
}

@Composable
internal fun FeedbackWheelToggles(
    prefs: FeedbackPrefs,
    onUpdate: ((FeedbackPrefs) -> FeedbackPrefs) -> Unit,
    darkOverlay: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val s = RcL10n.current
    val c = RcThemeColors.current
    val sepColor = if (darkOverlay) Color(0x1CFFFFFF) else c.separator
    val hPad = if (darkOverlay) 2.dp else 14.dp

    Column(modifier = modifier.fillMaxWidth()) {
        FeedbackWheelToggleRow(
            title = s.fbScrollWheelTitle,
            subtitle = s.fbScrollWheelSubtitle,
            enabled = prefs.showScrollWheel,
            onToggle = { onUpdate { it.copy(showScrollWheel = !it.showScrollWheel) } },
            darkOverlay = darkOverlay,
            horizontalPadding = hPad,
        )
        MatrixDivider(sepColor, hPad)
        FeedbackWheelToggleRow(
            title = s.fbPanWheelTitle,
            subtitle = s.fbPanWheelSubtitle,
            enabled = prefs.showPanWheel,
            onToggle = { onUpdate { it.copy(showPanWheel = !it.showPanWheel) } },
            darkOverlay = darkOverlay,
            horizontalPadding = hPad,
        )
        MatrixDivider(sepColor, hPad)
        FeedbackWheelToggleRow(
            title = s.fbThreeFingerAutoImeTitle,
            subtitle = s.fbThreeFingerAutoImeSubtitle,
            enabled = prefs.threeFingerAutoIme,
            onToggle = { onUpdate { it.copy(threeFingerAutoIme = !it.threeFingerAutoIme) } },
            darkOverlay = darkOverlay,
            horizontalPadding = hPad,
        )
        MatrixDivider(sepColor, hPad)
        FeedbackWheelToggleRow(
            title = s.fbTapTextAutoImeTitle,
            subtitle = s.fbTapTextAutoImeSubtitle,
            enabled = prefs.tapTextAutoIme,
            onToggle = { onUpdate { it.copy(tapTextAutoIme = !it.tapTextAutoIme) } },
            darkOverlay = darkOverlay,
            horizontalPadding = hPad,
        )
    }
}

@Composable
private fun FeedbackWheelToggleRow(
    title: String,
    subtitle: String,
    enabled: Boolean,
    onToggle: () -> Unit,
    darkOverlay: Boolean,
    horizontalPadding: androidx.compose.ui.unit.Dp,
) {
    val c = RcThemeColors.current
    val titleColor = if (darkOverlay) Color(0xF0F5F5F7) else c.label
    val subtitleColor = if (darkOverlay) Color(0x80EBEBF5) else c.label3

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .padding(horizontal = horizontalPadding, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(
                text = title,
                color = titleColor,
                fontSize = if (darkOverlay) 12.5.sp else 13.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = subtitle,
                color = subtitleColor,
                fontSize = 11.5.sp,
                lineHeight = 15.sp,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Box(modifier = Modifier.width(COL_HAPTIC_W), contentAlignment = Alignment.Center) {
            VisualTogglePill(
                enabled = enabled,
                darkOverlay = darkOverlay,
                onClick = onToggle,
            )
        }
    }
}

@Composable
internal fun FeedbackMatrixTable(
    prefs: FeedbackPrefs,
    onUpdate: ((FeedbackPrefs) -> FeedbackPrefs) -> Unit,
    darkOverlay: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val s = RcL10n.current
    val c = RcThemeColors.current
    val headerColor = if (darkOverlay) Color(0x8AEBEBF5) else c.label3
    val sepColor = if (darkOverlay) Color(0x1CFFFFFF) else c.separator
    val hPad = if (darkOverlay) 2.dp else 14.dp

    Column(modifier = modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = hPad, vertical = 9.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp),
        ) {
            Text(
                text = s.fbColMode,
                color = headerColor,
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            HeaderCell(s.fbColRipple, headerColor, Modifier.width(COL_RIPPLE_W))
            HeaderCell(s.fbColHoldRing, headerColor, Modifier.width(COL_HOLD_W))
            HeaderCell(s.fbColHaptic, headerColor, Modifier.width(COL_HAPTIC_W))
        }

        MatrixDivider(sepColor, hPad)
        FeedbackMatrixRow(
            label = s.fbRowTrackpad,
            ripple = prefs.trackpadRipple,
            onToggleRipple = { onUpdate { it.copy(trackpadRipple = !it.trackpadRipple) } },
            holdRing = prefs.trackpadHoldRing,
            onToggleHoldRing = { onUpdate { it.copy(trackpadHoldRing = !it.trackpadHoldRing) } },
            haptic = prefs.trackpadHaptic,
            onChangeHaptic = { next -> onUpdate { it.copy(trackpadHaptic = next(it.trackpadHaptic)) } },
            darkOverlay = darkOverlay,
            horizontalPadding = hPad,
        )

        MatrixDivider(sepColor, hPad)
        FeedbackMatrixRow(
            label = s.fbRowDirect,
            ripple = prefs.directRipple,
            onToggleRipple = { onUpdate { it.copy(directRipple = !it.directRipple) } },
            holdRing = prefs.directHoldRing,
            onToggleHoldRing = { onUpdate { it.copy(directHoldRing = !it.directHoldRing) } },
            haptic = prefs.directHaptic,
            onChangeHaptic = { next -> onUpdate { it.copy(directHaptic = next(it.directHaptic)) } },
            darkOverlay = darkOverlay,
            horizontalPadding = hPad,
        )

        MatrixDivider(sepColor, hPad)
        FeedbackMatrixRow(
            label = s.fbRowNative,
            ripple = null,
            onToggleRipple = null,
            holdRing = null,
            onToggleHoldRing = null,
            haptic = prefs.nativeTouchHaptic,
            onChangeHaptic = { next -> onUpdate { it.copy(nativeTouchHaptic = next(it.nativeTouchHaptic)) } },
            darkOverlay = darkOverlay,
            horizontalPadding = hPad,
        )

        MatrixDivider(sepColor, hPad)
        FeedbackMatrixRow(
            label = s.fbRowKeysWheel,
            ripple = null,
            onToggleRipple = null,
            holdRing = null,
            onToggleHoldRing = null,
            haptic = prefs.keyboardWheelHaptic,
            onChangeHaptic = { next -> onUpdate { it.copy(keyboardWheelHaptic = next(it.keyboardWheelHaptic)) } },
            darkOverlay = darkOverlay,
            horizontalPadding = hPad,
        )

        MatrixDivider(sepColor, hPad)
        FeedbackMatrixRow(
            label = s.fbRowUi,
            ripple = null,
            onToggleRipple = null,
            holdRing = null,
            onToggleHoldRing = null,
            haptic = prefs.uiHaptic,
            onChangeHaptic = { next -> onUpdate { it.copy(uiHaptic = next(it.uiHaptic)) } },
            darkOverlay = darkOverlay,
            horizontalPadding = hPad,
        )
    }
}

@Composable
internal fun FeedbackMatrixFooter(
    prefs: FeedbackPrefs,
    onReset: () -> Unit,
    darkOverlay: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val s = RcL10n.current
    val c = RcThemeColors.current
    val noteColor = if (darkOverlay) Color(0x80EBEBF5) else c.label3
    val warnBg = if (darkOverlay) Color(0x24FFD60A) else c.warn.copy(alpha = 0.14f)
    val warnBorder = if (darkOverlay) Color(0x47FFD60A) else c.warn.copy(alpha = 0.35f)
    val warnText = if (darkOverlay) Color(0xFFFFD60A) else c.warnText
    val resetBg = if (darkOverlay) Color(0x1EFFFFFF) else c.bgField
    val resetBorder = if (darkOverlay) Color(0x2EFFFFFF) else c.separator
    val resetText = if (darkOverlay) Color(0xE6F5F5F7) else c.label

    Column(
        modifier = modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        AnimatedVisibility(
            visible = prefs.hasHoldCueWarning(),
            enter = fadeIn(tween(150)) + expandVertically(tween(160)),
            exit = fadeOut(tween(120)) + shrinkVertically(tween(140)),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(warnBg)
                    .border(0.75.dp, warnBorder, RoundedCornerShape(10.dp))
                    .padding(horizontal = 10.dp, vertical = 7.dp),
            ) {
                Text(
                    text = s.fbHoldCueWarning,
                    color = warnText,
                    fontSize = 11.5.sp,
                    lineHeight = 16.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = s.fbNativeNote,
                color = noteColor,
                fontSize = 11.5.sp,
                lineHeight = 16.sp,
                modifier = Modifier.weight(1f),
            )
            if (prefs != FeedbackPrefs()) {
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(resetBg)
                        .border(0.75.dp, resetBorder, RoundedCornerShape(999.dp))
                        .liquidPress(pressedScale = 0.93f, onClick = onReset)
                        .padding(horizontal = 10.dp, vertical = 5.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = s.fbResetDefault,
                        color = resetText,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

@Composable
private fun HeaderCell(
    text: String,
    color: Color,
    modifier: Modifier,
) {
    Text(
        text = text,
        color = color,
        fontSize = 11.5.sp,
        fontWeight = FontWeight.Medium,
        textAlign = TextAlign.Center,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = modifier,
    )
}

@Composable
private fun MatrixDivider(color: Color, horizontalPadding: androidx.compose.ui.unit.Dp) {
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = horizontalPadding)
            .height(0.5.dp)
            .background(color),
    )
}

@Composable
private fun FeedbackMatrixRow(
    label: String,
    ripple: Boolean?,
    onToggleRipple: (() -> Unit)?,
    holdRing: Boolean?,
    onToggleHoldRing: (() -> Unit)?,
    haptic: HapticLevel,
    onChangeHaptic: ((HapticLevel) -> HapticLevel) -> Unit,
    darkOverlay: Boolean,
    horizontalPadding: androidx.compose.ui.unit.Dp,
) {
    val c = RcThemeColors.current
    val labelColor = if (darkOverlay) Color(0xF0F5F5F7) else c.label
    val dashColor = if (darkOverlay) Color(0x47EBEBF5) else c.label3

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 42.dp)
            .padding(horizontal = horizontalPadding, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        Text(
            text = label,
            color = labelColor,
            fontSize = if (darkOverlay) 12.5.sp else 13.5.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        Box(modifier = Modifier.width(COL_RIPPLE_W), contentAlignment = Alignment.Center) {
            if (ripple != null && onToggleRipple != null) {
                VisualTogglePill(
                    enabled = ripple,
                    darkOverlay = darkOverlay,
                    onClick = onToggleRipple,
                )
            } else {
                Text(text = "—", color = dashColor, fontSize = 12.sp)
            }
        }
        Box(modifier = Modifier.width(COL_HOLD_W), contentAlignment = Alignment.Center) {
            if (holdRing != null && onToggleHoldRing != null) {
                VisualTogglePill(
                    enabled = holdRing,
                    darkOverlay = darkOverlay,
                    onClick = onToggleHoldRing,
                )
            } else {
                Text(text = "—", color = dashColor, fontSize = 12.sp)
            }
        }
        Box(modifier = Modifier.width(COL_HAPTIC_W), contentAlignment = Alignment.Center) {
            HapticLevelPill(
                level = haptic,
                darkOverlay = darkOverlay,
                onChange = onChangeHaptic,
            )
        }
    }
}

@Composable
private fun VisualTogglePill(
    enabled: Boolean,
    darkOverlay: Boolean,
    onClick: () -> Unit,
) {
    val s = RcL10n.current
    val c = RcThemeColors.current
    val targetBg = when {
        enabled && darkOverlay -> Color(0xE8FFFFFF)
        enabled -> c.accent
        darkOverlay -> Color(0x12FFFFFF)
        else -> c.bgField
    }
    val targetText = when {
        enabled && darkOverlay -> Color(0xFF141519)
        enabled -> c.onPrimary
        darkOverlay -> Color(0x73EBEBF5)
        else -> c.label3
    }
    val targetBorder = when {
        enabled -> Color.Transparent
        darkOverlay -> Color(0x29FFFFFF)
        else -> c.separator
    }
    val bg by animateColorAsState(targetBg, tween(140), label = "fbToggleBg")
    val fg by animateColorAsState(targetText, tween(140), label = "fbToggleFg")
    val border by animateColorAsState(targetBorder, tween(140), label = "fbToggleBorder")

    Box(
        modifier = Modifier
            .fillMaxWidth()
            .height(26.dp)
            .clip(RoundedCornerShape(999.dp))
            .background(bg)
            .border(0.75.dp, border, RoundedCornerShape(999.dp))
            .liquidPress(pressedScale = 0.92f, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = if (enabled) s.fbToggleOn else s.fbToggleOff,
            color = fg,
            fontSize = 11.5.sp,
            fontWeight = if (enabled) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
        )
    }
}

@Composable
private fun HapticLevelPill(
    level: HapticLevel,
    darkOverlay: Boolean,
    onChange: ((HapticLevel) -> HapticLevel) -> Unit,
) {
    val s = RcL10n.current
    val c = RcThemeColors.current
    val context = LocalContext.current
    val label = when (level) {
        HapticLevel.OFF -> s.fbHapticOff
        HapticLevel.LIGHT -> s.fbHapticLight
        HapticLevel.MEDIUM -> s.fbHapticMedium
        HapticLevel.STRONG -> s.fbHapticStrong
    }
    val targetBg = when (level) {
        HapticLevel.OFF -> if (darkOverlay) Color(0x12FFFFFF) else c.bgField
        HapticLevel.LIGHT -> if (darkOverlay) Color(0x2BFFFFFF) else c.accent.copy(alpha = 0.14f)
        HapticLevel.MEDIUM -> if (darkOverlay) Color(0x52FFFFFF) else c.accent.copy(alpha = 0.28f)
        HapticLevel.STRONG -> if (darkOverlay) Color(0xE8FFFFFF) else c.accent
    }
    val targetText = when (level) {
        HapticLevel.OFF -> if (darkOverlay) Color(0x73EBEBF5) else c.label3
        HapticLevel.LIGHT -> if (darkOverlay) Color(0xDCF5F5F7) else c.label
        HapticLevel.MEDIUM -> if (darkOverlay) Color.White else c.label
        HapticLevel.STRONG -> if (darkOverlay) Color(0xFF141519) else c.onPrimary
    }
    val targetBorder = when (level) {
        HapticLevel.OFF -> if (darkOverlay) Color(0x29FFFFFF) else c.separator
        HapticLevel.LIGHT -> if (darkOverlay) Color(0x3DFFFFFF) else c.accent.copy(alpha = 0.24f)
        HapticLevel.MEDIUM -> if (darkOverlay) Color(0x66FFFFFF) else c.accent.copy(alpha = 0.42f)
        HapticLevel.STRONG -> Color.Transparent
    }
    val bg by animateColorAsState(targetBg, tween(140), label = "fbHapticBg")
    val fg by animateColorAsState(targetText, tween(140), label = "fbHapticFg")
    val border by animateColorAsState(targetBorder, tween(140), label = "fbHapticBorder")

    Box(
        modifier = Modifier
            .fillMaxWidth()
            .height(26.dp)
            .clip(RoundedCornerShape(999.dp))
            .background(bg)
            .border(0.75.dp, border, RoundedCornerShape(999.dp))
            .liquidPress(pressedScale = 0.92f, haptic = false) {
                // The state update may retry. Preview only the final level, once.
                var next = HapticLevel.OFF
                onChange { current ->
                    next = current.next()
                    next
                }
                if (next != HapticLevel.OFF) {
                    previewTouchHaptic(context, next)
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = fg,
            fontSize = 11.5.sp,
            fontWeight = if (level == HapticLevel.OFF) FontWeight.Medium else FontWeight.SemiBold,
            maxLines = 1,
        )
    }
}
