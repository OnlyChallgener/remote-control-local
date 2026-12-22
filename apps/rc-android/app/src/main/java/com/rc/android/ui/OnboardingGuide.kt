package com.rc.android.ui

import android.content.Context
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.DesktopWindows
import androidx.compose.material.icons.rounded.Keyboard
import androidx.compose.material.icons.rounded.Mouse
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.SportsEsports
import androidx.compose.material.icons.rounded.TouchApp
import androidx.compose.material.icons.rounded.Tune
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.model.TouchMode

internal enum class OnboardingModule(val key: String) {
    HubFling("hub_fling_v2"),
    FullscreenTouch("fs_touch_v2"),
    MorphKeyboard("morph_kb_v2"),
    VirtualGamepad("gamepad_v2"),
}

internal data class GuideRowItem(
    val action: String,
    val detail: String,
)

internal data class GuideSection(
    val title: String,
    val icon: ImageVector,
    val badge: String? = null,
    val items: List<GuideRowItem>,
)

/**
 * Single source of truth for all Android onboarding & guide copy (ZH + EN).
 * Synchronized with the unified Direct touch gestures and Trackpad gestures, free of raw thresholds.
 */
internal object GuideCatalog {
    fun guideSections(activeMode: TouchMode, isEn: Boolean): List<GuideSection> {
        val activeBadge = if (isEn) "Active" else "当前"
        val scroll = if (isEn) {
            GuideRowItem("Swipe two fingers together", "Scroll the remote page, or use the wheel at the bottom right")
        } else {
            GuideRowItem("双指同向滑", "滚动远端页面，也可用右下角轮盘")
        }
        val zoom = if (isEn) {
            GuideRowItem("Pinch or spread", "Zoom the local view. Keep both fingers down and drag to pan")
        } else {
            GuideRowItem("双指张合", "缩放本地画面，捏住不松手可平移")
        }
        val threeFinger = if (isEn) {
            GuideRowItem("3 or 4-finger tap", "Open keyboard bar and system keyboard")
        } else {
            GuideRowItem("三指 / 四指轻点", "展开键盘工具栏并弹出系统键盘")
        }
        val directSection = GuideSection(
            title = if (isEn) "Direct Touch" else "直触模式",
            icon = Icons.Rounded.TouchApp,
            badge = if (activeMode == TouchMode.Direct) activeBadge else null,
            items = if (isEn) {
                listOf(
                    GuideRowItem("Single tap", "Instant left-click; tap twice to double-click"),
                    GuideRowItem("One-finger swipe", "After zooming in, drag to pan without moving files"),
                    GuideRowItem("Hold 0.3s", "Release in place for right-click, or drag out for left-drag & text selection"),
                    GuideRowItem("Two-finger tap", "Right-click"),
                    scroll,
                    zoom,
                    threeFinger,
                )
            } else {
                listOf(
                    GuideRowItem("单指轻点", "即时左键单击，连点即原生双击"),
                    GuideRowItem("单指滑动", "放大后可拖动画布，不会误拖文件"),
                    GuideRowItem("按住 0.3 秒", "震动后原地松手右键，拖走切蓝环左键划选或拖拽"),
                    GuideRowItem("双指轻点", "点击右键"),
                    scroll,
                    zoom,
                    threeFinger,
                )
            },
        )
        val trackpadSection = GuideSection(
            title = if (isEn) "Trackpad Mode" else "触控板模式",
            icon = Icons.Rounded.TouchApp,
            badge = if (activeMode == TouchMode.Trackpad) activeBadge else null,
            items = if (isEn) {
                listOf(
                    GuideRowItem("Move & tap", "Slide to move cursor; single tap for left-click"),
                    GuideRowItem("Double-tap & drag", "Double-tap and hold to lock left button for dragging or text selection"),
                    GuideRowItem("2-finger tap / hold", "2-finger tap or hold-and-release for right-click"),
                    scroll,
                    zoom,
                    threeFinger,
                )
            } else {
                listOf(
                    GuideRowItem("单指滑动 / 轻点", "移动远程光标，轻点即左键单击"),
                    GuideRowItem("双击并拖拽", "双击按住不放锁定左键，拖动窗口、文件或划选文字"),
                    GuideRowItem("双指轻点 / 长按松手", "呼出右键菜单"),
                    scroll,
                    zoom,
                    threeFinger,
                )
            },
        )
        val hubAndKeyboardSection = GuideSection(
            title = if (isEn) "Hub, Capsule & Keyboard" else "导播台、悬浮胶囊与键盘",
            icon = Icons.Rounded.Keyboard,
            items = if (isEn) {
                listOf(
                    GuideRowItem("Fling window to display", "In Hub, long-press any window card and drag it into a top display to move it"),
                    GuideRowItem("Floating capsule", "Switches Touch/Trackpad, Keyboard, Rotate & Control Center (⋯); drag to snap edges"),
                    GuideRowItem("Control Center · Native multi-touch", "In Direct mode, this sends touches to Windows and locks the local view at 1:1"),
                    GuideRowItem("Dual input & 6-dot grip", "Draft edits multiline text; Aa streams live; drag right 6-dot grip to move bar"),
                    GuideRowItem("Modifier keys", "Tap once to arm, double-tap to lock, or hold with another key for a live combo"),
                    GuideRowItem("Custom keys & width", "Landscape bar defaults to 80% width; reorder keys & live-preview width in Control Center"),
                )
            } else {
                listOf(
                    GuideRowItem("甩卡片投屏", "导播台首页长按窗口卡片，直接拖进顶部显示器即可把窗口移过去"),
                    GuideRowItem("悬浮胶囊", "切触控模式、开键盘、旋转与进控制中心（⋯）；长按拖动可贴边停靠"),
                    GuideRowItem("控制中心 · 原生多点触控", "仅直触模式可用。开启后手势直传 Windows，本地画面锁定 1:1"),
                    GuideRowItem("双输入与 6 点把手", "草稿框多行编辑再发；Aa 实时直输；拖最右侧 6 点把手移动键盘条"),
                    GuideRowItem("修饰键（Ctrl/Alt/Shift）", "单击待命一次，双击锁定连发，或按住搭配其他键实时组合"),
                    GuideRowItem("自定义键位与宽度", "横屏默认 80% 宽度，在控制中心可排快捷键并 1:1 实时预览宽度"),
                )
            },
        )
        val gamepadSection = GuideSection(
            title = if (isEn) "Virtual Gamepad" else "虚拟手柄",
            icon = Icons.Rounded.SportsEsports,
            items = if (isEn) {
                listOf(
                    GuideRowItem("Open & exit", "Open via ⋯ → Gamepad (once enabled, a shortcut appears on the capsule); tap capsule or Back anytime to exit"),
                    GuideRowItem("Layout & Test mode", "Edit button positions, sizes & haptics in Control Center; tap Test to feel before saving"),
                )
            } else {
                listOf(
                    GuideRowItem("开启与退出", "在 ⋯ → 虚拟手柄 中开启（开启后胶囊会显示快捷按钮），点胶囊或系统返回键随时退出纯手柄模式"),
                    GuideRowItem("自定义与试用", "在控制中心可调每个按键位置、大小与震动，编辑模式可先点「试用」测手感"),
                )
            },
        )
        val externalMouseSection = GuideSection(
            title = if (isEn) "External Mouse & Game Mode" else "外接键鼠与游戏鼠标",
            icon = Icons.Rounded.Mouse,
            items = if (isEn) {
                listOf(
                    GuideRowItem("Auto by default", "Most 3D games switch automatically; menus restore the cursor"),
                    GuideRowItem("Camera won't turn", "Enable Game mouse in Control Center (⋯) or press Ctrl+Alt+Shift+G"),
                    GuideRowItem("Esc & force release", "Tap Esc to send to the game; hold Esc 1s to release the mouse"),
                )
            } else {
                listOf(
                    GuideRowItem("默认全自动", "大部分 3D 游戏自动切视角，按 M / Esc 开菜单自动恢复指针"),
                    GuideRowItem("视角转不动", "在控制中心（⋯）点「游戏鼠标」或按 Ctrl+Alt+Shift+G 手动开启"),
                    GuideRowItem("短按 / 长按 Esc", "短按 Esc 直接发给电脑游戏；长按 Esc 1 秒强制释放鼠标"),
                )
            },
        )
        return if (activeMode == TouchMode.Direct) {
            listOf(directSection, trackpadSection, hubAndKeyboardSection, externalMouseSection, gamepadSection)
        } else {
            listOf(trackpadSection, directSection, hubAndKeyboardSection, externalMouseSection, gamepadSection)
        }
    }
}

