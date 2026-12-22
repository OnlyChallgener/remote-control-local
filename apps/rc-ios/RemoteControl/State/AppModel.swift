import Combine
import Network
import SwiftUI
import UIKit

/// Devices list, the hub (desktop preview and window cards) and the fullscreen desktop, as on
/// Android (AppLayer in Models.kt).
enum AppLayer { case devices, hub, fullscreen }

enum TouchMode { case trackpad, direct }

enum SessionPhase { case idle, connecting, waitingConsent, connected, paused, disconnected, error }

struct LiveStats: Equatable {
    var fps = 0
    var kbps = 0
    var rttMs = 0
    var pathKind = ""

    var pathLabel: String {
        switch pathKind {
        case "direct": return "直连"
        case "relay": return "中转"
        case "public": return "等待直连"
        case "": return ""
        default: return pathKind
        }
    }
}

final class SessionTelemetry: ObservableObject {
    @Published var stats = LiveStats()
    @Published var vpnActive = false

    /// Active VPN while the session is stuck waiting for direct or on high-latency relay.
    var isVpnDegraded: Bool {
        vpnActive && (stats.pathKind == "public" || (stats.pathKind == "relay" && stats.rttMs >= 150))
    }
}

struct Feedback: Equatable {
    var ok: Bool
    var message: String
}

/// App state, the iOS counterpart of Android's RcViewModel. Used on the main queue only;
/// engine calls that may block go to a background queue.
final class AppModel: ObservableObject {
    @Published var layer: AppLayer = .devices
    @Published var localDeviceId = ""
    @Published var ownRelayCount = 0
    @Published var ownRelays: [OwnRelay] = []
    @Published var devices: [DeviceItem] = []
    @Published var activeDevice: DeviceItem?
    @Published private var sessionDrafts: [String: String] = [:]
    @Published var phase: SessionPhase = .idle {
        didSet { updateFirstFrameTimeout() }
    }
    @Published var sessionMessage = ""
    @Published var streamSize = CGSize(width: 1920, height: 1080)
    @Published var encoder = ""
    let telemetry = SessionTelemetry()
    @Published var monitors: [MonitorInfo] = []
    @Published private(set) var currentMonitor = 0
    private var streamWindowList: [RunningWindowItem] = []
    @Published private(set) var hubWindows: [RunningWindowItem] = []
    @Published var appIcons: [String: UIImage] = [:]
    @Published var dockIcons: [String: UIImage] = [:]
    @Published var windowThumbs: [UInt64: UIImage] = [:]
    @Published var activeWindow: RunningWindowItem?
    @Published private(set) var vdriverStatus: VirtualDisplayDriverStatus = .notInstalled
    @Published private(set) var vdriverError = ""
    @Published private(set) var vdisplayError: String?
    @Published private(set) var vdisplayPreferences = VirtualDisplayPreferences()
    @Published private(set) var createVirtualDisplayOpen = false
    @Published private(set) var creatingDisplayForNoDisplay = false
    @Published private(set) var privacyScreen = false
    @Published private(set) var privacyAllowed = false
    @Published private(set) var privacyPhysical = false
    @Published private(set) var pendingPrivacy: Bool?
    /// The host is a Mac (`Streaming::host_mac`, sent with every stream info): the session shows
    /// the Mac keys, shortcuts and display controls instead of the Windows ones. Remembered per
    /// computer, so a reconnect does not flash the Windows controls first.
    @Published private(set) var hostMac = false
    @Published var hintCode = 0 {
        didSet { updateFirstFrameTimeout() }
    }
    @Published var hintMessage = ""
    @Published var toast: String?
    @Published var pasteFeedback: Feedback?
    @Published var pasteBusy = false
    @Published var hasFirstFrame = false {
        didSet {
            if hasFirstFrame { firstFrameDeadline = FirstFrameDeadline() }
            updateFirstFrameTimeout()
        }
    }
    @Published var touchMode: TouchMode = .trackpad
    @Published var cursor: CursorGlyph?
    @Published var cursorVisible = true
    @Published var cursorMetaKind = 0
    let hostCursor = HostCursorState()
    @Published var initError: String?
    @Published var customName = ""
    @Published var relayOnly = false
    /// Controller-wide audio opt-in, separate from the per-computer stream volume and mute.
    @Published private(set) var audioEnabled = false
    @Published private(set) var audio = SessionAudioState()
    /// Bidirectional clipboard sync with the connected computer.
    @Published private(set) var clipboardSyncEnabled = true
    /// Automatically push newly copied iOS clipboard content when returning to foreground.
    @Published private(set) var clipboardAutoPush = true
    @Published private(set) var lastClipboardStatus: ClipboardSyncStatus?
    @Published var showStatsHud = false
    @Published var appLanguage: AppLanguage = .system
    @Published var quality = QualityPrefs()
    @Published var feedbackPrefs = FeedbackPrefs()
    @Published var networkCheck: NetworkCheckPhase = .idle
    @Published var updatePhase: AppUpdatePhase = .idle
    /// The user denied Local Network access: LAN discovery and same-network direct paths fail.
    @Published var localNetworkDenied = false
    @Published private(set) var hasLanTargets = false
    private var lanProbeGeneration = 0
    /// Interface orientations the app allows right now (the ⟳ button locks one).
    @Published private(set) var orientationLock: UIInterfaceOrientationMask = .all

    let modelName: String
    let bridge = RcBridge.shared
    private let audioPlayer = AudioPlayer()
    private var playingAudio = false
    private let pictureInPicture = PictureInPictureCoordinator()
    @Published private(set) var pictureInPicturePhase: PictureInPicturePhase = .idle
    private var pictureInPictureBackgroundPolicy = PictureInPictureBackgroundPolicy() {
        didSet { updateFirstFrameTimeout() }
    }
    private let volumeCommands = AudioVolumeCommands()
    private var localAudioVolume = LocalAudioVolume()
    private let clipboardBridge = ClipboardBridge()
    private var clipboardSync = ClipboardSyncEngine()
    @Published private var monitorSwitch = MonitorSwitchGate() {
        didSet { updateFirstFrameTimeout() }
    }
    private var monitorSwitchTimeout: DispatchWorkItem?
    private var firstFrameTimeout: DispatchWorkItem?
    private var firstFrameDeadline = FirstFrameDeadline()
    private var previewNeedsFreshCapture = false
    private var hasReportedMonitors = false
    private(set) var sessionGeneration: UInt64 = 0
    func matchesSessionToken(_ token: UInt64) -> Bool { token != 0 && token == sessionGeneration && sessionIsAlive && inSession }

    func draftBinding(for id: String) -> Binding<String> {
        Binding(get: { self.activeDevice?.id == id ? self.sessionDrafts[id] ?? "" : "" }, set: { text in
            if self.activeDevice?.id == id { self.sessionDrafts[id] = text }
        })
    }

    private var preferredTouchMode: TouchMode = .trackpad
    private var controllerSpec = VirtualDisplaySpec()
    private var hasVdisplayPreferences = false
    private var autoDisplayPromptHandled = false
    private var sessionSheetPresented = false
    private var cursorGlyphs: [Int: CursorGlyph] = [:]
    /// Cursor ids, least recently used first. The host keeps 256 shapes by recent use and
    /// only sends an id for a shape it sent before, so the client must keep at least as many.
    private var cursorOrder: [Int] = []
    private static let cursorCacheSize = 256
    private var currentCursorId = 0
    private enum InitState { case idle, starting, ready, failed }
    private var initState: InitState = .idle
    private var toastWork: DispatchWorkItem?
    private var privacyTimeoutWork: DispatchWorkItem?
    private let io = DispatchQueue(label: "rc.io", qos: .userInitiated)
    /// The network check blocks for seconds; it must never hold up input on `io`.
    private let checkQueue = DispatchQueue(label: "rc.netcheck", qos: .userInitiated)
    /// Pasting a code blocks for up to tens of seconds (claims, relay registration): never on `io`.
    private let pasteQueue = DispatchQueue(label: "rc.paste", qos: .userInitiated)
    /// Bumped by every paste and every new Add sheet: a late result from an older one is dropped.
    private var pasteSeq = 0
    private let defaults = UserDefaults.standard
    private let networkMonitor: NetworkMonitor
    private var backgroundTask: UIBackgroundTaskIdentifier = .invalid
    private var backgroundSince: Date? { pictureInPictureBackgroundPolicy.enteredAt }

    static let maxNameLength = 32
    static let noDisplayHintCode = 1
    static let uacHintCode = 2
    static let lockedHintCode = 3
    static let rdpHintCode = 4
    static let elevatedHintCode = 6
    static let maxVirtualDisplays = 4
    static func isBlockingHint(_ code: Int) -> Bool { code != 0 && code != Self.elevatedHintCode }
    var hasBlockingHint: Bool { Self.isBlockingHint(hintCode) }
    /// The engine ends a session after this long in the background (BACKGROUND_LIMIT in engine.rs).
    static let backgroundLimit: TimeInterval = 180

