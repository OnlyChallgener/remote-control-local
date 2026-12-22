package com.rc.android.ui

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.input.*
import kotlinx.coroutines.delay
import java.util.Locale
import kotlin.math.roundToInt

private fun KbmProfile.displayName(s: KbmStrings) = when (id) {
    KBM_BUILTIN_FPS_ID -> s.templateFpsName
    KBM_BUILTIN_MMO_ID -> s.templateMmoName
    else -> name
}

internal fun KbmProfile.canAdjustLookSensitivity() = cameraMode != KbmCameraMode.PASSTHROUGH ||
    layouts.landscape.any { it.type == KbmControlType.LOOK_ORB } ||
    layouts.portrait.any { it.type == KbmControlType.LOOK_ORB }

@Composable
internal fun ControlCenterKbmPage(
    enabled: Boolean,
    activeProfile: KbmProfile,
    profiles: List<KbmProfile>,
    strings: KbmStrings,
    onBack: () -> Unit,
    onToggleEnabled: (Boolean) -> Unit,
    onSelectProfile: (String) -> Unit,
    onOpenManageProfiles: () -> Unit,
    onSetCameraMode: (KbmCameraMode) -> Unit,
    onSetBlankTapMode: (KbmBlankTapMode) -> Unit,
    onSetSensitivity: (Float) -> Unit,
    onSetOpacity: (Float) -> Unit,
    onPreviewOpacity: (Float?) -> Unit = {},
    onOpenEditLayout: () -> Unit,
    hasGyroscope: Boolean = true,
    onSetGyroMode: (KbmGyroMode) -> Unit = {},
    onSetGyroSensitivity: (Float) -> Unit = {},
) = key(activeProfile.id) {
    val lookEdit = rememberSliderEdit(activeProfile.id, onSetSensitivity)
    val opacityEdit = rememberSliderEdit(activeProfile.id) {
        onPreviewOpacity(null)
        onSetOpacity(it)
    }
    DisposableEffect(activeProfile.id) {
        onDispose { onPreviewOpacity(null) }
    }
    val gyroEdit = rememberSliderEdit(activeProfile.id, onSetGyroSensitivity)
    val look = lookEdit.pending ?: activeProfile.sensitivity
    val opacity = opacityEdit.pending ?: activeProfile.opacity
    val gyro = gyroEdit.pending ?: activeProfile.gyroSensitivity
    fun finishEdits() {
        lookEdit.finish()
        opacityEdit.finish()
        gyroEdit.finish()
    }
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        P2SubHeader(strings.title) { finishEdits(); onBack() }
        P2ToggleRow(strings.showToggleTitle, enabled, onToggleEnabled, strings.showToggleSub)
        P2SubHeaderLinkRow(strings.currentProfile, strings.manageProfiles) { finishEdits(); onOpenManageProfiles() }
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            for (p in profiles.sortedBy { it.builtin }) {
                P2PillButton(p.displayName(strings), primary = p.id == activeProfile.id) {
                    if (p.id != activeProfile.id) {
                        lookEdit.close()
                        opacityEdit.close()
                        gyroEdit.close()
                    }
                    onSelectProfile(p.id)
                }
            }
        }
        P2SectionLabel(strings.cameraModeLabel)
        P2SegmentedBar(
            listOf(
                KbmCameraMode.FPS_LOOK.ordinal to strings.cameraFps,
                KbmCameraMode.MMO_BLANK_RMB.ordinal to strings.cameraMmoRmb,
                KbmCameraMode.PASSTHROUGH.ordinal to strings.cameraPassthrough,
            ),
            activeProfile.cameraMode.ordinal, { onSetCameraMode(KbmCameraMode.entries[it]) }, compactText = true,
        )
        if (activeProfile.cameraMode == KbmCameraMode.FPS_LOOK) {
            P2ToggleRow(
                title = strings.blankTapTitle,
                subtitle = strings.blankTapSubtitle,
                checked = activeProfile.blankTapMode == KbmBlankTapMode.LEFT,
                onCheckedChange = {
                    onSetBlankTapMode(if (it) KbmBlankTapMode.LEFT else KbmBlankTapMode.OFF)
                },
            )
        }
        val canLook = activeProfile.canAdjustLookSensitivity()
        val sensitivityRange = KBM_MAX_SENSITIVITY - KBM_MIN_SENSITIVITY
        Box(Modifier.alpha(if (canLook) 1f else 0.45f)) {
            P2GamepadSliderRow(
                strings.sensitivityLabel, String.format(Locale.ROOT, "%.1f×", look),
                (look - KBM_MIN_SENSITIVITY) / sensitivityRange,
                onFractionChange = { if (canLook) lookEdit.preview(KBM_MIN_SENSITIVITY + it * sensitivityRange) },
                onValueChangeFinished = lookEdit::finish,
            )
        }
        val opacityRange = KBM_MAX_OPACITY - KBM_MIN_OPACITY
        P2GamepadSliderRow(
            strings.opacityLabel, "${(opacity * 100).roundToInt()}%",
            (opacity - KBM_MIN_OPACITY) / opacityRange,
            onFractionChange = {
                val next = KBM_MIN_OPACITY + it * opacityRange
                opacityEdit.preview(next)
                onPreviewOpacity(next)
            },
            onValueChangeFinished = opacityEdit::finish,
        )
        P2SectionLabel(strings.gyroModeLabel)
        if (hasGyroscope) {
            P2SegmentedBar(
                listOf(
                    KbmGyroMode.OFF.ordinal to strings.gyroOff,
                    KbmGyroMode.AIM_OR_FIRE.ordinal to strings.gyroAimOrFire,
                    KbmGyroMode.ALWAYS.ordinal to strings.gyroAlways,
                ),
                activeProfile.gyroMode.ordinal,
                { onSetGyroMode(KbmGyroMode.entries[it]) },
                compactText = true,
            )
            if (activeProfile.gyroMode != KbmGyroMode.OFF) {
                val gyroRange = KBM_MAX_GYRO_SENSITIVITY - KBM_MIN_GYRO_SENSITIVITY
                P2GamepadSliderRow(
                    strings.gyroSensitivityLabel,
                    String.format(Locale.ROOT, "%.1f×", gyro),
                    ((gyro - KBM_MIN_GYRO_SENSITIVITY) / gyroRange).coerceIn(0f, 1f),
                    onFractionChange = { gyroEdit.preview(KBM_MIN_GYRO_SENSITIVITY + it * gyroRange) },
                    onValueChangeFinished = gyroEdit::finish,
                )
            }
        } else {
            Text(
                text = strings.gyroUnavailableHint,
                color = Color.White.copy(alpha = 0.45f),
                fontSize = 12.sp,
                modifier = Modifier.padding(horizontal = 4.dp, vertical = 2.dp),
            )
        }
        P2ActionRow(strings.editLayoutTitle, trailingText = strings.editLayoutHint, onClick = {
            finishEdits()
            onOpenEditLayout()
        })
    }
}