/**
 * Per-module persistent onboarding store:
 * - Each of the 4 teaching modules has its own independent key so updates never replay seen tutorials.
 * - Existing users (detected via legacy prefs or >1 saved devices) skip the initial Fullscreen touch
 *   tutorial unless they explicitly tap "Reset Onboarding Tips".
 */
internal object OnboardingStore {
    private const val PREFS = "rc_onboarding_v2"
    private const val KEY_SEEN_PREFIX = "seen_"
    private const val KEY_FORCE_REPLAY = "force_replay"

    private val LEGACY_PREF_FILES = listOf(
        "rc_settings",
        "rc_quality_prefs",
        "rc_fullscreen_capsule",
        "rc_virtual_gamepad_layout",
    )

    private fun isExistingUser(context: Context, savedDeviceCount: Int): Boolean {
        if (savedDeviceCount > 1) return true
        for (name in LEGACY_PREF_FILES) {
            val sp = context.getSharedPreferences(name, Context.MODE_PRIVATE)
            if (sp.all.isNotEmpty()) return true
        }
        return false
    }

    fun shouldShow(context: Context, module: OnboardingModule, savedDeviceCount: Int = 0): Boolean {
        val sp = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        if (sp.getBoolean(KEY_SEEN_PREFIX + module.key, false)) return false
        if (sp.getBoolean(KEY_FORCE_REPLAY, false)) return true
        if (module == OnboardingModule.FullscreenTouch && isExistingUser(context, savedDeviceCount)) {
            sp.edit().putBoolean(KEY_SEEN_PREFIX + module.key, true).apply()
            return false
        }
        return true
    }

