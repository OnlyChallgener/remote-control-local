package com.rc.android.ui

import android.Manifest
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.ImageDecoder
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CaptureRequest
import android.net.Uri
import android.util.Range
import android.util.Size as AndroidSize
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.OptIn
import androidx.camera.camera2.interop.Camera2CameraControl
import androidx.camera.camera2.interop.Camera2CameraInfo
import androidx.camera.camera2.interop.CaptureRequestOptions
import androidx.camera.camera2.interop.ExperimentalCamera2Interop
import androidx.camera.core.Camera
import androidx.camera.core.CameraSelector
import androidx.camera.core.FocusMeteringAction
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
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
import androidx.compose.animation.scaleIn
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.FlashlightOff
import androidx.compose.material.icons.rounded.FlashlightOn
import androidx.compose.material.icons.rounded.Keyboard
import androidx.compose.material.icons.rounded.PhotoLibrary
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import zxingcpp.BarcodeReader
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.max
import kotlin.math.roundToInt

private enum class ScanVisualState {
    Idle,
    Locked,
    Invalid,
}

private enum class ScanHint {
    Align,
    Recognized,
    NoQrInPhoto,
    InvalidCode,
}

private val RC_CODE_REGEX = Regex("^rcr?1[1-9A-HJ-NP-Za-km-z]{16,}$")

/**
 * Extracts a valid `rc1...` connection code or `rcr1...` relay code from raw QR text.
 */
private val ROOM_CODE_REGEX = Regex("rcet1:[A-Za-z0-9_-]+")
internal fun extractValidRcCode(raw: String?): String? {
    val trimmed = raw?.trim().orEmpty()
    if (trimmed.isEmpty()) return null
    if (trimmed.startsWith("rcet1:")) {
        return trimmed.takeIf { it.length <= 512 && ROOM_CODE_REGEX.matches(it) }
    }
    if (RC_CODE_REGEX.matches(trimmed)) return trimmed
    // Also tolerate whitespace-wrapped tokens inside scanned text
    return trimmed.split(Regex("\\s+")).firstOrNull { RC_CODE_REGEX.matches(it) }
}

private fun createQrReader(tryInvert: Boolean): BarcodeReader = BarcodeReader(
    BarcodeReader.Options(
        formats = setOf(BarcodeReader.Format.QR_CODE),
        tryHarder = true,
        tryRotate = true,
        tryInvert = tryInvert,
        tryDownscale = true,
        maxNumberOfSymbols = 1,
    ),
)

/**
 * Full-screen immersive Liquid Glass QR code scanner strictly aligned with `docs/redesign/android.html`:
 * - CameraX live preview + lightweight offline C++ zxing-cpp QR reader (zero GMS required)
 * - Rounded viewfinder cutout + 4 animated Liquid Glass corner brackets + flowing cyan scan beam
 * - Torch toggle + Android native Photo Picker (zero storage permission) + switch to manual paste
 */
