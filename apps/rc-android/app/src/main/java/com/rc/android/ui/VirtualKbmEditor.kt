package com.rc.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.zIndex
import com.rc.android.input.*
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.io.ByteArrayOutputStream
import java.util.zip.GZIPInputStream
import java.util.zip.GZIPOutputStream
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlin.math.sin

internal data class KbmSnap(val x: Float, val y: Float, val guideX: Float?, val guideY: Float?)

private fun KbmControl.withSupportedTrigger() =
    if (triggerMode == KbmTriggerMode.TOGGLE && binding?.mouseAction?.wheelDelta != null) {
        copy(triggerMode = KbmTriggerMode.TAP)
    } else this

internal class KbmEditorState private constructor(
    private val history: List<Pair<List<KbmControl>, String?>>,
    private val index: Int,
) {
    constructor(initial: List<KbmControl>) : this(
        listOf(initial.take(KBM_MAX_CONTROLS).map { it.withSupportedTrigger() } to null), 0,
    )

    val controls get() = history[index].first
    val selectedId get() = history[index].second
    val selected get() = controls.find { it.id == selectedId }
    val canUndo get() = index > 0
    val canRedo get() = index < history.lastIndex
    fun select(id: String?) = KbmEditorState(history.mapIndexed { i, step ->
        if (i == index) controls to id else step
    }, index)

    private fun commit(next: List<KbmControl>, selection: String? = selectedId): KbmEditorState {
        if (next == controls) return this
        val steps = history.subList((index - 9).coerceAtLeast(0), index + 1) + (next to selection)
        return KbmEditorState(steps, steps.lastIndex)
    }

    fun undo() = if (canUndo) KbmEditorState(history, index - 1) else this
    fun redo() = if (canRedo) KbmEditorState(history, index + 1) else this

    companion object {
        // Keep the timeline compact in the saved-state Bundle. A share code has a separate size limit.
        fun saver(profileId: String) = listSaver<KbmEditorState, Any>(
            save = { state ->
                val snapshots = state.history.mapIndexed { i, (controls, _) ->
                    KbmProfile(i.toString(), "", false, KbmCameraMode.PASSTHROUGH, layouts = KbmLayouts(controls))
                }
                val bytes = ByteArrayOutputStream()
                GZIPOutputStream(bytes).bufferedWriter().use { it.write(VirtualKbmCodec.encodeCustomProfiles(snapshots)) }
                listOf(profileId, state.index, bytes.toByteArray()) + state.history.map { it.second.orEmpty() }
            },
            restore = { saved ->
                if (saved[0] != profileId) return@listSaver null
                val json = GZIPInputStream((saved[2] as ByteArray).inputStream()).bufferedReader().use { it.readText() }
                val history = VirtualKbmCodec.decodeCustomProfiles(json).mapIndexed { i, snapshot ->
                    snapshot.layouts.landscape to (saved[i + 3] as String).ifEmpty { null }
                }
                KbmEditorState(history, saved[1] as Int)
            },
        )
    }

    private fun insert(control: KbmControl): KbmEditorState {
        if (controls.size >= KBM_MAX_CONTROLS) return this
        val id = (1..KBM_MAX_CONTROLS).map { "key$it" }.first { id -> controls.none { it.id == id } }
        return commit(controls + control.copy(id = id).clamped(), id)
    }

    internal fun findEmptySlot(clearancePct: Float = 11f): Pair<Float, Float> {
        fun minDist(cx: Float, cy: Float): Float =
            controls.minOfOrNull { hypot(it.x - cx, it.y - cy) } ?: Float.POSITIVE_INFINITY

        if (minDist(50f, 50f) >= clearancePct) return 50f to 50f

        var bestPoint = 50f to 50f
        var bestDist = minDist(50f, 50f)
        val radiusStep = 12f
        for (ring in 1..6) {
            val radius = ring * radiusStep
            val steps = 8 * ring
            for (step in 0 until steps) {
                val angle = 2.0 * PI * step / steps
                val cx = 50f + (radius * cos(angle)).toFloat()
                val cy = 50f + (radius * sin(angle)).toFloat()
                if (cx !in KBM_MIN_X..KBM_MAX_X || cy !in KBM_MIN_Y..KBM_MAX_Y) continue
                val d = minDist(cx, cy)
                if (d >= clearancePct) return cx to cy
                if (d > bestDist) {
                    bestDist = d
                    bestPoint = cx to cy
                }
            }
        }
        return bestPoint
    }

    fun addControl(type: KbmControlType): KbmEditorState {
        val binding = when (type) {
            KbmControlType.FIRE_AIM -> KbmBinding(mouseAction = KbmMouseAction.LMB)
            KbmControlType.KEY -> KbmBinding(keyIds = listOf("Space"))
            else -> null
        }
        val haptic = when (type) {
            KbmControlType.FIRE_AIM -> KbmControlHaptic.STRONG
            KbmControlType.STICK, KbmControlType.LOOK_ORB -> KbmControlHaptic.LIGHT
            KbmControlType.KEY, KbmControlType.WHEEL -> KbmControlHaptic.MEDIUM
        }
        val (x, y) = findEmptySlot()
        return insert(KbmControl("", type, x, y, binding = binding, haptic = haptic))
    }

    fun cloneSelected() = selected?.let {
        val nextX = if (it.x > 85f) it.x - 8f else it.x + 8f
        insert(it.copy(x = nextX))
    } ?: this

    fun deleteSelected() = commit(controls.filterNot { it.id == selectedId }, null)
    private fun edit(id: String, change: (KbmControl) -> KbmControl) =
        commit(controls.map { if (it.id == id) change(it) else it })

    fun moveControl(id: String, x: Float, y: Float) = edit(id) { it.copy(x = x, y = y).clamped() }
    fun setScale(id: String, scale: Float, widthDp: Float = 0f, heightDp: Float = 0f) = edit(id) {
        val resized = it.copy(scale = scale).clamped()
        if (widthDp <= 0f || heightDp <= 0f) return@edit resized
        val radius = resized.baseDiameterDp() * resized.scale / 2f
        val (x, y) = clampControlPercent(resized.x, resized.y, radius, widthDp, heightDp)
        resized.copy(x = x, y = y).clamped()
    }
    fun setTurboRate(id: String, rateHz: Int) = edit(id) {
        it.copy(turboRateHz = rateHz.coerceIn(KBM_MIN_TURBO_RATE_HZ, KBM_MAX_TURBO_RATE_HZ))
    }
    fun setHaptic(id: String, haptic: KbmControlHaptic) = edit(id) { it.copy(haptic = haptic) }
    fun cycleMode(id: String) = edit(id) {
        when (it.type) {
            KbmControlType.STICK -> it.copy(stickMode = if (it.stickMode == KbmStickMode.FIXED) KbmStickMode.FREE else KbmStickMode.FIXED)
            KbmControlType.KEY, KbmControlType.FIRE_AIM -> {
                val modes = KbmTriggerMode.entries
                val next = modes[(it.triggerMode.ordinal + 1) % modes.size]
                val skipToggle = next == KbmTriggerMode.TOGGLE && it.binding?.mouseAction?.wheelDelta != null
                it.copy(triggerMode = if (skipToggle) KbmTriggerMode.TURBO else next)
            }
            else -> it
        }
    }

    fun updateBinding(id: String, binding: KbmBinding?) = edit(id) { it.copy(binding = binding).withSupportedTrigger() }
    fun updateWheelSector(id: String, sectorIdx: Int, binding: KbmBinding?) = edit(id) { c ->
        c.copy(sectors = c.normalizedSectors().map { if (it.index == sectorIdx) it.copy(binding = binding) else it })
    }
    fun updateWheelSectors(id: String, bindings: List<KbmBinding?>) = edit(id) { c ->
        c.copy(sectors = c.normalizedSectors().mapIndexed { idx, s -> s.copy(binding = bindings.getOrNull(idx)) })
    }

    // Positions are percentages. The same magnetic radius applies to both axes in physical dp.
    fun snap(
        id: String,
        x: Float,
        y: Float,
        widthDp: Float,
        heightDp: Float,
        radiusDp: Float = 0f,
    ): KbmSnap {
        var gx = 50f
        var gy = 50f
        for (c in controls) if (c.id != id) {
            if (abs(c.x - x) < abs(gx - x)) gx = c.x
            if (abs(c.y - y) < abs(gy - y)) gy = c.y
        }
        val rawGuideX = gx.takeIf { abs(it - x) * widthDp <= 600f }
        val rawGuideY = gy.takeIf { abs(it - y) * heightDp <= 600f }
        val targetX = rawGuideX ?: x
        val targetY = rawGuideY ?: y
        val (clampedX, clampedY) = if (radiusDp > 0f && widthDp > 0f && heightDp > 0f) {
            val (rx, ry) = clampControlPercent(targetX, targetY, radiusDp, widthDp, heightDp)
            rx.coerceIn(KBM_MIN_X, KBM_MAX_X) to ry.coerceIn(KBM_MIN_Y, KBM_MAX_Y)
        } else {
            targetX.coerceIn(KBM_MIN_X, KBM_MAX_X) to targetY.coerceIn(KBM_MIN_Y, KBM_MAX_Y)
        }
        val guideX = rawGuideX?.takeIf { abs(it - clampedX) <= 1e-3f }
        val guideY = rawGuideY?.takeIf { abs(it - clampedY) <= 1e-3f }
        return KbmSnap(clampedX, clampedY, guideX, guideY)
    }
}

