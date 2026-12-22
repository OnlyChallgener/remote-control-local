package com.rc.android.model

import androidx.compose.runtime.Immutable

import androidx.compose.ui.graphics.ImageBitmap
import com.rc.android.input.KBM_DEFAULT_PROFILE_ID
import java.util.Locale

enum class AppLayer {
    Devices,
    Hub,
    Fullscreen,
}

enum class TouchMode(val prefValue: String) {
    Trackpad("trackpad"),
    Direct("direct"),
    ;

    companion object {
        fun fromPref(raw: String?): TouchMode = when (raw) {
            "direct" -> Direct
            else -> Trackpad
        }
    }
}

enum class FullscreenOrientation(val prefValue: String) {
    Auto("auto"),
    Landscape("landscape"),
    Portrait("portrait"),
    ;

    companion object {
        fun fromPref(raw: String?): FullscreenOrientation = when (raw) {
            "landscape" -> Landscape
            "portrait" -> Portrait
            else -> Auto
        }
    }
}

enum class ThemeMode(val prefValue: String) {
    System("system"),
    Light("light"),
    Dark("dark"),
    ;

    companion object {
        fun fromPref(raw: String?): ThemeMode = when (raw) {
            "light" -> Light
            "dark" -> Dark
            else -> System
        }
    }
}

enum class AppLanguage(val prefValue: String) {
    System("system"),
    Zh("zh"),
    En("en"),
    ;

    companion object {
        fun fromPref(raw: String?): AppLanguage = when (raw) {
            "zh" -> Zh
            "en" -> En
            else -> System
        }
    }
}

enum class HapticLevel(val prefValue: String) {
    OFF("off"),
    LIGHT("light"),
    MEDIUM("medium"),
    STRONG("strong"),
    ;

    fun next(): HapticLevel = when (this) {
        OFF -> LIGHT
        LIGHT -> MEDIUM
        MEDIUM -> STRONG
        STRONG -> OFF
    }

    companion object {
        fun fromPref(raw: String?): HapticLevel = when (raw) {
            "off" -> OFF
            "light" -> LIGHT
            "strong" -> STRONG
            else -> MEDIUM
        }
    }
}