@Composable
fun QrScannerScreen(
    onDecodedCode: (String) -> Unit,
    onSwitchToPaste: () -> Unit,
    onClose: () -> Unit,
) {
    val s = RcL10n.current
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    val isLandscape = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE

    val currentOnDecoded by rememberUpdatedState(onDecodedCode)
    val currentFeedbackPrefs by rememberUpdatedState(LocalFeedbackPrefs.current)

    var hasCameraPerm by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                PackageManager.PERMISSION_GRANTED,
        )
    }
    var requestedPermOnce by remember { mutableStateOf(false) }
    var torchOn by remember { mutableStateOf(false) }
    var hasTorch by remember { mutableStateOf(true) }
    var boundCamera by remember { mutableStateOf<Camera?>(null) }
    var scanState by remember { mutableStateOf(ScanVisualState.Idle) }
    var hintKind by remember { mutableStateOf(ScanHint.Align) }
    val hintMessage = when (hintKind) {
        ScanHint.Align -> s.scannerAlignHint
        ScanHint.Recognized -> s.scannerRecognized
        ScanHint.NoQrInPhoto -> s.scannerNoQrInPhoto
        ScanHint.InvalidCode -> s.scannerInvalidCode
    }
    var lastBadRaw by remember { mutableStateOf<String?>(null) }
    var lastBadAtMs by remember { mutableStateOf(0L) }
    val shakeOffset = remember { Animatable(0f) }

    val analysisPaused = remember { AtomicBoolean(false) }
    val flow = remember {
        object {
            var closing = false
            var decodeJob: Job? = null
            var invalidJob: Job? = null
            var albumJob: Job? = null
        }
    }

    fun dismiss(action: () -> Unit) {
        if (flow.closing) return
        flow.closing = true
        analysisPaused.set(true)
        flow.decodeJob?.cancel()
        flow.decodeJob = null
        flow.invalidJob?.cancel()
        flow.invalidJob = null
        flow.albumJob?.cancel()
        flow.albumJob = null
        action()
    }

    DisposableEffect(Unit) {
        onDispose {
            flow.closing = true
            analysisPaused.set(true)
            flow.decodeJob?.cancel()
            flow.invalidJob?.cancel()
            flow.albumJob?.cancel()
            runCatching { boundCamera?.cameraControl?.enableTorch(false) }
        }
    }

    fun handleQrCandidate(rawText: String?, fromAlbum: Boolean) {
        if (flow.closing || scanState == ScanVisualState.Locked) return
        val valid = extractValidRcCode(rawText)
        if (valid != null) {
            analysisPaused.set(true)
            flow.invalidJob?.cancel()
            flow.invalidJob = null
            scanState = ScanVisualState.Locked
            hintKind = ScanHint.Recognized
            playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
            flow.decodeJob?.cancel()
            flow.decodeJob = scope.launch {
                if (shakeOffset.value != 0f) {
                    launch {
                        shakeOffset.animateTo(0f, tween(60))
                    }
                }
                delay(220L)
                if (!flow.closing) {
                    currentOnDecoded(valid)
                }
            }
        } else {
            val now = System.currentTimeMillis()
            if (!fromAlbum && rawText == lastBadRaw && now - lastBadAtMs < 2_200L) return
            lastBadRaw = rawText
            lastBadAtMs = now
            scanState = ScanVisualState.Invalid
            hintKind = if (fromAlbum && rawText.isNullOrBlank()) {
                ScanHint.NoQrInPhoto
            } else {
                ScanHint.InvalidCode
            }
            playTouchHaptic(context, currentFeedbackPrefs.uiHaptic)
            flow.invalidJob?.cancel()
            flow.invalidJob = scope.launch {
                shakeOffset.snapTo(0f)
                shakeOffset.animateTo(-14f, tween(55))
                shakeOffset.animateTo(14f, tween(80))
                shakeOffset.animateTo(-7f, tween(65))
                shakeOffset.animateTo(0f, tween(55))
                delay(1_900L)
                if (!flow.closing && scanState == ScanVisualState.Invalid) {
                    scanState = ScanVisualState.Idle
                    hintKind = ScanHint.Align
                }
            }
        }
    }

    val permissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        hasCameraPerm = granted
    }

    val photoPickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.PickVisualMedia(),
    ) { uri: Uri? ->
        if (uri == null || flow.closing || scanState == ScanVisualState.Locked) return@rememberLauncherForActivityResult
        flow.albumJob?.cancel()
        flow.albumJob = scope.launch {
            val raw = withContext(Dispatchers.IO) {
                runCatching {
                    val source = ImageDecoder.createSource(context.contentResolver, uri)
                    val bitmap = ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
                        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                        decoder.isMutableRequired = false
                        val maxSide = max(info.size.width, info.size.height)
                        if (maxSide > 1600) {
                            val scale = 1600f / maxSide.toFloat()
                            decoder.setTargetSize(
                                (info.size.width * scale).roundToInt().coerceAtLeast(1),
                                (info.size.height * scale).roundToInt().coerceAtLeast(1),
                            )
                        }
                    }
                    try {
                        createQrReader(tryInvert = true)
                            .read(bitmap)
                            .firstNotNullOfOrNull { it.text?.takeIf(String::isNotBlank) }
                    } finally {
                        bitmap.recycle()
                    }
                }.getOrNull()
            }
            if (!flow.closing) {
                handleQrCandidate(raw, fromAlbum = true)
            }
        }
    }

    LaunchedEffect(Unit) {
        if (!hasCameraPerm && !requestedPermOnce) {
            requestedPermOnce = true
            permissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    LaunchedEffect(torchOn, boundCamera) {
        boundCamera?.let { cam ->
            if (cam.cameraInfo.hasFlashUnit()) {
                cam.cameraControl.enableTorch(torchOn)
            }
        }
    }

    BackHandler { dismiss(onClose) }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xFF07090E))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) {},
    ) {
        if (hasCameraPerm) {
            CameraPreviewAndAnalyzer(
                lifecycleOwner = lifecycleOwner,
                analysisPaused = analysisPaused,
                onCameraBound = { cam ->
                    boundCamera = cam
                    if (cam != null) {
                        hasTorch = cam.cameraInfo.hasFlashUnit()
                    } else {
                        torchOn = false
                    }
                },
                onQrDetected = { raw ->
                    handleQrCandidate(raw, fromAlbum = false)
                },
                modifier = Modifier.fillMaxSize(),
            )
        } else {
            // Permission fallback: still offers one-tap Photo Picker without camera access
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(
                        Brush.radialGradient(
                            colors = listOf(Color(0xFF1A2233), Color(0xFF07090E)),
                        ),
                    ),
                contentAlignment = Alignment.Center,
            ) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                    modifier = Modifier.padding(horizontal = 32.dp),
                ) {
                    Text(
                        text = s.scannerPermTitle,
                        color = Color.White,
                        fontSize = 15.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        textAlign = TextAlign.Center,
                    )
                    Text(
                        text = s.scannerPermSubtitle,
                        color = Color(0xA6EBEBF5),
                        fontSize = 13.sp,
                        textAlign = TextAlign.Center,
                    )
                    Spacer(Modifier.height(4.dp))
                    Box(
                        modifier = Modifier
                            .height(40.dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color.White)
                            .liquidPress(pressedScale = 0.94f) {
                                permissionLauncher.launch(Manifest.permission.CAMERA)
                            }
                            .padding(horizontal = 20.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = s.scannerPermGrant,
                            color = Color(0xFF141519),
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }
            }
        }

        // Viewfinder cutout mask + animated brackets + cyan liquid beam (shown whenever camera is active)
        if (hasCameraPerm) {
            val vfSizeDp: Dp = if (isLandscape) 196.dp else 234.dp
            val vfCornerDp: Dp = if (isLandscape) 24.dp else 28.dp
            val vfScaleState = animateFloatAsState(
                targetValue = if (scanState == ScanVisualState.Locked) 0.91f else 1f,
                animationSpec = spring(dampingRatio = 0.62f, stiffness = 460f),
                label = "vfScale",
            )
            val bracketColorState = animateColorAsState(
                targetValue = when (scanState) {
                    ScanVisualState.Locked -> Color(0xFF30D158)
                    ScanVisualState.Invalid -> Color(0xFFFFB340)
                    ScanVisualState.Idle -> Color(0xF0FFFFFF)
                },
                animationSpec = tween(220),
                label = "vfBracket",
            )
            val density = LocalDensity.current
            val vfCenterShiftPx = with(density) { if (isLandscape) 0f else (-26).dp.toPx() }
            val scrimColor = Color(0x9105070C)

            // Translucent dark surround with crisp rounded cutout (EvenOdd path, no offscreen layer)
            Spacer(
                modifier = Modifier
                    .fillMaxSize()
                    .drawWithCache {
                        val maskPath = Path().apply { fillType = PathFillType.EvenOdd }
                        val fullRect = Rect(0f, 0f, size.width, size.height)
                        val baseSide = vfSizeDp.toPx()
                        val baseCorner = vfCornerDp.toPx()

                        onDrawBehind {
                            val scale = vfScaleState.value
                            val side = baseSide * scale
                            val r = baseCorner * scale
                            val left = (size.width - side) * 0.5f + shakeOffset.value
                            val top = (size.height - side) * 0.5f + vfCenterShiftPx

                            maskPath.rewind()
                            maskPath.fillType = PathFillType.EvenOdd
                            maskPath.addRect(fullRect, Path.Direction.Clockwise)
                            maskPath.addRoundRect(
                                RoundRect(
                                    left = left,
                                    top = top,
                                    right = left + side,
                                    bottom = top + side,
                                    cornerRadius = CornerRadius(r, r),
                                ),
                                Path.Direction.CounterClockwise,
                            )
                            drawPath(path = maskPath, color = scrimColor)
                        }
                    },
            )

            // Viewfinder brackets, scanning beam, and lock-on badge aligned 1:1 with cutout center
            Box(
                modifier = Modifier
                    .align(Alignment.Center)
                    .offset {
                        IntOffset(
                            shakeOffset.value.roundToInt(),
                            vfCenterShiftPx.roundToInt(),
                        )
                    }
                    .size(vfSizeDp)
                    .graphicsLayer {
                        val scale = vfScaleState.value
                        scaleX = scale
                        scaleY = scale
                    },
                contentAlignment = Alignment.Center,
            ) {
                    Spacer(
                        modifier = Modifier
                            .fillMaxSize()
                            .drawWithCache {
                                val w = size.width
                                val h = size.height
                                val r = vfCornerDp.toPx()
                                val cornerRadius = CornerRadius(r, r)
                                val arm = 30.dp.toPx()
                                val idleFrameStroke = Stroke(width = 1.dp.toPx())
                                val activeFrameStroke = Stroke(width = 2.dp.toPx())
                                val bracketStroke = Stroke(
                                    width = 3.5.dp.toPx(),
                                    cap = StrokeCap.Round,
                                    join = StrokeJoin.Round,
                                )
                                val bracketsPath = Path().apply {
                                    // Top-left bracket
                                    moveTo(0f, arm)
                                    lineTo(0f, r)
                                    arcTo(Rect(0f, 0f, r * 2f, r * 2f), 180f, 90f, false)
                                    lineTo(arm, 0f)
                                    // Top-right bracket
                                    moveTo(w - arm, 0f)
                                    lineTo(w - r, 0f)
                                    arcTo(Rect(w - r * 2f, 0f, w, r * 2f), 270f, 90f, false)
                                    lineTo(w, arm)
                                    // Bottom-left bracket
                                    moveTo(0f, h - arm)
                                    lineTo(0f, h - r)
                                    arcTo(Rect(0f, h - r * 2f, r * 2f, h), 180f, -90f, false)
                                    lineTo(arm, h)
                                    // Bottom-right bracket
                                    moveTo(w - arm, h)
                                    lineTo(w - r, h)
                                    arcTo(Rect(w - r * 2f, h - r * 2f, w, h), 90f, -90f, false)
                                    lineTo(w, h - arm)
                                }

                                onDrawBehind {
                                    val stateNow = scanState
                                    val bracketColor = bracketColorState.value

                                    // Subtle inner glass frame line
                                    drawRoundRect(
                                        color = when (stateNow) {
                                            ScanVisualState.Locked -> Color(0xFF30D158)
                                            ScanVisualState.Invalid -> Color(0xFFFFB340)
                                            ScanVisualState.Idle -> Color(0x2EFFFFFF)
                                        },
                                        cornerRadius = cornerRadius,
                                        style = if (stateNow == ScanVisualState.Idle) {
                                            idleFrameStroke
                                        } else {
                                            activeFrameStroke
                                        },
                                    )

                                    drawPath(
                                        path = bracketsPath,
                                        color = bracketColor,
                                        style = bracketStroke,
                                    )
                                }
                            },
                    )

                    if (scanState != ScanVisualState.Locked) {
                        ScanBeamOverlay(Modifier.fillMaxSize())
                    }

                    // Green lock-on checkmark badge (`.vf-ok`)
                    androidx.compose.animation.AnimatedVisibility(
                        visible = scanState == ScanVisualState.Locked,
                        enter = fadeIn(tween(140)) + scaleIn(
                            initialScale = 0.65f,
                            animationSpec = spring(dampingRatio = 0.58f, stiffness = 460f),
                        ),
                        exit = fadeOut(tween(100)),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(58.dp)
                                .shadow(
                                    elevation = 14.dp,
                                    shape = CircleShape,
                                    ambientColor = Color(0x8C30D158),
                                    spotColor = Color(0x8C30D158),
                                )
                                .clip(CircleShape)
                                .background(
                                    Brush.linearGradient(listOf(Color(0xFF34C759), Color(0xFF20A944))),
                                ),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.Check,
                                contentDescription = null,
                                tint = Color.White,
                                modifier = Modifier.size(28.dp),
                            )
                        }
                    }
                }

            // Status hint pill positioned 18.dp below viewfinder without shifting the viewfinder center
            val pillBg = when (scanState) {
                ScanVisualState.Locked -> Color(0xC718482A)
                ScanVisualState.Invalid -> Color(0xD14E340E)
                ScanVisualState.Idle -> Color(0xA8181C26)
            }
            val pillBorder = when (scanState) {
                ScanVisualState.Locked -> Color(0x7334C759)
                ScanVisualState.Invalid -> Color(0x73FFB340)
                ScanVisualState.Idle -> Color(0x2EFFFFFF)
            }
            val pillFg = when (scanState) {
                ScanVisualState.Locked -> Color(0xFFA7F3D0)
                ScanVisualState.Invalid -> Color(0xFFFDE68A)
                ScanVisualState.Idle -> Color(0xEBFFFFFF)
            }
            Row(
                modifier = Modifier
                    .align(Alignment.Center)
                    .layout { measurable, constraints ->
                        val placeable = measurable.measure(constraints)
                        layout(placeable.width, placeable.height) {
                            val topFromCenterPx = vfCenterShiftPx + (vfSizeDp / 2 + 18.dp).toPx()
                            val y = (topFromCenterPx + placeable.height * 0.5f).roundToInt()
                            placeable.placeRelative(shakeOffset.value.roundToInt(), y)
                        }
                    }
                    .clip(RoundedCornerShape(999.dp))
                    .background(pillBg)
                    .border(0.8.dp, pillBorder, RoundedCornerShape(999.dp))
                    .padding(horizontal = 14.dp, vertical = 7.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (scanState == ScanVisualState.Locked) {
                    Icon(
                        imageVector = Icons.Rounded.Check,
                        contentDescription = null,
                        tint = pillFg,
                        modifier = Modifier.size(14.dp),
                    )
                }
                Text(
                    text = hintMessage,
                    color = pillFg,
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.Medium,
                )
            }
        }

        // Top floating Liquid Glass bar: Close / Title / Torch
        Row(
            modifier = Modifier
                .align(Alignment.TopCenter)
                .fillMaxWidth()
                .statusBarsPadding()
                .displayCutoutPadding()
                .padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            ScannerCircleButton(
                onClick = { dismiss(onClose) },
                contentDescription = s.close,
            ) {
                Icon(
                    imageVector = Icons.Rounded.Close,
                    contentDescription = null,
                    tint = Color.White,
                    modifier = Modifier.size(19.dp),
                )
            }

            Text(
                text = s.scannerTitle,
                color = Color.White,
                fontSize = 16.5.sp,
                fontWeight = FontWeight.SemiBold,
                letterSpacing = (-0.2).sp,
            )

            if (hasCameraPerm && hasTorch) {
                ScannerCircleButton(
                    active = torchOn,
                    onClick = { torchOn = !torchOn },
                    contentDescription = s.scannerTorch,
                ) {
                    Icon(
                        imageVector = if (torchOn) Icons.Rounded.FlashlightOn else Icons.Rounded.FlashlightOff,
                        contentDescription = null,
                        tint = if (torchOn) Color(0xFF16181E) else Color.White,
                        modifier = Modifier.size(18.dp),
                    )
                }
            } else {
                Spacer(Modifier.size(38.dp))
            }
        }

        // Bottom (or right-side in landscape) Liquid Glass action dock: 相册选图 + 手动粘贴码
        val dockModifier = if (isLandscape) {
            Modifier
                .align(Alignment.CenterEnd)
                .displayCutoutPadding()
                .navigationBarsPadding()
                .padding(end = 20.dp)
        } else {
            Modifier
                .align(Alignment.BottomCenter)
                .navigationBarsPadding()
                .padding(bottom = 28.dp)
        }

        val dockShape = RoundedCornerShape(if (isLandscape) 20.dp else 26.dp)
        Box(
            modifier = dockModifier
                .shadow(
                    elevation = 16.dp,
                    shape = dockShape,
                    ambientColor = Color(0xA6000000),
                    spotColor = Color(0xA6000000),
                )
                .clip(dockShape)
                .background(Color(0xAD1A1E28))
                .border(0.8.dp, Color(0x2EFFFFFF), dockShape)
                .padding(horizontal = 10.dp, vertical = 7.dp),
        ) {
            val openAlbum: () -> Unit = {
                if (!flow.closing && scanState != ScanVisualState.Locked) {
                    photoPickerLauncher.launch(
                        PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly),
                    )
                }
            }
            if (isLandscape) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    ScannerDockPill(
                        label = s.scannerPhotoPicker,
                        icon = Icons.Rounded.PhotoLibrary,
                        fullWidth = true,
                        onClick = openAlbum,
                    )
                    ScannerDockPill(
                        label = s.scannerSwitchPaste,
                        icon = Icons.Rounded.Keyboard,
                        fullWidth = true,
                        onClick = { dismiss(onSwitchToPaste) },
                    )
                }
            } else {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    ScannerDockPill(
                        label = s.scannerPhotoPicker,
                        icon = Icons.Rounded.PhotoLibrary,
                        onClick = openAlbum,
                    )
                    ScannerDockPill(
                        label = s.scannerSwitchPaste,
                        icon = Icons.Rounded.Keyboard,
                        onClick = { dismiss(onSwitchToPaste) },
                    )
                }
            }
        }
    }
}