private val KbmGlass = Color(0xED1A1D26)
private val KbmGuide = Color(0xFFA1F4FF)
private val KbmTurboAmber = Color(0xFFFFB340)
private val AddControlOrder = listOf(
    KbmControlType.STICK,
    KbmControlType.LOOK_ORB,
    KbmControlType.FIRE_AIM,
    KbmControlType.KEY,
    KbmControlType.WHEEL,
)

private fun KbmStrings.typeName(type: KbmControlType) = when (type) {
    KbmControlType.KEY -> typeKey
    KbmControlType.FIRE_AIM -> typeFireAim
    KbmControlType.LOOK_ORB -> typeLookOrb
    KbmControlType.STICK -> typeStick
    KbmControlType.WHEEL -> typeWheel
}

private fun KbmStrings.modeName(c: KbmControl) = when (c.type) {
    KbmControlType.STICK -> if (c.stickMode == KbmStickMode.FREE) stickFree else stickFixed
    KbmControlType.KEY, KbmControlType.FIRE_AIM -> when (c.triggerMode) {
        KbmTriggerMode.TAP -> triggerTap
        KbmTriggerMode.HOLD -> triggerHold
        KbmTriggerMode.TOGGLE -> triggerToggle
        KbmTriggerMode.TURBO -> triggerTurbo
    }
    else -> propFixed
}

private fun KbmStrings.hapticName(haptic: KbmControlHaptic) = when (haptic) {
    KbmControlHaptic.OFF -> hapticOff
    KbmControlHaptic.LIGHT -> hapticLight
    KbmControlHaptic.MEDIUM -> hapticMedium
    KbmControlHaptic.STRONG -> hapticStrong
}