    fun markSeen(context: Context, module: OnboardingModule) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_SEEN_PREFIX + module.key, true)
            .apply()
    }

    fun resetAll(context: Context) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .clear()
            .putBoolean(KEY_FORCE_REPLAY, true)
            .apply()
    }
}

private val GuideTightTextStyle = TextStyle(
    platformStyle = PlatformTextStyle(includeFontPadding = false),
    lineHeightStyle = LineHeightStyle(
        alignment = LineHeightStyle.Alignment.Center,
        trim = LineHeightStyle.Trim.Both,
    ),
)

/**
 * Module 1 (Hub): Animated card-fling-to-display tutorial overlay.
 */
@Composable
internal fun HubFlingTutorialOverlay(
    isEn: Boolean,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val inf = rememberInfiniteTransition(label = "hubFlingDemo")
    val phase by inf.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(2200, easing = FastOutSlowInEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "hubFlingPhase",
    )

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(Color(0xA6000000))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onDismiss,
            )
            .padding(20.dp),
        contentAlignment = Alignment.Center,
    ) {
        val shape = RoundedCornerShape(24.dp)
        Column(
            modifier = Modifier
                .widthIn(max = 360.dp)
                .fillMaxWidth()
                .shadow(24.dp, shape)
                .clip(shape)
                .background(Color(0xF217181E))
                .border(0.75.dp, Color(0x3DFFFFFF), shape)
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                ) {}
                .padding(18.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    imageVector = Icons.Rounded.DesktopWindows,
                    contentDescription = null,
                    tint = Color(0xFFF5F5F7),
                    modifier = Modifier.size(18.dp),
                )
                Text(
                    text = if (isEn) "Fling Window to Any Display" else "甩卡片，秒分屏",
                    color = Color.White,
                    fontSize = 15.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    style = GuideTightTextStyle,
                )
            }

            // Vivid animated canvas: window card lifted by glowing finger into Monitor 2
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(126.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .background(Color(0x990B0C10))
                    .border(0.5.dp, Color(0x26FFFFFF), RoundedCornerShape(16.dp)),
            ) {
                Canvas(modifier = Modifier.fillMaxSize()) {
                    val w = size.width
                    val h = size.height
                    val monW = w * 0.34f
                    val monH = h * 0.25f
                    val monY = h * 0.12f
                    val mon1X = w * 0.12f
                    val mon2X = w * 0.54f

                    // Drop phase: 0..0.2 hold, 0.2..0.75 drag arc, 0.75..1.0 landed glow
                    val dragT = ((phase - 0.18f) / 0.56f).coerceIn(0f, 1f)
                    val landed = phase >= 0.72f

                    // Monitor 1 pill
                    drawRoundRect(
                        color = Color(0x24FFFFFF),
                        topLeft = Offset(mon1X, monY),
                        size = Size(monW, monH),
                        cornerRadius = CornerRadius(10.dp.toPx(), 10.dp.toPx()),
                    )
                    drawRoundRect(
                        color = Color(0x40FFFFFF),
                        topLeft = Offset(mon1X, monY),
                        size = Size(monW, monH),
                        cornerRadius = CornerRadius(10.dp.toPx(), 10.dp.toPx()),
                        style = Stroke(width = 1.dp.toPx()),
                    )

                    // Monitor 2 pill (lights up as target!)
                    drawRoundRect(
                        color = if (landed) Color(0x4DFFFFFF) else Color(0x24FFFFFF),
                        topLeft = Offset(mon2X, monY),
                        size = Size(monW, monH),
                        cornerRadius = CornerRadius(10.dp.toPx(), 10.dp.toPx()),
                    )
                    drawRoundRect(
                        color = if (landed) Color.White else Color(0x4DFFFFFF),
                        topLeft = Offset(mon2X, monY),
                        size = Size(monW, monH),
                        cornerRadius = CornerRadius(10.dp.toPx(), 10.dp.toPx()),
                        style = Stroke(width = if (landed) 1.8.dp.toPx() else 1.dp.toPx()),
                    )

                    // Dashed flight path from bottom-left card to Monitor 2
                    val startCenter = Offset(w * 0.30f, h * 0.76f)
                    val endCenter = Offset(mon2X + monW / 2f, monY + monH / 2f)
                    drawLine(
                        color = Color(0x45FFFFFF),
                        start = startCenter,
                        end = endCenter,
                        strokeWidth = 1.5.dp.toPx(),
                        cap = StrokeCap.Round,
                        pathEffect = PathEffect.dashPathEffect(floatArrayOf(8f, 8f), 0f),
                    )

                    // Moving window card
                    val curX = startCenter.x + (endCenter.x - startCenter.x) * dragT
                    val curY = startCenter.y + (endCenter.y - startCenter.y) * dragT -
                        kotlin.math.sin(dragT * Math.PI).toFloat() * h * 0.10f
                    val cardScale = 1f - 0.36f * dragT
                    val cardW = w * 0.26f * cardScale
                    val cardH = h * 0.26f * cardScale
                    val cardAlpha = if (phase > 0.86f) ((1f - phase) / 0.14f).coerceIn(0f, 1f) else 1f
                    drawRoundRect(
                        color = Color(0xE62A2D36).copy(alpha = cardAlpha),
                        topLeft = Offset(curX - cardW / 2f, curY - cardH / 2f),
                        size = Size(cardW, cardH),
                        cornerRadius = CornerRadius(8.dp.toPx(), 8.dp.toPx()),
                    )
                    drawRoundRect(
                        color = Color.White.copy(alpha = 0.75f * cardAlpha),
                        topLeft = Offset(curX - cardW / 2f, curY - cardH / 2f),
                        size = Size(cardW, cardH),
                        cornerRadius = CornerRadius(8.dp.toPx(), 8.dp.toPx()),
                        style = Stroke(width = 1.2.dp.toPx()),
                    )

                    // Glowing finger dot
                    val fingerAlpha = if (phase > 0.80f) ((1f - phase) / 0.20f).coerceIn(0f, 1f) else 0.95f
                    drawCircle(
                        color = Color(0x45FFFFFF).copy(alpha = 0.45f * fingerAlpha),
                        radius = 12.dp.toPx(),
                        center = Offset(curX, curY),
                    )
                    drawCircle(
                        color = Color.White.copy(alpha = fingerAlpha),
                        radius = 5.dp.toPx(),
                        center = Offset(curX, curY),
                    )
                }
            }

            Text(
                text = if (isEn) {
                    "Long-press any running window card below and drag it onto a top display pill or preview to move it there instantly."
                } else {
                    "长按下方任意运行中的窗口卡片，直接拖进顶部显示器或画面预览框，就能把窗口秒移过去。"
                },
                color = Color(0xCCEBEBF5),
                fontSize = 12.5.sp,
                lineHeight = 18.sp,
            )

            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(40.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(Color(0xFFF5F5F7))
                    .clickable(onClick = onDismiss),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = if (isEn) "Got it" else "知道了",
                    color = Color(0xFF141519),
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                    style = GuideTightTextStyle,
                )
            }
        }
    }
}