@Immutable
data class FeedbackPrefs(
    val trackpadRipple: Boolean = true,
    val trackpadHoldRing: Boolean = true,
    val trackpadHaptic: HapticLevel = HapticLevel.MEDIUM,
    val directRipple: Boolean = true,
    val directHoldRing: Boolean = true,
    val directHaptic: HapticLevel = HapticLevel.MEDIUM,
    val nativeTouchHaptic: HapticLevel = HapticLevel.MEDIUM,
    val keyboardWheelHaptic: HapticLevel = HapticLevel.MEDIUM,
    val uiHaptic: HapticLevel = HapticLevel.MEDIUM,
    val showScrollWheel: Boolean = true,
    val showPanWheel: Boolean = true,
    val threeFingerAutoIme: Boolean = true,
    val tapTextAutoIme: Boolean = false,
) {
    fun hasHoldCueWarning(): Boolean =
        (!trackpadHoldRing && trackpadHaptic == HapticLevel.OFF) ||
            (!directHoldRing && directHaptic == HapticLevel.OFF)

    fun toPrefMap(): Map<String, String> = mapOf(
        KEY_TRACKPAD_RIPPLE to trackpadRipple.toString(),
        KEY_TRACKPAD_HOLD_RING to trackpadHoldRing.toString(),
        KEY_TRACKPAD_HAPTIC to trackpadHaptic.prefValue,
        KEY_DIRECT_RIPPLE to directRipple.toString(),
        KEY_DIRECT_HOLD_RING to directHoldRing.toString(),
        KEY_DIRECT_HAPTIC to directHaptic.prefValue,
        KEY_NATIVE_TOUCH_HAPTIC to nativeTouchHaptic.prefValue,
        KEY_KEYBOARD_WHEEL_HAPTIC to keyboardWheelHaptic.prefValue,
        KEY_UI_HAPTIC to uiHaptic.prefValue,
        KEY_SHOW_SCROLL_WHEEL to showScrollWheel.toString(),
        KEY_SHOW_PAN_WHEEL to showPanWheel.toString(),
        KEY_THREE_FINGER_AUTO_IME to threeFingerAutoIme.toString(),
        KEY_TAP_TEXT_AUTO_IME to tapTextAutoIme.toString(),
    )

    companion object {
        const val PREFS_NAME = "rc_feedback_prefs"
        const val KEY_TRACKPAD_RIPPLE = "trackpad_ripple"
        const val KEY_TRACKPAD_HOLD_RING = "trackpad_hold_ring"
        const val KEY_TRACKPAD_HAPTIC = "trackpad_haptic"
        const val KEY_DIRECT_RIPPLE = "direct_ripple"
        const val KEY_DIRECT_HOLD_RING = "direct_hold_ring"
        const val KEY_DIRECT_HAPTIC = "direct_haptic"
        const val KEY_NATIVE_TOUCH_HAPTIC = "native_touch_haptic"
        const val KEY_KEYBOARD_WHEEL_HAPTIC = "keyboard_wheel_haptic"
        const val KEY_UI_HAPTIC = "ui_haptic"
        const val KEY_SHOW_SCROLL_WHEEL = "show_scroll_wheel"
        const val KEY_SHOW_PAN_WHEEL = "show_pan_wheel"
        const val KEY_THREE_FINGER_AUTO_IME = "three_finger_auto_ime"
        const val KEY_TAP_TEXT_AUTO_IME = "tap_text_auto_ime"

        fun fromPrefReader(
            readBool: (String, Boolean) -> Boolean,
            readString: (String) -> String?,
        ): FeedbackPrefs = FeedbackPrefs(
            trackpadRipple = readBool(KEY_TRACKPAD_RIPPLE, true),
            trackpadHoldRing = readBool(KEY_TRACKPAD_HOLD_RING, true),
            trackpadHaptic = HapticLevel.fromPref(readString(KEY_TRACKPAD_HAPTIC)),
            directRipple = readBool(KEY_DIRECT_RIPPLE, true),
            directHoldRing = readBool(KEY_DIRECT_HOLD_RING, true),
            directHaptic = HapticLevel.fromPref(readString(KEY_DIRECT_HAPTIC)),
            nativeTouchHaptic = HapticLevel.fromPref(readString(KEY_NATIVE_TOUCH_HAPTIC)),
            keyboardWheelHaptic = HapticLevel.fromPref(readString(KEY_KEYBOARD_WHEEL_HAPTIC)),
            uiHaptic = HapticLevel.fromPref(readString(KEY_UI_HAPTIC)),
            showScrollWheel = readBool(KEY_SHOW_SCROLL_WHEEL, true),
            showPanWheel = readBool(KEY_SHOW_PAN_WHEEL, true),
            threeFingerAutoIme = readBool(KEY_THREE_FINGER_AUTO_IME, true),
            tapTextAutoIme = readBool(KEY_TAP_TEXT_AUTO_IME, false),
        )

        fun fromPrefMap(map: Map<String, String?>): FeedbackPrefs = fromPrefReader(
            readBool = { key, default -> map[key]?.toBooleanStrictOrNull() ?: default },
            readString = { key -> map[key] },
        )
    }
}

@Immutable
data class CursorGlyph(
    val bitmap: ImageBitmap,
    val width: Int,
    val height: Int,
    val displayWidth: Int,
    val displayHeight: Int,
    val hotX: Int,
    val hotY: Int,
)

enum class SessionPhase {
    Idle,
    Connecting,
    WaitingConsent,
    Connected,
    Paused,
    Disconnected,
    Error,
}

/**
 * Back on the Hub leaves at once (cancelling a dial or the wait for the
 * computer's 允许) unless a live session would be cut off; that one asks for
 * a second Back.
 */
fun SessionPhase.backLeavesAtOnce(): Boolean =
    this != SessionPhase.Connected && this != SessionPhase.Paused