    @MainActor
    init() {
        networkMonitor = NetworkMonitor()
        modelName = UIDevice.current.model // "iPad" / "iPhone"
        customName = defaults.string(forKey: "device_name") ?? ""
        relayOnly = defaults.bool(forKey: "relay_only")
        audioEnabled = defaults.bool(forKey: "audio_enabled")
        clipboardSyncEnabled = (defaults.object(forKey: "clipboard_sync_enabled") as? Bool) ?? true
        clipboardAutoPush = (defaults.object(forKey: "clipboard_auto_push") as? Bool) ?? true
        clipboardSync = ClipboardSyncEngine(
            enabled: clipboardSyncEnabled,
            autoPushOnForeground: clipboardAutoPush
        )
        clipboardSync.syncBaseline(changeCount: clipboardBridge.changeCount)
        showStatsHud = defaults.bool(forKey: "show_stats_hud")
        appLanguage = AppLanguage.from(defaults.string(forKey: AppLanguage.defaultsKey))
        if let raw = defaults.string(forKey: "touch_mode") {
            preferredTouchMode = raw == "direct" ? .direct : .trackpad
        }
        touchMode = preferredTouchMode
        quality = QualityPrefs(
            resPreset: defaults.integer(forKey: "quality_res"),
            fpsPreset: defaults.integer(forKey: "quality_fps"),
            mbpsPreset: defaults.integer(forKey: "quality_mbps")
        ).sanitized()
        if let data = defaults.data(forKey: Self.feedbackPrefsKey),
           let decoded = try? JSONDecoder().decode(FeedbackPrefs.self, from: data) {
            feedbackPrefs = decoded
        }
        bridge.model = self
        audioPlayer.onMediaServicesReset = { [weak self] in
            guard let self else { return }
            self.pictureInPicture.cancel()
            guard self.playingAudio else { return }
            self.setAudioEnabled(false)
            self.showToast("系统音频服务已重置，可在声音选项中重新开启播放")
        }
        bridge.setAudioPCMHandler { [weak self] token, rate, channels, samples in
            self?.audioPlayer.enqueue(sampleRate: rate, channels: channels, samples: samples, sessionToken: token)
        }
        pictureInPicture.onPhaseChange = { [weak self] phase in
            guard let self else { return }
            self.pictureInPicturePhase = phase
            if phase == .idle { self.audioPlayer.endPictureInPicture() }
            if self.pictureInPictureBackgroundPolicy.reconcile(at: Date(), phase: phase) {
                self.pauseForBackground()
            }
        }
        pictureInPicture.onFailure = { [weak self] message in
            self?.showToast(message ?? "画中画启动失败，请稍后重试。")
        }
        pictureInPicture.canRestore = { [weak self] in
            guard let self else { return false }
            return self.inSession && self.phase == .connected && self.hasFirstFrame && !self.hasBlockingHint
        }
        bridge.video.onFirstFrame = { [weak self] in
            guard let self, self.sessionIsAlive, !self.hasNoDisplay,
                  !(self.hasReportedMonitors && self.monitors.isEmpty) else { return }
            if self.monitorSwitch.isPending {
                guard self.monitorSwitch.awaitsFreshPicture, !self.hasBlockingHint, self.backgroundSince == nil else { return }
                guard self.bridge.confirmInitialDisplay(sessionToken: self.sessionGeneration) else {
                    self.failMonitorSwitch("The selected display could no longer be confirmed.")
                    return
                }
                self.resetMonitorSwitch()
            }
            self.hasFirstFrame = true
        }
        bridge.video.onSizeChange = { [weak self] size in
            guard let self, !self.monitorSwitch.isPending || self.monitorSwitch.awaitsFreshPicture else { return }
            self.streamSize = size
        }
        bridge.video.onRendererReplaced = { [weak self] layer in
            self?.pictureInPicture.rendererWasReplaced(layer)
        }
        bridge.video.onDecodeError = { [weak self] message in self?.showToast(message) }
        networkMonitor.onChange = { [weak self] in self?.networkChanged() }
        telemetry.vpnActive = NetEnvCollector.vpnActive()
        clipboardBridge.onPasteboardChanged = { [weak self] in self?.autoPushLocalClipboardIfNeeded() }
    }

    var deviceName: String { customName.isEmpty ? modelName : customName }

    var isEnglish: Bool { appLanguage.resolvedIsEnglish() }

    func tr(_ zh: String, _ en: String) -> String {
        appLanguage.choose(zh, en)
    }

    func setAppLanguage(_ next: AppLanguage) {
        guard next != appLanguage else { return }
        appLanguage = next
        defaults.set(next.rawValue, forKey: AppLanguage.defaultsKey)
        let lang = isEnglish ? "en" : "zh"
        io.async { self.bridge.setLanguage(lang) }
    }

    var incomingRememberRequest: DeviceItem? {
        guard inSession else { return nil }
        if let activeId = activeDevice?.id,
           let match = devices.first(where: { $0.id == activeId && $0.ask == "in" }) {
            return match
        }
        return devices.first(where: { $0.ask == "in" })
    }

    /// True while a session exists (dialing, waiting, live or paused).
    var inSession: Bool { layer != .devices }

    var isPictureInPictureSupported: Bool { pictureInPicture.isSupported }
    var isPictureInPictureActive: Bool { pictureInPicture.isActive || pictureInPicture.isStarting }
    var canStartPictureInPicture: Bool {
        isPictureInPictureSupported && canSendSessionInput && UIApplication.shared.applicationState == .active
    }

    func togglePictureInPicture() {
        if pictureInPicturePhase != .idle {
            pictureInPicture.stop()
            return
        }
        guard canStartPictureInPicture, bridge.video.currentHost?.window != nil else { return }
        pictureInPicture.start(with: bridge.video.displayLayer, prepareAudio: audioPlayer.preparePictureInPicture)
    }

    /// The default touch mode for new sessions (Settings).
    var defaultTouchMode: TouchMode { preferredTouchMode }
    var canCancelDisplaySwitch: Bool { monitorSwitch.isPending && monitorSwitch.step != .waitingForFocus }
    var currentDisplayIsVirtual: Bool { monitors.contains { $0.index == currentMonitor && $0.isVirtual } }
    var virtualDisplayCount: Int { monitors.filter(\.isVirtual).count }
    /// A Mac host has no virtual displays: never offer to create one or install a driver.
    var canOpenVirtualDisplay: Bool {
        !hostMac && !monitorSwitch.isPending && (phase == .connected || hasNoDisplay) && virtualDisplayCount < Self.maxVirtualDisplays
    }
    var canTogglePrivacy: Bool {
        guard !monitorSwitch.isPending, phase == .connected || hasNoDisplay else { return false }
        // A Mac covers its own displays: no virtual display or driver involved.
        if hostMac { return privacyScreen || privacyAllowed }
        if vdisplayPreferences.privacyOverlay { return privacyScreen || privacyAllowed }
        return privacyScreen || privacyAllowed || monitors.contains(where: \.isVirtual) || vdriverStatus == .installed
    }
    /// The computer in short English text: Mac for a Mac host, else PC.
    var hostShortName: String { hostMac ? "Mac" : "PC" }
    // A headless host can send the hint after consent but before it can send stream metadata.
    var hasNoDisplay: Bool {
        sessionIsAlive && phase != .paused && hintCode == Self.noDisplayHintCode
    }

    // MARK: - Lifecycle

    @MainActor
    func start() {
        switch initState {
        case .ready:
            refreshLan()
            return
        case .starting:
            return
        case .idle, .failed:
            initState = .starting
        }
        networkMonitor.start()
        let dir = Self.filesDir()
        let name = deviceName
        let lang = isEnglish ? "en" : "zh"
        let selfForm = UIDevice.current.userInterfaceIdiom == .pad ? 4 : 3
        let audioOptIn = audioEnabled
        let lan = refreshLanSnapshot()
        io.async {
            self.bridge.setLanguage(lang)
            let error = self.bridge.start(filesDir: dir, deviceName: name)
            if error == nil {
                self.bridge.setSelfForm(selfForm)
                self.bridge.setLocalSubnets(lan.subnets)
                self.bridge.setLanTargets(lan.csv)
                self.bridge.triggerScan()
                self.bridge.setAudioEnabled(audioOptIn)
            }
            DispatchQueue.main.async {
                self.initState = error == nil ? .ready : .failed
                self.initError = error
            }
        }
    }

    /// Probes Local Network access on a LAN address (nothing to probe off Wi-Fi / Ethernet).
    @MainActor
    private func refreshLanSnapshot() -> LanTargets.Snapshot {
        let snapshot = LanTargets.read()
        let available = !snapshot.csv.isEmpty
        if hasLanTargets != available { hasLanTargets = available }
        lanProbeGeneration += 1
        let generation = lanProbeGeneration
        guard let host = snapshot.probeHost else {
            localNetworkDenied = false
            return snapshot
        }
        LocalNetworkProbe.probe(host: host) { [weak self] outcome in
            guard let self, self.lanProbeGeneration == generation else { return }
            switch outcome {
            case .denied: self.localNetworkDenied = true
            case .allowed: self.localNetworkDenied = false
            case .unknown: break
            }
        }
        return snapshot
    }

    func openAppSettings() {
        guard let url = URL(string: UIApplication.openSettingsURLString) else { return }
        UIApplication.shared.open(url)
    }

    @MainActor
    func refreshLan() {
        guard initState == .ready else {
            start()
            return
        }
        let lan = refreshLanSnapshot()
        telemetry.vpnActive = NetEnvCollector.vpnActive()
        io.async {
            self.bridge.setLocalSubnets(lan.subnets)
            self.bridge.setLanTargets(lan.csv)
            self.bridge.triggerScan()
        }
    }

    @MainActor
    private func networkChanged() {
        // Empty too: the old Wi-Fi's addresses are no use on cellular.
        let lan = refreshLanSnapshot()
        telemetry.vpnActive = NetEnvCollector.vpnActive()
        io.async {
            self.bridge.setLocalSubnets(lan.subnets)
            self.bridge.setLanTargets(lan.csv)
            self.bridge.networkChanged()
        }
    }

    /// Even an active PiP stream is view-only when the app is in the background.
    func didEnterBackground() {
        if inSession { bridge.releaseAll() }
        onReleasedAll()
        volumeCommands.flushAll()
        if pictureInPicturePhase == .starting { pictureInPicture.cancel() }
        if pictureInPictureBackgroundPolicy.background(at: Date(), phase: pictureInPicturePhase) {
            pauseForBackground()
        }
    }