private enum class GestureAnimKind {
    Tap,
    Pan,
    HoldRightOrSelect,
    TwoFinger,
    TrackpadMoveTap,
    DoubleTapDrag,
    TwoFingerRight,
}

private data class GestureDemoTile(
    val title: String,
    val desc: String,
    val anim: GestureAnimKind,
)

/**
 * Module 2 (Fullscreen): Vivid full-screen dimmed gesture tutorial with live finger/ring animations.
 * Defaults to the user's current TouchMode and allows switching between Direct & Trackpad.
 */
@Composable
internal fun FullscreenGestureTutorialOverlay(
    initialMode: TouchMode,
    isEn: Boolean,
    isLandscape: Boolean,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
) {
    var previewMode by remember(initialMode) { mutableStateOf(initialMode) }
    val inf = rememberInfiniteTransition(label = "gestureTutorialAnim")
    val tick = inf.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(2400, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "gestureTick",
    )

    val tiles = remember(previewMode, isEn) {
        val twoFinger = GestureDemoTile(
            if (isEn) "Two Fingers" else "双指手势",
            if (isEn) "Swipe together or use the wheel to scroll remotely. Pinch to zoom locally; drag while pinching to pan."
            else "同向滑或用右下轮盘滚动远端页面。张合缩放本地画面，捏住可平移。",
            GestureAnimKind.TwoFinger,
        )
        if (previewMode == TouchMode.Direct) {
            if (isEn) {
                listOf(
                    GestureDemoTile("Tap", "Tap to click, double-tap to double-click. Two-finger tap: right-click.", GestureAnimKind.Tap),
                    GestureDemoTile("1-Finger Swipe", "Zoom in, then drag to pan the view", GestureAnimKind.Pan),
                    GestureDemoTile("Hold 0.3s", "Release for right-click; drag out for left-drag", GestureAnimKind.HoldRightOrSelect),
                    twoFinger,
                )
            } else {
                listOf(
                    GestureDemoTile("轻点", "单指轻点左键，连点双击；双指轻点右键", GestureAnimKind.Tap),
                    GestureDemoTile("单指滑动", "放大后可拖动画布", GestureAnimKind.Pan),
                    GestureDemoTile("按住 0.3 秒", "松手右键；拖走切蓝环划选或拖拽", GestureAnimKind.HoldRightOrSelect),
                    twoFinger,
                )
            }
        } else {
            if (isEn) {
                listOf(
                    GestureDemoTile("Move & Tap", "Slide to move cursor; tap for left-click", GestureAnimKind.TrackpadMoveTap),
                    GestureDemoTile("Double-Tap Drag", "Double-tap & hold to lock left button & drag", GestureAnimKind.DoubleTapDrag),
                    GestureDemoTile("Right-Click", "2-finger tap or hold-and-release", GestureAnimKind.TwoFingerRight),
                    twoFinger,
                )
            } else {
                listOf(
                    GestureDemoTile("单指移光标", "滑动控指针，轻点左键单击", GestureAnimKind.TrackpadMoveTap),
                    GestureDemoTile("双击并拖拽", "双击按住锁定左键，拖拽或框选", GestureAnimKind.DoubleTapDrag),
                    GestureDemoTile("呼出右键", "双指轻点或长按后松手", GestureAnimKind.TwoFingerRight),
                    twoFinger,
                )
            }
        }
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(Color(0xB3000000))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onDismiss,
            )
            .statusBarsPadding()
            .navigationBarsPadding()
            .padding(horizontal = 16.dp, vertical = 14.dp),
        contentAlignment = Alignment.Center,
    ) {
        val shape = RoundedCornerShape(24.dp)
        Column(
            modifier = Modifier
                .widthIn(max = if (isLandscape) 600.dp else 390.dp)
                .fillMaxWidth()
                .shadow(24.dp, shape)
                .clip(shape)
                .background(Color(0xF215161C))
                .border(0.75.dp, Color(0x3DFFFFFF), shape)
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                ) {}
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            // Header row: title + Direct/Trackpad segmented pill + Skip
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = if (isEn) "Touch Guide" else "触控手势教学",
                    color = Color.White,
                    fontSize = 15.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    style = GuideTightTextStyle,
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color(0x1CFFFFFF))
                            .padding(2.dp),
                    ) {
                        listOf(
                            TouchMode.Direct to (if (isEn) "Direct" else "直触"),
                            TouchMode.Trackpad to (if (isEn) "Trackpad" else "触控板"),
                        ).forEach { (mode, label) ->
                            val sel = previewMode == mode
                            Box(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(999.dp))
                                    .background(if (sel) Color(0xFFF5F5F7) else Color.Transparent)
                                    .clickable { previewMode = mode }
                                    .padding(horizontal = 9.dp, vertical = 4.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text = label,
                                    color = if (sel) Color(0xFF141519) else Color(0xB8EBEBF5),
                                    fontSize = 11.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    style = GuideTightTextStyle,
                                )
                            }
                        }
                    }
                    Text(
                        text = if (isEn) "Skip" else "跳过",
                        color = Color(0x99EBEBF5),
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .clickable(onClick = onDismiss)
                            .padding(horizontal = 6.dp, vertical = 4.dp),
                        style = GuideTightTextStyle,
                    )
                }
            }

            // 2x2 animated gesture grid
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                for (rowIdx in 0 until 2) {
                    Row(
                        modifier = Modifier.fillMaxWidth().height(IntrinsicSize.Max),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        for (colIdx in 0 until 2) {
                            val tile = tiles[rowIdx * 2 + colIdx]
                            GestureDemoCard(
                                tile = tile,
                                tickState = tick,
                                compact = isLandscape,
                                modifier = Modifier.weight(1f).fillMaxHeight(),
                            )
                        }
                    }
                }
            }

            // Capsule quick callout + Primary CTA
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(Color(0x12FFFFFF))
                    .border(0.5.dp, Color(0x24FFFFFF), RoundedCornerShape(14.dp))
                    .padding(horizontal = 10.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    imageVector = Icons.Rounded.Tune,
                    contentDescription = null,
                    tint = Color(0xD9FFFFFF),
                    modifier = Modifier.size(15.dp),
                )
                Text(
                    text = if (isEn) {
                        "Top floating capsule switches Touch / Keyboard / Rotate & Control Center (⋯); drag to snap edges."
                    } else {
                        "顶部悬浮胶囊可随时切触控模式、开键盘、旋转与进控制中心（⋯）（长按拖动可贴边）。"
                    },
                    color = Color(0xCCEBEBF5),
                    fontSize = 11.sp,
                    lineHeight = 15.sp,
                    modifier = Modifier.weight(1f),
                )
                Box(
                    modifier = Modifier
                        .height(34.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0xFFF5F5F7))
                        .clickable(onClick = onDismiss)
                        .padding(horizontal = 16.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = if (isEn) "Start" else "开始使用",
                        color = Color(0xFF141519),
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                        style = GuideTightTextStyle,
                    )
                }
            }
        }
    }
}