@Immutable
data class DeviceItem(
    val id: String,
    val shortId: String,
    val name: String,
    val form: String = "", // "desktop", "laptop", "phone", "tablet", or ""
    val status: String, // "online", "checking", "unreachable", "offline", "refused"
    val rttMs: Int,
    val path: String,   // "direct", "relay", "public", "none"
    val onLan: Boolean,
    val remembered: Boolean,
    val hasSelfHostedRelay: Boolean = false,
    val ask: String = "none", // "none", "in", "out"
    val error: String,
) {
    val isOnline: Boolean get() = status == "online"
    val pathLabel: String
        get() = when (path) {
            "direct" -> if (onLan) "局域网直连" else "直连"
            "relay" -> "自建中转"
            "public" -> "正在尝试直连"
            else -> if (onLan) "局域网" else ""
        }
}

const val VDISP_KIND_NONE = 0
const val VDISP_KIND_PERSISTENT = 1
const val VDISP_KIND_TEMP = 2
const val VDISP_KIND_AUTO = 3

const val VDRIVER_NOT_INSTALLED = 0
const val VDRIVER_INSTALLING = 1
const val VDRIVER_INSTALLED = 2
const val VDRIVER_FAILED = 3

const val MAX_GAMEPAD_SLOTS = 4
const val GDRIVER_UNKNOWN = -1
const val GDRIVER_NOT_INSTALLED = 0
const val GDRIVER_INSTALLING = 1
const val GDRIVER_INSTALLED = 2
const val GDRIVER_FAILED = 3

const val GP_DPAD_UP = 0x0001
const val GP_DPAD_DOWN = 0x0002
const val GP_DPAD_LEFT = 0x0004
const val GP_DPAD_RIGHT = 0x0008
const val GP_START = 0x0010
const val GP_BACK = 0x0020
const val GP_LTHUMB = 0x0040
const val GP_RTHUMB = 0x0080
const val GP_LB = 0x0100
const val GP_RB = 0x0200
const val GP_GUIDE = 0x0400
const val GP_A = 0x1000
const val GP_B = 0x2000
const val GP_X = 0x4000
const val GP_Y = 0x8000

data class GamepadState(
    val slot: Int = 0,
    val activeMask: Int = 0,
    val buttons: Int = 0,
    val lt: Int = 0,
    val rt: Int = 0,
    val lx: Int = 0,
    val ly: Int = 0,
    val rx: Int = 0,
    val ry: Int = 0,
)

const val HINT_NO_DISPLAY = 1
const val HINT_RDP = 4
const val HINT_MAC_PERMISSION = 5
const val HINT_ELEVATED = 6
const val MAX_VIRTUAL_DISPLAYS = 4

@Immutable
data class MonitorInfo(
    val index: Int,
    val name: String,
    val id: String = "",
    val x: Int,
    val y: Int,
    val width: Int,
    val height: Int,
    val primary: Boolean,
    val rotation: Int,
    val hz: Int = 60,
    val isVirtual: Boolean = false,
    val kind: Int = VDISP_KIND_NONE,
    val slot: Int = 0,
    val dpiPercent: Int = 0,
    val dpiSteps: List<Int> = emptyList(),
) {
    val scaleLabel: String get() = if (dpiPercent > 0) " · $dpiPercent%" else ""

    val kindLabel: String
        get() = when (kind) {
            VDISP_KIND_PERSISTENT -> "常驻"
            VDISP_KIND_TEMP -> "临时"
            VDISP_KIND_AUTO -> "自动"
            else -> ""
        }

    val shortRes: String
        get() {
            val shortSide = minOf(width, height)
            return when {
                shortSide >= 2160 -> "4K"
                shortSide > 0 -> "${shortSide}p"
                else -> ""
            }
        }
}

@Immutable
data class RunningWindowItem(
    val hwnd: Long,
    val id: String,
    val appKey: String,
    val appName: String,
    val title: String,
    val monitor: Int = 0,
    val minimized: Boolean = false,
    val rx: Float = 0f,
    val ry: Float = 0f,
    val rw: Float = 0f,
    val rh: Float = 0f,
) {
    val hasBounds: Boolean
        get() = rw > 0.02f && rh > 0.02f
}

/**
 * Window cards keep their places while the hub is open: a tap brings the window
 * to the front on the PC, whose list then puts it first, and the card would move
 * away from under a slow second tap. New windows go first, closed ones drop out;
 * the PC's order comes back the next time the hub opens.
 */