@Composable
private fun EditorButton(
    label: String,
    selected: Boolean = false,
    enabled: Boolean = true,
    interactive: Boolean = true,
    haptic: Boolean = true,
    onClick: () -> Unit,
) {
    val context = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val shape = RoundedCornerShape(10.dp)
    Box(
        Modifier.height(30.dp).widthIn(min = 28.dp).clip(shape)
            .background(if (selected) KbmGuide else Color.White.copy(alpha = 0.08f))
            .then(
                if (interactive) {
                    Modifier.clickable(enabled = enabled) {
                        if (enabled && haptic) {
                            playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
                        }
                        onClick()
                    }
                } else {
                    Modifier
                },
            )
            .padding(horizontal = 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            label,
            color = when {
                !enabled -> Color.White.copy(alpha = 0.4f)
                selected -> KbmGlass
                else -> Color.White
            },
            fontSize = 12.sp,
            maxLines = 1,
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun VirtualKbmEditor(
    profile: KbmProfile,
    isPortrait: Boolean,
    isTesting: Boolean,
    strings: KbmStrings,
    onToggleTest: () -> Unit,
    onDone: (List<KbmControl>) -> Unit,
    onCancel: () -> Unit,
    pillPos: KbmPillPos? = null,
    onSavePillPos: (KbmPillPos) -> Unit = {},
    capsuleAtTopCenter: Boolean = true,
    capsuleBottomOffsetDp: Dp = 52.dp,
    modifier: Modifier = Modifier,
) {
    // The host handles rotations in place and onDone writes only the current orientation.
    val saver = remember(profile.id) { KbmEditorState.saver(profile.id) }
    val portrait = rememberSaveable(profile.id, stateSaver = saver) {
        mutableStateOf(KbmEditorState(profile.layouts.portrait))
    }
    val landscape = rememberSaveable(profile.id, stateSaver = saver) {
        mutableStateOf(KbmEditorState(profile.layouts.landscape))
    }
    var state by (if (isPortrait) portrait else landscape)
    val other = if (isPortrait) landscape.value else portrait.value
    var picker by remember(profile.id, isPortrait) { mutableStateOf(false) }
    var addBarOpen by remember(profile.id, isPortrait) { mutableStateOf(false) }
    var sizing by remember(state.selectedId, isPortrait) { mutableStateOf(false) }
    var draftScale by remember(state.selectedId, sizing) { mutableStateOf<Float?>(null) }
    val guides = remember(profile.id, isPortrait, isTesting) { mutableStateMapOf<String, KbmSnap>() }
    var draggingPill by remember(profile.id, isPortrait, isTesting) { mutableStateOf(false) }
    var showDiscardDialog by remember(profile.id, isPortrait) { mutableStateOf(false) }
    var discardOtherLayout by remember(profile.id, isPortrait) { mutableStateOf(false) }
    val context = LocalContext.current
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)
    val hapticsPlayer = remember(context) { VirtualKbmHapticsPlayer(context) }

    val selected = state.selected
    val full = state.controls.size >= KBM_MAX_CONTROLS
    val isDirty = state.controls != profile.layouts.forOrientation(isPortrait)
    val otherDirty = other.controls != profile.layouts.forOrientation(!isPortrait)
    val isDragging = guides.isNotEmpty() || draggingPill
    val dockHeight = if (isPortrait) 42.dp else 38.dp

    fun requestCancel() {
        if (isDirty || otherDirty) showDiscardDialog = true else onCancel()
    }

    fun finish() {
        if (isDirty) onDone(state.controls) else onCancel()
    }

    BackHandler {
        when {
            picker -> picker = false
            sizing -> {
                sizing = false
                draftScale = null
            }
            addBarOpen -> addBarOpen = false
            state.selectedId != null -> state = state.select(null)
            isTesting -> onToggleTest()
            else -> requestCancel()
        }
    }

    if (showDiscardDialog || discardOtherLayout) {
        fun dismiss() {
            showDiscardDialog = false
            discardOtherLayout = false
        }
        AlertDialog(
            onDismissRequest = { dismiss() },
            title = { Text(if (discardOtherLayout) strings.discardOtherLayout else strings.editorDiscardTitle) },
            confirmButton = {
                TextButton(onClick = {
                    if (discardOtherLayout) finish() else onCancel()
                    dismiss()
                }) { Text(strings.editorDiscardAction) }
            },
            dismissButton = {
                TextButton(onClick = { dismiss() }) { Text(strings.editorKeepEditing) }
            },
        )
    }

    BoxWithConstraints(modifier.fillMaxSize().statusBarsPadding().displayCutoutPadding().navigationBarsPadding()) {
        val width = constraints.maxWidth
        val height = constraints.maxHeight
        val density = LocalDensity.current.density

        if (isTesting) {
            val scope = rememberCoroutineScope()
            val engine = remember(scope, hapticsPlayer) {
                DefaultKbmGestureEngine(
                    sink = PreviewSink,
                    scheduler = PreviewTimers(scope),
                    onHaptic = { cue, level -> hapticsPlayer.play(level, cue) },
                    onBlankHaptic = { hapticsPlayer.play(currentFeedbackPrefs.keyboardWheelHaptic) },
                )
            }
            VirtualKbmOverlay(
                profile = profile.copy(layouts = profile.layouts.withOrientation(isPortrait, state.controls)),
                engine = engine,
                strings = strings,
                isEditing = true,
                isTesting = true,
                isPortrait = isPortrait,
                pillPos = pillPos,
                onSavePillPos = onSavePillPos,
                capsuleAtTopCenter = capsuleAtTopCenter,
                capsuleBottomOffsetDp = capsuleBottomOffsetDp,
            )
            Box(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 4.dp)
                    .zIndex(2f)
                    .height(32.dp)
                    .clip(CircleShape)
                    .background(KbmGuide)
                    .clickable { onToggleTest() }
                    .padding(horizontal = 14.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = strings.editorTestingBadge,
                    color = Color(0xFF16181E),
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                )
            }
            return@BoxWithConstraints
        }

        // Edit mode canvas: grid + magnetic alignment guides + blank-area tap to deselect.
        Canvas(
            Modifier.fillMaxSize().pointerInput(profile.id, isPortrait) {
                detectTapGestures {
                    state = state.select(null)
                    sizing = false
                    draftScale = null
                    addBarOpen = false
                }
            },
        ) {
            val grid = Color.White.copy(alpha = 0.04f)
            for (i in 1..24) {
                val x = size.width * i / 25
                val y = size.height * i / 25
                drawLine(grid, Offset(x, 0f), Offset(x, size.height))
                drawLine(grid, Offset(0f, y), Offset(size.width, y))
            }
            for (guide in guides.values) {
                guide.guideX?.let {
                    val px = it * size.width / 100f
                    drawLine(KbmGuide, Offset(px, 0f), Offset(px, size.height), 1.dp.toPx())
                }
                guide.guideY?.let {
                    val py = it * size.height / 100f
                    drawLine(KbmGuide, Offset(0f, py), Offset(size.width, py), 1.dp.toPx())
                }
            }
        }

        // Editable controls with radius-aware safe clamping.
        for (c in state.controls) key(c.id) {
            val active = selected?.id == c.id
            val scale = if (active) draftScale ?: c.scale else c.scale
            val diameterDp = c.baseDiameterDp() * scale
            val diameter = diameterDp.dp
            val radiusDp = diameterDp / 2f
            val radiusPx = with(LocalDensity.current) { diameter.toPx() / 2f }
            val (renderX, renderY) = clampControlPercent(c.x, c.y, radiusPx, width.toFloat(), height.toFloat())
            val text = when (c.type) {
                KbmControlType.STICK -> "WASD"
                KbmControlType.WHEEL -> "✦"
                KbmControlType.LOOK_ORB -> "↻"
                else -> c.binding?.compactDisplayText()?.ifBlank { "+" } ?: "+"
            }
            Box(
                Modifier.zIndex(if (active) 1f else 0f)
                    .absoluteOffset {
                        IntOffset(
                            (renderX * width / 100f - radiusPx).roundToInt(),
                            (renderY * height / 100f - radiusPx).roundToInt(),
                        )
                    }
                    .size(diameter)
                    .clickable {
                        state = state.select(c.id)
                        sizing = false
                        draftScale = null
                        addBarOpen = false
                    }
                    .pointerInput(profile.id, isPortrait, c.id, renderX, renderY, radiusDp, width, height) {
                        var motion = Offset.Zero
                        var pointerId: Long? = null
                        try {
                            detectDragGestures(
                                onDragStart = {
                                    motion = Offset.Zero
                                    pointerId = null
                                    state = state.select(c.id)
                                    sizing = false
                                    draftScale = null
                                    addBarOpen = false
                                },
                                onDragEnd = {
                                    guides.remove(c.id)?.let { state = state.moveControl(c.id, it.x, it.y) }
                                },
                                onDragCancel = { guides.remove(c.id) },
                            ) { change, delta ->
                                change.consume()
                                // A second finger can take over detectDragGestures when the first lifts.
                                if (pointerId == null) pointerId = change.id.value
                                if (pointerId != change.id.value) return@detectDragGestures
                                motion += delta
                                guides[c.id] = state.snap(
                                    id = c.id,
                                    x = renderX + motion.x * 100f / width,
                                    y = renderY + motion.y * 100f / height,
                                    widthDp = width / density,
                                    heightDp = height / density,
                                    radiusDp = radiusDp,
                                )
                            }
                        } finally {
                            guides.remove(c.id)
                        }
                    }
                    .graphicsLayer {
                        val target = guides[c.id]
                        translationX = ((target?.x ?: renderX) - renderX) * width / 100f
                        translationY = ((target?.y ?: renderY) - renderY) * height / 100f
                    }
                    .background(Color(0x9916181E), CircleShape)
                    .border(if (active) 2.dp else 1.dp, if (active) KbmGuide else Color.White.copy(alpha = 0.55f), CircleShape),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text,
                    color = Color.White,
                    fontSize = if (c.type == KbmControlType.KEY || c.type == KbmControlType.FIRE_AIM) {
                        kbmButtonLabelFontSizeSp(text, scale).coerceAtMost(13f * scale).sp
                    } else {
                        12.sp
                    },
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(horizontal = 3.dp),
                )
                if ((c.type == KbmControlType.KEY || c.type == KbmControlType.FIRE_AIM) && c.triggerMode == KbmTriggerMode.TURBO) {
                    Box(
                        Modifier
                            .align(Alignment.TopCenter)
                            .padding(top = 3.dp)
                            .size(5.dp)
                            .background(KbmTurboAmber, CircleShape),
                    )
                }
            }
        }

        // Draggable dashed-outline Cursor Unlock Pill (repositionable only, cannot be deleted or open property dock).
        if (profile.cameraMode != KbmCameraMode.PASSTHROUGH && width > 0 && height > 0) {
            EditorUnlockPill(
                label = strings.unlockCursor,
                viewportWidth = width.toFloat(),
                viewportHeight = height.toFloat(),
                density = density,
                isPortrait = isPortrait,
                pillPos = pillPos,
                capsuleAtTopCenter = capsuleAtTopCenter,
                capsuleBottomOffsetDp = capsuleBottomOffsetDp,
                dimmed = guides.isNotEmpty(),
                onDraggingChanged = { draggingPill = it },
                onSavePillPos = onSavePillPos,
            )
        }

        // Single floating dock (replaces stacked top + bottom + slider bars).
        val dockAlpha = if (isDragging) 0.15f else 1f
        val dockInteractive = !isDragging
        if (selected == null) {
            Row(
                Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 4.dp)
                    .zIndex(2f)
                    .height(dockHeight)
                    .graphicsLayer { alpha = dockAlpha }
                    .background(KbmGlass, CircleShape)
                    .then(if (dockInteractive) Modifier.horizontalScroll(rememberScrollState()) else Modifier)
                    .padding(horizontal = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                EditorButton(
                    label = "+ " + strings.addControl,
                    selected = addBarOpen,
                    enabled = !full,
                    interactive = dockInteractive,
                ) { addBarOpen = !addBarOpen }
                EditorButton(strings.testMode, interactive = dockInteractive) {
                    addBarOpen = false
                    onToggleTest()
                }
                EditorButton(strings.undo, enabled = state.canUndo, interactive = dockInteractive) {
                    addBarOpen = false
                    state = state.undo()
                }
                if (state.canRedo) EditorButton(strings.redo, interactive = dockInteractive) {
                    addBarOpen = false
                    state = state.redo()
                }
                EditorButton(strings.cancel, interactive = dockInteractive) {
                    addBarOpen = false
                    requestCancel()
                }
                EditorButton(strings.done, selected = true, interactive = dockInteractive) {
                    addBarOpen = false
                    if (otherDirty) discardOtherLayout = true else finish()
                }
            }

            if (addBarOpen && !isDragging) {
                FlowRow(
                    modifier = Modifier
                        .align(Alignment.TopCenter)
                        .padding(top = dockHeight + 10.dp, start = 8.dp, end = 8.dp)
                        .zIndex(2f)
                        .background(KbmGlass, RoundedCornerShape(16.dp))
                        .padding(horizontal = 8.dp, vertical = 6.dp),
                    horizontalArrangement = Arrangement.spacedBy(5.dp, Alignment.CenterHorizontally),
                    verticalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    for (type in AddControlOrder) {
                        EditorButton(strings.typeName(type), enabled = !full) {
                            state = state.addControl(type)
                            addBarOpen = false
                            sizing = false
                            draftScale = null
                        }
                    }
                }
            }
        } else {
            val isTurboSelected = !sizing &&
                (selected.type == KbmControlType.KEY || selected.type == KbmControlType.FIRE_AIM) &&
                selected.triggerMode == KbmTriggerMode.TURBO
            var draftTurboRate by remember(selected.id, selected.turboRateHz) { mutableStateOf<Int?>(null) }
            val displayTurboRate = draftTurboRate ?: selected.turboRateHz
            Column(
                Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 4.dp)
                    .padding(horizontal = 8.dp)
                    .zIndex(2f)
                    .widthIn(max = 360.dp)
                    .graphicsLayer { alpha = dockAlpha }
                    .background(KbmGlass, if (!sizing) RoundedCornerShape(18.dp) else CircleShape)
                    .padding(horizontal = 8.dp, vertical = if (!sizing) 4.dp else 0.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Row(
                    Modifier
                        .height(dockHeight)
                        .then(if (dockInteractive) Modifier.horizontalScroll(rememberScrollState()) else Modifier),
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (sizing) {
                        EditorButton("←", interactive = dockInteractive) {
                            sizing = false
                            draftScale = null
                        }
                        Slider(
                            value = draftScale ?: selected.scale,
                            valueRange = KBM_MIN_SCALE..KBM_MAX_SCALE,
                            enabled = dockInteractive,
                            onValueChange = { draftScale = it },
                            onValueChangeFinished = {
                                draftScale?.let { state = state.setScale(selected.id, it, width / density, height / density) }
                                draftScale = null
                            },
                            modifier = Modifier.width(172.dp),
                        )
                        EditorButton(
                            label = strings.editorResetLabel,
                            enabled = (draftScale ?: selected.scale) != 1f,
                            interactive = dockInteractive,
                        ) {
                            draftScale = null
                            state = state.setScale(selected.id, 1f, width / density, height / density)
                        }
                    } else {
                        EditorButton("←", interactive = dockInteractive) {
                            sizing = false
                            draftScale = null
                            state = state.select(null)
                        }
                        if (selected.type != KbmControlType.LOOK_ORB && selected.type != KbmControlType.STICK) {
                            EditorButton(
                                label = if (selected.type == KbmControlType.WHEEL) strings.propSectors else strings.propBind,
                                interactive = dockInteractive,
                            ) {
                                sizing = false
                                picker = true
                            }
                        }
                        if (selected.type == KbmControlType.KEY || selected.type == KbmControlType.FIRE_AIM || selected.type == KbmControlType.STICK) {
                            EditorButton(
                                label = strings.modeName(selected),
                                selected = isTurboSelected,
                                interactive = dockInteractive,
                            ) {
                                state = state.cycleMode(selected.id)
                            }
                        }
                        EditorButton(
                            label = strings.editorSizeLabel + " " + ((draftScale ?: selected.scale) * 100).roundToInt() + "%",
                            interactive = dockInteractive,
                        ) { sizing = true }
                        EditorButton(strings.propClone, enabled = !full, interactive = dockInteractive) {
                            sizing = false
                            state = state.cloneSelected()
                        }
                        EditorButton(strings.delete, interactive = dockInteractive) {
                            sizing = false
                            draftScale = null
                            state = state.deleteSelected()
                        }
                    }
                }
                if (!sizing) {
                    val previewCue = when (selected.type) {
                        KbmControlType.FIRE_AIM -> KbmHapticCue.TRIGGER_HEAVY
                        KbmControlType.STICK -> KbmHapticCue.STICK_EDGE
                        KbmControlType.LOOK_ORB -> KbmHapticCue.LOOK_TOUCH
                        KbmControlType.WHEEL -> KbmHapticCue.WHEEL_OPEN
                        KbmControlType.KEY -> KbmHapticCue.KEY_CLICK
                    }
                    Row(
                        Modifier
                            .height(32.dp)
                            .then(if (dockInteractive) Modifier.horizontalScroll(rememberScrollState()) else Modifier),
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = strings.editorHapticLabel,
                            color = Color.White.copy(alpha = 0.72f),
                            fontSize = 11.sp,
                            maxLines = 1,
                        )
                        for (option in KbmControlHaptic.entries) {
                            EditorButton(
                                label = strings.hapticName(option),
                                selected = selected.haptic == option,
                                interactive = dockInteractive,
                                haptic = false,
                            ) {
                                state = state.setHaptic(selected.id, option)
                                if (option != KbmControlHaptic.OFF) {
                                    hapticsPlayer.playPreview(option, previewCue)
                                }
                            }
                        }
                    }
                }
                if (isTurboSelected) {
                    Row(
                        Modifier
                            .height(32.dp)
                            .then(if (dockInteractive) Modifier.horizontalScroll(rememberScrollState()) else Modifier),
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = strings.turboRateLabel,
                            color = Color.White.copy(alpha = 0.72f),
                            fontSize = 11.sp,
                            maxLines = 1,
                        )
                        EditorButton(
                            label = "-",
                            enabled = displayTurboRate > KBM_MIN_TURBO_RATE_HZ,
                            interactive = dockInteractive,
                        ) {
                            draftTurboRate = null
                            state = state.setTurboRate(selected.id, displayTurboRate - 1)
                        }
                        Slider(
                            value = displayTurboRate.toFloat(),
                            valueRange = KBM_MIN_TURBO_RATE_HZ.toFloat()..KBM_MAX_TURBO_RATE_HZ.toFloat(),
                            steps = KBM_MAX_TURBO_RATE_HZ - KBM_MIN_TURBO_RATE_HZ - 1,
                            enabled = dockInteractive,
                            onValueChange = {
                                draftTurboRate = it.roundToInt().coerceIn(KBM_MIN_TURBO_RATE_HZ, KBM_MAX_TURBO_RATE_HZ)
                            },
                            onValueChangeFinished = {
                                draftTurboRate?.let { state = state.setTurboRate(selected.id, it) }
                                draftTurboRate = null
                            },
                            modifier = Modifier.width(120.dp),
                        )
                        EditorButton(
                            label = "+",
                            enabled = displayTurboRate < KBM_MAX_TURBO_RATE_HZ,
                            interactive = dockInteractive,
                        ) {
                            draftTurboRate = null
                            state = state.setTurboRate(selected.id, displayTurboRate + 1)
                        }
                        Text(
                            text = "$displayTurboRate ${strings.turboRateUnit}",
                            color = Color.White,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                        )
                    }
                    Text(
                        text = strings.turboAntiCheatHint,
                        color = KbmTurboAmber,
                        fontSize = 11.sp,
                        lineHeight = 14.sp,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(horizontal = 4.dp, vertical = 2.dp),
                    )
                }
            }

            if (picker) {
                val isLandscapeSheet = maxWidth > maxHeight
                Box(
                    Modifier.fillMaxSize().zIndex(3f).background(Color.Black.copy(alpha = 0.4f))
                        .pointerInput(Unit) { detectTapGestures { picker = false } },
                )
                val sheetModifier: Modifier
                val sheetShape: Shape
                if (isLandscapeSheet) {
                    val drawerWidth = minOf(340.dp, maxWidth * 0.45f)
                    val drawerOnRight = selected.x < 50f
                    sheetModifier = Modifier
                        .align(if (drawerOnRight) Alignment.CenterEnd else Alignment.CenterStart)
                        .zIndex(4f)
                        .fillMaxHeight()
                        .width(drawerWidth)
                    sheetShape = if (drawerOnRight) {
                        RoundedCornerShape(topStart = 20.dp, bottomStart = 20.dp)
                    } else {
                        RoundedCornerShape(topEnd = 20.dp, bottomEnd = 20.dp)
                    }
                } else {
                    sheetModifier = Modifier
                        .align(Alignment.BottomCenter)
                        .zIndex(4f)
                        .fillMaxWidth()
                        .heightIn(max = maxHeight * 0.55f)
                    sheetShape = RoundedCornerShape(topStart = 20.dp, topEnd = 20.dp)
                }
                BindingSheet(selected, strings, sheetShape, sheetModifier) { bindings ->
                    if (selected.type == KbmControlType.WHEEL) {
                        state = state.updateWheelSectors(selected.id, bindings)
                    } else {
                        state = state.updateBinding(selected.id, bindings.single())
                    }
                    picker = false
                }
            }
        }
    }
}