@Composable
private fun GestureDemoCard(
    tile: GestureDemoTile,
    tickState: State<Float>,
    compact: Boolean,
    modifier: Modifier = Modifier,
) {
    val cardShape = RoundedCornerShape(14.dp)
    Column(
        modifier = modifier
            .clip(cardShape)
            .background(Color(0x12FFFFFF))
            .border(0.5.dp, Color(0x26FFFFFF), cardShape)
            .padding(horizontal = 10.dp, vertical = if (compact) 7.dp else 9.dp),
        verticalArrangement = Arrangement.spacedBy(if (compact) 4.dp else 6.dp),
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(if (compact) 44.dp else 54.dp)
                .clip(RoundedCornerShape(10.dp))
                .background(Color(0x8A0B0C10)),
        ) {
            Canvas(modifier = Modifier.fillMaxSize()) {
                val cx = size.width * 0.5f
                val cy = size.height * 0.52f
                val tick = tickState.value
                when (tile.anim) {
                    GestureAnimKind.Tap -> {
                        val pulse = (tick * 2f) % 1f
                        val r = 6.dp.toPx() + 14.dp.toPx() * pulse
                        drawCircle(
                            color = Color.White.copy(alpha = (1f - pulse) * 0.6f),
                            radius = r,
                            center = Offset(cx, cy),
                            style = Stroke(width = 1.5.dp.toPx()),
                        )
                        drawCircle(Color.White, radius = 5.dp.toPx(), center = Offset(cx, cy))
                    }
                    GestureAnimKind.Pan -> {
                        val p = ((tick * 1.2f) % 1f).coerceIn(0f, 1f)
                        val sx = size.width * 0.25f
                        val ex = size.width * 0.75f
                        val x = sx + (ex - sx) * p
                        drawLine(
                            color = Color(0x4DFFFFFF),
                            start = Offset(sx, cy),
                            end = Offset(x, cy),
                            strokeWidth = 3.dp.toPx(),
                            cap = StrokeCap.Round,
                        )
                        drawCircle(Color(0x40FFFFFF), radius = 10.dp.toPx(), center = Offset(x, cy))
                        drawCircle(Color.White, radius = 5.dp.toPx(), center = Offset(x, cy))
                    }
                    GestureAnimKind.HoldRightOrSelect -> {
                        // Phase 1 (0..0.42): hold hollow ring; Phase 2 (0.42..1.0): blue solid ring + upper crosshair dragging
                        val startX = size.width * 0.30f
                        val endX = size.width * 0.74f
                        val holdDone = tick >= 0.42f
                        val dragT = ((tick - 0.42f) / 0.48f).coerceIn(0f, 1f)
                        val x = startX + (endX - startX) * dragT
                        // Highlighted text bar when dragging
                        if (holdDone && dragT > 0.05f) {
                            drawRoundRect(
                                color = Color(0x4D3B82F6),
                                topLeft = Offset(startX, cy - 16.dp.toPx()),
                                size = Size((x - startX).coerceAtLeast(4f), 8.dp.toPx()),
                                cornerRadius = CornerRadius(4.dp.toPx(), 4.dp.toPx()),
                            )
                        }
                        if (!holdDone) {
                            val ringP = (tick / 0.42f).coerceIn(0f, 1f)
                            drawCircle(
                                color = Color.White.copy(alpha = 0.85f),
                                radius = (8.dp.toPx() + 6.dp.toPx() * ringP),
                                center = Offset(startX, cy + 4.dp.toPx()),
                                style = Stroke(width = 2.dp.toPx()),
                            )
                            drawCircle(Color.White, radius = 4.5.dp.toPx(), center = Offset(startX, cy + 4.dp.toPx()))
                        } else {
                            // Blue drag ring
                            drawCircle(Color(0xFF3B82F6), radius = 8.dp.toPx(), center = Offset(x, cy + 4.dp.toPx()))
                        }
                    }
                    GestureAnimKind.TwoFinger -> {
                        val spread = 8.dp.toPx() + 14.dp.toPx() * kotlin.math.abs(kotlin.math.sin(tick * Math.PI)).toFloat()
                        drawCircle(Color(0x3BFFFFFF), radius = 8.dp.toPx(), center = Offset(cx - spread, cy))
                        drawCircle(Color.White, radius = 4.5.dp.toPx(), center = Offset(cx - spread, cy))
                        drawCircle(Color(0x3BFFFFFF), radius = 8.dp.toPx(), center = Offset(cx + spread, cy))
                        drawCircle(Color.White, radius = 4.5.dp.toPx(), center = Offset(cx + spread, cy))
                    }
                    GestureAnimKind.TrackpadMoveTap -> {
                        val p = kotlin.math.sin(tick * Math.PI).toFloat()
                        val x = size.width * (0.28f + 0.44f * p)
                        drawCircle(Color(0x3BFFFFFF), radius = 9.dp.toPx(), center = Offset(x, cy))
                        drawCircle(Color.White, radius = 4.5.dp.toPx(), center = Offset(x, cy))
                    }
                    GestureAnimKind.DoubleTapDrag -> {
                        val dragT = ((tick - 0.35f) / 0.55f).coerceIn(0f, 1f)
                        val sx = size.width * 0.28f
                        val ex = size.width * 0.74f
                        val x = sx + (ex - sx) * dragT
                        if (tick < 0.35f) {
                            val r = 6.dp.toPx() + 10.dp.toPx() * ((tick / 0.175f) % 1f)
                            drawCircle(Color.White.copy(alpha = 0.7f), radius = r, center = Offset(sx, cy), style = Stroke(1.5.dp.toPx()))
                        } else {
                            drawLine(Color(0x66FFFFFF), Offset(sx, cy), Offset(x, cy), 3.dp.toPx(), StrokeCap.Round)
                        }
                        drawCircle(Color.White, radius = 5.dp.toPx(), center = Offset(x, cy))
                    }
                    GestureAnimKind.TwoFingerRight -> {
                        val pulse = (tick * 2f) % 1f
                        val gap = 10.dp.toPx()
                        listOf(cx - gap, cx + gap).forEach { fx ->
                            drawCircle(
                                color = Color.White.copy(alpha = (1f - pulse) * 0.55f),
                                radius = 5.dp.toPx() + 9.dp.toPx() * pulse,
                                center = Offset(fx, cy),
                                style = Stroke(1.3.dp.toPx()),
                            )
                            drawCircle(Color.White, radius = 4.2.dp.toPx(), center = Offset(fx, cy))
                        }
                    }
                }
            }
        }
        Text(
            text = tile.title,
            color = Color.White,
            fontSize = 12.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
            style = GuideTightTextStyle,
        )
        Text(
            text = tile.desc,
            color = Color(0xADEBEBF5),
            fontSize = 10.5.sp,
            lineHeight = 14.sp,
        )
    }
}