    private func pauseForBackground() {
        io.async { self.bridge.onBackground() }
        guard inSession else { return }
        if monitorSwitch.keepsLivePreview {
            recoverPreviewAfterFocusFailure("Window selection interrupted. Select the window again after returning.")
        }
        if monitorSwitch.awaitsFreshPicture {
            monitorSwitchTimeout?.cancel()
            monitorSwitchTimeout = nil
        }
        syncAudioPlayback()
        if backgroundTask == .invalid {
            backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "rc.session") { [weak self] in
                self?.endBackgroundTask()
            }
        }
    }

    @MainActor
    func didBecomeActive() {
        endBackgroundTask()
        // .active also follows a mere .inactive (Control Center, Notification Center), where
        // the host never paused the picture: only a real trip to the background needs recovery.
        let pausedDuration = pictureInPictureBackgroundPolicy.foreground(at: Date())
        let wasBackground = pausedDuration != nil
        let away = pausedDuration ?? 0
        // The engine's timer may not have run while iOS had the app suspended. A session that
        // already ended keeps its own message.
        if inSession && sessionIsAlive && away > Self.backgroundLimit {
            endSessionAfterBackground()
        }
        if initState == .idle || initState == .failed { start() }
        let lan = refreshLanSnapshot()
        io.async {
            self.bridge.setLocalSubnets(lan.subnets)
            self.bridge.setLanTargets(lan.csv)
            self.bridge.onForeground()
        }
        if inSession && sessionIsAlive && wasBackground && monitorSwitch.awaitsFreshPicture {
            armMonitorSwitchTimeout(seconds: 15)
        }
        if inSession && sessionIsAlive && wasBackground && (!monitorSwitch.isPending || monitorSwitch.awaitsFreshPicture) {
            awaitNewPicture()
        }
        syncAudioPlayback()
        if playingAudio { audioPlayer.retryPlaybackIfNeeded() }
        if inSession && sessionIsAlive {
            flushPendingRemoteClipboard()
            autoPushLocalClipboardIfNeeded()
        }
    }

    /// Dialing, waiting for consent, live or paused: the engine still has the session.
    private var sessionIsAlive: Bool {
        switch phase {
        case .connecting, .waitingConsent, .connected, .paused: return true
        case .idle, .disconnected, .error: return false
        }
    }

    private func endBackgroundTask() {
        guard backgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(backgroundTask)
        backgroundTask = .invalid
    }

    private func endSessionAfterBackground() {
        io.async { self.bridge.disconnect() }
        onSessionState("disconnected", "切到后台超过 3 分钟，已自动断开连接")
    }

    private static func filesDir() -> String {
        let fm = FileManager.default
        let base = (try? fm.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true))
            ?? fm.temporaryDirectory
        var dir = base.appendingPathComponent("rc", isDirectory: true)
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        // The engine keeps this device's private identity key here (device.key). Like Android's
        // allowBackup="false", it must not travel to iCloud or computer backups: a restored copy
        // would be a second device with the same identity.
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? dir.setResourceValues(values)
        return dir.path
    }

    // MARK: - Devices

    func pasteCode(_ raw: String) {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else {
            pasteFeedback = Feedback(ok: false, message: "请先粘贴连接码或自建中转码")
            return
        }
        pasteSeq += 1
        let seq = pasteSeq
        pasteBusy = true
        pasteFeedback = nil
        pasteQueue.async {
            let res = self.bridge.pasteCode(text)
            DispatchQueue.main.async {
                // A newer paste or a reopened Add sheet owns the feedback now.
                guard seq == self.pasteSeq else { return }
                self.pasteBusy = false
                let text = res?.message ?? "连接码解析失败，请检查后重试"
                self.pasteFeedback = Feedback(ok: res?.ok ?? false, message: Self.forThisDevice(text))
            }
        }
    }

    /// A fresh Add sheet: forget the feedback and busy state of earlier pastes. An earlier paste
    /// still finishes in the engine; only its result is not shown here.
    func beginPasteSession() {
        pasteSeq += 1
        pasteBusy = false
        pasteFeedback = nil
    }

    func setDeviceName(_ raw: String) {
        let cleaned = raw.replacingOccurrences(of: "[\\t\\r\\n]", with: " ", options: .regularExpression)
            .trimmingCharacters(in: .whitespaces)
        let name = String(cleaned.prefix(Self.maxNameLength))
        let custom = name == modelName ? "" : name
        guard custom != customName else { return }
        customName = custom
        defaults.set(custom, forKey: "device_name")
        let shown = deviceName
        io.async { self.bridge.setDeviceName(shown) }
    }

    func remember(_ d: DeviceItem) { io.async { self.bridge.remember(d.id) } }
    func agreeRemember(_ d: DeviceItem) { io.async { self.bridge.agreeRemember(d.id) } }
    func refuseRemember(_ d: DeviceItem) { io.async { self.bridge.refuseRemember(d.id) } }
    func cancelRemember(_ d: DeviceItem) { io.async { self.bridge.cancelRemember(d.id) } }
    func forget(_ d: DeviceItem) { io.async { self.bridge.forget(d.id) } }
    func retry(_ d: DeviceItem) { io.async { self.bridge.retry(d.id) } }
    func rename(_ d: DeviceItem, alias: String) {
        let cleaned = alias.replacingOccurrences(of: "[\\t\\r\\n]", with: " ", options: .regularExpression)
            .trimmingCharacters(in: .whitespaces)
        let capped = String(cleaned.prefix(64))
        io.async { self.bridge.renameDevice(id: d.id, alias: capped) }
    }

    /// "" clears the primary relay: every connection takes the best one.
    func setPrimaryRelay(_ url: String) {
        io.async { self.bridge.setPrimaryRelay(url) }
    }

    /// Removes a configured self-hosted relay by its URL.
    func removeOwnRelay(_ url: String) {
        io.async { self.bridge.removeOwnRelay(url) }
    }

    // MARK: - Network check

    @MainActor
    func runNetworkCheck() {
        if case .running = networkCheck { return }
        networkCheck = .running
        let env = NetEnvCollector.collect(path: networkMonitor.lastPath, appVersion: Self.appVersion, lang: isEnglish ? "en" : "zh")
        let platform = NetEnvCollector.platformName
        checkQueue.async {
            let json = (try? JSONEncoder().encode(env)).flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
            let raw = self.bridge.diagnoseNetwork(netInfoJson: json, platform: platform)
            let report = (try? JSONDecoder().decode(NetworkCheckReport.self, from: Data(raw.utf8)))
                .map(Self.adaptDoctorReport)
            DispatchQueue.main.async {
                if let report {
                    self.networkCheck = .done(report)
                } else {
                    self.networkCheck = .failed("检测结果解析失败，请重试")
                }
            }
        }
    }

    /// The check is shared with Android: say 设备 instead of 手机, and replace the per-app
    /// VPN bypass advice, which iOS proxy apps cannot do, with rules they do support.
    static func adaptDoctorText(_ text: String) -> String {
        let adviceZh = "在代理 App 中为电脑地址和中转域名添加直连（DIRECT）规则，或暂时关闭 VPN 后重测"
        let adviceEn = "Add DIRECT rules for your computer and relay host in your proxy app, or temporarily turn off VPN and retest."
        let androidAdviceZh = [
            "最简单零规则解法：在 Clash / v2rayNG / NekoBox 的「分应用代理」里把本应用设为绕过代理",
            "最简单零规则解法：在代理 App 的「分应用代理」里把本应用加入绕过列表",
            "在代理 App 的「分应用代理」里绕过本应用后通常可恢复",
            "将本应用加入分应用白名单后重试",
            "将本应用加入代理分应用白名单后通常可恢复 IPv4 直连",
            "将本应用加入分应用白名单（绕过代理）",
            "将本应用加入代理分应用白名单",
            "将本应用加入分应用白名单",
        ]
        let androidAdviceEn = [
            "Bypass this app in your proxy app's split-tunneling settings.",
            "Bypass this app in your proxy app's split-tunneling list.",
            "bypassing this app in split-tunneling usually restores IPv4.",
            "Bypass this app in split-tunneling.",
            "bypass this app in split-tunneling and retry.",
            "try bypassing this app in split-tunneling.",
        ]
        var out = text
        for phrase in androidAdviceZh {
            out = out.replacingOccurrences(of: phrase, with: adviceZh)
        }
        for phrase in androidAdviceEn {
            out = out.replacingOccurrences(of: phrase, with: adviceEn)
        }
        out = out.replacingOccurrences(of: "检测到系统 VPN 正在运行", with: "检测到可能的系统 VPN 或隧道接口")
        out = out.replacingOccurrences(of: "System VPN is active", with: "Possible system VPN or tunnel interface is active")
        return forThisDevice(out)
    }

    private static func adaptDoctorReport(_ report: NetworkCheckReport) -> NetworkCheckReport {
        var r = report
        r.summary = adaptDoctorText(r.summary)
        r.plainText = adaptDoctorText(r.plainText)
        r.checks = r.checks.map { item in
            var item = item
            item.title = adaptDoctorText(item.title)
            item.value = adaptDoctorText(item.value)
            item.detail = adaptDoctorText(item.detail)
            return item
        }
        return r
    }

    func copyNetworkReport() {
        guard case .done(let report) = networkCheck, !report.plainText.isEmpty else { return }
        var text = report.plainText
        if localNetworkDenied {
            text += tr(
                "\n[注意] 本地网络权限: 未开启（请在「设置 › 隐私与安全性 › 本地网络」中打开 Remote Control）\n",
                "\n[Warn] Local Network Permission: Off (enable Remote Control in Settings › Privacy & Security › Local Network)\n"
            )
        }
        UIPasteboard.general.string = text
    }

    static var appVersion: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "?"
    }

    @MainActor
    func checkForUpdates() {
        guard updatePhase != .checking else { return }
        updatePhase = .checking
        let version = Self.appVersion
        Task { [weak self] in
            let phase = await UpdateChecker.check(currentVersion: version)
            self?.updatePhase = phase
        }
    }

    // MARK: - Session

    func connect(_ device: DeviceItem) {
        connect(device, initialDisplay: nil)
    }

    private func connect(_ device: DeviceItem, initialDisplay: MonitorInfo?, window: RunningWindowItem? = nil,
                         retryingFirstFrame: Bool = false) {
        if !retryingFirstFrame { firstFrameDeadline = FirstFrameDeadline() }
        pictureInPicture.cancel()
        let targetLayer: AppLayer = initialDisplay == nil ? .hub : layer
        let watchMode: WindowWatchMode = targetLayer == .hub ? .full : (window == nil ? .off : .list)
        let request = targetLayer == .fullscreen ? quality.hostRequest : QualityPrefs.hubPreview
        sessionGeneration += 1
        let generation = sessionGeneration
        if device.id != activeDevice?.id { sessionDrafts.removeAll() }
        resetMonitorSwitch()
        if let initialDisplay { monitorSwitch.requestFreshConnection(initialDisplay) }
        hasReportedMonitors = false
        localAudioVolume = LocalAudioVolume()
        volumeCommands.cancelAll()
        // For an explicit switch, discard video until this connection confirms the target.
        bridge.video.reset(sessionToken: initialDisplay == nil ? generation : 0, replaceRenderer: initialDisplay == nil)
        audioPlayer.reset(sessionToken: generation)
        layer = targetLayer
        activeDevice = device
        let seenMac = rememberedHostMac(device.id)
        if hostMac != seenMac { hostMac = seenMac }
        phase = .connecting
        sessionMessage = initialDisplay == nil ? "正在连接 \(device.displayName)…" : "正在连接所选显示器…"
        syncAudioPlayback()
        audio = SessionAudioState()
        monitors = []
        currentMonitor = 0
        streamWindowList = []
        hubWindows = []
        // v0.5.7 raises the HWND and streams the whole monitor. Keep the HWND and
        // bounds in Swift for local framing; replaying FocusWindow after Hello could
        // change the capture again if the window moved while dialing.
        activeWindow = window
        resetVirtualDisplayControls()
        appIcons = [:]
        dockIcons = [:]
        windowThumbs = [:]
        telemetry.stats = LiveStats()
        hintCode = 0
        hintMessage = ""
        hasFirstFrame = false
        touchMode = preferredTouchMode
        cursorGlyphs = [:]
        cursorOrder = []
        cursor = nil
        cursorVisible = true
        cursorMetaKind = 0
        hostCursor.update(nil)
        UIApplication.shared.isIdleTimerDisabled = true
        let relay = relayOnly && (ownRelayCount > 0 || device.hasSelfHostedRelay)
        let displayOverride = initialDisplay?.displayID
        if initialDisplay != nil { armMonitorSwitchTimeout(seconds: 45) }
        let spec = Self.controllerScreenSpec()
        controllerSpec = VirtualDisplaySpec.followingController(width: spec.width, height: spec.height, hz: spec.hz)
        io.async {
            // Native resolution up to 4K, with automatic step-down on weak connections.
            if let err = self.bridge.connect(
                id: device.id, fitW: 3840, fitH: 2160, fps: 60, relayOnly: relay,
                screenW: spec.width, screenH: spec.height, screenHz: spec.hz,
                watchWindows: watchMode.rawValue, sessionToken: generation, displayOverride: displayOverride
            ) {
                DispatchQueue.main.async {
                    guard self.sessionGeneration == generation else { return }
                    self.onSessionState("error", err)
                }
            } else {
                self.sendHostQuality(request)
            }
        }
    }

    func reconnect() {
        if let d = activeDevice { connect(d) }
    }

    private static func controllerScreenSpec() -> VirtualDisplaySpec {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        guard let scene = scenes.first(where: { $0.activationState == .foregroundActive }) ?? scenes.first else {
            return VirtualDisplaySpec()
        }
        let screen = scene.screen
        return VirtualDisplaySpec(
            width: Int(screen.nativeBounds.width), height: Int(screen.nativeBounds.height),
            hz: screen.maximumFramesPerSecond
        )
    }

    /// Ends the session and goes back to the devices list.
    func disconnect() {
        pictureInPicture.cancel()
        sessionGeneration += 1
        sessionDrafts.removeAll()
        localAudioVolume = LocalAudioVolume()
        resetMonitorSwitch()
        volumeCommands.cancelAll()
        audioPlayer.reset(sessionToken: 0)
        bridge.video.reset(sessionToken: 0)
        io.async {
            self.bridge.releaseAll()
            self.bridge.disconnect()
        }
        layer = .devices
        activeDevice = nil
        hostMac = false
        phase = .idle
        syncAudioPlayback()
        sessionMessage = ""
        monitors = []
        streamWindowList = []
        hubWindows = []
        activeWindow = nil
        resetVirtualDisplayControls()
        appIcons = [:]
        dockIcons = [:]
        windowThumbs = [:]
        hasFirstFrame = false
        touchMode = preferredTouchMode
        cursor = nil
        hostCursor.update(nil)
        UIApplication.shared.isIdleTimerDisabled = false
    }

    /// Hub -> fullscreen on the whole desktop.
    func enterFullscreen() {
        guard layer == .hub, phase == .connected, !monitorSwitch.isPending, !hasNoDisplay else { return }
        if previewNeedsFreshCapture {
            guard let target = monitors.first(where: { $0.index == currentMonitor }), !target.displayID.isEmpty else {
                showToast("The host did not provide a display ID. Reconnect to control the desktop.")
                return
            }
            layer = .fullscreen
            reconnectForDisplay(target)
            return
        }
        let clearWindow = activeWindow != nil
        activeWindow = nil
        layer = .fullscreen
        io.async {
            if clearWindow { self.bridge.focusWindow(0) }
            self.bridge.setWatchWindows(WindowWatchMode.off.rawValue)
        }
        syncHostQuality()
    }

    /// Fullscreen -> hub; restore the desktop and resume window list and thumbnails.
    func returnToHub() {
        pictureInPicture.cancel()
        guard layer == .fullscreen else { return }
        if canCancelDisplaySwitch {
            disconnect()
            return
        }
        let restore = activeWindow != nil
        bridge.releaseAll()
        onReleasedAll()
        hubWindows = WindowCardOrder.reconcile(shown: [], incoming: streamWindowList)
        sessionSheetPresented = false
        layer = .hub
        activeWindow = nil
        io.async {
            if restore { self.bridge.focusWindow(0) }
            self.bridge.setWatchWindows(WindowWatchMode.full.rawValue)
        }
        syncHostQuality()
    }

    /// First tap raises the window for the hub preview; tapping the selected card again enters fullscreen.
    func focusWindow(_ window: RunningWindowItem) {
        guard layer == .hub, phase == .connected else { return }
        let alreadyPreviewing = activeWindow?.hwnd == window.hwnd
        guard !monitorSwitch.isPending else { return }
        if alreadyPreviewing, !previewNeedsFreshCapture, hasFirstFrame, !hasBlockingHint, window.monitor == currentMonitor {
            layer = .fullscreen
            io.async { self.bridge.setWatchWindows(WindowWatchMode.list.rawValue) }
            syncHostQuality()
            return
        }
        guard let target = monitors.first(where: { $0.index == window.monitor }), !target.displayID.isEmpty else {
            showToast("The host did not provide a display ID for this window.")
            return
        }
        // Raising a window on the live display does not change what the host captures.
        // Keep that picture playing, but block fullscreen until the host reports the target.
        activeWindow = window
        releaseAllInput()
        onPictureChange()
        let liveDisplay = hasFirstFrame && !hasBlockingHint && !previewNeedsFreshCapture
            ? monitors.first(where: { $0.index == currentMonitor }) : nil
        monitorSwitch.requestFocus(target, liveDisplay: liveDisplay)
        if !monitorSwitch.keepsLivePreview {
            hasFirstFrame = false
            hostCursor.update(nil)
            bridge.video.reset(sessionToken: 0)
        }
        armMonitorSwitchTimeout(seconds: 5)
        let token = sessionGeneration
        io.async { self.bridge.focusWindowForPreview(window.hwnd, sessionToken: token) }
    }

    func selectMonitor(_ index: Int) {
        guard phase == .connected, !monitorSwitch.isPending, let target = monitors.first(where: { $0.index == index }) else { return }
        if index != currentMonitor {
            guard !target.displayID.isEmpty else {
                showToast("电脑未提供显示器标识，无法安全切换")
                return
            }
            reconnectForDisplay(target)
            return
        }
        let stopWatching = layer == .fullscreen && activeWindow != nil
        activeWindow = nil
        io.async {
            if stopWatching { self.bridge.setWatchWindows(WindowWatchMode.off.rawValue) }
            self.bridge.focusWindow(0)
        }
    }

    private func resetMonitorSwitch() {
        monitorSwitchTimeout?.cancel()
        monitorSwitchTimeout = nil
        previewNeedsFreshCapture = false
        monitorSwitch.reset()
    }

    private func armMonitorSwitchTimeout(seconds: TimeInterval) {
        monitorSwitchTimeout?.cancel()
        let generation = sessionGeneration
        let timeout = DispatchWorkItem { [weak self] in
            guard let self, self.sessionGeneration == generation, self.monitorSwitch.isPending else { return }
            guard !self.monitorSwitch.awaitsFreshPicture || self.backgroundSince == nil else { return }
            if self.monitorSwitch.step == .waitingForFocus {
                self.recoverPreviewAfterFocusFailure("The selected window is no longer available.")
            } else {
                self.failMonitorSwitch("Timed out waiting for the selected display and its picture.")
            }
        }
        monitorSwitchTimeout = timeout
        DispatchQueue.main.asyncAfter(deadline: .now() + seconds, execute: timeout)
    }

    private func recoverPreviewAfterFocusFailure(_ message: String, redialing: Bool = false) {
        guard monitorSwitch.step == .waitingForFocus else { return }
        resetMonitorSwitch()
        activeWindow = nil
        // The old host does not acknowledge a failed raise. The hub can recover
        // its read-only preview, but fullscreen must start on a fresh capture.
        previewNeedsFreshCapture = true
        hasFirstFrame = false
        // A redial resets the renderer below and waits for the new stream's Info instead.
        if !redialing {
            bridge.video.reset(sessionToken: sessionGeneration, replaceRenderer: true)
            bridge.video.noteStreamInfo()
        }
        showToast(message)
    }

    private func failMonitorSwitch(_ message: String) {
        guard monitorSwitch.isPending else { return }
        io.async { self.bridge.disconnect() }
        onSessionState("disconnected", message)
    }

    /// The legacy host's reliable monitor report does not order its video datagrams.
    /// Start capture on the selected display of a fresh connection with a new callback token.
    private func reconnectForDisplay(_ target: MonitorInfo, window: RunningWindowItem? = nil) {
        guard let device = activeDevice, !target.displayID.isEmpty else { return }
        releaseAllInput()
        onPictureChange()
        connect(device, initialDisplay: target, window: window)
    }

    func setTouchMode(_ mode: TouchMode) { setDefaultTouchMode(mode) }

    /// Default for new sessions, from Settings or the fullscreen toolbar.
    func setDefaultTouchMode(_ mode: TouchMode) {
        preferredTouchMode = mode
        touchMode = mode
        defaults.set(mode == .direct ? "direct" : "trackpad", forKey: "touch_mode")
    }

    func setRelayOnly(_ on: Bool) {
        guard !monitorSwitch.isPending, on != relayOnly else { return }
        relayOnly = on
        defaults.set(on, forKey: "relay_only")
        if sessionIsAlive { io.async { self.bridge.setRelayOnly(on) } }
    }

    func setAudioEnabled(_ on: Bool) {
        guard on != audioEnabled else { return }
        audioEnabled = on
        defaults.set(on, forKey: "audio_enabled")
        syncAudioPlayback()
        io.async { self.bridge.setAudioEnabled(on) }
    }

    func setClipboardSyncEnabled(_ on: Bool) {
        guard on != clipboardSyncEnabled else { return }
        clipboardSyncEnabled = on
        clipboardSync.enabled = on
        defaults.set(on, forKey: "clipboard_sync_enabled")
        if on {
            clipboardSync.syncBaseline(changeCount: clipboardBridge.changeCount)
            flushPendingRemoteClipboard()
        } else {
            clipboardSync.resetSession(currentChangeCount: clipboardBridge.changeCount)
        }
    }

    func setClipboardAutoPush(_ on: Bool) {
        guard on != clipboardAutoPush else { return }
        clipboardAutoPush = on
        clipboardSync.autoPushOnForeground = on
        defaults.set(on, forKey: "clipboard_auto_push")
        if on {
            clipboardSync.syncBaseline(changeCount: clipboardBridge.changeCount)
        }
    }

    func onRemoteClipboard(format: UInt8, data: Data) {
        guard phase == .connected || phase == .paused else { return }
        let isForeground = backgroundSince == nil && UIApplication.shared.applicationState == .active
        switch clipboardSync.receiveRemote(format: format, data: data, isForeground: isForeground) {
        case .ignore, .deferUntilForeground:
            return
        case .applyNow(let payload):
            applyRemoteClipboardPayload(payload)
        }
    }

    /// Manually reads and sends the local pasteboard to the connected PC.
    func pushLocalClipboardNow() {
        guard phase == .connected else { return }
        let count = clipboardBridge.changeCount
        guard let payload = clipboardBridge.readPayload() else {
            showToast(tr("本机剪贴板没有可发送的文字或图片", "No text or image in clipboard to send"))
            return
        }
        sendClipboardPayload(payload, changeCount: count, manual: true)
    }

    /// Sends a payload supplied by iOS 16+ `PasteButton` without triggering a system paste prompt.
    func sendClipboardFromPasteButton(_ payload: ClipboardPayload) {
        guard phase == .connected else { return }
        sendClipboardPayload(payload, changeCount: clipboardBridge.changeCount, manual: true)
    }

    private func flushPendingRemoteClipboard() {
        guard backgroundSince == nil,
              UIApplication.shared.applicationState == .active,
              let payload = clipboardSync.takePendingRemoteForForeground() else { return }
        applyRemoteClipboardPayload(payload)
    }

    private func applyRemoteClipboardPayload(_ payload: ClipboardPayload) {
        let newCount = clipboardBridge.writePayload(payload)
        clipboardSync.recordRemoteApplied(payload, newChangeCount: newCount)
        lastClipboardStatus = ClipboardSyncStatus(
            direction: .fromHost,
            summary: payload.summary(isEnglish: isEnglish),
            timestamp: Date()
        )
        showToast(payload.toastText(direction: .fromHost, isEnglish: isEnglish, host: hostShortName))
    }

    private func autoPushLocalClipboardIfNeeded() {
        let isForeground = backgroundSince == nil && UIApplication.shared.applicationState == .active
        let count = clipboardBridge.changeCount
        guard clipboardSync.shouldAutoReadLocal(
            changeCount: count,
            hasStrings: clipboardBridge.hasStrings,
            hasImages: clipboardBridge.hasImages,
            isConnected: phase == .connected,
            isForeground: isForeground
        ) else { return }
        guard let payload = clipboardBridge.readPayload() else {
            clipboardSync.syncBaseline(changeCount: count)
            return
        }
        sendClipboardPayload(payload, changeCount: count, manual: false)
    }

    private func sendClipboardPayload(_ payload: ClipboardPayload, changeCount: Int, manual: Bool) {
        guard let validated = clipboardSync.prepareOutgoing(payload, changeCount: changeCount, manual: manual) else {
            return
        }
        let format = validated.format.rawValue
        let wireData = validated.wireData
        io.async {
            self.bridge.sendClipboard(format: format, data: wireData)
        }
        lastClipboardStatus = ClipboardSyncStatus(
            direction: .toHost,
            summary: validated.summary(isEnglish: isEnglish),
            timestamp: Date()
        )
        if manual {
            showToast(validated.toastText(direction: .toHost, isEnglish: isEnglish, host: hostShortName))
        }
    }

    func toggleStreamAudio() {
        guard phase == .connected, audioEnabled else { return }
        setAudioVolume(audio.isAudible ? 0 : audio.lastNonzeroVol, commit: true)
    }

    func setAudioVolume(_ volume: Int, commit: Bool) {
        guard phase == .connected, audioEnabled else { return }
        let change = localAudioVolume.set(volume, commit: commit, in: audio)
        updateAudio(change.state)
        volumeCommands.update(change.commandVolume, for: .local, commit: commit) { [weak self] value, commit in
            guard let self else { return }
            self.io.async { self.bridge.setAudioVolume(value, commit: commit) }
        }
    }

    func toggleHostAudioMute() {
        guard phase == .connected else { return }
        volumeCommands.cancel(.host)
        var next = audio
        next.applyHostVolume(next.hostVolume > 0 ? 0 : next.hostLastNonzeroVol)
        updateAudio(next)
        io.async { self.bridge.toggleHostAudioMute() }
    }

    func setHostAudioVolume(_ volume: Int, commit: Bool) {
        guard phase == .connected else { return }
        var next = audio
        next.applyHostVolume(volume)
        updateAudio(next)
        volumeCommands.update(next.hostVolume, for: .host, commit: commit) { [weak self] value, commit in
            guard let self else { return }
            self.io.async { self.bridge.setHostAudioVolume(value, commit: commit) }
        }
    }

    func setAudioOptions(lossless: Bool, channels: Int) {
        guard phase == .connected, audioEnabled else { return }
        var next = audio
        next.lossless = lossless
        next.channels = channels == 1 ? 1 : 2
        guard next != audio else { return }
        let channelCount = next.channels
        updateAudio(next)
        io.async { self.bridge.setAudioOptions(lossless: lossless, channels: channelCount) }
    }

    private func updateAudio(_ next: SessionAudioState) {
        if next != audio { audio = next }
        syncAudioPlayback()
    }

    private func syncAudioPlayback() {
        let shouldPlay = phase == .connected && pictureInPictureBackgroundPolicy.pausedAt == nil && audioEnabled && audio.isAudible
        guard shouldPlay != playingAudio else { return }
        playingAudio = shouldPlay
        if shouldPlay { audioPlayer.start() } else { audioPlayer.stop() }
    }

    func setShowStatsHud(_ on: Bool) {
        showStatsHud = on
        defaults.set(on, forKey: "show_stats_hud")
    }

    private static let feedbackPrefsKey = "feedback_prefs"

    func updateFeedbackPrefs(_ next: FeedbackPrefs) {
        guard next != feedbackPrefs else { return }
        feedbackPrefs = next
        if let data = try? JSONEncoder().encode(next) {
            defaults.set(data, forKey: Self.feedbackPrefsKey)
        }
    }

    func resetFeedbackPrefs() {
        updateFeedbackPrefs(.defaults)
    }

    func setQuality(_ next: QualityPrefs) {
        let q = next.sanitized()
        guard q != quality else { return }
        quality = q
        defaults.set(q.resPreset, forKey: "quality_res")
        defaults.set(q.fpsPreset, forKey: "quality_fps")
        defaults.set(q.mbpsPreset, forKey: "quality_mbps")
        syncHostQuality()
    }

    /// The hub's small preview gets a fixed low preset, fullscreen the user's choice. Read on
    /// the main queue and sent in order on `io`, so quick hub / fullscreen toggles end on the latest.
    private func syncHostQuality() {
        let req = layer == .fullscreen ? quality.hostRequest : QualityPrefs.hubPreview
        io.async { self.sendHostQuality(req) }
    }

    private func sendHostQuality(_ req: QualityPrefs.HostRequest) {
        bridge.setQuality(
            fitW: req.fitW, fitH: req.fitH, shortSide: req.shortSide,
            fps: req.fps, kbps: req.kbps, autoFps: req.autoFps
        )
    }

    // MARK: - Virtual displays

    var followingControllerSpec: VirtualDisplaySpec { controllerSpec }

    func openCreateVirtualDisplay() {
        guard canOpenVirtualDisplay else { return }
        vdisplayError = nil
        creatingDisplayForNoDisplay = hasNoDisplay
        createVirtualDisplayOpen = true
    }

    func dismissCreateVirtualDisplay() {
        if creatingDisplayForNoDisplay { autoDisplayPromptHandled = true }
        createVirtualDisplayOpen = false
        creatingDisplayForNoDisplay = false
    }

    func createVirtualDisplay(followController: Bool, custom: VirtualDisplaySpec?) {
        guard !monitorSwitch.isPending, canOpenVirtualDisplay, createVirtualDisplayOpen, vdriverStatus == .installed,
              let spec = followController ? controllerSpec : custom, spec.isValid,
              let id = activeDevice?.id else { return }
        let specToSend = spec.evenDimensions
        let forNoDisplay = creatingDisplayForNoDisplay
        dismissCreateVirtualDisplay()
        vdisplayError = nil
        io.async {
            self.bridge.createVirtualDisplay(
                id: id, followController: followController,
                width: specToSend.width, height: specToSend.height, hz: specToSend.hz,
                markHasAuto: forNoDisplay, isAutoKind: forNoDisplay
            )
        }
    }

    func closeVirtualDisplay(_ monitor: MonitorInfo) {
        guard !monitorSwitch.isPending, phase == .connected, monitor.isVirtual, !monitor.displayID.isEmpty else { return }
        vdisplayError = nil
        io.async { self.bridge.closeVirtualDisplay(monitor.displayID) }
    }

    func installVirtualDisplayDriver() {
        guard canOpenVirtualDisplay, vdriverStatus == .notInstalled || vdriverStatus == .failed else { return }
        vdisplayError = nil
        vdriverError = ""
        vdriverStatus = .installing
        io.async { self.bridge.installVirtualDisplayDriver() }
    }

    func togglePrivacyScreen() {
        guard !monitorSwitch.isPending, phase == .connected || hasNoDisplay else { return }
        if !hostMac && !privacyScreen && !vdisplayPreferences.privacyOverlay && vdriverStatus != .installed {
            if canOpenVirtualDisplay {
                openCreateVirtualDisplay()
            }
            showToast(tr("物理熄屏需要先在电脑上安装虚拟显示驱动", "Physical screen-off requires the virtual display driver on the host computer"))
            return
        }
        guard canTogglePrivacy, pendingPrivacy == nil else { return }
        let want = !privacyScreen
        pendingPrivacy = want
        vdisplayError = nil
        privacyTimeoutWork?.cancel()
        let generation = sessionGeneration
        let timeout = DispatchWorkItem { [weak self] in
            guard let self, self.sessionGeneration == generation, self.pendingPrivacy != nil else { return }
            self.pendingPrivacy = nil
            self.showToast("隐私屏操作超时，请重试")
        }
        privacyTimeoutWork = timeout
        DispatchQueue.main.asyncAfter(deadline: .now() + 15, execute: timeout)
        io.async { self.bridge.setPrivacyScreen(want) }
    }

    func setAutoPrivacy(_ on: Bool) {
        guard let id = activeDevice?.id, !id.isEmpty, vdisplayPreferences.autoPrivacy != on else { return }
        vdisplayPreferences.autoPrivacy = on
        io.async { self.bridge.setAutoPrivacy(id: id, on: on) }
    }

    func setPrivacyOverlay(_ overlay: Bool) {
        guard !hostMac, privacyAllowed, !privacyScreen, pendingPrivacy == nil, let id = activeDevice?.id, !id.isEmpty, vdisplayPreferences.privacyOverlay != overlay else { return }
        vdisplayPreferences.privacyOverlay = overlay
        io.async { self.bridge.setPrivacyOverlay(id: id, overlay: overlay) }
    }

    func setSessionSheetPresented(_ presented: Bool) {
        sessionSheetPresented = presented
        if !presented { maybeOpenNoDisplayPrompt() }
    }

    private func resetVirtualDisplayControls() {
        sessionSheetPresented = false
        createVirtualDisplayOpen = false
        creatingDisplayForNoDisplay = false
        vdriverStatus = .notInstalled
        vdriverError = ""
        vdisplayError = nil
        vdisplayPreferences = VirtualDisplayPreferences()
        hasVdisplayPreferences = false
        autoDisplayPromptHandled = false
        privacyTimeoutWork?.cancel()
        privacyTimeoutWork = nil
        privacyScreen = false
        privacyAllowed = false
        privacyPhysical = false
        pendingPrivacy = nil
    }

    private func maybeOpenNoDisplayPrompt() {
        guard hasNoDisplay, vdriverStatus == .installed, hasVdisplayPreferences,
              !vdisplayPreferences.hasAuto, !autoDisplayPromptHandled, !createVirtualDisplayOpen,
              !sessionSheetPresented else { return }
        openCreateVirtualDisplay()
    }

    /// ⟳: lock the other orientation; the system rotates right away.
    func toggleOrientation(in scene: UIWindowScene?) {
        guard let scene else { return }
        // A resizable window (iPadOS 26 windowing, Stage Manager) follows the device and
        // ignores orientation requests: say so instead of locking nothing.
        if Self.isWindowed(scene) {
            showToast("窗口化显示时无法切换方向，请先将 App 全屏")
            return
        }
        let previous = OrientationLock.mask
        // Both portrait orientations on iPad, as Android's SENSOR_PORTRAIT; the iPhone build
        // does not support upside-down portrait.
        let portrait: UIInterfaceOrientationMask =
            UIDevice.current.userInterfaceIdiom == .pad ? [.portrait, .portraitUpsideDown] : .portrait
        let requested: UIInterfaceOrientationMask = scene.interfaceOrientation.isLandscape ? portrait : .landscape
        let controller = scene.keyWindow?.rootViewController
        orientationLock = requested
        OrientationLock.mask = requested
        controller?.setNeedsUpdateOfSupportedInterfaceOrientations()
        scene.requestGeometryUpdate(.iOS(interfaceOrientations: requested)) { [weak self, weak controller] _ in
            guard let self, self.orientationLock == requested else { return }
            self.orientationLock = previous
            OrientationLock.mask = previous
            controller?.setNeedsUpdateOfSupportedInterfaceOrientations()
            self.showToast("当前窗口无法切换方向")
        }
    }

    /// Back to any orientation (leaving the session).
    func unlockOrientation() {
        guard orientationLock != .all else { return }
        orientationLock = .all
        OrientationLock.mask = .all
        let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene
        scene?.keyWindow?.rootViewController?.setNeedsUpdateOfSupportedInterfaceOrientations()
    }

    /// True when the scene does not fill its screen, so the window can be resized.
    static func isWindowed(_ scene: UIWindowScene) -> Bool {
        let window = scene.coordinateSpace.bounds.size
        let screen = scene.screen.bounds.size
        let fills = (abs(window.width - screen.width) < 1 && abs(window.height - screen.height) < 1)
            || (abs(window.width - screen.height) < 1 && abs(window.height - screen.width) < 1)
        return !fills
    }

    // MARK: - Input helpers
    //
    // Input goes to the engine right here on the main queue (each call only queues a message),
    // the same as the screen view's mouse and touch input. Keys and clicks therefore reach the
    // computer in the order they were made: a modifier release cannot land after the next click.

    /// Keyboard and pointer actions can only target a decoded frame for a live display.
    var canSendSessionInput: Bool { backgroundSince == nil && layer == .fullscreen && phase == .connected && !previewNeedsFreshCapture && !monitorSwitch.isPending && hasFirstFrame && !hasBlockingHint && !(hasReportedMonitors && monitors.isEmpty) }

    func tapKey(_ scan: Int) {
        guard canSendSessionInput else { return }
        bridge.key(scan, down: true)
        bridge.key(scan, down: false)
    }

    func sendKey(_ scan: Int, down: Bool) {
        guard !down || canSendSessionInput else { return }
        bridge.key(scan, down: down)
    }

    /// Presses `mods`, taps `scan`, then releases the mods in reverse order.
    func chord(_ mods: [Int], _ scan: Int) {
        guard canSendSessionInput else { return }
        for m in mods { bridge.key(m, down: true) }
        bridge.key(scan, down: true)
        bridge.key(scan, down: false)
        for m in mods.reversed() { bridge.key(m, down: false) }
    }

    func sendText(_ s: String) {
        guard canSendSessionInput, !s.isEmpty else { return }
        bridge.text(s)
    }

    func releaseAllInput() {
        bridge.releaseAll()
        onReleasedAll()
    }

    /// Main queue: everything was released on the computer (background, leaving fullscreen);
    /// the key bar forgets its held modifiers so it shows what the computer has.
    var onReleasedAll: () -> Void = {}

    /// Main queue: the stream is switching to another monitor; gestures in progress end.
    var onPictureChange: () -> Void = {}

    /// The session view that installed `onReleasedAll` / `onPictureChange`. A view fading out
    /// after a quick fullscreen → hub → fullscreen must not clear the new view's hooks.
    private var inputHooksOwner: UUID?

    func installInputHooks(owner: UUID, releasedAll: @escaping () -> Void, pictureChange: @escaping () -> Void) {
        inputHooksOwner = owner
        onReleasedAll = releasedAll
        onPictureChange = pictureChange
    }

    func removeInputHooks(owner: UUID) {
        guard inputHooksOwner == owner else { return }
        inputHooksOwner = nil
        onReleasedAll = {}
        onPictureChange = {}
    }

    /// Until the new monitor's first frame shows, the old picture is not what input lands on:
    /// clear it and wait (the connecting overlay covers the screen meanwhile).
    private func awaitNewPicture(redialing: Bool = false) {
        pictureInPicture.cancel()
        if phase == .connected && hasFirstFrame { bridge.releaseAll() }
        onReleasedAll()
        onPictureChange()
        hostCursor.update(nil)
        hasFirstFrame = false
        bridge.video.recover(
            redialToken: redialing ? sessionGeneration : nil,
            requestImmediately: !redialing && phase == .connected
        )
    }

    private var waitingForFirstFrame: Bool {
        FirstFrameDeadline.shouldArm(
            connected: phase == .connected, hasFirstFrame: hasFirstFrame, hintCode: hintCode,
            switching: monitorSwitch.isPending, background: backgroundSince != nil,
            noDisplay: hasNoDisplay || (hasReportedMonitors && monitors.isEmpty)
        )
    }

    private func updateFirstFrameTimeout() {
        guard waitingForFirstFrame else {
            firstFrameTimeout?.cancel()
            firstFrameTimeout = nil
            return
        }
        // Repeated metadata or status callbacks must not keep moving the deadline.
        guard firstFrameTimeout == nil else { return }
        let generation = sessionGeneration
        let timeout = DispatchWorkItem { [weak self] in
            guard let self, self.sessionGeneration == generation, self.waitingForFirstFrame else { return }
            self.firstFrameTimeout = nil
            if let device = self.activeDevice, self.firstFrameDeadline.takeRetry() {
                let targetDisplay: MonitorInfo? = self.layer == .fullscreen
                    ? self.monitors.first(where: { $0.index == self.currentMonitor })
                    : nil
                let targetWindow: RunningWindowItem? = targetDisplay != nil ? self.activeWindow : nil
                self.connect(device, initialDisplay: targetDisplay, window: targetWindow, retryingFirstFrame: true)
            } else {
                self.io.async { self.bridge.disconnect() }
                self.onSessionState("error", self.tr("等待画面超时，请重新连接。", "Timed out waiting for video. Please reconnect."))
            }
        }
        firstFrameTimeout = timeout
        DispatchQueue.main.asyncAfter(deadline: .now() + 10, execute: timeout)
    }

    func showToast(_ message: String) {
        guard !message.isEmpty else { return }
        toast = Self.forThisDevice(message)
        toastWork?.cancel()
        let work = DispatchWorkItem { [weak self] in self?.toast = nil }
        toastWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 2.4, execute: work)
    }

    // MARK: - Engine callbacks (main queue)

    func onDevicesUpdated(_ json: String) {
        guard let payload = try? JSONDecoder().decode(DevicesPayload.self, from: Data(json.utf8)) else { return }
        localDeviceId = payload.deviceId
        ownRelayCount = payload.ownRelayCount
        ownRelays = payload.ownRelays
        // A route can be supplied by the host even if this controller has no own relay.
        devices = payload.devices.map { d in
            var d = d
            if !d.error.isEmpty { d.error = Self.forThisDevice(d.error) }
            return d
        }
        if let cur = activeDevice, let fresh = devices.first(where: { $0.id == cur.id }) {
            activeDevice = fresh
        }
    }

    func onSessionState(_ state: String, _ message: String) {
        guard inSession else { return }
        let p: SessionPhase
        switch state {
        case "connecting": p = .connecting
        case "waiting_consent": p = .waitingConsent
        case "connected": p = .connected
        case "paused": p = .paused
        case "disconnected": p = .disconnected
        case "error": p = .error
        default: return
        }
        let previous = phase
        if p != .connected { pictureInPicture.cancel() }
        let redialing = p == .connecting && (previous == .connected || previous == .paused || hasNoDisplay)
        if redialing && monitorSwitch.isPending {
            if monitorSwitch.step == .waitingForFocus {
                recoverPreviewAfterFocusFailure("The connection changed before the window could be focused.", redialing: true)
            } else {
                failMonitorSwitch("The connection changed before the selected display was ready. Reconnect to try again.")
                return
            }
        }
        if previous == .connected && p != .connected {
            if !redialing { releaseAllInput() }
            if p == .paused || redialing { volumeCommands.flushAll() }
            hostCursor.update(nil)
        }
        if redialing {
            // A redial opens a new control stream. Wait for its picture (or a fresh headless hint).
            awaitNewPicture(redialing: true)
            hintCode = 0
            hintMessage = ""
            if createVirtualDisplayOpen { dismissCreateVirtualDisplay() }
            autoDisplayPromptHandled = false
        }
        phase = p
        if p == .connected && previous == .paused && (!monitorSwitch.isPending || monitorSwitch.awaitsFreshPicture) {
            awaitNewPicture()
        } else if p == .connected && previous == .connecting && !hasFirstFrame && !hasBlockingHint && (!monitorSwitch.isPending || monitorSwitch.awaitsFreshPicture) {
            bridge.video.noteStreamInfo()
        }
        if monitorSwitch.isPending && monitorSwitch.step != .waitingForFocus && p != previous {
            if p == .waitingConsent {
                // v0.5.7 allows 30 seconds to accept, plus a short cleanup interval.
                armMonitorSwitchTimeout(seconds: 36)
            } else if p == .connected && !monitorSwitch.awaitsFreshPicture {
                armMonitorSwitchTimeout(seconds: 15)
            }
        }
        if !(previous == .disconnected && p == .disconnected && message.isEmpty) {
            sessionMessage = Self.forThisDevice(message)
        }
        if p == .disconnected || p == .error {
            resetMonitorSwitch()
            audioPlayer.reset(sessionToken: 0)
            bridge.video.reset(sessionToken: 0)
            volumeCommands.cancelAll()
            if layer == .fullscreen {
                hubWindows = WindowCardOrder.reconcile(shown: [], incoming: streamWindowList)
                layer = .hub
            }
            activeWindow = nil
            hasFirstFrame = false
            resetVirtualDisplayControls()
            clipboardSync.resetSession(currentChangeCount: clipboardBridge.changeCount)
            lastClipboardStatus = nil
            telemetry.stats = LiveStats()
            UIApplication.shared.isIdleTimerDisabled = false
        } else if p == .connected {
            if previous != .connected {
                clipboardSync.syncBaseline(changeCount: clipboardBridge.changeCount)
                flushPendingRemoteClipboard()
            }
            syncHostQuality()
            maybeOpenNoDisplayPrompt()
        }
        syncAudioPlayback()
        if p != previous { announceSessionPhase() }
    }

    /// VoiceOver: the layers switch without navigation, so say what happened to the session.
    private func announceSessionPhase() {
        let text: String
        switch phase {
        case .connected: text = "已连接"
        case .paused: text = sessionMessage.isEmpty ? "画面已暂停" : sessionMessage
        case .waitingConsent: text = sessionMessage.isEmpty ? "等待对方同意" : sessionMessage
        case .disconnected: text = sessionMessage.isEmpty ? "连接已断开" : sessionMessage
        case .error: text = sessionMessage.isEmpty ? "连接失败" : sessionMessage
        case .idle, .connecting: return
        }
        UIAccessibility.post(notification: .announcement, argument: text)
    }

    func onStreamInfo(width: Int, height: Int, encoder: String, fps: Int, maxKbps: Int) {
        guard sessionIsAlive else { return }
        if !hasFirstFrame && !hasBlockingHint && (!monitorSwitch.isPending || monitorSwitch.awaitsFreshPicture) {
            bridge.video.noteStreamInfo()
        }
        self.encoder = encoder
        // Once video is live the decoder reports the real picture size; before that, use this.
        if !hasFirstFrame, width > 0, height > 0 {
            streamSize = CGSize(width: width, height: height)
        }
    }

    func onMonitors(_ json: String, current: Int) {
        guard sessionIsAlive, let list = try? JSONDecoder().decode([MonitorInfo].self, from: Data(json.utf8)) else { return }
        let previous = monitors.first { $0.index == currentMonitor }
        let selected = list.first { $0.index == current }
        let captureChanged = hasReportedMonitors && (selected?.id != previous?.id || selected?.width != previous?.width || selected?.height != previous?.height || selected?.rotation != previous?.rotation || selected?.x != previous?.x || selected?.y != previous?.y)
        let hadMonitors = !monitors.isEmpty
        hasReportedMonitors = true
        if monitors != list { monitors = list }
        updateFirstFrameTimeout()
        let nextIndex = selected?.index ?? 0
        if currentMonitor != nextIndex { currentMonitor = nextIndex }

        switch monitorSwitch.step {
        case .waitingForFocus:
            let wasLive = monitorSwitch.keepsLivePreview
            switch monitorSwitch.focusReport(selected, captureChanged: captureChanged || !hasFirstFrame || hasBlockingHint) {
            case .keepStream:
                let token = sessionGeneration
                io.async { self.bridge.finishLivePreviewFocus(sessionToken: token) }
                resetMonitorSwitch()
            case .reconnect:
                if let selected { reconnectForDisplay(selected, window: activeWindow) }
            case .wait:
                if wasLive && !monitorSwitch.keepsLivePreview {
                    hasFirstFrame = false
                    bridge.video.reset(sessionToken: 0)
                }
            }
        case .waitingForDisplay, .waitingForPicture:
            guard monitorSwitch.matches(selected) else {
                failMonitorSwitch("The host did not select the requested display.")
                return
            }
            if monitorSwitch.confirmFreshDisplay(selected) {
                armMonitorSwitchTimeout(seconds: 15)
                // Video may arrive before Monitors. Begin accepting it now and ask for a
                // keyframe even if Info already arrived or the first keyframe was dropped.
                bridge.video.reset(sessionToken: sessionGeneration, replaceRenderer: true)
                bridge.video.noteStreamInfo()
            } else if captureChanged {
                awaitNewPicture()
            }
        case nil:
            if captureChanged || (selected == nil && (hadMonitors || hasFirstFrame)) {
                awaitNewPicture()
            }
        }
    }

    func onWindows(_ json: String) {
        guard sessionIsAlive, let list = try? JSONDecoder().decode([RunningWindowItem].self, from: Data(json.utf8)) else { return }
        if monitorSwitch.step == .waitingForFocus, let hwnd = activeWindow?.hwnd,
           let window = list.first(where: { $0.hwnd == hwnd }),
           let target = monitors.first(where: { $0.index == window.monitor }), !target.displayID.isEmpty {
            // A window-list update does not acknowledge the raise. Recover the preview
            // and let the user select the window again at its new location.
            if !monitorSwitch.matches(target) {
                recoverPreviewAfterFocusFailure("The selected window moved to another display. Select it again to preview it there.")
            }
        }
        streamWindowList = list
        if layer == .hub {
            let ordered = WindowCardOrder.reconcile(shown: hubWindows, incoming: list)
            if ordered != hubWindows { hubWindows = ordered }
        }
        let live = Set(list.map(\.hwnd))
        if windowThumbs.keys.contains(where: { !live.contains($0) }) {
            windowThumbs = windowThumbs.filter { live.contains($0.key) }
        }
        let liveAppKeys = Set(list.map(\.appKey).filter { !$0.isEmpty })
        if appIcons.keys.contains(where: { !liveAppKeys.contains($0) }) {
            appIcons = appIcons.filter { liveAppKeys.contains($0.key) }
            dockIcons = dockIcons.filter { liveAppKeys.contains($0.key) }
        }
        if let cur = activeWindow {
            if let current = list.first(where: { $0.hwnd == cur.hwnd }) {
                if current != cur { activeWindow = current }
            } else {
                activeWindow = nil
                if monitorSwitch.step == .waitingForFocus {
                    recoverPreviewAfterFocusFailure("The selected window was closed.")
                } else if layer == .fullscreen {
                    io.async { self.bridge.focusWindow(0); self.bridge.setWatchWindows(WindowWatchMode.off.rawValue) }
                }
            }
        }
    }

    func onAppIcon(_ appKey: String, image: UIImage, dockImage: UIImage? = nil) {
        guard sessionIsAlive else { return }
        appIcons[appKey] = image
        dockIcons[appKey] = dockImage ?? image
    }

    func onWindowThumb(_ hwnd: UInt64, image: UIImage) {
        guard sessionIsAlive else { return }
        windowThumbs[hwnd] = image
    }

    func onVdriverStatus(_ status: Int, error: String) {
        guard sessionIsAlive else { return }
        vdriverStatus = VirtualDisplayDriverStatus(rawValue: status) ?? .notInstalled
        vdriverError = Self.forThisDevice(error)
        maybeOpenNoDisplayPrompt()
    }

    func onVdisplayError(_ message: String) {
        guard sessionIsAlive, !message.isEmpty else { return }
        let error = Self.forThisDevice(message)
        vdisplayError = error
        if vdriverStatus == .installing {
            vdriverStatus = .failed
            vdriverError = error
        }
        showToast(message)
    }

    func onPrivacyScreenState(on: Bool, error: String, allowed: Bool, physical: Bool) {
        guard sessionIsAlive else { return }
        privacyTimeoutWork?.cancel()
        privacyTimeoutWork = nil
        pendingPrivacy = nil
        if privacyScreen != on { privacyScreen = on }
        if privacyAllowed != allowed { privacyAllowed = allowed }
        if privacyPhysical != physical { privacyPhysical = physical }
        if !error.isEmpty {
            let adapted = Self.forThisDevice(error)
            vdisplayError = adapted
            showToast(adapted)
        }
    }

    func onHostMac(_ mac: Bool) {
        guard sessionIsAlive else { return }
        if hostMac != mac { hostMac = mac }
        // Opened while the host was taken for Windows; a Mac has no virtual displays.
        if mac && createVirtualDisplayOpen { dismissCreateVirtualDisplay() }
        if let id = activeDevice?.id, !id.isEmpty { rememberHostMac(mac, for: id) }
    }

    /// Ids of the computers that last said they are a Mac.
    private static let macHostsKey = "mac_host_ids"

    private func rememberedHostMac(_ id: String) -> Bool {
        (defaults.stringArray(forKey: Self.macHostsKey) ?? []).contains(id)
    }

    private func rememberHostMac(_ mac: Bool, for id: String) {
        var ids = defaults.stringArray(forKey: Self.macHostsKey) ?? []
        guard ids.contains(id) != mac else { return }
        if mac { ids.append(id) } else { ids.removeAll { $0 == id } }
        defaults.set(ids, forKey: Self.macHostsKey)
    }

    func onVdisplayPref(_ json: String) {
        guard sessionIsAlive,
              let pref = try? JSONDecoder().decode(VirtualDisplayPreferences.self, from: Data(json.utf8)) else { return }
        vdisplayPreferences = pref
        hasVdisplayPreferences = true
        maybeOpenNoDisplayPrompt()
    }

    func onAudioState(_ json: String) {
        guard sessionIsAlive,
              let next = try? JSONDecoder().decode(SessionAudioState.self, from: Data(json.utf8)) else { return }
        updateAudio(localAudioVolume.merge(next, with: audio))
    }

    func onStats(fps: Int, kbps: Int, rttMs: Int, pathKind: String) {
        telemetry.stats = LiveStats(fps: fps, kbps: kbps, rttMs: rttMs, pathKind: pathKind)
    }

    func onHint(code: Int, message: String) {
        guard sessionIsAlive else { return }
        let wasBlocking = hasBlockingHint
        let isBlocking = Self.isBlockingHint(code)
        if isBlocking { pictureInPicture.cancel() }
        let lostDisplay = hintCode != code && (code == Self.noDisplayHintCode || hintCode == Self.noDisplayHintCode)
        let recoveredFromHint = wasBlocking && !isBlocking
        if !wasBlocking && isBlocking && canSendSessionInput && !lostDisplay {
            releaseAllInput()
            onPictureChange()
        }
        if code == Self.noDisplayHintCode && monitorSwitch.isPending {
            if monitorSwitch.step == .waitingForFocus {
                recoverPreviewAfterFocusFailure("The selected display is no longer available.")
            } else {
                failMonitorSwitch("The selected display is no longer available.")
                return
            }
        }
        if lostDisplay || recoveredFromHint { awaitNewPicture() }
        hintCode = code
        hintMessage = Self.forThisDevice(message)
        if code != Self.noDisplayHintCode {
            if creatingDisplayForNoDisplay { dismissCreateVirtualDisplay() }
            autoDisplayPromptHandled = false
        }
        maybeOpenNoDisplayPrompt()
    }

    /// The shared engine says 手机 (it was written for Android phones); on an iPad say 设备.
    static func forThisDevice(_ text: String) -> String {
        guard UIDevice.current.userInterfaceIdiom == .pad else { return text }
        return text.replacingOccurrences(of: "这台手机", with: "这台设备").replacingOccurrences(of: "手机", with: "设备")
    }

    func onCursorShape(id: Int, glyph: CursorGlyph) {
        if cursorGlyphs[id] == nil, cursorOrder.count >= Self.cursorCacheSize {
            cursorGlyphs.removeValue(forKey: cursorOrder.removeFirst())
        }
        touchCursor(id)
        cursorGlyphs[id] = glyph
        currentCursorId = id
        cursor = glyph
        cursorVisible = true
    }

    func onCursorUse(_ id: Int) {
        let changed = id != currentCursorId
        currentCursorId = id
        if let g = cursorGlyphs[id] {
            touchCursor(id)
            // Skip no-op writes: every @Published write redraws the session views.
            if changed || cursor == nil { cursor = g }
        } else if cursor != nil {
            // Unknown shape: show the fallback arrow rather than a stale shape.
            cursor = nil
        }
        if !cursorVisible { cursorVisible = true }
    }

    /// Marks `id` most recently used.
    private func touchCursor(_ id: Int) {
        if let i = cursorOrder.firstIndex(of: id) { cursorOrder.remove(at: i) }
        cursorOrder.append(id)
    }

    func onCursorPos(visible: Bool, x: Int, y: Int) {
        guard phase == .connected, backgroundSince == nil else { return }
        guard visible else { hostCursor.update(nil); return }
        func normalized(_ value: Int) -> CGFloat { CGFloat(min(max(value, 0), 65535)) / 65535 }
        hostCursor.update(CGPoint(x: normalized(x), y: normalized(y)))
    }

    func onCursorHidden() {
        cursorVisible = false
        cursorMetaKind = 0
        hostCursor.update(nil)
    }

    func onRouteChanged(_ relayOnly: Bool) {
        if self.relayOnly != relayOnly {
            self.relayOnly = relayOnly
            defaults.set(relayOnly, forKey: "relay_only")
        }
    }
}

/// Orientations the app delegate reports; changed by the ⟳ button.
enum OrientationLock {
    static var mask: UIInterfaceOrientationMask = .all
}

/// Lets the ⟳ button lock an orientation.
final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(_ application: UIApplication, supportedInterfaceOrientationsFor window: UIWindow?) -> UIInterfaceOrientationMask {
        OrientationLock.mask
    }
}