@Composable
private fun EditorUnlockPill(
    label: String,
    viewportWidth: Float,
    viewportHeight: Float,
    density: Float,
    isPortrait: Boolean,
    pillPos: KbmPillPos?,
    capsuleAtTopCenter: Boolean,
    capsuleBottomOffsetDp: Dp,
    dimmed: Boolean,
    onDraggingChanged: (Boolean) -> Unit,
    onSavePillPos: (KbmPillPos) -> Unit,
) {
    var pillSize by remember { mutableStateOf(IntSize.Zero) }
    var dragDelta by remember { mutableStateOf(Offset.Zero) }
    val pillW = pillSize.width.toFloat()
    val pillH = if (pillSize.height > 0) pillSize.height.toFloat() else 30f * density
    val baseOffset = resolveKbmPillOffsetPx(
        pillPos = pillPos,
        viewportWidth = viewportWidth,
        viewportHeight = viewportHeight,
        pillWidth = pillW,
        pillHeight = pillH,
        density = density,
        isPortrait = isPortrait,
        capsuleAtTopCenter = capsuleAtTopCenter,
        capsuleBottomOffsetDp = capsuleBottomOffsetDp.value,
    )
    val latestBase by rememberUpdatedState(baseOffset)
    val latestVW by rememberUpdatedState(viewportWidth)
    val latestVH by rememberUpdatedState(viewportHeight)
    val latestPW by rememberUpdatedState(pillW)
    val latestPH by rememberUpdatedState(pillH)
    val latestDensity by rememberUpdatedState(density)
    val latestOnDragChanged by rememberUpdatedState(onDraggingChanged)
    val latestOnSave by rememberUpdatedState(onSavePillPos)

    Box(
        modifier = Modifier
            .zIndex(1f)
            .absoluteOffset { IntOffset(baseOffset.x.roundToInt(), baseOffset.y.roundToInt()) }
            .onSizeChanged { pillSize = it }
            .pointerInput(Unit) {
                var startBase = Offset.Zero
                var currentX = 0f
                var currentY = 0f
                detectDragGestures(
                    onDragStart = {
                        startBase = latestBase
                        currentX = startBase.x
                        currentY = startBase.y
                        latestOnDragChanged(true)
                    },
                    onDragEnd = {
                        val snapped = snapAndNormalizeKbmPillPos(
                            rawX = currentX,
                            rawY = currentY,
                            viewportWidth = latestVW,
                            viewportHeight = latestVH,
                            pillWidth = latestPW,
                            pillHeight = latestPH,
                            density = latestDensity,
                        )
                        dragDelta = Offset.Zero
                        latestOnDragChanged(false)
                        latestOnSave(snapped)
                    },
                    onDragCancel = {
                        dragDelta = Offset.Zero
                        latestOnDragChanged(false)
                    },
                ) { change, delta ->
                    change.consume()
                    val maxX = (latestVW - latestPW).coerceAtLeast(0f)
                    val maxY = (latestVH - latestPH).coerceAtLeast(0f)
                    currentX = (currentX + delta.x).coerceIn(0f, maxX)
                    currentY = (currentY + delta.y).coerceIn(0f, maxY)
                    dragDelta = Offset(currentX - startBase.x, currentY - startBase.y)
                }
            }
            .graphicsLayer {
                translationX = dragDelta.x
                translationY = dragDelta.y
                alpha = if (pillSize == IntSize.Zero) 0f else if (dimmed) 0.25f else 1f
            }
            .height(30.dp)
            .clip(CircleShape)
            .background(Color(0x9916181E))
            .drawBehind {
                val strokePx = 1.25.dp.toPx()
                drawRoundRect(
                    color = KbmGuide.copy(alpha = 0.85f),
                    cornerRadius = CornerRadius(size.height / 2f, size.height / 2f),
                    style = Stroke(
                        width = strokePx,
                        pathEffect = PathEffect.dashPathEffect(floatArrayOf(10f, 8f), 0f),
                    ),
                )
            }
            .padding(horizontal = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = Color.White,
            fontSize = 12.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
        )
    }
}