/**
 * Module 3 (MorphKeyboardBar): Spotlight tutorial positioned right below the lit real keyboard bar.
 */
@Composable
internal fun MorphKeyboardTutorialOverlay(
    isEn: Boolean,
    barBottomDp: Dp,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Box(
        modifier = modifier
            .fillMaxSize()
            .background(Color(0x9E000000))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onDismiss,
            )
            .padding(top = barBottomDp.coerceIn(56.dp, 130.dp), start = 16.dp, end = 16.dp, bottom = 16.dp),
        contentAlignment = Alignment.TopCenter,
    ) {
        val shape = RoundedCornerShape(20.dp)
        Column(
            modifier = Modifier
                .widthIn(max = 420.dp)
                .fillMaxWidth()
                .shadow(20.dp, shape)
                .clip(shape)
                .background(Color(0xF217181E))
                .border(0.75.dp, Color(0x3DFFFFFF), shape)
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                ) {}
                .padding(15.dp),
            verticalArrangement = Arrangement.spacedBy(9.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    imageVector = Icons.Rounded.Keyboard,
                    contentDescription = null,
                    tint = Color(0xFFF5F5F7),
                    modifier = Modifier.size(17.dp),
                )
                Text(
                    text = if (isEn) "Floating Keyboard Bar" else "变形键盘条玩法",
                    color = Color.White,
                    fontSize = 14.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    style = GuideTightTextStyle,
                )
            }
            TutorialBullet(
                title = if (isEn) "Draft · Aa · Full PC Keyboard" else "草稿框 · Aa 直输 · PC 全键盘",
                body = if (isEn) {
                    "Tap the input box for multiline drafts; Aa streams keystrokes live; keyboard icon opens the full PC layout."
                } else {
                    "点输入框可写多行草稿再发；点 Aa 实时直输上屏；右侧键盘图标呼出完整 PC 键盘。"
                },
            )
            TutorialBullet(
                title = if (isEn) "Right 6-Dot Grip" else "最右侧 6 点把手",
                body = if (isEn) {
                    "Hold & drag the 6-dot handle on the right edge to place the bar anywhere."
                } else {
                    "按住最右侧 6 个点可直接拖到屏幕任意位置。"
                },
            )
            TutorialBullet(
                title = if (isEn) "Modifier Keys" else "修饰键用法",
                body = if (isEn) {
                    "Tap once to arm for the next key, double-tap to lock, or hold with another key for a live combo."
                } else {
                    "单击待命一次，双击锁定连发，或按住搭配其他键实时组合。"
                },
            )
            TutorialBullet(
                title = if (isEn) "Custom Shortcuts & Width" else "自定义键位与横屏宽度",
                body = if (isEn) {
                    "Landscape width defaults to 80%. Reorder shortcuts or live-preview width in Control Center → Keyboard Shortcuts."
                } else {
                    "横屏默认已加宽至 80%；想增删排序或微调宽度，进控制中心 → 自定义键盘快捷键即可 1:1 实时预览。"
                },
            )
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(36.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(Color(0xFFF5F5F7))
                    .clickable(onClick = onDismiss),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = if (isEn) "Got it" else "知道了",
                    color = Color(0xFF141519),
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    style = GuideTightTextStyle,
                )
            }
        }
    }
}