fun keepCardOrder(shown: List<Long>, windows: List<RunningWindowItem>): List<RunningWindowItem> {
    val place = HashMap<Long, Int>(shown.size)
    shown.forEachIndexed { i, hwnd -> place[hwnd] = i }
    val (known, fresh) = windows.partition { it.hwnd in place }
    return fresh + known.sortedBy { place.getValue(it.hwnd) }
}

@Immutable
data class StreamMeta(
    val width: Int = 1920,
    val height: Int = 1080,
    val encoder: String = "",
    val fps: Int = 60,
    val maxKbps: Int = 20_000,
)

@Immutable
data class LiveStats(
    val fps: Int = 0,
    val kbps: Int = 0,
    val rttMs: Int = 0,
    val pathKind: String = "",
)

/** Where the computer's own cursor is (stream-normalized); kept out of [RcUiState] since it moves at up to 60 Hz. */
@Immutable
data class HostCursor(
    val visible: Boolean = false,
    val normX: Float = 0.5f,
    val normY: Float = 0.5f,
) {
    internal constructor(visible: Boolean, x: Int, y: Int) :
        this(visible, x.coerceIn(0, 65535) / 65535f, y.coerceIn(0, 65535) / 65535f)
}

@Immutable
data class QualityPrefs(
    /** 0 = 自动适配屏幕, 1 = 原生(显示器原分辨率), 1440 / 1080 / 720 = 限制短边 */
    val resPreset: Int = 0,
    /** 0 = 自动, 30 / 60 / 90 / 120 / 144 */
    val fpsPreset: Int = 0,
    /** 0 = 自动, 5 / 10 / 20 / 40 / 80 Mbps */
    val mbpsPreset: Int = 0,
    /** false = 省流模式 (4:2:0), true = 文字清晰 (4:4:4) */
    val yuv444: Boolean = false,
    /** false = 自动(优先直连), true = 只走自建中转 */
    val relayOnly: Boolean = false,
    /** 全屏界面常驻显示实时帧率与延迟角标 */
    val showStatsHud: Boolean = false,
)

@Immutable
data class AudioState(
    val enabled: Boolean = true,
    val volume: Int = 100,
    val lastNonzeroVol: Int = 100,
    val channels: Int = 2,
    val lossless: Boolean = false,
    val activeRateHz: Int = 48_000,
    val hostVolume: Int = 100,
    val hostLastNonzeroVol: Int = 100,
) {
    val displayVolume: Int
        get() = if (enabled) volume.coerceIn(0, 100) else 0

    val displayHostVolume: Int
        get() = hostVolume.coerceIn(0, 100)

    val statusSummary: String
        get() {
            val hostMuted = displayHostVolume == 0
            if (!enabled || volume <= 0) {
                return if (hostMuted) "未传回本机 · 对方已静音" else "未传回本机"
            }
            val parts = ArrayList<String>(4)
            parts.add(if (lossless) "无损 PCM" else "Opus")
            parts.add(if (channels == 1) "单声道" else "立体声")
            if (activeRateHz > 0) {
                val rateText = if (activeRateHz % 1000 == 0) {
                    "${activeRateHz / 1000} kHz"
                } else {
                    String.format(Locale.US, "%.1f kHz", activeRateHz / 1000.0)
                }
                parts.add(rateText)
            }
            if (hostMuted) {
                parts.add("对方已静音")
            }
            return parts.joinToString(" · ")
        }
}

@Immutable
data class VdisplayPref(
    val lastDisplayId: String = "",
    val hasAuto: Boolean = false,
    val autoMode: Boolean = true,
    val customW: Int = 1920,
    val customH: Int = 1080,
    val customHz: Int = 60,
    val autoPrivacy: Boolean = false,
    val privacyOverlay: Boolean = true,
    val lockOnDisconnect: Boolean = false,
    val rememberMonitorDpi: Boolean = false,
    val monitorDpi: Map<String, Int> = emptyMap(),
)

@Immutable
data class PhoneDisplaySpec(
    val width: Int = 1920,
    val height: Int = 1080,
    val hz: Int = 60,
)