@Composable
internal fun ControlCenterKbmProfilesPage(
    activeProfileId: String,
    profiles: List<KbmProfile>,
    isPortrait: Boolean,
    strings: KbmStrings,
    onBack: () -> Unit,
    onSelectProfile: (String) -> Unit,
    onCreateProfile: () -> Unit,
    onRenameProfile: (String, String) -> Unit,
    onDuplicateProfile: (String) -> Unit,
    onDeleteProfile: (String) -> Unit,
    deletedProfileName: String?,
    onUndoDelete: () -> Unit,
    onExportShareCode: (KbmProfile) -> String,
    onImportShareCode: (String) -> KbmImportResult,
) {
    val context = LocalContext.current
    var renaming by remember { mutableStateOf<String?>(null) }
    var importing by remember { mutableStateOf(false) }
    var notice by remember { mutableStateOf<String?>(null) }
    var deleteToken by remember { mutableLongStateOf(0L) }
    var undoVisible by remember(deleteToken, deletedProfileName) { mutableStateOf(deletedProfileName != null) }
    LaunchedEffect(deleteToken, deletedProfileName) {
        if (deletedProfileName != null) {
            delay(3000)
            undoVisible = false
        }
    }
    LaunchedEffect(notice) {
        if (notice != null) {
            delay(2000)
            notice = null
        }
    }
    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
        P2SubHeader(strings.profilesTitle, onBack)
        P2SubHeaderLinkRow(strings.customSection, "+ " + strings.newProfile, onCreateProfile)
        if (undoVisible && deletedProfileName != null) {
            P2SubHeaderLinkRow(strings.deletedToast + " · " + deletedProfileName, strings.undo) {
                undoVisible = false
                onUndoDelete()
            }
        }
        if (profiles.none { !it.builtin }) P2SectionLabel(strings.emptyCustomHint)
        for (p in profiles.filterNot { it.builtin }) key(p.id) {
            if (renaming == p.id) {
                var name by remember { mutableStateOf(p.name) }
                OutlinedTextField(
                    name, { name = it.take(KBM_MAX_PROFILE_NAME_LEN) }, Modifier.fillMaxWidth(),
                    label = { Text(strings.rename) }, singleLine = true,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    P2PillButton(strings.cancel) { renaming = null }
                    if (name.isNotBlank()) P2PillButton(strings.confirm, primary = true) {
                        onRenameProfile(p.id, name.trim())
                        renaming = null
                    }
                }
            } else {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        (if (p.id == activeProfileId) "✓ " else "") + p.name,
                        Modifier.weight(1f).clickable { onSelectProfile(p.id) }.padding(vertical = 8.dp),
                        color = Color.White, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                    P2StatusBadge("${p.layouts.forOrientation(isPortrait).size}", p.id == activeProfileId)
                }
                Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    P2PillButton(strings.rename) { renaming = p.id }
                    P2PillButton(strings.duplicate) { onDuplicateProfile(p.id) }
                    P2PillButton(strings.delete, danger = true) {
                        onDeleteProfile(p.id)
                        deleteToken++
                    }
                }
            }
        }
        P2MenuSep()
        P2SectionLabel(strings.templatesSection)
        for (p in profiles.filter { it.builtin }) {
            P2ActionRow(p.displayName(strings), trailingText = if (p.id == activeProfileId) "✓" else null) { onSelectProfile(p.id) }
        }
        P2MenuSep()
        val active = profiles.find { it.id == activeProfileId }
        if (active != null) {
            P2ActionRow(strings.copyShareCode) {
                notice = runCatching {
                    val code = onExportShareCode(active)
                    val clipboard = checkNotNull(context.getSystemService(ClipboardManager::class.java))
                    clipboard.setPrimaryClip(ClipData.newPlainText(strings.title, code))
                    strings.shareCopied
                }.getOrElse { error ->
                    if (error !is Exception || error is kotlinx.coroutines.CancellationException) throw error
                    // The codec's private Invalid exception carries the error code as its message.
                    strings.shareError(KbmImportErrorCode.entries.firstOrNull { it.name == error.message })
                }
            }
        }
        P2ActionRow(strings.importShareCode) { importing = true }
        notice?.let { P2SectionLabel(it) }
    }
    if (importing) {
        var code by remember { mutableStateOf("") }
        var error by remember { mutableStateOf<KbmImportErrorCode?>(null) }
        AlertDialog(
            onDismissRequest = { importing = false },
            title = { Text(strings.importDialogTitle) },
            text = {
                OutlinedTextField(
                    value = code, onValueChange = { code = it; error = null },
                    placeholder = { Text(strings.importDialogPlaceholder) }, minLines = 2, maxLines = 5,
                    isError = error != null,
                    supportingText = { error?.let { Text(strings.importFailed + " · " + strings.shareError(it)) } },
                )
            },
            confirmButton = {
                TextButton(enabled = code.isNotBlank(), onClick = {
                    when (val result = onImportShareCode(code)) {
                        is KbmImportResult.Success -> {
                            importing = false
                            notice = strings.importSuccess
                        }
                        is KbmImportResult.Error -> error = result.code
                    }
                }) { Text(strings.confirm) }
            },
            dismissButton = { TextButton(onClick = { importing = false }) { Text(strings.cancel) } },
        )
    }
}