/**
 * Module 4 (Virtual Gamepad): First-open teaching overlay explaining exit, layout edit & Test mode.
 */
@Composable
internal fun VirtualGamepadTutorialOverlay(
    isEn: Boolean,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Box(
        modifier = modifier
            .fillMaxSize()
            .background(Color(0xA6000000))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onDismiss,
            )
            .padding(20.dp),
        contentAlignment = Alignment.Center,
    ) {
        val shape = RoundedCornerShape(22.dp)
        Column(
            modifier = Modifier
                .widthIn(max = 380.dp)
                .fillMaxWidth()
                .shadow(22.dp, shape)
                .clip(shape)
                .background(Color(0xF217181E))
                .border(0.75.dp, Color(0x3DFFFFFF), shape)
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                ) {}
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    imageVector = Icons.Rounded.SportsEsports,
                    contentDescription = null,
                    tint = Color(0xFFF5F5F7),
                    modifier = Modifier.size(18.dp),
                )
                Text(
                    text = if (isEn) "Virtual Gamepad Tips" else "虚拟手柄上手",
                    color = Color.White,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                    style = GuideTightTextStyle,
                )
            }
            TutorialBullet(
                title = if (isEn) "Exit Anytime" else "随时退出不卡死",
                body = if (isEn) {
                    "Tap the top floating capsule or press system Back anytime to leave pure gamepad mode."
                } else {
                    "点顶部悬浮胶囊或按系统返回键，随时可以退出纯手柄模式。"
                },
            )
            TutorialBullet(
                title = if (isEn) "Customize Layout & Haptics" else "自定义键位与震动",
                body = if (isEn) {
                    "Open Control Center → Gamepad to adjust every button's position, size, opacity and vibration."
                } else {
                    "进控制中心 → 虚拟手柄，可以逐个拖动按键位置、调大小、透明度和震动强度。"
                },
            )
            TutorialBullet(
                title = if (isEn) "Try Before Saving" else "先「试用」再保存",
                body = if (isEn) {
                    "Inside the layout editor, tap Test to try sticks & buttons locally before saving."
                } else {
                    "编辑布局时点「试用」，可以先在本地直接测摇杆和按键手感，满意再保存。"
                },
            )
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(38.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(Color(0xFFF5F5F7))
                    .clickable(onClick = onDismiss),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = if (isEn) "Start Playing" else "开始使用",
                    color = Color(0xFF141519),
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    style = GuideTightTextStyle,
                )
            }
        }
    }
}