@Composable
private fun ScannerCircleButton(
    active: Boolean = false,
    contentDescription: String,
    onClick: () -> Unit,
    content: @Composable () -> Unit,
) {
    Box(
        modifier = Modifier
            .size(38.dp)
            .shadow(8.dp, CircleShape, ambientColor = Color(0x8C000000), spotColor = Color(0x8C000000))
            .clip(CircleShape)
            .background(if (active) Color(0xE0FFD60A) else Color(0x9E1C202A))
            .border(0.8.dp, if (active) Color(0x66FFFFFF) else Color(0x33FFFFFF), CircleShape)
            .liquidPress(pressedScale = 0.90f, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        content()
    }
}

@Composable
private fun ScannerDockPill(
    label: String,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    fullWidth: Boolean = false,
    onClick: () -> Unit,
) {
    Row(
        modifier = Modifier
            .then(if (fullWidth) Modifier.width(132.dp) else Modifier)
            .height(38.dp)
            .clip(RoundedCornerShape(19.dp))
            .background(Color(0x1AFFFFFF))
            .liquidPress(pressedScale = 0.95f, onClick = onClick)
            .padding(horizontal = 15.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp, Alignment.CenterHorizontally),
    ) {
        Icon(
            imageVector = icon,
            contentDescription = null,
            tint = Color.White,
            modifier = Modifier.size(16.dp),
        )
        Text(
            text = label,
            color = Color.White,
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
        )
    }
}

@Composable
private fun ScanBeamOverlay(modifier: Modifier = Modifier) {
    val beamAnim = rememberInfiniteTransition(label = "scanBeam")
    val beamProgressState = beamAnim.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(2300, easing = FastOutSlowInEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "beamY",
    )

    Spacer(
        modifier = modifier.drawWithCache {
            val w = size.width
            val h = size.height
            val padX = 16.dp.toPx()
            val padY = 18.dp.toPx()
            val beamW = (w - padX * 2f).coerceAtLeast(0f)
            val travelH = h - padY * 2f
            val haloHalfH = 5.dp.toPx()
            val haloSize = Size(beamW, 10.dp.toPx())
            val coreHalfH = 1.dp.toPx()
            val coreSize = Size(beamW, 2.dp.toPx())
            val haloBrush = Brush.horizontalGradient(
                0.0f to Color.Transparent,
                0.25f to Color(0xFF38BDF8).copy(alpha = 0.38f),
                0.5f to Color.White.copy(alpha = 0.55f),
                0.75f to Color(0xFF38BDF8).copy(alpha = 0.38f),
                1.0f to Color.Transparent,
                startX = padX,
                endX = w - padX,
            )
            val coreBrush = Brush.horizontalGradient(
                0.0f to Color.Transparent,
                0.25f to Color(0xF26ED2FF).copy(alpha = 0.95f),
                0.5f to Color.White,
                0.75f to Color(0xF26ED2FF).copy(alpha = 0.95f),
                1.0f to Color.Transparent,
                startX = padX,
                endX = w - padX,
            )

            onDrawBehind {
                val beamProgress = beamProgressState.value
                val y = padY + travelH * beamProgress
                val edgeAlpha = when {
                    beamProgress < 0.12f -> beamProgress / 0.12f
                    beamProgress > 0.88f -> (1f - beamProgress) / 0.12f
                    else -> 1f
                }.coerceIn(0f, 1f)
                if (edgeAlpha <= 0f || beamW <= 0f) return@onDrawBehind

                // Soft glow halo
                drawRect(
                    brush = haloBrush,
                    topLeft = Offset(padX, y - haloHalfH),
                    size = haloSize,
                    alpha = edgeAlpha,
                )
                // Crisp 2dp center beam
                drawRect(
                    brush = coreBrush,
                    topLeft = Offset(padX, y - coreHalfH),
                    size = coreSize,
                    alpha = edgeAlpha,
                )
            }
        },
    )
}

@OptIn(ExperimentalCamera2Interop::class)
@Composable
private fun CameraPreviewAndAnalyzer(
    lifecycleOwner: androidx.lifecycle.LifecycleOwner,
    analysisPaused: AtomicBoolean,
    onCameraBound: (Camera?) -> Unit,
    onQrDetected: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val currentOnQr by rememberUpdatedState(onQrDetected)
    val currentOnCamera by rememberUpdatedState(onCameraBound)

    val previewView = remember(context) {
        PreviewView(context).apply {
            scaleType = PreviewView.ScaleType.FILL_CENTER
            implementationMode = PreviewView.ImplementationMode.PERFORMANCE
        }
    }

    DisposableEffect(lifecycleOwner, previewView) {
        val analysisExecutor = Executors.newSingleThreadExecutor()
        val mainExecutor = ContextCompat.getMainExecutor(context)
        val fastReader = createQrReader(tryInvert = false)
        val invertReader = createQrReader(tryInvert = true)
        var frameCount = 0
        var disposed = false
        val disposedAtomic = AtomicBoolean(false)
        var boundProvider: ProcessCameraProvider? = null
        var boundPreview: Preview? = null
        var boundAnalysis: ImageAnalysis? = null
        var boundCamera: Camera? = null

        val providerFuture = ProcessCameraProvider.getInstance(context)
        providerFuture.addListener({
            if (disposed || lifecycleOwner.lifecycle.currentState == Lifecycle.State.DESTROYED) {
                return@addListener
            }
            val provider = runCatching { providerFuture.get() }.getOrNull() ?: return@addListener
            val preview = Preview.Builder().build().also {
                it.surfaceProvider = previewView.surfaceProvider
            }
            val resolutionSelector = ResolutionSelector.Builder()
                .setResolutionStrategy(
                    ResolutionStrategy(
                        AndroidSize(1280, 720),
                        ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER,
                    ),
                )
                .build()
            val analyzer = ImageAnalysis.Builder()
                .setResolutionSelector(resolutionSelector)
                .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                .build()
                .also { analysis ->
                    analysis.setAnalyzer(analysisExecutor) { imageProxy ->
                        imageProxy.use { proxy ->
                            if (disposedAtomic.get() || analysisPaused.get()) return@setAnalyzer
                            val reader = if (frameCount++ % 4 == 3) invertReader else fastReader
                            val raw = runCatching {
                                reader.read(proxy)
                                    .firstNotNullOfOrNull { it.text?.takeIf(String::isNotBlank) }
                            }.getOrNull()
                            if (!raw.isNullOrBlank() && !disposedAtomic.get() && !analysisPaused.get()) {
                                mainExecutor.execute {
                                    if (!disposedAtomic.get() && !analysisPaused.get()) {
                                        currentOnQr(raw)
                                    }
                                }
                            }
                        }
                    }
                }
            runCatching {
                provider.unbindAll()
                val cam = provider.bindToLifecycle(
                    lifecycleOwner,
                    CameraSelector.DEFAULT_BACK_CAMERA,
                    preview,
                    analyzer,
                )
                boundProvider = provider
                boundPreview = preview
                boundAnalysis = analyzer
                boundCamera = cam
                currentOnCamera(cam)

                runCatching {
                    val fpsRanges = Camera2CameraInfo.from(cam.cameraInfo)
                        .getCameraCharacteristic(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
                    val variableRanges = fpsRanges
                        ?.filter { it.upper in 24..30 && it.lower < it.upper }
                        .orEmpty()
                    val bestVariableFps = variableRanges
                        .filter { it.lower >= 10 }
                        .minWithOrNull(compareBy<Range<Int>> { it.lower }.thenByDescending { it.upper })
                        ?: variableRanges.minWithOrNull(compareBy<Range<Int>> { it.lower }.thenByDescending { it.upper })
                    if (bestVariableFps != null) {
                        Camera2CameraControl.from(cam.cameraControl).setCaptureRequestOptions(
                            CaptureRequestOptions.Builder()
                                .setCaptureRequestOption(
                                    CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE,
                                    bestVariableFps,
                                )
                                .build(),
                        )
                    }
                }
                previewView.post {
                    if (disposed || previewView.width <= 0 || previewView.height <= 0) return@post
                    runCatching {
                        val point = previewView.meteringPointFactory.createPoint(
                            previewView.width * 0.5f,
                            previewView.height * 0.5f,
                        )
                        val action = FocusMeteringAction.Builder(
                            point,
                            FocusMeteringAction.FLAG_AF or FocusMeteringAction.FLAG_AE,
                        )
                            .setAutoCancelDuration(3, TimeUnit.SECONDS)
                            .build()
                        cam.cameraControl.startFocusAndMetering(action)
                    }
                }
            }.onFailure {
                runCatching { analyzer.clearAnalyzer() }
            }
        }, mainExecutor)

        onDispose {
            disposed = true
            disposedAtomic.set(true)
            runCatching { boundCamera?.cameraControl?.enableTorch(false) }
            runCatching { boundAnalysis?.clearAnalyzer() }
            runCatching {
                val uses = listOfNotNull(boundPreview, boundAnalysis).toTypedArray()
                if (uses.isNotEmpty()) boundProvider?.unbind(*uses)
            }
            analysisExecutor.shutdown()
            boundCamera = null
            boundAnalysis = null
            boundPreview = null
            boundProvider = null
            currentOnCamera(null)
        }
    }

    AndroidView(
        factory = { previewView },
        modifier = modifier.fillMaxSize(),
    )
}