internal fun initialArmedModifiers(binding: KbmBinding?): Set<String> {
    if (binding == null) return emptySet()
    val isCombo = binding.keyIds.size > 1 || (binding.mouseAction != null && binding.keyIds.isNotEmpty())
    if (!isCombo) return emptySet()
    return binding.keyIds.filter(KbmKeyCatalog::isModifierId).toSet()
}

internal fun toggleArmedModifier(armed: Set<String>, modifierId: String): Set<String> {
    if (!KbmKeyCatalog.isModifierId(modifierId)) return armed
    if (modifierId in armed) return armed - modifierId
    if (armed.size >= KBM_MAX_COMBO_KEYS - 1) return armed
    return armed + modifierId
}

internal fun toggleBindingModifier(
    binding: KbmBinding,
    armed: Set<String>,
    id: String,
): Pair<KbmBinding, Set<String>> {
    val next = toggleArmedModifier(armed, id)
    if (next == armed) return binding to armed
    val keys = KbmKeyCatalog.normalizeComboKeyIds(next.toList(), hasMouseAction = false)
    return binding.copy(keyIds = keys, mouseAction = null) to next
}

internal fun buildKeyComboBinding(
    current: KbmBinding,
    armedModifiers: Set<String>,
    keyId: String,
): KbmBinding = current.copy(
    keyIds = KbmKeyCatalog.normalizeComboKeyIds(armedModifiers.toList() + keyId, hasMouseAction = false),
    mouseAction = null,
)