@Composable
private fun TutorialBullet(
    title: String,
    body: String,
) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(Color(0x10FFFFFF))
            .padding(horizontal = 10.dp, vertical = 7.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(
            text = title,
            color = Color(0xFFF5F5F7),
            fontSize = 11.5.sp,
            fontWeight = FontWeight.SemiBold,
            style = GuideTightTextStyle,
        )
        Text(
            text = body,
            color = Color(0xB3EBEBF5),
            fontSize = 11.sp,
            lineHeight = 15.sp,
        )
    }
}

/**
 * Control Center "操作指南" cheat-sheet page with on-demand animated gesture demo button & reset.
 */
@Composable
internal fun ControlCenterGuidePage(
    activeMode: TouchMode,
    isEn: Boolean,
    onBack: () -> Unit,
    onReplayTouchDemo: () -> Unit,
    onResetGuide: () -> Unit,
    macHost: Boolean = false,
) {
    val sections = if (macHost) macGuideSections(activeMode, isEn) else GuideCatalog.guideSections(activeMode, isEn)
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(bottom = 2.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(7.dp),
                modifier = Modifier.weight(1f),
            ) {
                Box(
                    modifier = Modifier
                        .height(26.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0x1AFFFFFF))
                        .border(0.5.dp, Color(0x1AFFFFFF), RoundedCornerShape(999.dp))
                        .clickable(onClick = onBack)
                        .padding(start = 7.dp, end = 10.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = if (isEn) "‹ Back" else "‹ 返回",
                        color = Color.White,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                        style = GuideTightTextStyle,
                    )
                }
                Text(
                    text = if (isEn) "Gesture & UI Guide" else "操作指南",
                    color = Color.White,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    style = GuideTightTextStyle,
                )
            }
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(0.5.dp)
                .background(Color(0x17FFFFFF)),
        )

        // One-tap replay of the animated Touch Guide
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .height(36.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(Color(0xFFF5F5F7))
                .clickable(onClick = onReplayTouchDemo)
                .padding(horizontal = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.Center,
        ) {
            Icon(
                imageVector = Icons.Rounded.PlayArrow,
                contentDescription = null,
                tint = Color(0xFF141519),
                modifier = Modifier.size(16.dp),
            )
            Spacer(modifier = Modifier.size(4.dp))
            Text(
                text = if (isEn) "Play Animated Touch Tutorial" else "观看触控动画教学",
                color = Color(0xFF141519),
                fontSize = 12.sp,
                fontWeight = FontWeight.SemiBold,
                style = GuideTightTextStyle,
            )
        }

        sections.forEach { sec ->
            val cardShape = RoundedCornerShape(14.dp)
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(cardShape)
                    .background(Color(0x0DFFFFFF))
                    .border(0.5.dp, Color(0x26FFFFFF), cardShape)
                    .padding(horizontal = 10.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Icon(
                        imageVector = sec.icon,
                        contentDescription = null,
                        tint = Color(0xE6FFFFFF),
                        modifier = Modifier.size(13.5.dp),
                    )
                    Text(
                        text = sec.title,
                        color = Color(0xFFF5F5F7),
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                        style = GuideTightTextStyle,
                    )
                    if (sec.badge != null) {
                        Box(
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(Color(0xFFF5F5F7))
                                .padding(horizontal = 6.dp, vertical = 2.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = sec.badge,
                                color = Color(0xFF141519),
                                fontSize = 9.5.sp,
                                fontWeight = FontWeight.SemiBold,
                                style = GuideTightTextStyle,
                            )
                        }
                    }
                }
                sec.items.forEach { item ->
                    Column(verticalArrangement = Arrangement.spacedBy(1.5.dp)) {
                        Text(
                            text = item.action,
                            color = Color(0xE6FFFFFF),
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                            style = GuideTightTextStyle,
                        )
                        Text(
                            text = item.detail,
                            color = Color(0x99EBEBF5),
                            fontSize = 10.5.sp,
                            lineHeight = 14.sp,
                            style = GuideTightTextStyle,
                        )
                    }
                }
            }
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(34.dp)
                .clip(RoundedCornerShape(11.dp))
                .background(Color(0x14FFFFFF))
                .border(0.5.dp, Color(0x26FFFFFF), RoundedCornerShape(11.dp))
                .clickable(onClick = onResetGuide),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = if (isEn) "Reset All Tutorials" else "重置全部教学提示",
                color = Color(0xCCFFFFFF),
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
                style = GuideTightTextStyle,
            )
        }
    }
}