fun normalizePhoneDisplaySpec(screenW: Int, screenH: Int, screenHz: Int): PhoneDisplaySpec {
    val long = maxOf(screenW, screenH)
    val short = minOf(screenW, screenH)
    val (w, h) = if (long >= 640 && short >= 480) {
        (long.coerceIn(1280, 3840) and 1.inv()) to (short.coerceIn(720, 2160) and 1.inv())
    } else {
        1920 to 1080
    }
    val hz = if (screenHz >= 60) screenHz.coerceIn(60, 240) else 60
    return PhoneDisplaySpec(width = w, height = h, hz = hz)
}

/** The host's rule (`vdisplay::validate_spec`): long side 1280–3840, short side 720–2160, either orientation. */
fun vdisplaySpecValid(width: Int, height: Int, hz: Int): Boolean =
    maxOf(width, height) in 1280..3840 && minOf(width, height) in 720..2160 && hz in 60..240

data class PasteFeedback(
    val ok: Boolean,
    val message: String,
)

enum class NetworkCheckLevel {
    Ok,
    Info,
    Warn,
    Error,
}

data class NetworkCheckItem(
    val id: String,
    val level: NetworkCheckLevel,
    val title: String,
    val value: String,
    val detail: String,
)

data class NetworkCheckReport(
    val ok: Boolean,
    val level: NetworkCheckLevel,
    val summary: String,
    val elapsedMs: Long,
    val checks: List<NetworkCheckItem>,
    val plainText: String,
)

sealed interface NetworkCheckPhase {
    data object Idle : NetworkCheckPhase
    data object Running : NetworkCheckPhase
    data class Done(val report: NetworkCheckReport) : NetworkCheckPhase
    data class Failed(val message: String) : NetworkCheckPhase
}

/** One self-hosted relay; `primary` marks the one set as 首选. */
@Immutable
data class OwnRelay(val url: String, val host: String, val primary: Boolean)

@Immutable
data class CursorVisualState(
    val cursorGlyphs: Map<Int, CursorGlyph> = emptyMap(),
    val currentCursorId: Int = 0,
    val cursorVisible: Boolean = true,
    val cursorHiddenSeq: Long = 0L,
    val cursorMetaKind: Int = 0, // 0 other/custom, 1 interactive/hand/resize, 2 text ibeam, 3 standard arrow
    val arrowGlyph: CursorGlyph? = null,
)

@Immutable
data class HubAssetsState(
    val appIcons: Map<String, ImageBitmap> = emptyMap(),
    val dockIcons: Map<String, com.rc.android.ui.DockIconAsset> = emptyMap(),
    val windowThumbs: Map<Long, ImageBitmap> = emptyMap(),
)

data class EasyTierRoom(val name: String, val password: String, val peers: List<String>) {
    override fun toString() = "EasyTierRoom(redacted)"
}
enum class EasyTierOp { Idle, Installing, Uninstalling }
data class EasyTierState(
    val installed: Boolean = false,
    val enabled: Boolean = false,
    val op: EasyTierOp = EasyTierOp.Idle,
    val room: EasyTierRoom? = null,
    val error: String? = null,
) {
    val busy: Boolean get() = op != EasyTierOp.Idle
}