internal fun buildMouseComboBinding(
    current: KbmBinding,
    armedModifiers: Set<String>,
    mouse: KbmMouseAction,
): KbmBinding = current.copy(
    keyIds = KbmKeyCatalog.normalizeComboKeyIds(armedModifiers.toList(), hasMouseAction = true),
    mouseAction = mouse,
)

@Composable
private fun BindingSheet(
    control: KbmControl,
    s: KbmStrings,
    shape: Shape,
    modifier: Modifier,
    onConfirm: (List<KbmBinding?>) -> Unit,
) {
    val wheel = control.type == KbmControlType.WHEEL
    val sectors = remember(control) { control.normalizedSectors() }
    var sector by remember(control) { mutableIntStateOf(0) }
    val draft = remember(control) {
        if (wheel) sectors.map { it.binding ?: KbmBinding() }.toMutableStateList()
        else mutableStateListOf(control.binding ?: KbmBinding())
    }
    var armedModifiers by remember(control) { mutableStateOf(initialArmedModifiers(draft[0])) }
    val binding = draft[sector]
    var full by remember { mutableStateOf(false) }
    var labeling by remember { mutableStateOf(false) }

    fun toggleModifier(id: String) {
        val (nextBinding, nextArmed) = toggleBindingModifier(draft[sector], armedModifiers, id)
        armedModifiers = nextArmed
        draft[sector] = nextBinding
    }

    fun commitBinding(newBinding: KbmBinding) {
        if (wheel) {
            draft[sector] = newBinding
            armedModifiers = initialArmedModifiers(newBinding)
        } else {
            onConfirm(listOf(newBinding))
        }
    }

    fun choose(id: String) {
        if (labeling) {
            draft[sector] = binding.copy(label = (binding.label + KbmKeyCatalog.shortLabel(id)).take(KBM_MAX_LABEL_LEN))
            return
        }
        if (KbmKeyCatalog.isModifierId(id)) {
            if (armedModifiers.isEmpty()) {
                commitBinding(buildKeyComboBinding(binding, emptySet(), id))
            } else {
                toggleModifier(id)
            }
            return
        }
        commitBinding(buildKeyComboBinding(binding, armedModifiers, id))
    }

    Column(
        modifier.background(KbmGlass, shape)
            .pointerInput(Unit) { detectTapGestures {} }
            .verticalScroll(rememberScrollState()).padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(binding.copy(label = "").displayText().ifBlank { s.pickerNoKey }, Modifier.weight(1f),
                color = KbmGuide, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            EditorButton(s.pickerClear) {
                draft[sector] = KbmBinding()
                armedModifiers = emptySet()
                labeling = false
            }
            EditorButton(s.confirm, selected = true) {
                onConfirm(draft.map { it.takeUnless(KbmBinding::isEmpty) })
            }
        }
        if (wheel) {
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                sectors.forEach { slot ->
                    val name = draft[slot.index]
                    EditorButton("${slot.index + 1} · " + name.compactDisplayText().ifBlank { "–" }, selected = sector == slot.index) {
                        sector = slot.index
                        armedModifiers = initialArmedModifiers(draft[slot.index])
                        labeling = false
                    }
                }
            }
        }
        Row(
            Modifier.horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(s.pickerModifiersHint, color = Color.White.copy(alpha = 0.6f), fontSize = 11.sp, maxLines = 1)
            KbmKeyCatalog.modifierIds.forEach { id ->
                EditorButton(id, selected = id in armedModifiers, enabled = !labeling) { toggleModifier(id) }
            }
            EditorButton(binding.label.ifBlank { s.pickerLabelPlaceholder }, selected = labeling) {
                labeling = !labeling
                if (labeling) full = true
            }
            if (labeling) EditorButton("⌫") { draft[sector] = binding.copy(label = binding.label.dropLast(1)) }
        }
        P2SegmentedBar(listOf(0 to s.pickerTabCommon, 1 to s.pickerTabFull), if (full) 1 else 0, {
            full = it == 1
            if (!full) labeling = false
        }, compactText = true)
        if (!full) {
            P2SectionLabel(s.pickerMouseSection)
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                KbmMouseAction.entries.forEach { mouse ->
                    EditorButton(mouse.shortLabel, selected = binding.mouseAction == mouse) {
                        commitBinding(buildMouseComboBinding(binding, armedModifiers, mouse))
                    }
                }
            }
            P2SectionLabel(s.pickerGameKeysSection)
        }
        val rows = if (full) KbmKeyCatalog.fullKeyboardRows else KbmKeyCatalog.commonGameKeyIds.chunked(8)
        Column(Modifier.horizontalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            for (row in rows) Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                for (id in row) EditorButton(
                    KbmKeyCatalog.shortLabel(id),
                    selected = id in armedModifiers || id in binding.keyIds,
                ) { choose(id) }
            }
            if (full) Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                for (id in listOf("Grave", "Backslash")) EditorButton(
                    KbmKeyCatalog.shortLabel(id),
                    selected = id in armedModifiers || id in binding.keyIds,
                ) { choose(id) }
            }
        }
        if (!full) {
            P2SectionLabel(s.pickerCombosSection)
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                KbmKeyCatalog.commonCombos.forEach { combo ->
                    val normalized = KbmKeyCatalog.normalizeComboKeyIds(combo.keyIds, hasMouseAction = false)
                    EditorButton(combo.label, selected = binding.mouseAction == null && normalized == binding.keyIds) {
                        commitBinding(binding.copy(keyIds = normalized, mouseAction = null))
                    }
                }
            }
        }
    }
}

// Preview uses the same gesture and rendering paths with no connection to the remote device.
private object PreviewSink : KbmInputSink {
    override fun sendKey(scan: Int, down: Boolean) = Unit
    override fun sendMouseButton(button: Int, down: Boolean) = Unit
    override fun sendMouseDelta(dx: Int, dy: Int) = Unit
    override fun sendWheel(delta: Int, horizontal: Boolean) = Unit
    override fun releaseAll() = Unit
}

private class PreviewTimers(private val scope: CoroutineScope) : KbmTimerScheduler {
    private val jobs = mutableMapOf<String, Job>()
    override fun scheduleOnce(key: String, delayMs: Long, action: () -> Unit) {
        cancel(key)
        jobs[key] = scope.launch {
            delay(delayMs)
            jobs.remove(key)
            action()
        }
    }
    override fun scheduleRepeat(key: String, initialDelayMs: Long, periodMs: Long, action: () -> Unit) {
        cancel(key)
        jobs[key] = scope.launch {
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