@Immutable
data class RcUiState(
    val easyTier: EasyTierState = EasyTierState(),
    val layer: AppLayer = AppLayer.Devices,
    val localDeviceId: String = "",
    val ownRelayCount: Int = 0,
    val ownRelays: List<OwnRelay> = emptyList(),
    val activeDevice: DeviceItem? = null,
    val sessionPhase: SessionPhase = SessionPhase.Idle,
    val sessionMessage: String = "",
    val streamMeta: StreamMeta = StreamMeta(),
    val quality: QualityPrefs = QualityPrefs(),
    val audio: AudioState = AudioState(),
    val monitors: List<MonitorInfo> = emptyList(),
    val currentMonitorIndex: Int = 0,
    val windows: List<RunningWindowItem> = emptyList(),
    val activeWindow: RunningWindowItem? = null,
    val vdriverStatus: Int = VDRIVER_NOT_INSTALLED,
    val vdriverError: String = "",
    val vdisplayError: String? = null,
    val gamepadDriverStatus: Int = GDRIVER_UNKNOWN,
    val gamepadDriverError: String = "",
    val gamepadDriverBannerDismissed: Boolean = false,
    val virtualGamepadOpen: Boolean = false,
    val virtualKbmOpen: Boolean = false,
    val virtualKbmActiveProfileId: String = KBM_DEFAULT_PROFILE_ID,
    val virtualKbmRiskNoticeAcknowledged: Boolean = false,
    val physicalGamepadCount: Int = 0,
    val privacyScreen: Boolean = false,
    val privacyPhysical: Boolean = false,
    val privacyAllowed: Boolean = false,
    val privacyNotice: String = "",
    val pendingPrivacy: Boolean? = null,
    val remoteLocked: Boolean = false,
    val remoteCanUnlock: Boolean = false,
    val unlockVaultMeta: Map<String, com.rc.android.state.UnlockVaultMeta> = emptyMap(),
    val vdisplayPref: VdisplayPref = VdisplayPref(),
    val sessionMonitorDpi: Map<String, Int> = emptyMap(),
    val phoneSpec: PhoneDisplaySpec = PhoneDisplaySpec(),
    val createDisplayOpen: Boolean = false,
    val createDisplayForNoDisplay: Boolean = false,
    val noDisplayDismissed: Boolean = false,
    val hintCode: Int = 0,
    val hintMessage: String = "",
    val pasteFeedback: PasteFeedback? = null,
    val pasteBusy: Boolean = false,
    val hasFirstFrame: Boolean = false,
    val touchMode: TouchMode = TouchMode.Trackpad,
    val nativeMultiTouch: Boolean = false,
    val hostSupportsMultiTouch: Boolean = false,
    /** The host is a Mac (`Streaming::host_mac`): Mac keyboard, shortcuts and controls; no virtual displays. */
    val hostMac: Boolean = false,
    val fullscreenOrientation: FullscreenOrientation = FullscreenOrientation.Auto,
    val remoteRelativeMouse: Boolean = false,
    val toastMessage: String? = null,
    val initError: String? = null,
    /** Name computers see; empty [customName] means the phone model ([modelName]). */
    val customName: String = "",
    val modelName: String = "",
    val themeMode: ThemeMode = ThemeMode.System,
    val appLanguage: AppLanguage = AppLanguage.System,
    val feedbackPrefs: FeedbackPrefs = FeedbackPrefs(),
    val networkCheck: NetworkCheckPhase = NetworkCheckPhase.Idle,
    /** Active default-route VPN detected (excludes subnet-only virtual LANs like EasyTier/Tailscale). */
    val proxyVpnActive: Boolean = false,
) {
    val dpiMonitor: MonitorInfo?
        get() = monitors.getOrNull(currentMonitorIndex)?.takeIf {
            sessionPhase == SessionPhase.Connected && it.id.isNotEmpty() && it.dpiSteps.isNotEmpty()
        }

    /** Back on the computer list with nothing left of the last session (connect and disconnect start here). */
    fun withoutSession(): RcUiState = copy(
        layer = AppLayer.Devices,
        activeDevice = null,
        sessionPhase = SessionPhase.Idle,
        sessionMessage = "",
        monitors = emptyList(),
        currentMonitorIndex = 0,
        windows = emptyList(),
        activeWindow = null,
        vdriverStatus = VDRIVER_NOT_INSTALLED,
        vdriverError = "",
        vdisplayError = null,
        gamepadDriverStatus = GDRIVER_UNKNOWN,
        gamepadDriverError = "",
        gamepadDriverBannerDismissed = false,
        virtualGamepadOpen = false,
        virtualKbmOpen = false,
        physicalGamepadCount = 0,
        privacyScreen = false,
        privacyPhysical = false,
        privacyAllowed = false,
        privacyNotice = "",
        pendingPrivacy = null,
        remoteLocked = false,
        remoteCanUnlock = false,
        vdisplayPref = VdisplayPref(),
        sessionMonitorDpi = emptyMap(),
        createDisplayOpen = false,
        createDisplayForNoDisplay = false,
        noDisplayDismissed = false,
        hintCode = 0,
        hintMessage = "",
        hasFirstFrame = false,
        hostSupportsMultiTouch = false,
        hostMac = false,
        // Keep user's global preferences (touchMode, fullscreenOrientation, showStatsHud),
        // while clearing per-host quality overrides until the next device connects.
        quality = QualityPrefs(showStatsHud = quality.showStatsHud),
        remoteRelativeMouse = false,
    )
}
